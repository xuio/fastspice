//! A buffer on a simple load: `R` to a fixed voltage and `C` to ground. Used to replay the
//! waveforms of the file (the self-test of an extraction) and by the tests.

use crate::edges::Drive;
use crate::fmax;
use crate::ktab::Wave;
use crate::part::IbisPart;

/// Result of a simulation.
#[derive(Clone, Debug)]
pub struct Run {
    pub v: Vec<f64>,
    /// Steps whose iteration did not converge.
    pub failed: usize,
}

/// `C_comp dv/dt + C dv/dt + I(v, ku, kd) + (v - vf)/r = 0` by the trapezoidal rule at the times
/// `t`; `k(i)` gives `(ku, kd)` at `t[i]`. Starts settled.
pub fn simulate(
    b: &IbisPart,
    r: f64,
    vf: f64,
    c: f64,
    t: &[f64],
    k: impl Fn(usize) -> (f64, f64),
) -> Run {
    let at = |v: f64, i: usize| {
        let (ku, kd) = k(i);
        let (a, g) = b.current_at(v, ku, kd);
        (a + (v - vf) / r, g + 1.0 / r)
    };
    let (ku, kd) = k(0);
    let mut v = b.dc(ku, kd, r, vf);
    let mut out = Vec::with_capacity(t.len());
    out.push(v);
    let mut failed = 0;
    let (mut f0, mut q0) = (at(v, 0).0, b.charge_at(v) + c * v);
    for i in 1..t.len() {
        let h = 0.5 * (t[i] - t[i - 1]);
        let mut x = v;
        let mut ok = false;
        for _ in 0..50 {
            let (f, g) = at(x, i);
            let cx = b.capacitance_at(x) + c;
            // without a capacitance the current alone must vanish
            let (y, dy) = if cx > 0.0 {
                (b.charge_at(x) + c * x - q0 + h * (f0 + f), cx + h * g)
            } else {
                (f, g)
            };
            if !(dy.abs() > 0.0) {
                break;
            }
            let d = y / dy;
            x -= d;
            if d.abs() <= 1e-10 {
                ok = true;
                break;
            }
        }
        if !ok || !x.is_finite() {
            failed += 1;
            if !x.is_finite() {
                x = v;
            }
        }
        v = x;
        f0 = at(v, i).0;
        q0 = b.charge_at(v) + c * v;
        out.push(v);
    }
    Run { v: out, failed }
}

/// How well a waveform of the file is reproduced.
#[derive(Clone, Copy, Debug)]
pub struct Fit {
    pub line: usize,
    pub rising: bool,
    /// The waveform was used for the solution.
    pub used: bool,
    /// Largest difference in volts and as part of the swing (infinite without a swing).
    pub volts: f64,
    pub part: f64,
    /// DC level of the I/V tables minus level of the waveform before and after the edge, volts.
    pub dc: [f64; 2],
    pub swing: f64,
    /// Change over the last 5 % of the table, volts: not 0 when the table ends too early.
    pub drift: f64,
    pub failed: usize,
}

/// Steps per interval of a table whose `ku` or `kd` goes well below 0. At its own points the errors of
/// the solution cancel, also when a negative conductance would let them grow in a run with other steps.
const PARTS: usize = 2;

/// Simulates the fixture of `w` with the extracted switching functions.
pub fn replay(b: &IbisPart, d: &Drive, w: &Wave) -> Fit {
    let q = d.table(w.rising);
    let (failed, sim) = if !q.active_conductance() {
        let run = simulate(b, w.r, w.vf, w.cf, &q.t, |i| (q.ku[i], q.kd[i]));
        (run.failed, crate::Pwl::held(q.t.clone(), run.v))
    } else {
        let mut t = Vec::with_capacity(PARTS * q.t.len());
        for x in q.t.windows(2) {
            let part = |j: usize| x[0] + (x[1] - x[0]) * (j as f64 / PARTS as f64);
            t.extend((0..PARTS).map(part));
        }
        t.extend(q.t.last());
        t.dedup();
        let run = simulate(b, w.r, w.vf, w.cf, &t, |i| q.at(t[i]));
        (run.failed, crate::Pwl::held(t, run.v))
    };
    let mut volts = 0.0;
    for (t, v) in w.t.iter().zip(&w.v) {
        volts = fmax(volts, (sim.at(*t).0 - v).abs());
    }
    let swing = w.swing();
    let level = |high: bool| {
        let (u, k) = d.settled(high);
        b.dc(u, k, w.r, w.vf)
    };
    Fit {
        line: w.line,
        rising: w.rising,
        used: q.lines.contains(&w.line),
        volts,
        part: volts / swing,
        dc: [
            level(!w.rising) - w.v[0],
            level(w.rising) - w.v[w.v.len() - 1],
        ],
        swing,
        drift: {
            let (a, b) = (w.t[0], w.t[w.t.len() - 1]);
            let late = crate::Pwl::held(w.t.clone(), w.v.clone()).at(b - 0.05 * (b - a));
            (w.v[w.v.len() - 1] - late.0).abs()
        },
        failed,
    }
}
