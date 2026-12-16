param([switch]$SkipBuild)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Push-Location $root
try {
    $env:PATH = "$env:USERPROFILE/.cargo/bin;" + $env:PATH
    $localCargo = Join-Path $root '.cargo-home'
    if (Test-Path -LiteralPath $localCargo) { $env:CARGO_HOME = $localCargo }
    $metadata = cargo metadata --no-deps --format-version 1 --locked
    if ($LASTEXITCODE -ne 0) { throw 'Cargo metadata failed' }
    $version = (($metadata | ConvertFrom-Json).packages | Where-Object name -eq 'noir-ui').version
    if ($version -notmatch '^\d+\.\d+\.\d+(-[0-9A-Za-z.-]+)?$') { throw 'Invalid workspace version' }
    $staged = Join-Path $root 'target/release/noir-flow-staged.exe'
    if (-not $SkipBuild) {
        cargo rustc -p noir-ui --bin noir-ui --release --locked -- --emit=link=target/release/noir-flow-staged.exe
        if ($LASTEXITCODE -ne 0) { throw 'Release build failed' }
    }
    if (-not (Test-Path -LiteralPath $staged)) { throw 'Staged executable is missing' }
    $builtVersion = (Get-Item -LiteralPath $staged).VersionInfo.ProductVersion
    if ($builtVersion -ne $version) { throw "Staged version $builtVersion does not match $version" }
    $destination = Join-Path $root "dist/$version"
    New-Item -ItemType Directory -Path $destination -Force | Out-Null
    $app = Join-Path $destination 'Noir Flow.exe'
    Copy-Item -LiteralPath $staged -Destination $app -Force
    $hash = (Get-FileHash -LiteralPath $app -Algorithm SHA256).Hash
    "$hash  Noir Flow.exe" | Set-Content -LiteralPath (Join-Path $destination 'SHA256SUMS.txt')
    Write-Output $app
} finally { Pop-Location }
