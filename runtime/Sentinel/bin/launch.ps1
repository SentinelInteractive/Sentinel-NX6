# Sentinel AMD runtime launcher.
#
# Called by series-x.cmd (-Console series-x) and series-s.cmd (-Console series-s);
# configure.cmd calls it with -Configure. It lives in <Sentinel>\bin and uses the
# folder above it as the runtime root:
#
#   game-dir.txt   the unpacked game folder (written by configure.cmd)
#   options.ini    launcher options, mapped to SENTINEL_* variables below
#   cache\         SENTINEL_CACHE_DIR: derived data, safe to delete
#   data\          SENTINEL_DATA_DIR: saves and settings
#   bin\sentinel.exe, bin\shader-replace\, bin\fsr\, bin\D3D12\, bin\dlss\
#
# The runtime itself reads the variables and the command line; this script only
# gives them the paths and values the folder and options.ini hold.
param(
    [ValidateSet('series-x', 'series-s')][string]$Console = 'series-x',
    [switch]$Configure,
    [string]$GameDir = ''
)
$ErrorActionPreference = 'Stop'

$bin = $PSScriptRoot
$root = Split-Path -Parent $bin
$gameDirFile = Join-Path $root 'game-dir.txt'
$exe = Join-Path $bin 'sentinel.exe'
$gameExeName = 'game_scarlett_master.exe'

function Resolve-GameDir([string]$value) {
    $value = $value.Trim().Trim('"')
    if (-not $value) { return $null }
    try { $full = [IO.Path]::GetFullPath($value) } catch { return $null }
    if (-not (Test-Path -LiteralPath (Join-Path $full $gameExeName) -PathType Leaf)) { return $null }
    return $full
}

if ($Configure) {
    if (-not $GameDir) {
        Write-Host 'Folder of the unpacked game (the one with game_scarlett_master.exe):'
        $GameDir = Read-Host
    }
    $resolved = Resolve-GameDir $GameDir
    if (-not $resolved) {
        Write-Host "No $gameExeName in '$GameDir'. Run configure.cmd again and give the game folder itself."
        exit 1
    }
    Set-Content -LiteralPath $gameDirFile -Value $resolved -Encoding ASCII
    Write-Host "game-dir.txt written: $resolved"
    Write-Host 'Start the game with series-x.cmd or series-s.cmd.'
    exit 0
}

if (-not (Test-Path -LiteralPath $exe -PathType Leaf)) {
    Write-Host "sentinel.exe is not in $bin yet."
    Write-Host 'Use a release zip (it includes sentinel.exe and bin\shader-replace), or build it from the'
    Write-Host 'repository (cargo build --release -p sentinel) and run runtime\package.ps1 to assemble the'
    Write-Host 'runtime folder with the built exe and shader-replace.'
    exit 1
}
if (-not (Test-Path -LiteralPath (Join-Path $bin 'shader-replace') -PathType Container)) {
    Write-Host "No bin\shader-replace folder beside sentinel.exe."
    Write-Host 'The release zip includes it; after a local build, run runtime\package.ps1 to put the'
    Write-Host 'compiled replacement shaders there.'
    exit 1
}
if (-not (Test-Path -LiteralPath $gameDirFile -PathType Leaf)) {
    Write-Host "No game-dir.txt in $root. Run configure.cmd first."
    exit 1
}
$gameDir = Resolve-GameDir (Get-Content -LiteralPath $gameDirFile -TotalCount 1)
if (-not $gameDir) {
    Write-Host "game-dir.txt does not point to a folder with $gameExeName. Run configure.cmd again."
    exit 1
}

# Paths of the runtime folder. A variable already set in the shell is left alone.
$env:SENTINEL_GAME_DIR = $gameDir
$env:SENTINEL_CACHE_DIR = Join-Path $root 'cache'
$env:SENTINEL_DATA_DIR = Join-Path $root 'data'
if (-not $env:SENTINEL_SHADER_REPLACE) { $env:SENTINEL_SHADER_REPLACE = Join-Path $bin 'shader-replace' }
$fsr = Join-Path $bin 'fsr'
if (-not $env:SENTINEL_FSR_PATH -and (Test-Path -LiteralPath (Join-Path $fsr 'amd_fidelityfx_loader_dx12.dll') -PathType Leaf)) {
    $env:SENTINEL_FSR_PATH = $fsr
}
$dlss = Join-Path $bin 'dlss'
if (-not $env:SENTINEL_DLSS_PATH -and (Test-Path -LiteralPath $dlss -PathType Container) -and @(Get-ChildItem -LiteralPath $dlss -Filter 'nvngx_dlss*.dll' -File -ErrorAction SilentlyContinue).Count -gt 0) {
    $env:SENTINEL_DLSS_PATH = $dlss
}
if (-not $env:SENTINEL_SDL_PATH -and (Test-Path -LiteralPath (Join-Path $bin 'SDL3.dll') -PathType Leaf)) {
    $env:SENTINEL_SDL_PATH = $bin
}

# options.ini: `key = value` lines, `;` or `#` starts a comment.
$ini = @{}
$optionsPath = Join-Path $root 'options.ini'
if (Test-Path -LiteralPath $optionsPath -PathType Leaf) {
    foreach ($line in Get-Content -LiteralPath $optionsPath) {
        $t = $line.Trim()
        if (-not $t -or $t.StartsWith(';') -or $t.StartsWith('#') -or $t.StartsWith('[')) { continue }
        $eq = $t.IndexOf('=')
        if ($eq -lt 1) {
            Write-Host "options.ini: not a 'key = value' line, ignored: $t"
            continue
        }
        $key = $t.Substring(0, $eq).Trim().ToLowerInvariant()
        $val = ($t.Substring($eq + 1) -split '[;#]')[0].Trim()
        $ini[$key] = $val
    }
}

# Keys passed to the runtime as SENTINEL_<NAME> when their value is not empty or `default`.
$direct = @{
    'resolution'          = 'SENTINEL_RESOLUTION'
    'language'            = 'SENTINEL_LANGUAGE'
    'frame_rate'          = 'SENTINEL_FRAME_RATE'
    'upscaler'            = 'SENTINEL_UPSCALER'
    'upscaler_mode'       = 'SENTINEL_UPSCALER_SCALE'
    'upscaler_sharpening' = 'SENTINEL_SHARPENING'
    'exposure'            = 'SENTINEL_EXPOSURE'
    'borderless'          = 'SENTINEL_BORDERLESS'
    'frame_generation'    = 'SENTINEL_FRAME_GENERATION'
    'frame_generator'     = 'SENTINEL_FRAME_GENERATOR'
    'reflex'              = 'SENTINEL_REFLEX'
    'antilag2'            = 'SENTINEL_ANTILAG2'
    'texture_detail'      = 'SENTINEL_TEXTURE_DETAIL'
    'first_person'        = 'SENTINEL_FIRST_PERSON'
    'display_mode'        = 'SENTINEL_DISPLAY_MODE'
    'display_refresh'     = 'SENTINEL_DISPLAY_REFRESH'
    'hdr'                 = 'SENTINEL_HDR'
    'hdr_paper_white'     = 'SENTINEL_HDR_PAPER_WHITE'
    'hdr_max_nits'        = 'SENTINEL_HDR_MAX_NITS'
    'controls'            = 'SENTINEL_CONTROLS'
    'prompts'             = 'SENTINEL_PROMPTS'
    'pipeline_wait'       = 'SENTINEL_PIPELINE_WAIT_MS'
    'compile_threads'     = 'SENTINEL_PRELOAD_THREADS'
    'heap_nonuniform'     = 'SENTINEL_HEAP_NONUNIFORM'
    'heap_first_lane'     = 'SENTINEL_HEAP_FIRST_LANE'
    'leave_out'           = 'SENTINEL_LEAVE_OUT'
    'amd_leave_out'       = 'SENTINEL_AMD_LEAVE_OUT'
    'wave_lanes'          = 'SENTINEL_HOST_MAX_WAVE'
    'fsr_fg_version'      = 'SENTINEL_FSR_FG_VERSION'
    'dstorage_workers'    = 'SENTINEL_DSTORAGE_WORKERS'
    'shader_opt'          = 'SENTINEL_SHADER_OPT'
}

function Test-Truthy([string]$v) {
    return @('1', 'on', 'true', 'yes') -contains $v.ToLowerInvariant()
}
function Test-Falsy([string]$v) {
    return @('0', 'off', 'false', 'no', 'none') -contains $v.ToLowerInvariant()
}

$streamBudget = $null
foreach ($key in $ini.Keys) {
    $val = $ini[$key]
    if ($val -eq '' -or $val -ieq 'default' -or $val -ieq 'menu') { continue }
    switch ($key) {
        'stream_budget' {
            if ($val -match '^\d+$' -and [int64]$val -gt 0) { $streamBudget = $val }
            else { Write-Host "options.ini: stream_budget = $val is not a number of MB, ignored" }
            break
        }
        'gpu_debug' {
            # The runtime reads the presence of SENTINEL_D3D12_DRED as on.
            if (Test-Truthy $val) { $env:SENTINEL_D3D12_DRED = '1' }
            elseif (-not (Test-Falsy $val)) { Write-Host "options.ini: gpu_debug = $val is not on or off, ignored" }
            break
        }
        'darner_mouse' {
            if (Test-Truthy $val) { $env:SENTINEL_MNK = '1' }
            elseif (-not (Test-Falsy $val)) { Write-Host "options.ini: darner_mouse = $val is not on or off, ignored" }
            break
        }
        'fg_hudless' {
            # On by default in the runtime; 0 turns it off.
            if (Test-Truthy $val) { $env:SENTINEL_FG_HUDLESS = '1' }
            elseif (Test-Falsy $val) { $env:SENTINEL_FG_HUDLESS = '0' }
            elseif ($val -ine 'auto') { Write-Host "options.ini: fg_hudless = $val is not on, off or auto, ignored" }
            break
        }
        'mesh_counts' {
            if ($val -ieq 'exact') { $env:SENTINEL_MESH_COUNTS = 'exact' }
            elseif (-not (Test-Falsy $val)) { Write-Host "options.ini: mesh_counts = $val is not exact, ignored" }
            break
        }
        default {
            if ($direct.ContainsKey($key)) {
                Set-Item -Path ("Env:" + $direct[$key]) -Value $val
            }
            elseif (-not $direct.ContainsKey($key)) {
                Write-Host "options.ini: unknown key '$key', ignored"
            }
        }
    }
}

$gameExe = Join-Path $gameDir $gameExeName
$argList = @('run', $gameExe, '--execute', '--console', $Console)
if ($streamBudget) { $argList += @('--stream-budget', $streamBudget) }
$mode = if ($Console -eq 'series-s') { 'Xbox Series S' } else { 'Xbox Series X' }
Write-Host "Sentinel AMD: $mode, game folder $gameDir"
& $exe @argList
exit $LASTEXITCODE
