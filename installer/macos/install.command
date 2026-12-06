#!/usr/bin/env bash
# Installs the schachtel beta for the current user. Double-click it in Finder, or run it in Terminal.
# No sudo. Safe to run again: every item is replaced cleanly.
#
# Installed:
#   schachtel.clap       -> ~/Library/Audio/Plug-Ins/CLAP/
#   schachtel.vst3       -> ~/Library/Audio/Plug-Ins/VST3/
#   schachtel.component  -> ~/Library/Audio/Plug-Ins/Components/   (Audio Unit)
#   schachtel.app        -> ~/Applications/                         (standalone)
#   schachtel-import     -> ~/Applications/schachtel/               (preset importer, + LICENSE and notices)
set -euo pipefail
cd "$(dirname "$0")"

plugins="$HOME/Library/Audio/Plug-Ins"
apps="$HOME/Applications"
tools="$apps/schachtel"

# Copy $1 into directory $2 (created if missing), replacing an existing copy, and clear quarantine.
install_item() {
  local src="$1" dest_dir="$2" name
  name="$(basename "$src")"
  if [ ! -e "$src" ]; then
    echo "error: $src is missing from this folder; unzip the whole package first." >&2
    exit 1
  fi
  mkdir -p "$dest_dir"
  rm -rf "${dest_dir:?}/$name"
  cp -R "$src" "$dest_dir/"
  xattr -dr com.apple.quarantine "$dest_dir/$name" 2>/dev/null || true
  echo "  $dest_dir/$name"
}

echo "Installing schachtel (beta) for $USER:"
install_item schachtel.clap "$plugins/CLAP"
install_item schachtel.vst3 "$plugins/VST3"
install_item schachtel.component "$plugins/Components"
install_item schachtel.app "$apps"
install_item schachtel-import "$tools"
install_item LICENSE "$tools"
install_item THIRD_PARTY_NOTICES.txt "$tools"

# Make macOS rescan Audio Units (it restarts the registrar by itself).
killall -9 AudioComponentRegistrar 2>/dev/null || true

cat <<MSG

Done. Next steps:
  - Restart your DAW and rescan plug-ins (CLAP, VST3 and Audio Units each have their own scan).
  - The VST3 and the Audio Unit load the CLAP, so all three stay installed together.
  - Standalone: open ~/Applications/schachtel.app (first start: right-click > Open if macOS asks).
  - Preset importer: ~/Applications/schachtel/schachtel-import (run it in Terminal).
  - Problems? See README-BETA.txt for how to report them.
MSG
