# Innovations & useful audio technology — research notes

Candidates for schachtel beyond the core plan, each judged on: **sound gain**, **workflow gain**, **CPU cost**, **effort**, **risk**. Tiers:
**NOW** = fold into an existing milestone · **NEXT** = own milestone after M5/I-track · **EXPLORE** = spike first, may be dropped.
Sources are linked; items marked *(own knowledge)* are established techniques I didn't re-verify in this research pass.

## Top picks
| # | Idea | Tier | Why it matters for schachtel |
|---|---|---|---|
| 1 | **Live 12 tuning systems via MPE bend** | NOW | Microtonal for free — Live retunes M4L instruments through per-note pitch bend if bend range = 48 st, which our MPE design already uses |
| 2 | **ADAA on every waveshaper** | NOW | Cleaner distortion / warps / filter drive at a fraction of oversampling's CPU |
| 3 | **Offline render CLI (`schachtel-render`)** | NOW | Deterministic Rust render of any patch → tests, preset previews, loudness, sound matching all build on it |
| 4 | **Loudness-normalized presets** | NOW | Every preset (incl. imports) plays at the same perceived level |
| 5 | **Audio → wavetable resynthesis** | NEXT | Drop any recording, get a playable table |
| 6 | **Sound matching ("match this sound")** | NEXT/EXPLORE | Drop a one-shot, an optimizer finds a schachtel patch — CPU only, no training |
| 7 | **Smart randomize learned from your preset library** | NEXT | Randomize inside the ranges real presets (incl. imported Serum/Vital banks) actually use |
| 8 | **Velvet-noise / FDN reverbs (+ shimmer)** | NEXT (M5d) | Lush reverb at very low CPU |
| 9 | **Harmonic–percussive separation in Stretch** | NEXT | Keeps attacks crisp while pads stretch |
| 10 | **Neural timbre engine (RAVE/BRAVE-style)** | EXPLORE | Truly new sounds; CPU, latency and licensing need a spike |

## Details

### Pitch & tuning
**1. Live 12 tuning systems (NOW, M1c).** Live's manual: tuning systems support "MPE-enabled plug-ins or external Max for Live instruments, provided that their pitch bend range is set to 48 semitones"; Live imports `.scl` and `.ascl` files. → schachtel needs no own tuning engine for Live: keep member bend range at ±48 by default, add a test with a non-12-TET tuning in Live (M1c), and show "Live tuning active" in the UI when bends arrive in MPE mode. [Ableton manual: Using Tuning Systems](https://www.ableton.com/en/live-manual/12/using-tuning-systems/), [Tuning Systems FAQ](https://help.ableton.com/hc/en-us/articles/11535414344476-Tuning-Systems-FAQ)
**1b. MTS-ESP + Scala files (NEXT — needed now that schachtel also ships as a plugin/standalone, where Live's tuning isn't available; milestone P4).** C/C++ library for microtuning shared between plugins via a master plugin (Scala `.scl`/`.kbm`, `.tun`, MTS SysEx). Only useful if users run an MTS-ESP master; check its license and whether a Max external can act as client. [ODDSound/MTS-ESP](https://github.com/ODDSound/MTS-ESP)

### Anti-aliasing & sound quality
**2. Antiderivative anti-aliasing (NOW, M5c/M5d).** Apply the antiderivative of a nonlinearity and difference it; 1st-order ADAA with modest (or no) oversampling suppresses aliasing strongly; works for hard clip and tanh (2nd order needs the dilogarithm), and has extensions to stateful systems / wave digital filters. → use for distortion FX, distortion-type warps (`kDistHardClip`, `kDistTube`, … from Serum imports), filter drive; add aliasing tests per shaper; keep 2× oversampling only where ADAA isn't enough (Quality: High). [Chowdhury: Practical Considerations for ADAA](https://ccrma.stanford.edu/~jatin/Notebooks/adaa.html), [ADAA experiments repo](https://github.com/jatinchowdhury18/ADAA), [DAFx: ADAA in nonlinear WDFs](https://www.dafx.de/paper-archive/details/1VN4BTM85kVIGKymyKzBXg)
**2b. IIR-ADAA wavetable oscillator (EXPLORE).** Alternative to mipmapped tables that stays alias-free under heavy FM/warp without mipmap switching artifacts. Bench against our mipmaps under the FM budget row before adopting. [ADC23 talk, Maxime Coutant](https://www.youtube.com/watch?v=VVhXRzzzHa8)

### Effects
**8. Velvet-noise and FDN reverbs (NEXT, M5d).** Velvet noise (sparse ±1 impulses) makes very cheap decorrelated reverb tails; velvet-noise FDNs and binaural dark-velvet-noise reverberators are recent DAFx work; nonlinear FDNs enable shimmer reverbs. → reverb module: FDN core (8–16 lines, Householder/Hadamard matrix) + velvet-noise early reflections; optional shimmer (pitch-shift in the loop). [Velvet-Noise FDN (Aalto)](https://aaltodoc.aalto.fi/bitstreams/452e337a-c196-48e1-ac97-2c79beb38781/download), [Binaural dark-velvet-noise reverberator, DAFx24](https://www.dafx.de/paper-archive/2024/papers/DAFx24_paper_63.pdf), [Shimmer with nonlinear FDNs, DAFx26](https://dafx.de/paper-archive/2026/papers/DAFx26_paper_05.pdf), [delay-network reverb papers & code](https://github.com/gdalsanto/delay-network-reverbs)

### Analysis & resynthesis *(own knowledge)*
**5. Audio → wavetable (NEXT, after I1).** Pitch-track the input (YIN/pYIN), cut single cycles at zero-phase points, resample each to 2048, phase-align (FFT, rotate to fundamental phase 0), pick N evenly spaced cycles → table; modes: "pitched", "spectral slices" (FFT frames → magnitude-only frames), "formant". Fills the "wavetable import from audio" Later item.
**9. Harmonic–percussive separation in Stretch (NEXT, M4c).** Median-filter HPSS on the STFT: stretch the harmonic part with random phases, keep the percussive part un-stretched (or gated) → attacks survive extreme stretch; replaces the plain "onset sensitivity" with a better result.
**11. Formant-preserving pitch shift (NEXT, M2/M4).** Spectral envelope via cepstral smoothing; shift the fine structure, keep the envelope → sampler/spectral voices don't "chipmunk" across the keyboard. Option per osc.
**12. Sinusoidal + noise (SMS) engine (EXPLORE).** Analyze a sample into partial tracks + residual noise; resynthesize with editable partials (stretch harmonics, morph between two samples' partials). Overlaps with spectral warps — only if the spectral engine can't do it.

### Intelligence & workflow
**3. `schachtel-render` offline CLI (NOW, alongside M1).** `schachtel-render patch.json --notes C3:1s,E3 --out x.wav` using the same engine crates, faster than real time, deterministic. Foundation for golden tests (already planned), preset previews, loudness, sound matching and import A/B listening.
**4. Loudness normalization (NOW, M6/I5).** Render a fixed phrase per preset, measure integrated loudness (EBU R128 / LUFS, `ebur128` crate), store a per-preset trim; browser auditions at equal loudness; applied to imported presets too. *(own knowledge)*
**6. Sound matching (NEXT/EXPLORE).** "Instrumental" (2026) recovers 28 continuous parameters of a subtractive synth from audio with **CMA-ES**, a derivative-free evolutionary optimizer — **no training data, runs on CPU** (evaluated on an Apple M4). → schachtel: drop a one-shot, choose which sections may change (osc/filter/env/FX), CMA-ES on the worker thread using `schachtel-render` and a multi-resolution spectral loss; result loads as a new preset. Start with a 20–40-parameter subset. [Instrumental, arXiv 2603.15905](https://arxiv.org/html/2603.15905)
**7. Smart randomize (NEXT, M6).** Learn per-parameter distributions (and common co-occurrences: e.g. short attack + high cutoff env amount) from the user's own preset library — schachtel presets plus imported Serum/Vital banks — and randomize by sampling those, with section locks. Stays local; no data leaves the machine. *(own knowledge)*
**13. "Find similar presets" (NEXT, I5).** Render 1-s previews, compute timbre features (spectral centroid/flatness, MFCC statistics, envelope shape), nearest-neighbour search in the browser; works across imported banks. *(own knowledge)*
**14. Print arp/sequencer to a clip (NEXT, M5e).** Write the current arp/sequence as MIDI notes into a Live clip via the Live API (`live.object`), so patterns become editable clips. Verify LOM clip-note APIs for the user's Live version. *(own knowledge — verify)*

### Neural audio (EXPLORE)
**10. Neural timbre engine.** RAVE is a variational autoencoder for real-time synthesis and timbre transfer (Max/Pd externals exist; "20× real-time at 48 kHz on standard CPU" per IRCAM). BRAVE (JAES, 2025) redesigns it for **low-latency** interaction. DDSP models are lighter but limited to monophonic/harmonic sources. → spike: run a small BRAVE/RAVE model via ONNX Runtime (`ort` crate) as a 6th osc engine or an FX, measure latency/CPU against the budgets, check model and code **licenses** before anything ships. Likely CPU-heavy; voice count would be limited. [BRAVE paper](https://arxiv.org/html/2503.11562v2), [BRAVE page](https://fcaspe.github.io/brave/), [RAVE at IRCAM Forum](https://forum.ircam.fr/projects/detail/rave/)

### Platform *(own knowledge — verify)*
**15. Push 3 standalone.** If Push 3 standalone runs Max for Live devices, schachtel would need a Linux/ARM build of the external (Rust cross-compiles well; the cloud container is already Linux). Verify current Push 3 + M4L support and external compatibility before investing.
**16. Platform FFT (EXPLORE).** Benchmark `realfft`/`rustfft` (NEON/AVX) vs. Apple vDSP for our sizes; switch only if > 20 % faster in the Spectral/Stretch benches.

## Not recommended (for now)
- Spreading voices over our own worker threads inside the audio callback: deadline risk inside Max/Live; Live already parallelises per track. *(own knowledge)*
- Building our own Scala tuning engine before testing Live 12's built-in tuning path (item 1).
