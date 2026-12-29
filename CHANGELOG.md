# Changelog

Changes of this fork (`SentinelInteractive/sentinel-amd`) on top of [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## Unreleased

- Rebranded the fork as Sentinel AMD under Sentinel Interactive. Workspace crates use the
  `sentinel-` prefix, the binary is `sentinel.exe`, environment variables are `SENTINEL_*`, and
  the runtime folder is `Sentinel\`. Upstream credits and the GPL license are unchanged.

### Added (2026-12-29, in-repo runtime and CI)

- `runtime/Sentinel/`: the runtime folder itself (`configure.cmd`, `series-s.cmd`, `series-x.cmd`,
  `options.ini`, `bin/launch.ps1`), with the redistributable AMD FidelityFX DLLs (`bin/fsr/`) and
  Microsoft D3D12 Agility SDK 1.620.2 (`bin/D3D12/`) and their licence files. NVIDIA DLSS DLLs and
  `SDL3.dll` are not included. `bin/launch.ps1` reads `game-dir.txt` and `options.ini` and sets the
  `SENTINEL_*` paths and switches. `runtime/package.ps1` assembles the folder with a built
  `sentinel.exe` and the compiled `shader-replace/`, optionally into a zip.
- `.github/workflows/ci.yml`: runs `cargo test --workspace` on `windows-latest`.
- `.github/workflows/release.yml`: release build of `sentinel.exe` (`cargo build --release -p sentinel`)
  on `main` and pull requests, uploads the assembled runtime zip as an artifact, and attaches it to
  a GitHub Release on `v*` tags.

### Added (2026-12-29, performance-test sync)

- Shader translation: 16-bit float sums, products, maxima, minima and conversions use the card's
  own 16-bit operations on AMD RX 7000 and newer under Windows (`SENTINEL_NATIVE_HALVES=0` keeps
  the old programs); maxima and minima of zeros follow the console's order on RDNA 2 and newer;
  branches every lane takes the same way are made on the first lane's condition; shared buffer
  offsets stay in scalar registers with needless zero tests dropped; halves round with one f32
  addition and constant byte permutes become shifts. The translation epoch was raised, so kept
  translations are made again once. Offline driver-compile counts are in the commit notes; these
  are not in-game benchmarks.
- Shader translation: a new clean-up pass drops the first-lane descriptor-index read where the
  index is built from the draw's constants in code every running lane takes (AMD hosts; RX 6000
  and Wine excluded). `SENTINEL_SHADER_OPT` selects passes; the default includes it on those hosts.
- Opt-in switches, all off by default: `SENTINEL_LONG_TASKS_FIRST` (takes the title's two longest
  recording tasks ahead of shorter queued ones), `SENTINEL_BIND_AHEAD` and
  `SENTINEL_ENTRIES_AHEAD` (cache prefetch hints), `SENTINEL_COPIES_BESIDE` (copy worker sends
  while a submission is prepared), `SENTINEL_SUBMIT_LINE` (submissions and presents prepared on a
  thread of the layer's; its in-game A/B showed no change), `SENTINEL_IDLE_FEED` and
  `SENTINEL_DRY_COPIES` (copies while the graphics queue is dry; their in-game A/B showed no
  change, or about 0.3 ms longer frames, so both stay off), `SENTINEL_FAST_LIGHTING` (`shadows`,
  `shading`; less precise light for less card work) and `SENTINEL_REDUCED_FOG` (fog marched at 1/4
  of the render size). See `docs/environment-variables.md`.
- `SENTINEL_IDLE_CAUSES=cpu` samples the busiest threads into `cpu-profile.txt` beside
  `SENTINEL_FRAME_CSV`, with whether the card had work to run (slows the run; for finding where
  time goes, not for comparing builds).
- `SENTINEL_AB` takes the new switches: `idle_feed`, `dry_copies`, `submit_line`,
  `long_tasks_first`, `fast_shadows`, `fast_shading`, `fast_lighting`, `bind_ahead`,
  `entries_ahead`, `copies_beside` and `two_queues` (compute host queue on and off in turns).
- Compute profiling: heavy compute programs listed in card times, and card-time tails broken down
  by category and size.

### Changed (2026-12-29, performance-test sync)

- Bind and submission hot paths that scanned lists (moved-table retake, closed ranges, stale
  spans, merged landing ranges, snapshot ranges, ray-tracing program and structure lists) use
  bit, hash or joined-range lookups with the same results in the same order. Repeated table lists
  are counted and pipeline names shared with the lists that bind them; the command signature and
  argument buffer are borrowed at an indirect execution.

## [2026.12.06-amd-4.3-test1] – 2026-12-06 (pre-release)

Test build for AMD Radeon RX 6000 (RDNA 2), on top of 2026.12.05-amd-4.2. Shader recompile: yes.

### Fixed
- RX 6000: the AMD crash fix (`heap_first_lane`) only in pixel shaders; in compute shaders the first
  thread's texture index went to every thread (crashes with damage effects and in cutscenes, #13;
  probably the green water and lights) (5d7f95f).
- RX 6000: compute 3e28ebd6128bd351 (first-cutscene crash) has its heap indices marked non-uniform,
  on by default on RX 6000; `SENTINEL_HEAP_NONUNIFORM` / `heap_nonuniform` to change the list (39da78c).
- A second descriptor heap keeps its table until the GPU has run the list (22dd01b, from
  gamingwithhomie/larp a3eef66).
- Unfilled indirect draw and mesh records run empty; direct mesh dispatches are capped (e670613,
  from gamingwithhomie/larp 037e2b7).
- Boat mission: no hang after the binoculars scene (a128ae1, from gamingwithhomie/larp PR #103).
- Pipeline wait no longer drops one-time colour-table and skin draws (fea84bb, from
  gamingwithhomie/larp c048b3a, #335).
- The device-removed data is logged before a crash stops the game (464871e).

### Added
- First-person view: F7 or the F10 menu (1337ebc, from gamingwithhomie/larp PR #86).
- F10 menu: mouse and keyboard (Darner) on and off (464871e).
- Frame generation without the HUD in the generated frames (d2a20de, from gamingwithhomie/larp
  PR #84); off by default in the package (`fg_hudless`) after a crash report (#56).
- `SENTINEL_DSP_GAIN` and `SENTINEL_DSP_CONVOLVE=0` against crackling sound (e49298a).
- Package: launcher options Pipeline wait, CPU cores, Shader compile threads; `options.ini` keys
  `pipeline_wait`, `cpu_cores`, `compile_threads`, `heap_nonuniform`, `fg_hudless`, `leave_out`.

## [2026.12.05-amd-4.2] – 2026-12-05

Back to the base that worked: **2026.12.05-amd-3 with the RX 6000 fix of test build 3**. amd-4 and
amd-4.1 (upstream v1.1.0 merged) left characters drawn as their hair alone for some players and are
withdrawn; their changes come back one at a time once that is found. Built on gamingwithhomie/larp
v1.0.10.

### Fixed
- **AMD Radeon RX 6000 (RDNA 2) crash** ("device removed", exit -2005270523) a few seconds after
  entering the world: descriptor heap indices are read as one value for the wave before their handle
  is made (`heap_first_lane`, `SENTINEL_HEAP_FIRST_LANE`). On by default on RX 6000 (AMD cards without
  byte offset views); `on` in `options.ini` (or the launcher) also on other AMD cards, which helped an
  RX 9000 that crashed at the gun shop. Found and measured on an RX 6750 XT by a tester.

### Added
- **Launcher** (`launcher.cmd`): a window to pick the console, frame rate, the AMD crash fix, mouse and
  keyboard, shader wave width, FSR frame generation version and GPU crash data, then start the game;
  it can also zip the logs for a bug report. Everything is kept in `options.ini`.
- `logs\system.log` at each start: graphics card and driver, CPU, RAM, Windows (no user names).
- `mesh_counts = exact` (`SENTINEL_MESH_COUNTS`), a test switch ported from Darner; off, it did not fix
  the RX 6000 crash.

## [2026.12.05-amd-3] – 2026-12-05

Same `sentinel.exe` as 2026.12.05-amd-2; the package changes.

### Added
- **`gpu_debug = on`** in `options.ini` (`SENTINEL_D3D12_DRED=1`): for each list of commands the runtime
  keeps how far the card came and the shader programs it ran, so a crash ("device removed",
  "device hung") names them in `logs\play.log` instead of "no breadcrumbs". Costs some speed;
  turn it on only to send a log of a crash. Off by default.

## [2026.12.05-amd-2] – 2026-12-05

Based on gamingwithhomie/larp up to **v1.0.10**.

### Added
- **Darner mouse and keyboard** as an option (`darner_mouse = on` in `options.ini`, or `SENTINEL_MNK=1`):
  the mouse turns the camera 1:1 instead of emulating the right stick; mouse buttons follow the seat
  (on foot, driving, flying). Click into the window to capture the mouse, **F6** lets it go and takes it
  back, **[** and **]** change the sensitivity. Off by default; when on, the built-in mouse and keyboard
  is not used. Port by IndianStalker of Darner's code (GPL-3.0).
- **`bindings.ini`** beside `series-x.cmd` is read for the Darner keys without a switch
  (`SENTINEL_MNK_BINDINGS` still wins). The package ships one with Darner's defaults.
- **Borderless fullscreen** in the F10 menu (on/off, takes effect at once, `SENTINEL_BORDERLESS`).
  Alt+Enter still switches.
- **FSR frame generation version** can be pinned: `fsr_fg_version = 3.1 | 4.0` in `options.ini`
  (`SENTINEL_FSR_FG_VERSION`). A pin the runtime refuses falls back to its own pick.
- **`SENTINEL_FSR_VERSION=3`** pins the FSR upscaler to 3.1.6 (from gamingwithhomie's `amd-test`).
- `options.ini`: `wave_lanes`, `darner_mouse`, `fsr_fg_version`.
- The pipeline progress panel says that you can continue once the pipelines are compiled.

### Changed
- **English is the default language.** The OS language only when asked for (`SENTINEL_LANGUAGE=auto`);
  any language can still be picked in F10.
- Merged gamingwithhomie/larp v1.0.7 to v1.0.10: water surface mosaic fix, letterbox/pillarbox on
  16:10, 21:9 and 32:9 monitors, faster pipeline prewarm, indexed DirectStorage checks, phone call
  audio, custom resolution fix, 7 UI languages, smoother built-in mouse look, stable shader cache keys
  across line endings.

### Fixed (AMD Radeon)
- **Faces and water:** compute programs that a card with 64-lane waves refused to translate (they were
  dropped, 14 dispatches per frame) are now tried without their early-outs and skips, and, if still
  refused, translated with the forms for 32-lane waves that are tested on NVIDIA. Every program that
  translated before stays as it was.
- Four replacement shaders made for 32-lane waves declare `WaveSize(32)`, so an AMD card runs them as
  NVIDIA does.
- **BVH builder atomic UAV fences** on AMD (`SENTINEL_BVH_FENCES=0|1` overrides; from gamingwithhomie's
  `amd-test`, a port of VIctory-Belobug-AMD / Darner).

### Notes
- Use the **complete ZIP**: `bin\sentinel.exe` belongs to the `bin\shader-replace` of the same package.
- The first start translates every shader once (20 to 30 minutes).
- Known: with frame generation on as a Series X, the HUD wobbles (it goes through the interpolation);
  as a Series S it does not.
- Tested on an AMD Radeon RX 7800 XT (RDNA 3) with ray tracing on.

## [2026.12.05-amd-fix] – 2026-12-05

Based on gamingwithhomie/larp `1c2a608` with its changes up to `d5656ef3`.

### Fixed (AMD Radeon)
- **Black picture:** the descriptor heap is 1,000,000 views on every card, as on NVIDIA. On AMD it was
  2,097,152, while the replacement shaders have the slots of a 1,000,000-view heap built in (the null
  slots 606,782 and 999,999 and the heap view at 606,783): lighting and ray-traced shadows read other
  views and the picture came out black. `SENTINEL_VIEW_HEAP=uncapped` keeps the larger heap.

### Added
- `SENTINEL_HOST_MAX_WAVE` (32 or 64): the wave width the shader translator assumes; the card's widest by
  default.

### Notes
- The first start translates every shader once.
- Tested on an AMD Radeon RX 7800 XT (RDNA 3) with ray tracing on.
