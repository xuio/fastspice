//! Device lane framework (D34): one generic kernel per device kind, run at
//! width 1 by T0 and at the kind's T1 width by T1, so T0 ≡ T1 holds by construction. The
//! README of this crate ("Lane framework") has the API table, the rules, the porting pattern and
//! the measurements; the pieces:
//!
//! - [`Lanes`] (from `fs_libm::lanes`): the vector type with lane-wise IEEE operations, masks,
//!   selects, the central fma and fs-libm functions per lane. [`S1`] = one lane (`f64`), [`W2`]
//!   = two lanes (NEON on AArch64, a portable pair elsewhere), [`Wide`] the T1 width.
//! - [`Chunk`]: up to `L::N` lanes (instances of a group) evaluated together; [`chunks`] cuts a
//!   list of active lanes (after the exact-skip test) into chunks, padding the last one with
//!   copies of its last lane (computed, never committed). [`Chunk::refs`] gives the chunk's
//!   per-lane records, [`Chunk::get`] gathers anything else (terminal voltages, states),
//!   [`Chunk::at`] loads per-position scratch.
//! - [`lane_table!`]: per-instance constants as a plain struct per instance and a chunk view
//!   whose accessors gather a field where it is used.
//! - [`region`]: an expensive divergent region computed only if some lane of the chunk is in it;
//!   [`bucket`] collects the positions of a region over the whole list instead, so that [`map`]
//!   evaluates it in full vectors (better when lanes of a chunk often disagree, e.g. the
//!   diode's depletion power).
//! - Per-position scratch arrays (values of the active lanes in list order, padded with
//!   [`pad`]): compute the scalar per-lane parts (limiting) over the whole list first, then the
//!   vector parts per chunk.
//! - [`integrate`]: [`crate::api::integrate`] per lane (same operations).
//! - [`Skip`]: the exact-skip record (inputs of the last evaluation per lane).
//!
//! Rules (bit identity across widths and with the scalar spec): write each expression in the
//! scalar spec's operation order (`a += b` is `a = a + b`); a branch on a lane value becomes a
//! select of both arms (`L::sel`), never a reordering; branches on step- or group-uniform values
//! (method, order, phase) stay branches; limiting and other branchy per-lane logic stays scalar
//! per lane; commit the lanes of a chunk in lane order (states, then the finiteness test, then
//! cells and decisions), exactly as the width-1 path does. Reductions (status counts) run over
//! lanes in lane order after the chunks.

pub use fs_libm::lanes::{Lanes, S1, W2};

use crate::api::StepCx;
use fs_ir::Method;

/// The T1 width.
pub type Wide = W2;

/// The most lanes any width has (AVX2 later: 4).
pub const MAX_N: usize = fs_libm::lanes::MAX_LANES;

/// Up to `L::N` lanes of a group evaluated together. `idx[k]` is the lane (instance position in
/// the group) of vector lane `k`; vector lanes `n..L::N` repeat the last valid lane.
#[derive(Clone, Copy, Debug)]
pub struct Chunk {
    pub idx: [usize; MAX_N],
    /// Valid lanes (1..=L::N).
    pub n: usize,
    /// `idx[k] = idx[0] + k` for every vector lane (and the table has them): tables load with
    /// one vector load.
    pub contig: bool,
    /// Position of vector lane 0 in the lane list the chunk was cut from (vector lane `k` is
    /// position `j0 + k`): per-position scratch arrays load with [`Chunk::at`].
    pub j0: usize,
}

impl Chunk {
    /// The chunk of lane `i` alone (every vector lane is `i`).
    #[inline(always)]
    pub fn one(i: usize) -> Chunk {
        Chunk {
            idx: [i; MAX_N],
            n: 1,
            contig: false,
            j0: 0,
        }
    }

    /// `f(&v[idx[k]])` for every vector lane `k < L::N` (one bounds check per lane): the
    /// chunk's per-lane records, e.g. a lane struct or the constants embedded in it.
    #[inline(always)]
    pub fn refs<'a, L: Lanes, T, U>(
        &self,
        v: &'a [T],
        f: impl Fn(&'a T) -> &'a U,
    ) -> [&'a U; MAX_N] {
        let r0 = f(&v[self.idx[0]]);
        let mut r = [r0; MAX_N];
        for (k, x) in r.iter_mut().enumerate().take(L::N).skip(1) {
            *x = f(&v[self.idx[k]]);
        }
        r
    }

    /// The per-position scratch array `a` (length >= list length + [`MAX_N`], padded with
    /// [`pad`]): lane `k` = `a[j0 + k]`, one vector load.
    #[inline(always)]
    pub fn at<L: Lanes>(&self, a: &[f64]) -> L::F {
        L::load(&a[self.j0..self.j0 + L::N])
    }

    /// Lane `k` = `f(idx[k])`.
    #[inline(always)]
    pub fn get<L: Lanes>(&self, f: impl Fn(usize) -> f64) -> L::F {
        L::from_fn(|k| f(self.idx[k]))
    }

    /// The per-lane column `t` (SoA): lane `k` = `t[idx[k]]`.
    #[inline(always)]
    pub fn tab<L: Lanes>(&self, t: &[f64]) -> L::F {
        if self.contig {
            let i = self.idx[0];
            L::load(&t[i..i + L::N])
        } else {
            L::from_fn(|k| t[self.idx[k]])
        }
    }

    /// A per-lane boolean column as a mask.
    #[inline(always)]
    pub fn mask<L: Lanes>(&self, t: &[bool]) -> L::M {
        L::mfrom_fn(|k| t[self.idx[k]])
    }

    /// The valid lanes in order: (vector lane, group lane).
    #[inline(always)]
    pub fn lanes(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        (0..self.n).map(|k| (k, self.idx[k]))
    }
}

/// The chunks of the lane list `act` for width `L` (in order; the last one padded).
#[inline]
pub fn chunks<L: Lanes>(act: &[u32]) -> impl Iterator<Item = Chunk> + '_ {
    act.chunks(L::N).enumerate().map(|(q, c)| {
        let mut idx = [c[c.len() - 1] as usize; MAX_N];
        for (k, &i) in c.iter().enumerate() {
            idx[k] = i as usize;
        }
        let contig = c.len() == L::N && (1..L::N).all(|k| idx[k] == idx[0] + k);
        Chunk {
            idx,
            n: c.len(),
            contig,
            j0: q * L::N,
        }
    })
}

/// Pads a per-position scratch array after its `n` valid entries with copies of the last one
/// (`n > 0`), so that whole vectors over it (the last chunk, [`map`]) see realistic values.
#[inline(always)]
pub fn pad(a: &mut [f64], n: usize) {
    let v = a[n - 1];
    a[n..n + MAX_N].fill(v);
}

/// `out[j] = f(x[j])` for `j < n` in whole vectors of width `L` (both arrays padded: entries up
/// to the next multiple of `L::N` are computed too). For a function over a compacted list of
/// positions (a [`bucket`]), e.g. `|v| L::exp(v)`.
#[inline(always)]
pub fn map<L: Lanes>(n: usize, out: &mut [f64], x: &[f64], f: impl Fn(L::F) -> L::F) {
    let mut j = 0;
    while j < n {
        L::store(f(L::load(&x[j..j + L::N])), &mut out[j..j + L::N]);
        j += L::N;
    }
}

/// An expensive divergent region: `arm()` if some lane of `m` is in the region, else `none()`
/// (whose lanes are then never selected; it should be cheap, e.g. zeros).
#[inline(always)]
pub fn region<L: Lanes, T>(m: L::M, arm: impl FnOnce() -> T, none: impl FnOnce() -> T) -> T {
    if L::any(m) { arm() } else { none() }
}

/// The positions `j < n` with `pred(j)`, written to `out` (sized at S1, at least `n`); returns
/// their count `m` (`out[m..n]` is overwritten with unspecified positions).
/// For regions few lanes take: evaluate them over the bucket in chunks, scatter back by
/// position.
#[inline]
pub fn bucket(n: usize, pred: impl Fn(usize) -> bool, out: &mut [u32]) -> usize {
    // branch-free compaction: every position is written, the count advances on `pred`
    // (`m <= j < n <= out.len()`)
    let mut m = 0;
    for j in 0..n {
        out[m] = j as u32;
        m += usize::from(pred(j));
    }
    m
}

/// [`crate::api::integrate`] per lane: `q0` the charge at this iterate, `hq[k]` = `hist[k][q]`,
/// `hi0` = `hist[0][i]`. Returns (geq, i0) with `geq = ag0 * cap`; the caller stores `i0` in
/// the state `i` (the scalar function's `ceq` is `i0 - ag0 * q0`). Same operations as the
/// scalar function for every method and order.
#[inline(always)]
pub fn integrate<L: Lanes>(
    cx: &StepCx,
    q0: L::F,
    hq: [L::F; 3],
    hi0: L::F,
    cap: L::F,
) -> (L::F, L::F) {
    let ag = &cx.ag;
    let i0 = match (cx.method, cx.order) {
        (Method::Gear, ord) => {
            let mut acc = L::splat(0.0);
            for k in (1..=ord as usize).rev() {
                acc = acc + L::splat(ag[k]) * hq[k - 1];
            }
            acc + L::splat(ag[0]) * q0
        }
        (_, 1) => L::splat(ag[0]) * q0 + L::splat(ag[1]) * hq[0],
        _ => -hi0 * L::splat(ag[1]) + L::splat(ag[0]) * (q0 - hq[0]),
    };
    (L::splat(ag[0]) * cap, i0)
}

/// Rounding error of a charge current from [`integrate`]: a few ulps of the charge `q0`, and
/// of the capacitance `geq / ag0` at 1 V (a depletion charge near 0 V is a difference of such
/// terms), over the step. It grows as the step falls, so a convergence test of a current that
/// contains it must allow it: a shorter step after a failure only makes it larger.
#[inline(always)]
pub fn charge_noise<L: Lanes>(cx: &StepCx, q0: L::F, geq: L::F) -> L::F {
    L::splat(8.0 * f64::EPSILON) * (L::abs(L::splat(cx.ag[0]) * q0) + L::abs(geq))
}

/// True if every value is finite, as a branch-free fold (no early exit): a fixed-length slice
/// becomes straight-line (vector) code instead of a compare-and-branch per value. The same verdict
/// as `v.iter().all(|x| x.is_finite())` (MOS1 adders_l1 -2.3 % cycles).
#[inline(always)]
pub fn all_finite(v: &[f64]) -> bool {
    !v.iter().fold(false, |bad, x| bad | !x.is_finite())
}

/// `a == b` without a branch per word (the XOR of every word ORed together): a skip test
/// with one data-dependent branch per lane, at most.
#[inline(always)]
pub fn same_bits<const K: usize>(a: &[u64; K], b: &[u64; K]) -> bool {
    let mut d = 0u64;
    for k in 0..K {
        d |= a[k] ^ b[k];
    }
    d == 0
}

/// Exact-skip record of `K` input words per lane: the bits of every input the
/// evaluation reads, recorded at its last evaluation.
pub struct Skip<const K: usize> {
    last: Vec<[u64; K]>,
    have: Vec<bool>,
}

impl<const K: usize> Skip<K> {
    pub fn new(n: usize) -> Self {
        Skip {
            last: vec![[0; K]; n],
            have: vec![false; n],
        }
    }
    /// True if lane `i` may reuse its last evaluation (`ok`: the group's step key allows reuse
    /// at all); otherwise records `inputs` as the lane's new record and returns false.
    #[inline(always)]
    pub fn hit(&mut self, i: usize, inputs: [u64; K], ok: bool) -> bool {
        if ok && self.have[i] && self.last[i] == inputs {
            return true;
        }
        self.last[i] = inputs;
        self.have[i] = true;
        false
    }
    /// [`Skip::hit`] without data-dependent branches, keeping the new record only if `keep`
    /// (a hit keeps it; the same states as `hit` then `forget` when `!keep`).
    #[inline(always)]
    pub fn test(&mut self, i: usize, inputs: [u64; K], ok: bool, keep: bool) -> bool {
        let h = ok & self.have[i] & same_bits(&self.last[i], &inputs);
        // on a hit the record already holds `inputs`: the store writes the same bits
        self.last[i] = inputs;
        self.have[i] = h | keep;
        h
    }
    /// Forget lane `i`'s record (its evaluation did not complete).
    #[inline]
    pub fn forget(&mut self, i: usize) {
        self.have[i] = false;
    }
    /// Forget every record.
    pub fn clear(&mut self) {
        self.have.fill(false);
    }
}

/// Per-instance `f64` constants: a plain struct per instance (kept in a `Vec`, AoS) and a
/// chunk's view of it whose accessors return the field for every vector lane:
///
/// ```ignore
/// lane_table! { pub struct DiodeK / DiodeKL { csat, vte, vcrit } }
/// let tab: Vec<DiodeK> = ...;                         // one entry per lane of the group
/// let r = DiodeKL::<W2>::new(&tab, &chunk);
/// let x = r.csat() * e;                               // <W2 as Lanes>::F
/// ```
///
/// A field is gathered where it is used (a region that no lane takes loads nothing); the
/// bounds checks are per lane, not per field.
#[macro_export]
macro_rules! lane_table {
    ($(#[$m:meta])* $vis:vis struct $one:ident / $view:ident { $($f:ident),* $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default, PartialEq)]
        $vis struct $one {
            $(pub $f: f64,)*
        }
        /// One chunk's view of the constants (see [`lane_table!`]).
        #[derive(Clone, Copy)]
        $vis struct $view<'a, L: $crate::lanes::Lanes> {
            rows: [&'a $one; $crate::lanes::MAX_N],
            _l: ::core::marker::PhantomData<L>,
        }
        #[allow(dead_code)]
        impl<'a, L: $crate::lanes::Lanes> $view<'a, L> {
            /// The chunk's rows of `tab` (one entry per lane of the group).
            #[inline(always)]
            pub fn new(tab: &'a [$one], c: &$crate::lanes::Chunk) -> Self {
                Self::of(c.refs::<L, _, _>(tab, |r| r))
            }
            /// The view of one row per vector lane (e.g. from [`Chunk::refs`] over a lane
            /// struct that embeds the constants).
            ///
            /// [`Chunk::refs`]: $crate::lanes::Chunk::refs
            #[inline(always)]
            pub fn of(rows: [&'a $one; $crate::lanes::MAX_N]) -> Self {
                $view { rows, _l: ::core::marker::PhantomData }
            }
            $(
                #[inline(always)]
                pub fn $f(&self) -> L::F {
                    L::from_fn(|k| self.rows[k].$f)
                }
            )*
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::States;

    fn cx(method: Method, order: u32) -> StepCx {
        let mut ag = [0.0; 7];
        ag[0] = 2.5e8;
        ag[1] = if method == Method::Gear { -3.3e8 } else { 1.0 };
        ag[2] = 0.8e8;
        StepCx {
            run: crate::testkit::default_run(),
            t: 1e-6,
            h: 1e-8,
            order,
            method,
            ag,
            delta_old: [1e-8; 7],
            minbreak: 1e-12,
            src_fact: 1.0,
            src_lt: false,
        }
    }

    #[test]
    fn integrate_equals_the_scalar_function() {
        let h: [Vec<f64>; 3] = [
            vec![0.0, 1.3e-12, 7.0e-6],
            vec![0.0, 1.1e-12, 6.5e-6],
            vec![0.0, 0.9e-12, 6.0e-6],
        ];
        for (m, o) in [
            (Method::Trap, 1),
            (Method::Trap, 2),
            (Method::Gear, 1),
            (Method::Gear, 2),
        ] {
            let c = cx(m, o);
            let mut s0 = vec![0.0, 1.7e-12, 0.0];
            let mut st = States {
                s0: &mut s0,
                hist: [&h[0], &h[1], &h[2]],
            };
            let (geq, ceq) = crate::api::integrate(&c, &mut st, 1, 2, 3.0e-12);
            let i0s = st.s0[2];
            let ch = Chunk::one(0);
            let g = |v: &Vec<f64>, k: usize| ch.get::<W2>(|_| v[k]);
            let (lg, li) = integrate::<W2>(
                &c,
                W2::splat(1.7e-12),
                [g(&h[0], 1), g(&h[1], 1), g(&h[2], 1)],
                g(&h[0], 2),
                W2::splat(3.0e-12),
            );
            for k in 0..2 {
                assert_eq!(W2::get(lg, k).to_bits(), geq.to_bits());
                assert_eq!(W2::get(li, k).to_bits(), i0s.to_bits());
                assert_eq!(
                    (W2::get(li, k) - 2.5e8 * 1.7e-12).to_bits(),
                    ceq.to_bits(),
                    "{m:?} {o}"
                );
            }
        }
    }

    #[test]
    fn chunks_pad_and_detect_contiguity() {
        let act = [0u32, 1, 2, 5, 7];
        let c: Vec<Chunk> = chunks::<W2>(&act).collect();
        assert_eq!(c.len(), 3);
        assert!(c[0].contig && c[0].n == 2 && c[0].idx[..2] == [0, 1]);
        assert!(!c[1].contig && c[1].idx[..2] == [2, 5]);
        assert!(c[2].n == 1 && c[2].idx[..2] == [7, 7] && !c[2].contig);
        let one: Vec<Chunk> = chunks::<S1>(&act).collect();
        assert_eq!(one.len(), 5);
        assert!(one.iter().all(|c| c.n == 1 && c.contig));
        let t = [10.0, 11.0, 12.0];
        assert_eq!(W2::get(Chunk::one(2).tab::<W2>(&t), 1), 12.0);
        let mut out = [0u32; 5];
        assert_eq!(bucket(5, |j| act[j] % 2 == 1, &mut out), 3);
        assert_eq!(out[..3], [1, 3, 4]);
    }
}
