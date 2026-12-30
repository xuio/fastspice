//! Pass criteria of an immunity test: what a signal of the board must not do while and after it
//! is disturbed. [`read`] takes the numbers from one waveform, [`judge`] holds them against the
//! limits, later and without the waveform (the numbers go through the journal of the runs).
//!
//! The waveform is the straight line between its points (as `.meas` and every viewer read it):
//! crossing times are interpolated and means are weighted with time, so the uneven steps of a
//! transient do not matter. Everything is counted from [`Window::start`] on; what the board does
//! before the disturbance (start-up) is not judged.
//!
//! * `min`, `max` with `outside_for`: the SUM of the time outside the window from `start` on.
//! * `min`, `max` with `after` (performance criterion B, "may be disturbed, must recover"): time
//!   outside is free until `end + after`; from then on none is allowed.
//! * `shift`: distance of the time-weighted mean from the mean of the run without disturbance over
//!   the SAME window (so start-up drift and ripple that both runs share cancel). With `after`
//!   both means start at `end + after`.
//! * `peak`, `energy`: stress of a part. `after` never excuses it.
//!
//! No verdict is ever made from data that cannot carry it: a value that is not finite, a run that
//! ends too early or a missing undisturbed run is an `Err` with the reason (the test is then
//! INCOMPLETE), never "ok".
//!
//! One period of a steady state is not a run: time outside comes back in every period, so a
//! caller that judges a periodic result must leave `outside_for` at 0.

/// The limits of one signal; the unit is the one of the signal (`energy`: J for a signal in W).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Criterion {
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Allowed time outside `min..max`, in sum (s). Not used with `after`.
    pub outside_for: f64,
    /// Back inside for good this long after the END of the disturbance (s).
    pub after: Option<f64>,
    pub shift: Option<f64>,
    /// Largest absolute value.
    pub peak: Option<f64>,
    /// Largest absolute value of the integral from `start` on. An absolute value, because a
    /// current counted the other way round must not turn stress into a pass.
    pub energy: Option<f64>,
}

/// The time of the disturbance (s): it begins at `start` and is over at `end`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Window {
    pub start: f64,
    pub end: f64,
}

/// What a [`Reading`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Time outside `min..max` from `start` on (s); `at`: where it is farthest outside.
    Outside,
    /// Time outside `min..max` from `end + after` on (s); `at`: the last moment outside.
    Late,
    /// Time-weighted mean (for `shift`).
    Mean,
    /// Largest absolute value.
    Peak,
    /// Largest absolute value of the integral from `start` on.
    Energy,
}

impl Kind {
    pub const ALL: [Kind; 5] = [
        Kind::Outside,
        Kind::Late,
        Kind::Mean,
        Kind::Peak,
        Kind::Energy,
    ];
    /// The name in a journal (`reset.outside`).
    pub fn name(self) -> &'static str {
        match self {
            Kind::Outside => "outside",
            Kind::Late => "late",
            Kind::Mean => "mean",
            Kind::Peak => "peak",
            Kind::Energy => "energy",
        }
    }
    pub fn parse(s: &str) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.name() == s)
    }
}

/// One measured number, without a verdict.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Reading {
    pub kind: Kind,
    pub value: f64,
    /// Time of the event (s); `None` when there was none (never outside) or for a mean.
    pub at: Option<f64>,
}

/// One number against its limit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Judged {
    pub kind: Kind,
    pub ok: bool,
    /// The reading; for [`Kind::Mean`] the distance from the undisturbed mean (>= 0).
    pub value: f64,
    pub limit: f64,
    pub at: Option<f64>,
}

impl Criterion {
    /// Refuses limits that cannot be meant: none at all, not finite, negative, `min` not below
    /// `max`, or an option without the limit it belongs to.
    pub fn check(&self) -> Result<(), String> {
        let named = [
            ("min", self.min),
            ("max", self.max),
            ("outside_for", Some(self.outside_for)),
            ("after", self.after),
            ("shift", self.shift),
            ("peak", self.peak),
            ("energy", self.energy),
        ];
        for (name, v) in named {
            let Some(v) = v else { continue };
            if !v.is_finite() {
                return Err(format!("{name} is not a finite number"));
            }
            if v < 0.0 && !matches!(name, "min" | "max") {
                return Err(format!("{name} = {v:e} is negative"));
            }
        }
        let window = self.min.is_some() || self.max.is_some();
        if !window && [self.shift, self.peak, self.energy] == [None; 3] {
            return Err("no limit: give min, max, shift, peak or energy".into());
        }
        if let (Some(a), Some(b)) = (self.min, self.max)
            && a >= b
        {
            return Err(format!("min = {a:e} is not below max = {b:e}"));
        }
        if self.outside_for > 0.0 && !window {
            return Err("outside_for needs min or max".into());
        }
        if self.after.is_some() {
            if !window && self.shift.is_none() {
                return Err("after needs min, max or shift (peak and energy count always)".into());
            }
            if self.outside_for > 0.0 {
                return Err("give after or outside_for, not both".into());
            }
        }
        Ok(())
    }

    /// How far `y` is outside `min..max` (0 inside).
    fn excess(&self, y: f64) -> f64 {
        let below = self.min.map_or(0.0, |m| m - y);
        let above = self.max.map_or(0.0, |m| y - m);
        let e = if below > above { below } else { above };
        if e > 0.0 { e } else { 0.0 }
    }
}

/// Calls `f(t0, y0, t1, y1)` for every piece of the waveform from `a` to its end, the first one
/// cut at `a`. A jump (two points at one time) is a piece of length 0.
fn pieces(t: &[f64], y: &[f64], a: f64, mut f: impl FnMut(f64, f64, f64, f64)) {
    for (tt, yy) in t.windows(2).zip(y.windows(2)) {
        if tt[1] <= a {
            continue;
        }
        let (mut t0, mut y0) = (tt[0], yy[0]);
        if t0 < a {
            y0 += (yy[1] - y0) * ((a - t0) / (tt[1] - t0));
            t0 = a;
        }
        f(t0, y0, tt[1], yy[1]);
    }
}

/// The part of a line from `y0` to `y1` that lies above `lim`, as fractions of its length.
fn above(y0: f64, y1: f64, lim: f64) -> Option<(f64, f64)> {
    match (y0 > lim, y1 > lim) {
        (true, true) => Some((0.0, 1.0)),
        (false, false) => None,
        (true, false) => Some((0.0, (y0 - lim) / (y0 - y1))),
        (false, true) => Some(((lim - y0) / (y1 - y0), 1.0)),
    }
}

/// Time outside `min..max` from `a` on, the time of the largest excess and the last moment
/// outside.
fn outside(t: &[f64], y: &[f64], a: f64, c: &Criterion) -> (f64, Option<f64>, Option<f64>) {
    let (mut sum, mut worst, mut last) = (0.0, (0.0, None), None);
    pieces(t, y, a, |t0, y0, t1, y1| {
        let h = t1 - t0;
        let over = c.max.and_then(|m| above(y0, y1, m));
        let under = c.min.and_then(|m| above(-y0, -y1, -m));
        for (p, q) in [over, under].into_iter().flatten() {
            sum += (q - p) * h;
            let end = t0 + q * h;
            if last.is_none_or(|l| end > l) {
                last = Some(end);
            }
        }
        // on a line the excess is largest at one of its ends
        for (tp, yp) in [(t0, y0), (t1, y1)] {
            let e = c.excess(yp);
            if e > worst.0 {
                worst = (e, Some(tp));
            }
        }
    });
    (sum, worst.1, last)
}

/// The largest absolute value seen and its time.
#[derive(Default)]
struct Largest {
    value: f64,
    at: Option<f64>,
}

impl Largest {
    fn see(&mut self, t: f64, v: f64) {
        if v.abs() > self.value {
            (self.value, self.at) = (v.abs(), Some(t));
        }
    }
    fn reading(self, kind: Kind) -> Reading {
        Reading {
            kind,
            value: self.value,
            at: self.at,
        }
    }
}

/// The numbers `c` needs from the waveform `y(t)`: one per given limit (`min` and `max` are one).
/// `Err`: why this run cannot be judged.
pub fn read(t: &[f64], y: &[f64], w: Window, c: &Criterion) -> Result<Vec<Reading>, String> {
    c.check()?;
    crate::input::check_axis(t)?;
    if y.len() != t.len() {
        return Err(format!("{} values for {} time points", y.len(), t.len()));
    }
    if let Some(i) = crate::input::first_non_finite(y) {
        return Err(format!("the signal is not finite at {:e} s", t[i]));
    }
    if !(w.start.is_finite() && w.end.is_finite() && w.start <= w.end) {
        return Err(format!(
            "the disturbance from {:e} s to {:e} s is no time span",
            w.start, w.end
        ));
    }
    let (first, last) = (t[0], t[t.len() - 1]);
    if first > w.start {
        return Err(format!(
            "the run begins at {first:e} s, after the start of the disturbance ({:e} s)",
            w.start
        ));
    }
    if last <= w.start || last < w.end {
        return Err(format!(
            "the run ends at {last:e} s, before the end of the disturbance ({:e} s)",
            w.end
        ));
    }
    let late = c.after.map(|d| w.end + d);
    if let Some(b) = late
        && last <= b
    {
        return Err(format!(
            "the run ends at {last:e} s, but the signal must be back at {b:e} s: nothing to judge after that"
        ));
    }
    let mut out = vec![];
    if c.min.is_some() || c.max.is_some() {
        let (value, worst, end) = outside(t, y, late.unwrap_or(w.start), c);
        out.push(match late {
            None => Reading {
                kind: Kind::Outside,
                value,
                at: worst,
            },
            Some(_) => Reading {
                kind: Kind::Late,
                value,
                at: end,
            },
        });
    }
    if c.shift.is_some() {
        let a = late.unwrap_or(w.start);
        let mut sum = 0.0;
        pieces(t, y, a, |t0, y0, t1, y1| sum += 0.5 * (y0 + y1) * (t1 - t0));
        out.push(Reading {
            kind: Kind::Mean,
            value: sum / (last - a),
            at: None,
        });
    }
    if c.peak.is_some() {
        let mut m = Largest::default();
        pieces(t, y, w.start, |t0, y0, t1, y1| {
            m.see(t0, y0);
            m.see(t1, y1);
        });
        out.push(m.reading(Kind::Peak));
    }
    if c.energy.is_some() {
        let mut m = Largest::default();
        let mut sum = 0.0;
        pieces(t, y, w.start, |t0, y0, t1, y1| {
            // the integral turns where the power changes its sign
            let h = t1 - t0;
            if (y0 < 0.0) != (y1 < 0.0) {
                let q = y0 / (y0 - y1);
                m.see(t0 + q * h, sum + 0.5 * y0 * q * h);
            }
            sum += 0.5 * (y0 + y1) * h;
            m.see(t1, sum);
        });
        out.push(m.reading(Kind::Energy));
    }
    Ok(out)
}

/// What a signal does in the time that is watched after a disturbance, in three equal parts.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rest {
    /// Outside `min..max` in the last tenth of that time.
    pub outside: bool,
    /// Time-weighted mean, largest and smallest value of each part.
    pub mean: [f64; 3],
    pub high: [f64; 3],
    pub low: [f64; 3],
}

/// The time from `end` (of the disturbance) to the last point. `None`: there is none, or no number.
pub fn rest(t: &[f64], y: &[f64], end: f64, c: &Criterion) -> Option<Rest> {
    let last = *t.last()?;
    let part = (last - end) / 3.0;
    if y.len() != t.len() || !(part > 0.0 && t[0] <= end) {
        return None;
    }
    let mut r = Rest {
        outside: outside(t, y, last - 0.3 * part, c).0 > 0.0,
        mean: [0.0; 3],
        high: [f64::NEG_INFINITY; 3],
        low: [f64::INFINITY; 3],
    };
    for k in 0..3 {
        let (a, b) = (end + k as f64 * part, end + (k + 1) as f64 * part);
        pieces(t, y, a, |t0, y0, t1, y1| {
            if t0 >= b {
                return;
            }
            // the piece ends at `b`
            let (t1, y1) = match t1 > b {
                true => (b, y0 + (y1 - y0) * ((b - t0) / (t1 - t0))),
                false => (t1, y1),
            };
            r.mean[k] += 0.5 * (y0 + y1) * (t1 - t0) / part;
            for v in [y0, y1] {
                if v > r.high[k] {
                    r.high[k] = v;
                }
                if v < r.low[k] {
                    r.low[k] = v;
                }
            }
        });
    }
    let all = r.mean.iter().chain(&r.high).chain(&r.low);
    all.copied().all(f64::is_finite).then_some(r)
}

/// Holds readings against their limits. `reference`: the readings of the same criterion from the
/// run without disturbance, needed for `shift`. `Err`: a reading or the reference is missing or
/// not finite, so there is no verdict.
pub fn judge(
    c: &Criterion,
    r: &[Reading],
    reference: Option<&[Reading]>,
) -> Result<Vec<Judged>, String> {
    c.check()?;
    let get = |r: &[Reading], k: Kind, whose: &str| -> Result<Reading, String> {
        match r.iter().find(|x| x.kind == k) {
            Some(x) if x.value.is_finite() => Ok(*x),
            Some(_) => Err(format!("the {} of {whose} is not finite", k.name())),
            None => Err(format!("no {} from {whose}", k.name())),
        }
    };
    let window = c.min.is_some() || c.max.is_some();
    let limits = [
        (
            Kind::Outside,
            (window && c.after.is_none()).then_some(c.outside_for),
        ),
        (Kind::Late, (window && c.after.is_some()).then_some(0.0)),
        (Kind::Mean, c.shift),
        (Kind::Peak, c.peak),
        (Kind::Energy, c.energy),
    ];
    let mut out = vec![];
    for (kind, limit) in limits {
        let Some(limit) = limit else { continue };
        let x = get(r, kind, "this run")?;
        let value = if kind == Kind::Mean {
            let base = reference.ok_or("shift needs the run without disturbance")?;
            (x.value - get(base, kind, "the run without disturbance")?.value).abs()
        } else {
            x.value
        };
        out.push(Judged {
            kind,
            ok: value <= limit,
            value,
            limit,
            at: x.at,
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: Window = Window {
        start: 1.0,
        end: 2.0,
    };

    fn near(a: f64, b: f64, what: &str) {
        assert!(
            (a - b).abs() <= 1e-12 * (1.0 + b.abs()),
            "{what}: {a} vs {b}"
        );
    }

    fn one(t: &[f64], y: &[f64], w: Window, c: Criterion) -> Reading {
        let r = read(t, y, w, &c).unwrap();
        assert_eq!(r.len(), 1);
        r[0]
    }

    fn ok(c: &Criterion, r: &[Reading], reference: Option<&[Reading]>) -> Vec<bool> {
        judge(c, r, reference)
            .unwrap()
            .iter()
            .map(|j| j.ok)
            .collect()
    }

    #[test]
    fn what_goes_on_after_the_disturbance() {
        let c = Criterion {
            max: Some(5.0),
            ..Default::default()
        };
        // over at 2 s, then three parts of 2 s: 0 to 4, 4 to 4, 4 to 6
        let t = [0.0, 2.0, 4.0, 5.0, 6.0, 8.0];
        let r = rest(&t, &[9.0, 0.0, 4.0, 4.0, 4.0, 6.0], 2.0, &c).unwrap();
        for (a, b) in r.mean.into_iter().zip([2.0, 4.0, 5.0]) {
            near(a, b, "mean");
        }
        assert_eq!((r.high, r.low), ([4.0, 4.0, 6.0], [0.0, 4.0, 4.0]));
        assert!(r.outside);
        // back for longer than the last tenth, 0.6 s
        let r = rest(
            &[0.0, 2.0, 7.0, 7.1, 8.0],
            &[9.0, 9.0, 9.0, 1.0, 1.0],
            2.0,
            &c,
        );
        assert!(!r.unwrap().outside);
        assert_eq!(rest(&t, &[0.0; 6], 8.0, &c), None);
        assert_eq!(rest(&t, &[f64::NAN; 6], 2.0, &c), None);
    }

    #[test]
    fn time_outside_is_interpolated_and_summed() {
        // triangle 3 -> 1 -> 3 between 1 s and 3 s, below 2 for half of it
        let (t, y) = ([0.0, 1.0, 2.0, 3.0, 4.0], [3.0, 3.0, 1.0, 3.0, 3.0]);
        let mut c = Criterion {
            min: Some(2.0),
            ..Default::default()
        };
        let r = one(&t, &y, W, c);
        near(r.value, 1.0, "time below 2");
        assert_eq!((r.kind, r.at), (Kind::Outside, Some(2.0)));
        assert_eq!(ok(&c, &[r], None), [false]);
        c.outside_for = 1.0 + 1e-9;
        assert_eq!(ok(&c, &[r], None), [true]);
        // both sides: a line from -1 to 5 against 0..4: a sixth of it on each side
        let c = Criterion {
            min: Some(0.0),
            max: Some(4.0),
            ..Default::default()
        };
        let w = Window {
            start: 0.0,
            end: 0.0,
        };
        near(
            one(&[0.0, 6.0], &[-1.0, 5.0], w, c).value,
            2.0,
            "both sides",
        );
        // touching a limit is inside
        let r = one(&[0.0, 1.0, 2.0], &[0.0, 4.0, 0.0], w, c);
        assert_eq!((r.value, r.at), (0.0, None));
    }

    #[test]
    fn nothing_before_the_start_counts() {
        // 9 V until 0.5 s, then a line to 0 V at 1.5 s: at the start (1 s) it is at 4.5 V
        let (t, y) = ([0.0, 0.5, 1.5, 3.0], [9.0, 9.0, 0.0, 0.0]);
        let c = Criterion {
            peak: Some(5.0),
            ..Default::default()
        };
        let r = one(&t, &y, W, c);
        near(r.value, 4.5, "peak from the start on");
        assert_eq!(r.at, Some(1.0));
        assert_eq!(ok(&c, &[r], None), [true]);
    }

    #[test]
    fn steps_and_needles_at_one_time() {
        // reset drops to 0 for exactly 0.25 s with vertical edges, plus a needle without width
        let t = [0.0, 1.5, 1.5, 1.75, 1.75, 2.0, 2.0, 2.0, 3.0];
        let y = [3.0, 3.0, 0.0, 0.0, 3.0, 3.0, -8.0, 3.0, 3.0];
        let c = Criterion {
            min: Some(2.0),
            outside_for: 0.3,
            peak: Some(7.0),
            ..Default::default()
        };
        let r = read(&t, &y, W, &c).unwrap();
        near(r[0].value, 0.25, "time in reset");
        assert_eq!((r[1].value, r[1].at), (8.0, Some(2.0)), "needle seen");
        assert_eq!(ok(&c, &r, None), [true, false]);
    }

    #[test]
    fn criterion_b_must_be_back_for_good() {
        let c = Criterion {
            min: Some(2.0),
            after: Some(1.0),
            ..Default::default()
        };
        // down from 1.2 s to 2.5 s, back before 3 s
        let t = [0.0, 1.2, 1.2, 2.5, 2.5, 5.0];
        let y = [3.0, 3.0, 0.0, 0.0, 3.0, 3.0];
        let r = one(&t, &y, W, c);
        assert_eq!((r.kind, r.value, r.at), (Kind::Late, 0.0, None));
        assert_eq!(ok(&c, &[r], None), [true]);
        // a second drop at 4 s is a failure, however short
        let t = [0.0, 1.2, 1.2, 2.5, 2.5, 4.0, 4.0, 4.001, 4.001, 5.0];
        let y = [3.0, 3.0, 0.0, 0.0, 3.0, 3.0, 0.0, 0.0, 3.0, 3.0];
        let r = one(&t, &y, W, c);
        near(r.at.unwrap(), 4.001, "last moment outside");
        assert_eq!(ok(&c, &[r], None), [false]);
        // the time counts from the END of the disturbance: a run to 3 s shows nothing after it
        let e = read(&[0.0, 3.0], &[3.0, 3.0], W, &c).unwrap_err();
        assert!(e.contains("must be back"), "{e}");
        // stress is not excused
        let p = Criterion {
            peak: Some(1.0),
            ..c
        };
        let r = read(&[0.0, 1.5, 2.0, 9.0], &[0.0, 5.0, 0.0, 3.0], W, &p);
        assert_eq!(ok(&p, &r.unwrap(), None), [false, false]);
    }

    #[test]
    fn shift_needs_and_uses_the_undisturbed_run() {
        let c = Criterion {
            shift: Some(5e-3),
            ..Default::default()
        };
        // uneven steps: the points crowd where the value is high, the mean must not follow them
        let t: Vec<f64> = (0..=100)
            .map(|i| 1.0 + i as f64 * 1e-3)
            .chain([2.0, 3.0])
            .collect();
        let mut y = vec![2.5; t.len()];
        for v in &mut y[..=100] {
            *v = 2.52;
        }
        y[0] = 2.52;
        let r = one(&t, &y, W, c);
        near(
            r.value,
            2.5 + 0.02 * (0.1 + 0.45) / 2.0,
            "time-weighted mean",
        );
        let base = one(&[0.0, 3.0], &[2.5, 2.5], W, c);
        let j = judge(&c, &[r], Some(&[base])).unwrap()[0];
        near(j.value, 0.0055, "shift");
        assert!(!j.ok);
        // the direction does not matter
        assert!(!judge(&c, &[base], Some(&[r])).unwrap()[0].ok);
        assert!(judge(&c, &[base], Some(&[base])).unwrap()[0].ok);
        assert!(judge(&c, &[r], None).unwrap_err().contains("without"));
        assert!(judge(&c, &[r], Some(&[])).is_err());
        // with `after` the disturbed part is left out
        let b = Criterion {
            after: Some(0.5),
            ..c
        };
        let r = one(&[0.0, 2.4, 2.4, 9.0], &[7.0, 7.0, 2.5, 2.5], W, b);
        near(r.value, 2.5, "mean after the recovery");
    }

    #[test]
    fn energy_is_the_largest_running_integral() {
        let c = Criterion {
            energy: Some(1.0),
            ..Default::default()
        };
        let w = Window {
            start: 0.0,
            end: 0.0,
        };
        // +3 W falling to -3 W over 2 s: 1.5 J at 1 s, 0 J at the end
        let r = one(&[0.0, 2.0], &[3.0, -3.0], w, c);
        near(r.value, 1.5, "energy at the turning point");
        near(r.at.unwrap(), 1.0, "its time");
        assert_eq!(ok(&c, &[r], None), [false]);
        // the current counted the other way round is the same stress
        near(one(&[0.0, 2.0], &[-3.0, 3.0], w, c).value, 1.5, "sign");
        near(one(&[0.0, 2.0], &[-3.0, -3.0], w, c).value, 6.0, "sign");
    }

    #[test]
    fn no_verdict_without_data() {
        let c = Criterion {
            min: Some(2.0),
            ..Default::default()
        };
        let bad = |t: &[f64], y: &[f64], w: Window| read(t, y, w, &c).unwrap_err();
        assert!(bad(&[0.0, 1.5, 3.0], &[3.0, f64::NAN, 3.0], W).contains("not finite"));
        assert!(bad(&[0.0, 3.0], &[3.0, f64::INFINITY], W).contains("not finite"));
        assert!(bad(&[0.0], &[3.0], W).contains("at least 2"));
        assert!(bad(&[0.0, 3.0], &[3.0], W).contains("time points"));
        assert!(bad(&[0.0, 1.9], &[3.0, 3.0], W).contains("before the end"));
        assert!(bad(&[1.1, 3.0], &[3.0, 3.0], W).contains("begins"));
        assert!(bad(&[0.0, 3.0, 2.0], &[3.0; 3], W).contains("decreases"));
        let back = Window {
            start: 2.0,
            end: 1.0,
        };
        assert!(bad(&[0.0, 3.0], &[3.0, 3.0], back).contains("no time span"));
        // a reading that is missing, of another criterion or broken in the journal
        assert!(judge(&c, &[], None).is_err());
        let nan = Reading {
            kind: Kind::Outside,
            value: f64::NAN,
            at: None,
        };
        assert!(judge(&c, &[nan], None).is_err());
    }

    #[test]
    fn limits_that_cannot_be_meant_are_refused() {
        let d = Criterion::default();
        for (c, word) in [
            (d, "no limit"),
            (
                Criterion {
                    min: Some(3.0),
                    max: Some(3.0),
                    ..d
                },
                "not below",
            ),
            (
                Criterion {
                    peak: Some(-1.0),
                    ..d
                },
                "negative",
            ),
            (
                Criterion {
                    max: Some(f64::NAN),
                    ..d
                },
                "finite",
            ),
            (
                Criterion {
                    outside_for: 1.0,
                    peak: Some(1.0),
                    ..d
                },
                "needs min or max",
            ),
            (
                Criterion {
                    after: Some(1.0),
                    peak: Some(1.0),
                    ..d
                },
                "after needs",
            ),
            (
                Criterion {
                    after: Some(1.0),
                    max: Some(1.0),
                    outside_for: 1.0,
                    ..d
                },
                "not both",
            ),
        ] {
            let e = c.check().unwrap_err();
            assert!(e.contains(word), "{word}: {e}");
        }
        assert_eq!(Kind::parse("late"), Some(Kind::Late));
        assert_eq!(Kind::parse("x"), None);
        assert!(Kind::ALL.iter().all(|k| Kind::parse(k.name()) == Some(*k)));
    }
}
