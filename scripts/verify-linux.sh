#!/bin/sh
# Linux counterpart of verify-macos.sh: builds the test assets and helper, then runs the tests,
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
# A crash report handler such as Ubuntu's apport holds each crashed helper for about a second, one
# at a time. These scan tests crash helpers within their stall timeout, so they run one after the
# other, while no other test crashes one.
isolation=scanning_reports_classes_and_isolates_crashes_and_hangs
rescan=rescans_use_the_cache_and_exclude_bundles_that_keep_failing
run cargo test --workspace --all-features --locked -- --include-ignored --skip "$isolation" --skip "$rescan"
run cargo test -p plughost --all-features --locked --test isolation -- --include-ignored --test-threads=1 --exact "$isolation" "$rescan"
run cargo fmt --all -- --check
run cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
export RUSTDOCFLAGS='-D warnings'
run cargo doc --workspace --no-deps --all-features --locked
unset RUSTDOCFLAGS
# deny.toml names the macOS and Windows targets; this checks the crates Linux builds.
run cargo deny --locked --all-features --target x86_64-unknown-linux-gnu check licenses bans sources
