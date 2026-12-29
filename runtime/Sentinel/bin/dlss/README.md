# `bin\dlss\`

NVIDIA DLSS model DLLs (`nvngx_dlss.dll`, `nvngx_dlssg.dll`, ...) are **not**
included in this repository: they are NVIDIA's files and are not redistributed
here. `bin\launch.ps1` points `SENTINEL_DLSS_PATH` at this folder only when it
holds at least one `nvngx_dlss*.dll`; without them the runtime uses FSR or the
title's own upscaler.

If you have the DLSS DLLs from a licensed source, copy them here. The
replacement shaders and FSR (`bin\fsr\`) work without this folder.
