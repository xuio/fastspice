//! Is the settled result of `.tran ... steady` that of the circuit?
//!
//! The stop rule compares periods made with the same steps and the same circuit, so it is blind to
//! an error that every period has. Two of them can be large where a resonance rings for many
//! periods: the integration rule detunes it, and the default inductor damping
//! (`Rpar = L * 1e12`, LTspice's) loads it. Both have a free upper bound ([`bounds`]). Only
//! where it is above `sstol` the run goes on from its settled state for a few more periods, with
//! half the steps and then without the damping. Nothing of these periods is in the output, the
//! statistics or the kept window.
//!
//! Judged are the signals the user gets ([`judged`]); an error of a millivolt of ripple at a node
//! nobody asked for is no news. Per period: mean, RMS without the mean, and the phasors of
//! the strongest harmonics, taken from the spectrum of the window's first period. The RMS alone is
//! not enough: a resonance that is detuned moves from one harmonic to the next and keeps its size.
//! From the first periods after the change [`fs_spec::steady::limit`] tells where a value has
//! arrived, or that it still moves. A size is given only for a value that has arrived: on a
//! resonator with a detector (time constants of 300 and 1000 periods) an extrapolation from 48
//! periods was wrong by factors of 2 to 10. For the same reason the check with the larger bound
//! runs first, and the other one only if the circuit has settled again.
//!
//! Before a message about a value that still moves the check goes on ([`LONGER`]). A regulated
//! converter wanders by 1e-4 for ever; [`limit`] takes that for the start of something slow and
//! stretches it 17 times. With nothing changed at all it warned in a quarter to half of the
//! stretches of 48 periods of two converters, in none of 192, which found every slow effect of 2 %
//! the 48 had found.
//!
//! The values are those of the output: with LTspice's modified trap every row is blended with its
//! neighbours, which takes 15 % off a harmonic with 8 steps per period.
//!
//! Not judged: a change far below `sstol` of the signal, such as an operating point that moves by
//! microvolts. The stop rule does not resolve it either.

use fs_spec::steady::{Limit, PROBE_BLOCKS, limit, longest};
use fs_spec::{fmax, fmin};

use crate::plan::{Plan, SaveCol};

/// A line of the spectrum counts from this part of the signal's largest one on: [`WARN`] of the
/// signal is then a tenth of the line. Lines followed per signal and in all.
const STRONG: f64 = 0.1;
const LINES: usize = 6;
const MAX_LINES: usize = 24;
/// Most values of the first period kept for its spectrum (32 MB), and its longest FFT.
const MAX_VALUES: usize = 1 << 22;
const MAX_FFT: usize = 1 << 16;
/// Periods per block of a check: a check takes [`PROBE_BLOCKS`] blocks, at most 48 periods and
/// about a quarter of the periods of the run.
const MAX_PER_BLOCK: u32 = 4;
/// A check that ends with a value that still moves goes on until it has so many times its periods.
const LONGER: usize = 4;
/// An effect above this part of the signal is a WARNING.
pub(crate) const WARN: f64 = 0.01;
/// The damping is named (NOTICE) from this part on.
pub(crate) const NAME: f64 = 0.002;
/// The step advice aims at this part.
const AIM: f64 = 0.25 * WARN;

/// The change a check runs with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum What {
    HalfStep,
    NoDamping,
}

/// The signals the user gets, as indices into `idx` (unknowns): the saved voltages and branch
/// currents; all of them when only device currents are saved, which can depend on any.
fn judged(p: &Plan, idx: &[u32]) -> Vec<u32> {
    fn unknowns(s: &SaveCol, own: &mut Vec<u32>) {
        match s {
            SaveCol::Unk(u) | SaveCol::UnkProbe(u, _) => own.push(*u),
            SaveCol::Lin(l) => own.extend(l.iter().map(|x| x.1)),
            SaveCol::Sum(l) => l.iter().for_each(|s| unknowns(s, own)),
            _ => {}
        }
    }
    let mut own = Vec::new();
    p.saves.iter().for_each(|s| unknowns(s, &mut own));
    own.sort_unstable();
    let all = 0..idx.len() as u32;
    let k: Vec<u32> = (all.clone())
        .filter(|&k| own.binary_search(&idx[k as usize]).is_ok())
        .collect();
    if k.is_empty() { all.collect() } else { k }
}

/// The first period of the window: `x.len() / t.len()` signals per point.
#[derive(Clone, Debug, Default)]
struct First {
    t: Vec<f64>,
    x: Vec<f64>,
}

impl First {
    /// The strongest lines of `n` signals over `period` from the first point on: harmonic,
    /// signal, amplitude over the signal's AC size. `floor`: the least amplitude that counts.
    fn lines(&self, n: usize, period: f64, floor: impl Fn(usize) -> f64) -> Vec<(usize, f64)> {
        let mut out: Vec<(usize, f64)> = Vec::new();
        let len = fs_dsp::fft::next_pow2(2.0 * self.t.len() as f64, 64, MAX_FFT);
        let t1 = self.t[0] + period * (len - 1) as f64 / len as f64;
        for i in 0..n {
            let y: Vec<f64> = self.x.iter().skip(i).step_by(n).copied().collect();
            let w = fs_dsp::spectrum::Window::Rect;
            let mag = fs_dsp::spectrum::spectrum(&self.t, &y, len, w, self.t[0], t1).mag;
            let ac = mag[1..].iter().fold(0.0, |a, v| a + v * v).sqrt();
            let top = mag[1..].iter().fold(0.0, |a, &v| fmax(a, v));
            if top <= floor(i) {
                continue;
            }
            let mut mine: Vec<(usize, f64)> = (1..len / 2)
                .filter(|&k| mag[k] >= STRONG * top)
                .map(|k| (k, mag[k] / ac))
                .collect();
            mine.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
            for &(k, a) in mine.iter().take(LINES) {
                match out.iter_mut().find(|l| l.0 == k) {
                    Some(l) => l.1 = fmax(l.1, a),
                    None => out.push((k, a)),
                }
            }
        }
        out.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        out.truncate(MAX_LINES);
        out
    }
}

/// Upper bounds of the relative effect on a resonance whose time constant is `n` periods:
/// `step`: sum of [`fs_spec::steady::step_error`] over a period; the damping: `Rpar = L * 1e12`
/// has the quality factor `1e12 / omega`, a time constant of `n` periods is `Q = pi n`, and the
/// decay rates add.
fn bounds(n: f64, step: f64, omega: f64) -> [f64; 2] {
    [
        n * step,
        std::f64::consts::PI * n * omega / fs_dev::linear::LRPAR_PER_HENRY,
    ]
}

/// An inductor with the default damping: instance, terminals, conductance.
#[derive(Clone, Copy, Debug)]
struct Damped {
    inst: u32,
    a: usize,
    c: usize,
    g: f64,
}

fn damped(p: &Plan) -> Vec<Damped> {
    if !fs_dev::linear::lrpar_default(&p.circuit) {
        return Vec::new();
    }
    let i = p.inds.inst.iter().zip(&p.inds.l);
    i.filter_map(|(&inst, &l)| {
        let x = &p.circuit.instances[inst as usize];
        let own = x.params.iter().any(|q| q.key == "rpar");
        (!own && l > 0.0).then(|| Damped {
            inst,
            a: x.terminals[0] as usize,
            c: x.terminals[1] as usize,
            g: 1.0 / (l * fs_dev::linear::LRPAR_PER_HENRY),
        })
    })
    .collect()
}

/// Values per period of the signals, summed in blocks of periods. The integrals are those of the
/// straight lines between the points.
#[derive(Clone, Debug)]
struct Meter {
    /// The lines, as multiples of `1 / period`.
    lines: Vec<f64>,
    /// A clock of the circuit's own: its period is not exact, only amplitudes count.
    own: bool,
    t0: f64,
    period: f64,
    per_block: u32,
    done: u32,
    t: f64,
    x: Vec<f64>,
    /// Signals at the start of the open period.
    x0: Vec<f64>,
    /// `exp(-j w t)` of every line at `t`.
    e: Vec<[f64; 2]>,
    /// Open period, open block, finished blocks: per signal mean, RMS, re and im of each line, and
    /// the mean of the signal times `t / period - 1/2`.
    acc: Vec<f64>,
    sum: Vec<f64>,
    blocks: Vec<Vec<f64>>,
    peak: Vec<f64>,
    /// Sum of the step errors.
    step: f64,
}

impl Meter {
    fn new(lines: Vec<f64>, own: bool, period: f64, per_block: u32, t: f64, x: &[f64]) -> Meter {
        let n = x.len() * (3 + 2 * lines.len());
        Meter {
            e: vec![[1.0, 0.0]; lines.len()],
            lines,
            own,
            t0: t,
            period,
            per_block,
            done: 0,
            t,
            x: x.to_vec(),
            x0: x.to_vec(),
            acc: vec![0.0; n],
            sum: vec![0.0; n],
            blocks: Vec::new(),
            peak: x.iter().map(|v| v.abs()).collect(),
            step: 0.0,
        }
    }

    fn stride(&self) -> usize {
        3 + 2 * self.lines.len()
    }

    /// The signals run straight to `x` at `t`.
    fn advance(&mut self, t: f64, x: &[f64], slack: f64) {
        loop {
            let end = self.t0 + f64::from(self.done + 1) * self.period;
            if end > t + slack {
                break;
            }
            let xc = crate::steady::between(self.t, &self.x, t, x, end);
            self.segment(fmin(end, t), &xc);
            self.end_period();
        }
        if t > self.t {
            self.segment(t, x);
        }
    }

    fn segment(&mut self, t: f64, x: &[f64]) {
        let h = t - self.t;
        if h <= 0.0 {
            return;
        }
        let w = 2.0 * std::f64::consts::PI / self.period;
        let at = t - (self.t0 + f64::from(self.done) * self.period);
        // (exp(-j w t) at the end - at the start) / (h w^2)
        let mut de = [[0.0; 2]; MAX_LINES];
        for ((d, e), k) in de.iter_mut().zip(&mut self.e).zip(&self.lines) {
            let w = w * k;
            let b = [fs_libm::cos(w * at), -fs_libm::sin(w * at)];
            let f = 1.0 / (h * w * w);
            *d = [(b[0] - e[0]) * f, (b[1] - e[1]) * f];
            *e = b;
        }
        let (s, m) = (self.stride(), self.lines.len());
        for (i, acc) in self.acc.chunks_exact_mut(s).enumerate() {
            let (a, b) = (self.x[i], x[i]);
            let (a1, b1) = (a - self.x0[i], b - self.x0[i]);
            let (s1, s2) = fs_spec::steady::segment(a1, b1, h);
            acc[0] += s1;
            acc[1] += s2;
            acc[s - 1] += h * (0.5 * (a1 + b1) * (at - h) + h * (a1 / 6.0 + b1 / 3.0));
            for (z, d) in acc[2..].chunks_exact_mut(2).zip(&de[..m]) {
                z[0] += (b - a) * d[0];
                z[1] += (b - a) * d[1];
            }
            self.peak[i] = fmax(self.peak[i], b.abs());
        }
        self.x.copy_from_slice(x);
        self.t = t;
    }

    fn end_period(&mut self) {
        let (s, per) = (self.stride(), self.period);
        for i in 0..self.x.len() {
            let r = i * s..(i + 1) * s;
            let (acc, sum) = (&mut self.acc[r.clone()], &mut self.sum[r]);
            let mean = acc[0] / per;
            sum[0] += self.x0[i] + mean;
            sum[1] += fmax(acc[1] / per - mean * mean, 0.0).sqrt();
            sum[s - 1] += acc[s - 1] / (per * per) - 0.5 * mean;
            let jump = self.x[i] - self.x0[i];
            for (j, k) in self.lines.iter().enumerate() {
                let w = 2.0 * std::f64::consts::PI / per * k;
                let z = [
                    2.0 / per * acc[2 + 2 * j],
                    2.0 / per * (acc[3 + 2 * j] + jump / w),
                ];
                if self.own {
                    sum[2 + 2 * j] += abs(z);
                } else {
                    sum[2 + 2 * j] += z[0];
                    sum[3 + 2 * j] += z[1];
                }
            }
            acc.fill(0.0);
        }
        self.x0.copy_from_slice(&self.x);
        self.e.fill([1.0, 0.0]);
        self.done += 1;
        if self.done % self.per_block == 0 {
            let f = 1.0 / f64::from(self.per_block);
            self.blocks.push(self.sum.iter().map(|v| v * f).collect());
            self.sum.fill(0.0);
        }
    }

    /// Blocks of `n` times the length.
    fn join(&mut self, n: usize) {
        let mean = |c: &[Vec<f64>]| {
            let sum = |k: usize| c.iter().map(|b| b[k]).sum::<f64>() / c.len() as f64;
            (0..c[0].len()).map(sum).collect()
        };
        self.blocks = self.blocks.chunks_exact(n).map(mean).collect();
        self.per_block *= n as u32;
    }

    /// Quantity `q` of signal `i` in block `b`: 0 mean, 1 RMS, 2.. the lines. A signal that still
    /// drifts by `d` per period has a ramp in every period, with the RMS `d / sqrt(12)` and the
    /// lines `j d / (pi k)`. That is the rest of the settling and no ripple: it is taken out, or
    /// its end would look like an effect of the change on a ripple of microvolts.
    fn value(&self, b: usize, i: usize, q: usize) -> [f64; 2] {
        let s = i * self.stride();
        let v = &self.blocks[b];
        let (first, last) = (b.max(1) - 1, (b + 1).min(self.blocks.len() - 1));
        let apart = (last - first).max(1) as f64 * f64::from(self.per_block);
        let d = (self.blocks[last][s] - self.blocks[first][s]) / apart;
        match q {
            0 => [v[s], 0.0],
            1 => {
                let with = v[s + self.stride() - 1];
                let square = v[s + 1] * v[s + 1] - 2.0 * d * with + d * d / 12.0;
                [fmax(square, 0.0).sqrt(), 0.0]
            }
            // (of an own clock there are only amplitudes)
            _ if self.own => [v[s + 2 * q - 2], 0.0],
            _ => {
                let ramp = d / (std::f64::consts::PI * self.lines[q - 2]);
                [v[s + 2 * q - 2], v[s + 2 * q - 1] - ramp]
            }
        }
    }
}

fn abs(z: [f64; 2]) -> f64 {
    (z[0] * z[0] + z[1] * z[1]).sqrt()
}

/// The size of a value: the mean with its sign, the amplitude of a line.
fn size(q: usize, z: [f64; 2]) -> f64 {
    if q < 2 { z[0] } else { abs(z) }
}

/// How well the end of a value is known ([`Limit`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum End {
    Arrived,
    Rough,
    Open,
}

/// A value that depends on the change.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Found {
    signal: usize,
    q: usize,
    end: End,
    /// Before the change, and in the last quarter of the check.
    from: f64,
    to: f64,
    /// The effect (for steps: the error of the result) over the signal: measured, estimated, or the
    /// most that is possible, as `end` says.
    part: f64,
    /// The effect is more than `sstol` of the signal's largest value: below, the stop rule
    /// itself does not tell the difference, and the message is a NOTICE.
    large: bool,
}

impl Found {
    fn level(&self) -> &'static str {
        if self.large && self.part > WARN {
            "WARNING"
        } else {
            "NOTICE"
        }
    }
    /// What the reader should know of a small one.
    fn small(&self) -> &'static str {
        if self.large {
            ""
        } else {
            " (less than sstol of the signal's largest value: it matters only for this ripple)"
        }
    }
}

/// The largest effect of one check per [`End`], and the periods it took.
#[derive(Clone, Copy, Debug, Default)]
struct Outcome([Option<Found>; 3], u32);

impl Outcome {
    /// The best known effect above `level`.
    fn above(&self, level: f64) -> Option<Found> {
        let all = || self.0.iter().flatten().filter(|f| f.part > level);
        all().find(|f| f.large).or_else(|| all().next()).copied()
    }
    /// A value that counts still moved: by more than [`NAME`], or possibly by more than [`WARN`].
    fn moving(&self) -> bool {
        let [_, rough, open] = &self.0;
        rough.is_some_and(|f| f.large && f.part > NAME)
            || open.is_some_and(|f| f.large && f.part > WARN)
    }
}

/// An accepted point: time, integration order, output row without blend, the judged signals.
#[derive(Clone, Debug, Default)]
struct Point {
    t: f64,
    order: u32,
    plain: bool,
    x: Vec<f64>,
}

/// The checks of one run.
#[derive(Clone, Debug)]
pub(crate) struct Check {
    /// The first period of the window is not over yet.
    first: Option<First>,
    todo: Vec<What>,
    now: Option<What>,
    /// The running check goes on ([`LONGER`]).
    longer: bool,
    /// Periods simulated before the window; the longest time constant, periods.
    run: f64,
    n: f64,
    tol: f64,
    /// Step errors of a period for the fastest source, and that source as a harmonic.
    step: f64,
    fast: f64,
    gear: bool,
    slack: f64,
    /// The signals judged (indices into those of the stop rule), the absolute part of their
    /// tolerance, their values at the last point.
    sig: Vec<u32>,
    floor: Vec<f64>,
    /// Signals the output never blends.
    plain: Vec<bool>,
    /// The last two points; the later one waits for its right neighbour.
    prev: Point,
    cur: Point,
    /// The values of the output at a point.
    x: Vec<f64>,
    /// The last point of the loss integrals.
    t: f64,
    meter: Meter,
    /// The kept window from its second period on.
    base: Option<Meter>,
    /// Per signal and quantity, where the last check ended; None: it still moved, and the next
    /// check cannot judge it.
    ends: Vec<Option<[f64; 2]>>,
    /// Loss per inductor with the default damping: conductance times the integral of v^2.
    damped: Vec<Damped>,
    loss: Vec<f64>,
    v: Vec<f64>,
    half: Option<Outcome>,
    free: Option<Outcome>,
    /// Why a check did not end.
    failed: Vec<(What, String)>,
}

/// What [`Check::new`] knows of the run.
pub(crate) struct Start<'a> {
    pub plan: &'a Plan,
    /// Periods simulated so far; the clock, and whether it is the circuit's own.
    pub periods: f64,
    pub period: f64,
    pub own: bool,
    /// Step errors of a period for the fastest source, `omega` of that.
    pub step: f64,
    pub omega: f64,
    pub tol: f64,
    pub gear: bool,
    /// The unknowns the stop rule judges, the absolute part of their tolerance.
    pub idx: &'a [u32],
    pub floor: &'a [f64],
    pub slack: f64,
}

/// What [`Check::point`] knows of an accepted point: `x` the signals of the stop rule, `full` all
/// unknowns, `plain`: its output row is not blended (a breakpoint, a located switch flip).
pub(crate) struct At<'a> {
    pub t: f64,
    pub order: u32,
    pub plain: bool,
    pub x: &'a [f64],
    pub full: &'a [f64],
}

impl Check {
    /// At the start of the kept window, `full`: all unknowns.
    pub fn new(s: &Start, t: f64, full: &[f64]) -> Box<Check> {
        let sig = judged(s.plan, s.idx);
        let x: Vec<f64> = (sig.iter())
            .map(|&k| full[s.idx[k as usize] as usize])
            .collect();
        let list = damped(s.plan);
        Box::new(Check {
            first: Some(First {
                t: vec![t],
                x: x.clone(),
            }),
            todo: Vec::new(),
            now: None,
            longer: false,
            run: s.periods,
            n: longest(s.periods, s.tol),
            tol: s.tol,
            step: s.step,
            fast: s.omega * s.period / (2.0 * std::f64::consts::PI),
            gear: s.gear,
            slack: s.slack,
            floor: sig.iter().map(|&k| s.floor[k as usize]).collect(),
            meter: Meter::new(Vec::new(), s.own, s.period, 1, t, &x),
            plain: (sig.iter())
                .map(|&k| {
                    let u = s.idx[k as usize] as usize;
                    let name: &str = &s.plan.unk_name[u];
                    s.gear || s.plan.meta.vsource_nodes.iter().any(|n| n == name)
                })
                .collect(),
            prev: Point::default(),
            cur: Point {
                t,
                order: 2,
                plain: true,
                x: x.clone(),
            },
            x,
            t,
            sig,
            base: None,
            ends: Vec::new(),
            loss: vec![0.0; list.len()],
            v: list.iter().map(|d| full[d.a] - full[d.c]).collect(),
            damped: list,
            half: None,
            free: None,
            failed: Vec::new(),
        })
    }

    /// The first period is over: the lines, and the checks whose bound is above the tolerance.
    /// A harmonic `k` has the step error `(k / fast)^3` times, counted with its share of the
    /// signal.
    fn select(&mut self, f: &First) {
        let period = self.meter.period;
        let lines = if f.t.len() < 2 {
            Vec::new()
        } else {
            f.lines(self.sig.len(), period, |i| self.floor[i])
        };
        let source = std::iter::once((self.fast, 1.0));
        let all = source.chain(lines.iter().map(|&(k, a)| (k as f64, a)));
        let worst = all.fold([0.0; 2], |w, (k, a)| {
            let r = k / self.fast;
            let omega = 2.0 * std::f64::consts::PI * k / period;
            let b = bounds(self.n, self.step * r * r * r, omega);
            [fmax(w[0], a * b[0]), fmax(w[1], a * b[1])]
        });
        if worst[0] > self.tol {
            self.todo.push(What::HalfStep);
        }
        if worst[1] > self.tol && !self.damped.is_empty() {
            self.todo.push(What::NoDamping);
            if worst[1] > worst[0] {
                self.todo.reverse();
            }
        }
        let m = &self.meter;
        self.meter = Meter::new(
            lines.iter().map(|l| l.0 as f64).collect(),
            m.own,
            period,
            1,
            m.t,
            &m.x,
        );
    }

    /// An accepted point. True: the check has its periods.
    pub fn point(&mut self, a: &At) -> bool {
        if self.first.is_none() && self.todo.is_empty() && self.now.is_none() {
            return false;
        }
        if self.now != Some(What::NoDamping) {
            for ((d, v), l) in self.damped.iter().zip(&mut self.v).zip(&mut self.loss) {
                let b = a.full[d.a] - a.full[d.c];
                *l += d.g * fs_spec::steady::segment(*v, b, a.t - self.t).1;
                *v = b;
            }
        }
        self.t = a.t;
        self.feed(Some((a.t, a.x)));
        std::mem::swap(&mut self.prev, &mut self.cur);
        (self.cur.t, self.cur.order, self.cur.plain) = (a.t, a.order, a.plain);
        self.cur.x.clear();
        self.cur.x.extend(self.sig.iter().map(|&k| a.x[k as usize]));
        self.now.is_some() && self.left() == 0
    }

    /// Gives the waiting point to the meter, blended with its neighbours (`next` on the right).
    fn feed(&mut self, next: Option<(f64, &[f64])>) {
        let (p, c) = (&self.prev, &self.cur);
        if c.t <= self.meter.t {
            return;
        }
        let (t, order) = (c.t, c.order);
        self.x.copy_from_slice(&c.x);
        if let Some((tn, xn)) = next.filter(|_| !c.plain) {
            // fs-out `modtrap`
            let w = (c.t - p.t) / (tn - p.t);
            for (i, x) in self.x.iter_mut().enumerate() {
                if !self.plain[i] {
                    let (y0, y2) = (p.x[i], xn[self.sig[i] as usize]);
                    *x = 0.5 * (*x + y0 + (y2 - y0) * w);
                }
            }
        }
        self.meters(t, order);
    }

    /// The meter goes on to the output values `self.x` at `t`.
    fn meters(&mut self, t: f64, order: u32) {
        let slack = fmax(self.slack, 1e-15 * t);
        if let Some(mut f) = self.first.take() {
            let end = self.meter.t0 + self.meter.period;
            let room = f.x.len() + self.x.len() <= MAX_VALUES;
            if room {
                f.t.push(t);
                f.x.extend_from_slice(&self.x);
            }
            if t < end - slack {
                self.meter.x.copy_from_slice(&self.x);
                self.meter.t = t;
                self.first = Some(f);
                return;
            }
            let xc = crate::steady::between(self.meter.t, &self.meter.x, t, &self.x, end);
            self.meter.x.copy_from_slice(&xc);
            self.meter.t = fmin(end, t);
            if !room {
                // too long a period for a spectrum: mean and RMS only
                f = First::default();
            }
            self.select(&f);
            if self.todo.is_empty() {
                return;
            }
        }
        let wh = 2.0 * std::f64::consts::PI * self.fast / self.meter.period * (t - self.meter.t);
        self.meter.step += fs_spec::steady::step_error(wh, order, self.gear);
        self.meter.advance(t, &self.x, slack);
    }

    /// Periods the running check still needs.
    pub fn left(&self) -> u32 {
        let looks = if self.longer { LONGER as u32 } else { 1 };
        (self.meter.per_block * PROBE_BLOCKS as u32 * looks).saturating_sub(self.meter.done)
    }

    fn per_block(&self) -> u32 {
        ((self.run / (4.0 * PROBE_BLOCKS as f64)) as u32).clamp(1, MAX_PER_BLOCK)
    }

    /// The next check, from the state at the last point; the one before it is judged, and may go on.
    pub fn next(&mut self) -> Option<What> {
        // the point at the end is a breakpoint, or as good as one
        self.feed(None);
        if self.now.is_some() {
            if self.longer {
                self.meter.join(LONGER);
            }
            let before = self.ends.clone();
            let (moving, unsure) = self.judge();
            if unsure && !self.longer {
                (self.longer, self.ends) = (true, before);
                return self.now;
            }
            self.longer = false;
            if moving {
                self.now = None;
                self.fail("the circuit had not settled again after the other check");
            }
        }
        self.now = (!self.todo.is_empty()).then(|| self.todo.remove(0));
        self.now?;
        let m = &self.meter;
        let new = Meter::new(
            m.lines.clone(),
            m.own,
            m.period,
            self.per_block(),
            m.t,
            &m.x,
        );
        let old = std::mem::replace(&mut self.meter, new);
        if self.base.is_none() {
            self.base = Some(old);
        }
        self.now
    }

    /// The running check and those after it end here. What a check found before it went on stands.
    pub fn fail(&mut self, why: &str) {
        if std::mem::take(&mut self.longer) {
            self.now = None;
        }
        for w in self.now.take().into_iter().chain(self.todo.drain(..)) {
            self.failed.push((w, why.to_string()));
        }
    }

    /// Judges the running check: whether the circuit still moves, and whether a message would be
    /// about a value that does.
    fn judge(&mut self) -> (bool, bool) {
        let (Some(what), Some(base)) = (self.now, &self.base) else {
            return (false, false);
        };
        let (m, quantities) = (&self.meter, 2 + base.lines.len());
        let long = self.n / f64::from(m.per_block);
        // the error left with half the step over that with the whole one: 1/4 when all steps halve
        let ratio = (m.step / f64::from(m.done)) / (base.step / f64::from(base.done));
        let level = match what {
            What::HalfStep => WARN,
            What::NoDamping => NAME,
        };
        let mut out = Outcome([None; 3], m.done);
        let mut ends = Vec::with_capacity(self.floor.len() * quantities);
        for i in 0..self.floor.len() {
            for q in 0..quantities {
                let nb = base.blocks.len();
                let mean = (0..nb).fold([0.0; 2], |a, b| {
                    let v = base.value(b, i, q);
                    [a[0] + v[0] / nb as f64, a[1] + v[1] / nb as f64]
                });
                let scatter = (0..nb).fold(0.0, |a, b| {
                    let v = base.value(b, i, q);
                    fmax(a, abs([v[0] - mean[0], v[1] - mean[1]]))
                });
                let rms = (0..nb).fold(0.0, |a, b| fmax(a, base.value(b, i, 1)[0]));
                let scale = if q == 0 {
                    base.peak[i]
                } else {
                    std::f64::consts::SQRT_2 * rms
                };
                // what the settled periods themselves differ by does not count
                let least = scatter + self.floor[i];
                let Some(from) = *self.ends.get(i * quantities + q).unwrap_or(&Some(mean)) else {
                    ends.push(None);
                    continue;
                };
                let z: Vec<[f64; 2]> = (0..m.blocks.len()).map(|b| m.value(b, i, q)).collect();
                let late = &z[z.len() - z.len() / 4..];
                let last = late.iter().fold([0.0; 2], |a, v| {
                    let n = late.len() as f64;
                    [a[0] + v[0] / n, a[1] + v[1] / n]
                });
                let tol = fmax(0.25 * level * scale, least);
                let off = |z| (size(q, z) - size(q, from)).abs();
                let (end, d) = match limit(&z, from, long, tol) {
                    Limit::At(e) => (End::Arrived, off(e)),
                    Limit::Rough(e) => (End::Rough, off(e)),
                    Limit::Open(left) => (End::Open, left + off(last)),
                };
                ends.push((end == End::Arrived).then_some(last));
                let d = match what {
                    What::HalfStep => d / (1.0 - fmin(ratio, 0.5)),
                    What::NoDamping => d,
                };
                if d.is_nan() || d <= least {
                    continue;
                }
                let f = Found {
                    signal: i,
                    q,
                    end,
                    from: size(q, from),
                    to: size(q, last),
                    part: d / scale,
                    large: d > self.tol * base.peak[i] + self.floor[i],
                };
                let slot = &mut out.0[end as usize];
                if slot.is_none_or(|o| (f.large, f.part) > (o.large, o.part)) {
                    *slot = Some(f);
                }
            }
        }
        self.ends = ends;
        match what {
            What::HalfStep => self.half = Some(out),
            What::NoDamping => self.free = Some(out),
        }
        let moving = out.moving();
        let unsure = out.above(WARN).is_some_and(|f| f.end != End::Arrived);
        (moving, unsure)
    }

    /// The equal steps that have the step error of the kept window.
    fn step(&self) -> f64 {
        let Some(b) = &self.base else { return 0.0 };
        let per = b.step / f64::from(b.done);
        let c = if self.gear { 3.0 } else { 12.0 };
        let omega = 2.0 * std::f64::consts::PI * self.fast / b.period;
        (c * per / (omega * omega * omega * b.period)).sqrt()
    }

    /// The value a finding is about, for the log.
    fn of(&self, f: &Found, name: &str) -> String {
        match f.q {
            0 => format!("the mean of {name}"),
            1 => format!("the AC RMS value of {name}"),
            q => {
                let hz = self.meter.lines[q - 2] / self.meter.period;
                format!("the amplitude of {name} at {hz:.4e} Hz")
            }
        }
    }

    /// Text for the end of the `Steady state:` line, and the messages.
    pub fn report(&self, p: &Plan, name: &dyn Fn(usize) -> String) -> (String, Vec<String>) {
        let (mut tail, mut out) = (String::new(), Vec::new());
        let pct = |x: f64| format!("{:.2} %", 100.0 * x);
        let moved = |f: &Found, n: u32| {
            format!(
                "{} went from {:.5e} to {:.5e} within {n} further periods, which are not in the output",
                self.of(f, &name(self.sig[f.signal] as usize)),
                f.from,
                f.to
            )
        };
        const UNKNOWN: &str = "and still moved, so the size of the error cannot be told from them";
        if let Some(o) = self.half {
            let h = self.step();
            match o.above(WARN) {
                Some(f) => {
                    let (size, to, why) = match f.end {
                        End::Arrived => (
                            format!(
                                "and stayed there: the error of the result is about {}",
                                pct(f.part)
                            ),
                            h * (AIM / f.part).sqrt(),
                            "for an error well below 1 %",
                        ),
                        // twice the effect is still below WARN with this step
                        End::Rough => (
                            UNKNOWN.to_string(),
                            h * (AIM / f.part).sqrt(),
                            "(a guess from how fast it moved)",
                        ),
                        End::Open => (UNKNOWN.to_string(), 0.5 * h, "(half of it)"),
                    };
                    out.push(format!(
                        "{}: lt:tran:steady: the settled result depends on the time step: with \
                         half the step {} {size}{}. Set a maximum time step of {to:.2e} s {why}, the \
                         4th number of .tran (now about {h:.2e} s), and compare",
                        f.level(),
                        moved(&f, o.1),
                        f.small()
                    ));
                }
                None => {
                    let n = o.1;
                    tail += &format!(
                        "; half the time step over {n} further periods showed no error above {}",
                        pct(WARN)
                    );
                }
            }
        }
        // what is only possible is no reason to name an inductor below WARN
        let free = self.free.and_then(|o| {
            o.above(WARN)
                .or_else(|| o.above(NAME).filter(|f| f.end != End::Open))
                .map(|f| (f, o.1))
        });
        if let Some((f, n)) = free {
            let worst = (0..self.loss.len())
                .fold(0, |a, k| if self.loss[k] > self.loss[a] { k } else { a });
            let d = self.damped[worst];
            let more = match self.damped.len() - 1 {
                0 => String::new(),
                n => format!(" (the largest loss of {} inductors with it)", n + 1),
            };
            let size = match f.end {
                End::Arrived => format!("and stayed there: the effect is about {}", pct(f.part)),
                _ => UNKNOWN.replace("error", "effect"),
            };
            out.push(format!(
                "{}: lt:tran:steady: the default damping of inductor {}, Rpar = L*1e12 = {:.3e} \
                 ohm{more}, changes the settled result: without it {} {size}{}. .options fs_lrpar=0 \
                 turns it off, Rpar= on the inductor sets your own; .ac has no such damping",
                f.level(),
                p.circuit.instances[d.inst as usize].name,
                1.0 / d.g,
                moved(&f, n),
                f.small()
            ));
        }
        for (w, why) in &self.failed {
            let (what, help) = match w {
                What::HalfStep => ("the time step", "run again with half the maximum time step"),
                What::NoDamping => (
                    "the default inductor damping",
                    "run again with .options fs_lrpar=0",
                ),
            };
            out.push(format!(
                "NOTICE: lt:tran:steady: whether {what} changes the settled result was not \
                 checked ({why}); in doubt {help} and compare"
            ));
        }
        (tail, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strongest_lines() {
        // signal 0: harmonics 1 and 98, signal 1: below the floor, signal 2: harmonic 7
        let mut f = First::default();
        for k in 0..=1000 {
            let t = f64::from(k) * 1e-3;
            let s = |h: f64| fs_libm::sin(2.0 * std::f64::consts::PI * h * t);
            f.t.push(t);
            f.x.extend([3.0 * s(1.0) + s(98.0) + 0.2 * s(5.0), 1e-9 * s(2.0), s(7.0)]);
        }
        let l = f.lines(3, 1.0, |_| 1e-6);
        let k: Vec<usize> = l.iter().map(|l| l.0).collect();
        assert_eq!(k, [7, 1, 98]);
        assert!((l[2].1 - 0.316).abs() < 0.02, "{l:?}");
    }

    /// The meter on a sampled signal against the numbers it is made of.
    #[test]
    fn meter_of_known_lines() {
        let per = 1e-6;
        let f = |t: f64| {
            let w = 2.0 * std::f64::consts::PI / per;
            let v = 5.0 + 0.3 * fs_libm::cos(3.0 * w * t) + 0.1 * fs_libm::sin(9.0 * w * t);
            // the third one drifts by 0.2 per period: its ripple is that of the first
            [v, 0.0, v + 0.2 * t / per]
        };
        let mut m = Meter::new(vec![3.0, 9.0], false, per, 2, 0.0, &f(0.0));
        // steps that do not end with the periods
        let h = per / 1000.37;
        for k in 1..4100 {
            let t = f64::from(k) * h;
            m.advance(t, &f(t), 1e-18);
        }
        assert_eq!((m.done, m.blocks.len()), (4, 2));
        for b in 0..2 {
            let near = |z: [f64; 2], re: f64, im: f64| {
                assert!(abs([z[0] - re, z[1] - im]) < 2e-4, "{b}: {z:?}");
            };
            near(m.value(b, 0, 0), 5.0, 0.0);
            for i in [0, 2] {
                near(m.value(b, i, 1), (0.5f64 * (0.09 + 0.01)).sqrt(), 0.0);
                near(m.value(b, i, 2), 0.3, 0.0);
                near(m.value(b, i, 3), 0.0, -0.1);
            }
            near(m.value(b, 1, 1), 0.0, 0.0);
        }
        assert!((m.peak[0] - 5.4).abs() < 0.05);
    }

    /// 1 uH, 10 MHz, 318 periods (Q = 1000): 1 Mohm across 63 kohm.
    #[test]
    fn bounds_of_a_resonator() {
        let n = 1000.0 / std::f64::consts::PI;
        let w = 2.0 * std::f64::consts::PI * 1e7;
        let e = 100.0 * fs_spec::steady::step_error(w * 1e-9, 2, false);
        let [step, damp] = bounds(n, e, w);
        assert!((step - 0.658).abs() < 1e-3, "{step}");
        assert!((damp - 0.0628).abs() < 1e-4, "{damp}");
        // a converter: 100 kHz, 200 periods
        let [_, damp] = bounds(200.0, 0.0, 2.0 * std::f64::consts::PI * 1e5);
        assert!(damp < fs_spec::steady::SSTOL);
    }
}
