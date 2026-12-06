# Serum / Serum 2 filters — our notes

Which filter types and filter-section features Serum (Serum 1) and Serum 2 have, how Serum 2 presets name them,
and how they compare with schachtel's two voice filters. Written in our own words for interoperability (preset
import, `docs/formats/GAPS.md`). **No third-party presets or assets were downloaded or added for this note**, and
no plug-in binary was inspected.

**Sources, in order of weight**
- **[S2M]** *Serum 2 User Guide*, plug-in v2.0.18, manual v1.0.3, 27 Apr 2025 — official PDF linked from
  https://xferrecords.com/manual/serum-2. Page numbers are the printed page numbers (page footer).
- **[S2N]** *What's New in Serum 2* — official PDF, https://static.xferrecords.com/Serum%202%20What's%20New.pdf (PDF page numbers).
- **[S1M]** *Serum* manual, plug-in **v1.0.1**, 21 Oct 2014 (© Xfer Records), a **third-party-hosted copy**:
  https://s3.amazonaws.com/decembercymatics/Serum_Manual.pdf. Page numbers are the printed footer numbers; the
  manual's own table of contents is **one page off** (it lists the Filter Module on p.21 and the filter-type
  appendix on p.70, the pages are 20 and 69). Same caveat as in `serum-wavetables.md`: this is the *launch*
  manual. Serum 1 got many updates up to 1.3x, so "not in S1 (1.0.1)" does **not** prove Serum 2 introduced it.
- **[UI]** Screenshots of Serum 2's own menus that the user sent; we copy only item names.
- **[S2F]** `docs/formats/serum2.md` — `kParamType` codes seen in 13 user-saved Serum 2 presets (black-box).
- **[CODE]** schachtel: `crates/schachtel-dsp/src/filter.rs`, `crates/schachtel-core/src/params.rs`,
  `crates/schachtel-import/src/serum2.rs` (read Dec 2026).
- No secondary source was needed for the type lists; where a line relies on general knowledge rather than the
  manuals it says **(secondary)** or **UNVERIFIED**.

## 1. Filter types

### Serum 1 (1.0.1) — one per-voice filter [S1M p.69, appendix "Filter Types and Var parameter function"]
The S1 appendix has no category column; the groups below follow the order of the table.

| Type(s) | Description (manual) | Var knob |
|---|---|---|
| Mg 6 / 12 / 18 / 24 | Ladder-style low-pass | Fat |
| Low 6 / 12 / 18 / 24 | State-variable (SVF) low-pass | Fat |
| High 6 / 12 / 18 / 24 | SVF high-pass | Fat |
| Band / Peak / Notch | (no slope given in S1) | Fat |
| LH, LB, LP, LN, HB, HP, HN, BP, BN, PP, PN, NN | Dual SVF: 1st letter = primary, 2nd = secondary (L low, H high, B band, P peak, N notch). Resonance linked | Cutoff of the 2nd filter |
| LBH, LPH, LNH, BPN | Morphing SVF (e.g. low ↔ band ↔ high) | Morph across the three states |
| CombL / FlangeL / PhaseL | Comb / flanger / phaser with a low-pass in the feedback loop | LP cutoff |
| CombH / FlangeH / PhaseH | … with a high-pass in the feedback loop | HP cutoff |
| CombHL / FlangeHL / PhaseHL | … with high-pass + low-pass in the feedback loop | HL width (band separation) |
| EQ | Shelf (L / H) / peak EQ | dB gain |
| Combs / Allpasses / Reverb | (no description) | Damping |
| French LP | "Unique distorting" low-pass | "Boeuf" |
| German LP | Clean zero-delay-feedback low-pass | none |
| Add Bass | Phase-rotated low-pass with a touch of drive | Thru (phase-shifted dry) |
| Formant 1–3 | Vowel filters; Cutoff morphs between formants | Formant shift |

Note under the table: for the "Flanges" items the manual recommends Mix ≈ 50 % [S1M p.69].

### Serum 2 — two filters, five categories [S2M p.135–139]
Everything in Serum 1's list is still there (names slightly changed). New relative to S1 (1.0.1) is marked **+**.

| Category | Type(s) | Description (manual) | Var knob |
|---|---|---|---|
| Normal | MG Low 6/12/18/24 | Ladder low-pass, number = dB/oct; topology "based on" classic Moog designs | FAT: saturation in the resonance path (tames resonance, adds harmonics) |
| Normal | Low 6/12/18/24 | SVF low-pass | FAT |
| Normal | High 6/12/18/24 | SVF high-pass | FAT |
| Normal | Band / Peak / Notch **12/24** (+ explicit slopes) | SVF band / peak / notch | FAT |
| Multi | LH, LB, LP, LN, HB, HP, HN, BP, BN, PP, PN, NN | Dual SVF (as S1); resonance applies to both | FREQ: 2nd filter's cutoff |
| Multi | LBH, LPH, LNH, BPN | Morphing SVF | MORPH |
| Flanges | Cmb L / Flg L / Phs L | Comb / flanger / phaser, low-pass in feedback; Mix 50 % advised | LP FREQ |
| Flanges | Cmb H / Flg H / Phs H | … high-pass in feedback | HP FREQ |
| Flanges | Cmb HL / Flg HL / Phs HL | … high + low-pass in feedback | HL WID |
| Misc | **+** Low / Band / High EQ 6/12 | Morphable responses; resonance has no effect at 6 dB. E.g. Low EQ 12 goes from high-pass (gain 0) to low shelf | DB +/- (pass-band gain) |
| Misc | **+** Ring Mod / Ring Modx2 | Ring modulation at the cutoff frequency; x2 adds a second modulator | SPREAD (x2 only: distance of the 2 frequencies) |
| Misc | **+** SampHold / SampHold- | Sample-and-hold distortion; "-" outputs S&H minus input | — |
| Misc | Combs / Allpasses / Reverb | Phase smearing from delays and allpasses | DAMP (softens feedback) |
| Misc | French LP | Non-linear distorting low-pass | BOEUF: second resonance control |
| Misc | German LP | ZDF low-pass | — |
| Misc | Add Bass | Phase-rotated low-pass with drive | THRU: phase-rotated dry |
| Misc | Formant-I / II / III | Vowel filters; Cutoff morphs between formants | FORMNT: formant shift |
| Misc | **+** Bandreject | Wide notch (opposite of band-pass) | WIDTH of the notch |
| Misc | **+** Dist.Comb 1/2 LP/BP | Comb in the feedback path of a LP/BP; 1 = positive, 2 = negative feedback comb | COMBFRQ: comb frequency |
| Misc | **+** Scream LP/BP | High-feedback "scream" filter; Drive > 50 % needed to hear it | SCREAM: feedback-circuit cutoff |
| New | **+** Wsp | Circuit model of a classic buzzing filter | MORPH LPF / notch / HPF |
| New | **+** DJ Mixer | Xfer's freeware DJM filter | — |
| New | **+** Diffusor | Allpass diffusor ("phasey and blurry") | STAGES (number of allpasses) |
| New | **+** MG Ladder | Clean transistor-ladder circuit model | SMOOTH (slows cutoff modulation) |
| New | **+** Acid Ladder | Diode-ladder circuit model | SMOOTH |
| New | **+** EMS Ladder | Clean model of the EMS VCF | SMOOTH |
| New | **+** MG Dirty | MG Ladder overdriven | PAIN (amount of circuit abuse) |
| New | **+** PZ SVF | "Drawable filters" | SMOOTH |
| New | **+** Comb 2 | Comb with strong resonance | FRQ2 |
| New | **+** Exp MM | Multimode (LPF / notch / HPF) from a classic expander module | MIX: blend LPF / notch / HPF |
| New | **+** Exp BPF | Band-pass output of the same module | — |

**Flanges menu as Serum 2 shows it [UI]** (user's screenshot of the filter type menu, Dec 2026). The top-level
categories read Normal, Multi, Flanges, Misc and **S2 Filters** (the manual's "New" group). The Flanges submenu lists
32 items, each with a `+` and a `−` version (feedback polarity, same idea as our Comb + / −):

| Family | Items | Reading (ours) |
|---|---|---|
| Comb | `Cmb ±`, `Cmb L6±`, `Cmb H6±`, `Cmb HL6±` | plain comb, then comb with a 6 dB low-, high- or high+low-pass in the feedback |
| Flanger | `Flg ±`, `Flg L6±`, `Flg H6±`, `Flg HL6±` | same four variants as the comb |
| Phaser | `Phs 12±`, `Phs 24±`, `Phs 36±`, `Phs 48±` | phaser in four sizes; whether the number is dB (= 2/4/6/8 allpass stages) is **UNVERIFIED** |
| Phaser + feedback filter | `Phs 48L6±`, `Phs 48H6±`, `Phs 48HL6±` | 48 phaser with a 6 dB filter in the feedback |
| `FPhs` | `FPhs 12HL6±` | unknown: maybe a flanger–phaser hybrid, **UNVERIFIED** |

So the feedback filters are 6 dB/oct, and the manual's "Cmb L / H / HL" rows are each a `+` / `−` pair. Plain `Cmb ±`
and `Flg ±` (no feedback filter) exist as separate items.

[S2N p.10] summarises the change as "dual filters", "series or parallel filter routing", "new virtual analog and
other filters" and a new Drive "Clean Mode".

Not in the manuals: the DJ Mixer filter's controls (Xfer's freeware DJM filter is, from general knowledge, a single
knob low-pass ↔ high-pass — **(secondary)**), the exact Peak response, what distinguishes "Flg" from "Cmb", German
LP's slope, and how a dual filter combines its two halves (serial or parallel) — all **UNVERIFIED**.

## 2. Controls of one filter

| Control | Serum 1 [S1M p.20–21] | Serum 2 [S2M p.141–143] |
|---|---|---|
| Enable | power switch | power switch [S2M p.134] |
| Type | menu + `< >` arrows | hierarchical menu + `< >` arrows + mouse wheel [p.135] |
| Cutoff | main cutoff; vowel position for formants | same; display drag sets cutoff + resonance together [p.142] |
| Keytrack | switch; 1 oct of MIDI = 1 oct of cutoff "in most types" | switch; tracks the pitch (incl. portamento) of the **first osc with pitch tracking on**, else the MIDI note [p.141] |
| Res | resonance / feedback | same |
| Drive | gain into the filter, mild colouration | same, plus **Clean Mode** (−24 dB in, +24 dB out, less saturation) [p.142] |
| Var | per-type (Fat, Freq 2, Morph, …) | same, label changes per type [p.142] |
| Stereo / Pan | "Stereo": L/R cutoff offset, 50 % = none | renamed **Pan**, same behaviour [p.143] |
| Mix | wet/dry, default 100 % | same; "no effect for Combs-type filters" [p.149] |
| Level | — | output level slider in dB [p.143] |
| Display | click shows phase response | frequency response / + FFT / phase + FFT [p.140–141] |

## 3. Routing

- **Serum 1:** one filter. Buttons A, B, N, S send Osc A, Osc B, Noise, Sub into it [S1M p.20]. Everything (filtered
  or not) then goes to the FX rack [S1M p.22].
- **Serum 2 sources → filters:** switches S, A, B, C, N per filter [S2M p.134]. In each source's routing menu
  "Filter" has **one knob that pans continuously from Filter 1 to Filter 2** (any blend in between); other targets
  are Main (through FX), Direct (bypass filters and FX), None (silent, still usable as modulator) [S2M p.31, p.146].
  Default: Osc A → Filter 1 (filter off in new presets), all others → Main [S2M p.31, p.145].
- **Serum 2 serial / parallel:** not a switch. Each filter's mixer channel has its own output menu: **Filter 1 → Filter 2
  (or back)** gives series; both → Main gives parallel; also Direct, None, and sends to **Bus 1 / Bus 2**
  [S2M p.148–149]. Each filter channel has pan, mix and level. Optional "ENV 1 controls level" button on Main/Direct.
- **Filter as FX module:** S1 has a Filter FX that "operates identical to the per-voice synth filter", as a master
  effect [S1M p.27]. S2 keeps it (default type MG Low 6; keytrack via right-click on Cutoff; Pan, Mix, Level) [S2M p.170–171].
- **Filters as modulators (S2):** a filter's output can be dragged onto any control as a mod source [S2M p.208], and
  the warp menu has FM / PD / AM / RM "(Filter 1)" / "(Filter 2)" entries [S2M p.54–56].
- Init: Serum 2's Init preset uses **MG Low 6** [S2M p.142].

## 4. Serum 2 preset type codes (`kParamType`)

Seen in real files [S2F]: `N12`, `H12`, `B24`, `MgL6`, `MgL12`, `CombN`. The scheme appears to be
*category letter(s) + slope*: `MgL` = MG Low, `L` = Low, `H` = High, `B` = Band, `N` = Notch (likely `P` = Peak).
Everything beyond the six seen codes is **inferred, UNVERIFIED** — a diff preset per type is needed.

| Code | Serum 2 type | Status of code | schachtel today (`serum2_filter_type`) |
|---|---|---|---|
| `MgL6` | MG Low 6 | seen | Ladder LP (24 dB), reported **Mapped** — slope differs, should be Approximated |
| `MgL12` | MG Low 12 | seen | Ladder LP (24 dB), same remark |
| `MgL18` / `MgL24` | MG Low 18 / 24 | inferred | Ladder LP (24 correct, 18 approximated) |
| `L12` / `L24` (`L6`, `L18`) | Low 12 / 24 (6 / 18) | inferred | SVF LP 12 / 24; **`L6`, `L18` fall to the default (Ladder LP)** |
| `H12` | High 12 | seen | SVF HP 12 |
| `H24` (`H6`, `H18`) | High 24 (6 / 18) | inferred | SVF HP 24; **`H6`, `H18` fall to the default Ladder LP — a low-pass for a high-pass, worst possible miss** |
| `B12` / `B24` | Band 12 / 24 | `B24` seen | SVF BP 12 for both, reported Mapped — slope differs for `B24` |
| `N12` / `N24` | Notch 12 / 24 | `N12` seen | SVF Notch |
| `P12` / `P24` | Peak 12 / 24 | inferred | SVF Peak (`P12` only; `P24` falls to default) |
| `CombN` | unknown — maybe a comb variant; "N" is not in the manual's comb names (Cmb L/H/HL, Combs, Comb 2, Dist.Comb) | seen, **meaning UNVERIFIED** | Comb − (guess) |
| `LP12`, `HP12`, `BP12`, `Comb`, `CombP`, `Peak`, `Formant`, `Phaser` | — | **guesses in the importer**, never seen | as named |

The FX module uses the same `kParamType` field (`FXFilter`, FX type 8) [S2F].

## 5. schachtel today [CODE]

Two voice filters (`flt1_*`, `flt2_*`), each: on, type (12-entry choice), cutoff 20 Hz–20 kHz, resonance 0–1, drive
0–24 dB (pre-filter `tanh`, 2× oversampled for the non-linear models), amp-envelope amount ±4 oct, keytrack 0–1 (around
C4), mix, stereo spread ±1 (±½ octave L/R, same idea as Serum's Pan/Stereo). Routing: `flt_routing` Serial / Parallel,
`flt_split` (L → F1, R → F2), per source `osc{1,2,3}_flt` / `sub_flt` / `noise_flt` = F1 / F2 / Both / Direct. Filter
outputs can also be FM/PM/AM modulators (`fm_flt{1,2}_osc{1,2,3}`, one control block late). Matrix targets: cutoff, res,
drive, mix per filter.

The 12 types (`FILTER_TYPE_OPTIONS`): Ladder LP (4-pole non-linear TPT, 24 dB) · SVF LP 12 · SVF LP 24 · SVF HP 12 ·
SVF HP 24 · SVF BP 12 · SVF Notch · SVF Peak · Comb + · Comb − (fractional delay, fixed ~10 kHz damping in the loop) ·
Formant (3 parallel band-passes, A–E–I–O–U morph on cutoff) · Phaser (6 allpass stages, feedback, 50/50 with dry).

Missing filter-section features vs. Serum 2: a **Var** knob of any kind (Fat etc.), Drive Clean Mode, per-filter output
**Level**, continuous F1↔F2 send per source (we have F1 / F2 / Both), filter → FX-bus sends and filter → Direct, filter
as control-rate matrix source, and a **Filter FX module** (GAPS.md: PLANNED, M5d — still absent from the FX rack params).

## 6. Comparison: Serum type → schachtel

Effort: **S** = a few hours to a day, reusing existing TPT/ladder/comb/allpass code · **M** = new topology, days ·
**L** = circuit model or new editor, a week or more. Priority 1 = do first. Order follows what presets most likely use
(LP/HP slopes and the Init type first); no `gap-stats.json` exists yet, so this is a judgement until batch imports count it.

| Serum type | schachtel | Nearest today | Effort | Prio |
|---|---|---|---|---|
| MG Low 24 | HAVE | Ladder LP | — | — |
| MG Low 6 / 12 / 18 (MG Low 6 = Init) | HAVE (Dec 2026) | Ladder LP + `flt_slope` (tap after pole 1/2/3, feedback from pole 4) | — | — |
| Low 12 / 24 | HAVE | SVF LP 12 / 24 | — | — |
| Low 6 / 18 | HAVE (Dec 2026) | SVF LP + `flt_slope` (1-pole; 1-pole + SVF) | — | — |
| High 12 / 24 | HAVE | SVF HP 12 / 24 | — | — |
| High 6 / 18 | HAVE (Dec 2026) | SVF HP + `flt_slope` | — | — |
| Band 12 | HAVE | SVF BP 12 | — | — |
| Band 24 (`B24`, seen) | HAVE (Dec 2026, response not compared) | SVF BP 12 + slope 24 (two BP stages) | — | — |
| Notch 12 | HAVE | SVF Notch | — | — |
| Notch 24 | HAVE (Dec 2026, response not compared) | SVF Notch + slope 24 | — | — |
| Peak 12 | HAVE (response not compared) | SVF Peak | — | — |
| Peak 24 | HAVE (Dec 2026, response not compared) | SVF Peak + slope 24 | — | — |
| FAT (Var on all Normal types) | HAVE (Dec 2026, `flt*_fat`; sound not compared with Serum) | saturator on the SVF band-pass state / ladder feedback | — | — |
| **Dual SVF (LH … NN, 12 combos)** | HAVE (#61, APPROX) | Dual + `flt*_pair` + `flt*_offset` | M (two SVFs, 2nd cutoff = Var; serial vs. parallel UNVERIFIED) | 7 |
| **Morph SVF (LBH, LPH, LNH, BPN)** | MISSING | — | S (SVF already gives LP/BP/HP; mix them on a morph value) | 5 |
| Cmb ± / L6 / H6 / HL6 (each ±) | APPROX | Comb + / − (fixed LP damping) | S (variable 6 dB LP/HP in the existing feedback loop) | 6 |
| Flg ± / L6 / H6 / HL6 (each ±) | MISSING | Comb − | M (difference to Cmb UNVERIFIED) | 8 |
| Phs 12/24/36/48 ±, Phs 48 L6/H6/HL6 ±, FPhs 12HL6 ± | APPROX | Phaser | S (stage count + 6 dB filter in phaser feedback) | 8 |
| Low / Band / High EQ 6/12 | HAVE (#60, APPROX) | Low Shelf / Bell / High Shelf + `flt*_gain` | done; Serum's morph from pass filter (gain 0) to shelf not modelled, gain key unseen | 10 |
| Ring Mod / Ring Modx2 | MISSING | — (FM matrix AM is per osc, not post-filter) | S | 10 |
| SampHold / SampHold- | MISSING | — (distortion FX "Crush") | S | 11 |
| Combs / Allpasses / Reverb | MISSING | — | M | 12 |
| French LP | MISSING | Ladder LP + drive | M | 11 |
| German LP | APPROX | SVF LP 24 / Ladder LP | S | 9 |
| Add Bass | MISSING | — | S–M | 12 |
| Formant I / II / III | APPROX | Formant (one vowel set, no shift) | M (3 vowel sets + formant shift = Var) | 6 |
| Bandreject | APPROX | SVF Notch (no width) | S | 9 |
| **Dist.Comb 1/2 LP/BP** | MISSING | Comb + / − | M | 8 |
| **Scream LP/BP** | MISSING | Ladder LP + drive | M | 7 |
| Wsp | MISSING | Ladder LP + drive | L | 13 |
| DJ Mixer | MISSING | SVF LP/HP | S (if it is the one-knob LP↔HP, secondary) | 10 |
| Diffusor | MISSING | Phaser at mix 100 % (partial) | S (allpass chain, no feedback, Var = stages) | 10 |
| MG Ladder | APPROX | Ladder LP | S for SMOOTH; L for a faithful model | 9 |
| **Acid Ladder** (diode ladder) | MISSING | Ladder LP | M–L | 5 |
| EMS Ladder | MISSING | Ladder LP | L | 13 |
| MG Dirty | APPROX | Ladder LP + drive 24 dB | M | 11 |
| PZ SVF (drawable) | MISSING | — | L (drawable response + editor; design unclear) | 14 |
| Comb 2 | APPROX | Comb + | M (FRQ2 meaning UNVERIFIED) | 12 |
| Exp MM | MISSING | SVF LP / Notch / HP | M (4-pole multimode morph) | 10 |
| Exp BPF | APPROX | SVF BP 12 | M | 12 |
| Filter FX module | MISSING (GAPS: PLANNED M5d) | — | M (reuse `StereoFilter` in the rack) | 3 |
| Pan / Stereo | HAVE | `flt{1,2}_spread` (range vs. Serum not compared) | — | — |
| Level, Drive Clean Mode | MISSING | mix / drive | S | 9 |
| Source F1↔F2 blend, filter → bus / direct | APPROX | F1 / F2 / Both, Serial / Parallel | S–M | 9 |

## 7. Registry: how to add types without growing the choice list

`flt{1,2}_type` is a 12-entry choice. Choice lists never grow (frozen from the public beta v0.2.0 on, CLAUDE.md /
ticket #21; even appending would shift the normalized values hosts store). Proposal, all new parameters appended:

1. **`flt{1,2}_slope`** (**done Dec 2026**) — choice `Native / 6 dB / 12 dB / 18 dB / 24 dB`. `Native` = today's behaviour (bit-identical). Applies to
   Ladder LP and the SVF LP / HP / BP / Notch / Peak families (12 vs. 24 in today's names becomes a default the slope
   overrides). Covers priorities 1–3 and the 24 dB band/notch/peak with no new type entries.
2. **`flt{1,2}_var`** — float 0–1, meaning depends on the active model (Fat, 2nd cutoff, morph, feedback-filter cutoff,
   formant shift, stages, EQ gain …), like Serum's Var. One automatable knob instead of one parameter per model.
3. **`flt{1,2}_model`** — a second choice with a **fixed, generously sized list decided once** before v0.2.0 (every
   model we plan for 1.x, Serum 2 and Vital included, plus reserved "—" slots that render as the nearest model), where
   index 0 = `Classic (use flt_type)`. When it is not 0 it overrides `flt_type`. The importer then maps a Serum code to
   (`flt_type`, `flt_model`, `flt_slope`, `flt_var`). Reserved slots keep the list from ever needing to grow; if it
   still runs out, a `flt{1,2}_model2` follows the same pattern.

Version 0.1.0 is current, so the list in (3) can still be fixed before the beta freeze — that is the cheap moment to
decide it.

## 8. Open / unverified
- The `plainParams` key of the Var knob (`kParamVar`?) — never seen in a file, so the importer does not map FAT yet
  (needs a diff preset with Var changed).
- Every Serum 2 type code except `N12`, `H12`, `B24`, `MgL6`, `MgL12`, `CombN`; the meaning of `CombN`.
- How dual SVF halves combine; Flg vs. Cmb; German LP slope; Peak shape; DJ Mixer controls; Pan range vs. our spread.
- Which S2 "Misc" types already existed in late Serum 1.x releases (S1M is v1.0.1 only).
- Serum 1 `.fxp` filter encoding: not examined (no Serum 1 importer exists).
- Importer fixes from §4, **done Dec 2026**: `H*`/`L*`/`B*`/`N*`/`P*` codes with any slope map to the matching SVF
  type (nearest slope); only exact slopes (`MgL24`, `L12/24`, `H12/24`, `B12`, `N12`, `P12`) count as Mapped, the rest
  as Approximated. Flanges-menu names (`Cmb…`, `Flg…`, `Phs…`, `FPhs…`) go to Comb ± / Phaser as Approximated; a
  trailing `N` means negative polarity, which fits the menu's `Cmb −` for the seen `CombN` (**UNVERIFIED**). Unknown
  codes still fall back to Ladder LP, reported Approximated.
- Slopes, **done Dec 2026**: the importer now sets `flt_slope` too — `MgL6/12/18` → Ladder + 6/12/18 dB, `L6`/`L18`/
  `H6`/`H18` → SVF 12 + 6/18 dB, `B24`/`N24`/`P24` → slope 24, all Mapped (response shapes not compared with Serum).
