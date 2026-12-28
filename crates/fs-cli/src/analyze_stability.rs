//! `fastspice analyze stability`: loop / AC stability metrics (crate fs-analysis
//! [`fs_analysis::stability`]) of the complex AC plot of a `.raw` (fastspice or LTspice), or of
//! a deck simulated first. Own argument parser and loader (an AC plot is complex, the other
//! kinds read a transient); [`crate::analyze::run`] dispatches here.
//!
//! ```text
//! fastspice analyze stability run.raw V(a)/V(b) [--negate] [--input loop|response]
//!                   [--from F] [--to F] [--bw-drop DB] [--min-pm DEG] [--min-gm DB]
//!                   [--steps 1,2] [--json] [--fail]
//! ```

use crate::analyze::{EXIT_NEGATIVE, is_raw, num, simulate, usage_error};
use crate::cli::{Comp, Help, Opt, Pos, RAW_OR_DECK_GLOB, Section, flag, opt};
use fs_analysis::stability::{AcRun, AcSet, InputKind, StabilityOptions};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const SIGNAL: &[Opt] = &[
    opt(
        "--signal",
        "S",
        Comp::Free,
        "The trace, same as the SIGNAL argument: the loop gain T (default) or a response. \
         A/B is the ratio of two traces (e.g. V(x)/V(y), a Middlebrook injection); a \
         leading - negates it.",
    ),
    opt(
        "--denom",
        "B",
        Comp::Free,
        "Use the ratio SIGNAL / B (same as writing SIGNAL as A/B).",
    ),
    flag(
        "--negate",
        "Use -T (when the measured ratio carries the loop's inversion).",
    ),
    opt(
        "--input",
        "K",
        Comp::Values(&["loop", "response"]),
        "loop (default): crossover, phase margin, -180 deg frequency, gain margin, Q from \
         the phase margin, and the -3 dB bandwidth / peaking / Q of the closed loop \
         T / (1 + T). response: -3 dB bandwidth / peaking / Q of the trace itself.",
    ),
];

const METRICS: &[Opt] = &[
    opt(
        "--from",
        "F",
        Comp::Free,
        "Start of the frequency window in Hz (SPICE suffixes). Default: the sweep start.",
    ),
    opt(
        "--to",
        "F",
        Comp::Free,
        "End of the frequency window in Hz. Default: the sweep end.",
    ),
    opt(
        "--bw-drop",
        "DB",
        Comp::Free,
        "Bandwidth drop below the level at the first point. Default: 3.0103 (half power).",
    ),
    opt(
        "--min-pm",
        "DEG",
        Comp::Free,
        "Verdict threshold of the phase margin. Default: 0.",
    ),
    opt(
        "--min-gm",
        "DB",
        Comp::Free,
        "Verdict threshold of the gain margin. Default: 0. A loop run passes with a \
         crossover, PM >= min-pm and GM >= min-gm (or no -180 deg crossing in the sweep).",
    ),
];

const COMMON: &[Opt] = &[
    opt(
        "--steps",
        "LIST",
        Comp::Free,
        "The .step runs to analyse, a 1-based comma list. Default: all.",
    ),
    flag(
        "--json",
        "Print the JSON document (format fastspice-analysis-1) instead of .meas-style lines.",
    ),
    flag("--fail", "Exit 9 when a run does not pass or failed."),
    flag(
        "--no-ltspice-lib",
        "When simulating a deck, do not search the local LTspice install's libraries.",
    ),
];

/// `fastspice analyze stability`.
pub static HELP: Help = Help {
    name: "analyze stability",
    summary: "Loop / AC stability: phase and gain margin, bandwidth",
    usage: &["analyze stability RUN.raw|DECK [SIGNAL] [OPTIONS]"],
    about: "Loop / AC stability metrics of the AC sweep of a .raw, per .step run. A deck is \
            simulated first, as for 'fastspice analyze'; it needs no extra command. Without a \
            SIGNAL every loopgain(...) column of the .loopgain probes in the deck is analysed. \
            Of a .fra run, gain_<n> is the measured gain of the device @<n>: it is -T, so use \
            -gain_<n>.\n\n\
            Crossings are interpolated linearly in log10 f. The phase is unwrapped from the \
            first point in (-180, 180]; PM is wrapped into (-180, 180]; the -180 deg \
            crossings are those of -180 + 360 k.",
    positionals: &[
        Pos {
            name: "source",
            comp: Comp::Glob(RAW_OR_DECK_GLOB),
            rest: false,
        },
        Pos {
            name: "signal",
            comp: Comp::Free,
            rest: false,
        },
    ],
    sections: &[
        Section {
            title: "Signal",
            opts: SIGNAL,
        },
        Section {
            title: "Metrics",
            opts: METRICS,
        },
        Section {
            title: "Common options",
            opts: COMMON,
        },
    ],
    examples: &[
        (
            "analyze stability loop.raw V(x)/V(y) --min-pm 45",
            "Phase and gain margin of a Middlebrook injection, pass at 45 deg",
        ),
        (
            "analyze stability amp.raw V(out) --input response --json",
            "Bandwidth and peaking of a closed-loop response, as JSON",
        ),
        (
            "analyze stability buck.net -gain_1 --min-pm 45",
            "Margins of the .fra device @1 (LTspice's gain is -T), per .step run",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a failed verdict too, unless --fail)"),
        ("2", "usage error"),
        (
            "4",
            "I/O error: the raw is missing, unreadable or has no AC sweep",
        ),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        ("9", "a run does not pass, with --fail"),
    ],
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
    /// No signal given: every `.loopgain` column.
    probes: bool,
    o: StabilityOptions,
}

fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let mut a = Args {
        source: PathBuf::new(),
        steps: None,
        json: false,
        fail: false,
        ltspice_lib: true,
        probes: false,
        o: StabilityOptions::default(),
    };
    let mut source = None;
    let mut signals: Vec<String> = vec![];
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--signal" => signals.push(val(s)?),
            "--denom" => a.o.denom = Some(val(s)?),
            "--negate" => a.o.negate = true,
            "--input" => {
                a.o.input = match val(s)?.to_ascii_lowercase().as_str() {
                    "loop" => InputKind::Loop,
                    "response" => InputKind::Response,
                    v => return Err(usage(format!("--input {v}: need loop or response"))),
                }
            }
            "--from" => a.o.from = Some(num(&val(s)?, s)?),
            "--to" => a.o.to = Some(num(&val(s)?, s)?),
            "--bw-drop" => a.o.bw_drop_db = num(&val(s)?, s)?,
            "--min-pm" => a.o.min_pm = num(&val(s)?, s)?,
            "--min-gm" => a.o.min_gm = num(&val(s)?, s)?,
            "--steps" => {
                let v = val(s)?;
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
                    signals.push(p.to_string());
                }
            }
        }
    }
    a.source = source.ok_or_else(|| usage("no .raw file or deck given"))?;
    match signals.len() {
        // every `loopgain(...)` column (`load`)
        0 if a.o.denom.is_some() => return Err(usage("--denom needs a signal")),
        0 => {
            a.probes = true;
            a.o.signal = "loopgain(*)".into();
            a.o.validate().map_err(usage)?;
            return Ok(Some(a));
        }
        1 => {}
        _ => {
            return Err(usage(format!(
                "one signal (or ratio A/B) per stability analysis, got {}",
                signals.join(" ")
            )));
        }
    }
    let mut sig = signals.remove(0);
    if let Some(rest) = sig.strip_prefix('-') {
        a.o.negate = !a.o.negate;
        sig = rest.to_string();
    }
    a.o.signal = sig;
    a.o.validate().map_err(usage)?;
    Ok(Some(a))
}

/// Column index of trace `t` (case-insensitive) in `names` (the axis is column 0).
fn col(names: &[String], t: &str) -> Option<usize> {
    names.iter().position(|n| n.eq_ignore_ascii_case(t))
}

/// Resolves the numerator / denominator columns: a trace named as given, else `A/B` split at
/// the one `/` whose halves are both traces.
fn resolve(names: &[String], o: &mut StabilityOptions) -> Result<(usize, Option<usize>), String> {
    let missing = |t: &str| {
        let list: Vec<&str> = names.iter().skip(1).map(String::as_str).collect();
        format!("no trace {t} in the AC plot (traces: {})", list.join(" "))
    };
    let n = match col(names, &o.signal) {
        Some(i) => i,
        None if o.denom.is_none() => {
            let splits: Vec<(usize, usize)> = o
                .signal
                .match_indices('/')
                .filter_map(|(k, _)| {
                    Some((col(names, &o.signal[..k])?, col(names, &o.signal[k + 1..])?))
                })
                .collect();
            match splits.as_slice() {
                [(i, j)] => {
                    o.signal = names[*i].clone();
                    o.denom = Some(names[*j].clone());
                    return Ok((*i, Some(*j)));
                }
                [] => return Err(missing(&o.signal)),
                _ => return Err(format!("{}: ambiguous ratio, use --denom", o.signal)),
            }
        }
        None => return Err(missing(&o.signal)),
    };
    o.signal = names[n].clone();
    let d = match &o.denom {
        Some(d) => {
            let j = col(names, d).ok_or_else(|| missing(d))?;
            o.denom = Some(names[j].clone());
            Some(j)
        }
        None => None,
    };
    Ok((n, d))
}

/// The columns of the `.loopgain` probes, in deck order.
fn loopgain_columns(names: &[String]) -> Vec<usize> {
    let is = |n: &str| n.to_ascii_lowercase().starts_with("loopgain(");
    (0..names.len()).filter(|&i| is(&names[i])).collect()
}

fn complex(c: &fs_out::Column) -> Vec<[f64; 2]> {
    match c {
        fs_out::Column::Real(v) => v.iter().map(|&x| [x, 0.0]).collect(),
        fs_out::Column::Complex(v) => v.iter().map(|z| [z.re, z.im]).collect(),
    }
}

fn read(raw: &Path, err: &mut String) -> Result<fs_out::raw::RawFile, i32> {
    let r = std::fs::read(raw).and_then(|b| fs_out::raw::read_raw(&b));
    r.map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })
}

/// The AC runs of a raw file; none unless one of them is a sweep.
fn ac_plots(rf: &fs_out::raw::RawFile) -> Vec<&fs_out::Plot> {
    let v: Vec<&fs_out::Plot> = (rf.plots.iter())
        .filter(|p| p.kind == fs_out::AnalysisKind::Ac)
        .collect();
    if v.iter().any(|p| p.npoints() > 1) {
        v
    } else {
        Vec::new()
    }
}

/// The FRA raws `<stem>.fra_<n>.raw` next to a transient `raw`, the ones whose traces
/// include `signal` first.
fn fra_raws(raw: &Path, signal: &str) -> Vec<(bool, PathBuf)> {
    let dir = raw.parent().filter(|p| !p.as_os_str().is_empty());
    let stem = raw.file_stem().map(|s| s.to_string_lossy().into_owned());
    let found =
        crate::bundle::fra_outputs_in(dir.unwrap_or(Path::new(".")), &stem.unwrap_or_default());
    let mut v: Vec<(bool, PathBuf)> = found
        .into_iter()
        .filter_map(|(_, p)| {
            let rf = read(&p, &mut String::new()).ok()?;
            let names: Vec<String> = rf.header.vars.iter().map(|v| v.0.clone()).collect();
            let mut o = StabilityOptions {
                signal: signal.into(),
                ..StabilityOptions::default()
            };
            Some((resolve(&names, &mut o).is_ok(), p))
        })
        .collect();
    v.sort_by_key(|(hit, _)| !hit);
    v
}

/// Reads the AC runs of `raw` with the selected trace(s); of a `.fra` run's transient raw, those
/// of the FRA raw next to it that has the trace.
fn load(a: &mut Args, raw: &Path, err: &mut String) -> Result<AcSet, i32> {
    let mut raw = raw.to_path_buf();
    let mut rf = read(&raw, err)?;
    if ac_plots(&rf).is_empty() {
        let fra = fra_raws(&raw, &a.o.signal);
        if let Some((true, p)) = fra.first() {
            raw = p.clone();
            rf = read(&raw, err)?;
        } else if !fra.is_empty() {
            let l: Vec<String> = fra.iter().map(|(_, p)| p.display().to_string()).collect();
            let what = if a.probes {
                "no signal given and no loopgain(...) column".to_string()
            } else {
                format!("no trace {}", a.o.signal)
            };
            let _ = writeln!(
                err,
                "fastspice analyze: {what} in the FRA results of {} ({}); the gain of device @1 \
                 is gain_1 (LTspice's sign: -T, so give -gain_1)",
                raw.display(),
                l.join(", ")
            );
            return Err(2);
        }
    }
    let raw = raw.as_path();
    let plots = ac_plots(&rf);
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice analyze: {}: no AC sweep in the raw (stability needs a .ac or .fra)",
            raw.display()
        );
        return Err(4);
    }
    if let Some(n) = crate::rawsel::logged_steps(raw).filter(|&n| n != plots.len()) {
        let _ = writeln!(
            err,
            "fastspice analyze: {}: {} run(s) in the raw, but its .log lists {n} .step points: \
             the runs are numbered as found, without labels",
            raw.display(),
            plots.len()
        );
    }
    // the traces: every `.loopgain` column, or the one named
    let traces = if a.probes {
        let v = loopgain_columns(&plots[0].names);
        if v.is_empty() {
            let _ = writeln!(
                err,
                "fastspice analyze: no signal given and no loopgain(...) column in {}: name the \
                 loop gain, e.g. V(x)/V(y), or put a .loopgain probe into the deck",
                raw.display()
            );
            return Err(2);
        }
        let names: Vec<&str> = v.iter().map(|&i| plots[0].names[i].as_str()).collect();
        a.o.signal = names.join(" ");
        v.into_iter().map(|i| (i, None)).collect()
    } else {
        match resolve(&plots[0].names, &mut a.o) {
            Ok(c) => vec![c],
            Err(m) => {
                let _ = writeln!(err, "fastspice analyze: {m} in {}", raw.display());
                return Err(2);
            }
        }
    };
    let selected = match crate::rawsel::select_steps(a.steps.as_deref(), plots.len()) {
        Ok(s) => s,
        Err(m) => {
            let _ = writeln!(err, "fastspice analyze: {m}");
            return Err(2);
        }
    };
    let labels = crate::rawsel::labels_if_stepped(raw, plots.len());
    let runs = selected
        .iter()
        .flat_map(|&si| traces.iter().map(move |&t| (si, t)))
        .map(|(si, (ni, di))| {
            let p = plots[si];
            AcRun {
                step: si + 1,
                label: labels.as_ref().map(|l| l[si].clone()),
                f: p.x().to_vec(),
                num: complex(&p.cols[ni]),
                den: di.map(|j| complex(&p.cols[j])),
                trace: a.probes.then(|| p.names[ni].clone()),
            }
        })
        .collect();
    Ok(AcSet {
        source: a.source.display().to_string(),
        runs,
    })
}

/// `fastspice analyze stability ARGS` (the arguments after `stability`) with the outputs as
/// strings; returns the exit code.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&usage_error("analyze stability", &m));
            return code;
        }
    };
    let raw = if is_raw(&a.source) {
        a.source.clone()
    } else {
        match simulate(&a.source, a.ltspice_lib, err) {
            Ok(r) => r,
            Err(c) => return c,
        }
    };
    let set = match load(&mut a, &raw, err) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let rep = fs_analysis::stability::analyze(&set, &a.o);
    if a.json {
        out.push_str(&rep.json());
        out.push('\n');
    } else {
        out.push_str(&rep.meas_lines());
    }
    for n in rep.notices() {
        let _ = writeln!(err, "fastspice analyze: {n}");
    }
    if a.fail && !rep.all_pass() {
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
        let x = parse(&a(
            "r.raw -V(x)/V(y) --input response --from 10 --to 1meg --bw-drop 6 --min-pm 45 \
             --min-gm 10 --steps 2 --json --fail",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(x.o.signal, "V(x)/V(y)");
        assert!(x.o.negate);
        assert_eq!(x.o.input, InputKind::Response);
        assert_eq!((x.o.from, x.o.to), (Some(10.0), Some(1e6)));
        assert_eq!((x.o.bw_drop_db, x.o.min_pm, x.o.min_gm), (6.0, 45.0, 10.0));
        assert_eq!(x.steps, Some(vec![2]));
        assert!(x.json && x.fail);
        let d = parse(&a("r.raw --signal V(x) --denom V(y) --negate"))
            .unwrap()
            .unwrap();
        assert_eq!(d.o.denom.as_deref(), Some("V(y)"));
        assert!(d.o.negate);
        assert!(parse(&a("--help")).unwrap().is_none());
        let p = parse(&a("r.raw --min-pm 45")).unwrap().unwrap();
        assert!(p.probes && p.o.min_pm == 45.0 && !d.probes);
        for bad in [
            "r.raw --denom V(y)",
            "",
            "r.raw V(a) V(b)",
            "r.raw V(a) --input bode",
            "r.raw V(a) --bw-drop 0",
            "r.raw V(a) --from 0",
            "r.raw V(a) --from 2k --to 1k",
            "r.raw V(a) --steps 0",
            "r.raw V(a) --tol 1",
        ] {
            assert!(matches!(parse(&a(bad)), Err((2, _))), "{bad}");
        }
    }

    #[test]
    fn resolves_ratio_traces() {
        let names: Vec<String> = ["frequency", "V(x)", "V(y)", "V(a/b)"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let mut o = StabilityOptions {
            signal: "v(x)/v(y)".into(),
            ..StabilityOptions::default()
        };
        assert_eq!(resolve(&names, &mut o).unwrap(), (1, Some(2)));
        assert_eq!(
            (o.signal.as_str(), o.denom.as_deref()),
            ("V(x)", Some("V(y)"))
        );
        // a trace whose name holds a slash wins over the split
        let mut o = StabilityOptions {
            signal: "V(a/b)".into(),
            ..StabilityOptions::default()
        };
        assert_eq!(resolve(&names, &mut o).unwrap(), (3, None));
        let mut o = StabilityOptions {
            signal: "V(q)".into(),
            ..StabilityOptions::default()
        };
        assert!(
            resolve(&names, &mut o)
                .unwrap_err()
                .contains("no trace V(q)")
        );
    }

    /// Every flag of the help table is one the parser accepts.
    #[test]
    fn help_table_matches_parser() {
        for f in crate::analyze::table_flag_args(&HELP) {
            let args: Vec<String> = std::iter::once("x.raw".to_string())
                .chain(f.iter().cloned())
                .chain(std::iter::once("V(a)".to_string()))
                .collect();
            assert!(!crate::analyze::is_unknown_option(&parse(&args)), "{f:?}");
        }
    }

    #[test]
    fn unknown_option_hint() {
        let args: Vec<String> = ["x.raw", "V(a)", "--min-pn", "45"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let e = parse(&args).unwrap_err();
        assert_eq!(e.0, 2);
        assert!(e.1.contains("unknown option '--min-pn'"), "{}", e.1);
        assert!(e.1.contains("did you mean '--min-pm'?"), "{}", e.1);
    }
}
