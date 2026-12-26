# Typed world reads and plugin recovery

## Integrated Controls sample

Revision `06fcbd66db996d0169941c41ddc7296d7cdea85e` exercised Controls with ReloadPeer in a disposable offline story session. Run `pwsh -NoProfile -File scripts/verify-alpha-alpha.ps1` to rebuild the Release fixtures and replay the local recording without launching the game. The replay reports incomplete shutdown and display evidence. See [alpha readiness](../docs/pluginhook-alpha-readiness.md) for the capture and ranked blockers.

1. Build with `pwsh -NoProfile -File managed/build.ps1 -Configuration Release`. Stage only the Controls and ReloadPeer DLLs and their matching `.entry` files from `managed/bin` in the isolated plugin directory.
2. In the guarded story harness enable strict loading, `SENTINEL_MANAGED_FRAME_TICKS=1`, `SENTINEL_FACADE_SERVICES=1` and `SENTINEL_CONTROLS_DEMO=1`. This profile exposes the facade alone. The host recorded three player samples independently. Managed player statistics and entity cleanup remain fixture coverage.
3. After focus and story readiness, send F8, F9, F8, F9, F8 and F6 to the isolated host window. Expect one notification per F8, a fresh Controls token per F9 and no overlay after F6. Check the peer tick log across both reloads. Close the window and verify both unload logs separately from process exit.

Run `pwsh -NoProfile -File scripts/verify-sdk.ps1` from the repository root, or pass the absolute script path from another directory. The script builds the .NET Framework 4.8 examples with the existing C# 5 compiler settings, runs the managed fixtures and tests the Rust host offline in Release mode. Logs go to `target/sdk`.

## Read observations inside a callback

```csharp
foreach (Rage.Entity entity in Rage.World.GetAllEntities())
{
    Rage.Ped ped = entity as Rage.Ped;
    Rage.Vehicle car;
    if (ped != null && ped.TryGetCurrentVehicle(out car) && car.HasColorPair(7, 9))
        context.Log.Write("Ped heading in degrees = " + ped.HeadingDegrees);
}
```

Here `context` is the `Sentinel.PluginContext` passed to `OnLoad`. The mixed query wraps validated rows as `Ped`, `Vehicle` or `Rage.Object`. Each heading read fetches a fresh snapshot. `HasColorPair` compares both colors from one state read. The calls across the loop can observe different times. `TryGetCurrentVehicle` returns false for observed absence. Missing fields throw `Rage.Native.NativeCallException` with `Unsupported`. A deleted reference or one used under another world can report `StaleRequest`. Reacquire entities after reload.

`Rage.Player.GetCharacter(Rage.WorldMode.Synthetic)` queries the default world for a player ped. A successful empty result returns null. The separately selected `Live` mode requires a provider. `Rage.Game.Player.TryGetVehicle(out car)` uses the cached player snapshot and requires a player service. The ordinary V4 fixture lacks that service. The resident pending player callback returns `NotReady`. Only managed fixtures supply successful player statistics. The separate Rust version 2 fixture publishes a synthetic player ped to exercise character lookup without a game process.

## Reproduce the lifecycle

`Sentinel.Managed.SdkObserver` checks known snapshot values, including refusal to construct occupants from a count. `Sentinel.Managed.SdkRecovery` deliberately throws on tick 1 and deletes a fixture ped on tick 2. Use these examples only with the offline harness.

The Rust `world_bootstrap_sdk_isolated` test loads both DLLs into the same CLR host. After `Fault`, the driver unloads the affected generation and loads the same DLL under a new token. The observer continues ticking. The driver checks stale tokens, one cleanup per generation, balanced world owners and the complete ordered log of tick and fiber callbacks. The replacement resumes once. This covers explicit hot reload of the same binary. It does not establish automatic restart, file watching, arbitrary plugin event cleanup or live game support.

## Nearby queries and model requests

`Rage.World.GetNearbyNpcs(center, radius)`, `GetNearbyVehicles` and `GetNearbyObjects` filter the current host snapshot in source order. The radius includes the 3D boundary. The NPC query also reads the player relationship and excludes that identity. An unsupported relationship or stale generation raises `NativeCallException`. A provider can return only the rows it observes. The VISE ped sample covers the player alone, so an empty NPC result cannot establish that an area is empty.

`RequestModel(WorldMode.Live, key, timeoutMilliseconds)` and `GetModelReadiness(WorldMode.Live, key)` select the live companion explicitly. The request uses the existing `Poll` and `Cancel` lifecycle. The companion currently returns `Unsupported` for standalone streaming. Its spawn path borrows the script's registration and cannot safely release that hold.

The offline tests exercise routing and filtering. The live verifier needs a guarded run with independent `nearby_query` records linked to `vise_world` pages and `model_stream` receipts linked to `model_native` calls by ticket and model. The current host does not produce those query or streaming records. A spawn receipt alone cannot verify either operation.

## Companion example (offline by default)

From the repository root, build the C# 5 example and exercise it through `IManagedProgramV1` with the fixture world.

```powershell
pwsh -NoProfile -File managed/build.ps1 -Configuration Release -Only Sentinel.Managed.Companion
pwsh -NoProfile -File managed/run-hardening-tests.ps1 -Test RageWorldTests
pwsh -NoProfile -File scripts/test-companion-trace.ps1
```

`Sentinel.Managed.Companion/Demo.cs` draws the current status on each tick when graphics are available. Without a graphics service it logs the limitation once. `Pair.cs` selects `WorldMode.Synthetic` explicitly. Its model keys and positions are fixture values. Keep this example out of live profiles. The build places the DLL and entry file in `managed/bin`.

The first tick submits one ped request. Later ticks poll it and submit a vehicle request only after the ped resolves. A ready pair stays owned until unload. On failure or unload, `Close` cancels pending work and attempts deletion of both resolved entities even if one release throws. A cancelled submission with `MayHaveStarted` and no entity reference leaves ownership uncertain. The sample reports this to the host and avoids a second submission. The offline tests exercise that case during each spawn, repeated close, successful unload and the log fallback.

### Isolated live sample

Build `pwsh -NoProfile -File managed/build.ps1 -Configuration Release -Only Sentinel.Managed.LiveCompanion` and stage only its DLL and entry file in the disposable profile's plugin folder. The separate assembly keeps the offline overlay's `System.Drawing` dependency out of the strict live loader.

Set `SENTINEL_COMPANION_SIGNAL_ID` to a fresh GUID in N format and pre-create two local auto-reset events named `Local\Companion-<id>-spawn` and `Local\Companion-<id>-delete`. Missing or invalid configuration disables the live sample. The original `Sentinel.Managed.Companion` assembly always uses synthetic services.

Signal spawn once after story readiness. The live facade checks the provider and lifecycle service before reading the player. Each request has a 15 second deadline. The vehicle request depends on a successful ped result. The sample issues no driving task. Signal delete to cancel pending work and release the vehicle before the ped. A failed request closes the pair. `unresolved=True` means cleanup could not be confirmed. Even an accepted delete needs independent disappearance evidence. The host's console-only reload fixture cannot reload this world-enabled sample.

Run `pwsh -NoProfile -File scripts/verify-alpha-companion.ps1` to run the offline tests and replay the recorded milestone. The recorded lane retirement and host crash leave the live scenario blocked.

### Live route requirements

The public facade lacks a selected-waypoint read, directed walking, driver entry and exit tasks, autonomous driving, follow and corresponding task status and cancellation. `TaskWander` cannot direct a ped to the player. The example stops at the ready pair. A queued draw alone cannot establish visible pixels on an occluded surface.

`scripts/verify-companion.ps1` expects two distinct guarded capture directories in `target/companion-runs.txt`, one per line, with the mid-route unload first. The verifier checks the revision, staged binaries, disposable offline profile and capture times. The current host has no `companion_observed`, `companion_unload` or `companion_closed` producer. The fixture tests exercise the proposed observation format in memory and never write a capture pointer.

Each route needs increasing frames for spawned, walking, near, entered and driving. The second run continues through arrived, exited and following. The checks require the same selected waypoint, matching driver and ped state, measurable progress, a stop within 5 metres at no more than 0.5 m/s and movement after the player changes position. The plugin status log must match each phase and frame. Both unload paths need confirmed disappearance for the two spawn tickets before closure, zero active tasks, zero remaining owned entities and restored state. See `scripts/test-companion-trace.ps1` for the record fields.
