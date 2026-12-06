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
