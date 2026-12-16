# Offline inventory of license files for the exact release dependency list.
[CmdletBinding()]
param([Parameter(Mandatory)][string]$Inventory)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$inventoryPath = (Resolve-Path -LiteralPath $Inventory).Path
$out = Split-Path $inventoryPath
$registry = Join-Path $root '.cargo-home/registry/src'
$sources = Get-ChildItem -LiteralPath $registry -Directory -Filter 'index.crates.io-*'
$lines = Get-Content -LiteralPath $inventoryPath -Encoding utf8
$missing = [Collections.Generic.List[string]]::new()
$notices = [Text.StringBuilder]::new()
$records = foreach ($line in $lines) {
    if (!$line.Trim()) { continue }
    if ($line -notmatch '^([\w-]+) v([\w.+-]+) \| (.+)$') { throw 'Unexpected inventory entry' }
    $crate = "$($Matches[1])-$($Matches[2])"
    $license = $Matches[3]
    $paths = @($sources | ForEach-Object {Join-Path $_.FullName $crate} | Where-Object {Test-Path -LiteralPath $_ -PathType Container})
    if ($paths.Count -ne 1) {throw "Missing or ambiguous source for $crate"}
    $files = @(Get-ChildItem -LiteralPath $paths[0] -File | Where-Object { $_.Name -match '^(LICEN[CS]E|COPYING|NOTICE)([-._].*)?$' -and !$_.LinkType -and $_.Length -lt 1MB } | Sort-Object Name)
    if (!$files) {$missing.Add($crate)}
    foreach ($file in $files) {
        [void]$notices.AppendLine("===== $crate / $($file.Name) =====")
        [void]$notices.AppendLine([IO.File]::ReadAllText($file.FullName))
    }
    [pscustomobject]@{Package=$crate;Declared=$license;Files=($files.Name -join ', ');ManualReview=(!$files)}
}
$records | Export-Csv -Encoding utf8 -LiteralPath (Join-Path $out 'license-inventory.csv')
[IO.File]::WriteAllText((Join-Path $out 'available-notices.txt'),$notices.ToString())
[pscustomobject]@{Packages=$records.Count;WithoutRootLicense=$missing.Count;Status='Inventory only'}
