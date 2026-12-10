#!/usr/bin/env bash
# Build the macOS installer package (.pkg) from the staged beta folder made by package_macos.sh.
# Output: target/dist/schachtel-<version>-macos-beta.pkg
# Usage (macOS only): scripts/package_macos_pkg.sh
#   run scripts/package_macos.sh first (it builds and ad-hoc signs target/dist/schachtel-<version>-macos-beta/)
# Installs system-wide (asks for the administrator password):
#   /Library/Audio/Plug-Ins/CLAP/schachtel.clap
#   /Library/Audio/Plug-Ins/VST3/schachtel.vst3
#   /Library/Audio/Plug-Ins/Components/schachtel.component
#   /Applications/schachtel.app
#   /Applications/schachtel/{schachtel-import,LICENSE,THIRD_PARTY_NOTICES.txt}
# The package is not signed with a Developer ID and not notarized (same as the zip).
set -euo pipefail
cd "$(dirname "$0")/.."

if [ "$(uname)" != "Darwin" ]; then
  echo "package_macos_pkg.sh needs macOS (pkgbuild, productbuild)." >&2
  exit 1
fi

version=$(sed -n '/^\[workspace\.package\]/,/^\[/s/^version *= *"\([^"]*\)".*/\1/p' Cargo.toml | head -n 1)
if [ -z "$version" ]; then
  echo "Could not read the workspace version from Cargo.toml" >&2
  exit 1
fi

name="schachtel-$version-macos-beta"
stage="target/dist/$name"
pkg="target/dist/$name.pkg"
work="target/dist/pkg-work"

for item in schachtel.clap schachtel.vst3 schachtel.component schachtel.app \
            schachtel-import LICENSE THIRD_PARTY_NOTICES.txt; do
  if [ ! -e "$stage/$item" ]; then
    echo "Missing $stage/$item. Run scripts/package_macos.sh first." >&2
    exit 1
  fi
done

rm -rf "$work" "$pkg"
root="$work/root"
mkdir -p "$root/Library/Audio/Plug-Ins/CLAP" "$root/Library/Audio/Plug-Ins/VST3" \
         "$root/Library/Audio/Plug-Ins/Components" "$root/Applications/schachtel" "$work/scripts"

# ditto keeps the bundle structure and the ad-hoc signatures.
ditto "$stage/schachtel.clap" "$root/Library/Audio/Plug-Ins/CLAP/schachtel.clap"
ditto "$stage/schachtel.vst3" "$root/Library/Audio/Plug-Ins/VST3/schachtel.vst3"
ditto "$stage/schachtel.component" "$root/Library/Audio/Plug-Ins/Components/schachtel.component"
ditto "$stage/schachtel.app" "$root/Applications/schachtel.app"
cp "$stage/schachtel-import" "$stage/LICENSE" "$stage/THIRD_PARTY_NOTICES.txt" "$root/Applications/schachtel/"

# Clear the quarantine flag (Gatekeeper) and make macOS rescan Audio Units.
cat > "$work/scripts/postinstall" <<'POST'
#!/bin/sh
for p in /Library/Audio/Plug-Ins/CLAP/schachtel.clap /Library/Audio/Plug-Ins/VST3/schachtel.vst3 \
         /Library/Audio/Plug-Ins/Components/schachtel.component /Applications/schachtel.app \
         /Applications/schachtel; do
  xattr -dr com.apple.quarantine "$p" 2>/dev/null || true
done
killall -9 AudioComponentRegistrar 2>/dev/null || true
exit 0
POST
chmod +x "$work/scripts/postinstall"

pkgbuild --root "$root" --scripts "$work/scripts" --identifier com.github.beatsex.schachtel \
  --version "$version" --install-location / --ownership recommended "$work/schachtel-component.pkg"

cat > "$work/distribution.xml" <<DIST
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>schachtel $version (beta)</title>
  <license file="LICENSE"/>
  <options customize="never" require-scripts="false" hostArchitectures="arm64,x86_64"/>
  <domains enable_anywhere="false" enable_localSystem="true"/>
  <choices-outline><line choice="default"/></choices-outline>
  <choice id="default" title="schachtel"><pkg-ref id="com.github.beatsex.schachtel"/></choice>
  <pkg-ref id="com.github.beatsex.schachtel" version="$version">schachtel-component.pkg</pkg-ref>
</installer-gui-script>
DIST

mkdir -p "$work/resources"
cp LICENSE "$work/resources/LICENSE"
productbuild --distribution "$work/distribution.xml" --resources "$work/resources" \
  --package-path "$work" "$pkg"

pkgutil --check-signature "$pkg" || true
pkgutil --payload-files "$pkg" | grep -q "schachtel.component" || { echo "payload check failed" >&2; exit 1; }
rm -rf "$work"
echo "Built package: $pkg"
shasum -a 256 "$pkg"
