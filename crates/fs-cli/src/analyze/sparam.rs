//! `fastspice analyze sparam`: S-parameters of a Touchstone file or of a run (`.net`, `.lin`,
//! `.sp`), changed on request (fixtures removed or added, chains, other reference impedances, mixed
//! mode, some of the ports) and reported as RF quantities and checks. All formulas are in crate
//! fs-sparam; this module has the arguments, the loader and the three output forms. The columns
//! ([`table`], [`noise_table`]) and checks ([`check`]) are also what `fastspice.SParams` returns.
//!
//! ```text
//! fastspice analyze sparam lna.s2p [--at 2.4g] [--json | --csv] [--export out.s2p]
//! ```

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use fs_analysis::json::{Obj, arr, num as jnum};
use fs_sparam::check::{Limits, PerFrequency, Verdict};
use fs_sparam::circles::{load_circle, noise_circle, source_circle};
use fs_sparam::deembed::Fixture;
use fs_sparam::impedance::PartKind;
use fs_sparam::mixed::Pairing;
use fs_sparam::noise::{Noise, db10, noise_factor};
use fs_sparam::touchstone::{Format, ReadOptions, Version, WriteOptions, ports_from_name};
use fs_sparam::{C64, NPort, convert, twoport};

use super::tdr::{Spec, Tdr};
use super::{EXIT_NEGATIVE, is_raw, num, simulate, usage, usage_error};
use super::{block, parts, spdiff};
use crate::cli::{Comp, Help, Opt, Pos, Section, flag, opt};

const BLOCK: &[Opt] = &[
    opt(
        "--part",
        "NAME",
        Comp::Free,
        "The .subckt of a library to turn into S-parameters. Every pin needs one of --port or --pin; \
         without them its pins and parameters are listed.",
    ),
    opt(
        "--port",
        "PIN[,PIN]",
        Comp::Free,
        "The next port: a pin against ground, or between two pins.",
    )
    .multi(),
    opt(
        "--pin",
        "PIN=VOLTS|open",
        Comp::Free,
        "An ideal source at a pin (ground for the signal), or nothing. rest=open: all other pins.",
    )
    .multi(),
    opt(
        "--param",
        "NAME=VALUE",
        Comp::Free,
        "A parameter of the block.",
    )
    .multi(),
    opt(
        "--points",
        "N",
        Comp::Free,
        "Points per decade between --from and --to. Default: 100.",
    ),
];

const CHANGE: &[Opt] = &[
    opt(
        "--deembed",
        "P=FILE",
        Comp::Free,
        "Remove a fixture: 1=cable.s2p takes the cable off port 1 (port 1 of the file is the \
         instrument side; 1=cable.s2p:2-1 turns it round). Coupled: 1,2=fix.s4p:1,2-3,4 = file \
         ports 1,2 outside, 3,4 at the device.",
    )
    .multi(),
    opt(
        "--embed",
        "P=FILE",
        Comp::Free,
        "Put a fixture in front of a port: the exact opposite of --deembed, same form.",
    )
    .multi(),
    opt(
        "--cascade",
        "FILE",
        Comp::File,
        "Connect port 1 of this two-port to port 2 of the network (FILE:2-1 turns it round).",
    )
    .multi(),
    opt(
        "--renorm",
        "OHM",
        Comp::Free,
        "Convert to these reference impedances: one value, or one per port (50,75).",
    ),
    opt(
        "--mixed",
        "PAIRS",
        Comp::Free,
        "Differential and common mode: 1-3,2-4 = logical port 1 is line 1 (+) and 3 (-), port 2 \
         is 2 (+) and 4 (-); a single number stays single-ended.",
    ),
    opt(
        "--ports",
        "LIST",
        Comp::Free,
        "Keep these ports in this order, the others stay terminated: 2,1 or, after --mixed, \
         d1,d2 (the differential two-port).",
    ),
    opt(
        "--from",
        "F",
        Comp::Free,
        "Start of the frequency range that is reported and exported, Hz.",
    ),
    opt("--to", "F", Comp::Free, "End of the frequency range, Hz."),
];

const QUANTITIES: &[Opt] = &[
    opt(
        "--at",
        "F",
        Comp::Free,
        "Print every quantity at the data point next to F (list or repeated).",
    )
    .multi(),
    opt(
        "--gs",
        "MAG,DEG",
        Comp::Free,
        "Reflection coefficient of the source for the gains and the noise figure. Default: 0.",
    ),
    opt(
        "--gl",
        "MAG,DEG",
        Comp::Free,
        "Reflection coefficient of the load for the gains. Default: 0.",
    ),
    opt(
        "--noise-circles",
        "DB",
        Comp::Free,
        "Circles of these noise figures in dB, a list.",
    ),
];

const TDR: &[Opt] = &[
    opt(
        "--tdr",
        "PORT[,...]",
        Comp::Free,
        "The impedance over time seen from this port (1, or d1 after --mixed) and the places outside \
         target=OHM (default: the reference of the port) by more than tol=P% (10%). rise=S: edge from \
         10 to 90 % (default: the shortest that the data allows); er=X or speed=M/S: distances too; \
         end=S: last time.",
    ),
    opt(
        "--html",
        "FILE",
        Comp::File,
        "Write the picture and the places of --tdr as a page.",
    ),
];

const COMPARE: &[Opt] = &[opt(
    "--against",
    "OLD",
    Comp::File,
    "Where does the file differ from this older one? Ports are paired by name if both files name all \
     of theirs, else by number. The same means |dS| up to 1e-5 (--limit diff=V). Goes with --from, \
     --to, --json, --csv and --fail (exit 9 if they differ).",
)];

const PARTS: &[Opt] = &[
    flag(
        "--parts",
        "Table of part files (all files of a folder, or a list of files), a line for each: capacitor, \
         coil or resistor, value, ESR, ESL, resonance, and what is wrong with the file. Goes with \
         --json, --csv and --fail (exit 9 if any file has a problem).",
    ),
    opt(
        "--measured",
        "HOW",
        Comp::Values(&["series", "shunt"]),
        "How the parts of --parts were measured: between the ports, or from the line to ground. \
         Default: found from the data.",
    ),
    opt(
        "--sort",
        "KEY",
        Comp::Values(&["name", "value"]),
        "Order of --parts. Default: name.",
    ),
    flag(
        "--list",
        "Print the files of --parts as lines for a [parts] list of `fastspice opt`.",
    ),
];

const CHECKS: &[Opt] = &[
    opt(
        "--require",
        "LIST",
        Comp::Free,
        "The checks that must pass: passivity, reciprocity, symmetry, causality, or none. \
         Default: passivity,causality for a file, none for a run. All are always printed.",
    ),
    opt(
        "--limit",
        "NAME=V",
        Comp::Free,
        "Change a limit: passivity=1e-5 (largest singular value - 1), reciprocity=1e-5, \
         symmetry=1e-5 (differences of S), causality=80 (%), diff=1e-5 (|dS| of --against).",
    )
    .multi(),
    opt(
        "--symmetry",
        "PAIRS",
        Comp::Free,
        "The ports that change places in the symmetry check, e.g. 1-3,2-4. Default for two \
         ports: 1-2.",
    ),
];

const OUTPUT: &[Opt] = &[
    flag(
        "--names",
        "Print only the ports of the file (number, reference impedance, name from its comments) and \
         an X line with every port to fill in.",
    ),
    opt(
        "--export",
        "FILE",
        Comp::File,
        "Write the resulting network as a Touchstone file.",
    ),
    opt(
        "--format",
        "F",
        Comp::Values(&["ri", "ma", "db"]),
        "Number format of --export. Default: ri (exact).",
    ),
    flag(
        "--json",
        "Print the JSON document (format fastspice-analysis-1), with every quantity over \
         frequency.",
    ),
    flag("--csv", "Print every quantity over frequency as CSV."),
    flag(
        "--fail",
        "Exit 9 when a required check fails, a frequency is lost, or --tdr gives no PASS.",
    ),
    opt(
        "--z0",
        "OHM",
        Comp::Free,
        "Reference impedances of a .raw without a .net line in its .log (LTspice), one value or \
         one per port.",
    ),
    opt(
        "--steps",
        "LIST",
        Comp::Free,
        "The .step runs to analyse, a 1-based comma list. Default: all.",
    ),
    flag(
        "--no-ltspice-lib",
        "When simulating a deck, do not search the local LTspice install's libraries.",
    ),
];

/// `fastspice analyze sparam`.
pub static HELP: Help = Help {
    name: "analyze sparam",
    summary: "S-parameters: gains, stability, checks, de-embedding, mixed mode",
    usage: &[
        "analyze sparam FILE.sNp|RUN.raw[:NAME]|DECK[:NAME] [OPTIONS]",
        "analyze sparam LIB --part NAME --port PIN... [OPTIONS]",
        "analyze sparam --parts FOLDER|FILE... [OPTIONS]",
    ],
    about: "RF quantities and checks of S-parameters, from a Touchstone file or a run with .net, \
            .lin or .sp (a deck is simulated first; :NAME picks one of several networks). Prints \
            the checks and the extreme values; --at, --csv and --json give all of them.\n\n\
            Several changes are applied in this order: --deembed, --embed, --cascade, --renorm, \
            --mixed, --ports, --from/--to. The checks judge the points of the data, not what lies \
            between or beyond them.",
    positionals: &[Pos {
        name: "source",
        comp: Comp::File,
        rest: true,
    }],
    sections: &[
        Section {
            title: "A block of a library",
            opts: BLOCK,
        },
        Section {
            title: "Changes",
            opts: CHANGE,
        },
        Section {
            title: "Quantities",
            opts: QUANTITIES,
        },
        Section {
            title: "Impedance along a line",
            opts: TDR,
        },
        Section {
            title: "Comparison",
            opts: COMPARE,
        },
        Section {
            title: "Table of part files",
            opts: PARTS,
        },
        Section {
            title: "Checks",
            opts: CHECKS,
        },
        Section {
            title: "Output",
            opts: OUTPUT,
        },
    ],
    examples: &[
        (
            "analyze sparam board.s50p --names",
            "The ports of a board and the X line to wire them by name",
        ),
        (
            "analyze sparam new.s50p --against old.s50p",
            "What changed between two exports of a board",
        ),
        (
            "analyze sparam --parts capacitors --sort value",
            "C, ESR and ESL of all files of a folder",
        ),
        (
            "analyze sparam lna.s2p --at 2.4g --noise-circles 1,1.5",
            "Gain, stability and noise of an amplifier at 2.4 GHz",
        ),
        (
            "analyze sparam meas.s2p --deembed 1=cable.s2p --export dut.s2p",
            "Take a cable off port 1",
        ),
        (
            "analyze sparam filter.lib --part LCFILT",
            "The pins of a block, to write it as an S-parameter file",
        ),
        (
            "analyze sparam pair.s4p --mixed 1-3,2-4 --ports d1,d2 --csv",
            "The differential two-port of a line pair as CSV",
        ),
        (
            "analyze sparam pair.s4p --mixed 1-3,2-4 --tdr d1,target=100",
            "Where the pair leaves 100 ohm by more than 10 %",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a failed check too, unless --fail)"),
        (
            "2",
            "usage error, or a change that does not fit the network",
        ),
        (
            "4",
            "I/O error: file missing, unreadable, or without S-parameters",
        ),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        (
            "9",
            "a required check failed, --tdr gave no PASS or --against found a difference, with --fail",
        ),
    ],
    hidden: false,
    extends: None,
};

/// Exit code and message.
pub(super) type Fail = (i32, String);

// ---- quantities ----

/// A quantity over frequency: column name (with the unit) and values; NaN = does not exist.
pub type Column = (String, Vec<f64>);

/// 20 log10 |z|.
fn db20(z: C64) -> f64 {
    20.0 * fs_libm::log10(fs_libm::hypot(z.re, z.im))
}

fn deg(z: C64) -> f64 {
    fs_libm::atan2(z.im, z.re) * (180.0 / std::f64::consts::PI)
}

/// A port as it appears in names: `1`, or `d1`, `c2` for mixed-mode data.
fn port_labels(p: &NPort) -> Vec<String> {
    p.mode_labels()
        .unwrap_or_else(|| (1..=p.n()).map(|i| i.to_string()).collect())
}

fn two_port(p: &NPort) -> bool {
    p.n() == 2 && p.modes().is_empty()
}

/// All quantities of the network over its frequencies ([`NPort::f`]), for the source and load
/// reflections `gs`, `gl`. The group delay belongs to the middle between a frequency and the next
/// one, which is column `GD_f_hz`; its last value is NaN.
pub fn table(p: &NPort, gs: C64, gl: C64) -> Vec<Column> {
    let (n, points) = (p.n(), p.f().len());
    let col = |g: &dyn Fn(&[C64]) -> f64| (0..points).map(|k| g(p.at(k))).collect::<Vec<f64>>();
    let mut t: Vec<Column> = Vec::new();
    // column by column, as in the .raw: S11 S21 S12 S22
    for j in 0..n {
        for i in 0..n {
            let l = p.entry_label(i, j);
            t.push((format!("S{l}_db"), col(&|s| db20(s[i * n + j]))));
            t.push((format!("S{l}_deg"), col(&|s| deg(s[i * n + j]))));
        }
    }
    for (i, l) in port_labels(p).iter().enumerate() {
        let sii = |s: &[C64]| s[i * n + i];
        let r = p.z0()[i];
        t.push((format!("RL{l}_db"), col(&|s| -db20(sii(s)))));
        t.push((format!("VSWR{l}"), col(&|s| twoport::vswr(sii(s)))));
        t.push((
            format!("Zin{l}_re_ohm"),
            col(&|s| convert::z_in(sii(s), r).re),
        ));
        t.push((
            format!("Zin{l}_im_ohm"),
            col(&|s| convert::z_in(sii(s), r).im),
        ));
    }
    for j in 0..n {
        for i in 0..n {
            if i == j {
                continue;
            }
            let mut g = twoport::group_delay(p, i, j);
            if t.last().is_none_or(|c| !c.0.starts_with("GD")) {
                g.f.resize(points, f64::NAN);
                t.push(("GD_f_hz".into(), g.f));
            }
            g.delay.resize(points, f64::NAN);
            t.push((format!("GD{}_s", p.entry_label(i, j)), g.delay));
        }
    }
    if two_port(p) {
        let st = |g: fn(&twoport::Stability) -> f64| col(&|s| g(&twoport::stability(s)));
        t.push(("K".into(), st(|x| x.k)));
        t.push(("delta".into(), st(|x| x.delta)));
        t.push(("mu1".into(), st(|x| x.mu1)));
        t.push(("mu2".into(), st(|x| x.mu2)));
        t.push(("MSG_db".into(), st(|x| db10(x.msg))));
        t.push(("MAG_db".into(), st(|x| db10(x.mag))));
        t.push(("Gmax_db".into(), st(|x| db10(x.gmax))));
        let ga = |g: fn(&twoport::Gains) -> f64| col(&|s| db10(g(&twoport::gains(s, gs, gl))));
        t.push(("GT_db".into(), ga(|x| x.gt)));
        t.push(("GA_db".into(), ga(|x| x.ga)));
        t.push(("GP_db".into(), ga(|x| x.gp)));
        for (name, c) in [
            ("CS", source_circle as fn(&[C64]) -> _),
            ("CL", load_circle),
        ] {
            t.push((format!("{name}_re"), col(&|s| c(s).center.re)));
            t.push((format!("{name}_im"), col(&|s| c(s).center.im)));
            t.push((format!("{name}_r"), col(&|s| c(s).radius)));
            t.push((
                format!("{name}_stable_outside"),
                col(&|s| {
                    let x = c(s);
                    if x.radius.is_nan() {
                        f64::NAN
                    } else {
                        f64::from(u8::from(x.stable_outside))
                    }
                }),
            ));
        }
    }
    t
}

/// The noise quantities over the frequencies of the noise data (first value): the four noise
/// parameters, the noise figure for the source reflection `gs`, and the circles of the noise
/// figures `levels` (dB). `None` without noise data.
pub fn noise_table(p: &NPort, gs: C64, levels: &[f64]) -> Option<(Vec<f64>, Vec<Column>)> {
    if p.noise().is_empty() {
        return None;
    }
    let r1 = p.z0()[0];
    let ratio = |db: f64| fs_libm::pow(10.0, db / 10.0);
    let q: Vec<Noise> = (p.noise().iter())
        .map(|q| Noise {
            f: f64::NAN,
            fmin: ratio(q.nfmin_db),
            gopt: q.gopt,
            rn: q.rn,
        })
        .collect();
    let col = |g: &dyn Fn(&Noise) -> f64| q.iter().map(g).collect::<Vec<f64>>();
    // the direct value where there is one; nothing where the parameters do not contain the noise, or where
    // no two-port can have them
    let mut lost = p.lost_noise();
    lost.extend(p.impossible_noise().iter().map(|x| x.0));
    let own = p.matched_nf();
    let nf = |(k, q): (usize, &Noise)| match own.get(k) {
        Some(nf) if gs == C64::default() && nf.is_finite() => *nf,
        _ if lost.contains(&k) => f64::NAN,
        _ => db10(noise_factor(q, r1, gs)),
    };
    let mut t: Vec<Column> = vec![
        (
            "NFmin_db".into(),
            p.noise().iter().map(|q| q.nfmin_db).collect(),
        ),
        (
            "Gopt_mag".into(),
            col(&|q| fs_libm::hypot(q.gopt.re, q.gopt.im)),
        ),
        ("Gopt_deg".into(), col(&|q| deg(q.gopt))),
        ("Rn_ohm".into(), col(&|q| q.rn)),
        ("NF_db".into(), q.iter().enumerate().map(nf).collect()),
    ];
    for &db in levels {
        let nan = (C64::new(f64::NAN, f64::NAN), f64::NAN);
        let c: Vec<(C64, f64)> = (q.iter().enumerate())
            .map(|(k, q)| {
                let c = noise_circle(q.fmin, q.gopt, q.rn, r1, ratio(db));
                c.filter(|_| !lost.contains(&k)).unwrap_or(nan)
            })
            .collect();
        let col = |g: &dyn Fn(&(C64, f64)) -> f64| c.iter().map(g).collect::<Vec<f64>>();
        t.push((format!("CN{db}dB_re"), col(&|c| c.0.re)));
        t.push((format!("CN{db}dB_im"), col(&|c| c.0.im)));
        t.push((format!("CN{db}dB_r"), col(&|c| c.1)));
    }
    Some((p.noise().iter().map(|q| q.f).collect(), t))
}

/// Notices about the quantities: values that are infinite and delays that may be wrong.
fn quantity_notices(p: &NPort, levels: &[f64]) -> Vec<String> {
    let n = p.n();
    let mut out = Vec::new();
    let mut coarse = 0;
    for i in 0..n {
        for j in 0..n {
            if i != j {
                let c = twoport::group_delay(p, i, j).coarse;
                coarse = coarse.max(c);
            }
        }
    }
    if coarse > 0 {
        out.push(format!(
            "the phase turns by more than 90 degrees between {coarse} pair(s) of frequencies: the \
             sweep is too coarse there for the group delay"
        ));
    }
    if two_port(p) {
        let none = |k: &usize| {
            let s = p.at(*k);
            s[1] == C64::default() && s[2] != C64::default()
        };
        let c = (0..p.f().len()).filter(none).count();
        if c > 0 {
            out.push(format!(
                "S12 is 0 at {c} frequencies: K and MSG are infinite there, Gmax is the \
                 unilateral gain"
            ));
        }
    }
    let lost = p.lost_noise().len();
    if lost > 0 {
        out.push(format!(
            "NFmin, Gopt and Rn at {lost} noise frequencies do not contain the noise of this network \
             (nearly a short or a shunt at port 1: they are differences of nearly equal numbers). NF_db \
             there is the direct value for the source --gs 0, and not defined for others"
        ));
    }
    out.extend(crate::snp::impossible_noise(p));
    if p.noise().is_empty() {
        if !levels.is_empty() {
            out.push("no noise circles: the data has no noise parameters".into());
        }
    } else {
        for db in levels {
            let c = p.noise().iter().filter(|q| q.nfmin_db > *db).count();
            if c > 0 {
                out.push(format!(
                    "no source gives a noise figure of {db} dB at {c} noise frequencies (NFmin is \
                     higher)"
                ));
            }
        }
    }
    out
}

// ---- checks ----

/// The checks by name.
pub const CHECK_NAMES: [&str; 4] = ["passivity", "reciprocity", "symmetry", "causality"];

/// Limits, the checks that must pass, and the ports that change places in the symmetry check.
#[derive(Clone, Debug)]
pub struct CheckOptions {
    pub limits: Limits,
    pub symmetry_limit: f64,
    pub require: Vec<String>,
    pub partner: Option<Vec<usize>>,
}

impl Default for CheckOptions {
    fn default() -> CheckOptions {
        CheckOptions {
            limits: Limits::default(),
            symmetry_limit: 1e-5,
            require: Vec::new(),
            partner: None,
        }
    }
}

impl CheckOptions {
    /// Sets the limit `name`.
    pub fn set(&mut self, name: &str, v: f64) -> Result<(), String> {
        if !(v.is_finite() && v >= 0.0) {
            return Err(format!("limit {name}={v}: need a number >= 0"));
        }
        match name {
            "passivity" => self.limits.passivity = v,
            "reciprocity" => self.limits.reciprocity = v,
            "symmetry" => self.symmetry_limit = v,
            "causality" if v <= 100.0 => {
                self.limits.causality_pass = v;
                if self.limits.causality_warn > v {
                    self.limits.causality_warn = v;
                }
            }
            "causality" => return Err(format!("limit causality={v}: need 0 to 100 (%)")),
            _ => return Err(unknown_check(name)),
        }
        Ok(())
    }

    /// Sets the required checks.
    pub fn require(&mut self, names: &[&str]) -> Result<(), String> {
        self.require.clear();
        if names == ["none"] {
            return Ok(());
        }
        for n in names {
            if !CHECK_NAMES.contains(n) {
                return Err(unknown_check(n));
            }
            self.require.push((*n).to_string());
        }
        Ok(())
    }
}

fn unknown_check(n: &str) -> String {
    format!("unknown check '{n}': need {}", CHECK_NAMES.join(", "))
}

/// The result of one check.
#[derive(Clone, Debug)]
pub struct CheckResult {
    pub name: &'static str,
    pub value: f64,
    pub limit: f64,
    /// Worst and first failing frequency, number of failing frequencies (not for causality).
    pub at: Option<f64>,
    pub first: Option<f64>,
    pub count: usize,
    pub verdict: Verdict,
    pub required: bool,
    /// What the verdict says about the network.
    pub text: String,
}

impl CheckResult {
    /// False if the check is required and not met. An undecided causality indicator does not
    /// count against the data.
    pub fn ok(&self) -> bool {
        !self.required
            || match self.verdict {
                Verdict::Fail => false,
                Verdict::Undecided => self.name == "causality",
                Verdict::Pass | Verdict::Warn => true,
            }
    }

    fn word(&self) -> &'static str {
        match self.verdict {
            Verdict::Pass => "pass",
            Verdict::Warn => "warn",
            Verdict::Fail => "fail",
            Verdict::Undecided => "undecided",
        }
    }

    fn json(&self) -> String {
        Obj::new()
            .str("name", self.name)
            .num("value", self.value)
            .num("limit", self.limit)
            .opt("f", self.at)
            .opt("f_first", self.first)
            .int("points_failed", self.count)
            .str("verdict", self.word())
            .bool("required", self.required)
            .bool("ok", self.ok())
            .str("text", &self.text)
            .finish()
    }
}

/// Runs the checks. The symmetry check is left out for more than two ports without `partner`, and
/// for ports with different reference impedances; it is an error then to require it.
pub fn check(p: &NPort, o: &CheckOptions) -> Result<Vec<CheckResult>, String> {
    let r = fs_sparam::check::check(p, &o.limits);
    let f = |k: Option<usize>| k.map(|k| p.f()[k]);
    let make = |name: &'static str, x: &PerFrequency, limit: f64, yes: &str, no: &str| {
        let text = match x.verdict {
            Verdict::Undecided => "no finite data".to_string(),
            Verdict::Fail => format!("{no} at {} of {} points", x.count, p.f().len()),
            _ => format!("{yes} at every point"),
        };
        CheckResult {
            name,
            value: x.value,
            limit,
            at: f(x.worst),
            first: f(x.first),
            count: x.count,
            verdict: x.verdict,
            required: o.require.iter().any(|r| r == name),
            text,
        }
    };
    let mut out = vec![
        make(
            "passivity",
            &r.passivity,
            o.limits.passivity,
            "passive",
            "active (gives power)",
        ),
        make(
            "reciprocity",
            &r.reciprocity,
            o.limits.reciprocity,
            "reciprocal",
            "not reciprocal",
        ),
    ];
    let must = o.require.iter().any(|r| r == "symmetry");
    let partner = o
        .partner
        .clone()
        .or_else(|| two_port(p).then(|| vec![1, 0]));
    match partner.map(|q| p.symmetry(&q, o.symmetry_limit)) {
        Some(Ok(s)) => out.push(make(
            "symmetry",
            &s,
            o.symmetry_limit,
            "symmetric",
            "not symmetric",
        )),
        Some(Err(e)) if must || o.partner.is_some() => return Err(e.msg),
        None if must => {
            return Err(
                "the symmetry check of this network needs the ports that change places, e.g. \
                 --symmetry 1-3,2-4"
                    .into(),
            );
        }
        _ => {}
    }
    let c = &r.causality;
    out.push(CheckResult {
        name: "causality",
        value: c.value,
        limit: o.limits.causality_pass,
        at: None,
        first: None,
        count: 0,
        verdict: c.verdict,
        required: o.require.iter().any(|r| r == "causality"),
        text: match (c.verdict, c.worst) {
            (Verdict::Undecided, Some(_)) => format!(
                "not decided: the frequency steps or the noise hide the rotation of {} of {} \
                 S-parameters; the value is the lowest of the others",
                c.undecided,
                p.n() * p.n()
            ),
            (Verdict::Undecided, _) => {
                "not decided: too few points, or the frequency steps or the noise hide the rotation"
                    .into()
            }
            (v, w) => {
                let (i, j) = w.unwrap_or((0, 0));
                let says = match v {
                    Verdict::Pass => "looks causal",
                    Verdict::Warn => "doubtful",
                    _ => "looks not causal",
                };
                let quiet = match c.quiet {
                    0 => String::new(),
                    k => format!("; {k} S-parameters below 1e-5 do not count"),
                };
                format!(
                    "{says} (share of clockwise rotation in %, lowest for S{}; an indicator, not a \
                     proof{quiet})",
                    p.entry_label(i, j)
                )
            }
        },
    });
    Ok(out)
}

/// The checks as a JSON object.
pub fn checks_json(c: &[CheckResult]) -> String {
    Obj::new()
        .str("scope", "the points of the data only")
        .bool("ok", c.iter().all(CheckResult::ok))
        .raw("list", arr(c.iter().map(CheckResult::json)))
        .finish()
}

// ---- arguments ----

/// `1-3,2-4,5` as logical ports (1-based text, 0-based result).
pub fn parse_pairs(v: &str) -> Result<Vec<Pairing>, String> {
    let bad = || format!("{v}: need pairs of port numbers, e.g. 1-3,2-4");
    let port = |s: &str| match s.trim().parse::<usize>() {
        Ok(i) if i >= 1 => Ok(i - 1),
        _ => Err(bad()),
    };
    v.split(',')
        .map(|p| match p.split_once('-') {
            Some((a, b)) => Ok(Pairing::Pair(port(a)?, port(b)?)),
            None => Ok(Pairing::Single(port(p)?)),
        })
        .collect()
}

/// The exchange of ports for the symmetry check of `n` ports: `1-3,2-4`; ports not named keep
/// their place.
pub fn parse_partner(v: &str, n: usize) -> Result<Vec<usize>, String> {
    let mut out: Vec<usize> = (0..n).collect();
    let mut used = vec![false; n];
    for p in parse_pairs(v)? {
        let (a, b) = match p {
            Pairing::Pair(a, b) => (a, b),
            Pairing::Single(a) => (a, a),
        };
        for (i, q) in [(a, b), (b, a)] {
            if i >= n || (used[i] && a != b) {
                return Err(format!(
                    "{v}: port {} does not exist or is named twice (the network has {n} ports)",
                    i + 1
                ));
            }
            used[i] = true;
            out[i] = q;
        }
    }
    Ok(out)
}

/// A list of ports of `p`: numbers, or labels of modes (`d1`), to 0-based indices.
pub fn parse_ports(v: &str, p: &NPort) -> Result<Vec<usize>, String> {
    let labels = port_labels(p);
    v.split(',')
        .map(|t| {
            let t = t.trim();
            (labels.iter().position(|l| l.eq_ignore_ascii_case(t)))
                .ok_or_else(|| format!("no port {t}: the network has {}", labels.join(", ")))
        })
        .collect()
}

/// A list of reference impedances for `n` ports; one value stands for all.
fn spread(v: &[f64], n: usize) -> Vec<f64> {
    if v.len() == 1 {
        vec![v[0]; n]
    } else {
        v.to_vec()
    }
}

/// `ports=file[:outer-inner]`.
#[derive(Clone, Debug, PartialEq)]
struct FixtureArg {
    ports: Vec<usize>,
    file: String,
    outer: Vec<usize>,
    inner: Vec<usize>,
}

/// The port map at the end of `file:1,2-3,4`, 0-based.
fn port_map(v: &str) -> Option<(&str, Vec<usize>, Vec<usize>)> {
    let (file, map) = v.rsplit_once(':')?;
    let (a, b) = map.split_once('-')?;
    let list = |s: &str| -> Option<Vec<usize>> {
        s.split(',')
            .map(|x| x.parse::<usize>().ok()?.checked_sub(1))
            .collect()
    };
    Some((file, list(a)?, list(b)?))
}

fn fixture_arg(o: &str, v: &str) -> Result<FixtureArg, Fail> {
    let form = || {
        usage(format!(
            "{o} {v}: need PORT=FILE, e.g. 1=cable.s2p, or 1,2=fixture.s4p:1,2-3,4"
        ))
    };
    let (p, rest) = v.split_once('=').ok_or_else(form)?;
    let ports: Option<Vec<usize>> = p
        .split(',')
        .map(|x| x.trim().parse::<usize>().ok()?.checked_sub(1))
        .collect();
    let ports = ports.ok_or_else(form)?;
    if let Some((file, outer, inner)) = port_map(rest) {
        return Ok(FixtureArg {
            ports,
            file: file.to_string(),
            outer,
            inner,
        });
    }
    if ports.len() > 1 {
        return Err(usage(format!(
            "{o} {v}: say which ports of the file are outside and which are at the device, e.g. \
             {rest}:1,2-3,4 (two port orders are in use, a wrong guess would not be visible)"
        )));
    }
    if rest.is_empty() {
        return Err(form());
    }
    Ok(FixtureArg {
        ports,
        file: rest.to_string(),
        outer: vec![0],
        inner: vec![1],
    })
}

#[derive(Debug)]
struct Args {
    source: String,
    block: block::Args,
    z0: Option<Vec<f64>>,
    steps: Option<Vec<usize>>,
    deembed: Vec<FixtureArg>,
    embed: Vec<FixtureArg>,
    cascade: Vec<(String, bool)>,
    renorm: Option<Vec<f64>>,
    mixed: Option<Vec<Pairing>>,
    ports: Option<String>,
    from: f64,
    to: f64,
    at: Vec<f64>,
    gs: C64,
    gl: C64,
    noise_circles: Vec<f64>,
    check: CheckOptions,
    require_set: bool,
    symmetry: Option<String>,
    against: Option<String>,
    diff: Option<f64>,
    tdr: Option<Spec>,
    html: Option<PathBuf>,
    export: Option<PathBuf>,
    format: Format,
    names: bool,
    json: bool,
    csv: bool,
    fail: bool,
    ltspice_lib: bool,
}

fn list(v: &str, o: &str) -> Result<Vec<f64>, Fail> {
    v.split(',').map(|x| num(x.trim(), o)).collect()
}

fn ohms(v: &str, o: &str) -> Result<Vec<f64>, Fail> {
    let l = list(v, o)?;
    match l.iter().find(|r| **r <= 0.0) {
        Some(r) => Err(usage(format!("{o} {r}: a reference impedance must be > 0"))),
        None => Ok(l),
    }
}

/// `MAG,DEG` of a passive termination.
fn reflection(v: &str, o: &str) -> Result<C64, Fail> {
    match list(v, o)?[..] {
        [m, a] if (0.0..1.0).contains(&m) => {
            let (s, c) = fs_libm::sincos(a * (std::f64::consts::PI / 180.0));
            Ok(C64::new(m * c, m * s))
        }
        _ => Err(usage(format!(
            "{o} {v}: need MAG,DEG with 0 <= MAG < 1, e.g. 0.3,-45"
        ))),
    }
}

fn parse(args: &[String]) -> Result<Option<Args>, Fail> {
    let zero = C64::new(0.0, 0.0);
    let mut a = Args {
        source: String::new(),
        block: block::Args::default(),
        z0: None,
        steps: None,
        deembed: vec![],
        embed: vec![],
        cascade: vec![],
        renorm: None,
        mixed: None,
        ports: None,
        from: 0.0,
        to: f64::INFINITY,
        at: vec![],
        gs: zero,
        gl: zero,
        noise_circles: vec![],
        check: CheckOptions::default(),
        require_set: false,
        symmetry: None,
        against: None,
        diff: None,
        tdr: None,
        html: None,
        export: None,
        format: Format::Ri,
        names: false,
        json: false,
        csv: false,
        fail: false,
        ltspice_lib: true,
    };
    let mut source = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = || {
            it.next()
                .map(String::as_str)
                .ok_or_else(|| usage(format!("{s} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--deembed" => a.deembed.push(fixture_arg(s, val()?)?),
            "--embed" => a.embed.push(fixture_arg(s, val()?)?),
            "--cascade" => {
                let v = val()?;
                a.cascade.push(match port_map(v) {
                    Some((f, o, i)) if o == [0] && i == [1] => (f.to_string(), false),
                    Some((f, o, i)) if o == [1] && i == [0] => (f.to_string(), true),
                    Some(_) => {
                        return Err(usage(format!(
                            "--cascade {v}: a two-port has the ports 1-2 or 2-1; for more ports \
                             use --embed"
                        )));
                    }
                    None => (v.to_string(), false),
                });
            }
            "--renorm" => a.renorm = Some(ohms(val()?, s)?),
            "--mixed" => {
                a.mixed = Some(parse_pairs(val()?).map_err(|e| usage(format!("{s} {e}")))?);
            }
            "--part" | "--port" | "--pin" | "--param" | "--points" => a.block.take(s, val()?)?,
            "--ports" => a.ports = Some(val()?.to_string()),
            "--from" => a.from = num(val()?, s)?,
            "--to" => a.to = num(val()?, s)?,
            "--at" => a.at.extend(list(val()?, s)?),
            "--gs" => a.gs = reflection(val()?, s)?,
            "--gl" => a.gl = reflection(val()?, s)?,
            "--noise-circles" => a.noise_circles = list(val()?, s)?,
            "--require" => {
                let names: Vec<&str> = val()?.split(',').map(str::trim).collect();
                a.check.require(&names).map_err(usage)?;
                a.require_set = true;
            }
            "--limit" => {
                for p in val()?.split(',') {
                    let (n, v) = p
                        .split_once('=')
                        .ok_or_else(|| usage(format!("--limit {p}: need NAME=VALUE")))?;
                    let v = num(v.trim(), s)?;
                    if n.trim() == "diff" && v >= 0.0 {
                        a.diff = Some(v);
                    } else {
                        a.check.set(n.trim(), v).map_err(usage)?;
                    }
                }
            }
            "--symmetry" => {
                let v = val()?;
                parse_pairs(v).map_err(|e| usage(format!("{s} {e}")))?;
                a.symmetry = Some(v.to_string());
            }
            "--against" => a.against = Some(val()?.to_string()),
            "--tdr" => a.tdr = Some(Spec::parse(val()?).map_err(|e| usage(format!("{s} {e}")))?),
            "--html" => a.html = Some(PathBuf::from(val()?)),
            "--export" => a.export = Some(PathBuf::from(val()?)),
            "--format" => {
                let v = val()?;
                a.format = crate::snp::format(v)
                    .ok_or_else(|| usage(format!("--format {v}: need ri, ma or db")))?;
            }
            "--z0" => a.z0 = Some(ohms(val()?, s)?),
            "--steps" => {
                let v = val()?;
                let l: Option<Vec<usize>> = v
                    .split(',')
                    .map(|p| p.trim().parse().ok().filter(|i| *i >= 1))
                    .collect();
                a.steps =
                    Some(l.ok_or_else(|| usage(format!("--steps {v}: need 1-based run numbers")))?);
            }
            "--parts" | "--measured" | "--sort" | "--list" => {
                return Err(usage(format!("{s} goes with --parts")));
            }
            "--names" => a.names = true,
            "--json" => a.json = true,
            "--csv" => a.csv = true,
            "--fail" => a.fail = true,
            "--no-ltspice-lib" => a.ltspice_lib = false,
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p if source.is_none() => source = Some(p.to_string()),
            p => {
                return Err(usage(format!(
                    "one file, run or deck per call, got also {p}"
                )));
            }
        }
    }
    a.source = source.ok_or_else(|| usage("no Touchstone file, .raw file or deck given"))?;
    if a.names && args.len() > 2 {
        return Err(usage("--names takes a file and no other option"));
    }
    if a.json && a.csv {
        return Err(usage("--json and --csv exclude each other"));
    }
    if a.html.is_some() && a.tdr.is_none() {
        return Err(usage("--html is the page of --tdr, e.g. --tdr 1,target=50"));
    }
    if a.csv && a.tdr.is_some() {
        return Err(usage(
            "--csv has the quantities over frequency; --tdr goes with --json",
        ));
    }
    if a.against.is_some() {
        const WITH: [&str; 8] = [
            "--against",
            "--from",
            "--to",
            "--limit",
            "--json",
            "--csv",
            "--fail",
            "--no-ltspice-lib",
        ];
        let own = args
            .iter()
            .find(|s| s.starts_with("--") && !WITH.contains(&s.as_str()));
        if let Some(o) = own {
            return Err(usage(format!(
                "{o} does not go with --against: write the changed network with --export first"
            )));
        }
    } else if a.diff.is_some() {
        return Err(usage("--limit diff= is the limit of --against"));
    }
    if a.from > a.to {
        return Err(usage("--from is above --to"));
    }
    Ok(Some(a))
}

// ---- input ----

/// One network of the input.
#[derive(Clone)]
pub(super) struct Input {
    pub net: NPort,
    /// Name in the vectors of a run; `None` for a file.
    pub network: Option<String>,
    /// 1-based `.step` run.
    pub step: usize,
    pub label: Option<String>,
}

pub(super) struct Loaded {
    pub nets: Vec<Input>,
    pub is_file: bool,
}

pub(super) fn is_touchstone(p: &Path) -> bool {
    ports_from_name(&p.to_string_lossy()).is_some()
        || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ts"))
}

/// `run.raw:v1` as path and network name; a path that exists is taken as it is.
fn split_name(v: &str) -> (&str, Option<&str>) {
    if !Path::new(v).exists() {
        if let Some((head, tail)) = v.rsplit_once(':') {
            let p = Path::new(head);
            if !tail.is_empty() && !tail.contains(['/', '\\']) && (p.exists() || is_raw(p)) {
                return (head, Some(tail));
            }
        }
    }
    (v, None)
}

/// The `.net` lines a run of fastspice has in its log, made for a `.raw` that has the S vectors
/// only: from the names of the vectors and the given impedances.
fn port_lines(plot: &fs_out::Plot, plots: usize, z0: &[f64]) -> Result<String, String> {
    let lower: Vec<String> = plot.names.iter().map(|n| n.to_lowercase()).collect();
    let mut out = String::new();
    for l in &lower {
        let rest = l.strip_prefix("s11(").or_else(|| l.strip_prefix("s1_1("));
        let Some(source) = rest.and_then(|r| r.strip_suffix(')')) else {
            continue;
        };
        let sep = if l.starts_with("s1_") { "_" } else { "" };
        let n = (1..)
            .take_while(|i| lower.contains(&format!("s{i}{sep}{i}({source})")))
            .count();
        let z = spread(z0, n);
        if z.len() != n {
            return Err(format!(
                "--z0: {} values for the {n} ports of {source}",
                z.len()
            ));
        }
        let ports: Vec<String> = (z.iter().enumerate())
            .map(|(i, z)| format!("{0} port{0} {z:?}", i + 1))
            .collect();
        let line = format!(".net {source}: {n} ports: {} ohm\n", ports.join(", "));
        out.push_str(&line.repeat(plots));
    }
    Ok(out)
}

/// Loads the networks of a Touchstone file, a `.raw` or a deck.
pub(super) fn load(
    spec: &str,
    z0: Option<&[f64]>,
    lib: bool,
    err: &mut String,
) -> Result<Loaded, Fail> {
    let (path, name) = split_name(spec);
    let path = Path::new(path);
    let io = |p: &Path, e: &dyn std::fmt::Display| (4, format!("{}: {e}", p.display()));
    if is_touchstone(path) {
        if z0.is_some() {
            return Err(usage(
                "--z0: a Touchstone file states its reference impedances; use --renorm to convert",
            ));
        }
        let bytes = std::fs::read(path).map_err(|e| io(path, &e))?;
        let o = ReadOptions {
            ports: ports_from_name(&path.to_string_lossy()),
            ..ReadOptions::default()
        };
        let t = fs_sparam::touchstone::read_with(&bytes, &o).map_err(|e| io(path, &e))?;
        for n in &t.notices {
            let line = match n.line {
                0 => String::new(),
                l => format!("line {l}: "),
            };
            let level = if n.warning { "WARNING: " } else { "" };
            let _ = writeln!(
                err,
                "fastspice analyze: {level}{}: {line}{}",
                path.display(),
                n.msg
            );
        }
        let last = t.net.f().last().copied().unwrap_or(0.0);
        if let Some(text) = fs_dev::snptran::wrong_unit(last) {
            let _ = writeln!(
                err,
                "fastspice analyze: WARNING: {}: {text}",
                path.display()
            );
        }
        let one = Input {
            net: t.net,
            network: None,
            step: 1,
            label: None,
        };
        return Ok(Loaded {
            nets: vec![one],
            is_file: true,
        });
    }
    let raw = if is_raw(path) {
        path.to_path_buf()
    } else {
        // `simulate` has written the message
        simulate(path, lib, err).map_err(|c| (c, String::new()))?
    };
    let bytes = std::fs::read(&raw).map_err(|e| io(&raw, &e))?;
    let rf = fs_out::raw::read_raw(&bytes).map_err(|e| io(&raw, &e))?;
    let log = std::fs::read(raw.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let mut nets = crate::snp::networks(&rf.plots, &log).map_err(|e| io(&raw, &e))?;
    let has_s = (rf.plots.first()).is_some_and(|p| {
        (p.names.iter()).any(|n| {
            let n = n.to_lowercase();
            n.starts_with("s11(") || n.starts_with("s1_1(")
        })
    });
    if !nets.is_empty() {
        if z0.is_some() {
            return Err(usage(
                "--z0: the .log of the run states the reference impedances; use --renorm to convert",
            ));
        }
    } else if has_s {
        let Some(z0) = z0 else {
            return Err(usage(format!(
                "{}: its .log does not state the reference impedances of the ports; give them \
                 with --z0, e.g. --z0 50 or --z0 50,75",
                raw.display()
            )));
        };
        let lines = port_lines(&rf.plots[0], rf.plots.len(), z0).map_err(usage)?;
        nets = crate::snp::networks(&rf.plots, &lines).map_err(|e| io(&raw, &e))?;
    } else {
        return Err((
            4,
            format!(
                "{}: no S-parameters in the run (it needs .net, .lin or .sp with an .ac sweep)",
                raw.display()
            ),
        ));
    }
    if (rf.plots.first()).is_some_and(|p| p.kind == fs_out::plot::AnalysisKind::Hb) {
        let _ = writeln!(
            err,
            "fastspice analyze: WARNING: {}: {}",
            raw.display(),
            fs_sparam::touchstone::LARGE_SIGNAL_WARNING
        );
        // (without the .log the levels are not known)
        for n in nets.iter_mut().filter(|n| n.net.large_signal().is_empty()) {
            let line = format!("{}, levels not known", fs_sparam::touchstone::LARGE_SIGNAL);
            n.net = n.net.clone().with_large_signal(vec![line]);
        }
    }
    if let Some(name) = name {
        let mut all: Vec<String> = nets.iter().map(|n| n.source.clone()).collect();
        nets.retain(|n| n.source.eq_ignore_ascii_case(name));
        if nets.is_empty() {
            all.dedup();
            all.sort();
            all.dedup();
            return Err(usage(format!(
                "no network {name} in {}: it has {}",
                raw.display(),
                all.join(", ")
            )));
        }
    }
    let labels = crate::rawsel::labels_if_stepped(&raw, rf.plots.len());
    let nets = nets
        .into_iter()
        .map(|n| {
            // a run may state noise waves instead of the four parameters
            let net = if n.net.noise().is_empty() && n.net.noise_figures().is_some() {
                n.net.tabulate_noise()
            } else {
                Ok(n.net)
            };
            let net = net.map_err(|e| (4, e.to_string()))?;
            // large-signal S-parameters: many `.step` points make one network
            let label = match net.large_signal() {
                [] => labels.as_ref().and_then(|l| l.get(n.step).cloned()),
                l => l
                    .iter()
                    .find_map(|l| l.strip_prefix("step: "))
                    .map(String::from),
            };
            Ok(Input {
                net,
                network: Some(n.source),
                step: n.step + 1,
                label,
            })
        })
        .collect::<Result<Vec<_>, Fail>>()?;
    Ok(Loaded {
        nets,
        is_file: false,
    })
}

/// A fixture or the next part of a chain: exactly one network.
fn load_one(spec: &str, lib: bool, err: &mut String) -> Result<NPort, Fail> {
    let mut l = load(spec, None, lib, err)?;
    if l.nets.len() != 1 {
        return Err(usage(format!(
            "{spec}: has {} networks or .step runs, need one (name a network with {spec}:NAME)",
            l.nets.len()
        )));
    }
    Ok(l.nets.remove(0).net)
}

// ---- the analysis ----

struct RunReport {
    step: usize,
    label: Option<String>,
    network: Option<String>,
    net: NPort,
    checks: Vec<CheckResult>,
    /// De-embedding: largest amplification, its frequency, lost frequencies.
    fixture: Option<(f64, f64, usize)>,
    table: Vec<Column>,
    noise: Option<(Vec<f64>, Vec<Column>)>,
    tdr: Option<Tdr>,
    notices: Vec<String>,
}

impl RunReport {
    fn ok(&self) -> bool {
        self.checks.iter().all(CheckResult::ok)
            && self.fixture.is_none_or(|x| x.2 == 0)
            && self.tdr.as_ref().is_none_or(Tdr::ok)
    }
}

/// The networks the changes need, loaded once.
struct Parts {
    deembed: Vec<NPort>,
    embed: Vec<NPort>,
    cascade: Vec<NPort>,
}

fn fixtures<'a>(args: &'a [FixtureArg], nets: &'a [NPort]) -> Vec<Fixture<'a>> {
    (args.iter().zip(nets))
        .map(|(a, net)| Fixture {
            ports: &a.ports,
            net,
            outer: &a.outer,
            inner: &a.inner,
        })
        .collect()
}

fn analyze(input: Input, a: &Args, parts: &Parts) -> Result<RunReport, String> {
    let mut p = input.net;
    let mut notices = Vec::new();
    let mut fixture = None;
    let had_noise = !p.noise().is_empty();
    let mut renorm_lost = 0;
    let e = |x: fs_sparam::Error| x.to_string();
    if !a.deembed.is_empty() {
        let d = fs_sparam::deembed::deembed(&p, &fixtures(&a.deembed, &parts.deembed))
            .map_err(|x| format!("--deembed: {x}"))?;
        let (mut top, mut at) = (0.0, f64::NAN);
        for (x, f) in d.amplification.iter().zip(d.net.f()) {
            if *x > top {
                (top, at) = (*x, *f);
            }
        }
        if d.lost > 0 {
            notices.push(format!(
                "{} frequencies are lost: the fixtures transmit (almost) nothing there",
                d.lost
            ));
        } else if top > 100.0 {
            notices.push(format!(
                "removing the fixtures enlarges errors of the data up to {top:.3e} times (at \
                 {at:e} Hz)"
            ));
        }
        fixture = Some((top, at, d.lost));
        p = d.net;
    }
    if !a.embed.is_empty() {
        p = fs_sparam::embed::embed(&p, &fixtures(&a.embed, &parts.embed))
            .map_err(|x| format!("--embed: {x}"))?;
    }
    for q in &parts.cascade {
        p = fs_sparam::embed::cascade(&p, q).map_err(|x| format!("--cascade: {x}"))?;
    }
    if let Some(r) = &a.renorm {
        if !p.modes().is_empty() {
            p.line_z0().map_err(e)?;
        }
        let q = p
            .renormalize(&spread(r, p.n()))
            .map_err(|x| format!("--renorm: {x}"))?;
        renorm_lost = p.noise().len() - q.noise().len();
        if renorm_lost > 0 {
            notices.push(format!("--renorm: {}", crate::snp::lost_noise(renorm_lost)));
        }
        p = q;
    }
    if let Some(m) = &a.mixed {
        p = p.mixed(m).map_err(|x| format!("--mixed: {x}"))?;
    }
    if let Some(l) = &a.ports {
        let l = parse_ports(l, &p).map_err(|x| format!("--ports: {x}"))?;
        p = p.select(&l).map_err(|x| format!("--ports: {x}"))?;
    }
    if had_noise && renorm_lost == 0 && p.noise().is_empty() {
        notices.push(
            "the noise parameters belong to the original two-port and are not carried over".into(),
        );
    }
    p = p.window(a.from, a.to).map_err(e)?;
    if p.f().is_empty() {
        return Err("no data between --from and --to".into());
    }
    let bad = (0..p.f().len())
        .filter(|&k| {
            p.at(k)
                .iter()
                .any(|x| !(x.re.is_finite() && x.im.is_finite()))
        })
        .count();
    if bad > 0 && fixture.is_none_or(|x| x.2 == 0) {
        notices.push(format!("S does not exist at {bad} frequencies"));
    }
    let mut co = a.check.clone();
    if let Some(s) = &a.symmetry {
        co.partner = Some(parse_partner(s, p.n()).map_err(|x| format!("--symmetry {x}"))?);
    }
    let checks = check(&p, &co)?;
    let tdr = (a.tdr.as_ref())
        .map(|s| Tdr::new(&p, s).map_err(|x| format!("--tdr {}: {x}", s.port)))
        .transpose()?;
    notices.extend(tdr.iter().flat_map(Tdr::notices));
    notices.extend(quantity_notices(&p, &a.noise_circles));
    for f in &a.at {
        let g = p.f()[nearest(p.f(), *f)];
        if (g - f).abs() > 1e-9 * f.abs() {
            notices.push(format!(
                "--at {f:e}: the nearest point of the data is {g:e} Hz (no interpolation)"
            ));
        }
    }
    Ok(RunReport {
        step: input.step,
        label: input.label,
        network: input.network,
        checks,
        fixture,
        table: table(&p, a.gs, a.gl),
        noise: noise_table(&p, a.gs, &a.noise_circles),
        tdr,
        notices,
        net: p,
    })
}

/// Index of the value of the rising `f` next to `x`.
fn nearest(f: &[f64], x: f64) -> usize {
    let mut best = 0;
    for (k, v) in f.iter().enumerate() {
        if (v - x).abs() < (f[best] - x).abs() {
            best = k;
        }
    }
    best
}

/// Smallest and largest value of a column with their frequencies; an infinite one counts (a notch, a
/// full reflection), NaN does not.
fn extremes(f: &[f64], v: &[f64]) -> Option<[f64; 4]> {
    let mut r: Option<[f64; 4]> = None;
    for (f, x) in f.iter().zip(v) {
        if x.is_nan() {
            continue;
        }
        let r = r.get_or_insert([*x, *f, *x, *f]);
        if *x < r[0] {
            (r[0], r[1]) = (*x, *f);
        }
        if *x > r[2] {
            (r[2], r[3]) = (*x, *f);
        }
    }
    r
}

/// The frequencies of column `name` of `t`: `f`, for a group delay the middles between them.
fn axis<'a>(name: &str, f: &'a [f64], t: &'a [Column]) -> &'a [f64] {
    let delay = || t.iter().find(|c| c.0 == "GD_f_hz").map(|c| &c.1[..]);
    if name.starts_with("GD") {
        delay().unwrap_or(f)
    } else {
        f
    }
}

// ---- output ----

/// Which extremes of a column the text shows: (smallest, largest).
fn shown(name: &str) -> (bool, bool) {
    let digit = |p: &str| {
        name.strip_prefix(p)
            .is_some_and(|r| r.starts_with(|c: char| c.is_ascii_digit() || "dcs".contains(c)))
    };
    if digit("S") && name.ends_with("_db") || digit("GD") {
        (true, true)
    } else if digit("RL") || matches!(name, "K" | "mu1" | "mu2" | "NFmin_db") {
        (true, false)
    } else if digit("VSWR") || name == "Gmax_db" {
        (false, true)
    } else {
        (false, false)
    }
}

fn text(r: &RunReport, a: &Args, several: bool, out: &mut String) {
    let p = &r.net;
    let f = p.f();
    if several {
        let step = r.label.clone().unwrap_or_else(|| format!("run {}", r.step));
        let net = r
            .network
            .as_ref()
            .map_or(String::new(), |n| format!(" {n}"));
        let _ = writeln!(out, ".step {step}{net}");
    }
    let labels = port_labels(p);
    let ports: Vec<String> = (labels.iter().enumerate())
        .map(|(i, l)| match p.names().get(i) {
            Some(n) if n != l => format!("{l} {n} {}", p.z0()[i]),
            _ => format!("{l} {}", p.z0()[i]),
        })
        .collect();
    let _ = writeln!(out, "ports: {} ohm", ports.join(", "));
    let _ = writeln!(
        out,
        "points: {} from {:e} to {:e} Hz",
        f.len(),
        f[0],
        f[f.len() - 1]
    );
    let _ = writeln!(
        out,
        "noise parameters: {}",
        match p.noise().len() {
            0 => "none".to_string(),
            n => format!("{n} points"),
        }
    );
    let _ = writeln!(
        out,
        "checks at the points of the data (nothing between them):"
    );
    for c in &r.checks {
        let at = c.at.map_or(String::new(), |f| format!(" AT {f:e}"));
        let v = match (c.required, c.ok(), c.verdict) {
            (false, ..) | (true, true, Verdict::Undecided) => "",
            (true, true, _) => ", PASS",
            (true, false, _) => ", FAIL",
        };
        let _ = writeln!(
            out,
            "  {}={:e}{at} (limit {:e}): {}{v}",
            c.name, c.value, c.limit, c.text
        );
    }
    if let Some((top, at, lost)) = r.fixture {
        let _ = writeln!(
            out,
            "fixtures removed: errors grow up to {top:e} times (AT {at:e}), {lost} frequencies lost"
        );
    }
    if let Some(t) = &r.tdr {
        for l in t.lines() {
            let _ = writeln!(out, "{l}");
        }
        // the extreme values over frequency are another question
        if a.at.is_empty() {
            return;
        }
    }
    if two_port(p) {
        let mu = &r.table.iter().find(|c| c.0 == "mu1").expect("mu1").1;
        let c = mu.iter().filter(|m| **m > 1.0).count();
        let _ = writeln!(
            out,
            "unconditionally stable (mu1 > 1) at {c} of {} points",
            f.len()
        );
    }
    let mut lines = |f: &[f64], t: &[Column]| {
        for (name, v) in t {
            let f = axis(name, f, t);
            let (lo, hi) = shown(name);
            let Some(x) = extremes(f, v) else { continue };
            if lo {
                let _ = writeln!(out, "min {name}={:e} AT {:e}", x[0], x[1]);
            }
            if hi {
                let _ = writeln!(out, "max {name}={:e} AT {:e}", x[2], x[3]);
            }
        }
    };
    lines(f, &r.table);
    if let Some((nf, t)) = &r.noise {
        lines(nf, t);
    }
    let row = |out: &mut String, k: usize, t: &[Column]| {
        for (name, v) in t {
            let _ = if v[k].is_nan() {
                writeln!(out, "  {name}: not defined")
            } else {
                writeln!(out, "  {name}={:e}", v[k])
            };
        }
    };
    for x in &a.at {
        let k = nearest(f, *x);
        let _ = writeln!(out, "AT {:e} Hz:", f[k]);
        row(out, k, &r.table);
        if let Some((nf, t)) = &r.noise {
            let k = nearest(nf, *x);
            let _ = writeln!(out, "noise AT {:e} Hz:", nf[k]);
            row(out, k, t);
        }
    }
}

fn columns_json(f: &[f64], t: &[Column]) -> String {
    let nums = |v: &[f64]| arr(v.iter().map(|x| jnum(*x)));
    let mut o = Obj::new().raw("f_hz", nums(f));
    for (n, v) in t {
        o = o.raw(n, nums(v));
    }
    o.finish()
}

fn run_json(r: &RunReport) -> String {
    let p = &r.net;
    let f = p.f();
    let ports = port_labels(p).into_iter().enumerate().map(|(i, l)| {
        Obj::new()
            .str("port", &l)
            .opt_str("name", p.names().get(i).map(String::as_str))
            .num("z0", p.z0()[i])
            .finish()
    });
    let mut range = Obj::new();
    for (n, v) in &r.table {
        if shown(n) != (false, false) {
            if let Some(x) = extremes(axis(n, f, &r.table), v) {
                range = range.raw(
                    n,
                    Obj::new()
                        .num("min", x[0])
                        .num("f_min", x[1])
                        .num("max", x[2])
                        .num("f_max", x[3])
                        .finish(),
                );
            }
        }
    }
    let mut o = Obj::new()
        .int("step", r.step)
        .opt_str("label", r.label.as_deref())
        .opt_str("network", r.network.as_deref())
        .str("status", "ok")
        .raw("ports", arr(ports))
        .int("points", f.len())
        .num("f_min", f[0])
        .num("f_max", f[f.len() - 1])
        .raw("checks", checks_json(&r.checks));
    if let Some((top, at, lost)) = r.fixture {
        o = o.raw(
            "deembed",
            Obj::new()
                .num("max_amplification", top)
                .num("f", at)
                .int("lost_points", lost)
                .finish(),
        );
    }
    if let Some(t) = &r.tdr {
        o = o.raw("tdr", t.json());
    }
    o.raw("range", range.finish())
        .raw("data", columns_json(f, &r.table))
        .raw(
            "noise",
            (r.noise.as_ref()).map_or("null".into(), |(f, t)| columns_json(f, t)),
        )
        .raw(
            "notices",
            arr(r.notices.iter().map(|n| fs_analysis::json::str(n))),
        )
        .finish()
}

fn json(a: &Args, runs: &[RunReport], out: &mut String) {
    use fs_analysis::json::str as js;
    let z = |g: C64| arr([jnum(g.re), jnum(g.im)]);
    let l = &a.check.limits;
    let options = Obj::new()
        .raw("gs", z(a.gs))
        .raw("gl", z(a.gl))
        .raw(
            "noise_circles",
            arr(a.noise_circles.iter().map(|x| jnum(*x))),
        )
        .raw(
            "limits",
            Obj::new()
                .num("passivity", l.passivity)
                .num("reciprocity", l.reciprocity)
                .num("symmetry", a.check.symmetry_limit)
                .num("causality", l.causality_pass)
                .finish(),
        )
        .raw("require", arr(a.check.require.iter().map(|x| js(x))))
        .finish();
    let doc = Obj::new()
        .str("format", fs_analysis::FORMAT)
        .str("kind", "sparam")
        .str("source", &a.source)
        .raw("options", options)
        .raw("runs", arr(runs.iter().map(run_json)))
        .raw(
            "summary",
            Obj::new()
                .int("runs", runs.len())
                .bool("all_ok", runs.iter().all(RunReport::ok))
                .finish(),
        )
        .finish();
    out.push_str(&doc);
    out.push('\n');
}

/// One row per frequency; a row for a frequency of the noise data that the network data does not
/// have is empty in the other columns, and the reverse.
fn csv(runs: &[RunReport], out: &mut String) -> Result<(), String> {
    let head = |r: &RunReport| -> Vec<String> {
        let noise = r.noise.iter().flat_map(|n| &n.1);
        r.table.iter().chain(noise).map(|c| c.0.clone()).collect()
    };
    let names = head(&runs[0]);
    if runs.iter().any(|r| head(r) != names) {
        return Err("--csv: the networks have different columns; name one, e.g. run.raw:v1".into());
    }
    let several = runs.len() > 1;
    if several {
        out.push_str("step,network,");
    }
    let _ = writeln!(out, "f_hz,{}", names.join(","));
    for r in runs {
        let f = r.net.f();
        let empty = (Vec::new(), Vec::new());
        let (nf, nt) = r.noise.as_ref().unwrap_or(&empty);
        let (mut i, mut k) = (0, 0);
        while i < f.len() || k < nf.len() {
            let x = match (f.get(i), nf.get(k)) {
                (Some(a), Some(b)) => {
                    if a <= b {
                        *a
                    } else {
                        *b
                    }
                }
                (Some(a), None) | (None, Some(a)) => *a,
                (None, None) => break,
            };
            if several {
                let _ = write!(
                    out,
                    "{},{},",
                    r.step,
                    r.network.as_deref().unwrap_or_default()
                );
            }
            let _ = write!(out, "{x:?}");
            for (t, f, at) in [(&r.table, f, &mut i), (nt, &nf[..], &mut k)] {
                let here = f.get(*at) == Some(&x);
                for (_, v) in t {
                    out.push(',');
                    if here {
                        let _ = write!(out, "{:?}", v[*at]);
                    }
                }
                *at += usize::from(here);
            }
            out.push('\n');
        }
    }
    Ok(())
}

/// The page of `--tdr`.
fn tdr_page(source: &str, runs: &[RunReport]) -> String {
    let mut o = crate::emc::html::start(source);
    for r in runs {
        if let Some(l) = r.label.as_ref().or(r.network.as_ref()) {
            let _ = write!(o, "<h2>{}</h2>", crate::emc::html::esc(l));
        }
        r.tdr.iter().for_each(|t| t.html(&mut o));
    }
    o + "</body></html>\n"
}

/// `n`, the result for the deck's network, once more with a row at 0 Hz: for the file of `--export`
/// alone. `None`: there is none, a notice says why.
fn with_zero_hz(n: Input, deck: &Path, a: &Args, parts: &Parts, err: &mut String) -> Option<NPort> {
    let mut run = [crate::snp::RunNet {
        source: n.network.clone()?,
        step: n.step - 1,
        net: n.net.clone(),
    }];
    let missing = crate::snp::add_zero_hz(deck, &super::deck_opts(a.ltspice_lib), &mut run);
    let [run] = run;
    let done = match missing {
        Some((_, why)) => Err(why),
        None => analyze(Input { net: run.net, ..n }, a, parts).map(|r| r.net),
    };
    let done = done.and_then(|p| {
        let there = p.at(0).iter().all(|z| z.re.is_finite() && z.im.is_finite());
        there
            .then_some(p)
            .ok_or("the changed S does not exist there".into())
    });
    done.map_err(|why| {
        let _ = writeln!(err, "NOTICE: --export: no row at 0 Hz: {why}");
    })
    .ok()
}

fn export(
    p: &Path,
    a: &Args,
    runs: &[RunReport],
    with_zero: Option<NPort>,
    made: Option<block::Made>,
    err: &mut String,
) -> Result<(), Fail> {
    let [r] = runs else {
        return Err(usage(format!(
            "--export writes one network, the source has {}: choose with --steps and SOURCE:NAME",
            runs.len()
        )));
    };
    let n = r.net.n();
    let ts = p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ts"));
    if !ts && ports_from_name(&p.to_string_lossy()) != Some(n) {
        return Err(usage(format!(
            "--export {}: the network has {n} port(s), the name must end in .s{n}p (or .ts)",
            p.display()
        )));
    }
    let mut comments = vec![format!(
        "fastspice analyze sparam ({})",
        env!("CARGO_PKG_VERSION")
    )];
    comments.extend(made.into_iter().flat_map(|m| m.comments.clone()));
    let o = WriteOptions {
        format: a.format,
        version: None,
        comments,
    };
    let net = with_zero.as_ref().unwrap_or(&r.net);
    let (net, lost) =
        (net.without_lost_noise()).map_err(|e| (2, format!("--export {}: {e}", p.display())))?;
    if lost > 0 {
        let text = crate::snp::lost_noise(lost);
        let _ = writeln!(err, "WARNING: --export {}: {text}", p.display());
    }
    let w = fs_sparam::touchstone::write(&net, &o)
        .map_err(|e| (2, format!("--export {}: {e}", p.display())))?;
    if w.version == Version::V2 {
        let _ = writeln!(
            err,
            "fastspice analyze: --export: mixed-mode data and different reference impedances need \
             version 2 of the Touchstone format; some programs read version 1 only"
        );
    }
    std::fs::write(p, &w.bytes).map_err(|e| (4, format!("--export {}: {e}", p.display())))
}

/// `--parts`: `None` if the arguments are not for the table.
fn part_table(args: &[String], out: &mut String) -> Option<Result<i32, Fail>> {
    if !args.iter().any(|a| a == "--parts") || args.iter().any(|a| a == "--help" || a == "-h") {
        return None;
    }
    let (mut from, mut how, mut by_value) = (vec![], None, false);
    let (mut form, mut fail) = ("", false);
    let mut it = args.iter();
    while let Some(s) = it.next() {
        match s.as_str() {
            "--parts" => {}
            "--fail" => fail = true,
            "--json" | "--csv" | "--list" if form.is_empty() => form = &s[2..],
            "--measured" | "--sort" => match (&s[2..], it.next().map(String::as_str)) {
                ("measured", Some("series")) => how = Some(PartKind::Series),
                ("measured", Some("shunt")) => how = Some(PartKind::Shunt),
                ("sort", Some(k @ ("name" | "value"))) => by_value = k == "value",
                ("sort", _) => return Some(Err(usage("--sort: need name or value"))),
                _ => return Some(Err(usage("--measured: need series or shunt"))),
            },
            o if o.starts_with("--") => {
                return Some(Err(usage(format!("{o} does not go with --parts"))));
            }
            p => from.push(p.to_string()),
        }
    }
    if from.is_empty() {
        return Some(Err(usage("--parts: need a folder or files")));
    }
    let clean = parts::run(&from, how, by_value, form, out);
    Some(clean.map(|c| if fail && !c { EXIT_NEGATIVE } else { 0 }))
}

/// `--against`: a file or run with the port names in its comments.
fn side(spec: &str, lib: bool, err: &mut String) -> Result<spdiff::Side, Fail> {
    let net = load_one(spec, lib, err)?;
    let names = if is_touchstone(Path::new(spec)) {
        let raw = std::fs::read(spec).map_err(|e| (4, format!("{spec}: {e}")))?;
        fs_front::elab::snpports::own(&fs_front::elab::snpports::of_file(&raw), net.n())
    } else {
        Err("a run has no port names".into())
    };
    Ok(spdiff::Side {
        file: spec.to_string(),
        net,
        names,
    })
}

fn against(a: &Args, old: &str, out: &mut String, err: &mut String) -> Result<i32, Fail> {
    let (new, old) = (
        side(&a.source, a.ltspice_lib, err)?,
        side(old, a.ltspice_lib, err)?,
    );
    let limit = a.diff.unwrap_or(spdiff::LIMIT);
    let r = spdiff::compare(&new, &old, (a.from, a.to), limit)
        .map_err(|e| usage(format!("--against: {e}")))?;
    if a.json {
        out.push_str(&r.json(&new, &old));
    } else if a.csv {
        r.csv(out);
    } else {
        r.text(&new, &old, out);
    }
    Ok(if a.fail && !r.same() {
        EXIT_NEGATIVE
    } else {
        0
    })
}

fn go(a: &mut Args, out: &mut String, err: &mut String) -> Result<i32, Fail> {
    if let Some(old) = &a.against {
        return against(a, old, out, err);
    }
    if a.names {
        if !is_touchstone(Path::new(&a.source)) {
            return Err(usage("--names needs an S-parameter file"));
        }
        let net = load_one(&a.source, a.ltspice_lib, err)?;
        let raw = std::fs::read(&a.source).map_err(|e| (4, format!("{}: {e}", a.source)))?;
        out.push_str(&fs_front::elab::snpports::listing(
            &a.source,
            &raw,
            net.z0(),
        ));
        return Ok(0);
    }
    let extra = (a.deembed.iter().chain(&a.embed)).map(|x| x.file.as_str());
    let inputs: Vec<&str> = std::iter::once(a.source.as_str())
        .chain(extra)
        .chain(a.cascade.iter().map(|c| c.0.as_str()))
        .collect();
    for (flag, e) in [("--export", &a.export), ("--html", &a.html)] {
        for i in &inputs {
            super::is_not_input(
                flag,
                e.as_deref(),
                Path::new(split_name(i).0),
                a.ltspice_lib,
            )
            .map_err(usage)?;
        }
    }
    let lib = a.ltspice_lib;
    let mut nets = |v: &[FixtureArg]| -> Result<Vec<NPort>, Fail> {
        v.iter().map(|x| load_one(&x.file, lib, err)).collect()
    };
    let (deembed, embed) = (nets(&a.deembed)?, nets(&a.embed)?);
    let mut cascade = Vec::new();
    for (f, turned) in &a.cascade {
        let p = load_one(f, lib, err)?;
        cascade.push(match (turned, p.n()) {
            (true, 2) => p.select(&[1, 0]).map_err(|e| usage(e.to_string()))?,
            _ => p,
        });
    }
    let parts = Parts {
        deembed,
        embed,
        cascade,
    };
    // a block: its deck takes the place of the source
    let mut made = None;
    if a.block.used() {
        let file = Path::new(&a.source);
        if is_touchstone(file) || is_raw(file) {
            return Err(usage(
                "--part needs a library or a deck with the .subckt, not a result",
            ));
        }
        let range = (a.from, a.to);
        made = (a.block).make(&a.source, a.z0.take().as_deref(), range, lib, out)?;
        if made.is_none() {
            return Ok(0);
        }
        (a.from, a.to) = (0.0, f64::INFINITY);
    }
    let source = (made.as_ref()).map_or(a.source.clone(), |m| m.deck.display().to_string());
    let mut l = load(&source, a.z0.as_deref(), lib, err).inspect_err(|_| {
        if made.is_some() && err.contains("singular AC") {
            *err += block::HANGS;
        }
    })?;
    if let Some(m) = &made {
        for n in &mut l.nets {
            n.net = a.block.finish(m, n.net.clone(), lib, err)?;
        }
    }
    if l.is_file && !a.require_set {
        a.check.require = vec!["passivity".into(), "causality".into()];
    }
    let mut nets = l.nets;
    if let Some(s) = &a.steps {
        let runs = nets.iter().map(|n| n.step).max().unwrap_or(0);
        let keep = crate::rawsel::select_steps(Some(s), runs).map_err(usage)?;
        nets.retain(|n| keep.contains(&(n.step - 1)));
    }
    // one part of large-signal data makes the result such data
    let part = (parts
        .deembed
        .iter()
        .chain(&parts.embed)
        .chain(&parts.cascade))
    .find(|p| !p.large_signal().is_empty())
    .map(|p| p.large_signal().to_vec());
    // `--export` of a deck: once more, with a row at 0 Hz
    let deck = !l.is_file && part.is_none() && !is_raw(Path::new(split_name(&source).0));
    let zero = match &nets[..] {
        [n] if deck && a.export.is_some() && a.from <= 0.0 => Some(n.clone()),
        _ => None,
    };
    let runs = (nets.into_iter())
        .map(|n| {
            let own = Some(n.net.large_signal().to_vec()).filter(|l| !l.is_empty());
            let mut r = analyze(n, a, &parts).map_err(usage)?;
            if let Some(l) = own.or_else(|| part.clone()) {
                r.net = r.net.with_large_signal(l);
            }
            Ok(r)
        })
        .collect::<Result<Vec<_>, Fail>>()?;
    if let Some(p) = &a.export {
        let net =
            zero.and_then(|n| with_zero_hz(n, Path::new(split_name(&source).0), a, &parts, err));
        export(p, a, &runs, net, made, err)?;
    }
    if let Some(p) = &a.html {
        std::fs::write(p, tdr_page(&a.source, &runs))
            .map_err(|e| (4, format!("--html {}: {e}", p.display())))?;
    }
    let several = runs.len() > 1;
    if a.json {
        json(a, &runs, out);
    } else if a.csv {
        csv(&runs, out).map_err(usage)?;
    } else {
        for r in &runs {
            text(r, a, several, out);
        }
    }
    for r in &runs {
        for n in &r.notices {
            let _ = if several {
                writeln!(err, "fastspice analyze: run {}: {n}", r.step)
            } else {
                writeln!(err, "fastspice analyze: {n}")
            };
        }
    }
    Ok(if a.fail && !runs.iter().all(RunReport::ok) {
        EXIT_NEGATIVE
    } else {
        0
    })
}

/// `fastspice analyze sparam ARGS` (the arguments after `sparam`), outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let parsed = match part_table(args, out) {
        Some(Ok(c)) => return c,
        Some(Err(e)) => Err(e),
        None => parse(args),
    };
    let mut a = match parsed {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&usage_error("analyze sparam", &m));
            return code;
        }
    };
    match go(&mut a, out, err) {
        Ok(c) => c,
        Err((code, m)) => {
            if !m.is_empty() {
                let _ = writeln!(err, "fastspice analyze: {m}");
            }
            code
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn arguments() {
        let x = parse(&a(
            "m.s4p --deembed 1=c.s2p --deembed 2=run.raw:v5:2-1 --embed 3,4=f.s4p:1,3-2,4 --cascade \
             d.s2p:2-1 --renorm 50,75 --at 1g,2.4g --at 3g --gs 0.5,90 --limit \
             passivity=1e-3,causality=40 --require symmetry --mixed 1-3,2-4 --ports d1",
        ))
        .unwrap()
        .unwrap();
        assert_eq!((x.deembed[0].outer[0], x.deembed[0].inner[0]), (0, 1));
        let f = &x.deembed[1];
        assert_eq!((&f.file[..], f.outer[0], f.inner[0]), ("run.raw:v5", 1, 0));
        let f = &x.embed[0];
        assert_eq!((&f.ports[..], &f.outer[..]), (&[2, 3][..], &[0, 2][..]));
        assert_eq!(x.cascade, [("d.s2p".to_string(), true)]);
        assert_eq!(x.at, [1e9, 2.4e9, 3e9]);
        assert!((x.gs.im - 0.5).abs() < 1e-16);
        let l = x.check.limits;
        assert_eq!(
            (l.passivity, l.causality_pass, l.causality_warn),
            (1e-3, 40.0, 40.0)
        );
        for (bad, says) in [
            ("", "no Touchstone file"),
            ("a.s2p b.s2p", "one file"),
            ("a.s2p --deembed c.s2p", "PORT=FILE"),
            ("a.s2p --deembed 0=c.s2p", "PORT=FILE"),
            ("a.s4p --deembed 1,2=c.s4p", "outside"),
            ("a.s2p --cascade c.s4p:1,2-3,4", "--embed"),
            ("a.s2p --renorm 0", "> 0"),
            ("a.s2p --gs 1,0", "MAG < 1"),
            ("a.s2p --gl 0.5", "MAG,DEG"),
            ("a.s2p --limit foo=1", "unknown check 'foo'"),
            ("a.s2p --limit causality=101", "0 to 100"),
            ("a.s2p --require all", "unknown check 'all'"),
            ("a.s2p --mixed 1:2", "1-3,2-4"),
            ("a.s2p --json --csv", "exclude"),
            ("a.s2p --tdr 1,foo=2", "need rise, target"),
            ("a.s2p --html x.html", "--tdr"),
            ("a.s2p --from 2 --to 1", "above"),
            ("a.s2p --steps 0", "1-based"),
            ("a.s2p --format x", "ri, ma or db"),
            ("a.s2p --renrom 50", "did you mean '--renorm'"),
        ] {
            let e = parse(&a(bad)).unwrap_err();
            assert!(e.0 == 2 && e.1.contains(says), "{bad}: {}", e.1);
        }
        for f in super::super::table_flag_args(&HELP) {
            let mut v = a("x.s2p");
            v.extend(f.iter().cloned());
            assert!(!super::super::is_unknown_option(&parse(&v)), "{f:?}");
        }
    }

    #[test]
    fn exchanged_ports() {
        assert_eq!(parse_partner("1-3", 4).unwrap(), [2, 1, 0, 3]);
        assert_eq!(parse_partner("1-3,2-4", 4).unwrap(), [2, 3, 0, 1]);
        assert!(parse_partner("1-3,3-4", 4).is_err() && parse_partner("1-5", 4).is_err());
    }
}
