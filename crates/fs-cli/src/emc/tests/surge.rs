//! Surge, ring wave and damped oscillation on the wires of a port, each through its coupling
//! network with the decoupling towards the outside parts.

use fs_emi::standards::{iec61000_4_5 as std5, iec61000_4_12 as std12, iec61000_4_18 as std18};

use super::keys::{Keys, Line, driven, lines, on_plane, phases, sides, supply_only, watched};
use super::{Ctx, Group, Info, Refuse, Setup, TestType, Verdict, place, steps};
use crate::emc::deck::REF;
use crate::emc::plan::{Port, Test};
use crate::emcnet::couple::{
    Onto, damped_all, damped_ll, ring_ground, ring_ll, surge_ground, surge_ll,
};
use crate::emcnet::{self, Net};

pub struct Surge;
pub struct RingWave;
pub struct DampedOscillation;

static SURGE: Info = Info {
    name: "surge",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std5::STANDARD,
    summary: "1.2/50 us between the lines and from each line to ground; 10/700 us on a telecom \
              pair; coupling \"shield\": 2 ohm and 18 uF into the return",
    keys: &["coupling", "earth", "through"],
};

static RING: Info = Info {
    name: "ring-wave",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std12::STANDARD,
    summary: "0.5 us / 100 kHz between the lines and from each line to ground, supply ports",
    keys: &["coupling", "earth", "impedance"],
};

static DAMPED: Info = Info {
    name: "damped-oscillation",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std18::STANDARD,
    summary: "one damped wave of 0.1, 1 (slow), 3, 10, 30 MHz (fast) on all lines of a supply \
              port together, or between them",
    keys: &["coupling", "earth", "freq"],
};

const DRIVE: &str = "level={emc_level*emc_sign} t0={emc_t0}";
const PAIR: &str = "line-line";
const GROUND: &str = "line-ground";
const SHIELD: &str = "shield";
const COMMON: &str = "common";

/// How the generator meets the lines.
#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// Every pair.
    Pair,
    /// Each line against the ground plane, or against protective earth.
    Ground,
    /// All lines together against it.
    Together,
}

/// One generator with its coupling networks.
struct Shot<'a> {
    /// In front of the name of each set-up.
    name: &'a str,
    source: &'a Net,
    /// For this number of lines.
    net: &'a dyn Fn(Way, usize) -> Net,
    phases: Vec<f64>,
    notes: Vec<String>,
}

/// `k` first, then the others.
fn front(l: &[Line], k: &[usize]) -> Vec<Line> {
    let rest = (0..l.len()).filter(|i| !k.contains(i));
    (k.iter().copied().chain(rest))
        .map(|i| l[i].clone())
        .collect()
}

/// `earth`: the return is protective earth, which no network cuts and which is the ground.
fn circuits(c: &Ctx<'_>, shot: &Shot<'_>, ways: &[Way], earth: bool) -> Result<Vec<Setup>, Refuse> {
    let all = lines(c, earth);
    let ground = if earth { c.port.ret.as_str() } else { REF };
    let ground_name = if earth { ground } else { "ground" };
    let (hot, low) = ("emc_hot".to_string(), "emc_low".to_string());
    let mut out = Vec::new();
    for way in ways {
        let (mut through, mut notes) = (Vec::new(), shot.notes.clone());
        let cases: Vec<(String, Vec<Line>)> = match way {
            Way::Pair => (0..all.len())
                .flat_map(|i| (i + 1..all.len()).map(move |j| (i, j)))
                .map(|(i, j)| {
                    let n = format!("{} to {}", all[i].board, all[j].board);
                    (n, front(&all, &[i, j]))
                })
                .collect(),
            Way::Ground => (0..all.len())
                .filter(|&i| {
                    let skip = !earth && on_plane(c, &all[i].board);
                    if skip {
                        notes.push(format!(
                            "no pulse on {}: it is the ground plane itself",
                            all[i].board
                        ));
                    }
                    !skip
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|i| {
                    let n = format!("{} to {ground_name}", all[i].board);
                    (n, front(&all, &[i]))
                })
                .collect(),
            Way::Together => {
                let l = match earth {
                    true => all.clone(),
                    false => driven(c, all.clone(), &mut through, &mut notes)?,
                };
                vec![(format!("all lines to {ground_name}"), l)]
            }
        };
        if cases.is_empty() {
            return Err(Refuse::Plan(format!(
                "coupling \"{PAIR}\" needs two lines; the port has only {} besides the ground",
                all[0].board
            )));
        }
        for (name, order) in cases {
            let (mut cards, mut notes) = (through.clone(), notes.clone());
            let mut arrives = None;
            // the network leads the pulse to these; the others keep their own ground
            let into = match way {
                Way::Pair => order[..2].iter(),
                Way::Ground => order[..1].iter(),
                Way::Together => order.iter(),
            };
            let into = into.map(|l| l.board.clone()).filter(|n| *n != c.port.ret);
            let into: Vec<String> = into.collect();
            let order = match way {
                // 200 ohm of the generator into the same: only a size to compare with
                Way::Together if !earth => {
                    let (l, a) = watched(order, (1.0, 200.0), false, &mut cards);
                    arrives = Some(a);
                    l
                }
                _ => order,
            };
            let net = (shot.net)(*way, order.len());
            let mut nodes = sides(&order);
            let minus = match way {
                Way::Pair => {
                    nodes.extend([hot.clone(), low.clone()]);
                    low.clone()
                }
                _ => {
                    nodes.extend([ground.to_string(), hot.clone()]);
                    ground.to_string()
                }
            };
            place(
                shot.source,
                "gen",
                &[hot.clone(), minus],
                DRIVE,
                &mut cards,
                &mut notes,
            );
            place(&net, "cdn", &nodes, "", &mut cards, &mut notes);
            steps(shot.source, &mut cards);
            out.push(Setup {
                name: format!("{}{name}", shot.name),
                cards,
                split: true,
                into,
                split_return: !earth,
                plane: !earth && *way != Way::Pair,
                length: shot.source.duration(),
                signs: vec![1.0, -1.0],
                phases: shot.phases.clone(),
                notes,
                arrives,
                ..Setup::default()
            });
        }
    }
    Ok(out)
}

fn ways(words: &[&str]) -> Vec<Way> {
    (words.iter())
        .map(|w| match *w {
            PAIR => Way::Pair,
            COMMON => Way::Together,
            _ => Way::Ground,
        })
        .collect()
}

/// A numbered level is another voltage between lines than to ground.
fn one_table(c: &Ctx<'_>, words: &[&str]) -> Result<(), Refuse> {
    if c.test.level.is_some() && words.len() > 1 {
        let q: Vec<String> = words.iter().map(|w| format!("\"{w}\"")).collect();
        return Err(Refuse::Plan(format!(
            "level = N is another voltage for each coupling: make one test with coupling = {}, or \
             give levels in V",
            q.join(" and one with coupling = ")
        )));
    }
    Ok(())
}

fn coupling(test: &Test, known: &[&'static str]) -> Result<Option<Vec<&'static str>>, Refuse> {
    Keys(test).words("coupling", known)
}

/// The table of levels: between lines only when the plan says nothing but that.
fn table(
    test: &Test,
    line: &'static [(u64, f64)],
    ground: &'static [(u64, f64)],
) -> Vec<(u64, f64)> {
    // a wrong word is reported by `setups`
    let pair = Keys(test).texts("coupling").ok().flatten();
    match pair.is_some_and(|w| w == [PAIR]) {
        true => line.to_vec(),
        false => ground.to_vec(),
    }
}

impl TestType for Surge {
    fn info(&self) -> &'static Info {
        &SURGE
    }

    fn levels_of(&self, _: &Port, test: &Test) -> Vec<(u64, f64)> {
        table(test, std5::LINE_LEVELS, std5::GROUND_LEVELS)
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let keys = Keys(c.test);
        let (kind, earth) = (c.port.kind.as_str(), keys.flag("earth")?);
        let given = coupling(c.test, &[PAIR, GROUND, SHIELD])?;
        let words = given.unwrap_or(match kind {
            "supply" if !c.port.alone() => vec![PAIR, GROUND],
            _ => vec![GROUND],
        });
        let through = keys.words("through", &["capacitor", "arrestor"])?;
        one_table(c, &words)?;
        let mut notes = Vec::new();
        if words.contains(&SHIELD) {
            if words.len() > 1 {
                return Err(Refuse::Plan(
                    "coupling \"shield\" is a test of its own".into(),
                ));
            }
            return shield(c, notes);
        }
        if through.is_some() && kind != "signal" {
            return Err(Refuse::Plan("through belongs to signal ports".into()));
        }
        if kind != "supply" && words.contains(&PAIR) {
            return Err(Refuse::NotYet(format!(
                "surge between the lines of a {kind} port is not available"
            )));
        }
        if kind == "telecom" {
            return telecom(c, notes);
        }
        let source = emcnet::find("gen_surge").expect("in the catalogue");
        let phases = phases(c, &std5::PHASES, &mut notes)?;
        if kind == "signal" {
            notes.push("surge between the lines of a signal port is not covered".into());
        }
        let onto = match through.as_deref() {
            Some(["arrestor"]) => Onto::Arrestor,
            Some([_, _, ..]) => {
                return Err(Refuse::Plan(
                    "through: need \"capacitor\" or \"arrestor\"".into(),
                ));
            }
            _ if kind == "signal" => Onto::Signal,
            _ => Onto::Power,
        };
        let shot = Shot {
            name: "",
            source,
            net: &|way, n| match way {
                Way::Pair => surge_ll(n),
                _ => surge_ground(n, onto),
            },
            phases,
            notes,
        };
        circuits(c, &shot, &ways(&words), earth)
    }
}

/// 2 ohm and 18 uF into the return, which is the shield of the cable or the shell.
fn shield(c: &Ctx<'_>, mut notes: Vec<String>) -> Result<Vec<Setup>, Refuse> {
    if on_plane(c, &c.port.ret) {
        return Err(Refuse::Plan(format!(
            "coupling \"shield\": the return {} is the ground plane itself",
            c.port.ret
        )));
    }
    let source = emcnet::find("gen_surge").expect("in the catalogue");
    let nodes = ["emc_hot".to_string(), REF.into()];
    let mut cards = vec![format!(
        "Cemc_shield emc_hot {} {:e}",
        c.port.ret,
        std5::SHIELD_C
    )];
    place(source, "gen", &nodes, DRIVE, &mut cards, &mut notes);
    steps(source, &mut cards);
    notes.push(
        "the surge flows on the shield only: what the cable couples to its wires is not in it, and \
         neither is the way to earth at the other end of the cable"
            .into(),
    );
    Ok(vec![Setup {
        name: format!("shield {} to ground", c.port.ret),
        cards,
        plane: true,
        length: source.duration(),
        signs: vec![1.0, -1.0],
        notes,
        ..Setup::default()
    }])
}

/// 10/700 us onto both wires of a pair, 25 ohm and an arrestor in each.
fn telecom(c: &Ctx<'_>, mut notes: Vec<String>) -> Result<Vec<Setup>, Refuse> {
    if c.port.wires.len() != 2 {
        return Err(Refuse::Plan(format!(
            "surge on a telecom port needs the two wires of a pair, the port has {}",
            c.port.wires.len()
        )));
    }
    let find = |n: &str| emcnet::find(n).expect("in the catalogue");
    let (source, net) = (find("gen_telecom_line"), find("surge_cdn_telecom"));
    let (hot, mut cards) = ("emc_hot".to_string(), Vec::new());
    let mut nodes = sides(&lines(c, true));
    nodes.extend([REF.into(), hot.clone()]);
    let gen_nodes = [hot, REF.into()];
    place(source, "gen", &gen_nodes, DRIVE, &mut cards, &mut notes);
    place(net, "cdn", &nodes, "", &mut cards, &mut notes);
    steps(source, &mut cards);
    notes.push("both wires together; one wire alone and wire to wire are not covered".into());
    Ok(vec![Setup {
        name: "10/700 us, pair to ground".into(),
        cards,
        split: true,
        plane: true,
        length: source.duration(),
        signs: vec![1.0, -1.0],
        notes,
        ..Setup::default()
    }])
}

impl TestType for RingWave {
    fn info(&self) -> &'static Info {
        &RING
    }

    fn levels_of(&self, _: &Port, test: &Test) -> Vec<(u64, f64)> {
        table(test, std12::LINE_LEVELS, std12::GROUND_LEVELS)
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        supply_only(c, "a ring wave")?;
        let keys = Keys(c.test);
        let words = coupling(c.test, &[PAIR, GROUND])?.unwrap_or(vec![PAIR, GROUND]);
        one_table(c, &words)?;
        let mut notes = Vec::new();
        let known = std12::IMPEDANCE;
        let r = keys
            .num("impedance", |v| known.contains(&v), "12 or 30 (ohm)")?
            .unwrap_or(known[0]);
        let source = emcnet::find(&format!("gen_ring_{r}")).expect("in the catalogue");
        let phases = phases(c, &std12::PHASES, &mut notes)?;
        let shot = Shot {
            name: "",
            source,
            net: &|way, n| match way {
                Way::Pair => ring_ll(n),
                _ => ring_ground(n),
            },
            phases,
            notes,
        };
        circuits(c, &shot, &ways(&words), keys.flag("earth")?)
    }
}

const WAVES: [(&str, &str); 5] = [
    ("100 kHz", "gen_dosc_100k"),
    ("1 MHz", "gen_dosc_1m"),
    ("3 MHz", "gen_dosc_3m"),
    ("10 MHz", "gen_dosc_10m"),
    ("30 MHz", "gen_dosc_30m"),
];

/// The frequencies of a test, as places in the table; the first two are the slow ones.
fn chosen(test: &Test) -> Result<Vec<usize>, Refuse> {
    let known = std18::FREQ;
    let place = |f: f64| known.iter().position(|k| (k - f).abs() < 1e-6 * k);
    let need = "frequencies out of \"100k\", \"1meg\", \"3meg\", \"10meg\", \"30meg\"";
    let v = Keys(test).nums("freq", |f| place(f).is_some(), need)?;
    let mut v: Vec<usize> = match v {
        Some(v) => v.into_iter().filter_map(place).collect(),
        None => vec![0, 1],
    };
    v.sort_unstable();
    v.dedup();
    Ok(v)
}

impl TestType for DampedOscillation {
    fn info(&self) -> &'static Info {
        &DAMPED
    }

    fn levels_of(&self, _: &Port, test: &Test) -> Vec<(u64, f64)> {
        match chosen(test) {
            Ok(v) if v[0] >= 2 => std18::FAST_LEVELS.to_vec(),
            _ => table(test, std18::LINE_LEVELS, std18::GROUND_LEVELS),
        }
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        supply_only(c, "a damped oscillation")?;
        let words = coupling(c.test, &[PAIR, COMMON])?.unwrap_or(vec![COMMON]);
        one_table(c, &words)?;
        let waves = chosen(c.test)?;
        let (slow, fast) = (waves[0] < 2, waves.iter().any(|w| *w >= 2));
        if slow && fast && c.test.level.is_some() {
            return Err(Refuse::Plan(
                "level = N: the slow waves (100k, 1meg) and the fast ones have tables of their \
                 own; make two tests, or give levels in V"
                    .into(),
            ));
        }
        if fast && words.contains(&PAIR) {
            return Err(Refuse::Plan(
                "coupling \"line-line\" is there for the slow waves only (100k, 1meg)".into(),
            ));
        }
        let mut out = Vec::new();
        for w in waves {
            let notes =
                vec!["one wave per run: the standard repeats it many times per second".into()];
            let (name, source) = WAVES[w];
            let shot = Shot {
                name: &format!("{name}, "),
                source: emcnet::find(source).expect("in the catalogue"),
                net: &|way, n| match way {
                    Way::Pair => damped_ll(n),
                    _ => damped_all(n, w >= 2),
                },
                phases: Vec::new(),
                notes,
            };
            let earth = Keys(c.test).flag("earth")?;
            out.extend(circuits(c, &shot, &ways(&words), earth)?);
        }
        Ok(out)
    }
}
