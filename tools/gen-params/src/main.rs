//! `cargo run -p gen-params` regenerates the plugin parameter declarations and the parameter
//! reference.

use std::path::PathBuf;

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for (rel, text) in [
        (gen_params::PLUGIN_PARAMS_PATH, gen_params::generate_plugin_params()),
        (gen_params::REFERENCE_PATH, gen_params::generate_reference()),
    ] {
        let path = root.join(rel);
        if let Err(e) = std::fs::write(&path, text) {
            eprintln!("error: {}: {e}", path.display());
            std::process::exit(1);
        }
        println!("wrote {}", path.display());
    }
}
