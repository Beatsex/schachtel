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
| symphonia (core, riff/AIFF, FLAC, MP3, Ogg, Vorbis, PCM) | AIFF / FLAC / MP3 / Ogg decoding for samples and wavetables | MPL-2.0 | Unmodified crates.io releases (source: https://github.com/pdeljanov/Symphonia); license text in `installer/licenses/crates/symphonia-MPL-2.0.txt` (the crates ship none) |
| serde, serde_json | patch/state JSON | MIT / Apache-2.0 | |
| wry 0.58 (+ its WebView2 / WKWebView bindings) | editor webview (macOS, Windows) | MIT / Apache-2.0 | |
| Microsoft WebView2 SDK (`WebView2LoaderStatic.lib`, shipped inside the `webview2-com-sys` crate) | WebView2 loader, linked into the Windows plugin/standalone | BSD-3-Clause | License + NOTICE from the Microsoft.Web.WebView2 NuGet package (1.0.3650.58) in `installer/licenses/`. |
| Geist, Geist Mono (Vercel), Instrument Serif | editor fonts, embedded in the page (`ui/editor/fonts.css`) | SIL OFL 1.1 | License texts in `ui/editor/fonts/`; latin subset from the @fontsource packages (`scripts/gen_fonts_css.sh`). OFL allows embedding in software; the fonts are not sold on their own. |
| criterion, approx, assert_no_alloc | dev only (benches/tests) | MIT / Apache-2.0, Apache-2.0, BSD-2-Clause | not shipped |

Validation tools (not shipped): clap-validator (MIT), pluginval (GPLv3, run as an external program only).

## Notices shipped with the installers

`installer/windows/THIRD_PARTY_NOTICES.txt` (Windows installer) and `installer/macos/THIRD_PARTY_NOTICES.txt`
(macOS beta zip, `scripts/package_macos.sh`) list every crate compiled into the shipped binaries
(`schachtel-plugin`, `schachtel-import`; versions from `Cargo.lock`) with its license texts, plus the
components that don't come from Cargo: clap-wrapper, the CLAP and VST3 SDKs, the Rust standard library,
the adapted fundsp code and the three fonts. Windows adds the WebView2 SDK; macOS adds the Apple
AudioUnitSDK (Apache-2.0, `installer/licenses/audiounitsdk-LICENSE.txt`). The Windows installer puts the
file and `LICENSE.txt` (the GPL) in the install folder; the zip carries `THIRD_PARTY_NOTICES.txt` and `LICENSE`.
The macOS list is the union of the `aarch64-apple-darwin` and `x86_64-apple-darwin` dependency sets
(the universal binary targets both; e.g. `safe_arch` is x86_64 only).
`installer/linux/THIRD_PARTY_NOTICES.txt` (unofficial Linux zip, `scripts/package_linux.sh`) covers the
CLAP only (`schachtel-plugin` on `x86_64-unknown-linux-gnu`): Rust std, fundsp and the fonts, no wrapper SDKs.

- Regenerate after any dependency change: `cargo run -p gen-notices` (writes all three files). The test
  `tools/gen-notices/tests/up_to_date.rs` fails while any committed file is stale.
- Texts come from the crate sources Cargo downloaded. Texts that aren't there (crates that ship no
  license file, the SDKs fetched by CMake, the Rust standard library) live in `installer/licenses/`;
  a crate without a license file makes the generator fail until its text is added there.
  The macOS-only crates without a file: the `objc2` family (texts from the upstream repository
  `madsmtm/objc2`, files `LICENSE-MIT/ZLIB/APACHE.txt`; copyright line there reads 2026), `malloc_buf`
  (upstream `LICENSE`), and `block` 0.1.6, whose repository has no license file at all (Cargo.toml
  says MIT); it uses the MIT text of the same author's `objc` crate until upstream publishes one.
- The Windows CI job installs the built installer into a temp folder and checks both files; the macOS
  and Linux CI jobs check their zip's file list, and the tag `release` job checks both zips again.

## Factory impulse responses

The Convolve module's factory IR library is the one place third-party audio ships with schachtel
(rule in `CLAUDE.md`, "Legal"). Only CC0, CC BY 4.0 and CC BY-SA 4.0 files qualify; NC/ND licences
and files without a clear licence stay out. Users can still load any IR they own through the IR loader.

| IRs | Author / rights holder | Source | Licence | Our changes |
|---|---|---|---|---|
| Dragonfly plate and tank renders: bright, clear, dark, tank-wide (stereo, 48 kHz / 24-bit) | schachtel contributors (our own renders of Dragonfly Plate Reverb by Michael Willis and Rob van den Berg, DSP from Freeverb3 by Teru Kamogashira) | Rendered with https://github.com/michaelwillis/dragonfly-reverb | CC0 (our own work, like the factory presets) | Only the rendered audio ships, no Dragonfly or Freeverb3 code; settings and render harness in `assets/impulse-responses/ATTRIBUTION.md`. |
| HybridReverb2 database, "music" set: studio 2 m, living room 2 m, small concert hall 4 m, large concert hall 4 m, huge concert hall 8 m, church 4 m (true stereo, 48 kHz / 24-bit; simulated rooms, synthesized with the tinyAVE auralization software, not measured) | © 2009 Institute of Communication Acoustics, Ruhr-Universität Bochum; author Christian Borß; relicensed July 2018 by Rainer Martin | https://github.com/jpcima/HybridReverb2-impulse-response-database (relicensed on request of the LibraZiK community; terms also in the database's `HybridReverb2_presets.xml` notes) | CC BY-SA 4.0 | The four mono paths per position (`left_fl`, `left_fr`, `right_fl`, `right_fr`) packed into one 4-channel FLAC (LL, LR, RL, RR); the church cut to 4 s with a fade-out. Our versions are CC BY-SA 4.0 as well. |

Not bundled, checked Dec 2026: the EMT 140 plate by Greg Hopkins (terms unclear: the 2012 release thread asks about a
commercial licence, and later statements are informal posts without a licence page), EchoThief (no redistribution), Samplicity Bricasti M7 (freeware, no
redistribution), OpenSLR SLR28 (16 kHz mono speech recordings), and the NC/ND rooms of OpenAIR (Elveden
Hall, Perth City Hall, Abernyte Grain Silo). OpenAIR rooms under CC0 / CC BY 4.0 / CC BY-SA 4.0 may be
added later; openairlib.net served an expired TLS certificate when this list was made.
