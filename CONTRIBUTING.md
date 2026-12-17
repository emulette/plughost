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
- Linux x86_64, which releases do not support yet: a C++ compiler, CMake, Ninja, unzip,
  pkg-config, the ALSA headers, and the headers VSTGUI needs to build the VST3 SDK samples. On
  Debian or Ubuntu:

  ```sh
  sudo apt install build-essential cmake ninja-build unzip pkg-config libasound2-dev \
      libcairo2-dev libfontconfig1-dev libfreetype-dev libglib2.0-dev libpango1.0-dev \
      libx11-xcb-dev libxcb-cursor-dev libxcb-keysyms1-dev libxcb-util-dev libxcb-xkb-dev \
      libxkbcommon-dev libxkbcommon-x11-dev
  ```

- Python 3.9 or newer, and on macOS and Linux `cargo-deny` 0.20.2.

The asset scripts download a pinned VST3 SDK archive into `.vst3sdk/`, or use a complete SDK named
by `VST3_SDK_DIR`.

## Checking a change

The verify scripts build the test plugins and the helper, then run the tests, Clippy and rustdoc
with every feature, and on macOS and Linux rustfmt and cargo-deny's license, ban and source checks.

```sh
scripts/verify-macos.sh                              # macOS
pwsh -NoProfile -File scripts/verify-windows.ps1     # Windows
scripts/verify-linux.sh                              # Linux
```

On Linux the helper opens no editor window and runs no native event loop, so the tests that need
them run on macOS and Windows alone.

On macOS the script leaves out the remote sender's preview tests that play at the audio rate, which
fail when the machine stalls the helper; they run locally, as below.

Some tests return without judging where what they need is not there, and print `skipped:` and
why:

- On macOS, the test that moves a dialog in from another display needs `PLUGHOST_TEST_DISPLAY` to
  name a display besides the main one, and the remote sender's session test needs a session
  display, an active display that is neither built in nor the main one.
- The `plughost run` tests that play need a default audio output device.

CI's verify job runs the scripts and then, with the commands in `.github/workflows/ci.yml`: Clippy
on `plughost-formats` with each native format alone (the AU one on macOS) and with none, the
`realtime_audit` test, under RealtimeSanitizer on macOS, and on macOS cargo-deny's advisories
check, which reports without failing. Run those when a change touches format features or the
processing path. CI's receiver job checks the `plughost-remote-receiver` npm package.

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
  `python3 scripts/package-consumer.py --allow-dirty` after building the test plugins.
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
- **Remote sender's preview**, for a change to the remote sender's preview or worker or to the
  realtime path: on macOS, after building the test plugins and the helper, with nothing else
  building or testing:

  ```sh
  cargo test -p plughost-remote-sender --lib --locked -- --include-ignored real_chain::playing::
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
  internal and exempt: a change to it raises `PROTOCOL_VERSION`, and an application rebuilds its
  helper with the release it uses.
- Public items have rustdoc that states the contract. Update the README, `llms.txt`, crate READMEs
  and examples that describe what you changed.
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

1. On the last code commit, the verify scripts on both systems, where the tests that print
   `skipped:` can judge, and the heavier checks above that the release's changes touch. A fix after
   this is checked by what it touches.
2. On `main`, `scripts/bump-version.sh X.Y.Z`, which moves the workspace and receiver versions and
   the links and install lines that name the version, and opens the dated changelog section. The
   changelog section names a new helper `PROTOCOL_VERSION`, scan cache `SCHEMA` or `--json`
   `schema`. The bump changes no code, so the checks are not run again.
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

The Release workflow checks that the tag matches both versions, builds a clean application from the
packaged crates and a clean project from the packed receiver, publishes the crates and the
receiver, and creates the GitHub release from the changelog section. If it fails before anything is
published, the tag is deleted and the fixed commit goes through steps 3 and 4. A published version
is never reused: a fix ships as the next patch.

## License

plughost is licensed under either the Apache License, Version 2.0, or the MIT license, at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
