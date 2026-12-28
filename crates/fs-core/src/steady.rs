//! `.tran ... steady`: ends a transient at its steady state. The stop rule is
//! [`fs_spec::steady`]; here are the periods it is given and the window that is kept.
//!
//! **Period.** From the V and I sources when one of them is periodic: their common period (the
//! longest one when it holds at least [`BEAT_FREE`] periods of the source that does not fit).
//! Counting starts after the last event that does not repeat (a load step, the end of a PWL, the
//! `startup` ramp), so a run never ends before such an event. Without a periodic source the
//! circuit has to have a clock of its own: [`Finder`] looks for the voltage that crosses the
//! middle of its range most regularly. A circuit whose expressions read `time` (or with
//! Verilog-A, which may) can hold an event that shows nowhere: no early stop.
//!
//! **Signals.** Every node voltage, device-internal ones included, and every linear inductor's
//! current.
//!
//! **Window.** Once the rule holds, [`KEEP`] further periods are run from the first point at or
//! after the next period start on. That point is one the run makes anyway, and only the window's
//! end is a breakpoint: a breakpoint at the start moves the state (33 uA in a mains choke that
//! forgets it with 0.5 s) and the rule then sees a circuit that is not steady. Any [`KEEP`] whole
//! periods are as good as any others. At the end the rule must still hold, else the run goes on.
//! The points before the end are those of the same run without `steady`.

use fs_ir::{ExprNode, InstKind, Leaf, SteadyStop, Value, WaveKind};
use fs_spec::breakpoints::BreakTable;
use fs_spec::steady::{Detector, KEEP, Verdict};
use fs_spec::wave::Waveform;
use fs_spec::{fmax, fmin};

use crate::plan::Plan;

/// Periods that do not divide each other are accepted when the longer one holds this many of the
/// shorter: a period's mean then changes by less than 1 % of the short one's ripple.
const BEAT_FREE: f64 = 100.0;
/// Largest multiple of the longest source period taken as the common one.
const MAX_MULT: u32 = 64;
/// Relative tolerance on "an integer number of periods" (decimal input values).
const RATIO_TOL: f64 = 1e-9;

/// Finder: first interval looked at (fraction of tstop), crossings needed in one, largest
/// spread of their distances, hysteresis (fraction of the range).
const FIND_FIRST: f64 = 1.0 / 4096.0;
const FIND_COUNT: u32 = 12;
const FIND_SPREAD: f64 = 0.1;
const FIND_HYST: f64 = 0.25;

/// What the run did (`RunStats::steady`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SteadyReport {
    /// The run ended at its steady state.
    pub stopped: bool,
    /// Start of the rows kept, when the rows before it were dropped.
    pub from: Option<f64>,
    /// One log line.
    pub message: String,
}

/// What the sources say about the period.
#[derive(Clone, Debug, PartialEq)]
enum Clock {
    /// Periods of this length from this time on; a remark for the log.
    Sources(f64, f64, String),
    /// Constant sources from this time on.
    Own(f64),
}

/// Periods and last single event of one source.
fn source_events(w: &fs_ir::Wave, tstop: f64, exp_h: f64) -> (Vec<f64>, f64) {
    // a repetition that ends inside the run is an event, not a period
    let rep = |start: f64, per: f64, n: Option<f64>| match n {
        Some(n) if n > 0.0 && start + n * per < tstop => (vec![], start + n * per),
        _ => (vec![per], start),
    };
    let last = |ts: &[f64]| (ts.iter()).fold(0.0, |a, &t| if t < tstop { fmax(a, t) } else { a });
    let wave = match w.kind {
        WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
        WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
        WaveKind::Exp => Waveform::exp(&w.args, exp_h),
        WaveKind::Pwl => Waveform::pwl(&w.pwl),
        WaveKind::Sffm => Waveform::sffm(&w.args),
        WaveKind::Fra => Waveform::fra(&w.args),
    };
    match wave {
        Ok(Waveform::Pulse(p)) if p.v1 != p.v2 => match p.per {
            Some(per) if per > 0.0 && p.td + per < tstop => rep(p.td, per, p.ncycles),
            _ => {
                let a = p.td + p.tr;
                let b = a + p.ton;
                (vec![], last(&[p.td, a, b, b + p.tf]))
            }
        },
        Ok(Waveform::Sin(s)) if s.va != 0.0 && s.freq > 0.0 => rep(s.td, 1.0 / s.freq, s.ncycles),
        Ok(Waveform::Sffm(s)) if s.va != 0.0 && s.fc != 0.0 => {
            let mut v = vec![1.0 / s.fc.abs()];
            if s.mdi != 0.0 && s.fs != 0.0 {
                v.push(1.0 / s.fs.abs());
            }
            (v, 0.0)
        }
        Ok(Waveform::Exp(e)) if e.v1 != e.v2 => match e.period {
            Some(per) => (vec![per], e.td1),
            None => (vec![], last(&[e.td1, e.td2])),
        },
        Ok(Waveform::Pwl(p)) => {
            let ev = (p.pts.windows(2)).filter(|v| v[0].1 != v[1].1 && v[0].0 < tstop);
            (vec![], ev.fold(0.0, |a, v| fmax(a, v[1].0)))
        }
        Ok(Waveform::Fra(_)) | Err(_) => (vec![], f64::INFINITY),
        Ok(_) => (vec![], 0.0),
    }
}

/// The common period of `per` (each > 0): the period and a remark, or None.
fn common_period(per: &[f64]) -> Option<(f64, String)> {
    let long = per.iter().fold(0.0, |a, &p| fmax(a, p));
    let whole = |x: f64| (x - x.round()).abs() <= RATIO_TOL * x;
    let mut m = 1u32;
    let mut odd = None;
    for &p in per {
        let r = long / p;
        match (1..=MAX_MULT / m).find(|&k| whole(r * f64::from(m * k))) {
            Some(k) => m *= k,
            None if r >= BEAT_FREE => odd = Some(p),
            None => return None,
        }
    }
    let note = odd.map_or(String::new(), |p| {
        format!("; it is not a multiple of the source period {p:.6e} s, whose phase is not judged")
    });
    Some((long * f64::from(m), note))
}

/// Does a device of the circuit read `time` in an expression?
fn reads_time(c: &fs_ir::Circuit) -> bool {
    fn collect(v: &Value, out: &mut Vec<fs_ir::ExprId>) {
        match v {
            Value::Expr(e) => out.push(*e),
            Value::List(l) => l.iter().for_each(|v| collect(v, out)),
            _ => {}
        }
    }
    let mut todo = Vec::new();
    for i in &c.instances {
        i.params.iter().for_each(|p| collect(&p.value, &mut todo));
        todo.extend(i.laplace.iter().map(|l| l.input));
    }
    for m in &c.models {
        m.params.iter().for_each(|p| collect(&p.value, &mut todo));
    }
    let mut seen = vec![false; c.exprs.nodes.len()];
    while let Some(e) = todo.pop() {
        if std::mem::replace(&mut seen[e as usize], true) {
            continue;
        }
        match &c.exprs.nodes[e as usize] {
            ExprNode::Leaf(Leaf::Time) => return true,
            ExprNode::Op(_, a) => todo.extend(a.iter().copied()),
            _ => {}
        }
    }
    false
}

/// The clock of the plan's circuit, or why it cannot be told.
fn clock(p: &Plan, tstop: f64, maxstep: f64) -> Result<Clock, String> {
    let c = &p.circuit;
    if reads_time(c) {
        return Err(
            "a behavioral expression reads `time`: a later event cannot be ruled out".into(),
        );
    }
    if c.instances.iter().any(|i| i.kind == InstKind::Va) {
        return Err(
            "a Verilog-A model may read the time: a later event cannot be ruled out".into(),
        );
    }
    let startup =
        (c.analyses.iter()).any(|a| matches!(a, fs_ir::Analysis::Tran { startup: true, .. }));
    let mut from = if startup {
        fs_spec::defaults::STARTUP_RAMP.value
    } else {
        0.0
    };
    let mut per = Vec::new();
    for i in &c.instances {
        let Some(w) = i.source.as_ref().and_then(|s| s.wave.as_ref()) else {
            continue;
        };
        let (v, t) = source_events(w, tstop, fs_spec::wave::exp_scale(maxstep));
        // NaN counts as "until the end"
        if t.is_nan() || t >= tstop || v.iter().any(|x| !x.is_finite()) {
            return Err(format!(
                "the source {} changes up to the end of the run",
                i.name
            ));
        }
        per.extend(v);
        from = fmax(from, t);
    }
    if per.is_empty() {
        return Ok(Clock::Own(from));
    }
    let (t, note) =
        common_period(&per).ok_or("the periods of the sources have no usable common multiple")?;
    Ok(Clock::Sources((from / t).ceil() * t, t, note))
}

/// Rising crossings of `level`, re-armed below `level - hyst`.
#[derive(Clone, Copy, Debug)]
struct Trigger {
    level: f64,
    hyst: f64,
    armed: bool,
}

impl Trigger {
    /// The crossing on the straight line from `(ta, a)` to `(tb, b)`.
    fn step(&mut self, ta: f64, a: f64, tb: f64, b: f64) -> Option<f64> {
        if b < self.level - self.hyst {
            self.armed = true;
        }
        if self.armed && b >= self.level {
            self.armed = false;
            let f = if b > a {
                (self.level - a) / (b - a)
            } else {
                1.0
            };
            return Some(ta + (tb - ta) * fmax(0.0, fmin(1.0, f)));
        }
        None
    }
}

/// One voltage in the current interval of the [`Finder`].
#[derive(Clone, Copy, Debug)]
struct Track {
    lo: f64,
    hi: f64,
    trig: Option<Trigger>,
    /// Crossings, the time of the first and the last, the shortest and longest distance.
    n: u32,
    first: f64,
    last: f64,
    dmin: f64,
    dmax: f64,
}

impl Track {
    fn new(trig: Option<Trigger>) -> Track {
        Track {
            lo: f64::INFINITY,
            hi: f64::NEG_INFINITY,
            trig,
            n: 0,
            first: 0.0,
            last: 0.0,
            dmin: f64::INFINITY,
            dmax: 0.0,
        }
    }

    /// The trigger for the next interval from this one's range (None: it hardly moves).
    fn next(&self, reltol: f64, vntol: f64) -> Option<Trigger> {
        let range = self.hi - self.lo;
        let peak = fmax(self.lo.abs(), self.hi.abs());
        (range > 100.0 * (reltol * peak + vntol)).then_some(Trigger {
            level: self.lo + 0.5 * range,
            hyst: FIND_HYST * range,
            armed: false,
        })
    }

    /// Mean distance and relative spread, when regular.
    fn regular(&self) -> Option<(f64, f64)> {
        if self.n <= FIND_COUNT {
            return None;
        }
        let mean = (self.last - self.first) / f64::from(self.n - 1);
        let spread = (self.dmax - self.dmin) / mean;
        (spread <= FIND_SPREAD).then_some((mean, spread))
    }
}

/// Looks for the clock of a circuit without a periodic source, in intervals that double: each
/// one takes the levels from the ranges of the one before.
#[derive(Clone, Debug)]
struct Finder {
    end: f64,
    len: f64,
    tracks: Vec<Track>,
}

impl Finder {
    fn new(n: usize, t: f64, len: f64) -> Finder {
        Finder {
            end: t + len,
            len,
            tracks: vec![Track::new(None); n],
        }
    }

    /// A step of the voltages from `a` to `b`; the clock, once found: signal, trigger, period.
    fn step(
        &mut self,
        ta: f64,
        a: &[f64],
        tb: f64,
        b: &[f64],
        tol: [f64; 2],
    ) -> Option<(usize, Trigger, f64)> {
        for (k, tr) in self.tracks.iter_mut().enumerate() {
            tr.lo = fmin(tr.lo, b[k]);
            tr.hi = fmax(tr.hi, b[k]);
            let Some(tc) = tr.trig.as_mut().and_then(|g| g.step(ta, a[k], tb, b[k])) else {
                continue;
            };
            if tr.n == 0 {
                tr.first = tc;
            } else {
                tr.dmin = fmin(tr.dmin, tc - tr.last);
                tr.dmax = fmax(tr.dmax, tc - tr.last);
            }
            tr.last = tc;
            tr.n += 1;
        }
        if tb < self.end {
            return None;
        }
        // the longest regular distance; among equal ones the most regular
        let mut best: Option<(usize, f64, f64)> = None;
        for (k, tr) in self.tracks.iter().enumerate() {
            if let Some((d, s)) = tr.regular()
                && best.is_none_or(|(_, bd, bs)| d > 1.01 * bd || (d > 0.99 * bd && s < bs))
            {
                best = Some((k, d, s));
            }
        }
        if let Some((k, d, _)) = best {
            return self.tracks[k].trig.map(|g| (k, g, d));
        }
        self.len *= 2.0;
        self.end = tb + self.len;
        for tr in &mut self.tracks {
            *tr = Track::new(tr.next(tol[0], tol[1]));
        }
        None
    }
}

/// Where the periods end.
#[derive(Clone, Debug)]
enum Marks {
    /// `t0 + k * period`.
    Grid {
        t0: f64,
        period: f64,
        k: u64,
    },
    Find(Finder),
    /// Crossings of a signal: the last one and the mean distance.
    Cross {
        k: usize,
        trig: Trigger,
        last: f64,
        period: f64,
    },
    /// No early stop.
    Off,
}

/// The state of one run (module docs).
pub(crate) struct SteadyRun {
    mode: SteadyStop,
    tol: f64,
    tstop: f64,
    /// No window before it (`tstart` with `nodiscard`: only rows from there on are written).
    not_before: f64,
    /// Time tolerance for a landing.
    slack: f64,
    find_tol: [f64; 2],
    /// Unknowns judged: `nv` voltages, then currents.
    idx: Vec<u32>,
    nv: usize,
    floor: Vec<f64>,
    marks: Marks,
    det: Option<Detector>,
    /// The last point.
    t: f64,
    x: Vec<f64>,
    y: Vec<f64>,
    window: Window,
    /// Start of the rows kept.
    kept: Option<f64>,
    stopped: bool,
    /// Windows at whose end the rule failed; the first time a window did not fit before tstop.
    resumed: u32,
    /// The test that failed there last.
    broke: Option<Verdict>,
    no_room: Option<f64>,
    note: String,
    /// Why there is no early stop.
    why: Option<String>,
}

/// The periods kept.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Window {
    None,
    /// Starts at the first point from this time on.
    From(f64),
    Open {
        start: f64,
        end: f64,
    },
}

/// What a point means for the output.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Mark {
    No,
    /// The window starts at this point (its time).
    Begin(f64),
}

impl SteadyRun {
    /// `x`: the solution at t = 0.
    pub(crate) fn new(
        p: &Plan,
        tstop: f64,
        tstart: f64,
        maxstep: f64,
        slack: f64,
        x: &[f64],
    ) -> Option<Self> {
        let mode = p.tran?.steady;
        if mode == SteadyStop::Off {
            return None;
        }
        let mut idx: Vec<u32> = (0..p.venv0.len() as u32)
            .filter(|&u| p.venv0[u as usize] > 0.0)
            .collect();
        let nv = idx.len();
        idx.extend(&p.inds.br);
        let mut floor = vec![p.opts.vntol; nv];
        floor.resize(idx.len(), p.opts.abstol);
        let (mut note, mut why) = (String::new(), None);
        let marks = match clock(p, tstop, maxstep) {
            Ok(Clock::Sources(t0, period, n)) => {
                note = n;
                Marks::Grid { t0, period, k: 0 }
            }
            Ok(Clock::Own(from)) => Marks::Find(Finder::new(nv, from, FIND_FIRST * tstop)),
            Err(e) => {
                why = Some(e);
                Marks::Off
            }
        };
        let x0: Vec<f64> = idx.iter().map(|&u| x[u as usize]).collect();
        Some(SteadyRun {
            mode,
            tol: p.opts.sstol,
            tstop,
            not_before: if mode == SteadyStop::All { tstart } else { 0.0 },
            slack,
            find_tol: [p.opts.reltol, p.opts.vntol],
            nv,
            floor,
            marks,
            det: None,
            t: 0.0,
            y: x0.clone(),
            x: x0,
            idx,
            window: Window::None,
            kept: None,
            stopped: false,
            resumed: 0,
            broke: None,
            no_room: None,
            note,
            why,
        })
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    /// The accepted point `(t, x)`; posts the window's end to `bt`.
    pub(crate) fn point(&mut self, t: f64, x: &[f64], bt: &mut BreakTable) -> Mark {
        if matches!(self.marks, Marks::Off) {
            return Mark::No;
        }
        for (y, &u) in self.y.iter_mut().zip(&self.idx) {
            *y = x[u as usize];
        }
        self.periods(t);
        std::mem::swap(&mut self.x, &mut self.y);
        self.t = t;
        let slack = fmax(self.slack, 1e-15 * t);
        if self.window == Window::None && self.det.as_ref().is_some_and(Detector::steady) {
            self.window = Window::From(self.next_start(t));
        }
        match self.window {
            Window::From(a) if t >= a - slack => {
                let end = t + f64::from(KEEP) * self.period();
                if end > self.tstop + slack {
                    self.no_room.get_or_insert(t);
                    self.window = Window::None;
                    self.marks = Marks::Off;
                    return Mark::No;
                }
                bt.set(t, end);
                self.window = Window::Open { start: t, end };
                if self.mode == SteadyStop::Window {
                    self.kept = Some(t);
                    return Mark::Begin(t);
                }
            }
            Window::Open { end, .. } if t >= end - slack => {
                let last = self.det.as_ref().and_then(Detector::last);
                if last.is_some_and(|v| v.steady()) {
                    self.stopped = true;
                } else {
                    self.resumed += 1;
                    self.broke = last;
                    self.window = Window::None;
                }
            }
            _ => {}
        }
        Mark::No
    }

    fn period(&self) -> f64 {
        match self.marks {
            Marks::Grid { period, .. } | Marks::Cross { period, .. } => period,
            _ => 0.0,
        }
    }

    /// The first period start at or after `t` (and `not_before`).
    fn next_start(&self, t: f64) -> f64 {
        let (t0, period) = match self.marks {
            Marks::Grid { t0, period, .. } => (t0, period),
            Marks::Cross { last, period, .. } => (last, period),
            _ => return t,
        };
        let from = fmax(t, self.not_before);
        t0 + ((from - t0) / period - 1e-9).ceil() * period
    }

    /// Feeds the step from the last point to `(t, self.y)` to the rule, cut at the period ends.
    fn periods(&mut self, t: f64) {
        let (ta, slack) = (self.t, fmax(self.slack, 1e-15 * t));
        match &mut self.marks {
            Marks::Grid { t0, period, k } => loop {
                let end = *t0 + *k as f64 * *period;
                if end > t + slack {
                    break;
                }
                let tc = fmin(end, t);
                let xc = between(ta, &self.x, t, &self.y, tc);
                match &mut self.det {
                    None => self.det = Some(Detector::new(self.tol, self.floor.clone(), tc, &xc)),
                    Some(d) => {
                        d.advance(tc, &xc);
                        d.end_period();
                    }
                }
                *k += 1;
            },
            Marks::Find(f) => {
                if t <= f.end - f.len {
                    return;
                }
                if let Some((k, trig, period)) = f.step(ta, &self.x, t, &self.y, self.find_tol) {
                    self.marks = Marks::Cross {
                        k,
                        trig,
                        last: t,
                        period,
                    };
                }
                return;
            }
            Marks::Cross {
                k,
                trig,
                last,
                period,
            } => {
                let cut = trig.step(ta, self.x[*k], t, self.y[*k]);
                let d = cut.unwrap_or(t) - *last;
                let regular = (d - *period).abs() <= FIND_SPREAD * *period;
                if let Some(tc) = cut {
                    let xc = between(ta, &self.x, t, &self.y, tc);
                    match &mut self.det {
                        Some(det) if regular => {
                            *period += (d - *period) / f64::from(KEEP);
                            det.advance(tc, &xc);
                            det.end_period();
                        }
                        // the first crossing, or an odd distance: start again here
                        _ => {
                            self.det = Some(Detector::new(self.tol, self.floor.clone(), tc, &xc));
                        }
                    }
                    *last = tc;
                } else if d > 3.0 * *period {
                    // the clock stopped or left its level: look again
                    self.det = None;
                    self.window = Window::None;
                    self.marks = Marks::Find(Finder::new(self.nv, t, fmax(d, t / 8.0)));
                    return;
                }
            }
            Marks::Off => return,
        }
        if let Some(d) = &mut self.det
            && t > d.time()
        {
            d.advance(t, &self.y);
        }
    }

    fn name(&self, p: &Plan, k: usize) -> String {
        let name = &p.unk_name[self.idx[k] as usize];
        if k < self.nv {
            format!("V({name})")
        } else {
            name.to_string()
        }
    }

    /// The report at the end of the run at `t`.
    pub(crate) fn report(&self, p: &Plan, t: f64) -> SteadyReport {
        let period = self.period();
        let last = self.det.as_ref().and_then(|d| Some((d, d.last()?)));
        let again = match (self.resumed, self.broke) {
            (0, _) => String::new(),
            (n, b) => {
                let who = b.map_or(String::new(), |v| {
                    format!(
                        " (last: {}, {:.2} times the tolerance)",
                        self.name(p, v.signal),
                        v.ratio
                    )
                });
                format!("; {n} time(s) the state changed again after it had looked steady{who}")
            }
        };
        let message = if self.stopped
            && let Some((d, v)) = last
        {
            let start = match self.window {
                Window::Open { start, .. } => start,
                _ => t,
            };
            let what = if self.kept.is_some() {
                format!("kept: the last {KEEP} periods, from {start:.6e} s on")
            } else {
                "all rows kept (nodiscard)".to_string()
            };
            format!(
                "Steady state: stopped at t = {t:.6e} s after {} periods of {period:.6e} s{}; {what}. \
                 Largest possible distance from the steady state: {:.2} of the tolerance \
                 (.options sstol = {}), at {}; parts with time constants up to {:.3e} s are \
                 covered{again}",
                d.periods(),
                self.note,
                v.ratio,
                self.tol,
                self.name(p, v.signal),
                fs_spec::steady::SLOW * v.window as f64 * period,
            )
        } else {
            let why = if let Some(w) = &self.why {
                w.clone()
            } else if let Some(t) = self.no_room {
                format!("steady from t = {t:.6e} s on, but fewer than {KEEP} periods were left")
            } else if period == 0.0 {
                "no periodic source and no regular oscillation found, so there is no period to \
                 compare"
                    .into()
            } else if let Some((_, v)) = last {
                let what = match v.rule {
                    1 => "still changes from period to period",
                    _ => "drifts",
                };
                let help = if v.band > 1.0 {
                    format!(
                        "; the periods differ by up to {:.3} times the tolerance: if that is the \
                         time step and not the circuit, a smaller maximum time step (the 4th \
                         number of .tran) or a larger sstol helps",
                        v.band
                    )
                } else {
                    String::new()
                };
                format!(
                    "{} {what}: up to {:.3} times the tolerance (.options sstol = {}) from its \
                     steady state{help}",
                    self.name(p, v.signal),
                    v.ratio,
                    self.tol
                )
            } else {
                format!(
                    "too few periods of {period:.6e} s ({})",
                    self.det.as_ref().map_or(0, Detector::periods)
                )
            };
            let rows = match self.kept {
                Some(a) => format!("rows kept from {a:.6e} s on"),
                None => "all rows kept".into(),
            };
            format!(
                "NOTICE: lt:tran:steady: no early stop, the run went to tstop = {t:.6e} s: \
                 {why}{again}; {rows}"
            )
        };
        SteadyReport {
            stopped: self.stopped,
            from: self.kept,
            message,
        }
    }
}

/// The straight line from `(ta, a)` to `(tb, b)` at `t`.
fn between(ta: f64, a: &[f64], tb: f64, b: &[f64], t: f64) -> Vec<f64> {
    if t >= tb || tb <= ta {
        return b.to_vec();
    }
    let f = (t - ta) / (tb - ta);
    a.iter().zip(b).map(|(a, b)| a + (b - a) * f).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_periods() {
        let t = |v: &[f64]| common_period(v).map(|(t, n)| (t, n.is_empty()));
        assert_eq!(t(&[1e-5]), Some((1e-5, true)));
        assert_eq!(t(&[1e-5, 1e-3]), Some((1e-3, true)));
        assert_eq!(t(&[2.0, 3.0]), Some((6.0, true)));
        assert_eq!(t(&[2.0, 3.0, 5.0]), Some((30.0, true)));
        // mains and a clock that does not fit: one mains period
        assert_eq!(t(&[0.02, 15.15e-6]), Some((0.02, false)));
        // a beat of 100 kHz and 100.1 kHz
        assert_eq!(t(&[1e-5, 1.0 / 100.1e3]), None);
    }

    #[test]
    fn events_of_sources() {
        let w = |kind, args: &[f64], pwl: &[(f64, f64)], n| {
            let w = fs_ir::Wave {
                kind,
                args: args.to_vec(),
                ncycles: n,
                pwl: pwl.to_vec(),
                pwl_repeat: None,
            };
            source_events(&w, 1.0, 1e-7)
        };
        let pulse = |a: &[f64], n| w(WaveKind::Pulse, a, &[], n);
        assert_eq!(
            pulse(&[0.0, 1.0, 0.1, 0.0625, 0.0625, 0.25, 0.5], None),
            (vec![0.5], 0.1)
        );
        // a load step; its return after tstop is no event of the run
        assert_eq!(
            pulse(&[0.0, 1.0, 0.25, 0.25, 0.25, 5.0, 10.0], None),
            (vec![], 0.5)
        );
        // three pulses, then rest
        assert_eq!(
            pulse(&[0.0, 1.0, 0.0, 0.01, 0.01, 0.1, 0.25], Some(3.0)),
            (vec![], 0.75)
        );
        assert_eq!(
            pulse(&[1.0, 1.0, 0.0, 0.01, 0.01, 0.1, 0.25], None),
            (vec![], 0.0)
        );
        assert_eq!(
            w(WaveKind::Sin, &[0.0, 1.0, 4.0, 0.5], &[], None),
            (vec![0.25], 0.5)
        );
        let pwl = [(0.0, 0.0), (0.1, 1.0), (0.3, 1.0), (0.4, 1.0)];
        assert_eq!(w(WaveKind::Pwl, &[], &pwl, None), (vec![], 0.1));
        // still moving at tstop
        assert!(w(WaveKind::Pwl, &[], &[(0.0, 0.0), (3.0, 1.0)], None).1 >= 1.0);
    }

    #[test]
    fn the_finder_takes_the_regular_signal() {
        // 0: a sawtooth of 1 s, 1: a ringing node, 2: a constant
        let at = |t: f64| {
            let ph = t.rem_euclid(1.0);
            let ring = if ph < 0.3 {
                (ph * 20.0).rem_euclid(1.0)
            } else {
                0.0
            };
            vec![ph, ring, 5.0]
        };
        let mut f = Finder::new(3, 0.0, 2.0);
        let (mut a, mut found) = (at(0.0), None);
        for i in 1..20_000 {
            let (t, b) = (f64::from(i) * 0.01, at(f64::from(i) * 0.01));
            found = f.step(t - 0.01, &a, t, &b, [1e-3, 1e-6]);
            if found.is_some() {
                break;
            }
            a = b;
        }
        let (k, _, d) = found.unwrap();
        assert_eq!(k, 0);
        assert!((d - 1.0).abs() < 1e-3, "{d}");
    }
}
