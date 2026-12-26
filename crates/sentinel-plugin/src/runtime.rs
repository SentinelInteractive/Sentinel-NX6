use crate::*;
use std::any::Any;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StopReason {
    UnloadRequest,
    TitleReturned,
    StartFailed,
    CallbackFault,
}

pub type LoadFn = fn(&PluginContext) -> Status;
pub type TickFn = fn(&PluginContext, &Event) -> Status;
pub type PresentFn = fn(&PluginContext, &Event) -> Status;
pub type UnloadFn = fn(&PluginContext, StopReason) -> Status;

pub struct PluginApi {
    pub version: u32,
    pub prefix_size: u32,
    pub name: &'static str,
    pub required: u64,
    pub optional: u64,
    pub on_load: Option<LoadFn>,
    pub on_tick: Option<TickFn>,
    pub on_present: Option<PresentFn>,
    pub on_unload: Option<UnloadFn>,
}

const KNOWN_SERVICES: u64 = MINIMUM_SERVICES;

impl PluginApi {
    /// Grant semantics: `VERIFIED_TICK` means only a synthetic tick
    /// capability — the plugin supplied `on_tick`, reachable via
    /// `synthetic_tick` in tests and fixtures. It never means a production
    /// tick exists: `PluginContext::production_tick` returns `NotReady` and
    /// no production path dispatches `on_tick`. This comment is documentation
    /// only and does not change the ABI.
    pub fn validate(&self) -> Result<u64, Status> {
        if self.version != API_VERSION {
            return Err(Status::AbiMismatch);
        }
        if self.prefix_size < (size_of::<u32>() as u32 * 2) {
            return Err(Status::AbiMismatch);
        }
        if (self.required & !KNOWN_SERVICES) != 0 {
            return Err(Status::Unsupported);
        }
        if self.on_load.is_none() || self.on_unload.is_none() {
            return Err(Status::InvalidArgument);
        }
        // Required services must have matching callbacks.
        if (self.required & POST_PRESENT) != 0 && self.on_present.is_none() {
            return Err(Status::InvalidArgument);
        }
        if (self.required & VERIFIED_TICK) != 0 && self.on_tick.is_none() {
            return Err(Status::InvalidArgument);
        }
        // Grant only supported services whose callbacks are actually available.
        let mut granted = self.required & KNOWN_SERVICES;
        if self.on_present.is_some() && (self.required | self.optional) & POST_PRESENT != 0 {
            granted |= POST_PRESENT;
        }
        if self.on_tick.is_some() && (self.required | self.optional) & VERIFIED_TICK != 0 {
            granted |= VERIFIED_TICK;
        }
        // Keep granted to supported bits only.
        granted &= KNOWN_SERVICES;
        Ok(granted)
    }
}

struct RuntimeInner {
    on_tick: Option<TickFn>,
    on_unload: Option<UnloadFn>,
    context: PluginContext,
    unload_once: Mutex<bool>,
    present_handle: Mutex<Option<RegistrationHandle>>,
    tick_sequence: AtomicU64,
    tick_handle: RegistrationHandle,
}

#[derive(Clone)]
pub struct PluginContext {
    pub title: Arc<TitleDescriptor>,
    pub granted: u64,
    pub owner: Owner,
    pub present: Arc<PresentDispatcher>,
    data: Arc<dyn Any + Send + Sync>,
}

impl PluginContext {
    pub fn data<T: Any>(&self) -> &T {
        self.data.downcast_ref().expect("plugin context data type")
    }

    /// No production tick is implemented. The `VERIFIED_TICK` grant bit
    /// (see `PluginApi::validate`) covers `synthetic_tick` only and never
    /// implies that this production tick will ever dispatch `on_tick`.
    pub fn production_tick(&self) -> Status {
        Status::NotReady
    }

    pub fn request_self_unload(&self) -> Status {
        self.owner.close();
        Status::Ok
    }

    /// No-op seam: no host log sink wired yet.
    pub fn log(&self, _msg: &str) -> Status {
        Status::Ok
    }
}

#[derive(Clone)]
pub struct PluginRuntime {
    inner: Arc<RuntimeInner>,
}

impl PluginRuntime {
    pub fn start(
        api: PluginApi,
        title: TitleDescriptor,
        allowed_hashes: &[[u8; 32]],
        present: Arc<PresentDispatcher>,
        data: Arc<dyn Any + Send + Sync>,
    ) -> Result<Self, Status> {
        if crate::process_admission_closed() {
            return Err(Status::Quiescing);
        }
        let granted = api.validate()?;

        let td_status = title.validate(allowed_hashes);
        if td_status != Status::Ok {
            return Err(td_status);
        }

        let owner = Owner::new();
        let context = PluginContext {
            title: Arc::new(title),
            granted,
            owner: owner.clone(),
            present: present.clone(),
            data,
        };

        // Call on_load
        let load_fn = api.on_load.unwrap();
        let load_result = catch_unwind(AssertUnwindSafe(|| load_fn(&context)));
        let load_status = match load_result {
            Ok(s) => s,
            Err(_) => Status::CallbackFault,
        };
        if load_status != Status::Ok {
            // Close admission before drain; do not call on_unload while callbacks are in flight.
            owner.close();
            let drain_entries = present.drain_owner_entries(&owner, Duration::from_millis(200));
            if drain_entries == Status::Timeout {
                let _ = owner.drain(Duration::from_secs(0));
                return Err(Status::Timeout);
            }
            let drain_owner = owner.drain(Duration::from_millis(200));
            if drain_owner == Status::Timeout {
                return Err(Status::Timeout);
            }
            if let Some(unload) = api.on_unload {
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    unload(&context, StopReason::StartFailed)
                }));
            }
            return Err(load_status);
        }

        // Register present callback only when service is granted.
        let present_handle = if (granted & POST_PRESENT) != 0 {
            if let Some(on_present) = api.on_present {
                let ctx = context.clone();
                let cb: Notify = Arc::new(move |e: &Event| on_present(&ctx, e));
                match present.register(&owner, cb) {
                    Ok(h) => Some(h),
                    Err(s) => {
                        owner.close();
                        let drain_entries =
                            present.drain_owner_entries(&owner, Duration::from_millis(200));
                        if drain_entries == Status::Timeout {
                            let _ = owner.drain(Duration::from_secs(0));
                            return Err(Status::Timeout);
                        }
                        let drain_owner = owner.drain(Duration::from_millis(200));
                        if drain_owner == Status::Timeout {
                            return Err(Status::Timeout);
                        }
                        if let Some(unload) = api.on_unload {
                            let _ = catch_unwind(AssertUnwindSafe(|| {
                                unload(&context, StopReason::StartFailed)
                            }));
                        }
                        return Err(s);
                    }
                }
            } else {
                None
            }
        } else {
            None
        };

        let inner = Arc::new(RuntimeInner {
            on_tick: api.on_tick,
            on_unload: api.on_unload,
            context,
            unload_once: Mutex::new(false),
            present_handle: Mutex::new(present_handle),
            tick_sequence: AtomicU64::new(1),
            tick_handle: RegistrationHandle(u64::MAX - 1),
        });

        Ok(Self { inner })
    }

    pub fn context(&self) -> &PluginContext {
        &self.inner.context
    }

    /// Synthetic (test/fixture) tick only; there is no production caller.
    /// `VERIFIED_TICK` eligibility for this path never means a production
    /// tick exists.
    pub fn synthetic_tick(&self, frame: u64) -> Status {
        let ctx = &self.inner.context;
        if ctx.owner.is_closed() || crate::process_admission_closed() {
            return Status::Quiescing;
        }
        if (ctx.granted & VERIFIED_TICK) == 0 {
            return Status::NotReady;
        }
        let Some(on_tick) = self.inner.on_tick else {
            return Status::NotReady;
        };
        if !ctx.owner.inner().enter() {
            return Status::Quiescing;
        }
        let seq = self.inner.tick_sequence.fetch_add(1, Ordering::SeqCst);
        let event = Event {
            handle: self.inner.tick_handle,
            owner_id: ctx.owner.id(),
            sequence: seq,
            phase: EventPhase::SyntheticTick,
            source: EventSource::Synthetic,
            occurrence_thread: std::thread::current().id(),
            dispatch_thread: std::thread::current().id(),
            frame,
            host_present_returned: false,
        };
        let r = catch_unwind(AssertUnwindSafe(|| on_tick(ctx, &event)));
        ctx.owner.inner().leave();
        match r {
            Ok(s) => s,
            Err(_) => {
                ctx.owner.close();
                Status::CallbackFault
            }
        }
    }

    pub fn unload(&self, reason: StopReason, timeout: Duration) -> Status {
        let ctx = &self.inner.context;
        // Close admission before drain.
        ctx.owner.close();

        // Tombstone and drain present registration owned by runtime.
        {
            let mut ph = self.inner.present_handle.lock().unwrap();
            if let Some(h) = *ph {
                let st = ctx.present.unregister(&ctx.owner, h, timeout);
                if st == Status::Timeout {
                    // keep handle for retry; entry is already tombstoned
                    return Status::Timeout;
                }
                if st == Status::SelfUnregister {
                    // unexpected here, but don't block
                    *ph = None;
                } else {
                    // Ok, NoSuchHandle, AccessDenied - treat as done
                    *ph = None;
                }
            }
        }

        // Drain owner in-flight (covers tick callbacks and any remaining admitted work).
        let drain = ctx.owner.drain(timeout);
        if drain == Status::Timeout {
            return Status::Timeout;
        }

        // Call on_unload once.
        let mut once = self.inner.unload_once.lock().unwrap();
        if *once {
            return Status::Ok;
        }
        *once = true;
        let Some(on_unload) = self.inner.on_unload else {
            return Status::Ok;
        };
        let r = catch_unwind(AssertUnwindSafe(|| on_unload(ctx, reason)));
        match r {
            Ok(s) => s,
            Err(_) => Status::CallbackFault,
        }
    }
}

