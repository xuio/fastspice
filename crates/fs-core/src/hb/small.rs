//! Small signals on top of a finished `.hb` solution (the base of mixer mode, conversion gain,
//! noise with conversion, stability): the circuit linearised along the large signal.
//!
//! A small signal at the offset frequency `fs` answers at every sideband `fs + f_k`, `k` over the
//! index vectors of the set AND their negatives. With the spectra `G_k`, `C_k` of the devices'
//! conductances and capacitances along the large signal and `w_k = 2 pi (fs + f_k)`:
//! `(G + jw_k C + Y(w_k)) X_k + E_R sum_m (G_(k-m) + jw_k C_(k-m)) E_N^T X_m = B_k`
//! (Okumura, Tanimoto, Itakura, Sugawara, "Numerical noise analysis for nonlinear circuits with a
//! periodic large signal excitation ...", IEEE Trans. CAD 12(5), 1993, for one tone). Eliminated
//! as the large signal is (`solve.rs`): with the mean stamps in `A_k` and `Z_k = E_N^T A_k^-1 E_R`
//! `V_k + Z_k T [(g(t) - Gm) + d/dt (c(t) - Cm)] T^-1 V = E_N^T A_k^-1 B_k`.
//!
//! Phasors are complex amplitudes of `exp(j w_k t)`: the real signal is `Re(sum X_k exp(jw_k t))`
//! for real `fs`, so a sideband at a negative frequency is the conjugate of the line at its
//! absolute value.
//!
//! What does not depend on `fs` (spectra of `g`, `c`, the index differences, the right-hand sides
//! of the elimination) is made once per sweep; per offset each sideband's matrix is factored
//! once, and a dense factorisation of an earlier offset serves as the preconditioner while it
//! is good enough. The residual is always measured on the offset's own operator.
//!
//! The transposed system (noise: from every node and sideband to one output). With `D` for the
//! devices' small currents above, `A^T z + E_N D^T E_R^T z = e`; with `p = D^T E_R^T z`
//! `p + D^T Z^T p = D^T E_R^T A^-T e`: the transpose of the operator above, so the same dense
//! factorisation serves (as real 2 x 2 blocks its transpose is the conjugate one), and
//! `z = A^-T (e - E_N p)`.

use fs_lu::{C64, GcSys, MultiRhs, Scalar};

use super::dense::Lu;
use super::events::{Term, turn};
use super::fourier::mul;
use super::krylov::gmres;
use super::set::FreqSet;
use super::solve::{COARSE, MAX_DENSE, MAX_Z, add};
use super::{Hb, Spec};
use crate::ac::engine_err;
use crate::engine::{AcSys, Engine, IterOut};
use crate::sim::SimError;

/// GMRES: residual relative to the right-hand side; the worst one a dense factorisation of the
/// whole matrix may leave (rounding, a nearly singular circuit).
pub(super) const LINEAR: f64 = 1e-11;
pub(super) const LINEAR_WORST: f64 = 1e-8;
/// The same for a Newton step of the large signal: the next one removes the rest, and the end is
/// measured by the residual (inexact Newton methods: Dembo, Eisenstat, Steihaug, 1982).
const STEP: (f64, f64) = (1e-5, 1e-2);
/// Vectors: with the lowest sidebands dense, and with a factorisation of the whole matrix.
pub(super) const MAX_KRYLOV: usize = 200;
const MAX_REUSE: usize = 20;
/// ... with terms: they are solved apart if this is not enough (a term costs a solution itself, but
/// of an operator that needs few steps).
const WITH_TERMS: usize = 50;
/// Up to this many real equations the whole matrix is factored at once.
pub(super) const WHOLE: usize = 1200;
/// Unknowns times rows times sidebands kept from the elimination (64 MB); above, each sideband is
/// factored a second time for the unknowns outside the nonlinear part.
const KEEP: usize = 1 << 22;
/// Terms at most for [`Low`].
const MAX_LOW: usize = 512;
/// Values of the spectra of g and of c each (2 GB in all): more than that is refused.
const MAX_SPECTRA: usize = 1 << 26;

/// The finished large-signal solution.
pub(super) struct HbPoint {
    /// Nonlinear unknowns `[n][line]` and every unknown `[line][unknown]` (0 = ground), peak
    /// phasors.
    pub v: Spec,
    pub full: Vec<Vec<C64>>,
    /// `dI/dV` and `dQ/dV` along the large signal, `[entry][sample]` on the grid of the set
    /// (first tone slowest), and their mean values per entry.
    pub g: Vec<Vec<f64>>,
    pub c: Vec<Vec<f64>>,
    pub mean: Vec<(f64, f64)>,
}

/// One sideband: `f = fs + shift`.
#[derive(Clone, Debug)]
pub(super) struct Sideband {
    /// On the internal axes of the set: the same vector is the same frequency.
    pub k: Vec<i32>,
    /// Its first name over the deck's tones.
    pub name: Vec<i32>,
    pub line: usize,
    pub shift: f64,
    /// Position of `k` and of `-k` on the grid.
    pub pos: usize,
    pub opposite: usize,
}

/// A dense factorisation over some sidebands.
pub(super) struct Factor {
    idx: Vec<usize>,
    lu: Lu,
    low: Option<Low>,
}

/// The terms of [`Small::consider`] in a factorisation of some sidebands. They reach every sideband,
/// but their rank is the number of events: `(M + U V')^-1 = M^-1 - M^-1 U (1 + V' M^-1 U)^-1 V' M^-1`
/// (Woodbury 1950; Golub and Van Loan, "Matrix Computations", ch. 2.1.4).
struct Low {
    /// `M^-1 U` per term, over all sidebands, as real and imaginary parts.
    w: Vec<Vec<f64>>,
    /// `1 + V' M^-1 U`.
    k: Lu,
}

/// [`Low`] with the whole operator without the terms as `M`, at the offset `fs`: where the terms
/// are what stops GMRES.
struct Split {
    fs: f64,
    low: Low,
    /// Some sidebands of `M`.
    fa: Factor,
}

/// What every term reads of `v[2 * (side * |N| + n)]`.
fn read(terms: &[Phased], nn: usize, v: &[f64]) -> Vec<C64> {
    let at = |i: usize, n: usize| C64::new(v[2 * (i * nn + n)], v[2 * (i * nn + n) + 1]);
    terms.iter().map(|t| t.moved(at)).collect()
}

impl Low {
    /// From `M^-1 U`.
    fn new(terms: &[Phased], nn: usize, w: Vec<Vec<f64>>) -> Option<Low> {
        let m = 2 * w.len();
        let mut k = vec![0.0; m * m];
        for (q, w) in w.iter().enumerate() {
            for (t, z) in read(terms, nn, w).into_iter().enumerate() {
                let row = 2 * t * m + 2 * q;
                (k[row], k[row + 1]) = (z.re, -z.im);
                (k[row + m], k[row + m + 1]) = (z.im, z.re);
            }
        }
        (0..m).for_each(|d| k[d * m + d] += 1.0);
        let k = Lu::new(k, m).ok()?;
        Some(Low { w, k })
    }

    /// `v` divided by `M + U V'` (`turned`: by its transpose), `m` divides by `M`.
    fn divide(
        &self,
        (terms, nn): (&[Phased], usize),
        v: &mut [f64],
        turned: bool,
        m: &mut dyn FnMut(&mut [f64]),
    ) {
        if turned {
            // (as real 2 x 2 blocks the transpose is the conjugate one)
            let mut c: Vec<f64> = (self.w.iter())
                .flat_map(|w| {
                    let cross = (w.chunks_exact(2).zip(v.chunks_exact(2)))
                        .fold(0.0, |s, (w, v)| s + w[0] * v[1] - w[1] * v[0]);
                    [super::dense::dot(w, v), cross]
                })
                .collect();
            self.k.solve_t(&mut c);
            for (t, c) in terms.iter().zip(c.chunks_exact(2)) {
                for (i, e) in t.turn.iter().enumerate() {
                    let y = mul(C64::new(c[0], c[1]), conj(*e));
                    for &(n, m) in &t.by {
                        v[2 * (i * nn + n)] -= m * y.re;
                        v[2 * (i * nn + n) + 1] -= m * y.im;
                    }
                }
            }
            return m(v);
        }
        m(v);
        let mut c: Vec<f64> = (read(terms, nn, v).iter())
            .flat_map(|z| [z.re, z.im])
            .collect();
        self.k.solve(&mut c);
        for (w, c) in self.w.iter().zip(c.chunks_exact(2)) {
            for (v, w) in v.chunks_exact_mut(2).zip(w.chunks_exact(2)) {
                v[0] -= w[0] * c[0] - w[1] * c[1];
                v[1] -= w[0] * c[1] + w[1] * c[0];
            }
        }
    }
}

impl Factor {
    /// The same factorisation for sidebands that stand at `map` in another set.
    pub fn at(mut self, map: &[usize]) -> Factor {
        self.idx.iter_mut().for_each(|i| *i = map[*i]);
        self.low = None;
        self
    }

    /// The answer to `r` (`turned`: of the transposed system) with these sidebands solved and the
    /// others as they are; `nn` unknowns each.
    pub fn precondition(&self, nn: usize, turned: bool, r: &[f64], z: &mut [f64]) {
        z.copy_from_slice(r);
        self.block(nn, z, turned);
    }

    /// The dense block alone; the other sidebands have the mean stamps in them already.
    fn block(&self, nn: usize, v: &mut [f64], turned: bool) {
        let mut s: Vec<f64> = (self.idx.iter())
            .flat_map(|&i| v[2 * i * nn..2 * (i + 1) * nn].iter().copied())
            .collect();
        if turned {
            self.lu.solve_t(&mut s);
        } else {
            self.lu.solve(&mut s);
        }
        for (&i, s) in self.idx.iter().zip(s.chunks_exact(2 * nn)) {
            v[2 * i * nn..2 * (i + 1) * nn].copy_from_slice(s);
        }
    }
}

/// The circuit linearised along the large signal.
pub(super) struct Small<'a> {
    pub pt: &'a HbPoint,
    /// In the order of the set, `k` before `-k`; the first is `k = 0`.
    pub sides: Vec<Sideband>,
    /// Spectra of `g - Gm`, `c - Cm` at the differences of two sidebands, `[entry][place]`.
    fg: Vec<Vec<C64>>,
    fc: Vec<Vec<C64>>,
    /// The place of a grid position in `fg`, `fc`.
    place: Vec<u32>,
    /// `G + jwC` with the mean stamps, without frequency-dependent elements.
    gc: Option<GcSys>,
    /// One ampere into each row R.
    units: Vec<Vec<C64>>,
    /// The present dense factorisation.
    pub keep: Option<Factor>,
    /// The largest system factored as a whole when GMRES stalls.
    pub dense: usize,
    /// What the samples do not contain ([`Term`]), as a part of the operator.
    pub terms: Vec<Phased>,
    /// Those of [`Term::open`].
    open: Vec<bool>,
    /// GMRES stalled with them.
    split: Option<Split>,
    /// The relative residual at which GMRES ends, and the largest one that is taken.
    goal: (f64, f64),
}

/// A [`Term`] over the sidebands: with `S = sum_m exp(j 2 pi k_m theta) sum_n by_n V_m[n]` the
/// devices' currents at sideband `s` are more by `(g + j w_s c)[s][row] S`.
pub(super) struct Phased {
    rows: Vec<usize>,
    pub by: Vec<(usize, f64)>,
    /// `exp(j 2 pi k theta)` per sideband.
    pub turn: Vec<C64>,
    /// `[side * |rows| + q]`
    g: Vec<C64>,
    c: Vec<C64>,
}

impl Phased {
    /// The current of its row `q` at sideband `s`, per `S`.
    fn at(&self, s: usize, q: usize, w: f64) -> C64 {
        let k = s * self.rows.len() + q;
        let (g, c) = (self.g[k], self.c[k]);
        C64::new(g.re - w * c.im, g.im + w * c.re)
    }

    /// `S` for `v(side, n)`.
    pub fn moved(&self, v: impl Fn(usize, usize) -> C64) -> C64 {
        (self.turn.iter().enumerate()).fold(C64::ZERO, |sum, (i, e)| {
            let y = (self.by.iter()).fold(C64::ZERO, |s, &(n, m)| add(s, times(v(i, n), m)));
            add(sum, mul(y, *e))
        })
    }
}

/// The elimination at one offset.
pub(super) struct Offset {
    /// Signed frequency per sideband.
    f: Vec<f64>,
    /// `[side][n][r]`
    z: Vec<C64>,
    /// `A_0^-1 B` per right-hand side.
    x0: Vec<Vec<C64>>,
    /// `A_k^-1 E_R`: `[side][r]`, or empty.
    full: Vec<Vec<Vec<C64>>>,
}

pub(super) fn failed(why: String) -> SimError {
    SimError::OpFailed {
        reason: format!(".ac hb: {why}"),
    }
}

pub(super) fn w_of(f: f64) -> f64 {
    2.0 * std::f64::consts::PI * f
}

pub(super) fn conj(z: C64) -> C64 {
    C64::new(z.re, -z.im)
}

/// The grid positions of the differences of two index vectors of the set (up to twice the order
/// per tone): the number of each among them, and their list.
fn differences(set: &FreqSet) -> (Vec<u32>, Vec<usize>) {
    let mut at = vec![0usize];
    for (&n, &o) in set.grid.iter().zip(&set.reach) {
        // all of the axis where the grid is not finer than that
        let near: Vec<usize> = (0..n).filter(|&i| i.min(n - i) <= 2 * o as usize).collect();
        at = (at.iter())
            .flat_map(|p| near.iter().map(move |i| p * n + i))
            .collect();
    }
    let mut place = vec![u32::MAX; set.samples()];
    for (i, &p) in at.iter().enumerate() {
        place[p] = i as u32;
    }
    (place, at)
}

impl HbPoint {
    /// Linearise. `hb.sp` is the frequency set the point belongs to.
    pub fn small<'a, E: Engine>(&'a self, hb: &Hb<'_, E>) -> Result<Small<'a>, SimError> {
        let set = &hb.sp.set;
        let zero = vec![0; set.base.len()];
        let mut sides = Vec::with_capacity(2 * set.lines.len() - 1);
        for (i, l) in set.lines.iter().enumerate() {
            let minus = super::set::minus(&l.k);
            let first = l.names.first().cloned().unwrap_or_default();
            let back = super::set::minus(&first);
            for (k, name, shift) in [(l.k.clone(), first, l.f), (minus, back, -l.f)] {
                if i > 0 || sides.is_empty() {
                    sides.push(Sideband {
                        name,
                        line: i,
                        pos: set.pos(&k, &zero, 1),
                        opposite: set.pos(&zero, &k, -1),
                        k,
                        shift,
                    });
                }
            }
        }
        let (nn, nr) = (hb.nl.len(), hb.rows.len());
        if sides.len() * nn * nr > MAX_Z {
            return Err(failed(format!(
                "{nn} nonlinear unknowns with {} sidebands are too many; lower order= or maxorder=",
                sides.len()
            )));
        }
        let (place, used) = differences(set);
        if hb.entries.len() * used.len() > MAX_SPECTRA {
            return Err(failed(format!(
                "the spectra of {} matrix entries at {} frequencies are too many; lower order= or \
                 maxorder=",
                hb.entries.len(),
                used.len()
            )));
        }
        let spec = |y: &[Vec<f64>], m: &dyn Fn(usize) -> f64| -> Vec<Vec<C64>> {
            (y.iter().enumerate())
                .map(|(e, y)| {
                    let mut z: Vec<C64> = y.iter().map(|v| C64::new(v - m(e), 0.0)).collect();
                    hb.sp.ft.forward(&mut z);
                    used.iter().map(|&p| z[p]).collect()
                })
                .collect()
        };
        let gc = hb.freq.is_empty().then(|| {
            let (mut g, mut c) = (hb.g.clone(), hb.c.clone());
            for (e, m) in hb.entries.iter().zip(&self.mean) {
                g[e.slot] += m.0;
                c[e.slot] += m.1;
            }
            GcSys::new(g, c)
        });
        let units = (hb.rows.iter())
            .map(|&u| {
                let mut b = vec![C64::ZERO; hb.p.n];
                b[u - 1].re = 1.0;
                b
            })
            .collect();
        Ok(Small {
            pt: self,
            sides,
            fg: spec(&self.g, &|e| self.mean[e].0),
            fc: spec(&self.c, &|e| self.mean[e].1),
            place,
            gc,
            units,
            keep: None,
            dense: MAX_DENSE,
            terms: Vec::new(),
            open: Vec::new(),
            split: None,
            goal: (LINEAR, LINEAR_WORST),
        })
    }
}

impl Small<'_> {
    /// Take `terms` into the operator.
    ///
    /// Where voltages jump at the instant ([`super::events::Leap`]) the whole solution moves by
    /// `S`: its currents have the impulse `[y] S`, its voltages `[v] S`, and to this one the
    /// devices do not answer once more. With `d = [v]` the column at sideband `s` is
    /// `([y] - Ym d) e_s - sum_t (Y - Ym)_(s-t) d e_t`, `e_s = exp(-j 2 pi k_s theta)`, `Y` the
    /// spectra of the devices' slopes, those between the samples too.
    pub fn consider<E: Engine>(&mut self, hb: &Hb<'_, E>, terms: &[Term]) {
        let ns = self.sides.len();
        let turns: Vec<Vec<C64>> = (terms.iter())
            .map(|t| self.sides.iter().map(|s| turn(&s.k, &t.theta)).collect())
            .collect();
        let mut out = Vec::with_capacity(terms.len());
        for (t, e) in terms.iter().zip(&turns) {
            let mut rows: Vec<usize> = if t.leap.is_some() {
                (0..hb.rows.len()).collect()
            } else {
                t.rows.iter().map(|r| r.0).collect()
            };
            rows.sort_unstable();
            rows.dedup();
            let nr = rows.len();
            let zero = || vec![C64::ZERO; ns * nr];
            let mut y = [zero(), zero()];
            let mut put = |charge: bool, s: usize, r: usize, z: C64| {
                let q = rows.partition_point(|&x| x < r);
                let o = &mut y[usize::from(charge)][s * nr + q];
                *o = add(*o, z);
            };
            for (s, e) in e.iter().enumerate() {
                for &(r, m, charge) in &t.rows {
                    put(charge, s, r, times(conj(*e), m));
                }
            }
            if let Some(leap) = &t.leap {
                let mut d = vec![0.0; hb.nl.len()];
                leap.v.iter().for_each(|&(n, v)| d[n] = v);
                let set = &hb.sp.set;
                let list = || {
                    let own = hb.entries.iter().zip(&self.pt.mean).enumerate();
                    own.filter(|(_, (x, _))| d[x.n] != 0.0)
                };
                for (s, side) in self.sides.iter().enumerate() {
                    let own = conj(e[s]);
                    for (_, (x, &(g, c))) in list() {
                        put(false, s, x.r, times(own, -g * d[x.n]));
                        put(true, s, x.r, times(own, -c * d[x.n]));
                    }
                    for (other, e) in self.sides.iter().zip(e) {
                        let p = self.place[set.pos(&side.k, &other.k, -1)] as usize;
                        for (k, (x, _)) in list() {
                            let e = times(conj(*e), -d[x.n]);
                            put(false, s, x.r, mul(self.fg[k][p], e));
                            put(true, s, x.r, mul(self.fc[k][p], e));
                        }
                    }
                }
                // the slopes that the samples do not have
                for (more, f) in terms.iter().zip(&turns).filter(|t| !t.0.jump) {
                    let v: f64 = more.by.iter().map(|&(n, m)| m * d[n]).sum();
                    if v == 0.0 {
                        continue;
                    }
                    let sum =
                        (f.iter().zip(e)).fold(C64::ZERO, |s, (f, e)| add(s, mul(*f, conj(*e))));
                    for (s, f) in f.iter().enumerate() {
                        let z = mul(conj(*f), sum);
                        for &(r, m, charge) in &more.rows {
                            put(charge, s, r, times(z, -m * v));
                        }
                    }
                }
            }
            let [g, c] = y;
            out.push(Phased {
                rows,
                by: t.by.clone(),
                turn: e.clone(),
                g,
                c,
            });
        }
        self.terms = out;
        self.open = terms.iter().map(|t| t.open.is_some()).collect();
    }

    pub fn doubtful(&self) -> bool {
        self.open.contains(&true)
    }

    /// `f` without the terms that are known roughly only.
    pub fn without_open<R>(&mut self, f: impl FnOnce(&mut Self) -> R) -> R {
        let all = std::mem::take(&mut self.terms);
        let keep = self.keep.take();
        let split = self.split.take();
        let mut open = self.open.iter();
        let (out, rest): (Vec<Phased>, Vec<Phased>) = all
            .into_iter()
            .partition(|_| *open.next().unwrap_or(&false));
        self.terms = rest;
        // (what every term does alone is known already)
        let mut own = None;
        if let Some(Split { fs, low, fa }) = split {
            let w = (low.w.iter().zip(&self.open))
                .filter(|(_, open)| !**open)
                .map(|(w, _)| w.clone());
            let nn = low
                .w
                .first()
                .map_or(0, |w| w.len() / (2 * self.sides.len()));
            match Low::new(&self.terms, nn, w.collect()) {
                Some(less) => self.split = Some(Split { fs, low: less, fa }),
                None => self.split = None,
            }
            own = Some((fs, low));
        }
        let r = f(self);
        let split = self.split.take();
        self.split = (own.zip(split))
            .filter(|(own, split)| own.0 == split.fs)
            .map(|((fs, low), Split { fa, .. })| Split { fs, low, fa });
        let mut rest = std::mem::take(&mut self.terms).into_iter();
        let mut out = out.into_iter();
        self.terms = (self.open.iter())
            .filter_map(|open| if *open { out.next() } else { rest.next() })
            .collect();
        self.keep = keep;
        r
    }

    /// The step of the large signal that removes the residual `r[n][line]` (peak phasors): this
    /// operator at the offset 0, where the sidebands `k` and `-k` are one line.
    pub fn correct<E: Engine>(&mut self, hb: &mut Hb<'_, E>, r: &Spec) -> Result<Spec, SimError> {
        let nn = hb.nl.len();
        self.goal = STEP;
        let o = self.eliminate(hb, 0.0, &[])?;
        let mut b = vec![C64::ZERO; self.sides.len() * nn];
        // (`k` stands before `-k`)
        let mut seen = vec![false; hb.sp.set.lines.len()];
        let back: Vec<bool> = (self.sides.iter())
            .map(|s| std::mem::replace(&mut seen[s.line], true))
            .collect();
        for (i, s) in self.sides.iter().enumerate() {
            let half = if s.line == 0 { -1.0 } else { -0.5 };
            for (n, r) in r.iter().enumerate() {
                let z = times(r[s.line], half);
                b[i * nn + n] = if back[i] { conj(z) } else { z };
            }
        }
        let x = self.solve(hb, &o, &b, false);
        self.goal = (LINEAR, LINEAR_WORST);
        let x = x?;
        let mut out = vec![vec![C64::ZERO; hb.sp.set.lines.len()]; nn];
        for (i, s) in self.sides.iter().enumerate() {
            for (n, out) in out.iter_mut().enumerate() {
                let z = x[i * nn + n];
                let o = &mut out[s.line];
                *o = add(*o, if back[i] { conj(z) } else { z });
            }
        }
        out.iter_mut().for_each(|o| o[0].im = 0.0);
        Ok(out)
    }

    /// `A_k x = b` for the sidebands at `fs` (one lane each) and the right-hand sides `b`, into
    /// `xs[q * lanes + lane]`. Every stamp is real in time, so `A(-w) = conj A(w)`: a sideband at
    /// a negative frequency is solved at `|w|` and turned, which needs real `b` (or its conjugate there). `b` with `true`:
    /// `A_k^T x = b`.
    pub fn lanes<E: Engine>(
        &self,
        hb: &mut Hb<'_, E>,
        f: &[f64],
        (b, turned): (&[&[C64]], bool),
        xs: &mut [Vec<C64>],
    ) -> Result<(), SimError> {
        let (fwd, adj): (&[&[C64]], &[&[C64]]) = if turned { (&[], b) } else { (b, &[]) };
        let rhs = MultiRhs { fwd, adj };
        let ws: Vec<f64> = f.iter().map(|&f| w_of(f.abs())).collect();
        let (mut o, mut z): (Vec<&mut [C64]>, Vec<&mut [C64]>) = (Vec::new(), Vec::new());
        (if turned { &mut z } else { &mut o }).extend(xs.iter_mut().map(Vec::as_mut_slice));
        let r = match &self.gc {
            Some(gc) if ws.iter().all(|w| *w > 0.0) => {
                let e = &mut *hb.e;
                e.ac_multi_gc_lanes(AcSys::Circuit, gc, &ws, &rhs, &mut o, &mut z)
            }
            _ => {
                let mut ys = Vec::with_capacity(ws.len());
                for &w in &ws {
                    let y = hb.network(w);
                    ys.push(hb.matrix_at(w, w == 0.0, &y, &self.pt.mean));
                }
                let yr: Vec<&[C64]> = ys.iter().map(Vec::as_slice).collect();
                let e = &mut *hb.e;
                e.ac_multi_lanes(AcSys::Circuit, &yr, &rhs, &mut o, &mut z)
            }
        };
        r.map_err(|(l, e)| match e {
            IterOut::Mismatch | IterOut::TooLarge(_) => engine_err(e, ".ac hb"),
            _ => failed(format!(
                "singular matrix of the linear part at the sideband {:e} Hz",
                f[l]
            )),
        })?;
        let m = f.len();
        for (i, x) in xs.iter_mut().enumerate() {
            if !x.iter().all(|v| v.re.is_finite() && v.im.is_finite()) {
                return Err(failed(format!(
                    "non-finite small-signal solution at the sideband {:e} Hz (G1)",
                    f[i % m]
                )));
            }
            if f[i % m] < 0.0 {
                x.iter_mut().for_each(|z| *z = conj(*z));
            }
        }
        Ok(())
    }

    /// Eliminate the linear part at `fs >= 0`; `b`: right-hand sides at `k = 0`, `[q][row - 1]`.
    fn eliminate<E: Engine>(
        &self,
        hb: &mut Hb<'_, E>,
        fs: f64,
        b: &[Vec<C64>],
    ) -> Result<Offset, SimError> {
        let (n, nn, nr, ns) = (hb.p.n, hb.nl.len(), hb.rows.len(), self.sides.len());
        let f: Vec<f64> = self.sides.iter().map(|s| fs + s.shift).collect();
        let mut z = vec![C64::ZERO; ns * nn * nr];
        let put = |z: &mut [C64], nl: &[usize], s: usize, xs: &[Vec<C64>]| {
            for (n, &u) in nl.iter().enumerate() {
                for (r, x) in xs.iter().enumerate() {
                    z[(s * nn + n) * nr + r] = x[u - 1];
                }
            }
        };
        let stored = ns * nr * n <= KEEP;
        let mut full = vec![Vec::new(); if stored { ns } else { 0 }];
        let new = |k: usize| vec![vec![C64::ZERO; n]; k];
        let units: Vec<&[C64]> = self.units.iter().map(Vec::as_slice).collect();
        // k = 0 has the excitations besides
        let mut all = units.clone();
        all.extend(b.iter().map(Vec::as_slice));
        let mut xs = new(all.len());
        self.lanes(hb, &f[..1], (&all, false), &mut xs)?;
        let x0 = xs.split_off(nr);
        let mut parts = vec![(0, xs)];
        let rest: Vec<usize> = (1..if nr > 0 { ns } else { 1 }).collect();
        for chunk in rest.chunks(fs_lu::AC_LANES) {
            // a chunk that is not full is filled up: lanes cost less than single solves
            let m = if chunk.len() > 2 {
                fs_lu::AC_LANES
            } else {
                chunk.len()
            };
            let at: Vec<f64> = (0..m).map(|l| f[chunk[l.min(chunk.len() - 1)]]).collect();
            let mut xs = new(nr * m);
            self.lanes(hb, &at, (&units, false), &mut xs)?;
            for (l, &s) in chunk.iter().enumerate() {
                let own = (0..nr).map(|r| std::mem::take(&mut xs[r * m + l]));
                parts.push((s, own.collect()));
            }
            for (s, xs) in parts.drain(..) {
                put(&mut z, &hb.nl, s, &xs);
                if stored {
                    full[s] = xs;
                }
            }
        }
        for (s, xs) in parts {
            put(&mut z, &hb.nl, s, &xs);
            if stored {
                full[s] = xs;
            }
        }
        Ok(Offset { f, z, x0, full })
    }

    /// `dI/dV` and `dQ/dV` of entry `e` from sideband `m` to sideband `s`: their Fourier
    /// coefficients at `k_s - k_m`.
    pub fn through<E: Engine>(&self, hb: &Hb<'_, E>, e: usize, s: usize, m: usize) -> [C64; 2] {
        let at = hb.sp.set.pos(&self.sides[s].k, &self.sides[m].k, -1);
        let at = self.place[at] as usize;
        let mean = if s == m { self.pt.mean[e] } else { (0.0, 0.0) };
        let of = |z: C64, m: f64| C64::new(z.re + m, z.im);
        [of(self.fg[e][at], mean.0), of(self.fc[e][at], mean.1)]
    }

    /// `[side][r]`: the devices' small currents `sum_m ((G - Gm) + jw_k (C - Cm))_(k-m) V_m` for
    /// `v[side * |N| + n]`.
    fn currents<E: Engine>(&self, hb: &Hb<'_, E>, f: &[f64], v: &[C64]) -> Vec<C64> {
        let (nn, nr, ns) = (hb.nl.len(), hb.rows.len(), hb.sp.set.samples());
        let wave: Vec<Vec<C64>> = (0..nn)
            .map(|n| {
                let mut x = vec![C64::ZERO; ns];
                for (i, s) in self.sides.iter().enumerate() {
                    x[s.pos] = v[i * nn + n];
                }
                hb.sp.ft.inverse(&mut x);
                x
            })
            .collect();
        let mut out = vec![C64::ZERO; self.sides.len() * nr];
        // current and charge apart: both are complex here, and their sizes differ by w
        for charge in [false, true] {
            let y = if charge { &self.pt.c } else { &self.pt.g };
            let mut sum = vec![vec![C64::ZERO; ns]; nr];
            for ((e, y), m) in hb.entries.iter().zip(y).zip(&self.pt.mean) {
                let m = if charge { m.1 } else { m.0 };
                for ((s, y), x) in sum[e.r].iter_mut().zip(y).zip(&wave[e.n]) {
                    let y = y - m;
                    *s = C64::new(s.re + y * x.re, s.im + y * x.im);
                }
            }
            for (r, s) in sum.iter_mut().enumerate() {
                hb.sp.ft.forward_used(s);
                for (i, side) in self.sides.iter().enumerate() {
                    let y = s[side.pos];
                    let o = &mut out[i * nr + r];
                    *o = if charge {
                        let w = w_of(f[i]);
                        C64::new(o.re - w * y.im, o.im + w * y.re)
                    } else {
                        y
                    };
                }
            }
        }
        for t in &self.terms {
            let sum = t.moved(|i, n| v[i * nn + n]);
            for (i, f) in f.iter().enumerate() {
                for (q, &r) in t.rows.iter().enumerate() {
                    let o = &mut out[i * nr + r];
                    *o = add(*o, mul(t.at(i, q, w_of(*f)), sum));
                }
            }
        }
        out
    }

    /// The operator on the nonlinear unknowns, `v[side * |N| + n]`: `V + Z T [..] T^-1 V`.
    pub fn apply<E: Engine>(&self, hb: &Hb<'_, E>, o: &Offset, v: &[C64]) -> Vec<C64> {
        let (nn, nr) = (hb.nl.len(), hb.rows.len());
        let y = self.currents(hb, &o.f, v);
        (0..v.len())
            .map(|a| {
                let z = &o.z[a * nr..][..nr];
                let y = &y[a / nn * nr..][..nr];
                z.iter().zip(y).fold(v[a], |s, (z, y)| add(s, mul(*z, *y)))
            })
            .collect()
    }

    /// The transpose of [`Small::currents`] without conjugation: `[side * |N| + n]` for
    /// `u[side * |R| + r]`, `sum_k (G_(k-m) + jw_k C_(k-m)) u_k` at sideband `m`.
    fn currents_t<E: Engine>(&self, hb: &Hb<'_, E>, f: &[f64], u: &[C64]) -> Vec<C64> {
        let (nn, nr, ns) = (hb.nl.len(), hb.rows.len(), hb.sp.set.samples());
        let mut sum = vec![vec![C64::ZERO; ns]; nn];
        for charge in [false, true] {
            // u as a waveform with its sidebands at the opposite indices
            let wave: Vec<Vec<C64>> = (0..nr)
                .map(|r| {
                    let mut x = vec![C64::ZERO; ns];
                    for (i, s) in self.sides.iter().enumerate() {
                        let u = u[i * nr + r];
                        x[s.opposite] = if charge {
                            let w = w_of(f[i]);
                            C64::new(-w * u.im, w * u.re)
                        } else {
                            u
                        };
                    }
                    hb.sp.ft.inverse(&mut x);
                    x
                })
                .collect();
            let y = if charge { &self.pt.c } else { &self.pt.g };
            for ((e, y), m) in hb.entries.iter().zip(y).zip(&self.pt.mean) {
                let m = if charge { m.1 } else { m.0 };
                for ((s, y), x) in sum[e.n].iter_mut().zip(y).zip(&wave[e.r]) {
                    let y = y - m;
                    *s = C64::new(s.re + y * x.re, s.im + y * x.im);
                }
            }
        }
        let mut out = vec![C64::ZERO; self.sides.len() * nn];
        for (n, s) in sum.iter_mut().enumerate() {
            hb.sp.ft.forward(s);
            for (i, side) in self.sides.iter().enumerate() {
                out[i * nn + n] = s[side.opposite];
            }
        }
        for t in &self.terms {
            let mut sum = C64::ZERO;
            for (i, f) in f.iter().enumerate() {
                for (q, &r) in t.rows.iter().enumerate() {
                    sum = add(sum, mul(t.at(i, q, w_of(*f)), u[i * nr + r]));
                }
            }
            for (i, e) in t.turn.iter().enumerate() {
                let y = mul(sum, *e);
                for &(n, m) in &t.by {
                    let o = &mut out[i * nn + n];
                    *o = add(*o, times(y, m));
                }
            }
        }
        out
    }

    /// The transposed operator: `p + D^T Z^T p`.
    pub fn apply_t<E: Engine>(&self, hb: &Hb<'_, E>, o: &Offset, p: &[C64]) -> Vec<C64> {
        let (nn, nr) = (hb.nl.len(), hb.rows.len());
        let mut u = vec![C64::ZERO; self.sides.len() * nr];
        for (a, p) in p.iter().enumerate() {
            let u = &mut u[a / nn * nr..][..nr];
            for (u, z) in u.iter_mut().zip(&o.z[a * nr..][..nr]) {
                *u = add(*u, mul(*z, *p));
            }
        }
        let y = self.currents_t(hb, &o.f, &u);
        p.iter().zip(y).map(|(p, y)| add(*p, y)).collect()
    }

    /// The solution `z[side][unknown - 1]` of the transposed system at the offset `fs > 0` for the
    /// real output vector `out[unknown - 1]` at the sidebands `at`: a current of 1 A at `fs +
    /// f_k` into node `u` moves the output by `z[k][u - 1]`, a voltage of 1 V of a source likewise
    /// in the row of its branch.
    pub fn transposed<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        fs: f64,
        out: &[C64],
        at: &[usize],
    ) -> Result<Vec<Vec<C64>>, SimError> {
        let o = self.eliminate_t(hb, fs, out, at)?;
        self.finish_t(hb, &o, at)
    }

    pub fn eliminate_t<E: Engine>(
        &self,
        hb: &mut Hb<'_, E>,
        fs: f64,
        out: &[C64],
        at: &[usize],
    ) -> Result<Offset, SimError> {
        let (n, nn, nr, ns) = (hb.p.n, hb.nl.len(), hb.rows.len(), self.sides.len());
        let f: Vec<f64> = self.sides.iter().map(|s| fs + s.shift).collect();
        let units: Vec<Vec<C64>> = (hb.nl.iter())
            .map(|&u| {
                let mut b = vec![C64::ZERO; n];
                b[u - 1].re = 1.0;
                b
            })
            .collect();
        let units: Vec<&[C64]> = units.iter().map(Vec::as_slice).collect();
        let new = |k: usize| vec![vec![C64::ZERO; n]; k];
        let stored = ns * nn * n <= KEEP;
        let mut full = vec![Vec::new(); if stored { ns } else { 0 }];
        let mut z = vec![C64::ZERO; ns * nn * nr];
        let mut x0 = vec![Vec::new(); ns];
        // without nonlinear devices only the output's own sidebands have an answer
        let mut order: Vec<usize> = at.to_vec();
        order.extend((0..if nn > 0 { ns } else { 0 }).filter(|s| !at.contains(s)));
        let (own, rest) = order.split_at(at.len());
        let chunks = own.chunks(1).chain(rest.chunks(fs_lu::AC_LANES));
        for (c, chunk) in chunks.enumerate() {
            let m = if chunk.len() > 2 {
                fs_lu::AC_LANES
            } else {
                chunk.len()
            };
            let lanes: Vec<f64> = (0..m).map(|l| f[chunk[l.min(chunk.len() - 1)]]).collect();
            let mut b = units.clone();
            if c < at.len() {
                b.push(out);
            }
            let mut xs = new(b.len() * m);
            self.lanes(hb, &lanes, (&b, true), &mut xs)?;
            for (l, &s) in chunk.iter().enumerate() {
                if c < at.len() {
                    x0[s] = std::mem::take(&mut xs[nn * m + l]);
                }
                for q in 0..nn {
                    for (z, &r) in z[(s * nn + q) * nr..][..nr].iter_mut().zip(&hb.rows) {
                        *z = xs[q * m + l][r - 1];
                    }
                }
                if stored {
                    full[s] = (0..nn)
                        .map(|q| std::mem::take(&mut xs[q * m + l]))
                        .collect();
                }
            }
        }
        Ok(Offset { f, z, x0, full })
    }

    fn finish_t<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        o: &Offset,
        at: &[usize],
    ) -> Result<Vec<Vec<C64>>, SimError> {
        let (n, nn, nr, ns) = (hb.p.n, hb.nl.len(), hb.rows.len(), self.sides.len());
        let new = |k: usize| vec![vec![C64::ZERO; n]; k];
        let mut u0 = vec![C64::ZERO; ns * nr];
        for &s in at {
            for (u, &r) in u0[s * nr..][..nr].iter_mut().zip(&hb.rows) {
                *u = o.x0[s][r - 1];
            }
        }
        let b: Vec<C64> = (self.currents_t(hb, &o.f, &u0).into_iter())
            .map(conj)
            .collect();
        let p = self.solve(hb, o, &b, true)?;
        let mut x: Vec<Vec<C64>> = (o.x0.iter())
            .map(|x| {
                if x.is_empty() {
                    vec![C64::ZERO; n]
                } else {
                    x.clone()
                }
            })
            .collect();
        for (s, x) in x.iter_mut().enumerate().filter(|_| nn > 0) {
            let p = p[s * nn..][..nn].iter().map(|p| conj(*p));
            if let Some(z) = o.full.get(s) {
                for (z, p) in z.iter().zip(p) {
                    for (x, z) in x.iter_mut().zip(z) {
                        *x = x.sub(mul(*z, p));
                    }
                }
            } else {
                let mut t = new(2);
                let (mut re, mut im) = (vec![C64::ZERO; n], vec![C64::ZERO; n]);
                for (p, &u) in p.zip(&hb.nl) {
                    (re[u - 1].re, im[u - 1].re) = (p.re, p.im);
                }
                self.lanes(hb, &o.f[s..=s], (&[&re, &im], true), &mut t)?;
                for (x, (a, b)) in x.iter_mut().zip(t[0].iter().zip(&t[1])) {
                    *x = x.sub(C64::new(a.re - b.im, a.im + b.re));
                }
            }
        }
        Ok(x)
    }

    /// The operator over some sidebands, factored: each complex number as a real 2 x 2 block.
    pub fn factor<E: Engine>(
        &self,
        hb: &Hb<'_, E>,
        o: &Offset,
        idx: Vec<usize>,
    ) -> Result<Factor, SimError> {
        let (nn, nr) = (hb.nl.len(), hb.rows.len());
        let set = &hb.sp.set;
        let dim = 2 * nn * idx.len();
        let mut a = vec![0.0; dim * dim];
        let part = idx.len() < self.sides.len() && self.terms.len() <= MAX_LOW;
        for (i, &s) in idx.iter().enumerate() {
            let w = w_of(o.f[s]);
            for (j, &t) in idx.iter().enumerate() {
                let p = self.place[set.pos(&self.sides[s].k, &self.sides[t].k, -1)] as usize;
                for (e, (g, c)) in hb.entries.iter().zip(self.fg.iter().zip(&self.fc)) {
                    let (g, c) = (g[p], c[p]);
                    let y = C64::new(g.re - w * c.im, g.im + w * c.re);
                    let col = 2 * (j * nn + e.n);
                    for n in 0..nn {
                        let v = mul(o.z[(s * nn + n) * nr + e.r], y);
                        let row = 2 * (i * nn + n) * dim + col;
                        a[row] += v.re;
                        a[row + 1] -= v.im;
                        a[row + dim] += v.im;
                        a[row + dim + 1] += v.re;
                    }
                }
            }
            for x in self.terms.iter().filter(|_| !part) {
                for n in 0..nn {
                    let z = &o.z[(s * nn + n) * nr..][..nr];
                    let v = (x.rows.iter().enumerate())
                        .fold(C64::ZERO, |v, (q, &r)| add(v, mul(z[r], x.at(s, q, w))));
                    for (j, &t) in idx.iter().enumerate() {
                        let v = mul(v, x.turn[t]);
                        for &(q, m) in &x.by {
                            let row = 2 * (i * nn + n) * dim + 2 * (j * nn + q);
                            a[row] += m * v.re;
                            a[row + 1] -= m * v.im;
                            a[row + dim] += m * v.im;
                            a[row + dim + 1] += m * v.re;
                        }
                    }
                }
            }
        }
        for d in 0..dim {
            a[d * dim + d] += 1.0;
        }
        let singular = |_| failed(format!("singular small-signal matrix at {:e} Hz", o.f[0]));
        let lu = Lu::new(a, dim).map_err(singular)?;
        let mut fa = Factor { idx, lu, low: None };
        if part && !self.terms.is_empty() {
            let w: Vec<Vec<f64>> = (self.terms.iter())
                .map(|x| {
                    let mut u = self.column((nn, nr), o, x);
                    fa.block(nn, &mut u, false);
                    u
                })
                .collect();
            fa.low = Low::new(&self.terms, nn, w);
        }
        Ok(fa)
    }

    /// What a term does to the unknowns N, per its `S`.
    fn column(&self, (nn, nr): (usize, usize), o: &Offset, x: &Phased) -> Vec<f64> {
        let mut u = Vec::with_capacity(2 * self.sides.len() * nn);
        for (s, f) in o.f.iter().enumerate() {
            for n in 0..nn {
                let z = &o.z[(s * nn + n) * nr..][..nr];
                let v = (x.rows.iter().enumerate()).fold(C64::ZERO, |v, (q, &r)| {
                    add(v, mul(z[r], x.at(s, q, w_of(*f))))
                });
                u.extend([v.re, v.im]);
            }
        }
        u
    }

    /// `v` divided by the factorisation (`turned`: by its transpose).
    fn divide(&self, nn: usize, fa: &Factor, v: &mut [f64], turned: bool) {
        match &fa.low {
            Some(low) => low.divide((&self.terms, nn), v, turned, &mut |v| {
                fa.block(nn, v, turned);
            }),
            None => fa.block(nn, v, turned),
        }
    }

    /// The solution by [`Split`] and its relative residual, if GMRES gets there without the terms.
    fn apart<E: Engine>(
        &mut self,
        hb: &Hb<'_, E>,
        o: &Offset,
        b: &[f64],
        turned: bool,
    ) -> Result<Option<(Vec<f64>, f64)>, SimError> {
        let (nn, nr) = (hb.nl.len(), hb.rows.len());
        let mut split = self.split.take().filter(|s| s.fs == o.f[0]);
        let mut terms = std::mem::take(&mut self.terms);
        if split.is_none() {
            let fa = self.factor(hb, o, self.low_sides(hb))?;
            let mut w = Vec::with_capacity(terms.len());
            for t in &terms {
                let u = self.column((nn, nr), o, t);
                if u.iter().all(|u| *u == 0.0) {
                    w.push(u);
                    continue;
                }
                let k = self.krylov(hb, o, &u, &fa, (MAX_KRYLOV, false));
                if k.rel > self.goal.1 {
                    break;
                }
                w.push(k.x);
            }
            if w.len() == terms.len() {
                let low = Low::new(&terms, nn, w);
                split = low.map(|low| Split {
                    fs: o.f[0],
                    low,
                    fa,
                });
            }
        }
        let Some(split) = split else {
            self.terms = terms;
            return Ok(None);
        };
        let size = |v: &[f64]| super::dense::dot(v, v).sqrt();
        let mut x = vec![0.0; b.len()];
        let mut r = b.to_vec();
        let mut rel = 1.0;
        // (the second time what rounding left)
        for _ in 0..3 {
            let mut d = r;
            split.low.divide((&terms, nn), &mut d, turned, &mut |v| {
                let k = self.krylov(hb, o, v, &split.fa, (MAX_KRYLOV, turned));
                v.copy_from_slice(&k.x);
            });
            x.iter_mut().zip(&d).for_each(|(x, d)| *x += d);
            let kept = std::mem::replace(&mut self.terms, terms);
            r = self.times(hb, o, &x, turned);
            terms = std::mem::replace(&mut self.terms, kept);
            r.iter_mut().zip(b).for_each(|(r, b)| *r = b - *r);
            rel = size(&r) / size(b);
            if rel <= self.goal.0 {
                break;
            }
        }
        self.terms = terms;
        self.split = Some(split);
        Ok(Some((x, rel)))
    }

    /// The operator of [`Small::solve`].
    fn times<E: Engine>(&self, hb: &Hb<'_, E>, o: &Offset, z: &[f64], turned: bool) -> Vec<f64> {
        let y = if turned {
            let z: Vec<C64> = z.chunks_exact(2).map(|z| C64::new(z[0], -z[1])).collect();
            let mut y = self.apply_t(hb, o, &z);
            y.iter_mut().for_each(|y| *y = conj(*y));
            y
        } else {
            self.apply(hb, o, &cplx(z))
        };
        y.iter().flat_map(|y| [y.re, y.im]).collect()
    }

    /// GMRES with a dense factorisation of some sidebands (the mean stamps alone for the others).
    fn krylov<E: Engine>(
        &self,
        hb: &Hb<'_, E>,
        o: &Offset,
        b: &[f64],
        fa: &Factor,
        (max, turned): (usize, bool),
    ) -> super::krylov::Krylov {
        let nn = hb.nl.len();
        let mut pre = |r: &[f64], z: &mut [f64]| {
            z.copy_from_slice(r);
            self.divide(nn, fa, z, turned);
        };
        let mut times = |z: &[f64], out: &mut [f64]| {
            out.copy_from_slice(&self.times(hb, o, z, turned));
        };
        gmres(b, self.goal.0, max, &mut pre, &mut times)
    }

    /// Solve `apply(v) = b` for the nonlinear unknowns; `turned`: `conj(apply_t(conj(v))) = b`.
    fn solve<E: Engine>(
        &mut self,
        hb: &Hb<'_, E>,
        o: &Offset,
        b: &[C64],
        turned: bool,
    ) -> Result<Vec<C64>, SimError> {
        let real: Vec<f64> = b.iter().flat_map(|z| [z.re, z.im]).collect();
        let dim = real.len();
        if real.iter().all(|v| *v == 0.0) {
            return Ok(b.to_vec());
        }
        let ns = self.sides.len();
        // (one of another set does not know the terms of this one)
        let few = (1..=MAX_LOW).contains(&self.terms.len());
        let knows = |fa: &&Factor| fa.idx.len() == ns || fa.low.is_some() || !few;
        let apart = |s: &mut Self| -> Result<Option<Vec<C64>>, SimError> {
            let x = s.apart(hb, o, &real, turned)?;
            Ok(x.and_then(|(x, rel)| (rel <= s.goal.1).then(|| cplx(&x))))
        };
        let steps = if few { WITH_TERMS } else { MAX_KRYLOV };
        if self.split.is_some()
            && let Some(x) = apart(self)?
        {
            return Ok(x);
        }
        if let Some(fa) = self.keep.as_ref().filter(knows) {
            let max = if fa.idx.len() == ns { MAX_REUSE } else { steps };
            let k = self.krylov(hb, o, &real, fa, (max, turned));
            if k.rel <= self.goal.0 {
                return Ok(cplx(&k.x));
            }
        }
        let mut worst = f64::INFINITY;
        if dim > WHOLE {
            let fa = self.factor(hb, o, self.low_sides(hb))?;
            for max in [steps, MAX_KRYLOV] {
                let k = self.krylov(hb, o, &real, &fa, (max, turned));
                if k.rel <= self.goal.0 {
                    self.keep = Some(fa);
                    return Ok(cplx(&k.x));
                }
                worst = k.rel;
                if max == MAX_KRYLOV {
                    break;
                }
                if let Some(x) = apart(self)? {
                    return Ok(x);
                }
            }
        }
        if dim > self.dense {
            return Err(failed(format!(
                "the small-signal solver stalls at {worst:.1e} with {dim} equations"
            )));
        }
        let fa = self.factor(hb, o, (0..ns).collect())?;
        let k = self.krylov(hb, o, &real, &fa, (MAX_REUSE, turned));
        if k.rel <= self.goal.1 {
            self.keep = Some(fa);
            return Ok(cplx(&k.x));
        }
        Err(failed(format!(
            "the small-signal equations at {:e} Hz are nearly singular (residual {:.1e})",
            o.f[0], k.rel
        )))
    }

    /// The sidebands of the dense block: the lowest indices, each tone measured by its order.
    pub fn low_sides<E: Engine>(&self, hb: &Hb<'_, E>) -> Vec<usize> {
        let mut by: Vec<(f64, usize)> = (self.sides.iter().enumerate())
            .map(|(i, s)| (hb.sp.set.weight(s.line), i))
            .collect();
        by.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let max = (COARSE / (2 * hb.nl.len())).max(1);
        let mut idx: Vec<usize> = by.iter().take(max).map(|v| v.1).collect();
        idx.sort_unstable();
        idx
    }

    /// The sideband at any index vector over the deck's tones.
    pub fn side(&self, set: &FreqSet, name: &[i32]) -> Option<usize> {
        let k = set.internal(name);
        self.sides.iter().position(|s| s.k == k)
    }

    /// The answers at the offset `fs >= 0` to right-hand sides `b[q][row - 1]` at `k = 0`, as
    /// `[q][side][unknown - 1]` (a current INTO node `u` is `+I` in row `u`; a voltage source's
    /// small voltage goes into the row of its branch).
    pub fn answers<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        fs: f64,
        b: &[Vec<C64>],
    ) -> Result<Vec<Vec<Vec<C64>>>, SimError> {
        let o = self.eliminate(hb, fs, b)?;
        self.finish(hb, &o)
    }

    /// `[q][side][unknown - 1]` from the elimination.
    fn finish<E: Engine>(
        &mut self,
        hb: &mut Hb<'_, E>,
        o: &Offset,
    ) -> Result<Vec<Vec<Vec<C64>>>, SimError> {
        let (n, nn, nr, ns) = (hb.p.n, hb.nl.len(), hb.rows.len(), self.sides.len());
        let mut out = Vec::with_capacity(o.x0.len());
        for x0 in &o.x0 {
            let mut rhs = vec![C64::ZERO; ns * nn];
            for (r, &u) in rhs.iter_mut().zip(&hb.nl) {
                *r = x0[u - 1];
            }
            let v = self.solve(hb, o, &rhs, false)?;
            let y = self.currents(hb, &o.f, &v);
            let mut x = vec![vec![C64::ZERO; n]; ns];
            x[0] = x0.clone();
            for (s, x) in x.iter_mut().enumerate() {
                let y = &y[s * nr..][..nr];
                if let Some(z) = o.full.get(s) {
                    for (z, y) in z.iter().zip(y) {
                        for (x, z) in x.iter_mut().zip(z) {
                            *x = x.sub(mul(*z, *y));
                        }
                    }
                } else {
                    // real and imaginary part apart: `lanes` turns negative frequencies
                    let part = |f: &dyn Fn(C64) -> f64| {
                        let mut c = vec![C64::ZERO; n];
                        for (y, &u) in y.iter().zip(&hb.rows) {
                            c[u - 1].re = f(*y);
                        }
                        c
                    };
                    let (re, im) = (part(&|z| z.re), part(&|z| z.im));
                    let mut t = vec![vec![C64::ZERO; n]; 2];
                    self.lanes(hb, &o.f[s..=s], (&[&re, &im], false), &mut t)?;
                    for (x, (a, b)) in x.iter_mut().zip(t[0].iter().zip(&t[1])) {
                        *x = x.sub(C64::new(a.re - b.im, a.im + b.re));
                    }
                }
            }
            out.push(x);
        }
        Ok(out)
    }
}

fn times(z: C64, m: f64) -> C64 {
    C64::new(m * z.re, m * z.im)
}

fn cplx(x: &[f64]) -> Vec<C64> {
    x.chunks_exact(2).map(|z| C64::new(z[0], z[1])).collect()
}

#[cfg(test)]
mod tests {
    use fs_lu::{C64, Scalar};

    use super::super::solve_hb;
    use crate::engine::Engine;
    use crate::sim::{Diag, Driver, RunStats, Sim, SimError};
    use crate::{ExecTier, PlanOptions};

    type Lines = Vec<(Vec<i32>, f64, C64)>;

    /// Every difference of two sidebands has a place of its own, one per grid position.
    #[test]
    fn differences_have_places() {
        use super::super::set::FreqSet;
        for (order, max, over) in [
            (vec![5], 5, vec![4]),
            (vec![5], 5, vec![1]),
            (vec![3, 4], 4, vec![4, 1]),
            (vec![2, 1, 3], 6, vec![1, 2, 1]),
        ] {
            let tones: Vec<f64> = (0..order.len()).map(|i| 1e6 + i as f64).collect();
            let set = FreqSet::new(&tones, &order, max, &over).unwrap();
            let (place, used) = super::differences(&set);
            assert!((used.iter().enumerate()).all(|(i, &p)| place[p] == i as u32));
            let both = |k: &Vec<i32>| [k.clone(), k.iter().map(|v| -v).collect()];
            let k: Vec<Vec<i32>> = set.lines.iter().flat_map(|l| both(&l.k)).collect();
            for a in &k {
                for b in &k {
                    assert!(place[set.pos(a, b, -1)] != u32::MAX, "{a:?} {b:?}");
                }
            }
        }
    }

    /// Solve the deck's `.hb`; without `small` its lines at V(node), else the answer at V(node) to
    /// a small sine at `(offset, row of the source, size)`.
    struct Run<'a> {
        p: &'static crate::Plan,
        node: &'a str,
        small: Option<(f64, &'a str, f64)>,
        out: Lines,
    }

    impl Driver for Run<'_> {
        fn run<E: Engine>(
            &mut self,
            e: &mut E,
            st: &mut RunStats,
            d: Diag,
        ) -> Result<(), SimError> {
            let p = self.p;
            let mut s = solve_hb(p, e, st, d)?;
            let at = |n: &str| {
                (p.unknown_names().iter())
                    .position(|u| u.eq_ignore_ascii_case(n))
                    .unwrap_or_else(|| panic!("{n} in {:?}", p.unknown_names()))
            };
            let node = at(self.node);
            let Some((fs, src, size)) = self.small else {
                self.out = (s.hb.sp.set.lines.iter().zip(&s.point.full))
                    .map(|(l, x)| (l.names[0].clone(), l.f, x[node]))
                    .collect();
                return Ok(());
            };
            let mut j = s.point.small(&s.hb)?;
            let mut b = vec![C64::ZERO; p.n];
            b[at(src) - 1] = C64::new(0.0, -size);
            let b = [b];
            let x = j.answers(&mut s.hb, fs, &b)?.remove(0);
            // an offset further on with the factorisation of the first, and back
            j.answers(&mut s.hb, 1.07 * fs, &b)?;
            let o = j.eliminate(&mut s.hb, fs, &b)?;
            // the answer solves the operator's own equation
            let v: Vec<C64> = (x.iter())
                .flat_map(|x| s.hb.nl.iter().map(|&u| x[u - 1]).collect::<Vec<_>>())
                .collect();
            let again = j.solve(&s.hb, &o, &j.apply(&s.hb, &o, &v), false)?;
            let top = v
                .iter()
                .fold(0.0, |m, z| fs_spec::fmax(m, z.re.abs() + z.im.abs()));
            for (a, b) in again.iter().zip(&v) {
                let d = a.sub(*b);
                assert!(d.re.abs() + d.im.abs() < 1e-8 * top);
            }
            self.out = (j.sides.iter().zip(&x))
                .map(|(s, x)| (s.name.clone(), fs + s.shift, x[node - 1]))
                .collect();
            Ok(())
        }
    }

    fn run(text: &str, node: &str, small: Option<(f64, &str, f64)>) -> Lines {
        let f = crate::hb::deck_file();
        std::fs::write(&f, text).unwrap();
        let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
        std::fs::remove_file(&f).unwrap();
        assert!(!d.has_errors(), "{}", d.render_diagnostics());
        let c = d.circuits.into_iter().next().unwrap();
        let p: &'static crate::Plan =
            Box::leak(Box::new(crate::plan(&c, &PlanOptions::default()).unwrap()));
        let mut s = Sim::new(p).unwrap();
        s.small_signal_lu().unwrap();
        let mut r = Run {
            p,
            node,
            small,
            out: Vec::new(),
        };
        s.with_engine(ExecTier::Check, &mut r).unwrap();
        r.out
    }

    /// The answer to a small tone beside a large one, against a two-tone `.hb` with that tone in
    /// it: every sideband, negative frequencies as conjugates.
    fn against_two_tones(what: &str, order: u32, body: &str) {
        let (lo, fs, size) = (10e6, 11.3e6, 1e-4);
        let deck = |rf: &str, hb: &str| {
            format!(
                "* t\nV1 lo 0 SINE(0.2 0.8 10Meg)\nVRF rf 0 {rf}\n{body}\n\
                 .options reltol=1e-8 vntol=1e-10 abstol=1e-14\n{hb}\n.end\n"
            )
        };
        let two = run(
            &deck(
                "SINE(0 1e-4 11.3Meg)",
                &format!(".hb 10Meg 11.3Meg order={order},1 maxorder={}", order + 1),
            ),
            "out",
            None,
        );
        let one = run(
            &deck("0", &format!(".hb 10Meg order={order}")),
            "out",
            Some((fs, "i(vrf)", size)),
        );
        let top = one
            .iter()
            .fold(0.0, |m, z| fs_spec::fmax(m, fs_libm::hypot(z.2.re, z.2.im)));
        assert_eq!(one.len(), 2 * order as usize + 1);
        let mut big = 0;
        for (k, f, x) in &one {
            assert!((f - (fs + f64::from(k[0]) * lo)).abs() < 1.0);
            let (kk, y) = (two.iter())
                .find(|(q, ..)| (q[0], q[1]) == (k[0], 1) || (q[0], q[1]) == (-k[0], -1))
                .map(|(q, _, y)| (q[1], *y))
                .unwrap();
            let y = if kk == 1 { y } else { C64::new(y.re, -y.im) };
            let d = x.sub(y);
            let e = fs_libm::hypot(d.re, d.im) / top;
            assert!(
                e < 1e-5,
                "{what} k={k:?} f={f}: {x:?} against {y:?}: {e:.1e}"
            );
            big += usize::from(fs_libm::hypot(y.re, y.im) > 1e-3 * top);
        }
        assert!(big >= 5, "{what}: only {big} sidebands above 1e-3");
    }

    #[test]
    fn small_tone_beside_a_large_one() {
        against_two_tones(
            "diode mixer, line",
            15,
            "R1 lo a 50\nR2 rf a 50\nD1 a b DX\nT1 b 0 out 0 Z0=60 Td=3n\nR3 out 0 200\n\
             C3 out 0 5p\n.model DX D(IS=1e-12 N=1.05 CJO=4p TT=1n)",
        );
        against_two_tones(
            "transistor, bias inductor, GMRES",
            40,
            "VCC vcc 0 5\nR1 lo a 50\nR2 rf e 50\nR4 e 0 100\nC1 a b 10n\nRB vcc b 40k\nQ1 c b e QX\n\
             L1 vcc c 1u\nRL vcc c 300\nC2 c out 1n\nR3 out 0 300\n\
             .model QX NPN(IS=1e-15 BF=100 RB=20 RC=2 RE=0.5 CJE=1p CJC=0.7p TF=30p)",
        );
    }
}
