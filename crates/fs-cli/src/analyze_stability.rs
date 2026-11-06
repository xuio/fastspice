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

use crate::analyze::{EXIT_NEGATIVE, is_raw, num, simulate};
use fs_analysis::stability::{AcRun, AcSet, InputKind, StabilityOptions};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
fastspice analyze stability <RUN.raw | DECK> SIGNAL [--denom B] [--negate]
                  [--input loop|response] [--from F] [--to F] [--bw-drop DB]
                  [--min-pm DEG] [--min-gm DB] [--steps LIST] [--json] [--fail] [--no-ltspice-lib]
  Loop / AC stability metrics of the AC sweep of a .raw (or of a deck simulated first, as
  fastspice -b DECK), per .step run; the deck needs no extra command.
  SIGNAL, --signal S  the trace: the loop gain T (default) or a response; A/B is the ratio of two
                traces (e.g. V(x)/V(y), a Middlebrook injection), a leading - negates it
  --denom B     the ratio SIGNAL / B (same as SIGNAL written A/B)
  --negate      use -T (when the measured ratio carries the loop's inversion)
  --input K     loop (default): crossover, phase margin, -180 deg frequency, gain margin,
                Q from the phase margin, and -3 dB bandwidth / peaking / Q of the closed loop
                T / (1 + T); response: -3 dB bandwidth / peaking / Q of the trace itself
  --from, --to  frequency window in Hz (SPICE suffixes)
  --bw-drop DB  bandwidth drop below the level at the first point (default 3.0103 = half power)
  --min-pm DEG, --min-gm DB  verdict thresholds (default 0, 0): a loop run passes when it has
                a crossover, PM >= min-pm and GM >= min-gm (or no -180 deg crossing in the sweep)
  --fail        exit 9 when a run does not pass or failed
  Crossings are interpolated linearly in log10 f; the phase is unwrapped from the first point
  in (-180, 180]; PM is wrapped into (-180, 180]; the -180 deg crossings are those of
  -180 + 360 k. Exit codes as fastspice analyze --help (4: no AC sweep in the raw).";

#[derive(Debug)]
struct Args {
    source: PathBuf,
    steps: Option<Vec<usize>>,
    json: bool,
    fail: bool,
    ltspice_lib: bool,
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
                return Err(usage(format!(
                    "unknown option {o} (fastspice analyze stability --help)"
                )));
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
    a.source = source
        .ok_or_else(|| usage("no .raw file or deck given (fastspice analyze stability --help)"))?;
    match signals.len() {
        0 => return Err(usage("no signal given (the loop gain, e.g. V(x)/V(y))")),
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

fn complex(c: &fs_out::Column) -> Vec<[f64; 2]> {
    match c {
        fs_out::Column::Real(v) => v.iter().map(|&x| [x, 0.0]).collect(),
        fs_out::Column::Complex(v) => v.iter().map(|z| [z.re, z.im]).collect(),
    }
}

/// Reads the AC runs of `raw` with the selected trace(s).
fn load(a: &mut Args, raw: &Path, err: &mut String) -> Result<AcSet, i32> {
    let bytes = std::fs::read(raw).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let rf = fs_out::raw::read_raw(&bytes).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let plots: Vec<&fs_out::Plot> = rf
        .plots
        .iter()
        .filter(|p| p.kind == fs_out::AnalysisKind::Ac && p.npoints() > 1)
        .collect();
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice analyze: {}: no AC sweep in the raw (stability needs a .ac)",
            raw.display()
        );
        return Err(4);
    }
    let (ni, di) = match resolve(&plots[0].names, &mut a.o) {
        Ok(c) => c,
        Err(m) => {
            let _ = writeln!(err, "fastspice analyze: {m} in {}", raw.display());
            return Err(2);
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
        .map(|&si| {
            let p = plots[si];
            AcRun {
                step: si + 1,
                label: labels.as_ref().map(|l| l[si].clone()),
                f: p.x().to_vec(),
                num: complex(&p.cols[ni]),
                den: di.map(|j| complex(&p.cols[j])),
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
            out.push_str(USAGE);
            out.push('\n');
            return 0;
        }
        Err((code, m)) => {
            let _ = writeln!(err, "fastspice analyze: {m}");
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
        for bad in [
            "r.raw",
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
}
