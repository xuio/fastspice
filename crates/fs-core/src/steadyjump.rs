//! `.tran ... steady jump`: the settled state of a circuit with a periodic source,
//! computed from the first periods instead of waited for.
//!
//! **Idea.** The means over each period of the capacitor voltages and coil currents follow, near
//! the end, a linear recurrence: `d[i+k] = sum c_j d[i+j]` for the changes `d` from period to
//! period. Its fixed point is a weighted sum of `k + 1` periods, the weights add up to 1, and the
//! same weights give every other value of the circuit there (vector extrapolation: Skelboe, IEEE
//! Trans. CAS-27 (1980) p. 161; Smith, Ford, Sidi, SIAM Review 29 (1987) p. 199). So the state to
//! go on from is that sum of whole states, taken at one phase of the period ([`crate::transtate`]).
//! Nobody has to name the slow parts, and no run is made for it alone.
//!
//! **When.** From [`FIRST`] periods after the last single event on, each time the periods have
//! grown by a quarter. A jump is made only when all of this holds ([`aim`]):
//! - the recurrence leaves less than [`REST`] of the changes;
//! - the first three quarters of the window give the same end within [`AGREE`] of the way;
//! - no part that shows grows, stays or alternates (beat, subharmonic, a wave of the circuit's own);
//! - no overshoot is still to come: no signal of the path left out, which the recurrence gives as
//!   well, leaves the range the run has been through ([`BEYOND`]). A circuit with several settled
//!   states (a latched protection, a constant-power load) may change over in such an overshoot;
//! - the run gets shorter by the factor [`GAIN`] (first jump).
//!
//! **Test.** [`TEST`] periods after a jump the change per period must have fallen below [`FALL`] of
//! the one before. If not, the run goes back to where it was and waits on. The only judge of
//! "settled" is the rule of [`fs_spec::steady`], which starts anew after a jump; further jumps are
//! tried beside it.
//!
//! Everything here is a function of the periods alone: the same bits on every machine.

use fs_libm::{exp, log};
use fs_spec::steady::SSTOL;
use fs_spec::{fmax, fmin};

use crate::plan::Plan;
use crate::transtate::Loaded;
use fs_ir::{InstKind, Value};

/// Periods before the first try, and before the first one after a jump.
const FIRST: usize = 16;
const AGAIN: usize = 8;
/// Points of a window, terms of the recurrence, at most.
const POINTS: usize = 24;
const TERMS: usize = 8;
/// Largest rest of the recurrence; a signal with more than this share of its changes left over is
/// left out (a blocked winding, ringing).
const REST: f64 = 3e-2;
const ODD: f64 = 0.01;
/// The two ends agree within this part of the way.
const AGREE: f64 = 0.25;
/// No signal leaves the range seen by more than this part of its size.
const BEYOND: f64 = 0.02;
/// Periods the stop rule needs after a jump; the first jump must shorten the run by this factor.
pub(crate) const WORTH: f64 = 45.0;
const GAIN: f64 = 1.5;
/// The stop rule takes about so many periods at least: no first jump before it from a state that is
/// within its tolerance.
const SOON: usize = 41;
/// Periods of the test after a jump, and what must be left of the change per period.
pub(crate) const TEST: usize = 3;
const FALL: f64 = 0.3;
/// So near the end a jump needs no proof, and no further one is tried.
const NEAR: f64 = 1e-5;
/// Phase of the states: a quiet place between the edges of a clock.
pub(crate) const PHASE: f64 = 0.23;

type C = [f64; 2];
fn mul(a: C, b: C) -> C {
    [a[0] * b[0] - a[1] * b[1], a[0] * b[1] + a[1] * b[0]]
}
fn sub(a: C, b: C) -> C {
    [a[0] - b[0], a[1] - b[1]]
}
fn conj(a: C) -> C {
    [a[0], -a[1]]
}
fn size(a: C) -> f64 {
    (a[0] * a[0] + a[1] * a[1]).sqrt()
}
fn div(a: C, b: C) -> C {
    let (n, q) = (b[0] * b[0] + b[1] * b[1], mul(a, conj(b)));
    [q[0] / n, q[1] / n]
}

/// Least squares by Householder: `a` is `m` rows of `n + 1` values, the last one the right side.
/// The solution and the relative rest.
fn least_squares(a: &mut [f64], n: usize) -> Option<(Vec<f64>, f64)> {
    let w = n + 1;
    let m = a.len() / w;
    let all: f64 = (0..m).map(|i| a[i * w + n] * a[i * w + n]).sum();
    let mut u = vec![0.0; m];
    for j in 0..n {
        let s = ((j..m).map(|i| a[i * w + j] * a[i * w + j]).sum::<f64>()).sqrt();
        if s.is_nan() || s <= 0.0 {
            return None;
        }
        (j..m).for_each(|i| u[i] = a[i * w + j]);
        u[j] += if u[j] > 0.0 { s } else { -s };
        let q: f64 = u[j..].iter().map(|x| x * x).sum();
        for k in j..w {
            let t = 2.0 * (j..m).map(|i| u[i] * a[i * w + k]).sum::<f64>() / q;
            (j..m).for_each(|i| a[i * w + k] -= t * u[i]);
        }
    }
    let mut x = vec![0.0; n];
    for j in (0..n).rev() {
        if a[j * w + j].is_nan() || a[j * w + j].abs() <= 1e-300 {
            return None;
        }
        let known: f64 = (j + 1..n).map(|k| a[j * w + k] * x[k]).sum();
        x[j] = (a[j * w + n] - known) / a[j * w + j];
    }
    let rest: f64 = (n..m).map(|i| a[i * w + n] * a[i * w + n]).sum();
    let rest = (rest / fmax(all, 1e-300)).sqrt();
    rest.is_finite().then_some((x, rest))
}

/// The roots of `x^k = c0 + c1 x + ..` (Durand-Kerner).
fn roots(c: &[f64]) -> Vec<C> {
    let mut z = vec![[1.0, 0.0]];
    while z.len() < c.len() {
        z.push(mul(z[z.len() - 1], [0.4, 0.9]));
    }
    for _ in 0..200 {
        for i in 0..z.len() {
            let x = z[i];
            let f = (c.iter().rev()).fold([0.0; 2], |f, &a| sub(mul(f, x), [a, 0.0]));
            // x^k - sum c_j x^j by Horner needs the leading 1
            let lead = (0..c.len()).fold([1.0, 0.0], |p, _| mul(p, x));
            let f = [f[0] + lead[0], f[1] + lead[1]];
            let d = (0..z.len()).filter(|&j| j != i);
            let d = d.fold([1.0, 0.0], |d, j| mul(d, sub(x, z[j])));
            if size(d) > 0.0 {
                z[i] = sub(x, div(f, d));
            }
        }
    }
    z
}

/// The recurrence of the changes between the rows of a window.
struct Fit {
    c: Vec<f64>,
    rest: f64,
}

impl Fit {
    /// Its fixed point: weights of the last rows.
    fn weights(&self) -> Option<Vec<f64>> {
        let mut g: Vec<f64> = self.c.iter().map(|c| -c).collect();
        g.push(1.0);
        let s: f64 = g.iter().sum();
        let w: Vec<f64> = g.iter().map(|g| g / s).collect();
        w.iter().all(|w| w.is_finite()).then_some(w)
    }
}

/// The smallest recurrence of the signals `on` that fits: a longer one only for half the rest.
fn recurrence(d: &[Vec<f64>], on: &[usize]) -> Option<Fit> {
    let mut best: Option<Fit> = None;
    for k in 1..=TERMS {
        if d.len() < 2 * k + 1 || (d.len() - k) * on.len() < k + 2 {
            break;
        }
        let mut a = Vec::with_capacity((d.len() - k) * on.len() * (k + 1));
        for i in 0..d.len() - k {
            for &r in on {
                a.extend((0..=k).map(|j| d[i + j][r]));
            }
        }
        let Some((c, rest)) = least_squares(&mut a, k) else {
            break;
        };
        if best.as_ref().is_none_or(|b| rest < 0.5 * b.rest) {
            best = Some(Fit { c, rest });
        }
        if rest < 1e-6 {
            break;
        }
    }
    best
}

fn changes(y: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let d = |v: &[Vec<f64>]| v[1].iter().zip(&v[0]).map(|(b, a)| b - a).collect();
    y.windows(2).map(d).collect()
}

/// The recurrence of the rows `y`; signals that do not follow it are left out once.
fn fit(y: &[Vec<f64>]) -> Option<Fit> {
    let (d, n) = (changes(y), y[0].len());
    let mut f = recurrence(&d, &(0..n).collect::<Vec<_>>())?;
    let k = f.c.len();
    let follows = |&r: &usize| {
        let left = |i: usize| {
            d[i + k][r] - (f.c.iter().enumerate()).fold(0.0, |s, (j, c)| s + c * d[i + j][r])
        };
        let e: f64 = (0..d.len() - k).map(|i| left(i) * left(i)).sum();
        e <= ODD * d[k..].iter().map(|v| v[r] * v[r]).sum::<f64>()
    };
    if f.rest > 1e-3 {
        let on: Vec<usize> = (0..n).filter(follows).collect();
        if !on.is_empty()
            && on.len() < n
            && let Some(g) = recurrence(&d, &on)
            && g.rest < 0.3 * f.rest
        {
            f = g;
        }
    }
    (f.rest <= REST).then_some(f)
}

/// Per signal the size of each mode `z^t` in the last of the changes `d`.
fn modes(d: &[Vec<f64>], z: &[C]) -> Option<Vec<Vec<C>>> {
    let (k, m) = (z.len(), d.len());
    let mut p = vec![vec![[1.0, 0.0]; m]; k];
    for i in 0..k {
        for t in 1..m {
            p[i][t] = mul(p[i][t - 1], z[i]);
        }
    }
    let add = |a: C, b: C| [a[0] + b[0], a[1] + b[1]];
    let g = |i: usize, j: usize| (0..m).fold([0.0; 2], |s, t| add(s, mul(conj(p[i][t]), p[j][t])));
    let gram: Vec<Vec<C>> = (0..k).map(|i| (0..k).map(|j| g(i, j)).collect()).collect();
    let of = |r: usize| {
        let mut a = gram.clone();
        for i in 0..k {
            let s = (0..m).fold([0.0; 2], |s, t| add(s, mul(conj(p[i][t]), [d[t][r], 0.0])));
            a[i].push(s);
        }
        for i in 0..k {
            let mut best = i;
            for q in i + 1..k {
                if size(a[q][i]) > size(a[best][i]) {
                    best = q;
                }
            }
            a.swap(i, best);
            let pivot = a[i].clone();
            if pivot[i][0].is_nan() || size(pivot[i]) <= 1e-280 {
                return None;
            }
            for q in (0..k).filter(|&q| q != i) {
                let f = div(a[q][i], pivot[i]);
                for (x, y) in a[q].iter_mut().zip(&pivot) {
                    *x = sub(*x, mul(f, *y));
                }
            }
        }
        Some(
            (0..k)
                .map(|i| mul(div(a[i][k], a[i][i]), p[i][m - 1]))
                .collect(),
        )
    };
    (0..d[0].len()).map(of).collect()
}

/// A jump that may be made.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Aim {
    /// Weights of the last rows of the window.
    pub weights: Vec<f64>,
    pub stride: usize,
    /// The end, in units of `scale`; how far away it is, and the change per period.
    pub end: Vec<f64>,
    pub far: f64,
    pub change: f64,
    /// Periods until waiting would be there (within 1e-6).
    pub left: f64,
}

/// Looks for the end of the rows `y` (in units of the signals' sizes), `stride` periods apart. The
/// range `lo..hi` has been seen. Why not, else.
fn aim(y: &[Vec<f64>], stride: usize, lo: &[f64], hi: &[f64]) -> Result<Aim, String> {
    let n = y[0].len();
    let (st, last) = (stride as f64, &y[y.len() - 1]);
    let no = || "its periods do not follow a simple law yet".to_string();
    let far_from = |a: &[f64], b: &[f64]| {
        a.iter()
            .zip(b)
            .fold(0.0, |m, (a, b)| fmax(m, (a - b).abs()))
    };
    let end = |f: &Fit, y: &[Vec<f64>]| -> Option<(Vec<f64>, Vec<f64>)> {
        let w = f.weights()?;
        let rows = &y[y.len() - w.len()..];
        let e = (0..n).map(|r| w.iter().zip(rows).fold(0.0, |s, (w, y)| s + w * y[r]));
        Some((e.collect(), w))
    };
    let f = fit(y).ok_or_else(no)?;
    let (a, weights) = end(&f, y).ok_or_else(no)?;
    let far = far_from(&a, last);
    let z = roots(&f.c);
    let co = modes(&changes(y), &z).ok_or_else(no)?;
    let amp: Vec<f64> = (0..z.len())
        .map(|i| co.iter().fold(0.0, |m, c| fmax(m, size(c[i]))))
        .collect();
    let all = amp.iter().fold(0.0, |a, &b| fmax(a, b));
    let stays = exp(st * log(0.9995));
    for (z, a) in z.iter().zip(&amp) {
        if *a > 0.05 * all && (size(*z) > stays || (z[0] < 0.0 && size(*z) > 0.97)) {
            return Err("a part of it does not fade".into());
        }
    }
    let part = (3 * y.len() / 4).max(6);
    let early = &y[..part.min(y.len())];
    let (b, _) = fit(early).and_then(|f| end(&f, early)).ok_or_else(no)?;
    if far > 1e-4 && far_from(&a, &b) > AGREE * far {
        return Err("where it goes is not certain yet".into());
    }
    let slow = (z.iter().zip(&amp)).filter(|(_, a)| **a > 1e-3 * all);
    let slow = slow.fold(0.0, |m, (z, _)| fmax(m, size(*z)));
    let left = if slow > 0.0 {
        let rate = fmin(log(slow) / st, log(0.99999));
        fmax(log(fmax(far, 1e-9) / 1e-6) / -rate, 0.0)
    } else {
        0.0
    };
    // the path left out: end + sum a z^(q+1) / (z - 1)
    let steps = ((3.0 * left / st) as usize + 1).min(399);
    let mut out = 0.0;
    for r in 0..n {
        let (lo, hi) = (fmin(lo[r], a[r]), fmax(hi[r], a[r]));
        let mut part: Vec<(C, C)> = (co[r].iter().zip(&z))
            .filter(|(_, z)| size(**z) < 0.99999)
            .map(|(a, z)| (div(mul(*a, *z), sub(*z, [1.0, 0.0])), *z))
            .collect();
        for _ in 0..steps {
            let mut v = a[r];
            for (p, z) in &mut part {
                *p = mul(*p, *z);
                v += p[0];
            }
            out = fmax(out, fmax(lo - v, v - hi));
        }
    }
    if out.is_nan() || out > BEYOND {
        return Err("an overshoot is still to come".into());
    }
    Ok(Aim {
        weights,
        stride,
        change: far_from(last, &y[y.len() - 2]) / st,
        end: a,
        far,
        left,
    })
}

/// The periods since the start of the run or the last jump.
#[derive(Clone)]
pub(crate) struct Lead {
    /// The signals: positive and negative node or the current among those of the stop rule, and
    /// the least size.
    sig: Vec<([Option<u32>; 2], f64)>,
    /// Their means, per period; their size and range, over the jumps too.
    rows: Vec<Vec<f64>>,
    scale: Vec<f64>,
    lo: Vec<f64>,
    hi: Vec<f64>,
    /// Whole states at the phase [`PHASE`] after the end of a period.
    states: Vec<(usize, Loaded)>,
    /// The next try, periods; none: `usize::MAX`.
    next: usize,
    /// The jump under test.
    test: Option<Aim>,
    /// Jumps so far; the periods before the first one, those left out in all; how far the last went.
    pub jumps: u32,
    pub before: usize,
    pub left_out: f64,
    /// Periods run before this lead, tests that failed included.
    pub spent: usize,
    last: f64,
    /// Why there was no jump yet.
    pub why: String,
}

/// What a finished period or a state asks for.
pub(crate) enum Ask {
    Nothing,
    /// A new state to go on from, and the lead that begins there.
    Jump(Box<Loaded>, Box<Lead>),
    /// The test after a jump: passed, or back.
    Good,
    Back,
}

impl Lead {
    /// `idx`: the unknowns of the stop rule, `nv` voltages first; `delay`: the longest one. Why
    /// the run can only wait, else.
    pub(crate) fn new(p: &Plan, idx: &[u32], nv: usize, delay: f64) -> Result<Lead, String> {
        if delay > 0.0 {
            return Err("a wave on its way through a delay cannot be computed".into());
        }
        let v = |u: u32| idx[..nv].iter().position(|&i| i == u).map(|k| k as u32);
        let mut sig = Vec::new();
        for i in &p.circuit.instances {
            match i.kind {
                InstKind::Ibis => {
                    return Err("the state of an IBIS buffer cannot be computed".into());
                }
                InstKind::Capacitor | InstKind::CapRser | InstKind::ChargeCap => {
                    let s = [v(i.terminals[0]), v(i.terminals[1])];
                    if s[0] != s[1] {
                        sig.push((s, p.opts.vntol / SSTOL));
                    }
                }
                _ => {}
            }
        }
        for k in nv..idx.len() {
            sig.push(([Some(k as u32), None], p.opts.abstol / SSTOL));
        }
        if sig.is_empty() {
            return Err("no capacitor and no coil".into());
        }
        let n = sig.len();
        Ok(Lead {
            sig,
            rows: vec![],
            scale: vec![0.0; n],
            lo: vec![f64::INFINITY; n],
            hi: vec![f64::NEG_INFINITY; n],
            states: vec![],
            next: FIRST,
            test: None,
            jumps: 0,
            before: 0,
            left_out: 0.0,
            spent: 0,
            last: f64::INFINITY,
            why: "it was settled before".into(),
        })
    }

    /// Finished periods.
    pub(crate) fn periods(&self) -> usize {
        self.rows.len()
    }

    /// The state after a jump is not proven yet.
    pub(crate) fn testing(&self) -> bool {
        self.test.is_some()
    }

    /// No more jumps.
    pub(crate) fn stop(&mut self) {
        self.next = usize::MAX;
        self.states.clear();
    }

    /// The first period a try after `m` looks at, and how far apart the next ones are.
    fn window(&self, m: usize) -> (usize, usize) {
        let first = if self.jumps == 0 {
            m / 2
        } else {
            (2 * m / 5).max(1)
        };
        (first, ((m - first) / POINTS).max(1))
    }

    /// The state after the last finished period is needed for the next try.
    pub(crate) fn wants_state(&mut self) -> bool {
        let m = self.rows.len();
        if self.next < m {
            // (the time of a try passed while the stop rule looked at its last periods)
            self.next = self.later(m);
            self.keep_needed();
        }
        self.needs(m)
    }

    fn needs(&self, m: usize) -> bool {
        if self.next == usize::MAX || m > self.next {
            return false;
        }
        let back = self.next - m;
        let st = self.window(self.next).1;
        back.is_multiple_of(st) && back / st <= TERMS
    }

    /// A period has ended: the means of the signals of the stop rule over it.
    pub(crate) fn period(&mut self, mean: &[f64]) {
        if self.next == usize::MAX {
            return;
        }
        let at = |k: Option<u32>| k.map_or(0.0, |k| mean[k as usize]);
        let y: Vec<f64> = (self.sig.iter())
            .map(|([a, b], _)| at(*a) - at(*b))
            .collect();
        for (k, &v) in y.iter().enumerate() {
            self.lo[k] = fmin(self.lo[k], v);
            self.hi[k] = fmax(self.hi[k], v);
        }
        self.rows.push(y);
    }

    /// The test after a jump, once its periods are over.
    pub(crate) fn tested(&mut self) -> Ask {
        let m = self.rows.len();
        if m < TEST {
            return Ask::Nothing;
        }
        let Some(a) = self.test.take() else {
            return Ask::Nothing;
        };
        let (y, z) = (&self.rows[m - 1], &self.rows[m - 2]);
        let (mut after, mut off) = (0.0, 0.0);
        for (k, s) in self.scale.iter().enumerate() {
            after = fmax(after, (y[k] - z[k]).abs() / s);
            off = fmax(off, (y[k] / s - a.end[k]).abs());
        }
        if (after < FALL * a.change && off < 0.5 * a.far) || a.far < NEAR {
            if a.far < 2.0 * NEAR || (a.far < 1e-4 && a.far > 0.25 * self.last) {
                self.stop();
            }
            self.last = a.far;
            Ask::Good
        } else {
            Ask::Back
        }
    }

    /// The jump from here did not hold: wait on.
    pub(crate) fn failed(&mut self) {
        let m = self.rows.len();
        self.why = "a computed state did not hold".into();
        self.spent += TEST + 1;
        self.next = if self.jumps == 0 {
            self.later(m) + m / 2
        } else {
            self.later(m).max((3 * m).div_ceil(2))
        };
        self.keep_needed();
    }

    fn later(&self, m: usize) -> usize {
        (m + 4).max((5 * m).div_ceil(4))
    }

    fn keep_needed(&mut self) {
        let old = std::mem::take(&mut self.states);
        self.states = old.into_iter().filter(|(m, _)| self.needs(*m)).collect();
    }

    /// The state [`PHASE`] after the last finished period; the try, when it is time.
    pub(crate) fn state(&mut self, p: &Plan, st: Loaded) -> Ask {
        let m = self.rows.len();
        self.states.push((m, st));
        if m < self.next {
            return Ask::Nothing;
        }
        let r = self.attempt(p, m);
        self.next = self.later(m);
        match r {
            Ok(Some((to, lead))) => return Ask::Jump(Box::new(to), Box::new(lead)),
            // arrived
            Ok(None) => self.stop(),
            Err(why) => self.why = why,
        }
        self.keep_needed();
        Ask::Nothing
    }

    fn attempt(&mut self, p: &Plan, m: usize) -> Result<Option<(Loaded, Lead)>, String> {
        let (first, stride) = self.window(m);
        // rows[m - 1] is the period that ended last
        let at: Vec<usize> = (first..=m).rev().step_by(stride).collect();
        for &i in &at {
            for (k, v) in self.rows[i - 1].iter().enumerate() {
                self.scale[k] = fmax(self.scale[k], v.abs() + self.sig[k].1);
            }
        }
        let unit =
            |v: &[f64]| -> Vec<f64> { v.iter().zip(&self.scale).map(|(v, s)| v / s).collect() };
        let y: Vec<Vec<f64>> = at.iter().rev().map(|&i| unit(&self.rows[i - 1])).collect();
        let step = (y[y.len() - 1].iter().zip(&y[y.len() - 2]))
            .fold(0.0, |m, (a, b)| fmax(m, (a - b).abs()))
            / stride as f64;
        if step < 1e-9 || (self.jumps > 0 && step < 1e-7 && m > 12) {
            return Ok(None);
        }
        let a = aim(&y, stride, &unit(&self.lo), &unit(&self.hi))?;
        if self.jumps == 0 && m < SOON && a.far < SSTOL {
            return Err("it was almost settled".into());
        }
        if self.jumps == 0 && m as f64 + a.left < GAIN * (m as f64 + WORTH) {
            return Err(format!(
                "only about {:.0} periods were left to wait",
                a.left
            ));
        }
        let k = a.weights.len();
        let of = |j: usize| {
            let i = m - (k - 1 - j) * stride;
            (self.states.iter().find(|(m, _)| *m == i)).map(|(_, s)| s)
        };
        let st: Option<Vec<&Loaded>> = (0..k).map(of).collect();
        let to = crate::transtate::sum(p, &st.ok_or("a state is missing")?, &a.weights)?;
        let lead = Lead {
            sig: self.sig.clone(),
            rows: vec![],
            scale: self.scale.clone(),
            lo: self.lo.clone(),
            hi: self.hi.clone(),
            states: vec![],
            next: AGAIN,
            jumps: self.jumps + 1,
            before: if self.jumps == 0 { m } else { self.before },
            left_out: self.left_out + a.left,
            spent: self.spent + m,
            last: self.last,
            why: String::new(),
            test: Some(a),
        };
        Ok(Some((to, lead)))
    }
}

/// The devices whose state counts events, so that periods with other states are not alike.
pub(crate) fn counts(i: &fs_ir::Instance) -> bool {
    matches!(i.kind, InstKind::LtMachine | InstKind::SxDigital)
        || (i.kind == InstKind::LtADevice
            && (i.params.iter())
                .any(|q| &*q.key == "type" && matches!(&q.value, Value::Str(s) if s == "counter")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pw(z: f64, n: usize) -> f64 {
        fs_libm::powi(z, n as i32)
    }

    /// Rows `end + sum a z^t` of two signals.
    fn rows(n: usize, f: impl Fn(usize) -> [f64; 2]) -> Vec<Vec<f64>> {
        (0..n).map(|t| f(t).to_vec()).collect()
    }

    fn try_aim(y: &[Vec<f64>], st: usize) -> Result<Aim, String> {
        let pick = |f: fn(f64, f64) -> f64| -> Vec<f64> {
            (0..y[0].len())
                .map(|r| y.iter().map(|v| v[r]).reduce(f).unwrap())
                .collect()
        };
        aim(y, st, &pick(fmin), &pick(fmax))
    }

    #[test]
    fn slow_parts_end_where_they_would() {
        // two decays, time constants 200 and 30 periods
        let y = rows(25, |t| {
            let (a, b) = (pw(0.995, t), pw(0.967, t));
            [0.8 - 0.5 * a + 0.1 * b, 0.3 + 0.2 * a]
        });
        let a = try_aim(&y, 1).unwrap();
        assert!(
            (a.end[0] - 0.8).abs() < 1e-9 && (a.end[1] - 0.3).abs() < 1e-9,
            "{a:?}"
        );
        assert!((a.weights.iter().sum::<f64>() - 1.0).abs() < 1e-12);
        // about ln(0.44 / 1e-6) / 0.005
        assert!((a.left / 2595.0 - 1.0).abs() < 0.02, "{}", a.left);
    }

    #[test]
    fn a_ringing_that_has_seen_its_peak_is_followed() {
        let y = rows(25, |t| {
            let (r, w) = (pw(0.98, t + 30), 0.5 * (t + 30) as f64);
            [
                0.5 + 0.3 * r * fs_libm::cos(w),
                0.5 + 0.3 * r * fs_libm::sin(w),
            ]
        });
        let a = try_aim(&y, 1).unwrap();
        assert!((a.end[0] - 0.5).abs() < 1e-8, "{a:?}");
    }

    #[test]
    fn an_overshoot_to_come_is_waited_for() {
        // the first eighth of a slow ringing: it will go far beyond what it has seen
        let y = rows(25, |t| {
            let (r, w) = (pw(0.995, t), 0.03 * t as f64);
            [
                0.5 - 0.5 * r * fs_libm::cos(w),
                0.2 + 0.1 * r * fs_libm::sin(w),
            ]
        });
        assert_eq!(try_aim(&y, 1), Err("an overshoot is still to come".into()));
    }

    #[test]
    fn beats_and_subharmonics_are_no_end() {
        let y = rows(25, |t| {
            let s = if t % 2 == 0 { 0.1 } else { -0.1 };
            [0.5 + s, 0.4 - 0.3 * pw(0.95, t) + 0.5 * s]
        });
        assert_eq!(try_aim(&y, 1), Err("a part of it does not fade".into()));
        let y = rows(25, |t| {
            let w = 0.7 * t as f64;
            [0.5 + 0.1 * fs_libm::cos(w), 0.4 + 0.1 * fs_libm::sin(w)]
        });
        assert_eq!(try_aim(&y, 1), Err("a part of it does not fade".into()));
        // growing
        let y = rows(25, |t| [0.01 * pw(1.05, t), 0.3]);
        assert!(try_aim(&y, 1).is_err());
    }

    #[test]
    fn scatter_is_no_law() {
        let y = rows(25, |t| {
            let u = |k: usize| ((t * 7919 + k * 104_729) as f64 * 0.618_034) % 1.0;
            [0.5 + 1e-3 * u(1), 0.4 + 1e-3 * u(2)]
        });
        assert!(try_aim(&y, 1).is_err());
    }

    #[test]
    fn a_signal_that_does_not_follow_is_left_out() {
        let y = rows(25, |t| {
            let u = ((t * t * 7919 + 13) as f64 * 0.618_034) % 1.0;
            [0.8 - 0.5 * pw(0.98, t), 0.4 + 2e-3 * u]
        });
        let a = try_aim(&y, 1).unwrap();
        assert!((a.end[0] - 0.8).abs() < 1e-6, "{a:?}");
    }

    #[test]
    fn roots_of_a_polynomial() {
        // x^2 = 1.4 x - 0.45
        let mut z = roots(&[-0.45, 1.4]);
        z.sort_by(|a, b| a[0].total_cmp(&b[0]));
        assert!(
            (z[0][0] - 0.5).abs() < 1e-12 && (z[1][0] - 0.9).abs() < 1e-12,
            "{z:?}"
        );
        // x^2 = x - 0.5: 0.5 +- 0.5 i
        let z = roots(&[-0.5, 1.0]);
        assert!(
            z.iter()
                .all(|z| (z[0] - 0.5).abs() < 1e-12 && (z[1].abs() - 0.5).abs() < 1e-12)
        );
    }
}
