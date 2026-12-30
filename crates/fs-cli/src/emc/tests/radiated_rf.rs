//! Radiated RF (IEC 61000-4-3) as an ESTIMATE, from what the plan says about the wiring of a port:
//!
//! - `cable = { length, board }`: the cable and the board are the antenna. [`fs_emi::radiate`]
//!   gives the voltage a field puts in series at the connector and the impedance behind it, both
//!   at the test frequency. The common-mode current it drives into the board splits evenly over
//!   the wires and the return ([`drive`]); every wire forms a line with the return up to the other
//!   device. That split is what turns common mode into a voltage at an input. In a screened cable
//!   the screen, which is the return, takes all of it.
//! - `line = { length, height, radius }`: a wire over a plane, [`crate::emcnet::field`].
//!
//! Loops on the board and an enclosure are not in it; the enclosure's shielding is a number of the
//! user. How a tone is computed and judged: [`crate::emc::tone`].

use fs_emi::analyze::eng_fmt;
use fs_emi::radiate::{self, Cplx, Curve, FarEnd, Site};
use fs_emi::standards::iec61000_4_3 as std3;

use super::cable::Cable;
use super::keys::{Keys, Numbers};
use super::rf::{Base, tone};
use super::{Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict};
use crate::emc::deck::{REF, RET, outer};
use crate::emc::plan::{Plane, Port};
use crate::emcnet::field::{self, Conductor, Line, Wave};
use crate::study_file::{Data, Node, number};

pub struct RadiatedRf;

static INFO: Info = Info {
    name: "radiated-rf",
    group: Group::Immunity,
    verdict: Verdict::Estimate,
    unit: "V/m",
    standard: std3::STANDARD,
    summary: "RF field, 80 MHz to 1 GHz with 80 % AM, into the cable or the line of a port; an \
              estimate",
    keys: &[
        "freq",
        "clock",
        "method",
        "budget",
        "modulation",
        "dwell",
        "shielding",
        "waves",
    ],
};

/// The field settles in a cable within some of its lengths; 1 us is 300 m.
const NETWORK: f64 = 1e-6;

/// Speed in the cable: 0.66 of that of light.
const SPEED: f64 = 0.66 * 299_792_458.0;

/// The shielding in dB at the frequencies `f`.
fn shielding(c: &Ctx<'_>, f: &[f64], notes: &mut Vec<String>) -> Result<Vec<f64>, Refuse> {
    let form = "shielding: need dB, 20, or { freq = [80e6, 1e9], db = [30, 10] }";
    let Some(e) = Keys(c.test).get("shielding") else {
        return Ok(vec![0.0; f.len()]);
    };
    if let Some(db) = number(&e.value) {
        notes.push(format!(
            "{db} dB of shielding: a number of the plan, not computed"
        ));
        return Ok(vec![db; f.len()]);
    }
    let t = Numbers::new("shielding".into(), &e.value, &["freq", "db"])?;
    let list = |k: &str| match t.table.get(k).map(|n| &n.data) {
        Some(Data::List(l)) => l.iter().map(number).collect::<Option<Vec<f64>>>(),
        _ => None,
    };
    let (Some(x), Some(db)) = (list("freq"), list("db")) else {
        return Err(Refuse::Plan(form.into()));
    };
    if x.len() < 2 || x.len() != db.len() || x[0] <= 0.0 || x.windows(2).any(|w| w[1] <= w[0]) {
        return Err(Refuse::Plan(format!(
            "{form}: two rising frequencies or more, and as many dB"
        )));
    }
    notes.push("the shielding over frequency is from the plan, not computed".into());
    let curve = Curve { f: x, db };
    let at = |f: &f64| {
        let none = || format!("shielding: no value at {}", eng_fmt(*f, "Hz"));
        curve.at(*f).ok_or_else(|| Refuse::Plan(none()))
    };
    f.iter().map(at).collect()
}

fn factor(db: f64) -> f64 {
    fs_libm::pow(10.0, -db / 20.0)
}

/// `.param NAME` = `y` at the test frequencies `f`.
fn curve(name: &str, f: &[f64], y: &[f64]) -> String {
    let mut s = format!(".param {name}={{table(emc_freq");
    // a table has two points at least
    let last = (2.0 * f[f.len() - 1], y[y.len() - 1]);
    for (i, (f, y)) in f
        .iter()
        .copied()
        .zip(y.iter().copied())
        .chain([last])
        .enumerate()
    {
        if i % 4 == 0 {
            s.push_str("\n+ ");
        }
        s.push_str(&format!(",{f:e},{y:e}"));
    }
    s + ")}"
}

/// The admittance of the cable at the connector without the capacitance `plane` between the board
/// and the ground plane, which the deck has already.
fn admittance(z: Cplx, f: f64, plane: Option<f64>) -> Cplx {
    let w = 2.0 * std::f64::consts::PI * f;
    let x = z.im + plane.map_or(0.0, |c| 1.0 / (w * c));
    let d = z.re * z.re + x * x;
    Cplx {
        re: z.re / d,
        im: -x / d,
    }
}

/// The frequencies, and whether the plan chose them.
type Freqs<'a> = (&'a [f64], bool);

/// The current out of `emc_cc` goes in equal parts into the conductors, and `emc_cc` has their mean
/// voltage: what one of them sees beyond that is a matter of the cable inside.
fn drive(conductors: &[&String], cards: &mut Vec<String>) {
    let share = 1.0 / conductors.len() as f64;
    // LTspice refuses a loop of sources and a coil without a resistance
    cards.push("Remc_i emc_cc emc_i 1m".into());
    cards.push("Vemc_i emc_i emc_m0 0".into());
    for (k, w) in conductors.iter().enumerate() {
        let next = match k + 1 {
            n if n == conductors.len() => REF.to_string(),
            n => format!("emc_m{n}"),
        };
        cards.push(format!("Eemc_m{k} emc_m{k} {next} {w} {REF} {share:e}"));
        cards.push(format!("Femc_m{k} {REF} {w} Vemc_i {share:e}"));
    }
}

/// The board and its cable as the antenna.
fn by_cable(
    c: &Ctx<'_>,
    inside: &Cable,
    f: &[f64],
    notes: &mut Vec<String>,
) -> Result<Setup, Refuse> {
    let site = match inside.end {
        FarEnd::Open => Site::FreeSpace,
        FarEnd::Ground(_) => Site::GroundPlane,
    };
    let cable = inside.antenna(site)?;
    let plane = match c.plan.plane {
        Some(Plane::C(v)) => Some(v),
        _ => None,
    };
    let shield = shielding(c, f, notes)?;
    let (mut volts, mut g, mut b) = (Vec::new(), Vec::new(), Vec::new());
    for (f, db) in f.iter().zip(&shield) {
        let a = cable.solve(*f, site).map_err(Refuse::Plan)?;
        let y = admittance(a.z, *f, plane);
        volts.push(a.worst_pickup().0 * factor(*db));
        g.push(y.re);
        b.push(y.im);
    }
    notes.extend(radiate::notes());
    let mm = |v: f64| eng_fmt(v, "m");
    notes.push(format!(
        "cable {} long and {} thick, {} high, {}, on a board {} long; the field comes from its \
         worst horizontal direction and polarisation at every frequency",
        mm(cable.length),
        mm(2.0 * cable.radius),
        mm(cable.height),
        match cable.end {
            FarEnd::Open => "open at its end".to_string(),
            FarEnd::Ground(r) => format!("{r} ohm to the ground plane at its end"),
        },
        mm(cable.board),
    ));
    inside.note(notes);
    notes.push(match inside.screen {
        true => "the screen of the cable takes all of the current: what it lets through (its \
                 transfer impedance, a bad connection of the screen) is not included"
            .into(),
        false => format!(
            "the current splits evenly over the wires and the return, and every wire is a line of \
             {} ohm with the return up to the other device",
            inside.pair
        ),
    });
    notes.push(
        "harmonics of the test frequency see the impedance of the cable at the test frequency only \
         roughly"
            .into(),
    );
    let mut cards = vec![
        curve("emc_volts", f, &volts),
        curve("emc_g", f, &g),
        curve("emc_b", f, &b),
        ".param emc_w={2*pi*emc_freq}".into(),
        // parallel R, L and C: right at the test frequency, a path for DC, nothing that rings
        "Remc_a emc_cc emc_ant {1/emc_g}".into(),
        "Cemc_a emc_cc emc_ant {(max(emc_b,0)+0.5*emc_g)/emc_w}".into(),
        "Lemc_a emc_cc emc_ant {1/(emc_w*(max(-emc_b,0)+0.5*emc_g))} Rser=0".into(),
    ];
    if c.plan.plane.is_none() {
        cards.push(format!("Vemc_plane {REF} 0 0"));
    }
    if c.plan.plane == Some(Plane::Deck) {
        notes.push(
            "the antenna has the capacitance of the board already, and what the deck has between \
             the board and node 0 is added to it"
                .into(),
        );
    }
    let ret = &c.port.ret;
    let alone = c.port.alone();
    if !alone {
        // a line passes on only what is between its wires, so the far side needs its potential
        cards.push(format!("Vemc_ae {RET} {ret} 0"));
    } else if c.port.outside.as_ref().is_some_and(|o| !o.is_empty()) {
        notes.push("the antenna is the whole cable: the parts outside are not connected".into());
        for (k, w) in c.port.wires.iter().enumerate() {
            cards.push(format!("Remc_far{k} {} {REF} 1g", outer(w)));
        }
    }
    for (k, w) in c.port.wires.iter().enumerate().filter(|_| !alone) {
        cards.push(format!(
            "Temc_{k} {w} {ret} {} {RET} Td={:e} Z0={}",
            outer(w),
            cable.length / SPEED,
            inside.pair
        ));
    }
    let all: Vec<&String> = c.port.lines().collect();
    drive(
        if inside.screen {
            &all[all.len() - 1..]
        } else {
            &all
        },
        &mut cards,
    );
    Ok(Setup {
        name: "cable".into(),
        cards,
        split: true,
        split_return: true,
        plane: c.plan.plane.is_some(),
        ..Setup::default()
    })
}

/// Where the wave comes from when the plan does not say: along the wire from both ends and from
/// the side with a vertical field, and from the side at 45 degrees with a field along the wire.
const WAVES: [(f64, f64, bool); 4] = [
    (0.0, 0.0, true),
    (180.0, 0.0, true),
    (90.0, 0.0, true),
    (90.0, 45.0, false),
];

fn waves(c: &Ctx<'_>) -> Result<Vec<Wave>, Refuse> {
    let wave = |(azimuth, elevation, vertical)| Wave {
        azimuth,
        elevation,
        vertical,
    };
    let Some(e) = Keys(c.test).get("waves") else {
        return Ok(WAVES.map(wave).to_vec());
    };
    let form = "waves = [{ azimuth = 90, elevation = 45, pol = \"h\" }]";
    let l = match &e.value.data {
        Data::List(l) if !l.is_empty() => l,
        _ => return Err(Refuse::Plan(format!("need {form}, at least one"))),
    };
    let one = |n| {
        let t = Numbers::new("waves".into(), n, &["azimuth", "elevation", "pol"])?;
        let vertical = match t.table.get("pol").map(|n| &n.data) {
            Some(Data::Text(s)) if s == "v" => true,
            Some(Data::Text(s)) if s == "h" => false,
            _ => {
                return Err(Refuse::Plan(format!(
                    "waves: pol: need \"v\" or \"h\", {form}"
                )));
            }
        };
        let side = "degrees from the direction in which the wire leaves the board";
        let up = t.get("elevation")?.unwrap_or(0.0);
        Ok(wave((t.need("azimuth", side)?, up, vertical)))
    };
    l.iter().map(one).collect()
}

/// A wire over the plane that is the return of the port.
fn by_line(
    c: &Ctx<'_>,
    n: &Node,
    (f, chosen): Freqs<'_>,
    notes: &mut Vec<String>,
) -> Result<Vec<Setup>, Refuse> {
    let port = c.port;
    let t = Numbers::new(
        format!("[port.{}] line", port.name),
        n,
        &["length", "height", "radius", "width"],
    )?;
    let conductor = match (t.get("radius")?, t.get("width")?) {
        (Some(radius), None) => Conductor::Wire { radius },
        (None, Some(width)) => Conductor::Trace { width },
        _ => {
            return Err(Refuse::Plan(format!(
                "{}: need radius (a wire) or width (a trace), in m",
                t.what
            )));
        }
    };
    let [wire] = &port.wires[..] else {
        return Err(Refuse::NotYet(format!(
            "{}: a field onto a line of {} wires is not available, only onto one",
            t.what,
            port.wires.len()
        )));
    };
    let length = t.need("length", "in m")?;
    let height = t.need("height", "above the plane, in m")?;
    let holds = |f: &f64| field::rule(height, *f).is_ok();
    let used: Vec<f64> = f.iter().copied().filter(holds).collect();
    if let Some(m) = f.last().and_then(|f| field::rule(height, *f).err()) {
        let m = format!("{}: {m}", t.what);
        match used.last() {
            _ if chosen => return Err(Refuse::Plan(m)),
            None => return Err(Refuse::NotYet(m)),
            Some(top) => notes.push(format!("NOT covered above {}: {m}", eng_fmt(*top, "Hz"))),
        }
    }
    let top = used[used.len() - 1];
    notes.push(match field::rule(height, top) {
        Ok(Some(warning)) => format!("estimate, no verdict; {warning}"),
        _ => format!(
            "estimate, no verdict; error of the line equations up to {} dB either way",
            field::ERROR_DB[0]
        ),
    });
    if port.alone() {
        return Err(Refuse::Plan(format!(
            "[port.{}] line: a wire over the return of the port, and this port has none",
            port.name
        )));
    }
    notes.push(format!(
        "the plane under the line is the return of the port, {}; the substrate of a board and the \
         board's own effect on the field are not included",
        port.ret
    ));
    let shield: Vec<f64> = shielding(c, &used, notes)?
        .into_iter()
        .map(factor)
        .collect();
    let mut out = Vec::new();
    for wave in waves(c)? {
        let line = Line {
            length,
            height,
            conductor,
            wave,
        };
        let (text, _) =
            (line.subckt("emc_line", top)).map_err(|m| Refuse::Plan(format!("{}: {m}", t.what)))?;
        out.push(Setup {
            name: format!(
                "line, wave from {}/{} {}",
                wave.azimuth,
                wave.elevation,
                if wave.vertical { "v" } else { "h" }
            ),
            cards: vec![
                curve("emc_volts", &used, &shield),
                text.trim_end().into(),
                format!(
                    "Xemc_line {wire} {} {} emc_ant emc_line",
                    outer(wire),
                    port.ret
                ),
            ],
            split: true,
            freqs: used.clone(),
            ..Setup::default()
        });
    }
    Ok(out)
}

impl TestType for RadiatedRf {
    fn info(&self) -> &'static Info {
        &INFO
    }

    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std3::LEVELS
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let (cable, line) = (Cable::of(c.port)?, c.port.key("line"));
        // a list that is wrong is said before anything else
        waves(c)?;
        if cable.is_none() && line.is_none() {
            return Err(Refuse::NotYet(format!(
                "[port.{}] says nothing about its wiring: cable = {{ length = 1, board = 0.16 }}, \
                 the cable outside and the board behind the connector in m, or line = {{ length = \
                 0.1, height = 1e-3, width = 1e-3 }}, a wire or trace over the return",
                c.port.name
            )));
        }
        let mut notes = Vec::new();
        let all = Keys(c.test).get("freq").is_none();
        if all {
            notes.push(
                "NOT covered: above 1 GHz. The standard has no upper end, the product standard \
                 selects the ranges, some up to 6 GHz"
                    .into(),
            );
        }
        notes.push("loops on the board see the field too: not included".into());
        let base = |hot: [&'static str; 2]| Base {
            range: std3::RANGE,
            am: true,
            amplitude: "emc_level*sqrt(2)*emc_volts",
            profile: &[],
            nodes: hot,
            network: NETWORK,
        };
        let (freqs, tone) = tone(c, base(["emc_ant", REF]), &mut notes)?;
        let mut out = Vec::new();
        if let Some(n) = &cable {
            let mut notes = notes.clone();
            let s = by_cable(c, n, &freqs, &mut notes)?;
            out.push(Setup {
                freqs: freqs.clone(),
                reader: Reader::Tone(tone.clone()),
                notes,
                ..s
            });
        }
        if let Some(n) = line {
            let mut tone = tone;
            tone.nodes[1].clone_from(&c.port.ret);
            let all = by_line(c, n, (&freqs, !all), &mut notes)?;
            out.extend(all.into_iter().map(|s| Setup {
                reader: Reader::Tone(tone.clone()),
                notes: notes.clone(),
                ..s
            }));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod test {
    use super::*;

    #[test]
    fn the_board_capacitance_is_taken_out() {
        // 30 - j 200 ohm in all, 50 pF of them in the deck
        let (f, c) = (100e6, 50e-12);
        let z = Cplx {
            re: 30.0,
            im: -200.0,
        };
        let y = admittance(z, f, Some(c));
        let d = y.re * y.re + y.im * y.im;
        let (r, x) = (y.re / d, -y.im / d);
        let all = x - 1.0 / (2.0 * std::f64::consts::PI * f * c);
        assert!((r - 30.0).abs() < 1e-9 && (all + 200.0).abs() < 1e-9);
    }

    #[test]
    fn a_curve_of_one_point() {
        assert_eq!(
            curve("x", &[1e8], &[0.5]),
            ".param x={table(emc_freq\n+ ,1e8,5e-1,2e8,5e-1)}"
        );
    }
}
