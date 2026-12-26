//! Read-only, fault-contained sampling of the calling thread's indexed TLS
//! slot and the two words at block `+0x1470` / `+0x1478`.
//!
//! Nothing here dereferences a title-addressed pointer directly. The TLS
//! array pointer (`gs:[0x58]`) is loaded as a value with inline asm, and so
//! is this thread's own TEB `LastStatusValue` (`gs:[0x1250]`). Every
//! TLS source range -- the slot in the array, and
//! `block + 0x1470 .. block + 0x1480` -- is first checked with `VirtualQuery`
//! (`MEM_COMMIT`, neither `PAGE_GUARD` nor `PAGE_NOACCESS`) and then read
//! with `ReadProcessMemory(GetCurrentProcess(), ..)` requiring the exact
//! byte count, so an unmapped or remapped page is a `None`/`false` here,
//! never a fault in this process.
//!
//! The only writes are to the host thread's own error state: restoring the
//! last-error value (`SetLastError`) and the raw TEB `LastStatusValue`
//! captured by [`HostErrorGuard`]. No title TLS slot or block byte is ever
//! written.
//!
//! The parent module gates this file to Windows x86_64; the `gs:` loads and
//! the `0x1470` offset below are only valid there.

#![allow(unsafe_code)]

use windows_sys::Win32::Foundation::{GetLastError, SetLastError};
use windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GRAPHICS_NOACCESS, PAGE_GUARD, PAGE_NOACCESS,
    VirtualQuery,
};
use windows_sys::Win32::System::Threading::GetCurrentProcess;

/// Offset of the sampled pair inside a TLS block.
const WORD_OFFSET: u64 = 0x1470;
/// Bytes sampled at [`WORD_OFFSET`]: the words at `+0x1470` and `+0x1478`.
const WORD_BYTES: usize = 16;

/// The calling thread's TLS array pointer (`TEB + 0x58`), as a value only.
/// The array itself is never dereferenced here; the slot inside it is read
/// through [`read_exact`].
fn tls_array() -> usize {
    let array: usize;
    // SAFETY: `gs` is this thread's TEB on Windows x86_64; a plain load of
    // the TLS array pointer field. The pointer is only used as an address
    // for a checked `ReadProcessMemory` below.
    unsafe {
        std::arch::asm!(
            "mov {}, gs:[0x58]",
            out(reg) array,
            options(nostack, readonly, preserves_flags)
        );
    }
    array
}

/// This thread's TEB `LastStatusValue` (`TEB + 0x1250`), read raw.
fn last_status_value() -> u32 {
    let status: u32;
    // SAFETY: `gs` is this thread's TEB on Windows x86_64; a plain load of
    // its own `LastStatusValue` field.
    unsafe {
        std::arch::asm!(
            "mov {0:e}, gs:[0x1250]",
            out(reg) status,
            options(nostack, readonly, preserves_flags)
        );
    }
    status
}

/// Restores this thread's TEB `LastStatusValue` (`TEB + 0x1250`). This is a
/// write to the host thread's own TEB field only, never to any title TLS
/// slot or block.
fn set_last_status_value(status: u32) {
    // SAFETY: `gs` is this thread's TEB on Windows x86_64; a plain store of
    // the `LastStatusValue` this thread held on entry.
    unsafe {
        std::arch::asm!(
            "mov gs:[0x1250], {0:e}",
            in(reg) status,
            options(nostack, preserves_flags)
        );
    }
}

/// Restores the calling thread's last error and last status on drop.
///
/// The parent callback holds one of these for the whole instrumentation, so
/// the title thread's error state survives the detour; [`sample`] and
/// [`read_exact`] take their own for the duration of each call.
pub(super) struct HostErrorGuard {
    last_error: u32,
    last_status: u32,
}

impl HostErrorGuard {
    /// Captures this thread's current last error and last status.
    pub(super) fn new() -> Self {
        // SAFETY: `GetLastError` only reads this thread's error field.
        let last_error = unsafe { GetLastError() };
        Self {
            last_error,
            last_status: last_status_value(),
        }
    }
}

impl Drop for HostErrorGuard {
    fn drop(&mut self) {
        // SAFETY: `SetLastError` only writes this thread's error field.
        unsafe { SetLastError(self.last_error) };
        set_last_status_value(self.last_status);
    }
}

/// One indexed-TLS sample: the block pointer found in the slot, and the two
/// words at `block + 0x1470` and `block + 0x1478`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Sample {
    pub array: u64,
    pub slot: u64,
    pub block: u64,
    pub plus_1470: u64,
    pub plus_1478: u64,
}

/// Copies exactly `out.len()` bytes from `address` into `out`, or returns
/// `false` having copied nothing complete. Used by the parent for its
/// mapped-prefix read as well as for the slot and word reads in [`sample`].
///
/// Every source region is checked with `VirtualQuery` first (`MEM_COMMIT`,
/// no guard page, no `PAGE_NOACCESS`) and read through
/// `ReadProcessMemory(GetCurrentProcess(), ..)` with an exact byte count,
/// so a bad, null, overflowing or vanished address is a `false`, never a
/// fault. An empty `out` succeeds without touching the source. The calling
/// thread's last error and last status are preserved.
pub(super) fn read_exact(address: usize, out: &mut [u8]) -> bool {
    let _host_errors = HostErrorGuard::new();
    if out.is_empty() {
        return true;
    }
    if address == 0 || address.checked_add(out.len()).is_none() {
        return false;
    }
    let mut done = 0usize;
    while done < out.len() {
        let at = match address.checked_add(done) {
            Some(at) => at,
            None => return false,
        };
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `VirtualQuery` only inspects the address `at` and fills
        // the local `info`; it does not touch the source range itself.
        let got = unsafe {
            VirtualQuery(
                at as *const _,
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if got < std::mem::size_of::<MEMORY_BASIC_INFORMATION>() {
            return false;
        }
        if info.State != MEM_COMMIT {
            return false;
        }
        let protect = info.Protect;
        if protect == 0
            || protect & PAGE_GUARD != 0
            || protect & PAGE_NOACCESS != 0
            || protect & PAGE_GRAPHICS_NOACCESS != 0
        {
            return false;
        }
        let region_start = info.BaseAddress as usize;
        let region_end = match region_start.checked_add(info.RegionSize) {
            Some(region_end) => region_end,
            None => return false,
        };
        if region_start > at || at >= region_end {
            return false;
        }
        // `chunk` is non-zero: `at < region_end` and `done < out.len()`.
        let chunk = (region_end - at).min(out.len() - done);
        let mut read = 0usize;
        // SAFETY: the destination is the caller's writable `out` slice at
        // offset `done`, `chunk` bytes long by construction. The source was
        // just checked committed and readable above, and the kernel (not a
        // direct dereference) reports it instead of faulting this process
        // if it vanished in between.
        let ok = unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                at as *const _,
                out[done..].as_mut_ptr().cast::<std::ffi::c_void>(),
                chunk,
                &mut read,
            )
        };
        if ok == 0 || read != chunk {
            return false;
        }
        done += chunk;
    }
    true
}

/// The collector lives in a large heap. Query just the field's page on each
/// read; retain the region checks for split fields and nonresident pages.
#[cfg(all(feature = "t3", target_env = "msvc"))]
pub(super) fn read_collector_field(address: usize, out: &mut [u8]) -> bool {
    use windows_sys::Win32::System::Memory::{PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY};
    use windows_sys::Win32::System::ProcessStatus::{K32QueryWorkingSetEx, PSAPI_WORKING_SET_EX_INFORMATION};

    if address < 0x10000 || !matches!(out.len(), 4 | 32) || address.checked_add(out.len()).is_none() {
        return false;
    }
    if address % 4096 + out.len() > 4096 {
        return read_exact(address, out);
    }
    let _host_errors = HostErrorGuard::new();
    let mut page = PSAPI_WORKING_SET_EX_INFORMATION { VirtualAddress: address as *mut _, ..Default::default() };
    // SAFETY: one initialized entry for this process. The source address is never dereferenced here.
    let queried = unsafe {
        K32QueryWorkingSetEx(GetCurrentProcess(), std::ptr::addr_of_mut!(page).cast(), size_of_val(&page) as u32)
    };
    // SAFETY: Flags is the integer view of the initialized working-set block.
    let flags = unsafe { page.VirtualAttributes.Flags };
    if queried == 0 || flags & 1 == 0 {
        return read_exact(address, out);
    }
    // PSAPI_WORKING_SET_EX_BLOCK: Win32Protection occupies bits 4..14, Bad is bit 31.
    let protection = ((flags >> 4) & 0x7ff) as u32;
    if flags & (1 << 31) != 0 || !matches!(protection, PAGE_READONLY | PAGE_READWRITE | PAGE_WRITECOPY) {
        return false;
    }
    let mut copied = 0;
    // SAFETY: the kernel checks the source again and writes at most out.len() bytes.
    unsafe {
        ReadProcessMemory(GetCurrentProcess(), address as *const _, out.as_mut_ptr().cast(), out.len(), &mut copied) != 0
            && copied == out.len()
    }
}

/// Samples the calling thread's TLS slot at `index`: the block pointer in
/// `gs:[0x58][index]` and the 16 bytes at `block + 0x1470`.
///
/// `None` for the `u32::MAX` sentinel index, a null TLS array, any checked
/// arithmetic overflow, a null block, or any range [`read_exact`] will not
/// copy exactly. The slot and the block words are read through
/// `ReadProcessMemory`, never dereferenced directly, and the calling
/// thread's last error and last status are preserved.
pub(super) fn sample(index: u32) -> Option<Sample> {
    let _host_errors = HostErrorGuard::new();
    if index == u32::MAX {
        return None;
    }
    let array = tls_array();
    let sampled = sample_at_array(index, array)?;
    if tls_array() != array {
        return None;
    }
    Some(sampled)
}

pub(super) fn sample_at_array(index: u32, array: usize) -> Option<Sample> {
    if index == u32::MAX {
        return None;
    }
    if array == 0 {
        return None;
    }
    let slot = array.checked_add((index as usize).checked_mul(8)?)?;
    let mut slot_bytes = [0u8; 8];
    if !read_exact(slot, &mut slot_bytes) {
        return None;
    }
    let block = u64::from_ne_bytes(slot_bytes);
    if block == 0 {
        return None;
    }
    let words = usize::try_from(block)
        .ok()?
        .checked_add(WORD_OFFSET as usize)?;
    let mut bytes = [0u8; WORD_BYTES];
    if !read_exact(words, &mut bytes) {
        return None;
    }
    // Confirm that sampling did not straddle a TLS-array replacement or a
    // changed selected block. This validates identity of the copied edge;
    // copied addresses still confer no object-lifetime or context lease.
    let mut slot_after = [0u8; 8];
    if !read_exact(slot, &mut slot_after) || slot_after != slot_bytes {
        return None;
    }
    Some(Sample {
        array: array as u64,
        slot: slot as u64,
        block,
        plus_1470: u64::from_ne_bytes(bytes[0..8].try_into().ok()?),
        plus_1478: u64::from_ne_bytes(bytes[8..16].try_into().ok()?),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(feature = "t3", target_env = "msvc"))]
    #[test]
    fn collector_fields_recheck_protection_on_every_read_and_preserve_guards() {
        use windows_sys::Win32::System::Memory::{MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect};

        // SAFETY: the two private test pages live until the final VirtualFree.
        let p = unsafe { VirtualAlloc(std::ptr::null(), 8192, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE) };
        assert!(!p.is_null());
        let second = p as usize + 4096;
        let mut bytes = [0u8; 32];
        assert!(read_collector_field(second, &mut bytes));
        unsafe { (second as *mut u32).write(123); }
        assert!(read_collector_field(second, &mut bytes[..4]));
        assert_eq!(bytes[..4], 123u32.to_ne_bytes());
        assert!(read_collector_field(second - 16, &mut bytes));
        assert_eq!(bytes[16..20], 123u32.to_ne_bytes());
        let mut old = 0;
        for protection in [PAGE_NOACCESS, PAGE_READWRITE | PAGE_GUARD] {
            assert_ne!(unsafe { VirtualProtect(second as *const _, 4096, protection, &mut old) }, 0);
            unsafe { SetLastError(1234); }
            set_last_status_value(5678);
            assert!(!read_collector_field(second, &mut bytes[..4]));
            assert!(!read_collector_field(second - 16, &mut bytes));
            assert_eq!(unsafe { GetLastError() }, 1234);
            assert_eq!(last_status_value(), 5678);
            let mut region = MEMORY_BASIC_INFORMATION::default();
            assert_ne!(unsafe { VirtualQuery(second as *const _, &mut region, size_of::<MEMORY_BASIC_INFORMATION>()) }, 0);
            assert_eq!(region.Protect, protection);
        }
        assert_ne!(unsafe { VirtualFree(p, 0, MEM_RELEASE) }, 0);
        assert!(!read_collector_field(0, &mut bytes));
        assert!(!read_collector_field(usize::MAX - 8, &mut bytes));
    }

    #[test]
    fn read_exact_copies_local_bytes() {
        let source: Vec<u8> = (0..32u8).collect();
        let mut out = [0u8; 32];
        assert!(read_exact(source.as_ptr() as usize, &mut out));
        assert_eq!(out, source.as_slice());

        // A sub-range of a local allocation too.
        let mut sub = [0u8; 8];
        assert!(read_exact((source.as_ptr() as usize) + 4, &mut sub));
        assert_eq!(sub, source[4..12]);
    }

    #[test]
    fn read_exact_rejects_null_invalid_and_overflow_without_faulting() {
        let mut out = [0u8; 16];
        assert!(!read_exact(0, &mut out));
        // Address 1 is in no committed region.
        assert!(!read_exact(1, &mut out));
        assert!(!read_exact(usize::MAX, &mut out));
        // `address + len` overflows.
        assert!(!read_exact(usize::MAX - 4, &mut out));
        assert_eq!(out, [0u8; 16]);
    }

    #[test]
    fn sample_rejects_the_sentinel_index() {
        assert_eq!(sample(u32::MAX), None);
    }

    #[test]
    fn indexed_capture_selects_saved_zero_and_nonzero_without_fallback() {
        let mut zero = vec![0u64; 0x1480 / 8];
        let mut selected = vec![0u64; 0x1480 / 8];
        zero[0x1470 / 8] = 0x1111;
        zero[0x1478 / 8] = 0x2222;
        selected[0x1470 / 8] = 0xaaaa;
        selected[0x1478 / 8] = 0xbbbb;
        let array = [zero.as_ptr() as usize, 0, selected.as_ptr() as usize];
        let address = array.as_ptr() as usize;
        let saved_zero = sample_at_array(0, address).unwrap();
        assert_eq!(
            (saved_zero.plus_1470, saved_zero.plus_1478),
            (0x1111, 0x2222)
        );
        let saved_two = sample_at_array(2, address).unwrap();
        assert_eq!((saved_two.plus_1470, saved_two.plus_1478), (0xaaaa, 0xbbbb));
        assert_eq!(saved_two.slot, (address + 16) as u64);
        assert_eq!(saved_two.block, selected.as_ptr() as u64);
        assert_eq!(sample_at_array(1, address), None);
        assert_eq!(sample_at_array(0, 0), None);
        assert_eq!(sample_at_array(u32::MAX, address), None);
        assert_eq!(zero[0x1478 / 8], 0x2222);
        assert_eq!(selected[0x1478 / 8], 0xbbbb);
    }

    #[test]
    fn host_error_guard_restores_last_error_and_status() {
        // SAFETY: plain sets of this (test-local) thread's own error state.
        unsafe { SetLastError(0x1234) };
        set_last_status_value(0x5678_9abc);
        {
            let _guard = HostErrorGuard::new();
            // SAFETY: as above.
            unsafe { SetLastError(0) };
            set_last_status_value(0);
        }
        // SAFETY: as above.
        let restored = unsafe { GetLastError() };
        assert_eq!(restored, 0x1234);
        assert_eq!(last_status_value(), 0x5678_9abc);
    }
}
