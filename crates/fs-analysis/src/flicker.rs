//! Voltage changes and flicker of a load on the reference impedance (IEC 61000-3-3), read with
//! the meter of IEC 61000-4-15.
//!
//! # From short runs to ten minutes
//! Nobody simulates ten minutes of mains. A run per load state gives the rms voltage at the port
//! behind the reference impedance ([`half_cycle_rms`]); the user gives the order and the times of
//! the states ([`Sequence`]). Together they are the envelope u(t) = rms voltage / nominal voltage,
//! straight between its points, and the meter ([`analyze`]) works on that.
//!
//! # The meter
//! The lamp sees the squared mains voltage. [`Meter`] rebuilds it from the envelope,
//! u(t)^2 (1 - cos 2wt), 32 values per mains period, each the mean of u^2 over its interval (so a
//! step between two values is not moved). Then the blocks of the standard: high-pass, sixth-order
//! low-pass, weighting filter of lamp and eye, squarer, smoothing, and Pst from the levels exceeded
//! during given parts of the time. The filters are bilinear transforms of the analog ones. The
//! carrier matters: without it changes faster than about 1000 per minute read up to 2 % low, as
//! they mix with twice the mains frequency.
//!
//! One simplification: the standard's first block keeps the mean level constant with a slow
//! control; here the squared voltage is divided by its mean over the record.
//!
//! The phase of the mains at t = 0 is a zero crossing. Where in the mains period a slow change
//! falls moves Pst by up to 1 %.

use fs_emi::standards::{iec61000_3_3 as s33, iec61000_4_15 as s415};
use fs_libm::{cbrt, cos, sin, sincos, sqrt, tan};
use std::f64::consts::PI;

pub use s415::Lamp;

/// The reference lamp for a mains frequency; `Err` for anything but 50 and 60 Hz.
pub fn lamp(mains: f64) -> Result<&'static Lamp, String> {
    const LAMPS: &[Lamp] = &s415::LAMPS;
    LAMPS
        .iter()
        .find(|l| l.mains == mains)
        .ok_or_else(|| format!("no flicker meter for {mains} Hz mains, only 50 and 60 Hz"))
}

// ---------------------------------------------------------------------------------------------
// envelope

/// The rms voltage of every half period of the mains, relative to `nominal`, from the waveform
/// of a run (straight between its points) from `from` on: `(start of the half period - from, u)`,
/// each value twice (start and end), so the result is the staircase a [`State`] takes. Half
/// periods that the run does not cover fully are left out.
pub fn half_cycle_rms(
    t: &[f64],
    v: &[f64],
    mains: f64,
    nominal: f64,
    from: f64,
) -> Result<Vec<(f64, f64)>, String> {
    if t.len() != v.len() || t.len() < 2 {
        return Err("flicker: the voltage has fewer than two points".into());
    }
    if t.iter().chain(v).any(|x| !x.is_finite()) || t.windows(2).any(|w| w[1] < w[0]) {
        return Err("flicker: the voltage is not finite or its time runs backwards".into());
    }
    if !(mains > 0.0 && mains.is_finite() && nominal > 0.0 && nominal.is_finite()) {
        return Err(format!(
            "flicker: mains {mains} Hz, nominal voltage {nominal} V"
        ));
    }
    let half = 0.5 / mains;
    let end = t[t.len() - 1];
    if from < t[0] || from + half > end * (1.0 + 1e-12) {
        return Err(format!(
            "flicker: the run covers {} to {end} s, not one half period from {from} s on",
            t[0]
        ));
    }
    let n = ((end - from) / half * (1.0 + 1e-9)).floor() as usize;
    let pts: Vec<(f64, f64)> = t.iter().copied().zip(v.iter().copied()).collect();
    let mut walk = Walk::new(&pts);
    walk.square_to(from);
    let mut out = Vec::with_capacity(2 * n);
    for k in 0..n {
        let u = sqrt(walk.square_to(from + (k + 1) as f64 * half) / half) / nominal;
        out.push((k as f64 * half, u));
        out.push(((k + 1) as f64 * half, u));
    }
    Ok(out)
}

/// Walks along a curve that is straight between its points (constant before the first and after
/// the last) and integrates its square.
struct Walk<'a> {
    pts: &'a [(f64, f64)],
    /// Next point not reached yet.
    next: usize,
    t: f64,
    y: f64,
}

impl<'a> Walk<'a> {
    fn new(pts: &'a [(f64, f64)]) -> Walk<'a> {
        Walk {
            pts,
            next: 0,
            t: pts[0].0,
            y: pts[0].1,
        }
    }

    /// Integral of the square from the present place to `end` (before the first point: 0).
    fn square_to(&mut self, end: f64) -> f64 {
        let mut sum = 0.0;
        while self.t < end {
            let (t1, y1, reached) = match self.pts.get(self.next) {
                None => (end, self.y, false),
                Some(&(t, y)) if t <= end => (t, y, true),
                Some(&(t, y)) => {
                    let x = (end - self.t) / (t - self.t);
                    (end, self.y + x * (y - self.y), false)
                }
            };
            let y0 = self.y;
            sum += (t1 - self.t) * (y0 * y0 + y0 * y1 + y1 * y1) / 3.0;
            (self.t, self.y) = (t1, y1);
            self.next += usize::from(reached);
        }
        // steps that lie exactly at `end`
        while let Some(&(t, y)) = self.pts.get(self.next)
            && t <= end
        {
            self.y = y;
            self.next += 1;
        }
        sum
    }
}

/// One state of the load: the relative rms voltage from the moment the state begins (s, u). After
/// the last point the voltage stays.
#[derive(Debug, Clone, PartialEq)]
pub struct State {
    pub name: String,
    pub shape: Vec<(f64, f64)>,
}

impl State {
    /// A state without a beginning of its own: the voltage steps to `u`.
    pub fn steady(name: &str, u: f64) -> State {
        State {
            name: name.into(),
            shape: vec![(0.0, u)],
        }
    }
}

/// Which state follows which, and for how long (index into `states`, s).
#[derive(Debug, Clone, PartialEq)]
pub struct Sequence {
    pub states: Vec<State>,
    pub steps: Vec<(usize, f64)>,
    /// Again and again; else the last state stays, and before the first one the voltage was the
    /// nominal one: the step into the first state counts.
    pub repeat: bool,
}

/// Most points of an envelope: more is a mistake in the sequence.
const MAX_POINTS: usize = 20_000_000;

impl Sequence {
    /// Length of one pass (s).
    pub fn length(&self) -> f64 {
        self.steps.iter().map(|s| s.1).sum()
    }

    fn check(&self) -> Result<(), String> {
        if self.steps.is_empty() {
            return Err("flicker: the sequence has no steps".into());
        }
        for &(k, time) in &self.steps {
            let Some(s) = self.states.get(k) else {
                return Err(format!(
                    "flicker: the sequence names state {k}, which is not there"
                ));
            };
            if !(time > 0.0 && time.is_finite()) {
                return Err(format!("flicker: state {} lasts {time} s", s.name));
            }
        }
        for s in &self.states {
            let ok = s.shape.first().is_some_and(|p| p.0 == 0.0)
                && s.shape.windows(2).all(|w| w[1].0 >= w[0].0)
                && s.shape
                    .iter()
                    .all(|p| p.0.is_finite() && (0.0..=2.0).contains(&p.1));
            if !ok {
                return Err(format!(
                    "flicker: state {}: the voltage must start at 0 s, run forwards and be the part \
                     of the nominal voltage (0 to 2)",
                    s.name
                ));
            }
        }
        Ok(())
    }

    /// The envelope from at least `before` seconds before 0 to `end`.
    fn envelope(&self, before: f64, end: f64) -> Result<Vec<(f64, f64)>, String> {
        self.check()?;
        let length = self.length();
        let mut out = vec![];
        let passes = if self.repeat {
            (before / length).ceil() as i64
        } else {
            // not the first value of the first state, which is the bottom of its inrush
            out.extend([(-before, 1.0), (0.0, 1.0)]);
            0
        };
        let points: usize = self
            .steps
            .iter()
            .map(|s| self.states[s.0].shape.len() + 2)
            .sum();
        if self.repeat && ((before + end) / length + 2.0) * points as f64 > MAX_POINTS as f64 {
            return Err(format!(
                "flicker: a sequence of {length} s with {points} points is too fine for {end} s"
            ));
        }
        for pass in -passes.. {
            // from the number of the pass, so that errors do not add up
            let mut t0 = pass as f64 * length;
            if t0 >= end || (pass > 0 && !self.repeat) {
                break;
            }
            for (i, &(k, time)) in self.steps.iter().enumerate() {
                let last = !self.repeat && i + 1 == self.steps.len();
                let stop = if last { f64::INFINITY } else { time };
                let shape = &self.states[k].shape;
                let mut prev = shape[0];
                for &(t, u) in shape {
                    if t > stop {
                        // cut inside a straight piece
                        let x = (stop - prev.0) / (t - prev.0);
                        prev = (stop, prev.1 + x * (u - prev.1));
                        out.push((t0 + prev.0, prev.1));
                        break;
                    }
                    prev = (t, u);
                    out.push((t0 + t, u));
                }
                t0 += time;
                if !last && prev.0 < time {
                    out.push((t0, prev.1));
                }
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------------
// meter

/// A second-order (or first-order) section, transposed direct form II.
#[derive(Debug, Clone, Copy)]
struct Section {
    b: [f64; 3],
    a: [f64; 2],
    z: [f64; 2],
}

impl Section {
    /// Bilinear transform of (b0 + b1 s + b2 s^2) / (a0 + a1 s + a2 s^2), `k` = 2 x sample rate.
    fn new(b: [f64; 3], a: [f64; 3], k: f64) -> Section {
        let t = |c: [f64; 3]| {
            let (c1, c2) = (c[1] * k, c[2] * k * k);
            [c[0] + c1 + c2, 2.0 * (c[0] - c2), c[0] - c1 + c2]
        };
        let (b, a) = (t(b), t(a));
        Section {
            b: b.map(|x| x / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
            z: [0.0; 2],
        }
    }

    /// First order: the common factor of the transform is left out.
    fn first(b: [f64; 2], a: [f64; 2], k: f64) -> Section {
        let a0 = a[0] + a[1] * k;
        Section {
            b: [(b[0] + b[1] * k) / a0, (b[0] - b[1] * k) / a0, 0.0],
            a: [(a[0] - a[1] * k) / a0, 0.0],
            z: [0.0; 2],
        }
    }

    fn step(&mut self, x: f64) -> f64 {
        let y = self.b[0] * x + self.z[0];
        self.z[0] = self.b[1] * x - self.a[0] * y + self.z[1];
        self.z[1] = self.b[2] * x - self.a[1] * y;
        y
    }

    /// Gain at `th` = 2 pi f / sample rate, as (re, im).
    fn at(&self, th: f64) -> (f64, f64) {
        let ((s1, c1), (s2, c2)) = (sincos(th), sincos(2.0 * th));
        let n = (
            self.b[0] + self.b[1] * c1 + self.b[2] * c2,
            -self.b[1] * s1 - self.b[2] * s2,
        );
        let d = (
            1.0 + self.a[0] * c1 + self.a[1] * c2,
            -self.a[0] * s1 - self.a[1] * s2,
        );
        let q = d.0 * d.0 + d.1 * d.1;
        ((n.0 * d.0 + n.1 * d.1) / q, (n.1 * d.0 - n.0 * d.1) / q)
    }

    fn abs(&self, th: f64) -> f64 {
        let (r, i) = self.at(th);
        sqrt(r * r + i * i)
    }
}

/// Values per mains period.
const PER_PERIOD: usize = 32;
/// Every so many of them one goes to the statistics (200 / 240 per second).
const KEEP: usize = 8;

/// The meter from the squared relative voltage to the instantaneous flicker (1 = just visible).
#[derive(Debug, Clone)]
pub struct Meter {
    /// Values per second.
    rate: f64,
    weight: [Section; 6],
    smooth: Section,
    gain: f64,
    carrier: [f64; PER_PERIOD / 2],
    n: usize,
}

impl Meter {
    pub fn new(lamp: &Lamp) -> Meter {
        let rate = lamp.mains * PER_PERIOD as f64;
        let k = 2.0 * rate;
        let w = 2.0 * PI;
        // the low-pass is steep: its transform is exact at its corner (else 4000 changes per minute
        // read 0.5 % low)
        let low = |m: f64| {
            let c = w * lamp.low_pass;
            let at_corner = c / tan(c / k);
            Section::new(
                [1.0, 0.0, 0.0],
                [1.0, 2.0 * cos(m * PI / 12.0) / c, 1.0 / (c * c)],
                at_corner,
            )
        };
        let [g, l, w1, w2, w3, w4] = lamp.weight;
        let (l, w1, w2, w3, w4) = (w * l, w * w1, w * w2, w * w3, w * w4);
        let high = 1.0 / (w * s415::HIGH_PASS);
        let weight = [
            Section::first([0.0, high], [1.0, high], k),
            low(1.0),
            low(3.0),
            low(5.0),
            Section::new([0.0, g * w1, 0.0], [w1 * w1, 2.0 * l, 1.0], k),
            Section::new(
                [1.0, 1.0 / w2, 0.0],
                [1.0, 1.0 / w3 + 1.0 / w4, 1.0 / (w3 * w4)],
                k,
            ),
        ];
        let smooth = Section::first([1.0, 0.0], [1.0, s415::SMOOTHING], k);
        // The unit: a sine of 8.8 Hz with this change from top to bottom has the peak value 1. The
        // relative change of the square has the same amplitude `d` as that change.
        let th = w * 8.8 / rate;
        let d = weight.iter().fold(lamp.unit_8_8hz, |a, s| a * s.abs(th));
        let gain = 2.0 / (d * d * (1.0 + smooth.abs(2.0 * th)));
        // mean of 1 - cos 2wt over each interval
        let half = PI / (PER_PERIOD / 2) as f64;
        let flat = sin(half) / half;
        let mut carrier = [0.0; PER_PERIOD / 2];
        for (i, c) in carrier.iter_mut().enumerate() {
            *c = 1.0 - flat * cos((2 * i + 1) as f64 * half);
        }
        Meter {
            rate,
            weight,
            smooth,
            gain,
            carrier,
            n: 0,
        }
    }

    /// The next interval with the mean `u2` of the squared relative voltage (1 = the mean level).
    fn step(&mut self, u2: f64) -> f64 {
        let mut x = u2 * self.carrier[self.n % (PER_PERIOD / 2)] - 1.0;
        self.n += 1;
        for s in &mut self.weight {
            x = s.step(x);
        }
        self.gain * self.smooth.step(x * x)
    }
}

/// Pst of the instantaneous flicker values of one observation time (sorts them).
pub fn pst(p: &mut [f64]) -> f64 {
    p.sort_unstable_by(f64::total_cmp);
    let top = (p.len() - 1) as f64;
    // the level exceeded during `x` % of the time, linear between the values
    let level = |x: f64| {
        let at = top * (1.0 - x / 100.0);
        let i = at as usize;
        let hi = if i + 1 < p.len() { p[i + 1] } else { p[i] };
        p[i] + (at - i as f64) * (hi - p[i])
    };
    let sum: f64 = s415::PERCENTILES
        .iter()
        .map(|(w, xs)| w * xs.iter().map(|&x| level(x)).sum::<f64>() / xs.len() as f64)
        .sum();
    // smoothing never swings below zero by more than rounding
    if sum > 0.0 { sqrt(sum) } else { 0.0 }
}

/// Plt: the cubic mean.
pub fn plt(pst: &[f64]) -> f64 {
    cbrt(pst.iter().map(|p| p * p * p).sum::<f64>() / pst.len() as f64)
}

// ---------------------------------------------------------------------------------------------
// voltage changes

/// Voltage changes between steady states, all relative to the nominal voltage.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Changes {
    /// Largest difference between two neighbouring steady states.
    pub dc: f64,
    /// Largest distance from the steady state before a change, until the next one.
    pub dmax: f64,
    /// Longest time in one change with a distance above the 3.3 % of the d(t) rule (s).
    pub over: f64,
    /// False: the voltage never stood still for a second. dc is 0 then, `dmax` the whole range, a
    /// value that is not too low, and `over` counts from the highest voltage.
    pub steady: bool,
}

/// The changes in `u`, the relative rms voltages of the half periods, `rate` of them per second.
pub fn changes(u: &[f64], rate: f64) -> Changes {
    let (band, time) = s415::STEADY;
    let need = (time * rate).ceil() as usize;
    let mut c = Changes::default();
    // the next stretch of `need` values within +-band from `from` on
    let find = |from: usize| -> Option<usize> {
        let mut k = from;
        'start: while k + need <= u.len() {
            let (mut lo, mut hi) = (u[k], u[k]);
            for (i, &x) in u[k..k + need].iter().enumerate() {
                lo = if x < lo { x } else { lo };
                hi = if x > hi { x } else { hi };
                if hi - lo > 2.0 * band {
                    // whatever starts at or before the last value that is too far from this one fails
                    let far = u[k..k + i]
                        .iter()
                        .rposition(|&y| (y - x).abs() > 2.0 * band);
                    k += far.map_or(1, |f| f + 1);
                    continue 'start;
                }
            }
            return Some(k);
        }
        None
    };
    let mut last: Option<f64> = None;
    let mut from = 0;
    loop {
        let found = find(from);
        let until = found.unwrap_or(u.len());
        // the steady stretch and its level
        let (mut end, mut level) = (until, 0.0);
        if found.is_some() {
            let mid = u[until..until + need].iter().sum::<f64>() / need as f64;
            end = until + need;
            while end < u.len() && (u[end] - mid).abs() <= band {
                end += 1;
            }
            level = u[until..end].iter().sum::<f64>() / (end - until) as f64;
        }
        if let Some(before) = last {
            let mut over = 0;
            for &x in &u[from..until] {
                let d = (x - before).abs();
                c.dmax = if d > c.dmax { d } else { c.dmax };
                over += usize::from(d > s33::DT.0);
            }
            let over = over as f64 / rate;
            c.over = if over > c.over { over } else { c.over };
            if found.is_some() {
                let d = (level - before).abs();
                c.dc = if d > c.dc { d } else { c.dc };
                c.dmax = if d > c.dmax { d } else { c.dmax };
            }
        }
        if found.is_none() {
            break;
        }
        c.steady = true;
        last = Some(level);
        from = end;
    }
    if !c.steady {
        let (mut lo, mut hi) = (u[0], u[0]);
        for &x in u {
            lo = if x < lo { x } else { lo };
            hi = if x > hi { x } else { hi };
        }
        c.dmax = hi - lo;
        // one dip after the other, not the whole record
        let (mut now, mut most) = (0usize, 0usize);
        for &x in u {
            now = if hi - x > s33::DT.0 { now + 1 } else { 0 };
            most = most.max(now);
        }
        c.over = most as f64 / rate;
    }
    c
}

// ---------------------------------------------------------------------------------------------
// the whole measurement

#[derive(Debug, Clone, PartialEq)]
pub struct Report {
    pub changes: Changes,
    /// One value per 10 minutes.
    pub pst: Vec<f64>,
    /// Only with 12 values of Pst.
    pub plt: Option<f64>,
    pub notes: Vec<String>,
}

impl Report {
    pub fn worst_pst(&self) -> f64 {
        self.pst.iter().fold(0.0, |a, &b| if b > a { b } else { a })
    }
}

/// How long to measure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observe {
    /// 10 minutes: one Pst, no Plt.
    Short,
    /// 2 hours: 12 Pst and Plt.
    Long,
}

/// Before the measurement starts the filters settle for this time (s): six time constants of the
/// slowest one and more.
const WARM_UP: f64 = 60.0;

/// Runs the meter over a sequence of load states.
pub fn analyze(seq: &Sequence, lamp: &Lamp, observe: Observe) -> Result<Report, String> {
    let count = match observe {
        Observe::Short => 1,
        Observe::Long => s415::PLT_COUNT,
    };
    let window = s415::PST_TIME;
    let env = seq.envelope(WARM_UP, window * count as f64)?;
    let mut meter = Meter::new(lamp);
    let (rate, dt) = (meter.rate, 1.0 / meter.rate);
    let warm = (WARM_UP * rate) as i64;
    let per_window = (window * rate) as usize;
    let mut walk = Walk::new(&env);
    walk.square_to(-WARM_UP);
    // the mean square of the measured time
    let mean = {
        let mut w = Walk::new(&env);
        w.square_to(0.0);
        w.square_to(window * count as f64) / (window * count as f64)
    };
    if mean <= 0.0 {
        return Err("flicker: there is no voltage in the whole sequence".into());
    }
    let mut half = Vec::with_capacity((per_window * count + warm as usize) / (PER_PERIOD / 2));
    let mut sum = 0.0;
    let mut next = |i: i64, meter: &mut Meter| {
        let u2 = walk.square_to((i + 1) as f64 * dt) * rate;
        sum += u2;
        if (i + 1).rem_euclid(PER_PERIOD as i64 / 2) == 0 {
            half.push(sqrt(sum / (PER_PERIOD / 2) as f64));
            sum = 0.0;
        }
        meter.step(u2 / mean)
    };
    for i in -warm..0 {
        next(i, &mut meter);
    }
    let mut values = Vec::with_capacity(count);
    let mut p = Vec::with_capacity(per_window / KEEP);
    for w in 0..count {
        p.clear();
        for i in 0..per_window {
            let x = next((w * per_window + i) as i64, &mut meter);
            if i % KEEP == 0 {
                p.push(x);
            }
        }
        values.push(pst(&mut p));
    }
    if values.iter().any(|v| !v.is_finite()) {
        return Err("flicker: the meter gave no finite value".into());
    }
    let changes = changes(&half, 2.0 * lamp.mains);
    let mut notes = vec![];
    if !changes.steady {
        notes.push(
            "the voltage is never steady for 1 s: dmax is its whole range, dc is not defined, and \
             d(t) is the longest time below the highest voltage"
                .into(),
        );
    }
    let plt = (count == s415::PLT_COUNT).then(|| plt(&values));
    Ok(Report {
        changes,
        pst: values,
        plt,
        notes,
    })
}

/// How the equipment is switched: decides the limit of dmax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switching {
    /// No conditions.
    Any,
    /// By hand, or automatically more than twice a day with delayed or manual restart.
    Manual,
    /// Attended while in use, or automatically at most twice a day.
    Attended,
}

/// One value against its limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub name: &'static str,
    /// "%", "s" or "".
    pub unit: &'static str,
    pub value: f64,
    pub limit: f64,
}

impl Line {
    pub fn ok(&self) -> bool {
        self.value <= self.limit
    }
}

/// The report against the limits of IEC 61000-3-3. dc is left out when it is not defined.
pub fn judge(r: &Report, s: Switching) -> Vec<Line> {
    let line = |name, unit, value, limit| Line {
        name,
        unit,
        value,
        limit,
    };
    let dmax = s33::DMAX[match s {
        Switching::Any => 0,
        Switching::Manual => 1,
        Switching::Attended => 2,
    }];
    let mut v = vec![];
    if r.changes.steady {
        v.push(line("dc", "%", 100.0 * r.changes.dc, 100.0 * s33::DC));
    }
    v.push(line("dmax", "%", 100.0 * r.changes.dmax, 100.0 * dmax));
    v.push(line("d(t) > 3.3 %", "s", r.changes.over, s33::DT.1));
    v.push(line("Pst", "", r.worst_pst(), s33::PST));
    if let Some(p) = r.plt {
        v.push(line("Plt", "", p, s33::PLT));
    }
    v
}

#[cfg(test)]
#[path = "flicker_tests.rs"]
mod tests;
