//! `fastspice analyze power`: power quantities of (voltage, current) pairs over whole cycles of
//! the settled state, efficiency, and the IEC 61000-3-2 harmonic current verdict (crate
//! fs-analysis, modules `power` and `iec61000_3_2`). Own parser and loader; `analyze.rs`
//! dispatches here.
//!
//! ```text
//! fastspice analyze power run.raw --pair "in=V(l,n);-I(Vmains)" --pair "out=V(out);I(Rload)"
//!                   --input in --output out [--freq 50 | --period-from S] [--iec61000-3-2 A]
//! ```

use crate::analyze::{EXIT_NEGATIVE, is_raw, num, simulate, unit_of};
use fs_analysis::iec61000_3_2::IecClass;
use fs_analysis::power::{PairSpec, PowerOptions};
use fs_analysis::{PeriodSource, Run, RunSet, Signal};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
fastspice analyze power <RUN.raw | DECK> --pair NAME=V;I [--pair ...] [--input N --output N]
                  [--freq F | --period-from S [--level V] [--hyst V]] [--from T] [--to T]
                  [--tol R] [--abstol A] [--cycles N] [--window-cycles K] [--no-settle]
                  [--iec61000-3-2 A|B|C|D [--iec-pair N] [--power W] [--fundamental-current A]]
                  [--steps LIST] [--json] [--fail] [--no-ltspice-lib]
  Power of voltage / current pairs over whole cycles after the settle time (definitions: crate
  fs-analysis, module power). P = mean(v i) as given, Vrms, Irms, S = Vrms Irms, PF = P / S,
  phi1 / DPF = cos phi1 of the fundamentals, Q1 = V1 I1 sin phi1 (fundamental reactive power),
  N = sqrt(S^2 - P^2) (nonactive power; no Budeanu Q), THD (orders 2..40).
  --pair NAME=V;I  V a trace or V(a,b) (= V(a) - V(b)), I a trace, -I(X) negated (a source's
                current counts into its + terminal: input power of V1 is V(..);-I(V1)); a
                device pair (v across, i through) gives its total loss (no switching /
                conduction split); repeatable, or a comma list
  --input N, --output N  efficiency P_out / P_in and loss P_in - P_out
  --freq F      the fundamental in Hz (e.g. 50); default: rising crossings of --period-from
                (default the first pair's voltage), --level / --hyst as settle
  --tol, --abstol, --cycles  settle criterion of every pair's v and i (as settle; defaults
                1e-3, 0, 5); the window is the whole cycles after the settle time
  --window-cycles K  the latest K settled cycles (default all)
  --no-settle   the latest whole cycles without the settle check (notice)
  --iec61000-3-2 CLASS  harmonic currents 2..40 of the input pair (or --iec-pair) against the
                IEC 61000-3-2 limits of class A, B, C or D: PASS / FAIL, margin per order
  --power W     rated / specified power for the class rules (default the measured P)
  --fundamental-current A  Class C manufacturer fundamental current (default measured I1)
  --fail        exit 9 when a run has no result or the IEC verdict is FAIL";

#[derive(Debug)]
struct Args {
    source: PathBuf,
    steps: Option<Vec<usize>>,
    json: bool,
    fail: bool,
    ltspice_lib: bool,
    o: PowerOptions,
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
        o: PowerOptions::default(),
    };
    let mut source = None;
    let (mut freq, mut level, mut hyst) = (None, None, None);
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--pair" | "--signal" => {
                let v = val(s)?;
                let mut l = PairSpec::parse_list(&v).map_err(usage)?;
                a.o.pairs.append(&mut l);
            }
            "--input" => a.o.input = Some(val(s)?),
            "--output" => a.o.output = Some(val(s)?),
            "--from" => a.o.from = Some(num(&val(s)?, s)?),
            "--to" => a.o.to = Some(num(&val(s)?, s)?),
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
            "--freq" => freq = Some(num(&val(s)?, s)?),
            "--period-from" => a.o.period_signal = Some(val(s)?),
            "--level" => level = Some(num(&val(s)?, s)?),
            "--hyst" => hyst = Some(num(&val(s)?, s)?),
            "--tol" => a.o.tol = num(&val(s)?, s)?,
            "--abstol" => a.o.abstol = num(&val(s)?, s)?,
            "--cycles" | "--window-cycles" => {
                let v = val(s)?;
                let n = v
                    .parse::<usize>()
                    .map_err(|_| usage(format!("{s} {v}: need a whole number")))?;
                if s == "--cycles" {
                    a.o.min_cycles = n;
                } else {
                    a.o.window_cycles = Some(n);
                }
            }
            "--no-settle" => a.o.settle = false,
            "--iec61000-3-2" => {
                let v = val(s)?;
                a.o.iec = Some(
                    IecClass::parse(&v)
                        .ok_or_else(|| usage(format!("--iec61000-3-2 {v}: need A, B, C or D")))?,
                );
            }
            "--iec-pair" => a.o.iec_pair = Some(val(s)?),
            "--power" => a.o.power = Some(num(&val(s)?, s)?),
            "--fundamental-current" => a.o.fundamental_current = Some(num(&val(s)?, s)?),
            o if o.starts_with("--") => {
                return Err(usage(format!(
                    "unknown option {o} (fastspice analyze power --help)"
                )));
            }
            p => {
                if source.is_none() {
                    source = Some(PathBuf::from(p));
                } else {
                    let mut l = PairSpec::parse_list(p).map_err(usage)?;
                    a.o.pairs.append(&mut l);
                }
            }
        }
    }
    a.source = source
        .ok_or_else(|| usage("no .raw file or deck given (fastspice analyze power --help)"))?;
    if freq.is_some() && (level.is_some() || hyst.is_some() || a.o.period_signal.is_some()) {
        return Err(usage(
            "--freq gives the period: it excludes --period-from, --level and --hyst",
        ));
    }
    a.o.period = match freq {
        Some(f) => PeriodSource::Freq(f),
        None => PeriodSource::Crossings { level, hyst },
    };
    a.o.validate().map_err(usage)?;
    Ok(Some(a))
}

/// Reads the transient runs of `raw` with the traces the pairs need.
fn load(a: &Args, raw: &Path, err: &mut String) -> Result<RunSet, i32> {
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
        .filter(|p| p.kind == fs_out::AnalysisKind::Tran && !p.is_complex() && p.npoints() > 1)
        .collect();
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice analyze: {}: no transient in the raw (the analysis needs a .tran)",
            raw.display()
        );
        return Err(4);
    }
    let mut cols = vec![];
    for t in a.o.traces() {
        let Some(i) = plots[0]
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(&t))
        else {
            let names: Vec<&str> = plots[0].names.iter().skip(1).map(String::as_str).collect();
            let _ = writeln!(
                err,
                "fastspice analyze: no trace {t} in {} (traces: {})",
                raw.display(),
                names.join(" ")
            );
            return Err(2);
        };
        let ty = rf.header.vars.get(i).map_or("", |v| v.1.as_str());
        // the pair specs name the trace as written; keep that spelling so lookups match
        cols.push((t, i, unit_of(ty)));
    }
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
            Run {
                step: si + 1,
                label: labels.as_ref().map(|l| l[si].clone()),
                x: p.x().to_vec(),
                signals: cols
                    .iter()
                    .map(|(name, i, unit)| Signal {
                        name: name.clone(),
                        unit: (*unit).to_string(),
                        y: match &p.cols[*i] {
                            fs_out::Column::Real(v) => v.clone(),
                            fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
                        },
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(RunSet {
        source: a.source.display().to_string(),
        runs,
    })
}

/// `fastspice analyze power ARGS` (the arguments after `power`), outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let a = match parse(args) {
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
    let set = match load(&a, &raw, err) {
        Ok(s) => s,
        Err(c) => return c,
    };
    let rep = fs_analysis::power::analyze(&set, &a.o);
    if a.json {
        out.push_str(&rep.json());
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

    fn a(s: &[&str]) -> Vec<String> {
        s.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_options() {
        let x = parse(&a(&[
            "r.raw",
            "--pair",
            "in=V(l,n);-I(Vmains),out=V(out);I(Rload)",
            "--input",
            "in",
            "--output",
            "out",
            "--freq",
            "50",
            "--window-cycles",
            "10",
            "--iec61000-3-2",
            "d",
            "--power",
            "150",
            "--json",
            "--fail",
        ]))
        .unwrap()
        .unwrap();
        assert_eq!(x.o.pairs.len(), 2);
        assert_eq!(x.o.pairs[0].v_minus.as_deref(), Some("V(n)"));
        assert_eq!(x.o.period, PeriodSource::Freq(50.0));
        assert_eq!(x.o.iec, Some(IecClass::D));
        assert_eq!((x.o.power, x.o.window_cycles), (Some(150.0), Some(10)));
        assert!(x.json && x.fail);
        assert_eq!(
            x.o.traces(),
            vec!["V(l)", "V(n)", "I(Vmains)", "V(out)", "I(Rload)"]
        );
        assert!(parse(&a(&["--help"])).unwrap().is_none());
    }

    #[test]
    fn rejects_bad_usage() {
        for bad in [
            &["r.raw"][..],
            &["--pair", "p=V(a);I(b)"],
            &["r.raw", "--pair", "p=V(a)"],
            &["r.raw", "--pair", "p=V(a);I(b)", "--input", "p"],
            &["r.raw", "--pair", "p=V(a);I(b)", "--iec61000-3-2", "E"],
            &["r.raw", "--pair", "p=V(a);I(b)", "--power", "10"],
            &[
                "r.raw",
                "--pair",
                "p=V(a);I(b)",
                "--freq",
                "50",
                "--level",
                "1",
            ],
            &["r.raw", "--pair", "p=V(a);I(b)", "--cycles", "1"],
            &["r.raw", "--pair", "p=V(a);I(b)", "--bogus"],
        ] {
            let e = parse(&a(bad));
            assert!(matches!(e, Err((2, _))), "{bad:?}: {e:?}");
        }
    }
}
