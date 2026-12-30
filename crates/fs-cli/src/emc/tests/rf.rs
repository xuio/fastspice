//! Conducted RF (IEC 61000-4-6): a tone from 150 kHz to 80 MHz with 80 % AM, common mode on the
//! cable of a port, through a coupling / decoupling network or a clamp ([`crate::emcnet`]).
//! How a tone is computed and judged: [`crate::emc::tone`].

use super::keys::{Keys, Line, driven, far_ends, lines, on_plane, sides, watched};
use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict, place};
use crate::emc::deck::{REF, RET, outer};
use crate::emc::plan::{Plane, Port, Test};
use crate::emc::tone::{AM_FREQ, AM_LOWEST, Tone, Way, frequencies, on_clock};
use crate::emcnet;
use crate::study_file::Data;
use fs_emi::analyze::eng_fmt;
use fs_emi::standards::iec61000_4_6 as std6;

pub struct ConductedRf;

/// The choke and the capacitors of a CDN settle within this time (s): 560 uH, and 47 nF against
/// some 100 ohm to 1 kohm.
const NETWORK: f64 = 1e-3;

static INFO: Info = Info {
    name: "conducted-rf",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std6::STANDARD,
    summary: "RF on a cable, 150 kHz to 80 MHz with 80 % AM, by a CDN or a clamp; the level is the \
              generator's open-circuit voltage",
    keys: &[
        "freq",
        "clock",
        "method",
        "budget",
        "modulation",
        "dwell",
        "coupling",
        "other",
    ],
};

/// The key `k`: one of `words`.
fn word<'a>(k: &Keys<'_>, key: &str, words: &[&'a str]) -> Result<Option<&'a str>, Refuse> {
    let need = || Refuse::Plan(format!("{key}: need \"{}\"", words.join("\" or \"")));
    match k.texts(key).map_err(|_| need())?.as_deref() {
        None => Ok(None),
        Some([w]) => (words.iter().find(|x| *x == w).copied().map(Some)).ok_or_else(need),
        Some(_) => Err(need()),
    }
}

/// What makes the tone of a kind of test.
pub struct Base<'a> {
    /// From, to, step: the frequencies when the plan names none.
    pub range: (f64, f64, f64),
    /// 80 % AM unless the plan says no.
    pub am: bool,
    /// An expression of `emc_level` and `emc_freq`, V peak.
    pub amplitude: &'a str,
    /// The share of `amplitude` over frequency: [`Tone::share`].
    pub profile: &'static [(f64, f64)],
    pub nodes: [&'a str; 2],
    /// The time the coupling network needs to settle, s.
    pub network: f64,
}

/// The frequencies of a test with a tone, and the tone.
pub fn tone(
    c: &Ctx<'_>,
    base: Base<'_>,
    notes: &mut Vec<String>,
) -> Result<(Vec<f64>, Tone), Refuse> {
    if let Some(p) = (c.plan.pass_of(c.test).iter()).find(|p| p.limits.after.is_some()) {
        return Err(Refuse::NotYet(format!(
            "[pass.{}] after: the tone is there all the time, so there is no time after it; name \
             the criteria of this test in pass = [...]",
            p.name
        )));
    }
    let k = Keys(c.test);
    let mut freqs = frequencies(k.get("freq"), base.range).map_err(Refuse::Plan)?;
    // the mains is a clock too
    let above = |v: f64| v > 0.0;
    let clock = (k.num("clock", above, "the board's own frequency, \"500k\"")?).or(c.port.mains);
    if let Some(f) = clock {
        freqs.iter_mut().for_each(|x| *x = on_clock(*x, f));
        freqs.dedup();
        notes.push(format!(
            "the frequencies are moved to quarters, eighths or sixteenths of the board's clock of \
             {}, so that both have a common period",
            fs_emi::analyze::eng_fmt(f, "Hz")
        ));
    }
    let am = match word(&k, "modulation", &["am", "none"])? {
        Some(w) => w == "am",
        None => base.am,
    };
    let slow = |f: f64| freqs.iter().any(|x| *x <= f);
    if am && slow(AM_FREQ) {
        return Err(Refuse::Plan(format!(
            "modulation = \"am\" of 1 kHz needs tones above 1 kHz; the lowest is {}",
            fs_emi::analyze::eng_fmt(freqs[0], "Hz")
        )));
    }
    if am && slow(AM_LOWEST) {
        notes.push(format!(
            "up to {} the modulation is not checked by a run of its own: the side lines of two \
             harmonics fall on each other there",
            fs_emi::analyze::eng_fmt(AM_LOWEST, "Hz")
        ));
    }
    if am {
        notes.push(
            "80 % AM of 1 kHz: judged with the amplitude held at its peak, 1.8 times the level; on \
             the safe side when the board smooths 1 kHz"
                .into(),
        );
    }
    let dwell = match k.num("dwell", above, "a time above 0")? {
        Some(t) => t,
        None => {
            // the standards of the tones with modulation have it
            if !base.am {
                notes.push(format!(
                    "each frequency stays for {} s: our own choice, dwell = \"1\" changes it",
                    std6::DWELL
                ));
            }
            std6::DWELL
        }
    };
    let want = word(&k, "method", &["hb", "tran"])?;
    let budget = k.num("budget", |v| v >= 1.0, "a factor from 1 on")?;
    if budget.is_some() && c.test.tail.is_some() {
        return Err(Refuse::Plan(
            "give budget (so many times the usual length of a run) or tail (its longest time)"
                .into(),
        ));
    }
    let budget = budget.unwrap_or(1.0);
    let tone = Tone {
        amplitude: base.amplitude.into(),
        profile: base.profile,
        nodes: base.nodes.map(String::from),
        am,
        want: want.map(|w| if w == "hb" { Way::Hb } else { Way::Steady }),
        longest: c.test.tail,
        budget,
        network: base.network,
        dwell,
        all: k.get("freq").is_none(),
        clock,
    };
    Ok((freqs, tone))
}

/// The cable of one other port ends in 150 ohm: the way back of the current besides the board's
/// capacitance. The others are left open. The capacitor `cap` keeps what the port carries away
/// from the 150 ohm; without it they are a load.
pub fn other(
    c: &Ctx<'_>,
    first: bool,
    cap: Option<f64>,
    cards: &mut Vec<String>,
    notes: &mut Vec<String>,
) -> Result<(), Refuse> {
    let rest: Vec<&Port> = (c.plan.ports.iter())
        .filter(|p| p.name != c.port.name)
        .collect();
    let names: Vec<&str> = (rest.iter().map(|p| p.name.as_str()))
        .chain(["none"])
        .collect();
    let port = match word(&Keys(c.test), "other", &names)? {
        Some(w) => rest.iter().find(|p| p.name == w),
        None if first => rest.first(),
        None => None,
    };
    if let Some(p) = port {
        // a cable given as one line has no return
        let end = if p.alone() { &p.wires[0] } else { &p.ret };
        let z = std6::CABLE_Z;
        let text = match cap {
            Some(cap) => {
                cards.push(format!("Remc_other {end} emc_other {z}"));
                cards.push(format!("Cemc_other emc_other {REF} {cap:e}"));
                // a ground that nothing else holds
                cards.push(format!("Remc_otherdc {end} {REF} 1g"));
                format!("150 ohm and {}", crate::emc::report::eng(cap, "F"))
            }
            None => {
                cards.push(format!("Remc_other {end} {REF} {z}"));
                "150 ohm".into()
            }
        };
        notes.push(format!(
            "the cable at port {} ends in {text} from {end} to the ground plane",
            p.name
        ));
    }
    let open: Vec<&str> = (rest.iter().map(|p| p.name.as_str()))
        .filter(|n| port.is_none_or(|p| p.name != *n))
        .collect();
    if !open.is_empty() {
        notes.push(format!(
            "no current leaves through the cables at {}: they are left open",
            open.join(", ")
        ));
    }
    match c.plan.plane {
        Some(Plane::Direct) => {}
        Some(Plane::Deck) if port.is_none() => notes.push(
            "the current comes back only through what the deck has between the board and node 0"
                .into(),
        ),
        _ if port.is_none() => {
            notes.push("the current comes back only through the capacitance of the board".into());
        }
        _ => {}
    }
    Ok(())
}

/// The coupling / decoupling network of a port and the order of its lines: the return first
/// (screen), last (one line of many), or not in the cable (balanced pairs).
fn cdn(port: &Port) -> Result<(&'static emcnet::Net, Vec<String>, Vec<String>), Refuse> {
    let wires = port.wires.len();
    // the wires and their return, if there is one
    let own = port.lines().count();
    let lines = |n: &emcnet::Net| n.pins.iter().filter(|p| p.starts_with("eut")).count();
    let pairs = |n: &emcnet::Net| n.name.starts_with("cdn_t");
    let fits = |n: &emcnet::Net| lines(n) == if pairs(n) { wires } else { own };
    let all = || {
        emcnet::catalog()
            .iter()
            .filter(|n| n.name.starts_with("cdn_"))
    };
    let name = match port.keys.0.iter().find(|e| e.key == "cdn") {
        Some(e) => match &e.value.data {
            Data::Text(s) => s.trim().to_string(),
            _ => {
                return Err(Refuse::Plan(
                    "[port] cdn: need the name of a network".into(),
                ));
            }
        },
        None if port.kind == "supply" && wires <= 2 => format!("cdn_m{own}"),
        None => {
            let l: Vec<String> = (all().filter(|n| fits(n)))
                .map(|n| {
                    format!(
                        "{} ({})",
                        n.name,
                        n.summary.rsplit(" for ").next().unwrap_or("")
                    )
                })
                .collect();
            let l = match l.is_empty() {
                true => format!("there is none for {own} lines"),
                false => l.join("; "),
            };
            return Err(Refuse::NotYet(format!(
                "[port.{}] cdn is missing: which network its cable has: {l}. Or use coupling = \
                 \"em-clamp\"",
                port.name
            )));
        }
    };
    let net = (all().find(|n| n.name == name)).ok_or_else(|| {
        let l: Vec<&str> = all().map(|n| n.name).collect();
        Refuse::Plan(format!(
            "[port] cdn: there is no {name}; there are {}",
            l.join(", ")
        ))
    })?;
    if !fits(net) {
        return Err(Refuse::Plan(format!(
            "[port.{}] cdn = \"{name}\" has {} lines, the port has {wires} wires{}",
            port.name,
            lines(net),
            if pairs(net) || port.alone() {
                ""
            } else {
                " and the return"
            }
        )));
    }
    let far: Vec<String> = port.wires.iter().map(|w| outer(w)).collect();
    let (near, ret) = (port.wires.clone(), (port.ret.clone(), RET.to_string()));
    Ok(match name.as_bytes().get(4) {
        _ if port.alone() => (net, near, far),
        Some(b't') => (net, near, far),
        Some(b's') => (
            net,
            [vec![ret.0], near].concat(),
            [vec![ret.1], far].concat(),
        ),
        _ => (
            net,
            [near, vec![ret.0]].concat(),
            [far, vec![ret.1]].concat(),
        ),
    })
}

/// What the test `t` has and the standard wants besides, if `t` is narrower.
pub fn narrower(t: &Test) -> Option<(String, String)> {
    let hz = |f: f64| eng_fmt(f, "Hz");
    let (from, to, step) = std6::RANGE;
    // a wrong value is said where the test is made
    let f = frequencies(Keys(t).get("freq"), std6::RANGE).ok()?;
    let (a, b) = (f[0], f[f.len() - 1]);
    let widest = (f.windows(2)).fold(0.0, |w, f| fs_spec::fmax(w, f[1] / f[0] - 1.0));
    // the frequencies have six digits
    if a > from * 1.0001 || b < to * 0.9999 || widest > step * 1.01 {
        let has = match f.len() {
            1 => hz(a),
            _ => format!(
                "{} to {} in steps up to {} %",
                hz(a),
                hz(b),
                (1e4 * widest).round() / 100.0
            ),
        };
        return Some((
            has,
            format!("{} to {} in {} %", hz(from), hz(to), 100.0 * step),
        ));
    }
    let am = word(&Keys(t), "modulation", &["am", "none"]).ok()?;
    (am == Some("none")).then(|| ("no modulation".into(), "80 % AM".into()))
}

impl TestType for ConductedRf {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std6::LEVELS
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let (mut cards, mut notes) = (Vec::new(), Vec::new());
        let coupling = word(
            &Keys(c.test),
            "coupling",
            &["cdn", "em-clamp", "current-clamp"],
        )?;
        let port = c.port;
        let clamp = |stem: &str| {
            let n = port.lines().count();
            emcnet::find(&format!("{stem}_{n}")).ok_or(Refuse::NotYet(format!(
                "there is no clamp for {n} lines (wires and return)"
            )))
        };
        // the outside parts of a cable given as one line are its end already
        let ends = !port.alone() || port.outside.as_ref().is_none_or(Vec::is_empty);
        let other_end = |text: &str| match ends {
            true => text.to_string(),
            false => "the parts outside are the end of the cable".into(),
        };
        // the first one has no number
        let count = |i: usize| if i == 0 { String::new() } else { i.to_string() };
        let (name, net, near, far) = match coupling.unwrap_or("cdn") {
            "cdn" => {
                let (mut net, mut near, mut far) = cdn(port)?;
                let kind = net.name.trim_start_matches("cdn_");
                if kind.starts_with('s') && on_plane(c, &near[0]) {
                    return Err(Refuse::Plan(format!(
                        "[port.{}] cdn = \"{}\": the screen {} is the ground plane itself, so the \
                         voltage of the test would be shorted",
                        port.name, net.name, near[0]
                    )));
                }
                if kind.starts_with(['m', 'a']) {
                    let all = (near.iter().cloned().zip(far.iter().cloned()))
                        .map(|(board, far)| Line { board, far });
                    let left = driven(c, all.collect(), &mut cards, &mut notes)?;
                    if left.len() < near.len() {
                        // a network for fewer wires has the same 150 ohm
                        net = emcnet::find(&format!("cdn_m{}", left.len()))
                            .ok_or(Refuse::NotYet(format!("there is no cdn_m{}", left.len())))?;
                        (near, far) = left.into_iter().map(|l| (l.board, l.far)).unzip();
                    }
                }
                // the network's choke keeps the RF from it, and nothing floats: a coupling
                // capacitor against 1 Gohm would take a minute to settle
                for (i, n) in far_ends(c).iter().enumerate().filter(|_| ends) {
                    cards.push(format!("Vemc_ae{} {n} {REF} 0", count(i)));
                }
                notes.push(other_end("the other device stands on the ground plane"));
                ("", net, near, far)
            }
            w => {
                let net = clamp(if w == "em-clamp" { "emclamp" } else { "iclamp" })?;
                let all = lines(c, false);
                let near = all.iter().map(|l| l.board.clone()).collect();
                let far = all.into_iter().map(|l| l.far).collect();
                // the 150 ohm are those of the whole cable: N times as many at each of N wires
                let tips = far_ends(c);
                let z = std6::CABLE_Z * tips.len() as f64;
                for (i, n) in tips.iter().enumerate().filter(|_| ends) {
                    cards.push(format!("Remc_ae{} {n} {REF} {z}", count(i)));
                }
                notes.push(format!(
                    "ideal clamp close to the board, {}: the real coupling of a clamp and the \
                     length of the cable are not included",
                    other_end("the other device ends in 150 ohm")
                ));
                (w, net, near, far)
            }
        };
        let all = (near.into_iter().zip(far)).map(|(board, far)| Line { board, far });
        // calibrated with 150 ohm at the board: half the voltage behind 150 ohm, in rms
        let peak = 2.0 * std::f64::consts::SQRT_2;
        let z = std6::CABLE_Z;
        let (all, arrives) = watched(all.collect(), (peak, z), false, &mut cards);
        let nodes = [sides(&all), vec![REF.into(), "emc_hot".into()]].concat();
        place(net, "rf", &nodes, "", &mut cards, &mut notes);
        other(c, true, Some(emcnet::CDN_C), &mut cards, &mut notes)?;
        let base = Base {
            range: std6::RANGE,
            am: true,
            amplitude: "emc_level*sqrt(2)",
            profile: &[],
            nodes: ["emc_hot", REF],
            network: NETWORK,
        };
        let (freqs, tone) = tone(c, base, &mut notes)?;
        Ok(vec![Setup {
            name: name.into(),
            cards,
            split: true,
            split_return: true,
            plane: true,
            freqs,
            reader: Reader::Tone(tone),
            notes,
            arrives: Some(arrives),
            ..Setup::default()
        }])
    }
}
