# Sentinel managed bridge — synthetic v1

The bridge and the `Sentinel.Rage` facade expose synthetic host services.
The facade table below states which operations have a local implementation
and which fail explicitly. Nothing here establishes live title state or
RPH binary compatibility.

Windows x64 synthetic bridge between a standalone Rust runner process and a
C# plugin generation hosted on .NET Framework 4.8. The load request uses the
synthetic title identity `sentinel-synthetic-v1`. This is a test control
surface, not a production title ABI (see [ABI.md](ABI.md)). Implementation
languages: Rust (runner) and C# (managed side). No game process, game assets,
or GPU are involved.

## Components

| Path | Target | Role |
| --- | --- | --- |
| `managed/Sentinel.Managed.Contract/` | C#, `netstandard2.0` | Shared contract: `IManagedProgramV1`, `TickV1`, `StepResultV1`, `ILogSinkV1`, `INativeReadOnlyV1`, optional `IConsoleServiceV1`, optional managed-only `IEntityWorldServiceV1` with `EntityStateV1`/`EntityQueryV1`/`EntityMutationV1` (version 1 records, not wire ABI), `EntityKindV1.Object = 3`, `ManagedStatus`, `ContractInfo.Version = 1` |
| `managed/Sentinel.PluginApi/` | C#, `netstandard2.0` | Plugin-facing API in namespace `Sentinel`: `Plugin`, `Tick`, `StepResult`, `PluginContext` (`Log`, `Game`), opaque `EntityRef`, optional entity-world operations on `World` discovered from the bound world service object |
| `managed/Sentinel.Rage/` | C#, `net48` | `Rage` source facade over synthetic services by default, with explicit live creation through an optional managed provider |
| `managed/Sentinel.Managed.Bootstrap/` | C#, `net48` | Resident bootstrap in the default AppDomain. `Sentinel.Managed.Bootstrap.Entry.Init(string)` takes the hex address of `BridgeV1`. Owns the context provider/proxy, active guard, admission, and collection observation |
| `managed/Sentinel.Managed.Fixture/` | C#, `net48` | Synthetic test plugin, entry `Sentinel.Managed.Fixture.FixturePlugin` |
| `managed/Sentinel.Managed.ReaderFixture/` | C#, `net48` | One-shot instrumented reader fixture (single tagged RVA `0x03E85810` call from first `OnTick`, no retry), entry `Sentinel.Managed.ReaderFixture.ReaderFixturePlugin`; see its README for plugin-folder placement |
| `managed/Sentinel.Managed.TrainerDemo/` | C#, `net48` | F11-triggered spawn, snapshot and deletion demo, entry `Sentinel.Managed.TrainerDemo.TrainerDemoPlugin`. Production spawning requires the native provider described below. |
| `managed/build.ps1` | PowerShell | Managed build entry point |
| `crates/sentinel-plugin-dotnet-host/` | Rust | Standalone runner/host process: hashes assemblies, starts the CLR, owns the `BridgeV1` table, drives load/tick/unload |

## Build

Prerequisites: Windows x64; .NET Framework 4.8 targeting support with
MSBuild/`dotnet` able to build `netstandard2.0` and `net48` projects; the
repo Rust toolchain.

From the repo root (`larp-amd/`):

```powershell
powershell -ExecutionPolicy Bypass -File .\managed\build.ps1
cargo build --release --offline -p sentinel-plugin-dotnet-host
```

`build.ps1` builds the managed projects. The runner must be started with the
managed output directory as its **base directory**, not just as an argument.
On .NET Framework the child-domain proxy type is resolved from the caller's
base directory; if the managed assemblies are elsewhere, the `ChildLoader`
proxy comes back as `MarshalByRefObject` and the load fails. For the synthetic
runner, copy the executable beside the assemblies and run it there:

```powershell
Copy-Item .\target\release\sentinel-plugin-dotnet-host.exe .\managed\bin\ -Force
Push-Location .\managed\bin
.\sentinel-plugin-dotnet-host.exe . happy
Pop-Location
```

`managed\run-d1.ps1` performs this staging and runs the full case list.

The load request needs the SHA-256 hex of the plugin and contract assemblies
(see [ABI.md](ABI.md)). The runner executable name is defined by
`crates/sentinel-plugin-dotnet-host/Cargo.toml`; build output lands under
`target/release/`.

A production host must instead create a host AppDomain whose `ApplicationBase`
is the managed package directory and run the bootstrap there; it must not
depend on the process executable's directory. That change belongs with the
resident-module integration, not this standalone runner.

## Standalone runner

The runner is a separate Rust process, not loaded into any title process. It
owns a normal OS thread that starts the CLR — never under the loader lock
(`DllMain`, TLS callbacks, VEH handlers) and never on a managed/fiber thread.
Sequence: start CLR → `Entry.Init` with the `BridgeV1` address → `Load` →
`Advance` per tick → `Unload` → `Inspect` for active-count / weak-reference
observation.

## Resident CLR vs. generation unload

```text
process (resident for process lifetime)
  Rust runner/host + CLR + bootstrap in default AppDomain   <- never freed per plugin
  generation N: child AppDomain (net48) holding plugin N    <- unloaded per plugin
```

- The CLR and the native host stay process-resident once started. The native
  host must not go through the ordinary per-plugin `FreeLibrary` path while
  the CLR is loaded; CoreCLR is not unloadable from a process, and the same
  resident rule applies here by design.
- Each load creates one plugin generation (child AppDomain on `net48`).
  Unload closes admission atomically, drains active ticks, calls `OnUnload`
  exactly once, releases delegates/GCHandles/event roots, unloads the
  AppDomain, then observes a weak reference for a bounded window.
- `Unloaded` (5) is reported only when the weak reference is dead and
  inventories are empty. A generation kept alive by an active tick or a
  strong root reports `RetainedClosed` (4); a throwing cleanup reports
  `CleanupFault` (6); reusing a finished token reports `StaleToken` (3).
  Never report `Unloaded` while the generation is still reachable.

## Sentinel host plugin folder

The host scans `plugins\` beside `sentinel.exe` by default. A non-empty
`SENTINEL_PLUGIN_DIR` overrides it; a relative override is resolved beside the
executable. Discovery is one level deep and only loads `<name>.dll` files
with a sibling `<name>.entry` sidecar containing one exact entry type name.
Unmarked DLLs are ignored. The bootstrap, contract, and PluginApi assemblies
must be beside `sentinel.exe`; do not copy those shared assemblies into the
plugin folder. The current child loader does not support arbitrary helper or
third-party assembly dependencies.

The existing NetFxBackend creates one child AppDomain per plugin. Constructors
and `OnLoad` run synchronously during startup and have no timeout. `OnTick`
runs once for each distinct production frame on the presenting thread after
the host Present returns; `OnUnload` runs during host shutdown after the
dispatcher callback has drained. A returned
`Completed` step stops further ticks for that generation. Cleanup-only tokens
from failed loads remain owned and are never ticked.

The host binds each load to the running executable's original hash and gives
the plugin a log sink. Read-only time/frame values remain synthetic counters.
Native calls, world mutation, command registration, and game-fiber affinity
are not provided. Managed plugins execute with the host process's permissions;
the child AppDomain is a lifecycle boundary, not a security sandbox.

## Rage facade support

`Rage.LocalCompatibility.Enter(context)` binds static calls to a local
`Sentinel.PluginContext` for the scope. Plugin lifecycle callbacks and owned
synthetic fibers also bind their context. A supplied world or native service
is an explicit synthetic service; its presence does not grant access to a
running title. The resident host described above supplies a smaller subset.

`LocalCompatibility.Enter(context, provider)` additionally binds an optional
host-owned `IFacadeServiceProviderV1`. A host can also expose that interface
on the context's read-only frame source using `FacadeServiceProviderProxy`.
The provider is not installed by default. It is installed only under the
exact opt-in `SENTINEL_FACADE_SERVICES=1` (unset, `0`, `true`, padded or any
other value enables nothing; the Sentinel app treats any other set value as
a configuration error) and only binds the resident services below when a
validated `HostApiV5` tail was captured; with `=1` but no validated tail the
bootstrap binds a null transport — input/graphics stay absent, checkpoints
are a local desired-state registry, and player/frame are `pending_host`.
With the flag off, publication is the pre-facade table (V3 prefix, or V4
when a world service is configured). Full behaviour is recorded in
[the resident-services report](../rph-integration/resident-services-2026-12-13.md).
These optional facade service refusal reasons are carried in
`NativeCallException.Data["Reason"]`; older world, console and native
transport failures may carry only their status and operation.
Known `NativeCallStatus` values propagate unchanged and unknown values become
`BadState`.

Unsupported scalar, object, input and drawing members throw
`Rage.Native.NativeCallException` with `Status = NativeCallStatus.Unsupported`
and `MayHaveStarted = false`. Status-bearing world APIs instead return an
Unsupported result when the service is absent. They never return a dummy
entity, empty enumeration, input state or successful drawing result.

The entity-world members below use three support labels. **Supported
offline** means an injected synthetic companion implementing the optional
managed-only `IEntityWorldServiceV1` on the same bound `IWorldServiceV1`
object returns copied records/statuses that pass `Sentinel.World`
validation; this is not live title proof and a synthetic `Ok` proves only
that the synthetic service reported the observation/mutation. **PendingHost**
means the resident bootstrap `WorldServiceProxy` advertises the companion
shape but its backend has no entity observation or mutation surface. Its
stubs still apply owner admission first (invalid arguments:
`InvalidArgument`; wrong owner generation: `StaleRequest`; closed:
`BadState`; active: `NotReady`; faulted: `Fault`), and only a valid
admitted operation returns `Unsupported`. The resident path is not live.
**Unsupported** means the companion is absent, or (for a state read) the
specific `EntityFieldsV1` flag is not advertised, even when the managed
field holds a zero or default value. A `PendingHost` member therefore
surfaces with the admission status above (`Unsupported` only for a valid
admitted operation), never as a dummy entity or a fabricated success.

State-backed reads and query-backed `World` lookups throw
`NativeCallException` carrying the precise status (`InvalidArgument`,
`BadState`, `StaleRequest`, `Fault`, or a service failure status) after the
`Sentinel.World` layer returns its typed failure record. For state reads
and mutations, a locally deleted (tombstoned) entity, a stale generation,
or an entity from a different originating `World` is `StaleRequest`; a
tombstoned query or relation row is instead malformed (`BadState`), as are
malformed states, queries and responses generally. Array caps are enforced
on locally captured arrays before any clone allocation. A payload-bearing
error state is `BadState` (a clean empty error requires all-default fields,
`Fields` = `None`, and empty non-null relation arrays). After validation,
unadvertised successful scalar and relation fields are scrubbed to defaults
or empty arrays, while relations are still validated before scrubbing.
State reads and mutations never fall back to
`SpawnSnapshot`, cached state or cached pointers. Entities wrapped from
query or relation snapshots have `SpawnSnapshot = null`, because no spawn
was submitted through this facade for them. Mutation members are
synchronous and return a final synthetic status with no retry: `Fault` and
`TimedOut` are uncertain (the mutation may have started), and because these
status-returning APIs expose no `MayHaveStarted` output, non-execution must
not be inferred from a failure status.

**Current resident-adapter status.** A HostApiV4 world adapter now exists in
the resident bootstrap (`HostWorldCallbacks` / `HostWorldServiceAdapter`,
reached through `WorldServiceProxy`). The table's blanket resident
`Unsupported` / `PendingHost` wording applies only when that V4 tail is
absent: with no tail, admitted resident stubs return `Unsupported`. The exact
opt-in `SENTINEL_WORLD_SERVICE=1` enables transport with the `pending_host`
source, whose data operations return `NotReady` (no live source is claimed);
unset or `0` publishes no world tail, so resident operations remain
`Unsupported`. Writable synthetic snapshots remain an offline fixture source
only.

Even through the V4 adapter, these remain `Unsupported`: player identity
queries (the wire carries no player identity); `Entity.Handle` (never
advertised); `Vehicle.Occupants` (the wire carries a count, with no identity
to map); `Ped.TaskWander`, `Ped.TaskStandStill` and `Ped.Kill` (no wire
operations); and the legacy async spawn/model path, which is disabled when
V4 is present so it cannot mint a second, colliding issuance namespace. The
input, graphics and checkpoint services are now available in the resident
path itself under the exact `SENTINEL_FACADE_SERVICES=1` opt-in over the
`HostApiV5` tail (input observations and the 4096-entry graphics queue from
the shared Rust runtime; checkpoints synchronized to the bounded runtime
registry); without the opt-in, or without a validated tail, they remain
absent/`Unsupported` as described above. Player and frame are installed in
the resident path only as `pending_host`: snapshot reads return `NotReady`
with the exact `PendingHost` reasons and the title setters return
`Unsupported` — no proven title mutation is available, and no pause/loading/clock,
tick or player state is fabricated.

### Managed spawn demo

`build.ps1` emits `Sentinel.Managed.TrainerDemo.dll` and its `.entry` sidecar
under `managed\bin`. Stage the pair in the managed plugin folder and keep
`Sentinel.Rage.dll` with the shared assemblies beside the bootstrap. F11 uses
the focus-gated `Rage.Input` service, which the resident host exposes with
`SENTINEL_FACADE_SERVICES=1` and a validated facade tail. An open text console
inhibits the trigger when its state is available. Without an input service,
the demo logs `trigger_unavailable` and leaves the world untouched.

The first fresh press requests a ped 2.0 m to the player's left, then a vehicle
2.0 m to the player's right using the player pose observed before each
submission. The trainer logs that position and heading before handing each
request to the service. The second fresh press requests deletion of the demo's
issued entities once their spawn requests settle. While an entity's delete
returns `NotReady`, later ticks use the same reference to poll its outcome.
Only `Ok` confirms deletion. The demo logs each terminal result and leaves
outstanding cleanup to the host. The default model keys are `0x903978ED51A7B94A` (EMT)
and `0xF061C09618DF81F2` (Pfister Comet S2). Set `SENTINEL_TRAINER_PED_MODEL`
or `SENTINEL_TRAINER_VEHICLE_MODEL` to override either key with a nonzero
hexadecimal value, optionally prefixed by `0x`.

When a launcher clears inherited settings, call the environment helper with
its `ProcessStartInfo` after that step. Pass `-PedModel` or `-VehicleModel`
to forward explicit overrides to the child process. [Trainer environment helper](Sentinel.Managed.TrainerDemo/Set-TrainerDemoEnvironment.ps1)

The demo selects `WorldMode.Live`. This requires an `ILiveWorldProviderV1`
implementation on the host world service. The current production world
adapter exposes VISE observations and has no live spawn provider. The
managed dispatch, copied readback and deletion are verified with an offline
service fixture. [Native handoff and offline evidence](../rph-integration/spawn-managed-child-report.md)

### Facade members

| Member | Local support and result | Missing or unproven capability |
| --- | --- | --- |
| `Game.LogTrivial(string)` | Writes once to the bound `ILogSinkV1` log sink. | Unsupported without the binding or log sink. |
| `Game.FrameCount : uint`, `Game.FrameTime : float` | Read the bound `INativeReadOnlyV1` values. These may be synthetic host counters. Count overflow and non-finite, negative or oversized frame times fail with `BadState`. | Unsupported without the binding or read-only service. |
| `Game.Player : Player`, `Game.PlayerPedId : int` | Reads an explicit complete host player snapshot through optional `IPlayerServiceV1`. `Player` has no public constructor. Resident mode remains `pending_host` by default. | Unsupported without a complete player service; opaque entity identities are never converted into ped identifiers. |
| `Game.GetPlayerObservation()` | Exact `SENTINEL_PLAYER_OBSERVATIONS=1` plus resident facade services reads one partial copied observation with pose, model, health, supported mask, generation, source sequence, export frame and monotonic sample age, at most 1000 ms including transport delay. | Statistics, vehicle membership, integer ped id and mutations stay unsupported. Export frame is a presentation frame at host publication, not a sampler frame or game clock. Missing provider, no player, NotReady and retired generation are distinct statuses. The existing Controls sample logs up to twelve observations at 120 host-frame intervals. |
| `Player.PlayerPed`, `Vehicle`, `Money`, `WantedLevel`, `MaxWantedLevel`, `TimeScale`, `IsInvincible`, `SetWantedLevel`, `SetTimeScale` | Observed values and explicit mutation requests through the bound player service. Resident `pending_host` setters return `Unsupported` (no proven title mutation is available). | No local player state is invented; missing observation or effect hooks refuse with their precise status and reason. |
| `Game.GameTime : uint`, `Game.TickCount : ulong` | Reads only the optional frame service's explicitly defined clock fields. Resident frame reads are `pending_host` (`NotReady`, exact `PendingHost` reason). | `INativeReadOnlyV1.Time` remains unqualified and is never reinterpreted as milliseconds or a tick sequence. No fake pause/loading/clock/tick state is fabricated. |
| `Game.IsPaused : bool`, `Game.IsLoading : bool` | Reads an explicit frame-service observation. | Unsupported without a frame service; false is not used as an absent-service fallback. |
| `World.RequestModel`, `World.GetModelReadiness` | Existing validated synthetic request/readiness operations over `IWorldServiceV1`. | Unsupported results without a world service. |
| `World.SpawnPed`, `World.SpawnVehicle`, `World.CreatePed`, `World.CreateVehicle` | Typed asynchronous requests. Existing overloads select the default world. The `Create*` overloads taking `WorldMode.Live` select the separate managed live provider. Both paths preserve the full model key, placement, heading and timeout. A validated Ready result yields a typed wrapper. | A missing selected service returns a failed `Unsupported` request. The production live provider is pending. |
| `World.DeleteEntity`, `World.Delete` | Deletion through the originating world's `IEntityLifecycleServiceV1`. A live service's `NotReady` permits a later call with the same reference and timeout to observe the original delete. `Ok` confirms deletion and creates a local tombstone. | Unsupported without the binding or lifecycle service. A terminal failure or exception leaves cleanup with the host. |
| `World.GetEntity(Entity)`, `World.TryGetEntitySnapshot` | **Supported offline**: return a validated copied `EntitySnapshotV1` from the optional `IEntitySnapshotServiceV1` when present. When that legacy snapshot service is absent but `IEntityWorldServiceV1` is present, `Sentinel.World.GetEntity` falls back to the validated cloned `Snapshot` from `GetEntityState` (which does not recurse into `GetEntity`). Successful snapshots must also match the typed Ped/Vehicle/Object wrapper kind. No raw-handle lookup or public wrapper factory is provided. | Unsupported without a binding or both the snapshot and entity-world services; invalid, foreign, deleted and malformed observations remain failures. |
| `World.GetEntityState(Entity)` | Returns one validated copy with the base position and model plus the fields advertised by the entity's originating world. | Missing fields have no observation. Failed calls return a snapshot with a failure status and an empty payload. |
| `World.GetAllPeds() : Ped[]` | **Supported offline**: validated synthetic `GetEntities(Ped)` rows (at most 4096, exact kind, unique nonzero refs, owned copies) wrap to a typed `Ped[]`; an Ok empty result is an empty array. Wrappers have `SpawnSnapshot = null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported (admission statuses are defined above). **Unsupported** without the companion; a query failure throws `NativeCallException` with the precise status. |
| `World.GetAllVehicles() : Vehicle[]` | **Supported offline**: validated synthetic `GetEntities(Vehicle)` rows (at most 4096, exact kind, unique nonzero refs, owned copies) wrap to a typed `Vehicle[]`; an Ok empty result is an empty array. Wrappers have `SpawnSnapshot = null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported (admission statuses are defined above). **Unsupported** without the companion; a query failure throws `NativeCallException` with the precise status. |
| `World.GetAllObjects() : Object[]` | **Supported offline**: validated synthetic `GetEntities(Object)` rows (at most 4096, exact kind, unique nonzero refs, owned copies) wrap to a typed `Object[]`; an Ok empty result is an empty array. Wrappers have `SpawnSnapshot = null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported (admission statuses are defined above). **Unsupported** without the companion; a query failure throws `NativeCallException` with the precise status. |
| `World.GetPedNear(Sentinel.WorldPosition, float radius) : Ped` | **Supported offline**: closest exact-Ped validated row within the inclusive radius, computed from copied snapshot positions; ties keep the earlier service-order row; no match is a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A non-finite position or NaN, negative or infinite radius throws `InvalidArgument` before the query. |
| `World.GetVehicleNear(Sentinel.WorldPosition, float radius) : Vehicle` | **Supported offline**: closest exact-Vehicle validated row within the inclusive radius, computed from copied snapshot positions; ties keep the earlier service-order row; no match is a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A non-finite position or NaN, negative or infinite radius throws `InvalidArgument` before the query. |
| `World.GetEntityNear(Sentinel.WorldPosition, float radius) : Entity` | **Supported offline**: closest validated row of any kind within the inclusive radius, computed from copied snapshot positions; ties keep the earlier service-order row; no match is a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A non-finite position or NaN, negative or infinite radius throws `InvalidArgument` before the query. |
| `World.GetClosestPed(Sentinel.WorldPosition) : Ped` | **Supported offline**: closest exact-Ped validated row over all finite snapshot positions, with no public radius limit; ties keep the earlier service-order row; no rows is a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A non-finite position throws `InvalidArgument` before the query. |
| `World.GetClosestVehicle(Sentinel.WorldPosition) : Vehicle` | **Supported offline**: closest exact-Vehicle validated row over all finite snapshot positions, with no public radius limit; ties keep the earlier service-order row; no rows is a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A non-finite position throws `InvalidArgument` before the query. |
| `World.GetPlayerPed() : Ped` | **Supported offline**: the Ped row of a validated synthetic `GetPlayerEntities()` Ok result, or a successful `null` on an Ok empty result. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A vehicle-only Ok result is rejected as `BadState` (the player query must contain a ped); other query failures throw their precise status. |
| `World.GetPlayerPed(WorldMode.Live) : Ped` | Returns the player Ped row of a validated query from the live provider. An Ok empty result yields `null`. | Missing providers throw `Unsupported`. Malformed and failed observations retain their failure statuses. |
| `World.GetPlayerVehicle() : Vehicle` | **Supported offline**: the Vehicle row of a validated synthetic `GetPlayerEntities()` Ok result, or a successful `null` on an Ok empty result. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A vehicle-only Ok result is rejected as `BadState` (the player query must contain a ped); other query failures throw their precise status. |
| `World.Player : Ped` | **Supported offline**: alias of the `World.GetPlayerPed()` player-ped lookup above, including its successful `null` on an Ok empty result. This is distinct from `Game.Player` above, a different `Player` class supplied through the optional player service. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A vehicle-only Ok result is rejected as `BadState` (the player query must contain a ped); other query failures throw their precise status. |
| `Entity.Position : Sentinel.WorldPosition`, `Entity.Model : Sentinel.ModelKey` | **Supported offline**: read-only conveniences over a fresh validated copied snapshot from the entity's originating synthetic world, including the `GetEntityState` snapshot fallback described for `World.GetEntity` when the legacy snapshot service is absent but the entity-world companion is present. Model keys retain all 64 bits. Spawn submission metadata is never a fallback. | Missing both services throws Unsupported. Backend errors, malformed data, foreign worlds and deletion tombstones throw the corresponding status (`BadState`, `StaleRequest`, etc.). |
| `Entity.Rotation : EntityRotation` | **Supported offline**: copied XYZ rotation in degrees when the service state advertises `Rotation`; the base snapshot heading is not substituted. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Rotation` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.Health : int` | **Supported offline**: copied nonnegative health when the service state advertises `Health`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Health` flag, even when the stored field is zero. Malformed values throw `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.MaxHealth : int` | **Supported offline**: copied nonnegative maximum health when the service state advertises `MaxHealth`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `MaxHealth` flag, even when the stored field is zero. Malformed values throw `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.Handle : int` | **Supported offline**: the independently supplied positive host-issued handle copy when the service state advertises `Handle`. It is never a pointer and never cast from the generation/issuance pair. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Handle` flag. A non-positive advertised handle is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.Exists()` | **Supported offline**: copied existence flag when the service state advertises `Exists`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Exists` flag, even when the stored field is false. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.IsDead : bool` | **Supported offline**: copied flag when the service state advertises `IsDead`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsDead` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.IsInVehicle : bool` | **Supported offline**: copied ped flag when a Ped service state advertises `IsInVehicle`. When `CurrentVehicle` is also advertised, the two observations must agree. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsInVehicle` flag. Advertising it on a non-Ped state is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.CurrentVehicle : Vehicle` | **Supported offline**: when a Ped service state advertises `CurrentVehicle`, its at most one validated Vehicle relation snapshot wraps as a `Vehicle` with `SpawnSnapshot = null`; zero relation snapshots return a successful `null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `CurrentVehicle` flag. More than one relation, a wrong-kind relation or disagreement with an advertised `IsInVehicle` is malformed (`BadState`). |
| `Entity.IsPositionFrozen : bool` | **Supported offline**: copied flag when the service state advertises `IsPositionFrozen`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsPositionFrozen` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Entity.SetPosition(Sentinel.WorldPosition) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetPosition` mutation returning its final status; no automatic retry. A non-finite position returns `InvalidArgument` before service contact. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Entity.SetRotation(EntityRotation) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetRotation` mutation (finite XYZ degrees) returning its final status; no automatic retry. Non-finite components return `InvalidArgument` before service contact. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Entity.SetHealth(int) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetHealth` mutation returning its final status; no automatic retry. A negative value returns `InvalidArgument` before service contact. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Entity.SetModel(Sentinel.ModelKey) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetModel` mutation carrying the full 64-bit model key and returning its final status; no automatic retry. An invalid zero key returns `InvalidArgument` before service contact. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Ped.Gender : PedGenderV1` | **Supported offline**: copied `Unknown`, `Male` or `Female` value when a Ped service state advertises `Gender`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Gender` flag. Any other advertised value is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Ped.IsHuman : bool` | **Supported offline**: copied flag when a Ped service state advertises `IsHuman`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsHuman` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Ped.WeaponHash : ulong` | **Supported offline**: copied 64-bit weapon hash when a Ped service state advertises `WeaponHash`; no hash algorithm is computed or implied by the facade. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `WeaponHash` flag, even when the stored field is zero. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Ped.Armor : int` | **Supported offline**: copied nonnegative armor when a Ped service state advertises `Armor`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Armor` flag. A negative advertised value is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Ped.TaskWander() : NativeCallStatus` | **Supported offline**: synchronous synthetic `TaskWander` mutation with no payload and no duration, returning its final status; no automatic retry. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Ped.TaskStandStill(int milliseconds) : NativeCallStatus` | **Supported offline**: synchronous synthetic `TaskStandStill` mutation carrying the nonnegative millisecond duration and returning its final status; the service owns expiry and there is no managed timer. No automatic retry. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. A negative duration returns `InvalidArgument` before service contact; wrong-World or deleted entities return `StaleRequest`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Ped.Kill() : NativeCallStatus` | **Supported offline**: synchronous synthetic `Kill` mutation with no payload, returning its final status; no automatic retry. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Vehicle.IsEngineRunning : bool` | **Supported offline**: copied flag when a Vehicle service state advertises `IsEngineRunning`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsEngineRunning` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.SetEngineRunning(bool) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetEngineRunning` mutation returning its final status; no automatic retry. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Vehicle.IsPlane : bool` | **Supported offline**: copied class flag when a Vehicle service state advertises `VehicleClass`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `VehicleClass` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.IsHelicopter : bool` | **Supported offline**: copied class flag when a Vehicle service state advertises `VehicleClass`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `VehicleClass` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.IsBike : bool` | **Supported offline**: copied class flag when a Vehicle service state advertises `VehicleClass`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `VehicleClass` flag. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.Occupants : Ped[]` | **Supported offline**: when a Vehicle service state advertises `Occupants`, its validated Ped relation snapshots wrap to a typed `Ped[]` (empty when none are supplied); wrappers have `SpawnSnapshot = null`. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Occupants` flag. A wrong-kind, duplicate, self or tombstoned relation is malformed (`BadState`). |
| `Vehicle.PrimaryColor : uint` | **Supported offline**: copied service-defined color ID when a Vehicle service state advertises `Colors`. The ID is not interpreted as RGB. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Colors` flag, even when the stored field is zero. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.SecondaryColor : uint` | **Supported offline**: copied service-defined color ID when a Vehicle service state advertises `Colors`. The ID is not interpreted as RGB. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Colors` flag, even when the stored field is zero. Malformed state throws `BadState`; stale, foreign or deleted entities throw `StaleRequest`. |
| `Vehicle.Speed : float` | **Supported offline**: copied finite nonnegative speed when a Vehicle service state advertises `Speed`; the unit is defined by the service. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `Speed` flag. A negative or non-finite advertised value is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Object.IsFragment : bool` | **Supported offline**: copied flag when an Object service state advertises `IsFragment`. `Object` is a sealed `Entity` subclass; wrappers come from validated Object snapshots. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion or the `IsFragment` flag. Advertising it on a non-Object state is malformed (`BadState`); stale, foreign or deleted entities throw `StaleRequest`. |
| `Object.SetPhysicsActive(bool) : NativeCallStatus` | **Supported offline**: synchronous synthetic `SetPhysicsActive` mutation returning its final status; no automatic retry. | **PendingHost**: only a valid admitted resident operation returns Unsupported. **Unsupported** without the companion. Wrong-World or deleted entities return `StaleRequest`; unknown service statuses return `BadState`; `Fault`/`TimedOut` leave the effect uncertain. |
| `Entity.Reference`, `Entity.SpawnSnapshot` | Expose the opaque host-issued `EntityRef` and immutable spawn submission metadata only. Query- and relation-created entities have `SpawnSnapshot = null`; state reads and mutations never fall back to spawn metadata. | Neither property proves a live title handle, transform or continued existence. |
| `EntitySpawnRequest<TEntity>` (`Model`, `State`, `Status`, `IsTerminal`, `MayHaveStarted`, `SpawnSnapshot`, `Poll()`, `Cancel()`, `TryGetEntity(out TEntity)`) | Preserve the existing validated asynchronous synthetic request lifecycle and only expose a typed wrapper after a valid Ready response. | These values and requests are host-service records, not synchronous RPH operations or live-title proof. |
| `Native.NativeFunction.Call`, `CallHash`, `CallByHash` (object, `Type` and generic forms) | Three exact-build RVAs (`0x03E85810`, `0x03E857D0`, `0x03E85700`) route through the existing native-call service with zero arguments and a raw `long`, `ulong` or boxed `long` result. | Other known offsets are metadata-only (`Unsupported`); unknown offsets/hashes return `NotFound`. There is no proven hash route. Missing services remain `Unsupported`; invalid return shapes fail before the service. |
| `Native.NativeFunction.CallByName` (object, `Type` and generic forms) | Six exact `SentinelFixture*` names are callable only inside `LocalCompatibility.EnterFixture(context, stringTable)`, with the existing validated argument/return schema. | Unknown names return `NotFound`, null returns `InvalidArgument`, known metadata-only title names return `Unsupported`; fixture names require a fixture binding and native service. Fixture results are explicitly synthetic. |
| `Native.NativeFunction.GetHashKey(string)`, `Game.GetHashKey(string)` | Unsupported for every input in every context. | Local docs establish a signature but lack exact JOAAT algorithm, encoding and case-folding proof. No guessed hash implementation is supplied. |
| `Input.IsKeyDown(System.Windows.Forms.Keys)` | Optional focus-gated keyboard service. In the resident path (exact `SENTINEL_FACADE_SERVICES=1`), the HLE window procedure feeds key down/up and focus into the shared runtime before console/menu consumption; only relative raw mouse motion is fed. | Unsupported without an input service or when host focus cannot be observed. An unfocused host yields no pressed keys. |
| `Input.IsControlPressed`, `GetControlValue`, `IsControlJustPressed`, `IsControlJustReleased`, `IsDisabledControlPressed` | Host control-map observations and stable edges published once per host tick; the resident runtime freezes one snapshot per present, so adjacent-tick edges are stable. `Control.*` names are uint identifiers explicitly mapped to HLE GameInput pad bits — not title control numbers — and physical aliases (e.g. 24/71) share one pad element. Per-owner disabled state lives in the owner token (`words[15]`) and never persists across owners; title-copy suppression is separate from the raw sample plugins observe. | Unsupported without the service or a mapped control; raw keyboard reads never bypass missing focus observation. Disabling either alias suppresses the same physical element for the title in every context. |
| `Graphics` and `Drawing`: `DrawText` (with optional clip), `DrawRectangle`, `DrawLine`, `DrawMarker` | Shared host queue, bounded to 4,096 items per frame; coordinates use virtual 1920×1080 space. In the resident path the queue is consumed by `overlay::prepare`/`record` after the title copy and before host Present, rasterised to at most 16,384 covered runs in a 32 MiB upload. Resident enqueue rejects non-opaque alpha (`Unsupported`, exact reason `GraphicsServiceProxy.ResidentAlphaUnsupportedReason`); raster pixels are opaque binary coverage ≥ 1/2 at exact RGB — there is no alpha-blend pipeline at this seam. Named faces use whole-line GDI `TextOutW` (face substitution draws nothing; metrics approximate `TextRenderer` at 96 DPI). All resident text requires a nonempty requested font name: null/empty font names are rejected `InvalidArgument` at Rage, proxy and native transport, and font names containing LF, CR or NUL are rejected resident `InvalidArgument` before any payload/op 10 traffic. The overlay built-in glyph branch is only a direct-Rust `DrawCommand` CPU-test fallback, not an advertised plugin feature. | Unsupported without a draw service. Queue saturation refuses with `LimitExceeded`; enqueue success means accepted work, not a displayed pixel. |
| `Graphics.MeasureText`, `Graphics.Resolution` | Host text measurement and observed display size through the optional drawing service. | Unsupported without the service; resolution is `NotReady` before the first host flush observes a size. The virtual size is never reported as the observed host size. |
| `Graphics.ScreenToWorld`, `Graphics.WorldToScreen` | Delegate to the optional graphics service. Resident `WorldToScreen` projects from the just-presented frozen camera snapshot (stable through one host tick; a `None`/invalid later observation does not erase a valid same-tick camera) captured on the upscaler dispatch/submitted path; without a frozen proven camera it returns `Unsupported` with the exact reason `"camera source is not proven; no world projection is available"` — no fake projection. | `ScreenToWorld` remains `Unsupported` (no resident operation). A custom service must provide its own qualified projection observations. |
| `Checkpoint` creation, `Position`, `Radius`, `Color`, `Direction`, `Name`, `Delete`, `Exists`, `IsInDirection`, `IsInRange` | Host checkpoint registration store, capped at 128 entries. Resident desired-state mode accepts registrations without a projector and synchronizes them to the bounded runtime registry (owner token in `words[15]`, ops 20/21); the host world producer renders projected markers only from the same-present live submitted camera snapshot consumed by the UI flush (the frozen query copy for `WorldToScreen` survives UI consumption for one tick). `Exists()` observes host registration, and range/direction queries use the accepted local snapshot. | Unsupported without the checkpoint service; resident Create/Update with non-opaque alpha (≠ 255) returns `Unsupported` (`ResidentAlphaUnsupportedReason`, including null-transport mode), rolls back the local registry and sends zero op 20 traffic; cap saturation refuses with `LimitExceeded`. No camera → no marker and no fake projection. No title-engine checkpoint is claimed. |
| `Extensions.FirstOrDefault`, `Entities.GetClosestPed`, `GetClosestVehicle`, `GetClosestObject` | Local array helpers. Closest queries use fresh entity-position observations and preserve the first candidate on a distance tie. | Candidate enumeration and position observations retain their service failures. Spawn metadata is never a position fallback. |
| `GameFiber.StartNew(ThreadStart[, string])`, `Start()` | Starts an owned managed-thread synthetic fiber in an active plugin scheduler. The body starts on a later host tick. | Unsupported without an active scheduler or after admission closes; no title-thread or native-call authority is granted. |
| `GameFiber.Yield()`, `Wait(int)`, `Sleep(int)` | Suspend the running synthetic fiber and preserve its managed stack. Wait/Sleep use cumulative host tick deadlines, including fractional deltas; zero yields to a later tick. Negative delays throw `ArgumentOutOfRangeException`. | Unsupported outside a running synthetic fiber. These methods do not sleep a title thread or use game time dilation. |
| `GameFiber.Wait()`, `Wake()` | Parameterless Wait parks indefinitely. Wake marks a timed-waiting or parked fiber ready for a later tick; it never executes the body itself. | Wake is Unsupported for unstarted, ready, running, terminal or closed fibers. |
| `GameFiber.Current`, `CanSleepNow`, `Name`, `IsAlive`, `IsRunning`, `Stop()` | Report or cooperatively stop an owned synthetic managed-thread fiber. `Current` is `null` and `CanSleepNow` is `false` outside its active fiber. `Name` is a local label. | These members provide no title-thread identity or scheduling authority. `Stop()` is cooperative and does not forcibly abort a thread. |
| `GameFiber.Abort()`, `Hibernate()` | Unsupported in every context. Cooperative `Stop()` remains available for owned synthetic fibers. | No forceful abort or Hibernate implementation is provided. |
| `Console.Print(string)`, `Console.Print()` | Writes once to the bound log sink first (existing behavior preserved unconditionally, including when the console leg later rejects; parameterless Print writes an empty string; null reaches the log sink unchanged). When the bound context also carries a console service, the message is then forwarded once to its bounded host queue (multiline text accepted; rendering splits lines). A console status of Unsupported (host wrapper with no console tail) is log-only output. Other console statuses throw `NativeCallException` after the log leg (Fault reports `MayHaveStarted`); a throwing log sink propagates its own exception without retry and the console leg is not attempted. | Unsupported without the binding and without both legs. Print never opens the console by itself. |
| `Console.IsOpen : bool` | Reads the bound console service's real published open state. | Unsupported without the binding or console service; no state is fabricated. |
| `Console.Open()`, `Console.Close()` | Queue an open/close request (Ok = accepted by the bounded host queue) for the host UI thread that owns the console. The published `IsOpen` state changes only when that thread applies the request. | Unsupported without the binding or console service. A rejected queue request throws `BadState` with `MayHaveStarted = false`; Fault is conservative. |

The supported subset is source-shaped only. World creation returns
asynchronous request objects, drawing requires an explicit host flush,
and entity-world members require a validated synthetic companion
(**Supported offline**; for the resident V4 adapter and its absent-tail
fallback, see the status note above the table). The facade does not supply
an RPH runtime.
`Rage.Console` shares its short
name with `System.Console`; source code importing both namespaces must qualify
the intended type or use an alias.

The merged entity-world API supplies `Rage.Object` and typed `Ped[]`,
`Vehicle[]` and `Object[]` queries. `FirstOrDefault<T>` and
`GetClosestObject<T>` accept any `Entity` subtype array, including these
typed arrays and `Entity[]`.

`Player` fields are the copied snapshot captured by `Game.Player`. Mutations
require that same context and service to be bound, and update the object's
cached wanted level/time scale only after the host reports an applied effect.
Input edges require adjacent observed ticks. First observation establishes
a baseline, focus loss invalidates it, and skipped ticks produce `NotReady`
for edge queries while level queries can establish a fresh baseline.

## ABI quick reference

Full spec: [ABI.md](ABI.md). Windows x64, sequential pack 8, stdcall; all
boundary functions catch exceptions. Boundary-operation status is `i32`
(`Ok=0, Fault=1, Rejected=2, StaleToken=3, RetainedClosed=4, Unloaded=5,
CleanupFault=6`), while `StepResultV1.Status` additionally permits
`Completed=7`. `Completed=7` is a step outcome, not `Unloaded=5`, which is
reserved for a successful unload operation. Unknown step statuses are
interpreted as `Fault=1` (and may be retained only as diagnostic data).

- `BridgeV1`: `u32 Size, u32 Version`, pointers `Load`, `Advance`, `Unload`,
  `Inspect`.
- `Load(requestUtf8, length, out token)`: request lines are absolute plugin
  path, exact entry type, plugin SHA-256 hex, contract SHA-256 hex,
  `sentinel-synthetic-v1` for the synthetic runner or the host title hash in
  hex for Sentinel, then mode.
- Modes: `happy`, `throw-tick`, `block-tick`, `cleanup-throw`,
  `malformed-log`.
- `Advance(token, TickV1*, StepResultV1*)`: `TickV1` is 24 bytes
  (Index, DeltaSeconds, Flags, Reserved); `StepResultV1` is exactly 16 bytes:
  `Size` is a `u32` at offset 0 and must equal 16, `Status` is an `i32` at
  offset 4, and `TickCount` is a `u64` at offset 8. Its step status is
  `YieldNextTick → Ok (0)`,
  `Completed → Completed (7)`, and `Fault → Fault (1)`. This differs from
  the `Advance` boundary return, which is `Ok` for a normally returned
  step, including `Completed`; `Unloaded (5)` is an unload-operation result.
- `Inspect(token, operation)`: `0` active count, `1` weak alive (0 = dead),
  `2` release blocked fixture tick, `3` fixture tick count,
  `4` cleanup attempt count.
- `Unload(token, timeoutMs)`: repeating a terminal unload is idempotent and
  returns the prior terminal result. `Advance` on that generation is stale;
  the token tombstone remains available to `Inspect`.
- Fixture `Tick.Flags`: `1` throws, `2` waits on the fixture static latch
  (released via the fixture `Release()` / Inspect op 2), `4` cleanup throws,
  `8` malformed log.

## Unsupported

- Game-fiber affinity, production native services, and a general native
  invoker. The resident Sentinel folder host runs `OnTick` after Present on
  the presenting thread, while its read-only `Time`/`FrameCount`/`FrameTime`
  remain synthetic counters. No raw title pointer or `script_ctx` crosses to
  plugins.
- Live title entity/world observation or mutation: no live source is
  qualified here. When the HostApiV4 tail is present, resident entity-world
  calls go through the V4 adapter to the enabled source — with the current
  production `pending_host` source, data operations return `NotReady`; when
  the tail is absent, `WorldServiceProxy` stubs apply owner admission first
  and return `Unsupported` only for a valid admitted
  `IEntityWorldServiceV1` operation (**PendingHost** above). The
  entity/world members above are **Supported offline** only through an
  injected validated synthetic companion, and `Unsupported` without it or
  without the advertised state field. `EntityRef` remains an opaque
  generation/issuance pair.
- RPH binary compatibility. The `Rage` source facade supports only the
  documented synthetic subset and explicit unavailable stubs.
- CoreCLR/`net10.0` backend in v1 (designed seam behind the same contract;
  v1 host is `net48`).
- Arbitrary plugin-owned threads, timers or finalizers. The synthetic fiber
  scheduler owns and drains its managed threads during plugin unload.
- A security sandbox: the host is a compatibility runtime, not a trust
  boundary.
- CLR startup in `DllMain`/loader lock/TLS/VEH, and freeing the native host
  while the CLR or a managed delegate is alive.

## Status

The combined facade/world integration builds all seven managed assemblies
and the separate negative fixture, and passes all **18** hardening groups.
This combined count includes the world lane's child-proxy group and all five
facade-service groups. `RageWorldTests` retains its expanded 39 tests and
1,536 assertions. The earlier lane-specific counts below remain historical
results; they do not describe the combined tree. Full commands, suite counts
and qualifications are recorded in
[the merge verification report](../rph-integration/facade-world-merge-2026-12-13.md).

The managed-world lane was verified with `managed/build.ps1`. Its standalone suites
pass: `RageFacadeTests` has 39 tests and 1,615 assertions, `RageWorldTests`
has 39 tests and 1,536 assertions, and `GameFiberTests` has 29 tests and 25,345
assertions. `ChildWorldServiceProxyTests` has 6 tests and 171 assertions;
`WorldServiceProxyReentrancyTests` has 13 tests and 246 assertions.
That lane's full hardening run passed all 13 fixture groups, including the
built-assembly `RageFiberIntegrationTests`; its output references explicitly
qualify `System.Console` to avoid ambiguity with `Rage.Console`.
The facade-class lane was separately verified with `managed/build.ps1`
(seven managed projects plus the separate negative fixture). Its offline
verification passed all 17 hardening fixture groups. This supersedes the older 10-group
count above the facade-class expansion; it does not retract those earlier
test results. Existing suites remain green: `RageFacadeTests` has 39 tests
and 1,615 assertions, `RageWorldTests` has 21 tests and 639 assertions, and
`GameFiberTests` has 29 tests and 25,345 assertions.

| New fixture | Tests passed | Assertions |
| --- | ---: | ---: |
| `EntityExtensionsTests` | 8 | 192 |
| `InputServiceTests` | 29 | 253 |
| `GraphicsCheckpointTests` | 15 | 4,571 |
| `GamePlayerServiceTests` | 13 | 382 |
| `FacadeServiceBindingTests` | 1 | 37 |
| Total new coverage | 66 | 5,435 |

The rendering tests use software bitmaps, including scaled pixels, clip
intersection, overflow and checkpoint lifecycle checks. The binding fixture
also verifies service discovery and invocation across an AppDomain. Player,
frame and mapped-control success tests use fake observation/effect sources.
No title, game, Sentinel application or GPU was launched for this verification.
The requested release/offline Rust tests pass 149 tests (26 ABI, 52 host
library, 6 host binary, 47 mock ABI, 18 native-spawn mocks); the release/offline
`sentinel` check and `git diff --check` also pass. Implementation language is
C# 5; Rust is used for the existing verification targets. No archive batch
work or throughput claim is involved.

Reproduce from the repository root, with `CARGO_TARGET_DIR` inside the lane
and BelowNormal priority:

```powershell
pwsh -NoProfile -NonInteractive -File .\managed\build.ps1
pwsh -NoProfile -NonInteractive -File .\managed\run-hardening-tests.ps1 -OutputDirectory managed\bin\facade-classes -TimeoutSeconds 180
cargo test --release --offline -p sentinel-plugin-abi -p sentinel-plugin-dotnet-host
cargo check --release --offline -p sentinel
git diff --check
```

**Current resident state (supersedes the loader claims above).** Under the
exact opt-in `SENTINEL_FACADE_SERVICES=1`, the loader now installs the
optional adapters over the append-only `HostApiV5` tail: HLE-fed focus/key/
relative-mouse/effective-pad input, the 4096-entry graphics queue consumed
at `overlay::prepare`/`record`, and checkpoints synchronized to the bounded
runtime registry are live in the resident path; player/frame remain
`pending_host` (`NotReady` reads, `Unsupported` title setters, no fabricated
state). Without the opt-in (or without a validated tail) the prior absent/
`Unsupported` behaviour applies. See
[the resident-services report](../rph-integration/resident-services-2026-12-13.md)
for the ABI, owner admission, camera and projection limits. A Context7
lookup for the GDI text APIs in this lane was attempted and returned
monthly quota exceeded, so no Context7 documentation was verified; the
implementation reuses the existing `font.rs` GDI patterns. These results do
not qualify any live hook beyond the documented offline/host behaviour.

The managed entity-world change was verified offline on 2026-12-13 with
`pwsh -NoProfile -NonInteractive -File .\managed\build.ps1` (seven managed
assemblies plus the separate negative fixture),
`pwsh -NoProfile -NonInteractive -File .\managed\run-hardening-tests.ps1 -OutputDirectory managed\bin\world-api -TimeoutSeconds 180`,
and `git diff --check`. Implementation language is C#; the build/test runner
is PowerShell. Batch throughput does not apply. The child-proxy tests use
real proxy/admission classes with fake services in one AppDomain; they do
not establish a new cross-AppDomain or live-title integration result.

The opt-in `SENTINEL_MANAGED_FRAME_TICKS=1` host lane consumes coalesced
post-present credits on one ordinary CLR thread. Default host ticking remains
synchronous. Fiber bodies retain one parked managed thread each and receive
serialized grants from the same tick record. This is a host-frame notification
profile with no title VM or native-call authority. See the
[tick/fiber report](../rph-integration/tick-fiber-2026-12-13.md) for the seam,
offline evidence and live qualification limits.

D1/D2 synthetic verification is recorded in [verification.md](verification.md):
4 primary managed assemblies and the separate negative fixture build; ten
fresh happy processes and all 13 runtime cases pass (215 assertions total).
This remains a synthetic bridge, not a game or RPH-compatibility result.
