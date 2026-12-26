//! The bytes of buffer objects used under an open write lock, read for a
//! submission by helper threads.
//!
//! A list that used such an object needs its bytes as they are at the list's
//! submission (`crate::bufobj`). The submitting thread read them itself, in
//! the middle of preparing the lists: up to 16 MB a frame in runs of build
//! `c44cadc`, on the thread the card waits for. Here the submission names
//! the objects as it begins ([`Host::begin_objects`]), helpers read them while
//! the lists are prepared, and the submission takes what no helper has begun
//! and waits for what one has ([`Job::finish`]) before it drains the uploads.
//! A helper the system does not run costs nothing but its help.
//!
//! **Why reading at the submission's begin is as good.** The title has
//! submitted the lists by then, and its GPU could run them at once: what they
//! read is written. Nothing the layer does for the lists on the CPU writes an
//! object of the class: such a write puts it out of the class
//! (`crate::bufobj::Leave::LayerWrite`).
//!
//! `SENTINEL_OBJECT_HELPERS=1` turns the helpers on
//! ([`crate::perf_flags::object_helpers`]); without them the submission reads
//! all of it at the same place as before.

use super::*;
use crate::bufobj::Object;
use std::sync::atomic::{AtomicU64, AtomicUsize};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Condvar, OnceLock};

const HELPERS: usize = 2;
/// Bytes under which waking a helper costs more than it saves.
const LEAST: usize = 256 << 10;

/// Since the last frame line: submissions with objects to read, the objects,
/// their bytes, the objects helpers read, the microseconds the submitting
/// threads spent reading and waiting.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];

/// The report's line, per frame.
pub(super) fn line(frames: f64) {
    let [jobs, objects, bytes, helped, us] = COUNTS
        .each_ref()
        .map(|c| c.swap(0, Ordering::Relaxed) as f64 / frames);
    tracing::info!(
        "objects at submission: frames={frames:.0} submissions={jobs:.1} objects={objects:.1} mb={:.3} \
         helped={helped:.1} submit_thread_ms={:.3}",
        bytes / 1e6,
        us / 1e3,
    );
}

/// The objects of one submission.
pub(super) struct Job {
    objects: Vec<Arc<Object>>,
    /// Reads one object and queues its bytes.
    read: fn(&Arc<Object>),
    next: AtomicUsize,
    left: Mutex<usize>,
    done: Condvar,
}

/// An object begun: counted done however its reading ends.
struct Begun<'a>(&'a Job);

impl Drop for Begun<'_> {
    fn drop(&mut self) {
        let mut left = self.0.left.lock().unwrap_or_else(|e| e.into_inner());
        *left -= 1;
        if *left == 0 {
            self.0.done.notify_all();
        }
    }
}

impl Job {
    /// The largest first, so that no thread is left with one at the end.
    fn new(mut objects: Vec<Arc<Object>>, read: fn(&Arc<Object>)) -> Job {
        objects.sort_by_key(|o| std::cmp::Reverse(o.len));
        Job {
            left: Mutex::new(objects.len()),
            objects,
            read,
            next: AtomicUsize::new(0),
            done: Condvar::new(),
        }
    }

    /// Reads the objects no thread has begun: how many it read.
    fn work(&self) -> u64 {
        let mut read = 0;
        while let Some(object) = self.objects.get(self.next.fetch_add(1, Ordering::Relaxed)) {
            let _begun = Begun(self);
            (self.read)(object);
            read += 1;
        }
        read
    }

    /// On the submitting thread: once it returns, every object's bytes are
    /// queued ([`crate::shadow::owned_sends`]). Again, it finds nothing left.
    pub(super) fn finish(&self) {
        if self.objects.is_empty() {
            return;
        }
        let since = std::time::Instant::now();
        self.work();
        let mut left = self.left.lock().unwrap_or_else(|e| e.into_inner());
        while *left != 0 {
            left = self.done.wait(left).unwrap_or_else(|e| e.into_inner());
        }
        COUNTS[4].fetch_add(since.elapsed().as_micros() as u64, Ordering::Relaxed);
    }
}

/// An object's bytes as they are now go up ahead of the submission, if it is
/// still of the class.
fn read_used(object: &Arc<Object>) {
    if !object.in_class() {
        return;
    }
    crate::bufobj::lock_event(object);
    if matches!(
        crate::shadow::object_written(object),
        crate::bufobj::Closed::Sent
    ) {
        crate::bufobj::sent_at_submission(object.len as u64);
    }
}

/// The helpers, made at the first submission that wants them; fewer or none
/// where threads cannot be had.
fn helpers() -> &'static [SyncSender<Arc<Job>>] {
    static MADE: OnceLock<Vec<SyncSender<Arc<Job>>>> = OnceLock::new();
    MADE.get_or_init(|| {
        (0..HELPERS)
            .filter_map(|_| {
                let (tx, rx) = sync_channel::<Arc<Job>>(1);
                std::thread::Builder::new()
                    .name("sentinel-objects".into())
                    .spawn(move || {
                        frame_thread();
                        ahead_of_title();
                        while let Ok(job) = rx.recv() {
                            COUNTS[3].fetch_add(job.work(), Ordering::Relaxed);
                        }
                    })
                    .inspect_err(|error| tracing::warn!(%error, "object helpers: no thread"))
                    .ok()
                    .map(|_| tx)
            })
            .collect()
    })
}

/// Hands `job` to every helper that has none waiting.
fn share(job: &Arc<Job>) {
    for helper in helpers() {
        let _ = helper.try_send(job.clone());
    }
}

/// The objects the lists of `runs` used under an open write lock, each once
/// however many lists used it, for [`Job::finish`]. Called as the submission
/// begins, under its lock.
pub(super) fn begin(runs: &[&HostList]) -> Arc<Job> {
    let mut seen = std::collections::HashSet::new();
    let mut objects = Vec::new();
    for list in runs {
        let used = list.take_open_uses();
        objects.extend(
            used.iter()
                .filter(|o| o.in_class() && seen.insert(Arc::as_ptr(o)))
                .cloned(),
        );
        #[cfg(feature = "diagnostics")]
        if !used.is_empty() {
            crate::bufobj::submitting(used);
        }
    }
    let bytes: usize = objects.iter().map(|o| o.len).sum();
    if !objects.is_empty() {
        for (count, n) in COUNTS.iter().zip([1, objects.len(), bytes]) {
            count.fetch_add(n as u64, Ordering::Relaxed);
        }
    }
    let job = Arc::new(Job::new(objects, read_used));
    if bytes >= LEAST && crate::perf_flags::object_helpers() {
        share(&job);
    }
    job
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(start: usize, len: usize) -> Arc<Object> {
        Object::new(start, len, 0, 0, crate::bufobj::Heap::WcHeap, false, false)
    }

    /// Every object is read exactly once before `finish` returns, with the
    /// helpers busy, idle or not asked.
    #[test]
    fn every_object_is_read_once_before_the_submission_goes_on() {
        static READ: [AtomicU64; 64] = [const { AtomicU64::new(0) }; 64];
        fn read(object: &Arc<Object>) {
            if object.len % 3 == 0 {
                std::thread::sleep(std::time::Duration::from_micros(200));
            }
            READ[object.start / 4096].fetch_add(1, Ordering::Relaxed);
        }
        for round in 0..60usize {
            let n = [0, 1, 2, 64][round % 4];
            let objects = (0..n).map(|i| object(i * 4096, 1 + i)).collect();
            let job = Arc::new(Job::new(objects, read));
            if round % 3 != 0 {
                share(&job);
            }
            job.finish();
            job.finish();
            for (i, count) in READ.iter().enumerate() {
                assert_eq!(count.swap(0, Ordering::Relaxed), u64::from(i < n), "round {round}, {i}");
            }
        }
    }

    /// Uploads made by several threads at once: each copy holds its own
    /// object's newest bytes.
    #[test]
    #[ignore = "needs SENTINEL_TEST_WARP=1"]
    fn uploads_from_several_threads_reach_their_own_copies() {
        assert!(warp_for_test(), "set SENTINEL_TEST_WARP=1");
        let host = host().expect("the CPU's rasterizer");
        let list = host.new_list().unwrap();
        let mut titles: Vec<Vec<u8>> = (0..12).map(|i| vec![0; 100_000 * (i % 4 + 1) + i]).collect();
        let copies: Vec<_> = titles
            .iter()
            .map(|t| crate::shadow::object_for_test(t.as_ptr() as usize, t.len()))
            .collect();
        for round in 0..6u8 {
            let diffed = round >= 3;
            for (i, title) in titles.iter_mut().enumerate() {
                let from = if round % 3 == 0 { 0 } else { title.len() / 2 };
                title[from..].fill(round * 16 + i as u8);
            }
            std::thread::scope(|s| {
                for some in copies.chunks(3) {
                    s.spawn(move || some.iter().for_each(|c| crate::shadow::close_for_test(c, diffed)));
                }
            });
            for (i, (copy, title)) in copies.iter().zip(&titles).enumerate() {
                let len = title.len() as u64;
                let (output, result) = host.shared_buffer(Pool::Bind, len).unwrap();
                // SAFETY: an open list and live buffers; read behind the wait
                // of a synchronous submission.
                let got = unsafe {
                    list.list.CopyBufferRegion(&output, 0, &copy.buffer, 0, len);
                    list.close_title();
                    host.execute(&[&list]);
                    std::slice::from_raw_parts(result, title.len()).to_vec()
                };
                assert!(got == *title, "round {round}, object {i}");
                list.reset();
            }
        }
        list.close_title();
        list.release();
        // SAFETY: a live device.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
    }
}
