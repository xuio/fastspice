//! Disturbance power of a cable, 30 to 300 MHz, as the absorbing clamp reads it: the cable is a
//! line over the ground plane whose far end is matched, and the power is that of its common-mode
//! current.

use std::sync::Arc;

use fs_emi::limits::With;
use fs_libm::{log, sqrt};

use super::cable::Cable;
use super::emission::{Keys, ammeters, earth, lines, return_is_plane};
use super::scan::{Line, Scan, bands, needs};
use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::REF;
use crate::emcnet::cm;

pub struct Power;

const STANDARD: &str = "CISPR 16-2-2";

static INFO: Info = Info {
    name: "disturbance-power",
    group: Group::Emission,
    verdict: Verdict::Coupling,
    unit: "",
    standard: STANDARD,
    summary: "power on a cable in the absorbing clamp, 30 to 300 MHz, against 'limits'",
    keys: &["limits", "period", "length", "to", "rows", "earth"],
};

/// Wave impedance of a wire of radius `a`, `h` above a plane: 60 acosh(h / a).
pub fn impedance(h: f64, a: f64) -> f64 {
    let x = h / a;
    60.0 * log(x + sqrt(x * x - 1.0))
}

impl TestType for Power {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let k = Keys(c);
        let limits = k.table(With::Clamp)?;
        if return_is_plane(c) && !c.port.alone() {
            return Err(Refuse::Plan(
                "the board is tied to the ground plane (plane = \"direct\"), so its cable has no \
                 common mode; give plane = { C = \"20p\" }"
                    .into(),
            ));
        }
        let cable = Cable::of(c.port)?.ok_or_else(|| {
            Refuse::Plan(format!(
                "[port.{}] cable is missing: {{ height = 0.8, radius = 1e-3 }} (m), the whole cable \
                 as it runs through the clamp",
                c.port.name
            ))
        })?;
        let period = k.period()?;
        let top = k.number("to")?.unwrap_or(f64::INFINITY);
        if bands(limits, top).is_empty() {
            return Err(Refuse::Plan(
                "to: there is no limit up to this frequency".into(),
            ));
        }
        let ohm = impedance(cable.height, cable.radius);
        let (mut cards, mut notes) = (Vec::new(), Vec::new());
        let all = lines(c);
        let (mut nodes, settled) = ammeters(&all, &mut cards);
        nodes.extend(all.iter().map(|l| l.1.clone()));
        nodes.extend([REF.to_string(), "emc_rx1".to_string()]);
        let net = cm::resistor(all.len(), ohm, STANDARD, &[]);
        place(&net, "cable", &nodes, "", &mut cards, &mut notes);
        earth(c, &k, &mut cards)?;
        notes.push(format!(
            "the cable is a line of {ohm:.0} ohm over the ground plane, matched by the clamp; the \
             standing wave between board and clamp is not in the reading, so length, drop and end of \
             the cable do not count"
        ));
        cable.note(&mut notes);
        let (long, step) = needs(limits, top, period);
        notes.push(format!("limits: {}", limits.label()));
        Ok(vec![Setup {
            cards,
            split: true,
            split_return: true,
            plane: true,
            length: k.number("length")?.unwrap_or(long),
            max_step: Some(step),
            reader: Reader::Own(Arc::new(Scan {
                // V^2 / Z in pW is the square of V / sqrt(Z) in 1e-6
                lines: vec![Line::new(
                    "cable",
                    format!("V(emc_rx1,{REF})/{:?}", sqrt(ohm)),
                )],
                pair: None,
                settled,
                period,
                every: None,
                limits,
                shift: 0.0,
                unit: limits.unit(),
                top,
                curves: 0,
                rows: k.rows()?,
                ranges: !c.plan.variants.is_empty(),
            })),
            notes,
            ..Setup::default()
        }])
    }
}

#[cfg(test)]
#[test]
fn a_wire_over_a_plane() {
    // 60 ln(2 h / a) for a thin wire
    assert!((impedance(0.8, 1e-3) - 60.0 * log(1600.0)).abs() < 1e-3);
}
