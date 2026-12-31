//! The parameter registry: the single list of every user-facing parameter with stable string IDs,
//! names, ranges, units, defaults and smoothing. `tools/gen-params` generates host parameter
//! declarations from it. **IDs never change once released.**

/// Display/parse unit of a parameter. Values are stored in SI-ish plain units (linear gain,
/// seconds, cents, semitones).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Unitless.
    None,
    /// Linear gain, displayed in dB.
    Gain,
    /// Seconds, displayed as ms below 1 s.
    Seconds,
    /// LFO smoothing amount 0..1, displayed as its time constant.
    LfoSmooth,
    /// Cents.
    Cents,
    /// Semitones.
    Semitones,
    /// Octaves.
    Octaves,
    /// 0..1 displayed as percent.
    Percent,
    /// -1..1 displayed as L/C/R.
    Pan,
    /// -1..1 displayed with a sign.
    Bipolar,
    /// Rate in events per second (e.g. grains/s).
    Hz,
    /// Continuous semitones (0.01 st precision, e.g. granular pitch spread).
    FloatSemitones,
    /// Audio frequency in Hz (displayed as kHz at >= 1000 Hz).
    FreqHz,
    /// Signed linear frequency shift in Hz.
    ShiftHz,
    /// Spectral tilt slope in dB/octave.
    DbOct,
    /// Decibels stored directly in dB (e.g. filter drive 0..24 dB).
    Db,
    /// Stretch multiplier (e.g. 8.0x, 100x).
    Stretch,
}

/// Value type and range.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum ParamKind {
    /// Continuous. `skew`: normalized = ((v - min) / (max - min))^skew (1 = linear).
    Float { min: f32, max: f32, default: f32, skew: f32 },
    /// Integer steps.
    Int { min: i32, max: i32, default: i32 },
    /// On/off.
    Bool { default: bool },
    /// Choice; the plain value is the option index.
    Enum { options: &'static [&'static str], default: u32 },
}

/// One registry entry.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ParamSpec {
    /// Stable ID used by automation, presets and every host. Never changes once released.
    pub id: &'static str,
    /// Display name (host generic UI, Live long name).
    pub name: &'static str,
    /// Short name (≤ 8 chars) for Push / small displays.
    pub short: &'static str,
    /// Value type and range.
    pub kind: ParamKind,
    /// Display unit.
    pub unit: Unit,
    /// Smoothing ramp in ms for audible continuous params (0 = applied at the next block).
    pub smoothing_ms: f32,
    /// Host-automatable.
    pub automatable: bool,
    /// One-line description (Info View, tooltips).
    pub info: &'static str,
}

impl ParamSpec {
    /// Default plain value.
    pub fn default_value(&self) -> f32 {
        match self.kind {
            ParamKind::Float { default, .. } => default,
            ParamKind::Int { default, .. } => default as f32,
            ParamKind::Bool { default } => default as u8 as f32,
            ParamKind::Enum { default, .. } => default as f32,
        }
    }

    /// Plain range `(min, max)`.
    pub fn range(&self) -> (f32, f32) {
        match self.kind {
            ParamKind::Float { min, max, .. } => (min, max),
            ParamKind::Int { min, max, .. } => (min as f32, max as f32),
            ParamKind::Bool { .. } => (0.0, 1.0),
            ParamKind::Enum { options, .. } => (0.0, (options.len().max(1) - 1) as f32),
        }
    }

    /// Clamp (and round, for stepped kinds) a plain value into range. NaN maps to the default.
    pub fn sanitize(&self, v: f32) -> f32 {
        if !v.is_finite() {
            return self.default_value();
        }
        let (lo, hi) = self.range();
        let v = v.clamp(lo, hi);
        match self.kind {
            ParamKind::Float { .. } => v,
            _ => v.round(),
        }
    }

    /// Plain → normalized 0..1 (same mapping as the plugin host parameters).
    pub fn to_normalized(&self, v: f32) -> f32 {
        let (lo, hi) = self.range();
        if hi <= lo {
            return 0.0;
        }
        let x = ((self.sanitize(v) - lo) / (hi - lo)).clamp(0.0, 1.0);
        match self.kind {
            ParamKind::Float { skew, .. } if skew != 1.0 => x.powf(skew),
            _ => x,
        }
    }

    /// Normalized 0..1 → plain.
    pub fn from_normalized(&self, n: f32) -> f32 {
        let (lo, hi) = self.range();
        let n = n.clamp(0.0, 1.0);
        let x = match self.kind {
            ParamKind::Float { skew, .. } if skew != 1.0 => n.powf(1.0 / skew),
            _ => n,
        };
        self.sanitize(lo + x * (hi - lo))
    }

    /// Human-readable value with unit. Never prints a negative zero ("-0.0"), so text → value →
    /// text round-trips are stable.
    pub fn format(&self, v: f32) -> String {
        let s = self.format_raw(v);
        match s.strip_prefix('-') {
            Some(rest) if rest.chars().all(|c| !c.is_ascii_digit() || c == '0') && rest.starts_with('0') => {
                rest.to_string()
            }
            _ => s,
        }
    }

    fn format_raw(&self, v: f32) -> String {
        match self.kind {
            ParamKind::Bool { .. } => return if v >= 0.5 { "On".into() } else { "Off".into() },
            ParamKind::Enum { options, .. } => {
                let i = (v.round().max(0.0) as usize).min(options.len().saturating_sub(1));
                return options.get(i).copied().unwrap_or("").to_string();
            }
            _ => {}
        }
        match self.unit {
            Unit::Gain => {
                if v <= 1.0e-5 {
                    "-inf dB".into()
                } else {
                    format!("{:.1} dB", 20.0 * v.log10())
                }
            }
            Unit::Seconds => {
                if v < 1.0 {
                    format!("{:.1} ms", v * 1000.0)
                } else {
                    format!("{v:.2} s")
                }
            }
            Unit::LfoSmooth => {
                // Below this the LFO bypasses the smoother.
                let tau_s = if v <= 1e-4 { 0.0 } else { schachtel_dsp::lfo::smooth_tau_s(v) };
                format!("{:.1} ms", tau_s * 1000.0)
            }
            Unit::Cents => {
                let s = format!("{v:+.1} ct");
                if s == "-0.0 ct" {
                    "+0.0 ct".into()
                } else {
                    s
                }
            }
            Unit::Semitones => format!("{:+} st", v.round() as i32),
            Unit::Octaves => format!("{:+} oct", v.round() as i32),
            Unit::Percent => format!("{:.0} %", v * 100.0),
            Unit::Pan => {
                let p = (v * 100.0).round() as i32;
                match p {
                    0 => "C".into(),
                    p if p < 0 => format!("L{}", -p),
                    p => format!("R{p}"),
                }
            }
            Unit::Bipolar => {
                let s = format!("{v:+.2}");
                if s == "-0.00" {
                    "+0.00".into()
                } else {
                    s
                }
            }
            Unit::Hz => format!("{v:.1} /s"),
            Unit::FloatSemitones => format!("{v:.2} st"),
            Unit::FreqHz => {
                if v >= 1000.0 {
                    format!("{:.2} kHz", v / 1000.0)
                } else if v < 10.0 {
                    format!("{v:.2} Hz")
                } else if v < 100.0 {
                    format!("{v:.1} Hz")
                } else {
                    format!("{v:.0} Hz")
                }
            }
            Unit::ShiftHz => {
                let s = format!("{v:+.0} Hz");
                if s == "-0 Hz" {
                    "+0 Hz".into()
                } else {
                    s
                }
            }
            Unit::DbOct => {
                let s = format!("{v:+.1} dB/o");
                if s == "-0.0 dB/o" {
                    "+0.0 dB/o".into()
                } else {
                    s
                }
            }
            Unit::Db => {
                let s = format!("{v:.1} dB");
                if s == "-0.0 dB" {
                    "0.0 dB".into()
                } else {
                    s
                }
            }
            Unit::Stretch => {
                if v < 10.0 {
                    format!("{v:.1}x")
                } else {
                    format!("{v:.0}x")
                }
            }
            Unit::None => match self.kind {
                ParamKind::Int { .. } => format!("{}", v.round() as i32),
                _ => format!("{v:.2}"),
            },
        }
    }

    /// Parse user text (as produced by [`format`](Self::format), units optional) to a plain value.
    pub fn parse(&self, s: &str) -> Option<f32> {
        let t = s.trim();
        let lower = t.to_ascii_lowercase();
        match self.kind {
            ParamKind::Bool { .. } => {
                return match lower.as_str() {
                    "on" | "1" | "true" | "yes" => Some(1.0),
                    "off" | "0" | "false" | "no" => Some(0.0),
                    _ => None,
                }
            }
            ParamKind::Enum { options, .. } => {
                if let Some(i) = options.iter().position(|o| o.eq_ignore_ascii_case(t)) {
                    return Some(i as f32);
                }
                return lower.parse::<usize>().ok().filter(|&i| i < options.len()).map(|i| i as f32);
            }
            _ => {}
        }
        let num = |x: &str| {
            let x: String = x.chars().filter(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | '+' | 'e')).collect();
            x.parse::<f32>().ok()
        };
        let v = match self.unit {
            Unit::Gain => {
                if lower.contains("inf") {
                    0.0
                } else {
                    10f32.powf(num(&lower.replace("db", ""))? / 20.0)
                }
            }
            Unit::Seconds => {
                if lower.ends_with("ms") {
                    num(&lower.replace("ms", ""))? / 1000.0
                } else {
                    num(&lower.replace('s', ""))?
                }
            }
            Unit::Percent => num(&lower.replace('%', ""))? / 100.0,
            // Inverse of `smooth_tau_s`; any time above 0 stays clear of the bypass threshold.
            Unit::LfoSmooth => match num(&lower.replace("ms", ""))? {
                ms if ms <= 0.0 => 0.0,
                ms => ((ms / 1000.0 - 0.001).max(0.0) / 0.12).sqrt().max(2e-4),
            },
            Unit::Pan => {
                if lower == "c" {
                    0.0
                } else if let Some(r) = lower.strip_prefix('l') {
                    -num(r)? / 100.0
                } else if let Some(r) = lower.strip_prefix('r') {
                    num(r)? / 100.0
                } else {
                    num(&lower)?
                }
            }
            Unit::Hz => num(&lower.replace("/s", "").replace("hz", ""))?,
            Unit::FreqHz => {
                if lower.ends_with("khz") {
                    num(&lower.replace("khz", ""))? * 1000.0
                } else {
                    num(&lower.replace("hz", ""))?
                }
            }
            Unit::ShiftHz => num(&lower.replace("hz", ""))?,
            Unit::DbOct => num(&lower.replace("db/oct", "").replace("db/o", "").replace("db", ""))?,
            Unit::Db => num(&lower.replace("db", ""))?,
            Unit::Stretch => num(&lower.replace(['x', '×'], ""))?,
            _ => num(&lower.replace("ct", "").replace("st", "").replace("oct", ""))?,
        };
        Some(self.sanitize(v))
    }
}

// ---- spec helpers -------------------------------------------------------------------------

const fn float(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    unit: Unit,
    (min, max, default, skew): (f32, f32, f32, f32),
    smoothing_ms: f32,
    info: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        short,
        kind: ParamKind::Float { min, max, default, skew },
        unit,
        smoothing_ms,
        automatable: true,
        info,
    }
}

const fn int(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    unit: Unit,
    (min, max, default): (i32, i32, i32),
    info: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        short,
        kind: ParamKind::Int { min, max, default },
        unit,
        smoothing_ms: 0.0,
        automatable: true,
        info,
    }
}

const fn boolean(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    default: bool,
    info: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        short,
        kind: ParamKind::Bool { default },
        unit: Unit::None,
        smoothing_ms: 0.0,
        automatable: true,
        info,
    }
}

const fn choice(
    id: &'static str,
    name: &'static str,
    short: &'static str,
    options: &'static [&'static str],
    default: u32,
    info: &'static str,
) -> ParamSpec {
    ParamSpec {
        id,
        name,
        short,
        kind: ParamKind::Enum { options, default },
        unit: Unit::None,
        smoothing_ms: 0.0,
        automatable: true,
        info,
    }
}

const SMOOTH: f32 = 10.0;
/// Level 0..1, skewed so -12 dB sits at the middle of the host range.
const LEVEL: (f32, f32, f32, f32) = (0.0, 1.0, 0.5, 0.5);
const PAN: (f32, f32, f32, f32) = (-1.0, 1.0, 0.0, 1.0);
const TIME_SKEW: f32 = 0.25;
/// FM route amount 0..1; skewed so small indices get more of the host range.
const FM_AMT: (f32, f32, f32, f32) = (0.0, 1.0, 0.0, 0.5);

/// Options of `quality`.
pub const QUALITY_OPTIONS: &[&str] = &["Eco", "Normal", "High"];

/// Options of `quality_ultra`.
pub const QUALITY_ULTRA_OPTIONS: &[&str] = &["Off", "2x", "4x"];
/// Options of `sub_shape`.
pub const SUB_SHAPE_OPTIONS: &[&str] = &["Sine", "Triangle", "Square", "Saw"];
/// Options of `sub_oct`.
pub const SUB_OCT_OPTIONS: &[&str] = &["-1 oct", "-2 oct"];
/// Options of `sub_shape_x` (Classic = `sub_shape`).
pub const SUB_SHAPE_X_OPTIONS: &[&str] = &["Classic", "Rounded Rect", "Pulse"];
/// Options of `sub_track`.
pub const SUB_TRACK_OPTIONS: &[&str] = &["Osc 1", "Note"];
/// Options of `sub_phase_mode`.
pub const SUB_PHASE_MODE_OPTIONS: &[&str] = &["Retrigger", "Contiguous", "Random"];
/// Options of `mpe_zone`.
pub const MPE_ZONE_OPTIONS: &[&str] = &["Auto", "Lower", "Upper"];
/// Options of `pressure_curve`.
pub const CURVE_OPTIONS: &[&str] = &["Linear", "Exp", "S-Curve"];
/// Options of `osc*_fm_mode`.
pub const FM_MODE_OPTIONS: &[&str] = &["PM", "FM", "AM"];
/// Options of `osc*_type` (append only: the index is stored in presets and automation).
pub const OSC_TYPE_OPTIONS: &[&str] = &["Wavetable", "Sampler", "Granular", "Spectral", "Stretch"];
pub const STRETCH_WINDOW_OPTIONS: &[&str] = &["4096", "8192", "16384", "32768", "65536", "131072", "262144"];
/// Options of `osc*_loop`.
pub const LOOP_OPTIONS: &[&str] = &["Off", "Forward", "Ping-Pong"];
/// Options of `osc*_loop_ext`: extended sampler loop modes (index 0 = Classic = use `osc*_loop`).
/// Frozen with v0.2.0: never reorder or grow.
pub const LOOP_EXT_OPTIONS: &[&str] = &["Classic", "Reverse", "Tailed"];
/// Options of `osc*_gr_src`.
pub const GR_SOURCE_OPTIONS: &[&str] = &["Sample", "Wavetable"];
/// Options of `osc*_gr_win`.
pub const GR_WINDOW_OPTIONS: &[&str] = &["Hann", "Tukey", "Gauss"];
/// Options of `osc*_gr_shape` (Classic = the `osc*_gr_win` shape).
pub const GR_SHAPE_OPTIONS: &[&str] =
    &["Classic", "Welch", "Blackman-Harris", "Sinc", "Triangle", "Trapezoid", "Exp Dec", "Exp Dec Rev"];
/// Options of `osc*_gr_dens_mode`.
pub const GR_DENS_MODE_OPTIONS: &[&str] = &["Free", "Sync", "Grains"];
/// Options of `osc*_gr_len_mode`.
pub const GR_LEN_MODE_OPTIONS: &[&str] = &["Free", "Sync", "Percent"];
/// Options of `osc*_gr_scan_range`.
pub const GR_SCAN_RANGE_OPTIONS: &[&str] = &["200%", "400%", "800%"];
/// Options of `osc*_gr_scan_mode`.
pub const GR_SCAN_MODE_OPTIONS: &[&str] = &["Free", "Lock", "Bars"];
/// Options of `osc*_gr_uni_spawn`.
pub const GR_SPAWN_OPTIONS: &[&str] = &["Together", "Even", "Exp", "Random"];
/// Options of `osc*_sp_flt_mode`.
pub const SP_FLT_MODE_OPTIONS: &[&str] =
    &["Off", "Low Pass", "High Pass", "Band Pass", "Notch", "Comb", "Formant", "Wavetable"];
/// Options of `noise_color`.
pub const NOISE_COLOR_OPTIONS: &[&str] = &["White", "Pink", "Brown"];
/// Options of `osc*_wt_warp`.
pub const WT_WARP_OPTIONS: &[&str] = &["Off", "Tilt", "Odd/Even", "Stretch", "Shift", "Phase", "Spec Morph"];
/// Options of `osc*_sp_mod_src`.
pub const SP_MOD_SRC_OPTIONS: &[&str] = &["Off", "Osc 1", "Osc 2", "Osc 3", "Sub", "Noise"];
/// Options of `osc*_sp_mod_mode`.
pub const SP_MOD_MODE_OPTIONS: &[&str] = &["Vocode", "Morph", "Gate"];
/// Options of `osc*_warp{1,2}_mode`.
pub const PHASE_WARP_OPTIONS: &[&str] =
    &["Off", "Sync", "Bend +", "Bend -", "Bend +/-", "Mirror", "PWM", "Quantize", "Flip", "Remap"];
/// Options of `osc*_warp{1,2}_ext`: extended phase-warp modes (index 0 = Classic = use `warp{n}_mode`).
/// Indices 1-15 are self-contained; 16-33 are driven by another oscillator (implemented in 2A-1b,
/// identity until then). Frozen with v0.2.0: never reorder or grow.
pub const PHASE_WARP_EXT_OPTIONS: &[&str] = &[
    "Classic",
    "PD (Self)",
    "Asym +",
    "Asym -",
    "Asym +/-",
    "Hard Clip",
    "Soft Clip",
    "Diode",
    "Tube",
    "Sine Fold",
    "Linear Fold",
    "Rectify",
    "Zero-Square",
    "Downsample",
    "Low Pass",
    "High Pass",
    "FM (Sub)",
    "FM (Noise)",
    "FM (Osc 1)",
    "FM (Osc 2)",
    "FM (Osc 3)",
    "TZ FM (Osc 1)",
    "TZ FM (Osc 2)",
    "TZ FM (Osc 3)",
    "AM (Sub)",
    "AM (Noise)",
    "AM (Osc 1)",
    "AM (Osc 2)",
    "AM (Osc 3)",
    "RM (Sub)",
    "RM (Noise)",
    "RM (Osc 1)",
    "RM (Osc 2)",
    "RM (Osc 3)",
];
/// Options of `osc*_pq_scale`: scale the pitch quantizer snaps modulated pitch to (degrees relative to the played note).
pub const PITCH_QUANT_OPTIONS: &[&str] = &[
    "Off",
    "Chromatic",
    "Major",
    "Minor",
    "Harmonic Minor",
    "Dorian",
    "Mixolydian",
    "Pentatonic Major",
    "Pentatonic Minor",
    "Whole Tone",
    "Fifths",
    "Octaves",
];
/// Options of `osc*_uni_stack`.
pub const UNI_STACK_OPTIONS: &[&str] = &["Off", "Octave", "Fifth", "Oct +/-", "Power"];
/// Options of `osc*_uni_curve`.
pub const UNI_CURVE_OPTIONS: &[&str] = &["Linear", "Exp"];
/// Spectral warp slot modes (`oscN_sp_warp{1,2}_mode`).
pub const SP_WARP_OPTIONS: &[&str] = &["Off", "Shift", "Stretch", "Smear", "Comb"];
/// Options of `osc*_uni_mode`.
pub const UNI_MODE_OPTIONS: &[&str] = &["Curve", "Super", "Inverse", "Random"];
/// Options of `voice_mode`.
pub const VOICE_MODE_OPTIONS: &[&str] = &["Poly", "Mono", "Legato"];
/// Options of `glide_mode`.
pub const GLIDE_MODE_OPTIONS: &[&str] = &["Always", "Legato"];
/// Options of `glide_type`.
pub const GLIDE_TYPE_OPTIONS: &[&str] = &["Time", "Rate"];

macro_rules! registry {
    ($( $var:ident => $spec:expr ),* $(,)?) => {
        /// Parameter index into [`PARAMS`]; the order is internal, the string ID is what's stable.
        #[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
        #[repr(u16)]
        pub enum Pid { $($var),* }

        /// The registry, in [`Pid`] order.
        pub const PARAMS: &[ParamSpec] = &[ $($spec),* ];

        impl Pid {
            /// All parameters in registry order.
            pub const ALL: &'static [Pid] = &[ $(Pid::$var),* ];
        }
    };
}

registry! {
    Gain => float("gain", "Master Gain", "Gain", Unit::Gain, (0.0, 2.0, 0.5, 1.0 / 3.0), SMOOTH,
        "Output level after all voices."),
    Quality => choice("quality", "Quality", "Quality", QUALITY_OPTIONS, 1,
        "Eco: linear interpolation, unison ≤ 4. Normal/High: Hermite interpolation."),
    AmpAttack => float("amp_attack", "Amp Attack", "Attack", Unit::Seconds, (0.0005, 10.0, 0.005, TIME_SKEW), 0.0,
        "Amp envelope attack time (linear rise)."),
    AmpDecay => float("amp_decay", "Amp Decay", "Decay", Unit::Seconds, (0.001, 20.0, 0.3, TIME_SKEW), 0.0,
        "Amp envelope decay time (-60 dB) to the sustain level."),
    AmpSustain => float("amp_sustain", "Amp Sustain", "Sustain", Unit::Percent, (0.0, 1.0, 0.8, 1.0), 0.0,
        "Amp envelope sustain level."),
    AmpRelease => float("amp_release", "Amp Release", "Release", Unit::Seconds, (0.001, 20.0, 0.2, TIME_SKEW), 0.0,
        "Amp envelope release time (-60 dB)."),
    BendRange => int("bend_range", "Bend Range", "Bend", Unit::Semitones, (0, 48, 2),
        "Pitch-bend range in semitones: normal keyboards, and the MPE master channel."),
    AmpVel => float("amp_vel", "Velocity Amt", "Vel", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "How much note velocity (strike) sets the level."),

    Mpe => boolean("mpe", "MPE", "MPE", false,
        "MPE mode: every note on its own channel with its own bend, slide and pressure."),
    MpeZone => choice("mpe_zone", "MPE Zone", "MPE Zone", MPE_ZONE_OPTIONS, 0,
        "Auto follows the controller's MPE configuration message (RPN 6); default lower zone."),
    MpeBendRange => int("mpe_bend_range", "MPE Bend Range", "MPE Bnd", Unit::Semitones, (0, 96, 48),
        "Pitch-bend range of MPE member channels (RPN 0 from the controller overrides it)."),
    SlideAmt => float("slide_amt", "Slide Amt", "Slide", Unit::Bipolar, (-1.0, 1.0, 0.25, 1.0), SMOOTH,
        "Slide (MPE CC74, or mod wheel) → wavetable position of Osc 1–3."),
    PressureAmt => float("pressure_amt", "Pressure Amt", "Press", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Pressure (MPE pressure, or aftertouch) → level boost, up to +6 dB."),
    PressureCurve => choice("pressure_curve", "Pressure Curve", "Prs Crv", CURVE_OPTIONS, 0,
        "Response curve of pressure."),
    LiftAmt => float("lift_amt", "Lift Amt", "Lift", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Release velocity (lift) → release time: a fast lift shortens it, a slow lift lengthens it."),

    Osc1On => boolean("osc1_on", "Osc 1 On", "O1 On", true, "Osc 1 on/off. Off = not processed."),
    Osc1Level => float("osc1_level", "Osc 1 Level", "O1 Lvl", Unit::Gain, LEVEL, SMOOTH, "Osc 1 level."),
    Osc1Pan => float("osc1_pan", "Osc 1 Pan", "O1 Pan", Unit::Pan, PAN, SMOOTH, "Osc 1 pan."),
    Osc1Oct => int("osc1_oct", "Osc 1 Octave", "O1 Oct", Unit::Octaves, (-3, 3, 0), "Osc 1 octave offset."),
    Osc1Semi => int("osc1_semi", "Osc 1 Semi", "O1 Semi", Unit::Semitones, (-24, 24, 0), "Osc 1 semitone offset."),
    Osc1Fine => float("osc1_fine", "Osc 1 Fine", "O1 Fine", Unit::Cents, (-100.0, 100.0, 0.0, 1.0), SMOOTH, "Osc 1 fine tune."),
    Osc1Pos => float("osc1_pos", "Osc 1 Position", "O1 Pos", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Osc 1 wavetable position (frame morph)."),
    Osc1Unison => int("osc1_unison", "Osc 1 Unison", "O1 Uni", Unit::None, (1, 16, 1), "Osc 1 unison voices."),
    Osc1Detune => float("osc1_detune", "Osc 1 Detune", "O1 Det", Unit::Cents, (0.0, 100.0, 10.0, 0.5), SMOOTH,
        "Osc 1 unison detune (outer voices ±)."),
    Osc1Width => float("osc1_width", "Osc 1 Width", "O1 Wid", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 1 unison stereo width."),

    Osc2On => boolean("osc2_on", "Osc 2 On", "O2 On", false, "Osc 2 on/off. Off = not processed."),
    Osc2Level => float("osc2_level", "Osc 2 Level", "O2 Lvl", Unit::Gain, LEVEL, SMOOTH, "Osc 2 level."),
    Osc2Pan => float("osc2_pan", "Osc 2 Pan", "O2 Pan", Unit::Pan, PAN, SMOOTH, "Osc 2 pan."),
    Osc2Oct => int("osc2_oct", "Osc 2 Octave", "O2 Oct", Unit::Octaves, (-3, 3, 0), "Osc 2 octave offset."),
    Osc2Semi => int("osc2_semi", "Osc 2 Semi", "O2 Semi", Unit::Semitones, (-24, 24, 0), "Osc 2 semitone offset."),
    Osc2Fine => float("osc2_fine", "Osc 2 Fine", "O2 Fine", Unit::Cents, (-100.0, 100.0, 0.0, 1.0), SMOOTH, "Osc 2 fine tune."),
    Osc2Pos => float("osc2_pos", "Osc 2 Position", "O2 Pos", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Osc 2 wavetable position (frame morph)."),
    Osc2Unison => int("osc2_unison", "Osc 2 Unison", "O2 Uni", Unit::None, (1, 16, 1), "Osc 2 unison voices."),
    Osc2Detune => float("osc2_detune", "Osc 2 Detune", "O2 Det", Unit::Cents, (0.0, 100.0, 10.0, 0.5), SMOOTH,
        "Osc 2 unison detune (outer voices ±)."),
    Osc2Width => float("osc2_width", "Osc 2 Width", "O2 Wid", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 2 unison stereo width."),

    Osc3On => boolean("osc3_on", "Osc 3 On", "O3 On", false, "Osc 3 on/off. Off = not processed."),
    Osc3Level => float("osc3_level", "Osc 3 Level", "O3 Lvl", Unit::Gain, LEVEL, SMOOTH, "Osc 3 level."),
    Osc3Pan => float("osc3_pan", "Osc 3 Pan", "O3 Pan", Unit::Pan, PAN, SMOOTH, "Osc 3 pan."),
    Osc3Oct => int("osc3_oct", "Osc 3 Octave", "O3 Oct", Unit::Octaves, (-3, 3, 0), "Osc 3 octave offset."),
    Osc3Semi => int("osc3_semi", "Osc 3 Semi", "O3 Semi", Unit::Semitones, (-24, 24, 0), "Osc 3 semitone offset."),
    Osc3Fine => float("osc3_fine", "Osc 3 Fine", "O3 Fine", Unit::Cents, (-100.0, 100.0, 0.0, 1.0), SMOOTH, "Osc 3 fine tune."),
    Osc3Pos => float("osc3_pos", "Osc 3 Position", "O3 Pos", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Osc 3 wavetable position (frame morph)."),
    Osc3Unison => int("osc3_unison", "Osc 3 Unison", "O3 Uni", Unit::None, (1, 16, 1), "Osc 3 unison voices."),
    Osc3Detune => float("osc3_detune", "Osc 3 Detune", "O3 Det", Unit::Cents, (0.0, 100.0, 10.0, 0.5), SMOOTH,
        "Osc 3 unison detune (outer voices ±)."),
    Osc3Width => float("osc3_width", "Osc 3 Width", "O3 Wid", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 3 unison stereo width."),

    SubOn => boolean("sub_on", "Sub On", "Sub On", false, "Sub oscillator on/off (tracks Osc 1 pitch)."),
    SubShape => choice("sub_shape", "Sub Shape", "Sub Shp", SUB_SHAPE_OPTIONS, 0, "Sub oscillator waveform."),
    SubOct => choice("sub_oct", "Sub Octave", "Sub Oct", SUB_OCT_OPTIONS, 0, "Sub octave below Osc 1."),
    SubLevel => float("sub_level", "Sub Level", "Sub Lvl", Unit::Gain, LEVEL, SMOOTH, "Sub oscillator level."),
    SubPan => float("sub_pan", "Sub Pan", "Sub Pan", Unit::Pan, PAN, SMOOTH, "Sub oscillator pan."),

    NoiseOn => boolean("noise_on", "Noise On", "Nse On", false, "Noise on/off."),
    NoiseColor => choice("noise_color", "Noise Color", "Nse Col", NOISE_COLOR_OPTIONS, 0, "Noise color."),
    NoiseTone => float("noise_tone", "Noise Tone", "Nse Tone", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Noise tilt: dark (-) to bright (+)."),
    NoiseStereo => boolean("noise_stereo", "Noise Stereo", "Nse St", true, "Decorrelated stereo noise (off = mono)."),
    NoiseLevel => float("noise_level", "Noise Level", "Nse Lvl", Unit::Gain, (0.0, 1.0, 0.25, 0.5), SMOOTH, "Noise level."),
    NoisePan => float("noise_pan", "Noise Pan", "Nse Pan", Unit::Pan, PAN, SMOOTH, "Noise pan."),

    // FM / PM / AM matrix: modulator → carrier. Amount 0..1 = modulation index 0..10.
    Fm3To2 => float("fm_osc3_osc2", "FM Osc3 > Osc2", "FM 3>2", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 3 modulates Osc 2 (PM / FM / AM per Osc 2's FM mode)."),
    Fm3To1 => float("fm_osc3_osc1", "FM Osc3 > Osc1", "FM 3>1", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 3 modulates Osc 1 (PM / FM / AM per Osc 1's FM mode)."),
    Fm2To1 => float("fm_osc2_osc1", "FM Osc2 > Osc1", "FM 2>1", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 2 modulates Osc 1 (PM / FM / AM per Osc 1's FM mode)."),
    FmSubTo1 => float("fm_sub_osc1", "FM Sub > Osc1", "FM Sub>1", Unit::Percent, FM_AMT, SMOOTH,
        "Sub oscillator modulates Osc 1."),
    FmSubTo2 => float("fm_sub_osc2", "FM Sub > Osc2", "FM Sub>2", Unit::Percent, FM_AMT, SMOOTH,
        "Sub oscillator modulates Osc 2."),
    FmSubTo3 => float("fm_sub_osc3", "FM Sub > Osc3", "FM Sub>3", Unit::Percent, FM_AMT, SMOOTH,
        "Sub oscillator modulates Osc 3."),
    FmNoiseTo1 => float("fm_noise_osc1", "FM Noise > Osc1", "FM Nse>1", Unit::Percent, FM_AMT, SMOOTH,
        "Noise modulates Osc 1."),
    FmNoiseTo2 => float("fm_noise_osc2", "FM Noise > Osc2", "FM Nse>2", Unit::Percent, FM_AMT, SMOOTH,
        "Noise modulates Osc 2."),
    FmNoiseTo3 => float("fm_noise_osc3", "FM Noise > Osc3", "FM Nse>3", Unit::Percent, FM_AMT, SMOOTH,
        "Noise modulates Osc 3."),
    Fm1To2 => float("fm_osc1_osc2", "FM Osc1 > Osc2", "FM 1>2", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 1 modulates Osc 2 (one sample later; per-sample path)."),
    Fm1To3 => float("fm_osc1_osc3", "FM Osc1 > Osc3", "FM 1>3", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 1 modulates Osc 3 (one sample later; per-sample path)."),
    Fm2To3 => float("fm_osc2_osc3", "FM Osc2 > Osc3", "FM 2>3", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 2 modulates Osc 3 (one sample later; per-sample path)."),
    Fb1 => float("fm_osc1_osc1", "Osc 1 Feedback", "O1 FB", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 1 modulates itself (one-sample delay, lowpassed; index up to π). Saw-like, then noisy."),
    Fb2 => float("fm_osc2_osc2", "Osc 2 Feedback", "O2 FB", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 2 modulates itself (one-sample delay, lowpassed; index up to π). Saw-like, then noisy."),
    Fb3 => float("fm_osc3_osc3", "Osc 3 Feedback", "O3 FB", Unit::Percent, FM_AMT, SMOOTH,
        "Osc 3 modulates itself (one-sample delay, lowpassed; index up to π). Saw-like, then noisy."),
    Osc2Sync => boolean("osc2_sync", "Osc 2 Sync", "O2 Sync", false,
        "Hard sync: Osc 2 restarts its cycle with every cycle of Osc 1 (band-limited). Tune Osc 2 up for the classic sweep."),
    Osc3Sync => boolean("osc3_sync", "Osc 3 Sync", "O3 Sync", false,
        "Hard sync: Osc 3 restarts its cycle with every cycle of Osc 1 (band-limited). Tune Osc 3 up for the classic sweep."),
    Osc1FmMode => choice("osc1_fm_mode", "Osc 1 FM Mode", "O1 FM", FM_MODE_OPTIONS, 0,
        "How Osc 1 is modulated: PM (phase, stable pitch), FM (linear through-zero), AM (ring at full depth)."),
    Osc2FmMode => choice("osc2_fm_mode", "Osc 2 FM Mode", "O2 FM", FM_MODE_OPTIONS, 0,
        "How Osc 2 is modulated: PM (phase, stable pitch), FM (linear through-zero), AM (ring at full depth)."),
    Osc3FmMode => choice("osc3_fm_mode", "Osc 3 FM Mode", "O3 FM", FM_MODE_OPTIONS, 0,
        "How Osc 3 is modulated: PM (phase, stable pitch), FM (linear through-zero), AM (ring at full depth)."),

    // Osc 1 engine and sampler settings (applied per block; start at note-on).
    Osc1Type => choice("osc1_type", "Osc 1 Type", "O1 Type", OSC_TYPE_OPTIONS, 0,
        "Osc 1 engine. Sounding notes keep theirs; new notes use the new engine."),
    Osc1Root => int("osc1_root", "Osc 1 Root", "O1 Root", Unit::None, (0, 127, 60),
        "Sampler: MIDI note at which Osc 1's sample plays at its recorded pitch."),
    Osc1Start => float("osc1_start", "Osc 1 Start", "O1 Strt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: where Osc 1's notes start in the sample."),
    Osc1Loop => choice("osc1_loop", "Osc 1 Loop", "O1 Loop", LOOP_OPTIONS, 0,
        "Sampler: play once (Off), loop forward with a crossfade, or bounce (Ping-Pong)."),
    Osc1LoopStart => float("osc1_loop_start", "Osc 1 Loop Start", "O1 LpS", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: Osc 1 loop start."),
    Osc1LoopEnd => float("osc1_loop_end", "Osc 1 Loop End", "O1 LpE", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: Osc 1 loop end."),
    Osc1Xfade => float("osc1_xfade", "Osc 1 Loop Fade", "O1 XF", Unit::Percent, (0.0, 0.5, 0.0, 1.0), 0.0,
        "Sampler: equal-power crossfade at Osc 1's forward-loop seam, as a share of the loop."),
    // Osc 2 engine and sampler settings (applied per block; start at note-on).
    Osc2Type => choice("osc2_type", "Osc 2 Type", "O2 Type", OSC_TYPE_OPTIONS, 0,
        "Osc 2 engine. Sounding notes keep theirs; new notes use the new engine."),
    Osc2Root => int("osc2_root", "Osc 2 Root", "O2 Root", Unit::None, (0, 127, 60),
        "Sampler: MIDI note at which Osc 2's sample plays at its recorded pitch."),
    Osc2Start => float("osc2_start", "Osc 2 Start", "O2 Strt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: where Osc 2's notes start in the sample."),
    Osc2Loop => choice("osc2_loop", "Osc 2 Loop", "O2 Loop", LOOP_OPTIONS, 0,
        "Sampler: play once (Off), loop forward with a crossfade, or bounce (Ping-Pong)."),
    Osc2LoopStart => float("osc2_loop_start", "Osc 2 Loop Start", "O2 LpS", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: Osc 2 loop start."),
    Osc2LoopEnd => float("osc2_loop_end", "Osc 2 Loop End", "O2 LpE", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: Osc 2 loop end."),
    Osc2Xfade => float("osc2_xfade", "Osc 2 Loop Fade", "O2 XF", Unit::Percent, (0.0, 0.5, 0.0, 1.0), 0.0,
        "Sampler: equal-power crossfade at Osc 2's forward-loop seam, as a share of the loop."),
    // Osc 3 engine and sampler settings (applied per block; start at note-on).
    Osc3Type => choice("osc3_type", "Osc 3 Type", "O3 Type", OSC_TYPE_OPTIONS, 0,
        "Osc 3 engine. Sounding notes keep theirs; new notes use the new engine."),
    Osc3Root => int("osc3_root", "Osc 3 Root", "O3 Root", Unit::None, (0, 127, 60),
        "Sampler: MIDI note at which Osc 3's sample plays at its recorded pitch."),
    Osc3Start => float("osc3_start", "Osc 3 Start", "O3 Strt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: where Osc 3's notes start in the sample."),
    Osc3Loop => choice("osc3_loop", "Osc 3 Loop", "O3 Loop", LOOP_OPTIONS, 0,
        "Sampler: play once (Off), loop forward with a crossfade, or bounce (Ping-Pong)."),
    Osc3LoopStart => float("osc3_loop_start", "Osc 3 Loop Start", "O3 LpS", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sampler: Osc 3 loop start."),
    Osc3LoopEnd => float("osc3_loop_end", "Osc 3 Loop End", "O3 LpE", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: Osc 3 loop end."),
    Osc3Xfade => float("osc3_xfade", "Osc 3 Loop Fade", "O3 XF", Unit::Percent, (0.0, 0.5, 0.0, 1.0), 0.0,
        "Sampler: equal-power crossfade at Osc 3's forward-loop seam, as a share of the loop."),

    // Osc 1 granular settings (applied at control rate; grain parameters latch at grain spawn).
    Osc1GrSrc => choice("osc1_gr_src", "Osc 1 Grain Source", "O1 GSrc", GR_SOURCE_OPTIONS, 1,
        "Granular: audio source for Osc 1 (loaded Sample / zones, or loaded Wavetable)."),
    Osc1GrWin => choice("osc1_gr_win", "Osc 1 Grain Window", "O1 GWin", GR_WINDOW_OPTIONS, 0,
        "Granular: grain envelope shape (Hann, Tukey, or Gauss)."),
    Osc1GrPos => float("osc1_gr_pos", "Osc 1 Grain Pos", "O1 GPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Granular: read position in Osc 1's sample or wavetable."),
    Osc1GrSpray => float("osc1_gr_spray", "Osc 1 Grain Spray", "O1 GSpr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Granular: random position spread and organic trigger timing jitter (0 % = periodic)."),
    Osc1GrSize => float("osc1_gr_size", "Osc 1 Grain Size", "O1 GSiz", Unit::Seconds, (0.005, 0.5, 0.08, 0.4), 0.0,
        "Granular: grain duration (5–500 ms)."),
    Osc1GrDensity => float("osc1_gr_density", "Osc 1 Grain Density", "O1 GDen", Unit::Hz, (0.0, 200.0, 20.0, 0.5), 0.0,
        "Granular: grains triggered per second (0 = silence)."),
    Osc1GrScan => float("osc1_gr_scan", "Osc 1 Grain Scan", "O1 GScn", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Granular: automatic position scan speed (0 % = freeze, 100 % = original speed)."),
    Osc1GrPitchSpread => float("osc1_gr_pitch_spread", "Osc 1 Pitch Spread", "O1 GPit", Unit::FloatSemitones, (0.0, 12.0, 0.15, 0.4), 0.0,
        "Granular: bipolar random pitch offset per grain (0–12 semitones)."),
    Osc1GrPanSpread => float("osc1_gr_pan_spread", "Osc 1 Pan Spread", "O1 GPan", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Granular: random stereo pan spread per grain."),
    Osc1GrReverse => float("osc1_gr_reverse", "Osc 1 Grain Reverse", "O1 GRev", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Granular: probability of playing grains backwards (0–100 %)."),

    // Osc 2 granular settings.
    Osc2GrSrc => choice("osc2_gr_src", "Osc 2 Grain Source", "O2 GSrc", GR_SOURCE_OPTIONS, 1,
        "Granular: audio source for Osc 2 (loaded Sample / zones, or loaded Wavetable)."),
    Osc2GrWin => choice("osc2_gr_win", "Osc 2 Grain Window", "O2 GWin", GR_WINDOW_OPTIONS, 0,
        "Granular: grain envelope shape (Hann, Tukey, or Gauss)."),
    Osc2GrPos => float("osc2_gr_pos", "Osc 2 Grain Pos", "O2 GPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Granular: read position in Osc 2's sample or wavetable."),
    Osc2GrSpray => float("osc2_gr_spray", "Osc 2 Grain Spray", "O2 GSpr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Granular: random position spread and organic trigger timing jitter (0 % = periodic)."),
    Osc2GrSize => float("osc2_gr_size", "Osc 2 Grain Size", "O2 GSiz", Unit::Seconds, (0.005, 0.5, 0.08, 0.4), 0.0,
        "Granular: grain duration (5–500 ms)."),
    Osc2GrDensity => float("osc2_gr_density", "Osc 2 Grain Density", "O2 GDen", Unit::Hz, (0.0, 200.0, 20.0, 0.5), 0.0,
        "Granular: grains triggered per second (0 = silence)."),
    Osc2GrScan => float("osc2_gr_scan", "Osc 2 Grain Scan", "O2 GScn", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Granular: automatic position scan speed (0 % = freeze, 100 % = original speed)."),
    Osc2GrPitchSpread => float("osc2_gr_pitch_spread", "Osc 2 Pitch Spread", "O2 GPit", Unit::FloatSemitones, (0.0, 12.0, 0.15, 0.4), 0.0,
        "Granular: bipolar random pitch offset per grain (0–12 semitones)."),
    Osc2GrPanSpread => float("osc2_gr_pan_spread", "Osc 2 Pan Spread", "O2 GPan", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Granular: random stereo pan spread per grain."),
    Osc2GrReverse => float("osc2_gr_reverse", "Osc 2 Grain Reverse", "O2 GRev", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Granular: probability of playing grains backwards (0–100 %)."),

    // Osc 3 granular settings.
    Osc3GrSrc => choice("osc3_gr_src", "Osc 3 Grain Source", "O3 GSrc", GR_SOURCE_OPTIONS, 1,
        "Granular: audio source for Osc 3 (loaded Sample / zones, or loaded Wavetable)."),
    Osc3GrWin => choice("osc3_gr_win", "Osc 3 Grain Window", "O3 GWin", GR_WINDOW_OPTIONS, 0,
        "Granular: grain envelope shape (Hann, Tukey, or Gauss)."),
    Osc3GrPos => float("osc3_gr_pos", "Osc 3 Grain Pos", "O3 GPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Granular: read position in Osc 3's sample or wavetable."),
    Osc3GrSpray => float("osc3_gr_spray", "Osc 3 Grain Spray", "O3 GSpr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Granular: random position spread and organic trigger timing jitter (0 % = periodic)."),
    Osc3GrSize => float("osc3_gr_size", "Osc 3 Grain Size", "O3 GSiz", Unit::Seconds, (0.005, 0.5, 0.08, 0.4), 0.0,
        "Granular: grain duration (5–500 ms)."),
    Osc3GrDensity => float("osc3_gr_density", "Osc 3 Grain Density", "O3 GDen", Unit::Hz, (0.0, 200.0, 20.0, 0.5), 0.0,
        "Granular: grains triggered per second (0 = silence)."),
    Osc3GrScan => float("osc3_gr_scan", "Osc 3 Grain Scan", "O3 GScn", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Granular: automatic position scan speed (0 % = freeze, 100 % = original speed)."),
    Osc3GrPitchSpread => float("osc3_gr_pitch_spread", "Osc 3 Pitch Spread", "O3 GPit", Unit::FloatSemitones, (0.0, 12.0, 0.15, 0.4), 0.0,
        "Granular: bipolar random pitch offset per grain (0–12 semitones)."),
    Osc3GrPanSpread => float("osc3_gr_pan_spread", "Osc 3 Pan Spread", "O3 GPan", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Granular: random stereo pan spread per grain."),
    Osc3GrReverse => float("osc3_gr_reverse", "Osc 3 Grain Reverse", "O3 GRev", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Granular: probability of playing grains backwards (0–100 %)."),

    // Osc 1 spectral settings (applied per STFT hop).
    Osc1SpSrc => choice("osc1_sp_src", "Osc 1 Spectral Source", "O1 SSrc", GR_SOURCE_OPTIONS, 1,
        "Spectral: audio source for Osc 1 (loaded Sample / zones, or loaded Wavetable)."),
    Osc1SpFreeze => boolean("osc1_sp_freeze", "Osc 1 Spectral Freeze", "O1 SFrz", false,
        "Spectral: freeze Osc 1's magnitude spectrum while phases advance smoothly."),
    Osc1SpPos => float("osc1_sp_pos", "Osc 1 Spectral Pos", "O1 SPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Spectral: read position in Osc 1's sample or wavetable."),
    Osc1SpSpeed => float("osc1_sp_speed", "Osc 1 Spectral Speed", "O1 SSpd", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Spectral: time-stretch / scan speed (0 % = freeze position, 100 % = original speed)."),
    Osc1SpBlur => float("osc1_sp_blur", "Osc 1 Spectral Blur", "O1 SBlr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Spectral: temporal smoothing of spectral magnitudes across frames."),
    Osc1SpShift => float("osc1_sp_shift", "Osc 1 Bin Shift", "O1 SShf", Unit::ShiftHz, (-500.0, 500.0, 0.0, 1.0), 0.0,
        "Spectral: linear frequency shift of all bins (-500..+500 Hz, inharmonic)."),
    Osc1SpTilt => float("osc1_sp_tilt", "Osc 1 Spectral Tilt", "O1 STlt", Unit::DbOct, (-12.0, 12.0, 0.0, 1.0), 0.0,
        "Spectral: spectral slope around 1 kHz (-12..+12 dB/oct)."),
    Osc1SpLoCut => float("osc1_sp_lo_cut", "Osc 1 Spectral Lo Cut", "O1 SLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral highpass cutoff."),
    Osc1SpHiCut => float("osc1_sp_hi_cut", "Osc 1 Spectral Hi Cut", "O1 SHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral lowpass cutoff."),
    Osc1SpPhase => float("osc1_sp_phase", "Osc 1 Spectral Phase", "O1 SPhs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: phase randomization (0 % = phase-vocoder lock, 100 % = diffuse stereo)."),

    // Osc 2 spectral settings.
    Osc2SpSrc => choice("osc2_sp_src", "Osc 2 Spectral Source", "O2 SSrc", GR_SOURCE_OPTIONS, 1,
        "Spectral: audio source for Osc 2 (loaded Sample / zones, or loaded Wavetable)."),
    Osc2SpFreeze => boolean("osc2_sp_freeze", "Osc 2 Spectral Freeze", "O2 SFrz", false,
        "Spectral: freeze Osc 2's magnitude spectrum while phases advance smoothly."),
    Osc2SpPos => float("osc2_sp_pos", "Osc 2 Spectral Pos", "O2 SPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Spectral: read position in Osc 2's sample or wavetable."),
    Osc2SpSpeed => float("osc2_sp_speed", "Osc 2 Spectral Speed", "O2 SSpd", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Spectral: time-stretch / scan speed (0 % = freeze position, 100 % = original speed)."),
    Osc2SpBlur => float("osc2_sp_blur", "Osc 2 Spectral Blur", "O2 SBlr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Spectral: temporal smoothing of spectral magnitudes across frames."),
    Osc2SpShift => float("osc2_sp_shift", "Osc 2 Bin Shift", "O2 SShf", Unit::ShiftHz, (-500.0, 500.0, 0.0, 1.0), 0.0,
        "Spectral: linear frequency shift of all bins (-500..+500 Hz, inharmonic)."),
    Osc2SpTilt => float("osc2_sp_tilt", "Osc 2 Spectral Tilt", "O2 STlt", Unit::DbOct, (-12.0, 12.0, 0.0, 1.0), 0.0,
        "Spectral: spectral slope around 1 kHz (-12..+12 dB/oct)."),
    Osc2SpLoCut => float("osc2_sp_lo_cut", "Osc 2 Spectral Lo Cut", "O2 SLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral highpass cutoff."),
    Osc2SpHiCut => float("osc2_sp_hi_cut", "Osc 2 Spectral Hi Cut", "O2 SHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral lowpass cutoff."),
    Osc2SpPhase => float("osc2_sp_phase", "Osc 2 Spectral Phase", "O2 SPhs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: phase randomization (0 % = phase-vocoder lock, 100 % = diffuse stereo)."),

    // Osc 3 spectral settings.
    Osc3SpSrc => choice("osc3_sp_src", "Osc 3 Spectral Source", "O3 SSrc", GR_SOURCE_OPTIONS, 1,
        "Spectral: audio source for Osc 3 (loaded Sample / zones, or loaded Wavetable)."),
    Osc3SpFreeze => boolean("osc3_sp_freeze", "Osc 3 Spectral Freeze", "O3 SFrz", false,
        "Spectral: freeze Osc 3's magnitude spectrum while phases advance smoothly."),
    Osc3SpPos => float("osc3_sp_pos", "Osc 3 Spectral Pos", "O3 SPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Spectral: read position in Osc 3's sample or wavetable."),
    Osc3SpSpeed => float("osc3_sp_speed", "Osc 3 Spectral Speed", "O3 SSpd", Unit::Percent, (-2.0, 2.0, 0.0, 1.0), 0.0,
        "Spectral: time-stretch / scan speed (0 % = freeze position, 100 % = original speed)."),
    Osc3SpBlur => float("osc3_sp_blur", "Osc 3 Spectral Blur", "O3 SBlr", Unit::Percent, (0.0, 1.0, 0.15, 1.0), 0.0,
        "Spectral: temporal smoothing of spectral magnitudes across frames."),
    Osc3SpShift => float("osc3_sp_shift", "Osc 3 Bin Shift", "O3 SShf", Unit::ShiftHz, (-500.0, 500.0, 0.0, 1.0), 0.0,
        "Spectral: linear frequency shift of all bins (-500..+500 Hz, inharmonic)."),
    Osc3SpTilt => float("osc3_sp_tilt", "Osc 3 Spectral Tilt", "O3 STlt", Unit::DbOct, (-12.0, 12.0, 0.0, 1.0), 0.0,
        "Spectral: spectral slope around 1 kHz (-12..+12 dB/oct)."),
    Osc3SpLoCut => float("osc3_sp_lo_cut", "Osc 3 Spectral Lo Cut", "O3 SLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral highpass cutoff."),
    Osc3SpHiCut => float("osc3_sp_hi_cut", "Osc 3 Spectral Hi Cut", "O3 SHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Spectral: 24 dB/oct spectral lowpass cutoff."),
    Osc3SpPhase => float("osc3_sp_phase", "Osc 3 Spectral Phase", "O3 SPhs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: phase randomization (0 % = phase-vocoder lock, 100 % = diffuse stereo)."),

    // M4d: Wavetable spectral warps, cross-osc spectral modulation, and spectral motion.
    Osc1WtWarp => choice("osc1_wt_warp", "Osc 1 Spectral Warp", "O1 WWrp", WT_WARP_OPTIONS, 0,
        "Wavetable: off-thread harmonic spectral warp mode (cached per quantized step)."),
    Osc1WtWarpAmt => float("osc1_wt_warp_amt", "Osc 1 Warp Amount", "O1 WAmt", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: spectral warp amount (-100..+100 %)."),
    Osc1SpModSrc => choice("osc1_sp_mod_src", "Osc 1 Spectral Mod Src", "O1 SMSr", SP_MOD_SRC_OPTIONS, 0,
        "Spectral: cross-oscillator spectral modulator source for Osc 1."),
    Osc1SpModMode => choice("osc1_sp_mod_mode", "Osc 1 Spectral Mod Mode", "O1 SMMd", SP_MOD_MODE_OPTIONS, 0,
        "Spectral: cross-osc spectral modulation mode (Vocode, Morph, Gate)."),
    Osc1SpModAmt => float("osc1_sp_mod_amt", "Osc 1 Spectral Mod Amt", "O1 SMAm", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Spectral: cross-osc spectral modulation depth (0–100 %)."),
    Osc1SpMotion => float("osc1_sp_motion", "Osc 1 Spectral Motion", "O1 SMot", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: per-bin slow LFO/shimmer magnitude field depth (0–100 %)."),
    Osc1SpMotionRate => float("osc1_sp_motion_rate", "Osc 1 Motion Rate", "O1 SMRt", Unit::FreqHz, (0.05, 20.0, 0.8, 0.25), 0.0,
        "Spectral: evolution speed of the per-bin spectral motion field (0.05–20 Hz)."),

    Osc2WtWarp => choice("osc2_wt_warp", "Osc 2 Spectral Warp", "O2 WWrp", WT_WARP_OPTIONS, 0,
        "Wavetable: off-thread harmonic spectral warp mode (cached per quantized step)."),
    Osc2WtWarpAmt => float("osc2_wt_warp_amt", "Osc 2 Warp Amount", "O2 WAmt", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: spectral warp amount (-100..+100 %)."),
    Osc2SpModSrc => choice("osc2_sp_mod_src", "Osc 2 Spectral Mod Src", "O2 SMSr", SP_MOD_SRC_OPTIONS, 0,
        "Spectral: cross-oscillator spectral modulator source for Osc 2."),
    Osc2SpModMode => choice("osc2_sp_mod_mode", "Osc 2 Spectral Mod Mode", "O2 SMMd", SP_MOD_MODE_OPTIONS, 0,
        "Spectral: cross-osc spectral modulation mode (Vocode, Morph, Gate)."),
    Osc2SpModAmt => float("osc2_sp_mod_amt", "Osc 2 Spectral Mod Amt", "O2 SMAm", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Spectral: cross-osc spectral modulation depth (0–100 %)."),
    Osc2SpMotion => float("osc2_sp_motion", "Osc 2 Spectral Motion", "O2 SMot", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: per-bin slow LFO/shimmer magnitude field depth (0–100 %)."),
    Osc2SpMotionRate => float("osc2_sp_motion_rate", "Osc 2 Motion Rate", "O2 SMRt", Unit::FreqHz, (0.05, 20.0, 0.8, 0.25), 0.0,
        "Spectral: evolution speed of the per-bin spectral motion field (0.05–20 Hz)."),

    Osc3WtWarp => choice("osc3_wt_warp", "Osc 3 Spectral Warp", "O3 WWrp", WT_WARP_OPTIONS, 0,
        "Wavetable: off-thread harmonic spectral warp mode (cached per quantized step)."),
    Osc3WtWarpAmt => float("osc3_wt_warp_amt", "Osc 3 Warp Amount", "O3 WAmt", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: spectral warp amount (-100..+100 %)."),
    Osc3SpModSrc => choice("osc3_sp_mod_src", "Osc 3 Spectral Mod Src", "O3 SMSr", SP_MOD_SRC_OPTIONS, 0,
        "Spectral: cross-oscillator spectral modulator source for Osc 3."),
    Osc3SpModMode => choice("osc3_sp_mod_mode", "Osc 3 Spectral Mod Mode", "O3 SMMd", SP_MOD_MODE_OPTIONS, 0,
        "Spectral: cross-osc spectral modulation mode (Vocode, Morph, Gate)."),
    Osc3SpModAmt => float("osc3_sp_mod_amt", "Osc 3 Spectral Mod Amt", "O3 SMAm", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Spectral: cross-osc spectral modulation depth (0–100 %)."),
    Osc3SpMotion => float("osc3_sp_motion", "Osc 3 Spectral Motion", "O3 SMot", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral: per-bin slow LFO/shimmer magnitude field depth (0–100 %)."),
    Osc3SpMotionRate => float("osc3_sp_motion_rate", "Osc 3 Motion Rate", "O3 SMRt", Unit::FreqHz, (0.05, 20.0, 0.8, 0.25), 0.0,
        "Spectral: evolution speed of the per-bin spectral motion field (0.05–20 Hz)."),

    // M5c: Wavetable phase-warp slots, unison extras (stack, curve, blend, phase), and voicing/glide.
    Osc1Warp1Mode => choice("osc1_warp1_mode", "Osc 1 Warp 1 Mode", "O1 W1Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 1 mode."),
    Osc1Warp1Amt => float("osc1_warp1_amt", "Osc 1 Warp 1 Amt", "O1 W1Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 1 amount (0–100 %)."),
    Osc1Warp2Mode => choice("osc1_warp2_mode", "Osc 1 Warp 2 Mode", "O1 W2Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 2 mode (chained after slot 1)."),
    Osc1Warp2Amt => float("osc1_warp2_amt", "Osc 1 Warp 2 Amt", "O1 W2Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 2 amount (0–100 %)."),
    Osc1UniStack => choice("osc1_uni_stack", "Osc 1 Unison Stack", "O1 UStk", UNI_STACK_OPTIONS, 0,
        "Unison: pitch-stacking preset for outer unison voices."),
    Osc1UniCurve => choice("osc1_uni_curve", "Osc 1 Unison Curve", "O1 UCrv", UNI_CURVE_OPTIONS, 0,
        "Unison: detune spacing curve (Linear or Exponential)."),
    Osc1UniBlend => float("osc1_uni_blend", "Osc 1 Unison Blend", "O1 UBld", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Unison: center vs. side voices level balance (50 % = uniform)."),
    Osc1UniPhase => float("osc1_uni_phase", "Osc 1 Unison Phase", "O1 UPhs", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Unison: random start-phase spread on unison voices (0 % = locked, 100 % = full random)."),

    Osc2Warp1Mode => choice("osc2_warp1_mode", "Osc 2 Warp 1 Mode", "O2 W1Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 1 mode."),
    Osc2Warp1Amt => float("osc2_warp1_amt", "Osc 2 Warp 1 Amt", "O2 W1Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 1 amount (0–100 %)."),
    Osc2Warp2Mode => choice("osc2_warp2_mode", "Osc 2 Warp 2 Mode", "O2 W2Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 2 mode (chained after slot 1)."),
    Osc2Warp2Amt => float("osc2_warp2_amt", "Osc 2 Warp 2 Amt", "O2 W2Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 2 amount (0–100 %)."),
    Osc2UniStack => choice("osc2_uni_stack", "Osc 2 Unison Stack", "O2 UStk", UNI_STACK_OPTIONS, 0,
        "Unison: pitch-stacking preset for outer unison voices."),
    Osc2UniCurve => choice("osc2_uni_curve", "Osc 2 Unison Curve", "O2 UCrv", UNI_CURVE_OPTIONS, 0,
        "Unison: detune spacing curve (Linear or Exponential)."),
    Osc2UniBlend => float("osc2_uni_blend", "Osc 2 Unison Blend", "O2 UBld", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Unison: center vs. side voices level balance (50 % = uniform)."),
    Osc2UniPhase => float("osc2_uni_phase", "Osc 2 Unison Phase", "O2 UPhs", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Unison: random start-phase spread on unison voices (0 % = locked, 100 % = full random)."),

    Osc3Warp1Mode => choice("osc3_warp1_mode", "Osc 3 Warp 1 Mode", "O3 W1Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 1 mode."),
    Osc3Warp1Amt => float("osc3_warp1_amt", "Osc 3 Warp 1 Amt", "O3 W1Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 1 amount (0–100 %)."),
    Osc3Warp2Mode => choice("osc3_warp2_mode", "Osc 3 Warp 2 Mode", "O3 W2Md", PHASE_WARP_OPTIONS, 0,
        "Wavetable: phase-domain warp slot 2 mode (chained after slot 1)."),
    Osc3Warp2Amt => float("osc3_warp2_amt", "Osc 3 Warp 2 Amt", "O3 W2Am", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Wavetable: phase-domain warp slot 2 amount (0–100 %)."),
    Osc3UniStack => choice("osc3_uni_stack", "Osc 3 Unison Stack", "O3 UStk", UNI_STACK_OPTIONS, 0,
        "Unison: pitch-stacking preset for outer unison voices."),
    Osc3UniCurve => choice("osc3_uni_curve", "Osc 3 Unison Curve", "O3 UCrv", UNI_CURVE_OPTIONS, 0,
        "Unison: detune spacing curve (Linear or Exponential)."),
    Osc3UniBlend => float("osc3_uni_blend", "Osc 3 Unison Blend", "O3 UBld", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Unison: center vs. side voices level balance (50 % = uniform)."),
    Osc3UniPhase => float("osc3_uni_phase", "Osc 3 Unison Phase", "O3 UPhs", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Unison: random start-phase spread on unison voices (0 % = locked, 100 % = full random)."),

    VoiceMode => choice("voice_mode", "Voice Mode", "VoicMd", VOICE_MODE_OPTIONS, 0,
        "Voicing: Polyphonic, Monophonic (retrigger), or Legato (smooth pitch glide)."),
    VoiceLimit => int("voice_limit", "Voice Limit", "Voices", Unit::None, (1, 16, 16),
        "Maximum active polyphonic voices (1–16)."),
    GlideTime => float("glide_time", "Glide Time", "Glide", Unit::Seconds, (0.0, 2.0, 0.0, 0.35), 0.0,
        "Portamento / pitch glide duration (0–2 s)."),
    GlideMode => choice("glide_mode", "Glide Mode", "GldMd", GLIDE_MODE_OPTIONS, 0,
        "Glide trigger: Always or only on overlapping Legato notes."),
    GlideType => choice("glide_type", "Glide Type", "GldTp", GLIDE_TYPE_OPTIONS, 0,
        "Glide timing: constant Time regardless of interval, or constant Rate per octave."),

    // Osc 1 PaulStretch settings (M4c).
    Osc1StSrc => choice("osc1_st_src", "Osc 1 Stretch Source", "O1 PSrc", GR_SOURCE_OPTIONS, 1,
        "Stretch: audio source for Osc 1 (loaded Sample / zones, or loaded Wavetable)."),
    Osc1StWin => choice("osc1_st_win", "Osc 1 Stretch Window", "O1 PWin", STRETCH_WINDOW_OPTIONS, 4,
        "Stretch: FFT window length (4096..262144 samples, latched per note)."),
    Osc1StFreeze => boolean("osc1_st_freeze", "Osc 1 Stretch Freeze", "O1 PFrz", false,
        "Stretch: freeze read position while fresh random phases keep the texture evolving."),
    Osc1StStretch => float("osc1_st_stretch", "Osc 1 Stretch Factor", "O1 PStr", Unit::Stretch, (1.0, 10_000.0, 8.0, 0.2), 0.0,
        "Stretch: time-stretch ratio (1x..10000x)."),
    Osc1StPos => float("osc1_st_pos", "Osc 1 Stretch Pos", "O1 PPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Stretch: start / scan position in Osc 1's sample or wavetable."),
    Osc1StHarm => float("osc1_st_harm", "Osc 1 Stretch Harmonics", "O1 PHrm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: harmonic series emphasis around the played note fundamental."),
    Osc1StOctSub => float("osc1_st_oct_sub", "Osc 1 Stretch Oct -1", "O1 PO-1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: sub-octave (-1 oct) spectral layer mix."),
    Osc1StOctHi => float("osc1_st_oct_hi", "Osc 1 Stretch Oct +1", "O1 PO+1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: upper-octave (+1 oct) spectral layer mix."),
    Osc1StSpread => float("osc1_st_spread", "Osc 1 Stretch Spread", "O1 PSpr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: bin-domain magnitude smoothing (smears peaks into lush clouds)."),
    Osc1StTonal => float("osc1_st_tonal", "Osc 1 Stretch Tonal", "O1 PTon", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: Noise (-100 %) <-> Tonal peaks (+100 %) separation."),
    Osc1StLoCut => float("osc1_st_lo_cut", "Osc 1 Stretch Lo Cut", "O1 PLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral highpass cutoff."),
    Osc1StHiCut => float("osc1_st_hi_cut", "Osc 1 Stretch Hi Cut", "O1 PHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral lowpass cutoff."),
    Osc1StComp => float("osc1_st_comp", "Osc 1 Stretch Comp", "O1 PCmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: spectral magnitude compressor bringing up delicate upper harmonics."),

    // Osc 2 PaulStretch settings.
    Osc2StSrc => choice("osc2_st_src", "Osc 2 Stretch Source", "O2 PSrc", GR_SOURCE_OPTIONS, 1,
        "Stretch: audio source for Osc 2 (loaded Sample / zones, or loaded Wavetable)."),
    Osc2StWin => choice("osc2_st_win", "Osc 2 Stretch Window", "O2 PWin", STRETCH_WINDOW_OPTIONS, 4,
        "Stretch: FFT window length (4096..262144 samples, latched per note)."),
    Osc2StFreeze => boolean("osc2_st_freeze", "Osc 2 Stretch Freeze", "O2 PFrz", false,
        "Stretch: freeze read position while fresh random phases keep the texture evolving."),
    Osc2StStretch => float("osc2_st_stretch", "Osc 2 Stretch Factor", "O2 PStr", Unit::Stretch, (1.0, 10_000.0, 8.0, 0.2), 0.0,
        "Stretch: time-stretch ratio (1x..10000x)."),
    Osc2StPos => float("osc2_st_pos", "Osc 2 Stretch Pos", "O2 PPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Stretch: start / scan position in Osc 2's sample or wavetable."),
    Osc2StHarm => float("osc2_st_harm", "Osc 2 Stretch Harmonics", "O2 PHrm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: harmonic series emphasis around the played note fundamental."),
    Osc2StOctSub => float("osc2_st_oct_sub", "Osc 2 Stretch Oct -1", "O2 PO-1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: sub-octave (-1 oct) spectral layer mix."),
    Osc2StOctHi => float("osc2_st_oct_hi", "Osc 2 Stretch Oct +1", "O2 PO+1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: upper-octave (+1 oct) spectral layer mix."),
    Osc2StSpread => float("osc2_st_spread", "Osc 2 Stretch Spread", "O2 PSpr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: bin-domain magnitude smoothing (smears peaks into lush clouds)."),
    Osc2StTonal => float("osc2_st_tonal", "Osc 2 Stretch Tonal", "O2 PTon", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: Noise (-100 %) <-> Tonal peaks (+100 %) separation."),
    Osc2StLoCut => float("osc2_st_lo_cut", "Osc 2 Stretch Lo Cut", "O2 PLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral highpass cutoff."),
    Osc2StHiCut => float("osc2_st_hi_cut", "Osc 2 Stretch Hi Cut", "O2 PHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral lowpass cutoff."),
    Osc2StComp => float("osc2_st_comp", "Osc 2 Stretch Comp", "O2 PCmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: spectral magnitude compressor bringing up delicate upper harmonics."),

    // Osc 3 PaulStretch settings.
    Osc3StSrc => choice("osc3_st_src", "Osc 3 Stretch Source", "O3 PSrc", GR_SOURCE_OPTIONS, 1,
        "Stretch: audio source for Osc 3 (loaded Sample / zones, or loaded Wavetable)."),
    Osc3StWin => choice("osc3_st_win", "Osc 3 Stretch Window", "O3 PWin", STRETCH_WINDOW_OPTIONS, 4,
        "Stretch: FFT window length (4096..262144 samples, latched per note)."),
    Osc3StFreeze => boolean("osc3_st_freeze", "Osc 3 Stretch Freeze", "O3 PFrz", false,
        "Stretch: freeze read position while fresh random phases keep the texture evolving."),
    Osc3StStretch => float("osc3_st_stretch", "Osc 3 Stretch Factor", "O3 PStr", Unit::Stretch, (1.0, 10_000.0, 8.0, 0.2), 0.0,
        "Stretch: time-stretch ratio (1x..10000x)."),
    Osc3StPos => float("osc3_st_pos", "Osc 3 Stretch Pos", "O3 PPos", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Stretch: start / scan position in Osc 3's sample or wavetable."),
    Osc3StHarm => float("osc3_st_harm", "Osc 3 Stretch Harmonics", "O3 PHrm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: harmonic series emphasis around the played note fundamental."),
    Osc3StOctSub => float("osc3_st_oct_sub", "Osc 3 Stretch Oct -1", "O3 PO-1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: sub-octave (-1 oct) spectral layer mix."),
    Osc3StOctHi => float("osc3_st_oct_hi", "Osc 3 Stretch Oct +1", "O3 PO+1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: upper-octave (+1 oct) spectral layer mix."),
    Osc3StSpread => float("osc3_st_spread", "Osc 3 Stretch Spread", "O3 PSpr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: bin-domain magnitude smoothing (smears peaks into lush clouds)."),
    Osc3StTonal => float("osc3_st_tonal", "Osc 3 Stretch Tonal", "O3 PTon", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: Noise (-100 %) <-> Tonal peaks (+100 %) separation."),
    Osc3StLoCut => float("osc3_st_lo_cut", "Osc 3 Stretch Lo Cut", "O3 PLoC", Unit::FreqHz, (20.0, 20_000.0, 20.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral highpass cutoff."),
    Osc3StHiCut => float("osc3_st_hi_cut", "Osc 3 Stretch Hi Cut", "O3 PHiC", Unit::FreqHz, (20.0, 20_000.0, 20_000.0, 0.25), 0.0,
        "Stretch: 24 dB/oct spectral lowpass cutoff."),
    Osc3StComp => float("osc3_st_comp", "Osc 3 Stretch Comp", "O3 PCmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Stretch: spectral magnitude compressor bringing up delicate upper harmonics."),

    // Filter 1 (M5b).
    Flt1On => boolean("flt1_on", "Filter 1 On", "F1 On", false, "Enable Filter 1."),
    Flt1Type => choice("flt1_type", "Filter 1 Type", "F1 Type", FILTER_TYPE_OPTIONS, 0,
        "Filter 1 algorithm (Ladder, SVF 12/24, Comb +/-, Formant, Phaser, Moog, Acid)."),
    Flt1Cutoff => float("flt1_cutoff", "Filter 1 Cutoff", "F1 Cut", Unit::FreqHz, (20.0, 20_000.0, 1_800.0, 0.25), SMOOTH,
        "Filter 1 cutoff frequency (or vowel morph in Formant mode)."),
    Flt1Res => float("flt1_res", "Filter 1 Resonance", "F1 Res", Unit::Percent, (0.0, 1.0, 0.25, 1.0), SMOOTH,
        "Filter 1 resonance / feedback amount."),
    Flt1Drive => float("flt1_drive", "Filter 1 Drive", "F1 Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 1 pre-filter saturation drive (0..24 dB)."),
    Flt1Env => float("flt1_env", "Filter 1 Env", "F1 Env", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Amp envelope modulation depth onto Filter 1 cutoff (±4 octaves)."),
    Flt1Keytrk => float("flt1_keytrk", "Filter 1 Keytrack", "F1 Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Note pitch tracking onto Filter 1 cutoff relative to C4 (MIDI 60)."),
    Flt1Mix => float("flt1_mix", "Filter 1 Mix", "F1 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH,
        "Filter 1 dry/wet mix."),

    // Filter 2 (M5b).
    Flt2On => boolean("flt2_on", "Filter 2 On", "F2 On", false, "Enable Filter 2."),
    Flt2Type => choice("flt2_type", "Filter 2 Type", "F2 Type", FILTER_TYPE_OPTIONS, 3,
        "Filter 2 algorithm (Ladder, SVF 12/24, Comb +/-, Formant, Phaser, Moog, Acid)."),
    Flt2Cutoff => float("flt2_cutoff", "Filter 2 Cutoff", "F2 Cut", Unit::FreqHz, (20.0, 20_000.0, 180.0, 0.25), SMOOTH,
        "Filter 2 cutoff frequency (or vowel morph in Formant mode)."),
    Flt2Res => float("flt2_res", "Filter 2 Resonance", "F2 Res", Unit::Percent, (0.0, 1.0, 0.10, 1.0), SMOOTH,
        "Filter 2 resonance / feedback amount."),
    Flt2Drive => float("flt2_drive", "Filter 2 Drive", "F2 Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 2 pre-filter saturation drive (0..24 dB)."),
    Flt2Env => float("flt2_env", "Filter 2 Env", "F2 Env", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Amp envelope modulation depth onto Filter 2 cutoff (±4 octaves)."),
    Flt2Keytrk => float("flt2_keytrk", "Filter 2 Keytrack", "F2 Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Note pitch tracking onto Filter 2 cutoff relative to C4 (MIDI 60)."),
    Flt2Mix => float("flt2_mix", "Filter 2 Mix", "F2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH,
        "Filter 2 dry/wet mix."),

    // Filter routing & per-source destinations.
    FltRouting => choice("flt_routing", "Filter Routing", "Flt Rte", FILTER_ROUTING_OPTIONS, 0,
        "Serial (F1 -> F2) or Parallel (F1 + F2) filter topology."),
    Osc1Flt => choice("osc1_flt", "Osc 1 Filter", "O1 Flt", SRC_FILTER_OPTIONS, 0,
        "Filter bus destination for Osc 1 (F1, F2, F1+F2, or Direct bypass)."),
    Osc2Flt => choice("osc2_flt", "Osc 2 Filter", "O2 Flt", SRC_FILTER_OPTIONS, 0,
        "Filter bus destination for Osc 2 (F1, F2, F1+F2, or Direct bypass)."),
    Osc3Flt => choice("osc3_flt", "Osc 3 Filter", "O3 Flt", SRC_FILTER_OPTIONS, 0,
        "Filter bus destination for Osc 3 (F1, F2, F1+F2, or Direct bypass)."),
    SubFlt => choice("sub_flt", "Sub Filter", "Sub Flt", SRC_FILTER_OPTIONS, 0,
        "Filter bus destination for Sub oscillator (F1, F2, F1+F2, or Direct bypass)."),
    NoiseFlt => choice("noise_flt", "Noise Filter", "Nse Flt", SRC_FILTER_OPTIONS, 0,
        "Filter bus destination for Noise generator (F1, F2, F1+F2, or Direct bypass)."),

    // Macros 1–8 (M5a).
    Macro1 => float("macro_1", "Macro 1", "Macro 1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 1 modulation source."),
    Macro2 => float("macro_2", "Macro 2", "Macro 2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 2 modulation source."),
    Macro3 => float("macro_3", "Macro 3", "Macro 3", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 3 modulation source."),
    Macro4 => float("macro_4", "Macro 4", "Macro 4", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 4 modulation source."),
    Macro5 => float("macro_5", "Macro 5", "Macro 5", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 5 modulation source."),
    Macro6 => float("macro_6", "Macro 6", "Macro 6", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 6 modulation source."),
    Macro7 => float("macro_7", "Macro 7", "Macro 7", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 7 modulation source."),
    Macro8 => float("macro_8", "Macro 8", "Macro 8", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "User macro 8 modulation source."),

    // Modulation Envelopes 2 & 3 (M5a; Env 1 is amp_*).
    Env2Attack => float("env2_attack", "Env 2 Attack", "E2 Atk", Unit::Seconds, (0.001, 10.0, 0.01, 0.25), 0.0, "Modulation envelope 2 attack time."),
    Env2Decay => float("env2_decay", "Env 2 Decay", "E2 Dec", Unit::Seconds, (0.001, 10.0, 0.4, 0.25), 0.0, "Modulation envelope 2 decay time."),
    Env2Sustain => float("env2_sustain", "Env 2 Sustain", "E2 Sus", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Modulation envelope 2 sustain level."),
    Env2Release => float("env2_release", "Env 2 Release", "E2 Rel", Unit::Seconds, (0.001, 10.0, 0.3, 0.25), 0.0, "Modulation envelope 2 release time."),

    Env3Attack => float("env3_attack", "Env 3 Attack", "E3 Atk", Unit::Seconds, (0.001, 10.0, 0.05, 0.25), 0.0, "Modulation envelope 3 attack time."),
    Env3Decay => float("env3_decay", "Env 3 Decay", "E3 Dec", Unit::Seconds, (0.001, 10.0, 0.8, 0.25), 0.0, "Modulation envelope 3 decay time."),
    Env3Sustain => float("env3_sustain", "Env 3 Sustain", "E3 Sus", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Modulation envelope 3 sustain level."),
    Env3Release => float("env3_release", "Env 3 Release", "E3 Rel", Unit::Seconds, (0.001, 10.0, 0.5, 0.25), 0.0, "Modulation envelope 3 release time."),

    // LFO 1–4 (M5a).
    Lfo1Shape => choice("lfo1_shape", "LFO 1 Shape", "L1 Shp", LFO_SHAPE_OPTIONS, 0, "LFO 1 waveform shape."),
    Lfo1Mode => choice("lfo1_mode", "LFO 1 Mode", "L1 Mode", LFO_MODE_OPTIONS, 1, "LFO 1 trigger mode (Free, Retrig, Env)."),
    Lfo1Sync => boolean("lfo1_sync", "LFO 1 Sync", "L1 Sync", false, "Sync LFO 1 rate to host tempo/beats."),
    Lfo1Rate => float("lfo1_rate", "LFO 1 Rate", "L1 Rate", Unit::FreqHz, (0.02, 40.0, 1.5, 0.25), SMOOTH, "LFO 1 free rate in Hz."),
    Lfo1Div => choice("lfo1_div", "LFO 1 Sync Div", "L1 Div", LFO_DIV_OPTIONS, 8, "LFO 1 tempo-synced musical division."),
    Lfo1Phase => float("lfo1_phase", "LFO 1 Phase", "L1 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 1 phase offset."),
    Lfo1Delay => float("lfo1_delay", "LFO 1 Delay", "L1 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 1 delay before fade-in."),
    Lfo1Rise => float("lfo1_rise", "LFO 1 Rise", "L1 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 1 fade-in rise time."),
    Lfo1Smooth => float("lfo1_smooth", "LFO 1 Smooth", "L1 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 1 output smoothing."),

    Lfo2Shape => choice("lfo2_shape", "LFO 2 Shape", "L2 Shp", LFO_SHAPE_OPTIONS, 1, "LFO 2 waveform shape."),
    Lfo2Mode => choice("lfo2_mode", "LFO 2 Mode", "L2 Mode", LFO_MODE_OPTIONS, 1, "LFO 2 trigger mode (Free, Retrig, Env)."),
    Lfo2Sync => boolean("lfo2_sync", "LFO 2 Sync", "L2 Sync", true, "Sync LFO 2 rate to host tempo/beats."),
    Lfo2Rate => float("lfo2_rate", "LFO 2 Rate", "L2 Rate", Unit::FreqHz, (0.02, 40.0, 0.5, 0.25), SMOOTH, "LFO 2 free rate in Hz."),
    Lfo2Div => choice("lfo2_div", "LFO 2 Sync Div", "L2 Div", LFO_DIV_OPTIONS, 11, "LFO 2 tempo-synced musical division."),
    Lfo2Phase => float("lfo2_phase", "LFO 2 Phase", "L2 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 2 phase offset."),
    Lfo2Delay => float("lfo2_delay", "LFO 2 Delay", "L2 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 2 delay before fade-in."),
    Lfo2Rise => float("lfo2_rise", "LFO 2 Rise", "L2 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 2 fade-in rise time."),
    Lfo2Smooth => float("lfo2_smooth", "LFO 2 Smooth", "L2 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 2 output smoothing."),

    Lfo3Shape => choice("lfo3_shape", "LFO 3 Shape", "L3 Shp", LFO_SHAPE_OPTIONS, 5, "LFO 3 waveform shape."),
    Lfo3Mode => choice("lfo3_mode", "LFO 3 Mode", "L3 Mode", LFO_MODE_OPTIONS, 0, "LFO 3 trigger mode (Free, Retrig, Env)."),
    Lfo3Sync => boolean("lfo3_sync", "LFO 3 Sync", "L3 Sync", false, "Sync LFO 3 rate to host tempo/beats."),
    Lfo3Rate => float("lfo3_rate", "LFO 3 Rate", "L3 Rate", Unit::FreqHz, (0.02, 40.0, 0.35, 0.25), SMOOTH, "LFO 3 free rate in Hz."),
    Lfo3Div => choice("lfo3_div", "LFO 3 Sync Div", "L3 Div", LFO_DIV_OPTIONS, 12, "LFO 3 tempo-synced musical division."),
    Lfo3Phase => float("lfo3_phase", "LFO 3 Phase", "L3 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 3 phase offset."),
    Lfo3Delay => float("lfo3_delay", "LFO 3 Delay", "L3 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 3 delay before fade-in."),
    Lfo3Rise => float("lfo3_rise", "LFO 3 Rise", "L3 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 3 fade-in rise time."),
    Lfo3Smooth => float("lfo3_smooth", "LFO 3 Smooth", "L3 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 3 output smoothing."),

    Lfo4Shape => choice("lfo4_shape", "LFO 4 Shape", "L4 Shp", LFO_SHAPE_OPTIONS, 6, "LFO 4 waveform shape."),
    Lfo4Mode => choice("lfo4_mode", "LFO 4 Mode", "L4 Mode", LFO_MODE_OPTIONS, 0, "LFO 4 trigger mode (Free, Retrig, Env)."),
    Lfo4Sync => boolean("lfo4_sync", "LFO 4 Sync", "L4 Sync", false, "Sync LFO 4 rate to host tempo/beats."),
    Lfo4Rate => float("lfo4_rate", "LFO 4 Rate", "L4 Rate", Unit::FreqHz, (0.02, 40.0, 0.8, 0.25), SMOOTH, "LFO 4 free rate in Hz."),
    Lfo4Div => choice("lfo4_div", "LFO 4 Sync Div", "L4 Div", LFO_DIV_OPTIONS, 8, "LFO 4 tempo-synced musical division."),
    Lfo4Phase => float("lfo4_phase", "LFO 4 Phase", "L4 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 4 phase offset."),
    Lfo4Delay => float("lfo4_delay", "LFO 4 Delay", "L4 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 4 delay before fade-in."),
    Lfo4Rise => float("lfo4_rise", "LFO 4 Rise", "L4 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 4 fade-in rise time."),
    Lfo4Smooth => float("lfo4_smooth", "LFO 4 Smooth", "L4 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 4 output smoothing."),

    // FX Rack (M5d) — 12 preallocated modules in 10 reorderable slots (all off by default).
    // 1. Distortion
    FxDistOn => boolean("fx_dist_on", "FX Distortion On", "Dst On", false, "Enable FX Distortion."),
    FxDistMode => choice("fx_dist_mode", "FX Distortion Mode", "Dst Mod", FX_DIST_OPTIONS, 0, "Distortion waveshaper algorithm (ADAA)."),
    FxDistDrive => float("fx_dist_drive", "FX Distortion Drive", "Dst Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "Distortion input drive in dB."),
    FxDistTone => float("fx_dist_tone", "FX Distortion Tone", "Dst Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "Distortion post-shaper lowpass cutoff."),
    FxDistMix => float("fx_dist_mix", "FX Distortion Mix", "Dst Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Distortion dry/wet mix."),

    // 2. Multiband Compressor (3-band upward + downward)
    FxMbOn => boolean("fx_mb_on", "FX Multiband On", "MB On", false, "Enable 3-band OTT multiband compressor (voiced after the classic OTT preset)."),
    FxMbAmt => float("fx_mb_amt", "FX Multiband Amount", "MB Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Upward/downward multiband compression depth."),
    FxMbTime => float("fx_mb_time", "FX Multiband Time", "MB Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "Attack/release time multiplier."),
    FxMbLow => float("fx_mb_low", "FX Multiband Low", "MB Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "Low band post-gain in dB."),
    FxMbMid => float("fx_mb_mid", "FX Multiband Mid", "MB Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "Mid band post-gain in dB."),
    FxMbHigh => float("fx_mb_high", "FX Multiband High", "MB Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "High band post-gain in dB."),
    FxMbMix => float("fx_mb_mix", "FX Multiband Mix", "MB Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Multiband compressor dry/wet mix."),
    FxMbUp => float("fx_mb_up", "FX Multiband Upward", "MB Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Upward compression amount (lifts quiet parts), scaled by Amount."),
    FxMbDown => float("fx_mb_down", "FX Multiband Downward", "MB Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Downward compression amount (pushes loud parts down), scaled by Amount."),
    FxMbIn => float("fx_mb_in", "FX Multiband In Gain", "MB In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Input gain in dB before the bands are compressed (drives them harder)."),
    FxMbOut => float("fx_mb_out", "FX Multiband Out Gain", "MB Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Output gain in dB after the bands are summed."),

    // 3. 4-Band Parametric EQ
    FxEqOn => boolean("fx_eq_on", "FX EQ On", "EQ On", false, "Enable 4-band parametric EQ."),
    FxEqLoFreq => float("fx_eq_lo_freq", "FX EQ Low Freq", "EQ LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "EQ low band frequency."),
    FxEqLoGain => float("fx_eq_lo_gain", "FX EQ Low Gain", "EQ LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "EQ low band gain in dB (ignored in high-pass mode)."),
    FxEqM1Freq => float("fx_eq_m1_freq", "FX EQ Mid 1 Freq", "EQ M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "EQ mid 1 peak frequency."),
    FxEqM1Gain => float("fx_eq_m1_gain", "FX EQ Mid 1 Gain", "EQ M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "EQ mid 1 peak gain in dB."),
    FxEqM2Freq => float("fx_eq_m2_freq", "FX EQ Mid 2 Freq", "EQ M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "EQ mid 2 peak frequency."),
    FxEqM2Gain => float("fx_eq_m2_gain", "FX EQ Mid 2 Gain", "EQ M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "EQ mid 2 peak gain in dB."),
    FxEqHiFreq => float("fx_eq_hi_freq", "FX EQ High Freq", "EQ HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "EQ high band frequency."),
    FxEqHiGain => float("fx_eq_hi_gain", "FX EQ High Gain", "EQ HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "EQ high band gain in dB (ignored in low-pass mode)."),
    FxEqMix => float("fx_eq_mix", "FX EQ Mix", "EQ Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "EQ dry/wet mix."),

    // 4. Chorus
    FxChrOn => boolean("fx_chr_on", "FX Chorus On", "Chr On", false, "Enable stereo Chorus."),
    FxChrRate => float("fx_chr_rate", "FX Chorus Rate", "Chr Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "Chorus LFO rate in Hz."),
    FxChrDepth => float("fx_chr_depth", "FX Chorus Depth", "Chr Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "Chorus modulation depth."),
    FxChrDelay => float("fx_chr_delay", "FX Chorus Delay", "Chr Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "Chorus base delay time."),
    FxChrFb => float("fx_chr_fb", "FX Chorus Feedback", "Chr Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "Chorus feedback amount."),
    FxChrMix => float("fx_chr_mix", "FX Chorus Mix", "Chr Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Chorus dry/wet mix."),

    // 5. Flanger
    FxFlgOn => boolean("fx_flg_on", "FX Flanger On", "Flg On", false, "Enable stereo Flanger."),
    FxFlgRate => float("fx_flg_rate", "FX Flanger Rate", "Flg Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "Flanger LFO rate in Hz."),
    FxFlgDepth => float("fx_flg_depth", "FX Flanger Depth", "Flg Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "Flanger modulation depth."),
    FxFlgFb => float("fx_flg_fb", "FX Flanger Feedback", "Flg Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "Flanger feedback amount."),
    FxFlgMix => float("fx_flg_mix", "FX Flanger Mix", "Flg Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Flanger dry/wet mix."),

    // 6. Phaser
    FxPhsOn => boolean("fx_phs_on", "FX Phaser On", "Phs On", false, "Enable 8-stage stereo Phaser."),
    FxPhsRate => float("fx_phs_rate", "FX Phaser Rate", "Phs Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "Phaser LFO rate in Hz."),
    FxPhsDepth => float("fx_phs_depth", "FX Phaser Depth", "Phs Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "Phaser sweep depth."),
    FxPhsFreq => float("fx_phs_freq", "FX Phaser Freq", "Phs Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "Phaser center notch frequency."),
    FxPhsFb => float("fx_phs_fb", "FX Phaser Feedback", "Phs Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "Phaser feedback amount."),
    FxPhsMix => float("fx_phs_mix", "FX Phaser Mix", "Phs Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Phaser dry/wet mix."),

    // 7. Delay (Stereo / Ping-Pong / Tape, tempo-synced)
    FxDlyOn => boolean("fx_dly_on", "FX Delay On", "Dly On", false, "Enable stereo/ping-pong/tape Delay."),
    FxDlyMode => choice("fx_dly_mode", "FX Delay Mode", "Dly Mod", FX_DELAY_OPTIONS, 0, "Delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    FxDlySync => boolean("fx_dly_sync", "FX Delay Sync", "Dly Snc", true, "Sync delay time to host tempo."),
    FxDlyTime => float("fx_dly_time", "FX Delay Time", "Dly Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "Free delay time in seconds."),
    FxDlyDiv => choice("fx_dly_div", "FX Delay Div", "Dly Div", LFO_DIV_OPTIONS, 6, "Tempo-synced delay musical division."),
    FxDlyFb => float("fx_dly_fb", "FX Delay Feedback", "Dly Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "Delay feedback amount."),
    FxDlyDamp => float("fx_dly_damp", "FX Delay Damp", "Dly Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "Delay feedback lowpass cutoff."),
    FxDlyMix => float("fx_dly_mix", "FX Delay Mix", "Dly Mix", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "Delay dry/wet mix."),

    // 8. Reverb (Algorithmic FDN)
    FxRevOn => boolean("fx_rev_on", "FX Reverb On", "Rev On", false, "Enable algorithmic stereo Reverb."),
    FxRevSize => float("fx_rev_size", "FX Reverb Size", "Rev Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "Reverb room size."),
    FxRevDecay => float("fx_rev_decay", "FX Reverb Decay", "Rev Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "Reverb RT60 decay time in seconds."),
    FxRevDamp => float("fx_rev_damp", "FX Reverb Damp", "Rev Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "Reverb high-frequency damping cutoff."),
    FxRevPre => float("fx_rev_pre", "FX Reverb Pre-Delay", "Rev Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "Reverb pre-delay in seconds."),
    FxRevMix => float("fx_rev_mix", "FX Reverb Mix", "Rev Mix", Unit::Percent, (0.0, 1.0, 0.3, 1.0), SMOOTH, "Reverb dry/wet mix."),

    // 9. Convolve (Partitioned FFT Convolution)
    FxConvOn => boolean("fx_conv_on", "FX Convolve On", "Cnv On", false, "Enable partitioned FFT convolution reverb."),
    FxConvIr => choice("fx_conv_ir", "FX Convolve IR", "Cnv IR", FX_CONVOLVE_OPTIONS, 0, "Built-in convolution impulse response."),
    FxConvTone => float("fx_conv_tone", "FX Convolve Tone", "Cnv Ton", Unit::FreqHz, (1_000.0, 18_000.0, 14_000.0, 0.3), SMOOTH, "Post-convolution lowpass cutoff."),
    FxConvMix => float("fx_conv_mix", "FX Convolve Mix", "Cnv Mix", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "Convolution dry/wet mix."),

    // 10. Frequency Shifter (Hilbert)
    FxFshOn => boolean("fx_fsh_on", "FX Freq Shift On", "FSh On", false, "Enable Hilbert frequency shifter."),
    FxFshHz => float("fx_fsh_hz", "FX Freq Shift Hz", "FSh Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "Coarse frequency shift in Hz (positive moves the spectrum down; Balance 100 % mirrors it)."),
    FxFshFine => float("fx_fsh_fine", "FX Freq Shift Fine", "FSh Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "Fine frequency shift in Hz."),
    FxFshFb => float("fx_fsh_fb", "FX Freq Shift Feedback", "FSh Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "Frequency shifter feedback."),
    FxFshMix => float("fx_fsh_mix", "FX Freq Shift Mix", "FSh Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Frequency shifter dry/wet mix."),

    // 11. Utility
    FxUtilOn => boolean("fx_util_on", "FX Utility On", "Utl On", false, "Enable stereo Utility."),
    FxUtilGain => float("fx_util_gain", "FX Utility Gain", "Utl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Utility gain in dB."),
    FxUtilWidth => float("fx_util_width", "FX Utility Width", "Utl Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "Utility stereo width (0% mono, 100% normal, 200% wide)."),
    FxUtilMono => float("fx_util_mono", "FX Utility Mono Bass", "Utl Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "High-pass Side channel below this frequency (0 = off)."),
    FxUtilMix => float("fx_util_mix", "FX Utility Mix", "Utl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Utility dry/wet mix."),

    // 12. Parallel Splitter
    FxSplitOn => boolean("fx_split_on", "FX Splitter On", "Spl On", false, "Enable parallel two-lane FX Splitter."),
    FxSplitMode => choice("fx_split_mode", "FX Splitter Mode", "Spl Mod", FX_SPLIT_OPTIONS, 0, "Parallel split topology (Low/High, L/R, M/S, Low/Mid/High)."),
    FxSplitFreq => float("fx_split_freq", "FX Splitter Freq", "Spl Frq", Unit::FreqHz, (60.0, 8_000.0, 500.0, 0.3), SMOOTH, "Crossover frequency in Low/High split mode (first crossover in Low/Mid/High)."),
    FxSplitA => float("fx_split_a", "FX Splitter Lane A", "Spl A", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "Lane A gain in dB."),
    FxSplitB => float("fx_split_b", "FX Splitter Lane B", "Spl B", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "Lane B gain in dB."),
    FxSplitMix => float("fx_split_mix", "FX Splitter Mix", "Spl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Splitter dry/wet mix."),

    // 13. Hyper / Dimension (Q2)
    FxHypOn => boolean("fx_hyp_on", "FX Hyper/Dim On", "Hyp On", false, "Enable Hyper unison + Dimension stereo expander."),
    FxHypRate => float("fx_hyp_rate", "FX Hyper Rate", "Hyp Rt", Unit::FreqHz, (0.05, 10.0, 1.2, 0.3), SMOOTH, "Hyper unison LFO rate in Hz."),
    FxHypDetune => float("fx_hyp_detune", "FX Hyper Detune", "Hyp Det", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "Hyper unison detune depth."),
    FxHypVoices => int("fx_hyp_voices", "FX Hyper Voices", "Hyp Vc", Unit::None, (1, 7, 4), "Number of Hyper unison voices (1..7)."),
    FxHypMix => float("fx_hyp_mix", "FX Hyper Mix", "Hyp Mix", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "Hyper unison dry/wet mix."),
    FxDimSize => float("fx_dim_size", "FX Dimension Size", "Dim Sz", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "Dimension 4-tap expander room size."),
    FxDimMix => float("fx_dim_mix", "FX Dimension Mix", "Dim Mix", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "Dimension mono-compatible stereo width mix."),
    FxCompOn => boolean("fx_comp_on", "FX Compressor On", "Cmp On", false, "Enable the single-band compressor / true-peak limiter."),
    FxCompMode => choice("fx_comp_mode", "FX Compressor Mode", "Cmp Mod", FX_COMP_MODE_OPTIONS, 0, "Compress (ratio, attack) or Limit (brickwall true-peak limiter at the threshold, 1.5 ms lookahead latency)."),
    FxCompThresh => float("fx_comp_thresh", "FX Compressor Threshold", "Cmp Thr", Unit::Db, (-60.0, 0.0, -18.0, 1.0), SMOOTH, "Threshold in dBFS; the output ceiling in Limit mode."),
    FxCompRatio => float("fx_comp_ratio", "FX Compressor Ratio", "Cmp Rat", Unit::None, (1.0, 20.0, 4.0, 0.4), SMOOTH, "Compression ratio (Compress mode)."),
    FxCompAttack => float("fx_comp_attack", "FX Compressor Attack", "Cmp Att", Unit::Seconds, (0.0001, 0.1, 0.005, 0.35), SMOOTH, "Attack time (Compress mode; the limiter's lookahead is fixed)."),
    FxCompRelease => float("fx_comp_release", "FX Compressor Release", "Cmp Rel", Unit::Seconds, (0.01, 1.0, 0.15, 0.35), SMOOTH, "Release time."),
    FxCompGain => float("fx_comp_gain", "FX Compressor Gain", "Cmp Gn", Unit::Db, (0.0, 36.0, 0.0, 1.0), SMOOTH, "Make-up gain in dB (after the compressor; drives into the limiter)."),
    FxCompMix => float("fx_comp_mix", "FX Compressor Mix", "Cmp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Dry/wet mix."),
    FxFltOn => boolean("fx_flt_on", "FX Filter On", "FFl On", false, "Enable the filter module (every voice-filter type on the summed signal)."),
    FxFltType => choice("fx_flt_type", "FX Filter Type", "FFl Typ", FILTER_TYPE_OPTIONS, 1, "Filter module algorithm (same list as the voice filters)."),
    FxFltCutoff => float("fx_flt_cutoff", "FX Filter Cutoff", "FFl Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Filter module cutoff frequency (before keytrack)."),
    FxFltRes => float("fx_flt_res", "FX Filter Resonance", "FFl Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "Filter module resonance."),
    FxFltDrive => float("fx_flt_drive", "FX Filter Drive", "FFl Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "Filter module pre-filter drive (0..24 dB)."),
    FxFltKeytrk => float("fx_flt_keytrk", "FX Filter Keytrack", "FFl Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    FxFltMix => float("fx_flt_mix", "FX Filter Mix", "FFl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Filter module dry/wet mix."),
    // Distortion extras (#64), appended so the rack range stays contiguous.
    FxDistShape => choice("fx_dist_shape", "FX Distortion Shape", "Dst Shp", FX_DIST_SHAPE_OPTIONS, 0, "Extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    FxDistBias => float("fx_dist_bias", "FX Distortion Bias", "Dst Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "DC bias before the shaper (asymmetry; the offset is removed after)."),
    FxDistFlt => choice("fx_dist_flt", "FX Distortion Filter", "Dst Flt", FX_DIST_FILTER_OPTIONS, 0, "Distortion filter position: off, before the drive or after the shaper."),
    FxDistFltMorph => float("fx_dist_flt_morph", "FX Distortion Filter Morph", "Dst FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Distortion filter response: low-pass → band-pass → high-pass."),
    FxDistFltFreq => float("fx_dist_flt_freq", "FX Distortion Filter Freq", "Dst FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Distortion filter cutoff (before keytrack)."),
    FxDistFltRes => float("fx_dist_flt_res", "FX Distortion Filter Resonance", "Dst FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "Distortion filter resonance (Q 0.5 … 10)."),
    FxDistFltKeytrk => float("fx_dist_flt_keytrk", "FX Distortion Filter Keytrack", "Dst FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    FxFltGain => float("fx_flt_gain", "FX Filter Gain", "FFl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    FxFltPair => choice("fx_flt_pair", "FX Filter Dual Pair", "FFl Pr", DUAL_PAIR_OPTIONS, 0, "Filter module Dual type: responses of the two serial SVF stages."),
    FxFltOffset => float("fx_flt_offset", "FX Filter Dual Offset", "FFl Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "Filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    FxDistLevel => float("fx_dist_level", "FX Distortion Level", "Dst Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Distortion output level after its mix (dB)."),
    FxMbLevel => float("fx_mb_level", "FX Multiband Level", "MB Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Multiband output level after its mix (dB)."),
    FxEqLevel => float("fx_eq_level", "FX EQ Level", "EQ Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "EQ output level after its mix (dB)."),
    FxChrLevel => float("fx_chr_level", "FX Chorus Level", "Chr Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Chorus output level after its mix (dB)."),
    FxFlgLevel => float("fx_flg_level", "FX Flanger Level", "Flg Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Flanger output level after its mix (dB)."),
    FxPhsLevel => float("fx_phs_level", "FX Phaser Level", "Phs Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Phaser output level after its mix (dB)."),
    FxDlyLevel => float("fx_dly_level", "FX Delay Level", "Dly Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Delay output level after its mix (dB)."),
    FxRevLevel => float("fx_rev_level", "FX Reverb Level", "Rev Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Reverb output level after its mix (dB)."),
    FxConvLevel => float("fx_conv_level", "FX Convolve Level", "Cnv Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Convolve output level after its mix (dB)."),
    FxFshLevel => float("fx_fsh_level", "FX Freq Shift Level", "FSh Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Freq Shift output level after its mix (dB)."),
    FxUtilLevel => float("fx_util_level", "FX Utility Level", "Utl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Utility output level after its mix (dB)."),
    FxSplitLevel => float("fx_split_level", "FX Splitter Level", "Spl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Splitter output level after its mix (dB)."),
    FxHypLevel => float("fx_hyp_level", "FX Hyper/Dim Level", "Hyp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Hyper/Dim output level after its mix (dB)."),
    FxCompLevel => float("fx_comp_level", "FX Compressor Level", "Cmp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Compressor output level after its mix (dB)."),
    FxFltLevel => float("fx_flt_level", "FX Filter Level", "FFl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Filter output level after its mix (dB)."),
    FxChrSync => boolean("fx_chr_sync", "FX Chorus Sync", "Chr Snc", false, "Sync the Chorus LFO rate to host tempo."),
    FxChrDiv => choice("fx_chr_div", "FX Chorus Div", "Chr Div", LFO_DIV_OPTIONS, 8, "Tempo-synced Chorus LFO division (one cycle per division)."),
    FxFlgSync => boolean("fx_flg_sync", "FX Flanger Sync", "Flg Snc", false, "Sync the Flanger LFO rate to host tempo."),
    FxFlgDiv => choice("fx_flg_div", "FX Flanger Div", "Flg Div", LFO_DIV_OPTIONS, 8, "Tempo-synced Flanger LFO division (one cycle per division)."),
    FxPhsSync => boolean("fx_phs_sync", "FX Phaser Sync", "Phs Snc", false, "Sync the Phaser LFO rate to host tempo."),
    FxPhsDiv => choice("fx_phs_div", "FX Phaser Div", "Phs Div", LFO_DIV_OPTIONS, 8, "Tempo-synced Phaser LFO division (one cycle per division)."),
    FxSplitFreq2 => float("fx_split_freq2", "FX Splitter Freq 2", "Spl F2", Unit::FreqHz, (120.0, 16_000.0, 2_500.0, 0.3), SMOOTH, "Second crossover frequency (Mid/High) in Low/Mid/High split mode."),
    FxSplitC => float("fx_split_c", "FX Splitter Lane C", "Spl C", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "Lane C gain in dB (Low/Mid/High split mode)."),
    FxSplitBypA => boolean("fx_split_byp_a", "FX Splitter Bypass A", "Spl ByA", false, "Bypass Splitter lane A: its band skips the modules assigned to it."),
    FxSplitBypB => boolean("fx_split_byp_b", "FX Splitter Bypass B", "Spl ByB", false, "Bypass Splitter lane B: its band skips the modules assigned to it."),
    FxSplitBypC => boolean("fx_split_byp_c", "FX Splitter Bypass C", "Spl ByC", false, "Bypass Splitter lane C: its band skips the modules assigned to it."),
    FxDistLane => choice("fx_dist_lane", "FX Distortion Lane", "Dst Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxMbLane => choice("fx_mb_lane", "FX Multiband Lane", "MB Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxEqLane => choice("fx_eq_lane", "FX EQ Lane", "EQ Ln", FX_LANE_OPTIONS, 0, "Splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxChrLane => choice("fx_chr_lane", "FX Chorus Lane", "Chr Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFlgLane => choice("fx_flg_lane", "FX Flanger Lane", "Flg Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxPhsLane => choice("fx_phs_lane", "FX Phaser Lane", "Phs Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxDlyLane => choice("fx_dly_lane", "FX Delay Lane", "Dly Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxRevLane => choice("fx_rev_lane", "FX Reverb Lane", "Rev Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxConvLane => choice("fx_conv_lane", "FX Convolve Lane", "Cnv Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Convolve runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFshLane => choice("fx_fsh_lane", "FX Freq Shifter Lane", "Fsh Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxUtilLane => choice("fx_util_lane", "FX Utility Lane", "Utl Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxHypLane => choice("fx_hyp_lane", "FX Hyper/Dim Lane", "Hyp Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Hyper/Dim runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFltLane => choice("fx_flt_lane", "FX Filter Lane", "FFl Ln", FX_LANE_OPTIONS, 0, "Splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFlgStereo => float("fx_flg_stereo", "FX Flanger Stereo", "Flg St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    FxPhsStereo => float("fx_phs_stereo", "FX Phaser Stereo", "Phs St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    FxPhsPoles => choice("fx_phs_poles", "FX Phaser Poles", "Phs Pl", PHASER_POLES_OPTIONS, 3, "Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    FxPhsDepth2 => float("fx_phs_depth2", "FX Phaser Depth 2", "Phs D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    FxChrDelay2 => float("fx_chr_delay2", "FX Chorus Delay 2", "Chr D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    FxChrLpf => float("fx_chr_lpf", "FX Chorus LPF", "Chr LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    FxChrHpf => float("fx_chr_hpf", "FX Chorus HPF", "Chr HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    FxRevType => choice("fx_rev_type", "FX Reverb Type", "Rev Typ", REVERB_TYPE_OPTIONS, 0, "Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    FxRevSpin => float("fx_rev_spin", "FX Reverb Spin", "Rev Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Reverb tail modulation (50 % = the model's own, 0 = none)."),
    FxRevDiff => float("fx_rev_diff", "FX Reverb Diffusion", "Rev Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Reverb input diffusion (50 % = the model's own)."),
    FxRevLoCut => float("fx_rev_locut", "FX Reverb Low Cut", "Rev LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    FxRevHiCut => float("fx_rev_hicut", "FX Reverb High Cut", "Rev HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    FxRevWidth => float("fx_rev_width", "FX Reverb Width", "Rev Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    FxUtilInvL => boolean("fx_util_inv_l", "FX Utility Invert L", "Utl InL", false, "Utility: invert the polarity of the left channel."),
    FxUtilInvR => boolean("fx_util_inv_r", "FX Utility Invert R", "Utl InR", false, "Utility: invert the polarity of the right channel."),
    FxUtilHpf => float("fx_util_hpf", "FX Utility HPF", "Utl HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Utility high-pass (12 dB/oct). Off at 20 Hz."),
    FxUtilLpf => float("fx_util_lpf", "FX Utility LPF", "Utl LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Utility low-pass (12 dB/oct). Off at 20 kHz."),
    FxUtilPan => float("fx_util_pan", "FX Utility Pan", "Utl Pan", Unit::Pan, PAN, SMOOTH, "Utility balance: turns the opposite channel down."),
    FxEqLoType => choice("fx_eq_lo_type", "FX EQ Low Type", "EQ LoT", EQ_LO_TYPE_OPTIONS, 0, "EQ low band type: shelf, peak or high-pass (gain ignored)."),
    FxEqLoQ => float("fx_eq_lo_q", "FX EQ Low Q", "EQ LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    FxEqM1Q => float("fx_eq_m1_q", "FX EQ Mid 1 Q", "EQ M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "EQ mid 1 peak Q."),
    FxEqM2Q => float("fx_eq_m2_q", "FX EQ Mid 2 Q", "EQ M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "EQ mid 2 peak Q."),
    FxEqHiType => choice("fx_eq_hi_type", "FX EQ High Type", "EQ HiT", EQ_HI_TYPE_OPTIONS, 0, "EQ high band type: shelf, peak or low-pass (gain ignored)."),
    FxEqHiQ => float("fx_eq_hi_q", "FX EQ High Q", "EQ HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    FxDlyLink => boolean("fx_dly_link", "FX Delay Link", "Dly Lnk", true, "Delay: the right time follows the left (Offset R is ignored)."),
    FxDlyOffL => float("fx_dly_off_l", "FX Delay Offset L", "Dly OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "Delay left time scale (x0.5..x2 of the time or division)."),
    FxDlyOffR => float("fx_dly_off_r", "FX Delay Offset R", "Dly OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "Delay right time scale (x0.5..x2) while Link is off."),
    FxDlyBp => boolean("fx_dly_bp", "FX Delay Band-pass", "Dly BP", false, "Delay: band-pass the repeats inside the loop."),
    FxDlyBpFreq => float("fx_dly_bp_freq", "FX Delay BP Freq", "Dly BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "Delay band-pass centre frequency."),
    FxDlyBpQ => float("fx_dly_bp_q", "FX Delay BP Q", "Dly BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "Delay band-pass Q (low = wide)."),
    FxFshDir => choice("fx_fsh_dir", "FX Freq Shift Direction", "FSh Dir", FSH_DIR_OPTIONS, 0, "Frequency shifter stereo: both channels the same way, or the right one opposite."),
    FxFshBal => float("fx_fsh_bal", "FX Freq Shift Balance", "FSh Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    FxFshDelay => float("fx_fsh_delay", "FX Freq Shift Delay", "FSh Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    FxFshSync => boolean("fx_fsh_sync", "FX Freq Shift Delay Sync", "FSh Snc", false, "Sync the frequency shifter delay to host tempo."),
    FxFshDiv => choice("fx_fsh_div", "FX Freq Shift Delay Div", "FSh Div", LFO_DIV_OPTIONS, 8, "Tempo-synced frequency shifter delay (up to 1 s)."),
    FxFshBlur => float("fx_fsh_blur", "FX Freq Shift Blur", "FSh Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Frequency shifter wow on the feedback delay (up to 8 ms)."),
    FxFshRetrig => boolean("fx_fsh_retrig", "FX Freq Shift Retrig", "FSh Rtg", false, "Restart the frequency shifter oscillator on each note."),
    FxConvPre => float("fx_conv_pre", "FX Convolve Pre-Delay", "Cnv Pre", Unit::Seconds, (0.0, 0.25, 0.0, 0.5), SMOOTH, "Convolve pre-delay before the impulse response."),
    FxConvAttack => float("fx_conv_attack", "FX Convolve Attack", "Cnv Atk", Unit::Seconds, (0.0, 1.0, 0.0, 0.5), SMOOTH, "Convolve fade-in of the impulse response."),
    FxConvDecay => float("fx_conv_decay", "FX Convolve Decay", "Cnv Dcy", Unit::Percent, (0.05, 1.0, 1.0, 1.0), SMOOTH, "Convolve fade-out of the impulse response (100 % = no fade)."),
    FxConvDamp => float("fx_conv_damp", "FX Convolve Damp", "Cnv Dmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Convolve: how much faster the highs die away along the impulse response."),
    FxConvGain => float("fx_conv_gain", "FX Convolve IR Gain", "Cnv Gn", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "Convolve impulse response gain in dB."),

    // Arpeggiator & 32-step Sequencer (M5e).
    ArpOn => boolean("arp_on", "Arp On", "Arp On", false, "Enable arpeggiator / step sequencer before voice allocation."),
    ArpMode => choice("arp_mode", "Arp Mode", "Arp Mod", ARP_MODE_OPTIONS, 0, "Arpeggiator note order mode."),
    ArpRate => choice("arp_rate", "Arp Rate", "Arp Rt", LFO_DIV_OPTIONS, 2, "Arpeggiator tempo-synced step rate."),
    ArpOctaves => int("arp_octaves", "Arp Octaves", "Arp Oct", Unit::None, (1, 4, 1), "Arpeggiator octave span (1..4)."),
    ArpGate => float("arp_gate", "Arp Gate", "Arp Gt", Unit::Percent, (0.05, 1.0, 0.65, 1.0), 0.0, "Arpeggiator base note gate length."),
    ArpSwing => float("arp_swing", "Arp Swing", "Arp Swg", Unit::Percent, (0.0, 0.75, 0.0, 1.0), 0.0, "Arpeggiator swing amount on odd steps."),
    ArpLatch => boolean("arp_latch", "Arp Latch", "Arp Ltc", false, "Keep playing last chord after keys are released."),
    ArpRetrig => boolean("arp_retrig", "Arp Retrigger", "Arp Rtr", true, "Reset step index on new chord."),
    SeqOn => boolean("seq_on", "Sequencer On", "Seq On", false, "Enable per-step sequencer modulation (on/vel/transpose/gate/tie/prob)."),
    SeqLen => int("seq_len", "Sequencer Length", "Seq Len", Unit::None, (1, 32, 16), "Active step sequencer pattern length (1..32)."),

    // LFO 5–8 (Q4).
    Lfo5Shape => choice("lfo5_shape", "LFO 5 Shape", "L5 Shp", LFO_SHAPE_OPTIONS, 0, "LFO 5 waveform shape."),
    Lfo5Mode => choice("lfo5_mode", "LFO 5 Mode", "L5 Mode", LFO_MODE_OPTIONS, 1, "LFO 5 trigger mode (Free, Retrig, Env)."),
    Lfo5Sync => boolean("lfo5_sync", "LFO 5 Sync", "L5 Sync", false, "Sync LFO 5 rate to host tempo/beats."),
    Lfo5Rate => float("lfo5_rate", "LFO 5 Rate", "L5 Rate", Unit::FreqHz, (0.02, 40.0, 1.0, 0.25), SMOOTH, "LFO 5 free rate in Hz."),
    Lfo5Div => choice("lfo5_div", "LFO 5 Sync Div", "L5 Div", LFO_DIV_OPTIONS, 8, "LFO 5 tempo-synced musical division."),
    Lfo5Phase => float("lfo5_phase", "LFO 5 Phase", "L5 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 5 phase offset."),
    Lfo5Delay => float("lfo5_delay", "LFO 5 Delay", "L5 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 5 delay before fade-in."),
    Lfo5Rise => float("lfo5_rise", "LFO 5 Rise", "L5 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 5 fade-in rise time."),
    Lfo5Smooth => float("lfo5_smooth", "LFO 5 Smooth", "L5 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 5 output smoothing."),

    Lfo6Shape => choice("lfo6_shape", "LFO 6 Shape", "L6 Shp", LFO_SHAPE_OPTIONS, 1, "LFO 6 waveform shape."),
    Lfo6Mode => choice("lfo6_mode", "LFO 6 Mode", "L6 Mode", LFO_MODE_OPTIONS, 1, "LFO 6 trigger mode (Free, Retrig, Env)."),
    Lfo6Sync => boolean("lfo6_sync", "LFO 6 Sync", "L6 Sync", true, "Sync LFO 6 rate to host tempo/beats."),
    Lfo6Rate => float("lfo6_rate", "LFO 6 Rate", "L6 Rate", Unit::FreqHz, (0.02, 40.0, 0.5, 0.25), SMOOTH, "LFO 6 free rate in Hz."),
    Lfo6Div => choice("lfo6_div", "LFO 6 Sync Div", "L6 Div", LFO_DIV_OPTIONS, 8, "LFO 6 tempo-synced musical division."),
    Lfo6Phase => float("lfo6_phase", "LFO 6 Phase", "L6 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 6 phase offset."),
    Lfo6Delay => float("lfo6_delay", "LFO 6 Delay", "L6 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 6 delay before fade-in."),
    Lfo6Rise => float("lfo6_rise", "LFO 6 Rise", "L6 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 6 fade-in rise time."),
    Lfo6Smooth => float("lfo6_smooth", "LFO 6 Smooth", "L6 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 6 output smoothing."),

    Lfo7Shape => choice("lfo7_shape", "LFO 7 Shape", "L7 Shp", LFO_SHAPE_OPTIONS, 2, "LFO 7 waveform shape."),
    Lfo7Mode => choice("lfo7_mode", "LFO 7 Mode", "L7 Mode", LFO_MODE_OPTIONS, 0, "LFO 7 trigger mode (Free, Retrig, Env)."),
    Lfo7Sync => boolean("lfo7_sync", "LFO 7 Sync", "L7 Sync", false, "Sync LFO 7 rate to host tempo/beats."),
    Lfo7Rate => float("lfo7_rate", "LFO 7 Rate", "L7 Rate", Unit::FreqHz, (0.02, 40.0, 0.25, 0.25), SMOOTH, "LFO 7 free rate in Hz."),
    Lfo7Div => choice("lfo7_div", "LFO 7 Sync Div", "L7 Div", LFO_DIV_OPTIONS, 11, "LFO 7 tempo-synced musical division."),
    Lfo7Phase => float("lfo7_phase", "LFO 7 Phase", "L7 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 7 phase offset."),
    Lfo7Delay => float("lfo7_delay", "LFO 7 Delay", "L7 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 7 delay before fade-in."),
    Lfo7Rise => float("lfo7_rise", "LFO 7 Rise", "L7 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 7 fade-in rise time."),
    Lfo7Smooth => float("lfo7_smooth", "LFO 7 Smooth", "L7 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 7 output smoothing."),

    Lfo8Shape => choice("lfo8_shape", "LFO 8 Shape", "L8 Shp", LFO_SHAPE_OPTIONS, 7, "LFO 8 waveform shape."),
    Lfo8Mode => choice("lfo8_mode", "LFO 8 Mode", "L8 Mode", LFO_MODE_OPTIONS, 2, "LFO 8 trigger mode (Free, Retrig, Env)."),
    Lfo8Sync => boolean("lfo8_sync", "LFO 8 Sync", "L8 Sync", true, "Sync LFO 8 rate to host tempo/beats."),
    Lfo8Rate => float("lfo8_rate", "LFO 8 Rate", "L8 Rate", Unit::FreqHz, (0.02, 40.0, 2.0, 0.25), SMOOTH, "LFO 8 free rate in Hz."),
    Lfo8Div => choice("lfo8_div", "LFO 8 Sync Div", "L8 Div", LFO_DIV_OPTIONS, 8, "LFO 8 tempo-synced musical division."),
    Lfo8Phase => float("lfo8_phase", "LFO 8 Phase", "L8 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 8 phase offset."),
    Lfo8Delay => float("lfo8_delay", "LFO 8 Delay", "L8 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 8 delay before fade-in."),
    Lfo8Rise => float("lfo8_rise", "LFO 8 Rise", "L8 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 8 fade-in rise time."),
    Lfo8Smooth => float("lfo8_smooth", "LFO 8 Smooth", "L8 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 8 output smoothing."),

    // Per-osc keytrack, start phase and key range (appended: order is internal, IDs are stable).
    Osc1Keytrack => boolean("osc1_keytrack", "Osc 1 Keytrack", "O1 Key", true,
        "Osc 1 follows the played key (off = fixed at C4 plus octave/semi/fine; bend still applies, glide does not)."),
    Osc1Phase => float("osc1_phase", "Osc 1 Phase", "O1 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 wavetable start phase at note-on (unison lanes keep their random spread around it)."),
    Osc1KeyLo => int("osc1_key_lo", "Osc 1 Key Low", "O1 KLo", Unit::None, (0, 127, 0),
        "Lowest MIDI note Osc 1 sounds on (notes below are muted for this osc; it still modulates)."),
    Osc1KeyHi => int("osc1_key_hi", "Osc 1 Key High", "O1 KHi", Unit::None, (0, 127, 127),
        "Highest MIDI note Osc 1 sounds on (notes above are muted for this osc; it still modulates)."),
    Osc2Keytrack => boolean("osc2_keytrack", "Osc 2 Keytrack", "O2 Key", true,
        "Osc 2 follows the played key (off = fixed at C4 plus octave/semi/fine; bend still applies, glide does not)."),
    Osc2Phase => float("osc2_phase", "Osc 2 Phase", "O2 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 wavetable start phase at note-on (unison lanes keep their random spread around it)."),
    Osc2KeyLo => int("osc2_key_lo", "Osc 2 Key Low", "O2 KLo", Unit::None, (0, 127, 0),
        "Lowest MIDI note Osc 2 sounds on (notes below are muted for this osc; it still modulates)."),
    Osc2KeyHi => int("osc2_key_hi", "Osc 2 Key High", "O2 KHi", Unit::None, (0, 127, 127),
        "Highest MIDI note Osc 2 sounds on (notes above are muted for this osc; it still modulates)."),
    Osc3Keytrack => boolean("osc3_keytrack", "Osc 3 Keytrack", "O3 Key", true,
        "Osc 3 follows the played key (off = fixed at C4 plus octave/semi/fine; bend still applies, glide does not)."),
    Osc3Phase => float("osc3_phase", "Osc 3 Phase", "O3 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 wavetable start phase at note-on (unison lanes keep their random spread around it)."),
    Osc3KeyLo => int("osc3_key_lo", "Osc 3 Key Low", "O3 KLo", Unit::None, (0, 127, 0),
        "Lowest MIDI note Osc 3 sounds on (notes below are muted for this osc; it still modulates)."),
    Osc3KeyHi => int("osc3_key_hi", "Osc 3 Key High", "O3 KHi", Unit::None, (0, 127, 127),
        "Highest MIDI note Osc 3 sounds on (notes above are muted for this osc; it still modulates)."),

    // Filter split + stereo spread (appended).
    FltSplit => boolean("flt_split", "Filter Split", "Flt Spl", false,
        "Split: the filtered sum's left channel runs through Filter 1, its right channel through Filter 2 (overrides Serial/Parallel)."),
    Flt1Spread => float("flt1_spread", "Filter 1 Spread", "F1 Sprd", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 1 stereo spread: left cutoff down, right cutoff up by half an octave each at +1 (negative swaps)."),
    Flt2Spread => float("flt2_spread", "Filter 2 Spread", "F2 Sprd", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 2 stereo spread: left cutoff down, right cutoff up by half an octave each at +1 (negative swaps)."),

    // Modulation envelopes 4–6 and selectable MIDI CC sources (appended).
    Env4Attack => float("env4_attack", "Env 4 Attack", "E4 Atk", Unit::Seconds, (0.001, 10.0, 0.005, 0.25), 0.0, "Modulation envelope 4 attack time."),
    Env4Decay => float("env4_decay", "Env 4 Decay", "E4 Dec", Unit::Seconds, (0.001, 10.0, 0.25, 0.25), 0.0, "Modulation envelope 4 decay time."),
    Env4Sustain => float("env4_sustain", "Env 4 Sustain", "E4 Sus", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Modulation envelope 4 sustain level."),
    Env4Release => float("env4_release", "Env 4 Release", "E4 Rel", Unit::Seconds, (0.001, 10.0, 0.2, 0.25), 0.0, "Modulation envelope 4 release time."),
    Env5Attack => float("env5_attack", "Env 5 Attack", "E5 Atk", Unit::Seconds, (0.001, 10.0, 0.2, 0.25), 0.0, "Modulation envelope 5 attack time."),
    Env5Decay => float("env5_decay", "Env 5 Decay", "E5 Dec", Unit::Seconds, (0.001, 10.0, 1.0, 0.25), 0.0, "Modulation envelope 5 decay time."),
    Env5Sustain => float("env5_sustain", "Env 5 Sustain", "E5 Sus", Unit::Percent, (0.0, 1.0, 0.6, 1.0), SMOOTH, "Modulation envelope 5 sustain level."),
    Env5Release => float("env5_release", "Env 5 Release", "E5 Rel", Unit::Seconds, (0.001, 10.0, 1.0, 0.25), 0.0, "Modulation envelope 5 release time."),
    Env6Attack => float("env6_attack", "Env 6 Attack", "E6 Atk", Unit::Seconds, (0.001, 10.0, 1.0, 0.25), 0.0, "Modulation envelope 6 attack time."),
    Env6Decay => float("env6_decay", "Env 6 Decay", "E6 Dec", Unit::Seconds, (0.001, 10.0, 2.0, 0.25), 0.0, "Modulation envelope 6 decay time."),
    Env6Sustain => float("env6_sustain", "Env 6 Sustain", "E6 Sus", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Modulation envelope 6 sustain level."),
    Env6Release => float("env6_release", "Env 6 Release", "E6 Rel", Unit::Seconds, (0.001, 10.0, 2.0, 0.25), 0.0, "Modulation envelope 6 release time."),
    Cc1Num => int("cc1_num", "CC A Number", "CC A", Unit::None, (0, 127, 2),
        "MIDI controller number read by mod source CC A (last value on any channel)."),
    Cc2Num => int("cc2_num", "CC B Number", "CC B", Unit::None, (0, 127, 4),
        "MIDI controller number read by mod source CC B (last value on any channel)."),
    Cc3Num => int("cc3_num", "CC C Number", "CC C", Unit::None, (0, 127, 11),
        "MIDI controller number read by mod source CC C (last value on any channel)."),
    Cc4Num => int("cc4_num", "CC D Number", "CC D", Unit::None, (0, 127, 71),
        "MIDI controller number read by mod source CC D (last value on any channel)."),

    // Filter outputs as FM / PM / AM modulators (appended; one control block of delay).
    FmFlt1To1 => float("fm_flt1_osc1", "FM Flt1>1", "F1>1", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 1 output modulates Osc 1 (PM/FM/AM per Osc 1's mode), delayed by one control block (<= 32 samples)."),
    FmFlt1To2 => float("fm_flt1_osc2", "FM Flt1>2", "F1>2", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 1 output modulates Osc 2 (PM/FM/AM per Osc 2's mode), delayed by one control block (<= 32 samples)."),
    FmFlt1To3 => float("fm_flt1_osc3", "FM Flt1>3", "F1>3", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 1 output modulates Osc 3 (PM/FM/AM per Osc 3's mode), delayed by one control block (<= 32 samples)."),
    FmFlt2To1 => float("fm_flt2_osc1", "FM Flt2>1", "F2>1", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 2 output modulates Osc 1 (PM/FM/AM per Osc 1's mode), delayed by one control block (<= 32 samples)."),
    FmFlt2To2 => float("fm_flt2_osc2", "FM Flt2>2", "F2>2", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 2 output modulates Osc 2 (PM/FM/AM per Osc 2's mode), delayed by one control block (<= 32 samples)."),
    FmFlt2To3 => float("fm_flt2_osc3", "FM Flt2>3", "F2>3", Unit::Percent, FM_AMT, SMOOTH,
        "Filter 2 output modulates Osc 3 (PM/FM/AM per Osc 3's mode), delayed by one control block (<= 32 samples)."),

    // FX bus 1 (M5f): a second full rack fed by the per-source sends below; same modules,
    // ranges and defaults as the main rack, returned after it (all off by default).
    Bus1DistOn => boolean("bus1_dist_on", "Bus 1 Distortion On", "1Dst On", false, "FX bus 1: enable FX Distortion."),
    Bus1DistMode => choice("bus1_dist_mode", "Bus 1 Distortion Mode", "1Dst Mod", FX_DIST_OPTIONS, 0, "FX bus 1: distortion waveshaper algorithm (ADAA)."),
    Bus1DistDrive => float("bus1_dist_drive", "Bus 1 Distortion Drive", "1Dst Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "FX bus 1: distortion input drive in dB."),
    Bus1DistTone => float("bus1_dist_tone", "Bus 1 Distortion Tone", "1Dst Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "FX bus 1: distortion post-shaper lowpass cutoff."),
    Bus1DistMix => float("bus1_dist_mix", "Bus 1 Distortion Mix", "1Dst Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: distortion dry/wet mix."),
    Bus1MbOn => boolean("bus1_mb_on", "Bus 1 Multiband On", "1MB On", false, "FX bus 1: enable 3-band OTT multiband compressor."),
    Bus1MbAmt => float("bus1_mb_amt", "Bus 1 Multiband Amount", "1MB Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: upward/downward multiband compression depth."),
    Bus1MbTime => float("bus1_mb_time", "Bus 1 Multiband Time", "1MB Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "FX bus 1: attack/release time multiplier."),
    Bus1MbLow => float("bus1_mb_low", "Bus 1 Multiband Low", "1MB Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: low band post-gain in dB."),
    Bus1MbMid => float("bus1_mb_mid", "Bus 1 Multiband Mid", "1MB Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: mid band post-gain in dB."),
    Bus1MbHigh => float("bus1_mb_high", "Bus 1 Multiband High", "1MB Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: high band post-gain in dB."),
    Bus1MbMix => float("bus1_mb_mix", "Bus 1 Multiband Mix", "1MB Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: multiband compressor dry/wet mix."),
    Bus1MbUp => float("bus1_mb_up", "Bus 1 Multiband Upward", "1MB Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: upward compression amount (lifts quiet parts), scaled by Amount."),
    Bus1MbDown => float("bus1_mb_down", "Bus 1 Multiband Downward", "1MB Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: downward compression amount (pushes loud parts down), scaled by Amount."),
    Bus1MbIn => float("bus1_mb_in", "Bus 1 Multiband In Gain", "1MB In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: input gain in dB before the bands are compressed (drives them harder)."),
    Bus1MbOut => float("bus1_mb_out", "Bus 1 Multiband Out Gain", "1MB Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: output gain in dB after the bands are summed."),
    Bus1EqOn => boolean("bus1_eq_on", "Bus 1 EQ On", "1EQ On", false, "FX bus 1: enable 4-band parametric EQ."),
    Bus1EqLoFreq => float("bus1_eq_lo_freq", "Bus 1 EQ Low Freq", "1EQ LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "FX bus 1: eQ low shelf frequency."),
    Bus1EqLoGain => float("bus1_eq_lo_gain", "Bus 1 EQ Low Gain", "1EQ LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: eQ low shelf gain in dB."),
    Bus1EqM1Freq => float("bus1_eq_m1_freq", "Bus 1 EQ Mid 1 Freq", "1EQ M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "FX bus 1: eQ mid 1 peak frequency."),
    Bus1EqM1Gain => float("bus1_eq_m1_gain", "Bus 1 EQ Mid 1 Gain", "1EQ M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: eQ mid 1 peak gain in dB."),
    Bus1EqM2Freq => float("bus1_eq_m2_freq", "Bus 1 EQ Mid 2 Freq", "1EQ M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "FX bus 1: eQ mid 2 peak frequency."),
    Bus1EqM2Gain => float("bus1_eq_m2_gain", "Bus 1 EQ Mid 2 Gain", "1EQ M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: eQ mid 2 peak gain in dB."),
    Bus1EqHiFreq => float("bus1_eq_hi_freq", "Bus 1 EQ High Freq", "1EQ HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "FX bus 1: eQ high shelf frequency."),
    Bus1EqHiGain => float("bus1_eq_hi_gain", "Bus 1 EQ High Gain", "1EQ HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: eQ high shelf gain in dB."),
    Bus1EqMix => float("bus1_eq_mix", "Bus 1 EQ Mix", "1EQ Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: eQ dry/wet mix."),
    Bus1ChrOn => boolean("bus1_chr_on", "Bus 1 Chorus On", "1Chr On", false, "FX bus 1: enable stereo Chorus."),
    Bus1ChrRate => float("bus1_chr_rate", "Bus 1 Chorus Rate", "1Chr Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "FX bus 1: chorus LFO rate in Hz."),
    Bus1ChrDepth => float("bus1_chr_depth", "Bus 1 Chorus Depth", "1Chr Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 1: chorus modulation depth."),
    Bus1ChrDelay => float("bus1_chr_delay", "Bus 1 Chorus Delay", "1Chr Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "FX bus 1: chorus base delay time."),
    Bus1ChrFb => float("bus1_chr_fb", "Bus 1 Chorus Feedback", "1Chr Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "FX bus 1: chorus feedback amount."),
    Bus1ChrMix => float("bus1_chr_mix", "Bus 1 Chorus Mix", "1Chr Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: chorus dry/wet mix. Wet by default, as on a return."),
    Bus1FlgOn => boolean("bus1_flg_on", "Bus 1 Flanger On", "1Flg On", false, "FX bus 1: enable stereo Flanger."),
    Bus1FlgRate => float("bus1_flg_rate", "Bus 1 Flanger Rate", "1Flg Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "FX bus 1: flanger LFO rate in Hz."),
    Bus1FlgDepth => float("bus1_flg_depth", "Bus 1 Flanger Depth", "1Flg Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "FX bus 1: flanger modulation depth."),
    Bus1FlgFb => float("bus1_flg_fb", "Bus 1 Flanger Feedback", "1Flg Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "FX bus 1: flanger feedback amount."),
    Bus1FlgMix => float("bus1_flg_mix", "Bus 1 Flanger Mix", "1Flg Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: flanger dry/wet mix. Wet by default, as on a return."),
    Bus1PhsOn => boolean("bus1_phs_on", "Bus 1 Phaser On", "1Phs On", false, "FX bus 1: enable 8-stage stereo Phaser."),
    Bus1PhsRate => float("bus1_phs_rate", "Bus 1 Phaser Rate", "1Phs Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "FX bus 1: phaser LFO rate in Hz."),
    Bus1PhsDepth => float("bus1_phs_depth", "Bus 1 Phaser Depth", "1Phs Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "FX bus 1: phaser sweep depth."),
    Bus1PhsFreq => float("bus1_phs_freq", "Bus 1 Phaser Freq", "1Phs Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "FX bus 1: phaser center notch frequency."),
    Bus1PhsFb => float("bus1_phs_fb", "Bus 1 Phaser Feedback", "1Phs Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "FX bus 1: phaser feedback amount."),
    Bus1PhsMix => float("bus1_phs_mix", "Bus 1 Phaser Mix", "1Phs Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: phaser dry/wet mix. Wet by default, as on a return."),
    Bus1DlyOn => boolean("bus1_dly_on", "Bus 1 Delay On", "1Dly On", false, "FX bus 1: enable stereo/ping-pong/tape Delay."),
    Bus1DlyMode => choice("bus1_dly_mode", "Bus 1 Delay Mode", "1Dly Mod", FX_DELAY_OPTIONS, 0, "FX bus 1: delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    Bus1DlySync => boolean("bus1_dly_sync", "Bus 1 Delay Sync", "1Dly Snc", true, "FX bus 1: sync delay time to host tempo."),
    Bus1DlyTime => float("bus1_dly_time", "Bus 1 Delay Time", "1Dly Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "FX bus 1: free delay time in seconds."),
    Bus1DlyDiv => choice("bus1_dly_div", "Bus 1 Delay Div", "1Dly Div", LFO_DIV_OPTIONS, 6, "FX bus 1: tempo-synced delay musical division."),
    Bus1DlyFb => float("bus1_dly_fb", "Bus 1 Delay Feedback", "1Dly Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "FX bus 1: delay feedback amount."),
    Bus1DlyDamp => float("bus1_dly_damp", "Bus 1 Delay Damp", "1Dly Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "FX bus 1: delay feedback lowpass cutoff."),
    Bus1DlyMix => float("bus1_dly_mix", "Bus 1 Delay Mix", "1Dly Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: delay dry/wet mix. Wet by default, as on a return."),
    Bus1RevOn => boolean("bus1_rev_on", "Bus 1 Reverb On", "1Rev On", false, "FX bus 1: enable algorithmic stereo Reverb."),
    Bus1RevSize => float("bus1_rev_size", "Bus 1 Reverb Size", "1Rev Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "FX bus 1: reverb room size."),
    Bus1RevDecay => float("bus1_rev_decay", "Bus 1 Reverb Decay", "1Rev Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "FX bus 1: reverb RT60 decay time in seconds."),
    Bus1RevDamp => float("bus1_rev_damp", "Bus 1 Reverb Damp", "1Rev Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "FX bus 1: reverb high-frequency damping cutoff."),
    Bus1RevPre => float("bus1_rev_pre", "Bus 1 Reverb Pre-Delay", "1Rev Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "FX bus 1: reverb pre-delay in seconds."),
    Bus1RevMix => float("bus1_rev_mix", "Bus 1 Reverb Mix", "1Rev Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: reverb dry/wet mix. Wet by default, as on a return."),
    Bus1ConvOn => boolean("bus1_conv_on", "Bus 1 Convolve On", "1Cnv On", false, "FX bus 1: enable partitioned FFT convolution reverb."),
    Bus1ConvIr => choice("bus1_conv_ir", "Bus 1 Convolve IR", "1Cnv IR", FX_CONVOLVE_OPTIONS, 0, "FX bus 1: built-in convolution impulse response."),
    Bus1ConvTone => float("bus1_conv_tone", "Bus 1 Convolve Tone", "1Cnv Ton", Unit::FreqHz, (1_000.0, 18_000.0, 14_000.0, 0.3), SMOOTH, "FX bus 1: post-convolution lowpass cutoff."),
    Bus1ConvMix => float("bus1_conv_mix", "Bus 1 Convolve Mix", "1Cnv Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: convolution dry/wet mix. Wet by default, as on a return."),
    Bus1FshOn => boolean("bus1_fsh_on", "Bus 1 Freq Shift On", "1FSh On", false, "FX bus 1: enable Hilbert frequency shifter."),
    Bus1FshHz => float("bus1_fsh_hz", "Bus 1 Freq Shift Hz", "1FSh Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "FX bus 1: coarse frequency shift in Hz (positive moves the spectrum down)."),
    Bus1FshFine => float("bus1_fsh_fine", "Bus 1 Freq Shift Fine", "1FSh Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "FX bus 1: fine frequency shift in Hz."),
    Bus1FshFb => float("bus1_fsh_fb", "Bus 1 Freq Shift Feedback", "1FSh Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "FX bus 1: frequency shifter feedback."),
    Bus1FshMix => float("bus1_fsh_mix", "Bus 1 Freq Shift Mix", "1FSh Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: frequency shifter dry/wet mix."),
    Bus1UtilOn => boolean("bus1_util_on", "Bus 1 Utility On", "1Utl On", false, "FX bus 1: enable stereo Utility."),
    Bus1UtilGain => float("bus1_util_gain", "Bus 1 Utility Gain", "1Utl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: utility gain in dB."),
    Bus1UtilWidth => float("bus1_util_width", "Bus 1 Utility Width", "1Utl Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: utility stereo width (0% mono, 100% normal, 200% wide)."),
    Bus1UtilMono => float("bus1_util_mono", "Bus 1 Utility Mono Bass", "1Utl Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "FX bus 1: high-pass Side channel below this frequency (0 = off)."),
    Bus1UtilMix => float("bus1_util_mix", "Bus 1 Utility Mix", "1Utl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: utility dry/wet mix."),
    Bus1SplitOn => boolean("bus1_split_on", "Bus 1 Splitter On", "1Spl On", false, "FX bus 1: enable parallel two-lane FX Splitter."),
    Bus1SplitMode => choice("bus1_split_mode", "Bus 1 Splitter Mode", "1Spl Mod", FX_SPLIT_OPTIONS, 0, "FX bus 1: parallel split topology (Low/High, L/R, M/S, Low/Mid/High)."),
    Bus1SplitFreq => float("bus1_split_freq", "Bus 1 Splitter Freq", "1Spl Frq", Unit::FreqHz, (60.0, 8_000.0, 500.0, 0.3), SMOOTH, "FX bus 1: crossover frequency in Low/High split mode (first crossover in Low/Mid/High)."),
    Bus1SplitA => float("bus1_split_a", "Bus 1 Splitter Lane A", "1Spl A", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: lane A gain in dB."),
    Bus1SplitB => float("bus1_split_b", "Bus 1 Splitter Lane B", "1Spl B", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: lane B gain in dB."),
    Bus1SplitMix => float("bus1_split_mix", "Bus 1 Splitter Mix", "1Spl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: splitter dry/wet mix."),
    Bus1HypOn => boolean("bus1_hyp_on", "Bus 1 Hyper/Dim On", "1Hyp On", false, "FX bus 1: enable Hyper unison + Dimension stereo expander."),
    Bus1HypRate => float("bus1_hyp_rate", "Bus 1 Hyper Rate", "1Hyp Rt", Unit::FreqHz, (0.05, 10.0, 1.2, 0.3), SMOOTH, "FX bus 1: hyper unison LFO rate in Hz."),
    Bus1HypDetune => float("bus1_hyp_detune", "Bus 1 Hyper Detune", "1Hyp Det", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "FX bus 1: hyper unison detune depth."),
    Bus1HypVoices => int("bus1_hyp_voices", "Bus 1 Hyper Voices", "1Hyp Vc", Unit::None, (1, 7, 4), "FX bus 1: number of Hyper unison voices (1..7)."),
    Bus1HypMix => float("bus1_hyp_mix", "Bus 1 Hyper Mix", "1Hyp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: hyper unison dry/wet mix. Wet by default, as on a return."),
    Bus1DimSize => float("bus1_dim_size", "Bus 1 Dimension Size", "1Dim Sz", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 1: dimension 4-tap expander room size."),
    Bus1DimMix => float("bus1_dim_mix", "Bus 1 Dimension Mix", "1Dim Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: dimension mono-compatible stereo width mix. Wet by default, as on a return."),
    Bus1CompOn => boolean("bus1_comp_on", "Bus 1 Compressor On", "1Cmp On", false, "FX bus 1: enable the single-band compressor / true-peak limiter."),
    Bus1CompMode => choice("bus1_comp_mode", "Bus 1 Compressor Mode", "1Cmp Mod", FX_COMP_MODE_OPTIONS, 0, "FX bus 1: Compress (ratio, attack) or Limit (brickwall true-peak limiter at the threshold, 1.5 ms lookahead latency)."),
    Bus1CompThresh => float("bus1_comp_thresh", "Bus 1 Compressor Threshold", "1Cmp Thr", Unit::Db, (-60.0, 0.0, -18.0, 1.0), SMOOTH, "FX bus 1: threshold in dBFS; the output ceiling in Limit mode."),
    Bus1CompRatio => float("bus1_comp_ratio", "Bus 1 Compressor Ratio", "1Cmp Rat", Unit::None, (1.0, 20.0, 4.0, 0.4), SMOOTH, "FX bus 1: compression ratio (Compress mode)."),
    Bus1CompAttack => float("bus1_comp_attack", "Bus 1 Compressor Attack", "1Cmp Att", Unit::Seconds, (0.0001, 0.1, 0.005, 0.35), SMOOTH, "FX bus 1: attack time (Compress mode; the limiter's lookahead is fixed)."),
    Bus1CompRelease => float("bus1_comp_release", "Bus 1 Compressor Release", "1Cmp Rel", Unit::Seconds, (0.01, 1.0, 0.15, 0.35), SMOOTH, "FX bus 1: release time."),
    Bus1CompGain => float("bus1_comp_gain", "Bus 1 Compressor Gain", "1Cmp Gn", Unit::Db, (0.0, 36.0, 0.0, 1.0), SMOOTH, "FX bus 1: make-up gain in dB (after the compressor; drives into the limiter)."),
    Bus1CompMix => float("bus1_comp_mix", "Bus 1 Compressor Mix", "1Cmp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: dry/wet mix, wet by default, as on a return."),
    Bus1FltOn => boolean("bus1_flt_on", "Bus 1 Filter On", "1FFl On", false, "FX bus 1: enable the filter module (every voice-filter type on the summed signal)."),
    Bus1FltType => choice("bus1_flt_type", "Bus 1 Filter Type", "1FFl Typ", FILTER_TYPE_OPTIONS, 1, "FX bus 1: filter module algorithm (same list as the voice filters)."),
    Bus1FltCutoff => float("bus1_flt_cutoff", "Bus 1 Filter Cutoff", "1FFl Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 1: filter module cutoff frequency (before keytrack)."),
    Bus1FltRes => float("bus1_flt_res", "Bus 1 Filter Resonance", "1FFl Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 1: filter module resonance."),
    Bus1FltDrive => float("bus1_flt_drive", "Bus 1 Filter Drive", "1FFl Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: filter module pre-filter drive (0..24 dB)."),
    Bus1FltKeytrk => float("bus1_flt_keytrk", "Bus 1 Filter Keytrack", "1FFl Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus1FltMix => float("bus1_flt_mix", "Bus 1 Filter Mix", "1FFl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: filter module dry/wet mix, wet by default, as on a return."),
    Bus1DistShape => choice("bus1_dist_shape", "Bus 1 Distortion Shape", "1Dst Shp", FX_DIST_SHAPE_OPTIONS, 0, "FX bus 1: extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    Bus1DistBias => float("bus1_dist_bias", "Bus 1 Distortion Bias", "1Dst Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: dC bias before the shaper (asymmetry; the offset is removed after)."),
    Bus1DistFlt => choice("bus1_dist_flt", "Bus 1 Distortion Filter", "1Dst Flt", FX_DIST_FILTER_OPTIONS, 0, "FX bus 1: distortion filter position: off, before the drive or after the shaper."),
    Bus1DistFltMorph => float("bus1_dist_flt_morph", "Bus 1 Distortion Filter Morph", "1Dst FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: distortion filter response: low-pass → band-pass → high-pass."),
    Bus1DistFltFreq => float("bus1_dist_flt_freq", "Bus 1 Distortion Filter Freq", "1Dst FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 1: distortion filter cutoff (before keytrack)."),
    Bus1DistFltRes => float("bus1_dist_flt_res", "Bus 1 Distortion Filter Resonance", "1Dst FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 1: distortion filter resonance (Q 0.5 … 10)."),
    Bus1DistFltKeytrk => float("bus1_dist_flt_keytrk", "Bus 1 Distortion Filter Keytrack", "1Dst FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus1FltGain => float("bus1_flt_gain", "Bus 1 Filter Gain", "1FFl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    Bus1FltPair => choice("bus1_flt_pair", "Bus 1 Filter Dual Pair", "1FFl Pr", DUAL_PAIR_OPTIONS, 0, "FX bus 1: filter module Dual type: responses of the two serial SVF stages."),
    Bus1FltOffset => float("bus1_flt_offset", "Bus 1 Filter Dual Offset", "1FFl Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "FX bus 1: filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    Bus1DistLevel => float("bus1_dist_level", "Bus 1 Distortion Level", "1Dst Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Distortion output level after its mix (dB)."),
    Bus1MbLevel => float("bus1_mb_level", "Bus 1 Multiband Level", "1MB Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Multiband output level after its mix (dB)."),
    Bus1EqLevel => float("bus1_eq_level", "Bus 1 EQ Level", "1EQ Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: EQ output level after its mix (dB)."),
    Bus1ChrLevel => float("bus1_chr_level", "Bus 1 Chorus Level", "1Chr Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Chorus output level after its mix (dB)."),
    Bus1FlgLevel => float("bus1_flg_level", "Bus 1 Flanger Level", "1Flg Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Flanger output level after its mix (dB)."),
    Bus1PhsLevel => float("bus1_phs_level", "Bus 1 Phaser Level", "1Phs Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Phaser output level after its mix (dB)."),
    Bus1DlyLevel => float("bus1_dly_level", "Bus 1 Delay Level", "1Dly Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Delay output level after its mix (dB)."),
    Bus1RevLevel => float("bus1_rev_level", "Bus 1 Reverb Level", "1Rev Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Reverb output level after its mix (dB)."),
    Bus1ConvLevel => float("bus1_conv_level", "Bus 1 Convolve Level", "1Cnv Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Convolve output level after its mix (dB)."),
    Bus1FshLevel => float("bus1_fsh_level", "Bus 1 Freq Shift Level", "1FSh Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Freq Shift output level after its mix (dB)."),
    Bus1UtilLevel => float("bus1_util_level", "Bus 1 Utility Level", "1Utl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Utility output level after its mix (dB)."),
    Bus1SplitLevel => float("bus1_split_level", "Bus 1 Splitter Level", "1Spl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Splitter output level after its mix (dB)."),
    Bus1HypLevel => float("bus1_hyp_level", "Bus 1 Hyper/Dim Level", "1Hyp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Hyper/Dim output level after its mix (dB)."),
    Bus1CompLevel => float("bus1_comp_level", "Bus 1 Compressor Level", "1Cmp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Compressor output level after its mix (dB)."),
    Bus1FltLevel => float("bus1_flt_level", "Bus 1 Filter Level", "1FFl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Filter output level after its mix (dB)."),
    Bus1ChrSync => boolean("bus1_chr_sync", "Bus 1 Chorus Sync", "1Chr Snc", false, "FX bus 1: sync the Chorus LFO rate to host tempo."),
    Bus1ChrDiv => choice("bus1_chr_div", "Bus 1 Chorus Div", "1Chr Div", LFO_DIV_OPTIONS, 8, "FX bus 1: tempo-synced Chorus LFO division (one cycle per division)."),
    Bus1FlgSync => boolean("bus1_flg_sync", "Bus 1 Flanger Sync", "1Flg Snc", false, "FX bus 1: sync the Flanger LFO rate to host tempo."),
    Bus1FlgDiv => choice("bus1_flg_div", "Bus 1 Flanger Div", "1Flg Div", LFO_DIV_OPTIONS, 8, "FX bus 1: tempo-synced Flanger LFO division (one cycle per division)."),
    Bus1PhsSync => boolean("bus1_phs_sync", "Bus 1 Phaser Sync", "1Phs Snc", false, "FX bus 1: sync the Phaser LFO rate to host tempo."),
    Bus1PhsDiv => choice("bus1_phs_div", "Bus 1 Phaser Div", "1Phs Div", LFO_DIV_OPTIONS, 8, "FX bus 1: tempo-synced Phaser LFO division (one cycle per division)."),
    Bus1SplitFreq2 => float("bus1_split_freq2", "Bus 1 Splitter Freq 2", "1Spl F2", Unit::FreqHz, (120.0, 16_000.0, 2_500.0, 0.3), SMOOTH, "FX bus 1: second crossover frequency (Mid/High) in Low/Mid/High split mode."),
    Bus1SplitC => float("bus1_split_c", "Bus 1 Splitter Lane C", "1Spl C", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: lane C gain in dB (Low/Mid/High split mode)."),
    Bus1SplitBypA => boolean("bus1_split_byp_a", "Bus 1 Splitter Bypass A", "1Spl ByA", false, "FX bus 1: bypass Splitter lane A: its band skips the modules assigned to it."),
    Bus1SplitBypB => boolean("bus1_split_byp_b", "Bus 1 Splitter Bypass B", "1Spl ByB", false, "FX bus 1: bypass Splitter lane B: its band skips the modules assigned to it."),
    Bus1SplitBypC => boolean("bus1_split_byp_c", "Bus 1 Splitter Bypass C", "1Spl ByC", false, "FX bus 1: bypass Splitter lane C: its band skips the modules assigned to it."),
    Bus1DistLane => choice("bus1_dist_lane", "Bus 1 Distortion Lane", "1Dst Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1MbLane => choice("bus1_mb_lane", "Bus 1 Multiband Lane", "1MB Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1EqLane => choice("bus1_eq_lane", "Bus 1 EQ Lane", "1EQ Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1ChrLane => choice("bus1_chr_lane", "Bus 1 Chorus Lane", "1Chr Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1FlgLane => choice("bus1_flg_lane", "Bus 1 Flanger Lane", "1Flg Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1PhsLane => choice("bus1_phs_lane", "Bus 1 Phaser Lane", "1Phs Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1DlyLane => choice("bus1_dly_lane", "Bus 1 Delay Lane", "1Dly Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1RevLane => choice("bus1_rev_lane", "Bus 1 Reverb Lane", "1Rev Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1ConvLane => choice("bus1_conv_lane", "Bus 1 Convolve Lane", "1Cnv Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Convolve runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1FshLane => choice("bus1_fsh_lane", "Bus 1 Freq Shifter Lane", "1Fsh Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1UtilLane => choice("bus1_util_lane", "Bus 1 Utility Lane", "1Utl Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1HypLane => choice("bus1_hyp_lane", "Bus 1 Hyper/Dim Lane", "1Hyp Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Hyper/Dim runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1FltLane => choice("bus1_flt_lane", "Bus 1 Filter Lane", "1FFl Ln", FX_LANE_OPTIONS, 0, "FX bus 1: splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1FlgStereo => float("bus1_flg_stereo", "Bus 1 Flanger Stereo", "1Flg St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus1PhsStereo => float("bus1_phs_stereo", "Bus 1 Phaser Stereo", "1Phs St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus1PhsPoles => choice("bus1_phs_poles", "Bus 1 Phaser Poles", "1Phs Pl", PHASER_POLES_OPTIONS, 3, "FX bus 1: Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    Bus1PhsDepth2 => float("bus1_phs_depth2", "Bus 1 Phaser Depth 2", "1Phs D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    Bus1ChrDelay2 => float("bus1_chr_delay2", "Bus 1 Chorus Delay 2", "1Chr D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "FX bus 1: Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    Bus1ChrLpf => float("bus1_chr_lpf", "Bus 1 Chorus LPF", "1Chr LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus1ChrHpf => float("bus1_chr_hpf", "Bus 1 Chorus HPF", "1Chr HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus1RevType => choice("bus1_rev_type", "Bus 1 Reverb Type", "1Rev Typ", REVERB_TYPE_OPTIONS, 0, "FX bus 1: Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    Bus1RevSpin => float("bus1_rev_spin", "Bus 1 Reverb Spin", "1Rev Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: Reverb tail modulation (50 % = the model's own, 0 = none)."),
    Bus1RevDiff => float("bus1_rev_diff", "Bus 1 Reverb Diffusion", "1Rev Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: Reverb input diffusion (50 % = the model's own)."),
    Bus1RevLoCut => float("bus1_rev_locut", "Bus 1 Reverb Low Cut", "1Rev LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus1RevHiCut => float("bus1_rev_hicut", "Bus 1 Reverb High Cut", "1Rev HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus1RevWidth => float("bus1_rev_width", "Bus 1 Reverb Width", "1Rev Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    Bus1UtilInvL => boolean("bus1_util_inv_l", "Bus 1 Utility Invert L", "1Utl InL", false, "FX bus 1: Utility: invert the polarity of the left channel."),
    Bus1UtilInvR => boolean("bus1_util_inv_r", "Bus 1 Utility Invert R", "1Utl InR", false, "FX bus 1: Utility: invert the polarity of the right channel."),
    Bus1UtilHpf => float("bus1_util_hpf", "Bus 1 Utility HPF", "1Utl HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: Utility high-pass (12 dB/oct). Off at 20 Hz."),
    Bus1UtilLpf => float("bus1_util_lpf", "Bus 1 Utility LPF", "1Utl LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: Utility low-pass (12 dB/oct). Off at 20 kHz."),
    Bus1UtilPan => float("bus1_util_pan", "Bus 1 Utility Pan", "1Utl Pan", Unit::Pan, PAN, SMOOTH, "FX bus 1: Utility balance: turns the opposite channel down."),
    Bus1EqLoType => choice("bus1_eq_lo_type", "Bus 1 EQ Low Type", "1EQ LoT", EQ_LO_TYPE_OPTIONS, 0, "FX bus 1: EQ low band type: shelf, peak or high-pass (gain ignored)."),
    Bus1EqLoQ => float("bus1_eq_lo_q", "Bus 1 EQ Low Q", "1EQ LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 1: EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus1EqM1Q => float("bus1_eq_m1_q", "Bus 1 EQ Mid 1 Q", "1EQ M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: EQ mid 1 peak Q."),
    Bus1EqM2Q => float("bus1_eq_m2_q", "Bus 1 EQ Mid 2 Q", "1EQ M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: EQ mid 2 peak Q."),
    Bus1EqHiType => choice("bus1_eq_hi_type", "Bus 1 EQ High Type", "1EQ HiT", EQ_HI_TYPE_OPTIONS, 0, "FX bus 1: EQ high band type: shelf, peak or low-pass (gain ignored)."),
    Bus1EqHiQ => float("bus1_eq_hi_q", "Bus 1 EQ High Q", "1EQ HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 1: EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus1DlyLink => boolean("bus1_dly_link", "Bus 1 Delay Link", "1Dly Lnk", true, "FX bus 1: Delay: the right time follows the left (Offset R is ignored)."),
    Bus1DlyOffL => float("bus1_dly_off_l", "Bus 1 Delay Offset L", "1Dly OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: Delay left time scale (x0.5..x2 of the time or division)."),
    Bus1DlyOffR => float("bus1_dly_off_r", "Bus 1 Delay Offset R", "1Dly OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: Delay right time scale (x0.5..x2) while Link is off."),
    Bus1DlyBp => boolean("bus1_dly_bp", "Bus 1 Delay Band-pass", "1Dly BP", false, "FX bus 1: Delay: band-pass the repeats inside the loop."),
    Bus1DlyBpFreq => float("bus1_dly_bp_freq", "Bus 1 Delay BP Freq", "1Dly BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "FX bus 1: Delay band-pass centre frequency."),
    Bus1DlyBpQ => float("bus1_dly_bp_q", "Bus 1 Delay BP Q", "1Dly BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: Delay band-pass Q (low = wide)."),
    Bus1FshDir => choice("bus1_fsh_dir", "Bus 1 Freq Shift Direction", "1FSh Dir", FSH_DIR_OPTIONS, 0, "FX bus 1: Frequency shifter stereo: both channels the same way, or the right one opposite."),
    Bus1FshBal => float("bus1_fsh_bal", "Bus 1 Freq Shift Balance", "1FSh Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    Bus1FshDelay => float("bus1_fsh_delay", "Bus 1 Freq Shift Delay", "1FSh Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "FX bus 1: Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    Bus1FshSync => boolean("bus1_fsh_sync", "Bus 1 Freq Shift Delay Sync", "1FSh Snc", false, "FX bus 1: Sync the frequency shifter delay to host tempo."),
    Bus1FshDiv => choice("bus1_fsh_div", "Bus 1 Freq Shift Delay Div", "1FSh Div", LFO_DIV_OPTIONS, 8, "FX bus 1: Tempo-synced frequency shifter delay (up to 1 s)."),
    Bus1FshBlur => float("bus1_fsh_blur", "Bus 1 Freq Shift Blur", "1FSh Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: Frequency shifter wow on the feedback delay (up to 8 ms)."),
    Bus1FshRetrig => boolean("bus1_fsh_retrig", "Bus 1 Freq Shift Retrig", "1FSh Rtg", false, "FX bus 1: Restart the frequency shifter oscillator on each note."),
    Bus1ConvPre => float("bus1_conv_pre", "Bus 1 Convolve Pre-Delay", "1Cnv Pre", Unit::Seconds, (0.0, 0.25, 0.0, 0.5), SMOOTH, "FX bus 1: Convolve pre-delay before the impulse response."),
    Bus1ConvAttack => float("bus1_conv_attack", "Bus 1 Convolve Attack", "1Cnv Atk", Unit::Seconds, (0.0, 1.0, 0.0, 0.5), SMOOTH, "FX bus 1: Convolve fade-in of the impulse response."),
    Bus1ConvDecay => float("bus1_conv_decay", "Bus 1 Convolve Decay", "1Cnv Dcy", Unit::Percent, (0.05, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: Convolve fade-out of the impulse response (100 % = no fade)."),
    Bus1ConvDamp => float("bus1_conv_damp", "Bus 1 Convolve Damp", "1Cnv Dmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: Convolve: how much faster the highs die away along the impulse response."),
    Bus1ConvGain => float("bus1_conv_gain", "Bus 1 Convolve IR Gain", "1Cnv Gn", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: Convolve impulse response gain in dB."),
    Bus1SendOsc1 => float("bus1_send_osc1", "Bus 1 Send Osc 1", "O1>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 1 send level into FX bus 1 (post level and pan, before the filters)."),
    Bus1SendOsc2 => float("bus1_send_osc2", "Bus 1 Send Osc 2", "O2>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 2 send level into FX bus 1 (post level and pan, before the filters)."),
    Bus1SendOsc3 => float("bus1_send_osc3", "Bus 1 Send Osc 3", "O3>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 3 send level into FX bus 1 (post level and pan, before the filters)."),
    Bus1SendSub => float("bus1_send_sub", "Bus 1 Send Sub", "Sub>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Sub send level into FX bus 1 (post level and pan, before the filters)."),
    Bus1SendNoise => float("bus1_send_noise", "Bus 1 Send Noise", "Nse>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Noise send level into FX bus 1 (post level and pan, before the filters)."),
    Bus1Level => float("bus1_level", "Bus 1 Level", "B1 Lvl", Unit::Gain, (0.0, 2.0, 1.0, 1.0 / 3.0), SMOOTH, "FX bus 1 return level into the output, after the main rack."),

    // FX bus 2 (M5f): a second full rack fed by the per-source sends below; same modules,
    // ranges and defaults as the main rack, returned after it (all off by default).
    Bus2DistOn => boolean("bus2_dist_on", "Bus 2 Distortion On", "2Dst On", false, "FX bus 2: enable FX Distortion."),
    Bus2DistMode => choice("bus2_dist_mode", "Bus 2 Distortion Mode", "2Dst Mod", FX_DIST_OPTIONS, 0, "FX bus 2: distortion waveshaper algorithm (ADAA)."),
    Bus2DistDrive => float("bus2_dist_drive", "Bus 2 Distortion Drive", "2Dst Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "FX bus 2: distortion input drive in dB."),
    Bus2DistTone => float("bus2_dist_tone", "Bus 2 Distortion Tone", "2Dst Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "FX bus 2: distortion post-shaper lowpass cutoff."),
    Bus2DistMix => float("bus2_dist_mix", "Bus 2 Distortion Mix", "2Dst Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: distortion dry/wet mix."),
    Bus2MbOn => boolean("bus2_mb_on", "Bus 2 Multiband On", "2MB On", false, "FX bus 2: enable 3-band OTT multiband compressor."),
    Bus2MbAmt => float("bus2_mb_amt", "Bus 2 Multiband Amount", "2MB Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: upward/downward multiband compression depth."),
    Bus2MbTime => float("bus2_mb_time", "Bus 2 Multiband Time", "2MB Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "FX bus 2: attack/release time multiplier."),
    Bus2MbLow => float("bus2_mb_low", "Bus 2 Multiband Low", "2MB Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: low band post-gain in dB."),
    Bus2MbMid => float("bus2_mb_mid", "Bus 2 Multiband Mid", "2MB Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: mid band post-gain in dB."),
    Bus2MbHigh => float("bus2_mb_high", "Bus 2 Multiband High", "2MB Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: high band post-gain in dB."),
    Bus2MbMix => float("bus2_mb_mix", "Bus 2 Multiband Mix", "2MB Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: multiband compressor dry/wet mix."),
    Bus2MbUp => float("bus2_mb_up", "Bus 2 Multiband Upward", "2MB Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: upward compression amount (lifts quiet parts), scaled by Amount."),
    Bus2MbDown => float("bus2_mb_down", "Bus 2 Multiband Downward", "2MB Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: downward compression amount (pushes loud parts down), scaled by Amount."),
    Bus2MbIn => float("bus2_mb_in", "Bus 2 Multiband In Gain", "2MB In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: input gain in dB before the bands are compressed (drives them harder)."),
    Bus2MbOut => float("bus2_mb_out", "Bus 2 Multiband Out Gain", "2MB Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: output gain in dB after the bands are summed."),
    Bus2EqOn => boolean("bus2_eq_on", "Bus 2 EQ On", "2EQ On", false, "FX bus 2: enable 4-band parametric EQ."),
    Bus2EqLoFreq => float("bus2_eq_lo_freq", "Bus 2 EQ Low Freq", "2EQ LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "FX bus 2: eQ low shelf frequency."),
    Bus2EqLoGain => float("bus2_eq_lo_gain", "Bus 2 EQ Low Gain", "2EQ LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: eQ low shelf gain in dB."),
    Bus2EqM1Freq => float("bus2_eq_m1_freq", "Bus 2 EQ Mid 1 Freq", "2EQ M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "FX bus 2: eQ mid 1 peak frequency."),
    Bus2EqM1Gain => float("bus2_eq_m1_gain", "Bus 2 EQ Mid 1 Gain", "2EQ M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: eQ mid 1 peak gain in dB."),
    Bus2EqM2Freq => float("bus2_eq_m2_freq", "Bus 2 EQ Mid 2 Freq", "2EQ M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "FX bus 2: eQ mid 2 peak frequency."),
    Bus2EqM2Gain => float("bus2_eq_m2_gain", "Bus 2 EQ Mid 2 Gain", "2EQ M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: eQ mid 2 peak gain in dB."),
    Bus2EqHiFreq => float("bus2_eq_hi_freq", "Bus 2 EQ High Freq", "2EQ HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "FX bus 2: eQ high shelf frequency."),
    Bus2EqHiGain => float("bus2_eq_hi_gain", "Bus 2 EQ High Gain", "2EQ HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: eQ high shelf gain in dB."),
    Bus2EqMix => float("bus2_eq_mix", "Bus 2 EQ Mix", "2EQ Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: eQ dry/wet mix."),
    Bus2ChrOn => boolean("bus2_chr_on", "Bus 2 Chorus On", "2Chr On", false, "FX bus 2: enable stereo Chorus."),
    Bus2ChrRate => float("bus2_chr_rate", "Bus 2 Chorus Rate", "2Chr Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "FX bus 2: chorus LFO rate in Hz."),
    Bus2ChrDepth => float("bus2_chr_depth", "Bus 2 Chorus Depth", "2Chr Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 2: chorus modulation depth."),
    Bus2ChrDelay => float("bus2_chr_delay", "Bus 2 Chorus Delay", "2Chr Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "FX bus 2: chorus base delay time."),
    Bus2ChrFb => float("bus2_chr_fb", "Bus 2 Chorus Feedback", "2Chr Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "FX bus 2: chorus feedback amount."),
    Bus2ChrMix => float("bus2_chr_mix", "Bus 2 Chorus Mix", "2Chr Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: chorus dry/wet mix. Wet by default, as on a return."),
    Bus2FlgOn => boolean("bus2_flg_on", "Bus 2 Flanger On", "2Flg On", false, "FX bus 2: enable stereo Flanger."),
    Bus2FlgRate => float("bus2_flg_rate", "Bus 2 Flanger Rate", "2Flg Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "FX bus 2: flanger LFO rate in Hz."),
    Bus2FlgDepth => float("bus2_flg_depth", "Bus 2 Flanger Depth", "2Flg Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "FX bus 2: flanger modulation depth."),
    Bus2FlgFb => float("bus2_flg_fb", "Bus 2 Flanger Feedback", "2Flg Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "FX bus 2: flanger feedback amount."),
    Bus2FlgMix => float("bus2_flg_mix", "Bus 2 Flanger Mix", "2Flg Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: flanger dry/wet mix. Wet by default, as on a return."),
    Bus2PhsOn => boolean("bus2_phs_on", "Bus 2 Phaser On", "2Phs On", false, "FX bus 2: enable 8-stage stereo Phaser."),
    Bus2PhsRate => float("bus2_phs_rate", "Bus 2 Phaser Rate", "2Phs Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "FX bus 2: phaser LFO rate in Hz."),
    Bus2PhsDepth => float("bus2_phs_depth", "Bus 2 Phaser Depth", "2Phs Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "FX bus 2: phaser sweep depth."),
    Bus2PhsFreq => float("bus2_phs_freq", "Bus 2 Phaser Freq", "2Phs Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "FX bus 2: phaser center notch frequency."),
    Bus2PhsFb => float("bus2_phs_fb", "Bus 2 Phaser Feedback", "2Phs Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "FX bus 2: phaser feedback amount."),
    Bus2PhsMix => float("bus2_phs_mix", "Bus 2 Phaser Mix", "2Phs Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: phaser dry/wet mix. Wet by default, as on a return."),
    Bus2DlyOn => boolean("bus2_dly_on", "Bus 2 Delay On", "2Dly On", false, "FX bus 2: enable stereo/ping-pong/tape Delay."),
    Bus2DlyMode => choice("bus2_dly_mode", "Bus 2 Delay Mode", "2Dly Mod", FX_DELAY_OPTIONS, 0, "FX bus 2: delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    Bus2DlySync => boolean("bus2_dly_sync", "Bus 2 Delay Sync", "2Dly Snc", true, "FX bus 2: sync delay time to host tempo."),
    Bus2DlyTime => float("bus2_dly_time", "Bus 2 Delay Time", "2Dly Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "FX bus 2: free delay time in seconds."),
    Bus2DlyDiv => choice("bus2_dly_div", "Bus 2 Delay Div", "2Dly Div", LFO_DIV_OPTIONS, 6, "FX bus 2: tempo-synced delay musical division."),
    Bus2DlyFb => float("bus2_dly_fb", "Bus 2 Delay Feedback", "2Dly Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "FX bus 2: delay feedback amount."),
    Bus2DlyDamp => float("bus2_dly_damp", "Bus 2 Delay Damp", "2Dly Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "FX bus 2: delay feedback lowpass cutoff."),
    Bus2DlyMix => float("bus2_dly_mix", "Bus 2 Delay Mix", "2Dly Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: delay dry/wet mix. Wet by default, as on a return."),
    Bus2RevOn => boolean("bus2_rev_on", "Bus 2 Reverb On", "2Rev On", false, "FX bus 2: enable algorithmic stereo Reverb."),
    Bus2RevSize => float("bus2_rev_size", "Bus 2 Reverb Size", "2Rev Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "FX bus 2: reverb room size."),
    Bus2RevDecay => float("bus2_rev_decay", "Bus 2 Reverb Decay", "2Rev Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "FX bus 2: reverb RT60 decay time in seconds."),
    Bus2RevDamp => float("bus2_rev_damp", "Bus 2 Reverb Damp", "2Rev Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "FX bus 2: reverb high-frequency damping cutoff."),
    Bus2RevPre => float("bus2_rev_pre", "Bus 2 Reverb Pre-Delay", "2Rev Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "FX bus 2: reverb pre-delay in seconds."),
    Bus2RevMix => float("bus2_rev_mix", "Bus 2 Reverb Mix", "2Rev Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: reverb dry/wet mix. Wet by default, as on a return."),
    Bus2ConvOn => boolean("bus2_conv_on", "Bus 2 Convolve On", "2Cnv On", false, "FX bus 2: enable partitioned FFT convolution reverb."),
    Bus2ConvIr => choice("bus2_conv_ir", "Bus 2 Convolve IR", "2Cnv IR", FX_CONVOLVE_OPTIONS, 0, "FX bus 2: built-in convolution impulse response."),
    Bus2ConvTone => float("bus2_conv_tone", "Bus 2 Convolve Tone", "2Cnv Ton", Unit::FreqHz, (1_000.0, 18_000.0, 14_000.0, 0.3), SMOOTH, "FX bus 2: post-convolution lowpass cutoff."),
    Bus2ConvMix => float("bus2_conv_mix", "Bus 2 Convolve Mix", "2Cnv Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: convolution dry/wet mix. Wet by default, as on a return."),
    Bus2FshOn => boolean("bus2_fsh_on", "Bus 2 Freq Shift On", "2FSh On", false, "FX bus 2: enable Hilbert frequency shifter."),
    Bus2FshHz => float("bus2_fsh_hz", "Bus 2 Freq Shift Hz", "2FSh Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "FX bus 2: coarse frequency shift in Hz (positive moves the spectrum down)."),
    Bus2FshFine => float("bus2_fsh_fine", "Bus 2 Freq Shift Fine", "2FSh Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "FX bus 2: fine frequency shift in Hz."),
    Bus2FshFb => float("bus2_fsh_fb", "Bus 2 Freq Shift Feedback", "2FSh Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "FX bus 2: frequency shifter feedback."),
    Bus2FshMix => float("bus2_fsh_mix", "Bus 2 Freq Shift Mix", "2FSh Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: frequency shifter dry/wet mix."),
    Bus2UtilOn => boolean("bus2_util_on", "Bus 2 Utility On", "2Utl On", false, "FX bus 2: enable stereo Utility."),
    Bus2UtilGain => float("bus2_util_gain", "Bus 2 Utility Gain", "2Utl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: utility gain in dB."),
    Bus2UtilWidth => float("bus2_util_width", "Bus 2 Utility Width", "2Utl Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: utility stereo width (0% mono, 100% normal, 200% wide)."),
    Bus2UtilMono => float("bus2_util_mono", "Bus 2 Utility Mono Bass", "2Utl Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "FX bus 2: high-pass Side channel below this frequency (0 = off)."),
    Bus2UtilMix => float("bus2_util_mix", "Bus 2 Utility Mix", "2Utl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: utility dry/wet mix."),
    Bus2SplitOn => boolean("bus2_split_on", "Bus 2 Splitter On", "2Spl On", false, "FX bus 2: enable parallel two-lane FX Splitter."),
    Bus2SplitMode => choice("bus2_split_mode", "Bus 2 Splitter Mode", "2Spl Mod", FX_SPLIT_OPTIONS, 0, "FX bus 2: parallel split topology (Low/High, L/R, M/S, Low/Mid/High)."),
    Bus2SplitFreq => float("bus2_split_freq", "Bus 2 Splitter Freq", "2Spl Frq", Unit::FreqHz, (60.0, 8_000.0, 500.0, 0.3), SMOOTH, "FX bus 2: crossover frequency in Low/High split mode (first crossover in Low/Mid/High)."),
    Bus2SplitA => float("bus2_split_a", "Bus 2 Splitter Lane A", "2Spl A", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: lane A gain in dB."),
    Bus2SplitB => float("bus2_split_b", "Bus 2 Splitter Lane B", "2Spl B", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: lane B gain in dB."),
    Bus2SplitMix => float("bus2_split_mix", "Bus 2 Splitter Mix", "2Spl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: splitter dry/wet mix."),
    Bus2HypOn => boolean("bus2_hyp_on", "Bus 2 Hyper/Dim On", "2Hyp On", false, "FX bus 2: enable Hyper unison + Dimension stereo expander."),
    Bus2HypRate => float("bus2_hyp_rate", "Bus 2 Hyper Rate", "2Hyp Rt", Unit::FreqHz, (0.05, 10.0, 1.2, 0.3), SMOOTH, "FX bus 2: hyper unison LFO rate in Hz."),
    Bus2HypDetune => float("bus2_hyp_detune", "Bus 2 Hyper Detune", "2Hyp Det", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "FX bus 2: hyper unison detune depth."),
    Bus2HypVoices => int("bus2_hyp_voices", "Bus 2 Hyper Voices", "2Hyp Vc", Unit::None, (1, 7, 4), "FX bus 2: number of Hyper unison voices (1..7)."),
    Bus2HypMix => float("bus2_hyp_mix", "Bus 2 Hyper Mix", "2Hyp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: hyper unison dry/wet mix. Wet by default, as on a return."),
    Bus2DimSize => float("bus2_dim_size", "Bus 2 Dimension Size", "2Dim Sz", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 2: dimension 4-tap expander room size."),
    Bus2DimMix => float("bus2_dim_mix", "Bus 2 Dimension Mix", "2Dim Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: dimension mono-compatible stereo width mix. Wet by default, as on a return."),
    Bus2CompOn => boolean("bus2_comp_on", "Bus 2 Compressor On", "2Cmp On", false, "FX bus 2: enable the single-band compressor / true-peak limiter."),
    Bus2CompMode => choice("bus2_comp_mode", "Bus 2 Compressor Mode", "2Cmp Mod", FX_COMP_MODE_OPTIONS, 0, "FX bus 2: Compress (ratio, attack) or Limit (brickwall true-peak limiter at the threshold, 1.5 ms lookahead latency)."),
    Bus2CompThresh => float("bus2_comp_thresh", "Bus 2 Compressor Threshold", "2Cmp Thr", Unit::Db, (-60.0, 0.0, -18.0, 1.0), SMOOTH, "FX bus 2: threshold in dBFS; the output ceiling in Limit mode."),
    Bus2CompRatio => float("bus2_comp_ratio", "Bus 2 Compressor Ratio", "2Cmp Rat", Unit::None, (1.0, 20.0, 4.0, 0.4), SMOOTH, "FX bus 2: compression ratio (Compress mode)."),
    Bus2CompAttack => float("bus2_comp_attack", "Bus 2 Compressor Attack", "2Cmp Att", Unit::Seconds, (0.0001, 0.1, 0.005, 0.35), SMOOTH, "FX bus 2: attack time (Compress mode; the limiter's lookahead is fixed)."),
    Bus2CompRelease => float("bus2_comp_release", "Bus 2 Compressor Release", "2Cmp Rel", Unit::Seconds, (0.01, 1.0, 0.15, 0.35), SMOOTH, "FX bus 2: release time."),
    Bus2CompGain => float("bus2_comp_gain", "Bus 2 Compressor Gain", "2Cmp Gn", Unit::Db, (0.0, 36.0, 0.0, 1.0), SMOOTH, "FX bus 2: make-up gain in dB (after the compressor; drives into the limiter)."),
    Bus2CompMix => float("bus2_comp_mix", "Bus 2 Compressor Mix", "2Cmp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: dry/wet mix, wet by default, as on a return."),
    Bus2FltOn => boolean("bus2_flt_on", "Bus 2 Filter On", "2FFl On", false, "FX bus 2: enable the filter module (every voice-filter type on the summed signal)."),
    Bus2FltType => choice("bus2_flt_type", "Bus 2 Filter Type", "2FFl Typ", FILTER_TYPE_OPTIONS, 1, "FX bus 2: filter module algorithm (same list as the voice filters)."),
    Bus2FltCutoff => float("bus2_flt_cutoff", "Bus 2 Filter Cutoff", "2FFl Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 2: filter module cutoff frequency (before keytrack)."),
    Bus2FltRes => float("bus2_flt_res", "Bus 2 Filter Resonance", "2FFl Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 2: filter module resonance."),
    Bus2FltDrive => float("bus2_flt_drive", "Bus 2 Filter Drive", "2FFl Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: filter module pre-filter drive (0..24 dB)."),
    Bus2FltKeytrk => float("bus2_flt_keytrk", "Bus 2 Filter Keytrack", "2FFl Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus2FltMix => float("bus2_flt_mix", "Bus 2 Filter Mix", "2FFl Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: filter module dry/wet mix, wet by default, as on a return."),
    Bus2DistShape => choice("bus2_dist_shape", "Bus 2 Distortion Shape", "2Dst Shp", FX_DIST_SHAPE_OPTIONS, 0, "FX bus 2: extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    Bus2DistBias => float("bus2_dist_bias", "Bus 2 Distortion Bias", "2Dst Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: dC bias before the shaper (asymmetry; the offset is removed after)."),
    Bus2DistFlt => choice("bus2_dist_flt", "Bus 2 Distortion Filter", "2Dst Flt", FX_DIST_FILTER_OPTIONS, 0, "FX bus 2: distortion filter position: off, before the drive or after the shaper."),
    Bus2DistFltMorph => float("bus2_dist_flt_morph", "Bus 2 Distortion Filter Morph", "2Dst FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: distortion filter response: low-pass → band-pass → high-pass."),
    Bus2DistFltFreq => float("bus2_dist_flt_freq", "Bus 2 Distortion Filter Freq", "2Dst FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 2: distortion filter cutoff (before keytrack)."),
    Bus2DistFltRes => float("bus2_dist_flt_res", "Bus 2 Distortion Filter Resonance", "2Dst FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 2: distortion filter resonance (Q 0.5 … 10)."),
    Bus2DistFltKeytrk => float("bus2_dist_flt_keytrk", "Bus 2 Distortion Filter Keytrack", "2Dst FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus2FltGain => float("bus2_flt_gain", "Bus 2 Filter Gain", "2FFl Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    Bus2FltPair => choice("bus2_flt_pair", "Bus 2 Filter Dual Pair", "2FFl Pr", DUAL_PAIR_OPTIONS, 0, "FX bus 2: filter module Dual type: responses of the two serial SVF stages."),
    Bus2FltOffset => float("bus2_flt_offset", "Bus 2 Filter Dual Offset", "2FFl Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "FX bus 2: filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    Bus2DistLevel => float("bus2_dist_level", "Bus 2 Distortion Level", "2Dst Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Distortion output level after its mix (dB)."),
    Bus2MbLevel => float("bus2_mb_level", "Bus 2 Multiband Level", "2MB Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Multiband output level after its mix (dB)."),
    Bus2EqLevel => float("bus2_eq_level", "Bus 2 EQ Level", "2EQ Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: EQ output level after its mix (dB)."),
    Bus2ChrLevel => float("bus2_chr_level", "Bus 2 Chorus Level", "2Chr Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Chorus output level after its mix (dB)."),
    Bus2FlgLevel => float("bus2_flg_level", "Bus 2 Flanger Level", "2Flg Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Flanger output level after its mix (dB)."),
    Bus2PhsLevel => float("bus2_phs_level", "Bus 2 Phaser Level", "2Phs Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Phaser output level after its mix (dB)."),
    Bus2DlyLevel => float("bus2_dly_level", "Bus 2 Delay Level", "2Dly Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Delay output level after its mix (dB)."),
    Bus2RevLevel => float("bus2_rev_level", "Bus 2 Reverb Level", "2Rev Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Reverb output level after its mix (dB)."),
    Bus2ConvLevel => float("bus2_conv_level", "Bus 2 Convolve Level", "2Cnv Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Convolve output level after its mix (dB)."),
    Bus2FshLevel => float("bus2_fsh_level", "Bus 2 Freq Shift Level", "2FSh Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Freq Shift output level after its mix (dB)."),
    Bus2UtilLevel => float("bus2_util_level", "Bus 2 Utility Level", "2Utl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Utility output level after its mix (dB)."),
    Bus2SplitLevel => float("bus2_split_level", "Bus 2 Splitter Level", "2Spl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Splitter output level after its mix (dB)."),
    Bus2HypLevel => float("bus2_hyp_level", "Bus 2 Hyper/Dim Level", "2Hyp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Hyper/Dim output level after its mix (dB)."),
    Bus2CompLevel => float("bus2_comp_level", "Bus 2 Compressor Level", "2Cmp Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Compressor output level after its mix (dB)."),
    Bus2FltLevel => float("bus2_flt_level", "Bus 2 Filter Level", "2FFl Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Filter output level after its mix (dB)."),
    Bus2ChrSync => boolean("bus2_chr_sync", "Bus 2 Chorus Sync", "2Chr Snc", false, "FX bus 2: sync the Chorus LFO rate to host tempo."),
    Bus2ChrDiv => choice("bus2_chr_div", "Bus 2 Chorus Div", "2Chr Div", LFO_DIV_OPTIONS, 8, "FX bus 2: tempo-synced Chorus LFO division (one cycle per division)."),
    Bus2FlgSync => boolean("bus2_flg_sync", "Bus 2 Flanger Sync", "2Flg Snc", false, "FX bus 2: sync the Flanger LFO rate to host tempo."),
    Bus2FlgDiv => choice("bus2_flg_div", "Bus 2 Flanger Div", "2Flg Div", LFO_DIV_OPTIONS, 8, "FX bus 2: tempo-synced Flanger LFO division (one cycle per division)."),
    Bus2PhsSync => boolean("bus2_phs_sync", "Bus 2 Phaser Sync", "2Phs Snc", false, "FX bus 2: sync the Phaser LFO rate to host tempo."),
    Bus2PhsDiv => choice("bus2_phs_div", "Bus 2 Phaser Div", "2Phs Div", LFO_DIV_OPTIONS, 8, "FX bus 2: tempo-synced Phaser LFO division (one cycle per division)."),
    Bus2SplitFreq2 => float("bus2_split_freq2", "Bus 2 Splitter Freq 2", "2Spl F2", Unit::FreqHz, (120.0, 16_000.0, 2_500.0, 0.3), SMOOTH, "FX bus 2: second crossover frequency (Mid/High) in Low/Mid/High split mode."),
    Bus2SplitC => float("bus2_split_c", "Bus 2 Splitter Lane C", "2Spl C", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: lane C gain in dB (Low/Mid/High split mode)."),
    Bus2SplitBypA => boolean("bus2_split_byp_a", "Bus 2 Splitter Bypass A", "2Spl ByA", false, "FX bus 2: bypass Splitter lane A: its band skips the modules assigned to it."),
    Bus2SplitBypB => boolean("bus2_split_byp_b", "Bus 2 Splitter Bypass B", "2Spl ByB", false, "FX bus 2: bypass Splitter lane B: its band skips the modules assigned to it."),
    Bus2SplitBypC => boolean("bus2_split_byp_c", "Bus 2 Splitter Bypass C", "2Spl ByC", false, "FX bus 2: bypass Splitter lane C: its band skips the modules assigned to it."),
    Bus2DistLane => choice("bus2_dist_lane", "Bus 2 Distortion Lane", "2Dst Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2MbLane => choice("bus2_mb_lane", "Bus 2 Multiband Lane", "2MB Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2EqLane => choice("bus2_eq_lane", "Bus 2 EQ Lane", "2EQ Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2ChrLane => choice("bus2_chr_lane", "Bus 2 Chorus Lane", "2Chr Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2FlgLane => choice("bus2_flg_lane", "Bus 2 Flanger Lane", "2Flg Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2PhsLane => choice("bus2_phs_lane", "Bus 2 Phaser Lane", "2Phs Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2DlyLane => choice("bus2_dly_lane", "Bus 2 Delay Lane", "2Dly Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2RevLane => choice("bus2_rev_lane", "Bus 2 Reverb Lane", "2Rev Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2ConvLane => choice("bus2_conv_lane", "Bus 2 Convolve Lane", "2Cnv Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Convolve runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2FshLane => choice("bus2_fsh_lane", "Bus 2 Freq Shifter Lane", "2Fsh Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2UtilLane => choice("bus2_util_lane", "Bus 2 Utility Lane", "2Utl Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2HypLane => choice("bus2_hyp_lane", "Bus 2 Hyper/Dim Lane", "2Hyp Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Hyper/Dim runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2FltLane => choice("bus2_flt_lane", "Bus 2 Filter Lane", "2FFl Ln", FX_LANE_OPTIONS, 0, "FX bus 2: splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2FlgStereo => float("bus2_flg_stereo", "Bus 2 Flanger Stereo", "2Flg St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus2PhsStereo => float("bus2_phs_stereo", "Bus 2 Phaser Stereo", "2Phs St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus2PhsPoles => choice("bus2_phs_poles", "Bus 2 Phaser Poles", "2Phs Pl", PHASER_POLES_OPTIONS, 3, "FX bus 2: Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    Bus2PhsDepth2 => float("bus2_phs_depth2", "Bus 2 Phaser Depth 2", "2Phs D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    Bus2ChrDelay2 => float("bus2_chr_delay2", "Bus 2 Chorus Delay 2", "2Chr D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "FX bus 2: Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    Bus2ChrLpf => float("bus2_chr_lpf", "Bus 2 Chorus LPF", "2Chr LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus2ChrHpf => float("bus2_chr_hpf", "Bus 2 Chorus HPF", "2Chr HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus2RevType => choice("bus2_rev_type", "Bus 2 Reverb Type", "2Rev Typ", REVERB_TYPE_OPTIONS, 0, "FX bus 2: Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    Bus2RevSpin => float("bus2_rev_spin", "Bus 2 Reverb Spin", "2Rev Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: Reverb tail modulation (50 % = the model's own, 0 = none)."),
    Bus2RevDiff => float("bus2_rev_diff", "Bus 2 Reverb Diffusion", "2Rev Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: Reverb input diffusion (50 % = the model's own)."),
    Bus2RevLoCut => float("bus2_rev_locut", "Bus 2 Reverb Low Cut", "2Rev LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus2RevHiCut => float("bus2_rev_hicut", "Bus 2 Reverb High Cut", "2Rev HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus2RevWidth => float("bus2_rev_width", "Bus 2 Reverb Width", "2Rev Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    Bus2UtilInvL => boolean("bus2_util_inv_l", "Bus 2 Utility Invert L", "2Utl InL", false, "FX bus 2: Utility: invert the polarity of the left channel."),
    Bus2UtilInvR => boolean("bus2_util_inv_r", "Bus 2 Utility Invert R", "2Utl InR", false, "FX bus 2: Utility: invert the polarity of the right channel."),
    Bus2UtilHpf => float("bus2_util_hpf", "Bus 2 Utility HPF", "2Utl HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: Utility high-pass (12 dB/oct). Off at 20 Hz."),
    Bus2UtilLpf => float("bus2_util_lpf", "Bus 2 Utility LPF", "2Utl LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: Utility low-pass (12 dB/oct). Off at 20 kHz."),
    Bus2UtilPan => float("bus2_util_pan", "Bus 2 Utility Pan", "2Utl Pan", Unit::Pan, PAN, SMOOTH, "FX bus 2: Utility balance: turns the opposite channel down."),
    Bus2EqLoType => choice("bus2_eq_lo_type", "Bus 2 EQ Low Type", "2EQ LoT", EQ_LO_TYPE_OPTIONS, 0, "FX bus 2: EQ low band type: shelf, peak or high-pass (gain ignored)."),
    Bus2EqLoQ => float("bus2_eq_lo_q", "Bus 2 EQ Low Q", "2EQ LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 2: EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus2EqM1Q => float("bus2_eq_m1_q", "Bus 2 EQ Mid 1 Q", "2EQ M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: EQ mid 1 peak Q."),
    Bus2EqM2Q => float("bus2_eq_m2_q", "Bus 2 EQ Mid 2 Q", "2EQ M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: EQ mid 2 peak Q."),
    Bus2EqHiType => choice("bus2_eq_hi_type", "Bus 2 EQ High Type", "2EQ HiT", EQ_HI_TYPE_OPTIONS, 0, "FX bus 2: EQ high band type: shelf, peak or low-pass (gain ignored)."),
    Bus2EqHiQ => float("bus2_eq_hi_q", "Bus 2 EQ High Q", "2EQ HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 2: EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus2DlyLink => boolean("bus2_dly_link", "Bus 2 Delay Link", "2Dly Lnk", true, "FX bus 2: Delay: the right time follows the left (Offset R is ignored)."),
    Bus2DlyOffL => float("bus2_dly_off_l", "Bus 2 Delay Offset L", "2Dly OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: Delay left time scale (x0.5..x2 of the time or division)."),
    Bus2DlyOffR => float("bus2_dly_off_r", "Bus 2 Delay Offset R", "2Dly OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: Delay right time scale (x0.5..x2) while Link is off."),
    Bus2DlyBp => boolean("bus2_dly_bp", "Bus 2 Delay Band-pass", "2Dly BP", false, "FX bus 2: Delay: band-pass the repeats inside the loop."),
    Bus2DlyBpFreq => float("bus2_dly_bp_freq", "Bus 2 Delay BP Freq", "2Dly BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "FX bus 2: Delay band-pass centre frequency."),
    Bus2DlyBpQ => float("bus2_dly_bp_q", "Bus 2 Delay BP Q", "2Dly BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: Delay band-pass Q (low = wide)."),
    Bus2FshDir => choice("bus2_fsh_dir", "Bus 2 Freq Shift Direction", "2FSh Dir", FSH_DIR_OPTIONS, 0, "FX bus 2: Frequency shifter stereo: both channels the same way, or the right one opposite."),
    Bus2FshBal => float("bus2_fsh_bal", "Bus 2 Freq Shift Balance", "2FSh Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    Bus2FshDelay => float("bus2_fsh_delay", "Bus 2 Freq Shift Delay", "2FSh Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "FX bus 2: Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    Bus2FshSync => boolean("bus2_fsh_sync", "Bus 2 Freq Shift Delay Sync", "2FSh Snc", false, "FX bus 2: Sync the frequency shifter delay to host tempo."),
    Bus2FshDiv => choice("bus2_fsh_div", "Bus 2 Freq Shift Delay Div", "2FSh Div", LFO_DIV_OPTIONS, 8, "FX bus 2: Tempo-synced frequency shifter delay (up to 1 s)."),
    Bus2FshBlur => float("bus2_fsh_blur", "Bus 2 Freq Shift Blur", "2FSh Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: Frequency shifter wow on the feedback delay (up to 8 ms)."),
    Bus2FshRetrig => boolean("bus2_fsh_retrig", "Bus 2 Freq Shift Retrig", "2FSh Rtg", false, "FX bus 2: Restart the frequency shifter oscillator on each note."),
    Bus2ConvPre => float("bus2_conv_pre", "Bus 2 Convolve Pre-Delay", "2Cnv Pre", Unit::Seconds, (0.0, 0.25, 0.0, 0.5), SMOOTH, "FX bus 2: Convolve pre-delay before the impulse response."),
    Bus2ConvAttack => float("bus2_conv_attack", "Bus 2 Convolve Attack", "2Cnv Atk", Unit::Seconds, (0.0, 1.0, 0.0, 0.5), SMOOTH, "FX bus 2: Convolve fade-in of the impulse response."),
    Bus2ConvDecay => float("bus2_conv_decay", "Bus 2 Convolve Decay", "2Cnv Dcy", Unit::Percent, (0.05, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: Convolve fade-out of the impulse response (100 % = no fade)."),
    Bus2ConvDamp => float("bus2_conv_damp", "Bus 2 Convolve Damp", "2Cnv Dmp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: Convolve: how much faster the highs die away along the impulse response."),
    Bus2ConvGain => float("bus2_conv_gain", "Bus 2 Convolve IR Gain", "2Cnv Gn", Unit::Db, (-24.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: Convolve impulse response gain in dB."),
    Bus2SendOsc1 => float("bus2_send_osc1", "Bus 2 Send Osc 1", "O1>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 1 send level into FX bus 2 (post level and pan, before the filters)."),
    Bus2SendOsc2 => float("bus2_send_osc2", "Bus 2 Send Osc 2", "O2>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 2 send level into FX bus 2 (post level and pan, before the filters)."),
    Bus2SendOsc3 => float("bus2_send_osc3", "Bus 2 Send Osc 3", "O3>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Osc 3 send level into FX bus 2 (post level and pan, before the filters)."),
    Bus2SendSub => float("bus2_send_sub", "Bus 2 Send Sub", "Sub>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Sub send level into FX bus 2 (post level and pan, before the filters)."),
    Bus2SendNoise => float("bus2_send_noise", "Bus 2 Send Noise", "Nse>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Noise send level into FX bus 2 (post level and pan, before the filters)."),
    Bus2Level => float("bus2_level", "Bus 2 Level", "B2 Lvl", Unit::Gain, (0.0, 2.0, 1.0, 1.0 / 3.0), SMOOTH, "FX bus 2 return level into the output, after the main rack."),

    // Filter slopes (appended).
    Flt1Slope => choice("flt1_slope", "Filter 1 Slope", "F1 Slp", FILTER_SLOPE_OPTIONS, 0,
        "Filter 1 slope: Native keeps the type's own; 6/12/18/24 dB re-voice the ladder and SVF low/high-pass (band, notch and peak only have 24)."),
    Flt2Slope => choice("flt2_slope", "Filter 2 Slope", "F2 Slp", FILTER_SLOPE_OPTIONS, 0,
        "Filter 2 slope: Native keeps the type's own; 6/12/18/24 dB re-voice the ladder and SVF low/high-pass (band, notch and peak only have 24)."),
    // Filter FAT (appended).
    Flt1Fat => float("flt1_fat", "Filter 1 Fat", "F1 Fat", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 1 fat: saturation inside the resonance loop of the ladder and SVF types; tames the resonance and thickens it with harmonics."),
    Flt2Fat => float("flt2_fat", "Filter 2 Fat", "F2 Fat", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 2 fat: saturation inside the resonance loop of the ladder and SVF types; tames the resonance and thickens it with harmonics."),
    // Shelf / bell gain (appended, #60).
    Flt1Gain => float("flt1_gain", "Filter 1 Gain", "F1 Gain", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 1 gain of the Low Shelf, High Shelf and Bell types (no effect on the other types)."),
    Flt2Gain => float("flt2_gain", "Filter 2 Gain", "F2 Gain", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 2 gain of the Low Shelf, High Shelf and Bell types (no effect on the other types)."),
    // Dual SVF (appended, #61).
    Flt1Pair => choice("flt1_pair", "Filter 1 Dual Pair", "F1 Pair", DUAL_PAIR_OPTIONS, 0,
        "Filter 1 Dual type: responses of the two serial SVF stages (Lo low-pass, Hi high-pass, Bd band-pass, Pk peak, Nt notch)."),
    Flt2Pair => choice("flt2_pair", "Filter 2 Dual Pair", "F2 Pair", DUAL_PAIR_OPTIONS, 0,
        "Filter 2 Dual type: responses of the two serial SVF stages (Lo low-pass, Hi high-pass, Bd band-pass, Pk peak, Nt notch)."),
    Flt1Offset => float("flt1_offset", "Filter 1 Dual Offset", "F1 Ofs", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH,
        "Filter 1 Dual type: cutoff of the second stage in semitones from the cutoff (no effect on the other types)."),
    Flt2Offset => float("flt2_offset", "Filter 2 Dual Offset", "F2 Ofs", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH,
        "Filter 2 Dual type: cutoff of the second stage in semitones from the cutoff (no effect on the other types)."),
    SubShapeX => choice("sub_shape_x", "Sub Shape Extended", "Sub ShpX", SUB_SHAPE_X_OPTIONS, 0,
        "Extra sub waveforms. Classic plays Sub Shape; the others replace it."),
    SubOctShift => int("sub_oct_shift", "Sub Octave Shift", "Sub OctS", Unit::Octaves, (-3, 5, 0),
        "Octaves added to Sub Octave (total -4..+4 octaves from the pitch source)."),
    SubCoarse => float("sub_coarse", "Sub Coarse", "Sub Crs", Unit::FloatSemitones, (-24.0, 24.0, 0.0, 1.0), SMOOTH,
        "Continuous sub transpose in semitones (modulatable)."),
    SubTrack => choice("sub_track", "Sub Pitch Source", "Sub Trk", SUB_TRACK_OPTIONS, 0,
        "What the sub follows: Osc 1 (its octave, semi, fine and pitch modulation) or the played note."),
    SubPhase => float("sub_phase", "Sub Phase", "Sub Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Sub start phase at note-on (Retrigger mode)."),
    SubPhaseMode => choice("sub_phase_mode", "Sub Phase Mode", "Sub PhM", SUB_PHASE_MODE_OPTIONS, 0,
        "Sub phase at a new voice: Retrigger (Sub Phase), Contiguous (takes the newest note's phase, held where that note ended) or Random."),
    // FX bus routing + Direct Out (appended, #68).
    DirectOut => boolean("direct_out", "Direct Out", "Dir Out", false,
        "Sources routed to Direct skip the FX rack too (not only the filters); they join the output after the main rack."),
    Bus1SendFlt1 => float("bus1_send_flt1", "Bus 1 Send Filter 1", "F1>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Filter 1 output send level into FX bus 1 (post filter, while Filter 1 runs)."),
    Bus1SendFlt2 => float("bus1_send_flt2", "Bus 1 Send Filter 2", "F2>B1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Filter 2 output send level into FX bus 1 (post filter, while Filter 2 runs)."),
    Bus1Out => choice("bus1_out", "Bus 1 Output", "B1 Out", BUS_OUT_OPTIONS, 0, "Where FX bus 1 returns: Out (after the main rack), Main FX (into the main rack) or Other Bus (into bus 2; when both buses point at each other, bus 1 returns to Out)."),
    Bus2SendFlt1 => float("bus2_send_flt1", "Bus 2 Send Filter 1", "F1>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Filter 1 output send level into FX bus 2 (post filter, while Filter 1 runs)."),
    Bus2SendFlt2 => float("bus2_send_flt2", "Bus 2 Send Filter 2", "F2>B2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Filter 2 output send level into FX bus 2 (post filter, while Filter 2 runs)."),
    Bus2Out => choice("bus2_out", "Bus 2 Output", "B2 Out", BUS_OUT_OPTIONS, 0, "Where FX bus 2 returns: Out (after the main rack), Main FX (into the main rack) or Other Bus (into bus 1; when both buses point at each other, bus 1 returns to Out)."),
    // Second instances of 11 FX types (#71), main rack then bus 1 and bus 2: same ranges and
    // defaults as the first instance; `fx_order` names them "<module>2".
    FxDist2On => boolean("fx_dist2_on", "FX Distortion 2 On", "Dst2 On", false, "Second instance: Enable FX Distortion."),
    FxDist2Mode => choice("fx_dist2_mode", "FX Distortion 2 Mode", "Dst2 Mod", FX_DIST_OPTIONS, 0, "Second instance: Distortion waveshaper algorithm (ADAA)."),
    FxDist2Drive => float("fx_dist2_drive", "FX Distortion 2 Drive", "Dst2 Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "Second instance: Distortion input drive in dB."),
    FxDist2Tone => float("fx_dist2_tone", "FX Distortion 2 Tone", "Dst2 Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "Second instance: Distortion post-shaper lowpass cutoff."),
    FxDist2Mix => float("fx_dist2_mix", "FX Distortion 2 Mix", "Dst2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Distortion dry/wet mix."),
    FxMb2On => boolean("fx_mb2_on", "FX Multiband 2 On", "MB2 On", false, "Second instance: Enable 3-band OTT multiband compressor (voiced after the classic OTT preset)."),
    FxMb2Amt => float("fx_mb2_amt", "FX Multiband 2 Amount", "MB2 Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Upward/downward multiband compression depth."),
    FxMb2Time => float("fx_mb2_time", "FX Multiband 2 Time", "MB2 Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "Second instance: Attack/release time multiplier."),
    FxMb2Low => float("fx_mb2_low", "FX Multiband 2 Low", "MB2 Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Low band post-gain in dB."),
    FxMb2Mid => float("fx_mb2_mid", "FX Multiband 2 Mid", "MB2 Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Mid band post-gain in dB."),
    FxMb2High => float("fx_mb2_high", "FX Multiband 2 High", "MB2 Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: High band post-gain in dB."),
    FxMb2Mix => float("fx_mb2_mix", "FX Multiband 2 Mix", "MB2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Multiband compressor dry/wet mix."),
    FxMb2Up => float("fx_mb2_up", "FX Multiband 2 Upward", "MB2 Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Upward compression amount (lifts quiet parts), scaled by Amount."),
    FxMb2Down => float("fx_mb2_down", "FX Multiband 2 Downward", "MB2 Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Downward compression amount (pushes loud parts down), scaled by Amount."),
    FxMb2In => float("fx_mb2_in", "FX Multiband 2 In Gain", "MB2 In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Second instance: Input gain in dB before the bands are compressed (drives them harder)."),
    FxMb2Out => float("fx_mb2_out", "FX Multiband 2 Out Gain", "MB2 Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Second instance: Output gain in dB after the bands are summed."),
    FxEq2On => boolean("fx_eq2_on", "FX EQ 2 On", "EQ2 On", false, "Second instance: Enable 4-band parametric EQ."),
    FxEq2LoFreq => float("fx_eq2_lo_freq", "FX EQ 2 Low Freq", "EQ2 LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "Second instance: EQ low band frequency."),
    FxEq2LoGain => float("fx_eq2_lo_gain", "FX EQ 2 Low Gain", "EQ2 LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "Second instance: EQ low band gain in dB (ignored in high-pass mode)."),
    FxEq2M1Freq => float("fx_eq2_m1_freq", "FX EQ 2 Mid 1 Freq", "EQ2 M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "Second instance: EQ mid 1 peak frequency."),
    FxEq2M1Gain => float("fx_eq2_m1_gain", "FX EQ 2 Mid 1 Gain", "EQ2 M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "Second instance: EQ mid 1 peak gain in dB."),
    FxEq2M2Freq => float("fx_eq2_m2_freq", "FX EQ 2 Mid 2 Freq", "EQ2 M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "Second instance: EQ mid 2 peak frequency."),
    FxEq2M2Gain => float("fx_eq2_m2_gain", "FX EQ 2 Mid 2 Gain", "EQ2 M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "Second instance: EQ mid 2 peak gain in dB."),
    FxEq2HiFreq => float("fx_eq2_hi_freq", "FX EQ 2 High Freq", "EQ2 HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "Second instance: EQ high band frequency."),
    FxEq2HiGain => float("fx_eq2_hi_gain", "FX EQ 2 High Gain", "EQ2 HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "Second instance: EQ high band gain in dB (ignored in low-pass mode)."),
    FxEq2Mix => float("fx_eq2_mix", "FX EQ 2 Mix", "EQ2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: EQ dry/wet mix."),
    FxChr2On => boolean("fx_chr2_on", "FX Chorus 2 On", "Chr2 On", false, "Second instance: Enable stereo Chorus."),
    FxChr2Rate => float("fx_chr2_rate", "FX Chorus 2 Rate", "Chr2 Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "Second instance: Chorus LFO rate in Hz."),
    FxChr2Depth => float("fx_chr2_depth", "FX Chorus 2 Depth", "Chr2 Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "Second instance: Chorus modulation depth."),
    FxChr2Delay => float("fx_chr2_delay", "FX Chorus 2 Delay", "Chr2 Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "Second instance: Chorus base delay time."),
    FxChr2Fb => float("fx_chr2_fb", "FX Chorus 2 Feedback", "Chr2 Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "Second instance: Chorus feedback amount."),
    FxChr2Mix => float("fx_chr2_mix", "FX Chorus 2 Mix", "Chr2 Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Chorus dry/wet mix."),
    FxFlg2On => boolean("fx_flg2_on", "FX Flanger 2 On", "Flg2 On", false, "Second instance: Enable stereo Flanger."),
    FxFlg2Rate => float("fx_flg2_rate", "FX Flanger 2 Rate", "Flg2 Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "Second instance: Flanger LFO rate in Hz."),
    FxFlg2Depth => float("fx_flg2_depth", "FX Flanger 2 Depth", "Flg2 Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "Second instance: Flanger modulation depth."),
    FxFlg2Fb => float("fx_flg2_fb", "FX Flanger 2 Feedback", "Flg2 Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "Second instance: Flanger feedback amount."),
    FxFlg2Mix => float("fx_flg2_mix", "FX Flanger 2 Mix", "Flg2 Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Flanger dry/wet mix."),
    FxPhs2On => boolean("fx_phs2_on", "FX Phaser 2 On", "Phs2 On", false, "Second instance: Enable 8-stage stereo Phaser."),
    FxPhs2Rate => float("fx_phs2_rate", "FX Phaser 2 Rate", "Phs2 Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "Second instance: Phaser LFO rate in Hz."),
    FxPhs2Depth => float("fx_phs2_depth", "FX Phaser 2 Depth", "Phs2 Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "Second instance: Phaser sweep depth."),
    FxPhs2Freq => float("fx_phs2_freq", "FX Phaser 2 Freq", "Phs2 Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "Second instance: Phaser center notch frequency."),
    FxPhs2Fb => float("fx_phs2_fb", "FX Phaser 2 Feedback", "Phs2 Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "Second instance: Phaser feedback amount."),
    FxPhs2Mix => float("fx_phs2_mix", "FX Phaser 2 Mix", "Phs2 Mix", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Phaser dry/wet mix."),
    FxDly2On => boolean("fx_dly2_on", "FX Delay 2 On", "Dly2 On", false, "Second instance: Enable stereo/ping-pong/tape Delay."),
    FxDly2Mode => choice("fx_dly2_mode", "FX Delay 2 Mode", "Dly2 Mod", FX_DELAY_OPTIONS, 0, "Second instance: Delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    FxDly2Sync => boolean("fx_dly2_sync", "FX Delay 2 Sync", "Dly2 Snc", true, "Second instance: Sync delay time to host tempo."),
    FxDly2Time => float("fx_dly2_time", "FX Delay 2 Time", "Dly2 Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "Second instance: Free delay time in seconds."),
    FxDly2Div => choice("fx_dly2_div", "FX Delay 2 Div", "Dly2 Div", LFO_DIV_OPTIONS, 6, "Second instance: Tempo-synced delay musical division."),
    FxDly2Fb => float("fx_dly2_fb", "FX Delay 2 Feedback", "Dly2 Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "Second instance: Delay feedback amount."),
    FxDly2Damp => float("fx_dly2_damp", "FX Delay 2 Damp", "Dly2 Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "Second instance: Delay feedback lowpass cutoff."),
    FxDly2Mix => float("fx_dly2_mix", "FX Delay 2 Mix", "Dly2 Mix", Unit::Percent, (0.0, 1.0, 0.35, 1.0), SMOOTH, "Second instance: Delay dry/wet mix."),
    FxRev2On => boolean("fx_rev2_on", "FX Reverb 2 On", "Rev2 On", false, "Second instance: Enable algorithmic stereo Reverb."),
    FxRev2Size => float("fx_rev2_size", "FX Reverb 2 Size", "Rev2 Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "Second instance: Reverb room size."),
    FxRev2Decay => float("fx_rev2_decay", "FX Reverb 2 Decay", "Rev2 Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "Second instance: Reverb RT60 decay time in seconds."),
    FxRev2Damp => float("fx_rev2_damp", "FX Reverb 2 Damp", "Rev2 Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "Second instance: Reverb high-frequency damping cutoff."),
    FxRev2Pre => float("fx_rev2_pre", "FX Reverb 2 Pre-Delay", "Rev2 Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "Second instance: Reverb pre-delay in seconds."),
    FxRev2Mix => float("fx_rev2_mix", "FX Reverb 2 Mix", "Rev2 Mix", Unit::Percent, (0.0, 1.0, 0.3, 1.0), SMOOTH, "Second instance: Reverb dry/wet mix."),
    FxFsh2On => boolean("fx_fsh2_on", "FX Freq Shift 2 On", "FSh2 On", false, "Second instance: Enable Hilbert frequency shifter."),
    FxFsh2Hz => float("fx_fsh2_hz", "FX Freq Shift 2 Hz", "FSh2 Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "Second instance: Coarse frequency shift in Hz (positive moves the spectrum down; Balance 100 % mirrors it)."),
    FxFsh2Fine => float("fx_fsh2_fine", "FX Freq Shift 2 Fine", "FSh2 Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "Second instance: Fine frequency shift in Hz."),
    FxFsh2Fb => float("fx_fsh2_fb", "FX Freq Shift 2 Feedback", "FSh2 Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "Second instance: Frequency shifter feedback."),
    FxFsh2Mix => float("fx_fsh2_mix", "FX Freq Shift 2 Mix", "FSh2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Frequency shifter dry/wet mix."),
    FxUtil2On => boolean("fx_util2_on", "FX Utility 2 On", "Utl2 On", false, "Second instance: Enable stereo Utility."),
    FxUtil2Gain => float("fx_util2_gain", "FX Utility 2 Gain", "Utl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Second instance: Utility gain in dB."),
    FxUtil2Width => float("fx_util2_width", "FX Utility 2 Width", "Utl2 Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "Second instance: Utility stereo width (0% mono, 100% normal, 200% wide)."),
    FxUtil2Mono => float("fx_util2_mono", "FX Utility 2 Mono Bass", "Utl2 Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "Second instance: High-pass Side channel below this frequency (0 = off)."),
    FxUtil2Mix => float("fx_util2_mix", "FX Utility 2 Mix", "Utl2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Utility dry/wet mix."),
    FxFlt2On => boolean("fx_flt2_on", "FX Filter 2 On", "FFl2 On", false, "Second instance: Enable the filter module (every voice-filter type on the summed signal)."),
    FxFlt2Type => choice("fx_flt2_type", "FX Filter 2 Type", "FFl2 Typ", FILTER_TYPE_OPTIONS, 1, "Second instance: Filter module algorithm (same list as the voice filters)."),
    FxFlt2Cutoff => float("fx_flt2_cutoff", "FX Filter 2 Cutoff", "FFl2 Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Second instance: Filter module cutoff frequency (before keytrack)."),
    FxFlt2Res => float("fx_flt2_res", "FX Filter 2 Resonance", "FFl2 Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "Second instance: Filter module resonance."),
    FxFlt2Drive => float("fx_flt2_drive", "FX Filter 2 Drive", "FFl2 Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "Second instance: Filter module pre-filter drive (0..24 dB)."),
    FxFlt2Keytrk => float("fx_flt2_keytrk", "FX Filter 2 Keytrack", "FFl2 Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    FxFlt2Mix => float("fx_flt2_mix", "FX Filter 2 Mix", "FFl2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Second instance: Filter module dry/wet mix."),
    FxDist2Shape => choice("fx_dist2_shape", "FX Distortion 2 Shape", "Dst2 Shp", FX_DIST_SHAPE_OPTIONS, 0, "Second instance: Extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    FxDist2Bias => float("fx_dist2_bias", "FX Distortion 2 Bias", "Dst2 Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: DC bias before the shaper (asymmetry; the offset is removed after)."),
    FxDist2Flt => choice("fx_dist2_flt", "FX Distortion 2 Filter", "Dst2 Flt", FX_DIST_FILTER_OPTIONS, 0, "Second instance: Distortion filter position: off, before the drive or after the shaper."),
    FxDist2FltMorph => float("fx_dist2_flt_morph", "FX Distortion 2 Filter Morph", "Dst2 FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Distortion filter response: low-pass → band-pass → high-pass."),
    FxDist2FltFreq => float("fx_dist2_flt_freq", "FX Distortion 2 Filter Freq", "Dst2 FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Second instance: Distortion filter cutoff (before keytrack)."),
    FxDist2FltRes => float("fx_dist2_flt_res", "FX Distortion 2 Filter Resonance", "Dst2 FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "Second instance: Distortion filter resonance (Q 0.5 … 10)."),
    FxDist2FltKeytrk => float("fx_dist2_flt_keytrk", "FX Distortion 2 Filter Keytrack", "Dst2 FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    FxFlt2Gain => float("fx_flt2_gain", "FX Filter 2 Gain", "FFl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "Second instance: Filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    FxFlt2Pair => choice("fx_flt2_pair", "FX Filter 2 Dual Pair", "FFl2 Pr", DUAL_PAIR_OPTIONS, 0, "Second instance: Filter module Dual type: responses of the two serial SVF stages."),
    FxFlt2Offset => float("fx_flt2_offset", "FX Filter 2 Dual Offset", "FFl2 Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "Second instance: Filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    FxDist2Level => float("fx_dist2_level", "FX Distortion 2 Level", "Dst2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Distortion output level after its mix (dB)."),
    FxMb2Level => float("fx_mb2_level", "FX Multiband 2 Level", "MB2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Multiband output level after its mix (dB)."),
    FxEq2Level => float("fx_eq2_level", "FX EQ 2 Level", "EQ2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: EQ output level after its mix (dB)."),
    FxChr2Level => float("fx_chr2_level", "FX Chorus 2 Level", "Chr2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Chorus output level after its mix (dB)."),
    FxFlg2Level => float("fx_flg2_level", "FX Flanger 2 Level", "Flg2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Flanger output level after its mix (dB)."),
    FxPhs2Level => float("fx_phs2_level", "FX Phaser 2 Level", "Phs2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Phaser output level after its mix (dB)."),
    FxDly2Level => float("fx_dly2_level", "FX Delay 2 Level", "Dly2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Delay output level after its mix (dB)."),
    FxRev2Level => float("fx_rev2_level", "FX Reverb 2 Level", "Rev2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Reverb output level after its mix (dB)."),
    FxFsh2Level => float("fx_fsh2_level", "FX Freq Shift 2 Level", "FSh2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Freq Shift output level after its mix (dB)."),
    FxUtil2Level => float("fx_util2_level", "FX Utility 2 Level", "Utl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Utility output level after its mix (dB)."),
    FxFlt2Level => float("fx_flt2_level", "FX Filter 2 Level", "FFl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Second instance: Filter output level after its mix (dB)."),
    FxChr2Sync => boolean("fx_chr2_sync", "FX Chorus 2 Sync", "Chr2 Snc", false, "Second instance: Sync the Chorus LFO rate to host tempo."),
    FxChr2Div => choice("fx_chr2_div", "FX Chorus 2 Div", "Chr2 Div", LFO_DIV_OPTIONS, 8, "Second instance: Tempo-synced Chorus LFO division (one cycle per division)."),
    FxFlg2Sync => boolean("fx_flg2_sync", "FX Flanger 2 Sync", "Flg2 Snc", false, "Second instance: Sync the Flanger LFO rate to host tempo."),
    FxFlg2Div => choice("fx_flg2_div", "FX Flanger 2 Div", "Flg2 Div", LFO_DIV_OPTIONS, 8, "Second instance: Tempo-synced Flanger LFO division (one cycle per division)."),
    FxPhs2Sync => boolean("fx_phs2_sync", "FX Phaser 2 Sync", "Phs2 Snc", false, "Second instance: Sync the Phaser LFO rate to host tempo."),
    FxPhs2Div => choice("fx_phs2_div", "FX Phaser 2 Div", "Phs2 Div", LFO_DIV_OPTIONS, 8, "Second instance: Tempo-synced Phaser LFO division (one cycle per division)."),
    FxDist2Lane => choice("fx_dist2_lane", "FX Distortion 2 Lane", "Dst2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxMb2Lane => choice("fx_mb2_lane", "FX Multiband 2 Lane", "MB2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxEq2Lane => choice("fx_eq2_lane", "FX EQ 2 Lane", "EQ2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxChr2Lane => choice("fx_chr2_lane", "FX Chorus 2 Lane", "Chr2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFlg2Lane => choice("fx_flg2_lane", "FX Flanger 2 Lane", "Flg2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxPhs2Lane => choice("fx_phs2_lane", "FX Phaser 2 Lane", "Phs2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxDly2Lane => choice("fx_dly2_lane", "FX Delay 2 Lane", "Dly2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxRev2Lane => choice("fx_rev2_lane", "FX Reverb 2 Lane", "Rev2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFsh2Lane => choice("fx_fsh2_lane", "FX Freq Shifter 2 Lane", "Fsh2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxUtil2Lane => choice("fx_util2_lane", "FX Utility 2 Lane", "Utl2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFlt2Lane => choice("fx_flt2_lane", "FX Filter 2 Lane", "FFl2 Ln", FX_LANE_OPTIONS, 0, "Second instance: Splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    FxFlg2Stereo => float("fx_flg2_stereo", "FX Flanger 2 Stereo", "Flg2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    FxPhs2Stereo => float("fx_phs2_stereo", "FX Phaser 2 Stereo", "Phs2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    FxPhs2Poles => choice("fx_phs2_poles", "FX Phaser 2 Poles", "Phs2 Pl", PHASER_POLES_OPTIONS, 3, "Second instance: Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    FxPhs2Depth2 => float("fx_phs2_depth2", "FX Phaser 2 Depth 2", "Phs2 D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    FxChr2Delay2 => float("fx_chr2_delay2", "FX Chorus 2 Delay 2", "Chr2 D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "Second instance: Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    FxChr2Lpf => float("fx_chr2_lpf", "FX Chorus 2 LPF", "Chr2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Second instance: Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    FxChr2Hpf => float("fx_chr2_hpf", "FX Chorus 2 HPF", "Chr2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Second instance: Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    FxRev2Type => choice("fx_rev2_type", "FX Reverb 2 Type", "Rev2 Typ", REVERB_TYPE_OPTIONS, 0, "Second instance: Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    FxRev2Spin => float("fx_rev2_spin", "FX Reverb 2 Spin", "Rev2 Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Reverb tail modulation (50 % = the model's own, 0 = none)."),
    FxRev2Diff => float("fx_rev2_diff", "FX Reverb 2 Diffusion", "Rev2 Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "Second instance: Reverb input diffusion (50 % = the model's own)."),
    FxRev2LoCut => float("fx_rev2_locut", "FX Reverb 2 Low Cut", "Rev2 LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Second instance: Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    FxRev2HiCut => float("fx_rev2_hicut", "FX Reverb 2 High Cut", "Rev2 HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Second instance: Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    FxRev2Width => float("fx_rev2_width", "FX Reverb 2 Width", "Rev2 Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "Second instance: Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    FxUtil2InvL => boolean("fx_util2_inv_l", "FX Utility 2 Invert L", "Utl2 InL", false, "Second instance: Utility: invert the polarity of the left channel."),
    FxUtil2InvR => boolean("fx_util2_inv_r", "FX Utility 2 Invert R", "Utl2 InR", false, "Second instance: Utility: invert the polarity of the right channel."),
    FxUtil2Hpf => float("fx_util2_hpf", "FX Utility 2 HPF", "Utl2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "Second instance: Utility high-pass (12 dB/oct). Off at 20 Hz."),
    FxUtil2Lpf => float("fx_util2_lpf", "FX Utility 2 LPF", "Utl2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "Second instance: Utility low-pass (12 dB/oct). Off at 20 kHz."),
    FxUtil2Pan => float("fx_util2_pan", "FX Utility 2 Pan", "Utl2 Pan", Unit::Pan, PAN, SMOOTH, "Second instance: Utility balance: turns the opposite channel down."),
    FxEq2LoType => choice("fx_eq2_lo_type", "FX EQ 2 Low Type", "EQ2 LoT", EQ_LO_TYPE_OPTIONS, 0, "Second instance: EQ low band type: shelf, peak or high-pass (gain ignored)."),
    FxEq2LoQ => float("fx_eq2_lo_q", "FX EQ 2 Low Q", "EQ2 LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "Second instance: EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    FxEq2M1Q => float("fx_eq2_m1_q", "FX EQ 2 Mid 1 Q", "EQ2 M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "Second instance: EQ mid 1 peak Q."),
    FxEq2M2Q => float("fx_eq2_m2_q", "FX EQ 2 Mid 2 Q", "EQ2 M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "Second instance: EQ mid 2 peak Q."),
    FxEq2HiType => choice("fx_eq2_hi_type", "FX EQ 2 High Type", "EQ2 HiT", EQ_HI_TYPE_OPTIONS, 0, "Second instance: EQ high band type: shelf, peak or low-pass (gain ignored)."),
    FxEq2HiQ => float("fx_eq2_hi_q", "FX EQ 2 High Q", "EQ2 HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "Second instance: EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    FxDly2Link => boolean("fx_dly2_link", "FX Delay 2 Link", "Dly2 Lnk", true, "Second instance: Delay: the right time follows the left (Offset R is ignored)."),
    FxDly2OffL => float("fx_dly2_off_l", "FX Delay 2 Offset L", "Dly2 OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "Second instance: Delay left time scale (x0.5..x2 of the time or division)."),
    FxDly2OffR => float("fx_dly2_off_r", "FX Delay 2 Offset R", "Dly2 OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "Second instance: Delay right time scale (x0.5..x2) while Link is off."),
    FxDly2Bp => boolean("fx_dly2_bp", "FX Delay 2 Band-pass", "Dly2 BP", false, "Second instance: Delay: band-pass the repeats inside the loop."),
    FxDly2BpFreq => float("fx_dly2_bp_freq", "FX Delay 2 BP Freq", "Dly2 BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "Second instance: Delay band-pass centre frequency."),
    FxDly2BpQ => float("fx_dly2_bp_q", "FX Delay 2 BP Q", "Dly2 BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "Second instance: Delay band-pass Q (low = wide)."),
    FxFsh2Dir => choice("fx_fsh2_dir", "FX Freq Shift 2 Direction", "FSh2 Dir", FSH_DIR_OPTIONS, 0, "Second instance: Frequency shifter stereo: both channels the same way, or the right one opposite."),
    FxFsh2Bal => float("fx_fsh2_bal", "FX Freq Shift 2 Balance", "FSh2 Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    FxFsh2Delay => float("fx_fsh2_delay", "FX Freq Shift 2 Delay", "FSh2 Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "Second instance: Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    FxFsh2Sync => boolean("fx_fsh2_sync", "FX Freq Shift 2 Delay Sync", "FSh2 Snc", false, "Second instance: Sync the frequency shifter delay to host tempo."),
    FxFsh2Div => choice("fx_fsh2_div", "FX Freq Shift 2 Delay Div", "FSh2 Div", LFO_DIV_OPTIONS, 8, "Second instance: Tempo-synced frequency shifter delay (up to 1 s)."),
    FxFsh2Blur => float("fx_fsh2_blur", "FX Freq Shift 2 Blur", "FSh2 Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Second instance: Frequency shifter wow on the feedback delay (up to 8 ms)."),
    FxFsh2Retrig => boolean("fx_fsh2_retrig", "FX Freq Shift 2 Retrig", "FSh2 Rtg", false, "Second instance: Restart the frequency shifter oscillator on each note."),
    Bus1Dist2On => boolean("bus1_dist2_on", "Bus 1 Distortion 2 On", "1Dst2 On", false, "FX bus 1: second instance: enable FX Distortion."),
    Bus1Dist2Mode => choice("bus1_dist2_mode", "Bus 1 Distortion 2 Mode", "1Dst2Mod", FX_DIST_OPTIONS, 0, "FX bus 1: second instance: distortion waveshaper algorithm (ADAA)."),
    Bus1Dist2Drive => float("bus1_dist2_drive", "Bus 1 Distortion 2 Drive", "1Dst2Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "FX bus 1: second instance: distortion input drive in dB."),
    Bus1Dist2Tone => float("bus1_dist2_tone", "Bus 1 Distortion 2 Tone", "1Dst2Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "FX bus 1: second instance: distortion post-shaper lowpass cutoff."),
    Bus1Dist2Mix => float("bus1_dist2_mix", "Bus 1 Distortion 2 Mix", "1Dst2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: distortion dry/wet mix."),
    Bus1Mb2On => boolean("bus1_mb2_on", "Bus 1 Multiband 2 On", "1MB2 On", false, "FX bus 1: second instance: enable 3-band OTT multiband compressor."),
    Bus1Mb2Amt => float("bus1_mb2_amt", "Bus 1 Multiband 2 Amount", "1MB2 Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: upward/downward multiband compression depth."),
    Bus1Mb2Time => float("bus1_mb2_time", "Bus 1 Multiband 2 Time", "1MB2Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "FX bus 1: second instance: attack/release time multiplier."),
    Bus1Mb2Low => float("bus1_mb2_low", "Bus 1 Multiband 2 Low", "1MB2 Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: low band post-gain in dB."),
    Bus1Mb2Mid => float("bus1_mb2_mid", "Bus 1 Multiband 2 Mid", "1MB2 Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: mid band post-gain in dB."),
    Bus1Mb2High => float("bus1_mb2_high", "Bus 1 Multiband 2 High", "1MB2 Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: high band post-gain in dB."),
    Bus1Mb2Mix => float("bus1_mb2_mix", "Bus 1 Multiband 2 Mix", "1MB2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: multiband compressor dry/wet mix."),
    Bus1Mb2Up => float("bus1_mb2_up", "Bus 1 Multiband 2 Upward", "1MB2 Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: upward compression amount (lifts quiet parts), scaled by Amount."),
    Bus1Mb2Down => float("bus1_mb2_down", "Bus 1 Multiband 2 Downward", "1MB2 Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: downward compression amount (pushes loud parts down), scaled by Amount."),
    Bus1Mb2In => float("bus1_mb2_in", "Bus 1 Multiband 2 In Gain", "1MB2 In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: input gain in dB before the bands are compressed (drives them harder)."),
    Bus1Mb2Out => float("bus1_mb2_out", "Bus 1 Multiband 2 Out Gain", "1MB2 Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: output gain in dB after the bands are summed."),
    Bus1Eq2On => boolean("bus1_eq2_on", "Bus 1 EQ 2 On", "1EQ2 On", false, "FX bus 1: second instance: enable 4-band parametric EQ."),
    Bus1Eq2LoFreq => float("bus1_eq2_lo_freq", "Bus 1 EQ 2 Low Freq", "1EQ2 LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ low shelf frequency."),
    Bus1Eq2LoGain => float("bus1_eq2_lo_gain", "Bus 1 EQ 2 Low Gain", "1EQ2 LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ low shelf gain in dB."),
    Bus1Eq2M1Freq => float("bus1_eq2_m1_freq", "Bus 1 EQ 2 Mid 1 Freq", "1EQ2 M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ mid 1 peak frequency."),
    Bus1Eq2M1Gain => float("bus1_eq2_m1_gain", "Bus 1 EQ 2 Mid 1 Gain", "1EQ2 M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ mid 1 peak gain in dB."),
    Bus1Eq2M2Freq => float("bus1_eq2_m2_freq", "Bus 1 EQ 2 Mid 2 Freq", "1EQ2 M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ mid 2 peak frequency."),
    Bus1Eq2M2Gain => float("bus1_eq2_m2_gain", "Bus 1 EQ 2 Mid 2 Gain", "1EQ2 M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ mid 2 peak gain in dB."),
    Bus1Eq2HiFreq => float("bus1_eq2_hi_freq", "Bus 1 EQ 2 High Freq", "1EQ2 HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ high shelf frequency."),
    Bus1Eq2HiGain => float("bus1_eq2_hi_gain", "Bus 1 EQ 2 High Gain", "1EQ2 HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ high shelf gain in dB."),
    Bus1Eq2Mix => float("bus1_eq2_mix", "Bus 1 EQ 2 Mix", "1EQ2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ dry/wet mix."),
    Bus1Chr2On => boolean("bus1_chr2_on", "Bus 1 Chorus 2 On", "1Chr2 On", false, "FX bus 1: second instance: enable stereo Chorus."),
    Bus1Chr2Rate => float("bus1_chr2_rate", "Bus 1 Chorus 2 Rate", "1Chr2 Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "FX bus 1: second instance: chorus LFO rate in Hz."),
    Bus1Chr2Depth => float("bus1_chr2_depth", "Bus 1 Chorus 2 Depth", "1Chr2 Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 1: second instance: chorus modulation depth."),
    Bus1Chr2Delay => float("bus1_chr2_delay", "Bus 1 Chorus 2 Delay", "1Chr2 Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "FX bus 1: second instance: chorus base delay time."),
    Bus1Chr2Fb => float("bus1_chr2_fb", "Bus 1 Chorus 2 Feedback", "1Chr2 Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "FX bus 1: second instance: chorus feedback amount."),
    Bus1Chr2Mix => float("bus1_chr2_mix", "Bus 1 Chorus 2 Mix", "1Chr2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: chorus dry/wet mix. Wet by default, as on a return."),
    Bus1Flg2On => boolean("bus1_flg2_on", "Bus 1 Flanger 2 On", "1Flg2 On", false, "FX bus 1: second instance: enable stereo Flanger."),
    Bus1Flg2Rate => float("bus1_flg2_rate", "Bus 1 Flanger 2 Rate", "1Flg2 Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "FX bus 1: second instance: flanger LFO rate in Hz."),
    Bus1Flg2Depth => float("bus1_flg2_depth", "Bus 1 Flanger 2 Depth", "1Flg2 Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "FX bus 1: second instance: flanger modulation depth."),
    Bus1Flg2Fb => float("bus1_flg2_fb", "Bus 1 Flanger 2 Feedback", "1Flg2 Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: flanger feedback amount."),
    Bus1Flg2Mix => float("bus1_flg2_mix", "Bus 1 Flanger 2 Mix", "1Flg2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: flanger dry/wet mix. Wet by default, as on a return."),
    Bus1Phs2On => boolean("bus1_phs2_on", "Bus 1 Phaser 2 On", "1Phs2 On", false, "FX bus 1: second instance: enable 8-stage stereo Phaser."),
    Bus1Phs2Rate => float("bus1_phs2_rate", "Bus 1 Phaser 2 Rate", "1Phs2 Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "FX bus 1: second instance: phaser LFO rate in Hz."),
    Bus1Phs2Depth => float("bus1_phs2_depth", "Bus 1 Phaser 2 Depth", "1Phs2 Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "FX bus 1: second instance: phaser sweep depth."),
    Bus1Phs2Freq => float("bus1_phs2_freq", "Bus 1 Phaser 2 Freq", "1Phs2 Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "FX bus 1: second instance: phaser center notch frequency."),
    Bus1Phs2Fb => float("bus1_phs2_fb", "Bus 1 Phaser 2 Feedback", "1Phs2 Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: phaser feedback amount."),
    Bus1Phs2Mix => float("bus1_phs2_mix", "Bus 1 Phaser 2 Mix", "1Phs2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: phaser dry/wet mix. Wet by default, as on a return."),
    Bus1Dly2On => boolean("bus1_dly2_on", "Bus 1 Delay 2 On", "1Dly2 On", false, "FX bus 1: second instance: enable stereo/ping-pong/tape Delay."),
    Bus1Dly2Mode => choice("bus1_dly2_mode", "Bus 1 Delay 2 Mode", "1Dly2Mod", FX_DELAY_OPTIONS, 0, "FX bus 1: second instance: delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    Bus1Dly2Sync => boolean("bus1_dly2_sync", "Bus 1 Delay 2 Sync", "1Dly2Snc", true, "FX bus 1: second instance: sync delay time to host tempo."),
    Bus1Dly2Time => float("bus1_dly2_time", "Bus 1 Delay 2 Time", "1Dly2 Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "FX bus 1: second instance: free delay time in seconds."),
    Bus1Dly2Div => choice("bus1_dly2_div", "Bus 1 Delay 2 Div", "1Dly2Div", LFO_DIV_OPTIONS, 6, "FX bus 1: second instance: tempo-synced delay musical division."),
    Bus1Dly2Fb => float("bus1_dly2_fb", "Bus 1 Delay 2 Feedback", "1Dly2 Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "FX bus 1: second instance: delay feedback amount."),
    Bus1Dly2Damp => float("bus1_dly2_damp", "Bus 1 Delay 2 Damp", "1Dly2Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "FX bus 1: second instance: delay feedback lowpass cutoff."),
    Bus1Dly2Mix => float("bus1_dly2_mix", "Bus 1 Delay 2 Mix", "1Dly2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: delay dry/wet mix. Wet by default, as on a return."),
    Bus1Rev2On => boolean("bus1_rev2_on", "Bus 1 Reverb 2 On", "1Rev2 On", false, "FX bus 1: second instance: enable algorithmic stereo Reverb."),
    Bus1Rev2Size => float("bus1_rev2_size", "Bus 1 Reverb 2 Size", "1Rev2 Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "FX bus 1: second instance: reverb room size."),
    Bus1Rev2Decay => float("bus1_rev2_decay", "Bus 1 Reverb 2 Decay", "1Rev2Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "FX bus 1: second instance: reverb RT60 decay time in seconds."),
    Bus1Rev2Damp => float("bus1_rev2_damp", "Bus 1 Reverb 2 Damp", "1Rev2Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "FX bus 1: second instance: reverb high-frequency damping cutoff."),
    Bus1Rev2Pre => float("bus1_rev2_pre", "Bus 1 Reverb 2 Pre-Delay", "1Rev2Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "FX bus 1: second instance: reverb pre-delay in seconds."),
    Bus1Rev2Mix => float("bus1_rev2_mix", "Bus 1 Reverb 2 Mix", "1Rev2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: reverb dry/wet mix. Wet by default, as on a return."),
    Bus1Fsh2On => boolean("bus1_fsh2_on", "Bus 1 Freq Shift 2 On", "1FSh2 On", false, "FX bus 1: second instance: enable Hilbert frequency shifter."),
    Bus1Fsh2Hz => float("bus1_fsh2_hz", "Bus 1 Freq Shift 2 Hz", "1FSh2 Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: coarse frequency shift in Hz (positive moves the spectrum down)."),
    Bus1Fsh2Fine => float("bus1_fsh2_fine", "Bus 1 Freq Shift 2 Fine", "1FSh2Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: fine frequency shift in Hz."),
    Bus1Fsh2Fb => float("bus1_fsh2_fb", "Bus 1 Freq Shift 2 Feedback", "1FSh2 Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: frequency shifter feedback."),
    Bus1Fsh2Mix => float("bus1_fsh2_mix", "Bus 1 Freq Shift 2 Mix", "1FSh2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: frequency shifter dry/wet mix."),
    Bus1Util2On => boolean("bus1_util2_on", "Bus 1 Utility 2 On", "1Utl2 On", false, "FX bus 1: second instance: enable stereo Utility."),
    Bus1Util2Gain => float("bus1_util2_gain", "Bus 1 Utility 2 Gain", "1Utl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: utility gain in dB."),
    Bus1Util2Width => float("bus1_util2_width", "Bus 1 Utility 2 Width", "1Utl2 Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: utility stereo width (0% mono, 100% normal, 200% wide)."),
    Bus1Util2Mono => float("bus1_util2_mono", "Bus 1 Utility 2 Mono Bass", "1Utl2Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: high-pass Side channel below this frequency (0 = off)."),
    Bus1Util2Mix => float("bus1_util2_mix", "Bus 1 Utility 2 Mix", "1Utl2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: utility dry/wet mix."),
    Bus1Flt2On => boolean("bus1_flt2_on", "Bus 1 Filter 2 On", "1FFl2 On", false, "FX bus 1: second instance: enable the filter module (every voice-filter type on the summed signal)."),
    Bus1Flt2Type => choice("bus1_flt2_type", "Bus 1 Filter 2 Type", "1FFl2Typ", FILTER_TYPE_OPTIONS, 1, "FX bus 1: second instance: filter module algorithm (same list as the voice filters)."),
    Bus1Flt2Cutoff => float("bus1_flt2_cutoff", "Bus 1 Filter 2 Cutoff", "1FFl2Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 1: second instance: filter module cutoff frequency (before keytrack)."),
    Bus1Flt2Res => float("bus1_flt2_res", "Bus 1 Filter 2 Resonance", "1FFl2Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 1: second instance: filter module resonance."),
    Bus1Flt2Drive => float("bus1_flt2_drive", "Bus 1 Filter 2 Drive", "1FFl2Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: filter module pre-filter drive (0..24 dB)."),
    Bus1Flt2Keytrk => float("bus1_flt2_keytrk", "Bus 1 Filter 2 Keytrack", "1FFl2Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus1Flt2Mix => float("bus1_flt2_mix", "Bus 1 Filter 2 Mix", "1FFl2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: filter module dry/wet mix, wet by default, as on a return."),
    Bus1Dist2Shape => choice("bus1_dist2_shape", "Bus 1 Distortion 2 Shape", "1Dst2Shp", FX_DIST_SHAPE_OPTIONS, 0, "FX bus 1: second instance: extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    Bus1Dist2Bias => float("bus1_dist2_bias", "Bus 1 Distortion 2 Bias", "1Dst2Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: DC bias before the shaper (asymmetry; the offset is removed after)."),
    Bus1Dist2Flt => choice("bus1_dist2_flt", "Bus 1 Distortion 2 Filter", "1Dst2Flt", FX_DIST_FILTER_OPTIONS, 0, "FX bus 1: second instance: distortion filter position: off, before the drive or after the shaper."),
    Bus1Dist2FltMorph => float("bus1_dist2_flt_morph", "Bus 1 Distortion 2 Filter Morph", "1Dst2FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: distortion filter response: low-pass → band-pass → high-pass."),
    Bus1Dist2FltFreq => float("bus1_dist2_flt_freq", "Bus 1 Distortion 2 Filter Freq", "1Dst2FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 1: second instance: distortion filter cutoff (before keytrack)."),
    Bus1Dist2FltRes => float("bus1_dist2_flt_res", "Bus 1 Distortion 2 Filter Resonance", "1Dst2FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 1: second instance: distortion filter resonance (Q 0.5 … 10)."),
    Bus1Dist2FltKeytrk => float("bus1_dist2_flt_keytrk", "Bus 1 Distortion 2 Filter Keytrack", "1Dst2FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus1Flt2Gain => float("bus1_flt2_gain", "Bus 1 Filter 2 Gain", "1FFl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    Bus1Flt2Pair => choice("bus1_flt2_pair", "Bus 1 Filter 2 Dual Pair", "1FFl2 Pr", DUAL_PAIR_OPTIONS, 0, "FX bus 1: second instance: filter module Dual type: responses of the two serial SVF stages."),
    Bus1Flt2Offset => float("bus1_flt2_offset", "Bus 1 Filter 2 Dual Offset", "1FFl2 Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "FX bus 1: second instance: filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    Bus1Dist2Level => float("bus1_dist2_level", "Bus 1 Distortion 2 Level", "1Dst2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Distortion output level after its mix (dB)."),
    Bus1Mb2Level => float("bus1_mb2_level", "Bus 1 Multiband 2 Level", "1MB2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Multiband output level after its mix (dB)."),
    Bus1Eq2Level => float("bus1_eq2_level", "Bus 1 EQ 2 Level", "1EQ2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: EQ output level after its mix (dB)."),
    Bus1Chr2Level => float("bus1_chr2_level", "Bus 1 Chorus 2 Level", "1Chr2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Chorus output level after its mix (dB)."),
    Bus1Flg2Level => float("bus1_flg2_level", "Bus 1 Flanger 2 Level", "1Flg2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Flanger output level after its mix (dB)."),
    Bus1Phs2Level => float("bus1_phs2_level", "Bus 1 Phaser 2 Level", "1Phs2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Phaser output level after its mix (dB)."),
    Bus1Dly2Level => float("bus1_dly2_level", "Bus 1 Delay 2 Level", "1Dly2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Delay output level after its mix (dB)."),
    Bus1Rev2Level => float("bus1_rev2_level", "Bus 1 Reverb 2 Level", "1Rev2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Reverb output level after its mix (dB)."),
    Bus1Fsh2Level => float("bus1_fsh2_level", "Bus 1 Freq Shift 2 Level", "1FSh2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Freq Shift output level after its mix (dB)."),
    Bus1Util2Level => float("bus1_util2_level", "Bus 1 Utility 2 Level", "1Utl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Utility output level after its mix (dB)."),
    Bus1Flt2Level => float("bus1_flt2_level", "Bus 1 Filter 2 Level", "1FFl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Filter output level after its mix (dB)."),
    Bus1Chr2Sync => boolean("bus1_chr2_sync", "Bus 1 Chorus 2 Sync", "1Chr2Snc", false, "FX bus 1: second instance: sync the Chorus LFO rate to host tempo."),
    Bus1Chr2Div => choice("bus1_chr2_div", "Bus 1 Chorus 2 Div", "1Chr2Div", LFO_DIV_OPTIONS, 8, "FX bus 1: second instance: tempo-synced Chorus LFO division (one cycle per division)."),
    Bus1Flg2Sync => boolean("bus1_flg2_sync", "Bus 1 Flanger 2 Sync", "1Flg2Snc", false, "FX bus 1: second instance: sync the Flanger LFO rate to host tempo."),
    Bus1Flg2Div => choice("bus1_flg2_div", "Bus 1 Flanger 2 Div", "1Flg2Div", LFO_DIV_OPTIONS, 8, "FX bus 1: second instance: tempo-synced Flanger LFO division (one cycle per division)."),
    Bus1Phs2Sync => boolean("bus1_phs2_sync", "Bus 1 Phaser 2 Sync", "1Phs2Snc", false, "FX bus 1: second instance: sync the Phaser LFO rate to host tempo."),
    Bus1Phs2Div => choice("bus1_phs2_div", "Bus 1 Phaser 2 Div", "1Phs2Div", LFO_DIV_OPTIONS, 8, "FX bus 1: second instance: tempo-synced Phaser LFO division (one cycle per division)."),
    Bus1Dist2Lane => choice("bus1_dist2_lane", "Bus 1 Distortion 2 Lane", "1Dst2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Mb2Lane => choice("bus1_mb2_lane", "Bus 1 Multiband 2 Lane", "1MB2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Eq2Lane => choice("bus1_eq2_lane", "Bus 1 EQ 2 Lane", "1EQ2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Chr2Lane => choice("bus1_chr2_lane", "Bus 1 Chorus 2 Lane", "1Chr2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Flg2Lane => choice("bus1_flg2_lane", "Bus 1 Flanger 2 Lane", "1Flg2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Phs2Lane => choice("bus1_phs2_lane", "Bus 1 Phaser 2 Lane", "1Phs2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Dly2Lane => choice("bus1_dly2_lane", "Bus 1 Delay 2 Lane", "1Dly2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Rev2Lane => choice("bus1_rev2_lane", "Bus 1 Reverb 2 Lane", "1Rev2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Fsh2Lane => choice("bus1_fsh2_lane", "Bus 1 Freq Shifter 2 Lane", "1Fsh2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Util2Lane => choice("bus1_util2_lane", "Bus 1 Utility 2 Lane", "1Utl2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Flt2Lane => choice("bus1_flt2_lane", "Bus 1 Filter 2 Lane", "1FFl2 Ln", FX_LANE_OPTIONS, 0, "FX bus 1: second instance: splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus1Flg2Stereo => float("bus1_flg2_stereo", "Bus 1 Flanger 2 Stereo", "1Flg2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus1Phs2Stereo => float("bus1_phs2_stereo", "Bus 1 Phaser 2 Stereo", "1Phs2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus1Phs2Poles => choice("bus1_phs2_poles", "Bus 1 Phaser 2 Poles", "1Phs2 Pl", PHASER_POLES_OPTIONS, 3, "FX bus 1: second instance: Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    Bus1Phs2Depth2 => float("bus1_phs2_depth2", "Bus 1 Phaser 2 Depth 2", "1Phs2 D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    Bus1Chr2Delay2 => float("bus1_chr2_delay2", "Bus 1 Chorus 2 Delay 2", "1Chr2 D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    Bus1Chr2Lpf => float("bus1_chr2_lpf", "Bus 1 Chorus 2 LPF", "1Chr2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: second instance: Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus1Chr2Hpf => float("bus1_chr2_hpf", "Bus 1 Chorus 2 HPF", "1Chr2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: second instance: Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus1Rev2Type => choice("bus1_rev2_type", "Bus 1 Reverb 2 Type", "1Rev2Typ", REVERB_TYPE_OPTIONS, 0, "FX bus 1: second instance: Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    Bus1Rev2Spin => float("bus1_rev2_spin", "Bus 1 Reverb 2 Spin", "1Rev2Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: Reverb tail modulation (50 % = the model's own, 0 = none)."),
    Bus1Rev2Diff => float("bus1_rev2_diff", "Bus 1 Reverb 2 Diffusion", "1Rev2Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 1: second instance: Reverb input diffusion (50 % = the model's own)."),
    Bus1Rev2LoCut => float("bus1_rev2_locut", "Bus 1 Reverb 2 Low Cut", "1Rev2 LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: second instance: Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus1Rev2HiCut => float("bus1_rev2_hicut", "Bus 1 Reverb 2 High Cut", "1Rev2 HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: second instance: Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus1Rev2Width => float("bus1_rev2_width", "Bus 1 Reverb 2 Width", "1Rev2Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    Bus1Util2InvL => boolean("bus1_util2_inv_l", "Bus 1 Utility 2 Invert L", "1Utl2InL", false, "FX bus 1: second instance: Utility: invert the polarity of the left channel."),
    Bus1Util2InvR => boolean("bus1_util2_inv_r", "Bus 1 Utility 2 Invert R", "1Utl2InR", false, "FX bus 1: second instance: Utility: invert the polarity of the right channel."),
    Bus1Util2Hpf => float("bus1_util2_hpf", "Bus 1 Utility 2 HPF", "1Utl2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 1: second instance: Utility high-pass (12 dB/oct). Off at 20 Hz."),
    Bus1Util2Lpf => float("bus1_util2_lpf", "Bus 1 Utility 2 LPF", "1Utl2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 1: second instance: Utility low-pass (12 dB/oct). Off at 20 kHz."),
    Bus1Util2Pan => float("bus1_util2_pan", "Bus 1 Utility 2 Pan", "1Utl2Pan", Unit::Pan, PAN, SMOOTH, "FX bus 1: second instance: Utility balance: turns the opposite channel down."),
    Bus1Eq2LoType => choice("bus1_eq2_lo_type", "Bus 1 EQ 2 Low Type", "1EQ2 LoT", EQ_LO_TYPE_OPTIONS, 0, "FX bus 1: second instance: EQ low band type: shelf, peak or high-pass (gain ignored)."),
    Bus1Eq2LoQ => float("bus1_eq2_lo_q", "Bus 1 EQ 2 Low Q", "1EQ2 LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 1: second instance: EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus1Eq2M1Q => float("bus1_eq2_m1_q", "Bus 1 EQ 2 Mid 1 Q", "1EQ2 M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ mid 1 peak Q."),
    Bus1Eq2M2Q => float("bus1_eq2_m2_q", "Bus 1 EQ 2 Mid 2 Q", "1EQ2 M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: second instance: EQ mid 2 peak Q."),
    Bus1Eq2HiType => choice("bus1_eq2_hi_type", "Bus 1 EQ 2 High Type", "1EQ2 HiT", EQ_HI_TYPE_OPTIONS, 0, "FX bus 1: second instance: EQ high band type: shelf, peak or low-pass (gain ignored)."),
    Bus1Eq2HiQ => float("bus1_eq2_hi_q", "Bus 1 EQ 2 High Q", "1EQ2 HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 1: second instance: EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus1Dly2Link => boolean("bus1_dly2_link", "Bus 1 Delay 2 Link", "1Dly2Lnk", true, "FX bus 1: second instance: Delay: the right time follows the left (Offset R is ignored)."),
    Bus1Dly2OffL => float("bus1_dly2_off_l", "Bus 1 Delay 2 Offset L", "1Dly2OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: Delay left time scale (x0.5..x2 of the time or division)."),
    Bus1Dly2OffR => float("bus1_dly2_off_r", "Bus 1 Delay 2 Offset R", "1Dly2OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 1: second instance: Delay right time scale (x0.5..x2) while Link is off."),
    Bus1Dly2Bp => boolean("bus1_dly2_bp", "Bus 1 Delay 2 Band-pass", "1Dly2 BP", false, "FX bus 1: second instance: Delay: band-pass the repeats inside the loop."),
    Bus1Dly2BpFreq => float("bus1_dly2_bp_freq", "Bus 1 Delay 2 BP Freq", "1Dly2BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "FX bus 1: second instance: Delay band-pass centre frequency."),
    Bus1Dly2BpQ => float("bus1_dly2_bp_q", "Bus 1 Delay 2 BP Q", "1Dly2BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "FX bus 1: second instance: Delay band-pass Q (low = wide)."),
    Bus1Fsh2Dir => choice("bus1_fsh2_dir", "Bus 1 Freq Shift 2 Direction", "1FSh2Dir", FSH_DIR_OPTIONS, 0, "FX bus 1: second instance: Frequency shifter stereo: both channels the same way, or the right one opposite."),
    Bus1Fsh2Bal => float("bus1_fsh2_bal", "Bus 1 Freq Shift 2 Balance", "1FSh2Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    Bus1Fsh2Delay => float("bus1_fsh2_delay", "Bus 1 Freq Shift 2 Delay", "1FSh2Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "FX bus 1: second instance: Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    Bus1Fsh2Sync => boolean("bus1_fsh2_sync", "Bus 1 Freq Shift 2 Delay Sync", "1FSh2Snc", false, "FX bus 1: second instance: Sync the frequency shifter delay to host tempo."),
    Bus1Fsh2Div => choice("bus1_fsh2_div", "Bus 1 Freq Shift 2 Delay Div", "1FSh2Div", LFO_DIV_OPTIONS, 8, "FX bus 1: second instance: Tempo-synced frequency shifter delay (up to 1 s)."),
    Bus1Fsh2Blur => float("bus1_fsh2_blur", "Bus 1 Freq Shift 2 Blur", "1FSh2Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 1: second instance: Frequency shifter wow on the feedback delay (up to 8 ms)."),
    Bus1Fsh2Retrig => boolean("bus1_fsh2_retrig", "Bus 1 Freq Shift 2 Retrig", "1FSh2Rtg", false, "FX bus 1: second instance: Restart the frequency shifter oscillator on each note."),
    Bus2Dist2On => boolean("bus2_dist2_on", "Bus 2 Distortion 2 On", "2Dst2 On", false, "FX bus 2: second instance: enable FX Distortion."),
    Bus2Dist2Mode => choice("bus2_dist2_mode", "Bus 2 Distortion 2 Mode", "2Dst2Mod", FX_DIST_OPTIONS, 0, "FX bus 2: second instance: distortion waveshaper algorithm (ADAA)."),
    Bus2Dist2Drive => float("bus2_dist2_drive", "Bus 2 Distortion 2 Drive", "2Dst2Drv", Unit::Db, (0.0, 36.0, 12.0, 1.0), SMOOTH, "FX bus 2: second instance: distortion input drive in dB."),
    Bus2Dist2Tone => float("bus2_dist2_tone", "Bus 2 Distortion 2 Tone", "2Dst2Ton", Unit::FreqHz, (200.0, 16_000.0, 12_000.0, 0.25), SMOOTH, "FX bus 2: second instance: distortion post-shaper lowpass cutoff."),
    Bus2Dist2Mix => float("bus2_dist2_mix", "Bus 2 Distortion 2 Mix", "2Dst2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: distortion dry/wet mix."),
    Bus2Mb2On => boolean("bus2_mb2_on", "Bus 2 Multiband 2 On", "2MB2 On", false, "FX bus 2: second instance: enable 3-band OTT multiband compressor."),
    Bus2Mb2Amt => float("bus2_mb2_amt", "Bus 2 Multiband 2 Amount", "2MB2 Amt", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: upward/downward multiband compression depth."),
    Bus2Mb2Time => float("bus2_mb2_time", "Bus 2 Multiband 2 Time", "2MB2Time", Unit::None, (0.1, 4.0, 1.0, 0.5), SMOOTH, "FX bus 2: second instance: attack/release time multiplier."),
    Bus2Mb2Low => float("bus2_mb2_low", "Bus 2 Multiband 2 Low", "2MB2 Low", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: low band post-gain in dB."),
    Bus2Mb2Mid => float("bus2_mb2_mid", "Bus 2 Multiband 2 Mid", "2MB2 Mid", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: mid band post-gain in dB."),
    Bus2Mb2High => float("bus2_mb2_high", "Bus 2 Multiband 2 High", "2MB2 Hi", Unit::Db, (-12.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: high band post-gain in dB."),
    Bus2Mb2Mix => float("bus2_mb2_mix", "Bus 2 Multiband 2 Mix", "2MB2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: multiband compressor dry/wet mix."),
    Bus2Mb2Up => float("bus2_mb2_up", "Bus 2 Multiband 2 Upward", "2MB2 Up", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: upward compression amount (lifts quiet parts), scaled by Amount."),
    Bus2Mb2Down => float("bus2_mb2_down", "Bus 2 Multiband 2 Downward", "2MB2 Dn", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: downward compression amount (pushes loud parts down), scaled by Amount."),
    Bus2Mb2In => float("bus2_mb2_in", "Bus 2 Multiband 2 In Gain", "2MB2 In", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: input gain in dB before the bands are compressed (drives them harder)."),
    Bus2Mb2Out => float("bus2_mb2_out", "Bus 2 Multiband 2 Out Gain", "2MB2 Out", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: output gain in dB after the bands are summed."),
    Bus2Eq2On => boolean("bus2_eq2_on", "Bus 2 EQ 2 On", "2EQ2 On", false, "FX bus 2: second instance: enable 4-band parametric EQ."),
    Bus2Eq2LoFreq => float("bus2_eq2_lo_freq", "Bus 2 EQ 2 Low Freq", "2EQ2 LoF", Unit::FreqHz, (40.0, 500.0, 120.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ low shelf frequency."),
    Bus2Eq2LoGain => float("bus2_eq2_lo_gain", "Bus 2 EQ 2 Low Gain", "2EQ2 LoG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ low shelf gain in dB."),
    Bus2Eq2M1Freq => float("bus2_eq2_m1_freq", "Bus 2 EQ 2 Mid 1 Freq", "2EQ2 M1F", Unit::FreqHz, (200.0, 4_000.0, 600.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ mid 1 peak frequency."),
    Bus2Eq2M1Gain => float("bus2_eq2_m1_gain", "Bus 2 EQ 2 Mid 1 Gain", "2EQ2 M1G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ mid 1 peak gain in dB."),
    Bus2Eq2M2Freq => float("bus2_eq2_m2_freq", "Bus 2 EQ 2 Mid 2 Freq", "2EQ2 M2F", Unit::FreqHz, (800.0, 10_000.0, 2_500.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ mid 2 peak frequency."),
    Bus2Eq2M2Gain => float("bus2_eq2_m2_gain", "Bus 2 EQ 2 Mid 2 Gain", "2EQ2 M2G", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ mid 2 peak gain in dB."),
    Bus2Eq2HiFreq => float("bus2_eq2_hi_freq", "Bus 2 EQ 2 High Freq", "2EQ2 HiF", Unit::FreqHz, (2_000.0, 16_000.0, 8_000.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ high shelf frequency."),
    Bus2Eq2HiGain => float("bus2_eq2_hi_gain", "Bus 2 EQ 2 High Gain", "2EQ2 HiG", Unit::Db, (-18.0, 18.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ high shelf gain in dB."),
    Bus2Eq2Mix => float("bus2_eq2_mix", "Bus 2 EQ 2 Mix", "2EQ2 Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ dry/wet mix."),
    Bus2Chr2On => boolean("bus2_chr2_on", "Bus 2 Chorus 2 On", "2Chr2 On", false, "FX bus 2: second instance: enable stereo Chorus."),
    Bus2Chr2Rate => float("bus2_chr2_rate", "Bus 2 Chorus 2 Rate", "2Chr2 Rt", Unit::FreqHz, (0.05, 10.0, 0.8, 0.3), SMOOTH, "FX bus 2: second instance: chorus LFO rate in Hz."),
    Bus2Chr2Depth => float("bus2_chr2_depth", "Bus 2 Chorus 2 Depth", "2Chr2 Dp", Unit::Percent, (0.0, 1.0, 0.45, 1.0), SMOOTH, "FX bus 2: second instance: chorus modulation depth."),
    Bus2Chr2Delay => float("bus2_chr2_delay", "Bus 2 Chorus 2 Delay", "2Chr2 Dl", Unit::Seconds, (0.002, 0.030, 0.012, 1.0), SMOOTH, "FX bus 2: second instance: chorus base delay time."),
    Bus2Chr2Fb => float("bus2_chr2_fb", "Bus 2 Chorus 2 Feedback", "2Chr2 Fb", Unit::Percent, (-0.85, 0.85, 0.15, 1.0), SMOOTH, "FX bus 2: second instance: chorus feedback amount."),
    Bus2Chr2Mix => float("bus2_chr2_mix", "Bus 2 Chorus 2 Mix", "2Chr2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: chorus dry/wet mix. Wet by default, as on a return."),
    Bus2Flg2On => boolean("bus2_flg2_on", "Bus 2 Flanger 2 On", "2Flg2 On", false, "FX bus 2: second instance: enable stereo Flanger."),
    Bus2Flg2Rate => float("bus2_flg2_rate", "Bus 2 Flanger 2 Rate", "2Flg2 Rt", Unit::FreqHz, (0.05, 10.0, 0.4, 0.3), SMOOTH, "FX bus 2: second instance: flanger LFO rate in Hz."),
    Bus2Flg2Depth => float("bus2_flg2_depth", "Bus 2 Flanger 2 Depth", "2Flg2 Dp", Unit::Percent, (0.0, 1.0, 0.65, 1.0), SMOOTH, "FX bus 2: second instance: flanger modulation depth."),
    Bus2Flg2Fb => float("bus2_flg2_fb", "Bus 2 Flanger 2 Feedback", "2Flg2 Fb", Unit::Percent, (-0.95, 0.95, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: flanger feedback amount."),
    Bus2Flg2Mix => float("bus2_flg2_mix", "Bus 2 Flanger 2 Mix", "2Flg2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: flanger dry/wet mix. Wet by default, as on a return."),
    Bus2Phs2On => boolean("bus2_phs2_on", "Bus 2 Phaser 2 On", "2Phs2 On", false, "FX bus 2: second instance: enable 8-stage stereo Phaser."),
    Bus2Phs2Rate => float("bus2_phs2_rate", "Bus 2 Phaser 2 Rate", "2Phs2 Rt", Unit::FreqHz, (0.05, 10.0, 0.5, 0.3), SMOOTH, "FX bus 2: second instance: phaser LFO rate in Hz."),
    Bus2Phs2Depth => float("bus2_phs2_depth", "Bus 2 Phaser 2 Depth", "2Phs2 Dp", Unit::Percent, (0.0, 1.0, 0.7, 1.0), SMOOTH, "FX bus 2: second instance: phaser sweep depth."),
    Bus2Phs2Freq => float("bus2_phs2_freq", "Bus 2 Phaser 2 Freq", "2Phs2 Fr", Unit::FreqHz, (100.0, 6_000.0, 900.0, 0.3), SMOOTH, "FX bus 2: second instance: phaser center notch frequency."),
    Bus2Phs2Fb => float("bus2_phs2_fb", "Bus 2 Phaser 2 Feedback", "2Phs2 Fb", Unit::Percent, (-0.9, 0.9, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: phaser feedback amount."),
    Bus2Phs2Mix => float("bus2_phs2_mix", "Bus 2 Phaser 2 Mix", "2Phs2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: phaser dry/wet mix. Wet by default, as on a return."),
    Bus2Dly2On => boolean("bus2_dly2_on", "Bus 2 Delay 2 On", "2Dly2 On", false, "FX bus 2: second instance: enable stereo/ping-pong/tape Delay."),
    Bus2Dly2Mode => choice("bus2_dly2_mode", "Bus 2 Delay 2 Mode", "2Dly2Mod", FX_DELAY_OPTIONS, 0, "FX bus 2: second instance: delay topology (Stereo, Ping-Pong, Tape, Tap > Delay)."),
    Bus2Dly2Sync => boolean("bus2_dly2_sync", "Bus 2 Delay 2 Sync", "2Dly2Snc", true, "FX bus 2: second instance: sync delay time to host tempo."),
    Bus2Dly2Time => float("bus2_dly2_time", "Bus 2 Delay 2 Time", "2Dly2 Tm", Unit::Seconds, (0.005, 2.0, 0.375, 0.35), SMOOTH, "FX bus 2: second instance: free delay time in seconds."),
    Bus2Dly2Div => choice("bus2_dly2_div", "Bus 2 Delay 2 Div", "2Dly2Div", LFO_DIV_OPTIONS, 6, "FX bus 2: second instance: tempo-synced delay musical division."),
    Bus2Dly2Fb => float("bus2_dly2_fb", "Bus 2 Delay 2 Feedback", "2Dly2 Fb", Unit::Percent, (0.0, 0.95, 0.4, 1.0), SMOOTH, "FX bus 2: second instance: delay feedback amount."),
    Bus2Dly2Damp => float("bus2_dly2_damp", "Bus 2 Delay 2 Damp", "2Dly2Dmp", Unit::FreqHz, (500.0, 18_000.0, 6_000.0, 0.3), SMOOTH, "FX bus 2: second instance: delay feedback lowpass cutoff."),
    Bus2Dly2Mix => float("bus2_dly2_mix", "Bus 2 Delay 2 Mix", "2Dly2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: delay dry/wet mix. Wet by default, as on a return."),
    Bus2Rev2On => boolean("bus2_rev2_on", "Bus 2 Reverb 2 On", "2Rev2 On", false, "FX bus 2: second instance: enable algorithmic stereo Reverb."),
    Bus2Rev2Size => float("bus2_rev2_size", "Bus 2 Reverb 2 Size", "2Rev2 Sz", Unit::Percent, (0.1, 1.0, 0.65, 1.0), SMOOTH, "FX bus 2: second instance: reverb room size."),
    Bus2Rev2Decay => float("bus2_rev2_decay", "Bus 2 Reverb 2 Decay", "2Rev2Dec", Unit::Seconds, (0.2, 15.0, 2.5, 0.35), SMOOTH, "FX bus 2: second instance: reverb RT60 decay time in seconds."),
    Bus2Rev2Damp => float("bus2_rev2_damp", "Bus 2 Reverb 2 Damp", "2Rev2Dmp", Unit::FreqHz, (1_000.0, 18_000.0, 6_500.0, 0.3), SMOOTH, "FX bus 2: second instance: reverb high-frequency damping cutoff."),
    Bus2Rev2Pre => float("bus2_rev2_pre", "Bus 2 Reverb 2 Pre-Delay", "2Rev2Pre", Unit::Seconds, (0.0, 0.1, 0.015, 0.5), SMOOTH, "FX bus 2: second instance: reverb pre-delay in seconds."),
    Bus2Rev2Mix => float("bus2_rev2_mix", "Bus 2 Reverb 2 Mix", "2Rev2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: reverb dry/wet mix. Wet by default, as on a return."),
    Bus2Fsh2On => boolean("bus2_fsh2_on", "Bus 2 Freq Shift 2 On", "2FSh2 On", false, "FX bus 2: second instance: enable Hilbert frequency shifter."),
    Bus2Fsh2Hz => float("bus2_fsh2_hz", "Bus 2 Freq Shift 2 Hz", "2FSh2 Hz", Unit::ShiftHz, (-1_000.0, 1_000.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: coarse frequency shift in Hz (positive moves the spectrum down)."),
    Bus2Fsh2Fine => float("bus2_fsh2_fine", "Bus 2 Freq Shift 2 Fine", "2FSh2Fin", Unit::ShiftHz, (-10.0, 10.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: fine frequency shift in Hz."),
    Bus2Fsh2Fb => float("bus2_fsh2_fb", "Bus 2 Freq Shift 2 Feedback", "2FSh2 Fb", Unit::Percent, (-0.85, 0.85, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: frequency shifter feedback."),
    Bus2Fsh2Mix => float("bus2_fsh2_mix", "Bus 2 Freq Shift 2 Mix", "2FSh2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: frequency shifter dry/wet mix."),
    Bus2Util2On => boolean("bus2_util2_on", "Bus 2 Utility 2 On", "2Utl2 On", false, "FX bus 2: second instance: enable stereo Utility."),
    Bus2Util2Gain => float("bus2_util2_gain", "Bus 2 Utility 2 Gain", "2Utl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: utility gain in dB."),
    Bus2Util2Width => float("bus2_util2_width", "Bus 2 Utility 2 Width", "2Utl2 Wd", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: utility stereo width (0% mono, 100% normal, 200% wide)."),
    Bus2Util2Mono => float("bus2_util2_mono", "Bus 2 Utility 2 Mono Bass", "2Utl2Mno", Unit::FreqHz, (0.0, 400.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: high-pass Side channel below this frequency (0 = off)."),
    Bus2Util2Mix => float("bus2_util2_mix", "Bus 2 Utility 2 Mix", "2Utl2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: utility dry/wet mix."),
    Bus2Flt2On => boolean("bus2_flt2_on", "Bus 2 Filter 2 On", "2FFl2 On", false, "FX bus 2: second instance: enable the filter module (every voice-filter type on the summed signal)."),
    Bus2Flt2Type => choice("bus2_flt2_type", "Bus 2 Filter 2 Type", "2FFl2Typ", FILTER_TYPE_OPTIONS, 1, "FX bus 2: second instance: filter module algorithm (same list as the voice filters)."),
    Bus2Flt2Cutoff => float("bus2_flt2_cutoff", "Bus 2 Filter 2 Cutoff", "2FFl2Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 2: second instance: filter module cutoff frequency (before keytrack)."),
    Bus2Flt2Res => float("bus2_flt2_res", "Bus 2 Filter 2 Resonance", "2FFl2Res", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 2: second instance: filter module resonance."),
    Bus2Flt2Drive => float("bus2_flt2_drive", "Bus 2 Filter 2 Drive", "2FFl2Drv", Unit::Db, (0.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: filter module pre-filter drive (0..24 dB)."),
    Bus2Flt2Keytrk => float("bus2_flt2_keytrk", "Bus 2 Filter 2 Keytrack", "2FFl2Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: filter module cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus2Flt2Mix => float("bus2_flt2_mix", "Bus 2 Filter 2 Mix", "2FFl2Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: filter module dry/wet mix, wet by default, as on a return."),
    Bus2Dist2Shape => choice("bus2_dist2_shape", "Bus 2 Distortion 2 Shape", "2Dst2Shp", FX_DIST_SHAPE_OPTIONS, 0, "FX bus 2: second instance: extra distortion shapes; Classic uses the Mode list, any other shape replaces it."),
    Bus2Dist2Bias => float("bus2_dist2_bias", "Bus 2 Distortion 2 Bias", "2Dst2Bia", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: DC bias before the shaper (asymmetry; the offset is removed after)."),
    Bus2Dist2Flt => choice("bus2_dist2_flt", "Bus 2 Distortion 2 Filter", "2Dst2Flt", FX_DIST_FILTER_OPTIONS, 0, "FX bus 2: second instance: distortion filter position: off, before the drive or after the shaper."),
    Bus2Dist2FltMorph => float("bus2_dist2_flt_morph", "Bus 2 Distortion 2 Filter Morph", "2Dst2FMr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: distortion filter response: low-pass → band-pass → high-pass."),
    Bus2Dist2FltFreq => float("bus2_dist2_flt_freq", "Bus 2 Distortion 2 Filter Freq", "2Dst2FFq", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "FX bus 2: second instance: distortion filter cutoff (before keytrack)."),
    Bus2Dist2FltRes => float("bus2_dist2_flt_res", "Bus 2 Distortion 2 Filter Resonance", "2Dst2FRs", Unit::Percent, (0.0, 1.0, 0.2, 1.0), SMOOTH, "FX bus 2: second instance: distortion filter resonance (Q 0.5 … 10)."),
    Bus2Dist2FltKeytrk => float("bus2_dist2_flt_keytrk", "Bus 2 Distortion 2 Filter Keytrack", "2Dst2FKy", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: distortion filter cutoff tracking of the last played note, relative to C4 (MIDI 60)."),
    Bus2Flt2Gain => float("bus2_flt2_gain", "Bus 2 Filter 2 Gain", "2FFl2 Gn", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: filter module gain for the Low Shelf / High Shelf / Bell types (-24..24 dB)."),
    Bus2Flt2Pair => choice("bus2_flt2_pair", "Bus 2 Filter 2 Dual Pair", "2FFl2 Pr", DUAL_PAIR_OPTIONS, 0, "FX bus 2: second instance: filter module Dual type: responses of the two serial SVF stages."),
    Bus2Flt2Offset => float("bus2_flt2_offset", "Bus 2 Filter 2 Dual Offset", "2FFl2 Of", Unit::FloatSemitones, (-48.0, 48.0, -12.0, 1.0), SMOOTH, "FX bus 2: second instance: filter module Dual type: second-stage cutoff in semitones from the cutoff."),
    Bus2Dist2Level => float("bus2_dist2_level", "Bus 2 Distortion 2 Level", "2Dst2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Distortion output level after its mix (dB)."),
    Bus2Mb2Level => float("bus2_mb2_level", "Bus 2 Multiband 2 Level", "2MB2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Multiband output level after its mix (dB)."),
    Bus2Eq2Level => float("bus2_eq2_level", "Bus 2 EQ 2 Level", "2EQ2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: EQ output level after its mix (dB)."),
    Bus2Chr2Level => float("bus2_chr2_level", "Bus 2 Chorus 2 Level", "2Chr2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Chorus output level after its mix (dB)."),
    Bus2Flg2Level => float("bus2_flg2_level", "Bus 2 Flanger 2 Level", "2Flg2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Flanger output level after its mix (dB)."),
    Bus2Phs2Level => float("bus2_phs2_level", "Bus 2 Phaser 2 Level", "2Phs2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Phaser output level after its mix (dB)."),
    Bus2Dly2Level => float("bus2_dly2_level", "Bus 2 Delay 2 Level", "2Dly2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Delay output level after its mix (dB)."),
    Bus2Rev2Level => float("bus2_rev2_level", "Bus 2 Reverb 2 Level", "2Rev2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Reverb output level after its mix (dB)."),
    Bus2Fsh2Level => float("bus2_fsh2_level", "Bus 2 Freq Shift 2 Level", "2FSh2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Freq Shift output level after its mix (dB)."),
    Bus2Util2Level => float("bus2_util2_level", "Bus 2 Utility 2 Level", "2Utl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Utility output level after its mix (dB)."),
    Bus2Flt2Level => float("bus2_flt2_level", "Bus 2 Filter 2 Level", "2FFl2 Lv", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Filter output level after its mix (dB)."),
    Bus2Chr2Sync => boolean("bus2_chr2_sync", "Bus 2 Chorus 2 Sync", "2Chr2Snc", false, "FX bus 2: second instance: sync the Chorus LFO rate to host tempo."),
    Bus2Chr2Div => choice("bus2_chr2_div", "Bus 2 Chorus 2 Div", "2Chr2Div", LFO_DIV_OPTIONS, 8, "FX bus 2: second instance: tempo-synced Chorus LFO division (one cycle per division)."),
    Bus2Flg2Sync => boolean("bus2_flg2_sync", "Bus 2 Flanger 2 Sync", "2Flg2Snc", false, "FX bus 2: second instance: sync the Flanger LFO rate to host tempo."),
    Bus2Flg2Div => choice("bus2_flg2_div", "Bus 2 Flanger 2 Div", "2Flg2Div", LFO_DIV_OPTIONS, 8, "FX bus 2: second instance: tempo-synced Flanger LFO division (one cycle per division)."),
    Bus2Phs2Sync => boolean("bus2_phs2_sync", "Bus 2 Phaser 2 Sync", "2Phs2Snc", false, "FX bus 2: second instance: sync the Phaser LFO rate to host tempo."),
    Bus2Phs2Div => choice("bus2_phs2_div", "Bus 2 Phaser 2 Div", "2Phs2Div", LFO_DIV_OPTIONS, 8, "FX bus 2: second instance: tempo-synced Phaser LFO division (one cycle per division)."),
    Bus2Dist2Lane => choice("bus2_dist2_lane", "Bus 2 Distortion 2 Lane", "2Dst2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Distortion runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Mb2Lane => choice("bus2_mb2_lane", "Bus 2 Multiband 2 Lane", "2MB2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Multiband runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Eq2Lane => choice("bus2_eq2_lane", "Bus 2 EQ 2 Lane", "2EQ2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the EQ runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Chr2Lane => choice("bus2_chr2_lane", "Bus 2 Chorus 2 Lane", "2Chr2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Chorus runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Flg2Lane => choice("bus2_flg2_lane", "Bus 2 Flanger 2 Lane", "2Flg2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Flanger runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Phs2Lane => choice("bus2_phs2_lane", "Bus 2 Phaser 2 Lane", "2Phs2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Phaser runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Dly2Lane => choice("bus2_dly2_lane", "Bus 2 Delay 2 Lane", "2Dly2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Delay runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Rev2Lane => choice("bus2_rev2_lane", "Bus 2 Reverb 2 Lane", "2Rev2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Reverb runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Fsh2Lane => choice("bus2_fsh2_lane", "Bus 2 Freq Shifter 2 Lane", "2Fsh2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Freq Shifter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Util2Lane => choice("bus2_util2_lane", "Bus 2 Utility 2 Lane", "2Utl2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Utility runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Flt2Lane => choice("bus2_flt2_lane", "Bus 2 Filter 2 Lane", "2FFl2 Ln", FX_LANE_OPTIONS, 0, "FX bus 2: second instance: splitter lane the Filter runs on while a split is open (Main closes the split before it; C runs on B outside Low/Mid/High)."),
    Bus2Flg2Stereo => float("bus2_flg2_stereo", "Bus 2 Flanger 2 Stereo", "2Flg2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: Flanger stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus2Phs2Stereo => float("bus2_phs2_stereo", "Bus 2 Phaser 2 Stereo", "2Phs2 St", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: Phaser stereo LFO phase offset between left and right, as a share of 180 degrees (50 % = 90 degrees, quadrature; 0 = both channels in phase)."),
    Bus2Phs2Poles => choice("bus2_phs2_poles", "Bus 2 Phaser 2 Poles", "2Phs2 Pl", PHASER_POLES_OPTIONS, 3, "FX bus 2: second instance: Phaser allpass stage count (2 to 12; 8 is the original voicing; changing it while playing may click)."),
    Bus2Phs2Depth2 => float("bus2_phs2_depth2", "Bus 2 Phaser 2 Depth 2", "2Phs2 D2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Phaser stage spread: offsets the stages' notch frequencies from each other (0 = all stages together, 100 % = 4 octaves across the stages)."),
    Bus2Chr2Delay2 => float("bus2_chr2_delay2", "Bus 2 Chorus 2 Delay 2", "2Chr2 D2", Unit::Seconds, (0.0, 0.030, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Chorus base delay of the second voice pair. Below 2 ms it is off and both pairs use Delay."),
    Bus2Chr2Lpf => float("bus2_chr2_lpf", "Bus 2 Chorus 2 LPF", "2Chr2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: second instance: Chorus post lowpass on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus2Chr2Hpf => float("bus2_chr2_hpf", "Bus 2 Chorus 2 HPF", "2Chr2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: second instance: Chorus post highpass on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus2Rev2Type => choice("bus2_rev2_type", "Bus 2 Reverb 2 Type", "2Rev2Typ", REVERB_TYPE_OPTIONS, 0, "FX bus 2: second instance: Reverb model: Classic (the original), Plate, Hall, Vintage, Swirl, Cavern."),
    Bus2Rev2Spin => float("bus2_rev2_spin", "Bus 2 Reverb 2 Spin", "2Rev2Spn", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: Reverb tail modulation (50 % = the model's own, 0 = none)."),
    Bus2Rev2Diff => float("bus2_rev2_diff", "Bus 2 Reverb 2 Diffusion", "2Rev2Dif", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH, "FX bus 2: second instance: Reverb input diffusion (50 % = the model's own)."),
    Bus2Rev2LoCut => float("bus2_rev2_locut", "Bus 2 Reverb 2 Low Cut", "2Rev2 LC", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: second instance: Reverb low cut on the wet signal (12 dB/oct). Off at 20 Hz."),
    Bus2Rev2HiCut => float("bus2_rev2_hicut", "Bus 2 Reverb 2 High Cut", "2Rev2 HC", Unit::FreqHz, (1_000.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: second instance: Reverb high cut on the wet signal (12 dB/oct). Off at 20 kHz."),
    Bus2Rev2Width => float("bus2_rev2_width", "Bus 2 Reverb 2 Width", "2Rev2Wid", Unit::Percent, (0.0, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: Reverb stereo width of the wet signal (0 = mono, 100 % = as is, 200 % = wide)."),
    Bus2Util2InvL => boolean("bus2_util2_inv_l", "Bus 2 Utility 2 Invert L", "2Utl2InL", false, "FX bus 2: second instance: Utility: invert the polarity of the left channel."),
    Bus2Util2InvR => boolean("bus2_util2_inv_r", "Bus 2 Utility 2 Invert R", "2Utl2InR", false, "FX bus 2: second instance: Utility: invert the polarity of the right channel."),
    Bus2Util2Hpf => float("bus2_util2_hpf", "Bus 2 Utility 2 HPF", "2Utl2 HP", Unit::FreqHz, (20.0, 2_000.0, 20.0, 0.3), SMOOTH, "FX bus 2: second instance: Utility high-pass (12 dB/oct). Off at 20 Hz."),
    Bus2Util2Lpf => float("bus2_util2_lpf", "Bus 2 Utility 2 LPF", "2Utl2 LP", Unit::FreqHz, (200.0, 20_000.0, 20_000.0, 0.3), SMOOTH, "FX bus 2: second instance: Utility low-pass (12 dB/oct). Off at 20 kHz."),
    Bus2Util2Pan => float("bus2_util2_pan", "Bus 2 Utility 2 Pan", "2Utl2Pan", Unit::Pan, PAN, SMOOTH, "FX bus 2: second instance: Utility balance: turns the opposite channel down."),
    Bus2Eq2LoType => choice("bus2_eq2_lo_type", "Bus 2 EQ 2 Low Type", "2EQ2 LoT", EQ_LO_TYPE_OPTIONS, 0, "FX bus 2: second instance: EQ low band type: shelf, peak or high-pass (gain ignored)."),
    Bus2Eq2LoQ => float("bus2_eq2_lo_q", "Bus 2 EQ 2 Low Q", "2EQ2 LoQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 2: second instance: EQ low band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus2Eq2M1Q => float("bus2_eq2_m1_q", "Bus 2 EQ 2 Mid 1 Q", "2EQ2 M1Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ mid 1 peak Q."),
    Bus2Eq2M2Q => float("bus2_eq2_m2_q", "Bus 2 EQ 2 Mid 2 Q", "2EQ2 M2Q", Unit::None, (0.1, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: second instance: EQ mid 2 peak Q."),
    Bus2Eq2HiType => choice("bus2_eq2_hi_type", "Bus 2 EQ 2 High Type", "2EQ2 HiT", EQ_HI_TYPE_OPTIONS, 0, "FX bus 2: second instance: EQ high band type: shelf, peak or low-pass (gain ignored)."),
    Bus2Eq2HiQ => float("bus2_eq2_hi_q", "Bus 2 EQ 2 High Q", "2EQ2 HiQ", Unit::None, (0.1, 10.0, std::f32::consts::FRAC_1_SQRT_2, 0.35), SMOOTH, "FX bus 2: second instance: EQ high band Q (shelf slope up to 2, peak width or pass resonance)."),
    Bus2Dly2Link => boolean("bus2_dly2_link", "Bus 2 Delay 2 Link", "2Dly2Lnk", true, "FX bus 2: second instance: Delay: the right time follows the left (Offset R is ignored)."),
    Bus2Dly2OffL => float("bus2_dly2_off_l", "Bus 2 Delay 2 Offset L", "2Dly2OfL", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: Delay left time scale (x0.5..x2 of the time or division)."),
    Bus2Dly2OffR => float("bus2_dly2_off_r", "Bus 2 Delay 2 Offset R", "2Dly2OfR", Unit::None, (0.5, 2.0, 1.0, 1.0), SMOOTH, "FX bus 2: second instance: Delay right time scale (x0.5..x2) while Link is off."),
    Bus2Dly2Bp => boolean("bus2_dly2_bp", "Bus 2 Delay 2 Band-pass", "2Dly2 BP", false, "FX bus 2: second instance: Delay: band-pass the repeats inside the loop."),
    Bus2Dly2BpFreq => float("bus2_dly2_bp_freq", "Bus 2 Delay 2 BP Freq", "2Dly2BPF", Unit::FreqHz, (100.0, 10_000.0, 1_000.0, 0.3), SMOOTH, "FX bus 2: second instance: Delay band-pass centre frequency."),
    Bus2Dly2BpQ => float("bus2_dly2_bp_q", "Bus 2 Delay 2 BP Q", "2Dly2BPQ", Unit::None, (0.5, 10.0, 1.0, 0.35), SMOOTH, "FX bus 2: second instance: Delay band-pass Q (low = wide)."),
    Bus2Fsh2Dir => choice("bus2_fsh2_dir", "Bus 2 Freq Shift 2 Direction", "2FSh2Dir", FSH_DIR_OPTIONS, 0, "FX bus 2: second instance: Frequency shifter stereo: both channels the same way, or the right one opposite."),
    Bus2Fsh2Bal => float("bus2_fsh2_bal", "Bus 2 Freq Shift 2 Balance", "2FSh2Bal", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Frequency shifter: 0 = the shift as set, 100 % = its mirror, 50 % = both sidebands."),
    Bus2Fsh2Delay => float("bus2_fsh2_delay", "Bus 2 Freq Shift 2 Delay", "2FSh2Dly", Unit::Seconds, (0.0, 1.0, 0.0, 0.35), SMOOTH, "FX bus 2: second instance: Frequency shifter delay in the feedback loop (pitched echoes). 0 = off."),
    Bus2Fsh2Sync => boolean("bus2_fsh2_sync", "Bus 2 Freq Shift 2 Delay Sync", "2FSh2Snc", false, "FX bus 2: second instance: Sync the frequency shifter delay to host tempo."),
    Bus2Fsh2Div => choice("bus2_fsh2_div", "Bus 2 Freq Shift 2 Delay Div", "2FSh2Div", LFO_DIV_OPTIONS, 8, "FX bus 2: second instance: Tempo-synced frequency shifter delay (up to 1 s)."),
    Bus2Fsh2Blur => float("bus2_fsh2_blur", "Bus 2 Freq Shift 2 Blur", "2FSh2Blr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "FX bus 2: second instance: Frequency shifter wow on the feedback delay (up to 8 ms)."),
    Bus2Fsh2Retrig => boolean("bus2_fsh2_retrig", "Bus 2 Freq Shift 2 Retrig", "2FSh2Rtg", false, "FX bus 2: second instance: Restart the frequency shifter oscillator on each note."),
    // Granular to Serum 2 level (appended).
    Osc1GrShape => choice("osc1_gr_shape", "Osc 1 Grain Shape", "O1 GShp", GR_SHAPE_OPTIONS, 0,
        "Osc 1 grain window shape: Classic uses the Grain Window choice (Hann, Tukey, Gauss); the others pick Welch, Blackman-Harris, Sinc, Triangle, Trapezoid, Exp Dec or Exp Dec Rev."),
    Osc1GrWinAmt => float("osc1_gr_win_amt", "Osc 1 Grain Window Amt", "O1 GWAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 1 grain window amount: 100 % = the full window shape, 0 % = rectangular (hard edges)."),
    Osc1GrWinAmtRand => float("osc1_gr_win_amt_rand", "Osc 1 Grain Window Amt Rand", "O1 GWAR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 per-grain random window amount (plus or minus around the amount)."),
    Osc1GrWinSkew => float("osc1_gr_win_skew", "Osc 1 Grain Window Skew", "O1 GWSk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 grain window skew: moves the window peak toward the grain start (negative) or end (positive)."),
    Osc1GrWinSkewRand => float("osc1_gr_win_skew_rand", "Osc 1 Grain Window Skew Rand", "O1 GWSR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 per-grain random window skew (plus or minus around the skew)."),
    Osc1GrLenRand => float("osc1_gr_len_rand", "Osc 1 Grain Length Rand", "O1 GLnR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 per-grain random length: at 100 % each grain is between half and twice the set length."),
    Osc1GrLevelRand => float("osc1_gr_level_rand", "Osc 1 Grain Level Rand", "O1 GLvR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 per-grain random level: at 100 % each grain plays anywhere between silent and full level."),
    Osc1GrRevAll => boolean("osc1_gr_rev_all", "Osc 1 Reverse Grains", "O1 GRvA", false,
        "Osc 1 reverse grains: flips the direction of every grain (on top of the random direction)."),
    Osc1GrDensMode => choice("osc1_gr_dens_mode", "Osc 1 Grain Density Mode", "O1 GDnM", GR_DENS_MODE_OPTIONS, 0,
        "Osc 1 density mode: Free = grains per second, Sync = one spawn per tempo division, Grains = keep a set number of grains playing."),
    Osc1GrDensDiv => choice("osc1_gr_dens_div", "Osc 1 Grain Density Div", "O1 GDnD", LFO_DIV_OPTIONS, 2,
        "Osc 1 spawn interval in Sync density mode."),
    Osc1GrGrains => float("osc1_gr_grains", "Osc 1 Grain Count", "O1 GCnt", Unit::None, (1.0, 64.0, 8.0, 0.5), 0.0,
        "Osc 1 grains playing at once in Grains density mode (the spawn rate follows the grain length)."),
    Osc1GrJump => boolean("osc1_gr_jump", "Osc 1 Grain Jump Start", "O1 GJmp", false,
        "Osc 1 jump start: spawns the full grain cloud at note start instead of building it up."),
    Osc1GrMax => int("osc1_gr_max", "Osc 1 Max Grains", "O1 GMax", Unit::None, (1, 256, 256),
        "Osc 1 most grains one voice plays at once, unison grains included; further spawns are skipped."),
    Osc1GrLenMode => choice("osc1_gr_len_mode", "Osc 1 Grain Length Mode", "O1 GLnM", GR_LEN_MODE_OPTIONS, 0,
        "Osc 1 length mode: Free = seconds, Sync = a tempo division, Percent = a share of the spawn period (not in Grains density mode)."),
    Osc1GrLenDiv => choice("osc1_gr_len_div", "Osc 1 Grain Length Div", "O1 GLnD", LFO_DIV_OPTIONS, 0,
        "Osc 1 grain length in Sync length mode (2 s at most)."),
    Osc1GrLenPct => float("osc1_gr_len_pct", "Osc 1 Grain Length Pct", "O1 GLnP", Unit::Percent, (0.01, 10.0, 2.0, 0.4), 0.0,
        "Osc 1 grain length in Percent length mode, as a share of the spawn period (200 % = two grains overlap)."),
    Osc1GrScanRange => choice("osc1_gr_scan_range", "Osc 1 Grain Scan Range", "O1 GScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 1 range of the Scan knob (plus or minus 200, 400 or 800 %)."),
    Osc1GrScanRev => boolean("osc1_gr_scan_rev", "Osc 1 Grain Scan Reverse", "O1 GScV", false,
        "Osc 1 reverses the scan direction."),
    Osc1GrScanKt => boolean("osc1_gr_scan_kt", "Osc 1 Grain Scan Key Track", "O1 GScK", false,
        "Osc 1 scan key tracking: the scan speed doubles per octave above C4 and halves per octave below."),
    Osc1GrScanMode => choice("osc1_gr_scan_mode", "Osc 1 Grain Scan Mode", "O1 GScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 1 scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass per Scan Div)."),
    Osc1GrScanDiv => choice("osc1_gr_scan_div", "Osc 1 Grain Scan Div", "O1 GScD", LFO_DIV_OPTIONS, 11,
        "Osc 1 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc1GrLoop => choice("osc1_gr_loop", "Osc 1 Grain Loop", "O1 GLop", LOOP_OPTIONS, 0,
        "Osc 1 granular loop: the scan wraps (Forward) or bounces (Ping-Pong) between Loop Start and Loop End; Off scans the whole sample."),
    Osc1GrLoopGrains => boolean("osc1_gr_loop_grains", "Osc 1 Loop Grains", "O1 GLpG", false,
        "Osc 1 loop grains: sample grains wrap between Loop Start and Loop End, crossfaded by Loop Fade."),
    Osc1GrUniStart => float("osc1_gr_uni_start", "Osc 1 Grain Unison Start", "O1 GUSt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 random position offset of each unison voice, drawn at note start."),
    Osc1GrUniSpan => float("osc1_gr_uni_span", "Osc 1 Grain Unison Span", "O1 GUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 1 fixed position spread across the unison voices."),
    Osc1GrUniSpawn => choice("osc1_gr_uni_spawn", "Osc 1 Grain Spawn Pattern", "O1 GUSn", GR_SPAWN_OPTIONS, 0,
        "Osc 1 when unison grains start: Together, Even (spread over the spawn period), Exp (gaps grow) or Random."),
    Osc2GrShape => choice("osc2_gr_shape", "Osc 2 Grain Shape", "O2 GShp", GR_SHAPE_OPTIONS, 0,
        "Osc 2 grain window shape: Classic uses the Grain Window choice (Hann, Tukey, Gauss); the others pick Welch, Blackman-Harris, Sinc, Triangle, Trapezoid, Exp Dec or Exp Dec Rev."),
    Osc2GrWinAmt => float("osc2_gr_win_amt", "Osc 2 Grain Window Amt", "O2 GWAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 2 grain window amount: 100 % = the full window shape, 0 % = rectangular (hard edges)."),
    Osc2GrWinAmtRand => float("osc2_gr_win_amt_rand", "Osc 2 Grain Window Amt Rand", "O2 GWAR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 per-grain random window amount (plus or minus around the amount)."),
    Osc2GrWinSkew => float("osc2_gr_win_skew", "Osc 2 Grain Window Skew", "O2 GWSk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 grain window skew: moves the window peak toward the grain start (negative) or end (positive)."),
    Osc2GrWinSkewRand => float("osc2_gr_win_skew_rand", "Osc 2 Grain Window Skew Rand", "O2 GWSR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 per-grain random window skew (plus or minus around the skew)."),
    Osc2GrLenRand => float("osc2_gr_len_rand", "Osc 2 Grain Length Rand", "O2 GLnR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 per-grain random length: at 100 % each grain is between half and twice the set length."),
    Osc2GrLevelRand => float("osc2_gr_level_rand", "Osc 2 Grain Level Rand", "O2 GLvR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 per-grain random level: at 100 % each grain plays anywhere between silent and full level."),
    Osc2GrRevAll => boolean("osc2_gr_rev_all", "Osc 2 Reverse Grains", "O2 GRvA", false,
        "Osc 2 reverse grains: flips the direction of every grain (on top of the random direction)."),
    Osc2GrDensMode => choice("osc2_gr_dens_mode", "Osc 2 Grain Density Mode", "O2 GDnM", GR_DENS_MODE_OPTIONS, 0,
        "Osc 2 density mode: Free = grains per second, Sync = one spawn per tempo division, Grains = keep a set number of grains playing."),
    Osc2GrDensDiv => choice("osc2_gr_dens_div", "Osc 2 Grain Density Div", "O2 GDnD", LFO_DIV_OPTIONS, 2,
        "Osc 2 spawn interval in Sync density mode."),
    Osc2GrGrains => float("osc2_gr_grains", "Osc 2 Grain Count", "O2 GCnt", Unit::None, (1.0, 64.0, 8.0, 0.5), 0.0,
        "Osc 2 grains playing at once in Grains density mode (the spawn rate follows the grain length)."),
    Osc2GrJump => boolean("osc2_gr_jump", "Osc 2 Grain Jump Start", "O2 GJmp", false,
        "Osc 2 jump start: spawns the full grain cloud at note start instead of building it up."),
    Osc2GrMax => int("osc2_gr_max", "Osc 2 Max Grains", "O2 GMax", Unit::None, (1, 256, 256),
        "Osc 2 most grains one voice plays at once, unison grains included; further spawns are skipped."),
    Osc2GrLenMode => choice("osc2_gr_len_mode", "Osc 2 Grain Length Mode", "O2 GLnM", GR_LEN_MODE_OPTIONS, 0,
        "Osc 2 length mode: Free = seconds, Sync = a tempo division, Percent = a share of the spawn period (not in Grains density mode)."),
    Osc2GrLenDiv => choice("osc2_gr_len_div", "Osc 2 Grain Length Div", "O2 GLnD", LFO_DIV_OPTIONS, 0,
        "Osc 2 grain length in Sync length mode (2 s at most)."),
    Osc2GrLenPct => float("osc2_gr_len_pct", "Osc 2 Grain Length Pct", "O2 GLnP", Unit::Percent, (0.01, 10.0, 2.0, 0.4), 0.0,
        "Osc 2 grain length in Percent length mode, as a share of the spawn period (200 % = two grains overlap)."),
    Osc2GrScanRange => choice("osc2_gr_scan_range", "Osc 2 Grain Scan Range", "O2 GScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 2 range of the Scan knob (plus or minus 200, 400 or 800 %)."),
    Osc2GrScanRev => boolean("osc2_gr_scan_rev", "Osc 2 Grain Scan Reverse", "O2 GScV", false,
        "Osc 2 reverses the scan direction."),
    Osc2GrScanKt => boolean("osc2_gr_scan_kt", "Osc 2 Grain Scan Key Track", "O2 GScK", false,
        "Osc 2 scan key tracking: the scan speed doubles per octave above C4 and halves per octave below."),
    Osc2GrScanMode => choice("osc2_gr_scan_mode", "Osc 2 Grain Scan Mode", "O2 GScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 2 scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass per Scan Div)."),
    Osc2GrScanDiv => choice("osc2_gr_scan_div", "Osc 2 Grain Scan Div", "O2 GScD", LFO_DIV_OPTIONS, 11,
        "Osc 2 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc2GrLoop => choice("osc2_gr_loop", "Osc 2 Grain Loop", "O2 GLop", LOOP_OPTIONS, 0,
        "Osc 2 granular loop: the scan wraps (Forward) or bounces (Ping-Pong) between Loop Start and Loop End; Off scans the whole sample."),
    Osc2GrLoopGrains => boolean("osc2_gr_loop_grains", "Osc 2 Loop Grains", "O2 GLpG", false,
        "Osc 2 loop grains: sample grains wrap between Loop Start and Loop End, crossfaded by Loop Fade."),
    Osc2GrUniStart => float("osc2_gr_uni_start", "Osc 2 Grain Unison Start", "O2 GUSt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 random position offset of each unison voice, drawn at note start."),
    Osc2GrUniSpan => float("osc2_gr_uni_span", "Osc 2 Grain Unison Span", "O2 GUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 2 fixed position spread across the unison voices."),
    Osc2GrUniSpawn => choice("osc2_gr_uni_spawn", "Osc 2 Grain Spawn Pattern", "O2 GUSn", GR_SPAWN_OPTIONS, 0,
        "Osc 2 when unison grains start: Together, Even (spread over the spawn period), Exp (gaps grow) or Random."),
    Osc3GrShape => choice("osc3_gr_shape", "Osc 3 Grain Shape", "O3 GShp", GR_SHAPE_OPTIONS, 0,
        "Osc 3 grain window shape: Classic uses the Grain Window choice (Hann, Tukey, Gauss); the others pick Welch, Blackman-Harris, Sinc, Triangle, Trapezoid, Exp Dec or Exp Dec Rev."),
    Osc3GrWinAmt => float("osc3_gr_win_amt", "Osc 3 Grain Window Amt", "O3 GWAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 3 grain window amount: 100 % = the full window shape, 0 % = rectangular (hard edges)."),
    Osc3GrWinAmtRand => float("osc3_gr_win_amt_rand", "Osc 3 Grain Window Amt Rand", "O3 GWAR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 per-grain random window amount (plus or minus around the amount)."),
    Osc3GrWinSkew => float("osc3_gr_win_skew", "Osc 3 Grain Window Skew", "O3 GWSk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 grain window skew: moves the window peak toward the grain start (negative) or end (positive)."),
    Osc3GrWinSkewRand => float("osc3_gr_win_skew_rand", "Osc 3 Grain Window Skew Rand", "O3 GWSR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 per-grain random window skew (plus or minus around the skew)."),
    Osc3GrLenRand => float("osc3_gr_len_rand", "Osc 3 Grain Length Rand", "O3 GLnR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 per-grain random length: at 100 % each grain is between half and twice the set length."),
    Osc3GrLevelRand => float("osc3_gr_level_rand", "Osc 3 Grain Level Rand", "O3 GLvR", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 per-grain random level: at 100 % each grain plays anywhere between silent and full level."),
    Osc3GrRevAll => boolean("osc3_gr_rev_all", "Osc 3 Reverse Grains", "O3 GRvA", false,
        "Osc 3 reverse grains: flips the direction of every grain (on top of the random direction)."),
    Osc3GrDensMode => choice("osc3_gr_dens_mode", "Osc 3 Grain Density Mode", "O3 GDnM", GR_DENS_MODE_OPTIONS, 0,
        "Osc 3 density mode: Free = grains per second, Sync = one spawn per tempo division, Grains = keep a set number of grains playing."),
    Osc3GrDensDiv => choice("osc3_gr_dens_div", "Osc 3 Grain Density Div", "O3 GDnD", LFO_DIV_OPTIONS, 2,
        "Osc 3 spawn interval in Sync density mode."),
    Osc3GrGrains => float("osc3_gr_grains", "Osc 3 Grain Count", "O3 GCnt", Unit::None, (1.0, 64.0, 8.0, 0.5), 0.0,
        "Osc 3 grains playing at once in Grains density mode (the spawn rate follows the grain length)."),
    Osc3GrJump => boolean("osc3_gr_jump", "Osc 3 Grain Jump Start", "O3 GJmp", false,
        "Osc 3 jump start: spawns the full grain cloud at note start instead of building it up."),
    Osc3GrMax => int("osc3_gr_max", "Osc 3 Max Grains", "O3 GMax", Unit::None, (1, 256, 256),
        "Osc 3 most grains one voice plays at once, unison grains included; further spawns are skipped."),
    Osc3GrLenMode => choice("osc3_gr_len_mode", "Osc 3 Grain Length Mode", "O3 GLnM", GR_LEN_MODE_OPTIONS, 0,
        "Osc 3 length mode: Free = seconds, Sync = a tempo division, Percent = a share of the spawn period (not in Grains density mode)."),
    Osc3GrLenDiv => choice("osc3_gr_len_div", "Osc 3 Grain Length Div", "O3 GLnD", LFO_DIV_OPTIONS, 0,
        "Osc 3 grain length in Sync length mode (2 s at most)."),
    Osc3GrLenPct => float("osc3_gr_len_pct", "Osc 3 Grain Length Pct", "O3 GLnP", Unit::Percent, (0.01, 10.0, 2.0, 0.4), 0.0,
        "Osc 3 grain length in Percent length mode, as a share of the spawn period (200 % = two grains overlap)."),
    Osc3GrScanRange => choice("osc3_gr_scan_range", "Osc 3 Grain Scan Range", "O3 GScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 3 range of the Scan knob (plus or minus 200, 400 or 800 %)."),
    Osc3GrScanRev => boolean("osc3_gr_scan_rev", "Osc 3 Grain Scan Reverse", "O3 GScV", false,
        "Osc 3 reverses the scan direction."),
    Osc3GrScanKt => boolean("osc3_gr_scan_kt", "Osc 3 Grain Scan Key Track", "O3 GScK", false,
        "Osc 3 scan key tracking: the scan speed doubles per octave above C4 and halves per octave below."),
    Osc3GrScanMode => choice("osc3_gr_scan_mode", "Osc 3 Grain Scan Mode", "O3 GScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 3 scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass per Scan Div)."),
    Osc3GrScanDiv => choice("osc3_gr_scan_div", "Osc 3 Grain Scan Div", "O3 GScD", LFO_DIV_OPTIONS, 11,
        "Osc 3 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc3GrLoop => choice("osc3_gr_loop", "Osc 3 Grain Loop", "O3 GLop", LOOP_OPTIONS, 0,
        "Osc 3 granular loop: the scan wraps (Forward) or bounces (Ping-Pong) between Loop Start and Loop End; Off scans the whole sample."),
    Osc3GrLoopGrains => boolean("osc3_gr_loop_grains", "Osc 3 Loop Grains", "O3 GLpG", false,
        "Osc 3 loop grains: sample grains wrap between Loop Start and Loop End, crossfaded by Loop Fade."),
    Osc3GrUniStart => float("osc3_gr_uni_start", "Osc 3 Grain Unison Start", "O3 GUSt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 random position offset of each unison voice, drawn at note start."),
    Osc3GrUniSpan => float("osc3_gr_uni_span", "Osc 3 Grain Unison Span", "O3 GUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Osc 3 fixed position spread across the unison voices."),
    Osc3GrUniSpawn => choice("osc3_gr_uni_spawn", "Osc 3 Grain Spawn Pattern", "O3 GUSn", GR_SPAWN_OPTIONS, 0,
        "Osc 3 when unison grains start: Together, Even (spread over the spawn period), Exp (gaps grow) or Random."),
    // Spectral to Serum 2 level (appended).
    Osc1SpScanRange => choice("osc1_sp_scan_range", "Osc 1 Spectral Scan Range", "O1 SScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 1 range of the spectral Speed knob (plus or minus 200, 400 or 800 %)."),
    Osc1SpScanRev => boolean("osc1_sp_scan_rev", "Osc 1 Spectral Scan Reverse", "O1 SScV", false,
        "Osc 1 reverses the spectral scan direction."),
    Osc1SpScanKt => boolean("osc1_sp_scan_kt", "Osc 1 Spectral Scan Key Track", "O1 SScK", false,
        "Osc 1 spectral scan key tracking: the speed doubles per octave above C4 and halves per octave below."),
    Osc1SpScanMode => choice("osc1_sp_scan_mode", "Osc 1 Spectral Scan Mode", "O1 SScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 1 spectral scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass through the sample or loop per Scan Div)."),
    Osc1SpScanDiv => choice("osc1_sp_scan_div", "Osc 1 Spectral Scan Div", "O1 SScD", LFO_DIV_OPTIONS, 11,
        "Osc 1 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc1SpLoop => choice("osc1_sp_loop", "Osc 1 Spectral Loop", "O1 SLop", LOOP_OPTIONS, 0,
        "Osc 1 spectral sample loop between Loop Start and Loop End (Forward crossfades by Loop Fade); Off bounces at the sample ends."),
    Osc1SpTransients => boolean("osc1_sp_transients", "Osc 1 Spectral Transients", "O1 STrn", false,
        "Osc 1 keeps attacks crisp when stretching: detected onsets restart the resynthesis phases."),
    Osc1SpFltMode => choice("osc1_sp_flt_mode", "Osc 1 Spectral Filter", "O1 SFlt", SP_FLT_MODE_OPTIONS, 0,
        "Osc 1 spectral filter mask: low/high/band pass, notch, harmonic comb, formants, or the harmonics of the oscillator's wavetable frame at Position."),
    Osc1SpFltCut => float("osc1_sp_flt_cut", "Osc 1 Spectral Filter Cut", "O1 SFCt", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), 0.0,
        "Osc 1 spectral filter cutoff (comb and wavetable: the spacing of the peaks)."),
    Osc1SpFltSharp => float("osc1_sp_flt_sharp", "Osc 1 Spectral Filter Sharp", "O1 SFSh", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Osc 1 spectral filter sharpness: steeper slopes, narrower bands and peaks."),
    Osc1SpFltMix => float("osc1_sp_flt_mix", "Osc 1 Spectral Filter Mix", "O1 SFMx", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 1 spectral filter wet/dry."),
    Osc2SpScanRange => choice("osc2_sp_scan_range", "Osc 2 Spectral Scan Range", "O2 SScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 2 range of the spectral Speed knob (plus or minus 200, 400 or 800 %)."),
    Osc2SpScanRev => boolean("osc2_sp_scan_rev", "Osc 2 Spectral Scan Reverse", "O2 SScV", false,
        "Osc 2 reverses the spectral scan direction."),
    Osc2SpScanKt => boolean("osc2_sp_scan_kt", "Osc 2 Spectral Scan Key Track", "O2 SScK", false,
        "Osc 2 spectral scan key tracking: the speed doubles per octave above C4 and halves per octave below."),
    Osc2SpScanMode => choice("osc2_sp_scan_mode", "Osc 2 Spectral Scan Mode", "O2 SScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 2 spectral scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass through the sample or loop per Scan Div)."),
    Osc2SpScanDiv => choice("osc2_sp_scan_div", "Osc 2 Spectral Scan Div", "O2 SScD", LFO_DIV_OPTIONS, 11,
        "Osc 2 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc2SpLoop => choice("osc2_sp_loop", "Osc 2 Spectral Loop", "O2 SLop", LOOP_OPTIONS, 0,
        "Osc 2 spectral sample loop between Loop Start and Loop End (Forward crossfades by Loop Fade); Off bounces at the sample ends."),
    Osc2SpTransients => boolean("osc2_sp_transients", "Osc 2 Spectral Transients", "O2 STrn", false,
        "Osc 2 keeps attacks crisp when stretching: detected onsets restart the resynthesis phases."),
    Osc2SpFltMode => choice("osc2_sp_flt_mode", "Osc 2 Spectral Filter", "O2 SFlt", SP_FLT_MODE_OPTIONS, 0,
        "Osc 2 spectral filter mask: low/high/band pass, notch, harmonic comb, formants, or the harmonics of the oscillator's wavetable frame at Position."),
    Osc2SpFltCut => float("osc2_sp_flt_cut", "Osc 2 Spectral Filter Cut", "O2 SFCt", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), 0.0,
        "Osc 2 spectral filter cutoff (comb and wavetable: the spacing of the peaks)."),
    Osc2SpFltSharp => float("osc2_sp_flt_sharp", "Osc 2 Spectral Filter Sharp", "O2 SFSh", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Osc 2 spectral filter sharpness: steeper slopes, narrower bands and peaks."),
    Osc2SpFltMix => float("osc2_sp_flt_mix", "Osc 2 Spectral Filter Mix", "O2 SFMx", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 2 spectral filter wet/dry."),
    Osc3SpScanRange => choice("osc3_sp_scan_range", "Osc 3 Spectral Scan Range", "O3 SScR", GR_SCAN_RANGE_OPTIONS, 0,
        "Osc 3 range of the spectral Speed knob (plus or minus 200, 400 or 800 %)."),
    Osc3SpScanRev => boolean("osc3_sp_scan_rev", "Osc 3 Spectral Scan Reverse", "O3 SScV", false,
        "Osc 3 reverses the spectral scan direction."),
    Osc3SpScanKt => boolean("osc3_sp_scan_kt", "Osc 3 Spectral Scan Key Track", "O3 SScK", false,
        "Osc 3 spectral scan key tracking: the speed doubles per octave above C4 and halves per octave below."),
    Osc3SpScanMode => choice("osc3_sp_scan_mode", "Osc 3 Spectral Scan Mode", "O3 SScM", GR_SCAN_MODE_OPTIONS, 0,
        "Osc 3 spectral scan mode: Free, Lock (speed follows the host tempo, 120 BPM = as set) or Bars (one pass through the sample or loop per Scan Div)."),
    Osc3SpScanDiv => choice("osc3_sp_scan_div", "Osc 3 Spectral Scan Div", "O3 SScD", LFO_DIV_OPTIONS, 11,
        "Osc 3 time for one pass through the sample (or loop region) in Bars scan mode."),
    Osc3SpLoop => choice("osc3_sp_loop", "Osc 3 Spectral Loop", "O3 SLop", LOOP_OPTIONS, 0,
        "Osc 3 spectral sample loop between Loop Start and Loop End (Forward crossfades by Loop Fade); Off bounces at the sample ends."),
    Osc3SpTransients => boolean("osc3_sp_transients", "Osc 3 Spectral Transients", "O3 STrn", false,
        "Osc 3 keeps attacks crisp when stretching: detected onsets restart the resynthesis phases."),
    Osc3SpFltMode => choice("osc3_sp_flt_mode", "Osc 3 Spectral Filter", "O3 SFlt", SP_FLT_MODE_OPTIONS, 0,
        "Osc 3 spectral filter mask: low/high/band pass, notch, harmonic comb, formants, or the harmonics of the oscillator's wavetable frame at Position."),
    Osc3SpFltCut => float("osc3_sp_flt_cut", "Osc 3 Spectral Filter Cut", "O3 SFCt", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), 0.0,
        "Osc 3 spectral filter cutoff (comb and wavetable: the spacing of the peaks)."),
    Osc3SpFltSharp => float("osc3_sp_flt_sharp", "Osc 3 Spectral Filter Sharp", "O3 SFSh", Unit::Percent, (0.0, 1.0, 0.5, 1.0), 0.0,
        "Osc 3 spectral filter sharpness: steeper slopes, narrower bands and peaks."),
    Osc3SpFltMix => float("osc3_sp_flt_mix", "Osc 3 Spectral Filter Mix", "O3 SFMx", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Osc 3 spectral filter wet/dry."),
    Drift => float("drift", "Analog Drift", "Drift", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Slow analog-style instability per voice: each oscillator wanders up to about 8 cents in pitch plus 3 cents fixed per note, and its wavetable position by under half a frame. The sub drifts only when it follows Osc 1. Unison lanes drift together; mono legato keeps the offset of the voice start. The random start is new for every note played, so it is not repeatable between runs. 0 % costs nothing (modulatable)."),
    Osc1UniMode => choice("osc1_uni_mode", "Osc 1 Unison Mode", "O1 UMod", UNI_MODE_OPTIONS, 0,
        "Unison: detune distribution. Curve follows Unison Curve; Super keeps the center tight and throws the outer voices far out; Inverse bunches the outer voices near the full detune; Random gives every voice a new random detune per note."),
    Osc1UniDrift => float("osc1_uni_drift", "Osc 1 Unison Drift", "O1 UDrf", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Unison: slow independent pitch wander of every unison voice, up to about 8 cents. 0 % costs nothing."),
    Osc2UniMode => choice("osc2_uni_mode", "Osc 2 Unison Mode", "O2 UMod", UNI_MODE_OPTIONS, 0,
        "Unison: detune distribution. Curve follows Unison Curve; Super keeps the center tight and throws the outer voices far out; Inverse bunches the outer voices near the full detune; Random gives every voice a new random detune per note."),
    Osc2UniDrift => float("osc2_uni_drift", "Osc 2 Unison Drift", "O2 UDrf", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Unison: slow independent pitch wander of every unison voice, up to about 8 cents. 0 % costs nothing."),
    Osc3UniMode => choice("osc3_uni_mode", "Osc 3 Unison Mode", "O3 UMod", UNI_MODE_OPTIONS, 0,
        "Unison: detune distribution. Curve follows Unison Curve; Super keeps the center tight and throws the outer voices far out; Inverse bunches the outer voices near the full detune; Random gives every voice a new random detune per note."),
    Osc3UniDrift => float("osc3_uni_drift", "Osc 3 Unison Drift", "O3 UDrf", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Unison: slow independent pitch wander of every unison voice, up to about 8 cents. 0 % costs nothing."),

    // Wave 1A: LFO 9–10 + LFO Extended Shape (Classic / Rössler / Path), Direction, Mono, Anchor.
    Lfo9Shape => choice("lfo9_shape", "LFO 9 Shape", "L9 Shp", LFO_SHAPE_OPTIONS, 0, "LFO 9 waveform shape."),
    Lfo9Mode => choice("lfo9_mode", "LFO 9 Mode", "L9 Mode", LFO_MODE_OPTIONS, 1, "LFO 9 trigger mode (Free, Retrig, Env)."),
    Lfo9Sync => boolean("lfo9_sync", "LFO 9 Sync", "L9 Sync", false, "Sync LFO 9 rate to host tempo/beats."),
    Lfo9Rate => float("lfo9_rate", "LFO 9 Rate", "L9 Rate", Unit::FreqHz, (0.02, 40.0, 1.0, 0.25), SMOOTH, "LFO 9 free rate in Hz."),
    Lfo9Div => choice("lfo9_div", "LFO 9 Sync Div", "L9 Div", LFO_DIV_OPTIONS, 8, "LFO 9 tempo-synced musical division."),
    Lfo9Phase => float("lfo9_phase", "LFO 9 Phase", "L9 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 9 phase offset."),
    Lfo9Delay => float("lfo9_delay", "LFO 9 Delay", "L9 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 9 delay before fade-in."),
    Lfo9Rise => float("lfo9_rise", "LFO 9 Rise", "L9 Rise", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 9 fade-in rise time."),
    Lfo9Smooth => float("lfo9_smooth", "LFO 9 Smooth", "L9 Smth", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 9 output smoothing."),

    Lfo10Shape => choice("lfo10_shape", "LFO 10 Shape", "L10 Shp", LFO_SHAPE_OPTIONS, 0, "LFO 10 waveform shape."),
    Lfo10Mode => choice("lfo10_mode", "LFO 10 Mode", "L10 Mod", LFO_MODE_OPTIONS, 1, "LFO 10 trigger mode (Free, Retrig, Env)."),
    Lfo10Sync => boolean("lfo10_sync", "LFO 10 Sync", "L10 Snc", false, "Sync LFO 10 rate to host tempo/beats."),
    Lfo10Rate => float("lfo10_rate", "LFO 10 Rate", "L10 Rte", Unit::FreqHz, (0.02, 40.0, 1.0, 0.25), SMOOTH, "LFO 10 free rate in Hz."),
    Lfo10Div => choice("lfo10_div", "LFO 10 Sync Div", "L10 Div", LFO_DIV_OPTIONS, 8, "LFO 10 tempo-synced musical division."),
    Lfo10Phase => float("lfo10_phase", "LFO 10 Phase", "L10 Phs", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 10 phase offset."),
    Lfo10Delay => float("lfo10_delay", "LFO 10 Delay", "L10 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 10 delay before fade-in."),
    Lfo10Rise => float("lfo10_rise", "LFO 10 Rise", "L10 Ris", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "LFO 10 fade-in rise time."),
    Lfo10Smooth => float("lfo10_smooth", "LFO 10 Smooth", "L10 Smt", Unit::LfoSmooth, (0.0, 1.0, 0.0, 1.0), SMOOTH, "LFO 10 output smoothing."),

    Lfo1ExtShape => choice("lfo1_ext_shape", "LFO 1 Ext Shape", "L1 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 1 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo1Dir => choice("lfo1_dir", "LFO 1 Direction", "L1 Dir", LFO_DIR_OPTIONS, 0, "LFO 1 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo1Mono => boolean("lfo1_mono", "LFO 1 Mono", "L1 Mono", false, "Share LFO 1 across all voices instead of running per-voice."),
    Lfo1Anchor => boolean("lfo1_anchor", "LFO 1 Anchor", "L1 Anc", false, "Lock synced LFO 1 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo2ExtShape => choice("lfo2_ext_shape", "LFO 2 Ext Shape", "L2 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 2 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo2Dir => choice("lfo2_dir", "LFO 2 Direction", "L2 Dir", LFO_DIR_OPTIONS, 0, "LFO 2 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo2Mono => boolean("lfo2_mono", "LFO 2 Mono", "L2 Mono", false, "Share LFO 2 across all voices instead of running per-voice."),
    Lfo2Anchor => boolean("lfo2_anchor", "LFO 2 Anchor", "L2 Anc", false, "Lock synced LFO 2 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo3ExtShape => choice("lfo3_ext_shape", "LFO 3 Ext Shape", "L3 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 3 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo3Dir => choice("lfo3_dir", "LFO 3 Direction", "L3 Dir", LFO_DIR_OPTIONS, 0, "LFO 3 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo3Mono => boolean("lfo3_mono", "LFO 3 Mono", "L3 Mono", false, "Share LFO 3 across all voices instead of running per-voice."),
    Lfo3Anchor => boolean("lfo3_anchor", "LFO 3 Anchor", "L3 Anc", false, "Lock synced LFO 3 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo4ExtShape => choice("lfo4_ext_shape", "LFO 4 Ext Shape", "L4 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 4 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo4Dir => choice("lfo4_dir", "LFO 4 Direction", "L4 Dir", LFO_DIR_OPTIONS, 0, "LFO 4 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo4Mono => boolean("lfo4_mono", "LFO 4 Mono", "L4 Mono", false, "Share LFO 4 across all voices instead of running per-voice."),
    Lfo4Anchor => boolean("lfo4_anchor", "LFO 4 Anchor", "L4 Anc", false, "Lock synced LFO 4 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo5ExtShape => choice("lfo5_ext_shape", "LFO 5 Ext Shape", "L5 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 5 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo5Dir => choice("lfo5_dir", "LFO 5 Direction", "L5 Dir", LFO_DIR_OPTIONS, 0, "LFO 5 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo5Mono => boolean("lfo5_mono", "LFO 5 Mono", "L5 Mono", false, "Share LFO 5 across all voices instead of running per-voice."),
    Lfo5Anchor => boolean("lfo5_anchor", "LFO 5 Anchor", "L5 Anc", false, "Lock synced LFO 5 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo6ExtShape => choice("lfo6_ext_shape", "LFO 6 Ext Shape", "L6 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 6 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo6Dir => choice("lfo6_dir", "LFO 6 Direction", "L6 Dir", LFO_DIR_OPTIONS, 0, "LFO 6 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo6Mono => boolean("lfo6_mono", "LFO 6 Mono", "L6 Mono", false, "Share LFO 6 across all voices instead of running per-voice."),
    Lfo6Anchor => boolean("lfo6_anchor", "LFO 6 Anchor", "L6 Anc", false, "Lock synced LFO 6 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo7ExtShape => choice("lfo7_ext_shape", "LFO 7 Ext Shape", "L7 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 7 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo7Dir => choice("lfo7_dir", "LFO 7 Direction", "L7 Dir", LFO_DIR_OPTIONS, 0, "LFO 7 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo7Mono => boolean("lfo7_mono", "LFO 7 Mono", "L7 Mono", false, "Share LFO 7 across all voices instead of running per-voice."),
    Lfo7Anchor => boolean("lfo7_anchor", "LFO 7 Anchor", "L7 Anc", false, "Lock synced LFO 7 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo8ExtShape => choice("lfo8_ext_shape", "LFO 8 Ext Shape", "L8 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 8 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo8Dir => choice("lfo8_dir", "LFO 8 Direction", "L8 Dir", LFO_DIR_OPTIONS, 0, "LFO 8 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo8Mono => boolean("lfo8_mono", "LFO 8 Mono", "L8 Mono", false, "Share LFO 8 across all voices instead of running per-voice."),
    Lfo8Anchor => boolean("lfo8_anchor", "LFO 8 Anchor", "L8 Anc", false, "Lock synced LFO 8 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo9ExtShape => choice("lfo9_ext_shape", "LFO 9 Ext Shape", "L9 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 9 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo9Dir => choice("lfo9_dir", "LFO 9 Direction", "L9 Dir", LFO_DIR_OPTIONS, 0, "LFO 9 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo9Mono => boolean("lfo9_mono", "LFO 9 Mono", "L9 Mono", false, "Share LFO 9 across all voices instead of running per-voice."),
    Lfo9Anchor => boolean("lfo9_anchor", "LFO 9 Anchor", "L9 Anc", false, "Lock synced LFO 9 phase to the DAW bar/beat clock even in Retrig mode."),

    Lfo10ExtShape => choice("lfo10_ext_shape", "LFO 10 Ext Shape", "L10 Ext", LFO_EXT_SHAPE_OPTIONS, 0, "LFO 10 extended topology (Classic, Rössler 2D chaos, or 2D Path X/Y)."),
    Lfo10Dir => choice("lfo10_dir", "LFO 10 Direction", "L10 Dir", LFO_DIR_OPTIONS, 0, "LFO 10 phase direction (Forward, Reverse, Ping-Pong)."),
    Lfo10Mono => boolean("lfo10_mono", "LFO 10 Mono", "L10 Mno", false, "Share LFO 10 across all voices instead of running per-voice."),
    Lfo10Anchor => boolean("lfo10_anchor", "LFO 10 Anchor", "L10 Anc", false, "Lock synced LFO 10 phase to the DAW bar/beat clock even in Retrig mode."),

    // Wave 1B: DAHDSR Envelope Delay, Hold, Segment Curves, Tempo Sync, Per-Env Legato (Env 1..6).
    Env1Delay => float("env1_delay", "Env 1 Delay", "E1 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Amp envelope pre-attack delay in seconds."),
    Env1Hold => float("env1_hold", "Env 1 Hold", "E1 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Amp envelope peak hold time before decay."),
    Env1AtkCurve => float("env1_atk_curve", "Env 1 Atk Curve", "E1 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Amp envelope attack segment curve (-1 concave .. +1 convex)."),
    Env1DecCurve => float("env1_dec_curve", "Env 1 Dec Curve", "E1 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Amp envelope decay segment curve (-1 fast .. +1 slow)."),
    Env1RelCurve => float("env1_rel_curve", "Env 1 Rel Curve", "E1 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Amp envelope release segment curve (-1 fast .. +1 slow)."),
    Env1Sync => boolean("env1_sync", "Env 1 Sync", "E1 Sync", false, "Scale Amp envelope times inversely with host tempo (120 BPM = 1x)."),
    Env1Legato => boolean("env1_legato", "Env 1 Legato", "E1 Leg", false, "Keep Amp envelope stage across legato / retriggered notes."),

    Env2Delay => float("env2_delay", "Env 2 Delay", "E2 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 2 pre-attack delay in seconds."),
    Env2Hold => float("env2_hold", "Env 2 Hold", "E2 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 2 peak hold time before decay."),
    Env2AtkCurve => float("env2_atk_curve", "Env 2 Atk Curve", "E2 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 2 attack segment curve."),
    Env2DecCurve => float("env2_dec_curve", "Env 2 Dec Curve", "E2 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 2 decay segment curve."),
    Env2RelCurve => float("env2_rel_curve", "Env 2 Rel Curve", "E2 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 2 release segment curve."),
    Env2Sync => boolean("env2_sync", "Env 2 Sync", "E2 Sync", false, "Scale Env 2 times inversely with host tempo (120 BPM = 1x)."),
    Env2Legato => boolean("env2_legato", "Env 2 Legato", "E2 Leg", false, "Keep Env 2 stage across legato / retriggered notes."),

    Env3Delay => float("env3_delay", "Env 3 Delay", "E3 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 3 pre-attack delay in seconds."),
    Env3Hold => float("env3_hold", "Env 3 Hold", "E3 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 3 peak hold time before decay."),
    Env3AtkCurve => float("env3_atk_curve", "Env 3 Atk Curve", "E3 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 3 attack segment curve."),
    Env3DecCurve => float("env3_dec_curve", "Env 3 Dec Curve", "E3 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 3 decay segment curve."),
    Env3RelCurve => float("env3_rel_curve", "Env 3 Rel Curve", "E3 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 3 release segment curve."),
    Env3Sync => boolean("env3_sync", "Env 3 Sync", "E3 Sync", false, "Scale Env 3 times inversely with host tempo (120 BPM = 1x)."),
    Env3Legato => boolean("env3_legato", "Env 3 Legato", "E3 Leg", false, "Keep Env 3 stage across legato / retriggered notes."),

    Env4Delay => float("env4_delay", "Env 4 Delay", "E4 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 4 pre-attack delay in seconds."),
    Env4Hold => float("env4_hold", "Env 4 Hold", "E4 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 4 peak hold time before decay."),
    Env4AtkCurve => float("env4_atk_curve", "Env 4 Atk Curve", "E4 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 4 attack segment curve."),
    Env4DecCurve => float("env4_dec_curve", "Env 4 Dec Curve", "E4 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 4 decay segment curve."),
    Env4RelCurve => float("env4_rel_curve", "Env 4 Rel Curve", "E4 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 4 release segment curve."),
    Env4Sync => boolean("env4_sync", "Env 4 Sync", "E4 Sync", false, "Scale Env 4 times inversely with host tempo (120 BPM = 1x)."),
    Env4Legato => boolean("env4_legato", "Env 4 Legato", "E4 Leg", false, "Keep Env 4 stage across legato / retriggered notes."),

    Env5Delay => float("env5_delay", "Env 5 Delay", "E5 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 5 pre-attack delay in seconds."),
    Env5Hold => float("env5_hold", "Env 5 Hold", "E5 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 5 peak hold time before decay."),
    Env5AtkCurve => float("env5_atk_curve", "Env 5 Atk Curve", "E5 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 5 attack segment curve."),
    Env5DecCurve => float("env5_dec_curve", "Env 5 Dec Curve", "E5 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 5 decay segment curve."),
    Env5RelCurve => float("env5_rel_curve", "Env 5 Rel Curve", "E5 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 5 release segment curve."),
    Env5Sync => boolean("env5_sync", "Env 5 Sync", "E5 Sync", false, "Scale Env 5 times inversely with host tempo (120 BPM = 1x)."),
    Env5Legato => boolean("env5_legato", "Env 5 Legato", "E5 Leg", false, "Keep Env 5 stage across legato / retriggered notes."),

    Env6Delay => float("env6_delay", "Env 6 Delay", "E6 Dly", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 6 pre-attack delay in seconds."),
    Env6Hold => float("env6_hold", "Env 6 Hold", "E6 Hold", Unit::Seconds, (0.0, 4.0, 0.0, 0.35), 0.0, "Env 6 peak hold time before decay."),
    Env6AtkCurve => float("env6_atk_curve", "Env 6 Atk Curve", "E6 AtkC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 6 attack segment curve."),
    Env6DecCurve => float("env6_dec_curve", "Env 6 Dec Curve", "E6 DecC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 6 decay segment curve."),
    Env6RelCurve => float("env6_rel_curve", "Env 6 Rel Curve", "E6 RelC", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), 0.0, "Env 6 release segment curve."),
    Env6Sync => boolean("env6_sync", "Env 6 Sync", "E6 Sync", false, "Scale Env 6 times inversely with host tempo (120 BPM = 1x)."),
    Env6Legato => boolean("env6_legato", "Env 6 Legato", "E6 Leg", false, "Keep Env 6 stage across legato / retriggered notes."),

    // Extended Serum-2-parity Filter controls & source F1<->F2 blend (Wave 1C).
    Flt1ExtType => choice("flt1_ext_type", "Filter 1 Ext Type", "F1 Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Filter 1 extended Serum-2-parity algorithm (Classic uses Filter 1 Type)."),
    Flt1Morph => float("flt1_morph", "Filter 1 Morph", "F1 Mrph", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Filter 1 morph / heat / damping / balance parameter."),
    Flt1Level => float("flt1_level", "Filter 1 Level", "F1 Lvl", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 1 output trim level in dB."),
    Flt1Clean => boolean("flt1_clean", "Filter 1 Clean", "F1 Cln", false,
        "Filter 1 pre-attenuation clean headroom mode."),

    Flt2ExtType => choice("flt2_ext_type", "Filter 2 Ext Type", "F2 Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Filter 2 extended Serum-2-parity algorithm (Classic uses Filter 2 Type)."),
    Flt2Morph => float("flt2_morph", "Filter 2 Morph", "F2 Mrph", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Filter 2 morph / heat / damping / balance parameter."),
    Flt2Level => float("flt2_level", "Filter 2 Level", "F2 Lvl", Unit::Db, (-24.0, 24.0, 0.0, 1.0), SMOOTH,
        "Filter 2 output trim level in dB."),
    Flt2Clean => boolean("flt2_clean", "Filter 2 Clean", "F2 Cln", false,
        "Filter 2 pre-attenuation clean headroom mode."),

    FltEnvUntie => boolean("flt_env_untie", "Filter Env Untie", "FltUntie", false,
        "Scale filter inputs by Env 1 so filter tails can ring past Env 1 release."),

    Osc1FltBlend => float("osc1_flt_blend", "Osc 1 Filter Blend", "O1 FltB", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 1 balance between Filter 1 and Filter 2 in Both routing mode."),
    Osc2FltBlend => float("osc2_flt_blend", "Osc 2 Filter Blend", "O2 FltB", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 2 balance between Filter 1 and Filter 2 in Both routing mode."),
    Osc3FltBlend => float("osc3_flt_blend", "Osc 3 Filter Blend", "O3 FltB", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Osc 3 balance between Filter 1 and Filter 2 in Both routing mode."),
    SubFltBlend => float("sub_flt_blend", "Sub Filter Blend", "Sb FltB", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Sub balance between Filter 1 and Filter 2 in Both routing mode."),
    NoiseFltBlend => float("noise_flt_blend", "Noise Filter Blend", "Ns FltB", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Noise balance between Filter 1 and Filter 2 in Both routing mode."),

    FxFltExtType => choice("fx_flt_ext_type", "FX Filter Ext Type", "FFl Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Main FX Filter extended Serum-2-parity algorithm."),
    FxFltMorph => float("fx_flt_morph", "FX Filter Morph", "FFl Mrph", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Main FX Filter morph parameter."),
    FxFltClean => boolean("fx_flt_clean", "FX Filter Clean", "FFl Cln", false,
        "Main FX Filter clean headroom mode."),

    Bus1FltExtType => choice("bus1_flt_ext_type", "Bus 1 Filter Ext Type", "B1Fl Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Bus 1 FX Filter extended Serum-2-parity algorithm."),
    Bus1FltMorph => float("bus1_flt_morph", "Bus 1 Filter Morph", "B1Fl Mrp", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Bus 1 FX Filter morph parameter."),
    Bus1FltClean => boolean("bus1_flt_clean", "Bus 1 Filter Clean", "B1Fl Cln", false,
        "Bus 1 FX Filter clean headroom mode."),

    Bus2FltExtType => choice("bus2_flt_ext_type", "Bus 2 Filter Ext Type", "B2Fl Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Bus 2 FX Filter extended Serum-2-parity algorithm."),
    Bus2FltMorph => float("bus2_flt_morph", "Bus 2 Filter Morph", "B2Fl Mrp", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Bus 2 FX Filter morph parameter."),
    Bus2FltClean => boolean("bus2_flt_clean", "Bus 2 Filter Clean", "B2Fl Cln", false,
        "Bus 2 FX Filter clean headroom mode."),

    FxFlt2ExtType => choice("fx_flt2_ext_type", "FX Filter 2 Ext Type", "FFl2 Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Second instance: Main FX Filter extended Serum-2-parity algorithm."),
    FxFlt2Morph => float("fx_flt2_morph", "FX Filter 2 Morph", "FFl2 Mrp", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Second instance: Main FX Filter morph parameter."),
    FxFlt2Clean => boolean("fx_flt2_clean", "FX Filter 2 Clean", "FFl2 Cln", false,
        "Second instance: Main FX Filter clean headroom mode."),

    Bus1Flt2ExtType => choice("bus1_flt2_ext_type", "Bus 1 Filter 2 Ext Type", "B1F2 Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Second instance: Bus 1 FX Filter extended Serum-2-parity algorithm."),
    Bus1Flt2Morph => float("bus1_flt2_morph", "Bus 1 Filter 2 Morph", "B1F2 Mrp", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Second instance: Bus 1 FX Filter morph parameter."),
    Bus1Flt2Clean => boolean("bus1_flt2_clean", "Bus 1 Filter 2 Clean", "B1F2 Cln", false,
        "Second instance: Bus 1 FX Filter clean headroom mode."),

    Bus2Flt2ExtType => choice("bus2_flt2_ext_type", "Bus 2 Filter 2 Ext Type", "B2F2 Ext", FILTER_EXT_TYPE_OPTIONS, 0,
        "Second instance: Bus 2 FX Filter extended Serum-2-parity algorithm."),
    Bus2Flt2Morph => float("bus2_flt2_morph", "Bus 2 Filter 2 Morph", "B2F2 Mrp", Unit::Percent, (0.0, 1.0, 0.5, 1.0), SMOOTH,
        "Second instance: Bus 2 FX Filter morph parameter."),
    Bus2Flt2Clean => boolean("bus2_flt2_clean", "Bus 2 Filter 2 Clean", "B2F2 Cln", false,
        "Second instance: Bus 2 FX Filter clean headroom mode."),

    // Wave 2 (2A-1a): extended phase-warp modes, append-only.
    Osc1Warp1Ext => choice("osc1_warp1_ext", "Osc 1 Warp 1 Ext", "O1 W1Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 1; Classic uses Warp 1 Mode."),
    Osc1Warp2Ext => choice("osc1_warp2_ext", "Osc 1 Warp 2 Ext", "O1 W2Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 2; Classic uses Warp 2 Mode."),
    Osc2Warp1Ext => choice("osc2_warp1_ext", "Osc 2 Warp 1 Ext", "O2 W1Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 1; Classic uses Warp 1 Mode."),
    Osc2Warp2Ext => choice("osc2_warp2_ext", "Osc 2 Warp 2 Ext", "O2 W2Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 2; Classic uses Warp 2 Mode."),
    Osc3Warp1Ext => choice("osc3_warp1_ext", "Osc 3 Warp 1 Ext", "O3 W1Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 1; Classic uses Warp 1 Mode."),
    Osc3Warp2Ext => choice("osc3_warp2_ext", "Osc 3 Warp 2 Ext", "O3 W2Ex", PHASE_WARP_EXT_OPTIONS, 0,
        "Wavetable: extended warp mode for slot 2; Classic uses Warp 2 Mode."),

    // Signature FX modules — Main Rack (`Fx*`), Bus 1 (`Bus1*`), Bus 2 (`Bus2*`), append-only.
    // 1. Disperser
    FxDispOn => boolean("fx_disp_on", "FX Disperser On", "Dsp On", false, "Enable Disperser phase dispersion cascade."),
    FxDispAmount => float("fx_disp_amount", "FX Disperser Amount", "Dsp Amt", Unit::None, (0.0, 32.0, 16.0, 1.0), SMOOTH, "Number of active cascaded 2nd-order all-pass stages (0..32)."),
    FxDispFreq => float("fx_disp_freq", "FX Disperser Freq", "Dsp Frq", Unit::FreqHz, (20.0, 20_000.0, 200.0, 0.25), SMOOTH, "All-pass dispersion corner frequency in Hz."),
    FxDispPinch => float("fx_disp_pinch", "FX Disperser Pinch", "Dsp Pnc", Unit::None, (0.1, 12.0, 0.5, 0.35), SMOOTH, "Resonance / steepness around the corner frequency."),
    FxDispSpread => float("fx_disp_spread", "FX Disperser Spread", "Dsp Spr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Stereo frequency offset between left and right channels."),
    FxDispMix => float("fx_disp_mix", "FX Disperser Mix", "Dsp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Disperser dry/wet mix."),
    FxDispLane => choice("fx_disp_lane", "FX Disperser Lane", "Dsp Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Disperser."),
    FxDispLevel => float("fx_disp_level", "FX Disperser Level", "Dsp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Disperser output trim level in dB."),

    // 2. Resonator
    FxResOn => boolean("fx_res_on", "FX Resonator On", "Res On", false, "Enable tuned stereo Resonator waveguide."),
    FxResNote => float("fx_res_note", "FX Resonator Note", "Res Not", Unit::None, (12.0, 120.0, 69.0, 1.0), SMOOTH, "Resonator pitch in MIDI note number (69 = A4)."),
    FxResKeytrk => float("fx_res_keytrk", "FX Resonator Keytrack", "Res Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0, "Amount the played MIDI note tracks Resonator pitch."),
    FxResDecay => float("fx_res_decay", "FX Resonator Decay", "Res Dec", Unit::Percent, (0.001, 0.999, 0.5, 1.0), SMOOTH, "Resonator feedback decay length."),
    FxResTone => float("fx_res_tone", "FX Resonator Tone", "Res Ton", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Feedback topology: -1 = Comb, 0 = Balanced, +1 = All-Pass."),
    FxResHarm => choice("fx_res_harm", "FX Resonator Harmonic", "Res Hrm", FX_RES_HARM_OPTIONS, 0, "Resonator harmonic series (Even = all harmonics, Odd = hollow)."),
    FxResDamp => float("fx_res_damp", "FX Resonator Damp", "Res Dmp", Unit::FreqHz, (200.0, 20_000.0, 16_000.0, 0.25), SMOOTH, "Feedback loop high-frequency damping cutoff in Hz."),
    FxResMix => float("fx_res_mix", "FX Resonator Mix", "Res Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Resonator dry/wet mix."),
    FxResLane => choice("fx_res_lane", "FX Resonator Lane", "Res Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Resonator."),
    FxResLevel => float("fx_res_level", "FX Resonator Level", "Res Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Resonator output trim level in dB."),

    // 3. Transient Shaper
    FxTransOn => boolean("fx_trans_on", "FX Transient On", "Trn On", false, "Enable stereo Transient Shaper."),
    FxTransAtk => float("fx_trans_atk", "FX Transient Attack", "Trn Atk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Attack transient boost or cut (±18 dB)."),
    FxTransPump => float("fx_trans_pump", "FX Transient Pump", "Trn Pmp", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Post-transient recovery dip / pump depth."),
    FxTransSus => float("fx_trans_sus", "FX Transient Sustain", "Trn Sus", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Sustain tail boost or cut (±18 dB)."),
    FxTransSpeed => float("fx_trans_speed", "FX Transient Speed", "Trn Spd", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Detector recovery speed multiplier."),
    FxTransClip => boolean("fx_trans_clip", "FX Transient Clip", "Trn Clp", false, "Engage smooth soft clipper above -0.9 dBFS."),
    FxTransMix => float("fx_trans_mix", "FX Transient Mix", "Trn Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Transient Shaper dry/wet mix."),
    FxTransLane => choice("fx_trans_lane", "FX Transient Lane", "Trn Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Transient Shaper."),
    FxTransLevel => float("fx_trans_level", "FX Transient Level", "Trn Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Transient Shaper output trim level in dB."),

    // 4. Shaper Table
    FxShaperOn => boolean("fx_shaper_on", "FX Shaper Table On", "Shp On", false, "Enable 2x ADAA Shaper Table distortion."),
    FxShaperPreset => choice("fx_shaper_preset", "FX Shaper Preset", "Shp Prs", FX_SHAPER_TABLE_OPTIONS, 0, "Built-in waveshaper table bank."),
    FxShaperFrame => float("fx_shaper_frame", "FX Shaper Frame", "Shp Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Morph position through the shaper table frames."),
    FxShaperDrive => float("fx_shaper_drive", "FX Shaper Drive", "Shp Drv", Unit::Db, (0.0, 36.0, 6.0, 1.0), SMOOTH, "Input drive into the shaper table in dB."),
    FxShaperBias => float("fx_shaper_bias", "FX Shaper Bias", "Shp Bia", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Pre-shaper DC bias offset."),
    FxShaperEdge => choice("fx_shaper_edge", "FX Shaper Edge", "Shp Edg", FX_SHAPER_EDGE_OPTIONS, 0, "Out-of-bounds shaper behavior (Clamp or Wrap)."),
    FxShaperDc => boolean("fx_shaper_dc", "FX Shaper DC Block", "Shp DC", true, "Remove asymmetric DC offset after shaping."),
    FxShaperMix => float("fx_shaper_mix", "FX Shaper Mix", "Shp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Shaper Table dry/wet mix."),
    FxShaperLane => choice("fx_shaper_lane", "FX Shaper Lane", "Shp Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Shaper Table."),
    FxShaperLevel => float("fx_shaper_level", "FX Shaper Level", "Shp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Shaper Table output trim level in dB."),

    // 5. Tape Stop
    FxTapeOn => boolean("fx_tape_on", "FX Tape Stop On", "Tap On", false, "Enable Tape Stop speed-down effect."),
    FxTapeStop => boolean("fx_tape_stop", "FX Tape Stop Trigger", "Tap Stp", false, "Trigger deceleration to halt (off spins back up to live audio)."),
    FxTapeStopTm => float("fx_tape_stop_tm", "FX Tape Stop Time", "Tap Dwn", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Deceleration duration in seconds."),
    FxTapeStartTm => float("fx_tape_start_tm", "FX Tape Start Time", "Tap Up", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Spin-up recovery duration in seconds."),
    FxTapeCurve => float("fx_tape_curve", "FX Tape Stop Curve", "Tap Crv", Unit::None, (0.25, 4.0, 1.0, 0.5), 0.0, "Speed curve exponent (1 = linear, >1 = slow start then drop)."),
    FxTapeMix => float("fx_tape_mix", "FX Tape Stop Mix", "Tap Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Tape Stop dry/wet mix."),
    FxTapeLane => choice("fx_tape_lane", "FX Tape Stop Lane", "Tap Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Tape Stop."),
    FxTapeLevel => float("fx_tape_level", "FX Tape Stop Level", "Tap Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Tape Stop output trim level in dB."),

    // 6. Filter Table
    FxFlttblOn => boolean("fx_flttbl_on", "FX Filter Table On", "Ftb On", false, "Enable hybrid partitioned Filter Table spectral convolution."),
    FxFlttblPreset => choice("fx_flttbl_preset", "FX Filter Table Preset", "Ftb Prs", FX_FLTTBL_OPTIONS, 0, "Built-in spectral filter magnitude table bank."),
    FxFlttblFrame => float("fx_flttbl_frame", "FX Filter Table Frame", "Ftb Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Morph position through the spectral table frames."),
    FxFlttblCutoff => float("fx_flttbl_cutoff", "FX Filter Table Cutoff", "Ftb Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Frequency shift center of the spectral table in Hz."),
    FxFlttblQ => float("fx_flttbl_q", "FX Filter Table Q", "Ftb Q", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Spectral contrast / resonance emphasis."),
    FxFlttblTilt => float("fx_flttbl_tilt", "FX Filter Table Tilt", "Ftb Tlt", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Post-table spectral tilt slope."),
    FxFlttblPhase => choice("fx_flttbl_phase", "FX Filter Table Phase", "Ftb Phs", FX_FLTTBL_PHASE_OPTIONS, 0, "Impulse phase alignment (Minimum = 0 latency, Linear = symmetric)."),
    FxFlttblMix => float("fx_flttbl_mix", "FX Filter Table Mix", "Ftb Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Filter Table dry/wet mix."),
    FxFlttblLane => choice("fx_flttbl_lane", "FX Filter Table Lane", "Ftb Lan", FX_LANE_OPTIONS, 0, "Splitter lane routing for Filter Table."),
    FxFlttblLevel => float("fx_flttbl_level", "FX Filter Table Level", "Ftb Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Filter Table output trim level in dB."),

    // Bus 1 Signature FX copies
    Bus1DispOn => boolean("bus1_disp_on", "Bus 1 Disperser On", "1Dp On", false, "Bus 1: enable Disperser."),
    Bus1DispAmount => float("bus1_disp_amount", "Bus 1 Disperser Amount", "1Dp Amt", Unit::None, (0.0, 32.0, 16.0, 1.0), SMOOTH, "Bus 1: Disperser stages."),
    Bus1DispFreq => float("bus1_disp_freq", "Bus 1 Disperser Freq", "1Dp Frq", Unit::FreqHz, (20.0, 20_000.0, 200.0, 0.25), SMOOTH, "Bus 1: Disperser frequency."),
    Bus1DispPinch => float("bus1_disp_pinch", "Bus 1 Disperser Pinch", "1Dp Pnc", Unit::None, (0.1, 12.0, 0.5, 0.35), SMOOTH, "Bus 1: Disperser resonance."),
    Bus1DispSpread => float("bus1_disp_spread", "Bus 1 Disperser Spread", "1Dp Spr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Disperser stereo spread."),
    Bus1DispMix => float("bus1_disp_mix", "Bus 1 Disperser Mix", "1Dp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Disperser mix."),
    Bus1DispLane => choice("bus1_disp_lane", "Bus 1 Disperser Lane", "1Dp Lan", FX_LANE_OPTIONS, 0, "Bus 1: Disperser lane."),
    Bus1DispLevel => float("bus1_disp_level", "Bus 1 Disperser Level", "1Dp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Disperser level."),

    Bus1ResOn => boolean("bus1_res_on", "Bus 1 Resonator On", "1Rs On", false, "Bus 1: enable Resonator."),
    Bus1ResNote => float("bus1_res_note", "Bus 1 Resonator Note", "1Rs Not", Unit::None, (12.0, 120.0, 69.0, 1.0), SMOOTH, "Bus 1: Resonator note."),
    Bus1ResKeytrk => float("bus1_res_keytrk", "Bus 1 Resonator Keytrack", "1Rs Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0, "Bus 1: Resonator keytrack."),
    Bus1ResDecay => float("bus1_res_decay", "Bus 1 Resonator Decay", "1Rs Dec", Unit::Percent, (0.001, 0.999, 0.5, 1.0), SMOOTH, "Bus 1: Resonator decay."),
    Bus1ResTone => float("bus1_res_tone", "Bus 1 Resonator Tone", "1Rs Ton", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Resonator tone."),
    Bus1ResHarm => choice("bus1_res_harm", "Bus 1 Resonator Harmonic", "1Rs Hrm", FX_RES_HARM_OPTIONS, 0, "Bus 1: Resonator harmonics."),
    Bus1ResDamp => float("bus1_res_damp", "Bus 1 Resonator Damp", "1Rs Dmp", Unit::FreqHz, (200.0, 20_000.0, 16_000.0, 0.25), SMOOTH, "Bus 1: Resonator damping."),
    Bus1ResMix => float("bus1_res_mix", "Bus 1 Resonator Mix", "1Rs Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Resonator mix."),
    Bus1ResLane => choice("bus1_res_lane", "Bus 1 Resonator Lane", "1Rs Lan", FX_LANE_OPTIONS, 0, "Bus 1: Resonator lane."),
    Bus1ResLevel => float("bus1_res_level", "Bus 1 Resonator Level", "1Rs Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Resonator level."),

    Bus1TransOn => boolean("bus1_trans_on", "Bus 1 Transient On", "1Tr On", false, "Bus 1: enable Transient Shaper."),
    Bus1TransAtk => float("bus1_trans_atk", "Bus 1 Transient Attack", "1Tr Atk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Transient attack."),
    Bus1TransPump => float("bus1_trans_pump", "Bus 1 Transient Pump", "1Tr Pmp", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Transient pump."),
    Bus1TransSus => float("bus1_trans_sus", "Bus 1 Transient Sustain", "1Tr Sus", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Transient sustain."),
    Bus1TransSpeed => float("bus1_trans_speed", "Bus 1 Transient Speed", "1Tr Spd", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Bus 1: Transient speed."),
    Bus1TransClip => boolean("bus1_trans_clip", "Bus 1 Transient Clip", "1Tr Clp", false, "Bus 1: Transient soft clip."),
    Bus1TransMix => float("bus1_trans_mix", "Bus 1 Transient Mix", "1Tr Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Transient mix."),
    Bus1TransLane => choice("bus1_trans_lane", "Bus 1 Transient Lane", "1Tr Lan", FX_LANE_OPTIONS, 0, "Bus 1: Transient lane."),
    Bus1TransLevel => float("bus1_trans_level", "Bus 1 Transient Level", "1Tr Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Transient level."),

    Bus1ShaperOn => boolean("bus1_shaper_on", "Bus 1 Shaper Table On", "1Sh On", false, "Bus 1: enable Shaper Table."),
    Bus1ShaperPreset => choice("bus1_shaper_preset", "Bus 1 Shaper Preset", "1Sh Prs", FX_SHAPER_TABLE_OPTIONS, 0, "Bus 1: Shaper preset."),
    Bus1ShaperFrame => float("bus1_shaper_frame", "Bus 1 Shaper Frame", "1Sh Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Shaper frame."),
    Bus1ShaperDrive => float("bus1_shaper_drive", "Bus 1 Shaper Drive", "1Sh Drv", Unit::Db, (0.0, 36.0, 6.0, 1.0), SMOOTH, "Bus 1: Shaper drive."),
    Bus1ShaperBias => float("bus1_shaper_bias", "Bus 1 Shaper Bias", "1Sh Bia", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Shaper bias."),
    Bus1ShaperEdge => choice("bus1_shaper_edge", "Bus 1 Shaper Edge", "1Sh Edg", FX_SHAPER_EDGE_OPTIONS, 0, "Bus 1: Shaper edge mode."),
    Bus1ShaperDc => boolean("bus1_shaper_dc", "Bus 1 Shaper DC Block", "1Sh DC", true, "Bus 1: Shaper DC blocker."),
    Bus1ShaperMix => float("bus1_shaper_mix", "Bus 1 Shaper Mix", "1Sh Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Shaper mix."),
    Bus1ShaperLane => choice("bus1_shaper_lane", "Bus 1 Shaper Lane", "1Sh Lan", FX_LANE_OPTIONS, 0, "Bus 1: Shaper lane."),
    Bus1ShaperLevel => float("bus1_shaper_level", "Bus 1 Shaper Level", "1Sh Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Shaper level."),

    Bus1TapeOn => boolean("bus1_tape_on", "Bus 1 Tape Stop On", "1Tp On", false, "Bus 1: enable Tape Stop."),
    Bus1TapeStop => boolean("bus1_tape_stop", "Bus 1 Tape Stop Trigger", "1Tp Stp", false, "Bus 1: Tape Stop trigger."),
    Bus1TapeStopTm => float("bus1_tape_stop_tm", "Bus 1 Tape Stop Time", "1Tp Dwn", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Bus 1: Tape Stop duration."),
    Bus1TapeStartTm => float("bus1_tape_start_tm", "Bus 1 Tape Start Time", "1Tp Up", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Bus 1: Tape Start duration."),
    Bus1TapeCurve => float("bus1_tape_curve", "Bus 1 Tape Stop Curve", "1Tp Crv", Unit::None, (0.25, 4.0, 1.0, 0.5), 0.0, "Bus 1: Tape Stop curve."),
    Bus1TapeMix => float("bus1_tape_mix", "Bus 1 Tape Stop Mix", "1Tp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Tape Stop mix."),
    Bus1TapeLane => choice("bus1_tape_lane", "Bus 1 Tape Stop Lane", "1Tp Lan", FX_LANE_OPTIONS, 0, "Bus 1: Tape Stop lane."),
    Bus1TapeLevel => float("bus1_tape_level", "Bus 1 Tape Stop Level", "1Tp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Tape Stop level."),

    Bus1FlttblOn => boolean("bus1_flttbl_on", "Bus 1 Filter Table On", "1Ft On", false, "Bus 1: enable Filter Table."),
    Bus1FlttblPreset => choice("bus1_flttbl_preset", "Bus 1 Filter Table Preset", "1Ft Prs", FX_FLTTBL_OPTIONS, 0, "Bus 1: Filter Table preset."),
    Bus1FlttblFrame => float("bus1_flttbl_frame", "Bus 1 Filter Table Frame", "1Ft Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Filter Table frame."),
    Bus1FlttblCutoff => float("bus1_flttbl_cutoff", "Bus 1 Filter Table Cutoff", "1Ft Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Bus 1: Filter Table cutoff."),
    Bus1FlttblQ => float("bus1_flttbl_q", "Bus 1 Filter Table Q", "1Ft Q", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Bus 1: Filter Table Q."),
    Bus1FlttblTilt => float("bus1_flttbl_tilt", "Bus 1 Filter Table Tilt", "1Ft Tlt", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 1: Filter Table tilt."),
    Bus1FlttblPhase => choice("bus1_flttbl_phase", "Bus 1 Filter Table Phase", "1Ft Phs", FX_FLTTBL_PHASE_OPTIONS, 0, "Bus 1: Filter Table phase."),
    Bus1FlttblMix => float("bus1_flttbl_mix", "Bus 1 Filter Table Mix", "1Ft Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 1: Filter Table mix."),
    Bus1FlttblLane => choice("bus1_flttbl_lane", "Bus 1 Filter Table Lane", "1Ft Lan", FX_LANE_OPTIONS, 0, "Bus 1: Filter Table lane."),
    Bus1FlttblLevel => float("bus1_flttbl_level", "Bus 1 Filter Table Level", "1Ft Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 1: Filter Table level."),

    // Bus 2 Signature FX copies
    Bus2DispOn => boolean("bus2_disp_on", "Bus 2 Disperser On", "2Dp On", false, "Bus 2: enable Disperser."),
    Bus2DispAmount => float("bus2_disp_amount", "Bus 2 Disperser Amount", "2Dp Amt", Unit::None, (0.0, 32.0, 16.0, 1.0), SMOOTH, "Bus 2: Disperser stages."),
    Bus2DispFreq => float("bus2_disp_freq", "Bus 2 Disperser Freq", "2Dp Frq", Unit::FreqHz, (20.0, 20_000.0, 200.0, 0.25), SMOOTH, "Bus 2: Disperser frequency."),
    Bus2DispPinch => float("bus2_disp_pinch", "Bus 2 Disperser Pinch", "2Dp Pnc", Unit::None, (0.1, 12.0, 0.5, 0.35), SMOOTH, "Bus 2: Disperser resonance."),
    Bus2DispSpread => float("bus2_disp_spread", "Bus 2 Disperser Spread", "2Dp Spr", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Disperser stereo spread."),
    Bus2DispMix => float("bus2_disp_mix", "Bus 2 Disperser Mix", "2Dp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Disperser mix."),
    Bus2DispLane => choice("bus2_disp_lane", "Bus 2 Disperser Lane", "2Dp Lan", FX_LANE_OPTIONS, 0, "Bus 2: Disperser lane."),
    Bus2DispLevel => float("bus2_disp_level", "Bus 2 Disperser Level", "2Dp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Disperser level."),

    Bus2ResOn => boolean("bus2_res_on", "Bus 2 Resonator On", "2Rs On", false, "Bus 2: enable Resonator."),
    Bus2ResNote => float("bus2_res_note", "Bus 2 Resonator Note", "2Rs Not", Unit::None, (12.0, 120.0, 69.0, 1.0), SMOOTH, "Bus 2: Resonator note."),
    Bus2ResKeytrk => float("bus2_res_keytrk", "Bus 2 Resonator Keytrack", "2Rs Key", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0, "Bus 2: Resonator keytrack."),
    Bus2ResDecay => float("bus2_res_decay", "Bus 2 Resonator Decay", "2Rs Dec", Unit::Percent, (0.001, 0.999, 0.5, 1.0), SMOOTH, "Bus 2: Resonator decay."),
    Bus2ResTone => float("bus2_res_tone", "Bus 2 Resonator Tone", "2Rs Ton", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Resonator tone."),
    Bus2ResHarm => choice("bus2_res_harm", "Bus 2 Resonator Harmonic", "2Rs Hrm", FX_RES_HARM_OPTIONS, 0, "Bus 2: Resonator harmonics."),
    Bus2ResDamp => float("bus2_res_damp", "Bus 2 Resonator Damp", "2Rs Dmp", Unit::FreqHz, (200.0, 20_000.0, 16_000.0, 0.25), SMOOTH, "Bus 2: Resonator damping."),
    Bus2ResMix => float("bus2_res_mix", "Bus 2 Resonator Mix", "2Rs Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Resonator mix."),
    Bus2ResLane => choice("bus2_res_lane", "Bus 2 Resonator Lane", "2Rs Lan", FX_LANE_OPTIONS, 0, "Bus 2: Resonator lane."),
    Bus2ResLevel => float("bus2_res_level", "Bus 2 Resonator Level", "2Rs Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Resonator level."),

    Bus2TransOn => boolean("bus2_trans_on", "Bus 2 Transient On", "2Tr On", false, "Bus 2: enable Transient Shaper."),
    Bus2TransAtk => float("bus2_trans_atk", "Bus 2 Transient Attack", "2Tr Atk", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Transient attack."),
    Bus2TransPump => float("bus2_trans_pump", "Bus 2 Transient Pump", "2Tr Pmp", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Transient pump."),
    Bus2TransSus => float("bus2_trans_sus", "Bus 2 Transient Sustain", "2Tr Sus", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Transient sustain."),
    Bus2TransSpeed => float("bus2_trans_speed", "Bus 2 Transient Speed", "2Tr Spd", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Bus 2: Transient speed."),
    Bus2TransClip => boolean("bus2_trans_clip", "Bus 2 Transient Clip", "2Tr Clp", false, "Bus 2: Transient soft clip."),
    Bus2TransMix => float("bus2_trans_mix", "Bus 2 Transient Mix", "2Tr Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Transient mix."),
    Bus2TransLane => choice("bus2_trans_lane", "Bus 2 Transient Lane", "2Tr Lan", FX_LANE_OPTIONS, 0, "Bus 2: Transient lane."),
    Bus2TransLevel => float("bus2_trans_level", "Bus 2 Transient Level", "2Tr Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Transient level."),

    Bus2ShaperOn => boolean("bus2_shaper_on", "Bus 2 Shaper Table On", "2Sh On", false, "Bus 2: enable Shaper Table."),
    Bus2ShaperPreset => choice("bus2_shaper_preset", "Bus 2 Shaper Preset", "2Sh Prs", FX_SHAPER_TABLE_OPTIONS, 0, "Bus 2: Shaper preset."),
    Bus2ShaperFrame => float("bus2_shaper_frame", "Bus 2 Shaper Frame", "2Sh Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Shaper frame."),
    Bus2ShaperDrive => float("bus2_shaper_drive", "Bus 2 Shaper Drive", "2Sh Drv", Unit::Db, (0.0, 36.0, 6.0, 1.0), SMOOTH, "Bus 2: Shaper drive."),
    Bus2ShaperBias => float("bus2_shaper_bias", "Bus 2 Shaper Bias", "2Sh Bia", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Shaper bias."),
    Bus2ShaperEdge => choice("bus2_shaper_edge", "Bus 2 Shaper Edge", "2Sh Edg", FX_SHAPER_EDGE_OPTIONS, 0, "Bus 2: Shaper edge mode."),
    Bus2ShaperDc => boolean("bus2_shaper_dc", "Bus 2 Shaper DC Block", "2Sh DC", true, "Bus 2: Shaper DC blocker."),
    Bus2ShaperMix => float("bus2_shaper_mix", "Bus 2 Shaper Mix", "2Sh Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Shaper mix."),
    Bus2ShaperLane => choice("bus2_shaper_lane", "Bus 2 Shaper Lane", "2Sh Lan", FX_LANE_OPTIONS, 0, "Bus 2: Shaper lane."),
    Bus2ShaperLevel => float("bus2_shaper_level", "Bus 2 Shaper Level", "2Sh Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Shaper level."),

    Bus2TapeOn => boolean("bus2_tape_on", "Bus 2 Tape Stop On", "2Tp On", false, "Bus 2: enable Tape Stop."),
    Bus2TapeStop => boolean("bus2_tape_stop", "Bus 2 Tape Stop Trigger", "2Tp Stp", false, "Bus 2: Tape Stop trigger."),
    Bus2TapeStopTm => float("bus2_tape_stop_tm", "Bus 2 Tape Stop Time", "2Tp Dwn", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Bus 2: Tape Stop duration."),
    Bus2TapeStartTm => float("bus2_tape_start_tm", "Bus 2 Tape Start Time", "2Tp Up", Unit::Seconds, (0.01, 4.0, 0.2, 0.35), 0.0, "Bus 2: Tape Start duration."),
    Bus2TapeCurve => float("bus2_tape_curve", "Bus 2 Tape Stop Curve", "2Tp Crv", Unit::None, (0.25, 4.0, 1.0, 0.5), 0.0, "Bus 2: Tape Stop curve."),
    Bus2TapeMix => float("bus2_tape_mix", "Bus 2 Tape Stop Mix", "2Tp Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Tape Stop mix."),
    Bus2TapeLane => choice("bus2_tape_lane", "Bus 2 Tape Stop Lane", "2Tp Lan", FX_LANE_OPTIONS, 0, "Bus 2: Tape Stop lane."),
    Bus2TapeLevel => float("bus2_tape_level", "Bus 2 Tape Stop Level", "2Tp Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Tape Stop level."),

    Bus2FlttblOn => boolean("bus2_flttbl_on", "Bus 2 Filter Table On", "2Ft On", false, "Bus 2: enable Filter Table."),
    Bus2FlttblPreset => choice("bus2_flttbl_preset", "Bus 2 Filter Table Preset", "2Ft Prs", FX_FLTTBL_OPTIONS, 0, "Bus 2: Filter Table preset."),
    Bus2FlttblFrame => float("bus2_flttbl_frame", "Bus 2 Filter Table Frame", "2Ft Frm", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Filter Table frame."),
    Bus2FlttblCutoff => float("bus2_flttbl_cutoff", "Bus 2 Filter Table Cutoff", "2Ft Cut", Unit::FreqHz, (20.0, 20_000.0, 1_000.0, 0.25), SMOOTH, "Bus 2: Filter Table cutoff."),
    Bus2FlttblQ => float("bus2_flttbl_q", "Bus 2 Filter Table Q", "2Ft Q", Unit::None, (0.25, 4.0, 1.0, 0.5), SMOOTH, "Bus 2: Filter Table Q."),
    Bus2FlttblTilt => float("bus2_flttbl_tilt", "Bus 2 Filter Table Tilt", "2Ft Tlt", Unit::Bipolar, (-1.0, 1.0, 0.0, 1.0), SMOOTH, "Bus 2: Filter Table tilt."),
    Bus2FlttblPhase => choice("bus2_flttbl_phase", "Bus 2 Filter Table Phase", "2Ft Phs", FX_FLTTBL_PHASE_OPTIONS, 0, "Bus 2: Filter Table phase."),
    Bus2FlttblMix => float("bus2_flttbl_mix", "Bus 2 Filter Table Mix", "2Ft Mix", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH, "Bus 2: Filter Table mix."),
    Bus2FlttblLane => choice("bus2_flttbl_lane", "Bus 2 Filter Table Lane", "2Ft Lan", FX_LANE_OPTIONS, 0, "Bus 2: Filter Table lane."),
    Bus2FlttblLevel => float("bus2_flttbl_level", "Bus 2 Filter Table Level", "2Ft Lvl", Unit::Db, (-36.0, 12.0, 0.0, 1.0), SMOOTH, "Bus 2: Filter Table level."),
    // Osc 1 sampler loop additions (Serum 2 parity Wave 3).
    Osc1LoopExt => choice("osc1_loop_ext", "Osc 1 Loop Ext", "O1 LpEx", LOOP_EXT_OPTIONS, 0,
        "Sampler: extended loop mode; Classic uses Loop. Reverse plays to the loop end, then loops backwards. Tailed plays on and loops the second half of the sample (up to the End marker)."),
    Osc1LoopLink => boolean("osc1_loop_link", "Osc 1 Loop Link", "O1 LpLk", false,
        "Sampler: loop-start modulation moves Osc 1's loop end along, keeping the loop length."),
    Osc1End => float("osc1_end", "Osc 1 End", "O1 End", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: where Osc 1's sample ends; playback stops and loops stay before it."),
    // Osc 2 sampler loop additions (Serum 2 parity Wave 3).
    Osc2LoopExt => choice("osc2_loop_ext", "Osc 2 Loop Ext", "O2 LpEx", LOOP_EXT_OPTIONS, 0,
        "Sampler: extended loop mode; Classic uses Loop. Reverse plays to the loop end, then loops backwards. Tailed plays on and loops the second half of the sample (up to the End marker)."),
    Osc2LoopLink => boolean("osc2_loop_link", "Osc 2 Loop Link", "O2 LpLk", false,
        "Sampler: loop-start modulation moves Osc 2's loop end along, keeping the loop length."),
    Osc2End => float("osc2_end", "Osc 2 End", "O2 End", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: where Osc 2's sample ends; playback stops and loops stay before it."),
    // Osc 3 sampler loop additions (Serum 2 parity Wave 3).
    Osc3LoopExt => choice("osc3_loop_ext", "Osc 3 Loop Ext", "O3 LpEx", LOOP_EXT_OPTIONS, 0,
        "Sampler: extended loop mode; Classic uses Loop. Reverse plays to the loop end, then loops backwards. Tailed plays on and loops the second half of the sample (up to the End marker)."),
    Osc3LoopLink => boolean("osc3_loop_link", "Osc 3 Loop Link", "O3 LpLk", false,
        "Sampler: loop-start modulation moves Osc 3's loop end along, keeping the loop length."),
    Osc3End => float("osc3_end", "Osc 3 End", "O3 End", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Sampler: where Osc 3's sample ends; playback stops and loops stay before it."),
    NoiseSmp => boolean("noise_smp", "Noise Sample", "Nse Smp", false,
        "Noise plays its loaded sample instead of a noise color (no sample loaded = the color)."),
    NoiseSmpPitch => int("noise_smp_pitch", "Noise Sample Pitch", "Nse Ptch", Unit::Semitones, (-48, 48, 0),
        "Noise sample transpose in semitones."),
    NoiseSmpFine => float("noise_smp_fine", "Noise Sample Fine", "Nse Fine", Unit::Cents, (-100.0, 100.0, 0.0, 1.0), SMOOTH,
        "Noise sample fine tune."),
    NoiseSmpKt => boolean("noise_smp_kt", "Noise Sample Keytrack", "Nse KT", false,
        "Noise sample follows the note (off = plays at its recorded pitch for every note)."),
    NoiseSmpOneShot => boolean("noise_smp_oneshot", "Noise Sample One Shot", "Nse 1Sh", false,
        "Noise sample plays once (off = loops the whole sample)."),
    NoiseSmpStart => float("noise_smp_start", "Noise Sample Start", "Nse Strt", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Noise sample start point."),
    NoiseSmpRand => float("noise_smp_rand", "Noise Sample Random Start", "Nse Rand", Unit::Percent, (0.0, 1.0, 1.0, 1.0), 0.0,
        "Noise sample: random offset added to the start per note (100 % = anywhere in the sample)."),
    // Per-stage ladder saturation (appended, #78).
    Flt1StageSat => float("flt1_stage_sat", "Filter 1 Stage Saturation", "F1 Stg", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 1 stage saturation: each of the four ladder stages soft-clips its input, so the resonance compresses and thickens like a transistor ladder. Ladder types only; 0 keeps the clean ladder."),
    Flt2StageSat => float("flt2_stage_sat", "Filter 2 Stage Saturation", "F2 Stg", Unit::Percent, (0.0, 1.0, 0.0, 1.0), SMOOTH,
        "Filter 2 stage saturation: each of the four ladder stages soft-clips its input, so the resonance compresses and thickens like a transistor ladder. Ladder types only; 0 keeps the clean ladder."),
    Lfo1Hi => boolean("lfo1_hi", "LFO 1 High Rate", "L1 Hi", false,
        "LFO 1 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo2Hi => boolean("lfo2_hi", "LFO 2 High Rate", "L2 Hi", false,
        "LFO 2 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo3Hi => boolean("lfo3_hi", "LFO 3 High Rate", "L3 Hi", false,
        "LFO 3 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo4Hi => boolean("lfo4_hi", "LFO 4 High Rate", "L4 Hi", false,
        "LFO 4 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo5Hi => boolean("lfo5_hi", "LFO 5 High Rate", "L5 Hi", false,
        "LFO 5 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo6Hi => boolean("lfo6_hi", "LFO 6 High Rate", "L6 Hi", false,
        "LFO 6 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo7Hi => boolean("lfo7_hi", "LFO 7 High Rate", "L7 Hi", false,
        "LFO 7 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo8Hi => boolean("lfo8_hi", "LFO 8 High Rate", "L8 Hi", false,
        "LFO 8 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo9Hi => boolean("lfo9_hi", "LFO 9 High Rate", "L9 Hi", false,
        "LFO 9 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    Lfo10Hi => boolean("lfo10_hi", "LFO 10 High Rate", "L10 Hi", false,
        "LFO 10 runs 25x faster (up to 1000 Hz) for audio-rate modulation; the modulation then runs at a finer control rate while any such LFO is routed."),
    // Whole-voice oversampling (appended after the v0.2.0 freeze).
    QualityUltra => choice("quality_ultra", "Quality Ultra", "Ultra", QUALITY_ULTRA_OPTIONS, 0,
        "Whole-voice oversampling for exports: oscillators (warps, sync, FM) and filters render at 2x or 4x. High CPU. Off keeps the Quality setting; a sounding note switches at its next note."),
    // Wave 2 (#92): per-osc pitch quantizer, appended after the v0.2.0 freeze.
    Osc1PqScale => choice("osc1_pq_scale", "Osc 1 Pitch Quantizer", "O1 PQSc", PITCH_QUANT_OPTIONS, 0,
        "Osc 1 pitch quantizer: snaps pitch modulation (mod matrix, in semitones from the played note) to the steps of this scale. Off costs nothing."),
    Osc1PqAmt => float("osc1_pq_amt", "Osc 1 Pitch Quantizer Amount", "O1 PQAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH,
        "Osc 1 pitch quantizer: 0 % leaves the modulation smooth, 100 % snaps it fully to the scale."),
    // Wave 2 (#92): per-osc pitch quantizer, appended after the v0.2.0 freeze.
    Osc2PqScale => choice("osc2_pq_scale", "Osc 2 Pitch Quantizer", "O2 PQSc", PITCH_QUANT_OPTIONS, 0,
        "Osc 2 pitch quantizer: snaps pitch modulation (mod matrix, in semitones from the played note) to the steps of this scale. Off costs nothing."),
    Osc2PqAmt => float("osc2_pq_amt", "Osc 2 Pitch Quantizer Amount", "O2 PQAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH,
        "Osc 2 pitch quantizer: 0 % leaves the modulation smooth, 100 % snaps it fully to the scale."),
    // Wave 2 (#92): per-osc pitch quantizer, appended after the v0.2.0 freeze.
    Osc3PqScale => choice("osc3_pq_scale", "Osc 3 Pitch Quantizer", "O3 PQSc", PITCH_QUANT_OPTIONS, 0,
        "Osc 3 pitch quantizer: snaps pitch modulation (mod matrix, in semitones from the played note) to the steps of this scale. Off costs nothing."),
    Osc3PqAmt => float("osc3_pq_amt", "Osc 3 Pitch Quantizer Amount", "O3 PQAm", Unit::Percent, (0.0, 1.0, 1.0, 1.0), SMOOTH,
        "Osc 3 pitch quantizer: 0 % leaves the modulation smooth, 100 % snaps it fully to the scale."),
    Osc1Scan => float("osc1_scan", "Osc 1 Scan Rate", "O1 Scan", Unit::None, (-8.0, 8.0, 0.0, 1.0), SMOOTH,
        "Osc 1 wavetable scan rate in table passes per second: the position runs on from its set value and bounces at both ends. 0 costs nothing (modulatable)."),
    Osc1PhaseMem => boolean("osc1_phase_mem", "Osc 1 Phase Memory", "O1 PhMem", false,
        "Osc 1 phase memory: a new note starts where the previous note's phase stopped instead of at Phase."),
    Osc2Scan => float("osc2_scan", "Osc 2 Scan Rate", "O2 Scan", Unit::None, (-8.0, 8.0, 0.0, 1.0), SMOOTH,
        "Osc 2 wavetable scan rate in table passes per second: the position runs on from its set value and bounces at both ends. 0 costs nothing (modulatable)."),
    Osc2PhaseMem => boolean("osc2_phase_mem", "Osc 2 Phase Memory", "O2 PhMem", false,
        "Osc 2 phase memory: a new note starts where the previous note's phase stopped instead of at Phase."),
    Osc3Scan => float("osc3_scan", "Osc 3 Scan Rate", "O3 Scan", Unit::None, (-8.0, 8.0, 0.0, 1.0), SMOOTH,
        "Osc 3 wavetable scan rate in table passes per second: the position runs on from its set value and bounces at both ends. 0 costs nothing (modulatable)."),
    Osc3PhaseMem => boolean("osc3_phase_mem", "Osc 3 Phase Memory", "O3 PhMem", false,
        "Osc 3 phase memory: a new note starts where the previous note's phase stopped instead of at Phase."),
    Osc1GrManual => boolean("osc1_gr_manual", "Osc 1 Grain Manual", "O1 GMan", false,
        "Granular: Osc 1 doesn't scan; grains come from the position (automation or modulation)."),
    Osc2GrManual => boolean("osc2_gr_manual", "Osc 2 Grain Manual", "O2 GMan", false,
        "Granular: Osc 2 doesn't scan; grains come from the position (automation or modulation)."),
    Osc3GrManual => boolean("osc3_gr_manual", "Osc 3 Grain Manual", "O3 GMan", false,
        "Granular: Osc 3 doesn't scan; grains come from the position (automation or modulation)."),
    Osc1GrSlices => int("osc1_gr_slices", "Osc 1 Grain Slices", "O1 GSlc", Unit::None, (0, 128, 0),
        "Granular: Osc 1 cuts the source into this many equal slices and the position jumps from slice start to slice start (0 or 1 = off, smooth position)."),
    Osc2GrSlices => int("osc2_gr_slices", "Osc 2 Grain Slices", "O2 GSlc", Unit::None, (0, 128, 0),
        "Granular: Osc 2 cuts the source into this many equal slices and the position jumps from slice start to slice start (0 or 1 = off, smooth position)."),
    Osc3GrSlices => int("osc3_gr_slices", "Osc 3 Grain Slices", "O3 GSlc", Unit::None, (0, 128, 0),
        "Granular: Osc 3 cuts the source into this many equal slices and the position jumps from slice start to slice start (0 or 1 = off, smooth position)."),
    Osc1LoopRel => boolean("osc1_loop_rel", "Osc 1 Relative Loop", "O1 LpRl", false,
        "Sampler: Osc 1 loop start and end count from the start point to the sample end, so moving Start moves the loop with it."),
    Osc1LoopExit => boolean("osc1_loop_exit", "Osc 1 Exit Loop on Release", "O1 LpEx", false,
        "Sampler: Osc 1 leaves its loop when the note is released and plays on to the sample end."),
    Osc2LoopRel => boolean("osc2_loop_rel", "Osc 2 Relative Loop", "O2 LpRl", false,
        "Sampler: Osc 2 loop start and end count from the start point to the sample end, so moving Start moves the loop with it."),
    Osc2LoopExit => boolean("osc2_loop_exit", "Osc 2 Exit Loop on Release", "O2 LpEx", false,
        "Sampler: Osc 2 leaves its loop when the note is released and plays on to the sample end."),
    Osc3LoopRel => boolean("osc3_loop_rel", "Osc 3 Relative Loop", "O3 LpRl", false,
        "Sampler: Osc 3 loop start and end count from the start point to the sample end, so moving Start moves the loop with it."),
    Osc3LoopExit => boolean("osc3_loop_exit", "Osc 3 Exit Loop on Release", "O3 LpEx", false,
        "Sampler: Osc 3 leaves its loop when the note is released and plays on to the sample end."),
    // Arp / sequence clips (Wave 6, appended after the v0.2.0 freeze).
    ClipActive => int("clip_active", "Clip", "Clip", Unit::None, (1, 12, 1),
        "Active arp / sequence clip (1..12). Clip 1 is the Arp and Sequencer settings shown in the editor; clips 2..12 are stored in the patch."),
    ClipQuant => choice("clip_quant", "Clip Switch", "Clp Qnt", CLIP_QUANT_OPTIONS, 0,
        "When a clip change takes effect: at once, at the next step, or at the next bar. A new clip starts at its first step."),
    ClipKeySwitch => boolean("clip_key_switch", "Clip Key Switch", "Clp Key", false,
        "Notes from the key-switch base upward select clips 1..12 and do not sound."),
    ClipKeyBase => int("clip_key_base", "Clip Key Base", "Clp Base", Unit::None, (0, 115, 24),
        "MIDI note of the key switch for clip 1 (default 24 = C1); the next 11 keys select clips 2..12."),
    // Spectral engine parity (Serum 2 parity Wave 4), appended after the v0.2.0 freeze.
    Osc1SpUniOn => boolean("osc1_sp_uni_on", "Osc 1 Spectral Unison", "O1 SUni", false,
        "Spectral: run the Unison voices, Detune, Width, Blend, Mode and Curve of this osc on the Spectral engine (every lane is a full spectral voice: costs CPU per lane). Off = one voice."),
    Osc1SpUniSpan => float("osc1_sp_uni_span", "Osc 1 Spectral Unison Span", "O1 SUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: fixed position offset between lanes (outer lanes ±25 % of the sample or table at 100 %)."),
    Osc1SpUniW1 => float("osc1_sp_uni_w1", "Osc 1 Spectral Unison Warp 1", "O1 SUW1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 1 amount across the lanes."),
    Osc1SpUniW2 => float("osc1_sp_uni_w2", "Osc 1 Spectral Unison Warp 2", "O1 SUW2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 2 amount across the lanes."),
    Osc1SpWarp1Mode => choice("osc1_sp_warp1_mode", "Osc 1 Spectral Warp 1 Mode", "O1 SW1M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 1 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc1SpWarp1Amt => float("osc1_sp_warp1_amt", "Osc 1 Spectral Warp 1 Amt", "O1 SW1A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 1 amount (Shift ±500 Hz, Stretch ±1 octave, Smear 0..24 bins, Comb: + keeps the harmonics, − the gaps)."),
    Osc1SpWarp2Mode => choice("osc1_sp_warp2_mode", "Osc 1 Spectral Warp 2 Mode", "O1 SW2M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 2 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc1SpWarp2Amt => float("osc1_sp_warp2_amt", "Osc 1 Spectral Warp 2 Amt", "O1 SW2A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 2 amount."),
    Osc2SpUniOn => boolean("osc2_sp_uni_on", "Osc 2 Spectral Unison", "O2 SUni", false,
        "Spectral: run the Unison voices, Detune, Width, Blend, Mode and Curve of this osc on the Spectral engine (every lane is a full spectral voice: costs CPU per lane). Off = one voice."),
    Osc2SpUniSpan => float("osc2_sp_uni_span", "Osc 2 Spectral Unison Span", "O2 SUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: fixed position offset between lanes (outer lanes ±25 % of the sample or table at 100 %)."),
    Osc2SpUniW1 => float("osc2_sp_uni_w1", "Osc 2 Spectral Unison Warp 1", "O2 SUW1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 1 amount across the lanes."),
    Osc2SpUniW2 => float("osc2_sp_uni_w2", "Osc 2 Spectral Unison Warp 2", "O2 SUW2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 2 amount across the lanes."),
    Osc2SpWarp1Mode => choice("osc2_sp_warp1_mode", "Osc 2 Spectral Warp 1 Mode", "O2 SW1M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 1 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc2SpWarp1Amt => float("osc2_sp_warp1_amt", "Osc 2 Spectral Warp 1 Amt", "O2 SW1A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 1 amount (Shift ±500 Hz, Stretch ±1 octave, Smear 0..24 bins, Comb: + keeps the harmonics, − the gaps)."),
    Osc2SpWarp2Mode => choice("osc2_sp_warp2_mode", "Osc 2 Spectral Warp 2 Mode", "O2 SW2M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 2 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc2SpWarp2Amt => float("osc2_sp_warp2_amt", "Osc 2 Spectral Warp 2 Amt", "O2 SW2A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 2 amount."),
    Osc3SpUniOn => boolean("osc3_sp_uni_on", "Osc 3 Spectral Unison", "O3 SUni", false,
        "Spectral: run the Unison voices, Detune, Width, Blend, Mode and Curve of this osc on the Spectral engine (every lane is a full spectral voice: costs CPU per lane). Off = one voice."),
    Osc3SpUniSpan => float("osc3_sp_uni_span", "Osc 3 Spectral Unison Span", "O3 SUSp", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: fixed position offset between lanes (outer lanes ±25 % of the sample or table at 100 %)."),
    Osc3SpUniW1 => float("osc3_sp_uni_w1", "Osc 3 Spectral Unison Warp 1", "O3 SUW1", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 1 amount across the lanes."),
    Osc3SpUniW2 => float("osc3_sp_uni_w2", "Osc 3 Spectral Unison Warp 2", "O3 SUW2", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Spectral unison: spread of the Warp 2 amount across the lanes."),
    Osc3SpWarp1Mode => choice("osc3_sp_warp1_mode", "Osc 3 Spectral Warp 1 Mode", "O3 SW1M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 1 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc3SpWarp1Amt => float("osc3_sp_warp1_amt", "Osc 3 Spectral Warp 1 Amt", "O3 SW1A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 1 amount (Shift ±500 Hz, Stretch ±1 octave, Smear 0..24 bins, Comb: + keeps the harmonics, − the gaps)."),
    Osc3SpWarp2Mode => choice("osc3_sp_warp2_mode", "Osc 3 Spectral Warp 2 Mode", "O3 SW2M", SP_WARP_OPTIONS, 0,
        "Spectral: warp slot 2 mode (Off, Shift, Stretch, Smear, Comb)."),
    Osc3SpWarp2Amt => float("osc3_sp_warp2_amt", "Osc 3 Spectral Warp 2 Amt", "O3 SW2A", Unit::Percent, (-1.0, 1.0, 0.0, 1.0), SMOOTH,
        "Spectral: warp slot 2 amount."),
    // Convolve pre-delay BPM sync (issue #70, appended after the v0.2.0 freeze).
    FxConvPreSync => boolean("fx_conv_pre_sync", "FX Convolve Pre-Delay Sync", "Cnv Snc", false, "Sync Convolve pre-delay to host tempo."),
    FxConvPreDiv => choice("fx_conv_pre_div", "FX Convolve Pre-Delay Div", "Cnv Div", LFO_DIV_OPTIONS, 8, "Tempo-synced Convolve pre-delay (clamped to 250 ms)."),
    Bus1ConvPreSync => boolean("bus1_conv_pre_sync", "Bus 1 Convolve Pre-Delay Sync", "1Cnv Snc", false, "FX bus 1: sync Convolve pre-delay to host tempo."),
    Bus1ConvPreDiv => choice("bus1_conv_pre_div", "Bus 1 Convolve Pre-Delay Div", "1Cnv Div", LFO_DIV_OPTIONS, 8, "FX bus 1: tempo-synced Convolve pre-delay (clamped to 250 ms)."),
    Bus2ConvPreSync => boolean("bus2_conv_pre_sync", "Bus 2 Convolve Pre-Delay Sync", "2Cnv Snc", false, "FX bus 2: sync Convolve pre-delay to host tempo."),
    Bus2ConvPreDiv => choice("bus2_conv_pre_div", "Bus 2 Convolve Pre-Delay Div", "2Cnv Div", LFO_DIV_OPTIONS, 8, "FX bus 2: tempo-synced Convolve pre-delay (clamped to 250 ms)."),
    // Microtuning (Wave 7, appended).
    TuneA4 => float("tune_a4", "A4 Reference", "A4 Hz", Unit::None, (400.0, 480.0, 440.0, 1.0), 0.0,
        "Frequency of A4 in Hz (400-480, default 440). A loaded Scala tuning keeps its own reference."),
    // Global voice control (appended).
    VoicePanRand => float("voice_pan_rand", "Voice Pan Random", "V Pan", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Random stereo position per note for the oscillators, sub and noise (100 % = up to hard left/right)."),
    VoiceDetuneRand => float("voice_detune_rand", "Voice Detune Random", "V Det", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Random pitch offset per note (100 % = up to +/-50 cents)."),
    VoiceCutoffRand => float("voice_cutoff_rand", "Voice Cutoff Random", "V Cut", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Random cutoff offset of Filter 1 and 2 per note (100 % = up to +/-1 octave)."),
    VoiceEnvRand => float("voice_env_rand", "Voice Env Random", "V Env", Unit::Percent, (0.0, 1.0, 0.0, 1.0), 0.0,
        "Random envelope speed per note: attack, decay and release of all envelopes (100 % = half to double)."),
    EnvScale => float("env_scale", "Env Time Scale", "Env x", Unit::Percent, (0.25, 4.0, 1.0, 0.4307), 0.0,
        "Scales the times of all envelopes (100 % = as set)."),
    LfoScale => float("lfo_scale", "LFO Rate Scale", "LFO x", Unit::Percent, (0.25, 4.0, 1.0, 0.4307), 0.0,
        "Scales the rate of all LFOs, free and tempo-synced (100 % = as set)."),
    SmoothingOff => boolean("smoothing_off", "Disable Smoothing", "NoSmooth", false,
        "Parameter changes apply at once instead of gliding (can click)."),
    StopOnTransport => boolean("stop_on_transport", "Silence On Stop", "StopMute", false,
        "Silences voices and effect tails when the host transport stops."),
}

/// Options of `clip_quant`.
pub const CLIP_QUANT_OPTIONS: &[&str] = &["Off", "Step", "Bar"];

/// Main-rack level parameter of each FX module, in `FxModuleId` order.
pub const FX_LEVEL_PIDS: [Pid; 15] = [
    Pid::FxDistLevel,
    Pid::FxMbLevel,
    Pid::FxEqLevel,
    Pid::FxChrLevel,
    Pid::FxFlgLevel,
    Pid::FxPhsLevel,
    Pid::FxDlyLevel,
    Pid::FxRevLevel,
    Pid::FxConvLevel,
    Pid::FxFshLevel,
    Pid::FxUtilLevel,
    Pid::FxSplitLevel,
    Pid::FxHypLevel,
    Pid::FxCompLevel,
    Pid::FxFltLevel,
];

/// Registry indices of the main FX rack's parameters (`fx_dist_on` ..= `fx_conv_gain`).
pub const FX_RACK_PARAMS: core::ops::RangeInclusive<usize> = Pid::FxDistOn as usize..=Pid::FxConvGain as usize;
/// Where each FX bus's copy of the rack parameters starts: bus `b`'s copy of main parameter `i`
/// sits at `BUS_FX_BASE[b] + (i - FX_RACK_PARAMS.start())`.
pub const BUS_FX_BASE: [usize; 2] = [Pid::Bus1DistOn as usize, Pid::Bus2DistOn as usize];
/// Registry indices of the main rack's second-instance FX parameters (#71), a subsequence of
/// [`FX_RACK_PARAMS`] (same order) for the modules in [`FX2_TAGS`].
pub const FX2_RACK_PARAMS: core::ops::RangeInclusive<usize> = Pid::FxDist2On as usize..=Pid::FxFsh2Retrig as usize;
/// Where each FX bus's copy of the second-instance parameters starts (like [`BUS_FX_BASE`]).
pub const BUS_FX2_BASE: [usize; 2] = [Pid::Bus1Dist2On as usize, Pid::Bus2Dist2On as usize];
/// Number of parameters in one rack block ([`FX_RACK_PARAMS`]).
pub const FX_RACK_LEN: usize = *FX_RACK_PARAMS.end() - *FX_RACK_PARAMS.start() + 1;
/// Marks a rack parameter without a second instance in [`fx2_map`].
pub const FX2_NONE: u16 = u16::MAX;

/// For each rack parameter (`i - FX_RACK_PARAMS.start()`), the offset of its second-instance copy
/// from [`FX2_RACK_PARAMS`]`.start()`, or [`FX2_NONE`]. Builds by ID lookup: call it once at setup.
pub fn fx2_map() -> [u16; FX_RACK_LEN] {
    let mut map = [FX2_NONE; FX_RACK_LEN];
    for (k, i) in FX_RACK_PARAMS.enumerate() {
        let id = &PARAMS[i].id[3..];
        let Some((tag, rest)) = id.split_once('_') else { continue };
        if FX2_TAGS.contains(&tag) {
            if let Some(p) = Pid::from_id(&format!("fx_{tag}2_{rest}")) {
                map[k] = (p as usize - FX2_RACK_PARAMS.start()) as u16;
            }
        }
    }
    map
}

/// Parameter-ID module tags of the FX types that have a second instance.
pub const FX2_TAGS: [&str; 11] = ["dist", "mb", "eq", "chr", "flg", "phs", "dly", "rev", "fsh", "util", "flt"];
/// Send levels into each FX bus, in source order Osc 1–3, Sub, Noise.
pub const BUS_SENDS: [[Pid; 5]; 2] = [
    [Pid::Bus1SendOsc1, Pid::Bus1SendOsc2, Pid::Bus1SendOsc3, Pid::Bus1SendSub, Pid::Bus1SendNoise],
    [Pid::Bus2SendOsc1, Pid::Bus2SendOsc2, Pid::Bus2SendOsc3, Pid::Bus2SendSub, Pid::Bus2SendNoise],
];
/// Return level of each FX bus.
pub const BUS_LEVELS: [Pid; 2] = [Pid::Bus1Level, Pid::Bus2Level];
/// Filter 1 / Filter 2 output send levels into each FX bus.
pub const BUS_FLT_SENDS: [[Pid; 2]; 2] =
    [[Pid::Bus1SendFlt1, Pid::Bus1SendFlt2], [Pid::Bus2SendFlt1, Pid::Bus2SendFlt2]];
/// Output routing of each FX bus (`BUS_OUT_OPTIONS`).
pub const BUS_OUTS: [Pid; 2] = [Pid::Bus1Out, Pid::Bus2Out];
/// Frequency shifter stereo direction (#70).
pub const FSH_DIR_OPTIONS: &[&str] = &["Same", "Opposite"];
/// EQ low band types (#70).
pub const EQ_LO_TYPE_OPTIONS: &[&str] = &["Shelf", "Peak", "High-pass"];
/// EQ high band types (#70).
pub const EQ_HI_TYPE_OPTIONS: &[&str] = &["Shelf", "Peak", "Low-pass"];
/// Reverb models (`*_rev_type`), in [`schachtel_dsp::fx::ReverbType`] order.
pub const REVERB_TYPE_OPTIONS: &[&str] = &["Classic", "Plate", "Hall", "Vintage", "Swirl", "Cavern"];
/// FX bus output targets (`bus{1,2}_out`).
pub const BUS_OUT_OPTIONS: &[&str] = &["Out", "Main FX", "Other Bus"];

/// Arpeggiator mode names (`arp_mode`). Order matches [`schachtel_engines::ArpMode`].
pub const ARP_MODE_OPTIONS: &[&str] = &["Up", "Down", "Up-Down", "As Played", "Random", "Chord"];

/// Compressor modes (`fx_comp_mode`).
pub const FX_COMP_MODE_OPTIONS: &[&str] = &["Compress", "Limit"];

/// Distortion mode names (`fx_dist_mode`).
pub const FX_DIST_OPTIONS: &[&str] = &["Tube", "Soft", "Hard", "Diode", "Fold", "Crush"];

/// Extra distortion shapes (`fx_dist_shape`, #64); "Classic" uses `fx_dist_mode`.
pub const FX_DIST_SHAPE_OPTIONS: &[&str] =
    &["Classic", "Diode 2", "Lin Fold", "Zero-Sq", "Asym", "Rectify", "Overdrive"];

/// Distortion filter positions (`fx_dist_flt`).
pub const FX_DIST_FILTER_OPTIONS: &[&str] = &["Off", "Pre", "Post"];

/// Delay mode names (`fx_dly_mode`).
pub const FX_DELAY_OPTIONS: &[&str] = &["Stereo", "Ping-Pong", "Tape", "Tap > Delay"];

/// Convolve IR preset names (`fx_conv_ir`).
pub const FX_CONVOLVE_OPTIONS: &[&str] = &["Room", "Plate", "Hall", "Spring"];

/// Splitter mode names (`fx_split_mode`).
pub const FX_SPLIT_OPTIONS: &[&str] = &["Low/High", "L/R", "M/S", "Low/Mid/High"];

/// Splitter lane of an FX module (`fx_*_lane`). Order matches [`schachtel_dsp::fx::FxLane`].
pub const FX_LANE_OPTIONS: &[&str] = &["Main", "A", "B", "C"];

/// Signature FX choice options.
pub const FX_RES_HARM_OPTIONS: &[&str] = &["Even", "Odd"];
pub const FX_SHAPER_TABLE_OPTIONS: &[&str] =
    &["Soft Sat", "Hard Clip", "Sine Fold", "Tri Fold", "Rectify", "Bit Step", "Chebyshev", "Asym Tube"];
pub const FX_SHAPER_EDGE_OPTIONS: &[&str] = &["Clamp", "Wrap"];
pub const FX_FLTTBL_OPTIONS: &[&str] =
    &["LP Sweep", "HP Sweep", "Formant", "Comb Peak", "Notch Bank", "Tilt", "Acid Peak", "Harmonic"];
pub const FX_FLTTBL_PHASE_OPTIONS: &[&str] = &["Minimum", "Linear"];

/// Parameter IDs for one rack's 6 Signature FX modules (Main, Bus 1, Bus 2).
#[derive(Copy, Clone, Debug)]
pub struct SigFxPids {
    pub disp_on: Pid,
    pub disp_amount: Pid,
    pub disp_freq: Pid,
    pub disp_pinch: Pid,
    pub disp_spread: Pid,
    pub disp_mix: Pid,
    pub disp_lane: Pid,
    pub disp_level: Pid,
    pub res_on: Pid,
    pub res_note: Pid,
    pub res_keytrk: Pid,
    pub res_decay: Pid,
    pub res_tone: Pid,
    pub res_harm: Pid,
    pub res_damp: Pid,
    pub res_mix: Pid,
    pub res_lane: Pid,
    pub res_level: Pid,
    pub trans_on: Pid,
    pub trans_atk: Pid,
    pub trans_pump: Pid,
    pub trans_sus: Pid,
    pub trans_speed: Pid,
    pub trans_clip: Pid,
    pub trans_mix: Pid,
    pub trans_lane: Pid,
    pub trans_level: Pid,
    pub shaper_on: Pid,
    pub shaper_preset: Pid,
    pub shaper_frame: Pid,
    pub shaper_drive: Pid,
    pub shaper_bias: Pid,
    pub shaper_edge: Pid,
    pub shaper_dc: Pid,
    pub shaper_mix: Pid,
    pub shaper_lane: Pid,
    pub shaper_level: Pid,
    pub tape_on: Pid,
    pub tape_stop: Pid,
    pub tape_stop_tm: Pid,
    pub tape_start_tm: Pid,
    pub tape_curve: Pid,
    pub tape_mix: Pid,
    pub tape_lane: Pid,
    pub tape_level: Pid,
    pub flttbl_on: Pid,
    pub flttbl_preset: Pid,
    pub flttbl_frame: Pid,
    pub flttbl_cutoff: Pid,
    pub flttbl_q: Pid,
    pub flttbl_tilt: Pid,
    pub flttbl_phase: Pid,
    pub flttbl_mix: Pid,
    pub flttbl_lane: Pid,
    pub flttbl_level: Pid,
}

/// Signature FX parameter IDs for Main Rack (0), Bus 1 (1), and Bus 2 (2).
pub const SIG_FX_PIDS: [SigFxPids; 3] = [
    SigFxPids {
        disp_on: Pid::FxDispOn,
        disp_amount: Pid::FxDispAmount,
        disp_freq: Pid::FxDispFreq,
        disp_pinch: Pid::FxDispPinch,
        disp_spread: Pid::FxDispSpread,
        disp_mix: Pid::FxDispMix,
        disp_lane: Pid::FxDispLane,
        disp_level: Pid::FxDispLevel,
        res_on: Pid::FxResOn,
        res_note: Pid::FxResNote,
        res_keytrk: Pid::FxResKeytrk,
        res_decay: Pid::FxResDecay,
        res_tone: Pid::FxResTone,
        res_harm: Pid::FxResHarm,
        res_damp: Pid::FxResDamp,
        res_mix: Pid::FxResMix,
        res_lane: Pid::FxResLane,
        res_level: Pid::FxResLevel,
        trans_on: Pid::FxTransOn,
        trans_atk: Pid::FxTransAtk,
        trans_pump: Pid::FxTransPump,
        trans_sus: Pid::FxTransSus,
        trans_speed: Pid::FxTransSpeed,
        trans_clip: Pid::FxTransClip,
        trans_mix: Pid::FxTransMix,
        trans_lane: Pid::FxTransLane,
        trans_level: Pid::FxTransLevel,
        shaper_on: Pid::FxShaperOn,
        shaper_preset: Pid::FxShaperPreset,
        shaper_frame: Pid::FxShaperFrame,
        shaper_drive: Pid::FxShaperDrive,
        shaper_bias: Pid::FxShaperBias,
        shaper_edge: Pid::FxShaperEdge,
        shaper_dc: Pid::FxShaperDc,
        shaper_mix: Pid::FxShaperMix,
        shaper_lane: Pid::FxShaperLane,
        shaper_level: Pid::FxShaperLevel,
        tape_on: Pid::FxTapeOn,
        tape_stop: Pid::FxTapeStop,
        tape_stop_tm: Pid::FxTapeStopTm,
        tape_start_tm: Pid::FxTapeStartTm,
        tape_curve: Pid::FxTapeCurve,
        tape_mix: Pid::FxTapeMix,
        tape_lane: Pid::FxTapeLane,
        tape_level: Pid::FxTapeLevel,
        flttbl_on: Pid::FxFlttblOn,
        flttbl_preset: Pid::FxFlttblPreset,
        flttbl_frame: Pid::FxFlttblFrame,
        flttbl_cutoff: Pid::FxFlttblCutoff,
        flttbl_q: Pid::FxFlttblQ,
        flttbl_tilt: Pid::FxFlttblTilt,
        flttbl_phase: Pid::FxFlttblPhase,
        flttbl_mix: Pid::FxFlttblMix,
        flttbl_lane: Pid::FxFlttblLane,
        flttbl_level: Pid::FxFlttblLevel,
    },
    SigFxPids {
        disp_on: Pid::Bus1DispOn,
        disp_amount: Pid::Bus1DispAmount,
        disp_freq: Pid::Bus1DispFreq,
        disp_pinch: Pid::Bus1DispPinch,
        disp_spread: Pid::Bus1DispSpread,
        disp_mix: Pid::Bus1DispMix,
        disp_lane: Pid::Bus1DispLane,
        disp_level: Pid::Bus1DispLevel,
        res_on: Pid::Bus1ResOn,
        res_note: Pid::Bus1ResNote,
        res_keytrk: Pid::Bus1ResKeytrk,
        res_decay: Pid::Bus1ResDecay,
        res_tone: Pid::Bus1ResTone,
        res_harm: Pid::Bus1ResHarm,
        res_damp: Pid::Bus1ResDamp,
        res_mix: Pid::Bus1ResMix,
        res_lane: Pid::Bus1ResLane,
        res_level: Pid::Bus1ResLevel,
        trans_on: Pid::Bus1TransOn,
        trans_atk: Pid::Bus1TransAtk,
        trans_pump: Pid::Bus1TransPump,
        trans_sus: Pid::Bus1TransSus,
        trans_speed: Pid::Bus1TransSpeed,
        trans_clip: Pid::Bus1TransClip,
        trans_mix: Pid::Bus1TransMix,
        trans_lane: Pid::Bus1TransLane,
        trans_level: Pid::Bus1TransLevel,
        shaper_on: Pid::Bus1ShaperOn,
        shaper_preset: Pid::Bus1ShaperPreset,
        shaper_frame: Pid::Bus1ShaperFrame,
        shaper_drive: Pid::Bus1ShaperDrive,
        shaper_bias: Pid::Bus1ShaperBias,
        shaper_edge: Pid::Bus1ShaperEdge,
        shaper_dc: Pid::Bus1ShaperDc,
        shaper_mix: Pid::Bus1ShaperMix,
        shaper_lane: Pid::Bus1ShaperLane,
        shaper_level: Pid::Bus1ShaperLevel,
        tape_on: Pid::Bus1TapeOn,
        tape_stop: Pid::Bus1TapeStop,
        tape_stop_tm: Pid::Bus1TapeStopTm,
        tape_start_tm: Pid::Bus1TapeStartTm,
        tape_curve: Pid::Bus1TapeCurve,
        tape_mix: Pid::Bus1TapeMix,
        tape_lane: Pid::Bus1TapeLane,
        tape_level: Pid::Bus1TapeLevel,
        flttbl_on: Pid::Bus1FlttblOn,
        flttbl_preset: Pid::Bus1FlttblPreset,
        flttbl_frame: Pid::Bus1FlttblFrame,
        flttbl_cutoff: Pid::Bus1FlttblCutoff,
        flttbl_q: Pid::Bus1FlttblQ,
        flttbl_tilt: Pid::Bus1FlttblTilt,
        flttbl_phase: Pid::Bus1FlttblPhase,
        flttbl_mix: Pid::Bus1FlttblMix,
        flttbl_lane: Pid::Bus1FlttblLane,
        flttbl_level: Pid::Bus1FlttblLevel,
    },
    SigFxPids {
        disp_on: Pid::Bus2DispOn,
        disp_amount: Pid::Bus2DispAmount,
        disp_freq: Pid::Bus2DispFreq,
        disp_pinch: Pid::Bus2DispPinch,
        disp_spread: Pid::Bus2DispSpread,
        disp_mix: Pid::Bus2DispMix,
        disp_lane: Pid::Bus2DispLane,
        disp_level: Pid::Bus2DispLevel,
        res_on: Pid::Bus2ResOn,
        res_note: Pid::Bus2ResNote,
        res_keytrk: Pid::Bus2ResKeytrk,
        res_decay: Pid::Bus2ResDecay,
        res_tone: Pid::Bus2ResTone,
        res_harm: Pid::Bus2ResHarm,
        res_damp: Pid::Bus2ResDamp,
        res_mix: Pid::Bus2ResMix,
        res_lane: Pid::Bus2ResLane,
        res_level: Pid::Bus2ResLevel,
        trans_on: Pid::Bus2TransOn,
        trans_atk: Pid::Bus2TransAtk,
        trans_pump: Pid::Bus2TransPump,
        trans_sus: Pid::Bus2TransSus,
        trans_speed: Pid::Bus2TransSpeed,
        trans_clip: Pid::Bus2TransClip,
        trans_mix: Pid::Bus2TransMix,
        trans_lane: Pid::Bus2TransLane,
        trans_level: Pid::Bus2TransLevel,
        shaper_on: Pid::Bus2ShaperOn,
        shaper_preset: Pid::Bus2ShaperPreset,
        shaper_frame: Pid::Bus2ShaperFrame,
        shaper_drive: Pid::Bus2ShaperDrive,
        shaper_bias: Pid::Bus2ShaperBias,
        shaper_edge: Pid::Bus2ShaperEdge,
        shaper_dc: Pid::Bus2ShaperDc,
        shaper_mix: Pid::Bus2ShaperMix,
        shaper_lane: Pid::Bus2ShaperLane,
        shaper_level: Pid::Bus2ShaperLevel,
        tape_on: Pid::Bus2TapeOn,
        tape_stop: Pid::Bus2TapeStop,
        tape_stop_tm: Pid::Bus2TapeStopTm,
        tape_start_tm: Pid::Bus2TapeStartTm,
        tape_curve: Pid::Bus2TapeCurve,
        tape_mix: Pid::Bus2TapeMix,
        tape_lane: Pid::Bus2TapeLane,
        tape_level: Pid::Bus2TapeLevel,
        flttbl_on: Pid::Bus2FlttblOn,
        flttbl_preset: Pid::Bus2FlttblPreset,
        flttbl_frame: Pid::Bus2FlttblFrame,
        flttbl_cutoff: Pid::Bus2FlttblCutoff,
        flttbl_q: Pid::Bus2FlttblQ,
        flttbl_tilt: Pid::Bus2FlttblTilt,
        flttbl_phase: Pid::Bus2FlttblPhase,
        flttbl_mix: Pid::Bus2FlttblMix,
        flttbl_lane: Pid::Bus2FlttblLane,
        flttbl_level: Pid::Bus2FlttblLevel,
    },
];

/// Convolve pre-delay tempo-sync `(sync, div)` parameter IDs for Main Rack (0), Bus 1 (1), and Bus 2 (2).
pub const CONV_SYNC_PIDS: [(Pid, Pid); 3] = [
    (Pid::FxConvPreSync, Pid::FxConvPreDiv),
    (Pid::Bus1ConvPreSync, Pid::Bus1ConvPreDiv),
    (Pid::Bus2ConvPreSync, Pid::Bus2ConvPreDiv),
];

/// LFO waveform shape names (`lfo{1..10}_shape`). Order matches [`schachtel_dsp::lfo::LfoShape`].
pub const LFO_SHAPE_OPTIONS: &[&str] = &["Sine", "Tri", "Saw", "Square", "S&H", "Rnd", "Chaos", "Custom"];

/// Extended LFO topology names (`lfo{1..10}_ext_shape`). Order matches [`schachtel_dsp::lfo::LfoExtShape`].
pub const LFO_EXT_SHAPE_OPTIONS: &[&str] = &["Classic", "Rössler", "Path"];

/// LFO playback direction names (`lfo{1..10}_dir`). Order matches [`schachtel_dsp::lfo::LfoDir`].
pub const LFO_DIR_OPTIONS: &[&str] = &["Forward", "Reverse", "Ping-Pong"];

/// LFO trigger mode names (`lfo{1..10}_mode`). Order matches [`schachtel_dsp::lfo::LfoMode`].
pub const LFO_MODE_OPTIONS: &[&str] = &["Free", "Retrig", "Env"];

/// Phaser stage-count labels (`<rack>_phs_poles`); stages = 2 × (index + 1).
pub const PHASER_POLES_OPTIONS: &[&str] = &["2", "4", "6", "8", "10", "12"];

/// LFO tempo-sync division labels (`lfo{1..8}_div`). Order matches [`schachtel_dsp::lfo::SYNC_DIV_BEATS`].
pub const LFO_DIV_OPTIONS: &[&str] = &schachtel_dsp::lfo::SYNC_DIV_LABELS;

/// Parameter IDs for the 8 Macros.
pub const MACRO_PIDS: [Pid; 8] =
    [Pid::Macro1, Pid::Macro2, Pid::Macro3, Pid::Macro4, Pid::Macro5, Pid::Macro6, Pid::Macro7, Pid::Macro8];

/// Parameter IDs for one modulation ADSR envelope (`Env 2`, `Env 3`).
#[derive(Copy, Clone, Debug)]
pub struct ModEnvPids {
    pub attack: Pid,
    pub decay: Pid,
    pub sustain: Pid,
    pub release: Pid,
}

/// Parameter IDs for modulation envelopes 2 … 6.
pub const MOD_ENV_PIDS: [ModEnvPids; 5] = [
    ModEnvPids { attack: Pid::Env2Attack, decay: Pid::Env2Decay, sustain: Pid::Env2Sustain, release: Pid::Env2Release },
    ModEnvPids { attack: Pid::Env3Attack, decay: Pid::Env3Decay, sustain: Pid::Env3Sustain, release: Pid::Env3Release },
    ModEnvPids { attack: Pid::Env4Attack, decay: Pid::Env4Decay, sustain: Pid::Env4Sustain, release: Pid::Env4Release },
    ModEnvPids { attack: Pid::Env5Attack, decay: Pid::Env5Decay, sustain: Pid::Env5Sustain, release: Pid::Env5Release },
    ModEnvPids { attack: Pid::Env6Attack, decay: Pid::Env6Decay, sustain: Pid::Env6Sustain, release: Pid::Env6Release },
];

/// Extended DAHDSR parameter IDs for one envelope (`Env 1` .. `Env 6`).
#[derive(Copy, Clone, Debug)]
pub struct EnvExtPids {
    pub delay: Pid,
    pub hold: Pid,
    pub atk_curve: Pid,
    pub dec_curve: Pid,
    pub rel_curve: Pid,
    pub sync: Pid,
    pub legato: Pid,
}

/// Extended DAHDSR parameter IDs for Env 1..6 (index 0 = Amp Env 1).
pub const ENV_EXT_PIDS: [EnvExtPids; 6] = [
    EnvExtPids {
        delay: Pid::Env1Delay,
        hold: Pid::Env1Hold,
        atk_curve: Pid::Env1AtkCurve,
        dec_curve: Pid::Env1DecCurve,
        rel_curve: Pid::Env1RelCurve,
        sync: Pid::Env1Sync,
        legato: Pid::Env1Legato,
    },
    EnvExtPids {
        delay: Pid::Env2Delay,
        hold: Pid::Env2Hold,
        atk_curve: Pid::Env2AtkCurve,
        dec_curve: Pid::Env2DecCurve,
        rel_curve: Pid::Env2RelCurve,
        sync: Pid::Env2Sync,
        legato: Pid::Env2Legato,
    },
    EnvExtPids {
        delay: Pid::Env3Delay,
        hold: Pid::Env3Hold,
        atk_curve: Pid::Env3AtkCurve,
        dec_curve: Pid::Env3DecCurve,
        rel_curve: Pid::Env3RelCurve,
        sync: Pid::Env3Sync,
        legato: Pid::Env3Legato,
    },
    EnvExtPids {
        delay: Pid::Env4Delay,
        hold: Pid::Env4Hold,
        atk_curve: Pid::Env4AtkCurve,
        dec_curve: Pid::Env4DecCurve,
        rel_curve: Pid::Env4RelCurve,
        sync: Pid::Env4Sync,
        legato: Pid::Env4Legato,
    },
    EnvExtPids {
        delay: Pid::Env5Delay,
        hold: Pid::Env5Hold,
        atk_curve: Pid::Env5AtkCurve,
        dec_curve: Pid::Env5DecCurve,
        rel_curve: Pid::Env5RelCurve,
        sync: Pid::Env5Sync,
        legato: Pid::Env5Legato,
    },
    EnvExtPids {
        delay: Pid::Env6Delay,
        hold: Pid::Env6Hold,
        atk_curve: Pid::Env6AtkCurve,
        dec_curve: Pid::Env6DecCurve,
        rel_curve: Pid::Env6RelCurve,
        sync: Pid::Env6Sync,
        legato: Pid::Env6Legato,
    },
];

/// Parameter IDs of the CC numbers read by mod sources CC A … CC D.
pub const CC_NUM_PIDS: [Pid; 4] = [Pid::Cc1Num, Pid::Cc2Num, Pid::Cc3Num, Pid::Cc4Num];

/// Parameter IDs for one LFO slot (`LFO 1` .. `LFO 10`).
#[derive(Copy, Clone, Debug)]
pub struct LfoPids {
    pub shape: Pid,
    pub mode: Pid,
    pub sync: Pid,
    pub rate: Pid,
    pub div: Pid,
    pub phase: Pid,
    pub delay: Pid,
    pub rise: Pid,
    pub smooth: Pid,
    pub ext_shape: Pid,
    pub dir: Pid,
    pub mono: Pid,
    pub anchor: Pid,
}

/// Parameter IDs for LFO 1–10.
pub const LFO_PIDS: [LfoPids; 10] = [
    LfoPids {
        shape: Pid::Lfo1Shape,
        mode: Pid::Lfo1Mode,
        sync: Pid::Lfo1Sync,
        rate: Pid::Lfo1Rate,
        div: Pid::Lfo1Div,
        phase: Pid::Lfo1Phase,
        delay: Pid::Lfo1Delay,
        rise: Pid::Lfo1Rise,
        smooth: Pid::Lfo1Smooth,
        ext_shape: Pid::Lfo1ExtShape,
        dir: Pid::Lfo1Dir,
        mono: Pid::Lfo1Mono,
        anchor: Pid::Lfo1Anchor,
    },
    LfoPids {
        shape: Pid::Lfo2Shape,
        mode: Pid::Lfo2Mode,
        sync: Pid::Lfo2Sync,
        rate: Pid::Lfo2Rate,
        div: Pid::Lfo2Div,
        phase: Pid::Lfo2Phase,
        delay: Pid::Lfo2Delay,
        rise: Pid::Lfo2Rise,
        smooth: Pid::Lfo2Smooth,
        ext_shape: Pid::Lfo2ExtShape,
        dir: Pid::Lfo2Dir,
        mono: Pid::Lfo2Mono,
        anchor: Pid::Lfo2Anchor,
    },
    LfoPids {
        shape: Pid::Lfo3Shape,
        mode: Pid::Lfo3Mode,
        sync: Pid::Lfo3Sync,
        rate: Pid::Lfo3Rate,
        div: Pid::Lfo3Div,
        phase: Pid::Lfo3Phase,
        delay: Pid::Lfo3Delay,
        rise: Pid::Lfo3Rise,
        smooth: Pid::Lfo3Smooth,
        ext_shape: Pid::Lfo3ExtShape,
        dir: Pid::Lfo3Dir,
        mono: Pid::Lfo3Mono,
        anchor: Pid::Lfo3Anchor,
    },
    LfoPids {
        shape: Pid::Lfo4Shape,
        mode: Pid::Lfo4Mode,
        sync: Pid::Lfo4Sync,
        rate: Pid::Lfo4Rate,
        div: Pid::Lfo4Div,
        phase: Pid::Lfo4Phase,
        delay: Pid::Lfo4Delay,
        rise: Pid::Lfo4Rise,
        smooth: Pid::Lfo4Smooth,
        ext_shape: Pid::Lfo4ExtShape,
        dir: Pid::Lfo4Dir,
        mono: Pid::Lfo4Mono,
        anchor: Pid::Lfo4Anchor,
    },
    LfoPids {
        shape: Pid::Lfo5Shape,
        mode: Pid::Lfo5Mode,
        sync: Pid::Lfo5Sync,
        rate: Pid::Lfo5Rate,
        div: Pid::Lfo5Div,
        phase: Pid::Lfo5Phase,
        delay: Pid::Lfo5Delay,
        rise: Pid::Lfo5Rise,
        smooth: Pid::Lfo5Smooth,
        ext_shape: Pid::Lfo5ExtShape,
        dir: Pid::Lfo5Dir,
        mono: Pid::Lfo5Mono,
        anchor: Pid::Lfo5Anchor,
    },
    LfoPids {
        shape: Pid::Lfo6Shape,
        mode: Pid::Lfo6Mode,
        sync: Pid::Lfo6Sync,
        rate: Pid::Lfo6Rate,
        div: Pid::Lfo6Div,
        phase: Pid::Lfo6Phase,
        delay: Pid::Lfo6Delay,
        rise: Pid::Lfo6Rise,
        smooth: Pid::Lfo6Smooth,
        ext_shape: Pid::Lfo6ExtShape,
        dir: Pid::Lfo6Dir,
        mono: Pid::Lfo6Mono,
        anchor: Pid::Lfo6Anchor,
    },
    LfoPids {
        shape: Pid::Lfo7Shape,
        mode: Pid::Lfo7Mode,
        sync: Pid::Lfo7Sync,
        rate: Pid::Lfo7Rate,
        div: Pid::Lfo7Div,
        phase: Pid::Lfo7Phase,
        delay: Pid::Lfo7Delay,
        rise: Pid::Lfo7Rise,
        smooth: Pid::Lfo7Smooth,
        ext_shape: Pid::Lfo7ExtShape,
        dir: Pid::Lfo7Dir,
        mono: Pid::Lfo7Mono,
        anchor: Pid::Lfo7Anchor,
    },
    LfoPids {
        shape: Pid::Lfo8Shape,
        mode: Pid::Lfo8Mode,
        sync: Pid::Lfo8Sync,
        rate: Pid::Lfo8Rate,
        div: Pid::Lfo8Div,
        phase: Pid::Lfo8Phase,
        delay: Pid::Lfo8Delay,
        rise: Pid::Lfo8Rise,
        smooth: Pid::Lfo8Smooth,
        ext_shape: Pid::Lfo8ExtShape,
        dir: Pid::Lfo8Dir,
        mono: Pid::Lfo8Mono,
        anchor: Pid::Lfo8Anchor,
    },
    LfoPids {
        shape: Pid::Lfo9Shape,
        mode: Pid::Lfo9Mode,
        sync: Pid::Lfo9Sync,
        rate: Pid::Lfo9Rate,
        div: Pid::Lfo9Div,
        phase: Pid::Lfo9Phase,
        delay: Pid::Lfo9Delay,
        rise: Pid::Lfo9Rise,
        smooth: Pid::Lfo9Smooth,
        ext_shape: Pid::Lfo9ExtShape,
        dir: Pid::Lfo9Dir,
        mono: Pid::Lfo9Mono,
        anchor: Pid::Lfo9Anchor,
    },
    LfoPids {
        shape: Pid::Lfo10Shape,
        mode: Pid::Lfo10Mode,
        sync: Pid::Lfo10Sync,
        rate: Pid::Lfo10Rate,
        div: Pid::Lfo10Div,
        phase: Pid::Lfo10Phase,
        delay: Pid::Lfo10Delay,
        rise: Pid::Lfo10Rise,
        smooth: Pid::Lfo10Smooth,
        ext_shape: Pid::Lfo10ExtShape,
        dir: Pid::Lfo10Dir,
        mono: Pid::Lfo10Mono,
        anchor: Pid::Lfo10Anchor,
    },
];

/// High-rate switch of LFO 1-10 (`lfo{n}_hi`): rate x [`LFO_HI_FACTOR`], needs the fine control rate.
pub const LFO_HI_PIDS: [Pid; 10] = [
    Pid::Lfo1Hi,
    Pid::Lfo2Hi,
    Pid::Lfo3Hi,
    Pid::Lfo4Hi,
    Pid::Lfo5Hi,
    Pid::Lfo6Hi,
    Pid::Lfo7Hi,
    Pid::Lfo8Hi,
    Pid::Lfo9Hi,
    Pid::Lfo10Hi,
];

/// Rate multiplier of a high-rate LFO (0.02..40 Hz becomes 0.5..1000 Hz).
pub const LFO_HI_FACTOR: f32 = 25.0;

/// Filter algorithm names (`flt{1,2}_type`). Order matches [`schachtel_dsp::filter::FilterType`].
pub const FILTER_TYPE_OPTIONS: &[&str] = &[
    "Ladder LP",
    "SVF LP 12",
    "SVF LP 24",
    "SVF HP 12",
    "SVF HP 24",
    "SVF BP 12",
    "SVF Notch",
    "SVF Peak",
    "Comb +",
    "Comb -",
    "Formant",
    "Phaser",
    "Moog",
    "Acid",
    "Low Shelf",
    "High Shelf",
    "Bell",
    "Dual",
];

/// Extended Serum-2-parity filter algorithm names (`flt{1,2}_ext_type`, `{fx,bus1,bus2}_flt_ext_type`).
/// Order matches [`schachtel_dsp::filter::FilterExtType::from_index`].
pub const FILTER_EXT_TYPE_OPTIONS: &[&str] = &[
    "Classic",
    "Morph LBH",
    "Morph LPH",
    "Morph LNH",
    "Morph BPN",
    "WSP",
    "DJ Filter",
    "Diffuser",
    "MG Clean",
    "EMS Ladder",
    "MG Dirty",
    "Dual Comb",
    "Ring Mod",
    "Sampled",
    "Sampled -",
    "French LP",
    "German LP",
    "Add Bass",
    "Band Reject",
    "Dist Comb",
    "Scream",
    "Flanger +",
    "Flanger -",
    "Allpass",
];

/// Extended FX Filter parameter IDs per rack (`[Main, Bus 1, Bus 2]`).
#[derive(Copy, Clone, Debug)]
pub struct FxFltExtPids {
    pub ext_type: Pid,
    pub morph: Pid,
    pub clean: Pid,
}

/// Extended FX Filter parameter IDs (`Main`, `Bus 1`, `Bus 2`).
pub const FX_FLT_EXT_PIDS: [FxFltExtPids; 3] = [
    FxFltExtPids { ext_type: Pid::FxFltExtType, morph: Pid::FxFltMorph, clean: Pid::FxFltClean },
    FxFltExtPids { ext_type: Pid::Bus1FltExtType, morph: Pid::Bus1FltMorph, clean: Pid::Bus1FltClean },
    FxFltExtPids { ext_type: Pid::Bus2FltExtType, morph: Pid::Bus2FltMorph, clean: Pid::Bus2FltClean },
];

/// Second-instance Extended FX Filter parameter IDs (`Main`, `Bus 1`, `Bus 2`).
pub const FX_FLT2_EXT_PIDS: [FxFltExtPids; 3] = [
    FxFltExtPids { ext_type: Pid::FxFlt2ExtType, morph: Pid::FxFlt2Morph, clean: Pid::FxFlt2Clean },
    FxFltExtPids { ext_type: Pid::Bus1Flt2ExtType, morph: Pid::Bus1Flt2Morph, clean: Pid::Bus1Flt2Clean },
    FxFltExtPids { ext_type: Pid::Bus2Flt2ExtType, morph: Pid::Bus2Flt2Morph, clean: Pid::Bus2Flt2Clean },
];

/// Dual filter stage pairs (`flt*_pair`); order matches `DualPair::from_index`.
pub const DUAL_PAIR_OPTIONS: &[&str] =
    &["Lo/Hi", "Lo/Bd", "Lo/Pk", "Lo/Nt", "Hi/Bd", "Hi/Pk", "Hi/Nt", "Bd/Pk", "Bd/Nt", "Pk/Pk", "Pk/Nt", "Nt/Nt"];

/// Filter slope options (`flt*_slope`); order matches `FilterSlope::from_index`.
pub const FILTER_SLOPE_OPTIONS: &[&str] = &["Native", "6 dB", "12 dB", "18 dB", "24 dB"];

/// Filter topology options (`flt_routing`).
pub const FILTER_ROUTING_OPTIONS: &[&str] = &["Serial", "Parallel"];

/// Per-source filter routing options (`osc*_flt`, `sub_flt`, `noise_flt`).
pub const SRC_FILTER_OPTIONS: &[&str] = &["F1", "F2", "Both", "Direct"];

/// Parameter IDs of one filter slot.
#[derive(Copy, Clone, Debug)]
pub struct FilterPids {
    pub on: Pid,
    pub kind: Pid,
    pub cutoff: Pid,
    pub res: Pid,
    pub drive: Pid,
    pub env: Pid,
    pub keytrk: Pid,
    pub mix: Pid,
    pub spread: Pid,
    pub slope: Pid,
    pub fat: Pid,
    pub gain: Pid,
    pub pair: Pid,
    pub offset: Pid,
    pub ext_type: Pid,
    pub morph: Pid,
    pub level: Pid,
    pub clean: Pid,
    pub stage_sat: Pid,
}

/// Parameter IDs per filter slot (`F1`, `F2`).
pub const FLT_PIDS: [FilterPids; 2] = [
    FilterPids {
        on: Pid::Flt1On,
        kind: Pid::Flt1Type,
        cutoff: Pid::Flt1Cutoff,
        res: Pid::Flt1Res,
        drive: Pid::Flt1Drive,
        env: Pid::Flt1Env,
        keytrk: Pid::Flt1Keytrk,
        mix: Pid::Flt1Mix,
        spread: Pid::Flt1Spread,
        slope: Pid::Flt1Slope,
        fat: Pid::Flt1Fat,
        gain: Pid::Flt1Gain,
        pair: Pid::Flt1Pair,
        offset: Pid::Flt1Offset,
        ext_type: Pid::Flt1ExtType,
        morph: Pid::Flt1Morph,
        level: Pid::Flt1Level,
        clean: Pid::Flt1Clean,
        stage_sat: Pid::Flt1StageSat,
    },
    FilterPids {
        on: Pid::Flt2On,
        kind: Pid::Flt2Type,
        cutoff: Pid::Flt2Cutoff,
        res: Pid::Flt2Res,
        drive: Pid::Flt2Drive,
        env: Pid::Flt2Env,
        keytrk: Pid::Flt2Keytrk,
        mix: Pid::Flt2Mix,
        spread: Pid::Flt2Spread,
        slope: Pid::Flt2Slope,
        fat: Pid::Flt2Fat,
        gain: Pid::Flt2Gain,
        pair: Pid::Flt2Pair,
        offset: Pid::Flt2Offset,
        ext_type: Pid::Flt2ExtType,
        morph: Pid::Flt2Morph,
        level: Pid::Flt2Level,
        clean: Pid::Flt2Clean,
        stage_sat: Pid::Flt2StageSat,
    },
];

/// Modulator index of an FM route: osc 1–3 = 0..3, then the sub osc and noise.
pub const FM_SRC_SUB: usize = 3;
/// Noise as FM modulator (see [`FM_SRC_SUB`]).
pub const FM_SRC_NOISE: usize = 4;
/// Filter 1 output as FM modulator (previous control block, mono).
pub const FM_SRC_FLT1: usize = 5;
/// Filter 2 output as FM modulator (previous control block, mono).
pub const FM_SRC_FLT2: usize = 6;
/// Number of FM modulator sources (3 oscs, sub, noise, 2 filters).
pub const FM_SRCS: usize = 7;

/// One FM / PM / AM route: modulator `src` (see [`FM_SRC_SUB`]) → carrier osc `dst` (0..3).
#[derive(Copy, Clone, Debug)]
pub struct FmRoute {
    pub src: usize,
    pub dst: usize,
    pub pid: Pid,
}

/// Every FM route.
pub const FM_ROUTES: &[FmRoute] = &[
    FmRoute { src: 2, dst: 1, pid: Pid::Fm3To2 },
    FmRoute { src: 2, dst: 0, pid: Pid::Fm3To1 },
    FmRoute { src: 1, dst: 0, pid: Pid::Fm2To1 },
    FmRoute { src: FM_SRC_SUB, dst: 0, pid: Pid::FmSubTo1 },
    FmRoute { src: FM_SRC_SUB, dst: 1, pid: Pid::FmSubTo2 },
    FmRoute { src: FM_SRC_SUB, dst: 2, pid: Pid::FmSubTo3 },
    FmRoute { src: FM_SRC_NOISE, dst: 0, pid: Pid::FmNoiseTo1 },
    FmRoute { src: FM_SRC_NOISE, dst: 1, pid: Pid::FmNoiseTo2 },
    FmRoute { src: FM_SRC_NOISE, dst: 2, pid: Pid::FmNoiseTo3 },
    FmRoute { src: 0, dst: 1, pid: Pid::Fm1To2 },
    FmRoute { src: 0, dst: 2, pid: Pid::Fm1To3 },
    FmRoute { src: 1, dst: 2, pid: Pid::Fm2To3 },
    FmRoute { src: FM_SRC_FLT1, dst: 0, pid: Pid::FmFlt1To1 },
    FmRoute { src: FM_SRC_FLT1, dst: 1, pid: Pid::FmFlt1To2 },
    FmRoute { src: FM_SRC_FLT1, dst: 2, pid: Pid::FmFlt1To3 },
    FmRoute { src: FM_SRC_FLT2, dst: 0, pid: Pid::FmFlt2To1 },
    FmRoute { src: FM_SRC_FLT2, dst: 1, pid: Pid::FmFlt2To2 },
    FmRoute { src: FM_SRC_FLT2, dst: 2, pid: Pid::FmFlt2To3 },
    FmRoute { src: 0, dst: 0, pid: Pid::Fb1 },
    FmRoute { src: 1, dst: 1, pid: Pid::Fb2 },
    FmRoute { src: 2, dst: 2, pid: Pid::Fb3 },
];

/// `osc*_fm_mode` per osc slot.
pub const FM_MODE_PIDS: [Pid; 3] = [Pid::Osc1FmMode, Pid::Osc2FmMode, Pid::Osc3FmMode];

/// Number of registry parameters.
pub const NUM_PARAMS: usize = PARAMS.len();

impl Pid {
    /// Registry entry.
    pub fn spec(self) -> &'static ParamSpec {
        &PARAMS[self as usize]
    }

    /// Look up by stable string ID.
    pub fn from_id(id: &str) -> Option<Pid> {
        PARAMS.iter().position(|p| p.id == id).map(|i| Pid::ALL[i])
    }
}

/// Number of appended granular parameters per oscillator ([`OscPids::gr_ext`]).
pub const GR_EXT_COUNT: usize = 26;

/// Index into [`OscPids::gr_ext`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GrExt {
    Shape,
    WinAmt,
    WinAmtRand,
    WinSkew,
    WinSkewRand,
    LenRand,
    LevelRand,
    RevAll,
    DensMode,
    DensDiv,
    Grains,
    Jump,
    Max,
    LenMode,
    LenDiv,
    LenPct,
    ScanRange,
    ScanRev,
    ScanKt,
    ScanMode,
    ScanDiv,
    Loop,
    LoopGrains,
    UniStart,
    UniSpan,
    UniSpawn,
}

/// Number of appended spectral parameters per oscillator ([`OscPids::sp_ext`]).
pub const SP_EXT_COUNT: usize = 19;

/// Index into [`OscPids::sp_ext`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SpExt {
    ScanRange,
    ScanRev,
    ScanKt,
    ScanMode,
    ScanDiv,
    Loop,
    Transients,
    FltMode,
    FltCut,
    FltSharp,
    FltMix,
    UniOn,
    UniSpan,
    UniW1,
    UniW2,
    Warp1Mode,
    Warp1Amt,
    Warp2Mode,
    Warp2Amt,
}

/// Parameter IDs of one oscillator slot.
#[derive(Copy, Clone, Debug)]
pub struct OscPids {
    pub on: Pid,
    pub level: Pid,
    pub pan: Pid,
    pub oct: Pid,
    pub semi: Pid,
    pub fine: Pid,
    pub pos: Pid,
    pub unison: Pid,
    pub detune: Pid,
    pub width: Pid,
    pub kind: Pid,
    pub root: Pid,
    pub start: Pid,
    pub looping: Pid,
    pub loop_start: Pid,
    pub loop_end: Pid,
    pub xfade: Pid,
    pub gr_src: Pid,
    pub gr_win: Pid,
    pub gr_pos: Pid,
    pub gr_spray: Pid,
    pub gr_size: Pid,
    pub gr_density: Pid,
    pub gr_scan: Pid,
    pub gr_pitch_spread: Pid,
    pub gr_pan_spread: Pid,
    pub gr_reverse: Pid,
    pub sp_src: Pid,
    pub sp_freeze: Pid,
    pub sp_pos: Pid,
    pub sp_speed: Pid,
    pub sp_blur: Pid,
    pub sp_shift: Pid,
    pub sp_tilt: Pid,
    pub sp_lo_cut: Pid,
    pub sp_hi_cut: Pid,
    pub sp_phase: Pid,
    pub wt_warp: Pid,
    pub wt_warp_amt: Pid,
    pub sp_mod_src: Pid,
    pub sp_mod_mode: Pid,
    pub sp_mod_amt: Pid,
    pub sp_motion: Pid,
    pub sp_motion_rate: Pid,
    pub warp1_mode: Pid,
    pub warp1_amt: Pid,
    pub warp2_mode: Pid,
    pub warp2_amt: Pid,
    pub warp1_ext: Pid,
    pub warp2_ext: Pid,
    pub loop_ext: Pid,
    pub loop_link: Pid,
    pub end: Pid,
    pub gr_manual: Pid,
    pub gr_slices: Pid,
    pub loop_rel: Pid,
    pub loop_exit: Pid,
    pub uni_stack: Pid,
    pub uni_curve: Pid,
    pub uni_mode: Pid,
    pub uni_drift: Pid,
    pub uni_blend: Pid,
    pub uni_phase: Pid,
    /// Granular parameters appended for Serum 2 parity, in [`GrExt`] order.
    pub gr_ext: [Pid; GR_EXT_COUNT],
    /// Spectral parameters appended for Serum 2 parity, in [`SpExt`] order.
    pub sp_ext: [Pid; SP_EXT_COUNT],
    pub st_src: Pid,
    pub st_win: Pid,
    pub st_freeze: Pid,
    pub st_stretch: Pid,
    pub st_pos: Pid,
    pub st_harm: Pid,
    pub st_oct_sub: Pid,
    pub st_oct_hi: Pid,
    pub st_spread: Pid,
    pub st_tonal: Pid,
    pub st_lo_cut: Pid,
    pub st_hi_cut: Pid,
    pub st_comp: Pid,
    pub flt: Pid,
    pub flt_blend: Pid,
    pub keytrack: Pid,
    pub phase: Pid,
    pub phase_mem: Pid,
    pub scan: Pid,
    pub key_lo: Pid,
    pub key_hi: Pid,
}

/// Parameter IDs per osc slot.
pub const OSC_PIDS: [OscPids; 3] = [
    OscPids {
        on: Pid::Osc1On,
        level: Pid::Osc1Level,
        pan: Pid::Osc1Pan,
        oct: Pid::Osc1Oct,
        semi: Pid::Osc1Semi,
        fine: Pid::Osc1Fine,
        pos: Pid::Osc1Pos,
        unison: Pid::Osc1Unison,
        detune: Pid::Osc1Detune,
        width: Pid::Osc1Width,
        kind: Pid::Osc1Type,
        root: Pid::Osc1Root,
        start: Pid::Osc1Start,
        looping: Pid::Osc1Loop,
        loop_start: Pid::Osc1LoopStart,
        loop_end: Pid::Osc1LoopEnd,
        xfade: Pid::Osc1Xfade,
        gr_src: Pid::Osc1GrSrc,
        gr_win: Pid::Osc1GrWin,
        gr_pos: Pid::Osc1GrPos,
        gr_spray: Pid::Osc1GrSpray,
        gr_size: Pid::Osc1GrSize,
        gr_density: Pid::Osc1GrDensity,
        gr_scan: Pid::Osc1GrScan,
        gr_pitch_spread: Pid::Osc1GrPitchSpread,
        gr_pan_spread: Pid::Osc1GrPanSpread,
        gr_reverse: Pid::Osc1GrReverse,
        sp_src: Pid::Osc1SpSrc,
        sp_freeze: Pid::Osc1SpFreeze,
        sp_pos: Pid::Osc1SpPos,
        sp_speed: Pid::Osc1SpSpeed,
        sp_blur: Pid::Osc1SpBlur,
        sp_shift: Pid::Osc1SpShift,
        sp_tilt: Pid::Osc1SpTilt,
        sp_lo_cut: Pid::Osc1SpLoCut,
        sp_hi_cut: Pid::Osc1SpHiCut,
        sp_phase: Pid::Osc1SpPhase,
        wt_warp: Pid::Osc1WtWarp,
        wt_warp_amt: Pid::Osc1WtWarpAmt,
        sp_mod_src: Pid::Osc1SpModSrc,
        sp_mod_mode: Pid::Osc1SpModMode,
        sp_mod_amt: Pid::Osc1SpModAmt,
        sp_motion: Pid::Osc1SpMotion,
        sp_motion_rate: Pid::Osc1SpMotionRate,
        warp1_mode: Pid::Osc1Warp1Mode,
        warp1_amt: Pid::Osc1Warp1Amt,
        warp2_mode: Pid::Osc1Warp2Mode,
        warp2_amt: Pid::Osc1Warp2Amt,
        warp1_ext: Pid::Osc1Warp1Ext,
        warp2_ext: Pid::Osc1Warp2Ext,
        phase_mem: Pid::Osc1PhaseMem,
        scan: Pid::Osc1Scan,
        loop_ext: Pid::Osc1LoopExt,
        loop_link: Pid::Osc1LoopLink,
        end: Pid::Osc1End,
        gr_manual: Pid::Osc1GrManual,
        gr_slices: Pid::Osc1GrSlices,
        loop_rel: Pid::Osc1LoopRel,
        loop_exit: Pid::Osc1LoopExit,
        uni_stack: Pid::Osc1UniStack,
        uni_curve: Pid::Osc1UniCurve,
        uni_mode: Pid::Osc1UniMode,
        uni_drift: Pid::Osc1UniDrift,
        uni_blend: Pid::Osc1UniBlend,
        uni_phase: Pid::Osc1UniPhase,
        gr_ext: [
            Pid::Osc1GrShape,
            Pid::Osc1GrWinAmt,
            Pid::Osc1GrWinAmtRand,
            Pid::Osc1GrWinSkew,
            Pid::Osc1GrWinSkewRand,
            Pid::Osc1GrLenRand,
            Pid::Osc1GrLevelRand,
            Pid::Osc1GrRevAll,
            Pid::Osc1GrDensMode,
            Pid::Osc1GrDensDiv,
            Pid::Osc1GrGrains,
            Pid::Osc1GrJump,
            Pid::Osc1GrMax,
            Pid::Osc1GrLenMode,
            Pid::Osc1GrLenDiv,
            Pid::Osc1GrLenPct,
            Pid::Osc1GrScanRange,
            Pid::Osc1GrScanRev,
            Pid::Osc1GrScanKt,
            Pid::Osc1GrScanMode,
            Pid::Osc1GrScanDiv,
            Pid::Osc1GrLoop,
            Pid::Osc1GrLoopGrains,
            Pid::Osc1GrUniStart,
            Pid::Osc1GrUniSpan,
            Pid::Osc1GrUniSpawn,
        ],
        sp_ext: [
            Pid::Osc1SpScanRange,
            Pid::Osc1SpScanRev,
            Pid::Osc1SpScanKt,
            Pid::Osc1SpScanMode,
            Pid::Osc1SpScanDiv,
            Pid::Osc1SpLoop,
            Pid::Osc1SpTransients,
            Pid::Osc1SpFltMode,
            Pid::Osc1SpFltCut,
            Pid::Osc1SpFltSharp,
            Pid::Osc1SpFltMix,
            Pid::Osc1SpUniOn,
            Pid::Osc1SpUniSpan,
            Pid::Osc1SpUniW1,
            Pid::Osc1SpUniW2,
            Pid::Osc1SpWarp1Mode,
            Pid::Osc1SpWarp1Amt,
            Pid::Osc1SpWarp2Mode,
            Pid::Osc1SpWarp2Amt,
        ],
        st_src: Pid::Osc1StSrc,
        st_win: Pid::Osc1StWin,
        st_freeze: Pid::Osc1StFreeze,
        st_stretch: Pid::Osc1StStretch,
        st_pos: Pid::Osc1StPos,
        st_harm: Pid::Osc1StHarm,
        st_oct_sub: Pid::Osc1StOctSub,
        st_oct_hi: Pid::Osc1StOctHi,
        st_spread: Pid::Osc1StSpread,
        st_tonal: Pid::Osc1StTonal,
        st_lo_cut: Pid::Osc1StLoCut,
        st_hi_cut: Pid::Osc1StHiCut,
        st_comp: Pid::Osc1StComp,
        flt: Pid::Osc1Flt,
        flt_blend: Pid::Osc1FltBlend,
        keytrack: Pid::Osc1Keytrack,
        phase: Pid::Osc1Phase,
        key_lo: Pid::Osc1KeyLo,
        key_hi: Pid::Osc1KeyHi,
    },
    OscPids {
        on: Pid::Osc2On,
        level: Pid::Osc2Level,
        pan: Pid::Osc2Pan,
        oct: Pid::Osc2Oct,
        semi: Pid::Osc2Semi,
        fine: Pid::Osc2Fine,
        pos: Pid::Osc2Pos,
        unison: Pid::Osc2Unison,
        detune: Pid::Osc2Detune,
        width: Pid::Osc2Width,
        kind: Pid::Osc2Type,
        root: Pid::Osc2Root,
        start: Pid::Osc2Start,
        looping: Pid::Osc2Loop,
        loop_start: Pid::Osc2LoopStart,
        loop_end: Pid::Osc2LoopEnd,
        xfade: Pid::Osc2Xfade,
        gr_src: Pid::Osc2GrSrc,
        gr_win: Pid::Osc2GrWin,
        gr_pos: Pid::Osc2GrPos,
        gr_spray: Pid::Osc2GrSpray,
        gr_size: Pid::Osc2GrSize,
        gr_density: Pid::Osc2GrDensity,
        gr_scan: Pid::Osc2GrScan,
        gr_pitch_spread: Pid::Osc2GrPitchSpread,
        gr_pan_spread: Pid::Osc2GrPanSpread,
        gr_reverse: Pid::Osc2GrReverse,
        sp_src: Pid::Osc2SpSrc,
        sp_freeze: Pid::Osc2SpFreeze,
        sp_pos: Pid::Osc2SpPos,
        sp_speed: Pid::Osc2SpSpeed,
        sp_blur: Pid::Osc2SpBlur,
        sp_shift: Pid::Osc2SpShift,
        sp_tilt: Pid::Osc2SpTilt,
        sp_lo_cut: Pid::Osc2SpLoCut,
        sp_hi_cut: Pid::Osc2SpHiCut,
        sp_phase: Pid::Osc2SpPhase,
        wt_warp: Pid::Osc2WtWarp,
        wt_warp_amt: Pid::Osc2WtWarpAmt,
        sp_mod_src: Pid::Osc2SpModSrc,
        sp_mod_mode: Pid::Osc2SpModMode,
        sp_mod_amt: Pid::Osc2SpModAmt,
        sp_motion: Pid::Osc2SpMotion,
        sp_motion_rate: Pid::Osc2SpMotionRate,
        warp1_mode: Pid::Osc2Warp1Mode,
        warp1_amt: Pid::Osc2Warp1Amt,
        warp2_mode: Pid::Osc2Warp2Mode,
        warp2_amt: Pid::Osc2Warp2Amt,
        warp1_ext: Pid::Osc2Warp1Ext,
        warp2_ext: Pid::Osc2Warp2Ext,
        phase_mem: Pid::Osc2PhaseMem,
        scan: Pid::Osc2Scan,
        loop_ext: Pid::Osc2LoopExt,
        loop_link: Pid::Osc2LoopLink,
        end: Pid::Osc2End,
        gr_manual: Pid::Osc2GrManual,
        gr_slices: Pid::Osc2GrSlices,
        loop_rel: Pid::Osc2LoopRel,
        loop_exit: Pid::Osc2LoopExit,
        uni_stack: Pid::Osc2UniStack,
        uni_curve: Pid::Osc2UniCurve,
        uni_mode: Pid::Osc2UniMode,
        uni_drift: Pid::Osc2UniDrift,
        uni_blend: Pid::Osc2UniBlend,
        uni_phase: Pid::Osc2UniPhase,
        gr_ext: [
            Pid::Osc2GrShape,
            Pid::Osc2GrWinAmt,
            Pid::Osc2GrWinAmtRand,
            Pid::Osc2GrWinSkew,
            Pid::Osc2GrWinSkewRand,
            Pid::Osc2GrLenRand,
            Pid::Osc2GrLevelRand,
            Pid::Osc2GrRevAll,
            Pid::Osc2GrDensMode,
            Pid::Osc2GrDensDiv,
            Pid::Osc2GrGrains,
            Pid::Osc2GrJump,
            Pid::Osc2GrMax,
            Pid::Osc2GrLenMode,
            Pid::Osc2GrLenDiv,
            Pid::Osc2GrLenPct,
            Pid::Osc2GrScanRange,
            Pid::Osc2GrScanRev,
            Pid::Osc2GrScanKt,
            Pid::Osc2GrScanMode,
            Pid::Osc2GrScanDiv,
            Pid::Osc2GrLoop,
            Pid::Osc2GrLoopGrains,
            Pid::Osc2GrUniStart,
            Pid::Osc2GrUniSpan,
            Pid::Osc2GrUniSpawn,
        ],
        sp_ext: [
            Pid::Osc2SpScanRange,
            Pid::Osc2SpScanRev,
            Pid::Osc2SpScanKt,
            Pid::Osc2SpScanMode,
            Pid::Osc2SpScanDiv,
            Pid::Osc2SpLoop,
            Pid::Osc2SpTransients,
            Pid::Osc2SpFltMode,
            Pid::Osc2SpFltCut,
            Pid::Osc2SpFltSharp,
            Pid::Osc2SpFltMix,
            Pid::Osc2SpUniOn,
            Pid::Osc2SpUniSpan,
            Pid::Osc2SpUniW1,
            Pid::Osc2SpUniW2,
            Pid::Osc2SpWarp1Mode,
            Pid::Osc2SpWarp1Amt,
            Pid::Osc2SpWarp2Mode,
            Pid::Osc2SpWarp2Amt,
        ],
        st_src: Pid::Osc2StSrc,
        st_win: Pid::Osc2StWin,
        st_freeze: Pid::Osc2StFreeze,
        st_stretch: Pid::Osc2StStretch,
        st_pos: Pid::Osc2StPos,
        st_harm: Pid::Osc2StHarm,
        st_oct_sub: Pid::Osc2StOctSub,
        st_oct_hi: Pid::Osc2StOctHi,
        st_spread: Pid::Osc2StSpread,
        st_tonal: Pid::Osc2StTonal,
        st_lo_cut: Pid::Osc2StLoCut,
        st_hi_cut: Pid::Osc2StHiCut,
        st_comp: Pid::Osc2StComp,
        flt: Pid::Osc2Flt,
        flt_blend: Pid::Osc2FltBlend,
        keytrack: Pid::Osc2Keytrack,
        phase: Pid::Osc2Phase,
        key_lo: Pid::Osc2KeyLo,
        key_hi: Pid::Osc2KeyHi,
    },
    OscPids {
        on: Pid::Osc3On,
        level: Pid::Osc3Level,
        pan: Pid::Osc3Pan,
        oct: Pid::Osc3Oct,
        semi: Pid::Osc3Semi,
        fine: Pid::Osc3Fine,
        pos: Pid::Osc3Pos,
        unison: Pid::Osc3Unison,
        detune: Pid::Osc3Detune,
        width: Pid::Osc3Width,
        kind: Pid::Osc3Type,
        root: Pid::Osc3Root,
        start: Pid::Osc3Start,
        looping: Pid::Osc3Loop,
        loop_start: Pid::Osc3LoopStart,
        loop_end: Pid::Osc3LoopEnd,
        xfade: Pid::Osc3Xfade,
        gr_src: Pid::Osc3GrSrc,
        gr_win: Pid::Osc3GrWin,
        gr_pos: Pid::Osc3GrPos,
        gr_spray: Pid::Osc3GrSpray,
        gr_size: Pid::Osc3GrSize,
        gr_density: Pid::Osc3GrDensity,
        gr_scan: Pid::Osc3GrScan,
        gr_pitch_spread: Pid::Osc3GrPitchSpread,
        gr_pan_spread: Pid::Osc3GrPanSpread,
        gr_reverse: Pid::Osc3GrReverse,
        sp_src: Pid::Osc3SpSrc,
        sp_freeze: Pid::Osc3SpFreeze,
        sp_pos: Pid::Osc3SpPos,
        sp_speed: Pid::Osc3SpSpeed,
        sp_blur: Pid::Osc3SpBlur,
        sp_shift: Pid::Osc3SpShift,
        sp_tilt: Pid::Osc3SpTilt,
        sp_lo_cut: Pid::Osc3SpLoCut,
        sp_hi_cut: Pid::Osc3SpHiCut,
        sp_phase: Pid::Osc3SpPhase,
        wt_warp: Pid::Osc3WtWarp,
        wt_warp_amt: Pid::Osc3WtWarpAmt,
        sp_mod_src: Pid::Osc3SpModSrc,
        sp_mod_mode: Pid::Osc3SpModMode,
        sp_mod_amt: Pid::Osc3SpModAmt,
        sp_motion: Pid::Osc3SpMotion,
        sp_motion_rate: Pid::Osc3SpMotionRate,
        warp1_mode: Pid::Osc3Warp1Mode,
        warp1_amt: Pid::Osc3Warp1Amt,
        warp2_mode: Pid::Osc3Warp2Mode,
        warp2_amt: Pid::Osc3Warp2Amt,
        warp1_ext: Pid::Osc3Warp1Ext,
        warp2_ext: Pid::Osc3Warp2Ext,
        phase_mem: Pid::Osc3PhaseMem,
        scan: Pid::Osc3Scan,
        loop_ext: Pid::Osc3LoopExt,
        loop_link: Pid::Osc3LoopLink,
        end: Pid::Osc3End,
        gr_manual: Pid::Osc3GrManual,
        gr_slices: Pid::Osc3GrSlices,
        loop_rel: Pid::Osc3LoopRel,
        loop_exit: Pid::Osc3LoopExit,
        uni_stack: Pid::Osc3UniStack,
        uni_curve: Pid::Osc3UniCurve,
        uni_mode: Pid::Osc3UniMode,
        uni_drift: Pid::Osc3UniDrift,
        uni_blend: Pid::Osc3UniBlend,
        uni_phase: Pid::Osc3UniPhase,
        gr_ext: [
            Pid::Osc3GrShape,
            Pid::Osc3GrWinAmt,
            Pid::Osc3GrWinAmtRand,
            Pid::Osc3GrWinSkew,
            Pid::Osc3GrWinSkewRand,
            Pid::Osc3GrLenRand,
            Pid::Osc3GrLevelRand,
            Pid::Osc3GrRevAll,
            Pid::Osc3GrDensMode,
            Pid::Osc3GrDensDiv,
            Pid::Osc3GrGrains,
            Pid::Osc3GrJump,
            Pid::Osc3GrMax,
            Pid::Osc3GrLenMode,
            Pid::Osc3GrLenDiv,
            Pid::Osc3GrLenPct,
            Pid::Osc3GrScanRange,
            Pid::Osc3GrScanRev,
            Pid::Osc3GrScanKt,
            Pid::Osc3GrScanMode,
            Pid::Osc3GrScanDiv,
            Pid::Osc3GrLoop,
            Pid::Osc3GrLoopGrains,
            Pid::Osc3GrUniStart,
            Pid::Osc3GrUniSpan,
            Pid::Osc3GrUniSpawn,
        ],
        sp_ext: [
            Pid::Osc3SpScanRange,
            Pid::Osc3SpScanRev,
            Pid::Osc3SpScanKt,
            Pid::Osc3SpScanMode,
            Pid::Osc3SpScanDiv,
            Pid::Osc3SpLoop,
            Pid::Osc3SpTransients,
            Pid::Osc3SpFltMode,
            Pid::Osc3SpFltCut,
            Pid::Osc3SpFltSharp,
            Pid::Osc3SpFltMix,
            Pid::Osc3SpUniOn,
            Pid::Osc3SpUniSpan,
            Pid::Osc3SpUniW1,
            Pid::Osc3SpUniW2,
            Pid::Osc3SpWarp1Mode,
            Pid::Osc3SpWarp1Amt,
            Pid::Osc3SpWarp2Mode,
            Pid::Osc3SpWarp2Amt,
        ],
        st_src: Pid::Osc3StSrc,
        st_win: Pid::Osc3StWin,
        st_freeze: Pid::Osc3StFreeze,
        st_stretch: Pid::Osc3StStretch,
        st_pos: Pid::Osc3StPos,
        st_harm: Pid::Osc3StHarm,
        st_oct_sub: Pid::Osc3StOctSub,
        st_oct_hi: Pid::Osc3StOctHi,
        st_spread: Pid::Osc3StSpread,
        st_tonal: Pid::Osc3StTonal,
        st_lo_cut: Pid::Osc3StLoCut,
        st_hi_cut: Pid::Osc3StHiCut,
        st_comp: Pid::Osc3StComp,
        flt: Pid::Osc3Flt,
        flt_blend: Pid::Osc3FltBlend,
        keytrack: Pid::Osc3Keytrack,
        phase: Pid::Osc3Phase,
        key_lo: Pid::Osc3KeyLo,
        key_hi: Pid::Osc3KeyHi,
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn ids_unique_and_well_formed() {
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for p in PARAMS {
            assert!(ids.insert(p.id), "duplicate id {}", p.id);
            assert!(names.insert(p.name), "duplicate name {}", p.name);
            assert!(p.id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'), "{}", p.id);
            assert!(p.short.chars().count() <= 8, "short name too long: {}", p.short);
            let d = p.default_value();
            assert_eq!(p.sanitize(d), d, "default out of range: {}", p.id);
        }
        assert_eq!(Pid::ALL.len(), NUM_PARAMS);
        for (i, pid) in Pid::ALL.iter().enumerate() {
            assert_eq!(*pid as usize, i);
            assert_eq!(Pid::from_id(pid.spec().id), Some(*pid));
        }
    }

    /// Released IDs must never change. Extend this list; never edit or remove entries.
    #[test]
    fn stable_ids() {
        let expected = [
            "gain",
            "quality",
            "amp_attack",
            "amp_decay",
            "amp_sustain",
            "amp_release",
            "bend_range",
            "amp_vel",
            "mpe",
            "mpe_zone",
            "mpe_bend_range",
            "slide_amt",
            "pressure_amt",
            "pressure_curve",
            "lift_amt",
            "osc1_on",
            "osc1_level",
            "osc1_pan",
            "osc1_oct",
            "osc1_semi",
            "osc1_fine",
            "osc1_pos",
            "osc1_unison",
            "osc1_detune",
            "osc1_width",
            "osc2_on",
            "osc2_level",
            "osc2_pan",
            "osc2_oct",
            "osc2_semi",
            "osc2_fine",
            "osc2_pos",
            "osc2_unison",
            "osc2_detune",
            "osc2_width",
            "osc3_on",
            "osc3_level",
            "osc3_pan",
            "osc3_oct",
            "osc3_semi",
            "osc3_fine",
            "osc3_pos",
            "osc3_unison",
            "osc3_detune",
            "osc3_width",
            "sub_on",
            "sub_shape",
            "sub_oct",
            "sub_level",
            "sub_pan",
            "noise_on",
            "noise_color",
            "noise_tone",
            "noise_stereo",
            "noise_level",
            "noise_pan",
            "fm_osc3_osc2",
            "fm_osc3_osc1",
            "fm_osc2_osc1",
            "fm_sub_osc1",
            "fm_sub_osc2",
            "fm_sub_osc3",
            "fm_noise_osc1",
            "fm_noise_osc2",
            "fm_noise_osc3",
            "osc1_fm_mode",
            "osc2_fm_mode",
            "osc3_fm_mode",
            "fm_osc1_osc2",
            "fm_osc1_osc3",
            "fm_osc2_osc3",
            "fm_osc1_osc1",
            "fm_osc2_osc2",
            "fm_osc3_osc3",
            "osc2_sync",
            "osc3_sync",
        ];
        for id in expected {
            assert!(Pid::from_id(id).is_some(), "missing released id {id}");
        }
    }

    #[test]
    fn bus_racks_mirror_the_main_rack() {
        for (b, base) in BUS_FX_BASE.iter().enumerate() {
            for i in FX_RACK_PARAMS {
                let (m, c) = (&PARAMS[i], &PARAMS[base + i - FX_RACK_PARAMS.start()]);
                assert_eq!(c.id, format!("bus{}_{}", b + 1, &m.id[3..]));
                // Bus FX mixes default to 100 % wet (a send/return), everything else matches.
                let want = if m.id.ends_with("_mix") { 1.0 } else { m.default_value() };
                assert_eq!((c.default_value(), c.from_normalized(0.37)), (want, m.from_normalized(0.37)), "{}", c.id);
            }
        }
    }

    #[test]
    fn fx2_map_covers_every_second_instance_once() {
        let mut seen: Vec<u16> = fx2_map().into_iter().filter(|&k| k != FX2_NONE).collect();
        seen.sort_unstable();
        assert_eq!(seen, (0..FX2_RACK_PARAMS.count() as u16).collect::<Vec<_>>());
    }

    #[test]
    fn second_instances_mirror_their_first_instance() {
        // Main rack: the instance-2 block is the FX2_TAGS subsequence of the rack block.
        let firsts: Vec<usize> = FX_RACK_PARAMS
            .filter(|&i| FX2_TAGS.iter().any(|t| PARAMS[i].id[3..].starts_with(&format!("{t}_"))))
            .collect();
        assert_eq!(firsts.len(), FX2_RACK_PARAMS.count());
        for (k, &i) in firsts.iter().enumerate() {
            let tag = PARAMS[i].id[3..].split('_').next().unwrap();
            for (rack, first, second) in [
                ("fx", i, FX2_RACK_PARAMS.start() + k),
                ("bus1", BUS_FX_BASE[0] + i - FX_RACK_PARAMS.start(), BUS_FX2_BASE[0] + k),
                ("bus2", BUS_FX_BASE[1] + i - FX_RACK_PARAMS.start(), BUS_FX2_BASE[1] + k),
            ] {
                let (m, c) = (&PARAMS[first], &PARAMS[second]);
                let rest = &m.id[rack.len() + tag.len() + 2..];
                assert_eq!(c.id, format!("{rack}_{tag}2_{rest}"));
                assert_eq!((c.kind, c.unit, c.smoothing_ms), (m.kind, m.unit, m.smoothing_ms), "{}", c.id);
            }
        }
    }

    #[test]
    fn normalized_roundtrip() {
        for p in PARAMS {
            for i in 0..=20 {
                let n = i as f32 / 20.0;
                let v = p.from_normalized(n);
                let back = p.from_normalized(p.to_normalized(v));
                assert!((back - v).abs() <= 1e-4 * (1.0 + v.abs()), "{} {v} {back}", p.id);
            }
        }
    }

    #[test]
    fn no_negative_zero_text() {
        assert_eq!(Pid::Gain.spec().format(0.999_999_94), "0.0 dB");
        assert_eq!(Pid::Osc1Fine.spec().format(-0.01), "+0.0 ct");
        assert_eq!(Pid::NoiseTone.spec().format(-0.001), "+0.00");
        assert_eq!(Pid::Gain.spec().format(0.5), "-6.0 dB");
    }

    /// value → text → value → text must be stable (hosts and clap-validator check this).
    #[test]
    fn text_roundtrip_is_stable() {
        for p in PARAMS {
            for i in 0..=200 {
                let v = p.from_normalized(i as f32 / 200.0);
                let t1 = p.format(v);
                let t2 = p.format(p.parse(&t1).unwrap());
                assert_eq!(t1, t2, "{}", p.id);
            }
        }
    }

    #[test]
    fn format_parse_roundtrip() {
        for p in PARAMS {
            for i in 0..=10 {
                let v = p.from_normalized(i as f32 / 10.0);
                let s = p.format(v);
                let back = p.parse(&s).unwrap_or_else(|| panic!("{}: cannot parse {s:?}", p.id));
                let tol = match p.unit {
                    Unit::Gain => 0.01 * v.max(1e-3) + 1e-5,
                    Unit::Seconds => 0.01 * v + 1e-4,
                    _ => 0.01 * (p.range().1 - p.range().0),
                };
                assert!((back - v).abs() <= tol, "{}: {v} -> {s} -> {back}", p.id);
            }
        }
    }
}
