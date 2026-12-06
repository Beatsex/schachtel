# Third-party licenses (build and shipped code)

| Component | Use | License | Notes |
|---|---|---|---|
| nih-plug (`nih_plug`, `nih_plug_derive`), rev `de42101` | CLAP + standalone wrapper | ISC | Vendored in `vendor/nih-plug` with two fixes (`SCHACHTEL_PATCHES.md`). Built with `default-features = false`: the `vst3` feature (GPLv3 `vst3-sys`) is never compiled. |
| fundsp 0.23 (adapted code, not a dependency) | Moog ladder structure and coefficient formulas in `schachtel-dsp::filter` (`MoogLadder`, `MoogCoefs`) | MIT / Apache-2.0 | Author Sami Perttu (crate metadata; the LICENSE-MIT file names no holder). Adapted with block-ramped coefficients, fast `tanh` and denormal flush. |
| clap-sys | CLAP bindings (via nih-plug) | MIT / Apache-2.0 | |
| baseview, cpal, midir, jack (crate) | standalone audio/MIDI/window (via nih-plug) | MIT / Apache-2.0 | |
| free-audio/clap-wrapper, rev `c3a2531` | VST3 / AUv2 from the CLAP | MIT | Fetched at CMake configure time (`wrapper/CMakeLists.txt`). |
| CLAP SDK 1.2.10 | headers for clap-wrapper | MIT | Fetched by clap-wrapper. |
| Steinberg VST3 SDK 3.8.0 | VST3 wrapper | MIT (since 3.8, Oct 2025) | Fetched by clap-wrapper. "VST" is a Steinberg trademark: follow their logo/naming guidelines in marketing. |
| Apple AudioUnitSDK | AUv2 wrapper (macOS) | Apache-2.0 | Fetched by clap-wrapper on macOS. |
| realfft / rustfft | FFT | MIT / Apache-2.0 | |
| wide | SIMD | Zlib / Apache-2.0 / MIT | |
| rtrb | lock-free ring buffer | MIT / Apache-2.0 | |
| hound | WAV I/O | Apache-2.0 | |
| serde, serde_json | patch/state JSON | MIT / Apache-2.0 | |
| wry 0.58 (+ its WebView2 / WKWebView bindings) | editor webview (macOS, Windows) | MIT / Apache-2.0 | |
| Microsoft WebView2 SDK (`WebView2LoaderStatic.lib`, shipped inside the `webview2-com-sys` crate) | WebView2 loader, linked into the Windows plugin/standalone | BSD-3-Clause | License + NOTICE from the Microsoft.Web.WebView2 NuGet package (1.0.3650.58) in `installer/licenses/`. |
| Geist, Geist Mono (Vercel), Instrument Serif | editor fonts, embedded in the page (`ui/editor/fonts.css`) | SIL OFL 1.1 | License texts in `ui/editor/fonts/`; latin subset from the @fontsource packages (`scripts/gen_fonts_css.sh`). OFL allows embedding in software; the fonts are not sold on their own. |
| criterion, approx, assert_no_alloc | dev only (benches/tests) | MIT / Apache-2.0, Apache-2.0, BSD-2-Clause | not shipped |

Validation tools (not shipped): clap-validator (MIT), pluginval (GPLv3, run as an external program only).

## Notices shipped with the Windows installer

`installer/windows/THIRD_PARTY_NOTICES.txt` lists every crate compiled into the shipped binaries
(`schachtel-plugin`, `schachtel-import`; Windows x64; versions from `Cargo.lock`) with its license
texts, plus clap-wrapper, the CLAP, VST3 and WebView2 SDKs, the Rust standard library, the adapted fundsp
code and the three fonts. The installer puts it and `LICENSE.txt` (the GPL) in the install folder.

- Regenerate after any dependency change: `cargo run -p gen-notices`. The test
  `tools/gen-notices/tests/up_to_date.rs` fails while the committed file is stale.
- Texts come from the crate sources Cargo downloaded. Texts that aren't there (crates that ship no
  license file, the SDKs fetched by CMake, the Rust standard library) live in `installer/licenses/`;
  a crate without a license file makes the generator fail until its text is added there.
- The Windows CI job installs the built installer into a temp folder and checks both files.
- AudioUnitSDK (Apache-2.0) is macOS-only and not in the Windows notices.
