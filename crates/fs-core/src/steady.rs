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
//!
//! **Delays** (lines, `.sNp` parts in the form of a line, `delay()`, `laplace=`). What goes into a delay shows
//! at its end only: with one longer than the periods looked at the circuit looks steady while the
//! first wave is still on its way. The last third of the time, which the rule looks at, has to hold
//! the longest delay twice ([`DELAYS`]): there and back, as the far end may be shorted.
//!
//! **After the end** [`crate::steadycheck`] may ask for further periods, with half the steps
//! and without the default inductor damping, to see whether the result depends on them.

use fs_ir::{ExprNode, InstKind, Leaf, SteadyStop, Value, WaveKind};
use fs_spec::breakpoints::BreakTable;
use fs_spec::steady::{Ahead, Detector, KEEP, Verdict};
use fs_spec::wave::Waveform;
use fs_spec::{fmax, fmin};

use crate::plan::Plan;
use crate::steadycheck::{At, Check, Start, What};
use crate::steadyjump::{Ask, Lead, PHASE, WORTH};
use crate::transtate::Loaded;

/// Periods that do not divide each other are accepted when the longer one holds this many of the
/// shorter: a period's mean then changes by less than 1 % of the short one's ripple.
const BEAT_FREE: f64 = 100.0;
/// Largest multiple of the longest source period taken as the common one.
const MAX_MULT: u32 = 64;
/// Relative tolerance on "an integer number of periods" (decimal input values).
const RATIO_TOL: f64 = 1e-9;

/// Not steady before this many times the longest delay.
const DELAYS: f64 = 6.0;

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
    /// What the checks of the settled result found: WARNING and NOTICE lines.
    pub checks: Vec<String>,
    /// Points and Newton iterations of the checks; the other statistics do not have them.
    pub check_points: u64,
    pub check_iterations: u64,
    /// Of a run that did not stop by itself, per signal: how far it will still move, about, as a
    /// share of its largest value ([`Detector::ahead`]). No output shows it.
    pub ahead: Vec<(String, Ahead)>,
    /// The period, of a run that ended at its steady state and has one.
    pub period: Option<f64>,
}

impl SteadyReport {
    /// The log lines.
    pub fn lines(&self) -> Vec<String> {
        let first = std::iter::once(&self.message);
        first.chain(&self.checks).cloned().collect()
    }
}

/// What the sources say about the period.
#[derive(Clone, Debug, PartialEq)]
enum Clock {
    /// Periods of this length from this time on; a remark for the log; the sources' periods.
    Sources(f64, f64, String, Vec<f64>),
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
        WaveKind::Tones => Waveform::tones(&w.args),
        WaveKind::File => Waveform::file(w),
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
        // a negative frequency is a sine that runs backwards; Ncycles does not end it
        Ok(Waveform::Sin(s)) if s.va != 0.0 && s.freq < 0.0 => rep(s.td, -1.0 / s.freq, None),
        // without a frequency: Va sin(Phi) up to Td, from there on it decays with Theta
        Ok(Waveform::Sin(s)) if s.va != 0.0 && s.theta != 0.0 && s.phi != 0.0 => {
            if s.theta < 0.0 && s.td < tstop {
                (vec![], f64::INFINITY)
            } else {
                (vec![], last(&[s.td]))
            }
        }
        Ok(Waveform::Sffm(s)) if s.va != 0.0 && (s.fc != 0.0 || (s.mdi != 0.0 && s.fs != 0.0)) => {
            let mut v = Vec::new();
            if s.fc != 0.0 {
                v.push(1.0 / s.fc.abs());
            }
            if s.mdi != 0.0 && s.fs != 0.0 {
                v.push(1.0 / s.fs.abs());
            }
            (v, 0.0)
        }
        Ok(Waveform::Tones(s)) => {
            let f: Vec<f64> = (s.tones.iter())
                .filter(|t| t.va != 0.0)
                .map(|t| t.freq)
                .collect();
            let mut v: Vec<f64> = f.iter().map(|f| 1.0 / f).collect();
            // a slowly modulated carrier: far more than MAX_MULT periods of any tone
            if common_period(&v).is_none() {
                v.extend(tones_period(&f));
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
        Ok(Waveform::File(s)) => (vec![], s.time(s.pcm.frames() - 1)),
        Ok(Waveform::Fra(_)) | Err(_) => (vec![], f64::INFINITY),
        Ok(_) => (vec![], 0.0),
    }
}

/// The common period of the tones of one source (Hz), from the numbers of its card: whole mHz
/// within the rounding of a sum or difference of two of them. `None`: there are finer ones.
fn tones_period(f: &[f64]) -> Option<f64> {
    let top = f.iter().fold(0.0, |a, &x| fmax(a, x)) * 1e3;
    let mut g = 0u64;
    for x in f.iter().map(|x| x * 1e3) {
        let n = x.round();
        if !(n >= 1.0 && top < 9e15 && (x - n).abs() <= 4.0 * f64::EPSILON * top) {
            return None;
        }
        let (mut a, mut b) = (g, n as u64);
        while b != 0 {
            (a, b) = (b, a % b);
        }
        g = a;
    }
    (g > 0).then(|| 1e3 / g as f64)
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
    Ok(Clock::Sources((from / t).ceil() * t, t, note, per))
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
#[derive(Clone)]
pub(crate) struct SteadyRun {
    mode: SteadyStop,
    tol: f64,
    tstop: f64,
    /// Not steady before this time ([`DELAYS`]).
    settles: f64,
    /// The longest delay of the circuit.
    delay: f64,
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
    maxstep: f64,
    gear: bool,
    /// The fastest source (or the circuit's own clock), rad/s.
    omega: f64,
    /// Step errors: so far, at the last period's end, of each of the last [`KEEP`] periods.
    step: f64,
    step0: f64,
    steps: [f64; KEEP as usize],
    ends: u64,
    check: Option<Box<Check>>,
    /// A check runs: the kept window is complete.
    probe: bool,
    /// `steady jump`: the periods so far; or why the run can only wait.
    pub(crate) lead: Option<Result<Box<Lead>, String>>,
    /// The period whose state was asked for last.
    asked: usize,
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
    /// `x`: the solution at the start of the run, `from`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        p: &Plan,
        from: f64,
        tstop: f64,
        tstart: f64,
        maxstep: f64,
        slack: f64,
        delay: f64,
        x: &[f64],
    ) -> Option<Self> {
        let mode = p.tran?.steady;
        if mode == SteadyStop::Off {
            return None;
        }
        let mut idx: Vec<u32> = (0..p.venv0.len() as u32)
            .filter(|&u| p.venv0[u as usize] > 0.0)
            .collect();
        // (temperatures settle by rounds, heatround.rs)
        let hot = crate::heat::nodes(p);
        idx.retain(|u| !hot.contains(u));
        let nv = idx.len();
        idx.extend(&p.inds.br);
        let mut floor = vec![p.opts.vntol; nv];
        floor.resize(idx.len(), p.opts.abstol);
        let (mut note, mut why) = (String::new(), None);
        let mut tones = Vec::new();
        let mut begin = from;
        let marks = match clock(p, tstop, maxstep) {
            Ok(Clock::Sources(t0, period, n, per)) => {
                note = n;
                tones = per;
                begin = fmax(t0, from);
                let k = fmax((from - t0) / period - 1e-9, 0.0).ceil() as u64;
                Marks::Grid { t0, period, k }
            }
            Ok(Clock::Own(t)) => {
                begin = fmax(t, from);
                Marks::Find(Finder::new(nv, fmax(t, from), FIND_FIRST * (tstop - from)))
            }
            Err(e) => {
                why = Some(e);
                Marks::Off
            }
        };
        let x0: Vec<f64> = idx.iter().map(|&u| x[u as usize]).collect();
        let lead = (mode == SteadyStop::Jump && why.is_none()).then(|| match marks {
            Marks::Grid { .. } => Lead::new(p, &idx, nv, delay).map(Box::new),
            _ => Err("the circuit has a clock of its own".into()),
        });
        Some(SteadyRun {
            mode,
            tol: p.opts.sstol,
            tstop,
            settles: begin + DELAYS * delay,
            delay,
            not_before: if mode == SteadyStop::All {
                tstart
            } else {
                from
            },
            slack,
            find_tol: [p.opts.reltol, p.opts.vntol],
            nv,
            floor,
            marks,
            det: None,
            t: from,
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
            maxstep,
            gear: p.opts.method == fs_ir::Method::Gear,
            omega: tones.iter().fold(0.0, |a, t| fmax(a, 1.0 / t)) * 2.0 * std::f64::consts::PI,
            step: 0.0,
            step0: 0.0,
            steps: [0.0; KEEP as usize],
            ends: 0,
            check: None,
            probe: false,
            lead,
            asked: 0,
        })
    }

    /// Rows are kept from `t` on: the run went on from a computed state.
    pub(crate) fn keep_from(&mut self, t: f64) {
        self.kept = Some(t);
    }

    /// At an accepted point: does the settled state follow from the periods so far, or did a
    /// computed one hold? `last`: the time of the point before; `state`: the state of the circuit
    /// so far on the way from there.
    pub(crate) fn ask(
        &mut self,
        p: &Plan,
        last: f64,
        state: impl FnOnce(f64) -> Result<Loaded, String>,
    ) -> Ask {
        let Some(Ok(lead)) = &mut self.lead else {
            return Ask::Nothing;
        };
        if lead.testing() {
            return lead.tested();
        }
        let Marks::Grid { t0, period, k } = self.marks else {
            return Ask::Nothing;
        };
        let at = t0 + (k as f64 - 1.0 + PHASE) * period;
        if self.window != Window::None || self.asked == lead.periods() || self.t < at {
            return Ask::Nothing;
        }
        self.asked = lead.periods();
        // (a new state needs room for the stop rule)
        if at < last || !lead.wants_state() || self.tstop - self.t < WORTH * period {
            return Ask::Nothing;
        }
        match state((at - last) / (self.t - last)) {
            Ok(s) => lead.state(p, s),
            Err(why) => {
                self.lead = Some(Err(why));
                Ask::Nothing
            }
        }
    }

    /// Periods left out by jumps.
    fn left_out(&self) -> f64 {
        match &self.lead {
            Some(Ok(l)) => l.left_out,
            _ => 0.0,
        }
    }

    /// For the log: was the state computed?
    fn computed(&self) -> String {
        match &self.lead {
            None => String::new(),
            Some(Ok(l)) if l.jumps > 0 => {
                let run = l.spent + self.det.as_ref().map_or(0, |d| d.periods() as usize);
                let from = format!("{} jump(s) from the first {} periods on", l.jumps, l.before);
                let what = match self.stopped {
                    true => format!("the settled state was computed, not waited for: {from}"),
                    false => format!("{from} to a computed state, where the circuit did not stay"),
                };
                format!("; {what}, {run} periods run in all (.tran ... steady wait turns this off)")
            }
            Some(Ok(l)) => format!("; only waited, nothing computed: {}", l.why),
            Some(Err(why)) => format!("; only waited, nothing computed: {why}"),
        }
    }

    /// Finished periods, while the rule looks whether they are steady.
    pub(crate) fn looking(&self) -> Option<u64> {
        let test = matches!(&self.lead, Some(Ok(l)) if l.testing());
        (self.window == Window::None && !self.probe && !test)
            .then(|| self.det.as_ref().map_or(0, Detector::periods))
    }

    /// The kept periods begin at the point just made.
    pub(crate) fn begins(&self) -> bool {
        matches!(self.window, Window::Open { start, .. } if start == self.t)
    }

    pub(crate) fn stopped(&self) -> bool {
        self.stopped
    }

    /// The next check of the settled result and the time it ends. Its points are not
    /// part of the result. Call when [`SteadyRun::stopped`].
    pub(crate) fn next_check(&mut self, p: &Plan) -> Option<(What, f64)> {
        let c = self.check.as_mut()?;
        let what = c.next()?;
        let end = self.t + f64::from(c.left()) * self.period();
        if end > self.tstop && !self.same_after(p, end) {
            if let Some(c) = &mut self.check {
                c.fail("a source changes after tstop");
            }
            return None;
        }
        self.probe = true;
        self.stopped = false;
        Some((what, end))
    }

    /// The sources go on as they are until `t`, past tstop.
    fn same_after(&self, p: &Plan, t: f64) -> bool {
        let at = |t| clock(p, t, self.maxstep).ok();
        at(1.01 * t).is_some_and(|c| Some(c) == at(self.tstop))
    }

    /// The running check cannot end.
    pub(crate) fn fail_check(&mut self, why: &str) {
        if let Some(c) = &mut self.check {
            c.fail(why);
        }
    }

    /// The report of the stop with what the checks found so far.
    pub(crate) fn with_checks(&self, p: &Plan, stop: &SteadyReport) -> SteadyReport {
        let mut r = stop.clone();
        if let Some(c) = &self.check {
            let (tail, lines) = c.report(p, &|k| self.name(p, k));
            r.message += &tail;
            r.checks = lines;
        }
        r
    }

    /// The step errors of the last periods.
    fn count(&mut self) {
        if let Marks::Cross { period, .. } = self.marks {
            self.omega = 2.0 * std::f64::consts::PI / period;
        }
        let n = self.det.as_ref().map_or(0, Detector::periods);
        if n > self.ends {
            let new = (n - self.ends).min(u64::from(KEEP));
            for k in n - new..n {
                self.steps[(k % u64::from(KEEP)) as usize] =
                    (self.step - self.step0) / (n - self.ends) as f64;
            }
        }
        if n != self.ends {
            (self.ends, self.step0) = (n, self.step);
        }
    }

    /// The checks of the kept window that starts at the last point.
    fn plan_checks(&self, p: &Plan, full: &[f64]) -> Box<Check> {
        let period = self.period();
        let start = Start {
            plan: p,
            periods: self.t / period + self.left_out(),
            period,
            own: matches!(self.marks, Marks::Cross { .. }),
            step: self.steps.iter().sum::<f64>() / f64::from(KEEP),
            omega: self.omega,
            tol: self.tol,
            gear: self.gear,
            idx: &self.idx,
            floor: &self.floor,
            slack: self.slack,
        };
        Check::new(&start, self.t, full)
    }

    /// The accepted point `(t, x)`, made with a step of this `order` (`plain`: its row is not blended); posts the window's end to
    /// `bt`.
    pub(crate) fn point(
        &mut self,
        p: &Plan,
        t: f64,
        order: u32,
        plain: bool,
        x: &[f64],
        bt: &mut BreakTable,
    ) -> Mark {
        if matches!(self.marks, Marks::Off) {
            return Mark::No;
        }
        for (y, &u) in self.y.iter_mut().zip(&self.idx) {
            *y = x[u as usize];
        }
        if let Some(c) = &mut self.check
            && c.point(&At {
                t,
                order,
                plain,
                x: &self.y,
                full: x,
            })
        {
            self.stopped = true;
        }
        if self.probe {
            self.t = t;
            return Mark::No;
        }
        self.step += fs_spec::steady::step_error(self.omega * (t - self.t), order, self.gear);
        self.periods(t);
        self.count();
        std::mem::swap(&mut self.x, &mut self.y);
        self.t = t;
        let slack = fmax(self.slack, 1e-15 * t);
        if self.window == Window::None
            && t >= self.settles
            && self.det.as_ref().is_some_and(Detector::steady)
        {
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
                self.check = Some(self.plan_checks(p, x));
                self.window = Window::Open { start: t, end };
                if self.mode != SteadyStop::All {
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
                    self.check = None;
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
                        if let Some(Ok(l)) = &mut self.lead {
                            l.period(d.mean());
                        }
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
                    self.check = None;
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
                 covered{again}{}",
                d.periods(),
                self.note,
                v.ratio,
                self.tol,
                self.name(p, v.signal),
                fs_spec::steady::SLOW * v.window as f64 * period,
                self.computed(),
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
            } else if let Some((_, v)) = last.filter(|_| t >= self.settles) {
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
                let few = format!(
                    "too few periods of {period:.6e} s ({})",
                    self.det.as_ref().map_or(0, Detector::periods)
                );
                match self.delay > 0.0 && t < self.settles {
                    true => format!(
                        "{few}: {} {:.3e} s, so nothing is known before t = {:.3e} s",
                        fs_spec::steady::DELAYED,
                        self.delay,
                        self.settles
                    ),
                    false => few,
                }
            };
            let rows = match self.kept {
                Some(a) => format!("rows kept from {a:.6e} s on"),
                None => "all rows kept".into(),
            };
            format!(
                "NOTICE: lt:tran:steady: no early stop, the run went to tstop = {t:.6e} s: \
                 {why}{again}; {rows}{}",
                self.computed()
            )
        };
        SteadyReport {
            stopped: self.stopped,
            from: self.kept,
            message,
            period: (self.stopped && period > 0.0).then_some(period),
            ahead: match &self.det {
                Some(d) if !self.stopped => (d.ahead().into_iter().enumerate())
                    .map(|(k, a)| (self.name(p, k), a))
                    .collect(),
                _ => Vec::new(),
            },
            ..Default::default()
        }
    }
}

/// The straight line from `(ta, a)` to `(tb, b)` at `t`.
pub(crate) fn between(ta: f64, a: &[f64], tb: f64, b: &[f64], t: f64) -> Vec<f64> {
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
                samples: None,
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
        // Backwards; a level that decays from Td on; one that grows; a constant
        let sin = |a: &[f64]| w(WaveKind::Sin, a, &[], None);
        assert_eq!(sin(&[0.0, 1.0, -4.0, 0.5]), (vec![0.25], 0.5));
        assert_eq!(sin(&[0.0, 1.0, 0.0, 0.5, 9.0, 90.0]), (vec![], 0.5));
        assert_eq!(sin(&[0.0, 1.0, 0.0, 5.0, 9.0, 90.0]), (vec![], 0.0));
        assert!(sin(&[0.0, 1.0, 0.0, 0.5, -9.0, 90.0]).1 >= 1.0);
        assert_eq!(sin(&[0.0, 1.0, 0.0, 0.5, 0.0, 90.0]), (vec![], 0.0));
        // a carrier of 0 Hz still moves with the signal
        let sffm = |a: &[f64]| w(WaveKind::Sffm, a, &[], None);
        assert_eq!(sffm(&[0.0, 1.0, 0.0, 2.0, 4.0]), (vec![0.25], 0.0));
        assert_eq!(sffm(&[0.0, 1.0, 8.0, 2.0, 4.0]), (vec![0.125, 0.25], 0.0));
        let pwl = [(0.0, 0.0), (0.1, 1.0), (0.3, 1.0), (0.4, 1.0)];
        assert_eq!(w(WaveKind::Pwl, &[], &pwl, None), (vec![], 0.1));
        // 80 % AM: the common period of the three tones; a tone without a level is no event
        let am = |fam: f64| {
            let t = [
                0.0,
                1.0,
                80e6,
                0.0,
                0.4,
                80e6 - fam,
                90.0,
                0.4,
                80e6 + fam,
                -90.0,
            ];
            common_period(&w(WaveKind::Tones, &t, &[], None).0).map(|(t, n)| (t, n.is_empty()))
        };
        assert_eq!(am(1e3), Some((1e-3, true)));
        assert_eq!(am(1e6), Some((1e-6, true)));
        assert_eq!(am(0.4), Some((2.5, true)));
        assert_eq!(
            w(
                WaveKind::Tones,
                &[1.0, 0.0, 3.0, 0.0, 1.0, 4.0, 0.0],
                &[],
                None
            ),
            (vec![0.25], 0.0)
        );
        // still moving at tstop
        assert!(w(WaveKind::Pwl, &[], &[(0.0, 0.0), (3.0, 1.0)], None).1 >= 1.0);
    }

    /// 200 random sines and SFFMs, also of 0 Hz and backwards: after its event a source repeats
    /// with its periods (or rests).
    #[test]
    fn a_source_repeats_after_its_event() {
        let u = |k: usize, i: usize| (k * 7919 + i * 104729) as f64 * 0.618034 % 1.0;
        for k in 0..200 {
            let pick = |i: usize, v: &[f64]| v[(u(k, i) * v.len() as f64) as usize];
            let freq = [-5.0, -4.0, 0.0, 4.0, 10.0];
            let (kind, args): (WaveKind, Vec<f64>) = if k % 2 == 0 {
                let a = [0.3, 1.0, pick(0, &freq), pick(1, &[0.0, 0.2, 0.4]), 0.0];
                (
                    WaveKind::Sin,
                    [&a[..], &[pick(2, &[0.0, 30.0, 90.0])][..]].concat(),
                )
            } else {
                let a = [
                    0.3,
                    1.0,
                    pick(0, &freq),
                    pick(1, &[0.0, 1.5]),
                    pick(2, &freq),
                ];
                (WaveKind::Sffm, a.to_vec())
            };
            let w = fs_ir::Wave {
                kind,
                args: args.clone(),
                ncycles: None,
                pwl: vec![],
                pwl_repeat: None,
                samples: None,
            };
            let (per, from) = source_events(&w, 10.0, 1e-7);
            let y = match kind {
                WaveKind::Sin => Waveform::sin(&args, None),
                _ => Waveform::sffm(&args),
            }
            .unwrap();
            let t = if per.is_empty() {
                0.37
            } else {
                common_period(&per).unwrap().0
            };
            for j in 0..50 {
                let a = from + 0.013 + 0.0371 * f64::from(j);
                assert!(
                    (y.value(a) - y.value(a + t)).abs() < 1e-9,
                    "{k} {args:?} {per:?} {a}"
                );
            }
        }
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
