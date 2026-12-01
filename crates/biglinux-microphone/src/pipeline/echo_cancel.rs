//! The echo canceler's nodes, which BigSound's WirePlumber script loads
//! (`bigsound.echo-cancel` in `configs/wireplumber/80-bigsound.conf.in`).

/// `node.name` of the canceler's source, the smart filter of the
/// microphone it captures.
pub const EC_SOURCE_NAME: &str = "echo-cancel-source";
/// The canceler's capture stream, which WirePlumber links to that
/// microphone.
pub const EC_CAPTURE_NODE_NAME: &str = "echo-cancel-capture";
/// `node.latency` the microphone's measurements assume of a chain node
/// (block-agnostic LADSPA, so any value is safe). The canceler's own
/// quantum is pinned separately to its block.
pub(crate) const AEC_NODE_LATENCY: &str = "960/48000";
