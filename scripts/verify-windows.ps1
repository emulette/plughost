#requires -Version 7.0
# Windows counterpart of verify-macos.sh: builds the test assets and helper, then runs every test,
# formatting, Clippy, documentation and dependency check. Stops at the first failure.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent

function Invoke-Step {
    param([string]$Program, [string[]]$Arguments)
    Write-Output "> $Program $($Arguments -join ' ')"
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}

Push-Location $root
try {
    Invoke-Step 'pwsh' @('-NoProfile', '-File', "$PSScriptRoot/build-test-plugins.ps1")
    Invoke-Step 'pwsh' @('-NoProfile', '-File', "$PSScriptRoot/build-helper.ps1")
    # The realtime offline-equivalence tests allow no late quantum, which a loaded machine misses;
    # they run with the realtime gate on real hardware.
    $skip = @('--skip', 'realtime_output_is_the_offline_output_latency_quanta_later')
    # `plughost run` plays through the default output device, which needs an active render
    # endpoint; hosted runners have none.
    $render = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render'
    $active = @(Get-ChildItem $render -ErrorAction SilentlyContinue |
        Where-Object { (Get-ItemProperty $_.PSPath).DeviceState -eq 1 })
    if ($active.Count -eq 0) {
        Write-Output 'No active audio output device: skipping the plughost run tests that play'
        $skip += @('--skip', 'a_timed_run_ends_after_its_seconds_and_saves_the_state',
            '--skip', 'the_plugin_plays_with_a_transport_that_plays_at_the_tempo_and_meter_given',
            '--skip', 'the_run_reports_the_processing_time_of_a_plugin_that_takes_long')
    }
    Invoke-Step 'cargo' (@('test', '--workspace', '--locked', '--', '--include-ignored') + $skip)
    Invoke-Step 'cargo' @('fmt', '--all', '--', '--check')
    Invoke-Step 'cargo' @('clippy', '--workspace', '--all-targets', '--locked', '--', '-D', 'warnings')
    $env:RUSTDOCFLAGS = '-D warnings'
    Invoke-Step 'cargo' @('doc', '--workspace', '--no-deps', '--locked')
    Remove-Item Env:RUSTDOCFLAGS
    Invoke-Step 'cargo' @('deny', '--locked', '--all-features', 'check', 'licenses', 'bans', 'sources')
}
finally {
    Pop-Location
}
