//! `cargo run -p gen-notices`: rewrite the third-party notices files (Windows, macOS and Linux) from Cargo.lock.

fn main() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    for platform in gen_notices::PLATFORMS {
        match gen_notices::generate(&root, platform) {
            Ok(text) => {
                let path = root.join(platform.path);
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).expect("create notices folder");
                }
                std::fs::write(&path, text).expect("write notices");
                println!("wrote {}", platform.path);
            }
            Err(e) => {
                eprintln!("gen-notices ({}): {e}", platform.path);
                std::process::exit(1);
            }
        }
    }
}
