//! Append-only world tail for the managed host table.
//!
//! `HostApiV4` preserves the complete 208-byte `HostApiV3` prefix (which in
//! turn preserves the 128-byte V1 and 168-byte V2 prefixes), then adds a
//! separately versioned world extension at offsets 208..264. Existing
//! `native_size` (168) and `console_size` (208) are unchanged; only the V1
//! `prefix_size` advertises 264. A host advertising the V1, V2, or V3 prefix
//! is rejected before any world-tail bytes are read, and a disabled world
//! service simply leaves this tail absent. The tail is captured independently
//! of the native and console callbacks.
//!
//! All records are C-layout, little-endian, start with `size`/`version`, and
//! contain no pointers. Callbacks borrow their buffers only for the call and
//! preserve payload outputs on error.

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use core::ptr;

use crate::{ABI_VERSION_V1, AbiError, HostApiV1, HostApiV3, read_header};

pub const WORLD_VERSION_V1: u32 = 1;
/// Record version for opt-in GTA6 VISE queries, entity rows, and mutations.
/// The host table, owner, and entity reference use version 1.
pub const WORLD_VERSION_V2: u32 = 2;
/// Exact `reserved` value for a VISE row. The kind, model, position, heading,
/// rotation, health, existence, and speed are proven. Existence is implicit
/// in a successful row. `vehicle_speed` stores speed for every kind.
pub const WORLD_VISE_BASE_FIELDS_V2: u32 = 1;
/// Version 2 mutation operation that schedules or polls the fixed GTA6 VISE
/// player-heading probe. The request needs an issued ped reference and zero
/// `values` and `reserved`.
pub const WORLD_VISE_HEADING_PROBE_V2: u32 = 9;
pub const WORLD_OWNER_V1_SIZE: u32 = 24;
pub const WORLD_ENTITY_REF_V1_SIZE: u32 = 32;
pub const WORLD_ENTITY_V1_SIZE: u32 = 184;
pub const WORLD_QUERY_V1_SIZE: u32 = 24;
pub const WORLD_MUTATION_V1_SIZE: u32 = 64;
pub const HOST_API_V4_SIZE: usize = 264;
pub const WORLD_MAX_ENTITIES: u32 = 4096;
pub const WORLD_MAX_CALL_BYTES: u32 = 65536;
/// Maximum whole entity records in 65536 call bytes: floor(65536 / 184).
pub const WORLD_QUERY_PAGE_CAPACITY_V1: u32 = 356;

/// Stable i32 callback statuses. Values reuse the host numeric mapping.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldStatusV1 {
    Ok = 0,
    InvalidArgument = -1,
    NotFound = -2,
    Bounds = -4,
    Fault = -5,
    Unsupported = -6,
    BadState = -7,
    BadVersion = -15,
    StaleReference = -17,
    NotReady = -18,
    LimitExceeded = -19,
    SpawnBudgetExceeded = -20,
    StalledHit = -21,
}

impl WorldStatusV1 {
    pub const fn from_raw(value: i32) -> Option<Self> {
        match value {
            0 => Some(Self::Ok),
            -1 => Some(Self::InvalidArgument),
            -2 => Some(Self::NotFound),
            -4 => Some(Self::Bounds),
            -5 => Some(Self::Fault),
            -6 => Some(Self::Unsupported),
            -7 => Some(Self::BadState),
            -15 => Some(Self::BadVersion),
            -17 => Some(Self::StaleReference),
            -18 => Some(Self::NotReady),
            -19 => Some(Self::LimitExceeded),
            -20 => Some(Self::SpawnBudgetExceeded),
            -21 => Some(Self::StalledHit),
            _ => None,
        }
    }
}

/// Entity kind codes. `All` (0) is only the query wildcard; entity records
/// carry 1, 2, or 3.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldKindV1 {
    All = 0,
    Ped = 1,
    Vehicle = 2,
    Object = 3,
}

impl WorldKindV1 {
    pub const fn from_raw(value: u32) -> Option<Self> {
        match value {
            0 => Some(Self::All),
            1 => Some(Self::Ped),
            2 => Some(Self::Vehicle),
            3 => Some(Self::Object),
            _ => None,
        }
    }
}

/// Mutation operation codes, stored as raw u32 in `WorldMutationV1` so unknown
/// values can be rejected without constructing an enum.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorldMutationOperationV1 {
    SetPosition = 1,
    SetRotation = 2,
    SetHealth = 3,
    SetModel = 4,
    SetEngineRunning = 5,
    SetColors = 6,
    SetPhysicsActive = 7,
    Delete = 8,
}

impl WorldMutationOperationV1 {
    pub const fn from_raw(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::SetPosition),
            2 => Some(Self::SetRotation),
            3 => Some(Self::SetHealth),
            4 => Some(Self::SetModel),
            5 => Some(Self::SetEngineRunning),
            6 => Some(Self::SetColors),
            7 => Some(Self::SetPhysicsActive),
            8 => Some(Self::Delete),
            _ => None,
        }
    }
}

/// Host-issued owner capability. Each plugin generation opens its own owner
/// and closes it before unload; close permanently invalidates it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldOwnerV1 {
    pub size: u32,
    pub version: u32,
    pub id: u64,
    pub generation: u64,
}

impl Default for WorldOwnerV1 {
    fn default() -> Self {
        Self {
            size: WORLD_OWNER_V1_SIZE,
            version: WORLD_VERSION_V1,
            id: 0,
            generation: 0,
        }
    }
}

/// Owner-scoped entity reference, checked against the owner's issuance
/// registry on every operation.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldEntityRefV1 {
    pub size: u32,
    pub version: u32,
    pub id: u64,
    pub generation: u64,
    pub issuance: u64,
}

impl Default for WorldEntityRefV1 {
    fn default() -> Self {
        Self {
            size: WORLD_ENTITY_REF_V1_SIZE,
            version: WORLD_VERSION_V1,
            id: 0,
            generation: 0,
            issuance: 0,
        }
    }
}

/// Snapshot of one entity. `kind` and `status` are raw codes because unknown
/// values must be rejectable. In version 1, irrelevant kind fields are zero,
/// ped gender is 0 unknown, 1 male, 2 female, and booleans use u32 0/1.
/// Version 2 has the same layout. With [`WORLD_VISE_BASE_FIELDS_V2`] in
/// `reserved`, bytes for unavailable fields are zero.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WorldEntityV1 {
    pub size: u32,
    pub version: u32,
    pub id: u64,
    pub generation: u64,
    pub issuance: u64,
    pub kind: u32,
    pub status: i32,
    pub model_hash: u64,
    pub position: [f32; 3],
    pub rotation: [f32; 3],
    pub heading: f32,
    pub health: f32,
    pub max_health: f32,
    pub is_dead: u32,
    pub in_vehicle: u32,
    pub frozen: u32,
    pub vehicle_id: u64,
    pub vehicle_generation: u64,
    pub vehicle_issuance: u64,
    pub ped_gender: u32,
    pub ped_is_human: u32,
    pub ped_weapon_hash: u64,
    pub ped_armor: f32,
    pub vehicle_engine_running: u32,
    pub vehicle_is_plane: u32,
    pub vehicle_is_heli: u32,
    pub vehicle_is_bike: u32,
    pub vehicle_occupants: u32,
    pub vehicle_primary_color: u32,
    pub vehicle_secondary_color: u32,
    pub vehicle_speed: f32,
    pub object_is_fragment: u32,
    pub object_physics_active: u32,
    pub reserved: u32,
}

impl Default for WorldEntityV1 {
    fn default() -> Self {
        Self {
            size: WORLD_ENTITY_V1_SIZE,
            version: WORLD_VERSION_V1,
            id: 0,
            generation: 0,
            issuance: 0,
            kind: 0,
            status: WorldStatusV1::Ok as i32,
            model_hash: 0,
            position: [0.0; 3],
            rotation: [0.0; 3],
            heading: 0.0,
            health: 0.0,
            max_health: 0.0,
            is_dead: 0,
            in_vehicle: 0,
            frozen: 0,
            vehicle_id: 0,
            vehicle_generation: 0,
            vehicle_issuance: 0,
            ped_gender: 0,
            ped_is_human: 0,
            ped_weapon_hash: 0,
            ped_armor: 0.0,
            vehicle_engine_running: 0,
            vehicle_is_plane: 0,
            vehicle_is_heli: 0,
            vehicle_is_bike: 0,
            vehicle_occupants: 0,
            vehicle_primary_color: 0,
            vehicle_secondary_color: 0,
            vehicle_speed: 0.0,
            object_is_fragment: 0,
            object_physics_active: 0,
            reserved: 0,
        }
    }
}

/// Paginated enumeration request in ascending-id order. `kind` 0 means all
/// kinds; `capacity` and `offset` cannot exceed 4096.
/// Version 2 opts into VISE rows. It uses the same layout and requires zero
/// `reserved`. The wildcard requires all three kinds to be available.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldQueryV1 {
    pub size: u32,
    pub version: u32,
    pub kind: u32,
    pub offset: u32,
    pub capacity: u32,
    pub reserved: u32,
}

impl Default for WorldQueryV1 {
    fn default() -> Self {
        Self {
            size: WORLD_QUERY_V1_SIZE,
            version: WORLD_VERSION_V1,
            kind: WorldKindV1::All as u32,
            offset: 0,
            capacity: WORLD_QUERY_PAGE_CAPACITY_V1,
            reserved: 0,
        }
    }
}

/// One mutation against an issued entity reference. `values` packing is
/// per-operation: position/rotation use three f32 bit patterns, health one
/// finite nonnegative f32, model the low/high u32 of a nonzero u64, engine
/// running and physics active a single 0/1, and colors two u32 values.
/// Version 2 uses the same layout and supports [`WORLD_VISE_HEADING_PROBE_V2`].
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorldMutationV1 {
    pub size: u32,
    pub version: u32,
    pub entity: WorldEntityRefV1,
    pub operation: u32,
    pub reserved: u32,
    pub values: [u32; 4],
}

impl Default for WorldMutationV1 {
    fn default() -> Self {
        Self {
            size: WORLD_MUTATION_V1_SIZE,
            version: WORLD_VERSION_V1,
            entity: WorldEntityRefV1::default(),
            operation: 0,
            reserved: 0,
            values: [0; 4],
        }
    }
}

/// Open a new owner. On `Ok` writes a host-issued owner capability; on error
/// the output is not published. Disabled service returns `Unsupported`.
pub type WorldOpenV1Fn =
    unsafe extern "system" fn(ctx: *mut c_void, out_owner: *mut WorldOwnerV1) -> i32;

/// Read one entity snapshot for a live owner in the version of the issued row.
pub type WorldSnapshotV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    entity: *const WorldEntityRefV1,
    out: *mut WorldEntityV1,
) -> i32;

/// Enumerate one page of entities. `buffer_bytes` bounds the write; on `Ok`
/// `out_total` and `out_written` describe the full match and the page size.
/// The query and returned rows use the same version. VISE queries return
/// `NotReady` until publication or `Unsupported` when a requested kind is
/// unavailable. `LimitExceeded` reports a refused VISE capture budget.
/// An available kind may have no rows.
pub type WorldEntitiesV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    query: *const WorldQueryV1,
    out: *mut WorldEntityV1,
    buffer_bytes: u32,
    out_total: *mut u32,
    out_written: *mut u32,
) -> i32;

/// Apply one mutation to an issued entity of a live owner.
pub type WorldMutateV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    owner: *const WorldOwnerV1,
    mutation: *const WorldMutationV1,
) -> i32;

/// Close and permanently invalidate an owner.
pub type WorldCloseV1Fn =
    unsafe extern "system" fn(ctx: *mut c_void, owner: *const WorldOwnerV1) -> i32;

/// HostApiV1 + HostApiV2 native tail + HostApiV3 console tail + append-only
/// world tail. Set `v3.v2.v1.prefix_size` and `world_size` to
/// [`host_api_v4_prefix()`], keep `v3.v2.v1.version = ABI_VERSION_V1`, and
/// retain `native_size` (168) and `console_size` (208) unchanged. The world
/// service is captured independently of the native and console callbacks.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV4 {
    pub v3: HostApiV3,
    pub world_version: u32,
    pub world_size: u32,
    pub world_ctx: *mut c_void,
    pub world_open: Option<WorldOpenV1Fn>,
    pub world_snapshot: Option<WorldSnapshotV1Fn>,
    pub world_entities: Option<WorldEntitiesV1Fn>,
    pub world_mutate: Option<WorldMutateV1Fn>,
    pub world_close: Option<WorldCloseV1Fn>,
}

pub const fn host_api_v4_prefix() -> u32 {
    HOST_API_V4_SIZE as u32
}

/// Read and validate the world extension using only the advertised prefix.
/// A 128-byte V1, 168-byte V2, or 208-byte V3 host is rejected before any
/// world-tail bytes are read. A usable extension requires the exact world
/// version, a size covering this layout, a non-null world context, and all
/// five world callbacks. Native and console callbacks are not required here.
///
/// # Safety
/// A non-null pointer must be readable for the eight-byte ABI header and, once
/// its version and prefix are accepted, for [`HOST_API_V4_SIZE`] bytes
/// containing valid `HostApiV4` field representations. The storage must not
/// change during the read. Callback and context lifetimes remain the
/// caller's responsibility.
pub unsafe fn read_host_api_v4(host: *const HostApiV1) -> Result<HostApiV4, AbiError> {
    if host.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(host.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < HOST_API_V4_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: HOST_API_V4_SIZE as u32,
        });
    }
    let raw_ptr = host.cast::<HostApiV4>();
    let world_version = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).world_version)) };
    if world_version != WORLD_VERSION_V1 {
        return Err(AbiError::BadVersion(world_version));
    }
    let world_size = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).world_size)) };
    if (world_size as usize) < HOST_API_V4_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: world_size,
            need: HOST_API_V4_SIZE as u32,
        });
    }
    let raw = unsafe { ptr::read_unaligned(raw_ptr) };
    if raw.world_ctx.is_null()
        || raw.world_open.is_none()
        || raw.world_snapshot.is_none()
        || raw.world_entities.is_none()
        || raw.world_mutate.is_none()
        || raw.world_close.is_none()
    {
        return Err(AbiError::MissingRequired);
    }
    Ok(raw)
}

const _: () = {
    assert!(size_of::<WorldOwnerV1>() == WORLD_OWNER_V1_SIZE as usize);
    assert!(offset_of!(WorldOwnerV1, size) == 0);
    assert!(offset_of!(WorldOwnerV1, version) == 4);
    assert!(offset_of!(WorldOwnerV1, id) == 8);
    assert!(offset_of!(WorldOwnerV1, generation) == 16);

    assert!(size_of::<WorldEntityRefV1>() == WORLD_ENTITY_REF_V1_SIZE as usize);
    assert!(offset_of!(WorldEntityRefV1, size) == 0);
    assert!(offset_of!(WorldEntityRefV1, version) == 4);
    assert!(offset_of!(WorldEntityRefV1, id) == 8);
    assert!(offset_of!(WorldEntityRefV1, generation) == 16);
    assert!(offset_of!(WorldEntityRefV1, issuance) == 24);

    assert!(size_of::<WorldEntityV1>() == WORLD_ENTITY_V1_SIZE as usize);
    assert!(offset_of!(WorldEntityV1, size) == 0);
    assert!(offset_of!(WorldEntityV1, version) == 4);
    assert!(offset_of!(WorldEntityV1, id) == 8);
    assert!(offset_of!(WorldEntityV1, generation) == 16);
    assert!(offset_of!(WorldEntityV1, issuance) == 24);
    assert!(offset_of!(WorldEntityV1, kind) == 32);
    assert!(offset_of!(WorldEntityV1, status) == 36);
    assert!(offset_of!(WorldEntityV1, model_hash) == 40);
    assert!(offset_of!(WorldEntityV1, position) == 48);
    assert!(offset_of!(WorldEntityV1, rotation) == 60);
    assert!(offset_of!(WorldEntityV1, heading) == 72);
    assert!(offset_of!(WorldEntityV1, health) == 76);
    assert!(offset_of!(WorldEntityV1, max_health) == 80);
    assert!(offset_of!(WorldEntityV1, is_dead) == 84);
    assert!(offset_of!(WorldEntityV1, in_vehicle) == 88);
    assert!(offset_of!(WorldEntityV1, frozen) == 92);
    assert!(offset_of!(WorldEntityV1, vehicle_id) == 96);
    assert!(offset_of!(WorldEntityV1, vehicle_generation) == 104);
    assert!(offset_of!(WorldEntityV1, vehicle_issuance) == 112);
    assert!(offset_of!(WorldEntityV1, ped_gender) == 120);
    assert!(offset_of!(WorldEntityV1, ped_is_human) == 124);
    assert!(offset_of!(WorldEntityV1, ped_weapon_hash) == 128);
    assert!(offset_of!(WorldEntityV1, ped_armor) == 136);
    assert!(offset_of!(WorldEntityV1, vehicle_engine_running) == 140);
    assert!(offset_of!(WorldEntityV1, vehicle_is_plane) == 144);
    assert!(offset_of!(WorldEntityV1, vehicle_is_heli) == 148);
    assert!(offset_of!(WorldEntityV1, vehicle_is_bike) == 152);
    assert!(offset_of!(WorldEntityV1, vehicle_occupants) == 156);
    assert!(offset_of!(WorldEntityV1, vehicle_primary_color) == 160);
    assert!(offset_of!(WorldEntityV1, vehicle_secondary_color) == 164);
    assert!(offset_of!(WorldEntityV1, vehicle_speed) == 168);
    assert!(offset_of!(WorldEntityV1, object_is_fragment) == 172);
    assert!(offset_of!(WorldEntityV1, object_physics_active) == 176);
    assert!(offset_of!(WorldEntityV1, reserved) == 180);

    assert!(size_of::<WorldQueryV1>() == WORLD_QUERY_V1_SIZE as usize);
    assert!(offset_of!(WorldQueryV1, size) == 0);
    assert!(offset_of!(WorldQueryV1, version) == 4);
    assert!(offset_of!(WorldQueryV1, kind) == 8);
    assert!(offset_of!(WorldQueryV1, offset) == 12);
    assert!(offset_of!(WorldQueryV1, capacity) == 16);
    assert!(offset_of!(WorldQueryV1, reserved) == 20);

    assert!(size_of::<WorldMutationV1>() == WORLD_MUTATION_V1_SIZE as usize);
    assert!(offset_of!(WorldMutationV1, size) == 0);
    assert!(offset_of!(WorldMutationV1, version) == 4);
    assert!(offset_of!(WorldMutationV1, entity) == 8);
    assert!(offset_of!(WorldMutationV1, operation) == 40);
    assert!(offset_of!(WorldMutationV1, reserved) == 44);
    assert!(offset_of!(WorldMutationV1, values) == 48);

    assert!(
        WORLD_QUERY_PAGE_CAPACITY_V1 as usize
            == WORLD_MAX_CALL_BYTES as usize / size_of::<WorldEntityV1>()
    );
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(align_of::<WorldOwnerV1>() == 8);
    assert!(align_of::<WorldEntityRefV1>() == 8);
    assert!(align_of::<WorldEntityV1>() == 8);
    assert!(align_of::<WorldQueryV1>() == 4);
    assert!(align_of::<WorldMutationV1>() == 8);
    assert!(size_of::<Option<WorldOpenV1Fn>>() == 8);
    assert!(size_of::<Option<WorldSnapshotV1Fn>>() == 8);
    assert!(size_of::<Option<WorldEntitiesV1Fn>>() == 8);
    assert!(size_of::<Option<WorldMutateV1Fn>>() == 8);
    assert!(size_of::<Option<WorldCloseV1Fn>>() == 8);
    assert!(size_of::<HostApiV4>() == HOST_API_V4_SIZE);
    assert!(align_of::<HostApiV4>() == 8);
    assert!(offset_of!(HostApiV4, v3) == 0);
    assert!(offset_of!(HostApiV4, world_version) == 208);
    assert!(offset_of!(HostApiV4, world_size) == 212);
    assert!(offset_of!(HostApiV4, world_ctx) == 216);
    assert!(offset_of!(HostApiV4, world_open) == 224);
    assert!(offset_of!(HostApiV4, world_snapshot) == 232);
    assert!(offset_of!(HostApiV4, world_entities) == 240);
    assert!(offset_of!(HostApiV4, world_mutate) == 248);
    assert!(offset_of!(HostApiV4, world_close) == 256);
};

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{
        CONSOLE_HOST_EXTENSION_VERSION_V1, HostApiV1, HostApiV2, HostApiV3,
        NATIVE_HOST_EXTENSION_VERSION_V1, host_api_v1_prefix, host_api_v2_prefix,
        host_api_v3_prefix,
    };

    unsafe extern "system" fn dummy_open(_: *mut c_void, _: *mut WorldOwnerV1) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_snapshot(
        _: *mut c_void,
        _: *const WorldOwnerV1,
        _: *const WorldEntityRefV1,
        _: *mut WorldEntityV1,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_entities(
        _: *mut c_void,
        _: *const WorldOwnerV1,
        _: *const WorldQueryV1,
        _: *mut WorldEntityV1,
        _: u32,
        _: *mut u32,
        _: *mut u32,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_mutate(
        _: *mut c_void,
        _: *const WorldOwnerV1,
        _: *const WorldMutationV1,
    ) -> i32 {
        0
    }

    unsafe extern "system" fn dummy_close(_: *mut c_void, _: *const WorldOwnerV1) -> i32 {
        0
    }

    fn world_host() -> HostApiV4 {
        HostApiV4 {
            v3: HostApiV3 {
                v2: HostApiV2 {
                    v1: HostApiV1 {
                        version: ABI_VERSION_V1,
                        prefix_size: host_api_v4_prefix(),
                        log: None,
                        ctx: core::ptr::null_mut(),
                        title_base: 0,
                        title_path_ptr: core::ptr::null(),
                        title_path_len: 0,
                        original_hash: [0; 32],
                        native_call_readonly: None,
                        register_command: None,
                        unregister_command: None,
                        execute_command: None,
                        invoke_native: None,
                        drain_native_invokes: None,
                    },
                    native_version: NATIVE_HOST_EXTENSION_VERSION_V1,
                    native_size: host_api_v2_prefix(),
                    native_ctx: core::ptr::null_mut(),
                    call_native: None,
                    poll_native: None,
                    cancel_native: None,
                },
                console_version: CONSOLE_HOST_EXTENSION_VERSION_V1,
                console_size: host_api_v3_prefix(),
                console_ctx: core::ptr::null_mut(),
                console_print: None,
                console_is_open: None,
                console_request_open: None,
            },
            world_version: WORLD_VERSION_V1,
            world_size: host_api_v4_prefix(),
            world_ctx: core::ptr::NonNull::<u8>::dangling().as_ptr().cast(),
            world_open: Some(dummy_open),
            world_snapshot: Some(dummy_snapshot),
            world_entities: Some(dummy_entities),
            world_mutate: Some(dummy_mutate),
            world_close: Some(dummy_close),
        }
    }

    #[test]
    fn layout_sizes_and_offsets_match_proposal() {
        assert_eq!(size_of::<WorldOwnerV1>(), 24);
        assert_eq!(offset_of!(WorldOwnerV1, size), 0);
        assert_eq!(offset_of!(WorldOwnerV1, version), 4);
        assert_eq!(offset_of!(WorldOwnerV1, id), 8);
        assert_eq!(offset_of!(WorldOwnerV1, generation), 16);

        assert_eq!(size_of::<WorldEntityRefV1>(), 32);
        assert_eq!(offset_of!(WorldEntityRefV1, size), 0);
        assert_eq!(offset_of!(WorldEntityRefV1, version), 4);
        assert_eq!(offset_of!(WorldEntityRefV1, id), 8);
        assert_eq!(offset_of!(WorldEntityRefV1, generation), 16);
        assert_eq!(offset_of!(WorldEntityRefV1, issuance), 24);

        assert_eq!(size_of::<WorldEntityV1>(), 184);
        assert_eq!(offset_of!(WorldEntityV1, size), 0);
        assert_eq!(offset_of!(WorldEntityV1, version), 4);
        assert_eq!(offset_of!(WorldEntityV1, id), 8);
        assert_eq!(offset_of!(WorldEntityV1, generation), 16);
        assert_eq!(offset_of!(WorldEntityV1, issuance), 24);
        assert_eq!(offset_of!(WorldEntityV1, kind), 32);
        assert_eq!(offset_of!(WorldEntityV1, status), 36);
        assert_eq!(offset_of!(WorldEntityV1, model_hash), 40);
        assert_eq!(offset_of!(WorldEntityV1, position), 48);
        assert_eq!(offset_of!(WorldEntityV1, rotation), 60);
        assert_eq!(offset_of!(WorldEntityV1, heading), 72);
        assert_eq!(offset_of!(WorldEntityV1, health), 76);
        assert_eq!(offset_of!(WorldEntityV1, max_health), 80);
        assert_eq!(offset_of!(WorldEntityV1, is_dead), 84);
        assert_eq!(offset_of!(WorldEntityV1, in_vehicle), 88);
        assert_eq!(offset_of!(WorldEntityV1, frozen), 92);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_id), 96);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_generation), 104);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_issuance), 112);
        assert_eq!(offset_of!(WorldEntityV1, ped_gender), 120);
        assert_eq!(offset_of!(WorldEntityV1, ped_is_human), 124);
        assert_eq!(offset_of!(WorldEntityV1, ped_weapon_hash), 128);
        assert_eq!(offset_of!(WorldEntityV1, ped_armor), 136);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_engine_running), 140);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_is_plane), 144);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_is_heli), 148);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_is_bike), 152);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_occupants), 156);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_primary_color), 160);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_secondary_color), 164);
        assert_eq!(offset_of!(WorldEntityV1, vehicle_speed), 168);
        assert_eq!(offset_of!(WorldEntityV1, object_is_fragment), 172);
        assert_eq!(offset_of!(WorldEntityV1, object_physics_active), 176);
        assert_eq!(offset_of!(WorldEntityV1, reserved), 180);

        assert_eq!(size_of::<WorldQueryV1>(), 24);
        assert_eq!(offset_of!(WorldQueryV1, size), 0);
        assert_eq!(offset_of!(WorldQueryV1, version), 4);
        assert_eq!(offset_of!(WorldQueryV1, kind), 8);
        assert_eq!(offset_of!(WorldQueryV1, offset), 12);
        assert_eq!(offset_of!(WorldQueryV1, capacity), 16);
        assert_eq!(offset_of!(WorldQueryV1, reserved), 20);

        assert_eq!(size_of::<WorldMutationV1>(), 64);
        assert_eq!(offset_of!(WorldMutationV1, size), 0);
        assert_eq!(offset_of!(WorldMutationV1, version), 4);
        assert_eq!(offset_of!(WorldMutationV1, entity), 8);
        assert_eq!(offset_of!(WorldMutationV1, operation), 40);
        assert_eq!(offset_of!(WorldMutationV1, reserved), 44);
        assert_eq!(offset_of!(WorldMutationV1, values), 48);
        assert_eq!(
            offset_of!(WorldMutationV1, entity) + size_of::<WorldEntityRefV1>(),
            offset_of!(WorldMutationV1, operation)
        );

        assert_eq!(size_of::<HostApiV4>(), HOST_API_V4_SIZE);
        assert_eq!(offset_of!(HostApiV4, v3), 0);
        assert_eq!(offset_of!(HostApiV4, world_version), 208);
        assert_eq!(offset_of!(HostApiV4, world_size), 212);
        assert_eq!(offset_of!(HostApiV4, world_ctx), 216);
        assert_eq!(offset_of!(HostApiV4, world_open), 224);
        assert_eq!(offset_of!(HostApiV4, world_snapshot), 232);
        assert_eq!(offset_of!(HostApiV4, world_entities), 240);
        assert_eq!(offset_of!(HostApiV4, world_mutate), 248);
        assert_eq!(offset_of!(HostApiV4, world_close), 256);
        assert_eq!(host_api_v4_prefix(), 264);
    }

    #[test]
    fn defaults_have_valid_headers_and_query_page_capacity() {
        let owner = WorldOwnerV1::default();
        assert_eq!((owner.size, owner.version), (24, WORLD_VERSION_V1));
        assert_eq!((owner.id, owner.generation), (0, 0));

        let reference = WorldEntityRefV1::default();
        assert_eq!((reference.size, reference.version), (32, WORLD_VERSION_V1));
        assert_eq!(
            (reference.id, reference.generation, reference.issuance),
            (0, 0, 0)
        );

        let entity = WorldEntityV1::default();
        assert_eq!((entity.size, entity.version), (184, WORLD_VERSION_V1));
        assert_eq!(entity.kind, 0);
        assert_eq!(entity.status, WorldStatusV1::Ok as i32);
        assert_eq!(entity.position, [0.0; 3]);
        assert_eq!(entity.rotation, [0.0; 3]);
        assert_eq!(entity.reserved, 0);

        let query = WorldQueryV1::default();
        assert_eq!((query.size, query.version), (24, WORLD_VERSION_V1));
        assert_eq!(query.kind, WorldKindV1::All as u32);
        assert_eq!(query.offset, 0);
        assert_eq!(query.capacity, 356);
        assert_eq!(query.capacity, WORLD_QUERY_PAGE_CAPACITY_V1);
        assert_eq!(query.reserved, 0);

        let mutation = WorldMutationV1::default();
        assert_eq!((mutation.size, mutation.version), (64, WORLD_VERSION_V1));
        assert_eq!(mutation.entity, WorldEntityRefV1::default());
        assert_eq!(mutation.operation, 0);
        assert_eq!(mutation.reserved, 0);
        assert_eq!(mutation.values, [0; 4]);

        assert_eq!(WORLD_VERSION_V1, 1);
        assert_eq!(WORLD_MAX_ENTITIES, 4096);
        assert_eq!(WORLD_MAX_CALL_BYTES, 65536);
    }

    #[test]
    fn status_numeric_mapping_matches_proposal() {
        let cases = [
            (WorldStatusV1::Ok, 0),
            (WorldStatusV1::InvalidArgument, -1),
            (WorldStatusV1::NotFound, -2),
            (WorldStatusV1::Bounds, -4),
            (WorldStatusV1::Fault, -5),
            (WorldStatusV1::Unsupported, -6),
            (WorldStatusV1::BadState, -7),
            (WorldStatusV1::BadVersion, -15),
            (WorldStatusV1::StaleReference, -17),
            (WorldStatusV1::NotReady, -18),
            (WorldStatusV1::LimitExceeded, -19),
            (WorldStatusV1::SpawnBudgetExceeded, -20),
            (WorldStatusV1::StalledHit, -21),
        ];
        for (status, raw) in cases {
            assert_eq!(status as i32, raw);
            assert_eq!(WorldStatusV1::from_raw(raw), Some(status));
        }
        for unknown in [1, -3, -8, -16, -22] {
            assert_eq!(WorldStatusV1::from_raw(unknown), None);
        }
    }

    #[test]
    fn kind_and_operation_numeric_mappings_match_proposal() {
        assert_eq!(WorldKindV1::All as u32, 0);
        assert_eq!(WorldKindV1::Ped as u32, 1);
        assert_eq!(WorldKindV1::Vehicle as u32, 2);
        assert_eq!(WorldKindV1::Object as u32, 3);
        assert_eq!(WorldKindV1::from_raw(3), Some(WorldKindV1::Object));
        assert_eq!(WorldKindV1::from_raw(4), None);

        let operations = [
            (WorldMutationOperationV1::SetPosition, 1),
            (WorldMutationOperationV1::SetRotation, 2),
            (WorldMutationOperationV1::SetHealth, 3),
            (WorldMutationOperationV1::SetModel, 4),
            (WorldMutationOperationV1::SetEngineRunning, 5),
            (WorldMutationOperationV1::SetColors, 6),
            (WorldMutationOperationV1::SetPhysicsActive, 7),
            (WorldMutationOperationV1::Delete, 8),
        ];
        for (operation, raw) in operations {
            assert_eq!(operation as u32, raw);
            assert_eq!(WorldMutationOperationV1::from_raw(raw), Some(operation));
        }
        assert_eq!(WorldMutationOperationV1::from_raw(0), None);
        assert_eq!(WorldMutationOperationV1::from_raw(9), None);
    }

    #[test]
    fn rejects_null_bad_header_version_and_v1_v3_prefixes_before_tail_access() {
        #[repr(C)]
        struct Header {
            version: u32,
            prefix_size: u32,
        }

        assert_eq!(
            unsafe { read_host_api_v4(core::ptr::null()) }.err(),
            Some(AbiError::Null)
        );
        let mut header = Header {
            version: 2,
            prefix_size: host_api_v4_prefix(),
        };
        assert_eq!(
            unsafe { read_host_api_v4((&header as *const Header).cast()) }.err(),
            Some(AbiError::BadVersion(2))
        );
        header.version = ABI_VERSION_V1;
        for short in [
            host_api_v1_prefix(),
            host_api_v2_prefix(),
            host_api_v3_prefix(),
        ] {
            header.prefix_size = short;
            assert_eq!(
                unsafe { read_host_api_v4((&header as *const Header).cast()) }.err(),
                Some(AbiError::PrefixTooSmall {
                    got: short,
                    need: HOST_API_V4_SIZE as u32,
                })
            );
        }
        assert_eq!(host_api_v1_prefix(), 128);
        assert_eq!(host_api_v3_prefix(), 208);
    }

    #[test]
    fn validates_world_tail_version_size_and_required_callbacks() {
        let mut api = world_host();
        api.world_version = 2;
        assert_eq!(
            unsafe { read_host_api_v4((&api as *const HostApiV4).cast::<HostApiV1>()) }.err(),
            Some(AbiError::BadVersion(2))
        );
        api.world_version = WORLD_VERSION_V1;
        api.world_size = HOST_API_V4_SIZE as u32 - 1;
        assert_eq!(
            unsafe { read_host_api_v4((&api as *const HostApiV4).cast::<HostApiV1>()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: HOST_API_V4_SIZE as u32 - 1,
                need: HOST_API_V4_SIZE as u32,
            })
        );
        api.world_size = host_api_v4_prefix();
        for missing in 0..6 {
            let mut incomplete = api;
            match missing {
                0 => incomplete.world_ctx = core::ptr::null_mut(),
                1 => incomplete.world_open = None,
                2 => incomplete.world_snapshot = None,
                3 => incomplete.world_entities = None,
                4 => incomplete.world_mutate = None,
                _ => incomplete.world_close = None,
            }
            assert_eq!(
                unsafe { read_host_api_v4((&incomplete as *const HostApiV4).cast::<HostApiV1>()) }
                    .err(),
                Some(AbiError::MissingRequired)
            );
        }
        assert!(
            unsafe { read_host_api_v4((&api as *const HostApiV4).cast::<HostApiV1>()) }.is_ok()
        );
    }

    #[test]
    fn accepts_world_only_host_with_future_and_unaligned_prefix() {
        // The world host above has no native or console callbacks: the world
        // extension is captured independently of those tails.
        let mut api = world_host();
        api.v3.v2.v1.prefix_size += 8;
        api.world_size += 8;
        let mut bytes = [0u8; HOST_API_V4_SIZE + 1];
        let unaligned = unsafe { bytes.as_mut_ptr().add(1).cast::<HostApiV4>() };
        unsafe { core::ptr::write_unaligned(unaligned, api) };
        let read = unsafe { read_host_api_v4(unaligned.cast::<HostApiV1>()) }.unwrap();
        assert_eq!(read.v3.v2.v1.prefix_size, host_api_v4_prefix() + 8);
        assert_eq!(read.world_size, host_api_v4_prefix() + 8);
        assert_eq!(read.world_ctx, api.world_ctx);
        assert!(read.world_open.is_some());
        assert!(read.world_snapshot.is_some());
        assert!(read.world_entities.is_some());
        assert!(read.world_mutate.is_some());
        assert!(read.world_close.is_some());
        assert!(read.v3.v2.call_native.is_none());
        assert!(read.v3.console_print.is_none());
    }
}
