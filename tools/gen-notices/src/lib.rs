//! Third-party notices for the Windows installer: every crate compiled into the shipped binaries
//! (`schachtel-plugin` and `schachtel-import`, normal dependencies, Windows x64 target, versions
//! from Cargo.lock) with its license texts, plus the components that don't come from Cargo
//! (clap-wrapper, CLAP, VST3 and WebView2 SDKs, the Rust standard library, adapted fundsp code,
//! fonts).
//!
//! License texts come from the crate sources Cargo downloaded (`LICENSE*`, `LICENCE*`, `COPYING*`,
//! `NOTICE*`, `UNLICENSE*`); crates that ship none use the text named in `CRATE_TEXTS`.
//! Identical texts are printed once with every component that uses them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// The generated file, relative to the workspace root.
pub const NOTICES_PATH: &str = "installer/windows/THIRD_PARTY_NOTICES.txt";

/// The binaries the installer ships.
const SHIPPED: [&str; 2] = ["schachtel-plugin", "schachtel-import"];

/// The installer's target.
const TARGET: &str = "x86_64-pc-windows-msvc";

/// Crates whose sources hold no license file: (crate, text relative to the workspace root).
const CRATE_TEXTS: &[(&str, &str)] = &[
    ("dasp_sample", "installer/licenses/crates/dasp_sample.txt"),
    ("nih_plug_derive", "vendor/nih-plug/LICENSE"),
    ("webview2-com", "installer/licenses/crates/webview2-com.txt"),
    ("webview2-com-macros", "installer/licenses/crates/webview2-com.txt"),
    ("webview2-com-sys", "installer/licenses/crates/webview2-com.txt"),
];

/// A component that doesn't come from Cargo.
struct Extra {
    name: &'static str,
    version: &'static str,
    license: &'static str,
    /// Texts, relative to the workspace root.
    texts: &'static [&'static str],
}

const EXTRAS: &[Extra] = &[
    Extra {
        name: "Rust standard library",
        version: "",
        license: "MIT OR Apache-2.0",
        texts: &["installer/licenses/rust-LICENSE-MIT.txt", "installer/licenses/rust-LICENSE-APACHE.txt"],
    },
    Extra {
        name: "clap-wrapper (VST3 wrapper)",
        version: "c3a2531",
        license: "MIT",
        texts: &["installer/licenses/clap-wrapper-LICENSE.txt"],
    },
    Extra {
        name: "Microsoft WebView2 SDK loader (linked by webview2-com-sys)",
        version: "",
        license: "BSD-3-Clause",
        texts: &["installer/licenses/webview2-sdk-LICENSE.txt", "installer/licenses/webview2-sdk-NOTICE.txt"],
    },
    Extra { name: "CLAP SDK", version: "1.2.10", license: "MIT", texts: &["installer/licenses/clap-LICENSE.txt"] },
    Extra { name: "VST3 SDK", version: "3.8.0", license: "MIT", texts: &["installer/licenses/vst3sdk-LICENSE.txt"] },
    Extra {
        name: "fundsp (adapted Moog ladder code)",
        version: "0.23",
        license: "MIT OR Apache-2.0",
        texts: &["installer/licenses/fundsp-LICENSE-MIT.txt", "installer/licenses/rust-LICENSE-APACHE.txt"],
    },
    Extra { name: "Geist font", version: "", license: "OFL-1.1", texts: &["ui/editor/fonts/OFL-Geist.txt"] },
    Extra { name: "Geist Mono font", version: "", license: "OFL-1.1", texts: &["ui/editor/fonts/OFL-GeistMono.txt"] },
    Extra {
        name: "Instrument Serif font",
        version: "",
        license: "OFL-1.1",
        texts: &["ui/editor/fonts/OFL-InstrumentSerif.txt"],
    },
];

/// One shipped component and its license texts.
struct Component {
    label: String,
    license: String,
    texts: Vec<String>,
}

/// Line endings to `\n`, trailing spaces and blank edges removed, so identical licenses group.
fn normalize(text: &str) -> String {
    text.replace("\r\n", "\n").lines().map(str::trim_end).collect::<Vec<_>>().join("\n").trim().to_string()
}

fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map(|t| normalize(&t)).map_err(|e| format!("{}: {e}", path.display()))
}

fn is_license_file(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    ["LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE"].iter().any(|p| n.starts_with(p))
}

/// The license texts in a crate's source folder, sorted by file name.
fn crate_texts(dir: &Path) -> Result<Vec<String>, String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.file_name().and_then(|n| n.to_str()).is_some_and(is_license_file))
        .collect();
    files.sort();
    files.iter().map(|p| read(p)).collect()
}

fn cargo_metadata(root: &Path) -> Result<Value, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .current_dir(root)
        .args(["metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata output: {e}"))
}

/// The crates compiled into the shipped binaries (normal dependencies only), without the
/// workspace's own crates.
fn shipped_crates(root: &Path, meta: &Value) -> Result<Vec<Component>, String> {
    let packages: BTreeMap<&str, &Value> =
        meta["packages"].as_array().into_iter().flatten().filter_map(|p| Some((p["id"].as_str()?, p))).collect();
    let nodes: BTreeMap<&str, &Value> = meta["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|n| Some((n["id"].as_str()?, n)))
        .collect();
    let members: BTreeSet<&str> =
        meta["workspace_members"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();

    let mut stack: Vec<&str> = packages
        .iter()
        .filter(|(_, p)| SHIPPED.contains(&p["name"].as_str().unwrap_or("")))
        .map(|(id, _)| *id)
        .collect();
    let mut seen = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        for dep in nodes.get(id).and_then(|n| n["deps"].as_array()).into_iter().flatten() {
            let normal = dep["dep_kinds"].as_array().into_iter().flatten().any(|k| k["kind"].is_null());
            if let (true, Some(pkg)) = (normal, dep["pkg"].as_str()) {
                stack.push(pkg);
            }
        }
    }

    let mut out = Vec::new();
    for id in seen.into_iter().filter(|id| !members.contains(id)) {
        let p = packages[id];
        let name = p["name"].as_str().unwrap_or_default();
        let dir =
            Path::new(p["manifest_path"].as_str().unwrap_or_default()).parent().unwrap_or(Path::new("")).to_path_buf();
        let mut texts = crate_texts(&dir)?;
        if texts.is_empty() {
            match CRATE_TEXTS.iter().find(|(n, _)| *n == name) {
                Some((_, file)) => texts.push(read(&root.join(file))?),
                None => {
                    return Err(format!(
                        "{name} ships no license file: add its text to installer/licenses/crates/ and CRATE_TEXTS"
                    ))
                }
            }
        }
        let license = p["license"].as_str().unwrap_or("see text").to_string();
        out.push(Component { label: format!("{name} {}", p["version"].as_str().unwrap_or_default()), license, texts });
    }
    Ok(out)
}

/// The full notices text.
pub fn generate(root: &Path) -> Result<String, String> {
    let meta = cargo_metadata(root)?;
    let mut components = shipped_crates(root, &meta)?;
    components.sort_by(|a, b| a.label.cmp(&b.label));
    for e in EXTRAS {
        let texts = e.texts.iter().map(|t| read(&root.join(t))).collect::<Result<_, _>>()?;
        let label = if e.version.is_empty() { e.name.to_string() } else { format!("{} {}", e.name, e.version) };
        components.push(Component { label, license: e.license.into(), texts });
    }

    // Each distinct text once, in order of first use, with everything that uses it.
    let mut order: Vec<&str> = Vec::new();
    let mut users: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for c in &components {
        for t in &c.texts {
            let u = users.entry(t).or_default();
            if u.is_empty() {
                order.push(t);
            }
            u.push(&c.label);
        }
    }

    let rule = "=".repeat(78);
    let mut s = String::new();
    s.push_str("schachtel: third-party notices (Windows x64)\n\n");
    s.push_str("schachtel itself is licensed under GPL-3.0-or-later (see LICENSE.txt). It contains the\n");
    s.push_str("components below, under their own licenses. Generated by `cargo run -p gen-notices`\n");
    s.push_str("from Cargo.lock; do not edit by hand.\n\n");
    s.push_str(&rule);
    s.push_str("\nComponents\n");
    s.push_str(&rule);
    s.push('\n');
    let width = components.iter().map(|c| c.label.len()).max().unwrap_or(0);
    for c in &components {
        s.push_str(&format!("{:width$}  {}\n", c.label, c.license));
    }
    for t in order {
        s.push('\n');
        s.push_str(&rule);
        s.push_str("\nUsed by: ");
        s.push_str(&users[t].join(", "));
        s.push('\n');
        s.push_str(&rule);
        s.push_str("\n\n");
        s.push_str(t);
        s.push('\n');
    }
    Ok(s)
}
