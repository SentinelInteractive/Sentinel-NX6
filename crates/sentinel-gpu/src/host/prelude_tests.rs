use super::*;
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

struct Guest(Box<[u8]>);

impl Drop for Guest {
    fn drop(&mut self) {
        crate::shadow::unregister(self.0.as_ptr() as usize, self.0.as_ptr() as u64);
    }
}

struct WatchedGuest(usize);

struct FlightCleanup;

impl Drop for FlightCleanup {
    fn drop(&mut self) { settle_for_fence(); }
}

thread_local! {
    static PLAN_OBSERVER: std::cell::RefCell<Option<std::sync::mpsc::Sender<usize>>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn plan_observed() {
    PLAN_OBSERVER.with_borrow_mut(|slot| {
        if let Some(sender) = slot.take() {
            let fills = PLANNED.with_borrow(|plan| plan.values()
                .filter(|p| matches!(p, Planned::Fill(..) | Planned::Wait(..))).count());
            let _ = sender.send(fills);
        }
    });
}

impl WatchedGuest {
    fn new() -> Self {
        use windows_sys::Win32::System::Memory::*;
        let address = unsafe { VirtualAlloc(std::ptr::null(), 65536,
            MEM_COMMIT | MEM_RESERVE | 0x20_0000, PAGE_READWRITE) } as usize;
        assert_ne!(address, 0);
        unsafe { (address as *mut u8).write_bytes(0x31, 65536) };
        crate::shadow::register(address, address as u64, 65536);
        Self(address)
    }
}

impl Drop for WatchedGuest {
    fn drop(&mut self) {
        crate::shadow::unregister(self.0, self.0 as u64);
        unsafe { windows_sys::Win32::System::Memory::VirtualFree(self.0 as *mut _, 0,
            windows_sys::Win32::System::Memory::MEM_RELEASE); }
    }
}

#[test]
fn synchronous_submission_waits_before_repeating_a_native_recording() {
    let host = host().expect("hardware adapter required through GPU guard");
    let (input, data) = host.shared_buffer(Pool::Bind, 256).unwrap();
    let (output, result) = host.shared_buffer(Pool::Bind, 256).unwrap();
    unsafe { data.write_bytes(0x39, 256); result.write_bytes(0, 256); }
    let list = host.new_list().unwrap();
    unsafe {
        list.list.ResourceBarrier(&[transition(&output,
            D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
        list.list.CopyBufferRegion(&output, 0, &input, 0, 256);
        list.list.ResourceBarrier(&[transition(&output,
            D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
    }
    list.close_title();
    host.execute(&[&list, &list]);
    unsafe {
        host.device.GetDeviceRemovedReason().unwrap();
        assert_eq!(std::slice::from_raw_parts(result, 256), &[0x39; 256]);
        input.Unmap(0, None);
        output.Unmap(0, None);
    }
    assert!(host.log_messages().is_none());
    list.release();
}

#[test]
fn production_fill_planner_reads_prior_flight_into_production_scratch() {
    let host = host().expect("hardware adapter required through GPU guard");
    let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS16::default();
    let queried = unsafe { host.device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS16,
        (&raw mut options).cast(), size_of_val(&options) as u32) };
    eprintln!("fill qualification adapter={} ids={:?} agility={} options16={queried:?} gpu_upload={}",
        host.adapter_name(), host.adapter_ids(), std::env::var_os("SENTINEL_TEST_AGILITY").is_some(),
        options.GPUUploadHeapSupported.as_bool());
    for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
        for append in [false, true] {
            let guest = WatchedGuest::new();
            let address = guest.0 as u64;
            let shadow = crate::shadow::find(address, 65536).unwrap();
            let warm = host.new_list().unwrap();
            shadow.refresh(&warm, address, 65536, Ask::sized(Who::Fill, 65536));
            warm.close();
            host.execute(&[&warm]);
            warm.release();
            let (input, data) = host.shared_buffer(Pool::Bind, 256).unwrap();
            let (output, result) = host.shared_buffer(Pool::Bind, 256).unwrap();
            unsafe { data.write_bytes(0x6b, 256) };
            let writer = host.new_list().unwrap();
            shadow.gpu_writes(&writer, address, 256);
            unsafe {
                writer.list.CopyBufferRegion(&shadow.buffer, 0, &input, 0, 256);
                writer.list.ResourceBarrier(&[transition(&shadow.buffer,
                    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            }
            writer.close_title();
            let reader = host.new_list().unwrap();
            let (scratch, at, _, mapped) = reader.scratch_view(256).unwrap();
            let scratch = scratch.to_owned();
            let mut properties = D3D12_HEAP_PROPERTIES::default();
            unsafe { scratch.GetHeapProperties(Some(&mut properties), None).unwrap() };
            let card = properties.Type == D3D12_HEAP_TYPE_GPU_UPLOAD;
            if std::env::var_os("SENTINEL_REQUIRE_GPU_UPLOAD").is_some() {
                assert!(card, "GPU-fill qualification requires actual GPU-upload scratch");
            }
            reader.defer_fill(mapped, guest.0 as *const u8, 256, StepFrom::FillRoot);
            unsafe {
                reader.list.CopyBufferRegion(&output, 0, &scratch, at, 256);
                reader.list.ResourceBarrier(&[transition(&output,
                    D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON)]);
            }
            reader.close_title();
            let tail = host.new_list().unwrap();
            unsafe { tail.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
                Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default()
            }]) };
            tail.close_title();
            let gate: ID3D12Fence = unsafe { host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap() };
            // Keep an actual writer flight in the line while the next
            // submission plans. A bounded CPU signal also releases failures.
            unsafe { host.queues[0].Wait(&gate, 1).unwrap() };
            let release = gate.clone();
            let (observed, receive) = std::sync::mpsc::channel();
            let timer = std::thread::spawn(move || {
                let planned = receive.recv_timeout(std::time::Duration::from_secs(10));
                unsafe { release.Signal(1).unwrap() };
                planned.expect("reader must reach the production planner with a writer in flight")
            });
            let _flight = FlightCleanup;
            host.execute_late(vec![crate::list::ownership_tests::detached(writer)], vec![0], 0, [0; 2]);
            PLAN_OBSERVER.with_borrow_mut(|slot| *slot = Some(observed));
            let fills = FILL_LATE[0].load(Ordering::Relaxed);
            let appended = SUPPORT_COUNTS[1].load(Ordering::Relaxed);
            // Failed waits must retain every resource the raw submission uses.
            let reader = std::mem::ManuallyDrop::new(reader);
            let tail = std::mem::ManuallyDrop::new(tail);
            let input = std::mem::ManuallyDrop::new(input);
            let output = std::mem::ManuallyDrop::new(output);
            let scratch = std::mem::ManuallyDrop::new(scratch);
            let shadow = std::mem::ManuallyDrop::new(shadow);
            let (submitted, sent) = if append {
                host.submit(&[&tail, &reader], true, false, queue, [0; 2], None).unwrap()
            } else {
                host.submit(&[&reader], true, false, queue, [0; 2], None).unwrap()
            };
            assert_eq!(timer.join().unwrap(), 1, "planner must encounter the actual writer flight");
            unsafe {
                let event = CreateEventW(None, false, false, None).unwrap();
                host.fences[queue].SetEventOnCompletion(sent.fence, event).unwrap();
                assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
                CloseHandle(event).unwrap();
                host.device.GetDeviceRemovedReason().unwrap();
                assert_eq!(std::slice::from_raw_parts(result, 256), &[0x6b; 256], "queue={queue} append={append}");
            }
            assert_eq!(FILL_LATE[0].load(Ordering::Relaxed) - fills, u64::from(card),
                "the planner must use GPU fills only for GPU-upload scratch");
            assert_eq!(SUPPORT_COUNTS[1].load(Ordering::Relaxed) - appended,
                u64::from(card && append && park_title_close()));
            eprintln!("production fill queue={queue} adjacent={append} heap_type={} planned=1 gpu_fills={} appended={} bytes=256 value=107",
                properties.Type.0, FILL_LATE[0].load(Ordering::Relaxed) - fills,
                SUPPORT_COUNTS[1].load(Ordering::Relaxed) - appended);
            drop(submitted);
            settle_for_fence();
            FINISHED.store(sent.number, Ordering::Release);
            crate::cardzones::layers_unread();
            reader.release();
            tail.release();
            unsafe { input.Unmap(0, None); output.Unmap(0, None); }
            drop(std::mem::ManuallyDrop::into_inner(reader));
            drop(std::mem::ManuallyDrop::into_inner(tail));
            drop(std::mem::ManuallyDrop::into_inner(input));
            drop(std::mem::ManuallyDrop::into_inner(output));
            drop(std::mem::ManuallyDrop::into_inner(scratch));
            drop(std::mem::ManuallyDrop::into_inner(shadow));
        }
    }
}

#[test]
fn native_eligibility_counts_barriers_queries_and_resets_without_deferred_resources() {
    let host = host().expect("hardware adapter required through GPU guard");
    let list = host.new_list().unwrap();
    assert!(!list.has_native_access());
    list.close_title();
    if !cfg!(feature = "diagnostics") { assert!(!list.has_native_access()); }
    list.reset();
    assert!(!list.has_native_access());
    unsafe {
        list.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
            Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default()
        }]);
    }
    assert!(list.has_native_access());
    assert!(list.untouched());
    list.close_title();
    list.reset();
    assert!(!list.has_native_access());
    crate::barriers::sync_on(&list.list).unwrap();
    assert!(list.has_native_access());
    list.close_title();
    list.release();
    assert!(!list.has_native_access());
    list.open();
    let mut heap: Option<ID3D12QueryHeap> = None;
    unsafe { host.device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC {
        Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 1, NodeMask: 0,
    }, &mut heap).unwrap() };
    let heap = heap.unwrap();
    unsafe { list.list.EndQuery(&heap, D3D12_QUERY_TYPE_TIMESTAMP, 0) };
    assert!(list.has_native_access());
    list.close();
}

#[test]
fn title_close_parks_and_reset_release_finish_the_native_recording() {
    let host = host().expect("hardware adapter required through GPU guard");
    let list = host.new_list().unwrap();
    list.close_title();
    assert_eq!(list.pending_close(), park_title_close());
    list.reset();
    assert!(!list.pending_close());
    list.close_title();
    assert_eq!(list.pending_close(), park_title_close());
    list.release();
    assert!(!list.pending_close());
    assert!(list.released());
    list.open();
    list.close();
    assert!(!list.pending_close());
    unsafe { host.device.GetDeviceRemovedReason().unwrap() };
}

#[test]
fn omitted_empty_native_lists_preserve_deferred_work_and_fence_groups() {
    let host = host().expect("hardware adapter required through GPU guard");
    let mut source = [0x45u8; 32];
    let mut copied = [0u8; 32];
    let mut completed = 0u64;
    let empty = host.new_list().unwrap();
    empty.defer_copy(copied.as_mut_ptr(), source.as_mut_ptr(), 32, StepFrom::CopyRegion);
    empty.defer_write(std::ptr::from_mut(&mut completed).cast(), crate::queue::Written::Value(19), 8);
    empty.end_at_write();
    empty.close_title();
    let barrier = host.new_list().unwrap();
    unsafe { barrier.list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default()
    }]) };
    barrier.close_title();
    let omitted = SUPPORT_COUNTS[2].load(Ordering::Relaxed);
    let (submitted, sent) = host.submit(&[&empty, &barrier], true, false, crate::queues::GRAPHICS, [0; 2], None).unwrap();
    assert_eq!(SUPPORT_COUNTS[2].load(Ordering::Relaxed) - omitted, u64::from(!cfg!(feature = "diagnostics")));
    assert_eq!(copied, [0x45; 32]);
    assert_eq!(completed, 0);
    assert_eq!(sent.writes.len(), 1);
    assert!(sent.writes[0].3 < sent.fence);
    unsafe {
        let event = CreateEventW(None, false, false, None).unwrap();
        host.fences[0].SetEventOnCompletion(sent.fence, event).unwrap();
        assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
        CloseHandle(event).unwrap();
        host.device.GetDeviceRemovedReason().unwrap();
    }
    FINISHED.store(sent.number, Ordering::Release);
    drop(submitted);
    crate::cardzones::layers_unread();
    empty.release();
    barrier.release();
}

#[test]
fn submission_appends_fill_after_gpu_writer_only_inside_unique_fence_group() {
    let host = host().expect("hardware adapter required through GPU guard");
    for queue in [crate::queues::GRAPHICS, crate::queues::COMPUTE] {
        for (fence_boundary, repeated, repeat_writer) in [(false, false, false), (true, false, false), (false, true, false), (false, true, true), (true, true, true)] {
            let guest = Guest(vec![0u8; 65536].into_boxed_slice());
            let address = guest.0.as_ptr() as u64;
            crate::shadow::register(address as usize, address, guest.0.len() as u64);
            let shadow = crate::shadow::find(address, 256).unwrap();
            let (input, data) = host.shared_buffer(Pool::Bind, 256).unwrap();
            let (scratch, _) = host.shared_buffer(Pool::Bind, 256).unwrap();
            let (output, result) = host.shared_buffer(Pool::Bind, 256).unwrap();
            unsafe { data.write_bytes(0x6b, 256) };
            let writer = host.new_list().unwrap();
            let reader = host.new_list().unwrap();
            unsafe {
                if repeated && !repeat_writer {
                    // Repeat an empty native recording to test occurrence
                    // eligibility without an unrelated repeated GPU writer.
                    let mut mapped = std::ptr::null_mut();
                    shadow.buffer.Map(0, None, Some(&mut mapped)).unwrap();
                    mapped.cast::<u8>().write_bytes(0x6b, 256);
                    shadow.buffer.Unmap(0, None);
                } else {
                    if repeat_writer {
                        writer.list.ResourceBarrier(&[transition(&shadow.buffer,
                            D3D12_RESOURCE_STATE_COMMON, D3D12_RESOURCE_STATE_COPY_DEST)]);
                    }
                    writer.list.CopyBufferRegion(&shadow.buffer, 0, &input, 0, 256);
                    writer.list.ResourceBarrier(&[transition(
                        &shadow.buffer, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON,
                    )]);
                }
                reader.list.CopyBufferRegion(&output, 0, &scratch, 0, 256);
                reader.list.ResourceBarrier(&[transition(
                    &output, D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COMMON,
                )]);
                if repeat_writer {
                    // The injected prelude promotes its source to COPY_SOURCE.
                    // A second writer in this ExecuteCommandLists call cannot
                    // assume decay, which occurs only after the whole call.
                    reader.list.ResourceBarrier(&[transition(&shadow.buffer,
                        D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COMMON)]);
                }
            }
            if fence_boundary { writer.end_at_write(); }
            writer.close_title();
            reader.close_title();
            reader.card_fills.lock().unwrap().push((scratch.clone(), 0, shadow.clone(), 0, 256));
            let runs = if repeated { vec![&writer, &reader, &writer] } else { vec![&writer, &reader] };
            LAST_COMPUTE.store(started(), Ordering::Relaxed);
            let (submitted, sent) = host.submit(&runs, true, false, queue, [0; 2], None).unwrap();
            unsafe {
                let event = CreateEventW(None, false, false, None).unwrap();
                host.fences[queue].SetEventOnCompletion(sent.fence, event).unwrap();
                assert_eq!(WaitForSingleObject(event, 10_000), WAIT_OBJECT_0);
                CloseHandle(event).unwrap();
                host.device.GetDeviceRemovedReason().unwrap();
                if repeat_writer { assert!(host.log_messages().is_none(), "repeated native execution must be legal"); }
                assert_eq!(std::slice::from_raw_parts(result, 256), &[0x6b; 256], "queue={queue} fence={fence_boundary} repeated={repeated} writer={repeat_writer}");
                input.Unmap(0, None);
                scratch.Unmap(0, None);
                output.Unmap(0, None);
            }
            assert!(sent.back.is_empty() && sent.writes.is_empty());
            // Gathered behind the send for the graphics queue, with what the
            // preludes noted before it.
            let touch = sent.touch.as_ref().expect("a flight keeps what it touches");
            assert!(touch.fills.contains(&(std::sync::Arc::as_ptr(&shadow) as usize)));
            assert!(touch.from < sent.fence);
            FINISHED.store(sent.number, Ordering::Release);
            drop(submitted);
            crate::cardzones::layers_unread();
            assert!(!writer.pending_close() && !reader.pending_close());
            assert_eq!(reader.prelude.get().is_none(), park_title_close() && !fence_boundary && !repeated);
            writer.release();
            reader.release();
        }
    }
}

#[test]
fn declared_writes_keep_each_range_once_in_the_order_they_came() {
    let host = host().expect("hardware adapter required through GPU guard");
    let guests = [0, 1].map(|_| Guest(vec![0u8; 65536].into_boxed_slice()));
    let [a, b] = [0, 1].map(|i| {
        let at = guests[i].0.as_ptr() as u64;
        crate::shadow::register(at as usize, at, 65536);
        (crate::shadow::find(at, 256).unwrap(), at as usize)
    });
    let lists = [host.new_list().unwrap(), host.new_list().unwrap()];
    let write = |list: &HostList, (shadow, at): &(std::sync::Arc<crate::shadow::Shadow>, usize), from: usize, len: usize| {
        list.deferred().copies.push(Step::GpuWrite(shadow.clone(), at + from, len));
    };
    write(&lists[0], &b, 512, 256);
    write(&lists[0], &a, 0, 256);
    write(&lists[0], &b, 0, 256);
    write(&lists[1], &b, 512, 256);
    write(&lists[1], &b, 512, 128);
    lists[1].card_declared.lock().unwrap().push((a.0.clone(), a.1, 256));
    lists[1].card_declared.lock().unwrap().push((a.0.clone(), a.1 + 256, 256));
    let plain = |found: Vec<Declared>| -> Vec<(usize, Vec<(usize, usize)>)> {
        found.into_iter().map(|(s, r)| (std::sync::Arc::as_ptr(&s) as usize, r)).collect()
    };
    let of_a = (std::sync::Arc::as_ptr(&a.0) as usize, vec![(a.1, a.1 + 256), (a.1 + 256, a.1 + 512)]);
    let of_b = (
        std::sync::Arc::as_ptr(&b.0) as usize,
        vec![(b.1 + 512, b.1 + 768), (b.1, b.1 + 256), (b.1 + 512, b.1 + 640)],
    );
    // The first list twice, as a submission may name it.
    let runs = [&lists[0], &lists[1], &lists[0]];
    assert_eq!(plain(declared_writes(&runs)), [of_b, of_a.clone()]);
    assert_eq!(
        plain(declared_writes_of(&runs, |s| std::ptr::eq(s, &*a.0))),
        [of_a]
    );
    for list in &lists {
        list.deferred().copies.clear();
        list.card_declared.lock().unwrap().clear();
        list.release();
    }
}

#[test]
fn repeated_nonempty_preludes_keep_both_recordings_until_submission_completes() {
    let host = host().expect("hardware adapter required through GPU guard");
    let guest = Guest(vec![0u8; 65536].into_boxed_slice());
    let at = guest.0.as_ptr() as u64;
    crate::shadow::register(at as usize, at, guest.0.len() as u64);
    let shadow = crate::shadow::find(at, guest.0.len() as u64).unwrap();
    let mut data = std::ptr::null_mut();
    unsafe {
        shadow.buffer.Map(0, None, Some(&mut data)).unwrap();
    }
    assert!(!data.is_null());
    let (destination, output) = host.shared_buffer(Pool::Bind, 256).unwrap();
    let (other, other_output) = host.shared_buffer(Pool::Bind, 256).unwrap();
    let list = host.new_list().unwrap();
    list.close();
    let queue: ID3D12CommandQueue = unsafe {
        host.device
            .CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })
            .unwrap()
    };

    for repeat in 0..2 {
        let number = u64::MAX - 10 + u64::from(repeat);
        unsafe {
            data.cast::<u8>().write_bytes(0x39 + repeat, 256);
        }
        list.card_fills
            .lock()
            .unwrap()
            .push((destination.clone(), 0, shadow.clone(), 0, 256));
        let mut notes = PreludeNotes::default();
        let prelude = list
            .prelude(&mut notes, number)
            .expect("first fill recording");
        assert_eq!(notes.read, [std::sync::Arc::as_ptr(&shadow) as usize]);
        assert!(list.prelude(&mut notes, number).is_none());
        list.card_fills
            .lock()
            .unwrap()
            .push((other.clone(), 0, shadow.clone(), 0, 256));
        let second = list
            .prelude(&mut notes, number)
            .expect("second nonempty recording");
        let second_id = second.as_raw();
        unsafe {
            let fence: ID3D12Fence = host.device.CreateFence(0, D3D12_FENCE_FLAG_NONE).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            queue.ExecuteCommandLists(&[Some(prelude), Some(second)]);
            queue.Signal(&fence, 1).unwrap();
            fence.SetEventOnCompletion(1, event).unwrap();
            let result = WaitForSingleObject(event, 10_000);
            CloseHandle(event).unwrap();
            assert_eq!(result, WAIT_OBJECT_0);
            host.device.GetDeviceRemovedReason().unwrap();
            assert_eq!(
                std::slice::from_raw_parts(output, 256),
                &[0x39 + repeat; 256]
            );
            assert_eq!(
                std::slice::from_raw_parts(other_output, 256),
                &[0x39 + repeat; 256]
            );
        }
        SMALL_LISTS
            .lock()
            .unwrap()
            .retain(|(_, _, list, _)| list.as_raw() != second_id);
    }
    unsafe {
        shadow.buffer.Unmap(0, None);
        destination.Unmap(0, None);
        other.Unmap(0, None);
    }
    list.release();
    assert!(list.released());
    list.open();
    list.close();
    assert!(
        list.prelude(&mut PreludeNotes::default(), u64::MAX)
            .is_none()
    );
}
