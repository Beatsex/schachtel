# Live edition — Max for Live architecture

Spec for the L-track (`schachtel~` external + `.amxd` device). Read before any L-track work; the plugin uses the equivalents in docs/ARCHITECTURE.md "Hosts & formats". Real-time rules (CLAUDE.md) and performance budgets (docs/PERFORMANCE.md) apply unchanged.

- **One external, internal polyphony.** `schachtel~` owns all 16 voices and the voice allocator. Don't use `poly~` — voice stealing, glide and engine state stay in Rust.
- **Outlets:** 2 signal outlets (L/R) → `plugout~ 1 2`. One message outlet for UI feedback (e.g. current wavetable frame, grain count) — throttled, sent via `defer_low`, never per sample.
- **MIDI:** `midiin` → **raw MIDI bytes** into the external (`midi <status> <d1> <d2>` lists, or one byte per message — pick what median handles cleanly). Parsing (including MPE, channels, 14-bit bend, RPNs) happens in Rust, not in `midiparse`/`mpeparse`, so per-channel/per-note data is never lost. Events are queued (`rtrb`) and applied at the start of the next perform block. Plus `allnotesoff` / `panic` messages. See "MPE".
- **Parameters:** every user-facing parameter is a `live.dial` / `live.numbox` / `live.menu` / `live.tab` in the device, connected to an attribute or message on the external. Those `live.*` objects are what Live automates, maps to Push and saves with the set.
  - Parameter **Long Names are stable once released** — renaming breaks automation and saved sets.
  - Set Type, Range, Unit Style, Initial Value and "Parameter Visibility: Automated and Stored" on each.
  - The external smooths every audible parameter itself (5–20 ms). Max's message rate is not audio rate.
- **Samples:** `live.drop` → `buffer~ ---schachtel_src` (the `---` prefix makes the name unique per device instance). The external references the buffer by name via median's buffer API and reads it in perform with the buffer locked for the block; re-scan when Max sends buffer-modified notifications.
- **Wavetables:** a file path message (`wavetable <path>`) loads on a background thread; mipmaps are built there; the result is handed to the audio thread through `rtrb` (see Stack); the old table travels back and is dropped off the audio thread.
- **Latency:** the spectral engine adds FFT latency. Report it to Live via M4L's device latency mechanism if available in the user's Max version (verify in Max docs, don't assume); otherwise document the latency in the device info text.
- **Distribution:** freeze the device (Max editor → Freeze) so the `.mxo`/`.mxe64` and factory wavetables are embedded in the `.amxd`.


## Live edition specifics moved out of CLAUDE.md
- **Real-time mapping:** the real-time rules in CLAUDE.md apply to `perform64` and everything it calls. Allocate everything in `dsp64` (when Max tells us sample rate and max vector size), sized for max block, max voices, max grains, max FFT size; handle sample-rate/vector-size changes by re-preparing there, not in perform. The only lock allowed is Max's own buffer lock for the block. No `post` from the audio thread. Never call Max API functions that aren't thread-safe from the audio thread; send UI updates with `defer_low`/`schedule`. A panic unwinding into Max crashes Live: wrap the external entry points in `catch_unwind` as a last resort, and don't rely on it.
- **UI:** the 169 px **device strip** (native `live.*` + `v8ui` visuals) plus the shared editor in a `jweb` window. Every parameter is a `live.*` object = single source of truth (automation, undo, Push, presets); the editor changes parameters only through them; incoming values use `set` (no feedback loops); non-numeric state lives in `pattr` blobs. Viz data via `defer_low`. Follow Live's theme; tokens shared between strip and editor. Every `live.*` object gets an Info View annotation and a Push short name. Details: `docs/UI_UX.md`.
- **Workflow:** commit `device/schachtel.maxpat` alongside `.amxd` changes so patch diffs are readable.
- **Definition of done:** the external builds on macOS (and Windows if targeted) and loads in Max without errors in the Max Console; the DAW check in `docs/TESTING.md` applies to `schachtel.amxd` in Live.
- MPE in Live, tempo via `plugsync~`/`transport`, and import via `live.*`: see `docs/MPE.md`, `docs/SOUND_DESIGN.md` (Arpeggiator) and `docs/IMPORT.md`.
