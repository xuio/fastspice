//! `.noise ... hb` with `.hb ... osc=`: the noise of an oscillator beside one of its lines.
//!
//! **Free phase.** Nothing holds the phase of an oscillator: noise moves it by
//! `da/dt = v1(t + a)^T B n(t)` and it never comes back. `v1` is the periodic solution of the
//! adjoint equations with `v1^T C dx/dt = 1`. White sources give a variance that grows by
//! `c = 1/T int v1^T B B^T v1 dt` per second (`B B^T`: two-sided densities), and line `i` becomes
//! `2 |X_i|^2 i^2 f0^2 c / ((pi i^2 f0^2 c)^2 + fm^2)`, finite at the line and with the power the line
//! had (Demir, Mehrotra, Roychowdhury, "Phase Noise in Oscillators: A Unifying Theory and Numerical
//! Methods for Characterization", IEEE Trans. Circuits Syst. I 47(5), 2000, equations 36, 41, 44).
//! Away from the line a flicker source counts with the mean of `v1^T B` and its density at `fm`
//! (Demir, "Phase Noise in Oscillators as Differential-Algebraic Systems with Colored Noise
//! Sources", Proc. SPIE 5473, 2004, equations 85, 90, 93).
//!
//! **`v1`** is a constant of the solution: ONE solve of the transposed equations at the offset 0,
//! where they are singular, bordered by the column `C dx/dt` and a row (Demir, Roychowdhury, "A
//! Reliable and Efficient Procedure for Oscillator PPV Computation, with Phase Noise Macromodeling
//! Applications", IEEE Trans. CAD 22(2), 2003, equations 22 to 25). Here the border is a term of
//! rank one on the eliminated system `M`: with `M u = 0`, `u` the nonlinear unknowns of `dx/dt`, and
//! `b^T p = v1^T C dx/dt`, the solution of `(M^T + e b^T) p = e`, `e = conj(u) / |u|^2`, has
//! `b^T p = 1` (multiply by `u^T`) and so `M^T p = 0`.
//!
//! **Per offset** the ordinary equations of `.noise ... hb` give the whole noise, phase, amplitude
//! and what they have in common; it grows as `1/fm^2` without end. The part of the phase is known
//! from the constants, `2 |X_i|^2 i^2 f0^2 c / fm^2`; only this part gets the corner of its line.
//!
//! **Samples hold the phase.** The solution on a grid of samples does not move freely between them:
//! the more its harmonics reach beyond the grid, the more. So `J dx/dt` is not 0 but gives the rate
//! `r = v1^T J dx/dt`, and the ordinary equations have the phase part with `1 / (fm^2 + (r / 2 pi)^2)`.
//! With `r`, one number of the solution, this part is taken out of the whole as it is in there.

use fs_dev::api::AcSupport;
use fs_dev::api::Decline;
use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_lu::{C64, Scalar};

use super::ac::{MAX_LOADS, larger, tag};
use super::fourier::mul;
use super::krylov::gmres;
use super::noise::{Difference, Places, Sources, Table, density, infinite, power, selector, shape};
use super::small::{LINEAR, LINEAR_WORST, MAX_KRYLOV, Small, WHOLE, conj, failed};
use super::solve::add;
use super::{Hb, HbPoint, HbSpec, Spec, bad, refuse, solve_hb};
use crate::engine::Engine;
use crate::noise::{Layout, NoiseSpec, layout, noise_columns};
use crate::plan::Plan;
use crate::sim::{Diag, RunStats, SimError};

/// The preconditioner is the matrix at this offset, in shares of the frequency.
const BESIDE: f64 = 1e-6;
/// The way to the constant `c` and the ordinary equations are compared at this offset, or so many
/// times above the one where the samples hold the phase; that may be at the third one without a word.
/// Below the last one the ordinary equations have too few digits left.
const COMPARED: f64 = 1e-8;
const ABOVE: f64 = 10.0;
const HOLDS: f64 = 1e-5;
const LEAST: f64 = 1e-9;
/// They may differ by this share, and `c` may move by it with more harmonics, without a word.
const MOVE: f64 = 0.01;
/// Rounding of the whole noise, times frequency over offset: the digits of `f0 + fm`.
const ROUNDING: f64 = 1e-14;
/// Flicker noise: the formula holds while the phase it moves by up to this offset is small, in rad^2.
const SMALL_PHASE: f64 = 0.09;
/// Relative step for the slope of a line's admittance over the frequency.
const STEP: f64 = 1e-5;
/// Noise through instants that move, relative to the result: may be left out, and is said.
const JITTER: f64 = 1e-2;
const JITTER_SAID: f64 = 1e-3;
/// A line below this share of the largest is none.
const NO_LINE: f64 = 1e-9;

/// The harmonic whose noise the card asks for.
pub(crate) fn harmonic(k: &mut Vec<i32>, hb: &HbSpec) -> Result<(), Decline> {
    if k.is_empty() {
        *k = vec![1];
    }
    if k.len() != 1 || k[0] < 1 || hb.set.named(k).is_none() {
        return Err(bad(
            "fs:hb:noise",
            format!(
                ".noise ... hb {}: with an oscillator (.hb ... osc=) the number is the harmonic whose \
                 noise is written, from 1 to the order of .hb",
                tag(k)
            ),
        ));
    }
    Ok(())
}

/// How fast the variance of the phase (as a time) grows, half of what the sources' one-sided
/// densities give.
struct Growth {
    /// White sources, per power slot.
    white: Vec<f64>,
    /// Flicker: slot, value at 1 Hz, exponent.
    flicker: Vec<(usize, f64, f64)>,
}

impl Growth {
    fn even(&self) -> f64 {
        self.white.iter().sum()
    }

    fn slow(&self, fm: f64) -> f64 {
        (self.flicker.iter())
            .map(|&(_, v, ef)| v * density(Some(ef), fm))
            .sum()
    }

    fn at(&self, fm: f64) -> f64 {
        self.even() + self.slow(fm)
    }

    /// `v1` in `z[side][unknown - 1]`.
    fn new<E: Engine>(
        hb: &mut Hb<'_, E>,
        table: &Table<'_>,
        small: &Small<'_>,
        z: &[Vec<C64>],
    ) -> Result<Growth, SimError> {
        let effect = |s: usize, a: usize, b: usize| {
            let at = |u: usize| if u == 0 { C64::ZERO } else { z[s][u - 1] };
            at(a).sub(at(b))
        };
        let mut flicker = Vec::new();
        for q in &table.src.steady {
            let (num, ef) = shape(q.psd);
            if let Some(ef) = ef.filter(|_| infinite(ef)) {
                flicker.push((q.slot, 0.5 * num * power(effect(0, q.a, q.b)), ef));
            }
        }
        for q in &table.src.moving {
            let Some(ef) = q.ef.filter(|_| infinite(q.ef)) else {
                continue;
            };
            let mut wave = vec![C64::ZERO; hb.sp.set.samples()];
            for (s, side) in small.sides.iter().enumerate() {
                wave[side.opposite] = effect(s, q.a, q.b);
            }
            hb.sp.ft.inverse(&mut wave);
            let sum = (wave.iter().zip(&q.m))
                .fold(C64::ZERO, |s, (w, m)| add(s, C64::new(w.re * m, w.im * m)));
            let n = wave.len() as f64;
            flicker.push((q.slot, 0.5 * power(sum) / (n * n), ef));
        }
        let mut o = Growth {
            white: Vec::new(),
            flicker,
        };
        let f = BESIDE * hb.sp.set.tones[0];
        let all = table.sum(hb, &small.sides, z, f)?;
        o.white = all.pw.iter().map(|v| 0.5 * v.unwrap_or(0.0)).collect();
        for &(slot, v, ef) in &o.flicker {
            let w = &mut o.white[slot];
            // (what is left of a pure flicker source is rounding)
            let own = v * density(Some(ef), f);
            *w = if *w - own > 1e-9 * own { *w - own } else { 0.0 };
        }
        if !o.white.iter().all(|v| v.is_finite()) {
            return Err(failed("non-finite phase noise (G1)".into()));
        }
        Ok(o)
    }
}

/// `C dx/dt` per sideband `[side][row - 1]` and the nonlinear unknowns of `dx/dt`
/// `[side * |N| + n]`, as two-sided coefficients. For a line `C` is the slope of its admittance.
fn moves<E: Engine>(
    hb: &mut Hb<'_, E>,
    pt: &HbPoint,
    small: &Small<'_>,
) -> (Vec<Vec<C64>>, Vec<C64>) {
    let (n, nn) = (hb.p.n, hb.nl.len());
    let speed = |z: C64, w: f64| C64::new(-w * z.im, w * z.re);
    // the lines, peak values
    let dx: Vec<Vec<C64>> = (pt.full.iter().zip(&hb.sp.w))
        .map(|(x, &w)| x.iter().map(|z| speed(*z, w)).collect())
        .collect();
    let mut lines = Vec::with_capacity(dx.len());
    for (l, x) in dx.iter().enumerate() {
        let mut g = vec![C64::ZERO; n];
        let mut put = |s: usize, y: C64| {
            let (r, c) = hb.p.slot_rc[s];
            let (r, c) = (r as usize, c as usize);
            if r > 0 && c > 0 {
                g[r - 1] = add(g[r - 1], mul(y, x[c]));
            }
        };
        for (s, &c) in hb.c.iter().enumerate() {
            put(s, C64::new(c, 0.0));
        }
        let w = hb.sp.w[l];
        if w > 0.0 && !hb.freq.is_empty() {
            let (a, b) = (hb.network(w * (1.0 + STEP)), hb.network(w * (1.0 - STEP)));
            for ((s, a), (_, b)) in a.into_iter().zip(b) {
                // over j w
                let d = a.sub(b);
                put(
                    s,
                    C64::new(d.im / (2.0 * STEP * w), -d.re / (2.0 * STEP * w)),
                );
            }
        }
        lines.push(g);
    }
    // the devices, over the time samples
    let ns = hb.sp.set.samples();
    let mut rows = vec![vec![0.0; ns]; hb.rows.len()];
    let wave: Vec<Vec<f64>> = (hb.nl.iter())
        .map(|&u| {
            let v: Vec<C64> = dx.iter().map(|x| x[u]).collect();
            hb.sp.time_of(&v, false)
        })
        .collect();
    for (e, c) in hb.entries.iter().zip(&pt.c) {
        for ((q, c), x) in rows[e.r].iter_mut().zip(c).zip(&wave[e.n]) {
            *q += c * x;
        }
    }
    let rows: Vec<Vec<C64>> = rows.iter().map(|q| hb.freq_of(q)).collect();
    // from a line to its two sidebands
    let half = |z: C64, plus: bool, l: usize| {
        let s = if l == 0 { 1.0 } else { 0.5 };
        let z = if plus { z } else { conj(z) };
        C64::new(s * z.re, s * z.im)
    };
    let mut g = Vec::with_capacity(small.sides.len());
    let mut u = Vec::with_capacity(small.sides.len() * nn);
    for side in &small.sides {
        let plus = side.k == hb.sp.set.lines[side.line].k;
        let mut y: Vec<C64> = (lines[side.line].iter())
            .map(|z| half(*z, plus, side.line))
            .collect();
        for (q, &r) in rows.iter().zip(&hb.rows) {
            y[r - 1] = add(y[r - 1], q[side.pos]);
        }
        g.push(y);
        u.extend((hb.nl.iter()).map(|&u| half(dx[side.line][u], plus, side.line)));
    }
    (g, u)
}

/// `A_k x = b` (`turned`: transposed) for a complex right-hand side.
fn single<E: Engine>(
    hb: &mut Hb<'_, E>,
    small: &Small<'_>,
    f: f64,
    b: &[C64],
    turned: bool,
) -> Result<Vec<C64>, SimError> {
    // (`lanes` turns negative frequencies: real right-hand sides)
    let re: Vec<C64> = b.iter().map(|z| C64::new(z.re, 0.0)).collect();
    let im: Vec<C64> = b.iter().map(|z| C64::new(z.im, 0.0)).collect();
    let mut t = vec![vec![C64::ZERO; b.len()]; 2];
    small.lanes(hb, &[f], (&[&re, &im], turned), &mut t)?;
    Ok((t[0].iter().zip(&t[1]))
        .map(|(a, b)| C64::new(a.re - b.im, a.im + b.re))
        .collect())
}

/// `v1` as what 1 A at sideband `k` does to the phase, `[side][unknown - 1]` (its two-sided
/// coefficients at `-k`), and the offset below which the samples hold the phase (module docs).
fn free_phase<E: Engine>(
    hb: &mut Hb<'_, E>,
    pt: &HbPoint,
    small: &Small<'_>,
) -> Result<(Vec<Vec<C64>>, f64), SimError> {
    let (n, nn, ns) = (hb.p.n, hb.nl.len(), small.sides.len());
    let (g, u) = moves(hb, pt, small);
    let norm: f64 = u.iter().map(|z| power(*z)).sum();
    if !(norm > 0.0 && norm.is_finite()) {
        return Err(failed("the oscillation does not move (G1)".into()));
    }
    // conj(e)
    let e: Vec<C64> = (u.iter())
        .map(|z| C64::new(z.re / norm, z.im / norm))
        .collect();
    let mut b = Vec::with_capacity(ns * nn);
    for (side, g) in small.sides.iter().zip(&g) {
        let x = single(hb, small, side.shift, g, false)?;
        b.extend((hb.nl.iter()).map(|&u| C64::new(-x[u - 1].re, x[u - 1].im)));
    }
    // both borders of one size: `b^T p` = `beta` then
    let of = |v: &[C64]| v.iter().map(|z| power(*z)).sum::<f64>().sqrt();
    let beta = of(&u) / of(&b);
    if !beta.is_finite() {
        return Err(failed("nothing stores energy in the oscillator".into()));
    }
    // (conj(b) in `b`)
    b.iter_mut()
        .for_each(|z| *z = C64::new(beta * z.re, beta * z.im));

    let none = vec![C64::ZERO; n];
    let at = small.eliminate_t(hb, 0.0, &none, &[0])?;
    let near = small.eliminate_t(hb, BESIDE * hb.sp.set.tones[0], &none, &[0])?;
    let cplx =
        |x: &[f64]| -> Vec<C64> { (x.chunks_exact(2)).map(|z| C64::new(z[0], z[1])).collect() };
    let rhs: Vec<f64> = e.iter().flat_map(|z| [z.re, z.im]).collect();
    // the conjugate of `(M^T + e b^T) p`
    let mut times = |x: &[f64], out: &mut [f64]| {
        let q = cplx(x);
        let p: Vec<C64> = q.iter().map(|z| conj(*z)).collect();
        let s = (b.iter().zip(&q)).fold(C64::ZERO, |s, (b, q)| add(s, mul(*b, *q)));
        let y = small.apply_t(hb, &at, &p);
        for ((o, y), e) in out.chunks_exact_mut(2).zip(y).zip(&e) {
            let v = add(conj(y), mul(s, *e));
            (o[0], o[1]) = (v.re, v.im);
        }
    };
    let mut best = f64::INFINITY;
    let mut found = None;
    let dim = 2 * nn * ns;
    for whole in [false, true] {
        if whole && dim > small.dense || !whole && dim <= WHOLE {
            continue;
        }
        let idx = if whole {
            (0..ns).collect()
        } else {
            small.low_sides(hb)
        };
        let fa = small.factor(hb, &near, idx)?;
        let mut pre = |r: &[f64], z: &mut [f64]| fa.precondition(nn, true, r, z);
        let k = gmres(&rhs, LINEAR, MAX_KRYLOV, &mut pre, &mut times);
        if k.rel < best {
            best = k.rel;
            found = Some(k.x);
        }
        if best <= LINEAR {
            break;
        }
    }
    let Some(q) = found.filter(|_| best <= LINEAR_WORST) else {
        return Err(failed(format!(
            "the equations for the phase of the oscillator are nearly singular (residual {best:.1e})"
        )));
    };
    let q = cplx(&q);
    // `v1^T J dx/dt = -p^T M u`
    let rate = (small.apply(hb, &at, &u).iter().zip(&q))
        .fold(0.0, |s, (m, q)| s - beta * (m.re * q.re + m.im * q.im));
    let mut out = Vec::with_capacity(ns);
    for (s, side) in small.sides.iter().enumerate() {
        let mut b = vec![C64::ZERO; n];
        for (q, &u) in q[s * nn..][..nn].iter().zip(&hb.nl) {
            b[u - 1] = C64::new(-beta * q.re, beta * q.im);
        }
        out.push(single(hb, small, side.shift, &b, true)?);
    }
    Ok((out, (rate / (2.0 * std::f64::consts::PI)).abs()))
}

/// The solution `v` on the present set with every unknown; `None`: the devices do not settle.
fn point<E: Engine>(hb: &mut Hb<'_, E>, v: Spec) -> Result<Option<HbPoint>, SimError> {
    for _ in 0..MAX_LOADS {
        let Ok(o) = hb.load(&v, false, false) else {
            return Ok(None);
        };
        if o.limited > 0 {
            continue;
        }
        let (full, mean) = hb.unknowns(&v, &o)?;
        return Ok(Some(HbPoint {
            v,
            full,
            g: o.g,
            c: o.c,
            mean,
        }));
    }
    Ok(None)
}

/// All noise at `f` over the power of the line at `side`, `[line][unknown]` in `full`.
fn beside<E: Engine>(
    hb: &mut Hb<'_, E>,
    (small, table): (&mut Small<'_>, &Table<'_>),
    (full, k, out): (&[Vec<C64>], &[i32], &[C64]),
    f: f64,
) -> Result<f64, SimError> {
    let line = (hb.sp.set.index(&hb.sp.set.internal(k))).map_or(0, |l| l.0);
    let Some(side) = small.side(&hb.sp.set, k) else {
        return Ok(fs_spec::NAN);
    };
    let z = small.transposed(hb, f, out, &[side])?;
    let all = (table.sum(hb, &small.sides, &z, f)?.total()).unwrap_or(fs_spec::NAN);
    let sum = |s: C64, (w, x): (&C64, &C64)| add(s, C64::new(w.re * x.re, w.re * x.im));
    Ok(all / (0.5 * power(out.iter().zip(&full[line][1..]).fold(C64::ZERO, sum))))
}

/// `c` of the solution with more harmonics that `.hb` was checked with, and `beside` there.
fn wider<E: Engine>(
    hb: &mut Hb<'_, E>,
    (lay, freq): (&Layout, bool),
    (k, out, far): (&[i32], &[C64], f64),
) -> Result<Option<(Growth, f64)>, SimError> {
    let Some(wide) = hb.wide.take() else {
        return Ok(None);
    };
    let (sp, v) = larger(hb, wide);
    let before = std::mem::replace(&mut hb.sp, sp);
    let run = || {
        let Some(pt) = point(hb, v)? else {
            return Ok(None);
        };
        let Ok(mut small) = pt.small(hb) else {
            return Ok(None);
        };
        let src = hb.sources(&pt.v, lay)?;
        let (z, _) = free_phase(hb, &pt, &small)?;
        let table = Table {
            src,
            at: Places::new(&hb.sp.set),
            lay,
            freq,
        };
        let growth = Growth::new(hb, &table, &small, &z)?;
        let all = beside(hb, (&mut small, &table), (&pt.full, k, out), far)?;
        Ok(Some((growth, all)))
    };
    let r = run();
    hb.sp = before;
    match r {
        // e.g. too many equations: the result stands, the check does not
        Err(SimError::OpFailed { .. }) => Ok(None),
        r => r,
    }
}

pub(crate) fn run_noise_osc<E: Engine>(
    p: &Plan,
    (spec, k): (&NoiseSpec, &[i32]),
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    run(p, (spec, k), e, sink, stats, diag).map_err(|e| match e {
        // the solver under `.ac ... hb` is the same
        SimError::OpFailed { reason } => SimError::OpFailed {
            reason: reason.replace(".ac hb", ".noise hb"),
        },
        e => e,
    })
}

fn run<E: Engine>(
    p: &Plan,
    (spec, k): (&NoiseSpec, &[i32]),
    e: &mut E,
    sink: &mut dyn RowSink,
    stats: &mut RunStats,
    diag: Diag,
) -> Result<(), SimError> {
    let s = solve_hb(p, e, stats, diag)?;
    let (mut hb, pt) = (s.hb, s.point);
    let f0 = hb.sp.set.tones[0];
    let far = spec.freqs.iter().copied().fold(0.0, fs_spec::fmax);
    let least = (spec.freqs.iter().copied()).fold(f64::INFINITY, fs_spec::fmin);
    if !(least > 0.0 && far <= 0.5 * f0) {
        return Err(failed(format!(
            "with an oscillator the swept frequency is the distance from its line: more than 0 and at \
             most half of the {f0:.6e} Hz found, not {least:e} to {far:e} Hz"
        )));
    }
    let i = f64::from(k[0]);
    let line = (hb.sp.set.index(&hb.sp.set.internal(k))).map_or(0, |l| l.0);
    let of = |l: usize| {
        let at = |u: u32| pt.full[l][u as usize];
        power(at(spec.out.0).sub(at(spec.out.1)))
    };
    let top = (1..pt.full.len()).fold(0.0, |m, l| fs_spec::fmax(m, of(l)));
    // the power of the line
    let carrier = 0.5 * of(line);
    if carrier.is_nan() || carrier <= 0.5 * NO_LINE * NO_LINE * top {
        return Err(failed(format!(
            "the output has no line at harmonic {} of the oscillation",
            k[0]
        )));
    }

    let lay = layout(p);
    let freq = (p.groups.iter()).any(|r| r.ac == AcSupport::Frequency);
    let src: Sources = hb.sources(&pt.v, &lay)?;
    let table = Table {
        src,
        at: Places::new(&hb.sp.set),
        lay: &lay,
        freq,
    };
    let mut small = pt.small(&hb)?;
    hb.e.ac_sweep((spec.freqs.len() + 4) * small.sides.len());
    let side = (small.side(&hb.sp.set, k))
        .ok_or_else(|| failed(format!("no sideband at harmonic {}", tag(k))))?;
    let (v1, held) = free_phase(&mut hb, &pt, &small)?;
    let growth = Growth::new(&mut hb, &table, &small, &v1)?;
    stats.hb_lines = Some(format!(
        "{}, output beside harmonic {}",
        hb.sp.set.sides_line(".noise hb", None),
        k[0]
    ));
    let out = selector(p, spec);
    // the phase part without its corner, relative to the line
    let slope = |fm: f64| i * i * f0 * f0 * growth.at(fm) / (fm * fm);

    // ... and as the ordinary equations have it
    let there = |fm: f64| carrier * slope(fm) * (fm * fm / (fm * fm + held * held));
    // two ways to the same number
    let near = fs_spec::fmax(COMPARED * f0, ABOVE * held);
    let z = small.transposed(&mut hb, near, &out, &[side])?;
    let all = (table.sum(&mut hb, &small.sides, &z, near)?.total()).unwrap_or(fs_spec::NAN);
    let want = there(near);
    let off = all / want - 1.0;
    if want > 0.0 && (off.is_nan() || off.abs() > MOVE) {
        stats.notes.push(format!(
            "WARNING: .noise hb: the noise at {near:.3e} Hz from the line is {:+.1} % off what the \
             phase of the oscillator gives there: the solution of .hb is not exact enough for its \
             noise; use a higher order=",
            100.0 * off
        ));
    }
    if held > HOLDS * f0 {
        stats.notes.push(format!(
            "WARNING: .noise hb: the time samples hold the phase of the oscillator up to {held:.3e} Hz \
             from the line: too few harmonics for its noise; use a higher order= or oversample="
        ));
    }
    // the digits in which they differ do not count as amplitude noise: far inside the corner they
    // would be all there is
    let same = if off.is_finite() { 1.0 + off } else { 1.0 };
    edges(
        &mut hb,
        &mut small,
        &table,
        (&out, side),
        &spec.freqs,
        stats,
    )?;

    let input = super::noise::unit(p, spec);
    let mut cols = noise_columns(p, spec);
    let plain = cols.len();
    cols.extend(["V(ssb)".into(), "V(pn)".into()]);
    sink.begin("noise", &cols);
    sink.meta(&RowMeta {
        axis_log: spec.log,
        plain_columns: vec![false; cols.len()],
        ..RowMeta::default()
    });
    let mut row = vec![0.0; cols.len()];
    let (mut unknown, mut close) = (0.0, false);
    let mut most = Difference::default();
    for &f in &spec.freqs {
        if let Some(stop) = hb.e.interrupt() {
            stop();
        }
        // what the phase does by flicker noise is small, or the formula does not hold
        if i * i * f0 * f0 * growth.slow(f) / f > SMALL_PHASE {
            row.fill(fs_spec::NAN);
            unknown = fs_spec::fmax(unknown, f);
        } else {
            let mut z = small.transposed(&mut hb, f, &out, &[side])?;
            let gain = (input.iter()).fold(C64::ZERO, |s, &(u, v)| {
                add(s, C64::new(v * z[0][u].re, v * z[0][u].im))
            });
            // (of the white noise alone: flicker noise does not flatten the line)
            let corner = std::f64::consts::PI * i * i * f0 * f0 * growth.even();
            // What the phase does not make is there within the corner too, but the ordinary equations do
            // not show it: what phase and amplitude have in common goes with `1 / fm` in them, in truth
            // no further than to the corner. It stays what it is at the corner.
            let g = fs_spec::fmax(f, fs_spec::fmax(corner, LEAST * f0));
            if g > f {
                z = small.transposed(&mut hb, g, &out, &[side])?;
            }
            hb.reaches(&z, true);
            let sum = table.sum(&mut hb, &small.sides, &z, g)?;
            let all = sum.total().unwrap_or(fs_spec::NAN);
            most.see(all, all + sum.plain, f);
            let mut rest = all - there(g) * same;
            if rest.abs() < ROUNDING * (f0 / g + f0 / near) * all {
                rest = 0.0;
            }
            let phase = carrier * slope(f) * (f * f / (f * f + corner * corner));
            let mut total = rest + phase;
            if total < 0.0 {
                // (rounding: what phase and amplitude have in common is far smaller there)
                total = phase;
            }
            row[0] = if f < LEAST * f0 {
                close = true;
                fs_spec::NAN
            } else {
                // (as near to the line it is the phase's)
                power(gain).sqrt() * (1.0 + held * held / (f * f)).sqrt()
            };
            let share = if all > 0.0 { total / all } else { 0.0 };
            for (o, &(a, b)) in row[1..].iter_mut().zip(&lay.cols) {
                let v: f64 = sum.pw[a..b].iter().map(|v| v.unwrap_or(0.0)).sum();
                *o = (v * share).sqrt();
            }
            row[plain - 2] = total.sqrt();
            row[plain - 1] = total.sqrt() / row[0];
            row[plain] = fs_sparam::noise::db10(total / carrier);
            row[plain + 1] = fs_sparam::noise::db10(phase / carrier);
            if !total.is_finite() {
                return Err(failed(format!(
                    "non-finite noise density {f:e} Hz from the line (G1)"
                )));
            }
        }
        sink.row_flags(f, &row, RowFlags::default());
        stats.rows += 1;
    }
    sink.end();
    stats.notes.extend(hb.steep_note(".noise hb"));
    most.say(
        p,
        (".noise hb", " for at least part of the period", ".noise"),
        &table.src.linear,
        stats,
    );
    say((&growth, &cols, &lay), (f0, i), stats);
    if unknown > 0.0 {
        stats.notes.push(format!(
            "NOTICE: .noise hb: up to {unknown:.3e} Hz from the line flicker noise moves the phase by \
             more than the formulas allow (0.3 rad): these rows are NaN"
        ));
    }
    if close {
        stats.notes.push(format!(
            "NOTICE: .noise hb: nearer than {:.1e} Hz to the line the noise is that of the phase \
             alone, and gain and V(inoise) are NaN: the equations have too few digits there",
            LEAST * f0
        ));
    }
    let all = beside(&mut hb, (&mut small, &table), (&pt.full, k, &out), far)?;
    drop(small);
    match wider(&mut hb, (&lay, freq), (k, &out, far))? {
        None => stats.notes.push(
            "NOTICE: .noise hb: could not check whether the harmonics are enough for the noise of the \
             phase; compare with twice the order= in .hb"
                .into(),
        ),
        Some((more, new)) => {
            // (the sidebands of the noise that the harmonics of the line bring to the output)
            let share = (new / all - 1.0).abs();
            if share.is_nan() || share > MOVE {
                stats.notes.push(format!(
                    "WARNING: .noise hb: too few harmonics: with twice the order= in .hb V(ssb) would \
                     change by {:+.2} dB at {far:.4e} Hz; use that or more",
                    fs_sparam::noise::db10(new / all)
                ));
            }
            let at = |g: &Growth| [g.at(least), g.at(far)];
            let move_ = (at(&more).iter().zip(at(&growth)))
                .map(|(a, b)| if *a == b { 0.0 } else { (a / b - 1.0).abs() })
                .fold(0.0, fs_spec::fmax);
            if move_ > MOVE {
                stats.notes.push(format!(
                    "WARNING: .noise hb: too few harmonics for the noise of the phase: with twice the \
                     order= in .hb it would change by {:.1} %; use that or more",
                    100.0 * move_
                ));
            }
        }
    }
    (stats.loads, stats.solves, stats.lu_fallbacks) = hb.e.work();
    (stats.lu_branch_moved, stats.lu_branch_risk) = hb.e.lu_branch();
    hb.e.diagnostics(&mut stats.diagnostics);
    crate::sim::run_declined(stats)
}

/// The constants in the log, and who makes them.
fn say(
    (growth, cols, lay): (&Growth, &[String], &Layout),
    (f0, i): (f64, f64),
    stats: &mut RunStats,
) {
    let c = growth.even();
    let corner = std::f64::consts::PI * i * i * f0 * f0 * c;
    stats.notes.push(format!(
        "NOTICE: .noise hb: phase of the oscillator at {f0:.6e} Hz: white noise moves it by c = \
         {c:.6e} s^2/s, so the line of harmonic {i} is flat up to {corner:.4e} Hz and one period \
         varies by {:.4e} s (rms); V(pn) is its part alone, V(ssb) all noise, both in dBc/Hz above \
         the line",
        (c / f0).sqrt()
    ));
    // (a device, not its parts once more)
    let part = |&(a, b): &(usize, usize)| {
        (lay.cols.iter()).any(|&(c, d)| c <= a && b <= d && d - c > b - a)
    };
    let mut by: Vec<(f64, &str)> = (lay.cols.iter().zip(&cols[1..]))
        .filter(|(at, _)| !part(at))
        .map(|(&(a, b), name)| (growth.white[a..b].iter().sum::<f64>(), name.as_str()))
        .filter(|v| v.0 > 0.01 * c)
        .collect();
    by.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(b.1)));
    let by: Vec<String> = (by.iter().take(8))
        .map(|(v, name)| format!("{name} {:.1} %", 100.0 * v / c))
        .collect();
    if !by.is_empty() {
        stats
            .notes
            .push(format!("NOTICE: .noise hb: shares of c: {}", by.join(", ")));
    }
}

/// Noise at the control of an element that switches between two samples moves the instant. The
/// constant `c` does not contain that: how much of the noise it is.
fn edges<E: Engine>(
    hb: &mut Hb<'_, E>,
    small: &mut Small<'_>,
    table: &Table<'_>,
    (out, side): (&[C64], usize),
    freqs: &[f64],
    stats: &mut RunStats,
) -> Result<(), SimError> {
    let terms = hb.known()?.to_vec();
    let Some(first) = terms.first() else {
        return Ok(());
    };
    let least = COMPARED * hb.sp.set.tones[0];
    let mut all = Vec::with_capacity(2);
    for terms in [&[][..], &terms] {
        small.consider(hb, terms);
        let mut own = Vec::with_capacity(freqs.len());
        for &f in freqs {
            if let Some(stop) = hb.e.interrupt() {
                stop();
            }
            let f = fs_spec::fmax(f, least);
            let z = small.transposed(hb, f, out, &[side])?;
            hb.reaches(&z, true);
            let s = table.sum(hb, &small.sides, &z, f)?;
            own.push(s.pw.iter().flatten().sum::<f64>().sqrt());
        }
        all.push(own);
    }
    small.consider(hb, &[]);
    hb.no_clash()?;
    let mut said = (0.0, 0.0);
    for ((own, with), f) in all[0].iter().zip(&all[1]).zip(freqs) {
        let share = (own - with).abs() / fs_spec::fmax(*own, *with);
        if fs_spec::fmax(*own, *with) > 0.0 && (share.is_nan() || share > said.0) {
            said = (share, *f);
        }
    }
    let (share, f) = said;
    let mut names: Vec<&str> = (terms.iter())
        .map(|t| hb.p.circuit.instances[t.inst as usize].name.as_str())
        .collect();
    names.dedup();
    let names = names[..names.len().min(5)].join(", ");
    if share.is_nan() || share > JITTER {
        return Err(refuse(
            hb.p,
            first.inst,
            &format!(
                "noise moves the instants at which {names} switch, which the phase noise does not \
                 contain: V(onoise) is about {:.2} % wrong {f:.4e} Hz from the line",
                100.0 * share
            ),
        ));
    }
    if share > JITTER_SAID {
        stats.notes.push(format!(
            "WARNING: .noise hb: {names} change faster than the time samples show, which the phase \
             noise does not contain: V(onoise) is about {:.2} % wrong {f:.4e} Hz from the line; use \
             a higher order= or oversample=",
            100.0 * share
        ));
    }
    Ok(())
}
