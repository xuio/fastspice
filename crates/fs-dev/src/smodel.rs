//! An S-parameter model (`fs_sparam::model`) in the transient: the [`Transient`] form of an
//! N-port whose S is a sum of partial fractions.
//!
//! **Waves in volts.** With the reference `r_k` of port k, the wave into the port is
//! `u_k = v_k + r_k i_k` and the one out of it `y_k = v_k - r_k i_k`, i.e. the power waves of
//! `fs_sparam` times `2 sqrt(r_k)`. `y = S' u` with `S'_kj = sqrt(r_k / r_j) S_kj`; every residue,
//! `D` and `S(0)` is scaled once.
//!
//! **Step** ([`crate::poles`] has the rules): each of the `n` states of each input `u_j` is
//! `x = hist + g u_j`, therefore `y_k = sum_j H_kj u_j + e_k` with
//! `H_kj = D'_kj + sum c_kj g` and `e_k = sum_j sum c_kj hist_j`. `H` changes only with the step.
//!
//! **Which rule**, once per model, by [`turns`]: how many turns the entries of `S`
//! make up to the highest resonance of the model.
//!
//! - Up to [`LONG`]: the run's own rule. Trap gives `S'(j (2/h) tan(w h / 2))`, the network itself at
//!   a frequency too high by `X = (w h)^2 / 12`: no loss is added, a 3 mohm capacitor keeps its
//!   3 mohm. The error in the waves is `X |w dS/dw|`.
//! - Above: the exact rule for port waves that are straight lines between two points. With equal
//!   steps it gives the mean of `S'(j(w + 2 pi k / h))` over all `k` with the weights
//!   `sinc^2(w h / 2 + pi k)`, about `S' + X (S'(2 pi / h) - S')`: at most `2 X` in the waves however
//!   long the network is, but as loss, about `X` times the reference resistance in series with a
//!   small impedance.
//!
//! No rule has both. One that keeps every lossless network lossless is `S'(phi(z))` with an A-stable
//! multistep formula `phi`, and of those trap has the smallest error (G. Dahlquist, "A special
//! stability problem for linear multistep methods", BIT 3, 1963). So a long line and a small
//! impedance in one file cannot both be right at coarse steps: the line is, the impedance gets the
//! loss (files of their own cure it).
//!
//! **Passive.** BE and trap: for a bounded real `S` there is `V = x' P x` with
//! `dV/dt <= |u|^2 - |y|^2` (bounded real lemma, B. D. O. Anderson, S. Vongpanitlerd, "Network
//! Analysis and Synthesis", 1973). BE: `V1 - V0 <= 2 h x1' P x1'(t) <= h (|u1|^2 - |y1|^2)`; trap:
//! the same with the means of both points. Both use the same `V`, so any order of the two with any
//! step sizes creates no energy. (Gear: no such proof for uneven steps, as for every C and L.)
//! Exact rule: `H` is the mean of `S'(jw)` with the weight `(h / 2 pi) sinc^2(w h / 2)`, the spectrum
//! of the triangle `1 - |t| / h`: positive, sum 1. So the norm of `H` is at most 1 for every step and
//! every rule, and the rows always have a solution with passive loads. With equal steps the weights
//! above are positive with the sum 1 (partition of unity): passive for every `h`. For uneven steps
//! there is no proof; a search over lossless networks, loads and step patterns up to 1:64, also with
//! BE steps between, found no growth above rounding.
//!
//! **Ringing**. A switch that cuts a current at a port leaves a loop of the port and the open
//! switch that is much faster than the steps, and every second-order rule then flips it from point to
//! point (the guard G3 of the core sees only the charges of ordinary parts). It keeps its size,
//! which a signal does not: when [`RING_COUNT`] increments of a port wave in a row have the other
//! sign and nearly the size of the one before, above 10 tolerances of the wave, the next step is a
//! BE step of this element.
//!
//! **DC phases** (`ag = 0`): `H = S'(0)` with the exact value of the model, `x = -u / p`. **`uic`:**
//! the same formula with the `.ic` voltages and zero port currents, the rule of the T line: a model
//! of a capacitor starts at its node voltage; without `.ic` every state is 0.
//!
//! **State slots:** the states of input 1, 2, ... (order: [`crate::poles`]), `u` per port, the
//! largest wave so far, the last increment of `u`, the number of flips in a row, the largest `v` and
//! the largest `r i` so far, each per port.
//!
//! **Error test**, two parts, the shorter step counts ([`PoleBank::errors`], [`Lte::step`]).
//!
//! - Per port: the errors of all states times their residues, added without signs, against
//!   `reltol * largest wave of the port so far + vntol`.
//! - Per mode: a resonance that rings on after an edge adds a phase error in every step. An
//!   ordinary network has a test for every coil and capacitor against its own flux or charge, the
//!   port sees the ringing only beside its steady voltage. So the error of every mode is compared
//!   with `reltol` times its own swing `|x'| / |p|` (the size of the state without its steady part).
//!   Modes that matter little may be wrong by more: the tolerance is at least [`SHARE`] of
//!   `reltol * w`, `w = (1 - H_kk) v + (1 + H_kk) r i` with the largest `v` and `i` of the port so
//!   far, at most the largest wave. That is the port's own equation: at a supply port of a milliohm
//!   the wave is 50 ohm times the current, `w` about twice the voltage.

use std::cell::RefCell;

use fs_sparam::linalg::dot;
use fs_sparam::model::Model;
use fs_sparam::packed::Packed;
use fs_sparam::rational::Rational;
use fs_spec::{fmax, fmin};

use crate::api::{States, StepCx};
use crate::nport::{Rows, Transient};
use crate::poles::{Lte, PoleBank};

/// Turns from which on a model counts as long. Networks of lumped parts, resonators and capacitors
/// stay below 1.5, a line of a few centimetres (0.3 ns, 20 GHz) has more than 3.
const LONG: f64 = 2.0;
/// Ringing: smallest ratio of two increments in a row (either way), their size in tolerances, and
/// how many have to flip.
const RING_KEEPS: f64 = 0.8;
const RING_TOL: f64 = 10.0;
const RING_COUNT: f64 = 3.0;
/// Error test per mode: the part of the port's tolerance every mode may use.
const SHARE: f64 = 0.1;

/// The length of the way of the entries of `S(jw)` in turns (over `2 pi`), the longest one, up to
/// the highest resonance of the model; stops above [`LONG`].
pub fn turns(s: &Rational) -> f64 {
    let top = s.poles.iter().fold(0.0, |m, p| fmax(m, p.im));
    if top == 0.0 {
        return 0.0;
    }
    let mut at: Vec<f64> = (0..=100).map(|k| top * f64::from(k) / 100.0).collect();
    for p in s.poles.iter().filter(|p| p.im != 0.0) {
        at.extend([-3.0, -1.0, 0.0, 1.0, 3.0].map(|k| fmin(fmax(p.im + k * p.re, 0.0), top)));
    }
    at.sort_unstable_by(f64::total_cmp);
    let mut last = s.eval(0.0);
    let mut way = vec![0.0; last.len()];
    let mut most = 0.0;
    for w in at {
        let now = s.eval(w);
        for ((way, a), b) in way.iter_mut().zip(&last).zip(&now) {
            *way += fs_libm::hypot(a.re - b.re, a.im - b.im);
            most = fmax(most, *way);
        }
        if most > LONG * std::f64::consts::TAU {
            break;
        }
        last = now;
    }
    most / std::f64::consts::TAU
}

/// See the module docs.
pub struct ModelTran {
    r: Vec<f64>,
    /// `D'`, `S'(0)`, row by row.
    d: Vec<f64>,
    dc: Vec<f64>,
    bank: PoleBank,
    /// Coefficients `[(k * ports + j) * order + state]`.
    coef: Vec<f64>,
    /// Per input `j` the coefficients `[k][state]` and the residue sizes `[k][pole]`.
    from: Vec<(Packed, Packed)>,
    /// `H` of the current step.
    h: Vec<f64>,
    /// The rows of the caller are those of `h`.
    written: bool,
    /// The known part of the new states, per input.
    hist: Vec<f64>,
    /// Scratch of the error test: error per input and pole, swing per pole, per port.
    err: RefCell<[Vec<f64>; 3]>,
}

impl ModelTran {
    /// `parallel` equal networks: the same waves with the reference resistances divided by it.
    pub fn new(m: &Model, parallel: f64) -> ModelTran {
        let bank = if turns(&m.s) > LONG {
            PoleBank::exact(&m.s.poles)
        } else {
            PoleBank::new(&m.s.poles)
        };
        ModelTran::with(m, parallel, bank)
    }

    fn with(m: &Model, parallel: f64, bank: PoleBank) -> ModelTran {
        let p = m.ports();
        let (n, np) = (bank.order(), bank.poles());
        let mut s = ModelTran {
            written: false,
            r: m.z0.iter().map(|z| z / parallel).collect(),
            d: Vec::with_capacity(p * p),
            dc: Vec::with_capacity(p * p),
            coef: Vec::with_capacity(p * p * n),
            from: Vec::with_capacity(p),
            h: vec![0.0; p * p],
            hist: vec![0.0; p * n],
            err: RefCell::new([vec![0.0; p * np], vec![0.0; np], vec![0.0; p]]),
            bank,
        };
        let mut size = Vec::with_capacity(p * p * np);
        for k in 0..p {
            for j in 0..p {
                let t = (m.z0[k] / m.z0[j]).sqrt();
                let e = k * p + j;
                s.d.push(t * m.s.d[e]);
                s.dc.push(t * m.s0[e]);
                let (c, mag) = s.bank.coefficients(&m.s, e, t);
                s.coef.extend(c);
                size.extend(mag);
            }
        }
        for j in 0..p {
            let part = |v: &[f64], n: usize| Packed::new(p, n, |k, i| v[(k * p + j) * n + i]);
            let both = (part(&s.coef, n), part(&size, np));
            s.from.push(both);
        }
        s
    }

    fn ports(&self) -> usize {
        self.r.len()
    }

    /// The slots of port j besides its states: wave, largest wave, last increment, how many
    /// increments in a row have flipped, largest `v`, largest `r i`.
    fn slots(&self, j: usize) -> [usize; 6] {
        let (p, n) = (self.ports(), self.bank.order());
        [0, 1, 2, 3, 4, 5].map(|k| p * n + k * p + j)
    }

    /// How many increments of a wave have flipped with the new one `d` (module docs, ringing): `d1`
    /// the last one, `count` its number, `top` the larger wave of the two points.
    fn flips(cx: &StepCx, d: f64, d1: f64, count: f64, top: f64) -> f64 {
        let (a, b) = (d.abs(), d1.abs());
        let alike = a >= RING_KEEPS * b && b >= RING_KEEPS * a;
        if d * d1 < 0.0 && alike && a > RING_TOL * (cx.run.reltol * top + cx.run.vntol) {
            count + 1.0
        } else {
            0.0
        }
    }
}

impl Transient for ModelTran {
    /// Everything lies in the slots.
    fn memory_save(&self, _p: &mut crate::memory::Pack) {}
    fn memory_load(&mut self, _t: f64, _w: &mut crate::memory::Unpack) -> Result<(), String> {
        Ok(())
    }
    fn states(&self) -> u32 {
        (self.ports() * (self.bank.order() + 6)) as u32
    }

    fn step(&mut self, cx: &StepCx, st: &mut States, rows: &mut Rows, e: &mut [f64]) {
        let (p, n) = (self.ports(), self.bank.order());
        let changed = if cx.ag[0] != 0.0
            && cx.order >= 2
            && (0..p).any(|j| st.hist[0][self.slots(j)[3]] >= RING_COUNT)
        {
            self.bank.set_be(cx)
        } else {
            self.bank.set_step(cx)
        };
        if cx.ag[0] == 0.0 {
            rows.from_waves(&self.dc, &self.r);
            self.written = false;
            e.fill(0.0);
            return;
        }
        if changed {
            for (k, h) in self.h.iter_mut().enumerate() {
                *h = self.d[k] + dot(&self.coef[k * n..(k + 1) * n], self.bank.gain());
            }
        }
        if changed || !self.written {
            rows.from_waves(&self.h, &self.r);
            self.written = true;
        }
        for j in 0..p {
            let at = j * n..(j + 1) * n;
            self.bank.history(
                &st.hist[0][at.clone()],
                &st.hist[1][at.clone()],
                st.hist[0][p * n + j],
                &mut self.hist[at],
            );
        }
        e.fill(0.0);
        for (j, (coef, _)) in self.from.iter().enumerate() {
            coef.add_to(&self.hist[j * n..(j + 1) * n], e);
        }
    }

    fn accept(&mut self, cx: &StepCx, v: &[f64], i: &[f64], st: &mut States) {
        let (p, n) = (self.ports(), self.bank.order());
        let start = cx.ag[0] == 0.0;
        if start {
            // the steady state; a `uic` start comes here without a `step`
            self.bank.set_step(cx);
            self.hist.fill(0.0);
        }
        for j in 0..p {
            let (u, y) = (v[j] + self.r[j] * i[j], v[j] - self.r[j] * i[j]);
            let at = j * n..(j + 1) * n;
            self.bank.finish(&self.hist[at.clone()], u, &mut st.s0[at]);
            let [wave, top, last, flips, volts, amps] = self.slots(j);
            st.s0[wave] = u;
            if !start {
                let (u1, d1, c) = (st.hist[0][wave], st.hist[0][last], st.hist[0][flips]);
                st.s0[last] = u - u1;
                st.s0[flips] = Self::flips(cx, u - u1, d1, c, fmax(u.abs(), u1.abs()));
            } else {
                (st.s0[last], st.s0[flips]) = (0.0, 0.0);
            }
            for (at, x) in [
                (top, fmax(u.abs(), y.abs())),
                (volts, v[j].abs()),
                (amps, (self.r[j] * i[j]).abs()),
            ] {
                st.s0[at] = if start { x } else { fmax(x, st.hist[0][at]) };
            }
        }
    }

    fn trunc(&self, cx: &StepCx, st: [&[f64]; 4]) -> f64 {
        let (p, n, np) = (self.ports(), self.bank.order(), self.bank.poles());
        if np == 0 {
            return f64::INFINITY;
        }
        let l = Lte::new(cx);
        let mut scratch = self.err.borrow_mut();
        let [errs, swing, port] = &mut *scratch;
        port.fill(0.0);
        for (j, (_, mag)) in self.from.iter().enumerate() {
            let pole = &mut errs[j * np..(j + 1) * np];
            self.bank
                .errors(&l, st.map(|s| &s[j * n..(j + 1) * n]), pole);
            mag.add_to(pole, port);
        }
        let run = &cx.run;
        let mut h = f64::INFINITY;
        for (k, e) in port.iter_mut().enumerate() {
            let [_, top, _, _, volts, amps] = self.slots(k).map(|at| st[0][at]);
            let t = l.step(*e, run.reltol * top + run.vntol);
            if t.is_nan() {
                return t;
            }
            h = fmin(h, t);
            let hk = self.h[k * p + k];
            *e = SHARE * fmin(top, (1.0 - hk) * volts + (1.0 + hk) * amps);
        }
        for (j, (_, mag)) in self.from.iter().enumerate() {
            self.bank
                .swings(&st[0][j * n..(j + 1) * n], st[0][p * n + j], swing);
            for (m, (e, own)) in errs[j * np..(j + 1) * np].iter().zip(&*swing).enumerate() {
                // the tolerance at a port is never below this one
                if l.step(*e, run.reltol * own) >= h {
                    continue;
                }
                for (k, w) in port.iter().enumerate() {
                    let c = mag.at(k, m);
                    let tol = run.reltol * fmax(c * own, *w) + run.vntol;
                    h = fmin(h, l.step(c * e, tol));
                }
            }
        }
        h
    }
}

#[cfg(test)]
#[path = "smodel_tests.rs"]
mod tests;
