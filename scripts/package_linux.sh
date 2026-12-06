#!/usr/bin/env bash
# Package the unofficial Linux zip: the CLAP (no editor on Linux, the host shows its generic
# parameter view), LICENSE, THIRD_PARTY_NOTICES.txt and README-UNOFFICIAL.txt.
# Output: target/dist/schachtel-<version>-linux-x86_64-unofficial-no-editor.zip
# Usage: scripts/package_linux.sh [--skip-build]
#   default      runs `cargo xtask bundle schachtel-plugin --release`
#   --skip-build use what is already in target/bundled
set -euo pipefail
cd "$(dirname "$0")/.."

skip_build=0
case "${1:-}" in
  "") ;;
  --skip-build) skip_build=1 ;;
  *) echo "usage: $0 [--skip-build]" >&2; exit 2 ;;
esac

if [ "$skip_build" = 0 ]; then
  cargo xtask bundle schachtel-plugin --release
fi

for item in target/bundled/schachtel.clap LICENSE installer/linux/THIRD_PARTY_NOTICES.txt; do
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

name="schachtel-$version-linux-x86_64-unofficial-no-editor"
stage="target/dist/$name"
zip="target/dist/$name.zip"
rm -rf "$stage" "$zip"
mkdir -p "$stage"

cp target/bundled/schachtel.clap "$stage/schachtel.clap"
cp LICENSE "$stage/LICENSE"
cp installer/linux/THIRD_PARTY_NOTICES.txt "$stage/THIRD_PARTY_NOTICES.txt"

cat > "$stage/README-UNOFFICIAL.txt" <<README
schachtel $version - unofficial Linux build (CLAP, no editor)
==============================================================

schachtel is a polyphonic, MPE-capable synthesizer. This is an UNOFFICIAL Linux build of the
CLAP plug-in (x86_64). It has NO editor: your host shows its generic parameter view instead.
It is not part of the officially supported releases (Windows and macOS).

Install
  1. Copy schachtel.clap to ~/.clap/  (create the folder if it does not exist).
  2. Restart your DAW and rescan plug-ins.

What is in this folder
  schachtel.clap           CLAP plug-in
  LICENSE                  GPL-3.0-or-later
  THIRD_PARTY_NOTICES.txt  licenses of the components inside schachtel

Uninstall
  Delete ~/.clap/schachtel.clap

Report problems
  Open an issue with the forms at https://github.com/Beatsex/schachtel/issues/new/choose
  and tell us your distribution, DAW and what happened.
README

mkdir -p target/dist
(cd target/dist && zip -rq "$name.zip" "$name")
echo "Built package: $zip"
sha256sum "$zip"
