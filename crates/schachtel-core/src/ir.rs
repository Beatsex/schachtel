//! User impulse responses for the Convolve FX: decoded and prepared off the audio thread.

use std::sync::Arc;

use schachtel_dsp::fx::{PreparedIr, MAX_IR_SECONDS};
use schachtel_dsp::interp::hermite;

use crate::patch::IrSource;

/// Smallest and largest SIZE in percent of the file's length.
pub const IR_SIZE_MIN: u16 = 25;
/// Largest SIZE in percent.
pub const IR_SIZE_MAX: u16 = 400;

/// Resample `src` to `new_len` samples (cubic Hermite; a box average over the step first when
/// shrinking, so the result does not alias). Call off the audio thread.
pub fn resample_to_len(src: &[f32], new_len: usize) -> Vec<f32> {
    if src.is_empty() || new_len == 0 {
        return vec![0.0; new_len.max(1)];
    }
    if new_len == src.len() {
        return src.to_vec();
    }
    let step = src.len() as f64 / new_len as f64;
    // Prefilter: running box of width ~step when reading faster than 1 sample per output.
    let filtered: Vec<f32>;
    let s: &[f32] = if step > 1.0 {
        let w = step.round().max(1.0) as usize;
        let mut acc = vec![0.0f64; src.len() + 1];
        for (i, &x) in src.iter().enumerate() {
            acc[i + 1] = acc[i] + x as f64;
        }
        filtered = (0..src.len())
            .map(|i| {
                let lo = i.saturating_sub(w / 2);
                let hi = (i + w - w / 2).min(src.len());
                ((acc[hi] - acc[lo]) / (hi - lo).max(1) as f64) as f32
            })
            .collect();
        &filtered
    } else {
        src
    };
    let at = |i: isize| s[i.clamp(0, s.len() as isize - 1) as usize];
    (0..new_len)
        .map(|n| {
            let pos = n as f64 * step;
            let i = pos.floor() as isize;
            let t = (pos - i as f64) as f32;
            hermite(at(i - 1), at(i), at(i + 1), at(i + 2), t)
        })
        .collect()
}

/// Decode `source` and prepare it for a synth running at `sample_rate`: 1 channel = mono, 2 =
/// stereo, 4 or more = true stereo `[LL, LR, RL, RR]`; SIZE rescales the length (tape-style),
/// the energy is normalised like the built-in IRs. Call off the audio thread.
pub fn prepare_user_ir(source: &IrSource, sample_rate: f32) -> Result<Arc<PreparedIr>, String> {
    let audio = crate::audio::read(&source.path)?;
    let frames = audio.frames();
    if frames == 0 {
        return Err(format!("{}: the file holds no audio", source.path.display()));
    }
    let size = source.size.clamp(IR_SIZE_MIN, IR_SIZE_MAX) as f64 / 100.0;
    // Output samples per input sample (rate conversion times SIZE).
    let ratio = sample_rate as f64 * size / audio.sample_rate.max(1) as f64;
    let max_len = ((MAX_IR_SECONDS * sample_rate) as usize).max(1);
    let new_len = ((frames as f64 * ratio).round() as usize).clamp(1, max_len);
    // Only the part of the file that survives the cut is resampled.
    let src_len = (((new_len as f64 / ratio).ceil() as usize) + 4).min(frames);
    let out_len = ((src_len as f64 * ratio).round() as usize).clamp(1, new_len);
    let used = match audio.channels {
        1 => 1,
        2 | 3 => 2,
        _ => 4,
    };
    // A cut inside the IR (4 s limit, SIZE below 100 %) ends in a short fade, not a tick.
    let fade = (out_len / 20).clamp(1, (0.02 * sample_rate) as usize + 1).min(out_len);
    let mut paths: Vec<Vec<f32>> = (0..used)
        .map(|c| {
            let ch: Vec<f32> = audio.samples.iter().skip(c).step_by(audio.channels).take(src_len).copied().collect();
            let mut v = resample_to_len(&ch, out_len);
            if src_len < frames || new_len == max_len {
                for k in 0..fade {
                    let g = 0.5 + 0.5 * (std::f32::consts::PI * (k as f32 + 1.0) / (fade as f32 + 1.0)).cos();
                    let at = out_len - fade + k;
                    v[at] *= g;
                }
            }
            v
        })
        .collect();
    let energy: f64 = paths.iter().flatten().map(|&x| x as f64 * x as f64).sum::<f64>() / used.min(2) as f64;
    let peak = paths.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    // -90 dBFS peak: a file that quiet is silence plus dither, not an impulse response.
    if !energy.is_finite() || peak < 3.2e-5 {
        return Err(format!("{}: the impulse response is silent", source.path.display()));
    }
    let norm = (0.85 / energy.sqrt()) as f32;
    for x in paths.iter_mut().flatten() {
        *x *= norm;
    }
    Ok(Arc::new(match used {
        1 => PreparedIr::from_mono(&paths[0], sample_rate),
        2 => PreparedIr::from_stereo(&paths[0], &paths[1], sample_rate),
        _ => PreparedIr::from_true_stereo([&paths[0], &paths[1], &paths[2], &paths[3]], sample_rate),
    }))
}
