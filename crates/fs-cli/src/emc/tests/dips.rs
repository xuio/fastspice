//! Dips, interruptions and variations of a supply, AC and DC: the network `dip` of
//! [`crate::emcnet`] in series with one wire. The level is the part of the voltage that is LOST.

use fs_emi::standards::{iec61000_4_11 as std11, iec61000_4_29 as std29};

use super::keys::{Keys, mains, phases, same};
use super::{Ctx, Group, Info, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::outer;
use crate::emc::plan::{Port, Test};
use crate::emc::report::eng;
use crate::emcnet::{self, dip::EDGE};

/// Steps in a period of the mains, as in the test of harmonics.
const POINTS: f64 = 400.0;

pub struct Dips;
pub struct DcDips;

static AC: Info = Info {
    name: "dips",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "%",
    standard: std11::STANDARD,
    summary: "dips, interruptions and variations of the mains; the level is the voltage LOST in %",
    keys: &[
        "periods", "duration", "fall", "rise", "open", "up", "wire", "against",
    ],
};

static DC: Info = Info {
    name: "dc-dips",
    group: Group::Immunity,
    verdict: Verdict::Estimate,
    unit: "%",
    standard: std29::STANDARD,
    summary: "the same on a DC supply: an estimate, its numbers are not from the text of the standard",
    keys: &["duration", "fall", "rise", "open", "up", "wire", "against"],
};

/// Row `n` of the table of dips, the interruption last: voltage lost (%), periods.
fn row(n: u64, mains: f64) -> Option<(f64, f64)> {
    let us = mains > 55.0;
    let pick = |a: f64, b: f64| if us { b } else { a };
    let i = usize::try_from(n).ok()?.checked_sub(1)?;
    let (off_a, off_b) = std11::INTERRUPTION;
    (std11::DIPS.iter())
        .map(|d| (100.0 - d.0, pick(d.1, d.2)))
        .chain([(100.0, pick(off_a, off_b))])
        .nth(i)
}

impl TestType for Dips {
    fn info(&self) -> &'static Info {
        &AC
    }

    /// One row, not the lower ones: each has its own duration.
    fn levels_of(&self, port: &Port, test: &Test) -> Vec<(u64, f64)> {
        let f = port.mains.unwrap_or(50.0);
        let of = |n: u64| Some((n, row(n, f)?.0));
        match test.level.and_then(of) {
            Some(l) => vec![l],
            None => (1..).map_while(of).collect(),
        }
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let mut notes = Vec::new();
        let f = mains(c, &mut notes)?.ok_or(Refuse::Plan(format!(
            "[port.{}] mains = 50 is missing; the test of a DC supply is dc-dips",
            c.port.name
        )))?;
        notes.clear();
        let phases = phases(c, &std11::PHASES, &mut notes)?;
        if c.test.phases.is_none() {
            notes.push(
                "each starts at 0 and at 180 degrees, more than the standard asks for: it covers \
                 both half-waves"
                    .into(),
            );
        }
        let keys = Keys(c.test);
        let above = |v: f64| v > 0.0;
        let periods = keys.nums("periods", above, "numbers above 0")?;
        let time = keys.nums("duration", above, "times above 0")?;
        let holds: Vec<(String, f64)> = match (c.test.level, periods, time) {
            (Some(n), None, None) => {
                // a number that is not there is named by the runner
                let p = row(n, f).map_or(1.0, |r| r.1);
                vec![(format!("{p} periods"), p / f)]
            }
            (Some(_), ..) => {
                return Err(Refuse::Plan(
                    "level = N is a row of the table with its own duration: leave periods and \
                     duration out, or give levels in % lost"
                        .into(),
                ));
            }
            (None, Some(p), None) => p.iter().map(|p| (format!("{p} periods"), p / f)).collect(),
            (None, None, Some(t)) => t.iter().map(|t| (eng(*t, "s"), *t)).collect(),
            (None, Some(_), Some(_)) => {
                return Err(Refuse::Plan("give periods or duration".into()));
            }
            (None, None, None) => {
                return Err(Refuse::Plan(
                    "periods = 25 (or duration = \"0.5\") is missing: how long the voltage is away"
                        .into(),
                ));
            }
        };
        // between line and neutral, the last wire, when the return is only protective earth
        let last = c.port.wires.last().filter(|_| c.port.wires.len() > 1);
        let against = last.unwrap_or(&c.port.ret).clone();
        circuits(c, &against, &holds, phases, notes)
    }
}

impl TestType for DcDips {
    fn info(&self) -> &'static Info {
        &DC
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        if c.port.mains.is_some() {
            return Err(Refuse::Plan(format!(
                "port {} is an AC supply (mains): its test is dips",
                c.port.name
            )));
        }
        let t = Keys(c.test).nums("duration", |v| v > 0.0, "times above 0")?;
        let t = t.ok_or(Refuse::Plan(
            "duration = [\"10m\", \"100m\"] is missing: how long the voltage is away".into(),
        ))?;
        let holds: Vec<(String, f64)> = t.iter().map(|t| (eng(*t, "s"), *t)).collect();
        // levels and durations are always the user's; the generator behind them is not
        let note = format!(
            "estimate: the edges, their load and the overshoot are from secondary sources, not \
             compared with the text of {}; a dip of your own cards (type = \"own\") has a verdict",
            std29::STANDARD
        );
        circuits(c, &c.port.ret, &holds, Vec::new(), vec![note])
    }
}

fn circuits(
    c: &Ctx<'_>,
    against: &str,
    holds: &[(String, f64)],
    phases: Vec<f64>,
    notes: Vec<String>,
) -> Result<Vec<Setup>, Refuse> {
    if c.port.kind != "supply" {
        return Err(Refuse::Plan(format!(
            "port {} is a {} port: only a supply can dip",
            c.port.name, c.port.kind
        )));
    }
    let keys = Keys(c.test);
    let one = |k: &str| -> Result<Option<String>, Refuse> {
        match keys.texts(k)? {
            Some(v) if v.len() > 1 => Err(Refuse::Plan(format!("{k}: need one node"))),
            v => Ok(v.map(|v| v[0].clone())),
        }
    };
    let wires = &c.port.wires;
    let of_port = |k: &str, n: &str, ret: bool| -> Result<String, Refuse> {
        let own = wires.iter().chain(ret.then_some(&c.port.ret));
        let hit = own.clone().find(|w| same(w, n));
        hit.cloned().ok_or_else(|| {
            let all: Vec<&str> = own.map(String::as_str).collect();
            Refuse::Plan(format!("{k}: {n} is not one of {}", all.join(", ")))
        })
    };
    let wire = of_port("wire", &one("wire")?.unwrap_or(wires[0].clone()), false)?;
    let against = of_port("against", &one("against")?.unwrap_or(against.into()), true)?;
    if same(&wire, &against) {
        return Err(Refuse::Plan(format!(
            "wire and against are both {wire}: the voltage that dips is between two nodes"
        )));
    }
    let (open, up) = (keys.flag("open")?, keys.flag("up")?);
    let most = c.test.levels.last().copied().unwrap_or(0.0);
    if !up && most > 100.0 {
        return Err(Refuse::Plan(
            "levels: the voltage lost is at most 100 %; up = true is for a rise".into(),
        ));
    }
    // of a numbered row its loss, and what `needed` adds to it; a DC supply has no numbered rows
    let numbered = (c.test.level.zip(c.port.mains))
        .and_then(|(n, f)| row(n, f))
        .map(|r| r.0);
    let partly = c.test.search
        || (c.test.levels.iter().copied())
            .chain(numbered)
            .chain(c.test.needed)
            .any(|l| l != 100.0);
    if open && (up || partly) {
        let row = numbered.filter(|l| *l != 100.0).map_or(String::new(), |l| {
            format!("; row {} loses {l} %", c.test.level.unwrap_or(0))
        });
        return Err(Refuse::Plan(format!(
            "open = true cuts the wire: it goes with a loss of 100 % only, without a search{row}"
        )));
    }
    let edge = |k: &str| keys.num(k, |v| v > 0.0, "a time above 0");
    let (fall, rise) = (edge("fall")?, edge("rise")?);
    let mut args = format!(
        "level={{{}emc_level}} t0={{emc_t0}}",
        if up { "-" } else { "" }
    );
    for (k, v) in [("fall", fall), ("rise", rise)] {
        if let Some(v) = v {
            args += &format!(" {k}={v:e}");
        }
    }
    if open {
        args += " open=1";
    }
    let net = emcnet::find("dip").expect("in the catalogue");
    // the disturbance is over with its last edge: `after` counts from there
    let edges = fall.unwrap_or(EDGE) + rise.unwrap_or(EDGE);
    let mut out = Vec::new();
    for (name, hold) in holds {
        let (mut cards, mut notes) = (Vec::new(), notes.clone());
        notes.push(match (open, up) {
            (true, _) => format!("the wire {wire} opens (1 megohm)"),
            (_, true) => format!("the voltage between {wire} and {against} RISES by the level"),
            _ => format!(
                "the voltage between {wire} and {against} falls by the level; the source keeps its \
                 low impedance and can empty capacitors of the board (open = true: the wire opens)"
            ),
        });
        // a wire is cut into two sides, the return is not
        let far = |n: &str| match wires.iter().any(|w| same(w, n)) {
            true => outer(n),
            false => n.to_string(),
        };
        let nodes = [wire.clone(), far(&wire), far(&against)];
        let args = format!("{args} hold={hold:e}");
        place(net, "dip", &nodes, &args, &mut cards, &mut notes);
        let others = wires.iter().filter(|w| !same(w, &wire));
        for (i, w) in others.enumerate() {
            cards.push(format!("Remc_wire{} {} {w} 1m", i + 1, outer(w)));
        }
        if wires.len() > 2 {
            notes.push(format!(
                "only {wire} dips, the other wires keep their voltage; dips of several phases at \
                 once are not covered"
            ));
        }
        out.push(Setup {
            name: name.clone(),
            cards,
            split: true,
            into: vec![wire.clone()],
            length: hold + edges,
            // the short time in which a rectifier takes its current
            max_step: c.port.mains.map(|f| 1.0 / (POINTS * f)),
            phases: phases.clone(),
            notes,
            ..Setup::default()
        });
    }
    Ok(out)
}
