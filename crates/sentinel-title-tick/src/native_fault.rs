//! AV-only C SEH boundary. Other exceptions propagate; no recovery is claimed.

#![allow(unsafe_code)]

use core::ffi::{c_int, c_void};
use sentinel_plugin_abi::NativeCtx;

pub(super) type NativeGetter = unsafe extern "system" fn(*mut NativeCtx, *mut c_void);

#[repr(C)]
#[derive(Debug)]
pub(super) struct ViseFault {
    pub rip: usize,
    pub ctx: NativeCtx,
    pub cells: [u64; 16],
}

unsafe extern "system" {
    fn sentinel_vise_read(src: usize, out: *mut u8, len: usize) -> c_int;
    fn sentinel_t3_fault_call(
        function: NativeGetter,
        ctx: *mut NativeCtx,
        script: *mut c_void,
        fault: *mut ViseFault,
        owned_args: *const u64,
    ) -> c_int;
    #[cfg(test)]
    fn sentinel_fixture_model(ctx: *mut NativeCtx, script: *mut c_void);
    #[cfg(test)]
    fn sentinel_fixture_clean_getter(ctx: *mut NativeCtx, script: *mut c_void);
    #[cfg(test)]
    fn sentinel_fixture_null_write_getter(ctx: *mut NativeCtx, script: *mut c_void);
}

pub(super) unsafe fn vise_read(address: usize, out: &mut [u8]) -> bool {
    address >= 0x10000
        && out.len() <= 64 * 136
        && address.checked_add(out.len()).is_some()
        && unsafe { sentinel_vise_read(address, out.as_mut_ptr(), out.len()) != 0 }
}

fn word(address: usize) -> Option<usize> {
    let mut bytes = [0; 8];
    unsafe { vise_read(address, &mut bytes) }.then(|| usize::from_le_bytes(bytes))
}

fn helper<const N: usize>(base: usize, size: usize, rva: usize, expected: &[u8; N]) -> Option<usize> {
    if base == 0 || rva.checked_add(expected.len())? > size {
        return None;
    }
    let entry = base.checked_add(rva)?;
    let mut bytes = [0; N];
    (unsafe { vise_read(entry, &mut bytes) } && bytes == *expected).then_some(entry)
}

// The pinned getter walks 0x38-byte frames backwards until frame[0x18]
// is nonzero. Mirror that read with an explicit stack floor and step cap.
pub(super) unsafe fn vise_program(
    base: usize,
    size: usize,
    ctx: usize,
    spawn_tls_index: Option<u32>,
) -> Option<usize> {
    let vtable = word(ctx)?;
    if vtable < base || vtable.checked_add(0x28)? > base.checked_add(size)? {
        return None;
    }
    let getter = helper(
        base,
        size,
        0x003DD2E0,
        &[
            0x48, 0x8B, 0x41, 0x48, 0x48, 0x83, 0xC0, 0x38, 0x48, 0x83, 0x78, 0xE0, 0x00, 0x48,
            0x8D, 0x40, 0xC8, 0x74, 0xF5, 0x48, 0x8B, 0x40, 0x08, 0xC3,
        ],
    )?;
    if word(vtable + 0x20)? != getter {
        return None;
    }
    if spawn_tls_index.is_none() {
        task_helpers(base, size, None)?;
    }
    let floor = word(ctx.checked_add(0x40)?)?;
    let mut frame = word(ctx.checked_add(0x48)?)?;
    if floor < 0x10000 {
        return None;
    }
    for _ in 0..128 {
        if frame < floor {
            break;
        }
        if word(frame.checked_add(0x18)?)? != 0 {
            return word(frame + 8).filter(|p| *p >= 0x10000);
        }
        frame = frame.checked_sub(0x38)?;
    }
    None
}

fn task_helpers(base: usize, size: usize, spawn_tls_index: Option<u32>) -> Option<(usize, usize)> {
    const PIN_RVA: usize = 0x0381A110;
    const PIN_PREFIX: [u8; 24] = [
        0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x38, 0x48,
        0x89, 0xD7, 0x8B, 0x05, 0x06, 0xEA, 0x5E, 0x03, 0x65, 0x48,
    ];
    let pin = if spawn_tls_index.is_some_and(|index| index != 0) {
        let prefix: &[u8; 22] = PIN_PREFIX[..22].try_into().ok()?;
        helper(base, size, PIN_RVA, prefix)?
    } else {
        helper(base, size, PIN_RVA, &PIN_PREFIX)?
    };
    let unpin = helper(
        base,
        size,
        0x0205D410,
        &[
            0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xEC, 0x28, 0x83,
            0x39, 0x00, 0x48, 0x89, 0xCE, 0x0F, 0x84, 0xC4, 0x00, 0x00,
        ],
    )?;
    if let Some(index) = spawn_tls_index {
        verify_spawn_task_helpers(base, size, index)?;
    }
    Some((pin, unpin))
}

fn verify_tls_load(entry: usize, index: u32, register: u8) -> bool {
    let high = register >> 3;
    let low = register & 7;
    let mov = [0x65, 0x48 | (high << 2), 0x8B, (low << 3) | 4, 0x25, 0x58, 0, 0, 0];
    let mut call = [0; 9];
    if !unsafe { vise_read(entry, &mut call) } {
        return false;
    }
    if index == 0 {
        return call == mov;
    }
    // The loader's replacement must still select the observer's TLS slot.
    if call[0] != 0xe8 || call[5..] != [0x0f, 0x1f, 0x40, 0x00] {
        return false;
    }
    let rel = i32::from_le_bytes([call[1], call[2], call[3], call[4]]);
    let Some(target) = entry.checked_add(5).and_then(|end| end.checked_add_signed(rel as isize)) else {
        return false;
    };
    let Some(displacement) = index.checked_mul(8).and_then(|value| i32::try_from(value).ok()) else {
        return false;
    };
    let mut expected = [0; 18];
    expected[..9].copy_from_slice(&mov);
    expected[9..12].copy_from_slice(&[0x48 | (high << 2) | high, 0x8d, 0x80 | (low << 3) | low]);
    let mut offset = 12;
    if low == 4 {
        expected[offset] = 0x24;
        offset += 1;
    }
    expected[offset..offset + 4].copy_from_slice(&displacement.to_le_bytes());
    expected[offset + 4] = 0xc3;
    let length = offset + 5;
    let mut actual = [0; 18];
    (unsafe { vise_read(target, &mut actual[..length]) }) && actual[..length] == expected[..length]
}

#[rustfmt::skip]
fn verify_spawn_task_helpers(base: usize, size: usize, index: u32) -> Option<()> {
    // These are the selector calls and collector/state loads on the normal
    // paths of the two helpers, their arena switch, and the matching restore.
    let instructions: &[(usize, &[u8])] = &[
        (0x0381_A170, &[0xba, 0x02, 0x00, 0x00, 0x00, 0xe8, 0x96, 0xa9, 0xe2, 0xfc]),
        (0x0381_A14D, &[0x48, 0x8b, 0x00, 0x48, 0x8b, 0x98, 0x78, 0x14, 0x00, 0x00]),
        (0x0381_A204, &[0x48, 0x8b, 0x00, 0x4c, 0x8b, 0x80, 0x70, 0x14, 0x00, 0x00]),
        (0x0381_A2B0, &[0xe8, 0x6b, 0xa6, 0xe2, 0xfc]),
        (0x0205_D42E, &[0xba, 0x02, 0x00, 0x00, 0x00, 0xe8, 0xd8, 0x76, 0x5e, 0xfe]),
        (0x0205_D463, &[0x4c, 0x8d, 0x3d, 0x16, 0x67, 0xb6, 0x08]),
        (0x0205_D46A, &[0xbb, 0x88, 0x00, 0x00, 0x00]),
        (0x0205_D473, &[0x4c, 0x8d, 0xb0, 0x58, 0x14, 0x00, 0x00]),
        (0x0205_D47D, &[0x49, 0x03, 0x9c, 0xc7, 0xb8, 0x00, 0x00, 0x00]),
        (0x0205_D4AD, &[0x48, 0x8b, 0x00, 0x48, 0x8b, 0x88, 0x70, 0x14, 0x00, 0x00]),
        (0x0205_D4E8, &[0xe8, 0x33, 0x74, 0x5e, 0xfe]),
        (0x0064_4B4F, &[0x48, 0x8b, 0x01, 0x4c, 0x8d, 0xb8, 0x58, 0x14, 0x00, 0x00, 0x41, 0x8b, 0x07, 0x89, 0x06]),
        (0x0064_4B82, &[0x39, 0xf9, 0x0f, 0x84, 0x40, 0x01, 0x00, 0x00]),
        (0x0064_4CEE, &[0x41, 0x89, 0x3f]),
        (0x0064_4CFD, &[0x48, 0x8d, 0x0d, 0x7c, 0xee, 0x57, 0x0a, 0x48, 0x8b, 0xbc, 0xc1, 0xa0, 0x00, 0x00, 0x00]),
        (0x0064_4D36, &[0x48, 0x8b, 0x00, 0x48, 0x89, 0xb8, 0x70, 0x14, 0x00, 0x00]),
        (0x0064_495C, &[0x48, 0x8b, 0x00, 0x89, 0xb8, 0x58, 0x14, 0x00, 0x00]),
        (0x0064_4972, &[0x48, 0x8d, 0x0d, 0x07, 0xf2, 0x57, 0x0a, 0x4c, 0x8b, 0xb4, 0xc1, 0xa0, 0x00, 0x00, 0x00]),
        (0x0064_49AB, &[0x48, 0x8b, 0x00, 0x4c, 0x89, 0xb0, 0x70, 0x14, 0x00, 0x00]),
    ];
    for &(rva, expected) in instructions {
        let address = bounded_helper_address(base, size, rva, expected.len())?;
        let mut actual = [0; 16];
        let actual = &mut actual[..expected.len()];
        if !unsafe { vise_read(address, actual) } || actual != expected {
            return None;
        }
    }
    for (rva, register) in [
        (0x0381_A126, 2), (0x0381_A144, 0), (0x0381_A1D1, 1), (0x0381_A1EC, 0),
        (0x0205_D43E, 1), (0x0205_D45A, 12), (0x0205_D4A4, 0),
        (0x0064_4B28, 2), (0x0064_4B46, 1), (0x0064_4CD3, 1), (0x0064_4D12, 1), (0x0064_4D2D, 0),
        (0x0064_4933, 2), (0x0064_4953, 0), (0x0064_4987, 1), (0x0064_49A2, 0),
    ] {
        if !verify_tls_load(bounded_helper_address(base, size, rva, 9)?, index, register) {
            return None;
        }
    }
    Some(())
}

fn bounded_helper_address(base: usize, size: usize, rva: usize, len: usize) -> Option<usize> {
    base.checked_add(size)?;
    if base < 0x1_0000 || rva.checked_add(len)? > size {
        return None;
    }
    base.checked_add(rva)
}

pub(super) struct SpawnTaskHelpers(usize, usize);

pub(super) fn spawn_task_helpers(base: usize, size: usize, index: u32) -> Option<SpawnTaskHelpers> {
    let (pin, unpin) = task_helpers(base, size, Some(index))?;
    Some(SpawnTaskHelpers(pin, unpin))
}

impl SpawnTaskHelpers {
    pub(super) unsafe fn pin(self, holder: &mut [u64; 4], task: usize) -> bool {
        unsafe { call_pin(self.0, holder, task) }
    }

    pub(super) unsafe fn unpin(self, holder: &mut [u64; 4]) -> bool {
        unsafe { call_unpin(self.1, holder) }
    }
}

pub(super) unsafe fn vise_pin(
    base: usize,
    size: usize,
    holder: &mut [u64; 4],
    task: usize,
    spawn_tls_index: Option<u32>,
) -> bool {
    let Some((pin, _)) = task_helpers(base, size, spawn_tls_index) else {
        return false;
    };
    unsafe { call_pin(pin, holder, task) }
}

unsafe fn call_pin(pin: usize, holder: &mut [u64; 4], task: usize) -> bool {
    if task < 0x10000 || *holder != [0; 4] {
        return false;
    }
    unsafe {
        call(
            std::mem::transmute(pin),
            holder.as_mut_ptr().cast(),
            task as *mut c_void,
        )
    }
}

pub(super) unsafe fn vise_unpin(base: usize, size: usize, holder: &mut [u64; 4], spawn_tls_index: Option<u32>) -> bool {
    let Some((_, unpin)) = task_helpers(base, size, spawn_tls_index) else {
        return false;
    };
    unsafe { call_unpin(unpin, holder) }
}

unsafe fn call_unpin(unpin: usize, holder: &mut [u64; 4]) -> bool {
    if holder[0] as u32 == 0 {
        return false;
    }
    unsafe {
        call(
            std::mem::transmute(unpin),
            holder.as_mut_ptr().cast(),
            std::ptr::null_mut(),
        )
    }
}

/// # Safety
/// The function and argument storage must be valid for this synchronous call.
/// The target must not unwind across a Rust frame. A caught AV leaves unknown
/// partial effects, so the policy must retain storage and prohibit a retry.
pub(super) unsafe fn call(
    function: NativeGetter,
    ctx: *mut NativeCtx,
    script: *mut c_void,
) -> bool {
    unsafe { sentinel_t3_fault_call(function, ctx, script, std::ptr::null_mut(), std::ptr::null()) != 0 }
}

/// Same target contract as `call`, but only for persistent VISE storage.
pub(super) unsafe fn call_vise(
    function: NativeGetter,
    storage: &mut crate::vise_native::CallStorage,
    script: *mut c_void,
) -> Result<(), ViseFault> {
    let mut fault = ViseFault { rip: 0, ctx: storage.ctx, cells: [0; 16] };
    if unsafe {
        sentinel_t3_fault_call(function, &mut storage.ctx, script, &mut fault, storage.args.as_ptr())
    } != 0 {
        Ok(())
    } else {
        Err(fault)
    }
}

#[test]
fn vise_model_shape_and_av_rip() {
    use crate::vise_native::{ArgsBuilder, CallStorage, Handle, Native, RET_POISON};
    let mut args = ArgsBuilder::new();
    assert!(args.push_handle(Handle::new(0x1111222233334444, 0x5555666677778888)));
    let mut storage = Box::new(CallStorage::new());
    storage.prepare(Native::GetEntityModel, args.cells());
    let call_model = |storage: &mut CallStorage| unsafe {
        call_vise(sentinel_fixture_model, storage, std::ptr::null_mut())
    };
    call_model(&mut storage).unwrap();
    assert_eq!(storage.ret[0], 0xFEDCBA9876543210);
    assert_eq!(storage.ret[1..], RET_POISON[1..]);
    storage.ctx.ret_count = 2;
    let fault = call_model(&mut storage).unwrap_err();
    assert_ne!(fault.rip, 0);
    assert_eq!(fault.ctx.ret_count, 2);
    assert_eq!(&fault.cells[..2], args.cells());
    storage.ctx.ret_count = 1;
    storage.args[1] = 0;
    let fault = call_model(&mut storage).unwrap_err();
    assert_ne!(fault.rip, 0);
    assert_eq!(fault.cells[1], 0);
}

#[cfg(test)]
pub(super) fn fixture(fault: bool) -> NativeGetter {
    if fault {
        sentinel_fixture_null_write_getter
    } else {
        sentinel_fixture_clean_getter
    }
}

#[cfg(test)]
#[test]
fn vise_copy_checks_address_size_and_fault_boundary() {
    let value = 0x1234_5678_9ABC_DEF0usize;
    assert_eq!(word(&value as *const _ as usize), Some(value));
    assert_eq!(word(0), None);
    assert_eq!(word(usize::MAX), None);
    assert_eq!(word(usize::MAX - 0x1000), None);
    assert!(!unsafe { vise_read(&value as *const _ as usize, &mut [0; 8705]) });
}
