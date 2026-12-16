[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d{8}-\d{6}$')][string]$Build)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$release = Join-Path $root ".research/releases/$Build"
$source = @(Get-ChildItem -LiteralPath $release -Directory -Filter 'Noir-Flow-*-Portable-win64')
if ($source.Count -ne 1) {throw 'Expected one staged package'}
$setup = Join-Path $release ($source[0].Name.Replace('-Portable-', '-Setup-'))
$payload = Join-Path $setup 'payload'
New-Item -ItemType Directory -Path $payload | Out-Null
foreach ($file in 'Noir Flow.exe','noir-core.exe','Manrope-OFL.txt','THIRD_PARTY.md','DEPENDENCIES.txt','available-notices.txt','license-inventory.csv') {
    Copy-Item -LiteralPath (Join-Path $source[0].FullName $file) -Destination $payload
}
$manifest = Join-Path $payload 'SHA256SUMS.txt'
$files = Get-ChildItem -LiteralPath $payload -File | Sort-Object Name
$checksums = Get-Content -Encoding ascii -LiteralPath (Join-Path $source[0].FullName 'SHA256SUMS.txt')
$lines = foreach ($file in $files) {
    $line = (Get-FileHash -LiteralPath $file.FullName).Hash + '  ' + $file.Name
    if ($checksums -cnotcontains $line) {throw 'Mismatch with staged portable package'}
    $line
}
$lines | Set-Content -LiteralPath $manifest -Encoding ascii
$digest = (Get-FileHash -LiteralPath $manifest).Hash
$template = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'portable/install-user.ps1.in') -Raw -Encoding utf8
$template.Replace('@BUILD@',$Build).Replace('@DIGEST@',$digest) | Set-Content -LiteralPath (Join-Path $setup 'Install.ps1') -Encoding utf8BOM
Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'portable/SETUP.txt') -Destination (Join-Path $setup 'README.txt')
Compress-Archive -LiteralPath $setup -DestinationPath "$setup.zip" -CompressionLevel Optimal
$verify = Join-Path $release 'verify-setup'
Expand-Archive -LiteralPath "$setup.zip" -DestinationPath $verify
$entry = Join-Path $verify ((Split-Path $setup -Leaf) + '/Install.ps1')
if ((Get-FileHash -LiteralPath $entry).Hash -ne (Get-FileHash -LiteralPath (Join-Path $setup 'Install.ps1')).Hash) {throw 'Unexpected setup script'}
& $entry -VerifyOnly
[pscustomobject]@{Archive="$setup.zip"; SHA256=(Get-FileHash -LiteralPath "$setup.zip").Hash}
