#![allow(unsafe_code)]

use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use super::transaction::{
    Cells, Result, Runtime, SpawnHitBudget, TaskCompletion, Transaction, validate_offset_request,
    validate_request,
};
use super::{
    MAX_SPAWN_RECEIPTS, SPAWN_CAPACITY, SPAWN_SLOT_COUNT, SpawnEvidence, SpawnFailure, SpawnKind,
    SpawnObservation, SpawnReceipt, SpawnTicket, SpawnHitTrace,
};
use crate::native_fault::{SpawnTaskHelpers, spawn_task_helpers, vise_program, vise_read};
use crate::native_observer::script_probe::SpawnHit;
use crate::resident_sample::{self, Sample, read_collector_field, read_exact};
use crate::vise_native::{self, Handle, Native, invoke_spawn};
use crate::vise_object::{ScriptOwner, read_at};
use crate::world_source::ViseCallClaim;
use sentinel_plugin_abi::WorldStatusV1;
use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEMORY_BASIC_INFORMATION, VirtualQuery,
};

const TYPE_RANGE_BYTES: usize = 24;
const MAX_TYPE_RANGES: usize = 64;
const TASK_RECORD_BYTES: usize = 0x88;
const RECORDS_PER_SCAN: usize = 64;
const MAX_SCAN_STEPS: u16 = 1024;
const MAX_STRONG_HANDLES: usize = 65_536;
const MIN_HIT_INTERVAL: Duration = Duration::from_millis(5);
const ARENA2_COLLECTOR_RVA: usize = 0x0ABC_3C30;
const ARENA2_STATE_RVA: usize = 0x0ABC_3C48;
const TLS_ARENA_OFFSET: usize = 0x1458;
const TLS_COLLECTOR_OFFSET: usize = 0x1470;
const ARENA_LOCK_OFFSET: usize = 0x88;
const SWITCH_COLLECTOR_FIELD: usize = 0x3988;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Arena2Collector {
    address: usize,
    state: usize,
}

#[derive(Clone, Copy)]
struct ScriptBinding {
    owner: ScriptOwner,
    arena: Arena2Collector,
}

impl ScriptBinding {
    fn admit_hit(
        previous: &mut Option<Self>,
        owner: Option<ScriptOwner>,
        qualify: impl FnOnce(ScriptOwner, Option<Arena2Collector>) -> Result<Option<Arena2Collector>>,
    ) -> Result<Option<Self>> {
        let Some(owner) = owner else { return Ok(None) };
        if let Some(previous) = previous {
            if !previous.owner.same_script(owner) {
                return Ok(None);
            }
            if previous.owner.collector != owner.collector {
                return Err(SpawnFailure::CollectorMismatch);
            }
        }
        // An unavailable arena sample is not evidence that the binding changed.
        let Some(arena) = qualify(owner, previous.map(|binding| binding.arena))? else {
            return Ok(None);
        };
        if previous.is_some_and(|previous| previous.arena != arena) {
            return Err(SpawnFailure::CollectorMismatch);
        }
        let binding = Self { owner, arena };
        *previous = Some(binding);
        Ok(Some(binding))
    }
}

fn owned_tls_sample(hit: &SpawnHit<'_>) -> Option<Sample> {
    let observed = hit.observation();
    let current = resident_sample::sample(observed.tls_index)?;
    if (current.block, current.plus_1470, current.plus_1478)
        != (observed.tls_block, observed.tls_owner, observed.tls_context)
    {
        return None;
    }
    let initialized_at = (current.block as usize).checked_add(8)?;
    let mut initialized = [0];
    (read_exact(initialized_at, &mut initialized) && initialized[0] == 1).then_some(current)
}

fn current_owner(hit: &SpawnHit<'_>) -> Option<ScriptOwner> {
    checked_owner(hit, &mut None).ok()
}

fn checked_owner(hit: &SpawnHit<'_>, sample: &mut Option<(u32, u32)>) -> std::result::Result<ScriptOwner, &'static str> {
    let tls = owned_tls_sample(hit).ok_or("tls_before")?;
    let o = hit.observation();
    let owner = ScriptOwner::inspect(o.thread(), o.tls_block, o.tls_context as usize, o.tls_owner as usize, sample)?;
    if hit.worker.is_some_and(|expected| expected != owner) || !hit.still_current() { return Err("changed"); }
    let after = owned_tls_sample(hit).ok_or("tls_after")?;
    (after == tls).then_some(owner).ok_or("tls_changed")
}

fn qualified_collector(
    hit: &SpawnHit<'_>,
    owner: ScriptOwner,
    previous: Option<Arena2Collector>,
) -> Result<Option<Arena2Collector>> {
    let Some(tls) = owned_tls_sample(hit) else { return Ok(None) };
    let base = hit.loaded_base();
    let size = hit.image_size();
    if !mapped_image_word(base, size, ARENA2_COLLECTOR_RVA)
        || !mapped_image_word(base, size, ARENA2_STATE_RVA)
    {
        return Ok(None);
    }
    let result = read_arena2_collector(base, size, tls.block as usize, owner.collector, previous,
        read_exact, read_collector_field);
    if owned_tls_sample(hit) == Some(tls) {
        result
    } else {
        Ok(None)
    }
}

pub(crate) fn inspect_dispatch(base: usize, size: usize, index: u32, owner: ScriptOwner, payload: usize) -> &'static str {
    if !mapped_image_word(base, size, ARENA2_COLLECTOR_RVA)
        || !mapped_image_word(base, size, ARENA2_STATE_RVA) { return "mapping"; }
    let Some(tls) = resident_sample::sample(index) else { return "tls" };
    if !matches!(read_arena2_collector(base, size, tls.block as usize, owner.collector, None,
        read_exact, read_collector_field), Ok(Some(_))) {
        return "collector";
    }
    // The existing bounded reader follows the pinned getter's fields without invoking it.
    let Some(program) = (unsafe { vise_program(base, size, owner.context, Some(index)) }) else { return "program" };
    if program != payload { return "payload"; }
    if ProgramTypes::read(program).is_none() { return "types"; }
    if !collector_has_free_slot(owner.collector, 0x1588) || !collector_has_free_slot(owner.collector, 0x1608) { return "capacity"; }
    if spawn_task_helpers(base, size, index).is_none() { return "helpers"; }
    "ready"
}

fn image_word_address(base: usize, size: usize, rva: usize) -> Option<usize> {
    base.checked_add(size)?;
    if base < 0x1_0000 || rva.checked_add(8)? > size {
        return None;
    }
    base.checked_add(rva).filter(|address| address % 8 == 0)
}

fn mapped_image_word(base: usize, size: usize, rva: usize) -> bool {
    let Some(address) = image_word_address(base, size, rva) else { return false };
    let mut region = MEMORY_BASIC_INFORMATION::default();
    let length = size_of::<MEMORY_BASIC_INFORMATION>();
    // SAFETY: VirtualQuery fills only the local region record.
    let copied = unsafe { VirtualQuery(address as *const _, &mut region, length) };
    let start = region.BaseAddress as usize;
    copied == length
        && region.State == MEM_COMMIT
        && region.Type == MEM_IMAGE
        && region.AllocationBase as usize == base
        && start <= address
        && start.checked_add(region.RegionSize).is_some_and(|end| address + 8 <= end)
}

fn read_arena2_collector(
    base: usize,
    size: usize,
    tls_block: usize,
    tls_collector: usize,
    previous: Option<Arena2Collector>,
    mut read: impl FnMut(usize, &mut [u8]) -> bool,
    mut read_field: impl FnMut(usize, &mut [u8]) -> bool,
) -> Result<Option<Arena2Collector>> {
    if tls_block < 0x1_0000 || tls_block % 8 != 0 || tls_collector < 0x1_0000 || tls_collector % 8 != 0 {
        return Ok(None);
    }
    let Some(tls_arena) = tls_block.checked_add(TLS_ARENA_OFFSET) else { return Ok(None) };
    let Some(tls_word) = tls_block.checked_add(TLS_COLLECTOR_OFFSET) else { return Ok(None) };
    let Some(collector_cell) = image_word_address(base, size, ARENA2_COLLECTOR_RVA) else { return Ok(None) };
    let Some(state_cell) = image_word_address(base, size, ARENA2_STATE_RVA) else { return Ok(None) };
    let sample = |read: &mut _| {
        let selector = u32::from_le_bytes(read_value(read, tls_arena)?);
        let collector = usize::from_le_bytes(read_value(read, tls_word)?);
        let address = usize::from_le_bytes(read_value(read, collector_cell)?);
        let state = usize::from_le_bytes(read_value(read, state_cell)?);
        Some((selector, collector, address, state))
    };
    let Some(before @ (2, collector, address, state)) = sample(&mut read) else { return Ok(None) };
    if sample(&mut read) != Some(before)
        || collector != tls_collector
        || address < 0x1_0000
        || address % 8 != 0
        || state < 0x1_0000
        || state % 8 != 0
    {
        return Ok(None);
    }
    let arena = Arena2Collector { address, state };
    if previous.is_some_and(|previous| previous != arena) {
        return Err(SpawnFailure::CollectorMismatch);
    }
    if address != tls_collector {
        return Ok(None);
    }
    // The switch reads the collector field. Unpin takes the arena-state lock.
    let Some(switch_collector) = arena.address.checked_add(SWITCH_COLLECTOR_FIELD) else { return Ok(None) };
    let Some(arena_lock) = arena.state.checked_add(ARENA_LOCK_OFFSET) else { return Ok(None) };
    if read_value::<4>(&mut read_field, switch_collector).is_none()
        || read_value::<32>(&mut read_field, arena_lock).is_none()
    {
        return Ok(None);
    }
    Ok((sample(&mut read) == Some(before)).then_some(arena))
}

fn read_value<const N: usize>(
    read: &mut impl FnMut(usize, &mut [u8]) -> bool,
    address: usize,
) -> Option<[u8; N]> {
    address.checked_add(N)?;
    let mut bytes = [0; N];
    read(address, &mut bytes).then_some(bytes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProgramTypes {
    program: usize,
    table: usize,
    count: usize,
}

impl ProgramTypes {
    fn read(program: usize) -> Option<Self> {
        let fields = read_at::<12>(program, 0x144)?;
        let count = u32_at(&fields, 0) as usize;
        let table = u64_at(&fields, 4) as usize;
        if !(1..=MAX_TYPE_RANGES).contains(&count) || table < 0x10000 {
            return None;
        }
        Some(Self {
            program,
            table,
            count,
        })
    }

    fn range(self, index: usize) -> Option<TypeRange> {
        if index >= self.count {
            return None;
        }
        let bytes = read_at::<TYPE_RANGE_BYTES>(self.table, index.checked_mul(TYPE_RANGE_BYTES)?)?;
        let module = u64_at(&bytes, 0) as usize;
        let first = u32_at(&bytes, 16);
        let end = u32_at(&bytes, 20);
        if end <= first || end - first > 200_000 {
            return None;
        }
        Some(TypeRange {
            records: read_pointer(module, 0x30)?,
            first,
            end,
        })
    }
}

#[derive(Clone, Copy)]
struct TypeRange {
    records: usize,
    first: u32,
    end: u32,
}

#[derive(Clone, Copy)]
struct TaskToken {
    value: u32,
    range_index: usize,
    record_address: usize,
    type_hash: u64,
}

impl TaskToken {
    fn still_matches(self, types: ProgramTypes) -> Option<()> {
        // The allocator selects the first range whose end exceeds the token.
        let (mut start, mut end) = (0, types.count);
        while start < end {
            let mid = start + (end - start) / 2;
            if self.value < types.range(mid)?.end {
                end = mid;
            } else {
                start = mid + 1;
            }
        }
        let range = types.range(start)?;
        if start != self.range_index || !(range.first..range.end).contains(&self.value) {
            return None;
        }

        let offset = (self.value - range.first) as usize * TASK_RECORD_BYTES;
        let record = read_at::<TASK_RECORD_BYTES>(self.record_address, 0)?;
        // Bit 31 selects indirect descriptor resolution.
        (range.records.checked_add(offset) == Some(self.record_address)
            && u64_at(&record, 0x10) == self.type_hash
            && u32_at(&record, 0x6c) & (1 << 31) == 0)
            .then_some(())
    }
}

#[derive(Default)]
struct TokenScan {
    types: Option<ProgramTypes>,
    range_index: usize,
    record_index: usize,
    previous_end: u32,
    steps: u16,
    finished: bool,
}

impl TokenScan {
    fn step(&mut self, types: ProgramTypes, type_hash: u64) -> Result<Option<TaskToken>> {
        if self.types.is_none() {
            self.types = Some(types);
        }
        if self.types != Some(types) {
            return Err(SpawnFailure::TaskProgramUnavailable);
        }
        if self.finished {
            return Err(SpawnFailure::TaskTokenUnavailable);
        }
        if self.steps >= MAX_SCAN_STEPS {
            return Err(SpawnFailure::TaskTokenUnavailable);
        }
        self.steps += 1;
        let range = types
            .range(self.range_index)
            .filter(|range| range.first >= self.previous_end)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let count = (range.end - range.first) as usize;
        let remaining = count
            .checked_sub(self.record_index)
            .filter(|count| *count > 0)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let batch_count = RECORDS_PER_SCAN.min(remaining);
        let offset = self
            .record_index
            .checked_mul(TASK_RECORD_BYTES)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let address = range
            .records
            .checked_add(offset)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let mut bytes = [0u8; RECORDS_PER_SCAN * TASK_RECORD_BYTES];
        let batch = &mut bytes[..batch_count * TASK_RECORD_BYTES];
        if !unsafe { vise_read(address, batch) } {
            return Err(SpawnFailure::TaskProgramUnavailable);
        }
        for (index, record) in batch.chunks_exact(TASK_RECORD_BYTES).enumerate() {
            if u64_at(record, 0x10) == type_hash && u32_at(record, 0x6c) & (1 << 31) == 0 {
                let value = range.first + (self.record_index + index) as u32;
                if value != 0 && value <= i32::MAX as u32 {
                    return Ok(Some(TaskToken {
                        value,
                        range_index: self.range_index,
                        record_address: address + index * TASK_RECORD_BYTES,
                        type_hash,
                    }));
                }
            }
        }
        self.record_index += batch_count;
        if self.record_index == count {
            self.previous_end = range.end;
            self.range_index += 1;
            self.record_index = 0;
            if self.range_index == types.count {
                self.finished = true;
            }
        }
        Ok(None)
    }
}

struct Slot {
    counts: super::CallbackCounts,
    counts_dirty: bool,
    transaction: Option<Transaction>,
    binding: Option<ScriptBinding>,
    last_hit: Option<Instant>,
    scan: TokenScan,
    token: Option<TaskToken>,
    released: bool,
    exported: Option<SpawnReceipt>,
}

impl Slot {
    fn empty() -> Self {
        Self {
            counts: Default::default(),
            counts_dirty: false,
            transaction: None,
            binding: None,
            last_hit: None,
            scan: TokenScan::default(),
            token: None,
            released: false,
            exported: None,
        }
    }

    fn reclaim_if_exported(&mut self) {
        if self.released
            && self.transaction.as_ref().is_some_and(|tx| {
                !tx.is_relative()
                    && tx.release_status() == WorldStatusV1::Ok
                    && self.exported == Some(tx.receipt)
            })
        {
            *self = Self::empty();
        }
    }
}

struct QueueState {
    previous_qpc: Option<(u64, u64)>,
    trace_index: u64,
    traces: super::SpawnTraces,
    previous_arrival: Option<Instant>,
    slots: [Slot; SPAWN_SLOT_COUNT],
    next_ticket: u64,
    next_slot: usize,
    retirement_resolved: bool,
}

impl QueueState {
    fn record_trace(&mut self, trace: SpawnHitTrace, important: bool) -> bool {
        let limit = if important { super::TRACE_CAPACITY } else { super::TRACE_CAPACITY - 16 };
        if let Some(entry) = self.traces[..limit].iter_mut().find(|entry| entry.is_none()) {
            *entry = Some(trace);
            return true;
        }
        false
    }

    fn finish_trace(&mut self, trace: SpawnHitTrace, important: bool, pending: u32, expired: u32) {
        let retained = self.record_trace(trace, important);
        for (index, slot) in self.slots.iter_mut().enumerate() {
            if pending & (1 << index) == 0 { continue; }
            let ticket = slot.transaction.as_ref().unwrap().receipt.ticket.get();
            slot.counts_dirty = true;
            let c = &mut slot.counts;
            if c.arrivals == u32::MAX {
                c.overflow = true;
                continue;
            }
            c.arrivals += 1;
            c.omitted += u32::from(!retained);
            c.stalled += u32::from(trace.stalled);
            // Owner and collector results describe the shared callback. Selection is ticket-specific.
            if expired & (1 << index) != 0 {
                c.expired += 1;
            } else if ticket == trace.ticket || ticket == trace.paired_ticket {
                c.selected += 1;
            } else if trace.owner_failure == Some("thread_state") {
                match trace.thread_sample.map(|(word, _)| word as u8) {
                    Some(5) => c.state5 += 1,
                    Some(6) => c.state6 += 1,
                    _ => c.state_other += 1,
                }
            } else if trace.owner_failure.is_some() {
                c.owner_other += 1;
            } else if trace.collector_ready == Some(false) {
                c.collector += 1;
            } else {
                c.skipped += 1;
            }
        }
    }

    // Observe all hits, including idle ones. Slot rotation and the time a ticket
    // spends waiting for its script are not evidence of a title stall.
    fn observe_arrival(&mut self, now: Instant) -> Option<SpawnFailure> {
        let gap = now.saturating_duration_since(self.previous_arrival.replace(now)?);
        (gap >= Duration::from_millis(500)).then(|| SpawnFailure::StalledHit {
            elapsed_us: gap.as_micros().min(u64::MAX.into()) as u64,
        })
    }

    fn resolve_retirement(&mut self) {
        if self.retirement_resolved {
            return;
        }
        let now = Instant::now();
        for tx in self.slots.iter_mut().filter_map(|slot| slot.transaction.as_mut()) {
            tx.stop(SpawnFailure::LaneRetired, now);
        }
        self.retirement_resolved = true;
    }

    fn find(&mut self, ticket: SpawnTicket) -> std::result::Result<&mut Slot, WorldStatusV1> {
        if ticket.get() == 0 {
            return Err(WorldStatusV1::InvalidArgument);
        }
        self.slots
            .iter_mut()
            .find(|slot| slot.transaction.as_ref().is_some_and(|tx| tx.receipt.ticket == ticket))
            .ok_or(WorldStatusV1::NotFound)
    }

    fn advance_hit(
        &mut self,
        hit_context: u64,
        now: Instant,
        stalled: bool,
        owner: impl FnOnce() -> Option<ScriptOwner>,
        qualify: impl FnOnce(ScriptOwner, Option<Arena2Collector>) -> Result<Option<Arena2Collector>>,
        advance: impl FnOnce(&mut Slot, ScriptBinding) -> Result<()>,
    ) -> Option<Result<()>> {
        let mut eligible = (0..SPAWN_SLOT_COUNT)
            .map(|offset| (self.next_slot + offset) % SPAWN_SLOT_COUNT)
            .filter(|&index| {
                let slot = &self.slots[index];
                slot.transaction.as_ref().is_some_and(Transaction::pending)
                    // An untouched request has no script state to invalidate. Keep its
                    // original deadline and wait for a timely hit before binding it.
                    && !(stalled && slot.binding.is_none() && slot.last_hit.is_none()
                        && slot.transaction.as_ref().is_some_and(Transaction::first_request))
                    && slot.binding.is_none_or(|binding| binding.owner.context as u64 == hit_context)
                    && slot.last_hit.is_none_or(|last| now.saturating_duration_since(last) >= MIN_HIT_INTERVAL)
            })
            .peekable();
        eligible.peek()?;
        let owner = owner()?;
        // Prefer the least recently advanced eligible slot so alternating
        // hits for a different script cannot reset this script's turn.
        let index = eligible
            .filter(|&index| self.slots[index].binding.is_none_or(|binding| binding.owner.same_script(owner)))
            .min_by_key(|&index| self.slots[index].last_hit)?;
        let slot = &mut self.slots[index];
        match ScriptBinding::admit_hit(&mut slot.binding, Some(owner), qualify) {
            Ok(Some(binding)) => {
                slot.last_hit = Some(now);
                self.next_slot = (index + 1) % SPAWN_SLOT_COUNT;
                Some(advance(slot, binding))
            }
            Ok(None) => None,
            Err(error) => {
                slot.transaction.as_mut().unwrap().stop(error, now);
                Some(Err(error))
            }
        }
    }
}

/// Preallocated request storage shared by the off-VEH world callback and the
/// owned-hit producer. A short atomic claim protects all slot mutation; a busy
/// call refuses immediately rather than spinning in the exception path.
pub(crate) struct SpawnQueue {
    busy: AtomicBool,
    retired: AtomicBool,
    state: UnsafeCell<QueueState>,
}

// SAFETY: only the successful claimant accesses `state`, through QueueClaim.
unsafe impl Sync for SpawnQueue {}

struct QueueClaim<'a>(&'a SpawnQueue);

impl Deref for QueueClaim<'_> {
    type Target = QueueState;

    fn deref(&self) -> &QueueState {
        // SAFETY: this guard owns the queue until it is dropped.
        unsafe { &*self.0.state.get() }
    }
}

impl DerefMut for QueueClaim<'_> {
    fn deref_mut(&mut self) -> &mut QueueState {
        // SAFETY: a mutable borrow of the sole guard excludes other borrows.
        unsafe { &mut *self.0.state.get() }
    }
}

impl Drop for QueueClaim<'_> {
    fn drop(&mut self) {
        if self.0.retired() {
            self.resolve_retirement();
        }
        self.0.busy.store(false, Ordering::Release);
    }
}

impl SpawnQueue {
    pub(crate) fn new() -> Self {
        Self {
            busy: AtomicBool::new(false),
            retired: AtomicBool::new(false),
            state: UnsafeCell::new(QueueState {
                previous_qpc: None,
                trace_index: 0,
                traces: [None; super::TRACE_CAPACITY],
                previous_arrival: None,
                slots: std::array::from_fn(|_| Slot::empty()),
                next_ticket: 1,
                next_slot: 0,
                retirement_resolved: false,
            }),
        }
    }

    fn claim(&self) -> Option<QueueClaim<'_>> {
        self.busy
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .ok()?;
        let mut claim = QueueClaim(self);
        if self.retired() {
            claim.resolve_retirement();
        }
        Some(claim)
    }

    pub(crate) fn submit_at(
        &self,
        kind: SpawnKind,
        model: u64,
        position: [f32; 3],
        heading_radians: f32,
        timeout_ms: u32,
    ) -> std::result::Result<SpawnTicket, WorldStatusV1> {
        validate_request(model, position, heading_radians, timeout_ms)?;
        // Read the explicit one-shot probe setting off the title thread.
        let dx = std::env::var("SENTINEL_OWNED_PED_MOVE_DX").ok()
            .and_then(|v| v.parse::<f32>().ok())
            .filter(|x| kind == SpawnKind::Ped && (0.75..=2.).contains(&x.abs()));
        self.submit(false, |ticket, now| {
            let mut tx = Transaction::new(ticket, kind, model, position, heading_radians, timeout_ms, now);
            tx.move_dx = dx;
            tx
        })
    }

    pub(crate) fn submit_relative(
        &self,
        kind: SpawnKind,
        model: u64,
        offset: [f32; 3],
        timeout_ms: u32,
    ) -> std::result::Result<SpawnTicket, WorldStatusV1> {
        validate_offset_request(model, offset, timeout_ms)?;
        self.submit(true, |ticket, now| {
            Transaction::new_relative(ticket, kind, model, offset, timeout_ms, now)
        })
    }

    fn submit(
        &self,
        relative: bool,
        transaction: impl FnOnce(SpawnTicket, Instant) -> Transaction,
    ) -> std::result::Result<SpawnTicket, WorldStatusV1> {
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        if self.retired() {
            return Err(WorldStatusV1::Fault);
        }
        let now = Instant::now();
        let range = if relative {
            self.relative_admission(&mut state, now)?;
            SPAWN_CAPACITY..SPAWN_SLOT_COUNT
        } else {
            0..SPAWN_CAPACITY
        };
        let index = range
            .into_iter()
            .find(|&index| state.slots[index].transaction.is_none())
            .ok_or(WorldStatusV1::LimitExceeded)?;
        let ticket = SpawnTicket::from_raw(state.next_ticket);
        let next_ticket = state.next_ticket.checked_add(1).ok_or(WorldStatusV1::LimitExceeded)?;
        let transaction = transaction(ticket, now);
        // Commit admission at this check while holding the queue claim.
        if self.retired() {
            return Err(WorldStatusV1::Fault);
        }
        if !state.slots.iter().any(|slot| slot.transaction.as_ref().is_some_and(Transaction::pending)) {
            state.trace_index = 0;
        }
        state.slots[index].transaction = Some(transaction);
        state.next_ticket = next_ticket;
        Ok(ticket)
    }

    pub(crate) fn poll(
        &self,
        ticket: SpawnTicket,
    ) -> std::result::Result<(SpawnReceipt, bool), WorldStatusV1> {
        // Only a captured receipt can distinguish never-entered work from retained work.
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        let tx = state.find(ticket)?.transaction.as_mut().ok_or(WorldStatusV1::NotFound)?;
        self.observe(tx, Instant::now());
        Ok((tx.receipt, tx.pending()))
    }

    pub(crate) fn cancel_ped_before_entry(&self, ticket: SpawnTicket) -> std::result::Result<(), WorldStatusV1> {
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        let tx = state.find(ticket)?.transaction.as_mut().ok_or(WorldStatusV1::NotFound)?;
        if !tx.is_relative() || tx.receipt.kind != SpawnKind::Ped {
            return Err(WorldStatusV1::InvalidArgument);
        }
        // Check and stop under the same claim. A completed task may already have a
        // host-owned entity awaiting delivery, so never schedule a second delete.
        let now = Instant::now();
        self.observe(tx, now);
        if !tx.receipt.may_have_started && tx.receipt.status == WorldStatusV1::NotReady {
            tx.cancel(now);
        }
        Ok(())
    }

    pub(crate) fn cancel(&self, ticket: SpawnTicket) -> std::result::Result<SpawnReceipt, WorldStatusV1> {
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        let tx = state.find(ticket)?.transaction.as_mut().ok_or(WorldStatusV1::NotFound)?;
        let now = Instant::now();
        if self.retired() {
            tx.stop(SpawnFailure::LaneRetired, now);
        } else {
            tx.cancel(now);
        }
        Ok(tx.receipt)
    }

    pub(crate) fn request_delete(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        let Some(mut state) = self.claim() else { return WorldStatusV1::NotReady };
        let now = Instant::now();
        let relative_admission = self.relative_admission(&mut state, now);
        let slot = match state.find(ticket) {
            Ok(slot) => slot,
            Err(status) => return status,
        };
        let Some(tx) = slot.transaction.as_mut() else { return WorldStatusV1::NotFound };
        self.observe(tx, now);
        if self.retired() {
            tx.delete_result().unwrap_or(WorldStatusV1::Fault)
        } else if tx.is_relative() {
            tx.delete_result().unwrap_or_else(|| {
                relative_admission.map_or_else(|status| status, |()| tx.request_delete(now))
            })
        } else {
            tx.request_delete(now)
        }
    }

    pub(crate) fn request_delete_with_timeout(
        &self,
        ticket: SpawnTicket,
        timeout: Duration,
    ) -> std::result::Result<(), WorldStatusV1> {
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        let now = Instant::now();
        let relative_admission = self.relative_admission(&mut state, now);
        let tx = state.find(ticket)?.transaction.as_mut().ok_or(WorldStatusV1::NotFound)?;
        self.observe(tx, now);
        if tx.receipt.delete.is_some() {
            return Ok(());
        }
        if self.retired() {
            return Err(WorldStatusV1::Fault);
        }
        if tx.is_relative() {
            relative_admission?;
        }
        let status = tx.request_delete_with_timeout(now, timeout);
        tx.receipt.delete.map(|_| ()).ok_or(status)
    }

    pub(crate) fn release(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        let Some(mut state) = self.claim() else { return WorldStatusV1::NotReady };
        let issued = (1..state.next_ticket).contains(&ticket.get());
        let slot = match state.find(ticket) {
            Ok(slot) => slot,
            // A missing issued ticket already passed release and export.
            Err(WorldStatusV1::NotFound) if issued => return WorldStatusV1::Ok,
            Err(status) => return status,
        };
        let Some(tx) = slot.transaction.as_mut() else { return WorldStatusV1::NotFound };
        self.observe(tx, Instant::now());
        let status = tx.release_status();
        if status == WorldStatusV1::Ok {
            slot.released = true;
            slot.reclaim_if_exported();
        }
        status
    }

    pub(crate) fn take_traces(&self) -> Option<super::SpawnTraces> {
        let mut state = self.claim()?;
        state.traces[0]?;
        Some(std::mem::replace(&mut state.traces, [None; super::TRACE_CAPACITY]))
    }

    pub(crate) fn take_evidence(&self) -> Option<SpawnEvidence> {
        self.take_batch().map(|(receipts, _, _)| receipts)
    }

    pub(crate) fn take_batch(&self) -> Option<super::ObservationBatch> {
        let mut state = self.claim()?;
        let now = Instant::now();
        let mut records = std::array::from_fn(|_| None);
        let mut counts = [None; SPAWN_SLOT_COUNT];
        let receipts = std::array::from_fn(|index| {
            let slot = &mut state.slots[index];
            let tx = slot.transaction.as_mut()?;
            self.observe(tx, now);
            records[index] = tx.take_records(now);
            let receipt = tx.receipt;
            let silent_terminal = slot.counts.arrivals == 0 && slot.exported.is_none()
                && receipt.status != WorldStatusV1::NotReady;
            if std::mem::take(&mut slot.counts_dirty) || silent_terminal {
                counts[index] = Some((receipt.ticket.get(), slot.counts));
            }
            if receipt.status == WorldStatusV1::NotReady || slot.exported == Some(receipt) {
                return None;
            }
            slot.exported = Some(receipt);
            slot.reclaim_if_exported();
            Some(receipt)
        });
        Some((receipts, records, counts))
    }

    pub(crate) fn copy_receipts(&self) -> Option<[Option<SpawnReceipt>; MAX_SPAWN_RECEIPTS]> {
        let state = self.claim()?;
        Some(std::array::from_fn(|index| {
            state.slots[SPAWN_CAPACITY + index].transaction.as_ref().map(|tx| tx.receipt)
        }))
    }

    pub(crate) fn request_refresh(&self, ticket: SpawnTicket) -> WorldStatusV1 {
        let Some(mut state) = self.claim() else { return WorldStatusV1::NotReady };
        let tx = match state.find(ticket) {
            Ok(slot) => slot.transaction.as_mut().unwrap(),
            Err(status) => return status,
        };
        if self.retired() {
            return WorldStatusV1::Fault;
        }
        tx.request_refresh(Instant::now())
    }

    pub(crate) fn poll_refresh(&self, ticket: SpawnTicket) -> std::result::Result<SpawnObservation, WorldStatusV1> {
        let mut state = self.claim().ok_or(WorldStatusV1::NotReady)?;
        let tx = state.find(ticket)?.transaction.as_mut().ok_or(WorldStatusV1::NotFound)?;
        if self.retired() {
            return Err(WorldStatusV1::Fault);
        }
        tx.poll_refresh(Instant::now())
    }

    fn observe(&self, tx: &mut Transaction, now: Instant) {
        if self.retired() {
            tx.stop(SpawnFailure::LaneRetired, now);
        } else {
            tx.expire(now);
        }
    }

    fn relative_admission(
        &self,
        state: &mut QueueState,
        now: Instant,
    ) -> std::result::Result<(), WorldStatusV1> {
        let mut pending = false;
        for tx in state.slots[SPAWN_CAPACITY..]
            .iter_mut()
            .filter_map(|slot| slot.transaction.as_mut())
        {
            self.observe(tx, now);
            if tx.receipt.retained || tx.receipt.delete.is_some_and(|delete| delete.retained) {
                return Err(WorldStatusV1::Fault);
            }
            pending |= tx.pending();
        }
        if self.retired() {
            Err(WorldStatusV1::Fault)
        } else if pending {
            Err(WorldStatusV1::NotReady)
        } else {
            Ok(())
        }
    }

    pub(crate) fn needs_script_ped(&self) -> bool {
        self.claim().is_some_and(|state| state.slots.iter().any(|slot| {
            slot.transaction.as_ref().is_some_and(|tx| tx.pending() && tx.is_script_ped())
        }))
    }

    pub(crate) fn advance(
        &self,
        hit: &SpawnHit<'_>,
        storage: &mut ViseCallClaim<'_>,
    ) -> bool {
        if self.retired() {
            return false;
        }
        let hit_started_at = crate::native_service::qpc_clock();
        let Some(mut state) = self.claim() else { return true };
        if self.retired() {
            return false;
        }
        // Recheck under the same claim as selection. The early work check can race
        // with admission, and the main-thread scheduler also handles other kinds.
        if hit.worker.is_some() && state.slots.iter().any(|slot| {
            slot.transaction.as_ref().is_some_and(|tx| tx.pending() && !tx.is_script_ped())
        }) { return false; }
        let now = Instant::now();
        let stall = state.observe_arrival(now);
        let previous = std::mem::replace(&mut state.previous_qpc, hit_started_at);
        const _: () = assert!(SPAWN_SLOT_COUNT <= u32::BITS as usize);
        let mut pending_mask = 0u32;
        for (index, slot) in state.slots.iter().enumerate() {
            if slot.transaction.as_ref().is_some_and(Transaction::pending) { pending_mask |= 1 << index; }
        }
        let active = pending_mask != 0;
        if active { state.trace_index = state.trace_index.saturating_add(1); }
        let mut trace = SpawnHitTrace {
            stalled: stall.is_some(),
            index: state.trace_index,
            qpc: hit_started_at.map_or(0, |v| v.0),
            delta_us: previous.zip(hit_started_at).and_then(|(a,b)| crate::world_source::elapsed_us(a,b)),
            ..Default::default()
        };
        let mut pending = state.slots.iter().filter_map(|s| s.transaction.as_ref()).filter(|tx| tx.pending());
        if let Some(tx) = pending.next().filter(|_| pending.next().is_none()) {
            trace.pending_ticket = tx.receipt.ticket.get();
            trace.remaining_ms = tx.entry_deadline().and_then(|d| d.saturating_duration_since(now).as_millis().try_into().ok());
            let (previous, step) = tx.trace_state();
            trace.previous_frame = previous;
            trace.step_before = Some(step);
        }
        let mut budget = SpawnHitBudget::with_clock(hit_started_at);
        let mut pair = None;
        let mut expired = 0u32;
        for (index, slot) in state.slots.iter_mut().enumerate() {
            let Some(tx) = slot.transaction.as_mut() else { continue };
            tx.expire(now);
            if !tx.pending() { expired |= 1 << index; }
        }
        let mut result = state.advance_hit(
            hit.observation().tls_context,
            now,
            stall.is_some(),
            || {
                let start = crate::native_service::qpc_clock();
                let owner = checked_owner(hit, &mut trace.thread_sample);
                trace.owner_us = qualification_us(start, crate::native_service::qpc_clock());
                trace.owner_ready = Some(owner.is_ok());
                trace.owner_failure = owner.as_ref().err().copied();
                owner.ok()
            },
            |owner, previous| {
                let start = crate::native_service::qpc_clock();
                let result = qualified_collector(hit, owner, previous);
                trace.collector_us = qualification_us(start, crate::native_service::qpc_clock());
                trace.collector_ready = Some(matches!(result, Ok(Some(_))));
                result
            },
            |slot, binding| {
                let transaction = slot.transaction.as_mut().unwrap();
                trace.ticket = transaction.receipt.ticket.get();
                if let Some(error) = stall.filter(|_| {
                    !transaction.receipt.may_have_started && transaction.receipt.failure.is_none()
                }) {
                    transaction.fail_hit(error, now);
                    return Err(error);
                }
                let mut runtime = OwnedRuntime {
                    queue: self,
                    hit,
                    storage,
                    scan: &mut slot.scan,
                    token: &mut slot.token,
                    binding,
                    hit_budget: &mut budget,
                    requests: &mut trace.requests,
                    deadline: transaction.entry_deadline(),
                };
                match runtime.call(Native::GetFrameCount, &[]) {
                    Ok([frame, _]) => {
                        trace.frame = Some(frame as u32);
                        let first = !transaction.is_relative() && transaction.first_request()
                            && transaction.receipt.kind == SpawnKind::Ped;
                        let started = transaction.receipt.may_have_started;
                        let result = transaction.advance_owned(frame as u32, Instant::now(), &mut runtime);
                        trace.step_after = Some(transaction.trace_state().1);
                        trace.creator_entered = !started && transaction.receipt.may_have_started;
                        if first && result.is_ok() { pair = Some((binding, frame as u32)); }
                        result
                    }
                    Err(SpawnFailure::CollectorUnavailable) => Ok(()),
                    Err(error) => {
                        let result = handle_frame_failure(transaction, error, Instant::now(),
                            hit.worker.is_some(), runtime.hit_budget);
                        trace.step_after = Some(transaction.trace_state().1);
                        result
                    }
                }
            },
        );
        // The consecutive V5 submissions share one frame lookup and one budget.
        // Leave the rotation after the vehicle so the ped gets the first creator hit.
        if let Some((binding, frame)) = pair {
            let index = state.next_slot;
            let slot = &mut state.slots[index];
            if let Some(tx) = slot.transaction.as_mut()
                && tx.first_request() && tx.receipt.kind == SpawnKind::Vehicle
                && slot.binding.is_none() && slot.last_hit.is_none()
                && budget.checkpoint_at(crate::native_service::qpc_clock()).is_ok()
            {
                trace.paired_ticket = tx.receipt.ticket.get();
                slot.binding = Some(binding);
                slot.last_hit = Some(now);
                let mut runtime = OwnedRuntime {
                    queue: self, hit, storage, scan: &mut slot.scan, token: &mut slot.token,
                    binding, hit_budget: &mut budget, requests: &mut trace.requests,
                    deadline: tx.entry_deadline(),
                };
                result = Some(tx.advance_owned(frame, Instant::now(), &mut runtime));
                state.next_slot = (index + 1) % SPAWN_SLOT_COUNT;
            }
        }
        if active {
            let important = trace.creator_entered || trace.requests != 0 || result.is_some_and(|r| r.is_err());
            trace.calls = budget.calls();
            trace.work_us = hit_started_at.zip(crate::native_service::qpc_clock())
                .and_then(|(a,b)| crate::world_source::elapsed_us(a,b));
            state.finish_trace(trace, important, pending_mask, expired);
        }
        let Some(result) = result else { return false };
        if result.is_err_and(SpawnFailure::retires_lane) {
            self.retired.store(true, Ordering::Release);
        }
        true
    }

    pub(crate) fn retire(&self) {
        self.retired.store(true, Ordering::Release);
        // The claimant resolves retirement before releasing the slots. If
        // retirement raced with release, the next claim resolves it instead.
        drop(self.claim());
    }

    pub(crate) fn retired(&self) -> bool {
        self.retired.load(Ordering::Acquire) || vise_native::faulted()
    }
}

// The fixed-size trace has room for two short intervals. Never truncate a long delay.
fn qualification_us(start: Option<(u64, u64)>, end: Option<(u64, u64)>) -> Option<u16> {
    crate::world_source::elapsed_us(start?, end?)?.try_into().ok()
}

fn handle_frame_failure(
    tx: &mut Transaction, error: SpawnFailure, now: Instant, worker: bool, budget: &SpawnHitBudget,
) -> Result<()> {
    let before_lookup = tx.first_request() && budget.calls() == 0
        && matches!(error, SpawnFailure::HitBudgetExceeded { .. });
    // A late frame number is unusable. No transaction step ran on that hit,
    // so a later dispatch can continue the same bound task without replaying a mutation.
    let late_lookup = budget.calls() == 1 && budget.checkpoint() == Err(error)
        && matches!(error, SpawnFailure::SpawnBudgetExceeded {
            native: Native::GetFrameCount, elapsed_us: Some(_),
        });
    if worker && tx.is_script_ped() && (before_lookup || late_lookup) {
        let expired = tx.entry_deadline().is_none_or(|deadline| now >= deadline);
        tx.expire(now);
        return if expired { Err(SpawnFailure::DeadlineExpired) } else { Ok(()) };
    }
    tx.fail_hit(error, now);
    Err(error)
}

struct OwnedRuntime<'a, 'hit, 'storage> {
    queue: &'a SpawnQueue,
    hit: &'a SpawnHit<'hit>,
    storage: &'a mut ViseCallClaim<'storage>,
    scan: &'a mut TokenScan,
    token: &'a mut Option<TaskToken>,
    binding: ScriptBinding,
    hit_budget: &'a mut SpawnHitBudget,
    requests: &'a mut u8,
    deadline: Option<Instant>,
}

impl OwnedRuntime<'_, '_, '_> {
    fn helpers(&self) -> Option<SpawnTaskHelpers> {
        spawn_task_helpers(self.hit.loaded_base(), self.hit.image_size(), self.hit.observation().tls_index)
    }

    fn ensure_owner(&self) -> Result<ScriptOwner> {
        let owner = self.binding.owner;
        let current = current_owner(self.hit).ok_or(SpawnFailure::CollectorUnavailable)?;
        if !owner.same_script(current) {
            return Err(SpawnFailure::ScriptOwnerChanged);
        }
        if current.collector != owner.collector {
            return Err(SpawnFailure::CollectorMismatch);
        }
        qualified_collector(self.hit, owner, Some(self.binding.arena))?
            .ok_or(SpawnFailure::CollectorUnavailable)?;
        Ok(owner)
    }

    fn types(&self, owner: ScriptOwner) -> Result<ProgramTypes> {
        let program = unsafe {
            vise_program(
                self.hit.loaded_base(),
                self.hit.image_size(),
                owner.context,
                Some(self.hit.observation().tls_index),
            )
        }
        .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        ProgramTypes::read(program).ok_or(SpawnFailure::TaskProgramUnavailable)
    }

    fn holder_matches(&self, holder: &[u64; 4]) -> bool {
        holder_matches(self.binding.owner.script_id, holder)
    }

    fn task_matches(&self, header: &[u8; 0x40]) -> bool {
        self.token.is_some_and(|token| u64_at(header, 0) == token.record_address as u64)
            && u32_at(header, 8) == self.binding.owner.script_id
    }

    fn checkpoint_at(&self, clock: Option<(u64, u64)>) -> Result<()> {
        if self.queue.retired() {
            return Err(SpawnFailure::LaneRetired);
        }
        self.hit_budget.checkpoint_at(clock)?;
        if self.deadline.is_some_and(|deadline| Instant::now() >= deadline) {
            return Err(SpawnFailure::DeadlineExpired);
        }
        Ok(())
    }
}

impl Runtime for OwnedRuntime<'_, '_, '_> {
    fn check_creator(&self, _kind: SpawnKind) -> Result<()> {
        self.helpers().ok_or(SpawnFailure::TaskProgramUnavailable)?;
        self.ensure_owner()?;
        Ok(())
    }

    fn owns_streaming_requests(&self) -> bool {
        // This hit borrows the script's streaming registration. Releasing it
        // could decrement a hold the script acquired before this request.
        false
    }

    fn find_token(&mut self, kind: SpawnKind) -> Result<Option<u32>> {
        self.checkpoint()?;
        let owner = self.ensure_owner()?;
        let types = self.types(owner)?;
        // A batch is only 64 records. Keep scanning within this hit while
        // reserving time for the player checks, model check and creator.
        for _ in 0..MAX_SCAN_STEPS {
            if !self.hit_budget.has_scan_time(crate::native_service::qpc_clock()) { break; }
            if let Some(token) = self.scan.step(types, kind.task_type_hash())? {
                *self.token = Some(token);
                return Ok(Some(token.value));
            }
        }
        Ok(None)
    }

    fn check_token(&mut self, kind: SpawnKind, token: u32) -> Result<()> {
        let owner = self.ensure_owner()?;
        let types = self.types(owner)?;
        let token_record = self
            .token
            .filter(|task| task.value == token && task.type_hash == kind.task_type_hash())
            .ok_or(SpawnFailure::TaskTokenUnavailable)?;
        if self.scan.types != Some(types) || token_record.still_matches(types).is_none() {
            return Err(SpawnFailure::TaskProgramUnavailable);
        }
        if !collector_has_free_slot(owner.collector, 0x1588)
            || !collector_has_free_slot(owner.collector, 0x1608)
        {
            return Err(SpawnFailure::TaskCapacityUnavailable);
        }
        Ok(())
    }

    fn call(&mut self, native: Native, args: &[u64]) -> Result<Cells> {
        self.hit_budget.checkpoint()?;
        if matches!(native, Native::CreatePedAsync | Native::CreateVehicle) {
            self.helpers().ok_or(SpawnFailure::TaskProgramUnavailable)?;
        }
        self.ensure_owner()?;
        self.checkpoint_at(crate::native_service::qpc_clock())?;
        self.hit_budget.invoke(native, crate::native_service::qpc_clock, || {
            if native == Native::RequestModel { *self.requests += 1; }
            self.storage.invoke(|storage| invoke_spawn(self.hit, native, args, storage))
        })
    }

    fn pin_task(&mut self, task: u64, holder: &mut [u64; 4]) -> Result<()> {
        // The creator's result is only usable on this hit, even after a budget overrun.
        if self.queue.retired() {
            return Err(SpawnFailure::LaneRetired);
        }
        let owner = self.ensure_owner()?;
        let task = usize::try_from(task).map_err(|_| SpawnFailure::InvalidTaskPointer)?;
        let header = read_at::<0x40>(task, 0).ok_or(SpawnFailure::InvalidTaskPointer)?;
        if !self.task_matches(&header) {
            return Err(SpawnFailure::TaskIdentityMismatch);
        }
        if !collector_has_free_slot(owner.collector, 0x1608) {
            return Err(SpawnFailure::PinFailed);
        }
        let helpers = self.helpers().ok_or(SpawnFailure::PinFailed)?;
        self.ensure_owner()?;
        if self.queue.retired() {
            return Err(SpawnFailure::LaneRetired);
        }
        if !unsafe { helpers.pin(holder, task) } || !self.holder_matches(holder) {
            return Err(SpawnFailure::PinFailed);
        }
        match self.ensure_owner() {
            Ok(_) | Err(SpawnFailure::CollectorUnavailable) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn task_result(&mut self, holder: &[u64; 4]) -> Result<Option<TaskCompletion>> {
        let owner = self.ensure_owner()?;
        self.checkpoint()?;
        if !self.holder_matches(holder) {
            return Err(SpawnFailure::TaskIdentityMismatch);
        }
        let strong = holder[0] as u32;
        let index = ((strong >> 4) & 0x00FF_FFFF) as usize;
        let table = read_at::<16>(owner.collector, 0x1610)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let slots = u64_at(&table, 0) as usize;
        let count = u32_at(&table, 8) as usize;
        let stride = u32_at(&table, 12) as usize;
        if index >= count || count > MAX_STRONG_HANDLES || !(8..=4096).contains(&stride) {
            return Err(SpawnFailure::TaskProgramUnavailable);
        }
        let offset = index
            .checked_mul(stride)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let tagged_bytes = read_at::<8>(slots, offset)
            .ok_or(SpawnFailure::TaskProgramUnavailable)?;
        let tagged = u64::from_le_bytes(tagged_bytes);
        if tagged >> 56 == 0 {
            return Ok(None);
        }
        let address = (tagged & 0x00FF_FFFF_FFFF_FFFF) as usize;
        let task = read_at::<0x40>(address, 0).ok_or(SpawnFailure::TaskProgramUnavailable)?;
        self.ensure_owner()?;
        if read_at::<8>(slots, offset).map(u64::from_le_bytes) != Some(tagged) {
            return Ok(None);
        }
        if !self.task_matches(&task) {
            return Err(SpawnFailure::TaskIdentityMismatch);
        }
        if task[0x12] < 5 {
            return Ok(None);
        }
        Ok(Some(TaskCompletion {
            status: task[0x12],
            error: u64_at(&task, 0x20),
            handle: Handle::new(u64_at(&task, 0x28), u64_at(&task, 0x30)),
        }))
    }

    fn unpin_task(&mut self, holder: &mut [u64; 4]) -> Result<()> {
        let helpers = self.helpers().ok_or(SpawnFailure::UnpinFailed)?;
        self.ensure_owner()?;
        self.checkpoint()?;
        if !self.holder_matches(holder)
            || !unsafe { helpers.unpin(holder) }
            || *holder != [0; 4]
        {
            return Err(SpawnFailure::UnpinFailed);
        }
        match self.ensure_owner() {
            Ok(_) | Err(SpawnFailure::CollectorUnavailable) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn set_entry_deadline(&mut self, deadline: Option<Instant>) {
        self.deadline = deadline;
    }

    fn checkpoint(&self) -> Result<()> {
        self.checkpoint_at(crate::native_service::qpc_clock())
    }
}

fn holder_matches(script_id: u32, holder: &[u64; 4]) -> bool {
    holder[0] as u32 & 0x8000_000F == 0x8000_0002 && (holder[0] >> 32) as u32 == script_id
}

fn collector_has_free_slot(collector: usize, offset: usize) -> bool {
    let Some(bytes) = read_at::<24>(collector, offset) else {
        return false;
    };
    let index = (u64_at(&bytes, 0) >> 32) as u16;
    let table = u64_at(&bytes, 8);
    let count = u32_at(&bytes, 16) as usize;
    let stride = u32_at(&bytes, 20);
    index != u16::MAX
        && usize::from(index) < count
        && count <= MAX_STRONG_HANDLES
        && table >= 0x10000
        && (8..=4096).contains(&stride)
}

fn read_pointer(base: usize, offset: usize) -> Option<usize> {
    let address = usize::from_le_bytes(read_at::<8>(base, offset)?);
    (address >= 0x10000).then_some(address)
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn script_dispatch_cannot_consume_an_absolute_or_vehicle_ticket() {
        let queue = SpawnQueue::new();
        let ok = |ticket| {
            let mut state = queue.claim().unwrap();
            state.find(ticket).unwrap().transaction.as_ref().unwrap().is_script_ped()
        };
        assert!(!ok(queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap()));
        assert!(!ok(queue.submit_relative(SpawnKind::Vehicle, MODEL, [-2.,0.,0.], 60_000).unwrap()));
        let other = SpawnQueue::new();
        let ped = other.submit_relative(SpawnKind::Ped, MODEL, [-2.,0.,0.], 60_000).unwrap();
        assert!(other.claim().unwrap().find(ped).unwrap().transaction.as_ref().unwrap().is_script_ped());
    }

    #[test]
    fn f11_qualification_timing_keeps_unavailable_and_overflow_distinct_from_zero() {
        let start = Some((11, 10_000_000));
        assert_eq!(qualification_us(start, start), Some(0));
        assert_eq!(qualification_us(start, Some((344_131, 10_000_000))), Some(34_412));
        assert_eq!(qualification_us(start, Some((655_371, 10_000_000))), None);
        assert_eq!(qualification_us(start, None), None);
        assert_eq!(qualification_us(start, Some((10, 10_000_000))), None);
    }

    #[test]
    fn f11_untouched_request_survives_slow_qualification_on_its_original_script() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_relative(SpawnKind::Ped, MODEL, [-2., 0., 0.], 60_000).unwrap();
        let mut state = queue.claim().unwrap();
        let deadline = state.find(ticket).unwrap().transaction.as_ref().unwrap().entry_deadline();
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 7, 0x2200_0000);
        let other = ScriptOwner::spawn_fixture(owner.context, 28, owner.collector);
        let qualify = |o: ScriptOwner, _| Ok(Some(Arena2Collector { address: o.collector, state: 0x2300_0000 }));
        let mut now = Instant::now();
        for elapsed_us in [34_412, 30_243] {
            let mut budget = SpawnHitBudget::with_clock(Some((1, 1_000_000)));
            let error = budget.invoke(Native::GetFrameCount, || Some((1 + elapsed_us, 1_000_000)),
                || panic!("expired callback entered the frame lookup")).unwrap_err();
            assert_eq!(error, SpawnFailure::HitBudgetExceeded { elapsed_us });
            assert_eq!(budget.calls(), 0);
            now += Duration::from_millis(50);
            let result = state.advance_hit(owner.context as u64, now, false, || Some(owner), qualify,
                |slot, _| handle_frame_failure(slot.transaction.as_mut().unwrap(), error, now, true, &budget));
            let tx = state.find(ticket).unwrap().transaction.as_ref().unwrap();
            assert_eq!(tx.receipt.status, WorldStatusV1::NotReady);
            assert_eq!(result, Some(Ok(())));
            assert_eq!(tx.entry_deadline(), deadline);
            assert_eq!(tx.trace_state(), (None, "ValidateModel"));
            assert!(!tx.receipt.may_have_started && tx.receipt.failure.is_none());
        }
        now += Duration::from_millis(50);
        assert!(state.advance_hit(owner.context as u64, now, false, || Some(other), qualify,
            |_, _| panic!("changed owner was admitted")).is_none());
        let mut runtime = TestRuntime::default();
        assert_eq!(state.advance_hit(owner.context as u64, now, false, || Some(owner), qualify,
            |slot, _| slot.transaction.as_mut().unwrap().advance_owned(42, now, &mut runtime)), Some(Ok(())));
        let tx = state.find(ticket).unwrap().transaction.as_ref().unwrap();
        assert_eq!(tx.trace_state(), (Some(42), "FindToken"));
        assert_eq!(tx.entry_deadline(), deadline);
    }

    #[test]
    fn f11_late_frame_lookup_discards_the_frame_and_keeps_the_pinned_task() {
        let now = Instant::now();
        let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL,
            [-2., 0., 0.], 60_000, now);
        let mut runtime = TestRuntime::default();
        tx.advance_owned(3971, now, &mut runtime).unwrap();
        tx.advance_owned(3974, now, &mut runtime).unwrap();
        assert_eq!(tx.trace_state(), (Some(3974), "PollTask"));
        let before = tx.receipt;
        let deadline = tx.entry_deadline();
        let mut budget = SpawnHitBudget::with_clock(Some((1, 1_000_000)));
        let mut clock = [(501, 1_000_000), (2594, 1_000_000)].into_iter();
        let error = budget.invoke(Native::GetFrameCount, || clock.next(), || {
            vise_native::CallResult { status: vise_native::Status::Ok, ret: [3988, 0] }
        }).unwrap_err();
        assert_eq!(error, SpawnFailure::SpawnBudgetExceeded {
            native: Native::GetFrameCount, elapsed_us: Some(2093),
        });
        assert_eq!(handle_frame_failure(&mut tx, error, now + Duration::from_millis(400), true, &budget), Ok(()));
        assert_eq!(tx.receipt, before);
        assert_eq!(tx.entry_deadline(), deadline);
        assert_eq!(tx.trace_state(), (Some(3974), "PollTask"));
        tx.advance_owned(3974, now + Duration::from_millis(450), &mut runtime).unwrap();
        assert_eq!(tx.trace_state(), (Some(3974), "PollTask"));
        tx.advance_owned(3994, now + Duration::from_millis(500), &mut runtime).unwrap();
        assert_eq!(tx.trace_state(), (Some(3994), "Readback"));
        assert!(tx.receipt.may_have_started && tx.receipt.failure.is_none());
    }

    #[test]
    fn f11_late_frame_lookup_cannot_renew_a_deadline_or_hide_other_errors() {
        let now = Instant::now();
        let deadline = now + Duration::from_secs(1);
        let slow = SpawnFailure::SpawnBudgetExceeded { native: Native::GetFrameCount, elapsed_us: Some(2093) };
        let mut budget = SpawnHitBudget::default();
        budget.begin_native_call(Native::GetFrameCount).unwrap();
        assert_eq!(budget.finish_native_call(Native::GetFrameCount, Some(2093), Some(2400)), Err(slow));
        for (worker, error, at, expected) in [
            (true, slow, deadline, SpawnFailure::DeadlineExpired),
            (false, slow, now, slow),
            (true, SpawnFailure::ClockUnavailable, now, SpawnFailure::ClockUnavailable),
            (true, SpawnFailure::LaneRetired, now, SpawnFailure::LaneRetired),
        ] {
            let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL,
                [-2., 0., 0.], 1_000, now);
            assert_eq!(handle_frame_failure(&mut tx, error, at, worker, &budget), Err(expected));
            assert_eq!(tx.receipt.failure, Some(expected));
            assert!(!tx.pending());
        }
    }

    #[test]
    fn f11_slow_qualification_respects_expiry_and_never_replays_entered_work() {
        let now = Instant::now();
        let error = SpawnFailure::HitBudgetExceeded { elapsed_us: 30_243 };
        for (worker, called, progressed, expired) in [
            (false, false, false, false), (true, true, false, false),
            (true, false, true, false), (true, false, false, true),
        ] {
            let mut tx = Transaction::new_relative(SpawnTicket::from_raw(1), SpawnKind::Ped, MODEL,
                [-2., 0., 0.], 1_000, now);
            let mut budget = SpawnHitBudget::default();
            if called { budget.begin_native_call(Native::GetFrameCount).unwrap(); }
            if progressed { tx.advance_owned(10, now, &mut TestRuntime::default()).unwrap(); }
            let at = if expired { now + Duration::from_secs(1) } else { now };
            assert!(handle_frame_failure(&mut tx, error, at, worker, &budget).is_err());
            assert!(!tx.pending());
            assert_eq!(tx.receipt.failure, Some(if expired { SpawnFailure::DeadlineExpired }
                else { SpawnFailure::StalledHit { elapsed_us: 30_243 } }));
        }
    }

    #[test]
    fn f11_idle_gap_does_not_bind_or_consume_the_first_ped_hit() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_relative(SpawnKind::Ped, MODEL, [-2., 0., 0.], 60_000).unwrap();
        let mut state = queue.claim().unwrap();
        let start = Instant::now();
        let deadline = state.find(ticket).unwrap().transaction.as_ref().unwrap().entry_deadline();
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, 0x2200_0000);
        let other = ScriptOwner::spawn_fixture(0x2400_0000, 18, 0x2200_0000);
        let qualify = |owner: ScriptOwner, _| Ok(Some(Arena2Collector {
            address: owner.collector, state: 0x2300_0000,
        }));
        state.observe_arrival(start);
        let stale = start + Duration::from_millis(500);
        let stall = state.observe_arrival(stale).unwrap();
        assert_eq!(state.advance_hit(owner.context as u64, stale, true, || Some(owner), qualify,
            |_, _| Err(stall)), None);
        let slot = state.find(ticket).unwrap();
        assert!(slot.binding.is_none() && slot.last_hit.is_none());
        assert_eq!(slot.transaction.as_ref().unwrap().entry_deadline(), deadline);
        let mut runtime = TestRuntime::default();
        for (i, candidate) in [None, Some(owner), Some(other)].into_iter().enumerate() {
            let now = stale + Duration::from_millis(16 * (i as u64 + 1));
            assert_eq!(state.observe_arrival(now), None);
            let result = state.advance_hit(owner.context as u64, now, false, || candidate, qualify,
                |slot, _| slot.transaction.as_mut().unwrap().advance_owned(1, now, &mut runtime));
            assert_eq!(result, (i == 1).then_some(Ok(())));
        }
        let slot = state.find(ticket).unwrap();
        assert_eq!(slot.transaction.as_ref().unwrap().entry_deadline(), deadline);
        assert_eq!(slot.last_hit, Some(stale + Duration::from_millis(32)));
    }

    #[test]
    fn cadence_silent_expiry_exports_zero_totals_once() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap();
        assert!(queue.take_batch().unwrap().2[0].is_none());
        {
            let mut state = queue.claim().unwrap();
            let tx = state.find(ticket).unwrap().transaction.as_mut().unwrap();
            let deadline = tx.entry_deadline().unwrap();
            tx.expire(deadline - Duration::from_micros(1));
            assert!(tx.pending());
            tx.expire(deadline);
        }
        let (receipts, _, counts) = queue.take_batch().unwrap();
        assert_eq!(receipts[0].unwrap().failure, Some(SpawnFailure::DeadlineExpired));
        let (id, totals) = counts[0].expect("missing silent ticket totals");
        assert_eq!((id, totals.arrivals, totals.expired), (ticket.get(), 0, 0));
        assert!(queue.take_batch().unwrap().2[0].is_none());
    }

    #[test]
    fn cadence_idle_then_bound_stall() {
        let queue = SpawnQueue::new();
        let now = Instant::now();
        queue.claim().unwrap().observe_arrival(now - Duration::from_secs(2));
        let ticket = queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap();
        let mut state = queue.claim().unwrap();
        let first = Instant::now();
        let deadline = state.find(ticket).unwrap().transaction.as_ref().unwrap().entry_deadline();
        let idle = state.observe_arrival(first).is_some();
        assert!(idle);
        assert!(state.advance_hit(0, first, idle, || panic!("idle binding"),
            |_, _| unreachable!(), |_, _| unreachable!()).is_none());
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, 0x2200_0000);
        let timely = first + Duration::from_millis(16);
        assert!(state.observe_arrival(timely).is_none());
        let qualify = |owner: ScriptOwner, _| Ok(Some(Arena2Collector {
            address: owner.collector, state: 0x2300_0000,
        }));
        assert_eq!(state.advance_hit(owner.context as u64, timely, false, || Some(owner),
            qualify, |_, _| Ok(())), Some(Ok(())));
        let late = timely + Duration::from_micros(3_909_576);
        let stall = state.observe_arrival(late).unwrap();
        assert_eq!(state.advance_hit(owner.context as u64, late, true, || Some(owner),
            qualify, |slot, _| {
                let tx = slot.transaction.as_mut().unwrap();
                assert_eq!(tx.entry_deadline(), deadline);
                tx.fail_hit(stall, late);
                Err(stall)
            }), Some(Err(SpawnFailure::StalledHit { elapsed_us: 3_909_576 })));
    }

    #[test]
    fn cadence_clock_boundaries() {
        use crate::world_source::elapsed_us;
        let start = (u64::MAX - 5_000_000, 10_000_000);
        assert_eq!(elapsed_us(start, (u64::MAX - 1, start.1)), Some(499_999));
        assert_eq!(elapsed_us(start, (u64::MAX, start.1)), Some(500_000));
        assert_eq!(elapsed_us(start, (0, start.1)), None);
        assert_eq!(elapsed_us(start, (u64::MAX, 1)), None);
        assert_eq!(elapsed_us((0, 0), (1, 0)), None);
        assert_eq!(elapsed_us((0, 1), (u64::MAX, 1)), None);
        let queue = SpawnQueue::new();
        let mut state = queue.claim().unwrap();
        let now = Instant::now();
        assert_eq!(state.observe_arrival(now), None);
        assert_eq!(state.observe_arrival(now + Duration::from_micros(499_999)), None);
        assert_eq!(state.observe_arrival(now + Duration::from_micros(999_999)),
            Some(SpawnFailure::StalledHit { elapsed_us: 500_000 }));
    }

    #[test]
    fn npc_timeout_burst_survives_detail_loss_and_slot_reuse() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap();
        for index in 1..=36 {
            let mut state = queue.claim().unwrap();
            let trace = SpawnHitTrace { index, owner_failure: Some("thread_state"),
                thread_sample: Some((if index <= 20 { 5 } else { 6 }, 27)), ..Default::default() };
            state.finish_trace(trace, false, 1, 0);
            if index == 27 {
                drop(state);
                assert_eq!(queue.take_traces().unwrap().iter().flatten().count(), 16);
            }
        }
        let (id, counts) = queue.take_batch().unwrap().2[0].unwrap();
        assert_eq!(id, ticket.get());
        assert_eq!((counts.arrivals, counts.omitted, counts.state5, counts.state6), (36, 11, 20, 16));
        assert!(queue.take_batch().unwrap().2[0].is_none());
        queue.cancel(ticket).unwrap();
        queue.take_evidence().unwrap();
        assert_eq!(queue.release(ticket), WorldStatusV1::Ok);
        let next = queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap();
        queue.claim().unwrap().finish_trace(SpawnHitTrace::default(), false, 1, 0);
        let (id, counts) = queue.take_batch().unwrap().2[0].unwrap();
        assert_eq!((id, counts.arrivals, counts.skipped), (next.get(), 1, 1));
    }

    #[test]
    fn npc_timeout_mixed_tickets_expiry_and_overflow() {
        let queue = SpawnQueue::new();
        let a = queue.submit_at(SpawnKind::Ped, MODEL, TARGET, HEADING, 60_000).unwrap();
        let b = queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let mut state = queue.claim().unwrap();
        for trace in [
            SpawnHitTrace { ticket: a.get(), paired_ticket: b.get(), ..Default::default() },
            SpawnHitTrace { ticket: a.get(), ..Default::default() },
            SpawnHitTrace { owner_failure: Some("tls_changed"), ..Default::default() },
            SpawnHitTrace { collector_ready: Some(false), ..Default::default() },
        ] { state.finish_trace(trace, false, 3, 0); }
        state.slots[0].transaction.as_mut().unwrap().expire(Instant::now() + Duration::from_secs(61));
        state.finish_trace(SpawnHitTrace::default(), false, 3, 1);
        drop(state);
        let (receipts, _, counts) = queue.take_batch().unwrap();
        assert_eq!(receipts[0].unwrap().failure, Some(SpawnFailure::DeadlineExpired));
        let (_, x) = counts[0].unwrap();
        let (_, y) = counts[1].unwrap();
        assert_eq!((x.arrivals, x.selected, x.expired, x.owner_other, x.collector), (5, 2, 1, 1, 1));
        assert_eq!((y.arrivals, y.selected, y.skipped, y.owner_other, y.collector), (5, 1, 2, 1, 1));
        let mut state = queue.claim().unwrap();
        state.slots[1].counts.arrivals = u32::MAX;
        state.finish_trace(SpawnHitTrace::default(), false, 2, 0);
        assert!(state.slots[1].counts.overflow);
        assert_eq!(state.slots[1].counts.arrivals, u32::MAX);
    }

    #[test]
    fn burst_preserves_space_for_late_events() {
        let queue = SpawnQueue::new();
        {
            let mut state = queue.claim().unwrap();
            for index in 1..=80 {
                state.record_trace(SpawnHitTrace { index, ..Default::default() }, false);
            }
            for index in 81..=96 {
                state.record_trace(SpawnHitTrace { index, ..Default::default() }, true);
            }
        }
        let indices: Vec<_> = queue.take_traces().unwrap().into_iter().flatten().map(|t| t.index).collect();
        assert_eq!(indices, (1..=16).chain(81..=96).collect::<Vec<_>>());
        assert!(queue.take_traces().is_none());
    }
    use crate::vise_spawn::tests::{HEADING, MODEL, TARGET, TestRuntime, advance};

    #[test]
    fn bound_script_skips_unavailable_arena_and_rejects_proven_changes() {
        let collector = 0x2200_0000;
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, collector);
        let other_script = ScriptOwner::spawn_fixture(owner.context, 18, collector + 8);
        let other_collector = ScriptOwner::spawn_fixture(owner.context, 17, collector + 8);
        let arena = Arena2Collector { address: collector, state: 0x2300_0000 };
        let mut binding = None;
        assert!(ScriptBinding::admit_hit(&mut binding, Some(owner), |_, _| Ok(Some(arena))).unwrap().is_some());
        assert!(ScriptBinding::admit_hit(&mut binding, Some(other_script), |_, _| panic!("unrelated script qualified")).unwrap().is_none());
        assert!(ScriptBinding::admit_hit(&mut binding, Some(owner), |_, _| Ok(None)).unwrap().is_none());
        assert_eq!(binding.unwrap().arena, arena);
        assert!(ScriptBinding::admit_hit(&mut binding, Some(owner), |_, _| Ok(Some(arena))).unwrap().is_some());
        assert!(matches!(
            ScriptBinding::admit_hit(&mut binding, Some(other_collector), |_, _| Ok(None)),
            Err(SpawnFailure::CollectorMismatch)
        ));
        let changed_arena = Arena2Collector { state: arena.state + 8, ..arena };
        assert!(matches!(
            ScriptBinding::admit_hit(&mut binding, Some(owner), |_, _| Ok(Some(changed_arena))),
            Err(SpawnFailure::CollectorMismatch)
        ));
    }

    #[test]
    fn holder_accepts_a_title_owned_secondary_handle() {
        let holder = [(17 << 32) | 0x8000_0002, 1 << 32, 0, 0];
        assert!(holder_matches(17, &holder));
        assert!(!holder_matches(18, &holder));
        assert!(!holder_matches(17, &[holder[0] | 1, 0, 0, 0]));
    }

    #[test]
    fn sparse_arrivals_leave_fresh_tickets_unbound_until_recovery_or_timeout() {
        let queue = SpawnQueue::new();
        let submit = |kind| queue.submit_at(kind, MODEL, TARGET, HEADING, 60_000).unwrap();
        let ped = submit(SpawnKind::Ped);
        let vehicle = submit(SpawnKind::Vehicle);
        let mut state = queue.claim().unwrap();
        let start = Instant::now();
        let mut now = start;
        assert_eq!(state.observe_arrival(now), None);
        for gap in [2_276_235, 24_277_654] {
            now += Duration::from_micros(gap);
            let stalled = state.observe_arrival(now).is_some();
            assert!(stalled);
            assert_eq!(state.advance_hit(0, now, stalled, || panic!("looked up owner on stalled hit"),
                |_, _| unreachable!(), |_, _| unreachable!()), None);
            for ticket in [ped, vehicle] {
                let slot = state.find(ticket).unwrap();
                assert!(slot.binding.is_none() && slot.last_hit.is_none());
                assert!(slot.transaction.as_ref().unwrap().pending());
            }
        }
        now += Duration::from_millis(16);
        assert_eq!(state.observe_arrival(now), None);
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, 0x2200_0000);
        assert_eq!(state.advance_hit(owner.context as u64, now, false, || Some(owner),
            |_, _| Ok(Some(Arena2Collector { address: owner.collector, state: 0x2300_0000 })),
            |slot, _| {
                assert_eq!(slot.transaction.as_ref().unwrap().receipt.ticket, ped);
                Ok(())
            }), Some(Ok(())));
        let tx = state.find(vehicle).unwrap().transaction.as_mut().unwrap();
        tx.expire(start + Duration::from_secs(60));
        assert_eq!(tx.receipt.failure, Some(SpawnFailure::DeadlineExpired));
        assert!(!tx.receipt.may_have_started);
    }

    #[test]
    fn stalled_arrival_refuses_before_frame_lookup_and_next_hit_recovers() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let mut state = queue.claim().unwrap();
        let start = Instant::now();
        assert_eq!(state.observe_arrival(start), None);
        let now = start + Duration::from_millis(500);
        let error = state.observe_arrival(now).unwrap();
        assert_eq!(error, SpawnFailure::StalledHit { elapsed_us: 500_000 });
        let tx = state.find(ticket).unwrap().transaction.as_mut().unwrap();
        tx.fail_hit(error, now);
        assert_eq!(tx.receipt.status, WorldStatusV1::StalledHit);
        assert!(!tx.receipt.may_have_started && !tx.receipt.retained);
        assert_eq!(state.observe_arrival(now + Duration::from_millis(16)), None);
    }

    #[test]
    fn retiring_lane_finishes_active_transaction() {
        let queue = SpawnQueue::new();
        let ticket = queue
            .submit_at(SpawnKind::Vehicle, MODEL, [0.; 3], 0., 60_000)
            .unwrap();

        queue.retire();

        let mut state = queue.claim().unwrap();
        let tx = state.find(ticket).unwrap().transaction.as_ref().unwrap();
        assert_eq!(tx.receipt.status, WorldStatusV1::Fault);
        assert_eq!(tx.receipt.failure, Some(SpawnFailure::LaneRetired));
        assert!(!tx.pending());
        assert!(queue.retired());
        drop(state);
        let (receipt, pending) = queue.poll(ticket).unwrap();
        assert_eq!(receipt.status, WorldStatusV1::Fault);
        assert!(!pending);
    }

    #[test]
    fn retiring_lane_with_held_claim_retains_task_and_pending_delete() {
        let queue = SpawnQueue::new();
        let now = Instant::now();
        let submit = || queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let deleting = submit();
        let spawning = queue.submit_relative(SpawnKind::Vehicle, MODEL, [0.; 3], 60_000).unwrap();

        let mut state = queue.claim().unwrap();
        let tx = state.find(deleting).unwrap().transaction.as_mut().unwrap();
        let mut runtime = TestRuntime::default();
        advance(tx, &mut runtime, now, 1..10);
        assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
        assert_eq!(tx.request_delete(now), WorldStatusV1::NotReady);
        advance(tx, &mut runtime, now, 10..11);
        assert!(tx.receipt.delete.unwrap().may_have_started);
        let tx = state.find(spawning).unwrap().transaction.as_mut().unwrap();
        advance(tx, &mut TestRuntime::default(), now, 1..6);
        assert!(tx.receipt.may_have_started);
        assert!(tx.pending());

        queue.retire();
        assert_eq!(queue.poll(spawning), Err(WorldStatusV1::NotReady));
        assert_eq!(queue.poll(deleting), Err(WorldStatusV1::NotReady));
        drop(state);

        let mut state = queue.claim().unwrap();
        let tx = state.find(deleting).unwrap().transaction.as_ref().unwrap();
        assert_eq!(tx.receipt.status, WorldStatusV1::Ok);
        assert_eq!(tx.receipt.delete.unwrap().status, WorldStatusV1::Fault);
        assert_eq!(tx.receipt.delete.unwrap().failure, Some(SpawnFailure::LaneRetired));
        assert!(tx.receipt.delete.unwrap().may_have_started && tx.receipt.delete.unwrap().retained);
        assert!(tx.receipt.retained);
        assert!(!tx.pending());
        drop(state);

        let (receipt, pending) = queue.poll(spawning).unwrap();
        assert_eq!(receipt.status, WorldStatusV1::Fault);
        assert_eq!(receipt.failure, Some(SpawnFailure::LaneRetired));
        assert!(receipt.may_have_started && receipt.retained);
        assert!(!pending);
        assert_eq!(queue.release(spawning), WorldStatusV1::Fault);
        assert_eq!(queue.release(deleting), WorldStatusV1::Fault);
        assert_eq!(queue.request_delete(deleting), WorldStatusV1::Fault);
        assert_eq!(queue.request_refresh(spawning), WorldStatusV1::Fault);
        assert_eq!(queue.poll_refresh(spawning), Err(WorldStatusV1::Fault));
    }

    #[test]
    fn retirement_during_submit_does_not_issue_a_ticket() {
        for relative in [false, true] {
            let queue = SpawnQueue::new();
            let issued = queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
            let candidate = SpawnTicket::from_raw(issued.get() + 1);
            let result = queue.submit(relative, |ticket, now| {
                assert_eq!(ticket, candidate);
                queue.retire();
                if relative {
                    Transaction::new_relative(ticket, SpawnKind::Vehicle, MODEL, [0.; 3], 60_000, now)
                } else {
                    Transaction::new(ticket, SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000, now)
                }
            });

            assert_eq!(result, Err(WorldStatusV1::Fault));
            assert_eq!(queue.poll(candidate), Err(WorldStatusV1::NotFound));
            assert_eq!(queue.release(candidate), WorldStatusV1::NotFound);
            let (receipt, pending) = queue.poll(issued).unwrap();
            assert_eq!(receipt.failure, Some(SpawnFailure::LaneRetired));
            assert!(!pending);
            assert!(queue.copy_receipts().unwrap().iter().all(Option::is_none));
        }
    }

    #[test]
    fn alternating_script_hits_advance_the_least_recent_eligible_request() {
        let queue = SpawnQueue::new();
        let submit = || queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let tickets = [submit(), submit(), submit()];
        let owner_a = ScriptOwner::spawn_fixture(0x2400_0000, 17, 0x2200_0000);
        let owner_b = ScriptOwner::spawn_fixture(0x2400_0008, 18, 0x2200_1000);
        let arena = |owner: ScriptOwner| Arena2Collector { address: owner.collector, state: 0x2300_0000 };
        let mut state = queue.claim().unwrap();
        for (ticket, owner) in tickets.into_iter().zip([owner_a, owner_b, owner_a]) {
            state.find(ticket).unwrap().binding = Some(ScriptBinding { owner, arena: arena(owner) });
        }

        let now = Instant::now();
        for (hit, expected) in [
            (owner_b, tickets[1]), (owner_a, tickets[2]),
            (owner_b, tickets[1]), (owner_a, tickets[0]),
            (owner_a, tickets[2]),
        ].into_iter().enumerate() {
            let (owner, ticket) = expected;
            assert_eq!(state.advance_hit(
                owner.context as u64,
                now + Duration::from_millis(hit as u64 * 5),
                false,
                || Some(owner),
                |owner, _| Ok(Some(arena(owner))),
                |slot, _| {
                    assert_eq!(slot.transaction.as_ref().unwrap().receipt.ticket, ticket);
                    Ok(())
                },
            ), Some(Ok(())));
        }
    }

    #[test]
    fn eligible_hit_throttle_gates_frame_lookup_without_blocking_other_slots() {
        let queue = SpawnQueue::new();
        let submit = || queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let first = submit();
        let second = submit();
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, 0x2200_0000);
        let arena = Arena2Collector { address: owner.collector, state: 0x2300_0000 };
        let mut state = queue.claim().unwrap();
        let mut frame_lookups = Vec::new();
        let now = Instant::now();
        for (millis, expected) in [(0, true), (1, true), (2, false), (5, true), (6, true)] {
            let ran = state.advance_hit(
                owner.context as u64,
                now + Duration::from_millis(millis),
                false,
                || Some(owner),
                |_, _| Ok(Some(arena)),
                |slot, _| {
                    frame_lookups.push(slot.transaction.as_ref().unwrap().receipt.ticket);
                    Ok(())
                },
            );
            assert_eq!(ran.is_some(), expected, "hit at {millis} ms");
        }
        assert_eq!(frame_lookups, [first, second, first, second]);
    }

    #[test]
    fn collector_field_checks_only_touch_the_switch_and_lock_after_identity_checks() {
        let base = 0x1000_0000;
        let tls = 0x2100_0000;
        let arena = Arena2Collector { address: 0x2200_0000, state: 0x2300_0000 };
        for fail_at in [None, Some(1), Some(2)] {
            let mut fields = Vec::new();
            let mut samples = 0;
            let result = read_arena2_collector(base, ARENA2_STATE_RVA + 8, tls, arena.address, Some(arena),
                |at, out| {
                    if at == tls + TLS_ARENA_OFFSET { out.copy_from_slice(&2u32.to_le_bytes()); }
                    else if at == tls + TLS_COLLECTOR_OFFSET { out.copy_from_slice(&arena.address.to_le_bytes()); }
                    else if at == base + ARENA2_COLLECTOR_RVA { out.copy_from_slice(&arena.address.to_le_bytes()); }
                    else if at == base + ARENA2_STATE_RVA {
                        samples += 1;
                        out.copy_from_slice(&arena.state.to_le_bytes());
                    } else { panic!("unexpected identity read"); }
                    true
                },
                |at, out| {
                    fields.push((at, out.len()));
                    fail_at != Some(fields.len())
                });
            assert_eq!(result, Ok(fail_at.is_none().then_some(arena)));
            let expected = [(0x2200_3988, 4), (0x2300_0088, 32)];
            assert_eq!(fields, expected[..fail_at.unwrap_or(2)]);
            assert_eq!(samples, if fail_at.is_none() { 3 } else { 2 });
        }
    }

    #[test]
    fn collector_samples_skip_transients_and_reject_proven_changes() {
        let base = 0x1000_0000;
        let size = ARENA2_STATE_RVA + 8;
        let tls = 0x2100_0000;
        let collector = 0x2200_0000;
        let arena = Arena2Collector { address: collector, state: 0x2300_0000 };
        let owner = ScriptOwner::spawn_fixture(0x2400_0000, 17, collector);
        let check = |tls_collector: usize, global: usize, state: usize, missing, unstable| {
            let current = ScriptOwner::spawn_fixture(owner.context, owner.script_id, tls_collector);
            let mut binding = Some(ScriptBinding { owner, arena });
            let mut global_reads = 0;
            let result = ScriptBinding::admit_hit(&mut binding, Some(current), |current, previous| {
                read_arena2_collector(base, size, tls, current.collector, previous, |address, out| {
                    if missing == Some(address) {
                        return false;
                    }
                    if address == base + ARENA2_COLLECTOR_RVA {
                        global_reads += 1;
                        let value = if unstable && global_reads == 1 { collector + 8 } else { global };
                        out.copy_from_slice(&value.to_le_bytes());
                    } else if address == base + ARENA2_STATE_RVA {
                        out.copy_from_slice(&state.to_le_bytes());
                    } else if address == tls + TLS_ARENA_OFFSET {
                        out.copy_from_slice(&2u32.to_le_bytes());
                    } else if address == tls + TLS_COLLECTOR_OFFSET {
                        out.copy_from_slice(&tls_collector.to_le_bytes());
                    } else {
                        return false;
                    }
                    true
                }, |address, _| (address == collector + SWITCH_COLLECTOR_FIELD || address == arena.state + ARENA_LOCK_OFFSET)
                    && missing != Some(address))
            });
            assert_eq!(binding.unwrap().arena, arena);
            result.map(|binding| binding.map(|binding| binding.arena))
        };

        assert_eq!(check(collector, collector, arena.state, None, false), Ok(Some(arena)));
        assert_eq!(check(collector, collector, arena.state, Some(base + ARENA2_STATE_RVA), false), Ok(None));
        assert_eq!(check(collector, collector, arena.state, None, true), Ok(None));
        assert_eq!(check(collector + 8, collector, arena.state, None, false), Err(SpawnFailure::CollectorMismatch));
        assert_eq!(check(collector, collector + 8, arena.state, None, false), Err(SpawnFailure::CollectorMismatch));
        assert_eq!(check(collector, collector, arena.state + 8, None, false), Err(SpawnFailure::CollectorMismatch));
    }

    #[test]
    fn offset_and_absolute_requests_share_tickets_and_one_evidence_export() {
        let queue = SpawnQueue::new();
        let absolute = queue.submit_at(SpawnKind::Vehicle, MODEL, TARGET, HEADING, 60_000).unwrap();
        let offset = queue.submit_relative(SpawnKind::Vehicle, MODEL, [1., 2., 3.], 60_000).unwrap();
        assert_ne!(absolute, offset);
        assert_eq!(queue.submit_relative(SpawnKind::Vehicle, MODEL, [0.; 3], 60_000), Err(WorldStatusV1::NotReady));
        assert_eq!(queue.copy_receipts().unwrap()[0].unwrap().ticket, offset);
        assert_eq!(queue.request_delete_with_timeout(offset, Duration::from_secs(1)), Err(WorldStatusV1::NotReady));

        queue.retire();

        assert_eq!(queue.copy_receipts().unwrap()[0].unwrap().status, WorldStatusV1::Fault);
        let evidence = queue.take_evidence().unwrap();
        assert_eq!(evidence.into_iter().flatten().map(|receipt| receipt.ticket).collect::<Vec<_>>(), [absolute, offset]);
        assert!(queue.take_evidence().unwrap().into_iter().all(|entry| entry.is_none()));
        assert_eq!(queue.copy_receipts().unwrap()[0].unwrap().ticket, offset);
    }

    #[test]
    fn vise_spawn_queue_is_bounded_and_preserves_records_until_export() {
        let queue = SpawnQueue::new();
        assert!(queue.take_evidence().unwrap().iter().all(Option::is_none));
        let tickets: [SpawnTicket; SPAWN_CAPACITY] = std::array::from_fn(|_| {
            queue.submit_at(SpawnKind::Ped, 1, [10.0, 20.0, 30.0], 0.25, 60_000).unwrap()
        });
        assert_eq!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000), Err(WorldStatusV1::LimitExceeded));
        for ticket in tickets {
            let cancelled = queue.cancel(ticket).unwrap();
            assert_eq!(queue.poll(ticket), Ok((cancelled, false)));
        }
        assert_eq!(queue.release(tickets[0]), WorldStatusV1::Ok);
        assert_eq!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000), Err(WorldStatusV1::LimitExceeded));
        let evidence = queue.take_evidence().unwrap();
        assert_eq!(evidence.into_iter().flatten().count(), SPAWN_CAPACITY);
        assert!(queue.take_evidence().unwrap().iter().all(Option::is_none));
        assert!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000).is_ok());
        assert_eq!(queue.release(tickets[0]), WorldStatusV1::Ok);
        assert_eq!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000), Err(WorldStatusV1::LimitExceeded));
        assert!(queue.poll(tickets[1]).is_ok());
        assert_eq!(queue.release(tickets[1]), WorldStatusV1::Ok);
        assert!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000).is_ok());
    }

    #[test]
    fn vise_spawn_queue_never_reuses_a_retained_receipt() {
        let queue = SpawnQueue::new();
        let ticket = queue.submit_at(SpawnKind::Vehicle, 1, [0.; 3], 0., 60_000).unwrap();
        {
            let mut state = queue.claim().unwrap();
            let tx = state.slots[0].transaction.as_mut().unwrap();
            tx.stop(SpawnFailure::LaneRetired, Instant::now());
            tx.receipt.retained = true;
        }
        assert_eq!(queue.release(ticket), WorldStatusV1::Fault);
        queue.take_evidence().unwrap();
        for _ in 0..SPAWN_CAPACITY - 1 {
            queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000).unwrap();
        }
        assert_eq!(queue.submit_at(SpawnKind::Ped, 1, [0.; 3], 0., 60_000), Err(WorldStatusV1::LimitExceeded));
        let (receipt, pending) = queue.poll(ticket).unwrap();
        assert!(receipt.retained);
        assert!(!pending);
    }
}
