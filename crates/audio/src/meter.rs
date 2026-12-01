// SPDX-License-Identifier: GPL-3.0-or-later
//! Peak level of one node, for as long as somebody is looking at it.
//!
//! **A tap is not free and the cost is not CPU.** Taking `max(abs)` over a
//! quantum is noise next to what the graph is already doing. What a tap costs is
//! that it is a node with ports and links (churn in the graph every time a card
//! opens), and that **a tap on a sink's monitor holds that device awake**, so a
//! meter left running is a laptop that never suspends its sound card.
//!
//! So a tap exists only while a row that can have signal is on screen, and it
//! goes when the row does. And it says whose it is from its very first frame:
//! the recording lists count capture streams, and a meter that
//! did not identify itself would list BigSound as recording the very output
//! the person is looking at.

use std::cell::{Cell, RefCell};
#[cfg(feature = "spectrum")]
use std::sync::Arc;
#[cfg(feature = "spectrum")]
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use pipewire as pw;
use pw::spa;

use crate::graph::GlobalId;
#[cfg(feature = "spectrum")]
use crate::spectrum::Spectrum;

/// How often a level is worth sending up.
///
/// The eye reads a meter as movement rather than as numbers, and 25 Hz is
/// already smoother than a bar redrawn on a 60 Hz screen can show. The stream
/// wakes at the graph's quantum, often 200 Hz or more, and forwarding all of
/// it would be forty widget updates per second per row, for a difference nobody
/// can see.
const AT_MOST: Duration = Duration::from_millis(40);

/// What a running tap needs to keep between callbacks.
struct Tap {
    node: GlobalId,
    /// The loudest sample since the last report, so that a peak between two
    /// reports is not lost: a meter that samples instead of tracking misses
    /// exactly the transient it exists to show.
    peak: f32,
    sent_at: Instant,
    levels: flume::Sender<crate::AudioEvent>,
    /// The spectrum of what the tap hears, for the one tap asked for it.
    #[cfg(feature = "spectrum")]
    spectrum: Option<Box<Spectrum>>,
    /// The rate the stream runs at, which its format listener keeps.
    #[cfg(feature = "spectrum")]
    rate: Arc<AtomicU32>,
}

/// One live tap, dropped to stop metering.
pub(crate) struct Meter {
    /// Whether the tap tells its spectrum too.
    analyzes: bool,
    // The listeners before the stream: their hooks point into it. `StreamRc`
    // rather than the borrowed box, because a tap outlives the call that
    // started it and shares the connection's core.
    _listener: pw::stream::StreamListener<Tap>,
    // A listener of its own for the format, which hands the rate to the
    // tap through an atomic.
    #[cfg(feature = "spectrum")]
    _format: pw::stream::StreamListener<()>,
    _stream: pw::stream::StreamRc,
}

impl Meter {
    /// Start listening to `node`.
    ///
    /// `of_a_sink` says which end to take: an output is metered on what it is
    /// playing, which is its monitor, and an input on what it is hearing.
    /// `analyzes` has it tell the spectrum of what it hears too.
    ///
    /// # Errors
    /// PipeWire's own words if the stream cannot be created or connected.
    pub(crate) fn open(
        core: &pw::core::CoreRc,
        identity: crate::Identity,
        (node, target): (GlobalId, &str),
        (of_a_sink, analyzes): (bool, bool),
        levels: flume::Sender<crate::AudioEvent>,
    ) -> Result<Self, pw::Error> {
        let props = tap_properties(identity, target, of_a_sink);
        let stream = pw::stream::StreamRc::new(core.clone(), identity.meter_name, props)?;

        #[cfg(feature = "spectrum")]
        let rate = Arc::new(AtomicU32::new(0));
        let listener = stream
            .add_local_listener_with_user_data(Tap {
                node,
                peak: 0.0,
                sent_at: Instant::now(),
                levels,
                #[cfg(feature = "spectrum")]
                spectrum: analyzes.then(|| Box::new(Spectrum::new())),
                #[cfg(feature = "spectrum")]
                rate: rate.clone(),
            })
            .process(|stream, tap| tap.take_level(stream))
            .register()?;
        #[cfg(feature = "spectrum")]
        let format = stream
            .add_local_listener::<()>()
            .param_changed(move |_, (), id, param| {
                if id == spa::param::ParamType::Format.as_raw()
                    && let Some(param) = param
                {
                    let mut info = spa::param::audio::AudioInfoRaw::new();
                    if info.parse(param).is_ok() {
                        rate.store(info.rate(), Ordering::Relaxed);
                    }
                }
            })
            .register()?;

        let bytes = f32_format()?;
        let Some(pod) = spa::pod::Pod::from_bytes(&bytes) else {
            return Err(pw::Error::CreationFailed);
        };
        stream.connect(
            spa::utils::Direction::Input,
            None,
            // Not RT_PROCESS: each quantum is handed to this connection's
            // thread, so sending a level never takes a lock on the audio
            // thread, and a late reader costs only its own meter.
            pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS,
            &mut [pod],
        )?;

        Ok(Self {
            analyzes,
            _listener: listener,
            #[cfg(feature = "spectrum")]
            _format: format,
            _stream: stream,
        })
    }
}

impl Tap {
    /// One quantum, on the connection's thread: track the peak and feed the
    /// spectrum, and send them up at most every [`AT_MOST`].
    fn take_level(&mut self, stream: &pw::stream::Stream) {
        let Some(mut buffer) = stream.dequeue_buffer() else {
            return;
        };
        for data in buffer.datas_mut() {
            let chunk = data.chunk();
            let (offset, size) = (chunk.offset(), chunk.size());
            #[cfg(feature = "spectrum")]
            let stride = chunk.stride();
            let Some(bytes) = data.data().and_then(|bytes| written(bytes, offset, size)) else {
                continue;
            };
            self.peak = self.peak.max(loudest(bytes));
            #[cfg(feature = "spectrum")]
            if let Some(spectrum) = self.spectrum.as_mut() {
                spectrum.push(bytes, usize::try_from(stride / 4).unwrap_or(1));
            }
        }
        if self.sent_at.elapsed() < AT_MOST {
            return;
        }
        self.sent_at = Instant::now();
        let peak = std::mem::take(&mut self.peak);
        // Fails only once nobody reads: a level is worth nothing then.
        let _ = self.levels.try_send(crate::AudioEvent::Level {
            node: self.node,
            peak,
        });
        #[cfg(feature = "spectrum")]
        if let Some(spectrum) = self.spectrum.as_mut() {
            let bands = spectrum.bands(self.rate.load(Ordering::Relaxed));
            let _ = self.levels.try_send(crate::AudioEvent::Spectrum {
                node: self.node,
                bands,
            });
        }
    }
}

/// What a tap says about itself, on `target`, from its sink's monitor when
/// `of_a_sink`.
fn tap_properties(
    identity: crate::Identity,
    target: &str,
    of_a_sink: bool,
) -> pw::properties::PropertiesBox {
    let mut props = pw::properties::properties! {
        *pw::keys::MEDIA_TYPE => "Audio",
        // **Every mark upstream documents for "this is monitoring", because
        // the readers are not all ours.** Our own classifier is satisfied by
        // `media.role=monitor` and the application id, and that was all this
        // carried, so every other tool on the machine counted these taps as
        // an application recording. Measured through the PulseAudio
        // compatibility layer with a card open: `pactl list source-outputs`
        // reported three streams named after the application, with
        // `media.category = Capture`, which is exactly what pavucontrol's
        // Recording tab, plasma-pa and GNOME's microphone indicator read. A
        // mixer whose own level bar makes it look like a recorder is the
        // recording list problem from the other side.
        //
        // `stream.monitor` is the key PipeWire documents for it and the one
        // the Pulse layer forwards; `Monitor` is a documented value of
        // `media.category` beside Playback and Capture. The direction is
        // passed to `connect` explicitly below, so naming the category
        // Monitor does not decide which way this stream runs.
        *pw::keys::MEDIA_CATEGORY => "Monitor",
        *pw::keys::MEDIA_ROLE => "monitor",
        "stream.monitor" => "true",
        // No hardware behind it, which is what the lists that separate
        // devices from plumbing read.
        "node.virtual" => "true",
        *pw::keys::APP_ID => identity.app_id,
        *pw::keys::APP_NAME => identity.app_name,
        *pw::keys::NODE_NAME => identity.meter_name,
        // Never the reason a device stays awake or a graph keeps running.
        "node.passive" => "true",
        "stream.dont-remix" => "true",
        // That node or none, as pavucontrol's peak streams ask for it
        // (`PA_STREAM_DONT_MOVE`). Without these WirePlumber moves the tap
        // to the default output when its node goes, and turns a tap on the
        // default output into one following the default; either way the
        // level of another output arrives under this node.
        "node.dont-fallback" => "true",
        "node.dont-reconnect" => "true",
        // **By name, not by id.** `target.object` is matched against
        // `node.name` or `object.serial`, and a registry id is neither: the
        // tap opened, reported no error, and sat suspended for ever because
        // nothing linked it. Measured: the node was there and the level
        // never moved.
        *pw::keys::TARGET_OBJECT => target,
    };
    if of_a_sink {
        // The sink's own output rather than something playing into it.
        props.insert("stream.capture.sink", "true");
    }
    props
}

/// The one format a tap accepts: 32-bit float, so the peak is a comparison.
fn f32_format() -> Result<Vec<u8>, pw::Error> {
    let mut audio = spa::param::audio::AudioInfoRaw::new();
    audio.set_format(spa::param::audio::AudioFormat::F32LE);
    let object = spa::pod::Object {
        type_: spa::utils::SpaTypes::ObjectParamFormat.as_raw(),
        id: spa::param::ParamType::EnumFormat.as_raw(),
        properties: audio.into(),
    };
    let bytes = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(object),
    )
    .map_err(|_| pw::Error::CreationFailed)?
    .0
    .into_inner();
    Ok(bytes)
}

/// The bytes of a buffer the chunk says were written: `size` from `offset`,
/// within the buffer. A buffer is as large as it can be, and past the chunk
/// it holds whatever an older quantum left.
fn written(bytes: &[u8], offset: u32, size: u32) -> Option<&[u8]> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(usize::try_from(size).ok()?)?;
    bytes.get(start..end.min(bytes.len()))
}

/// The loudest sample in a buffer of 32-bit floats.
///
/// Bytes rather than samples because that is what the buffer is; a tail that is
/// not a whole sample is ignored rather than read past.
fn loudest(bytes: &[u8]) -> f32 {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|sample| f32::from_le_bytes([sample[0], sample[1], sample[2], sample[3]]).abs())
        .fold(0.0_f32, f32::max)
}

/// A sample at or above this magnitude reached full scale: 0.999, or
/// −0.009 dBFS. A tap reads 32-bit float converted from whatever the node
/// runs at, so the format's own maximum does not survive as one number: the
/// largest 16-bit sample reads 0.99997, the largest 24-bit one 0.9999999,
/// the most negative of either −1.0, and a float source may pass 1.0. Every
/// one of them is at or above this level, and no sample 0.01 dB below.
pub const CLIP_LEVEL: f32 = 0.999;

/// A linear `peak`, as [`crate::AudioEvent::Level`] carries it, in dBFS:
/// 20·log10 of it, 0 at full scale, negative infinity for silence.
#[must_use]
pub fn peak_dbfs(peak: f32) -> f32 {
    20.0 * peak.abs().log10()
}

/// The "too loud" marks of metered nodes, which the reader keeps: a node's
/// mark latches once a [`crate::AudioEvent::Level`] reports a peak at
/// [`CLIP_LEVEL`] or above, and stays until the reader resets it.
///
/// Nothing on the metering path changes for it: each level carries the
/// loudest sample since the last one, so no full-scale sample escapes the
/// mark, and no timer runs for it.
#[derive(Debug, Default)]
pub struct ClipMarks {
    marked: Vec<GlobalId>,
}

impl ClipMarks {
    /// Take one level of `node`; whether its mark is set now.
    pub fn observe(&mut self, node: GlobalId, peak: f32) -> bool {
        let marked = self.is_marked(node);
        if !marked && peak >= CLIP_LEVEL {
            self.marked.push(node);
            return true;
        }
        marked
    }

    /// Whether `node`'s mark is set.
    #[must_use]
    pub fn is_marked(&self, node: GlobalId) -> bool {
        self.marked.contains(&node)
    }

    /// Clear `node`'s mark, as the person dismissing it does.
    pub fn reset(&mut self, node: GlobalId) {
        self.marked.retain(|marked| *marked != node);
    }

    /// Forget the marks of nodes not in `metered`: node ids are reused
    /// once a node goes, so a mark must not outlive its node.
    pub fn keep_only(&mut self, metered: &[GlobalId]) {
        self.marked.retain(|marked| metered.contains(marked));
    }
}

/// The taps a connection is holding, by the node each one watches.
#[derive(Default)]
pub(crate) struct Meters {
    open: RefCell<Vec<(GlobalId, Meter)>>,
    /// The nodes asked for last, kept for a change of `spectrum`.
    wanted: RefCell<Vec<(GlobalId, bool)>>,
    /// The node whose tap tells its spectrum too.
    spectrum: Cell<Option<GlobalId>>,
}

impl Meters {
    /// Keep exactly these nodes metered: open what is missing, drop what is not
    /// wanted any more.
    ///
    /// One call per change rather than an add and a remove, because the caller's
    /// question is always "these rows are on screen" and computing the
    /// difference here is what stops a row's tap from being torn down and
    /// rebuilt on every reading.
    pub(crate) fn keep(
        &self,
        core: &pw::core::CoreRc,
        identity: crate::Identity,
        graph: &crate::Graph,
        wanted: &[(GlobalId, bool)],
        levels: &flume::Sender<crate::AudioEvent>,
    ) {
        self.wanted.replace(wanted.to_vec());
        let spectrum = self.spectrum.get();
        let mut open = self.open.borrow_mut();
        open.retain(|(node, meter)| {
            wanted.iter().any(|(id, _)| id == node) && meter.analyzes == (spectrum == Some(*node))
        });
        for (node, of_a_sink) in wanted {
            if open.iter().any(|(id, _)| id == node) {
                continue;
            }
            // **The serial first, and the name only when there is none.**
            // `target.object` matches either, and a program's `node.name` is
            // usually its binary: two of the same browser's streams carry the
            // same one, so two taps asked for by name both attach to whichever
            // node the server found first and both report it. The serial is
            // unique for the node's lifetime, which is exactly as long as the tap
            // lives. Untargetable is a tap that would sit suspended for ever, so
            // a node with neither is skipped.
            let Some(target) = graph.node(*node).and_then(|node| {
                node.serial.map_or_else(
                    || Some(node.name.clone()).filter(|name| !name.is_empty()),
                    |serial| Some(serial.to_string()),
                )
            }) else {
                continue;
            };
            let analyzes = spectrum == Some(*node);
            match Meter::open(
                core,
                identity,
                (*node, &target),
                (*of_a_sink, analyzes),
                levels.clone(),
            ) {
                Ok(meter) => open.push((*node, meter)),
                Err(error) => log::info!("audio: no meter for {target}: {error}"),
            }
        }
    }

    /// Have the tap of `node` tell its spectrum too, and no other; the tap
    /// opens again with or without it. A node not metered gets none until
    /// it is.
    #[cfg(feature = "spectrum")]
    pub(crate) fn analyze(
        &self,
        core: &pw::core::CoreRc,
        identity: crate::Identity,
        graph: &crate::Graph,
        node: Option<GlobalId>,
        levels: &flume::Sender<crate::AudioEvent>,
    ) {
        if self.spectrum.replace(node) != node {
            let wanted = self.wanted.borrow().clone();
            self.keep(core, identity, graph, &wanted, levels);
        }
    }

    /// Stop metering everything. The connection going away, or the last card
    /// closing.
    pub(crate) fn clear(&self) {
        self.open.borrow_mut().clear();
        self.wanted.borrow_mut().clear();
    }
}

#[cfg(test)]
mod tests {
    use super::{ClipMarks, loudest, peak_dbfs};

    /// The levels one node reports, and whether its mark is set after each.
    /// Oracle: the largest 16-bit sample, 32767/32768, and the most
    /// negative, −1, are full scale; a peak 0.1 dB below is not.
    #[test]
    fn clip_mark_latches_until_reset() {
        let below = 10.0_f32.powf(-0.1 / 20.0);
        let cases: [(&str, &[f32], &[bool]); 5] = [
            ("quiet", &[0.1, 0.5, below], &[false, false, false]),
            (
                "16-bit maximum",
                &[0.2, 32767.0 / 32768.0, 0.1],
                &[false, true, true],
            ),
            (
                "negative full scale read as a peak",
                &[1.0, 0.0],
                &[true, true],
            ),
            ("float past full scale", &[1.5], &[true]),
            ("24-bit maximum", &[8_388_607.0 / 8_388_608.0], &[true]),
        ];
        for (case, peaks, expected) in cases {
            let mut marks = ClipMarks::default();
            let seen: Vec<bool> = peaks.iter().map(|&peak| marks.observe(7, peak)).collect();
            assert_eq!(seen, expected, "{case}");
            assert!(!marks.is_marked(8), "{case}: another node");
        }
        let mut marks = ClipMarks::default();
        assert!(marks.observe(7, 1.0));
        marks.reset(7);
        assert!(!marks.is_marked(7) && !marks.observe(7, 0.5));
        assert!(marks.observe(7, 1.0) && marks.observe(9, 1.0));
        marks.keep_only(&[9]);
        assert!(!marks.is_marked(7) && marks.is_marked(9));
    }

    /// 20·log10 of the peak.
    #[test]
    fn peak_in_dbfs() {
        assert_eq!(peak_dbfs(1.0), 0.0);
        assert!((peak_dbfs(0.5) + 6.0206).abs() < 1e-3);
        assert!((peak_dbfs(0.1) + 20.0).abs() < 1e-4);
        assert_eq!(peak_dbfs(0.0), f32::NEG_INFINITY);
    }

    /// The peak is the loudest sample either side of zero, and silence is zero
    /// rather than an absence.
    #[test]
    fn peak_is_loudest_sample() {
        let mut bytes = Vec::new();
        for sample in [0.1_f32, -0.8, 0.3] {
            bytes.extend_from_slice(&sample.to_le_bytes());
        }
        assert!((loudest(&bytes) - 0.8).abs() < f32::EPSILON);
        assert!((loudest(&[]) - 0.0).abs() < f32::EPSILON);
    }

    /// A buffer that ends mid-sample is read up to the last whole one rather
    /// than past the end of it.
    #[test]
    fn trailing_partial_sample_is_skipped() {
        let mut bytes = 0.5_f32.to_le_bytes().to_vec();
        bytes.extend_from_slice(&[0xFF, 0xFF]);
        assert!((loudest(&bytes) - 0.5).abs() < f32::EPSILON);
    }
}
