# Synthetic G2 verification

Date: 2026-12-10. Language: Rust. Verification host: x86-64 Windows.

This package verifies generated PE mapping and binding followed by attachment of
the in-tree Rust plugin runtime. All callbacks and identities belong to this
fixture. This is not an external native plugin DLL, title TLS, scheduler, managed
runtime, or real-target result.

## Commands and results

| Command | Observed result |
|---|---|
| `cargo test --release --offline -p sentinel-plugin-fixture` | 30 passed: 11 dispatcher oracle, 12 G0/G2, 7 native ABI; 0 failed, 0 ignored. |
| `cargo test --release --offline -p sentinel-plugin-fixture -p sentinel-plugin -p sentinel-plugin-abi` | 50 passed: the 30 fixture tests, 15 existing lifecycle tests, 5 ABI unit tests; 0 failed, 0 ignored. |
| `cargo clippy --release --offline -p sentinel-plugin-fixture --all-targets --no-deps -- -D warnings` | Exit 0, no warnings. |
| `rustfmt --edition 2024 --check src/lib.rs src/image.rs src/installer.rs tests/gates.rs tests/dispatcher_oracle.rs tests/native_abi.rs examples/synthetic_g2.rs` (crate directory) | Exit 0. |
| `cargo run --release --offline -p sentinel-plugin-fixture --example synthetic_g2` | Exit 0; ordered trace shown below. |
| `git diff --check` | Exit 0. |

Cargo reported 6.49 seconds for compilation before the combined test binaries
ran. This is not an end-to-end duration or throughput measurement. No bulk
dataset or GPU job ran.

## Observed example trace

The example recorded the following order. Owner ID was 1 for load, both events
and unload. Both events had source `Synthetic`, frame 1, matching occurrence and
dispatch threads, and `host_present_returned=false`.

```text
Validated
Mapped
Bound { imports: 1 }
StatisticsReady
EntryReturned { value: 5130254568559757361 }
Attached { owner_id: 1 }
Notification(... phase: SyntheticTick, ...)
Statistics
Notification(... phase: PostPresentNotification, ...)
Detached { owner_id: 1, reason: UnloadRequest }
Unmapped
```

The checked entry return is the synthetic cookie `0x473253594e544831`. The mapped
entrypoint obtains it through its real IAT slot. The two event streams have
distinct handles and their own sequence counters.

## Negative controls

- Wrong versions, short typed prefixes, zero identities, changed hash or retained
  metadata, unknown required capabilities, missing required callbacks, foreign
  callbacks and arbitrary output paths fail before mapping or callback entry.
- Unknown optional capabilities are masked; callbacks without a requested service
  receive no events. Production tick remains `NotReady`.
- An unresolved import fails the installer's bind preflight after mapping. Entry
  and plugin attachment never run, and the image unmaps exactly once.
- A resolved import returning the wrong cookie reaches mapped code, fails plugin
  load, records `StartFailed` cleanup, and unmaps without attached notifications.
- Dispatching a different dispatcher returns `Ok` but delivers zero events. The
  attached dispatcher delivers the expected owner/handle/phase/frame records.
- Foreign-owner unregister is denied and leaves delivery active. Owner clones can
  unregister; stale handles cannot remove a replacement registration.
- Statistics run before callbacks and keep the first installed function. Statistics
  and callback panics are contained; the healthy owner continues receiving events.
- Unload and drop both stop fixture callbacks before unmapping. An escaped
  dispatcher remains silent after detach. A fresh install creates a new owner.

## Boundaries still open

- External native DLL attachment is not covered. The current native host constructs
  `HostApiV1.title_base` from the preferred metadata base rather than a supplied
  mapped base. This fixture does not alter that host path.
- The fixture imposes full local typed prefixes; the general in-tree component
  validators still accept shorter claimed prefixes of at least eight bytes.
- Native ABI reader tests provide full allocations with at least eight readable
  header bytes. No guard-page or shorter-readable-header result is claimed.
- The relocated marker is checked against the mapped entrypoint. A mapping forced
  away from its preferred base is not separately asserted.
- The private mapping/attachment sequence admits only the fixture's synchronous
  entrypoint and fixed callbacks. Arbitrary asynchronous callbacks, active-work
  timeout retention, title attach/TLS/thread notices and G3/G4 proofs remain outside
  this evidence.

The final verification was run after phase one commit
`91296a05ef43eb653a14222857e45848be8875c2` and the shared Cargo slot had been
released. Earlier drafts stayed outside the workspace after the metadata hold
was announced. The four amended Rust files were formatted and included in the
30-test run above. No game, GPU, or title runtime action occurred.
