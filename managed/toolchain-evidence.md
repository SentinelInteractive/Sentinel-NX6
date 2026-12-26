# Managed toolchain evidence

Probed 2026-12-10 (local, `+01:00`) on this machine, read-only: file/PV
versions, assembly identities, registry values and directory listings.
**No compilation was run for this document** — the parent session is the
sole build owner; `build.ps1` was syntax-parse verified only
(`[Parser]::ParseFile`: 0 errors, 2026-12-10 20:15 +01:00). Numbers below
are probe results, not build results.

Host: Windows 11 Home, `10.0.26300`, 64-bit. Shell: PowerShell `7.6.11`
(64-bit). `DOTNET_ROOT` unset. `where.exe`: `dotnet` resolves only to the
x64 install; `msbuild` and `csc` are **not on PATH** — `build.ps1` therefore
discovers tools by absolute path, never via PATH.

## Selection summary

| Need | Selected (installed) | Route |
| --- | --- | --- |
| C# compiler | VS 2026 Roslyn `csc.exe` 5.7.0 (see below) | direct invocation, `@responsefile`, `/nostdlib /noconfig` |
| netstandard2.0 refs | `NETStandard.Library` **2.0.3** NuGet-cache ref folder (113 dlls) | all `*.dll` referenced explicitly |
| net48 refs | `.NET Framework 4.8` targeting pack, `v4.8` root (133 dlls) + 2 facades | all root `*.dll` referenced explicitly |
| MSBuild | probed + logged only (VS 18.7.1) | not invoked: SDK-style restore is the network/cache risk being avoided |
| Runtime host (later) | .NET Framework 4.8 family, in-place (`Release 534296`) | used by the Rust host, not by this build |

## dotnet (probed, not used by build.ps1)

- `C:\Program Files\dotnet\dotnet.exe` — host `10.0.16`
  (commit `70751fcf86`), file version `10,0,1626,57010`.
- SDKs: `8.0.206`, `9.0.321`, `10.0.100-preview.6.25358.103`, **`10.0.301` (default)**.
  Default SDK reports `MSBuild version: 18.6.4+96856fd72`.
- `C:\Program Files (x86)\dotnet\dotnet.exe` — x86 host `10.0.9`, **no SDKs**.
- `dotnet msbuild -version` → `18.6.4+96856fd72 für .NET`, file version `18.6.4.27133`
  (`C:\Program Files\dotnet\sdk\10.0.301\MSBuild.dll`).
- SDK Roslyn csc fallback exists:
  `C:\Program Files\dotnet\sdk\10.0.301\Roslyn\bincore\csc.exe`
  (PE x64, file version `5.600.26.27133`, product `5.6.0-2.26270.133+96856fd7…`).
  Rejected as primary: it needs the .NET 10 runtime host; the VS csc.exe is
  the .NET Framework-hosted one matching the net48 runtime.

## Visual Studio / MSBuild / csc (selected compiler)

- One VS instance (vswhere), `VisualStudio/18.7.0+11903.348`,
  "Visual Studio Community 2026", installed `2025-11-12T18:33:33`,
  at `C:\Program Files\Microsoft Visual Studio\18\Community`.
- `MSBuild\Current\Bin\MSBuild.exe` and `…\Bin\amd64\MSBuild.exe`:
  file/product version `18.7.1.23011` / `18.7.1+024f5b037…`.
  PE machine: `Bin\MSBuild.exe` = I386 launcher, `Bin\amd64\MSBuild.exe` = x64.
- **Selected csc:** `C:\Program Files\Microsoft Visual Studio\18\Community\MSBuild\Current\Bin\Roslyn\csc.exe`
  — banner `Microsoft (R) Visual C# Compiler Version 5.7.0-1.26254.3
  (c86410db39ebb45ae344fb1dec588b1c7802f629)`; file version `5.700.26.25403`;
  PE machine I386 (runs under WoW64; output architecture is governed by
  csc flags/host, not the launcher). `/langversion:?` lists `1 … 14.0`
  with `14.0 (default)` / `latestmajor` / `preview` — modern C# available.
- No `Roslyn\amd64\csc.exe` in this VS install (checked).
- **Trap:** the `csc.rsp` beside this csc.exe auto-adds 35 `/r:` references
  to .NET Framework assemblies (e.g. `System.Web.dll`,
  `Microsoft.CSharp.dll`, `System.Windows.Forms.dll`). Any netstandard
  compile without `/noconfig` would silently reference net48 assemblies.
  `build.ps1` always passes `/noconfig /nostdlib`.

## Framework64 csc / MSBuild (probed, rejected as primary)

- `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\csc.exe` (PE x64):
  version `14.8.10001.0`, **C# 5 maximum** ("only supports language versions
  up to C# 5"). Current csproj files pin `LangVersion 5`, so it would fit
  today, but it caps all future code and uses the legacy task set.
  Kept in `build.ps1` only as last-resort fallback (with a hard check that
  rejects `LangVersion > 5` rather than miscompiling).
- `C:\Windows\Microsoft.NET\Framework64\v4.0.30319\MSBuild.exe`:
  `4.8.10001.0`, `[Microsoft .NET Framework, Version 4.0.30319.42000]`.
  Legacy 4.x MSBuild; its C# tasks bottom out in the csc above.

## .NET Framework 4.8 runtime and targeting pack

- Runtime registry `HKLM\SOFTWARE\Microsoft\NET Framework Setup\NDP\v4\Full`:
  `Release=534296`, `Version=4.8.10008`, `InstallPath=C:\Windows\Microsoft.NET\Framework64\v4.0.30319\`
  (4.8-family in-place install; runtime `mscorlib.dll` there is file version
  `4.8.10008.0`, assembly `4.0.0.0`, 5,495,096 bytes). The runtime folder is
  **not** used as a compile reference source — the targeting pack is.
- Targeting packs present under
  `C:\Program Files (x86)\Reference Assemblies\Microsoft\Framework\.NETFramework\`:
  `v4.0, v4.5, v4.5.1, v4.5.2, v4.6, v4.6.1, v4.6.2, v4.7, v4.7.2, v4.8,
  v4.8.1, v4.X`. (No `C:\Program Files\Reference Assemblies\…` tree.)
- **Selected:** `…\.NETFramework\v4.8\` — 133 root `*.dll`;
  `mscorlib.dll` assembly `4.0.0.0`, public key token `b77a5c561934e089`,
  2,731,056 bytes; `System.dll` 1,477,168 bytes; `System.Core.dll` 256,560 bytes.
  It also has a `Facades\` subfolder (104 dlls) and **no** root
  `netstandard.dll` — the netstandard facade lives in `Facades\netstandard.dll`,
  which `build.ps1` adds (plus `Facades\System.Runtime.dll` when present) so
  net48 assemblies can consume the netstandard2.0 contract cleanly.
  `v4.8.1` (also 133 dlls) exists but `v4.8` is pinned for `net48`;
  `net481`-targeted projects map to `v4.8.1` in the script.
- NuGet cache has **no** `microsoft.netframework.referenceassemblies.net48`
  package (only the `1.0.3` meta package and a `net45` package), so the
  targeting pack above is the only net48 ref source on this machine.

## netstandard references — the 2.0 / 2.1 distinction

- `C:\Program Files\dotnet\packs\NETStandard.Library.Ref\` contains **only
  `2.1.0`** → `ref\netstandard2.1\` (121 dlls; `netstandard.dll` assembly
  `2.1.0.0`, token `cc7b13ffcd2ddd51`, 1,556,344 bytes). Referencing this
  folder produces a **netstandard2.1** assembly. It must not be used for a
  `netstandard2.0` target; `build.ps1` rejects any candidate whose
  `netstandard.dll` assembly version is not exactly `2.0.0.0`.
- **Selected:** `C:\Users\peter\.nuget\packages\netstandard.library\2.0.3\build\netstandard2.0\ref\`
  — 113 dlls; `netstandard.dll` assembly `2.0.0.0`, 1,319,560 bytes;
  `mscorlib.dll` shim `4.0.0.0`, 54,408 bytes; `System.Runtime.dll` `4.1.2.0`,
  29,320 bytes. This is the folder upstream `NETStandard.Library.targets`
  (in the same package) enumerates for `netstandard2.0` projects; `build.ps1`
  references all 113, matching that list by construction.
- Also present but not usable as 2.0 refs: the `netstandard.dll` facades inside
  `Microsoft.NETCore.App.Ref\<8|9|10>\ref\net*` (net8/9/10 surface), and
  `netstandard.library\1.6.1` in the cache (no 2.0 ref folder).
  `netstandard.library.ref` package is absent from the cache.
- `build.ps1` search order for a `netstandard2.0` project (first verified hit wins):
  1. `-NetStandardRefDir` override;
  2. `dotnet\packs\NETStandard.Library.Ref\<ver>\ref\netstandard2.0\` (future pack installs);
  3. `$NUGET_PACKAGES`/`%USERPROFILE%\.nuget\packages\netstandard.library\<ver>\build\netstandard2.0\ref\`;
  4. `…\netstandard.library.ref\<ver>\ref\netstandard2.0\`.
  Every candidate is gated on `netstandard.dll` assembly version `2.0.0.0`.

## How build.ps1 uses this (summary)

- Discovery: every folder directly under `managed\` holding a `.csproj`;
  `TargetFramework`, `AssemblyName`, `LangVersion`, `PlatformTarget`,
  `ProjectReference`, `Reference` are read from the csproj. Supported TFMs:
  `netstandard2.0` → ref set above; `net48`/`net481` → targeting pack above.
  Anything else throws. Projects with no `.cs` yet are warned about and
  skipped; folders with `.cs` but no `.csproj` are warned about and ignored
  (at probe time this applied to `Sentinel.Managed.Bootstrap\` — 7 `.cs`
  files, no `.csproj` yet — and `Sentinel.Managed.Undeclared\`).
- Compile order follows `ProjectReference` edges (cycle = error).
- Per project, a response file `managed\bin\obj\<Assembly>.rsp` is written
  and csc is invoked as `csc @<rsp>` from that folder (avoids native-arg
  quoting issues with the space in `Reverse engieer`). Common flags:
  `/nologo /noconfig /nostdlib /target:library /warn:4`, plus
  `/deterministic+ /utf8output` on Roslyn csc, `/nowarn:1701,1702` for net48,
  `/debug:pdbonly /optimize+` (Release) or `/debug:full /optimize-` (Debug),
  and SDK-style defines (`NETSTANDARD2_0…` / `NETFRAMEWORK48…`, `TRACE`).
- Output: flat `managed\bin\<AssemblyName>.dll` (+ `.pdb`), response files
  under `managed\bin\obj\`. `-Clean` only ever deletes inside `managed\`.
  The script throws on failure and never calls `exit`, so `& managed\build.ps1`
  from the repo root is safe in an interactive shell.

## Limitations

- **Per-user ref cache:** the genuine netstandard2.0 refs live in the current
  user's NuGet cache, not in the repo and not in the targeting pack. A fresh
  profile/machine, or a different user, fails until that cache is populated
  or `-NetStandardRefDir` points at an extracted `NETStandard.Library` 2.0.3
  ref folder. By design the script never downloads anything (offline).
- **VS path is versioned** (`18\Community`); discovery globs `*\*` and picks
  the highest path, logging the chosen csc/MSBuild paths + versions. A later
  VS upgrade changes which csc is picked — visible in the build log.
- **net48 refs are the whole targeting-pack root** (133 dlls). Chosen so the
  not-yet-final Bootstrap sources (observed usings include
  `System.Security.Cryptography`, `System.Threading`, `System.Diagnostics`,
  `System.Globalization`) build without csproj `Reference` edits; trade-off
  is possible duplicate-assembly noise, suppressed with `/nowarn:1701,1702`.
  Trim `Get-…` ref selection in `build.ps1` if the parent prefers a curated set.
- **Unsigned outputs:** no strong-name key is involved; assembly identity is
  by file path + SHA-256 in the host request, matching `ABI.md`.
- **Not yet compile-verified:** per brief, no build was run by this worker.
  The parent's first run is the verification; expected-genuine-netstandard2.0
  check afterwards: the emitted contract/API assemblies must reference
  `netstandard, Version=2.0.0.0` (and no `netstandard 2.1` / net48 `mscorlib`
  reference), which the `/nostdlib` + version-gated ref folder guarantees
  structurally.
