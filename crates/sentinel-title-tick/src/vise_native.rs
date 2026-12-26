//! Typed GTA VI (1.0.2.1) native table verified from the VISE disassembly
//! catalog (`natives-verified-1.0.2.1.md`), plus the single internal invoker.
//!
//! The base, object lifecycle, and owned spawn entries are kept in invoker
//! order. Creator handlers return one task cell, never a native handle.
//! [`Native::CreateObject`] returns a 1-cell `u64` task result, never a
//! [`Handle`] (11 argument cells); [`Native::DeleteEntity`] takes a
//! pointer-to-16-byte-handle as its single `u64` cell. Both are typed here
//! with their accurate ABI; when they may be called at runtime is the
//! integrator's policy, not this table's.
//!
//! The old default `NATIVE_READERS` allowlist is untouched and separate.
//! Nothing here is reachable until the gate is explicitly enabled with
//! [`set_enabled`] (exact boolean; call it once before the observer is armed).
//! `invoke` exists only under `t3 + resident-t2 + windows + x86_64 + msvc`,
//! accepts an owned main-thread hit or a scoped Demo player dispatch. Both
//! re-verify the mapped entry bytes on every call.

#![allow(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};

/// 16-byte entity handle: two consecutive 64-bit cells.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Handle(pub [u64; 2]);

impl Handle {
    pub const fn new(lo: u64, hi: u64) -> Self {
        Self([lo, hi])
    }

    pub const fn from_cells(cells: [u64; 2]) -> Self {
        Self(cells)
    }

    pub const fn to_cells(self) -> [u64; 2] {
        self.0
    }

    pub const fn is_valid(self) -> bool {
        self.0[0] != 0 || self.0[1] != 0
    }
}

/// 16-byte 3D vector: `float x, y, z, pad` in two consecutive cells.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vector {
    pub x: f32,
    pub y: f32,
    pub z: f32,
    pub pad: f32,
}

impl Vector {
    pub const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z, pad: 0.0 }
    }

    pub const fn from_cells(cells: [u64; 2]) -> Self {
        Self {
            x: f32::from_bits(cells[0] as u32),
            y: f32::from_bits((cells[0] >> 32) as u32),
            z: f32::from_bits(cells[1] as u32),
            pad: f32::from_bits((cells[1] >> 32) as u32),
        }
    }

    pub const fn to_cells(self) -> [u64; 2] {
        [
            self.x.to_bits() as u64 | (self.y.to_bits() as u64) << 32,
            self.z.to_bits() as u64 | (self.pad.to_bits() as u64) << 32,
        ]
    }
}

const _: () = assert!(size_of::<Handle>() == 16);
const _: () = assert!(size_of::<Vector>() == 16);

/// One argument slot kind in a verified signature. `h` and `v3` are the
/// two-cell kinds; every other kind is one cell. `PtrHandle` holds the
/// address of caller-owned 16-byte handle storage in one `u64` cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArgKind {
    Handle,
    Vector3,
    PtrHandle,
    U64,
    I32,
    F32,
    Bool,
}

impl ArgKind {
    pub const fn cells(self) -> u32 {
        match self {
            Self::Handle | Self::Vector3 => 2,
            Self::PtrHandle | Self::U64 | Self::I32 | Self::F32 | Self::Bool => 1,
        }
    }
}

/// The return kind of a verified signature (`h`/`v3` return two cells;
/// `CREATE_OBJECT` returns one `u64` cell, not a handle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RetKind {
    None,
    Bool,
    I32,
    U32,
    F32,
    U64,
    Handle,
    Vector3,
}

impl RetKind {
    pub const fn cells(self) -> u32 {
        match self {
            Self::None => 0,
            Self::Handle | Self::Vector3 => 2,
            Self::Bool | Self::I32 | Self::U32 | Self::F32 | Self::U64 => 1,
        }
    }
}

/// Typed selector for [`ENTRIES`] and the object lifecycle helpers.
/// The first 23 discriminants follow the requested catalog order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Native {
    PlayerPedId,
    GetPlayerPed,
    GetEntityCoords,
    GetEntityRotation,
    GetEntityHeading,
    GetEntityHealth,
    GetEntityModel,
    GetEntitySpeed,
    GetEntityForwardVector,
    FreezeEntityPosition,
    SetEntityInvincible,
    SetEntityCoords,
    SetEntityHeading,
    SetEntityHealth,
    DeleteEntity,
    GetClosestVehicle,
    GetClosestObjectOfType,
    GetVehiclePedIsIn,
    IsPedInAnyVehicle,
    SetVehicleEngineOn,
    GetVehicleEngineHealth,
    CreateObject,
    DoesEntityExist,
    GetFrameCount,
    HasModelLoaded,
    IsThisModelAnObject,
    DoesEntityBelongToThisScript,
    DeleteObject,
    RequestModel,
    IsModelInCdimage,
    IsModelValid,
    IsModelAPed,
    IsModelAVehicle,
    SetModelAsNoLongerNeeded,
    CreatePed,
    CreatePedAsync,
    CreateVehicle,
    SetPedIntoVehicle,
    SetEntityCoordsNoOffset,
    IsEntityAPed,
    IsEntityAVehicle,
    GetVehicleNumberOfPassengers,
    GetPedInVehicleSeat,
    DeletePed,
    DeleteVehicle,
    SetVehicleAsNoLongerNeeded,
    SetEntityVisible,
    SetEntityAlpha,
    IsEntityVisible,
    GetEntityAlpha,
}

/// Verified facts for one native: exact name, embedded hash, handler RVA,
/// argument kinds, return kind and the VISE signature string.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeInfo {
    pub native: Native,
    pub name: &'static str,
    pub hash: u64,
    pub rva: u32,
    pub args: &'static [ArgKind],
    pub ret: RetKind,
    pub signature: &'static str,
}

impl NativeInfo {
    pub const fn arg_cells(self) -> u32 {
        let mut total = 0u32;
        let mut i = 0usize;
        while i < self.args.len() {
            total += self.args[i].cells();
            i += 1;
        }
        total
    }

    pub const fn ret_cells(self) -> u32 {
        self.ret.cells()
    }
}

use ArgKind::{Bool, F32, Handle as H, I32, PtrHandle, U64, Vector3 as V3};

/// The exact 22 requested natives plus supplementary `DoesEntityExist`, in
/// verifier order (supplementary last).
pub const ENTRIES: [NativeInfo; 23] = [
    NativeInfo {
        native: Native::PlayerPedId,
        name: "PLAYER::PLAYER_PED_ID",
        hash: 0x6471_F11F_F69D_8A77,
        rva: 0x0450_4480,
        args: &[],
        ret: RetKind::Handle,
        signature: "->h",
    },
    NativeInfo {
        native: Native::GetPlayerPed,
        name: "PLAYER::GET_PLAYER_PED",
        hash: 0x2DFE_46C8_D8A0_DAA1,
        rva: 0x0450_13E0,
        args: &[I32],
        ret: RetKind::Handle,
        signature: "i32->h",
    },
    NativeInfo {
        native: Native::GetEntityCoords,
        name: "ENTITY::GET_ENTITY_COORDS",
        hash: 0x6C66_0BB2_5792_A0F9,
        rva: 0x03C0_9D00,
        args: &[H, Bool],
        ret: RetKind::Vector3,
        signature: "h,b->v3",
    },
    NativeInfo {
        native: Native::GetEntityRotation,
        name: "ENTITY::GET_ENTITY_ROTATION",
        hash: 0x3CD3_4B70_1F63_5079,
        rva: 0x03C0_A7B0,
        args: &[H, I32],
        ret: RetKind::Vector3,
        signature: "h,i32->v3",
    },
    NativeInfo {
        native: Native::GetEntityHeading,
        name: "ENTITY::GET_ENTITY_HEADING",
        hash: 0x91D0_AAF8_3DCF_226A,
        rva: 0x03C0_9ED0,
        args: &[H],
        ret: RetKind::F32,
        signature: "h->f32",
    },
    NativeInfo {
        native: Native::GetEntityHealth,
        name: "ENTITY::GET_ENTITY_HEALTH",
        hash: 0x158C_3F08_7DC9_7878,
        rva: 0x03C0_9F50,
        args: &[H],
        ret: RetKind::I32,
        signature: "h->i32",
    },
    NativeInfo {
        native: Native::GetEntityModel,
        name: "ENTITY::GET_ENTITY_MODEL",
        hash: 0x6DEF_2C9A_2589_560C,
        rva: 0x03C0_A460,
        args: &[H],
        ret: RetKind::U64,
        signature: "h->u64",
    },
    NativeInfo {
        native: Native::GetEntitySpeed,
        name: "ENTITY::GET_ENTITY_SPEED",
        hash: 0x5ACC_207E_0494_5AEF,
        rva: 0x03C0_A900,
        args: &[H],
        ret: RetKind::F32,
        signature: "h->f32",
    },
    NativeInfo {
        native: Native::GetEntityForwardVector,
        name: "ENTITY::GET_ENTITY_FORWARD_VECTOR",
        hash: 0xA44F_6468_DBED_263F,
        rva: 0x03C0_9E60,
        args: &[H],
        ret: RetKind::Vector3,
        signature: "h->v3",
    },
    NativeInfo {
        native: Native::FreezeEntityPosition,
        name: "ENTITY::FREEZE_ENTITY_POSITION",
        hash: 0x294E_68AB_8261_0485,
        rva: 0x03C0_8A00,
        args: &[H, Bool],
        ret: RetKind::None,
        signature: "h,b->",
    },
    NativeInfo {
        native: Native::SetEntityInvincible,
        name: "ENTITY::SET_ENTITY_INVINCIBLE",
        hash: 0x3BD9_0347_5A3C_78C9,
        rva: 0x03C1_4370,
        args: &[H, Bool],
        ret: RetKind::None,
        signature: "h,b->",
    },
    NativeInfo {
        native: Native::SetEntityCoords,
        name: "ENTITY::SET_ENTITY_COORDS",
        hash: 0xF9F5_FD94_F97B_C258,
        rva: 0x03C1_3760,
        args: &[H, V3, Bool, Bool, Bool, Bool, F32],
        ret: RetKind::None,
        signature: "h,v3,b,b,b,b,f32->",
    },
    NativeInfo {
        native: Native::SetEntityHeading,
        name: "ENTITY::SET_ENTITY_HEADING",
        hash: 0xBA3B_9AE4_30D4_63F9,
        rva: 0x03C1_3B80,
        args: &[H, F32],
        ret: RetKind::None,
        signature: "h,f32->",
    },
    NativeInfo {
        native: Native::SetEntityHealth,
        name: "ENTITY::SET_ENTITY_HEALTH",
        hash: 0x7420_54EA_53D8_9812,
        rva: 0x03C1_3BE0,
        args: &[H, I32, H, Bool, Bool],
        ret: RetKind::None,
        signature: "h,i32,h,b,b->",
    },
    NativeInfo {
        // Single u64 cell: address of caller-owned 16-byte handle storage.
        native: Native::DeleteEntity,
        name: "ENTITY::DELETE_ENTITY",
        hash: 0x42E6_5B68_B32C_7387,
        rva: 0x03C0_6FF0,
        args: &[PtrHandle],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::GetClosestVehicle,
        name: "VEHICLE::GET_CLOSEST_VEHICLE",
        hash: 0xC9BA_E7E4_AD0B_A2FC,
        rva: 0x04A8_24C0,
        args: &[V3, F32, U64, I32],
        ret: RetKind::Handle,
        signature: "v3,f32,u64,i32->h",
    },
    NativeInfo {
        native: Native::GetClosestObjectOfType,
        name: "OBJECT::GET_CLOSEST_OBJECT_OF_TYPE",
        hash: 0xB6C9_BC96_1EBC_05DD,
        rva: 0x04C1_32F0,
        args: &[V3, F32, U64, Bool, Bool],
        ret: RetKind::Handle,
        signature: "v3,f32,u64,b,b->h",
    },
    NativeInfo {
        native: Native::GetVehiclePedIsIn,
        name: "PED::GET_VEHICLE_PED_IS_IN",
        hash: 0xE5D1_5782_9F6B_52FE,
        rva: 0x04BF_5050,
        args: &[H, Bool],
        ret: RetKind::Handle,
        signature: "h,b->h",
    },
    NativeInfo {
        native: Native::IsPedInAnyVehicle,
        name: "PED::IS_PED_IN_ANY_VEHICLE",
        hash: 0xE2DA_35F4_6685_4298,
        rva: 0x04BF_5E90,
        args: &[H, Bool, Bool, Bool],
        ret: RetKind::Bool,
        signature: "h,b,b,b->b",
    },
    NativeInfo {
        native: Native::SetVehicleEngineOn,
        name: "VEHICLE::SET_VEHICLE_ENGINE_ON",
        hash: 0x3465_D187_49B3_05EB,
        rva: 0x04A9_3160,
        args: &[H, Bool, Bool, Bool],
        ret: RetKind::None,
        signature: "h,b,b,b->",
    },
    NativeInfo {
        native: Native::GetVehicleEngineHealth,
        name: "VEHICLE::GET_VEHICLE_ENGINE_HEALTH",
        hash: 0xBC4D_DF7E_6F24_0053,
        rva: 0x04A8_65D0,
        args: &[H],
        ret: RetKind::F32,
        signature: "h->f32",
    },
    NativeInfo {
        // 11 argument cells, 1-cell u64 return (task result, not a handle).
        native: Native::CreateObject,
        name: "OBJECT::CREATE_OBJECT",
        hash: 0xB5D9_3148_0F97_5EE7,
        rva: 0x04C1_29C0,
        args: &[U64, V3, Bool, Bool, I32, Bool, Bool, I32, U64, I32],
        ret: RetKind::U64,
        signature: "u64,v3,b,b,i32,b,b,i32,u64,i32->u64",
    },
    NativeInfo {
        native: Native::DoesEntityExist,
        name: "ENTITY::DOES_ENTITY_EXIST",
        hash: 0xD1F0_E988_2BD4_2914,
        rva: 0x03C0_7510,
        args: &[H],
        ret: RetKind::Bool,
        signature: "h->b",
    },
];

// The model kind and ownership predicates come from the VISE streaming and
// entity disassembly shards for 1.0.2.1.
const OBJECT_LIFECYCLE_ENTRIES: [NativeInfo; 5] = [
    NativeInfo {
        native: Native::GetFrameCount,
        name: "MISC::GET_FRAME_COUNT",
        hash: 0x030E_FF3E_8820_56A7,
        rva: 0x03E8_5700,
        args: &[],
        ret: RetKind::I32,
        signature: "->i32",
    },
    NativeInfo {
        native: Native::HasModelLoaded,
        name: "STREAMING::HAS_MODEL_LOADED",
        hash: 0x622A_2E49_ED7C_4747,
        rva: 0x0446_95E0,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::IsThisModelAnObject,
        name: "STREAMING::_IS_THIS_MODEL_AN_OBJECT",
        hash: 0xF305_9961_D8B1_1E46,
        rva: 0x0446_05A0,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::DoesEntityBelongToThisScript,
        name: "ENTITY::DOES_ENTITY_BELONG_TO_THIS_SCRIPT",
        hash: 0x341E_CCCD_9DD4_E67F,
        rva: 0x03C0_74B0,
        args: &[H],
        ret: RetKind::Bool,
        signature: "h->b",
    },
    NativeInfo {
        native: Native::DeleteObject,
        name: "OBJECT::DELETE_OBJECT",
        hash: 0x78DD_3D9C_6CE6_EBD9,
        rva: 0x04C1_2DE0,
        args: &[PtrHandle],
        ret: RetKind::None,
        signature: "u64->",
    },
];

/// Native rows used by the owned ped/vehicle transaction.  These are
/// deliberately separate from [`Native::ALL`], which remains the historical
/// read-only catalog exposed to the old observer path. This is the exact
/// 22-entry spawn superset (the 18 owned rows plus the visibility/alpha
/// readback rows), in invoker order matching the [`Native`] discriminants.
const SPAWN_ENTRIES: [NativeInfo; 22] = [
    NativeInfo {
        native: Native::RequestModel,
        name: "STREAMING::REQUEST_MODEL",
        hash: 0x9DB9_03CF_05D7_01C5,
        rva: 0x0446_1060,
        args: &[U64],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::IsModelInCdimage,
        name: "STREAMING::IS_MODEL_IN_CDIMAGE",
        hash: 0x8E93_0071_290C_4928,
        rva: 0x0446_99E0,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::IsModelValid,
        name: "STREAMING::IS_MODEL_VALID",
        hash: 0xF848_F103_C6D3_7271,
        rva: 0x0445_F9B0,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::IsModelAPed,
        name: "STREAMING::IS_MODEL_A_PED",
        hash: 0x292E_8225_3C0F_6216,
        rva: 0x0446_04E0,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::IsModelAVehicle,
        name: "STREAMING::IS_MODEL_A_VEHICLE",
        hash: 0xD218_24F5_CAB0_9D98,
        rva: 0x0446_0540,
        args: &[U64],
        ret: RetKind::Bool,
        signature: "u64->b",
    },
    NativeInfo {
        native: Native::SetModelAsNoLongerNeeded,
        name: "STREAMING::SET_MODEL_AS_NO_LONGER_NEEDED",
        hash: 0xD742_B065_B526_9106,
        rva: 0x0446_0770,
        args: &[U64],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::CreatePed,
        name: "PED::CREATE_PED",
        hash: 0xC3A8_018F_37C8_3A00,
        rva: 0x04BC_8DC0,
        args: &[U64, V3, F32, Bool, Bool, I32, V3, Bool, H, I32],
        ret: RetKind::U64,
        signature: "u64,v3,f32,b,b,i32,v3,b,h,i32->u64",
    },
    NativeInfo {
        native: Native::CreatePedAsync,
        name: "PED::_CREATE_PED_OUTFIT_VARIANT",
        hash: 0x84FA_C91E_D5FE_7B56,
        rva: 0x04BC_8CF0,
        args: &[U64, V3, F32, Bool, Bool, Bool, U64, U64, I32, Bool, H, I32],
        ret: RetKind::U64,
        signature: "u64,v3,f32,b,b,b,u64,u64,i32,b,h,i32->u64",
    },
    NativeInfo {
        native: Native::CreateVehicle,
        name: "VEHICLE::CREATE_VEHICLE",
        hash: 0xE964_9529_58DE_F7B3,
        rva: 0x04A8_0260,
        args: &[U64, U64, U64, U64, V3, F32, U64, U64, U64, U64, U64, U64, I32],
        ret: RetKind::U64,
        signature: "u64,u64,u64,u64,v3,f32,u64,u64,u64,u64,u64,u64,i32->u64",
    },
    NativeInfo {
        native: Native::SetPedIntoVehicle,
        name: "PED::SET_PED_INTO_VEHICLE",
        hash: 0x61E3_F9C2_08A4_F29D,
        rva: 0x04BF_8EA0,
        args: &[H, H, I32],
        ret: RetKind::None,
        signature: "h,h,i32->",
    },
    NativeInfo {
        native: Native::SetEntityCoordsNoOffset,
        name: "ENTITY::SET_ENTITY_COORDS_NO_OFFSET",
        hash: 0x53E2_5C7A_DC65_CCAE,
        rva: 0x03C1_36D0,
        args: &[H, V3, Bool, Bool, Bool, F32],
        ret: RetKind::None,
        signature: "h,v3,b,b,b,f32->",
    },
    NativeInfo {
        native: Native::IsEntityAPed,
        name: "ENTITY::IS_ENTITY_A_PED",
        hash: 0xD225_B15A_307E_896E,
        rva: 0x03C0_D880,
        args: &[H],
        ret: RetKind::Bool,
        signature: "h->b",
    },
    NativeInfo {
        native: Native::IsEntityAVehicle,
        name: "ENTITY::IS_ENTITY_A_VEHICLE",
        hash: 0xA033_13B3_3C26_950B,
        rva: 0x03C0_D8E0,
        args: &[H],
        ret: RetKind::Bool,
        signature: "h->b",
    },
    NativeInfo {
        native: Native::GetVehicleNumberOfPassengers,
        name: "VEHICLE::GET_VEHICLE_NUMBER_OF_PASSENGERS",
        hash: 0x8832_864D_A60C_0E9A,
        rva: 0x04A8_3090,
        args: &[H],
        ret: RetKind::I32,
        signature: "h->i32",
    },
    NativeInfo {
        native: Native::GetPedInVehicleSeat,
        name: "VEHICLE::GET_PED_IN_VEHICLE_SEAT",
        hash: 0x8F49_AC99_44BF_22DD,
        rva: 0x04A8_5110,
        args: &[H, I32],
        ret: RetKind::Handle,
        signature: "h,i32->h",
    },
    NativeInfo {
        native: Native::DeletePed,
        name: "PED::DELETE_PED",
        hash: 0x066C_9A3A_33F1_0EBF,
        rva: 0x04BC_9280,
        args: &[PtrHandle],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::DeleteVehicle,
        name: "VEHICLE::DELETE_VEHICLE",
        hash: 0x73B5_8F07_1DF5_6F62,
        rva: 0x04A8_0530,
        args: &[PtrHandle],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::SetVehicleAsNoLongerNeeded,
        name: "ENTITY::SET_VEHICLE_AS_NO_LONGER_NEEDED",
        hash: 0xBE72_9DC6_9D64_058B,
        rva: 0x03C1_3060,
        args: &[PtrHandle],
        ret: RetKind::None,
        signature: "u64->",
    },
    NativeInfo {
        native: Native::SetEntityVisible,
        name: "ENTITY::SET_ENTITY_VISIBLE",
        hash: 0x37B2_7ED0_E86B_4B03,
        rva: 0x03C1_4F80,
        args: &[H, Bool],
        ret: RetKind::None,
        signature: "h,b->",
    },
    NativeInfo {
        native: Native::SetEntityAlpha,
        name: "ENTITY::SET_ENTITY_ALPHA",
        hash: 0xE261_8458_F208_96D4,
        rva: 0x03C1_2E30,
        args: &[H, I32, Bool],
        ret: RetKind::None,
        signature: "h,i32,b->",
    },
    NativeInfo {
        native: Native::IsEntityVisible,
        name: "ENTITY::IS_ENTITY_VISIBLE",
        hash: 0x805B_FB35_0036_9134,
        rva: 0x03C0_E7D0,
        args: &[H],
        ret: RetKind::Bool,
        signature: "h->b",
    },
    NativeInfo {
        native: Native::GetEntityAlpha,
        name: "ENTITY::GET_ENTITY_ALPHA",
        hash: 0xB050_D415_E44A_FE9D,
        rva: 0x03C0_97E0,
        args: &[H],
        ret: RetKind::I32,
        signature: "h->i32",
    },
];

impl Native {
    /// The requested catalog, in [`ENTRIES`] order (supplementary last).
    pub const ALL: [Self; 23] = [
        Self::PlayerPedId,
        Self::GetPlayerPed,
        Self::GetEntityCoords,
        Self::GetEntityRotation,
        Self::GetEntityHeading,
        Self::GetEntityHealth,
        Self::GetEntityModel,
        Self::GetEntitySpeed,
        Self::GetEntityForwardVector,
        Self::FreezeEntityPosition,
        Self::SetEntityInvincible,
        Self::SetEntityCoords,
        Self::SetEntityHeading,
        Self::SetEntityHealth,
        Self::DeleteEntity,
        Self::GetClosestVehicle,
        Self::GetClosestObjectOfType,
        Self::GetVehiclePedIsIn,
        Self::IsPedInAnyVehicle,
        Self::SetVehicleEngineOn,
        Self::GetVehicleEngineHealth,
        Self::CreateObject,
        Self::DoesEntityExist,
    ];

    /// Compatibility alias for the canonical [`Self::CreatePedAsync`]
    /// variant, kept so callers written against the outfit-variant name
    /// still resolve to the same native.
    #[allow(non_upper_case_globals)]
    pub const CreatePedOutfitVariant: Self = Self::CreatePedAsync;

    pub const fn info(self) -> NativeInfo {
        let index = self as usize;
        if index < ENTRIES.len() {
            ENTRIES[index]
        } else if index < ENTRIES.len() + OBJECT_LIFECYCLE_ENTRIES.len() {
            OBJECT_LIFECYCLE_ENTRIES[index - ENTRIES.len()]
        } else {
            SPAWN_ENTRIES[index - ENTRIES.len() - OBJECT_LIFECYCLE_ENTRIES.len()]
        }
    }

    pub const fn name(self) -> &'static str {
        self.info().name
    }

    pub const fn hash(self) -> u64 {
        self.info().hash
    }

    pub const fn rva(self) -> u32 {
        self.info().rva
    }

    pub const fn signature(self) -> &'static str {
        self.info().signature
    }

    pub const fn arg_cells(self) -> u32 {
        self.info().arg_cells()
    }

    pub const fn ret_cells(self) -> u32 {
        self.info().ret_cells()
    }
}

/// Argument cells for the catalog's direct `PED::CREATE_PED` form. The
/// final resource ID and the unread cell at +0x30 are both zero. This
/// describes the wrapper ABI for offline use. The invoker refuses it.
pub fn marshal_create_ped(model: u64, position: Vector, heading_radians: f32) -> [u64; 13] {
    let [xy, z] = position.to_cells();
    [model, xy, z, u64::from(heading_radians.to_bits()), 0, 0, 0, 0, 0, 1, 0, 0, 0]
}

#[cfg(all(feature = "t3", any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))))]
#[allow(dead_code)]
pub(crate) fn marshal_create_ped_outfit_variant(
    model: u64,
    position: Vector,
    heading_radians: f32,
    type_token: u32,
) -> [u64; 14] {
    let [xy, z] = position.to_cells();
    // The pinned title's outfit defaults include the signed field in cell 9.
    [
        model, xy, z, u64::from(heading_radians.to_bits()),
        1, 0, 1, 0, 0, u64::from(-15_793_149_i32 as u32), 1, 0, 0, u64::from(type_token),
    ]
}

#[cfg(all(feature = "t3", any(test, all(feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))))]
#[allow(dead_code)]
pub(crate) fn marshal_create_vehicle(
    model: u64,
    position: Vector,
    heading_radians: f32,
    type_token: u32,
) -> [u64; 14] {
    let [xy, z] = position.to_cells();
    [
        model, 0, 0, 0xFFFF_FFFF_0000_0000, xy, z,
        u64::from(heading_radians.to_bits()), 0x10100, 0, 0,
        0xBF80_0000_0000_0000, 0, 0, u64::from(type_token),
    ]
}

/// Fixed-size cell builder (max 16 cells), packing exactly as the verified
/// GTA VI ABI: `h`/`v3` take two cells, `i32`/`f32` zero-extend their low
/// 32 bits into one cell, `b` is 0/1, `u64` is verbatim. A push that would
/// overflow returns `false` and writes nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ArgsBuilder {
    cells: [u64; 16],
    len: u8,
}

impl ArgsBuilder {
    pub const fn new() -> Self {
        Self {
            cells: [0; 16],
            len: 0,
        }
    }

    pub const fn len(&self) -> usize {
        self.len as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn cells(&self) -> &[u64] {
        &self.cells[..self.len as usize]
    }

    fn push_one(&mut self, cell: u64) -> bool {
        if self.len >= 16 {
            return false;
        }
        self.cells[self.len as usize] = cell;
        self.len += 1;
        true
    }

    fn push_two(&mut self, lo: u64, hi: u64) -> bool {
        if self.len > 14 {
            return false;
        }
        self.cells[self.len as usize] = lo;
        self.cells[self.len as usize + 1] = hi;
        self.len += 2;
        true
    }

    /// `h`: the handle's two cells.
    pub fn push_handle(&mut self, handle: Handle) -> bool {
        self.push_two(handle.0[0], handle.0[1])
    }

    /// `v3`: packed `x|y<<32`, then `z|pad<<32`.
    pub fn push_vector3(&mut self, vector: Vector) -> bool {
        let cells = vector.to_cells();
        self.push_two(cells[0], cells[1])
    }

    /// One cell holding the address of a caller-owned, writable [`Handle`].
    /// The handle storage must remain valid for the synchronous delete call.
    pub fn push_ptr_handle(&mut self, addr: u64) -> bool {
        self.push_one(addr)
    }

    /// `u64`: one verbatim cell (model hashes, raw pointers).
    pub fn push_u64(&mut self, value: u64) -> bool {
        self.push_one(value)
    }

    /// `i32`: low 32 bits zero-extended.
    pub fn push_i32(&mut self, value: i32) -> bool {
        self.push_one(value as u32 as u64)
    }

    /// `f32`: bit pattern zero-extended.
    pub fn push_f32(&mut self, value: f32) -> bool {
        self.push_one(value.to_bits() as u64)
    }

    /// `b`: 1 or 0.
    pub fn push_bool(&mut self, value: bool) -> bool {
        self.push_one(u64::from(value))
    }
}

/// Outcome of one `invoke` call. `ret` holds the raw cells; only the low
/// dword is meaningful for `f32` and the high dword of the second `v3` cell
/// is padding. Cells past the native's return count are zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CallResult {
    pub status: Status,
    pub ret: [u64; 2],
}

impl CallResult {
    #[allow(dead_code)] // used by the cfg-gated invoker
    const fn refused(status: Status) -> Self {
        Self {
            status,
            ret: [0, 0],
        }
    }

    pub const fn ok(self) -> bool {
        matches!(self.status, Status::Ok)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The AV boundary returned normally; `ret` cells are as written.
    Ok,
    /// The explicit gate is off ([`enabled`] is false). Nothing was called.
    Disabled,
    /// `args.len()` did not equal the verified argument cell count.
    BadArgCount,
    /// The image range, readability, or branch-linked hash check failed
    /// before native dispatch.
    EntryRejected,
    /// The handler returned normally but the return storage did not
    /// validate. The handler may already have produced side effects.
    InvalidReturn,
    /// Access violation inside the native. Partial effects are unknown;
    /// the request must be retained and never retried.
    Faulted,
    /// An earlier fault retired the invoker before dispatch.
    Retired,
}

/// Per-cell poison sentinel written into every return cell before a call.
/// The x/y/z and scalar float dwords use distinct NaN payloads so finite
/// floats cannot match the markers. Tail cells are checked in full.
#[allow(dead_code)] // read by validation tests portably
pub(crate) const RET_POISON: [u64; 4] = [
    0x7FC0_1112_7FC0_1111,
    0xE11E_0BAD_7FC0_2222,
    0xE11E_0BAD_3333_3333,
    0xE11E_0BAD_4444_4444,
];

/// Persistent (heap) call storage owned by the caller (e.g. boxed by the
/// world source), never a stack buffer: an access violation inside the
/// handler must not unwind/drop the native argument/return storage, and
/// the storage remains process-owned afterwards. `invoke` repopulates the
/// arguments, poisons every return cell and re-points `ctx` into this
/// storage on every call, so moving the box before the call is fine.
#[cfg(feature = "t3")]
#[repr(C, align(32))]
pub(crate) struct CallStorage {
    pub(crate) args: [u64; 16],
    pub(crate) ret: [u64; 4],
    pub(crate) ctx: sentinel_plugin_abi::NativeCtx,
}

#[cfg(feature = "t3")]
impl CallStorage {
    pub(crate) fn prepare(&mut self, native: Native, args: &[u64]) {
        self.args.fill(0);
        self.args[..args.len()].copy_from_slice(args);
        self.ret = RET_POISON;
        self.ctx = sentinel_plugin_abi::NativeCtx {
            args: self.args.as_mut_ptr(),
            ret: self.ret.as_mut_ptr(),
            arg_count: native.arg_cells(),
            ret_count: native.ret_cells(),
        };
    }

    pub(crate) fn new() -> Self {
        Self {
            args: [0; 16],
            ret: [0; 4],
            ctx: sentinel_plugin_abi::NativeCtx {
                args: std::ptr::null_mut(),
                ret: std::ptr::null_mut(),
                arg_count: 0,
                ret_count: 0,
            },
        }
    }
}

#[cfg(feature = "t3")]
impl Default for CallStorage {
    fn default() -> Self {
        Self::new()
    }
}

/// SAFETY: `CallStorage` is allocated once (stable `Box`) before the
/// observer is armed and is only ever borrowed `&mut` through the owning
/// world-source state on an owned hit; it is never shared concurrently
/// (no `Sync` — the owner provides the synchronization). The raw pointers
/// inside `ctx` are re-pointed into this storage by `invoke` on every
/// call, so moving the box between calls cannot dangle them. `Send` is
/// required only so the owner can live in a `OnceLock`.
#[cfg(feature = "t3")]
unsafe impl Send for CallStorage {}

#[cfg(feature = "t3")]
const _: () = assert!(std::mem::align_of::<CallStorage>() == 32);

// The VEH producer copies only owned cells, never dereferences a possibly
// corrupted ctx.args. Formatting and I/O belong to the observer thread.
#[derive(Debug)]
struct Fault {
    native: Native,
    rip: usize,
    rva: Option<usize>,
    ctx: usize,
    args_ptr: usize,
    ret_ptr: usize,
    argc: u32,
    retc: u32,
    cells: [u64; 16],
}

static FIRST_FAULT: std::sync::OnceLock<Fault> = std::sync::OnceLock::new();

#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
static NATIVE_FAULTED: AtomicBool = AtomicBool::new(false);

#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn faulted() -> bool {
    NATIVE_FAULTED.load(Ordering::Acquire)
}

// Unlike a contained SEH fault, the title watchdog runs on another thread.
// Never dereference the title thread's mutable NativeCtx from that thread.
#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
static ACTIVE_ENTRY: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
static WATCHDOG: std::sync::OnceLock<(usize, u32)> = std::sync::OnceLock::new();
const WATCHDOG_RVA: usize = 0x23cf683;

#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn note_watchdog(base: usize, rip: usize) {
    if enabled() && rip.checked_sub(base) == Some(WATCHDOG_RVA) {
        NATIVE_FAULTED.store(true, Ordering::Release);
        let _ = WATCHDOG.set((rip, ACTIVE_ENTRY.load(Ordering::Acquire)));
    }
}

/// Drain the first contained native AV once. The capture stops on a fault.
pub fn write_fault(out: &mut impl std::io::Write) -> std::io::Result<()> {
    static WATCHDOG_WRITTEN: AtomicBool = AtomicBool::new(false);
    if let Some((rip, entry)) = WATCHDOG.get()
        && !WATCHDOG_WRITTEN.swap(true, Ordering::AcqRel)
    {
        let active = ENTRIES
            .iter()
            .chain(&OBJECT_LIFECYCLE_ENTRIES)
            .chain(&SPAWN_ENTRIES)
            .find(|info| info.rva == *entry)
            .map_or_else(|| "null".into(), |info| format!("\"{:?}\"", info.native));
        writeln!(out,
            "{{\"kind\":\"vise_watchdog_av\",\"rip\":\"0x{rip:x}\",\"rva\":\"0x{WATCHDOG_RVA:x}\",\"native\":{active},\"ctx\":null,\"cells\":null}}")?;
        out.flush()?;
    }
    static WRITTEN: AtomicBool = AtomicBool::new(false);
    if let Some(f) = FIRST_FAULT.get()
        && !WRITTEN.swap(true, Ordering::AcqRel)
    {
        let rva = f.rva.map_or_else(|| "null".into(), |v| format!("\"0x{v:x}\""));
        let cells = &f.cells[..f.native.arg_cells() as usize];
        writeln!(out,
            "{{\"kind\":\"vise_av\",\"native\":\"{:?}\",\"rip\":\"0x{:x}\",\"rva\":{},\"ctx\":\"0x{:x}\",\"args_ptr\":\"0x{:x}\",\"ret_ptr\":\"0x{:x}\",\"argc\":{},\"retc\":{},\"cells\":{:?}}}",
            f.native, f.rip, rva, f.ctx, f.args_ptr, f.ret_ptr, f.argc, f.retc, cells)?;
        out.flush()?;
    }
    Ok(())
}

/// Check the context, meaningful return bits and untouched tail cells.
/// The verified signed getters store a sign-extended qword (`cdqe`).
/// `vmovss` writes only the low dword, and vector padding is ignored.
#[allow(dead_code)] // also exercised by portable tests
fn validate_return(kind: RetKind, before: [u64; 4], after: [u64; 4], ctx_intact: bool) -> bool {
    if !ctx_intact {
        return false;
    }
    let required = kind.cells() as usize;
    for (i, (&previous, &value)) in before.iter().zip(after.iter()).enumerate() {
        if i >= required {
            if value != previous {
                return false;
            }
        } else {
            let low = value as u32;
            let low_written = low != previous as u32;
            let written = match kind {
                RetKind::Bool => low_written && low <= 1,
                RetKind::I32 => value != previous && value == low as i32 as i64 as u64,
                RetKind::U32 | RetKind::F32 => low_written,
                RetKind::Vector3 => low_written && (i == 1 || value >> 32 != previous >> 32),
                RetKind::U64 | RetKind::Handle => value != previous,
                RetKind::None => false,
            };
            if !written {
                return false;
            }
        }
    }
    true
}

static GATE_ENABLED: AtomicBool = AtomicBool::new(false);

/// Set the invocation gate to exactly `enabled`. Default is disabled.
/// Intended to be called once, before the observer is armed; `invoke`
/// re-checks the gate on every call, so disabling refuses later calls
/// (an in-flight synchronous call cannot be cancelled).
pub fn set_enabled(enabled: bool) {
    GATE_ENABLED.store(enabled, Ordering::SeqCst);
}

/// Whether the invocation gate is currently enabled. Portable accessor.
pub fn enabled() -> bool {
    GATE_ENABLED.load(Ordering::SeqCst)
}

const CMP_SEARCH: u32 = 0x40;
const TARGET_WINDOW: i64 = 0x180;

// Most reads hit the cached bytes. Use a single-byte fallback near an
// unreadable page so adjacent bytes outside the proof cannot reject it.
#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
pub fn verify_mapped_entry(base: usize, size: usize, info: NativeInfo) -> bool {
    if base.checked_add(size).is_none() {
        return false;
    }
    use std::cell::RefCell;

    use crate::resident_sample::read_exact;

    let cache = RefCell::new((0usize, 0usize, [0u8; 32]));
    verify_entry_bytes(
        |off| {
            let off = off as usize;
            if off >= size {
                return None;
            }
            let mut cache = cache.borrow_mut();
            let (start, len, bytes) = &mut *cache;
            if off < *start || off - *start >= *len {
                let address = base + off;
                let count = (size - off).min(bytes.len());
                *len = if read_exact(address, &mut bytes[..count]) {
                    count
                } else if count > 1 && read_exact(address, &mut bytes[..1]) {
                    1
                } else {
                    0
                };
                *start = off;
            }
            (*len != 0).then(|| bytes[off - *start])
        },
        info.rva,
        info.hash,
    )
}

/// Verify one mapped handler entry through a byte reader keyed by RVA
/// offset (`None` = unreadable), mirroring the corrected verifier's
/// branch linkage (no scanning for stray hash bytes):
/// `cmp dword [rcx+10h],0` (`83 79 10 00`, first match in the first 0x40
/// bytes), then `mov rsi/rdi,rcx` (`48 89 CE`/`48 89 CF`) at cmp+4, then
/// `js` immediately at cmp+7 (`78 rel8` or `0F 88 rel32`). The signed jump
/// target must lie within +/-0x180 of `rva` and begin with the matching
/// cold preamble (`48 8B 06` for rsi, `48 8B 07` for rdi), followed
/// immediately at target+3 by `movabs` (`48..4F B8..BF imm64`) carrying
/// `hash`.
pub fn verify_entry_bytes<F: Fn(u32) -> Option<u8>>(read: F, rva: u32, hash: u64) -> bool {
    if rva.checked_add(TARGET_WINDOW as u32 + 13).is_none() {
        return false;
    }
    let byte = |off: u32| -> Option<u8> { read(off) };
    let mut cmp_rva = None;
    let mut window = 0u32;
    for off in rva..rva + CMP_SEARCH + 3 {
        let Some(next) = byte(off) else {
            return false;
        };
        window = (window << 8) | u32::from(next);
        if window == 0x8379_1000 {
            cmp_rva = Some(off - 3);
            break;
        }
    }
    let Some(cmp) = cmp_rva else {
        return false;
    };
    let preamble_tail = match (byte(cmp + 4), byte(cmp + 5), byte(cmp + 6)) {
        (Some(0x48), Some(0x89), Some(0xCE)) => 0x06u8,
        (Some(0x48), Some(0x89), Some(0xCF)) => 0x07u8,
        _ => return false,
    };
    let js = cmp + 7;
    let target_i64 = match byte(js) {
        Some(0x78) => match byte(js + 1) {
            Some(rel) => js as i64 + 2 + rel as i8 as i64,
            None => return false,
        },
        Some(0x0F) if byte(js + 1) == Some(0x88) => {
            let mut imm = 0u32;
            for i in 0..4u32 {
                match byte(js + 2 + i) {
                    Some(b) => imm |= (b as u32) << (8 * i),
                    None => return false,
                }
            }
            js as i64 + 6 + imm as i32 as i64
        }
        _ => return false,
    };
    if !(0..=u32::MAX as i64).contains(&target_i64)
        || target_i64 < rva as i64 - TARGET_WINDOW
        || target_i64 > rva as i64 + TARGET_WINDOW
    {
        return false;
    }
    let target = target_i64 as u32;
    if byte(target) != Some(0x48)
        || byte(target + 1) != Some(0x8B)
        || byte(target + 2) != Some(preamble_tail)
    {
        return false;
    }
    let movabs = target + 3;
    if !matches!(byte(movabs), Some(0x48..=0x4F)) || !matches!(byte(movabs + 1), Some(0xB8..=0xBF))
    {
        return false;
    }
    let mut imm = 0u64;
    for i in 0..8u32 {
        match byte(movabs + 2 + i) {
            Some(b) => imm |= (b as u64) << (8 * i),
            None => return false,
        }
    }
    imm == hash
}

/// Invoke one typed native on the thread owning `hit`.
///
/// Refusal order: gate disabled, then exact argument cell count, then
/// image-bounds plus per-entry byte verification; only then is the handler
/// entered through the AV-only `native_fault::call_vise` boundary using the
/// caller-owned persistent `storage` for arguments, poisoned returns and
/// the native context (never stack native buffers, so a fault leaves the
/// storage process-owned and the caller stops). After a normal return the
/// context and return cells are validated ([`Status::InvalidReturn`]).
/// `PtrHandle` cells must point to writable [`Handle`] storage that the
/// caller keeps alive through the call and retains if the handler faults.
/// There is no retry path after [`Status::Faulted`].
#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
pub(crate) fn invoke(
    hit: &crate::native_observer::VehOwnedHit<'_>,
    native: Native,
    args: &[u64],
    storage: &mut CallStorage,
) -> CallResult {
    invoke_spawn(&crate::native_observer::script_probe::SpawnHit::main(hit), native, args, storage)
}

#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
pub(crate) fn invoke_spawn(
    hit: &crate::native_observer::script_probe::SpawnHit<'_>,
    native: Native,
    args: &[u64],
    storage: &mut CallStorage,
) -> CallResult {
    if hit.worker.is_some() && !matches!(native,
        Native::PlayerPedId | Native::DoesEntityExist | Native::GetEntityCoords | Native::GetEntityHeading
        | Native::GetEntityHealth | Native::GetEntityModel | Native::GetFrameCount | Native::IsModelInCdimage
        | Native::IsModelValid | Native::IsModelAPed | Native::RequestModel | Native::HasModelLoaded
        | Native::CreatePedAsync | Native::IsEntityAPed | Native::DoesEntityBelongToThisScript
        | Native::SetEntityVisible | Native::SetEntityAlpha | Native::IsEntityVisible | Native::GetEntityAlpha
        | Native::IsPedInAnyVehicle | Native::DeletePed) {
        return CallResult::refused(Status::EntryRejected);
    }
    if !enabled() {
        return CallResult::refused(Status::Disabled);
    }
    if faulted() {
        return CallResult::refused(Status::Retired);
    }
    let info = native.info();
    if args.len() != info.arg_cells() as usize || args.len() > storage.args.len() {
        return CallResult::refused(Status::BadArgCount);
    }
    if matches!(native, Native::CreatePed | Native::SetPedIntoVehicle | Native::SetVehicleAsNoLongerNeeded | Native::SetEntityCoordsNoOffset) {
        // The direct ped task is unqualified. The other rows are catalog
        // entries outside the admitted spawn and delete operations.
        return CallResult::refused(Status::EntryRejected);
    }
    let base = hit.loaded_base();
    let size = hit.image_size();
    if base == 0 || (info.rva as usize) >= size || base.checked_add(size).is_none() {
        return CallResult::refused(Status::EntryRejected);
    }
    let target = base + info.rva as usize;
    if !verify_mapped_entry(base, size, info) || !hit.still_current() {
        return CallResult::refused(Status::EntryRejected);
    }
    if faulted() {
        return CallResult::refused(Status::Retired);
    }
    storage.prepare(native, args);
    if matches!(native, Native::CreatePedAsync | Native::CreateVehicle) {
        // These VISE trampoline calls use a reserved zero in the final
        // context word. The Rust table still validates the one task cell.
        storage.ctx.ret_count = 0;
    }
    let expected_ctx = storage.ctx;
    // SAFETY: target was range-validated inside the hit's image and the
    // entry bytes verified above; `storage` is caller-owned persistent
    // storage valid for the synchronous call and the AV boundary contains
    // access violations in the handler. On a fault the storage stays
    // process-owned (parent stops; no further calls or retries).
    let function: crate::native_fault::NativeGetter = unsafe { std::mem::transmute(target) };
    let script_context = hit.observation().script_context as *mut std::ffi::c_void;
    ACTIVE_ENTRY.store(info.rva, Ordering::Release);
    let returned = unsafe { crate::native_fault::call_vise(function, storage, script_context) };
    ACTIVE_ENTRY.store(0, Ordering::Release);
    if let Err(fault) = returned {
        NATIVE_FAULTED.store(true, Ordering::Release);
        // The storage claim serializes calls. Never wait in a nested exception.
        static CLAIMED: AtomicBool = AtomicBool::new(false);
        if !CLAIMED.swap(true, Ordering::AcqRel) {
            let _ = FIRST_FAULT.set(Fault {
                native,
                rip: fault.rip,
                rva: fault.rip.checked_sub(base).filter(|r| *r < size),
                ctx: std::ptr::addr_of!(storage.ctx) as usize,
                args_ptr: fault.ctx.args as usize,
                ret_ptr: fault.ctx.ret as usize,
                argc: fault.ctx.arg_count,
                retc: fault.ctx.ret_count,
                cells: fault.cells,
            });
        }
        return CallResult::refused(Status::Faulted);
    }
    if !validate_return(info.ret, RET_POISON, storage.ret, storage.ctx == expected_ctx) {
        return CallResult::refused(Status::InvalidReturn);
    }
    let mut ret = [0u64; 2];
    let written = (info.ret_cells() as usize).min(2);
    ret[..written].copy_from_slice(&storage.ret[..written]);
    CallResult {
        status: Status::Ok,
        ret,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vise_fault_export_preserves_full_width_cells_and_distinguishes_watchdog() {
        WATCHDOG.set((0x7ff994d6f683, 0)).unwrap();
        let mut cells = [0; 16];
        cells[..2].copy_from_slice(&[u64::MAX, 17]);
        FIRST_FAULT.set(Fault {
            native: Native::GetEntityModel,
            rip: 0x140001234,
            rva: Some(0x1234),
            ctx: 0x10000,
            args_ptr: 0x20000,
            ret_ptr: 0x30000,
            argc: 2,
            retc: 1,
            cells,
        }).unwrap();
        let mut out = Vec::new();
        write_fault(&mut out).unwrap();
        write_fault(&mut out).unwrap();
        let text = String::from_utf8(out).unwrap();
        let mut rows = text.lines();
        let watchdog = rows.next().unwrap();
        assert!(watchdog.contains("\"rva\":\"0x23cf683\",\"native\":null,\"ctx\":null"));
        let native = rows.next().unwrap();
        assert!(native.contains("\"native\":\"GetEntityModel\",\"rip\":\"0x140001234\""));
        assert!(native.contains("\"ctx\":\"0x10000\""));
        assert!(native.contains("\"cells\":[18446744073709551615, 17]"));
        assert!(rows.next().is_none());
    }

    #[test]
    #[ignore = "requires the pinned local GTA VI image and VISE catalog"]
    fn runtime_table_matches_verified_catalog_and_title() {
        let title = std::fs::read(std::env::var_os("SENTINEL_TITLE_EXE").unwrap()).unwrap();
        // Pinned .text: a deliberate immediate store to address zero, not
        // a native handler dereferencing an argument or return pointer.
        let trap = WATCHDOG_RVA - 0xc00;
        assert_eq!(&title[trap..trap + 11], &[0xc7, 4, 0x25, 0, 0, 0, 0, 0x21, 0xd4, 0x8b, 0x4d]);
        let catalog = std::path::PathBuf::from(std::env::var_os("VISE_VERIFIED_CATALOG").unwrap());
        let doc = std::fs::read_to_string(&catalog).unwrap();
        let entity_shard = std::fs::read_to_string(
            catalog.parent().unwrap().join("re-shards/sweep-ped-entity-player-1.0.2.1.md"),
        )
        .unwrap();
        let start = std::time::Instant::now();
        let entries = ENTRIES.iter().chain(&OBJECT_LIFECYCLE_ENTRIES);
        let count = entries.clone().count();
        for info in entries {
            let native = info.native;
            assert_eq!(native.info(), *info);
            let name = match native {
                Native::IsThisModelAnObject => "STREAMING::_IS_MODEL_AN_OBJECT",
                _ => native.name(),
            };
            let key = format!("`0x{:016X}` | `0x{:08X}`", native.hash(), native.rva());
            let sig = native.signature();
            let (source, row) = if native == Native::DoesEntityBelongToThisScript {
                (&entity_shard, format!("| {key} | `{name}` | `{sig}` |"))
            } else {
                (&doc, format!("| `{name}` | {key} | `{sig}` |"))
            };
            assert!(source.contains(&row), "missing VISE row: {row}");
            // Raw .text mapping on the pinned 1.0.2.1 PE, independently
            // established by the section walker in tools/vise-entity-proof.rs.
            assert!(
                verify_entry_bytes(
                    |rva| title.get(rva.checked_sub(0xc00)? as usize).copied(),
                    native.rva(),
                    native.hash()
                ),
                "{}",
                native.name()
            );
        }
        eprintln!(
            "{} runtime entries checked, {:.1} rows/s",
            count,
            count as f64 / start.elapsed().as_secs_f64()
        );
    }

    #[cfg(feature = "resident-t2")]
    #[test]
    #[ignore = "requires the pinned local GTA VI image and VISE catalog"]
    fn spawn_table_matches_verified_catalog_and_title() {
        let started = std::time::Instant::now();
        let title = std::fs::read(std::env::var_os("SENTINEL_TITLE_EXE").unwrap()).unwrap();
        assert_eq!(
            crate::resident_sha256::sha256(&title),
            *crate::SUPPORTED_TITLE_SHA256.as_bytes()
        );
        let path = std::path::PathBuf::from(std::env::var_os("VISE_VERIFIED_CATALOG").unwrap());
        let shards = path.parent().unwrap().join("re-shards");
        let summary = std::fs::read_to_string(&path).unwrap();
        let ped = std::fs::read_to_string(shards.join("ped-camera-world-1.0.2.1.md")).unwrap();
        let entity = std::fs::read_to_string(shards.join("sweep-ped-entity-player-1.0.2.1.md")).unwrap();
        for info in SPAWN_ENTRIES {
            assert_eq!(info.native.info(), info);
            let key = format!("`0x{:016X}` | `0x{:08X}`", info.hash, info.rva);
            let name = info.name;
            let sig = info.signature;
            let found = match info.native {
                Native::CreatePedAsync => ped.contains(&format!("| `{name}` | {key} | `{sig}` |")),
                Native::IsEntityAPed | Native::IsEntityAVehicle => entity.contains(&format!("| {key} | `{name}` | `{sig}` |")),
                _ => summary.contains(&format!("| `{name}` | {key} | `{sig}` |")),
            };
            assert!(found, "missing VISE row for {name} {key} {sig}");
            assert!(verify_entry_bytes(
                |rva| title.get(rva.checked_sub(0xc00)? as usize).copied(),
                info.rva,
                info.hash,
            ), "mapped entry check for {name}");
        }
        let elapsed = started.elapsed().as_secs_f64();
        eprintln!("{} spawn rows, {} bytes in {elapsed:.3}s, {:.1} MiB/s",
            SPAWN_ENTRIES.len(), title.len(), title.len() as f64 / 1_048_576.0 / elapsed);
    }

    #[test]
    fn builder_packs_cells_exactly() {
        let mut b = ArgsBuilder::new();
        assert!(b.push_handle(Handle::new(0x1111, 0x2222)));
        assert!(b.push_vector3(Vector::new(1.0, -2.0, 3.5)));
        assert!(b.push_u64(0xDEAD_BEEF_CAFE_F00D));
        assert!(b.push_i32(-7));
        assert!(b.push_f32(1.5));
        assert!(b.push_bool(true));
        assert!(b.push_bool(false));
        let vec = Vector::new(1.0, -2.0, 3.5).to_cells();
        assert_eq!(
            b.cells(),
            &[
                0x1111,
                0x2222,
                vec[0],
                vec[1],
                0xDEAD_BEEF_CAFE_F00D,
                0xFFFF_FFF9, // -7, zero-extended
                1.5f32.to_bits() as u64,
                1,
                0,
            ]
        );
        assert_eq!(
            vec[0],
            1.0f32.to_bits() as u64 | ((-2.0f32).to_bits() as u64) << 32
        );
        assert_eq!(vec[1], 3.5f32.to_bits() as u64); // pad zero
        assert_eq!(Vector::from_cells(vec), Vector::new(1.0, -2.0, 3.5));
        // Pointer-to-handle is one verbatim cell.
        let mut p = ArgsBuilder::new();
        assert!(p.push_ptr_handle(0xABCD_1234));
        assert_eq!(p.cells(), &[0xABCD_1234]);
        // Overflow writes nothing.
        let mut full = ArgsBuilder::new();
        for _ in 0..16 {
            assert!(full.push_u64(1));
        }
        assert!(!full.push_u64(2));
        assert!(!full.push_handle(Handle::new(1, 2)));
        assert_eq!(full.len(), 16);
    }

    #[test]
    fn exact_requested_table_shape() {
        let cases = [
            (Native::PlayerPedId, 0, 2),
            (Native::GetPlayerPed, 1, 2),
            (Native::GetEntityCoords, 3, 2),
            (Native::GetEntityRotation, 3, 2),
            (Native::GetEntityHeading, 2, 1),
            (Native::GetEntityHealth, 2, 1),
            (Native::GetEntityModel, 2, 1),
            (Native::GetEntitySpeed, 2, 1),
            (Native::GetEntityForwardVector, 2, 2),
            (Native::FreezeEntityPosition, 3, 0),
            (Native::SetEntityInvincible, 3, 0),
            (Native::SetEntityCoords, 9, 0),
            (Native::SetEntityHeading, 3, 0),
            (Native::SetEntityHealth, 7, 0),
            (Native::DeleteEntity, 1, 0),
            (Native::GetClosestVehicle, 5, 2),
            (Native::GetClosestObjectOfType, 6, 2),
            (Native::GetVehiclePedIsIn, 3, 2),
            (Native::IsPedInAnyVehicle, 5, 1),
            (Native::SetVehicleEngineOn, 5, 0),
            (Native::GetVehicleEngineHealth, 2, 1),
            (Native::CreateObject, 11, 1),
            (Native::DoesEntityExist, 2, 1),
        ];
        for (native, arg_cells, ret_cells) in cases {
            assert_eq!(native.arg_cells(), arg_cells, "{}", native.name());
            assert_eq!(native.ret_cells(), ret_cells, "{}", native.name());
        }
        // ABI traps: CREATE_OBJECT returns one u64 cell, never a handle;
        // DELETE_ENTITY takes a pointer-to-handle, not a handle by value.
        assert_eq!(Native::CreateObject.info().ret, RetKind::U64);
        assert_eq!(Native::CreateObject.hash(), 0xB5D9_3148_0F97_5EE7);
        assert_eq!(Native::CreateObject.rva(), 0x04C1_29C0);
        assert_eq!(Native::DeleteEntity.info().args, &[ArgKind::PtrHandle]);
        assert_eq!(Native::DeleteEntity.hash(), 0x42E6_5B68_B32C_7387);
        assert_eq!(Native::DeleteEntity.rva(), 0x03C0_6FF0);
        // Exact set, in verifier order, supplementary last.
        let names: Vec<&str> = ENTRIES.iter().map(|e| e.name).collect();
        assert_eq!(
            names,
            vec![
                "PLAYER::PLAYER_PED_ID",
                "PLAYER::GET_PLAYER_PED",
                "ENTITY::GET_ENTITY_COORDS",
                "ENTITY::GET_ENTITY_ROTATION",
                "ENTITY::GET_ENTITY_HEADING",
                "ENTITY::GET_ENTITY_HEALTH",
                "ENTITY::GET_ENTITY_MODEL",
                "ENTITY::GET_ENTITY_SPEED",
                "ENTITY::GET_ENTITY_FORWARD_VECTOR",
                "ENTITY::FREEZE_ENTITY_POSITION",
                "ENTITY::SET_ENTITY_INVINCIBLE",
                "ENTITY::SET_ENTITY_COORDS",
                "ENTITY::SET_ENTITY_HEADING",
                "ENTITY::SET_ENTITY_HEALTH",
                "ENTITY::DELETE_ENTITY",
                "VEHICLE::GET_CLOSEST_VEHICLE",
                "OBJECT::GET_CLOSEST_OBJECT_OF_TYPE",
                "PED::GET_VEHICLE_PED_IS_IN",
                "PED::IS_PED_IN_ANY_VEHICLE",
                "VEHICLE::SET_VEHICLE_ENGINE_ON",
                "VEHICLE::GET_VEHICLE_ENGINE_HEALTH",
                "OBJECT::CREATE_OBJECT",
                "ENTITY::DOES_ENTITY_EXIST",
            ]
        );
        assert_eq!(ENTRIES.len(), 23);
        for native in Native::ALL {
            assert_eq!(native.info().native, native);
            assert!(native.arg_cells() <= 16);
        }
        assert_eq!(
            Native::ALL
                .iter()
                .filter(|n| !matches!(n, Native::DoesEntityExist))
                .count(),
            22
        );
    }

    #[test]
    fn spawn_table_matches_verified_signatures_and_cell_counts() {
        let expected = [
            (Native::RequestModel, "u64->", 1, 0),
            (Native::IsModelInCdimage, "u64->b", 1, 1),
            (Native::IsModelValid, "u64->b", 1, 1),
            (Native::IsModelAPed, "u64->b", 1, 1),
            (Native::IsModelAVehicle, "u64->b", 1, 1),
            (Native::SetModelAsNoLongerNeeded, "u64->", 1, 0),
            (Native::CreatePed, "u64,v3,f32,b,b,i32,v3,b,h,i32->u64", 13, 1),
            (Native::CreatePedAsync, "u64,v3,f32,b,b,b,u64,u64,i32,b,h,i32->u64", 14, 1),
            (Native::CreateVehicle, "u64,u64,u64,u64,v3,f32,u64,u64,u64,u64,u64,u64,i32->u64", 14, 1),
            (Native::SetPedIntoVehicle, "h,h,i32->", 5, 0),
            (Native::SetEntityCoordsNoOffset, "h,v3,b,b,b,f32->", 8, 0),
            (Native::IsEntityAPed, "h->b", 2, 1),
            (Native::IsEntityAVehicle, "h->b", 2, 1),
            (Native::GetVehicleNumberOfPassengers, "h->i32", 2, 1),
            (Native::GetPedInVehicleSeat, "h,i32->h", 3, 2),
            (Native::DeletePed, "u64->", 1, 0),
            (Native::DeleteVehicle, "u64->", 1, 0),
            (Native::SetVehicleAsNoLongerNeeded, "u64->", 1, 0),
            (Native::SetEntityVisible, "h,b->", 3, 0),
            (Native::SetEntityAlpha, "h,i32,b->", 4, 0),
            (Native::IsEntityVisible, "h->b", 2, 1),
            (Native::GetEntityAlpha, "h->i32", 2, 1),
        ];
        assert_eq!(SPAWN_ENTRIES.len(), expected.len());
        for (native, signature, args, returns) in expected {
            let info = native.info();
            assert_eq!(info.signature, signature, "{}", info.name);
            assert_eq!(info.arg_cells(), args, "{}", info.name);
            assert_eq!(info.ret_cells(), returns, "{}", info.name);
        }
        assert_eq!(Native::CreatePed.hash(), 0xC3A8_018F_37C8_3A00);
        assert_eq!(Native::CreatePed.rva(), 0x04BC_8DC0);
        assert_eq!(Native::CreatePedAsync.hash(), 0x84FA_C91E_D5FE_7B56);
        assert_eq!(Native::CreateVehicle.hash(), 0xE964_9529_58DE_F7B3);
        assert_eq!(Native::SetPedIntoVehicle.hash(), 0x61E3_F9C2_08A4_F29D);
        assert_eq!(Native::SetEntityVisible.hash(), 0x37B2_7ED0_E86B_4B03);
        assert_eq!(Native::SetEntityAlpha.hash(), 0xE261_8458_F208_96D4);
        assert_eq!(Native::IsEntityVisible.hash(), 0x805B_FB35_0036_9134);
        assert_eq!(Native::GetEntityAlpha.hash(), 0xB050_D415_E44A_FE9D);
        assert_eq!(SPAWN_ENTRIES.len(), 22);
        assert_eq!(Native::CreatePedOutfitVariant, Native::CreatePedAsync);
        assert_eq!(Native::DeletePed.info().args, &[ArgKind::PtrHandle]);
        assert_eq!(Native::DeleteVehicle.info().args, &[ArgKind::PtrHandle]);
        assert_eq!(Native::SetVehicleAsNoLongerNeeded.info().args, &[ArgKind::PtrHandle]);
    }

    const COLD_OFF: usize = 0x40;

    /// Linked entry: cmp at `rva`, mov save at +4, js rel8 at +7 to the cold
    /// block at +0x40, preamble + movabs hash there.
    fn linked_image(rva: usize, hash: u64, mov_tail: u8, pre_tail: u8) -> Vec<u8> {
        let mut img = vec![0u8; 0x600];
        img[rva..rva + 4].copy_from_slice(&[0x83, 0x79, 0x10, 0x00]);
        img[rva + 4..rva + 7].copy_from_slice(&[0x48, 0x89, mov_tail]);
        img[rva + 7] = 0x78;
        img[rva + 8] = (COLD_OFF - 9) as u8;
        let cold = rva + COLD_OFF;
        img[cold..cold + 3].copy_from_slice(&[0x48, 0x8B, pre_tail]);
        img[cold + 3] = 0x48;
        img[cold + 4] = 0xB9;
        img[cold + 5..cold + 13].copy_from_slice(&hash.to_le_bytes());
        img
    }

    fn reader(img: &[u8]) -> impl Fn(u32) -> Option<u8> + '_ {
        move |off: u32| img.get(off as usize).copied()
    }

    #[test]
    fn entry_verification_linkage() {
        let rva = 0x300u32;
        let hash = Native::GetEntityHealth.hash();

        // Both register pairings accept (CE->06 = rsi, CF->07 = rdi).
        assert!(verify_entry_bytes(
            reader(&linked_image(rva as usize, hash, 0xCE, 0x06)),
            rva,
            hash
        ));
        assert!(verify_entry_bytes(
            reader(&linked_image(rva as usize, hash, 0xCF, 0x07)),
            rva,
            hash
        ));

        // Branch mismatch: js disp lands on zeroes, not the cold block.
        let mut bad_branch = linked_image(rva as usize, hash, 0xCE, 0x06);
        bad_branch[rva as usize + 8] = 0x47; // target rva+0x50
        assert!(!verify_entry_bytes(reader(&bad_branch), rva, hash));

        // Register mismatch: mov rdi,rcx but preamble loads [rsi].
        assert!(!verify_entry_bytes(
            reader(&linked_image(rva as usize, hash, 0xCF, 0x06)),
            rva,
            hash
        ));

        // Wrong embedded hash at the linked movabs.
        assert!(!verify_entry_bytes(
            reader(&linked_image(rva as usize, hash ^ 1, 0xCE, 0x06)),
            rva,
            hash
        ));

        // Wrong save-mov tail / missing js at cmp+7 / bad movabs opcode.
        let mut bad_mov = linked_image(rva as usize, hash, 0xCE, 0x06);
        bad_mov[rva as usize + 6] = 0xD6;
        assert!(!verify_entry_bytes(reader(&bad_mov), rva, hash));
        let mut no_js = linked_image(rva as usize, hash, 0xCE, 0x06);
        no_js[rva as usize + 7] = 0x90;
        assert!(!verify_entry_bytes(reader(&no_js), rva, hash));
        let mut bad_op = linked_image(rva as usize, hash, 0xCE, 0x06);
        bad_op[rva as usize + COLD_OFF + 4] = 0xB7;
        assert!(!verify_entry_bytes(reader(&bad_op), rva, hash));

        // rel32 js form accepts when it lands on the same cold block.
        let mut rel32 = linked_image(rva as usize, hash, 0xCE, 0x06);
        let js = rva as usize + 7;
        rel32[js] = 0x0F;
        rel32[js + 1] = 0x88;
        let disp = (COLD_OFF as i32 - 13).to_le_bytes();
        rel32[js + 2..js + 6].copy_from_slice(&disp);
        assert!(verify_entry_bytes(reader(&rel32), rva, hash));

        // Target outside the +/-0x180 window rejects even with a valid
        // preamble+hash at the far target.
        let mut far = linked_image(rva as usize, hash, 0xCE, 0x06);
        far[js] = 0x0F;
        far[js + 1] = 0x88;
        let far_disp = (0x200i32 - 13).to_le_bytes();
        far[js + 2..js + 6].copy_from_slice(&far_disp);
        let far_cold = rva as usize + 0x200;
        far[far_cold..far_cold + 3].copy_from_slice(&[0x48, 0x8B, 0x06]);
        far[far_cold + 3] = 0x48;
        far[far_cold + 4] = 0xB9;
        far[far_cold + 5..far_cold + 13].copy_from_slice(&hash.to_le_bytes());
        assert!(!verify_entry_bytes(reader(&far), rva, hash));

        // Truncated image rejects.
        let good = linked_image(rva as usize, hash, 0xCE, 0x06);
        assert!(!verify_entry_bytes(reader(&good[..0x320]), rva, hash));

        // An unreadable entry prefix cannot be skipped to reach a linked cmp.
        let shifted = linked_image(rva as usize + 1, hash, 0xCE, 0x06);
        let read = |off| {
            if off == rva {
                None
            } else {
                shifted.get(off as usize).copied()
            }
        };
        assert!(!verify_entry_bytes(read, rva, hash));
    }

    #[test]
    fn return_validation_pure() {
        let check = |kind: RetKind, after: [u64; 4], ctx: bool| {
            validate_return(kind, RET_POISON, after, ctx)
        };
        // Unwritten required cells reject; written cells accept.
        assert!(!check(RetKind::Bool, RET_POISON, true));
        let mut a = RET_POISON;
        a[0] = 1;
        assert!(check(RetKind::Bool, a, true));
        a[0] = 0;
        assert!(check(RetKind::Bool, a, true));
        a[0] = (RET_POISON[0] & 0xFFFF_FFFF_0000_0000) | 1;
        assert!(check(RetKind::Bool, a, true));
        a[0] = 2;
        assert!(!check(RetKind::Bool, a, true));
        // vmovss writes the low dword. The verified i32 getters use cdqe.
        let mut a = RET_POISON;
        a[0] = (a[0] & !0xFFFF_FFFF) | 1.5f32.to_bits() as u64;
        assert!(check(RetKind::F32, a, true));
        let mut a = RET_POISON;
        a[0] = u64::from((-7i32) as u32);
        assert!(!check(RetKind::I32, a, true));
        a[0] = (-7i64) as u64;
        assert!(check(RetKind::I32, a, true));
        a[0] = RET_POISON[0] as i32 as i64 as u64;
        assert!(check(RetKind::I32, a, true));
        // A high-only change does not count for 32-bit kinds...
        let mut a = RET_POISON;
        a[0] ^= 0xFFFF_FFFF_0000_0000;
        assert!(!check(RetKind::I32, a, true));
        assert!(!check(RetKind::F32, a, true));
        // ...but counts for full-cell u64/handle kinds.
        assert!(!check(RetKind::U64, RET_POISON, true));
        assert!(check(RetKind::U64, a, true));
        let mut h = RET_POISON;
        h[0] = 0x1111;
        assert!(!check(RetKind::Handle, h, true)); // second cell unwritten
        h[1] = 0x2222;
        assert!(check(RetKind::Handle, h, true));
        // Every vector component must be written. The pad is ignored.
        let cell0 = Vector::new(1.0, 2.0, 3.0).to_cells()[0];
        let mut v = RET_POISON;
        v[0] = cell0;
        assert!(!check(RetKind::Vector3, v, true)); // z unwritten
        v[1] = 0xDEAD_BEEF_0000_0007; // pad garbage, z written
        assert!(check(RetKind::Vector3, v, true));
        v[0] = (RET_POISON[0] & 0xFFFF_FFFF_0000_0000) | u64::from(1.0f32.to_bits());
        assert!(!check(RetKind::Vector3, v, true)); // y unwritten
        let mut v = RET_POISON;
        v[0] = cell0;
        v[1] = RET_POISON[1] ^ 0xFFFF_FFFF_0000_0000; // pad-only change
        assert!(!check(RetKind::Vector3, v, true));
        // Tail cells past the return count must stay exactly poisoned.
        let mut a = RET_POISON;
        a[0] = 1;
        a[2] = 0;
        assert!(!check(RetKind::Bool, a, true));
        // Context mutation rejects even with perfect returns.
        let mut a = RET_POISON;
        a[0] = 1;
        assert!(!check(RetKind::Bool, a, false));
        // Void natives: untouched poison is the valid outcome (mutators
        // write no return cell).
        assert!(check(RetKind::None, RET_POISON, true));
        let mut a = RET_POISON;
        a[0] = 1;
        assert!(!check(RetKind::None, a, true));
    }

    #[test]
    fn gate_defaults_off_and_sets_exactly() {
        assert!(!enabled());
        set_enabled(true);
        assert!(enabled());
        set_enabled(false);
        assert!(!enabled());
    }
}
