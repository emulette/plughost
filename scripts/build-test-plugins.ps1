# Windows x64 assets for the same integration suite as build-test-plugins.sh.
# VST3_SDK_DIR can point to an existing complete SDK; otherwise use the official SDK archive.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
# rustup takes the toolchain from the working directory, so cargo runs from the repository.
function Invoke-Cargo {
    Push-Location $root
    try { & cargo @args } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
$out = "$root/target/test-plugins"
New-Item -ItemType Directory -Force $out | Out-Null

# One binary; the plugin picks its variant from the name of the module the host loads.
Invoke-Cargo build --release --locked -p plughost-test-delay --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
foreach ($variant in @('delay', 'crash-in-process', 'hang-in-process', 'crash-on-scan', 'hang-on-scan', 'noop-reset', 'latency-overflow', 'large-state', 'stall-main-thread', 'arrangement-false', 'editor', 'restart-on-activate', 'timers', 'latency-change', 'thread-check', 'start-failure', 'flush-request', 'mpe-ports', 'context-required', 'mapping-probe', 'crash-on-destroy', 'no-factory', 'slow-unload', 'stall-in-process', 'stall-in-state', 'float-mode', 'slow-load', 'reset-failure', 'meters', 'transport', 'slow-process', 'repaint', 'lying-size', 'block-steps', 'hot', 'dc', 'endless', 'crash-on-truncated-state', 'resizable', 'refuse-writes', 'unrecoverable', 'block-start-automation', 'unseeded-noise', 'midi-learn', 'busy-process', 'support-folder', 'square', 'subnormal-cost', 'sleepwalk', 'slotted-choice', 'faint-steps', 'ringing', 'lfo', 'semantics', 'track-info', 'modulation', 'thread-pool', 'sticky-latency', 'compatibility', 'late-state')) {
    foreach ($extension in @('vst3', 'clap')) {
        Copy-Item -LiteralPath "$root/target/release/plughost_test_delay.dll" -Destination "$out/plughost-test-$variant.$extension"
    }
}
Invoke-Cargo build --release --locked -p plughost-test-synth --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
foreach ($extension in @('vst3', 'clap')) {
    Copy-Item -LiteralPath "$root/target/release/plughost_test_synth.dll" -Destination "$out/plughost-test-synth.$extension"
}

Invoke-Cargo build --release --locked -p plughost-test-presets --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
Copy-Item -LiteralPath "$root/target/release/plughost_test_presets.dll" -Destination "$out/plughost-test-presets.clap"

Invoke-Cargo build --release --locked -p plughost-test-routing --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
foreach ($extension in @('vst3', 'clap')) {
    Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing.$extension"
}
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-faults.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-fixed-ports.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-untyped.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-counts.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-restart-on-activate.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-note-effect.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-latency.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-mpe.clap"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-strict.vst3"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-no-controller.vst3"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-forgets-bypass.vst3"
Copy-Item -LiteralPath "$root/target/release/plughost_test_routing.dll" -Destination "$out/plughost-test-routing-ramps.vst3"

$vst3sdk = "$root/.vst3sdk"
$samples = @('again', 'again-simple', 'adelay', 'note-expression-synth', 'host-checker', 'utf16-name')
# The sample plugins built from the pinned SDK are kept here and reused while every one is present;
# an SDK that VST3_SDK_DIR names is always built.
$built = "$vst3sdk/plugins-3.8.1-build-84"
$missing = @($samples | Where-Object { -not (Test-Path -LiteralPath "$built/$_.vst3") })
if ($env:VST3_SDK_DIR -or $missing.Count -gt 0) {
    $sdk = $env:VST3_SDK_DIR
    if (-not $sdk) {
        $sdk = "$vst3sdk/VST_SDK/vst3sdk"
        if (-not (Test-Path -LiteralPath "$sdk/CMakeLists.txt")) {
            New-Item -ItemType Directory -Force $vst3sdk | Out-Null
            $archive = "$vst3sdk/vst-sdk.zip"
            $url = 'https://download.steinberg.net/sdk_downloads/vst-sdk_3.8.1_build-84_2026-08-11.zip'
            # A cached archive is reused only while it matches the pinned hash; anything else, such
            # as an interrupted download, is replaced.
            $hash = '64965F1B74E08A6D4087A35AF7A716F4DCFF5852C66AD7EE13F1C47E79C1AB77'
            if (-not (Test-Path -LiteralPath $archive) -or (Get-FileHash -LiteralPath $archive -Algorithm SHA256).Hash -ne $hash) {
                Invoke-WebRequest -Uri $url -OutFile "$archive.part"
                if ((Get-FileHash -LiteralPath "$archive.part" -Algorithm SHA256).Hash -ne $hash) {
                    Remove-Item -LiteralPath "$archive.part"
                    throw 'The downloaded VST3 SDK archive does not match the pinned SHA256.'
                }
                Move-Item -LiteralPath "$archive.part" -Destination $archive -Force
            }
            Expand-Archive -LiteralPath $archive -DestinationPath $vst3sdk -Force
        }
    }
    $build = "$vst3sdk/build-windows"
    & cmake -S $sdk -B $build -A x64 -DSMTG_CREATE_PLUGIN_LINK=OFF -DSMTG_RUN_VST_VALIDATOR=OFF
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    & cmake --build $build --config Release --target again again-simple adelay note-expression-synth host-checker utf16-name --parallel 4
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
    if ($env:VST3_SDK_DIR) {
        $built = "$build/VST3/Release"
    }
    else {
        # Kept only once complete, so an interrupted copy is built again.
        foreach ($stale in @($built, "$built.part")) {
            if (Test-Path -LiteralPath $stale) { Remove-Item -LiteralPath $stale -Recurse -Force }
        }
        New-Item -ItemType Directory -Force "$built.part" | Out-Null
        foreach ($name in $samples) {
            Copy-Item -LiteralPath "$build/VST3/Release/$name.vst3" -Destination "$built.part" -Recurse
        }
        Move-Item -LiteralPath "$built.part" -Destination $built
    }
}
foreach ($name in $samples) {
    Copy-Item -LiteralPath "$built/$name.vst3" -Destination $out -Recurse -Force
}
Write-Output $out
