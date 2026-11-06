//! `fastspice analyze <kind>`: the post-processing analyses of crate fs-analysis on the
//! transient of a `.raw` (fastspice or LTspice), or of a deck simulated first. Native and wasm32
//! (the web worker runs the same code through the CLI); fs-py calls [`run`].
//!
//! ```text
//! fastspice analyze settle run.raw --signal V(out) [--period-from V(gate) | --freq 66k]
//!                   [--tol 1e-3] [--cycles 5] [--from T] [--to T] [--steps 1,2] [--json] [--fail]
//! fastspice analyze jitter run.raw --signal V(clk) [--edges rising|falling|both] [--level V]
//!                   [--hyst V] [--freq F [--ref fixed|fit]] [--data] [--bins N] [--settle] [--series]
//! fastspice analyze stft run.raw --signal V(out) [--frame T] [--hop T | --overlap R]
//!                   [--points N] [--window W] [--fmin F] [--fmax F] [--max-cells C]
//!                   [--decimate] [--bin FILE] [--json]
//! ```

use fs_analysis::cycles::METRICS;
use fs_analysis::jitter::{Edges, JitterOptions, Reference};
use fs_analysis::{PeriodSource, Run, RunSet, SettleOptions, Signal, StftOptions};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

mod dsp;

/// Exit code of a negative result (e.g. not settled) with `--fail`.
pub const EXIT_NEGATIVE: i32 = 9;

pub const USAGE: &str = "\
fastspice analyze <kind> <RUN.raw | DECK> [SIGNAL...] [--signal S]... [--from T] [--to T]
                  [--steps LIST] [--json] [--fail] [--no-ltspice-lib] [kind options]
  Post-processing analyses of a finished transient (crate fs-analysis); the deck needs no extra
  command. A .raw (fastspice or LTspice) is read; any other path is a deck, simulated first
  with the default options of fastspice -b DECK (one thread; same notices and failure exit
  codes; the .raw next to the deck is overwritten).
  kinds:
    settle      settled-state detection: period, per-cycle mean / RMS / max / min, settle
                time, the whole-cycle window after it
    stats       .step / Monte Carlo statistics of .meas results and trace metrics (fastspice analyze stats --help)
    jitter      edge timing of a clock or data signal: period jitter (RMS, pk-pk),
                cycle-to-cycle jitter, TIE against an ideal clock (+ histogram), DCD
    stability   loop / AC stability of an AC raw (fastspice analyze stability --help)
    stft        short-time FFT (spectrogram): per frame the fastspice fft amplitude spectrum
                of [t0, t0 + frame] in dB (trace unit, peak), a frames x bins grid per signal
                and run, plus each frame's peak bin (DC excluded)
    distortion  THD, THD+N, SINAD, SNR, SFDR, ENOB of a sine; two-tone IMD (fastspice analyze distortion --help)
    noise       Welch PSD and band RMS noise of a transient; band integration of a .noise
                spectrum (fastspice analyze noise --help)
    power       P / RMS / S / PF / DPF / Q1 of V-I pairs, efficiency, IEC 61000-3-2
                harmonics (fastspice analyze power --help)
  common options:
  SIGNAL, --signal S  traces to analyse, e.g. V(out) (case-insensitive; repeatable)
  --from, --to  analysis window in s (SPICE suffixes, e.g. 0.5m); default the whole run
  --steps       .step runs to analyse, 1-based comma list (default all)
  --json        the JSON document (fastspice-analysis-1) on stdout; default .meas-style lines
  --fail        exit 9 when the result is negative (settle: a run is not settled or has no
                period); without it a negative result does not change the exit code
  settle options:
  --freq F      the fundamental in Hz: cycles every 1/F, anchored at the window end
  --period-from S  the signal whose rising crossings give the cycles (default the first
                signal); a clean one is best, e.g. the gate drive of a converter
  --level V, --hyst V  crossing level (default the mid range of the last half) and re-arm
                hysteresis (default 5 % of that range)
  --tol R       relative tolerance on the per-cycle metrics, of max |y| of the final cycle
                (default 1e-3)
  --abstol A    absolute tolerance added, in signal units (default 0)
  --cycles N    cycles that must meet the criterion, the final one included (default 5)
  --metrics L   judged metrics, comma list of mean, rms, max, min (default all)
  --window-cycles K  length of the reported whole-cycle window (default all settled cycles)
  jitter options (definitions: crate fs-analysis, module jitter):
  --edges E     rising (default for a clock), falling or both (default with --data)
  --level V, --hyst V  threshold and re-arm hysteresis (defaults as settle)
  --freq F      ideal clock frequency (TIE against a fixed clock, least-squares phase); with
                --data the bit rate (UI = 1/F); without it the ideal clock is a least-squares fit
  --ref R       fixed (default with --freq) or fit (with --data: --freq is then the nominal rate)
  --data        data edges on a UI grid (needs --freq): TIE and DCD, no period jitter
  --bins N      TIE histogram bins (default 50)
  --settle      start the window at the signal's settle time (settle criterion; --tol, --abstol,
                --cycles, --metrics apply); a signal that does not settle fails
  --series      include the edge times and TIE values in the JSON
  --fail        (jitter) exit 9 when a signal has no result
  stft options:
  --frame T     frame length in s (default the shortest selected window / 16)
  --hop T       frame start spacing in s (default frame * (1 - overlap))
  --overlap R   frame overlap, 0 <= R < 1 (default 0.5; excludes --hop)
  --points N    FFT points per frame, a power of two from 4 to 1048576 (default the smallest
                power of two >= the stored points of a frame, 64 to 65536)
  --window W    rect, hann (default), hamming or blackman
  --fmin F, --fmax F  reported frequency range in Hz (default DC to Nyquist)
  --max-cells C size guard: most values of the whole grid (default 4194304); above it the
                analysis is refused (exit 2) unless --decimate
  --decimate    above --max-cells, raise the hop by the smallest integer factor that fits
                (a notice says so; frames are never truncated)
  --bin FILE    the grid values as little-endian f32 (run, signal, frame, bin order); the
                JSON then has each signal's offset (in values) instead of the db arrays
  exit codes: 0 ok, 2 usage, 4 I/O (raw missing, unreadable or without a transient), the
  simulation's own code when a deck fails (1, 3, ...), 9 as above (7 / 8 are reserved:
  fastspice emi)";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Settle,
    Jitter,
    Stft,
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
    settle: SettleOptions,
    jitter: JitterOptions,
    stft: StftOptions,
    bin: Option<PathBuf>,
}

fn usage(m: impl Into<String>) -> (i32, String) {
    (2, m.into())
}

pub(crate) fn num(s: &str, what: &str) -> Result<f64, (i32, String)> {
    let v = s
        .strip_prefix('+')
        .unwrap_or(s)
        .parse::<f64>()
        .ok()
        .or_else(|| fs_out::si::si_value(s));
    match v {
        Some(v) if v.is_finite() => Ok(v),
        _ => Err(usage(format!("{what} {s}: not a number"))),
    }
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let Some(kind) = args.first() else {
        return Err(usage(format!("no analysis kind given\n{USAGE}")));
    };
    let kind = match kind.as_str() {
        "-h" | "--help" | "help" => return Ok(None),
        "settle" => Kind::Settle,
        "jitter" => Kind::Jitter,
        "stft" => Kind::Stft,
        k => {
            let kinds: Vec<&str> = fs_analysis::KINDS.iter().map(|k| k.0).collect();
            return Err(usage(format!(
                "unknown analysis kind {k} (kinds: {}; fastspice analyze --help)",
                kinds.join(", ")
            )));
        }
    };
    let mut a = Args {
        kind,
        source: PathBuf::new(),
        signals: vec![],
        steps: None,
        json: false,
        fail: false,
        ltspice_lib: true,
        settle: SettleOptions::default(),
        jitter: JitterOptions::default(),
        stft: StftOptions::default(),
        bin: None,
    };
    // kind-specific options seen (one kind's option on another kind is a usage error)
    let (mut settle_only, mut jitter_only, mut settle_tuning) = (None, None, false);
    let mut source = None;
    let (mut freq, mut level, mut hyst) = (None, None, None);
    let mut it = args[1..].iter();
    while let Some(s) = it.next() {
        let mut val = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| usage(format!("{name} needs a value")))
        };
        match s.as_str() {
            "--period-from" | "--window-cycles" => settle_only = Some(s.clone()),
            "--tol" | "--abstol" | "--cycles" | "--metrics" => settle_tuning = true,
            "--edges" | "--data" | "--ref" | "--bins" | "--settle" | "--series" => {
                jitter_only = Some(s.clone())
            }
            _ => {}
        }
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--signal" => a.signals.push(val(s)?),
            "--from" => a.settle.from = Some(num(&val(s)?, s)?),
            "--to" => a.settle.to = Some(num(&val(s)?, s)?),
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
            "--period-from" => a.settle.period_signal = Some(val(s)?),
            "--level" => level = Some(num(&val(s)?, s)?),
            "--hyst" => hyst = Some(num(&val(s)?, s)?),
            "--tol" => a.settle.tol = num(&val(s)?, s)?,
            "--abstol" => a.settle.abstol = num(&val(s)?, s)?,
            "--cycles" | "--window-cycles" => {
                let v = val(s)?;
                let n = v
                    .parse::<usize>()
                    .map_err(|_| usage(format!("{s} {v}: need a whole number")))?;
                if s == "--cycles" {
                    a.settle.min_cycles = n;
                } else {
                    a.settle.window_cycles = Some(n);
                }
            }
            "--metrics" => {
                let v = val(s)?;
                let mut l = vec![];
                for p in v.split(',') {
                    let p = p.trim().to_ascii_lowercase();
                    match METRICS.iter().position(|m| *m == p) {
                        Some(i) if !l.contains(&i) => l.push(i),
                        Some(_) => {}
                        None => {
                            return Err(usage(format!(
                                "--metrics {v}: {p} is not one of {}",
                                METRICS.join(", ")
                            )));
                        }
                    }
                }
                a.settle.metrics = l;
            }
            "--edges" => {
                let v = val(s)?;
                a.jitter.edges =
                    Some(Edges::parse(&v).ok_or_else(|| {
                        usage(format!("--edges {v}: need rising, falling or both"))
                    })?);
            }
            "--ref" => {
                let v = val(s)?;
                a.jitter.reference = Some(match v.to_ascii_lowercase().as_str() {
                    "fit" => Reference::Fit,
                    "fixed" => Reference::Fixed,
                    _ => return Err(usage(format!("--ref {v}: need fixed or fit"))),
                });
            }
            "--bins" => {
                let v = val(s)?;
                a.jitter.bins = v
                    .parse::<usize>()
                    .map_err(|_| usage(format!("--bins {v}: need a whole number")))?;
            }
            "--data" => a.jitter.data = true,
            "--settle" => a.jitter.settle = Some(SettleOptions::default()),
            "--series" => a.jitter.series = true,
            o if kind == Kind::Stft && stft_flag(o) => {
                let v = if o == "--decimate" {
                    String::new()
                } else {
                    val(o)?
                };
                stft_option(&mut a, o, &v)?;
            }
            o if o.starts_with("--") => {
                return Err(usage(format!(
                    "unknown option {o} (fastspice analyze --help)"
                )));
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
    a.source =
        source.ok_or_else(|| usage("no .raw file or deck given (fastspice analyze --help)"))?;
    let other = match a.kind {
        Kind::Settle => jitter_only,
        Kind::Jitter if settle_tuning && a.jitter.settle.is_none() => {
            Some("--tol / --abstol / --cycles / --metrics without --settle".into())
        }
        Kind::Jitter => settle_only,
        // stft has its own options: the settle / jitter ones would be silently ignored
        Kind::Stft => settle_only
            .or(jitter_only)
            .or_else(|| settle_tuning.then(|| "--tol / --abstol / --cycles / --metrics".into())),
    };
    if let Some(o) = other {
        return Err(usage(format!(
            "{o} does not apply to analysis {} (fastspice analyze --help)",
            match a.kind {
                Kind::Settle => "settle",
                Kind::Jitter => "jitter",
                Kind::Stft => "stft",
            }
        )));
    }
    if a.kind == Kind::Jitter {
        let j = &mut a.jitter;
        j.signals = a.signals.clone();
        (j.from, j.to, j.level, j.hyst, j.freq) = (a.settle.from, a.settle.to, level, hyst, freq);
        if let Some(st) = &mut j.settle {
            st.tol = a.settle.tol;
            st.abstol = a.settle.abstol;
            st.min_cycles = a.settle.min_cycles;
            st.metrics = a.settle.metrics.clone();
        }
        a.jitter.validate().map_err(usage)?;
        return Ok(Some(a));
    }
    if freq.is_some() && (level.is_some() || hyst.is_some() || a.settle.period_signal.is_some()) {
        return Err(usage(
            "--freq gives the period: it excludes --period-from, --level and --hyst",
        ));
    }
    a.settle.period = match freq {
        Some(f) => PeriodSource::Freq(f),
        None => PeriodSource::Crossings { level, hyst },
    };
    a.settle.signals = a.signals.clone();
    match kind {
        Kind::Settle => a.settle.validate().map_err(usage)?,
        // validated and returned above
        Kind::Jitter => {}
        Kind::Stft => {
            if a.stft.hop.is_some() && args.iter().any(|x| x == "--overlap") {
                return Err(usage("--hop and --overlap exclude each other"));
            }
            a.stft.signals = a.signals.clone();
            a.stft.from = a.settle.from;
            a.stft.to = a.settle.to;
            a.stft.validate().map_err(usage)?;
        }
    }
    Ok(Some(a))
}

pub(crate) fn unit_of(ty: &str) -> &'static str {
    if ty == "voltage" {
        "V"
    } else if ty.contains("current") {
        "A"
    } else {
        ""
    }
}

pub(crate) fn is_raw(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("raw"))
}

/// Simulates `deck` with the default options (as `fastspice -b deck`); the path of its raw.
pub(crate) fn simulate(deck: &Path, ltspice_lib: bool, err: &mut String) -> Result<PathBuf, i32> {
    let mut o = crate::job::Opts {
        mode: crate::engine::Mode::Run,
        spec: fs_spec::SpecVersion::LATEST,
        raw_double: false,
        write_raw: true,
        raw_stream: None,
        lib_dirs: vec![],
        dialect: None,
        stats: false,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
    };
    if ltspice_lib {
        o.lib_dirs = fs_front::FrontOptions::default()
            .with_ltspice_install()
            .lib_dirs;
    }
    match crate::job::run_batch(deck, &o) {
        Ok(_) => Ok(deck.with_extension("raw")),
        Err(e) => {
            let _ = writeln!(
                err,
                "fastspice analyze: {}: the simulation failed: {}",
                deck.display(),
                e.message()
            );
            Err(e.exit_code())
        }
    }
}

/// Reads the transient runs of `raw` with the selected signals.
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
    // the signals to load: the judged ones plus the period signal
    let mut wanted = a.signals.clone();
    if let Some(p) = &a.settle.period_signal {
        if !wanted.iter().any(|w| w.eq_ignore_ascii_case(p)) {
            wanted.push(p.clone());
        }
    }
    let mut cols = vec![];
    for t in &wanted {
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

/// Run `fastspice analyze ARGS` (the arguments after `analyze`): prints stdout / stderr,
/// returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let mut out = String::new();
    let mut err = String::new();
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    eprint!("{err}");
    code
}

/// [`main`] with the outputs as strings (tests, fs-py, embedding).
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    if args.first().is_some_and(|k| k == "stats") {
        return crate::analyze_stats::run(&args[1..], out, err);
    }
    if args.first().is_some_and(|k| k == "stability") {
        return crate::analyze_stability::run(&args[1..], out, err);
    }
    if args
        .first()
        .is_some_and(|k| k == "distortion" || k == "noise")
    {
        return dsp::run(args, out, err);
    }
    if args.first().is_some_and(|k| k == "power") {
        return crate::analyze_power::run(&args[1..], out, err);
    }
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
    match a.kind {
        Kind::Settle => {
            let rep = fs_analysis::settle::analyze(&set, &a.settle);
            if a.json {
                out.push_str(&rep.json());
                out.push('\n');
            } else {
                out.push_str(&rep.meas_lines());
            }
            // notices go to stderr whatever the format (loud)
            for n in rep.notices() {
                let _ = writeln!(err, "fastspice analyze: {n}");
            }
            if a.fail && !rep.all_settled() {
                EXIT_NEGATIVE
            } else {
                0
            }
        }
        Kind::Jitter => {
            let rep = fs_analysis::jitter::analyze(&set, &a.jitter);
            if a.json {
                out.push_str(&rep.json());
                out.push('\n');
            } else {
                out.push_str(&rep.meas_lines());
            }
            for n in rep.notices() {
                let _ = writeln!(err, "fastspice analyze: {n}");
            }
            if a.fail && !rep.all_ok() {
                EXIT_NEGATIVE
            } else {
                0
            }
        }
        Kind::Stft => run_stft(&a, &set, out, err),
    }
}

const STFT_FLAGS: &[&str] = &[
    "--frame",
    "--hop",
    "--overlap",
    "--points",
    "--window",
    "--fmin",
    "--fmax",
    "--max-cells",
    "--decimate",
    "--bin",
];

fn stft_flag(o: &str) -> bool {
    STFT_FLAGS.contains(&o)
}

fn stft_option(a: &mut Args, o: &str, v: &str) -> Result<(), (i32, String)> {
    let whole = |v: &str| {
        v.parse::<usize>()
            .map_err(|_| usage(format!("{o} {v}: need a whole number")))
    };
    let t = &mut a.stft;
    match o {
        "--frame" => t.frame = Some(num(v, o)?),
        "--hop" => t.hop = Some(num(v, o)?),
        "--overlap" => t.overlap = num(v, o)?,
        "--points" => t.points = Some(whole(v)?),
        "--window" => {
            t.window = fs_dsp::Window::parse(v)
                .ok_or_else(|| usage(format!("--window {v}: rect, hann, hamming or blackman")))?;
        }
        "--fmin" => t.fmin = Some(num(v, o)?),
        "--fmax" => t.fmax = Some(num(v, o)?),
        "--max-cells" => t.max_cells = whole(v)?,
        "--decimate" => t.decimate = true,
        _ => a.bin = Some(PathBuf::from(v)),
    }
    Ok(())
}

/// `analyze stft`: the grid as JSON / .meas lines, the values to `--bin`; a refused grid (size
/// guard, empty frequency range) is a usage error.
fn run_stft(a: &Args, set: &RunSet, out: &mut String, err: &mut String) -> i32 {
    let rep = match fs_analysis::stft::analyze(set, &a.stft) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "fastspice analyze: stft: {e}");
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
    if a.fail && rep.any_failed() {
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
            "settle r.raw V(a) --signal V(b) --period-from V(g) --level 2.5 --hyst 0.1 --tol 1e-4 \
             --abstol 1u --cycles 8 --window-cycles 3 --metrics mean,RMS --from 1m --to 2m \
             --steps 2,3 --json --fail",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(x.source, PathBuf::from("r.raw"));
        assert_eq!(x.settle.signals, vec!["V(a)", "V(b)"]);
        assert_eq!(x.settle.period_signal.as_deref(), Some("V(g)"));
        assert_eq!(
            x.settle.period,
            PeriodSource::Crossings {
                level: Some(2.5),
                hyst: Some(0.1)
            }
        );
        assert_eq!((x.settle.tol, x.settle.abstol), (1e-4, 1e-6));
        assert_eq!((x.settle.min_cycles, x.settle.window_cycles), (8, Some(3)));
        assert_eq!(x.settle.metrics, vec![0, 1]);
        assert_eq!((x.settle.from, x.settle.to), (Some(1e-3), Some(2e-3)));
        assert_eq!(x.steps, Some(vec![2, 3]));
        assert!(x.json && x.fail);
        let f = parse(&a("settle r.raw V(a) --freq 66k")).unwrap().unwrap();
        assert_eq!(f.settle.period, PeriodSource::Freq(66e3));
        let j = parse(&a(
            "jitter r.raw V(clk) --edges both --level 0.5 --hyst 0.1 --freq 1meg --bins 20 \
             --settle --tol 1e-4 --cycles 8 --series --from 1u",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(j.kind, Kind::Jitter);
        assert_eq!(j.jitter.signals, vec!["V(clk)"]);
        assert_eq!(j.jitter.edges, Some(Edges::Both));
        assert_eq!((j.jitter.level, j.jitter.hyst), (Some(0.5), Some(0.1)));
        assert_eq!((j.jitter.freq, j.jitter.bins), (Some(1e6), 20));
        assert_eq!(j.jitter.from, Some(1e-6));
        assert!(j.jitter.series);
        let st = j.jitter.settle.as_ref().unwrap();
        assert_eq!((st.tol, st.min_cycles), (1e-4, 8));
        let d = parse(&a("jitter r.raw V(d) --data --freq 1g --ref fit"))
            .unwrap()
            .unwrap();
        assert!(d.jitter.data && d.jitter.reference == Some(Reference::Fit));
        assert!(parse(&a("--help")).unwrap().is_none());
        assert!(parse(&a("settle --help")).unwrap().is_none());
    }

    #[test]
    fn parses_stft_options() {
        let x = parse(&a(
            "stft r.raw V(a) --frame 1m --overlap 0.75 --points 2048 --window blackman \
             --fmin 1k --fmax 1meg --max-cells 1000 --decimate --bin g.bin --from 1m --json",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(x.kind, Kind::Stft);
        let t = &x.stft;
        assert_eq!((t.frame, t.hop, t.overlap), (Some(1e-3), None, 0.75));
        assert_eq!((t.points, t.window), (Some(2048), fs_dsp::Window::Blackman));
        assert_eq!((t.fmin, t.fmax), (Some(1e3), Some(1e6)));
        assert_eq!((t.max_cells, t.decimate, t.from), (1000, true, Some(1e-3)));
        assert_eq!(t.signals, vec!["V(a)"]);
        assert_eq!(x.bin, Some(PathBuf::from("g.bin")));
        for bad in [
            "stft r.raw",
            "stft r.raw V(a) --hop 1m --overlap 0.5",
            "stft r.raw V(a) --overlap 1",
            "stft r.raw V(a) --points 1000",
            "stft r.raw V(a) --window kaiser",
            "stft r.raw V(a) --fmin 2k --fmax 1k",
            "stft r.raw V(a) --max-cells 0",
            "stft r.raw V(a) --frame 0",
            "settle r.raw V(a) --frame 1m",
            "jitter r.raw V(a) --frame 1m",
            "stft r.raw V(a) --tol 1e-3",
            "stft r.raw V(a) --window-cycles 3",
            "stft r.raw V(a) --edges both",
        ] {
            let e = parse(&a(bad));
            assert!(matches!(e, Err((2, _))), "{bad}: {e:?}");
        }
    }

    #[test]
    fn rejects_bad_usage() {
        for bad in [
            "",
            "thd r.raw V(a)",
            "settle",
            "settle r.raw",
            "settle r.raw V(a) --freq 1k --level 1",
            "settle r.raw V(a) --freq x",
            "settle r.raw V(a) --tol -1",
            "settle r.raw V(a) --cycles 1",
            "settle r.raw V(a) --metrics peak",
            "settle r.raw V(a) --steps 0",
            "settle r.raw V(a) --from 2m --to 1m",
            "settle r.raw V(a) --bogus",
            "settle r.raw V(a) --tol",
            "settle r.raw V(a) --edges both",
            "jitter r.raw",
            "jitter r.raw V(a) --period-from V(b)",
            "jitter r.raw V(a) --tol 1e-3",
            "jitter r.raw V(a) --edges up",
            "jitter r.raw V(a) --data",
            "jitter r.raw V(a) --ref fixed",
            "jitter r.raw V(a) --ref fit --freq 1k",
            "jitter r.raw V(a) --bins 0",
        ] {
            let e = parse(&a(bad));
            assert!(matches!(e, Err((2, _))), "{bad}: {e:?}");
        }
    }
}
