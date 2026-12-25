#requires -Version 7.0
# Windows counterpart of verify-macos.sh: builds the test assets and helper, then runs the tests,
# Clippy and documentation. Formatting and the dependency check do not depend on the platform, so
# verify-macos.sh alone runs them. Stops at the first failure.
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
    # The runs that play need an active output device, which hosted runners lack: the registry is
    # read, as the audio API cannot be asked before the tests start.
    $render = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\MMDevices\Audio\Render'
    $playing = Get-ChildItem $render -ErrorAction SilentlyContinue |
        Where-Object { (Get-ItemProperty $_.PSPath -ErrorAction SilentlyContinue).DeviceState -eq 1 }
    $skip = @()
    if (-not $playing) {
        Write-Output 'skipped: plughost run''s tests that play (output_device::): no active audio output device'
        $skip = @('--skip', 'output_device::')
    }
    $unset = @('PLUGHOST_TEST_LOOPBACK', 'PLUGHOST_TEST_LOOPBACK_INPUT') |
        Where-Object { -not [Environment]::GetEnvironmentVariable($_) }
    if ($unset) {
        Write-Output "skipped: loopback_device: not set: $($unset -join ', ')"
        $skip += @('--skip', 'loopback_device::')
    }
    if (-not $env:PLUGHOST_TEST_ASIO) {
        Write-Output 'skipped: asio_driver: not set: PLUGHOST_TEST_ASIO'
        $skip += @('--skip', 'asio_driver::')
    }
    Invoke-Step 'cargo' (@('test', '--workspace', '--all-features', '--locked', '--', '--include-ignored') + $skip)
    Invoke-Step 'cargo' @('clippy', '--workspace', '--all-targets', '--all-features', '--locked', '--', '-D', 'warnings')
    $env:RUSTDOCFLAGS = '-D warnings'
    Invoke-Step 'cargo' @('doc', '--workspace', '--no-deps', '--all-features', '--locked')
    Remove-Item Env:RUSTDOCFLAGS
}
finally {
    Pop-Location
}
