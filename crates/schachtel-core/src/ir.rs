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

/// Longest stretch of a file kept when embedding, in seconds (SIZE 25 % of a 4 s IR).
const EMBED_MAX_SECONDS: usize = 16;
/// Largest embedded WAV in bytes; bigger IRs stay path-only.
const EMBED_MAX_BYTES: usize = 6 << 20;

/// The IR in `path` as a base64 16-bit WAV (at most 4 channels, [`EMBED_MAX_SECONDS`]) to store in
/// the preset. Fails when the file can't be read or the result would exceed ~6 MB; the caller then
/// keeps the path only. Call off the audio thread.
pub fn embed(path: &std::path::Path) -> Result<String, String> {
    embed_audio(path, 4, EMBED_MAX_SECONDS, EMBED_MAX_BYTES)
}

/// `path` as a base64 16-bit WAV with at most `max_channels` (1, 2 or 4) channels and `max_seconds`,
/// failing when the WAV would exceed `max_bytes`. Call off the audio thread.
pub fn embed_audio(
    path: &std::path::Path,
    max_channels: usize,
    max_seconds: usize,
    max_bytes: usize,
) -> Result<String, String> {
    let audio = crate::audio::read(path)?;
    let ch = match audio.channels {
        1 => 1,
        2 | 3 => 2,
        _ => 4,
    }
    .min(max_channels);
    let frames = audio.frames().min(max_seconds * audio.sample_rate as usize);
    let spec = hound::WavSpec {
        channels: ch as u16,
        sample_rate: audio.sample_rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = hound::WavWriter::new(&mut buf, spec).map_err(|e| e.to_string())?;
        for f in 0..frames {
            for c in 0..ch {
                let v = audio.samples[f * audio.channels + c].clamp(-1.0, 1.0);
                w.write_sample((v * 32767.0).round() as i16).map_err(|e| e.to_string())?;
            }
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    let bytes = buf.into_inner();
    if bytes.len() > max_bytes {
        return Err(format!("{}: too large to embed ({} MB)", path.display(), bytes.len() >> 20));
    }
    Ok(crate::b64::encode(&bytes))
}

/// Planar `channels` (1 or 2, equal length) at `rate` Hz as a base64 16-bit WAV, for a preset;
/// fails above `max_bytes`. Call off the audio thread.
pub fn embed_planar(channels: &[Vec<f32>], rate: u32, max_bytes: usize) -> Result<String, String> {
    let ch = channels.len().clamp(1, 2);
    let frames = channels.iter().take(ch).map(Vec::len).min().unwrap_or(0);
    if channels.is_empty() || frames == 0 || rate == 0 {
        return Err("no audio".into());
    }
    if frames * ch * 2 + 44 > max_bytes {
        return Err("too large to embed".into());
    }
    let spec = hound::WavSpec {
        channels: ch as u16,
        sample_rate: rate,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut w = hound::WavWriter::new(&mut buf, spec).map_err(|e| e.to_string())?;
        for f in 0..frames {
            for c in channels.iter().take(ch) {
                let v = if c[f].is_finite() { c[f].clamp(-1.0, 1.0) } else { 0.0 };
                w.write_sample((v * 32767.0).round() as i16).map_err(|e| e.to_string())?;
            }
        }
        w.finalize().map_err(|e| e.to_string())?;
    }
    Ok(crate::b64::encode(&buf.into_inner()))
}

/// Decode `source` and prepare it for a synth running at `sample_rate`: 1 channel = mono, 2 =
/// stereo, 4 or more = true stereo `[LL, LR, RL, RR]`; SIZE rescales the length (tape-style),
/// the energy is normalised like the built-in IRs. Call off the audio thread.
pub fn prepare_user_ir(source: &IrSource, sample_rate: f32) -> Result<Arc<PreparedIr>, String> {
    let audio = match &source.data {
        Some(text) => {
            let bytes = crate::b64::decode(text).ok_or("the embedded impulse response is damaged")?;
            crate::wav::decode(&bytes)?
        }
        None => crate::audio::read(&source.path)?,
    };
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
    if source.min_phase {
        for path in &mut paths {
            schachtel_dsp::fx::convolve::minimum_phase(path);
        }
    }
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
