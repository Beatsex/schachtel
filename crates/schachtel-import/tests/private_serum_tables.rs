//! Checks the WAV loaders against wavetables the user saved from Serum. The files are
//! third-party content, so they live only in the git-ignored `tests/fixtures/private/serum-wt/`;
//! without them this test does nothing.

use std::path::PathBuf;

#[test]
fn serum_tables_load_in_importer_and_core() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/private/serum-wt");
    let Ok(rd) = std::fs::read_dir(&dir) else { return };
    let mut paths: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths.iter().filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"))) {
        let bytes = std::fs::read(p).unwrap();
        let imp = schachtel_import::wavetable::read_wavetable_wav(&bytes, None);
        let core = schachtel_core::tables::load_wav(p);
        eprintln!(
            "{}: import {:?} core {:?}",
            p.display(),
            imp.as_ref().map(|t| (t.frames.len(), t.source_frame_size, t.had_clm_chunk)),
            core.as_ref().map(|t| t.num_frames())
        );
        let imp = imp.unwrap();
        assert!(imp.had_clm_chunk);
        assert_eq!(core.unwrap().num_frames(), imp.frames.len());
    }
}
