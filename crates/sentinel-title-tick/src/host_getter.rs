//! Narrow public diagnostic facade for the host getter.
//!
//! This module exposes only configuration and scalar diagnostic receipts.
//! Actual qualification, observation, and lease types remain private to the
//! `t3` module. An [`ImageClaim`] is untrusted scalar metadata: it carries no
//! pointer and grants no execution authority. The fixed getter target is
//! validated internally before any diagnostic path can use it.
//! Public polling never observes title memory or calls a native boundary. Even
//! without the dry-run setting it reports missing live qualification.

use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use sentinel_plugin_abi::managed_native::NativeCallStatus;

/// Relative virtual address of the fixed scalar getter in the title image.
pub const GETTER_RVA: u64 = 0x03E8_5810;

/// Relative virtual address of the fixed global read by the getter path.
pub const GLOBAL_RVA: u64 = 0x0ABB_EF40;

/// Whether the AV-only C boundary is compiled for this target.
///
/// The `t3` module gate assures the feature is enabled where this facade is
/// wired; the boundary itself exists only on Windows x86_64 MSVC.
pub const AV_BOUNDARY_COMPILED: bool =
    cfg!(all(windows, target_arch = "x86_64", target_env = "msvc"));

/// Why getter diagnostic configuration was rejected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The getter was enabled without a requested observer.
    ObserverRequired,
    /// The getter was enabled but no arm-at duration was supplied.
    MissingArmAt,
    /// The arm-at value was not a nonempty ASCII decimal `u64` second count.
    InvalidArmAt,
    /// The dry-run setting was present but was not exactly `"1"`.
    InvalidDryRun,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ObserverRequired => "host getter diagnostic requires an observer",
            Self::MissingArmAt => "SENTINEL_T3_ARM_AT is required when the host getter is enabled",
            Self::InvalidArmAt => {
                "SENTINEL_T3_ARM_AT must be a nonnegative decimal u64 duration in seconds"
            }
            Self::InvalidDryRun => "SENTINEL_T3_DRY_RUN must be \"1\" when present",
        })
    }
}

impl Error for ConfigError {}

/// Parsed host getter configuration.
///
/// All fields are private. Values are built only through
/// [`Options::parse`] or [`Options::from_env`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Options {
    arm_at: Duration,
    dry_run: bool,
    observer_requested: bool,
}

impl Options {
    /// Reads only `SENTINEL_T3_GETTER`, `SENTINEL_T3_ARM_AT`, and
    /// `SENTINEL_T3_DRY_RUN`, then delegates to [`Options::parse`].
    pub fn from_env(observer_requested: bool) -> Result<Option<Self>, ConfigError> {
        let flag = std::env::var_os("SENTINEL_T3_GETTER");
        let arm_at = std::env::var_os("SENTINEL_T3_ARM_AT");
        let dry_run = std::env::var_os("SENTINEL_T3_DRY_RUN");
        Self::parse(
            flag.as_deref(),
            arm_at.as_deref(),
            dry_run.as_deref(),
            observer_requested,
        )
    }

    /// Pure parser for the three host getter settings.
    ///
    /// Anything other than an exact flag value of `"1"` disables the
    /// diagnostic and returns `Ok(None)` inertly, ignoring the other
    /// settings. When enabled, an observer must have been requested, the
    /// arm-at value is required, and a present dry-run value must be
    /// exactly `"1"`; a malformed dry-run setting never falls back to a
    /// live attempt.
    /// `observer_requested` is configuration only, never proof that the observer
    /// is armed or qualified to issue a context lease.
    pub fn parse(
        flag: Option<&OsStr>,
        arm_at: Option<&OsStr>,
        dry_run: Option<&OsStr>,
        observer_requested: bool,
    ) -> Result<Option<Self>, ConfigError> {
        if !is_exact_one(flag) {
            return Ok(None);
        }
        if !observer_requested {
            return Err(ConfigError::ObserverRequired);
        }
        let arm_at = parse_arm_at(arm_at)?;
        let dry_run = match dry_run {
            None => false,
            Some(value) if value.as_encoded_bytes() == b"1" => true,
            Some(_) => return Err(ConfigError::InvalidDryRun),
        };
        Ok(Some(Self {
            arm_at,
            dry_run,
            observer_requested,
        }))
    }

    /// Elapsed duration at which the diagnostic first becomes due.
    pub const fn arm_at(&self) -> Duration {
        self.arm_at
    }

    /// Whether the diagnostic is confined to a dry run.
    pub const fn dry_run(&self) -> bool {
        self.dry_run
    }

    /// Whether an observer was requested when these options were parsed.
    pub(crate) const fn observer_requested(&self) -> bool {
        self.observer_requested
    }
}

fn is_exact_one(value: Option<&OsStr>) -> bool {
    value.is_some_and(|value| value.as_encoded_bytes() == b"1")
}

fn parse_arm_at(value: Option<&OsStr>) -> Result<Duration, ConfigError> {
    let Some(value) = value else {
        return Err(ConfigError::MissingArmAt);
    };
    let bytes = value.as_encoded_bytes();
    if bytes.is_empty() {
        return Err(ConfigError::MissingArmAt);
    }
    let mut seconds: u64 = 0;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return Err(ConfigError::InvalidArmAt);
        }
        let digit = u64::from(byte - b'0');
        seconds = seconds
            .checked_mul(10)
            .and_then(|value| value.checked_add(digit))
            .ok_or(ConfigError::InvalidArmAt)?;
    }
    Ok(Duration::from_secs(seconds))
}

/// Untrusted scalar claim about the loaded title image.
///
/// These fields are metadata assertions only. They contain no pointers and
/// confer no execution authority; the fixed target they name is validated
/// internally against the pinned identity before use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageClaim {
    /// SHA-256 of the original on-disk title image, as claimed.
    pub original_sha256: crate::TitleSha256,
    /// SHA-256 of the original image associated with the loaded mapping,
    /// as claimed. This is not a hash of a relocated or rewritten image.
    pub mapped_original_sha256: crate::TitleSha256,
    /// Claimed loaded base of the title image. `0` is a missing observation.
    pub title_base: u64,
    /// Claimed target RVA within the title image. Only the fixed getter
    /// RVA is ever accepted by the internal validation.
    pub target_rva: u64,
}

/// State of the qualified lease behind a diagnostic attempt, as reported
/// to the host. This facade never exposes the lease itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeaseState {
    /// No qualified lease was available for the attempt.
    Unavailable,
    /// A lease was presented but rejected.
    Rejected,
    /// A privately issued lease's stored binding validated. No fresh title
    /// observation or native entry is implied.
    Validated,
}

/// Why a diagnostic attempt stopped before any live getter call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    /// No observer was requested in configuration.
    MissingObserver,
    /// The claimed original image hash did not match the pinned identity.
    OriginalHashMismatch,
    /// The claimed mapped original hash did not match the pinned identity.
    MappingIdentityMismatch,
    /// The claimed target RVA was not the fixed getter RVA.
    WrongTarget,
    /// No title base was observed.
    MissingBase,
    /// Resolving the claimed base and RVA overflowed.
    AddressOverflow,
    /// The AV boundary is not compiled for this target.
    BoundaryUnavailable,
    /// No independent qualification was supplied for the attempt.
    MissingQualification,
    /// The presented lease was rejected.
    LeaseRejected,
    /// The single diagnostic attempt was already spent.
    AlreadyAttempted,
    /// The attempt was confined to a dry run.
    DryRun,
    /// Live admission is unavailable through this facade.
    LiveAdmissionUnavailable,
}

/// Scalar receipt for one diagnostic attempt.
///
/// The receipt exposes no payload, context, TLS data, or proof material:
/// only the call status, the block reason, the resolved scalar addresses,
/// the lease state, and the configuration facts needed to log the outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Receipt {
    /// Outcome status of the attempt.
    pub status: NativeCallStatus,
    /// Whether the attempt ran under the dry-run setting.
    pub dry_run: bool,
    /// Resolved getter target address, when validation produced one.
    pub target: Option<u64>,
    /// Resolved global address, when validation produced one.
    pub global: Option<u64>,
    /// Reported state of the qualified lease for the attempt.
    pub lease: LeaseState,
    /// Whether the AV boundary is compiled for this target.
    pub boundary_compiled: bool,
    /// Why the attempt stopped, when it did not complete a live call.
    pub reason: BlockReason,
    /// Whether this attempt entered the native getter.
    pub started: bool,
}

fn write_optional_address(f: &mut fmt::Formatter<'_>, value: Option<u64>) -> fmt::Result {
    match value {
        Some(address) => write!(f, "0x{address:x}"),
        None => f.write_str("unavailable"),
    }
}

impl fmt::Display for Receipt {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "getter status={:?} reason={:?} target=",
            self.status, self.reason
        )?;
        write_optional_address(f, self.target)?;
        f.write_str(" global=")?;
        write_optional_address(f, self.global)?;
        write!(
            f,
            " lease={:?} dry_run={} boundary_compiled={} started={}",
            self.lease, self.dry_run, self.boundary_compiled, self.started
        )
    }
}

/// One-shot diagnostic poller for the host getter.
///
/// The poller arms at the configured duration. Polls before that instant
/// return `None` without latching or validating anything; the first due
/// poll performs the single internal diagnostic attempt, and later due
/// polls report the attempt as already spent.
#[derive(Debug)]
pub struct GetterDiagnostic {
    options: Options,
    attempted: AtomicBool,
}

impl GetterDiagnostic {
    /// Creates a poller that has not yet attempted its diagnostic.
    pub const fn new(options: Options) -> Self {
        Self {
            options,
            attempted: AtomicBool::new(false),
        }
    }

    /// The configuration this poller was built with.
    pub fn options(&self) -> &Options {
        &self.options
    }

    /// Polls the diagnostic at `elapsed`.
    ///
    /// Returns `None` while `elapsed` is before the configured arm-at
    /// duration, without touching the one-shot latch. Once due, returns
    /// the receipt produced by the private `t3` diagnostic; repeated due
    /// polls return the explicit duplicate receipt instead of validating
    /// a second time.
    pub fn poll(&self, elapsed: Duration, image: ImageClaim) -> Option<Receipt> {
        if elapsed < self.options.arm_at {
            return None;
        }
        Some(crate::t3::diagnose_getter(
            &self.attempted,
            &self.options,
            image,
            None,
            None,
            Duration::MAX,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SUPPORTED_TITLE_SHA256;

    fn os(value: &str) -> &OsStr {
        OsStr::new(value)
    }

    fn enabled(arm_at: &str) -> Options {
        Options::parse(Some(os("1")), Some(os(arm_at)), None, true)
            .unwrap()
            .expect("enabled options")
    }

    fn pinned_image() -> ImageClaim {
        ImageClaim {
            original_sha256: SUPPORTED_TITLE_SHA256,
            mapped_original_sha256: SUPPORTED_TITLE_SHA256,
            title_base: 0x1000_0000,
            target_rva: GETTER_RVA,
        }
    }

    #[test]
    fn disabled_flag_is_inert_and_ignores_bad_options() {
        for flag in [
            None,
            Some("0"),
            Some("01"),
            Some("true"),
            Some(" 1"),
            Some("1 "),
        ] {
            assert_eq!(
                Options::parse(
                    flag.map(os),
                    Some(os("+not-a-duration")),
                    Some(os("yes")),
                    false,
                ),
                Ok(None),
                "flag {flag:?} must disable inertly"
            );
        }
        // Even a missing arm-at and garbage dry-run are ignored while disabled.
        assert_eq!(Options::parse(None, None, Some(os("")), true), Ok(None));
    }

    #[test]
    fn enabled_requires_observer() {
        assert_eq!(
            Options::parse(Some(os("1")), Some(os("5")), None, false),
            Err(ConfigError::ObserverRequired)
        );
        assert_eq!(
            Options::parse(Some(os("1")), Some(os("5")), Some(os("1")), false),
            Err(ConfigError::ObserverRequired)
        );
    }

    #[test]
    fn dry_run_unset_is_false_and_exact_one_is_true() {
        let unset = enabled("5");
        assert_eq!(unset.arm_at(), Duration::from_secs(5));
        assert!(!unset.dry_run());
        assert!(unset.observer_requested());

        let dry = Options::parse(Some(os("1")), Some(os("5")), Some(os("1")), true)
            .unwrap()
            .expect("enabled options");
        assert!(dry.dry_run());
        assert!(dry.observer_requested());
    }

    #[test]
    fn dry_run_present_values_other_than_one_are_invalid() {
        for value in ["0", "", "true", "yes", "01", " 1", "1 ", "2"] {
            assert_eq!(
                Options::parse(Some(os("1")), Some(os("5")), Some(os(value)), true),
                Err(ConfigError::InvalidDryRun),
                "dry-run {value:?} must not fall back to a live attempt"
            );
        }
    }

    #[test]
    fn arm_at_missing_empty_invalid_and_overflow_are_rejected() {
        assert_eq!(
            Options::parse(Some(os("1")), None, None, true),
            Err(ConfigError::MissingArmAt)
        );
        assert_eq!(
            Options::parse(Some(os("1")), Some(os("")), None, true),
            Err(ConfigError::MissingArmAt)
        );
        for value in [
            "+5", "-1", " 5", "5 ", "5.0", "5s", "0x10", "1e3", "five", "５",
        ] {
            assert_eq!(
                Options::parse(Some(os("1")), Some(os(value)), None, true),
                Err(ConfigError::InvalidArmAt),
                "arm-at {value:?} must be rejected"
            );
        }
        for value in ["18446744073709551616", "999999999999999999999999999"] {
            assert_eq!(
                Options::parse(Some(os("1")), Some(os(value)), None, true),
                Err(ConfigError::InvalidArmAt),
                "arm-at {value:?} overflows u64"
            );
        }
    }

    #[test]
    fn arm_at_zero_leading_zeros_and_max_are_accepted() {
        assert_eq!(enabled("0").arm_at(), Duration::ZERO);
        assert_eq!(enabled("0005").arm_at(), Duration::from_secs(5));
        assert_eq!(
            enabled("18446744073709551615").arm_at(),
            Duration::from_secs(u64::MAX)
        );
    }

    #[test]
    fn facade_is_inert_before_arm_then_blocks_once_due() {
        let diagnostic = GetterDiagnostic::new(enabled("10"));
        assert_eq!(diagnostic.options().arm_at(), Duration::from_secs(10));
        assert!(!diagnostic.options().dry_run());

        // A poll before the arm time returns nothing and must not latch,
        // even when the claim would fail every later validation.
        let unpinned = ImageClaim {
            original_sha256: crate::TitleSha256::from_bytes([0; 32]),
            mapped_original_sha256: crate::TitleSha256::from_bytes([0; 32]),
            title_base: 0,
            target_rva: 0,
        };
        assert_eq!(diagnostic.poll(Duration::ZERO, unpinned), None);
        assert_eq!(
            diagnostic.poll(Duration::from_secs(9), pinned_image()),
            None
        );

        let first = diagnostic
            .poll(Duration::from_secs(10), pinned_image())
            .expect("due poll returns a receipt");
        let expected_reason = if AV_BOUNDARY_COMPILED {
            BlockReason::MissingQualification
        } else {
            BlockReason::BoundaryUnavailable
        };
        assert_eq!(first.status, NativeCallStatus::NotReady);
        assert_eq!(first.reason, expected_reason);
        assert_eq!(first.target, Some(0x13E8_5810));
        assert_eq!(first.global, Some(0x1ABB_EF40));
        assert_eq!(first.lease, LeaseState::Unavailable);
        assert_eq!(first.boundary_compiled, AV_BOUNDARY_COMPILED);
        assert!(!first.dry_run);
        assert!(!first.started);

        // The facade receipt carries the due outcome and nothing else.
        let text = first.to_string();
        assert!(text.contains("NotReady"), "{text}");
        assert!(text.contains(&format!("{expected_reason:?}")), "{text}");
        assert!(text.contains("target=0x13e85810"), "{text}");
        assert!(text.contains("global=0x1abbef40"), "{text}");
        assert!(text.contains("lease=Unavailable"), "{text}");
        assert!(text.contains("dry_run=false"), "{text}");
        assert!(
            text.contains(&format!("boundary_compiled={AV_BOUNDARY_COMPILED}")),
            "{text}"
        );
        assert!(text.contains("started=false"), "{text}");

        let repeated = diagnostic
            .poll(Duration::from_secs(11), pinned_image())
            .expect("repeated due poll returns a receipt");
        assert_eq!(repeated.status, NativeCallStatus::Duplicate);
        assert_eq!(repeated.reason, BlockReason::AlreadyAttempted);
        assert!(!repeated.started);
    }

    #[test]
    fn receipt_display_marks_missing_addresses_unavailable() {
        let receipt = Receipt {
            status: NativeCallStatus::Duplicate,
            dry_run: true,
            target: None,
            global: None,
            lease: LeaseState::Rejected,
            boundary_compiled: false,
            reason: BlockReason::AddressOverflow,
            started: false,
        };
        let text = receipt.to_string();
        assert!(text.contains("Duplicate"), "{text}");
        assert!(text.contains("AddressOverflow"), "{text}");
        assert!(text.contains("target=unavailable"), "{text}");
        assert!(text.contains("global=unavailable"), "{text}");
        assert!(text.contains("lease=Rejected"), "{text}");
        assert!(text.contains("dry_run=true"), "{text}");
        assert!(text.contains("boundary_compiled=false"), "{text}");
        assert!(text.contains("started=false"), "{text}");
    }
}
