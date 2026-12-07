# plughost-cli

The `plughost` command checks, plays, and renders with VST3, CLAP, and Audio Unit plugins
through each format's own API, with every plugin in a helper process, so a plugin that crashes or
hangs fails a check instead of ending the command. The command is its own helper: install it once with

```sh
cargo install --locked plughost-cli
```

## check

```sh
plughost check <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> [--class <ID>] [--json] [--timeout <seconds>] [--state <file>]
```

For each class of the target: loading, processing at 44.1, 48, 88.2, 96, 176.4, and 192 kHz, the
reported latency and tail and a latency change reported while processing, state saved and restored
into a new instance (project and preset purposes), reset, host bypass, writing and reading
automatable parameters, and the editor: opened and closed 5 times without taking the focus, and,
when it takes host sizes, asked for a tiny and a huge size to see that it reports the size it
took. A class without an editor, or a session without a display or an interactive desktop, skips
the editor item. A `.component` bundle need not be installed. An item that crashes or hangs the
helper fails, and the next item starts a new helper; `--timeout` sets how long a helper may take
to answer before an item fails, and how long the scan may go without progress. By default a helper
may take 10 seconds to process a block and 60 seconds for a control call such as saving state, and
the scan may go 30 seconds without progress. The helper stays in the background and takes no
focus: a plugin that waits for an answer to a dialog fails the scan.

Three items look for faults that hosts and listeners meet. `corrupt state` restores the saved
state broken in three ways (emptied, cut in half, and with bytes flipped from a fixed seed; for an
Audio Unit, the data values in its property list) into new instances, and fails when the plugin
crashes, hangs, or outputs NaN or infinite samples, naming the broken state; returning an error,
restoring or after it, or restoring it and processing on, passes. An Audio Unit's state is
restored through `AUAudioUnit`, which does not tell the host the unit refused it, so one that
seems to take a broken state fails when a writable parameter that had a value in its range is left
without one. `block sizes` processes the same input in blocks of 1024,
of 64, and of sizes that change at every block, each in a new instance, and warns when the outputs
differ by more than float rounding; NaN or infinite output fails. `output` fails a peak at +24
dBFS or above, and warns of a channel whose mean is 0.01 (-40 dBFS) or more away from zero, and of
output above -80 dBFS in the second of silence after the reported tail, where NaN or a peak at
+24 dBFS or above fails (not looked at for an infinite tail or one over ten seconds). A warning is past a limit that some correct plugins pass
too, such as a plugin that updates once a block, saturates asymmetrically or reports a wrong tail:
it is reported and does not fail the check.

`--state` takes a state file an earlier build of the plugin saved, as `run` writes it, to see
that a new build restores old sessions without an error and keeps what it restored: the `state
file` item restores it into a new instance, saves that instance's state and restores it into
another, and passes when the two have the same parameter values, or where those differ, the same
output. A file of another plugin is a usage error.

The exit code is 0 when no item failed, warnings included, 1 when an item failed, and 2 when the
command could not run (no such bundle or class, or no helper). `--json` prints the report as JSON;
its `schema` is 2 and `stable` is `false`: its fields may still change, while the exit codes are
stable.

## run

```sh
plughost run <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> [--class <ID>] [--input <file.wav>] [--state <file>] [--quantum <frames>] [--no-editor] [--keep-in-front] [--frames] [--seconds <seconds>] [--tempo <BPM>] [--time-signature <N/D>]
```

Plays the plugin through the default output device. Effects process the WAV file, looped and
converted to the device's sample rate, or a tone without one; instruments play a note held one
second of every two. The plugin plays with a playing transport from the first frame: at `--tempo`
quarter notes per minute (120 by default) in `--time-signature` (`4/4` by default), from bar 0
and beat 0, with the position running on when a WAV file loops; a tempo or time signature a
transport cannot carry is a usage error. The editor opens in the helper's window; on macOS,
`--keep-in-front` keeps it and the windows its plugin opens in front of other applications'
windows, so an editor that stops drawing while covered draws on. Enter, or `--seconds` after that
many seconds, ends the run and saves the plugin's state to the state file
(`<class ID>.plughost-state` in the current directory unless `--state` names one), which the next
run with that file restores; a plugin that saves no state plays without one and leaves no file.
With `--seconds`, input that ends without a line, as from a script, does not end the run. A
helper that crashes or stalls is replaced by a new one from the last snapshot while the device
keeps playing.

Every 5 seconds, and over the whole run when it ends, `run` reports what the host measures of
any plugin alike: how long the helper took to complete a quantum from its submission, as a mean
and the longest so far, in milliseconds and as a share of the quantum, which is late after one
quantum; how many quanta were late, how many outputs the device missed and how often the helper
fell a whole ring behind; and the helper's CPU time as a share of one core, its editor's drawing
included. On macOS, `--frames` also counts how often the editor's window changes, in frames a
second: it keeps the editor in front, as `--keep-in-front` does, and needs screen recording
permission, which macOS gives to the terminal application `plughost` runs in. A recovery closes
the editor, which ends the counting.

## render

```sh
plughost render <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> <in.wav | song.mid> <out.wav> [--class <ID>] [--state <file>] [--sample-rate <Hz>] [--output-rate <Hz>] [--format <int8 | int16 | int24 | int32 | float32>]
```

Renders a mono or stereo WAV file of 8-, 16-, 24- or 32-bit integers or 32-bit floats through an
effect into another WAV file, which may be the input: it is replaced only once the render is
complete. The plugin runs with stereo input and output at `--sample-rate` (the input's rate by
default); a mono file feeds both input channels. The file is converted to that rate on the way in
and the stereo output to `--output-rate` (the input's rate by default) on the way out, and written
in `--format` (the input's by default); integer formats round to the nearest step, without dither,
and clip at full scale. The output is aligned with the input, the plugin's latency removed, and
the plugin's tail follows until the output stays below -96 dBFS for a second, for at most 30
seconds. `--state` restores a state file, as `run` saves, before rendering; a missing file or one
of another plugin is an error. An instrument has no input to render a WAV file through.

An input ending in `.mid` or `.midi`, in any case, is a Standard MIDI File of type 0 or 1, which
plays through an instrument, not an effect, with stereo output at `--sample-rate` (44100 Hz by
default). Its tracks play together: their channel messages and complete system exclusive
messages reach the instrument on their own channels, each at the sample of its time by the
file's tempo map, 120 quarter notes a minute until its first tempo. The instrument receives a
playing transport with the file's tempo, time signature and position. The song lasts until its
last track ends, and the tail follows it as above. The output is written at `--output-rate` (the
plugin's rate by default) in `--format` (24-bit integers by default).

The exit code is 0 when the file was written and 2 when the command could not run.

Licensed under either the Apache License, Version 2.0 or the MIT license, at your option.
