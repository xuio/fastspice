//! `.heat`: a part whose junction temperature follows from its own loss.
//!
//! The thermal network is made of ordinary synthetic elements of the circuit (1 V = 1 degree,
//! 1 A = 1 W); this is what the engine and the log need to know about it beside them.

use serde::{Deserialize, Serialize};

use crate::{InstId, SrcLoc, UnknownId};

/// One heated part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Heat {
    /// As in the log, upper case.
    pub part: String,
    /// The elements at the temperature `tj`.
    pub insts: Vec<InstId>,
    /// Junction and case, °C.
    pub tj: UnknownId,
    pub tc: UnknownId,
    /// Ambient temperature, °C.
    pub amb: f64,
    /// The nodes that stand at `amb` when a run starts cold (`uic`): all of the network's own.
    pub cold: Vec<UnknownId>,
    /// Highest junction temperature, °C.
    pub tjmax: f64,
    /// Junction to case, from the junction on: K/W, and J/K to ambient in front of it.
    pub stages: Vec<(f64, f64)>,
    /// That many equal parts, each with these stages, sit on the sink (`m=` of the part).
    pub m: f64,
    /// Case to ambient, K/W; `None`: the case is a node of the circuit (`case=`).
    pub sink: Option<f64>,
    /// J/K beside the network that hold the temperature of a part with `rth=` through the periods
    /// of `.tran ... steady`.
    pub hold: f64,
    /// A subcircuit: its loss is what comes in over the pins (an element of the circuit), not that
    /// of `insts`.
    pub pins: bool,
    pub loc: Option<SrcLoc>,
}

/// The run ends this far above [`Heat::tjmax`], K.
pub const TOO_HOT: f64 = 100.0;
/// Most stages of a network.
pub const STAGES: usize = 12;

impl Heat {
    /// Junction to ambient, K/W.
    pub fn rth(&self) -> Option<f64> {
        Some(self.stages.iter().map(|s| s.0).sum::<f64>() / self.m + self.sink?)
    }
    /// One part, junction to case after a step of 1 W that lasts `t` seconds, K/W: Stehfest's sum over
    /// `Z(s)/s` (Comm. ACM 13, 1970), good to 0.1 % for a network of R and C.
    pub fn zth(&self, t: f64) -> f64 {
        const V: [f64; 10] = [
            1.0 / 12.0,
            -385.0 / 12.0,
            1279.0,
            -46871.0 / 3.0,
            505465.0 / 6.0,
            -473915.0 / 2.0,
            1127735.0 / 3.0,
            -1020215.0 / 3.0,
            328125.0 / 2.0,
            -65625.0 / 2.0,
        ];
        let a = std::f64::consts::LN_2 / t;
        let term = |(k, v): (usize, &f64)| {
            let s = a * (k as f64 + 1.0);
            v * ladder_z(&self.stages, s) / s
        };
        a * V.iter().enumerate().map(term).sum::<f64>()
    }
}

/// `Z(s)` of a ladder at a real `s`.
fn ladder_z(stages: &[(f64, f64)], s: f64) -> f64 {
    (stages.iter().rev()).fold(0.0, |z, (r, c)| {
        let z = r + z;
        z / (1.0 + s * c * z)
    })
}

/// The ladder (R in K/W, C in J/K, from the junction on) with the same `Z(s)` as the sum of
/// `R / (1 + s tau)`: continued fraction of the quotient of polynomials, the time in units of the
/// middle time constant. `None`: the numbers do not carry it (time constants very close together).
pub fn ladder(foster: &[(f64, f64)]) -> Option<Vec<(f64, f64)>> {
    // stages with the same time constant are one
    let mut st: Vec<(f64, f64)> = Vec::new();
    for &(r, t) in foster {
        match st.iter_mut().find(|s| s.1 == t) {
            Some(s) => s.0 += r,
            None => st.push((r, t)),
        }
    }
    let (lo, hi) = (st.iter()).fold((f64::INFINITY, 0.0), |(l, h), s| {
        (if s.1 < l { s.1 } else { l }, if s.1 > h { s.1 } else { h })
    });
    let unit = lo.sqrt() * hi.sqrt();
    // coefficients of the powers of s, times (1 + s tau)
    let times = |p: &[f64], tau: f64| {
        let mut q = vec![0.0; p.len() + 1];
        for (i, v) in p.iter().enumerate() {
            q[i] += v;
            q[i + 1] += v * tau;
        }
        q
    };
    let mut den = vec![1.0];
    let mut num = vec![0.0; st.len()];
    for (i, &(r, tau)) in st.iter().enumerate() {
        den = times(&den, tau / unit);
        let others = st.iter().enumerate().filter(|o| o.0 != i);
        let p = others.fold(vec![r], |p, o| times(&p, o.1.1 / unit));
        num.iter_mut().zip(p).for_each(|(n, p)| *n += p);
    }
    let mut out = Vec::new();
    while let Some(&top) = num.last() {
        let c = den[den.len() - 1] / top;
        let rest: Vec<f64> = (0..den.len() - 1)
            .map(|i| den[i] - if i > 0 { c * num[i - 1] } else { 0.0 })
            .collect();
        let r = top / rest[rest.len() - 1];
        num = (0..num.len() - 1).map(|i| num[i] - r * rest[i]).collect();
        den = rest;
        out.push((r, c * unit));
    }
    let good = |s: f64| {
        let z: f64 = foster.iter().map(|(r, t)| r / (1.0 + s * t)).sum();
        (ladder_z(&out, s) / z - 1.0).abs() < 1e-9
    };
    let real = out
        .iter()
        .all(|s| s.0 > 0.0 && s.1 > 0.0 && s.0 * s.1 < f64::INFINITY);
    (real && (st.iter()).all(|s| good(1.0 / s.1)) && good(0.0)).then_some(out)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)
mod tests {
    use super::*;

    fn heat(stages: Vec<(f64, f64)>) -> Heat {
        Heat {
            part: "M1".into(),
            insts: vec![0],
            tj: 1,
            tc: 2,
            cold: Vec::new(),
            amb: 25.0,
            tjmax: 175.0,
            stages,
            m: 1.0,
            sink: Some(2.0),
            hold: 0.0,
            pins: false,
            loc: None,
        }
    }

    /// One stage is the same either way; two stages against the closed form on paper:
    /// R1 = R2 = 1, tau 1 and 3: C1 = 1/(1/1 + 1/3) = 3/4.
    #[test]
    fn a_table_becomes_a_ladder() {
        let l = ladder(&[(0.5, 0.2)]).unwrap();
        assert!(l.len() == 1 && l[0].0 == 0.5 && (l[0].1 - 0.4).abs() < 1e-15);
        let l = ladder(&[(1.0, 1.0), (1.0, 3.0)]).unwrap();
        assert!((l[0].1 - 0.75).abs() < 1e-14 && (l[0].0 + l[1].0 - 2.0).abs() < 1e-14);
        // a data sheet: five decades of time constants, and one written twice
        let f = [
            (0.02, 1.2e-6),
            (0.11, 9e-5),
            (0.3, 2.2e-3),
            (0.2, 0.014),
            (0.1, 0.014),
        ];
        let l = ladder(&f).unwrap();
        assert_eq!(l.len(), 4);
        for k in -3..9 {
            let s = 10f64.powi(k);
            let z: f64 = f.iter().map(|(r, t)| r / (1.0 + s * t)).sum();
            assert!((ladder_z(&l, s) / z - 1.0).abs() < 1e-13, "{s}");
        }
        assert_eq!(ladder(&[(1.0, 1.0), (1.0, 1.0 + 1e-12)]), None);
    }

    /// The curve of the log against `sum R (1 - exp(-t/tau))`.
    #[test]
    fn the_curve_of_the_log() {
        let f = [(0.1, 2e-4), (0.3, 3e-3), (0.2, 0.04)];
        let h = heat(ladder(&f).unwrap());
        for k in -6..1 {
            let t = 10f64.powi(k);
            let z: f64 = f.iter().map(|(r, tau)| r * -(-t / tau).exp_m1()).sum();
            assert!((h.zth(t) / z - 1.0).abs() < 2e-3, "{t}: {} {z}", h.zth(t));
        }
        assert!((h.rth().unwrap() - 2.6).abs() < 1e-12);
    }
}
