# Synthetic title notification model (T1)

## Resident read-only T2 implementation

The separate, default-off `resident-t2` feature adds `resident::install` for
the pinned outer-wrapper entry. The original `ProductionHook` and
`T2ProductionHook` policy types continue to refuse installation. The resident
installer is an explicitly unsafe pre-start path; neither enabling it nor
passing the synthetic tests closes T0 or establishes a usable script context.

The host computes `resident::original_sha256(&original)` over the same original
byte vector it prepares. Installation checks the pinned SHA-256, preferred
base, actual mapped extent, complete 14-byte prefix at loaded base plus RVA
`0x3de1f10`, and an explicitly saved OS TLS index. A missing index is refused;
saved index zero is valid. The caller supplies distinct absolute fresh log and
arm paths and must keep the mapping valid through all retained code lifetimes.

The source starts with observation closed. A resident control worker waits for
a fresh regular arm file, opens admission once when source accounting is idle,
then closes it independently after 30 seconds. The host owns the arm signal:
it creates the file only after its input harness exits `0` with `RESULT_OK`
and input stops. The logger cannot authenticate that external condition.
The control worker owns the native patch and automatically attempts fencing,
drainage and log finalization at expiry or a fault; it does not wait for the
title's main thread to exit. It writes lifecycle markers to stderr with the
measured observation duration, maximum source nesting, total source entries,
remaining source/observation counts, closure reason and retention state.
These fields stay outside the verifier's exact NDJSON schema.

The native shim saves raw entry register candidates and forwards all six
input carriers, including the two stack arguments, to the original exactly
once. It snapshots return `RAX` before its own return instrumentation. TLS
samples select `GS:[0x58][saved_index]` and read qwords `+0x1470` and `+0x1478`
through checked `ReadProcessMemory` calls. Sampling writes no title TLS and
dereferences no argument candidate. Windows error/status state is preserved
around logger work. Rust panic containment surrounds instrumentation only;
an original nonlocal exit leaves active debt and an incomplete observation.
The worker logs the array address, dynamically selected slot address, block,
saved index and its provenance once per observed OS TID, outside NDJSON. Each
edge revalidates the selected slot and sampled byte range. Slots 16/33 are not
constants. The public-project watch's 0–127 program search includes a title
getter call; this read-only logger uses the authoritative saved loader index
and does not import that heuristic or call its getter. The 1024-TID tracking
cap applies even before arming; entries are not evicted, and OS TID reuse with
a different thread creation time fails closed.

The writer uses fixed preallocated storage, reserves each admitted return and
terminal metadata, and stops instead of overwriting. Limits are 4096
activations, 10000 records, 64 MiB, and 1024 tracked TIDs. The formatter uses
the exact `title-tick-log/1` field sets with `schema_status="proposed"`. The
verifier remains an offline record-consistency check, never proof of T2.

`ResidentLogger::shutdown` and `Drop` close admission and attempt drainage and
native source removal. An unproved fence returns retained/incomplete, keeps
all executable code and backing state resident, and omits `source_disarm`
and the clean footer. Merely reaching a zero counter does not prove removal.
The remover uses fixed preallocated system snapshots, binds TID and creation
time to held thread handles, converges the suspended process thread set, checks
the source/trampoline/complete-shim instruction ranges and both debt counts,
then verifies patch ownership before restoring, flushing, reading back and
restoring page protection. Failed convergence resumes the threads before a
bounded retry. Failed resume/close cleanup cannot produce a clean footer;
unresolved suspension retains its handles and snapshot buffers. The native
shim, trampoline and runtime root remain allocated even after removal.
Kernel or external-process thread creation/resumption is outside this bounded
process-thread protocol; snapshot convergence does not fence such an actor.
Do not relabel such a partial log as a clean verifier result. The fixture
tests run generated synthetic executable code, not the game, and make no
runtime qualification or performance claim.

The isolated-process resident integration fixture combines a generated native
original, real detour/shim, resident accounting, arm-file polling, an actual
30-second monotonic window, automatic thread-fenced restoration, export and
the existing PowerShell verifier. It asserts that a post-removal call does not
enter the observer. Only this fixture's TLS samples are injected scalar data;
the separate sampler tests exercise real checked reads and selected zero and
nonzero slots in a synthetic TLS array. Its output filename explicitly says
`synthetic-native-resident-not-live`; a live-proposed-schema consistency pass
on that fixture remains synthetic evidence.

The crate denies unsafe code by default. The resident API, native assembly and
checked Windows sampling modules each carry a local allowance; the synthetic
policy modules retain the deny lint.

Run the combined default, fake and resident tests in an independent target:

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:LOCALAPPDATA 'Temp\opencode\target-t2-core'
cargo test -p sentinel-title-tick --release --offline --locked --features t2,resident-t2 -- --test-threads=1
cargo clippy -p sentinel-title-tick --all-targets --release --offline --locked --features t2,resident-t2 -- -D warnings
```

The isolated native integration case runs for an actual 30-second observation
window and has a 45-second child-process deadline. It creates only synthetic
fixtures under the temporary `opencode` directory and removes them afterward.
The combined release check on 2026-12-11 passed **99 unit + 13 T1 + 19 fake T2
+ 5 doctests = 136 tests**. Strict all-target Clippy and documentation with
warnings denied passed in the same verification. These counts supersede only
the combined-feature total; the historical default/fake counts below retain
their original scope.

The December 12 offline hardening separates the native `RDX` script context
from the TLS wrapper object at `+0x1478`. The private `t3` module has a real
crate-internal lease constructor requiring a separately qualified observer
activation, complete current binding, revocable interval and one-use token.
Reusing a borrowed lease in a fresh experiment cannot reset the shared token.
The unsafe qualification constructor requires independent evidence for mapped
identity, context and TLS lifetime, thread and phase, source fencing, the fault
boundary, getter stability and executable mapping ownership. These evidence
obligations remain live blockers. Numeric evidence identifiers do not verify
their contents; read-only captures cannot create this authority.

On Windows x64 MSVC, the private executor can enter its fixed getter through a
plain C `__try`/`__except` frame. Only access violations are contained. Other
exceptions, hangs, cancellation and title-state repair remain unqualified.
Synthetic C clean-return and null-write fixtures exercise this policy path.
Faults retain the actual host storage and self-root allocations with their
source/callback/native debt. The statically linked host code has process
lifetime; its `Arc` root is not an `HMODULE` pin and does not own the title
mapping. A future module-loaded caller must supply actual retained executable
ownership before it can satisfy the unsafe qualification contract.

The explicit `native_observer` diagnostic API uses an owned execution
breakpoint at measured base plus `0x3DE750E`, on one caller-supplied suspended
thread handle. It records RCX/RDX/R15, measured TID and creation time, the saved
TLS index, selected array/slot/block, and `+0x1470/+0x1478` into bounded host
storage. Missing or invalid identity, index or TLS selection publishes nothing.
Foreign breakpoint causes pass through unchanged. Its captures grant no call,
context-lifetime or production qualification, and no app enables it here.

The resident close line now emits `pre_admission` as the broad unadmitted
category, covering pre-arm, post-close and all rejected counted source entries.
The exact equation is `source_entries = entries + nested_entries +
throttled_skips + pre_admission`. This category name is retained for the
controller's close-line parser; it is not limited to pre-arm calls.
Separate isolated nonlocal-exit, hung-original and instrumentation-panic
fixtures exercise retention and incomplete export without a title or a
30-second observation. Their verification results are recorded in the task
logs; the earlier clean-return fixture remains the restoration control.

## T0/T2 preparation revision

T0 remains **open**. The default-off `t2` feature adds an offline
`t2::T2FakeWrapper`, not a native detour. `T2ProductionHook` checks supplied
original-image identity, mapped-source provenance, loaded-base agreement,
the exact wrapper prefix and saved TLS index, then refuses installation because
T0 is unresolved. Identity claims are not memory authentication. These policy
types are separate from the opt-in resident implementation described above.

The fake wrapper records bounded `sentinel-title-tick-t2-fake/1` NDJSON with
explicit synthetic provenance. It samples scalar fields in the selected fake
TLS slot; ordinary sampling writes no TLS. Sealed fault tests exercise exact
probe-local restoration without restoring over natural changes made by the fake
original. Source entries and admitted observations are separately counted.
Sampling uses fallible TLS access: unavailable fixture storage during thread
teardown closes observation admission while the original still runs once.
An admission owner explicitly releases its state mutex before entry cleanup on
ordinary exits and unwind; cleanup order does not depend on local declarations.
Uninstall fences new fake entries before draining; missing return/restoration
failures permanently retain the resident model. A source object is one-shot:
stale clones cannot reopen it. This is not reversible native patching or SEH
containment.

Release checks rerun on 2026-12-11 used `CARGO_TARGET_DIR=D:\GTA6\tick-target` with
`--offline --locked`: default tests **43 unit + 13 T1 + 5 doctests = 61**;
`--features t2` adds **1 cleanup unit test + 19 fake-wrapper integration tests = 81**.
The previous feature total of 80 preceded the explicit admission-unwind
regression. The original 52 T1 tests remain represented; added tests do not
close a title gate.
Feature-enabled all-target Clippy with `-D warnings`, scoped rustfmt checks,
and feature-enabled `cargo doc --no-deps` with `RUSTDOCFLAGS='-D warnings'`
passed. Exact commands appear below.

For a synthetic verifier smoke check only:

```powershell
cargo run -p sentinel-title-tick --example t2_fake_log --release --offline --locked --features t2
```

This emits to stdout, not a game log. The verifier and exact field sets live in
[`tools/title-tick`](../../tools/title-tick/README.md). A real T2 run was not
performed. No production tick, cadence, context lease, native call, managed
callback or safe native detour removal is claimed.
The example asserts three original calls: two recorded entry/return pairs and
one unadmitted expiry call. Its verified output contains eight NDJSON records.

The default std-only configuration implements the offline T1 lifecycle from
`production-title-tick-feasibility.md`. It models a notification after the
outermost ordinary return of a fake script call. It reads no game memory,
patches no instructions, creates no callback workers, and exposes no native
call, raw context pointer, fiber, continuation, managed runtime, or work queue.
Queued operations are therefore absent from this profile.

The synthetic modules deny unsafe code. Synthetic TLS slots and script fields are scalar
sentinels. Passing these tests establishes host policy for this fixture; it
does not qualify the title's ABI, registers, exception edges, TLS layout,
cadence, or production callback. Existing `PluginContext::production_tick()`
is outside this crate and continues to return `NotReady`.

## Public surfaces

| Surface | Contract |
| --- | --- |
| `TickSession` | Captures its creating `std::thread::ThreadId`, owns one callback and a unique session identity, and closes monotonically. |
| `SyntheticActivation` | Host-fixture ticket with private session/callback identity, sequence, issuing thread, phase and validity. It is single-use and can expire before admission. |
| `NotificationLease` | Borrowed only during the callback, with private fields, immutable metadata, and no constructor, clone or transfer to another thread. Copied metadata grants no authority. |
| `SyntheticContextProvider` | Installs the declared saved synthetic title slot and restores the exact whole TLS snapshot, including the host sentinel and unrelated slots. |
| `SyntheticSource` / `SourceHandle` | Reversible install/uninstall with fresh checked identities, stale-handle rejection and a source entry count separate from callback activity. |
| `FakeScriptCallDriver` | Runs the original once on its caller, preserves its generic return value, tracks per-thread/source nesting, and dispatches after an outermost ordinary return. |
| `ProductionHook` | Every install returns `ProductionBlocked`; addresses and proposed bytes cannot unlock a patch. |

The source fixture captures thread identity itself. A driver call on another
thread still runs its original, but notification dispatch rejects `WrongThread`.
Synthetic tickets are not production leases. There is no interface that turns
copied metadata or synthetic sentinels into title/native access.

## Start, close and unload

Checking open state and acquiring the callback active count happen under one
mutex. That is the start boundary. Close on that same mutex prevents later
permits. A callback whose permit won the race remains active, even if close
occurs before its first body instruction. This is an admission guarantee, not
an instruction-level cancellation guarantee. Revalidation after close rejects
the lease; an already running body is not interrupted.

Each source handler acquires a separate entry guard before calling the original.
It holds that guard across the original, notification, panic-payload cleanup,
TLS restoration and callback completion. A closed callback session can still
have a source handler in its original with `source_active == 1` and
`callback_active == 0`; source removal must retain that handler.
The guard cannot move to another thread; self-unload detection therefore uses
the same actual thread on which the source entry was admitted.

Use `FakeScriptCallDriver::unload` for the adapter. It closes callback admission,
permanently retires the source against all clones and reinstall attempts, drains
source entries, releases the source obligation, then requests session unload.
`AdapterUnloadOutcome::SourceFenced` contains the session's actual outcome,
which may still be retained. A source or callback attempting to unload itself
returns retained without waiting on its own stack. Plain source uninstall stays
reversible; final adapter retirement is irreversible.

The session refuses release while any source obligation remains, including
when the callback active count is zero. Driver clones share one obligation.
Drivers intentionally given the same source share its handle authority and
retirement fate. Abandoning an unfenced adapter or an explicitly retained session
conservatively keeps its callback/root objects; dropping a handle is not an
unload proof.

Callback captures are destroyed outside the state lock while the separate
retention root remains owned. Cleanup can reenter unload and observes
`CleanupInProgress`. A capture-destructor panic retains that root permanently.
A panic in the retention root's own destructor reports `ReleaseFault`; it is
neither a successful release nor proof that the partially destroyed root survived.
Successful cleanup and release commit occur at most once.

## Faults, restoration and budgets

Returned `CallbackFault` values close admission and preserve the original return.
Rust callback unwinding is caught, with callback/source activity retained while
the panic payload is destroyed under a second `catch_unwind`. If its destructor
panics, the secondary payload is forgotten and the session remains permanently
retained. TLS restoration is checked explicitly: a failed restore closes the
session and prevents release, rather than claiming successful cleanup.

The fake original's Rust panic propagates to its caller with depth/source guards
restored and no notification. These are Rust unwind tests, **not Windows SEH**.
Process abort, a panic hook that aborts or panics, a destructor panicking during
an already unwinding callback frame, access violations and arbitrary native
faults are outside this containment contract.

Budgets are cooperative. Work exactly at `max_work` is accepted; a larger value
exhausts the budget. Elapsed time at or above `max_elapsed` is exhausted. Ignored
checkpoint errors are remembered. A normal over-budget return reports
`BudgetExceeded` and closes admission. `SyntheticClock` makes boundary tests
deterministic and never runs callbacks itself.

There is no hard timeout, forced cancellation, watchdog worker or native
interruption. An active noncooperative body retains its root until it returns.
Unload duration bounds observation waits, not callback/capture/root destruction;
destruction is synchronous and may block. A concurrent observer sees cleanup
in progress and cannot report successful release.

## Production boundary

The production interface blocks unresolved ABI, static, return-edge and
fault-edge contracts unconditionally. It performs zero native installations and
has no enabling flag. The loader's `callhook.rs` before/after return-slot
replacement is not used: its quiescent-patch assumptions and absent unwind /
reversible concurrent-removal proof do not qualify it for this adapter. T0
static work and separately authorized T2 runtime proof remain outside T1.

Diagnostic VEH/DR0 is not qualified as a tick source. Its observed unload/drain
does not establish a complete handler-lifetime fence. HLE unregister/termination
does not establish callback or code retirement. T0 remains open and production
installation remains fail-closed.

## Verification

Run from the workspace root with an independent target directory:

```powershell
$env:CARGO_TARGET_DIR = 'D:\GTA6\tick-target'
cargo test -p sentinel-title-tick --release --offline --locked
cargo test -p sentinel-title-tick --release --offline --locked --features t2
cargo clippy -p sentinel-title-tick --all-targets --release --offline --locked --features t2 -- -D warnings
$tickFiles = @(rg --files crates/sentinel-title-tick/src crates/sentinel-title-tick/tests crates/sentinel-title-tick/examples -g '*.rs')
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
rustfmt --edition 2024 --config skip_children=true --check @tickFiles
$env:RUSTDOCFLAGS = '-D warnings'
cargo doc -p sentinel-title-tick --features t2 --release --offline --locked --no-deps
```

The fixture covers both close/start orders with explicit barriers, expired /
replayed / foreign tickets, immutable thread/phase metadata, wrong actual
threads, nested script bodies and callback reentry, normal/fault/panic returns,
panic-payload destructor failure while both fences are active, zero and nonzero
saved TLS slots, exact restoration and failed restoration, deterministic budget
boundaries, latched active retention, cleanup reentry/failure, reversible source
removal, stale/foreign source handles and permanent final-source retirement.
Compile-fail doctests check lease escape, lease thread transfer and source-guard
thread transfer; a public adapter
example compiles and runs. The tests assert body, original, source, callback,
cleanup and release counts where each is relevant.

The 19 T2 cases also cover TLS destructor order on a fresh thread with a bounded
external observer and exactly one original call, exact activation admission,
fault reason/token propagation, TLS block address changes between calls and
inside the original, duplicate JSON keys and exact field sets. The scalar JSON
helper rejects invalid escapes, unpaired surrogates, unescaped controls,
malformed numbers and non-finite numeric values. Keys use canonical unescaped
spellings; string values retain validated escape spellings. A separate unit
test checks unwind cleanup while admission owns the state mutex. On Windows the
suite requires PowerShell 7 (`pwsh` on `PATH`) and passes a producer log to the
external verifier: `SyntheticFake` accepts it and `LiveProposed` refuses it.
Each verifier process has a 30-second limit. That external check is skipped on
non-Windows targets; the Rust assertions still run.

Verified on 2026-12-11: default **43 unit + 13 T1 + 5 doctests = 61**;
with `t2`, **44 unit + 13 T1 + 19 T2 + 5 doctests = 81**. The five doctests
comprise one executable example and four compile-fail cases. Every test suite
reported zero failures. Strict feature-enabled Clippy, scoped formatting, and
the feature-enabled documentation build all exited successfully.

Language: Rust. No batch workload or throughput measurement applies.
