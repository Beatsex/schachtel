#!/usr/bin/env bash
# Build schachtel.clap, then VST3 (and AUv2 on macOS) with clap-wrapper.
# Output: target/bundled/schachtel.clap, schachtel.vst3 (+ schachtel.component on macOS).
# Needs: Rust, CMake ≥ 3.21, a C++17 compiler, git (the wrapper fetches the CLAP/VST3 SDKs).
# Usage: scripts/wrap_clap.sh [--install]   (--install copies into the per-user plugin folders)
set -euo pipefail
cd "$(dirname "$0")/.."

cargo xtask bundle schachtel-plugin --release
cmake -S wrapper -B target/wrapper -DCMAKE_BUILD_TYPE=Release
cmake --build target/wrapper --config Release --parallel

out=target/bundled
vst3=$(find target/wrapper -maxdepth 3 -name 'schachtel.vst3' -print -quit)
rm -rf "$out/schachtel.vst3" && cp -R "$vst3" "$out/"
if [[ "$(uname)" == "Darwin" ]]; then
  au=$(find target/wrapper -maxdepth 3 -name 'schachtel.component' -print -quit)
  rm -rf "$out/schachtel.component" && cp -R "$au" "$out/"
fi
echo "Built:" && ls -d "$out"/schachtel.*

if [[ "${1:-}" == "--install" ]]; then
  if [[ "$(uname)" == "Darwin" ]]; then
    clap_dir=~/Library/Audio/Plug-Ins/CLAP; vst3_dir=~/Library/Audio/Plug-Ins/VST3
    mkdir -p ~/Library/Audio/Plug-Ins/Components
    rm -rf ~/Library/Audio/Plug-Ins/Components/schachtel.component
    cp -R "$out/schachtel.component" ~/Library/Audio/Plug-Ins/Components/
  else
    clap_dir=~/.clap; vst3_dir=~/.vst3
  fi
  mkdir -p "$clap_dir" "$vst3_dir"
  rm -rf "$clap_dir/schachtel.clap" "$vst3_dir/schachtel.vst3"
  cp -R "$out/schachtel.clap" "$clap_dir/" && cp -R "$out/schachtel.vst3" "$vst3_dir/"
  echo "Installed into $clap_dir and $vst3_dir"
fi
