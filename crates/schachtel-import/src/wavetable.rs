//! I1 — Wavetable WAV importer: supports 8/16/24/32-bit PCM int & 32-bit float WAVs at any
//! sample rate, detects Serum-style `clm ` chunk frame sizes, resamples each frame to 2048
//! samples (cubic Hermite), and caps at 256 frames. Never panics on malformed/truncated data.

use std::io::Cursor;
use std::path::Path;

use schachtel_dsp::interp::hermite;
use schachtel_dsp::wavetable::{Wavetable, FRAME_SIZE, MAX_FRAMES};

use crate::ImportError;

/// Decoded wavetable ready to build a [`Wavetable`] or write to disk.
#[derive(Clone, Debug)]
pub struct ImportedWavetable {
    /// Resampled frames (`1..=256`), each of length [`FRAME_SIZE`] (`2048`).
    pub frames: Vec<[f32; FRAME_SIZE]>,
    /// Detected frame size in the source WAV before resampling.
    pub source_frame_size: usize,
    /// True if a Serum-style `clm ` chunk provided the frame size.
    pub had_clm_chunk: bool,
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
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut off = 12usize;
    while off + 8 <= bytes.len() {
        let id = &bytes[off..off + 4];
        let size = u32::from_le_bytes(bytes[off + 4..off + 8].try_into().ok()?) as usize;
        let data_start = off + 8;
        let data_end = data_start.checked_add(size)?;
        if data_end > bytes.len() {
            return None;
        }
        if id == b"clm " {
            let text = std::str::from_utf8(&bytes[data_start..data_end]).ok()?;
            let rest = text.strip_prefix("<!>")?;
            let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
            let frame_len: usize = digits.parse().ok()?;
            if (16..=65_536).contains(&frame_len) {
                return Some(frame_len);
            }
        }
        // RIFF chunks are word-aligned (padded to even byte count).
        off = data_end + (size & 1);
    }
    None
}

/// Read a wavetable from raw WAV bytes (8/16/24/32-bit int or 32-bit float, any sample rate).
/// If a `clm ` chunk is present, its frame size is used; otherwise `frame_size_hint` or `2048`.
pub fn read_wavetable_wav(bytes: &[u8], frame_size_hint: Option<usize>) -> Result<ImportedWavetable, ImportError> {
    if bytes.len() < 44 {
        return Err(ImportError::InvalidWav("file too short to be a valid WAV".into()));
    }
    let clm_size = parse_clm_frame_size(bytes);
    let mut reader = hound::WavReader::new(Cursor::new(bytes))
        .map_err(|e| ImportError::InvalidWav(format!("WAV header error: {e}")))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    if channels == 0 || channels > 8 {
        return Err(ImportError::InvalidWav(format!("unsupported channel count: {channels}")));
    }

    // Decode all interleaved samples to f32 in [-1, 1] and downmix to mono.
    let interleaved: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            if spec.bits_per_sample != 32 {
                return Err(ImportError::InvalidWav(format!("unsupported float bit depth: {}", spec.bits_per_sample)));
            }
            reader
                .samples::<f32>()
                .collect::<Result<Vec<f32>, _>>()
                .map_err(|e| ImportError::InvalidWav(format!("truncated float WAV: {e}")))?
        }
        hound::SampleFormat::Int => {
            let bits = spec.bits_per_sample;
            if !matches!(bits, 8 | 16 | 24 | 32) {
                return Err(ImportError::InvalidWav(format!("unsupported PCM bit depth: {bits}")));
            }
            let scale = 1.0 / (1u64 << (bits - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|r| r.map(|s| s as f32 * scale))
                .collect::<Result<Vec<f32>, _>>()
                .map_err(|e| ImportError::InvalidWav(format!("truncated PCM WAV: {e}")))?
        }
    };

    let n_samples = interleaved.len() / channels;
    if n_samples < 16 {
        return Err(ImportError::InvalidWav("WAV contains fewer than 16 samples".into()));
    }
    let mut mono = Vec::with_capacity(n_samples);
    let inv_ch = 1.0 / channels as f32;
    for chunk in interleaved.chunks_exact(channels) {
        let sum: f32 = chunk.iter().copied().filter(|x| x.is_finite()).sum();
        mono.push(sum * inv_ch);
    }

    let source_frame_size = clm_size.or(frame_size_hint).unwrap_or(FRAME_SIZE).clamp(16, mono.len().min(65_536));

    let raw_frames = (mono.len() / source_frame_size).clamp(1, MAX_FRAMES);
    let mut frames = Vec::with_capacity(raw_frames);
    for f in 0..raw_frames {
        let slice = &mono[f * source_frame_size..(f + 1) * source_frame_size];
        frames.push(resample_frame_to_2048(slice));
    }

    Ok(ImportedWavetable { frames, source_frame_size, had_clm_chunk: clm_size.is_some() })
}

/// Resample one periodic wavetable frame of arbitrary length (`>= 16`) to [`FRAME_SIZE`] (`2048`)
/// using periodic cubic Hermite interpolation.
pub fn resample_frame_to_2048(src: &[f32]) -> [f32; FRAME_SIZE] {
    let n = src.len();
    let mut out = [0.0f32; FRAME_SIZE];
    if n == FRAME_SIZE {
        out.copy_from_slice(src);
        return out;
    }
    let ratio = n as f64 / FRAME_SIZE as f64;
    for (i, dst) in out.iter_mut().enumerate() {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize % n;
        let frac = (pos - pos.floor()) as f32;
        let xm1 = src[(idx + n - 1) % n];
        let x0 = src[idx];
        let x1 = src[(idx + 1) % n];
        let x2 = src[(idx + 2) % n];
        *dst = hermite(xm1, x0, x1, x2, frac);
    }
    out
}

/// Write resampled 2048-sample frames as a standard 32-bit float mono WAV loadable by `TableLoader`.
pub fn write_wavetable_wav(path: &Path, frames: &[[f32; FRAME_SIZE]]) -> Result<(), ImportError> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 48_000,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| ImportError::Io(e.to_string()))?;
    for frame in frames {
        for &s in frame {
            writer.write_sample(s).map_err(|e| ImportError::Io(e.to_string()))?;
        }
    }
    writer.finalize().map_err(|e| ImportError::Io(e.to_string()))
}
