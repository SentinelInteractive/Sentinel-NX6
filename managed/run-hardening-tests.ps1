<#
.SYNOPSIS
  Offline compile-and-run for the standalone hardening test fixtures in
  managed\tests\. Each fixture is compiled to its own x64 exe (C# 5, net48
  references, /nostdlib + /noconfig response file) with direct csc.exe,
  then run as a bounded child process. No dotnet, MSBuild, NuGet restore
  or network access is used.

.DESCRIPTION
  This script is deliberately standalone: it does NOT invoke or dot-source
  managed\build.ps1. build.ps1 has no import guard (its main body starts
  at the "# Main" section and runs on load), so dot-sourcing it would run
  a full parallel build. Instead the two discoveries this runner needs
  are replicated here, in the same order and with the same checks:

    * csc.exe discovery (build.ps1 Find-Csc): explicit -CompilerPath,
      then VS Roslyn under MSBuild\Current\Bin\Roslyn (glob, then the
      vswhere fallback), then the .NET SDK bincore Roslyn csc.exe, then
      the .NET Framework csc as a C# 5-only last resort.
    * net48 reference discovery (build.ps1 Find-NetFrameworkRefDir):
      the installed Reference Assemblies v4.8 targeting pack, then the
      local NuGet cache copies of Microsoft.NETFramework.ReferenceAssemblies.
      Every .dll in the pack root is referenced except the two
      EnterpriseServices shim dlls, plus Facades\netstandard.dll, exactly
      as build.ps1 does for its netframework projects.

  Prerequisites (checked up front, never built here): the existing build
  outputs managed\bin\Sentinel.Managed.Contract.dll and
  managed\bin\Sentinel.PluginApi.dll must already exist (use
  -BinDirectory if build.ps1 was run with a different -OutputDir). If
  either is missing the script fails immediately and tells you to run
  managed\build.ps1 first; managed\build.ps1 remains the sole build
  owner and is never called from here.

  Fixtures and their source groups are the explicit $FixtureGroups table
  below. To cover a new managed\tests\*.cs fixture (for example the ones
  the retention/facade workers are adding), add one entry there: Test =
  the fixture path (relative to managed\), Sources = the additional
  .cs paths it must be compiled with (relative to managed\, wildcards
  such as 'Sentinel.PluginApi\*.cs' are expanded), References = a subset
  of @('Contract','PluginApi'). The net48 framework pile is always added.
  Each fixture file must have its own Main. A managed\tests\*Tests.cs file
  with no group is UNGROUPED: on a default (unscoped) run that FAILS the
  run, so a newly landed fixture can never be silently skipped; with an
  explicit -Test selector it is only warned about. Fix it by adding a
  group to the table (or by scoping the run with -Test).

.PARAMETER CompilerPath
  Explicit csc.exe path. Overrides auto-discovery (VS Roslyn first).

.PARAMETER ReferencePaths
  Explicit framework reference replacement: each entry is a .dll file or
  a directory whose *.dll files are referenced (the two
  EnterpriseServices shim dlls are skipped). When supplied, these
  REPLACE the auto-discovered net48 targeting-pack pile. Relative
  entries resolve against the current directory.

.PARAMETER OutputDirectory
  Where per-fixture subfolders (rsp, exe, pdb, copied Contract/PluginApi
  dlls) are written. Relative paths resolve against the current
  directory. Default: %TEMP%\sentinel-hardening-tests. Alias: -OutputDir.

.PARAMETER BinDirectory
  Folder holding the prerequisite Sentinel.Managed.Contract.dll and
  Sentinel.PluginApi.dll. Default: managed\bin. Relative paths resolve
  against managed\.

.PARAMETER TimeoutSeconds
  Per-process timeout (each csc invocation and each test exe run).
  A process that exceeds it is killed and counts as a failure.
  Default 60, range 1-3600.

.PARAMETER Test
  Optional fixture filter: one or more fixture names (or test file
  names, with or without .cs). Default: every group in $FixtureGroups.
  An unmatched value is an error, never an empty success. Supplying
  -Test also scopes unknown *Tests.cs files to a warning instead of
  the default-run failure described above.

.EXAMPLE
  From the repository root:

    powershell -NoProfile -ExecutionPolicy Bypass -File .\managed\run-hardening-tests.ps1

.EXAMPLE
  & managed\run-hardening-tests.ps1 -Test WorldServiceProxyReentrancyTests

.NOTES
  Windows PowerShell 5.1 compatible (the exact command above uses
  `powershell`, not pwsh): ProcessStartInfo.Arguments is used instead of
  ArgumentList, and Process.Kill() is the parameterless overload.
  Throws (never `exit`) on failure, so `powershell -File` exits nonzero
  while an interactive host that invoked it with & survives.
  Runs fixtures sequentially, continues after a failed fixture so all
  results are visible, and throws at the end if any fixture failed.
  Artifacts stay under the output directory for inspection.
#>
[CmdletBinding()]
param(
    [Parameter()][Alias('CscPath')][string]$CompilerPath = '',
    [Parameter()][string[]]$ReferencePaths = @(),
    [Parameter()][Alias('OutputDir')][string]$OutputDirectory = '',
    [Parameter()][string]$BinDirectory = '',
    [Parameter()][ValidateRange(1, 3600)][int]$TimeoutSeconds = 60,
    [Parameter()][string[]]$Test = @()
)

$ErrorActionPreference = 'Stop'

# Offline only: never let a descendant tool reach out to telemetry/network
# (same guard as build.ps1; this script itself compiles and runs locally).
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
$env:DOTNET_SKIP_FIRST_TIME_EXPERIENCE = '1'

# ---------------------------------------------------------------------------
# Small helpers (mirroring managed\build.ps1 where noted)
# ---------------------------------------------------------------------------

function Resolve-ManagedRoot {
    # Same logic as build.ps1 Resolve-ManagedRoot.
    if ($PSScriptRoot) { return $PSScriptRoot }
    $candidate = Join-Path (Get-Location).Path 'managed'
    if (Test-Path (Join-Path $candidate 'ABI.md')) { return $candidate }
    throw "Cannot locate the managed folder: run via 'powershell -File .\managed\run-hardening-tests.ps1' from the repo root."
}

function Resolve-FromBase {
    param(
        [Parameter(Mandatory)][string]$BaseDir,
        [Parameter(Mandatory)][string]$Path
    )
    if ([IO.Path]::IsPathRooted($Path)) { return [IO.Path]::GetFullPath($Path) }
    return [IO.Path]::GetFullPath((Join-Path $BaseDir $Path))
}

function Test-Under {
    # Same logic as build.ps1 Test-Under.
    param([string]$Child, [string]$Parent)
    $c = [IO.Path]::GetFullPath($Child).TrimEnd('\')
    $p = [IO.Path]::GetFullPath($Parent).TrimEnd('\')
    return $c.StartsWith($p + '\', [StringComparison]::OrdinalIgnoreCase)
}

function Write-RspFile {
    # Same logic as build.ps1 Write-RspFile: UTF-8 without BOM, CRLF lines.
    param([string]$Path, [string[]]$Lines)
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $text = ($Lines -join "`r`n") + "`r`n"
    [IO.File]::WriteAllText($Path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

function Expand-SourceEntry {
    # Expands one Sources entry: a literal .cs path, or a wildcard such as
    # 'Sentinel.PluginApi\*.cs'. bin/obj segments are excluded, as in
    # build.ps1 Get-Sources. A literal missing file is returned as-is so
    # the caller can report it; a wildcard matching nothing returns empty.
    param(
        [Parameter(Mandatory)][string]$BaseDir,
        [Parameter(Mandatory)][string]$Entry
    )
    if ($Entry -match '[*?]') {
        $patternPath = if ([IO.Path]::IsPathRooted($Entry)) { $Entry } else { Join-Path $BaseDir $Entry }
        # Framework Path.GetFullPath rejects wildcard characters. Normalize
        # the directory before expanding the filename pattern.
        $patternDir = Resolve-FromBase -BaseDir $BaseDir -Path (Split-Path -Parent $patternPath)
        $patternLeaf = Split-Path -Leaf $patternPath
        if (-not (Test-Path -LiteralPath $patternDir -PathType Container)) { return @() }
        $out = New-Object System.Collections.Generic.List[string]
        foreach ($hit in (Get-ChildItem -LiteralPath $patternDir -Filter $patternLeaf -File | Sort-Object FullName)) {
            $relative = $hit.FullName.Substring($patternDir.Length).TrimStart('\')
            if ($relative -match '^(bin|obj)(\\|$)' -or $relative -match '\\(bin|obj)\\') { continue }
            $out.Add($hit.FullName)
        }
        return $out.ToArray()
    }
    $full = Resolve-FromBase -BaseDir $BaseDir -Path $Entry
    return @($full)
}

# ---------------------------------------------------------------------------
# Toolchain discovery (installed tools only; nothing is downloaded)
# Replicated from build.ps1 because build.ps1 must not be invoked (it would
# run a parallel build) and cannot be dot-sourced (no import guard).
# ---------------------------------------------------------------------------

function Find-Csc {
    # Same search order as build.ps1 Find-Csc: explicit path, VS Roslyn
    # (glob then vswhere), .NET SDK bincore Roslyn, Framework64 csc last.
    param([string]$ExplicitPath = '')
    $searched = New-Object System.Collections.Generic.List[string]
    if ($ExplicitPath) {
        if (Test-Path -LiteralPath $ExplicitPath -PathType Leaf) {
            $fullPath = [IO.Path]::GetFullPath($ExplicitPath)
            $kind = if ($fullPath -match '(?i)\\Framework64\\v4\.0\.30319\\csc\.exe$') {
                'Framework64 csc (explicit; C# 5 only)'
            } else { 'explicit' }
            return [pscustomobject]@{ Path = $fullPath; Kind = $kind }
        }
        $searched.Add("explicit -CompilerPath: $ExplicitPath (missing)")
        throw "csc.exe not found. Searched:`n  $($searched -join "`n  ")"
    }
    $programFiles = $env:ProgramFiles
    $programFilesX86 = ${env:ProgramFiles(x86)}
    $windir = $env:WINDIR

    # 1. Visual Studio Roslyn csc.exe under MSBuild\Current\Bin\Roslyn.
    if ($programFiles) {
        $vsRoot = Join-Path $programFiles 'Microsoft Visual Studio'
        $pattern = Join-Path $vsRoot '*\*\MSBuild\Current\Bin\Roslyn\csc.exe'
        $searched.Add($pattern)
        if (Test-Path $vsRoot) {
            $hits = @(Get-ChildItem -Path $pattern -File -ErrorAction SilentlyContinue |
                      Sort-Object FullName -Descending)
            if ($hits.Count -gt 0) { return [pscustomobject]@{ Path = $hits[0].FullName; Kind = 'VS Roslyn' } }
        }
        # vswhere fallback (covers non-standard edition/version layouts).
        $vsWhere = Join-Path $programFilesX86 'Microsoft Visual Studio\Installer\vswhere.exe'
        $searched.Add($vsWhere)
        if (Test-Path $vsWhere) {
            $install = (& $vsWhere -latest -products * -format value -property installationPath 2>$null | Select-Object -First 1)
            if ($install) {
                $candidate = Join-Path $install 'MSBuild\Current\Bin\Roslyn\csc.exe'
                $searched.Add($candidate)
                if (Test-Path $candidate) { return [pscustomobject]@{ Path = $candidate; Kind = 'VS Roslyn (vswhere)' } }
            }
        }
    }
    # 2. .NET SDK Roslyn csc.exe (bincore). Needs the .NET runtime host.
    if ($programFiles) {
        $sdkGlob = Join-Path $programFiles 'dotnet\sdk\*\Roslyn\bincore\csc.exe'
        $searched.Add($sdkGlob)
        $hits = @(Get-ChildItem -Path $sdkGlob -File -ErrorAction SilentlyContinue |
                  Sort-Object FullName -Descending)
        if ($hits.Count -gt 0) { return [pscustomobject]@{ Path = $hits[0].FullName; Kind = '.NET SDK Roslyn' } }
    }
    # 3. .NET Framework csc.exe. Functional but C# 5 only; last resort.
    #    These fixtures are C# 5, and the response file below omits the
    #    Roslyn-only switches (/deterministic+, /utf8output, /pathmap) when
    #    this compiler is in use, exactly as build.ps1 does.
    if ($windir) {
        $frameworkCsc = Join-Path $windir 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        $searched.Add($frameworkCsc)
        if (Test-Path $frameworkCsc) { return [pscustomobject]@{ Path = $frameworkCsc; Kind = 'Framework64 csc (C# 5 only)' } }
    }
    throw "No csc.exe found. Searched:`n  $($searched -join "`n  ")`nInstall Visual Studio/.NET SDK, or pass -CompilerPath."
}

function Get-NuGetPackagesRoot {
    # Same logic as build.ps1 Get-NuGetPackagesRoot.
    if ($env:NUGET_PACKAGES) { return $env:NUGET_PACKAGES }
    return (Join-Path $HOME '.nuget\packages')
}

function Find-NetFrameworkRefDir {
    # Same logic as build.ps1 Find-NetFrameworkRefDir for version 4.8:
    # installed targeting pack first, then the local NuGet cache, gated on
    # mscorlib.dll + System.dll actually being present.
    param([Parameter(Mandatory)][string]$Version)  # e.g. '4.8'
    $searched = New-Object System.Collections.Generic.List[string]
    $candidates = New-Object System.Collections.Generic.List[string]
    $programFiles = $env:ProgramFiles
    $programFilesX86 = ${env:ProgramFiles(x86)}
    $roots = @(
        (Join-Path $programFilesX86 'Reference Assemblies\Microsoft\Framework\.NETFramework'),
        (Join-Path $programFiles 'Reference Assemblies\Microsoft\Framework\.NETFramework')
    )
    foreach ($root in $roots) {
        $candidate = Join-Path $root "v$Version"
        $searched.Add($candidate)
        if (Test-Path $candidate) { $candidates.Add($candidate) }
    }
    $nuget = Get-NuGetPackagesRoot
    $compact = $Version.Replace('.', '')
    $patterns = @(
        (Join-Path $nuget "microsoft.netframework.referenceassemblies.net$compact\*\build\.NETFramework\v$Version"),
        (Join-Path $nuget "microsoft.netframework.referenceassemblies\*\build\.NETFramework\v$Version")
    )
    foreach ($pattern in $patterns) {
        $searched.Add($pattern)
        Get-ChildItem -Path $pattern -Directory -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | ForEach-Object { $candidates.Add($_.FullName) }
    }
    foreach ($candidate in $candidates) {
        if ((Test-Path (Join-Path $candidate 'mscorlib.dll')) -and (Test-Path (Join-Path $candidate 'System.dll'))) {
            return $candidate
        }
    }
    $message = "No .NET Framework $Version targeting pack found. Searched:`n  {0}`n" +
               "Install the targeting pack, or pass -ReferencePaths <v$Version folder or dlls>."
    throw ($message -f ($searched -join "`n  "))
}

function Get-FrameworkReferencePaths {
    # The net48 pile: every .dll in the targeting-pack root except the two
    # EnterpriseServices shims, plus Facades\netstandard.dll (build.ps1
    # adds the facade for its netframework projects the same way). When
    # -ReferencePaths is supplied it replaces this pile entirely.
    param([string[]]$ExplicitPaths = @())
    $refPaths = New-Object System.Collections.Generic.List[string]
    $seenRefs = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)

    if ($ExplicitPaths -and $ExplicitPaths.Count -gt 0) {
        foreach ($entry in $ExplicitPaths) {
            $full = Resolve-FromBase -BaseDir (Get-Location).Path -Path $entry
            if (Test-Path -LiteralPath $full -PathType Leaf) {
                if ($seenRefs.Add($full)) { $refPaths.Add($full) }
            } elseif (Test-Path -LiteralPath $full -PathType Container) {
                foreach ($dll in (Get-ChildItem -LiteralPath $full -Filter '*.dll' -File | Sort-Object Name)) {
                    if ($dll.Name -in @('System.EnterpriseServices.Wrapper.dll', 'System.EnterpriseServices.Thunk.dll')) { continue }
                    if ($seenRefs.Add($dll.FullName)) { $refPaths.Add($dll.FullName) }
                }
            } else {
                throw "-ReferencePaths entry not found: '$entry' (resolved: $full). Pass a .dll file or a folder containing .dll files."
            }
        }
        return $refPaths.ToArray()
    }

    $refDir = Find-NetFrameworkRefDir '4.8'
    foreach ($dll in (Get-ChildItem -LiteralPath $refDir -Filter '*.dll' -File | Sort-Object Name)) {
        if ($dll.Name -in @('System.EnterpriseServices.Wrapper.dll', 'System.EnterpriseServices.Thunk.dll')) { continue }
        if ($seenRefs.Add($dll.FullName)) { $refPaths.Add($dll.FullName) }
    }
    $facade = Join-Path (Join-Path $refDir 'Facades') 'netstandard.dll'
    if ((Test-Path $facade) -and $seenRefs.Add($facade)) { $refPaths.Add($facade) }
    return $refPaths.ToArray()
}

function Invoke-BoundedProcess {
    # Runs one process with stdout/stderr captured (both streams are read
    # asynchronously before waiting, so a chatty child cannot deadlock on a
    # full pipe) and a hard timeout: a stuck process is killed and reported
    # as TimedOut instead of hanging the run. This mirrors the bounded
    # runner pattern in managed\run-d1.ps1, adapted to Windows PowerShell
    # 5.1 / .NET Framework: Arguments (not ArgumentList) and the
    # parameterless Kill() overload.
    param(
        [Parameter(Mandatory)][string]$FilePath,
        [Parameter()][string]$Arguments = '',
        [Parameter(Mandatory)][string]$WorkingDirectory,
        [Parameter(Mandatory)][ValidateRange(1, 3600)][int]$TimeoutSeconds,
        [Parameter(Mandatory)][string]$Label
    )
    $startInfo = New-Object Diagnostics.ProcessStartInfo
    $startInfo.FileName = $FilePath
    $startInfo.Arguments = $Arguments
    $startInfo.WorkingDirectory = $WorkingDirectory
    $startInfo.UseShellExecute = $false
    $startInfo.CreateNoWindow = $true
    $startInfo.RedirectStandardOutput = $true
    $startInfo.RedirectStandardError = $true

    $process = New-Object Diagnostics.Process
    $process.StartInfo = $startInfo
    $timer = [Diagnostics.Stopwatch]::StartNew()
    try {
        if (-not $process.Start()) { throw ('failed to start {0}: {1}' -f $Label, $FilePath) }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        $completed = $process.WaitForExit($TimeoutSeconds * 1000)
        $timedOut = -not $completed
        if ($timedOut) {
            try { $process.Kill() } catch [System.InvalidOperationException] { }
            [void]$process.WaitForExit(5000)
        }
        $timer.Stop()
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $exitCode = if ($timedOut) { $null } else { $process.ExitCode }
        return [pscustomobject]@{
            Label     = $Label
            ExitCode  = $exitCode
            TimedOut  = $timedOut
            Stdout    = $stdout
            Stderr    = $stderr
            Seconds   = [Math]::Round($timer.Elapsed.TotalSeconds, 2)
        }
    }
    finally {
        $timer.Stop()
        $process.Dispose()
    }
}

# ---------------------------------------------------------------------------
# Fixture source groups  *** EDIT THIS TABLE WHEN ADDING FIXTURES ***
#
# One entry per standalone test file in managed\tests\ (each file has its
# own Main and becomes its own exe):
#   Name       output exe/folder name (letters, digits, '_', '.', '-')
#   Test       fixture path, relative to managed\
#   Sources    extra .cs paths compiled with the fixture, relative to
#              managed\; wildcards such as 'Sentinel.PluginApi\*.cs' are
#              expanded (sorted, bin/obj excluded)
#   References subset of @('Contract','PluginApi','Rage','ReaderFixture','TickFiberFixture','WorldFixture','TrainerDemo');
#              the net48 framework pile is always added. 'Contract' means
#              managed\bin\Sentinel.Managed.Contract.dll, 'PluginApi'
#              means managed\bin\Sentinel.PluginApi.dll, 'Rage' means
#              managed\bin\Sentinel.Rage.dll, and 'ReaderFixture' means
#              managed\bin\Sentinel.Managed.ReaderFixture.dll. 'TickFiberFixture'
#              means managed\bin\Sentinel.Managed.TickFiberFixture.dll.
#   Copy       optional .cs/data paths (relative to managed\) copied beside
#              the exe at runtime (leaf name preserved)
#
# Evidence for the groups below:
#   * WorldServiceProxyReentrancyTests.cs lines 1-2 state its exact
#     compilation: itself + Bootstrap\WorldServiceProxy.cs,
#     WorldRequestTracker.cs, AsyncSpawnBackend.cs,
#     ManagedNativeAsyncSpawnBackend.cs, HostNativeCallbacks.cs,
#     NativeCallValidation.cs, Contract DLL (x64 exe, C# 5). Those six
#     Bootstrap files are self-contained for this fixture (nothing else
#     in Bootstrap is referenced beyond comments; Main registers the
#     individual named tests).
#   * WorldRequestConcurrencyTests.cs lines 1-3 state its exact
#     compilation: itself + Sentinel.PluginApi\*.cs sources together,
#     referencing Sentinel.Managed.Contract.dll (x64 exe, C# 5). The
#     PluginApi sources compile into the test exe itself, so it needs
#     no PluginApi.dll reference (the dll is still required up front as
#     a build-output prerequisite and is copied beside the exe).
#   * BootstrapHostInspect5Tests.cs lines 1-3 state its exact compilation:
#     itself + Sentinel.Managed.Bootstrap\*.cs sources together (the full
#     bootstrap compilation, so the test runs the real BootstrapHost.
#     InspectBoundary and SessionCallbackLease), referencing
#     Sentinel.Managed.Contract.dll (x64 exe, C# 5).
#   * ConsoleServiceProxyTests.cs lines 1-7 state its exact compilation:
#     itself + Sentinel.Managed.Bootstrap\*.cs sources together (the full
#     bootstrap compilation, so the test runs the real
#     HostConsoleCallbacks capture, ConsoleServiceProxy and the child
#     wrapper), referencing Sentinel.Managed.Contract.dll (x64 exe, C# 5).
#   * ResidentFacadeServicesTests.cs states its exact compilation in its header:
#     itself + Sentinel.Managed.Bootstrap\*.cs sources together (the full
#     bootstrap compilation, so the test runs the real BootstrapHost
#     TryCaptureHostApi/LoadBoundary, ChildLoader.ConfigureFacade and the
#     resident facade services over a pinned fake HostApiV5 callback),
#     referencing Sentinel.Managed.Contract.dll (x64 exe, C# 5). The
#     group's Copy entry places tests\ResidentFacadeFixturePlugin.cs
#     beside the exe; the test compiles it at runtime (CodeDom, Framework
#     csc fallback) into a plugin dll and loads it through the real
#     loader, so the plugin assembly stays free of the System.Drawing /
#     System.Windows.Forms references the bootstrap sources carry.
#   * HostSpawnTransportTests.cs exercises the real V6 spawn capture and
#     HostSpawnWorldService over a fake native table, then loads the built
#     TrainerDemo plugin through BootstrapHost: itself +
#     Sentinel.Managed.Bootstrap\*.cs sources together, referencing
#     Contract, PluginApi, Rage and the built TrainerDemo dll (whose
#     .entry sidecar is copied beside the exe, as for TickFiberFixture).
#   * TrainerDemoTests.cs lines 1-9 state its exact compilation:
#     itself + Sentinel.PluginApi\*.cs + Sentinel.Rage\*.cs +
#     Sentinel.Managed.TrainerDemo\*.cs (the merged plugin is partial:
#     default workflow plus the legacy live workflow), referencing
#     Sentinel.Managed.Contract.dll only (x64 exe, C# 5, net48 refs).
#   * TrainerDemoLiveWorldTests.cs (restored A fixture, renamed) loads
#     the built TrainerDemo through ChildLoader: itself +
#     Sentinel.Managed.Bootstrap\*.cs sources together, referencing
#     Contract, PluginApi, Rage and the built TrainerDemo dll exactly
#     like HostSpawnTransportTests above; it clears the B setting env
#     names so the merged plugin selects the legacy live workflow.
# ---------------------------------------------------------------------------

$FixtureGroups = @(
    @{
        Name       = 'NightPlayerObservationTests'
        Test       = 'tests\NightPlayerObservationTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs', 'Sentinel.Managed.Controls\*.cs')
        References = @('Contract', 'PluginApi', 'Rage')
    },
    @{
        Name       = 'LiveCompanionRecoveryTests'
        Test       = 'tests\LiveCompanionRecoveryTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.LiveCompanion\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'HostSpawnTransportTests'
        Test       = 'tests\HostSpawnTransportTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract','PluginApi','Rage','TrainerDemo')
    },
    @{
        Name       = 'HostWorldAdapterTests'
        Test       = 'tests\HostWorldAdapterTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'EntityExtensionsTests'
        Test       = 'tests\EntityExtensionsTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'InputServiceTests'
        Test       = 'tests\InputServiceTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.Bootstrap\InputServiceProxy.cs')
        References = @('Contract')
    },
    @{
        Name       = 'GraphicsCheckpointTests'
        Test       = 'tests\GraphicsCheckpointTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.Bootstrap\GraphicsServiceProxy.cs', 'Sentinel.Managed.Bootstrap\CheckpointServiceProxy.cs')
        References = @('Contract')
    },
    @{
        Name       = 'GamePlayerServiceTests'
        Test       = 'tests\GamePlayerServiceTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.Bootstrap\PlayerServiceProxy.cs', 'Sentinel.Managed.Bootstrap\FrameServiceProxy.cs')
        References = @('Contract')
    },
    @{
        Name       = 'FacadeServiceBindingTests'
        Test       = 'tests\FacadeServiceBindingTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.Bootstrap\FacadeServiceProviderProxy.cs')
        References = @('Contract')
    },
    @{
        Name       = 'ManagedRequestParserTests'
        Test       = 'tests\ManagedRequestParserTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\RequestParser.cs')
        References = @()
    },
    @{
        Name       = 'WorldServiceProxyReentrancyTests'
        Test       = 'tests\WorldServiceProxyReentrancyTests.cs'
        Sources    = @(
            'Sentinel.Managed.Bootstrap\WorldServiceProxy.cs',
            'Sentinel.Managed.Bootstrap\WorldRequestTracker.cs',
            'Sentinel.Managed.Bootstrap\AsyncSpawnBackend.cs',
            'Sentinel.Managed.Bootstrap\ManagedNativeAsyncSpawnBackend.cs',
            'Sentinel.Managed.Bootstrap\SessionCallbackLease.cs',
            'Sentinel.Managed.Bootstrap\HostNativeCallbacks.cs',
            'Sentinel.Managed.Bootstrap\HostWorldCallbacks.cs',
            'Sentinel.Managed.Bootstrap\HostWorldServiceAdapter.cs',
            'Sentinel.Managed.Bootstrap\HostSpawnCallbacks.cs',
            'Sentinel.Managed.Bootstrap\HostSpawnWorldService.cs',
            'Sentinel.Managed.Bootstrap\NativeCallValidation.cs'
        )
        References = @('Contract')
    },
    @{
        Name       = 'BootstrapHostInspect5Tests'
        Test       = 'tests\BootstrapHostInspect5Tests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'ConsoleServiceProxyTests'
        Test       = 'tests\ConsoleServiceProxyTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'ResidentFacadeServicesTests'
        Test       = 'tests\ResidentFacadeServicesTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract')
        Copy       = @('tests\ResidentFacadeFixturePlugin.cs')
    },
    @{
        Name       = 'WorldRequestConcurrencyTests'
        Test       = 'tests\WorldRequestConcurrencyTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'ChildWorldServiceProxyTests'
        Test       = 'tests\ChildWorldServiceProxyTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'DomainUnloadTests'
        Test       = 'tests\DomainUnloadTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract','PluginApi','Rage','UnloadFixture')
    },
    @{
        Name       = 'FiberHandlePressureTests'
        Test       = 'tests\FiberHandlePressureTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage')
    },
    @{
        Name       = 'FiberUnloadTests'
        Test       = 'tests\FiberUnloadTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\GameFiber.cs', 'Sentinel.Rage\Plugin.cs', 'Sentinel.Rage\LocalCompatibility.cs', 'Sentinel.Rage\NativeCallException.cs')
        References = @('Contract')
        Defines    = 'SENTINEL_FIBER_TESTS'
    },
    @{
        Name       = 'FiberReloadTests'
        Test       = 'tests\FiberReloadTests.cs'
        Sources    = @(
            'Sentinel.PluginApi\*.cs',
            'Sentinel.Rage\GameFiber.cs',
            'Sentinel.Rage\Plugin.cs',
            'Sentinel.Rage\LocalCompatibility.cs',
            'Sentinel.Rage\NativeCallException.cs'
        )
        References = @('Contract')
    },
    @{
        Name       = 'GameFiberTests'
        Test       = 'tests\GameFiberTests.cs'
        Sources    = @(
            'Sentinel.PluginApi\*.cs',
            'Sentinel.Rage\GameFiber.cs',
            'Sentinel.Rage\Plugin.cs',
            'Sentinel.Rage\LocalCompatibility.cs',
            'Sentinel.Rage\NativeCallException.cs'
        )
        References = @('Contract')
    },
    @{
        Name       = 'RageWorldTests'
        Test       = 'tests\RageWorldTests.cs'
        Sources    = @(
            'Sentinel.Managed.Companion\Demo.cs',
            'Sentinel.Managed.LiveCompanion\*.cs',
            'Sentinel.Rage\Graphics.cs',
            'Sentinel.Rage\Vector3.cs',
            'Sentinel.Managed.Companion\Pair.cs',
            'Sentinel.PluginApi\*.cs',
            'Sentinel.Rage\World.cs',
            'Sentinel.Rage\RageEntity.cs',
            'Sentinel.Rage\Plugin.cs',
            'Sentinel.Rage\LocalCompatibility.cs',
            'Sentinel.Rage\NativeCallException.cs'
        )
        References = @('Contract')
    },
    @{
        Name       = 'RageFiberIntegrationTests'
        Test       = 'tests\RageFiberIntegrationTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage')
    },
    @{
        Name       = 'RageFacadeTests'
        Test       = 'tests\RageFacadeTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage')
    },
    @{
        Name       = 'ReaderFixtureRoutingTests'
        Test       = 'tests\ReaderFixtureRoutingTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage','ReaderFixture')
    },
    @{
        Name       = 'TickFiberFixtureRoutingTests'
        Test       = 'tests\TickFiberFixtureRoutingTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage','TickFiberFixture')
    },
    @{
        Name       = 'NativeCallsCatalogTests'
        Test       = 'tests\NativeCallsCatalogTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs')
        References = @('Contract')
    },
    @{
        Name       = 'WorldFixtureLiveTests'
        Test       = 'tests\WorldFixtureLiveTests.cs'
        Sources    = @()
        References = @('Contract','PluginApi','Rage','WorldFixture')
    },
    @{
        Name       = 'TrainerDemoLiveWorldTests'
        Test       = 'tests\TrainerDemoLiveWorldTests.cs'
        Sources    = @('Sentinel.Managed.Bootstrap\*.cs')
        References = @('Contract','PluginApi','Rage','TrainerDemo')
    },
    @{
        Name       = 'TrainerDemoTests'
        Test       = 'tests\TrainerDemoTests.cs'
        Sources    = @('Sentinel.PluginApi\*.cs', 'Sentinel.Rage\*.cs', 'Sentinel.Managed.TrainerDemo\*.cs')
        References = @('Contract')
    }
)

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

$ManagedRoot = Resolve-ManagedRoot

$BinDir = if ($BinDirectory) {
    Resolve-FromBase -BaseDir $ManagedRoot -Path $BinDirectory
} else { Join-Path $ManagedRoot 'bin' }

# Prerequisites: the existing build outputs. This script never builds and
# never invokes managed\build.ps1; the required managed dlls must already be present.
$contractDll = Join-Path $BinDir 'Sentinel.Managed.Contract.dll'
$pluginApiDll = Join-Path $BinDir 'Sentinel.PluginApi.dll'
$rageDll = Join-Path $BinDir 'Sentinel.Rage.dll'
$readerFixtureDll = Join-Path $BinDir 'Sentinel.Managed.ReaderFixture.dll'
$tickFiberFixtureDll = Join-Path $BinDir 'Sentinel.Managed.TickFiberFixture.dll'
$worldFixtureDll = Join-Path $BinDir 'Sentinel.Managed.WorldFixture.dll'
$trainerDemoDll = Join-Path $BinDir 'Sentinel.Managed.TrainerDemo.dll'
$missingPrereqs = @()
foreach ($prereq in @($contractDll, $pluginApiDll)) {
    if (-not (Test-Path -LiteralPath $prereq -PathType Leaf)) { $missingPrereqs += $prereq }
}
if ($missingPrereqs.Count -gt 0) {
    $prereqMessage = ("Prerequisite build output missing:`n  {0}`n" +
                      "This script never builds (managed\build.ps1 is the sole build owner and is not invoked here). " +
                      "Run managed\build.ps1 first, then re-run this script. " +
                      "If build.ps1 was run with -OutputDir, pass -BinDirectory <that folder>.") -f ($missingPrereqs -join "`n  ")
    throw $prereqMessage
}

# Output directory: explicit -OutputDirectory wins; otherwise the approved
# temp root when present, else %TEMP%. Per-fixture subfolders keep each
# fixture's rsp/exe/pdb apart.
if ($OutputDirectory) {
    $OutputRoot = Resolve-FromBase -BaseDir (Get-Location).Path -Path $OutputDirectory
} else {
    $approvedTempRoot = 'C:\Users\peter\AppData\Local\Temp\opencode'
    $tempRoot = if (Test-Path -LiteralPath $approvedTempRoot -PathType Container) {
        $approvedTempRoot
    } else { [IO.Path]::GetTempPath() }
    $OutputRoot = Join-Path $tempRoot 'sentinel-hardening-tests'
}
$normalizedOutputRoot = [IO.Path]::GetFullPath($OutputRoot).TrimEnd('\')
if ($normalizedOutputRoot -ieq [IO.Path]::GetFullPath($ManagedRoot).TrimEnd('\') -or
    $normalizedOutputRoot -ieq [IO.Path]::GetFullPath($BinDir).TrimEnd('\')) {
    throw "Refusing output directory '$OutputRoot': it is the managed or bin folder; test artifacts must not overwrite the build outputs. Pass -OutputDirectory elsewhere."
}
if (-not (Test-Path $OutputRoot)) { New-Item -ItemType Directory -Path $OutputRoot -Force | Out-Null }

$csc = Find-Csc -ExplicitPath $CompilerPath
$isFrameworkCsc = ($csc.Kind -match 'Framework64')
$frameworkRefs = @(Get-FrameworkReferencePaths -ExplicitPaths $ReferencePaths)
if ($frameworkRefs.Count -eq 0) {
    throw "No framework references were resolved. Install the .NET Framework 4.8 targeting pack, or pass -ReferencePaths <folder or dlls>."
}
$frameworkSourceDesc = if ($ReferencePaths -and $ReferencePaths.Count -gt 0) {
    'explicit -ReferencePaths'
} else { 'auto-discovered net48 targeting pack' }

Write-Host "run-hardening-tests.ps1  Output=$OutputRoot  Timeout=${TimeoutSeconds}s per process"
Write-Host "  managed : $ManagedRoot"
Write-Host "  bin     : $BinDir"
Write-Host "  csc.exe : $($csc.Path)  [$($csc.Kind)]"
Write-Host "  refs    : $($frameworkRefs.Count) framework reference(s) ($frameworkSourceDesc)"

# Fixture selection (-Test matches Name, test file name, or its stem).
$selected = New-Object System.Collections.Generic.List[object]
if ($Test -and $Test.Count -gt 0) {
    $unmatched = New-Object System.Collections.Generic.List[string]
    foreach ($token in $Test) {
        $found = $false
        foreach ($group in $FixtureGroups) {
            $testLeaf = [IO.Path]::GetFileName([string]$group.Test)
            $testStem = [IO.Path]::GetFileNameWithoutExtension([string]$group.Test)
            if ([string]$group.Name -ieq $token -or $testLeaf -ieq $token -or $testStem -ieq $token) { $found = $true }
        }
        if (-not $found) { $unmatched.Add($token) }
    }
    if ($unmatched.Count -gt 0) {
        $available = ($FixtureGroups | ForEach-Object { [string]$_.Name }) -join ', '
        throw "-Test matched no fixture: $($unmatched -join ', '). Available fixtures: $available"
    }
    foreach ($group in $FixtureGroups) {
        $testLeaf = [IO.Path]::GetFileName([string]$group.Test)
        $testStem = [IO.Path]::GetFileNameWithoutExtension([string]$group.Test)
        foreach ($token in $Test) {
            if ([string]$group.Name -ieq $token -or $testLeaf -ieq $token -or $testStem -ieq $token) {
                $selected.Add($group)
                break
            }
        }
    }
} else {
    foreach ($group in $FixtureGroups) { $selected.Add($group) }
}
if ($selected.Count -eq 0) { throw "No hardening fixtures selected. Available: $(($FixtureGroups | ForEach-Object { [string]$_.Name }) -join ', ')" }

# Unknown *Tests.cs files (no source group in $FixtureGroups) must never
# be silently skipped: on a default unscoped run they fail the run; with
# an explicit -Test selector they only warn (the caller scoped the run).
$ungroupedIsFailure = -not ($Test -and $Test.Count -gt 0)
$knownTestFiles = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
foreach ($group in $FixtureGroups) { [void]$knownTestFiles.Add([IO.Path]::GetFileName([string]$group.Test)) }
$ungrouped = New-Object System.Collections.Generic.List[string]
$testsDir = Join-Path $ManagedRoot 'tests'
if (Test-Path -LiteralPath $testsDir -PathType Container) {
    foreach ($testFile in (Get-ChildItem -LiteralPath $testsDir -Filter '*Tests.cs' -File | Sort-Object FullName)) {
        if (-not $knownTestFiles.Contains($testFile.Name)) { $ungrouped.Add($testFile.FullName) }
    }
}
foreach ($path in $ungrouped) {
    if ($ungroupedIsFailure) {
        Write-Warning "Ungrouped test file (no fixture source group in $PSCommandPath; FAILING this default run): $path"
    } else {
        Write-Warning "Ungrouped test file (no fixture source group in $PSCommandPath; not run in this scoped run): $path"
    }
}

$passed = New-Object System.Collections.Generic.List[string]
$failed = New-Object System.Collections.Generic.List[string]

foreach ($group in $selected) {
    $name = [string]$group.Name
    Write-Host ""
    Write-Host "== $name =="
    try {
        if ($name -notmatch '^[A-Za-z0-9_.-]+$') {
            throw "Fixture Name '$name' contains characters that are unsafe for an output folder name (allowed: letters, digits, '_', '.', '-')."
        }
        $fixtureDir = Join-Path $OutputRoot $name
        if (-not (Test-Under -Child $fixtureDir -Parent $OutputRoot)) {
            throw "Refusing fixture folder '$fixtureDir': it is not under '$OutputRoot'."
        }
        New-Item -ItemType Directory -Path $fixtureDir -Force | Out-Null
        $exePath = Join-Path $fixtureDir ($name + '.exe')
        $rspPath = Join-Path $fixtureDir ($name + '.rsp')

        # Drop stale artifacts first so a failed compile can never be
        # mistaken for a success by a leftover exe from an earlier run.
        Remove-Item -LiteralPath $exePath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath ([IO.Path]::ChangeExtension($exePath, '.pdb')) -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath $rspPath -Force -ErrorAction SilentlyContinue

        # Resolve the fixture file plus its Sources entries (deduplicated).
        $sourceFiles = New-Object System.Collections.Generic.List[string]
        $seenSources = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
        $missingFiles = New-Object System.Collections.Generic.List[string]
        $entries = @([string]$group.Test)
        if ($null -ne $group.Sources) { $entries += @($group.Sources) }
        foreach ($entry in $entries) {
            $expanded = @(Expand-SourceEntry -BaseDir $ManagedRoot -Entry ([string]$entry))
            if ($expanded.Count -eq 0) {
                $missingFiles.Add("$entry (wildcard matched no files)")
                continue
            }
            foreach ($path in $expanded) {
                if (-not (Test-Path -LiteralPath $path -PathType Leaf)) {
                    $missingFiles.Add($path)
                } elseif ($seenSources.Add($path)) {
                    $sourceFiles.Add($path)
                }
            }
        }
        if ($missingFiles.Count -gt 0) {
            throw ("Missing source file(s) for fixture '{0}':`n  {1}`nFix the file or the `$FixtureGroups entry for this fixture in this script." -f $name, ($missingFiles -join "`n  "))
        }
        if ($sourceFiles.Count -eq 0) { throw "Fixture '$name' resolved to zero source files." }

        # References: framework pile plus the declared build-output dlls.
        $refPaths = New-Object System.Collections.Generic.List[string]
        $seenRefs = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
        foreach ($refPath in $frameworkRefs) {
            if ($seenRefs.Add($refPath)) { $refPaths.Add($refPath) }
        }
        $declaredRefs = @()
        if ($null -ne $group.References) { $declaredRefs = @($group.References) }
        foreach ($referenceKind in $declaredRefs) {
            $kindPath = $null
            if ($referenceKind -ieq 'Contract') { $kindPath = $contractDll }
            elseif ($referenceKind -ieq 'PluginApi') { $kindPath = $pluginApiDll }
            elseif ($referenceKind -ieq 'Rage') {
                $kindPath = $rageDll
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Rage first with managed\build.ps1."
                }
            }
            elseif ($referenceKind -ieq 'ReaderFixture') {
                $kindPath = $readerFixtureDll
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Managed.ReaderFixture first with managed\build.ps1."
                }
            }
            elseif ($referenceKind -ieq 'TickFiberFixture') {
                $kindPath = $tickFiberFixtureDll
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Managed.TickFiberFixture first with managed\build.ps1."
                }
            }
            elseif ($referenceKind -ieq 'UnloadFixture') {
                $kindPath = Join-Path $BinDir 'Sentinel.Managed.UnloadFixture.dll'
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Managed.UnloadFixture first."
                }
            }
            elseif ($referenceKind -ieq 'WorldFixture') {
                $kindPath = $worldFixtureDll
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Managed.WorldFixture first with managed\build.ps1."
                }
            }
            elseif ($referenceKind -ieq 'TrainerDemo') {
                $kindPath = $trainerDemoDll
                if (-not (Test-Path -LiteralPath $kindPath -PathType Leaf)) {
                    throw "Fixture '$name' requires '$kindPath'; build Sentinel.Managed.TrainerDemo first with managed\build.ps1."
                }
            }
            else {
                throw "Fixture '$name' declares unknown References entry '$referenceKind'. Supported: Contract, PluginApi, Rage, ReaderFixture, TickFiberFixture, WorldFixture, TrainerDemo."
            }
            if ($seenRefs.Add($kindPath)) { $refPaths.Add($kindPath) }
        }

        # Response file: mirrors build.ps1's csc invocation, adapted to a
        # C# 5 net48 x64 exe. LangVersion 5 matches the fixture headers
        # and every managed csproj; the defines match build.ps1's
        # netframework set plus TRACE.
        $rspLines = New-Object System.Collections.Generic.List[string]
        $rspLines.Add('/nologo')
        $rspLines.Add('/nostdlib')
        $rspLines.Add('/target:exe')
        $rspLines.Add("/out:`"$exePath`"")
        $rspLines.Add('/langversion:5')
        $rspLines.Add('/define:NETFRAMEWORK;NETFRAMEWORK48;NETFRAMEWORK48_OR_GREATER;TRACE')
        if ($group.ContainsKey('Defines')) { $rspLines.Add('/define:' + $group.Defines) }
        $rspLines.Add('/warn:4')
        $rspLines.Add('/debug:pdbonly')
        $rspLines.Add('/optimize+')
        $rspLines.Add('/platform:x64')
        $rspLines.Add('/nowarn:1701,1702')
        if (-not $isFrameworkCsc) { $rspLines.Add('/deterministic+'); $rspLines.Add('/utf8output') }
        if (-not $isFrameworkCsc) { $rspLines.Add('/pathmap:"' + $ManagedRoot + '=/_/"') }
        foreach ($refPath in $refPaths) { $rspLines.Add('/reference:"' + $refPath + '"') }
        foreach ($source in $sourceFiles) { $rspLines.Add("`"$source`"") }
        Write-RspFile $rspPath $rspLines.ToArray()

        Write-Host "  compile: $($sourceFiles.Count) source(s), $($refPaths.Count) reference(s) -> $exePath"
        $compile = Invoke-BoundedProcess -FilePath $csc.Path `
            -Arguments ('/noconfig @"' + (Split-Path -Leaf $rspPath) + '"') `
            -WorkingDirectory $fixtureDir -TimeoutSeconds $TimeoutSeconds -Label "csc ($name)"
        if ($compile.Stdout) { Write-Host $compile.Stdout.TrimEnd() }
        if ($compile.Stderr) { Write-Host $compile.Stderr.TrimEnd() }
        if ($compile.TimedOut) {
            throw "csc timed out after ${TimeoutSeconds}s and was killed for fixture '$name'. Response file: $rspPath"
        }
        if ($compile.ExitCode -ne 0) {
            throw "csc failed for fixture '$name' (exit $($compile.ExitCode)). Response file: $rspPath"
        }
        if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
            throw "csc reported success but '$exePath' was not produced."
        }
        Write-Host "    compile ok ($($compile.Seconds)s)"

        # Runtime copies so the exe can resolve its references from its
        # own folder (the fixtures' working directory below).
        Copy-Item -LiteralPath $contractDll -Destination $fixtureDir -Force
        Copy-Item -LiteralPath $pluginApiDll -Destination $fixtureDir -Force
        if ($declaredRefs -contains 'Rage') {
            Copy-Item -LiteralPath $rageDll -Destination $fixtureDir -Force
        }
        if ($declaredRefs -contains 'UnloadFixture') {
            Copy-Item -LiteralPath (Join-Path $BinDir 'Sentinel.Managed.UnloadFixture.dll') -Destination $fixtureDir -Force
        }
        if ($declaredRefs -contains 'ReaderFixture') {
            Copy-Item -LiteralPath $readerFixtureDll -Destination $fixtureDir -Force
        }
        if ($declaredRefs -contains 'WorldFixture') {
            Copy-Item -LiteralPath $worldFixtureDll -Destination $fixtureDir -Force
        }
        if ($declaredRefs -contains 'TickFiberFixture') {
            Copy-Item -LiteralPath $tickFiberFixtureDll -Destination $fixtureDir -Force
            $tickFiberEntry = [IO.Path]::ChangeExtension($tickFiberFixtureDll, '.entry')
            if (-not (Test-Path -LiteralPath $tickFiberEntry -PathType Leaf)) {
                throw "Fixture '$name' requires '$tickFiberEntry'; run managed\build.ps1 to copy the entry sidecar."
            }
            Copy-Item -LiteralPath $tickFiberEntry -Destination $fixtureDir -Force
        }
        if ($declaredRefs -contains 'TrainerDemo') {
            Copy-Item -LiteralPath $trainerDemoDll -Destination $fixtureDir -Force
            Copy-Item -LiteralPath ([IO.Path]::ChangeExtension($trainerDemoDll, '.entry')) -Destination $fixtureDir -Force
        }

        # Optional per-group file copies (leaf name preserved, must land
        # inside the fixture folder). Used by groups whose test needs a
        # source/data file beside its exe at runtime.
        if ($group.ContainsKey('Copy')) {
            foreach ($copyEntry in @($group.Copy)) {
                $copySource = Resolve-FromBase -BaseDir $ManagedRoot -Path ([string]$copyEntry)
                if (-not (Test-Path -LiteralPath $copySource -PathType Leaf)) {
                    throw "Fixture '$name' Copy entry not found: '$copyEntry' (resolved: $copySource)."
                }
                $copyDestination = Join-Path $fixtureDir ([IO.Path]::GetFileName($copySource))
                if (-not (Test-Under -Child $copyDestination -Parent $fixtureDir)) {
                    throw "Refusing Copy destination '$copyDestination': it is not under '$fixtureDir'."
                }
                Copy-Item -LiteralPath $copySource -Destination $copyDestination -Force
            }
        }

        Write-Host "  run: $exePath"
        $run = Invoke-BoundedProcess -FilePath $exePath -Arguments '' `
            -WorkingDirectory $fixtureDir -TimeoutSeconds $TimeoutSeconds -Label "test ($name)"
        if ($run.Stdout) { Write-Host $run.Stdout.TrimEnd() } else { Write-Host "    (no stdout)" }
        if ($run.Stderr) { Write-Host $run.Stderr.TrimEnd() }
        if ($run.TimedOut) {
            throw "test '$name' timed out after ${TimeoutSeconds}s and was killed"
        }
        if ($run.ExitCode -ne 0) {
            throw "test '$name' failed (exit $($run.ExitCode))"
        }
        Write-Host "    PASS $name ($($run.Seconds)s)"
        $passed.Add($name)
    }
    catch {
        $reason = $_.Exception.Message
        Write-Host ('  FAIL {0}: {1}' -f $name, $reason)
        $failed.Add(('{0}: {1}' -f $name, $reason))
    }
}

if ($ungrouped.Count -gt 0 -and $ungroupedIsFailure) {
    $failed.Add('ungrouped *Tests.cs file(s) with no $FixtureGroups entry (add a source group in this script, or scope the run with -Test): ' + ($ungrouped -join '; '))
}

Write-Host ""
Write-Host "run-hardening-tests: $($passed.Count) passed, $($failed.Count) failed (of $($passed.Count + $failed.Count) run); output: $OutputRoot"
foreach ($name in $passed) { Write-Host "  PASS $name" }
foreach ($line in $failed) { Write-Host "  FAIL $line" }
if ($ungrouped.Count -gt 0) {
    Write-Host "  UNGROUPED (no `$FixtureGroups entry; add a source group and report it to the parent):"
    foreach ($path in $ungrouped) { Write-Host "    $path" }
}
if ($failed.Count -gt 0) {
    throw "run-hardening-tests.ps1 FAILED ($($failed.Count) of $($passed.Count + $failed.Count)): $($failed -join '; ')"
}
Write-Host "run-hardening-tests: ALL PASS"
