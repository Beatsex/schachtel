//! I1 — Wavetable WAV importer: supports 8/16/24/32-bit PCM int & 32-bit float WAVs at any
//! sample rate, detects Serum-style `clm ` chunk frame sizes, resamples each frame to 2048
//! samples (cubic Hermite), and caps at 256 frames. Never panics on malformed/truncated data.

use std::path::{Path, PathBuf};

use schachtel_core::wav;
use schachtel_dsp::wavetable::{Wavetable, FRAME_SIZE, MAX_FRAMES};

use crate::ImportError;

pub use schachtel_core::wav::resample_frame_to_2048;

/// Decoded wavetable ready to build a [`Wavetable`] or write to disk.
#[derive(Clone, Debug)]
pub struct ImportedWavetable {
    /// Resampled frames (`1..=256`), each of length [`FRAME_SIZE`] (`2048`).
    pub frames: Vec<[f32; FRAME_SIZE]>,
    /// Detected frame size in the source WAV before resampling.
    pub source_frame_size: usize,
    /// True if a Serum-style `clm ` chunk provided the frame size.
    pub had_clm_chunk: bool,
    /// Interpolation mode from the `clm ` chunk: 0 none (step), 1 crossfade, 2–4 spectral.
    pub interpolation: Option<u8>,
    /// The `clm ` chunk marks this as a Serum factory table.
    pub factory: bool,
    /// The frame size was found by pitch analysis (no `clm `, no hint, not N × 2048).
    pub pitch_average: bool,
}

impl ImportedWavetable {
    /// Build a band-limited mipmapped [`Wavetable`] from the imported frames.
    pub fn build_wavetable(&self) -> Result<Wavetable, ImportError> {
        let flat: Vec<f32> = self.frames.iter().flat_map(|f| f.iter().copied()).collect();
        Wavetable::from_samples("Imported", &flat).map_err(|e| ImportError::InvalidWav(format!("{e:?}")))
    }
}

/// Scan raw RIFF/WAVE chunks for a Serum-style `clm ` chunk (`"<!>2048 ..."`).
/// Returns the parsed frame size (`16..=65536`) if present and valid.
pub fn parse_clm_frame_size(bytes: &[u8]) -> Option<usize> {
    wav::decode(bytes).ok()?.clm.map(|c| c.frame_size)
}

/// Read a wavetable from raw WAV bytes (8/16/24/32-bit int or 32-bit float, any sample rate).
/// If a `clm ` chunk is present, its frame size is used; otherwise `frame_size_hint` or `2048`.
pub fn read_wavetable_wav(bytes: &[u8], frame_size_hint: Option<usize>) -> Result<ImportedWavetable, ImportError> {
    if bytes.len() < 44 {
        return Err(ImportError::InvalidWav("file too short to be a valid WAV".into()));
    }
    let w = wav::decode(bytes).map_err(ImportError::InvalidWav)?;
    let channels = w.channels;
    if channels > 8 {
        return Err(ImportError::InvalidWav(format!("unsupported channel count: {channels}")));
    }
    let n_samples = w.frames();
    if n_samples < 16 {
        return Err(ImportError::InvalidWav("WAV contains fewer than 16 samples".into()));
    }
    // Downmix to mono.
    let inv_ch = 1.0 / channels as f32;
    let mono: Vec<f32> = w
        .samples
        .chunks_exact(channels)
        .map(|c| c.iter().copied().filter(|x| x.is_finite()).sum::<f32>() * inv_ch)
        .collect();

    let named = w.clm.map(|c| c.frame_size).or(frame_size_hint);
    let base = ImportedWavetable {
        frames: Vec::new(),
        source_frame_size: FRAME_SIZE,
        had_clm_chunk: w.clm.is_some(),
        interpolation: w.clm.and_then(|c| c.interpolation),
        factory: w.clm.is_some_and(|c| c.factory),
        pitch_average: false,
    };
    // Not cut at a known size and not whole 2048-sample frames: cut at one period found by pitch
    // analysis, like Serum's "constant framesize (pitch average)" import.
    if named.is_none() && mono.len() > FRAME_SIZE && !mono.len().is_multiple_of(FRAME_SIZE) {
        if let Some((flat, period)) = schachtel_core::cycles::pitch_average_frames(&mono, w.sample_rate as f32) {
            let frames = flat.chunks_exact(FRAME_SIZE).map(|f| f.try_into().unwrap_or([0.0; FRAME_SIZE])).collect();
            return Ok(ImportedWavetable {
                frames,
                source_frame_size: period.round() as usize,
                pitch_average: true,
                ..base
            });
        }
    }
    let source_frame_size = named.unwrap_or(FRAME_SIZE).clamp(16, mono.len().min(65_536));
    let raw_frames = (mono.len() / source_frame_size).clamp(1, MAX_FRAMES);
    let frames = mono.chunks_exact(source_frame_size).take(raw_frames).map(resample_frame_to_2048).collect();
    Ok(ImportedWavetable { frames, source_frame_size, ..base })
}

/// Write 2048-sample frames as a mono 32-bit float WAV with a Serum-style `clm ` chunk (frame size
/// 2048, crossfade interpolation, not a factory table), so other wavetable synths cut it right.
pub fn write_wavetable_wav(path: &Path, frames: &[[f32; FRAME_SIZE]]) -> Result<(), ImportError> {
    std::fs::write(path, wavetable_wav_bytes(frames)).map_err(|e| ImportError::Io(e.to_string()))
}

/// Write `bytes` to `dir/<stem>_<content hash>.wav` and return the path. Saved presets point at these
/// files, so a later import must never change one: other content gets another name.
pub(crate) fn write_hashed_wav(dir: &Path, stem: &str, bytes: &[u8]) -> Result<PathBuf, ImportError> {
    let path = dir.join(format!("{stem}_{}.wav", &crate::serum2::md5_hex(bytes)[..12]));
    std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&path, bytes))
        .map_err(|e| ImportError::Io(e.to_string()))?;
    Ok(path)
}

/// The bytes [`write_wavetable_wav`] writes.
pub fn wavetable_wav_bytes(frames: &[[f32; FRAME_SIZE]]) -> Vec<u8> {
    const RATE: u32 = 48_000;
    const CLM: &[u8] = b"<!>2048 10000000 wavetable (schachtel)";
    let data_len = frames.len() * FRAME_SIZE * 4;
    let clm_pad = CLM.len() & 1;
    let riff_len = 4 + (8 + 16) + (8 + CLM.len() + clm_pad) + (8 + data_len);
    let mut b = Vec::with_capacity(8 + riff_len);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(riff_len as u32).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&3u16.to_le_bytes()); // IEEE float
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 4).to_le_bytes());
    b.extend_from_slice(&4u16.to_le_bytes());
    b.extend_from_slice(&32u16.to_le_bytes());
    b.extend_from_slice(b"clm ");
    b.extend_from_slice(&(CLM.len() as u32).to_le_bytes());
    b.extend_from_slice(CLM);
    b.resize(b.len() + clm_pad, 0);
    b.extend_from_slice(b"data");
    b.extend_from_slice(&(data_len as u32).to_le_bytes());
    for s in frames.iter().flatten() {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}
