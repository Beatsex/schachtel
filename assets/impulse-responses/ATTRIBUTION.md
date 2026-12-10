# Factory impulse responses

Files here ship with the Convolve module. Source, author, licence and our changes per file are
listed in `docs/LICENSES.md` ("Factory impulse responses"). Only CC0, CC BY 4.0 and CC BY-SA 4.0
files belong here.

## hr2-*.flac (CC BY-SA 4.0)
Room impulse responses from the HybridReverb2 database, "music" set, playback front.
(c) Institute of Communication Acoustics, Ruhr-Universitaet Bochum (Christian Borss; relicensed by
Rainer Martin). Source: https://github.com/jpcima/HybridReverb2-impulse-response-database.
Changes: the four mono paths per position packed into one 4-channel FLAC (LL, LR, RL, RR); the church
cut to 4 s with a 0.5 s fade-out. These versions are CC BY-SA 4.0 as well. Licence text:
`LICENSE-CC-BY-SA-4.0.txt`.

## dragonfly-*.flac (CC0, our own renders)
Rendered by feeding a unit impulse through Dragonfly Plate Reverb (Michael Willis, Rob van den Berg,
GPL-3.0-or-later; DSP from Freeverb3). Only the rendered audio ships, no Dragonfly code. Harness:
`dragonfly_render_harness.cpp` (wet 100 %, dry 0 %). Settings: bright = "Bright Plate" at RT60 1.2 s,
clear = "Clear Plate" 2.0 s, dark = "Dark Plate" 3.2 s, tank-wide = "Phat Tank" 2.5 s; 48 kHz stereo,
peak-normalised, 0.3 s fade-out. Licence: CC0 1.0 (https://creativecommons.org/publicdomain/zero/1.0/),
like the factory presets. The renders are the plugin's output, not its code; credit to Dragonfly Reverb
is given as a courtesy.
