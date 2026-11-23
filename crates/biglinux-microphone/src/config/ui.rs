//! Settings the window keeps for the person.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UiConfig {
    /// This account had the old system-wide sound filter on, which became a
    /// per-program choice in BigSound and was turned off. The window says so
    /// until the person dismisses the note.
    pub output_filter_notice: bool,
}
