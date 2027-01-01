//! `.heat` with `.tran ... steady`: the settled temperatures of a circuit that switches
//! fast and heats slowly.
//!
//! The run settles electrically with the temperatures it has. They are unknowns of the same matrix
//! as ever, but in milliseconds they hardly move, so the stop rule leaves them out. Then the
//! balance `G T = P` of the thermal network with the mean losses of the kept periods gives the
//! temperatures at which no capacitor there takes heat in the mean, and the run goes on from its
//! own state with these. The same after 20, 40, 80, ... periods that are not steady: currents that
//! follow a temperature on its way never get steady. It ends when the balance moves no junction by
//! more than [`NEAR`].
//! Between two parts of the run nothing thermal is simulated: the balance is algebra

use fs_ir::heat::{Heat, TOO_HOT};
use fs_ir::{Circuit, InstKind, Instance, Value};
use fs_spec::{fmax, fmin};

use crate::plan::Plan;
use crate::sim::SimError;

/// The balance holds, K.
const NEAR: f64 = 0.1;
/// Most parts of the run.
const ROUNDS: usize = 20;
/// Ground.
const NONE: usize = usize::MAX;

/// The thermal network: what R, C, V and I connect with the junctions and cases.
#[derive(Clone)]
pub(crate) struct Net {
    /// Its unknowns (no ground).
    pub nodes: Vec<u32>,
    /// Ends and W/K of the resistances, K of the sources, W of the current sources.
    g: Vec<(usize, usize, f64)>,
    v: Vec<(usize, usize, f64)>,
    i: Vec<(usize, usize, f64)>,
}

/// The pins that carry a current.
fn pins(x: &Instance) -> &[u32] {
    match x.kind {
        InstKind::Vcvs | InstKind::Vccs => &x.terminals[..2],
        _ => &x.terminals,
    }
}

impl Net {
    pub fn new(c: &Circuit) -> Result<Net, String> {
        let mut nodes: Vec<u32> = Vec::new();
        let mut todo: Vec<u32> = c.heats.iter().flat_map(|h| [h.tj, h.tc]).collect();
        while let Some(u) = todo.pop() {
            if u != 0 && !nodes.contains(&u) {
                nodes.push(u);
                let on = c.instances.iter().filter(|x| pins(x).contains(&u));
                todo.extend(on.flat_map(pins));
            }
        }
        let at = |u: u32| nodes.iter().position(|&w| w == u).unwrap_or(NONE);
        let (mut g, mut v, mut i) = (vec![], vec![], vec![]);
        for x in &c.instances {
            // (`X#loss` is the loss itself, elab/heat.rs)
            let loss = x.kind == InstKind::BehavioralI && x.flags.synthetic;
            if !pins(x).iter().any(|u| nodes.contains(u)) || loss || x.kind == InstKind::Capacitor {
                continue;
            }
            let value = match (x.kind, &x.source) {
                (InstKind::Resistor, _) => {
                    (x.params.iter().find(|p| &*p.key == "value")).and_then(|p| match p.value {
                        Value::Num(v) => Some(x.m / v),
                        _ => None,
                    })
                }
                (InstKind::Vsource, Some(s)) if s.wave.is_none() => s.dc.or(Some(0.0)),
                (InstKind::Isource, Some(s)) if s.wave.is_none() => Some(x.m * s.dc.unwrap_or(0.0)),
                _ => None,
            };
            let Some(value) = value.filter(|v| v.is_finite()) else {
                return Err(format!(
                    "{}: with `steady` the thermal network may only have R, C, V and I with constant \
                     values",
                    x.name.to_uppercase()
                ));
            };
            let to = match x.kind {
                InstKind::Resistor => &mut g,
                InstKind::Vsource => &mut v,
                _ => &mut i,
            };
            to.push((at(x.terminals[0]), at(x.terminals[1]), value));
        }
        Ok(Net { nodes, g, v, i })
    }

    fn at(&self, h: &Heat) -> usize {
        self.nodes.iter().position(|&w| w == h.tj).unwrap_or(NONE)
    }

    /// The temperatures of the nodes with `(node, p, s, t)`: `p` W, and `s` W for every kelvin
    /// above `t`. `alone`: without the sources.
    fn solve(&self, heat: &[(usize, f64, f64, f64)], alone: bool) -> Option<Vec<f64>> {
        let (n, m) = (self.nodes.len(), self.nodes.len() + self.v.len());
        let (w, on) = (m + 1, if alone { 0.0 } else { 1.0 });
        let mut a = vec![0.0; m * w];
        // (row and column of ground are left out)
        let mut add = |r: usize, c: usize, v: f64| {
            if r != NONE && c != NONE {
                a[r * w + c] += v;
            }
        };
        for &(p, q, g) in &self.g {
            add(p, p, g);
            add(q, q, g);
            add(p, q, -g);
            add(q, p, -g);
        }
        for (k, &(p, q, v)) in self.v.iter().enumerate() {
            for (u, s) in [(p, 1.0), (q, -1.0)] {
                add(u, n + k, s);
                add(n + k, u, s);
            }
            add(n + k, m, on * v);
        }
        for &(p, q, i) in &self.i {
            add(p, m, -on * i);
            add(q, m, on * i);
        }
        for &(k, p, s, t) in heat {
            add(k, k, -s);
            add(k, m, p - s * t);
        }
        for k in 0..m {
            let r = (k..m).max_by(|&x, &y| a[x * w + k].abs().total_cmp(&a[y * w + k].abs()))?;
            (k..w).for_each(|c| a.swap(k * w + c, r * w + c));
            for r in (0..m).filter(|&r| r != k) {
                let f = a[r * w + k] / a[k * w + k];
                (k..w).for_each(|c| a[r * w + c] -= f * a[k * w + c]);
            }
        }
        let x: Vec<f64> = (0..n).map(|k| a[k * w + m] / a[k * w + k]).collect();
        x.iter().all(|x| x.is_finite()).then_some(x)
    }
}

/// What the parts of the run so far have shown.
#[derive(Clone, Default)]
pub(crate) struct Rounds {
    n: usize,
    /// Mean `Tj` and mean loss of every heated part, in the first and the last part of the run.
    first: Vec<(f64, f64)>,
    last: Vec<(f64, f64)>,
    /// W more per kelvin, from two parts of the run.
    slope: Vec<Option<f64>>,
    gain: Vec<Option<f64>>,
    /// The last balance was none that a part stays in.
    unstable: bool,
    /// How far the balance is off, K.
    off: f64,
    pub settled: bool,
}

impl Rounds {
    pub fn rounds(&self) -> usize {
        self.n
    }

    /// What to add to the nodes of the network to go on; `None`: the balance holds, or there were
    /// too many rounds. `now`: mean `Tj` and mean loss of the parts over the kept periods; `mean`:
    /// the mean of every node. `steady`: the electrical state has settled, else it is an early round.
    pub fn next(
        &mut self,
        p: &Plan,
        net: &Net,
        now: Vec<(f64, f64)>,
        mean: &[f64],
        steady: bool,
    ) -> Result<Option<Vec<f64>>, SimError> {
        let heats = &p.circuit.heats;
        let n = heats.len();
        let no_way = || SimError::Heat("the thermal network has no way out for the heat".into());
        if self.n == 0 {
            (self.first, self.slope) = (now.clone(), vec![None; n]);
        } else {
            for (k, (a, b)) in self.last.iter().zip(&now).enumerate() {
                // (the first losses are those of the start)
                if self.n > 1 && (b.0 - a.0).abs() > 5.0 * NEAR {
                    self.slope[k] = Some((b.1 - a.1) / (b.0 - a.0));
                }
            }
        }
        self.n += 1;
        let slope: Vec<f64> = self.slope.iter().map(|s| s.unwrap_or(0.0)).collect();
        let at: Vec<usize> = heats.iter().map(|h| net.at(h)).collect();
        // one watt more into each part: K, with the losses reacting and without
        let one = |k: usize, on: f64| {
            let heat: Vec<_> = (0..n)
                .map(|j| (at[j], if j == k { 1.0 } else { 0.0 }, on * slope[j], 0.0))
                .collect();
            net.solve(&heat, true)
        };
        let mut s = vec![0.0; n * n];
        self.gain = Vec::new();
        for k in 0..n {
            let alone = one(k, 0.0).ok_or_else(no_way)?[at[k]];
            // (none: exactly at the limit)
            let with = one(k, 1.0);
            for j in 0..n {
                s[j * n + k] = with.as_ref().map_or(-1.0, |w| w[at[j]]);
            }
            self.gain
                .push(self.slope[k].map(|_| 1.0 - alone / s[k * n + k]));
        }
        let mu = crate::hb::eigenvalues(&s, n).map_err(SimError::Internal)?;
        let stable = mu.iter().all(|m| m.re > 0.0);
        let runaway = || {
            let k = (0..n)
                .max_by(|&a, &b| slope[a].total_cmp(&slope[b]))
                .unwrap_or(0);
            SimError::Heat(format!(
                "{}: thermal runaway: at {:.1} C its mean loss is {:.4} W and rises by {:.4} W/K, \
                 more than the cooling takes, so there is no balance",
                heats[k].part, now[k].0, now[k].1, slope[k]
            ))
        };
        if !stable && self.unstable && steady {
            return Err(runaway());
        }
        // (the line through two parts of the run may be steep where the balance is not: one plain
        // step first)
        let on = if stable { 1.0 } else { 0.0 };
        self.unstable = !stable;
        let heat: Vec<_> = (0..n)
            .map(|k| (at[k], now[k].1, on * slope[k], now[k].0))
            .collect();
        let to = net.solve(&heat, false).ok_or_else(no_way)?;
        self.off = (0..n).fold(0.0, |m, k| fmax(m, (to[at[k]] - now[k].0).abs()));
        let near = stable && self.off <= NEAR;
        self.settled = near && steady;
        self.last.clone_from(&now);
        if near || self.n >= ROUNDS {
            return Ok(None);
        }
        // the first losses may lead too far: not beyond tjmax before the part was there
        let mut f = 1.0;
        for (k, h) in heats.iter().enumerate() {
            let (a, b) = (now[k].0, to[at[k]]);
            if b > h.tjmax + TOO_HOT {
                if a > h.tjmax - 1.0 && !steady && self.n < 4 {
                    return Ok(None);
                } else if a > h.tjmax - 1.0 && !stable {
                    return Err(runaway());
                } else if a > h.tjmax - 1.0 {
                    return Err(SimError::Heat(format!(
                        "{} settles at {b:.1} C, more than {TOO_HOT:.0} K above tjmax={} (mean loss \
                         {:.4} W at {a:.1} C)",
                        h.part, h.tjmax, now[k].1
                    )));
                }
                f = fmin(f, (h.tjmax - a) / (b - a));
            }
        }
        Ok(Some(
            to.iter().zip(mean).map(|(b, a)| f * (b - a)).collect(),
        ))
    }

    pub fn gain(&self, k: usize) -> Option<f64> {
        *self.gain.get(k)?
    }

    /// What a part's line in the log gets.
    pub fn line(&self, k: usize) -> String {
        let (Some(a), Some(g)) = (self.first.get(k), self.gain.get(k)) else {
            return String::new();
        };
        let first = match self.n {
            0 | 1 => String::new(),
            _ => format!(" ({:.4} W at {:.1} C)", a.1, a.0),
        };
        first + &g.map_or(String::new(), |g| format!(", loop gain {g:.3}"))
    }

    /// The line for all parts.
    pub fn end(&self) -> String {
        if self.settled {
            return format!(
                ".heat: settled temperatures, in {} round(s): the mean losses balance within {:.3} K",
                self.n, self.off
            );
        }
        let why = match self.n {
            0 => "the run never got steady".into(),
            n if self.off <= NEAR => format!(
                "after {n} round(s) the balance was only {:.3} K away, but the circuit was not steady",
                self.off
            ),
            n => format!(
                "after {n} round(s) the balance was {:.2} K away{}",
                self.off,
                if n < ROUNDS {
                    " and the time up to tstop was too short to go on"
                } else {
                    ""
                }
            ),
        };
        format!("WARNING: .heat: the temperatures are not settled: {why}")
    }
}
