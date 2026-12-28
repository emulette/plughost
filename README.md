# plughost

[![crates.io](https://img.shields.io/crates/v/plughost.svg)](https://crates.io/crates/plughost)
[![docs.rs](https://img.shields.io/docsrs/plughost)](https://docs.rs/plughost)
[![CI](https://github.com/emulette/plughost/actions/workflows/ci.yml/badge.svg?branch=main)](https://github.com/emulette/plughost/actions/workflows/ci.yml)
[![License](https://img.shields.io/crates/l/plughost.svg)](https://github.com/emulette/plughost#license)

Host VST3, Audio Unit and CLAP plugins from Rust. Render audio through them offline, or play them
live from your own audio callback, on macOS (Apple Silicon), Windows and Linux.

The `plughost` command does the same from a terminal: check a plugin, play it with its editor
open, render files through a chain of plugins, or serve all of that to an agent over MCP.

[API docs](https://docs.rs/plughost/0.7.0/plughost/) ·
[Examples](https://github.com/emulette/plughost/tree/v0.7.0/crates/plughost/examples) ·
[Command line](https://github.com/emulette/plughost/blob/v0.7.0/crates/plughost-cli/README.md) ·
[Changelog](https://github.com/emulette/plughost/blob/v0.7.0/CHANGELOG.md) ·
[llms.txt](https://raw.githubusercontent.com/emulette/plughost/v0.7.0/llms.txt)

## Features

- VST3 and CLAP on macOS, Windows and Linux; Audio Units on macOS, including `.component` bundles
  that are not installed.
- Offline rendering with the plugin's latency removed and its tail kept. With the `file` feature,
  render a WAV file into another WAV file, or play a Standard MIDI File through an instrument and
  write the events the chain or a slot outputs to another one.
- Realtime playback from your own audio callback. The call you make there never waits, locks or
  allocates.
- A plugin that crashes or hangs returns an error instead of taking your app down, because plugins
  run in a helper process. Restart the chain from its last saved state, even while realtime audio
  keeps playing.
- Instruments: notes with IDs, per-note expression, MIDI 1.0 and SysEx. MIDI clock, start, stop,
  continue and song position reach CLAP plugins with MIDI note ports and Audio Units that take
  MIDI events, and come back from them; VST3 has no event for them.
- MIDI 2.0 Universal MIDI Packets, as they are for CLAP plugins and Audio Units that take MIDI
  2.0, and translated as the MIDI 2.0 specification does for the others. Per-note parameter
  automation and modulation for CLAP plugins.
- Events routed from plugin to plugin, such as a MIDI effect playing an instrument, with the
  output events of any slot you choose delivered to your app.
- Sidechains, multiple output buses, channel layouts up to 7.1.6 and 9.1.6, and ambisonics up to
  seventh order.
- Parameters, automation, transport, plugin state, presets and native plugin editors.
- From Rust, read VST3 and CLAP gain meters, observe CLAP mini curves and their changes,
  and query Audio Unit v2 frequency responses on plugins that provide them.
- VST3 and CLAP transport requests through `Chain::take_parameter_events`. Your app decides
  whether to play, record, locate or change a loop.
- VST3 system time and chords in `Transport`, and orchestral variations per event bus and
  MIDI channel through `Chain::articulations`.
- CLAP voice counts, project location, middle C octave and the parameter under the pointer.
- Audio Unit generators, native ramps on parameters that support them and opt-in per-channel
  processing with `AudioConfig::with_au_per_channel`. For Audio Units v2, start and stop notes
  by ID, learn MIDI mappings, name the instance or translate automation from a previous plugin.
- A plugin scanner that reads metadata without loading plugin code, and caches what it finds.

## Supported platforms

|            | macOS 15+ (Apple Silicon) | Windows x64 | Linux x86_64 (glibc) |
|------------|---------------------------|-------------|----------------------|
| VST3       | yes                       | yes         | yes                  |
| CLAP       | yes                       | yes         | yes                  |
| Audio Unit | yes                       | no          | no                   |

On Linux, plugin editors open in X11 windows, which a Wayland desktop shows through XWayland. CI
runs the tests on Ubuntu 22.04. [Remote editing](#remote-editing) needs macOS.

Not supported: Intel Macs and Rosetta, plugins built for another architecture, VST2 and
LV2. The `plughost` crate has no audio device I/O of its own: your app's audio callback drives
realtime playback, and [`plughost-device`](https://crates.io/crates/plughost-device) opens devices
with its `audio` feature. plughost is 0.x, so minor releases can change the API.

## Try it from a terminal

```sh
cargo install --locked plughost-cli
```

This installs the `plughost` command. It needs Rust 1.92 or newer, and on Linux pkg-config and
the ALSA headers (`pkg-config` and `libasound2-dev` on Debian and Ubuntu); there are no prebuilt
binaries yet. Apple's AUDelay comes with macOS, so these work on any Mac:

```sh
plughost check  au:6175667864656C796170706C
plughost edit   au:6175667864656C796170706C
plughost render au:6175667864656C796170706C in.wav out.wav
plughost run    au:6175667864656C796170706C --input in.wav
```

Any `.vst3`, `.clap` or `.component` bundle works in place of `au:<class ID>`. `check` is a smoke
test that exits 0 when everything passed, 1 when something failed and 2 when it could not run, so
it fits in CI. A few more:

```sh
plughost render MySynth.clap song.mid out.wav --events out.mid   # an instrument and its MIDI
plughost run MyPlugin.vst3 --midi-input "My Keyboard"            # play it from a MIDI port
plughost run MyPlugin.vst3 --watch                               # reload each build as it plays
plughost scan && plughost list                                   # find installed plugins
plughost check MyPlugin.vst3 --json                              # the report as JSON
plughost mcp                                                     # serve the commands over MCP
```

The [command's README](https://github.com/emulette/plughost/blob/v0.7.0/crates/plughost-cli/README.md)
lists every command and option, the JSON output and which of it is stable, and the MCP server.

## Use it from Rust

```toml
[dependencies]
plughost = { version = "=0.7.0", features = ["file"] }
plughost-helper = "=0.7.0"
```

Render a WAV file through a plugin:

```rust
use std::path::Path;
use std::process::ExitCode;

use plughost::file::{WavOptions, render_wav};
use plughost::{Chain, Layout, Scanner, SpawnOptions};

fn main() -> ExitCode {
    // The same executable runs as the helper process that loads the plugin.
    if plughost_helper::started_as_helper() {
        return plughost_helper::run();
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [plugin, input, output] = args.as_slice() else {
        eprintln!("usage: app <plugin bundle> <in.wav> <out.wav>");
        return ExitCode::from(2);
    };
    match render(Path::new(plugin), Path::new(input), Path::new(output)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn render(bundle: &Path, input: &Path, output: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let helper = std::env::current_exe()?;
    let scanned = Scanner::without_cache(&helper).inspect(bundle)?;
    let (plugin, _info) = scanned.plugins().into_iter().next().ok_or("no plugin in the bundle")?;

    let mut chain = Chain::spawn(&helper, &[plugin.into()], &SpawnOptions::default())?;
    let config = chain.main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])?;
    chain.prepare_audio(&config)?;
    render_wav(&mut chain, input, output, &WavOptions::default())?;
    Ok(())
}
```

The app and its helper must be built from the same plughost version, which is why the
dependencies are pinned with `=`. For instruments, automation, block-by-block processing and
recovery after a crash, see the [API docs](https://docs.rs/plughost/0.7.0/plughost/) and the
[examples](https://github.com/emulette/plughost/tree/v0.7.0/crates/plughost/examples): `scan`, `render`, `realtime` and `editor`. From a
checkout, run one with `cargo run -p plughost --example <name> -- <arguments>`; each file lists
its arguments.

## Realtime

Your audio callback never blocks on the plugin. If the helper is late, the callback plays silence,
or the dry input for an effect. If the helper crashes or hangs, your control thread restarts it
from a snapshot with `recover_realtime` while the stream keeps running.

```rust
use plughost::{
    BlockContext, Chain, Error, Events, Layout, ProcessMode, RealtimeConfig, RealtimeEndpoint,
};

const QUANTUM: usize = 128;

/// Prepares a stereo effect chain and starts realtime playback. Returns the endpoint for the
/// audio callback and the latency in frames: the chain's latency plus one quantum.
fn start(chain: &mut Chain, sample_rate: f64) -> Result<(RealtimeEndpoint, u32), Error> {
    let mut config =
        chain.main_bus_config(sample_rate, QUANTUM, Layout::Stereo, &[Layout::Stereo])?;
    config.mode = ProcessMode::Realtime;
    chain.prepare_audio(&config)?;
    let endpoint = chain.realtime_endpoint(&RealtimeConfig::new(QUANTUM))?;
    let latency = chain.start_realtime()?;
    Ok((endpoint, latency))
}

/// Called from the audio callback. `events` and `produced` come from `Events::for_block()`,
/// made before the stream starts.
fn process(
    endpoint: &mut RealtimeEndpoint,
    input: [&[f32]; 2],
    [left, right]: [&mut [f32]; 2],
    events: &Events,
    produced: &mut Events,
) {
    let context = BlockContext::new(QUANTUM);
    let mut output = [&mut *left, &mut *right];
    if endpoint
        .process_audio_f32(&context, &input, &mut output, &[], events, produced)
        .is_err()
    {
        left.fill(0.0);
        right.fill(0.0);
    }
}
```

[examples/realtime.rs](https://github.com/emulette/plughost/blob/v0.7.0/crates/plughost/examples/realtime.rs) runs the whole cycle on the
default output device, recovery included.

Use `event.with_live(true)` for input the player performs now. The CLI does this for its MIDI
input port. VST3 and CLAP carry `Event::live` in both directions on native events. VST3 parameter
changes and Audio Units have no such flag. On a CLAP port, `Note::ANY` in the channel or key
of a release, expression or note parameter selects all channels or keys on that port.

For VST3, use `EventData::Chord` and `EventData::Scale` for changes within a block. Place
`EventData::Articulation` at the same offset and port as the note it names by ID, after its
note on or before its note off.

When `events` come from a MIDI input device, `RealtimeConfig::new(QUANTUM).with_midi_learn(true)`
lets a VST3 plugin learn a knob: the MIDI controllers its MIDI mapping does not assign reach its
MIDI learn. Leave it off for events from a sequence.

A plugin may change its latency while the endpoint runs, which the endpoint does not apply on its
own: it keeps the alignment it started with. `RealtimeStatus::latency_changed` says that a VST3
plugin or an Audio Unit reported a new latency, which `Chain::resync_realtime` applies, and
`RealtimeStatus::restart_required` that a plugin asked to be prepared again, as a CLAP plugin does
for a new latency, which `Chain::reprepare_slot` does for the slot `Chain::take_changes` names.

[plughost-device](https://crates.io/crates/plughost-device) opens MIDI input and output ports for
the callback without depending on plughost: each callback takes the messages that arrived during
the previous quantum, places each with `quantum_offset` at the offset where it arrived, and gives
`produced` to an output port with `message_time`, one quantum later. With its `audio` feature it
opens audio devices too and calls the application back with their input and output and the times of
both, with which `frame_time` has a message sound with its audio. `plughost run --midi-input` and
`--midi-output` join the two this way.

## Shipping an app

The example above uses its own executable as the helper. A signed and notarized macOS app ships
the helper as a separate executable instead, so that only the helper carries the entitlements
plugins need. Its package depends on `plughost-helper`:

```toml
[dependencies]
plughost-helper = "=0.7.0"
```

and its `main.rs` is:

```rust
fn main() -> std::process::ExitCode {
    plughost_helper::run()
}
```

Pass the helper's path to `Scanner::new` and `Chain::spawn`. The [plughost-helper README](https://github.com/emulette/plughost/blob/v0.7.0/crates/plughost-helper/README.md) explains
how to package it on macOS.

## Remote editing

On macOS, `plughost-remote-sender` lets a person work a chain's plugin editors from a browser:
it shows each session on a display of its own, streams the editors' picture and the preview's
sound over WebRTC, and takes the viewer's pointer and keyboard. A session opens on the editor of
the chain's first plugin that has one a viewer can see, so its shown slot need not be the first;
a chain in which no plugin has such an editor does not open. The npm package
`plughost-remote-receiver` is the browser side. The
[sender's README](https://github.com/emulette/plughost/blob/v0.7.0/crates/plughost-remote-sender/README.md) is the
guide, from preparing the Mac to the management API, and the
[remote editor example](https://github.com/emulette/plughost/blob/v0.7.0/examples/remote-editor/README.md) starts
with one command from a checkout.

## Crates

Most apps need only `plughost`, plus `plughost-helper` for the helper.

| Crate | What it is |
|---|---|
| [plughost](https://crates.io/crates/plughost) | The library: scanning, chains, rendering, realtime, editors, state |
| [plughost-helper](https://crates.io/crates/plughost-helper) | The helper process that loads the plugins |
| [plughost-cli](https://crates.io/crates/plughost-cli) | The `plughost` command |
| [plughost-core](https://crates.io/crates/plughost-core) | Types shared by plughost and its helper, and the offline renderer |
| [plughost-formats](https://crates.io/crates/plughost-formats) | VST3, Audio Unit and CLAP hosting inside your own process |
| [plughost-device](https://crates.io/crates/plughost-device) | MIDI input and output devices timed to your audio callback, and audio devices with its `audio` feature, without the host |
| [plughost-for-asio](https://crates.io/crates/plughost-for-asio) | Windows: ASIO drivers as audio devices of plughost-device, without the host |
| [plughost-thread](https://crates.io/crates/plughost-thread) | Realtime scheduling for your own audio threads, without the host |
| [plughost-capture](https://crates.io/crates/plughost-capture) | macOS: capture a plugin editor's window, for example to stream it to a remote user |
| [plughost-remote-sender](https://crates.io/crates/plughost-remote-sender) | macOS: serve remote editor sessions to a browser over WebRTC, with a management API |
| [plughost-remote-receiver](https://www.npmjs.com/package/plughost-remote-receiver) (npm) | Work a remote editor session in the browser |

## Alternatives

- From Python: [Pedalboard](https://github.com/spotify/pedalboard) or [DawDreamer](https://github.com/DBraun/DawDreamer).
- A low-level CLAP host in Rust: [clack](https://github.com/prokopyl/clack).
- Testing plugins only: [pluginval](https://github.com/Tracktion/pluginval) and [clap-validator](https://github.com/free-audio/clap-validator).
- Writing plugins in Rust: [nih-plug](https://github.com/robbert-vdh/nih-plug) or [plugframe](https://github.com/emulette/plugframe).

## Contributing

Build and test instructions are in [CONTRIBUTING.md](https://github.com/emulette/plughost/blob/v0.7.0/CONTRIBUTING.md). When you report a
problem with a plugin, attach the output of `plughost check <bundle> --json`.

## License

Licensed under either the [Apache License, Version 2.0](https://github.com/emulette/plughost/blob/v0.7.0/LICENSE-APACHE)
or the [MIT license](https://github.com/emulette/plughost/blob/v0.7.0/LICENSE-MIT), at your option.
Both license texts are included in each published crate.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

Apps that ship the helper must include the notices of the MIT-licensed
[VST3 SDK headers](https://github.com/steinbergmedia/vst3sdk/blob/master/LICENSE.txt) and
[CLAP headers](https://github.com/free-audio/clap/blob/main/LICENSE), and of the Rust dependencies
linked into it. Apps that ship `plughost-remote-sender` must include the notices of the Rust
dependencies linked into it, which include BSD-3-Clause crates.

VST is a registered trademark of Steinberg Media Technologies GmbH.
ASIO is a registered trademark of Steinberg Media Technologies GmbH.
