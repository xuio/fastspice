//! Supply current that is not a current of the pad: pre-driver, gate charges, bias.
//!
//! `[Composite Current]` is the current into the pull-up supply while a waveform was taken. The
//! tables of the buffer explain a part of it (pull-up, power clamp, capacitance to the supply).
//! The rest flows from the supply to the ground of the die and never through the pad:
//!
//! ```text
//! e(t) = I_file(t) + I_model(t, V(t)),     I_model: what the pad gives to the supply node
//! e(t) = e0(t) - C_up dV/dt
//! i(t) = e0_static(start) + SUM_j [ e0_j(t - t_j) - e0_j(0) ] - C_up d(v_pad - v_supply)/dt
//! ```
//!
//! Adding the changes of overlapping edges: S. Chen, IBIS Summit Asia 2014; the same rule as for
//! `ku` and `kd` ([`crate::edges`]). The pre-driver does not know the load, so `e0` is the same in both
//! fixtures. What differs is mostly a part `C_up` of the die capacitance that ends at the supply,
//! which the format has no place for in `C_comp`: it follows from the difference.

use crate::edges::{Drive, Edge, Event, Settled};
use crate::ktab::{Cubic, FLAT, Wave, exact_ends, knots, steps};
use crate::part::{CComp, IbisPart};
use crate::pwl::below;
use crate::{Level, fmax, fmin};

/// The extra current of one edge: straight lines between the knots, held outside.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    /// Time since the input switched.
    pub t: Vec<f64>,
    pub i: Vec<f64>,
    /// Longest time step in each interval, like [`KTable::step`].
    pub step: Vec<f64>,
}

impl Curve {
    pub fn at(&self, t: f64) -> f64 {
        let n = self.t.len() - 1;
        if t <= self.t[0] {
            return self.i[0];
        }
        if t >= self.t[n] {
            return self.i[n];
        }
        let k = below(&self.t, t);
        let x = (t - self.t[k]) / (self.t[k + 1] - self.t[k]);
        self.i[k] + x * (self.i[k + 1] - self.i[k])
    }
}

/// Current from the supply to the ground of the die next to the currents of the tables.
#[derive(Clone, Debug, PartialEq)]
pub struct SupplyCurrent {
    /// Starts at the settled current of a low output and ends at that of a high one.
    pub rise: Curve,
    pub fall: Curve,
    /// Part of the die capacitance that is between the pad and the supply instead of the ground,
    /// next to what the file itself puts there. It is in [`crate::element::Element::caps`].
    pub c_up: f64,
    /// Largest current of the file's tables: what the tolerances refer to.
    pub size: f64,
}

impl SupplyCurrent {
    pub fn curve(&self, rising: bool) -> &Curve {
        if rising { &self.rise } else { &self.fall }
    }

    /// The current of a settled output.
    pub fn settled(&self, high: bool) -> f64 {
        self.curve(!high).i[0]
    }

    /// The sum above for an output that is settled `high` (or low) before the first of `edges`.
    pub fn at(&self, high: bool, edges: &[Edge], t: f64) -> f64 {
        edges
            .iter()
            .fold(self.settled(high), |i, e| i + self.moved(e, t))
    }

    /// What an edge has changed by the time `t`.
    fn moved(&self, e: &Edge, t: f64) -> f64 {
        let q = self.curve(e.rising);
        q.at(t - e.start) - q.i[0]
    }

    /// The same for an output that is `s` before the first of `events`, some of which switch the
    /// driver on or off. The current of the settled level comes and goes with the line of
    /// [`Drive::mode`]; an edge that runs when the driver goes off still ends, so nothing jumps.
    pub fn after(&self, d: &Drive, s: Settled, events: &[Event], t: f64) -> f64 {
        let mut i = if s.driving { self.settled(s.up) } else { 0.0 };
        for e in events {
            i += match e.enable {
                None => self.moved(&e.edge, t),
                // an enable event has the direction of the edge to (from) the level of the input
                Some(on) => {
                    let level = self.settled(e.edge.rising == on);
                    d.ramp(e, t) * if on { level } else { -level }
                }
            };
        }
        i
    }

    /// The longest step from `t` after an edge, like [`KTable::step_at`].
    pub fn step_at(&self, rising: bool, t: f64) -> f64 {
        let c = self.curve(rising);
        crate::ktab::step_at(&c.t, &c.step, t)
    }

    /// How late a step may end behind the switching of the input before it has missed more than
    /// `tol` of the largest current.
    pub fn slack(&self, rising: bool, tol: f64) -> f64 {
        let c = self.curve(rising);
        crate::ktab::slack(&c.t, tol * self.size, |k| (c.i[k] - c.i[0]).abs())
    }
}

impl IbisPart {
    /// Current that the pad at `v` with slope `dv` gives to the supply node.
    fn to_supply(&self, v: f64, dv: f64, (ku, kd): (f64, f64)) -> f64 {
        let s = &self.supplies;
        let ecl = self.model_type.ecl();
        let mut i = ku * self.pullup_at(v).0;
        if ecl {
            i += kd * self.pulldown_at(v).0;
        }
        if let Some(p) = &self.power_clamp {
            let (a, g) = p.at(v - s.power_clamp);
            i += a + (self.terminator.ttpower * g) * dv;
        }
        if let Some(r) = self.terminator.rpower {
            i += (v - s.power_clamp) / r;
        }
        match self.capacitance_at_supply() {
            0.0 => i,
            c => i + c * dv,
        }
    }

    /// The part of `C_comp` that the file puts at the supply: of a split one that of the pull-up and
    /// of the power clamp; the pull-down of an ECL type hangs on the supply, and a single `C_comp`
    /// with it.
    fn capacitance_at_supply(&self) -> f64 {
        let ecl = self.model_type.ecl();
        match self.c_comp {
            CComp::Lumped(c) => {
                if ecl {
                    c
                } else {
                    0.0
                }
            }
            CComp::Split(c) => (c[0] + c[2]) + if ecl { c[1] } else { 0.0 },
        }
    }

    /// The extra current of both edges, from the fixtures that gave `ku` and `kd`. `None` without
    /// `[Composite Current]` for both edges (then a note says so).
    pub(crate) fn supply_current(&mut self, d: &Drive) -> Option<SupplyCurrent> {
        let line = self.composite.first()?.line;
        let size = (self.composite.iter().flat_map(|c| &c.i)).fold(0.0, |a, i| fmax(a, i.abs()));
        let edges = [self.fixtures(d, true, size), self.fixtures(d, false, size)];
        let c_up = self.capacitance_up(&edges);
        let raw = edges.map(|f| f.map(|f| f.mean(c_up)));
        let [Some(mut rise), Some(mut fall)] = raw else {
            let msg = "[Composite Current] is not used: it is needed for a rising and a falling \
                       waveform that give the switching functions";
            self.note(Level::Notice, "composite", line, msg);
            return None;
        };
        // one settled current per level, or an edge would leave a difference behind
        let (r, f) = (rise.i.len() - 1, fall.i.len() - 1);
        let low = 0.5 * (rise.i[0] + fall.i[f]);
        let high = 0.5 * (rise.i[r] + fall.i[0]);
        for (c, a, z) in [(&mut rise, low, high), (&mut fall, high, low)] {
            let hi = c.i.iter().fold(c.i[0], |m, i| fmax(m, *i));
            let lo = c.i.iter().fold(c.i[0], |m, i| fmin(m, *i));
            exact_ends(&c.t, &mut c.i, a, z, FLAT * (hi - lo));
            let part: Vec<f64> = c.i.iter().map(|i| i / size).collect();
            c.step = steps(&c.t, &[&part]);
        }
        Some(SupplyCurrent {
            rise,
            fall,
            c_up,
            size,
        })
    }

    /// `e(t)` and the slope of the pad for the fixtures of an edge, on the times of all
    /// tables used.
    fn fixtures(&self, d: &Drive, rising: bool, size: f64) -> Option<Fixtures> {
        let q = d.table(rising);
        if !(size > 0.0) {
            return None;
        }
        let used: Vec<(&Wave, _)> = (self.waves.iter())
            .filter(|w| w.rising == rising && q.lines.contains(&w.line))
            .filter_map(|w| Some((w, self.composite.iter().find(|c| c.wave == w.line)?)))
            .filter(|(_, c)| c.t.len() > 1)
            .collect();
        if used.is_empty() {
            return None;
        }
        let times: Vec<&[f64]> = (used.iter())
            .flat_map(|(w, c)| [&w.t[..], &c.t[..]])
            .collect();
        let t = knots(&times);
        let one = |(w, c): &(&Wave, &crate::Composite)| {
            let (v, i) = (Cubic::new(&w.t, &w.v), Cubic::new(&c.t, &c.i));
            let at = |t: &f64| {
                let (v, dv) = v.at(*t);
                let (ku, kd) = q.at(*t);
                (i.at(*t).0 + self.to_supply(v, dv, d.passive(ku, kd)), dv)
            };
            t.iter().map(at).collect()
        };
        let e = used.iter().map(one).collect();
        Some(Fixtures { t, e })
    }

    /// `C_up` by least squares over both edges: `e_1 - e_2 = -C_up d(V_1 - V_2)/dt`; 0 without a
    /// second fixture. It comes on top of what the file puts at the supply (and may be
    /// negative then), so that the sum stays between 0 and the whole die capacitance.
    fn capacitance_up(&self, edges: &[Option<Fixtures>; 2]) -> f64 {
        let up = self.capacitance_at_supply();
        let all = match self.c_comp {
            CComp::Lumped(all) => all,
            CComp::Split(c) => c.iter().fold(0.0, |s, c| s + c),
        };
        let (lo, hi) = (0.0 - up, all - up);
        let (mut a, mut b) = (0.0, 0.0);
        for f in edges.iter().flatten() {
            let [x, y] = &f.e[..] else { continue };
            for k in 1..f.t.len() {
                let h = 0.5 * (f.t[k] - f.t[k - 1]);
                for j in [k - 1, k] {
                    let (de, dv) = (x[j].0 - y[j].0, x[j].1 - y[j].1);
                    a -= h * (de * dv);
                    b += h * (dv * dv);
                }
            }
        }
        if b > 0.0 {
            fmax(lo, fmin(a / b, hi))
        } else {
            0.0
        }
    }
}

/// The supply current that the tables do not explain, per fixture: `e` and `dV/dt`.
struct Fixtures {
    t: Vec<f64>,
    e: Vec<Vec<(f64, f64)>>,
}

impl Fixtures {
    /// Mean of `e0 = e + C_up dV/dt`.
    fn mean(self, c_up: f64) -> Curve {
        let n = self.e.len() as f64;
        let at = |k: usize| {
            let all = self.e.iter().map(|e| e[k].0 + c_up * e[k].1);
            all.fold(0.0, |s, e| s + e) / n
        };
        let i = (0..self.t.len()).map(at).collect();
        Curve {
            t: self.t,
            i,
            step: vec![],
        }
    }
}
