//! Less precise light for less card work (`SENTINEL_FAST_LIGHTING`, off by
//! default), after PengVIn's `fast_lighting` (GPL-3.0-or-later). `1` is both
//! parts, or a list of
//! - `shadows`: small distant things cast no sun shadow
//!   (`sentinel_game::fast_lighting`, placed by `apps/sentinel`);
//! - `shading`: draws onto one or two targets, the first of them 16-bit float
//!   RGBA, with a depth target (see-through things, particles, light volumes)
//!   run their pixel shader once for two by two pixels. The title's tiled
//!   deferred lighting (`FULL_RATE`) stays at every pixel, and so do the
//!   geometry passes, which have more targets.
//!
//! `SENTINEL_AB` turns `fast_shadows`, `fast_shading` or both
//! (`fast_lighting`) by turns.

use std::sync::OnceLock;

use windows::Win32::Graphics::Direct3D12::{
    D3D12_FEATURE_D3D12_OPTIONS6, D3D12_FEATURE_DATA_D3D12_OPTIONS6, D3D12_SHADING_RATE_1X1,
    D3D12_SHADING_RATE_2X2, D3D12_VARIABLE_SHADING_RATE_TIER_1, ID3D12Device,
    ID3D12GraphicsCommandList5,
};

use crate::ab::{Switch, turned};

/// Shadows, shading.
fn parse(value: Option<&str>) -> [bool; 2] {
    match value.map(str::trim) {
        Some("1" | "on" | "true") => [true; 2],
        Some(list) => {
            let has = |name| list.split(',').any(|part| part.trim() == name);
            [has("shadows"), has("shading")]
        }
        None => [false; 2],
    }
}

fn asked() -> [bool; 2] {
    static ASKED: OnceLock<[bool; 2]> = OnceLock::new();
    *ASKED.get_or_init(|| parse(std::env::var("SENTINEL_FAST_LIGHTING").ok().as_deref()))
}

fn turn(part: Switch) -> Option<bool> {
    turned(Switch::FastLighting).or_else(|| turned(part))
}

/// Whether distant shadows are cut at any time in this run.
pub fn shadows_wanted() -> bool {
    turn(Switch::FastShadows).is_some() || asked()[0]
}

/// Whether they are cut in this frame.
pub fn shadows_now() -> bool {
    turn(Switch::FastShadows).unwrap_or(asked()[0])
}

/// Whether this run shades anything coarsely at any time: asked for, and the
/// card can set the rate by draw.
pub(crate) fn shading() -> bool {
    static CAN: OnceLock<bool> = OnceLock::new();
    *CAN.get_or_init(|| {
        if turn(Switch::FastShading).is_none() && !asked()[1] {
            return false;
        }
        let can = crate::host::host().is_some_and(|host| supported(&host.device));
        if can {
            tracing::info!("fast lighting: see-through draws are shaded two by two pixels");
        } else {
            tracing::warn!("fast lighting: the card has no shading rate by draw; every pixel is shaded");
        }
        can
    })
}

fn supported(device: &ID3D12Device) -> bool {
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS6::default();
    // SAFETY: a live device and a structure of the size given.
    unsafe {
        device.CheckFeatureSupport(
            D3D12_FEATURE_D3D12_OPTIONS6,
            (&raw mut options).cast(),
            size_of_val(&options) as u32,
        )
    }
    .is_ok()
        && options.VariableShadingRateTier.0 >= D3D12_VARIABLE_SHADING_RATE_TIER_1.0
}

/// Whether draws that may be coarse are in this frame.
pub(crate) fn shading_now() -> bool {
    turn(Switch::FastShading).unwrap_or(asked()[1])
}

/// Whether draws onto these targets may be coarse, by the count of colour
/// targets, the first one's format and whether there is a depth target.
pub(crate) fn coarse_targets(count: usize, first: u32, depth: bool) -> bool {
    const RGBA16_FLOAT: u32 = 10;
    depth && matches!(count, 1 | 2) && first == RGBA16_FLOAT
}

/// How the title names the vertex programs of its tiled deferred lighting
/// (`VS_TiledLighting_fdbb4ddc_Wrapped`): they light opaque surfaces, whose
/// edges would show. PengVIn's numbers for them do not fit here: it reads the
/// programs in another container form, with other code.
const FULL_RATE: &[u8] = b"VS_TiledLighting";

/// Whether a vertex program's container has that name.
pub(crate) fn full_rate(container: &[u8]) -> bool {
    container.windows(FULL_RATE.len()).any(|w| w == FULL_RATE)
}

/// Sets the rate of the draws after it.
pub(crate) fn set_rate(list: &ID3D12GraphicsCommandList5, coarse: bool) {
    let rate = if coarse { D3D12_SHADING_RATE_2X2 } else { D3D12_SHADING_RATE_1X1 };
    // SAFETY: an open list of a device whose cards have the rate ([`shading`]).
    unsafe { list.RSSetShadingRate(rate, None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_parts_are_read_and_anything_else_is_off() {
        assert_eq!(parse(None), [false; 2]);
        for on in ["1", "on", "true"] {
            assert_eq!(parse(Some(on)), [true; 2]);
        }
        assert_eq!(parse(Some("shadows")), [true, false]);
        assert_eq!(parse(Some(" shading ")), [false, true]);
        assert_eq!(parse(Some("shadows, shading")), [true; 2]);
        for off in ["", "0", "off", "shadow"] {
            assert_eq!(parse(Some(off)), [false; 2]);
        }
    }

    #[test]
    fn only_light_onto_the_scene_is_coarse() {
        assert!(coarse_targets(1, 10, true) && coarse_targets(2, 10, true));
        // No depth, the geometry passes' targets, another format, depth only.
        assert!(!coarse_targets(1, 10, false));
        assert!(!coarse_targets(4, 10, true));
        assert!(!coarse_targets(1, 28, true));
        assert!(!coarse_targets(0, 0, true));
    }

    #[test]
    fn the_tiled_lighting_is_known_by_its_name() {
        assert!(full_rate(b"\0\x05VS_TiledLighting_fdbb4ddc_Wrapped\0"));
        assert!(!full_rate(b"\0VS_PassthroughComposite_97148495_Wrapped\0"));
        assert!(!full_rate(b""));
    }
}
