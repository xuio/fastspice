//! `.heat`: what the run watches of a heated part, and its lines in the log.
//!
//! The temperatures themselves are unknowns of the circuit (fs-dev `hot.rs`); nothing here
//! changes a result. A balance of heat at an operating point is stable only if one more watt
//! leaves the part hotter by a finite positive amount with everything reacting; Newton's
//! iteration also finds the balances that no real part stays in.

use fs_dev::api::{Init, IterCx, Mode, Phase, StepCx};
use fs_ir::heat::{Heat, TOO_HOT};
use fs_ir::{InstKind, SteadyStop};
use fs_lu::{C64, Scalar};

use crate::ac::{engine_err, fold_slots};
use crate::engine::{Engine, IterOut};
use crate::heatround::{Net, Rounds};
use crate::plan::Plan;
use crate::sim::{RunStats, SimError};

/// One part over the kept time.
#[derive(Clone, Default)]
struct Seen {
    /// Start and end of the kept time, `Tj` there.
    t: [f64; 2],
    tj: [f64; 2],
    /// Heat flow from the first capacitor on to the case, W, at the end.
    flow: f64,
    /// Integrals of `Tj` and of the flow over the kept time.
    sum: [f64; 2],
    peak: [f64; 2],
    /// The first time above `tjmax`, kept or not.
    over: Option<f64>,
}

/// Periods before the first early round, and the last ones of them that it looks at.
const FIRST: u64 = 20;
const OVER: u64 = 10;

/// The heated parts of a transient.
#[derive(Clone)]
pub(crate) struct Watch {
    parts: Vec<Seen>,
    /// `steady`: the thermal network, the last temperatures of its nodes and their integrals.
    net: Option<(Net, Vec<[f64; 2]>)>,
    /// The next early round comes after so many periods; the time for it has begun.
    next: u64,
    open: bool,
    /// The next point is the first one after a start with `uic`.
    pub cold: bool,
}

/// The unknowns of the thermal network, which the rule of `steady` does not look at.
pub(crate) fn nodes(p: &Plan) -> Vec<u32> {
    match p.circuit.heats.is_empty() {
        true => Vec::new(),
        false => Net::new(&p.circuit).map_or(Vec::new(), |n| n.nodes),
    }
}

/// Temperature behind the first resistance: the heat that flows is `(Tj - it) / R1`.
fn behind(p: &Plan, h: &Heat) -> (usize, f64) {
    let r = p.circuit.instances.iter().find(|i| {
        i.flags.synthetic && i.name.ends_with("#rth1") && i.terminals.first() == Some(&h.tj)
    });
    (
        r.map_or(0, |r| r.terminals[1] as usize),
        h.stages[0].0 / h.m,
    )
}

fn flow(p: &Plan, h: &Heat, x: &[f64]) -> f64 {
    let (n, r) = behind(p, h);
    (x[h.tj as usize] - x[n]) / r
}

/// A time for the log.
fn time(t: f64) -> String {
    let (f, u) = match t {
        t if t < 1e-6 => (1e9, "n"),
        t if t < 1e-3 => (1e6, "u"),
        t if t < 1.0 => (1e3, "m"),
        _ => (1.0, ""),
    };
    format!("{:.4} {u}s", t * f)
}

fn too_hot(h: &Heat, tj: f64, at: &str) -> Result<(), SimError> {
    if tj <= h.tjmax + TOO_HOT {
        return Ok(());
    }
    Err(SimError::Heat(format!(
        "{} reaches {tj:.1} C{at}, more than {TOO_HOT:.0} K above tjmax={}: the run stops here",
        h.part, h.tjmax
    )))
}

/// A diode of the part that is none at `tj` ends the run: the balance there is rounding noise.
fn flooded(p: &Plan, h: &Heat, tj: f64, at: &str) -> Result<(), SimError> {
    let why = |&i: &u32| fs_dev::hot::floods(&p.circuit, i, tj, p.run.tnom);
    h.insts.iter().find_map(why).map_or(Ok(()), |why| {
        Err(SimError::Heat(format!(
            "{} reaches {tj:.1} C{at}: {why}",
            h.part
        )))
    })
}

impl Watch {
    /// `rounds`: so many were there before.
    pub fn new(p: &Plan, rounds: usize) -> Result<Option<Watch>, SimError> {
        let n = p.circuit.heats.len();
        if n == 0 {
            return Ok(None);
        }
        let steady = p.tran.is_some_and(|t| t.steady != SteadyStop::Off);
        let net = match steady {
            true => {
                let net = Net::new(&p.circuit).map_err(SimError::Heat)?;
                let zero = vec![[0.0; 2]; net.nodes.len()];
                Some((net, zero))
            }
            false => None,
        };
        let parts = vec![Seen::default(); n];
        Ok(Some(Watch {
            parts,
            net,
            next: FIRST << rounds.min(16),
            open: false,
            cold: false,
        }))
    }
    /// After `n` periods that were not steady: does the time for an early round begin here?
    pub fn opens(&mut self, n: Option<u64>) -> bool {
        let now = !self.open && n.is_some_and(|n| n + OVER >= self.next);
        self.open |= now;
        now
    }
    /// Is an early round due? Circuits whose currents follow the temperature do not get steady while
    /// it moves.
    pub fn due(&mut self, n: Option<u64>) -> bool {
        let now = self.open && n.is_some_and(|n| n >= self.next);
        if now {
            (self.next, self.open) = (2 * self.next, false);
        }
        now
    }
    /// Do the cases that are nodes of the circuit start as warm as their parts?
    pub fn case(&mut self, p: &Plan, x: &[f64], notes: &mut Vec<String>) {
        if !std::mem::take(&mut self.cold) {
            return;
        }
        let c = &p.circuit;
        for h in c.heats.iter().filter(|h| h.sink.is_none()) {
            // (the source from V(part:tc) to the node of `case=`)
            let to = (c.instances.iter()).find(|i| i.terminals.first() == Some(&h.tc));
            let tc = x[h.tc as usize];
            if let Some(i) = to.filter(|_| (tc - h.amb).abs() > 1.0) {
                notes.push(format!(
                    "WARNING: .heat {}: with uic its case V({}) starts at {tc:.1} C, the part itself \
                     at amb={} C. Give both the same temperature, for 40 C with IC=40 on the \
                     capacitor of the sink and amb=40 on the card",
                    h.part, c.unknowns[i.terminals[1] as usize].name, h.amb
                ));
            }
        }
    }
    /// An accepted point; `start`: the kept time begins here.
    #[cold]
    #[inline(never)]
    pub fn point(&mut self, p: &Plan, t: f64, x: &[f64], start: bool) -> Result<(), SimError> {
        let d = 0.5 * (t - self.parts[0].t[1]);
        if let Some((net, sums)) = &mut self.net {
            for (s, &u) in sums.iter_mut().zip(&net.nodes) {
                let v = x[u as usize];
                *s = [v, if start { 0.0 } else { s[1] + d * (s[0] + v) }];
            }
        }
        let steady = self.net.is_some();
        for (s, h) in self.parts.iter_mut().zip(&p.circuit.heats) {
            let (tj, w) = (x[h.tj as usize], flow(p, h, x));
            let loss = match start {
                true => w,
                false => 0.5 * (s.flow + w + (h.stages[0].1 * h.m + h.hold) * (tj - s.tj[1]) / d),
            };
            let at = || format!(" at {} with a loss of {loss:.3e} W", time(t));
            if start || tj > s.peak[0] {
                flooded(p, h, tj, &at())?;
            }
            if start {
                *s = Seen {
                    t: [t; 2],
                    tj: [tj; 2],
                    peak: [tj, t],
                    // (the way to the settled state is none that the part goes)
                    over: s.over.filter(|_| !steady),
                    ..Seen::default()
                };
            } else {
                s.sum[0] += d * (s.tj[1] + tj);
                s.sum[1] += d * (s.flow + w);
                (s.t[1], s.tj[1]) = (t, tj);
                if tj > s.peak[0] {
                    s.peak = [tj, t];
                }
            }
            s.flow = w;
            if tj > h.tjmax && s.over.is_none() {
                s.over = Some(t);
            }
            too_hot(h, tj, &at())?;
        }
        Ok(())
    }
    /// Mean `Tj` and mean loss of a part over the kept time.
    fn mean(s: &Seen, h: &Heat) -> (f64, f64) {
        let span = s.t[1] - s.t[0];
        // (the first capacitor has kept the rest of the loss)
        let kept = (h.stages[0].1 * h.m + h.hold) * (s.tj[1] - s.tj[0]);
        if span > 0.0 {
            (s.sum[0] / span, (s.sum[1] + kept) / span)
        } else {
            (s.tj[1], s.flow)
        }
    }
    /// Are the temperatures those that the mean losses give? Else the state `x` gets those, and the
    /// run goes on from it. `steady`: the electrical state has settled.
    pub fn round(
        &self,
        p: &Plan,
        r: &mut Rounds,
        x: &mut [f64],
        steady: bool,
    ) -> Result<bool, SimError> {
        let Some((net, sums)) = &self.net else {
            return Ok(false);
        };
        let now = (self.parts.iter().zip(&p.circuit.heats))
            .map(|(s, h)| Watch::mean(s, h))
            .collect();
        let span = self.parts[0].t[1] - self.parts[0].t[0];
        let mean: Vec<f64> = sums.iter().map(|s| s[1] / span).collect();
        let Some(add) = r.next(p, net, now, &mean, steady)? else {
            return Ok(false);
        };
        for (&u, d) in net.nodes.iter().zip(add) {
            x[u as usize] += d;
        }
        Ok(true)
    }
    /// The lines of the log.
    pub fn report(&self, p: &Plan, r: &Rounds, notes: &mut Vec<String>) {
        for (k, (s, h)) in self.parts.iter().zip(&p.circuit.heats).enumerate() {
            let (mean, loss) = Watch::mean(s, h);
            let tj = if h.hold > 0.0 {
                "; rth= does not know the ripple, so the peak is not known".to_string()
            } else {
                format!(
                    ", peak {:.2} C at {}, end {:.2} C",
                    s.peak[0],
                    time(s.peak[1]),
                    s.tj[1]
                )
            };
            notes.push(format!(
                ".heat {}: Tj mean {mean:.2} C{tj}; mean loss {loss:.4} W{}",
                h.part,
                r.line(k)
            ));
            curve(h, notes);
            if let Some(t) = s.over {
                over(h, s.peak[0], &format!(" from {} on", time(t)), notes);
            }
            constant(p, h, mean, r.gain(k), notes);
        }
        if self.net.is_some() {
            notes.push(r.end());
        }
    }
}

fn over(h: &Heat, tj: f64, at: &str, notes: &mut Vec<String>) {
    notes.push(format!(
        "WARNING: .heat {}: Tj is above tjmax={} C{at}: up to {tj:.1} C",
        h.part, h.tjmax
    ));
}

/// The thermal impedance at decades of time, to hold against the curve of the data sheet.
fn curve(h: &Heat, notes: &mut Vec<String>) {
    if h.stages[0].1 == 0.0 {
        return;
    }
    let end: f64 = h.stages.iter().map(|s| s.0).sum();
    let at: Vec<String> = (["1u", "10u", "100u", "1m", "10m", "100m", "1", "10"].iter())
        .zip([1e-6, 1e-5, 1e-4, 1e-3, 1e-2, 0.1, 1.0, 10.0])
        .map(|(n, t)| format!("{n}s {:.4}", h.zth(t)))
        .collect();
    notes.push(format!(
        ".heat {}: Zth junction to case, one pulse, K/W: {}, settled {end:.4}",
        h.part,
        at.join(", ")
    ));
}

/// A model that hardly knows the temperature gives too little loss when hot.
fn constant(p: &Plan, h: &Heat, tj: f64, gain: Option<f64>, notes: &mut Vec<String>) {
    if tj - h.amb < 25.0 {
        return;
    }
    // (a subcircuit: what the loop gain says, Rth dP/dT = the change of P over the whole rise / P)
    if let Some(g) = gain.filter(|g| h.pins && g.abs() < 0.1) {
        notes.push(format!(
            "WARNING: .heat {}: its loss changes by only {:.1} % from {:.0} to {tj:.0} C: Tj may come \
             out too low if its model does not know the temperature. Compare RDS(on) at Tj with the \
             data sheet",
            h.part,
            100.0 * g,
            h.amb
        ));
    }
    let part = |i: &&u32| !h.pins || p.circuit.instances[**i as usize].kind == InstKind::Igbt;
    let run = (h.amb, tj, p.run.tnom, p.run.gmin);
    for why in
        (h.insts.iter().filter(part)).filter_map(|&i| fs_dev::hot::too_constant(&p.circuit, i, run))
    {
        notes.push(format!("WARNING: .heat {}: {why}", h.part));
    }
}

/// An operating point (`.op`, a `.dc` point, the start of a transient): every balance must be a
/// stable one, no part far too hot. With `log`, the lines of the log.
pub(crate) fn balance<E: Engine>(
    p: &Plan,
    e: &mut E,
    sc: &StepCx,
    phase: Phase,
    stats: &mut RunStats,
    log: Option<&str>,
) -> Result<(), SimError> {
    let heats = &p.circuit.heats;
    if heats.is_empty() {
        return Ok(());
    }
    let x = e.x().to_vec();
    let at = log.map_or(" at the start", |l| l);
    for h in heats {
        flooded(p, h, x[h.tj as usize], at)?;
    }
    let runaway = |h: &Heat, more: String| {
        SimError::Heat(format!(
            "{}: thermal runaway{at}: at the balance of {:.1} C its loss rises faster with Tj than the \
             cooling{more}, so it does not stay there",
            h.part, x[h.tj as usize]
        ))
    };
    let n = heats.len();
    let mut s = vec![0.0; n * n];
    // (the small-signal solver has no block path)
    let mut known = p.sym.sparse().is_some();
    if known {
        let ic = IterCx {
            step: sc,
            mode: Mode {
                phase,
                init: Init::Float,
            },
            iter: 1,
            lin_check: false,
        };
        e.ac_load(&ic).map_err(|x| engine_err(x, ".heat load"))?;
        let mut g = vec![0.0; p.sym.n_slots()];
        let a = e.ac_bufs();
        fold_slots(p, [&a.op[0], &a.op[1], &a.op[2]], &mut g);
        let y: Vec<C64> = g.iter().map(|&v| C64::new(v, 0.0)).collect();
        for (k, h) in heats.iter().enumerate() {
            let mut b = vec![C64::ZERO; p.n];
            b[h.tj as usize - 1] = C64::new(1.0, 0.0);
            match e.ac_solve(&y, &mut b) {
                Ok(()) => {}
                Err(IterOut::TooLarge(sz)) => return Err(SimError::LuTooLarge(sz)),
                Err(IterOut::Mismatch) => return Err(SimError::Internal("check mismatch".into())),
                Err(_) => {
                    let why = "WARNING: .heat: not checked whether the temperatures at the operating \
                               point are stable (no solution for a small change)";
                    if !stats.notes.iter().any(|n| n == why) {
                        stats.notes.push(why.into());
                    }
                    known = false;
                    break;
                }
            }
            for (j, o) in heats.iter().enumerate() {
                s[j * n + k] = b[o.tj as usize - 1].re;
            }
        }
    }
    if known {
        let mu = crate::hb::eigenvalues(&s, n).map_err(SimError::Internal)?;
        if !mu.iter().all(|m| m.re > 0.0) {
            // the part that would run away by itself, or else the hottest
            let hot = |k: &usize| (s[k * n + k] <= 0.0, x[heats[*k].tj as usize]);
            let k = (0..n)
                .max_by(|a, b| hot(a).0.cmp(&hot(b).0).then(hot(a).1.total_cmp(&hot(b).1)))
                .unwrap_or(0);
            return Err(runaway(&heats[k], gain(&heats[k], s[k * n + k])));
        }
    }
    for (k, h) in heats.iter().enumerate() {
        let tj = x[h.tj as usize];
        too_hot(h, tj, at)?;
        let Some(at) = log else {
            continue;
        };
        if at.is_empty() {
            let gain = if known {
                gain(h, s[k * n + k])
            } else {
                ", loop gain not known".into()
            };
            stats.notes.push(format!(
                ".heat {}: Tj {tj:.2} C, case {:.2} C, loss {:.4} W{gain}",
                h.part,
                x[h.tc as usize],
                flow(p, h, &x)
            ));
            curve(h, &mut stats.notes);
            let g = h.rth().filter(|_| known);
            let g = g.map(|r| 1.0 - r / s[k * n + k]);
            constant(p, h, tj, g, &mut stats.notes);
        }
        if tj > h.tjmax {
            over(h, tj, at, &mut stats.notes);
        }
    }
    Ok(())
}

/// How much of a rise of Tj comes back as heat: `s` = K per W with everything reacting.
fn gain(h: &Heat, s: f64) -> String {
    h.rth()
        .map_or(String::new(), |r| format!(", loop gain {:.3}", 1.0 - r / s))
}

/// No operating point was found: with heated parts that may be the heat. `tran`: of a transient, which
/// can do without one.
pub(crate) fn why(p: &Plan, err: SimError, tran: bool) -> SimError {
    let flood = p.circuit.heats.iter().find_map(|h| {
        let why = |&i: &u32| fs_dev::hot::floods(&p.circuit, i, h.tjmax, p.run.tnom);
        h.insts.iter().find_map(why)
    });
    match (err, flood) {
        (SimError::OpFailed { reason }, Some(flood)) => SimError::OpFailed {
            reason: format!("no temperatures found for the parts with .heat; {flood} ({reason})"),
        },
        (err, _) => why_hot(p, err, tran),
    }
}

fn why_hot(p: &Plan, err: SimError, tran: bool) -> SimError {
    let hint = match tran {
        true => {
            ". A circuit that has no operating point without the cards either (an oscillator) needs \
             uic on its .tran line: it starts at ambient temperature then"
        }
        false => ": thermal runaway, if the circuit has an operating point without the cards",
    };
    match err {
        SimError::OpFailed { reason }
            if !p.circuit.heats.is_empty() && reason.contains("Eval(") =>
        {
            SimError::OpFailed {
                reason: format!(
                    "no temperatures found for the parts with .heat: a model has no values at a \
                     temperature or voltage on the way ({reason})"
                ),
            }
        }
        SimError::OpFailed { reason } if !p.circuit.heats.is_empty() => SimError::OpFailed {
            reason: format!(
                "no temperatures found at which the losses of the parts with .heat balance with their \
                 cooling{hint} ({reason})"
            ),
        },
        e => e,
    }
}
