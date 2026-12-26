//! Append-only facade-services tail for the managed host table.
//!
//! `HostApiV5` preserves the complete 264-byte `HostApiV4` prefix (which in
//! turn preserves the 208-byte V3, 168-byte V2, and 128-byte V1 prefixes),
//! then adds a separately versioned facade-services extension at offsets
//! 264..288 on x64: version at 264, size at 268, context at 272, and the
//! callback at 280. Existing `native_size` (168), `console_size` (208), and
//! `world_size` (264) are unchanged; only the V1 `prefix_size` advertises
//! 288. A host advertising any earlier prefix is rejected before any
//! facade-tail bytes are read. When the world tail is absent the publisher
//! still fills the inert V4 block (valid world version/size, null context,
//! no world callbacks) so the facade tail remains at its fixed offsets;
//! the world reader then reports the extension as missing, exactly as it
//! does for an absent native tail on a V2 table.
//!
//! Publication is opt-in at the host-application layer
//! (`SENTINEL_FACADE_SERVICES=1`, exact match only; see the sentinel app
//! and `sentinel-plugin-host` managed bridge). This crate is `no_std` and
//! never reads the environment: a disabled facade service simply leaves
//! this tail absent, and ABI consumers must gate every tail read on the
//! advertised `v1.prefix_size` just like the earlier tails.
//!
//! One generic callback transports every facade operation. The caller
//! supplies exactly [`FACADE_WORD_COUNT_V1`] words; input words are read
//! from the buffer and output words are written back to it. On any
//! non-`Ok` status the host does not publish output words (the caller's
//! buffer is preserved), mirroring the native/world callback contracts.
//! The optional payload is borrowed only for the call. Return values are
//! the managed `NativeCallStatus` codes directly (`Ok` 0,
//! `InvalidArgument` -1, `Bounds` -4, `Fault` -5, `Unsupported` -6,
//! `NotReady` -18, ...; see `managed_native::NativeCallStatus`).
//!
//! Spawn operations 30 through 35 use exactly 16 words and carry no payload.
//! Word 15 carries a nonzero owner token on every spawn call.
//! Every successful spawn reply echoes the owner token in word 15.
//! Reserved words hold zero in spawn inputs and in successful spawn replies.
//! The caller buffer stays unchanged on every non-`Ok` spawn status.

use core::ffi::c_void;
use core::mem::{align_of, offset_of, size_of};
use core::ptr;

use crate::{ABI_VERSION_V1, AbiError, HostApiV4, read_header};

pub const FACADE_HOST_EXTENSION_VERSION_V1: u32 = 1;
pub const HOST_API_V5_SIZE: usize = 288;
/// The generic facade callback always receives exactly this many words.
pub const FACADE_WORD_COUNT_V1: u32 = 16;
/// Transport-level payload ceiling (the world call ceiling). Kind-specific
/// character limits (font name, text length) are enforced by the runtime
/// enqueue path, which reports them as `NativeCallStatus` values.
pub const FACADE_MAX_PAYLOAD_BYTES_V1: u32 = 65536;

/// Operation codes for the generic facade callback, stored as raw `u32`
/// in the callback argument so unknown values can be rejected without
/// constructing an enum.
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacadeOperationV1 {
    /// No inputs. Output: `words[0]` is a [`FacadeFocusV1`] code.
    Focus = 1,
    /// Input: `words[0]` is a Win32 virtual-key code (1..254).
    /// Output: `words[1]` is the down flag (0/1), `words[2]` the tick.
    Key = 2,
    /// Input: `words[0]` is the input group, `words[1]` the control id,
    /// and `words[15]` the candidate generation owner token (a zero
    /// token refuses with `NotReady`). Disabled state is per-owner and
    /// is removed when the owner closes; it never persists across
    /// owners or unload. Output: `words[2]` is the `f32` bit pattern of
    /// the raw sampled control value (zero-extended; the raw sample is
    /// reported even while the control is disabled, and suppressing it
    /// to an effective value is the managed layer's job), `words[3]`
    /// the owner's disabled flag (0/1), `words[4]` the tick.
    Control = 3,
    /// Input: `words[0]` is the input group, `words[1]` the control id,
    /// `words[2]` the disabled flag (0/1), and `words[15]` the owner
    /// token (zero refuses with `NotReady`). The disabled state is
    /// scoped to the owner: closing the owner removes it. No outputs.
    Disable = 4,
    /// No inputs. Output: `words[0]` is the current observation tick.
    Tick = 5,
    /// Input: `words[0]` is a [`FacadeDrawKindV1`] code, `words[1..9]`
    /// are eight `f32` argument slots (each the zero-extended `f32` bit
    /// pattern), `words[9]` is the raw ARGB colour word, and `words[10]`
    /// is the zero-extended `f32` bit pattern of the font size. The
    /// per-kind argument layout is: text
    /// `[x, y, clipX, clipY, clipWidth, clipHeight, hasClip, 0]` with
    /// `hasClip` exactly 0.0 or 1.0 (clip fields finite and, when
    /// `hasClip` is 1.0, clip width/height non-negative),
    /// rectangle `[x, y, width, height, 0, 0, 0, 0]`, line
    /// `[x1, y1, x2, y2, thickness, 0, 0, 0]`, marker
    /// `[x, y, diameter, 0, 0, 0, 0, 0]`. Unused argument slots and, for
    /// non-text kinds, the font-size word must be exactly zero. For
    /// text, the payload is UTF-8 encoded as
    /// `fontName + '\n' + text` (split at the first newline); other
    /// kinds carry no payload. The host transport validates each kind's
    /// dimensions and font constraints against the managed graphics
    /// contract before the runtime queue is consulted; after that
    /// validation a non-opaque colour word (alpha byte other than
    /// 0xFF) refuses with `Unsupported`, matching the binary-only draw
    /// consumer. `words[15]` is
    /// the candidate generation owner token (non-zero for a valid
    /// managed candidate; unknown or closed owners refuse with
    /// `NotReady`). No outputs.
    Enqueue = 10,
    /// No inputs. Output: `words[0]` is the width, `words[1]` the height.
    Resolution = 11,
    /// Input: `words[0..3]` are the `f32` bit patterns of a world
    /// position (x, y, z). Output: `words[3]` and `words[4]` are the
    /// `f32` bit patterns of the projected screen x and y. Without a
    /// proven camera source the status is `Unsupported` (the managed
    /// layer attaches its exact camera-unavailable reason); no
    /// projection is ever fabricated.
    WorldToScreen = 12,
    /// Checkpoint desired-state upsert. Input: `words[0]` is the
    /// registry id, `words[1..4]` the `f32` bit patterns of the world
    /// position (x, y, z), `words[4]` the radius `f32` bits, `words[5]`
    /// the raw ARGB colour word, and `words[6..9]` the direction vector
    /// `f32` bits. The host validates finite position and direction, a
    /// non-zero direction, and a finite radius in `(0, 10000]` before
    /// the bounded (128-record) registry is consulted; after that
    /// validation a non-opaque colour word refuses with `Unsupported`.
    /// `words[15]` is
    /// the candidate generation owner token; unknown or closed owners
    /// refuse with `NotReady`. No outputs.
    CheckpointUpsert = 20,
    /// Checkpoint desired-state delete. Input: `words[0]` is the
    /// registry id and `words[15]` the owner token (unknown or closed
    /// owners refuse with `NotReady`). No outputs.
    CheckpointDelete = 21,
    /// Close one facade owner. Input: `words[15]` is the owner token.
    /// Closing purges the owner's queued draws and checkpoint records
    /// and permanently invalidates the token; the managed layer invokes
    /// this after closing admission and draining its gate. The runtime
    /// close is infallible (closing an unknown owner is a no-op), so the
    /// transport answers `Ok`. No outputs.
    CloseOwner = 22,
    /// Open one facade owner. Input: `words[15]` is the owner token to
    /// register. At most 128 owners may be open at once; opening beyond
    /// the bound refuses (the runtime reports `LimitExceeded`). The
    /// managed worker opens its candidate token before exposing the
    /// facade callbacks. No outputs.
    OpenOwner = 23,
    /// Claim the F8, pad X and rphnotify/rphfault bindings for this generation.
    RegisterControls = 25,
    /// Return event bits, present tick and focus in words 0..3.
    PollControls = 26,
    /// Open a generation for live spawn. Words 0 through 14 hold zero on
    /// input. A successful reply places spawn protocol version 1 in word 0.
    SpawnOpen = 30,
    /// Submit a live spawn. Word 0 holds the world kind (ped 1 or vehicle 2)
    /// and word 1 holds a nonzero `u64` model. Words 2 through 4 hold
    /// absolute XYZ and word 5 holds heading in degrees, each as zero-extended
    /// finite `f32` bits. Word 6 holds a timeout in `1..=60000` milliseconds.
    /// A successful reply places a globally unique ticket in `1..2^63` in
    /// word 0. The ticket belongs to the submitting owner.
    SpawnSubmit = 31,
    /// Poll the live spawn ticket in word 0. A successful reply
    /// writes `[ticket, state, status, flags, kind, model, x, y, z, health,
    /// handle_lo, handle_hi, heading_degrees, 0, 0, owner]`.
    /// States are pending 1, ready 2, failed 3, timed out 4, and cancelled 5.
    /// Status is sign-extended from `i32`. Flag bit 0 is may-have-started and
    /// bit 1 is retained. In Ready receipts, XYZ and heading are zero-extended
    /// finite `f32` bits, health is a nonnegative `i32`, and the handle is
    /// the exact pair of `u64` words with at least one nonzero word. The first
    /// Ready reply validates the creation position within ten metres of the
    /// submitted absolute position. Later Ready replies use owned-hit readbacks
    /// of the same handle pair, which may be reused briefly for successive
    /// getters while another readback is pending. Words 6 through 12 hold zero
    /// in other states. A busy core poll without a usable readback returns
    /// `NotReady`.
    SpawnPoll = 32,
    /// Cancel spawn work for the ticket in word 0. `Ok` confirms that the
    /// ticket has no outstanding spawn work or owned entity. `NotReady`
    /// reports pending cleanup. The owner is the only output on success.
    SpawnCancel = 33,
    /// Delete the entity owned by the ticket in word 0. `Ok` confirms that the
    /// owned-hit queue verified disappearance and released the ticket.
    /// `NotReady` reports pending verification, release or queue access.
    /// The owner is the only output on success.
    SpawnDelete = 34,
    /// Seal the open generation and cancel its outstanding spawn tickets,
    /// including already-created entities. Repeat on `NotReady` while any
    /// obligation remains. `Ok` confirms complete cleanup. The owner is
    /// the only output on success.
    SpawnClose = 35,
    /// Read-only player observation. Input words 0..15 are zero; word 15 is
    /// the opened generation. Output: [version=1, source_sequence, export_frame,
    /// monotonic_age_ms, model, x_bits, y_bits, z_bits, heading_degrees_bits,
    /// health, 0, 0, 0, 0, 0, owner]. Age is at most 1000 ms. No statistics,
    /// entity reference, integer ped id, vehicle or game clock is implied.
    PlayerObservation = 40,
}

impl FacadeOperationV1 {
    pub const fn from_raw(value: u32) -> Option<Self> {
        match value {
            1 => Some(Self::Focus),
            2 => Some(Self::Key),
            3 => Some(Self::Control),
            4 => Some(Self::Disable),
            5 => Some(Self::Tick),
            10 => Some(Self::Enqueue),
            11 => Some(Self::Resolution),
            12 => Some(Self::WorldToScreen),
            20 => Some(Self::CheckpointUpsert),
            21 => Some(Self::CheckpointDelete),
            22 => Some(Self::CloseOwner),
            23 => Some(Self::OpenOwner),
            25 => Some(Self::RegisterControls),
            26 => Some(Self::PollControls),
            30 => Some(Self::SpawnOpen),
            31 => Some(Self::SpawnSubmit),
            32 => Some(Self::SpawnPoll),
            33 => Some(Self::SpawnCancel),
            34 => Some(Self::SpawnDelete),
            35 => Some(Self::SpawnClose),
            40 => Some(Self::PlayerObservation),
            _ => None,
        }
    }
}

/// Focus codes written to `words[0]` by [`FacadeOperationV1::Focus`].
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacadeFocusV1 {
    /// Focus cannot be proven (no host foreground window is configured).
    Unavailable = 0,
    /// The host window exists but is not the foreground window.
    Unfocused = 1,
    /// The host window is the foreground window.
    Focused = 2,
}

impl FacadeFocusV1 {
    pub const fn from_raw(value: u64) -> Option<Self> {
        match value {
            0 => Some(Self::Unavailable),
            1 => Some(Self::Unfocused),
            2 => Some(Self::Focused),
            _ => None,
        }
    }
}

/// Graphics enqueue kinds carried in `words[0]` for
/// [`FacadeOperationV1::Enqueue`].
#[repr(u64)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FacadeDrawKindV1 {
    Text = 1,
    Rectangle = 2,
    Line = 3,
    Marker = 4,
}

impl FacadeDrawKindV1 {
    pub const fn from_raw(value: u64) -> Option<Self> {
        match value {
            1 => Some(Self::Text),
            2 => Some(Self::Rectangle),
            3 => Some(Self::Line),
            4 => Some(Self::Marker),
            _ => None,
        }
    }
}

/// Generic facade-services callback. `words` must address exactly
/// [`FACADE_WORD_COUNT_V1`] initialized words; `payload` must be readable
/// for `payload_len` bytes (and may be null only when `payload_len` is
/// zero). Buffers are borrowed only for the call and must not be mutated
/// concurrently. Returns a managed `NativeCallStatus` code; on `Ok` the
/// operation's output words are published, on any other status they are
/// not. `ctx` is the `facade_ctx` published in the tail, passed through
/// verbatim; a stateless host implementation may publish a null context,
/// which the callback must then not dereference.
pub type FacadeCallV1Fn = unsafe extern "system" fn(
    ctx: *mut c_void,
    operation: u32,
    words: *mut u64,
    word_count: u32,
    payload: *const u8,
    payload_len: u32,
) -> i32;

/// HostApiV4 + append-only facade-services tail. Set
/// `v4.v3.v2.v1.prefix_size` and `facade_size` to
/// [`host_api_v5_prefix()`], keep `v4.v3.v2.v1.version = ABI_VERSION_V1`,
/// and retain every earlier tail size unchanged. The facade service is
/// captured independently of the native, console, and world callbacks: a
/// V5 table whose world tail is inert still exposes a usable facade tail,
/// and a usable world tail needs no facade tail.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct HostApiV5 {
    pub v4: HostApiV4,
    pub facade_version: u32,
    pub facade_size: u32,
    pub facade_ctx: *mut c_void,
    pub facade_call: Option<FacadeCallV1Fn>,
}

pub const fn host_api_v5_prefix() -> u32 {
    HOST_API_V5_SIZE as u32
}

/// Read and validate the facade-services extension using only the
/// advertised prefix. A 128-byte V1, 168-byte V2, 208-byte V3, or 264-byte
/// V4 host is rejected before any facade-tail bytes are read. A usable
/// extension requires the exact facade version, a size covering this
/// layout, and the generic callback. The context may be null for a
/// stateless host implementation (see [`FacadeCallV1Fn`]); the native,
/// console, and world tails are not required here.
///
/// # Safety
/// A non-null pointer must be readable for the eight-byte ABI header and,
/// once its version and prefix are accepted, for [`HOST_API_V5_SIZE`]
/// bytes containing valid `HostApiV5` field representations. The storage
/// must not change during the read. Callback and context lifetimes remain
/// the caller's responsibility.
pub unsafe fn read_host_api_v5(host: *const crate::HostApiV1) -> Result<HostApiV5, AbiError> {
    if host.is_null() {
        return Err(AbiError::Null);
    }
    let (version, prefix) = unsafe { read_header(host.cast::<u8>()) };
    if version != ABI_VERSION_V1 {
        return Err(AbiError::BadVersion(version));
    }
    if (prefix as usize) < HOST_API_V5_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: prefix,
            need: HOST_API_V5_SIZE as u32,
        });
    }
    let raw_ptr = host.cast::<HostApiV5>();
    let facade_version =
        unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).facade_version)) };
    if facade_version != FACADE_HOST_EXTENSION_VERSION_V1 {
        return Err(AbiError::BadVersion(facade_version));
    }
    let facade_size = unsafe { ptr::read_unaligned(ptr::addr_of!((*raw_ptr).facade_size)) };
    if (facade_size as usize) < HOST_API_V5_SIZE {
        return Err(AbiError::PrefixTooSmall {
            got: facade_size,
            need: HOST_API_V5_SIZE as u32,
        });
    }
    let raw = unsafe { ptr::read_unaligned(raw_ptr) };
    if raw.facade_call.is_none() {
        return Err(AbiError::MissingRequired);
    }
    Ok(raw)
}

const _: () = {
    assert!(size_of::<FacadeOperationV1>() == 4);
    assert!(size_of::<FacadeFocusV1>() == 8);
    assert!(size_of::<FacadeDrawKindV1>() == 8);
    assert!(FACADE_WORD_COUNT_V1 == 16);
};

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(size_of::<Option<FacadeCallV1Fn>>() == 8);
    assert!(align_of::<Option<FacadeCallV1Fn>>() == 8);
    assert!(size_of::<HostApiV5>() == HOST_API_V5_SIZE);
    assert!(align_of::<HostApiV5>() == 8);
    assert!(offset_of!(HostApiV5, v4) == 0);
    assert!(offset_of!(HostApiV5, facade_version) == 264);
    assert!(offset_of!(HostApiV5, facade_size) == 268);
    assert!(offset_of!(HostApiV5, facade_ctx) == 272);
    assert!(offset_of!(HostApiV5, facade_call) == 280);
};

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::{
        CONSOLE_HOST_EXTENSION_VERSION_V1, HOST_API_V4_SIZE, HostApiV1, HostApiV2, HostApiV3,
        HostApiV4, NATIVE_HOST_EXTENSION_VERSION_V1, WORLD_VERSION_V1, host_api_v1_prefix,
        host_api_v2_prefix, host_api_v3_prefix, host_api_v4_prefix, read_host_api_v4,
    };

    unsafe extern "system" fn dummy_facade(
        _: *mut c_void,
        _: u32,
        _: *mut u64,
        _: u32,
        _: *const u8,
        _: u32,
    ) -> i32 {
        0
    }

    /// A V5 table whose world tail is inert (valid version/size, no
    /// callbacks), exactly as the host publishes when the world service
    /// is absent but facade services are opted in.
    fn facade_host() -> HostApiV5 {
        HostApiV5 {
            v4: HostApiV4 {
                v3: HostApiV3 {
                    v2: HostApiV2 {
                        v1: HostApiV1 {
                            version: ABI_VERSION_V1,
                            prefix_size: host_api_v5_prefix(),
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
                world_ctx: core::ptr::null_mut(),
                world_open: None,
                world_snapshot: None,
                world_entities: None,
                world_mutate: None,
                world_close: None,
            },
            facade_version: FACADE_HOST_EXTENSION_VERSION_V1,
            facade_size: host_api_v5_prefix(),
            facade_ctx: core::ptr::null_mut(),
            facade_call: Some(dummy_facade),
        }
    }

    #[test]
    fn layout_is_append_only_after_v4() {
        assert_eq!(size_of::<HostApiV5>(), HOST_API_V5_SIZE);
        assert_eq!(HOST_API_V5_SIZE, 288);
        assert_eq!(HOST_API_V4_SIZE, 264);
        assert_eq!(host_api_v5_prefix(), 288);
        assert_eq!(host_api_v4_prefix(), 264);
        assert_eq!(offset_of!(HostApiV5, v4), 0);
        assert_eq!(offset_of!(HostApiV5, facade_version), 264);
        assert_eq!(offset_of!(HostApiV5, facade_size), 268);
        assert_eq!(offset_of!(HostApiV5, facade_ctx), 272);
        assert_eq!(offset_of!(HostApiV5, facade_call), 280);
        assert_eq!(
            offset_of!(HostApiV5, facade_version),
            size_of::<HostApiV4>(),
            "facade tail starts exactly where the V4 prefix ends"
        );
        assert_eq!(size_of::<Option<FacadeCallV1Fn>>(), 8);
    }

    #[test]
    fn operation_focus_and_kind_codes_match_the_transport_contract() {
        let operations = [
            (FacadeOperationV1::Focus, 1),
            (FacadeOperationV1::Key, 2),
            (FacadeOperationV1::Control, 3),
            (FacadeOperationV1::Disable, 4),
            (FacadeOperationV1::Tick, 5),
            (FacadeOperationV1::Enqueue, 10),
            (FacadeOperationV1::Resolution, 11),
            (FacadeOperationV1::WorldToScreen, 12),
            (FacadeOperationV1::CheckpointUpsert, 20),
            (FacadeOperationV1::CheckpointDelete, 21),
            (FacadeOperationV1::CloseOwner, 22),
            (FacadeOperationV1::OpenOwner, 23),
            (FacadeOperationV1::RegisterControls, 25),
            (FacadeOperationV1::PollControls, 26),
            (FacadeOperationV1::SpawnOpen, 30),
            (FacadeOperationV1::SpawnSubmit, 31),
            (FacadeOperationV1::SpawnPoll, 32),
            (FacadeOperationV1::SpawnCancel, 33),
            (FacadeOperationV1::SpawnDelete, 34),
            (FacadeOperationV1::SpawnClose, 35),
        ];
        for (operation, raw) in operations {
            assert_eq!(operation as u32, raw);
            assert_eq!(FacadeOperationV1::from_raw(raw), Some(operation));
        }
        for unknown in [0, 6, 9, 13, 19, 24, 29, 36, u32::MAX] {
            assert_eq!(FacadeOperationV1::from_raw(unknown), None);
        }

        let focus = [
            (FacadeFocusV1::Unavailable, 0),
            (FacadeFocusV1::Unfocused, 1),
            (FacadeFocusV1::Focused, 2),
        ];
        for (state, raw) in focus {
            assert_eq!(state as u64, raw);
            assert_eq!(FacadeFocusV1::from_raw(raw), Some(state));
        }
        assert_eq!(FacadeFocusV1::from_raw(3), None);

        let kinds = [
            (FacadeDrawKindV1::Text, 1),
            (FacadeDrawKindV1::Rectangle, 2),
            (FacadeDrawKindV1::Line, 3),
            (FacadeDrawKindV1::Marker, 4),
        ];
        for (kind, raw) in kinds {
            assert_eq!(kind as u64, raw);
            assert_eq!(FacadeDrawKindV1::from_raw(raw), Some(kind));
        }
        assert_eq!(FacadeDrawKindV1::from_raw(0), None);
        assert_eq!(FacadeDrawKindV1::from_raw(5), None);
        assert_eq!(FACADE_WORD_COUNT_V1, 16);
    }

    #[test]
    fn rejects_null_bad_header_version_and_v1_v4_prefixes_before_tail_access() {
        #[repr(C)]
        struct Header {
            version: u32,
            prefix_size: u32,
        }

        assert_eq!(
            unsafe { read_host_api_v5(core::ptr::null()) }.err(),
            Some(AbiError::Null)
        );
        let mut header = Header {
            version: 2,
            prefix_size: host_api_v5_prefix(),
        };
        assert_eq!(
            unsafe { read_host_api_v5((&header as *const Header).cast()) }.err(),
            Some(AbiError::BadVersion(2))
        );
        header.version = ABI_VERSION_V1;
        for short in [
            host_api_v1_prefix(),
            host_api_v2_prefix(),
            host_api_v3_prefix(),
            host_api_v4_prefix(),
        ] {
            header.prefix_size = short;
            assert_eq!(
                unsafe { read_host_api_v5((&header as *const Header).cast()) }.err(),
                Some(AbiError::PrefixTooSmall {
                    got: short,
                    need: HOST_API_V5_SIZE as u32,
                })
            );
        }
        assert_eq!(host_api_v1_prefix(), 128);
        assert_eq!(host_api_v2_prefix(), 168);
        assert_eq!(host_api_v3_prefix(), 208);
    }

    #[test]
    fn validates_facade_tail_version_size_and_callback() {
        let mut api = facade_host();
        api.facade_version = 2;
        assert_eq!(
            unsafe { read_host_api_v5((&api as *const HostApiV5).cast::<HostApiV1>()) }.err(),
            Some(AbiError::BadVersion(2))
        );
        api.facade_version = FACADE_HOST_EXTENSION_VERSION_V1;
        api.facade_size = HOST_API_V5_SIZE as u32 - 1;
        assert_eq!(
            unsafe { read_host_api_v5((&api as *const HostApiV5).cast::<HostApiV1>()) }.err(),
            Some(AbiError::PrefixTooSmall {
                got: HOST_API_V5_SIZE as u32 - 1,
                need: HOST_API_V5_SIZE as u32,
            })
        );
        api.facade_size = host_api_v5_prefix();
        api.facade_call = None;
        assert_eq!(
            unsafe { read_host_api_v5((&api as *const HostApiV5).cast::<HostApiV1>()) }.err(),
            Some(AbiError::MissingRequired)
        );
        // A null context is usable: the facade callback is stateless and
        // must not dereference a null context.
        api.facade_call = Some(dummy_facade);
        assert!(api.facade_ctx.is_null());
        assert!(
            unsafe { read_host_api_v5((&api as *const HostApiV5).cast::<HostApiV1>()) }.is_ok()
        );
    }

    #[test]
    fn accepts_facade_only_host_with_inert_world_tail_and_future_prefix() {
        // The facade host above has an inert world tail and no native or
        // console callbacks: the facade extension is captured
        // independently of those tails, and the V4 reader reports the
        // inert world extension as missing rather than as a version
        // error.
        let mut api = facade_host();
        api.v4.v3.v2.v1.prefix_size += 8;
        api.facade_size += 8;
        let mut bytes = [0u8; HOST_API_V5_SIZE + 1];
        let unaligned = unsafe { bytes.as_mut_ptr().add(1).cast::<HostApiV5>() };
        unsafe { core::ptr::write_unaligned(unaligned, api) };
        let host = unaligned.cast::<HostApiV1>();
        let read = unsafe { read_host_api_v5(host) }.unwrap();
        assert_eq!(read.v4.v3.v2.v1.prefix_size, host_api_v5_prefix() + 8);
        assert_eq!(read.facade_size, host_api_v5_prefix() + 8);
        assert!(read.facade_call.is_some());
        assert!(read.v4.world_open.is_none());
        assert!(read.v4.world_close.is_none());
        assert_eq!(
            unsafe { read_host_api_v4(host) }.err(),
            Some(AbiError::MissingRequired)
        );
    }

    #[test]
    fn v5_table_with_live_world_tail_still_reads_as_v4() {
        // Prefix compatibility: a consumer that only understands V4 sees
        // a valid V4 prefix (advertised size 288, world_size still 264)
        // in a V5 table whose world callbacks are live.
        unsafe extern "system" fn dummy_open(_: *mut c_void, _: *mut crate::WorldOwnerV1) -> i32 {
            0
        }
        unsafe extern "system" fn dummy_snapshot(
            _: *mut c_void,
            _: *const crate::WorldOwnerV1,
            _: *const crate::WorldEntityRefV1,
            _: *mut crate::WorldEntityV1,
        ) -> i32 {
            0
        }
        unsafe extern "system" fn dummy_entities(
            _: *mut c_void,
            _: *const crate::WorldOwnerV1,
            _: *const crate::WorldQueryV1,
            _: *mut crate::WorldEntityV1,
            _: u32,
            _: *mut u32,
            _: *mut u32,
        ) -> i32 {
            0
        }
        unsafe extern "system" fn dummy_mutate(
            _: *mut c_void,
            _: *const crate::WorldOwnerV1,
            _: *const crate::WorldMutationV1,
        ) -> i32 {
            0
        }
        unsafe extern "system" fn dummy_close(
            _: *mut c_void,
            _: *const crate::WorldOwnerV1,
        ) -> i32 {
            0
        }
        let mut api = facade_host();
        api.v4.world_ctx = core::ptr::NonNull::<u8>::dangling().as_ptr().cast();
        api.v4.world_open = Some(dummy_open);
        api.v4.world_snapshot = Some(dummy_snapshot);
        api.v4.world_entities = Some(dummy_entities);
        api.v4.world_mutate = Some(dummy_mutate);
        api.v4.world_close = Some(dummy_close);
        let host = (&api as *const HostApiV5).cast::<HostApiV1>();
        let v4 = unsafe { read_host_api_v4(host) }.unwrap();
        assert_eq!(v4.v3.v2.v1.prefix_size, host_api_v5_prefix());
        assert_eq!(v4.world_size, host_api_v4_prefix());
        assert!(unsafe { read_host_api_v5(host) }.is_ok());
    }
}
