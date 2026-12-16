$ErrorActionPreference = 'Stop'
Set-Location -LiteralPath (Split-Path -Parent $PSScriptRoot)
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
$env:CARGO_HOME = Join-Path (Get-Location) '.cargo-home'
& cargo build -p noir-ui --locked --offline
if ($LASTEXITCODE -ne 0) { throw 'Не удалось собрать Noir Flow.' }
& (Join-Path (Get-Location) 'target/debug/noir-ui.exe')
