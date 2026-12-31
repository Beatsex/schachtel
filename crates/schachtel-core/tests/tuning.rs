//! Microtuning and the A4 reference: loaded off the audio thread, applied per note, 12-TET at
//! 440 Hz unchanged.

use schachtel_core::{Pid, Synth, TuningSource};

const SR: f32 = 48_000.0;

/// Pitch of note 60 in Hz, from rising zero crossings over one second after a short settle.
fn pitch_of_c4(setup: impl FnOnce(&mut Synth)) -> f32 {
    let mut s = Synth::new();
    s.prepare(SR, 512);
    setup(&mut s);
    s.queue_midi(0, [0x90, 60, 100]);
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let mut all = Vec::new();
    for _ in 0..(SR as usize / 512 + 40) {
        s.process(&mut l, &mut r);
        all.extend_from_slice(&l);
    }
    let tail = &all[SR as usize / 5..];
    let rising = tail.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
    rising as f32 * SR / tail.len() as f32
}

const TET12: &str = "12 tone equal temperament\n12\n100.0\n200.0\n300.0\n400.0\n500.0\n600.0\n700.0\n800.0\n900.0\n1000.0\n1100.0\n2/1\n";

#[test]
fn default_is_12_tet_at_440() {
    let hz = pitch_of_c4(|_| {});
    assert!((hz - 261.63).abs() < 1.5, "{hz}");
}

#[test]
fn a4_reference_shifts_every_note() {
    let hz = pitch_of_c4(|s| s.set_param(Pid::TuneA4, 432.0));
    assert!((hz - 261.63 * 432.0 / 440.0).abs() < 1.5, "{hz}");
}

#[test]
fn scala_tuning_loads_off_thread_and_retunes() {
    let hz = pitch_of_c4(|s| {
        // The reference note 60 is 300 Hz.
        let kbm = "12\n0\n127\n60\n60\n300.0\n12\n0\n1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n";
        let src = TuningSource { name: "t".into(), scl: TET12.into(), kbm: kbm.into() };
        s.table_loader().load_tuning_blocking(Some(src)).unwrap();
        s.install_pending_tables();
    });
    assert!((hz - 300.0).abs() < 1.5, "{hz}");
}

#[test]
fn a_bad_scale_is_an_error() {
    let s = Synth::new();
    let bad = TuningSource { name: "x".into(), scl: "nonsense".into(), kbm: String::new() };
    assert!(s.table_loader().load_tuning_blocking(Some(bad)).is_err());
}

#[test]
fn blob_round_trips_and_is_left_out_when_unused() {
    use schachtel_core::{Patch, PatchBlobs};
    let mut patch = Patch::default();
    let plain = serde_json::to_string(&patch.blobs).unwrap();
    assert!(!plain.contains("tuning"), "{plain}");
    patch.blobs.tuning = Some(TuningSource { name: "edo.scl".into(), scl: TET12.into(), kbm: String::new() });
    let json = patch.to_json();
    assert!(json.contains("edo.scl") && !json.contains("\"kbm\""), "{json}");
    let back = Patch::from_json(&json).unwrap();
    assert_eq!(back.blobs.tuning, patch.blobs.tuning);
    // A file from before Wave 7 has no tuning: 12-TET.
    let old: PatchBlobs = serde_json::from_str("{}").unwrap();
    assert!(old.tuning.is_none());
}
