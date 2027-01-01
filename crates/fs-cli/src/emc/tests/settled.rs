//! Whether the run is read where it repeats: the currents of the port are judged by
//! `fastspice analyze settle` ([`fs_analysis::settle`]). Without a verdict of it there is no
//! reading. A slow part that may still be under way makes the readings uncertain
//! ([`Settled::drift`]); a margin smaller than that is neither pass nor fail.

use fs_analysis::cycles::{Cycles, PeriodSource};
use fs_analysis::input::{Run, RunSet, Signal};
use fs_analysis::settle::{self, SettleOptions};
use fs_libm::log10;

use crate::emc::report::{Row, Word};

/// Change of the port currents from period to period and to the end that still counts as settled:
/// 1 % is 0.1 dB.
const TOL: f64 = 0.01;
const ABSTOL: f64 = 1e-9;
/// A drift that may still change the currents by more than this part of them leaves no reading.
const DRIFT: f64 = 1.0;

/// Where the run is settled.
pub struct Settled {
    pub cycles: Cycles,
    /// From here on (s).
    pub from: f64,
    /// What a slow part that is still under way may change the readings by (dB).
    pub drift: f64,
}

/// `period`: what the plan says; else the first current shows it.
pub fn find(
    t: &[f64],
    names: &[String],
    y: &[Vec<f64>],
    period: Option<f64>,
) -> Result<Settled, String> {
    find_to(ABSTOL, t, names, y, period)
}

/// The same with another change that is none (A).
pub fn find_to(
    abstol: f64,
    t: &[f64],
    names: &[String],
    y: &[Vec<f64>],
    period: Option<f64>,
) -> Result<Settled, String> {
    let signals = (names.iter().zip(y)).map(|(n, y)| Signal {
        name: n.clone(),
        unit: "A".into(),
        y: y.clone(),
    });
    let run = Run {
        step: 1,
        label: None,
        x: t.to_vec(),
        signals: signals.collect(),
    };
    let o = SettleOptions {
        signals: names.to_vec(),
        period: match period {
            Some(p) => PeriodSource::Freq(1.0 / p),
            None => PeriodSource::Crossings {
                level: None,
                hyst: None,
            },
        },
        tol: TOL,
        abstol,
        min_cycles: 2,
        // mean and rms, as `.tran ... steady`: a peak moves with the time points
        metrics: vec![0, 1],
        ..SettleOptions::default()
    };
    o.validate()?;
    let r = settle::analyze(
        &RunSet {
            source: String::new(),
            runs: vec![run],
        },
        &o,
    );
    let r = r.runs.into_iter().next().ok_or("no run")?;
    let ask = "; give the time after which the disturbance repeats, as period = \"10u\"";
    if let Some(e) = r.error {
        let more = if period.is_none() { ask } else { "" };
        return Err(format!("the settled state cannot be found: {e}{more}"));
    }
    let mut from = 0.0;
    for s in &r.signals {
        if let Some(e) = &s.error {
            return Err(format!("{}: {e}", s.name));
        }
        let Some(at) = s.settle_time.filter(|_| s.settled) else {
            let much = s.worst.as_ref().map_or(String::new(), |w| {
                format!(
                    " ({} differs by {:.1} % from the end)",
                    w.metric,
                    100.0 * w.rel
                )
            });
            return Err(format!(
                "{} is not settled{much}; make settle longer",
                s.name
            ));
        };
        from = fs_spec::fmax(from, at);
    }
    let cycles = r.cycles.ok_or("no periods")?;
    let mut drift = 0.0;
    for (n, y) in names.iter().zip(y) {
        let far = TOL * settle::slow_part(t, y, &cycles.bounds, TOL, abstol).unwrap_or(0.0);
        if far > DRIFT {
            return Err(format!(
                "{n} still drifts: it may be {:.0} % away from its settled value; make settle \
                 longer",
                100.0 * far
            ));
        }
        drift = fs_spec::fmax(drift, 20.0 * log10(1.0 + far));
    }
    Ok(Settled {
        cycles,
        from,
        drift,
    })
}

/// The word of a row whose reading may still change by `drift` dB, and read up to `low` dB too
/// low.
pub fn doubt(r: &mut Row, drift: f64, low: f64) {
    let Some(margin) = r.margin_db else {
        return;
    };
    if drift > 0.0 && margin > -drift && margin < low + drift {
        r.word = Word::Incomplete;
        r.reason = format!(
            "the currents of the port still drift, which can change this by {drift:.1} dB, more \
             than the margin; make settle longer"
        );
    }
    if drift >= 0.5 {
        r.at.push(("may still drift by".into(), format!("{drift:.1} dB")));
    }
}
