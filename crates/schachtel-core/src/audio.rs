//! Audio file decoding for samples and wavetables (off the audio thread): WAV through our own
//! chunk walker ([`crate::wav`]), AIFF / FLAC / MP3 / Ogg Vorbis through `symphonia`.

use std::path::Path;

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

use crate::tables::sniff_audio_format;
use crate::wav::WavAudio;

/// Longest file we decode, in frames: the sampler's limit (10 minutes at 48 kHz), so a stray drop
/// of a whole album is refused before it eats memory.
const MAX_FRAMES: usize = schachtel_dsp::sample::MAX_FRAMES;

/// Containers [`read`] decodes.
pub const SUPPORTED: &[&str] = &["WAV", "AIFF", "FLAC", "MP3", "Ogg"];

/// File name extensions (lower case) of the containers in [`SUPPORTED`].
pub const EXTENSIONS: &[&str] = &["wav", "wave", "aif", "aiff", "aifc", "flac", "mp3", "ogg", "oga"];

/// Whether `path`'s extension names a container we decode.
pub fn has_audio_extension(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

/// Read the first bytes of `path` and name its container (`None` = not audio we know).
pub fn sniff_file(path: &Path) -> Result<Option<&'static str>, String> {
    use std::io::Read;
    let mut head = Vec::with_capacity(12);
    std::fs::File::open(path)
        .and_then(|f| f.take(12).read_to_end(&mut head))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(sniff_audio_format(&head))
}

/// Decode an audio file, any of [`SUPPORTED`], to interleaved `f32`. Only WAV carries a `clm `
/// chunk; the container is recognised from its bytes, not its name.
pub fn read(path: &Path) -> Result<WavAudio, String> {
    match sniff_file(path)? {
        Some("WAV") => crate::wav::read(path),
        Some(f @ ("AIFF" | "FLAC" | "MP3" | "Ogg")) => guarded(path, || decode_symphonia(path, f)),
        Some(other) => Err(format!("{}: {other} is not supported", path.display())),
        None => Err(format!("{}: not an audio file schachtel can read", path.display())),
    }
}

/// Channels, sample rate and length in frames of a non-WAV file, from its header only (no
/// decoding). A length the container doesn't state is reported as 0.
pub fn probe(path: &Path) -> Result<(u16, u32, u32), String> {
    guarded(path, || probe_inner(path))
}

/// Run a decoder step, turning a panic inside the decoder (malformed input has made symphonia
/// panic before) into an error, so it can't take down the worker or the editor thread.
fn guarded<T>(path: &Path, f: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f))
        .unwrap_or_else(|_| Err(format!("{}: the file could not be decoded", path.display())))
}

fn probe_inner(path: &Path) -> Result<(u16, u32, u32), String> {
    let format = sniff_file(path)?.unwrap_or("unknown");
    let reader = open_symphonia(path, format)?;
    let track = reader
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| format!("{}: no audio track", path.display()))?;
    let p = &track.codec_params;
    let channels = p.channels.map(|c| c.count() as u16).unwrap_or(0);
    let rate = p.sample_rate.unwrap_or(0);
    if channels == 0 || rate == 0 {
        return Err(format!("{}: no channel count or sample rate in the header", path.display()));
    }
    let mut frames = p.n_frames.unwrap_or(0);
    if format == "AIFF" {
        frames = aiff_frame_count(path).map_or(frames, |n| frames.min(n));
    }
    Ok((channels, rate, frames.min(u32::MAX as u64) as u32))
}

/// `numSampleFrames` from an AIFF file's `COMM` chunk. symphonia 0.5 counts the `SSND` chunk's
/// 8-byte offset/block-size header as audio and reads two to four frames past the data, so AIFF
/// lengths are trimmed to this.
fn aiff_frame_count(path: &Path) -> Option<u64> {
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(path).ok()?;
    let end = f.metadata().ok()?.len();
    let mut off = 12u64;
    // Walk the chunk headers only; never read the audio.
    for _ in 0..256 {
        if off + 8 > end {
            return None;
        }
        f.seek(SeekFrom::Start(off)).ok()?;
        let mut head = [0u8; 14];
        let got = f.read(&mut head).ok()?;
        if got < 8 {
            return None;
        }
        let len = u32::from_be_bytes(head[4..8].try_into().ok()?) as u64;
        if &head[..4] == b"COMM" {
            return (got >= 14).then(|| u32::from_be_bytes([head[10], head[11], head[12], head[13]]) as u64);
        }
        off = off.checked_add(8)?.checked_add(len)?.checked_add(len & 1)?;
    }
    None
}

fn open_symphonia(path: &Path, format_name: &str) -> Result<Box<dyn symphonia::core::formats::FormatReader>, String> {
    let file = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    hint.with_extension(match format_name {
        "AIFF" => "aiff",
        "FLAC" => "flac",
        "MP3" => "mp3",
        _ => "ogg",
    });
    symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .map(|p| p.format)
        .map_err(|e| format!("{}: {e}", path.display()))
}

fn decode_symphonia(path: &Path, format_name: &str) -> Result<WavAudio, String> {
    let err = |e: Error| format!("{}: {e}", path.display());
    let mut reader = open_symphonia(path, format_name)?;
    let track = reader
        .tracks()
        .iter()
        .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| format!("{}: no audio track", path.display()))?;
    let track_id = track.id;
    let track_frames = track.codec_params.n_frames;
    if track.codec_params.n_frames.is_some_and(|n| n > MAX_FRAMES as u64) {
        return Err(format!("{}: longer than 10 minutes", path.display()));
    }
    let mut decoder =
        symphonia::default::get_codecs().make(&track.codec_params, &DecoderOptions::default()).map_err(err)?;
    let mut samples = Vec::new();
    let (mut channels, mut sample_rate) = (0usize, 0u32);
    let mut buf: Option<SampleBuffer<f32>> = None;
    loop {
        let packet = match reader.next_packet() {
            Ok(p) => p,
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            // A chained Ogg stream (a new logical stream starts): keep the first one only.
            Err(Error::ResetRequired) => break,
            Err(e) => return Err(err(e)),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            // A damaged packet: skip it, like players do.
            Err(Error::DecodeError(_)) => continue,
            Err(e) => return Err(err(e)),
        };
        let spec = *decoded.spec();
        if channels == 0 {
            (channels, sample_rate) = (spec.channels.count(), spec.rate);
            if let Some(n) = track_frames {
                samples
                    .try_reserve((n as usize).saturating_mul(channels))
                    .map_err(|_| format!("{}: not enough memory to decode", path.display()))?;
            }
        } else if spec.channels.count() != channels || spec.rate != sample_rate {
            return Err(format!("{}: channel count or sample rate changes inside the file", path.display()));
        }
        let cap = decoded.capacity() as u64;
        if buf.as_ref().is_none_or(|b| b.capacity() < cap as usize) {
            buf = Some(SampleBuffer::new(cap, spec));
        }
        if let Some(b) = buf.as_mut() {
            b.copy_interleaved_ref(decoded);
            samples.extend_from_slice(b.samples());
        }
        if samples.len() > MAX_FRAMES.saturating_mul(channels.max(1)) {
            return Err(format!("{}: longer than 10 minutes", path.display()));
        }
    }
    if format_name == "AIFF" {
        if let Some(n) = aiff_frame_count(path) {
            samples.truncate((n as usize).saturating_mul(channels.max(1)));
        }
    }
    if channels == 0 || sample_rate == 0 || samples.is_empty() {
        return Err(format!("{}: no audio in the file", path.display()));
    }
    Ok(WavAudio { samples, channels, sample_rate, clm: None })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 16-bit big-endian AIFF file with `frames` samples of `f(i)` per channel.
    pub(crate) fn aiff_bytes(channels: u16, rate: u32, frames: usize, f: impl Fn(usize, usize) -> f32) -> Vec<u8> {
        let mut ssnd = vec![0u8; 8];
        for i in 0..frames {
            for c in 0..channels as usize {
                let v = (f(i, c).clamp(-1.0, 1.0) * 32767.0) as i16;
                ssnd.extend_from_slice(&v.to_be_bytes());
            }
        }
        let mut comm = Vec::new();
        comm.extend_from_slice(&channels.to_be_bytes());
        comm.extend_from_slice(&(frames as u32).to_be_bytes());
        comm.extend_from_slice(&16u16.to_be_bytes());
        comm.extend_from_slice(&ieee_extended(rate as f64));
        let mut body = b"AIFF".to_vec();
        for (id, data) in [(b"COMM", &comm), (b"SSND", &ssnd)] {
            body.extend_from_slice(id);
            body.extend_from_slice(&(data.len() as u32).to_be_bytes());
            body.extend_from_slice(data);
        }
        let mut out = b"FORM".to_vec();
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }

    /// 80-bit IEEE extended float, as AIFF stores the sample rate.
    fn ieee_extended(v: f64) -> [u8; 10] {
        let mut out = [0u8; 10];
        if v <= 0.0 {
            return out;
        }
        let exp = v.log2().floor() as i32;
        let mant = (v / 2f64.powi(exp) * (1u64 << 63) as f64) as u64;
        out[..2].copy_from_slice(&((exp + 16383) as u16).to_be_bytes());
        out[2..].copy_from_slice(&mant.to_be_bytes());
        out
    }

    #[test]
    fn aiff_decodes_to_the_same_samples() {
        let dir = std::env::temp_dir().join(format!("schachtel_audio_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tone.aif");
        let f = |i: usize, c: usize| (i as f32 * 0.01).sin() * if c == 0 { 0.5 } else { -0.25 };
        std::fs::write(&path, aiff_bytes(2, 44_100, 1000, f)).unwrap();
        assert!(has_audio_extension(&path));
        let a = read(&path).unwrap();
        assert_eq!((a.channels, a.sample_rate, a.frames()), (2, 44_100, 1000));
        assert_eq!(probe(&path).unwrap(), (2, 44_100, 1000));
        for i in [0usize, 17, 500, 999] {
            for c in 0..2 {
                assert!((a.samples[i * 2 + c] - f(i, c)).abs() < 1e-3, "sample {i} ch {c}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn junk_and_unknown_formats_are_errors_not_panics() {
        let dir = std::env::temp_dir().join(format!("schachtel_audio_junk_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let junk = dir.join("junk.flac");
        std::fs::write(&junk, b"fLaC\0\0\0\x22garbage").unwrap();
        assert!(read(&junk).is_err());
        let txt = dir.join("notes.txt");
        std::fs::write(&txt, b"hello world").unwrap();
        assert!(read(&txt).unwrap_err().contains("not an audio file"));
        let cut = dir.join("cut.aif");
        let full = aiff_bytes(1, 48_000, 400, |i, _| (i as f32 * 0.1).sin());
        std::fs::write(&cut, &full[..60]).unwrap();
        let _ = read(&cut); // error or a short read, never a panic
        let _ = std::fs::remove_dir_all(&dir);
    }
}
