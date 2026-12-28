//! Quality Ultra (`quality_ultra`): whole-voice 2×/4× oversampling. Off must not change the
//! default path; 4× must remove aliasing the 2× High path still leaves in warps and sync.

use assert_no_alloc::{assert_no_alloc, AllocDisabler};
use schachtel_core::{Pid, Synth};

#[cfg(debug_assertions)]
#[global_allocator]
static A: AllocDisabler = AllocDisabler;

const SR: f32 = 48_000.0;
const BLOCK: usize = 128;
const BLOCKS: usize = 160;
const FRAME: usize = 4096;

fn render(note: u8, setup: impl FnOnce(&mut Synth)) -> Vec<f32> {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Osc1Pos, 0.5);
    setup(&mut s);
    s.queue_midi(0, [0x90, note, 110]);
    let mut out = vec![0.0f32; BLOCKS * BLOCK];
    let mut r = vec![0.0f32; BLOCK];
    for b in 0..BLOCKS {
        s.process(&mut out[b * BLOCK..(b + 1) * BLOCK], &mut r);
    }
    out.split_off(out.len() - FRAME)
}

/// Aliasing level in dB re the harmonic power: Blackman-Harris-windowed DFT, every bin more than 5 bins from
/// a harmonic of `f0` (below Nyquist) counts as alias / inharmonic energy.
fn alias_db(x: &[f32], f0: f32) -> f32 {
    let n = x.len();
    let w: Vec<f64> = (0..n)
        .map(|i| {
            let t = std::f64::consts::TAU * i as f64 / n as f64;
            0.35875 - 0.48829 * t.cos() + 0.14128 * (2.0 * t).cos() - 0.01168 * (3.0 * t).cos()
        })
        .collect();
    let bin_hz = SR as f64 / n as f64;
    let harm_bins: Vec<f64> =
        (1..).map(|k| k as f64 * f0 as f64 / bin_hz).take_while(|b| *b < n as f64 / 2.0 - 4.0).collect();
    let (mut harm, mut alias) = (0.0f64, 0.0f64);
    // Skip the DC and Nyquist skirts (window leakage of a DC offset / the last harmonic).
    for k in 8..n / 2 - 8 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let a = std::f64::consts::TAU * k as f64 * i as f64 / n as f64;
            let v = *v as f64 * w[i];
            re += v * a.cos();
            im -= v * a.sin();
        }
        let p = re * re + im * im;
        let near = harm_bins.iter().any(|b| (b - k as f64).abs() <= 5.0);
        if near {
            harm += p;
        } else {
            alias += p;
        }
    }
    (10.0 * (alias / harm.max(1e-30)).max(1e-30).log10()) as f32
}

fn f0(note: u8) -> f32 {
    440.0 * 2f32.powf((note as f32 - 69.0) / 12.0)
}

/// FNV-1a hash of 200 blocks of three notes.
fn hash(setup: &dyn Fn(&mut Synth)) -> u64 {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    setup(&mut s);
    for n in [48u8, 60, 84] {
        s.queue_midi(0, [0x90, n, 100]);
    }
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    let mut h = 1469598103934665603u64;
    for _ in 0..200 {
        s.process(&mut l, &mut r);
        for v in l.iter().chain(&r) {
            h = (h ^ v.to_bits() as u64).wrapping_mul(1099511628211);
        }
    }
    h
}

/// Hashes recorded before Quality Ultra existed (re-recorded on the tree with the wavetable mipmap and unison
/// changes, #72/#77, without Ultra): with Ultra Off the sound is bit-identical.
#[test]
fn off_is_bit_identical_to_before_ultra() {
    let expect = [
        (0.0f32, 0xc10cd00c6e97e4f3u64, 0x11b67bfbd2a39ae0u64),
        (1.0, 0xae599e44f1baf7d3, 0x86ee2abe14849956),
        (2.0, 0x7a5482b937d967a7, 0x51f28fdd9e07626d),
    ];
    for (q, fm, uni) in expect {
        let a = hash(&|s| {
            s.set_param(Pid::Quality, q);
            s.set_param(Pid::Osc2On, 1.0);
            s.set_param(Pid::Fm2To1, 0.3);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Drive, 12.0);
            s.set_param(Pid::Osc1Warp1Mode, 1.0);
            s.set_param(Pid::Osc1Warp1Amt, 0.7);
        });
        let b = hash(&|s| {
            s.set_param(Pid::Quality, q);
            s.set_param(Pid::Osc1Unison, 4.0);
            s.set_param(Pid::Flt1On, 1.0);
        });
        assert_eq!((a, b), (fm, uni), "Quality {q}: default path changed");
    }
}

/// Dominant frequency (Hz) between 100 Hz and 5 kHz, 2 Hz steps (Hann window).
fn peak_hz(x: &[f32]) -> f32 {
    let n = x.len();
    let (mut best, mut at) = (0.0f64, 0.0f32);
    let mut hz = 100.0f32;
    while hz < 5000.0 {
        let (mut re, mut im) = (0.0f64, 0.0f64);
        for (i, v) in x.iter().enumerate() {
            let w = 0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / n as f64).cos();
            let a = std::f64::consts::TAU * hz as f64 * i as f64 / SR as f64;
            re += *v as f64 * w * a.cos();
            im += *v as f64 * w * a.sin();
        }
        let p = re * re + im * im;
        if p > best {
            best = p;
            at = hz;
        }
        hz += 2.0;
    }
    at
}

/// Every engine keeps its pitch and level at 2x and 4x (spectral / granular / stretch run on their
/// own sample-rate scaling).
#[test]
fn engines_keep_pitch_and_level_under_ultra() {
    for (name, ty) in [("granular", 2.0f32), ("spectral", 3.0), ("stretch", 4.0)] {
        let go = |u: f32| {
            render(60, |s| {
                s.set_offline(true);
                s.set_param(Pid::Osc1Type, ty);
                s.set_param(Pid::QualityUltra, u);
            })
        };
        let (off, u2, u4) = (go(0.0), go(1.0), go(2.0));
        let rms = |x: &[f32]| (x.iter().map(|v| v * v).sum::<f32>() / x.len() as f32).sqrt();
        println!(
            "{name}: rms {:.3} {:.3} {:.3}; peak {} {} {} Hz",
            rms(&off),
            rms(&u2),
            rms(&u4),
            peak_hz(&off),
            peak_hz(&u2),
            peak_hz(&u4)
        );
        for (tag, x) in [("2x", &u2), ("4x", &u4)] {
            assert!(x.iter().all(|v| v.is_finite()), "{name} {tag}");
            let ratio = rms(x) / rms(&off).max(1e-9);
            assert!((0.5..2.0).contains(&ratio), "{name} {tag}: level ratio {ratio}");
        }
        if name == "spectral" {
            let p0 = peak_hz(&off);
            for (tag, x) in [("2x", &u2), ("4x", &u4)] {
                let p = peak_hz(x);
                assert!((p / p0 - 1.0).abs() < 0.05, "{name} {tag}: peak {p} Hz vs {p0} Hz");
            }
        }
    }
}

/// Switching Ultra on a held note changes nothing until the next note (no re-prime, no click).
#[test]
fn held_note_ignores_ultra_changes() {
    let go = |switch: bool| {
        let mut s = Synth::new();
        s.prepare(SR, BLOCK);
        s.set_param(Pid::Flt1On, 1.0);
        s.set_param(Pid::Flt1Drive, 12.0);
        s.queue_midi(0, [0x90, 60, 100]);
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        let mut out = Vec::new();
        for b in 0..120 {
            if switch && b == 40 {
                s.set_param(Pid::QualityUltra, 2.0);
            }
            if switch && b == 80 {
                s.set_param(Pid::QualityUltra, 0.0);
            }
            s.process(&mut l, &mut r);
            out.extend_from_slice(&l);
        }
        out
    };
    let (a, b) = (go(false), go(true));
    assert_eq!(a.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), b.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
}

#[test]
fn ultra_reduces_warp_and_sync_aliasing() {
    let note = 84u8;
    let run = |mode: u32, q: f32, u: f32, extra: &dyn Fn(&mut Synth)| {
        let x = render(note, |s| {
            s.set_param(Pid::Quality, q);
            s.set_param(Pid::QualityUltra, u);
            s.set_param(Pid::Osc1Warp1Mode, mode as f32);
            s.set_param(Pid::Osc1Warp1Amt, 0.8);
            extra(s);
        });
        assert!(x.iter().all(|v| v.is_finite()));
        alias_db(&x, f0(note))
    };
    let mut report = Vec::new();
    let mut gain4 = Vec::new();
    for mode in 1..=9u32 {
        let (high, u2, u4) = (run(mode, 2.0, 0.0, &|_| {}), run(mode, 2.0, 1.0, &|_| {}), run(mode, 2.0, 2.0, &|_| {}));
        report.push(format!("warp mode {mode}: High {high:.1} dB, Ultra 2x {u2:.1} dB, Ultra 4x {u4:.1} dB"));
        // Ultra 2x is the High path (already whole-voice 2x for oscs): never worse.
        assert!(u2 <= high + 0.5, "mode {mode}: {report:?}");
        if high > -60.0 {
            assert!(u4 <= high - 3.0, "mode {mode}: 4x not clearly better: {report:?}");
        }
        gain4.push(high - u4);
    }
    println!("{}", report.join("\n"));
    let best = gain4.iter().cloned().fold(f32::MIN, f32::max);
    let mean = gain4.iter().sum::<f32>() / gain4.len() as f32;
    println!("Ultra 4x vs High: mean {mean:.1} dB, best {best:.1} dB");
    assert!(best >= 6.0, "4x must clearly reduce aliasing for at least one warp: {gain4:?}");
    assert!(mean >= 1.0, "4x must reduce aliasing on average: {gain4:?}");
}

#[test]
fn ultra_reduces_driven_filter_and_sync_aliasing() {
    let note = 84u8;
    let filter = |u: f32| {
        let x = render(note, |s| {
            s.set_param(Pid::Quality, 2.0);
            s.set_param(Pid::QualityUltra, u);
            s.set_param(Pid::Flt1On, 1.0);
            s.set_param(Pid::Flt1Type, 1.0);
            s.set_param(Pid::Flt1Cutoff, 8000.0);
            s.set_param(Pid::Flt1Res, 0.8);
            s.set_param(Pid::Flt1Drive, 30.0);
        });
        assert!(x.iter().all(|v| v.is_finite()));
        alias_db(&x, f0(note))
    };
    let (high, u2, u4) = (filter(0.0), filter(1.0), filter(2.0));
    println!("driven filter: High {high:.1} dB, Ultra 2x {u2:.1} dB, Ultra 4x {u4:.1} dB");
    assert!(u2 <= high + 0.5, "Ultra 2x must not be worse than High");
    assert!(u4 <= high - 5.0, "4x filter must alias clearly less than High");
    let sync = |u: f32| {
        let x = render(note, |s| {
            s.set_param(Pid::Quality, 2.0);
            s.set_param(Pid::QualityUltra, u);
            s.set_param(Pid::Osc2On, 1.0);
            s.set_param(Pid::Osc2Semi, 7.0);
            s.set_param(Pid::Osc2Sync, 1.0);
        });
        alias_db(&x, f0(note))
    };
    let (sh, s4) = (sync(0.0), sync(2.0));
    println!("hard sync: High {sh:.1} dB, Ultra 4x {s4:.1} dB");
    assert!(s4 <= sh - 10.0, "4x sync must alias clearly less than High");
}

#[test]
fn ultra_does_not_allocate_and_survives_switching() {
    let mut s = Synth::new();
    s.prepare(SR, BLOCK);
    s.set_param(Pid::Osc2On, 1.0);
    s.set_param(Pid::Fm2To1, 0.3);
    s.set_param(Pid::Flt1On, 1.0);
    s.set_param(Pid::Osc1Warp1Mode, 1.0);
    s.set_param(Pid::Osc1Warp1Amt, 0.5);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for (i, u) in [0.0, 2.0, 1.0, 2.0, 0.0, 1.0].into_iter().enumerate() {
        s.set_param(Pid::QualityUltra, u);
        s.queue_midi(0, [0x90, 60 + i as u8, 100]);
        for _ in 0..40 {
            assert_no_alloc(|| s.process(&mut l, &mut r));
            assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 8.0));
        }
    }
}

/// Extreme patch, 20 notes (voice stealing), 4x at odd rates and block sizes: finite, bounded.
#[test]
fn ultra_4x_extremes_stay_finite() {
    for (sr, block) in [(192_000.0f32, 1usize), (44_100.0, 7), (48_000.0, 128)] {
        let mut s = Synth::new();
        s.prepare(sr, block);
        for (p, v) in [
            (Pid::QualityUltra, 2.0),
            (Pid::Osc2On, 1.0),
            (Pid::Osc3On, 1.0),
            (Pid::Osc1Unison, 16.0),
            (Pid::Fm2To1, 1.0),
            (Pid::Fm3To1, 1.0),
            (Pid::Fb1, 0.9),
            (Pid::Osc2Sync, 1.0),
            (Pid::Osc1Warp1Mode, 1.0),
            (Pid::Osc1Warp1Amt, 1.0),
            (Pid::Flt1On, 1.0),
            (Pid::Flt1Res, 1.0),
            (Pid::Flt1Drive, 30.0),
        ] {
            s.set_param(p, v);
        }
        let (mut l, mut r) = (vec![0.0f32; block], vec![0.0f32; block]);
        for n in 0..20u8 {
            s.queue_midi(0, [0x90, 36 + n * 3, 127]);
            for _ in 0..(sr as usize / block / 40) {
                s.process(&mut l, &mut r);
                assert!(l.iter().chain(&r).all(|v| v.is_finite() && v.abs() < 50.0), "sr {sr} block {block}");
            }
            if n % 5 == 4 {
                s.queue_midi(0, [0x80, 36 + (n - 4) * 3, 0]);
            }
        }
    }
}
