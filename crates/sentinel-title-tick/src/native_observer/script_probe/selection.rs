const WINDOW: usize = 16;
const REQUIRED: usize = 12;

// Only script numbers survive the callback. The live dispatch and the queue
// must still validate the current activation and the bound transaction owner.
#[derive(Default)]
pub(super) struct Selection {
    latest: u64,
    chosen: u32,
    frames: [(u64, u32); WINDOW + 1],
}

impl Selection {
    pub(super) const EMPTY: Self = Self { latest: 0, chosen: 0, frames: [(0, 0); WINDOW + 1] };

    pub(super) fn admit(&mut self, frame: u64, script: u32) -> Result<(), &'static str> {
        if frame == 0 || frame < self.latest { return Err("frame"); }
        if script == 0 { return Err("script"); }
        self.latest = frame;
        if self.chosen == 0 {
            // A frame with multiple verified scripts gives neither a vote.
            let slot = &mut self.frames[frame as usize % (WINDOW + 1)];
            if slot.0 != frame { *slot = (frame, script); }
            else if slot.1 != script { slot.1 = 0; }
            let votes = self.frames.iter().filter(|&&(at, id)| {
                id == script && at < frame && frame - at <= WINDOW as u64
            }).count();
            if votes < REQUIRED { return Err("selecting"); }
            self.chosen = script;
        }
        if script == self.chosen { Ok(()) } else { Err("script") }
    }
}

#[cfg(test)]
mod tests {
    use super::Selection;

    #[test]
    fn follows_consistent_getters_across_launches_and_never_switches_after_selection() {
        for (start, id) in [(6427, 6), (5550, 5), (8150, 7)] {
            let mut s = Selection::default();
            for frame in start..start + 12 {
                assert!(s.admit(frame, id).is_err());
            }
            assert_eq!(s.admit(start + 12, id), Ok(()));
            for frame in start + 13..start + 45 {
                assert!(s.admit(frame, 27).is_err());
            }
            assert!(s.admit(start + 10, id).is_err());
            assert_eq!(s.admit(start + 45, id), Ok(()));
        }
    }

    #[test]
    fn repeated_calls_sparse_frames_and_conflicts_cannot_select_a_script() {
        let mut s = Selection::default();
        assert!(s.admit(0, 7).is_err());
        assert!(s.admit(u64::MAX, 0).is_err());
        for _ in 0..100 { assert!(s.admit(1, 7).is_err()); }
        for frame in (2..150).step_by(8) { assert!(s.admit(frame, 27).is_err()); }
        for frame in 151..190 {
            assert!(s.admit(frame, 6).is_err());
            assert!(s.admit(frame, 5).is_err());
        }
        for frame in 190..201 { assert!(s.admit(frame, 5).is_err()); }
        assert!(s.admit(250, 5).is_err());
        for i in 0..16 {
            let id = if i % 4 == 0 { 27 } else { 6 };
            assert!(s.admit(251 + i, id).is_err());
        }
        assert_eq!(s.admit(267, 6), Ok(()));
    }
}
