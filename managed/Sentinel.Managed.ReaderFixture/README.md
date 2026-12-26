# Sentinel.Managed.ReaderFixture: bounded reader retries

A separate `net48` plugin assembly that makes bounded direct
native-service calls and logs the outcome. It instruments the
explicit-RVA reader route end-to-end (plugin folder → child AppDomain →
bound `INativeCallServiceV1` through the existing
`PluginContext.Native.Call(NativeCallV1)`) without changing any shared
assembly. This revision is fixture-only: it adds no production API,
service, or host change.

## Behaviour

- Entry type: `Sentinel.Managed.ReaderFixture.ReaderFixturePlugin`
  (`Rage.Plugin`, public parameterless constructor).
- `OnLoad` only stores the context, records the monotonic budget origin
  for the 180000 ms budget, and logs load metadata. It never calls the
  service.
- The first attempt is made **immediately on the first `OnTick`**. It
  does not wait for a capture notification. With its explicit 60000 ms
  timeout, that first attempt is intended to span Run A's first capture
  at 47.5 seconds.
- Each attempt calls the existing
  `PluginContext.Native.Call(NativeCallV1)` directly with the exact
  tagged selector `0x5256410003E85810` (RVA `0x03E85810` under the
  tagged prefix `0x5256410000000000`), zero arguments, and one return.
  That is the only selector this fixture ever calls. There is no hash,
  name, world, or `GameFiber` call anywhere in the assembly.
- The explicit timeout for an attempt is 60000 ms, clipped to the
  remaining part of the 180000 ms monotonic budget measured from
  `OnLoad`. No attempt starts after that budget is exhausted.
- At most three attempts are made. Before a second or third attempt,
  at least 1000 ms must have elapsed since the previous attempt
  completed.
- A further attempt is made **only** when the returned status is
  `NotReady` or `TimedOut` **and** `StartedFlag` is false.
- Attempts stop permanently on the first of: an `Ok` result, any
  possibly-started result (`StartedFlag` set), any generic exception
  escaping the call, any other (permanent) status, the third attempt,
  or exhaustion of the 180000 ms budget. A thrown call is treated as
  possibly started and is never retried.
- Every tick returns `YieldNextTick`, including attempt ticks,
  cooldown ticks, heartbeat ticks, and ticks after the attempts have
  stopped terminally. The fixture does not end tick delivery by
  returning `Completed`.
- Heartbeat/progress logging occurs on the first delivered tick, every
  120 delivered ticks, on each attempt, and when attempts stop
  terminally.
- `OnUnload` logs the final outcome once and never calls the service.

The call is made directly from `OnTick`, and only from `OnTick`. This
fixture makes no thread or affinity claim of its own; it simply calls
from the `OnTick` callback it is given. No `GameFiber` is used anywhere
in the assembly.

## Log lines

All lines go to the bound `ILogSinkV1` (host log) through
`PluginContext.Log`.

A successful attempt emits `reader-fixture attempt` with `attempt=1`,
`status=Ok`, `status_code=0`, `may_have_started=True`, `raw` and `raw_hex`.
It is followed by `reader-fixture terminal` with `reason=success`.
Subsequent delivered ticks emit `reader-fixture heartbeat` at counts
120, 240, and so on, with `terminal=True` and `outcome=ok`. A failed
attempt emits `raw=unavailable`; an unknown service exception also uses
`status_code=unavailable`.

Logs are expected to carry, as applicable:

- Load: contract version, RVA, and tagged selector/native ID.
- Each attempt: tick index and delivered tick count, attempt number
  and attempts so far, RVA and tagged selector, the explicit timeout
  used for that attempt, returned status (name and/or code),
  `StartedFlag`/may-have-started indication, and on `Ok`, the raw
  return value and its hexadecimal form.
- A thrown call: the fact that the call threw, with started state
  treated as unknown/possibly started; no retry follows.
- Heartbeat: tick index and delivered tick count, attempts so far,
  and current outcome/terminal state (with terminal reason when
  terminal).
- Unload: delivered ticks, cleanup count, attempts made, and final
  outcome/terminal reason.

### `global_match` and host evidence

The plugin performs **no arbitrary global access** and holds no title
pointer. `PluginContextV1` exposes no host-supplied copy of the global
dword behind RVA `0x03E85810`, so on the production path the fixture
logs `global_match=unavailable` for its call outcome. It never claims
the raw return matches the underlying global. The host owns the global
evidence and comparison (host `global_before`/`global_after`/
  `global_matches`); the fixture does not manufacture that evidence.

## Placement

For A2 staging, copy the four shared assemblies beside `sentinel.exe`
from `D:\GTA6\lanes\veh-debug\managed\bin`:

- `Sentinel.Managed.Bootstrap.dll`
- `Sentinel.Managed.Contract.dll`
- `Sentinel.PluginApi.dll`
- `Sentinel.Rage.dll`

Do **not** copy those shared assemblies into the plugin directory.

The plugin directory (`SENTINEL_PLUGIN_DIR`, absolute, or relative to
the directory beside `sentinel.exe`) contains **only** the fixture
assembly and its sidecar:

```text
<SENTINEL_PLUGIN_DIR>\
  Sentinel.Managed.ReaderFixture.dll
  Sentinel.Managed.ReaderFixture.entry
```

Copy `Sentinel.Managed.ReaderFixture.dll` from
`D:\GTA6\lanes\veh-debug\managed\bin`, and copy the `.entry` sidecar
from the source tree at
`D:\GTA6\lanes\veh-debug\managed\Sentinel.Managed.ReaderFixture\Sentinel.Managed.ReaderFixture.entry`.
Its exact one-line content is the entry type full name:

```text
Sentinel.Managed.ReaderFixture.ReaderFixturePlugin
```

For A2 the host executable is unchanged: SHA-256
`4AF960F94C666B4298B336D8BFB8074B90B1A0B6086F2990D78ECFE293E64310`.

A plugin DLL without the `.entry` sibling is ignored by the host
loader; do not rename either file.

## Tests and status

The routing-test location is
`managed\tests\ReaderFixtureRoutingTests.cs`. Test results and artifact
hashes are recorded in the A2 section of
`rph-integration/veh-debug-2026-12-13.md`. Run the focused suite after
building the managed assemblies:

```powershell
& .\managed\build.ps1
& .\managed\run-hardening-tests.ps1 -Test ReaderFixtureRoutingTests
```

No live result is claimed.

The fixture implementation language is C#; this document is Markdown.
No Python is used.
