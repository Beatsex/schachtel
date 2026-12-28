# Sound-design feature set (Serum 2–class)

Target feature set. What is built today: `CHANGELOG.md`, `docs/PARAMETERS.md` and `docs/STATUS.md` (10 LFOs and 6 DAHDSR envelopes are registered since Serum 2 parity Wave 1).

Target depth comparable to flagship soft synths like Serum 2. **Feature ideas only** — our own design, names, UI and code; no copied assets, presets, wavetables or look.

## Modulation sources
- **10 LFO slots** (4 shown by default, "+" adds more; each per-voice or global; inactive LFOs cost nothing):
  - Shapes: drawable multi-point editor (curve per segment, grid snap 1–32) + presets Sine, Triangle, Saw, Square, **S&H**, **Smooth random**, **Chaos** (Lorenz / Rössler attractor, computed at control rate).
  - Modes: **Free**, **Trigger** (restart on note), **Envelope** (one-shot, holds last value).
  - Rate: Hz (0.02 to 40 Hz, or **HI** switch: 25x, up to 1000 Hz, audio-rate; the synth then modulates at a 4-sample control rate while such an LFO is routed) or tempo-synced (1/64 … 8 bars, straight/dotted/triplet), phase offset, **delay** + **rise** (fade-in), smooth, unipolar/bipolar.
- **6 envelope slots** (4 shown by default): Env 1 = amp (fixed), the rest free. DAHDSR with a curve per segment, velocity sensitivity, optional loop (AD loop) for rhythmic shapes.
- **Voice sources:** velocity, note/keytrack, per-note random (new value at note-on), mod wheel, pitch bend, aftertouch, the 5 MPE dimensions, 8 macros.
- **Step sequencer lanes** (from the Arp/Seq, below) as mod sources.

## Mod matrix
- **64 route slots**, only active ones evaluated. Per route: source, target, amount (bipolar), **aux source** (scales the amount — e.g. mod wheel controls LFO depth), **remap curve** (drawable), unipolar/bipolar, mute, per-voice/global.
- Route amounts are themselves targets (modulate modulation).
- Every continuous parameter of every engine, filter, FX slot, LFO (rate, shape morph), envelope (times) and the arp is a target.

## Oscillator extras
- **Warp modes** (wavetable engine, 2 slots per osc): Sync, Bend +/−/±, Mirror, PWM, Quantize (bit/sample reduction of the frame), Flip, **Remap** (drawable phase curve). FM/PM/AM from other oscs lives in the FM matrix. **PD** (Ext mode) distorts the phase by its own wave or, via PD Source, by Osc 1-3, Sub, Noise or Filter 1/2 (up to a quarter cycle at amount 1; filters one control block late). Warps that reshape phase run inside the phase→table lookup (no extra pass); band-limiting via mipmap choice from effective frequency.
- **Unison** up to 16 voices per osc: detune curve (linear/exp), blend (center vs. sides level), stereo width, **stack** (octave / fifth stacks), random start phase.
- **Voicing:** poly / mono / legato, glide (time, always / legato only, constant time vs. constant rate), voice count limit per patch (1–16).

## Filters
- **2 filters**, routing **serial / parallel**; each source picks F1, F2, both or direct.
- Types: LP/HP/BP/Notch 12 & 24 dB, **ladder** (nonlinear, 4-pole), SVF, **comb** (+/−), **formant/vowel** morph, **phaser-style** allpass filter, plus drive and keytrack. Coefficients at control rate; zero-delay-feedback (TPT) structures for modulation stability.

## FX rack
- **10 slots, reorderable**, each on/off and with a mix control; all parameters modulatable. Modules: Distortion (tube, soft/hard clip, diode, fold, bitcrush), **Multiband compressor** (3-band, upward + downward), EQ (4-band parametric), Chorus, Flanger, Phaser, Delay (stereo / ping-pong / tape, tempo-synced), Reverb (algorithmic FDN: Classic, Plate, Hall, Vintage, Swirl, Cavern; spin, diffusion, low/high cut, width), **Convolve** (IR from a `buffer~`, partitioned FFT convolution, IR ≤ 4 s), **Frequency shifter**, Utility (gain, width, mono-bass).
- **Splitter** slot: split the chain into two parallel lanes (low/high band, L/R or mid/side) and sum back.
- Disabled slots cost nothing; reordering swaps preallocated modules (no allocation).

## Arpeggiator & step sequencer
- **Arp** (runs inside `schachtel~` on incoming notes, before voice allocation): modes Up, Down, Up-Down, As played, Random, Chord; rate (synced), octaves 1–4, gate, swing, latch, retrigger.
- **Step sequencer**: 1–32 steps, per step on/off, velocity, transpose, gate, tie; per-step probability. Doubles as **2 mod lanes** (each step a value) usable as mod sources.
- **Tempo & transport:** needs Live's tempo and beat position sample-accurately. Get them in the device from `plugsync~` / `transport` (verify the exact outputs in the Max docs) and feed them to the external (a signal inlet for beat position, or per-block messages). Arp, synced LFOs, delays and the sequencer all read the same clock.
