//! More recording constant blocks than the build's 32: 128 in all. Ported
//! from PengVIn (`crates/pengvin-game/src/recording_threads/blocks.rs`),
//! GPL-3.0-or-later. Installed only when `SENTINEL_RECORDING_BLOCKS=1`.
//!
//! The title's block allocator setup (`+0x5C5_FF00`) multiplies the count at
//! `+0xA94_3914` (32 when zero) by a block size (default `0x40000` when
//! `+0xA943910` is zero), so 96 more blocks ask for 24 MiB more at the
//! default size. The share call (`+0x43C_3A45` calls `+0x7D_1550` with
//! `blocks - 4` and the worker count) is intercepted to pass the stock
//! count to the title's share and add the 96 back to its spare count
//! (`+0x9C3_D7EC`).

/// `call +0x7D_1550` inside the block setup.
pub const SHARE_CALL: usize = 0x43C_3A45;
pub const SHARE: usize = 0x7D_1550;
/// The share function's spare count (u32), just before the moved
/// `subrender_rank_budget` table at `+0x9C3_D7F0`.
pub const SPARE: usize = 0x9C3_D7EC;
/// `mov eax, [rip+0x04CE39AC]` reading the block count at `+0xA94_3914`.
pub const BLOCKS_READ: usize = 0x5C5_FF62;
pub const BLOCKS_READER: [u8; 6] = [0x8B, 0x05, 0xAC, 0x39, 0xCE, 0x04];
pub const BLOCKS: usize = 0xA94_3914;
pub const BUILT_BLOCKS: u32 = 32;
pub const MORE_BLOCKS: u32 = 96;

/// The five bytes of `call target` at `rva`.
pub const fn call_bytes(rva: usize, target: usize) -> [u8; 5] {
    let displacement = (target as i64 - rva as i64 - 5) as i32;
    let [a, b, c, d] = displacement.to_le_bytes();
    [0xE8, a, b, c, d]
}

/// Whether `SENTINEL_RECORDING_BLOCKS` is `1` (default off).
pub fn opted_in(text: Option<&str>) -> bool {
    text.is_some_and(|t| t.trim() == "1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_share_call_is_the_one_the_build_has() {
        assert_eq!(
            call_bytes(SHARE_CALL, SHARE),
            [0xE8, 0x06, 0xDB, 0x40, 0xFC]
        );
    }

    #[test]
    fn the_switch_needs_a_one() {
        assert!(!opted_in(None));
        for off in ["", "0", "off", "true", " 01 "] {
            assert!(!opted_in(Some(off)), "{off:?}");
        }
        assert!(opted_in(Some("1")));
        assert!(opted_in(Some(" 1 ")));
    }
}
