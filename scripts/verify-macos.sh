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
# Tests that need a display this machine may not have run where it has one: another display named by
# PLUGHOST_TEST_DISPLAY, and a session display for the remote sender, which
# PLUGHOST_TEST_SESSION_DISPLAY=1 says the machine has. Likewise the audio device that gives back what
# it plays, whose ID is PLUGHOST_TEST_LOOPBACK.
set --
if [ -z "${PLUGHOST_TEST_DISPLAY:-}" ]; then
    echo "skipped: a_dialog_opened_on_another_display_moves_into_the_region: PLUGHOST_TEST_DISPLAY is not set"
    set -- "$@" --skip a_dialog_opened_on_another_display_moves_into_the_region
fi
if [ "${PLUGHOST_TEST_SESSION_DISPLAY:-}" != 1 ]; then
    echo "skipped: a_viewer_sees_hears_and_works_a_session_the_application_opened_and_stores: PLUGHOST_TEST_SESSION_DISPLAY is not 1"
    set -- "$@" --skip a_viewer_sees_hears_and_works_a_session_the_application_opened_and_stores
fi
if [ -z "${PLUGHOST_TEST_LOOPBACK:-}" ]; then
    echo "skipped: what_a_loopback_plays_comes_back_after_the_latency_told: PLUGHOST_TEST_LOOPBACK is not set"
    set -- "$@" --skip what_a_loopback_plays_comes_back_after_the_latency_told
fi
run cargo test --workspace --all-features --locked -- --include-ignored "$@"
run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
export RUSTDOCFLAGS='-D warnings'
run cargo doc --workspace --no-deps --all-features --locked
unset RUSTDOCFLAGS
run cargo deny --locked --all-features check licenses bans sources
