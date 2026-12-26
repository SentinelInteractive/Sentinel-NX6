//! Typed, bounded host-side marshalling for `NativeCallV1` arguments and returns.
//!
//! Only typed [`NativeArgument`] values are accepted: there is no raw-qword
//! constructor and no caller-pointer argument, because untyped slots cannot
//! prove a schema. This module calls no native and enables no entry.
//!
//! Vectors use three low-dword/`f32`, zero-high-dword cells: a host
//! marshalling schema only, not a proven live/title vector ABI.
//!
//! Strings are host-owned [`CString`]s. Only the crate-private unsafe
//! `with_slots` materialises their pointers, immediately before a synchronous
//! entry and scrubbed afterward; `wire_slots` rejects strings instead of
//! leaking a host pointer. String returns are never decoded or dereferenced:
//! [`decode_returns`] reports [`MarshalError::UnsupportedReturnString`].

use sentinel_plugin_abi::managed_native::{NATIVE_ARGUMENT_SLOTS_V1, NATIVE_RETURN_SLOTS_V1};
use std::ffi::CString;
use std::fmt;

/// Maximum byte length (UTF-8 payload, excluding the terminator) of one string argument.
pub const MAX_STRING_BYTES: usize = 1024;

/// Maximum total byte length (UTF-8 payloads, excluding terminators) of all
/// strings owned by one [`OwnedNativeArguments`].
pub const MAX_OWNED_STRING_BYTES: usize = 4096;

/// Maximum argument slots, taken from `sentinel_plugin_abi::managed_native`.
pub const MAX_ARGUMENT_SLOTS: usize = NATIVE_ARGUMENT_SLOTS_V1;

/// Maximum return slots, taken from `sentinel_plugin_abi::managed_native`.
pub const MAX_RETURN_SLOTS: usize = NATIVE_RETURN_SLOTS_V1;

/// One typed native argument. This is the only accepted input shape: callers
/// nominate a concrete type per argument instead of supplying raw qwords.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeArgument {
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Bool(bool),
    /// Three host-schema slots (see module docs): each component is an `f32`
    /// in the low dword with a zeroed high dword.
    Vector3([f32; 3]),
    String(String),
}

/// The declared shape of a decoded native return.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NativeReturnKind {
    I32,
    U32,
    I64,
    U64,
    F32,
    F64,
    Bool,
    Vector3,
    String,
}

impl NativeReturnKind {
    /// Number of slots a well-formed return of this kind occupies. `String`
    /// would occupy one pointer slot, but [`decode_returns`] still rejects it
    /// before any count or poison interpretation.
    pub const fn slot_count(self) -> usize {
        match self {
            Self::Vector3 => 3,
            Self::I32
            | Self::U32
            | Self::I64
            | Self::U64
            | Self::F32
            | Self::F64
            | Self::Bool
            | Self::String => 1,
        }
    }
}

/// One decoded native return value. There is intentionally no raw-pointer
/// variant: a string return cannot be represented without a proven
/// copy/lifetime rule, so it is an error rather than a pointer.
#[derive(Clone, Debug, PartialEq)]
pub enum NativeReturnValue {
    I32(i32),
    U32(u32),
    I64(i64),
    U64(u64),
    F32(f32),
    F64(f64),
    Bool(bool),
    Vector3([f32; 3]),
}

/// A rejected marshalling or return-decoding operation. Every variant is a
/// plain-data description so callers and tests can match it exactly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MarshalError {
    /// The arguments need more slots than `MAX_ARGUMENT_SLOTS` allows.
    TooManyArgumentSlots { slots: usize, max_slots: usize },
    /// One string exceeds `MAX_STRING_BYTES`.
    StringTooLong { len: usize, max_len: usize },
    /// The owned strings together exceed `MAX_OWNED_STRING_BYTES`.
    OwnedStringBytesExceeded {
        total_bytes: usize,
        max_bytes: usize,
    },
    /// A string contains an interior NUL byte and cannot become a `CString`.
    StringInteriorNul,
    /// A finite-only float slot held NaN or infinity. `value` is the would-be
    /// slot bits for arguments, or the offending slot for returns.
    NonFiniteF32 { value: u64 },
    /// See [`MarshalError::NonFiniteF32`].
    NonFiniteF64 { value: u64 },
    /// A vector component (argument or return) is NaN or infinity.
    NonFiniteVectorComponent { component: usize },
    /// Strings cannot cross the wire representation; synchronous entry uses
    /// the crate-private unsafe `with_slots` instead.
    UnsupportedString,
    /// String returns are never decoded (no title-pointer dereference).
    UnsupportedReturnString,
    /// `count` did not exactly match the slot count required by the kind.
    WrongReturnCount { expected: usize, actual: usize },
    /// A used return slot still holds its poison canary: nothing wrote it.
    PoisonedReturn { slot: usize },
    /// A bool slot was neither the canonical `0` nor `1` qword.
    NonCanonicalBool { value: u64 },
    /// An `i32` slot was not the sign-extension of its low dword.
    NonCanonicalI32 { value: u64 },
    /// A `u32` slot had a nonzero high dword instead of zero-extension.
    NonCanonicalU32 { value: u64 },
    /// An `f32` slot had a nonzero high dword instead of a zeroed high dword.
    NonCanonicalF32 { value: u64 },
    /// A vector component slot had a nonzero high dword.
    NonCanonicalVectorComponent { component: usize, value: u64 },
}

impl fmt::Display for MarshalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooManyArgumentSlots { slots, max_slots } => write!(
                f,
                "native arguments occupy {slots} slots, exceeding the maximum of {max_slots}"
            ),
            Self::StringTooLong { len, max_len } => write!(
                f,
                "native string argument is {len} bytes, exceeding the maximum of {max_len}"
            ),
            Self::OwnedStringBytesExceeded {
                total_bytes,
                max_bytes,
            } => write!(
                f,
                "owned native strings total {total_bytes} bytes, exceeding the maximum of {max_bytes}"
            ),
            Self::StringInteriorNul => {
                f.write_str("native string argument contains an interior NUL byte")
            }
            Self::NonFiniteF32 { value } => {
                write!(f, "non-finite f32 native value in slot bits {value:#018x}")
            }
            Self::NonFiniteF64 { value } => {
                write!(f, "non-finite f64 native value in slot bits {value:#018x}")
            }
            Self::NonFiniteVectorComponent { component } => {
                write!(f, "non-finite vector component {component} in native value")
            }
            Self::UnsupportedString => {
                f.write_str("string native arguments are not supported in wire slots")
            }
            Self::UnsupportedReturnString => f.write_str("string native returns are not supported"),
            Self::WrongReturnCount { expected, actual } => write!(
                f,
                "native return count is {actual}, expected exactly {expected}"
            ),
            Self::PoisonedReturn { slot } => {
                write!(
                    f,
                    "native return slot {slot} was not written (still poisoned)"
                )
            }
            Self::NonCanonicalBool { value } => {
                write!(
                    f,
                    "native bool return slot {value:#018x} is not canonical 0 or 1"
                )
            }
            Self::NonCanonicalI32 { value } => write!(
                f,
                "native i32 return slot {value:#018x} is not sign-extended"
            ),
            Self::NonCanonicalU32 { value } => {
                write!(
                    f,
                    "native u32 return slot {value:#018x} is not zero-extended"
                )
            }
            Self::NonCanonicalF32 { value } => write!(
                f,
                "native f32 return slot {value:#018x} does not have a zeroed high dword"
            ),
            Self::NonCanonicalVectorComponent { component, value } => write!(
                f,
                "native vector component {component} slot {value:#018x} does not have a zeroed high dword"
            ),
        }
    }
}

impl std::error::Error for MarshalError {}

/// One string argument awaiting pointer materialisation: which argument slot
/// it fills, and which owned `CString` supplies the bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct StringSlot {
    slot: usize,
    owner: usize,
}

/// Bounded, validated native arguments plus the heap strings they reference.
///
/// `args` holds encoded slots with a zero tail beyond `count`; string slots
/// keep a zero placeholder and are live only inside crate-private `with_slots`.
/// Moving this struct does not move the `CString` heap allocations, so their
/// addresses stay stable across moves.
#[derive(Debug)]
pub struct OwnedNativeArguments {
    args: [u64; MAX_ARGUMENT_SLOTS],
    count: usize,
    argument_count: usize,
    string_owners: Vec<CString>,
    string_slots: Vec<StringSlot>,
}

impl OwnedNativeArguments {
    /// Encode `arguments` into at most `MAX_ARGUMENT_SLOTS` slots.
    ///
    /// Encodings: `I32` is sign-extended, `U32` zero-extended, `I64`/`U64`
    /// are stored as-is, `F32` occupies the low dword with a zeroed high
    /// dword, `F64` occupies the full qword, `Bool` is `1`/`0`, and
    /// `Vector3` takes three consecutive low-dword/zero-high cells (host
    /// schema only, not a proven live vector ABI). Non-finite floats and
    /// vector components, strings over `MAX_STRING_BYTES`, strings with an
    /// interior NUL, cumulative owned string bytes over
    /// `MAX_OWNED_STRING_BYTES`, and slot totals over `MAX_ARGUMENT_SLOTS`
    /// are all rejected; no partial value is produced.
    pub fn new(arguments: &[NativeArgument]) -> Result<Self, MarshalError> {
        // `len()` is O(1): reject oversized inputs before scanning them.
        if arguments.len() > MAX_ARGUMENT_SLOTS {
            return Err(MarshalError::TooManyArgumentSlots {
                slots: usize::MAX,
                max_slots: MAX_ARGUMENT_SLOTS,
            });
        }
        let total_slots = arguments
            .iter()
            .try_fold(0usize, |total, argument| {
                total.checked_add(match argument {
                    NativeArgument::Vector3(_) => 3,
                    _ => 1,
                })
            })
            .ok_or(MarshalError::TooManyArgumentSlots {
                slots: usize::MAX,
                max_slots: MAX_ARGUMENT_SLOTS,
            })?;
        if total_slots > MAX_ARGUMENT_SLOTS {
            return Err(MarshalError::TooManyArgumentSlots {
                slots: total_slots,
                max_slots: MAX_ARGUMENT_SLOTS,
            });
        }

        let mut owned = Self {
            args: [0; MAX_ARGUMENT_SLOTS],
            count: 0,
            argument_count: arguments.len(),
            string_owners: Vec::new(),
            string_slots: Vec::new(),
        };
        let mut owned_bytes = 0usize;

        for argument in arguments {
            match argument {
                NativeArgument::I32(value) => {
                    owned.args[owned.count] = (*value as i64) as u64;
                    owned.count += 1;
                }
                NativeArgument::U32(value) => {
                    owned.args[owned.count] = u64::from(*value);
                    owned.count += 1;
                }
                NativeArgument::I64(value) => {
                    owned.args[owned.count] = *value as u64;
                    owned.count += 1;
                }
                NativeArgument::U64(value) => {
                    owned.args[owned.count] = *value;
                    owned.count += 1;
                }
                NativeArgument::F32(value) => {
                    if !value.is_finite() {
                        return Err(MarshalError::NonFiniteF32 {
                            value: u64::from(value.to_bits()),
                        });
                    }
                    owned.args[owned.count] = u64::from(value.to_bits());
                    owned.count += 1;
                }
                NativeArgument::F64(value) => {
                    if !value.is_finite() {
                        return Err(MarshalError::NonFiniteF64 {
                            value: value.to_bits(),
                        });
                    }
                    owned.args[owned.count] = value.to_bits();
                    owned.count += 1;
                }
                NativeArgument::Bool(value) => {
                    owned.args[owned.count] = u64::from(*value);
                    owned.count += 1;
                }
                NativeArgument::Vector3(components) => {
                    for (component, value) in components.iter().enumerate() {
                        if !value.is_finite() {
                            return Err(MarshalError::NonFiniteVectorComponent { component });
                        }
                        owned.args[owned.count + component] = u64::from(value.to_bits());
                    }
                    owned.count += 3;
                }
                NativeArgument::String(value) => {
                    if value.len() > MAX_STRING_BYTES {
                        return Err(MarshalError::StringTooLong {
                            len: value.len(),
                            max_len: MAX_STRING_BYTES,
                        });
                    }
                    if value.as_bytes().contains(&0) {
                        return Err(MarshalError::StringInteriorNul);
                    }
                    owned_bytes = owned_bytes.saturating_add(value.len());
                    if owned_bytes > MAX_OWNED_STRING_BYTES {
                        return Err(MarshalError::OwnedStringBytesExceeded {
                            total_bytes: owned_bytes,
                            max_bytes: MAX_OWNED_STRING_BYTES,
                        });
                    }
                    let c_string = CString::new(value.as_str())
                        .map_err(|_| MarshalError::StringInteriorNul)?;
                    let owner = owned.string_owners.len();
                    owned.string_owners.push(c_string);
                    owned.string_slots.push(StringSlot {
                        slot: owned.count,
                        owner,
                    });
                    owned.args[owned.count] = 0;
                    owned.count += 1;
                }
            }
        }

        Ok(owned)
    }

    /// Number of argument slots in use (a `Vector3` argument counts three).
    pub fn slot_count(&self) -> usize {
        self.count
    }

    /// Number of typed arguments this value was built from.
    pub fn typed_argument_count(&self) -> usize {
        self.argument_count
    }

    /// Whether any argument is a host-owned string.
    pub fn has_strings(&self) -> bool {
        !self.string_slots.is_empty()
    }

    /// Run `f` with the active argument slots while string pointers are live.
    ///
    /// String pointers are filled immediately before `f` runs and scrubbed
    /// back to zero immediately afterwards, also on panic (resumed after
    /// scrubbing). The slice has exactly [`OwnedNativeArguments::slot_count`]
    /// elements.
    ///
    /// # Safety
    ///
    /// Synchronous-only use: the caller must guarantee that `f` completes
    /// entirely on the calling thread before returning, and that neither `f`
    /// nor the native entry it invokes retains the slice or any string
    /// pointer beyond that return, copies slots bearing pointers to queued,
    /// stored, or cross-thread state, or returns a pointer to the caller.
    /// The native entry may read each string pointer only as a NUL-terminated
    /// string for the duration of the call; it must not write to, free, or
    /// store through it. The exclusive `&mut self` borrow must keep `self`
    /// and its string owners alive and unmoved for the whole call.
    pub(crate) unsafe fn with_slots<R>(&mut self, f: impl FnOnce(&[u64]) -> R) -> R {
        for entry in &self.string_slots {
            let owner = &self.string_owners[entry.owner];
            self.args[entry.slot] = owner.as_ptr() as u64;
        }
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| f(&self.args[..self.count])));
        for entry in &self.string_slots {
            self.args[entry.slot] = 0;
        }
        match result {
            Ok(value) => value,
            Err(payload) => std::panic::resume_unwind(payload),
        }
    }

    /// The full wire slot array, with every unused slot zero.
    ///
    /// Returns [`MarshalError::UnsupportedString`] when any string argument
    /// is present: a host string pointer must never be copied into a queued,
    /// stored, or otherwise asynchronous `NativeCallV1` record.
    pub fn wire_slots(&self) -> Result<[u64; MAX_ARGUMENT_SLOTS], MarshalError> {
        if self.has_strings() {
            return Err(MarshalError::UnsupportedString);
        }
        Ok(self.args)
    }
}

/// Distinct per-slot canaries to pre-fill a return array with before a native
/// entry runs. A slot still holding its canary after the call was not written,
/// which [`decode_returns`] rejects instead of decoding stale bytes.
pub fn poisoned_returns() -> [u64; MAX_RETURN_SLOTS] {
    [
        0x5052_504F_4953_0101,
        0x5052_504F_4953_0102,
        0x5052_504F_4953_0103,
        0x5052_504F_4953_0104,
        0x5052_504F_4953_0105,
        0x5052_504F_4953_0106,
        0x5052_504F_4953_0107,
        0x5052_504F_4953_0108,
    ]
}

/// Decode the `count` used cells of a return array for a declared `kind`.
///
/// Validation order is exact count first, then the poison canary of every
/// used cell, then the canonical encoding for the kind. `String` is rejected
/// as [`MarshalError::UnsupportedReturnString`] before any of that: its slot
/// would be an uninterpreted title pointer and is never dereferenced.
pub fn decode_returns(
    kind: NativeReturnKind,
    slots: &[u64; MAX_RETURN_SLOTS],
    count: usize,
) -> Result<NativeReturnValue, MarshalError> {
    if kind == NativeReturnKind::String {
        return Err(MarshalError::UnsupportedReturnString);
    }

    let expected = kind.slot_count();
    if count != expected {
        return Err(MarshalError::WrongReturnCount {
            expected,
            actual: count,
        });
    }

    let poison = poisoned_returns();
    for slot in 0..count {
        if slots[slot] == poison[slot] {
            return Err(MarshalError::PoisonedReturn { slot });
        }
    }

    match kind {
        NativeReturnKind::I32 => {
            let value = slots[0];
            let decoded = value as u32 as i32;
            if value != (i64::from(decoded)) as u64 {
                return Err(MarshalError::NonCanonicalI32 { value });
            }
            Ok(NativeReturnValue::I32(decoded))
        }
        NativeReturnKind::U32 => {
            let value = slots[0];
            if value >> 32 != 0 {
                return Err(MarshalError::NonCanonicalU32 { value });
            }
            Ok(NativeReturnValue::U32(value as u32))
        }
        NativeReturnKind::I64 => Ok(NativeReturnValue::I64(slots[0] as i64)),
        NativeReturnKind::U64 => Ok(NativeReturnValue::U64(slots[0])),
        NativeReturnKind::F32 => {
            let value = slots[0];
            if value >> 32 != 0 {
                return Err(MarshalError::NonCanonicalF32 { value });
            }
            let decoded = f32::from_bits(value as u32);
            if !decoded.is_finite() {
                return Err(MarshalError::NonFiniteF32 { value });
            }
            Ok(NativeReturnValue::F32(decoded))
        }
        NativeReturnKind::F64 => {
            let value = slots[0];
            let decoded = f64::from_bits(value);
            if !decoded.is_finite() {
                return Err(MarshalError::NonFiniteF64 { value });
            }
            Ok(NativeReturnValue::F64(decoded))
        }
        NativeReturnKind::Bool => match slots[0] {
            0 => Ok(NativeReturnValue::Bool(false)),
            1 => Ok(NativeReturnValue::Bool(true)),
            value => Err(MarshalError::NonCanonicalBool { value }),
        },
        NativeReturnKind::Vector3 => {
            let mut components = [0.0f32; 3];
            for (component, decoded) in components.iter_mut().enumerate() {
                let value = slots[component];
                if value >> 32 != 0 {
                    return Err(MarshalError::NonCanonicalVectorComponent { component, value });
                }
                let component_value = f32::from_bits(value as u32);
                if !component_value.is_finite() {
                    return Err(MarshalError::NonFiniteVectorComponent { component });
                }
                *decoded = component_value;
            }
            Ok(NativeReturnValue::Vector3(components))
        }
        // Handled before count/poison validation above; kept for exhaustiveness.
        NativeReturnKind::String => Err(MarshalError::UnsupportedReturnString),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn returns_with(used: &[u64]) -> [u64; MAX_RETURN_SLOTS] {
        let mut slots = poisoned_returns();
        slots[..used.len()].copy_from_slice(used);
        slots
    }

    fn f32_slot(value: f32) -> u64 {
        u64::from(value.to_bits())
    }

    #[test]
    fn abi_slot_constants_are_the_marshal_limits() {
        assert_eq!(MAX_ARGUMENT_SLOTS, NATIVE_ARGUMENT_SLOTS_V1);
        assert_eq!(MAX_ARGUMENT_SLOTS, 32);
        assert_eq!(MAX_RETURN_SLOTS, NATIVE_RETURN_SLOTS_V1);
        assert_eq!(MAX_RETURN_SLOTS, 8);
    }

    #[test]
    fn scalar_type_bits_are_canonical() {
        let owned = OwnedNativeArguments::new(&[
            NativeArgument::I32(-2),
            NativeArgument::U32(0xDEAD_BEEF),
            NativeArgument::I64(-9),
            NativeArgument::U64(0x0123_4567_89AB_CDEF),
            NativeArgument::F32(1.5),
            NativeArgument::F64(-2.5),
            NativeArgument::Bool(true),
            NativeArgument::Bool(false),
        ])
        .unwrap();

        assert_eq!(owned.typed_argument_count(), 8);
        assert_eq!(owned.slot_count(), 8);
        assert!(!owned.has_strings());

        let wire = owned.wire_slots().unwrap();
        assert_eq!(wire[0], 0xFFFF_FFFF_FFFF_FFFE);
        assert_eq!(wire[1], 0x0000_0000_DEAD_BEEF);
        assert_eq!(wire[2], (-9i64) as u64);
        assert_eq!(wire[3], 0x0123_4567_89AB_CDEF);
        assert_eq!(wire[4], f32_slot(1.5));
        assert_eq!(wire[5], (-2.5f64).to_bits());
        assert_eq!(wire[6], 1);
        assert_eq!(wire[7], 0);
        assert!(wire[8..].iter().all(|slot| *slot == 0));
    }

    #[test]
    fn vector_occupies_three_low_dword_zero_high_slots() {
        let owned =
            OwnedNativeArguments::new(&[NativeArgument::Vector3([1.0, -2.0, 0.5])]).unwrap();

        assert_eq!(owned.typed_argument_count(), 1);
        assert_eq!(owned.slot_count(), 3);

        let wire = owned.wire_slots().unwrap();
        assert_eq!(wire[0], f32_slot(1.0));
        assert_eq!(wire[1], f32_slot(-2.0));
        assert_eq!(wire[2], f32_slot(0.5));
        assert!(wire[..3].iter().all(|slot| slot >> 32 == 0));
        assert!(wire[3..].iter().all(|slot| *slot == 0));
    }

    #[test]
    fn empty_arguments_marshal_to_zero_slots() {
        let mut owned = OwnedNativeArguments::new(&[]).unwrap();
        assert_eq!(owned.slot_count(), 0);
        assert_eq!(owned.typed_argument_count(), 0);
        assert_eq!(owned.wire_slots().unwrap(), [0; MAX_ARGUMENT_SLOTS]);
        unsafe { owned.with_slots(|slots| assert!(slots.is_empty())) }
    }

    #[test]
    fn string_pointer_is_stable_across_moves_and_only_live_inside_with_slots() {
        use std::ffi::{CStr, c_char};

        let mut owned = OwnedNativeArguments::new(&[
            NativeArgument::String("hello".to_owned()),
            NativeArgument::I32(7),
        ])
        .unwrap();
        assert!(owned.has_strings());
        assert_eq!(owned.slot_count(), 2);
        // No live pointer is stored outside `with_slots`.
        assert_eq!(owned.args[0], 0);
        assert_eq!(owned.wire_slots(), Err(MarshalError::UnsupportedString));

        let mut first_pointer = 0usize;
        unsafe {
            owned.with_slots(|slots| {
                assert_eq!(slots.len(), 2);
                assert_eq!(slots[1], 7);
                first_pointer = slots[0] as usize;
                assert_ne!(first_pointer, 0);
                let text = unsafe { CStr::from_ptr(first_pointer as *const c_char) };
                assert_eq!(text.to_str().unwrap(), "hello");
            })
        };
        assert_eq!(owned.args[0], 0);

        // Move the owner (twice, including through a `Box`): the `CString`
        // heap allocation does not relocate, so the pointer is unchanged.
        let mut boxed = Box::new(owned);
        let mut second_pointer = 0usize;
        unsafe { boxed.with_slots(|slots| second_pointer = slots[0] as usize) };
        assert_eq!(second_pointer, first_pointer);
        assert_eq!(boxed.args[0], 0);
    }

    #[test]
    fn with_slots_scrubs_string_pointers_on_panic() {
        let mut owned =
            OwnedNativeArguments::new(&[NativeArgument::String("boom".to_owned())]).unwrap();

        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
            owned.with_slots(|slots| {
                assert_ne!(slots[0], 0);
                panic!("synthetic native entry panic");
            })
        }));

        assert!(outcome.is_err());
        assert_eq!(owned.args[0], 0);
    }

    #[test]
    fn slot_bounds_reject_overflowing_arguments() {
        let thirty_two = vec![NativeArgument::U64(1); 32];
        let owned = OwnedNativeArguments::new(&thirty_two).unwrap();
        assert_eq!(owned.slot_count(), MAX_ARGUMENT_SLOTS);

        let thirty_three = vec![NativeArgument::U64(1); 33];
        assert_eq!(
            OwnedNativeArguments::new(&thirty_three).unwrap_err(),
            MarshalError::TooManyArgumentSlots {
                slots: usize::MAX,
                max_slots: MAX_ARGUMENT_SLOTS,
            }
        );

        // Eleven vectors need 33 slots even though there are only 11 arguments.
        let vectors = vec![NativeArgument::Vector3([0.0, 0.0, 0.0]); 11];
        assert_eq!(
            OwnedNativeArguments::new(&vectors).unwrap_err(),
            MarshalError::TooManyArgumentSlots {
                slots: 33,
                max_slots: MAX_ARGUMENT_SLOTS,
            }
        );
    }

    #[test]
    fn nonfinite_arguments_are_rejected() {
        assert!(matches!(
            OwnedNativeArguments::new(&[NativeArgument::F32(f32::NAN)]).unwrap_err(),
            MarshalError::NonFiniteF32 { .. }
        ));
        assert_eq!(
            OwnedNativeArguments::new(&[NativeArgument::F64(f64::INFINITY)]).unwrap_err(),
            MarshalError::NonFiniteF64 {
                value: f64::INFINITY.to_bits(),
            }
        );
        assert_eq!(
            OwnedNativeArguments::new(&[NativeArgument::Vector3([0.0, f32::NAN, 1.0])])
                .unwrap_err(),
            MarshalError::NonFiniteVectorComponent { component: 1 }
        );
        assert_eq!(
            OwnedNativeArguments::new(&[NativeArgument::Vector3([0.0, 1.0, f32::NEG_INFINITY])])
                .unwrap_err(),
            MarshalError::NonFiniteVectorComponent { component: 2 }
        );
    }

    #[test]
    fn string_bounds_and_interior_nul_are_rejected() {
        let too_long = "a".repeat(MAX_STRING_BYTES + 1);
        assert_eq!(
            OwnedNativeArguments::new(&[NativeArgument::String(too_long)]).unwrap_err(),
            MarshalError::StringTooLong {
                len: MAX_STRING_BYTES + 1,
                max_len: MAX_STRING_BYTES,
            }
        );

        // Exactly at the per-string limit is accepted.
        let at_limit = "a".repeat(MAX_STRING_BYTES);
        assert!(OwnedNativeArguments::new(&[NativeArgument::String(at_limit)]).is_ok());

        assert_eq!(
            OwnedNativeArguments::new(&[NativeArgument::String("a\0b".to_owned())]).unwrap_err(),
            MarshalError::StringInteriorNul
        );

        // Four maximum strings exactly fill the owned-byte budget...
        let four_at_limit: Vec<NativeArgument> = (0..4)
            .map(|_| NativeArgument::String("a".repeat(MAX_STRING_BYTES)))
            .collect();
        assert!(OwnedNativeArguments::new(&four_at_limit).is_ok());

        // ...and a fifth exceeds it.
        let five_at_limit: Vec<NativeArgument> = (0..5)
            .map(|_| NativeArgument::String("a".repeat(MAX_STRING_BYTES)))
            .collect();
        assert_eq!(
            OwnedNativeArguments::new(&five_at_limit).unwrap_err(),
            MarshalError::OwnedStringBytesExceeded {
                total_bytes: 5 * MAX_STRING_BYTES,
                max_bytes: MAX_OWNED_STRING_BYTES,
            }
        );
    }

    #[test]
    fn wire_slots_rejects_any_string_argument() {
        let owned = OwnedNativeArguments::new(&[
            NativeArgument::I32(1),
            NativeArgument::String("name".to_owned()),
        ])
        .unwrap();
        assert_eq!(owned.wire_slots(), Err(MarshalError::UnsupportedString));
    }

    #[test]
    fn poison_canaries_are_distinct_and_unwritten_slots_are_rejected() {
        let poison = poisoned_returns();
        for left in 0..poison.len() {
            for right in (left + 1)..poison.len() {
                assert_ne!(poison[left], poison[right]);
            }
        }

        // No write at all: the used cell still holds its canary.
        assert_eq!(
            decode_returns(NativeReturnKind::I32, &poison, 1),
            Err(MarshalError::PoisonedReturn { slot: 0 })
        );

        // A partially written vector reports the exact unwritten component.
        let partial = returns_with(&[f32_slot(1.0), f32_slot(2.0)]);
        assert_eq!(
            decode_returns(NativeReturnKind::Vector3, &partial, 3),
            Err(MarshalError::PoisonedReturn { slot: 2 })
        );
    }

    #[test]
    fn returns_decode_happy_paths() {
        assert_eq!(
            decode_returns(
                NativeReturnKind::I32,
                &returns_with(&[0xFFFF_FFFF_FFFF_FFFFu64]),
                1,
            ),
            Ok(NativeReturnValue::I32(-1))
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::U32,
                &returns_with(&[0x0000_0000_DEAD_BEEFu64]),
                1,
            ),
            Ok(NativeReturnValue::U32(0xDEAD_BEEF))
        );
        assert_eq!(
            decode_returns(NativeReturnKind::I64, &returns_with(&[(-42i64) as u64]), 1,),
            Ok(NativeReturnValue::I64(-42))
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::U64,
                &returns_with(&[0x0123_4567_89AB_CDEF]),
                1,
            ),
            Ok(NativeReturnValue::U64(0x0123_4567_89AB_CDEF))
        );
        assert_eq!(
            decode_returns(NativeReturnKind::F32, &returns_with(&[f32_slot(1.5)]), 1),
            Ok(NativeReturnValue::F32(1.5))
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::F64,
                &returns_with(&[(-2.5f64).to_bits()]),
                1,
            ),
            Ok(NativeReturnValue::F64(-2.5))
        );
        assert_eq!(
            decode_returns(NativeReturnKind::Bool, &returns_with(&[1]), 1),
            Ok(NativeReturnValue::Bool(true))
        );
        assert_eq!(
            decode_returns(NativeReturnKind::Bool, &returns_with(&[0]), 1),
            Ok(NativeReturnValue::Bool(false))
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::Vector3,
                &returns_with(&[f32_slot(1.0), f32_slot(-2.0), f32_slot(0.5)]),
                3,
            ),
            Ok(NativeReturnValue::Vector3([1.0, -2.0, 0.5]))
        );
    }

    #[test]
    fn returns_reject_wrong_counts_before_decoding() {
        assert_eq!(
            decode_returns(NativeReturnKind::Vector3, &returns_with(&[0, 0]), 2),
            Err(MarshalError::WrongReturnCount {
                expected: 3,
                actual: 2,
            })
        );
        assert_eq!(
            decode_returns(NativeReturnKind::I32, &returns_with(&[]), 0),
            Err(MarshalError::WrongReturnCount {
                expected: 1,
                actual: 0,
            })
        );
        assert_eq!(
            decode_returns(NativeReturnKind::Bool, &returns_with(&[1, 0]), 2),
            Err(MarshalError::WrongReturnCount {
                expected: 1,
                actual: 2,
            })
        );
    }

    #[test]
    fn returns_reject_noncanonical_and_nonfinite_encodings() {
        // i32 must be sign-extended, not merely low-dword correct.
        assert_eq!(
            decode_returns(
                NativeReturnKind::I32,
                &returns_with(&[0x0000_0000_FFFF_FFFF]),
                1,
            ),
            Err(MarshalError::NonCanonicalI32 {
                value: 0x0000_0000_FFFF_FFFF,
            })
        );
        // u32 must be zero-extended.
        assert_eq!(
            decode_returns(
                NativeReturnKind::U32,
                &returns_with(&[0x0000_0001_0000_0000]),
                1,
            ),
            Err(MarshalError::NonCanonicalU32 {
                value: 0x0000_0001_0000_0000,
            })
        );
        // bool admits only the canonical qwords 0 and 1.
        assert_eq!(
            decode_returns(NativeReturnKind::Bool, &returns_with(&[2]), 1),
            Err(MarshalError::NonCanonicalBool { value: 2 })
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::Bool,
                &returns_with(&[(1u64 << 63) | 1]),
                1
            ),
            Err(MarshalError::NonCanonicalBool {
                value: (1u64 << 63) | 1,
            })
        );
        // f32 high dword must be zero, and the low dword must be finite.
        let f32_high = (1u64 << 32) | f32_slot(1.5);
        assert_eq!(
            decode_returns(NativeReturnKind::F32, &returns_with(&[f32_high]), 1),
            Err(MarshalError::NonCanonicalF32 { value: f32_high })
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::F32,
                &returns_with(&[f32_slot(f32::NAN)]),
                1,
            ),
            Err(MarshalError::NonFiniteF32 {
                value: f32_slot(f32::NAN),
            })
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::F64,
                &returns_with(&[f64::INFINITY.to_bits()]),
                1,
            ),
            Err(MarshalError::NonFiniteF64 {
                value: f64::INFINITY.to_bits(),
            })
        );
        // Vector components follow the same low-dword/zero-high finite rule.
        let vector_high = (3u64 << 32) | f32_slot(9.0);
        assert_eq!(
            decode_returns(
                NativeReturnKind::Vector3,
                &returns_with(&[f32_slot(1.0), vector_high, f32_slot(3.0)]),
                3,
            ),
            Err(MarshalError::NonCanonicalVectorComponent {
                component: 1,
                value: vector_high,
            })
        );
        assert_eq!(
            decode_returns(
                NativeReturnKind::Vector3,
                &returns_with(&[f32_slot(1.0), f32_slot(2.0), f32_slot(f32::INFINITY)]),
                3,
            ),
            Err(MarshalError::NonFiniteVectorComponent { component: 2 })
        );
    }

    #[test]
    fn string_returns_are_unsupported_without_dereferencing() {
        // Even a plausible-looking pointer value is never interpreted.
        assert_eq!(
            decode_returns(
                NativeReturnKind::String,
                &returns_with(&[0x0000_0000_0040_0000]),
                1
            ),
            Err(MarshalError::UnsupportedReturnString)
        );
        assert_eq!(
            decode_returns(NativeReturnKind::String, &poisoned_returns(), 1),
            Err(MarshalError::UnsupportedReturnString)
        );
    }

    #[test]
    fn marshal_errors_are_std_errors_with_messages() {
        fn assert_std_error<T: std::error::Error>(_: &T) {}

        let error = MarshalError::UnsupportedString;
        assert_std_error(&error);
        assert!(error.to_string().contains("string"));

        let error = MarshalError::PoisonedReturn { slot: 3 };
        assert!(error.to_string().contains('3'));
    }

    #[test]
    fn return_kind_slot_counts_match_the_schema() {
        assert_eq!(NativeReturnKind::Vector3.slot_count(), 3);
        assert_eq!(NativeReturnKind::I32.slot_count(), 1);
        assert_eq!(NativeReturnKind::Bool.slot_count(), 1);
        assert_eq!(NativeReturnKind::String.slot_count(), 1);
    }
}
