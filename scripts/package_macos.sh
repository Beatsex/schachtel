#!/usr/bin/env bash
# Package the macOS beta zip: ad-hoc-signed CLAP, VST3, AU, standalone app and preset importer,
# plus install.command, README-BETA.txt, LICENSE and THIRD_PARTY_NOTICES.txt.
# Output: target/dist/schachtel-<version>-macos-beta.zip
# Usage (macOS only): scripts/package_macos.sh [--skip-build]
#   default      runs scripts/wrap_clap.sh and the release builds of schachtel-standalone and schachtel-import
#   --skip-build use what is already in target/bundled and target/release
set -euo pipefail
cd "$(dirname "$0")/.."

skip_build=0
case "${1:-}" in
  "") ;;
  --skip-build) skip_build=1 ;;
  *) echo "usage: $0 [--skip-build]" >&2; exit 2 ;;
esac

if [ "$(uname)" != "Darwin" ]; then
  echo "package_macos.sh needs macOS (codesign, ditto)." >&2
  exit 1
fi

if [ "$skip_build" = 0 ]; then
  scripts/wrap_clap.sh
  cargo build -p schachtel-plugin --release --bin schachtel-standalone
  cargo build -p schachtel-import --release --bin schachtel-import
fi

bundled=target/bundled
release=target/release
for item in \
  "$bundled/schachtel.clap" "$bundled/schachtel.vst3" "$bundled/schachtel.component" \
  "$release/schachtel-standalone" "$release/schachtel-import" \
  LICENSE installer/macos/THIRD_PARTY_NOTICES.txt installer/macos/install.command; do
  if [ ! -e "$item" ]; then
    echo "Missing build artifact required for the package: $item" >&2
    exit 1
  fi
done

# Workspace version from [workspace.package] in Cargo.toml.
version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)
if [ -z "$version" ]; then
  echo "Could not read the workspace version from Cargo.toml" >&2
  exit 1
fi

name="schachtel-$version-macos-beta"
stage="target/dist/$name"
zip="target/dist/$name.zip"
rm -rf "$stage" "$zip"
mkdir -p "$stage"

# Architectures of the shipped binaries (arm64 on the CI runner, unless built universal).
archs=$(lipo -archs "$release/schachtel-standalone")

# Stage copies (ditto keeps bundle structure and attributes); the build outputs stay untouched.
ditto "$bundled/schachtel.clap" "$stage/schachtel.clap"
ditto "$bundled/schachtel.vst3" "$stage/schachtel.vst3"
ditto "$bundled/schachtel.component" "$stage/schachtel.component"
cp "$release/schachtel-import" "$stage/schachtel-import"

# Minimal app bundle for the standalone.
app="$stage/schachtel.app"
mkdir -p "$app/Contents/MacOS"
cp "$release/schachtel-standalone" "$app/Contents/MacOS/schachtel-standalone"
cat > "$app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleDevelopmentRegion</key><string>en</string>
  <key>CFBundleExecutable</key><string>schachtel-standalone</string>
  <key>CFBundleIdentifier</key><string>com.github.beatsex.schachtel.standalone</string>
  <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
  <key>CFBundleName</key><string>schachtel</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>11.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST

# Ad-hoc signing (no Developer ID, no notarization): inner Mach-O files first, then each bundle.
sign() { codesign --force --sign - --timestamp=none "$@"; }
for bundle in "$stage/schachtel.clap" "$stage/schachtel.vst3" "$stage/schachtel.component" "$app"; do
  while IFS= read -r -d '' inner; do
    sign "$inner"
  done < <(find "$bundle" -type f \( -path '*/Contents/MacOS/*' -o -name '*.dylib' \) -print0)
  sign --deep "$bundle"
done
sign "$stage/schachtel-import"

for item in schachtel.clap schachtel.vst3 schachtel.component schachtel.app schachtel-import; do
  codesign --verify --deep --strict --verbose=1 "$stage/$item"
done

cp installer/macos/install.command "$stage/install.command"
chmod +x "$stage/install.command"
cp LICENSE "$stage/LICENSE"
cp installer/macos/THIRD_PARTY_NOTICES.txt "$stage/THIRD_PARTY_NOTICES.txt"

cat > "$stage/README-BETA.txt" <<README
schachtel $version - macOS BETA
================================

schachtel is a polyphonic, MPE-capable synthesizer (CLAP, VST3, Audio Unit and standalone).
This is a BETA test build for macOS ($archs). Expect rough edges.

It is signed ad-hoc and NOT notarized by Apple, so macOS Gatekeeper may block it until the
quarantine flag is cleared. The install script does that for you.

What is in this folder
  schachtel.clap        CLAP plug-in
  schachtel.vst3        VST3 plug-in (loads the CLAP, keep both installed)
  schachtel.component   Audio Unit (loads the CLAP, keep both installed)
  schachtel.app         standalone app
  schachtel-import      command-line preset importer (.vital, .SerumPreset)
  install.command       installer script
  LICENSE               GPL-3.0-or-later
  THIRD_PARTY_NOTICES.txt  licenses of the components inside schachtel

Install (recommended)
  1. Unzip the package.
  2. Double-click install.command. If macOS refuses to open it, right-click it, choose Open,
     then Open again. Or run it in Terminal:  ./install.command
  3. Restart your DAW and rescan plug-ins.

The script copies into your user folders (no administrator password needed) and can be run again
at any time; it replaces the previous copy:
  ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
  ~/Library/Audio/Plug-Ins/VST3/schachtel.vst3
  ~/Library/Audio/Plug-Ins/Components/schachtel.component
  ~/Applications/schachtel.app
  ~/Applications/schachtel/schachtel-import

Install by hand (fallback)
  Copy the items to the folders above, then clear the quarantine flag in Terminal:
    xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/CLAP/schachtel.clap
    xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/schachtel.vst3
    xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/Components/schachtel.component
    xattr -dr com.apple.quarantine ~/Applications/schachtel.app
  Then restart your DAW. For the Audio Unit you can also run:  killall -9 AudioComponentRegistrar

Uninstall
  Delete the items listed above.

Report problems
  Open an issue with the forms at https://github.com/Beatsex/schachtel/issues/new/choose
  and tell us your macOS version, Mac model, DAW and plug-in format.
README

mkdir -p target/dist
ditto -c -k --keepParent "$stage" "$zip"
echo "Built package: $zip"
shasum -a 256 "$zip"
