//! The committed notices files must match Cargo.lock and the license texts.

fn root() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn third_party_notices_are_up_to_date() {
    let root = root();
    for platform in gen_notices::PLATFORMS {
        let fresh = gen_notices::generate(&root, platform).unwrap();
        // Compare independent of line endings (Git may check out CRLF on Windows).
        let on_disk = std::fs::read_to_string(root.join(platform.path)).unwrap_or_default().replace("\r\n", "\n");
        assert!(on_disk == fresh, "{} is stale: run `cargo run -p gen-notices`", platform.path);
    }
}

#[test]
fn notices_name_the_required_components() {
    let root = root();
    let common = [
        "nih_plug ",
        "ISC License",
        "VST3 SDK 3.8.0",
        "Steinberg Media Technologies",
        "Geist font",
        "SIL OPEN FONT LICENSE",
        "Apache License",
        "wry ",
    ];
    let windows = gen_notices::generate(&root, &gen_notices::WINDOWS).unwrap();
    for needle in common.iter().chain(&["clap-wrapper (VST3 wrapper)", "Microsoft WebView2 SDK loader"]) {
        assert!(windows.contains(needle), "Windows notices lack {needle:?}");
    }
    let mac = gen_notices::generate(&root, &gen_notices::MACOS).unwrap();
    for needle in common.iter().chain(&["clap-wrapper (VST3 + AUv2 wrapper)", "Apple AudioUnitSDK", "CLAP SDK 1.2.10"])
    {
        assert!(mac.contains(needle), "macOS notices lack {needle:?}");
    }
    assert!(!mac.contains("WebView2"), "macOS notices must not list the Windows-only WebView2 SDK");
}

#[test]
fn linux_notices_cover_the_clap_only() {
    let linux = gen_notices::generate(&root(), &gen_notices::LINUX).unwrap();
    for needle in ["nih_plug ", "ISC License", "Rust standard library", "Geist font", "SIL OPEN FONT LICENSE"] {
        assert!(linux.contains(needle), "Linux notices lack {needle:?}");
    }
    for absent in ["WebView2", "clap-wrapper", "VST3 SDK", "AudioUnitSDK"] {
        assert!(!linux.contains(absent), "Linux notices must not list {absent:?} (not in the CLAP)");
    }
}
