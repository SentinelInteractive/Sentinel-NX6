//! The production submission path over scratch memory and tables with twins
//! in the card's memory (`crate::cardmirror`), on the CPU's rasterizer:
//!
//! `SENTINEL_TEST_WARP=1 cargo test -p sentinel-gpu --lib mirror_tests -- --ignored`

use super::*;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

fn warp() -> &'static Host {
    assert!(
        warp_for_test(),
        "set SENTINEL_TEST_WARP=1: these tests run on no card"
    );
    let host = host().expect("the CPU's rasterizer");
    assert!(host.mirrors_bind_memory());
    host
}

/// Sends `list` ahead on host queue `queue` and waits for its fence, as the
/// title's late submissions do, then lets the submission finish for the pools.
fn submit_and_wait(host: &Host, queue: usize, prologue: Option<bool>, list: &HostList) {
    let (submitted, sent) = host
        .submit(&[list], true, false, queue, [0; 2], prologue)
        .expect("a late submission always comes back");
    // SAFETY: the fence is ours and its signal is on `queue`; a live event.
    unsafe {
        let event = CreateEventW(None, false, false, None).unwrap();
        host.fences[queue].SetEventOnCompletion(sent.fence, event).unwrap();
        assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
        CloseHandle(event).unwrap();
        host.device.GetDeviceRemovedReason().unwrap();
    }
    drop(submitted);
    settle_for_fence();
    FINISHED.store(sent.number, Ordering::Release);
    crate::cardzones::layers_unread();
}

fn table_word(bytes: &[u8]) -> u32 {
    u32::from_le_bytes(bytes[..4].try_into().unwrap())
}

/// Runs `list` after a copy of `len` bytes at `at` of `from`; what it read.
fn read(host: &Host, list: &HostList, from: &ID3D12Resource, at: u64, len: u64) -> Vec<u8> {
    let (output, result) = host.shared_buffer(Pool::Bind, len).unwrap();
    // SAFETY: an open list and live buffers; the read is after the wait of a
    // synchronous submission.
    unsafe {
        list.list
            .CopyBufferRegion(&output, 0, from, at, len);
        list.close_title();
        host.execute(&[list]);
        host.device.GetDeviceRemovedReason().unwrap();
        std::slice::from_raw_parts(result, len as usize).to_vec()
    }
}

#[test]
#[ignore = "needs SENTINEL_TEST_WARP=1"]
fn scratch_memory_reaches_the_card_with_its_submission() {
    let host = warp();
    let list = host.new_list().unwrap();
    // Two rounds: the second takes chunks the first gave back.
    for round in 0..2u8 {
        for len in [256u64, 40 << 10, 100 << 10, 300 << 10, 2 << 20, 5 << 20] {
            let source = vec![0x40 + round; len as usize];
            // Room before it, so that it lies inside its chunk.
            let (_, before) = list.scratch(256).unwrap();
            // SAFETY: 256 bytes of the list's scratch memory.
            unsafe { before.write_bytes(0xee, 256) };
            let (buffer, at, gpu, to) = list.scratch_view(len).unwrap();
            let buffer = buffer.to_owned();
            let mut heap = D3D12_HEAP_PROPERTIES::default();
            // SAFETY: a live buffer.
            unsafe {
                buffer.GetHeapProperties(Some(&mut heap), None).unwrap();
                assert_eq!(buffer.GetGPUVirtualAddress() + at, gpu);
            }
            assert_eq!(
                heap.Type == D3D12_HEAP_TYPE_DEFAULT,
                len <= SCRATCH_CHUNK,
                "{len:#x}"
            );
            // Filled at submission, as a draw's constants are.
            list.defer_fill(to, source.as_ptr(), source.len(), StepFrom::FillRoot);
            assert!(read(host, &list, &buffer, at, len) == source, "{len:#x}");
            list.reset();
        }
    }
    list.close_title();
    list.release();
}

#[test]
#[ignore = "needs SENTINEL_TEST_WARP=1"]
fn table_stores_reach_the_card_with_the_next_submission() {
    let host = warp();
    let (card, _, data, mirror) = crate::cardmirror::table(host, 1 << 21, "test table").unwrap();
    let mirror = mirror.expect("a table with a twin");
    let list = host.new_list().unwrap();
    let word = |bytes: &[u8]| u32::from_le_bytes(bytes[..4].try_into().unwrap());
    for (i, value) in [(0usize, 7u32), (70_000, 8), ((1 << 21) - 1, 9), (70_000, 10)] {
        // SAFETY: inside the table's mapping.
        unsafe { (data as *mut u32).add(i).write_volatile(value) };
        mirror.stored(i);
        assert_eq!(word(&read(host, &list, &card, i as u64 * 4, 4)), value);
        list.reset();
    }
    // Never stored: zero from the start. Stored before: still there.
    assert_eq!(word(&read(host, &list, &card, 4 * 500_000, 4)), 0);
    list.reset();
    assert_eq!(word(&read(host, &list, &card, 0, 4)), 7);
    list.release();
}

#[test]
#[ignore = "needs SENTINEL_TEST_WARP=1"]
fn bind_prologue_delivers_newest_table_bytes_on_both_host_queues() {
    let host = warp();
    let (card, _, data, mirror) = crate::cardmirror::table(host, 1 << 21, "prologue table").unwrap();
    let mirror = mirror.expect("a table with a twin");
    for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
        // Several submissions reuse one table, each with a newer store; the
        // list of each submission copies from the card buffer after its
        // prologue copy, in the same ExecuteCommandLists call.
        for (i, value) in [
            (0usize, 0x1111_1111u32),
            (70_000, 0x2222_2222),
            ((1 << 21) - 1, 0x3333_3333),
            (70_000, 0x4444_4444),
        ] {
            // SAFETY: inside the table's mapping.
            unsafe { (data as *mut u32).add(i).write_volatile(value) };
            mirror.stored(i);
            let (output, result) = host.shared_buffer(Pool::Bind, 4).unwrap();
            let list = host.new_list().unwrap();
            // SAFETY: a live output buffer, a list being recorded.
            unsafe {
                list.list
                    .CopyBufferRegion(&output, 0, &card, i as u64 * 4, 4);
            }
            list.close_title();
            let copies = BIND_PROLOGUE_COUNTS[0].load(Ordering::Relaxed);
            let bytes = BIND_PROLOGUE_COUNTS[1].load(Ordering::Relaxed);
            let fallbacks = BIND_PROLOGUE_COUNTS[2].load(Ordering::Relaxed);
            submit_and_wait(host, queue, Some(true), &list);
            // SAFETY: the submission's fence has completed; `result` is the
            // mapped output buffer.
            let got = unsafe { table_word(std::slice::from_raw_parts(result, 4)) };
            assert_eq!(got, value, "queue {queue}, table word {i}");
            assert!(
                BIND_PROLOGUE_COUNTS[0].load(Ordering::Relaxed) > copies
                    && BIND_PROLOGUE_COUNTS[1].load(Ordering::Relaxed) > bytes,
                "queue {queue}: the prologue must carry the bind copies"
            );
            assert_eq!(
                BIND_PROLOGUE_COUNTS[2].load(Ordering::Relaxed),
                fallbacks,
                "queue {queue}: no fallback on a working prologue"
            );
            list.release();
        }
    }
}

#[test]
#[ignore = "needs SENTINEL_TEST_WARP=1"]
fn bind_prologue_fallback_to_the_copy_queue_delivers_the_bytes() {
    let host = warp();
    let (card, _, data, mirror) = crate::cardmirror::table(host, 1 << 21, "fallback table").unwrap();
    let mirror = mirror.expect("a table with a twin");
    for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
        for (i, value) in [(0usize, 0xaaaa_aaaau32), (70_000, 0xbbbb_bbbb)] {
            // SAFETY: inside the table's mapping.
            unsafe { (data as *mut u32).add(i).write_volatile(value) };
            mirror.stored(i);
            let (output, result) = host.shared_buffer(Pool::Bind, 4).unwrap();
            let list = host.new_list().unwrap();
            // SAFETY: a live output buffer, a list being recorded.
            unsafe {
                list.list
                    .CopyBufferRegion(&output, 0, &card, i as u64 * 4, 4);
            }
            list.close_title();
            let copies = BIND_PROLOGUE_COUNTS[0].load(Ordering::Relaxed);
            let waited = COPY_WAITS[0].load(Ordering::Relaxed)
                + COPY_WAITS[1].load(Ordering::Relaxed);
            submit_and_wait(host, queue, Some(false), &list);
            // SAFETY: the submission's fence has completed; `result` is the
            // mapped output buffer.
            let got = unsafe { table_word(std::slice::from_raw_parts(result, 4)) };
            assert_eq!(got, value, "queue {queue}, table word {i}");
            assert_eq!(
                BIND_PROLOGUE_COUNTS[0].load(Ordering::Relaxed),
                copies,
                "queue {queue}: the fallback path is the copy queue's"
            );
            assert!(
                COPY_WAITS[0].load(Ordering::Relaxed) + COPY_WAITS[1].load(Ordering::Relaxed)
                    > waited,
                "queue {queue}: the submission must go behind the copy queue"
            );
            list.release();
        }
    }
}

#[test]
#[ignore = "needs SENTINEL_TEST_WARP=1"]
fn a_buffer_objects_changed_bytes_alone_keep_its_copy_whole() {
    let host = warp();
    let len = 300_001usize;
    let mut title: Vec<u8> = (0..len).map(|i| (i / 256) as u8).collect();
    let copy = crate::shadow::object_for_test(title.as_ptr() as usize, len);
    let list = host.new_list().unwrap();
    let object_bytes = || COPY_COUNTS[2 * CopyClass::Object as usize + 1].load(Ordering::Relaxed);
    // Whole, whole and kept, then by what changed: nothing, one byte, bytes far
    // apart, two closes before one submission, the last byte, all of it.
    let changes: [&[(usize, usize)]; 8] = [
        &[],
        &[(5, 9)],
        &[],
        &[(70_000, 1)],
        &[(3, 700), (150_000, 40_000), (299_000, 2)],
        &[(150_100, 10)],
        &[(len - 1, 1)],
        &[(0, len)],
    ];
    for (round, change) in changes.iter().enumerate() {
        let before = object_bytes();
        for &(at, n) in *change {
            title[at..at + n].fill(0x80 + round as u8);
            if round == 4 {
                crate::shadow::close_for_test(&copy, true);
            }
        }
        crate::shadow::close_for_test(&copy, true);
        let got = read(host, &list, &copy.buffer, 0, len as u64);
        assert!(got == title, "round {round}");
        let sent = object_bytes() - before;
        match round {
            0 | 1 | 7 => assert_eq!(sent, len as u64, "round {round}"),
            2 => assert_eq!(sent, 0),
            4 => assert!(sent < 43_000, "{sent}"),
            _ => assert!(sent <= 512, "round {round}: {sent}"),
        }
        list.reset();
    }
    // Switched off for a close and on again: bytes that go back to those kept
    // before it must still reach the copy.
    for (value, diffed) in [(1u8, true), (2, false), (1, true), (1, true)] {
        title[100] = value;
        crate::shadow::close_for_test(&copy, diffed);
        assert!(read(host, &list, &copy.buffer, 0, len as u64) == title, "{value} {diffed}");
        list.reset();
    }
    list.close_title();
    list.release();
}
