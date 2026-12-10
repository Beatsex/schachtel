//! Editor state saved with the host project: the theme and the name of the loaded preset.
//! It never affects the sound, so it lives outside the `Patch` and outside `.schachtel` files.

use serde::{Deserialize, Serialize};

/// Persisted as the plugin state field `editor`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct EditorState {
    /// `"bone"`, `"obsidian"`, `"dark"`, `"vellum"`, `"slate"` or `"canopy"`; empty (new instances) = Slate; older projects' `"monolith"` = Bone.
    #[serde(default)]
    pub theme: String,
    /// Key of the preset loaded last (`init`, `factory/<file>`, `user/<file>`; older projects
    /// stored a factory preset's name); empty = Init (all defaults).
    #[serde(default)]
    pub preset: String,
    /// Editor size factor (one of [`ZOOMS`]; 0 in older projects = 1).
    #[serde(default)]
    pub zoom: f32,
}

/// Editor sizes offered in Settings.
pub const ZOOMS: [f32; 5] = [0.75, 0.9, 1.0, 1.25, 1.5];

impl EditorState {
    /// The size factor, snapped to the nearest offered one.
    pub fn zoom(&self) -> f32 {
        snap_zoom(self.zoom)
    }
}

/// `z` snapped to the nearest of [`ZOOMS`] (anything unusable = 1).
pub fn snap_zoom(z: f32) -> f32 {
    if !(z.is_finite() && z > 0.0) {
        return 1.0;
    }
    ZOOMS.iter().copied().min_by(|a, b| (a - z).abs().total_cmp(&(b - z).abs())).unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_snaps_and_defaults() {
        assert_eq!(EditorState::default().zoom(), 1.0);
        assert_eq!(snap_zoom(1.3), 1.25);
        assert_eq!(snap_zoom(9.0), 1.5);
        assert_eq!(snap_zoom(f32::NAN), 1.0);
        let old: EditorState = serde_json::from_str(r#"{"theme":"vellum","preset":"FM Glass Bell"}"#).unwrap();
        assert_eq!(old.zoom(), 1.0);
    }
}
