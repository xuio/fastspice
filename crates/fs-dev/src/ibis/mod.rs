//! IBIS buffer (`InstKind::Ibis`): the tables of one model of an IBIS file as a driver and
//! receiver. The tables and the rule for
//! overlapping edges: crate `fs-ibis`.
//!
//! **Pad current**, with `v` the pad voltage above the rail of each term:
//! `I = ku Fpu Ipu(v) + kd Fpd Ipd(v) + sum of clamps(v)`, plus `gmin` to both supply nodes, the
//! charges of the clamps and the die capacitance (linear, owned by the core). What a term takes
//! from the pad it gives to the supply node of its rail. `ku(t)`, `kd(t)` depend on time only, so
//! inside Newton the element is a memoryless nonlinear conductor with three terminals. The supply
//! current of the pre-driver (`fs_ibis::supply`) is a function of time from supply to ground. The
//! part `C_up` of the die capacitance that it finds at the supply is a capacitor from the pad to
//! the supply like the others.
//!
//! **Events.** The logic inputs are read at accepted points only. An input that crossed its
//! threshold inside a step starts an edge at the crossing time (straight line between the two
//! points). The step itself was solved without the edge; it is accepted when that missed at most
//! [`LATE_TOL`] of `ku` or `kd` and else repeated so that it ends just behind the crossing
//! ([`Group::trunc_strict`]). A repeated step shortens every time, and a step shorter than the
//! allowed lateness always passes. [`Group::max_step`] aims at a crossing that a straight
//! continuation of the input predicts, and keeps the step below the limits of the running tables.
//!
//! The enable input is read in the same way. It turns the switch that is on off (or on) and moves
//! the weight between what acts while the driver is on and what acts while it is off
//! ([`fs_ibis::edges::Drive::mode`]); both are sums over the running events, so nothing jumps.
//!
//! **Bus holds and pulsed clamps** are switched by the pad voltage. Their triggers are found to
//! `RX_ABS + RX_REL t`, like a switching of `rx`, in every mode of the driver; the mode scales
//! their current only.
//!
//! **Operating point** (and the first step after `uic`): the settled state that belongs to the
//! input voltages of the iterate. A start with `uic` has no solved input voltage at t = 0: there
//! an independent source at `in` gives the level, so that an edge in the first step is an edge.
//! A bus hold begins low and goes high when the iterate has settled at a voltage that asks for it.
//!
//! State lives in the group and changes in [`Group::commit`] only, as in the T-line.

use fs_ibis::edges::{Course, Drive, Edge, Event, Settled, Switching};
use fs_ibis::element::{Element, Hold, LATE_TOL, POWER_CLAMP, PULLDOWN, PULLUP, Pulse};
use fs_ir::{Analysis, Circuit, InstId, InstKind, UnknownId, Value, WaveKind};
use fs_spec::wave::Waveform;

use crate::api::{
    AcCx, AcProbe, AcStamp, AcSupport, CellId, Class, Decisions, Decline, DeviceKind, Diagnostic,
    EvalError, Group, Init, IterCx, IterStatus, Phase, PhaseCx, PlanCx, StateId, States, StepCx,
    Tier, integrate,
};
use crate::memory::{Pack, Unpack};
use crate::params;

#[cfg(test)]
mod tests;

const KEY: &str = "ibis";

/// Output conductance of `rx` (S).
pub const RX_G: f64 = 1.0;
/// Time resolution of a switching of `rx`: `RX_ABS + RX_REL t`.
pub const RX_ABS: f64 = 1e-12;
pub const RX_REL: f64 = 1e-9;
/// Most edges that run at the same time.
pub const MAX_EDGES: usize = 64;
/// Largest part of the height of a pulse that its offset moves in one step.
const PULSE_STEP: f64 = 0.04;
/// A supply that differs by more than this part of the nominal supply voltage is reported.
pub const SUPPLY_TOL: f64 = 0.01;
/// A repeated step is at most this part of the refused one (the core accepts above 0.9).
const RETRY: f64 = 0.89;

// pins
const PAD: usize = 0;
const IN: usize = 1;
const EN: usize = 2;
const RX: usize = 3;
const SUPPLY: usize = 4;
const GND: usize = 5;

// states: the last load
const S_V: usize = 0; // pad, supply, ground
const S_I: usize = 3; // current from the pad to supply, to ground
const S_G: usize = 5; // their slopes over pad, supply, ground
const S_RX: usize = 11; // open-circuit voltage of rx
const S_X: usize = 12; // current from supply to ground
const NSTATE: usize = 13; // then q, i per charge

/// Currents from the pad to `supply` and `ground` with slopes over pad, supply and ground.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Flow {
    i: [f64; 2],
    g: [[f64; 3]; 2],
}

impl Flow {
    /// `i` flows to node `s` (0 supply, 1 ground) and depends on the pad voltage above it.
    fn add(&mut self, s: usize, (i, g): (f64, f64)) {
        self.i[s] += i;
        self.g[s][0] += g;
        self.g[s][1 + s] -= g;
    }

    /// Currents at `v` by the straight lines through this point `at`.
    fn predict(&self, at: &[f64; 3], v: &[f64; 3]) -> [f64; 2] {
        let d = [v[0] - at[0], v[1] - at[1], v[2] - at[2]];
        std::array::from_fn(|s| {
            let g = &self.g[s];
            self.i[s] + ((g[0] * d[0] + g[1] * d[1]) + g[2] * d[2])
        })
    }
}

/// What depends on time and state only.
#[derive(Clone, Copy)]
struct Act<'a> {
    /// `ku`, `kd` of the driver.
    k: (f64, f64),
    /// Part of the mode "driver on" ([`fs_ibis::edges::Drive::mode`]).
    on: f64,
    holds: &'a [HoldState],
    pulses: &'a [PulseState],
}

/// The part of something that is active while the driver is off (0) or on (1).
fn share(active: &[bool; 2], on: f64) -> f64 {
    match active {
        [true, true] => 1.0,
        [true, false] => 1.0 - on,
        [false, true] => on,
        [false, false] => 0.0,
    }
}

/// Everything resistive (spec function of every tier). `v`: pad, supply, ground.
fn conduction(e: &Element, v: &[f64; 3], act: &Act, gmin: f64) -> Flow {
    let mut k = act.k;
    let mut f = Flow::default();
    let above = |rail: usize| {
        let r = e.rails[rail];
        let s = usize::from(!r.high);
        (s, v[0] - (v[1 + s] + r.offset))
    };
    let n = e.nominal;
    // a pad far outside of its range must not be driven further out
    let pad = [(v[0] - v[2]) + n[1], (v[0] - v[1]) + n[0]];
    let far = e.drive.as_ref().and_then(|d| d.at_pad(k, pad));
    if let Some(far) = far {
        k = (far.k[0], far.k[1]);
    }
    // the droop of a switch counts from the nominal voltage of its own node
    let sides = [
        (&e.pullup, k.0, &e.isso_pu, 0, n[0] - v[1], -1.0),
        (&e.pulldown, k.1, &e.isso_pd, 1, v[2] - n[1], 1.0),
    ];
    for (rail, (table, k, droop, node, x, dx)) in sides.into_iter().enumerate() {
        let Some(p) = table else { continue };
        let (s, u) = above(rail);
        let (i, g) = p.at(u);
        let (a, da) = droop.as_ref().map_or((1.0, 0.0), |q| q.at(x));
        if let Some(far) = far {
            let dk = far.slope[rail] * (a * i);
            f.g[s][0] += dk;
            f.g[s][2 - far.from] -= dk;
        }
        match droop {
            None => f.add(s, (k * i, k * g)),
            Some(_) => {
                f.add(s, (k * (a * i), k * (a * g)));
                f.g[s][1 + node] += (k * i) * (da * dx);
            }
        }
    }
    let on = act.on;
    if on == 0.0 || on == 1.0 {
        for b in &e.clamps[usize::from(on == 1.0)] {
            let (s, u) = above(b.rail);
            f.add(s, b.f.at(u));
        }
    } else {
        for (w, list) in [1.0 - on, on].into_iter().zip(&e.clamps) {
            for b in list {
                let (s, u) = above(b.rail);
                let (i, g) = b.f.at(u);
                f.add(s, (w * i, w * g));
            }
        }
    }
    let weight = |active: &[bool; 2]| share(active, on);
    for (h, state) in e.holds.iter().zip(act.holds) {
        let w = weight(&h.active);
        for (rail, table, k) in [
            (PULLUP, &h.pullup, state.k.ku),
            (PULLDOWN, &h.pulldown, state.k.kd),
        ] {
            let Some(p) = table else { continue };
            let (s, u) = above(rail);
            let (i, g) = p.at(u);
            let k = w * k;
            f.add(s, (k * i, k * g));
        }
    }
    for (p, state) in e.pulses.iter().zip(act.pulses) {
        let w = weight(&p.active);
        let (s, u) = above(p.rail);
        let (i, g) = p.clamp.at(u - state.offset);
        f.add(s, (w * i, w * g));
    }
    for s in 0..2 {
        f.add(s, (gmin * (v[0] - v[1 + s]), gmin));
    }
    f
}

/// What the last accepted candidate would change.
#[derive(Clone, Debug, Default)]
struct Next {
    /// Levels of input, enable and receiver.
    input: bool,
    driving: bool,
    rx: bool,
    /// Operating point: input and enable before `events`.
    before: (bool, bool),
    /// Switchings of input and enable in the order of their start.
    events: Vec<Event>,
    /// The levels are the settled ones of this point.
    settled: bool,
    /// Input and enable above their threshold.
    w: [f64; 2],
    /// Pad voltage in the frame of the receiver levels, and against node 0.
    y: f64,
    pad: f64,
    /// Step to repeat the candidate with (infinite: accepted).
    retry: f64,
}

/// The time of a switching inside the step to `cx.t`, and what follows for the step.
struct Finder<'a> {
    cx: &'a StepCx,
    retry: f64,
}

impl Finder<'_> {
    /// Time since a value that went from `a` to `b` was 0 (straight line).
    fn since(&self, a: f64, b: f64) -> f64 {
        self.cx.h * (b / (b - a))
    }

    /// Repeats the step so that it ends within `late` behind what happened `ago`.
    fn aim(&mut self, ago: f64, late: f64) {
        let cx = self.cx;
        if ago > late && cx.h > cx.minbreak {
            let h = fs_spec::fmin((cx.h - ago) + 0.5 * late, RETRY * cx.h);
            self.retry = fs_spec::fmin(self.retry, h);
        }
    }

    /// The same for a trigger of the pad voltage.
    fn trigger(&mut self, at: f64) {
        self.aim(self.cx.t - at, trigger_late(self.cx.t));
    }
}

fn trigger_late(t: f64) -> f64 {
    RX_ABS + RX_REL * t
}

fn save_course(c: &Course, w: &mut Pack) {
    let s = c.settled;
    w.b(s.up).b(s.down).b(s.driving).u(c.events.len() as u64);
    for e in &c.events {
        w.f(e.edge.start).b(e.edge.rising);
        w.b(e.enable.is_some()).b(e.enable == Some(true));
    }
}

fn load_course(w: &mut Unpack) -> Result<Course, String> {
    let settled = Settled {
        up: w.b()?,
        down: w.b()?,
        driving: w.b()?,
    };
    let mut events = Vec::new();
    for _ in 0..w.count()? {
        let edge = Edge {
            start: w.f()?,
            rising: w.b()?,
        };
        let (some, on) = (w.b()?, w.b()?);
        events.push(Event {
            edge,
            enable: some.then_some(on),
        });
    }
    Ok(Course { settled, events })
}

/// A bus hold.
#[derive(Clone, Debug)]
struct HoldState {
    high: bool,
    course: Course,
    k: Switching,
    /// When `off_delay` turns it off.
    off_at: Option<f64>,
    /// After the candidate: level, `off_at`, switchings.
    next: (bool, Option<f64>, Vec<Edge>),
}

impl HoldState {
    fn new(h: &Hold) -> HoldState {
        let mut s = HoldState {
            high: false,
            course: Course::default(),
            k: OFF,
            off_at: None,
            next: (false, None, vec![]),
        };
        s.settle(h, h.off_delay.is_some() && h.pullup.is_none());
        s
    }

    fn settle(&mut self, h: &Hold, high: bool) {
        self.high = high;
        self.off_at = None;
        self.course.settle(Settled::new(true, high));
        self.k = h.drive.after(self.course.settled, &self.course.events, 0.0);
    }

    /// The pad went from `a` to `b` in the step ("Bus Hold", tables 6 and 8 of the format).
    fn candidate(&mut self, h: &Hold, f: &mut Finder, a: f64, b: f64) {
        let t = f.cx.t;
        let (mut high, mut off_at) = (self.high, self.off_at);
        let edges = &mut self.next.2;
        edges.clear();
        let mut cross = if a <= h.rise && b > h.rise {
            Some((t - f.since(a - h.rise, b - h.rise), true))
        } else if a >= h.fall && b < h.fall {
            Some((t - f.since(a - h.fall, b - h.fall), false))
        } else {
            None
        };
        // the side that is there, when it is only one
        let single = h.off_delay.map(|d| (h.pullup.is_some(), d));
        loop {
            let timer = off_at.filter(|&x| x <= t);
            let (start, to) = match (cross, timer) {
                (Some((x, to)), y) if y.is_none_or(|y| x <= y) => {
                    cross = None;
                    (x, to)
                }
                (_, Some(y)) => (y, !high),
                _ => break,
            };
            if to == high {
                continue;
            }
            high = to;
            off_at = single.and_then(|(up, d)| (up == to).then_some(start + d));
            f.trigger(start);
            edges.push(Edge { start, rising: to });
        }
        (self.next.0, self.next.1) = (high, off_at);
    }

    /// `false`: too many edges.
    fn commit(&mut self, h: &Hold, t: f64) -> bool {
        (self.high, self.off_at) = (self.next.0, self.next.1);
        let mut room = true;
        for e in self.next.2.drain(..) {
            room &= (self.course).push(&h.drive, Event::input(e), t, MAX_EDGES);
        }
        room
    }

    fn max_step(&self, h: &Hold, t: f64) -> f64 {
        let edges = self.course.events.iter().map(|e| h.drive.step_at(e, t));
        let m = edges.fold(f64::INFINITY, fs_spec::fmin);
        match self.off_at {
            Some(x) => fs_spec::fmin(m, (x - t) + 0.5 * trigger_late(t)),
            None => m,
        }
    }
}

/// A pulsed clamp.
#[derive(Clone, Debug, Default)]
struct PulseState {
    /// Start of the last pulse.
    start: Option<f64>,
    offset: f64,
    /// The candidate's trigger, and whether it came while a pulse was running.
    next: Option<(f64, bool)>,
}

impl PulseState {
    fn offset(&self, p: &Pulse, t: f64) -> f64 {
        p.offset.at(self.start.map_or(0.0, |s| t - s)).0
    }

    fn candidate(&mut self, p: &Pulse, f: &mut Finder, a: f64, b: f64) {
        let v = p.trigger;
        let hit = if p.rail == POWER_CLAMP {
            a <= v && b > v
        } else {
            a >= v && b < v
        };
        self.next = hit.then(|| {
            let start = f.cx.t - f.since(a - v, b - v);
            let busy = self.start.is_some_and(|s| start - s < p.length());
            if !busy {
                f.trigger(start);
            }
            (start, busy)
        });
    }

    /// Ends at the next bend of the pulse and follows its slopes.
    fn max_step(&self, p: &Pulse, t: f64) -> f64 {
        let Some(s) = self.start else {
            return f64::INFINITY;
        };
        let (x, y) = (&p.offset.x, &p.offset.y);
        let near = trigger_late(t);
        let Some(i) = x.iter().position(|x| s + x - t > near) else {
            return f64::INFINITY;
        };
        let h = s + x[i] - t;
        if i == 0 {
            return h;
        }
        let all = y
            .iter()
            .fold(0.0, |m, v| fs_spec::fmax(m, (v - y[0]).abs()));
        let slope = ((y[i] - y[i - 1]) / (x[i] - x[i - 1])).abs();
        if slope > 0.0 {
            fs_spec::fmin(h, PULSE_STEP * all / slope)
        } else {
            h
        }
    }
}

struct Part {
    inst: InstId,
    e: Element,
    u: [UnknownId; 6],
    rx_used: bool,
    vlogic: f64,
    /// Rows and columns pad, supply, ground.
    m: [[CellId; 3]; 3],
    rhs: [CellId; 3],
    rx_cell: [CellId; 2],
    st: usize,
    /// Allowed lateness of a rising and a falling edge: of the input, of the enable input.
    slack: [[f64; 2]; 2],
    /// Supply nodes whose voltage is not known before the run.
    check: [bool; 2],

    /// Values at t = 0 of independent sources at `in` and `en` (`en`: only one that moves).
    start: [Option<f64>; 2],

    /// Levels follow the iterate (operating point).
    implicit: bool,
    /// The transient started with `uic`: `start` counts instead of the iterate.
    uic: bool,
    input: bool,
    driving: bool,
    rx: bool,
    course: Course,
    k: Switching,
    /// [`fs_ibis::edges::Drive::mode`].
    on: f64,
    /// Current from supply to ground next to the tables.
    extra: f64,
    holds: Vec<HoldState>,
    pulses: Vec<PulseState>,
    /// `w`, `y`, `pad` at the last committed point, slope of `w` in the step before it.
    w: [f64; 2],
    y: f64,
    pad: f64,
    rate: [f64; 2],
    rx_switched: bool,
    next: Next,
    failed: bool,

    /// Reports: supply off, edges with a limited sum, enable switched, too many edges, triggers
    /// during a pulse.
    supply_off: u64,
    limited: u64,
    limit_seen: bool,
    enable_switched: u64,
    overflow: u64,
    busy: u64,
}

const OFF: Switching = Switching {
    ku: 0.0,
    kd: 0.0,
    limited: false,
};

impl Part {
    fn volts(&self, x: &[f64]) -> [f64; 3] {
        [PAD, SUPPLY, GND].map(|p| x[self.u[p] as usize])
    }

    fn above_threshold(&self, x: &[f64], pin: usize) -> f64 {
        x[self.u[pin] as usize] - 0.5 * self.vlogic
    }

    /// Input and enable above their thresholds; with `start` where that counts.
    fn logic(&self, x: &[f64], start: bool) -> [f64; 2] {
        std::array::from_fn(|k| match self.start[k].filter(|_| start) {
            Some(v) => v - 0.5 * self.vlogic,
            None => self.above_threshold(x, [IN, EN][k]),
        })
    }

    /// The driver is on for this voltage of `en` above its threshold.
    fn enabled(&self, w: f64) -> bool {
        match self.e.enable {
            None => self.e.drive.is_some(),
            Some(low) => (w > 0.0) != low,
        }
    }

    /// The pad voltage, less what the supply has moved the receiver levels.
    fn at_receiver(&self, v: &[f64; 3]) -> f64 {
        let Some(r) = &self.e.receiver else {
            return 0.0;
        };
        match r.tracks {
            None => v[0],
            Some((rail, k)) => {
                let s = usize::from(!self.e.rails[rail].high);
                v[0] - k * (v[1 + s] - self.e.nominal[s])
            }
        }
    }

    /// Settled levels (input, driving, rx) at `x`; between the receiver levels their middle
    /// decides.
    fn levels(&self, x: &[f64]) -> (bool, bool, bool) {
        let y = self.at_receiver(&self.volts(x));
        let rx = (self.e.receiver).is_some_and(|r| y > 0.5 * (r.lo + r.hi));
        let w = self.logic(x, self.uic);
        (w[0] > 0.0, self.enabled(w[1]), rx)
    }

    fn switching(&self, t: f64) -> (Switching, f64) {
        let Course { settled, events } = &self.course;
        match &self.e.drive {
            Some(d) => (d.after(*settled, events, t), d.mode(*settled, events, t)),
            None => (OFF, 0.0),
        }
    }

    /// The values that depend on time and state at `t`.
    fn evaluate(&mut self, t: f64) {
        (self.k, self.on) = self.switching(t);
        self.extra = self.extra(t);
        for (h, s) in self.e.holds.iter().zip(&mut self.holds) {
            s.k = h.drive.after(s.course.settled, &s.course.events, t);
        }
        for (p, s) in self.e.pulses.iter().zip(&mut self.pulses) {
            s.offset = s.offset(p, t);
        }
    }

    fn extra(&self, t: f64) -> f64 {
        let Course { settled, events } = &self.course;
        match (&self.e.supply, &self.e.drive) {
            (Some(s), Some(d)) => s.after(d, *settled, events, t),
            _ => 0.0,
        }
    }

    /// Length of the tables of an edge.
    fn length(&self, d: &Drive, rising: bool) -> f64 {
        let t = &d.table(rising).t;
        let s = self.e.supply.as_ref().map(|s| &s.curve(rising).t);
        let end = |t: &[f64]| t[t.len() - 1];
        s.map_or(end(t), |s| fs_spec::fmax(end(t), end(s)))
    }

    fn settle(&mut self, (input, driving, rx): (bool, bool, bool)) {
        (self.input, self.driving, self.rx) = (input, driving, rx);
        let high = input != self.e.inverting;
        self.course.settle(Settled::new(driving, high));
        (self.k, self.on) = self.switching(0.0);
        self.extra = self.extra(0.0);
    }

    /// What it remembers between two points of a transient ([`Group::memory_save`]).
    fn save(&self, w: &mut Pack) {
        w.b(self.input).b(self.driving).b(self.rx);
        save_course(&self.course, w);
        w.u(self.holds.len() as u64);
        for h in &self.holds {
            w.b(h.high).of(h.off_at);
            save_course(&h.course, w);
        }
        w.u(self.pulses.len() as u64);
        for p in &self.pulses {
            w.of(p.start);
        }
        for v in [
            self.w[0],
            self.w[1],
            self.y,
            self.pad,
            self.rate[0],
            self.rate[1],
        ] {
            w.f(v);
        }
    }

    fn load(&mut self, t: f64, w: &mut Unpack) -> Result<(), String> {
        (self.input, self.driving, self.rx) = (w.b()?, w.b()?, w.b()?);
        self.course = load_course(w)?;
        if w.u()? != self.holds.len() as u64 {
            return Err("the saved buffer has other bus holds".into());
        }
        for h in &mut self.holds {
            (h.high, h.off_at) = (w.b()?, w.of()?);
            h.course = load_course(w)?;
        }
        if w.u()? != self.pulses.len() as u64 {
            return Err("the saved buffer has other pulsed clamps".into());
        }
        for p in &mut self.pulses {
            p.start = w.of()?;
        }
        self.w = [w.f()?, w.f()?];
        (self.y, self.pad) = (w.f()?, w.f()?);
        self.rate = [w.f()?, w.f()?];
        // the levels are known: no operating point to take them from
        (self.implicit, self.uic) = (false, false);
        self.evaluate(t);
        Ok(())
    }

    /// Bus holds and pulsed clamps at rest.
    fn rest(&mut self) {
        self.holds = self.e.holds.iter().map(HoldState::new).collect();
        self.pulses.fill(PulseState::default());
        for (p, s) in self.e.pulses.iter().zip(&mut self.pulses) {
            s.offset = s.offset(p, 0.0);
        }
    }

    /// Bus holds at an operating point: the number that are not (or were not) in the state for the
    /// pad voltage `v`. They change it only where the iterate has `settled`, so that a hold that
    /// could keep either state stays low, as the format asks.
    fn choose_holds(&mut self, v: f64, settled: bool) -> u32 {
        let mut n = 0;
        for (h, s) in self.e.holds.iter().zip(&mut self.holds) {
            let high = h.starts_high(v);
            if high != s.high {
                n += 1;
                if settled {
                    s.settle(h, high);
                }
            }
        }
        n
    }

    fn candidate(&mut self, cx: &StepCx, x: &[f64], tran: bool) {
        let v = self.volts(x);
        let (input, driving, rx) = self.levels(x);
        let mut n = std::mem::take(&mut self.next);
        n.events.clear();
        n.before = (input, driving);
        (n.input, n.driving, n.rx) = (input, driving, rx);
        n.w = self.logic(x, false);
        (n.y, n.pad) = (self.at_receiver(&v), v[0]);
        let mut find = Finder {
            cx,
            retry: f64::INFINITY,
        };
        // a start with `uic`: the input voltages are not solved before the first step
        n.settled = self.implicit && tran && !(cx.run.uic && cx.h == 0.0);
        if n.settled {
            // the levels are those of t = 0: what the sources did in the first step is an event
            self.switched(&mut n, self.logic(x, self.uic), &mut find);
            find.retry = f64::INFINITY;
        } else if !self.implicit {
            (n.input, n.driving) = (self.input, self.driving);
            self.switched(&mut n, self.w, &mut find);
            n.rx = self.rx;
            if let (Some(r), true) = (&self.e.receiver, self.rx_used) {
                let level = if self.rx { r.lo } else { r.hi };
                let (a, b) = (self.y - level, n.y - level);
                if if self.rx { b < 0.0 } else { b > 0.0 } {
                    n.rx = !self.rx;
                    // a point that was past the level already (after `uic`): no crossing to find
                    if (a > 0.0) == self.rx {
                        find.aim(find.since(a, b), RX_ABS + RX_REL * cx.t);
                    }
                }
            }
            for (h, s) in self.e.holds.iter().zip(&mut self.holds) {
                s.candidate(h, &mut find, self.pad, n.pad);
            }
            for (p, s) in self.e.pulses.iter().zip(&mut self.pulses) {
                s.candidate(p, &mut find, self.pad, n.pad);
            }
        }
        n.retry = find.retry;
        self.next = n;
    }

    /// The switchings of input and enable on the way from the values `a` to `n.w`, in the order of
    /// their time (at the same time: the input first).
    fn switched(&self, n: &mut Next, a: [f64; 2], find: &mut Finder) {
        let (mut input, mut on) = (n.input, n.driving);
        let ago = |k: usize| find.since(a[k], n.w[k]);
        let i = ((n.w[0] > 0.0) != input).then(|| ago(0));
        let e = (self.enabled(n.w[1]) != on).then(|| ago(1));
        let first = match (i, e) {
            (Some(i), Some(e)) if e > i => [(1, Some(e)), (0, Some(i))],
            _ => [(0, i), (1, e)],
        };
        for (what, ago) in first {
            let Some(ago) = ago else { continue };
            let start = find.cx.t - ago;
            let event = if what == 0 {
                input = !input;
                let rising = input != self.e.inverting;
                on.then(|| Event::input(Edge { start, rising }))
            } else {
                on = !on;
                Some(Event::enable(start, on, input != self.e.inverting))
            };
            // the input of a driver that is off: only its level counts, later
            let Some(event) = event else { continue };
            find.aim(ago, self.slack[what][usize::from(!event.edge.rising)]);
            n.events.push(event);
        }
        (n.input, n.driving) = (input, on);
    }

    fn commit(&mut self, cx: &StepCx) {
        let mut n = std::mem::take(&mut self.next);
        if self.implicit {
            self.settle((n.before.0, n.before.1, n.rx));
            self.implicit = !n.settled;
            self.uic &= self.implicit;
            self.rate = [0.0; 2];
        } else {
            if self.k.limited && !self.limit_seen {
                self.limited += 1;
                self.limit_seen = true;
            }
            self.rx_switched = n.rx != self.rx;
            self.rx = n.rx;
            self.rate = std::array::from_fn(|k| {
                if cx.h > 0.0 {
                    (n.w[k] - self.w[k]) / cx.h
                } else {
                    0.0
                }
            });
            for (h, s) in self.e.holds.iter().zip(&mut self.holds) {
                self.overflow += u64::from(!s.commit(h, cx.t));
            }
            for s in &mut self.pulses {
                match s.next.take() {
                    Some((_, true)) => self.busy += 1,
                    Some((start, false)) => s.start = Some(start),
                    None => {}
                }
            }
        }
        (self.input, self.driving) = (n.input, n.driving);
        if let Some(d) = &self.e.drive {
            let length = [false, true].map(|r| self.length(d, r));
            for e in n.events.drain(..) {
                self.enable_switched += u64::from(e.enable.is_some());
                self.overflow += u64::from(!self.course.push_within(length, e, cx.t, MAX_EDGES));
                self.limit_seen = false;
            }
        }
        (self.w, self.y, self.pad) = (n.w, n.y, n.pad);
        self.next = n;
    }

    fn max_step(&self, t: f64) -> f64 {
        let mut h = f64::INFINITY;
        if self.implicit {
            return h;
        }
        if let Some(d) = &self.e.drive {
            for e in &self.course.events {
                h = fs_spec::fmin(h, d.step_at(e, t));
                if let Some(s) = &self.e.supply {
                    h = fs_spec::fmin(h, s.step_at(e.edge.rising, t - e.edge.start));
                }
            }
            for (k, reads) in [self.driving, self.e.enable.is_some()]
                .into_iter()
                .enumerate()
            {
                let ahead = -self.w[k] / self.rate[k];
                if reads && ahead >= 0.0 && ahead.is_finite() {
                    let up = self.rate[k] > 0.0;
                    let rising = if k == 0 {
                        up != self.e.inverting
                    } else {
                        (up != (self.e.enable == Some(true))) == (self.input != self.e.inverting)
                    };
                    let late = self.slack[k][usize::from(!rising)];
                    h = fs_spec::fmin(h, ahead + 0.5 * late);
                }
            }
        }
        for (d, s) in self.e.holds.iter().zip(&self.holds) {
            h = fs_spec::fmin(h, s.max_step(d, t));
        }
        for (p, s) in self.e.pulses.iter().zip(&self.pulses) {
            h = fs_spec::fmin(h, s.max_step(p, t));
        }
        if self.rx_switched {
            h = fs_spec::fmin(h, RX_ABS + RX_REL * t);
        }
        h
    }
}

pub struct IbisGroup {
    parts: Vec<Part>,
    phase: Phase,
    reltol: f64,
    abstol: f64,
    vntol: f64,
    gmin: f64,
    s1: bool,
    /// Probes: part, pin.
    probes: Vec<(usize, usize)>,
    /// Slopes and capacitances of the pad currents at the operating point (after `ac_load`).
    small: Vec<[[[f64; 3]; 2]; 2]>,
}

const PROBE: [&str; 6] = ["I1", "I2", "I3", "I4", "I5", "I6"];

impl Group for IbisGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for p in &self.parts {
            let mut w = Pack::default();
            p.save(&mut w);
            sink(p.inst, w);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let p = (self.parts.iter_mut().find(|p| p.inst == inst)).ok_or("no such buffer")?;
        p.load(t, w)?;
        w.end()
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vntol = cx.run.vntol;
        self.gmin = cx.run.gmin;
        // a transient goes on from its own operating point only
        let fresh = cx.phase != Phase::Tran || self.phase != Phase::TranOp;
        self.phase = cx.phase;
        for p in &mut self.parts {
            // the last commit of the operating point left the levels at t = 0
            p.implicit = fresh;
            p.uic = fresh && cx.phase == Phase::Tran;
            p.rx_switched = false;
            p.limit_seen = false;
            if fresh {
                p.settle((false, false, false));
                p.rest();
            }
        }
    }

    fn lin_check(&self) -> bool {
        self.s1
    }

    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, _out: &mut [f64]) {
        for p in &mut self.parts {
            if !p.implicit {
                p.evaluate(cx.t);
            }
        }
    }

    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        let tran = cx.mode.phase == Phase::Tran;
        for p in &mut self.parts {
            if p.implicit {
                let l = p.levels(x);
                if cx.iter > 1 && l != (p.input, p.driving, p.rx) {
                    status.noncon += 1;
                }
                p.settle(l);
            }
            let v = p.volts(x);
            let s = p.st;
            if p.implicit && !p.holds.is_empty() {
                let near = |k: usize| {
                    let old = st.s0[s + S_V + k];
                    let size = fs_spec::fmax(v[k].abs(), old.abs());
                    (v[k] - old).abs() <= self.reltol * size + self.vntol
                };
                let settled = cx.mode.init == Init::Float && (0..3).all(near);
                status.noncon += p.choose_holds(v[0], settled);
            }
            let act = Act {
                k: (p.k.ku, p.k.kd),
                on: p.on,
                holds: &p.holds,
                pulses: &p.pulses,
            };
            let mut f = conduction(&p.e, &v, &act, self.gmin);
            for (n, (active, b)) in p.e.charges.iter().enumerate() {
                let r = p.e.rails[b.rail];
                let side = usize::from(!r.high);
                let (q, c) = b.f.at(v[0] - (v[1 + side] + r.offset));
                let at = s + NSTATE + 2 * n;
                st.s0[at] = q;
                if tran {
                    let (g, _) = integrate(cx.step, st, at as StateId, at as StateId + 1, c);
                    // The transit time gives a capacitance per conductance. It fades in and out with
                    // its clamp as that capacitance: the charge itself follows the pad all the time,
                    // so switching the driver makes no current pulse.
                    match share(active, p.on) {
                        1.0 => f.add(side, (st.s0[at + 1], g)),
                        w => f.add(side, (w * st.s0[at + 1], w * g)),
                    }
                } else {
                    st.s0[at + 1] = 0.0;
                }
            }
            // the currents against the straight lines of the last load
            let mut fail = false;
            if cx.mode.init == Init::Float {
                let old = Flow {
                    i: [st.s0[s + S_I], st.s0[s + S_I + 1]],
                    g: std::array::from_fn(|a| std::array::from_fn(|b| st.s0[s + S_G + 3 * a + b])),
                };
                let at = std::array::from_fn(|k| st.s0[s + S_V + k]);
                let hat = old.predict(&at, &v);
                for (hat, i) in hat.into_iter().zip(f.i) {
                    let tol = self.reltol * fs_spec::fmax(hat.abs(), i.abs()) + self.abstol;
                    fail |= !((hat - i).abs() <= tol);
                }
                if p.e.supply.is_some() {
                    let (a, b) = (st.s0[s + S_X], p.extra);
                    let tol = self.reltol * fs_spec::fmax(a.abs(), b.abs()) + self.abstol;
                    fail |= !((a - b).abs() <= tol);
                }
                if cx.lin_check && self.s1 {
                    status.lin_fail += u32::from(fail || !tran);
                }
            } else if cx.lin_check && self.s1 {
                status.lin_fail += 1;
            }
            p.failed = fail;
            status.convfail += u32::from(fail);
            let level = if p.rx { p.vlogic } else { 0.0 };
            st.s0[s + S_V..s + S_V + 3].copy_from_slice(&v);
            st.s0[s + S_I..s + S_I + 2].copy_from_slice(&f.i);
            for (a, g) in f.g.iter().enumerate() {
                st.s0[s + S_G + 3 * a..s + S_G + 3 * a + 3].copy_from_slice(g);
            }
            st.s0[s + S_RX] = level;
            st.s0[s + S_X] = p.extra;

            let eq: [f64; 2] = std::array::from_fn(|a| {
                let g = &f.g[a];
                f.i[a] - ((g[0] * v[0] + g[1] * v[1]) + g[2] * v[2])
            });
            if !(eq[0].is_finite() && eq[1].is_finite()) {
                return Err(EvalError {
                    inst: p.inst,
                    what: "IBIS buffer: current not finite",
                });
            }
            for c in 0..3 {
                out[p.m[0][c] as usize] = f.g[0][c] + f.g[1][c];
                out[p.m[1][c] as usize] = -f.g[0][c];
                out[p.m[2][c] as usize] = -f.g[1][c];
            }
            out[p.rhs[0] as usize] = -(eq[0] + eq[1]);
            out[p.rhs[1] as usize] = eq[0];
            out[p.rhs[2] as usize] = eq[1];
            if p.e.supply.is_some() {
                out[p.rhs[1] as usize] = eq[0] - p.extra;
                out[p.rhs[2] as usize] = eq[1] + p.extra;
            }
            out[p.rx_cell[0] as usize] = RX_G;
            out[p.rx_cell[1] as usize] = RX_G * level;
        }
        Ok(status)
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for p in self.parts.iter().filter(|p| p.failed) {
            sink(p.inst);
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], _st: &mut States) {
        let tran = self.phase == Phase::Tran;
        for p in &mut self.parts {
            p.candidate(cx, x, tran);
            if p.implicit {
                let v = p.volts(x);
                let n = p.e.nominal;
                let far = |s: usize| (v[1 + s] - n[s]).abs() > SUPPLY_TOL * (n[0] - n[1]).abs();
                p.supply_off = u64::from((0..2).any(|s| p.check[s] && far(s)));
            }
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        for p in &mut self.parts {
            p.commit(cx);
        }
    }

    fn trunc_strict(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        let all = self.parts.iter().map(|p| p.next.retry);
        all.fold(f64::INFINITY, fs_spec::fmin)
    }

    fn max_step(&self, cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        let all = self.parts.iter().map(|p| p.max_step(cx.t));
        all.fold(f64::INFINITY, fs_spec::fmin)
    }

    /// Currents into the pins `pad`, `rx` (when used), `supply`, `ground`.
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(k, pin) in &self.probes {
            sink(self.parts[k].inst, PROBE[pin]);
        }
    }

    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let extra = |p: &Part| st.s0[p.st + S_X];
        for (o, &(k, pin)) in out.iter_mut().zip(&self.probes) {
            let p = &self.parts[k];
            let i = |a: usize| st.s0[p.st + S_I + a];
            *o = match pin {
                PAD => i(0) + i(1),
                SUPPLY if p.e.supply.is_some() => extra(p) - i(0),
                GND if p.e.supply.is_some() => -(i(1) + extra(p)),
                SUPPLY => -i(0),
                GND => -i(1),
                _ => RX_G * (x[p.u[RX] as usize] - st.s0[p.st + S_RX]),
            };
        }
    }

    fn probe_caps(&self, k: usize, sink: &mut dyn FnMut(u32, f64)) {
        let (k, pin) = self.probes[k];
        let e = &self.parts[k].e;
        for (n, &(rail, _)) in e.caps.iter().enumerate() {
            match pin {
                PAD => sink(n as u32, 1.0),
                SUPPLY if e.rails[rail].high => sink(n as u32, -1.0),
                GND if !e.rails[rail].high => sink(n as u32, -1.0),
                _ => {}
            }
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for p in &self.parts {
            for (count, key, message) in [
                (
                    p.supply_off,
                    "ibis:supply",
                    "a supply node differs by more than 1 % from the voltage of the corner in the \
                     IBIS file at the start of the run; the tables hold for the file's voltage",
                ),
                (
                    p.limited,
                    "ibis:overlap-limited",
                    "overlapping edges added up to more than 0.1 beyond the range of the switching \
                     tables and were limited; the waveform around these edges is an estimate",
                ),
                (
                    p.enable_switched,
                    "ibis:enable-timing",
                    "the enable input switched during the transient. No IBIS file has timing for \
                     that; assumed: the switch that is on turns off as in the opposite edge, turns \
                     on as in the edge to its level, and terminations fade in and out during the \
                     same time",
                ),
                (
                    p.busy,
                    "ibis:pulse-running",
                    "the pad passed the trigger voltage of a pulsed clamp again while its pulse was \
                     running: the format does not say what follows; the running pulse goes on and \
                     no new one starts",
                ),
                (
                    p.overflow,
                    "ibis:edges",
                    "more than 64 edges of one driver or bus hold run at the same time: the input switches much \
                     faster than the waveforms of the file last",
                ),
            ] {
                if count > 0 {
                    sink(&Diagnostic {
                        inst: p.inst,
                        key,
                        count,
                        message,
                    });
                }
            }
        }
    }

    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }

    /// The slopes of the tables are those of the load; the clamp charges add their capacitance.
    fn ac_load(
        &mut self,
        _cx: &AcCx,
        x: &[f64],
        st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        for (p, small) in self.parts.iter().zip(&mut self.small) {
            let v = p.volts(x);
            let mut q = Flow::default();
            for (active, b) in &p.e.charges {
                let r = p.e.rails[b.rail];
                let side = usize::from(!r.high);
                let (i, g) = b.f.at(v[0] - (v[1 + side] + r.offset));
                match share(active, p.on) {
                    1.0 => q.add(side, (i, g)),
                    w => q.add(side, (w * i, w * g)),
                }
            }
            let c = ac.c(Class::Iter);
            for k in 0..3 {
                c[p.m[0][k] as usize] = q.g[0][k] + q.g[1][k];
                c[p.m[1][k] as usize] = -q.g[0][k];
                c[p.m[2][k] as usize] = -q.g[1][k];
            }
            let g = std::array::from_fn(|a| std::array::from_fn(|b| st.s0[p.st + S_G + 3 * a + b]));
            *small = [g, q.g];
        }
        Ok(())
    }

    fn ac_probe(&self, _k: usize) -> AcProbe {
        AcProbe::Row
    }

    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(UnknownId, f64, f64)) {
        let (k, pin) = self.probes[k];
        let p = &self.parts[k];
        let [g, c] = &self.small[k];
        for (n, col) in [PAD, SUPPLY, GND].into_iter().enumerate() {
            match pin {
                PAD => sink(p.u[col], g[0][n] + g[1][n], c[0][n] + c[1][n]),
                SUPPLY => sink(p.u[col], -g[0][n], -c[0][n]),
                GND => sink(p.u[col], -g[1][n], -c[1][n]),
                _ => {}
            }
        }
        if pin == RX {
            sink(p.u[RX], RX_G, 0.0);
        }
    }

    /// The format has no noise data ([`notices`] says so).
    fn noise_support(&self) -> bool {
        true
    }
}

/// The DC value of an ideal source without a waveform from `node` to ground.
fn fixed_level(c: &Circuit, node: UnknownId) -> Option<f64> {
    if node == fs_ir::GROUND {
        return Some(0.0);
    }
    c.instances.iter().find_map(|i| {
        let s = i.source.as_ref().filter(|s| s.wave.is_none())?;
        (i.kind == InstKind::Vsource && i.terminals == [node, fs_ir::GROUND])
            .then_some(s.dc.unwrap_or(0.0))
    })
}

/// The value at t = 0 of an independent source from `node` to ground.
fn start_value(c: &Circuit, node: UnknownId) -> Option<f64> {
    if node == fs_ir::GROUND {
        return Some(0.0);
    }
    let i = (c.instances.iter())
        .find(|i| i.kind == InstKind::Vsource && i.terminals == [node, fs_ir::GROUND])?;
    let s = i.source.as_ref()?;
    let Some(w) = &s.wave else {
        return Some(s.dc.unwrap_or(0.0));
    };
    let w = match w.kind {
        WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
        WaveKind::Pwl => Waveform::pwl(&w.pwl),
        WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
        WaveKind::Exp => Waveform::exp(&w.args, 1.0),
        WaveKind::Tones => Waveform::tones(&w.args),
        WaveKind::File => Waveform::file(w),
        WaveKind::Sffm | WaveKind::Fra => return None,
    };
    w.ok().map(|w| w.value(0.0))
}

fn table(c: &Circuit, i: InstId) -> Option<Element> {
    let p = params::model_params(c, &c.instances[i as usize]);
    match params::get(p, "data")? {
        Value::Table(t) => Element::decode(&t.0),
        _ => None,
    }
}

/// Log lines of a circuit with IBIS parts: fixed supplies that are not those of the file, and what
/// the small-signal analyses leave out.
pub fn notices(c: &Circuit) -> Vec<String> {
    let mut v = vec![];
    let ids = (0..c.instances.len() as InstId)
        .filter(|&i| c.instances[i as usize].kind == InstKind::Ibis);
    for i in ids {
        let inst = &c.instances[i as usize];
        let Some(e) = table(c, i) else { continue };
        let far = SUPPLY_TOL * (e.nominal[0] - e.nominal[1]).abs();
        for (pin, name, want) in [
            (SUPPLY, "supply", e.nominal[0]),
            (GND, "ground", e.nominal[1]),
        ] {
            let is = inst.terminals.get(pin).and_then(|&n| fixed_level(c, n));
            if let Some(is) = is.filter(|is| (is - want).abs() > far) {
                v.push(format!(
                    "NOTICE: ibis:supply: {}: {name} is at {is} V, the corner of the IBIS file has \
                     {want} V; its tables hold for that voltage",
                    inst.name
                ));
            }
        }
        if v.iter().any(|l| l.starts_with("NOTICE: ibis:small-signal")) {
            continue;
        }
        let small = |a: &Analysis| {
            matches!(
                a,
                Analysis::Ac { .. } | Analysis::Noise { .. } | Analysis::Tf { .. }
            )
        };
        if c.analyses.iter().any(small) {
            v.push(
                "NOTICE: ibis:small-signal: IBIS parts are the slopes of their tables at the \
                 operating point: no transfer from in to pad or from pad to rx, no noise"
                    .into(),
            );
        }
    }
    v
}

pub struct IbisKind;

impl DeviceKind for IbisKind {
    fn key(&self) -> &'static str {
        KEY
    }

    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Ibis
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut parts = Vec::with_capacity(insts.len());
        let mut probes = vec![];
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, &["vlogic", "rx"], KEY)?;
            if inst.m != 1.0 {
                let msg = "m= on an IBIS part: use several parts";
                return Err(Decline::new("ibis:m", Some(i), msg));
            }
            let bad = || Decline::new("ibis:ir", Some(i), "malformed IBIS part");
            let e = table(cx.circuit(), i).ok_or_else(bad)?;
            let u: [UnknownId; 6] = inst.terminals.as_slice().try_into().map_err(|_| bad())?;
            let vlogic = params::opt_num(&inst, i, "vlogic", KEY)?.unwrap_or(1.0);
            if !(vlogic > 0.0 && vlogic.is_finite()) {
                return Err(Decline::new("ibis:vlogic", Some(i), "vlogic must be > 0"));
            }
            let rx_used = params::opt_num(&inst, i, "rx", KEY)?.is_some();
            let n = [u[PAD], u[SUPPLY], u[GND]];
            let mut m = [[0; 3]; 3];
            let mut rhs = [0; 3];
            for r in 0..3 {
                for c in 0..3 {
                    m[r][c] = cx.matrix(i, n[r], n[c], Class::Iter);
                }
                rhs[r] = cx.rhs(i, n[r], Class::Iter);
            }
            let rx_cell = if rx_used {
                [
                    cx.matrix(i, u[RX], u[RX], Class::Iter),
                    cx.rhs(i, u[RX], Class::Iter),
                ]
            } else {
                [0; 2]
            };
            let st = cx.states(i, (NSTATE + 2 * e.charges.len()) as u32);
            for k in 0..e.charges.len() as u32 {
                let q = st + NSTATE as u32 + 2 * k;
                cx.charge(i, q, q + 1);
            }
            for &(rail, c) in &e.caps {
                let node = if e.rails[rail].high { n[1] } else { n[2] };
                cx.capacitance(i, n[0], node, c, true);
            }
            let slack = |enable: bool| {
                [true, false].map(|rising| {
                    let d = e.drive.as_ref();
                    let k = d.map_or(f64::INFINITY, |d| d.slack(rising, enable, LATE_TOL));
                    let s = e.supply.as_ref().filter(|_| !enable);
                    fs_spec::fmin(k, s.map_or(k, |s| s.slack(rising, LATE_TOL)))
                })
            };
            let k = parts.len();
            probes.push((k, PAD));
            if rx_used {
                probes.push((k, RX));
            }
            probes.extend([(k, SUPPLY), (k, GND)]);
            let known = |n: UnknownId| fixed_level(cx.circuit(), n).is_some();
            parts.push(Part {
                inst: i,
                slack: [slack(false), slack(true)],
                check: [!known(u[SUPPLY]), !known(u[GND])],
                holds: vec![],
                pulses: vec![PulseState::default(); e.pulses.len()],
                e,
                u,
                rx_used,
                vlogic,
                m,
                rhs,
                rx_cell,
                st: st as usize,
                start: [
                    start_value(cx.circuit(), u[IN]),
                    start_value(cx.circuit(), u[EN])
                        .filter(|_| fixed_level(cx.circuit(), u[EN]).is_none()),
                ],
                implicit: true,
                uic: false,
                input: false,
                driving: false,
                rx: false,
                course: Course::default(),
                k: OFF,
                on: 0.0,
                w: [0.0; 2],
                extra: 0.0,
                y: 0.0,
                pad: 0.0,
                rate: [0.0; 2],
                rx_switched: false,
                next: Next::default(),
                failed: false,
                supply_off: 0,
                limited: 0,
                limit_seen: false,
                enable_switched: 0,
                overflow: 0,
                busy: 0,
            });
        }
        let small = vec![Default::default(); parts.len()];
        Ok(Some(Box::new(IbisGroup {
            parts,
            phase: Phase::DcOp,
            reltol: run.reltol,
            abstol: run.abstol,
            vntol: run.vntol,
            gmin: run.gmin,
            s1: run.s1_lanes >= 1,
            probes,
            small,
        })))
    }
}
