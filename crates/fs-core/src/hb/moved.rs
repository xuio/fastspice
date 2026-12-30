//! The large signal that a small signal is computed on, with every step of the devices at its own
//! instant.
//!
//! A step between two time samples counts in `.hb` as if it stood in the middle between them. For
//! the lines that is an error of a part of a sample; for a small signal at the control the slope
//! of the control AT the instant decides, and where the step itself bends the control (a current
//! that a coil takes over, a ripple) that slope has another value on each side. So Newton goes on
//! from the solution of `.hb` with the exact integrals ([`Lump`]): the residual of the finished
//! waveform with the instants found on it, and the small-signal operator with its terms as the
//! matrix. The instants are never unknowns of the equations.
//!
//! **Mean values are the one-sided law.** An event `[f] = J` at `u = 0` moves by
//! `-du(before) / u'(before)`, and what follows is `q = J du(before) / u'(before)`. The sum over
//! the sidebands gives at the instant the mean of both sides, `S = du(before) + c q / 2` with the
//! step `c q` that the event itself makes in `du`; the slope has the mean
//! `m = u'(before) + c J / 2`. Both together: `q = J S / m`, exactly. (Jump conditions: Aizerman and
//! Gantmakher, J. Appl. Math. Mech. 22(6), 1958; the shift of an instant as an impulse over all
//! harmonics: Moellerstedt, thesis, Lund 2000, eq. 7 to 10.)
//!
//! **Where voltages jump** (a switch into a resistor) the whole solution moves with the instant:
//! its impulse is `[v] dt` in the voltages and `[y] dt` in the currents of all devices together,
//! and the devices must not answer to the impulse of the voltages once more ([`Leap`]). A
//! product of a step and an impulse at the same place has no value of its own; cut off at the last
//! harmonic it gets one that depends on everything. The large signal is no different: with the
//! step `1/2 - p` of a sample away from the middle the solution is `w + P`, `P` the impulses
//! `[v] (1/2 - p)`, and the devices are at `w` ([`HbPoint::v`]; `w + P` is [`HbPoint::full`]).
//! An element that switches because another one does (a diode behind a switch) has no instant of its
//! own: it belongs to the other one's.

use super::events::{Leap, Lump, Refused, Term, turn};
use super::fourier::mul;
use super::jumps::Law;
use super::small::{HbPoint, conj};
use super::{Entry, Hb, Spec};
use crate::ac::engine_err;
use crate::engine::Engine;
use crate::sim::SimError;
use fs_lu::{C64, Scalar};

/// Newton steps at most, and the largest step of a line relative to the largest one of all
/// voltages (or currents) at which it ends: below the tolerance of `.hb` itself.
const ROUNDS: usize = 12;
const SETTLED: f64 = 1e-9;
/// A step that no longer shrinks is rounding below this.
const ROUGH: f64 = 1e-6;
/// Loads until no device limits its voltage.
const MAX_LOADS: usize = 100;
/// A device sees the step of a voltage where its current moves by more than this part of the step
/// of the current behind it.
const SEES: f64 = 1e-7;
/// The same for a steep law without a jump, whose steps are not followed: the error is that part.
const HARDLY: f64 = 1e-3;
/// Events closer than this (in samples) are at one instant.
const SAME: f64 = 1e-6;
/// An element that switches because another one does shows its edge this close to it: between the same
/// two samples, or the next ones.
const NEAR: f64 = 2.0;
/// The place just before and just after an instant, in samples.
const BESIDE: f64 = 1e-5;
/// Newton steps for the voltages at an instant: a junction goes down by `n kT/q` per step.
const STEPS: usize = 2000;
/// "At once" is the answer to `exp(s t)` with `s` this many times the highest line: what a
/// capacitor lets through then is 1 part in that many of what it does at the highest line, and a
/// time constant that the lines do not show is over.
const AT_ONCE: f64 = 30.0;
/// Where the part `rise / (j w)` of an impedance is read, in highest lines.
const RISE: f64 = 3.0;
/// A law without a jump whose change between two samples is above this part of its swing is a
/// step for the devices behind it.
const STEEP: f64 = 0.1;

/// An edge narrower than this is a jump (its instant is known to `1e-11` samples).
const SHARP: f64 = 1e-9;
/// A node that its charge holds back by more than this part of its step, if it changes as fast as the
/// highest line shows, is not there at once. (A resistor that discharges it: 1 % of the gain.)
const LATE: f64 = 0.5;
/// Held back by more than its whole step, on both sides, it keeps its voltage: it takes longer than
/// the highest line, and the lines show how it moves.
const KEEPS: f64 = 1.0;
/// The step of a steep law may change by this part when the places around it move away twice as far.
const STAYS: f64 = 1e-2;

const NOT_EXACT: &str = "the instant at which it switches was not found exactly enough for a small \
                         signal; a higher order= or oversample= can help";

fn refused(t: &Term, why: String) -> Refused {
    Refused {
        inst: t.inst,
        by: t.by.iter().map(|b| b.0).collect(),
        why,
        term: true,
    }
}

/// Why the steps at an instant have no answer.
enum Why {
    /// No values were found.
    Lost,
    /// What decides the instant jumps with it.
    Control,
    /// The edge of a steep law goes on beyond the two time samples.
    Wide,
    /// A node is not there at once, nor does it keep its voltage.
    Slow,
    /// The nodes keep their voltages: their capacitances belong into the picture ([`Hb::sides`]).
    Held,
    /// This element switches as well, close by.
    Other(u32),
}

/// What the circuit does at once at any instant: the devices see `x = slow - z (y - m x)`, `y = i +
/// s q` their currents and `m = g + s c` their lowest slopes along the solution ([`Hb::side`]).
struct Side {
    s: f64,
    /// `[n][row]`
    z: Vec<Vec<f64>>,
    low: Vec<(f64, f64)>,
    /// Per row the speed at which its charges count: `s`, 0 where they have settled ([`Hb::settled`]).
    speed: Vec<f64>,
    /// The nodes of those charges, and the highest line.
    caps: Vec<Cap>,
    top: f64,
    slow: Spec,
    /// How fast the unknowns begin to move after a step of the currents, `[n][row]`: above the
    /// highest line the impedance is `z(infinity) + rise / (j w)`.
    rise: Vec<Vec<f64>>,
}

impl Side {
    /// `y - m x` per row, and its slopes per entry.
    fn currents(&self, entries: &[Entry], x: &[f64], all: &All) -> (Vec<f64>, Vec<f64>) {
        let mut y: Vec<f64> = (all.i.iter().zip(&all.q).zip(&self.speed))
            .map(|((i, q), s)| i + s * q)
            .collect();
        let mut slopes = Vec::with_capacity(entries.len());
        for (e, (en, &(g, c))) in entries.iter().zip(&self.low).enumerate() {
            let s = self.speed[en.r];
            let m = g + s * c;
            y[en.r] -= m * x[en.n];
            slopes.push(all.g[e] + s * all.c[e] - m);
        }
        (y, slopes)
    }
}

/// The impulses of the unknowns N that belong to a step beside the middle of its interval.
struct Shift {
    /// The middle, in turns, and the axis.
    theta: Vec<f64>,
    axis: usize,
    /// `(N, area, first moment)`.
    v: Vec<(usize, f64, f64)>,
}

/// The steps at an instant ([`Hb::leap`]).
struct Found {
    rows: Vec<(usize, f64, bool)>,
    by: Vec<(usize, f64)>,
    leap: Leap,
    /// Places in the list of the events close by: those that follow from this one, and those at the
    /// same instant with a control of their own.
    follow: Vec<usize>,
    clash: Vec<usize>,
    /// The slopes on both sides ([`Side::currents`]).
    slopes: [Vec<f64>; 2],
}

/// A node whose capacitance is left out: its places among N and the rows, and the capacitance to
/// every N, times the highest line.
struct Cap {
    node: usize,
    row: usize,
    to: Vec<(usize, f64)>,
}

/// Capacitances that are left out of what happens at once ([`Hb::settled`]).
#[derive(Default)]
struct Settled {
    nodes: Vec<usize>,
    /// Slot, row, column, value.
    slots: Vec<(usize, usize, usize, f64)>,
}

/// The laws of all elements, and those that do not switch: what they have as their control.
struct Laws {
    all: Vec<Law>,
    held: Vec<Held>,
}

type Held = (u32, Vec<(usize, f64)>);

fn sub(a: &[f64], b: &[f64]) -> Vec<f64> {
    a.iter().zip(b).map(|(a, b)| a - b).collect()
}

/// Of a step at `p` in its interval: how much earlier than the middle, and the first moment.
fn early(p: f64) -> (f64, f64) {
    let more = 0.5 - p;
    (more, -(0.125 + 0.5 * more * more))
}

/// `exp(-j k theta) (m, first moment)` of something at `theta` in the middle of an interval.
fn lines_at(k: &[i32], theta: &[f64], axis: usize, n: usize, (m, moment): (f64, f64)) -> C64 {
    let w = 2.0 * std::f64::consts::PI * f64::from(k[axis]) / n as f64;
    mul(conj(turn(k, theta)), C64::new(m, -w * moment))
}

/// Lines of `[row][line]`, two-sided, on the grid.
type Lines = Vec<Vec<C64>>;

impl<E: Engine> Hb<'_, E> {
    /// The solution near `v` with exact instants, and what the samples do not contain of it (in
    /// [`Hb::known`]). `None`: nothing between the samples; `Err(None)`: it was not found.
    /// `looked`: [`Hb::look_at_edges`] was there for `v`.
    pub(super) fn exact(
        &mut self,
        v: &Spec,
        looked: bool,
    ) -> Result<Option<HbPoint>, Option<SimError>> {
        if !looked {
            self.look_at_edges(v, false);
        }
        if self.known().map_err(Some)?.is_empty() && self.between.lumps.is_empty() {
            return Ok(None);
        }
        // the devices' waveform and the whole one
        let mut w = v.clone();
        let mut v = v.clone();
        let mut side: Option<Vec<[Side; 2]>> = None;
        let mut last = f64::INFINITY;
        for round in 0..ROUNDS {
            if round > 0 {
                self.look_at_edges(&w, false);
            }
            self.known().map_err(Some)?;
            let (mut pt, fi, fq) = self.loaded_along(&w)?;
            // (the first time what the samples have)
            let now = match side.take() {
                Some(s) => s,
                None => self.sides(&pt, &v, (&fi, &fq))?,
            };
            let shifts = self.leaps(&pt, &now)?;
            v = self.shifted(&w, &shifts);
            let (fi, fq) = self.with_lumps(fi, fq);
            let full = self.lines_of(&pt, &v, (&fi, &fq)).map_err(Some)?;
            // what is off, relative to the largest line of its unit
            // (or a voltage or current that the tolerances call 0)
            let least = |q: usize| {
                if q == 0 {
                    self.p.run.vntol
                } else {
                    self.p.run.abstol
                }
            };
            let mut top = [0, 1].map(least);
            let mut off = [0.0f64; 2];
            let mut r = v.clone();
            for (n, &u) in self.nl.iter().enumerate() {
                let q = usize::from(self.p.unk_kind[u] == fs_ir::UnknownKind::Branch);
                for (l, r) in r[n].iter_mut().enumerate() {
                    top[q] = fs_spec::fmax(top[q], r.re.abs() + r.im.abs());
                    *r = r.sub(full[l][u]);
                    off[q] = fs_spec::fmax(off[q], r.re.abs() + r.im.abs());
                }
            }
            let worst = fs_spec::fmax(off[0] / top[0], off[1] / top[1]);
            if worst.is_nan() {
                return Err(None);
            }
            if worst <= SETTLED || (worst <= ROUGH && worst > 0.25 * last) {
                pt.full = full;
                return Ok(Some(pt));
            }
            last = worst;
            side = Some(self.sides(&pt, &v, (&fi, &fq))?);
            let terms = self.between.terms.clone();
            let mut small = pt.small(self).map_err(Some)?;
            small.consider(self, &terms);
            let mut d = small.correct(self, &r).map_err(|_| None)?;
            // the instants move with it: that part is none of the devices' waveform
            let moved: Vec<(&Term, &Leap, f64)> = (terms.iter())
                .filter_map(|t| Some((t, t.leap.as_ref()?)))
                .map(|(t, leap)| {
                    let x = self.at_theta(&d, &t.theta);
                    (t, leap, t.by.iter().map(|&(n, m)| m * x[n]).sum())
                })
                .collect();
            for (t, leap, by) in moved {
                for (l, line) in self.sp.set.lines.iter().enumerate() {
                    let two = if l == 0 { 1.0 } else { 2.0 };
                    let e = conj(turn(&line.k, &t.theta));
                    for &(n, v) in &leap.v {
                        let a = two * v * by;
                        d[n][l] = d[n][l].sub(C64::new(a * e.re, a * e.im));
                    }
                }
            }
            for (w, d) in w.iter_mut().zip(&d) {
                for (w, d) in w.iter_mut().zip(d) {
                    *w = C64::new(w.re + d.re, w.im + d.im);
                }
            }
        }
        Err(None)
    }

    /// `w` with the impulses of the steps.
    fn shifted(&self, w: &Spec, shifts: &[Shift]) -> Spec {
        let mut v = w.clone();
        let set = &self.sp.set;
        for s in shifts {
            for (l, line) in set.lines.iter().enumerate() {
                let two = if l == 0 { 1.0 } else { 2.0 };
                for &(n, m, moment) in &s.v {
                    let of = (two * m, two * moment);
                    let z = lines_at(&line.k, &s.theta, s.axis, set.grid[s.axis], of);
                    let o = &mut v[n][l];
                    *o = C64::new(o.re + z.re, o.im + if l == 0 { 0.0 } else { z.im });
                }
            }
        }
        v
    }

    /// The devices along `v`, loaded until none limits its voltage, and the spectra of their
    /// currents and charges.
    fn loaded_along(&mut self, v: &Spec) -> Result<(HbPoint, Lines, Lines), Option<SimError>> {
        for _ in 0..MAX_LOADS {
            let o = self
                .load(v, false, false)
                .map_err(|x| Some(engine_err(x, ".hb")))?;
            if o.limited > 0 {
                continue;
            }
            let mean = |x: &[f64]| x.iter().sum::<f64>() / x.len() as f64;
            let fi = o.i.iter().map(|x| self.freq_of(x)).collect();
            let fq = o.q.iter().map(|x| self.freq_of(x)).collect();
            let pt = HbPoint {
                v: v.clone(),
                full: Vec::new(),
                mean: (o.g.iter().zip(&o.c))
                    .map(|(g, c)| (mean(g), mean(c)))
                    .collect(),
                g: o.g,
                c: o.c,
            };
            return Ok((pt, fi, fq));
        }
        Err(None)
    }

    /// The integrals of the devices' laws between the samples instead of the samples themselves.
    fn with_lumps(&self, mut fi: Lines, mut fq: Lines) -> (Lines, Lines) {
        let set = &self.sp.set;
        let zero = vec![0; set.base.len()];
        for line in &set.lines {
            let at = set.pos(&line.k, &zero, 1);
            for e in &self.between.lumps {
                for &(r, m, moment, charge) in &e.rows {
                    let z = lines_at(&line.k, &e.theta, e.axis, set.grid[e.axis], (m, moment));
                    let o = &mut if charge { &mut fq } else { &mut fi }[r][at];
                    *o = C64::new(o.re + z.re, o.im + z.im);
                }
            }
        }
        (fi, fq)
    }

    /// Every unknown per line from the devices' currents and charges, near `v`.
    fn lines_of(
        &mut self,
        pt: &HbPoint,
        v: &Spec,
        (fi, fq): (&Lines, &Lines),
    ) -> Result<Vec<Vec<C64>>, SimError> {
        (0..self.sp.set.lines.len())
            .map(|l| {
                let a = self.matrix(l, &pt.mean);
                let b = self.line_rhs(l, 1.0, v, &pt.mean, (fi, fq));
                let mut x = self.solve(self.sp.set.lines[l].f, &a, &[b])?.remove(0);
                x.insert(0, C64::ZERO);
                Ok(x)
            })
            .collect()
    }

    /// What the devices' currents do to the unknowns N, `[n][row]`, with `at(A)` in the place of
    /// `A` of the highest line. `slopes`: of the devices.
    fn impedance(
        &mut self,
        slopes: &[(f64, f64)],
        caps: &Settled,
        at: impl Fn(C64) -> C64,
    ) -> Result<Vec<Vec<C64>>, SimError> {
        let l = self.highest();
        let mut a = self.matrix(l, slopes);
        for &(at, _, _, c) in &caps.slots {
            a[at].im -= self.sp.w[l] * c;
        }
        let a: Vec<C64> = a.into_iter().map(at).collect();
        let units: Vec<Vec<C64>> = (self.rows.iter())
            .map(|&u| {
                let mut b = vec![C64::ZERO; self.p.n];
                b[u - 1].re = 1.0;
                b
            })
            .collect();
        let x = self.solve(self.sp.set.lines[l].f, &a, &units)?;
        Ok((self.nl.iter())
            .map(|&u| x.iter().map(|x| x[u - 1]).collect())
            .collect())
    }

    /// The capacitances at nodes whose voltage jumps between two samples: what charges them is over.
    /// A step that is cut off behind the last line passes at most `1 / rise_of` of its height there.
    fn settled(&self, pt: &HbPoint, full: &[Vec<C64>]) -> Settled {
        let mut out = Settled::default();
        let node = |u: usize| self.p.unk_kind[u] != fs_ir::UnknownKind::Branch;
        let mut jumps = vec![false; self.p.n + 1];
        for (u, jumps) in jumps
            .iter_mut()
            .enumerate()
            .skip(1)
            .filter(|u| node(u.0) && self.nl.contains(&u.0) && self.rows.contains(&u.0))
        {
            let line: Vec<C64> = full.iter().map(|x| x[u]).collect();
            let x = self.sp.time_of(&line, false);
            let end = |f: fn(f64, f64) -> f64, of: f64| x.iter().fold(of, |m, x| f(m, *x));
            let swing = end(fs_spec::fmax, f64::NEG_INFINITY) - end(fs_spec::fmin, f64::INFINITY);
            let mut stride = x.len();
            for (axis, &n) in self.sp.set.grid.iter().enumerate() {
                stride /= n;
                let next = |j: usize| {
                    let at = j / stride % n;
                    j - at * stride + (at + 1) % n * stride
                };
                let most =
                    (0..x.len()).fold(0.0, |m, j| fs_spec::fmax(m, (x[next(j)] - x[j]).abs()));
                *jumps |= most > 0.5 * swing / fs_spec::fmax(1.0, self.rise_of(axis))
                    && swing > self.p.run.vntol;
            }
        }
        for (at, &(a, b)) in self.p.slot_rc.iter().enumerate() {
            let (a, b, c) = (a as usize, b as usize, self.c[at]);
            if c == 0.0 || !node(a) || !node(b) || !(jumps[a] || jumps[b]) {
                continue;
            }
            out.slots.push((at, a, b, c));
            // (the other end keeps what it has to the rest)
            if let (false, Some(at)) = (jumps[a], self.p.sym.slot(a as u32 - 1, a as u32 - 1)) {
                out.slots.push((at as usize, a, a, -c));
            }
        }
        let charged = |u: usize| {
            let own = self.entries.iter().zip(&pt.c);
            own.into_iter()
                .any(|(e, c)| self.rows[e.r] == u && c.iter().any(|c| *c != 0.0))
                || out.slots.iter().any(|c| c.1 == u)
        };
        let nodes: Vec<usize> = (1..=self.p.n).filter(|&u| jumps[u] && charged(u)).collect();
        out.nodes = nodes;
        out
    }

    fn highest(&self) -> usize {
        let w = |l: &usize| self.sp.w[*l].abs();
        (0..self.sp.w.len())
            .max_by(|a, b| w(a).total_cmp(&w(b)))
            .unwrap_or(0)
    }

    /// [`Hb::side`], and once more twice as fast: without the capacitances that have settled, if there
    /// are any, and then with all of them, for [`Why::Held`].
    fn sides(
        &mut self,
        pt: &HbPoint,
        v: &Spec,
        f: (&Lines, &Lines),
    ) -> Result<Vec<[Side; 2]>, Option<SimError>> {
        let full = self.lines_of(pt, v, f).map_err(Some)?;
        let caps = self.settled(pt, &full);
        let mut out = Vec::with_capacity(2);
        let none = Settled::default();
        let first = usize::from(caps.nodes.is_empty());
        for caps in [&caps, &none].into_iter().skip(first) {
            let of = (&full[..], caps);
            out.push([
                self.side(pt, v, f, of, AT_ONCE)?,
                self.side(pt, v, f, of, 2.0 * AT_ONCE)?,
            ]);
        }
        Ok(out)
    }

    /// The part of the unknowns N that is the same on both sides of an instant. Their impedance is
    /// `z` at once and a rest that falls with the frequency: `v = -(z + rest) i` and the sources,
    /// so `v + z i`, line by line, has no step where `i` has one. `fi`, `fq`: the lines of all
    /// currents and charges at `v`.
    ///
    /// Voltages and currents have to obey the linear part of the circuit exactly: a closed switch
    /// makes a large current of what is left between them. So `v` are the unknowns that follow from
    /// the currents, and the currents those that belong to them. The slopes in `z` are free, but with
    /// larger ones than the devices have on a side, `x` there is a small difference of large terms.
    fn side(
        &mut self,
        pt: &HbPoint,
        v: &Spec,
        (fi, fq): (&Lines, &Lines),
        (full, caps): (&[Vec<C64>], &Settled),
        at_once: f64,
    ) -> Result<Side, Option<SimError>> {
        let w = self.sp.w[self.highest()];
        let s = at_once * w.abs();
        // the answer to `exp(s t)`
        let real = |a: C64| C64::new(a.re + if w < 0.0 { -at_once } else { at_once } * a.im, 0.0);
        let part = |z: Vec<Vec<C64>>, f: &dyn Fn(C64) -> f64| -> Vec<Vec<f64>> {
            (z.iter())
                .map(|z| z.iter().map(|z| f(*z)).collect())
                .collect()
        };
        let least = |y: &[f64]| {
            (y.iter().copied()).fold(f64::INFINITY, |m, y| if y.abs() < m.abs() { y } else { m })
        };
        let speed: Vec<f64> = (self.rows.iter())
            .map(|u| if caps.nodes.contains(u) { 0.0 } else { s })
            .collect();
        let still = |e: &Entry, (g, c): (f64, f64)| (g, if speed[e.r] == 0.0 { 0.0 } else { c });
        let low: Vec<(f64, f64)> = (pt.g.iter().zip(&pt.c).zip(&self.entries))
            .map(|((g, c), e)| still(e, (least(g), least(c))))
            .collect();
        // (a node that nothing holds while a device is off)
        let (z, low) = match self.impedance(&low, caps, real) {
            Ok(z) if z.iter().flatten().all(|z| z.re.is_finite()) => (z, low),
            _ => {
                let mean = pt.mean.iter().zip(&self.entries);
                let mean: Vec<(f64, f64)> = mean.map(|(m, e)| still(e, *m)).collect();
                let z = self.impedance(&mean, caps, real).map_err(Some)?;
                (z, mean)
            }
        };
        let z = part(z, &|z| z.re);
        let up = |a: C64| C64::new(a.re, RISE * a.im);
        let rise = self.impedance(&low, caps, up).map_err(Some)?;
        let rise = part(rise, &|z| -RISE * w * z.im);
        // what flows into the settled charges is known, line by line
        let known = if caps.nodes.is_empty() {
            Vec::new()
        } else {
            let mut a = self.matrix(self.highest(), &low);
            let top = self.sp.w[self.highest()];
            (caps.slots.iter()).for_each(|&(at, _, _, c)| a[at].im -= top * c);
            let a: Vec<C64> = a.into_iter().map(real).collect();
            let into: Vec<Vec<C64>> = (full.iter().zip(&self.sp.w))
                .map(|(x, w)| {
                    let mut b = vec![C64::ZERO; self.p.n];
                    for &(_, r, u, c) in &caps.slots {
                        let o = &mut b[r - 1];
                        *o = C64::new(o.re - w * c * x[u].im, o.im + w * c * x[u].re);
                    }
                    b
                })
                .collect();
            self.solve(self.sp.set.lines[self.highest()].f, &a, &into)
                .map_err(Some)?
        };
        let mut slow = v.clone();
        for (l, full) in full.iter().enumerate() {
            // (`j w` where a charge has settled)
            let w = self.sp.w[l];
            let mut y: Vec<C64> = (fi.iter().zip(fq).zip(&speed))
                .map(|((i, q), &s)| {
                    let (i, q) = (self.line(i, l), self.line(q, l));
                    if s == 0.0 {
                        return C64::new(i.re - w * q.im, i.im + w * q.re);
                    }
                    C64::new(i.re + s * q.re, i.im + s * q.im)
                })
                .collect();
            for ((e, &(g, c)), low) in self.entries.iter().zip(&pt.mean).zip(&low) {
                let x = full[self.nl[e.n]];
                let s = speed[e.r];
                let (more, own) = (x.sub(v[e.n][l]), low.0 + s * low.1);
                let m = C64::new(g + s * c, if s == 0.0 { w * c } else { 0.0 });
                let (more, y) = (mul(m, more), &mut y[e.r]);
                y.re += more.re - own * x.re;
                y.im += more.im - own * x.im;
            }
            for ((slow, z), &u) in slow.iter_mut().zip(&z).zip(&self.nl) {
                slow[l] = (z.iter().zip(&y)).fold(full[u], |x, (z, y)| {
                    C64::new(x.re + z * y.re, x.im + z * y.im)
                });
                if let Some(x) = known.get(l) {
                    slow[l] = C64::new(slow[l].re + x[u - 1].re, slow[l].im + x[u - 1].im);
                }
            }
        }
        Ok(Side {
            s,
            z,
            low,
            speed,
            caps: (caps.nodes.iter())
                .filter_map(|u| {
                    let n = |u: &usize| self.nl.iter().position(|n| n == u);
                    let on = caps.slots.iter().filter(|c| c.1 == *u);
                    Some(Cap {
                        node: n(u)?,
                        row: self.rows.iter().position(|r| r == u)?,
                        to: on.filter_map(|c| Some((n(&c.2)?, w.abs() * c.3))).collect(),
                    })
                })
                .collect(),
            top: w.abs(),
            slow,
            rise,
        })
    }

    /// Finds [`Leap`] for the events that need it, one for all that happen at the same instant, and
    /// puts their steps of all currents in the place of the devices' own ones.
    fn leaps(&mut self, pt: &HbPoint, sides: &[[Side; 2]]) -> Result<Vec<Shift>, Option<SimError>> {
        if self.between.terms.is_empty() {
            return Ok(Vec::new());
        }
        let z = self
            .impedance(&pt.mean, &Settled::default(), |a| a)
            .map_err(Some)?;
        let terms = std::mem::take(&mut self.between.terms);
        let most: Vec<f64> = (pt.g.iter())
            .map(|g| g.iter().fold(0.0, |m, g| fs_spec::fmax(m, g.abs())))
            .collect();
        let step = |t: &Term, n: usize| -> f64 {
            (t.rows.iter().filter(|r| !r.2))
                .map(|r| z[n][r.0].re * r.1)
                .sum()
        };
        let sees = |t: &Term| -> f64 {
            let top = t.rows.iter().fold(0.0, |m, r| fs_spec::fmax(m, r.1.abs()));
            (self.entries.iter().zip(&most))
                .filter(|(_, g)| **g > 0.0)
                .fold(0.0, |m, (e, g)| {
                    fs_spec::fmax(m, g * step(t, e.n).abs() / top)
                })
        };
        let seen: Vec<f64> = terms.iter().map(sees).collect();
        // The slopes at the samples do not show a control that is flat on both sides of the step, as
        // the gate of a switch is: there the step of the voltage itself counts.
        let swing: Vec<f64> = (pt.v.iter())
            .map(|v| {
                let x = self.sp.time_of(v, false);
                let end = |f: fn(f64, f64) -> f64, of: f64| x.iter().fold(of, |m, x| f(m, *x));
                end(fs_spec::fmax, f64::NEG_INFINITY) - end(fs_spec::fmin, f64::INFINITY)
            })
            .zip(&self.nl)
            .map(|(x, &u)| {
                let branch = self.p.unk_kind[u] == fs_ir::UnknownKind::Branch;
                x + if branch {
                    self.p.run.abstol
                } else {
                    self.p.run.vntol
                }
            })
            .collect();
        let drives = |t: &Term| {
            let far = |n: usize| -> f64 {
                let sum = (t.rows.iter().filter(|r| !r.2)).fold(C64::ZERO, |s, r| {
                    C64::new(s.re + z[n][r.0].re * r.1, s.im + z[n][r.0].im * r.1)
                });
                fs_libm::hypot(sum.re, sum.im) * t.size.abs()
            };
            t.jump && (0..swing.len()).any(|n| far(n) > HARDLY * swing[n])
        };
        let need: Vec<bool> = (terms.iter().zip(&seen))
            .map(|(t, s)| *s > SEES || drives(t))
            .collect();
        let steep = |t: &(&Term, &f64)| *t.1 > HARDLY && !t.0.jump && t.0.size > STEEP;
        let mut open: Vec<Option<usize>> = vec![None; terms.len()];
        for ((t, open), _) in
            (terms.iter().zip(&mut open).zip(&seen)).filter(|((t, _), seen)| steep(&(*t, *seen)))
        {
            *open = Some(self.no_leap(t, Why::Wide));
        }
        let mut done = vec![false; terms.len()];
        let mut out = Vec::with_capacity(terms.len());
        let mut shifts = Vec::new();
        // the intervals in which the voltages at an element jump
        let mut jumped: Vec<Term> = Vec::new();
        let mut todo: std::collections::VecDeque<usize> = (0..terms.len())
            .filter(|&i| need[i] && terms[i].jump)
            .collect();
        // events in a row that wait for the one that they follow
        let mut wait = 0;
        while let Some(i) = todo.pop_front() {
            if done[i] {
                continue;
            }
            let t = &terms[i];
            let near: Vec<usize> = (0..terms.len())
                .filter(|&k| {
                    let far = self.distance(t, &terms[k]);
                    k != i
                        && terms[k].jump
                        && (far <= SAME
                            || !done[k] && far <= fs_spec::fmax(NEAR, self.rise_of(t.axis)))
                })
                .collect();
            let mut pictures = sides.iter();
            let (near, found) = loop {
                let Some(sides) = pictures.next() else {
                    break (near, Err(Why::Slow));
                };
                let of = (i, near.clone());
                let found = self.one_by_one(&pt.v, sides, (&terms, &done), of, &swing);
                if !matches!(found.1, Err(Why::Held)) {
                    break found;
                }
            };
            let found = match found {
                Ok(f) => f,
                Err(Why::Control) if wait < todo.len() => {
                    todo.push_back(i);
                    wait += 1;
                    continue;
                }
                Err(why) => {
                    open[i] = Some(self.no_leap(t, why));
                    continue;
                }
            };
            wait = 0;
            done[i] = true;
            let with: Vec<usize> = (found.follow.iter().chain(&found.clash))
                .map(|&k| near[k])
                .collect();
            with.iter().for_each(|&k| done[k] = true);
            // the steps of all in the place of those of the elements themselves
            for k in with.into_iter().chain([i]) {
                let o = &terms[k];
                let rows = o.rows.iter().map(|&(r, m, q)| (r, -m * o.size, q));
                let lump = self.lump(o, rows);
                self.between.lumps.push(lump);
                jumped.push(Term {
                    theta: self.middle(o),
                    ..o.clone()
                });
            }
            let lump = self.lump(t, found.rows.iter().copied());
            self.between.lumps.push(lump);
            let (more, moment) = early(t.at);
            shifts.push(Shift {
                theta: self.middle(t),
                axis: t.axis,
                v: (found.leap.v.iter())
                    .map(|&(n, v)| (n, v * t.share * more, v * t.share * moment))
                    .collect(),
            });
            let mut clash: Vec<usize> = Vec::new();
            for &k in &found.clash {
                clash.extend(terms[near[k]].by.iter().chain(&t.by).map(|b| b.0));
            }
            out.push(Term {
                rows: found.rows,
                by: found.by,
                size: 1.0,
                leap: Some(found.leap),
                clash,
                ..t.clone()
            });
        }
        // The slopes that the samples of such an interval miss are those of a part of it, times a
        // small signal that jumps there as well: in the middle of a step that ends at the last
        // harmonic it is between both sides, and a closed switch would make a large current of that.
        // Without them the error is a part of a sample.
        let there = |t: &Term| {
            let mut at = jumped.iter().filter(|j| j.inst == t.inst);
            !t.jump && at.any(|j| self.distance(j, t) <= SAME)
        };
        let rest: Vec<Term> = (terms.into_iter().zip(done).zip(open))
            .filter(|((t, d), _)| !d && !there(t))
            .map(|((t, _), open)| Term { open, ..t })
            .collect();
        out.extend(rest);
        self.between.terms = out;
        Ok(shifts)
    }

    /// [`Hb::leap`] of the event `i`. What switches at the same instant by a control of its own is left
    /// out where the two do not touch each other: the same steps come out with it on either side of
    /// its own.
    fn one_by_one(
        &mut self,
        w: &Spec,
        [side, fast]: &[Side; 2],
        (terms, done): (&[Term], &[bool]),
        (i, near): (usize, Vec<usize>),
        swing: &[f64],
    ) -> (Vec<usize>, Result<Found, Why>) {
        let t = &terms[i];
        let of = |near: &[usize]| -> Vec<&Term> { near.iter().map(|&k| &terms[k]).collect() };
        let (own, rest): (Vec<usize>, Vec<usize>) = (near.iter()).partition(|&&k| {
            terms[k].inst != t.inst && self.at_one_time(t, &terms[k]) == Some(false)
        });
        let mut hold: Vec<Held> = Vec::new();
        let mut found = None;
        if !own.is_empty() {
            let [a, b] = [-1.0, 1.0].map(|way| {
                let held: Vec<Held> = (own.iter().map(|&k| &terms[k]))
                    .map(|o| {
                        let mut th = o.theta.clone();
                        let far = fs_spec::fmax(BESIDE, 2.0 * o.wide);
                        th[o.axis] += way * far / self.sp.set.grid[o.axis] as f64;
                        let x = self.at_theta(w, &th);
                        (o.inst, o.by.iter().map(|&(n, _)| (n, x[n])).collect())
                    })
                    .collect();
                (self.leap(w, side, (t, &of(&rest)), &held, None), held)
            });
            match (a, b) {
                ((Ok(a), held), (Ok(b), _)) => {
                    if self.differ(side, (&a, &b), swing) <= HARDLY {
                        (found, hold) = (Some(a), held);
                    }
                }
                ((Err(Why::Held), _), _) | (_, (Err(Why::Held), _)) => {
                    return (near, Err(Why::Held));
                }
                _ => {}
            }
        }
        let near = if found.is_some() { rest } else { near };
        if let Some(&k) = near.iter().find(|&&k| done[k]) {
            return (near, Err(Why::Other(terms[k].inst)));
        }
        let found = found.map_or_else(|| self.leap(w, side, (t, &of(&near)), &hold, None), Ok);
        // what depends on how fast "at once" is has not settled
        let found = found.and_then(|a| {
            let b = self.leap(w, fast, (t, &of(&near)), &hold, None)?;
            if self.differ(side, (&a, &b), swing) > STAYS {
                return Err(Why::Slow);
            }
            Ok(a)
        });
        (near, found)
    }

    /// Two events at one instant: are they moved by the same thing?
    fn at_one_time(&self, t: &Term, o: &Term) -> Option<bool> {
        let [a, b] = [t, o].map(|t| t.moved_by(self.nl.len()));
        let size = |v: &[f64]| v.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        (self.distance(t, o) <= SAME).then(|| size(&sub(&a, &b)) <= 1e-6 * size(&a))
    }

    /// How far two answers for an instant are apart: what the difference of the currents makes of the
    /// unknowns at once, on either side, and that of the steps themselves, relative to `swing`.
    fn differ(&self, side: &Side, (a, b): (&Found, &Found), swing: &[f64]) -> f64 {
        let nn = self.nl.len();
        let mut more = vec![0.0; self.rows.len()];
        a.rows
            .iter()
            .filter(|r| !r.2)
            .for_each(|r| more[r.0] += r.1);
        b.rows
            .iter()
            .filter(|r| !r.2)
            .for_each(|r| more[r.0] -= r.1);
        let mut d = vec![0.0; nn];
        a.leap.v.iter().for_each(|v| d[v.0] += v.1);
        b.leap.v.iter().for_each(|v| d[v.0] -= v.1);
        // (the control of a hard switch counts by what it switches)
        let of = |x: &[f64]| -> f64 {
            (self.entries.iter()).fold(0.0, |m, e| fs_spec::fmax(m, x[e.n].abs() / swing[e.n]))
        };
        let mut worst = of(&d);
        for slopes in &a.slopes {
            let mut jac = vec![0.0; nn * nn];
            for (e, m) in self.entries.iter().zip(slopes) {
                (0..nn).for_each(|n| jac[n * nn + e.n] += side.z[n][e.r] * m);
            }
            (0..nn).for_each(|n| jac[n * nn + n] += 1.0);
            let mut x: Vec<f64> = (side.z.iter())
                .map(|z| z.iter().zip(&more).map(|(z, i)| z * i).sum())
                .collect();
            let Ok(lu) = super::dense::Lu::new(jac, nn) else {
                return f64::INFINITY;
            };
            lu.solve(&mut x);
            worst = fs_spec::fmax(worst, of(&x));
        }
        worst
    }

    /// The middle of the interval of an event.
    fn middle(&self, t: &Term) -> Vec<f64> {
        let mut theta = t.theta.clone();
        theta[t.axis] += (0.5 - t.at) / self.sp.set.grid[t.axis] as f64;
        theta
    }

    /// What steps of currents (charges) at the instant of `t` are more than the samples count.
    fn lump(&self, t: &Term, rows: impl Iterator<Item = (usize, f64, bool)>) -> Lump {
        let (more, moment) = early(t.at);
        Lump {
            theta: self.middle(t),
            axis: t.axis,
            rows: rows
                .map(|(r, j, q)| (r, j * t.share * more, j * t.share * moment, q))
                .collect(),
        }
    }

    /// How far from its middle a step that is cut off behind the last line has its height, in samples:
    /// half a period of that line. A control that jumps passes its threshold somewhere there.
    fn rise_of(&self, axis: usize) -> f64 {
        let set = &self.sp.set;
        set.grid[axis] as f64 / (2.0 * f64::from(set.reach[axis].max(1)))
    }

    /// The distance of two events that were found along one axis, in samples.
    fn distance(&self, a: &Term, b: &Term) -> f64 {
        if a.axis != b.axis {
            return f64::INFINITY;
        }
        (a.theta.iter().zip(&b.theta).zip(&self.sp.set.grid)).fold(0.0, |m, ((a, b), n)| {
            let d = (a - b).abs();
            fs_spec::fmax(m, (d - d.round()).abs() * *n as f64)
        })
    }

    /// The steps of all currents, charges and unknowns N at the instant of `t`, and what moves
    /// it. `w`: the waveform of the devices; `others`: events close by; `moved`: how far the control of
    /// `t` is off without it.
    fn leap(
        &mut self,
        w: &Spec,
        side: &Side,
        (t, others): (&Term, &[&Term]),
        held: &[Held],
        moved: Option<&[f64]>,
    ) -> Result<Found, Why> {
        let laws = Laws {
            all: self.all_laws(),
            held: held.to_vec(),
        };
        let (nn, nr) = (self.nl.len(), self.rows.len());
        let per = |t: &Term| t.moved_by(nn);
        let by = per(t);
        let size = |v: &[f64]| v.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        let at_once: Vec<_> = others.iter().map(|o| self.at_one_time(t, o)).collect();
        let same: Vec<bool> = at_once.iter().map(Option::is_some).collect();
        // moved by the same thing: one event
        let one: Vec<bool> = at_once.iter().map(|o| *o == Some(true)).collect();
        let grid = &self.sp.set.grid.clone();
        let far = (others.iter().zip(&same))
            .filter(|(_, s)| **s)
            .fold(fs_spec::fmax(BESIDE, 2.0 * t.wide), |m, (o, _)| {
                fs_spec::fmax(m, 2.0 * o.wide)
            });
        let beside = |hb: &Self, v: &Spec, d: f64| {
            let mut th = t.theta.clone();
            th[t.axis] += d / grid[t.axis] as f64;
            hb.at_theta(v, &th)
        };
        let slow = |hb: &Self, d: f64| -> Vec<f64> {
            let v = beside(hb, &side.slow, d);
            let moved = moved.into_iter().flatten().copied();
            v.iter()
                .zip(moved.chain(std::iter::repeat(0.0)))
                .map(|(v, m)| v + m)
                .collect()
        };
        let mut sample = 0;
        for (th, &n) in t.theta.iter().zip(grid) {
            let th = th - th.floor();
            sample = sample * n + ((th * n as f64).floor() as usize).min(n - 1);
        }
        // both sides are those of the events
        let mut own = vec![0.0; nr];
        for t in (others.iter().zip(&same))
            .filter(|o| *o.1)
            .map(|o| *o.0)
            .chain([t])
        {
            for r in t.rows.iter().filter(|r| !r.2) {
                own[r.0] += r.1 * t.size;
            }
        }
        let own = (t.wide <= SHARP).then_some(&own[..]);
        // What is steep without a jump ends where it no longer changes the circuit: a switch that
        // is open to 1 megohm still holds a node. So the places move away from it until the step
        // stays the same (its current as the samples have it does not tell: a closed switch makes
        // much of any ripple), but not as far as the next event.
        let most = (others.iter().zip(&same))
            .filter(|o| !o.1)
            .fold(4.0, |m, (o, _)| fs_spec::fmin(m, 0.5 * self.distance(t, o)));
        let mut best: Option<(f64, f64, Beside)> = None;
        let mut before: Option<Beside> = None;
        let mut far = far;
        loop {
            let raw = [beside(self, w, -far), beside(self, w, far)];
            let ends = [slow(self, -far), slow(self, far)];
            let now = self.both(&laws, sample, side, (raw, ends), own, t.axis);
            if t.wide <= SHARP {
                best = Some((0.0, far, now?));
                break;
            }
            if let Ok(now) = now {
                if let Some(b) = &before {
                    let change = size(&sub(&now.d, &b.d));
                    let off = if change > 0.0 {
                        change / size(&now.d)
                    } else {
                        0.0
                    };
                    if best.as_ref().is_none_or(|b| off < b.0) {
                        best = Some((off, far, now.clone()));
                    }
                }
                before = Some(now);
            }
            far *= 2.0;
            if far > most || best.as_ref().is_some_and(|b| b.0 <= SETTLED) {
                break;
            }
        }
        let Some((
            off,
            far,
            Beside {
                below,
                lo,
                above,
                hi,
                d,
            },
        )) = best
        else {
            return Err(Why::Lost);
        };
        if off > STAYS {
            return Err(Why::Lost);
        }
        // the time samples count what is outside of their interval
        if t.wide > SHARP {
            let at = [-t.at, 1.0 - t.at];
            let raw = at.map(|d| beside(self, w, d));
            let ends = at.map(|d| slow(self, d));
            let all = self.both(&laws, sample, side, (raw, ends), None, t.axis)?;
            if size(&sub(&all.d, &d)) > STAYS * size(&d) {
                return Err(Why::Wide);
            }
        }
        // which side the control is on has no answer where it jumps with the instant
        let x: Vec<f64> = (above.iter().zip(&below))
            .map(|(a, b)| 0.5 * (a + b))
            .collect();
        // (of a steep law without a jump, what moves the edge by less than its width does not decide it)
        let least = 1e-9 * size(&x);
        let by: Vec<f64> = (by.iter().zip(&d))
            .map(|(b, d)| {
                let inside = t.wide > SHARP && (b * d).abs() <= far * t.share;
                if d.abs() > least && inside { 0.0 } else { *b }
            })
            .collect();
        let jumps = |by: &[f64]| {
            let sum = |x: &[f64]| (by.iter().zip(x)).fold(0.0, |s, (b, x)| s + (b * x).abs());
            let moved: f64 = by.iter().zip(&d).map(|(b, d)| b * d).sum();
            moved.abs() > 1e-9 * fs_spec::fmax(sum(&d), sum(&x))
        };
        if jumps(&by) {
            return Err(Why::Control);
        }
        // is its control on both sides of the place where the waveform has it on its step?
        let passes = |hb: &Self, o: &Term| {
            let x = hb.at_theta(w, &o.theta);
            let of = |v: &[f64]| -> f64 {
                (per(o).iter().zip(v).zip(&x))
                    .map(|((b, v), x)| b * (v - x))
                    .sum()
            };
            of(&below) * of(&above) < 0.0
        };
        if !passes(self, t) {
            // another event that moves it at once decides when it switches
            let (own, z) = (per(t), &side.z);
            let fed = others.iter().zip(&one).any(|(o, one)| {
                let step = |z: &Vec<f64>| -> f64 {
                    (o.rows.iter().filter(|r| !r.2)).map(|r| z[r.0] * r.1).sum()
                };
                let by: f64 = own.iter().zip(z).map(|(b, z)| b * step(z)).sum();
                !one && (by * o.size).abs() > HARDLY
            });
            if fed || moved.is_some() {
                return Err(Why::Control);
            }
            // Else the waveform has a remainder there of a step that is cut off behind the last line,
            // and the devices do not: the control is on its place at the instant.
            let at = self.at_theta(w, &t.theta);
            let off: Vec<f64> = (own.iter().zip(&at).zip(&x))
                .map(|((b, at), x)| if *b == 0.0 { 0.0 } else { at - x })
                .collect();
            return self.leap(w, side, (t, others), held, Some(&off));
        }
        let (mut follow, mut clash) = (Vec::new(), Vec::new());
        for (k, o) in others.iter().enumerate() {
            if one[k] {
                follow.push(k);
                continue;
            }
            let close = self.distance(t, o) <= NEAR;
            let flips = close
                && o.rows.iter().filter(|r| !r.2).any(|&(r, m, _)| {
                    let i = |a: &All| -> f64 {
                        let own = a.own.iter().filter(|w| (w.0, w.1) == (o.inst, r));
                        own.map(|w| w.2).sum()
                    };
                    m != 0.0 && (i(&hi) - i(&lo)) / (m * o.size) > 0.5
                });
            let flips = flips || jumps(&per(o)) && passes(self, o);
            if flips && jumps(&per(o)) {
                follow.push(k);
            } else if same[k] {
                clash.push(k);
            } else if flips {
                return Err(Why::Other(o.inst));
            }
        }
        let mut rows: Vec<(usize, f64, bool)> = Vec::new();
        for (charge, a, b) in [(false, &lo.i, &hi.i), (true, &lo.q, &hi.q)] {
            let steps = a.iter().zip(b).map(|(a, b)| b - a).enumerate();
            rows.extend(steps.filter(|s| s.1 != 0.0).map(|(r, s)| (r, s, charge)));
        }
        let some = |v: Vec<f64>| v.into_iter().enumerate().filter(|v| v.1 != 0.0).collect();
        let slopes = [(&below, &lo), (&above, &hi)];
        let slopes = slopes.map(|(x, all)| side.currents(&self.entries, x, all).1);
        Ok(Found {
            slopes,
            rows,
            by: some(by),
            leap: Leap {
                v: some(d),
                sample,
                sides: [below, above],
            },
            follow,
            clash,
        })
    }

    /// The unknowns and devices at two places `raw` around an instant, where the slow part is `ends`.
    /// The steps of the devices' currents there have to be those of the events, `own`.
    fn both(
        &mut self,
        laws: &Laws,
        sample: usize,
        side: &Side,
        (raw, ends): ([Vec<f64>; 2], [Vec<f64>; 2]),
        own: Option<&[f64]>,
        axis: usize,
    ) -> Result<Beside, Why> {
        let [a, b] = [0, 1].map(|q| self.all_at(laws, sample, &raw[q]));
        let (a, b) = a.zip(b).ok_or(Why::Lost)?;
        if let Some(own) = own {
            let most = own.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
            let same = |(r, own): (usize, &f64)| (b.i[r] - a.i[r] - own).abs() <= 1e-2 * most;
            if !own.iter().enumerate().all(same) {
                return Err(Why::Lost);
            }
        }
        // every side by itself, from what the devices have there
        let [ra, rb] = raw;
        let below = self.beside(laws, sample, side, ((ra, a), &ends[0]))?;
        let above = self.beside(laws, sample, side, ((rb, b), &ends[1]))?;
        let two = (below, above);
        let ((below, lo), (above, hi)) = self.together(laws, sample, side, (two, &ends), axis)?;
        // Is a node whose capacitance is left out there at once, on both sides? Its charge changes as
        // fast as the highest line shows it.
        let most =
            |x: &[f64]| (side.caps.iter()).fold(0.0, |m, c| fs_spec::fmax(m, x[c.node].abs()));
        let d = sub(&above, &below);
        let (mut late, mut held) = (false, true);
        for (q, (x, all)) in [(&below, &lo), (&above, &hi)].into_iter().enumerate() {
            if side.caps.is_empty() {
                break;
            }
            let mut end = ends[q].clone();
            for c in &side.caps {
                let i: f64 = c.to.iter().map(|&(n, wc)| wc * d[n]).sum();
                let i = i + side.top * (hi.q[c.row] - lo.q[c.row]);
                (end.iter_mut().zip(&side.z)).for_each(|(e, z)| *e -= z[c.row] * i);
            }
            let then = self.beside(laws, sample, side, ((x.clone(), all.clone()), &end))?;
            // (a node that this event does not move: rounding)
            let step = fs_spec::fmax(most(&d), 1e-9 * most(x));
            let back = sub(&then.0, x);
            late |= most(&back) > LATE * step;
            held &= (side.caps.iter())
                .all(|c| back[c.node].abs() + 1e-9 * step > KEEPS * d[c.node].abs());
        }
        if late {
            return Err(if held { Why::Held } else { Why::Slow });
        }
        // (not what the unknowns move by on the way itself)
        let d = sub(&sub(&above, &ends[1]), &sub(&below, &ends[0]));
        Ok(Beside {
            below,
            lo,
            above,
            hi,
            d,
        })
    }

    /// One side of an instant: `x + z (y(x) - m x) = slow` ([`Side`]), from `x` with its devices.
    fn beside(
        &mut self,
        laws: &Laws,
        sample: usize,
        side: &Side,
        ((mut x, mut all), slow): ((Vec<f64>, All), &[f64]),
    ) -> Result<(Vec<f64>, All), Why> {
        let nn = self.nl.len();
        let size = |v: &[f64]| v.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        let mut before = f64::INFINITY;
        for _ in 0..STEPS {
            let z = &side.z;
            let (y, slopes) = side.currents(&self.entries, &x, &all);
            let mut jac = vec![0.0; nn * nn];
            for (e, m) in self.entries.iter().zip(&slopes) {
                for n in 0..nn {
                    jac[n * nn + e.n] += z[n][e.r] * m;
                }
            }
            let mut f: Vec<f64> = (0..nn)
                .map(|n| x[n] - slow[n] + z[n].iter().zip(&y).map(|(z, y)| z * y).sum::<f64>())
                .collect();
            (0..nn).for_each(|n| jac[n * nn + n] += 1.0);
            super::dense::Lu::new(jac, nn)
                .map_err(|_| Why::Lost)?
                .solve(&mut f);
            // shorter where a device has no value
            let mut part = 1.0;
            (x, all) = loop {
                let next: Vec<f64> = x.iter().zip(&f).map(|(x, f)| x - part * f).collect();
                if let Some(all) = self.all_at(laws, sample, &next) {
                    break (next, all);
                }
                part *= 0.5;
                if part < 1e-9 {
                    return Err(Why::Lost);
                }
            };
            let (step, whole) = (size(&f), size(&x));
            if step.is_nan() {
                return Err(Why::Lost);
            }
            if step <= 1e-12 * whole || (step <= 1e-7 * whole && step >= 0.5 * before) {
                return Ok((x, all));
            }
            before = step;
        }
        Err(Why::Lost)
    }

    /// Both sides together. Where the currents have the step `[y]`, a capacitor's voltage (a coil's
    /// current) begins to move with `K = -rise [y]`: a bend, which lines up to `n` do not reach. A
    /// bend `K` has the line `-K / (T w_k^2)` at every `k`, so they are `K / (pi w_1) sum_(k > n)
    /// 1 / k^2` beside it, and `sum 1 / k^2 = 1 / (n + 1/2)` nearly. (And `z`, taken at `s` instead of
    /// infinity, lets `rise / s` of the step through.)
    #[allow(clippy::type_complexity)]
    fn together(
        &mut self,
        laws: &Laws,
        sample: usize,
        side: &Side,
        ((mut lo, mut hi), ends): (((Vec<f64>, All), (Vec<f64>, All)), &[Vec<f64>; 2]),
        axis: usize,
    ) -> Result<((Vec<f64>, All), (Vec<f64>, All)), Why> {
        let nn = self.nl.len();
        let set = &self.sp.set;
        let n = set.reach[axis];
        let first = 2.0 * std::f64::consts::PI * set.base[axis].abs();
        let bend = 1.0 / (std::f64::consts::PI * first * (f64::from(n) + 0.5));
        let by = [-1.0, 1.0].map(|q| bend + q * 0.5 / side.s);
        let size = |v: &[f64]| v.iter().fold(0.0, |m, v| fs_spec::fmax(m, v.abs()));
        let mut before = f64::INFINITY;
        for _ in 0..STEPS {
            let mut f = vec![0.0; 2 * nn];
            let mut jac = vec![0.0; 4 * nn * nn];
            for (q, (x, all)) in [&lo, &hi].into_iter().enumerate() {
                let (y, slopes) = side.currents(&self.entries, x, all);
                let way = [-1.0, 1.0][q];
                for n in 0..nn {
                    let at = q * nn + n;
                    f[at] += x[n] - ends[q][n];
                    jac[at * 2 * nn + at] += 1.0;
                    for (r, y) in y.iter().enumerate() {
                        f[at] += side.z[n][r] * y;
                        for (o, by) in by.iter().enumerate() {
                            f[o * nn + n] -= way * by * side.rise[n][r] * y;
                        }
                    }
                    for (e, m) in self.entries.iter().zip(&slopes) {
                        jac[at * 2 * nn + q * nn + e.n] += side.z[n][e.r] * m;
                        for (o, by) in by.iter().enumerate() {
                            jac[(o * nn + n) * 2 * nn + q * nn + e.n] -=
                                way * by * side.rise[n][e.r] * m;
                        }
                    }
                }
            }
            (super::dense::Lu::new(jac, 2 * nn).map_err(|_| Why::Lost)?).solve(&mut f);
            let mut part = 1.0;
            loop {
                let next = |x: &[f64], f: &[f64]| -> Vec<f64> {
                    x.iter().zip(f).map(|(x, f)| x - part * f).collect()
                };
                let (a, b) = (next(&lo.0, &f[..nn]), next(&hi.0, &f[nn..]));
                let all = (self.all_at(laws, sample, &a)).zip(self.all_at(laws, sample, &b));
                if let Some((p, q)) = all {
                    (lo, hi) = ((a, p), (b, q));
                    break;
                }
                part *= 0.5;
                if part < 1e-9 {
                    return Err(Why::Lost);
                }
            }
            let (step, whole) = (size(&f), fs_spec::fmax(size(&lo.0), size(&hi.0)));
            if step.is_nan() {
                return Err(Why::Lost);
            }
            if step <= 1e-12 * whole || (step <= 1e-7 * whole && step >= 0.5 * before) {
                return Ok((lo, hi));
            }
            before = step;
        }
        Err(Why::Lost)
    }

    /// The unknowns N at a place of the period.
    fn at_theta(&self, v: &Spec, theta: &[f64]) -> Vec<f64> {
        let e: Vec<C64> = (self.sp.set.lines.iter())
            .map(|l| turn(&l.k, theta))
            .collect();
        (v.iter())
            .map(|v| {
                (v.iter().zip(&e))
                    .map(|(v, e)| v.re * e.re - v.im * e.im)
                    .sum()
            })
            .collect()
    }

    /// All devices at the unknowns `x`, from the states of `sample`.
    fn all_at(&mut self, laws: &Laws, sample: usize, x: &[f64]) -> Option<All> {
        let left = std::cell::Cell::new(1);
        let nr = self.rows.len();
        let h = (self.here(&laws.all, (sample, &left), 0.0, x.to_vec())).ok()?;
        let mut held = Vec::with_capacity(laws.held.len());
        for (inst, at) in &laws.held {
            let mut x = x.to_vec();
            at.iter().for_each(|&(n, v)| x[n] = v);
            left.set(1);
            let h = self.here(&laws.all, (sample, &left), 0.0, x).ok()?;
            held.push((*inst, h));
        }
        let mut o = All {
            i: vec![0.0; nr],
            q: vec![0.0; nr],
            g: vec![0.0; self.entries.len()],
            c: vec![0.0; self.entries.len()],
            own: Vec::new(),
        };
        let n = h.i.len() / 2;
        let rows = (laws.all.iter()).flat_map(|l| l.rows.iter().map(move |r| (l, r)));
        let (mut c, nc) = (0, h.g.len() / 2);
        for (k, (l, (r, mat, _))) in rows.enumerate() {
            let h = (held.iter().find(|o| o.0 == l.inst)).map_or(&h, |o| &o.1);
            o.i[*r] += h.i[k];
            o.q[*r] += h.i[n + k];
            o.own.push((l.inst, *r, h.i[k]));
            for &(_, col) in mat {
                let e = self.entries.iter().position(|e| e.r == *r && e.n == col)?;
                o.g[e] += h.g[c];
                o.c[e] += h.g[nc + c];
                c += 1;
            }
        }
        Some(o)
    }

    /// No answer for `t` where a small signal reaches its control.
    fn no_leap(&mut self, t: &Term, why: Why) -> usize {
        let why: String = match why {
            Why::Lost => {
                "voltages jump at the instant at which it switches, and their values just \
                          before and after it were not found, which a small signal needs; a small \
                          capacitance at the switched node helps"
                    .into()
            }
            Why::Wide => {
                "its law is so steep that it switches between two time samples, and voltages of \
                 other elements jump with it, which a small signal does not contain; a jump \
                 (if, u) in its place is taken, or a slope over several samples, or a small \
                 capacitance at the switched node"
                    .into()
            }
            Why::Slow | Why::Held => {
                "the charge of a small capacitance at a node that it switches takes about as long \
                 as the highest harmonic shows, and the voltages just before and after the instant \
                 were not found, which a small signal needs"
                    .into()
            }
            Why::Control => {
                "its own switching, or that of an element that drives it, moves its control at \
                             once, and no answer to a small signal was found there; a small \
                             capacitance at the control helps"
                    .into()
            }
            Why::Other(o) => format!(
                "{} switches almost at the same instant, and voltages jump there, which a small \
                 signal on .hb does not contain; a small capacitance between the two helps",
                self.p.circuit.instances[o as usize].name
            ),
        };
        self.between.refused.push(refused(t, why));
        self.between.refused.len() - 1
    }

    /// Where [`Hb::exact`] found nothing: the instants of the solution of `.hb` as they are, and no
    /// answer for a small signal that reaches one.
    pub(super) fn not_exact(&mut self, v: &Spec) -> Result<(), SimError> {
        self.look_at_edges(v, false);
        self.known()?;
        let more = self.between.refused.len();
        for (k, t) in (self.between.terms.iter_mut().filter(|t| t.jump)).enumerate() {
            t.open = Some(more + k);
            self.between.refused.push(refused(t, NOT_EXACT.into()));
        }
        Ok(())
    }
}

/// Both sides of an instant: the unknowns N and the devices, and the steps `d` of the unknowns.
#[derive(Clone)]
struct Beside {
    below: Vec<f64>,
    lo: All,
    above: Vec<f64>,
    hi: All,
    d: Vec<f64>,
}

/// Every device at one place: currents and charges per row, their slopes per entry, and
/// `(instance, row, current)`.
#[derive(Clone)]
struct All {
    i: Vec<f64>,
    q: Vec<f64>,
    g: Vec<f64>,
    c: Vec<f64>,
    own: Vec<(u32, usize, f64)>,
}
