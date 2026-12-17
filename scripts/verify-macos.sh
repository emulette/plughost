#!/bin/sh
# macOS counterpart of verify-windows.ps1: builds the test assets and helper, then runs the tests,
# formatting, Clippy, documentation and dependency checks. Stops at the first failure.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
run() {
    echo "> $*"
    "$@"
}
run scripts/build-test-plugins.sh
run scripts/build-helper.sh
# The remote sender's preview tests that play at the audio rate fail when the machine stalls the
# helper, as CI's shared runners do; CONTRIBUTING runs them locally.
run cargo test --workspace --all-features --locked -- --include-ignored --skip real_chain::playing::
run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
export RUSTDOCFLAGS='-D warnings'
run cargo doc --workspace --no-deps --all-features --locked
unset RUSTDOCFLAGS
run cargo deny --locked --all-features check licenses bans sources
