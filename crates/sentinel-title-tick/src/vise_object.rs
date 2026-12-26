//! One asynchronous object lifecycle attempt for GTA VI 1.0.2.1.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectStatus {
    WaitingForScript,
    ScanningProgram,
    WaitingForModel,
    WaitingForTask,
    SnapshotReady,
    VerifyingDeletion,
    Deleted,
    Failed(ObjectFailure),
}

impl ObjectStatus {
    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Deleted | Self::Failed(_))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjectFailure {
    InvalidPedPosition,
    ScriptWaitLimit,
    TaskRuntimeUnavailable,
    InvalidProgramTable,
    ObjectTokenMissing,
    ProgramScanLimit,
    ModelIsNotAnObject,
    ModelLoadLimit,
    NativeCall(crate::vise_native::Native),
    InvalidTaskPointer,
    PinFailed,
    TaskWaitLimit,
    UnpinFailed,
    TaskRejected { status: u8, error: u64 },
    InvalidObjectHandle,
    ObjectMissing,
    ObjectModelMismatch,
    ObjectNotOwned,
    InvalidObjectPosition,
    DeleteHandleNotCleared,
    DeleteVerificationLimit,
}

/// A copied observation taken while the new object existed and belonged to
/// the submitting script. It remains available after the deletion attempt.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ObjectSnapshot {
    pub handle: crate::vise_native::Handle,
    pub model: u64,
    pub position: [f32; 3],
    pub frame: u32,
    pub hit_sequence: u64,
}

#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
pub use owned_hit::ObjectTask;

#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
pub(super) use owned_hit::{ProgramTypes, ScriptOwner, TaskToken, TokenScan, read_at, task_result};

#[cfg(all(
    feature = "t3",
    feature = "resident-t2",
    windows,
    target_arch = "x86_64",
    target_env = "msvc"
))]
#[allow(unsafe_code)]
mod owned_hit {
    use super::{ObjectFailure, ObjectSnapshot, ObjectStatus};
    use crate::native_fault::{vise_pin, vise_program, vise_read, vise_unpin};
    use crate::native_observer::VehOwnedHit;
    use crate::native_service::ThreadIdentity;
    use crate::vise_native::{Handle, Native, Vector};

    // kVerifiedPropCatalog's world prop and the object task TYPE hash, which
    // must be translated into a token in the current script program.
    const MODEL: u64 = 0x0C68_6280_B006_F6B0;
    const OBJECT_TASK_TYPE: u64 = 0x5A67_CA80_1EB4_3EC7;
    const MAX_SCRIPT_MISSES: u16 = 600;
    const MAX_SAME_FRAME_HITS: u16 = 4096;
    const MAX_SCAN_STEPS: u16 = 1024;
    const MAX_MODEL_POLLS: u16 = 300;
    const MAX_TASK_POLLS: u16 = 300;
    const MAX_DELETE_POLLS: u16 = 60;

    const RANGE_BYTES: usize = 24;
    const MAX_RANGES: usize = 64;
    const RECORD_BYTES: usize = 0x88;
    const RECORDS_PER_STEP: usize = 64;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct ScriptOwner {
        thread: ThreadIdentity,
        tls_block: u64,
        pub(crate) context: usize,
        pub(crate) collector: usize,
        script: usize,
        pub(crate) script_id: u32,
        handler: usize,
    }

    #[test]
    fn rejected_state_preserves_the_sample_without_admitting_the_owner() {
        for state in [0, 3, 4, 5, 6, 255] {
            let mut sample = None;
            let result = checked_thread([state, 1, 2, 3, 17, 0, 0, 0], &mut sample);
            assert_eq!(sample, Some((u32::from_le_bytes([state, 1, 2, 3]), 17)));
            assert_eq!(result, if state < 4 { Ok(17) } else { Err("thread_state") });
        }
        assert_eq!(checked_thread([0; 8], &mut None), Err("script_id"));
    }

    fn checked_thread(thread: [u8; 8], sample: &mut Option<(u32, u32)>) -> std::result::Result<u32, &'static str> {
        let script_id = u32_at(&thread, 4);
        *sample = Some((u32_at(&thread, 0), script_id));
        if thread[0] >= 4 { return Err("thread_state"); }
        if script_id == 0 { return Err("script_id"); }
        Ok(script_id)
    }

    impl ScriptOwner {
        pub(crate) fn same_script(self, other: Self) -> bool {
            self.thread == other.thread
                && self.tls_block == other.tls_block
                && self.context == other.context
                && self.script == other.script
                && self.script_id == other.script_id
                && self.handler == other.handler
        }

        #[cfg(test)]
        pub(crate) fn spawn_fixture(context: usize, script_id: u32, collector: usize) -> Self {
            Self {
                thread: ThreadIdentity { thread_id: 5, thread_birth: 100 },
                tls_block: 0x2100_0000,
                context,
                collector,
                script: 0x2500_0000,
                script_id,
                handler: 0x2501_0000,
            }
        }

        pub(crate) fn current(hit: &VehOwnedHit<'_>) -> Option<Self> {
            Self::checked_current(hit, &mut None).ok()
        }

        pub(crate) fn checked_current(hit: &VehOwnedHit<'_>, sample: &mut Option<(u32, u32)>) -> std::result::Result<Self, &'static str> {
            let o = hit.observation();
            Self::inspect(o.thread(), o.tls_block, o.tls_context as usize, o.tls_owner as usize, sample)
        }

        pub(crate) fn inspect(thread_id: ThreadIdentity, tls_block: u64, context: usize, collector: usize, sample: &mut Option<(u32, u32)>) -> std::result::Result<Self, &'static str> {
            if collector < 0x10000 { return Err("collector_missing"); }
            if read_at::<1>(context, 0x10).ok_or("context_read")?[0] != 1 {
                return Err("context_inactive");
            }
            // VISE zones-pathfind-scripts, section 3.3. The ownership native
            // compares handler pointers, so require a live, non-null handler.
            let script = read_pointer(context, 0x08).ok_or("script_pointer")?;
            let thread = read_at::<8>(script, 0x344).ok_or("thread_read")?;
            let script_id = checked_thread(thread, sample)?;
            Ok(Self {
                thread: thread_id,
                tls_block,
                context,
                collector,
                script,
                script_id,
                handler: read_pointer(script, 0x378).ok_or("handler_pointer")?,
            })
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub(crate) struct ProgramTypes {
        program: usize,
        table: usize,
        count: usize,
    }

    impl ProgramTypes {
        pub(crate) fn read(program: usize) -> Option<Self> {
            let fields = read_at::<12>(program, 0x144)?;
            let count = u32_at(&fields, 0) as usize;
            let table = u64_at(&fields, 4) as usize;
            if !(1..=MAX_RANGES).contains(&count) || table < 0x10000 {
                return None;
            }
            Some(Self {
                program,
                table,
                count,
            })
        }

        fn range(self, index: usize) -> Option<TypeRange> {
            let bytes = read_at::<RANGE_BYTES>(self.table, index.checked_mul(RANGE_BYTES)?)?;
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
    pub(crate) struct TaskToken {
        pub(crate) value: u32,
        types: ProgramTypes,
        range_index: usize,
        record_address: usize,
    }

    impl TaskToken {
        pub(crate) fn still_matches(self, types: ProgramTypes, task_type: u64) -> bool {
            let Some(range) = types.range(self.range_index) else {
                return false;
            };
            if !(range.first..range.end).contains(&self.value) {
                return false;
            }
            let offset = (self.value - range.first) as usize * RECORD_BYTES;
            range.records.checked_add(offset) == Some(self.record_address)
                && read_at::<8>(self.record_address, 0x10).map(u64::from_le_bytes)
                    == Some(task_type)
        }

        pub(crate) fn dispatch_descriptor(self, types: ProgramTypes, task_type: u64) -> Option<usize> {
            if types != self.types {
                return None;
            }
            // The native allocator selects the first range with end > token.
            let (mut first, mut end) = (0, types.count);
            while first < end {
                let middle = first + (end - first) / 2;
                let range = types.range(middle)?;
                if self.value < range.end {
                    end = middle;
                } else {
                    first = middle + 1;
                }
            }
            if first != self.range_index || !self.still_matches(types, task_type) {
                return None;
            }
            // The allocator resolves a separate descriptor when bit 31 is set.
            // Only the direct descriptor has the identity checked above.
            let flags = i32::from_le_bytes(read_at::<4>(self.record_address, 0x6c)?);
            (flags >= 0).then_some(self.record_address)
        }
    }

    #[derive(Default)]
    pub(crate) struct TokenScan {
        types: Option<ProgramTypes>,
        range_index: usize,
        record_index: usize,
        previous_end: u32,
        steps: u16,
    }

    impl TokenScan {
        pub(crate) fn step(
            &mut self,
            types: ProgramTypes,
            task_type: u64,
        ) -> Result<Option<TaskToken>, ObjectFailure> {
            if *self.types.get_or_insert(types) != types {
                return Err(ObjectFailure::InvalidProgramTable);
            }
            if self.steps >= MAX_SCAN_STEPS {
                return Err(ObjectFailure::ProgramScanLimit);
            }
            self.steps += 1;
            // The engine binary-searches the first range whose end exceeds
            // the token. Reject overlaps or an out-of-order prefix.
            let range = types
                .range(self.range_index)
                .filter(|range| range.first >= self.previous_end)
                .ok_or(ObjectFailure::InvalidProgramTable)?;
            let count = (range.end - range.first) as usize;
            let remaining = count
                .checked_sub(self.record_index)
                .filter(|n| *n > 0)
                .ok_or(ObjectFailure::InvalidProgramTable)?;
            let batch = RECORDS_PER_STEP.min(remaining);
            let address = range
                .records
                .checked_add(self.record_index * RECORD_BYTES)
                .ok_or(ObjectFailure::InvalidProgramTable)?;
            let mut bytes = [0u8; RECORDS_PER_STEP * RECORD_BYTES];
            let batch = &mut bytes[..batch * RECORD_BYTES];
            // SAFETY: The address belongs to a range from the current
            // program. The helper caps the copy and contains access violations.
            if !unsafe { vise_read(address, batch) } {
                return Err(ObjectFailure::InvalidProgramTable);
            }
            for (index, record) in batch.chunks_exact(RECORD_BYTES).enumerate() {
                if u64_at(record, 0x10) == task_type {
                    let value = range.first + (self.record_index + index) as u32;
                    if value != 0 && value <= i32::MAX as u32 {
                        return Ok(Some(TaskToken {
                            value,
                            types,
                            range_index: self.range_index,
                            record_address: address + index * RECORD_BYTES,
                        }));
                    }
                }
            }
            self.record_index += batch.len() / RECORD_BYTES;
            if self.record_index == count {
                self.previous_end = range.end;
                self.range_index += 1;
                self.record_index = 0;
            }
            if self.range_index == types.count {
                return Err(ObjectFailure::ObjectTokenMissing);
            }
            Ok(None)
        }
    }

    #[derive(Clone, Copy)]
    enum Phase {
        FindToken,
        WaitForModel { token: TaskToken, polls: u16 },
        PollTask { polls: u16 },
        Delete,
        VerifyDeletion { polls: u16 },
        Terminal(ObjectStatus),
    }

    #[repr(align(16))]
    struct DeleteBuffer([u64; 2]);

    /// Persist one instance in the world source for the life of the attempt.
    /// A failed or unresolved pin is retained in this instance. Leave the
    /// terminal instance in place so a later hit cannot resubmit the create.
    pub struct ObjectTask {
        phase: Phase,
        owner: Option<ScriptOwner>,
        scan: TokenScan,
        holder: [u64; 4],
        delete_buffer: DeleteBuffer,
        last_frame: Option<u32>,
        last_hit_sequence: u64,
        script_misses: u16,
        same_frame_hits: u16,
        snapshot: Option<ObjectSnapshot>,
    }

    impl Default for ObjectTask {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ObjectTask {
        pub const fn new() -> Self {
            Self {
                phase: Phase::FindToken,
                owner: None,
                scan: TokenScan {
                    types: None,
                    range_index: 0,
                    record_index: 0,
                    previous_end: 0,
                    steps: 0,
                },
                holder: [0; 4],
                delete_buffer: DeleteBuffer([0; 2]),
                last_frame: None,
                last_hit_sequence: 0,
                script_misses: 0,
                same_frame_hits: 0,
                snapshot: None,
            }
        }

        pub const fn snapshot(&self) -> Option<ObjectSnapshot> {
            self.snapshot
        }

        /// Run one bounded step on an authenticated hit. The callback must
        /// invoke synchronously on this hit and return `None` on refusal or
        /// fault. Its delete buffer belongs to this task and stays in place
        /// across the call. Returned handles are historical after `SnapshotReady`.
        #[must_use]
        pub fn advance(
            &mut self,
            hit: &VehOwnedHit<'_>,
            mut call: impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
            ped_position: [f32; 3],
        ) -> (ObjectStatus, Option<Handle>) {
            if let Phase::Terminal(status) = self.phase {
                return (status, self.snapshot.map(|snapshot| snapshot.handle));
            }
            let observation = hit.observation();
            let status = if observation.sequence <= self.last_hit_sequence {
                self.status()
            } else {
                self.last_hit_sequence = observation.sequence;
                match self.step(hit, &mut call, ped_position) {
                    Ok(status) => status,
                    Err(failure) => {
                        let status = ObjectStatus::Failed(failure);
                        self.phase = Phase::Terminal(status);
                        status
                    }
                }
            };
            (status, self.snapshot.map(|snapshot| snapshot.handle))
        }

        fn status(&self) -> ObjectStatus {
            match self.phase {
                Phase::FindToken if self.owner.is_none() => ObjectStatus::WaitingForScript,
                Phase::FindToken => ObjectStatus::ScanningProgram,
                Phase::WaitForModel { .. } => ObjectStatus::WaitingForModel,
                Phase::PollTask { .. } => ObjectStatus::WaitingForTask,
                Phase::Delete => ObjectStatus::SnapshotReady,
                Phase::VerifyDeletion { .. } => ObjectStatus::VerifyingDeletion,
                Phase::Terminal(status) => status,
            }
        }

        fn step(
            &mut self,
            hit: &VehOwnedHit<'_>,
            call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
            ped_position: [f32; 3],
        ) -> Result<ObjectStatus, ObjectFailure> {
            let Some(owner) = ScriptOwner::current(hit)
                .filter(|owner| self.owner.is_none_or(|current| current == *owner))
            else {
                return self.wait_for_script();
            };
            let base = hit.loaded_base();
            let size = hit.image_size();
            let types = if matches!(self.phase, Phase::FindToken | Phase::WaitForModel { .. }) {
                // SAFETY: The context was checked on the current owned hit.
                // This helper validates the getter, pin and unpin fingerprints.
                let program = unsafe { vise_program(base, size, owner.context, None) }
                    .ok_or(ObjectFailure::TaskRuntimeUnavailable)?;
                let types =
                    ProgramTypes::read(program).ok_or(ObjectFailure::InvalidProgramTable)?;
                if self.scan.types.is_some_and(|current| types != current) {
                    return self.wait_for_script();
                }
                Some(types)
            } else {
                None
            };
            self.script_misses = 0;

            // One interpreter hit is not one game frame. Use the title's
            // counter for the snapshot, delete and disappearance fences.
            let [frame, _] = invoke(call, Native::GetFrameCount, &[])?;
            let frame = frame as u32;
            if self.last_frame == Some(frame) {
                self.same_frame_hits += 1;
                if self.same_frame_hits >= MAX_SAME_FRAME_HITS {
                    return Err(ObjectFailure::ScriptWaitLimit);
                }
                return Ok(self.status());
            }
            self.last_frame = Some(frame);
            self.same_frame_hits = 0;

            match self.phase {
                Phase::FindToken => {
                    let types = types.ok_or(ObjectFailure::InvalidProgramTable)?;
                    self.owner = Some(owner);
                    self.scan.types = Some(types);
                    if let Some(token) = self.scan.step(types, OBJECT_TASK_TYPE)? {
                        if !boolean(call, Native::IsThisModelAnObject, &[MODEL])? {
                            return Err(ObjectFailure::ModelIsNotAnObject);
                        }
                        self.phase = Phase::WaitForModel { token, polls: 0 };
                    }
                }
                Phase::WaitForModel { token, polls } => {
                    // The fixture uses a verified resident world prop. Borrow
                    // readiness only. A request/release pair could touch the
                    // borrowed game's own streaming registration for this model.
                    if !boolean(call, Native::HasModelLoaded, &[MODEL])? {
                        if polls + 1 >= MAX_MODEL_POLLS {
                            return Err(ObjectFailure::ModelLoadLimit);
                        }
                        self.phase = Phase::WaitForModel {
                            token,
                            polls: polls + 1,
                        };
                        return Ok(self.status());
                    }
                    let types = types.ok_or(ObjectFailure::InvalidProgramTable)?;
                    if !token.still_matches(types, OBJECT_TASK_TYPE)
                        || ScriptOwner::current(hit) != Some(owner)
                    {
                        return Err(ObjectFailure::InvalidProgramTable);
                    }
                    let [xy, z] = spawn_position(ped_position)?.to_cells();
                    // Verified catalog row B5D9… and VISE submit_object_create_task.
                    let args = [MODEL, xy, z, 0, 1, 0, 0, 0, 0, 0, u64::from(token.value)];
                    let [task, _] = invoke(call, Native::CreateObject, &args)?;
                    let task =
                        usize::try_from(task).map_err(|_| ObjectFailure::InvalidTaskPointer)?;
                    if read_at::<0x40>(task, 0).is_none() {
                        return Err(ObjectFailure::InvalidTaskPointer);
                    }
                    if ScriptOwner::current(hit) != Some(owner) {
                        return Err(ObjectFailure::PinFailed);
                    }
                    // SAFETY: The returned script-heap task is used only on
                    // its submission hit, under the same collector and owner.
                    // Holder storage remains in the one-shot task on failure.
                    if !unsafe { vise_pin(base, size, &mut self.holder, task, None) }
                        || self.holder[0] as u32 & 0x8000_000F != 0x8000_0002
                        || (self.holder[0] >> 32) as u32 != owner.script_id
                    {
                        return Err(ObjectFailure::PinFailed);
                    }
                    self.phase = Phase::PollTask { polls: 0 };
                }
                Phase::PollTask { polls } => {
                    let Some(task) = task_result(owner.collector, self.holder[0] as u32) else {
                        if polls + 1 >= MAX_TASK_POLLS {
                            return Err(ObjectFailure::TaskWaitLimit);
                        }
                        self.phase = Phase::PollTask { polls: polls + 1 };
                        return Ok(self.status());
                    };
                    // SAFETY: The terminal record was recovered from this
                    // collector's live strong handle on the submitting script.
                    if !unsafe { vise_unpin(base, size, &mut self.holder, None) } {
                        return Err(ObjectFailure::UnpinFailed);
                    }
                    self.holder = [0; 4];
                    if task.status != 5 || task.error != 0 {
                        return Err(ObjectFailure::TaskRejected {
                            status: task.status,
                            error: task.error,
                        });
                    }
                    let cells = task.handle.to_cells();
                    if cells[0] == 0 {
                        return Err(ObjectFailure::InvalidObjectHandle);
                    }
                    let model = validate_object(call, &cells)?;
                    let v = Vector::from_cells(invoke(
                        call,
                        Native::GetEntityCoords,
                        &[cells[0], cells[1], 1],
                    )?);
                    let position = [v.x, v.y, v.z];
                    if !position.iter().all(|value| value.is_finite()) {
                        return Err(ObjectFailure::InvalidObjectPosition);
                    }
                    self.snapshot = Some(ObjectSnapshot {
                        handle: task.handle,
                        model,
                        position,
                        frame,
                        hit_sequence: hit.observation().sequence,
                    });
                    self.phase = Phase::Delete;
                }
                Phase::Delete => {
                    let snapshot = self.snapshot.ok_or(ObjectFailure::InvalidObjectHandle)?;
                    let cells = snapshot.handle.to_cells();
                    validate_object(call, &cells)?;
                    self.delete_buffer.0 = cells;
                    let pointer = self.delete_buffer.0.as_mut_ptr() as u64;
                    invoke(call, Native::DeleteObject, &[pointer])?;
                    // The handler clears the buffer even on refusal. The
                    // original handle remains in the copied snapshot.
                    if self.delete_buffer.0 != [0; 2] {
                        return Err(ObjectFailure::DeleteHandleNotCleared);
                    }
                    self.phase = Phase::VerifyDeletion { polls: 0 };
                }
                Phase::VerifyDeletion { polls } => {
                    let snapshot = self.snapshot.ok_or(ObjectFailure::InvalidObjectHandle)?;
                    if !boolean(call, Native::DoesEntityExist, &snapshot.handle.to_cells())? {
                        self.phase = Phase::Terminal(ObjectStatus::Deleted);
                    } else if polls + 1 >= MAX_DELETE_POLLS {
                        return Err(ObjectFailure::DeleteVerificationLimit);
                    } else {
                        self.phase = Phase::VerifyDeletion { polls: polls + 1 };
                    }
                }
                Phase::Terminal(_) => {}
            }
            Ok(self.status())
        }

        fn wait_for_script(&mut self) -> Result<ObjectStatus, ObjectFailure> {
            self.script_misses += 1;
            if self.script_misses >= MAX_SCRIPT_MISSES {
                return Err(ObjectFailure::ScriptWaitLimit);
            }
            Ok(ObjectStatus::WaitingForScript)
        }
    }

    #[derive(Clone, Copy)]
    pub(crate) struct TaskResult {
        pub(crate) descriptor: usize,
        pub(crate) script_id: u32,
        pub(crate) status: u8,
        pub(crate) error: u64,
        pub(crate) handle: Handle,
    }

    pub(crate) fn task_result(collector: usize, strong: u32) -> Option<TaskResult> {
        // VISE ped_task_finished bounds the same strong-handle table used by
        // the object task. The slot holds a movable pointer with a pin count.
        let index = ((strong >> 4) & 0x00FF_FFFF) as usize;
        let table = read_at::<16>(collector, 0x1610)?;
        let slots = u64_at(&table, 0) as usize;
        let count = u32_at(&table, 8) as usize;
        let stride = u32_at(&table, 12) as usize;
        if index >= count || count > 65536 || !(8..=4096).contains(&stride) {
            return None;
        }
        let offset = index.checked_mul(stride)?;
        let tagged = u64::from_le_bytes(read_at::<8>(slots, offset)?);
        if tagged >> 56 == 0 {
            return None;
        }
        let address = (tagged & 0x00FF_FFFF_FFFF_FFFF) as usize;
        let task = read_at::<0x40>(address, 0)?;
        if task[0x12] < 5 || u64::from_le_bytes(read_at::<8>(slots, offset)?) != tagged {
            return None;
        }
        Some(TaskResult {
            descriptor: u64_at(&task, 0) as usize,
            script_id: u32_at(&task, 8),
            status: task[0x12],
            error: u64_at(&task, 0x20),
            handle: Handle::new(u64_at(&task, 0x28), u64_at(&task, 0x30)),
        })
    }

    fn validate_object(
        call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
        handle: &[u64; 2],
    ) -> Result<u64, ObjectFailure> {
        if !boolean(call, Native::DoesEntityExist, handle)? {
            return Err(ObjectFailure::ObjectMissing);
        }
        let [model, _] = invoke(call, Native::GetEntityModel, handle)?;
        if model != MODEL {
            return Err(ObjectFailure::ObjectModelMismatch);
        }
        if !boolean(call, Native::DoesEntityBelongToThisScript, handle)? {
            return Err(ObjectFailure::ObjectNotOwned);
        }
        Ok(model)
    }

    fn invoke(
        call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
        native: Native,
        args: &[u64],
    ) -> Result<[u64; 2], ObjectFailure> {
        call(native, args).ok_or(ObjectFailure::NativeCall(native))
    }

    fn boolean(
        call: &mut impl FnMut(Native, &[u64]) -> Option<[u64; 2]>,
        native: Native,
        args: &[u64],
    ) -> Result<bool, ObjectFailure> {
        match invoke(call, native, args)?[0] {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(ObjectFailure::NativeCall(native)),
        }
    }

    fn spawn_position([x, y, z]: [f32; 3]) -> Result<Vector, ObjectFailure> {
        let position = Vector::new(x + 3.5, y, z + 0.5);
        // Use the CREATE_OBJECT bounds. Avoid the below-world ground-search path.
        if !(position.x.abs() < 32768.0
            && position.y.abs() < 32768.0
            && position.z > -200.0
            && position.z < 2700.0)
        {
            return Err(ObjectFailure::InvalidPedPosition);
        }
        Ok(position)
    }

    pub(crate) fn read_at<const N: usize>(base: usize, offset: usize) -> Option<[u8; N]> {
        if base < 0x10000 {
            return None;
        }
        let address = base.checked_add(offset)?;
        let mut bytes = [0u8; N];
        // SAFETY: The helper validates the source range and contains read AVs.
        unsafe { vise_read(address, &mut bytes) }.then_some(bytes)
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
}
