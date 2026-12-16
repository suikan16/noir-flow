# Verify only the newly packaged script, with a shortcut and installation inside a unique test folder.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d{8}-\d{6}$')][string]$Build)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$release = Join-Path $root ".research/releases/$Build"
$folder = @(Get-ChildItem -LiteralPath (Join-Path $release 'verify-setup') -Directory -Filter 'Noir-Flow-*-Setup-win64')
if ($folder.Count -ne 1) {throw 'Expected one setup build'}
$entry = Join-Path $folder[0].FullName 'Install.ps1'
$digest = (Get-FileHash -LiteralPath (Join-Path $folder[0].FullName 'payload/SHA256SUMS.txt')).Hash
$template = Get-Content -LiteralPath (Join-Path $PSScriptRoot 'portable/install-user.ps1.in') -Raw -Encoding utf8
$expected = $template.Replace('@BUILD@',$Build).Replace('@DIGEST@',$digest)
if ([IO.File]::ReadAllText($entry).TrimEnd() -cne $expected.TrimEnd()) {throw 'Unexpected setup script'}
$fixture = Join-Path $release ('test-install-' + [guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $fixture | Out-Null
& {
    . $entry -VerifyOnly
    $path = Join-Path $fixture 'Programs'
    $linkPath = Join-Path $fixture 'Noir Flow.lnk'
    Install-NoirFlowUser -Base $path -Shortcut $linkPath
    Install-NoirFlowUser -Base $path -Shortcut $linkPath
    $link = (New-Object -ComObject WScript.Shell).CreateShortcut($linkPath)
    $install = Join-Path $path $Build
    if ($link.Arguments -ne '--wave' -or $link.WorkingDirectory -ne $install -or $link.TargetPath -ne (Join-Path $install 'Noir Flow.exe')) {throw 'Unexpected shortcut target'}
    if (Test-Path -LiteralPath (Join-Path $install 'portable.flag')) {throw 'Unexpected portable mode'}
    $file = Join-Path $install 'DEPENDENCIES.txt'
    Add-Content -LiteralPath $file -Value 'test-only invalid checksum'
    $refused = $false
    try { Install-NoirFlowUser -Base $path -Shortcut $linkPath }
    catch {
        if ($_.Exception.Message -notlike '*DEPENDENCIES.txt*') { throw }
        $refused = $true
    }
    if (!$refused) {throw 'Invalid installation accepted'}
    Write-Output 'OK isolated user install, existing version, shortcut and checksum rejection'
}