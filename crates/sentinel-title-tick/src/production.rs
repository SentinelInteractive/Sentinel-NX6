//! Fail-closed production hook seam.
//!
//! Per `rph-integration/production-title-tick-feasibility.md`, gate T0
//! is not closed: there is no independently proven exact-build ABI,
//! static site/return-edge contract, or fault contract for the
//! candidate outermost-return wrapper. Until T0 closes, this interface
//! installs nothing, unconditionally. There is no flag, boolean, token
//! or setter a caller can use to unlock a real patch, and this module
//! contains no patching code of any kind: supplying a known candidate
//! address and caller-proposed bytes changes nothing.
//!
//! The T2 gate below encodes only the pinned image identity recorded in
//! `rph-integration/title-tick-t0.md` (preferred base `0x140000000`,
//! wrapper RVA `0x3DE1F10`). It installs nothing either: T0 remains
//! unresolved, no verified-evidence value can be constructed in safe
//! code, and no platform patching contract is implemented here. A
//! request whose identity checks all pass is still refused.

use std::convert::Infallible;
use std::fmt;

/// One unresolved T0 contract element blocking any production hook.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductionBlockReason {
    /// Exact-build calling convention / signature not yet proven.
    T0AbiUnresolved,
    /// Static site shape (bytes, call sites, all exits) not yet proven.
    T0StaticContractUnresolved,
    /// Return-edge contract (which returns are ordinary, what state
    /// they carry) not yet proven.
    T0ReturnEdgeUnresolved,
    /// Fault contract (exception behaviour through the seam) not yet
    /// proven.
    T0FaultEdgeUnresolved,
}

impl ProductionBlockReason {
    pub const ALL: [Self; 4] = [
        Self::T0AbiUnresolved,
        Self::T0StaticContractUnresolved,
        Self::T0ReturnEdgeUnresolved,
        Self::T0FaultEdgeUnresolved,
    ];

    pub const fn description(self) -> &'static str {
        match self {
            Self::T0AbiUnresolved => "T0 ABI contract unresolved",
            Self::T0StaticContractUnresolved => "T0 static contract unresolved",
            Self::T0ReturnEdgeUnresolved => "T0 return-edge contract unresolved",
            Self::T0FaultEdgeUnresolved => "T0 fault-edge contract unresolved",
        }
    }
}

/// The only outcome of attempting a production install while T0 is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProductionBlocked {
    pub reasons: [ProductionBlockReason; 4],
}

impl ProductionBlocked {
    pub const T0_UNRESOLVED: Self = Self {
        reasons: ProductionBlockReason::ALL,
    };
}

impl fmt::Display for ProductionBlocked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, reason) in self.reasons.iter().enumerate() {
            if index > 0 {
                f.write_str("; ")?;
            }
            f.write_str(reason.description())?;
        }
        Ok(())
    }
}

impl std::error::Error for ProductionBlocked {}

/// A caller-supplied candidate site. The address and `expected_bytes`
/// are arbitrary caller-proposed values taken as an untrusted claim;
/// install never compares, trusts, or acts on them. Knowing a
/// plausible address is evidence for investigation only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CandidateSite {
    pub preferred_va: u64,
    pub rva: u64,
    pub expected_bytes: &'static [u8],
}

impl CandidateSite {
    pub const fn new(preferred_va: u64, rva: u64, expected_bytes: &'static [u8]) -> Self {
        Self {
            preferred_va,
            rva,
            expected_bytes,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProductionRemoveOutcome {
    /// Nothing was ever installed, so nothing can be removed.
    NotInstalled,
}

/// Production hook interface. Permanently blocked behind T0: every
/// install attempt returns [`ProductionBlocked`] with all four
/// unresolved reasons. The type is a unit: it holds no state, exposes
/// no mutating unlock path, and its successful-install count is
/// structurally zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProductionHook;

impl ProductionHook {
    pub const fn new() -> Self {
        Self
    }

    /// Always fails closed with the T0 block, for any candidate —
    /// including a known address with caller-proposed bytes.
    pub fn install(&self, _candidate: &CandidateSite) -> Result<(), ProductionBlocked> {
        Err(ProductionBlocked::T0_UNRESOLVED)
    }

    /// Always `true` while this seam exists; there is intentionally no
    /// counterpart that could make it false.
    pub const fn is_blocked(&self) -> bool {
        true
    }

    pub const fn successful_install_count(&self) -> usize {
        0
    }

    /// Nothing was installed, so removal is always a no-op report.
    pub fn uninstall(&self) -> ProductionRemoveOutcome {
        ProductionRemoveOutcome::NotInstalled
    }
}

/// SHA-256 identity of a title image. The field is private: values are
/// built only through [`TitleSha256::from_bytes`] or
/// [`TitleSha256::parse_hex`], and compared as whole digests.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TitleSha256([u8; 32]);

/// The one pinned original-image SHA-256 supported by the T2 gate,
/// recorded from the exact supplied image in
/// `rph-integration/title-tick-t0.md`.
pub const SUPPORTED_TITLE_SHA256: TitleSha256 = TitleSha256([
    0xE9, 0x50, 0x20, 0xB2, 0xFA, 0x4A, 0x72, 0x1D, 0xB3, 0xDF, 0x59, 0xFD, 0xEC, 0xF7, 0x56, 0x21,
    0x73, 0x0A, 0xC5, 0x59, 0xD8, 0x83, 0x52, 0x52, 0xF6, 0xC3, 0xB6, 0x58, 0xD5, 0xA0, 0x89, 0x93,
]);

/// Preferred image base of the pinned title image.
pub const SUPPORTED_TITLE_PREFERRED_BASE: u64 = 0x1_4000_0000;

/// RVA of the candidate wrapper entry in the pinned title image.
pub const SUPPORTED_TITLE_TARGET_RVA: u64 = 0x3DE_1F10;

/// Preferred VA of the candidate wrapper entry (`0x143DE1F10`).
pub const SUPPORTED_TITLE_TARGET_VA: u64 =
    SUPPORTED_TITLE_PREFERRED_BASE + SUPPORTED_TITLE_TARGET_RVA;

/// The 14-byte wrapper entry prefix recorded in the bounded T0 disassembly.
/// Matching this prefix supplies no ABI, unwind, patch or removal proof.
pub const SUPPORTED_TITLE_ENTRY_BYTES: [u8; 14] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x54, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x30,
];

/// Why a hex string is not a canonical title SHA-256.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TitleSha256ParseError {
    /// Input is not exactly 64 hex digits (no `0x` prefix, no
    /// surrounding whitespace, no other length is accepted).
    InvalidLength,
    /// Input contains a character that is not an ASCII hex digit.
    InvalidHexDigit,
}

impl TitleSha256ParseError {
    pub const fn description(self) -> &'static str {
        match self {
            Self::InvalidLength => "title SHA-256 hex must be exactly 64 hex digits",
            Self::InvalidHexDigit => "title SHA-256 hex contains a non-hex digit",
        }
    }
}

impl fmt::Display for TitleSha256ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.description())
    }
}

impl std::error::Error for TitleSha256ParseError {}

const fn hex_digit_value(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

pub(crate) fn bytes_as_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0F) as usize] as char);
    }
    out
}

impl TitleSha256 {
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Parses exactly 64 ASCII hex digits (upper or lower case) into a
    /// digest. Any other length or any non-hex byte is rejected; the
    /// input is never trimmed or otherwise normalized.
    pub fn parse_hex(text: &str) -> Result<Self, TitleSha256ParseError> {
        let raw = text.as_bytes();
        if raw.len() != 64 {
            return Err(TitleSha256ParseError::InvalidLength);
        }
        let mut bytes = [0u8; 32];
        for (index, byte) in bytes.iter_mut().enumerate() {
            let high =
                hex_digit_value(raw[2 * index]).ok_or(TitleSha256ParseError::InvalidHexDigit)?;
            let low = hex_digit_value(raw[2 * index + 1])
                .ok_or(TitleSha256ParseError::InvalidHexDigit)?;
            *byte = (high << 4) | low;
        }
        Ok(Self(bytes))
    }

    /// Renders the digest as 64 lowercase hex digits.
    pub fn to_hex(self) -> String {
        bytes_as_hex(&self.0)
    }
}

/// Authority token for a closed T0. While T0 is unresolved this type
/// is deliberately unconstructible in safe code, everywhere: it has
/// no constructor, factory, `Default`, public field, or test-fixture
/// path, and its only field is [`Infallible`], which has no value a
/// caller (or a fixture inside this crate) could supply. Supplying
/// `None` is therefore the only reachable state, and it must never be
/// treated as a closeable gap filled by a boolean or a crafted value.
///
/// ```compile_fail
/// use sentinel_title_tick::VerifiedT0Evidence;
/// let _evidence = VerifiedT0Evidence {};
/// ```
#[derive(Debug)]
pub struct VerifiedT0Evidence {
    _authority: Infallible,
}

/// Caller-supplied T2 install claim. Every field is an untrusted
/// assertion to be checked against the pinned identity and each
/// other; `enabled: true` alone qualifies nothing, and satisfying
/// every field still refuses while T0 and the platform contract are
/// open. This request carries no function pointer, callback, replacement
/// instruction bytes, or OS handle.
#[derive(Debug)]
pub struct T2InstallRequest<'a> {
    /// Master switch claimed by the caller. `false` refuses at the
    /// explicit-disable gate; `true` merely lets later checks run.
    pub enabled: bool,
    /// SHA-256 of the original on-disk title image. Must equal
    /// [`SUPPORTED_TITLE_SHA256`] exactly.
    pub original_sha256: TitleSha256,
    /// Original-source SHA-256 associated with the loaded module mapping.
    /// This is not a hash of the prepared, relocated or TLS-rewritten image.
    /// Must equal `original_sha256` exactly.
    pub mapped_original_sha256: TitleSha256,
    /// Loaded base the caller expects. `0` is a missing observation.
    pub expected_loaded_base: u64,
    /// Loaded base actually observed for the mapped image. `0` is a
    /// missing observation. Must equal `expected_loaded_base`.
    pub actual_loaded_base: u64,
    /// Read-only entry-prefix claim for the actual loaded base plus target
    /// RVA. Must match the complete recorded prefix, including its length.
    pub mapped_site_bytes: &'a [u8],
    /// Loader-saved title TLS index. `None` is missing; `u32::MAX` is
    /// the reserved out-of-indexes sentinel, not a saved index.
    pub saved_title_tls_index: Option<u32>,
    /// T0 closure evidence. Currently always `None` in safe code:
    /// [`VerifiedT0Evidence`] cannot be constructed while T0 is open.
    pub t0_evidence: Option<&'a VerifiedT0Evidence>,
}

/// The exact reason a T2 install was refused. Install never succeeds,
/// so every outcome is one of these values, in the check order
/// documented on [`T2ProductionHook::install`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum T2Refusal {
    /// The `t2` cargo feature is not enabled.
    FeatureDisabled,
    /// The request explicitly set `enabled: false`.
    ExplicitlyDisabled,
    /// `original_sha256` is not the pinned supported digest.
    OriginalHashMismatch,
    /// `mapped_original_sha256` differs from `original_sha256`.
    MappingIdentityMismatch,
    /// Expected or actual loaded base is zero (missing observation).
    MissingLoadedBase,
    /// Expected and actual loaded bases differ.
    LoadedBaseMismatch,
    /// Loaded base plus target RVA overflows `u64`.
    TargetAddressOverflow,
    /// Mapped entry prefix differs in length or contents from T0's prefix.
    SiteBytesMismatch,
    /// No saved title TLS index was supplied.
    MissingTlsIndex,
    /// Saved title TLS index is the reserved `u32::MAX` sentinel.
    InvalidTlsIndex,
    /// No T0 evidence was supplied; T0 remains unresolved.
    T0Unresolved,
    /// Even a hypothetical T0 proof would not suffice: no platform
    /// patching/install contract is implemented behind this gate.
    PlatformContractUnavailable,
}

impl T2Refusal {
    pub const fn description(self) -> &'static str {
        match self {
            Self::FeatureDisabled => "T2 feature is disabled",
            Self::ExplicitlyDisabled => "T2 install request is explicitly disabled",
            Self::OriginalHashMismatch => {
                "original title SHA-256 does not match the pinned identity"
            }
            Self::MappingIdentityMismatch => {
                "mapped title SHA-256 does not match the original identity"
            }
            Self::MissingLoadedBase => "expected or actual loaded base is missing (zero)",
            Self::LoadedBaseMismatch => "expected and actual loaded bases differ",
            Self::TargetAddressOverflow => "loaded base plus target RVA overflows u64",
            Self::SiteBytesMismatch => "mapped wrapper entry prefix differs from T0 bytes",
            Self::MissingTlsIndex => "saved title TLS index is missing",
            Self::InvalidTlsIndex => "saved title TLS index is the reserved u32::MAX sentinel",
            Self::T0Unresolved => "T0 evidence is absent; T0 remains unresolved",
            Self::PlatformContractUnavailable => "platform patching contract is unavailable",
        }
    }
}

impl fmt::Display for T2Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.description())
    }
}

impl std::error::Error for T2Refusal {}

/// Fail-closed T2 production gate. A unit type: it holds no function
/// pointers, callbacks, patching state, or OS state, exposes no setter
/// or token that could unlock an install, and its successful-install
/// count is structurally zero. [`T2ProductionHook::install`] checks,
/// in order: the `t2` feature gate, the explicit `enabled` flag, the
/// exact pinned original hash, mapped/original identity equality,
/// nonzero and equal loaded bases, `u64` overflow of loaded base plus
/// target RVA, the recorded entry prefix, a present non-sentinel TLS index, and T0
/// evidence — then still refuses, because the platform patching
/// contract behind this gate does not exist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct T2ProductionHook;

impl T2ProductionHook {
    pub const fn new() -> Self {
        Self
    }

    /// Always fails closed with the first applicable [`T2Refusal`].
    /// There is no input — including a fully correct identity claim —
    /// for which this returns `Ok`.
    pub fn install(&self, request: &T2InstallRequest<'_>) -> Result<(), T2Refusal> {
        if !cfg!(feature = "t2") {
            return Err(T2Refusal::FeatureDisabled);
        }
        if !request.enabled {
            return Err(T2Refusal::ExplicitlyDisabled);
        }
        if request.original_sha256 != SUPPORTED_TITLE_SHA256 {
            return Err(T2Refusal::OriginalHashMismatch);
        }
        if request.mapped_original_sha256 != request.original_sha256 {
            return Err(T2Refusal::MappingIdentityMismatch);
        }
        if request.expected_loaded_base == 0 || request.actual_loaded_base == 0 {
            return Err(T2Refusal::MissingLoadedBase);
        }
        if request.expected_loaded_base != request.actual_loaded_base {
            return Err(T2Refusal::LoadedBaseMismatch);
        }
        if request
            .actual_loaded_base
            .checked_add(SUPPORTED_TITLE_TARGET_RVA)
            .is_none()
        {
            return Err(T2Refusal::TargetAddressOverflow);
        }
        if request.mapped_site_bytes != SUPPORTED_TITLE_ENTRY_BYTES {
            return Err(T2Refusal::SiteBytesMismatch);
        }
        if request.saved_title_tls_index.is_none() {
            return Err(T2Refusal::MissingTlsIndex);
        }
        if request.saved_title_tls_index == Some(u32::MAX) {
            return Err(T2Refusal::InvalidTlsIndex);
        }
        if request.t0_evidence.is_none() {
            return Err(T2Refusal::T0Unresolved);
        }
        // Unreachable today (no `VerifiedT0Evidence` value can be
        // constructed), and still a refusal if that ever changes: a
        // T0 proof alone does not create a platform contract.
        Err(T2Refusal::PlatformContractUnavailable)
    }

    /// Always `true` while this gate exists; there is intentionally no
    /// counterpart that could make it false.
    pub const fn is_blocked(&self) -> bool {
        true
    }

    pub const fn successful_install_count(&self) -> usize {
        0
    }

    /// Nothing was installed, so removal is always a no-op report.
    pub fn uninstall(&self) -> ProductionRemoveOutcome {
        ProductionRemoveOutcome::NotInstalled
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_candidate_is_blocked_and_nothing_installs() {
        let hook = ProductionHook::new();
        // The feasibility report's rank-1 candidate address. The bytes
        // below are arbitrary caller-proposed bytes, not the title's
        // real bytes; install ignores both either way.
        const SITE: CandidateSite =
            CandidateSite::new(0x143_DE1_F10, 0x3DE_1F10, &[0x90, 0x90, 0x90, 0x90]);

        assert_eq!(hook.successful_install_count(), 0);

        let blocked = hook.install(&SITE).unwrap_err();
        assert_eq!(blocked, ProductionBlocked::T0_UNRESOLVED);
        assert_eq!(blocked.reasons, ProductionBlockReason::ALL);
        assert!(hook.is_blocked());
        assert_eq!(hook.successful_install_count(), 0);

        for _ in 0..3 {
            assert!(hook.install(&SITE).is_err());
        }
        assert_eq!(hook.successful_install_count(), 0);
        assert_eq!(hook.uninstall(), ProductionRemoveOutcome::NotInstalled);
        assert_eq!(hook.successful_install_count(), 0);
    }

    const PINNED_HEX: &str = "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993";

    /// A request satisfying every identity check the gate performs.
    /// `t0_evidence` stays `None`: no `VerifiedT0Evidence` value can
    /// be constructed while T0 is unresolved, even from tests.
    fn valid_t2_request<'a>() -> T2InstallRequest<'a> {
        T2InstallRequest {
            enabled: true,
            original_sha256: SUPPORTED_TITLE_SHA256,
            mapped_original_sha256: SUPPORTED_TITLE_SHA256,
            expected_loaded_base: SUPPORTED_TITLE_PREFERRED_BASE,
            actual_loaded_base: SUPPORTED_TITLE_PREFERRED_BASE,
            mapped_site_bytes: &SUPPORTED_TITLE_ENTRY_BYTES,
            saved_title_tls_index: Some(7),
            t0_evidence: None,
        }
    }

    /// Without the `t2` feature the feature gate fires before every
    /// other check, so assertions about later refusals must expect
    /// `FeatureDisabled` in that configuration.
    fn expected_t2_refusal(refusal_when_t2_enabled: T2Refusal) -> T2Refusal {
        if cfg!(feature = "t2") {
            refusal_when_t2_enabled
        } else {
            T2Refusal::FeatureDisabled
        }
    }

    #[test]
    fn title_sha256_parses_and_round_trips_pinned_hex() {
        let parsed = TitleSha256::parse_hex(PINNED_HEX).unwrap();
        assert_eq!(parsed, SUPPORTED_TITLE_SHA256);
        assert_eq!(parsed.to_hex(), PINNED_HEX);
        assert_eq!(SUPPORTED_TITLE_SHA256.to_hex(), PINNED_HEX);
        assert_eq!(
            TitleSha256::from_bytes(*parsed.as_bytes()),
            SUPPORTED_TITLE_SHA256
        );
        assert_eq!(
            TitleSha256::parse_hex(&PINNED_HEX.to_uppercase()),
            Ok(SUPPORTED_TITLE_SHA256)
        );
    }

    #[test]
    fn title_sha256_parse_hex_rejects_noncanonical_input() {
        assert_eq!(
            TitleSha256::parse_hex(""),
            Err(TitleSha256ParseError::InvalidLength)
        );
        assert_eq!(
            TitleSha256::parse_hex("e950"),
            Err(TitleSha256ParseError::InvalidLength)
        );
        assert_eq!(
            TitleSha256::parse_hex(&format!("0x{}", SUPPORTED_TITLE_SHA256.to_hex())),
            Err(TitleSha256ParseError::InvalidLength)
        );
        assert_eq!(
            TitleSha256::parse_hex(&format!(" {} ", SUPPORTED_TITLE_SHA256.to_hex())),
            Err(TitleSha256ParseError::InvalidLength)
        );
        assert_eq!(
            TitleSha256::parse_hex(&"g".repeat(64)),
            Err(TitleSha256ParseError::InvalidHexDigit)
        );
    }

    #[test]
    fn t2_feature_gate_and_explicit_disable_refuse_with_cfg() {
        let hook = T2ProductionHook::new();

        // A fully correct identity: refused at the feature gate when
        // `t2` is off, and at the T0 gate when it is on.
        assert_eq!(
            hook.install(&valid_t2_request()),
            Err(expected_t2_refusal(T2Refusal::T0Unresolved))
        );

        let mut disabled = valid_t2_request();
        disabled.enabled = false;
        assert_eq!(
            hook.install(&disabled),
            Err(expected_t2_refusal(T2Refusal::ExplicitlyDisabled))
        );

        assert!(hook.is_blocked());
        assert_eq!(hook.successful_install_count(), 0);
        assert_eq!(hook.uninstall(), ProductionRemoveOutcome::NotInstalled);
        assert_eq!(hook.successful_install_count(), 0);
    }

    #[test]
    fn t2_exact_hash_and_mapping_mismatches_refuse() {
        let hook = T2ProductionHook::new();
        let zero = TitleSha256::from_bytes([0u8; 32]);

        let mut wrong_original = valid_t2_request();
        wrong_original.original_sha256 = zero;
        assert_eq!(
            hook.install(&wrong_original),
            Err(expected_t2_refusal(T2Refusal::OriginalHashMismatch))
        );

        let mut wrong_mapping = valid_t2_request();
        wrong_mapping.mapped_original_sha256 = zero;
        assert_eq!(
            hook.install(&wrong_mapping),
            Err(expected_t2_refusal(T2Refusal::MappingIdentityMismatch))
        );

        assert_eq!(hook.successful_install_count(), 0);
        assert_eq!(hook.uninstall(), ProductionRemoveOutcome::NotInstalled);
    }

    #[test]
    fn t2_missing_unequal_and_overflowing_bases_refuse() {
        let hook = T2ProductionHook::new();

        let mut missing_expected = valid_t2_request();
        missing_expected.expected_loaded_base = 0;
        assert_eq!(
            hook.install(&missing_expected),
            Err(expected_t2_refusal(T2Refusal::MissingLoadedBase))
        );

        let mut missing_actual = valid_t2_request();
        missing_actual.actual_loaded_base = 0;
        assert_eq!(
            hook.install(&missing_actual),
            Err(expected_t2_refusal(T2Refusal::MissingLoadedBase))
        );

        let mut unequal = valid_t2_request();
        unequal.actual_loaded_base = SUPPORTED_TITLE_PREFERRED_BASE + 0x1000;
        assert_eq!(
            hook.install(&unequal),
            Err(expected_t2_refusal(T2Refusal::LoadedBaseMismatch))
        );

        let mut overflowing = valid_t2_request();
        overflowing.expected_loaded_base = u64::MAX;
        overflowing.actual_loaded_base = u64::MAX;
        assert_eq!(
            hook.install(&overflowing),
            Err(expected_t2_refusal(T2Refusal::TargetAddressOverflow))
        );

        assert_eq!(hook.successful_install_count(), 0);
    }

    #[test]
    fn t2_missing_or_sentinel_tls_index_refuses() {
        let hook = T2ProductionHook::new();

        let mut missing = valid_t2_request();
        missing.saved_title_tls_index = None;
        assert_eq!(
            hook.install(&missing),
            Err(expected_t2_refusal(T2Refusal::MissingTlsIndex))
        );

        let mut sentinel = valid_t2_request();
        sentinel.saved_title_tls_index = Some(u32::MAX);
        assert_eq!(
            hook.install(&sentinel),
            Err(expected_t2_refusal(T2Refusal::InvalidTlsIndex))
        );

        // Index 0 is a real saved index, not the sentinel: this one
        // passes the TLS gate and is refused later, at T0.
        let mut zero_index = valid_t2_request();
        zero_index.saved_title_tls_index = Some(0);
        assert_eq!(
            hook.install(&zero_index),
            Err(expected_t2_refusal(T2Refusal::T0Unresolved))
        );

        assert_eq!(hook.successful_install_count(), 0);
    }

    #[test]
    fn t2_truncated_extended_or_changed_entry_bytes_refuse() {
        let hook = T2ProductionHook::new();
        let mut request = valid_t2_request();
        for length in 0..SUPPORTED_TITLE_ENTRY_BYTES.len() {
            request.mapped_site_bytes = &SUPPORTED_TITLE_ENTRY_BYTES[..length];
            assert_eq!(
                hook.install(&request),
                Err(expected_t2_refusal(T2Refusal::SiteBytesMismatch))
            );
        }
        let mut extended = SUPPORTED_TITLE_ENTRY_BYTES.to_vec();
        extended.push(0);
        request.mapped_site_bytes = &extended;
        assert_eq!(
            hook.install(&request),
            Err(expected_t2_refusal(T2Refusal::SiteBytesMismatch))
        );
        for index in 0..SUPPORTED_TITLE_ENTRY_BYTES.len() {
            let mut changed = SUPPORTED_TITLE_ENTRY_BYTES;
            changed[index] ^= 1;
            let mut changed_request = valid_t2_request();
            changed_request.mapped_site_bytes = &changed;
            assert_eq!(
                hook.install(&changed_request),
                Err(expected_t2_refusal(T2Refusal::SiteBytesMismatch))
            );
        }
        assert_eq!(hook.successful_install_count(), 0);
    }

    #[test]
    fn t2_correct_identity_still_refuses_while_t0_unresolved() {
        let hook = T2ProductionHook::new();
        let request = valid_t2_request();

        assert_eq!(SUPPORTED_TITLE_PREFERRED_BASE, 0x1_4000_0000);
        assert_eq!(SUPPORTED_TITLE_TARGET_RVA, 0x3DE_1F10);
        assert_eq!(SUPPORTED_TITLE_TARGET_VA, 0x143_DE1_F10);
        assert_eq!(
            request.original_sha256.to_hex(),
            "e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993"
        );

        // Every check passes except T0 (and the unreachable platform
        // contract behind it): still refused, every time.
        for _ in 0..3 {
            assert_eq!(
                hook.install(&request),
                Err(expected_t2_refusal(T2Refusal::T0Unresolved))
            );
            assert_eq!(hook.successful_install_count(), 0);
        }
        assert!(hook.is_blocked());
        assert_eq!(hook.uninstall(), ProductionRemoveOutcome::NotInstalled);
        assert_eq!(hook.successful_install_count(), 0);
    }
}
