//! Title notification policy and an opt-in resident read-only edge logger.
//!
//! The opt-in `t2` feature adds a bounded read-only observation model in
//! the `t2` module. Its fake source is separate from the production adapter;
//! enabling the feature cannot qualify a native hook or close T0.
//! The separate `resident-t2` feature exposes the unsafe pre-start installer
//! in `resident`. It grants no script context lease or native invocation API;
//! the default production-policy types remain fail-closed.
//! The default-off `t3` feature adds a host-private observer-gated lease and
//! one-call policy, with an AV-only C boundary on Windows x64 MSVC. Independent
//! live qualification is absent; the diagnostic observer grants no authority.
//!
//! A callback borrows a host-issued lease on the calling thread. It cannot keep
//! the lease, change its phase, resume later, or move it to another thread.
//! Closing and starting share one lock: close prevents new start permits, while
//! a permit that won the race remains active until its callback returns.
//!
//! Budgets are cooperative. Neither callback execution nor destruction can be
//! forcibly interrupted. Rust unwinding is contained; Windows SEH, aborts and
//! arbitrary native faults are outside this contract.
//!
//! ```compile_fail
//! use sentinel_title_tick::{NotificationLease, TickSession, BudgetPolicy};
//! fn retain(_: &'static NotificationLease<'static>) {}
//! let _session = TickSession::new_synthetic(BudgetPolicy::default(), |lease| {
//!     retain(lease);
//!     Ok(())
//! });
//! ```
//!
//! A resident synthetic source fences its entries independently of callbacks:
//!
//! ```
//! use sentinel_title_tick::{
//!     AdapterUnloadOutcome, BudgetPolicy, FakeScriptCallDriver, TickSession, UnloadOutcome,
//! };
//! use std::time::Duration;
//! let session = TickSession::new_synthetic(
//!     BudgetPolicy { max_work: 4, max_elapsed: Duration::from_secs(60) },
//!     |lease| { lease.validate().unwrap(); Ok(()) },
//! );
//! let driver = FakeScriptCallDriver::new(session);
//! driver.install_source().unwrap();
//! assert_eq!(driver.call(|| 42).value, 42);
//! assert_eq!(driver.unload(Duration::ZERO),
//!     AdapterUnloadOutcome::SourceFenced(UnloadOutcome::Released));
//! ```
//!
//! ```compile_fail
//! use sentinel_title_tick::{TickSession, BudgetPolicy};
//! let _session = TickSession::new_synthetic(BudgetPolicy::default(), |lease| {
//!     std::thread::scope(|scope| { scope.spawn(move || lease.validate()); });
//!     Ok(())
//! });
//! ```

#![deny(unsafe_code)]

mod context;
mod driver;
mod lifecycle;
mod production;

// No diagnostic capture is converted to live execution authority.
#[cfg(feature = "t3")]
mod t3;

#[cfg(feature = "t3")]
pub mod host_getter;

#[cfg(feature = "t3")]
pub mod native_service;

#[cfg(feature = "t3")]
pub mod world_source;

#[cfg(all(feature = "t3", windows, target_arch = "x86_64", target_env = "msvc"))]
mod native_fault;

/// Typed VISE GTA6 native table (portable data) with the internal,
/// gate-disabled-by-default invoker gated to t3+resident-t2+windows+x86_64+msvc.
pub mod vise_native;

#[cfg(feature = "t3")]
pub mod vise_spawn;

#[cfg(all(feature = "t3", feature = "resident-t2", windows, target_arch = "x86_64", target_env = "msvc"))]
mod vise_object;

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
pub mod native_observer;

#[cfg(feature = "t2")]
pub mod t2;

#[cfg(feature = "resident-t2")]
pub mod resident;

#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
mod resident_fence;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
mod resident_log;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
mod resident_native;
#[cfg(all(feature = "resident-t2", windows, target_arch = "x86_64"))]
mod resident_sample;
#[cfg(feature = "resident-t2")]
mod resident_sha256;

pub use context::{
    ContextError, SyntheticContextProvider, SyntheticTitleFields, SyntheticTlsSnapshot,
    replace_synthetic_tls, synthetic_tls_snapshot,
};
pub use driver::*;
pub use lifecycle::{
    BudgetCheckpoint, BudgetPolicy, CallbackFault, CallbackId, ClockOverflow, DispatchOutcome,
    DispatchReport, Lifecycle, NotificationLease, NotificationMetadata, RejectReason, RetainReason,
    SessionId, SessionSnapshot, SyntheticActivation, SyntheticClock, TickPhase, TickSession,
    UnloadOutcome,
};
pub use production::*;
