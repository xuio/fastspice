//! Electrical fast transients (burst) against the ground plane: on supply ports every wire and the
//! return together through the coupling network `burst_cdn_N` of [`crate::emcnet`], on signal
//! ports the whole cable through the capacitive clamp `burst_clamp_N`.
//!
//! One burst per run: the pause between bursts is not simulated.

use fs_emi::analyze::eng_fmt;
use fs_emi::standards::iec61000_4_4 as std4;

use super::keys::{Keys, driven, far_ends, lines, sides, tie_cards, watched};
use super::{Ctx, Group, Info, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::REF;
use crate::emc::plan::{Plane, Port, Test};
use crate::emcnet::couple;
use crate::pulses::{EFT_PULSES, generators};

pub struct Burst;

static INFO: Info = Info {
    name: "burst",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std4::STANDARD,
    summary: "fast transients 5/50 ns: supply port, all wires together through 33 nF; signal \
              port, the capacitive clamp on the cable",
    keys: &["rate", "pulses", "far", "clamp_C"],
};

const RATES: [f64; 2] = [5e3, 100e3];

/// Pulses per second in the burst of the test `t`.
pub fn rate(t: &Test) -> Result<f64, Refuse> {
    let r = Keys(t).num("rate", |r| RATES.contains(&r), "\"5k\" or \"100k\"")?;
    Ok(r.unwrap_or(100e3))
}

/// What the test `t` has and a standard with bursts of `asks` pulses per second (`None`: either) wants
/// besides, if `t` is narrower.
pub fn narrower(t: &Test, asks: Option<f64>) -> Option<(String, String)> {
    // a wrong value is said where the test is made
    let has = rate(t).ok()?;
    let n = Keys(t).num("pulses", |_| true, "").ok()?;
    if let Some(asks) = asks.filter(|a| *a != has) {
        return Some((eng_fmt(has, "Hz"), eng_fmt(asks, "Hz")));
    }
    let all = EFT_PULSES as f64;
    n.filter(|n| *n < all)
        .map(|n| (format!("{n} pulses"), format!("{all}")))
}

impl TestType for Burst {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn levels(&self, port: &Port) -> &'static [(u64, f64)] {
        match port.kind.as_str() {
            "supply" => std4::SUPPLY_LEVELS,
            _ => std4::SIGNAL_LEVELS,
        }
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let keys = Keys(c.test);
        let rate = rate(c.test)?;
        let whole = |n: f64| n >= 1.0 && n <= EFT_PULSES as f64 && n.fract() == 0.0;
        let need = format!("a whole number from 1 to {EFT_PULSES}");
        let n = keys.num("pulses", whole, &need)?;
        let n = n.unwrap_or(EFT_PULSES as f64) as usize;
        let supply = c.port.kind == "supply";
        let (mut cards, mut notes) = (Vec::new(), Vec::new());
        // the clamp is around the whole cable, whatever its wires lie on
        let all = match supply {
            true => driven(c, lines(c, false), &mut cards, &mut notes)?,
            false => lines(c, false),
        };
        // the clamp has no calibration at the board: 50 ohm into 50 ohm is that of the network
        let (all, arrives) = match supply {
            true => {
                let (l, a) = watched(all, (1.0, 50.0), false, &mut cards);
                (l, Some(a))
            }
            false => (all, None),
        };
        let hot = || "emc_hot".to_string();
        let source = generators::burst("gen_burst", Some(rate), n);
        place(
            &source,
            "gen",
            &[hot(), REF.into()],
            "level={emc_level*emc_sign} t0={emc_t0}",
            &mut cards,
            &mut notes,
        );
        let mut nodes = sides(&all);
        nodes.extend([REF.into(), hot()]);
        if supply {
            let net = couple::burst_cdn(all.len());
            place(&net, "cdn", &nodes, "", &mut cards, &mut notes);
        } else {
            clamp(c, &nodes, &mut cards, &mut notes)?;
        }
        notes.push("one burst, the pause between bursts is not simulated".into());
        if n < EFT_PULSES {
            notes.push(format!(
                "only {n} of the {EFT_PULSES} pulses of a burst, as the plan asks"
            ));
        }
        Ok(vec![Setup {
            name: format!("{} kHz", rate / 1e3),
            cards,
            split: true,
            split_return: true,
            plane: true,
            length: source.duration(),
            fine_step: source.fine_step(),
            signs: vec![1.0, -1.0],
            notes,
            arrives,
            ..Setup::default()
        }])
    }
}

/// The clamp around the whole cable. It keeps nothing away from the other device, so what ties
/// that to the ground plane decides how much of the pulse the board gets.
fn clamp(
    c: &Ctx<'_>,
    nodes: &[String],
    cards: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<(), Refuse> {
    let keys = Keys(c.test);
    let far = keys.tie("far")?.ok_or(Refuse::Plan(
        "far is missing: what ties the device at the other end of the cable to the ground plane, \
         { C = \"100p\" } or \"direct\" (burst on a signal port, through the clamp)"
            .into(),
    ))?;
    let ends = far_ends(c);
    // one device with one capacitance, whatever the number of wires that end in it
    let far = match far {
        Plane::C(v) => Plane::C(v / ends.len() as f64),
        direct => direct,
    };
    for (i, n) in ends.iter().enumerate() {
        let name = if i == 0 {
            "far".into()
        } else {
            format!("far{i}")
        };
        tie_cards(n, &name, far, cards);
    }
    let mut net = couple::burst_clamp(c.port.lines().count());
    let mut args = String::new();
    if let Some(v) = keys.num("clamp_C", |v| v > 0.0, "a capacitance above 0")? {
        args = format!("cc={v:e}");
        net.unconfirmed = &[];
    } else {
        notes.push(
            "the result holds for 100 pF between clamp and cable; clamp_C = \"200p\" sets that of \
             your cable"
                .into(),
        );
    }
    place(&net, "clamp", nodes, &args, cards, notes);
    // from the dimensions of the plate, which the standard gives
    notes.push(
        "the pulse on the plate of the clamp rises in 4.3 ns at the board's end and in 6.9 ns at the \
         far end into 50 ohm, where the check of the standard allows 6.5 ns"
            .into(),
    );
    notes.push(
        "the pulse also reaches the other device; the cable between clamp and board has no length"
            .into(),
    );
    Ok(())
}
