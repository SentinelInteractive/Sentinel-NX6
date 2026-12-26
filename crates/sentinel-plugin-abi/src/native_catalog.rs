//! Host metadata for existing copied operations and seven read-only research
//! candidates. Offset keys never enter the wire NativeId namespace. Evidence
//! classes describe the cited source, not new title/runtime verification.

use super::{
    GTA6_1_0_2_1_CANDIDATES, GTA6_1_0_2_1_ORIGINAL_SHA256, NATIVE_ARGUMENT_SLOTS_V1,
    NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1, NATIVE_CALL_V1_SIZE, NATIVE_CALL_VERSION_V1,
    NATIVE_RETURN_SLOTS_V1, NativeCallStatus, NativeCallV1, NativeId, NativeSignatureV1,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeSlotKindV1 {
    Zero,
    Boolean,
    /// Nonzero copied fixture data; no title model-key width is qualified.
    ModelKeyU64,
    /// Nonzero issuance; owner/generation and live-registry checks remain host work.
    EntityIssuanceU64,
    /// Finite f32 bits, upper 32 bits zero; used by the synthetic placement schema.
    FiniteF32Bits,
    /// Observed title result encoding, without a name, unit or value guarantee.
    SignedI32Extended,
    /// Observed title result: f32 bits in a zeroed qword; finiteness is unproven.
    F32Bits,
    /// No executable scalar schema, including the legacy getter's object pointer.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeSlotV1 {
    pub name: Option<&'static str>,
    pub kind: NativeSlotKindV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeFlagsV1(u32);

impl NativeFlagsV1 {
    /// The copied slot schema is defined only for explicit fixture injection.
    pub const FIXTURE_SCHEMA: Self = Self(1);
    pub const ASYNC_COMPLETION: Self = Self(1 << 1);
    pub const READ_ONLY_MAIN_PATH: Self = Self(1 << 2);
    pub const UNQUALIFIED_POINTER_ARGUMENT: Self = Self(1 << 3);
    pub const COLD_PATH_WRITES_ARGUMENT: Self = Self(1 << 4);
    /// The operation has no correlated title target, matching managed SyntheticOnly.
    pub const SYNTHETIC_ONLY: Self = Self(1 << 5);
    /// Reads model/entity state in a fixture schema. Handler accounting may change.
    /// Title reads use READ_ONLY_MAIN_PATH to retain their cold-path restriction.
    pub const READ_ONLY: Self = Self(1 << 6);
    /// Changes model/entity state in the described schema's domain. Absence of
    /// both mutation/read flags means behavior has not been classified.
    pub const MUTATING: Self = Self(1 << 7);
    /// Needs a host-private, activation-scoped title context, never a wire token.
    pub const REQUIRES_TITLE_CONTEXT: Self = Self(1 << 8);
    /// Needs the separately authenticated title VM/script execution thread.
    /// A fixture clock advance or software drain marker does not qualify it.
    pub const REQUIRES_VM_THREAD: Self = Self(1 << 9);
    /// Needs the complete exact-build hash and a bound owner/session generation.
    pub const REQUIRES_BUILD_SESSION: Self = Self(1 << 10);

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn bits(self) -> u32 {
        self.0
    }
}

/// No state in this metadata is a production qualification or T2/T3 lease.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeQualificationV1 {
    SyntheticFixtureOnly,
    StaticCandidateOnly,
    HistoricalDiagnosticOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeEvidenceClassV1 {
    /// A contract or data row directly inspected in this checkout.
    Verified,
    /// A report's static-disassembly or historical-runtime claim, not rerun here.
    Claimed,
    /// A sourced hypothesis; it does not establish an exact native mapping.
    Inferred,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeEvidenceV1 {
    pub source: &'static str,
    pub locator: &'static str,
    pub classification: NativeEvidenceClassV1,
    pub detail: &'static str,
}

/// A schema for a pre-existing Sentinel operation, not a title signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeCatalogEntryV1 {
    pub native_id: NativeId,
    pub name: Option<&'static str>,
    /// Bound fixture/build profile, including offset-free host operations.
    pub original_sha256: [u8; 32],
    pub argument_count: u32,
    pub return_count: u32,
    pub arguments: &'static [NativeSlotV1],
    /// Output schema only; input return slots remain ignored caller canaries.
    pub returns: &'static [NativeSlotV1],
    /// These flags describe the synthetic schema's model/entity state. They do
    /// not classify the correlated title candidate or require a live title VM.
    pub flags: NativeFlagsV1,
    pub qualification: NativeQualificationV1,
    pub provenance: &'static [NativeEvidenceV1],
    /// Counts/offset correlation only. The synthetic slot schema does not
    /// describe this title candidate's descriptor, task or pointer arguments.
    pub title_candidate: Option<NativeSignatureV1>,
    /// Necessary title-admission prerequisites from local reports. Neither a
    /// read-only nor mutating classification is adopted from a candidate name.
    /// These flags do not qualify the title signature, context or thread.
    pub title_flags: Option<NativeFlagsV1>,
}

impl NativeCatalogEntryV1 {
    pub const fn production_enabled(&self) -> bool {
        false
    }
}

/// Host-private research metadata. There is deliberately no NativeId field.
/// Lookup is inspection only, including for unnamed entries; it cannot authorize
/// title access. The offset is the recorded native operand, not a general PE RVA.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NativeReadonlyCandidateV1 {
    pub candidate_offset: u32,
    pub name: Option<&'static str>,
    pub original_sha256: [u8; 32],
    pub argument_count: u32,
    pub return_count: u32,
    pub arguments: &'static [NativeSlotV1],
    pub returns: &'static [NativeSlotV1],
    /// Title-candidate main-path classification and unmet admission requirements.
    /// No flag records a completed runtime qualification or enables a call.
    pub flags: NativeFlagsV1,
    pub qualification: NativeQualificationV1,
    pub provenance: &'static [NativeEvidenceV1],
}

impl NativeReadonlyCandidateV1 {
    /// A name, successful diagnostic or main-path classification cannot enable
    /// a production call. Unknown names/schemas have no alternate admission path.
    pub const fn production_enabled(&self) -> bool {
        false
    }
}

const ZERO: NativeSlotV1 = NativeSlotV1 {
    name: None,
    kind: NativeSlotKindV1::Zero,
};
const MODEL: NativeSlotV1 = NativeSlotV1 {
    name: Some("model_key"),
    kind: NativeSlotKindV1::ModelKeyU64,
};
const ENTITY: NativeSlotV1 = NativeSlotV1 {
    name: Some("entity_issuance"),
    kind: NativeSlotKindV1::EntityIssuanceU64,
};
const BOOL: NativeSlotV1 = NativeSlotV1 {
    name: None,
    kind: NativeSlotKindV1::Boolean,
};
const SIGNED_DWORD: NativeSlotV1 = NativeSlotV1 {
    name: None,
    kind: NativeSlotKindV1::SignedI32Extended,
};
const FLOAT_BITS: NativeSlotV1 = NativeSlotV1 {
    name: None,
    kind: NativeSlotKindV1::F32Bits,
};
const UNKNOWN_POINTER: NativeSlotV1 = NativeSlotV1 {
    name: None,
    kind: NativeSlotKindV1::Unknown,
};

const fn placement_schema<const N: usize>(first: NativeSlotV1) -> [NativeSlotV1; N] {
    let mut slots = [ZERO; N];
    slots[0] = first;
    slots[1] = NativeSlotV1 {
        name: Some("x"),
        kind: NativeSlotKindV1::FiniteF32Bits,
    };
    slots[2] = NativeSlotV1 {
        name: Some("y"),
        kind: NativeSlotKindV1::FiniteF32Bits,
    };
    slots[3] = NativeSlotV1 {
        name: Some("z"),
        kind: NativeSlotKindV1::FiniteF32Bits,
    };
    slots[4] = NativeSlotV1 {
        name: Some("heading_degrees"),
        kind: NativeSlotKindV1::FiniteF32Bits,
    };
    slots
}

const SYNTHETIC_PROVENANCE: &[NativeEvidenceV1] = &[
    NativeEvidenceV1 {
        source: "managed/ABI.md",
        locator: "Phase A: copied native-call contract v1; NativeId and exact-build candidate table",
        classification: NativeEvidenceClassV1::Verified,
        detail: "Existing wire IDs 1-9, exact counts, scalar fixture data, zero reserved cells and return-preservation contract.",
    },
    NativeEvidenceV1 {
        source: "managed/Sentinel.Managed.Bootstrap/NativeCallValidation.cs",
        locator: "ValidateRequest: nonzero slot 0; RequestModel Boolean; finite placement; creator zero padding",
        classification: NativeEvidenceClassV1::Verified,
        detail: "Fixture model keys and entity issuances are nonzero u64 data; placement is finite low-32 f32; creator padding is zero. This does not qualify title slots.",
    },
    NativeEvidenceV1 {
        source: "crates/sentinel-plugin-dotnet-host/src/native.rs",
        locator: "NativeBridge::call_copied; NativeBridge::advance; owner/build validation",
        classification: NativeEvidenceClassV1::Verified,
        detail: "Fixture operations bind an exact build and owner/session. HasModelLoaded reads model/entity state; request/release/create/position/delete change it. Handler statistics are separate. Fixture flags do not require a title context or VM thread.",
    },
    NativeEvidenceV1 {
        source: "rph-integration/world-mutation-feasibility.md",
        locator: "Candidate native table; W0/W1/W2 gate plan",
        classification: NativeEvidenceClassV1::Claimed,
        detail: "Correlated title candidates retain unqualified per-slot, marshaller, task-result and lifetime contracts. Production mutation remains unsupported.",
    },
    TITLE_ABI_EVIDENCE,
    T3_EVIDENCE,
];

const TITLE_REQUIREMENTS: NativeFlagsV1 = NativeFlagsV1::REQUIRES_BUILD_SESSION
    .union(NativeFlagsV1::REQUIRES_TITLE_CONTEXT)
    .union(NativeFlagsV1::REQUIRES_VM_THREAD);

const fn operation(
    native_id: NativeId,
    name: &'static str,
    arguments: &'static [NativeSlotV1],
    returns: &'static [NativeSlotV1],
    flags: NativeFlagsV1,
    title_candidate: Option<NativeSignatureV1>,
) -> NativeCatalogEntryV1 {
    if let Some(candidate) = title_candidate {
        assert!(candidate.native_id as u64 == native_id as u64);
        assert!(candidate.argument_count as usize == arguments.len());
        assert!(candidate.return_count as usize == returns.len());
        assert!(!candidate.production_enabled);
    }
    NativeCatalogEntryV1 {
        native_id,
        name: Some(name),
        original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
        argument_count: arguments.len() as u32,
        return_count: returns.len() as u32,
        arguments,
        returns,
        flags,
        qualification: NativeQualificationV1::SyntheticFixtureOnly,
        provenance: SYNTHETIC_PROVENANCE,
        title_candidate,
        title_flags: if title_candidate.is_some() {
            Some(TITLE_REQUIREMENTS)
        } else {
            None
        },
    }
}

const FIXTURE_MUTATION: NativeFlagsV1 = NativeFlagsV1::FIXTURE_SCHEMA
    .union(NativeFlagsV1::MUTATING)
    .union(NativeFlagsV1::REQUIRES_BUILD_SESSION);
const FIXTURE_QUERY: NativeFlagsV1 = NativeFlagsV1::FIXTURE_SCHEMA
    .union(NativeFlagsV1::READ_ONLY)
    .union(NativeFlagsV1::REQUIRES_BUILD_SESSION);
const ASYNC_FIXTURE: NativeFlagsV1 = FIXTURE_MUTATION.union(NativeFlagsV1::ASYNC_COMPLETION);
const HOST_ONLY_FIXTURE: NativeFlagsV1 = FIXTURE_MUTATION.union(NativeFlagsV1::SYNTHETIC_ONLY);

/// Existing IDs only. Creator returns describe completed fixture issuances, not
/// title task pointers. IDs 8 and 9 have no title target at all.
pub const NATIVE_CATALOG_V1: [NativeCatalogEntryV1; 9] = [
    operation(
        NativeId::RequestModel,
        "RequestModel",
        &[MODEL, BOOL],
        &[],
        FIXTURE_MUTATION,
        Some(GTA6_1_0_2_1_CANDIDATES[0]),
    ),
    operation(
        NativeId::HasModelLoaded,
        "HasModelLoaded",
        &[MODEL],
        &[BOOL],
        FIXTURE_QUERY,
        Some(GTA6_1_0_2_1_CANDIDATES[1]),
    ),
    operation(
        NativeId::CreatePedFromModelAsync,
        "CreatePedFromModelAsync",
        &placement_schema::<13>(MODEL),
        &[ENTITY],
        ASYNC_FIXTURE,
        Some(GTA6_1_0_2_1_CANDIDATES[2]),
    ),
    operation(
        NativeId::CreatePedAsync,
        "CreatePedAsync",
        &placement_schema::<14>(MODEL),
        &[ENTITY],
        ASYNC_FIXTURE,
        Some(GTA6_1_0_2_1_CANDIDATES[3]),
    ),
    operation(
        NativeId::CreateVehicleAsync,
        "CreateVehicleAsync",
        &placement_schema::<14>(MODEL),
        &[ENTITY],
        ASYNC_FIXTURE,
        Some(GTA6_1_0_2_1_CANDIDATES[4]),
    ),
    operation(
        NativeId::ReleaseModel,
        "ReleaseModel",
        &[MODEL],
        &[],
        FIXTURE_MUTATION,
        Some(GTA6_1_0_2_1_CANDIDATES[5]),
    ),
    operation(
        NativeId::CreateObjectAsync,
        "CreateObjectAsync",
        &placement_schema::<11>(MODEL),
        &[ENTITY],
        ASYNC_FIXTURE,
        Some(GTA6_1_0_2_1_CANDIDATES[6]),
    ),
    operation(
        NativeId::SetEntityPosition,
        "SetEntityPosition",
        &placement_schema::<5>(ENTITY),
        &[],
        HOST_ONLY_FIXTURE,
        None,
    ),
    operation(
        NativeId::DeleteEntity,
        "DeleteEntity",
        &[ENTITY],
        &[],
        HOST_ONLY_FIXTURE,
        None,
    ),
];

/// No fallback from an unknown/zero wire ID to a name, hash, offset or address.
pub fn native_catalog_entry_v1(raw_id: u64) -> Option<&'static NativeCatalogEntryV1> {
    NATIVE_CATALOG_V1
        .iter()
        .find(|entry| entry.native_id as u64 == raw_id)
}

/// Validate a complete initialized copy only. The FFI boundary must check its
/// eight-byte header before forming this reference. This function never mutates
/// any caller data, validates title pointers, checks registry ownership or admits
/// work. Only explicit fixture injection may execute the returned scalar schema.
/// Rejection precedence follows the existing Rust host boundary: header,
/// capacities, ID, exact counts, input metadata, then scalar values.
pub fn validate_synthetic_native_call_v1(
    call: &NativeCallV1,
) -> Result<&'static NativeCatalogEntryV1, NativeCallStatus> {
    if call.size != NATIVE_CALL_V1_SIZE || call.version != NATIVE_CALL_VERSION_V1 {
        return Err(NativeCallStatus::BadVersion);
    }
    if call.argument_count > NATIVE_ARGUMENT_SLOTS_V1 as u32
        || call.return_count > NATIVE_RETURN_SLOTS_V1 as u32
    {
        return Err(NativeCallStatus::Bounds);
    }
    let entry = native_catalog_entry_v1(call.native_id).ok_or(NativeCallStatus::NotFound)?;
    if call.argument_count != entry.argument_count || call.return_count != entry.return_count {
        return Err(NativeCallStatus::BadSignature);
    }
    if entry.name.is_none()
        || entry.qualification != NativeQualificationV1::SyntheticFixtureOnly
        || !entry.flags.contains(NativeFlagsV1::FIXTURE_SCHEMA)
        || entry.arguments.len() != call.argument_count as usize
        || entry.returns.len() != call.return_count as usize
    {
        return Err(NativeCallStatus::Unsupported);
    }
    if call.flags != 0
        || call.status != 0
        || call.reserved != 0
        || call.timeout_milliseconds == 0
        || call.timeout_milliseconds > NATIVE_CALL_MAX_TIMEOUT_MILLISECONDS_V1
        || call.arguments[call.argument_count as usize..]
            .iter()
            .any(|&slot| slot != 0)
    {
        return Err(NativeCallStatus::InvalidArgument);
    }
    for (slot, schema) in call.arguments.iter().zip(entry.arguments) {
        let valid = match schema.kind {
            NativeSlotKindV1::Zero => *slot == 0,
            NativeSlotKindV1::Boolean => *slot <= 1,
            NativeSlotKindV1::ModelKeyU64 | NativeSlotKindV1::EntityIssuanceU64 => *slot != 0,
            NativeSlotKindV1::FiniteF32Bits => {
                *slot <= u32::MAX as u64 && f32::from_bits(*slot as u32).is_finite()
            }
            // Title-only encodings and unknown slots never become executable
            // fixture arguments by simply appearing in a metadata row.
            _ => return Err(NativeCallStatus::Unsupported),
        };
        if !valid {
            return Err(NativeCallStatus::InvalidArgument);
        }
    }
    Ok(entry)
}

const READONLY_FLAGS: NativeFlagsV1 = NativeFlagsV1::READ_ONLY_MAIN_PATH
    .union(NativeFlagsV1::COLD_PATH_WRITES_ARGUMENT)
    .union(TITLE_REQUIREMENTS);
const TITLE_ABI_EVIDENCE: NativeEvidenceV1 = NativeEvidenceV1 {
    source: "rph-integration/gta6-native-abi.md",
    locator: "Native handler signature / invocation context; TLS fields; Blockers / unknowns",
    classification: NativeEvidenceClassV1::Claimed,
    detail: "Report reconstructs pointer-based NativeCtx and native-base-relative operand resolution. A live TLS/context and activation contract remains a separate prerequisite.",
};
const T3_EVIDENCE: NativeEvidenceV1 = NativeEvidenceV1 {
    source: "rph-integration/t3-native-on-tick-plan.md",
    locator: "Record/invoker fit; Live T3 gate; Explicit non-claims",
    classification: NativeEvidenceClassV1::Claimed,
    detail: "No new public getter NativeId; no production tick/native qualification. A historical diagnostic result or static read classification does not admit T3.",
};
const REFERENCE_PROVENANCE: &[NativeEvidenceV1] = &[
    NativeEvidenceV1 {
        source: "rph-integration/gta6-native-registry.json",
        locator: "natives[rva_hex=0x03182920]",
        classification: NativeEvidenceClassV1::Verified,
        detail: "The local registry row records 1 argument cell and 1 return cell.",
    },
    NativeEvidenceV1 {
        source: "rph-integration/gta6-native-allowlist.md",
        locator: "Reference (runtime-proven, not in top-20 by this heuristic)",
        classification: NativeEvidenceClassV1::Claimed,
        detail: "Main path reads an arg0 object pointer, calls a lookup helper and stores a Boolean. Pointer layout/lifetime and native name remain unqualified; the negative-count cold path writes through args.",
    },
    NativeEvidenceV1 {
        source: "rph-integration/gta6-e2e-nativecall.md",
        locator: "Result; Final status; Four-getter pass singular-getter anomaly",
        classification: NativeEvidenceClassV1::Claimed,
        detail: "Historical host calls returned 1, with a post-call stability gap; a later singular probe returned 0. No fresh runtime verification or general getter contract is claimed.",
    },
    TITLE_ABI_EVIDENCE,
    T3_EVIDENCE,
];

const fn scalar_provenance(
    registry_row: &'static str,
    disassembly: &'static str,
) -> [NativeEvidenceV1; 5] {
    [
        NativeEvidenceV1 {
            source: "rph-integration/gta6-native-registry.json",
            locator: registry_row,
            classification: NativeEvidenceClassV1::Verified,
            detail: "The local registry row records zero argument cells and one return cell.",
        },
        NativeEvidenceV1 {
            source: "rph-integration/gta6-native-allowlist.md",
            locator: disassembly,
            classification: NativeEvidenceClassV1::Claimed,
            detail: "Reported lock-free main path reads a global scalar and writes the return slot; negative-count cold path writes through args. No live qualification follows.",
        },
        NativeEvidenceV1 {
            source: "rph-integration/gta6-e2e-nativecall.md",
            locator: "Four-getter pass (2026-12-10); Values",
            classification: NativeEvidenceClassV1::Claimed,
            detail: "Historical queued diagnostic code=0 is recorded for this offset; production scheduler, managed bridge and title semantics were not established.",
        },
        TITLE_ABI_EVIDENCE,
        T3_EVIDENCE,
    ]
}

const fn expansion_provenance(
    registry_row: &'static str,
    disassembly: &'static str,
) -> [NativeEvidenceV1; 4] {
    [
        NativeEvidenceV1 {
            source: "rph-integration/gta6-native-registry.json",
            locator: registry_row,
            classification: NativeEvidenceClassV1::Verified,
            detail: "The local registry row records zero argument cells and one return cell.",
        },
        NativeEvidenceV1 {
            source: "rph-integration/gta6-native-allowlist-expansion.md",
            locator: disassembly,
            classification: NativeEvidenceClassV1::Claimed,
            detail: "Reported lock-free main-path scalar read, cold-path args write; no sourced name or historical live return/stability qualification.",
        },
        TITLE_ABI_EVIDENCE,
        T3_EVIDENCE,
    ]
}

const fn readonly_candidate(
    candidate_offset: u32,
    name: Option<&'static str>,
    arguments: &'static [NativeSlotV1],
    returns: &'static [NativeSlotV1],
    flags: NativeFlagsV1,
    qualification: NativeQualificationV1,
    provenance: &'static [NativeEvidenceV1],
) -> NativeReadonlyCandidateV1 {
    NativeReadonlyCandidateV1 {
        candidate_offset,
        name,
        original_sha256: GTA6_1_0_2_1_ORIGINAL_SHA256,
        argument_count: arguments.len() as u32,
        return_count: returns.len() as u32,
        arguments,
        returns,
        flags,
        qualification,
        provenance,
    }
}

/// The old five diagnostic offsets plus two expansion candidates. All names are
/// None: historical inferred labels do not establish an exact mapping.
/// Public-source inspection results are recorded in the native-system report.
/// Every row is hard-disabled inspection metadata with no wire ID.
pub const GTA6_1_0_2_1_READONLY_CANDIDATES_V1: [NativeReadonlyCandidateV1; 7] = [
    readonly_candidate(
        0x0318_2920,
        None,
        &[UNKNOWN_POINTER],
        &[BOOL],
        READONLY_FLAGS.union(NativeFlagsV1::UNQUALIFIED_POINTER_ARGUMENT),
        NativeQualificationV1::HistoricalDiagnosticOnly,
        REFERENCE_PROVENANCE,
    ),
    readonly_candidate(
        0x03e8_5810,
        None,
        &[],
        &[SIGNED_DWORD],
        READONLY_FLAGS,
        NativeQualificationV1::HistoricalDiagnosticOnly,
        &scalar_provenance(
            "natives[rva_hex=0x03e85810]",
            "Top 5 table row 1; evidence block 2",
        ),
    ),
    readonly_candidate(
        0x03e8_57d0,
        None,
        &[],
        &[SIGNED_DWORD],
        READONLY_FLAGS,
        NativeQualificationV1::HistoricalDiagnosticOnly,
        &scalar_provenance(
            "natives[rva_hex=0x03e857d0]",
            "Top 5 table row 2; evidence block 4",
        ),
    ),
    readonly_candidate(
        0x03e8_5700,
        None,
        &[],
        &[SIGNED_DWORD],
        READONLY_FLAGS,
        NativeQualificationV1::HistoricalDiagnosticOnly,
        &scalar_provenance(
            "natives[rva_hex=0x03e85700]",
            "Top 5 table row 3; evidence block 5",
        ),
    ),
    readonly_candidate(
        0x03e8_5740,
        None,
        &[],
        &[FLOAT_BITS],
        READONLY_FLAGS,
        NativeQualificationV1::HistoricalDiagnosticOnly,
        &scalar_provenance(
            "natives[rva_hex=0x03e85740]",
            "Top 5 table row 4; evidence block 10",
        ),
    ),
    readonly_candidate(
        0x03e8_7e10,
        None,
        &[],
        &[SIGNED_DWORD],
        READONLY_FLAGS,
        NativeQualificationV1::StaticCandidateOnly,
        &expansion_provenance(
            "natives[rva_hex=0x03e87e10]",
            "Ranked static candidate set rank 51; wrapper 0x03E87E10 / implementation 0x140538F70",
        ),
    ),
    readonly_candidate(
        0x03e8_7dd0,
        None,
        &[],
        &[FLOAT_BITS],
        READONLY_FLAGS,
        NativeQualificationV1::StaticCandidateOnly,
        &expansion_provenance(
            "natives[rva_hex=0x03e87dd0]",
            "Ranked static candidate set rank 54; wrapper 0x03E87DD0 / implementation 0x143EAF5F0",
        ),
    ),
];

/// Research lookup only. No fallback for unlisted offsets or name matching, and
/// no conversion from a candidate offset into an executable wire operation.
pub fn readonly_native_candidate_v1(
    candidate_offset: u32,
) -> Option<&'static NativeReadonlyCandidateV1> {
    GTA6_1_0_2_1_READONLY_CANDIDATES_V1
        .iter()
        .find(|entry| entry.candidate_offset == candidate_offset)
}
