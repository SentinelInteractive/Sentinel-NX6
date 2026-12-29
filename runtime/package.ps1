# Assembles a ready-to-run Sentinel AMD runtime folder from runtime\Sentinel,
# a built sentinel.exe and its compiled shader-replace folder.
#
#   powershell -File runtime\package.ps1
#   powershell -File runtime\package.ps1 -Exe D:\build\release\sentinel.exe -Zip dist\Sentinel-NX6-win-x64.zip
#
# Defaults: -Exe <repo>\target\release\sentinel.exe, -ShaderReplace the
# shader-replace folder beside the exe if there is one (a custom
# CARGO_TARGET_DIR gets it there), else <repo>\target\shader-replace,
# -OutDir <repo>\dist\Sentinel.
param(
    [string]$Exe = '',
    [string]$ShaderReplace = '',
    [string]$OutDir = '',
    [string]$Zip = '',
    [switch]$Force
)
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$template = Join-Path $PSScriptRoot 'Sentinel'

if (-not $Exe) { $Exe = Join-Path $repo 'target\release\sentinel.exe' }
if (-not (Test-Path -LiteralPath $Exe -PathType Leaf)) {
    throw "sentinel.exe not found at $Exe; build it first (cargo build --release -p sentinel) or pass -Exe"
}
if (-not $ShaderReplace) {
    $beside = Join-Path (Split-Path -Parent $Exe) 'shader-replace'
    if (Test-Path -LiteralPath $beside -PathType Container) { $ShaderReplace = $beside }
    else { $ShaderReplace = Join-Path $repo 'target\shader-replace' }
}
if (-not (Test-Path -LiteralPath $ShaderReplace -PathType Container)) {
    throw "shader-replace not found at $ShaderReplace; the release build compiles it from shaders\replace"
}
if (@(Get-ChildItem -LiteralPath $ShaderReplace -Filter '*.dxil' -File).Count -eq 0) {
    throw "no .dxil files in $ShaderReplace; the release build compiles them from shaders\replace"
}
if (-not $OutDir) { $OutDir = Join-Path $repo 'dist\Sentinel' }
$OutDir = [IO.Path]::GetFullPath($OutDir)
if (Test-Path -LiteralPath $OutDir) {
    if (-not $Force) { throw "$OutDir already exists; remove it or pass -Force" }
    Remove-Item -LiteralPath $OutDir -Recurse -Force
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
Copy-Item -Path (Join-Path $template '*') -Destination $OutDir -Recurse -Force
Copy-Item -LiteralPath $Exe -Destination (Join-Path $OutDir 'bin\sentinel.exe') -Force
Copy-Item -LiteralPath $ShaderReplace -Destination (Join-Path $OutDir 'bin\shader-replace') -Recurse -Force
foreach ($empty in 'mods', 'mfg') {
    New-Item -ItemType Directory -Force -Path (Join-Path $OutDir $empty) | Out-Null
}

$count = @(Get-ChildItem -LiteralPath (Join-Path $OutDir 'bin\shader-replace') -Filter '*.dxil' -File).Count
Write-Host "Assembled $OutDir ($count replacement shaders)"
Get-ChildItem -LiteralPath $OutDir -Recurse -File |
    ForEach-Object { $_.FullName.Substring($OutDir.Length + 1) } |
    Sort-Object |
    ForEach-Object { Write-Host "  $_" }

if ($Zip) {
    $zipPath = [IO.Path]::GetFullPath($Zip)
    New-Item -ItemType Directory -Force -Path (Split-Path -Parent $zipPath) | Out-Null
    if (Test-Path -LiteralPath $zipPath) { Remove-Item -LiteralPath $zipPath -Force }
    Compress-Archive -Path (Join-Path $OutDir '*') -DestinationPath $zipPath -CompressionLevel Optimal
    Write-Host "Wrote $zipPath"
}
