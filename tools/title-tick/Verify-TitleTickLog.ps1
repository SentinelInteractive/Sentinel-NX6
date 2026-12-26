#requires -Version 7.0
<#
.SYNOPSIS
  Read-only offline consistency verifier for title-tick NDJSON logs (two schemas).

.DESCRIPTION
  Two distinct schemas, never conflated:
  (1) LIVE "title-tick-log/1" (header schema_status="proposed" is the retained
      wire token): the resident producer emits this schema
      (crates/sentinel-title-tick/src/resident_log.rs, wired before title
      start in apps/sentinel/src/run.rs). Emission is not qualification:
      ProductionHook::install still always returns ProductionBlocked and
      the T2ProductionHook gate still always refuses
      (crates/sentinel-title-tick/src/production.rs:123-125,388;
      PluginContext::production_tick() returns NotReady,
      crates/sentinel-plugin/src/runtime.rs:103). A pass prints
      RECORDS_CONSISTENT (record consistency only, never qualification).
  (2) SYNTHETIC-FAKE "sentinel-title-tick-t2-fake/1": emitted by the offline
      fake producer T2FakeWrapper (crates/sentinel-title-tick/src/t2.rs),
      behind the opt-in `t2` feature. All TIDs/TLS/pointers in it are fixture
      scalars. A pass prints SYNTHETIC_RECORDS_CONSISTENT only -- never live
      evidence, never a T2 pass.
  -ExpectedEvidenceKind Auto (default) detects the schema from the header
  `schema` field only and fails closed on anything else; SyntheticFake or
  LiveProposed additionally requires an exact match. This verifier checks
  only the internal consistency of an already-written log file. It reads one
  local file, writes only to stdout/stderr, and performs no network, process,
  memory, game, or remediation action.

  Live pinning: the live branch enforces the pinned title identity
  (preferred_base 0x140000000, target_rva 0x3de1f10, admission_generation
  exactly 1, capacity_records exactly 10000, sequential activation_id from
  1, at most 4096 entry activations). For the live schema
  -ExpectedLoadedBase is semantically required: it must be the independently
  supplied per-session actual loaded base (a nonzero 0x hex string);
  missing, malformed, or zero fails closed. There is no loaded-base
  constant and no header-to-itself pin check. The fake schema is unaffected
  and does not require the pin.

  Every processed verdict reports T2/T3/T4 as NOT_RUN_UNPROVEN. Record
  consistency (either schema) is not a T2 pass and is not evidence that any
  logger, hook, callback, or live context exists or is safe.
#>
[CmdletBinding()]
param(
    [Parameter(Position = 0)]
    [string]$LogPath,
    [Parameter()]
    [ValidateSet('Auto', 'SyntheticFake', 'LiveProposed')]
    [string]$ExpectedEvidenceKind = 'Auto',
    [Parameter()]
    [string]$ExpectedLoadedBase
)

$script:SchemaName = 'title-tick-log/1'
$script:FakeSchemaName = 'sentinel-title-tick-t2-fake/1'
$script:MaxFileBytes = 64 * 1024 * 1024
$script:MaxRecords = 10000
$script:MaxRecordBytes = 16 * 1024
$script:MaxActivePairs = 1024
$script:MaxDistinctTids = 1024
$script:MaxSafeInt = [long]9007199254740991
# Pinned live title identity (crates/sentinel-title-tick/src/production.rs
# SUPPORTED_TITLE_SHA256 / SUPPORTED_TITLE_PREFERRED_BASE /
# SUPPORTED_TITLE_TARGET_RVA; resident_log.rs CAPACITY_RECORDS). The actual
# loaded base is deliberately NOT pinned here: ASLR makes it per-session, so
# it must be supplied independently via -ExpectedLoadedBase (never taken
# from the log header itself).
$script:LivePinnedSha256 = 'e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993'
$script:LivePinnedPreferredBase = [Convert]::ToUInt64('140000000', 16)
$script:LivePinnedTargetRva = [Convert]::ToUInt64('3de1f10', 16)
$script:LivePinnedGeneration = [long]1
$script:LivePinnedCapacity = [long]10000
$script:LiveMaxActivations = [long]4096

$failures = [System.Collections.Generic.List[string]]::new()

function Add-Failure([string]$Message) {
    $failures.Add($Message)
}

function Print-Gates {
    Write-Output 'T2_STATUS=NOT_RUN_UNPROVEN'
    Write-Output 'T3_STATUS=NOT_RUN_UNPROVEN'
    Write-Output 'T4_STATUS=NOT_RUN_UNPROVEN'
}

function Print-Warnings {
    Write-Output 'WARN: Logger before/after equality below is a host-provided observation claim; this offline verifier cannot prove the logger captured those values live.'
    Write-Output 'WARN: Entry/return registers and title TLS field values may differ naturally because the original title wrapper ran between those snapshots; this verifier does not assert their equality.'
    Write-Output 'WARN: A nonzero TLS or context-candidate pointer in a log is not a live context oracle and proves no valid context lease.'
    Write-Output 'WARN: saved title_tls_index and its provenance are metadata claims inside the log; this verifier checks their form and consistency, not the live OS value.'
}

function Print-FakeWarnings {
    Write-Output 'WARN: Schema sentinel-title-tick-t2-fake/1 is a SYNTHETIC fake-wrapper fixture (crates/sentinel-title-tick/src/t2.rs): TIDs, TLS blocks and pointers are fixture scalars, not OS measurements.'
    Write-Output 'WARN: SYNTHETIC_RECORDS_CONSISTENT proves only internal consistency of fake-fixture records. It is NOT live evidence, NOT a production logger result, and NOT a T2/T3/T4 pass; all gates remain NOT_RUN_UNPROVEN.'
    Write-Output 'WARN: A nonzero TLS or context-candidate pointer in a fake log is not a live context oracle and proves no valid context lease (there is no live context in the fake producer at all).'
    Write-Output 'WARN: Fake logger before/after equality and saved TLS index/provenance are producer-emitted claims; this offline verifier checks their form and consistency, not any live value.'
}

if ([string]::IsNullOrWhiteSpace($LogPath) -or $args.Count -gt 0) {
    [Console]::Error.WriteLine('Usage: Verify-TitleTickLog.ps1 -LogPath <file.ndjson> [-ExpectedEvidenceKind Auto|SyntheticFake|LiveProposed] [-ExpectedLoadedBase <0xhex>]')
    [Console]::Error.WriteLine('  -ExpectedLoadedBase is semantically required for the live schema (independently supplied nonzero actual loaded base); the fake schema does not require it.')
    exit 2
}

# -ExpectedLoadedBase: independently supplied per-session actual loaded base.
# A supplied value is always validated as a nonzero 0x hex u64. For the live
# schema the pin is semantically required and is enforced below once the
# evidence kind is detected (missing pin fails closed there); the fake
# schema does not require the pin and its behavior is unaffected.
$expectedLoadedBaseSupplied = $PSBoundParameters.ContainsKey('ExpectedLoadedBase')
$expectedLoadedBasePin = [uint64]0
if ($expectedLoadedBaseSupplied) {
    $pinText = if ($null -eq $ExpectedLoadedBase) { '' } else { ([string]$ExpectedLoadedBase).Trim() }
    $pinValue = [uint64]0
    $pinOk = $false
    if ($pinText -cmatch '^0[xX][0-9a-fA-F]{1,16}$') {
        try { $pinValue = [Convert]::ToUInt64($pinText.Substring(2), 16); $pinOk = ($pinValue -ne 0) } catch { $pinOk = $false }
    }
    if (-not $pinOk) {
        [Console]::Error.WriteLine("ERROR: -ExpectedLoadedBase must be a nonzero 0x-prefixed hex u64 string (independently supplied per-session actual loaded base; no default/ASLR constant): $ExpectedLoadedBase")
        exit 2
    }
    $expectedLoadedBasePin = $pinValue
}

# Lexical local-filesystem gate, applied before Test-Path/FileStream touches anything:
# reject UNC/device paths, URIs/schemes, PowerShell provider-qualified paths, alternate
# data-stream colons, and reserved DOS device names. Only a normal local filesystem
# path (relative, drive-rooted, or drive-absolute) proceeds, normalized via
# [IO.Path]::GetFullPath. No network access is ever attempted.
$candidatePath = $LogPath.Trim()
$pathRejectReason = $null
if ($candidatePath.StartsWith('\\') -or $candidatePath.StartsWith('//')) {
    $pathRejectReason = 'UNC/device paths are not local files'
}
elseif ($candidatePath.Contains('::')) {
    $pathRejectReason = 'provider-qualified paths are not plain local filesystem paths'
}
elseif ($candidatePath -cmatch '^[A-Za-z][A-Za-z0-9+.\-]*:' -and $candidatePath -cnotmatch '^[A-Za-z]:([\\/].*|$)$') {
    $pathRejectReason = 'URI/scheme or drive-relative paths are not plain local filesystem paths'
}
elseif ($candidatePath.Length -gt 2 -and $candidatePath.Substring(2).Contains(':')) {
    $pathRejectReason = 'embedded colon (alternate data stream/device syntax) rejected'
}
else {
    $leafName = [System.IO.Path]::GetFileName($candidatePath)
    $leafStem = ($leafName -split '\.')[0].ToUpperInvariant()
    if ($leafStem -in @('CON','PRN','AUX','NUL','CONIN$','CONOUT$') -or $leafStem -cmatch '^(COM|LPT)[1-9]$') {
        $pathRejectReason = 'reserved DOS device name rejected'
    }
}
if ($null -ne $pathRejectReason) {
    [Console]::Error.WriteLine("ERROR: rejected non-local path ($pathRejectReason): $LogPath")
    exit 2
}
try {
    $LogPath = [System.IO.Path]::GetFullPath($candidatePath)
}
catch {
    [Console]::Error.WriteLine("ERROR: invalid local path: $LogPath ($($_.Exception.Message))")
    exit 2
}
if ($LogPath.StartsWith('\\')) {
    [Console]::Error.WriteLine("ERROR: rejected non-local path (normalized UNC/device): $LogPath")
    exit 2
}

if (-not (Test-Path -LiteralPath $LogPath -PathType Leaf)) {
    [Console]::Error.WriteLine("ERROR: log file not found: $LogPath")
    exit 2
}

# Bounded read on one read-only handle: FileShare.Read denies writers while open, size is
# statted from that same handle, and the single in-progress line is accumulated byte-by-byte
# with a hard MaxRecordBytes cap (~16 KiB + one 8 KiB chunk for that line). Completed decoded
# lines ARE retained cumulatively (up to the 10001-line reader stop), so total storage is
# bounded by the <=64 MiB input size (decoded strings roughly up to ~128 MiB plus overhead),
# not constant-memory streaming. Reading stops immediately after MaxRecords+1 lines or on an
# oversized/invalid line; a truncated read still fails closed via the missing-footer/count
# checks below. Strict UTF-8 decoding rejects invalid sequences instead of replacing them.
$lines = @()
$fileBytes = [long]0
try {
    $fs = [System.IO.File]::Open($LogPath, [System.IO.FileMode]::Open, [System.IO.FileAccess]::Read, [System.IO.FileShare]::Read)
}
catch {
    [Console]::Error.WriteLine("ERROR: cannot open log file read-only: $LogPath ($($_.Exception.Message))")
    exit 2
}
try {
    $fileBytes = [long]$fs.Length
    if ($fileBytes -gt $script:MaxFileBytes) {
        Write-Output "Log: $LogPath"
        Write-Output "Bytes: $fileBytes (limit: $($script:MaxFileBytes))"
        Print-Warnings
        Write-Output 'RECORDS_INCONSISTENT'
        Write-Output "FAIL: file exceeds $($script:MaxFileBytes)-byte bound"
        Print-Gates
        exit 1
    }

    # Skip a UTF-8 BOM if present; otherwise rewind to the start.
    $prefix = New-Object byte[] 3
    $prefixRead = $fs.Read($prefix, 0, 3)
    if (-not ($prefixRead -eq 3 -and $prefix[0] -eq 0xEF -and $prefix[1] -eq 0xBB -and $prefix[2] -eq 0xBF)) {
        $fs.Seek(0, [System.IO.SeekOrigin]::Begin) | Out-Null
    }

    $utf8Strict = [System.Text.UTF8Encoding]::new($false, $true)
    $lineList = [System.Collections.Generic.List[string]]::new()
    $buffer = New-Object byte[] 8192
    $current = [System.IO.MemoryStream]::new()
    $stopReading = $false
    while (-not $stopReading) {
        $read = $fs.Read($buffer, 0, $buffer.Length)
        if ($read -eq 0) { break }
        for ($b = 0; $b -lt $read; $b++) {
            $byte = $buffer[$b]
            if ($byte -eq 10) {
                $arr = $current.ToArray()
                if ($arr.Length -eq 1 -and $arr[0] -eq 13) { $arr = @() }
                elseif ($arr.Length -gt 1 -and $arr[$arr.Length - 1] -eq 13) { $arr = $arr[0..($arr.Length - 2)] }
                try {
                    $lineList.Add($utf8Strict.GetString([byte[]]$arr))
                }
                catch {
                    Add-Failure "invalid UTF-8 in record at line $($lineList.Count + 1)"
                    $stopReading = $true
                    break
                }
                $current.Dispose()
                $current = [System.IO.MemoryStream]::new()
                if ($lineList.Count -gt $script:MaxRecords) { $stopReading = $true; break }
            }
            else {
                $current.WriteByte($byte)
                if ($current.Length -gt $script:MaxRecordBytes) {
                    Add-Failure "record at line $($lineList.Count + 1) exceeds $($script:MaxRecordBytes)-byte limit (bounded read stopped; line not fully allocated)"
                    $stopReading = $true
                    break
                }
            }
        }
    }
    if (-not $stopReading -and $current.Length -gt 0) {
        try {
            $lineList.Add($utf8Strict.GetString($current.ToArray()))
        }
        catch {
            Add-Failure "invalid UTF-8 in final record at line $($lineList.Count + 1)"
        }
    }
    $lines = $lineList.ToArray()
}
catch {
    [Console]::Error.WriteLine("ERROR: cannot read log file: $LogPath ($($_.Exception.Message))")
    exit 2
}
finally {
    if ($null -ne $current) { $current.Dispose() }
    if ($null -ne $fs) { $fs.Dispose() }
}

function Get-Field($Obj, [string]$Name) {
    $prop = $Obj.PSObject.Properties[$Name]
    if ($null -eq $prop) { return $null }
    return $prop.Value
}

function Has-Field($Obj, [string]$Name) {
    return $null -ne $Obj.PSObject.Properties[$Name]
}

function Test-ExactFields($Obj, [string[]]$Expected, [string]$Where) {
    $actual = @($Obj.PSObject.Properties.Name)
    $missing = @()
    foreach ($e in $Expected) {
        $found = $false
        foreach ($a in $actual) { if ($a -ceq $e) { $found = $true; break } }
        if (-not $found) { $missing += $e }
    }
    $extra = @()
    foreach ($a in $actual) {
        $found = $false
        foreach ($e in $Expected) { if ($a -ceq $e) { $found = $true; break } }
        if (-not $found) { $extra += $a }
    }
    if ($missing.Count -gt 0) { Add-Failure "${Where}: missing field(s): $($missing -join ', ')" }
    if ($extra.Count -gt 0) { Add-Failure "${Where}: unknown field(s): $($extra -join ', ')" }
    return ($missing.Count -eq 0 -and $extra.Count -eq 0)
}

function Test-Int64($Value, [ref]$Out, [long]$Min, [long]$Max) {
    $Out.Value = [long]0
    if ($Value -is [int]) { $Out.Value = [long]$Value }
    elseif ($Value -is [long]) { $Out.Value = [long]$Value }
    else { return $false }
    return ($Out.Value -ge $Min -and $Out.Value -le $Max)
}

function Test-HexU64($Value, [ref]$Out) {
    $Out.Value = [uint64]0
    if ($Value -isnot [string]) { return $false }
    if ($Value -cnotmatch '^0x[0-9a-fA-F]{1,16}$') { return $false }
    try {
        $Out.Value = [Convert]::ToUInt64($Value.Substring(2), 16)
        return $true
    }
    catch { return $false }
}

# Fake-schema hex is producer-canonical (Rust {:x}): lowercase 0x, lowercase
# digits, no leading zeros except "0x0" itself, at most 16 digits (u64).
function Test-CanonicalHexU64($Value, [ref]$Out) {
    $Out.Value = [uint64]0
    if ($Value -isnot [string]) { return $false }
    if ($Value -cnotmatch '^0x(0|[1-9a-f][0-9a-f]{0,15})$') { return $false }
    try {
        $Out.Value = [Convert]::ToUInt64($Value.Substring(2), 16)
        return $true
    }
    catch { return $false }
}

function Test-PlaceholderSha256([string]$Lower) {
    foreach ($period in @(1, 2, 4, 8, 16)) {
        $pattern = $Lower.Substring(0, $period)
        $built = ''
        while ($built.Length -lt 64) { $built += $pattern }
        if ($Lower -eq $built.Substring(0, 64)) { return $true }
    }
    return $false
}

# Exact field sets per record kind (counts: header 15, entry 22, return 21,
# source_disarm 6, footer 12). Missing or unknown fields fail; see README.md.
$headerFields = @('kind','schema','schema_status','session_id','expected_sha256','preferred_base','loaded_base','target_rva','target_preferred_va','title_tls_index','title_tls_index_provenance','tls_block_selection','admission_generation','capacity_records','seq')
$entryFields = @('kind','seq','session_id','admission_generation','tid','per_tid_seq','activation_id','phase','preferred_base','loaded_base','target_rva','title_tls_index','title_tls_index_provenance','tls_block_selection','tls_block_addr','tls_plus_1470','tls_plus_1478','register_rax','register_rcx','register_rdx','register_r8','register_r9')
$returnFields = @('kind','seq','session_id','admission_generation','tid','per_tid_seq','activation_id','phase','preferred_base','loaded_base','target_rva','title_tls_index','title_tls_index_provenance','tls_block_selection','tls_block_addr','tls_plus_1470','tls_plus_1478','register_rax','logger_tls_1478_before_hook','logger_tls_1478_after_restore','instrumentation_restoration_claimed')
$disarmFields = @('kind','seq','session_id','admission_generation','disarm_reason','active_pairs_at_disarm')
$footerFields = @('kind','seq','session_id','admission_generation','stop_reason','total_records','entry_count','return_count','clean_pair_count','lost_records','active_at_stop','final_seq')
# Validate JSON string types before ConvertFrom-Json and PowerShell token comparisons.
# PowerShell comparison operators coerce booleans and numbers when compared with strings.
$liveStringFields = @(
    'kind','schema','schema_status','session_id','expected_sha256','preferred_base','loaded_base',
    'target_rva','target_preferred_va','title_tls_index_provenance','tls_block_selection',
    'phase','tls_block_addr','tls_plus_1470','tls_plus_1478','register_rax','register_rcx',
    'register_rdx','register_r8','register_r9','logger_tls_1478_before_hook',
    'logger_tls_1478_after_restore','disarm_reason','stop_reason'
)

$headerSeen = $false
$footerSeen = $false
$disarmSeen = $false
$headerSession = $null
$headerGeneration = [long]0
$headerGenerationOk = $false
$headerPreferred = [uint64]0
$headerLoaded = [uint64]0
$headerTargetRva = [uint64]0
$headerTlsIndex = [long]0
$headerTlsIndexOk = $false
$headerTlsProvenance = $null
$headerCapacity = [long]0
$headerUsable = $false

$entryCount = 0
$returnCount = 0
$cleanPairCount = 0

$active = @{}
$liveNextActivation = [long]1
$seenActivations = [System.Collections.Generic.HashSet[long]]::new()
$activeByTid = @{}
$nextPerTidSeq = @{}
$blockByTid = @{}
$distinctTidOverflowReported = $false

if ($lines.Length -eq 0) {
    Add-Failure 'empty file: no header record'
}
if ($lines.Length -gt $script:MaxRecords) {
    Add-Failure "record count $($lines.Length) exceeds limit $($script:MaxRecords)"
}

# Strict System.Text.Json defaults (comments and trailing commas disallowed) are set
# explicitly; prevalidation rejects duplicate top-level keys (which ConvertFrom-Json
# would silently collapse) and non-scalar field values before any ConvertFrom-Json call.
$jsonOptions = [System.Text.Json.JsonDocumentOptions]::new()
$jsonOptions.CommentHandling = [System.Text.Json.JsonCommentHandling]::Disallow
$jsonOptions.AllowTrailingCommas = $false

# Evidence-kind detection from line 1's `schema` field only (strict JSON).
# Auto fails closed on any other/missing schema; an explicit expectation must
# match exactly. Detection never upgrades evidence: fake stays synthetic.
$detectedKind = 'unknown'
if ($lines.Length -gt 0 -and -not [string]::IsNullOrWhiteSpace($lines[0])) {
    $detectDoc = $null
    try {
        try { $detectDoc = [System.Text.Json.JsonDocument]::Parse($lines[0], $jsonOptions) } catch { $detectDoc = $null }
        if ($null -ne $detectDoc -and $detectDoc.RootElement.ValueKind -eq [System.Text.Json.JsonValueKind]::Object) {
            foreach ($detectProp in $detectDoc.RootElement.EnumerateObject()) {
                if ($detectProp.Name -ceq 'schema' -and $detectProp.Value.ValueKind -eq [System.Text.Json.JsonValueKind]::String) {
                    $detectSchema = $detectProp.Value.GetString()
                    if ($detectSchema -ceq $script:SchemaName) { $detectedKind = 'live' }
                    elseif ($detectSchema -ceq $script:FakeSchemaName) { $detectedKind = 'fake' }
                }
            }
        }
    }
    finally {
        if ($null -ne $detectDoc) { $detectDoc.Dispose() }
    }
}
$effectiveKind = $detectedKind
if ($ExpectedEvidenceKind -eq 'SyntheticFake' -and $detectedKind -ne 'fake') {
    Add-Failure "evidence kind mismatch: -ExpectedEvidenceKind SyntheticFake but header schema detected kind '$detectedKind' (expected '$($script:FakeSchemaName)')"
}
elseif ($ExpectedEvidenceKind -eq 'LiveProposed' -and $detectedKind -ne 'live') {
    Add-Failure "evidence kind mismatch: -ExpectedEvidenceKind LiveProposed but header schema detected kind '$detectedKind' (expected '$($script:SchemaName)')"
}
if ($detectedKind -eq 'unknown') {
    Add-Failure "unrecognized evidence kind: line 1 schema is neither '$($script:FakeSchemaName)' nor '$($script:SchemaName)' (auto-detection fails closed)"
}

if ($effectiveKind -eq 'live') {
# Live schema fails closed without an independently supplied loaded-base
# pin. The expected value is never derived from the log header itself.
if (-not $expectedLoadedBaseSupplied) {
    Add-Failure 'missing required -ExpectedLoadedBase for live schema (independently supplied per-session actual loaded base required; missing pin fails closed)'
}
$loopLimit = [Math]::Min($lines.Length, $script:MaxRecords)
for ($i = 0; $i -lt $loopLimit; $i++) {
    $lineNo = $i + 1
    $where = "line ${lineNo}"
    $line = $lines[$i]

    if ([System.Text.Encoding]::UTF8.GetByteCount($line) -gt $script:MaxRecordBytes) {
        Add-Failure "${where}: record exceeds $($script:MaxRecordBytes)-byte limit"
        continue
    }
    if ([string]::IsNullOrWhiteSpace($line)) {
        Add-Failure "${where}: blank line is not a valid NDJSON record"
        continue
    }

    $doc = $null
    try {
        try {
            $doc = [System.Text.Json.JsonDocument]::Parse($line, $jsonOptions)
        }
        catch {
            Add-Failure "${where}: invalid strict JSON ($($_.Exception.Message))"
            continue
        }
        $root = $doc.RootElement
        if ($root.ValueKind -ne [System.Text.Json.JsonValueKind]::Object) {
            Add-Failure "${where}: record is not a JSON object"
            continue
        }
        $seenProps = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
        $recordRejected = $false
        foreach ($prop in $root.EnumerateObject()) {
            if (-not $seenProps.Add($prop.Name)) {
                Add-Failure "${where}: duplicate JSON field '$($prop.Name)'"
                $recordRejected = $true
            }
            $valueKind = $prop.Value.ValueKind
            if ($prop.Name -cin $liveStringFields -and $valueKind -ne [System.Text.Json.JsonValueKind]::String) {
                Add-Failure "${where}: field '$($prop.Name)' must be a JSON string, not $($valueKind) (live schema)"
                $recordRejected = $true
            }
            if ($valueKind -eq [System.Text.Json.JsonValueKind]::Object -or $valueKind -eq [System.Text.Json.JsonValueKind]::Array) {
                Add-Failure "${where}: field '$($prop.Name)' must be scalar (string/number/bool/null), not $($valueKind)"
                $recordRejected = $true
            }
        }
        if ($recordRejected) { continue }
    }
    finally {
        if ($null -ne $doc) { $doc.Dispose() }
    }

    $obj = $null
    try {
        $obj = $line | ConvertFrom-Json -ErrorAction Stop
    }
    catch {
        Add-Failure "${where}: invalid JSON ($($_.Exception.Message))"
        continue
    }
    if ($obj -isnot [PSCustomObject]) {
        Add-Failure "${where}: record is not a JSON object"
        continue
    }

    if ($footerSeen) {
        Add-Failure "${where}: record after footer"
        continue
    }

    $kindVal = Get-Field $obj 'kind'
    if ($kindVal -isnot [string] -or $kindVal -cnotin @('header','entry','return','source_disarm','footer')) {
        Add-Failure "${where}: kind missing or not one of header/entry/return/source_disarm/footer"
        continue
    }
    $kind = [string]$kindVal

    # Global seq must equal the 1-based record position: contiguous from 1, no gaps or duplicates.
    $seq = [long]0
    if (-not (Has-Field $obj 'seq') -or -not (Test-Int64 (Get-Field $obj 'seq') ([ref]$seq) 1 $script:MaxSafeInt)) {
        Add-Failure "${where} (${kind}): seq missing or not a positive integer"
    }
    elseif ($seq -ne $lineNo) {
        Add-Failure "${where} (${kind}): seq $seq breaks contiguity (expected $lineNo)"
    }

    if ($kind -eq 'header') {
        if ($i -ne 0) { Add-Failure "${where}: header is not the first record" }
        if ($headerSeen) { Add-Failure "${where}: duplicate header" }
        $headerSeen = $true
        Test-ExactFields $obj $headerFields $where | Out-Null

        $schema = Get-Field $obj 'schema'
        if ($schema -cne $script:SchemaName) { Add-Failure "${where}: schema must be exactly $($script:SchemaName)" }
        $status = Get-Field $obj 'schema_status'
        if ($status -cne 'proposed') { Add-Failure "${where}: schema_status must be 'proposed' (retained wire token; the resident producer emits this schema, but emission is not qualification)" }

        $sid = Get-Field $obj 'session_id'
        if ($sid -is [string] -and $sid -cmatch '^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$') { $headerSession = [string]$sid }
        else { Add-Failure "${where}: session_id missing or invalid" }

        $sha = Get-Field $obj 'expected_sha256'
        if ($sha -isnot [string] -or $sha -cnotmatch '^[0-9a-fA-F]{64}$') {
            Add-Failure "${where}: expected_sha256 must be 64 hex characters"
        }
        elseif (Test-PlaceholderSha256 ([string]$sha).ToLowerInvariant()) {
            Add-Failure "${where}: expected_sha256 is a placeholder pattern, not an image digest"
        }
        elseif ($sha -ine $script:LivePinnedSha256) {
            Add-Failure "${where}: expected_sha256 '$sha' is not the pinned title SHA-256 $($script:LivePinnedSha256)"
        }

        $pref = [uint64]0; $load = [uint64]0; $rva = [uint64]0; $tva = [uint64]0
        $prefOk = Test-HexU64 (Get-Field $obj 'preferred_base') ([ref]$pref)
        $loadOk = Test-HexU64 (Get-Field $obj 'loaded_base') ([ref]$load)
        $rvaOk = Test-HexU64 (Get-Field $obj 'target_rva') ([ref]$rva)
        $tvaOk = Test-HexU64 (Get-Field $obj 'target_preferred_va') ([ref]$tva)
        if (-not $prefOk -or $pref -eq 0) { Add-Failure "${where}: preferred_base missing, unparsable, or zero" }
        elseif ($pref -ne $script:LivePinnedPreferredBase) { Add-Failure "${where}: preferred_base $(Get-Field $obj 'preferred_base') must be the pinned 0x140000000" }
        if (-not $loadOk -or $load -eq 0) { Add-Failure "${where}: loaded_base missing, unparsable, or zero" }
        elseif ($expectedLoadedBaseSupplied -and $load -ne $expectedLoadedBasePin) { Add-Failure "${where}: loaded_base $(Get-Field $obj 'loaded_base') != ExpectedLoadedBase pin $('0x{0:x}' -f $expectedLoadedBasePin) (independent per-session loaded-base pin check)" }
        if (-not $rvaOk -or $rva -eq 0) { Add-Failure "${where}: target_rva missing, unparsable, or zero" }
        elseif ($rva -ne $script:LivePinnedTargetRva) { Add-Failure "${where}: target_rva $(Get-Field $obj 'target_rva') must be the pinned 0x3de1f10" }
        if (-not $tvaOk -or $tva -eq 0) { Add-Failure "${where}: target_preferred_va missing, unparsable, or zero" }
        if ($prefOk -and $rvaOk -and $tvaOk -and $pref -ne 0 -and $rva -ne 0 -and $tva -ne 0) {
            if ($pref -gt ([uint64]::MaxValue - $rva) -or ($pref + $rva) -ne $tva) {
                Add-Failure "${where}: target_preferred_va != preferred_base + target_rva (preferred_base + target_rva overflow or mismatch)"
            }
        }
        if ($loadOk -and $rvaOk -and $load -ne 0 -and $rva -ne 0 -and $load -gt ([uint64]::MaxValue - $rva)) {
            Add-Failure "${where}: loaded_base + target_rva overflows u64"
        }
        if ($prefOk) { $headerPreferred = $pref }
        if ($loadOk) { $headerLoaded = $load }
        if ($rvaOk) { $headerTargetRva = $rva }

        $tlsIdx = [long]0
        $tlsIdxOk = Test-Int64 (Get-Field $obj 'title_tls_index') ([ref]$tlsIdx) 0 4294967294
        if (-not $tlsIdxOk) {
            Add-Failure "${where}: title_tls_index must be a JSON number in 0..4294967294 (null, string, -1, and the 4294967295 u32::MAX sentinel rejected; no OS slot-count limit asserted)"
        }
        else {
            $headerTlsIndex = $tlsIdx
            $headerTlsIndexOk = $true
            # Index 0 is allowed only as an explicitly saved OS-assigned zero (tls.rs stores the
            # mapped index before redirecting and title_tls_index() may legitimately return Some(0)).
            # Provenance must correspond to the value; 'unknown'/'default_zero'/'slot_zero_fallback'/'none' all fail.
            $prov = Get-Field $obj 'title_tls_index_provenance'
            $expectedProv = if ($tlsIdx -eq 0) { 'saved_os_assigned_zero' } else { 'saved_os_assigned' }
            if ($prov -cne $expectedProv) {
                Add-Failure "${where}: title_tls_index_provenance must be exactly '$expectedProv' for title_tls_index=$tlsIdx (default/unknown provenance rejected; saved zero allowed only with saved_os_assigned_zero)"
            }
            else { $headerTlsProvenance = [string]$prov }
        }

        $sel = Get-Field $obj 'tls_block_selection'
        if ($sel -cne 'saved_title_tls_index') { Add-Failure "${where}: tls_block_selection must be exactly 'saved_title_tls_index'" }

        $gen = [long]0
        if (Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt) {
            $headerGeneration = $gen; $headerGenerationOk = $true
            if ($gen -ne $script:LivePinnedGeneration) { Add-Failure "${where}: admission_generation $gen must be exactly 1 (pinned live generation)" }
        }
        else { Add-Failure "${where}: admission_generation must be a positive integer" }

        $cap = [long]0
        if (Test-Int64 (Get-Field $obj 'capacity_records') ([ref]$cap) 1 $script:MaxRecords) {
            $headerCapacity = $cap
            if ($cap -ne $script:LivePinnedCapacity) { Add-Failure "${where}: capacity_records $cap must be exactly 10000 (pinned live capacity)" }
        }
        else { Add-Failure "${where}: capacity_records must be a JSON number in 1..$($script:MaxRecords)" }

        $headerUsable = ($null -ne $headerSession -and $headerGenerationOk -and $prefOk -and $loadOk -and $rvaOk)
        continue
    }

    if ($i -eq 0) {
        Add-Failure "${where}: first record must be header, got $kind"
    }
    if (-not $headerSeen) {
        Add-Failure "${where} (${kind}): record before header"
        continue
    }

    if ($kind -eq 'source_disarm') {
        if ($disarmSeen) { Add-Failure "${where}: duplicate source_disarm" }
        $disarmSeen = $true
        Test-ExactFields $obj $disarmFields $where | Out-Null

        $sid = Get-Field $obj 'session_id'
        if ($headerUsable -and $sid -cne $headerSession) { Add-Failure "${where}: session_id does not match header (stale admission)" }
        $gen = [long]0
        $genOk = Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt
        if (-not $genOk) {
            Add-Failure "${where}: admission_generation must be a positive integer"
        }
        else {
            if ($gen -ne $script:LivePinnedGeneration) { Add-Failure "${where}: admission_generation $gen must be exactly 1 (pinned live generation; stale admission)" }
            if ($headerGenerationOk -and $gen -ne $headerGeneration) {
                Add-Failure "${where}: admission_generation $gen != header $headerGeneration (stale admission)"
            }
        }
        $reason = Get-Field $obj 'disarm_reason'
        if ($reason -cne 'stop_requested') { Add-Failure "${where}: disarm_reason must be exactly 'stop_requested'" }
        # Real lifecycle: closing/disarming forbids NEW entries, but an already-admitted active
        # callback may legitimately return afterwards and must be drained before the footer.
        # This record therefore claims the open-pair count at disarm (may be > 0); the footer/EOF
        # checks below reject any pair still unpaired at the end regardless.
        $claimedActive = [long]0
        if (-not (Test-Int64 (Get-Field $obj 'active_pairs_at_disarm') ([ref]$claimedActive) 0 $script:MaxSafeInt)) {
            Add-Failure "${where}: active_pairs_at_disarm must be a non-negative integer"
        }
        elseif ($claimedActive -ne $active.Count) {
            Add-Failure "${where}: active_pairs_at_disarm=$claimedActive != actual open pairs $($active.Count) at disarm"
        }
        continue
    }

    if ($kind -eq 'footer') {
        $footerSeen = $true
        if ($i -ne $lines.Length - 1) { Add-Failure "${where}: footer is not the last record" }
        if (-not $disarmSeen) { Add-Failure "${where}: footer without a preceding source_disarm" }
        Test-ExactFields $obj $footerFields $where | Out-Null

        $sid = Get-Field $obj 'session_id'
        if ($headerUsable -and $sid -cne $headerSession) { Add-Failure "${where}: session_id does not match header (stale admission)" }
        $gen = [long]0
        $genOk = Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt
        if (-not $genOk) {
            Add-Failure "${where}: admission_generation must be a positive integer"
        }
        else {
            if ($gen -ne $script:LivePinnedGeneration) { Add-Failure "${where}: admission_generation $gen must be exactly 1 (pinned live generation; stale admission)" }
            if ($headerGenerationOk -and $gen -ne $headerGeneration) {
                Add-Failure "${where}: admission_generation $gen != header $headerGeneration (stale admission)"
            }
        }

        $stop = Get-Field $obj 'stop_reason'
        if ($stop -ceq 'capacity_limit') {
            Add-Failure "${where}: stop_reason=capacity_limit is incomplete evidence (logger capacity exhausted); observation_limit required"
        }
        elseif ($stop -cne 'observation_limit') {
            Add-Failure "${where}: stop_reason must be exactly 'observation_limit'"
        }

        $totalRec = [long]0; $entryClaim = [long]0; $returnClaim = [long]0; $cleanClaim = [long]0
        $lost = [long]0; $activeStop = [long]0; $finalSeq = [long]0
        $okTotal = Test-Int64 (Get-Field $obj 'total_records') ([ref]$totalRec) 0 $script:MaxSafeInt
        $okEntry = Test-Int64 (Get-Field $obj 'entry_count') ([ref]$entryClaim) 0 $script:MaxSafeInt
        $okReturn = Test-Int64 (Get-Field $obj 'return_count') ([ref]$returnClaim) 0 $script:MaxSafeInt
        $okClean = Test-Int64 (Get-Field $obj 'clean_pair_count') ([ref]$cleanClaim) 0 $script:MaxSafeInt
        $okLost = Test-Int64 (Get-Field $obj 'lost_records') ([ref]$lost) 0 $script:MaxSafeInt
        $okActiveStop = Test-Int64 (Get-Field $obj 'active_at_stop') ([ref]$activeStop) 0 $script:MaxSafeInt
        $okFinal = Test-Int64 (Get-Field $obj 'final_seq') ([ref]$finalSeq) 0 $script:MaxSafeInt
        if (-not ($okTotal -and $okEntry -and $okReturn -and $okClean -and $okLost -and $okActiveStop -and $okFinal)) {
            Add-Failure "${where}: footer count fields must be non-negative integers"
        }
        else {
            if ($totalRec -ne $lines.Length) { Add-Failure "${where}: total_records=$totalRec != actual records $($lines.Length)" }
            if ($entryClaim -ne $entryCount) { Add-Failure "${where}: entry_count=$entryClaim != actual $entryCount" }
            if ($returnClaim -ne $returnCount) { Add-Failure "${where}: return_count=$returnClaim != actual $returnCount" }
            if ($cleanClaim -ne $cleanPairCount) { Add-Failure "${where}: clean_pair_count=$cleanClaim != actual $cleanPairCount" }
            if ($lost -ne 0) { Add-Failure "${where}: lost_records=$lost (must be 0)" }
            if ($activeStop -ne 0) { Add-Failure "${where}: active_at_stop=$activeStop (must be 0)" }
            if ($finalSeq -ne $seq -or $finalSeq -ne $lineNo) { Add-Failure "${where}: final_seq must equal the footer seq" }
        }
        continue
    }

    # entry / return
    if ($kind -eq 'entry') {
        $entryCount++
        Test-ExactFields $obj $entryFields $where | Out-Null
        if ((Get-Field $obj 'phase') -cne 'entry_before_original') {
            Add-Failure "${where}: entry phase must be exactly 'entry_before_original'"
        }
    }
    else {
        $returnCount++
        Test-ExactFields $obj $returnFields $where | Out-Null
        if ((Get-Field $obj 'phase') -cne 'return_after_original') {
            Add-Failure "${where}: return phase must be exactly 'return_after_original'"
        }
    }

    if ($disarmSeen -and $kind -eq 'entry') {
        # New entries after closure/disarm are rejected. A return for a previously admitted
        # active activation is allowed through pairing below (and must drain before footer);
        # an unmatched post-disarm return still fails pairing. This is record consistency only.
        Add-Failure "${where} (${kind}): new entry after source_disarm (admission closed)"
        continue
    }

    $sid = Get-Field $obj 'session_id'
    if ($headerUsable -and $sid -cne $headerSession) { Add-Failure "${where} (${kind}): session_id does not match header (stale admission)" }
    $gen = [long]0
    $genOk = Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt
    if (-not $genOk) {
        Add-Failure "${where} (${kind}): admission_generation must be a positive integer"
    }
    else {
        if ($gen -ne $script:LivePinnedGeneration) { Add-Failure "${where} (${kind}): admission_generation $gen must be exactly 1 (pinned live generation; stale admission)" }
        if ($headerGenerationOk -and $gen -ne $headerGeneration) {
            Add-Failure "${where} (${kind}): admission_generation $gen != header $headerGeneration (stale admission)"
        }
    }

    $tid = [long]0
    $tidOk = Test-Int64 (Get-Field $obj 'tid') ([ref]$tid) 1 4294967295
    if (-not $tidOk) { Add-Failure "${where} (${kind}): tid must be a positive integer" }

    $perTid = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'per_tid_seq') ([ref]$perTid) 1 $script:MaxSafeInt)) {
        Add-Failure "${where} (${kind}): per_tid_seq must be a positive integer"
    }
    elseif ($tidOk) {
        $expectedPerTid = 1
        if ($nextPerTidSeq.ContainsKey($tid)) { $expectedPerTid = [long]$nextPerTidSeq[$tid] }
        else {
            $nextPerTidSeq[$tid] = [long]1
            if ($nextPerTidSeq.Count -gt $script:MaxDistinctTids -and -not $distinctTidOverflowReported) {
                Add-Failure "${where} (${kind}): distinct TID count exceeds active-map bound $($script:MaxDistinctTids)"
                $distinctTidOverflowReported = $true
            }
        }
        if ($perTid -ne $expectedPerTid) {
            Add-Failure "${where} (${kind}): per_tid_seq $perTid breaks per-TID contiguity for tid $tid (expected $expectedPerTid)"
        }
        $nextPerTidSeq[$tid] = $perTid + 1
    }

    $act = [long]0
    $actOk = Test-Int64 (Get-Field $obj 'activation_id') ([ref]$act) 1 $script:MaxSafeInt
    if (-not $actOk) { Add-Failure "${where} (${kind}): activation_id must be a positive integer" }
    if ($actOk -and $act -gt $script:LiveMaxActivations) {
        Add-Failure "${where} (${kind}): activation_id $act exceeds live activation ceiling 4096 (at most 4096 entry activations; activation_id <= 4096)"
    }
    if ($actOk -and $kind -ceq 'entry') {
        if ($act -ne $liveNextActivation) {
            Add-Failure "${where} (entry): activation_id $act breaks live sequential sequence (expected $liveNextActivation; ids sequential from 1)"
        }
        $liveNextActivation = $act + 1
        if ($entryCount -gt $script:LiveMaxActivations) {
            Add-Failure "${where} (entry): entry activations $entryCount exceed live ceiling 4096 (at most 4096 entry activations)"
        }
    }

    $pref = [uint64]0; $load = [uint64]0; $rva = [uint64]0
    $prefOk = Test-HexU64 (Get-Field $obj 'preferred_base') ([ref]$pref)
    $loadOk = Test-HexU64 (Get-Field $obj 'loaded_base') ([ref]$load)
    $rvaOk = Test-HexU64 (Get-Field $obj 'target_rva') ([ref]$rva)
    if (-not $prefOk -or $pref -eq 0) { Add-Failure "${where} (${kind}): preferred_base missing, unparsable, or zero" }
    elseif ($pref -ne $script:LivePinnedPreferredBase) { Add-Failure "${where} (${kind}): preferred_base $(Get-Field $obj 'preferred_base') must be the pinned 0x140000000" }
    elseif ($headerUsable -and $pref -ne $headerPreferred) { Add-Failure "${where} (${kind}): preferred_base does not match header" }
    if (-not $loadOk -or $load -eq 0) { Add-Failure "${where} (${kind}): loaded_base missing, unparsable, or zero" }
    elseif ($expectedLoadedBaseSupplied -and $load -ne $expectedLoadedBasePin) { Add-Failure "${where} (${kind}): loaded_base $(Get-Field $obj 'loaded_base') != ExpectedLoadedBase pin $('0x{0:x}' -f $expectedLoadedBasePin) (independent per-session loaded-base pin check)" }
    elseif ($headerUsable -and $load -ne $headerLoaded) { Add-Failure "${where} (${kind}): loaded_base does not match header" }
    if (-not $rvaOk -or $rva -eq 0) { Add-Failure "${where} (${kind}): target_rva missing, unparsable, or zero" }
    elseif ($rva -ne $script:LivePinnedTargetRva) { Add-Failure "${where} (${kind}): target_rva $(Get-Field $obj 'target_rva') must be the pinned 0x3de1f10" }
    elseif ($headerUsable -and $rva -ne $headerTargetRva) { Add-Failure "${where} (${kind}): target_rva does not match header" }

    $tlsIdx = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'title_tls_index') ([ref]$tlsIdx) 0 4294967294)) {
        Add-Failure "${where} (${kind}): title_tls_index must be a JSON number in 0..4294967294 (null and 4294967295 sentinel rejected; no OS slot-count limit asserted)"
    }
    else {
        $expectedProv = if ($tlsIdx -eq 0) { 'saved_os_assigned_zero' } else { 'saved_os_assigned' }
        $prov = Get-Field $obj 'title_tls_index_provenance'
        if ($prov -cne $expectedProv) {
            Add-Failure "${where} (${kind}): title_tls_index_provenance must be exactly '$expectedProv' for title_tls_index=$tlsIdx (saved zero permitted only with saved_os_assigned_zero; default/unknown provenance rejected)"
        }
        elseif ($headerTlsIndexOk -and $tlsIdx -ne $headerTlsIndex) {
            Add-Failure "${where} (${kind}): title_tls_index $tlsIdx != saved header index $headerTlsIndex"
        }
        elseif ($null -ne $headerTlsProvenance -and $prov -cne $headerTlsProvenance) {
            Add-Failure "${where} (${kind}): title_tls_index_provenance does not match header provenance"
        }
    }
    if ((Get-Field $obj 'tls_block_selection') -cne 'saved_title_tls_index') {
        Add-Failure "${where} (${kind}): tls_block_selection must be exactly 'saved_title_tls_index' (reading raw slot zero as a fallback rejected)"
    }

    $block = [uint64]0; $f1470 = [uint64]0; $f1478 = [uint64]0; $regRax = [uint64]0
    $blockOk = Test-HexU64 (Get-Field $obj 'tls_block_addr') ([ref]$block)
    if (-not $blockOk -or $block -eq 0) { Add-Failure "${where} (${kind}): tls_block_addr (raw indexed block) missing, unparsable, or zero" }
    if (-not (Test-HexU64 (Get-Field $obj 'tls_plus_1470') ([ref]$f1470))) { Add-Failure "${where} (${kind}): tls_plus_1470 missing or unparsable" }
    if (-not (Test-HexU64 (Get-Field $obj 'tls_plus_1478') ([ref]$f1478))) { Add-Failure "${where} (${kind}): tls_plus_1478 missing or unparsable" }
    if (-not (Test-HexU64 (Get-Field $obj 'register_rax') ([ref]$regRax))) { Add-Failure "${where} (${kind}): register_rax missing or unparsable" }
    if ($kind -eq 'entry') {
        # Entry-only raw arg/context candidate registers required by the T2 recipe. Presence/
        # format only: never a live-context oracle and never compared with the return record
        # (returns keep register_rax only). Zero is allowed as a recorded candidate value.
        $tmpReg = [uint64]0
        foreach ($regName in @('register_rcx','register_rdx','register_r8','register_r9')) {
            if (-not (Test-HexU64 (Get-Field $obj $regName) ([ref]$tmpReg))) {
                Add-Failure "${where} (entry): $regName missing or unparsable"
            }
        }
    }
    # Deliberately no entry-vs-return equality check for tls_plus_1470/tls_plus_1478/register_rax:
    # the original title wrapper ran between the two snapshots, so natural changes are expected.

    if ($tidOk -and $blockOk -and $block -ne 0) {
        if ($blockByTid.ContainsKey($tid)) {
            if ([uint64]$blockByTid[$tid] -ne $block) {
                Add-Failure "${where} (${kind}): tls_block_addr differs from earlier records for tid $tid (indexed block inconsistency)"
            }
        }
        else { $blockByTid[$tid] = $block }
    }

    if ($kind -eq 'entry') {
        if (-not ($tidOk -and $actOk)) { continue }
        if ($seenActivations.Contains($act)) {
            Add-Failure "${where}: duplicate activation_id $act"
            continue
        }
        $seenActivations.Add($act) | Out-Null
        $tidActive = 0
        if ($activeByTid.ContainsKey($tid)) { $tidActive = [int]$activeByTid[$tid] }
        if ($tidActive -gt 0) {
            Add-Failure "${where}: nested entry on tid $tid (activation $act already active on this TID)"
        }
        if ($active.Count -ge $script:MaxActivePairs) {
            Add-Failure "${where}: active pair map exceeds bound $($script:MaxActivePairs)"
            continue
        }
        $active[$act] = @{ Tid = $tid; Block = $block }
        $activeByTid[$tid] = $tidActive + 1
    }
    else {
        # Logger before/after equality is a host-provided claim pair on the return record.
        # The verifier checks the claimed pair agrees with itself and warns it cannot prove live capture.
        $claimed = Get-Field $obj 'instrumentation_restoration_claimed'
        if ($claimed -isnot [bool] -or -not $claimed) {
            Add-Failure "${where}: return instrumentation_restoration_claimed must be true (host-provided claim)"
        }
        $before = [uint64]0; $after = [uint64]0
        $beforeOk = Test-HexU64 (Get-Field $obj 'logger_tls_1478_before_hook') ([ref]$before)
        $afterOk = Test-HexU64 (Get-Field $obj 'logger_tls_1478_after_restore') ([ref]$after)
        if (-not $beforeOk) { Add-Failure "${where}: logger_tls_1478_before_hook missing or unparsable" }
        if (-not $afterOk) { Add-Failure "${where}: logger_tls_1478_after_restore missing or unparsable" }
        if ($beforeOk -and $afterOk -and $before -ne $after) {
            Add-Failure "${where}: logger before/after TLS claim mismatch (before_hook != after_restore)"
        }

        if (-not ($tidOk -and $actOk)) { continue }
        if (-not $active.ContainsKey($act)) {
            Add-Failure "${where}: return for activation $act has no matching active entry (unmatched/duplicate return)"
            continue
        }
        $open = $active[$act]
        $matched = $true
        if ([long]$open.Tid -ne $tid) {
            Add-Failure "${where}: return activation $act tid $tid != entry tid $($open.Tid)"
            $matched = $false
        }
        if ($blockOk -and ([uint64]$open.Block) -ne $block) {
            Add-Failure "${where}: return activation $act tls_block_addr differs from its entry (indexed block changed)"
            $matched = $false
        }
        $active.Remove($act)
        $openTid = [long]$open.Tid
        if ($activeByTid.ContainsKey($openTid)) {
            $remaining = [int]$activeByTid[$openTid] - 1
            if ($remaining -le 0) { $activeByTid.Remove($openTid) } else { $activeByTid[$openTid] = $remaining }
        }
        if ($matched) { $cleanPairCount++ }
    }
}
} elseif ($effectiveKind -eq 'fake') {
# --- Synthetic-fake schema (sentinel-title-tick-t2-fake/1) -------------------
# Producer: T2FakeWrapper in crates/sentinel-title-tick/src/t2.rs (opt-in `t2`
# feature). Emission facts enforced here are taken from that code: header at
# construction; admission_generation always 1; pinned identity constants;
# activation_id sequential from 1; nesting always 1 on recorded edges; at most
# one admission_close (first stop wins), always before source_disarm on the
# uninstall path; footer only after fencing with source_active 0. A pass here
# is SYNTHETIC only and can never be presented as live evidence.
$fakeHeaderFields = @('kind','seq','session_id','admission_generation','evidence_kind','schema','tid_provenance','original_sha256','mapped_original_sha256','preferred_base','loaded_base','target_rva','target_loaded_va','title_tls_index','title_tls_index_provenance','tls_block_selection','mapped_entry_prefix','native_hook_installed','capacity_records','capacity_bytes','t2_status')
$fakeEntryFields = @('kind','seq','session_id','admission_generation','evidence_kind','phase','original_sha256','mapped_original_sha256','preferred_base','loaded_base','target_rva','target_loaded_va','title_tls_index','title_tls_index_provenance','tls_block_selection','tid','tid_provenance','per_tid_seq','activation_id','nesting','tls_block_addr','tls_plus_1470','tls_plus_1478','logger_tls_1478_before_hook','logger_tls_1478_after_restore','instrumentation_restoration_claimed','instrumentation_restoration_scope','register_rax','register_rcx','register_rdx','register_r8','register_r9','stack_28','stack_30_low')
$fakeReturnFields = @('kind','seq','session_id','admission_generation','evidence_kind','phase','original_sha256','mapped_original_sha256','preferred_base','loaded_base','target_rva','target_loaded_va','title_tls_index','title_tls_index_provenance','tls_block_selection','tid','tid_provenance','per_tid_seq','activation_id','nesting','tls_block_addr','tls_plus_1470','tls_plus_1478','logger_tls_1478_before_hook','logger_tls_1478_after_restore','instrumentation_restoration_claimed','instrumentation_restoration_scope','register_rax','return_value')
$fakeCloseFields = @('kind','seq','session_id','admission_generation','evidence_kind','reason','source_active','observation_active','max_nesting')
$fakeIncompleteFields = @('kind','seq','session_id','admission_generation','evidence_kind','activation_id','reason','return_recorded')
$fakeDisarmFields = @('kind','seq','session_id','admission_generation','evidence_kind','source_kind','source_active','active_pairs_at_disarm')
$fakeFooterFields = @('kind','seq','session_id','admission_generation','evidence_kind','total_records','entry_count','return_count','active_at_stop','source_active','max_nesting','retained','source_disarmed','terminal_state','stop_reason','failure_reason','trace_complete','t2_status')
# Check JSON types before PowerShell comparisons can coerce booleans or numbers to matching tokens.
$fakeStringFields = @(
    'kind','session_id','evidence_kind','schema','tid_provenance','original_sha256','mapped_original_sha256',
    'preferred_base','loaded_base','target_rva','target_loaded_va','title_tls_index_provenance','tls_block_selection',
    'mapped_entry_prefix','t2_status','phase','tls_block_addr','tls_plus_1470','tls_plus_1478',
    'logger_tls_1478_before_hook','logger_tls_1478_after_restore','instrumentation_restoration_scope',
    'register_rax','register_rcx','register_rdx','register_r8','register_r9','stack_28','stack_30_low','return_value',
    'reason','source_kind','terminal_state','stop_reason','failure_reason'
)
$fakeStopTokens = @('stop_requested','observation_limit','activation_limit','capacity_limit','tracking_limit','nested_entry','thread_identity_mismatch','sampling_fault','sampling_panic','restoration_failure','tls_block_changed','original_unwind','log_invariant')
$fakeCleanStopTokens = @('stop_requested','observation_limit')
$fakePinnedSha = 'e95020b2fa4a721db3df59fdecf75621730ac559d8835252f6c3b658d5a08993'
$fakePinnedPreferred = [Convert]::ToUInt64('140000000', 16)
$fakePinnedTargetRva = [Convert]::ToUInt64('3de1f10', 16)

$fakeHeaderSeen = $false
$fakeFooterSeen = $false
$fakeCloseSeen = $false
$fakeCloseReason = $null
$fakeDisarmSeen = $false
$fakeSession = $null
$fakeLoaded = [uint64]0
$fakeTargetLoadedVa = [uint64]0
$fakeHeaderUsable = $false
$fakeTlsIndex = [long]0
$fakeTlsIndexOk = $false
$fakeTlsProvenance = $null
$fakeCapacityRecords = [long]0
$fakeCapacityBytes = [long]0
$fakeEntryCount = 0
$fakeReturnCount = 0
$fakeCleanPairCount = 0
$fakeMaxNesting = 0
$fakeActive = @{}
$fakeActiveByTid = @{}
$fakeNextPerTid = @{}
$fakeBlockByTid = @{}
$fakeNextActivation = [long]1
$fakeTidOverflowReported = $false

$fakeLoopLimit = [Math]::Min($lines.Length, $script:MaxRecords)
for ($fi = 0; $fi -lt $fakeLoopLimit; $fi++) {
    $lineNo = $fi + 1
    $where = "line ${lineNo}"
    $line = $lines[$fi]

    if ([System.Text.Encoding]::UTF8.GetByteCount($line) -gt $script:MaxRecordBytes) {
        Add-Failure "${where}: record exceeds $($script:MaxRecordBytes)-byte limit"
        continue
    }
    if ([string]::IsNullOrWhiteSpace($line)) {
        Add-Failure "${where}: blank line is not a valid NDJSON record"
        continue
    }

    $doc = $null
    try {
        try {
            $doc = [System.Text.Json.JsonDocument]::Parse($line, $jsonOptions)
        }
        catch {
            Add-Failure "${where}: invalid strict JSON ($($_.Exception.Message))"
            continue
        }
        $root = $doc.RootElement
        if ($root.ValueKind -ne [System.Text.Json.JsonValueKind]::Object) {
            Add-Failure "${where}: record is not a JSON object"
            continue
        }
        $seenProps = [System.Collections.Generic.HashSet[string]]::new([System.StringComparer]::Ordinal)
        $recordRejected = $false
        foreach ($prop in $root.EnumerateObject()) {
            if (-not $seenProps.Add($prop.Name)) {
                Add-Failure "${where}: duplicate JSON field '$($prop.Name)'"
                $recordRejected = $true
            }
            $valueKind = $prop.Value.ValueKind
            if ($prop.Name -cin $fakeStringFields -and $valueKind -ne [System.Text.Json.JsonValueKind]::String) {
                Add-Failure "${where}: field '$($prop.Name)' must be a JSON string, not $($valueKind) (fake schema)"
                $recordRejected = $true
            }
            if ($valueKind -eq [System.Text.Json.JsonValueKind]::Object -or $valueKind -eq [System.Text.Json.JsonValueKind]::Array) {
                Add-Failure "${where}: field '$($prop.Name)' must be scalar (string/number/bool/null), not $($valueKind)"
                $recordRejected = $true
            }
        }
        if ($recordRejected) { continue }
    }
    finally {
        if ($null -ne $doc) { $doc.Dispose() }
    }

    $obj = $null
    try {
        $obj = $line | ConvertFrom-Json -ErrorAction Stop
    }
    catch {
        Add-Failure "${where}: invalid JSON ($($_.Exception.Message))"
        continue
    }
    if ($obj -isnot [PSCustomObject]) {
        Add-Failure "${where}: record is not a JSON object"
        continue
    }

    if ($fakeFooterSeen) {
        Add-Failure "${where}: record after footer"
        continue
    }

    $kindVal = Get-Field $obj 'kind'
    if ($kindVal -isnot [string] -or $kindVal -cnotin @('header','entry','return','admission_close','incomplete_activation','source_disarm','footer')) {
        Add-Failure "${where}: kind missing or not one of header/entry/return/admission_close/incomplete_activation/source_disarm/footer (fake schema)"
        continue
    }
    $kind = [string]$kindVal

    $seq = [long]0
    if (-not (Has-Field $obj 'seq') -or -not (Test-Int64 (Get-Field $obj 'seq') ([ref]$seq) 1 $script:MaxSafeInt)) {
        Add-Failure "${where} (${kind}): seq missing or not a positive integer"
    }
    elseif ($seq -ne $lineNo) {
        Add-Failure "${where} (${kind}): seq $seq breaks contiguity (expected $lineNo)"
    }

    if ($kind -eq 'header') {
        if ($fi -ne 0) { Add-Failure "${where}: header is not the first record" }
        if ($fakeHeaderSeen) { Add-Failure "${where}: duplicate header" }
        $fakeHeaderSeen = $true
        Test-ExactFields $obj $fakeHeaderFields $where | Out-Null

        if ((Get-Field $obj 'schema') -cne $script:FakeSchemaName) { Add-Failure "${where}: schema must be exactly $($script:FakeSchemaName) in fake mode" }
        if ((Get-Field $obj 'evidence_kind') -cne 'synthetic_fake_wrapper') { Add-Failure "${where}: evidence_kind must be exactly 'synthetic_fake_wrapper'" }
        if ((Get-Field $obj 'tid_provenance') -cne 'synthetic_fixture') { Add-Failure "${where}: tid_provenance must be exactly 'synthetic_fixture'" }
        if ((Get-Field $obj 'mapped_entry_prefix') -cne '415741564154565755534883ec30') { Add-Failure "${where}: mapped_entry_prefix must equal the pinned wrapper prefix" }
        $nativeHookInstalled = Get-Field $obj 'native_hook_installed'
        if ($nativeHookInstalled -isnot [bool] -or $nativeHookInstalled) { Add-Failure "${where}: native_hook_installed must be false for the synthetic producer" }
        if ((Get-Field $obj 't2_status') -cne 'NOT_RUN_UNPROVEN') { Add-Failure "${where}: t2_status must be exactly 'NOT_RUN_UNPROVEN'" }

        $sid = Get-Field $obj 'session_id'
        $fakeSessionOk = ($sid -is [string] -and $sid -cmatch '^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$')
        if ($fakeSessionOk) { $fakeSession = [string]$sid }
        else { Add-Failure "${where}: session_id missing or invalid" }

        $gen = [long]0
        if (-not (Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt) -or $gen -ne 1) {
            Add-Failure "${where}: admission_generation must be exactly 1 (fake producer hardcodes generation 1)"
        }

        if ((Get-Field $obj 'original_sha256') -cne $fakePinnedSha) { Add-Failure "${where}: original_sha256 must be the pinned lowercase digest (fake producer requires SUPPORTED_TITLE_SHA256)" }
        if ((Get-Field $obj 'mapped_original_sha256') -cne $fakePinnedSha) { Add-Failure "${where}: mapped_original_sha256 must equal the pinned digest (fake producer requires mapped == original)" }

        $pref = [uint64]0; $load = [uint64]0; $rva = [uint64]0; $tlva = [uint64]0
        $prefOk = Test-CanonicalHexU64 (Get-Field $obj 'preferred_base') ([ref]$pref)
        $loadOk = Test-CanonicalHexU64 (Get-Field $obj 'loaded_base') ([ref]$load)
        $rvaOk = Test-CanonicalHexU64 (Get-Field $obj 'target_rva') ([ref]$rva)
        $tlvaOk = Test-CanonicalHexU64 (Get-Field $obj 'target_loaded_va') ([ref]$tlva)
        if (-not $prefOk) { Add-Failure "${where}: preferred_base missing or not canonical lowercase hex" }
        elseif ($pref -ne $fakePinnedPreferred) { Add-Failure "${where}: preferred_base must be the pinned 0x140000000 (fake producer constant)" }
        if (-not $loadOk -or $load -eq 0) { Add-Failure "${where}: loaded_base missing, not canonical hex, or zero" }
        if (-not $rvaOk) { Add-Failure "${where}: target_rva missing or not canonical lowercase hex" }
        elseif ($rva -ne $fakePinnedTargetRva) { Add-Failure "${where}: target_rva must be the pinned 0x3de1f10 (fake producer constant)" }
        if (-not $tlvaOk) { Add-Failure "${where}: target_loaded_va missing or not canonical lowercase hex" }
        if ($loadOk -and $rvaOk -and $load -ne 0 -and $rva -ne 0) {
            if ($load -gt ([uint64]::MaxValue - $rva)) {
                Add-Failure "${where}: loaded_base + target_rva overflows u64"
            }
            else {
                $fakeTargetLoadedVa = $load + $rva
                if ($tlvaOk -and $tlva -ne $fakeTargetLoadedVa) { Add-Failure "${where}: target_loaded_va != loaded_base + target_rva" }
            }
        }
        if ($loadOk) { $fakeLoaded = $load }
        $fakeHeaderUsable = ($fakeSessionOk -and $loadOk -and $load -ne 0)

        $tlsIdx = [long]0
        if (-not (Test-Int64 (Get-Field $obj 'title_tls_index') ([ref]$tlsIdx) 0 4294967294)) {
            Add-Failure "${where}: title_tls_index must be a JSON number in 0..4294967294 (null/None and u32::MAX sentinel rejected by fake producer)"
        }
        else {
            $fakeTlsIndex = $tlsIdx
            $fakeTlsIndexOk = $true
            $expectedProv = if ($tlsIdx -eq 0) { 'saved_os_assigned_zero' } else { 'saved_os_assigned' }
            if ((Get-Field $obj 'title_tls_index_provenance') -cne $expectedProv) {
                Add-Failure "${where}: title_tls_index_provenance must be exactly '$expectedProv' for title_tls_index=$tlsIdx"
            }
            else { $fakeTlsProvenance = $expectedProv }
        }
        if ((Get-Field $obj 'tls_block_selection') -cne 'saved_title_tls_index') { Add-Failure "${where}: tls_block_selection must be exactly 'saved_title_tls_index'" }

        $capRec = [long]0; $capBytes = [long]0
        if (Test-Int64 (Get-Field $obj 'capacity_records') ([ref]$capRec) 6 $script:MaxRecords) { $fakeCapacityRecords = $capRec }
        else { Add-Failure "${where}: capacity_records must be in 6..$($script:MaxRecords) (fake T2Budget validate: >=6, <=10000)" }
        if (Test-Int64 (Get-Field $obj 'capacity_bytes') ([ref]$capBytes) 12288 67108864) { $fakeCapacityBytes = $capBytes }
        else { Add-Failure "${where}: capacity_bytes must be in 12288..67108864 (fake T2Budget validate: >=6*2048 reservation, <=64 MiB)" }
        continue
    }

    if ($fi -eq 0) {
        Add-Failure "${where}: first record must be header, got $kind"
    }
    if (-not $fakeHeaderSeen) {
        Add-Failure "${where} (${kind}): record before header"
        continue
    }

    # Session/generation are common to every non-header fake record.
    if ((Get-Field $obj 'evidence_kind') -cne 'synthetic_fake_wrapper') { Add-Failure "${where} (${kind}): evidence_kind must be synthetic_fake_wrapper" }
    $sid = Get-Field $obj 'session_id'
    if ($fakeHeaderUsable -and $sid -cne $fakeSession) { Add-Failure "${where} (${kind}): session_id does not match header" }
    $gen = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'admission_generation') ([ref]$gen) 1 $script:MaxSafeInt)) {
        Add-Failure "${where} (${kind}): admission_generation must be a positive integer"
    }
    elseif ($gen -ne 1) {
        Add-Failure "${where} (${kind}): admission_generation $gen != 1 (fake producer hardcodes generation 1)"
    }

    if ($kind -eq 'admission_close') {
        if ($fakeCloseSeen) { Add-Failure "${where}: duplicate admission_close" }
        else { $fakeCloseReason = Get-Field $obj 'reason' }
        $fakeCloseSeen = $true
        Test-ExactFields $obj $fakeCloseFields $where | Out-Null
        $reason = Get-Field $obj 'reason'
        if ($reason -isnot [string] -or $reason -cnotin $fakeStopTokens) {
            Add-Failure "${where}: admission_close reason missing or not a fake-producer stop token"
        }
        elseif ($reason -cnotin $fakeCleanStopTokens) {
            Add-Failure "${where}: admission_close reason '$reason' is a faulty/incomplete stop (clean fake stops are stop_requested/observation_limit only)"
        }
        $srcActive = [long]0; $obsActive = [long]0; $closeMaxNesting = [long]0
        $srcOk = Test-Int64 (Get-Field $obj 'source_active') ([ref]$srcActive) 0 $script:MaxSafeInt
        $obsOk = Test-Int64 (Get-Field $obj 'observation_active') ([ref]$obsActive) 0 $script:MaxSafeInt
        $nestOk = Test-Int64 (Get-Field $obj 'max_nesting') ([ref]$closeMaxNesting) 0 $script:MaxSafeInt
        if (-not ($srcOk -and $obsOk -and $nestOk)) {
            Add-Failure "${where}: admission_close source_active/observation_active/max_nesting must be non-negative integers"
        }
        else {
            if ($obsActive -ne $fakeActive.Count) { Add-Failure "${where}: admission_close observation_active=$obsActive != actual open pairs $($fakeActive.Count)" }
            if ($srcActive -lt $fakeActive.Count) { Add-Failure "${where}: admission_close source_active=$srcActive < open pairs $($fakeActive.Count) (source_active >= observation_active invariant)" }
            if ($closeMaxNesting -ne $fakeMaxNesting) { Add-Failure "${where}: admission_close max_nesting=$closeMaxNesting != actual $fakeMaxNesting" }
        }
        continue
    }

    if ($kind -eq 'incomplete_activation') {
        Test-ExactFields $obj $fakeIncompleteFields $where | Out-Null
        $act = [long]0
        $actOk = Test-Int64 (Get-Field $obj 'activation_id') ([ref]$act) 1 $script:MaxSafeInt
        if (-not $actOk) { Add-Failure "${where}: incomplete_activation activation_id must be a positive integer" }
        $reason = Get-Field $obj 'reason'
        if ($reason -isnot [string] -or $reason -cnotin $fakeStopTokens) {
            Add-Failure "${where}: incomplete_activation reason missing or not a fake-producer stop token"
        }
        $retRecorded = Get-Field $obj 'return_recorded'
        if ($retRecorded -isnot [bool] -or $retRecorded) { Add-Failure "${where}: incomplete_activation return_recorded must be false" }
        Add-Failure "${where}: incomplete_activation activation $act (reason $reason) is a faulty/incomplete trace; the fake producer permanently retains this activation and it never returns"
        continue
    }

    if ($kind -eq 'source_disarm') {
        if ($fakeDisarmSeen) { Add-Failure "${where}: duplicate source_disarm" }
        $fakeDisarmSeen = $true
        Test-ExactFields $obj $fakeDisarmFields $where | Out-Null
        if (-not $fakeCloseSeen) { Add-Failure "${where}: source_disarm without a preceding admission_close (fake uninstall closes admission first)" }
        if ((Get-Field $obj 'source_kind') -cne 'synthetic_fake_wrapper') { Add-Failure "${where}: source_kind must be exactly 'synthetic_fake_wrapper'" }
        $srcActive = [long]0; $pairsAt = [long]0
        $srcOk = Test-Int64 (Get-Field $obj 'source_active') ([ref]$srcActive) 0 $script:MaxSafeInt
        $pairsOk = Test-Int64 (Get-Field $obj 'active_pairs_at_disarm') ([ref]$pairsAt) 0 $script:MaxSafeInt
        if (-not ($srcOk -and $pairsOk)) {
            Add-Failure "${where}: source_disarm source_active/active_pairs_at_disarm must be non-negative integers"
        }
        else {
            if ($pairsAt -ne $fakeActive.Count) { Add-Failure "${where}: source_disarm active_pairs_at_disarm=$pairsAt != actual open pairs $($fakeActive.Count)" }
            if ($srcActive -lt $pairsAt) { Add-Failure "${where}: source_disarm source_active=$srcActive < active_pairs_at_disarm=$pairsAt (source_active >= observation_active invariant)" }
        }
        continue
    }

    if ($kind -eq 'footer') {
        $fakeFooterSeen = $true
        if ($fi -ne $lines.Length - 1) { Add-Failure "${where}: footer is not the last record" }
        if (-not $fakeCloseSeen) { Add-Failure "${where}: footer without a preceding admission_close" }
        if (-not $fakeDisarmSeen) { Add-Failure "${where}: footer without a preceding source_disarm" }
        Test-ExactFields $obj $fakeFooterFields $where | Out-Null
        if ((Get-Field $obj 't2_status') -cne 'NOT_RUN_UNPROVEN') { Add-Failure "${where}: footer t2_status must be exactly 'NOT_RUN_UNPROVEN'" }
        $totalRec = [long]0; $entryClaim = [long]0; $returnClaim = [long]0; $activeStop = [long]0; $srcClaim = [long]0
        $okTotal = Test-Int64 (Get-Field $obj 'total_records') ([ref]$totalRec) 0 $script:MaxSafeInt
        $okEntry = Test-Int64 (Get-Field $obj 'entry_count') ([ref]$entryClaim) 0 $script:MaxSafeInt
        $okReturn = Test-Int64 (Get-Field $obj 'return_count') ([ref]$returnClaim) 0 $script:MaxSafeInt
        $okActiveStop = Test-Int64 (Get-Field $obj 'active_at_stop') ([ref]$activeStop) 0 $script:MaxSafeInt
        $okSrc = Test-Int64 (Get-Field $obj 'source_active') ([ref]$srcClaim) 0 $script:MaxSafeInt
        if (-not ($okTotal -and $okEntry -and $okReturn -and $okActiveStop -and $okSrc)) {
            Add-Failure "${where}: footer count fields must be non-negative integers"
        }
        else {
            if ($totalRec -ne $lines.Length) { Add-Failure "${where}: total_records=$totalRec != actual records $($lines.Length)" }
            if ($entryClaim -ne $fakeEntryCount) { Add-Failure "${where}: entry_count=$entryClaim != actual $fakeEntryCount" }
            if ($returnClaim -ne $fakeReturnCount) { Add-Failure "${where}: return_count=$returnClaim != actual $fakeReturnCount" }
            if ($activeStop -ne $fakeActive.Count) { Add-Failure "${where}: active_at_stop=$activeStop != actual open pairs $($fakeActive.Count)" }
            if ($activeStop -ne 0) { Add-Failure "${where}: active_at_stop=$activeStop (clean fake footer requires 0; producer leaks faulted activations)" }
            if ($srcClaim -ne 0) { Add-Failure "${where}: footer source_active=$srcClaim (fake footer writes literal 0)" }
        }
        $footerMaxNesting = [long]0
        if (-not (Test-Int64 (Get-Field $obj 'max_nesting') ([ref]$footerMaxNesting) 0 $script:MaxSafeInt)) {
            Add-Failure "${where}: footer max_nesting must be a non-negative integer"
        }
        elseif ($footerMaxNesting -ne $fakeMaxNesting) {
            Add-Failure "${where}: footer max_nesting=$footerMaxNesting != actual $fakeMaxNesting"
        }
        $retained = Get-Field $obj 'retained'
        if ($retained -isnot [bool] -or $retained) { Add-Failure "${where}: footer retained must be false for a clean fake trace (true = permanently retained/faulted)" }
        $disarmed = Get-Field $obj 'source_disarmed'
        if ($disarmed -isnot [bool] -or -not $disarmed) { Add-Failure "${where}: footer source_disarmed must be true" }
        if ((Get-Field $obj 'terminal_state') -cne 'fenced_drained') { Add-Failure "${where}: clean fake footer terminal_state must be 'fenced_drained'" }
        $footerStopReason = Get-Field $obj 'stop_reason'
        if ($footerStopReason -isnot [string] -or $footerStopReason -cnotin $fakeCleanStopTokens) { Add-Failure "${where}: clean fake footer stop_reason must be stop_requested or observation_limit" }
        elseif ($fakeCloseSeen -and $footerStopReason -cne $fakeCloseReason) { Add-Failure "${where}: footer stop_reason '$footerStopReason' != admission_close reason '$fakeCloseReason' (fake producer retains the first stop reason)" }
        $failureReason = Get-Field $obj 'failure_reason'
        if ($failureReason -cne 'none') { Add-Failure "${where}: clean fake footer failure_reason must be 'none'" }
        $traceComplete = Get-Field $obj 'trace_complete'
        $expectedTraceComplete = $footerStopReason -ceq 'observation_limit' -and
            -not $retained -and $activeStop -eq 0 -and
            $entryClaim -eq $returnClaim -and $entryClaim -ge 2 -and
            $failureReason -ceq 'none' -and $footerMaxNesting -eq 1
        if ($traceComplete -isnot [bool] -or $traceComplete -ne $expectedTraceComplete) {
            Add-Failure "${where}: trace_complete does not match producer's observation_limit/pair/fault conditions (expected $expectedTraceComplete)"
        }
        continue
    }

    # entry / return
    if ($kind -eq 'entry') {
        $fakeEntryCount++
        Test-ExactFields $obj $fakeEntryFields $where | Out-Null
        if ((Get-Field $obj 'phase') -cne 'entry_before_original') {
            Add-Failure "${where}: entry phase must be exactly 'entry_before_original'"
        }
        if ($fakeCloseSeen) {
            Add-Failure "${where} (entry): new entry after admission_close (fake admission is closed; producer bypasses without recording)"
            continue
        }
        if ($fakeDisarmSeen) {
            Add-Failure "${where} (entry): new entry after source_disarm (fake source fenced)"
            continue
        }
        if ($fakeEntryCount -gt 4096) {
            Add-Failure "${where} (entry): entry count exceeds fake budget ceiling 4096 activations (T2Budget validate)"
        }
    }
    else {
        $fakeReturnCount++
        Test-ExactFields $obj $fakeReturnFields $where | Out-Null
        if ((Get-Field $obj 'phase') -cne 'return_after_original') {
            Add-Failure "${where}: return phase must be exactly 'return_after_original'"
        }
    }

    if ((Get-Field $obj 'original_sha256') -cne $fakePinnedSha) { Add-Failure "${where} (${kind}): original_sha256 must equal the pinned digest" }
    if ((Get-Field $obj 'mapped_original_sha256') -cne $fakePinnedSha) { Add-Failure "${where} (${kind}): mapped_original_sha256 must equal the pinned digest" }
    $pref = [uint64]0; $load = [uint64]0; $rva = [uint64]0; $tlva = [uint64]0
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'preferred_base') ([ref]$pref)) -or $pref -ne $fakePinnedPreferred) { Add-Failure "${where} (${kind}): preferred_base must be canonical 0x140000000" }
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'loaded_base') ([ref]$load)) -or $load -eq 0) { Add-Failure "${where} (${kind}): loaded_base missing, not canonical hex, or zero" }
    elseif ($fakeHeaderUsable -and $load -ne $fakeLoaded) { Add-Failure "${where} (${kind}): loaded_base does not match header" }
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'target_rva') ([ref]$rva)) -or $rva -ne $fakePinnedTargetRva) { Add-Failure "${where} (${kind}): target_rva must be canonical 0x3de1f10" }
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'target_loaded_va') ([ref]$tlva))) { Add-Failure "${where} (${kind}): target_loaded_va missing or not canonical hex" }
    elseif ($fakeHeaderUsable -and $tlva -ne $fakeTargetLoadedVa) { Add-Failure "${where} (${kind}): target_loaded_va does not match header loaded_base + target_rva" }

    $tlsIdx = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'title_tls_index') ([ref]$tlsIdx) 0 4294967294)) {
        Add-Failure "${where} (${kind}): title_tls_index must be a JSON number in 0..4294967294"
    }
    else {
        $expectedProv = if ($tlsIdx -eq 0) { 'saved_os_assigned_zero' } else { 'saved_os_assigned' }
        if ((Get-Field $obj 'title_tls_index_provenance') -cne $expectedProv) {
            Add-Failure "${where} (${kind}): title_tls_index_provenance must be exactly '$expectedProv' for title_tls_index=$tlsIdx"
        }
        elseif ($fakeTlsIndexOk -and $tlsIdx -ne $fakeTlsIndex) {
            Add-Failure "${where} (${kind}): title_tls_index $tlsIdx != header index $fakeTlsIndex"
        }
        elseif ($null -ne $fakeTlsProvenance -and (Get-Field $obj 'title_tls_index_provenance') -cne $fakeTlsProvenance) {
            Add-Failure "${where} (${kind}): title_tls_index_provenance does not match header provenance"
        }
    }
    if ((Get-Field $obj 'tls_block_selection') -cne 'saved_title_tls_index') { Add-Failure "${where} (${kind}): tls_block_selection must be exactly 'saved_title_tls_index'" }
    if ((Get-Field $obj 'tid_provenance') -cne 'synthetic_fixture') { Add-Failure "${where} (${kind}): tid_provenance must be exactly 'synthetic_fixture'" }

    $tid = [long]0
    $tidOk = Test-Int64 (Get-Field $obj 'tid') ([ref]$tid) 1 4294967295
    if (-not $tidOk) { Add-Failure "${where} (${kind}): tid must be a JSON number in 1..4294967295 (T2FakeTid rejects 0)" }

    $perTid = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'per_tid_seq') ([ref]$perTid) 1 $script:MaxSafeInt)) {
        Add-Failure "${where} (${kind}): per_tid_seq must be a positive integer"
    }
    elseif ($tidOk) {
        $expectedPerTid = 1
        if ($fakeNextPerTid.ContainsKey($tid)) { $expectedPerTid = [long]$fakeNextPerTid[$tid] }
        else {
            $fakeNextPerTid[$tid] = [long]1
            if ($fakeNextPerTid.Count -gt $script:MaxDistinctTids -and -not $fakeTidOverflowReported) {
                Add-Failure "${where} (${kind}): distinct TID count exceeds fake budget ceiling $($script:MaxDistinctTids) tracked threads"
                $fakeTidOverflowReported = $true
            }
        }
        if ($perTid -ne $expectedPerTid) {
            Add-Failure "${where} (${kind}): per_tid_seq $perTid breaks per-TID contiguity for tid $tid (expected $expectedPerTid)"
        }
        $fakeNextPerTid[$tid] = $perTid + 1
    }

    $act = [long]0
    $actOk = Test-Int64 (Get-Field $obj 'activation_id') ([ref]$act) 1 $script:MaxSafeInt
    if (-not $actOk) { Add-Failure "${where} (${kind}): activation_id must be a positive integer" }
    elseif ($kind -eq 'entry') {
        if ($act -ne $fakeNextActivation) {
            Add-Failure "${where} (entry): activation_id $act breaks fake-producer sequence (expected $fakeNextActivation; ids are entries+1)"
        }
        $fakeNextActivation = $act + 1
    }

    $nest = [long]0
    if (-not (Test-Int64 (Get-Field $obj 'nesting') ([ref]$nest) 0 $script:MaxSafeInt) -or $nest -ne 1) {
        Add-Failure "${where} (${kind}): nesting must be exactly 1 in fake schema (producer records only nesting==1 edges; other depths close with nested_entry)"
    }
    else { $fakeMaxNesting = [Math]::Max($fakeMaxNesting, [long]$nest) }

    $block = [uint64]0; $f1470 = [uint64]0; $f1478 = [uint64]0; $logBefore = [uint64]0; $logAfter = [uint64]0
    $blockOk = Test-CanonicalHexU64 (Get-Field $obj 'tls_block_addr') ([ref]$block)
    if (-not $blockOk -or $block -eq 0) { Add-Failure "${where} (${kind}): tls_block_addr missing, not canonical hex, or zero (fake sampler requires a nonzero fixture block)" }
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'tls_plus_1470') ([ref]$f1470))) { Add-Failure "${where} (${kind}): tls_plus_1470 missing or not canonical hex" }
    $f1478Ok = Test-CanonicalHexU64 (Get-Field $obj 'tls_plus_1478') ([ref]$f1478)
    if (-not $f1478Ok) { Add-Failure "${where} (${kind}): tls_plus_1478 missing or not canonical hex" }
    $beforeOk = Test-CanonicalHexU64 (Get-Field $obj 'logger_tls_1478_before_hook') ([ref]$logBefore)
    $afterOk = Test-CanonicalHexU64 (Get-Field $obj 'logger_tls_1478_after_restore') ([ref]$logAfter)
    if (-not $beforeOk) { Add-Failure "${where} (${kind}): logger_tls_1478_before_hook missing or not canonical hex" }
    if (-not $afterOk) { Add-Failure "${where} (${kind}): logger_tls_1478_after_restore missing or not canonical hex" }
    if ($beforeOk -and $afterOk -and $logBefore -ne $logAfter) {
        Add-Failure "${where} (${kind}): logger before/after TLS claim mismatch (fake sampler emits equal before/after on recorded edges)"
    }
    if ($f1478Ok -and $beforeOk -and $f1478 -ne $logBefore) {
        Add-Failure "${where} (${kind}): tls_plus_1478 != logger_tls_1478_before_hook (fake sampler emits the same sampled value for both logger claims)"
    }
    $claimed = Get-Field $obj 'instrumentation_restoration_claimed'
    if ($claimed -isnot [bool] -or -not $claimed) { Add-Failure "${where} (${kind}): instrumentation_restoration_claimed must be true" }
    if ((Get-Field $obj 'instrumentation_restoration_scope') -cne 'synthetic_probe_only') { Add-Failure "${where} (${kind}): instrumentation_restoration_scope must be 'synthetic_probe_only'" }

    $regRax = [uint64]0
    if (-not (Test-CanonicalHexU64 (Get-Field $obj 'register_rax') ([ref]$regRax))) { Add-Failure "${where} (${kind}): register_rax missing or not canonical hex" }
    if ($kind -eq 'entry') {
        foreach ($regName in @('register_rcx','register_rdx','register_r8','register_r9','stack_28','stack_30_low')) {
            $tmpReg = [uint64]0
            if (-not (Test-CanonicalHexU64 (Get-Field $obj $regName) ([ref]$tmpReg))) {
                Add-Failure "${where} (entry): $regName missing or not canonical hex"
            }
            elseif ($regName -ceq 'stack_30_low' -and $tmpReg -gt [uint32]::MaxValue) {
                Add-Failure "${where} (entry): stack_30_low exceeds 0xffffffff (fake producer field is u32)"
            }
        }
    }
    else {
        $retVal = [uint64]0
        if (-not (Test-CanonicalHexU64 (Get-Field $obj 'return_value') ([ref]$retVal))) {
            Add-Failure "${where} (return): return_value missing or not canonical hex"
        }
        elseif ($retVal -ne $regRax) {
            Add-Failure "${where} (return): return_value != register_rax (fake producer formats the same return value into both)"
        }
    }
    # Deliberately no entry-vs-return equality for tls_plus_1470/tls_plus_1478 or
    # logger claim values: the fake original may change fixture TLS between edges.

    if ($tidOk -and $blockOk -and $block -ne 0) {
        if ($fakeBlockByTid.ContainsKey($tid)) {
            if ([uint64]$fakeBlockByTid[$tid] -ne $block) {
                Add-Failure "${where} (${kind}): tls_block_addr differs from earlier records for tid $tid (fixture block changed; producer closes tls_block_changed)"
            }
        }
        else { $fakeBlockByTid[$tid] = $block }
    }

    if ($kind -eq 'entry') {
        if (-not ($tidOk -and $actOk)) { continue }
        $tidActive = 0
        if ($fakeActiveByTid.ContainsKey($tid)) { $tidActive = [int]$fakeActiveByTid[$tid] }
        if ($tidActive -gt 0) {
            Add-Failure "${where}: nested entry on tid $tid (activation $act while an earlier activation is still open on this TID)"
        }
        if ($fakeActive.ContainsKey($act)) {
            Add-Failure "${where}: duplicate activation_id $act"
            continue
        }
        if ($fakeActive.Count -ge $script:MaxActivePairs) {
            Add-Failure "${where}: active pair map exceeds bound $($script:MaxActivePairs)"
            continue
        }
        $fakeActive[$act] = @{ Tid = $tid; Block = $block }
        $fakeActiveByTid[$tid] = $tidActive + 1
    }
    else {
        if (-not ($tidOk -and $actOk)) { continue }
        if (-not $fakeActive.ContainsKey($act)) {
            Add-Failure "${where}: return for activation $act has no matching active entry (unmatched/duplicate return)"
            continue
        }
        $open = $fakeActive[$act]
        $matched = $true
        if ([long]$open.Tid -ne $tid) {
            Add-Failure "${where}: return activation $act tid $tid != entry tid $($open.Tid)"
            $matched = $false
        }
        if ($blockOk -and ([uint64]$open.Block) -ne $block) {
            Add-Failure "${where}: return activation $act tls_block_addr differs from its entry"
            $matched = $false
        }
        $fakeActive.Remove($act)
        $openTid = [long]$open.Tid
        if ($fakeActiveByTid.ContainsKey($openTid)) {
            $remaining = [int]$fakeActiveByTid[$openTid] - 1
            if ($remaining -le 0) { $fakeActiveByTid.Remove($openTid) } else { $fakeActiveByTid[$openTid] = $remaining }
        }
        if ($matched) { $fakeCleanPairCount++ }
    }
}
} else {
    # Unknown evidence kind: detection/expected-mismatch failures already recorded.
    # No per-record schema is applied; the verdict below fails closed.
}

Write-Output "Log: $LogPath"
Write-Output "Records: $($lines.Length) Bytes: $fileBytes"
if ($effectiveKind -eq 'fake') {
    Write-Output 'EVIDENCE_KIND=SYNTHETIC_FAKE'
    Print-FakeWarnings
}
elseif ($effectiveKind -eq 'live') {
    Write-Output 'EVIDENCE_KIND=LIVE_PROPOSED'
    Print-Warnings
}
else {
    Write-Output 'EVIDENCE_KIND=UNKNOWN'
    Print-Warnings
}

if ($effectiveKind -eq 'fake') {
    if (-not $fakeHeaderSeen) { Add-Failure 'missing header record' }
    if (-not $fakeFooterSeen) { Add-Failure 'missing footer record (no finite stop)' }
    if (-not $fakeCloseSeen) { Add-Failure 'missing admission_close record' }
    if (-not $fakeDisarmSeen) { Add-Failure 'missing source_disarm record' }
    if ($fakeActive.Count -ne 0) { Add-Failure "$($fakeActive.Count) entr(ies) never returned (unmatched/incomplete entry)" }
    if ($fakeCleanPairCount -lt 1) { Add-Failure "clean pairs $fakeCleanPairCount < 1 (at least 1 required for a clean fake trace)" }
    if (-not ($fakeEntryCount -eq $fakeReturnCount -and $fakeReturnCount -eq $fakeCleanPairCount)) {
        Add-Failure "fake counts differ: entries=$fakeEntryCount returns=$fakeReturnCount clean=$fakeCleanPairCount (clean trace requires equality)"
    }
    if ($fakeHeaderSeen -and $fakeCapacityRecords -gt 0 -and $lines.Length -gt $fakeCapacityRecords) {
        Add-Failure "record count $($lines.Length) exceeds header capacity_records $fakeCapacityRecords"
    }
    if ($fakeHeaderSeen -and $fakeCapacityBytes -gt 0 -and $fileBytes -gt $fakeCapacityBytes) {
        Add-Failure "file bytes $fileBytes exceeds header capacity_bytes $fakeCapacityBytes (fake producer byte budget; export is LF-terminated lines)"
    }
}
elseif ($effectiveKind -eq 'live') {
    if (-not $headerSeen) { Add-Failure 'missing header record' }
    if (-not $footerSeen) { Add-Failure 'missing footer record (no finite stop)' }
    if (-not $disarmSeen) { Add-Failure 'missing source_disarm record' }
    if ($active.Count -ne 0) { Add-Failure "$($active.Count) entr(ies) never returned (unmatched entry)" }
    if ($cleanPairCount -lt 2) { Add-Failure "clean pairs $cleanPairCount < 2 (at least 2 required)" }
    if ($headerSeen -and $headerCapacity -gt 0 -and $lines.Length -gt $headerCapacity) {
        Add-Failure "record count $($lines.Length) exceeds header capacity_records $headerCapacity"
    }
}

if ($failures.Count -eq 0) {
    if ($effectiveKind -eq 'fake') {
        Write-Output 'SYNTHETIC_RECORDS_CONSISTENT'
        Print-Gates
        Write-Output 'Result: synthetic fake record consistency only (sentinel-title-tick-t2-fake/1, T2FakeWrapper fixture). This is NOT live evidence, NOT a production logger result, and NOT a T2/T3/T4 pass.'
        exit 0
    }
    Write-Output 'RECORDS_CONSISTENT'
    Print-Gates
    Write-Output 'Result: offline record consistency only. This is not a logger, harness, callback, live-context, or T2/T3/T4 pass.'
    exit 0
}

if ($effectiveKind -eq 'fake') { Write-Output 'SYNTHETIC_RECORDS_INCONSISTENT' } else { Write-Output 'RECORDS_INCONSISTENT' }
foreach ($f in $failures) { Write-Output "FAIL: $f" }
Print-Gates
Write-Output 'Result: FAIL (fail-closed; incomplete or inconsistent records prove nothing)'
exit 1
