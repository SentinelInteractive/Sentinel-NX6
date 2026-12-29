//! Two places of build 1.0.2.1 that decide how much light and fog work the
//! title gives the card. Ported from PengVIn (GPL-3.0-or-later):
//! `apps/pengvin/src/shadows.rs` (`fast_lighting`) and its community patch
//! `4a9a805f` (`crates/pengvin-game/src/fog_size.rs`).
//!
//! Sun shadows: the cascade builder fills a record with, among others, the
//! smallest squared projected size a caster has in the two outer cascades.
//! Greater cutoffs leave small distant things out of those shadow maps.
//!
//! Fog: the volume system takes 3/8 of the render size for its ray march
//! images (1/2 with the title's full resolution setting, left alone here),
//! and every step after it takes its size from them.

/// The call of the mode test (`cascades_off(mode) -> bool`) after which the
/// builder publishes the record: rsi the record, `[rsp + 0xE0]` the cascade
/// count.
pub const PUBLISH_CALL: usize = 0x97_F542;
pub const PUBLISH_FUNCTION: usize = 0x53D_0280;

/// The cutoffs' offsets in the record: the third cascade's and the last's.
pub const CUTOFFS: [usize; 2] = [0x2EB0, 0x2EB4];
/// What they are multiplied by (squared sizes: about 7 and 10 times in length).
pub const SCALES: [f32; 2] = [48.0, 96.0];

/// Whether a record with this many cascades has both outer cutoffs.
pub fn has_outer(cascades: i32) -> bool {
    matches!(cascades, 3 | 4)
}

/// The cutoffs scaled; one that is no positive number is left as it is.
pub fn scaled(cutoffs: [f32; 2]) -> [f32; 2] {
    let mut out = cutoffs;
    for (cutoff, scale) in out.iter_mut().zip(SCALES) {
        if cutoff.is_finite() && *cutoff > 0.0 {
            *cutoff *= scale;
        }
    }
    out
}

/// The fog's (width, height) times 3 / 8, between the read of the render size
/// and the rounding both of its shares have in common.
pub const FOG_SHARE_AT: usize = 0x1EE_D9C9;
pub const FOG_SHARE: [u8; 27] = [
    0xC5, 0xF9, 0xFE, 0xC8, // vpaddd xmm1, xmm0, xmm0
    0xC5, 0xF9, 0xFE, 0xC1, // vpaddd xmm0, xmm0, xmm1
    0xC5, 0xF1, 0x72, 0xE0, 0x1F, // vpsrad xmm1, xmm0, 31
    0xC5, 0xF1, 0x72, 0xD1, 0x1D, // vpsrld xmm1, xmm1, 29
    0xC5, 0xF9, 0xFE, 0xC1, // vpaddd xmm0, xmm0, xmm1
    0xC5, 0xF9, 0x72, 0xE0, 0x03, // vpsrad xmm0, xmm0, 3
];

/// The same times 1/4 (`vpsrld xmm0, xmm0, 2`: sizes are positive), then nops.
pub fn fog_quarter() -> [u8; 27] {
    let mut code = [0x90; 27];
    code[..5].copy_from_slice(&[0xC5, 0xF9, 0x72, 0xD0, 0x02]);
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutoffs_grow_and_odd_ones_stay() {
        assert_eq!(scaled([0.5, 2.0]), [24.0, 192.0]);
        assert_eq!(scaled([0.0, -1.0]), [0.0, -1.0]);
        let odd = scaled([f32::NAN, f32::INFINITY]);
        assert!(odd[0].is_nan() && odd[1] == f32::INFINITY);
        assert!(has_outer(3) && has_outer(4) && !has_outer(2) && !has_outer(0));
    }

    #[test]
    fn the_quarter_fills_the_share() {
        let code = fog_quarter();
        assert_eq!(&code[..5], &[0xC5, 0xF9, 0x72, 0xD0, 0x02]);
        assert!(code[5..].iter().all(|&b| b == 0x90));
    }
}
