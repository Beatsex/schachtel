//! schachtel standalone (nih-plug's standalone wrapper). Run with `--help` for the audio/MIDI
//! backend and device options.

use nih_plug::prelude::*;
use schachtel_plugin::Schachtel;

fn main() {
    nih_export_standalone::<Schachtel>();
}
