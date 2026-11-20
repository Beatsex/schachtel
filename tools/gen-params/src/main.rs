//! `cargo run -p gen-params` regenerates the plugin parameter declarations.

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let path = root.join(gen_params::PLUGIN_PARAMS_PATH);
    let code = gen_params::generate_plugin_params();
    if let Err(e) = std::fs::write(&path, code) {
        eprintln!("error: {}: {e}", path.display());
        std::process::exit(1);
    }
    println!("wrote {}", path.display());
}
