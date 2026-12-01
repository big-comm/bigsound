//! PipeWire graph queries and controls used by the app and CLI.

mod cards;
mod live;
mod module;
mod source_watch;
mod sources;
pub(crate) use source_watch::SourceWatch;

pub use cards::recover_capture;
pub(crate) use live::{graph_snapshot, live_control};
pub use module::{AGC_UNIT, set_unit_running};
pub use sources::{
    Source, has_capture_consumer, link_dump, set_default_source, set_source_volume,
    snapshot as snapshot_sources,
};

/// The raw `pw-cli ls Node` text, or an empty string when the daemon does not
/// answer. For `diagnostics`, which greps it for node names and treats an
/// unreachable daemon as "the node is not there".
#[must_use]
pub fn graph_nodes_dump() -> String {
    sources::pw_cli_ls_node().unwrap_or_default()
}
