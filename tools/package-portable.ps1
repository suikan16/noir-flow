# Windows PowerShell 7. Build from the repository root, offline.
param([switch]$UseStaged)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Set-Location -LiteralPath $root
$env:CARGO_HOME = Join-Path $root '.cargo-home'
$env:PATH = "$env:USERPROFILE\.cargo\bin;" + $env:PATH
$version = (Select-String -Path Cargo.toml -Pattern '^version = "([^"]+)"').Matches[0].Groups[1].Value
$target = (rustc -vV | Select-String '^host: ').Line.Substring(6)
if ($target -notlike 'x86_64-pc-windows-*') { throw 'Expected a Windows x64 build' }
$dir = Join-Path $root ('.research/releases/' + (Get-Date -Format 'yyyyMMdd-HHmmss'))
$package = Join-Path $dir "Noir-Flow-$version-Portable-win64"
New-Item -ItemType Directory -Path $package | Out-Null
foreach ($name in 'noir-core','noir-ui') {
    $exe = Join-Path $root "target/release/$name.staged.exe"
    if (!$UseStaged) {
        cargo rustc --release --locked --offline -p $name --bin $name -- "--emit=link=$exe"
        if ($LASTEXITCODE) { throw "Build failed for $name" }
    }
    $dest = if ($name -eq 'noir-ui') { 'Noir Flow.exe' } else { "$name.exe" }
    Copy-Item -LiteralPath $exe -Destination (Join-Path $package $dest)
}
Copy-Item -LiteralPath 'assets/fonts/Manrope-OFL.txt','docs/THIRD_PARTY.md','tools/portable/README.txt' -Destination $package
New-Item -ItemType File -Path "$package/portable.flag" | Out-Null
$tree = cargo tree --locked --offline --target $target -p noir-ui -p noir-core --edges normal,build --prefix none --format '{p} | {l}'
if ($LASTEXITCODE) { throw 'Dependency inventory failed' }
$inventory = $tree | Where-Object { $_.Trim() -and $_ -notmatch '^noir-' } |
    ForEach-Object { $_.Replace(' (*)','').Replace(' (proc-macro)','') } | Sort-Object -Unique
if (!$inventory -or ($inventory | Where-Object { $_ -notmatch '^[\w-]+ v[\w.+-]+ \| .+' })) { throw 'Check missing license metadata or unexpected cargo tree output' }
$inventory | Set-Content -LiteralPath "$package/DEPENDENCIES.txt" -Encoding utf8
$audit = & (Join-Path $PSScriptRoot 'audit-notices.ps1') -Inventory (Join-Path $package 'DEPENDENCIES.txt')
if ($audit.Packages -ne $inventory.Count) { throw 'Incomplete dependency inventory' }
$files = Get-ChildItem -LiteralPath $package -File | Sort-Object Name
$files | ForEach-Object { (Get-FileHash -LiteralPath $_.FullName).Hash + '  ' + $_.Name } | Set-Content "$package/SHA256SUMS.txt" -Encoding ascii
Compress-Archive -LiteralPath $package -DestinationPath "$package.zip" -CompressionLevel Optimal
Expand-Archive -LiteralPath "$package.zip" -DestinationPath "$dir/verify"
$unpacked = Join-Path "$dir/verify" (Split-Path $package -Leaf)
foreach ($file in $files) {
    if ((Get-FileHash -LiteralPath $file.FullName).Hash -ne (Get-FileHash -LiteralPath (Join-Path $unpacked $file.Name)).Hash) { throw 'Archive verification failed' }
}
[pscustomobject]@{Version=$version;Platform=$target;Status='LOCAL_PREVIEW';Packages=$audit.Packages;ManualReview=$audit.WithoutRootLicense;Archive="$package.zip";SHA256=(Get-FileHash "$package.zip").Hash;Extracted=$unpacked}
