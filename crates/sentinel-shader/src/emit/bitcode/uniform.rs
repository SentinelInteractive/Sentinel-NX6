//! Which values and branches every lane of a wave agrees on, as far as the
//! module shows it ([`Module::shared`]), and the pass that tells the driver
//! ([`super::opt::BRANCHES`], [`Module::share_branches`]).
//!
//! The console branches on a scalar register: the wave goes one way as a
//! whole. The module says so only through the first-lane read the scalar
//! came from. In a program of a thousand such branches (`39f0e9aeb156a61c`)
//! AMD's compiler took nearly all of them for branches the lanes may part
//! at: every block a run under an execution mask, every way out of a region
//! a number tested for one after another, every value a vector register that
//! is moved at each join. That was four fifths of its vector instructions.

use std::collections::BTreeSet;

use super::{Attr, Const, Module, Op, Term, V, for_each_operand, successors};

/// How many branches decided by a first-lane read, and shared, a program
/// holds before they are pinned. Of the title's 3,129 dumped programs one holds 1,205 and
/// the next 44; the driver's compiler gets those others right by itself, and
/// pinning would cost them a few scalar instructions for each.
const MANY: usize = 128;

/// The lanes' agreement over a module, for lanes that run an instruction
/// together.
struct Shared {
    /// Per instruction: lanes may hold different results.
    pub differs: Vec<bool>,
    /// Per block: lanes may leave it different ways.
    pub parts: Vec<bool>,
}

struct Loop {
    header: usize,
    within: Vec<bool>,
    size: usize,
}

struct Walk<'a> {
    m: &'a Module,
    /// Place of each reached block in reverse postorder.
    number: Vec<usize>,
    order: Vec<usize>,
    loops: Vec<Loop>,
    /// Per block: the loops around it, innermost first.
    around: Vec<Vec<usize>>,
    /// Per instruction: its block, its readers, and the blocks that branch
    /// on it.
    home: Vec<usize>,
    readers: Vec<Vec<u32>>,
    branches: Vec<Vec<usize>>,
    /// Per loop: lanes may leave it in different rounds.
    ragged: Vec<bool>,
    out: Shared,
    work: Vec<u32>,
}

impl Module {
    /// `None` where the module has a loop with several ways in.
    fn shared(&self) -> Option<Shared> {
        let mut walk = self.walk()?;
        walk.run();
        Some(walk.out)
    }

    /// Per block, whether lanes may leave it different ways; `None` as for [`Self::shared`].
    pub(super) fn parted(&self) -> Option<Vec<bool>> {
        Some(self.shared()?.parts)
    }

    /// Whether instruction `i` gives every lane the same if its operands are the same, and
    /// is no join, wave operation or read of memory the program may write.
    pub(super) fn of_operands_alone(&self, i: u32) -> bool {
        !matches!(self.insts[i as usize].op, Op::Phi(_)) && self.own(i) == Some(false)
    }

    fn walk(&self) -> Option<Walk<'_>> {
        let tree = self.dominator_tree();
        let (n, order) = (self.blocks.len(), tree.order);
        let mut number = vec![usize::MAX; n];
        for (k, &b) in order.iter().enumerate() {
            number[b] = k;
        }
        let mut above = vec![0usize; n];
        for (b, below) in tree.children.iter().enumerate() {
            below.iter().for_each(|&c| above[c] = b);
        }
        let dominates = |a: usize, mut b: usize| {
            while number[b] > number[a] {
                b = above[b];
            }
            a == b
        };
        let mut loops: Vec<Loop> = Vec::new();
        for &b in &order {
            for &s in successors(self.blocks[b].term).iter() {
                if number[s] > number[b] {
                    continue;
                }
                if !dominates(s, b) {
                    return None;
                }
                let at = loops.iter().position(|l| l.header == s).unwrap_or_else(|| {
                    let mut within = vec![false; n];
                    within[s] = true;
                    loops.push(Loop {
                        header: s,
                        within,
                        size: 1,
                    });
                    loops.len() - 1
                });
                let l = &mut loops[at];
                let mut stack = vec![b];
                while let Some(x) = stack.pop() {
                    if !l.within[x] {
                        l.within[x] = true;
                        l.size += 1;
                        stack.extend(&tree.preds[x]);
                    }
                }
            }
        }
        loops.sort_by_key(|l| l.size);
        let around = (0..n)
            .map(|b| (0..loops.len()).filter(|&l| loops[l].within[b]).collect())
            .collect();
        let count = self.insts.len();
        Some(Walk {
            m: self,
            number,
            ragged: vec![false; loops.len()],
            loops,
            around,
            home: vec![usize::MAX; count],
            readers: vec![Vec::new(); count],
            branches: vec![Vec::new(); count],
            out: Shared {
                differs: vec![false; count],
                parts: vec![false; n],
            },
            work: Vec::new(),
            order,
        })
    }

    /// What a lane gets from instruction `i`, given operands every lane
    /// agrees on: `Some(true)` something else than its neighbours,
    /// `Some(false)` the same, `None` the same whatever the operands.
    fn own(&self, i: u32) -> Option<bool> {
        Some(match &self.insts[i as usize].op {
            Op::Bin(..)
            | Op::Cast(..)
            | Op::Cmp(..)
            | Op::Select(..)
            | Op::Extract(..)
            | Op::Phi(_)
            | Op::Gep(..) => false,
            Op::Load(p) => {
                let base = match *p {
                    V::Inst(g) => match &self.insts[g as usize].op {
                        Op::Gep(_, base, _) => *base,
                        _ => *p,
                    },
                    _ => *p,
                };
                !matches!(base, V::Global(g) if self.globals[g as usize].init.is_some())
            }
            Op::Store(..) | Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
            Op::Call(f, args) => {
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                match name.split('.').next().unwrap_or(name) {
                    "waveReadLaneFirst" => return None,
                    "unary"
                    | "binary"
                    | "tertiary"
                    | "quaternary"
                    | "dot2"
                    | "dot3"
                    | "dot4"
                    | "unaryBits"
                    | "binaryWithCarryOrBorrow"
                    | "legacyF16ToF32"
                    | "legacyF32ToF16"
                    | "bitcastI32toF32"
                    | "bitcastF32toI32"
                    | "makeDouble"
                    | "splitDouble"
                    | "createHandleFromHeap"
                    | "createHandleFromBinding"
                    | "annotateHandle"
                    | "cbufferLoadLegacy"
                    | "getDimensions"
                    | "groupId" => false,
                    // From memory the program has no writable view of here.
                    "rawBufferLoad" | "bufferLoad" | "textureLoad" => {
                        args.get(1).is_none_or(|&h| self.writable(h))
                    }
                    _ => true,
                }
            }
        })
    }

    /// Whether handle `h` is, or may be, a writable view.
    fn writable(&self, h: V) -> bool {
        let kind = || -> Option<i64> {
            let V::Inst(a) = h else { return None };
            let Op::Call(f, args) = &self.insts[a as usize].op else {
                return None;
            };
            if self.funcs[*f as usize].name != "dx.op.annotateHandle" {
                return None;
            }
            let V::Const(props) = *args.get(2)? else {
                return None;
            };
            let Const::Aggregate(fields) = &self.consts[props as usize].1 else {
                return None;
            };
            self.int_value(V::Const(*fields.first()?))
        };
        kind().is_none_or(|k| k & 0x1000 != 0)
    }
}

impl Walk<'_> {
    fn run(&mut self) {
        let m = self.m;
        for &b in &self.order {
            let blk = &m.blocks[b];
            for &i in blk.phis.iter().chain(&blk.body) {
                self.home[i as usize] = b;
                for_each_operand(&m.insts[i as usize].op, |v| {
                    if let V::Inst(x) = v {
                        self.readers[x as usize].push(i);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), t, f)) = blk.term
                && t != f
            {
                self.branches[c as usize].push(b);
            }
        }
        for k in 0..self.order.len() {
            let blk = &m.blocks[self.order[k]];
            for &i in &blk.body {
                if m.own(i) == Some(true) {
                    self.differ(i);
                }
            }
        }
        while let Some(i) = self.work.pop() {
            for k in 0..self.readers[i as usize].len() {
                self.differ(self.readers[i as usize][k]);
            }
            for k in 0..self.branches[i as usize].len() {
                self.part(self.branches[i as usize][k]);
            }
        }
    }

    fn differ(&mut self, i: u32) {
        if !self.out.differs[i as usize] && self.m.own(i).is_some() {
            self.out.differs[i as usize] = true;
            self.work.push(i);
        }
    }

    /// Lanes leave `b` both ways: values joined where the ways meet differ,
    /// and so does what a loop they leave in different rounds computed.
    ///
    /// Each block gets the last place all lanes that reach it from `b` by
    /// one way have passed (a side of the branch, or a block where ways
    /// met); a block reached from two such places is where ways meet.
    fn part(&mut self, b: usize) {
        if std::mem::replace(&mut self.out.parts[b], true) {
            return;
        }
        let m = self.m;
        let mut place = vec![usize::MAX; m.blocks.len()];
        let mut met = BTreeSet::new();
        // Edges to blocks outside the loop being walked, and that place.
        let mut later: Vec<(usize, usize)> = Vec::new();
        for &s in successors(m.blocks[b].term).iter() {
            later.push((s, s));
        }
        let around = self.around[b].clone();
        for stage in 0..=around.len() {
            let now = around.get(stage).copied();
            // The places the header is reached from again, the ways out.
            let mut again = BTreeSet::new();
            let mut out = Vec::new();
            let mut ready = BTreeSet::new();
            let mut edges = std::mem::take(&mut later);
            loop {
                for (s, from) in edges.drain(..) {
                    if let Some(l) = now {
                        if s == self.loops[l].header {
                            again.insert(from);
                            continue;
                        }
                        if !self.loops[l].within[s] {
                            out.push((s, from));
                            continue;
                        }
                    }
                    if place[s] == usize::MAX {
                        place[s] = from;
                        ready.insert(self.number[s]);
                    } else if place[s] != from {
                        met.insert(s);
                        // A side of the branch may be where the other side
                        // comes to: it is its own place already.
                        if place[s] != s {
                            place[s] = s;
                            ready.insert(self.number[s]);
                        }
                    }
                }
                let Some(k) = ready.pop_first() else { break };
                let x = self.order[k];
                for &s in successors(m.blocks[x].term).iter() {
                    // Back to the header of a loop entered on the way: the
                    // lanes that go round it came in by one way.
                    let back = self.number[s] <= self.number[x];
                    if !back || around.iter().any(|&l| s == self.loops[l].header) {
                        edges.push((s, place[x]));
                    }
                }
            }
            let Some(l) = now else { break };
            let header = self.loops[l].header;
            if again.len() > 1 {
                met.insert(header);
            }
            let ragged = again.iter().any(|a| out.iter().any(|(_, o)| o != a));
            if ragged {
                // The lanes that stay may leave by any way in a later round.
                for x in 0..m.blocks.len() {
                    if self.loops[l].within[x] && self.number[x] != usize::MAX {
                        for &s in successors(m.blocks[x].term).iter() {
                            if !self.loops[l].within[s] {
                                out.push((s, header));
                            }
                        }
                    }
                }
                self.leave(l);
            }
            later = out;
        }
        for x in met {
            for &p in &m.blocks[x].phis {
                self.differ(p);
            }
        }
    }

    /// Lanes leave loop `l` in different rounds: what it computed differs
    /// for a reader outside.
    fn leave(&mut self, l: usize) {
        if std::mem::replace(&mut self.ragged[l], true) {
            return;
        }
        for i in 0..self.home.len() {
            let at = self.home[i];
            if at == usize::MAX || !self.loops[l].within[at] {
                continue;
            }
            for k in 0..self.readers[i].len() {
                let r = self.readers[i][k];
                if !self.loops[l].within[self.home[r as usize]] {
                    self.differ(r);
                }
            }
            for k in 0..self.branches[i].len() {
                let b = self.branches[i][k];
                if !self.loops[l].within[b] {
                    self.part(b);
                }
            }
        }
    }
}

impl Module {
    /// [`super::opt::BRANCHES`]: a branch decided by a first-lane read
    /// ([`Self::decided_by_first_lane`]) that every lane takes the same way
    /// is made on the first lane's condition, in a program with [`MANY`] of
    /// them. The lanes hold one condition there, so it is the same branch;
    /// the driver now has it from an operation whose result is one for the
    /// wave whatever is done to the blocks around it.
    pub(super) fn share_branches(&mut self) {
        let mut decided = self.decided_by_first_lane();
        if decided.len() < MANY {
            return;
        }
        let Some(shared) = self.shared() else {
            return;
        };
        decided.retain(|&b| !shared.parts[b]);
        if decided.len() < MANY {
            return;
        }
        let (i1, i32t) = (self.int(1), self.int(32));
        let ty = self.func_ty(i1, vec![i32t, i1]);
        let name = "dx.op.waveReadLaneFirst.i1";
        let first = self.function(name, ty, Some(Attr::NoUnwind), false);
        let code = self.i32(118);
        for b in decided {
            if let Some(Term::CondBr(c, t, f)) = self.blocks[b].term {
                let c = self.call(b, first, vec![code, c]);
                self.blocks[b].term = Some(Term::CondBr(c, t, f));
            }
        }
    }

    /// The blocks whose branch has a condition made of a first-lane read's
    /// result (not of what was read from memory with one).
    fn decided_by_first_lane(&self) -> Vec<usize> {
        let named = |i: u32, names: &[&str]| {
            matches!(&self.insts[i as usize].op, Op::Call(f, _) if {
                let name = self.funcs[*f as usize].name.as_str();
                let name = name.strip_prefix("dx.op.").unwrap_or(name);
                names.contains(&name.split('.').next().unwrap_or(name))
            })
        };
        let reached = self.reached();
        let blocks = || (0..self.blocks.len()).filter(|&b| reached[b]);
        let mut readers = vec![Vec::new(); self.insts.len()];
        let mut made = vec![false; self.insts.len()];
        let mut work = Vec::new();
        for i in blocks().flat_map(|b| self.blocks[b].phis.iter().chain(&self.blocks[b].body)) {
            if named(*i, &["waveReadLaneFirst"]) {
                made[*i as usize] = true;
                work.push(*i);
            }
            if !named(
                *i,
                &[
                    "rawBufferLoad",
                    "bufferLoad",
                    "textureLoad",
                    "cbufferLoadLegacy",
                ],
            ) {
                for_each_operand(&self.insts[*i as usize].op, |v| {
                    if let V::Inst(x) = v {
                        readers[x as usize].push(*i);
                    }
                });
            }
        }
        while let Some(i) = work.pop() {
            for &r in &readers[i as usize] {
                if !std::mem::replace(&mut made[r as usize], true) {
                    work.push(r);
                }
            }
        }
        blocks()
            .filter(|&b| {
                matches!(self.blocks[b].term, Some(Term::CondBr(V::Inst(c), ..)) if made[c as usize])
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Bin, pred};
    use super::*;

    /// xorshift.
    struct Dice(u32);

    impl Dice {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            self.0 as usize % n
        }
    }

    /// A module of random blocks, branches and loops over sums, differences,
    /// comparisons and joins of the lane's own number (`threadIdInGroup`),
    /// the group's (`groupId`), a first-lane read and constants.
    fn random(dice: &mut Dice, wide: bool) -> Module {
        let mut m = Module::default();
        let n = 3 + dice.below(12);
        let back = 2 + dice.below(6);
        (0..n).for_each(|_| {
            m.new_block();
        });
        for b in 0..n - 1 {
            // Ahead and near, or anywhere (`wide`), or back to one of the
            // first blocks, the likeliest to be a loop's only way in.
            let mut to = || match dice.below(back) {
                0 if wide => 1 + dice.below(n - 1),
                0 => 1 + dice.below(3.min(b + 1)),
                _ => (b + 1 + dice.below(3)).min(n - 1),
            };
            let (t, f) = (to(), to());
            let any = m.bool(true);
            m.terminate(
                b,
                if t == f {
                    Term::Br(t)
                } else {
                    Term::CondBr(any, t, f)
                },
            );
        }
        m.terminate(n - 1, Term::Ret);
        let tree = m.dominator_tree();
        let mut above = vec![None; n];
        for (b, below) in tree.children.iter().enumerate() {
            below.iter().for_each(|&c| above[c] = Some(b));
        }
        let i32t = m.int(32);
        let ty = m.func_ty(i32t, vec![i32t]);
        let ins = ["threadIdInGroup", "groupId", "waveReadLaneFirst"]
            .map(|f| m.function(&format!("dx.op.{f}.i32"), ty, Some(Attr::ReadNone), false));
        // Per block: the values it makes.
        let mut has: Vec<Vec<V>> = vec![Vec::new(); n];
        for &b in &tree.order {
            if tree.preds[b].len() > 1 {
                has[b] = (0..2).map(|_| m.phi(b, i32t)).collect();
            }
        }
        let pick = |m: &mut Module, dice: &mut Dice, has: &[Vec<V>], b: usize| {
            let mut all = Vec::new();
            let mut at = Some(b);
            while let Some(x) = at {
                all.extend(&has[x]);
                at = above[x];
            }
            match dice.below(4) {
                0 => m.i32(dice.below(4) as u32),
                _ if all.is_empty() => m.i32(7),
                _ => all[dice.below(all.len())],
            }
        };
        for &b in &tree.order {
            for _ in 0..1 + dice.below(3) {
                let (x, y) = (pick(&mut m, dice, &has, b), pick(&mut m, dice, &has, b));
                let v = match dice.below(12) {
                    0 => m.call(b, ins[0], vec![x]),
                    1 | 2 => m.call(b, ins[1], vec![x]),
                    3 => m.call(b, ins[2], vec![x]),
                    4..8 => m.bin(b, Bin::Add, x, y),
                    _ => m.bin(b, Bin::Xor, x, y),
                };
                has[b].push(v);
            }
            if let Some(Term::CondBr(_, t, f)) = m.blocks[b].term {
                let x = pick(&mut m, dice, &has, b);
                let (three, one) = (m.i32(3), m.i32(1));
                let x = m.bin(b, Bin::And, x, three);
                let c = m.cmp(b, pred::IULE, x, one);
                m.terminate(b, Term::CondBr(c, t, f));
            }
        }
        for &b in &tree.order {
            for p in 0..m.blocks[b].phis.len() {
                let mut from = tree.preds[b].clone();
                from.dedup();
                let inc = from
                    .iter()
                    .map(|&q| (pick(&mut m, dice, &has, q), q))
                    .collect();
                let p = V::Inst(m.blocks[b].phis[p]);
                m.set_phi(p, inc);
            }
        }
        m
    }

    /// What a lane computed: per instruction or, as `Err`, per block's
    /// branch, with the round of every loop around it, the result.
    type Trace = std::collections::HashMap<(Result<u32, usize>, Vec<u32>), u32>;

    /// Runs lane `lane`. A first-lane read gives a number of its place and
    /// round alone, as a wave whose lanes there had it from one of them.
    fn trace(m: &Module, walk: &Walk<'_>, lane: u32) -> Trace {
        let mut out = Trace::new();
        let mut now = vec![0u32; m.insts.len()];
        let mut round = vec![0u32; walk.loops.len()];
        let (mut b, mut from) = (0, usize::MAX);
        let value = |now: &[u32], v: V| match v {
            V::Inst(i) => now[i as usize],
            _ => m.int_value(v).unwrap() as u32,
        };
        for _ in 0..200 {
            for (l, lp) in walk.loops.iter().enumerate() {
                if lp.header == b {
                    let again = from != usize::MAX && lp.within[from];
                    round[l] = if again { round[l] + 1 } else { 0 };
                }
            }
            let at: Vec<u32> = walk.around[b].iter().map(|&l| round[l]).collect();
            let blk = &m.blocks[b];
            let before = now.clone();
            for &i in blk.phis.iter().chain(&blk.body) {
                let r = match &m.insts[i as usize].op {
                    Op::Phi(inc) => value(&before, inc.iter().find(|x| x.1 == from).unwrap().0),
                    Op::Bin(Bin::Add, x, y) => value(&now, *x).wrapping_add(value(&now, *y)),
                    Op::Bin(Bin::Xor, x, y) => value(&now, *x) ^ value(&now, *y),
                    Op::Bin(Bin::And, x, y) => value(&now, *x) & value(&now, *y),
                    Op::Cmp(_, x, y) => u32::from(value(&now, *x) <= value(&now, *y)),
                    Op::Call(f, args) => match m.funcs[*f as usize].name.as_str() {
                        "dx.op.threadIdInGroup.i32" => lane,
                        "dx.op.groupId.i32" => value(&now, args[0]).wrapping_mul(5).wrapping_add(2),
                        _ => {
                            at.iter()
                                .fold(i, |h, r| h.wrapping_mul(31).wrapping_add(*r))
                                >> 1
                        }
                    },
                    op => panic!("{op:?}"),
                };
                now[i as usize] = r;
                out.insert((Ok(i), at.clone()), r);
            }
            let to = match blk.term.unwrap() {
                Term::Br(t) => t,
                Term::CondBr(c, t, f) => {
                    let c = value(&now, c);
                    out.insert((Err(b), at), c);
                    if c != 0 { t } else { f }
                }
                Term::Ret => break,
            };
            (from, b) = (b, to);
        }
        out
    }

    /// Over random programs run lane by lane: lanes that meet at an
    /// instruction in the same round of the loops around it, by whatever
    /// way, hold one value of it unless the analysis says they may differ,
    /// and leave a block one way unless it says they may part. A wave runs
    /// no lanes together that did not so meet.
    #[test]
    fn what_is_called_shared_is_one_value_for_every_lane_that_meets_there() {
        // The first program goes on with an outer loop from inside an inner one
        // the lanes leave in different rounds: rare, and easy to overlook.
        let mut dice = Dice(0x11d63204);
        let (mut programs, mut held, mut parted) = (0, 0, 0);
        for k in 0..5_000 {
            let m = random(&mut dice, k % 2 == 1);
            let (Some(walk), Some(shared)) = (m.walk(), m.shared()) else {
                continue;
            };
            programs += 1;
            let lanes: Vec<Trace> = (0..6).map(|lane| trace(&m, &walk, lane)).collect();
            for (k, lane) in lanes.iter().enumerate() {
                for (place, x) in lane {
                    let differs = match place.0 {
                        Ok(i) => shared.differs[i as usize],
                        Err(b) => shared.parts[b],
                    };
                    for y in lanes[k + 1..].iter().filter_map(|other| other.get(place)) {
                        assert!(
                            differs || x == y,
                            "{place:?} is {x} and {y}: {:?} {:?}",
                            m.blocks,
                            m.insts
                        );
                        held += usize::from(!differs && place.0.is_err());
                        parted += usize::from(x != y && place.0.is_err());
                    }
                }
            }
        }
        // Both answers were given, often.
        assert!(programs > 1_000, "{programs}");
        assert!(held > 2_000 && parted > 2_000, "{held} {parted}");
    }

    /// A loop the wave leaves together by its header after three rounds, and
    /// a lane by itself before that: the round is one for the lanes still in
    /// it, and none of theirs once they are out, nor is the way they came.
    #[test]
    fn lanes_that_left_a_loop_in_different_rounds_share_nothing_of_it() {
        let mut m = Module::default();
        let i32t = m.int(32);
        let ty = m.func_ty(i32t, vec![i32t]);
        let name = "dx.op.threadIdInGroup.i32";
        let lane = m.function(name, ty, Some(Attr::ReadNone), false);
        let [start, header, body, early, end] = [(); 5].map(|()| m.new_block());
        let (zero, one, three) = (m.i32(0), m.i32(1), m.i32(3));
        let own = m.call(start, lane, vec![zero]);
        m.terminate(start, Term::Br(header));
        let round = m.phi(header, i32t);
        let over = m.cmp(header, pred::EQ, round, three);
        m.terminate(header, Term::CondBr(over, end, body));
        let next = m.bin(body, Bin::Add, round, one);
        let mine = m.cmp(body, pred::EQ, round, own);
        m.terminate(body, Term::CondBr(mine, early, header));
        m.set_phi(round, vec![(zero, start), (next, body)]);
        m.terminate(early, Term::Br(end));
        let way = m.phi(end, i32t);
        m.set_phi(way, vec![(zero, header), (one, early)]);
        let after = m.bin(end, Bin::Add, round, one);
        m.terminate(end, Term::Ret);

        let shared = m.shared().unwrap();
        let differs = |v: V| matches!(v, V::Inst(i) if shared.differs[i as usize]);
        assert!(!differs(round) && !differs(next) && !differs(over));
        assert!(differs(mine) && differs(after) && differs(way));
        assert_eq!(shared.parts, [false, false, true, false, false]);
    }

    /// `n` branches in a row, each on a first-lane read's value but for the
    /// first, which is on the lane's own; after the pass, how many branches
    /// are on a first-lane read itself.
    fn pinned(n: usize) -> usize {
        let mut m = Module::default();
        let i32t = m.int(32);
        let ty = m.func_ty(i32t, vec![i32t]);
        let lane = m.function("dx.op.threadIdInGroup.i32", ty, Some(Attr::ReadNone), false);
        let first = m.function(
            "dx.op.waveReadLaneFirst.i32",
            ty,
            Some(Attr::NoUnwind),
            false,
        );
        let mut b = m.new_block();
        let zero = m.i32(0);
        let own = m.call(b, lane, vec![zero]);
        let one = m.call(b, first, vec![own]);
        for k in 0..=n {
            let (side, next) = (m.new_block(), m.new_block());
            let against = m.i32(k as u32);
            let c = m.cmp(b, pred::EQ, if k == 0 { own } else { one }, against);
            m.terminate(b, Term::CondBr(c, side, next));
            m.terminate(side, Term::Br(next));
            b = next;
        }
        m.terminate(b, Term::Ret);
        m.optimise(super::super::opt::BRANCHES);
        m.blocks
            .iter()
            .filter(
                |blk| matches!(blk.term, Some(Term::CondBr(V::Inst(c), ..)) if m.own(c).is_none()),
            )
            .count()
    }

    #[test]
    fn branches_on_a_first_lane_read_are_pinned_where_a_program_is_made_of_them() {
        assert_eq!(pinned(MANY), MANY);
        assert_eq!(pinned(MANY - 1), 0);
    }
}
