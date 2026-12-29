//! The console's rules for zeros in fewer operations, on hosts whose maximum and minimum
//! order -0 below +0 themselves ([`super::opt::ZEROS`], [`Module::ordered_zeros`]).

use super::opt::map_operands;
use super::{Attr, Bin, Cast, Module, Op, Ty, V, for_each_operand, pred};

impl Module {
    /// Rewrites, over the whole module:
    ///
    /// - The console's maximum or minimum (`Lower::max_min`, `Lower::max_min_half`): FMax or
    ///   FMin, and of two zeros the one their signs give, put together from the bits. DXIL
    ///   lets FMax give either zero; AMD's `v_max_f32`, `v_min_f32` and their 16-bit forms
    ///   are the console's own (RDNA 2, 3 and 4 ISA: "+0 > -0 is true in this comparison"),
    ///   so the bare operation is the result. Not with a zero for a constant: a compiler
    ///   that knows the other operand for a positive one could drop the maximum, -0 being
    ///   as good to it ([`Module::plain_zero`] has an exact form of the common one).
    /// - The legacy product (`Lower::legacy_mul`) whose two tests for a zero nothing else
    ///   reads: one test of the lesser magnitude. That one is a zero where either is, the
    ///   other being a NaN or not (FMin gives the operand that is no NaN), and a NaN where
    ///   both are. As many vector operations, but no mask put together by the scalar unit,
    ///   which has to wait for both comparisons.
    ///
    /// The instructions left without a reader are for [`super::opt::DEAD`].
    pub(super) fn ordered_zeros(&mut self) {
        let mut readers = vec![0u32; self.insts.len()];
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(x) = v {
                        readers[x as usize] += 1;
                    }
                });
            }
            if let Some(super::Term::CondBr(V::Inst(c), ..)) = blk.term {
                readers[c as usize] += 1;
            }
        }
        let zero = self.f32(0);
        for b in 0..self.blocks.len() {
            let body = std::mem::take(&mut self.blocks[b].body);
            for i in body {
                if let Some(op) = self.bare_max_min(i) {
                    self.insts[i as usize].op = op;
                } else if let Some([x, y]) = self.lone_product(i, &readers) {
                    let test = self.lesser_is_zero(b, x, y, zero);
                    let Op::Select(old, ..) = self.insts[i as usize].op else {
                        unreachable!()
                    };
                    map_operands(&mut self.insts[i as usize].op, |v| {
                        if v == old { test } else { v }
                    });
                }
                self.blocks[b].body.push(i);
            }
        }
    }

    fn op_of(&self, v: V) -> Option<&Op> {
        match v {
            V::Inst(i) => Some(&self.insts[i as usize].op),
            _ => None,
        }
    }

    /// The bits of the 32- or 16-bit float constant `v`.
    fn float_bits(&self, v: V) -> Option<u32> {
        let V::Const(i) = v else { return None };
        match self.consts[i as usize].1 {
            super::Const::Float(bits) => Some(bits),
            super::Const::Half(bits) => Some(bits.into()),
            _ => None,
        }
    }

    /// The FMax or FMin select `i` comes to where the host orders zeros.
    fn bare_max_min(&self, i: u32) -> Option<Op> {
        let &Op::Select(test, signed, r) = &self.insts[i as usize].op else {
            return None;
        };
        let bare = self.op_of(r)?;
        let Op::Call(f, args) = bare else {
            return None;
        };
        let magnitude = match self.funcs[*f as usize].name.as_str() {
            "dx.op.binary.f32" => 0x7FFF_FFFF,
            "dx.op.binary.f16" => 0x7FFF,
            _ => return None,
        };
        let (_, code) = self.int_k(args[0])?;
        let of_signs = match code {
            35 => Bin::And,
            36 => Bin::Or,
            _ => return None,
        };
        let (a, b) = (args[1], args[2]);
        let known = |v: V| self.float_bits(v).map(|k| k & magnitude);
        if known(a) == Some(0) || known(b) == Some(0) {
            return None;
        }
        // The test: no bit of a magnitude in either.
        let &Op::Cmp(pred::EQ, either, none) = self.op_of(test)? else {
            return None;
        };
        let &Op::Bin(Bin::And, l, m) = self.op_of(either)? else {
            return None;
        };
        let (l, m) = if self.int_k(l).is_some() {
            (m, l)
        } else {
            (l, m)
        };
        if self.int_k(none)?.1 != 0 || self.int_k(m)?.1 & u64::from(magnitude) != magnitude.into() {
            return None;
        }
        let &Op::Cast(Cast::Bitcast, sign) = self.op_of(signed)? else {
            return None;
        };
        let pair = |v: V, want: Bin| match self.op_of(v) {
            Some(&Op::Bin(op, x, y)) if op == want => {
                self.bits_of(x, a) && self.bits_of(y, b) || self.bits_of(x, b) && self.bits_of(y, a)
            }
            _ => false,
        };
        (pair(l, Bin::Or) && pair(sign, of_signs)).then(|| bare.clone())
    }

    /// Whether the integer `bits` is the float `f`'s bits.
    fn bits_of(&self, bits: V, f: V) -> bool {
        if let (Some((_, k)), Some(x)) = (self.int_k(bits), self.float_bits(f)) {
            return k == u64::from(x);
        }
        let is = |of: V, from: V| matches!(self.op_of(of), Some(&Op::Cast(Cast::Bitcast, y)) if y == from);
        is(bits, f) || is(f, bits)
    }

    /// The factors of the legacy product select `i` is, if its tests are read by it alone.
    fn lone_product(&self, i: u32, readers: &[u32]) -> Option<[V; 2]> {
        let &Op::Select(either, zero, m) = &self.insts[i as usize].op else {
            return None;
        };
        let alone = |v: V| matches!(v, V::Inst(x) if readers.get(x as usize) == Some(&1));
        let (&Op::Bin(Bin::Or, l, r), &Op::Bin(Bin::Mul, a, b)) =
            (self.op_of(either)?, self.op_of(m)?)
        else {
            return None;
        };
        if self.f32_bits(zero) != Some(0) || ![either, l, r].into_iter().all(alone) {
            return None;
        }
        let tested = |v: V| match self.op_of(v) {
            Some(&Op::Cmp(pred::OEQ, x, z)) if z == zero => Some(x),
            _ => None,
        };
        let (x, y) = (tested(l)?, tested(r)?);
        ((x, y) == (a, b) || (y, x) == (a, b)).then_some([x, y])
    }

    /// `min(|x|, |y|) == 0`, at the end of block `b`.
    fn lesser_is_zero(&mut self, b: usize, x: V, y: V, zero: V) -> V {
        let (f32t, i32t, i1) = (self.float(), self.int(32), self.int(1));
        let call = |m: &mut Module, name: &str, code: u32, args: &[V]| {
            let mut params: Vec<Ty> = vec![i32t];
            params.extend(args.iter().map(|_| f32t));
            let ty = m.func_ty(f32t, params);
            let V::Func(f) = m.function(name, ty, Some(Attr::ReadNone), false) else {
                unreachable!()
            };
            let mut all = vec![m.i32(code)];
            all.extend(args);
            m.push(b, f32t, Op::Call(f, all))
        };
        let [x, y] = [x, y].map(|v| call(self, "dx.op.unary.f32", 6, &[v]));
        let least = call(self, "dx.op.binary.f32", 36, &[x, y]);
        self.push(b, i1, Op::Cmp(pred::OEQ, least, zero))
    }
}

#[cfg(test)]
mod tests {
    use super::super::Term;
    use super::super::opt::{ALL, ZEROS};
    use super::*;

    /// What is left of a program that stores what `make` makes of two inputs, by kind:
    /// calls of FMax and FMin, other calls that are no input or output, comparisons,
    /// selects, bit operations.
    fn left(passes: u32, make: impl Fn(&mut Module, [V; 2]) -> V) -> [usize; 5] {
        let mut m = Module::default();
        let b = m.new_block();
        let (f32t, i32t, void) = (m.float(), m.int(32), m.void());
        let ty = m.func_ty(f32t, vec![i32t]);
        let input = m.function("input", ty, None, false);
        let inputs = [0, 1].map(|k| {
            let k = m.i32(k);
            m.call(b, input, vec![k])
        });
        let r = make(&mut m, inputs);
        let ty = m.func_ty(void, vec![f32t]);
        let output = m.function("output", ty, None, false);
        m.call(b, output, vec![r]);
        m.terminate(b, Term::Ret);
        m.optimise(passes);
        let mut n = [0; 5];
        for &i in &m.blocks[b].body {
            match &m.insts[i as usize].op {
                Op::Call(f, _) => match m.funcs[*f as usize].name.as_str() {
                    "dx.op.binary.f32" => n[0] += 1,
                    "input" | "output" => {}
                    _ => n[1] += 1,
                },
                Op::Cmp(..) => n[2] += 1,
                Op::Select(..) => n[3] += 1,
                Op::Bin(Bin::And | Bin::Or, ..) => n[4] += 1,
                _ => {}
            }
        }
        n
    }

    /// `Lower::max_min`, the signs put together by `sign`.
    fn max_min(m: &mut Module, code: u32, sign: Bin, [x, y]: [V; 2]) -> V {
        let (f32t, i32t) = (m.float(), m.int(32));
        let ty = m.func_ty(f32t, vec![i32t, f32t, f32t]);
        let f = m.function("dx.op.binary.f32", ty, Some(Attr::ReadNone), false);
        let code = m.i32(code);
        let r = m.call(0, f, vec![code, x, y]);
        let [ix, iy] = [x, y].map(|v| m.cast(0, Cast::Bitcast, v, i32t));
        let (magnitude, none) = (m.i32(0x7FFF_FFFF), m.i32(0));
        let either = m.bin(0, Bin::Or, ix, iy);
        let either = m.bin(0, Bin::And, either, magnitude);
        let zeros = m.cmp(0, pred::EQ, either, none);
        let signs = m.bin(0, sign, ix, iy);
        let signed = m.cast(0, Cast::Bitcast, signs, f32t);
        m.select(0, zeros, signed, r)
    }

    #[test]
    fn a_maximum_is_the_hosts_own_unless_a_zero_is_known() {
        for (code, sign, other) in [(35, Bin::And, Bin::Or), (36, Bin::Or, Bin::And)] {
            assert_eq!(left(ALL, |m, x| max_min(m, code, sign, x)), [1, 0, 0, 0, 0]);
            let general = left(ALL & !ZEROS, |m, x| max_min(m, code, sign, x));
            assert_eq!(general[..4], [1, 0, 1, 1]);
            // Another rule for the zeros than the host's.
            let wrong = left(ALL, |m, x| max_min(m, code, other, x));
            assert_eq!(wrong[3], 1);
            let by = |k: u32| {
                left(ALL, |m, [x, _]| {
                    let k = m.f32(k);
                    max_min(m, code, sign, [x, k])
                })
            };
            assert_eq!(by(0x3F80_0000), [1, 0, 0, 0, 0]);
            for zero in [0, 1 << 31] {
                assert_eq!(by(zero)[3], 1, "the maximum or minimum with {zero:#x}");
            }
        }
    }

    /// `Lower::legacy_mul`.
    fn product(m: &mut Module, [x, y]: [V; 2]) -> V {
        let zero = m.f32(0);
        let p = m.bin(0, Bin::Mul, x, y);
        let [xz, yz] = [x, y].map(|v| m.cmp(0, pred::OEQ, v, zero));
        let either = m.bin(0, Bin::Or, xz, yz);
        m.select(0, either, zero, p)
    }

    #[test]
    fn a_product_has_one_test_where_nothing_shares_the_two() {
        assert_eq!(left(ALL, product), [1, 2, 1, 1, 0]);
        assert_eq!(left(ALL & !ZEROS, product), [0, 0, 2, 1, 1]);
        // x * y and x * (x * y): the test of x is made once for both.
        let two = |m: &mut Module, [x, y]: [V; 2]| {
            let p = product(m, [x, y]);
            product(m, [x, p])
        };
        assert_eq!(left(ALL, two), [0, 0, 3, 2, 2]);
    }
}
