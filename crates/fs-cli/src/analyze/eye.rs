//! `fastspice analyze eye`: the eye diagram of a two-level data signal with an optional pass /
//! fail mask (crate fs-analysis, modules `eye` and `eye_mask`).

use super::{
    EXIT_CODES, EXIT_NEGATIVE, Sum, bin_is_not_input, common, is_not_input, is_raw, load_tran, num,
    simulate, trace, usage_error,
};
use crate::cli::{Comp, Help, Opt, Pos, RAW_OR_DECK_GLOB, Section, flag, opt};
use fs_analysis::EyeOptions;
use fs_analysis::SettleOptions;
use fs_analysis::equalizer::{Boost, Ctle};
use fs_analysis::eye_mask::Mask;
use fs_analysis::jitter::{Edges, Reference};
use std::fmt::Write as _;
use std::path::PathBuf;

const TIMING: &[Opt] = &[
    opt(
        "--freq",
        "BITRATE",
        Comp::Free,
        "The bit rate: UI = 1 / BITRATE on a fixed grid. Without --freq, --ui and --clock the \
         unit interval is measured from the data edges (a notice says so).",
    ),
    opt(
        "--ui",
        "T",
        Comp::Free,
        "The unit interval in s, instead of --freq.",
    ),
    opt(
        "--ref",
        "R",
        Comp::Values(&["fixed", "fit"]),
        "With --freq / --ui: fixed (default) takes the value as exact, fit as nominal and fits \
         the unit interval to the edges.",
    ),
    opt(
        "--clock",
        "S",
        Comp::Free,
        "Trigger on the edges of clock signal S, one edge per bit, instead of a fixed grid.",
    ),
    opt(
        "--edges",
        "E",
        Comp::Values(&["rising", "falling", "both"]),
        "Clock edges used: rising (default), falling, or both (a clock at half the bit rate).",
    ),
    flag(
        "--settle",
        "Start at the settle time of the clock (without --clock: of the signal, which must \
         then be periodic).",
    ),
    opt(
        "--tol",
        "R",
        Comp::Free,
        "Relative tolerance of --settle. Default: 1e-3.",
    ),
    opt(
        "--cycles",
        "N",
        Comp::Free,
        "Cycles that must meet the --settle criterion. Default: 5.",
    ),
];

const NUMBERS: &[Opt] = &[
    opt(
        "--level",
        "V",
        Comp::Free,
        "Decision threshold. Default: the middle of the signal's range over the last half of \
         the window.",
    ),
    opt(
        "--hyst",
        "V",
        Comp::Free,
        "Hysteresis of the edges; a bit this close to the threshold at the eye centre is \
         undecided. Default: 5 % of that range.",
    ),
    opt(
        "--sample",
        "X",
        Comp::Free,
        "Sampling point of the eye opening in UI after the crossing. Default: 0.5.",
    ),
    opt(
        "--rise-levels",
        "LO,HI",
        Comp::Free,
        "Rise / fall time levels in percent of the amplitude. Default: 20,80.",
    ),
];

const EQUALIZER: &[Opt] = &[
    opt(
        "--ctle-poles",
        "F1,F2",
        Comp::Free,
        "Pass the signal through a CTLE, g (1 + s/wz) / ((1 + s/w1)(1 + s/w2)), with these poles \
         in Hz; needs --ctle-zero or --ctle-peaking. Off by default.",
    ),
    opt(
        "--ctle-zero",
        "F",
        Comp::Free,
        "The zero of the CTLE in Hz.",
    ),
    opt(
        "--ctle-peaking",
        "DB",
        Comp::Free,
        "The largest gain of the CTLE above its DC gain in dB, instead of the zero.",
    ),
    opt(
        "--ctle-gain",
        "DB",
        Comp::Free,
        "Gain of the CTLE at DC in dB. Default: 0.",
    ),
    opt(
        "--dfe",
        "D1,D2,...",
        Comp::Free,
        "Subtract D1 x the last bit + D2 x the one before + ... (bit 1: +1, bit 0: -1), in the \
         signal's unit: a decision feedback equaliser, deciding at --sample against --level. A \
         tap is half the post-cursor of a single 1. Off by default.",
    ),
];

const MASK: &[Opt] = &[
    opt(
        "--mask",
        "FILE",
        Comp::File,
        "Test every bit against the mask of FILE (text: x ui|s, y volt|norm, margin P, top L, \
         bottom L, polygon X,Y X,Y X,Y ...; User guide 5.7). No mask is shipped.",
    ),
    opt(
        "--margin",
        "P",
        Comp::Free,
        "Mask margin in percent, instead of the file's.",
    ),
];

const GRID: &[Opt] = &[
    opt(
        "--bins",
        "NT,NL",
        Comp::Free,
        "Density grid: time bins over 2 UI and level bins. Default: 200,100.",
    ),
    opt(
        "--range",
        "LO,HI",
        Comp::Free,
        "Level range of the grid. Default: the traces' range plus 10 % on both sides.",
    ),
    opt(
        "--bin",
        "FILE",
        Comp::File,
        "Write the grids to FILE as little-endian f32 (run, signal, time bin, level bin); the \
         JSON then has each signal's offset instead.",
    ),
    flag("--no-grid", "Leave the grid out of the JSON."),
    opt(
        "--max-cells",
        "C",
        Comp::Free,
        "Refuse more grid values than C (exit 2). Default: 4194304.",
    ),
];

const EYE_COMMON: &[Opt] = &common(
    "Exit 9 when a signal has no eye, an eye is closed or a bit hits the mask. Without it \
     these keep exit 0.",
);

/// `fastspice analyze eye`.
pub static HELP: Help = Help {
    name: "analyze eye",
    summary: "Eye diagram of a data signal, with pass / fail masks",
    usage: &["analyze eye RUN.raw|DECK SIGNAL... [OPTIONS]"],
    about: "Eye diagram of a two-level (NRZ) data signal of a transient, per .step run: levels, \
            eye height and width, crossing, rise / fall time, jitter, Q factor, opening, a \
            density grid and a mask test. A deck is simulated first, as for 'fastspice \
            analyze'; it needs no extra command.\n\n\
            SIGNAL is a trace, a difference of two traces A-B, or V(a,b) = V(a)-V(b). All \
            numbers use the straight lines between the time points, never a count of points.",
    positionals: &[
        Pos {
            name: "source",
            comp: Comp::Glob(RAW_OR_DECK_GLOB),
            rest: false,
        },
        Pos {
            name: "signal",
            comp: Comp::Free,
            rest: true,
        },
    ],
    sections: &[
        Section {
            title: "Bit timing",
            opts: TIMING,
        },
        Section {
            title: "Numbers",
            opts: NUMBERS,
        },
        Section {
            title: "Equaliser (your settings, not a vendor's receiver: no DDR5 pass or fail)",
            opts: EQUALIZER,
        },
        Section {
            title: "Mask",
            opts: MASK,
        },
        Section {
            title: "Density grid",
            opts: GRID,
        },
        Section {
            title: "Common options",
            opts: EYE_COMMON,
        },
    ],
    examples: &[
        (
            "analyze eye link.raw V(rxp)-V(rxn) --freq 1g --from 20n",
            "Eye of a differential 1 Gbit/s signal after the start-up",
        ),
        (
            "analyze eye link.raw V(rx) --clock V(ck) --mask rx.mask --fail",
            "Eye timed by a clock, exit 9 when a bit hits the mask",
        ),
        (
            "analyze eye r.raw V(rx) --ctle-zero 1g --ctle-poles 2g,8g --dfe 30m",
            "Eye behind a CTLE and a 1-tap DFE with the numbers you give",
        ),
        (
            "analyze eye link.raw V(rx) --freq 1g --bin eye.f32 --json",
            "JSON document, the picture's grid as f32 in eye.f32",
        ),
    ],
    exit_codes: EXIT_CODES,
    hidden: false,
    extends: None,
};

#[derive(Debug)]
struct Args {
    source: PathBuf,
    steps: Option<Vec<usize>>,
    json: bool,
    fail: bool,
    ltspice_lib: bool,
    mask: Option<PathBuf>,
    bin: Option<PathBuf>,
    o: EyeOptions,
}

fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

/// `A,B` with both parts read by `f`.
fn pair<T>(
    v: &str,
    what: &str,
    f: impl Fn(&str) -> Result<T, (i32, String)>,
) -> Result<(T, T), (i32, String)> {
    let (a, b) = v
        .split_once(',')
        .ok_or_else(|| usage(format!("{what} {v}: need two values A,B")))?;
    Ok((f(a.trim())?, f(b.trim())?))
}

fn whole(v: &str, what: &str) -> Result<usize, (i32, String)> {
    v.parse::<usize>()
        .map_err(|_| usage(format!("{what} {v}: need a whole number")))
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let mut a = Args {
        source: PathBuf::new(),
        steps: None,
        json: false,
        fail: false,
        ltspice_lib: true,
        mask: None,
        bin: None,
        o: EyeOptions::default(),
    };
    let mut source = None;
    let mut settle = false;
    let mut tuning = SettleOptions::default();
    let mut tuned = None;
    let (mut zero, mut peaking, mut gain, mut poles) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = || {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{s} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--signal" => a.o.signals.push(val()?),
            "--freq" => a.o.freq = Some(num(&val()?, s)?),
            "--ui" => a.o.ui = Some(num(&val()?, s)?),
            "--ref" => {
                let v = val()?;
                a.o.reference = Some(match v.to_ascii_lowercase().as_str() {
                    "fit" => Reference::Fit,
                    "fixed" => Reference::Fixed,
                    _ => return Err(usage(format!("--ref {v}: need fixed or fit"))),
                });
            }
            "--clock" => a.o.clock = Some(val()?),
            "--edges" => {
                let v = val()?;
                a.o.edges =
                    Some(Edges::parse(&v).ok_or_else(|| {
                        usage(format!("--edges {v}: need rising, falling or both"))
                    })?);
            }
            "--settle" => settle = true,
            "--tol" => {
                tuning.tol = num(&val()?, s)?;
                tuned = Some(s);
            }
            "--cycles" => {
                tuning.min_cycles = whole(&val()?, s)?;
                tuned = Some(s);
            }
            "--level" => a.o.level = Some(num(&val()?, s)?),
            "--hyst" => a.o.hyst = Some(num(&val()?, s)?),
            "--sample" => a.o.sample = num(&val()?, s)?,
            "--rise-levels" => a.o.rise = pair(&val()?, s, |v| num(v, s))?,
            "--ctle-zero" => zero = Some(num(&val()?, s)?),
            "--ctle-peaking" => peaking = Some(num(&val()?, s)?),
            "--ctle-gain" => gain = Some(num(&val()?, s)?),
            "--ctle-poles" => poles = Some(pair(&val()?, s, |v| num(v, s))?),
            "--dfe" => {
                a.o.dfe = val()?
                    .split(',')
                    .map(|v| num(v.trim(), s))
                    .collect::<Result<_, _>>()?;
            }
            "--mask" => a.mask = Some(PathBuf::from(val()?)),
            "--margin" => {
                let v = val()?;
                a.o.margin = Some(num(v.strip_suffix('%').unwrap_or(&v), s)?);
            }
            "--bins" => a.o.bins = pair(&val()?, s, |v| whole(v, s))?,
            "--range" => a.o.range = Some(pair(&val()?, s, |v| num(v, s))?),
            "--bin" => a.bin = Some(PathBuf::from(val()?)),
            "--no-grid" => a.o.grid = false,
            "--max-cells" => a.o.max_cells = whole(&val()?, s)?,
            "--from" => a.o.from = Some(num(&val()?, s)?),
            "--to" => a.o.to = Some(num(&val()?, s)?),
            "--steps" => {
                let v = val()?;
                let mut l = vec![];
                for p in v.split(',') {
                    match p.trim().parse::<usize>() {
                        Ok(i) if i >= 1 => l.push(i),
                        _ => return Err(usage(format!("--steps {v}: need 1-based run numbers"))),
                    }
                }
                a.steps = Some(l);
            }
            "--json" => a.json = true,
            "--fail" => a.fail = true,
            "--no-ltspice-lib" => a.ltspice_lib = false,
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p => {
                if source.is_none() {
                    source = Some(PathBuf::from(p));
                } else {
                    a.o.signals.push(p.to_string());
                }
            }
        }
    }
    a.source = source.ok_or_else(|| usage("no .raw file or deck given"))?;
    is_not_input("--bin", a.bin.as_deref(), &a.source, a.ltspice_lib).map_err(usage)?;
    if let (Some(b), Some(m)) = (&a.bin, &a.mask) {
        bin_is_not_input(Some(b), m).map_err(usage)?;
    }
    if a.bin.is_some() && !a.o.grid {
        return Err(usage("--bin writes the grid: it excludes --no-grid"));
    }
    match (settle, tuned) {
        (false, Some(t)) => return Err(usage(format!("{t} needs --settle"))),
        (true, _) => a.o.settle = Some(tuning),
        _ => {}
    }
    if a.o.margin.is_some() && a.mask.is_none() {
        return Err(usage("--margin needs --mask"));
    }
    let boost = match (zero, peaking) {
        (Some(_), Some(_)) => {
            return Err(usage(
                "--ctle-zero and --ctle-peaking exclude each other (the one follows from the other)",
            ));
        }
        (Some(z), None) => Some(Boost::Zero(z)),
        (None, Some(p)) => Some(Boost::Peaking(p)),
        (None, None) => None,
    };
    a.o.ctle = match (poles, boost) {
        (Some(poles), Some(boost)) => Some(Ctle {
            gain_db: gain.unwrap_or(0.0),
            boost,
            poles,
        }),
        (None, None) if gain.is_none() => None,
        _ => {
            return Err(usage(
                "a CTLE needs --ctle-poles and one of --ctle-zero and --ctle-peaking",
            ));
        }
    };
    // the mask (and its margin) is checked again once its file is read
    let mut o = a.o.clone();
    o.margin = None;
    o.validate().map_err(usage)?;
    Ok(Some(a))
}

/// A trace, `V(a,b)` = V(a) - V(b) (node 0 is ground), or a difference A-B of two traces.
pub(super) fn resolve(names: &[String], t: &str) -> Option<Sum> {
    if let Some(s) = trace(names, t) {
        return Some(s);
    }
    let of = |n: &str| trace(names, n.trim()).map(|s| s.1[0].0);
    let inner = t
        .get(..2)
        .filter(|p| p.eq_ignore_ascii_case("v("))
        .and_then(|_| t[2..].strip_suffix(')'))
        .and_then(|i| i.split_once(','));
    if let Some((a, b)) = inner {
        let (a, b) = (a.trim(), b.trim());
        let node = |n: &str| of(&format!("V({n})"));
        let sum = match (a == "0", b == "0") {
            (true, true) => return None,
            (false, true) => vec![(node(a)?, 1.0)],
            (true, false) => vec![(node(b)?, -1.0)],
            _ => vec![(node(a)?, 1.0), (node(b)?, -1.0)],
        };
        return Some((t.to_string(), sum));
    }
    // the one '-' whose halves are both traces (a name may hold a '-' itself)
    let mut found = t
        .match_indices('-')
        .filter_map(|(k, _)| Some((of(&t[..k])?, of(&t[k + 1..])?)));
    match (found.next(), found.next()) {
        (Some((i, j)), None) => Some((t.to_string(), vec![(i, 1.0), (j, -1.0)])),
        _ => None,
    }
}

/// `fastspice analyze eye ARGS` (the arguments after `eye`), outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&usage_error("analyze eye", &m));
            return code;
        }
    };
    // the mask first: a mistake in it must not cost a simulation
    if let Some(p) = &a.mask {
        let text = match std::fs::read_to_string(p) {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(err, "fastspice analyze: mask {}: {e}", p.display());
                return 4;
            }
        };
        let read = |s: &str| num(s, "").ok();
        a.o.mask_name = Some(p.display().to_string());
        let checked = Mask::parse(&text, &read)
            .map_err(|e| format!("mask {}: {e}", p.display()))
            .and_then(|m| {
                a.o.mask = Some(m);
                a.o.validate()
            });
        if let Err(e) = checked {
            err.push_str(&usage_error("analyze eye", &e));
            return 2;
        }
    }
    let raw = if is_raw(&a.source) {
        a.source.clone()
    } else {
        match simulate(&a.source, a.ltspice_lib, err) {
            Ok(r) => r,
            Err(c) => return c,
        }
    };
    let wanted: Vec<String> = a.o.signals.iter().chain(&a.o.clock).cloned().collect();
    let set = match load_tran(&raw, &a.source, a.steps.as_deref(), &wanted, resolve, err) {
        Ok(s) => s,
        Err(c) => return c,
    };
    // the text lines have no grid
    a.o.grid &= a.json || a.bin.is_some();
    let rep = match fs_analysis::eye::analyze(&set, &a.o) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "fastspice analyze: eye: {e}");
            return 2;
        }
    };
    if let Some(path) = &a.bin {
        if let Err(e) = std::fs::write(path, rep.bin()) {
            let _ = writeln!(err, "fastspice analyze: {}: {e}", path.display());
            return 4;
        }
    }
    if a.json {
        out.push_str(&rep.json(a.bin.is_some()));
        out.push('\n');
    } else {
        out.push_str(&rep.meas_lines());
    }
    for n in rep.notices() {
        let _ = writeln!(err, "fastspice analyze: {n}");
    }
    if a.fail && rep.negative() {
        EXIT_NEGATIVE
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_options() {
        let p = parse(&a(
            "r.raw V(a) --signal V(b) --freq 1g --ref fit --level 0.5 --hyst 10m --sample 0.4 \
             --rise-levels 10,90 --mask m.txt --margin 5% --bins 64,32 --range -1,2 --bin g.f32 \
             --max-cells 9000 --from 1n --to 9e-9 --steps 2 --json --fail --settle --tol 1e-4",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(p.o.signals, ["V(a)", "V(b)"]);
        assert_eq!((p.o.freq, p.o.reference), (Some(1e9), Some(Reference::Fit)));
        assert_eq!((p.o.level, p.o.hyst), (Some(0.5), Some(0.01)));
        assert_eq!((p.o.sample, p.o.rise), (0.4, (10.0, 90.0)));
        assert_eq!((p.o.bins, p.o.range), ((64, 32), Some((-1.0, 2.0))));
        assert_eq!((p.o.margin, p.o.max_cells), (Some(5.0), 9000));
        assert_eq!((p.o.from, p.o.to), (Some(1e-9), Some(9e-9)));
        assert_eq!(p.o.settle.unwrap().tol, 1e-4);
        assert_eq!(p.steps, Some(vec![2]));
        assert!(p.json && p.fail);
        let p = parse(&a("r.raw V(a) --clock V(c) --edges both --no-grid"))
            .unwrap()
            .unwrap();
        assert_eq!(p.o.edges, Some(Edges::Both));
        assert!(!p.o.grid && parse(&a("--help")).unwrap().is_none());
        assert!(!p.o.equalized());
        let p = parse(&a(
            "r.raw V(a) --ctle-peaking 6 --ctle-poles 4g,2g --dfe 30m,-5m",
        ))
        .unwrap()
        .unwrap();
        let c = p.o.ctle.unwrap();
        assert_eq!((c.gain_db, c.poles), (0.0, (4e9, 2e9)));
        assert_eq!(c.boost, Boost::Peaking(6.0));
        assert_eq!(p.o.dfe, [0.03, -0.005]);
    }

    #[test]
    fn rejects_bad_usage() {
        for b in [
            "",
            "r.raw",
            "r.raw V(a) --freq 0",
            "r.raw V(a) --freq 1g --ui 1n",
            "r.raw V(a) --freq 1g --clock V(c)",
            "r.raw V(a) --edges both",
            "r.raw V(a) --ref fit",
            "r.raw V(a) --sample 1",
            "r.raw V(a) --rise-levels 80,20",
            "r.raw V(a) --bins 10",
            "r.raw V(a) --bins 0,10",
            "r.raw V(a) --range 1,1",
            "r.raw V(a) --margin 5",
            "r.raw V(a) --tol 1e-4",
            "r.raw V(a) --bin g --no-grid",
            "r.raw V(a) --bin r.raw",
            "r.raw V(a) --from 2 --to 1",
            "r.raw V(a) --steps 0",
            "r.raw V(a) --frequency 1g",
            "r.raw V(a) --ctle-poles 1g,2g",
            "r.raw V(a) --ctle-zero 1g",
            "r.raw V(a) --ctle-gain 3",
            "r.raw V(a) --ctle-poles 1g,2g --ctle-zero 1g --ctle-peaking 3",
            "r.raw V(a) --ctle-poles 1g,0 --ctle-zero 1g",
            "r.raw V(a) --ctle-poles 1g,2g --ctle-peaking -1",
            "r.raw V(a) --dfe ,",
            "r.raw V(a) --dfe --5m",
        ] {
            assert_eq!(parse(&a(b)).err().map(|e| e.0), Some(2), "{b}");
        }
    }

    #[test]
    fn help_table_matches_parser() {
        for f in crate::analyze::table_flag_args(&HELP) {
            let mut args = a("x.raw V(a)");
            args.extend(f.iter().cloned());
            assert!(!crate::analyze::is_unknown_option(&parse(&args)), "{f:?}");
        }
    }

    #[test]
    fn resolves_differences() {
        let n: Vec<String> = ["time", "V(p)", "V(n)", "V(a-b)", "I(R1)"]
            .map(String::from)
            .to_vec();
        let sum = |t: &str| resolve(&n, t).map(|s| s.1);
        assert_eq!(sum("v(P)"), Some(vec![(1, 1.0)]));
        assert_eq!(sum("V(a-b)"), Some(vec![(3, 1.0)]));
        assert_eq!(sum("V(p)-V(n)"), Some(vec![(1, 1.0), (2, -1.0)]));
        assert_eq!(sum("V(p) - v(a-b)"), Some(vec![(1, 1.0), (3, -1.0)]));
        assert_eq!(sum("V(p,n)"), Some(vec![(1, 1.0), (2, -1.0)]));
        assert_eq!(sum("V(p,0)"), Some(vec![(1, 1.0)]));
        assert_eq!(sum("V(0,n)"), Some(vec![(2, -1.0)]));
        for bad in ["V(x)", "V(p)-V(x)", "V(p,x)", "V(0,0)", "-V(p)", "V("] {
            assert_eq!(sum(bad), None, "{bad}");
        }
    }
}
