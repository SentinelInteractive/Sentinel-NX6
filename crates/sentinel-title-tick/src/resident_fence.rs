//! Bounded Windows x64 source-removal fence for the resident detour.
//!
//! The snapshot is intentionally conservative: it does not claim to prevent
//! kernel or external-process creation of a thread in this process. A changing,
//! incomplete, or otherwise uncertain snapshot leaves the patch installed.

#![allow(unsafe_code)]

use crate::resident::ResidentError;

const PROCESS_HEADER_BYTES: usize = 0x100;
const PROCESS_ID_OFFSET: usize = 0x50;
const THREAD_ENTRY_BYTES: usize = 0x50;
const THREAD_CREATE_TIME_OFFSET: usize = 0x10;
const THREAD_PROCESS_ID_OFFSET: usize = 0x28;
const THREAD_ID_OFFSET: usize = 0x30;
const MAX_THREADS: usize = 1024;
const MAX_SNAPSHOT_ROUNDS: usize = 8;
const ALLOCATION_PAGE_BYTES: usize = 0x1000;

/// Large enough for ordinary system snapshots, but deliberately fixed so the
/// query can be repeated without allocating after any process thread is held.
const SYSTEM_SNAPSHOT_BYTES: usize = 32 * 1024 * 1024;

#[cfg(all(windows, target_arch = "x86_64"))]
const _: () = {
    use windows_sys::Win32::System::WindowsProgramming::{
        CLIENT_ID, SYSTEM_PROCESS_INFORMATION, SYSTEM_THREAD_INFORMATION,
    };
    assert!(core::mem::size_of::<SYSTEM_PROCESS_INFORMATION>() == PROCESS_HEADER_BYTES);
    assert!(
        core::mem::offset_of!(SYSTEM_PROCESS_INFORMATION, UniqueProcessId) == PROCESS_ID_OFFSET
    );
    assert!(core::mem::size_of::<SYSTEM_THREAD_INFORMATION>() == THREAD_ENTRY_BYTES);
    assert!(
        core::mem::offset_of!(SYSTEM_THREAD_INFORMATION, Reserved1) + 16
            == THREAD_CREATE_TIME_OFFSET
    );
    assert!(
        core::mem::offset_of!(SYSTEM_THREAD_INFORMATION, ClientId)
            + core::mem::offset_of!(CLIENT_ID, UniqueProcess)
            == THREAD_PROCESS_ID_OFFSET
    );
    assert!(
        core::mem::offset_of!(SYSTEM_THREAD_INFORMATION, ClientId)
            + core::mem::offset_of!(CLIENT_ID, UniqueThread)
            == THREAD_ID_OFFSET
    );
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ThreadIdentity {
    tid: u32,
    creation_time: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SnapshotError {
    Truncated,
    Malformed,
    MissingProcess,
    TooManyThreads,
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let field = bytes.get(offset..offset.checked_add(4)?)?;
    Some(u32::from_le_bytes(field.try_into().ok()?))
}

fn read_u64(bytes: &[u8], offset: usize) -> Option<u64> {
    let field = bytes.get(offset..offset.checked_add(8)?)?;
    Some(u64::from_le_bytes(field.try_into().ok()?))
}

/// Parses the x64 SYSTEM_PROCESS_INFORMATION chain into caller-owned storage.
/// `creation_time` is retained with each TID so a TID recycled between rounds
/// cannot be mistaken for the thread object whose handle was suspended.
fn parse_process_snapshot(
    bytes: &[u8],
    process_id: u32,
    skipped_tid: u32,
    output: &mut [ThreadIdentity],
) -> Result<usize, SnapshotError> {
    output.fill(ThreadIdentity::default());
    let mut offset = 0usize;
    let mut found_process = false;
    let mut output_len = 0usize;

    loop {
        let remaining = bytes
            .len()
            .checked_sub(offset)
            .ok_or(SnapshotError::Malformed)?;
        if remaining < PROCESS_HEADER_BYTES {
            return Err(SnapshotError::Truncated);
        }
        let entry = bytes.get(offset..).ok_or(SnapshotError::Truncated)?;
        let next_offset = read_u32(entry, 0).ok_or(SnapshotError::Truncated)? as usize;
        let thread_count = read_u32(entry, 4).ok_or(SnapshotError::Truncated)? as usize;
        let pid = read_u64(entry, PROCESS_ID_OFFSET).ok_or(SnapshotError::Truncated)?;
        let entry_len = if next_offset == 0 {
            remaining
        } else {
            if next_offset < PROCESS_HEADER_BYTES || next_offset > remaining {
                return Err(SnapshotError::Malformed);
            }
            next_offset
        };
        let threads_len = thread_count
            .checked_mul(THREAD_ENTRY_BYTES)
            .ok_or(SnapshotError::Malformed)?;
        let minimum_len = PROCESS_HEADER_BYTES
            .checked_add(threads_len)
            .ok_or(SnapshotError::Malformed)?;
        if minimum_len > entry_len {
            return Err(SnapshotError::Truncated);
        }

        if pid == u64::from(process_id) {
            if found_process {
                return Err(SnapshotError::Malformed);
            }
            found_process = true;
            for thread_index in 0..thread_count {
                let thread_offset = PROCESS_HEADER_BYTES + thread_index * THREAD_ENTRY_BYTES;
                let thread = entry
                    .get(thread_offset..thread_offset + THREAD_ENTRY_BYTES)
                    .ok_or(SnapshotError::Truncated)?;
                let thread_pid =
                    read_u64(thread, THREAD_PROCESS_ID_OFFSET).ok_or(SnapshotError::Truncated)?;
                let tid_value =
                    read_u64(thread, THREAD_ID_OFFSET).ok_or(SnapshotError::Truncated)?;
                if thread_pid != u64::from(process_id) || tid_value > u64::from(u32::MAX) {
                    return Err(SnapshotError::Malformed);
                }
                let tid = tid_value as u32;
                if tid == 0 {
                    return Err(SnapshotError::Malformed);
                }
                if tid == skipped_tid {
                    continue;
                }
                if output_len == output.len() {
                    return Err(SnapshotError::TooManyThreads);
                }
                let identity = ThreadIdentity {
                    tid,
                    creation_time: read_u64(thread, THREAD_CREATE_TIME_OFFSET)
                        .ok_or(SnapshotError::Truncated)?,
                };
                if identity.creation_time == 0
                    || output[..output_len]
                        .iter()
                        .any(|present| present.tid == identity.tid)
                {
                    return Err(SnapshotError::Malformed);
                }
                output[output_len] = identity;
                output_len += 1;
            }
        }

        if next_offset == 0 {
            break;
        }
        offset = offset
            .checked_add(next_offset)
            .ok_or(SnapshotError::Malformed)?;
    }

    if found_process {
        Ok(output_len)
    } else {
        Err(SnapshotError::MissingProcess)
    }
}

fn same_snapshot(left: &[ThreadIdentity], right: &[ThreadIdentity]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .all(|identity| right.iter().any(|candidate| candidate == identity))
}

fn instruction_pointer_blocked(
    ip: usize,
    target: usize,
    target_end: usize,
    allocation: usize,
    allocation_end: usize,
    shim_start: usize,
    shim_end: usize,
) -> bool {
    (target..target_end).contains(&ip)
        || (allocation..allocation_end).contains(&ip)
        || (shim_start..shim_end).contains(&ip)
}

#[cfg(all(windows, target_arch = "x86_64"))]
mod windows_impl {
    use super::*;
    use core::ffi::c_void;
    use core::ptr;
    use core::sync::atomic::{AtomicBool, Ordering};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        CONTEXT, CONTEXT_CONTROL_AMD64, FlushInstructionCache, GetThreadContext, ReadProcessMemory,
    };
    use windows_sys::Win32::System::Memory::{
        MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
        PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_NOACCESS, VirtualProtect, VirtualQuery,
    };
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetProcessIdOfThread,
        GetThreadId, GetThreadTimes, OpenThread, ResumeThread, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
    };

    const SYSTEM_PROCESS_INFORMATION: u32 = 5;
    const SNAPSHOT_OK: i32 = 0;
    const MAX_RESUME_ATTEMPTS: usize = 4;

    // The control worker calls this fence sequentially. Failed cleanup blocks
    // later fresh fences from hiding debt retained by the earlier attempt.
    static CLEANUP_FAILED: AtomicBool = AtomicBool::new(false);

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQuerySystemInformation(
            system_information_class: u32,
            system_information: *mut c_void,
            system_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    #[repr(C, align(16))]
    struct AlignedContext(CONTEXT);

    #[derive(Clone, Copy)]
    struct SuspendedThread {
        handle: HANDLE,
        identity: ThreadIdentity,
        suspended: bool,
    }

    impl SuspendedThread {
        const EMPTY: Self = Self {
            handle: ptr::null_mut(),
            identity: ThreadIdentity {
                tid: 0,
                creation_time: 0,
            },
            suspended: false,
        };
    }

    struct SuspendedThreads {
        entries: Vec<SuspendedThread>,
        len: usize,
        finished: bool,
        // A failed close disqualifies this teardown even if later cleanup succeeds.
        close_failed: bool,
    }

    impl SuspendedThreads {
        fn new() -> Result<Self, ResidentError> {
            let mut entries = Vec::new();
            entries
                .try_reserve_exact(MAX_THREADS)
                .map_err(|_| ResidentError::MemoryAllocation)?;
            entries.resize(MAX_THREADS, SuspendedThread::EMPTY);
            Ok(Self {
                entries,
                len: 0,
                finished: false,
                close_failed: false,
            })
        }

        fn contains(&self, identity: ThreadIdentity) -> bool {
            self.entries[..self.len]
                .iter()
                .any(|entry| entry.identity == identity)
        }

        fn handle_for(&self, identity: ThreadIdentity) -> Option<HANDLE> {
            self.entries[..self.len]
                .iter()
                .find(|entry| entry.identity == identity && entry.suspended)
                .map(|entry| entry.handle)
        }

        fn suspend(&mut self, identity: ThreadIdentity, process_id: u32) -> bool {
            if self.contains(identity) {
                return true;
            }
            if self.len == self.entries.len() {
                return false;
            }
            let access = THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION;
            // SAFETY: the TID was observed in this process's current native
            // system-process snapshot; all resources and storage are prepared.
            let handle = unsafe { OpenThread(access, 0, identity.tid) };
            if handle.is_null() {
                return false;
            }
            // Register ownership before any subsequent check can fail. Cleanup
            // then also accounts for close failures without suspension debt.
            let slot = self.len;
            self.entries[slot] = SuspendedThread {
                handle,
                identity,
                suspended: false,
            };
            self.len += 1;
            if !thread_matches(handle, identity, process_id) {
                return false;
            }
            // SAFETY: this is a non-calling user thread in the current process.
            let previous_count = unsafe { SuspendThread(handle) };
            if previous_count == u32::MAX {
                return false;
            }
            self.entries[slot].suspended = true;

            // The handle binds the observed TID to one thread object. Check its
            // process and creation identity after acquiring our suspend count.
            if !thread_matches(handle, identity, process_id) {
                return false;
            }
            true
        }

        fn resume_all(&mut self) -> bool {
            self.resume_with(
                |handle| {
                    // SAFETY: removes exactly the suspend count this fence
                    // acquired, preserving any previously existing count.
                    unsafe { ResumeThread(handle) }
                },
                |handle| {
                    // SAFETY: every retained handle was opened by this fence.
                    unsafe { CloseHandle(handle) != 0 }
                },
            )
        }

        fn resume_with(
            &mut self,
            mut resume: impl FnMut(HANDLE) -> u32,
            mut close: impl FnMut(HANDLE) -> bool,
        ) -> bool {
            if self.finished {
                return !self.close_failed;
            }
            let mut remaining = 0usize;
            for index in 0..self.len {
                let mut entry = self.entries[index];
                if entry.suspended {
                    if resume(entry.handle) == u32::MAX {
                        self.entries[remaining] = entry;
                        remaining += 1;
                        continue;
                    }
                    entry.suspended = false;
                }
                if !entry.handle.is_null() && !close(entry.handle) {
                    self.close_failed = true;
                    self.entries[remaining] = entry;
                    remaining += 1;
                    continue;
                }
            }
            self.entries[remaining..self.len].fill(SuspendedThread::EMPTY);
            self.len = remaining;
            self.finished = remaining == 0;
            self.finished && !self.close_failed
        }
    }

    impl Drop for SuspendedThreads {
        fn drop(&mut self) {
            if !self.resume_all() {
                CLEANUP_FAILED.store(true, Ordering::Release);
                if self.len != 0 {
                    // Keep the owning handles and their debt even if unwinding
                    // reaches the fallback cleanup before explicit completion.
                    core::mem::forget(core::mem::take(&mut self.entries));
                }
            }
        }
    }

    fn finish_restore_with(
        result: Result<bool, ResidentError>,
        suspended: &mut SuspendedThreads,
        cleanup_failed: &AtomicBool,
        mut release: impl FnMut(&mut SuspendedThreads) -> bool,
    ) -> Result<bool, ResidentError> {
        let mut clean = false;
        for _ in 0..MAX_RESUME_ATTEMPTS {
            clean = release(suspended);
            if suspended.finished {
                break;
            }
        }
        if !clean {
            cleanup_failed.store(true, Ordering::Release);
        }
        if cleanup_failed.load(Ordering::Acquire) {
            Err(ResidentError::PatchRetained)
        } else {
            result
        }
    }

    fn filetime_value(value: FILETIME) -> u64 {
        (u64::from(value.dwHighDateTime) << 32) | u64::from(value.dwLowDateTime)
    }

    fn thread_matches(handle: HANDLE, identity: ThreadIdentity, process_id: u32) -> bool {
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: queries the opened thread into fixed local FILETIMEs.
        unsafe {
            GetProcessIdOfThread(handle) == process_id
                && GetThreadId(handle) == identity.tid
                && GetThreadTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0
                && filetime_value(creation) == identity.creation_time
        }
    }

    fn query_snapshot(
        buffer: &mut [u8],
        process_id: u32,
        skipped_tid: u32,
        output: &mut [ThreadIdentity],
    ) -> Option<usize> {
        let buffer_len = u32::try_from(buffer.len()).ok()?;
        let mut returned_len = 0u32;
        // SAFETY: system information is written into the caller-owned fixed
        // buffer; no pointer into the result is retained after this call.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION,
                buffer.as_mut_ptr().cast(),
                buffer_len,
                &mut returned_len,
            )
        };
        if status < SNAPSHOT_OK || returned_len == 0 || returned_len as usize > buffer.len() {
            return None;
        }
        parse_process_snapshot(
            &buffer[..returned_len as usize],
            process_id,
            skipped_tid,
            output,
        )
        .ok()
    }

    fn snapshots_match(left: &[ThreadIdentity], right: &[ThreadIdentity]) -> bool {
        same_snapshot(left, right)
    }

    #[allow(clippy::too_many_arguments)] // Explicit borrowed buffers avoid allocation while threads are suspended.
    fn frozen_snapshot(
        target: usize,
        allocation: usize,
        allocation_len: usize,
        shim_start: usize,
        shim_end: usize,
        installed: &[u8; 14],
        original: &[u8; 14],
        process_id: u32,
        worker_id: u32,
        buffer: &mut [u8],
        current: &mut [ThreadIdentity],
        next: &mut [ThreadIdentity],
        suspended: &mut SuspendedThreads,
        context: &mut AlignedContext,
        observed: &mut [u8; 14],
    ) -> Result<bool, ResidentError> {
        let target_end = target.checked_add(installed.len());
        let allocation_end = allocation.checked_add(allocation_len);
        let (Some(target_end), Some(allocation_end)) = (target_end, allocation_end) else {
            return Ok(false);
        };
        if target == 0
            || allocation == 0
            || allocation & (ALLOCATION_PAGE_BYTES - 1) != 0
            || allocation_len < ALLOCATION_PAGE_BYTES
            || shim_start == 0
            || shim_start >= shim_end
        {
            return Ok(false);
        }

        let Some(mut current_len) = query_snapshot(buffer, process_id, worker_id, current) else {
            return Ok(false);
        };
        let mut stable = false;
        for _ in 0..MAX_SNAPSHOT_ROUNDS {
            for identity in &current[..current_len] {
                if !suspended.suspend(*identity, process_id) {
                    return Ok(false);
                }
            }
            let Some(next_len) = query_snapshot(buffer, process_id, worker_id, next) else {
                return Ok(false);
            };
            if snapshots_match(&current[..current_len], &next[..next_len]) {
                stable = true;
                current_len = next_len;
                current[..current_len].copy_from_slice(&next[..next_len]);
                break;
            }
            current[..next_len].copy_from_slice(&next[..next_len]);
            current_len = next_len;
        }
        if !stable {
            return Ok(false);
        }

        for identity in &current[..current_len] {
            let Some(handle) = suspended.handle_for(*identity) else {
                return Ok(false);
            };
            context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
            // SAFETY: each queried thread remains suspended via this fence's
            // handle, and CONTEXT storage is 16-byte aligned.
            if unsafe { GetThreadContext(handle, &mut context.0) } == 0 {
                return Ok(false);
            }
            if instruction_pointer_blocked(
                context.0.Rip as usize,
                target,
                target_end,
                allocation,
                allocation_end,
                shim_start,
                shim_end,
            ) {
                return Ok(false);
            }
        }

        if crate::resident::source_active() != 0 {
            return Ok(false);
        }
        let mut region = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: query the committed mapping containing the checked source;
        // no target bytes are dereferenced directly.
        let got = unsafe {
            VirtualQuery(
                target as *const c_void,
                &mut region,
                core::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        let region_start = region.BaseAddress as usize;
        let region_end = region_start.checked_add(region.RegionSize);
        let Some(region_end) = region_end else {
            return Ok(false);
        };
        if got != core::mem::size_of::<MEMORY_BASIC_INFORMATION>()
            || region.State != MEM_COMMIT
            || region_start > target
            || region_end < target_end
            || region.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0
            || !matches!(
                region.Protect & 0xff,
                PAGE_EXECUTE_READ | PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY
            )
        {
            return Ok(false);
        }

        if !read_remote(target, observed) {
            return Ok(false);
        }
        if *observed != *installed {
            return Err(ResidentError::SiteBytesMismatch);
        }
        // Recheck the combined native and Rust source debt at the final point
        // before touching the site. Suspended threads cannot add new debt.
        if crate::resident::source_active() != 0 {
            return Ok(false);
        }

        let mut prior_protection = 0u32;
        // SAFETY: the checked executable entry is writable only while every
        // other user thread is stopped; the exact previous protection is saved.
        if unsafe {
            VirtualProtect(
                target as *const c_void,
                installed.len(),
                PAGE_EXECUTE_READWRITE,
                &mut prior_protection,
            )
        } == 0
        {
            return Err(ResidentError::MemoryProtection);
        }
        if prior_protection != region.Protect {
            return if restore_protection(target, installed.len(), prior_protection) {
                Ok(false)
            } else {
                Err(ResidentError::PatchRetained)
            };
        }

        if crate::resident::source_active() != 0 {
            return if restore_protection(target, installed.len(), prior_protection) {
                Ok(false)
            } else {
                Err(ResidentError::PatchRetained)
            };
        }
        if !read_remote(target, observed) {
            return if restore_protection(target, installed.len(), prior_protection) {
                Ok(false)
            } else {
                Err(ResidentError::PatchRetained)
            };
        }
        if *observed != *installed {
            return if restore_protection(target, installed.len(), prior_protection) {
                Err(ResidentError::SiteBytesMismatch)
            } else {
                Err(ResidentError::PatchRetained)
            };
        }

        // A final caller-buffer query catches creation during the IP/ownership checks.
        let final_len = query_snapshot(buffer, process_id, worker_id, next);
        if final_len.is_none_or(|len| !same_snapshot(&current[..current_len], &next[..len])) {
            return if restore_protection(target, installed.len(), prior_protection) {
                Ok(false)
            } else {
                Err(ResidentError::PatchRetained)
            };
        }
        // SAFETY: fixed-size restoration of the exact bytes whose ownership
        // was checked through ReadProcessMemory while all other threads are held.
        unsafe { ptr::copy_nonoverlapping(original.as_ptr(), target as *mut u8, original.len()) };
        // SAFETY: flush precisely the modified source bytes before any thread resumes.
        let flushed = unsafe {
            FlushInstructionCache(GetCurrentProcess(), target as *const c_void, original.len()) != 0
        };
        let verified = read_remote(target, observed) && *observed == *original;
        let protected = restore_protection(target, installed.len(), prior_protection);
        if flushed && verified && protected {
            Ok(true)
        } else {
            Err(ResidentError::PatchRetained)
        }
    }

    fn read_remote(address: usize, output: &mut [u8; 14]) -> bool {
        let mut read = 0usize;
        // SAFETY: kernel-mediated read of the target process into a fixed
        // local buffer; the target pointer is not dereferenced by Rust.
        unsafe {
            ReadProcessMemory(
                GetCurrentProcess(),
                address as *const c_void,
                output.as_mut_ptr().cast(),
                output.len(),
                &mut read,
            ) != 0
                && read == output.len()
        }
    }

    fn restore_protection(target: usize, len: usize, protection: u32) -> bool {
        let mut observed = 0u32;
        // SAFETY: restore the protection returned by the preceding successful
        // VirtualProtect for this exact source range.
        unsafe {
            VirtualProtect(target as *const c_void, len, protection, &mut observed) != 0
                && observed == PAGE_EXECUTE_READWRITE
        }
    }

    pub(crate) fn try_restore(
        target: usize,
        allocation: usize,
        allocation_len: usize,
        shim_start: usize,
        shim_end: usize,
        installed: &[u8; 14],
        original: &[u8; 14],
    ) -> Result<bool, ResidentError> {
        if CLEANUP_FAILED.load(Ordering::Acquire) {
            return Err(ResidentError::PatchRetained);
        }
        let mut buffer = Vec::new();
        buffer
            .try_reserve_exact(SYSTEM_SNAPSHOT_BYTES)
            .map_err(|_| ResidentError::MemoryAllocation)?;
        buffer.resize(SYSTEM_SNAPSHOT_BYTES, 0u8);
        let mut current = Vec::new();
        current
            .try_reserve_exact(MAX_THREADS)
            .map_err(|_| ResidentError::MemoryAllocation)?;
        current.resize(MAX_THREADS, ThreadIdentity::default());
        let mut next = Vec::new();
        next.try_reserve_exact(MAX_THREADS)
            .map_err(|_| ResidentError::MemoryAllocation)?;
        next.resize(MAX_THREADS, ThreadIdentity::default());
        // GetThreadContext requires aligned storage, prepared before any
        // thread is suspended along with the snapshots and handle table.
        let mut context = AlignedContext(unsafe { core::mem::zeroed() });
        let mut observed = [0u8; 14];
        let mut suspended = SuspendedThreads::new()?;

        // SAFETY: process and calling-thread IDs are OS queries.
        let (process_id, worker_id) = unsafe { (GetCurrentProcessId(), GetCurrentThreadId()) };
        // Own every allocation outside the frozen operation's unwind boundary
        // so a Rust panic follows the same resume/retain policy as an error.
        // Original/title exceptions are never handled by this source fence.
        let result = match catch_unwind(AssertUnwindSafe(|| {
            frozen_snapshot(
                target,
                allocation,
                allocation_len,
                shim_start,
                shim_end,
                installed,
                original,
                process_id,
                worker_id,
                &mut buffer,
                &mut current,
                &mut next,
                &mut suspended,
                &mut context,
                &mut observed,
            )
        })) {
            Ok(result) => result,
            Err(payload) => {
                core::mem::forget(payload);
                Err(ResidentError::PatchRetained)
            }
        };
        let result = finish_restore_with(
            result,
            &mut suspended,
            &CLEANUP_FAILED,
            SuspendedThreads::resume_all,
        );
        if suspended.len != 0 {
            // Keep failed handles rather than closing the only reference to a
            // thread whose suspend count we could not release.
            core::mem::forget(suspended);
            // A still-suspended thread may hold the heap lock. Do not drop
            // these allocations until all threads have actually resumed;
            // uncertainty retains the fixed buffers with the failed handles.
            core::mem::forget(buffer);
            core::mem::forget(current);
            core::mem::forget(next);
        }
        result
    }

    #[cfg(test)]
    mod resume_tests {
        use super::*;
        use std::cell::RefCell;
        use std::ops::{Deref, DerefMut};

        struct FakeThreads(SuspendedThreads);

        impl Deref for FakeThreads {
            type Target = SuspendedThreads;

            fn deref(&self) -> &Self::Target {
                &self.0
            }
        }

        impl DerefMut for FakeThreads {
            fn deref_mut(&mut self) -> &mut Self::Target {
                &mut self.0
            }
        }

        impl Drop for FakeThreads {
            fn drop(&mut self) {
                // Fake handles must not reach the OS, even after a failed assertion.
                self.0.entries.fill(SuspendedThread::EMPTY);
                self.0.len = 0;
                self.0.finished = true;
                self.0.close_failed = false;
            }
        }

        fn fake_threads() -> FakeThreads {
            let mut threads = SuspendedThreads::new().unwrap();
            for slot in 0..3 {
                threads.entries[slot] = SuspendedThread {
                    handle: (slot + 1) as HANDLE,
                    identity: ThreadIdentity {
                        tid: slot as u32 + 10,
                        creation_time: slot as u64 + 100,
                    },
                    suspended: true,
                };
            }
            threads.len = 3;
            FakeThreads(threads)
        }

        struct ThreadModel {
            suspend_counts: [u32; 3],
            open: [bool; 3],
            resume_failures: [usize; 3],
            close_failures: [usize; 3],
            resumed: Vec<usize>,
            closed: Vec<usize>,
        }

        impl ThreadModel {
            fn new(resume_failures: [usize; 3], close_failures: [usize; 3]) -> Self {
                Self {
                    // Each count includes the one acquired by this fence.
                    suspend_counts: [1, 4, 8],
                    open: [true; 3],
                    resume_failures,
                    close_failures,
                    resumed: Vec::new(),
                    closed: Vec::new(),
                }
            }

            fn resume(&mut self, handle: HANDLE) -> u32 {
                let value = handle as usize;
                let slot = value - 1;
                assert!(self.open[slot], "resume of a closed handle");
                self.resumed.push(value);
                if self.resume_failures[slot] != 0 {
                    self.resume_failures[slot] -= 1;
                    return u32::MAX;
                }
                let previous = self.suspend_counts[slot];
                assert!(
                    previous != 0,
                    "extra resume would release another owner's count"
                );
                self.suspend_counts[slot] -= 1;
                previous
            }

            fn close(&mut self, handle: HANDLE) -> bool {
                let value = handle as usize;
                let slot = value - 1;
                assert!(self.open[slot], "double close");
                self.closed.push(value);
                if self.close_failures[slot] != 0 {
                    self.close_failures[slot] -= 1;
                    return false;
                }
                self.open[slot] = false;
                true
            }
        }

        fn retained(threads: &SuspendedThreads) -> Vec<(usize, u32, u64, bool)> {
            threads.entries[..threads.len]
                .iter()
                .map(|entry| {
                    (
                        entry.handle as usize,
                        entry.identity.tid,
                        entry.identity.creation_time,
                        entry.suspended,
                    )
                })
                .collect()
        }

        #[test]
        fn failed_resume_retains_only_its_handle_and_retries_without_double_resume() {
            let mut threads = fake_threads();
            let mut resumed = Vec::new();
            let mut closed = Vec::new();
            assert!(!threads.resume_with(
                |handle| {
                    resumed.push(handle as usize);
                    if handle as usize == 2 { u32::MAX } else { 1 }
                },
                |handle| {
                    closed.push(handle as usize);
                    true
                }
            ));
            assert_eq!(resumed, [1, 2, 3]);
            assert_eq!(closed, [1, 3]);
            assert_eq!(threads.len, 1);
            assert!(!threads.finished);
            assert!(threads.entries[0].suspended);
            assert_eq!(threads.entries[0].handle as usize, 2);
            assert!(threads.resume_with(
                |handle| {
                    resumed.push(handle as usize);
                    // A prior suspend count greater than one is preserved: this
                    // fence removes its own count exactly once, never drains it.
                    4
                },
                |handle| {
                    closed.push(handle as usize);
                    true
                }
            ));
            assert_eq!(resumed, [1, 2, 3, 2]);
            assert_eq!(closed, [1, 3, 2]);
            assert_eq!(threads.len, 0);
            assert!(threads.finished);
            assert!(
                threads.resume_with(|_| panic!("already resumed"), |_| panic!("already closed"))
            );
        }

        #[test]
        fn repeated_resume_failure_never_becomes_a_finished_success() {
            let mut threads = fake_threads();
            for _ in 0..2 {
                assert!(
                    !threads
                        .resume_with(|_| u32::MAX, |_| panic!("suspended handle must stay open"))
                );
                assert_eq!(threads.len, 3);
                assert!(!threads.finished);
                assert!(
                    threads.entries[..threads.len]
                        .iter()
                        .all(|entry| entry.suspended)
                );
            }
            assert!(threads.resume_with(|_| 1, |_| true));
        }

        #[test]
        fn close_failure_stays_failed_after_close_retry_and_never_resumes_twice() {
            let mut threads = fake_threads();
            assert!(!threads.resume_with(|_| 1, |handle| handle as usize != 2));
            assert_eq!(threads.len, 1);
            assert!(!threads.entries[0].suspended);
            assert_eq!(threads.entries[0].handle as usize, 2);
            assert!(!threads.finished);
            assert!(
                !threads.resume_with(|_| panic!("successful resume must not repeat"), |_| true)
            );
            assert!(threads.finished);
            assert_eq!(threads.len, 0);
            assert!(
                !threads.resume_with(|_| panic!("already resumed"), |_| panic!("already closed"))
            );
        }

        #[test]
        fn mixed_resume_and_close_failures_preserve_each_count_and_identity() {
            let mut threads = fake_threads();
            let model = RefCell::new(ThreadModel::new([0, 1, 0], [2, 1, 0]));
            for expected in [
                vec![(1, 10, 100, false), (2, 11, 101, true)],
                vec![(1, 10, 100, false), (2, 11, 101, false)],
            ] {
                assert!(!threads.resume_with(
                    |handle| model.borrow_mut().resume(handle),
                    |handle| model.borrow_mut().close(handle),
                ));
                assert_eq!(retained(&threads), expected);
                assert!(!threads.finished);
            }
            assert!(!threads.resume_with(
                |handle| model.borrow_mut().resume(handle),
                |handle| model.borrow_mut().close(handle),
            ));
            assert!(threads.finished);
            assert!(retained(&threads).is_empty());
            let model = model.into_inner();
            assert_eq!(model.suspend_counts, [0, 3, 7]);
            assert_eq!(model.open, [false; 3]);
            assert_eq!(model.resumed, [1, 2, 3, 2]);
            assert_eq!(model.closed, [1, 3, 1, 2, 1, 2]);
            assert!(
                !threads.resume_with(|_| panic!("already resumed"), |_| panic!("already closed"))
            );
        }

        #[test]
        fn successful_resume_preserves_preexisting_suspend_counts_and_is_idempotent() {
            let mut threads = fake_threads();
            let model = RefCell::new(ThreadModel::new([0; 3], [0; 3]));
            assert!(threads.resume_with(
                |handle| model.borrow_mut().resume(handle),
                |handle| model.borrow_mut().close(handle),
            ));
            assert_eq!(model.borrow().suspend_counts, [0, 3, 7]);
            assert_eq!(model.borrow().resumed, [1, 2, 3]);
            assert_eq!(model.borrow().closed, [1, 2, 3]);
            for _ in 0..2 {
                assert!(
                    threads
                        .resume_with(|_| panic!("already resumed"), |_| panic!("already closed"))
                );
            }
            assert_eq!(model.borrow().suspend_counts, [0, 3, 7]);
        }

        #[test]
        fn empty_thread_set_finishes_without_resume_or_close() {
            let mut threads = SuspendedThreads::new().unwrap();
            for _ in 0..3 {
                assert!(threads.resume_with(|_| panic!("no thread"), |_| panic!("no handle")));
                assert!(threads.finished);
                assert_eq!(threads.len, 0);
            }
        }

        #[test]
        fn restore_cleanup_retries_first_and_repeated_resume_failures_without_double_resume() {
            for (failures, expected_attempts, expected_resumed) in [
                (1, 2, vec![1, 2, 3, 2]),
                (2, 3, vec![1, 2, 3, 2, 2]),
                (3, 4, vec![1, 2, 3, 2, 2, 2]),
            ] {
                let mut threads = fake_threads();
                let model = RefCell::new(ThreadModel::new([0, failures, 0], [0; 3]));
                let failed = AtomicBool::new(false);
                let mut attempts = 0;
                assert_eq!(
                    finish_restore_with(Ok(true), &mut threads, &failed, |threads| {
                        attempts += 1;
                        threads.resume_with(
                            |handle| model.borrow_mut().resume(handle),
                            |handle| model.borrow_mut().close(handle),
                        )
                    }),
                    Ok(true)
                );
                assert_eq!(attempts, expected_attempts);
                assert!(!failed.load(Ordering::Acquire));
                assert!(threads.finished);
                assert!(retained(&threads).is_empty());
                let model = model.into_inner();
                assert_eq!(model.suspend_counts, [0, 3, 7]);
                assert_eq!(model.resumed, expected_resumed);
                assert_eq!(model.closed, [1, 3, 2]);
                assert_eq!(model.open, [false; 3]);
                assert_eq!(
                    finish_restore_with(Ok(true), &mut threads, &failed, |threads| {
                        threads.resume_with(
                            |_| panic!("already resumed"),
                            |_| panic!("already closed"),
                        )
                    }),
                    Ok(true)
                );
            }
        }

        #[test]
        fn restore_cleanup_retains_exhausted_resume_debt_and_latches_failure() {
            for restored in [Ok(true), Ok(false), Err(ResidentError::SiteBytesMismatch)] {
                let mut threads = fake_threads();
                let model = RefCell::new(ThreadModel::new([0, usize::MAX, 0], [0; 3]));
                let failed = AtomicBool::new(false);
                let mut attempts = 0;
                assert_eq!(
                    finish_restore_with(restored, &mut threads, &failed, |threads| {
                        attempts += 1;
                        threads.resume_with(
                            |handle| model.borrow_mut().resume(handle),
                            |handle| model.borrow_mut().close(handle),
                        )
                    }),
                    Err(ResidentError::PatchRetained)
                );
                assert_eq!(attempts, 4, "cleanup must exhaust its bounded retry budget");
                assert_eq!(retained(&threads), [(2, 11, 101, true)]);
                assert!(!threads.finished);
                assert!(failed.load(Ordering::Acquire));
                assert_eq!(model.borrow().suspend_counts, [0, 4, 7]);
                assert_eq!(model.borrow().open, [false, true, false]);
                assert_eq!(model.borrow().resumed, [1, 2, 3, 2, 2, 2]);
                assert_eq!(model.borrow().closed, [1, 3]);

                // Later release of the debt cannot qualify this failed teardown.
                model.borrow_mut().resume_failures = [0; 3];
                assert_eq!(
                    finish_restore_with(Ok(true), &mut threads, &failed, |threads| {
                        threads.resume_with(
                            |handle| model.borrow_mut().resume(handle),
                            |handle| model.borrow_mut().close(handle),
                        )
                    }),
                    Err(ResidentError::PatchRetained)
                );
                assert!(threads.finished);
                assert!(retained(&threads).is_empty());
                assert_eq!(model.borrow().suspend_counts, [0, 3, 7]);
                assert_eq!(model.borrow().resumed, [1, 2, 3, 2, 2, 2, 2]);
                assert_eq!(model.borrow().closed, [1, 3, 2]);
            }
        }

        #[test]
        fn restore_cleanup_handles_mixed_failures_but_keeps_close_failure_sticky() {
            let mut threads = fake_threads();
            let model = RefCell::new(ThreadModel::new([0, 1, 0], [2, 1, 0]));
            let failed = AtomicBool::new(false);
            let mut attempts = 0;
            assert_eq!(
                finish_restore_with(Ok(true), &mut threads, &failed, |threads| {
                    attempts += 1;
                    threads.resume_with(
                        |handle| model.borrow_mut().resume(handle),
                        |handle| model.borrow_mut().close(handle),
                    )
                }),
                Err(ResidentError::PatchRetained)
            );
            assert_eq!(attempts, 3);
            assert!(failed.load(Ordering::Acquire));
            assert!(threads.finished);
            assert!(retained(&threads).is_empty());
            let model = model.into_inner();
            assert_eq!(model.suspend_counts, [0, 3, 7]);
            assert_eq!(model.resumed, [1, 2, 3, 2]);
            assert_eq!(model.closed, [1, 3, 1, 2, 1, 2]);
            assert_eq!(model.open, [false; 3]);
            assert_eq!(
                finish_restore_with(Ok(true), &mut threads, &failed, |threads| {
                    threads.resume_with(|_| panic!("already resumed"), |_| panic!("already closed"))
                }),
                Err(ResidentError::PatchRetained)
            );
        }

        #[test]
        fn restore_cleanup_preserves_opened_only_handle_on_close_failure() {
            let mut threads = fake_threads();
            threads.entries[0].suspended = false;
            let model = RefCell::new(ThreadModel::new([0; 3], [usize::MAX, 0, 0]));
            model.borrow_mut().suspend_counts[0] = 3;
            let failed = AtomicBool::new(false);
            let mut attempts = 0;
            assert_eq!(
                finish_restore_with(Ok(false), &mut threads, &failed, |threads| {
                    attempts += 1;
                    threads.resume_with(
                        |handle| model.borrow_mut().resume(handle),
                        |handle| model.borrow_mut().close(handle),
                    )
                }),
                Err(ResidentError::PatchRetained)
            );
            assert_eq!(attempts, 4);
            assert_eq!(retained(&threads), [(1, 10, 100, false)]);
            assert!(!threads.finished);
            assert!(failed.load(Ordering::Acquire));
            assert_eq!(model.borrow().suspend_counts, [3, 3, 7]);
            assert_eq!(model.borrow().resumed, [2, 3]);
            assert_eq!(model.borrow().closed, [1, 2, 3, 1, 1, 1]);
            assert_eq!(model.borrow().open, [true, false, false]);
        }

        #[test]
        fn restore_cleanup_preserves_restore_result_after_clean_release() {
            for restored in [Ok(true), Ok(false), Err(ResidentError::SiteBytesMismatch)] {
                let mut threads = fake_threads();
                let model = RefCell::new(ThreadModel::new([0; 3], [0; 3]));
                let failed = AtomicBool::new(false);
                let mut attempts = 0;
                assert_eq!(
                    finish_restore_with(restored, &mut threads, &failed, |threads| {
                        attempts += 1;
                        threads.resume_with(
                            |handle| model.borrow_mut().resume(handle),
                            |handle| model.borrow_mut().close(handle),
                        )
                    }),
                    restored
                );
                assert_eq!(attempts, 1);
                assert!(!failed.load(Ordering::Acquire));
                assert!(threads.finished);
                assert_eq!(model.borrow().suspend_counts, [0, 3, 7]);
            }
        }
    }
}

#[cfg(all(windows, target_arch = "x86_64"))]
pub(super) use windows_impl::try_restore;

#[cfg(not(all(windows, target_arch = "x86_64")))]
pub(super) fn try_restore(
    _target: usize,
    _allocation: usize,
    _allocation_len: usize,
    _shim_start: usize,
    _shim_end: usize,
    _installed: &[u8; 14],
    _original: &[u8; 14],
) -> Result<bool, ResidentError> {
    Err(ResidentError::UnsupportedPlatform)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_u32(bytes: &mut [u8], offset: usize, value: u32) {
        bytes[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }

    fn set_u64(bytes: &mut [u8], offset: usize, value: u64) {
        bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
    }

    fn fixture(process_id: u32, threads: &[(u32, u64)]) -> Vec<u8> {
        let process_len = PROCESS_HEADER_BYTES + THREAD_ENTRY_BYTES * threads.len();
        let other_process_len = PROCESS_HEADER_BYTES;
        let mut bytes = vec![0u8; other_process_len + process_len];
        set_u32(&mut bytes, 0, other_process_len as u32);
        set_u32(&mut bytes, 4, 0);
        set_u64(&mut bytes, PROCESS_ID_OFFSET, 7);
        let process = other_process_len;
        set_u32(&mut bytes, process, 0);
        set_u32(&mut bytes, process + 4, threads.len() as u32);
        set_u64(
            &mut bytes,
            process + PROCESS_ID_OFFSET,
            u64::from(process_id),
        );
        for (index, (tid, created)) in threads.iter().copied().enumerate() {
            let thread = process + PROCESS_HEADER_BYTES + index * THREAD_ENTRY_BYTES;
            set_u64(&mut bytes, thread + THREAD_CREATE_TIME_OFFSET, created);
            set_u64(
                &mut bytes,
                thread + THREAD_PROCESS_ID_OFFSET,
                u64::from(process_id),
            );
            set_u64(&mut bytes, thread + THREAD_ID_OFFSET, u64::from(tid));
        }
        bytes
    }

    #[test]
    fn parser_extracts_own_threads_and_skips_the_calling_worker() {
        let bytes = fixture(42, &[(100, 900), (101, 901)]);
        let mut output = [ThreadIdentity::default(); 4];
        let count = parse_process_snapshot(&bytes, 42, 100, &mut output).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            output[0],
            ThreadIdentity {
                tid: 101,
                creation_time: 901
            }
        );
    }

    #[test]
    fn parser_rejects_truncated_headers_and_thread_arrays() {
        let mut output = [ThreadIdentity::default(); 4];
        assert_eq!(
            parse_process_snapshot(&[0u8; PROCESS_HEADER_BYTES - 1], 42, 100, &mut output),
            Err(SnapshotError::Truncated)
        );
        let mut bytes = fixture(42, &[(100, 900)]);
        bytes.truncate(bytes.len() - 1);
        assert_eq!(
            parse_process_snapshot(&bytes, 42, 999, &mut output),
            Err(SnapshotError::Truncated)
        );
    }

    #[test]
    fn parser_rejects_duplicate_ids_and_capacity_overflow() {
        let mut output = [ThreadIdentity::default(); 2];
        let duplicate = fixture(42, &[(100, 900), (100, 900)]);
        assert_eq!(
            parse_process_snapshot(&duplicate, 42, 999, &mut output),
            Err(SnapshotError::Malformed)
        );
        let too_many = fixture(42, &[(100, 900), (101, 901)]);
        assert_eq!(
            parse_process_snapshot(&too_many, 42, 999, &mut output[..1]),
            Err(SnapshotError::TooManyThreads)
        );
    }

    #[test]
    fn convergence_compares_thread_creation_identity_as_an_unordered_set() {
        let first = [
            ThreadIdentity {
                tid: 4,
                creation_time: 40,
            },
            ThreadIdentity {
                tid: 5,
                creation_time: 50,
            },
        ];
        let same = [first[1], first[0]];
        let recycled_tid = [
            ThreadIdentity {
                tid: 4,
                creation_time: 41,
            },
            ThreadIdentity {
                tid: 5,
                creation_time: 50,
            },
        ];
        assert!(same_snapshot(&first, &same));
        assert!(!same_snapshot(&first, &recycled_tid));
        assert!(!same_snapshot(&first, &first[..1]));
    }

    #[test]
    fn instruction_pointer_intervals_block_source_allocation_and_whole_shim() {
        let blocks =
            |ip| instruction_pointer_blocked(ip, 0x1000, 0x100e, 0x2000, 0x3000, 0x4000, 0x4100);
        assert!(blocks(0x1000));
        assert!(blocks(0x100d));
        assert!(!blocks(0x100e));
        assert!(blocks(0x2000));
        assert!(blocks(0x2fff));
        assert!(!blocks(0x3000));
        assert!(blocks(0x4000));
        assert!(blocks(0x40ff));
        assert!(!blocks(0x4100));
    }
}
