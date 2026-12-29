# Sentinel AMD runtime folder

This is the runtime folder the docs call `Sentinel\`: the scripts, options and
redistributable graphics DLLs that sit around `sentinel.exe`.

```
Sentinel\
  configure.cmd       asks for the unpacked game folder, writes game-dir.txt
  series-x.cmd        starts the game as an Xbox Series X
  series-s.cmd        starts the game as an Xbox Series S
  options.ini         launcher options (mapped to SENTINEL_* variables)
  controls.ini        optional: copy docs\controls.example.ini here
  game-dir.txt        written by configure.cmd
  mods\               optional .dll / .asi mods
  mfg\                optional MFG Unlocker DLLs
  cache\              created at run time; derived data, safe to delete
  data\               created at run time; saves and data\settings.ini
  bin\
    sentinel.exe      built by the release workflow or from source
    launch.ps1        started by the .cmd files
    shader-replace\   compiled from shaders\replace by the build and copied in by runtime\package.ps1
    fsr\              AMD FidelityFX DLLs (included; MIT licence, see the licence file there)
    D3D12\            Microsoft D3D12 Agility SDK 1.620.2 (included; see the licence files there)
    dlss\             NVIDIA DLSS DLLs are NOT included; see bin\dlss\README.md
    SDL3.dll          optional, not included; extra gamepad support when you add it
```

`sentinel.exe` and `bin\shader-replace\` are build output, not committed:

- **Release zip:** every release (`v*` tag) on the Releases page is assembled
  by `.github/workflows/release.yml` and already contains both.
- **From source:** build with `cargo build --release -p sentinel`, then run
  `runtime\package.ps1` (see below) to copy this folder, the built exe and the
  compiled replacement shaders into an assembled `Sentinel\` folder (and
  optionally a zip).

## Use

1. Run `configure.cmd` and give the folder with `game_scarlett_master.exe`.
2. Run `series-x.cmd` or `series-s.cmd`. The first start compiles the shaders
   for your card; later starts reuse `cache\`.
3. `options.ini` is read at every start. In-game settings (F10) are stored in
   `data\settings.ini`.

The game files are **not** included. See `docs\setup-and-quickstart.md` and
`docs\troubleshooting-and-crashes.md` in the repository.

## Licences

- The scripts and `options.ini` here are part of Sentinel NX6, GPL-3.0-or-later.
- `bin\fsr\amd_fidelityfx_*_dx12.dll`: AMD FidelityFX SDK files, MIT-style
  licence in `bin\fsr\AMD-FidelityFX-SDK-LICENSE.md`.
- `bin\D3D12\D3D12Core.dll`, `d3d12SDKLayers.dll`: Microsoft DirectX 12 Agility
  SDK 1.620.2, redistributable under the terms in `bin\D3D12\`.
