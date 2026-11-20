// SPDX-FileCopyrightText: 2026 BigLinux contributors
// SPDX-License-Identifier: MIT

#![deny(missing_docs)]

//! GTK-free OS-level contracts for BigLinux Rust apps.
//!
//! Split out of `big-app-kit` so CLI tools and non-GUI library crates
//! (camera/audio pipelines, PTY, launchers, integrations) can reuse the
//! same typed primitives without pulling in gtk4/libadwaita/relm4.
//!
//! - [`subprocess`]: argv-form subprocess specs with timeout, capture,
//!   redaction, allow-list, and a spawn-handle for long-running children.
//! - [`storage`]: atomic JSON persistence (temp + rename) and a versioned
//!   forward-migration envelope.
//!
//! `big-app-kit` re-exports these modules unchanged, so existing
//! `big_app_kit::{subprocess, storage}` paths keep working.

/// Atomic JSON persistence helpers.
pub mod storage;
/// Safe subprocess argv specs and spawn handles.
pub mod subprocess;
