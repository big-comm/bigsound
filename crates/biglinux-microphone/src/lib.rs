//! `biglinux-microphone`: AI-powered microphone noise reduction for PipeWire.
//!
//! This crate exposes the domain logic (settings model, filter-chain generator,
//! PipeWire graph manipulation, audio monitor) used by both the GTK4 GUI
//! (`biglinux-microphone`) and the CLI (`biglinux-microphone-cli`).
//!
//! `subprocess` runs every program the crate starts, by argv within a
//! timeout; it is MIT-licensed, with the text in `src/subprocess/LICENSE`.

/// Persistent application settings: typed model + JSON load/save.
pub mod config;

/// PipeWire / WirePlumber filter-chain and routing configuration generator.
pub mod pipeline;

/// Runtime services: PipeWire client, filter-chain lifecycle, audio monitor.
pub mod services;

/// End-to-end diagnostic probe (mirrors `biglinux-microphone-cli doctor`).
pub mod diagnostics;

/// Argv-only program runs with a timeout, bounded capture and child reaping (MIT).
pub mod subprocess;

/// Microphone auto-gain **policy** (no PCM, no hardware I/O; off by default).
pub mod gain_policy;

/// Automatic mic-level control loop (off-RT; drives the policy + source volume).
pub mod agc;

/// VoxLock's recorded voice and whether VoxLock can run here.
pub mod voice_print;
