//! `biglinux-microphone`: AI-powered microphone noise reduction for PipeWire.
//!
//! This crate exposes the domain logic (settings model, filter-chain generator,
//! PipeWire graph manipulation, audio monitor) behind the command line
//! (`biglinux-microphone-cli`), which BigSound's window and the Plasma
//! applet run, and behind `bigsound doctor`.
//!
//! Every program the crate starts runs through `big_os_kit::subprocess`,
//! by argv within a timeout.
#![warn(clippy::pedantic)]
#![allow(
    clippy::module_name_repetitions,
    clippy::must_use_candidate,
    clippy::missing_errors_doc,
    clippy::missing_panics_doc,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    clippy::cast_possible_wrap,
    clippy::doc_markdown,
    clippy::wildcard_imports,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::option_if_let_else,
    clippy::needless_pass_by_value,
    clippy::too_many_lines,
    clippy::struct_excessive_bools,
    clippy::fn_params_excessive_bools,
    clippy::float_cmp,
    reason = "pedantic lints that only restate how the engine casts samples and names modules"
)]
#![warn(
    clippy::rc_buffer,
    clippy::rc_mutex,
    clippy::verbose_file_reads,
    clippy::unseparated_literal_suffix,
    clippy::ptr_as_ptr,
    trivial_numeric_casts
)]
#![deny(clippy::not_unsafe_ptr_arg_deref)]

/// Persistent application settings: typed model + JSON load/save.
pub mod config;

/// PipeWire / WirePlumber filter-chain and routing configuration generator.
pub mod pipeline;

/// Runtime services: PipeWire client, filter-chain lifecycle, audio monitor.
pub mod services;

/// End-to-end diagnostic probe (mirrors `biglinux-microphone-cli doctor`).
pub mod diagnostics;

/// Microphone auto-gain **policy** (no PCM, no hardware I/O; off by default).
pub mod gain_policy;

/// Automatic mic-level control loop (off-RT; drives the policy + source volume).
pub mod agc;
