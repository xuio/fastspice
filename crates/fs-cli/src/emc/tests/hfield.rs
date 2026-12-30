//! Magnetic fields into the loops the plan names: the induced voltage in series with a part of
//! each loop ([`crate::emcnet`] `gen_hloop_*`).

use fs_emi::standards::{iec61000_4_8 as std8, iec61000_4_9 as std9};

use super::keys::{Keys, first_port, once};
use super::loops::{self, Loop};
use super::{Ctx, Group, Info, Refuse, Series, Setup, TestType, Verdict, place, steps};
use crate::emc::plan::{Port, Test};
use crate::emcnet::{self, Net};

/// Steps in a period of the field or the mains: a peak is read less than 0.01 % too low (measured: 0.036 %
/// with 200, falling with the square).
const POINTS: f64 = 400.0;

/// Up to here a sine of the board counts for the steps, Hz; a faster one has its own.
const SLOW: f64 = 1e3;

pub struct MagneticField;
pub struct ImpulseField;

static MAGNETIC: Info = Info {
    name: "magnetic-field",
    group: Group::Immunity,
    verdict: Verdict::Coupling,
    unit: "A/m",
    standard: std8::STANDARD,
    summary: "field of the mains (rms) into 'loops' = [{ part, area }]",
    keys: &["loops", "freq", "duration", "short"],
};

static IMPULSE: Info = Info {
    name: "impulse-field",
    group: Group::Immunity,
    verdict: Verdict::Coupling,
    unit: "A/m",
    standard: std9::STANDARD,
    summary: "field pulse 8/20 us (peak) into 'loops' = [{ part, area }]",
    keys: &["loops"],
};

/// One circuit per direction of the field.
fn circuits(
    c: &Ctx<'_>,
    source: &Net,
    more: &str,
    notes: &[String],
) -> Result<Vec<(String, Setup)>, Refuse> {
    let all = loops::of(c)?;
    if all.is_empty() {
        return Err(Refuse::Plan(format!(
            "{} is missing: the loops the field goes through, each with a part in it and its area \
             in m2 (over a plane: length x height)",
            loops::FORM
        )));
    }
    let mut axes: Vec<&str> = Vec::new();
    for l in &all {
        if !axes.contains(&l.axis.as_str()) {
            axes.push(&l.axis);
        }
    }
    if axes.len() > 1 && axes.contains(&"") {
        return Err(Refuse::Plan(
            "loops: give every loop its axis, or none".into(),
        ));
    }
    let mut out = Vec::new();
    for a in &axes {
        let (mut cards, mut notes) = (Vec::new(), notes.to_vec());
        let mut series = Vec::new();
        let here: Vec<&Loop> = all.iter().filter(|l| l.axis == *a).collect();
        for (i, l) in here.iter().enumerate() {
            let to = format!("emc_loop{}", i + 1);
            let args = format!(
                "level={{emc_level*emc_sign}} t0={{emc_t0}} turns={:e} angle={:e}{more} \
                 loop_area={:e}",
                l.turns,
                l.angle.unwrap_or(0.0),
                l.area
            );
            place(
                source,
                &format!("loop{}", i + 1),
                &[to.clone(), l.node.clone()],
                &args,
                &mut cards,
                &mut notes,
            );
            series.push(Series {
                part: l.part.clone(),
                node: l.node.clone(),
                to,
            });
        }
        if a.is_empty() && here.len() > 1 {
            notes.push(
                "all loops see the field at the same time and in full; axis = \"x\" ... in a loop \
                 makes one set-up per direction"
                    .into(),
            );
        }
        if here.iter().any(|l| l.around.is_some()) {
            notes.push(
                "around does not count here: the loops are far shorter than the wavelength".into(),
            );
        }
        notes.push(
            "only the loops of the plan see the field; it is that of the empty coil, and what it \
             does inside parts (cores, Hall sensors) is not in the result"
                .into(),
        );
        let name = match *a {
            "" => String::new(),
            a => format!("field along {a}"),
        };
        let setup = Setup {
            cards,
            series,
            length: source.duration(),
            notes,
            ..Setup::default()
        };
        out.push((name, setup));
    }
    Ok(out)
}

/// The frequencies of the mains, or that of the board's own.
fn both(mains: Option<f64>) -> Vec<f64> {
    mains.map_or(vec![50.0, 60.0], |f| vec![f])
}

/// What the test `t` has and the standard wants besides, if `t` is narrower. `mains`: that of its
/// first port.
pub fn narrower(t: &Test, mains: Option<f64>) -> Option<(String, String)> {
    // a wrong value is said where the test is made
    let has = Keys(t).nums("freq", |f| f > 0.0, "").ok()??;
    let all = both(mains);
    let text = |v: &[f64]| (v.iter().map(|f| format!("{f} Hz")).collect::<Vec<_>>()).join(" and ");
    (!all.iter().all(|f| has.contains(f))).then(|| (text(&has), text(&all)))
}

impl TestType for MagneticField {
    fn info(&self) -> &'static Info {
        &MAGNETIC
    }

    fn levels_of(&self, _: &Port, test: &Test) -> Vec<(u64, f64)> {
        let (first, v): (u64, &[f64]) = match Keys(test).flag("short") {
            Ok(true) => (4, &std8::SHORT),
            _ => (1, &std8::CONTINUOUS),
        };
        (first..).zip(v.iter().copied()).collect()
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        if !first_port(c) {
            return Ok(Vec::new());
        }
        let keys = Keys(c.test);
        let mut notes = once(c, "the field acts on the loops of the board");
        // a wrong value is said here
        keys.flag("short")?;
        let freqs = (keys.nums("freq", |f| f > 0.0, "frequencies above 0")?)
            .unwrap_or_else(|| both(c.port.mains));
        let low = freqs.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
        // the crests of the board's own mains count as well, named in the plan or not
        let own = c.clocks.iter().filter_map(|x| x.sine());
        let mains = (c.plan.ports.iter().filter_map(|p| p.mains)).chain(own.filter(|f| *f <= SLOW));
        let high = freqs.iter().copied().chain(mains).fold(low, fs_spec::fmax);
        let length = keys.num("duration", |v| v > 0.0, "a time above 0")?;
        let length = length.unwrap_or(5.0 / low);
        notes.push(
            "the field goes on to the end of the run, a much shorter time than in the laboratory: \
             heating is not simulated"
                .into(),
        );
        let source = emcnet::find("gen_hloop_sine").expect("in the catalogue");
        let v = circuits(c, source, " freq={emc_freq}", &notes)?;
        Ok((v.into_iter())
            .map(|(name, s)| Setup {
                name,
                length,
                lasts: true,
                max_step: Some(1.0 / (POINTS * high)),
                freqs: freqs.clone(),
                // what the loop picks up adds to the mains on the board, or takes from it
                signs: vec![1.0, -1.0],
                ..s
            })
            .collect())
    }
}

impl TestType for ImpulseField {
    fn info(&self) -> &'static Info {
        &IMPULSE
    }

    fn levels_of(&self, _: &Port, _: &Test) -> Vec<(u64, f64)> {
        (3..).zip(std9::LEVELS).collect()
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        if !first_port(c) {
            return Ok(Vec::new());
        }
        let notes = once(c, "the field acts on the loops of the board");
        let source = emcnet::find("gen_hloop_pulse").expect("in the catalogue");
        let mut clock = Vec::new();
        steps(source, &mut clock);
        let v = circuits(c, source, "", &notes)?;
        Ok((v.into_iter())
            .map(|(name, s)| Setup {
                name,
                signs: vec![1.0, -1.0],
                cards: [&s.cards[..], &clock[..]].concat(),
                ..s
            })
            .collect())
    }
}
