#!/bin/sh
# Validates the working AU test bundles (target/test-plugins/plughost-test-au.component, an effect,
# and plughost-test-au-midi.component, a MIDI processor, built by build-test-plugins.sh) with
# auval. auval finds units only in the system registry, by their codes, so the bundles are
# installed in the user's Components folder, where the registry sees them arrive, for the run and
# removed after it. No other bundle declares their manufacturer code, Plgh.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
components="$HOME/Library/Audio/Plug-Ins/Components"
bundles="plughost-test-au plughost-test-au-midi"
mkdir -p "$components"
trap 'for bundle in $bundles; do rm -rf "${components:?}/$bundle.component"; done' EXIT
for bundle in $bundles; do
    rm -rf "${components:?}/$bundle.component"
    ditto "$root/target/test-plugins/$bundle.component" "$components/$bundle.component"
done
# validate <type> <subtype> <log>: runs auval on the unit once the registry has it, and fails
# unless it passes. The registry takes a moment to see a bundle installed; until then auval does
# not find the unit.
validate() {
    log="$root/target/test-plugins/$3"
    attempt=1
    while auval -v "$1" "$2" Plgh >"$log" 2>&1
        grep -q "didn't find the component" "$log" && [ "$attempt" -lt 10 ]; do
        attempt=$((attempt + 1))
        sleep 1
    done
    cat "$log"
    grep -q 'AU VALIDATION SUCCEEDED' "$log"
}
validate aufx ptau auval.log
validate aumi ptmi auval-midi.log
