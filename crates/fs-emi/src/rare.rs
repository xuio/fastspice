//! An event that comes less often than the window is long: the window holds it once, and it
//! comes back only after the time T.
//!
//! What lies between two events is taken from the window: its last quarter goes on, at each
//! frequency, as one level. After a burst that is silence, after a load step the steady operation.
//! It is the louder of the two halves of that quarter: for the quasi-peak its quasi-peak reading,
//! for the average its mean. [`Rest`] says whether the window shows a rest at all.
//!
//! The detectors run over the whole of T, the window value by value and the rest in steps that grow.
//! The needle of the average detector counts here: the result is the peak reading of a meter
//! (CISPR 16-1-1:2019, 7.3.3), which for rare events is above the mean.

use crate::alone::END;
use crate::analyze::eng_fmt;
use crate::detect::{DiodeQp, comes_back};
use crate::limits::dbu_of_peak;
use crate::record::{Record, larger};
use crate::rx::{Band, Range, Reading, Receiver};
use crate::standards::cispr16_1_1::{METER_AB, METER_CD};
use crate::swell::{self, DOUBT, HINT};
use fs_libm::exp;

/// The rest is this part of what is looked at, the start this part: OUR CHOICE, from no standard.
const TAIL: usize = 4;
const LEAD: usize = 16;
/// CISPR 16-2-1:2014, 8.3: a level that changes by more than this (dB) is not steady.
pub const STEADY: f64 = 2.0;
/// A rest that is further below the limit than this (dB) changes no verdict. OUR CHOICE.
const FAR: f64 = 20.0;
/// After so many discharge times nothing is left of the last event (2e-9).
const GONE: f64 = 20.0;

/// One step in time: length / meter time constant, and what is left after it in the capacitor and
/// in the meter.
struct Step {
    h: f64,
    x: f64,
    cap: f64,
    needle: f64,
}

/// The detectors over T.
pub(crate) struct Rare {
    qp: DiodeQp,
    tc: f64,
    /// The step of the envelope, and those of the rest of T.
    one: Step,
    rest: Vec<Step>,
    /// So many values at either end of the envelope know of the ends of the window.
    end: usize,
    /// Values in 1 / RBW.
    short: usize,
    /// Nothing between the events, whatever the window shows.
    pub(crate) silent: bool,
}

/// What the window shows at one frequency beside the event, as sine-peak amplitudes.
#[derive(Clone, Copy, Debug)]
pub struct Rest {
    /// Quasi-peak of the start and of the halves of the last quarter.
    pub start: f64,
    pub halves: [f64; 2],
    /// Highest value of the start and the last quarter, and of the ends that the detectors do not
    /// see.
    pub top: f64,
    pub outside: f64,
}

/// Why the end of a window cannot be carried on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Unrest {
    /// The end still changes.
    End,
    /// The start is another state than the end.
    Start,
    /// Something is in the ends of the window.
    Outside,
}

impl Unrest {
    pub const ALL: [Unrest; 3] = [Unrest::End, Unrest::Start, Unrest::Outside];
    pub fn text(self) -> &'static str {
        match self {
            Unrest::End => {
                "the end of the window has not come to rest, so nobody knows what goes on until the \
                 next event: simulate longer after the event"
            }
            Unrest::Start => {
                "the window ends in another state than it begins: the way back is missing (the load \
                 goes off again), or the window begins inside the event"
            }
            Unrest::Outside => {
                "something is in the first or the last moments of the window, which are not read: let \
                 the window begin earlier or end later"
            }
        }
    }
}

/// What a report says beside every such reading.
pub fn note(every: f64) -> String {
    format!(
        "everything that happens within {} has to be in the window; between, the last quarter of \
         the window goes on",
        eng_fmt(every, "s")
    )
}

/// The part of the window that carries on (s): what the report names.
pub fn tail(window: f64, b: &Band) -> f64 {
    (window - 2.0 * edge(window, b)) / TAIL as f64
}

/// The joint of the ends and the fade.
fn edge(window: f64, b: &Band) -> f64 {
    END / b.rbw + Record::fade(window)
}

/// The shortest window: 1 / RBW for each half of the last quarter.
pub fn shortest(b: &Band) -> f64 {
    let inner = 2.0 * TAIL as f64 / b.rbw;
    // the fade is a part of a short window and has one length in a long one
    let mut w = inner;
    for _ in 0..60 {
        w = inner + 2.0 * edge(w, b);
    }
    w * (1.0 + 1e-9)
}

impl Rare {
    /// For envelopes of `mm` values over `window` s; the event comes every `every` s. `None`: the
    /// window is too short or not shorter than `every`, or the band has no quasi-peak detector.
    pub(crate) fn new(mm: usize, window: f64, every: f64, b: &Band) -> Option<Rare> {
        if !(window >= shortest(b) && every > window && b.has_qp()) {
            return None;
        }
        let tm = if b.id < 'C' { METER_AB } else { METER_CD };
        let step = |h: f64| Step {
            h,
            x: h / tm,
            cap: exp(-h / b.td),
            needle: exp(-h / tm),
        };
        let h = window / mm as f64;
        let end = (edge(window, b) / h).ceil() as usize;
        let left = every - (mm - 2 * end) as f64 * h;
        let mut left = fmin(left, GONE * b.td);
        let (mut rest, mut d) = (Vec::new(), h);
        while left > 0.0 {
            d = fmin(1.1 * d, tm / 50.0);
            rest.push(step(fmin(d, left)));
            left -= d;
        }
        Some(Rare {
            qp: DiodeQp::new(mm, window, b),
            tc: b.tc,
            one: step(h),
            rest,
            end,
            short: (1.0 / b.rbw / h).ceil() as usize,
            silent: false,
        })
    }

    /// The capacitor over the values `env` and the steps `rest` at the level `e`, from `v` on; its
    /// course into `out`.
    fn course(&self, env: &[f64], e: f64, rest: &[Step], v: f64, out: &mut [f64]) -> f64 {
        let (a, b) = out.split_at_mut(env.len());
        let mut v = self.qp.period(env, v, Some(a));
        let steady = self.qp.unit * e;
        for (s, o) in rest.iter().zip(b) {
            if e <= v {
                v *= s.cap;
            } else if (v - steady).abs() <= 1e-9 * e {
                v = steady;
            } else {
                let n = (s.h / (0.05 * self.tc)).ceil();
                for _ in 0..n as usize {
                    v = self.qp.charge(e, v, s.h / n);
                }
            }
            *o = v;
        }
        v
    }

    /// The highest indication of the needle, 1 / (1 + s tm)^2, for `v`, held over each step.
    fn needle(&self, v: &[f64], n: usize, rest: &[Step]) -> f64 {
        let steps = || (std::iter::repeat_n(&self.one, n)).chain(rest);
        let run = |mut a: f64, mut b: f64| {
            let mut top = 0.0;
            for (v, s) in v.iter().zip(steps()) {
                let (da, db) = (a - v, b - v);
                a = v + da * s.needle;
                b = v + (db + da * s.x) * s.needle;
                top = larger(top, b);
            }
            (a, b, top)
        };
        // the state that comes back: the two lags are linear in their start
        let (a, b, _) = run(0.0, 0.0);
        let x: f64 = steps().map(|s| s.x).sum();
        let q = exp(-x);
        let a = a / (1.0 - q);
        run(a, (b + a * q * x) / (1.0 - q)).2
    }

    /// The quasi-peak reading of `env` and `rest` at the level `e`.
    fn quasi(&self, env: &[f64], e: f64, rest: &[Step]) -> f64 {
        let top = env.iter().fold(e, |m, v| larger(m, *v));
        if top <= 0.0 {
            return 0.0;
        }
        let mut v = vec![0.0; env.len() + rest.len()];
        let start = comes_back(|x| self.course(env, e, rest, x, &mut v), top);
        self.course(env, e, rest, start, &mut v);
        self.needle(&v, env.len(), rest) / self.qp.unit
    }

    fn mean(&self, env: &[f64], e: f64) -> f64 {
        let mut v = env.to_vec();
        v.resize(env.len() + self.rest.len(), e);
        self.needle(&v, env.len(), &self.rest)
    }

    /// What the detectors see of an envelope, and its last quarter.
    fn parts<'a>(&self, env: &'a [f64]) -> (&'a [f64], &'a [f64]) {
        let inner = &env[self.end..env.len() - self.end];
        (inner, &inner[inner.len() - inner.len() / TAIL..])
    }

    /// The louder half of the last quarter, as `of` reads it.
    fn level(&self, tail: &[f64], of: impl Fn(&[f64]) -> f64) -> f64 {
        let (a, b) = tail.split_at(tail.len() / 2);
        f64::from(!self.silent) * larger(of(a), of(b))
    }

    pub(crate) fn read(&self, freq: f64, env: &[f64], pk: f64, with_qp: bool) -> Reading {
        let (inner, tail) = self.parts(env);
        let mut qp = f64::NAN;
        if with_qp {
            qp = self.quasi(
                inner,
                self.level(tail, |x| self.quasi(x, 0.0, &[])),
                &self.rest,
            );
        }
        Reading {
            freq,
            pk,
            av: self.mean(inner, self.level(tail, mean)),
            qp,
            reach: larger(pk, swell::reach(tail, tail.len())),
        }
    }

    /// The average, and what it can be when the rest is a part of a slow beat.
    pub(crate) fn range(&self, env: &[f64]) -> Range {
        let (inner, tail) = self.parts(env);
        let most = self.mean(inner, self.level(tail, mean));
        let beat = swell::highest(tail, tail.len(), [DOUBT, HINT]);
        Range {
            least: 0.0,
            most,
            slow: beat.map(|e| larger(most, self.mean(inner, self.level(tail, |_| e)))),
        }
    }

    pub(crate) fn rest(&self, env: &[f64]) -> Rest {
        let (inner, tail) = self.parts(env);
        let start = &inner[..(inner.len() / LEAD).max(self.short)];
        let half = tail.len() / 2;
        let top = |x: &[f64]| x.iter().fold(0.0, |m, v| larger(m, *v));
        let ends = [&env[..self.end], &env[env.len() - self.end..]].map(top);
        Rest {
            start: self.quasi(start, 0.0, &[]),
            halves: [&tail[..half], &tail[half..]].map(|x| self.quasi(x, 0.0, &[])),
            top: larger(top(start), top(tail)),
            outside: larger(ends[0], ends[1]),
        }
    }
}

/// Whether the window shows a rest at `freqs`: the frequency where it does not and which matters
/// most. `limit`: the lowest limit there, on the scale of [`dbu_of_peak`].
pub fn unrest(
    rx: &mut Receiver,
    freqs: &[f64],
    limit: &dyn Fn(f64) -> Option<f64>,
) -> Option<(f64, Unrest)> {
    let mut worst = None;
    let mut most = f64::NEG_INFINITY;
    for &f in freqs {
        let (Some(limit), Some(r)) = (limit(f), rx.rest(f)) else {
            continue;
        };
        let db = |x: f64| dbu_of_peak(larger(x, 1e-12)) - limit;
        let [a, b] = r.halves.map(db);
        let (start, loud) = (db(r.start), larger(a, b));
        for (over, far, why) in [
            (loud, (a - b).abs(), Unrest::End),
            (larger(start, loud), (start - loud).abs(), Unrest::Start),
            // beside a strong line the fade itself shows here, far below that line
            (
                db(r.outside) - FAR,
                db(r.outside) - db(r.top),
                Unrest::Outside,
            ),
        ] {
            if far > STEADY && over > -FAR && over > most {
                (worst, most) = (Some((f, why)), over);
            }
        }
    }
    worst
}

fn fmin(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn mean(x: &[f64]) -> f64 {
    x.iter().sum::<f64>() / x.len() as f64
}
