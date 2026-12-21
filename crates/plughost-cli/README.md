# plughost-cli

[![crates.io](https://img.shields.io/crates/v/plughost-cli.svg)](https://crates.io/crates/plughost-cli)
[![CI](https://github.com/emulette/plughost/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/emulette/plughost/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/plughost-cli.svg)](https://github.com/emulette/plughost#license)

Check, edit, play, render and analyze VST3, CLAP and Audio Unit plugins from a terminal or an MCP
client, on macOS (Apple Silicon) and Windows x64. The `plughost` command is built on the
[plughost](https://crates.io/crates/plughost) library.

```sh
cargo install --locked plughost-cli
```

Needs Rust 1.92 or newer; there are no prebuilt binaries yet. Apple's AUDelay comes with macOS, so
these work on any Mac:

```sh
plughost check  au:6175667864656C796170706C
plughost edit   au:6175667864656C796170706C
plughost render au:6175667864656C796170706C in.wav out.wav
plughost run    au:6175667864656C796170706C --input in.wav
```

Any `.vst3`, `.clap` or `.component` bundle works in place of `au:<class ID>`; a `.component`
bundle need not be installed. Each plugin runs in a helper process, so a plugin that crashes or
hangs fails that item and the next item starts a new helper. `plughost <command> --help` lists
every option, and `plughost --version` prints the version.

With `--json`, each command prints one object with its `schema` and `stable`, whether it keeps to
that schema. The JSON Schema of each command's output, its result or its failure, is in the
crate's `schemas` folder, as `schemas/<command>.json`; `check`, which prints no object when it
cannot run, has its report's alone. A file describes the output of the release it comes with:
validate against the file of that release, since a later one may add what the rule below allows.

The output of `check`, `render`, `run`, `scan`, `list` and `params` is `stable`. Within its schema,
a release only adds fields, and values to the sets a field takes its values from, such as kinds,
statuses and outcomes: ignore the ones you do not know. Removing or renaming a field, changing a
field's type or what a value means takes a new schema, except for `check`'s item names (see
[check](#check)), and comes only in a release that changes
plughost-cli's minor version while it is 0.x, and its major version from 1.0 on. The other
commands' output, and that of the MCP session tools other than `params`, which prints what
`plughost params` does, is not `stable`: any release may change it.
Whitespace and the order of fields are not part of the format: parse the JSON rather than match
its text.

## check

```sh
plughost check <target> [--class <ID>] [--json] [--timeout <seconds>] [--state <file>] [--strict]
               [--compare <target>]... [--compare-state <file>]...
```

Runs each class of the target through its format's own API:

| Item | What it checks |
|---|---|
| `load` | The plugin loads |
| `process` | Processing at 44.1, 48, 88.2, 96, 176.4 and 192 kHz |
| `latency` | The reported latency and tail, and a latency change reported while processing |
| `rate changes` | Prepared at 48, then 96, then 44.1 kHz with no reset between, processing a quarter second at each, as a chain prepares it again |
| `state (project)`, `state (preset)` | State saved and restored into a new instance |
| `state file` | With `--state`: a state file an earlier build saved |
| `corrupt state` | The saved state, emptied, cut in half and with bytes flipped, restored into new instances |
| `reset` | Reset leaves no audio above the plugin's idle output |
| `determinism` | The same input rendered twice, each after a reset, comes out the same in every bit |
| `host bypass` | The host bypass |
| `bypass persistence` | The plugin's own bypass, on, saved in its state and restored into a new instance |
| `block sizes` | The same input in blocks of 1024, of 64, of a size that changes every block and of sizes from 1 to 512 frames |
| `block automation` | The block sizes of `block sizes`, with a parameter changed within blocks |
| `process status` | A CLAP plugin keeps to the process status it returns |
| `output` | Output level, DC offset and noise after the tail |
| `parameters` | Every automatable parameter that is not read-only, hidden, a bypass or a program change reads back what was written, a continuous one within half a step of 7 bits (1/254); a stepped one is written on a step whose text differs from its current value's and read back by its text |
| `editor` | Opened and closed 5 times without taking the focus; when it takes host sizes, asked for a tiny and a huge size to see that it reports the size it took, then asked for the size it opened at before it closes |
| `compare` | With `--compare`: the latency and output of another build of the plugin, as a rule in another format, from the same state and with the same input |

- **editor** warns when the editor reports another size than it took for the tiny or the huge
  size, which hosts do not ask for. It is skipped for a class without an editor, or without
  a display or an interactive desktop.
- **state (project)** and **state (preset)** are skipped for a plugin that saves no state of that
  kind.
- **corrupt state** passes if the plugin rejects the broken state with an error, or restores it
  and keeps processing; it fails on a crash, a hang, or NaN or infinite output. An Audio Unit may
  take a broken state without a refusal, and a version 3 unit cannot report one, so after a state
  it took, it fails when a writable parameter that had a value in its range is left without one.
  It is skipped for a plugin that saves no project state, or whose state holds nothing check can
  break: an Audio Unit state whose property list nests more than 128 arrays and dictionaries, or
  holds more than 1,048,576 values or 128 MiB of data and strings, is not broken.
- **rate changes** fails on NaN or infinite output, and warns when the latency or tail the plugin
  reports at a rate it changed to is not what a fresh instance reports at that rate, as from a
  plugin that keeps what it worked out for the rate before. A chain prepares a CLAP plugin, and a
  plugin that saves no state, again on the same instance, and other plugins on a fresh instance
  restored from the state before, so for those the item checks a restore at each rate. A plugin
  checked by the events it outputs has only its latency and tail compared.
- **host bypass** is skipped for instruments, which have no main input, and passes without
  comparing for a plugin whose input and output have different channel counts.
- **determinism** warns when the two renders differ in any bit, as from unseeded random numbers,
  the clock, or modulation such as an LFO whose phase reset leaves running: a reset asks the plugin
  to start processing over (CLAP's names oscillators, envelopes and LFOs; a VST3 plugin is
  deactivated and activated again). A plugin with deliberate noise, such as an analog emulation or
  dither, warns too. A first render after a reset, the first audio since the plugin started
  processing, is left out of the comparison. The renders remove the latency and render no tail, so
  both are as long as the input. It is skipped when `reset` failed.
- **bypass persistence** fails when the new instance is not bypassed, as a session saved with the
  plugin bypassed would open with it playing. It runs on instruments and effects alike, through
  the VST3 or CLAP bypass parameter, and is skipped for a plugin without one, for one that saves
  no project state, and for Audio Units, whose state does not hold their bypass.
- **block sizes** warns when the outputs differ from blocks of 1024 by more than 2^-12 (-72 dB)
  of their peak, what float rounding amplified by a recursive path can make; NaN or infinite
  output fails.
- **block automation** changes the first automatable parameter, continuous ones first, twice
  within blocks, at the same frames for every block size. It warns and fails as `block sizes`
  does, here for output that depends on where a change falls in its block, as from a plugin that
  takes a change from the start of its block or smooths it once a block. It is skipped for a class
  without an automatable parameter, and when `block sizes` warned, as the output then depends on
  the block sizes without a change.
- **process status** renders a second of sound and a second of silence after it (for an
  instrument or a plugin checked by its events, a note held one second), and fails when a CLAP
  plugin changed its output by more than -96 dBFS after it returned `CLAP_PROCESS_SLEEP` in a
  block with no events and the input as it was, with no edit or request of its own waking it between blocks, or returned `CLAP_PROCESS_TAIL` without the tail extension. The host
  processes on whatever the status says. It is skipped for other formats, which have no process
  status.
- **output** fails a peak at +24 dBFS or above. It warns of a channel whose mean is 0.01 (-40 dBFS)
  or more away from zero, and of output in the second of silence after the reported tail louder
  than both 60 dB below its peak, where a tail measured as a reverb's RT60 ends, and -96 dBFS (not
  checked for an infinite tail or one over ten seconds).
- **compare** runs once for each `--compare` target, in their order, after the other items, each
  class in a new instance. Pairing classes by name or vendor would pair wrong ones, so each target to compare
  with names its class: a bundle with one class, or `au:<class ID>`; with `--compare`, the checked
  target must have one class too, chosen with `--class` where it has more. Both classes start from
  their default state, and the compared one takes the value of each parameter with the title of
  one of the checked class's; parameters without one, or with a title two share, are named in the
  detail. A class with a `--compare-state` file, which may be repeated, restores it instead, and
  a comparison where either class has one matches no values. Values that make the compared class
  report a latency change or ask for a restart take effect before the render, as the class is
  prepared again. Both render a second of tones, or for an
  instrument middle C, with their latency removed. It warns when the latencies differ, as an
  application that loads one format in place of the other would play it out of line, and when the
  outputs differ by more than 2^-12 of the checked class's peak, as `block sizes` allows; output
  that differs is a property of the builds, not a fault, so it does not fail. It warns, without
  rendering, when the classes take and give different audio, and is skipped when either class is
  checked by the events it outputs. It fails, naming the class compared with, when that class fails to
  load, process or render, as it would for the checked one. A target that does not scan to one
  class, a `--compare-state` file of neither class, and two files of one class are usage errors.
- **state file** restores the `--state` file into a new instance, saves that instance's state and
  restores it into another. It passes when the two have the same parameter values, within the
  rounding of a value kept in `f32` (1e-6), or where those differ, the same output. Use it to check that a new build restores old sessions. A file of
  another plugin is a usage error.

A plugin without audio buses, as a MIDI effect may be, and a MIDI effect without an audio input and
with at most one output, as an Audio Unit MIDI processor (`aumi`) has to tell its sample rate by,
plays middle C and is checked by the events it outputs, at the offsets it gives them: `process`
reports them, and `determinism`, `state` and `state file` compare them where other plugins compare
audio. `reset`, `host bypass`, `block sizes`, `block automation` and `output` are skipped.

A warning is past a limit that some correct plugins pass too, such as a plugin that updates once a
block, saturates asymmetrically or reports a wrong tail: it is reported and does not fail the
check. `--strict` counts warnings as failures in the exit code and `passed`; the items keep their
`"warning"` status.

By default a helper may take 10 seconds to process a block and 60 seconds for a control call such as
saving state, and a scan may go 30 seconds without progress; `--timeout` sets all of these. Loading
a plugin, restoring its state, opening its editor and preparing it again may take 5 minutes, which
`--timeout` does not change. The helper stays in the background and takes no focus, so a plugin that
waits for an answer to a dialog fails the scan.

Exit codes: 0 when no item failed (warnings included, unless `--strict`), 1 when an item failed,
as the `scan` item does for a bundle that exists but fails to scan, or, with `--strict`, warned, 2
when the command could not run (no such bundle or class, a `--state` file that cannot be read, or
no helper), which prints no report.

`--json` prints the report as one JSON object:

| Field | Value |
|---|---|
| `schema` | 2 |
| `stable` | `true`: the report keeps to the rule above |
| `target` | The target as given |
| `scan` | An item for finding the target's classes, named `scan` |
| `classes` | One object for each class checked, empty when the scan failed |
| `passed` | `true` when no item failed (or, with `--strict`, warned), as exit code 0 says |

Each class has `id` (its class ID), `format` (`"vst3"`, `"clap"` or `"audio-unit"`), `name`,
`vendor`, `version`, `kind`, `replaces` and `items`, in the order they ran. `kind` is `"effect"`,
`"instrument"`, `"midi-effect"` (a CLAP `note-effect` without `audio-effect`, or an Audio Unit MIDI
processor, `aumi`) or `"music-effect"` (a CLAP `audio-effect` that is also a `note-effect`, or an
Audio Unit music effect, `aumf`); a VST3 MIDI effect is an `"effect"`. `replaces` holds the
class IDs of the classes the class replaces, which a VST3 class lists in its module info or its
factory's compatibility class (`Compatibility`), naming earlier VST3 classes and VST2 plugins by
their VST3 class IDs; it is empty for other classes. Each
item has `name` (as in the table above), `sample_rate` (in Hz, on `process` items only), `status`
(`"passed"`, `"warning"`, `"failed"` or `"skipped"`) and `detail`, a text for people that any
release may word differently.

The report keeps to schema 2 as the stable output above does. Its item names are values: a
release may add, remove or rename an item, and says so in the changelog.

## edit

```sh
plughost edit <target> [--class <ID>] [--state <file>] [--seconds <n>] [--keep-in-front] [--json]
```

Opens the plugin's editor to look at and operate, with nothing playing and no audio device
opened. The plugin is prepared at 48 kHz, as in a host that is stopped, and processes no audio, so
meters and analyzers stay still; use `run` to hear the plugin.

| Option | Meaning | Default |
|---|---|---|
| `--class <ID>` | Class to open | the first class |
| `--state <file>` | State file to restore when it exists and save at the end, as `run` saves it | no state read or saved |
| `--seconds <n>` | Also end after this many seconds, at least 1 | |
| `--keep-in-front` | macOS: keep the editor and its plugin's windows in front of other apps' windows | |
| `--json` | Print what the edit did as JSON once it ends, with the lines for people on stderr | |

Closing the editor's window, Enter, or `--seconds` ends the command, and with `--state` saves the
plugin's state to the file. Input that ends without a line, as from a script or an agent that
opens the editor for someone, leaves the editor open until its window closes. The exit code is 0
when it ended so, and 2 when the command could not run, as for a plugin without an editor, without
a display, or whose helper failed.

What is edited lives in the helper alone until the end saves it. When the helper ends during the
edit, as when the plugin crashes, the edits are lost and no state is saved.

`--json` prints one object, schema 1 with `stable` `false`: `class`, `classes` (how many classes the
target has, of which the edit opened the first; 1 with `--class`), `restored` (the state file restored, `null` without `--state` or when its file did not exist), `ended` (`window`, `enter` or
`seconds`) and `saved` (the state file written, `null` without `--state` or when the plugin saves
no state). A failure prints an `error` object, as the other commands do.

## run

```sh
plughost run <target> [options]
plughost run --chain <chain.json> [--folder <dir>]... [--cache <file>] [options]
```

Plays the plugin through the default output device, which must take 32-bit float samples, with
its editor open. Effects process the `--input` WAV file, looped and converted to the device's
sample rate, or a tone without one; instruments play a note held one second of every two, unless
`--midi-input` plays them. The transport plays from bar 0 at `--tempo` in `--time-signature`, and
its position runs on when a WAV file loops.

The plugin processes every channel of `--layout`. The device plays the layout's first channels, as
many as it has, and silence on any channels past them, so a surround layout runs, and can be
measured, on a stereo device. A WAV file of fewer channels than the layout repeats its last
channel on the rest, and one of more feeds the layout its first channels; a tone sounds on every
channel.

| Option | Meaning | Default |
|---|---|---|
| `--class <ID>` | Class to play | the first class |
| `--input <file.wav>` | Input for an effect | a tone |
| `--state <file>` | State file to restore and save | `<class ID>.plughost-state` in the current directory |
| `--quantum <frames>` | Frames per callback asked of the device, from 1 to 8192, kept within the range of sizes the device takes when it gives one | 256 |
| `--layout <name>` | The plugin's main output layout, and an effect's input layout, by the names `render --layout` takes | `stereo` |
| `--no-editor` | Play without opening the editor | |
| `--keep-in-front` | macOS: keep the editor and its plugin's windows in front of other apps' windows, so an editor that stops drawing while covered draws on; not with `--no-editor` | |
| `--frames` | macOS: count how often the editor's window changes, in frames a second; needs screen recording permission for the terminal; not with `--no-editor` | |
| `--seconds <n>` | Also end the run after this many seconds, at least 1 | Enter ends it |
| `--tempo <BPM>` | Transport tempo | 120 |
| `--time-signature <N/D>` | Transport time signature | 4/4 |
| `--midi-input <port>` | MIDI input port that plays the plugin | |
| `--midi-output <port>` | MIDI output port the plugin's output events go to | |
| `--midi-learn` | Pass the MIDI controllers a VST3 plugin's MIDI mapping does not assign to its MIDI learn, as a player's from `--midi-input` | dropped |
| `--mpe` | Take the MPE of `--midi-input`'s messages as per-note expression where the plugin has it, as `render --mpe` does; needs `--midi-input` | off |
| `--track <name>` | Tell the plugin it plays on a track of this name: a CLAP plugin through `track-info`, a VST3 plugin through `IInfoListener`, an Audio Unit as its context name | told none |
| `--track-color <RRGGBB[AA]>` | The track's color, in hexadecimal; Audio Units are not told it; needs `--track` | none |
| `--track-kind <track \| return \| bus \| master>` | What the track is, which only CLAP plugins are told; needs `--track` | track |
| `--json` | Print what the run did as JSON when it ends; needs `--seconds` | |

**A chain definition.** `--chain` plays the one slot of a chain definition file, as `render --job`
reads one, in place of a target: its plugin, found in the scan cache as `plughost list` lists it,
takes its parameter values and its host bypass, and its state unless `--state` names a file that
exists; the default state file is not read in its place. The state is saved to the state file,
`--state` or the default, so the values stay in it. The definition's `layout` is not used:
`--layout` sets the layout. A definition of more slots is an error, and so is `--chain` with a
target or `--class`.

Enter, or `--seconds`, ends the run and saves the plugin's state to the state file, which the next
`run`, `edit --state` or `render --state` restores. A plugin that saves no state leaves no file.
With `--seconds`, input that ends without a line, as from a script, does not end the run. A helper that
crashes or stalls is replaced by a new one from the last snapshot while the device keeps playing;
this closes the editor, which ends `--frames` counting. When no new helper can take its place, as
when the plugin refuses the snapshot's state, the run ends with the last snapshot's state saved,
and the run fails.

**MIDI ports.** `--midi-input` names a MIDI input port, such as a keyboard's, and `--midi-output`
an output port, as the system names them; a name no port has is an error that lists the ports
there are. Messages from the input port reach the plugin's first event input in the quantum after
the one they arrived in, at the offset where they arrived, so they keep their spacing a quantum
late; when the device calls back late, those that arrived past a quantum's length go at its last
frame. The events the plugin outputs go to the output port a quantum after the quantum it produced
them in, at their offsets, never before and up to about a millisecond after, plus the system's sleep precision. Both ports carry channel messages
and song position, clock, start, continue and stop, the output port also a Universal MIDI Packet
of group 0 that translates to one such message; system exclusive messages, note expressions other
than pressure and other packets are left out. A port that leaves the system, as a device
unplugged does, is reported and the run plays on; when it comes back it is connected again and
reported: on macOS the same port, on Windows the first port of its name. Messages that come faster than the plugin or the output port takes
them are dropped, and their count is reported when the run ends. These reports are in `notes` too.

An output device that stops, as one unplugged does, ends the run like Enter, with the state saved,
and the run fails. So does a device that stops calling for audio for 2 seconds, whatever error it
reported, if any. Underruns and the device's other errors are reported and the run plays on. A
change of default output device ends the run on Windows, whose stream stays on the old device
until it is rebuilt, and is reported on macOS, whose stream follows the new device and plays on.
The exit code is 0 when the run ended by Enter or `--seconds`, 1 when the output device stopped or
stopped calling for audio or a helper could not be replaced, and 2 when the command could not run.

Every 5 seconds, and for the whole run when it ends, `run` reports, in milliseconds and as a share
of the quantum, how long the helper spent processing a quantum (mean, 99th and 99.9th percentiles,
and longest) and how long it took to complete one from its submission (mean and longest), how many
quanta were late, how many outputs the device missed, how often the helper fell a whole ring
behind, and the helper's CPU time as a share of one core, editor drawing included. The processing
time is the plugin's own: the time the helper spent on the quantum after copying its input in and
before publishing its output.
The completion time adds the time the helper took to wake up for the quantum, which varies with
the system's scheduling, so compare plugins and their versions by processing time. The percentiles
are of the quanta whose output the device played, within 1% of the times they stand for; the
means and the longest times count missed quanta too.

`--json` prints one JSON object on stdout when the run ends, and sends the lines above to stderr.
It does not read stdin, so `--seconds` alone ends the run, and a run without `--seconds` is a
usage error. The object has these fields:

| Field | Value |
|---|---|
| `schema` | 2, counted apart from `check`'s and `render`'s schemas |
| `stable` | `true`: the object keeps to the rule above |
| `target` | The target as given, or the `--chain` file |
| `class` | The class played, with the fields of a class in `check`'s report but `items` |
| `classes` | How many classes the target has, of which the run plays the first; 1 with `--class` or `--chain` |
| `state` | `path` (the state file), `restored` (`true` when the run started from it) and `saved` (`true` when the run saved the plugin's state to it) |
| `sample_rate` | The device's rate, which the plugin runs at, in Hz |
| `quantum` | Frames per callback of the device |
| `layout` | `--layout`, the plugin's main output layout and an effect's input layout |
| `device_channels` | The device's channels, which play the layout's first channels and silence on any past them |
| `latency` | The whole latency from the device's input to its output, in frames at `sample_rate`: the plugin's latency and the quanta the realtime endpoint holds before playing, so a plugin without latency has one quantum's |
| `tempo` | `--tempo` |
| `time_signature` | `--time-signature`, as `"<beats>/<note value>"` |
| `seconds` | `--seconds` |
| `editor` | `open` (`true` when the editor opened) and, when it did not, `detail`, a text for people; absent with `--no-editor` |
| `measurements` | What the run measured over its whole length, as below; absent when the chain was no longer playing |
| `recoveries` | Helpers replaced by new ones from the last snapshot |
| `xruns` | The device's underruns and overruns |
| `device_errors` | The device's errors after which it played on, as texts for people |
| `device_stopped` | The device's error that stopped it, or that it stopped calling for audio, as a text for people; absent when the device played to the end |
| `recovery_failed` | Why no new helper could replace one that crashed or stalled, which ended the run, as a text for people; absent when no replacement failed |
| `notes` | Other things the run told people, such as `--frames` counting that could not start |
| `passed` | `true` unless the device stopped or a helper could not be replaced, as exit code 0 says |

`measurements` has `seconds` (how long it measured), `quanta` (quanta the helper completed),
`processing` and `completion` (the times above), `late`, `missed` and `overflows` (quanta
completed late, outputs the device missed and times the helper fell a whole ring behind),
`dropped_events` (events dropped for want of room: the plugin's output, or the events on their
way to it or to the application) and `late_events` (output events
of missed outputs that a later callback delivered, a quantum or more late),
`helper_cpu_percent` (the helpers' CPU time in percent of one core) and, with `--frames` on
macOS, `editor_frames`: `per_second`, the changes of the editor's window a second, or `stopped`,
why their counting stopped. `processing` and `completion` each have `mean_ms` and `mean_percent`
(the mean time, in milliseconds and in percent of the quantum's duration; absent when no quantum
completed) and `longest_ms` and `longest_percent` (the longest, alike); `processing` also has
`p99_ms`, `p99_percent`, `p99_9_ms` and `p99_9_percent` (the 99th and 99.9th percentiles, alike;
absent when the device played no output). The lines for people round these numbers; the JSON does
not.

A failure that keeps the command from running, exit code 2, prints an object of `schema`,
`stable` and `error`, whose `message` is the text stderr shows too. A usage error, such as a
missing `--seconds`, prints only its text on stderr. Whitespace and the order of fields are not
part of the format.

## render

```sh
plughost render <target> <in.wav | song.mid> <out.wav> [options]
```

**WAV through an effect.** A WAV file of 8-, 16-, 24- or 32-bit integers or 32-bit floats is
rendered into another WAV file, which may be the input: it is replaced only once the render is
complete. The plugin's main input and output take the layout `--layout` names. Without it, a mono
or stereo file runs the plugin in stereo, a mono file feeding both input channels, and a file of
more channels runs it in the layout whose speakers its channel mask names or, when it names
none, the first layout with as many channels: `surround51` for six, `surround71` for eight. A
stereo file also feeds a `mono` plugin, mixed down; any other file whose channels the layout does
not have is an error. The output file has the layout's channels, and its channel mask names their
speakers; an ambisonic layout, or one with top middle or wide channels, names none. The output is
aligned with the input, with the plugin's latency removed, and the tail follows until the output
stays below -96 dBFS for a second, for at most 30 seconds. Integer formats round to the nearest
step, without dither, and clip at full scale. An output past 4 GiB is written as an RF64 file,
which `render` and `run --input` also read.

**MIDI through an instrument.** An input ending in `.mid` or `.midi` is a Standard MIDI File of
type 0 or 1. Its tracks play together: channel messages and complete system exclusive messages
reach the instrument on their own channels, timed by the file's tempo map (120 quarter notes a
minute until its first tempo; a version 2 Audio Unit takes system exclusive messages at the start
of each block), with a playing transport that carries the file's tempo, time signature and
position. The song lasts until its last track ends, and the tail follows as above.
The [REAPER script](https://github.com/emulette/plughost/blob/v0.5.2/scripts/reaper/render-midi.lua)
renders the same file in REAPER to compare the two; its tail lasts a set time, and REAPER starts
the instrument from its default preset.

**The instrument's output events.** With `--events <file>`, the events the instrument outputs on
its first event output, through the song, its latency and its tail, are written to a Standard MIDI
File of type 1 with the input's division: a first track of the input's tempos and time signatures,
then a track of the events; a plugin without an event output has the first track only. A
Universal MIDI Packet of group 0 is written as the MIDI 1.0 messages it translates to; events with
no MIDI 1.0 form are left out and counted (`events_left_out`). Each event
is beside the audio the instrument produced with it, at the tick nearest that sample: the latency
removed from the audio is removed from the events too, and an event it would put before the start
is at the first tick. The events end where processing ends: the file may hold events of
the last block the instrument processed past the end of the audio, and events it would produce
after the tail is cut at silence are not rendered. `--events` is for a MIDI input only, and must
name another file than the output; a WAV input with it is an error.

**MPE.** With `--mpe`, the MIDI file's MPE reaches the instrument as per-note expression where it
has it. A VST3 instrument with note expressions gets each note on a member channel of an MPE zone
with a note ID, and the channel's pitch bend, CC74 and channel pressure as the note expressions it
maps those gestures to, each note with its own, its own kinds of expression included, across the
range it gives them; a gesture it maps to none reaches it as MIDI, as without `--mpe`. A note's
bend is its channel's and its zone's manager channel's together. The lower zone has channels 2 to
16 until an MPE configuration message (RPN 6) sets the zones, with bend ranges of 48 semitones for
the member channels and 2 for the manager, which RPN 0 sets. A CLAP instrument whose note input
takes MIDI with MPE gets the notes as MIDI too, in one stream with the rest, instead of as CLAP
notes; one whose note input takes CLAP notes and not MIDI with MPE gets them with note IDs, and the
bend, CC74 and channel pressure as tuning, brightness and pressure expressions, each note with its
own. Other instruments play as without it. `--mpe` takes a MIDI input only, and a render job, which
plays its MIDI files as they are, refuses it.

| Option | Meaning | Default |
|---|---|---|
| `--class <ID>` | Class to render with | the first class |
| `--state <file>` | Restore this state file, as `run` saves it, before rendering | |
| `--sample-rate <Hz>` | Rate the plugin runs at, at least 1 | the input's rate; 44100 for MIDI |
| `--output-rate <Hz>` | Rate of the output file, at least 1 | the input's rate; the plugin's for MIDI |
| `--format <int8 \| int16 \| int24 \| int32 \| float32>` | Sample format of the output file | the input's; int24 for MIDI |
| `--events <file>` | With a MIDI input, also write the instrument's output events to this Standard MIDI File | |
| `--mpe` | With a MIDI input, take its MPE as per-note expression where the plugin has it, as above | off |
| `--track <name>` | Tell the plugin it plays on a track of this name: a CLAP plugin through `track-info`, a VST3 plugin through `IInfoListener`, an Audio Unit as its context name | told none |
| `--track-color <RRGGBB[AA]>` | The track's color, in hexadecimal; Audio Units are not told it; needs `--track` | none |
| `--track-kind <track \| return \| bus \| master>` | What the track is, which only CLAP plugins are told; needs `--track` | track |
| `--render-quality <0-127>` | The render quality of the chain's Audio Units, which a unit may trade against CPU; also with `--job`. VST3 and CLAP plugins have none | each unit's own |
| `--json` | Print what the render wrote as JSON | |
| `--layout <name>` | Main bus layout of the plugin: `mono`, `stereo`, `lcr`, `quad`, `surround50`, `surround51`, `surround70`, `surround71`, `surround512`, `surround514`, `surround712`, `surround714`, `surround916`, `ambisonics1` to `ambisonics4`, `surround716`, `surround702` (7.0.2 not for Audio Units) | by the input's channels; stereo for MIDI |

A missing state file, or one of another plugin, is an error. An instrument has no input to render
a WAV file through, and a MIDI input plays through an instrument alone: any other kind, a MIDI
effect included, refuses it. The exit code is 0 when the file was written and 2 when the command
could not run.

`--json` prints one JSON object on stdout in place of the lines for people:

| Field | Value |
|---|---|
| `schema` | 2, counted apart from `check`'s and `run`'s schemas |
| `stable` | `true`: the object keeps to the rule above |
| `target` | The target as given |
| `class` | The class rendered with, with the fields of a class in `check`'s report but `items` |
| `input`, `output` | The input and output files as given |
| `sample_rate` | The rate the plugin ran at, in Hz |
| `layout` | The plugin's main bus layout, named as `--layout` names it |
| `latency` | The plugin's latency removed from the output, in frames at `sample_rate` |
| `output_rate` | The output file's rate, in Hz |
| `format` | The output file's sample format, named as `--format` names it, or `"other"` for a format a later plughost library writes that this command has no name for |
| `frames` | Frames in the output file, at `output_rate` |
| `tail` | The frames of `frames` after the input or the song, at `output_rate` |
| `tail_cut` | `true` when the tail reached its maximum length before the output fell silent |
| `events` | The `--events` file as given, once written; absent without `--events` |
| `early_events` | The instrument's output events the latency put before the start of the output, which are at its first frame instead |
| `events_left_out` | The output events the `--events` file left out, having no form a Standard MIDI File holds: note expressions other than pressure, system messages other than song position, clock, start, continue and stop, and Universal MIDI Packets of groups other than 0, of system exclusive data split over several packets, or of MIDI 2.0 messages MIDI 1.0 lacks; 0 without `--events` |

A failure, exit code 2, prints an object of `schema`, `stable` and `error`, whose `message` is the
text stderr shows too; a usage error prints only its text on stderr. Whitespace and the order of
fields are not part of the format.

**A render job.** `plughost render --job <job.json> [--folder <dir>]... [--cache <file>] [--render-quality <0-127>]`
renders a chain of plugins as a JSON5 job file says, in place of the target, input and output.
It refuses a target, `--class`, `--state`, `--sample-rate`, `--output-rate`, `--format`,
`--layout`, `--events`, `--mpe` and the `--track` options. A job written by hand may have comments:

```json5
{
  schema: 2,
  // A chain definition file, relative to the job's folder, or the definition itself.
  chain: {schema: 1, slots: [
    {plugin: {format: "clap", class_id: "com.example.arpeggiator"}},
    {plugin: {format: "vst3", class_id: "565354..."}, parameters: [{title: "Cutoff", normalized: 0.4}]},
  ]},
  midi: "song.mid",          // and/or audio: "in.wav"
  automation: [{slot: 1, title: "Cutoff", value: 0.8, beat: 8}],  // or id, sample, modulation
  input_events: [            // played with the MIDI file's messages
    {beat: 0, kind: "note_on", key: 60, velocity: 0.8},  // channel, note_id and port optional
    {beat: 4, kind: "note_off", key: 60, velocity: 0},
    {sample: 0, kind: "ump", words: [0x40B00700, 0x80000000]},
  ],
  output: "out.wav",
  events: {file: "arp.mid", slot: 0},  // the arpeggiator's output events
  sample_rate: 48000,        // also output_rate, format, tail ("until_silence" or "reported"),
                             // max_tail_seconds and tempo
}
```

The chain's plugins are found by their IDs in the scan cache, as `plughost list` lists them, so
`plughost scan` the folders first. A slot restores its state, inline as base64 or in a file, then
takes its parameter values, by ID or title, and its host bypass. Each slot's first event output
plays the next slot, so a MIDI effect before an instrument plays it; slots take stereo main
buses where they have them, unless the definition gives its `layout`. Automation values are
normalized, at a sample of the chain's rate or a beat by the MIDI file's tempo map. A point with
`modulation`, an amount from -1 to 1, in place of `value` modulates a parameter that takes
modulation, as a CLAP plugin's may, by that much of its range until the parameter's next
modulation, and leaves its value as it is.

`input_events`, from schema 2, play into the chain's event input port `port` (0 by default) at
a `sample` or `beat`, as automation points are timed, after the MIDI file's messages at the same
time; the render lasts at least until the last of them. Each has a `kind`, and the fields of that
kind:

| `kind` | Fields |
| --- | --- |
| `note_on`, `note_off` | `key`, `velocity` from 0 to 1, and optional `channel` (0 by default) and `note_id` |
| `choke` | `key`, and optional `channel` and `note_id` |
| `expression` | `key`, `expression` (`"volume"`, `"pan"`, `"tuning"`, `"vibrato"`, `"expression"`, `"brightness"`, `"pressure"`, or a VST3 plugin's own expression type ID), `value` in the expression's range, and optional `channel` and `note_id` |
| `midi` | `bytes`: a MIDI 1.0 message of one to three bytes |
| `sysex` | `bytes`: a system exclusive message from its F0 to its F7 |
| `ump` | `words`: a Universal MIDI Packet of one to four 32-bit words |
| `note_parameter` | `id`, `key`, one of `value` (0 to 1) and `modulation` (-1 to 1), and optional `channel` and `note_id` |

A job of schema 1 is read as before. With
`--json` the object has `job`, `slots`, the classes of the chain's slots in order, `output`,
`sample_rate`, `latency`, `output_rate`, `format`, `frames`, `tail`, `tail_cut`, `events`,
`early_events` and `events_left_out`, as above; `output` and `events` are the paths the job names,
from the job file's folder.

## scan and list

```sh
plughost scan [--folder <dir>]... [--cache <file>] [--json]
plughost list [--folder <dir>]... [--cache <file>] [--json]
```

`scan` looks for VST3 and CLAP bundles, and `.component` bundles on macOS, in the platform's
standard VST3 and CLAP folders and those in `CLAP_PATH`, or in the `--folder`s given, and loads each
new or changed bundle in a helper to learn its classes; on macOS it also lists the Audio Units in
the system registry, which holds the installed ones. It keeps what it found in the scan cache,
`plughost/scan-cache.json` in the platform's cache folder (`%LOCALAPPDATA%` on Windows,
`~/Library/Caches` on macOS) or the `--cache` file, and an unchanged bundle is not loaded again. A
bundle that fails to scan twice in a row is skipped until it changes, and so is one whose scan stops
responding for 30 seconds, at once: such a plugin usually waits for someone to answer a dialog, as a
license check does. `check` loads it all the same. `list` lists the classes the cache and the
bundles' metadata name without loading any plugin code; a bundle whose classes are known only by
loading it is listed as not inspected until `scan` loads it.

The commands that take a bundle as their target scan it in a helper of their own, without the
scan cache. `check`'s helper stays in the background, and its scan fails when it goes 30 seconds,
or `--timeout`, without progress; the other commands' helper comes to the front, for someone to
answer a dialog the plugin shows, and they wait up to 24 hours for it. An `au:` target is looked
up in the system's Audio Unit registry, which fails as a scan does after 30 seconds, or `check`'s
`--timeout`, without progress.

`--json` prints one object: `schema` 1, counted apart from the other commands' schemas, and
`stable` `true`. `scan`'s has `cache`, the cache file, `bundles`, each with its
`path`, its `outcome` (`found`, `not_inspected`, `blocked`, `unsupported_architecture`,
`invalid_bundle`, `failed`, `crashed`, `timed_out`, `cancelled`, `skipped`, or `other`, for an
outcome a later plughost library has), a `detail` for a
failed or crashed one, its `failures` in a row, whether it is `excluded`, why later scans skip it
until it changes in `held` (`unresponsive` since its scan stopped responding, or `other`, for a
reason a later plughost library has; absent when it is not held), and its `classes`, and
`audio_units`, the registry's classes. `list`'s has `cache`, `plugins`, each with its bundle's
`path`, absent for a registered Audio Unit, and its `class`, and `not_inspected`, the bundles to
scan. A class has the fields of a class in `check`'s report but `items`.

Both exit with 0 once they have printed what they found, a bundle that failed to scan included:
`scan` reports its outcome, and `list` leaves it out. `scan` exits with 2 when it cannot run, as
when the cache cannot be read or written, and `list` when it does not know the cache folder, as
when the platform's cache folder is not known from the environment and no `--cache` is given;
`list` takes a cache it cannot read as empty: it lists the classes the bundles' metadata name, and
the other bundles as not inspected. `render --job` and `run --chain` take `--folder` and
`--cache` too, to find their plugins; other calls of `render` and `run` refuse them.

## params, state and preset

```sh
plughost params (<target> [--class <ID>] [--state <file>] | --chain <file> [--slot <index>]) [--get <parameter>]... [--set <parameter>=<value>]...
                [--compatible <class ID>:<parameter ID>]... [--json]
plughost state  (<target> [--class <ID>] | --chain <file> [--slot <index>]) [--load <file>] [--save <file>] [--purpose project|preset] [--json]
plughost preset (<target> [--class <ID>] | --chain <file> [--slot <index>]) [--factory <name>] [--user <name>] [--import <file>]
                [--program <name> [--load-program <file>] [--save-program <file>]] [--export <file>] [--state <file>] [--json]
```

Each works on a target, with `--class` to choose one of its classes, or with `--chain` on the slot
`--slot` (0 by default) of a chain definition, whose plugins `--folder` and `--cache` find in the
scan cache as `run --chain` finds them.

`params` lists the plugin's parameters with their ID, title, units, value (normalized, in the
plugin's units, and as the plugin shows it), default, steps and flags, or with `--get` only the
ones named. A parameter is named by its ID when the name is digits only, and by its title,
matched exactly, otherwise; a title two parameters share is an error that names their IDs.
`--set` writes a value: `Gain=0.5` from 0 to 1, `Gain=plain:-6` in the plugin's units, a finite
number, or `Gain=text:-6 dB` as the plugin shows it, in the order given, after the state and the
definition's own values; a normalized value outside 0 to 1 is an error. The values written are
kept: in the chain definition, by ID and normalized in place of the slot's earlier values of
those parameters, the file written again as JSON, so a JSON5 file loses its comments; or, for a
target, in the `--state` file, which is also restored first when it exists, and saved only when
there is a `--set`. Without either they are read back and not kept. `--compatible` names a
parameter of a class the plugin replaces, as its `replaces` lists, by that class's VST3 class ID
and the parameter's ID, and finds the plugin's parameter that takes its place, as a VST3 plugin
names it through `IRemapParamID`; other plugins name none.

`state` restores the plugin from the `--load` state file and saves its state, the project state
or with `--purpose preset` the preset state, to the `--save` state file, and reports its size.

`preset` lists the plugin's factory presets or programs (VST3 and Audio Units; CLAP plugins have
none) and the user presets an Audio Unit that supports them keeps itself, selects the factory
preset named `--factory` and then the user preset named `--user`, loads the native preset file
`--import` (`.vstpreset` or `.aupreset`), replaces the data of the factory program named
`--program` with the `--load-program` file's and saves it to the `--save-program` file, as a VST3
plugin gives a program's data through `IProgramListData` (others give none), and saves the
result's project state to the `--state` file and the result as the native preset file `--export`; both are read from the plugin before either file is written, so a
plugin that cannot export, as a CLAP plugin, writes no state file either; nothing is kept in a chain definition. The plugin is prepared
at 48 kHz, as some formats select factory presets only once prepared.

`--json` prints one object, in a schema of its own (1), `stable` for `params` and not for `state`
and `preset`, with
the `class` and the `slot` worked on: `params` adds `parameters`, each with the `functions` a VST3
plugin names it for (`LowLatencyMode`, `DryWetMix` and the others of `IParameterFunctionName`),
`remote_controls`, a CLAP plugin's pages (`section`, `id`, `name`, the `parameters` of its eight
controls, `null` for an empty one, and `for_preset`), `compatible`, for each `--compatible` the
replaced `class` and `parameter` and the `id` in its place (`null` for none), and `kept` (`{"chain": file}`,
`{"state": file}` or `null`, also on an MCP handle, which keeps the values itself); `state` adds `loaded`, `saved` (`null` when the plugin saves no
state) and `bytes`; `preset` adds `factory`, each with its `name` and `group`, `user`, each with
its `name` and the `number` the plugin selects it by, and `selected`, `selected_user`, `imported`,
`program_loaded`, `program_saved`, `exported` and `state`. They exit with 0 when they did what they were asked and 2
when they could not.

## analyze

```sh
plughost analyze --file <file.wav> [--against <file.wav>] [--json]
plughost analyze (<target> [--class <ID>] | --chain <file> [--slot <index>] [--folder <dir>]... [--cache <file>])
    [--file <file.wav> [--against <file.wav>]] [--aliasing] [--silence] [--json]
```

`--file` measures a WAV file: its integrated loudness by EBU R 128 in LUFS, and its largest true
peak (dBTP) and sample peak (dBFS) of any channel. Channels past the sixth count as surround
channels, as the back and side channels of 7.1 do. `--against` compares it with another WAV file
of the same channels and rate, sample by sample, the shorter taken as silent past its end, and
reports the largest difference and whether the two null, every sample the same bit for bit, as
two renders of the same job do. A file with NaN or infinite samples is refused.

A target, or a chain definition, measures the whole chain's latency at 48 kHz: the latency it
reports, and where an impulse on every input channel, one block into processing, comes out
loudest. A chain without a main input or output, such as an instrument or a MIDI effect, has its
reported latency alone, and one that reports more than ten seconds is refused. `--slot` names the
class reported. The file and the latency may be measured in one call.

`--aliasing` plays two tones at 18.5 and 19.5 kHz, each at half scale, through the chain at
48 kHz, and reads its output for the second second after the latency through a Hann window: the
level of the two tones, and of their products up to the ninth order that lie past the Nyquist
frequency and fold back below it, together and the loudest, leaving out those that fall where a
product below the Nyquist frequency up to the ninth order lies; a product of a higher order can
still fall on one of them. It reports the output channel that folds the most, and
nothing for a chain without a main input and output. `--silence` starts the chain with subnormal
numbers kept, rather than flushed to zero as plughost otherwise runs plugins, and times 10 seconds
of a 1 kHz sine at a quarter of full scale, or of a note held for half of it for an instrument,
then 10 seconds of silence, in blocks of 1024 frames: the tails of filters and reverbs decay into
subnormal numbers, which cost a plugin that does not flush them itself. The times are wall-clock
times with the helper's round trips, after one untimed block, so compare plugins measured on one
machine. Both process offline, as a render does, so a plugin with higher quality offline than in
real time is measured at its offline quality. Both report values and judge nothing.

`--json` prints one object, schema 1 with `stable` `false`, with `file` (`path`, `sample_rate`,
`channels`, `frames`, `loudness`, `null` for a file too quiet or shorter than 400 ms, and
`true_peak` and `sample_peak`, `null` for silence), `compared` (`against`, `difference`, linear,
`difference_db`, `null` when it is 0, and `null`), `latency` (`class`, `slot`, `sample_rate`,
`reported` and `measured`, `null` when not measured), `aliasing` (`class`, `slot`, `sample_rate`,
`tones_hz`, and `tones_db`, `folded_db`, `loudest_folded_hz` and `loudest_folded_db`, in dBFS,
`null` when not measured or for silence) and `silence` (`class`, `slot`, `sample_rate`, `block`,
`seconds`, `signal_ms`, `silence_ms` and `ratio`, the silence's time over the signal's), each
`null` when not asked for.

## screenshot

```sh
plughost screenshot (<target> [--class <ID>] [--state <file>] | --chain <file> [--slot <index>])
    --out <file.png> [--wait <ms>] [--json]
```

Opens the plugin's editor without taking the keyboard focus, waits `--wait` milliseconds, 1000 by
default, for it to draw, and writes a picture of the editor's window as an 8-bit RGBA PNG file in pixels:
on Windows the inside of the window without its title bar, and on macOS the whole window with it. `--state` restores the plugin from a
state file first; a chain definition restores its own, and `--folder` and `--cache` find its
plugins in the scan cache, as for `params`. A plugin that opens a window of its own
instead of drawing in plughost's has no window to picture, and the command fails.

On Windows the editor draws into the picture itself, also where other windows cover it. On macOS
the picture comes from ScreenCaptureKit, and the process that runs the command needs screen
recording permission (System Settings, Privacy & Security). An editor that draws only while it can
be seen shows what it last drew. The picture is written to a new file beside the output file,
created before the plugin opens, which takes the output's name once the picture is in it; when the
command fails, a file already at the output stays as it was.

`--json` prints one object, schema 1 with `stable` `false`, with `class`, `slot`, `path`, and the
picture's `width` and `height` in pixels.

## mcp

```sh
plughost mcp
```

Serves the commands as the tools of a [Model Context Protocol](https://modelcontextprotocol.io)
server on stdin and stdout, for an agent to host plugins. A client such as Claude Code starts it as
a stdio server with the command `plughost mcp`. It ends when the client closes stdin: the chains no
call is working on close, and calls still running end with the server, their helpers with them.
What the plugins and helpers log goes to stderr.

Each tool's result is the JSON the command prints with `--json`, in the same schema, as the
result's `structuredContent` and as its text. A failure is that JSON's `error` object in a result
marked as an error; for `check`, which prints none, it is an `error` object alone. A command that
ends with exit code 1 still gives its result, not marked as an error: a `check` report whose
`passed` is `false`, or a `run` whose `device_stopped` or `recovery_failed` is there. The command
tools `scan`, `list`, `check`, `render`, `analyze` and `run` take the command's arguments as a
list, `arguments`, without `--json`; `run` needs `--seconds`, since nothing is typed to it.

The session tools keep plugins open between calls:

| Tool | Does |
| --- | --- |
| `open` | Opens a plugin, prepared at 48 kHz, from the arguments that pick it: the target, `--class`, `--chain` for a chain definition, `--folder` and `--cache`; it also takes `--slot`, which has no effect but that a slot the definition lacks is an error. Returns its `handle` and the class of each slot. At most 8 are open or being opened at once |
| `close` | Closes a handle's chain once the calls on it that started before have ended |
| `params`, `state`, `preset`, `screenshot` | With `handle` and `slot`, 0 by default, work on the open chain: read parameters (`get`), write values (`set`) and find the parameters that take the place of a replaced class's (`compatible`); restore (`load`) and save (`save`) state files, both of the `purpose` state, `project` by default, or `preset`; select a factory preset (`factory`) or a user preset (`user`), import and export native preset files, and load and save the data of the factory program `program` (`load_program`, `save_program`); save a picture of the editor (`out`, and `wait`, which applies only when the editor is closed and opens for the picture). Without `handle`, they run the command with its `arguments` and take no other field; a call that mixes the two is refused |
| `edit` | Opens (`open: true`) or closes a slot's editor, for someone to look at and operate |
| `recover` | Opens a handle's chain again in a new helper, from the state it last kept, at any time: after its helper ended, or to start over |

Calls on one handle run one after another, and calls on different handles at once. A handle keeps
the state of its chain after each change through a tool, also one that then fails, and what
someone changed in its editor when `edit` closes it. When the helper ends, the handle's calls fail
until `recover`. The output of `open` and `recover`, `close` and `edit` is schema 1 with `stable`
`false`, in `schemas/mcp-open.json`, `mcp-close.json` and `mcp-edit.json`: the `handle`, with the
`slots` of `open` and `recover`, and the `slot` and whether the editor is `open` for `edit`.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
