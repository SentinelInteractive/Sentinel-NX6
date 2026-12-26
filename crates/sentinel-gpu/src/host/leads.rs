//! A long submission goes to a card with little left to run in parts.
//!
//! The lists of a submission were all prepared before the first of them was
//! sent. With nothing else queued the card stood for that long: in timed runs
//! of build `81054c5` a frame's 8 `ExecuteCommandLists` calls took about 9 ms
//! for some 218 lists, one of them up to 10 ms, and the card's clock of
//! `165bd41` has 1.85 ms a frame of standing while a submission is prepared.
//! Here the first few lists go ahead as a submission of their own, then more
//! while they run ([`part`]).
//!
//! Each part is a flight like any other ([`super::late`]): sent in order on
//! the same host queue, landed in order. What a submission's lists do on the
//! CPU before they run reads title memory as it is then, so a list that reads
//! what shaders of an earlier list of the same submission write is not cut
//! off from it: as a flight of its own it would be waited for, with the card
//! standing ([`reads_what`]). Such a submission goes whole, and so does one
//! that names a list twice.
//!
//! `SENTINEL_EARLY_START=1` turns it on
//! ([`crate::perf_flags::early_start`]).

use super::*;

/// The least lists worth a submission of their own: about a third of a
/// millisecond of preparing and sending in the runs above.
const LEAST: usize = 8;

/// Of `left` lists, how many to send now, with `unfinished` flights on the
/// card and `sent` lists of the submission sent already. All of them while
/// the card has two flights or more; else as many as were sent before, so
/// that each part is prepared while about as much runs.
fn part(left: usize, unfinished: usize, sent: usize) -> usize {
    let some = match (unfinished, sent) {
        (2.., _) => return left,
        (0, 0) => LEAST,
        (_, 0) => 2 * LEAST,
        _ => sent.max(LEAST),
    };
    if left < some + LEAST { left } else { some }
}

/// Since the last frame-rate line: long submissions that found the card with
/// nothing to run, with one flight; those of them sent in parts; the
/// submissions that added; those sent whole because a list reads what an
/// earlier one's shaders write.
static STARTS: [std::sync::atomic::AtomicU64; 5] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 5];

/// For the frame-rate line: [`STARTS`] since the last one, and zeroed.
pub(super) fn starts() -> [u64; 5] {
    STARTS.each_ref().map(|n| n.swap(0, Ordering::Relaxed))
}

/// Whether preparing `after` reads title memory that `before` writes on the
/// card or on landing, or may write it anywhere: as flights, `after` would
/// wait for `before` ([`late_blocked`]).
fn reads_what(before: &[&HostList], after: &[&HostList]) -> bool {
    let back = declared_writes(before);
    let (mut written, mut by_copy) = (Vec::new(), Vec::new());
    join_ranges(
        &mut written,
        back.iter().flat_map(|(_, ranges)| ranges.iter().copied()),
    );
    join_copy_ranges(
        &mut by_copy,
        back.iter().flat_map(|(shadow, ranges)| {
            let owner = std::sync::Arc::as_ptr(shadow) as usize;
            ranges.iter().map(move |&(a, b)| (owner, a, b))
        }),
    );
    for list in before {
        let backs: Vec<(usize, usize)> = list
            .deferred()
            .backs
            .iter()
            .filter(|(_, _, [row, rows, _])| *row > 0 && *rows > 0)
            .map(|&(_, at, [row, rows, pitch])| {
                (at, at.saturating_add((rows - 1).saturating_mul(pitch)).saturating_add(row))
            })
            .collect();
        join_ranges(&mut written, backs.iter().copied());
        join_copy_ranges(&mut by_copy, backs.iter().map(|&(a, b)| (0, a, b)));
    }
    // The plan is the last submission's: its steps' addresses may be these.
    PLANNED.with(|p| p.borrow_mut().clear());
    blocked_by(&written, &by_copy, after, false).is_some()
}

impl Host {
    /// Flights the card has not run, up to two.
    fn unfinished(&self) -> usize {
        // SAFETY: plain queries.
        let done = self.fences.each_ref().map(|f| unsafe { f.GetCompletedValue() });
        line()
            .line
            .iter()
            .filter(|item| matches!(item, Late::Run(f) if f.fence > done[f.queue]))
            .take(2)
            .count()
    }

    /// [`Host::execute_late`], in parts where the card has little to run.
    pub(crate) fn execute_in_parts(
        &self,
        lists: Vec<crate::list::Detached>,
        order: Vec<usize>,
        queue: usize,
        after: [u64; 2],
    ) {
        self.parts(lists, order, queue, after, crate::perf_flags::early_start());
    }

    /// [`Host::execute_in_parts`] with the switch given: how many
    /// submissions it made.
    pub(super) fn parts(
        &self,
        mut lists: Vec<crate::list::Detached>,
        order: Vec<usize>,
        queue: usize,
        after: [u64; 2],
        on: bool,
    ) -> usize {
        // Every list once and in its place: a list named again has to run
        // in the flight that holds it.
        let plain = lists.len() == order.len() && order.iter().enumerate().all(|(i, &at)| i == at);
        if !on || !plain || lists.len() < 2 * LEAST {
            self.execute_late(lists, order, queue, after);
            return 1;
        }
        let mut made = 0;
        let mut sent = 0;
        while !lists.is_empty() {
            let unfinished = self.unfinished();
            if made == 0 && unfinished < 2 {
                STARTS[unfinished].fetch_add(1, Ordering::Relaxed);
            }
            let mut now = part(lists.len(), unfinished, sent);
            if now < lists.len() {
                let hosts: Vec<&HostList> = lists.iter().map(|l| l.host()).collect();
                if reads_what(&hosts[..now], &hosts[now..]) {
                    STARTS[4].fetch_add(1, Ordering::Relaxed);
                    now = lists.len();
                }
            }
            let rest = lists.split_off(now);
            self.execute_late(lists, (0..now).collect(), queue, after);
            lists = rest;
            sent += now;
            made += 1;
        }
        if made > 1 {
            STARTS[2].fetch_add(1, Ordering::Relaxed);
            STARTS[3].fetch_add(made as u64 - 1, Ordering::Relaxed);
        }
        made
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_busy_card_gets_the_submission_whole() {
        for left in [1, 8, 16, 88, 500] {
            for sent in [0, 8, 64] {
                assert_eq!(part(left, 2, sent), left);
            }
        }
    }

    #[test]
    fn parts_grow_with_what_was_sent_and_leave_no_short_rest() {
        assert_eq!(part(88, 0, 0), LEAST);
        assert_eq!(part(88, 1, 0), 2 * LEAST);
        assert_eq!(part(80, 1, 8), 8);
        assert_eq!(part(72, 0, 16), 16);
        assert_eq!(part(15, 0, 0), 15);
        for unfinished in 0..3 {
            for lists in 1..300 {
                let (mut left, mut sent, mut parts) = (lists, 0, 0);
                while left > 0 {
                    let now = part(left, unfinished, sent);
                    assert!(now > 0 && now <= left);
                    assert!(now >= LEAST || now == left);
                    (left, sent, parts) = (left - now, sent + now, parts + 1);
                    assert!(left == 0 || left >= LEAST);
                }
                assert_eq!(sent, lists);
                assert!(parts <= 7, "{lists} lists in {parts} parts");
            }
        }
    }

    /// A buffer the card counts in: each list copies the word the list
    /// before it wrote to the next place, so any list out of order or left
    /// out leaves a wrong word behind it.
    fn chain(on: bool, queue: usize) -> (usize, Vec<u32>) {
        const LISTS: usize = 60;
        let host = host().expect("a device");
        settle_for_fence();
        let (seed, data) = host.shared_buffer(Pool::Bind, 256).unwrap();
        // SAFETY: the whole mapping.
        unsafe {
            data.write_bytes(0, 256);
            data.cast::<u32>().write(0x5a17);
        }
        let make = || host.uav_buffer(Pool::Bind, 4096).unwrap();
        let (a, b) = (make(), make());
        let (output, result) = host.shared_buffer(Pool::Bind, 4096).unwrap();
        let mut lists = Vec::new();
        for i in 0..LISTS {
            let list = host.new_list().unwrap();
            let (from, to) = if i % 2 == 0 { (&a, &b) } else { (&b, &a) };
            // SAFETY: an open list and live buffers, each back in the common
            // state at the list's end.
            unsafe {
                let copy = |to: &ID3D12Resource, at: u64, from: &ID3D12Resource, offset: u64| {
                    list.list.CopyBufferRegion(to, at, from, offset, 4);
                    list.list.ResourceBarrier(&[transition(
                        to,
                        D3D12_RESOURCE_STATE_COPY_DEST,
                        D3D12_RESOURCE_STATE_COMMON,
                    )]);
                };
                if i == 0 {
                    copy(to, 0, &seed, 0);
                } else {
                    copy(to, 4 * i as u64, from, 4 * (i as u64 - 1));
                }
                list.list.ResourceBarrier(&[transition(
                    to,
                    D3D12_RESOURCE_STATE_COMMON,
                    D3D12_RESOURCE_STATE_COPY_SOURCE,
                )]);
                list.list.CopyBufferRegion(&output, 4 * i as u64, to, 4 * i as u64, 4);
                list.list.ResourceBarrier(&[
                    transition(to, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON),
                    transition(&output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON),
                ]);
            }
            list.close_title();
            lists.push(crate::list::ownership_tests::detached(list));
        }
        let made = host.parts(lists, (0..LISTS).collect(), queue, [0; 2], on);
        settle_for_fence();
        // SAFETY: the card is done with the mapping.
        let words = unsafe { std::slice::from_raw_parts(result.cast::<u32>(), LISTS) }.to_vec();
        // SAFETY: a live device.
        unsafe { host.device.GetDeviceRemovedReason().unwrap() };
        assert!(host.log_messages().is_none());
        (made, words)
    }

    #[test]
    fn parts_run_every_list_once_and_in_order() {
        for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
            let (made, words) = chain(true, queue);
            assert!(made > 1, "an idle card is to get the first lists ahead");
            assert_eq!(words, vec![0x5a17; words.len()]);
            let (made, words) = chain(false, queue);
            assert_eq!(made, 1);
            assert_eq!(words, vec![0x5a17; words.len()]);
        }
    }

    #[test]
    fn a_list_named_twice_keeps_the_submission_whole() {
        let host = host().expect("a device");
        settle_for_fence();
        let lists: Vec<_> = (0..20)
            .map(|_| {
                let list = host.new_list().unwrap();
                list.close_title();
                crate::list::ownership_tests::detached(list)
            })
            .collect();
        let order: Vec<usize> = (0..20).chain([3]).collect();
        assert_eq!(host.parts(lists, order, crate::queues::GRAPHICS, [0; 2], true), 1);
        settle_for_fence();
    }

    #[test]
    fn a_later_list_that_reads_an_earlier_ones_writes_is_not_cut_off() {
        let host = host().expect("a device");
        let mut memory = vec![0u8; 4096];
        let at = memory.as_mut_ptr() as usize;
        let copied = [0u8; 64];
        let list = || host.new_list().unwrap();
        let (writer, reader, other) = (list(), list(), list());
        let texels = host.read_back_buffer(Pool::Bind, 1024).unwrap();
        // Two rows of 64 bytes, 512 apart.
        writer.deferred().backs.push((texels, at + 1024, [64, 2, 512]));
        let copy = |list: &HostList, from: usize| {
            list.defer_copy(
                copied.as_ptr().cast_mut(),
                (at + from) as *const u8,
                64,
                StepFrom::CopyRegion,
            );
        };
        copy(&reader, 1024 + 512);
        copy(&other, 2048);
        assert!(reads_what(&[&writer], &[&other, &reader]));
        assert!(!reads_what(&[&writer], &[&other]));
        assert!(!reads_what(&[&reader], &[&writer, &other]));
        for list in [writer, reader, other] {
            list.close();
            list.release();
        }
    }
}
