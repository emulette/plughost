# AGENTS.md

Guidance for coding agents working on this open-source library or framework. It replaces any
AGENTS.md in a parent directory. The repository's CONTRIBUTING guide, tool configuration and CI
are the source of truth: where they say something more specific than this file, follow them.

## Commands

- Use the pinned toolchain (`rust-toolchain.toml`) and the committed lockfile (`--locked`).
- The workflows in `.github/workflows` define the required checks. Run the ones your change
  affects, with the same flags. In a Rust workspace they are usually:

  ```sh
  cargo fmt --all --check
  cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
  cargo test --workspace --all-features --locked
  RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
  ```

- Run the narrowest relevant test first, then widen to the crate and the workspace.
- Treat every failure and warning as yours until you have reproduced it on the base branch.
- If two different fixes for the same failure have not worked, stop and report what you tried.

## Changes

- Make one logical change. Leave unrelated renames, reformatting, refactors and fixes out, and
  report what you noticed instead.
- Do not move code and change its behavior in one step. Move first with no behavior change, then
  change. Report the two apart and, when asked to commit, commit them apart.
- Read the surrounding code first and follow its patterns. Reuse an existing helper or test
  utility before writing a new one.
- Read a definition before you call it.
- Confirm a bug's cause in the code before fixing it, even when you were told where it is.
- Before removing or loosening a check, find out what it prevents. If the check stays and the code
  does not say why, add a comment that does.
- Add nothing speculative: no abstraction, option, fallback or compatibility path without a
  demonstrated need.
- Formatting and style are whatever the project's formatter and linter enforce.
- Edit the generator, not generated files, then regenerate.
- When you finish, report what changed, what you verified and what you could not verify, and
  list every public item you added, changed or removed.

## Public API and versioning

- Versions follow [Semantic Versioning](https://semver.org/). For Rust, Cargo's
  [SemVer compatibility](https://doc.rust-lang.org/cargo/reference/semver.html) reference
  defines what is a breaking change.
- Keep new items private or `pub(crate)` unless users need them. Every public item, re-export
  and feature flag is a long-term commitment.
- Behavior is part of the API. A changed default, error condition, or serialized or printed
  output can break users even when no signature changes.
- Deprecate before removing: mark the item `#[deprecated]` with a note that names the
  replacement, and remove it only in a later breaking release.
- Feature flags are additive: enabling one never removes or changes existing functionality.
- The minimum supported Rust version (`rust-version`) is part of the contract. Do not use
  newer language or library features.
- Design public items by the
  [Rust API Guidelines](https://rust-lang.github.io/api-guidelines/checklist.html).

## Rust code

- A crate depends only on crates in lower layers; a dev-dependency may also be in its own layer.
  Layers, lowest first: `plughost-thread`; `plughost-core`, `plughost-device`; `plughost`,
  `plughost-capture`, `plughost-for-asio`, `plughost-formats`; `plughost-helper`,
  `plughost-remote-sender`; `plughost-cli`, `plughost-remote-example`. The test plug-ins depend on
  none of them; only they and `plughost-formats` use clack and vst3.
- Return `Result` for failures a caller can cause or handle. Panic only on bugs, and keep
  `unwrap` and `expect` off paths that input can reach.
- Treat numbers from files, hosts and users as hostile: `get()` over `[i]`, checked or saturating
  arithmetic for lengths and counts, a cap before allocating, and a finite check before casting a
  float. A number that fails becomes a returned error or a clamped value, never an `unwrap` or
  `expect`.
- Validate a value once, where it enters from a source this build does not control. Code that
  receives a value this build already validated does not check it again; where the assumption is
  not obvious, state it with `debug_assert!`. The app does not trust messages from the helper,
  which runs plug-in code.
- Work around a plug-in's wrong value or call only where a real plug-in was seen to make it. What
  only a contrived plug-in does, and the helper's isolation contains, is that plug-in's bug: do not
  add a check for it or list it as a defect. The checks already there stay.
- Define errors as types in the crate's `errors.rs`; the message belongs to the variant. Do not
  make a constant for a message used in one place or for an `expect` text.
- Name limits and tuning values by purpose and unit, and state beside a non-obvious number how it
  was chosen or derived.
- Library crates do not print and do not install a logger; they log through the `log` or
  `tracing` facade.
- Avoid `unsafe`. Where it is needed, each `unsafe` block has a `// SAFETY:` comment, each
  `unsafe fn` has a `# Safety` section, and every safe function stays sound for any input.

## Tests

- A behavior change comes with tests. A bug fix comes with a test that fails without the fix; run it
  once with the fix reverted to see it fail. Add the case to an existing test or table first, and
  write a new test function or file only when no test covers that behavior at its level.
- Test observable behavior through the public API where practical, in the style of the
  neighboring tests.
- Keep tests deterministic: no network, no fixed sleeps, no reliance on test order or timing.
- Add a test only if you can name a plausible change that breaks it and that no other test catches.
- Test each behavior once, at the level closest to it. Do not assert it again in another test
  file, layer, language binding or the package consumer check.
- Test what this project does, not the platform, a dependency or the CI configuration.
- Do not read source, documentation or workflow files as text in a test.
- Assert error kinds or codes, not message text, unless the text is the contract.
- Assert relations ("louder than", "within", "unchanged"), not exact values that are tuning choices.
  Exact values are for specifications and deliberate output locks.
- A performance claim needs benchmark results from before and after the change.
- Removing a test that repeats another or cannot fail is not weakening a check. Say in the commit
  body what still catches the change it guarded.

## Documentation and changelog

- Public items have doc comments that state the contract, with `# Errors`, `# Panics` and
  `# Safety` sections where they apply. Doc examples compile and run as tests.
- Each fact has one source; other places link to it instead of restating it. `llms.txt` holds an
  index and what spans several types, and links to the rest.
- Update the README, guides and examples that describe behavior you changed.
- Comments explain why, not what. Describe the code as it is: no change history, and nothing
  that refers to this conversation or to a review.
- A user-visible change gets an entry under `Unreleased` in `CHANGELOG.md`, in
  [Keep a Changelog](https://keepachangelog.com/) form (Added, Changed, Deprecated, Removed,
  Fixed, Security) and written for users. Internal changes get none. An entry is one sentence,
  with a phrase on how to migrate where needed; the cause and history go in the commit body.

## CI and process

- Do as much verification as well-maintained open-source projects in the same field do, and no
  more. CI is one workflow that builds, tests and lints each push and pull request. The release
  workflow checks that the tag matches the version, then builds and publishes.
- Do not add scheduled or maintenance workflows, gates on other workflows' results, post-publish
  checks, or matrix entries for platforms and versions that do not behave differently.
- Do not add consistency checkers, evidence records, measurement logs, progress tables, or
  checklist items for what CI already enforces. Git history and the CHANGELOG are the record.

## Dependencies and security

- A new dependency needs a clear benefit, a license compatible with the project's, and
  support for the MSRV. Change only the lockfile entries the task needs.
- Copy code from another project only when its license allows it, and keep its notice.
- Report a suspected vulnerability privately, as `SECURITY.md` describes, not in a public
  issue, pull request or commit message.
- In GitHub Actions, pin actions to a full commit SHA, declare minimal `permissions`, and keep
  untrusted input (titles, branch names) out of `run:` scripts. Do not check out pull-request
  code under `pull_request_target`.

## Git and pull requests

- Follow the commit message convention of the repository's history and CONTRIBUTING guide.
- A commit body states the demand or symptom that the change answers.
- Use the pull request template, link the issue it fixes, keep the description short and
  factual, and flag breaking changes.
- Leave changes in the working tree that are not yours as they are.
- Follow the project's policy on AI-assisted contributions. Where it has none, the user reviews
  every change and all text before it is posted, and the pull request discloses the AI
  assistance.

## Boundaries

Ask first:

- Breaking a released public API, or raising the MSRV.
- Adding a dependency.
- Changing CI workflows, release configuration or license files.
- A refactor larger than the task needs.

Never:

- Commit, push, tag, publish or change a version number unless asked.
- Open or comment on an issue or pull request without the user's review, or add
  `Signed-off-by` for them.
- Delete, skip or weaken a test, or suppress a lint, to make a check pass.
- Commit secrets, credentials or signing keys.
