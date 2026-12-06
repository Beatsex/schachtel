//! The committed notices file must match Cargo.lock and the license texts.

#[test]
fn third_party_notices_are_up_to_date() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let fresh = gen_notices::generate(&root).unwrap();
    // Compare independent of line endings (Git may check out CRLF on Windows).
    let on_disk =
        std::fs::read_to_string(root.join(gen_notices::NOTICES_PATH)).unwrap_or_default().replace("\r\n", "\n");
    assert!(on_disk == fresh, "{} is stale: run `cargo run -p gen-notices`", gen_notices::NOTICES_PATH);
}

#[test]
fn notices_name_the_required_components() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let text = gen_notices::generate(&root).unwrap();
    for needle in [
        "nih_plug ",
        "ISC License",
        "clap-wrapper (VST3 wrapper)",
        "VST3 SDK 3.8.0",
        "Steinberg Media Technologies",
        "Microsoft WebView2 SDK loader",
        "Geist font",
        "SIL OPEN FONT LICENSE",
        "Apache License",
        "wry ",
    ] {
        assert!(text.contains(needle), "notices lack {needle:?}");
    }
}
