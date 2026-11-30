//! Editor state saved with the host project: the theme and the name of the loaded preset.
//! It never affects the sound, so it lives outside the `Patch` and outside `.schachtel` files.

use serde::{Deserialize, Serialize};

/// Persisted as the plugin state field `editor`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditorState {
    /// `"dark"` (default) or `"vellum"`.
    #[serde(default)]
    pub theme: String,
    /// Name of the factory preset loaded last; empty = Init (all defaults).
    #[serde(default)]
    pub preset: String,
}
