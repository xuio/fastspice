//! Estimate of the field of a board with a cable, and of current loops on it, 30 MHz to 1 GHz
//! ([`fs_emi::radiate`]). Never a verdict.
//!
//! **Cable.** In the run the cable is open for the common mode ([`cm::load`] with 100 kohm), so the
//! run gives the voltage between board and ground plane that drives it, V(emc_rx1). The solver
//! has board and cable as one wire that this voltage drives at the connector; the capacitance of the
//! board to its surroundings is in there, so no other source impedance is added
//! ([`Known::Voltage`] with 0 ohm). For the same reason the run has that capacitance between board
//! and plane, not `[board] plane`: 100 pF of a board on a table would divide the voltage of a stray
//! capacitance down by 30 dB more than the board on the test site does.
//!
//! **Loop.** The current of a part of the loop times the field of a loop of its area.

use std::sync::Arc;

use fs_emi::LimitClass;
use fs_emi::limits::{self, With};
use fs_emi::radiate::{self, Cplx, Curve, Known};
use fs_libm::sqrt;
use std::f64::consts::PI;

use super::cable::Cable;
use super::curves;
use super::emission::{Keys, ammeters};
use super::loops::{self, Loop};
use super::scan::{Line, Scan, bands, needs};
use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::{REF, RET, outer};
use crate::emc::plan::Plane;
use crate::emcnet::cm;

pub struct Radiated;

const STANDARD: &str = "CISPR 16-2-3";

static INFO: Info = Info {
    name: "radiated-emission",
    group: Group::Emission,
    verdict: Verdict::Estimate,
    unit: "",
    standard: STANDARD,
    summary: "estimate of the field of a cable and of loops on the board, 30 MHz to 1 GHz",
    keys: &[
        "limits", "distance", "loops", "curves", "period", "length", "to", "rows",
    ],
};

/// What the open cable sees: nothing beside the smallest capacitance of a board at 30 MHz, and
/// settled after some 10 us.
const OPEN: &str = "100k";
const NOTE: &str = "the board is taken as a wire of its length 'board' over the floor of the test \
                    site ([board] plane is not used): a board of 10 x 10 cm has more capacitance \
                    and drives a cable of 1 m up to 7 dB more below its first resonance";
const NOTE_DECK: &str = "what the deck has between the board and node 0 stands for the capacitance of \
                         the board to the floor of the test site";
/// Step of the frequency grid of a loop's factor.
const GRID: f64 = 1.02;

fn wrong(m: String) -> Refuse {
    Refuse::Plan(m)
}

/// The board over the floor of the test site, and the stray capacitances of the plan.
fn board(c: &Ctx<'_>, farad: f64, cards: &mut Vec<String>) -> Result<(), Refuse> {
    if c.plan.plane == Some(Plane::Deck) {
        cards.push(format!("Vemc_plane {REF} 0 0"));
    } else {
        cards.push(format!("Cemc_plane 0 {REF} {farad:e}"));
        cards.push(format!("Remc_plane 0 {REF} 1g"));
    }
    for (i, (node, f)) in c.plan.strays.iter().enumerate() {
        let there = |x: &String| x.eq_ignore_ascii_case(node);
        if !c.top.parts.iter().any(|p| p.nodes.iter().any(there)) {
            return Err(wrong(format!(
                "[board] strays: the deck has no node {node}"
            )));
        }
        cards.push(format!("Cemc_stray{i} {node} {REF} {f:e}"));
    }
    Ok(())
}

/// What sends out like the loop: `turns` add up, and so does their wire, which shortens the range
/// of the estimate.
fn source(l: &Loop) -> Result<(radiate::Loop, f64), String> {
    if l.pins != 2 {
        return Err(format!(
            "{} has {} pins; name a part with two, whose current flows once around the loop",
            l.part, l.pins
        ));
    }
    let n = l.turns.abs();
    let circle = 2.0 * sqrt(PI * l.area);
    let once = l.around.unwrap_or(circle);
    if once < circle * (1.0 - 1e-9) {
        return Err(format!(
            "a loop of {} m2 is at least {circle:.3} m around, not {once} m",
            l.area
        ));
    }
    // the moment is turns x area: n turns of `area`, or one of n x area; the wire is n x once long
    let one = radiate::Loop {
        area: l.area,
        around: Some(once * fs_spec::fmax(n, 1.0)),
    };
    Ok((one, n))
}

/// The factor of a loop from `lo` up to where its estimate ends.
fn loop_curve(l: &radiate::Loop, turns: f64, d: f64, lo: f64, hi: f64) -> Result<Curve, String> {
    l.field(lo, d)?;
    let (mut good, mut bad) = (lo, hi);
    if l.field(hi, d).is_ok() {
        good = hi;
    } else {
        for _ in 0..60 {
            let mid = 0.5 * (good + bad);
            match l.field(mid, d) {
                Ok(_) => good = mid,
                Err(_) => bad = mid,
            }
        }
    }
    Curve::sample(lo, good, GRID, |f| Ok(turns * l.field(f, d)?))
}

impl TestType for Radiated {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let k = Keys(c);
        let LimitClass::Table(first) = k.table(With::Antenna)? else {
            return Err(wrong("limits: need field limits".into()));
        };
        let distance = k.number("distance")?.ok_or(wrong(format!(
            "distance is missing: from the edge of board and cable to the antenna, as {} (m)",
            first.distance.unwrap_or(10.0)
        )))?;
        let (table, shift) = match first.own {
            false => limits::field(first.id, distance).map_err(wrong)?,
            true if first.distance == Some(distance) => (first, 0.0),
            true => {
                let own = first.distance.unwrap_or(0.0);
                return Err(wrong(format!(
                    "distance = {distance}: the limits in {} are for {own} m",
                    first.id
                )));
            }
        };
        let limits = LimitClass::Table(table);
        let (lo, hi) = limits.range();
        if lo > radiate::F_MAX * 0.999 {
            return Err(Refuse::NotYet(format!(
                "limits {}: above 1 GHz cable ends and connectors decide, there is no estimate",
                table.id
            )));
        }
        let top = fs_spec::fmin(
            k.number("to")?.unwrap_or(f64::INFINITY),
            fs_spec::fmin(hi, radiate::F_MAX),
        );
        if bands(limits, top).is_empty() {
            return Err(wrong("to: there is no limit up to this frequency".into()));
        }
        let loops = loops::of(c)?;
        let (mut read, said) = curves::of(c, distance)?;
        let curves = read.len();
        let mut cable = Cable::of(c.port)?;
        let left = cable.take_if(|_| curves > 0).is_some();
        let has = cable.is_some();
        if !has && loops.is_empty() && curves == 0 {
            return Err(wrong(format!(
                "nothing to radiate is given: [port.{}] cable = {{ length, board, height, radius }} (m), \
                 or loops = [{{ part = \"L1\", area = 1e-4 }}] (m2) in the test",
                c.port.name
            )));
        }
        let period = k.period()?;
        let (mut cards, mut notes) = (Vec::new(), radiate::notes());
        if !has && loops.is_empty() {
            notes[0] = "estimate, no verdict".into();
        }
        notes.extend(said);
        if left {
            notes.push(
                "the cable of the port is not estimated beside curves: its circuit has an open end; \
                 give it a test of its own"
                    .into(),
            );
        }
        let mut settled = Vec::new();
        if let Some(cable) = &cable {
            let wire = cable.antenna(radiate::Site::GroundPlane)?;
            cable.note(&mut notes);
            board(c, wire.board_capacitance(), &mut cards)?;
            notes.push(match c.plan.plane {
                Some(Plane::Deck) => NOTE_DECK.into(),
                _ => NOTE.into(),
            });
            // the return is a wire of the cable, whatever ties the board to a plane elsewhere
            let all: Vec<(String, String)> = (c.port.wires.iter())
                .map(|w| (w.clone(), outer(w)))
                .chain((!c.port.alone()).then(|| (c.port.ret.clone(), RET.to_string())))
                .collect();
            let (mut nodes, currents) = ammeters(&all, &mut cards);
            settled.extend(currents);
            nodes.extend(all.iter().map(|l| l.1.clone()));
            nodes.extend([REF.to_string(), "emc_rx1".to_string()]);
            let end = [format!("Rcm rx ref {OPEN}")];
            let net = cm::load(all.len(), "100p", &end, STANDARD, &[]);
            place(&net, "cable", &nodes, "", &mut cards, &mut notes);
            let zs = Cplx { re: 0.0, im: 0.0 };
            let known = Known::Voltage { zs };
            let curve = radiate::emission_curve(&wire, known, distance, lo, top);
            read.push(Line {
                name: "cable".into(),
                signal: format!("V(emc_rx1,{REF})"),
                factor: Some(curve.map_err(wrong)?),
                silent: Some(
                    "no common-mode path: nothing drives the cable against the ground plane; name \
                     the capacitances of switching nodes to it, [board] strays = { sw = \"0.1p\" }",
                ),
            });
        }
        for l in &loops {
            let part = &l.part;
            let signal = format!("I({part})");
            if read.iter().any(|x| x.signal.eq_ignore_ascii_case(&signal)) {
                return Err(wrong(format!(
                    "loops: {part} drives a curve too; it counts once"
                )));
            }
            let curve = source(l).and_then(|(one, n)| loop_curve(&one, n, distance, lo, top));
            read.push(Line {
                name: format!("loop {part}"),
                signal,
                factor: Some(curve.map_err(|m| wrong(format!("loops: {part}: {m}")))?),
                silent: Some("no current flows in this loop"),
            });
        }
        if loops
            .iter()
            .any(|l| l.angle.is_some() || !l.axis.is_empty())
        {
            notes.push(
                "angle and axis of the loops do not count: every loop is read in its worst direction"
                    .into(),
            );
        }
        if curves > 0 && read.len() > 1 {
            notes.push(
                "every curve and loop is judged by itself; the largest possible sum is that of the \
                 curves, for the worst phases"
                    .into(),
            );
        } else if read.len() > 1 {
            notes.push(
                "cable and loops are listed each by itself; two of the same size can add up to 6 dB"
                    .into(),
            );
        }
        if !has {
            settled = read.iter().map(|l| l.signal.clone()).collect();
        }
        notes.push(format!(
            "limits: {}{}",
            limits.label(),
            match shift == 0.0 {
                true => String::new(),
                false => format!(", moved by {shift:+.1} dB to {distance} m"),
            }
        ));
        let (long, step) = needs(limits, top, period);
        Ok(vec![Setup {
            cards,
            // loops alone need nothing in the circuit, and the cable brought its own plane
            split: has,
            split_return: has,
            length: k.number("length")?.unwrap_or(long),
            max_step: Some(step),
            reader: Reader::Own(Arc::new(Scan {
                lines: read,
                pair: None,
                settled,
                period,
                every: None,
                limits,
                shift,
                unit: limits.unit(),
                top,
                curves,
                rows: k.rows()?,
                ranges: !c.plan.variants.is_empty(),
            })),
            notes,
            ..Setup::default()
        }])
    }
}
