//! `fastspice analyze distortion | noise`: the spectral analyses of crate fs-analysis
//! ([`fs_analysis::distortion`], [`fs_analysis::noise`]) of the transient of a `.raw`
//! (fastspice or LTspice), of a `.noise` spectrum (noise only), or of a deck simulated first.
//! Own argument parser and loader; [`super::run`] dispatches here.
//!
//! ```text
//! fastspice analyze distortion run.raw V(out) [--freq F | --tones F1,F2] [--harmonics N]
//!                   [--cycles N] [--window W] [--points N] [--band LO,HI] [--from T] [--to T]
//! fastspice analyze noise run.raw V(out) [--fs F] [--segment N] [--window W] [--band LO,HI]...
//!                   [--no-detrend] [--from T] [--to T]
//! ```

use super::{EXIT_NEGATIVE, WINDOWS, is_raw, num, simulate, unit_of, usage_error};
use crate::cli::{Comp, Help, Opt, Pos, RAW_OR_DECK_GLOB, Section, flag, opt};
use fs_analysis::distortion::DistortionOptions;
use fs_analysis::noise::NoiseOptions;
use fs_analysis::{Run, RunSet, Signal};
use fs_dsp::Window as Win;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

const DISTORTION: &[Opt] = &[
    opt(
        "--freq",
        "F",
        Comp::Free,
        "The fundamental in Hz. Default: from the signal's rising crossings.",
    ),
    opt(
        "--tones",
        "F1,F2",
        Comp::Free,
        "Two-tone mode: the intermodulation products and IMD. Excludes --freq.",
    ),
    opt(
        "--harmonics",
        "N",
        Comp::Free,
        "Highest harmonic order in THD. Default: 9, as .four.",
    ),
    opt(
        "--cycles",
        "N",
        Comp::Free,
        "Analyse the last N whole periods of the window. Default: all.",
    ),
    opt(
        "--window",
        "W",
        Comp::Values(WINDOWS),
        "FFT window: rect, hann, hamming or blackman. Default: rect over whole periods, as \
         .four.",
    ),
    opt(
        "--points",
        "N",
        Comp::Free,
        "FFT length, a power of two. Default: automatic, 1024 to 1048576.",
    ),
    opt(
        "--band",
        "LO,HI",
        Comp::Free,
        "The band of THD+N, SINAD, SNR and SFDR in Hz. Default: DC to Nyquist.",
    ),
];

const NOISE: &[Opt] = &[
    opt(
        "--fs",
        "F",
        Comp::Free,
        "Resampling rate in Hz. Default: the mean point rate of the window.",
    ),
    opt(
        "--segment",
        "N",
        Comp::Free,
        "Welch segment length, a power of two. Default: at least 7 half-overlapped segments.",
    ),
    opt(
        "--window",
        "W",
        Comp::Values(WINDOWS),
        "FFT window: rect, hann, hamming or blackman. Default: hann.",
    ),
    opt(
        "--band",
        "LO,HI",
        Comp::Free,
        "A band in Hz; repeatable. Default: the whole spectrum but DC.",
    )
    .multi(),
    flag("--no-detrend", "Keep each segment's mean."),
];

const COMMON: &[Opt] = &[
    opt(
        "--signal",
        "S",
        Comp::Free,
        "A trace to analyse, e.g. V(out); same as a SIGNAL argument.",
    )
    .multi(),
    opt(
        "--from",
        "T",
        Comp::Free,
        "Start of the time window in s (SPICE suffixes). Default: the start of the run.",
    ),
    opt(
        "--to",
        "T",
        Comp::Free,
        "End of the time window in s. Default: the end of the run.",
    ),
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
    flag("--fail", "Exit 9 when a signal has no result."),
    flag(
        "--no-ltspice-lib",
        "When simulating a deck, do not search the local LTspice install's libraries.",
    ),
];

const SOURCE: Pos = Pos {
    name: "source",
    comp: Comp::Glob(RAW_OR_DECK_GLOB),
    rest: false,
};

const SIGNALS: Pos = Pos {
    name: "signal",
    comp: Comp::Free,
    rest: true,
};

/// `fastspice analyze distortion`.
pub static HELP_DISTORTION: Help = Help {
    name: "analyze distortion",
    summary: "THD, THD+N, SINAD, SNR, SFDR, ENOB; two-tone IMD",
    usage: &["analyze distortion RUN.raw|DECK SIGNAL... [OPTIONS]"],
    about: "Harmonic distortion of a sine in the transient of a .raw, per signal and .step \
            run: the fundamental, the harmonics (amplitude, dBc, phase in the .four \
            convention), THD (orders 2..N, LTspice's \"Partial Harmonic Distortion\"), \
            THD+N, SINAD, SNR, SFDR and ENOB; with --tones the two-tone intermodulation \
            products and IMD. A deck is simulated first, as for 'fastspice analyze'.",
    positionals: &[SOURCE, SIGNALS],
    sections: &[
        Section {
            title: "Distortion options",
            opts: DISTORTION,
        },
        Section {
            title: "Common options",
            opts: COMMON,
        },
    ],
    examples: &[
        (
            "analyze distortion amp.raw V(out) --freq 1k --harmonics 5",
            "THD up to the 5th harmonic of a 1 kHz sine",
        ),
        (
            "analyze distortion mix.raw V(out) --tones 1meg,1.1meg --json",
            "Two-tone intermodulation, as JSON",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a signal without result too, unless --fail)"),
        ("2", "usage error"),
        (
            "4",
            "I/O error: the raw is missing, unreadable or has no transient",
        ),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        ("9", "a signal has no result, with --fail"),
    ],
    hidden: false,
    extends: None,
};

/// `fastspice analyze noise`.
pub static HELP_NOISE: Help = Help {
    name: "analyze noise",
    summary: "Welch PSD and band RMS noise; .noise integration",
    usage: &["analyze noise RUN.raw|DECK SIGNAL... [OPTIONS]"],
    about: "Noise of a transient: the Welch power spectral density and the RMS noise per \
            band. Of a .noise spectrum (the raw's .noise plot, e.g. V(onoise), in \
            unit/sqrt(Hz)): the band RMS as the integral of the squared density (LTspice's \
            INTEG of a .noise trace); --from / --to then do not apply. A deck is simulated \
            first, as for 'fastspice analyze'.",
    positionals: &[SOURCE, SIGNALS],
    sections: &[
        Section {
            title: "Noise options",
            opts: NOISE,
        },
        Section {
            title: "Common options",
            opts: COMMON,
        },
    ],
    examples: &[
        (
            "analyze noise adc.raw V(out) --band 20,20k",
            "RMS noise of V(out) in the audio band",
        ),
        (
            "analyze noise lna.raw V(onoise) --band 1k,1meg --json",
            "Integrated output noise of a .noise analysis, as JSON",
        ),
    ],
    exit_codes: &[
        ("0", "ok (a signal without result too, unless --fail)"),
        ("2", "usage error"),
        (
            "4",
            "I/O error: the raw is missing, unreadable or has no transient or .noise",
        ),
        (
            "1, 3, ...",
            "a simulated deck failed: the simulation's own exit code",
        ),
        ("9", "a signal has no result, with --fail"),
    ],
    hidden: false,
    extends: None,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Distortion,
    Noise,
}

#[derive(Debug)]
struct Args {
    kind: Kind,
    source: PathBuf,
    signals: Vec<String>,
    steps: Option<Vec<usize>>,
    json: bool,
    fail: bool,
    ltspice_lib: bool,
    dist: DistortionOptions,
    noise: NoiseOptions,
}

fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

fn pair(v: &str, what: &str) -> Result<(f64, f64), (i32, String)> {
    let mut p = v.split(',');
    match (p.next(), p.next(), p.next()) {
        (Some(a), Some(b), None) => Ok((num(a.trim(), what)?, num(b.trim(), what)?)),
        _ => Err(usage(format!(
            "{what} {v}: need two comma-separated values"
        ))),
    }
}

fn count(v: &str, what: &str) -> Result<usize, (i32, String)> {
    v.trim()
        .parse::<usize>()
        .map_err(|_| usage(format!("{what} {v}: need a non-negative integer")))
}

fn window(v: &str) -> Result<Win, (i32, String)> {
    Win::parse(v).ok_or_else(|| {
        usage(format!(
            "--window {v}: need rect, hann, hamming or blackman"
        ))
    })
}

/// `args` are the arguments after `analyze` (the kind first).
fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let kind = match args.first().map(String::as_str) {
        Some("distortion") => Kind::Distortion,
        Some("noise") => Kind::Noise,
        _ => return Err(usage("not a spectral analysis kind")),
    };
    let mut a = Args {
        kind,
        source: PathBuf::new(),
        signals: vec![],
        steps: None,
        json: false,
        fail: false,
        ltspice_lib: true,
        dist: DistortionOptions::default(),
        noise: NoiseOptions::default(),
    };
    let (mut from, mut to) = (None, None);
    let mut source = None;
    let mut it = args[1..].iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        let d = kind == Kind::Distortion;
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--signal" => a.signals.push(val(s)?),
            "--from" => from = Some(num(&val(s)?, s)?),
            "--to" => to = Some(num(&val(s)?, s)?),
            "--window" if d => a.dist.window = Some(window(&val(s)?)?),
            "--window" => a.noise.window = window(&val(s)?)?,
            "--band" if d => a.dist.band = Some(pair(&val(s)?, s)?),
            "--band" => a.noise.bands.push(pair(&val(s)?, s)?),
            "--freq" if d => a.dist.freq = Some(num(&val(s)?, s)?),
            "--tones" if d => a.dist.tones = Some(pair(&val(s)?, s)?),
            "--harmonics" if d => a.dist.harmonics = count(&val(s)?, s)?,
            "--cycles" if d => a.dist.cycles = Some(count(&val(s)?, s)?),
            "--points" if d => a.dist.points = Some(count(&val(s)?, s)?),
            "--fs" if !d => a.noise.fs = Some(num(&val(s)?, s)?),
            "--segment" if !d => a.noise.segment = Some(count(&val(s)?, s)?),
            "--no-detrend" if !d => a.noise.detrend = false,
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
                let (own, other, other_name) = if d {
                    (&HELP_DISTORTION, &HELP_NOISE, "noise")
                } else {
                    (&HELP_NOISE, &HELP_DISTORTION, "distortion")
                };
                let mut m = crate::cli::unknown_option(o, own.flags());
                if other.flags().contains(&o) {
                    let _ = write!(m, "\n  hint: {o} is an option of 'analyze {other_name}'");
                }
                return Err(usage(m));
            }
            p => {
                if source.is_none() {
                    source = Some(PathBuf::from(p));
                } else {
                    a.signals.push(p.to_string());
                }
            }
        }
    }
    a.source = source.ok_or_else(|| usage("no .raw file or deck given"))?;
    match kind {
        Kind::Distortion => {
            a.dist.signals = a.signals.clone();
            a.dist.from = from;
            a.dist.to = to;
            a.dist.validate().map_err(usage)?;
        }
        Kind::Noise => {
            a.noise.signals = a.signals.clone();
            a.noise.from = from;
            a.noise.to = to;
            a.noise.validate().map_err(usage)?;
        }
    }
    Ok(Some(a))
}

/// Reads the transient runs (noise: the `.noise` runs when the raw has them) of `raw` with the
/// selected signals; sets `noise.spectrum` for a `.noise` raw.
fn load(a: &mut Args, raw: &Path, err: &mut String) -> Result<RunSet, i32> {
    let bytes = std::fs::read(raw).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let rf = fs_out::raw::read_raw(&bytes).map_err(|e| {
        let _ = writeln!(err, "fastspice analyze: {}: {e}", raw.display());
        4
    })?;
    let of = |k: fs_out::AnalysisKind| -> Vec<&fs_out::Plot> {
        rf.plots
            .iter()
            .filter(|p| p.kind == k && p.npoints() > 1)
            .collect()
    };
    let mut plots = vec![];
    if a.kind == Kind::Noise {
        plots = of(fs_out::AnalysisKind::Noise);
        a.noise.spectrum = !plots.is_empty();
    }
    if plots.is_empty() {
        plots = of(fs_out::AnalysisKind::Tran)
            .into_iter()
            .filter(|p| !p.is_complex())
            .collect();
    }
    if plots.is_empty() {
        let need = if a.kind == Kind::Noise {
            "no transient (or .noise) in the raw (noise needs a .tran or a .noise)"
        } else {
            "no transient in the raw (distortion needs a .tran)"
        };
        let _ = writeln!(err, "fastspice analyze: {}: {need}", raw.display());
        return Err(4);
    }
    let mut cols = vec![];
    for t in &a.signals {
        let Some(i) = plots[0]
            .names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(t))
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
        cols.push((plots[0].names[i].clone(), i, unit_of(ty)));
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

/// `fastspice analyze distortion|noise ...` (`args` from the kind on) with the outputs as
/// strings; returns the exit code.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let mut a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            let help = if args[0] == "noise" {
                &HELP_NOISE
            } else {
                &HELP_DISTORTION
            };
            out.push_str(&help.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            let cmd = format!("analyze {}", args.first().map_or("", String::as_str));
            err.push_str(&usage_error(cmd.trim_end(), &m));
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
    let (doc, notices, ok) = match a.kind {
        Kind::Distortion => {
            let rep = fs_analysis::distortion::analyze(&set, &a.dist);
            let doc = if a.json {
                rep.json() + "\n"
            } else {
                rep.meas_lines()
            };
            (doc, rep.notices(), rep.all_ok())
        }
        Kind::Noise => {
            let rep = fs_analysis::noise::analyze(&set, &a.noise);
            let doc = if a.json {
                rep.json() + "\n"
            } else {
                rep.meas_lines()
            };
            (doc, rep.notices(), rep.all_ok())
        }
    };
    out.push_str(&doc);
    // notices go to stderr whatever the format (loud)
    for n in notices {
        let _ = writeln!(err, "fastspice analyze: {n}");
    }
    if a.fail && !ok { EXIT_NEGATIVE } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn parses_distortion_options() {
        let p = parse(&a(
            "distortion r.raw V(a) --freq 1k --harmonics 5 --cycles 2 --window hann \
             --points 4096 --band 10,20k --from 1m --to 3m --steps 2 --json --fail",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(p.kind, Kind::Distortion);
        assert_eq!(p.dist.signals, ["V(a)"]);
        assert_eq!(p.dist.freq, Some(1e3));
        assert_eq!(p.dist.harmonics, 5);
        assert_eq!(p.dist.cycles, Some(2));
        assert_eq!(p.dist.window, Some(Win::Hann));
        assert_eq!(p.dist.points, Some(4096));
        assert_eq!(p.dist.band, Some((10.0, 20e3)));
        assert_eq!((p.dist.from, p.dist.to), (Some(1e-3), Some(3e-3)));
        assert_eq!(p.steps, Some(vec![2]));
        assert!(p.json && p.fail);
    }

    #[test]
    fn parses_noise_options() {
        let p = parse(&a(
            "noise r.raw --signal V(onoise) --fs 1meg --segment 1024 --window blackman \
             --band 10,1k --band 1k,100k --no-detrend",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(p.kind, Kind::Noise);
        assert_eq!(p.noise.signals, ["V(onoise)"]);
        assert_eq!(p.noise.fs, Some(1e6));
        assert_eq!(p.noise.segment, Some(1024));
        assert_eq!(p.noise.window, Win::Blackman);
        assert_eq!(p.noise.bands, [(10.0, 1e3), (1e3, 100e3)]);
        assert!(!p.noise.detrend);
    }

    #[test]
    fn rejects_bad_options() {
        let bad = [
            "distortion r.raw V(a) --fs 1k",                 // noise option
            "noise r.raw V(a) --freq 1k",                    // distortion option
            "distortion r.raw V(a) --freq 1k --tones 1k,2k", // excluded pair
            "distortion r.raw V(a) --window kaiser",
            "distortion r.raw V(a) --band 10",
            "noise r.raw V(a) --segment 1000",
            "noise r.raw",
            "distortion",
        ];
        for b in bad {
            assert_eq!(parse(&a(b)).err().map(|e| e.0), Some(2), "{b}");
        }
        assert!(parse(&a("noise --help")).unwrap().is_none());
    }

    /// Every flag of both help tables is one the parser of that kind accepts.
    #[test]
    fn help_tables_match_parser() {
        for (kind, h) in [("distortion", &HELP_DISTORTION), ("noise", &HELP_NOISE)] {
            for f in crate::analyze::table_flag_args(h) {
                let mut args = a(&format!("{kind} x.raw V(a)"));
                args.extend(f.iter().cloned());
                assert!(
                    !crate::analyze::is_unknown_option(&parse(&args)),
                    "{kind} {f:?}"
                );
            }
        }
    }

    #[test]
    fn unknown_option_hints() {
        let e = parse(&a("distortion x.raw V(a) --harmonic 5")).unwrap_err();
        assert_eq!(e.0, 2);
        assert!(e.1.contains("unknown option '--harmonic'"), "{}", e.1);
        assert!(e.1.contains("did you mean '--harmonics'?"), "{}", e.1);
        let e = parse(&a("noise x.raw V(a) --freq 1k")).unwrap_err();
        assert!(
            e.1.contains("--freq is an option of 'analyze distortion'"),
            "{}",
            e.1
        );
    }
}
