//! Work the next submission needs, sent while the graphics queue has nothing
//! to run.
//!
//! Between two submissions the title still records, and the graphics queue may
//! have run everything it was sent. Copies and texture uploads for the next
//! submission wait on the CPU by then: the copies for a full batch
//! (`crate::heapfeed::Pending`), the uploads for the submission itself. The
//! next submission then sent them, signalled the copy queue behind them and
//! stood at that signal, with the card idle in front of it. In the timed run
//! `20261227-001241-135f7d` 9.9 of 9.9 submissions a frame were put behind the
//! copy queue, and those that found the queue dry stood there for 1.75 of the
//! 2.3 ms a frame it cost. The card's clock counts that as occupied: the queue
//! holds lists.
//!
//! **The feed** ([`feeds`], `SENTINEL_IDLE_FEED`). The card's clock tells when
//! the graphics queue has run dry ([`ran_dry`]) and wakes the copy worker,
//! which sends what waits, ahead of submission `started() + 1`, and signals
//! the copies at once so that a submission may find them done. While the queue
//! stays dry the worker is woken for smaller batches. Nothing is guessed: all
//! of it goes ahead of the next submission in any case, and nothing goes
//! earlier while the queue has work.
//!
//! *Order.* The feed holds the submission lock, so it lies between two whole
//! submissions: behind all of the last one and ahead of all of the next, where
//! the next one's own sends lie. *Lifetime.* What it uses is kept until
//! submission `started() + 1` has finished, never by `started()`, which has
//! usually finished already. *Left out*: tile mappings and the pieces that need
//! them (`crate::sparse` lets go by `started()`), readback objects' bytes (they
//! go with a submission's own order), and textures whose bytes are still being
//! read (the lock would be held for the reading).
//!
//! **The last copies** ([`Host::copies_here`], `SENTINEL_DRY_COPIES`). What a
//! submission's preparing adds (constants, tables, the newest heap bytes) can
//! only go at its end. With the graphics queue dry these few go on that queue
//! itself, ahead of the lists, with no hand-over between queues. With the queue
//! busy the copy queue takes them beside its work, as before.
//!
//! *Order.* The graphics queue goes behind the copy queue's earlier copies
//! first, and the copy queue behind these before its next ones
//! ([`Host::copies_behind_here`]): two copies of the same bytes land in the
//! order they were taken.
//!
//! **Both are off unless asked for.** By turns of 6 s in the game, on an
//! RX 7700 XT, the feed changed the frame by +0.01 +/- 0.06 ms at equal draws
//! though it sent some 5 MB a frame, and the last copies by +0.28 +/- 0.12 ms
//! (`20261227-121558-8a11ed`, `20261227-122321-e7f880`). The other of the
//! two was on throughout each run; both off were not compared.

use super::*;

/// The graphics queue has run everything of ours it was sent, by the card's
/// clock (written under the clock's lock).
static DRY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The most a submission's last copies may be to go on the graphics queue:
/// more is the copy queue's, which moves many bytes faster than it is handed
/// over to.
const HERE_BYTES: u64 = 1 << 20;
const HERE_COPIES: usize = 256;

const RAN_DRY: usize = 0;
const FEEDS: usize = 1;
const FED_COPIES: usize = 2;
const FED_BYTES: usize = 3;
const FED_TEXTURES: usize = 4;
const HERE: usize = 5;
const HERE_COUNT: usize = 6;
const HERE_SUM: usize = 7;
const HERE_LARGE: usize = 8;
const HERE_WAITED: usize = 9;

/// Since the last frame line: the times the graphics queue ran dry; feeds that
/// sent something, their copies and bytes, those that sent textures;
/// submissions whose last copies went on the graphics queue, those copies and
/// their bytes; submissions that found the queue dry with too much for it; and
/// the times the copy queue was told to wait for such copies.
static COUNTS: [std::sync::atomic::AtomicU64; 10] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 10];

fn count(at: usize, n: u64) {
    COUNTS[at].fetch_add(n, Ordering::Relaxed);
}

/// The graphics queue is dry (`true`), or was sent something. Under the lock of
/// the card's clock, so that the last change told is the last that happened.
pub(super) fn dry(on: bool) {
    DRY.store(on, Ordering::Release);
}

/// The graphics queue ran dry just now: the copy worker sends what waits.
/// Called with no lock held.
pub(super) fn ran_dry() {
    count(RAN_DRY, 1);
    if crate::perf_flags::idle_feed()
        && (crate::heapfeed::queued()
            || crate::shadow::owned_sends_waiting()
            || crate::mips::waiting()
            || crate::texevents::waiting().is_some())
    {
        crate::heapfeed::wake_worker();
    }
}

/// Whether the graphics queue has run everything of ours it was sent.
pub(crate) fn is_dry() -> bool {
    DRY.load(Ordering::Acquire)
}

/// Whether the copy worker feeds a dry graphics queue now. Asked at every
/// staged copy.
pub(crate) fn feeds() -> bool {
    DRY.load(Ordering::Acquire) && crate::perf_flags::idle_feed()
}

/// Whether copies of `lens` bytes may go on the graphics queue.
fn fits(lens: impl ExactSizeIterator<Item = u64>) -> bool {
    lens.len() <= HERE_COPIES && lens.fold(0u64, u64::saturating_add) <= HERE_BYTES
}

/// For the frame-rate line.
pub(super) fn line(frames: f64) {
    let c = COUNTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed));
    if !crate::frame_profile::utc_enabled() {
        return;
    }
    let n = |at: usize| c[at] as f64 / frames;
    tracing::info!(
        "idle feed: frames={frames:.0} ran_dry={:.1} feeds={:.1} fed_copies={:.1} fed_mb={:.3} texture_feeds={:.2} \
         here={:.1} here_copies={:.1} here_mb={:.3} here_too_large={:.1} copy_queue_waits={:.2}",
        n(RAN_DRY),
        n(FEEDS),
        n(FED_COPIES),
        n(FED_BYTES) / 1e6,
        n(FED_TEXTURES),
        n(HERE),
        n(HERE_COUNT),
        n(HERE_SUM) / 1e6,
        n(HERE_LARGE),
        n(HERE_WAITED),
    );
}

impl Host {
    /// Whether host queue `queue` has run every submission's lists it was
    /// sent. (The layer's sends ahead of a submission being prepared are not
    /// counted.)
    fn has_run(&self, queue: usize) -> bool {
        // SAFETY: a plain query.
        let done = unsafe { self.fences[queue].GetCompletedValue() };
        done >= self.signalled[queue].load(Ordering::Acquire)
    }

    /// Whether the last copies of a submission to `queue` may go on it
    /// ([`Host::copies_here`]). Both host queues have run what they were sent:
    /// the graphics queue would stand meanwhile, and no compute flight has to
    /// be waited for.
    pub(super) fn dry_for_copies(&self, queue: usize) -> bool {
        queue == crate::queues::GRAPHICS
            && crate::perf_flags::dry_copies()
            && self.has_run(crate::queues::GRAPHICS)
            && self.has_run(crate::queues::COMPUTE)
    }

    /// Behind the copy worker's copies for submission `number`, not started
    /// yet, under the submission lock: with the graphics queue still dry, the
    /// copies are signalled and the textures that wait go up. `copies`: how
    /// many copies the worker sent, and their bytes.
    pub(super) fn feed_dry(&self, number: u64, copies: (u64, u64)) {
        if !feeds() {
            return;
        }
        // Now and not at the submission: it stands behind no signal that was
        // reached before it came.
        self.signal_copies();
        let textures = match crate::texevents::waiting() {
            Some(read) => read,
            None => crate::mips::waiting(),
        };
        if textures {
            // The profiler's stage of this thread ends with the guard.
            let _zone = sentinel_tracy::ON
                .then(|| crate::submitzones::enter(crate::submitzones::Place::TextureSend));
            self.object_send(number);
            self.texture_send(number);
            crate::cardzones::layers_carried();
            count(FED_TEXTURES, 1);
        }
        if textures || copies.0 != 0 {
            count(FEEDS, 1);
            count(FED_COPIES, copies.0);
            count(FED_BYTES, copies.1);
        }
    }

    /// `copies` on the graphics queue, ahead of the lists of submission
    /// `number`, which is being prepared for that queue; in the order given,
    /// as [`Host::copy_send_refs`] makes them on the copy queue. False if they
    /// are too many or no list could be recorded: nothing was sent then. The
    /// caller keeps what they name until `number` has finished.
    ///
    /// The list is an `ExecuteCommandLists` call of its own, so every buffer
    /// it promotes is back in the common state for the lists behind it, as it
    /// is after the copy queue. The transitions order overlapping runs, and
    /// the copies before all later reads and shader writes.
    pub(super) fn copies_here(&self, number: u64, copies: &[CopyRef<'_>]) -> bool {
        if !fits(copies.iter().map(|c| c.len)) {
            count(HERE_LARGE, 1);
            return false;
        }
        let runs = copy_runs(copies);
        if runs.is_empty() {
            return true;
        }
        let Some((lease, list)) = self.small_list() else {
            return false;
        };
        crate::cardzones::layer(&list, true, "layer: last copies ahead of a dry submission");
        let mut bytes = 0;
        // SAFETY: an open list of ours; live buffers, the copies inside them.
        let closed = unsafe {
            for run in &runs {
                let mut into: Vec<&ID3D12Resource> = Vec::new();
                for c in run.iter().map(|&i| &copies[i]) {
                    list.CopyBufferRegion(c.to, c.at, c.from, c.offset, c.len);
                    bytes += c.len;
                    if !into.iter().any(|to| to.as_raw() == c.to.as_raw()) {
                        into.push(c.to);
                    }
                }
                for (from, to) in [
                    (
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                    ),
                    (
                        D3D12_RESOURCE_STATE_GENERIC_READ,
                        D3D12_RESOURCE_STATE_COMMON,
                    ),
                ] {
                    let moves: Vec<_> = into.iter().map(|b| transition(b, from, to)).collect();
                    list.ResourceBarrier(&moves);
                }
            }
            crate::cardzones::layer_close(&list);
            crate::submitzones::host(|| list.Close())
        };
        if let Err(e) = closed {
            tracing::warn!(error = %e, "copies ahead of a dry submission: no list; the copy queue takes them");
            return false;
        }
        // Behind the copy queue's copies of the same bytes, taken earlier.
        self.behind_copies(crate::queues::GRAPHICS);
        // (Marks the send, for a later compute submission to go behind.)
        self.graphics_send(crate::queues::SEND_COPIES, |_| false);
        let value = self.here_sent.load(Ordering::Relaxed) + 1;
        let sent = crate::submitzones::host(|| {
            self.execute_ahead(&list)?;
            // SAFETY: our queue and a fence of ours.
            unsafe { self.queues[crate::queues::GRAPHICS].Signal(&self.here_fence, value) }
        });
        if let Err(e) = sent {
            fail(format_args!(
                "a submission's last copies could not be sent on the graphics queue ({e})"
            ));
        }
        self.here_sent.store(value, Ordering::Relaxed);
        self.card_sent(crate::queues::GRAPHICS);
        keep_small(number, (lease, list), Vec::new());
        count(HERE, 1);
        count(HERE_COUNT, runs.iter().map(|r| r.len() as u64).sum());
        count(HERE_SUM, bytes);
        true
    }

    /// The copy queue runs nothing sent to it from here on before the graphics
    /// queue has made the copies [`Host::copies_here`] sent it: later bytes of
    /// the same place land last. Under the submission lock, as every send to
    /// the copy queue is. The copy queue's signal those copies stand behind was
    /// sent before this wait, so neither queue waits for the other.
    pub(super) fn copies_behind_here(&self) {
        let value = self.here_sent.load(Ordering::Relaxed);
        if value <= self.here_waited.load(Ordering::Relaxed) {
            return;
        }
        self.here_waited.store(value, Ordering::Relaxed);
        // SAFETY: a plain query; our queue and a fence of ours, at a value
        // whose signal is on the graphics queue.
        unsafe {
            if self.here_fence.GetCompletedValue() >= value {
                return;
            }
            if let Err(e) = self.copy_queue.Wait(&self.here_fence, value) {
                fail(format_args!(
                    "the copy queue could not be told to wait for the graphics queue's copies ({e})"
                ));
            }
        }
        count(HERE_WAITED, 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::queues::GRAPHICS;

    /// Two buffers in the card's memory with their upload memory, and copies
    /// from it. Sources stay alive with this.
    struct Bench {
        host: &'static Host,
        card: ID3D12Resource,
        up: ID3D12Resource,
        data: *mut u8,
    }

    impl Bench {
        fn new() -> Bench {
            let host = host().expect("a device");
            settle_for_fence();
            let (up, data) = host.shared_buffer(Pool::Bind, 65536).unwrap();
            let card = host.uav_buffer(Pool::Bind, 65536).unwrap();
            Bench {
                host,
                card,
                up,
                data,
            }
        }

        fn fill(&self, at: usize, len: usize, value: u8) {
            // SAFETY: inside the mapping; no copy sent reads these bytes yet.
            unsafe { self.data.add(at).write_bytes(value, len) };
        }

        fn copy(&self, offset: u64, at: u64, len: u64) -> CopyRef<'_> {
            CopyRef {
                class: CopyClass::Heap,
                to: &self.card,
                from: &self.up,
                offset,
                at,
                len,
            }
        }

        /// The card's first `len` bytes, read by a submission of the
        /// production path.
        fn read(&self, len: usize) -> Vec<u8> {
            let (output, result) = self.host.shared_buffer(Pool::Bind, 65536).unwrap();
            let list = self.host.new_list().unwrap();
            // SAFETY: an open list, live buffers; read once it has run.
            unsafe {
                list.list
                    .CopyBufferRegion(&output, 0, &self.card, 0, len as u64)
            };
            list.close_title();
            self.host.execute(&[&list]);
            list.release();
            // SAFETY: the submission was waited for.
            unsafe {
                self.host.device.GetDeviceRemovedReason().unwrap();
                std::slice::from_raw_parts(result, len).to_vec()
            }
        }
    }

    /// Both switches as a test wants them, until dropped.
    struct Switched;

    impl Switched {
        fn to(on: bool) -> Switched {
            *crate::perf_flags::IDLE_FOR_TEST.lock().unwrap() = Some(on);
            Switched
        }
    }

    impl Drop for Switched {
        fn drop(&mut self) {
            *crate::perf_flags::IDLE_FOR_TEST.lock().unwrap() = None;
        }
    }

    /// With nothing asked for, a dry queue changes nothing.
    #[test]
    fn neither_part_acts_unless_asked_for() {
        for var in ["SENTINEL_IDLE_FEED", "SENTINEL_DRY_COPIES", "SENTINEL_AB"] {
            if std::env::var_os(var).is_some() {
                return;
            }
        }
        let b = Bench::new();
        dry(true);
        assert!(!feeds());
        assert!(!b.host.dry_for_copies(GRAPHICS));
        let _switched = Switched::to(true);
        assert!(feeds());
        assert!(b.host.dry_for_copies(GRAPHICS));
    }

    #[test]
    fn only_few_and_small_copies_go_on_the_graphics_queue() {
        assert!(fits([HERE_BYTES].into_iter()));
        assert!(!fits([HERE_BYTES, 1].into_iter()));
        assert!(!fits([u64::MAX, 2].into_iter()));
        assert!(fits(vec![1; HERE_COPIES].into_iter()));
        assert!(!fits(vec![1; HERE_COPIES + 1].into_iter()));
    }

    /// Copies of the same bytes on the copy queue, the graphics queue and the
    /// copy queue again, with the graphics queue held back so that a missing
    /// wait would let the last overtake the one before it.
    #[test]
    fn copies_on_both_queues_land_in_the_order_they_were_taken() {
        let b = Bench::new();
        for (at, value) in [(0, 1), (256, 2), (512, 3), (768, 4)] {
            b.fill(at, 256, value);
        }
        // SAFETY: a live device; the gate is opened below.
        let gate: ID3D12Fence = unsafe {
            let gate: ID3D12Fence = b.host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            b.host.queues[GRAPHICS].Wait(&gate, 1).unwrap();
            gate
        };
        {
            let _submitted = b.host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            let number = started() + 1;
            b.host.copy_send_refs(number, &[b.copy(0, 0, 256)]);
            // Overlapping runs within one send: the later one wins.
            assert!(
                b.host
                    .copies_here(number, &[b.copy(256, 64, 192), b.copy(512, 128, 128)])
            );
            b.host.copy_send_refs(number, &[b.copy(768, 192, 64)]);
        }

        // Time for a copy queue that waits for nothing to go ahead.
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: our fence.
        unsafe { gate.Signal(1).unwrap() };
        let mut want = vec![1u8; 64];
        for value in [2, 3, 4] {
            want.extend([value; 64]);
        }
        assert_eq!(b.read(256), want);
        assert!(b.host.log_messages().is_none());
    }

    #[test]
    fn a_refused_send_leaves_the_queues_as_they_were() {
        let b = Bench::new();
        let _submitted = b.host.submitted.lock().unwrap_or_else(|e| e.into_inner());
        let sent = b.host.here_sent.load(Ordering::Relaxed);
        let many: Vec<_> = (0..=HERE_COPIES as u64)
            .map(|i| b.copy(i * 4, i * 4, 4))
            .collect();
        assert!(!b.host.copies_here(started() + 1, &many));
        assert_eq!(b.host.here_sent.load(Ordering::Relaxed), sent);
        assert!(b.host.copies_here(started() + 1, &[]));
        assert_eq!(b.host.here_sent.load(Ordering::Relaxed), sent);
    }

    /// A signal the feed made and the card reached is no wait for the
    /// submission behind it.
    #[test]
    fn copies_signalled_and_done_put_no_wait_on_the_queue() {
        let b = Bench::new();
        b.fill(0, 256, 9);
        {
            let _submitted = b.host.submitted.lock().unwrap_or_else(|e| e.into_inner());
            b.host.copy_send_refs(started() + 1, &[b.copy(0, 0, 256)]);
            b.host.signal_copies();
            let value = b.host.copy_sent.load(Ordering::Acquire);
            // SAFETY: our fence; a null event waits here.
            unsafe {
                b.host
                    .copy_fence
                    .SetEventOnCompletion(value, HANDLE::default())
                    .unwrap()
            };
            let waits = COPY_WAITS[1].load(Ordering::Relaxed);
            b.host.behind_copies(GRAPHICS);
            assert_eq!(COPY_WAITS[1].load(Ordering::Relaxed), waits);
            assert_eq!(
                b.host.copy_sent.load(Ordering::Acquire),
                value,
                "signalled once"
            );
        }
        assert_eq!(b.read(256), [9; 256]);
    }

    /// What an early send uses lives until the submission it goes ahead of has
    /// finished, though every one started has.
    #[test]
    fn early_work_is_kept_for_the_submission_to_come() {
        struct Flag(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Flag {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let b = Bench::new();
        let _submitted = b.host.submitted.lock().unwrap_or_else(|e| e.into_inner());
        FINISHED.store(started(), Ordering::Release);
        let gone = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        retire_at(started() + 1, Flag(gone.clone()));
        bury(started());
        assert!(!gone.load(Ordering::Relaxed));
        bury(started() + 1);
        assert!(gone.load(Ordering::Relaxed));
    }

    #[test]
    fn dry_is_told_by_the_clock_and_ends_with_the_next_send() {
        let b = Bench::new();
        let gate: ID3D12Fence =
            // SAFETY: a live device.
            unsafe { b.host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
        // SAFETY: our queue and fence, opened below.
        unsafe { b.host.queues[GRAPHICS].Wait(&gate, 1).unwrap() };
        b.host.card_sent(GRAPHICS);
        assert!(!DRY.load(Ordering::Acquire));
        // SAFETY: our fence.
        unsafe { gate.Signal(1).unwrap() };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !DRY.load(Ordering::Acquire) {
            assert!(
                std::time::Instant::now() < until,
                "the clock tells that the queue ran dry"
            );
            std::thread::yield_now();
        }
    }

    /// The mip handles' real drain ahead of a submission that has not started:
    /// its texture and upload memory outlive every submission that has.
    #[test]
    fn an_early_drain_keeps_its_textures_for_the_submission_to_come() {
        use crate::texevents::{Hosted, handle_shape};
        let b = Bench::new();
        // A 64 by 64 texture of one level, RGBA8.
        let key = [3, 0, 0, 0, 64, 0, 64, 1 | 1 << 16, 28, 1, 0, 0, 0, 0];
        let shape = handle_shape(&key, 0).expect("a shape the handles take");
        let into = Hosted::for_handle(&shape).unwrap();
        let kept = std::sync::Arc::downgrade(&into);
        let footprint = D3D12_PLACED_SUBRESOURCE_FOOTPRINT {
            Offset: 0,
            Footprint: D3D12_SUBRESOURCE_FOOTPRINT {
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                Width: 64,
                Height: 64,
                Depth: 1,
                RowPitch: 256,
            },
        };
        crate::mips::queue_for_test(crate::mips::Op::Upload {
            into,
            buffer: b.up.clone(),
            copies: vec![(0, footprint)],
        });
        assert!(crate::mips::waiting());
        let _submitted = b.host.submitted.lock().unwrap_or_else(|e| e.into_inner());
        FINISHED.store(started(), Ordering::Release);
        let number = started() + 1;
        b.host.mips_send(number);
        assert!(!crate::mips::waiting());
        bury(started());
        assert!(kept.upgrade().is_some(), "the card may still copy into it");
        assert!(
            SMALL_LISTS
                .lock()
                .unwrap()
                .iter()
                .any(|l| l.0 == number && l.1.is_some())
        );
        // SAFETY: the clock's signal is behind the drain; a null event waits.
        unsafe {
            let clock = b.host.card_clock().unwrap();
            let sent = clock.state.lock().unwrap().sent[GRAPHICS];
            clock.fences[GRAPHICS]
                .SetEventOnCompletion(sent, HANDLE::default())
                .unwrap();
            b.host.device.GetDeviceRemovedReason().unwrap();
        }
        bury(number);
        assert!(kept.upgrade().is_none());
        assert!(b.host.log_messages().is_none());
    }

    /// Submissions sent ahead and not waited for, with stores to a table, bytes
    /// of a buffer object and feeds between them at random: each reads what was
    /// written before it, whichever queue carried it. An object's next bytes
    /// may overtake a flight, as before; so each submission has an object of its
    /// own, and the table's words rise. With the switches on and off.
    #[test]
    #[ignore = "needs SENTINEL_TEST_WARP=1"]
    fn submissions_read_what_was_written_before_them_with_feeds_between() {
        assert!(warp_for_test(), "set SENTINEL_TEST_WARP=1");
        for on in [true, false] {
            let _switched = Switched::to(on);
            submissions_with_feeds_between(on);
        }
    }

    fn submissions_with_feeds_between(on: bool) {
        const ROUNDS: usize = 300;
        const LEN: usize = 5000;
        let host = host().expect("the CPU's rasterizer");
        let (table, _, data, mirror) =
            crate::cardmirror::table(host, 1 << 16, "idle feed table").unwrap();
        let mirror = mirror.expect("a table with a twin");
        let (output, result) = host
            .shared_buffer(Pool::Bind, (ROUNDS * 512) as u64)
            .unwrap();
        let (mut seed, before) = (
            0x9e37_79b9u32,
            COUNTS.each_ref().map(|c| c.load(Ordering::Relaxed)),
        );
        let mut titles = Vec::new();
        for round in 0..ROUNDS {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            if seed >> 30 == 0 {
                settle_for_fence();
            }
            let mut title = vec![round as u8; LEN];
            let copy = crate::shadow::object_for_test(title.as_ptr() as usize, LEN);
            crate::shadow::close_for_test(&copy, false);
            if seed >> 29 & 1 == 0 {
                // The worker's feed, as if the clock had just told it.
                dry(true);
                host.send_announced();
                title[300..400].fill(!(round as u8));
                crate::shadow::close_for_test(&copy, false);
            }
            // SAFETY: inside the table's mapping, a word no flight reads.
            unsafe {
                (data as *mut u32)
                    .add(round * 7)
                    .write_volatile(round as u32 + 1)
            };
            mirror.stored(round * 7);
            let list = host.new_list().unwrap();
            let at = (round * 512) as u64;
            // SAFETY: an open list and live buffers.
            unsafe {
                list.list
                    .CopyBufferRegion(&output, at, &copy.buffer, 200, 256);
                list.list
                    .CopyBufferRegion(&output, at + 256, &table, round as u64 * 28, 4);
            }
            list.close_title();
            host.execute_late(
                vec![crate::list::ownership_tests::detached(list)],
                vec![0],
                GRAPHICS,
                [0; 2],
            );
            titles.push((title, copy));
        }
        settle_for_fence();
        for (round, (title, _)) in titles.iter().enumerate() {
            // SAFETY: every submission has landed.
            let got = unsafe { std::slice::from_raw_parts(result.add(round * 512), 260) };
            assert!(
                got[..256] == title[200..456],
                "round {round}: the object's bytes"
            );
            assert_eq!(
                got[256..],
                (round as u32 + 1).to_le_bytes(),
                "round {round}: the table's word"
            );
        }
        // SAFETY: a plain query.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
        assert!(host.log_messages().is_none());
        for at in [FEEDS, FED_COPIES, HERE] {
            assert_eq!(
                COUNTS[at].load(Ordering::Relaxed) > before[at],
                on,
                "count {at}"
            );
        }
    }
}
