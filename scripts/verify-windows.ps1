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
    Invoke-Step 'cargo' @('test', '--workspace', '--all-features', '--locked', '--', '--include-ignored')
    Invoke-Step 'cargo' @('clippy', '--workspace', '--all-targets', '--all-features', '--locked', '--', '-D', 'warnings')
    $env:RUSTDOCFLAGS = '-D warnings'
    Invoke-Step 'cargo' @('doc', '--workspace', '--no-deps', '--all-features', '--locked')
    Remove-Item Env:RUSTDOCFLAGS
}
finally {
    Pop-Location
}
