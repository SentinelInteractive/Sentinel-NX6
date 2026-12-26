//! Copied managed-native contract. The V2 host wrapper preserves HostApiV1 as
//! its prefix and exposes a separate, receipt-based native extension. These
//! records do not authorize calls through the diagnostic pointer-based invoker.

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use core::ptr;

use crate::{read_header, AbiError, HostApiV1, ABI_VERSION_V1};

#[path = "native_catalog.rs"]
mod catalog;
pub use catalog::*;

pub const NATIVE_CALL_VERSION_V1: u32 = 1;
pub const NATIVE_CALL_V1_SIZE: u32 = 360;
pub const NATIVE_ARGUMENT_SLOTS_V1: usize = 32;
pub const NATIVE_RETURN_SLOTS_V1: usize = 8;
pub const NATIVE_CALL_STARTED_FLAG_V1: u32 = 1;
pub const NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1: u32 = 60000;
pub const NATIVE_REQUEST_VERSION_V1: u32 = 1;
pub const NATIVE_REQUEST_V1_SIZE: u32 = 24;
pub const NATIVE_COMPLETION_VERSION_V1: u32 = 1;
pub const NATIVE_COMPLETION_V1_SIZE: u32 = 104;
pub const NATIVE_HOST_EXTENSION_VERSION_V1: u32 = 1;
pub const HOST_API_V2_SIZE: usize = 168;

/// Sentinel operation IDs, not title hashes, addresses, or native-base offsets.
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeId {
    None = 0,
    RequestModel = 1,
    HasModelLoaded = 2,
    CreatePedFromModelAsync = 3,
    CreatePedAsync = 4,
    CreateVehicleAsync = 5,
    ReleaseModel = 6,
    CreateObjectAsync = 7,
    SetEntityPosition = 8,
    DeleteEntity = 9,
}

impl NativeId {
    pub const fn from_raw(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::None),
            1 => Some(Self::RequestModel),
            2 => Some(Self::HasModelLoaded),
            3 => Some(Self::CreatePedFromModelAsync),
            4 => Some(Self::CreatePedAsync),
            5 => Some(Self::CreateVehicleAsync),
            6 => Some(Self::ReleaseModel),
            7 => Some(Self::CreateObjectAsync),
            8 => Some(Self::SetEntityPosition),
            9 => Some(Self::DeleteEntity),
            _ => None,
        }
    }
}

/// Stable i32 values. Existing host values retain their numeric mapping;
/// HOST_STATUS_PANIC maps explicitly to Fault. Managed lifecycle/step statuses
/// are a different namespace.
#[repr(i32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeCallStatus {
    Ok = 0,
    InvalidArgument = -1,
    NotFound = -2,
    Duplicate = -3,
    Bounds = -4,
    Fault = -5,
    Unsupported = -6,
    BadState = -7,
    TimedOut = -10,
    Cancelled = -11,
    WouldDeadlock = -12,
    WrongThread = -13,
    BadSignature = -14,
    BadVersion = -15,
    BuildMismatch = -16,
    StaleRequest = -17,
    NotReady = -18,
    LimitExceeded = -19,
    SpawnBudgetExceeded = -20,
    StalledHit = -21,
}

/// All storage is inline. Slots contain only schema-checked scalar values or
/// copied data bits, never pointers, script/task objects, or address tokens.
/// Pointer-requiring title arguments must be reconstructed in host-owned storage
/// by a separately qualified marshaller. Such a schema is not enabled here.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeCallV1 {
    pub size: u32,
    pub version: u32,
    // Integers rather than enum fields permit safe rejection of unknown bytes.
    pub native_id: u64,
    pub argument_count: u32,
    pub return_count: u32,
    pub timeout_milliseconds: u32,
    /// Input zero; output may contain NATIVE_CALL_STARTED_FLAG_V1 only.
    pub flags: u32,
    pub status: i32,
    pub reserved: u32, // Always zero.
    pub arguments: [u64; NATIVE_ARGUMENT_SLOTS_V1],
    pub returns: [u64; NATIVE_RETURN_SLOTS_V1],
}

impl Default for NativeCallV1 {
    fn default() -> Self {
        Self {
            size: NATIVE_CALL_V1_SIZE,
            version: NATIVE_CALL_VERSION_V1,
            native_id: NativeId::None as u64,
            argument_count: 0,
            return_count: 0,
            timeout_milliseconds: 0,
            flags: 0,
            status: NativeCallStatus::Ok as i32,
            reserved: 0,
            arguments: [0; NATIVE_ARGUMENT_SLOTS_V1],
            returns: [0; NATIVE_RETURN_SLOTS_V1],
        }
    }
}

/// A host-issued receipt scoped to the owner's current generation.
/// Zero IDs are an initialized output buffer, not an issued request.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeRequestIdV1 {
    pub size: u32,
    pub version: u32,
    pub owner_generation: u64,
    pub request_id: u64,
}

impl Default for NativeRequestIdV1 {
    fn default() -> Self {
        Self {
            size: NATIVE_REQUEST_V1_SIZE,
            version: NATIVE_REQUEST_VERSION_V1,
            owner_generation: 0,
            request_id: 0,
        }
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeRequestStateV1 {
    Requested = 0,
    Pending = 1,
    Ready = 2,
    Failed = 3,
    TimedOut = 4,
    Cancelled = 5,
}

/// Requested and Pending carry status Ok while the callback returns NotReady.
/// Ready carries status Ok and valid return slots while the callback returns Ok.
/// Async creator R0 is a completed, host-issued entity issuance bound to the
/// receipt's owner_generation; it is never a script/task pointer or raw address.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeCompletionV1 {
    pub size: u32,
    pub version: u32,
    pub owner_generation: u64,
    pub request_id: u64,
    /// Raw u32 permits rejection of unknown states without creating an enum.
    pub state: u32,
    pub status: i32,
    pub flags: u32,
    pub return_count: u32,
    pub returns: [u64; NATIVE_RETURN_SLOTS_V1],
}

impl Default for NativeCompletionV1 {
    fn default() -> Self {
        Self {
            size: NATIVE_COMPLETION_V1_SIZE,
            version: NATIVE_COMPLETION_VERSION_V1,
            owner_generation: 0,
            request_id: 0,
            state: NativeRequestStateV1::Requested as u32,
            status: NativeCallStatus::Ok as i32,
            flags: 0,
            return_count: 0,
            returns: [0; NATIVE_RETURN_SLOTS_V1],
        }
    }
}

/// Accepted async work returns NotReady (-18), writes a receipt, and sets
/// NativeCallV1.status to NotReady. Queued work has its Started flag clear.
/// Acceptance leaves all return slots, including caller canaries, unchanged.
/// On error, caller payload is preserved; only status/flags metadata may change.
pub type CallNativeV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    call: *mut NativeCallV1,
    request: *mut NativeRequestIdV1,
) -> i32;

/// Requested/Pending report NotReady with completion.status Ok. Ready reports
/// Ok with completion.status Ok and valid returns. Errors preserve caller
/// payload and return canaries; only status/flags metadata may change.
pub type PollNativeV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    request: *const NativeRequestIdV1,
    completion: *mut NativeCompletionV1,
) -> i32;

/// Cancellation uses the same completion and payload-preservation contract as
/// polling. A receipt is always interpreted within its owner_generation.
pub type CancelNativeV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    request: *const NativeRequestIdV1,
    completion: *mut NativeCompletionV1,
) -> i32;

/// Host ABI version 1 with an append-only, separately versioned native tail.
/// Set v1.prefix_size and native_size to host_api_v2_prefix(), and retain
/// v1.version = ABI_VERSION_V1. The V1 record and its constructors are unchanged.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV2 {
    pub v1: HostApiV1,
    pub native_version: u32,
    pub native_size: u32,
    pub native_ctx: *mut c_void,
    pub call_native: Option<CallNativeV1Fn>,
    pub poll_native: Option<PollNativeV1Fn>,
    pub cancel_native: Option<CancelNativeV1Fn>,
}

pub const fn host_api_v2_prefix() -> u32 {
    HOST_API_V2_SIZE as u32
}

/// Read and validate a complete native extension using only the advertised
/// prefix. A 128-byte V1 host is rejected before any tail bytes are read.
/// A usable extension requires a context and all three native callbacks.
///
/// # Safety
/// A non-null pointer must be readable for the eight-byte ABI header and, once
/// its version and prefix are accepted, for HOST_API_V2_SIZE bytes containing
/// valid HostApiV2 field representations. The storage must not change during
/// the read. Callback and context lifetimes remain the caller's responsibility.
pub unsafe fn read_host_api_v2(host: *const HostApiV1) -> Result<HostApiV2, AbiError> {
    if host.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(host.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < HOST_API_V2_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: HOST_API_V2_SIZE as u32,
        });
    }
    let raw_ptr = host.cast::<HostApiV2>();
    let native_version = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).native_version)) };
    if native_version != NATIVE_HOST_EXTENSION_VERSION_V1 {
        return Err(AbiError::BadVersion(native_version));
    }
    let native_size = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).native_size)) };
    if (native_size as usize) < HOST_API_V2_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: native_size,
            need: HOST_API_V2_SIZE as u32,
        });
    }
    let raw = unsafe { ptr::read_unaligned(raw_ptr) };
    if raw.native_ctx.is_null()
        || raw.call_native.is_none()
        || raw.poll_native.is_none()
        || raw.cancel_native.is_none()
    {
        return Err(AbiError::MissingRequired);
    }
    Ok(raw)
}

/// Synthetic host signatures only. No title address or production capability
/// is implied by this metadata.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SyntheticNativeSignatureV1 {
    pub native_id: NativeId,
    pub argument_count: u32,
    pub return_count: u32,
}

/// Synthetic creators (IDs 3, 4, 5, and 7) use slot 0 for the model and slots
/// 1..=4 for x/y/z/heading: finite f32 bits in the lower 32 bits, upper 32 bits
/// zero. Every remaining argument slot is zero. SetEntityPosition uses slot 0
/// for an entity issuance and the same slots 1..=4; all remaining slots are zero.
/// DeleteEntity uses only slot 0 for the issuance; all remaining slots are zero.
/// Creator completion R0 is an entity issuance bound to receipt.owner_generation.
/// These schemas authorize synthetic IDs only, not production native calls.
pub const SYNTHETIC_NATIVE_SIGNATURES_V1: [SyntheticNativeSignatureV1; 9] = {
    let mut signatures = [
        SyntheticNativeSignatureV1 {
            native_id: NativeId::None,
            argument_count: 0,
            return_count: 0,
        }; 9
    ];
    let mut index = 0;
    while index < signatures.len() {
        let entry = NATIVE_CATALOG_V1[index];
        signatures[index] = SyntheticNativeSignatureV1 {
            native_id: entry.native_id,
            argument_count: entry.argument_count,
            return_count: entry.return_count,
        };
        index += 1;
    }
    signatures
};

pub const GTA6_1_0_2_1_ORIGINAL_SHA256: [u8; 32] = [
    0xe9, 0x50, 0x20, 0xb2, 0xfa, 0x4a, 0x72, 0x1d,
    0xb3, 0xdf, 0x59, 0xfd, 0xec, 0xf7, 0x56, 0x21,
    0x73, 0x0a, 0xc5, 0x59, 0xd8, 0x83, 0x52, 0x52,
    0xf6, 0xc3, 0xb6, 0x58, 0xd5, 0xa0, 0x89, 0x93,
];

/// Static candidate metadata from world-mutation-feasibility.md. Offsets and
/// cell counts do not prove a per-slot schema, task lifetime, or live capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSignatureV1 {
    pub native_id: NativeId,
    pub candidate_offset: u32,
    pub argument_count: u32,
    pub return_count: u32,
    pub production_enabled: bool,
}

pub const GTA6_1_0_2_1_CANDIDATES: [NativeSignatureV1; 7] = [
    NativeSignatureV1 {
        native_id: NativeId::RequestModel,
        candidate_offset: 0x04461060,
        argument_count: 2,
        return_count: 0,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::HasModelLoaded,
        candidate_offset: 0x044695e0,
        argument_count: 1,
        return_count: 1,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::CreatePedFromModelAsync,
        candidate_offset: 0x04bc8dc0,
        argument_count: 13,
        return_count: 1,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::CreatePedAsync,
        candidate_offset: 0x04bc8cf0,
        argument_count: 14,
        return_count: 1,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::CreateVehicleAsync,
        candidate_offset: 0x04a80260,
        argument_count: 14,
        return_count: 1,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::ReleaseModel,
        candidate_offset: 0x04460770,
        argument_count: 1,
        return_count: 0,
        production_enabled: false,
    },
    NativeSignatureV1 {
        native_id: NativeId::CreateObjectAsync,
        candidate_offset: 0x04c129c0,
        argument_count: 11,
        return_count: 1,
        production_enabled: false,
    },
];

/// Host-side metadata, not a wire record. A consumer must compare the complete
/// session hash before consulting entries; version/timestamp alone is not a key.
pub struct NativeBuildTableV1 {
    pub original_sha256: [u8; 32],
    pub entries: &'static [NativeSignatureV1],
}

pub const GTA6_1_0_2_1_NATIVE_TABLE: NativeBuildTableV1 = NativeBuildTableV1 {
    original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
    entries: &GTA6_1_0_2_1_CANDIDATES,
};

#[cfg(test)]
#[path = "native_catalog_tests.rs"]
mod native_catalog_tests;

#[cfg(test)]
mod candidate_consistency_tests {
    extern crate std;
    use super::*;
    use std::format;

    #[test]
    fn title_candidates_match_managed_catalog_and_abi_document() {
        let managed = include_str!("../../../managed/Sentinel.Managed.Contract/NativeCatalogV1.cs");
        let abi = include_str!("../../../managed/ABI.md");
        assert_eq!(GTA6_1_0_2_1_CANDIDATES.len(), 7);
        for (index, row) in GTA6_1_0_2_1_CANDIDATES.iter().enumerate() {
            assert_eq!(row.native_id as usize, index + 1);
            assert!(!row.production_enabled);
            let name = format!("{:?}", row.native_id);
            assert!(managed.contains(&format!(
                "new NativeSignatureV1(NativeId.{name}, {}, {})",
                row.argument_count, row.return_count
            )));
            assert!(abi.to_ascii_lowercase().contains(&format!(
                "| {} | {} | 0x{:08x} | {} / {} |",
                index + 1, name.to_ascii_lowercase(), row.candidate_offset,
                row.argument_count, row.return_count
            )));
        }
        assert!(managed.contains("NativeId.SetEntityPosition, 5, 0"));
        assert!(managed.contains("NativeId.DeleteEntity, 1, 0"));
    }
}

const _: () = {
    assert!(size_of::<NativeCallV1>() == NATIVE_CALL_V1_SIZE as usize);
    assert!(align_of::<NativeCallV1>() == 8);
    assert!(offset_of!(NativeCallV1, size) == 0);
    assert!(offset_of!(NativeCallV1, version) == 4);
    assert!(offset_of!(NativeCallV1, native_id) == 8);
    assert!(offset_of!(NativeCallV1, argument_count) == 16);
    assert!(offset_of!(NativeCallV1, return_count) == 20);
    assert!(offset_of!(NativeCallV1, timeout_milliseconds) == 24);
    assert!(offset_of!(NativeCallV1, flags) == 28);
    assert!(offset_of!(NativeCallV1, status) == 32);
    assert!(offset_of!(NativeCallV1, reserved) == 36);
    assert!(offset_of!(NativeCallV1, arguments) == 40);
    assert!(offset_of!(NativeCallV1, returns) == 296);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<NativeRequestIdV1>() == NATIVE_REQUEST_V1_SIZE as usize);
    assert!(align_of::<NativeRequestIdV1>() == 8);
    assert!(offset_of!(NativeRequestIdV1, size) == 0);
    assert!(offset_of!(NativeRequestIdV1, version) == 4);
    assert!(offset_of!(NativeRequestIdV1, owner_generation) == 8);
    assert!(offset_of!(NativeRequestIdV1, request_id) == 16);

    assert!(size_of::<NativeRequestStateV1>() == 4);
    assert!(align_of::<NativeRequestStateV1>() == 4);
    assert!(size_of::<NativeCompletionV1>() == NATIVE_COMPLETION_V1_SIZE as usize);
    assert!(align_of::<NativeCompletionV1>() == 8);
    assert!(offset_of!(NativeCompletionV1, size) == 0);
    assert!(offset_of!(NativeCompletionV1, version) == 4);
    assert!(offset_of!(NativeCompletionV1, owner_generation) == 8);
    assert!(offset_of!(NativeCompletionV1, request_id) == 16);
    assert!(offset_of!(NativeCompletionV1, state) == 24);
    assert!(offset_of!(NativeCompletionV1, status) == 28);
    assert!(offset_of!(NativeCompletionV1, flags) == 32);
    assert!(offset_of!(NativeCompletionV1, return_count) == 36);
    assert!(offset_of!(NativeCompletionV1, returns) == 40);

    assert!(size_of::<Option<CallNativeV1Fn>>() == 8);
    assert!(align_of::<Option<CallNativeV1Fn>>() == 8);
    assert!(size_of::<Option<PollNativeV1Fn>>() == 8);
    assert!(align_of::<Option<PollNativeV1Fn>>() == 8);
    assert!(size_of::<Option<CancelNativeV1Fn>>() == 8);
    assert!(align_of::<Option<CancelNativeV1Fn>>() == 8);
    assert!(size_of::<HostApiV2>() == HOST_API_V2_SIZE);
    assert!(align_of::<HostApiV2>() == 8);
    assert!(offset_of!(HostApiV2, v1) == 0);
    assert!(offset_of!(HostApiV2, native_version) == 128);
    assert!(offset_of!(HostApiV2, native_size) == 132);
    assert!(offset_of!(HostApiV2, native_ctx) == 136);
    assert!(offset_of!(HostApiV2, call_native) == 144);
    assert!(offset_of!(HostApiV2, poll_native) == 152);
    assert!(offset_of!(HostApiV2, cancel_native) == 160);
};
