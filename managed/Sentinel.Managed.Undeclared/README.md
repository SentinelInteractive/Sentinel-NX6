# Sentinel.Managed.Undeclared — negative fixture

Status: **direct-build negative fixture**. This folder deliberately has no
`.csproj`: `managed\build.ps1` compiles the two files as separate assemblies
after the four project-based bridge assemblies. No build outcome is claimed
until the Phase D verification run records one.

## Purpose

Negative fixture for the synthetic managed bridge (see
[../ABI.md](../ABI.md)): a plugin assembly whose manifest references an
assembly that is **not** declared/allowed, so the host can be tested for
rejecting the load before the entry type is instantiated or ticked.

Entry point: `Sentinel.Managed.Undeclared.UndeclaredPlugin`

## Files

| File | Namespace | Role |
| --- | --- | --- |
| `UndeclaredDependency.cs` | `UndeclaredDependency` | Part 1. Defines `public static class Marker` with a static `Value` string, backed by a non-constant field so referencing assemblies cannot inline it away. Compiled into its own assembly, `UndeclaredDependency.dll`. |
| `UndeclaredPlugin.cs` | `Sentinel.Managed.Undeclared` | Part 2. Declares `[assembly: SentinelPlugin("Sentinel.Managed.Undeclared", Version = "0.1.0")]`; `UndeclaredPlugin : Sentinel.Plugin` reads `Marker.Value` in `OnTick`, which preserves the reference to `UndeclaredDependency` in the plugin assembly's manifest. Compiled into `Sentinel.Managed.Undeclared.dll`. |

The two namespaces are deliberately separate, and the two files are
deliberately compiled as two assemblies (below).

## Intended compilation — separate csc invocations, no project

Do **not** add a `.csproj` for this folder. `../build.ps1` keeps this fixture
outside project discovery and invokes two explicit `csc` compilations, which
prevents the marker from being merged into the plugin assembly and destroying
the undeclared assembly reference this fixture exists to create. The build
uses two explicit `csc` invocations,
C# 5 (`/langversion:5`), targeting `net48` like
`Sentinel.Managed.Fixture`, with the same explicit-reference style as
`../build.ps1` (`/nostdlib`, `/noconfig`, net48 reference folder plus its
`Facades`):

```powershell
# From the repo root (larp-amd/). `managed\build.ps1` supplies the resolved
# .NET Framework 4.8 reference folder and writes both outputs beside the
# bridge assemblies in `managed\bin\`.

# 1. The undeclared dependency, on its own:
csc /nologo /noconfig /nostdlib /target:library /langversion:5 /optimize+ `
    /out:$Bin\UndeclaredDependency.dll `
    /r:$Net48Ref\mscorlib.dll /r:$Net48Ref\System.dll `
    managed\Sentinel.Managed.Undeclared\UndeclaredDependency.cs

# 2. The plugin, referencing the dependency assembly from step 1:
csc /nologo /noconfig /nostdlib /target:library /langversion:5 /optimize+ `
    /out:$Bin\Sentinel.Managed.Undeclared.dll `
    /r:$Net48Ref\mscorlib.dll /r:$Net48Ref\System.dll `
    /r:$Net48Ref\Facades\netstandard.dll /r:$Net48Ref\Facades\System.Runtime.dll `
    /r:$Bin\Sentinel.Managed.Contract.dll /r:$Bin\Sentinel.PluginApi.dll `
    /r:$Bin\UndeclaredDependency.dll `
    managed\Sentinel.Managed.Undeclared\UndeclaredPlugin.cs
```

## Negative-test setup

- Load request: plugin path = `Sentinel.Managed.Undeclared.dll`, exact
  entry type `Sentinel.Managed.Undeclared.UndeclaredPlugin`, with the
  plugin's SHA-256 and the contract SHA-256 as for any fixture load.
- `UndeclaredDependency.dll` is compiled only so the plugin can be built
  against it; it is **not** declared to the host and not supplied
  alongside the plugin for the negative case.
- Expected outcome (to be proven by the harness, not claimed here):
  rejection before entry instantiation/tick, caused by the undeclared
  `UndeclaredDependency` reference in the plugin manifest. `OnTick`
  reading `Marker.Value` is what keeps that reference in the manifest;
  removing the read would make this fixture meaningless.

## Unsupported

- No project/build integration by design (see above).
- No behaviour beyond carrying the offending reference: `OnTick` yields
  while `Marker.Value` is non-empty and faults otherwise, but the
  negative case expects it never to run.
