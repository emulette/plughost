#!/bin/sh
# Validates the working AU test bundles (target/test-plugins/plughost-test-au.component, an effect,
# and plughost-test-au-midi.component, a MIDI processor, built by build-test-plugins.sh) with
# auval. auval finds units only in the system registry, so the bundles are installed in the
# user's Components folder for the run and removed after it.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
components="$HOME/Library/Audio/Plug-Ins/Components"
bundles="plughost-test-au plughost-test-au-midi"
mkdir -p "$components"
for bundle in $bundles; do
    rm -rf "${components:?}/$bundle.component"
    cp -R "$root/target/test-plugins/$bundle.component" "$components/$bundle.component"
done
# The registrar reads the Components folders again when it restarts.
trap 'for bundle in $bundles; do rm -rf "${components:?}/$bundle.component"; done; killall -9 AudioComponentRegistrar 2>/dev/null || true' EXIT
killall -9 AudioComponentRegistrar 2>/dev/null || true
# validate <type> <subtype> <log>: runs auval on the unit and fails unless it passes
validate() {
    log="$root/target/test-plugins/$3"
    auval -v "$1" "$2" Plgh | tee "$log"
    grep -q 'AU VALIDATION SUCCEEDED' "$log"
}
validate aufx ptau auval.log
validate aumi ptmi auval-midi.log
