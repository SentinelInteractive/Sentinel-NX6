<p align="center"><img src="assets/sentinel-lockup.png" alt="Sentinel NX6" width="540"></p>

# Sentinel NX6

**Sentinel NX6** is the public performance-test line of Sentinel Interactive's Windows compatibility runtime for Xbox Series titles, built from the Sentinel AMD source tree. It runs from files you supply.

**This repository contains no game files, code or assets.** You supply your own. Sentinel NX6 is not affiliated with or endorsed by any game developer or publisher.

This is a **test build**: the focus is frame time and GPU efficiency. Expect rough edges, and please report what you find.

---

## Performance notes

These switches were measured on the reference scene at 1920×1080 output (FSR Performance, 960×544 internal), ray tracing on, frame generation off, on an AMD Radeon RX 7700 XT. Results vary by scene, card and driver — try them on your own setup.

### Lower object detail (`lod_scale`)

The biggest measured frame-time win is lowering the title's object-detail scale:

```powershell
$env:SENTINEL_TITLE_SETTINGS = 'lod_scale=0.25'
```

- Cuts roughly **25% of draws** and about **3.5 ms per frame**: 33.9–35.8 FPS → **38.8 FPS** in our A/B and standalone runs.
- `lod_scale=0.5` is a milder cut (about 15% fewer draws, ~2 ms saved).
- Tradeoff: fewer distant objects are drawn. Compare screenshots and watch for pop-in before committing to a value.

### Frame generation (FSR 2x)

```powershell
$env:SENTINEL_FRAME_GENERATION = '2x'
$env:SENTINEL_FRAME_GENERATOR = 'fsr'
```

- Doubles the presented frame rate. With `lod_scale=0.25` we measured **~75 FPS shown** (37.5 title FPS) across a 120 s capture; alone, **~71 FPS shown** (35.8 title FPS).
- Adds about 1 ms of GPU work and some input latency. Leave it off when you want the title's raw frame rate.

### Other knobs

- `SENTINEL_TITLE_SETTINGS` — override any of the title's graphics settings as a comma-separated `key=value` list, or `lean` for a preset (`lod_scale=0.5,directional_shadow_quality=medium,decal_quality=low,shadow_particle_shadows=off`). The log prints the title's own values at first apply.
- `SENTINEL_UPSCALER_SCALE` — internal render scale for FSR (for example `0.3333333333333333` for Ultra Performance, `1.0` for native). Pixel cuts are a small lever in this runtime; geometry and draws dominate.
- `SENTINEL_AB` — measurement aid that switches a setting on and off in turns within one run; see [docs/environment-variables.md](docs/environment-variables.md) and `scripts/rph6-ab.rs`.
- `SENTINEL_FAST_LIGHTING` — opt-in lower-cost lighting, off by default: `shadows` (small distant objects cast no sun shadow) and `shading` (see-through draws, particles and light volumes shaded for 2×2 pixels at a time). `SENTINEL_REDUCED_FOG` marches volumetric fog at 1/4 of the render size instead of 3/8. These trade precision for GPU work; try them on your own scenes. The rest of the new opt-in switches have no default effect; see [docs/environment-variables.md](docs/environment-variables.md).
- Settings that create render resources at startup (`shadow_particle_shadows`, `shadow_alpha_tinted_shadows`) only take effect on the next start. Changing them while running can crash the title; this build applies them safely at start only.

The full list of `SENTINEL_*` variables is in [docs/environment-variables.md](docs/environment-variables.md).

---

## Using the runtime

The runtime folder is included in this repository under [`runtime\Sentinel\`](runtime/Sentinel/README.md): `configure.cmd`, `series-s.cmd`, `series-x.cmd`, `options.ini`, `bin\launch.ps1`, the FSR DLLs (`bin\fsr\`) and the D3D12 Agility SDK DLLs (`bin\D3D12\`). No separate Sentinel AMD package is needed.

You still supply your own unpacked game folder; this repository contains no game files.

- **Release zip:** each `v*` tag runs the release workflow, which builds `sentinel.exe` and attaches `Sentinel-NX6-windows-x64.zip` to the release. The zip is the assembled `Sentinel\` folder with `bin\sentinel.exe` and `bin\shader-replace\` already in place. Unpack it, run `configure.cmd`, then `series-x.cmd` or `series-s.cmd`.
- **From source:** build `sentinel.exe` (below), then assemble the two build outputs into the runtime folder with `runtime\package.ps1`:

```powershell
cargo build --release -p sentinel
powershell -ExecutionPolicy Bypass -File runtime\package.ps1 -Zip dist\Sentinel-NX6-windows-x64.zip
```

  This copies `runtime\Sentinel\`, `target\release\sentinel.exe` and the compiled `target\shader-replace\` into `dist\Sentinel\` (and writes the zip). Run `dist\Sentinel\configure.cmd`, then `dist\Sentinel\series-x.cmd` or `series-s.cmd`.

`bin\dlss\` (NVIDIA DLSS model DLLs) and `SDL3.dll` are not included; without them the runtime uses FSR or the title's own upscaler, and XInput for pads. `options.ini` documents the launcher keys; every `SENTINEL_*` variable is in [docs/environment-variables.md](docs/environment-variables.md).

While running: **F10** opens the graphics settings, **F9** shows frame rate and memory use.

### Requirements

- Windows 10/11 x64.
- A GPU with mesh shaders: AMD Radeon RX 6000 / RX 7000 / RX 9000, or NVIDIA RTX 2000 or newer.
- For building: Rust (version pinned by `rust-toolchain.toml`), Visual Studio 2022 C++ build tools, and the Windows SDK (`dxc.exe`).

### Building from source

```powershell
cargo build --release -p sentinel
```

The binary is written to `target\release\sentinel.exe` and the compiled replacement shaders to `target\shader-replace\`. `runtime\package.ps1` puts both into the runtime folder as above. The managed bridge assemblies under `managed\` are not part of the runtime zip; build them with `managed\build.ps1` when working on the managed plugin host or its tests.

---

## Documentation

- [Setup and quick start](docs/setup-and-quickstart.md)
- [Controls and input](docs/controls-and-input.md)
- [Environment variables](docs/environment-variables.md)
- [Troubleshooting and crashes](docs/troubleshooting-and-crashes.md)
- [FAQ](docs/faq.md)
- [Code style](docs/code-style.md)

---

## Reporting issues

Please include your graphics card and driver, CPU, RAM, Windows version, the console mode you use, and which `SENTINEL_*` variables are set. Logs from `sentinel.exe zip-logs` (or a launcher's **Zip logs for a report**) strip your Windows user name.

> **Never run commands or scripts posted in issue comments**, especially lines with `iex`, `irm` or `powershell`. Real fixes come in a release or a commit in this repository.

---

## Credits and license

Sentinel NX6 is derived from **Sentinel AMD** (Sentinel Interactive) and the upstream projects it builds on:

- **[larp](https://github.com/larpcity/larp)** and the **[gamingwithhomie/larp](https://github.com/gamingwithhomie/larp)** fork, with their contributors.
- **[VIctory](https://github.com/Marvisak/VIctory)** by Marvisak and contributors, the base of the upstream project.
- **[Darner](https://github.com/tyr0nsur/Darner)** (DualSense, button prompts, mouse camera) and **MrEikka/jaxe** (RX 6000 fixes).

Licensed under **GPL-3.0-or-later**. See [LICENSE](LICENSE).
