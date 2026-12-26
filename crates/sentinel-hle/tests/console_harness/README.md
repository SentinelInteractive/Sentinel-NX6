# Offline console message harness

The harness is included in the HLE unit-test binary with `cfg(test)` so it can
exercise the production menu, GameInput poll filter, command worker and shared
console WNDPROC dispatcher without a public testing API. It creates no window.
A fabricated window token stops at the shared console dispatcher; forwarded
messages are recorded locally and never call a title procedure.

Run from the repository root in PowerShell:

```powershell
$env:CARGO_TARGET_DIR = Join-Path $env:TEMP 'sentinel-console-target'
[System.Diagnostics.Process]::GetCurrentProcess().PriorityClass = 'BelowNormal'
cargo test --release --offline -p sentinel-hle --lib console_message_harness -- --test-threads=1
```

Targeted regressions:

```powershell
cargo test --release --offline -p sentinel-hle --lib settings::
cargo test --release --offline -p sentinel-hle --lib modules::gameinput::
cargo test --release --offline -p sentinel-hle --lib modules::lifecycle::
cargo test --release --offline -p sentinel-hle --lib paste_ime
cargo test --release --offline -p sentinel-plugin-host --test console_surface
cargo test --release --offline -p sentinel-plugin-host --lib commands::editor::
cargo test --release --offline -p sentinel-plugin-host --lib commands::execution::
cargo check --release --offline -p sentinel-hle
```

The fake capture transport preserves the production capture state machine and
replaces only host focus queries, posting capture messages, and OS cursor effects.
It does not establish actual HWND message translation or delivery, foreground
activation, asynchronous Win32 posting order, physical input, visual output,
HDR, or generated frames. Clipboard paste and IME committed text are
implemented in the shared dispatcher and exercised here through the fake
text source (the fabricated token never reaches a Win32 clipboard/IME call),
with these limits: `CF_UNICODETEXT` only (required NUL terminator, at most
4096 payload units excluding it, odd or oversized blocks rejected);
multiline text flattened to spaces; unpaired surrogates and non-tab control
characters reject the whole paste or IME result; paste arrives by `WM_PASTE`,
Ctrl+V, or Shift+Insert in text mode only. IME inserts each `GCS_RESULTSTR`
commit (with an end-of-composition fallback only when no result arrived),
consumes `WM_IME_CHAR`, suppresses echoed `WM_CHAR` commits until the next
key-down, new composition, or focus loss, and shows no interim composition
preview. Gamepad text entry remains unsupported, and no live title HWND,
IME, or clipboard delivery is established by these fixtures. No title,
GameInput hardware hub, renderer, or GPU is started.

The fake scan-code map uses fixed fixtures for closed-console held-character
suppression, so it does not depend on the host keyboard layout. The harness
asserts the handoff boundary as `Consumed` or `Forwarded`; it never invokes the
downstream native mouse handler or a title callback. It does not drive the
outer WNDPROC's window creation/hook selection, system-close/termination,
borderless Alt+Enter, theme, raw input registration, or title suspend path.
Poll fixtures call the actual menu filter directly. They do not start the hardware
hub, trainer exchange, F9/performance or diagnostic-key filters, pipeline hold, or
fallback-pad merging.

Scenarios cover F10 poll ownership, editor/browser state, Tab release, UTF-16
surrogates, scalar editing, oversized input, clipboard paste (message and
chords, flattening, atomic rejection, text-mode gating), IME
start/composition/end commits and echoed-character suppression, Enter repeat, history/draft restore,
typed command execution and metadata, busy/loading/closed/stale owners, result
harvesting after focus loss, held-key/button release, controller suppression,
prior-capture restoration, late capture messages, unrelated windows and teardown.
Loading results are harvested once and require a fresh Enter after publication;
the menu does not retain an execution service for an automatic retry.
The stale-owner and disconnected-worker scenarios seed otherwise transient state
in the fixture before driving the real message or poll entry point. The public
host setter cannot produce that stale-selection state; its submit-time check is
exercised as a defensive injection.
Public host replacement has a separate scenario that verifies the old selection
is cleared and the new owner must be selected before its handler can run. Focus
loss deliberately clears tracked mouse buttons but retains tracked keyboard
releases; assertions preserve that existing routing difference.
Tab entry on Commands is also driven with key-down and key-up before any
GameInput poll, including entry-key repeats. F10 and page navigation still
require a held-key poll; Tab entry uses the HWND message route and needs no
owner selection. Zero-owner help/list/describe use static builtin metadata,
while clear/history remain local and unknown commands retain the owner gate.
Poll-first entry is tested with a late key-down, and Tab character messages
are checked for consumption without insertion into the draft.
Capture state is seeded directly in both input paths. Restored-capture assertions
exercise their actual transition functions, with host cursor operations replaced
by test-only state updates and queued messages delivered by the fixture.
