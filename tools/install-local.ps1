# PowerShell 7. Install a verified local build next to the workspace shortcut.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d{8}-\d{6}$')][string]$Build)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$release = Join-Path $root ".research/releases/$Build"
$source = @(Get-ChildItem -LiteralPath $release -Directory -Filter 'Noir-Flow-*-Portable-win64')
if ($source.Count -ne 1) { throw 'Expected one staged package' }
$source = $source[0].FullName
$destination = Join-Path $root "Noir Flow/$Build"
$shortcut = Join-Path $root 'Запустить Noir Flow.lnk'
$files = @('Noir Flow.exe','noir-core.exe','Manrope-OFL.txt','THIRD_PARTY.md','DEPENDENCIES.txt')
foreach ($notice in 'license-inventory.csv','available-notices.txt') {
    if (Test-Path -LiteralPath (Join-Path $source $notice) -PathType Leaf) { $files += $notice }
}
$checksums = Get-Content -Encoding ascii -LiteralPath (Join-Path $source 'SHA256SUMS.txt')
foreach ($file in $files) {
    $expected = (Get-FileHash -LiteralPath (Join-Path $source $file)).Hash + '  ' + $file
    if ($checksums -cnotcontains $expected) { throw "Invalid staged file: $file" }
}
$shell = New-Object -ComObject WScript.Shell
$link = $shell.CreateShortcut($shortcut)
if ((Test-Path -LiteralPath $shortcut) -and !$link.TargetPath.StartsWith((Join-Path $root 'Noir Flow\'),[StringComparison]::OrdinalIgnoreCase)) { throw 'Unrelated shortcut already exists' }
if (!(Test-Path -LiteralPath $destination)) {
    New-Item -ItemType Directory -Path $destination | Out-Null
    foreach ($file in $files) {
        Copy-Item -LiteralPath (Join-Path $source $file) -Destination (Join-Path $destination $file)
    }
}
foreach ($file in $files) {
    $expected = (Get-FileHash -LiteralPath (Join-Path $destination $file)).Hash + '  ' + $file
    if ($checksums -cnotcontains $expected) { throw "Invalid installed file: $file" }
}
if (Test-Path -LiteralPath (Join-Path $destination 'portable.flag')) { throw 'Unexpected portable mode' }
$player = Join-Path $destination 'Noir Flow.exe'
$link.TargetPath = $player
$link.WorkingDirectory = $destination
$link.Arguments = '--wave'
$link.Description = 'Noir Flow · Моя волна'
$link.IconLocation = "$player,0"
$link.Save()
$check = $shell.CreateShortcut($shortcut)
if ($check.TargetPath -ne $player -or $check.Arguments -ne '--wave') { throw 'Shortcut verification failed' }
[pscustomobject]@{Shortcut=$shortcut;Player=$player;Build=$Build}
