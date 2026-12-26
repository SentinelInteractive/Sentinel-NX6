use crate::call_readonly;
use sentinel_plugin_abi::{GTA6_NATIVE_MAX_ARGS, GTA6_NATIVE_MAX_RET, HOST_STATUS_BAD_STATE, HOST_STATUS_BOUNDS, HOST_STATUS_CANCELLED, HOST_STATUS_INVALID_ARG, HOST_STATUS_OK, HOST_STATUS_TIMEOUT, HOST_STATUS_WOULD_DEADLOCK};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvokeStatus {
    Ok,
    Timeout,
    Cancelled,
    BadState,
    InvalidArg,
    Bounds,
    CallError(i32),
}

impl InvokeStatus {
    /// Host ABI status code.
    /// 0 = ok. Negative = error.
    /// Stable codes used by this queue:
    ///  -10 = timeout (queued work will not start; admitted work may still run)
    ///  -11 = cancelled (queued work will not start; admitted work is not interrupted)
    /// Neither status proves non-execution or makes a retry safe.
    ///  -12 = would deadlock (caller is the VM/drainer thread)
    ///  -13 = VM thread violation
    /// Other negative values come from call_readonly / bounds validation.
    pub fn to_host_status(self) -> i32 {
        match self {
            InvokeStatus::Ok => HOST_STATUS_OK,
            InvokeStatus::Timeout => HOST_STATUS_TIMEOUT,
            InvokeStatus::Cancelled => HOST_STATUS_CANCELLED,
            InvokeStatus::BadState => HOST_STATUS_BAD_STATE,
            InvokeStatus::InvalidArg => HOST_STATUS_INVALID_ARG,
            InvokeStatus::Bounds => HOST_STATUS_BOUNDS,
            InvokeStatus::CallError(c) => c,
        }
    }
}

#[derive(Clone, Copy)]
struct InvokeRequest {
    target_rva: u32,
    args: [u64; GTA6_NATIVE_MAX_ARGS as usize],
    arg_count: u32,
    ret_count: u32,
    done: bool,
    cancelled: bool,
    waiter_attached: bool,
    status: InvokeStatus,
    ret: [u64; GTA6_NATIVE_MAX_RET as usize],
}

struct QueueInner {
    queue: VecDeque<usize>,
    reqs: Vec<Option<InvokeRequest>>,
    next_id: usize,
    cancelled_all: bool,
    inflight: Option<usize>,
    draining: bool,
}

thread_local! {
    static VM_DRAIN_CONTEXT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Diagnostic software marker only. It does not authenticate a title thread,
/// exact build, TLS, script context, or activation and cannot enable title calls.
pub fn mark_vm_drain_context() {
    VM_DRAIN_CONTEXT.with(|c| c.set(true));
}

pub fn is_vm_drain_context() -> bool {
    VM_DRAIN_CONTEXT.with(|c| c.get())
}

/// RAII guard used by tests.
pub struct VmDrainGuard {
    prev: bool,
}

impl VmDrainGuard {
    pub fn enter() -> Self {
        let prev = VM_DRAIN_CONTEXT.with(|c| {
            let prev = c.get();
            c.set(true);
            prev
        });
        Self { prev }
    }
}

impl Drop for VmDrainGuard {
    fn drop(&mut self) {
        VM_DRAIN_CONTEXT.with(|c| c.set(self.prev));
    }
}

pub struct NativeInvokeQueue {
    inner: Mutex<QueueInner>,
    cv: Condvar,
}

struct DrainGuard<'a>(&'a NativeInvokeQueue);

impl Drop for DrainGuard<'_> {
    fn drop(&mut self) {
        let mut g = match self.0.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        g.draining = false;
        self.0.cv.notify_all();
    }
}

impl NativeInvokeQueue {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(QueueInner {
                queue: VecDeque::new(),
                reqs: Vec::new(),
                next_id: 0,
                cancelled_all: false,
                inflight: None,
                draining: false,
            }),
            cv: Condvar::new(),
        }
    }

    /// True when the current thread is executing inside a VM drain context.
    pub fn is_vm_thread(&self) -> bool {
        is_vm_drain_context()
    }

    pub(crate) fn is_closed(&self) -> bool {
        match self.inner.lock() {
            Ok(inner) => inner.cancelled_all,
            Err(poisoned) => poisoned.into_inner().cancelled_all,
        }
    }

    /// Permanently close the queue and cancel queued/in-flight requests.
    /// Waiters are woken.
    /// An in-flight request that has already started executing cannot be
    /// interrupted, but its result will not be committed. Its waiter completes
    /// after the call finishes, unless the waiter's timeout expires first.
    pub fn cancel_all(&self) {
        let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        g.cancelled_all = true;
        let ids: Vec<usize> = g.queue.drain(..).collect();
        for id in ids {
            if let Some(Some(r)) = g.reqs.get_mut(id) {
                if !r.done {
                    r.cancelled = true;
                    r.done = true;
                    r.status = InvokeStatus::Cancelled;
                }
            }
        }
        if let Some(id) = g.inflight {
            if let Some(Some(r)) = g.reqs.get_mut(id) {
                if !r.done {
                    r.cancelled = true;
                    r.status = InvokeStatus::Cancelled;
                }
            }
        }
        self.cv.notify_all();
    }

    pub fn invoke(
        &self,
        target_rva: u32,
        script_ctx: *mut c_void,
        args_ptr: *const u64,
        arg_count: u32,
        out_ret: *mut u64,
        ret_count: u32,
        timeout: Duration,
    ) -> InvokeStatus {
        // Self-invoke on VM/drainer thread would deadlock (we would wait for ourselves).
        if self.is_vm_thread() {
            return InvokeStatus::CallError(HOST_STATUS_WOULD_DEADLOCK);
        }
        if !script_ctx.is_null() {
            return InvokeStatus::InvalidArg;
        }
        if arg_count > GTA6_NATIVE_MAX_ARGS || ret_count > GTA6_NATIVE_MAX_RET {
            return InvokeStatus::Bounds;
        }
        if arg_count > 0 && args_ptr.is_null() {
            return InvokeStatus::InvalidArg;
        }
        if ret_count > 0 && out_ret.is_null() {
            return InvokeStatus::InvalidArg;
        }
        let mut args = [0u64; GTA6_NATIVE_MAX_ARGS as usize];
        for i in 0..(arg_count as usize) {
            args[i] = unsafe { *args_ptr.add(i) };
        }
        let id = {
            let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
            if g.cancelled_all {
                return InvokeStatus::Cancelled;
            }
            let id = g.next_id;
            g.next_id = g.next_id.saturating_add(1);
            if id >= g.reqs.len() { g.reqs.resize_with(id + 1, || None); }
            g.reqs[id] = Some(InvokeRequest {
                target_rva,
                args,
                arg_count,
                ret_count,
                done: false,
                cancelled: false,
                waiter_attached: true,
                status: InvokeStatus::BadState,
                ret: [0u64; GTA6_NATIVE_MAX_RET as usize],
            });
            g.queue.push_back(id);
            id
        };
        self.cv.notify_all();

        let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let (done, status, ret, cancelled) = {
                let r = g.reqs.get(id).and_then(|r| r.as_ref());
                match r {
                    Some(r) => (r.done, r.status, r.ret, r.cancelled),
                    None => return InvokeStatus::BadState,
                }
            };
            if done {
                // Copy result only for a successful, non-cancelled execution.
                if !cancelled && status == InvokeStatus::Ok && ret_count > 0 {
                    for i in 0..(ret_count as usize) {
                        unsafe { *out_ret.add(i) = ret[i]; }
                    }
                }
                if let Some(Some(r)) = g.reqs.get_mut(id) {
                    r.waiter_attached = false;
                }
                // The drainer owns the slot until admitted work has finished.
                if g.inflight != Some(id) {
                    if let Some(slot) = g.reqs.get_mut(id) { *slot = None; }
                }
                self.cv.notify_all();
                return status;
            }
            let now = std::time::Instant::now();
            if now >= deadline {
                // Remove queued work before returning. An admitted call may still
                // be executing, using only the drainer's argument/return copies.
                if let Some(pos) = g.queue.iter().position(|&x| x == id) {
                    g.queue.remove(pos);
                }
                let was_inflight = g.inflight == Some(id);
                if let Some(Some(r)) = g.reqs.get_mut(id) {
                    r.cancelled = true;
                    r.done = true;
                    r.status = InvokeStatus::Timeout;
                    r.waiter_attached = false;
                }
                if !was_inflight {
                    if let Some(slot) = g.reqs.get_mut(id) { *slot = None; }
                }
                self.cv.notify_all();
                return InvokeStatus::Timeout;
            }
            let rem = deadline.saturating_duration_since(now);
            let (ng, _) = match self.cv.wait_timeout(g, rem) {
                Ok(v) => v,
                Err(p) => p.into_inner(),
            };
            g = ng;
        }
    }

    pub fn drain(&self, live_script_ctx: *mut c_void, title_base: usize) -> u32 {
        self.drain_with(live_script_ctx, title_base, &mut |target_rva, use_ctx, args_ptr, ret_ptr, arg_count, ret_count| {
            call_readonly(title_base, target_rva, use_ctx, args_ptr, ret_ptr, arg_count, ret_count)
        })
    }

    /// Explicit callback injection for offline queue/lifecycle fixtures. This
    /// provides no title target resolver or authenticated execution authority.
    pub fn drain_with<F>(&self, live_script_ctx: *mut c_void, _title_base: usize, call: &mut F) -> u32
    where
        F: FnMut(u32, *mut c_void, *mut u64, *mut u64, u32, u32) -> Result<(), crate::NativeCallError>,
    {
        let _context = VmDrainGuard::enter();
        {
            let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
            if g.draining { return 0; }
            g.draining = true;
        }
        let _drain = DrainGuard(self);
        let mut drained: u32 = 0;
        loop {
            let (id, target_rva, mut local_args, arg_count, ret_count) = {
                let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
                let mut found = None;
                while let Some(id) = g.queue.pop_front() {
                    let r = g.reqs.get(id).and_then(|r| r.as_ref());
                    let skip = match r {
                        Some(r) => r.cancelled || r.done,
                        None => true,
                    };
                    if skip {
                        if let Some(Some(r)) = g.reqs.get_mut(id) {
                            if !r.waiter_attached { g.reqs[id] = None; }
                        }
                        continue;
                    }
                    found = Some(id);
                    break;
                }
                let Some(id) = found else { break; };
                let Some(r) = g.reqs.get(id).and_then(|r| r.as_ref()) else { continue; };
                let data = (id, r.target_rva, r.args, r.arg_count, r.ret_count);
                // Dequeue is admission: cancellation after this point cannot
                // promise that the native will not run.
                g.inflight = Some(id);
                data
            };

            // Recheck cancellation immediately before calling the native.
            {
                let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
                let cancelled = g.reqs.get(id).and_then(|r| r.as_ref()).map(|r| r.cancelled || r.done).unwrap_or(true);
                if cancelled {
                    g.inflight = None;
                    if let Some(Some(r)) = g.reqs.get_mut(id) {
                        if !r.done {
                            r.status = InvokeStatus::Cancelled;
                            r.done = true;
                        }
                        if !r.waiter_attached { g.reqs[id] = None; }
                    }
                    self.cv.notify_all();
                    continue;
                }
            }

            let use_ctx = live_script_ctx;
            let mut local_ret = [0u64; GTA6_NATIVE_MAX_RET as usize];
            let args_ptr = if arg_count > 0 { local_args.as_mut_ptr() } else { std::ptr::null_mut() };
            let ret_ptr = if ret_count > 0 { local_ret.as_mut_ptr() } else { std::ptr::null_mut() };
            let call_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                call(target_rva, use_ctx, args_ptr, ret_ptr, arg_count, ret_count)
            }));
            let call_res = match call_res {
                Ok(r) => r,
                Err(_) => Err(crate::NativeCallError::Panicked),
            };

            let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
            if let Some(Some(r)) = g.reqs.get_mut(id) {
                if !r.done {
                    if !r.cancelled {
                        match call_res {
                            Ok(()) => { r.status = InvokeStatus::Ok; r.ret = local_ret; }
                            Err(e) => { r.status = InvokeStatus::CallError(map_native_err(e)); }
                        }
                        drained = drained.saturating_add(1);
                    }
                    r.done = true;
                }
            }
            if g.inflight == Some(id) { g.inflight = None; }
            // Errors and cancellation outcomes belong to the waiter just as results do.
            let should_clear = g.reqs.get(id).and_then(|r| r.as_ref()).map(|r| !r.waiter_attached).unwrap_or(true);
            if should_clear {
                if let Some(slot) = g.reqs.get_mut(id) { *slot = None; }
            }
            self.cv.notify_all();
        }
        drained
    }

    pub fn pending_len(&self) -> usize {
        let g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        g.queue.len()
    }

    /// Wait for admitted native work and invoke waiters to release the queue.
    /// Call `cancel_all` first when using this to quiesce shutdown. A waiter
    /// timing out does not mean its native call has finished.
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let deadline = std::time::Instant::now() + timeout;
        let mut g = match self.inner.lock() { Ok(g) => g, Err(p) => p.into_inner() };
        loop {
            if !g.draining && g.inflight.is_none() && !g.reqs.iter().flatten().any(|r| r.waiter_attached) {
                return true;
            }
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() { return false; }
            g = match self.cv.wait_timeout(g, remaining) {
                Ok((g, _)) => g,
                Err(p) => p.into_inner().0,
            };
        }
    }
}

impl Default for NativeInvokeQueue {
    fn default() -> Self { Self::new() }
}

pub(crate) fn map_native_err(e: crate::NativeCallError) -> i32 {
    match e {
        crate::NativeCallError::NullArgs => -6,
        crate::NativeCallError::NullRet => -7,
        crate::NativeCallError::NullScriptCtx => -3,
        crate::NativeCallError::BadArgCount => -4,
        crate::NativeCallError::BadRetCount => -5,
        crate::NativeCallError::TargetNotAllowlisted => -1,
        crate::NativeCallError::BadTitleBase => -2,
        crate::NativeCallError::Panicked => -8,
        crate::NativeCallError::BadSignature => -14,
        crate::NativeCallError::WrongThread => -13,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread;

    fn wait_for_pending(q: &NativeInvokeQueue, count: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        let mut g = q.inner.lock().unwrap();
        while g.queue.len() < count {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            assert!(!remaining.is_zero(), "request did not reach the queue");
            g = q.cv.wait_timeout(g, remaining).unwrap().0;
        }
    }

    fn unload_fixture(state: Arc<crate::HostState>, on_unload: Option<unsafe extern "C" fn(u32) -> i32>) -> crate::NativePlugin {
        crate::NativePlugin {
            module: 0,
            name: "invoker unload fixture".into(),
            on_tick: None,
            on_present: None,
            on_unload,
            owner: sentinel_plugin::Owner::new(),
            dispatcher: Arc::new(sentinel_plugin::PresentDispatcher::default()),
            present_handle: None,
            unloaded: false,
            freed: false,
            _title_path_wide: Vec::new(),
            host_state: state,
        }
    }

    #[test]
    fn active_cancel_returns_cancelled_without_committing_result() {
        let state = crate::HostState::new();
        let q = &state.invoker;
        let waiter_state = state.clone();
        let waiter = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = waiter_state.invoker.invoke(0x03E85810, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(5)).to_host_status();
            (status, ret[0])
        });
        wait_for_pending(q, 1);
        let drain_state = state.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let drainer = thread::spawn(move || {
            drain_state.invoker.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, ret, _, _| {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                unsafe { *ret = 42; }
                Ok(())
            })
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        q.cancel_all();
        assert!(!q.wait_idle(Duration::ZERO));
        release_tx.send(()).unwrap();
        assert_eq!(drainer.join().unwrap(), 0);
        assert_eq!(waiter.join().unwrap(), (HOST_STATUS_CANCELLED, 0xfeed));
        assert!(q.wait_idle(Duration::ZERO));
        assert!(q.inner.lock().unwrap().reqs.iter().all(Option::is_none));
    }

    #[test]
    fn active_timeout_discards_result_after_waiter_returns() {
        let state = crate::HostState::new();
        let q = &state.invoker;
        let waiter_state = state.clone();
        let waiter = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = waiter_state.invoker.invoke(0x03E85810, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(1)).to_host_status();
            (status, ret[0])
        });
        wait_for_pending(q, 1);
        let drain_state = state.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let drainer = thread::spawn(move || {
            drain_state.invoker.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, ret, _, _| {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                unsafe { *ret = 42; }
                Ok(())
            })
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(waiter.join().unwrap(), (HOST_STATUS_TIMEOUT, 0xfeed));
        q.cancel_all();
        assert!(!q.wait_idle(Duration::from_millis(10)));
        release_tx.send(()).unwrap();
        assert_eq!(drainer.join().unwrap(), 0);
        assert!(q.wait_idle(Duration::ZERO));
        assert!(q.inner.lock().unwrap().reqs.iter().all(Option::is_none));
    }

    #[test]
    fn unload_retains_active_work_even_after_waiter_timeout() {
        static UNLOADS: AtomicU32 = AtomicU32::new(0);
        unsafe extern "C" fn on_unload(_: u32) -> i32 {
            UNLOADS.fetch_add(1, Ordering::SeqCst);
            0
        }
        let state = crate::HostState::new();
        let mut plugin = unload_fixture(state.clone(), Some(on_unload));
        let waiter_state = state.clone();
        let waiter = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = waiter_state.invoker.invoke(0x03E85810, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(1)).to_host_status();
            (status, ret[0])
        });
        wait_for_pending(&state.invoker, 1);
        let drain_state = state.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let drainer = thread::spawn(move || {
            drain_state.invoker.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, ret, _, _| {
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                unsafe { *ret = 42; }
                Ok(())
            })
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let first_unload = plugin.unload(0, Duration::ZERO);
        let unloaded_while_active = plugin.unloaded;
        let first_callbacks = UNLOADS.load(Ordering::SeqCst);
        let waiter_result = waiter.join().unwrap();
        let second_unload = plugin.unload(0, Duration::ZERO);
        let timeout_callbacks = UNLOADS.load(Ordering::SeqCst);
        release_tx.send(()).unwrap();
        let drained = drainer.join().unwrap();
        let retry = plugin.unload(0, Duration::from_secs(5));
        assert!(first_unload.is_err());
        assert!(!unloaded_while_active);
        assert_eq!(first_callbacks, 0);
        assert_eq!(waiter_result, (HOST_STATUS_TIMEOUT, 0xfeed));
        assert!(second_unload.is_err());
        assert_eq!(timeout_callbacks, 0);
        assert_eq!(drained, 0);
        assert_eq!(retry, Ok(()));
        assert!(plugin.unloaded);
        assert_eq!(UNLOADS.load(Ordering::SeqCst), 1);
        assert_eq!(plugin.unload(0, Duration::ZERO), Ok(()));
        assert_eq!(UNLOADS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn unload_cancels_queued_work_and_prevents_later_execution() {
        let state = crate::HostState::new();
        let mut plugin = unload_fixture(state.clone(), None);
        let waiter_state = state.clone();
        let waiter = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = waiter_state.invoker.invoke(0x03E85810, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(5)).to_host_status();
            (status, ret[0])
        });
        wait_for_pending(&state.invoker, 1);
        assert_eq!(plugin.unload(0, Duration::from_secs(5)), Ok(()));
        assert!(plugin.unloaded);
        assert_eq!(waiter.join().unwrap(), (HOST_STATUS_CANCELLED, 0xfeed));
        assert!(state.invoker.wait_idle(Duration::ZERO));
        assert_eq!(state.invoker.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, _, _, _| panic!("unloaded work started")), 0);
    }

    #[test]
    fn native_failure_reaches_waiter_without_committing_result() {
        let q = Arc::new(NativeInvokeQueue::new());
        let waiter_q = q.clone();
        let waiter = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = waiter_q.invoke(0x03E85810, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(5));
            (status, ret[0])
        });
        wait_for_pending(&q, 1);
        let drained = q.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, ret, _, _| {
            unsafe { *ret = 42; }
            Err(crate::NativeCallError::BadSignature)
        });
        assert_eq!(drained, 1);
        assert_eq!(waiter.join().unwrap(), (InvokeStatus::CallError(-14), 0xfeed));
    }

    #[test]
    fn reentrant_drain_does_not_start_another_request() {
        let q = Arc::new(NativeInvokeQueue::new());
        let mut waiters = Vec::new();
        for target in [0x03E85810, 0x03E857D0] {
            let waiter_q = q.clone();
            waiters.push(thread::spawn(move || {
                waiter_q.invoke(target, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut(), 0, Duration::from_secs(5))
            }));
            wait_for_pending(&q, waiters.len());
        }
        let mut order = Vec::new();
        let mut nested_drained = Vec::new();
        let drained = q.drain_with(1 as *mut c_void, 0x1000, &mut |target, _, _, _, _, _| {
            order.push(target);
            nested_drained.push(q.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, _, _, _| Ok(())));
            Ok(())
        });
        for waiter in waiters {
            assert_eq!(waiter.join().unwrap(), InvokeStatus::Ok);
        }
        assert_eq!(nested_drained, vec![0, 0]);
        assert_eq!(drained, 2);
        assert_eq!(order, vec![0x03E85810, 0x03E857D0]);
    }

    #[test]
    fn queued_cancel_behind_active_work_never_executes() {
        let q = Arc::new(NativeInvokeQueue::new());
        let active_q = q.clone();
        let active = thread::spawn(move || {
            active_q.invoke(1, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut(), 0, Duration::from_secs(5))
        });
        wait_for_pending(&q, 1);
        let drain_q = q.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let drainer = thread::spawn(move || {
            let mut starts = Vec::new();
            let drained = drain_q.drain_with(1 as *mut c_void, 0x1000, &mut |target, _, _, _, _, _| {
                starts.push(target);
                started_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            });
            (drained, starts)
        });
        started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let queued_q = q.clone();
        let queued = thread::spawn(move || {
            queued_q.invoke(2, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut(), 0, Duration::from_secs(5))
        });
        wait_for_pending(&q, 1);
        assert_eq!(q.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, _, _, _| panic!("concurrent drain started work")), 0);
        q.cancel_all();
        assert_eq!(queued.join().unwrap(), InvokeStatus::Cancelled);
        assert!(!q.wait_idle(Duration::ZERO));
        let idle_q = q.clone();
        let idle = thread::spawn(move || idle_q.wait_idle(Duration::from_secs(5)));
        release_tx.send(()).unwrap();
        assert_eq!(drainer.join().unwrap(), (0, vec![1]));
        assert_eq!(active.join().unwrap(), InvokeStatus::Cancelled);
        assert!(idle.join().unwrap());
        assert_eq!(q.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, _, _, _| panic!("cancelled work started")), 0);
    }

    #[test]
    fn queued_timeout_preserves_remaining_fifo_and_results() {
        let q = Arc::new(NativeInvokeQueue::new());
        let first_q = q.clone();
        let first = thread::spawn(move || {
            let mut ret = [0];
            let status = first_q.invoke(1, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(5));
            (status, ret[0])
        });
        wait_for_pending(&q, 1);
        let middle_q = q.clone();
        let middle = thread::spawn(move || {
            let mut ret = [0xfeed];
            let status = middle_q.invoke(2, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(1));
            (status, ret[0])
        });
        wait_for_pending(&q, 2);
        let last_q = q.clone();
        let last = thread::spawn(move || {
            let mut ret = [0];
            let status = last_q.invoke(3, std::ptr::null_mut(), std::ptr::null(), 0, ret.as_mut_ptr(), 1, Duration::from_secs(5));
            (status, ret[0])
        });
        wait_for_pending(&q, 3);
        assert_eq!(middle.join().unwrap(), (InvokeStatus::Timeout, 0xfeed));
        let mut order = Vec::new();
        assert_eq!(q.drain_with(1 as *mut c_void, 0x1000, &mut |target, _, _, ret, _, _| {
            order.push(target);
            unsafe { *ret = target as u64; }
            Ok(())
        }), 2);
        assert_eq!(order, vec![1, 3]);
        assert_eq!(first.join().unwrap(), (InvokeStatus::Ok, 1));
        assert_eq!(last.join().unwrap(), (InvokeStatus::Ok, 3));
        assert!(q.wait_idle(Duration::ZERO));
    }

    #[test]
    fn native_panic_reaches_waiter() {
        let q = Arc::new(NativeInvokeQueue::new());
        let waiter_q = q.clone();
        let waiter = thread::spawn(move || {
            waiter_q.invoke(1, std::ptr::null_mut(), std::ptr::null(), 0, std::ptr::null_mut(), 0, Duration::from_secs(5))
        });
        wait_for_pending(&q, 1);
        assert_eq!(q.drain_with(1 as *mut c_void, 0x1000, &mut |_, _, _, _, _, _| panic!("native panic")), 1);
        assert_eq!(waiter.join().unwrap(), InvokeStatus::CallError(-8));
        assert!(q.wait_idle(Duration::ZERO));
    }

    #[test]
    fn production_invoke_and_drain_wrappers_never_queue_or_mark_thread() {
        let state = crate::HostState::new();
        let waiter_state = state.clone();
        let waiter = thread::spawn(move || {
            let args = [7];
            let mut ret = [0xfeed];
            let status = unsafe {
                crate::host_invoke_native(Arc::as_ptr(&waiter_state) as *mut c_void, sentinel_plugin_abi::GTA6_NATIVE_GETTER_RVA, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, 5000)
            };
            (status, ret[0])
        });
        assert_eq!(waiter.join().unwrap(), (-1, 0xfeed));
        assert_eq!(state.invoker.pending_len(), 0);
        assert!(!state.invoker.is_vm_thread());
        let drained = unsafe {
            crate::host_drain_native_invokes(Arc::as_ptr(&state) as *mut c_void, 35 as *mut c_void, 0x1000)
        };
        assert_eq!(drained, 0);
        assert!(!state.invoker.is_vm_thread());
        assert!(state.invoker.wait_idle(Duration::ZERO));
    }

    #[test]
    fn queue_ordering_and_drain() {
        // FIFO start order for requests whose enqueue order is deterministic.
        // Two concurrent waiters are serialized by a ready signal so we do not
        // assert on OS thread scheduling.
        let q = Arc::new(NativeInvokeQueue::new());
        let q1 = q.clone();
        let t1 = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [10u64];
            q1.invoke(0x03E85810, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(2))
        });
        wait_for_pending(&q, 1);
        assert_eq!(q.pending_len(), 1);

        let q2 = q.clone();
        let t2 = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [20u64];
            q2.invoke(0x03E857D0, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(2))
        });
        wait_for_pending(&q, 2);
        assert_eq!(q.pending_len(), 2);

        let mut order: Vec<u32> = Vec::new();
        let drained = q.drain_with(1 as *mut c_void, 0x1000, &mut |target_rva, _ctx, _a, ret_ptr, _ac, rc| {
            order.push(target_rva);
            if rc > 0 { unsafe { *ret_ptr = 1; } }
            Ok(())
        });
        assert_eq!(drained, 2);
        assert_eq!(order, vec![0x03E85810u32, 0x03E857D0u32]);
        assert_eq!(t1.join().unwrap(), InvokeStatus::Ok);
        assert_eq!(t2.join().unwrap(), InvokeStatus::Ok);
    }

    #[test]
    fn single_producer_fifo_order() {
        // A single producer enqueues requests in sequence; drain sees same order.
        let q = Arc::new(NativeInvokeQueue::new());
        let q1 = q.clone();
        let (next_tx, next_rx) = mpsc::channel();
        let t1 = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [1u64];
            let s1 = q1.invoke(0x03E85700, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(2));
            next_rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let s2 = q1.invoke(0x03E85740, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(2));
            (s1, s2)
        });
        // Wait for first request to be queued.
        wait_for_pending(&q, 1);
        assert_eq!(q.pending_len(), 1);
        let mut order: Vec<u32> = Vec::new();
        // Drain first; t1 will then enqueue second.
        let d1 = q.drain_with(1 as *mut c_void, 0x1000, &mut |target_rva, _ctx, _a, ret_ptr, _ac, rc| {
            order.push(target_rva);
            if rc > 0 { unsafe { *ret_ptr = 1; } }
            Ok(())
        });
        assert_eq!(d1, 1);
        next_tx.send(()).unwrap();
        wait_for_pending(&q, 1);
        let d2 = q.drain_with(1 as *mut c_void, 0x1000, &mut |target_rva, _ctx, _a, ret_ptr, _ac, rc| {
            order.push(target_rva);
            if rc > 0 { unsafe { *ret_ptr = 1; } }
            Ok(())
        });
        assert_eq!(d2, 1);
        let (s1, s2) = t1.join().unwrap();
        assert_eq!(s1, InvokeStatus::Ok);
        assert_eq!(s2, InvokeStatus::Ok);
        assert_eq!(order, vec![0x03E85700u32, 0x03E85740u32]);
    }

    #[test]
    fn timeout_returns_timeout_and_prevents_late_execution() {
        let q = Arc::new(NativeInvokeQueue::new());
        let mut ret = [0u64; 1];
        let args = [0u64];
        let s = q.invoke(0x03E85810, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_millis(50));
        assert_eq!(s, InvokeStatus::Timeout);
        // Late drain must NOT execute the cancelled/timed-out request.
        let called = Arc::new(AtomicU32::new(0));
        let called2 = called.clone();
        let drained = q.drain_with(1 as *mut c_void, 0x1000, &mut |_t, _c, _a, _r, _ac, _rc| {
            called2.fetch_add(1, Ordering::SeqCst);
            Ok(())
        });
        assert_eq!(drained, 0);
        assert_eq!(called.load(Ordering::SeqCst), 0);
        assert_eq!(q.pending_len(), 0);
    }

    #[test]
    fn cancel_all_unblocks_waiter() {
        let q = Arc::new(NativeInvokeQueue::new());
        let q1 = q.clone();
        let t = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [0u64];
            q1.invoke(0x03E85810, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(5))
        });
        wait_for_pending(&q, 1);
        q.cancel_all();
        let s = t.join().unwrap();
        assert_eq!(s, InvokeStatus::Cancelled);
    }

    #[test]
    fn vm_thread_execution_with_mock() {
        let q = Arc::new(NativeInvokeQueue::new());
        let q1 = q.clone();
        let t = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [42u64];
            let s = q1.invoke(0x3182920, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(2));
            (s, ret[0])
        });
        wait_for_pending(&q, 1);
        let drained = q.drain_with(0x5555 as *mut c_void, 0x1000, &mut |target_rva, use_ctx, args_ptr, ret_ptr, arg_count, ret_count| {
            assert_eq!(target_rva, 0x3182920);
            assert_eq!(use_ctx, 0x5555 as *mut c_void); // null script_ctx used live
            assert_eq!(arg_count, 1);
            assert_eq!(ret_count, 1);
            let arg0 = unsafe { *args_ptr };
            assert_eq!(arg0, 42);
            unsafe { *ret_ptr = 1; } // mock getter returns 1
            Ok(())
        });
        assert_eq!(drained, 1);
        let (s, ret0) = t.join().unwrap();
        assert_eq!(s, InvokeStatus::Ok);
        assert_eq!(ret0, 1);
    }

    #[test]
    fn self_invoke_on_vm_thread_is_rejected() {
        let q = NativeInvokeQueue::new();
        mark_vm_drain_context();
        let mut ret = [0u64; 1];
        let args = [0u64];
        let s = q.invoke(0x3182920, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_millis(50));
        assert_eq!(s, InvokeStatus::CallError(-12));
        assert_eq!(s.to_host_status(), -12);
    }

    #[test]
    fn cancel_all_prevents_execution_of_queued() {
        let q = Arc::new(NativeInvokeQueue::new());
        let q1 = q.clone();
        let t = thread::spawn(move || {
            let mut ret = [0u64; 1];
            let args = [0u64];
            q1.invoke(0x03E85810, std::ptr::null_mut(), args.as_ptr(), 1, ret.as_mut_ptr(), 1, Duration::from_secs(5))
        });
        wait_for_pending(&q, 1);
        q.cancel_all();
        let called = Arc::new(AtomicU32::new(0));
        let called2 = called.clone();
        let drained = q.drain_with(1 as *mut c_void, 0x1000, &mut |_t,_c,_a,_r,_ac,_rc| { called2.fetch_add(1, Ordering::SeqCst); Ok(()) });
        assert_eq!(drained, 0);
        assert_eq!(called.load(Ordering::SeqCst), 0);
        assert_eq!(t.join().unwrap(), InvokeStatus::Cancelled);
    }
}








