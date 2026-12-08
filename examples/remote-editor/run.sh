#!/bin/sh
# Builds what the remote editor example needs (the helper, the test plugins and the receiver
# package's page) and starts it with the arguments given, such as --virtual-display or --listen.
# For macOS.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
"$root/scripts/build-helper.sh" >/dev/null
"$root/scripts/build-test-plugins.sh"
# The test plugins with editors; the others test hosts' handling of faults.
plugins="$root/target/remote-example-plugins"
rm -rf "$plugins"
mkdir -p "$plugins"
for bundle in plughost-test-editor.clap plughost-test-resizable.clap again.vst3; do
    cp -R "$root/target/test-plugins/$bundle" "$plugins/"
done
receiver="$root/packages/plughost-remote-receiver"
if [ ! -d "$receiver/node_modules" ]; then
    npm --prefix "$receiver" ci
fi
npm --prefix "$receiver" run build
exec cargo run --release --locked -p plughost-remote-example --manifest-path "$root/Cargo.toml" -- "$@"
