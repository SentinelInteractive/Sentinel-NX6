# Sentinel.Managed.Bootstrap

Default-domain resident bootstrap for the synthetic managed bridge
(BridgeV1 / HostApiV1, contract version 1). C# 5, .NET Framework 4.8,
x64. One plugin generation runs in a child AppDomain behind
`ChildLoader` (MarshalByRefObject); the plugin instance itself never
leaves the child domain.

## Entry and bridge publication

`Entry.Init(string)` (ExecuteInDefaultAppDomain compatible) parses the
hexadecimal BridgeV1 address, validates `Size >= 48` and
`Version == ContractInfo.Version`, then reads the `HostApi` pointer at
offset 40. A null HostApi is rejected: D2 always creates the mock
native table, and Init refuses to publish anything without it.

HostApiV1 capture (128-byte table):

| Offset | Content | Check |
|---|---|---|
| 0..7 | header words | one word is version 1, the other is a prefix size >= 128 |
| 8 | native log function pointer | must be non-null; rooted delegate |
| 16 | native log context pointer | copied verbatim |
| 48..79 | synthetic title identity hash | all 32 bytes must be `0x53` |

The `0x53` pattern is the synthetic D1/D2 title identity, deliberately
not any real title hash. Init publishes only Load/Advance/Unload/
Inspect into BridgeV1 (offsets 8/16/24/32); the HostApi field is an
input and is never overwritten. Boundary delegates are rooted in
static fields for the process lifetime. A second Init with the same
address is idempotent Ok; a different address is Rejected.

## Load (all checks before plugin execution)

Request: six UTF-8 lines (absolute plugin path, exact entry type,
plugin SHA256 hex, contract SHA256 hex, `sentinel-synthetic-v1`,
mode). Default domain rejects, before any AppDomain exists: bad
framing/UTF-8, wrong line count, relative path, non-hex hashes,
contract version mismatch, synthetic title-hash mismatch (at Init),
unknown mode, file-hash mismatch for plugin and for the contract
assembly file (`ContractInfo` assembly location).

Child domain `ChildLoader.Initialize` then rejects before
`Activator.CreateInstance`:

- plugin assembly fails `Assembly.LoadFrom`;
- any direct plugin reference outside the exact allowlist
  {mscorlib, System, System.Core, netstandard, Sentinel.PluginApi,
  Sentinel.Managed.Contract} ("undeclared dependency");
- contract not referenced directly or one hop via Sentinel.PluginApi;
- contract identity/location bound in the child differs from the
  hash-validated default-domain contract;
- entry type missing, abstract, not `IManagedProgramV1`, or without a
  public parameterless constructor.

Only then: instantiate, deliver `OnLoad` with marshal-by-ref log and
native-read-only proxies. A throwing OnLoad fails the load (Fault) and
the child domain is discarded.

## Log routing

`ILogSinkV1.Write` records a bounded local copy, then routes valid
text to the rooted HostApi native log function (cdecl
`fn(ctx, *const u8, len)`; length passed full-width on x64, buffer
copied unmanaged and NUL-terminated). Encoding is strict
`UTF8Encoding(false, true)`; malformed UTF-16 (lone surrogates) is
contained locally and never reaches native code or throws into the
plugin. Oversized writes are truncated to a valid UTF-8 prefix of at
most 4096 bytes. Null is an empty write. The native delegate is held
as the base `Delegate` type so a host thunk created from another
delegate type with the same signature still works via DynamicInvoke.

## Advance, admission, ticks

Admission check + active increment are atomic under the session gate.
Unknown/unloaded token: StaleToken (3). Admission closed: Rejected
(2). The contract tick is dispatched in the child under an active
counter; attempts increment before the plugin call. Plugin exceptions
become `StepResultV1(Status.Fault=1, attempts)` in the loader (the
contract 2-arg constructor; `Size` is included automatically by the
contract type - the separate native DTO is `NativeStepResultV1`).
Plugin step statuses pass through verbatim into the native
StepResultV1, including Completed=7 (distinct from Unloaded=5, which
only the Unload boundary returns). Boundary return: Ok for normally
returned steps (including Completed), Fault for Fault steps,
Rejected for Rejected steps.

## Unload

`timeoutMs == 0` means 5000 ms; values are capped at 600000 ms. The
unload runs on a background worker (`UnloadAttempt` per try, so
retries never overwrite a waiter's result):

1. Close admission (default and child).
2. Child drains active ticks, then invokes `OnUnload` exactly once
   (started flag under the loader gate; concurrent/retry callers wait
   for the outcome). Drain timeout returns RetainedClosed (4) with
   cleanup not yet attempted - retry after releasing a blocked tick
   (Inspect 2) finishes the unload.
3. `AppDomain.Unload` - its success is the primary teardown proof.
4. A separate NoInlining helper clears the tombstone's strong
   references (loader proxy and AppDomain), then a separate
   NoInlining weak helper observes both weak targets for at most
   eight GC cycles inside the remaining budget. This is
   corroborating evidence; if either target remains alive when the
   bounded window ends, the token stays `RetainedClosed` and a later
   unload retry observes again. `Unloaded` requires both targets dead.

Results: Unloaded (5) on clean teardown; CleanupFault (6) if OnUnload
threw - returned after the domain is reclaimed and sticky on retries,
with cleanup never repeated; RetainedClosed (4) on drain timeout or
AppDomain.Unload failure (retryable); StaleToken (3) for unknown
tokens. Already-unloaded tokens return their terminal result
idempotently.

## Inspect (passive, no forced GC)

0 = active tick count (default-domain guard count);
1 = weak alive (AppDomain wrapper or loader proxy; 0 = dead);
2 = release blocked fixture tick (entry type public static
`Release()`, invoked in the child);
3 = fixture tick count (bootstrap-counted OnTick attempts, including
throwing calls);
4 = cleanup attempt count (0 or 1). Unknown token: StaleToken.
Unknown operation: Rejected.

## Session tombstones

Token records stay in the default-domain registry after unload
holding only weak references, so Inspect keeps answering for dead
generations instead of collapsing to StaleToken.

## Known assumptions / gaps

- Contract surface used: `ContractInfo.Version`,
  `TickV1(ulong, double, uint)` with Index/DeltaSeconds/Flags,
  `StepResultV1(int, ulong)` with Status/TickCount (Size automatic),
  `PluginContextV1(ILogSinkV1, INativeReadOnlyV1)`,
  `ILogSinkV1.Write(string)`, `INativeReadOnlyV1`
  Time/FrameCount/FrameTime properties. Plugin step statuses reuse
  the boundary status space (yield Ok=0, Fault=1, Completed=7).
- `Game` synthetic values derive from loader tick counters until the
  mock/host getters are wired behind the same interface.
- Load requests are exactly six lines; mode is validated and passed
  to the loader (best-effort static `Mode` set on the entry type);
  fixture scenario behaviour itself is driven by Tick.Flags.
- Dependency inspection uses load-context `Assembly.LoadFrom` inside
  the isolated child domain (not ReflectionOnlyLoad), because the
  entry assignability check against `IManagedProgramV1` requires
  load-context types. No plugin code executes before the checks:
  assembly load and reference reads only.
- A plugin that spawns its own threads or blocks OnUnload forever
  can keep a generation retained; RetainedClosed is reported and the
  process stays usable. TryCleanup/Unload attempts remain bounded
  on the caller side.
- Native log signature assumption: `extern "C" fn(ctx, *const u8,
  len)` with the length in the third integer argument register.
