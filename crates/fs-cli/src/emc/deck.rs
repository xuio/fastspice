//! The deck of a test: the user's deck with the outside parts behind the test network, the plane,
//! the disturbance and a `.tran` of its own ([`fs_front::typed::rewire`]).
//!
//! Names we add begin with `emc_` after the letter of the part; a deck that has such names itself
//! is refused.

use std::path::Path;

use fs_front::FrontOptions;
use fs_front::typed::rewire::{Part, Rewire, Top, rewire};
use fs_ir::{Circuit, InstKind, UnknownKind, Value};

use super::plan::{Plan, Plane, Port, Test, Variant};
use super::tests::{Reader, Setup};
use super::tone::Way;
use crate::study_file::number_text;

/// The ground plane of the test.
pub const REF: &str = "emc_ref";

/// The outer side of the return, when it passes the network.
pub const RET: &str = "emc_ret";

/// The board is watched after a disturbance for so many times `after` or `outside_for` at least.
const WATCH: f64 = 1.25;

/// The outer side of a wire.
pub fn outer(wire: &str) -> String {
    format!("{wire}_emc")
}

/// Runs of a board that does not rest go on: [`Made::grows`] gets so many times longer ...
const LONGER: f64 = 4.0;
/// ... and that so many times.
pub const LONGEST: u8 = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub text: Vec<u8>,
    /// Start of the disturbance for every phase of the set-up (one without phases).
    pub starts: Vec<f64>,
    /// The same for every phase of each of [`Setup::turns`].
    pub turns: Vec<Vec<f64>>,
    pub stop: f64,
    /// How long after the end of the disturbance the board is watched. Every phase has this same
    /// time: the run goes on to the end of the last one.
    pub tail: f64,
    /// What is longer in a longer run: `tail`, and with it the time of a disturbance that lasts.
    pub grows: f64,
    /// The part of `tail` that the plan asks for, without what the criteria need.
    pub asked: f64,
}

/// `emc_more` of a run that was made longer `long` times. `grows`: [`Made::grows`].
pub fn more(grows: f64, long: u8) -> f64 {
    grows * (fs_libm::pow(LONGER, f64::from(long)) - 1.0)
}

pub(super) fn same(a: &str, b: &str) -> bool {
    let ground = |n: &str| n == "0" || n.eq_ignore_ascii_case("gnd");
    a.eq_ignore_ascii_case(b) || (ground(a) && ground(b))
}

/// The deck can be used at all.
pub fn check_deck(top: &Top) -> Result<(), String> {
    if top.step {
        return Err(
            "the deck has .step (or a .temp list): every test would run once per point. Take the \
             card out and write the values in [condition]"
                .into(),
        );
    }
    let ours = |n: &str| n.starts_with("emc_") || n.ends_with("_emc");
    let part = |n: &str| n.get(1..).is_some_and(|n| n.starts_with("emc_"));
    let hit = (top.parts.iter())
        .find(|p| part(&p.name) || p.nodes.iter().any(|n| ours(n)))
        .map(|p| p.name.clone())
        .or_else(|| top.params.iter().find(|n| ours(n)).cloned());
    match hit {
        Some(n) => Err(format!(
            "{n}: names with emc_ are those of the test networks; rename it in the deck"
        )),
        None => Ok(()),
    }
}

/// The node of the board's ground is in the deck.
pub fn check_ground(top: &Top, ground: &str) -> Result<(), String> {
    match same(ground, "0")
        || top
            .parts
            .iter()
            .any(|p| p.nodes.iter().any(|x| same(x, ground)))
    {
        true => Ok(()),
        false => Err(format!(
            "[board] ground: the deck has no node {ground} at the top level"
        )),
    }
}

/// The names of a port are in the deck.
pub fn check_port(top: &Top, port: &Port, plane: Option<Plane>) -> Result<(), String> {
    let word = |p: &Part| p.nodes.iter().any(|x| x.eq_ignore_ascii_case("plane"));
    if port.alone() && plane != Some(Plane::Deck) && top.parts.iter().any(word) {
        return Err(
            "return = \"plane\" means the ground plane of the test, and the deck has a node of that \
             name: rename the node"
                .into(),
        );
    }
    for n in port.lines() {
        if !same(n, "0") && !top.parts.iter().any(|p| p.nodes.iter().any(|x| same(x, n))) {
            return Err(format!("the deck has no node {n} at the top level"));
        }
    }
    if port.wires.iter().any(|w| same(w, "0")) {
        if plane.is_some_and(Plane::is_node_0) {
            return Err("a wire cannot be node 0: that is the ground plane here".into());
        }
        // the ground of the board as the one line of a cable
        if !port.alone() {
            return Err("a wire cannot be node 0; name it as return".into());
        }
    }
    for o in port.outside.iter().flatten() {
        if !top.parts.iter().any(|p| p.name.eq_ignore_ascii_case(o)) {
            return Err(format!(
                "outside: the deck has no part {o} at the top level"
            ));
        }
    }
    Ok(())
}

/// What the tests do not take over from the deck, in words.
pub fn notices(top: &Top) -> Vec<String> {
    let rest = top.tran.as_deref().unwrap_or("").to_lowercase();
    if !rest.split_whitespace().any(|w| w == "steady") {
        return Vec::new();
    }
    vec![
        "the .tran of the deck has steady, which a test does not use: every run lasts the whole \
         settle time (default: the stop time of that .tran), then the disturbance and the time \
         after it"
            .into(),
    ]
}

/// Time before the disturbance.
pub fn settle(plan: &Plan, top: &Top) -> Result<f64, String> {
    if let Some(s) = plan.settle {
        return Ok(s);
    }
    let rest = top.tran.as_deref().unwrap_or("");
    let stop = match tran_numbers(rest)[..] {
        [] => None,
        [stop] => stop,
        [_, stop, ..] => stop,
    };
    stop.filter(|s| *s > 0.0).ok_or_else(|| {
        "settle = \"5m\" is missing: the time the board needs before the disturbance (the stop time \
         of the deck's .tran counts when it is a plain number)"
            .into()
    })
}

/// The numbers at the start of a `.tran` card; `None`: not a plain number.
fn tran_numbers(rest: &str) -> Vec<Option<f64>> {
    (rest.split_whitespace())
        .take_while(|w| w.starts_with(|c: char| c.is_ascii_digit() || "+-.{".contains(c)))
        .map(number_text)
        .collect()
}

/// Node 0 is the ground plane and belongs to both sides: in a deck that has the plane, and at a port
/// whose only way back is the plane.
fn both_sides(port: &Port, plane: Option<Plane>) -> bool {
    plane == Some(Plane::Deck) || (port.alone() && plane.is_some_and(Plane::is_node_0))
}

/// The parts `outside` meet the board at the port and nowhere else: a part in between that the
/// plan forgot would lead past the test network.
fn across(
    top: &Top,
    port: &Port,
    plane: Option<Plane>,
    outside: &[String],
    gone: &[String],
) -> Result<(), String> {
    let of = |l: &[String], n: &str| l.iter().any(|o| o.eq_ignore_ascii_case(n));
    let at_port =
        |n: &str| port.lines().any(|w| same(w, n)) || (both_sides(port, plane) && same(n, "0"));
    let (out, rest): (Vec<_>, Vec<_>) = (top.parts.iter())
        .filter(|p| !of(gone, &p.name))
        .partition(|p| of(outside, &p.name));
    for p in out {
        for n in p.nodes.iter().filter(|n| !at_port(n)) {
            if let Some(b) = rest.iter().find(|b| b.nodes.iter().any(|x| same(x, n))) {
                return Err(format!(
                    "[port.{}] outside: {} is outside, but its node {n} also belongs to {}: name \
                     that part too, or make {n} a wire of the port",
                    port.name, p.name, b.name
                ));
            }
        }
    }
    Ok(())
}

/// The parts of `outside` that hang on a wire of the port only through others of them, such as the
/// source behind its resistor. They stay where they are when the return is not split. One that
/// is nowhere near the port is not among them.
fn behind(top: &Top, port: &Port, plane: Option<Plane>, outside: &[String]) -> Vec<String> {
    let of = |n: &str| outside.iter().any(|o| o.eq_ignore_ascii_case(n));
    let all: Vec<_> = top.parts.iter().filter(|p| of(&p.name)).collect();
    let mut reached: Vec<&String> = port.wires.iter().collect();
    let mut near = vec![false; all.len()];
    let touches =
        |i: usize, l: &[&String]| all[i].nodes.iter().any(|n| l.iter().any(|x| same(x, n)));
    let first: Vec<bool> = (0..all.len()).map(|i| touches(i, &reached)).collect();
    // through a node of their own, not through the return
    while let Some(i) = (0..all.len()).find(|&i| !near[i] && touches(i, &reached)) {
        near[i] = true;
        let common = |n: &str| same(n, &port.ret) || (both_sides(port, plane) && same(n, "0"));
        reached.extend(all[i].nodes.iter().filter(|n| !common(n)));
    }
    (0..all.len())
        .filter(|&i| near[i] && !first[i])
        .map(|i| all[i].name.clone())
        .collect()
}

/// A resistor up to this value (ohm) is a wire.
const WIRE: f64 = 1e-3;

/// The voltage between its first two terminals is given, not a result.
pub fn ideal(k: InstKind) -> bool {
    use InstKind as K;
    matches!(k, K::Vsource | K::Vcvs | K::Ccvs | K::BehavioralV)
}

/// A line of `into` that ideal sources of the board tie to one of `ends`, and those sources: nothing that
/// comes from outside can move it. `gone`: parts that are outside; ours do not count either.
pub fn tied(
    c: &Circuit,
    into: &[String],
    ends: &[&str],
    gone: &[String],
) -> Option<(String, Vec<String>)> {
    let node = |id: u32| match c.unknowns.get(id as usize) {
        Some(u) if u.kind != UnknownKind::Ground => &*u.name,
        _ => "0",
    };
    let paths: Vec<(&str, &str, &str)> = (c.instances.iter())
        .filter(|x| {
            let part = x.name.split('.').next().unwrap_or("");
            let ours = part.get(1..).is_some_and(|n| n.starts_with("emc_"));
            !ours && !gone.iter().any(|g| g.eq_ignore_ascii_case(part))
        })
        .filter(|x| match x.kind {
            k if ideal(k) => true,
            InstKind::Resistor => (x.params.iter())
                .find(|p| &*p.key == "value")
                .is_some_and(|p| matches!(p.value, Value::Num(r) if r.abs() <= WIRE)),
            _ => false,
        })
        .filter_map(|x| match x.terminals[..] {
            [a, b, ..] => Some((&*x.name, node(a), node(b))),
            _ => None,
        })
        .collect();
    for w in into.iter().filter(|w| !ends.iter().any(|e| same(e, w))) {
        // each node with the part that leads to it and the node before
        let mut seen: Vec<(&str, &str, usize)> = vec![(w.as_str(), "", 0)];
        let mut i = 0;
        while i < seen.len() {
            let at = seen[i].0;
            if ends.iter().any(|e| same(e, at)) {
                let mut names = Vec::new();
                while i > 0 {
                    names.push(seen[i].1.to_uppercase());
                    i = seen[i].2;
                }
                names.reverse();
                return Some((w.clone(), names));
            }
            for (name, a, b) in &paths {
                for (from, to) in [(a, b), (b, a)] {
                    if same(from, at) && !seen.iter().any(|s| same(s.0, to)) {
                        seen.push((to, name, i));
                    }
                }
            }
            i += 1;
        }
    }
    None
}

/// Why the disturbance of `setup` does not arrive at a line of the port, if so.
pub fn blocked(
    c: &Circuit,
    (port, plane): (&Port, Option<Plane>),
    setup: &Setup,
    gone: &[String],
) -> Option<String> {
    let all: Vec<String> = match setup.into.is_empty() {
        true => port.lines().cloned().collect(),
        false => setup.into.clone(),
    };
    // against the plane, or between the lines
    let (end, floating) = match (setup.plane, plane) {
        (true, Some(p)) if p.is_node_0() => ("0", false),
        (plane, _) => (port.ret.as_str(), plane),
    };
    // on a board that floats a second ground wire or a screen on the return carries the current of the
    // disturbance; a supply on a line is one that `outside` forgot
    let supply = |n: &String| {
        c.instances.iter().any(|x| {
            x.kind == InstKind::Vsource
                && x.name.eq_ignore_ascii_case(n)
                && (x.source.as_ref())
                    .is_some_and(|s| s.wave.is_some() || s.dc.unwrap_or(0.0) != 0.0)
        })
    };
    let (line, parts) = (all.iter())
        .filter_map(|l| tied(c, std::slice::from_ref(l), &[end], gone))
        .find(|t| !floating || t.1.iter().any(supply))?;
    // a return on the plane takes nothing and is named elsewhere
    if same(&line, &port.ret) {
        return None;
    }
    let (names, many) = (parts.join(" and "), parts.len() > 1);
    let why = if floating {
        let holds = if many { "hold" } else { "holds" };
        format!("{names} on the board {holds} that line against the return {end}")
    } else {
        let ties = if many { "tie" } else { "ties" };
        format!("{names} on the board {ties} it to {end} without a resistance")
    };
    Some(format!(
        "nothing of the disturbance arrives at {line}: {why}. If that is the supply or the device at the \
         other end of the cable, name it in outside of [port.{}]",
        port.name
    ))
}

/// The deck of `setup` of `test` at `port` for `variant`. `way`: of a tone, and whether the tone is
/// there from the start (a board that rests).
pub fn make(
    (plan, top): (&Plan, &Top),
    (port, test): (&Port, &Test),
    (setup, way): (&Setup, Option<(Way, bool)>),
    variant: Option<&Variant>,
    path: &Path,
    opts: &FrontOptions,
) -> Result<Made, String> {
    let quiet = settle(plan, top)?;
    let rests = way.is_some_and(|w| w.1);
    let starts: Vec<f64> = match (&setup.phases[..], port.mains) {
        ([], _) if rests => vec![0.0],
        ([], _) => vec![quiet],
        (_, None) => {
            return Err(format!(
                "[port.{}] mains = 50 is missing: phases count from the mains",
                port.name
            ));
        }
        (p, Some(f)) => {
            // whole periods first: a source SIN(0 ...) crosses 0 upwards at phase 0
            let whole = (quiet * f - 1e-9).ceil();
            p.iter().map(|d| (whole + d / 360.0) / f).collect()
        }
    };
    let turns: Vec<Vec<f64>> = (setup.turns.iter())
        .map(|t| t.starts(if rests { 0.0 } else { quiet }))
        .collect();
    // a board that is late has to use up what it is allowed, and to stay back
    let back = (plan.pass_of(test).iter())
        .map(|p| p.limits.after.unwrap_or(p.limits.outside_for))
        .fold(0.0, fs_spec::fmax);
    // a reader of its own has nothing to wait for after the time it asked for
    let rest = match setup.reader {
        Reader::Pass | Reader::Tone(_) => quiet,
        Reader::Own(_) => 0.0,
    };
    let asked = test.tail.unwrap_or(rest);
    let mut tail = fs_spec::fmax(asked, WATCH * back);
    if let (true, Some(f)) = (
        setup.lasts,
        setup.freqs.iter().copied().reduce(fs_spec::fmin),
    ) {
        // three periods are compared at least
        tail = fs_spec::fmax(tail, 3.0 / f - setup.length);
    }
    let last = (starts.iter().chain(turns.iter().flatten()).copied()).fold(0.0, fs_spec::fmax);
    let mut stop = last + setup.length + tail;

    // a board that does not rest gets more time
    let longer = matches!(setup.reader, Reader::Pass);
    let mut add = vec![
        ".param emc_level=0".to_string(),
        ".param emc_sign=1".to_string(),
        format!(".param emc_t0={:e}", starts[0]),
    ];
    if let Some(f) = setup.freqs.first() {
        add.push(format!(".param emc_freq={f:e}"));
    }
    // the plane and the capacitances to it belong to the board, whatever the generator stands on
    let brought = |c: &String| {
        let name = c.split_whitespace().next().unwrap_or("");
        name == "Vemc_plane" || name == "Cemc_plane"
    };
    let strays = !plan.strays.is_empty() && !setup.cards.iter().any(brought);
    if setup.plane || strays {
        match plan.plane {
            Some(Plane::Direct | Plane::Deck) => add.push(format!("Vemc_plane {REF} 0 0")),
            Some(Plane::C(c)) => {
                add.push(format!("Cemc_plane 0 {REF} {c:e}"));
                add.push(format!("Remc_plane 0 {REF} 1g"));
            }
            None if !setup.plane => {
                return Err(
                    "[board] plane is missing: strays are capacitances to the ground plane, and \
                     nothing says what ties the board to it, { C = \"20p\" } or \"direct\""
                        .into(),
                );
            }
            None => {
                return Err(
                    "[board] plane is missing: this test needs to know what ties the board to the \
                     ground plane, { C = \"20p\" } or \"direct\""
                        .into(),
                );
            }
        }
        for (i, (node, c)) in plan.strays.iter().enumerate() {
            if !top
                .parts
                .iter()
                .any(|p| p.nodes.iter().any(|x| same(x, node)))
            {
                return Err(format!("[board] strays: the deck has no node {node}"));
            }
            add.push(format!("Cemc_stray{i} {node} {REF} {c:e}"));
        }
    }
    add.extend(setup.cards.iter().cloned());
    let mut r = Rewire::default();
    if let Some(v) = variant {
        add.extend(v.add.iter().cloned());
        let lib = |f: &std::path::PathBuf| format!(".lib \"{}\"", f.display());
        add.extend(v.files.iter().map(lib));
        r.remove.clone_from(&v.remove);
        r.models.clone_from(&v.models);
    }
    if setup.split {
        let Some(outside) = &port.outside else {
            return Err(format!(
                "[port.{}] outside is missing: the parts at this port that are not on the board \
                 (outside = [] when there are none)",
                port.name
            ));
        };
        let gone = |n: &str| {
            let mut l = outside.iter().chain(&r.remove);
            l.any(|o| o.eq_ignore_ascii_case(n))
        };
        for w in &port.wires {
            let on = |p: &&fs_front::typed::rewire::Part| p.nodes.iter().any(|n| same(n, w));
            if !top.parts.iter().filter(on).any(|p| !gone(&p.name)) {
                return Err(format!(
                    "[port.{}]: every part at {w} is outside, nothing of the board is left there",
                    port.name
                ));
            }
        }
        across(top, port, plan.plane, outside, &r.remove)?;
        r.outside.clone_from(outside);
        r.nodes = port.wires.iter().map(|w| (w.clone(), outer(w))).collect();
        if setup.split_return && !port.alone() {
            r.nodes.push((port.ret.clone(), RET.into()));
        } else {
            let stay = behind(top, port, plan.plane, outside);
            (r.outside).retain(|o| !stay.iter().any(|s| s.eq_ignore_ascii_case(o)));
        }
    }
    for s in &setup.series {
        if r.remove.iter().any(|n| n.eq_ignore_ascii_case(&s.part)) {
            return Err(format!(
                "{} is taken out by the variant, but the test needs it",
                s.part
            ));
        }
        let to = vec![(s.node.clone(), s.to.clone())];
        r.series.push((s.part.clone(), to));
    }
    let numbers = tran_numbers(top.tran.as_deref().unwrap_or(""));
    let own = numbers.get(3).copied().flatten().filter(|v| *v > 0.0);
    let step = (plan.max_step.or(own).into_iter())
        .chain(setup.max_step)
        .fold(f64::INFINITY, fs_spec::fmin);
    let mut words = String::new();
    let rest = top.tran.as_deref().unwrap_or("").to_lowercase();
    for w in ["startup", "uic"] {
        if rest.split_whitespace().any(|x| x == w) {
            words += &format!(" {w}");
        }
    }
    if let (Reader::Tone(tone), Some((way, _))) = (&setup.reader, way) {
        let step = step.is_finite().then_some(step);
        let lowest = setup.freqs.first().copied().unwrap_or(1.0);
        let (cards, end) = tone.cards(way, (last, !turns.is_empty()), quiet, step, lowest, &words);
        add.extend(cards);
        stop = end;
    } else {
        let mut tran = match longer {
            true => {
                add.push(".param emc_more=0".into());
                format!(".tran 0 {{{stop:e}+emc_more}}")
            }
            false => format!(".tran 0 {stop:e}"),
        };
        if step.is_finite() {
            tran += &format!(" 0 {step:e}");
        }
        add.push(tran + &words);
    }
    r.add = add;
    let what = match setup.name.as_str() {
        "" => String::new(),
        n => format!(", {n}"),
    };
    let of = variant.map_or(String::new(), |v| format!(", variant {}", v.name));
    let note = format!(
        "fastspice emc: test {} ({}) at port {}{what}{of}",
        test.name, test.kind, port.name
    );
    let text = rewire(path, opts, &r, &note).map_err(|e| e.to_string())?;
    Ok(Made {
        text,
        starts,
        turns,
        stop,
        tail,
        grows: tail + if setup.lasts { setup.length } else { 0.0 },
        asked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_behind_other_outside_parts() {
        let part = |name: &str, nodes: &[&str]| fs_front::typed::rewire::Part {
            name: name.into(),
            nodes: nodes.iter().map(|n| (*n).into()).collect(),
            ports: Vec::new(),
            text: String::new(),
        };
        let top = Top {
            parts: vec![
                part("vs", &["s", "0"]),
                part("rs", &["s", "sig"]),
                part("vx", &["x", "0"]),
                part("r1", &["sig", "0"]),
            ],
            ..Top::default()
        };
        let port = Port {
            name: "p".into(),
            wires: vec!["sig".into()],
            ret: "0".into(),
            outside: None,
            kind: "signal".into(),
            mains: None,
            keys: crate::study_file::Table::default(),
            line: 0,
        };
        // Vx has no way to the port but the return: that stays an error of the plan
        let all = ["vs", "rs", "vx"].map(String::from);
        assert_eq!(behind(&top, &port, None, &all), ["vs"]);
        assert!(behind(&top, &port, None, &all[..1]).is_empty());
    }

    #[test]
    fn steady_is_not_dropped_in_silence() {
        let of = |t: &str| {
            notices(&Top {
                tran: Some(t.into()),
                ..Top::default()
            })
            .len()
        };
        assert_eq!(
            [of("5m"), of("0 5m STEADY"), of("5m steady nodiscard")],
            [0, 1, 1]
        );
    }

    #[test]
    fn the_tran_card() {
        assert_eq!(
            tran_numbers("0 5m 0 1u startup"),
            [Some(0.0), Some(5e-3), Some(0.0), Some(1e-6)]
        );
        assert_eq!(tran_numbers("10m"), [Some(10e-3)]);
        assert_eq!(tran_numbers("{t}"), [None]);
        assert!(tran_numbers("").is_empty());
    }
}
