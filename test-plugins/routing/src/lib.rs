//! Independent routing fixture: auxiliary buses precede main buses in VST3; CLAP requires main
//! buses first. Main buses take portable CLAP and VST3 layouts, on the CLAP side through port
//! configurations or configurable ports. Three event inputs feed one event output: notes from
//! input port `p` of the first two leave transposed up by 12 × (p + 1) semitones with controller
//! `KEY_CONTROLLER` carrying the input key, and system exclusive messages are echoed, as on the
//! CLAP side are song position, clock, start, continue and stop, which reach its two MIDI ports,
//! and the sustain and sostenuto pedals (controllers 64 and 66).
//! `FLOOD` makes the fixture exceed any block's event budget, and `OVERSIZED` is echoed declaring
//! 4 GiB of bytes. A note off on `LATE_KEY` leaves at the block's length, past its last frame, and
//! the CLAP side also reports the note's end. On the CLAP side, `MALFORMED` makes the fixture send
//! a note on and a parameter value whose headers give only the header's size, `FAIL` fails the
//! block that brings it before the fixture takes its edits, and a third parameter's range is the
//! whole real line, and a fourth counts the host's reads of the gain's value. CLAP enables these
//! faults only in the `routing-faults` bundle, where restoring a state whose gain is `PORTS_GAIN`
//! also adds a second note output port, as a plugin whose ports depend on its state does. In
//! every CLAP bundle, restoring a state whose gain is `RENAME_GAIN` renames the main audio ports
//! and the first note input, as a plugin may while active. The `routing-fixed-ports` bundle has
//! no CLAP audio port activation, and the `routing-untyped` bundle leaves its mono and stereo CLAP
//! audio ports untyped and refuses to activate or deactivate any port. The `routing-counts` bundle reports `u32::MAX` CLAP
//! parameters, note outputs and audio port configurations. The `routing-restart-on-activate`
//! bundle reports changed CLAP parameter values and asks to be restarted each time it activates.
//! The `routing-note-effect` bundle declares the CLAP `note-effect` feature instead of
//! `audio-effect` and has no audio ports. The `routing-latency` bundle reports a CLAP latency of
//! `LATENCY` samples, twice that below half gain and none at zero gain, without delaying its
//! audio. The `routing-mpe` bundle's second CLAP note input takes CLAP notes as well as MIDI
//! with MPE; the CLAP notes it takes leave as they came, like those on `EXPRESSION_PORT`.
//! Notes and their expressions on `EXPRESSION_PORT` leave unchanged: CLAP note and note
//! expression events, and VST3 notes, poly pressure and note expression values.
//! The VST3 processor and controller are separate COM objects. Preparation requires a two-way
//! connection handshake; the controller reads the processor's gain-point counter through messages.
//! The `routing-strict` VST3 bundle's controller takes every `setParamNormalized` value but
//! answers `kResultFalse`, as some commercial plugins do, and counts the writes to its bypass
//! parameter in a read-only parameter. The `routing-no-controller` VST3 bundle's component names
//! no controller class and activates unconnected. The `routing-ramps` VST3 bundle's gain moves
//! linearly between the points of its queue, as VST3 lets a plugin. The `routing-key` VST3 bundle's
//! key input takes the main buses' arrangement each time that changes, answering `kResultFalse`,
//! and its own mono only when asked again. Restoring a VST3 state whose gain is 0.375
//! makes the controller's next read of the gain wait for a block that brings a gain point; blocks
//! without one output -1 meanwhile.
mod clap;
mod errors;
#[path = "../../module_stem.rs"]
mod module_stem;
mod vst;
#[path = "../../vst3_enums.rs"]
mod vst3_enums;

const KEY_CONTROLLER: u8 = 20;
const SUSTAIN: u8 = 64;
const SOSTENUTO: u8 = 66;
const LATE_KEY: u8 = 0;
const FLOOD: [u8; 4] = [0xF0, 0x7D, 0x7F, 0xF7];
const FLOOD_EVENTS: usize = 5000;
const MALFORMED: [u8; 4] = [0xF0, 0x7D, 0x7C, 0xF7];
const OVERSIZED: [u8; 4] = [0xF0, 0x7D, 0x7E, 0xF7];
const FAIL: [u8; 4] = [0xF0, 0x7D, 0x7B, 0xF7];
const EVENT_INPUTS: u32 = 3;
/// The CLAP plugin's inputs: the VST3 plugin's, and one that takes MIDI 2.0 only.
const CLAP_EVENT_INPUTS: u32 = EVENT_INPUTS + 1;
const EXPRESSION_PORT: usize = 2;
const LATENCY: u32 = 100;
const PORTS_GAIN: f64 = 0.125;
const RENAME_GAIN: f64 = 0.625;

fn transpose(port: usize, key: u8) -> u8 {
    (usize::from(key) + 12 * (port + 1)).min(127) as u8
}

/// One frame's sample of `channel` on an output. An inactive output is silent. The auxiliary
/// output carries the main input's first channel on its first channel and the key on the others.
/// A main output carries the main input, scaled by the gain and ducked by the key unless bypassed.
/// `main` reads a channel of the main input and `key` is the key input's first channel, both at
/// the frame, and `values` are the frame's gain and bypass.
fn output_sample(
    active: bool,
    auxiliary: bool,
    channel: usize,
    main: impl Fn(usize) -> f64,
    key: f64,
    [gain, bypass]: [f64; 2],
) -> f64 {
    if !active {
        0.0
    } else if auxiliary {
        if channel == 0 { main(0) } else { key }
    } else if bypass >= 0.5 {
        main(channel)
    } else {
        main(channel) * gain * (1.0 - key.abs().min(1.0))
    }
}

/// Per-frame values of the fixture's two parameters, starting at `initial`. Each point sets its
/// parameter from its frame on; later points at one frame win. One pass over the block.
fn frame_values(
    initial: [f64; 2],
    frames: usize,
    points: impl IntoIterator<Item = (usize, usize, f64)>,
) -> Vec<[f64; 2]> {
    let mut changes = vec![[None; 2]; frames];
    for (frame, id, value) in points {
        if let Some(change) = changes.get_mut(frame) {
            change[id] = Some(value);
        }
    }
    let mut current = initial;
    changes
        .into_iter()
        .map(|change| {
            for (value, change) in current.iter_mut().zip(change) {
                if let Some(change) = change {
                    *value = change;
                }
            }
            current
        })
        .collect()
}
