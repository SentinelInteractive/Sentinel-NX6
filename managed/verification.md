# Managed host D1 and synthetic spawn verification

Date: 2026-12-12
Branch: `rph6-phase0`
Review baseline: `3a50fa1fc38f07eca0abb50bff0473e716a7bed0`.
Scope: synthetic .NET Framework 4.8 bridge, no game process, no GPU, no
runtime-directory writes. The current implementation includes
`ManagedNativeAsyncSpawnBackend` backed by explicit synthetic Rust host callbacks.

## Audited baseline and cleanup reconciliation

The 2026-12-12 audit freshly ran the package and D1 at `0614160`, an ancestor
of the review baseline. Its output records **105 Rust tests** (40 library,
6 runner, 42 `mock_abi`, 17 `native_spawn`), zero failures and zero ignored
tests, plus zero doctests. The managed build produced four primary assemblies
and the separate undeclared-dependency negative fixture.

The audit ran D1 with `FreshRuns 1`: **48 distinct cases**, 47 passing
`RESULT` lines, **2,258 passing assertions** and zero unexpected failures.
The 48th case is the required rejection of `world-log-only-ready`. The
corresponding `FreshRuns 10` total is **2,393** by arithmetic:
`2,258 + 9 * 15`. The audit did not execute that ten-run command.

These counts were independently reconciled from the audit logs when preparing
this correction. Log SHA-256 values are:

```text
D0C4FD92D51DFCC6930BD6FFB4AC17ACC61E1A0839ECE24E7332E812D556CB11  04-dotnet-host.log
9364620CE6DFF49571EB823BEDC8226094A7CE51348CDE723D723B67AB4C6F9B  07-managed-d1.log
```

The addendum's three cleanup findings describe an older snapshot. The
production changes are already present in `89ce4e1`, before the review
baseline: `NetFxBackend::load` returns a `LoadError` carrying the retained
cleanup token; Inspect 5 reserves an active session lease, releases
`session.Gate` before confirmation and its deferred-stop drain, then releases
the lease; and native `cancel_calls` attributes the timeout stop independently
of synthetic expiry. This correction does not rewrite the historical addendum.

The accompanying changes add regression coverage and reconcile the record;
they do not introduce new production cleanup fixes. Fresh results below are
separate from the audited 105-test baseline.

Two counting limits apply to both generations. At `FreshRuns 1`, happy-trace
equivalence compares a single trace to itself and proves no repeatability.
The assertion sums include passing-case `RESULT` fields only: they exclude
both the passed and deliberately failed assertions inside the negative oracle.
The driver's `cases=48` includes that oracle and the undeclared fixture;
`fresh_processes` counts only repeated happy processes. There are 48 processes
at `FreshRuns 1` and 57 at `FreshRuns 10`.

## Fresh cleanup regression verification

The release/offline package command passed **109 tests**, with zero failures,
zero ignored tests and zero doctests. The difference from the audited 105 is
two public-load unit tests, one external API-shape check, and one native
callback-after-expiry test:

| Suite | Audited baseline | Fresh | Failed / ignored |
|---|---:|---:|---:|
| Library | 40 | 42 | 0 / 0 |
| Runner | 6 | 6 | 0 / 0 |
| `mock_abi` | 42 | 43 | 0 / 0 |
| `native_spawn` | 17 | 18 | 0 / 0 |
| Total | 105 | 109 | 0 / 0 |

`cargo test --release --offline -p sentinel-plugin-dotnet-host` first ran in an
already-existing alternate Cargo target while another lane owned the default
target. After the default target was released, the complete command ran there
again and produced the same 109/0/0 totals. The final log is
`managed-cleanup-dotnet-default-final.log`. Existing dead-code and unused-`mut`
warnings remain; no new test warning was introduced.

The requested integration command also ran once in the released default target:

```text
cargo test --release --offline -p sentinel-plugin-host -p sentinel-plugin-abi -p sentinel-plugin -p sentinel-plugin-fixture
```

It passed **168 test instances** (including one doctest), with zero failures
and zero ignored tests, matching the audited plugin baseline. Its separate
log is `managed-cleanup-plugin-integration-final.log`. Existing warnings name
the unread `on_present` field and unused `ReentrantCtx` fixture.

The managed build command
`pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File managed/build.ps1`
exited 0 and produced the four primary assemblies plus the separate negative
fixture. The compiler was VS Roslyn `5.700.26.25403`. The build script warns
that `tests` and `Sentinel.Managed.Undeclared` have no project file; the former
is exercised by the hardening runner and the latter is built separately by
the build script.

The complete standalone managed fixture command
`powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -File managed/run-hardening-tests.ps1`
passed **37 tests in four groups**, with zero failures: 12 proxy reentrancy,
3 Inspect-5, 4 public request concurrency, and 18 native catalog tests. This
is one more Inspect-5 test than the prior fixture source. These counts are
separate from Rust test instances and D1 assertions.

After an explicit successful
`cargo build --release --offline -p sentinel-plugin-dotnet-host`, D1 ran with
the freshly built default-target runner and rebuilt managed assemblies:

```text
pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File managed/run-d1.ps1 -SkipBuild -TimeoutMs 60000 -FreshRuns 1
pwsh -NoProfile -NonInteractive -ExecutionPolicy Bypass -File managed/run-d1.ps1 -SkipBuild -TimeoutMs 60000 -FreshRuns 10
```

Both exited 0. `FreshRuns 1` produced 47 passing `RESULT` lines with **2,258**
passing assertions; `FreshRuns 10` produced 56 passing `RESULT` lines with
**2,393** passing assertions and matching canonicalized happy traces. Both
report 48 distinct cases, zero unexpected failures, and the required negative
oracle rejection. These totals match the audited D1 baseline; the ten-run
total is now directly executed as well as arithmetically reconciled.

The staged runner and `target/release` runner have the same SHA-256:
`B7194E247D893A95571790296EF2053E51C9D8FF42E6982FFFE0153DD719302E`.
This ties the final `-SkipBuild` runs to the release build rather than an
older executable. Final logs, retained under the approved OpenCode temporary
directory, are pinned as follows (SHA-256):

```text
BC5B3DB7FF066E478EED12FF83C38B44D5762E0A513B868D9A2794EDC5DC5360  managed-cleanup-dotnet-default-final.log
8D7381D792A70869C8478EF8F5FCFC8C7D50E873CA0098B43B2EA9E183721206  managed-cleanup-plugin-integration-final.log
38F7F4B36F47E06A9C4C1D7FFC897E45F9BFACE14D64A072A67084D2F1F93F6F  managed-cleanup-runner-build-final.log
58DB902C95E6DE2D7DEA7A3DE37E1ACF789D0AB89797777B62EF1D53D98A153F  managed-cleanup-build-final.log
C689BFFB1399061AA0E2D06DEA178920841C3504DF5281F177F65120D0B4364B  managed-cleanup-hardening-integrated-final.log
8FA81866294A0FE4BAC77564F45B5085BC30D4FCA684BA5CFA240C218F261240  managed-cleanup-d1-fresh1-final.log
D99FD8ACA31890BE4BEB532049591475328F0D8A93E24F3FD7D33823CA786F57  managed-cleanup-d1-fresh10-final.log
```

The new or strengthened regression evidence is:

- **HIGH-4:** the public `load` test observes `Err(LoadError)` with the
  cleanup-only token and passes that token to `unload`. `load_detailed` is
  exercised as an independent load; the fake callback returns the same token
  on both calls. The external `mock_abi` test checks public signatures and
  readable error fields only; it supplies no runtime recovery evidence.
- **HIGH-5:** the new test observes a published unload attempt, its live
  worker and caller in waiting states, an active confirmation lease, and no
  cleanup entry while confirmation's stop drain is blocked. After explicit
  release, a test loader signals entry into cleanup. This exercises the real
  `InspectBoundary` and `UnloadBoundary` with fabricated session/backend
  state and a null AppDomain, so the final domain-phase result is `Fault`.
  `ThreadState.WaitSleepJoin` does not identify a specific wait instruction;
  the bounded coordination fails if the threads are not scheduled in time.
- **HIGH-2:** deferred `TryClose` now requires one native Cancel invocation
  globally and for the expected receipt **at the deferred drain point**.
  Later close maintenance may replay Cancel for retained work. The new native
  table test separately expires a started receipt without Cancel, then
  requires the explicit Cancel callback to increment `cancel_calls` without
  changing its terminal timeout snapshot; polling and late cleanup leave the
  count unchanged. The existing managed timeout fixture and D1 case already
  attribute one Cancel immediately after the managed deadline stop.

Because the production fixes predate this work, red evidence uses explicit
temporary mutations after writing the tests, followed by restoration:

| Temporary mutation | Observed red result | Restored result |
|---|---|---|
| Drop the cleanup token in public `load` | New recovery test fails: `None` versus `Some(42)`; private helper tests still pass | Focused tests and full package pass |
| Remove Inspect-5's `ActiveCount++` reservation | Two Inspect tests fail; the new test observes cleanup entered early and the unload caller stopped | 3 Inspect tests and complete 37-test fixture suite pass |
| Exclude already-timed-out work from `cancel_calls` | Native table test fails: callback count 0 versus 1 | Focused test and full package pass |

No temporary mutation remains in production code. Logs are
`managed-cleanup-load-red.log`, `inspect5rev-red-BootstrapHostInspect5Tests.log`,
`managed-cleanup-cancel-red.log`, their corresponding green logs, and the final
full-suite logs. This is mutation red/green evidence for existing fixes, not
a claim that the checked-in baseline failed these tests.

Implementation and test languages are Rust and existing C#; commands use
PowerShell and this record is Markdown. No Python, game, GPU or archive batch
workload was used. Test wall times are retained in the command logs; no archive
throughput claim applies. This lane made no commit or push and handed its
changes to the integrating parent unstaged. The default Cargo target was
released after these commands; no title source was changed by this lane.

## Historical pre-hardening verification (53 tests / 571 assertions)

These results are the accepted integration command output for the accompanying
2026-12-10 implementation, based on `ddd5044` after `f75fcd2`. That
documentation-only finalization did not rerun the commands. These historical
53/26/571 counts are superseded by the audited baseline above.

```text
pwsh -NoProfile -ExecutionPolicy Bypass -File managed/build.ps1
cargo test --release --offline -p sentinel-plugin-dotnet-host
pwsh -NoProfile -ExecutionPolicy Bypass -File managed/run-d1.ps1 -SkipBuild -TimeoutMs 60000 -FreshRuns 10
```

All three commands exited 0. The managed build produced four primary assemblies:

- `Sentinel.Managed.Contract.dll` (netstandard2.0)
- `Sentinel.PluginApi.dll` (netstandard2.0)
- `Sentinel.Managed.Fixture.dll` (net48)
- `Sentinel.Managed.Bootstrap.dll` (net48)

The undeclared-dependency negative fixture is built separately as two assemblies;
it is outside the four-primary-assembly count. Its dependency is omitted from the
runtime output directory.

The Rust package passed 53 tests, with no failures:

| Suite | Passed | Failed |
|---|---:|---:|
| Library | 12 | 0 |
| Runner | 6 | 0 |
| `mock_abi` | 25 | 0 |
| `native_spawn` | 10 | 0 |
| Total | 53 | 0 |

There were zero doctests. The native suites cover the optional host tail and
copied records, model readiness/release, creator payload copying, pre-start and
post-start cancellation/timeout, retained late cleanup, deletion failures, and
foreign/forged receipts. These are synthetic tests with no title execution.

### Historical runner cases

The driver stages the runner beside the managed assemblies and starts each case
in an isolated child process. A single-case reproduction is:

```powershell
Copy-Item .\target\release\sentinel-plugin-dotnet-host.exe .\managed\bin\ -Force
Push-Location .\managed\bin
.\sentinel-plugin-dotnet-host.exe . happy
Pop-Location
```

The full accepted driver run covered 26 distinct cases in 35 isolated processes,
with 571 runtime assertions passed and zero failed. Ten fresh `happy` processes
each passed 15 assertions; their traces were equivalent after canonicalizing
paths, `host_api_ptr`, tokens and weak-observation retry counts. Each other case
ran once, including the separate `undeclared-dependency` case. The driver exits
nonzero on timeout, a missing or invalid RESULT, failed assertion, or trace
mismatch.

The original lifecycle cases retain their assertion counts:

| Case | Result | Assertions |
|---|---|---:|
| `happy` | PASS | 15/15 |
| `exception` | PASS | 12/12 |
| `active-unload` | PASS | 13/13 |
| `stale-token` | PASS | 9/9 |
| `wrong-contract` | PASS | 2/2 |
| `wrong-hash` | PASS | 2/2 |
| `wrong-title` | PASS | 2/2 |
| `wrong-native-title` | PASS | 1/1 |
| `short-prefix` | PASS | 1/1 |
| `bad-entry` | PASS | 2/2 |
| `malformed-log` | PASS | 11/11 |
| `cleanup-throw` | PASS | 8/8 |
| `undeclared-dependency` | PASS | 2/2 |

The new World cases passed as follows:

| Case | Result | Assertions |
|---|---|---:|
| `world-model-ready` | PASS | 43/43 |
| `world-spawn-ped-complete` | PASS | 45/45 |
| `world-spawn-vehicle-complete` | PASS | 45/45 |
| `world-spawn-timeout` | PASS | 32/32 |
| `world-spawn-cancel` | PASS | 14/14 |
| `world-spawn-failure` | PASS | 36/36 |
| `world-invalid-args` | PASS | 16/16 |
| `world-no-service` | PASS | 15/15 |
| `world-delete-entity` | PASS | 16/16 |
| `world-fake-lifecycle` | PASS | 30/30 |
| `world-fake-cancel` | PASS | 14/14 |
| `world-fake-malformed` | PASS | 22/22 |
| `world-native-fake` | PASS | 28/28 |

The original cases contribute 215 assertions across 22 processes when `happy`
runs ten times. The 13 World cases add 356 assertions and 13 processes, giving
571 assertions and 35 processes. The driver summary was
`D1 PASS: fresh_processes=10 cases=26 undeclared=1`; `fresh_processes` counts the
repeated happy runs, not the total process count. The undeclared fixture passed.

The happy trace covers: CLR start, `Entry.Init`, plugin load, two ticks with
incremented counters, active-count zero, one unload, one cleanup, and a dead
weak reference. The exception case contains a thrown plugin tick as
`Fault (1)`. `active-unload` returns `RetainedClosed (4)` while blocked, then
`Unloaded (5)` after release. `stale-token` keeps `Advance` stale after unload.

## Implemented synthetic spawn and cleanup scope

The optional append-only `HostApiV2` is 168 bytes and preserves the 128-byte
`HostApiV1` prefix and ABI version 1. Its call/poll/cancel callbacks exchange
copied `NativeCallV1` (360 bytes), `NativeRequestIdV1` (24 bytes), and
`NativeCompletionV1` (104 bytes) records, with 32 argument slots and 8 return
slots. The bootstrap selects `ManagedNativeAsyncSpawnBackend` when this tail is
valid; a V1-only host retains the unsupported World backend.

The host-backed cases exercise model acquisition/readiness/release, ped and
vehicle completion, create failure, and synthetic entity lifecycle operations.
The explicitly named fake cases exercise facade-local services; they are
separate from the callback-backed integration path. `world-native-fake` checks
the copied `context.Native` facade with a fake service and does not prove a live
native service.

The Rust fixture clock and execution phase advance only through host `advance`
calls. Poll and Cancel do not start native work or advance that clock. Managed
World request deadlines also use a monotonic wall clock; the timeout fixture
allows that deadline to expire between ticks. These clocks are synthetic test
controls and are not a title tick or activation proof.

Cancellation and timeout preserve caller-terminal results while retaining
started work, task/model holds, and late entity cleanup in the host. A failed
delete remains an ownership obligation. A terminal completion record has no
quiescence bit and cannot authorize generation release. For cases with native
receipts, the runner verifies this explicit teardown sequence:

1. Managed unload closes admission and returns `RetainedClosed`.
2. The trusted host calls native `close_owner` and advances pending completion
   and cleanup until native `cleanup_complete` is true for the captured context.
3. Only then the host sends inspect operation 5 to acknowledge native owner
   cleanup. The managed boundary also requires closed admission, no active
   managed calls, and completed plugin cleanup before accepting the acknowledgement.
4. A later unload completes and the weak-reference observation reports dead.

Operation 5 is a trusted-host assertion. It neither drives native work nor
independently verifies the host's assertion. This evidence does not establish
automatic quiescence or live title quiescence.

## Historical fixes found during verification

- `ContextProxies.cs` used a nonexistent `Encoding.GetBytes(string, int, int)`
  overload; replaced with a bounded `char[]` copy plus `GetBytes(char[])`.
- The child-domain proxy was cast to the class `ChildLoader`; .NET Framework
  remoting returned a `MarshalByRefObject` proxy when the caller base
  directory did not contain the managed assemblies. Added the shared
  `IChildLoaderV1` contract interface and moved the runner beside the managed
  output. A production host must create a host AppDomain with
  `ApplicationBase` = package directory instead of relying on the runner's
  base directory.

## Historical D1/D2 baseline evidence

The earlier evidence recorded in `f75fcd2`, before the spawn extension, used:

```text
cargo build --release --offline -p sentinel-plugin-dotnet-host
cargo test --release --offline -p sentinel-plugin-dotnet-host --test mock_abi
& .\managed\run-d1.ps1 -SkipBuild -TimeoutMs 60000 -FreshRuns 10
```

That build recorded VS Roslyn csc 5.7.0 (`5.700.26.25403`) for the four primary
managed assemblies. The mock-ABI-only command passed 12 tests. Ten `happy`
processes each returned
`RESULT ... verdict=PASS assertions_passed=15 assertions_failed=0`; canonical
happy traces matched. The other twelve cases, including the undeclared negative
fixture, returned PASS. The earlier driver summary was
`D1 PASS: fresh_processes=10 cases=13 undeclared=1`.
Across 22 runner processes, 215 runtime assertions passed and none failed.
The earlier full Rust package lane reported 21 tests passed (3 library, 6
runner, 12 mock-ABI integration) and zero doctests. These are preserved historical
counts. The later 53-test / 571-assertion generation above is also historical;
the audited current baseline is 105 tests and 2,258 assertions at `FreshRuns 1`.

## Limits

- The undeclared fixture is intentionally compiled as two assemblies, with its
  dependency kept under `managed/bin/obj/undeclared/` and omitted from the
  runtime output directory. It proves the declared negative path, not hostile
  arbitrary metadata parsing.
- `wrong-native-title` and `short-prefix` assert the managed
  `ExecuteInDefaultAppDomain` return status `2`; the API does not expose the
  private rejection reason.
- This proves synthetic CLR hosting, managed generation lifecycle, and the
  explicitly injected host-backed spawn path. It does not prove a title tick,
  TLS/context activation, live entity access, RPH compatibility, or gameplay.
- G3, G4 and W2 remain open gates. VINet live closures, native task ABI,
  production placement/deletion and title cleanup remain unqualified. The
  production native allowlist was not expanded; candidate production rows stay
  disabled.
- M-T2, M-T3 and M-T4 remain **BLOCKED / NOT RUN** for production. Cleanup
  regressions in this standalone runner close no title callback, context/TLS,
  native-call or dedicated managed-thread integration gate.
- No game, GPU, shutdown, push or runtime-directory write occurred in this
  spawn verification/finalization. Implementation languages are Rust and C#;
  the driver is PowerShell and this finalization is Markdown only. No Python
  pipeline or batch throughput measurement applies.
