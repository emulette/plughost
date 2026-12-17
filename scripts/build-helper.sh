#!/bin/sh
# Builds the helper example as target/helper/PlughostHelper.app, or as target/helper/plughost-helper
# on Linux, and prints the executable path.
# With --audit it builds the real-time audit helper there instead (see plughost_core::audit),
# with RealtimeSanitizer, which the build downloads, watching its processing thread.
set -eu
root=$(cd "$(dirname "$0")/.." && pwd)
# rustup takes the toolchain from the working directory, so cargo runs from the repository.
cd "$root"
# The release profile strips debug information with rust-objcopy, which drops the padding that
# keeps the symbol string table 8-byte aligned, and dyld on macOS 27 refuses to load a binary
# whose string table is not aligned; the helper is built unstripped instead.
export CARGO_PROFILE_RELEASE_STRIP=none
features=
if [ "${1:-}" = "--audit" ]; then
    features="--features realtime-audit"
    export RTSAN_ENABLE=1
fi
# shellcheck disable=SC2086 # $features is empty or one option and its value.
cargo build --release --locked -p plughost-helper --example helper $features --manifest-path "$root/Cargo.toml" --target-dir "$root/target" >&2
mkdir -p "$root/target/helper"
cp "$root/target/release/examples/helper" "$root/target/helper/plughost-helper"
if [ "$(uname)" = Linux ]; then
    echo "$root/target/helper/plughost-helper"
    exit 0
fi
app="$root/target/helper/PlughostHelper.app"
if [ -n "$features" ]; then
    runtime=$(ls -t "$root"/target/release/build/rtsan-standalone-sys/*/out/libclang_rt.rtsan_osx_dynamic.dylib | head -1)
    "$root/scripts/macos/package-app.sh" "$root/target/helper/plughost-helper" "$app" com.studio.plughost.helper "$runtime" >&2
else
    "$root/scripts/macos/package-app.sh" "$root/target/helper/plughost-helper" "$app" com.studio.plughost.helper >&2
fi
echo "$app/Contents/MacOS/plughost-helper"
