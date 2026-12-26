//! Synthetic per-thread TLS/context; no title memory is accessed.
//!
//! `u32::MAX` means no saved slot, while slot zero is valid. Entering
//! installs only the selected slot. Restoration is explicit through
//! `ContextGuard::restore`; drop also calls it. A failed restore is terminal
//! for that guard and leaves the thread latch set where accessible, so later
//! entry/replacement fail closed. Callers needing release proof must retain
//! the code on `false`; drop alone proves nothing.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::marker::PhantomData;
use std::rc::Rc;

/// The two synthetic title fields installed for one saved TLS slot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyntheticTitleFields {
    pub sentinel: u64,
    pub script: u64,
}

/// Complete snapshot for this thread. A missing slot differs from slot zero;
/// provider entry modifies only its selected slot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SyntheticTlsSnapshot {
    pub host_sentinel: u64,
    pub slots: BTreeMap<u32, SyntheticTitleFields>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextError {
    /// Invalid provider, or this thread's synthetic TLS is gone.
    InvalidContext,
    /// Scoped replacement, or a transiently borrowed snapshot.
    Busy,
    /// A provider scope is already active on this thread.
    AlreadyScoped,
}

thread_local! {
    static SYNTHETIC_TLS: RefCell<SyntheticTlsSnapshot> =
        RefCell::new(SyntheticTlsSnapshot::default());
    static SCOPE_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Stores a saved slot and fields verbatim; `enter` requires nonzero
/// `script` and a slot other than `u32::MAX`.
#[derive(Clone, Debug)]
pub struct SyntheticContextProvider {
    title_slot: u32,
    fields: SyntheticTitleFields,
}

impl SyntheticContextProvider {
    pub fn new(saved_title_slot: u32, fields: SyntheticTitleFields) -> Self {
        Self {
            title_slot: saved_title_slot,
            fields,
        }
    }

    pub fn saved_title_slot(&self) -> u32 {
        self.title_slot
    }

    pub(crate) fn is_valid(&self) -> bool {
        self.fields.script != 0 && self.title_slot != u32::MAX
    }

    /// Install this provider's fields in its saved slot until the returned
    /// guard is dropped.
    ///
    /// Validation happens before the scope latch is touched, and an active
    /// scope is rejected before the snapshot is mutated. Entering a valid
    /// scope on a thread whose TLS has been destroyed returns
    /// [`ContextError::InvalidContext`] without installing anything.
    pub(crate) fn enter(&self) -> Result<ContextGuard, ContextError> {
        if !self.is_valid() {
            return Err(ContextError::InvalidContext);
        }

        let already_scoped = SCOPE_ACTIVE
            .try_with(|active| active.get())
            .map_err(|_| ContextError::InvalidContext)?;
        if already_scoped {
            return Err(ContextError::AlreadyScoped);
        }

        // Latch before mutation; clear it if installation fails.
        let _ = SCOPE_ACTIVE.try_with(|active| active.set(true));
        let installed = SYNTHETIC_TLS.try_with(|tls| {
            let mut snapshot = tls.try_borrow_mut().map_err(|_| ContextError::Busy)?;
            let previous = snapshot.clone();
            snapshot.slots.insert(self.title_slot, self.fields);
            Ok(previous)
        });
        let previous = match installed {
            Ok(Ok(previous)) => previous,
            Ok(Err(error)) => {
                let _ = SCOPE_ACTIVE.try_with(|active| active.set(false));
                return Err(error);
            }
            Err(_) => {
                let _ = SCOPE_ACTIVE.try_with(|active| active.set(false));
                return Err(ContextError::InvalidContext);
            }
        };

        Ok(ContextGuard {
            previous,
            title_slot: self.title_slot,
            fields: self.fields,
            state: RestoreState::Armed,
            _not_send_sync: PhantomData,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestoreState {
    Armed,
    Restored,
    Failed,
}

/// Crate-visible RAII scope owner; neither `Send` nor `Sync`.
#[derive(Debug)]
pub(crate) struct ContextGuard {
    previous: SyntheticTlsSnapshot,
    title_slot: u32,
    fields: SyntheticTitleFields,
    state: RestoreState,
    _not_send_sync: PhantomData<Rc<()>>,
}

impl ContextGuard {
    pub(crate) fn is_current(&self) -> bool {
        if self.state != RestoreState::Armed {
            return false;
        }
        if SCOPE_ACTIVE.try_with(|active| active.get()) != Ok(true) {
            return false;
        }
        matches!(
            SYNTHETIC_TLS.try_with(|tls| {
                tls.try_borrow()
                    .map(|snapshot| snapshot.slots.get(&self.title_slot) == Some(&self.fields))
                    .unwrap_or(false)
            }),
            Ok(true)
        )
    }

    /// Restore the exact snapshot and clear the latch.
    ///
    /// `Restored` is an idempotent `true` no-op. Failure becomes terminal
    /// `Failed`: later calls return `false` without retrying, the latch
    /// remains set where accessible, and `is_current` stays `false`.
    pub(crate) fn restore(&mut self) -> bool {
        match self.state {
            RestoreState::Restored => return true,
            RestoreState::Failed => return false,
            RestoreState::Armed => {}
        }

        let restored = SYNTHETIC_TLS
            .try_with(|tls| match tls.try_borrow_mut() {
                Ok(mut snapshot) => {
                    *snapshot = std::mem::take(&mut self.previous);
                    true
                }
                Err(_) => false,
            })
            .unwrap_or(false);
        if !restored {
            self.state = RestoreState::Failed;
            return false;
        }

        match SCOPE_ACTIVE.try_with(|active| active.set(false)) {
            Ok(()) => {
                self.state = RestoreState::Restored;
                true
            }
            Err(_) => {
                self.state = RestoreState::Failed;
                false
            }
        }
    }
}

impl Drop for ContextGuard {
    fn drop(&mut self) {
        let _ = self.restore();
    }
}

/// Clone the current thread's complete synthetic TLS snapshot.
pub fn synthetic_tls_snapshot() -> Result<SyntheticTlsSnapshot, ContextError> {
    match SYNTHETIC_TLS.try_with(|tls| {
        tls.try_borrow()
            .map(|snapshot| (*snapshot).clone())
            .map_err(|_| ContextError::Busy)
    }) {
        Ok(snapshot) => snapshot,
        Err(_) => Err(ContextError::InvalidContext),
    }
}

/// Replace the current thread's complete synthetic TLS snapshot.
///
/// Returns the previous snapshot. Replacement is rejected with
/// [`ContextError::Busy`] while a provider scope is active, so a callback
/// cannot change the ambient model underneath its own scope through this
/// host API.
pub fn replace_synthetic_tls(
    snapshot: SyntheticTlsSnapshot,
) -> Result<SyntheticTlsSnapshot, ContextError> {
    let scoped = SCOPE_ACTIVE
        .try_with(|active| active.get())
        .map_err(|_| ContextError::InvalidContext)?;
    if scoped {
        return Err(ContextError::Busy);
    }

    match SYNTHETIC_TLS.try_with(|tls| {
        tls.try_borrow_mut()
            .map(|mut current| std::mem::replace(&mut *current, snapshot))
            .map_err(|_| ContextError::Busy)
    }) {
        Ok(previous) => previous,
        Err(_) => Err(ContextError::InvalidContext),
    }
}

#[cfg(test)]
pub(crate) fn with_borrowed_tls_for_test<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    SYNTHETIC_TLS.with(|tls| {
        let _borrowed = tls.borrow();
        f()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn fields(sentinel: u64, script: u64) -> SyntheticTitleFields {
        SyntheticTitleFields { sentinel, script }
    }

    fn ambient_snapshot() -> SyntheticTlsSnapshot {
        SyntheticTlsSnapshot {
            host_sentinel: 0xA500_0000_0000_0001,
            slots: BTreeMap::from([
                (0, fields(0x0000_0000_0000_1000, 0x0000_0000_0000_1001)),
                (3, fields(0x0000_0000_0000_3000, 0x0000_0000_0000_3003)),
                (7, fields(0x0000_0000_0000_7000, 0x0000_0000_0000_7007)),
            ]),
        }
    }

    fn reset_ambient(snapshot: SyntheticTlsSnapshot) {
        let _previous = replace_synthetic_tls(snapshot.clone())
            .expect("test reset must happen outside a provider scope");
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after reset"),
            snapshot
        );
    }

    #[test]
    fn normal_scope_installs_exact_fields_and_restores_exact_snapshot() {
        let ambient = ambient_snapshot();
        reset_ambient(ambient.clone());

        let provider =
            SyntheticContextProvider::new(7, fields(0x5E17_0000_0000_0007, 0x5C12_0000_0000_0007));
        assert!(provider.is_valid());
        assert_eq!(provider.saved_title_slot(), 7);

        let mut entries = 0usize;
        let guard = provider.enter().expect("valid provider enters scope");
        entries += 1;
        assert!(guard.is_current());

        let inside = synthetic_tls_snapshot().expect("snapshot inside scope");
        assert_eq!(inside.host_sentinel, ambient.host_sentinel);
        assert_eq!(inside.slots.len(), 3);
        assert_eq!(inside.slots[&7], provider.fields);
        assert_eq!(inside.slots[&0], ambient.slots[&0]);
        assert_eq!(inside.slots[&3], ambient.slots[&3]);

        drop(guard);
        assert_eq!(entries, 1);
        let after = synthetic_tls_snapshot().expect("snapshot after drop");
        assert_eq!(after, ambient);
        assert_eq!(after.slots.len(), 3);
    }

    #[test]
    fn saved_nonzero_slot_leaves_slot_zero_and_others_alone() {
        let ambient = SyntheticTlsSnapshot {
            host_sentinel: 0xA500_0000_0000_0099,
            slots: BTreeMap::from([(0, fields(0x2000, 0x2001)), (9, fields(0x9000, 0x9009))]),
        };
        reset_ambient(ambient.clone());

        let installed = fields(0x7000_0000_0000_0007, 0x7007_0000_0000_0007);
        let provider = SyntheticContextProvider::new(7, installed);
        let guard = provider.enter().expect("nonzero saved slot enters scope");

        let inside = synthetic_tls_snapshot().expect("snapshot inside scope");
        assert_eq!(inside.host_sentinel, ambient.host_sentinel);
        assert_eq!(inside.slots.len(), 3);
        assert_eq!(inside.slots[&0], ambient.slots[&0]);
        assert_eq!(inside.slots[&7], installed);
        assert_eq!(inside.slots[&9], ambient.slots[&9]);
        assert!(guard.is_current());

        drop(guard);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after drop"),
            ambient
        );
    }

    #[test]
    fn invalid_script_or_saved_index_rejected_without_mutation() {
        let ambient = ambient_snapshot();
        reset_ambient(ambient.clone());

        let invalid_script = SyntheticContextProvider::new(7, fields(0xBAD0, 0));
        let invalid_index = SyntheticContextProvider::new(u32::MAX, fields(0xBAD1, 0x5C11));
        let invalid_both = SyntheticContextProvider::new(u32::MAX, fields(0xBAD2, 0));
        let valid = SyntheticContextProvider::new(7, fields(0x600D, 0x600D_0001));

        assert!(!invalid_script.is_valid());
        assert!(!invalid_index.is_valid());
        assert!(!invalid_both.is_valid());
        assert!(valid.is_valid());
        assert_eq!(invalid_index.saved_title_slot(), u32::MAX);

        assert_eq!(
            invalid_script.enter().unwrap_err(),
            ContextError::InvalidContext
        );
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after invalid script"),
            ambient
        );
        assert_eq!(
            invalid_index.enter().unwrap_err(),
            ContextError::InvalidContext
        );
        assert_eq!(
            invalid_both.enter().unwrap_err(),
            ContextError::InvalidContext
        );
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after invalid index"),
            ambient
        );

        let guard = valid.enter().expect("valid provider still enters");
        assert!(guard.is_current());
        drop(guard);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after valid scope"),
            ambient
        );
    }

    #[test]
    fn nested_scope_and_replacement_rejected_until_drop() {
        let ambient = ambient_snapshot();
        reset_ambient(ambient.clone());

        let outer_fields = fields(0xAA00, 0xAA07);
        let outer = SyntheticContextProvider::new(7, outer_fields);
        let inner = SyntheticContextProvider::new(9, fields(0xBB00, 0xBB09));

        let mut outer_entries = 0usize;
        let mut inner_entries = 0usize;
        let guard = outer.enter().expect("outer provider enters scope");
        outer_entries += 1;
        assert!(guard.is_current());

        assert_eq!(inner.enter().unwrap_err(), ContextError::AlreadyScoped);
        assert_eq!(outer_entries, 1);
        assert_eq!(inner_entries, 0);
        assert!(guard.is_current());

        let replacement = SyntheticTlsSnapshot {
            host_sentinel: 0xDEAD,
            slots: BTreeMap::from([(1, fields(1, 2))]),
        };
        assert_eq!(
            replace_synthetic_tls(replacement.clone()).unwrap_err(),
            ContextError::Busy
        );

        let inside = synthetic_tls_snapshot().expect("snapshot after rejections");
        assert_eq!(inside.host_sentinel, ambient.host_sentinel);
        assert_eq!(inside.slots.len(), 3);
        assert_eq!(inside.slots[&7], outer_fields);
        assert_eq!(inside.slots[&0], ambient.slots[&0]);
        assert_eq!(inside.slots[&3], ambient.slots[&3]);
        assert!(!inside.slots.contains_key(&9));

        drop(guard);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after outer drop"),
            ambient
        );

        let second_guard = inner.enter().expect("inner provider enters after drop");
        inner_entries += 1;
        assert!(second_guard.is_current());
        drop(second_guard);
        assert_eq!(inner_entries, 1);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after inner drop"),
            ambient
        );

        let previous = replace_synthetic_tls(replacement.clone())
            .expect("replacement succeeds after scopes end");
        assert_eq!(previous, ambient);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after replacement"),
            replacement
        );
    }

    #[test]
    fn unwind_restores_exact_snapshot_and_clears_scope() {
        let ambient = ambient_snapshot();
        reset_ambient(ambient.clone());

        let installed = fields(0x5EED_0000_0000_0007, 0x5C12_0000_0000_0007);
        let provider = SyntheticContextProvider::new(7, installed);
        let mut expected_inside = ambient.clone();
        expected_inside.slots.insert(7, installed);

        let mut entries = 0usize;
        let mut inside_current = None;
        let mut inside_snapshot = None;
        let result = catch_unwind(AssertUnwindSafe(|| {
            let guard = provider.enter().expect("valid provider enters scope");
            entries += 1;
            inside_current = Some(guard.is_current());
            inside_snapshot =
                Some(synthetic_tls_snapshot().expect("snapshot inside unwinding scope"));
            panic!("synthetic unwind probe");
        }));

        assert!(result.is_err());
        assert_eq!(entries, 1);
        assert_eq!(inside_current, Some(true));
        assert_eq!(inside_snapshot, Some(expected_inside.clone()));
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after unwind"),
            ambient
        );

        let guard = provider.enter().expect("provider re-enters after unwind");
        entries += 1;
        assert!(guard.is_current());
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot in second scope"),
            expected_inside
        );
        drop(guard);
        assert_eq!(entries, 2);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after second drop"),
            ambient
        );
    }

    #[test]
    fn replace_outside_scope_swaps_and_returns_previous_exactly() {
        reset_ambient(SyntheticTlsSnapshot::default());
        let empty = synthetic_tls_snapshot().expect("default snapshot");
        assert_eq!(empty.host_sentinel, 0);
        assert_eq!(empty.slots.len(), 0);

        let replacement = ambient_snapshot();
        let previous =
            replace_synthetic_tls(replacement.clone()).expect("replacement outside scope");
        assert_eq!(previous, SyntheticTlsSnapshot::default());
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after replacement"),
            replacement
        );
    }

    #[test]
    fn zero_is_legitimate_saved_slot() {
        let ambient = SyntheticTlsSnapshot {
            host_sentinel: 0xA500_0000_0000_0000,
            slots: BTreeMap::from([
                (0, fields(0x0100, 0x0101)),
                (2, fields(0x0200, 0x0202)),
                (5, fields(0x0500, 0x0505)),
            ]),
        };
        reset_ambient(ambient.clone());

        let installed = fields(0x2000, 0x2000_0001);
        let provider = SyntheticContextProvider::new(0, installed);
        assert!(provider.is_valid());
        assert_eq!(provider.saved_title_slot(), 0);

        let guard = provider.enter().expect("slot zero enters scope");
        let inside = synthetic_tls_snapshot().expect("snapshot inside scope");
        assert_eq!(inside.host_sentinel, ambient.host_sentinel);
        assert_eq!(inside.slots.len(), 3);
        assert_eq!(inside.slots[&0], installed);
        assert_eq!(inside.slots[&2], ambient.slots[&2]);
        assert_eq!(inside.slots[&5], ambient.slots[&5]);
        assert!(guard.is_current());

        drop(guard);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after drop"),
            ambient
        );
    }

    #[test]
    fn explicit_restore_is_idempotent_and_restores_exact_snapshot_once() {
        let ambient = ambient_snapshot();
        reset_ambient(ambient.clone());

        let installed = fields(0xE007, 0xE107);
        let provider = SyntheticContextProvider::new(7, installed);
        let mut entries = 0usize;
        let mut guard = provider.enter().expect("valid provider enters scope");
        entries += 1;

        let mut expected_inside = ambient.clone();
        expected_inside.slots.insert(7, installed);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot inside scope"),
            expected_inside
        );

        assert!(guard.restore());
        assert!(!guard.is_current());
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after explicit restore"),
            ambient
        );

        let replacement = SyntheticTlsSnapshot {
            host_sentinel: 0xB500_0000_0000_0004,
            slots: BTreeMap::from([(4, fields(0x0400, 0x0404))]),
        };
        assert_eq!(
            replace_synthetic_tls(replacement.clone()).expect("replacement after explicit restore"),
            ambient
        );
        assert!(guard.restore());
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after second restore"),
            replacement
        );

        drop(guard);
        assert_eq!(entries, 1);
        assert_eq!(
            synthetic_tls_snapshot().expect("snapshot after drop"),
            replacement
        );
    }

    struct ForcedFailureOutcome {
        restored: bool,
        current_after_failure: bool,
        enter_after_failure: ContextError,
        snapshot_after_failure: SyntheticTlsSnapshot,
        replacement_after_failure: ContextError,
        restored_again: bool,
        snapshot_after_second_restore: SyntheticTlsSnapshot,
        snapshot_after_drop: SyntheticTlsSnapshot,
        restore_calls: usize,
    }

    #[test]
    fn forced_borrowed_restore_failure_fails_closed_on_fresh_thread() {
        let main_ambient = ambient_snapshot();
        reset_ambient(main_ambient.clone());

        let outcome = std::thread::spawn(|| {
            let ambient = SyntheticTlsSnapshot {
                host_sentinel: 0xA500_0000_0000_0501,
                slots: BTreeMap::from([(0, fields(0x0100, 0x0101)), (7, fields(0x7000, 0x7007))]),
            };
            let _previous = replace_synthetic_tls(ambient)
                .expect("fresh-thread ambient installs outside scope");

            let installed = fields(0xF007, 0xF107);
            let provider = SyntheticContextProvider::new(7, installed);
            let mut guard = provider.enter().expect("fresh-thread scope enters");
            let mut restore_calls = 0usize;

            let restored = with_borrowed_tls_for_test(|| guard.restore());
            restore_calls += 1;
            let current_after_failure = guard.is_current();
            let enter_after_failure = match provider.enter() {
                Ok(_) => ContextError::Busy,
                Err(error) => error,
            };
            let snapshot_after_failure =
                synthetic_tls_snapshot().expect("snapshot after failed restore");
            let replacement_after_failure = match replace_synthetic_tls(SyntheticTlsSnapshot {
                host_sentinel: 0xBAD,
                slots: BTreeMap::from([(1, fields(1, 2))]),
            }) {
                Ok(_) => ContextError::InvalidContext,
                Err(error) => error,
            };
            let restored_again = guard.restore();
            restore_calls += 1;
            let snapshot_after_second_restore =
                synthetic_tls_snapshot().expect("snapshot after second restore");
            drop(guard);
            let snapshot_after_drop =
                synthetic_tls_snapshot().expect("snapshot after failed guard drop");

            ForcedFailureOutcome {
                restored,
                current_after_failure,
                enter_after_failure,
                snapshot_after_failure,
                replacement_after_failure,
                restored_again,
                snapshot_after_second_restore,
                snapshot_after_drop,
                restore_calls,
            }
        })
        .join()
        .expect("forced restore thread joins without panic");

        let expected_inside = SyntheticTlsSnapshot {
            host_sentinel: 0xA500_0000_0000_0501,
            slots: BTreeMap::from([(0, fields(0x0100, 0x0101)), (7, fields(0xF007, 0xF107))]),
        };
        assert!(!outcome.restored);
        assert!(!outcome.current_after_failure);
        assert_eq!(outcome.enter_after_failure, ContextError::AlreadyScoped);
        assert_eq!(outcome.snapshot_after_failure, expected_inside);
        assert_eq!(outcome.replacement_after_failure, ContextError::Busy);
        assert!(!outcome.restored_again);
        assert_eq!(outcome.snapshot_after_second_restore, expected_inside);
        assert_eq!(outcome.snapshot_after_drop, expected_inside);
        assert_eq!(outcome.restore_calls, 2);
        assert_eq!(
            synthetic_tls_snapshot().expect("main-thread snapshot after join"),
            main_ambient
        );
    }
}
