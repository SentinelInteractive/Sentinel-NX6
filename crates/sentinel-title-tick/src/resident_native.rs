//! Windows x86-64 entry detour and retained trampoline for the resident seam.
//!
//! The native counter brackets Rust instrumentation and the original call.
//! Source removal also checks the whole shim's instruction-pointer range,
//! including the short intervals before increment and after decrement.
//! Trampoline code remains resident; the fence documents its residual
//! external thread-creation assumption.

#![allow(unsafe_code)]

use core::fmt;
#[cfg(test)]
use core::sync::atomic::{AtomicBool, AtomicU64};
use core::sync::atomic::{AtomicU8, AtomicUsize, Ordering};

use crate::resident::ResidentError;
use crate::{SUPPORTED_TITLE_ENTRY_BYTES, resident_sample::read_exact};

/// Rust-visible layout shared with the naked assembly wrapper.
///
/// Offsets are relative to the wrapper's local stack pointer plus `0x40`.
#[repr(C)]
pub(super) struct RawFrame {
    pub rax: u64,
    pub rcx: u64,
    pub rdx: u64,
    pub r8: u64,
    pub r9: u64,
    pub r10: u64,
    pub r11: u64,
    pub flags: u64,
    pub xmm: [[u8; 16]; 6],
    pub mxcsr: u32,
    pub pad: u32,
    pub token: u64,
}

const _: () = {
    assert!(core::mem::offset_of!(RawFrame, rax) == 0);
    assert!(core::mem::offset_of!(RawFrame, rcx) == 8);
    assert!(core::mem::offset_of!(RawFrame, rdx) == 16);
    assert!(core::mem::offset_of!(RawFrame, r8) == 24);
    assert!(core::mem::offset_of!(RawFrame, r9) == 32);
    assert!(core::mem::offset_of!(RawFrame, r10) == 40);
    assert!(core::mem::offset_of!(RawFrame, r11) == 48);
    assert!(core::mem::offset_of!(RawFrame, flags) == 56);
    assert!(core::mem::offset_of!(RawFrame, xmm) == 64);
    assert!(core::mem::offset_of!(RawFrame, mxcsr) == 160);
    assert!(core::mem::offset_of!(RawFrame, pad) == 164);
    assert!(core::mem::offset_of!(RawFrame, token) == 168);
    assert!(core::mem::size_of::<RawFrame>() == 176);
};

/// Published before the target bytes are changed. The assembly wrapper reads
/// this pointer directly, without a Rust call or a volatile register clobber.
#[unsafe(no_mangle)]
pub(super) static sentinel_title_tick_hook_trampoline: AtomicUsize = AtomicUsize::new(0);

/// Counts every thread from the first assembly instruction after the saved
/// entry flags until after the return callback and result-state restoration.
#[unsafe(no_mangle)]
static sentinel_title_tick_native_active: AtomicUsize = AtomicUsize::new(0);

static PATCH_STATE: AtomicU8 = AtomicU8::new(0);

#[cfg(test)]
static TEST_CAPTURE_ENABLED: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static TEST_CAPTURE: [AtomicU64; 44] = [const { AtomicU64::new(0) }; 44];
#[cfg(test)]
static TEST_CALLBACK_COUNT: AtomicUsize = AtomicUsize::new(0);
#[cfg(test)]
static TEST_ENTRY_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
fn capture_test_frame(frame: &RawFrame, phase: usize) {
    if !TEST_CAPTURE_ENABLED.load(Ordering::Acquire) {
        return;
    }
    let base = phase * 22;
    for (index, value) in [
        frame.rax,
        frame.rcx,
        frame.rdx,
        frame.r8,
        frame.r9,
        frame.r10,
        frame.r11,
        frame.flags,
    ]
    .into_iter()
    .enumerate()
    {
        TEST_CAPTURE[base + index].store(value, Ordering::Release);
    }
    for (index, pair) in frame.xmm.iter().enumerate() {
        TEST_CAPTURE[base + 8 + index * 2].store(
            u64::from_ne_bytes(pair[..8].try_into().unwrap()),
            Ordering::Release,
        );
        TEST_CAPTURE[base + 9 + index * 2].store(
            u64::from_ne_bytes(pair[8..].try_into().unwrap()),
            Ordering::Release,
        );
    }
    TEST_CAPTURE[base + 20].store(u64::from(frame.mxcsr), Ordering::Release);
    TEST_CAPTURE[base + 21].store(frame.token, Ordering::Release);
}

/// Complete entry-to-return native count. It remains nonzero after a native
/// nonlocal exit, conservatively preventing removal.
pub(super) fn active_count() -> usize {
    sentinel_title_tick_native_active.load(Ordering::Acquire)
}

/// A live patch and its registered unwind description. Its backing page is
/// intentionally never freed, including when this handle is dropped.
pub(super) struct NativePatch {
    target: usize,
    trampoline: usize,
    allocation: usize,
    removed: bool,
}

impl fmt::Debug for NativePatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NativePatch")
            .field("target", &format_args!("{:#x}", self.target))
            .field("trampoline", &format_args!("{:#x}", self.trampoline))
            .field("allocation", &format_args!("{:#x}", self.allocation))
            .field("active", &active_count())
            .field("retained", &true)
            .field("removed", &self.removed)
            .finish()
    }
}

impl NativePatch {
    /// Attempts restoration through the separate preallocated thread-fence
    /// helper. It checks observed-thread convergence, zero source debt and exact
    /// byte ownership under the fence's external-thread assumptions. Uncertainty
    /// returns retention or an error; cleanup errors never mark this patch removed.
    pub(super) fn try_remove(&mut self) -> Result<bool, ResidentError> {
        if self.removed {
            return Ok(true);
        }
        if active_count() != 0 {
            return Ok(false);
        }
        #[cfg(all(windows, target_arch = "x86_64"))]
        {
            let mut installed = [0u8; SUPPORTED_TITLE_ENTRY_BYTES.len()];
            installed[..6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
            installed[6..].copy_from_slice(&(native_entry_address() as u64).to_le_bytes());
            // SAFETY: the fence helper receives only the owned target/page
            // ranges and performs a checked, fail-retained restoration.
            let removed = {
                crate::resident_fence::try_restore(
                    self.target,
                    self.allocation,
                    PAGE_BYTES,
                    native_entry_address(),
                    native_entry_end_address(),
                    &installed,
                    &SUPPORTED_TITLE_ENTRY_BYTES,
                )?
            };
            if removed {
                self.removed = true;
                PATCH_STATE.store(3, Ordering::Release);
            }
            Ok(removed)
        }
        #[cfg(not(all(windows, target_arch = "x86_64")))]
        {
            Err(ResidentError::UnsupportedPlatform)
        }
    }
}

const PAGE_BYTES: usize = 0x1000;
const TRAMPOLINE_BYTES: usize = 28;
const RUNTIME_FUNCTION_OFFSET: usize = 0x40;
const UNWIND_INFO_OFFSET: usize = 0x80;

const UNWIND_INFO: [u8; 20] = [
    0x01, 0x0e, 0x08, 0x00, // version 1, 14-byte prologue, eight codes, no frame register
    0x0e, 0x52, // alloc_small 48 at code offset 14
    0x0a, 0x30, // push rbx at offset 10
    0x09, 0x50, // push rbp at offset 9
    0x08, 0x70, // push rdi at offset 8
    0x07, 0x60, // push rsi at offset 7
    0x06, 0xc0, // push r12 at offset 6
    0x04, 0xe0, // push r14 at offset 4
    0x02, 0xf0, // push r15 at offset 2
];

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows_impl {
    use super::*;
    use core::ffi::c_void;
    use core::ptr;
    use windows_sys::Win32::System::Diagnostics::Debug::{
        FlushInstructionCache, IMAGE_RUNTIME_FUNCTION_ENTRY, IMAGE_RUNTIME_FUNCTION_ENTRY_0,
        RtlAddFunctionTable, RtlDeleteFunctionTable,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_READWRITE, VirtualAlloc, VirtualFree, VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    const ABSOLUTE_JUMP: [u8; 6] = [0xff, 0x25, 0, 0, 0, 0];
    const PATCH_LENGTH: usize = SUPPORTED_TITLE_ENTRY_BYTES.len();

    unsafe extern "system" {
        fn sentinel_title_tick_native_entry();
        fn sentinel_title_tick_native_entry_end();
    }

    pub(super) fn native_entry_address() -> usize {
        sentinel_title_tick_native_entry as *const () as usize
    }

    pub(super) fn native_entry_end_address() -> usize {
        sentinel_title_tick_native_entry_end as *const () as usize
    }

    fn reset_prepatch_state() {
        PATCH_STATE.store(0, Ordering::Release);
    }

    unsafe fn release_unregistered(allocation: *mut c_void) {
        if !allocation.is_null() {
            // SAFETY: this page was allocated by VirtualAlloc in this module
            // and no function table references it on this path.
            let _ = unsafe { VirtualFree(allocation, 0, MEM_RELEASE) };
        }
    }

    /// Copies the exact pinned prefix and appends an absolute indirect jump
    /// back to the first untouched instruction.
    unsafe fn make_trampoline(allocation: *mut c_void, target: usize) -> usize {
        let base = allocation.cast::<u8>();
        // SAFETY: target bytes were checked using read_exact, and caller
        // prevents execution during installation.
        unsafe {
            ptr::copy_nonoverlapping(SUPPORTED_TITLE_ENTRY_BYTES.as_ptr(), base, PATCH_LENGTH);
            ptr::copy_nonoverlapping(ABSOLUTE_JUMP.as_ptr(), base.add(14), 6);
            ptr::write_unaligned(
                base.add(20).cast::<u64>(),
                target.wrapping_add(PATCH_LENGTH) as u64,
            );
        }
        allocation as usize
    }

    /// Registers the copied title prologue's exact Windows x64 unwind recipe.
    unsafe fn register_trampoline_unwind(
        allocation: *mut c_void,
    ) -> Result<*const IMAGE_RUNTIME_FUNCTION_ENTRY, ResidentError> {
        let base = allocation.cast::<u8>();
        let entry = unsafe {
            base.add(RUNTIME_FUNCTION_OFFSET)
                .cast::<IMAGE_RUNTIME_FUNCTION_ENTRY>()
        };
        let unwind = unsafe { base.add(UNWIND_INFO_OFFSET) };
        // SAFETY: all objects are in the owned writable allocation; the entry
        // and unwind bytes are naturally aligned as required by their formats.
        unsafe {
            ptr::write(
                entry,
                IMAGE_RUNTIME_FUNCTION_ENTRY {
                    BeginAddress: 0,
                    EndAddress: TRAMPOLINE_BYTES as u32,
                    Anonymous: IMAGE_RUNTIME_FUNCTION_ENTRY_0 {
                        UnwindInfoAddress: UNWIND_INFO_OFFSET as u32,
                    },
                },
            );
            ptr::copy_nonoverlapping(UNWIND_INFO.as_ptr(), unwind, UNWIND_INFO.len());
        }
        // SAFETY: entry and unwind info stay in the allocation for process
        // lifetime after a successful patch.
        if !unsafe { RtlAddFunctionTable(entry, 1, allocation as u64) } {
            return Err(ResidentError::UnwindRegistration);
        }
        Ok(entry.cast_const())
    }

    fn patch_bytes(destination: &mut [u8; PATCH_LENGTH], entry: usize) {
        destination[..6].copy_from_slice(&ABSOLUTE_JUMP);
        destination[6..].copy_from_slice(&(entry as u64).to_le_bytes());
    }

    /// Installs the 14-byte absolute entry detour. The caller guarantees that
    /// no title thread executes this site during the operation.
    pub(crate) unsafe fn install_site(target: usize) -> Result<NativePatch, ResidentError> {
        let mut observed = [0u8; PATCH_LENGTH];
        if target == 0
            || !read_exact(target, &mut observed)
            || observed != SUPPORTED_TITLE_ENTRY_BYTES
        {
            return Err(ResidentError::SiteBytesMismatch);
        }
        PATCH_STATE
            .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| ResidentError::AlreadyInstalled)?;

        // SAFETY: this block is private, page-sized and owned by the patch for
        // its process-lifetime residency.
        let allocation = unsafe {
            VirtualAlloc(
                ptr::null(),
                PAGE_BYTES,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        if allocation.is_null() {
            reset_prepatch_state();
            return Err(ResidentError::MemoryAllocation);
        }

        // SAFETY: `allocation` is writable and target prefix was validated.
        let trampoline = unsafe { make_trampoline(allocation, target) };
        // SAFETY: unwind records and code share the owned page.
        let function_table = match unsafe { register_trampoline_unwind(allocation) } {
            Ok(table) => table,
            Err(error) => {
                // SAFETY: registration failed, so no system unwind table
                // points into this block.
                unsafe { release_unregistered(allocation) };
                reset_prepatch_state();
                return Err(error);
            }
        };

        let mut old_allocation_protection = 0;
        // SAFETY: protect the private block after populating code and metadata.
        if unsafe {
            VirtualProtect(
                allocation,
                PAGE_BYTES,
                PAGE_EXECUTE_READ,
                &mut old_allocation_protection,
            )
        } == 0
        {
            // SAFETY: no source branch can reach this trampoline yet.
            if unsafe { RtlDeleteFunctionTable(function_table) } {
                unsafe { release_unregistered(allocation) };
            }
            reset_prepatch_state();
            return Err(ResidentError::MemoryProtection);
        }
        // SAFETY: flush the newly executable private code before publishing.
        if unsafe { FlushInstructionCache(GetCurrentProcess(), allocation, TRAMPOLINE_BYTES) } == 0
        {
            // SAFETY: no source branch can reach this trampoline yet.
            if unsafe { RtlDeleteFunctionTable(function_table) } {
                unsafe { release_unregistered(allocation) };
            }
            reset_prepatch_state();
            return Err(ResidentError::InstructionCache);
        }

        // Publication strictly precedes the site write.
        sentinel_title_tick_hook_trampoline.store(trampoline, Ordering::Release);
        let hook_entry = sentinel_title_tick_native_entry as *const () as usize;
        let mut patch = [0u8; PATCH_LENGTH];
        patch_bytes(&mut patch, hook_entry);

        let mut old_target_protection = 0;
        // SAFETY: target denotes the checked 14-byte entry and the caller
        // prevents title execution until this function returns.
        if unsafe {
            VirtualProtect(
                target as *const c_void,
                PATCH_LENGTH,
                PAGE_EXECUTE_READWRITE,
                &mut old_target_protection,
            )
        } == 0
        {
            sentinel_title_tick_hook_trampoline.store(0, Ordering::Release);
            // SAFETY: source was not changed; undo private dynamic unwind data.
            if unsafe { RtlDeleteFunctionTable(function_table) } {
                unsafe { release_unregistered(allocation) };
            }
            reset_prepatch_state();
            return Err(ResidentError::MemoryProtection);
        }

        let mut rechecked = [0u8; PATCH_LENGTH];
        if !read_exact(target, &mut rechecked) || rechecked != SUPPORTED_TITLE_ENTRY_BYTES {
            let mut ignored = 0;
            // SAFETY: no source write has happened; restore the exact old page
            // protection before returning.
            let restored = unsafe {
                VirtualProtect(
                    target as *const c_void,
                    PATCH_LENGTH,
                    old_target_protection,
                    &mut ignored,
                )
            } != 0;
            sentinel_title_tick_hook_trampoline.store(0, Ordering::Release);
            if unsafe { RtlDeleteFunctionTable(function_table) } {
                unsafe { release_unregistered(allocation) };
            }
            reset_prepatch_state();
            return Err(if restored {
                ResidentError::SiteBytesMismatch
            } else {
                ResidentError::MemoryProtection
            });
        }

        // SAFETY: exact fixed-size patch, site is writable and title execution
        // is excluded by the caller's install-site precondition.
        unsafe { ptr::copy_nonoverlapping(patch.as_ptr(), target as *mut u8, PATCH_LENGTH) };
        // SAFETY: the cache range is the exact modified entry.
        let flushed = unsafe {
            FlushInstructionCache(GetCurrentProcess(), target as *const c_void, PATCH_LENGTH)
        } != 0;
        let mut ignored = 0;
        // SAFETY: restore the exact protection returned for the entry pages.
        let restored = unsafe {
            VirtualProtect(
                target as *const c_void,
                PATCH_LENGTH,
                old_target_protection,
                &mut ignored,
            )
        } != 0;

        if !flushed || !restored {
            // The source may already be reachable. Do not deregister unwind
            // metadata or free its code; report retained uncertainty.
            PATCH_STATE.store(2, Ordering::Release);
            return Err(ResidentError::PatchRetained);
        }
        PATCH_STATE.store(2, Ordering::Release);
        Ok(NativePatch {
            target,
            trampoline,
            allocation: allocation as usize,
            removed: false,
        })
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use windows_impl::install_site;

#[cfg(all(windows, target_arch = "x86_64"))]
fn native_entry_address() -> usize {
    windows_impl::native_entry_address()
}

#[cfg(all(windows, target_arch = "x86_64"))]
fn native_entry_end_address() -> usize {
    windows_impl::native_entry_end_address()
}

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) unsafe fn install_site(_target: usize) -> Result<NativePatch, ResidentError> {
    Err(ResidentError::UnsupportedPlatform)
}

#[unsafe(no_mangle)]
extern "system" fn sentinel_title_tick_on_entry(frame: *mut RawFrame) {
    // SAFETY: the assembly wrapper supplies its aligned local RawFrame.
    let frame = unsafe { &mut *frame };
    #[cfg(test)]
    {
        TEST_CALLBACK_COUNT.fetch_add(1, Ordering::AcqRel);
        TEST_ENTRY_COUNT.fetch_add(1, Ordering::AcqRel);
        capture_test_frame(frame, 0);
    }
    crate::resident::on_entry(frame);
}

#[unsafe(no_mangle)]
extern "system" fn sentinel_title_tick_on_return(frame: *mut RawFrame) {
    // SAFETY: the assembly wrapper supplies its aligned local RawFrame.
    let frame = unsafe { &mut *frame };
    #[cfg(test)]
    {
        TEST_CALLBACK_COUNT.fetch_add(1, Ordering::AcqRel);
        capture_test_frame(frame, 1);
    }
    crate::resident::on_return(frame);
}

#[cfg(all(windows, target_arch = "x86_64"))]
core::arch::global_asm!(
    r#"
    .globl sentinel_title_tick_native_entry
    .seh_proc sentinel_title_tick_native_entry
sentinel_title_tick_native_entry:
    push r12
    .seh_pushreg r12
    push r13
    .seh_pushreg r13
    lea rsp, [rsp - 264]
    .seh_stackalloc 264
    .seh_endprologue

    // push/popfq and LEA preserve entry RFLAGS; capture them before lock inc.
    pushfq
    pop r12
    lock inc qword ptr [rip + sentinel_title_tick_native_active]

    // RawFrame begins at rsp+0x40. The first two outgoing stack-argument
    // slots remain separate from it; preserve their entire qwords verbatim.
    mov qword ptr [rsp + 0x40 + 0], rax
    mov qword ptr [rsp + 0x40 + 8], rcx
    mov qword ptr [rsp + 0x40 + 16], rdx
    mov qword ptr [rsp + 0x40 + 24], r8
    mov qword ptr [rsp + 0x40 + 32], r9
    mov qword ptr [rsp + 0x40 + 40], r10
    mov qword ptr [rsp + 0x40 + 48], r11
    mov qword ptr [rsp + 0x40 + 56], r12
    mov dword ptr [rsp + 0x40 + 164], 0
    mov qword ptr [rsp + 0x40 + 168], 0
    movdqu xmmword ptr [rsp + 0x40 + 64], xmm0
    movdqu xmmword ptr [rsp + 0x40 + 80], xmm1
    movdqu xmmword ptr [rsp + 0x40 + 96], xmm2
    movdqu xmmword ptr [rsp + 0x40 + 112], xmm3
    movdqu xmmword ptr [rsp + 0x40 + 128], xmm4
    movdqu xmmword ptr [rsp + 0x40 + 144], xmm5
    stmxcsr dword ptr [rsp + 0x40 + 160]
    mov rax, qword ptr [rsp + 0x140]
    mov qword ptr [rsp + 0x20], rax
    mov rax, qword ptr [rsp + 0x148]
    mov qword ptr [rsp + 0x28], rax

    lea rcx, [rsp + 0x40]
    call sentinel_title_tick_on_entry

    ldmxcsr dword ptr [rsp + 0x40 + 160]
    movdqu xmm0, xmmword ptr [rsp + 0x40 + 64]
    movdqu xmm1, xmmword ptr [rsp + 0x40 + 80]
    movdqu xmm2, xmmword ptr [rsp + 0x40 + 96]
    movdqu xmm3, xmmword ptr [rsp + 0x40 + 112]
    movdqu xmm4, xmmword ptr [rsp + 0x40 + 128]
    movdqu xmm5, xmmword ptr [rsp + 0x40 + 144]
    mov rcx, qword ptr [rsp + 0x40 + 8]
    mov rdx, qword ptr [rsp + 0x40 + 16]
    mov r8, qword ptr [rsp + 0x40 + 24]
    mov r9, qword ptr [rsp + 0x40 + 32]
    mov r10, qword ptr [rsp + 0x40 + 40]
    mov r11, qword ptr [rsp + 0x40 + 48]
    mov rax, qword ptr [rsp + 0x40 + 0]
    mov r12, qword ptr [rsp + 0x110]
    mov r13, qword ptr [rsp + 0x108]
    push qword ptr [rsp + 0x40 + 56]
    popfq
    call qword ptr [rip + sentinel_title_tick_hook_trampoline]

    // Snapshot every requested return-state value before any Rust call.
    mov qword ptr [rsp + 0x40 + 0], rax
    mov qword ptr [rsp + 0x40 + 8], rcx
    mov qword ptr [rsp + 0x40 + 16], rdx
    mov qword ptr [rsp + 0x40 + 24], r8
    mov qword ptr [rsp + 0x40 + 32], r9
    mov qword ptr [rsp + 0x40 + 40], r10
    mov qword ptr [rsp + 0x40 + 48], r11
    pushfq
    pop qword ptr [rsp + 0x40 + 56]
    movdqu xmmword ptr [rsp + 0x40 + 64], xmm0
    movdqu xmmword ptr [rsp + 0x40 + 80], xmm1
    movdqu xmmword ptr [rsp + 0x40 + 96], xmm2
    movdqu xmmword ptr [rsp + 0x40 + 112], xmm3
    movdqu xmmword ptr [rsp + 0x40 + 128], xmm4
    movdqu xmmword ptr [rsp + 0x40 + 144], xmm5
    stmxcsr dword ptr [rsp + 0x40 + 160]

    lea rcx, [rsp + 0x40]
    call sentinel_title_tick_on_return

    // No callback or Rust work follows this decrement. The shim remains
    // physically installed, so a concurrent remover still retains it.
    lock dec qword ptr [rip + sentinel_title_tick_native_active]
    ldmxcsr dword ptr [rsp + 0x40 + 160]
    movdqu xmm0, xmmword ptr [rsp + 0x40 + 64]
    movdqu xmm1, xmmword ptr [rsp + 0x40 + 80]
    movdqu xmm2, xmmword ptr [rsp + 0x40 + 96]
    movdqu xmm3, xmmword ptr [rsp + 0x40 + 112]
    movdqu xmm4, xmmword ptr [rsp + 0x40 + 128]
    movdqu xmm5, xmmword ptr [rsp + 0x40 + 144]
    mov rcx, qword ptr [rsp + 0x40 + 8]
    mov rdx, qword ptr [rsp + 0x40 + 16]
    mov r8, qword ptr [rsp + 0x40 + 24]
    mov r9, qword ptr [rsp + 0x40 + 32]
    mov r10, qword ptr [rsp + 0x40 + 40]
    mov r11, qword ptr [rsp + 0x40 + 48]
    mov rax, qword ptr [rsp + 0x40 + 0]
    push qword ptr [rsp + 0x40 + 56]
    popfq
    lea rsp, [rsp + 264]
    pop r13
    pop r12
    ret
    .globl sentinel_title_tick_native_entry_end
sentinel_title_tick_native_entry_end:
    .seh_endproc
"#
);

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[unsafe(no_mangle)]
static sentinel_title_tick_test_xmm_input: [[u8; 16]; 6] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [
        16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
    ],
    [
        32, 33, 34, 35, 36, 37, 38, 39, 40, 41, 42, 43, 44, 45, 46, 47,
    ],
    [
        48, 49, 50, 51, 52, 53, 54, 55, 56, 57, 58, 59, 60, 61, 62, 63,
    ],
    [
        64, 65, 66, 67, 68, 69, 70, 71, 72, 73, 74, 75, 76, 77, 78, 79,
    ],
    [
        80, 81, 82, 83, 84, 85, 86, 87, 88, 89, 90, 91, 92, 93, 94, 95,
    ],
];

#[cfg(all(test, windows, target_arch = "x86_64"))]
#[unsafe(no_mangle)]
static sentinel_title_tick_test_mxcsr: u32 = 0x1f80;

#[cfg(all(test, windows, target_arch = "x86_64"))]
core::arch::global_asm!(
    r#"
    .globl sentinel_title_tick_test_invoke
    .seh_proc sentinel_title_tick_test_invoke
sentinel_title_tick_test_invoke:
    push r12
    .seh_pushreg r12
    push r13
    .seh_pushreg r13
    sub rsp, 0x38
    .seh_stackalloc 56
    .seh_endprologue
    mov r12, rcx
    mov r13, rdx

    mov rcx, 0x1111222233334444
    mov rdx, 0x5555666677778888
    mov r8,  0x9999aaaabbbbcccc
    mov r9,  0xddddeeeeffff0001
    mov rax, 0x123456789abcdef0
    mov qword ptr [rsp + 0x20], rax
    mov rax, 0xfedcba9876543210
    mov qword ptr [rsp + 0x28], rax

    movdqu xmm0, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 0]
    movdqu xmm1, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 16]
    movdqu xmm2, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 32]
    movdqu xmm3, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 48]
    movdqu xmm4, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 64]
    movdqu xmm5, xmmword ptr [rip + sentinel_title_tick_test_xmm_input + 80]
    ldmxcsr dword ptr [rip + sentinel_title_tick_test_mxcsr]
    mov r10, 0x0a0b0c0d0e0f1011
    mov r11, 0x1a1b1c1d1e1f2021
    mov rax, 0x0123456789abcdef
    push 0x246
    popfq
    call r12

    // Capture the exact return state before any flag-changing instruction.
    mov qword ptr [r13 + 0], rax
    pushfq
    pop rax
    mov qword ptr [r13 + 8], rax
    mov qword ptr [r13 + 16], rcx
    mov qword ptr [r13 + 24], rdx
    mov qword ptr [r13 + 32], r8
    mov qword ptr [r13 + 40], r9
    mov qword ptr [r13 + 48], r10
    mov qword ptr [r13 + 56], r11
    movdqu xmmword ptr [r13 + 64], xmm0
    movdqu xmmword ptr [r13 + 80], xmm1
    movdqu xmmword ptr [r13 + 96], xmm2
    movdqu xmmword ptr [r13 + 112], xmm3
    movdqu xmmword ptr [r13 + 128], xmm4
    movdqu xmmword ptr [r13 + 144], xmm5
    stmxcsr dword ptr [r13 + 160]
    mov rax, qword ptr [r13 + 0]
    add rsp, 0x38
    pop r13
    pop r12
    ret
    .seh_endproc
"#
);

// Test-only nonlocal invoke: snapshots every caller nonvolatile register plus
// the entry stack pointer and this continuation into `buf` (ten qwords:
// rbx, rsi, rdi, rbp, r12, r13, r14, r15, entry_rsp, continuation) before
// overwriting r12/r13, then calls `target` with rcx = buf. A raw fixture body
// that restores rsp from the buffer and jumps to the continuation (the
// longjmp-style skip) lands below with rax holding its sentinel; the
// continuation restores all nonvolatiles from the snapshot regardless of what
// the shim or the skipped original epilogue would have restored, then returns
// directly to the Rust caller. No Rust frame is jumped over and no unwinding
// is involved on either path.
#[cfg(all(test, windows, target_arch = "x86_64"))]
core::arch::global_asm!(
    r#"
    .globl sentinel_title_tick_test_invoke_nonlocal
    .seh_proc sentinel_title_tick_test_invoke_nonlocal
sentinel_title_tick_test_invoke_nonlocal:
    push r12
    .seh_pushreg r12
    push r13
    .seh_pushreg r13
    sub rsp, 0x38
    .seh_stackalloc 56
    .seh_endprologue
    mov r10, rdx
    mov qword ptr [r10 + 0x00], rbx
    mov qword ptr [r10 + 0x08], rsi
    mov qword ptr [r10 + 0x10], rdi
    mov qword ptr [r10 + 0x18], rbp
    mov qword ptr [r10 + 0x20], r12
    mov qword ptr [r10 + 0x28], r13
    mov qword ptr [r10 + 0x30], r14
    mov qword ptr [r10 + 0x38], r15
    lea rax, [rsp + 0x48]
    mov qword ptr [r10 + 0x40], rax
    lea rax, [rip + sentinel_title_tick_test_invoke_nonlocal_continue]
    mov qword ptr [r10 + 0x48], rax
    mov r12, rcx
    mov r13, rdx
    mov rcx, rdx
    xor edx, edx
    xor r8, r8
    xor r9, r9
    call r12
    add rsp, 0x38
    pop r13
    pop r12
    ret
sentinel_title_tick_test_invoke_nonlocal_continue:
    mov r10, r13
    mov rbx, qword ptr [r10 + 0x00]
    mov rsi, qword ptr [r10 + 0x08]
    mov rdi, qword ptr [r10 + 0x10]
    mov rbp, qword ptr [r10 + 0x18]
    mov r12, qword ptr [r10 + 0x20]
    mov r14, qword ptr [r10 + 0x30]
    mov r15, qword ptr [r10 + 0x38]
    mov rsp, qword ptr [r10 + 0x40]
    mov r13, qword ptr [r10 + 0x28]
    ret
    .seh_endproc
"#
);

#[cfg(all(test, windows, target_arch = "x86_64"))]
mod tests {
    use super::*;
    use core::ptr;
    use windows_sys::Win32::System::Diagnostics::Debug::FlushInstructionCache;
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE, PAGE_READWRITE, VirtualAlloc,
        VirtualProtect,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;

    const BODY_STATE_OFFSET: usize = 0x300;
    const CALL_STATE_OFFSET: usize = 0x500;

    unsafe extern "system" {
        fn sentinel_title_tick_test_invoke(target: usize, output: usize) -> u64;
    }

    fn emit_rip_relative(code: &mut Vec<u8>, opcode: &[u8], target_offset: usize) {
        code.extend_from_slice(opcode);
        let next_instruction = SUPPORTED_TITLE_ENTRY_BYTES.len() + code.len() + 4;
        let displacement = target_offset as i32 - next_instruction as i32;
        code.extend_from_slice(&displacement.to_le_bytes());
    }

    fn fixture_body() -> Vec<u8> {
        let mut body = Vec::with_capacity(256);
        for (opcode, slot) in [
            (&[0x48, 0x89, 0x05][..], 0), // rax
            (&[0x48, 0x89, 0x0d][..], 1), // rcx
            (&[0x48, 0x89, 0x15][..], 2), // rdx
            (&[0x4c, 0x89, 0x05][..], 3), // r8
            (&[0x4c, 0x89, 0x0d][..], 4), // r9
            (&[0x4c, 0x89, 0x15][..], 5), // r10
            (&[0x4c, 0x89, 0x1d][..], 6), // r11
        ] {
            emit_rip_relative(&mut body, opcode, BODY_STATE_OFFSET + slot * 8);
        }
        for (index, modrm) in [0x05, 0x0d, 0x15, 0x1d, 0x25, 0x2d].into_iter().enumerate() {
            emit_rip_relative(
                &mut body,
                &[0xf3, 0x0f, 0x7f, modrm],
                BODY_STATE_OFFSET + 64 + index * 16,
            );
        }
        emit_rip_relative(&mut body, &[0x0f, 0xae, 0x1d], BODY_STATE_OFFSET + 160);
        emit_rip_relative(&mut body, &[0xf0, 0x48, 0xff, 0x05], 0x200);
        body.extend_from_slice(&[
            0x48, 0x89, 0xc8, // mov rax, rcx
            0x48, 0x01, 0xd0, // add rax, rdx
            0x4c, 0x01, 0xc0, // add rax, r8
            0x4c, 0x01, 0xc8, // add rax, r9
            0x48, 0x03, 0x84, 0x24, 0x90, 0, 0, 0, // add rax, [rsp+90h]
            0x48, 0x03, 0x84, 0x24, 0x98, 0, 0, 0, // add rax, [rsp+98h]
            0x48, 0x83, 0xc4, 0x30, // add rsp, 30h
            0x5b, 0x5d, 0x5f, 0x5e, // pop rbx/rbp/rdi/rsi
            0x41, 0x5c, 0x41, 0x5e, 0x41, 0x5f, // pop r12/r14/r15
            0xc3, // ret
        ]);
        body
    }

    fn captured(phase: usize, slot: usize) -> u64 {
        TEST_CAPTURE[phase * 22 + slot].load(Ordering::Acquire)
    }

    fn fixture_u64(fixture: *mut core::ffi::c_void, offset: usize) -> u64 {
        let mut bytes = [0u8; 8];
        assert!(read_exact(fixture as usize + offset, &mut bytes));
        u64::from_le_bytes(bytes)
    }

    #[test]
    fn trampoline_unwind_codes_describe_the_exact_copied_prologue() {
        assert_eq!(
            SUPPORTED_TITLE_ENTRY_BYTES,
            [
                0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x30,
            ]
        );
        assert_eq!(UNWIND_INFO[0..4], [1, 14, 8, 0]);
        assert_eq!(
            &UNWIND_INFO[4..],
            &[
                14, 0x52, 10, 0x30, 9, 0x50, 8, 0x70, 7, 0x60, 6, 0xc0, 4, 0xe0, 2, 0xf0,
            ]
        );
        assert_eq!(TRAMPOLINE_BYTES, 14 + 6 + 8);
    }

    #[test]
    fn native_entry_forwards_six_arguments_once() {
        // This fixture executes no title TLS. ROOT remains unset, so the
        // callback bridge is exercised without entering production sampling.
        let body = fixture_body();
        let fixture = unsafe {
            VirtualAlloc(
                ptr::null(),
                PAGE_BYTES,
                MEM_COMMIT | MEM_RESERVE,
                PAGE_READWRITE,
            )
        };
        assert!(!fixture.is_null());
        unsafe {
            ptr::copy_nonoverlapping(
                SUPPORTED_TITLE_ENTRY_BYTES.as_ptr(),
                fixture.cast::<u8>(),
                SUPPORTED_TITLE_ENTRY_BYTES.len(),
            );
            ptr::copy_nonoverlapping(
                body.as_ptr(),
                fixture.cast::<u8>().add(SUPPORTED_TITLE_ENTRY_BYTES.len()),
                body.len(),
            );
        }
        let mut old = 0;
        assert_ne!(
            unsafe { VirtualProtect(fixture, PAGE_BYTES, PAGE_EXECUTE_READWRITE, &mut old) },
            0
        );
        assert_ne!(
            unsafe {
                FlushInstructionCache(
                    GetCurrentProcess(),
                    fixture,
                    SUPPORTED_TITLE_ENTRY_BYTES.len() + body.len(),
                )
            },
            0
        );

        let mut patch = unsafe { install_site(fixture as usize) }.expect("fixture detour installs");
        let args = [
            0x1111_2222_3333_4444,
            0x5555_6666_7777_8888,
            0x9999_aaaa_bbbb_cccc,
            0xdddd_eeee_ffff_0001,
            0x1234_5678_9abc_def0,
            0xfedc_ba98_7654_3210,
        ];
        let expected = args.into_iter().fold(0u64, u64::wrapping_add);
        for value in &TEST_CAPTURE {
            value.store(0, Ordering::Release);
        }
        TEST_CALLBACK_COUNT.store(0, Ordering::Release);
        TEST_ENTRY_COUNT.store(0, Ordering::Release);
        TEST_CAPTURE_ENABLED.store(true, Ordering::Release);
        let result = unsafe {
            sentinel_title_tick_test_invoke(fixture as usize, fixture as usize + CALL_STATE_OFFSET)
        };
        TEST_CAPTURE_ENABLED.store(false, Ordering::Release);
        assert_eq!(result, expected);
        assert_eq!(
            unsafe { fixture.cast::<u64>().add(0x200 / 8).read_volatile() },
            1
        );
        assert_eq!(TEST_CALLBACK_COUNT.load(Ordering::Acquire), 2);
        assert_eq!(TEST_ENTRY_COUNT.load(Ordering::Acquire), 1);
        assert_eq!(active_count(), 0);

        let input_registers = [
            0x0123_4567_89ab_cdef,
            args[0],
            args[1],
            args[2],
            args[3],
            0x0a0b_0c0d_0e0f_1011,
            0x1a1b_1c1d_1e1f_2021,
        ];
        for (slot, expected) in input_registers.into_iter().enumerate() {
            assert_eq!(captured(0, slot), expected, "entry register slot {slot}");
            assert_eq!(
                fixture_u64(fixture, BODY_STATE_OFFSET + slot * 8),
                expected,
                "original body register slot {slot}"
            );
        }
        assert_eq!(captured(0, 21), 0, "fixture has no ROOT admission token");
        assert_eq!(
            captured(0, 7) & 0x8d5,
            0x44,
            "seeded entry arithmetic flags"
        );
        assert_eq!(captured(0, 20), 0x1f80, "entry MXCSR");
        let xmm_input = &sentinel_title_tick_test_xmm_input;
        for (index, bytes) in xmm_input.iter().enumerate() {
            let low = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            let high = u64::from_ne_bytes(bytes[8..].try_into().unwrap());
            assert_eq!(captured(0, 8 + index * 2), low, "entry xmm{index} low");
            assert_eq!(captured(0, 9 + index * 2), high, "entry xmm{index} high");
            let mut body_xmm = [0u8; 16];
            assert!(read_exact(
                fixture as usize + BODY_STATE_OFFSET + 64 + index * 16,
                &mut body_xmm
            ));
            assert_eq!(body_xmm, *bytes, "original body xmm{index}");
        }
        let mut body_mxcsr = [0u8; 4];
        assert!(read_exact(
            fixture as usize + BODY_STATE_OFFSET + 160,
            &mut body_mxcsr
        ));
        assert_eq!(u32::from_le_bytes(body_mxcsr), 0x1f80);

        // The original prefix's `sub rsp, 0x30` legitimately changes flags;
        // compare all other volatile return state against the captured raw
        // trampoline return, then ensure the shim exposes it unchanged.
        assert_eq!(captured(1, 0), expected, "raw original return RAX");
        assert_eq!(captured(1, 21), 0, "fixture has no ROOT return token");
        assert_eq!(fixture_u64(fixture, CALL_STATE_OFFSET), captured(1, 0));
        assert_eq!(fixture_u64(fixture, CALL_STATE_OFFSET + 8), captured(1, 7));
        for (output_slot, frame_slot) in (1..=6).enumerate() {
            assert_eq!(
                fixture_u64(fixture, CALL_STATE_OFFSET + 16 + output_slot * 8),
                captured(1, frame_slot),
                "return volatile register slot {frame_slot}"
            );
            assert_eq!(
                captured(1, frame_slot),
                input_registers[frame_slot],
                "unmodified volatile register slot {frame_slot}"
            );
        }
        for index in 0..12 {
            assert_eq!(
                fixture_u64(fixture, CALL_STATE_OFFSET + 64 + index * 8),
                captured(1, 8 + index),
                "return xmm qword {index}"
            );
            assert_eq!(
                captured(1, 8 + index),
                u64::from_ne_bytes(
                    xmm_input[index / 2][(index % 2) * 8..(index % 2) * 8 + 8]
                        .try_into()
                        .unwrap()
                ),
                "unchanged return xmm qword {index}"
            );
        }
        let mut call_mxcsr = [0u8; 4];
        assert!(read_exact(
            fixture as usize + CALL_STATE_OFFSET + 160,
            &mut call_mxcsr
        ));
        assert_eq!(u32::from_le_bytes(call_mxcsr), captured(1, 20) as u32);
        assert_eq!(captured(1, 20), 0x1f80, "unchanged return MXCSR");

        sentinel_title_tick_native_active.fetch_add(1, Ordering::AcqRel);
        assert!(
            !patch.try_remove().unwrap(),
            "active source debt must retain the patch"
        );
        let mut still_installed = [0u8; 14];
        assert!(read_exact(fixture as usize, &mut still_installed));
        assert_ne!(still_installed, SUPPORTED_TITLE_ENTRY_BYTES);
        sentinel_title_tick_native_active.fetch_sub(1, Ordering::AcqRel);
        let removed = patch.try_remove().expect("fence attempt returns a status");
        assert!(
            removed,
            "idle synthetic source must restore under the thread fence"
        );
        let mut restored = [0u8; 14];
        assert!(read_exact(fixture as usize, &mut restored));
        assert_eq!(restored, SUPPORTED_TITLE_ENTRY_BYTES);
        assert!(patch.try_remove().unwrap(), "removal is idempotent");
        let callback_count = TEST_CALLBACK_COUNT.load(Ordering::Acquire);
        let entry_count = TEST_ENTRY_COUNT.load(Ordering::Acquire);
        let result_after = unsafe {
            sentinel_title_tick_test_invoke(fixture as usize, fixture as usize + CALL_STATE_OFFSET)
        };
        assert_eq!(result_after, expected);
        assert_eq!(TEST_CALLBACK_COUNT.load(Ordering::Acquire), callback_count);
        assert_eq!(TEST_ENTRY_COUNT.load(Ordering::Acquire), entry_count);
        assert_eq!(
            unsafe { fixture.cast::<u64>().add(0x200 / 8).read_volatile() },
            2
        );
        assert_eq!(active_count(), 0);
        // Keep both the fixture page and patch-backed trampoline resident.
    }
}
