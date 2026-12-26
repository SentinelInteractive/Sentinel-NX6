//! Copied spawn ticket extension to the x64 managed host table.

use core::ffi::c_void;
use core::mem::{offset_of, size_of};
use core::ptr;

use crate::managed_native::NativeCallStatus;
use crate::{
    ABI_VERSION_V1, AbiError, HostApiV1, HostApiV5, WorldEntityRefV1, WorldOwnerV1, read_header,
};

pub const HOST_API_V6_SIZE: usize = 336;
pub const SPAWN_VERSION_V1: u32 = 1;
pub const SPAWN_MAX_TIMEOUT_MS: u32 = 60_000;
pub const SPAWN_MAX_OFFSET_METERS: f32 = 50.0;
/// Reserved entity ID for the current player slot. Its issuance changes with the handle.
pub const SPAWN_PLAYER_ENTITY_ID: u64 = u64::MAX;

pub const SPAWN_POLL_TICKET: u32 = 0;
pub const SPAWN_CANCEL_TICKET: u32 = 1;
pub const SPAWN_POLL_PLAYER: u32 = 2;
/// Validate the owner's previous player lookup by issuance without refreshing its age.
pub const SPAWN_VALIDATE_PLAYER: u32 = 3;

pub const SPAWN_MAY_HAVE_STARTED: u32 = 1;
pub const SPAWN_RETAINED: u32 = 2;
pub const SPAWN_DELETE_REQUESTED: u32 = 4;
pub const SPAWN_DELETE_MAY_HAVE_STARTED: u32 = 8;
pub const SPAWN_DELETE_RETAINED: u32 = 16;
/// A delete receipt has proven that this entity reference no longer resolves.
pub const SPAWN_ENTITY_GONE: u32 = 32;

pub const SPAWN_REQUEST_V1_SIZE: u32 = 40;
pub const SPAWN_RESULT_V1_SIZE: u32 = 112;

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnRequestV1 {
    pub size: u32,
    pub version: u32,
    /// 1 = ped, 2 = vehicle.
    pub kind: u32,
    pub timeout_ms: u32,
    pub model: u64,
    /// World-axis displacement from the player sampled by the owned hit.
    pub offset: [f32; 3],
    pub reserved: u32,
}

impl Default for SpawnRequestV1 {
    fn default() -> Self {
        Self {
            size: SPAWN_REQUEST_V1_SIZE,
            version: SPAWN_VERSION_V1,
            kind: 0,
            timeout_ms: 0,
            model: 0,
            offset: [0.0; 3],
            reserved: 0,
        }
    }
}

/// A transport success writes one complete receipt. `status` is the spawn
/// outcome. `delete_status` is meaningful only with `SPAWN_DELETE_REQUESTED`.
/// Deletion never replaces a terminal spawn receipt. The handle cells are
/// observations and must never be accepted back as an entity reference.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpawnResultV1 {
    pub size: u32,
    pub version: u32,
    pub ticket: u64,
    pub status: i32,
    pub delete_status: i32,
    pub kind: u32,
    pub flags: u32,
    pub model: u64,
    pub entity: WorldEntityRefV1,
    pub handle: [u64; 2],
    pub position: [f32; 3],
    pub health: i32,
    /// Observed heading in degrees. Zero when there is no entity readback.
    pub heading_degrees: f32,
    pub reserved: u32,
}

impl Default for SpawnResultV1 {
    fn default() -> Self {
        Self {
            size: SPAWN_RESULT_V1_SIZE,
            version: SPAWN_VERSION_V1,
            ticket: 0,
            status: NativeCallStatus::NotReady as i32,
            delete_status: 0,
            kind: 0,
            flags: 0,
            model: 0,
            entity: WorldEntityRefV1::default(),
            handle: [0; 2],
            position: [0.0; 3],
            health: 0,
            heading_degrees: 0.0,
            reserved: 0,
        }
    }
}

/// Each callback borrows caller buffers for the call only. Inputs and outputs
/// must be disjoint and readable for the header and, if valid, the full record.
/// Outputs must also be writable. The context is the retained V1 context.
pub type SpawnOpenV1Fn = unsafe extern "system" fn(*mut c_void, *mut WorldOwnerV1) -> i32;
pub type SpawnSubmitV1Fn = unsafe extern "system" fn(
    *mut c_void,
    *const WorldOwnerV1,
    *const SpawnRequestV1,
    *mut SpawnResultV1,
) -> i32;
pub type SpawnPollV1Fn = unsafe extern "system" fn(
    *mut c_void,
    *const WorldOwnerV1,
    u32,
    u64,
    *mut SpawnResultV1,
) -> i32;
pub type SpawnDeleteV1Fn = unsafe extern "system" fn(
    *mut c_void,
    *const WorldOwnerV1,
    *const WorldEntityRefV1,
    u32,
) -> i32;
pub type SpawnCloseV1Fn = unsafe extern "system" fn(*mut c_void, *const WorldOwnerV1) -> i32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV6 {
    pub v5: HostApiV5,
    pub spawn_version: u32,
    pub spawn_size: u32,
    pub spawn_open: Option<SpawnOpenV1Fn>,
    pub spawn_submit: Option<SpawnSubmitV1Fn>,
    pub spawn_poll: Option<SpawnPollV1Fn>,
    pub spawn_delete: Option<SpawnDeleteV1Fn>,
    pub spawn_close: Option<SpawnCloseV1Fn>,
}

pub const fn host_api_v6_prefix() -> u32 {
    HOST_API_V6_SIZE as u32
}

/// Read the spawn tail independently of the earlier optional extensions.
///
/// # Safety
/// A non-null pointer must be readable for the ABI header, and, if the
/// header admits V6, for all V6 fields with valid Rust representations.
/// The table must remain immutable for this read.
pub unsafe fn read_host_api_v6(host: *const HostApiV1) -> Result<HostApiV6, AbiError> {
    if host.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(host.cast()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    let need = host_api_v6_prefix();
    if prefix < need {
        return Err(AbiError::PrefixTooSmall { got: prefix, need });
    }
    let raw = host.cast::<HostApiV6>();
    let version = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw).spawn_version)) };
    if version != SPAWN_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    let size = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw).spawn_size)) };
    if size < need || size > prefix {
        return Err(AbiError::PrefixTooSmall {
            got: size.min(prefix),
            need: size.max(need),
        });
    }
    let api = unsafe { ptr::read_unaligned(raw) };
    if api.v5.v4.v3.v2.v1.ctx.is_null()
        || api.spawn_open.is_none()
        || api.spawn_submit.is_none()
        || api.spawn_poll.is_none()
        || api.spawn_delete.is_none()
        || api.spawn_close.is_none()
    {
        return Err(AbiError::MissingRequired);
    }
    Ok(api)
}

const _: () = {
    assert!(size_of::<SpawnRequestV1>() == SPAWN_REQUEST_V1_SIZE as usize);
    assert!(size_of::<SpawnResultV1>() == SPAWN_RESULT_V1_SIZE as usize);
    assert!(offset_of!(SpawnResultV1, entity) == 40);
    assert!(offset_of!(SpawnResultV1, handle) == 72);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<HostApiV6>() == HOST_API_V6_SIZE);
    assert!(offset_of!(HostApiV6, spawn_open) == 296);
    assert!(offset_of!(HostApiV6, spawn_close) == 328);
};
