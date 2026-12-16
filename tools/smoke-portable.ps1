# Smoke-test the extracted portable package in isolated demo mode.
# The current build embeds noir-core.exe as a library on a dedicated thread,
# so one process is started. A portable.flag makes it write Data beside the EXE.
[CmdletBinding()]
param([Parameter(Mandatory)][ValidatePattern('^\d{8}-\d{6}$')][string]$Build)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$release = Join-Path $root ".research/releases/$Build"
$folder = @(Get-ChildItem -LiteralPath (Join-Path $release 'verify') -Directory -Filter 'Noir-Flow-*-Portable-win64')
if ($folder.Count -ne 1) { throw 'Expected one extracted package' }
$folder = $folder[0].FullName
$exe = Join-Path $folder 'Noir Flow.exe'
if (!(Test-Path -LiteralPath $exe -PathType Leaf)) { throw 'Portable EXE is missing' }
if (!(Test-Path -LiteralPath (Join-Path $folder 'portable.flag') -PathType Leaf)) { throw 'Portable flag is missing' }
if (!(Select-String -Quiet -SimpleMatch 'portable.flag' -LiteralPath (Join-Path $folder 'README.txt'))) { throw 'README does not describe portable mode' }
if (Get-Process -Name 'Noir Flow' -ErrorAction SilentlyContinue | Where-Object { $_.Path -and $_.Path -eq $exe }) { throw 'This build is already running.' }
$data = Join-Path $folder 'Data'
if (Test-Path -LiteralPath $data) { throw 'Expected a clean extracted package without existing Data.' }
$ui = Start-Process -FilePath $exe -ArgumentList @('--demo','--smoke','--wave') -WorkingDirectory $folder -WindowStyle Hidden -PassThru
try {
    if (!$ui.WaitForExit(30000)) { throw 'UI smoke did not exit within 30 seconds' }
    if ($ui.ExitCode -ne 0) { throw "UI smoke failed with exit code $($ui.ExitCode)" }
    if (!(Test-Path -LiteralPath (Join-Path $data 'demo.sqlite3') -PathType Leaf)) { throw 'Portable data was not created beside the executable' }
    if (Get-Process -Id $ui.Id -ErrorAction SilentlyContinue) { throw 'Portable UI process is still alive after exit' }
} finally {
    if (!$ui.HasExited) { Stop-Process -InputObject $ui -ErrorAction SilentlyContinue }
}
Remove-Item -LiteralPath $data -Recurse -Force
Write-Output 'OK: portable demo started, wrote Data\demo.sqlite3 beside the EXE, exited 0 and cleaned the smoke data.'
