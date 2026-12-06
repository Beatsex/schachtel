//! Third-party notices for the Windows installer, the macOS beta package and the Linux CLAP zip: every
//! crate compiled into the shipped binaries (`schachtel-plugin` and, except on Linux, `schachtel-import`, normal dependencies, versions
//! from Cargo.lock; macOS = union of the aarch64 and x86_64 targets) with its license texts, plus the
//! components that don't come from Cargo (clap-wrapper, CLAP, VST3, AudioUnit and WebView2 SDKs, the
//! Rust standard library, adapted fundsp code, fonts).
//!
//! License texts come from the crate sources Cargo downloaded (`LICENSE*`, `LICENCE*`, `COPYING*`,
//! `NOTICE*`, `UNLICENSE*`); crates that ship none use the text named in `CRATE_TEXTS`.
//! Identical texts are printed once with every component that uses them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;

use serde_json::Value;

/// Which OS a notices file is for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Os {
    Windows,
    MacOs,
    Linux,
}

/// One generated notices file.
pub struct Platform {
    pub os: Os,
    /// The generated file, relative to the workspace root.
    pub path: &'static str,
    /// Rust targets whose dependency sets are merged.
    targets: &'static [&'static str],
    /// Workspace packages whose dependencies are listed.
    shipped: &'static [&'static str],
    /// First line of the file.
    title: &'static str,
    /// Name of the GPL file shipped next to the notices.
    license_file: &'static str,
}

/// Notices for the Windows installer (Windows x64).
pub const WINDOWS: Platform = Platform {
    os: Os::Windows,
    path: "installer/windows/THIRD_PARTY_NOTICES.txt",
    targets: &["x86_64-pc-windows-msvc"],
    shipped: &SHIPPED,
    title: "Windows x64",
    license_file: "LICENSE.txt",
};

/// Notices for the macOS beta zip (universal: arm64 + x86_64).
pub const MACOS: Platform = Platform {
    os: Os::MacOs,
    path: "installer/macos/THIRD_PARTY_NOTICES.txt",
    targets: &["aarch64-apple-darwin", "x86_64-apple-darwin"],
    shipped: &SHIPPED,
    title: "macOS arm64 + x86_64",
    license_file: "LICENSE",
};

/// Notices for the unofficial Linux zip (x86_64, the CLAP only).
pub const LINUX: Platform = Platform {
    os: Os::Linux,
    path: "installer/linux/THIRD_PARTY_NOTICES.txt",
    targets: &["x86_64-unknown-linux-gnu"],
    shipped: &["schachtel-plugin"],
    title: "Linux x86_64 (CLAP)",
    license_file: "LICENSE",
};

/// Every notices file `cargo run -p gen-notices` writes.
pub const PLATFORMS: [&Platform; 3] = [&WINDOWS, &MACOS, &LINUX];

/// The binaries the Windows installer and the macOS zip ship.
const SHIPPED: [&str; 2] = ["schachtel-plugin", "schachtel-import"];

/// Crates whose sources hold no license file: (crate, texts relative to the workspace root).
/// `block` ships no license anywhere (its repository has none either); it uses the MIT text of
/// the same author's `objc` crate.
const CRATE_TEXTS: &[(&str, &[&str])] = &[
    ("dasp_sample", &["installer/licenses/crates/dasp_sample.txt"]),
    ("nih_plug_derive", &["vendor/nih-plug/LICENSE"]),
    ("webview2-com", &["installer/licenses/crates/webview2-com.txt"]),
    ("webview2-com-macros", &["installer/licenses/crates/webview2-com.txt"]),
    ("webview2-com-sys", &["installer/licenses/crates/webview2-com.txt"]),
    ("block", &["installer/licenses/crates/block.txt"]),
    ("malloc_buf", &["installer/licenses/crates/malloc_buf.txt"]),
    // objc2 family: objc2, block2, objc2-foundation, objc2-encode are MIT only ...
    ("objc2", &["installer/licenses/crates/objc2-MIT.txt"]),
    ("block2", &["installer/licenses/crates/objc2-MIT.txt"]),
    ("objc2-foundation", &["installer/licenses/crates/objc2-MIT.txt"]),
    ("objc2-encode", &["installer/licenses/crates/objc2-MIT.txt"]),
    // ... the others are Zlib OR Apache-2.0 OR MIT.
    ("objc2-app-kit", OBJC2_TRIO),
    ("objc2-core-foundation", OBJC2_TRIO),
    ("objc2-exception-helper", OBJC2_TRIO),
    ("objc2-web-kit", OBJC2_TRIO),
    ("dispatch2", OBJC2_TRIO),
    // symphonia ships no license file; its repository's LICENSE (MPL-2.0, tag v0.5.4).
    ("symphonia", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-bundle-flac", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-bundle-mp3", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-codec-pcm", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-codec-vorbis", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-core", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-format-ogg", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-format-riff", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-metadata", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
    ("symphonia-utils-xiph", &["installer/licenses/crates/symphonia-MPL-2.0.txt"]),
];

const OBJC2_TRIO: &[&str] = &[
    "installer/licenses/crates/objc2-ZLIB.txt",
    "installer/licenses/crates/objc2-APACHE.txt",
    "installer/licenses/crates/objc2-MIT.txt",
];

/// A component that doesn't come from Cargo.
struct Extra {
    /// Platforms that ship it.
    os: &'static [Os],
    name: &'static str,
    version: &'static str,
    license: &'static str,
    /// Texts, relative to the workspace root.
    texts: &'static [&'static str],
}

const EXTRAS: &[Extra] = &[
    Extra {
        os: &[Os::Windows, Os::MacOs, Os::Linux],
        name: "Rust standard library",
        version: "",
        license: "MIT OR Apache-2.0",
        texts: &["installer/licenses/rust-LICENSE-MIT.txt", "installer/licenses/rust-LICENSE-APACHE.txt"],
    },
    Extra {
        os: &[Os::Windows],
        name: "clap-wrapper (VST3 wrapper)",
        version: "c3a2531",
        license: "MIT",
        texts: &["installer/licenses/clap-wrapper-LICENSE.txt"],
    },
    Extra {
        os: &[Os::MacOs],
        name: "clap-wrapper (VST3 + AUv2 wrapper)",
        version: "c3a2531",
        license: "MIT",
        texts: &["installer/licenses/clap-wrapper-LICENSE.txt"],
    },
    Extra {
        os: &[Os::MacOs],
        name: "Apple AudioUnitSDK (AUv2 wrapper)",
        version: "",
        license: "Apache-2.0",
        texts: &["installer/licenses/audiounitsdk-LICENSE.txt"],
    },
    Extra {
        os: &[Os::Windows],
        name: "Microsoft WebView2 SDK loader (linked by webview2-com-sys)",
        version: "",
        license: "BSD-3-Clause",
        texts: &["installer/licenses/webview2-sdk-LICENSE.txt", "installer/licenses/webview2-sdk-NOTICE.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs],
        name: "CLAP SDK",
        version: "1.2.10",
        license: "MIT",
        texts: &["installer/licenses/clap-LICENSE.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs],
        name: "VST3 SDK",
        version: "3.8.0",
        license: "MIT",
        texts: &["installer/licenses/vst3sdk-LICENSE.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs, Os::Linux],
        name: "fundsp (adapted Moog ladder code)",
        version: "0.23",
        license: "MIT OR Apache-2.0",
        texts: &["installer/licenses/fundsp-LICENSE-MIT.txt", "installer/licenses/rust-LICENSE-APACHE.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs, Os::Linux],
        name: "Geist font",
        version: "",
        license: "OFL-1.1",
        texts: &["ui/editor/fonts/OFL-Geist.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs, Os::Linux],
        name: "Geist Mono font",
        version: "",
        license: "OFL-1.1",
        texts: &["ui/editor/fonts/OFL-GeistMono.txt"],
    },
    Extra {
        os: &[Os::Windows, Os::MacOs, Os::Linux],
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

fn cargo_metadata(root: &Path, target: &str) -> Result<Value, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .current_dir(root)
        .args(["metadata", "--format-version", "1", "--locked", "--filter-platform", target])
        .output()
        .map_err(|e| format!("cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!("cargo metadata failed: {}", String::from_utf8_lossy(&out.stderr)));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("cargo metadata output: {e}"))
}

/// The crates compiled into the shipped binaries (normal dependencies only), without the
/// workspace's own crates.
fn shipped_crates(root: &Path, meta: &Value, shipped: &[&str]) -> Result<Vec<Component>, String> {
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
        .filter(|(_, p)| shipped.contains(&p["name"].as_str().unwrap_or("")))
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
                Some((_, files)) => {
                    for file in *files {
                        texts.push(read(&root.join(file))?);
                    }
                }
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
pub fn generate(root: &Path, platform: &Platform) -> Result<String, String> {
    // Union over the platform's targets, one entry per crate version.
    let mut by_label: BTreeMap<String, Component> = BTreeMap::new();
    for target in platform.targets {
        let meta = cargo_metadata(root, target)?;
        for c in shipped_crates(root, &meta, platform.shipped)? {
            by_label.entry(c.label.clone()).or_insert(c);
        }
    }
    let mut components: Vec<Component> = by_label.into_values().collect();
    components.sort_by(|a, b| a.label.cmp(&b.label));
    for e in EXTRAS.iter().filter(|e| e.os.contains(&platform.os)) {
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
    s.push_str(&format!("schachtel: third-party notices ({})\n\n", platform.title));
    s.push_str(&format!(
        "schachtel itself is licensed under GPL-3.0-or-later (see {}). It contains the\n",
        platform.license_file
    ));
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
