# Synthetic managed bridge v1 and optional native tail

## HostApiV6 player lookups for relative spawns

The Rust host and managed bootstrap must agree on the `spawn_poll` operations
below. The 336-byte V6 table, 40-byte request and 112-byte result retain their
existing layouts. Deploy the host and bootstrap together. A host that rejects
operation 3 cannot validate a saved lookup. The adapter propagates the refusal
without retrying it as a new lookup.

| Operation | ID argument | Effect on the calling owner's lookup |
| --- | --- | --- |
| 0, poll ticket | Ticket ID | None |
| 1, cancel ticket | Ticket ID | None |
| 2, poll player | Zero | Clears the previous lookup and records the current player issuance and original sample time on success. |
| 3, validate player | Player issuance | Checks the supplied issuance against the owner's lookup and the current player. Leaves the lookup time unchanged. |

Both a validation and a new spawn submission require a successful current
sample and an owner lookup no more than one second old. A pose refresh can
move the player within that interval. The adapter computes the displacement
from the pose the caller saw. The host checks the lookup again under the
ticket lock before admitting the request. A change to either handle word or
the model, a failed sample, a skipped sequence or a sampling gap over one
second breaks identity continuity. An expired lookup returns `NotReady`;
a different current issuance returns `StaleRequest`.

The last validated player handle remains protected during NPC cleanup.
Expiry does not cancel existing tickets or prevent their owners from checking
or deleting previously issued NPCs. The offline `trainer_clr` test loads the
built TrainerDemo and exercises this exchange with simulated input, player
observations and title responses. It cannot establish live game behavior.

## Optional facade services

The managed facade can discover additional host services through
`IFacadeServiceProviderV1.GetService(string interfaceName)`. The name is the
exact contract interface `FullName`; a null result means that service is
absent. Both the provider and its services must derive from
`MarshalByRefObject`. Discovery does not add native pointers or change any
`BridgeV1`, `HostApiV1`, tick or native-call record layout.

`Rage.LocalCompatibility.Enter(context, provider)` installs the provider for
one synchronous scope. Nested scopes restore the previous provider in LIFO
order on their creating thread. A plain `Enter(context)` uses only a provider
implemented by `context.Game`; it does not inherit the outer scope's explicit
provider. `FacadeServiceProviderProxy` can wrap the host's read-only frame
source and expose explicitly supplied services through that companion
interface. The resident child loader installs its `ResidentFacadeServices`
provider only under the exact opt-in `SENTINEL_FACADE_SERVICES=1` and only
when a validated `HostApiV5` tail was captured (see "Optional append-only
HostApiV5 facade-services tail" below); with `=1` but no validated tail it
binds a null transport (input/graphics absent, checkpoints local-only,
player/frame `pending_host`), and with the flag off nothing is installed.
Default is off: only the literal value `1` enables the services.

These optional service methods return `NativeCallStatus` and a reason string.
Failures from these adapters
preserve the operation name and exact known status, carry the reason in
`NativeCallException.Data["Reason"]`, and do not retry. Unknown status values
are rejected as `BadState`. Missing services return `Unsupported` with the
missing capability stated explicitly. Successful queue submission means
accepted work; only the host's explicit flush applies drawing effects.
An unknown status is a malformed response and conservatively carries
`MayHaveStarted = true`; it does not establish whether an effect occurred.
Discovery failures occur before the requested operation and report `Fault`
with a service-discovery reason.
Older world, console and native transport exception paths may carry only
their existing status and operation; this extension does not change those
exception contracts.

| Interface | Observation/effect contract | Bounds and qualifications |
| --- | --- | --- |
| `IInputServiceV1` | Host focus, Win32 virtual keys, mapped control levels, disabled controls and per-tick edges. | Keys 1–254, groups 0–255, controls 0–1023, finite levels −1..1, at most 4,096 tracked controls. No raw sample without qualified focus. Initial observation establishes a baseline; edges across unsampled ticks report `NotReady`. Resident mode reads one frozen snapshot per host present; facade control ids map explicitly to HLE GameInput pad bits (not title numbers, physical aliases share one pad element), disabled state is per-owner (owner token in `words[15]`, removed on owner close), and the effective pad (host aggregate with the keyboard/mouse stand-in) is observed before title suppression while the title copy applies the union of disables. |
| `IGraphicsServiceV1` | Copied primitive commands for text, clipped text, rectangles, lines and screen markers; text measurement, observed resolution and projection queries. | 4,096 commands per flush; text 4,096 characters, font name 128. Virtual space is 1920×1080. Resolution is `NotReady` until the first qualified flush. Resident mode: the host queue is consumed at `overlay::prepare`/`record` after the title copy and before host Present, rasterised to at most 16,384 covered runs in a 32 MiB upload; enqueue rejects non-opaque alpha with `Unsupported` (exact reason `GraphicsServiceProxy.ResidentAlphaUnsupportedReason`) because the copy seam has no blend stage — raster pixels are opaque binary coverage ≥ 1/2 at exact RGB. `WorldToScreen` projects from the just-presented frozen camera snapshot (stable for one host tick; a `None`/invalid later observation does not erase a valid same-tick camera) and answers `Unsupported` with the exact reason `"camera source is not proven; no world projection is available"` when no frozen proven camera exists; `ScreenToWorld` remains `Unsupported`. |
| `ICheckpointServiceV1` | Copied desired-state registrations, with nonzero host-assigned ids, position, radius, ARGB, direction and name. | 128 registrations; name 128 characters. Default creation requires an explicit projector; the resident desired-state store (`CheckpointServiceProxy(true)`) accepts registrations without one and synchronizes them to the bounded runtime registry (ops 20/21, owner token in `words[15]`) — accepted desired state only, no title checkpoint claimed. Resident Create/Update with non-opaque alpha (≠ 255) returns `Unsupported` (`ResidentAlphaUnsupportedReason`, including null-transport mode) with local rollback and zero op 20 traffic. Marker production is the runtime world producer, from the same-present live submitted camera snapshot consumed by the UI flush (the separate frozen query snapshot for `WorldToScreen` survives UI consumption for one tick); no camera → no marker, no fake projection. `Exists` reports registration, not a title-engine object. |
| `IPlayerServiceV1` | Copied `PlayerSnapshotV1`, plus wanted-level and time-scale effects through explicit callbacks. | The complete V1 record remains unchanged by default. Exact `SENTINEL_PLAYER_OBSERVATIONS=1` with resident facade services selects an explicit partial read-only record: `IsReadOnlyObservation`, supported mask 3 (pose and health), generation, source sequence, export frame and monotonic sample age. `Game.GetPlayerObservation()` reads that subset once; full-player/statistic getters refuse it. No opaque entity or integer ped id is minted. Setters remain Unsupported. Without the flag the resident service remains pending_host. |
| `IFrameServiceV1` | Copied pause/loading flags, optional explicitly qualified millisecond game time and optional host tick sequence. | Clock-presence flags are required; no conversion from the unqualified read-only `Time` counter occurs. Tick count is a sequence in host ticks, not elapsed time. Resident mode is `pending_host`: reads return `NotReady` with the exact `FrameServiceReasons.PendingHost` reason. No pause/loading/clock/tick state is fabricated. |

Host adapters are constructed for the host's chosen lifetime. Under the
exact `SENTINEL_FACADE_SERVICES=1` opt-in the resident loader now creates,
registers and revokes the input, graphics, checkpoint, player and frame
services for each generation over the `HostApiV5` tail (owner open before
exposure, owner close after admission closes; see the V5 section below);
with the flag off, or with `=1` but no validated tail, the loader installs
nothing (or the null-transport subset) and the services remain absent.
The existing native service tails and unload admission mechanisms are
unchanged by this managed-only seam, and the V5 tail is captured
independently of the native, console and world tails.

These managed extensions do not prove a live player, camera, title input map
or render pass beyond the host observations documented in
`rph-integration/resident-services-2026-12-13.md`. Player/frame remain
`pending_host` (no observation is fabricated), the facade control map is a
qualified map to HLE GameInput pad bits rather than title control numbers,
and installing an adapter with a fake source remains an offline contract
test, not a live-host qualification.

Windows x64, sequential pack 8, stdcall. All boundary functions catch exceptions.
Boundary-operation status i32: Ok=0, Fault=1, Rejected=2, StaleToken=3,
RetainedClosed=4, Unloaded=5, CleanupFault=6. Contract version 1.
`StepResultV1.Status` accepts Ok=0, Fault=1, Rejected=2, and Completed=7.
Any other step status is interpreted as Fault=1 (the raw value may be kept
for diagnostics). Completed=7 is a step outcome, distinct from Unloaded=5,
which is only a boundary unload-operation result.

Bootstrap `Sentinel.Managed.Bootstrap.Entry.Init(string)` accepts the hexadecimal
address of BridgeV1, returns status as int (ExecuteInDefaultAppDomain compatible).
BridgeV1 (48 bytes): u32 Size @0, u32 Version @4, pointer Load @8,
Advance @16, Unload @24, Inspect @32, and HostApi @40. HostApi points to the
host-owned HostApiV1 prefix (optionally followed by the HostApiV2 native tail,
the HostApiV3 console tail, the HostApiV4 world tail and, when published under
the exact opt-in, the HostApiV5 facade-services tail; see below) and must
remain valid for the resident CLR lifetime. The 128-byte HostApiV1 layout,
its version, and its validators are unchanged: every tail is append-only and
is read only when the advertised prefix covers it.
Load(ptr UTF8 request, u32 length, out u64 token)->i32.
An unsuccessful load normally leaves token zero. If initialization has already
exposed work whose cleanup cannot finish, it returns `RetainedClosed` with a
nonzero cleanup-only token. This token rejects `Advance` and supports the normal
`Unload` retry and trusted-host `Inspect(token, 5)` owner-cleanup acknowledgement.
The host must retain and drain its native owner before acknowledging cleanup;
releasing a failed-load generation does not reset the native-context latch.
Rust `NetFxBackend::load` returns `Result<u64, LoadError>`: a retained failed load
is `Err(LoadError { status: STATUS_RETAINED_CLOSED, cleanup_token: Some(token) })`.
The caller must retain that cleanup token rather than reduce the error to a status.
`load_detailed` preserves the same result as `(STATUS_RETAINED_CLOSED, token)`.
Request lines: absolute plugin path, exact entry type, SHA256 plugin hex,
SHA256 contract hex, title identity, mode. The standalone synthetic runner uses
`sentinel-synthetic-v1`; the resident Sentinel host uses the hexadecimal
`HostApiV1.original_hash` it captured at startup. The bootstrap compares the
request identity with the captured 32-byte host hash before creating a plugin
generation. The host hash is an identity binding, not a managed native-call
capability.
Mode: happy, throw-tick, block-tick, cleanup-throw, malformed-log.
Advance(u64 token, pointer TickV1, pointer StepResultV1)->i32.
Unload(u64 token, u32 timeoutMs)->i32.
After a generation reaches a terminal unload result, repeated `Unload` calls
return that same terminal result (`Unloaded` or `CleanupFault`) idempotently.
`Advance` on a terminal generation returns `StaleToken`; inspection remains
available through the retained token tombstone.
Inspect(u64 token, u32 operation)->i32: 0=active count, 1=weak alive (0 dead),
2=release blocked fixture tick, 3=fixture tick count, 4=cleanup attempt count.
The accompanying synthetic spawn implementation adds operation 5, a trusted-host
native-owner cleanup acknowledgement with the preconditions described below.
It adds no BridgeV1 function pointer and is not an automatic quiescence check.
TickV1: u64 Index, f64 DeltaSeconds, u32 Flags, u32 Reserved (24 bytes).
StepResultV1: u32 Size @ offset 0 (must equal 16), i32 Status @ offset 4,
u64 TickCount @ offset 8 (total size 16 bytes).

Shared contract namespace Sentinel.Managed.Contract: ContractInfo.Version=1;
serializable TickV1(Index ulong, DeltaSeconds double, Flags uint),
StepResultV1(Status int, TickCount ulong); IManagedProgramV1 OnLoad(PluginContextV1),
OnTick(TickV1)->StepResultV1, OnUnload(); PluginContextV1(ILogSinkV1, INativeReadOnlyV1);
ILogSinkV1.Write(string); INativeReadOnlyV1 Time ulong, FrameCount ulong,
FrameTime double; IEntityRefV1 opaque marker. Context and records serializable.
The optional console service `IConsoleServiceV1` (below) rides the same
context with its own separately versioned host tail; it does not change
`ContractInfo.Version`. The optional managed-only entity-world companion
`IEntityWorldServiceV1` (below) likewise rides the bound world-service
object with its own version-1 managed records; this managed companion adds
no native tail and does not change `ContractInfo.Version`.
API namespace Sentinel: Plugin implements IManagedProgramV1 with explicit adapters;
virtual OnLoad(PluginContext), abstract OnTick(Tick)->StepResult, virtual OnUnload().
StepResult.YieldNextTick(ulong), Completed(ulong), Fault(ulong).
PluginApi step-status mapping: YieldNextTick=Ok (0), Fault=Fault (1),
Completed=Completed (7). Unknown statuses returned through PluginApi map to
Fault while preserving the raw status for diagnostics.
PluginContext Log and Game. Log.Write(string). Fixture entry
Sentinel.Managed.Fixture.FixturePlugin. Fixture interprets Tick.Flags:
1 throws, 2 waits on fixture static latch, 4 cleanup throws, 8 malformed log.
Bootstrap owns marshal-by-ref context provider and proxy, active guard, admission,
collection observation; fixture may expose public static Release() for latch.

This is a synthetic test control surface, not a production title ABI.

## Sentinel host folder loader

The Sentinel executable can load managed assemblies from one directory level.
By default it scans `plugins\\` beside `sentinel.exe`; a non-empty
`SENTINEL_PLUGIN_DIR` overrides that path. Relative overrides resolve beside
the executable. Each plugin opts in with a sibling `<assembly>.entry` file
containing exactly one non-empty line: the exact managed entry type full name.
For example, `Example.dll` uses `Example.entry` containing
`Example.PluginEntry`. DLLs without a sidecar are ignored, and the three
`Sentinel.*` host assemblies are never treated as plugins.

Place `Sentinel.Managed.Bootstrap.dll`, `Sentinel.Managed.Contract.dll`, and
`Sentinel.PluginApi.dll` beside `sentinel.exe`. Plugin folders should contain
the plugin assembly and sidecar, not copies of those shared Sentinel
assemblies. The current child loader accepts only its declared framework and
Sentinel references; arbitrary helper or third-party assembly dependencies
are not supported. Build plugins against the shipped contract/API versions.

Each accepted plugin is loaded through the host's existing .NET Framework
4.8 backend into its own child AppDomain. The host calls `OnLoad` during that
load, calls `OnTick` once for each distinct production frame after the host
Present returns, and calls `OnUnload` during shutdown after closing and
draining the post-present callback. Failed loads that return a cleanup token
remain owned by the host and are never ticked. The CLR and bridge remain
resident for the process lifetime.

This host path binds the request to the running executable's 32-byte original
hash and supplies a stable log sink. Its managed read-only `Time`,
`FrameCount`, and `FrameTime` values remain synthetic tick counters. It also
publishes the optional HostApiV3 console tail into the shared
`commands::console_io` queue (see below); where that tail is absent the
console service is Unsupported. This path
does not provide title native calls, world mutation, native invocations, or
command registration. AppDomains provide generation unload, not a security
sandbox; assemblies in the plugin folder execute with the host process's
permissions.

## Phase A: copied native-call contract v1

Phase A originally defined the contract and public API without a backend.
The accompanying implementation now supplies the synthetic bootstrap/backend
and optional HostApiV2 transport documented below. BridgeV1 and the 128-byte
HostApiV1 layout retain their function pointers and definitions; HostApiV2 adds
an optional native tail. No production live allowlist entry is enabled.
`ContractInfo.Version`, `ManagedStatus`, the existing constructors, and
`INativeReadOnlyV1.Time/FrameCount/FrameTime` retain their existing definitions.
`NativeCallV1.RecordVersion=1` negotiates this record independently.

`NativeCallV1` is a 360-byte Windows x64 record, sequential pack 8, alignment 8.
Rust defines it in `sentinel-plugin-abi::managed_native`; the managed mirror
uses inline value structs, with no managed array references or fixed pointers.

| Offset (decimal) | Field | Wire type |
|---:|---|---|
| 0 | Size, exactly 360 | u32 |
| 4 | Version, exactly 1 | u32 |
| 8 | NativeId | u64 |
| 16 | ArgumentCount | u32 |
| 20 | ReturnCount | u32 |
| 24 | TimeoutMilliseconds | u32 |
| 28 | Flags | u32 |
| 32 | Status | i32 |
| 36 | Reserved | u32 |
| 40 | Arguments | exactly 32 inline u64 slots, 256 bytes |
| 296 | Returns | exactly 8 inline u64 slots, 64 bytes |

The record is copied in full before admission. A backend must inspect the
8-byte header before reading any later field and require exact version/size.
Header failure writes nothing. After a valid header, it must reject counts
above 32/8, zero/unknown IDs, nonzero input Flags/Status/Reserved, nonzero unused
argument slots, and a deadline outside 1..60000 milliseconds. Bounds failure
returns `Bounds`; valid-capacity counts that differ from a selected entry's
exact signature return `BadSignature`. There is no count truncation, including
for catalog natives requiring more than eight return slots. The default value
of a managed struct has an invalid zero header; use the parameterized
constructor to initialize a request.

The executing host derives exact build/session and owner from its bound
service, compares the complete original executable SHA-256 with its candidate
profile, and resolves the pair `(exact build, NativeId)`. The caller supplies
neither an RVA nor a build/context/address token. An unknown ID is `NotFound`;
a known ID without a qualified scalar-data schema or enabled capability is
`Unsupported`. A build mismatch is `BuildMismatch`. The host must reject before
title access and must never route this record through the legacy invoker as a
way around capability, activation, signature or ownership checks.

Every slot is copied scalar data, not an address, callback, script context,
script object, native task object, or a caller-invented token standing for one.
The record definition alone cannot validate slot meaning. The synthetic host
validates its scalar fixture schemas; a future live marshaller must qualify each
operation's complete slot schema and reconstruct any required descriptor in
host-owned storage. The title's pointer-based NativeCtx remains
internal and separate. Its argument and return buffers must be host-owned and
remain alive until active work quiesces, including after timeout/cancellation.
Pointer/task results must be resolved and converted into copied values or
host-issued registry identities before publication. No task pointer may be
published as a one-slot entity result. Unknown schemas remain unsupported.

Input return slots are ignored and may contain canaries. On `Ok`, publish only
the declared return slots and zero the unused return slots. On any other status,
publish no return payload and preserve every caller return slot. Preserve the
copied input arguments. Output Flags bit 0 (`StartedFlag=1`) means the handler
was entered; all other bits remain zero. Status and Flags may be returned after
a valid header, even when return payload publication is rejected. A pre-start
rejection has Started=0. TimedOut/Cancelled with Started=1 cannot undo a title
effect, justify an automatic retry, or prove quiescence. The host retains all
active storage and cleanup obligations until completion.

### Optional managed native-call service

The optional service in Sentinel.Managed.Contract is:

```csharp
public interface INativeCallServiceV1
{
    NativeCallV1 Call(NativeCallV1 request);
}
```

When supplied, its implementation must be a generation-bound MarshalByRefObject
proxy; both complete
records pass by value, including all 32 argument and 8 return slots. The V1
interface and record version negotiate independently of ContractInfo.Version.
The host checks every receipt against the exact session/build, owner, native
schema, exact counts, admission and execution phase. A catalog entry does not
authorize a call. Ordinary rejections return a typed record rather than throwing.
The service performs one bounded synchronous operation, possibly serviced by a
host-owned queue; the deadline bounds the caller's wait. There is no managed
Poll/Cancel method or automatic retry on this service. The internal HostApiV2
poll/cancel callbacks belong to the async World backend and do not add methods
to this synchronous interface. The current bootstrap wires the host-backed World
service; `world-native-fake` exercises this separate NativeCalls facade with an
explicit fake service.

Both context types preserve their previous constructors and add this overload:

```csharp
// Sentinel.Managed.Contract
public PluginContextV1(ILogSinkV1 logSink, INativeReadOnlyV1 nativeReadOnly,
    IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService);
public INativeCallServiceV1 NativeCallService { get; set; }

// Sentinel
public PluginContext(ILogSinkV1 log, INativeReadOnlyV1 game,
    IWorldServiceV1 worldService, INativeCallServiceV1 nativeCallService);
public NativeCalls Native { get; }
```

The public facade is always present. Its existing copied-record entry point is:

```csharp
public sealed class NativeCalls
{
    public NativeCallV1 Call(NativeCallV1 request);
}
```

For example, a plugin supplies scalar model data rather than any title pointer:

```csharp
NativeCallV1 request = new NativeCallV1(NativeId.HasModelLoaded, 1, 1, 5000);
request.Arguments.Slot00 = selectedModel.Value;
NativeCallV1 result = context.Native.Call(request);
// Inspect result.Status before using result.Returns.Slot00.
```

### Catalog-driven managed scalar conveniences

`Sentinel.NativeCalls` also supplies typed overloads and three model-operation
conveniences. They pack the existing 360-byte record and call its existing
copied-record entry point at most once. They add no wire fields, native IDs,
status values, callbacks, service methods or production capabilities:

```csharp
public const uint DefaultTimeoutMilliseconds = 5000;
public NativeCallResult Call(NativeId nativeId, params NativeArgument[] arguments);
public NativeCallResult Call(NativeId nativeId, uint timeoutMilliseconds,
    params NativeArgument[] arguments);
public NativeCallResult RequestModel(ModelKey model, bool option,
    uint timeoutMilliseconds = 5000);
public NativeCallResult HasModelLoaded(ModelKey model,
    uint timeoutMilliseconds = 5000);
public NativeCallResult ReleaseModel(ModelKey model,
    uint timeoutMilliseconds = 5000);
```

The Boolean `option` is copied as data. The helper assigns it no new semantic
meaning. These methods are synchronous copied-call conveniences, distinct from
the asynchronous `World.RequestModel`, `World.GetModelReadiness` and World spawn
request state machines. There is no automatic retry, polling loop or background
work in the helpers.

`NativeCallCatalog.GetCandidates()` returns a fresh array of immutable
`NativeCallSignature` objects. IDs, counts and candidate order come from
`NativeCatalogV1.GetCandidates()`. `TryGetSignature(NativeId, out
NativeCallSignature)` returns false and null for an unknown ID, so no unknown
entry receives a guessed name or signature. Each known signature exposes
`NativeId`, `Name`, `ArgumentCount`, `ReturnCount`, `ProductionEnabled`,
`SyntheticOnly`, `SupportsTypedCall`, `ScalarSchemaIsSynthetic`, `Source`,
`GetArgumentKind(uint)` and `GetReturnKind(uint)`. Undeclared slot indices return
`NativeValueKind.Unknown`. ProductionEnabled is always false. SyntheticOnly
retains the candidate table's marker for IDs 8 and 9; ScalarSchemaIsSynthetic
is true for every typed schema below, including creators.

The helper schemas describe the existing asset-free host fixture, as checked
by `NativeCallValidation` and implemented by the synthetic native backend.
They are not recovered title parameter signatures. The candidate counts and
names retain their local source inventory; no external metadata is imported.
The independent title creator signatures remain unqualified tasks and are not
converted to managed EntityRef values by this API.

| NativeId | Synthetic scalar argument kinds, in order | Synthetic scalar return kind |
|---:|---|---|
| 1 | ModelKey, Boolean | none |
| 2 | ModelKey | Boolean |
| 3 | ModelKey, four Singles, eight ReservedZero slots | HostEntityId |
| 4 | ModelKey, four Singles, nine ReservedZero slots | HostEntityId |
| 5 | ModelKey, four Singles, nine ReservedZero slots | HostEntityId |
| 6 | ModelKey | none |
| 7 | ModelKey, four Singles, six ReservedZero slots | HostEntityId |
| 8 | HostEntityId, four Singles | none |
| 9 | HostEntityId | none |

`NativeArgument` exposes `FromModelKey(ModelKey)`, `FromBoolean(bool)`,
`FromSingle(float)`, `FromEntityId(NativeEntityId)`, the `ReservedZero` property
and a read-only `Kind` property. It has no pointer, address, raw-bit or numeric
registry-ID factory. A default argument has Unknown kind and is invalid for
these schemas. Model keys keep all 64 bits and must be nonzero. Booleans use
exactly 0 or 1. Single values use finite f32 bits in the low 32 bits of their
slot with the upper 32 bits zero; negative zero is preserved. ReservedZero is
an explicit kind, rather than an assumed type for unknown title parameters.

The typed overload checks record bounds, deadline, known ID, exact catalog
counts, argument kinds and scalar values before checking for a missing
service. Invalid counts return BadSignature (or Bounds above record capacity),
kind mismatch returns BadSignature, invalid values/null arguments return
InvalidArgument, and an unknown nonzero ID returns NotFound without service
entry. A catalog row without a complete matching scalar schema returns
Unsupported. The argument array is copied into an independent local array and
then inline slots before contacting the service; no array crosses the wire.
A valid typed call without a service returns Unsupported with Started=0.

`NativeCallResult` exposes Status, Succeeded, MayHaveStarted,
`TryGetBoolean(out bool)` and `TryGetEntityId(out NativeEntityId)`. Payload
access succeeds only after Ok and a matching return kind. Failed reads produce
false or an empty identity. A default result reports BadState and has no
successful payload. A synthetic creator's returned registry value must be
nonzero; pending/NotReady results never publish an identity. NativeEntityId
has no public numeric constructor or accessor. It is bound locally to the
NativeCalls facade that returned it and may be supplied only to that facade;
empty or foreign-facade identities return InvalidArgument before service
entry. The typed wrappers are plugin-local conveniences, not objects transported
by INativeCallServiceV1; that service still copies only NativeCallV1 records.
Transporting or serializing a wrapper does not preserve facade identity or grant
host authority. IsValid means locally nonempty, not that the entity remains alive,
owned or deletable. The executing host must still revalidate the registry
entry, owner, session, build and lifetime. This value is not the two-word
EntityRef, a title reference, a task, an address, or a lifetime hold.

For example, a valid injected synthetic service can use the typed readiness
result without exposing or casting a return slot:

```csharp
NativeCallResult result = context.Native.HasModelLoaded(selectedModel);
bool loaded;
if (result.TryGetBoolean(out loaded) && loaded)
{
    // The copied readiness observation succeeded for the bound service.
}
```

The copied-record overload validates version, size, capacities, nonzero ID, zero input
Flags/Status/Reserved, finite deadline and zero unused argument slots before
contacting the service. Version failure returns BadVersion; size/invalid fields
return InvalidArgument; capacity failure returns Bounds. Validation precedes
the missing-service check; a valid request without a service returns Unsupported.
Unknown nonzero IDs and exact signature mismatches are forwarded to the host,
permitting explicit isolated synthetic fixture tables. Schema qualification and
production authority remain host decisions. The typed overload's known-ID and
kind checks do not change this generic request-forwarding rule. An unknown or
unnamed production operation remains rejected by host admission.

The facade calls the service at most once. It validates the response header,
identity/counts/deadline continuity, reserved/flag bits, known status and preserved
arguments. An Ok response must zero every unused return slot; a non-Ok response
must preserve all input return canaries. When the ID and both counts match a
known complete synthetic schema, an Ok Boolean must be exactly 0 or 1 and a
host registry result must be nonzero. This result-shape validation also applies
to the copied-record overload; unmatched fixture IDs/counts retain envelope
validation and host-defined payload semantics. It does not authenticate an
arbitrary nonzero value or qualify a title task as a registry identity.
Any malformed response is discarded.
The returned fallback is the original request copy with BadState and Started=1,
preserving its arguments and all return canaries. Here Started=1 is conservative:
contact with a malformed service cannot prove whether execution started. It is
not evidence that a handler was observed. A local pre-service failure patches
only Status and Flags=0 in a returned copy, preserving even an invalid header;
the caller's original by-value variable is untouched. The native buffer ABI's
header-failure no-write rule still applies at its own boundary.

A proxy/remoting exception propagates through the existing plugin tick exception
boundary. A thrown Call is possibly started and cannot justify a retry. The host
retains active storage and cleanup after timeout, cancellation or failure until
quiescence. NativeCalls exposes no pointer overload, caller address token,
ref/out record, script context or title task reference.

### Stable native status codes

`NativeCallStatus` is i32 in both languages. These values are independent of
the positive managed lifecycle/step status namespace. Existing negative host
values retain their numeric mapping; -8 and -9 remain reserved. Specifically,
HOST_STATUS_PANIC=-5 maps explicitly to NativeCallStatus.Fault=-5, including
the Started flag and no-retry semantics for a fault after admission. Legacy
wrappers with ad-hoc negative mappings must translate rather than cast.

| Value | Name | Meaning |
|---:|---|---|
| 0 | Ok | Successful operation; valid declared result payload. |
| -1 | InvalidArgument | Invalid record/input value. |
| -2 | NotFound | Unknown NativeId or missing operation. |
| -3 | Duplicate | Duplicate operation registration or identity. |
| -4 | Bounds | Argument or return capacity exceeded. |
| -5 | Fault | Host operation fault; no promise of containing a native access violation. |
| -6 | Unsupported | Missing capability or unqualified operation/schema. |
| -7 | BadState | Closed or malformed service/request state. |
| -10 | TimedOut | Caller deadline passed; admitted work may have started. |
| -11 | Cancelled | Caller cancellation accepted; admitted work may have started. |
| -12 | WouldDeadlock | Operation would block its required execution thread. |
| -13 | WrongThread | Execution attempted on the wrong thread. |
| -14 | BadSignature | Counts differ from the exact operation signature. |
| -15 | BadVersion | Unsupported record/service version. |
| -16 | BuildMismatch | Host session does not match the exact build profile. |
| -17 | StaleRequest | Request belongs to an expired/foreign generation or issuance. |
| -18 | NotReady | Required authenticated execution phase is unavailable. |
| -19 | LimitExceeded | A request or resource limit was reached, including a model-load or task-poll limit. |
| -20 | SpawnBudgetExceeded | A spawn or delete step reached a native time allowance or its dispatch limit, or the hit exceeded its time ceiling after creator or delete entry. |
| -21 | StalledHit | A spawn arrived after a gap of at least 500 ms between observed owned hits, or the hit exceeded 16,000 µs before creator or delete entry. The corresponding MayHaveStarted flag is clear. |

### NativeId and exact-build candidate table

NativeId is a Sentinel routing identifier, not an embedded title ID, name hash,
offset or address. None=0 is invalid. The following table is pinned to build
1.0.2.1, original executable SHA-256
`e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993`.
The managed catalog defines the following IDs/counts/build identity. Rust's
copied-native module mirrors the synthetic signatures in an explicit fixture
table; a partial or conflicting allocation must be rejected. Candidate offsets
belong only in Rust host metadata and this document; the managed catalog does
not expose target offsets. NativeBuildTableV1 binds the exact hash to candidate
entries. Every production row must have ProductionEnabled=false; none
is connected to the existing live allowlist. The C# property is intentionally
hard-false; a synthetic enabled table must exist only behind host fixture
injection, never as an alternate production catalog.

| NativeId | Name | Candidate offset | Argument / return slots |
|---:|---|---|---:|
| 1 | RequestModel | 0x04461060 | 2 / 0 |
| 2 | HasModelLoaded | 0x044695E0 | 1 / 1 |
| 3 | CreatePedFromModelAsync | 0x04BC8DC0 | 13 / 1 |
| 4 | CreatePedAsync | 0x04BC8CF0 | 14 / 1 |
| 5 | CreateVehicleAsync | 0x04A80260 | 14 / 1 |
| 6 | ReleaseModel | 0x04460770 | 1 / 0 |
| 7 | CreateObjectAsync | 0x04C129C0 | 11 / 1 |
| 8 | SetEntityPosition | Synthetic host registry operation; no title offset | 5 / 0 |
| 9 | DeleteEntity | Synthetic host registry operation; no title offset | 1 / 0 |

Provenance: the candidate and lifecycle tables in
[`world-mutation-feasibility.md`](../rph-integration/world-mutation-feasibility.md)
and their cited local registry rows. These are static correlations, not proved
slot marshallers or live operations. Offsets are recorded as candidate offsets;
native-base-relative operands must not be assumed to be PE RVAs. Creator
one-slot returns describe unqualified asynchronous tasks, not EntityRef.
The two ped entries are distinct candidates. The synthetic backend routes
SpawnPed through ID 3 as a fixture convention; this does not qualify live
overload selection or synthesize a title native descriptor.
CreateObjectAsync has the same unqualified asynchronous-task restriction.
SetEntityPosition (ID 8) is a synthetic host operation. Slot 0 is an entity
issuance scoped to the bound owner; slots 1..4 are x/y/z/heading as finite f32
bits in the low 32 bits of each slot, with upper bits zero. Remaining argument
slots are zero. It has no title target and is marked SyntheticOnly=true.

DeleteEntity (ID 9) is deliberately a synthetic scalar host-ID operation.
Argument slot 0 is a nonzero host-issued registry ID scoped to the bound owner
and session. It is looked up as data and never dereferenced or converted to an
address. There is no title target: any Rust candidate row must use offset zero.
It is not
the title DELETE_ENTITY wrapper's pointer-taking 1/0 convention. Forged/stale
host IDs fail lookup without a title access. The managed catalog marks this row
SyntheticOnly=true. No production delete marshaller or capability is implied.

## Phase A: managed world API

`PluginContextV1` exposes optional `IWorldServiceV1 WorldService` and
`INativeCallServiceV1 NativeCallService` services. Its parameterless, two-argument
and three-argument constructors remain available alongside the four-argument
overload. The host implementation must be a generation-bound
MarshalByRefObject proxy, as with Log/Game; its parameters and results are
serializable value records. The public `PluginContext.World` is always a
facade. With no supplied service, valid operations return Failed/Unsupported
and readiness returns IsReady=false/Unsupported. Invalid zero model keys,
non-finite coordinates/headings and out-of-range deadlines return
Failed/InvalidArgument before calling a service. Game stays read-only.

The public signatures in namespace Sentinel are:

```csharp
public ModelKey(ulong value);
public WorldPosition(float x, float y, float z);

// Methods on context.World (Sentinel.World).
public ModelRequest RequestModel(ModelKey model, uint timeoutMilliseconds = 5000);
public ModelReadiness GetModelReadiness(ModelKey model);
public SpawnRequest SpawnPed(ModelKey model, WorldPosition position,
    float headingDegrees, uint timeoutMilliseconds = 5000);
public SpawnRequest SpawnVehicle(ModelKey model, WorldPosition position,
    float headingDegrees, uint timeoutMilliseconds = 5000);
public NativeCallStatus DeleteEntity(EntityRef entity, uint timeoutMilliseconds = 5000);
public EntitySnapshotV1 GetEntity(EntityRef entity);
public bool TryGetEntitySnapshot(EntityRef entity, out EntitySnapshotV1 snapshot);

// Methods/properties on ModelRequest and SpawnRequest (WorldRequest base).
public ModelKey Model { get; }
public RequestState State { get; }
public NativeCallStatus Status { get; }
public bool IsTerminal { get; }
public bool MayHaveStarted { get; }
public RequestState Poll();
public RequestState Cancel();

// ModelRequest only; ModelReadiness also has Model, IsReady and Status.
public bool IsReady { get; }

// SpawnRequest only.
public bool TryGetEntity(out EntityRef entity);
```

NativeCallStatus is in Sentinel.Managed.Contract, reused by the public facade.
Request objects have no public constructor, numeric request ID, pointer token,
script context or native-call slot array. The separate context.Native facade
accepts only the copied NativeCallV1 record described above. World requests store
host-issued identities privately and return copied snapshot values. ModelKey
retains all 64 bits; it denotes a model identifier and is never dereferenced.
WorldPosition and headingDegrees are value data. Degrees define the public
intent; the conversion to title coordinates/heading and model-key semantics
remain unqualified and cannot enable production behavior.

For example, callers pass only their selected model and placement values:

```csharp
ModelRequest model = context.World.RequestModel(selectedModel);
// Retain the request and poll on later OnTick calls, yielding between ticks.
if (model.Poll() == RequestState.Ready)
{
    SpawnRequest spawn = context.World.SpawnPed(selectedModel, placement, headingDegrees);
    // Retain spawn and poll on later ticks; do not resubmit when it is pending.
}
```

The contract service has these exact signatures:

```csharp
WorldRequestV1 RequestModel(ulong modelKey, uint timeoutMilliseconds);
ModelReadinessV1 GetModelReadiness(ulong modelKey);
WorldRequestV1 SpawnPed(ulong modelKey, WorldPositionV1 position,
    float headingDegrees, uint timeoutMilliseconds);
WorldRequestV1 SpawnVehicle(ulong modelKey, WorldPositionV1 position,
    float headingDegrees, uint timeoutMilliseconds);
WorldRequestV1 Poll(ulong ownerGeneration, ulong requestId);
WorldRequestV1 Cancel(ulong ownerGeneration, ulong requestId);
```

The Poll/Cancel identity pair is host registry data used only by the facade.
It must be validated against the bound owner, title session and issuance;
it cannot select an activation, script context or task pointer. No generic
native-call method is added to this service. A request deadline is 1..60000 ms,
defaults to 5000 ms in the public facade, starts at host acceptance, uses a
host-owned monotonic clock, and is never extended by polling. There is no
Task, timer, background thread or blocking managed wait in this API.
RequestModel/SpawnPed/SpawnVehicle enqueue copied work and return promptly;
Poll and Cancel also return promptly without waiting for native completion.
The service must revalidate every input, return typed rejection snapshots for
ordinary stale/closed/unsupported errors, and enforce a single issuance space
across model/ped/vehicle requests. A proxy/remoting failure may fault the plugin
tick through the existing bootstrap exception boundary.

### Optional entity deletion companion

The World service proxy may also implement this separate interface in
Sentinel.Managed.Contract; IWorldServiceV1 itself gains no required method:

```csharp
public interface IEntityLifecycleServiceV1
{
    NativeCallStatus DeleteEntity(ulong entityGeneration, ulong entityIssuance,
        uint timeoutMilliseconds);
}
```

World discovers this optional companion on the same proxy object. No extra
context property or constructor is needed. World.DeleteEntity accepts only
EntityRef and a deadline, extracts its two host registry identities internally,
and sends the complete pair by value. It adds no public EntityRef word accessor
or constructor, never truncates the pair into a one-slot token, and never
constructs the title's pointer-taking delete argument. A backend using native
ID 9 must resolve the pair to its own issued scalar host ID in its registry.
The bound proxy must revalidate owner/session/build, exact issuance and live
incarnation and resolve any title data in host-owned storage at execution time.

Both words must be nonzero; EntityRef.Empty or a deadline outside 1..60000 returns
InvalidArgument before contacting the companion. A valid reference without the
companion returns Unsupported. Unknown companion statuses become BadState.
Ok means deletion was confirmed; an unknown, foreign, stale or already deleted
issuance returns StaleRequest. TimedOut/Cancelled/Fault/BadState do not establish
that deletion did not start or that cleanup finished. This status-only operation
does not expose a Started flag: treat every uncertain failure or exception as
possibly started and do not retry blindly. Cleanup stays host-owned. The method
does not claim a production deletion capability.

### Optional entity snapshot companion

Read-only entity observations use a separate optional companion; the existing
`IWorldServiceV1` signature is unchanged:

```csharp
public interface IEntitySnapshotServiceV1
{
    EntitySnapshotV1 GetEntitySnapshot(ulong entityGeneration, ulong entityIssuance);
}
```

`Sentinel.World.GetEntity` and `Rage.World.GetEntity` return the copied record,
including its status. `TryGetEntitySnapshot` returns true only for `Status == Ok`;
on failure its out record preserves the failure status. Both identity words must
be nonzero. The Rage facade also requires the entity's originating World to be
the current callback World. When the legacy snapshot service is absent but
`IEntityWorldServiceV1` is present, `Sentinel.World.GetEntity` falls back to
that companion: it calls `GetEntityState` and returns its validated cloned
`Snapshot` (which `GetEntityState` validates directly, without recursing into
`GetEntity`; failures arrive as scrubbed empty failure states). `Rage`
`Position`/`Model` readers use the same `GetEntity` path, so they work with
the entity-world companion alone. Missing both services returns Unsupported,
malformed records return BadState, and a reference deleted successfully through
that World returns StaleRequest without reentering the service.

`EntitySnapshotV1` is a value copy containing the identity pair, kind, model key,
position, heading, status and reserved field. Field meanings and coordinate
mapping belong to the implementing service. `Rage.SpawnSnapshot` remains the
immutable spawn submission metadata and does not represent this observation
or any `EntityStateV1` field.
The resident bootstrap `WorldServiceProxy` advertises
`IEntitySnapshotServiceV1`, but its backend has no entity-observation
surface. Its stub applies the same owner admission as the entity-world
stubs below (invalid arguments: `InvalidArgument`; wrong owner generation:
`StaleRequest`; closed: `BadState`; active: `NotReady`; faulted: `Fault`),
and only a valid admitted snapshot request returns Unsupported. An injected
synthetic companion on the bound world-service object may implement it for
offline facade validation. The resident/production path therefore remains
Unsupported for valid admitted requests. The entity-world companion below
is separate from this snapshot companion.

### Optional entity-world companion (managed-only)

Read-only entity-world observation and synchronous entity mutation use a
separate optional companion, discovered on the same bound `IWorldServiceV1`
proxy object as the lifecycle and snapshot companions. `IWorldServiceV1`
gains no required method, and there is no new context property or
constructor:

```csharp
public interface IEntityWorldServiceV1
{
    EntityStateV1 GetEntityState(ulong entityGeneration, ulong entityIssuance);
    EntityQueryV1 GetEntities(EntityKindV1 kind);
    EntityQueryV1 GetPlayerEntities();
    NativeCallStatus MutateEntity(EntityMutationV1 mutation);
}
```

`Sentinel.World` exposes the matching typed operations
`GetEntityState(EntityRef)`, `GetEntities(EntityKindV1)`,
`GetPlayerEntities()` and `MutateEntity(EntityRef, EntityMutationV1)`, and
discovers the companion from its bound service object. This managed
companion adds no native tail: adding it changes no `BridgeV1` function
pointer and no native `HostApiV1`, `HostApiV2` or `HostApiV3` tail field,
callback or validator, and there is no new Rust native ABI record for it.
That statement is scoped to this companion and does not describe any
independent native tail work elsewhere in the branch.

**Managed-only records at version 1, not wire ABI.** `EntityWorldV1.cs`
defines new serializable managed records, each with its own
`RecordVersion = 1` independent of the unchanged `ContractInfo.Version`:
`EntityStateV1` and `EntityQueryV1` are sealed classes and
`EntityMutationV1` is a struct. Companion arguments and results pass by
value like the other managed companions. `Sentinel.World` captures result
arrays locally, enforces the 4096-row cap on the captured arrays before
allocating any clone, and clones those captured arrays before validation
so the caller owns the returned copies and arrays. No native `Size`, offset, alignment or slot layout is claimed
for these three records. The reused base record is separate: the old
64-byte `EntitySnapshotV1` layout below is unchanged, and `EntityKindV1`
only gains `Object = 3` beside `None = 0`, `Ped = 1` and `Vehicle = 2`.

**`EntityStateV1` wraps the base snapshot plus explicit field
availability.** Its `Snapshot` field carries the identity pair, kind,
model, placement, heading and status shared with `EntitySnapshotV1`; the
remaining fields are observations only when the matching `EntityFieldsV1`
flag is advertised. Advertised on every kind: `RotationDegrees` (finite
XYZ degrees), copied nonnegative `Health` and `MaxHealth`, a positive
independently supplied host-issued `Handle` (`int`; never a pointer and
never cast from the generation/issuance pair), and the `Exists`, `IsDead`
and `IsPositionFrozen` booleans. Advertised only on Ped: `IsInVehicle`,
`Gender` (`PedGenderV1` `Unknown`/`Male`/`Female`), `IsHuman`, the 64-bit
`WeaponHash`, copied nonnegative `Armor`, and `RelatedVehicles` holding at
most one validated Vehicle snapshot. Advertised only on Vehicle:
`IsEngineRunning`, the `IsPlane`/`IsHelicopter`/`IsBike` class booleans
under the `VehicleClass` flag, `Occupants` holding validated Ped
snapshots, the service-defined `uint` `PrimaryColor`/`SecondaryColor` IDs
under the `Colors` flag (not RGB values guessed by the facade), and a
finite nonnegative `Speed` in service-defined units. Advertised only on
Object: `IsFragment`.

State validation is copied-value validation only. `Sentinel.World` captures
`RelatedVehicles` and `Occupants` locally and enforces the 4096-row cap on
those captured arrays before allocating any clone (over-cap is `BadState`;
the clone helper rechecks length defensively before allocating), so the
cap check and the clone use the same array references. The cloned snapshot
must echo the requested nonzero identity pair and pass the
`EntitySnapshotV1` Ok shape checks; unknown `EntityFieldsV1` bits, a wrong
version, a null result and a field advertised on the wrong kind are
malformed. Relation arrays are validated whether or not `CurrentVehicle`
or `Occupants` is advertised (non-null, within the cap, at most one
`RelatedVehicles` row, and every row an exact-kind validated Ok snapshot
with a unique nonzero reference that is neither the entity itself nor a
locally deleted reference); a malformed unadvertised relation shape is
therefore still `BadState`, not masked by scrubbing. Advertised-value
checks cover a finite rotation, nonnegative health, maximum health, armor
and speed, a positive `Handle`, and (only when the `Gender` flag is
present) a defined `PedGenderV1` value; disagreement between advertised
`IsInVehicle` and the presence of a current vehicle is also malformed. All
malformed cases above produce an empty failure state with `BadState`.
After a successful Ok state passes validation, every unadvertised field in
the cloned copy is scrubbed to its default (scalar and rotation fields
reset, relation arrays replaced with empty owned arrays, and an
unadvertised `Gender` reset to `Unknown` without having been validated),
so no unadvertised observation escapes. For a non-Ok snapshot, the
service's own status is preserved only for a clean empty failure state
(`Fields` = `None`, non-null empty relation arrays, and every scalar,
rotation, gender, class, color, speed and fragment field at its default);
a payload-bearing failure state, like a snapshot the validator reduces to
`BadState`, is `BadState` with no state payload reported. An invalid
reference is `InvalidArgument` before service contact, a locally deleted
reference is `StaleRequest`, a missing companion is `Unsupported`, and a
thrown companion call is `Fault`. At the `Rage` layer an absent field flag
on an otherwise Ok state throws `Unsupported` even when the scrubbed stored
field is zero, a wrapper/snapshot kind mismatch or any other malformed
state throws `BadState`, and a stale generation, an entity from the wrong
originating `World`, or a deleted entity throws `StaleRequest`. No state
read falls back to spawn submission metadata, cached state or cached
pointers.

**`EntityQueryV1` is the bounded copied query result.** It carries
`Version`, a `NativeCallStatus Status` and an owned copied
`EntitySnapshotV1[] Entities` array; `EntityQueryV1.MaximumEntities` is
4096. `GetEntities` treats `None` as all kinds and otherwise returns only
rows of the exact requested kind (an unknown kind is `InvalidArgument`
before service contact). `GetPlayerEntities` returns at most one Ped row
and at most one Vehicle row, with unique identities and no Object rows; an
Ok empty result means there is no player and is not an error, while a
vehicle-only result is malformed because the player query must contain a
ped. Validation
captures the `Entities` array locally and enforces the 4096-row cap before
allocating any clone, clones that captured array, requires version 1 and a
known status, requires every failure to carry an empty `Entities` array (a
payload-bearing failure is `BadState`), and requires every Ok row to be a
validated Ok snapshot with a nonzero unique reference of the expected kind. A null result, wrong
version, unknown status or more than 4096 rows is `BadState`; a missing
companion is `Unsupported` with an empty array, a thrown companion call is
`Fault`, and a locally deleted row makes the query `BadState`. At the
`Rage` layer query failures throw `NativeCallException` with the precise
status, an Ok empty result becomes a typed empty array for the
`GetAll*`/`Occupants` members, and wrappers created from query or relation
snapshots have `SpawnSnapshot = null` because nothing was submitted
through the spawn API for them.

**`EntityMutationV1` is one synchronous mutation.** It carries `Version`,
the `EntityGeneration`/`EntityIssuance` pair, a `Kind`
(`EntityMutationKindV1`), and the payload fields `Vector`
(`WorldPositionV1`), `Integer`, `ModelKey` and `Boolean`. The facade binds
the mutation to the supplied `EntityRef` (version 1 and the same identity
pair, otherwise `InvalidArgument`) and normalizes fields the selected
operation does not use to zero in the copy sent to the service:

| Kind | Payload used | Payload rules |
|---|---|---|
| `SetPosition` | `Vector` | finite XYZ coordinates |
| `SetRotation` | `Vector` | finite XYZ degrees |
| `SetHealth` | `Integer` | nonnegative |
| `SetModel` | `ModelKey` | nonzero, full 64 bits |
| `TaskWander` | none | no payload and no duration |
| `TaskStandStill` | `Integer` | nonnegative milliseconds; the service owns expiry, there is no managed timer |
| `Kill` | none | no payload |
| `SetEngineRunning` | `Boolean` | running flag |
| `SetPhysicsActive` | `Boolean` | physics-active flag |

An unknown kind or an invalid payload is `InvalidArgument` before service
contact; a deleted reference is `StaleRequest`; a missing companion is
`Unsupported`; an unknown returned status is `BadState`; and a thrown
companion call is `Fault`. The returned status is final for the synchronous
call: there is no Poll/Cancel surface and no automatic retry. `Ok` from a
synthetic service means only that the synthetic service confirmed the
mutation. `Fault` and `TimedOut` are uncertain (the mutation may have
started), and because this status-returning API has no `MayHaveStarted`
output, non-execution must not be inferred from the failure status alone.

**`Rage` query mapping.** `World.GetAllPeds`/`GetAllVehicles`/`GetAllObjects`
wrap the exact-kind query rows as typed `Ped[]`/`Vehicle[]`/`Object[]`.
`GetPedNear`/`GetVehicleNear`/`GetEntityNear` return the closest row
within the inclusive radius (ties keep the earlier service-order row), and
`GetClosestPed`/`GetClosestVehicle` return the closest row over all finite
validated positions with no public radius limit; no matching row is a
successful `null` for all five. A non-finite query position, or a NaN,
negative or infinite near radius, throws `InvalidArgument`.
`GetPlayerPed`/`GetPlayerVehicle` select the matching-kind row of the
player query and `World.Player` is an alias of the player-ped lookup; an
Ok empty player query is a successful `null`, while a vehicle-only Ok
result is rejected as `BadState` because the player query must contain a
ped. `Rage.Game.Player` is a separate, pre-existing `Player` class that
remains Unsupported and is not changed by `World.Player`. State reads
(`Entity.Rotation`, `Health`, `MaxHealth`, `Handle`, `Exists()`, `IsDead`,
`IsInVehicle`, `CurrentVehicle`, `IsPositionFrozen`, the Ped and Vehicle
scalar members, `Occupants`, the color IDs, `Speed` and
`Object.IsFragment`) gate on their single advertised flag as described
above, and mutation members (`SetPosition`, `SetRotation`, `SetHealth`,
`SetModel`, `Ped.TaskWander`, `Ped.TaskStandStill`, `Ped.Kill`,
`Vehicle.SetEngineRunning` and `Object.SetPhysicsActive`) map to the
mutation kinds above without invoking spawn metadata.

**Proxies and the resident host.** `ChildWorldServiceProxy` forwards the
optional companion under the same guarded child-lifetime admission
(`TryBeginWorld`/`EndWorld`) as the other world companions: when the
underlying bound service implements `IEntityWorldServiceV1` the call is
forwarded, a missing companion returns `Unsupported`, a malformed envelope
or unknown status becomes `BadState`, and a thrown call becomes `Fault`.
The resident `WorldServiceProxy` implements the interface explicitly but
holds no underlying world service to delegate to and its
`IAsyncSpawnBackend` has no entity observation or mutation surface. Its
optional-operation stubs preserve owner admission rather than returning
`Unsupported` unconditionally: a zero identity word, an unknown query
kind, or a mutation with a wrong version or undefined kind is
`InvalidArgument` (queries without an identity have no generation to
check); a nonzero entity generation other than the owner generation is
`StaleRequest`; a closed or closing generation is `BadState`, an active
backend operation is `NotReady`, and a faulted backend is `Fault`. Only a
valid admitted operation then returns `Unsupported` (an empty failure
state/query for reads, or an `Unsupported` mutation status). It is not a
live title service, and no game/title proof follows from any synthetic Ok
above.

### Copied world records

These world records are bootstrap-to-plugin copied managed records. The
implemented native tail uses its separate 360/24/104-byte call/receipt/completion
records below; WorldRequestV1 is not a Rust callback wire record. All managed
world records are serializable.
WorldPositionV1 is 12 bytes, pack/alignment 4,
with f32 X/Y/Z at 0/4/8. ModelReadinessV1 is 24 bytes, pack/alignment 8:
u32 Size=24 at 0, u32 Version=1 at 4, u64 ModelKey at 8, u32 Ready at 16
(only 0 or 1), i32 Status at 20. Readiness is a non-owning snapshot, and an
error must return Ready=0. It does not reserve a resource or guarantee future
readiness.

EntitySnapshotV1 is 64 bytes, pack/alignment 8: u32 Size=64 at 0, u32 Version=1
at 4, u64 EntityGeneration at 8, u64 EntityIssuance at 16, i32 Status at 24,
u32 Kind at 28, u64 ModelKey at 32, f32 Position.X/Y/Z at 40/44/48, f32
HeadingDegrees at 52, u32 Reserved=0 at 56 (followed by four bytes of
alignment padding). A successful snapshot echoes both nonzero identity words,
uses Ped, Vehicle or Object kind, and contains a nonzero model key and finite placement
values. An error snapshot carries no entity payload. This 64-byte
`EntitySnapshotV1` layout is unchanged by the entity-world companion above;
only the `Object = 3` kind value is added.

WorldRequestV1 is 64 bytes, pack/alignment 8:

| Offset | Field | Wire type |
|---:|---|---|
| 0 | Size=64 | u32 |
| 4 | Version=1 | u32 |
| 8 | RequestId | u64 |
| 16 | OwnerGeneration | u64 |
| 24 | State | u32 |
| 28 | Status | i32 |
| 32 | ModelKey | u64 |
| 40 | EntityGeneration | u64 |
| 48 | EntityIssuance | u64 |
| 56 | Flags | u32 |
| 60 | Reserved=0 | u32 |

Flags bit 0 (MayHaveStarted=1) records that processing may have entered an
effectful operation; other bits are zero. Once set it cannot clear for that
request. A malformed service response becomes Failed/BadState, with no entity
payload and a conservative MayHaveStarted indication when a service was
contacted. The facade validates record headers, known statuses/states, model,
identity continuity, reserved bits and Ready payload shape. These checks do
not replace the backend's ownership, entity kind/model/lifetime validation.

RequestState and RequestStateV1 have identical stable u32 values:

| Value | State | Meaning |
|---:|---|---|
| 0 | Requested | Accepted, host-issued identity exists, work has not started. |
| 1 | Pending | Accepted work is in progress. |
| 2 | Ready | Model readiness or completed, validated spawn result. |
| 3 | Failed | Rejection or terminal operation fault. |
| 4 | TimedOut | Caller deadline passed; host may still owe completion/cleanup. |
| 5 | Cancelled | Caller cancellation accepted; host may still owe completion/cleanup. |

Requested/Pending/Ready carry Ok=0. Failed carries a known negative status;
TimedOut carries -10 and Cancelled carries -11. Accepted requests have nonzero
RequestId and OwnerGeneration; immediate rejection has both zero. A returned
failure after acceptance may retain both IDs. Requested has MayHaveStarted=0.
A Pending request cannot regress to Requested. Terminal request states do not
change; Poll/Cancel on a public terminal request return its cached state
without a service call. The service must also make terminal results idempotent.
The invalid all-zero struct is rejected by its missing size/version, despite
Requested having numeric value zero.

Only Ready spawn snapshots contain nonzero entity words, both required.
All other snapshots carry zero entity words, and TryGetEntity returns false
with EntityRef.Empty. The words are a host generation and issuance identity,
never the engine's GUID or a raw pool reference. EntityRef remains a 16-byte
opaque value with no public numeric constructor or word/address accessors.
IsValid means locally nonempty, not that the entity remains alive or owned.
Keeping/copying the reference does not retain the entity. The backend must
validate session, exact build, plugin generation, issuance, kind and incarnation
at every use and before publishing Ready.

Cancellation/timeout never imply that an admitted effect was prevented or
rolled back. Caller-terminal and host-quiescent are separate conditions;
MayHaveStarted=false on a verified terminal cancellation/timeout means no start
occurred, while true forbids that inference. Never retry automatically. The
host owns model holds, task retention, creation completion, entity ownership
and cleanup on success, failure, timeout, cancellation and unload. A copied
terminal snapshot cannot release those obligations. Spawn admission still
requires independently qualified despawn/cleanup and authenticated
activation/TLS/context proof; the accompanying synthetic implementation provides
none of those live capabilities.

## Implemented synthetic host-backed spawn transport

This section describes the accompanying implementation commit on `rph6-phase0`
(SHA assigned at integration), based on `ddd5044` after the `f75fcd2` D1/D2
evidence. Current accepted command results and historical counts are recorded in
[`verification.md`](verification.md). The implementation uses Rust for the host
and C# for the managed boundary; no Python pipeline or batch throughput applies.

### Optional append-only HostApiV2

The unchanged Windows x64 HostApiV1 prefix is laid out as follows. In particular,
offset 120 is the `drain_native_invokes` function pointer, not a reserved field.

| Offset | HostApiV1 field | Wire type |
|---:|---|---|
| 0 | version | u32 |
| 4 | prefix_size | u32 |
| 8 | log | function pointer |
| 16 | ctx | pointer |
| 24 | title_base | usize |
| 32 | title_path_ptr | pointer to UTF-16 |
| 40 | title_path_len | usize |
| 48 | original_hash | 32 bytes |
| 80 | native_call_readonly | optional function pointer |
| 88 | register_command | optional function pointer |
| 96 | unregister_command | optional function pointer |
| 104 | execute_command | optional function pointer |
| 112 | invoke_native | optional function pointer |
| 120 | drain_native_invokes | optional function pointer |

HostApiV2 is 168 bytes, alignment 8, with the complete unchanged 128-byte
HostApiV1 at offset 0. The V1 ABI version remains 1. A host offering the tail
advertises `v1.prefix_size=168`, `native_version=1` and `native_size=168`.
Consumers require advertised prefix and native size of at least 168, version 1,
a non-null native context, and all three callbacks. A 128-byte V1 host remains
usable and is never read beyond its advertised prefix; it does not supply this
optional service. Bootstrap selects an unsupported World backend without a
valid native tail.

| Offset | HostApiV2 field | Wire type |
|---:|---|---|
| 0 | v1 | HostApiV1, 128 bytes |
| 128 | native_version | u32, 1 |
| 132 | native_size | u32, at least 168 |
| 136 | native_ctx | host-owned context pointer |
| 144 | call_native | callback pointer |
| 152 | poll_native | callback pointer |
| 160 | cancel_native | callback pointer |

These host-owned callback/context pointers are bootstrap transport state and are
never plugin-supplied slot data. Their backing storage and code must outlive
every use. Captured managed delegates are rooted; capture does not extend native
storage lifetime or make arbitrary pointers safe.

The callbacks use `extern "system"`/stdcall and return i32 status. Call takes
the native context, a 360-byte NativeCallV1 input/output buffer and a 24-byte
NativeRequestIdV1 output buffer. Poll and Cancel take the same context, a copied
receipt input and a 104-byte NativeCompletionV1 output buffer. Each record has
its own exact size/version header; the native boundary validates headers before
payload access and copies data into host-owned storage. No public plugin API
exposes these transport pointers.

NativeRequestIdV1 is 24 bytes, alignment 8, version 1:

| Offset | Field | Wire type |
|---:|---|---|
| 0 | Size=24 | u32 |
| 4 | Version=1 | u32 |
| 8 | OwnerGeneration | u64 |
| 16 | RequestId | u64 |

Both IDs are nonzero for an issued receipt; zero IDs initialize an output
buffer and do not identify work. The host checks the complete pair against its
bound owner/session. The backend keeps the native receipt owner distinct from
the managed generation, validates continuity, and publishes only managed World
identities to the plugin.

NativeCompletionV1 is 104 bytes, alignment 8, version 1:

| Offset | Field | Wire type |
|---:|---|---|
| 0 | Size=104 | u32 |
| 4 | Version=1 | u32 |
| 8 | OwnerGeneration | u64 |
| 16 | RequestId | u64 |
| 24 | State | u32, RequestState values 0..5 |
| 28 | Status | i32, NativeCallStatus |
| 32 | Flags | u32, Started bit 0 only |
| 36 | ReturnCount | u32, at most 8 |
| 40 | Returns | 8 inline u64 slots, 64 bytes |

An accepted async creator returns NotReady (-18), a nonzero receipt, unchanged
call return canaries and Started=0. NotReady with zero receipt IDs is a
pre-admission rejection, not accepted work. Requested/Pending completion records
carry Status=Ok while the callback returns NotReady; Ready carries Status=Ok and
the callback returns Ok. Ready publishes only the declared slots and zeroes the
rest. Every other callback result preserves the caller's return canaries and
publishes no result payload. The backend initializes its completion slots to
zero before polling and validates identity, state/status transitions, flags,
return counts and unused slots before accepting a snapshot.

In the synthetic creator schema, a Ready result has one nonzero host-issued
entity issuance in return slot 0, bound to the receipt owner. It is never a task
pointer. The backend maps it into an opaque managed EntityRef after validation
and synthetic placement. This fixture interpretation does not qualify a title
creator's one-slot task return.

### Optional append-only HostApiV3 console tail

`HostApiV3` is 208 bytes, alignment 8, with the complete unchanged
HostApiV2 (168 bytes, itself starting with the unchanged 128-byte
HostApiV1) at offset 0. The V1 ABI version remains 1.
`sentinel-plugin-abi` defines it in `managed_console`
(`HostApiV3`, `host_api_v3_prefix()`, `read_host_api_v3`); the managed
mirror is `HostConsoleCallbacks` in the bootstrap. A host offering the
tail advertises `v1.prefix_size=208`, `console_version=1` and
`console_size=208`. Consumers require an advertised prefix of at least
208 before reading any console-tail byte, so a 128-byte V1 host and a
168-byte V2 host are never read beyond their tables and simply have no
console service. Capture is independent of the native tail: a console
host with empty native callbacks still captures, and a native host with
no console tail still captures its native service. `console_ctx` is
passed through verbatim and may be null, because the console service is
a process-global host queue rather than per-owner work.

| Offset | HostApiV3 field | Wire type |
|---:|---|---|
| 0 | v2 | HostApiV2, 168 bytes |
| 168 | console_version | u32, 1 |
| 172 | console_size | u32, at least 208 |
| 176 | console_ctx | host-owned context pointer or null |
| 184 | console_print | callback pointer |
| 192 | console_is_open | callback pointer |
| 200 | console_request_open | callback pointer |

The callbacks use `extern "system"`/stdcall and return stable host
status codes (numerically the `NativeCallStatus`/`HOST_STATUS_*`
values):

- `console_print(ctx, msg_ptr, msg_len)`: queues one bounded output
  chunk (multiline accepted; the bounded console rendering splits
  lines). The managed bootstrap enforces the same scalar-aligned
  4096-byte UTF-8 bound as the log sink (null is an empty line; an
  unpaired surrogate anywhere is `InvalidArgument` without a callback).
  The production callback revalidates UTF-8 and length, then copies the
  text into the shared bounded queue (128 entries / 64 KiB retained;
  `sentinel-plugin-host::commands::console_io`). Eviction removes the
  first Print only, and a new open/close request coalesces away any
  earlier queued one, so a Print flood cannot evict the latest queued
  open/close. Print acceptance never opens the console.
- `console_is_open(ctx, out_is_open)`: on Ok writes exactly 0 or 1, the
  real published state owned by the host UI thread. On any other status
  nothing is published.
- `console_request_open(ctx, open)`: `open` is exactly 0 or 1 (anything
  else is `InvalidArgument`). On Ok the request was accepted into the
  thread-safe queue for the host UI thread; it is not yet applied, so
  `IsOpen` does not change synchronously. A queue refusal is `BadState`
  and proves nothing was queued.

The managed service in `Sentinel.Managed.Contract` is:

```csharp
public interface IConsoleServiceV1
{
    NativeCallStatus Print(string message);
    NativeCallStatus GetIsOpen(out bool isOpen);
    NativeCallStatus RequestOpen(bool open);
}
```

Both context types keep every previous constructor and add a five-argument
overload carrying `IConsoleServiceV1 consoleService` (null from every older
constructor), exposed as `PluginContextV1.ConsoleService` /
`PluginContext.ConsoleService`. The bootstrap binds it per generation like
the world service (`ConfigureConsole` on `IChildLoaderV1`, then
`ChildConsoleServiceProxy` admission in the child, then the default-domain
`ConsoleServiceProxy`); in-flight console calls drain during unload like
ticks/log/world calls, with the same cleanup-thread teardown exception as
the log sink. Unlike the native world backend there is no per-generation
owner latch or close phase: the queue is process-global, as is the rooted
log sink.

`Rage.Console.Print` writes once to the bound log sink first, preserving
the pre-service log behavior unconditionally (including null forwarding
to the log and unretried sink exceptions; after a sink fault the console
leg is not attempted), and then forwards once to this service when
present. A service status of `Unsupported` is the absent-tail signal
from the child wrapper and is log-only output; any other non-Ok status
throws after the log leg (`Fault` reports `MayHaveStarted=true`), and unknown
status values become `BadState`. `Rage.Console.IsOpen` returns the
service's published state and is `Unsupported` without a service.
`Rage.Console.Open()`/`Close()` queue through `RequestOpen` and are
`Unsupported` without a service. The production Sentinel host publishes
this tail from `sentinel-plugin-host::managed` (the V1 prefix and its
validators are unchanged; its native tail stays empty); the standalone
dotnet-host runner publishes it only through its explicit synthetic
fixture (`MockHost::with_console`), and its default table remains
128-byte V1 with the console service absent.

### Optional append-only HostApiV5 facade-services tail

`HostApiV5` is 288 bytes, alignment 8, with the complete unchanged
264-byte `HostApiV4` (in turn V3 208, V2 168, V1 128) at offset 0. The V1
ABI version remains 1; existing tail sizes are unchanged
(`native_size` 168, `console_size` 208, `world_size` 264) and only the V1
`prefix_size` advertises 288 when the tail is published.
`sentinel-plugin-abi` defines it in module `facade` (`HostApiV5`,
`host_api_v5_prefix()`, `read_host_api_v5`); the managed mirror is
`HostFacadeCallbacks` in the bootstrap. Publication is opt-in at the host
application layer only: `SENTINEL_FACADE_SERVICES` default off, enabled
only by the literal value `1` (unset/`0` preserve the historical V3/V4
publication; any other value is a configuration error in the Sentinel
app). The ABI crate itself never reads the environment. When the world
tail is absent the publisher still fills the inert V4 block (valid world
version/size, null context, no world callbacks) so the facade tail remains
at its fixed offsets, and capture is independent of the native, console
and world callbacks: a usable world tail needs no facade tail and vice
versa.

| Offset | HostApiV5 field | Wire type |
|---:|---|---|
| 0 | v4 | HostApiV4, 264 bytes |
| 264 | facade_version | u32, exactly 1 |
| 268 | facade_size | u32, at least 288 |
| 272 | facade_ctx | host-owned context pointer or null |
| 280 | facade_call | generic callback pointer, required |

Readers require an advertised prefix of at least 288 before reading any
facade-tail byte, so V1–V4 hosts are rejected without touching offsets
264..288. Version must be exactly 1 and `facade_size` at least 288 (a
larger advertised table stays acceptable); the callback must be present;
the context may be null for a stateless host. The managed
`HostFacadeCallbacks.TryCapture` mirrors this gate, roots the delegate for
its lifetime, and serializes native invocations on one gate.

The single generic callback transports every operation:

```csharp
// int(ctx, uint operation, ulong* words, uint wordCount,
//     const u8* payload, uint payloadLength), returning a raw
// NativeCallStatus numeric. Windows x64 "system"/Winapi.
```

`words` always addresses exactly 16 initialized `u64` slots on entry and
exit (`FACADE_WORD_COUNT_V1`); `f32` geometry travels as one IEEE bit
pattern in the low 32 bits of a word. The payload is borrowed only for
the call, may be null only at length 0, and is refused above 65536 bytes
(`FACADE_MAX_PAYLOAD_BYTES_V1`; the managed proxy refuses oversize locally
with `InvalidArgument` before admission). On any non-`Ok` status the host
does not publish output words and the caller's buffer is preserved;
callers must still gate interpretation on `Ok` and validate the raw status
with `NativeCallStatusInfo.IsKnown` before reading any result word.
Unknown operation codes are rejected. No native pointer, callback or
script context crosses to plugins; the managed transport
(`IFacadeNativeCallbackV1`, default-domain `ResidentFacadeCallbackProxy`)
copies the 16 words in and out itself.

| Op | Name | Inputs | Outputs |
|---:|---|---|---|
| 1 | Focus | — | `words[0]`: 0 unavailable, 1 unfocused, 2 focused |
| 2 | Key | `words[0]`: virtual key 1..254 | `words[1]`: down 0/1; `words[2]`: tick |
| 3 | Control | `words[0]`: group; `words[1]`: control id; `words[15]`: owner token (zero refuses `NotReady`) | `words[2]`: raw sampled f32 bits (reported even while disabled); `words[3]`: owner's disabled flag 0/1; `words[4]`: tick |
| 4 | Disable | `words[0]`: group; `words[1]`: control id; `words[2]`: disabled 0/1; `words[15]`: owner token (zero refuses `NotReady`) | — |
| 5 | Tick | — | `words[0]`: current observation tick |
| 10 | Enqueue | `words[0]`: kind 1 text / 2 rectangle / 3 line / 4 marker; `words[1..9]`: eight f32 args (text `[x, y, clipX, clipY, clipWidth, clipHeight, hasClip, 0]` with `hasClip` exactly 0.0/1.0; rectangle `[x, y, width, height, 0, 0, 0, 0]`; line `[x1, y1, x2, y2, thickness, 0, 0, 0]`; marker `[x, y, diameter, 0, 0, 0, 0, 0]`; unused slots and non-text font-size word exactly zero); `words[9]`: raw ARGB; `words[10]`: font-size bits (text only); `words[15]`: owner token; text payload is UTF-8 `fontName + '\n' + text` | — |
| 11 | Resolution | — | `words[0]`: width; `words[1]`: height |
| 12 | WorldToScreen | `words[0..3]`: world x/y/z f32 bits | `words[3]`: screen x bits; `words[4]`: screen y bits |
| 20 | CheckpointUpsert | `words[0]`: registry id; `words[1..4]`: position bits; `words[4]`: radius bits (finite, `(0, 10000]`); `words[5]`: ARGB (resident alpha gate: the managed wrapper rejects alpha ≠ 255 with `Unsupported` / `ResidentAlphaUnsupportedReason` — including null-transport mode — before sending, rolling back the local registry with zero op 20 traffic); `words[6..9]`: direction bits (finite, non-zero); `words[15]`: owner token | — |
| 21 | CheckpointDelete | `words[0]`: registry id; `words[15]`: owner token | — |
| 22 | CloseOwner | `words[15]`: owner token (managed transport also sets `words[0]`) | — |
| 23 | OpenOwner | `words[15]`: owner token to register (managed transport also sets `words[0]`) | — |

Ops 1, 2 and 5 carry no owner input at this ABI layer (the managed
per-generation transport still stamps `words[15]` on every proxied call
and the host ignores it there). Ops 3, 4, 10, 20 and 21 are owner-scoped:
the runtime keys input disables, the draw queue and checkpoint records by
owner token (`words[15]`), a zero token refuses with `NotReady`, and
unknown or closed owners refuse with `NotReady`.

Owner admission is explicit. The default-domain bootstrap host sends
op 23 (`OpenOwner()`) directly on the captured callbacks before the
services are exposed to the plugin; it is best effort (a refused open does
not by itself fail the load — later operations report their own exact
status) and the runtime admits at most 128 owners, refusing a duplicate
or zero token. Op 22 (`CleanupOwnerAfterClose()`) is sent directly on the
captured callbacks only after generation admission has been closed; it is
best-effort and idempotent, its raw status is ignored, ordinary exceptions
are contained, and runtime close purges the owner's queued draws,
checkpoint records and per-owner disables, permanently invalidating the
token (closing an unknown owner is an infallible no-op answering `Ok`).
Ops 22 and 23 are denied with `InvalidArgument` through both public
transport entry points (`Invoke` and `InvokeCleanup`) and never reach the
host from plugin-facing code; only the default-domain bootstrap sends
them. `InvokeCleanup` additionally admits only op 21 and bypasses the
closed flag so unload cleanup can delete checkpoint records after
admission closed, still active-count tracked so unload drains.
`ResidentFacadeCallbackProxy.InvokeCore` always overwrites `words[15]`
with the generation candidate token, so a child-side reference can never
act for a foreign owner.

Runtime semantics behind the ops (full record:
`rph-integration/resident-services-2026-12-13.md`): one frozen input
snapshot per host present (`advance_frame`), effective-pad observation
before title suppression with per-owner disabled filtering at the title
copy only, facade control ids explicitly mapped to HLE GameInput pad bits
(not title numbers; physical aliases share one pad element), a 4096-entry
owner-keyed draw queue consumed at `overlay::prepare`/`record` after the
title copy and before host Present (virtual 1920×1080; at most 16,384
covered runs and 32 MiB packed upload per frame; resident enqueue rejects
alpha ≠ 255 with `Unsupported` — exact reason
`GraphicsServiceProxy.ResidentAlphaUnsupportedReason` — because the copy
seam has no blend stage, and rasterisation is opaque binary coverage
≥ 1/2 at exact RGB with no darkened AA fringe; named faces use whole-line
GDI `TextOutW`/`GetTextExtentPoint32W`/`GetTextFaceW` with substitution
drawing nothing and metrics approximating `TextRenderer` at 96 DPI; all
resident text requires a nonempty requested font name — null/empty is
`InvalidArgument` at Rage, proxy and native transport, LF/CR/NUL in the
font name is resident `InvalidArgument` before payload/op 10, and the
built-in glyph branch is only a direct-Rust `DrawCommand` CPU-test
fallback, not a plugin feature), a 128-record checkpoint registry
whose markers the runtime world producer renders only from the same-present
live camera snapshot captured on the upscaler dispatch path and published on
submit (GPU-filtered before pend by `camera_matches_dispatch`, mirroring
`View::of` — finite orthonormal tolerance 0.02, positive distinct near/far,
aspect in (0.1, 10) — plus viewport near/far and FOV matching the actual
dispatch `d.planes`/`d.fov` within relative tolerance 1e-3; consumed by the
UI flush via `camera.take()`; a valid observation is
copied to `query_camera_pending`, moved to `frozen_camera` by the next
`advance_frame` freeze which also clears the live camera, and a
`None`/invalid later observation does not erase a valid same-tick camera;
no camera → no marker, and `WorldToScreen` — which reads the just-presented
`frozen_camera`, stable through one host tick and removed by the next freeze
without a new camera — answers `Unsupported` with the exact reason
`"camera source is not proven; no world projection is available"`;
`ScreenToWorld` remains `Unsupported`), and `pending_host` player/frame
services (`NotReady` reads, `Unsupported` setters, exact `PendingHost`
reasons, no fabricated state). A Context7 lookup for the GDI text APIs
was attempted in this lane and returned monthly quota exceeded; no
Context7 documentation was verified, and the existing `font.rs` GDI
patterns were reused.

### Managed backend, clocks and retained cleanup

`ManagedNativeAsyncSpawnBackend` implements the internal async spawn interface
behind the generation-bound World service. It acquires a model once per accepted
operation, observes model readiness, submits a ped (ID 3) or vehicle (ID 5),
validates completion, performs synthetic placement and releases its model hold.
The Rust host retains a separate task model hold while creation remains active.
The synthetic schemas use copied model data and finite placement values, not
title descriptors or task objects. Create failure returns a typed failure;
synthetic delete/placement failures retain cleanup obligations.

The Rust host uses an explicit fixture clock advanced only by `advance`.
Poll/Cancel do not advance that clock or start a creator. Managed request
deadlines additionally use a monotonic Stopwatch clock from acceptance; polling
never extends them. The runner advances the native synthetic execution phase
between managed ticks. Neither clock authenticates a live title callback phase.

Cancellation/timeout may make the caller terminal before native work finishes.
Started work, task storage, model holds and late entity deletion remain owned by
the Rust host. A failed delete stays retained for host cleanup. Managed callback
exceptions or malformed records are treated conservatively as uncertain work.
No automatic caller retry follows a possibly started result.

Receipt completion has no quiescence field. After a native receipt has been
issued, managed Close remains NotReady and unload retains the generation until
the trusted host acknowledges owner cleanup. Ready/Failed/Cancelled/TimedOut
snapshots alone cannot discharge that obligation.

Inspect operation 5 is that explicit acknowledgement. The host must first close
managed admission, call native `close_owner`, advance pending native completion
and cleanup as needed, and verify `cleanup_complete` for the captured native
context. Only then may it call operation 5. The managed boundary additionally
requires no active managed calls, completed plugin cleanup, and a closing or
retained generation. It records the trusted assertion; it does not independently
query native cleanup, advance native time or prove live quiescence. A subsequent
unload retry can complete after this acknowledgement and the existing domain
unload/weak-reference checks.

All enabled copied-native handlers are behind explicit synthetic fixture injection.
The production copied-native service remains disabled. Production legacy native
entry points are disabled by the current host policy; their old candidate/RVA
metadata is not an enabled production allowlist. See the
[native system report](../rph-integration/native-system-2026-12-11.md) for the
current host policy and verified scope. The managed helpers grant no title authority,
and the V1 synthetic title marker is not substituted for the native service's
independent full build SHA-256. G3/G4/W2 remain open gates. VINet live closures,
native task ABI, live placement/deletion and authenticated activation/TLS/context
are unqualified. No game, GPU, shutdown, push or runtime-directory write was
part of this spawn verification/finalization.
## Explicit RVA synchronous reader service (2026-12-13)

The optional `INativeCallServiceV1` can transport an explicit reader selector
as `NativeCallV1.NativeId = 0x5256410000000000 | (uint)rva`, with unchanged
360-byte/version-1 layout, zero input flags/status/reserved, zero argument
slots, one return slot, and the existing bounded timeout. Only RVAs
`0x03E85810`, `0x03E857D0`, and `0x03E85700` are admitted by this service.
These selectors are separate from Sentinel operation IDs 1-9 and fixture IDs.
No public name/hash mapping is proven; hash and title-name lookup cannot
authorize calls. `Rage.Native.NativeFunction.Call` exposes the raw scalar as
`long`, `ulong`, or boxed `long`; other requested return types are rejected.

When HostApiV2 is absent the synchronous service is unavailable (`Unsupported`).
When explicitly enabled, the host validates the selector and exact signature,
but returns `NotReady`, with Started clear and return slots unchanged, until
an authenticated off-VEH tick/context permit exists. A recent owned-hit
observation does not issue that permit. The current production permit has no
constructor, so enabling the transport cannot enable title execution.

The synchronous HostApiV2 callback writes no asynchronous receipt. Poll/cancel
requests through this service cannot address internal queue IDs and return
`StaleRequest`. The bootstrap scalar proxy requires a zero-issued receipt,
validates the copied response, and never retries. Malformed responses or
callback exceptions are conservatively reported as possibly started faults.
Generation cleanup closes admission and drains child proxy calls before
unloading. The existing World receipt transport remains a separate contract.

Details and live limitations: `rph-integration/native-call-service-2026-12-13.md`.
