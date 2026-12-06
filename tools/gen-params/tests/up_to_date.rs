//! The committed generated file must match the registry.

#[test]
fn plugin_params_are_up_to_date() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    // Compare independent of line endings (Git may check out CRLF on Windows).
    let on_disk =
        std::fs::read_to_string(root.join(gen_params::PLUGIN_PARAMS_PATH)).unwrap_or_default().replace("\r\n", "\n");
    assert!(
        on_disk == gen_params::generate_plugin_params(),
        "{} is stale: run `cargo run -p gen-params`",
        gen_params::PLUGIN_PARAMS_PATH
    );
}

#[test]
fn parameter_reference_is_up_to_date() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let on_disk =
        std::fs::read_to_string(root.join(gen_params::REFERENCE_PATH)).unwrap_or_default().replace("\r\n", "\n");
    assert!(
        on_disk == gen_params::generate_reference(),
        "{} is stale: run `cargo run -p gen-params`",
        gen_params::REFERENCE_PATH
    );
}
