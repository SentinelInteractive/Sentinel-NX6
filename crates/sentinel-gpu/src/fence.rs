//! Fences: a 64-bit value and the events waiting for it. Nothing runs on a
//! GPU yet, so only signals (the title's, later our queues') move one.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, RwLock};

use crate::object::{self, E_NOTIMPL, FENCE, HRESULT, Iid, Object, S_OK, Table, This, guid};
use crate::resource::PAGEABLE_IIDS;

pub(crate) const FENCE_IIDS: [Iid; 4] = [
    guid(
        0x0a753dcf,
        0xc4d8,
        0x4b91,
        [0xad, 0xf6, 0xbe, 0x5a, 0x60, 0xd9, 0x5a, 0x76],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Fence {
    object: Object,
    /// Titles also read it straight from memory, at the fence's GPU
    /// address.
    value: AtomicU64,
    flags: u32,
    /// Events to set once the value reaches theirs (handles as integers).
    waiters: Mutex<Vec<(u64, usize)>>,
}

fn fence<'a>(this: This) -> &'a Fence {
    // SAFETY: called from fence methods only.
    unsafe { &*this.cast::<Fence>() }
}

pub(crate) extern "system" fn create(
    _: This,
    initial: u64,
    flags: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    tracing::debug!(initial, flags, "fence: made");
    let fence = Box::new(Fence {
        object: Object::new(&FUNCTIONS),
        value: AtomicU64::new(initial),
        flags,
        waiters: Mutex::new(Vec::new()),
    });
    let hr = object::hand_out(FENCE, fence, iid, &FENCE_IIDS, out);
    if hr == S_OK && !out.is_null() {
        // SAFETY: `hand_out` just wrote the handed-out fence's header there.
        let this = unsafe { *out };
        remember(this as usize + std::mem::offset_of!(Fence, value));
    }
    hr
}

/// The `value` addresses of our live fences, for [`title_fence_wait`].
static LIVE: RwLock<Vec<usize>> = RwLock::new(Vec::new());

fn remember(address: usize) {
    let mut live = LIVE.write().unwrap_or_else(|e| e.into_inner());
    if !live.contains(&address) {
        live.push(address);
    }
}

fn forget(address: usize) {
    let mut live = LIVE.write().unwrap_or_else(|e| e.into_inner());
    live.retain(|&a| a != address);
}

/// `SENTINEL_TITLE_FENCE_WAIT=1`: the title's bounded wait on a fence value.
/// Whether the fence value at `address` has reached `target`; else sleeps on
/// it for at most about a millisecond and asks again. `false` for an address
/// that is not one of our live fences' values, so the title's own `Sleep(0)`
/// runs instead. The live-fences read guard is held across the wait, so the
/// fence cannot be freed meanwhile; no lock a landing thread needs is held
/// (only [`set`]'s wake is on the landing path, and that is a lock-free
/// address wake).
pub extern "win64" fn title_fence_wait(address: u64, target: u64) -> bool {
    const TITLE_COMPARES_BELOW: u64 = 1 << 55;
    let at = address as usize;
    let live = LIVE.read().unwrap_or_else(|e| e.into_inner());
    if target >= TITLE_COMPARES_BELOW || !live.contains(&at) {
        return false;
    }
    // SAFETY: `at` is the value word of a live fence of ours (the read guard
    // keeps it live; the title is polling the same memory it was given as
    // the fence's GPU address).
    let value = unsafe { &*(at as *const AtomicU64) };
    let current = value.load(Ordering::Acquire);
    if current >= TITLE_COMPARES_BELOW {
        return false;
    }
    if current >= target {
        return true;
    }
    // WaitOnAddress returns at once if the value has changed since this
    // load, else wakes on `set`'s WakeByAddressSingle or its timeout. The
    // value is read again afterwards: a value already there is never missed.
    // SAFETY: `at` is live; `current` is a valid pointer to the expected
    // value; the size is the word's.
    unsafe {
        windows_sys::Win32::System::Threading::WaitOnAddress(
            (at as *const AtomicU64).cast(),
            (&current as *const u64).cast(),
            std::mem::size_of::<u64>(),
            1,
        );
    }
    let reached = value.load(Ordering::Acquire) >= target;
    drop(live);
    reached
}

fn set_event(event: usize) {
    // SAFETY: the title passed an event handle.
    unsafe { windows_sys::Win32::System::Threading::SetEvent(event as *mut c_void) };
}

extern "system" fn query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(
        FENCE,
        iid,
        object::is(iid, &FENCE_IIDS).then_some(this),
        out,
    )
}
extern "system" fn release(this: This) -> u32 {
    let value_at = this as usize + std::mem::offset_of!(Fence, value);
    object::release_boxed_held::<Fence, ()>(this, || forget(value_at))
}
/// The title's call: the value.
extern "system" fn completed(this: This) -> u64 {
    let _zone = sentinel_tracy::zone_fine!("fence: completed value");
    fence(this).value.load(Ordering::Acquire)
}
/// The value, for the layer's own looks.
pub(crate) fn value(this: This) -> u64 {
    fence(this).value.load(Ordering::Acquire)
}
extern "system" fn set_event_on_completion(this: This, value: u64, event: *mut c_void) -> HRESULT {
    let _zone = sentinel_tracy::zone!("fence: SetEventOnCompletion");
    let fence = fence(this);
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    if fence.value.load(Ordering::Acquire) >= value {
        if !event.is_null() {
            set_event(event as usize);
        }
        return S_OK;
    }
    if event.is_null() {
        // With submissions sent to the card and not waited for
        // (`crate::host::late`) the signal may be behind them: they are
        // settled, which sets it.
        if crate::host::late() {
            drop(waiters);
            // (The signal may still wait on the line of submissions.)
            crate::submitline::drain();
            crate::host::settle_for_fence();
            if fence.value.load(Ordering::Acquire) >= value {
                return S_OK;
            }
            tracing::warn!(
                value,
                "fence: a blocking wait (no event) is not implemented; refused"
            );
            return E_NOTIMPL;
        }
        // shortcut: a null event means "block until reached"; nothing can
        // reach it while no GPU work runs, so fail instead of hanging.
        tracing::warn!(
            value,
            "fence: a blocking wait (no event) is not implemented; refused"
        );
        return E_NOTIMPL;
    }
    waiters.push((value, event as usize));
    #[cfg(feature = "diagnostics")]
    crate::copystat::fence_asked(event as usize);
    S_OK
}
/// Moves the fence to `value` and sets the events that waited for it.
pub(crate) fn set(this: This, value: u64) {
    let fence = fence(this);
    let mut waiters = fence.waiters.lock().unwrap_or_else(|e| e.into_inner());
    fence.value.store(value, Ordering::Release);
    // A title fence poll waiting in `title_fence_wait`.
    // SAFETY: `fence.value` is live and aligned.
    unsafe {
        windows_sys::Win32::System::Threading::WakeByAddressSingle(
            (&fence.value as *const AtomicU64).cast(),
        );
    }
    crate::framewaits::reached(this as usize, value);
    waiters.retain(|&(wanted, event)| {
        let reached = wanted <= value;
        if reached {
            set_event(event);
            #[cfg(feature = "diagnostics")]
            crate::copystat::fence_set(event);
        }
        !reached
    });
}
pub(crate) extern "system" fn signal(this: This, value: u64) -> HRESULT {
    set(this, value);
    // A queue may have waited for it: what it held runs now.
    crate::queue::release_held(false, crate::queue::Releaser::Fence);
    S_OK
}

extern "system" fn creation_flags(this: This) -> u32 {
    fence(this).flags
}
/// Where the value lives (GPU addresses are CPU addresses).
extern "system" fn gpu_address(this: This) -> u64 {
    (&raw const fence(this).value) as u64
}

/// IUnknown 3, object 4, device child 1, fence 3, fence 1 (2, a console
/// one among them).
static FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<FENCE, 24>());
    f[0] = query as *const ();
    f[2] = release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = completed as *const (); // 0x40
    f[9] = set_event_on_completion as *const (); // 0x48
    f[10] = signal as *const (); // 0x50
    f[11] = creation_flags as *const (); // 0x58
    f[12] = gpu_address as *const (); // 0x60
    Table(f)
};

/// The title's blocking wait (no event).
#[cfg(all(test, not(feature = "diagnostics")))]
pub(crate) fn block(fence: This, value: u64) -> HRESULT {
    set_event_on_completion(fence, value, std::ptr::null_mut())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_title_fence_wait_knows_only_our_live_fences() {
        let iid = FENCE_IIDS[0];
        let mut out: This = std::ptr::null();
        assert_eq!(create(std::ptr::null(), 3, 0, &iid, &mut out), S_OK);
        let at = gpu_address(out);
        assert!(title_fence_wait(at, 3), "already there");
        assert!(title_fence_wait(at, 1), "value above target");
        assert!(!title_fence_wait(at, 4), "bounded wait expires false");
        let mut unknown = 0u64;
        assert!(!title_fence_wait((&mut unknown as *mut u64) as u64, 0));
        set(out, 5);
        assert!(title_fence_wait(at, 5));
        assert_eq!(release(out), 0);
        assert!(!title_fence_wait(at, 5), "a freed fence is unknown");
    }
}
