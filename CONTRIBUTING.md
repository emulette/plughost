# Contributing to plughost

Thank you for helping. This guide covers how to report problems, how to make and check a change,
and what a pull request needs. Everyone taking part follows the
[Code of Conduct](CODE_OF_CONDUCT.md). Coding agents also follow [AGENTS.md](AGENTS.md); where this
guide is more specific, it wins.

## Issues

- **Bugs.** Use the bug report form. Give the plughost version, the OS and architecture, the plugin
  format, and the plugin and its version. A `plughost check <bundle> --json` report of the failing
  plugin is often the quickest reproduction.
- **Features.** Describe the problem before the API. For a new public API or a change in
  behavior, open an issue and agree on the design before writing the code.
- **Vulnerabilities.** Do not open a public issue. Report them as [SECURITY.md](SECURITY.md)
  describes.

## Setting up

You need a repository checkout. Build scripts and test plugins are not in the published crates.

- The toolchain in `rust-toolchain.toml`, with rustfmt and Clippy. The minimum supported Rust
  version is the workspace's `rust-version`.
- macOS 15 or newer on Apple Silicon: full Xcode and CMake. Set `DEVELOPER_DIR` if the active
  developer directory points to Command Line Tools.
- Windows x64: the MSVC Rust toolchain, Visual Studio C++ build tools, the Windows SDK, CMake and
  PowerShell 7.
- `cargo-deny` 0.20.2 and Python 3.9 or newer.

The asset scripts download a pinned VST3 SDK archive into `.vst3sdk/`, or use a complete SDK named
by `VST3_SDK_DIR`.

## Checking a change

The verify scripts run what CI's verify job runs: they build the test plugins and the helper, then
run every test, rustfmt, Clippy, rustdoc and cargo-deny, stopping at the first failure.

```sh
scripts/verify-macos.sh                              # macOS
pwsh -NoProfile -File scripts/verify-windows.ps1     # Windows
```

The tests open native editor windows and crash and hang helpers on purpose, so they need a desktop
session. They use only the fixtures in `test-plugins/` and Apple's system Audio Units; never make a
test depend on a commercial plugin. While you work, run the narrowest test first, for example
`cargo test -p plughost --test <name> -- --include-ignored`, after building the fixtures and helper
with `scripts/build-test-plugins.sh` and `scripts/build-helper.sh` (`.ps1` on Windows).

CI also runs these. Run the ones your change touches:

- **Feature subsets of `plughost-formats`**: Clippy with `--no-default-features` and each of
  `--features vst3`, `clap` and `au` (macOS); the commands are in `.github/workflows/ci.yml`.
- **Realtime audit**, when you touch the realtime path:
  `cargo test -p plughost --locked --features realtime-audit --test realtime_audit -- --include-ignored`
  with `RTSAN_ENABLE=1` on macOS.
- **Packaged crates**, when you change a manifest, packaging or the helper's deployment:
  `python3 scripts/package-consumer.py` (`python` on Windows).
- **Fuzzing**, when you change a parser: `python3 fuzz/run.py --seconds 60` with a nightly
  toolchain and `cargo-fuzz`; see `fuzz/README.md`.

A failure you can reproduce on `main` without your change is not yours: say so in the pull request
instead of working around it.

## Making a change

- **Scope.** One logical change per pull request. Report unrelated problems you find instead of
  fixing them in the same change.
- **Tests.** A behavior change comes with tests, and a bug fix with a test that fails without it.
  Test through the public API in the style of the neighboring tests.
- **Public API.** plughost follows [Semantic Versioning](https://semver.org/); while it is 0.x, a
  breaking change raises the minor version. Changed defaults, errors and output count as API.
- **Helper protocol.** The application and the helper must run the same version. A change to the
  messages between them is a breaking change for deployed applications; note it in the changelog.
- **Documentation.** Public items have rustdoc that states the contract. Update the README,
  `llms.txt`, crate READMEs and examples that describe what you changed.
- **Changelog.** A user-visible change gets one line under `## [Unreleased]` in `CHANGELOG.md`, in
  the right Keep a Changelog section, written for users. Internal changes get none.
- **Dependencies.** Discuss a new dependency in an issue first. It must have a license that
  `deny.toml` allows (permissive licenses only), support the minimum supported Rust version, and
  change only the lockfile entries it needs.
- **`unsafe`.** Every `unsafe` block has a `// SAFETY:` comment and every `unsafe fn` a `# Safety`
  section. Safe functions stay sound for any input.

## Commit messages

Follow the history:

- A summary line in the imperative mood, capitalized, with no trailing period and no type prefix,
  at most 72 characters, for example `Validate a block once per boundary with one shared check`.
- A blank line, then a body wrapped at 72 characters that explains what changed and why, when the
  summary is not enough. A `Checked:` paragraph can say how the change was verified.
- Trailers last, such as `Co-Authored-By:`.

## AI-assisted contributions

AI tools are welcome. The person who submits the contribution is its author and is responsible for
it:

- Read and understand every line you submit, run the checks above yourself, and be ready to explain
  and change the code in review.
- Disclose the assistance: add a `Co-Authored-By:` trailer naming the tool or model to commits it
  helped write, and say in the pull request what it did.
- Verify before you post. Do not submit issues, vulnerability reports or review comments that you
  have not reproduced or checked yourself.
- Submit only what you have the right to license under the project's terms, and check that
  generated code does not reproduce code under an incompatible license.
- Agents work within the boundaries in [AGENTS.md](AGENTS.md): they do not commit, push, open
  issues or pull requests, or post comments without the person's review.

## Pull requests

- Branch from `main` and fill in the pull request template. Link the issue the change fixes.
- Keep the description short and factual. Flag breaking changes, and say which platforms you
  verified on: CI runs on both macOS and Windows, but some checks need a real desktop or audio
  device.
- CI must pass. Update the branch when it conflicts with `main`.

## Releases

The maintainer cuts releases. The workspace version and every place that names it move together,
the `Unreleased` changelog section becomes a dated `## [X.Y.Z] - YYYY-MM-DD` heading, and CI and the
Maintenance workflow, which runs against fresh dependencies and advisories, pass on the commit to be
tagged. Pushing the tag `vX.Y.Z` runs the Release workflow, which requires those two runs to have
passed on the tagged commit, publishes the crates to crates.io in dependency order and creates the
GitHub release from the changelog section.

## License

plughost is licensed under either the Apache License, Version 2.0, or the MIT license, at your
option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in this project by you, as defined in the Apache-2.0 license, shall be dual licensed as
above, without any additional terms or conditions.
