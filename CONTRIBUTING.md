# Contributing to plughost

Everyone taking part follows the [Code of Conduct](CODE_OF_CONDUCT.md). Coding agents also follow
[AGENTS.md](AGENTS.md). Report bugs with the bug report form and vulnerabilities as
[SECURITY.md](SECURITY.md) describes. For a new public API or a change in behavior, open an issue
and agree on the design before writing the code.

## Setting up

- The toolchain in `rust-toolchain.toml`, with rustfmt and Clippy. The minimum supported Rust
  version is the workspace's `rust-version`.
- macOS 15 or newer on Apple Silicon: full Xcode and CMake. Set `DEVELOPER_DIR` if the active
  developer directory points to Command Line Tools.
- Windows x64: the MSVC Rust toolchain, Visual Studio C++ build tools, the Windows SDK, CMake and
  PowerShell 7.
- Linux x86_64: a C++ compiler, CMake, Ninja, unzip, pkg-config, the ALSA headers, and the headers
  VSTGUI needs to build the VST3 SDK samples. On Debian or Ubuntu:

  ```sh
  sudo apt install build-essential cmake ninja-build curl unzip perl pkg-config libasound2-dev \
      libcairo2-dev libfontconfig1-dev libfreetype-dev libglib2.0-dev libgtkmm-3.0-dev \
      libpango1.0-dev libsqlite3-dev libx11-xcb-dev libxcb-cursor-dev libxcb-keysyms1-dev \
      libxcb-util-dev libxcb-xkb-dev libxkbcommon-dev libxkbcommon-x11-dev
  ```

- Python 3.9 or newer, and on macOS and Linux `cargo-deny` 0.20.2.

The asset scripts download a pinned VST3 SDK archive into `.vst3sdk/`, or use a complete SDK named
by `VST3_SDK_DIR`. On Windows, a build of `plughost-for-asio`, which `--workspace` and
`--all-features` take in, downloads a pinned ASIO SDK, or uses the unpacked one whose folder
`ASIO_SDK_DIR` names.

## Checking a change

The verify scripts build the test plugins and the helper, then run the tests, Clippy and rustdoc
with every feature, and on macOS and Linux rustfmt and cargo-deny's license, ban and source checks.

```sh
scripts/verify-macos.sh                              # macOS
pwsh -NoProfile -File scripts/verify-windows.ps1     # Windows
scripts/verify-linux.sh                              # Linux
```

On Linux the editor tests need an X11 display, which `Xvfb` gives without a desktop, and the test of
the helper's number format a locale whose decimal separator is a comma, such as `de_DE.UTF-8`.

Some tests need what a machine may not have. The verify scripts leave them out where it is
missing, and print `skipped:` and why:

- On macOS, the test that moves a dialog in from another display runs where
  `PLUGHOST_TEST_DISPLAY` names a display besides the main one, and the remote sender's session
  test where `PLUGHOST_TEST_SESSION_DISPLAY=1` says the Mac has a session display, an active
  display that is neither built in nor the main one.
- The tests that hear what they play (`loopback_device::`) run where `PLUGHOST_TEST_LOOPBACK` is the
  ID, as `plughost devices` lists it, of a loopback audio device whose output nobody hears. On
  Windows and Linux, set both this ID for the output of the cable and
  `PLUGHOST_TEST_LOOPBACK_INPUT` for the input on which what it plays comes back. On Linux
  with PipeWire, this makes a cable while it runs, whose IDs are `cable-in` and `cable-out`:

  ```sh
  pw-loopback --channels 2 --capture-props='media.class=Audio/Sink node.name=cable-in' \
    --playback-props='media.class=Audio/Source node.name=cable-out'
  ```

  One of them records what other programs play, which it mutes for a moment where the system can. On
  macOS the terminal needs permission to record the system's sound for it.
- On Linux, the tests of PipeWire (`pipewire_device::`) need PipeWire 1.0 or newer, a running
  WirePlumber session, `pw-cli` and `pw-loopback`. They make devices of their own. One test also
  needs `pw-metadata` and `pw-play` and mutes what other programs play for a moment.
- On Linux, the tests of a sound card opened directly (`aloop_device::`) run where the kernel's
  loopback card is loaded (`sudo modprobe snd-aloop`) and no sound server uses it.
- On Windows, the tests of an ASIO driver (`asio_driver::`) run where `PLUGHOST_TEST_ASIO` is the ID
  of one, as `plughost devices` lists it with the feature `asio`. They play silence on it.
- On Windows and Linux, the `plughost run` tests that play (`output_device::`) run where there is an
  active audio output device.
- On Linux, the tests that make virtual MIDI ports run where there is an ALSA sequencer
  (`/dev/snd/seq`).

CI runs the verify scripts and the further checks in
[`.github/workflows/ci.yml`](.github/workflows/ci.yml); run those that a change touches, such as
the format features or the processing path.

The tests open native editor windows and crash and hang helpers on purpose, so they need a desktop
session. They use only the fixtures in `test-plugins/`, the Steinberg VST3 SDK's sample plugins
that `scripts/build-test-plugins.sh` builds, and Apple's system Audio Units; never make a test
depend on a commercial plugin. While you work, build the fixtures and helper with
`scripts/build-test-plugins.sh` and `scripts/build-helper.sh` (`.ps1` on Windows), then run the
narrowest test, for example `cargo test -p plughost --test <name> -- --include-ignored`.

Heavier checks run locally when a change touches what they cover:

- **Fuzzing**, for a parser change: `python3 fuzz/run.py --seconds 60` with a nightly toolchain and
  `cargo-fuzz` 0.13.2.
- **Packaged crates**, for a manifest, packaging or helper deployment change:
  `python3 scripts/package-consumer.py --allow-dirty` after building the test plugins, and for the
  receiver's package `node scripts/package-consumer.mjs` in `packages/plughost-remote-receiver`.
- **Realtime benchmark**, for a change to the realtime or event processing path: the
  [realtime benchmark](crates/plughost/benches/README.md#realtime), before and after the change,
  and on macOS and Windows its fault injections, which CI does not run, on the change alone, with
  nothing else building or testing:

  ```sh
  cargo bench -p plughost --bench realtime --locked -- --quantum 128 --overflow
  cargo bench -p plughost --bench realtime --locked -- --quantum 128 --reconfigure --fault-interval 10
  cargo bench -p plughost --bench realtime --locked -- --quantum 128 --rate-change
  ```

- **Helper audit**, for a change to the helper's processing thread: the
  [realtime audit](crates/plughost/benches/README.md#realtime-audit) with the audit helper, whose
  report names none of the paths changed. CI's `realtime_audit` covers the application side only.
- **Audio devices**, for a change to a system's audio devices in `plughost-device`: with an effect
  playing from a USB interface's input to another device, 30 minutes leave `xruns` at 0; unplugging
  the interface, and changing the default output, do what the command's README says; a headset
  whose format changes as its microphone opens, as AirPods do, plays on; and, on macOS, so does a
  run through `sudo killall coreaudiod`. On Windows, the 30 minutes are run on the built-in output,
  on a USB device that uses Windows' own driver and on one with a driver of its own, and a run plays
  on when the device's format is changed in the sound settings. On Linux, the 30 minutes are run on
  `default` and on an interface's `hw:` device for both directions.

  ```sh
  cargo build -p plughost-cli --locked
  target/debug/plughost run --input-device "<interface>" --output-device "<device>" --no-editor --seconds 1800 --json target/test-plugins/plughost-test-delay.clap
  ```

- **MIDI devices on Windows**, for a change to `plughost-device`'s or `plughost run`'s MIDI path:
  Windows has no virtual MIDI port, so CI tests devices on macOS alone. With a USB MIDI device that
  has an input and an output, and a silent WAV so that no test tone goes in:

  ```sh
  cargo build -p plughost-cli --locked
  target/debug/plughost run --midi-input "<device port>" --midi-output "Microsoft GS Wavetable Synth" --input <silent WAV> --no-editor --seconds 60 --json target/test-plugins/plughost-test-routing.clap
  ```

  Notes played on the device sound through the routing fixture as the GS Wavetable synth;
  unplugging and plugging the device back leaves `disconnected` and `connected again` in `notes`
  and the notes still sound; with `--midi-output` set to the device's port the notes come back to
  the device. A port name that does not exist makes `run` list the ports there are.

## Making a change

- One logical change per pull request. A behavior change comes with tests, and a bug fix with a
  test that fails without it.
- plughost follows [Semantic Versioning](https://semver.org/); while it is 0.x, a breaking change
  raises the minor version. Changed defaults, errors and output count. The helper protocol is
  internal and exempt: an application talks only to a helper of its own plughost version, patch
  releases included, so it rebuilds its helper with every release it uses.
- Public items have rustdoc that states the contract. Update the README, crate READMEs and
  examples that describe what you changed, and `llms.txt` when the change is to its index or to
  behavior that spans several types.
- A user-visible change gets one line under `## [Unreleased]` in `CHANGELOG.md`, written for users.
- A new dependency needs an issue first and a license that `deny.toml` allows.
- Every `unsafe` block has a `// SAFETY:` comment and every `unsafe fn` a `# Safety` section.
- Commit messages follow the history: an imperative, capitalized summary of at most 72 characters
  without a trailing period, then a body wrapped at 72 characters when the summary is not enough.
- AI assistance is welcome. You are the author: read and run what you submit, add a
  `Co-Authored-By:` trailer naming the tool, and say in the pull request what it did.

## Releases

The maintainer releases in this order, each step after the one before has finished. A check that
passed is not run again unless the code changes after it.

1. On the last code commit, on macOS, Windows and Linux, what CI does not judge: the tests
   that need a device or a display, as above, and the heavier checks above that the release's
   changes touch. A fix after this is checked by what it touches. When the tests grew more than the
   code since the last tag, read the tests the release adds again by the Tests rules in `AGENTS.md`:

   ```sh
   PREV=$(git describe --tags --abbrev=0)
   git diff --shortstat "$PREV" -- ':(glob)**/tests/**' ':(glob)**/*tests.rs'
   git diff --shortstat "$PREV" -- ':(glob)crates/*/src/**' ':(exclude,glob)**/*tests.rs'
   ```

2. On `main`, `scripts/bump-version.sh X.Y.Z`, which moves the workspace and receiver versions and
   the links and install lines that name the version, and opens the dated changelog section. The
   changelog section names a new scan cache `SCHEMA` or `--json` `schema`. The bump changes no code, so the checks are not run again.
3. Push `main` alone, without the tag and without pushing the same commit to another branch, and
   wait for that commit's CI. If it fails, there is no tag: fix it and push again.

   ```sh
   git push origin main
   SHA=$(git rev-parse HEAD)
   until RUN=$(gh run list --workflow ci.yml --commit "$SHA" --limit 1 --json databaseId --jq '.[0].databaseId // empty') && [ -n "$RUN" ]; do sleep 5; done
   gh run watch "$RUN" --exit-status
   ```

4. Tag the commit CI passed:

   ```sh
   git tag -a "vX.Y.Z" -m "plughost X.Y.Z" "$SHA"
   git push origin "vX.Y.Z"
   ```

The Release workflow checks that the tag matches both versions and that a patch release breaks no
public API, publishes the crates, which `cargo publish` builds from their packages first, and the
receiver, and creates the GitHub release from the changelog section. If it fails before anything is
published, the tag is deleted and the fixed commit goes through steps 3 and 4. A published version
is never reused: a fix ships as the next patch.

## License

plughost is licensed under either the Apache License, Version 2.0, or the MIT license, at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
