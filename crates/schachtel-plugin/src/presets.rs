//! Presets the editor browses: Init, the factory presets built into the plugin (`assets/presets`)
//! and the user's own presets in a folder (`Documents/schachtel/Presets`). Same `.schachtel`
//! format every front end reads. Everything here runs on the GUI thread, never in `process`.

use std::path::{Path, PathBuf};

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
    ("11_granular_cloud.schachtel", include_str!("../../../assets/presets/11_granular_cloud.schachtel")),
    ("12_granular_swarm.schachtel", include_str!("../../../assets/presets/12_granular_swarm.schachtel")),
    ("13_spectral_freeze.schachtel", include_str!("../../../assets/presets/13_spectral_freeze.schachtel")),
    ("14_spectral_glass.schachtel", include_str!("../../../assets/presets/14_spectral_glass.schachtel")),
    ("15_acid_ladder.schachtel", include_str!("../../../assets/presets/15_acid_ladder.schachtel")),
    ("16_vowel_formant.schachtel", include_str!("../../../assets/presets/16_vowel_formant.schachtel")),
    ("17_modulated_wobble.schachtel", include_str!("../../../assets/presets/17_modulated_wobble.schachtel")),
    ("18_paulstretch_cathedral.schachtel", include_str!("../../../assets/presets/18_paulstretch_cathedral.schachtel")),
    ("19_spectral_vocoder.schachtel", include_str!("../../../assets/presets/19_spectral_vocoder.schachtel")),
    ("20_supersaw_glide.schachtel", include_str!("../../../assets/presets/20_supersaw_glide.schachtel")),
    ("21_dub_chord_rack.schachtel", include_str!("../../../assets/presets/21_dub_chord_rack.schachtel")),
    ("22_arp_acid_seq.schachtel", include_str!("../../../assets/presets/22_arp_acid_seq.schachtel")),
    // Hyperpop bank
    ("23_hp_glitter_supersaw.schachtel", include_str!("../../../assets/presets/23_hp_glitter_supersaw.schachtel")),
    ("24_hp_rubber_fm_bass.schachtel", include_str!("../../../assets/presets/24_hp_rubber_fm_bass.schachtel")),
    (
        "25_hp_sugar_formant_pluck.schachtel",
        include_str!("../../../assets/presets/25_hp_sugar_formant_pluck.schachtel"),
    ),
    ("26_hp_crystal_cloud_pad.schachtel", include_str!("../../../assets/presets/26_hp_crystal_cloud_pad.schachtel")),
    // UKG / House bank
    ("27_ukg_house_keys.schachtel", include_str!("../../../assets/presets/27_ukg_house_keys.schachtel")),
    (
        "28_ukg_stutter_granular_vox.schachtel",
        include_str!("../../../assets/presets/28_ukg_stutter_granular_vox.schachtel"),
    ),
    ("29_ukg_warm_reese_sub.schachtel", include_str!("../../../assets/presets/29_ukg_warm_reese_sub.schachtel")),
    (
        "30_ukg_nostalgic_drift_pad.schachtel",
        include_str!("../../../assets/presets/30_ukg_nostalgic_drift_pad.schachtel"),
    ),
    // Electroclash bank
    (
        "31_ec_electroclash_rage_lead.schachtel",
        include_str!("../../../assets/presets/31_ec_electroclash_rage_lead.schachtel"),
    ),
    ("32_ec_abrasive_sync_stab.schachtel", include_str!("../../../assets/presets/32_ec_abrasive_sync_stab.schachtel")),
    ("33_ec_crushed_hyper_arp.schachtel", include_str!("../../../assets/presets/33_ec_crushed_hyper_arp.schachtel")),
    ("34_ec_blown_sub_808.schachtel", include_str!("../../../assets/presets/34_ec_blown_sub_808.schachtel")),
    // Funk bank
    ("35_fk_snappy_clav_keys.schachtel", include_str!("../../../assets/presets/35_fk_snappy_clav_keys.schachtel")),
    ("36_fk_rubber_ladder_bass.schachtel", include_str!("../../../assets/presets/36_fk_rubber_ladder_bass.schachtel")),
    (
        "37_fk_talkbox_formant_lead.schachtel",
        include_str!("../../../assets/presets/37_fk_talkbox_formant_lead.schachtel"),
    ),
    ("38_fk_brassy_poly_stabs.schachtel", include_str!("../../../assets/presets/38_fk_brassy_poly_stabs.schachtel")),
    // IDM / Acid bank
    ("39_idm_ambient_warm_pad.schachtel", include_str!("../../../assets/presets/39_idm_ambient_warm_pad.schachtel")),
    ("40_idm_drill_acid_303.schachtel", include_str!("../../../assets/presets/40_idm_drill_acid_303.schachtel")),
    ("41_idm_glass_fm_chimes.schachtel", include_str!("../../../assets/presets/41_idm_glass_fm_chimes.schachtel")),
    ("42_idm_stretch_ghost.schachtel", include_str!("../../../assets/presets/42_idm_stretch_ghost.schachtel")),
    // Botanica bank
    (
        "43_bt_moss_granular_shimmer.schachtel",
        include_str!("../../../assets/presets/43_bt_moss_granular_shimmer.schachtel"),
    ),
    (
        "44_bt_dewdrop_crystal_bells.schachtel",
        include_str!("../../../assets/presets/44_bt_dewdrop_crystal_bells.schachtel"),
    ),
    ("45_bt_garden_tape_keys.schachtel", include_str!("../../../assets/presets/45_bt_garden_tape_keys.schachtel")),
    ("46_bt_sunlit_chime_arp.schachtel", include_str!("../../../assets/presets/46_bt_sunlit_chime_arp.schachtel")),
    ("47_acid_diode_squelch.schachtel", include_str!("../../../assets/presets/47_acid_diode_squelch.schachtel")),
];

/// Name shown for the all-defaults patch.
pub const INIT: &str = "Init";
/// Key of the all-defaults patch.
pub const INIT_KEY: &str = "init";
const FACTORY_PREFIX: &str = "factory/";
const USER_PREFIX: &str = "user/";
const EXT: &str = "schachtel";

/// One browsable preset.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    /// Stable key: `init`, `factory/<file>` or `user/<file>`.
    pub key: String,
    /// Display name.
    pub name: String,
    /// `"factory"` or `"user"` (Init counts as factory).
    pub group: &'static str,
    /// Author, category and comment from the preset's metadata (empty for Init).
    pub author: String,
    pub category: String,
    pub comment: String,
    /// Browser tags from the preset's metadata.
    pub tags: Vec<String>,
}

impl Entry {
    fn new(key: String, name: String, group: &'static str, meta: &schachtel_core::patch::PatchMeta) -> Self {
        Entry {
            key,
            name,
            group,
            author: meta.author.clone(),
            category: meta.category.clone(),
            comment: meta.comment.clone(),
            tags: meta.tags.clone(),
        }
    }
}

/// Tags as typed (comma or semicolon separated): trimmed, duplicates (any case) dropped, at most
/// 8 of up to 24 characters.
pub fn parse_tags(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for t in text.split([',', ';']) {
        let t: String = t.trim().chars().take(24).collect();
        if !t.is_empty() && !out.iter().any(|o| o.eq_ignore_ascii_case(&t)) && out.len() < 8 {
            out.push(t);
        }
    }
    out
}

const FAVORITES_FILE: &str = "favorites.json";

/// The favourite preset keys saved in `dir` (empty when none or unreadable).
pub fn favorites(dir: Option<&Path>) -> std::collections::BTreeSet<String> {
    let Some(dir) = dir else { return Default::default() };
    std::fs::read_to_string(dir.join(FAVORITES_FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Vec<String>>(&t).ok())
        .map(|v| v.into_iter().collect())
        .unwrap_or_default()
}

/// Mark preset `key` as a favourite (or not) in `dir`. Written to a temporary file first.
pub fn set_favorite(dir: &Path, key: &str, on: bool) -> Result<(), SaveError> {
    let mut set = favorites(Some(dir));
    let changed = if on { set.insert(key.to_string()) } else { set.remove(key) };
    if !changed {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|e| SaveError::Io(e.to_string()))?;
    let list: Vec<&String> = set.iter().collect();
    let text = serde_json::to_string_pretty(&list).map_err(|e| SaveError::Io(e.to_string()))?;
    let tmp = dir.join(format!("{FAVORITES_FILE}.tmp"));
    std::fs::write(&tmp, text).map_err(|e| SaveError::Io(e.to_string()))?;
    std::fs::rename(&tmp, dir.join(FAVORITES_FILE)).map_err(|e| SaveError::Io(e.to_string()))
}

/// The factory presets, parsed (an unreadable file is skipped; a test keeps them all readable).
pub fn factory() -> Vec<Patch> {
    FACTORY.iter().filter_map(|(_, json)| Patch::from_json(json).ok()).collect()
}

/// The user preset folder: `$SCHACHTEL_PRESET_DIR` if set, else `<home>/Documents/schachtel/Presets`.
pub fn user_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SCHACHTEL_PRESET_DIR") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(Path::new(&home).join("Documents").join("schachtel").join("Presets"))
}

/// The user wavetable export folder: `$SCHACHTEL_WAVETABLE_DIR` if set, else
/// `<home>/Documents/schachtel/Wavetables`.
pub fn wavetables_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("SCHACHTEL_WAVETABLE_DIR") {
        return Some(PathBuf::from(d));
    }
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    Some(Path::new(&home).join("Documents").join("schachtel").join("Wavetables"))
}

/// User presets in `dir`, sorted by name (unreadable files are skipped).
fn user_entries(dir: &Path) -> Vec<(Entry, Patch)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<(Entry, Patch)> = rd
        .filter_map(|e| {
            let path = e.ok()?.path();
            if path.extension()? != EXT {
                return None;
            }
            let file = path.file_name()?.to_str()?.to_string();
            let patch = Patch::from_json(&std::fs::read_to_string(&path).ok()?).ok()?;
            let name = if patch.meta.name.is_empty() {
                path.file_stem()?.to_str()?.to_string()
            } else {
                patch.meta.name.clone()
            };
            Some((Entry::new(format!("{USER_PREFIX}{file}"), name, "user", &patch.meta), patch))
        })
        .collect();
    out.sort_by_key(|(e, _)| e.name.to_lowercase());
    out
}

/// Every preset in browse order: Init, factory, then the user folder `dir`.
pub fn list(dir: Option<&Path>) -> Vec<Entry> {
    let mut v = vec![Entry::new(INIT_KEY.into(), INIT.into(), "factory", &Default::default())];
    for (file, json) in FACTORY {
        if let Ok(p) = Patch::from_json(json) {
            v.push(Entry::new(format!("{FACTORY_PREFIX}{file}"), p.meta.name.clone(), "factory", &p.meta));
        }
    }
    if let Some(d) = dir {
        v.extend(user_entries(d).into_iter().map(|(e, _)| e));
    }
    v
}

/// The preset with `key` and its display name. Accepts the bare factory names an earlier version
/// saved (`""` = Init). User keys must name a plain file inside `dir`.
pub fn load(key: &str, dir: Option<&Path>) -> Option<(String, Patch)> {
    if key.is_empty() || key == INIT_KEY || key == INIT {
        return Some((INIT.into(), Patch::default()));
    }
    if let Some(file) = key.strip_prefix(FACTORY_PREFIX) {
        let (_, json) = FACTORY.iter().find(|(f, _)| *f == file)?;
        let p = Patch::from_json(json).ok()?;
        return Some((p.meta.name.clone(), p));
    }
    if let Some(file) = key.strip_prefix(USER_PREFIX) {
        if !is_plain_file_name(file) {
            return None;
        }
        let path = dir?.join(file);
        let p = Patch::from_json(&std::fs::read_to_string(&path).ok()?).ok()?;
        let name =
            if p.meta.name.is_empty() { file.trim_end_matches(".schachtel").to_string() } else { p.meta.name.clone() };
        return Some((name, p));
    }
    // Earlier versions stored the factory preset's display name.
    factory().into_iter().find(|p| p.meta.name == key).map(|p| (p.meta.name.clone(), p))
}

/// The key a [`load`] of `key` stands for (bare legacy names → `factory/<file>`).
pub fn canonical_key(key: &str) -> String {
    if key.is_empty() || key == INIT {
        return INIT_KEY.into();
    }
    if key.contains('/') {
        return key.into();
    }
    FACTORY
        .iter()
        .find(|(_, json)| Patch::from_json(json).map(|p| p.meta.name == key).unwrap_or(false))
        .map(|(f, _)| format!("{FACTORY_PREFIX}{f}"))
        .unwrap_or_else(|| key.into())
}

fn is_plain_file_name(f: &str) -> bool {
    !f.is_empty() && !f.contains(['/', '\\']) && f != "." && f != ".." && !f.starts_with('.')
}

/// File name for a preset called `name`: letters, digits, space, `-`, `_` kept, the rest dropped.
pub fn file_name_for(name: &str) -> Option<String> {
    let stem: String = name
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
        .collect::<String>()
        .trim()
        .chars()
        .take(64)
        .collect();
    (!stem.is_empty()).then(|| format!("{stem}.{EXT}"))
}

/// Why a save failed.
#[derive(Debug, PartialEq)]
pub enum SaveError {
    /// Name has no usable characters.
    BadName,
    /// A preset with that file name exists and `overwrite` was false.
    Exists,
    /// No user folder (no home directory).
    NoFolder,
    /// File system error (text for the user).
    Io(String),
}

impl SaveError {
    /// Error code and text for the editor.
    pub fn code_text(self) -> (&'static str, String) {
        match self {
            Self::BadName => ("name", "Use letters or digits in the name.".into()),
            Self::Exists => ("exists", "A preset with this name exists.".into()),
            Self::NoFolder => ("folder", "No Documents folder found.".into()),
            Self::Io(t) => ("io", t),
        }
    }
}

/// Save `patch` as user preset `name` in `dir`; returns its key.
pub fn save(dir: &Path, name: &str, mut patch: Patch, overwrite: bool) -> Result<String, SaveError> {
    let file = file_name_for(name).ok_or(SaveError::BadName)?;
    let path = dir.join(&file);
    if path.exists() && !overwrite {
        return Err(SaveError::Exists);
    }
    std::fs::create_dir_all(dir).map_err(|e| SaveError::Io(e.to_string()))?;
    patch.meta.name = name.trim().to_string();
    if patch.meta.author.is_empty() {
        patch.meta.author = "user".into();
    }
    // Write next to it, then rename, so a crash never leaves half a preset.
    let tmp = dir.join(format!(".{file}.tmp"));
    std::fs::write(&tmp, patch.to_json()).map_err(|e| SaveError::Io(e.to_string()))?;
    std::fs::rename(&tmp, &path).map_err(|e| SaveError::Io(e.to_string()))?;
    Ok(format!("{USER_PREFIX}{file}"))
}

/// The file of user preset `key` inside `dir`, if `key` names one (never a factory preset, never
/// a path outside `dir`, only `.schachtel` files).
fn user_file(dir: &Path, key: &str) -> Option<PathBuf> {
    let file = key.strip_prefix(USER_PREFIX)?;
    (is_plain_file_name(file) && Path::new(file).extension()? == EXT).then(|| dir.join(file))
}

/// Rename user preset `key` to `name` (display name and file name); returns its new key.
pub fn rename(dir: &Path, key: &str, name: &str) -> Result<String, SaveError> {
    let path = user_file(dir, key).ok_or(SaveError::BadName)?;
    let text = std::fs::read_to_string(&path).map_err(|e| SaveError::Io(e.to_string()))?;
    let patch = Patch::from_json(&text).map_err(|e| SaveError::Io(e.to_string()))?;
    let new_file = file_name_for(name).ok_or(SaveError::BadName)?;
    let same_file = path.file_name().and_then(|f| f.to_str()) == Some(new_file.as_str());
    let new_key = save(dir, name, patch, same_file)?;
    if !same_file {
        std::fs::remove_file(&path).map_err(|e| SaveError::Io(e.to_string()))?;
    }
    Ok(new_key)
}

/// Delete user preset `key` from `dir`.
pub fn delete(dir: &Path, key: &str) -> Result<(), SaveError> {
    let path = user_file(dir, key).ok_or(SaveError::BadName)?;
    std::fs::remove_file(&path).map_err(|e| SaveError::Io(e.to_string()))
}

/// Export `samples` (`1..=256` frames of 2048 samples) as `<name>.wav` with a `clm ` chunk in
/// `dir`. Uses atomic write-then-rename.
pub fn export_wavetable(dir: &Path, name: &str, samples: &[f32], bits: u16) -> Result<PathBuf, String> {
    let preset_file = file_name_for(name).ok_or_else(|| "Use letters or digits in the name.".to_string())?;
    let stem = preset_file.strip_suffix(&format!(".{EXT}")).unwrap_or(&preset_file);
    let file = format!("{stem}.wav");
    let bytes = schachtel_core::wav::encode_wavetable(samples, bits, 1)?;
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(&file);
    let tmp = dir.join(format!(".{file}.tmp"));
    std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_are_trimmed_deduplicated_and_capped() {
        assert_eq!(parse_tags(" Pad, warm;PAD , ,lush"), vec!["Pad", "warm", "lush"]);
        assert_eq!(parse_tags("").len(), 0);
        let many = (0..20).map(|i| format!("t{i}")).collect::<Vec<_>>().join(",");
        assert_eq!(parse_tags(&many).len(), 8);
        assert_eq!(parse_tags(&"x".repeat(60))[0].len(), 24);
    }

    #[test]
    fn favorites_round_trip_in_the_user_folder() {
        let dir = std::env::temp_dir().join(format!("schachtel-fav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        assert!(favorites(Some(&dir)).is_empty());
        set_favorite(&dir, "factory/01_wide_saw_stack.schachtel", true).unwrap();
        set_favorite(&dir, "user/mine.schachtel", true).unwrap();
        set_favorite(&dir, "user/mine.schachtel", false).unwrap();
        let favs = favorites(Some(&dir));
        assert_eq!(favs.len(), 1);
        assert!(favs.contains("factory/01_wide_saw_stack.schachtel"));
        // The file sits among the presets without being listed as one.
        assert!(list(Some(&dir)).iter().all(|e| !e.key.contains("favorites")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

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
        // The Browse page groups by category: every factory preset names one.
        assert!(all.iter().all(|p| !p.meta.category.is_empty()), "factory preset without meta.category");
        let listed = list(None);
        assert!(listed.iter().skip(1).all(|e| !e.category.is_empty() && !e.author.is_empty()));
        let l = list(None);
        assert_eq!(l.len(), 1 + FACTORY.len());
        assert_eq!(load(&l[2].key, None).unwrap().1, all[1]);
        assert_eq!(load("", None).unwrap(), (INIT.to_string(), Patch::default()));
        assert!(load("factory/nope.schachtel", None).is_none());
        // Legacy: bare factory names.
        assert_eq!(load(&all[1].meta.name, None).unwrap().1, all[1]);
        assert_eq!(canonical_key(&all[1].meta.name), l[2].key);
    }

    #[test]
    fn user_presets_save_list_load() {
        let dir = std::env::temp_dir().join(format!("schachtel-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Patch::default();
        p.set(schachtel_core::Pid::Gain, 0.5);
        let key = save(&dir, "  My Pad/../x  ", p.clone(), false).unwrap();
        assert_eq!(key, "user/My Padx.schachtel");
        assert_eq!(save(&dir, "My Pad/../x", p.clone(), false), Err(SaveError::Exists));
        assert!(save(&dir, "My Pad/../x", p.clone(), true).is_ok());
        assert_eq!(save(&dir, " ?! ", p.clone(), false), Err(SaveError::BadName));
        let l = list(Some(&dir));
        let e = l.iter().find(|e| e.group == "user").unwrap();
        assert_eq!((e.key.as_str(), e.name.as_str()), (key.as_str(), "My Pad/../x"));
        let (name, loaded) = load(&key, Some(&dir)).unwrap();
        assert_eq!(name, "My Pad/../x");
        assert!((loaded.value(schachtel_core::Pid::Gain) - 0.5).abs() < 1e-6);
        // Keys can't leave the folder.
        assert!(load("user/../secret.schachtel", Some(&dir)).is_none());
        assert!(load("user/.hidden", Some(&dir)).is_none());
        // Junk in the folder is skipped, not fatal.
        std::fs::write(dir.join("broken.schachtel"), "{").unwrap();
        assert_eq!(list(Some(&dir)).iter().filter(|e| e.group == "user").count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn user_presets_rename_and_delete() {
        let dir = std::env::temp_dir().join(format!("schachtel-presets-rd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut p = Patch::default();
        p.meta.category = "Pad".into();
        let a = save(&dir, "Alpha", p.clone(), false).unwrap();
        let b = save(&dir, "Beta", p.clone(), false).unwrap();
        // Rename keeps the sound and metadata, moves the file.
        let a2 = rename(&dir, &a, "Gamma").unwrap();
        assert_eq!(a2, "user/Gamma.schachtel");
        assert!(load(&a, Some(&dir)).is_none());
        let (name, loaded) = load(&a2, Some(&dir)).unwrap();
        assert_eq!((name.as_str(), loaded.meta.category.as_str()), ("Gamma", "Pad"));
        // Only the display name changes when the file name stays.
        assert_eq!(rename(&dir, &a2, "Gamma!").unwrap(), a2);
        assert_eq!(load(&a2, Some(&dir)).unwrap().0, "Gamma!");
        // No silent overwrite of another preset.
        assert_eq!(rename(&dir, &a2, "Beta"), Err(SaveError::Exists));
        // Delete only user files inside the folder.
        assert_eq!(delete(&dir, "factory/01_init.schachtel"), Err(SaveError::BadName));
        assert_eq!(delete(&dir, "user/../Beta.schachtel"), Err(SaveError::BadName));
        assert_eq!(delete(&dir, "init"), Err(SaveError::BadName));
        assert_eq!(rename(&dir, "user/.x.schachtel", "Y"), Err(SaveError::BadName));
        delete(&dir, &b).unwrap();
        assert!(matches!(delete(&dir, &b), Err(SaveError::Io(_))));
        let users: Vec<String> = list(Some(&dir)).into_iter().filter(|e| e.group == "user").map(|e| e.name).collect();
        assert_eq!(users, ["Gamma!"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn export_wavetable_writes_loadable_clm_wav() {
        let dir = std::env::temp_dir().join(format!("schachtel-wt-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let samples: Vec<f32> =
            (0..2048 * 3).map(|i| (std::f32::consts::TAU * (i % 2048) as f32 / 2048.0).sin()).collect();
        let path = export_wavetable(&dir, "My Table/../1", &samples, 32).unwrap();
        assert_eq!(path, dir.join("My Table1.wav"));
        let wt = schachtel_core::tables::load_wav(&path).unwrap();
        assert_eq!(wt.num_frames(), 3);
        assert!(export_wavetable(&dir, " ?! ", &samples, 16).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
