<#
.SYNOPSIS
  Offline build of the synthetic managed bridge assemblies in managed\.

.DESCRIPTION
  Compiles every project found directly under managed\ (a folder holding a
  .csproj) with the installed Roslyn csc.exe, writing flat outputs to
  managed\bin\. No dotnet, MSBuild project build, NuGet restore or network
  access is used at any point; MSBuild is only probed and logged.

  Reference sets are explicit and /nostdlib + /noconfig are always passed,
  so the csc.rsp sitting beside the VS csc.exe (which references the .NET
  Framework assemblies) cannot leak into a netstandard build:

    netstandard2.0  ->  every .dll in the netstandard2.0 reference folder
                        (NETStandard.Library 2.0.3 ref folder from the local
                        NuGet cache, or an installed ref pack / -NetStandardRefDir).
                        A netstandard2.1 folder is rejected, never substituted.
    net48           ->  every .dll in the root of the .NET Framework 4.8
                        targeting pack, plus the netstandard/System.Runtime
                        facades, so a net48 assembly can consume the
                        netstandard2.0 contract.

  Each project's TargetFramework, AssemblyName, LangVersion, PlatformTarget,
  ProjectReference and Reference items are read from its .csproj. Projects
  are compiled in ProjectReference dependency order; a missing .cs file set
  in a project is a warning (the project is skipped), not a fatal error, so
  the script is safe to run/import while sibling work is still landing.

.EXAMPLE
  From the repository root:

    & managed\build.ps1

.EXAMPLE
  & managed\build.ps1 -Configuration Debug -Clean -Only Sentinel.Managed.Bootstrap

.NOTES
  Invoked with & from any working directory; all paths derive from the
  script location. Throws (never `exit`) on failure, so the host shell
  survives. See toolchain-evidence.md for the probed paths and versions
  this discovery logic was written against.
#>
[CmdletBinding()]
param(
    [Parameter()][ValidateSet('Release','Debug')][string]$Configuration = 'Release',
    [Parameter()][string]$OutputDir = '',
    [Parameter()][string[]]$Only = @(),
    [Parameter()][switch]$Clean,
    [Parameter()][string]$CscPath = '',
    [Parameter()][string]$NetStandardRefDir = '',
    [Parameter()][string]$NetFrameworkRefDir = '',
    [Parameter()][string]$LangVersion = ''
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest

# Offline only: never let a descendant tool reach out to telemetry/network.
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'
$env:DOTNET_SKIP_FIRST_TIME_EXPERIENCE = '1'

# ---------------------------------------------------------------------------
# Small helpers
# ---------------------------------------------------------------------------

function Resolve-ManagedRoot {
    if ($PSScriptRoot) { return $PSScriptRoot }
    $candidate = Join-Path (Get-Location).Path 'managed'
    if (Test-Path (Join-Path $candidate 'ABI.md')) { return $candidate }
    throw "Cannot locate the managed folder: run via '& managed\build.ps1' from the repo root, or pass an explicit -OutputDir under it."
}

function Get-FileVersionText {
    param([Parameter(Mandatory)][string]$Path)
    $item = Get-Item -LiteralPath $Path -ErrorAction Stop
    $ver = $item.VersionInfo.FileVersion
    if (-not $ver) { $ver = $item.VersionInfo.ProductVersion }
    return $ver
}

function Get-AssemblyVersion {
    param([Parameter(Mandatory)][string]$Path)
    try { return ([System.Reflection.AssemblyName]::GetAssemblyName($Path)).Version.ToString() }
    catch { return $null }
}

function Test-Under {
    param([string]$Child, [string]$Parent)
    $c = [IO.Path]::GetFullPath($Child).TrimEnd('\')
    $p = [IO.Path]::GetFullPath($Parent).TrimEnd('\')
    return $c.StartsWith($p + '\', [StringComparison]::OrdinalIgnoreCase)
}

function Write-RspFile {
    param([string]$Path, [string[]]$Lines)
    $dir = Split-Path -Parent $Path
    if (-not (Test-Path $dir)) { New-Item -ItemType Directory -Path $dir -Force | Out-Null }
    $text = ($Lines -join "`r`n") + "`r`n"
    [IO.File]::WriteAllText($Path, $text, (New-Object System.Text.UTF8Encoding($false)))
}

# ---------------------------------------------------------------------------
# Toolchain discovery (installed tools only; nothing is downloaded)
# ---------------------------------------------------------------------------

function Find-Csc {
    $searched = New-Object System.Collections.Generic.List[string]
    if ($CscPath) {
        if (Test-Path -LiteralPath $CscPath -PathType Leaf) {
            $fullPath = [IO.Path]::GetFullPath($CscPath)
            $kind = if ($fullPath -match '(?i)\\Framework64\\v4\.0\.30319\\csc\.exe$') {
                'Framework64 csc (explicit; C# 5 only)'
            } else { 'explicit' }
            return [pscustomobject]@{ Path = $fullPath; Kind = $kind }
        }
        $searched.Add("explicit -CscPath: $CscPath (missing)")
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
    if ($windir) {
        $frameworkCsc = Join-Path $windir 'Microsoft.NET\Framework64\v4.0.30319\csc.exe'
        $searched.Add($frameworkCsc)
        if (Test-Path $frameworkCsc) { return [pscustomobject]@{ Path = $frameworkCsc; Kind = 'Framework64 csc (C# 5 only)' } }
    }
    throw "No csc.exe found. Searched:`n  $($searched -join "`n  ")`nInstall Visual Studio/.NET SDK, or pass -CscPath."
}

function Find-MsBuild {
    $programFiles = $env:ProgramFiles
    $windir = $env:WINDIR
    $patterns = @()
    if ($programFiles) {
        $patterns += Join-Path $programFiles 'Microsoft Visual Studio\*\*\MSBuild\Current\Bin\amd64\MSBuild.exe'
        $patterns += Join-Path $programFiles 'Microsoft Visual Studio\*\*\MSBuild\Current\Bin\MSBuild.exe'
        $patterns += Join-Path $programFiles 'dotnet\sdk\*\MSBuild.dll'
    }
    if ($windir) { $patterns += Join-Path $windir 'Microsoft.NET\Framework64\v4.0.30319\MSBuild.exe' }
    foreach ($pattern in $patterns) {
        $hits = @(Get-ChildItem -Path $pattern -File -ErrorAction SilentlyContinue | Sort-Object FullName -Descending)
        if ($hits.Count -gt 0) { return $hits[0].FullName }
    }
    return $null
}

function Get-NuGetPackagesRoot {
    if ($env:NUGET_PACKAGES) { return $env:NUGET_PACKAGES }
    return (Join-Path $HOME '.nuget\packages')
}

function Find-NetStandardRefDir {
    param([Parameter(Mandatory)][string]$Version)  # e.g. '2.0' -> folder segment netstandard2.0
    $leaf = "netstandard$Version"
    $searched = New-Object System.Collections.Generic.List[string]
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($NetStandardRefDir) { $candidates.Add($NetStandardRefDir) }
    $programFiles = $env:ProgramFiles
    if ($programFiles) {
        $packRoot = Join-Path $programFiles 'dotnet\packs\NETStandard.Library.Ref'
        $pattern = Join-Path $packRoot "*\ref\$leaf"
        $searched.Add($pattern)
        if (Test-Path $packRoot) {
            Get-ChildItem -Path $pattern -Directory -ErrorAction SilentlyContinue |
                Sort-Object FullName -Descending | ForEach-Object { $candidates.Add($_.FullName) }
        }
    }
    $nuget = Get-NuGetPackagesRoot
    $patterns = @(
        (Join-Path $nuget "netstandard.library\*\build\$leaf\ref"),
        (Join-Path $nuget "netstandard.library.ref\*\ref\$leaf")
    )
    foreach ($pattern in $patterns) {
        $searched.Add($pattern)
        Get-ChildItem -Path $pattern -Directory -ErrorAction SilentlyContinue |
            Sort-Object FullName -Descending | ForEach-Object { $candidates.Add($_.FullName) }
    }
    if ($NetStandardRefDir) { $searched.Add("explicit -NetStandardRefDir: $NetStandardRefDir") }

    foreach ($candidate in $candidates) {
        $netstandardDll = Join-Path $candidate 'netstandard.dll'
        if (-not (Test-Path $netstandardDll)) { continue }
        $asmVersion = Get-AssemblyVersion $netstandardDll
        # Genuine-version gate: a 2.1 ref folder must never satisfy a 2.0 build.
        if ($Version -eq '2.0' -and $asmVersion -ne '2.0.0.0') { continue }
        if ($Version -eq '2.1' -and $asmVersion -ne '2.1.0.0') { continue }
        return $candidate
    }
    $message = "No netstandard$Version reference folder found (assembly version must be $Version.0.0). Searched:`n  {0}`n" +
               "This is an offline build: extract NETStandard.Library $Version or pass -NetStandardRefDir <folder containing netstandard.dll>."
    throw ($message -f ($searched -join "`n  "))
}

function Find-NetFrameworkRefDir {
    param([Parameter(Mandatory)][string]$Version)  # e.g. '4.8' -> v4.8
    $searched = New-Object System.Collections.Generic.List[string]
    $candidates = New-Object System.Collections.Generic.List[string]
    if ($NetFrameworkRefDir) { $candidates.Add($NetFrameworkRefDir); $searched.Add("explicit -NetFrameworkRefDir: $NetFrameworkRefDir") }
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
               "Install the targeting pack, or pass -NetFrameworkRefDir <v$Version folder>."
    throw ($message -f ($searched -join "`n  "))
}

# ---------------------------------------------------------------------------
# Project discovery from .csproj files
# ---------------------------------------------------------------------------

function Get-XmlTexts {
    param([System.Xml.XmlNode]$Root, [string]$LocalName)
    $nodes = $Root.SelectNodes("//*[local-name()='$LocalName']")
    $texts = @()
    foreach ($n in $nodes) { if ($n.InnerText) { $texts += $n.InnerText.Trim() } }
    return $texts
}

function Get-ProjectInfo {
    param([Parameter(Mandatory)][string]$CsprojPath)
    $dir = Split-Path -Parent $CsprojPath
    $stem = [IO.Path]::GetFileNameWithoutExtension($CsprojPath)
    [xml]$xml = Get-Content -LiteralPath $CsprojPath -Raw

    $targetFramework = (Get-XmlTexts $xml 'TargetFramework' | Select-Object -First 1)
    if (-not $targetFramework) {
        $multi = (Get-XmlTexts $xml 'TargetFrameworks' | Select-Object -First 1)
        if ($multi) { $targetFramework = ($multi -split ';')[0].Trim() }
    }
    if (-not $targetFramework) { throw "$CsprojPath declares no TargetFramework." }

    $assemblyName = (Get-XmlTexts $xml 'AssemblyName' | Select-Object -First 1)
    if (-not $assemblyName) { $assemblyName = $stem }
    $langVersion = (Get-XmlTexts $xml 'LangVersion' | Select-Object -First 1)
    if (-not $langVersion) { $langVersion = '7.3' }
    $platformTarget = (Get-XmlTexts $xml 'PlatformTarget' | Select-Object -First 1)
    $assemblyVersion = (Get-XmlTexts $xml 'AssemblyVersion' | Select-Object -First 1)
    if (-not $assemblyVersion) { $assemblyVersion = '1.0.0.0' }
    $fileVersion = (Get-XmlTexts $xml 'FileVersion' | Select-Object -First 1)
    if (-not $fileVersion) { $fileVersion = $assemblyVersion }

    $kind = $null; $refVersion = $null
    if ($targetFramework -match '^netstandard(\d+\.\d+)$') {
        $kind = 'netstandard'; $refVersion = $Matches[1]
    } elseif ($targetFramework -eq 'net48' -or $targetFramework -eq 'net481' -or
              $targetFramework -match 'Version=v4\.8\.1' -or $targetFramework -match 'Version=v4\.8[^0-9]') {
        $kind = 'netframework'
        $refVersion = if ($targetFramework -match '4\.8\.1' -or $targetFramework -eq 'net481') { '4.8.1' } else { '4.8' }
    } else {
        throw "$CsprojPath targets '$targetFramework', which build.ps1 does not compile. Supported: netstandard2.0, net48."
    }

    $projectRefs = New-Object System.Collections.Generic.List[string]
    foreach ($node in $xml.SelectNodes("//*[local-name()='ProjectReference']")) {
        $include = $node.GetAttribute('Include')
        if ($include) {
            $resolved = [IO.Path]::GetFullPath((Join-Path $dir $include))
            $projectRefs.Add($resolved)
        }
    }
    $references = New-Object System.Collections.Generic.List[string]
    foreach ($node in $xml.SelectNodes("//*[local-name()='Reference']")) {
        $include = $node.GetAttribute('Include')
        if ($include) { $references.Add($include) }
    }

    return [pscustomobject]@{
        CsprojPath     = $CsprojPath
        ProjectDir     = $dir
        AssemblyName   = $assemblyName
        TargetFramework = $targetFramework
        Kind           = $kind
        RefVersion     = $refVersion
        LangVersion    = $langVersion
        PlatformTarget = $platformTarget
        AssemblyVersion = $assemblyVersion
        FileVersion    = $fileVersion
        ProjectRefs    = $projectRefs
        References     = $references
        OutputPath     = $null  # filled once the output folder is resolved
    }
}

function Get-Sources {
    param([Parameter(Mandatory)][string]$ProjectDir)
    $sources = @()
    Get-ChildItem -LiteralPath $ProjectDir -Recurse -Filter '*.cs' -File | ForEach-Object {
        $relative = $_.FullName.Substring($ProjectDir.Length).TrimStart('\')
        if ($relative -match '^(bin|obj)(\\|$)' -or $relative -match '\\(bin|obj)\\') { return }
        $sources += $_.FullName
    }
    return @($sources | Sort-Object)
}

# ---------------------------------------------------------------------------
# Main
# ---------------------------------------------------------------------------

$ManagedRoot = Resolve-ManagedRoot
$BinDir = if ($OutputDir) {
    if ([IO.Path]::IsPathRooted($OutputDir)) { [IO.Path]::GetFullPath($OutputDir) }
    else { [IO.Path]::GetFullPath((Join-Path $ManagedRoot $OutputDir)) }
} else { Join-Path $ManagedRoot 'bin' }
$ObjDir = Join-Path $BinDir 'obj'

if ($Clean) {
    if (-not (Test-Under $BinDir $ManagedRoot)) {
        throw "Refusing to clean '$BinDir': it is not inside '$ManagedRoot'."
    }
    if (Test-Path $BinDir) { Remove-Item -LiteralPath $BinDir -Recurse -Force }
}
if (-not (Test-Path $BinDir)) { New-Item -ItemType Directory -Path $BinDir -Force | Out-Null }
if (-not (Test-Path $ObjDir)) { New-Item -ItemType Directory -Path $ObjDir -Force | Out-Null }

$csc = Find-Csc
$msbuild = Find-MsBuild
$isFrameworkCsc = ($csc.Kind -match 'Framework64')
Write-Host "build.ps1  Configuration=$Configuration  Output=$BinDir"
Write-Host "  csc.exe : $($csc.Path)  [$($csc.Kind)]  FileVersion=$(Get-FileVersionText $csc.Path)"
if ($msbuild) { Write-Host "  msbuild : $msbuild  FileVersion=$(Get-FileVersionText $msbuild)  (probed only; compilation is direct csc)" }
else { Write-Host "  msbuild : (none found; direct csc does not need it)" }

$csprojFiles = @(Get-ChildItem -LiteralPath $ManagedRoot -Directory |
                 Sort-Object FullName |
                 ForEach-Object { Get-ChildItem -LiteralPath $_.FullName -Filter '*.csproj' -File | Sort-Object FullName })
if ($csprojFiles.Count -eq 0) { throw "No .csproj found directly under '$ManagedRoot' (expected one per project folder)." }

# A folder with sources but no .csproj is not built (its TargetFramework is
# unknown); say so loudly instead of silently dropping it.
foreach ($dir in (Get-ChildItem -LiteralPath $ManagedRoot -Directory |
                  Where-Object { [IO.Path]::GetFullPath($_.FullName) -ne [IO.Path]::GetFullPath($BinDir) })) {
    $dirCsproj = @(Get-ChildItem -LiteralPath $dir.FullName -Filter '*.csproj' -File)
    if ($dirCsproj.Count -eq 0 -and @(Get-ChildItem -LiteralPath $dir.FullName -Recurse -Filter '*.cs' -File).Count -gt 0) {
        Write-Warning "Ignoring '$($dir.Name)': it contains .cs files but no .csproj, so its target framework is unknown."
    }
}

$projects = @{}
$projectList = New-Object System.Collections.Generic.List[object]
foreach ($file in $csprojFiles) {
    $info = Get-ProjectInfo $file.FullName
    $info.OutputPath = Join-Path $BinDir ($info.AssemblyName + '.dll')
    $projects[[IO.Path]::GetFullPath($file.FullName)] = $info
    $projectList.Add($info)
}
$duplicateNames = @($projectList | Group-Object AssemblyName | Where-Object Count -gt 1)
if ($duplicateNames.Count -gt 0) {
    throw "Duplicate AssemblyName values are not supported: $(($duplicateNames | ForEach-Object Name) -join ', ')"
}

# Selection (-Only matches AssemblyName or project folder name), then expand
# transitive ProjectReference dependencies so a lone -Only still builds what
# it needs, in order.
$selected = New-Object System.Collections.Generic.List[object]
if ($Only.Count -gt 0) {
    foreach ($info in $projectList) {
        $folderName = Split-Path -Leaf $info.ProjectDir
        if ($Only -contains $info.AssemblyName -or $Only -contains $folderName) { $selected.Add($info) }
    }
    if ($selected.Count -eq 0) {
        $available = ($projectList | ForEach-Object { "$($_.AssemblyName) ($($_.TargetFramework))" }) -join ', '
        throw "-Only matched no project. Available: $available"
    }
} else {
    foreach ($info in $projectList) { $selected.Add($info) }
}
$buildSet = @{}
$expandQueue = New-Object System.Collections.Generic.Queue[object]
foreach ($info in $selected) { $expandQueue.Enqueue($info) }
while ($expandQueue.Count -gt 0) {
    $current = $expandQueue.Dequeue()
    $key = [IO.Path]::GetFullPath($current.CsprojPath)
    if ($buildSet.ContainsKey($key)) { continue }
    $buildSet[$key] = $current
    foreach ($depPath in $current.ProjectRefs) {
        $depKey = [IO.Path]::GetFullPath($depPath)
        if (-not $projects.ContainsKey($depKey)) {
            throw "$($current.AssemblyName) references '$depPath', which is not a project directly under '$ManagedRoot'."
        }
        $expandQueue.Enqueue($projects[$depKey])
    }
}

# Dependency order (ProjectReference edges first), with cycle detection.
$ordered = New-Object System.Collections.Generic.List[object]
$visitActive = @{}
$visitDone = @{}
$visitOrder = New-Object System.Collections.Generic.List[string]
function Visit-Project {
    param([object]$Info)
    $key = [IO.Path]::GetFullPath($Info.CsprojPath)
    if ($visitDone.ContainsKey($key)) { return }
    if ($visitActive.ContainsKey($key)) {
        throw "ProjectReference cycle detected at '$($Info.AssemblyName)' (order: $($visitOrder -join ' -> '))."
    }
    $visitActive[$key] = $true
    $visitOrder.Add($Info.AssemblyName)
    foreach ($depPath in $Info.ProjectRefs) {
        $depKey = [IO.Path]::GetFullPath($depPath)
        if ($buildSet.ContainsKey($depKey)) { Visit-Project $buildSet[$depKey] }
    }
    $visitActive.Remove($key)
    $visitDone[$key] = $true
    $ordered.Add($Info)
}
foreach ($info in ($buildSet.Values | Sort-Object AssemblyName, CsprojPath)) { Visit-Project $info }

# Reference folders, resolved once each (genuine-version checked).
$netStandardRefCache = @{}
$netFrameworkRefCache = @{}
function Resolve-RefFolder {
    param([object]$Info)
    if ($Info.Kind -eq 'netstandard') {
        if (-not $netStandardRefCache.ContainsKey($Info.RefVersion)) {
            $netStandardRefCache[$Info.RefVersion] = Find-NetStandardRefDir $Info.RefVersion
        }
        return $netStandardRefCache[$Info.RefVersion]
    }
    if (-not $netFrameworkRefCache.ContainsKey($Info.RefVersion)) {
        $netFrameworkRefCache[$Info.RefVersion] = Find-NetFrameworkRefDir $Info.RefVersion
    }
    return $netFrameworkRefCache[$Info.RefVersion]
}

function Get-FrameworkDefines {
    param([object]$Info)
    if ($Info.Kind -eq 'netstandard') {
        $major = $Info.RefVersion.Split('.')[0]
        $minor = $Info.RefVersion.Split('.')[1]
        $symbol = "NETSTANDARD${major}_${minor}"
        return @('NETSTANDARD', $symbol, "${symbol}_OR_GREATER")
    }
    $compact = $Info.RefVersion.Replace('.', '')
    return @('NETFRAMEWORK', "NETFRAMEWORK$compact", "NETFRAMEWORK${compact}_OR_GREATER")
}

# ---------------------------------------------------------------------------
# Compile each project
# ---------------------------------------------------------------------------

$built = New-Object System.Collections.Generic.List[string]
$skipped = New-Object System.Collections.Generic.List[string]
$totalTimer = [Diagnostics.Stopwatch]::StartNew()

foreach ($info in $ordered) {
    $sources = @(Get-Sources $info.ProjectDir)
    if ($sources.Count -eq 0) {
        Write-Warning "Skipping $($info.AssemblyName): no .cs files under $($info.ProjectDir) yet."
        Remove-Item -LiteralPath $info.OutputPath -Force -ErrorAction SilentlyContinue
        Remove-Item -LiteralPath ([IO.Path]::ChangeExtension($info.OutputPath, '.pdb')) -Force -ErrorAction SilentlyContinue
        $skipped.Add($info.AssemblyName)
        continue
    }

    $langVersion = if ($LangVersion) { $LangVersion } else { $info.LangVersion }
    if ($isFrameworkCsc) {
        $major = 0
        if ([int]::TryParse(($langVersion -split '\.')[0], [ref]$major) -and $major -gt 5) {
            throw "$($info.AssemblyName) needs LangVersion $langVersion, but the resolved csc.exe ($($csc.Path)) is the C# 5-only Framework csc. Pass -CscPath to a Roslyn csc.exe."
        }
    }

    $refDir = Resolve-RefFolder $info
    $refPaths = New-Object System.Collections.Generic.List[string]
    $seenRefs = New-Object 'System.Collections.Generic.HashSet[string]' ([StringComparer]::OrdinalIgnoreCase)
    foreach ($dll in (Get-ChildItem -LiteralPath $refDir -Filter '*.dll' -File | Sort-Object Name)) {
        if ($dll.Name -in @('System.EnterpriseServices.Wrapper.dll', 'System.EnterpriseServices.Thunk.dll')) { continue }
        if ($seenRefs.Add($dll.FullName)) { $refPaths.Add($dll.FullName) }
    }
    if ($info.Kind -eq 'netframework') {
        # Facades that let net48 consume the netstandard2.0 contract.
        foreach ($facadeName in @('netstandard.dll')) {
            $facade = Join-Path (Join-Path $refDir 'Facades') $facadeName
            if ((Test-Path $facade) -and $seenRefs.Add($facade)) { $refPaths.Add($facade) }
        }
    }
    foreach ($reference in $info.References) {
        $name = ($reference -split ',')[0].Trim()
        $explicit = $null
        if ($name -match '\.dll$' -or $name.Contains('\')) {
            $maybe = if ([IO.Path]::IsPathRooted($name)) { $name } else { Join-Path $info.ProjectDir $name }
            if (Test-Path $maybe) { $explicit = $maybe }
        } else {
            foreach ($probeDir in @($refDir, (Join-Path $refDir 'Facades'))) {
                $maybe = Join-Path $probeDir ($name + '.dll')
                if (Test-Path $maybe) { $explicit = $maybe; break }
            }
        }
        if ($explicit) {
            if ($seenRefs.Add($explicit)) { $refPaths.Add($explicit) }
        } else {
            Write-Warning "$($info.AssemblyName): csproj Reference '$name' not found under $refDir; continuing without it."
        }
    }
    foreach ($depPath in $info.ProjectRefs) {
        $depKey = [IO.Path]::GetFullPath($depPath)
        if ($projects.ContainsKey($depKey)) {
            $depOutput = $projects[$depKey].OutputPath
            if (-not (Test-Path -LiteralPath $depOutput -PathType Leaf)) {
                throw "$($info.AssemblyName) requires '$depOutput', but the dependency output does not exist (it may have been skipped)."
            }
            if ($seenRefs.Add($depOutput)) { $refPaths.Add($depOutput) }
        }
    }

    $defines = @((Get-FrameworkDefines $info)) + @('TRACE')
    if ($Configuration -eq 'Debug') { $defines += @('DEBUG') }

    $assemblyInfoPath = Join-Path $ObjDir ($info.AssemblyName + '.AssemblyInfo.g.cs')
    $frameworkAttribute = if ($info.Kind -eq 'netstandard') {
        '.NETStandard,Version=v' + $info.RefVersion
    } else {
        '.NETFramework,Version=v' + $info.RefVersion
    }
    $assemblyInfo = @(
        'using System.Reflection;',
        'using System.Runtime.Versioning;',
        "[assembly: AssemblyVersion(`"$($info.AssemblyVersion)`")]",
        "[assembly: AssemblyFileVersion(`"$($info.FileVersion)`")]",
        "[assembly: AssemblyInformationalVersion(`"$($info.FileVersion)`")]",
        "[assembly: TargetFramework(`"$frameworkAttribute`", FrameworkDisplayName = `"$($info.TargetFramework)`")]"
    )
    [IO.File]::WriteAllLines($assemblyInfoPath, $assemblyInfo, [Text.UTF8Encoding]::new($false))

    $rspLines = New-Object System.Collections.Generic.List[string]
    $rspLines.Add('/nologo')
    $rspLines.Add('/nostdlib')
    $rspLines.Add('/target:library')
    $rspLines.Add("/out:`"$($info.OutputPath)`"")
    $rspLines.Add("/langversion:$langVersion")
    $rspLines.Add("/define:$($defines -join ';')")
    $rspLines.Add('/warn:4')
    if ($Configuration -eq 'Debug') { $rspLines.Add('/debug:full'); $rspLines.Add('/optimize-') }
    else { $rspLines.Add('/debug:pdbonly'); $rspLines.Add('/optimize+') }
    if (-not $isFrameworkCsc) { $rspLines.Add('/deterministic+'); $rspLines.Add('/utf8output') }
    if ($info.Kind -eq 'netframework') { $rspLines.Add('/nowarn:1701,1702') }
    if ($info.PlatformTarget) { $rspLines.Add("/platform:$($info.PlatformTarget)") }
    if (-not $isFrameworkCsc) {
        $rspLines.Add('/pathmap:"' + $ManagedRoot + '=/_/"')
    }
    foreach ($refPath in $refPaths) { $rspLines.Add('/reference:"' + $refPath + '"') }
    foreach ($source in $sources) { $rspLines.Add("`"$source`"") }
    $rspLines.Add("`"$assemblyInfoPath`"")

    $rspPath = Join-Path $ObjDir ($info.AssemblyName + '.rsp')
    Write-RspFile $rspPath $rspLines.ToArray()

    Write-Host "  $($info.AssemblyName)  [$($info.TargetFramework), LangVersion $langVersion, $($sources.Count) source(s), $($refPaths.Count) reference(s)] -> $($info.OutputPath)"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    $rspLeaf = Split-Path -Leaf $rspPath
    Remove-Item -LiteralPath $info.OutputPath -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath ([IO.Path]::ChangeExtension($info.OutputPath, '.pdb')) -Force -ErrorAction SilentlyContinue
    Push-Location $ObjDir
    try {
        & $csc.Path /noconfig "@$rspLeaf"
        $cscExit = $LASTEXITCODE
    } finally {
        Pop-Location
    }
    $timer.Stop()
    if ($cscExit -ne 0) {
        throw "csc.exe failed for $($info.AssemblyName) (exit $cscExit). Response file kept at $rspPath"
    }
    if (-not (Test-Path $info.OutputPath)) { throw "csc.exe reported success but '$($info.OutputPath)' was not produced." }
    Write-Host "    ok ($([Math]::Round($timer.Elapsed.TotalSeconds, 2))s, $((Get-Item $info.OutputPath).Length) bytes)"
    $built.Add($info.OutputPath)
    $entrySource = Join-Path $info.ProjectDir ($info.AssemblyName + '.entry')
    if (Test-Path -LiteralPath $entrySource -PathType Leaf) {
        $entryOutput = [IO.Path]::ChangeExtension($info.OutputPath, '.entry')
        Copy-Item -LiteralPath $entrySource -Destination $entryOutput -Force
        Write-Host "    entry -> $entryOutput"
    }
}

$totalTimer.Stop()
if ($built.Count -eq 0) { throw "Nothing was built (skipped: $($skipped -join ', ')). No assemblies were written to $BinDir." }
Write-Host ""
Write-Host "Built $($built.Count) assembl$(if ($built.Count -eq 1) {'y'} else {'ies'}) in $([Math]::Round($totalTimer.Elapsed.TotalSeconds, 2))s:"
foreach ($path in $built) { Write-Host "  $path" }
if ($skipped.Count -gt 0) { Write-Host "Skipped (no sources yet): $($skipped -join ', ')" }

# The negative fixture deliberately retains a manifest reference that must not
# be merged into the plugin. Keep the dependency assembly under obj so the
# runtime output directory does not satisfy that dependency during rejection.
$undeclaredDir = Join-Path $ManagedRoot 'Sentinel.Managed.Undeclared'
$undeclaredSources = @(
    (Join-Path $undeclaredDir 'UndeclaredDependency.cs'),
    (Join-Path $undeclaredDir 'UndeclaredPlugin.cs')
)
if (@($undeclaredSources | Where-Object { -not (Test-Path -LiteralPath $_ -PathType Leaf) }).Count -eq 0) {
    $frameworkRefs = Find-NetFrameworkRefDir '4.8'
    $dependencyOutput = Join-Path (Join-Path $ObjDir 'undeclared') 'UndeclaredDependency.dll'
    $dependencyInfo = Join-Path (Join-Path $ObjDir 'undeclared') 'UndeclaredDependency.AssemblyInfo.g.cs'
    $pluginOutput = Join-Path $BinDir 'Sentinel.Managed.Undeclared.dll'
    $pluginInfo = Join-Path (Join-Path $ObjDir 'undeclared') 'Sentinel.Managed.Undeclared.AssemblyInfo.g.cs'
    New-Item -ItemType Directory -Path (Split-Path -Parent $dependencyOutput) -Force | Out-Null
    foreach ($pair in @(
        @{ Path = $dependencyInfo; Name = 'UndeclaredDependency' },
        @{ Path = $pluginInfo; Name = 'Sentinel.Managed.Undeclared' }
    )) {
        [IO.File]::WriteAllLines($pair.Path, @(
            'using System.Reflection;',
            'using System.Runtime.Versioning;',
            '[assembly: AssemblyVersion("1.0.0.0")]',
            '[assembly: AssemblyFileVersion("1.0.0.0")]',
            '[assembly: AssemblyInformationalVersion("1.0.0")]',
            '[assembly: TargetFramework(".NETFramework,Version=v4.8", FrameworkDisplayName = "net48")]'
        ), [Text.UTF8Encoding]::new($false))
    }
    $net48References = @(Get-ChildItem -LiteralPath $frameworkRefs -Filter '*.dll' -File | Sort-Object Name |
        Where-Object { $_.Name -notin @('System.EnterpriseServices.Wrapper.dll', 'System.EnterpriseServices.Thunk.dll') } |
        ForEach-Object { $_.FullName })
    $dependencyRsp = New-Object System.Collections.Generic.List[string]
    $dependencyRsp.Add('/nologo'); $dependencyRsp.Add('/nostdlib')
    $dependencyRsp.Add('/target:library'); $dependencyRsp.Add('/langversion:5'); $dependencyRsp.Add('/deterministic+')
    $dependencyRsp.Add('/utf8output'); $dependencyRsp.Add('/optimize+'); $dependencyRsp.Add('/platform:x64')
    $dependencyRsp.Add('/out:"' + $dependencyOutput + '"')
    foreach ($refPath in $net48References) { $dependencyRsp.Add('/reference:"' + $refPath + '"') }
    $dependencyRsp.Add('"' + $undeclaredSources[0] + '"')
    $dependencyRsp.Add('"' + $dependencyInfo + '"')
    $dependencyRspPath = Join-Path $ObjDir 'UndeclaredDependency.rsp'
    Write-RspFile $dependencyRspPath $dependencyRsp.ToArray()
    & $csc.Path /noconfig "@$dependencyRspPath"
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $dependencyOutput)) {
        throw "csc.exe failed to build UndeclaredDependency.dll (exit $LASTEXITCODE). Response file: $dependencyRspPath"
    }

    $netstandardFacade = Join-Path (Join-Path $frameworkRefs 'Facades') 'netstandard.dll'
    if (-not (Test-Path -LiteralPath $netstandardFacade -PathType Leaf)) {
        throw "The net48 targeting pack is missing required facade '$netstandardFacade'."
    }
    $pluginRsp = New-Object System.Collections.Generic.List[string]
    $pluginRsp.Add('/nologo'); $pluginRsp.Add('/nostdlib')
    $pluginRsp.Add('/target:library'); $pluginRsp.Add('/langversion:5'); $pluginRsp.Add('/deterministic+')
    $pluginRsp.Add('/utf8output'); $pluginRsp.Add('/optimize+'); $pluginRsp.Add('/platform:x64')
    $pluginRsp.Add('/out:"' + $pluginOutput + '"')
    foreach ($refPath in $net48References) { $pluginRsp.Add('/reference:"' + $refPath + '"') }
    $pluginRsp.Add('/reference:"' + $netstandardFacade + '"')
    $pluginRsp.Add('/reference:"' + (Join-Path $BinDir 'Sentinel.Managed.Contract.dll') + '"')
    $pluginRsp.Add('/reference:"' + (Join-Path $BinDir 'Sentinel.PluginApi.dll') + '"')
    $pluginRsp.Add('/reference:"' + $dependencyOutput + '"')
    $pluginRsp.Add('"' + $undeclaredSources[1] + '"')
    $pluginRsp.Add('"' + $pluginInfo + '"')
    $pluginRspPath = Join-Path $ObjDir 'Sentinel.Managed.Undeclared.rsp'
    Write-RspFile $pluginRspPath $pluginRsp.ToArray()
    Remove-Item -LiteralPath $pluginOutput -Force -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath ([IO.Path]::ChangeExtension($pluginOutput, '.pdb')) -Force -ErrorAction SilentlyContinue
    & $csc.Path /noconfig "@$pluginRspPath"
    if ($LASTEXITCODE -ne 0 -or -not (Test-Path -LiteralPath $pluginOutput)) {
        throw "csc.exe failed to build Sentinel.Managed.Undeclared.dll (exit $LASTEXITCODE). Response file: $pluginRspPath"
    }
    Write-Host "  Sentinel.Managed.Undeclared  [net48 negative fixture, two separate assemblies] -> $pluginOutput"
    Write-Host "    UndeclaredDependency.dll kept outside runtime output: $dependencyOutput"
}
