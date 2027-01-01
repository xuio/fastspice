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

use crate::cli::{Comp, Help, Opt, Pos, RAW_OR_DECK_GLOB, Section, flag, opt};
use fs_analysis::cycles::METRICS;
use fs_analysis::jitter::{Edges, JitterOptions, Reference};
use fs_analysis::{PeriodSource, Run, RunSet, SettleOptions, Signal, StftOptions};
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

mod block;
mod dsp;
mod eye;
mod impedance;
mod parts;
pub mod sparam;
mod spdiff;
pub mod tdr;

/// Exit code of a negative result (e.g. not settled) with `--fail`.
pub const EXIT_NEGATIVE: i32 = 9;

/// Every analysis kind the parser accepts, in menu order (completions, did-you-mean).
pub const KINDS: &[&str] = &[
    "settle",
    "stats",
    "jitter",
    "eye",
    "stability",
    "stft",
    "distortion",
    "noise",
    "power",
    "sparam",
    "impedance",
];

/// The FFT windows of `--window` (stft, distortion, noise).
pub(crate) const WINDOWS: &[&str] = &["rect", "hann", "hamming", "blackman"];

const KIND_ROWS: &[Opt] = &[
    flag(
        "settle",
        "Settled state: period, per-cycle mean / RMS / max / min, settle time and the \
         whole-cycle window after it.",
    ),
    flag(
        "stats",
        ".step / Monte Carlo statistics of .meas results and trace metrics.",
    ),
    flag(
        "jitter",
        "Edge timing: period and cycle-to-cycle jitter, TIE against an ideal clock (with \
         histogram), DCD.",
    ),
    flag(
        "eye",
        "Eye diagram of a two-level data signal: levels, eye height and width, crossing, \
         jitter, Q, opening, density grid; pass / fail mask.",
    ),
    flag(
        "stability",
        "Loop / AC stability of an AC sweep: crossover, phase and gain margin, bandwidth.",
    ),
    flag(
        "stft",
        "Short-time FFT (spectrogram): per frame the amplitude spectrum in dB (trace unit, \
         peak) and its peak bin (DC excluded).",
    ),
    flag(
        "distortion",
        "THD, THD+N, SINAD, SNR, SFDR and ENOB of a sine; two-tone IMD.",
    ),
    flag(
        "noise",
        "Welch PSD and band RMS noise of a transient; band integration of a .noise spectrum.",
    ),
    flag(
        "power",
        "P, RMS, S, PF, DPF and Q1 of V-I pairs, efficiency, IEC 61000-3-2 harmonics.",
    ),
    flag(
        "sparam",
        "S-parameters of a Touchstone file or a run: return loss, stability, gains, noise, checks, \
         de-embedding, mixed mode.",
    ),
    flag(
        "impedance",
        "Supply impedance (PDN) of a run or a Touchstone file against a target over frequency: \
         margin, bands above it, resonance peaks.",
    ),
];

const COMMON: &[Opt] = &common(
    "Exit 9 on a negative result (settle: a run is not settled or has no period; jitter: \
         a signal has no result). Without it a negative result keeps exit 0.",
);

/// The options that every kind has; `fail`: what `--fail` calls negative.
const fn common(fail: &'static str) -> [Opt; 7] {
    [
        opt(
            "--signal",
            "S",
            Comp::Free,
            "A trace to analyse, e.g. V(out) (case-insensitive); same as a SIGNAL argument.",
        )
        .multi(),
        opt(
            "--from",
            "T",
            Comp::Free,
            "Start of the analysis window in s (SPICE suffixes, e.g. 0.5m). Default: the start \
             of the run.",
        ),
        opt(
            "--to",
            "T",
            Comp::Free,
            "End of the analysis window in s. Default: the end of the run.",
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
        flag("--fail", fail),
        flag(
            "--no-ltspice-lib",
            "When simulating a deck, do not search the local LTspice install's libraries.",
        ),
    ]
}

const SETTLE: &[Opt] = &[
    opt(
        "--freq",
        "F",
        Comp::Free,
        "The fundamental in Hz: cycles every 1/F, anchored at the window end. Excludes \
         --period-from, --level and --hyst.",
    ),
    opt(
        "--period-from",
        "S",
        Comp::Free,
        "The signal whose rising crossings give the cycles. Default: the first signal; a \
         clean one is best, e.g. the gate drive of a converter.",
    ),
    opt(
        "--level",
        "V",
        Comp::Free,
        "Crossing level. Default: the middle of the range of the last half.",
    ),
    opt(
        "--hyst",
        "V",
        Comp::Free,
        "Re-arm hysteresis of the crossings. Default: 5 % of that range.",
    ),
    opt(
        "--tol",
        "R",
        Comp::Free,
        "Relative tolerance of the per-cycle metrics, of max |y| of the final cycle. \
         Default: 1e-3.",
    ),
    opt(
        "--abstol",
        "A",
        Comp::Free,
        "Absolute tolerance added, in signal units. Default: 0.",
    ),
    opt(
        "--cycles",
        "N",
        Comp::Free,
        "Cycles that must meet the criterion, the final one included. Default: 5.",
    ),
    opt(
        "--metrics",
        "LIST",
        Comp::Values(&METRICS),
        "Judged metrics, a comma list of mean, rms, max, min. Default: all.",
    ),
    opt(
        "--window-cycles",
        "K",
        Comp::Free,
        "Length of the reported whole-cycle window. Default: all settled cycles.",
    ),
];

const JITTER: &[Opt] = &[
    opt(
        "--edges",
        "E",
        Comp::Values(&["rising", "falling", "both"]),
        "The edges timed: rising (default for a clock), falling or both (default with \
         --data).",
    ),
    opt("--level", "V", Comp::Free, "Threshold. Default: as settle."),
    opt(
        "--hyst",
        "V",
        Comp::Free,
        "Re-arm hysteresis. Default: as settle.",
    ),
    opt(
        "--freq",
        "F",
        Comp::Free,
        "Ideal clock frequency in Hz: TIE against a fixed clock with least-squares phase; \
         with --data the bit rate (UI = 1/F). Without it the ideal clock is a \
         least-squares fit.",
    ),
    opt(
        "--ref",
        "R",
        Comp::Values(&["fixed", "fit"]),
        "The ideal clock: fixed (default with --freq) or fit (with --data, --freq is then \
         the nominal rate).",
    ),
    flag(
        "--data",
        "Data edges on a UI grid (needs --freq): TIE and DCD, no period jitter.",
    ),
    opt(
        "--bins",
        "N",
        Comp::Free,
        "TIE histogram bins. Default: 50.",
    ),
    flag(
        "--settle",
        "Start the window at the signal's settle time (the settle criterion; --tol, \
         --abstol, --cycles and --metrics apply). A signal that does not settle fails.",
    ),
    flag(
        "--series",
        "Include the edge times and TIE values in the JSON.",
    ),
];

const STFT: &[Opt] = &[
    opt(
        "--frame",
        "T",
        Comp::Free,
        "Frame length in s. Default: the shortest selected window / 16.",
    ),
    opt(
        "--hop",
        "T",
        Comp::Free,
        "Frame start spacing in s. Default: frame * (1 - overlap).",
    ),
    opt(
        "--overlap",
        "R",
        Comp::Free,
        "Frame overlap, 0 <= R < 1. Default: 0.5. Excludes --hop.",
    ),
    opt(
        "--points",
        "N",
        Comp::Free,
        "FFT points per frame, a power of two from 4 to 1048576. Default: the smallest power \
         of two >= the stored points of a frame, 64 to 65536.",
    ),
    opt(
        "--window",
        "W",
        Comp::Values(WINDOWS),
        "FFT window: rect, hann, hamming or blackman. Default: hann.",
    ),
    opt(
        "--fmin",
        "F",
        Comp::Free,
        "Lowest reported frequency in Hz. Default: DC.",
    ),
    opt(
        "--fmax",
        "F",
        Comp::Free,
        "Highest reported frequency in Hz. Default: Nyquist.",
    ),
    opt(
        "--max-cells",
        "C",
        Comp::Free,
        "Size guard: most values of the whole grid. Default: 4194304. Above it the analysis \
         is refused (exit 2) unless --decimate.",
    ),
    flag(
        "--decimate",
        "Above --max-cells, raise the hop by the smallest integer factor that fits (a notice \
         says so; frames are never truncated).",
    ),
    opt(
        "--bin",
        "FILE",
        Comp::File,
        "Write the grid values as little-endian f32 (run, signal, frame, bin order); the JSON \
         then has each signal's offset (in values) instead of the dB arrays.",
    ),
];

/// The exit codes every analysis kind shares.
pub(crate) const EXIT_CODES: &[(&str, &str)] = &[
    ("0", "ok (a negative result too, unless --fail)"),
    ("2", "usage error"),
    (
        "4",
        "I/O error: the raw is missing, unreadable or lacks the analysis it needs",
    ),
    (
        "1, 3, ...",
        "a simulated deck failed: the simulation's own exit code",
    ),
    ("9", "negative result with --fail"),
];

/// `fastspice analyze` (settle, jitter, stft and the kind menu).
pub static HELP: Help = Help {
    name: "analyze",
    summary: "Post-processing analyses: settle, jitter, power, ...",
    usage: &[
        "analyze KIND RUN.raw|DECK [SIGNAL...] [OPTIONS]",
        "analyze KIND --help",
    ],
    about: "Post-processing analyses of a finished simulation. A .raw (fastspice or LTspice) \
            is read; any other path is a deck, simulated first like 'fastspice -b DECK' (one \
            thread, same notices and failure exit codes; the .raw next to the deck is \
            overwritten). The deck needs no extra command.\n\n\
            The options below are those of settle, jitter and stft. The other kinds have \
            their own: see 'fastspice analyze KIND --help'.",
    positionals: &[
        Pos {
            name: "kind",
            comp: Comp::Values(KINDS),
            rest: false,
        },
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
            title: "Kinds",
            opts: KIND_ROWS,
        },
        Section {
            title: "Common options",
            opts: COMMON,
        },
        Section {
            title: "settle options",
            opts: SETTLE,
        },
        Section {
            title: "jitter options",
            opts: JITTER,
        },
        Section {
            title: "stft options",
            opts: STFT,
        },
    ],
    examples: &[
        (
            "analyze settle buck.raw V(out) --period-from V(gate)",
            "Settle time of a converter output, cycles from the gate drive",
        ),
        (
            "analyze jitter clk.raw V(clk) --freq 100meg --json",
            "Period jitter and TIE against an ideal 100 MHz clock, as JSON",
        ),
        (
            "analyze stft amp.raw V(out) --frame 1m --window blackman",
            "Spectrogram of V(out) with 1 ms frames",
        ),
    ],
    exit_codes: EXIT_CODES,
    hidden: false,
    extends: None,
};

/// The help of `kind`: its own for the kinds with one, else [`HELP`]; `None` for no kind.
pub fn kind_help(kind: &str) -> Option<&'static Help> {
    match kind {
        "power" => Some(&crate::analyze_power::HELP),
        "sparam" => Some(&sparam::HELP),
        "impedance" => Some(&impedance::HELP),
        "stability" => Some(&crate::analyze_stability::HELP),
        "stats" => Some(&crate::analyze_stats::HELP),
        "distortion" => Some(&dsp::HELP_DISTORTION),
        "noise" => Some(&dsp::HELP_NOISE),
        "eye" => Some(&eye::HELP),
        "settle" | "jitter" | "stft" => Some(&HELP),
        _ => None,
    }
}

/// The kind-specific helps (each once; settle, jitter and stft share [`HELP`]).
pub fn kind_helps() -> Vec<&'static Help> {
    vec![
        &crate::analyze_power::HELP,
        &crate::analyze_stability::HELP,
        &crate::analyze_stats::HELP,
        &dsp::HELP_DISTORTION,
        &dsp::HELP_NOISE,
        &sparam::HELP,
        &impedance::HELP,
        &eye::HELP,
    ]
}

/// A parse error as printed (exit 2): `error: MSG` and the pointer to `cmd`'s help.
pub(crate) fn usage_error(cmd: &str, msg: &str) -> String {
    crate::cli::usage_error(cmd, msg)
}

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

/// The `--bin` output of `analyze` and `fft` is not the file they read.
pub(crate) fn bin_is_not_input(bin: Option<&Path>, input: &Path) -> Result<(), String> {
    bin.map_or(Ok(()), |b| not_the_file("--bin", b, input))
}

fn not_the_file(flag: &str, out: &Path, input: &Path) -> Result<(), String> {
    if !crate::job::is_deck(out, input) {
        return Ok(());
    }
    Err(format!(
        "output {flag} {} is the input {}: it would be overwritten (choose another output)",
        out.display(),
        input.display()
    ))
}

/// The output `flag` of a command is not its `source` (a deck, a `.raw`, a
/// Touchstone file), nor the `.raw` or `.log` of that run, nor a file that the deck reads.
/// Checked before anything is simulated.
pub(crate) fn is_not_input(
    flag: &str,
    out: Option<&Path>,
    source: &Path,
    ltspice_lib: bool,
) -> Result<(), String> {
    let Some(b) = out else {
        return Ok(());
    };
    not_the_file(flag, b, source)?;
    if is_touchstone(source) {
        return Ok(());
    }
    for e in ["raw", "log"] {
        not_the_file(flag, b, &source.with_extension(e))?;
    }
    if is_raw(source) {
        return Ok(());
    }
    let outs = [(flag.to_string(), b.to_path_buf())];
    match crate::job::check_inputs(&[source], &deck_opts(ltspice_lib), &outs) {
        Err(crate::job::JobError::Usage(m)) => Err(m),
        Err(e) => Err(e.message()),
        Ok(()) => Ok(()),
    }
}

fn is_touchstone(p: &Path) -> bool {
    fs_sparam::touchstone::ports_from_name(&p.to_string_lossy()).is_some()
        || p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ts"))
}

pub(crate) fn num(s: &str, what: &str) -> Result<f64, (i32, String)> {
    let v = s
        .strip_prefix('+')
        .unwrap_or(s)
        .parse::<f64>()
        .ok()
        // the suffix form has no sign of its own: -5m
        .or_else(|| match s.strip_prefix('-') {
            Some(r) => fs_out::si::si_value(r).map(|v| -v),
            None => fs_out::si::si_value(s),
        });
    match v {
        Some(v) if v.is_finite() => Ok(v),
        _ => Err(usage(format!("{what} {s}: not a number"))),
    }
}

fn parse(args: &[String]) -> Result<Option<Args>, (i32, String)> {
    let Some(kind) = args.first() else {
        return Err(usage("no analysis kind given"));
    };
    let kind = match kind.as_str() {
        "-h" | "--help" | "help" => return Ok(None),
        "settle" => Kind::Settle,
        "jitter" => Kind::Jitter,
        "stft" => Kind::Stft,
        k => {
            let hint = crate::cli::suggest(k, KINDS.iter().copied())
                .map(|s| format!("\n  hint: did you mean '{s}'?"))
                .unwrap_or_default();
            return Err(usage(format!(
                "unknown analysis kind {k} (kinds: {}){hint}",
                KINDS.join(", ")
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
                return Err(usage(crate::cli::unknown_option(o, HELP.flags())));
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
    is_not_input("--bin", a.bin.as_deref(), &a.source, a.ltspice_lib).map_err(usage)?;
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
            "{o} does not apply to analysis {}",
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

/// The run options of [`simulate`].
fn deck_opts(ltspice_lib: bool) -> crate::job::Opts {
    let mut o = crate::job::Opts {
        mode: crate::engine::Mode::Run,
        spec: fs_spec::SpecVersion::LATEST,
        raw_double: false,
        write_raw: true,
        raw_stream: None,
        snp: None,
        lib_dirs: vec![],
        library: None,
        dialect: None,
        stats: false,
        meas_precision: None,
        options: vec![],
        rows_mem: None,
        spill_dir: None,
        remote: None,
        swaps: Default::default(),
        smooth_all: false,
        unsmoothed: false,
        fra_old: None,
    };
    if ltspice_lib {
        o.lib_dirs = fs_front::FrontOptions::default()
            .with_ltspice_install()
            .lib_dirs;
    }
    o
}

/// Simulates `deck` with the default options (as `fastspice -b deck`); the path of its raw.
pub(crate) fn simulate(deck: &Path, ltspice_lib: bool, err: &mut String) -> Result<PathBuf, i32> {
    match crate::job::run_batch(deck, &deck_opts(ltspice_lib)) {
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

/// The `.func` definitions of the deck.
pub(crate) fn deck_funcs(deck: &Path, ltspice_lib: bool) -> Vec<fs_ir::FuncDef> {
    let o = deck_opts(ltspice_lib);
    (crate::job::open_source(deck, &o).ok())
        .and_then(|mut s| crate::job::source_run(&mut s, &Default::default(), Some(0), &o).ok())
        .and_then(|(d, _)| d.circuits.into_iter().next())
        .map_or_else(Vec::new, |c| c.funcs.clone())
}

/// Reads the transient runs of `raw` with the selected signals.
fn load(a: &Args, raw: &Path, err: &mut String) -> Result<RunSet, i32> {
    // the signals to load: the judged ones plus the period signal
    let mut wanted = a.signals.clone();
    if let Some(p) = &a.settle.period_signal {
        if !wanted.iter().any(|w| w.eq_ignore_ascii_case(p)) {
            wanted.push(p.clone());
        }
    }
    load_tran(raw, &a.source, a.steps.as_deref(), &wanted, trace, err)
}

/// A signal as a weighted sum of raw columns, with its name.
pub(crate) type Sum = (String, Vec<(usize, f64)>);

/// The trace `t` (case-insensitive) of `names`, named as the raw spells it.
pub(crate) fn trace(names: &[String], t: &str) -> Option<Sum> {
    let i = names.iter().position(|n| n.eq_ignore_ascii_case(t))?;
    Some((names[i].clone(), vec![(i, 1.0)]))
}

/// Reads the transient runs (`steps`, default all) of `raw` with the `wanted` signals, each
/// found by `resolve` in the raw's trace names.
pub(crate) fn load_tran(
    raw: &Path,
    source: &Path,
    steps: Option<&[usize]>,
    wanted: &[String],
    resolve: fn(&[String], &str) -> Option<Sum>,
    err: &mut String,
) -> Result<RunSet, i32> {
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
    for t in wanted {
        let Some((name, sum)) = resolve(&plots[0].names, t) else {
            let names: Vec<&str> = plots[0].names.iter().skip(1).map(String::as_str).collect();
            let _ = writeln!(
                err,
                "fastspice analyze: no trace {t} in {} (traces: {})",
                raw.display(),
                names.join(" ")
            );
            return Err(2);
        };
        let unit = |i: usize| unit_of(rf.header.vars.get(i).map_or("", |v| v.1.as_str()));
        let first = unit(sum[0].0);
        // a sum of different units has none
        let u = if sum.iter().all(|s| unit(s.0) == first) {
            first
        } else {
            ""
        };
        cols.push((name, sum, u));
    }
    let selected = match crate::rawsel::select_steps(steps, plots.len()) {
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
                    .map(|(name, sum, unit)| Signal {
                        name: name.clone(),
                        unit: (*unit).to_string(),
                        y: weighted(p, sum),
                    })
                    .collect(),
            }
        })
        .collect();
    Ok(RunSet {
        source: source.display().to_string(),
        runs,
    })
}

/// The real column values of a weighted sum.
fn weighted(p: &fs_out::Plot, sum: &[(usize, f64)]) -> Vec<f64> {
    let real = |i: usize| -> Vec<f64> {
        match &p.cols[i] {
            fs_out::Column::Real(v) => v.clone(),
            fs_out::Column::Complex(v) => v.iter().map(|z| z.re).collect(),
        }
    };
    let (i, w) = sum[0];
    let mut y = real(i);
    if w != 1.0 {
        y.iter_mut().for_each(|v| *v *= w);
    }
    for &(i, w) in &sum[1..] {
        for (v, a) in y.iter_mut().zip(real(i)) {
            *v += w * a;
        }
    }
    y
}

/// Run `fastspice analyze ARGS` (the arguments after `analyze`): prints stdout / stderr,
/// returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let mut out = String::new();
    let mut err = String::new();
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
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
    if args.first().is_some_and(|k| k == "sparam") {
        return sparam::run(&args[1..], out, err);
    }
    if args.first().is_some_and(|k| k == "impedance") {
        return impedance::run(&args[1..], out, err);
    }
    if args.first().is_some_and(|k| k == "eye") {
        return eye::run(&args[1..], out, err);
    }
    if args.first().is_some_and(|k| k == "power") {
        return crate::analyze_power::run(&args[1..], out, err);
    }
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err((code, m)) => {
            err.push_str(&usage_error("analyze", &m));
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

/// Test helper: one argument list per flag spelling of `h`'s tables, the flag plus a
/// value when it takes one (the first fixed word, else `1`).
#[cfg(test)]
pub(crate) fn table_flag_args(h: &Help) -> Vec<Vec<String>> {
    let mut v = vec![];
    for o in h.all_opts().filter(|o| o.flags.starts_with('-')) {
        for n in o.names() {
            let mut a = vec![n.to_string()];
            if !o.value.is_empty() {
                a.push(match o.comp {
                    Comp::Values(w) => w[0].to_string(),
                    _ => "1".into(),
                });
            }
            v.push(a);
        }
    }
    v
}

/// Test helper: `true` when the parse error (if any) is an unknown-option error.
#[cfg(test)]
pub(crate) fn is_unknown_option<T>(r: &Result<T, (i32, String)>) -> bool {
    matches!(r, Err((_, m)) if m.contains("unknown option"))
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

    /// Every flag of the help table is one the parser accepts (for at least one of the
    /// kinds sharing the table), and the kind list matches the analysis catalogue.
    #[test]
    fn help_table_matches_parser() {
        for f in table_flag_args(&HELP) {
            let ok = ["settle", "jitter", "stft"].iter().any(|k| {
                let mut args = a(&format!("{k} x.raw V(a)"));
                args.extend(f.iter().cloned());
                !is_unknown_option(&parse(&args))
            });
            assert!(ok, "{f:?}");
        }
        let names: Vec<&str> = fs_analysis::KINDS.iter().map(|k| k.0).collect();
        assert_eq!(KINDS, &names[..]);
        for k in KINDS {
            assert!(kind_help(k).is_some(), "{k}");
            assert!(HELP.sections[0].opts.iter().any(|o| o.flags == *k), "{k}");
        }
        for h in kind_helps() {
            let k = h.name.rsplit(' ').next().unwrap();
            assert!(std::ptr::eq(kind_help(k).unwrap(), h), "{k}");
        }
    }

    #[test]
    fn helps_fit_80_columns() {
        for h in std::iter::once(&HELP).chain(kind_helps()) {
            for l in h.render(80).lines() {
                assert!(l.chars().count() <= 80, "{}: {l}", h.name);
            }
        }
    }

    #[test]
    fn unknown_option_hints() {
        let e = parse(&a("settle x.raw V(a) --freqq 1k")).unwrap_err();
        assert_eq!(e.0, 2);
        assert!(e.1.contains("unknown option '--freqq'"), "{}", e.1);
        assert!(e.1.contains("did you mean '--freq'?"), "{}", e.1);
        let e = parse(&a("settel x.raw V(a)")).unwrap_err();
        assert!(e.1.contains("unknown analysis kind settel"), "{}", e.1);
        assert!(e.1.contains("did you mean 'settle'?"), "{}", e.1);
        let u = crate::cli::usage_error("analyze", &e.1);
        assert!(u.starts_with("error: unknown analysis kind settel"), "{u}");
        assert!(
            u.ends_with("Run 'fastspice analyze --help' for usage.\n"),
            "{u}"
        );
    }
}
