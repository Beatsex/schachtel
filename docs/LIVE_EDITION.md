# Live edition — Max for Live architecture

Spec for the L-track (`schachtel~` external + `.amxd` device). Read before any L-track work; the plugin uses the equivalents in CLAUDE.md "Hosts & formats". Real-time rules and performance budgets in CLAUDE.md apply unchanged.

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

