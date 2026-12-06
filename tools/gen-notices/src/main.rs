//! `cargo run -p gen-notices`: rewrite the third-party notices file from Cargo.lock.

fn main() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    match gen_notices::generate(&root) {
        Ok(text) => {
            let path = root.join(gen_notices::NOTICES_PATH);
            std::fs::write(&path, text).expect("write notices");
            println!("wrote {}", gen_notices::NOTICES_PATH);
        }
        Err(e) => {
            eprintln!("gen-notices: {e}");
            std::process::exit(1);
        }
    }
}
