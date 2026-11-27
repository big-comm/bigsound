//! Real-time spectrum analyzer fed by `pw-cat`.
//!
//! Architecture:
//!
//! ```text
//! pw-cat (subprocess) ─ f32 LE ─▶ Capture ring buffer
//!                                     │ hop_size samples per tick
//!                                     ▼
//!                                 Analyzer (Hann + FFT + band agg)
//!                                     │
//!                                     ▼
//!                          async_channel::Sender<Event>
//!                                     │
//!                                     ▼
//!                                  UI / CLI
//! ```
//!
//! A single worker thread owns the capture and analyzer: they share no
//! state with the rest of the app and the handle ([`AudioMonitor`]) does
//! nothing more than forward events + request shutdown.

mod analyzer;
mod capture;
mod types;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use async_channel::Sender as AsyncSender;
use big_os_kit::subprocess::BigSubprocessChild;
use log::warn;

pub use analyzer::{
    Analyzer, AnalyzerConfig, amplitude_to_db, band_range_hz, hann_window, peak_dbfs, rms_dbfs,
};
use capture::Capture;
pub use capture::METER_NODE_NAME;
pub use types::{
    DEFAULT_BAND_COUNT, DEFAULT_FFT_SIZE, DEFAULT_HOP_SIZE, DEFAULT_SAMPLE_RATE, Event,
    SpectrumFrame,
};

/// Handle over a running audio monitor. Drop or call [`Self::shutdown`]
/// to stop the worker and reap the pw-cat child.
pub struct AudioMonitor {
    events_rx: async_channel::Receiver<Event>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    capture_child: Arc<Mutex<Option<Arc<Mutex<BigSubprocessChild>>>>>,
    worker: Option<JoinHandle<()>>,
}

/// Options controlling the monitor loop.
#[derive(Debug, Clone)]
pub struct MonitorConfig {
    pub analyzer: AnalyzerConfig,
    pub hop_size: usize,
    /// Meter every newly captured sample, including samples before the FFT
    /// window when hop_size > fft_size. The AGC must not miss a clipping spike.
    pub hop_levels: bool,
    /// Requested pw-cat stream latency, in milliseconds (not a global quantum).
    pub latency_ms: u32,
    /// pw-cat `--target`: a node name (e.g. the denoised virtual source) or the
    /// default `@DEFAULT_SOURCE@`.
    pub target: String,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            analyzer: AnalyzerConfig::default(),
            hop_size: DEFAULT_HOP_SIZE,
            hop_levels: false,
            latency_ms: 100,
            target: "@DEFAULT_SOURCE@".to_string(),
        }
    }
}

impl AudioMonitor {
    /// Spawn the capture thread. Any error encountered during startup or
    /// while running is forwarded as [`Event::Fatal`] on the events
    /// channel; the worker then exits.
    #[must_use]
    pub fn start(monitor_config: MonitorConfig) -> Self {
        let (events_tx, events_rx) = async_channel::bounded::<Event>(1);
        let stop = Arc::new(AtomicBool::new(false));
        let active = Arc::new(AtomicBool::new(false));
        let capture_child = Arc::new(Mutex::new(None));
        let worker_stop = Arc::clone(&stop);
        let worker_active = Arc::clone(&active);
        let worker_capture_child = Arc::clone(&capture_child);

        let worker_events_tx = events_tx.clone();
        let worker = match thread::Builder::new()
            .name("biglinux-microphone/audio-monitor".into())
            .spawn(move || {
                run_worker(
                    monitor_config,
                    worker_events_tx,
                    worker_stop,
                    worker_active,
                    worker_capture_child,
                );
            }) {
            Ok(worker) => Some(worker),
            Err(error) => {
                let _ = events_tx
                    .try_send(Event::Fatal(format!("audio monitor thread spawn: {error}")));
                None
            }
        };

        Self {
            events_rx,
            stop,
            active,
            capture_child,
            worker,
        }
    }

    #[must_use]
    pub fn events(&self) -> async_channel::Receiver<Event> {
        self.events_rx.clone()
    }

    /// Pause / resume capture and FFT. Pausing terminates the owned
    /// pw-cat child instead of blocking its real-time output pipe. Capture
    /// is recreated when the meter becomes visible again, so a hidden meter
    /// keeps the monitor silent.
    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Release);
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        if !on {
            let child = self.capture_child.lock().ok().and_then(|slot| slot.clone());
            stop_capture_child(child);
        }
    }

    pub fn shutdown(mut self) {
        self.stop.store(true, Ordering::Release);
        stop_capture_child(self.take_capture_child());
        self.join_worker();
    }

    fn take_capture_child(&self) -> Option<Arc<Mutex<BigSubprocessChild>>> {
        self.capture_child.lock().ok()?.take()
    }

    fn join_worker(&mut self) {
        if let Some(handle) = self.worker.take() {
            handle.thread().unpark();
            if handle.join().is_err() {
                warn!("audio monitor worker panicked");
            }
        }
    }
}

impl Drop for AudioMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let capture_child = self.take_capture_child();
        let Some(worker) = self.worker.take() else {
            stop_capture_child(capture_child);
            return;
        };
        worker.thread().unpark();
        // Interrupt the pipe read before allocating the reaper thread. If the
        // OS refuses that thread, the worker still observes EOF, drops its
        // capture, reaps the child itself, and exits detached.
        stop_capture_child(capture_child);
        let _ = thread::Builder::new()
            .name("biglinux-microphone/audio-monitor-reaper".into())
            .spawn(move || {
                if worker.join().is_err() {
                    warn!("audio monitor worker panicked");
                }
            });
    }
}

fn stop_capture_child(capture_child: Option<Arc<Mutex<BigSubprocessChild>>>) {
    if let Some(child) = capture_child
        && let Ok(mut child) = child.lock()
    {
        let _ = child.kill();
    }
}

fn run_worker(
    monitor_config: MonitorConfig,
    tx: AsyncSender<Event>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    capture_child: Arc<Mutex<Option<Arc<Mutex<BigSubprocessChild>>>>>,
) {
    Worker {
        analyzer: Analyzer::new(monitor_config.analyzer.clone()),
        window: Vec::with_capacity(monitor_config.analyzer.fft_size),
        config: monitor_config,
        tx,
        stop,
        active,
        capture_child,
        capture: None,
        retry_at: std::time::Instant::now(),
        capture_epoch: 0,
    }
    .run();
}

/// What one turn of the worker loop does next.
enum Step {
    /// Go round again.
    Next,
    /// The listener is gone; end the worker.
    Stop,
    /// A capture is open and may be read.
    Read,
}

/// The worker thread: the capture it owns and the analysis it runs over it.
struct Worker {
    config: MonitorConfig,
    tx: AsyncSender<Event>,
    stop: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    capture_child: Arc<Mutex<Option<Arc<Mutex<BigSubprocessChild>>>>>,
    capture: Option<Capture>,
    analyzer: Analyzer,
    window: Vec<f32>,
    retry_at: std::time::Instant,
    capture_epoch: u64,
}

impl Worker {
    fn run(mut self) {
        while !self.stop.load(Ordering::Acquire) {
            if !self.active.load(Ordering::Acquire) {
                self.release_capture();
                // unpark retains a token if activation/shutdown wins this race.
                thread::park();
                continue;
            }
            let step = if self.capture.is_none() {
                self.open_capture()
            } else {
                Step::Read
            };
            let step = match step {
                Step::Read => self.analyze_next(),
                other => other,
            };
            if matches!(step, Step::Stop) {
                break;
            }
        }
        self.release_capture();
    }

    /// Drop the capture and the handle a shutdown would kill it through.
    fn release_capture(&mut self) {
        drop(self.capture.take());
        if let Ok(mut slot) = self.capture_child.lock() {
            slot.take();
        }
    }

    /// Start a capture once the retry delay has passed.
    fn open_capture(&mut self) -> Step {
        if std::time::Instant::now() < self.retry_at {
            thread::park_timeout(
                self.retry_at
                    .saturating_duration_since(std::time::Instant::now()),
            );
            return Step::Next;
        }
        match Capture::spawn(
            self.config.analyzer.sample_rate,
            self.config.analyzer.fft_size,
            self.config.hop_size,
            &self.config.target,
            self.config.latency_ms,
        ) {
            Ok(next) => {
                self.capture_epoch = self.capture_epoch.wrapping_add(1);
                if let Ok(mut slot) = self.capture_child.lock() {
                    *slot = Some(next.cancellation_handle());
                }
                self.capture = Some(next);
                if self.stop.load(Ordering::Acquire) || !self.active.load(Ordering::Acquire) {
                    return Step::Next;
                }
                Step::Read
            }
            Err(error) => self.recover(format!("Microphone monitoring unavailable: {error}")),
        }
    }

    /// Tell the listener why there is no audio and retry in two seconds.
    fn recover(&mut self, message: String) -> Step {
        if self.tx.force_send(Event::Recovering(message)).is_err() {
            return Step::Stop;
        }
        self.retry_at = std::time::Instant::now() + Duration::from_secs(2);
        Step::Next
    }

    /// Read the capture and send a frame once a whole window has arrived.
    fn analyze_next(&mut self) -> Step {
        let Some(current) = self.capture.as_mut() else {
            return Step::Next;
        };
        if let Err(error) = current.pump() {
            self.release_capture();
            if self.active.load(Ordering::Acquire) && !self.stop.load(Ordering::Acquire) {
                return self.recover(format!("Microphone monitoring interrupted: {error}"));
            }
            return Step::Next;
        }
        if !current.ready() {
            return Step::Next;
        }
        current.copy_window_into(&mut self.window);
        let mut frame = self.analyzer.analyze_samples(&self.window);
        frame.captured_at = current.captured_at;
        frame.capture_epoch = self.capture_epoch;
        if self.config.hop_levels {
            frame.rms_db = current.rms_db;
            frame.peak_db = current.peak_db;
        }
        // Latest-value delivery: after a slow UI frame, show the present,
        // not a queue of obsolete microphone levels.
        if self.tx.force_send(Event::Frame(frame)).is_err() {
            return Step::Stop;
        }
        Step::Next
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(miri, ignore)]
    fn paused_monitor_shutdown_wakes_worker() {
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let caller = thread::spawn(move || {
            let monitor = AudioMonitor::start(MonitorConfig::default());
            thread::sleep(Duration::from_millis(50));
            monitor.shutdown();
            done_tx.send(()).unwrap();
        });
        done_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("shutdown must wake a paused worker without a capture child");
        caller.join().unwrap();
    }

    #[test]
    #[cfg_attr(miri, ignore)]
    fn drop_never_joins_blocked_worker() {
        let (events_tx, events_rx) = async_channel::bounded::<Event>(1);
        let capture_child = big_os_kit::subprocess::BigSubprocessSpec::builder()
            .program("sleep")
            .arg("30")
            .build()
            .spawn()
            .expect("spawn contract capture child");
        let capture_child = Arc::new(Mutex::new(capture_child));
        let capture_observer = capture_child.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (worker_done_tx, worker_done_rx) = std::sync::mpsc::channel::<()>();
        let worker = thread::spawn(move || {
            let _ = release_rx.recv();
            let _ = worker_done_tx.send(());
        });
        let monitor = AudioMonitor {
            events_rx,
            stop: Arc::new(AtomicBool::new(false)),
            active: Arc::new(AtomicBool::new(true)),
            capture_child: Arc::new(Mutex::new(Some(capture_child))),
            worker: Some(worker),
        };
        let (drop_returned_tx, drop_returned_rx) = std::sync::mpsc::channel::<()>();
        let dropper = thread::spawn(move || {
            drop(monitor);
            let _ = drop_returned_tx.send(());
        });

        let returned_without_worker = drop_returned_rx
            .recv_timeout(Duration::from_millis(250))
            .is_ok();
        let capture_was_killed = exits_within(&capture_observer, Duration::from_secs(1));
        let _ = release_tx.send(());
        worker_done_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("detached reaper must let the worker finish");
        dropper.join().expect("drop caller must not panic");
        drop(events_tx);

        assert!(returned_without_worker);
        assert!(capture_was_killed);
    }

    fn exits_within(child: &Mutex<BigSubprocessChild>, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if child
                .lock()
                .unwrap()
                .try_wait()
                .expect("poll contract capture child")
                .is_some()
            {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}
