#!/bin/sh
# macOS counterpart of verify-windows.ps1: builds the test assets and helper, then runs every test,
# formatting, Clippy, documentation and dependency check. Stops at the first failure.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
run() {
    echo "> $*"
    "$@"
}
run scripts/build-test-plugins.sh
run scripts/macos/auval-test-au.sh
run scripts/build-helper.sh
# Moving a dialog in from another display needs a display besides the main one, which
# PLUGHOST_TEST_DISPLAY names, and a remote sender's session needs an active display that is
# neither built in nor the main one; set the variable only on a Mac that has both. CI runners have
# one display.
skip_display=
if [ -z "${PLUGHOST_TEST_DISPLAY:-}" ]; then
    echo "PLUGHOST_TEST_DISPLAY is unset: skipping the tests that need a second display"
    skip_display="--skip a_dialog_opened_on_another_display_moves_into_the_region --skip a_viewer_sees_hears_and_works_a_session_the_application_opened_and_stores"
fi
# shellcheck disable=SC2086 # the skips are words or none
run cargo test --workspace --locked -- --include-ignored $skip_display
run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --locked -- -D warnings
export RUSTDOCFLAGS='-D warnings'
run cargo doc --workspace --no-deps --locked
unset RUSTDOCFLAGS
run cargo deny --locked --all-features check licenses bans sources
