//! Factory presets built into the plugin (the files in `assets/presets`), so the editor can step
//! through them without file access. Same `.schachtel` format every front end reads.

use schachtel_core::Patch;

/// `(file name, JSON)` of every factory preset, in browse order.
const FACTORY: &[(&str, &str)] = &[
    ("01_wide_saw_stack.schachtel", include_str!("../../../assets/presets/01_wide_saw_stack.schachtel")),
    ("02_fm_glass_bell.schachtel", include_str!("../../../assets/presets/02_fm_glass_bell.schachtel")),
    ("03_tine_keys.schachtel", include_str!("../../../assets/presets/03_tine_keys.schachtel")),
    ("04_ring_metal.schachtel", include_str!("../../../assets/presets/04_ring_metal.schachtel")),
    ("05_sub_bass.schachtel", include_str!("../../../assets/presets/05_sub_bass.schachtel")),
    ("06_breath_pad.schachtel", include_str!("../../../assets/presets/06_breath_pad.schachtel")),
    ("07_mpe_morph_lead.schachtel", include_str!("../../../assets/presets/07_mpe_morph_lead.schachtel")),
    ("08_growl_fm.schachtel", include_str!("../../../assets/presets/08_growl_fm.schachtel")),
    ("09_hollow_square.schachtel", include_str!("../../../assets/presets/09_hollow_square.schachtel")),
    ("10_inharmonic_drone.schachtel", include_str!("../../../assets/presets/10_inharmonic_drone.schachtel")),
];

/// Name shown for the all-defaults patch.
pub const INIT: &str = "Init";

/// The factory presets, parsed (an unreadable file is skipped; a test keeps them all readable).
pub fn factory() -> Vec<Patch> {
    FACTORY.iter().filter_map(|(_, json)| Patch::from_json(json).ok()).collect()
}

/// The patch named `name` (`""` or [`INIT`] = all defaults).
pub fn by_name(name: &str) -> Option<Patch> {
    if name.is_empty() || name == INIT {
        return Some(Patch::default());
    }
    factory().into_iter().find(|p| p.meta.name == name)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every file in assets/presets is built in, and every built-in preset parses with a name.
    #[test]
    fn factory_list_matches_the_folder() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/presets");
        let mut files: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .filter_map(|e| e.ok()?.file_name().into_string().ok())
            .filter(|n| n.ends_with(".schachtel"))
            .collect();
        files.sort();
        let listed: Vec<String> = FACTORY.iter().map(|(f, _)| f.to_string()).collect();
        assert_eq!(files, listed, "add new presets to FACTORY in presets.rs");
        let all = factory();
        assert_eq!(all.len(), FACTORY.len());
        assert!(all.iter().all(|p| !p.meta.name.is_empty() && p.meta.name != INIT));
        assert_eq!(by_name(&all[1].meta.name).unwrap(), all[1]);
        assert_eq!(by_name("").unwrap(), Patch::default());
        assert!(by_name("no such preset").is_none());
    }
}
