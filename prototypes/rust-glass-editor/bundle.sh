#!/usr/bin/env bash
# PROTOTYPE — builds glass-clap and wraps it as target/bundled/schachtel-glass-spike.clap
# (macOS: a bundle, ad-hoc signed; Linux: the .so renamed). Windows: see README.
set -euo pipefail
cd "$(dirname "$0")"
cargo build --release -p glass-clap
target="${CARGO_TARGET_DIR:-target}"
out="$target/bundled"
name=schachtel-glass-spike
rm -rf "$out/$name.clap" && mkdir -p "$out"
case "$(uname)" in
  Darwin)
    mkdir -p "$out/$name.clap/Contents/MacOS"
    cp "$target/release/libglass_clap.dylib" "$out/$name.clap/Contents/MacOS/$name"
    cat > "$out/$name.clap/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleExecutable</key><string>$name</string>
  <key>CFBundleIdentifier</key><string>com.github.beatsex.schachtel.glass-spike</string>
  <key>CFBundleName</key><string>$name</string>
  <key>CFBundlePackageType</key><string>BNDL</string>
  <key>CFBundleVersion</key><string>0.0.0</string>
</dict></plist>
PLIST
    printf 'BNDL????' > "$out/$name.clap/Contents/PkgInfo"
    codesign --force --sign - "$out/$name.clap"
    ;;
  *) cp "$target/release/libglass_clap.so" "$out/$name.clap" ;;
esac
echo "built $out/$name.clap"
