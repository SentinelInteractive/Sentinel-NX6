//! First-lane reads of what is one value for the wave anyway ([`super::opt::SCALARS`],
//! [`Module::plain_scalars`]).
//!
//! On AMD hosts every descriptor index of a pixel program goes through `WaveReadLaneFirst`
//! (`lower::heap_first_lane`): the driver makes a wrong address of one it loaded per lane in
//! code only some lanes run, and the card hangs. The read is not free. A pixel wave has
//! helper lanes, which wave operations leave out, so the driver takes the value through a
//! vector register, asks whether a lane is live, clamps it there and reads it back into a
//! scalar one, and as a wave operation belongs to its place it does all that, and loads the
//! descriptor, again at every use. That was near a fifth of the vector instructions of the
//! measured pixel programs.
//!
//! Many of these indices come from the draw's constants, by integer arithmetic and raw loads
//! of read-only memory at addresses that do too, where every lane still running is. The
//! driver has such a value in a scalar register from the start, as it has in every other
//! stage, where nothing reads the first lane. There the read gives the value itself, and
//! goes. It stays where either the value is made or the read is in code a lane's own
//! condition can pass by: a scalar load runs whether a lane is there or not, and an index
//! read under a condition that does not hold may name no view.

use super::opt::{Effect, effect, map_operands};
use super::{Bin, Cast, Module, Op, Term, TypeDef, V, for_each_operand, successors};

impl Module {
    /// Replaces first-lane reads by their operands where both are [`Scalars`] of a place all
    /// lanes come through ([`Self::together`]).
    ///
    /// The instructions left without a reader are for [`super::opt::DEAD`].
    pub(super) fn plain_scalars(&mut self) {
        let Some(together) = self.together() else {
            return;
        };
        let mut scalars = Scalars {
            whole: vec![false; self.insts.len()],
            known: vec![None; self.insts.len()],
        };
        for (b, blk) in self.blocks.iter().enumerate() {
            blk.body
                .iter()
                .for_each(|&i| scalars.whole[i as usize] = together[b]);
        }
        let plain: Vec<Option<V>> = (0..self.insts.len() as u32)
            .map(|i| {
                self.first_lane_of(i)
                    .filter(|_| scalars.is(self, V::Inst(i)))
            })
            .collect();
        if plain.iter().all(Option::is_none) {
            return;
        }
        let through = |mut v: V| {
            while let V::Inst(i) = v
                && let Some(x) = plain[i as usize]
            {
                v = x;
            }
            v
        };
        for inst in &mut self.insts {
            map_operands(&mut inst.op, through);
        }
        for blk in &mut self.blocks {
            if let Some(Term::CondBr(c, ..)) = &mut blk.term {
                *c = through(*c);
            }
        }
    }

    /// The operand of instruction `i`, if it is a first-lane read.
    fn first_lane_of(&self, i: u32) -> Option<V> {
        match &self.insts[i as usize].op {
            Op::Call(f, args) if self.funcs[*f as usize].name == "dx.op.waveReadLaneFirst.i32" => {
                Some(args[1])
            }
            _ => None,
        }
    }

    /// Whether the scalar unit makes instruction `i` of scalars: integer arithmetic (it has
    /// no division), constants and raw loads. Not texture and typed loads nor floats, which
    /// a card makes in vector registers whatever they are made of.
    fn of_the_scalar_unit(&self, i: u32) -> bool {
        let is_int = |v: V| matches!(self.types[self.type_of(v).0 as usize], TypeDef::Int(_));
        match &self.insts[i as usize].op {
            Op::Bin(Bin::UDiv | Bin::SDiv | Bin::URem, ..) => false,
            Op::Bin(_, x, _) | Op::Cmp(_, x, _) => is_int(*x),
            Op::Cast(op, _) => {
                matches!(op, Cast::Bitcast | Cast::Trunc | Cast::ZExt | Cast::SExt)
            }
            Op::Select(..) | Op::Extract(..) => true,
            Op::Call(f, _) => {
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                matches!(name, "binary.i32" | "unaryBits.i32")
                    || matches!(
                        name.split('.').next(),
                        Some(
                            "cbufferLoadLegacy"
                                | "rawBufferLoad"
                                | "createHandleFromBinding"
                                | "createHandleFromHeap"
                                | "annotateHandle"
                        )
                    )
            }
            _ => false,
        }
    }

    /// Per block, whether every lane of the wave that has not ended comes through it once
    /// the wave is on its way there, so that no lane's own condition passes it by. `None`
    /// where the lanes' ways are not known ([`Module::parted`]).
    ///
    /// A block a branch the lanes part at leads to is one only where both of its ways do: a
    /// block after the ways have met, or all that follows a kill, whose other way ends the
    /// lane ([`Self::ends`]).
    fn together(&self) -> Option<Vec<bool>> {
        let parted = self.parted()?;
        let (outputs, leads) = self.outputs();
        let (n, ends) = (self.blocks.len(), self.ends(&outputs));
        let order = self.dominator_tree().order;
        let on = |b: usize| {
            let to = successors(self.blocks[b].term);
            to.iter().copied().filter(|&s| !ends[s]).collect::<Vec<_>>()
        };
        // The first block past each that every way on from it comes through, to a return
        // (`n`); the usual iteration, from the ends up.
        const NONE: usize = usize::MAX;
        let mut place = vec![NONE; n + 1];
        order
            .iter()
            .rev()
            .enumerate()
            .for_each(|(k, &b)| place[b] = k + 1);
        place[n] = 0;
        let mut next = vec![NONE; n + 1];
        next[n] = n;
        let mut changed = true;
        while changed {
            changed = false;
            for &b in order.iter().rev() {
                let mut to = on(b);
                if to.is_empty() {
                    to.push(n);
                }
                let mut meet = NONE;
                for s in to {
                    if next[s] == NONE {
                        continue;
                    }
                    if meet == NONE {
                        meet = s;
                        continue;
                    }
                    let mut s = s;
                    while s != meet {
                        while place[s] > place[meet] {
                            s = next[s];
                        }
                        while place[meet] > place[s] {
                            meet = next[meet];
                        }
                    }
                }
                if next[b] != meet {
                    next[b] = meet;
                    changed = true;
                }
            }
        }
        let mut together = self.reached();
        let mut seen = vec![NONE; n];
        for d in (0..n).filter(|&d| parted[d] && place[d] != NONE) {
            let mut all = std::collections::HashSet::new();
            let mut b = next[d];
            while b != NONE && b != n {
                all.insert(b);
                b = next[b];
            }
            let mut stack = successors(self.blocks[d].term)
                .iter()
                .copied()
                .collect::<Vec<_>>();
            while let Some(b) = stack.pop() {
                if std::mem::replace(&mut seen[b], d) != d {
                    together[b] &= all.contains(&b) && (leads[b] || outputs.is_empty());
                    stack.extend(successors(self.blocks[b].term).iter());
                }
            }
        }
        Some(together)
    }

    /// Per block, whether a lane that comes there was killed: it does nothing more but end,
    /// and has written no output, in a program that writes one.
    fn ends(&self, outputs: &[usize]) -> Vec<bool> {
        let mut ends = vec![false; self.blocks.len()];
        if outputs.is_empty() {
            return ends;
        }
        // Blocks a lane may come to with an output written.
        let mut written = vec![false; self.blocks.len()];
        let mut stack = outputs.to_vec();
        while let Some(b) = stack.pop() {
            if !std::mem::replace(&mut written[b], true) {
                stack.extend(successors(self.blocks[b].term).iter());
            }
        }
        let quiet = |b: usize| {
            let mut body = self.blocks[b].body.iter();
            body.all(|&i| match &self.insts[i as usize].op {
                Op::Call(f, _) => {
                    let f = &self.funcs[*f as usize];
                    f.name == "dx.op.discard" || effect(f) == Effect::Pure
                }
                Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => false,
                _ => true,
            })
        };
        let mut changed = true;
        while changed {
            changed = false;
            for b in 0..ends.len() {
                if !ends[b]
                    && !written[b]
                    && self.blocks[b].term.is_some()
                    && successors(self.blocks[b].term).iter().all(|&s| ends[s])
                    && quiet(b)
                {
                    ends[b] = true;
                    changed = true;
                }
            }
        }
        ends
    }

    /// The blocks that write an output, and per block whether it leads to one.
    fn outputs(&self) -> (Vec<usize>, Vec<bool>) {
        let writes = |b: &usize| {
            let mut body = self.blocks[*b].body.iter();
            body.any(|&i| {
                matches!(&self.insts[i as usize].op, Op::Call(f, _)
                    if self.funcs[*f as usize].name.starts_with("dx.op.storeOutput"))
            })
        };
        let outputs: Vec<usize> = (0..self.blocks.len()).filter(writes).collect();
        let preds = self.dominator_tree().preds;
        let mut leads = vec![false; self.blocks.len()];
        let mut stack = outputs.clone();
        while let Some(b) = stack.pop() {
            if !std::mem::replace(&mut leads[b], true) {
                stack.extend(&preds[b]);
            }
        }
        (outputs, leads)
    }
}

/// The values the driver holds in a scalar register whatever it does with the code around
/// them: made by the scalar unit ([`Module::of_the_scalar_unit`]) of constants, the program's
/// own and those the draw brings, each where every lane still running is. A join is none.
struct Scalars {
    /// Per instruction: every lane still running comes through it.
    whole: Vec<bool>,
    /// Per instruction, once asked: whether it is one.
    known: Vec<Option<bool>>,
}

impl Scalars {
    fn is(&mut self, m: &Module, v: V) -> bool {
        // (Operands first, by a stack: a chain of them can be long.)
        let V::Inst(top) = v else { return true };
        let mut stack = vec![top];
        while let Some(&i) = stack.last() {
            if self.known[i as usize].is_some() {
                stack.pop();
                continue;
            }
            // (`of_operands_alone`: a raw load is of memory the program cannot write.)
            let own =
                m.first_lane_of(i).is_some() || m.of_the_scalar_unit(i) && m.of_operands_alone(i);
            if !self.whole[i as usize] || !own {
                self.known[i as usize] = Some(false);
                continue;
            }
            let mut all = Some(true);
            for_each_operand(&m.insts[i as usize].op, |v| {
                if let V::Inst(x) = v {
                    match self.known[x as usize] {
                        None => {
                            stack.push(x);
                            all = None;
                        }
                        Some(false) => all = all.map(|_| false),
                        Some(true) => {}
                    }
                }
            });
            self.known[i as usize] = all;
        }
        self.known[top as usize] == Some(true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::opt::{ALL, SCALARS};
    use super::super::{Attr, Ty, pred};
    use super::*;

    /// A program of blocks `0..n` over one descriptor index.
    struct Program {
        m: Module,
        i32t: Ty,
        f32t: Ty,
        void: Ty,
        index: V,
    }

    impl Program {
        /// The index comes from the constants, through a raw load.
        fn new(blocks: usize) -> Program {
            let mut m = Module::default();
            (0..blocks).for_each(|_| {
                m.new_block();
            });
            let (i32t, f32t, void) = (m.int(32), m.float(), m.void());
            let mut p = Program {
                m,
                i32t,
                f32t,
                void,
                index: V::Const(0),
            };
            p.index = p.load(0, 7);
            p
        }

        fn call(&mut self, b: usize, name: &str, ret: Ty, attr: Attr, args: &[V]) -> V {
            let params = args.iter().map(|&a| self.m.type_of(a)).collect();
            let ty = self.m.func_ty(ret, params);
            let f = self.m.function(name, ty, Some(attr), false);
            self.m.call(b, f, args.to_vec())
        }

        /// A dword the constants hold (`cbufferLoadLegacy`, here with a plain result).
        fn load(&mut self, b: usize, at: i32) -> V {
            let k = self.m.i32(at as u32);
            let i32t = self.i32t;
            self.call(b, "dx.op.cbufferLoadLegacy.i32", i32t, Attr::ReadOnly, &[k])
        }

        /// Reads `x` of the first lane in block `b` and stores it.
        fn read(&mut self, b: usize, x: V) {
            let k = self.m.i32(118);
            let (i32t, void) = (self.i32t, self.void);
            let name = "dx.op.waveReadLaneFirst.i32";
            let r = self.call(b, name, i32t, Attr::NoUnwind, &[k, x]);
            self.call(b, "output", void, Attr::NoUnwind, &[r]);
        }

        /// A lane's own condition.
        fn own(&mut self, b: usize) -> V {
            let k = self.m.i32(4);
            let i32t = self.i32t;
            let x = self.call(b, "dx.op.loadInput.i32", i32t, Attr::ReadNone, &[k]);
            self.m.cmp(b, pred::EQ, x, k)
        }

        fn end(&mut self, b: usize, t: Term) {
            self.m.terminate(b, t);
        }

        /// The first-lane reads left, by block.
        fn left(mut self) -> Vec<usize> {
            self.m.optimise(ALL);
            let reads = |b: &super::super::Block| {
                let all = b.body.iter();
                all.filter(|&&i| self.m.first_lane_of(i).is_some()).count()
            };
            self.m.blocks.iter().map(reads).collect()
        }
    }

    #[test]
    fn a_read_goes_where_every_lane_comes_and_stays_where_a_condition_leads() {
        // 0: a lane's own branch to 1 or 2, which meet in 2.
        let mut p = Program::new(3);
        let x = p.index;
        (0..3).for_each(|b| p.read(b, x));
        let c = p.own(0);
        p.end(0, Term::CondBr(c, 1, 2));
        p.end(1, Term::Br(2));
        p.end(2, Term::Ret);
        assert_eq!(p.left(), [0, 1, 0]);
    }

    #[test]
    fn a_kill_leaves_the_rest_together_and_another_way_out_does_not() {
        // What the lanes that leave do, whether the others write an output.
        for (way, output, together) in [
            ("dx.op.discard", true, true),
            ("dx.op.discard", false, false),
            ("dx.op.storeOutput.f32", true, false),
            ("store", true, false),
        ] {
            // 0: a lane's own branch to 1, which ends it, or to 2.
            let mut p = Program::new(3);
            let x = p.index;
            p.read(2, x);
            let void = p.void;
            let (k, t) = (p.m.i32(82), p.m.bool(true));
            p.call(1, way, void, Attr::NoUnwind, &[k, t]);
            if output {
                let name = "dx.op.storeOutput.f32";
                p.call(2, name, void, Attr::NoUnwind, &[k, t]);
            }
            let c = p.own(0);
            p.end(0, Term::CondBr(c, 1, 2));
            p.end(1, Term::Ret);
            p.end(2, Term::Ret);
            assert_eq!(p.left()[2], usize::from(!together), "{way}, {output}");
        }
    }

    #[test]
    fn a_read_stays_in_a_loop_lanes_leave_one_by_one() {
        // 1 goes round while the lane's own condition holds; 2 comes after.
        for own in [false, true] {
            let mut p = Program::new(3);
            let x = p.index;
            p.read(1, x);
            p.read(2, x);
            let c = if own {
                p.own(1)
            } else {
                let seven = p.m.i32(7);
                p.m.cmp(1, pred::EQ, x, seven)
            };
            p.end(0, Term::Br(1));
            p.end(1, Term::CondBr(c, 1, 2));
            p.end(2, Term::Ret);
            assert_eq!(p.left(), [0, usize::from(own), 0], "own {own}");
        }
    }

    #[test]
    fn only_what_the_scalar_unit_makes_of_constants_is_read_as_it_is() {
        type Make = fn(&mut Program) -> V;
        let cases: [(&str, bool, Make); 8] = [
            ("arithmetic", true, |p| {
                let k = p.m.i32(5);
                let x = p.m.bin(0, Bin::LShr, p.index, k);
                let least = p.m.i32(40);
                let i32t = p.i32t;
                p.call(0, "dx.op.binary.i32", i32t, Attr::ReadNone, &[least, x, k])
            }),
            ("a read of a read", true, |p| {
                let k = p.m.i32(118);
                let (x, i32t) = (p.index, p.i32t);
                let name = "dx.op.waveReadLaneFirst.i32";
                p.call(0, name, i32t, Attr::NoUnwind, &[k, x])
            }),
            ("an input", false, |p| {
                let k = p.m.i32(4);
                let i32t = p.i32t;
                p.call(0, "dx.op.loadInput.i32", i32t, Attr::ReadNone, &[k])
            }),
            ("a raw load of a view that may be written", false, |p| {
                let (x, i32t) = (p.index, p.i32t);
                let name = "dx.op.rawBufferLoad.i32";
                p.call(0, name, i32t, Attr::ReadOnly, &[x, x])
            }),
            ("a texture load", false, |p| {
                let (x, i32t) = (p.index, p.i32t);
                let name = "dx.op.textureLoad.i32";
                p.call(0, name, i32t, Attr::ReadOnly, &[x])
            }),
            ("a division", false, |p| {
                let k = p.m.i32(5);
                p.m.bin(0, Bin::UDiv, p.index, k)
            }),
            ("a float's sum", false, |p| {
                let (f32t, i32t, one) = (p.f32t, p.i32t, p.m.f32(0x3F80_0000));
                let x = p.m.cast(0, Cast::Bitcast, p.index, f32t);
                let x = p.m.bin(0, Bin::Add, x, one);
                p.m.cast(0, Cast::Bitcast, x, i32t)
            }),
            ("a load under a condition", false, |p| p.load(1, 9)),
        ];
        for (name, goes, make) in cases {
            // 0 to 1 or 2 by a lane's own condition; 2 after both.
            let mut p = Program::new(3);
            let x = make(&mut p);
            p.read(if name.ends_with("condition") { 1 } else { 0 }, x);
            let c = p.own(0);
            p.end(0, Term::CondBr(c, 1, 2));
            p.end(1, Term::Br(2));
            p.end(2, Term::Ret);
            let left: usize = p.left().iter().sum();
            assert_eq!(left, usize::from(!goes), "{name}");
        }
    }

    #[test]
    fn without_the_pass_every_read_stays() {
        let mut p = Program::new(1);
        let x = p.index;
        p.read(0, x);
        p.end(0, Term::Ret);
        p.m.optimise(ALL & !SCALARS);
        assert_eq!(p.left_as_is(), 1);
    }

    impl Program {
        fn left_as_is(&self) -> usize {
            let all = self.m.blocks.iter().flat_map(|b| &b.body);
            all.filter(|&&i| self.m.first_lane_of(i).is_some()).count()
        }
    }
}
