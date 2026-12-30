//! Conducted disturbances up to 150 kHz: common mode (IEC 61000-4-16) and differential mode
//! (IEC 61000-4-19). Both are tones without modulation ([`crate::emc::tone`]).

use super::keys::{Keys, driven, lines, on_plane, same, supply_only, watched};
use super::rf::{Base, other, tone};
use super::{Arrives, Ctx, Group, Info, Reader, Refuse, Setup, TestType, Verdict};
use crate::emc::deck::{REF, outer};
use crate::emc::plan::{Port, Test};
use crate::emc::tone::Tone;
use fs_emi::standards::{iec61000_4_16 as std16, iec61000_4_19 as std19};

pub struct CommonMode;
pub struct DifferentialMode;

static COMMON: Info = Info {
    name: "common-mode",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std16::STANDARD,
    summary: "a tone from 15 Hz to 150 kHz, and DC, on all lines together against the ground plane",
    keys: &[
        "freq",
        "clock",
        "method",
        "budget",
        "modulation",
        "dwell",
        "other",
        "profile",
        "dc",
    ],
};

static DIFFERENTIAL: Info = Info {
    name: "differential-mode",
    group: Group::Immunity,
    verdict: Verdict::Circuit,
    unit: "V",
    standard: std19::STANDARD,
    summary: "a tone from 2 to 150 kHz in series with the first wire of a supply port",
    keys: &[
        "freq",
        "clock",
        "method",
        "budget",
        "modulation",
        "dwell",
        "impedance",
    ],
};

impl TestType for CommonMode {
    fn info(&self) -> &'static Info {
        &COMMON
    }

    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std16::LEVELS
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        let mut notes = Vec::new();
        let k = Keys(c.test);
        let profile = k.get("profile").is_none() || k.flag("profile")?;
        let profile = if profile { std16::PROFILE } else { &[] };
        if !profile.is_empty() {
            notes.push(
                "the level is the one at 15 Hz and from 15 kHz on; in between the voltage follows \
                 the curve of the standard, down to a tenth of it from 150 Hz to 1.5 kHz (profile = \
                 false: the same voltage everywhere)"
                    .into(),
            );
        }
        let amplitude = format!("emc_level*sqrt(2){}", Tone::share_text(profile));
        // the supply and the other device float (isolating transformer): nothing leads past the
        // coupling network. A source outside from a line to the plane does
        let all = lines(c, false);
        let outside = c.port.outside.iter().flatten();
        for p in outside.filter_map(|n| c.top.parts.iter().find(|p| same(&p.name, n))) {
            let line = (all.iter().filter(|l| !on_plane(c, &l.board)))
                .find(|l| p.nodes.iter().any(|n| same(n, &l.board)));
            if !p.nodes.iter().any(|n| on_plane(c, n)) {
                continue;
            }
            let hard = p.name.to_lowercase().starts_with(['v', 'e', 'h', 'b']);
            if let (Some(l), true) = (line, hard) {
                return Err(Refuse::NotYet(format!(
                    "{} outside connects {} with the ground plane and shorts the voltage of the \
                     test, which needs a supply that is isolated from the plane. Put the ground of \
                     the board on a node of its own: plane = {{ C = \"100p\" }}",
                    p.name, l.board
                )));
            }
            notes.push(format!(
                "{} outside is connected to the ground plane, so the parts outside take a share of \
                 the disturbance; the standard has a supply that is isolated from the plane",
                p.name
            ));
        }
        let mut cards = Vec::new();
        let all = driven(c, all, &mut cards, &mut notes)?;
        let r = std16::SRC_R + std16::COUPLING_R;
        let share = profile.iter().map(|p| p.1).fold(1.0, fs_spec::fmin);
        let peak = 2.0 * std::f64::consts::SQRT_2 * share;
        let (lines, arrives) = watched(all, (peak, r), true, &mut cards);
        let watch = cards.clone();
        let lines: Vec<&String> = lines.iter().map(|l| &l.board).collect();
        let n = lines.len() as f64;
        let coupling = |dc: bool| {
            let mut v = vec![format!("Remc_src emc_src emc_hot {}", std16::SRC_R)];
            for (k, w) in lines.iter().enumerate() {
                let r = std16::COUPLING_R * n;
                if dc {
                    v.push(format!("Remc_c{k} emc_hot {w} {r}"));
                } else {
                    v.push(format!("Remc_c{k} emc_hot emc_c{k} {r}"));
                    v.push(format!("Cemc_c{k} emc_c{k} {w} {:e}", std16::COUPLING_C));
                }
            }
            v
        };
        cards.extend(coupling(false));
        // our own choice, more than one line of the coupling network has: more current through the board
        other(c, false, Some(10e-6), &mut cards, &mut notes)?;
        let base = Base {
            range: std16::RANGE,
            am: false,
            amplitude: &amplitude,
            profile,
            nodes: ["emc_src", REF],
            // ten times 10 uF against 1 kohm
            network: 0.1,
        };
        let (freqs, tone) = tone(c, base, &mut notes)?;
        let dc = k.num("dc", |t| t > 0.0, "the time the DC voltage stays, \"50m\"")?;
        if dc.is_none() {
            notes.push("DC is not included: dc = \"50m\" adds it, held for that time".into());
        }
        notes.push(
            "the short test at mains frequency has its own levels and is not included: a second \
             test with freq = [50], profile = false and these levels does it"
                .into(),
        );
        let first = Setup {
            name: String::new(),
            cards,
            split: true,
            split_return: true,
            plane: true,
            freqs,
            reader: Reader::Tone(tone),
            notes,
            arrives: Some(arrives),
            ..Setup::default()
        };
        let mut out = vec![first];
        if let Some(t) = dc {
            out[0].notes.push(format!(
                "DC: the coupling resistors, {} ohm at every line, load the lines also without the \
                 voltage",
                std16::COUPLING_R * n
            ));
            let mut cards = [watch, coupling(true)].concat();
            // the DC voltage needs a way back that lets it pass
            let mut dc_notes = Vec::new();
            other(c, false, None, &mut cards, &mut dc_notes)?;
            let v = "{emc_level*emc_sign}";
            cards.push(format!(
                "Vemc_dc emc_src {REF} PWL({{emc_t0}} 0 {{emc_t0+{:e}}} {v} {{emc_t0+{:e}}} {v} \
                 {{emc_t0+{t:e}}} 0)",
                0.1 * t,
                0.9 * t
            ));
            out.push(Setup {
                name: "DC".into(),
                cards,
                length: t,
                signs: vec![1.0, -1.0],
                freqs: Vec::new(),
                reader: Reader::Pass,
                notes: dc_notes,
                // the voltage itself, not peak to peak of its rms value
                arrives: out[0].arrives.clone().map(|a| Arrives {
                    volts: a.volts / (2.0 * std::f64::consts::SQRT_2),
                    ampere: a.ampere / (2.0 * std::f64::consts::SQRT_2),
                    ..a
                }),
                ..out[0].clone()
            });
        }
        Ok(out)
    }
}

/// The curve of a numbered level. The levels below 4 fall further: under level 4 they are steps on
/// the way to it, and no voltage is above its curve.
fn profile(test: &Test) -> &'static [(f64, f64)] {
    match test.level {
        None => &[],
        Some(4) => std19::PROFILE_4,
        Some(_) => std19::PROFILE,
    }
}

impl TestType for DifferentialMode {
    fn info(&self) -> &'static Info {
        &DIFFERENTIAL
    }

    fn levels(&self, _: &Port) -> &'static [(u64, f64)] {
        std19::LEVELS
    }

    fn setups(&self, c: &Ctx<'_>) -> Result<Vec<Setup>, Refuse> {
        supply_only(c, "a voltage in series")?;
        let given = Keys(c.test).num("impedance", |r| r > 0.0, "ohm, above 0")?;
        let r = given.unwrap_or(std19::SRC_R);
        let profile = profile(c.test);
        let mut notes = vec![
            format!(
                "voltage in series with {}, behind {}: the test with a current between the lines is \
                 not included",
                c.port.wires[0],
                fs_emi::analyze::eng_fmt(r, "ohm")
            ),
            "a constant tone: the pauses and the pulsed pattern of the standard are not included"
                .into(),
            match profile.last() {
                Some(l) => format!(
                    "the level is the one up to 9 kHz; from there the voltage falls to {} of it at 95 \
                     kHz, as in the standard",
                    l.1
                ),
                None => {
                    "levels in V are the same voltage at every frequency; level = N follows the \
                         curve of the standard, lower above 9 kHz"
                        .into()
                }
            },
        ];
        let amplitude = format!("emc_level*sqrt(2){}", Tone::share_text(profile));
        let mut cards = vec![format!("Remc_src emc_in {} {r:e}", outer(&c.port.wires[0]))];
        for (k, w) in c.port.wires.iter().enumerate().skip(1) {
            cards.push(format!("Remc_w{k} {} {w} 1m", outer(w)));
        }
        let base = Base {
            range: std19::RANGE,
            am: false,
            amplitude: &amplitude,
            profile,
            nodes: [&c.port.wires[0], "emc_in"],
            network: 0.0,
        };
        let (freqs, mut tone) = tone(c, base, &mut notes)?;
        // the voltage comes through a transformer: its coil lets the current of the supply pass, and at
        // the lowest tone it takes 0.5 % of the voltage
        let coil = 10.0 * r / (2.0 * std::f64::consts::PI * freqs[0]);
        cards.push(format!(
            "Lemc_src {} {} {coil:e} Rser=1u",
            outer(&c.port.wires[0]),
            c.port.wires[0]
        ));
        tone.network = 10.0 * coil / r;
        notes.push(format!(
            "a coil of {} across voltage and impedance, as in a coupling transformer, carries the \
             current of the supply",
            fs_emi::analyze::eng_fmt(coil, "H")
        ));
        Ok(vec![Setup {
            name: String::new(),
            cards,
            split: true,
            into: vec![c.port.wires[0].clone()],
            freqs,
            reader: Reader::Tone(tone),
            notes,
            ..Setup::default()
        }])
    }
}
