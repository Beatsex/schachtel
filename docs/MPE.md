# MPE (MIDI Polyphonic Expression)

Full MPE support, plus a non-MPE fallback for normal keyboards.

- **Live side:** Live 11+ sends MPE to devices per note on its own MIDI channel (from MPE controllers and from MPE/note-expression data in clips). The M4L device must be **MPE-enabled** so Live passes per-note channels through — check the Max docs for the exact device/patcher setting in the user's Max version and set it; don't assume. Verify with an MPE clip that member-channel data arrives in the external.
- **Parser (Rust, `schachtel-engines::midi`):** MPE **Lower Zone** (master ch 1, member ch 2–16) and **Upper Zone** (master ch 16, members 15 → down); zone config from the **MPE Configuration Message (RPN 6)** or the device's manual setting. 14-bit pitch bend. RPN 0 pitch-bend-range per channel: default **±48 semitones on member channels, ±2 on the master channel**, both settable in the UI.
- **Per-note dimensions** (each a per-voice mod source):
  | Dimension | MIDI | Range | Default routing |
  |---|---|---|---|
  | **Pitch** | member-channel pitch bend | ± bend range | note pitch (always on) |
  | **Slide / Timbre** | CC 74 on member channel | 0–1 | Osc 1–3 wavetable position (+), spectral tilt |
  | **Pressure** | channel pressure on member channel (or poly aftertouch in non-MPE) | 0–1 | amp + FM amount |
  | **Strike** | note-on velocity | 0–1 | amp, filter |
  | **Lift** | note-off velocity | 0–1 | release time |
  Master-channel bend, CC and pressure apply to **all** voices (combined with per-note values).
- **Voice ↔ channel mapping:** each voice remembers its channel + note. Member-channel messages go only to the voice(s) on that channel. Expression that arrives **before** the note-on on that channel (MPE controllers send initial bend/CC74/pressure first) is stored per channel and applied at note-on. A voice keeps reacting to pitch bend **during its release** (no pitch jump on release).
- **Initial values:** Slide starts at the controller's last CC74 for the channel or 0.5 if none; Pressure at 0; Pitch at 0.
- **Smoothing:** 7-bit CC74/pressure is steppy — smooth at control rate (one-pole, ~5–10 ms); pitch bend smoothed with linear ramps across the 32-sample control block so glides are zipper-free even under FM.
- **Non-MPE mode** (`MPE` param off): all channels treated as one; pitch bend (±2 default, settable), mod wheel (CC 1), channel aftertouch and poly aftertouch drive global/per-voice equivalents of the same mod sources, so patches work with both.
- **Stealing:** in MPE, a new note on a channel that still has a sounding voice steals that voice (one note per member channel). Polyphony stays 16.
- **Mod matrix:** Pitch / Slide / Pressure / Strike / Lift are sources for **any** target — FM/PM amounts, spectral warps, stretch position/freeze, granular density, etc. Each route has amount and curve (linear / exp / S).
- **CPU:** MPE values are control-rate per voice; nothing per sample except the pitch ramp already needed. Per-voice spectral-warp modulation uses the shared quantized warp cache (voices with the same quantized value share a table).
- **Device UI:** `MPE` on/off, zone (Lower/Upper/Auto from RPN 6), bend range (member, master), per-dimension amount and curve, and a small per-voice expression display (defer_low, ~30 Hz).
