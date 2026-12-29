//! The title's two longest recording tasks taken from its task queue ahead
//! of the shorter ones queued just before them
//! (`SENTINEL_LONG_TASKS_FIRST=1`, or by turns with
//! `SENTINEL_AB=long_tasks_first`; off by default).
//!
//! `frame_run_render_phases` (`+0x43C_38A0`) puts every parallel phase of a
//! frame into a ring of 128 tasks, in the order the lists are submitted,
//! and its recording threads take them in that order. It then waits for
//! each task in list order and submits its lists, so the order the tasks
//! are taken in does not reach the card. Two phases near the end are one
//! task each and by far the longest: `+0x15B_4AB0` (10.9 ms a frame on the
//! host measured) and `+0x125_8AE0` (7.4 ms). They began when all before
//! them had been taken, and for the last 5 ms the other recording threads
//! had nothing left while the card ran dry.
//!
//! A long task moves ahead only of the phases in [`PASSED`]: those the
//! title makes between its main scene's and the long ones (the order of
//! `+0x1D8_7EF0`, which makes them all), and the long ones' neighbours.
//! Each was seen in the sampled profile still running while both long ones
//! ran (in five frames or more), so neither long one needs it done, but for
//! three that never were seen at all: `+0x48_D690` and `+0x48_D6C0`, which
//! open a list and close it, and `+0x132_B9B0`, which returned at once in
//! that run. The first version left out the six short ones among them; two
//! stand right before the first long task in every frame, so nothing moved.
//! The main scene's phases and those before are never passed, nor is
//! anything unknown, nor the empty entries that end a batch.
//!
//! The move is made by the thread that queues the task, in the title's own
//! lock of the ring, at its call of the unlock. A task ahead of its turn
//! may have to wait for constant blocks, of which a task's share goes to
//! those behind it as it ends: those before it still run on the other
//! threads and wait only for tasks before them, so that wait ends.

/// The tasks the ring holds.
pub const RING_LEN: usize = 128;
/// The ring's tasks (pointers), the task queued last, how many are queued.
pub const RING: usize = 0x9C3_BA30;
pub const TAIL: usize = 0x9C3_BE48;
pub const COUNT: usize = 0x9C3_BE50;

/// Where a task is queued: the ring's lock taken, the entry and the count
/// stored, the lock opened.
pub const QUEUE_AT: usize = 0x43C_3C74;
pub const QUEUE: [u8; 0x59] = [
    0x48, 0x89, 0xD9, 0xE8, 0xC4, 0x79, 0xAD, 0x00, 0x8B, 0x05, 0xCE, 0x81, 0x87, 0x05, 0x3D, 0x80,
    0x00, 0x00, 0x00, 0x0F, 0x84, 0xA5, 0x03, 0x00, 0x00, 0x8B, 0x05, 0xB5, 0x81, 0x87, 0x05, 0xFF,
    0xC0, 0x89, 0x05, 0xAD, 0x81, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x0F, 0x84, 0x65, 0x03,
    0x00, 0x00, 0x8B, 0x05, 0x9C, 0x81, 0x87, 0x05, 0x48, 0x8D, 0x0D, 0x7D, 0x7D, 0x87, 0x05, 0x48,
    0x98, 0x4C, 0x89, 0x34, 0xC1, 0x48, 0x89, 0xD9, 0x8B, 0x05, 0x86, 0x81, 0x87, 0x05, 0xFF, 0x05,
    0x88, 0x81, 0x87, 0x05, 0xE8, 0x63, 0x79, 0xAD, 0x00,
];
/// Where a recording thread takes one, in the same lock.
pub const TAKE_AT: usize = 0x43C_42A9;
pub const TAKE: [u8; 0x38] = [
    0x48, 0x89, 0xD9, 0xE8, 0x8F, 0x73, 0xAD, 0x00, 0x8B, 0x05, 0x95, 0x7B, 0x87, 0x05, 0xFF, 0xC0,
    0x89, 0x05, 0x8D, 0x7B, 0x87, 0x05, 0x3D, 0x80, 0x00, 0x00, 0x00, 0x74, 0x5C, 0x8B, 0x05, 0x80,
    0x7B, 0x87, 0x05, 0x48, 0x89, 0xD9, 0x48, 0x98, 0x4C, 0x8B, 0x74, 0xC5, 0x00, 0xFF, 0x0D, 0x74,
    0x7B, 0x87, 0x05, 0xE8, 0x4F, 0x73, 0xAD, 0x00,
];
/// `mov edx, [rcx+18h]; mov rax, [rcx+8]; mov rcx, [rcx+10h]; jmp rax`: the
/// phase a task names, run through its function at [`PHASE_FUNCTION`].
pub const RUN_AT: usize = 0x43C_3890;
pub const RUN: [u8; 14] = [
    0x8B, 0x51, 0x18, 0x48, 0x8B, 0x41, 0x08, 0x48, 0x8B, 0x49, 0x10, 0x48, 0xFF, 0xE0,
];
pub const PHASE_FUNCTION: usize = 8;

/// The unlock's call, the last five bytes of [`QUEUE`], and its function.
pub const UNLOCK_CALL: usize = 0x43C_3CC8;
pub const UNLOCK: usize = 0x4E9_B630;

/// Where a recording thread runs the task it took (in `r14`), and the call,
/// of a function of the task and the thread's two contexts.
pub const RUN_TASK_AT: usize = 0x43C_42F6;
pub const RUN_TASK: [u8; 0x1E] = [
    0x80, 0x3D, 0x5C, 0xF6, 0x57, 0x06, 0x01, 0x49, 0x8B, 0x57, 0x28, 0x75, 0x06, 0x4D, 0x8B, 0x47,
    0x30, 0xEB, 0x03, 0x45, 0x31, 0xC0, 0x4C, 0x89, 0xF1, 0xE8, 0x5C, 0x00, 0x00, 0x00,
];
pub const RUN_TASK_CALL: usize = 0x43C_430F;
pub const RUN_TASK_FUNCTION: usize = 0x43C_4370;

/// The entries of the two long phases.
pub const LONG: [usize; 2] = [0x15B_4AA0, 0x125_8AD0];
/// The entries of the phases a long one may be taken ahead of.
pub const PASSED: [usize; 17] = [
    0x132_B9A0, 0x6B_6700, 0x122_D9C0, 0x82_F3A0, 0x48_D680, 0x48_D6B0,
    0x111_C540, 0x93_CD10, 0xDC_0120, 0x65_7280, 0x4A_DB60, 0x130_4DD0, 0x115_44B0, 0xFD_AAD0,
    0x329_C020, 0x55_7A90, 0x11C_E190,
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Long,
    Passed,
    /// Any other phase: it keeps its place, and nothing moves ahead of it.
    Other,
}

/// What the phase whose function lies at `rva` in the image is.
pub fn kind(rva: usize) -> Kind {
    if LONG.contains(&rva) {
        Kind::Long
    } else if PASSED.contains(&rva) {
        Kind::Passed
    } else {
        Kind::Other
    }
}

/// What [`advance`] did with a long task.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moved {
    /// How many tasks it was moved ahead of.
    pub ahead: usize,
    /// The task it now stands behind; 0 if none is queued before it.
    pub behind: usize,
}

/// Moves the task queued last, at `tail`, ahead of the tasks right before it
/// that may be passed, if it is a long one. `count`: the tasks in the ring,
/// that one included. The others keep their order. None if it is not a long
/// one.
pub fn advance(
    ring: &mut [usize; RING_LEN],
    tail: usize,
    count: usize,
    kind: impl Fn(usize) -> Kind,
) -> Option<Moved> {
    if tail >= RING_LEN || !(1..=RING_LEN).contains(&count) {
        return None;
    }
    if ring[tail] == 0 || kind(ring[tail]) != Kind::Long {
        return None;
    }
    let (mut at, mut ahead, mut behind) = (tail, 0, 0);
    while ahead + 1 < count {
        let before = (at + RING_LEN - 1) % RING_LEN;
        if ring[before] == 0 || kind(ring[before]) != Kind::Passed {
            behind = ring[before];
            break;
        }
        ring.swap(at, before);
        (at, ahead) = (before, ahead + 1);
    }
    Some(Moved { ahead, behind })
}

/// Whether `SENTINEL_LONG_TASKS_FIRST` is `1` or `on` (default off).
pub fn opted_in(text: Option<&str>) -> bool {
    text.is_some_and(|t| matches!(t.trim(), "1" | "on"))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Tasks by number: 100s long, 1..100 may be passed, 1000s others.
    fn by_number(task: usize) -> Kind {
        match task {
            100..200 => Kind::Long,
            1..100 => Kind::Passed,
            _ => Kind::Other,
        }
    }

    /// Queues `tasks` one by one from ring place `start`, each moved as it
    /// is queued, and takes them all.
    fn taken(start: usize, tasks: &[usize]) -> Vec<usize> {
        let mut ring = [0; RING_LEN];
        for (i, &task) in tasks.iter().enumerate() {
            let tail = (start + i) % RING_LEN;
            ring[tail] = task;
            advance(&mut ring, tail, i + 1, by_number);
        }
        (0..tasks.len())
            .map(|i| ring[(start + i) % RING_LEN])
            .collect()
    }

    #[test]
    fn a_long_task_passes_those_it_may_and_stops_at_any_other() {
        assert_eq!(
            taken(0, &[1000, 1001, 1, 2, 3, 100, 101, 4]),
            [1000, 1001, 100, 101, 1, 2, 3, 4]
        );
        assert_eq!(taken(0, &[1, 1000, 2, 100]), [1, 1000, 100, 2]);
        assert_eq!(taken(0, &[1, 0, 2, 100]), [1, 0, 100, 2]);
        assert_eq!(taken(0, &[1, 2, 1000, 3]), [1, 2, 1000, 3]);
    }

    #[test]
    fn the_ring_may_wrap() {
        for start in 120..RING_LEN {
            assert_eq!(
                taken(start, &[1000, 1, 2, 3, 4, 5, 6, 7, 100, 8, 101]),
                [1000, 100, 101, 1, 2, 3, 4, 5, 6, 7, 8],
                "{start}"
            );
        }
    }

    #[test]
    fn tasks_already_taken_are_not_touched() {
        let mut ring = [0; RING_LEN];
        ring[..4].copy_from_slice(&[1, 2, 3, 100]);
        // The first two have been taken: the ring holds two.
        let moved = |ahead, behind| Some(Moved { ahead, behind });
        assert_eq!(advance(&mut ring, 3, 2, by_number), moved(1, 0));
        assert_eq!(ring[..4], [1, 2, 100, 3]);
        // One alone, one that is not long, and counts that cannot be, move
        // nothing.
        let before = ring;
        assert_eq!(advance(&mut ring, 2, 1, by_number), moved(0, 0));
        for (tail, count) in [(3, 2), (2, 0), (2, 129), (128, 5)] {
            assert_eq!(advance(&mut ring, tail, count, by_number), None);
        }
        assert_eq!(ring, before);
        // What stopped it is told.
        ring[..4].copy_from_slice(&[1, 1000, 3, 100]);
        assert_eq!(advance(&mut ring, 3, 4, by_number), moved(1, 1000));
    }

    #[test]
    fn a_full_ring_of_passed_tasks_is_passed_once_round() {
        let mut ring = [1; RING_LEN];
        ring[5] = 100;
        assert_eq!(
            advance(&mut ring, 5, RING_LEN, by_number),
            Some(Moved { ahead: RING_LEN - 1, behind: 0 })
        );
        assert_eq!(ring[6], 100);
        assert_eq!(ring.iter().filter(|&&t| t == 100).count(), 1);
    }

    /// The phases the title makes between its main scene's and its last
    /// ones, in that order, as it queues them.
    #[test]
    fn the_long_tasks_go_right_behind_the_main_scene() {
        const SCENE_LAST: usize = 0xC4_CE50;
        let queued = [
            0xD0_1B10, SCENE_LAST, 0x93_CD10, 0x65_7280, 0x65_7280, 0x111_C540, 0x111_C540,
            0x132_B9A0, 0x6B_6700, 0x122_D9C0, 0x55_7A90, 0x82_F3A0, 0x48_D680, 0x48_D6B0,
            0x329_C020, 0x15B_4AA0, 0x125_8AD0, 0x115_44B0, 0x130_4DD0, 0x4A_DB60, 0xFD_AAD0,
        ];
        let mut ring = [0; RING_LEN];
        for (i, &task) in queued.iter().enumerate() {
            ring[i] = task;
            advance(&mut ring, i, i + 1, kind);
        }
        assert_eq!(ring[..5], [0xD0_1B10, SCENE_LAST, 0x15B_4AA0, 0x125_8AD0, 0x93_CD10]);
        let rest: Vec<usize> = queued.iter().copied().filter(|&t| kind(t) != Kind::Long).collect();
        let kept: Vec<usize> =
            ring[..queued.len()].iter().copied().filter(|&t| kind(t) != Kind::Long).collect();
        assert_eq!(kept, rest);
    }

    fn named(code: &[u8], at: usize, from: usize, len: usize) -> usize {
        let i = at - from + len;
        let to = i32::from_le_bytes(code[i - 4..i].try_into().unwrap());
        (at + len).wrapping_add_signed(to as isize)
    }

    #[test]
    fn the_code_names_the_ring_and_the_unlock() {
        assert_eq!(named(&QUEUE, 0x43C_3CAC, QUEUE_AT, 7), RING);
        assert_eq!(named(&QUEUE, 0x43C_3C8D, QUEUE_AT, 6), TAIL);
        assert_eq!(named(&QUEUE, 0x43C_3C7C, QUEUE_AT, 6), COUNT);
        assert_eq!(named(&QUEUE, UNLOCK_CALL, QUEUE_AT, 5), UNLOCK);
        assert_eq!(UNLOCK_CALL + 5, QUEUE_AT + QUEUE.len());
        assert_eq!(named(&TAKE, 0x43C_42D6, TAKE_AT, 6), COUNT);
        assert_eq!(named(&TAKE, 0x43C_42DC, TAKE_AT, 5), UNLOCK);
        assert_eq!(named(&RUN_TASK, RUN_TASK_CALL, RUN_TASK_AT, 5), RUN_TASK_FUNCTION);
        assert_eq!(RUN_TASK_CALL + 5, RUN_TASK_AT + RUN_TASK.len());
    }

    /// The code and the phases' entries as the build has them, in the image
    /// `SENTINEL_TEST_IMAGE` names (a mapped layout or the file): run with
    /// `--ignored`.
    #[test]
    #[ignore = "needs the title's image"]
    fn the_build_has_this_code() {
        let path = std::env::var("SENTINEL_TEST_IMAGE").expect("SENTINEL_TEST_IMAGE names the image");
        let file = std::fs::read(path).unwrap();
        let word = |at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let half = |at: usize| u16::from_le_bytes(file[at..at + 2].try_into().unwrap()) as usize;
        let pe = word(0x3C);
        let sections = pe + 24 + half(pe + 20);
        let at = |rva: usize, len: usize| {
            let from = (0..half(pe + 6))
                .map(|i| sections + 40 * i)
                .find(|&s| (word(s + 12)..word(s + 12) + word(s + 16)).contains(&rva))
                .map(|s| word(s + 20) + rva - word(s + 12))
                .unwrap();
            &file[from..from + len]
        };
        assert_eq!(at(QUEUE_AT, QUEUE.len()), QUEUE);
        assert_eq!(at(TAKE_AT, TAKE.len()), TAKE);
        assert_eq!(at(RUN_AT, RUN.len()), RUN);
        assert_eq!(at(RUN_TASK_AT, RUN_TASK.len()), RUN_TASK);
        for rva in LONG.into_iter().chain(PASSED) {
            // A jump over padding to the phase, but for one that first
            // reads its object.
            let jumps = at(rva, 5) == [0xE9, 0x0B, 0, 0, 0];
            assert_eq!(jumps, rva != 0x93_CD10, "{rva:#x}");
        }
    }

    #[test]
    fn no_phase_is_both_and_the_switch_needs_a_yes() {
        assert!(LONG.iter().all(|&rva| kind(rva) == Kind::Long));
        assert!(PASSED.iter().all(|&rva| kind(rva) == Kind::Passed));
        assert_eq!(kind(0), Kind::Other);
        for off in [None, Some(""), Some("0"), Some("off"), Some("true")] {
            assert!(!opted_in(off), "{off:?}");
        }
        assert!(opted_in(Some("1")) && opted_in(Some(" on ")));
    }
}
