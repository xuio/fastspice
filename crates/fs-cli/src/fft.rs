//! `fastspice fft RUN.raw TRACE...`: amplitude spectra of transient traces of a `.raw`
//! Post-processing only, with the web view's FFT definition (fs-dsp `spectrum`: each
//! run resampled to N even points over the window, windowed, real FFT, |X| / sum(w), x2 except
//! DC and Nyquist), so the browser can compute its FFT view in the engine's worker and the CLI
//! gives the same numbers.

use crate::cli::{Comp, Help, Pos, RAW_GLOB, Section, flag, opt};
use crate::emi::{jn, js, num, par_map, usage};
use crate::pool::JobsSpec;
use crate::rawsel::step_labels;
use fs_dsp::{Window, db, next_pow2, spectrum};
use std::fmt::Write as _;
use std::path::PathBuf;

/// `fastspice fft --help` (the table the help, completions and hints come from).
pub static HELP: Help = Help {
    name: "fft",
    summary: "Amplitude spectra of a .raw's traces",
    usage: &["fft RUN.raw TRACE... [OPTIONS]"],
    about: "Amplitude spectrum of transient traces of a .raw (fastspice or LTspice), one per \
            trace and .step run: each run is resampled to N evenly spaced points over the \
            window (linear interpolation), windowed and transformed; amplitude = |X(f)| / \
            sum(window), doubled except at DC and Nyquist (the peak amplitude of a sine on a \
            bin). Post-processing only; the web view's FFT definition. Not LTspice's FFT (no \
            compression handling, no zero-padding choice).",
    positionals: &[
        Pos {
            name: "raw",
            comp: Comp::Glob(RAW_GLOB),
            rest: false,
        },
        Pos {
            name: "trace",
            comp: Comp::Free,
            rest: true,
        },
    ],
    sections: &[
        Section {
            title: "Spectrum",
            opts: &[
                opt(
                    "--from",
                    "T",
                    Comp::Free,
                    "Start of the analysis window in s (SPICE suffixes). Default: the whole \
                     run (the intersection of all .step runs).",
                ),
                opt("--to", "T", Comp::Free, "End of the analysis window in s."),
                opt(
                    "--points",
                    "N",
                    Comp::Free,
                    "A power of two from 4 to 16777216. Default: the smallest power of two >= \
                     the stored points in the window, from 1024 to 262144 (as the web view).",
                ),
                opt(
                    "--window",
                    "KIND",
                    Comp::Values(&["rect", "hann", "hamming", "blackman"]),
                    "rect, hann (default), hamming or blackman.",
                ),
                opt(
                    "--steps",
                    "LIST",
                    Comp::Free,
                    "The .step runs, a 1-based comma list. Default: all.",
                ),
                opt(
                    "--lisn",
                    "L,N",
                    Comp::Free,
                    "Also CM = (L + N) / 2 and DM = (L - N) / 2 of the pair.",
                ),
                flag(
                    "--db",
                    "20 log10 of the amplitude (dB of the trace's unit) instead of the \
                     amplitude.",
                ),
            ],
        },
        Section {
            title: "Output",
            opts: &[
                flag(
                    "--csv",
                    "One row per bin: f_hz, then one column per trace and run (default).",
                ),
                flag(
                    "--json",
                    "{format, n, df, window, from, to, series: [{name, run, label, unit, \
                     mag}]}.",
                ),
                opt(
                    "--bin",
                    "FILE",
                    Comp::File,
                    "Write the values as little-endian f64, series after series (n / 2 + 1 \
                     each); the JSON then has each series' offset (in values) instead of mag.",
                ),
                opt(
                    "-j, --jobs",
                    "N|auto|max",
                    Comp::Values(&["auto", "max"]),
                    "Threads (series side by side): N, auto (default) or max; the same output \
                     for every value.",
                ),
            ],
        },
    ],
    examples: &[
        (
            "fft amp.raw V(out) --window blackman --db",
            "Spectrum of V(out) in dB",
        ),
        (
            "fft amp.raw V(out) --json --bin out.f64",
            "JSON description, values in a binary file",
        ),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error"),
        (
            "4",
            "I/O error (raw missing or unreadable, --bin not writable)",
        ),
    ],
    hidden: false,
    extends: None,
};

const MAX_JOBS: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Csv,
    Json,
}

#[derive(Debug)]
struct Args {
    raw: PathBuf,
    traces: Vec<String>,
    lisn: Option<(String, String)>,
    from: Option<f64>,
    to: Option<f64>,
    points: Option<usize>,
    window: Window,
    steps: Option<Vec<usize>>,
    db: bool,
    format: Format,
    bin: Option<PathBuf>,
    jobs: JobsSpec,
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let mut a = Args {
        raw: PathBuf::new(),
        traces: vec![],
        lisn: None,
        from: None,
        to: None,
        points: None,
        window: Window::Hann,
        steps: None,
        db: false,
        format: Format::Csv,
        bin: None,
        jobs: JobsSpec::Auto,
    };
    let mut raw = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--lisn" => {
                let v = val("--lisn")?;
                let Some((l, n)) = v.split_once(',') else {
                    return Err(usage("--lisn needs L,N (two trace names)"));
                };
                a.lisn = Some((l.trim().to_string(), n.trim().to_string()));
            }
            "--from" => a.from = Some(num(&val("--from")?, "--from")?),
            "--to" => a.to = Some(num(&val("--to")?, "--to")?),
            "--points" => {
                let v = val("--points")?;
                a.points = Some(
                    v.parse::<usize>()
                        .ok()
                        .filter(|n| (4..=1 << 24).contains(n) && n.is_power_of_two())
                        .ok_or_else(|| {
                            usage(format!("--points: a power of two from 4 to 16777216: {v}"))
                        })?,
                );
            }
            "--window" => {
                let v = val("--window")?;
                a.window = Window::parse(&v).ok_or_else(|| {
                    usage(format!("--window: rect, hann, hamming or blackman: {v}"))
                })?;
            }
            "--steps" => {
                let v = val("--steps")?;
                let mut l = vec![];
                for w in v.split(',').map(str::trim) {
                    l.push(
                        w.parse::<usize>()
                            .ok()
                            .filter(|&n| n >= 1)
                            .ok_or_else(|| usage(format!("--steps: 1-based run numbers: {v}")))?,
                    );
                }
                a.steps = Some(l);
            }
            "--db" => a.db = true,
            "--json" => a.format = Format::Json,
            "--csv" => a.format = Format::Csv,
            "--bin" => a.bin = Some(PathBuf::from(val("--bin")?)),
            "--jobs" | "-j" => {
                let v = val("--jobs")?;
                a.jobs = JobsSpec::parse(&v, MAX_JOBS)
                    .ok_or_else(|| usage(format!("--jobs: 1 to {MAX_JOBS}, auto or max: {v}")))?;
            }
            o if o.starts_with("--") => {
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
            }
            p => {
                if raw.is_none() {
                    raw = Some(PathBuf::from(p));
                } else {
                    a.traces.push(p.to_string());
                }
            }
        }
    }
    a.raw = raw.ok_or_else(|| usage("no .raw file given"))?;
    crate::analyze::bin_is_not_input(a.bin.as_deref(), &a.raw).map_err(|m| usage(&m))?;
    if let Some((l, n)) = &a.lisn {
        for t in [l, n] {
            if !a.traces.iter().any(|x| x.eq_ignore_ascii_case(t)) {
                a.traces.push(t.clone());
            }
        }
    }
    if a.traces.is_empty() {
        return Err(usage("no trace given (e.g. V(out))"));
    }
    if let (Some(f), Some(t)) = (a.from, a.to) {
        if t <= f {
            return Err(usage("--to must be after --from"));
        }
    }
    Ok(Some(a))
}

/// The unit of a raw variable type (the spectrum keeps the trace's unit).
fn unit(ty: &str) -> &'static str {
    if ty == "voltage" {
        "V"
    } else if ty.contains("current") {
        "A"
    } else {
        ""
    }
}

struct Series {
    name: String,
    run: usize,
    label: Option<String>,
    unit: &'static str,
    mag: Vec<f64>,
}

pub fn main(args: &[String]) -> i32 {
    let mut out = String::new();
    let mut err = String::new();
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&crate::cli::usage_error("fft", &m));
            return code;
        }
    };
    let rf = match std::fs::read(&a.raw).and_then(|b| fs_out::raw::read_raw(&b)) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "fastspice fft: {}: {e}", a.raw.display());
            return 4;
        }
    };
    let plots: Vec<&fs_out::Plot> = rf
        .plots
        .iter()
        .filter(|p| p.kind == fs_out::AnalysisKind::Tran && !p.is_complex() && p.npoints() > 1)
        .collect();
    if plots.is_empty() {
        let _ = writeln!(
            err,
            "fastspice fft: {}: no transient in the raw",
            a.raw.display()
        );
        return 4;
    }
    let mut cols = vec![];
    for t in &a.traces {
        let Some(i) = plots[0]
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(t))
        else {
            let names: Vec<&str> = plots[0].names.iter().skip(1).map(String::as_str).collect();
            let _ = writeln!(
                err,
                "fastspice fft: no trace {t} in {} (traces: {})",
                a.raw.display(),
                names.join(" ")
            );
            return 2;
        };
        let ty = rf.header.vars.get(i).map_or("", |v| v.1.as_str());
        cols.push((plots[0].names[i].clone(), i, unit(ty)));
    }
    // window: the given range clamped to every run (as `emi` and the web view)
    let mut lo = a.from.unwrap_or(f64::NEG_INFINITY);
    let mut hi = a.to.unwrap_or(f64::INFINITY);
    for p in &plots {
        let x = p.x();
        if x[0] > lo {
            lo = x[0];
        }
        if x[x.len() - 1] < hi {
            hi = x[x.len() - 1];
        }
    }
    if hi <= lo || hi.is_nan() || lo.is_nan() {
        let _ = writeln!(
            err,
            "fastspice fft: empty window (check --from / --to against the run)"
        );
        return 2;
    }
    let selected: Vec<usize> = match &a.steps {
        Some(s) => {
            if let Some(&bad) = s.iter().find(|&&i| i > plots.len()) {
                let _ = writeln!(
                    err,
                    "fastspice fft: --steps {bad}: the raw has {} run(s)",
                    plots.len()
                );
                return 2;
            }
            s.iter().map(|i| i - 1).collect()
        }
        None => (0..plots.len()).collect(),
    };
    let labels = if plots.len() > 1 {
        step_labels(&a.raw, plots.len())
    } else {
        None
    };
    // N: the stored points in the window of the longest run (the web view's default)
    let n = a.points.unwrap_or_else(|| {
        let most = plots
            .iter()
            .map(|p| p.x().iter().filter(|&&t| t >= lo && t <= hi).count())
            .max()
            .unwrap_or(0);
        next_pow2(most as f64, 1024, 1 << 18)
    });
    let real = |p: &fs_out::Plot, i: usize| -> Vec<f64> {
        match &p.cols[i] {
            fs_out::Column::Real(v) => v.clone(),
            fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
        }
    };
    // (run, name, unit, y): run-major, the traces in the given order, then CM and DM
    let mut tasks: Vec<(usize, String, &'static str, Vec<f64>)> = vec![];
    for &si in &selected {
        let p = plots[si];
        let first = tasks.len();
        for (name, i, u) in &cols {
            tasks.push((si, name.clone(), u, real(p, *i)));
        }
        if let Some((l, nn)) = &a.lisn {
            let pos = |t: &str| cols.iter().position(|c| c.0.eq_ignore_ascii_case(t));
            if let (Some(li), Some(ni)) = (pos(l), pos(nn)) {
                let (cm, dm) = fs_emi::cm_dm(&tasks[first + li].3, &tasks[first + ni].3);
                let u = cols[li].2;
                tasks.push((si, "CM".into(), u, cm));
                tasks.push((si, "DM".into(), u, dm));
            }
        }
    }
    let workers = crate::pool::profile(a.jobs).workers.max(1);
    let window = a.window;
    let spectra = par_map(&tasks, workers, |(si, _, _, y)| {
        spectrum(plots[*si].x(), y, n, window, lo, hi)
    });
    let df = spectra.first().map_or(0.0, |s| s.df);
    let series: Vec<Series> = tasks
        .into_iter()
        .zip(spectra)
        .map(|((si, name, unit, _), s)| Series {
            name,
            run: si + 1,
            label: labels.as_ref().map(|l| l[si].clone()),
            unit,
            mag: if a.db {
                s.mag.iter().map(|&m| db(m)).collect()
            } else {
                s.mag
            },
        })
        .collect();
    if let Some(path) = &a.bin {
        let mut b = Vec::with_capacity(series.iter().map(|s| s.mag.len() * 8).sum());
        for s in &series {
            for v in &s.mag {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        if let Err(e) = std::fs::write(path, b) {
            let _ = writeln!(err, "fastspice fft: {}: {e}", path.display());
            return 4;
        }
    }
    match a.format {
        Format::Csv => csv(&series, df, plots.len() > 1, out),
        Format::Json => json(&a, n, df, (lo, hi), &series, out),
    }
    0
}

/// CSV; the column names carry the run when the raw has several (`runs`).
fn csv(series: &[Series], df: f64, runs: bool, out: &mut String) {
    out.push_str("f_hz");
    for s in series {
        let name = if runs {
            format!("{} #{}", s.name, s.run)
        } else {
            s.name.clone()
        };
        out.push(',');
        if name.contains([',', '"']) {
            let _ = write!(out, "\"{}\"", name.replace('"', "\"\""));
        } else {
            out.push_str(&name);
        }
    }
    out.push('\n');
    let bins = series.first().map_or(0, |s| s.mag.len());
    for k in 0..bins {
        let _ = write!(out, "{:?}", k as f64 * df);
        for s in series {
            let _ = write!(out, ",{:?}", s.mag[k]);
        }
        out.push('\n');
    }
}

fn json(a: &Args, n: usize, df: f64, win: (f64, f64), series: &[Series], out: &mut String) {
    let _ = write!(
        out,
        "{{\"format\":\"fastspice-fft-1\",\"raw\":{},\"n\":{n},\"df\":{},\"window\":{},\"from\":{},\"to\":{},\"db\":{},\"series\":[",
        js(&a.raw.display().to_string()),
        jn(df),
        js(a.window.name()),
        jn(win.0),
        jn(win.1),
        a.db
    );
    let mut offset = 0usize;
    for (i, s) in series.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"name\":{},\"run\":{},\"label\":{},\"unit\":{},\"len\":{}",
            js(&s.name),
            s.run,
            s.label.as_deref().map_or("null".to_string(), js),
            js(s.unit),
            s.mag.len()
        );
        if a.bin.is_some() {
            let _ = write!(out, ",\"offset\":{offset}");
        } else {
            out.push_str(",\"mag\":[");
            for (k, v) in s.mag.iter().enumerate() {
                if k > 0 {
                    out.push(',');
                }
                out.push_str(&jn(*v));
            }
            out.push(']');
        }
        offset += s.mag.len();
        out.push('}');
    }
    out.push_str("]}\n");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_options() {
        let Ok(Some(x)) = parse(&a(
            "r.raw V(a) --points 4096 --window blackman --lisn V(a),V(b) --db --json --bin o.bin -j 3",
        )) else {
            panic!()
        };
        assert_eq!(x.traces, vec!["V(a)", "V(b)"]);
        assert_eq!(
            (x.points, x.window, x.db),
            (Some(4096), Window::Blackman, true)
        );
        assert_eq!((x.format, x.jobs), (Format::Json, JobsSpec::N(3)));
        for bad in [
            "r.raw V(a) --points 1000",
            "r.raw V(a) --points 2",
            "r.raw V(a) --window kaiser",
            "r.raw",
            "r.raw V(a) --from 2 --to 1",
            "r.raw V(a) --jobs 0",
        ] {
            assert_eq!(parse(&a(bad)).err().map(|e| e.0), Some(2), "{bad}");
        }
    }
}
