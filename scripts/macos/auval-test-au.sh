#!/bin/sh
# Validates the working AU test bundle (target/test-plugins/plughost-test-au.component, built by
# build-test-plugins.sh) with auval. auval finds units only in the system registry, so the bundle
# is installed in the user's Components folder for the run and removed after it.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
components="$HOME/Library/Audio/Plug-Ins/Components"
installed="$components/plughost-test-au.component"
log="$root/target/test-plugins/auval.log"
mkdir -p "$components"
rm -rf "$installed"
cp -R "$root/target/test-plugins/plughost-test-au.component" "$installed"
# The registrar reads the Components folders again when it restarts.
trap 'rm -rf "$installed"; killall -9 AudioComponentRegistrar 2>/dev/null || true' EXIT
killall -9 AudioComponentRegistrar 2>/dev/null || true
auval -v aufx ptau Plgh | tee "$log"
grep -q 'AU VALIDATION SUCCEEDED' "$log"
