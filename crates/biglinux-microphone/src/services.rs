//! Runtime services that bridge the domain model to the PipeWire graph.
//!
//! The domain layer (`crate::config`, `crate::pipeline`) is pure data: it
//! computes what *should* be on disk and describes the filter graph we
//! *want*. This module hosts the moving parts that make those intentions
//! real: talking to the PipeWire daemon, loading / unloading modules,
//! watching the graph for new application streams, and forwarding live
//! parameter updates.

/// PipeWire's recorder, which the services run by this path alone.
const PW_CAT: &str = "/usr/bin/pw-cat";

pub mod audio_monitor;
pub mod listen_back;
pub mod pipewire;
pub mod system_audio;

pub mod microphone;

/// The microphones' entries published into BigSound's mirror.
pub mod mirror;

/// Shared verified apply path for all application surfaces.
pub mod reconcile;

pub mod latency;
pub mod preview;
pub mod profiles;

/// VoxLock's recorded voice and whether VoxLock can run here.
pub mod voice_print;
