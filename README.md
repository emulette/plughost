# plughost

plughost loads VST3, Audio Unit, and CLAP plugins for offline and realtime audio processing in
Rust.
Each plugin chain runs in a helper process, isolating plugin crashes and hangs from the application.
The `plughost` command checks, plays, and renders with plugin bundles the same way; see
[Command line](#command-line).

## Installation

plughost 0.2.10 requires Rust 1.92 or newer. Supported platforms are macOS 15 or newer on Apple
Silicon (`aarch64-apple-darwin`) and Windows x64 (`x86_64-pc-windows-msvc`).

Add the application library to your application's `Cargo.toml`:

```toml
[dependencies]
plughost = "=0.2.10"
```

Your application also ships a separate helper executable. In that executable's package:

```toml
[dependencies]
plughost-helper = "=0.2.10"
```

Its `main.rs` is:

```rust
fn main() -> std::process::ExitCode {
    plughost_helper::run()
}
```

Build the application and helper with matching plughost versions. Pass the helper's executable
path to `Scanner` and `Chain`; the application library starts and manages the process.
On macOS, package the helper as a background `LSUIElement` application with Hardened Runtime and
`disable-library-validation` / `allow-unsigned-executable-memory` entitlements. The repository's
[packaging script](https://github.com/emulette/plughost/blob/v0.2.10/scripts/macos/package-app.sh) and
[entitlements](https://github.com/emulette/plughost/blob/v0.2.10/scripts/macos/helper.entitlements)
provide a local, ad-hoc signed example. Distribution signing and notarization belong to the
shipping application; the script does not perform them. An executable that is not signed with
Hardened Runtime can also be its own helper, as the `plughost` command is: its `main` calls
`plughost_helper::run()` when `plughost_helper::started_as_helper()` is true. A signed and
notarized application keeps the helper separate, so only the helper carries the entitlements.

## Usage

Given a `PluginRef` from `Catalog::plugins()`, render stereo effect input through a fresh chain:

```rust
use std::path::Path;
use plughost::{Chain, Events, Layout, PluginRef, RenderOptions, SpawnOptions, render};

fn render_effect(
    helper: &Path,
    plugin: PluginRef,
    left: &[f32],
    right: &[f32],
) -> Result<Vec<Vec<f32>>, plughost::Error> {
    let mut chain = Chain::spawn(helper, &[plugin.into()], &SpawnOptions::default())?;
    let config = chain.main_bus_config(48_000.0, 512, Layout::Stereo, &[Layout::Stereo])?;
    chain.prepare_audio(&config)?;
    let output = render(
        &mut chain,
        &[left, right],
        left.len(),
        &Events::new(),
        &RenderOptions::default(),
    )?;
    Ok(output.channels)
}
```

Input channels must have equal lengths and already use the configured sample rate. Rendering
removes reported latency and appends a bounded tail. For instruments, explicit buses, automation,
streaming, state, and recovery, see the [API documentation](https://docs.rs/plughost/0.2.10/plughost/)
and the [llms.txt reference](https://github.com/emulette/plughost/blob/v0.2.10/llms.txt).
The [render example](https://github.com/emulette/plughost/blob/v0.2.10/crates/plughost/examples/render.rs)
is a complete offline batch: it finds a plugin class, renders several jobs, and recovers the
chain from a state snapshot when the plugin crashes or hangs.

With the `file` feature (`plughost = { version = "=0.2.10", features = ["file"] }`),
`plughost::file::render_wav` renders a WAV file through a prepared chain into another WAV file,
a block at a time: the input is converted to the chain's sample rate and its channels fed to the
chain's input as `WavOptions::channels` says, and the output, aligned and with its tail, is
converted back to the input's rate or another and written as 8-, 16-, 24- or 32-bit integers or
32-bit floats. `render_midi` plays a Standard MIDI File of type 0 or 1 through a chain, such as
an instrument, into a WAV file: every track's channel messages and complete system exclusive
messages reach the chain's event input at the samples of the file's tempo map, with a playing
transport that carries its tempo, time signature and position. `read_wav` reads a file at any rate, and `wav_info` reads a file's header.

## Realtime processing

An audio callback drives a prepared chain through a realtime endpoint. Each callback hands its
quantum to the helper through shared memory and plays the chain's output for the quantum it
submitted `latency` callbacks before, without waiting for the helper, locking, or allocating:

```rust
use plughost::{Chain, Error, RealtimeConfig, RealtimeEndpoint};

/// Starts 128-frame callbacks, each played one quantum later. Returns the endpoint for the audio
/// callback and the whole latency in frames: the chain's latency plus 128.
fn start(chain: &mut Chain) -> Result<(RealtimeEndpoint, u32), Error> {
    let endpoint = chain.realtime_endpoint(&RealtimeConfig::new(128))?;
    let latency = chain.start_realtime()?;
    Ok((endpoint, latency))
}

// In the audio callback, with 128-frame stereo buffers and `events` and `produced` made with
// `Events::for_block()` before the stream starts:
// endpoint.process_audio_f32(&BlockContext::new(128), &[&left_in, &right_in],
//     &mut [&mut left_out, &mut right_out], &[], &events, &mut produced)?;
```

When the helper's output is late, the callback plays silence, or the delayed input for effects.
The control thread watches `realtime_status`, calls `resync_realtime` after a resynchronization,
and recovers a crashed or hung helper with `recover_realtime` from a `snapshot`, without stopping
the callback. The
[realtime example](https://github.com/emulette/plughost/blob/v0.2.10/crates/plughost/examples/realtime.rs)
shows the whole cycle with the default output device.

## Capabilities and limits

- VST3 and CLAP on both supported platforms; Audio Units on macOS, installed or from a
  `.component` bundle that is not installed.
- Block timing, caller transport, automation, parameters, state, and presets.
- Notes with IDs, per-note expression, MIDI 1.0, and system exclusive input and output on
  multiple event ports, routed between slots.
- Bus configuration, sidechains, multiple output buses, and explicit mono/stereo adaptation.
- Channel layouts from mono to 7.1.4 and 9.1.6, and first- to fourth-order ambisonics, each in
  one channel order across formats; 9.1.6 is not available to CLAP plugins.
- Native plugin editors, latency/tail aware rendering, streaming, and render cancellation.
- `f32` processing; `f64` where the format and plugin support it. Audio Units use `f32` only.

There is no audio device I/O: the application's audio callback drives realtime processing.
Resampling is limited to the `file` feature's WAV files.
Intel Macs, Rosetta, Linux, and cross-architecture plugin bridging are not supported.
Metadata discovery avoids loading plugin code; native scanning and processing can display plugin
license dialogs. Scans run serially unless explicitly configured otherwise. The application owns
scan directories, allow/block policy, cancellation, and recovery decisions. See the
[scanning contract](https://github.com/emulette/plughost/blob/v0.2.10/llms.txt)
for discovery, native inspection, retry, progress, and cache behavior.
Query plugin capabilities before relying on optional native behavior.

## Command line

```sh
cargo install --locked plughost-cli
plughost check <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> [--json]
plughost run <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> [--input file.wav]
plughost render <bundle.vst3 | bundle.clap | bundle.component | au:<class ID>> <in.wav | song.mid> <out.wav>
```

`plughost check` runs each class of the target through its format's API in a helper: processing
at six sample rates, latency, project and preset state, reset, host bypass, and automatable
parameters. A crash or hang fails only its item. It exits 0 when every item passed, 1 when one
failed, and 2 when it could not run; `--json` prints the report, whose schema is not stable yet.
`plughost run` plays the plugin through the default output device with its editor open. When
Enter or `--seconds` ends the run, it saves the plugin's state, if any, to a file the next run
restores. `plughost render` renders a mono or stereo WAV file through the plugin into another,
at the plugin's sample rate and back, aligned and with the plugin's tail, or plays a `.mid` or
`.midi` file through an instrument into a WAV file; `--state` restores a state file first. The
[REAPER script](https://github.com/emulette/plughost/blob/v0.2.10/scripts/reaper/render-midi.lua)
renders a MIDI file through an instrument in REAPER with the same tracks, channels, tempo map and
format, to compare the two renders; its tail lasts a set time, and REAPER starts the instrument
from its default preset.
A `.component` bundle need not be installed. The command is its own helper. See the
[crate README](https://github.com/emulette/plughost/blob/v0.2.10/crates/plughost-cli/README.md)
for every option.

## Crates

| Crate | Role |
|---|---|
| `plughost` | Application API: scanning, helper management, chains, editors, state, rendering |
| `plughost-core` | Shared types and render rules |
| `plughost-formats` | In-process hosting; `vst3`, `au`, and `clap` features are enabled by default |
| `plughost-helper` | Helper process body; applications supply the executable |
| `plughost-capture` | macOS: reads the display region of a remote editor with only its helper's windows |
| `plughost-cli` | The `plughost` command: checks, plays, and renders with plugin bundles |

Most applications depend on `plughost` and use `plughost-helper` in a separate executable.
`plughost-formats` executes plugin code in the caller's process and requires native lifecycle
calls and an OS event loop on the appropriate thread. Its feature selection applies to direct
users of that crate; `plughost-helper` builds with all three format features.

docs.rs documents each library crate for `aarch64-apple-darwin` (the default) and `x86_64-pc-windows-msvc`,
except `plughost-capture`, which is empty outside macOS and is documented for `aarch64-apple-darwin`
alone.

## Development

These commands require a repository checkout; build scripts and test plugins are not included
in the published crate packages. Use the toolchain in `rust-toolchain.toml` with rustfmt and Clippy.
macOS test assets require full Xcode and CMake. Select Xcode with `DEVELOPER_DIR` if the system's
active developer directory points to Command Line Tools. Windows requires the x64 MSVC Rust
toolchain, Visual Studio C++ build tools, Windows SDK, CMake, and PowerShell 7. Dependency checks
use `cargo-deny`.

On macOS:

```sh
scripts/build-test-plugins.sh
scripts/macos/auval-test-au.sh
scripts/build-helper.sh
cargo test --workspace --locked -- --include-ignored
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked
cargo deny --locked --all-features check licenses bans sources
```

`scripts/verify-macos.sh` runs these commands in order. On Windows,
`pwsh -NoProfile -File scripts/verify-windows.ps1` runs the same commands without the Audio Unit
check. Both asset scripts use the same pinned VST3 SDK archive, or an existing complete SDK
supplied through `VST3_SDK_DIR`.
Tests use repository fixtures and Apple system Audio Units, include native editor windows and
intentional crashes/hangs, and require a desktop session. They do not bulk-load commercial plugins.

With [clap-validator](https://github.com/free-audio/clap-validator) installed, independently validate
both the routing effect and the synth (without filtering validator tests):

```sh
clap-validator validate -j 1 target/test-plugins/plughost-test-routing.clap target/test-plugins/plughost-test-synth.clap
```

The delay, preset and `routing-faults` fixtures intentionally expose failure modes, including restart
loops, hangs and invalid output events; their expected failures are checked by the native host tests.

The [benchmark guide](https://github.com/emulette/plughost/blob/v0.2.10/crates/plughost/benches/README.md)
covers the offline, soak, Pedalboard comparison and realtime gate benchmarks.

Check the distributable crates with Python 3.9 or later after building the native fixtures:

```sh
python3 scripts/package-consumer.py
```

Use `python` on Windows. The script replaces `target/package-consumer`, runs `cargo package`, then
builds a clean application, helper, and `plughost` command from the extracted crates. It scans and
renders both routing fixtures and checks state restoration and exact output samples, then runs
`plughost check` on the delay fixtures (and on macOS the Audio Unit test bundle). `--allow-dirty`
permits local work before committing.

Parser corpus tests run with the normal test suite. For bounded AddressSanitizer fuzz sessions,
install `cargo-fuzz` and run `python3 fuzz/run.py --seconds 60` with a nightly toolchain.

## License

Licensed under either the [Apache License, Version 2.0](https://github.com/emulette/plughost/blob/v0.2.10/LICENSE-APACHE)
or the [MIT license](https://github.com/emulette/plughost/blob/v0.2.10/LICENSE-MIT), at your option.
Both license texts are included in each published crate.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in
this project by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without
any additional terms or conditions.

Applications distributing the helper must include the applicable third-party copyright and license
notices with their distribution. This includes the MIT-licensed
[VST3 SDK headers](https://github.com/steinbergmedia/vst3sdk/blob/master/LICENSE.txt) used by `vst3`
and [CLAP headers](https://github.com/free-audio/clap/blob/main/LICENSE) used by `clap-sys`, alongside
the licenses for the statically linked Rust dependencies. Use the notices from the dependency
versions shipped in the application.

VST is a registered trademark of Steinberg Media Technologies GmbH.
