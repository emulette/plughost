# Windows counterpart of build-helper.sh. Prints the helper executable path. With -Audit it builds
# the real-time audit helper instead, which counts the host's allocations on its processing
# thread (see plughost_core::audit).
param([switch]$Audit)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
# rustup takes the toolchain from the working directory, so cargo runs from the repository.
function Invoke-Cargo {
    Push-Location $root
    try { & cargo @args } finally { Pop-Location }
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
$features = if ($Audit) { @('--features', 'realtime-audit') } else { @() }
Invoke-Cargo build --release --locked -p plughost-helper --example helper @features --manifest-path "$root/Cargo.toml" --target-dir "$root/target"
New-Item -ItemType Directory -Force "$root/target/helper" | Out-Null
Copy-Item -LiteralPath "$root/target/release/examples/helper.exe" -Destination "$root/target/helper/plughost-helper.exe"
Write-Output "$root/target/helper/plughost-helper.exe"
