//! WAV decoding shared by the table and sample loaders and the importer (off the audio thread).
//!
//! Walks the RIFF chunks itself, so unknown or odd-length chunks never upset the decoder, and reads
//! the Serum-style `clm ` chunk (`<!>2048 XY…`: samples per frame, X = interpolation mode,
//! Y = "factory table" flag; see `docs/formats/serum-wavetables.md`).

use std::io::Cursor;
use std::path::Path;

use schachtel_dsp::interp::hermite;
use schachtel_dsp::wavetable::FRAME_SIZE;

/// Contents of a `clm ` chunk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Clm {
    /// Samples per frame in the file (16..=65536).
    pub frame_size: usize,
    /// Morph between frames as the file asks for it: 0 none (step), 1 crossfade, 2–4 spectral
    /// variants. `None` if the flag character is missing or not a digit.
    pub interpolation: Option<u8>,
    /// The table is marked as a Serum factory table.
    pub factory: bool,
}

/// Parse the text of a `clm ` chunk.
pub fn parse_clm(text: &[u8]) -> Option<Clm> {
    let rest = text.strip_prefix(b"<!>")?;
    let digits = rest.iter().take_while(|c| c.is_ascii_digit()).count();
    let frame_size: usize = std::str::from_utf8(&rest[..digits]).ok()?.parse().ok()?;
    if !(16..=65_536).contains(&frame_size) {
        return None;
    }
    let flags = rest[digits..].strip_prefix(b" ").unwrap_or(&[]);
    let digit = |i: usize| flags.get(i).filter(|c| c.is_ascii_digit()).map(|c| c - b'0');
    Some(Clm { frame_size, interpolation: digit(0), factory: digit(1) == Some(1) })
}

/// Decoded WAV audio.
#[derive(Clone, Debug)]
pub struct WavAudio {
    /// Interleaved samples, scaled to ±1.
    pub samples: Vec<f32>,
    /// Channel count (≥ 1).
    pub channels: usize,
    /// Sample rate in Hz.
    pub sample_rate: u32,
    /// The `clm ` chunk, if the file has a valid one.
    pub clm: Option<Clm>,
}

impl WavAudio {
    /// Samples per channel.
    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }
}

/// Byte ranges of the chunks we need, found by walking the RIFF list.
struct Chunks<'a> {
    fmt: Option<&'a [u8]>,
    /// Data bytes present and the size the chunk header claims.
    data: Option<(&'a [u8], usize)>,
    clm: Option<Clm>,
}

fn walk(bytes: &[u8]) -> Result<Chunks<'_>, String> {
    if bytes.len() < 12 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("not a RIFF/WAVE file".into());
    }
    let mut c = Chunks { fmt: None, data: None, clm: None };
    let mut off = 12usize;
    while bytes.len().saturating_sub(off) >= 8 {
        let id = &bytes[off..off + 4];
        let size = u32::from_le_bytes([bytes[off + 4], bytes[off + 5], bytes[off + 6], bytes[off + 7]]) as usize;
        let start = off + 8;
        let end = start.saturating_add(size).min(bytes.len());
        let body = &bytes[start..end];
        match id {
            b"fmt " if c.fmt.is_none() => c.fmt = Some(body),
            b"data" if c.data.is_none() => c.data = Some((body, size)),
            b"clm " if c.clm.is_none() => c.clm = parse_clm(body),
            _ => {}
        }
        // Chunks are padded to an even length.
        off = start.saturating_add(size).saturating_add(size & 1);
    }
    Ok(c)
}

/// Decode WAV bytes: 8/16/24/32-bit integer or 32-bit float PCM, any rate and channel count.
pub fn decode(bytes: &[u8]) -> Result<WavAudio, String> {
    let c = walk(bytes)?;
    let fmt = c.fmt.ok_or("no fmt chunk")?;
    let (data, claimed) = c.data.ok_or("no data chunk")?;
    if data.len() < claimed {
        return Err(format!("truncated data chunk ({} of {claimed} bytes)", data.len()));
    }
    // Hand hound a minimal file holding only `fmt ` and `data`; it skips odd-length chunks badly.
    let fmt_pad = fmt.len() & 1;
    let riff_len = 4 + 8 + fmt.len() + fmt_pad + 8 + data.len();
    let mut canon = Vec::with_capacity(8 + riff_len);
    canon.extend_from_slice(b"RIFF");
    canon.extend_from_slice(&(riff_len as u32).to_le_bytes());
    canon.extend_from_slice(b"WAVEfmt ");
    canon.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
    canon.extend_from_slice(fmt);
    canon.resize(canon.len() + fmt_pad, 0);
    canon.extend_from_slice(b"data");
    canon.extend_from_slice(&(data.len() as u32).to_le_bytes());
    canon.extend_from_slice(data);

    let mut reader = hound::WavReader::new(Cursor::new(canon)).map_err(|e| format!("WAV header: {e}"))?;
    let spec = reader.spec();
    let channels = spec.channels as usize;
    if channels == 0 {
        return Err("no channels".into());
    }
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => {
            if spec.bits_per_sample != 32 {
                return Err(format!("unsupported float bit depth: {}", spec.bits_per_sample));
            }
            reader.samples::<f32>().collect::<Result<_, _>>()
        }
        hound::SampleFormat::Int => {
            let bits = spec.bits_per_sample;
            if !matches!(bits, 8 | 16 | 24 | 32) {
                return Err(format!("unsupported PCM bit depth: {bits}"));
            }
            let scale = 1.0 / (1u64 << (bits - 1)) as f32;
            reader.samples::<i32>().map(|s| s.map(|v| v as f32 * scale)).collect::<Result<_, _>>()
        }
    }
    .map_err(|e| format!("WAV samples: {e}"))?;
    Ok(WavAudio { samples, channels, sample_rate: spec.sample_rate, clm: c.clm })
}

/// Read and decode a WAV file.
pub fn read(path: &Path) -> Result<WavAudio, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    decode(&bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Resample one periodic frame of any length (≥ 4) to [`FRAME_SIZE`] samples: periodic cubic
/// Hermite interpolation for shorter frames, exact spectral resampling (harmonics above the frame's
/// Nyquist dropped) for longer ones, so long cycles don't alias.
pub fn resample_frame_to_2048(src: &[f32]) -> [f32; FRAME_SIZE] {
    let n = src.len();
    let mut out = [0.0f32; FRAME_SIZE];
    if n == FRAME_SIZE {
        out.copy_from_slice(src);
        return out;
    }
    if n == 0 {
        return out;
    }
    if n > FRAME_SIZE {
        if let Some(r) = spectral_shrink(src) {
            return r;
        }
    }
    let ratio = n as f64 / FRAME_SIZE as f64;
    for (i, dst) in out.iter_mut().enumerate() {
        let pos = i as f64 * ratio;
        let idx = pos.floor() as usize % n;
        let frac = (pos - pos.floor()) as f32;
        *dst = hermite(src[(idx + n - 1) % n], src[idx], src[(idx + 1) % n], src[(idx + 2) % n], frac);
    }
    out
}

/// A periodic cycle longer than a frame, shrunk to [`FRAME_SIZE`] through its spectrum.
fn spectral_shrink(src: &[f32]) -> Option<[f32; FRAME_SIZE]> {
    use realfft::num_complex::Complex;
    use realfft::RealFftPlanner;
    let n = src.len();
    let mut planner = RealFftPlanner::<f32>::new();
    let fwd = planner.plan_fft_forward(n);
    let inv = planner.plan_fft_inverse(FRAME_SIZE);
    let mut input = src.to_vec();
    let mut spec = vec![Complex::new(0.0f32, 0.0); n / 2 + 1];
    fwd.process(&mut input, &mut spec).ok()?;
    let mut small = vec![Complex::new(0.0f32, 0.0); FRAME_SIZE / 2 + 1];
    // DC kept; harmonics up to just below the frame's Nyquist; inverse FFT is unnormalized.
    let scale = 1.0 / n as f32;
    small[0] = Complex::new(spec[0].re * scale, 0.0);
    for k in 1..FRAME_SIZE / 2 {
        small[k] = spec[k] * scale;
    }
    let mut out = [0.0f32; FRAME_SIZE];
    inv.process(&mut small, &mut out).ok()?;
    Some(out)
}

/// Encode `samples` (`1..=256` frames of [`FRAME_SIZE`]) as a mono 44.1 kHz WAV with a `clm `
/// chunk (`<!>2048 …`). Supports 16-bit PCM and 32-bit IEEE float.
pub fn encode_wavetable(samples: &[f32], bits: u16, interpolation: u8) -> Result<Vec<u8>, String> {
    let n = samples.len() / FRAME_SIZE;
    if n == 0 || n > 256 || !samples.len().is_multiple_of(FRAME_SIZE) {
        return Err(format!("wavetable export needs 1..=256 frames of {FRAME_SIZE} samples"));
    }
    let (fmt_tag, bytes_per_sample): (u16, usize) = match bits {
        16 => (1, 2),
        32 => (3, 4),
        _ => return Err(format!("unsupported export bit depth: {bits} (use 16 or 32)")),
    };
    let sample_rate: u32 = 44_100;
    let byte_rate = sample_rate * bytes_per_sample as u32;
    let interp_digit = (interpolation.min(9) + b'0') as char;
    let clm = format!("<!>{FRAME_SIZE:04} {interp_digit}0000000 wavetable (schachtel)");
    let clm_bytes = clm.as_bytes();
    let clm_pad = clm_bytes.len() & 1;
    let data_bytes = samples.len() * bytes_per_sample;
    let riff_body = 4 + (8 + 16) + (8 + clm_bytes.len() + clm_pad) + (8 + data_bytes);

    let mut out = Vec::with_capacity(8 + riff_body);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(riff_body as u32).to_le_bytes());
    out.extend_from_slice(b"WAVEfmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&fmt_tag.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&(bytes_per_sample as u16).to_le_bytes());
    out.extend_from_slice(&bits.to_le_bytes());

    out.extend_from_slice(b"clm ");
    out.extend_from_slice(&(clm_bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(clm_bytes);
    if clm_pad == 1 {
        out.push(0);
    }

    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    if bits == 32 {
        for &s in samples {
            let v = if s.is_finite() { s } else { 0.0 };
            out.extend_from_slice(&v.to_le_bytes());
        }
    } else {
        for &s in samples {
            let v = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
            let i = (v * 32_767.0).round() as i16;
            out.extend_from_slice(&i.to_le_bytes());
        }
    }
    Ok(out)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A mono 32-bit float WAV with the given extra chunks before `data`.
    pub(crate) fn wav_with(chunks_before_data: &[(&[u8; 4], &[u8])], samples: &[f32]) -> Vec<u8> {
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVEfmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&3u16.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes());
        body.extend_from_slice(&44_100u32.to_le_bytes());
        body.extend_from_slice(&(44_100u32 * 4).to_le_bytes());
        body.extend_from_slice(&4u16.to_le_bytes());
        body.extend_from_slice(&32u16.to_le_bytes());
        for (id, data) in chunks_before_data {
            body.extend_from_slice(*id);
            body.extend_from_slice(&(data.len() as u32).to_le_bytes());
            body.extend_from_slice(data);
            if data.len() & 1 == 1 {
                body.push(0);
            }
        }
        body.extend_from_slice(b"data");
        body.extend_from_slice(&((samples.len() * 4) as u32).to_le_bytes());
        for s in samples {
            body.extend_from_slice(&s.to_le_bytes());
        }
        let mut out = b"RIFF".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        out
    }

    #[test]
    fn clm_fields_are_parsed() {
        let c = parse_clm(b"<!>2048 21000000 wavetable (x)").unwrap();
        assert_eq!(c, Clm { frame_size: 2048, interpolation: Some(2), factory: true });
        let c = parse_clm(b"<!>0256 01000000").unwrap();
        assert_eq!(c, Clm { frame_size: 256, interpolation: Some(0), factory: true });
        let c = parse_clm(b"<!>1024").unwrap();
        assert_eq!(c, Clm { frame_size: 1024, interpolation: None, factory: false });
        assert!(parse_clm(b"<!>0008 10").is_none());
        assert!(parse_clm(b"2048 10").is_none());
    }

    #[test]
    fn odd_length_chunk_before_data_is_skipped() {
        let s: Vec<f32> = (0..4096).map(|i| (i as f32 * 0.01).sin()).collect();
        let bytes = wav_with(&[(b"clm ", b"<!>1024 1"), (b"junk", b"abc")], &s);
        let w = decode(&bytes).unwrap();
        assert_eq!(w.samples, s);
        assert_eq!(w.clm, Some(Clm { frame_size: 1024, interpolation: Some(1), factory: false }));
    }

    #[test]
    fn truncated_data_is_an_error() {
        let bytes = wav_with(&[], &[0.5; 64]);
        assert!(decode(&bytes[..bytes.len() - 10]).is_err());
        assert!(decode(&bytes[..30]).is_err());
        assert!(decode(b"RIFX0000WAVE").is_err());
    }

    #[test]
    fn load_wav_slices_at_the_clm_frame_size() {
        let dir = std::env::temp_dir().join(format!("schachtel-wav-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // 4 frames of 1024 samples, each one cycle of a sine with its own level.
        let s: Vec<f32> = (0..4096)
            .map(|i| (i / 1024 + 1) as f32 * 0.2 * (std::f32::consts::TAU * (i % 1024) as f32 / 1024.0).sin())
            .collect();
        let p = dir.join("clm1024.wav");
        std::fs::write(&p, wav_with(&[(b"clm ", b"<!>1024 10000000")], &s)).unwrap();
        assert_eq!(crate::tables::load_wav(&p).unwrap().num_frames(), 4);
        // Without the chunk the same 4096 samples read as 2 frames of 2048.
        std::fs::write(&p, wav_with(&[], &s)).unwrap();
        assert_eq!(crate::tables::load_wav(&p).unwrap().num_frames(), 2);
        // A 2048 chunk with a partial tail drops the tail instead of failing.
        let mut t = vec![0.1f32; 2048 * 3 + 100];
        t[5] = 0.9;
        std::fs::write(&p, wav_with(&[(b"clm ", b"<!>2048 01000000")], &t)).unwrap();
        assert_eq!(crate::tables::load_wav(&p).unwrap().num_frames(), 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn long_cycles_shrink_without_aliasing() {
        use std::f32::consts::TAU;
        // 8192-sample cycle: harmonic 1 plus harmonic 1500, which a 2048 frame can't hold.
        let n = 8192;
        let src: Vec<f32> = (0..n)
            .map(|i| (TAU * i as f32 / n as f32).sin() * 0.5 + (TAU * 1500.0 * i as f32 / n as f32).sin() * 0.3)
            .collect();
        let out = resample_frame_to_2048(&src);
        let err = out
            .iter()
            .enumerate()
            .map(|(i, &v)| (v - 0.5 * (TAU * i as f32 / FRAME_SIZE as f32).sin()).abs())
            .fold(0.0f32, f32::max);
        assert!(err < 1e-3, "harmonic 1500 must be dropped, not folded back (max error {err})");
    }

    #[test]
    fn encode_wavetable_roundtrips_32f_and_16i_with_clm() {
        use std::f32::consts::TAU;
        let samples: Vec<f32> = (0..FRAME_SIZE * 2)
            .map(|i| {
                let f = (i / FRAME_SIZE + 1) as f32;
                (TAU * f * (i % FRAME_SIZE) as f32 / FRAME_SIZE as f32).sin() * 0.8
            })
            .collect();
        let bytes32 = encode_wavetable(&samples, 32, 1).unwrap();
        let dec32 = decode(&bytes32).unwrap();
        assert_eq!(dec32.channels, 1);
        assert_eq!(dec32.sample_rate, 44_100);
        assert_eq!(dec32.clm, Some(Clm { frame_size: FRAME_SIZE, interpolation: Some(1), factory: false }));
        assert_eq!(dec32.samples, samples);

        let bytes16 = encode_wavetable(&samples, 16, 2).unwrap();
        let dec16 = decode(&bytes16).unwrap();
        assert_eq!(dec16.clm, Some(Clm { frame_size: FRAME_SIZE, interpolation: Some(2), factory: false }));
        assert_eq!(dec16.samples.len(), samples.len());
        let max_err = dec16.samples.iter().zip(&samples).map(|(a, b)| (a - b).abs()).fold(0.0f32, f32::max);
        assert!(max_err < 1e-4, "16-bit PCM quantization error too high: {max_err}");

        assert!(encode_wavetable(&[], 32, 1).is_err());
        assert!(encode_wavetable(&[0.0; 100], 32, 1).is_err());
        assert!(encode_wavetable(&samples, 24, 1).is_err());
    }
}
