//! Oscillators: `.hb f osc=V(a,b)`, the settled state of a circuit without a source that repeats.
//!
//! **Equations.** An ideal voltage source `A cos(2 pi f t)` across `a`, `b`, at the fundamental only
//! (open at every other line), makes the circuit a driven one, which the solver of `.hb` takes as it
//! is. The circuit oscillates by itself where that source carries no current:
//! `Y(A, f) = I_1 / A = 0`, two real equations for `A` and `f` (Ngoya, Suarez, Sommet, Quere, "Steady
//! State Analysis of Free or Forced Oscillators by Harmonic Balance and Stability Investigation of
//! Periodic and Quasi-Periodic Regimes", Int. J. Microwave and Millimeter-Wave Computer-Aided Eng.
//! 5(3), 1995). The state without oscillation is no solution, because `A` is given, and the phase is
//! that of the source: the fundamental of `V(a,b)` is a cosine.
//!
//! The source is a border of the linear part of line 1 ([`Hb::solve_line`]): the nonlinear solver
//! does not know about it.
//!
//! **Way.** Small signal: `Y` at the operating point over the frequencies around the one of the card,
//! `Im Y = 0` with `Re Y < 0` is where an oscillation grows. From there `A` goes up along
//! `Im Y = 0` until `Re Y` changes its sign, then Newton on both. The last solution is checked by the
//! caller without the source.
//!
//! **Does it hold?** With a slowly varying amplitude, `Y(A + d, f + df - j d'/(2 pi A)) = 0` gives
//! `d' ~ -(G_A B_f - B_A G_f) d` (Kurokawa, "Some Basic Characteristics of Broadband Negative
//! Resistance Oscillator Circuits", Bell Syst. Tech. J. 48(6), 1969): a negative bracket is a state
//! that is left at once. Fast deviations are not seen by it.

use fs_dev::api::Decline;
use fs_ir::{Analysis, Circuit};
use fs_lu::{C64, Scalar};

use super::fourier::mul;
use super::set::FreqSet;
use super::solve::{MAX_DENSE, Space, TIGHT, Wide};
use super::{Hb, MAX_SAMPLES, Spec, bad, fail};
use crate::ac::engine_err;
use crate::engine::Engine;
use crate::sim::{RunStats, SimError};

/// The search goes this far to both sides of the card's frequency.
const RANGE: f64 = 0.3;
/// Its points crowd around that frequency, from this distance on, so many per decade: a crystal's
/// resonance is narrow, and its frequency is known.
const NEAREST: f64 = 1e-7;
const PER_DECADE: usize = 24;
/// Where nothing starts in [`RANGE`]: so many times the card's frequency up and down. An amplifier with much
/// more gain than it needs starts far from where it ends.
const WIDE: f64 = 30.0;
/// The interval between two points is halved while the middle is off a straight line by this share.
const BENT: f64 = 0.1;
const MAX_POINTS: usize = 6000;
/// The first amplitude, in volts: below what any junction notices.
const FIRST: f64 = 1e-3;
const LARGEST: f64 = 1e6;
/// Newton in `(A, f)` ends below these relative steps, or when they no longer shrink below the
/// second pair.
const DONE: (f64, f64) = (1e-8, 1e-10);
const ENOUGH: (f64, f64) = (1e-5, 1e-7);
const MAX_STEPS: u32 = 30;
/// Starts that are followed, at most.
const MAX_STARTS: usize = 6;
/// The frequency may move by this share with twice the harmonics without a WARNING.
const MOVES: f64 = 1e-5;

/// The source at the fundamental.
#[derive(Clone, Copy, Debug)]
pub(super) struct Probe {
    nodes: (usize, usize),
    /// Peak value.
    amp: f64,
}

/// The nodes of `osc=`, and what does not go together with it.
pub(crate) fn oscillator(c: &Circuit) -> Result<Option<(u32, u32)>, Decline> {
    let card = (c.analyses.iter()).find_map(|a| match a {
        Analysis::Hb {
            osc: Some(o),
            tones,
            ..
        } => Some((o, tones.len())),
        _ => None,
    });
    let Some((osc, tones)) = card else {
        return Ok(None);
    };
    let no = |why: &str| {
        bad(
            "fs:hb:osc",
            format!(".hb osc={osc}: {why} is not supported yet"),
        )
    };
    if tones != 1 {
        return Err(no("an oscillator with further tones"));
    }
    if c.hb_net().is_some() {
        return Err(no(".net ... hb of an oscillator"));
    }
    if (c.analyses.iter()).any(|a| matches!(a, Analysis::Ac { hb: true, .. })) {
        return Err(no(".ac ... hb of an oscillator"));
    }
    if c.hb_save || c.hb_start.is_some() {
        return Err(no("save or start= of an oscillator"));
    }
    let inner = osc
        .strip_prefix('v')
        .and_then(|r| r.trim_start().strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'));
    let Some(inner) = inner else {
        return Err(bad(
            "fs:hb:osc",
            format!(".hb osc={osc}: a voltage V(node[,node]) is needed"),
        ));
    };
    let find = |n: &str| {
        crate::sweep::node(c, n).ok_or_else(|| {
            bad(
                "fs:hb:osc",
                format!(".hb osc={osc}: there is no node {}", n.trim()),
            )
        })
    };
    let mut it = inner.split(',');
    let a = find(it.next().unwrap_or_default())?;
    let b = it.next().map_or(Ok(0), find)?;
    if a == b || it.next().is_some() {
        return Err(bad(
            "fs:hb:osc",
            format!(".hb osc={osc}: a voltage between two nodes is needed"),
        ));
    }
    Ok(Some((a, b)))
}

/// A frequency at which the small-signal admittance is real.
#[derive(Clone, Copy, Debug)]
struct Start {
    f: f64,
    y: C64,
    /// `dY/d ln f`.
    slope: C64,
}

impl Start {
    /// Does a small oscillation grow here (module docs, `A -> 0`)?
    fn grows(&self) -> bool {
        self.y.re < 0.0 && self.slope.im > 0.0
    }
}

/// A solution with the source: amplitude, frequency, unknowns, admittance, sample states.
#[derive(Clone)]
struct Held {
    a: f64,
    f: f64,
    v: Spec,
    y: C64,
    states: Vec<Vec<f64>>,
}

impl Held {
    /// The straight line through two solutions, at amplitude `a`.
    fn line(p: &Held, h: &Held, a: f64) -> Held {
        let t = (a - h.a) / (h.a - p.a);
        let on = |p: f64, h: f64| h + t * (h - p);
        let v = (p.v.iter().zip(&h.v))
            .map(|(p, h)| {
                (p.iter().zip(h))
                    .map(|(p, h)| C64::new(on(p.re, h.re), on(p.im, h.im)))
                    .collect()
            })
            .collect();
        Held {
            a,
            f: on(p.f, h.f),
            v,
            ..h.clone()
        }
    }
}

/// Why a start leads nowhere.
enum Lost {
    /// The real part never changes its sign up to this amplitude.
    Unlimited(f64),
    /// No solution beyond this amplitude and frequency.
    At(f64, f64),
}

fn size(z: C64) -> f64 {
    fs_libm::hypot(z.re, z.im)
}

fn div(a: C64, b: C64) -> C64 {
    let d = b.re * b.re + b.im * b.im;
    let q = mul(a, C64::new(b.re, -b.im));
    C64::new(q.re / d, q.im / d)
}

/// Ten digits, without the zeros at the end.
fn digits(f: f64) -> f64 {
    format!("{f:.9e}").parse().unwrap_or(f)
}

/// The same set for another tone.
fn at_tone(set: &FreqSet, f: f64) -> FreqSet {
    match FreqSet::new(&[f], &set.order, set.maxorder, &[1]) {
        Ok(new) => new.on_grid(set.grid.clone()),
        Err(_) => set.clone(), // (one tone has no relations: not reached)
    }
}

/// The voltage that a current of 1 A makes; none at all is an error.
fn held(z: C64) -> Result<C64, SimError> {
    if size(z) > 0.0 {
        return Ok(z);
    }
    Err(fail(
        "osc=: a voltage source holds this voltage, so it cannot oscillate; name another node"
            .into(),
    ))
}

fn finite(z: C64) -> bool {
    z.re.is_finite() && z.im.is_finite()
}

/// `(a - b) / d`
fn slope(a: C64, b: C64, d: f64) -> C64 {
    C64::new((a.re - b.re) / d, (a.im - b.im) / d)
}

impl<E: Engine> Hb<'_, E> {
    /// The voltage across the probe in a solution of the matrix.
    fn across(nodes: (usize, usize), x: &[C64]) -> C64 {
        let at = |u: usize| if u == 0 { C64::ZERO } else { x[u - 1] };
        at(nodes.0).sub(at(nodes.1))
    }

    fn unit_current(&self, nodes: (usize, usize)) -> Vec<C64> {
        let mut b = vec![C64::ZERO; self.p.n];
        for (u, s) in [(nodes.0, 1.0), (nodes.1, -1.0)] {
            if u > 0 {
                b[u - 1].re = s;
            }
        }
        b
    }

    /// `A x = b` of line `l` for several right-hand sides; the first one is the excitation. On the
    /// fundamental of an oscillator with the source: `V(a,b) = A` for the first one, 0 for the others.
    pub(super) fn solve_line(
        &mut self,
        l: usize,
        a: &[C64],
        rhs: &[Vec<C64>],
    ) -> Result<Vec<Vec<C64>>, SimError> {
        let f = self.sp.set.lines[l].f;
        let Some(q) = self.probe.filter(|_| self.sp.set.lines[l].k[..] == [1]) else {
            return self.solve(f, a, rhs);
        };
        let mut rhs = rhs.to_vec();
        rhs.push(self.unit_current(q.nodes));
        let mut xs = self.solve(f, a, &rhs)?;
        let z = xs.pop().unwrap_or_default();
        let own = held(Self::across(q.nodes, &z))?;
        for (i, x) in xs.iter_mut().enumerate() {
            let want = C64::new(if i == 0 { q.amp } else { 0.0 }, 0.0);
            let i = div(want.sub(Self::across(q.nodes, x)), own);
            for (x, z) in x.iter_mut().zip(&z) {
                let t = mul(i, *z);
                *x = C64::new(x.re + t.re, x.im + t.im);
            }
        }
        Ok(xs)
    }

    /// The small-signal admittance between the nodes at the operating point.
    fn small_y(
        &mut self,
        nodes: (usize, usize),
        mean: &[(f64, f64)],
        f: f64,
    ) -> Result<C64, SimError> {
        let w = 2.0 * std::f64::consts::PI * f;
        let y = self.network(w);
        let a = self.matrix_at(w, false, &y, mean);
        let b = self.unit_current(nodes);
        let x = self.solve(f, &a, &[b])?.remove(0);
        Ok(div(C64::new(1.0, 0.0), held(Self::across(nodes, &x))?))
    }

    /// All frequencies around the card's with `Im Y = 0` at small signal, and whether the points
    /// ([`MAX_POINTS`]) were enough to follow every bend.
    fn starts(
        &mut self,
        nodes: (usize, usize),
        card: f64,
        wide: bool,
    ) -> Result<(Vec<Start>, bool), SimError> {
        let v: Spec = (self.nl.iter())
            .map(|&u| {
                let mut s = vec![C64::ZERO; self.sp.lines()];
                s[0].re = self.x_op[u];
                s
            })
            .collect();
        self.sp.states = vec![vec![0.0; self.p.n_states]; self.sp.set.samples()];
        // (junctions start limited: until their states have settled)
        let mut o = None;
        for _ in 0..50 {
            let now = (self.load(&v, false, false)).map_err(|x| engine_err(x, ".hb osc="))?;
            let more = now.limited > 0;
            o = Some(now);
            if !more {
                break;
            }
        }
        let mean: Vec<(f64, f64)> = o.map_or(Vec::new(), |o| {
            o.g.iter().zip(&o.c).map(|(g, c)| (g[0], c[0])).collect()
        });
        if wide {
            let n = (2.0 * fs_libm::log10(WIDE) * 4.0 * PER_DECADE as f64).ceil() as usize;
            let at = (0..=n)
                .map(|i| fs_libm::pow(WIDE, 2.0 * i as f64 / n as f64 - 1.0) - 1.0)
                .collect();
            return self.scan(nodes, &mean, card, at);
        }
        let decades = fs_libm::log10(RANGE / NEAREST);
        let n = (decades * PER_DECADE as f64).ceil() as usize;
        let side = |s: f64| {
            (0..=n).map(move |i| s * NEAREST * fs_libm::pow(10.0, decades * i as f64 / n as f64))
        };
        let mut at: Vec<f64> = side(-1.0).chain([0.0]).chain(side(1.0)).collect();
        at.sort_by(f64::total_cmp);
        self.scan(nodes, &mean, card, at)
    }

    /// [`Hb::crossings`] between all points `card (1 + u)`.
    fn scan(
        &mut self,
        nodes: (usize, usize),
        mean: &[(f64, f64)],
        card: f64,
        at: Vec<f64>,
    ) -> Result<(Vec<Start>, bool), SimError> {
        let mut left = MAX_POINTS;
        let mut out = Vec::new();
        let mut last: Option<(f64, C64)> = None;
        for u in at {
            let y = self.small_y(nodes, mean, card * (1.0 + u))?;
            if let Some(p) = last {
                self.crossings((nodes, mean, card), p, (u, y), &mut left, &mut out)?;
            }
            last = Some((u, y));
        }
        Ok((out, left > 0))
    }

    /// The zeros of `Im Y` between two points.
    #[allow(clippy::type_complexity)]
    fn crossings(
        &mut self,
        (nodes, mean, card): ((usize, usize), &[(f64, f64)], f64),
        a: (f64, C64),
        b: (f64, C64),
        left: &mut usize,
        out: &mut Vec<Start>,
    ) -> Result<(), SimError> {
        let mut todo = vec![(a, b)];
        while let Some((a, b)) = todo.pop() {
            let mid = 0.5 * (a.0 + b.0);
            let flip = (a.1.im < 0.0) != (b.1.im < 0.0);
            // (two points as near as the digits of a frequency allow)
            if mid - a.0 < 1e-15 || *left == 0 {
                continue;
            }
            *left -= 1;
            let m = self.small_y(nodes, mean, card * (1.0 + mid))?;
            let line = C64::new(0.5 * (a.1.re + b.1.re), 0.5 * (a.1.im + b.1.im));
            if size(m.sub(line)) > BENT * fs_spec::fmin(size(a.1), size(b.1)) {
                todo.push(((mid, m), b));
                todo.push((a, (mid, m)));
                continue;
            }
            if !flip {
                continue;
            }
            // nearly straight: the secant with the bracket kept
            let (mut lo, mut hi, mut at) = (a, b, (mid, m));
            for _ in 0..60 {
                if (lo.1.im < 0.0) == (at.1.im < 0.0) {
                    lo = at;
                } else {
                    hi = at;
                }
                let width = hi.0 - lo.0;
                let t = lo.0 - lo.1.im * width / (hi.1.im - lo.1.im);
                // never closer to an end than a part of the interval: both ends move
                let t = t.clamp(lo.0 + 0.01 * width, hi.0 - 0.01 * width);
                if width < 1e-14 || at.1.im == 0.0 {
                    break;
                }
                at = (t, self.small_y(nodes, mean, card * (1.0 + t))?);
            }
            out.push(Start {
                f: card * (1.0 + at.0),
                y: at.1,
                slope: slope(b.1, a.1, (b.0 - a.0) / (1.0 + at.0)),
            });
        }
        Ok(())
    }

    /// The present lines at the multiples of `f`.
    fn tune(&mut self, f: f64) {
        if self.sp.set.tones[..] != [f] {
            let set = at_tone(&self.sp.set, f);
            self.sp.retune(set);
            for l in 1..self.sp.lines() {
                self.sp.y[l] = self.network(self.w(l));
            }
        }
        self.elim = None;
    }

    /// The solution with the source at `(a, f)`, from one nearby. `None`: Newton finds none.
    fn hold(
        &mut self,
        from: &Held,
        (a, f): (f64, f64),
        goal: f64,
        stats: &mut RunStats,
    ) -> Result<Option<Held>, SimError> {
        self.tune(f);
        self.sp.states.clone_from(&from.states);
        if let Some(q) = &mut self.probe {
            q.amp = a;
        }
        let r = a / from.a;
        let mut v: Spec = (from.v.iter())
            .map(|s| {
                (s.iter().enumerate())
                    .map(|(l, z)| {
                        if l == 0 {
                            *z
                        } else {
                            C64::new(r * z.re, r * z.im)
                        }
                    })
                    .collect()
            })
            .collect();
        // full steps can go round in circles: then once more with searched ones
        let start = v.clone();
        let mut r = self.newton(&mut v, 1.0, (goal, MAX_DENSE), stats)?;
        if r.is_err() {
            v = start;
            self.sp.states.clone_from(&from.states);
            self.searched = true;
            let again = self.newton(&mut v, 1.0, (goal, MAX_DENSE), stats);
            self.searched = false;
            r = again?;
        }
        if r.is_err() {
            return Ok(None);
        }
        let y = self.probe_y(&v)?;
        Ok(finite(y).then(|| Held {
            a,
            f,
            v,
            y,
            states: self.sp.states.clone(),
        }))
    }

    /// The admittance that the source sees at a solution.
    fn probe_y(&mut self, v: &Spec) -> Result<C64, SimError> {
        let Some(q) = self.probe else {
            return Ok(C64::ZERO);
        };
        let l = self.sp.set.index(&[1]).map_or(1, |l| l.0);
        let states = self.sp.states.clone();
        let o = self
            .load(v, false, false)
            .map_err(|x| engine_err(x, ".hb osc="))?;
        self.sp.states = states;
        let mean = Self::means(&o);
        let fi: Vec<Vec<C64>> = o.i.iter().map(|x| self.freq_of(x)).collect();
        let fq: Vec<Vec<C64>> = o.q.iter().map(|x| self.freq_of(x)).collect();
        let a = self.matrix(l, &mean);
        let b = self.line_rhs(l, 1.0, v, &mean, (&fi, &fq));
        let one = self.unit_current(q.nodes);
        let xs = self.solve(self.sp.set.lines[l].f, &a, &[b, one])?;
        let free = Self::across(q.nodes, &xs[0]);
        let i = div(
            C64::new(q.amp, 0.0).sub(free),
            Self::across(q.nodes, &xs[1]),
        );
        Ok(C64::new(i.re / q.amp, i.im / q.amp))
    }

    /// Along `Im Y = 0` with rising amplitude to the place where `Re Y` turns positive.
    fn climb_to(
        &mut self,
        s: &Start,
        stats: &mut RunStats,
    ) -> Result<Result<(Held, Held), Lost>, SimError> {
        let scale = s.y.re.abs();
        self.tune(s.f);
        self.keep = None;
        // the operating point is the solution for no amplitude
        let mut first = None;
        let mut a = FIRST;
        while a > 1e-12 {
            if let Some(q) = &mut self.probe {
                q.amp = a;
            }
            let sp = std::mem::replace(&mut self.sp, Space::new(FreqSet::one(None)));
            // (`on_set` can fail for an amplitude that is not small for this circuit)
            let v = self.on_set(sp, None, TIGHT, stats);
            if let Ok(v) = v {
                let y = self.probe_y(&v)?;
                let near = size(y.sub(s.y)) <= 1e-2 * scale;
                let states = self.sp.states.clone();
                first = Some(Held {
                    a,
                    f: s.f,
                    v,
                    y,
                    states,
                });
                if near {
                    break;
                }
            }
            a *= 0.1;
        }
        let Some(mut here) = first else {
            return Ok(Err(Lost::At(a, s.f)));
        };
        let mut dy = s.slope;
        let mut grow = 2.0f64;
        let mut last: Option<Held> = None;
        while here.a < LARGEST {
            let to = here.a * grow;
            let mut next = None;
            if let Some(p) = &last {
                let from = Held::line(p, &here, to);
                next = self.level(&from, to, (&mut dy, scale), stats)?;
            }
            if next.is_none() {
                next = self.level(&here, to, (&mut dy, scale), stats)?;
            }
            let Some(next) = next else {
                grow = grow.sqrt();
                if grow < 1.01 {
                    return Ok(Err(Lost::At(here.a, here.f)));
                }
                continue;
            };
            if here.y.re < 0.0 && next.y.re >= 0.0 {
                return Ok(Ok((here, next)));
            }
            last = Some(std::mem::replace(&mut here, next));
            grow = fs_spec::fmin(2.0, grow * grow);
        }
        Ok(Err(Lost::Unlimited(here.a)))
    }

    /// The solution at amplitude `a` with `Im Y = 0`, by the frequency.
    fn level(
        &mut self,
        from: &Held,
        a: f64,
        (dy, scale): (&mut C64, f64),
        stats: &mut RunStats,
    ) -> Result<Option<Held>, SimError> {
        let Some(mut h) = self.hold(from, (a, from.f), TIGHT, stats)? else {
            return Ok(None);
        };
        for _ in 0..15 {
            if h.y.im.abs() <= 1e-3 * fs_spec::fmax(scale, h.y.re.abs()) {
                return Ok(Some(h));
            }
            if dy.im == 0.0 {
                return Ok(None);
            }
            let u = (-h.y.im / dy.im).clamp(-0.1, 0.1);
            let Some(n) = self.hold(&h, (a, h.f * (1.0 + u)), TIGHT, stats)? else {
                return Ok(None);
            };
            // (a step within the last digits says nothing about the slope)
            if u.abs() > 1e-12 {
                *dy = slope(n.y, h.y, u);
            }
            h = n;
        }
        Ok(None)
    }

    /// Newton on `Y(A, f) = 0`, the matrix from differences and updated (Broyden). Returns the
    /// solution, and `dY/d ln A`, `dY/d ln f` there.
    fn swing_at(
        &mut self,
        near: &Held,
        dy: C64,
        stats: &mut RunStats,
    ) -> Result<Option<(Held, C64, C64)>, SimError> {
        let Some(mut h) = self.hold(near, (near.a, near.f), TIGHT, stats)? else {
            return Ok(None);
        };
        // steps that change Y by about a hundredth of what the circuit's own conductance is
        let matrix = |hb: &mut Self, h: &Held, stats: &mut RunStats| {
            let da = 1e-3;
            let y = fs_spec::fmax(size(dy), 1e-300);
            let du = fs_spec::fmin(1e-4, 1e-2 * fs_spec::fmax(size(h.y), 1e-6 * y) / y);
            let du = fs_spec::fmax(du, 1e-9);
            let one = hb.hold(h, (h.a * (1.0 + da), h.f), TIGHT, stats)?;
            let two = hb.hold(h, (h.a, h.f * (1.0 + du)), TIGHT, stats)?;
            Ok::<_, SimError>(
                one.zip(two)
                    .map(|(a, u)| (slope(a.y, h.y, da), slope(u.y, h.y, du))),
            )
        };
        let Some((mut ya, mut yu)) = matrix(self, &h, stats)? else {
            return Ok(None);
        };
        let mut before = f64::INFINITY;
        for _ in 0..MAX_STEPS {
            let det = ya.re * yu.im - yu.re * ya.im;
            if det == 0.0 || !det.is_finite() {
                return Ok(None);
            }
            let da = -(h.y.re * yu.im - yu.re * h.y.im) / det;
            let du = -(ya.re * h.y.im - h.y.re * ya.im) / det;
            // far away: only a part of the step
            let part = fs_spec::fmin(
                1.0,
                fs_spec::fmin(
                    0.3 / fs_spec::fmax(da.abs(), 1e-300),
                    0.05 / fs_spec::fmax(du.abs(), 1e-300),
                ),
            );
            let (mut da, mut du) = (part * da, part * du);
            let far = fs_spec::fmax(da.abs() / DONE.0, du.abs() / DONE.1);
            let near = da.abs() <= ENOUGH.0 && du.abs() <= ENOUGH.1;
            // (a step to where the devices find no solution is taken in part)
            let mut n = None;
            for k in 0..4 {
                let q = fs_libm::powi(0.25, k);
                let to = (h.a * (1.0 + q * da), h.f * (1.0 + q * du));
                n = self.hold(&h, to, TIGHT, stats)?;
                if n.is_some() {
                    (da, du) = (q * da, q * du);
                    break;
                }
            }
            let Some(n) = n else {
                return Ok(None);
            };
            if far <= 1.0 || (near && far > 0.25 * before) {
                let (ya, yu) = matrix(self, &n, stats)?.unwrap_or((ya, yu));
                // (the last solution again: its states and lines are the present ones)
                let n = self.hold(&n, (n.a, n.f), TIGHT, stats)?;
                return Ok(n.map(|n| (n, ya, yu)));
            }
            before = far;
            // the change that the matrix did not foresee; each unknown in its own scale
            let miss = C64::new(
                n.y.re - h.y.re - ya.re * da - yu.re * du,
                n.y.im - h.y.im - ya.im * da - yu.im * du,
            );
            let r = size(yu) / fs_spec::fmax(size(ya), 1e-300);
            let (sa, su) = (da, r * r * du);
            let norm = da * sa + du * su;
            if norm > 0.0 {
                ya = C64::new(ya.re + miss.re * sa / norm, ya.im + miss.im * sa / norm);
                yu = C64::new(yu.re + miss.re * su / norm, yu.im + miss.im * su / norm);
            }
            h = n;
        }
        Ok(None)
    }

    /// The solution on the present set from one on another set: its lines and `(A, f)`.
    fn on_next(&mut self, to: FreqSet, h: &Held) -> Held {
        let sp = self.oscillator_space(at_tone(&to, h.f));
        let v = self.carry(sp, &h.v, None);
        Held {
            v,
            states: self.sp.states.clone(),
            ..h.clone()
        }
    }

    fn oscillator_space(&mut self, set: FreqSet) -> Space {
        let mut sp = Space::new(set);
        sp.b[0].clone_from(&self.sp.b[0]);
        for l in 0..sp.lines() {
            sp.y[l] = self.network(sp.w[l]);
        }
        sp
    }

    /// The oscillation nearest to the card's frequency; [`Hb::sp`] has its tone afterwards.
    pub(super) fn oscillate(
        &mut self,
        nodes: (u32, u32),
        stats: &mut RunStats,
    ) -> Result<Spec, SimError> {
        let nodes = (nodes.0 as usize, nodes.1 as usize);
        let card = self.sp.set.tones[0];
        let names = self.p.unknown_names();
        let name = if nodes.1 == 0 {
            format!("V({})", names[nodes.0])
        } else if nodes.0 == 0 {
            format!("-V({})", names[nodes.1])
        } else {
            format!("V({},{})", names[nodes.0], names[nodes.1])
        };
        let none = |why: String| fail(format!("no oscillation found at {name}: {why}"));
        if self.nl.is_empty() {
            return Err(none(
                "the circuit is linear, nothing sets an amplitude".into(),
            ));
        }
        let full = self.sp.set.clone();
        let sets = self.ladder();
        // the search runs on the smallest set, then on the next ones only the last steps
        let small = sets.last().unwrap_or(&full).clone();
        self.sp = self.oscillator_space(small);
        (self.elim, self.keep) = (None, None);
        let away = |f: f64| fs_libm::log(f / card).abs();
        let (mut starts, mut whole) = self.starts(nodes, card, false)?;
        let mut range = (1.0 - RANGE, 1.0 + RANGE);
        if !starts.iter().any(Start::grows) {
            range = (1.0 / WIDE, WIDE);
            let (more, all) = self.starts(nodes, card, true)?;
            (starts, whole) = (more, whole && all);
        }
        starts.sort_by(|a, b| away(a.f).total_cmp(&away(b.f)));
        let range = format!("from {:.3e} to {:.3e} Hz", card * range.0, card * range.1);
        let ready: Vec<Start> = starts.iter().copied().filter(Start::grows).collect();
        // what the search may have passed over
        let gaps = format!(
            "the search looked at {MAX_POINTS} frequencies and could not follow the small signal \
             everywhere {range}: an oscillation can be missing"
        );
        if ready.is_empty() {
            let why = match starts.first() {
                None => {
                    format!("at small signal the circuit has no resonance there {range}")
                }
                Some(s) => format!(
                    "at small signal no oscillation grows there {range} (the resonance at {:.4e} Hz is \
                     damped with {:.3e} S)",
                    s.f, s.y.re
                ),
            };
            let gaps = if whole {
                String::new()
            } else {
                format!("; {gaps}")
            };
            return Err(none(format!(
                "{why}{gaps}. The search can miss a narrow resonance (a crystal) unless the card's frequency \
                 is close to it; or try another node{}",
                if nodes.0.min(nodes.1) == 0 {
                    "; for a differential oscillator name both sides: osc=V(a,b)"
                } else {
                    ""
                }
            )));
        }
        if !whole {
            stats.notes.push(format!("NOTICE: .hb: {gaps}"));
        }
        let own = Probe { nodes, amp: FIRST };
        self.probe = Some(own);
        let r = self.try_starts(&ready, (&sets, &full), &name, stats);
        self.probe = None;
        self.elim = None;
        let (h, s) = match r? {
            Ok(r) => r,
            Err(why) => return Err(none(why)),
        };
        let others: Vec<String> = (ready.iter())
            .filter(|o| o.f != s.f)
            .map(|o| format!("{:.6e}", o.f))
            .collect();
        if !others.is_empty() {
            stats.notes.push(format!(
                "NOTICE: .hb: an oscillation can also start at {} Hz; this one started at {:.6e} Hz, the \
                 nearest to the {card:e} Hz of the card, which chooses",
                others.join(", "),
                s.f
            ));
        }
        Ok(h.v)
    }

    #[allow(clippy::type_complexity)]
    fn try_starts(
        &mut self,
        ready: &[Start],
        (sets, full): (&[FreqSet], &FreqSet),
        name: &str,
        stats: &mut RunStats,
    ) -> Result<Result<(Held, Start), String>, SimError> {
        let small = self.sp.set.clone();
        let mut why = String::new();
        for s in ready.iter().take(MAX_STARTS) {
            self.sp = self.oscillator_space(small.clone());
            let mut found = self.try_start(s, stats)?;
            // the larger sets, the card's own last
            for set in (sets.iter().rev().skip(1)).chain([full]) {
                let near = found.ok().map(|h| self.on_next(set.clone(), &h.0));
                let last = match &near {
                    Some(h) => self.swing_at(h, s.slope, stats)?,
                    None => None,
                };
                found = match last {
                    Some(h) => Ok(h),
                    // from the small signal on this set
                    None => {
                        self.sp = self.oscillator_space(set.clone());
                        self.try_start(s, stats)?
                    }
                };
            }
            match found {
                Ok((h, ya, yu)) => {
                    self.say(&h, (ya, yu), s, name, stats)?;
                    return Ok(Ok((h, *s)));
                }
                Err(e) if why.is_empty() => why = e,
                Err(_) => {}
            }
        }
        Ok(Err(why))
    }

    /// The oscillation that grows from `s`, on the present set. `Ok(Err(why))`: there is none.
    #[allow(clippy::type_complexity)]
    fn try_start(
        &mut self,
        s: &Start,
        stats: &mut RunStats,
    ) -> Result<Result<(Held, C64, C64), String>, SimError> {
        let (mut below, mut above) = match self.climb_to(s, stats)? {
            Ok(p) => p,
            Err(Lost::Unlimited(a)) => {
                return Ok(Err(format!(
                    "from {:.4e} Hz the amplitude grows beyond {a:.1e} V, nothing limits it",
                    s.f
                )));
            }
            Err(Lost::At(a, f)) => {
                return Ok(Err(format!(
                    "from {:.4e} Hz the search ends at {a:.3e} V, {f:.4e} Hz, where the driven circuit \
                     has no solution",
                    s.f
                )));
            }
        };
        let mut slope = s.slope;
        for _ in 0..MAX_STEPS {
            // between the two amplitudes, where the real part is 0 on a straight line
            let t = below.y.re / (below.y.re - above.y.re);
            let h = Held::line(&below, &above, below.a + t * (above.a - below.a));
            if let Some(found) = self.swing_at(&h, slope, stats)? {
                return Ok(Ok(found));
            }
            // nearer to it
            let scale = s.y.re.abs();
            let mid = 0.5 * (below.a + above.a);
            let from = Held::line(&below, &above, mid);
            let Some(m) = self.level(&from, mid, (&mut slope, scale), stats)? else {
                break;
            };
            if m.y.re < 0.0 {
                below = m;
            } else {
                above = m;
            }
        }
        Ok(Err(format!(
            "from {:.4e} Hz the last steps between {:.4e} and {:.4e} V near {:.4e} Hz do not converge",
            s.f, below.a, above.a, below.f
        )))
    }

    /// What the log says about the solution: its frequency and amplitude, whether twice the
    /// harmonics move it, whether it holds.
    fn say(
        &mut self,
        h: &Held,
        (ya, yu): (C64, C64),
        s: &Start,
        name: &str,
        stats: &mut RunStats,
    ) -> Result<(), SimError> {
        let set = self.sp.set.clone();
        stats.notes.push(format!(
            "NOTICE: .hb: {name} oscillates at {} Hz with {:.6} V (peak of this line); it starts at \
             {:.6e} Hz",
            digits(h.f),
            h.a,
            s.f
        ));
        if ya.re * yu.im - ya.im * yu.re <= 0.0 {
            stats.notes.push(format!(
                "WARNING: .hb: the oscillation is not stable: a small change of its amplitude at {name} \
                 grows; run .tran to see where it goes"
            ));
        } else {
            stats.notes.push(
                "NOTICE: .hb: stability of the oscillation checked for slow changes of its amplitude \
                 only; .tran shows whether the state holds"
                    .into(),
            );
        }
        // twice the harmonics on twice the samples, solved to the end
        let given = set.order[0];
        let order = (2 * given).max(given + 4);
        let over = set.per_tone(|g, r| (g as u32 / (2 * r + 1)).max(1));
        let wide = set.resized(&[order], set.maxorder.max(order), &over);
        let unknowns = self.nl.len() * (2 * wide.lines.len() - 1);
        let more = if wide.samples() > MAX_SAMPLES || unknowns > 4 * MAX_DENSE {
            None
        } else {
            let keep = self.keep.take();
            let states = self.sp.states.clone();
            let from = self.on_next(wide, h);
            let more = self.swing_at(&from, s.slope, stats)?;
            // (for the written columns and the noise)
            self.wide = more.as_ref().map(|m| {
                let set = at_tone(&self.sp.set, m.0.f);
                let w = |f: f64| 2.0 * std::f64::consts::PI * f;
                let y = (set.lines.iter()).map(|l| self.network(w(l.f))).collect();
                Wide {
                    set,
                    v: m.0.v.clone(),
                    y,
                    b: self.sp.b.clone(),
                }
            });
            let base = self.oscillator_space(set.clone());
            self.sp = base;
            self.sp.states = states;
            (self.elim, self.keep) = (None, keep);
            more.map(|m| m.0)
        };
        let Some(m) = more else {
            stats.notes.push(format!(
                "WARNING: .hb: could not check whether the harmonics are enough (order={given}): the \
                 oscillation was not found with order={order}"
            ));
            return Ok(());
        };
        let moved = (m.f / h.f - 1.0).abs();
        if moved > MOVES {
            stats.notes.push(format!(
                "WARNING: .hb: too few harmonics (order={given}): with order={order} the oscillation is at \
                 {} Hz, {:.2e} of it away; use that or more",
                digits(m.f),
                moved
            ));
        }
        Ok(())
    }
}
