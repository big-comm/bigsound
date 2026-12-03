//! A calibration owns the actuator for the whole pass, not the settings lock.
//! It shares the daemon's controller/ACK path; silence never causes a blind lift.
use super::session::{FrameClock, WriteResult, actuator_lock, read_owned, same_meter, write_owned};
use super::*;
use crate::services::mirror;
use crate::services::pipewire::SourceWatch;
use std::sync::atomic::{AtomicBool, Ordering};

const NO_AUDIO_TIMEOUT: Duration = Duration::from_secs(3);
/// A pass lasts seconds while somebody speaks, so it ticks at the frame rate.
const TICK: Duration = Duration::from_millis(50);
const SOURCE_POLL: Duration = Duration::from_secs(1);

/// Retains exclusive actuator ownership until the caller has persisted the
/// outcome. Dropping this value releases the lease; no audio worker remains.
pub struct CompletedCalibration {
    pub outcome: Outcome,
    /// Held, never read: dropping it is what releases the actuator lease.
    #[expect(dead_code, reason = "RAII lease; its only job is to be dropped")]
    owner: crate::config::storage::SettingsLock,
}

/// One calibration pass in progress: what it is listening to, and everything it
/// has learned so far. The accumulators outlive the loop because the outcome,
/// and the decision whether to restore the entry volume, are read from them
/// after the pass ends, including when it ended in an error.
struct Pass<'a> {
    watch: &'a SourceWatch,
    source: &'a Source,
    meter: &'a Source,
    analyzer: AnalyzerConfig,
    /// Set from outside to end the pass as a failure, which restores the
    /// volume it found.
    cancel: &'a AtomicBool,
    /// Told the seconds of speech heard each time they grow.
    heard: &'a dyn Fn(f64),
    controller: SourceController,
    clock: FrameClock,
    hop_s: f64,
    started: Instant,
    voiced_s: f64,
    speech_dbfs: Option<f64>,
    noise_dbfs: f64,
    tilt_sum: f64,
    tilt_n: u32,
    /// Whether the volume was ever moved. Nothing to restore if it was not.
    attempted_write: bool,
    /// The volume this pass believes it set. `None` means "unknown", which is
    /// never treated as "unchanged".
    expected: Option<f32>,
    /// When the last frame was taken; `None` until the first, since the
    /// capture stream can take seconds to be linked on a busy session.
    last_audio: Option<Instant>,
    last_poll: Instant,
    last_write: Option<Instant>,
    settled_since: Option<Instant>,
}

impl<'a> Pass<'a> {
    /// Start the level monitor on `config` and the pass's clock with it.
    fn start(
        watch: &'a SourceWatch,
        source: &'a Source,
        meter: &'a Source,
        (cancel, heard): (&'a AtomicBool, &'a dyn Fn(f64)),
        controller: SourceController,
        config: MonitorConfig,
        entry_volume: f32,
    ) -> (Self, AudioMonitor) {
        let analyzer = config.analyzer.clone();
        let hop_s = hop_seconds(&config);
        let monitor = AudioMonitor::start(config);
        let started = Instant::now();
        let pass = Pass {
            watch,
            source,
            meter,
            analyzer,
            cancel,
            heard,
            controller,
            clock: FrameClock::default(),
            hop_s,
            started,
            voiced_s: 0.0,
            speech_dbfs: None,
            noise_dbfs: -120.0,
            tilt_sum: 0.0,
            tilt_n: 0,
            attempted_write: false,
            expected: Some(entry_volume),
            last_audio: None,
            last_poll: started,
            last_write: None,
            settled_since: None,
        };
        (pass, monitor)
    }

    /// Listen until the pass is satisfied, times out, or something under it
    /// changes. Returns Err for every reason the measurement cannot be trusted.
    fn listen(
        &mut self,
        events: &async_channel::Receiver<Event>,
        deadline: Instant,
        hard_deadline: Instant,
    ) -> Result<(), String> {
        loop {
            let tick = Instant::now();
            // Deadlines run on *all* paths, including Empty/Recovering events.
            if tick >= hard_deadline || (tick >= deadline && self.voiced_s < HEARD_SPEECH_S) {
                if self.last_audio.is_none() {
                    return Err("the microphone sent no audio".into());
                }
                break;
            }
            if self.cancel.load(Ordering::Relaxed) {
                return Err("calibration cancelled".into());
            }
            if self
                .last_audio
                .is_some_and(|at| at.elapsed() >= NO_AUDIO_TIMEOUT)
            {
                return Err("microphone audio stalled for 3 seconds".into());
            }
            if !same_meter(self.watch, self.source, self.meter) {
                return Err("microphone or meter changed during calibration".into());
            }
            self.confirm_nobody_else_moved_it()?;
            if self.take_queued(events)? {
                break;
            }
            std::thread::sleep(TICK.saturating_sub(tick.elapsed()));
        }
        // Final readback too: a late external change is not a calibration result.
        let (actual, muted) = read_owned(self.source, self.watch)?;
        if muted
            || self
                .expected
                .is_none_or(|volume| volume_changed(actual, volume))
        {
            self.expected = None;
            return Err("microphone changed before calibration completed".into());
        }
        Ok(())
    }

    /// A calibration owns the actuator for its whole pass. Anything that moves
    /// the volume or the mute underneath it invalidates the measurement, so the
    /// pass reads the device back on a timer and refuses to continue.
    fn confirm_nobody_else_moved_it(&mut self) -> Result<(), String> {
        if self.last_poll.elapsed() < SOURCE_POLL {
            return Ok(());
        }
        self.last_poll = Instant::now();
        let (actual, muted) = read_owned(self.source, self.watch)?;
        if muted
            || self
                .expected
                .is_none_or(|volume| volume_changed(actual, volume))
        {
            self.expected = None;
            return Err("microphone volume or mute changed outside calibration".into());
        }
        Ok(())
    }

    /// Fold every event queued since the last tick into the pass; true when
    /// the pass has heard enough. Frames arrive once per hop, as often as the
    /// loop ticks, so taking one a tick lets a late tick grow a queue whose
    /// frames all turn stale.
    fn take_queued(&mut self, events: &async_channel::Receiver<Event>) -> Result<bool, String> {
        loop {
            match events.try_recv() {
                Ok(Event::Frame(frame)) => {
                    if self.on_frame(&frame)? {
                        return Ok(true);
                    }
                }
                Ok(Event::Recovering(message)) => {
                    self.controller.interrupt();
                    self.clock.reset();
                    debug!("level: {message}");
                }
                Ok(Event::Fatal(message)) => return Err(format!("monitor failed: {message}")),
                Err(async_channel::TryRecvError::Closed) => {
                    return Err("the level monitor stopped".into());
                }
                Err(async_channel::TryRecvError::Empty) => return Ok(false),
            }
        }
    }

    /// Fold one analyzed frame into the pass. Returns true when the pass has
    /// heard enough and the level has stopped moving.
    fn on_frame(&mut self, frame: &SpectrumFrame) -> Result<bool, String> {
        let Some((dt, discontinuity)) = self.clock.take(frame, self.hop_s, Instant::now()) else {
            return Ok(false);
        };
        self.last_audio = Some(Instant::now());
        if discontinuity {
            self.controller.interrupt();
            self.settled_since = None;
        }
        let step = self
            .controller
            .observe(f64::from(frame.peak_db), dt, false, true)?;
        self.noise_dbfs = step.features.noise_dbfs;
        let trusted = step.features.speech_probability >= 0.8
            && step.features.snr_db >= 10.0
            && matches!(step.decision.state, "tracking_speech" | "peak_safety");
        if trusted {
            // Never count missing audio as additional observed speech.
            self.voiced_s += self.hop_s;
            (self.heard)(self.voiced_s);
            self.speech_dbfs = Some(step.features.speech_dbfs);
            if let Some(tilt) = tilt_db(frame, &self.analyzer) {
                self.tilt_sum += tilt;
                self.tilt_n += 1;
            }
        }
        let wrote = self.apply(step.requested_volume)?;
        if wrote || !trusted || step.requested_volume.is_some() {
            self.settled_since = None;
        } else {
            self.settled_since.get_or_insert_with(Instant::now);
        }
        Ok(self.voiced_s >= WANTED_VOICE_S
            && self
                .settled_since
                .is_some_and(|at| at.elapsed() >= SETTLED_FOR))
    }

    /// Move the volume, if the controller asked and the write interval allows.
    /// Returns whether a write actually happened.
    fn apply(&mut self, requested: Option<f32>) -> Result<bool, String> {
        let Some(requested) = requested else {
            return Ok(false);
        };
        if self
            .last_write
            .is_some_and(|at| at.elapsed() < WRITE_INTERVAL)
        {
            return Ok(false);
        }
        // An error/unknown ACK makes restoration unsafe; never guess that a
        // command which timed out did not execute.
        self.attempted_write = true;
        self.expected = None;
        let status = write_owned(
            self.source,
            self.meter,
            self.watch,
            &mut self.controller,
            requested,
        )?;
        if status != WriteResult::Applied {
            return Err("external volume/mute change interrupted calibration".into());
        }
        self.expected = Some(self.controller.applied_volume());
        self.last_write = Some(Instant::now());
        self.clock.after_write();
        Ok(true)
    }

    /// Put the entry volume back after a failed pass or one that heard nobody,
    /// and fold the restoration into the error. Ok(true) means it was restored.
    fn conclude(&self, result: Result<(), String>, entry_volume: f32) -> Result<bool, String> {
        let needs_restore = result.is_err() || !self.heard_speech();
        let restored = if needs_restore && self.attempted_write {
            restore(self.source, self.watch, entry_volume, self.expected)
        } else {
            Ok(false)
        };
        if let Err(error) = result {
            return Err(match restored {
                Ok(true) => format!("{error}; initial volume restored and verified"),
                Ok(false) => error,
                Err(restore_error) => {
                    format!("{error}; initial volume NOT restored: {restore_error}")
                }
            });
        }
        restored
    }

    fn heard_speech(&self) -> bool {
        self.voiced_s >= HEARD_SPEECH_S
    }

    /// What a pass that ended without an error found. Voice evidence is
    /// relative to `base_db`, the controller's gain when the pass started.
    fn outcome(
        &self,
        entry_volume: f32,
        base_db: f64,
        metered_filtered: bool,
        volume_restored: bool,
    ) -> Outcome {
        let heard_speech = self.heard_speech();
        let voice = (heard_speech && self.tilt_n > 0)
            .then(|| {
                self.speech_dbfs.map(|level| VoiceEvidence {
                    dbfs: (level - base_db) as f32,
                    tilt_db: (self.tilt_sum / f64::from(self.tilt_n)) as f32,
                    metered_filtered,
                })
            })
            .flatten();
        let volume = if heard_speech {
            self.controller.applied_volume()
        } else {
            entry_volume
        };
        Outcome {
            device: self.source.node_name.clone(),
            description: self.source.description.clone(),
            volume,
            speech_dbfs: self.speech_dbfs,
            noise_dbfs: self.noise_dbfs,
            heard_speech,
            volume_restored,
            voice,
        }
    }
}

/// The microphone a pass actuates, the source its level is metered from, and
/// the audible volume it found there.
fn claim_microphone(
    watch: &SourceWatch,
    microphone: Option<&str>,
) -> Result<(Source, Source, f32), String> {
    let source = watch.actuated().ok_or_else(|| match microphone {
        Some(name) => format!("{name} is no real microphone of this session"),
        None => "no unambiguous real default microphone".to_owned(),
    })?;
    let meter = watch
        .meter_source(&source)
        .ok_or("no unambiguous microphone meter")?;
    watch.wait_for_volume(&source, Duration::from_secs(1));
    let (entry_volume, muted) = read_owned(&source, watch)?;
    if muted || entry_volume == 0.0 {
        return Err("the microphone is muted or at zero volume".into());
    }
    Ok((source, meter, entry_volume))
}

/// Listen for a bounded duration to the microphone whose `node.name` is
/// `microphone`, or to the default one, and keep ownership through the
/// caller's save. `cancel` set while it listens ends the pass as a failure;
/// `heard` is told the seconds of speech heard as they grow.
///
/// The voice alone sets the level: for the pass the microphone plays its
/// noise filter at full strength with the voice gate, and its own chain
/// again after it, however the pass ends.
pub fn calibrate_held(
    seconds: f64,
    microphone: Option<&str>,
    cancel: &AtomicBool,
    heard: &dyn Fn(f64),
) -> Result<CompletedCalibration, String> {
    if !seconds.is_finite() || seconds <= 0.0 || seconds > 60.0 {
        return Err("calibration duration must be finite and in (0, 60] seconds".into());
    }
    let owner = actuator_lock(Duration::from_secs(4)).map_err(|e| e.to_string())?;
    let watch = SourceWatch::start(microphone)?;
    let (source, meter, entry_volume) = claim_microphone(&watch, microphone)?;
    let key = mirror::script_key(&source.node_name);
    if let Some(key) = &key {
        mirror::publish_for_calibration(key).map_err(|e| e.to_string())?;
    }
    let measured = measure(
        seconds,
        (&watch, &source, &meter),
        entry_volume,
        (cancel, heard),
    );
    if key.is_some()
        && let Err(e) = mirror::publish_mirror()
    {
        let error =
            format!("the microphone's own settings were not put back after calibration: {e}");
        // The pass is not saved, so the volume it set goes back too.
        return Err(match &measured {
            Ok(outcome) if !outcome.volume_restored => {
                match restore(&source, &watch, entry_volume, Some(outcome.volume)) {
                    Ok(_) => format!("{error}; initial volume restored and verified"),
                    Err(restore) => format!("{error}; initial volume NOT restored: {restore}"),
                }
            }
            _ => error,
        });
    }
    let outcome = measured?;
    Ok(CompletedCalibration { outcome, owner })
}

/// One pass on `source`, read on `meter`, from `entry_volume`.
fn measure(
    seconds: f64,
    (watch, source, meter): (&SourceWatch, &Source, &Source),
    entry_volume: f32,
    (cancel, heard): (&AtomicBool, &dyn Fn(f64)),
) -> Result<Outcome, String> {
    let settings = AppSettings::load_strict().map_err(|e| e.to_string())?;
    let metered_filtered = mirror::voice_graph_on(&source.node_name);
    let controller = SourceController::for_calibration(
        entry_volume,
        f64::from(CALIBRATION_TARGET_DBFS),
        noise_ceiling(&settings, metered_filtered),
    )?;
    let base_db = controller.applied_db();
    let config = agc_monitor_config(meter)?;
    let (mut pass, monitor) = Pass::start(
        watch,
        source,
        meter,
        (cancel, heard),
        controller,
        config,
        entry_volume,
    );
    let events = monitor.events();
    let deadline = pass.started + Duration::from_secs_f64(seconds);
    let hard_deadline = deadline + PASS_GRACE;
    monitor.set_active(true);
    let result = pass.listen(&events, deadline, hard_deadline);
    // Synchronous teardown on success AND every error path.
    monitor.shutdown();
    let volume_restored = pass.conclude(result, entry_volume)?;
    Ok(pass.outcome(entry_volume, base_db, metered_filtered, volume_restored))
}

fn restore(
    source: &Source,
    watch: &SourceWatch,
    entry: f32,
    expected: Option<f32>,
) -> Result<bool, String> {
    let expected =
        expected.ok_or("last applied volume is unknown; preserving external ownership")?;
    let (actual, muted) = read_owned(source, watch)?;
    if muted || volume_changed(actual, expected) {
        return Err("volume/mute changed outside calibration".into());
    }
    if !volume_changed(actual, entry) {
        return Ok(false);
    }
    let (actual, muted) = super::session::write_and_read(source, watch, entry)?;
    if muted || volume_changed(actual, entry) {
        return Err("restoration readback did not confirm initial volume".into());
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;

    #[test]
    fn invalid_duration_refused_before_io() {
        for seconds in [f64::NAN, f64::INFINITY, 0.0, -1.0, 61.0] {
            let refused = super::calibrate_held(seconds, None, &AtomicBool::new(false), &|_| {});
            assert!(matches!(refused, Err(error) if error.contains("duration")));
        }
    }
}
