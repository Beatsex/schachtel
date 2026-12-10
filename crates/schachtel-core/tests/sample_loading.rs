//! The sample loader's errors: formats we don't decode get a typed "unsupported format" error
//! naming the format, and truncated or mislabelled files fail with an error instead of panicking.

use std::path::PathBuf;

use schachtel_core::tables::{load_sample_wav, probe_wav, sniff_audio_format, SampleError};

fn tmp(name: &str, bytes: &[u8]) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("schachtel-sample-loading-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, bytes).unwrap();
    p
}

/// A valid 16-bit mono WAV with `n` samples of a ramp.
fn wav(n: usize) -> Vec<u8> {
    let data_len = (n * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes()); // PCM
    b.extend_from_slice(&1u16.to_le_bytes()); // mono
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&96_000u32.to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for i in 0..n {
        b.extend_from_slice(&((i as i16).wrapping_mul(64)).to_le_bytes());
    }
    b
}

const AIFF: &[u8] = b"FORM\0\0\0\x2eAIFFCOMM\0\0\0\x12\0\x01\0\0\0\x10\0\x10\x40\x0e\xbb\x80\0\0\0\0\0\0";
const FLAC: &[u8] = b"fLaC\0\0\0\x22\x10\0\x10\0\0\0\0\0\0\0\x0b\xb8\x01\x70\0\0\0\0\0\0\0\0";
const MP3: &[u8] = b"ID3\x03\0\0\0\0\0\x21\0\0\0\0\0\0\0\0\0\0";
const OGG: &[u8] = b"OggS\0\x02\0\0\0\0\0\0\0\0\x01\x02\x03\x04\0\0\0\0";

#[test]
fn other_audio_formats_are_named() {
    assert_eq!(sniff_audio_format(&wav(4)), Some("WAV"));
    assert_eq!(sniff_audio_format(AIFF), Some("AIFF"));
    assert_eq!(sniff_audio_format(FLAC), Some("FLAC"));
    assert_eq!(sniff_audio_format(MP3), Some("MP3"));
    assert_eq!(sniff_audio_format(&[0xFF, 0xFB, 0x90, 0x00]), Some("MP3"));
    assert_eq!(sniff_audio_format(OGG), Some("Ogg"));
    assert_eq!(sniff_audio_format(b"\0\0\0\x20ftypM4A \0\0\0\0"), Some("MP4/M4A"));
    assert_eq!(sniff_audio_format(b"hello"), None);
    assert_eq!(sniff_audio_format(&[]), None);
}

#[test]
fn unsupported_formats_get_a_typed_error_even_with_a_wav_name() {
    for (name, bytes, format) in [
        ("song.m4a", b"\0\0\0\x20ftypM4A \0\0\0\0".as_slice(), "MP4/M4A"),
        // Mislabelled: the name says WAV, the bytes don't.
        ("renamed.wav", b"\0\0\0\x20ftypM4A \0\0\0\0".as_slice(), "MP4/M4A"),
        ("notes.wav", b"just some text".as_slice(), "unknown"),
    ] {
        let p = tmp(name, bytes);
        for err in [probe_wav(&p).unwrap_err(), load_sample_wav(&p).unwrap_err()] {
            match &err {
                SampleError::UnsupportedFormat { format: f, .. } => assert_eq!(*f, format, "{name}"),
                e => panic!("{name}: expected UnsupportedFormat, got {e:?}"),
            }
            let text = err.to_string();
            assert!(text.contains("please use WAV, AIFF, FLAC"), "{name}: {text}");
            assert!(text.contains(name), "{name}: message names the file: {text}");
        }
    }
}

#[test]
fn broken_aiff_flac_mp3_and_ogg_fail_without_panicking() {
    // Headers only, no audio: decoded formats, but unreadable.
    for (name, bytes) in [("loop.aif", AIFF), ("loop.flac", FLAC), ("x.mp3", MP3), ("x.ogg", OGG), ("r.wav", AIFF)] {
        let p = tmp(name, bytes);
        match load_sample_wav(&p) {
            Err(SampleError::Unreadable { .. }) => {}
            other => panic!("{name}: expected Unreadable, got {other:?}"),
        }
    }
}

#[test]
fn truncated_and_broken_wavs_fail_without_panicking() {
    let full = wav(256);
    // Every prefix of a valid WAV, plus a header that claims more data than the file has.
    for cut in [0, 3, 4, 11, 12, 20, 36, 43, 44, 100, full.len() - 1] {
        let p = tmp(&format!("cut{cut}.wav"), &full[..cut]);
        let probe = probe_wav(&p);
        let load = load_sample_wav(&p);
        if cut < 12 {
            assert!(matches!(probe, Err(SampleError::UnsupportedFormat { .. })), "cut {cut}: {probe:?}");
        }
        // The editor checks dropped files with `probe_wav` only, so it must catch a cut-off body
        // too, or the drop fails later on the worker with no message.
        assert!(probe.is_err(), "cut {cut}: probe must refuse a truncated file: {probe:?}");
        assert!(load.is_err(), "cut {cut} must not load");
        if let Err(e) = load {
            assert!(!e.to_string().is_empty());
        }
    }
    let p = std::env::temp_dir().join("schachtel-no-such-dir").join("none.wav");
    assert!(matches!(load_sample_wav(&p), Err(SampleError::Unreadable { .. })));
}

#[test]
fn valid_wavs_load_as_before() {
    let p = tmp("ok.wav", &wav(256));
    assert_eq!(probe_wav(&p).unwrap(), (1, 48_000, 256));
    let s = load_sample_wav(&p).unwrap();
    assert_eq!(s.len(), 256);
}

/// MSB-first bit writer for the FLAC encoder below.
#[derive(Default)]
struct Bits {
    out: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Bits {
    fn put(&mut self, v: u64, bits: u32) {
        for i in (0..bits).rev() {
            self.acc = (self.acc << 1) | ((v >> i) & 1);
            self.n += 1;
            if self.n == 8 {
                self.out.push(self.acc as u8);
                self.acc = 0;
                self.n = 0;
            }
        }
    }
    fn align(&mut self) {
        while self.n != 0 {
            self.put(0, 1);
        }
    }
}

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |mut c, &x| {
        c ^= x;
        for _ in 0..8 {
            c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
        }
        c
    })
}

fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |mut c, &x| {
        c ^= (x as u16) << 8;
        for _ in 0..8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
        }
        c
    })
}

/// A minimal FLAC file (fixed block size, verbatim subframes, no MD5) of interleaved integer
/// `frames` (`ch` channels, `bits` 16 or 24) at 48 kHz. Written here so the test needs no binary
/// fixture.
fn flac(frames: &[i32], ch: usize, bits: u32) -> Vec<u8> {
    const BLOCK: usize = 1024;
    let total = frames.len() / ch;
    let mut b = Bits::default();
    b.out.extend_from_slice(b"fLaC");
    b.put(1, 1); // last metadata block
    b.put(0, 7); // STREAMINFO
    b.put(34, 24);
    b.put(BLOCK as u64, 16);
    b.put(BLOCK as u64, 16);
    b.put(0, 24);
    b.put(0, 24);
    b.put(48_000, 20);
    b.put(ch as u64 - 1, 3);
    b.put(bits as u64 - 1, 5);
    b.put(total as u64, 36);
    b.put(0, 64);
    b.put(0, 64); // MD5 unknown
    for (num, start) in (0..total).step_by(BLOCK).enumerate() {
        let n = BLOCK.min(total - start);
        let mut f = Bits::default();
        f.put(0b11_1111_1111_1110, 14);
        f.put(0, 1);
        f.put(0, 1); // fixed block size
        f.put(0b0111, 4); // 16-bit block size at header end
        f.put(0, 4); // sample rate from STREAMINFO
        f.put(ch as u64 - 1, 4); // independent channels
        f.put(if bits == 16 { 0b100 } else { 0b110 }, 3);
        f.put(0, 1);
        assert!(num < 128);
        f.put(num as u64, 8); // frame number, 1-byte UTF-8
        f.put(n as u64 - 1, 16);
        let c = crc8(&f.out);
        f.put(c as u64, 8);
        for c in 0..ch {
            f.put(0, 1);
            f.put(1, 6); // verbatim
            f.put(0, 1);
            for i in 0..n {
                f.put(frames[(start + i) * ch + c] as u32 as u64 & ((1 << bits) - 1), bits);
            }
        }
        f.align();
        let c = crc16(&f.out);
        f.put(c as u64, 16);
        b.out.extend_from_slice(&f.out);
    }
    b.out
}

/// The same integer frames as a PCM WAV.
fn wav_pcm(frames: &[i32], ch: usize, bits: u32) -> Vec<u8> {
    let bytes = bits as usize / 8;
    let data_len = (frames.len() * bytes) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&(ch as u16).to_le_bytes());
    b.extend_from_slice(&48_000u32.to_le_bytes());
    b.extend_from_slice(&(48_000 * (ch * bytes) as u32).to_le_bytes());
    b.extend_from_slice(&((ch * bytes) as u16).to_le_bytes());
    b.extend_from_slice(&(bits as u16).to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for &s in frames {
        b.extend_from_slice(&s.to_le_bytes()[..bytes]);
    }
    b
}

#[test]
fn flac_decodes_like_the_same_wav() {
    for (ch, bits) in [(1, 16), (2, 16), (1, 24), (2, 24)] {
        let total = 3000; // three blocks, the last one short
        let peak = (1i32 << (bits - 1)) - 1;
        let frames: Vec<i32> = (0..total * ch)
            .map(|i| {
                let (t, c) = ((i / ch) as f64, (i % ch) as f64);
                ((t * 0.013 + c).sin() * 0.9 * peak as f64) as i32
            })
            .collect();
        let name = format!("{ch}ch{bits}");
        let fp = tmp(&format!("{name}.flac"), &flac(&frames, ch, bits));
        let wp = tmp(&format!("{name}.wav"), &wav_pcm(&frames, ch, bits));
        assert_eq!(sniff_audio_format(&std::fs::read(&fp).unwrap()), Some("FLAC"));
        assert_eq!(probe_wav(&fp).unwrap(), (ch as u16, 48_000, total as u32), "{name}");
        let f = load_sample_wav(&fp).unwrap_or_else(|e| panic!("{name}: {e}"));
        let w = load_sample_wav(&wp).unwrap();
        assert_eq!((f.len(), f.channels(), f.rate()), (w.len(), w.channels(), w.rate()), "{name}");
        for c in 0..ch {
            let (a, b) = (f.guarded(c), w.guarded(c));
            let worst = a.iter().zip(b).map(|(x, y)| (x - y).abs()).fold(0.0f32, f32::max);
            // Both decoders scale integers by 2^-(bits-1); allow one f32 rounding step.
            assert!(worst <= 1e-6, "{name} ch{c}: differs by {worst}");
        }
        // Every cut of the file fails or loads what is left, never panics.
        let bytes = flac(&frames, ch, bits);
        for cut in [5, 42, 60, bytes.len() / 2, bytes.len() - 1] {
            let p = tmp(&format!("{name}-cut{cut}.flac"), &bytes[..cut]);
            let load = load_sample_wav(&p);
            let _ = probe_wav(&p);
            if cut <= 42 {
                // Inside the header: no audio at all.
                assert!(matches!(load, Err(SampleError::Unreadable { .. })), "{name} cut {cut}: {load:?}");
            }
        }
    }
}
