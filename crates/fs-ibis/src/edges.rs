//! Edges that start before the last one has ended. A waveform table is 1 to 3 ns long, a bit of a
//! fast memory bus 0.3 ns, so this is the normal case.
//!
//! The *changes* of `k` are added:
//!
//! ```text
//! k(t) = k_static(start) + SUM_j [ k_j(t - t_j) - k_j(0) ],   limited to the range of the tables
//! ```
//!
//! An edge goes on while the next one is still in its lead-in, as in the transistor circuit
//! (A. Muranyi, IBIS Summit June 2003, "accurate overclocking"); adding `I(T) - I(0)` was
//! published for the supply current by S. Chen, IBIS Summit Asia 2014. Starting the table anew
//! instead gives jumps of a large part of the swing. Switching the driver on and off fits into the
//! same sum ([`Event`]), so nothing jumps when that happens in the middle of an edge.

use crate::ktab::KTable;
use crate::{fmax, fmin};

/// A switching of the input.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Edge {
    pub start: f64,
    pub rising: bool,
}

/// A switching of the input or of the enable input.
///
/// The format has no data for the enable input. Assumption: the switch that is on for the level of
/// the input turns off as in the opposite edge and turns on as in the edge to this level; the other
/// one is off before and after and does not move. Extracted tables go a little below 0 and above
/// 1, which the other switch balances in an edge. Nothing balances it while the driver is off, so
/// the limits of the sum go to 0 and 1 with [`Drive::mode`]: a driver that is off delivers nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Event {
    /// Start, and which table counts.
    pub edge: Edge,
    /// The driver was switched on or off (`None`: the input switched).
    pub enable: Option<bool>,
}

impl Event {
    pub fn input(edge: Edge) -> Event {
        Event { edge, enable: None }
    }

    /// The driver is switched `on` or off at `start` while its output is to be `high` (or low).
    pub fn enable(start: f64, on: bool, high: bool) -> Event {
        Event {
            edge: Edge {
                start,
                rising: on == high,
            },
            enable: Some(on),
        }
    }

    /// Whether it moves the pull-up and the pull-down.
    fn moves(&self) -> (bool, bool) {
        match self.enable {
            None => (true, true),
            Some(on) => (on == self.edge.rising, on != self.edge.rising),
        }
    }
}

/// What is on in a settled output.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Settled {
    pub up: bool,
    pub down: bool,
    /// The driver is switched on.
    pub driving: bool,
}

impl Settled {
    pub fn new(driving: bool, high: bool) -> Settled {
        Settled {
            up: driving && high,
            down: driving && !high,
            driving,
        }
    }

    /// The state after `e` has run out.
    pub fn after(self, e: &Event) -> Settled {
        let (up, down) = e.moves();
        Settled {
            up: if up { e.edge.rising } else { self.up },
            down: if down { !e.edge.rising } else { self.down },
            driving: e.enable.unwrap_or(self.driving),
        }
    }
}

/// `ku`, `kd` at one time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Switching {
    pub ku: f64,
    pub kd: f64,
    /// The sum was more than [`CUT`] outside of the range of the tables and was limited.
    pub limited: bool,
}

/// Cut-off part of `ku` or `kd` that is worth reporting. The two tables never fit together
/// exactly, so small amounts are cut at almost every overlap.
pub const CUT: f64 = 0.1;

/// Both edges of a driver and the range of their `k`.
#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub rise: KTable,
    pub fall: KTable,
    /// Smallest and largest `ku` and `kd` of both tables.
    pub range: [(f64, f64); 2],
    pub guard: Option<Guard>,
}

/// Limits of a driver with a `k` below 0, which no load can make run away then. They hold while edges
/// overlap ([`Drive::passive`]) and where the pad is outside of the range in which its `k` were
/// extracted ([`Drive::at_pad`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Guard {
    /// How far `ku` may go below 0 for each unit of `kd`, and `kd` for each unit of `ku` ([`cover`]).
    pub cover: [f64; 2],
    /// Pad voltages of the file between which nothing is limited, and the way from there to the full
    /// limits.
    pub low: f64,
    pub high: f64,
    pub width: f64,
}

/// `ku` and `kd` at a pad voltage.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AtPad {
    pub k: [f64; 2],
    /// Slopes over the pad voltage; counted from the ground (0) or the supply (1).
    pub slope: [f64; 2],
    pub from: usize,
}

/// [`Guard::cover`]. `ends`: current and slope of the pull-up and of the pull-down at a pad voltage
/// below both tables and at one above. There the sum of both must pull the pad back, and beyond with
/// a slope that is not negative: then no load lets the pad run away, also when an edge turns the
/// other switch off. `None` when no `k` is below 0.
///
/// An extracted `k` is below 0 where the pad swings beyond its supply (the gates pull it there
/// through their capacitance). Such a switch is a negative conductance `-g`: the pad with its
/// capacitance `C` runs away with `e^(g t / C)` when the load is weaker.
pub fn cover(edges: [&KTable; 2], ends: [[(f64, f64); 2]; 2]) -> Option<[f64; 2]> {
    let mut k = edges.iter().flat_map(|e| e.ku.iter().chain(&e.kd));
    if k.all(|k| *k >= 0.0) {
        return None;
    }
    let of = |own: usize, other: usize| {
        let mut most = 1.0;
        for (end, sign) in [(&ends[0], -1.0), (&ends[1], 1.0)] {
            let (a, b) = (end[own], end[other]);
            for (a, b) in [(sign * a.0, sign * b.0), (a.1, b.1)] {
                if a > 0.0 {
                    most = fmin(most, fmax(b, 0.0) / a);
                }
            }
        }
        most
    };
    Some([of(0, 1), of(1, 0)])
}

impl Drive {
    pub fn new(rise: KTable, fall: KTable, guard: Option<Guard>) -> Drive {
        let range = |a: &[f64], b: &[f64]| {
            a.iter()
                .chain(b)
                .fold((a[0], a[0]), |(l, h), x| (fmin(l, *x), fmax(h, *x)))
        };
        let range = [range(&rise.ku, &fall.ku), range(&rise.kd, &fall.kd)];
        Drive {
            rise,
            fall,
            range,
            guard,
        }
    }

    /// `ku` and `kd` with the limits of [`Drive::guard`]: below 0 only as far as the conductance of
    /// the other switch covers it.
    pub fn passive(&self, ku: f64, kd: f64) -> (f64, f64) {
        let Some(Guard { cover: [u, d], .. }) = self.guard else {
            return (ku, kd);
        };
        let lim = |k: f64, other: f64, cover: f64| {
            if k < 0.0 {
                fmax(k, -cover * fmax(other, 0.0))
            } else {
                k
            }
        };
        (lim(ku, kd, u), lim(kd, ku, d))
    }

    /// `ku` and `kd` for a pad at `v[0]` counted from the ground and at `v[1]` counted from the supply,
    /// both in the voltages of the file: outside of the range of the guard they go over to
    /// [`Drive::passive`]. `None`: they stay.
    pub fn at_pad(&self, (ku, kd): (f64, f64), v: [f64; 2]) -> Option<AtPad> {
        let g = self.guard.as_ref()?;
        let (from, x, sign) = if v[0] < g.low {
            (0, (g.low - v[0]) / g.width, -1.0)
        } else if v[1] > g.high {
            (1, (v[1] - g.high) / g.width, 1.0)
        } else {
            return None;
        };
        let (w, dw) = if x < 1.0 {
            (x * x * (3.0 - 2.0 * x), 6.0 * x * (1.0 - x))
        } else {
            (1.0, 0.0)
        };
        let (pu, pd) = self.passive(ku, kd);
        let (du, dd) = (pu - ku, pd - kd);
        let s = sign * dw / g.width;
        Some(AtPad {
            k: [ku + w * du, kd + w * dd],
            slope: [s * du, s * dd],
            from,
        })
    }

    /// The table of an edge.
    pub fn table(&self, rising: bool) -> &KTable {
        if rising { &self.rise } else { &self.fall }
    }

    /// `(ku, kd)` of a settled output.
    pub fn settled(&self, high: bool) -> (f64, f64) {
        let t = self.table(!high);
        (t.ku[0], t.kd[0])
    }

    /// Length of the longer table: an edge older than this only changes the static level, by
    /// exactly -1, 0 or 1.
    pub fn length(&self) -> f64 {
        let end = |t: &KTable| t.t[t.t.len() - 1];
        fmax(end(&self.rise), end(&self.fall))
    }

    /// The rule above for the output that is settled `high` (or low) before the first of `edges`,
    /// which are in the order of their start. Edges in the future count nothing.
    pub fn at(&self, high: bool, edges: &[Edge], t: f64) -> Switching {
        let events: Vec<Event> = edges.iter().copied().map(Event::input).collect();
        self.after(Settled::new(true, high), &events, t)
    }

    /// The same for an output that is `s` before the first of `events`, some of which may switch
    /// the driver on or off.
    pub fn after(&self, s: Settled, events: &[Event], t: f64) -> Switching {
        // a switch that is on (off) is so before the falling (rising) edge of its side
        let mut ku = self.table(!s.up).ku[0];
        let mut kd = self.table(s.down).kd[0];
        // how far the tables themselves are below 0
        let (mut below_u, mut below_d) = (0.0, 0.0);
        for e in events {
            let q = self.table(e.edge.rising);
            let (u, d) = q.at(t - e.edge.start);
            let (up, down) = e.moves();
            if up {
                ku += u - q.ku[0];
                below_u += fmin(u, 0.0);
            }
            if down {
                kd += d - q.kd[0];
                below_d += fmin(d, 0.0);
            }
        }
        // the range of the tables while the driver is on, 0 to 1 while it is off
        let on = if s.driving && events.iter().all(|e| e.enable.is_none()) {
            1.0
        } else {
            self.mode(s, events, t)
        };
        let lim = |k: f64, (lo, hi): (f64, f64)| {
            if on < 1.0 {
                let off = |k: f64| fmax(0.0, fmin(1.0, k));
                let (l, h) = (off(lo), off(hi));
                fmax(l + on * (lo - l), fmin(h + on * (hi - h), k))
            } else {
                fmax(lo, fmin(hi, k))
            }
        };
        let [(mut lu, hu), (mut ld, hd)] = self.range;
        // an edge that cuts off another one could hold a sum at the lowest value of the tables for
        // long: it goes below 0 only while a table does
        if events.len() > 1 {
            (lu, ld) = (fmax(lu, below_u), fmax(ld, below_d));
        }
        let (u, d) = (lim(ku, (lu, hu)), lim(kd, (ld, hd)));
        let limited = fmax((u - ku).abs(), (d - kd).abs()) > CUT;
        // a single edge was tested with a run into a weak load when it was extracted
        let (ku, kd) = if events.len() > 1 {
            self.passive(u, d)
        } else {
            (u, d)
        };
        Switching { ku, kd, limited }
    }

    /// The part of the driver mode in what depends on the mode (terminations, clamps that act only
    /// while driving or only while not): 1 while the driver is on, 0 while it is off. No file
    /// says how fast these change. Assumption: a straight line over the active part of the
    /// edge with which the driver turns on or off. Overlapping ones are added like `k`.
    pub fn mode(&self, s: Settled, events: &[Event], t: f64) -> f64 {
        let mut w = if s.driving { 1.0 } else { 0.0 };
        for e in events {
            let Some(on) = e.enable else { continue };
            let x = self.ramp(e, t);
            w += if on { x } else { -x };
        }
        fmax(0.0, fmin(1.0, w))
    }

    /// How much of an enable event has happened: the straight line of [`Drive::mode`], 0 to 1.
    pub(crate) fn ramp(&self, e: &Event, t: f64) -> f64 {
        let (a, b) = self.window(e.edge.rising);
        fmax(0.0, fmin(1.0, (t - e.edge.start - a) / (b - a)))
    }

    /// [`KTable::step_at`] for an event, also with the bends of [`Drive::mode`].
    pub fn step_at(&self, e: &Event, t: f64) -> f64 {
        let q = self.table(e.edge.rising);
        let x = t - e.edge.start;
        let h = q.step_at(x);
        match e.enable {
            Some(_) => {
                let (a, b) = self.window(e.edge.rising);
                if x < b {
                    fmin(h, MODE_STEP * (b - a))
                } else {
                    h
                }
            }
            None => h,
        }
    }

    /// How late after an event a step may end before it has missed a change of more than `tol` of
    /// `ku`, `kd` or the mode.
    pub fn slack(&self, rising: bool, enable: bool, tol: f64) -> f64 {
        let k = self.table(rising).slack(tol);
        if !enable {
            return k;
        }
        let (a, b) = self.window(rising);
        fmin(k, a + tol * (b - a))
    }

    /// The part of an edge in which `k` moves; the whole table where that is a single knot.
    fn window(&self, rising: bool) -> (f64, f64) {
        let q = self.table(rising);
        let (a, b) = (fmin(q.active.0, q.active.1), fmax(q.active.0, q.active.1));
        if b > a {
            (a, b)
        } else {
            (q.t[0], q.t[q.t.len() - 1])
        }
    }
}

/// Longest step while the mode changes, as a part of the change: at a bend the straight line of a
/// step misses `h s / 4` (s = change of the slope), so this allows an error of 1 %.
const MODE_STEP: f64 = 0.04;

/// A driver in time: its settled state and the edges that run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Course {
    /// Before the first of the events.
    pub settled: Settled,
    pub events: Vec<Event>,
}

impl Course {
    pub fn settle(&mut self, s: Settled) {
        self.settled = s;
        self.events.clear();
    }

    /// Adds an event that starts not after `now`. Those that have run out only change the settled
    /// state. At most `max` run; `false`: the oldest one had to be ended.
    pub fn push(&mut self, d: &Drive, e: Event, now: f64, max: usize) -> bool {
        let length = [false, true].map(|r| d.table(r).t[d.table(r).t.len() - 1]);
        self.push_within(length, e, now, max)
    }

    /// The same with the times after which a falling and a rising edge have run out.
    pub fn push_within(&mut self, length: [f64; 2], e: Event, now: f64, max: usize) -> bool {
        while let Some(o) = self.events.first() {
            if now - o.edge.start < length[usize::from(o.edge.rising)] {
                break;
            }
            self.settled = self.settled.after(o);
            self.events.remove(0);
        }
        let room = self.events.len() < max;
        if !room {
            self.settled = self.settled.after(&self.events[0]);
            self.events.remove(0);
        }
        self.events.push(e);
        room
    }
}
