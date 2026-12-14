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
- Python 3.9 or newer, and on macOS `cargo-deny` 0.20.2.

The asset scripts download a pinned VST3 SDK archive into `.vst3sdk/`, or use a complete SDK named
by `VST3_SDK_DIR`.

## Checking a change

The verify scripts build the test plugins and the helper, then run the tests, Clippy and rustdoc,
and on macOS rustfmt and cargo-deny's license, ban and source checks.

```sh
scripts/verify-macos.sh                              # macOS
pwsh -NoProfile -File scripts/verify-windows.ps1     # Windows
```

They skip some tests, and say so as they do:

- The realtime tests that compare an endpoint's output with an offline render, and on macOS the
  remote sender's tests that play a file through a realtime endpoint. They allow no late quantum,
  which a loaded machine misses, so they run by hand on real hardware, with the realtime gate
  (`cargo bench -p plughost --bench realtime --locked -- --quantum 128`):
  `cargo test -p plughost --locked --test realtime -- --ignored realtime_output_is_the_offline_output_latency_quanta_later`
  and, on macOS, `cargo test -p plughost-remote-sender --locked -- --ignored real_chain`.
- On macOS, unless `PLUGHOST_TEST_DISPLAY` is set, the tests that need a display besides the main
  one, which the variable names, or a session display, an active display that is neither built in
  nor the main one. Set it only on a Mac that has both.
- On Windows without an active audio output device, the `plughost run` tests that play.

CI's verify job runs the scripts and then, with the commands in `.github/workflows/ci.yml`: Clippy
on `plughost-formats` with each native format alone (the AU one on macOS) and with none, Clippy and
the `realtime_audit` test with the `realtime-audit` feature, and on macOS cargo-deny's advisories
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

## Making a change

- One logical change per pull request. A behavior change comes with tests, and a bug fix with a
  test that fails without it.
- plughost follows [Semantic Versioning](https://semver.org/); while it is 0.x, a breaking change
  raises the minor version. Changed defaults, errors, output and helper protocol messages count.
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

The maintainer moves the workspace and receiver versions together, dates the changelog section,
and pushes the tag `vX.Y.Z` on a commit CI passed. The Release workflow checks that the tag matches
both versions, builds a clean application from the packaged crates and a clean project from the
packed receiver, publishes the crates and the receiver, and creates the GitHub release from the
changelog section.

## License

plughost is licensed under either the Apache License, Version 2.0, or the MIT license, at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
