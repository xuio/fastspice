//! `fastspice`: LTspice-like batch runs.
//!
//! ```text
//! fastspice batch deck.net... [the -b options]   the batch's main form (G0; `-b` is the same)
//! fastspice worker --listen ADDR:PORT [--allow FP]... [--authorized FILE] [--no-auth] [--cache DIR] [--cache-max GIB] [--jobs N] [--jobs-mem MIB]
//! fastspice id                                 this machine's TLS fingerprint
//! fastspice -b deck.net... [--jobs N|auto|max] [--jobs-mem MIB] [--jobs-report FILE] [--mode run|ref|check] [--spec FSSPEC-2]
//!                       [--raw-double] [--no-raw] [--lib DIR]... [--no-ltspice-lib] [--stats] [--meas-f64 | --meas-f32]
//!                       [--rows-mem MIB] [--hosts H,... | --hosts-file F] [--ssh-cmd CMD] [--remote-raw M]
//! fastspice worker [--cache DIR] [--jobs N|auto|max] [--jobs-mem MIB]
//! fastspice ir deck.net [--lib DIR]...        canonical IR JSON on stdout
//! ```
//!
//! `-b` writes `deck.log` (LTspice 17 format, UTF-16LE) and `deck.raw` (LTspice binary)
//! next to the deck. Like LTspice, the raw holds float32 values and a
//! double axis and `.meas` measures the float32-rounded values, unless the deck sets
//! `.options numdgt` >= 7 (then both are double; probe `tests/decks/front/parity/ndg_*`).
//! `--raw-double` forces a double raw, `--meas-f64` double `.meas`, `--meas-f32` float32
//! `.meas` (`--meas-double` is an alias of `--meas-f64`); the engine state is always double.
//! `--stats` prints per-step engine statistics and writes `deck.stats.json` (points, rejected,
//! iterations, loads, solves, guard counters; read by `xtask bench` and `xtask e2e`).
//! `--jobs N` runs the `.step` points of a deck on N threads, or several decks on N worker
//! processes (fs-cli `pool`); every output (`.raw`, `.log`, `.meas`, stats, stderr, exit code)
//! is that of `--jobs 1`. `--jobs auto` takes N from this machine's
//! profile (one per physical core, on an Apple chip without the efficiency cores; heavy
//! decks capped at 3/4 of them), `--jobs max` every usable CPU (E cores, SMT siblings: more
//! throughput, each deck slower); both stay within the process's allocation (affinity mask,
//! cgroup CPU quota, `FASTSPICE_CPUS` or a batch job's `FSQ_SLOTS`). `--jobs-report FILE` writes one JSON line per deck of a
//! multi-deck batch (start, admission and end time, estimate, exit code).
//! `--hosts H,...` (or `--hosts-file F`, one host per line, `#` comments) runs the decks of a
//! batch on worker hosts (fs-cli `dist`): `local` and
//! `ssh://[user@]host[:port]`, each optionally followed by `?key=value&...` with `jobs=N`,
//! `mem=MIB`, `bin=PATH` (the remote `fastspice`), `cache=DIR`, `identity=FILE` and `os=windows`
//! (the remote shell is cmd.exe, as Windows OpenSSH; `os=posix` is the default). Every host runs
//! `fastspice worker` of the same build; the outputs are written next to the decks as in a local
//! run (masked identical to `--jobs 1`: only dates and elapsed times differ). `--ssh-cmd CMD`
//! replaces `ssh` (split at blanks), `--remote-raw fetch|keep|drop` returns the `.raw` files
//! (default), leaves them in the worker's cache (`kept/`) or discards them. With `--hosts`,
//! `--jobs-report` has one line per deck `{i, deck, host, wall, code}` (no header line).
//! `fastspice worker [--cache DIR] [--cache-max GIB] [--jobs N|auto|max] [--jobs-mem MIB]
//! [--qos default|utility|background]` is the worker side (`--qos`: the priority of its deck
//! processes, fs-cli `qos`; `--hosts ...?qos=` passes it); it speaks the protocol of fs-cli `remote` on stdin/stdout and is started by the
//! coordinator (`local`, `ssh://`; not in `--help`: nobody starts it by hand). With `--listen` it
//! serves `tcp://` hosts instead (fs-cli `tcp`; public in `--help`).
//! `--rows-mem MIB` bounds the memory of a transient's stored rows: above it, full row blocks
//! are spilled to a temporary file next to the deck and read back for the outputs (fs-out
//! `rows`; same output bytes; measured: long reference runs held every row, 4-6 GB). Default:
//! 1024 MiB (`job::DEFAULT_ROWS_MEM`, no bound, and a crawling run grew past
//! any memory limit); a run that spilled says so on stderr.
//!
//! Exit codes:
//!
//! | code | meaning |
//! |---|---|
//! | 0 | success (FAILed `.meas` are results, not errors) |
//! | 1 | simulation failed (operating point, timestep too small, rescue budget, diverged) |
//! | 2 | usage error |
//! | 3 | declined: unsupported construct or invalid deck (feature keys and locations on stderr) |
//! | 4 | I/O error (deck missing, outputs not writable) |
//! | 5 | check mode: T0 and the fast tier differ (diff report on stderr) |
//! | 6 | an engine component is not available in this build |
//! | 7 | WebAssembly build with relaxed SIMD only: the host does not fuse `relaxed_madd` (fs-cli `cpu`) |
//! | 70 | internal error (a panic: a bug; please report with the deck) |

use std::path::PathBuf;

use fs_cli::bundle;
use fs_cli::cli;
use fs_cli::engine::Mode;
use fs_cli::fralist::{FRA_OLD_FLAG, FraListing};
use fs_cli::job::{self, JobError, Opts};
use fs_cli::model_cache;
use fs_cli::par::MemBudget;
use fs_cli::pool::{self, JobsSpec};
use fs_cli::steppool;
use fs_cli::stepsplit;
use fs_cli::study;
use fs_spec::SpecVersion;

mod usage;

/// `--jobs` upper bound (a typo guard; threads beyond the cores only cost memory).
const MAX_JOBS: usize = 1024;

#[derive(Debug)]
// one value per process: the size difference costs nothing
#[allow(clippy::large_enum_variant)]
enum Cmd {
    /// Decks, options, `--jobs*`, the options as given (for the worker processes).
    Batch(Vec<PathBuf>, Opts, JobsArg, Vec<String>),
    Ir(PathBuf, Vec<PathBuf>, Option<fs_front::library::Dialect>),
    /// `fastspice worker`: a worker host of a multi-machine batch (fs-cli `remote`).
    Worker(fs_cli::remote::WorkerConfig),
    /// `fastspice worker --listen ADDR:PORT`: a listening TCP worker host (fs-cli `tcp`).
    Listen(fs_cli::tcp::ListenCfg),
    /// `fastspice id`: this machine's TLS fingerprint.
    Id,
    /// `fastspice tol NAME.toml`: the tolerance study (fs-cli `tol`).
    Tol(Vec<String>),
    /// `fastspice emc PLAN.toml`: EMC tests of a board (fs-cli `emc`).
    Emc(Vec<String>),
    /// `fastspice ddr PLAN.toml`: eye test of a memory interface (fs-cli `ddr`).
    Ddr(Vec<String>),
    Level(Vec<String>),
    /// `fastspice emi RUN.raw TRACE...`: the EMI receiver on a raw (fs-cli `emi`).
    Emi(Vec<String>),
    /// `fastspice analyze KIND SOURCE...`: post-processing analyses (fs-cli `analyze`).
    Analyze(Vec<String>),
    /// `fastspice opt STUDY.toml`: the optimizer (fs-cli `opt`).
    Opt(Vec<String>),
    /// `fastspice fft RUN.raw TRACE...`: amplitude spectra of a raw's traces (fs-cli `fft`).
    Fft(Vec<String>),
    /// `fastspice pulses list|write ...`: the test-pulse library (fs-cli `pulses`).
    Pulses(Vec<String>),
    /// `fastspice networks list|write ...`: EMC test networks and generators (fs-cli `emcnet`).
    Networks(Vec<String>),
    /// `fastspice netlist SHEET.asc`: the netlist of a schematic (fs-cli `netlist`).
    Netlist(Vec<String>),
    /// `fastspice ibis list|check FILE`: IBIS buffer models (fs-cli `ibis`).
    Ibis(Vec<String>),
    /// `fastspice snp FILE.sNp -o OUT`: the `.tran` model of a file (fs-cli `snp_model`).
    Snp(Vec<String>),
    /// `--help`, `help [CMD]`: a command's help (None: the overview, also without arguments).
    Help(Option<&'static cli::Help>),
    /// `fastspice completions SHELL`: the completion script.
    Completions(String),
    Version,
}

/// `--jobs N|auto|max`, `--jobs-mem MIB`, `--jobs-report FILE` and
/// the hidden `--jobs-worker` (this process is a worker of a batch, fs-cli `pool`).
#[derive(Debug, Clone, PartialEq)]
struct JobsArg {
    spec: JobsSpec,
    mem: u64,
    report: Option<PathBuf>,
    worker: bool,
    /// The hidden `--jobs-step-worker`: a point worker of one deck (fs-cli `steppool`).
    step_worker: bool,
    /// The hidden `--jobs-run-worker`: a run worker of one deck (fs-cli `study`); `step_worker`
    /// is set too.
    run_worker: bool,
    /// The hidden split-run flags (fs-cli `stepsplit`): `--step-count`, `--step-only I`,
    /// `--step-merge`.
    step_split: StepSplit,
    /// `--jobs` given explicitly (refused with `--hosts`).
    explicit: bool,
    /// `--hosts LIST` / `--hosts-file F` entries, `--ssh-cmd CMD`, `--remote-raw MODE`.
    hosts: Vec<fs_cli::dist::HostSpec>,
    ssh: Option<String>,
    raw: bundle::RawMode,
    /// The hidden `--py-job` of a worker deck process (fs-cli `pyres`, the Python API's hosts).
    py: Option<fs_cli::pyres::PyJob>,
    /// `--notices summary`: NOTICE lines on stderr counted per kind, one summary line
    /// each at the end (fs-cli `notices`); `--notices all` (the default) prints them all.
    notices_summary: bool,
}

/// A split run's part (fs-cli `stepsplit`; hidden flags, not in `--help`).
#[derive(Debug, Clone, Copy, PartialEq)]
enum StepSplit {
    None,
    Count,
    Only(usize),
    Merge,
}

fn parse_spec(s: &str) -> Result<SpecVersion, JobError> {
    SpecVersion::parse(s).ok_or_else(|| {
        JobError::Usage(format!(
            "unknown --spec {s:?} (supported: {})",
            SpecVersion::ALL.map(SpecVersion::name).join(", ")
        ))
    })
}

/// `fastspice worker [--listen ADDR:PORT [--allow FP]... [--authorized FILE] [--no-auth]]
/// [--cache DIR] [--cache-max GIB] [--jobs N|auto|max] [--jobs-mem MIB] [--qos CLASS]`.
fn parse_worker(args: &[String]) -> Result<Cmd, JobError> {
    let mut cache = None;
    let mut spec = JobsSpec::Auto;
    let mut mem = job::DEFAULT_JOBS_MEM;
    let mut cache_max = fs_cli::remote::DEFAULT_CACHE_MAX;
    let mut listen = None;
    let mut allow: Vec<String> = vec![];
    let mut authorized = None;
    let mut no_auth = false;
    let mut qos = fs_cli::qos::Class::Default;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .cloned()
                .ok_or_else(|| JobError::Usage(format!("worker: {a} needs a value")))
        };
        match a.as_str() {
            "-h" | "--help" => return Ok(Cmd::Help(Some(&usage::WORKER))),
            "--cache" => cache = Some(PathBuf::from(value()?)),
            // the address as `tcp::listen` binds it (a bare port: 127.0.0.1); its `--no-auth`
            // guard judges it there
            "--listen" => {
                let v = value()?;
                let s = fs_cli::tcp::parse_listen(&v)
                    .map_err(|e| JobError::Usage(format!("worker: {e}")))?;
                listen = Some(s.to_string());
            }
            "--allow" => allow.push(
                fs_cli::tcp::parse_fp(&value()?)
                    .map_err(|e| JobError::Usage(format!("worker: --allow: {e}")))?,
            ),
            "--authorized" => authorized = Some(PathBuf::from(value()?)),
            "--qos" => {
                let v = value()?;
                qos = fs_cli::qos::Class::parse(&v).ok_or_else(|| {
                    JobError::Usage(format!(
                        "worker: --qos needs default, utility or background, got {v:?}"
                    ))
                })?;
            }
            "--no-auth" => no_auth = true,
            "--cache-max" => {
                let v = value()?;
                cache_max = fs_cli::remote::parse_cache_max(&v).ok_or_else(|| {
                    JobError::Usage(format!(
                        "worker: --cache-max needs GiB as a number >= 0 (e.g. 10 or 0.5), got {v:?}"
                    ))
                })?;
            }
            "-j" | "--jobs" => {
                let v = value()?;
                spec = JobsSpec::parse(&v, MAX_JOBS).ok_or_else(|| {
                    JobError::Usage(format!(
                        "worker: --jobs needs auto, max or a whole number 1..={MAX_JOBS}, got {v:?}"
                    ))
                })?;
            }
            "--jobs-mem" => {
                let v = value()?;
                mem = match v.parse::<u64>() {
                    Ok(m) if (1..=1 << 30).contains(&m) => m << 20,
                    _ => {
                        return Err(JobError::Usage(format!(
                            "worker: --jobs-mem needs MiB as a whole number >= 1, got {v:?}"
                        )));
                    }
                };
            }
            s => {
                return Err(JobError::Usage(cli::unknown_option(
                    s,
                    usage::WORKER.flags(),
                )));
            }
        }
    }
    let pinned = !allow.is_empty() || authorized.is_some();
    if listen.is_none() && (pinned || no_auth) {
        return Err(JobError::Usage(
            "worker: --allow, --authorized and --no-auth need --listen ADDR:PORT".into(),
        ));
    }
    if pinned && no_auth {
        return Err(JobError::Usage(
            "worker: --no-auth excludes --allow and --authorized".into(),
        ));
    }
    let cache = cache
        .or_else(fs_cli::remote::default_cache)
        .ok_or_else(|| {
            JobError::Usage(
                "worker: no cache directory (no HOME/LOCALAPPDATA): give --cache DIR".into(),
            )
        })?;
    // absolute at start: the worker's jobs run in other working directories, where a
    // relative cache path would name a different (missing) directory
    let cache = std::path::absolute(&cache)
        .map_err(|e| JobError::Io(format!("worker: --cache {}: {e}", cache.display())))?;
    let exe = std::env::current_exe()
        .map_err(|e| JobError::Io(format!("worker: cannot locate this executable: {e}")))?;
    let p = pool::profile(spec);
    let worker = fs_cli::remote::WorkerConfig {
        cache,
        slots: p.workers.max(1),
        heavy_cap: p.heavy_cap.max(1),
        mem,
        exe,
        cache_max,
        qos,
    };
    Ok(match listen {
        None => Cmd::Worker(worker),
        Some(addr) => Cmd::Listen(fs_cli::tcp::ListenCfg {
            addr,
            auth: if no_auth {
                fs_cli::tcp::ListenAuth::NoAuth
            } else {
                fs_cli::tcp::ListenAuth::Pinned { allow, authorized }
            },
            worker,
        }),
    })
}

fn parse_args(args: &[String]) -> Result<Cmd, JobError> {
    // The same as `--help`, exit 0 (package checks start the program without arguments)
    if args.is_empty() {
        return Ok(Cmd::Help(None));
    }
    if args[0] == "help" {
        return match &args[1..] {
            [] => Ok(Cmd::Help(None)),
            [c, rest @ ..] => match usage::find(c, rest.first().map(String::as_str)) {
                Some(h) => Ok(Cmd::Help(Some(h))),
                None => Err(JobError::Usage(unknown_command(&rest.first().map_or(
                    c.clone(),
                    |k| {
                        if c == "analyze" { k.clone() } else { c.clone() }
                    },
                )))),
            },
        };
    }
    if args[0] == "completions" {
        return match &args[1..] {
            [h] if h == "-h" || h == "--help" => Ok(Cmd::Help(Some(&usage::COMPLETIONS))),
            [sh] if usage::completions(sh).is_some() => Ok(Cmd::Completions(sh.clone())),
            [sh] => Err(JobError::Usage(format!(
                "unknown shell '{sh}' (zsh or bash)"
            ))),
            _ => Err(JobError::Usage("give one shell: zsh or bash".into())),
        };
    }
    if args.first().is_some_and(|a| a == "tol") {
        return Ok(Cmd::Tol(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "emc") {
        return Ok(Cmd::Emc(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "ddr") {
        return Ok(Cmd::Ddr(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "link") {
        return Err(JobError::Unavailable(
            "link: this source build does not contain the eye of a data link; the released fastspice programs, the Python wheels and the npm package do".into(),
        ));
    }
    if args.first().is_some_and(|a| a == "level") {
        return Ok(Cmd::Level(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "emi") {
        return Ok(Cmd::Emi(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "analyze") {
        return Ok(Cmd::Analyze(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "opt") {
        return Ok(Cmd::Opt(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "fft") {
        return Ok(Cmd::Fft(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "pulses") {
        return Ok(Cmd::Pulses(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "networks") {
        return Ok(Cmd::Networks(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "ibis") {
        return Ok(Cmd::Ibis(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "netlist") {
        return Ok(Cmd::Netlist(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "snp") {
        return Ok(Cmd::Snp(args[1..].to_vec()));
    }
    if args.first().is_some_and(|a| a == "worker") {
        return parse_worker(&args[1..]);
    }
    if args.first().is_some_and(|a| a == "id") {
        return match &args[1..] {
            [] => Ok(Cmd::Id),
            [h] if h == "-h" || h == "--help" => Ok(Cmd::Help(Some(&usage::ID))),
            [x, ..] => Err(JobError::Usage(format!("unexpected argument '{x}'"))),
        };
    }
    // `fastspice batch DECKS...` is the batch's main form: exactly `-b DECKS...` (the options
    // passed on to worker processes included); `fastspice run DECKS...` too
    let alias;
    let form = match args[0].as_str() {
        "batch" => Some(&usage::BATCH),
        "run" | "-b" => Some(&usage::RUN),
        _ => None,
    };
    let args = match args.first() {
        Some(a) if a == "batch" || a == "run" => {
            alias = [&["-b".to_string()], &args[1..]].concat();
            &alias[..]
        }
        _ => args,
    };
    let mut o = Opts {
        mode: Mode::Run,
        spec: SpecVersion::LATEST,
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
    let mut decks: Vec<PathBuf> = vec![];
    let mut fra_old = None;
    let mut jobs = JobsArg {
        spec: JobsSpec::N(1),
        mem: job::DEFAULT_JOBS_MEM,
        report: None,
        worker: false,
        step_worker: false,
        run_worker: false,
        step_split: StepSplit::None,
        explicit: false,
        hosts: vec![],
        ssh: None,
        raw: bundle::RawMode::Fetch,
        py: None,
        notices_summary: false,
    };
    // the options as given, without decks and `--jobs*` (passed on to worker processes)
    let mut pass: Vec<String> = vec![];
    let mut ir = false;
    // Search the local LTspice install's library folders after the `--lib` ones, as
    // LTspice does; `--no-ltspice-lib` turns it off (host-independent runs).
    let mut ltspice_lib = true;
    let mut it = args.iter();
    let value = |it: &mut std::slice::Iter<String>, flag: &str| {
        it.next()
            .cloned()
            .ok_or_else(|| JobError::Usage(format!("{flag} needs a value")))
    };
    while let Some(a) = it.next() {
        let start = it.as_slice().len();
        let is_deck = !a.starts_with('-');
        let is_jobs = matches!(
            a.as_str(),
            "-j" | "--jobs"
                | "--jobs-mem"
                | "--jobs-report"
                | pool::WORKER_FLAG
                | steppool::STEP_WORKER_FLAG
                | study::RUN_WORKER_FLAG
                | stepsplit::STEP_COUNT_FLAG
                | stepsplit::STEP_ONLY_FLAG
                | stepsplit::STEP_MERGE_FLAG
                | "--hosts"
                | "--hosts-file"
                | "--ssh-cmd"
                | "--remote-raw"
                // the coordinator alone writes the stream (a worker's stdout is a protocol)
                | "--raw-stream"
        ) || a == bundle::RUN_FLAG
            || a == fs_cli::pyres::PY_JOB_FLAG
            || a == FRA_OLD_FLAG;
        match a.as_str() {
            "-h" | "--help" => {
                return Ok(Cmd::Help(match form {
                    _ if ir => Some(&usage::IR),
                    Some(h) => Some(h),
                    // `fastspice --help` (first): the overview; after a deck: run's help
                    None if decks.is_empty() => None,
                    None => Some(&usage::RUN),
                }));
            }
            "-V" | "--version" => return Ok(Cmd::Version),
            "-b" => {}
            "ir" if decks.is_empty() && !ir => ir = true,
            "--hosts" => {
                let v = value(&mut it, "--hosts")?;
                jobs.hosts
                    .extend(fs_cli::dist::parse_hosts(&v).map_err(JobError::Usage)?);
            }
            "--hosts-file" => {
                let f = value(&mut it, "--hosts-file")?;
                let t = std::fs::read_to_string(&f)
                    .map_err(|e| JobError::Usage(format!("--hosts-file {f}: {e}")))?;
                jobs.hosts
                    .extend(fs_cli::dist::parse_hosts(&t).map_err(JobError::Usage)?);
            }
            "--ssh-cmd" => jobs.ssh = Some(value(&mut it, "--ssh-cmd")?),
            "--remote-raw" => {
                let v = value(&mut it, "--remote-raw")?;
                jobs.raw = bundle::RawMode::parse(&v).ok_or_else(|| {
                    JobError::Usage(format!("--remote-raw needs fetch, keep or drop, got {v:?}"))
                })?;
            }
            "-j" | "--jobs" => {
                jobs.explicit = true;
                let v = value(&mut it, "--jobs")?;
                jobs.spec = JobsSpec::parse(&v, MAX_JOBS).ok_or_else(|| {
                    JobError::Usage(format!(
                        "--jobs needs auto, max or a whole number 1..={MAX_JOBS}, got {v:?}"
                    ))
                })?;
            }
            "--jobs-report" => jobs.report = Some(PathBuf::from(value(&mut it, "--jobs-report")?)),
            s if s == pool::WORKER_FLAG => jobs.worker = true,
            s if s == FRA_OLD_FLAG => fra_old = Some(value(&mut it, FRA_OLD_FLAG)?),
            s if s == steppool::STEP_WORKER_FLAG => jobs.step_worker = true,
            s if s == study::RUN_WORKER_FLAG => {
                (jobs.step_worker, jobs.run_worker) = (true, true);
            }
            s if s == study::SWAP_FLAG => {
                let v = value(&mut it, s)?;
                let (elem, model) = v
                    .split_once('=')
                    .ok_or_else(|| JobError::Usage(format!("{s} {v}: need PART=MODEL")))?;
                o.swaps.parts.push(fs_front::Swap {
                    elem: elem.into(),
                    model: model.into(),
                });
            }
            s if s == study::PLACE_FLAG => o.swaps.places.push(fs_front::Place {
                elem: value(&mut it, s)?,
                choices: vec![],
            }),
            s if s == study::PLACE_PART_FLAG => {
                let part = value(&mut it, s)?;
                (o.swaps.places.last_mut())
                    .ok_or_else(|| JobError::Usage(format!("{s} {part}: no place before it")))?
                    .choices
                    .push(part);
            }
            s if s == study::VALUE_FLAG => o.swaps.values.push(value(&mut it, s)?),
            s if s == study::SWAP_FILE_FLAG => {
                o.swaps.files.push(PathBuf::from(value(&mut it, s)?))
            }
            s if s == stepsplit::STEP_COUNT_FLAG
                || s == stepsplit::STEP_ONLY_FLAG
                || s == stepsplit::STEP_MERGE_FLAG =>
            {
                let part = match s {
                    stepsplit::STEP_COUNT_FLAG => StepSplit::Count,
                    stepsplit::STEP_MERGE_FLAG => StepSplit::Merge,
                    _ => {
                        let v = value(&mut it, s)?;
                        StepSplit::Only(v.parse::<usize>().map_err(|_| {
                            JobError::Usage(format!(
                                "{s} needs a point index (a whole number >= 0), got {v:?}"
                            ))
                        })?)
                    }
                };
                if jobs.step_split != StepSplit::None {
                    return Err(JobError::Usage(
                        "give one of --step-count, --step-only, --step-merge".into(),
                    ));
                }
                jobs.step_split = part;
            }
            s if s == fs_cli::pyres::PY_JOB_FLAG => {
                let v = value(&mut it, s)?;
                jobs.py = Some(fs_cli::pyres::PyJob::from_arg(&v).map_err(JobError::Usage)?);
            }
            s if s == bundle::RUN_FLAG => {
                let f = value(&mut it, bundle::RUN_FLAG)?;
                let spec = std::fs::read(&f)
                    .and_then(|b| bundle::RunSpec::from_bytes(&b))
                    .map_err(|e| JobError::Io(format!("{f}: {e}")))?;
                o.remote = Some(std::sync::Arc::new(spec.remote_io()));
            }
            "--jobs-mem" => {
                let v = value(&mut it, "--jobs-mem")?;
                jobs.mem = match v.parse::<u64>() {
                    Ok(m) if (1..=1 << 30).contains(&m) => m << 20,
                    _ => {
                        return Err(JobError::Usage(format!(
                            "--jobs-mem needs MiB as a whole number >= 1, got {v:?}"
                        )));
                    }
                };
            }
            "--mode" => {
                o.mode = match value(&mut it, "--mode")?.as_str() {
                    "run" => Mode::Run,
                    "ref" => Mode::Ref,
                    "check" => Mode::Check,
                    m => {
                        return Err(JobError::Usage(format!(
                            "unknown --mode {m:?} (run, ref, check)"
                        )));
                    }
                }
            }
            "--spec" => o.spec = parse_spec(&value(&mut it, "--spec")?)?,
            "--raw-double" => o.raw_double = true,
            "--rows-mem" => {
                let v = value(&mut it, "--rows-mem")?;
                o.rows_mem = match v.parse::<u64>() {
                    Ok(m) if (1..=1 << 30).contains(&m) => Some(m << 20),
                    _ => {
                        return Err(JobError::Usage(format!(
                            "--rows-mem needs MiB as a whole number >= 1, got {v:?}"
                        )));
                    }
                };
            }
            "--no-raw" => o.write_raw = false,
            "--snp" => o.snp = Some(fs_sparam::touchstone::Format::Ri),
            s if s.starts_with("--snp=") => {
                let v = &s["--snp=".len()..];
                o.snp = Some(fs_cli::snp::format(v).ok_or_else(|| {
                    JobError::Usage(format!("--snp= needs ri, ma or db, got {v:?}"))
                })?);
            }
            "--raw-stream" => o.raw_stream = Some(PathBuf::from(value(&mut it, "--raw-stream")?)),
            "--stats" => o.stats = true,
            // read at the start of the program (`model_cache::option`), also for opt and tol
            model_cache::FLAG => drop(value(&mut it, model_cache::FLAG)?),
            "--notices" => {
                let v = value(&mut it, "--notices")?;
                jobs.notices_summary = fs_cli::notices::parse_mode(&v).ok_or_else(|| {
                    JobError::Usage(format!("--notices needs all or summary, got {v:?}"))
                })?;
            }
            // LTspice Control Panel "Supply a min. inductor damping if no Rpar is specified" off
            "--no-lrpar" => o.options.push(("fs_lrpar".into(), 0.0)),
            // `.options KEY=NUM` appended after the deck's own (the last setting wins)
            "--option" => {
                let kv = value(&mut it, "--option")?;
                let parsed = kv.split_once('=').and_then(|(k, v)| {
                    let k = k.trim().to_ascii_lowercase();
                    (!k.is_empty())
                        .then_some(k)
                        .zip(v.trim().parse::<f64>().ok())
                });
                match parsed {
                    Some((k, v)) => o.options.push((k, v)),
                    None => {
                        return Err(JobError::Usage(format!(
                            "--option needs KEY=NUMBER, got {kv:?}"
                        )));
                    }
                }
            }
            "--meas-f32" => o.meas_precision = Some(fs_out::post::MeasPrecision::Float32),
            "--meas-f64" | "--meas-double" => {
                o.meas_precision = Some(fs_out::post::MeasPrecision::Double)
            }
            "--lib" => o.lib_dirs.push(PathBuf::from(value(&mut it, "--lib")?)),
            "--no-ltspice-lib" => ltspice_lib = false,
            "--dialect" => {
                use fs_front::library::Dialect;
                o.dialect = Some(
                    match value(&mut it, "--dialect")?.to_ascii_lowercase().as_str() {
                        "ltspice" | "lt" => Dialect::LtSpice,
                        "pspice" | "ps" => Dialect::PSpice,
                        "ngspice" | "ng" => Dialect::Ngspice,
                        d => {
                            return Err(JobError::Usage(format!(
                                "--dialect {d}: expected ltspice, pspice or ngspice"
                            )));
                        }
                    },
                )
            }
            s if s.starts_with('-') => {
                let top = usage::TOP.iter().flat_map(cli::Opt::names);
                let known = usage::RUN.flags().into_iter().chain(top);
                return Err(JobError::Usage(cli::unknown_option(s, known)));
            }
            s => {
                if ir && !decks.is_empty() {
                    return Err(JobError::Usage(format!(
                        "ir takes one deck ({s} is a second)"
                    )));
                }
                decks.push(PathBuf::from(s));
            }
        }
        if !is_deck && !is_jobs {
            // the option and the values it consumed
            let used = start - it.as_slice().len();
            pass.push(a.clone());
            pass.extend(args[args.len() - start..][..used].iter().cloned());
        }
    }
    if decks.is_empty() {
        return Err(JobError::Usage("no deck given".into()));
    }
    // `fastspice emj x.raw`: a missing first "deck" that is a near miss of a command name
    if let Some(c) = mistyped_command(args) {
        return Err(JobError::Usage(format!(
            "unknown command '{}'\n  hint: did you mean '{c}'? (a deck of that name: ./{})",
            args[0], args[0]
        )));
    }
    if o.swaps != fs_front::Swaps::default() && !jobs.run_worker {
        // no other run looks at them
        return Err(JobError::Usage(format!(
            "{} belongs to {}",
            study::SWAP_FLAG,
            study::RUN_WORKER_FLAG
        )));
    }
    if ltspice_lib {
        o.lib_dirs = fs_front::FrontOptions {
            lib_dirs: std::mem::take(&mut o.lib_dirs),
            ..Default::default()
        }
        .with_ltspice_install()
        .lib_dirs;
    }
    if ir {
        return Ok(Cmd::Ir(decks.remove(0), o.lib_dirs, o.dialect));
    }
    // Several workers: every one of them fits its S-parameter files alone. One deck is fitted before
    // its points go to workers, so the fit gets their threads.
    let workers = pool::profile(jobs.spec).workers;
    let threads = if jobs.worker || jobs.step_worker || workers > 1 && decks.len() > 1 {
        1
    } else if workers > 1 {
        workers.min(8)
    } else {
        8
    };
    let slots = pool::env_cpu_limit(|k| std::env::var(k).ok());
    fs_sparam::linalg::limit_threads(slots.map_or(threads, |(n, _)| threads.min(n)));
    if !jobs.step_worker {
        fs_sparam::work::set_live(fs_cli::notices::live);
        if std::io::IsTerminal::is_terminal(&std::io::stderr()) {
            fs_sparam::work::set_progress(|line| eprintln!("fastspice: {line}"));
        }
    }
    if jobs.py.is_some() && !jobs.worker {
        return Err(JobError::Usage(format!(
            "{} needs {}",
            fs_cli::pyres::PY_JOB_FLAG,
            pool::WORKER_FLAG
        )));
    }
    if o.remote.is_some() && !jobs.worker && !jobs.run_worker {
        return Err(JobError::Usage(format!(
            "{} needs {} or {}",
            bundle::RUN_FLAG,
            pool::WORKER_FLAG,
            study::RUN_WORKER_FLAG
        )));
    }
    if !jobs.hosts.is_empty() && (jobs.explicit || jobs.worker || jobs.step_worker) {
        return Err(JobError::Usage(
            "--hosts runs each deck on a worker host: --jobs is per host (jobs=N in the host \
             entry)"
                .into(),
        ));
    }
    if jobs.step_split != StepSplit::None
        && (decks.len() != 1
            || jobs.worker
            || jobs.step_worker
            || !jobs.hosts.is_empty()
            || (jobs.step_split == StepSplit::Count && o.raw_stream.is_some()))
    {
        return Err(JobError::Usage(
            "--step-count, --step-only and --step-merge take exactly one deck and not \
             --hosts (--step-count: not --raw-stream)"
                .into(),
        ));
    }
    if (jobs.worker || jobs.step_worker) && decks.len() != 1 {
        return Err(JobError::Usage(format!(
            "{} takes exactly one deck",
            if jobs.worker {
                pool::WORKER_FLAG
            } else {
                steppool::STEP_WORKER_FLAG
            }
        )));
    }
    if o.snp.is_some()
        && (!o.write_raw
            || o.raw_stream.is_some()
            || matches!(jobs.step_split, StepSplit::Count | StepSplit::Only(_))
            || (!jobs.hosts.is_empty() && jobs.raw != bundle::RawMode::Fetch))
    {
        return Err(JobError::Usage(
            "--snp is made from the .raw file: not with --no-raw, --raw-stream, --step-count, \
             --step-only or --remote-raw keep|drop"
                .into(),
        ));
    }
    // a batch worker's deck: the FRA raw names its parent found
    if let Some(v) = fra_old {
        let l = (jobs.worker && o.remote.is_none())
            .then(|| FraListing::from_arg(&decks[0], &v))
            .flatten()
            .ok_or_else(|| JobError::Usage(format!("{FRA_OLD_FLAG}: not from a batch: {v:?}")))?;
        o.fra_old = Some(std::sync::Arc::new(l));
    }
    // one stream target holds one deck's raw; the worker modes write their own outputs
    if o.raw_stream.is_some()
        && (decks.len() != 1 || !o.write_raw || !jobs.hosts.is_empty() || o.remote.is_some())
    {
        return Err(JobError::Usage(
            "--raw-stream takes exactly one deck and not --no-raw or --hosts".into(),
        ));
    }
    // decks writing the same outputs (`a.net`, `a.cir`, a path given twice, also through `..`
    // or a symlinked directory) would race with --jobs and overwrite each other without it:
    // refused for every N
    let mut seen = std::collections::HashMap::new();
    for d in &decks {
        if let Some(prev) = seen.insert(output_stem(d), d) {
            return Err(JobError::Usage(format!(
                "{} and {} write the same outputs (.log/.raw): give each deck once",
                prev.display(),
                d.display()
            )));
        }
    }
    // No output (`.log`, `.raw`, `.stats.json`, `--raw-stream`, FRA raws,
    // `--jobs-report`) may be an input deck: refused before any file is touched
    let report: Vec<(String, PathBuf)> = jobs
        .report
        .iter()
        .map(|p| ("--jobs-report".to_string(), p.clone()))
        .collect();
    job::check_batch_outputs(&decks, &o, &report)?;
    Ok(Cmd::Batch(decks, o, jobs, pass))
}

/// The options of `fastspice run` on the command line of a study (`tol`): engine, libraries,
/// dialect and `--jobs`, for its deck.
fn study_engine(
    args: &[String],
    deck: &std::path::Path,
    several: bool,
) -> Result<fs_cli::tol::cmd::Engine, fs_cli::tol::run::Failure> {
    let failed = |e: JobError| fs_cli::tol::run::Failure::new(e.exit_code(), e.message());
    let mut all = args.to_vec();
    all.push(deck.to_string_lossy().into_owned());
    let Cmd::Batch(decks, opts, jobs, pass) = parse_args(&all).map_err(failed)? else {
        return Err(failed(JobError::Usage("not an option of a study".into())));
    };
    if decks.len() != 1 {
        return Err(failed(JobError::Usage(format!(
            "unexpected argument '{}'",
            decks[0].display()
        ))));
    }
    if jobs.worker
        || jobs.step_worker
        || jobs.step_split != StepSplit::None
        || (!several && (!jobs.hosts.is_empty() || jobs.ssh.is_some()))
        || jobs.report.is_some()
        || opts.raw_stream.is_some()
    {
        return Err(failed(JobError::Usage(
            if several {
                "a study does not take --jobs-report or --raw-stream"
            } else {
                "this command does not take --hosts, --jobs-report or --raw-stream"
            }
            .into(),
        )));
    }
    let workers = pool::profile(jobs.spec).workers;
    fs_dev::behavioral::set_expr_jit_background(workers <= 1 && fs_core::requested_threads() <= 1);
    Ok(fs_cli::tol::cmd::Engine {
        opts,
        jobs: workers,
        mem: jobs.mem,
        pass,
        hosts: jobs.hosts,
        ssh: study::hosts::ssh_command(jobs.ssh.as_deref()),
    })
}

/// The outputs' common path of a deck (`<dir>/<stem>`, lowercased: case-insensitive file
/// systems): the outputs are written next to the deck path as given (a symlinked deck file
/// writes under its own name), so the directory is resolved (`..`, symlinks) and the file name
/// is not. A directory that does not resolve (missing) is taken as given (the deck then fails
/// to load anyway).
fn output_stem(d: &std::path::Path) -> String {
    let abs = std::path::absolute(d).unwrap_or_else(|_| d.to_path_buf());
    let dir = abs
        .parent()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()))
        .unwrap_or_default();
    let stem = abs.file_stem().unwrap_or_default();
    dir.join(stem).to_string_lossy().to_lowercase()
}

fn real_main(args: &[String]) -> i32 {
    // records the location for the internal-error message; prints nothing
    std::panic::set_hook(Box::new(fs_cli::record_panic));
    let cmd = match parse_args(args) {
        Ok(c) => c,
        Err(JobError::Usage(m)) => {
            cli::eprint(&cli::usage_error(help_topic(args), &m));
            return 2;
        }
        Err(e) => {
            eprintln!("fastspice: {}", e.message());
            return e.exit_code();
        }
    };
    // Expression-JIT compiles go to a background thread only in a serial single-deck run: not
    // in a parallel run or one of its workers, where every core runs a job, nor when
    // FASTSPICE_MT_THREADS > 1 (MT-1 workers use the cores; a run with threads then has
    // no asynchronous attach point at all, so its switch point is the same in every run). The
    // results are the same either way (fs-dev `set_expr_jit_background`).
    let parallel = match &cmd {
        Cmd::Worker(_) | Cmd::Listen(_) => true,
        Cmd::Batch(_, _, jobs, _) => {
            jobs.worker
                || jobs.step_worker
                || !jobs.hosts.is_empty()
                || pool::profile(jobs.spec).workers > 1
        }
        _ => false,
    } || fs_core::requested_threads() > 1;
    fs_dev::behavioral::set_expr_jit_background(!parallel);
    // The process-wide stderr notice mode (`entry` prints the summary at the end)
    if let Cmd::Batch(_, _, jobs, _) = &cmd {
        fs_cli::notices::set_summary(jobs.notices_summary);
    }
    let mut code = 0;
    let r = match cmd {
        Cmd::Help(h) => {
            let w = cli::help_width();
            print!("{}", h.map_or_else(|| usage::overview(w), |h| h.render(w)));
            return 0;
        }
        Cmd::Completions(sh) => {
            print!("{}", usage::completions(&sh).unwrap_or_default());
            return 0;
        }
        Cmd::Version => {
            println!(
                "fastspice {} ({})",
                env!("CARGO_PKG_VERSION"),
                SpecVersion::LATEST.name()
            );
            // platform line: which fma the engine uses (D34: the gate in `main` checked it on wasm)
            println!(
                "{}-{}, fma {}",
                std::env::consts::ARCH,
                std::env::consts::OS,
                fs_libm::fma_impl()
            );
            println!("source {}", fs_cli::SOURCE_HASH);
            // The build's git commit (informational; parsers read lines by prefix)
            println!("commit {}", fs_cli::GIT_COMMIT);
            return 0;
        }
        Cmd::Tol(a) => {
            let (mut out, mut err) = (String::new(), String::new());
            let exe = std::env::current_exe().ok();
            let code = fs_cli::tol::cmd::main(
                &a,
                &|a, d| study_engine(a, d, true),
                exe,
                &mut out,
                &mut err,
            );
            print!("{out}");
            cli::eprint(&err);
            return code;
        }
        Cmd::Emc(a) => {
            let (mut out, mut err) = (String::new(), String::new());
            let code =
                fs_cli::emc::cmd::main(&a, &|a, d| study_engine(a, d, false), &mut out, &mut err);
            print!("{out}");
            cli::eprint(&err);
            return code;
        }
        Cmd::Ddr(a) => {
            drop(a);
            eprintln!("{}", usage::DDR.about);
            return 6;
        }
        Cmd::Level(a) => {
            let (mut out, mut err) = (String::new(), String::new());
            let exe = std::env::current_exe().ok();
            let code = fs_cli::level::main(
                &a,
                &|a, d| study_engine(a, d, false),
                exe,
                &mut out,
                &mut err,
            );
            print!("{out}");
            cli::eprint(&err);
            return code;
        }
        Cmd::Emi(a) => return fs_cli::emi::main(&a),
        Cmd::Analyze(a) => return fs_cli::analyze::main(&a),
        #[cfg(not(target_family = "wasm"))]
        Cmd::Opt(a) => return fs_cli::opt::main(&a),
        #[cfg(target_family = "wasm")]
        Cmd::Opt(a) => {
            drop(a);
            eprintln!("fastspice opt: not available in this build");
            return 6;
        }
        Cmd::Fft(a) => return fs_cli::fft::main(&a),
        Cmd::Pulses(a) => return fs_cli::pulses::main(&a),
        Cmd::Networks(a) => return fs_cli::emcnet::main(&a),
        Cmd::Ibis(a) => return fs_cli::ibis::main(&a),
        Cmd::Netlist(a) => return fs_cli::netlist::main(&a),
        Cmd::Snp(a) => return fs_cli::snp_model::main(&a),
        Cmd::Ir(deck, libs, dialect) => {
            job::dump_ir(&deck, &libs, dialect).map(|j| println!("{j}"))
        }
        Cmd::Worker(cfg) => {
            fs_cli::qos::apply(cfg.qos);
            return match fs_cli::remote::serve(std::io::stdin(), std::io::stdout(), cfg) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("fastspice worker: {e}");
                    4
                }
            };
        }
        Cmd::Listen(cfg) => {
            fs_cli::qos::apply(cfg.worker.qos);
            return match fs_cli::tcp::listen(&cfg) {
                Ok(()) => 0,
                Err(e) => {
                    eprintln!("fastspice worker: {e}");
                    listen_exit_code(&e)
                }
            };
        }
        Cmd::Id => {
            return match fs_cli::tls::id() {
                Ok(fp) => {
                    println!("{fp}");
                    0
                }
                Err(e) => {
                    eprintln!("fastspice id: {e}");
                    4
                }
            };
        }
        Cmd::Batch(decks, o, jobs, _) if jobs.step_worker => {
            return if jobs.run_worker {
                study::worker_main(&decks[0], &o)
            } else {
                steppool::worker_main(&decks[0], &o)
            };
        }
        Cmd::Batch(decks, o, jobs, _) if jobs.worker => {
            return run_worker(&decks[0], &o, jobs.py.as_ref());
        }
        Cmd::Batch(decks, o, jobs, _) if jobs.step_split == StepSplit::Count => {
            return stepsplit::step_count_main(&decks[0], &o);
        }
        Cmd::Batch(decks, o, jobs, _) if matches!(jobs.step_split, StepSplit::Only(_)) => {
            let StepSplit::Only(i) = jobs.step_split else {
                unreachable!()
            };
            return stepsplit::step_only_main(&decks[0], &o, i);
        }
        Cmd::Batch(decks, o, jobs, pass) if !jobs.hosts.is_empty() => {
            return run_hosts(&decks, &o, jobs, &pass);
        }
        Cmd::Batch(decks, o, jobs, pass) if decks.len() == 1 => {
            // one deck, then exit: the front end need not free its library
            job::set_one_shot();
            let budget = MemBudget::new(jobs.mem);
            let threads = pool::profile(jobs.spec).workers;
            // the points run on worker processes (threads when none can be started)
            let local = (threads > 1 && jobs.step_split != StepSplit::Merge)
                .then(std::env::current_exe)
                .and_then(Result::ok)
                .map(|exe| steppool::Local {
                    exe,
                    args: pass,
                    flag: steppool::STEP_WORKER_FLAG,
                    deck: decks[0].clone(),
                });
            let sj = job::StepJobs {
                threads,
                budget: &budget,
                deck_lease: false,
                admit: None,
                procs: local.as_ref().map(|l| l as &dyn steppool::Transport),
                replay: jobs.step_split == StepSplit::Merge,
            };
            job::run_batch_with(&decks[0], &o, &sj, &mut std::io::stderr()).map(|s| {
                if let Some(p) = jobs.report.as_deref() {
                    // diagnostics only: a report that cannot be written is not an error
                    let _ = std::fs::write(p, step_report_line(&decks[0], &s));
                }
                eprintln!("{}", done_line(&s));
                code = done_code(&s);
            })
        }
        Cmd::Batch(decks, o, jobs, pass) => return run_decks(&decks, &o, &jobs, &pass),
    };
    match r {
        Ok(()) => code,
        Err(e) => {
            eprintln!("fastspice: {}", e.message());
            e.exit_code()
        }
    }
}

/// The command whose help a usage error points to: the first argument when it names one.
fn help_topic(args: &[String]) -> &str {
    args.first()
        .map(String::as_str)
        .filter(|c| matches!(*c, "batch" | "run" | "worker" | "id" | "ir" | "completions"))
        .unwrap_or_default()
}

/// `unknown command 'X'` with a did-you-mean hint (`fastspice help X`).
fn unknown_command(c: &str) -> String {
    let kinds = fs_cli::analyze::KINDS.iter().copied();
    match cli::suggest(c, usage::COMMAND_WORDS.iter().copied().chain(kinds)) {
        Some(s) => format!("unknown command '{c}'\n  hint: did you mean '{s}'?"),
        None => format!("unknown command '{c}'"),
    }
}

/// A lone missing "deck" that is a near miss of a command name (`fastspice emj x.raw`).
fn mistyped_command(args: &[String]) -> Option<&'static str> {
    let first = args.first()?;
    // a command word itself (`ir DECK`), an option (`-b`), a path or an existing file: no
    if first.starts_with('-')
        || usage::COMMAND_WORDS.contains(&first.as_str())
        || first.contains(['.', '/', '\\'])
        || std::path::Path::new(first).exists()
    {
        return None;
    }
    cli::suggest(first, usage::COMMAND_WORDS.iter().copied())
}

/// `--jobs-report` of one deck: its phases and, when its points ran on worker processes, the
/// workers' report (count, points on workers, spawn-to-ready seconds).
fn step_report_line(deck: &std::path::Path, s: &job::Summary) -> String {
    let w = s.step_workers.as_ref().map_or("null".to_string(), |r| {
        let n = r.start_s.len().max(1) as f64;
        format!(
            "{{\"prestarted\":{},\"started\":{},\"on_workers\":{},\"in_process\":{},\"lost\":{},\
             \"start_s_min\":{:.6},\"start_s_max\":{:.6},\"start_s_mean\":{:.6}}}",
            r.prestarted,
            r.started,
            r.on_workers,
            r.in_process,
            r.lost,
            r.start_s
                .iter()
                .copied()
                .reduce(|a, b| if b < a { b } else { a })
                .unwrap_or(0.0),
            r.start_s
                .iter()
                .copied()
                .fold(0.0, |a, b| if b > a { b } else { a }),
            r.start_s.iter().sum::<f64>() / n,
        )
    });
    format!(
        "{{\"deck\":{:?},\"steps\":{},\"threads\":{},\"t_load\":{:.6},\"t_points\":{:.6},\
         \"t_end\":{:.6},\"step_workers\":{w}}}\n",
        deck.display().to_string(),
        s.steps,
        s.threads,
        s.t_load,
        s.t_points,
        s.t_end,
    )
}

fn done_line(s: &job::Summary) -> String {
    let mut t = format!(
        "fastspice: {} step(s), {} measurement(s), {} failed; log {}",
        s.steps,
        s.meas,
        s.failed,
        s.log.display()
    );
    if s.unsolved > 0 {
        t += &format!(
            "\nfastspice: simulation failed at {} of {} steps (.hb: no solution); the other steps \
             are complete",
            s.unsolved, s.steps
        );
    }
    t
}

/// The exit code of a run that wrote its outputs.
fn done_code(s: &job::Summary) -> i32 {
    i32::from(s.unsolved > 0)
}

/// Several decks (`fastspice -b a.net b.net ...`): each runs as it would alone (its `.step`
/// points serially); with `--jobs N` the decks run on N worker processes (`pool`; on threads
/// when no process can be started). Every deck runs; its stderr is printed in deck order after
/// it finished (an error line names the deck); the exit code is the first failing deck's (in
/// deck order), 0 when all succeeded.
fn run_decks(decks: &[PathBuf], o: &Opts, jobs: &JobsArg, pass: &[String]) -> i32 {
    // one listing per output folder, not one per deck
    let o = &with_fra_old(decks, o);
    let profile = pool::profile(jobs.spec);
    let threads = profile.workers;
    if threads > 1
        && let Ok(exe) = std::env::current_exe()
    {
        let b = pool::Batch {
            decks,
            args: pass,
            profile: &profile,
            mem: jobs.mem,
            exe: &exe,
            report: jobs.report.as_deref(),
            fra_old: o.fra_old.as_deref(),
        };
        if let Ok(code) = pool::run(&b) {
            return code;
        }
    }
    run_decks_in_process(decks, o, jobs.mem, threads, None)
}

/// `o` with the FRA raw names of a batch's decks ([`Opts::fra_old`]).
fn with_fra_old(decks: &[PathBuf], o: &Opts) -> Opts {
    Opts {
        fra_old: Some(std::sync::Arc::new(job::list_fra_old(decks, o))),
        ..o.clone()
    }
}

/// A multi-machine batch (`--hosts`, fs-cli `dist`).
fn run_hosts(decks: &[PathBuf], o: &Opts, jobs: JobsArg, pass: &[String]) -> i32 {
    let o = &with_fra_old(decks, o);
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("fastspice: cannot locate this executable: {e}");
            return 4;
        }
    };
    let ssh = study::hosts::ssh_command(jobs.ssh.as_deref());
    let local = |i: usize| -> (Vec<u8>, i32) {
        let budget = MemBudget::new(jobs.mem);
        let sj = job::StepJobs {
            threads: 1,
            budget: &budget,
            deck_lease: false,
            admit: None,
            procs: None,
            replay: false,
        };
        let mut err = Vec::new();
        let code = match job::run_batch_with(&decks[i], o, &sj, &mut err) {
            Ok(s) => {
                err.extend_from_slice(format!("{}\n", done_line(&s)).as_bytes());
                done_code(&s)
            }
            Err(x) => {
                err.extend_from_slice(
                    format!("fastspice: {}: {}\n", decks[i].display(), x.message()).as_bytes(),
                );
                x.exit_code()
            }
        };
        (err, code)
    };
    // the outputs of an earlier run go before any deck runs: a deck that fails on a
    // host installs no `.log`/`.raw`, so an old one would read as this run's
    for d in decks {
        let old = job::clear_outputs(d, o);
        let old = old.and_then(|()| o.snp.map_or(Ok(()), |_| fs_cli::snp::clear(d)));
        if let Err(e) = old {
            eprintln!("fastspice: {}", e.message());
            return e.exit_code();
        }
    }
    let code = fs_cli::dist::run(&fs_cli::dist::Dist {
        decks,
        texts: &[],
        args: pass,
        lib_dirs: &o.lib_dirs,
        dialect: o.dialect,
        raw: jobs.raw,
        hosts: jobs.hosts,
        ssh,
        exe: &exe,
        report: jobs.report.as_deref(),
        local: &local,
        sink: None,
        estimates: None,
        in_process: None,
    });
    // `--snp`: from the `.raw` files that came back (a failed deck has none)
    let mut snp_code = 0;
    if let Some(format) = o.snp {
        for d in decks.iter().filter(|d| d.with_extension("raw").exists()) {
            if let Err(e) = fs_cli::snp::export(d, o, format, &mut std::io::stderr()) {
                eprintln!("fastspice: {}: {}", d.display(), e.message());
                snp_code = e.exit_code();
            }
        }
    }
    if code == 0 { snp_code } else { code }
}

/// The parent's lines to a worker process ([`watch_parent`]): the admission answers.
static PARENT_LINES: std::sync::OnceLock<std::sync::Mutex<std::sync::mpsc::Receiver<String>>> =
    std::sync::OnceLock::new();

/// A worker process watches its stdin, the pipe its parent (the batch or the multi-machine
/// worker) holds until the process ends: a thread reads the parent's lines for
/// [`admit_watched`] and ends the process (code 70, as [`pool::worker_admit`]) at the end of
/// the input. A parent that died, by SIGKILL too, closes the pipe with its own end on every OS,
/// so its deck processes stop within moments instead of running on as orphans (G1: four
/// deck processes of a killed x86-64 Linux host worker kept running).
fn watch_parent() {
    PARENT_LINES.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            use std::io::BufRead as _;
            for line in std::io::stdin().lock().lines() {
                let Ok(l) = line else { break };
                let _ = tx.send(l);
            }
            std::process::exit(70);
        });
        std::sync::Mutex::new(rx)
    });
}

/// [`pool::worker_admit`] with the answer read through [`watch_parent`] (the protocol is the
/// same: `fs-admit <bytes>` out, `go` back).
fn admit_watched(bytes: u64) {
    use std::io::Write as _;
    let Some(rx) = PARENT_LINES.get() else {
        return pool::worker_admit(bytes);
    };
    let mut out = std::io::stdout().lock();
    if writeln!(out, "fs-admit {bytes}")
        .and_then(|()| out.flush())
        .is_err()
    {
        std::process::exit(70);
    }
    drop(out);
    match rx.lock().unwrap_or_else(|e| e.into_inner()).recv() {
        Ok(l) if l.trim() == "go" => {}
        _ => std::process::exit(70),
    }
}

/// A worker process of a batch (`pool`): the deck as in the serial batch, its lease admitted
/// by the parent.
fn run_worker(deck: &std::path::Path, o: &Opts, py: Option<&fs_cli::pyres::PyJob>) -> i32 {
    watch_parent();
    let code = match py {
        // the Python API's job: the in-memory result to `deck.fspy` (no admission request:
        // it runs in its CPU slot)
        Some(p) => fs_cli::pyres::worker_run(deck, o, p),
        None => run_decks_in_process(
            std::slice::from_ref(&deck.to_path_buf()),
            o,
            u64::MAX,
            1,
            Some(admit_watched),
        ),
    };
    // a multi-machine batch deck process: its inputs are replayed, so an I/O error or a
    // question the replay table cannot answer is the worker host's problem, not the deck's
    // (the coordinator runs the deck elsewhere)
    match &o.remote {
        Some(r) if code == 4 || r.vfs.missed() => bundle::HOST_FAIL,
        // an output write failure the run reported warn-only (G3)
        Some(r) => {
            let (c, e) =
                fs_cli::remote::deck_result_code(code, &r.out_dir, fs_cli::remote::probe_writable);
            if let Some(e) = e {
                eprintln!(
                    "fastspice: worker host: output I/O error in {}: {e}",
                    r.out_dir.display()
                );
            }
            c
        }
        None => code,
    }
}

/// The exit code of a listening worker that ended with `e`: a refused configuration (the
/// `--no-auth` public-address guard, a bad allow list: `InvalidInput`) is a usage error.
fn listen_exit_code(e: &std::io::Error) -> i32 {
    if e.kind() == std::io::ErrorKind::InvalidInput {
        2
    } else {
        4
    }
}

/// [`run_decks`] in this process on `threads` threads.
fn run_decks_in_process(
    decks: &[PathBuf],
    o: &Opts,
    mem: u64,
    threads: usize,
    admit: Option<fn(u64)>,
) -> i32 {
    use std::io::Write;
    let budget = MemBudget::new(mem);
    let sj = job::StepJobs {
        threads: 1,
        budget: &budget,
        deck_lease: threads > 1 || admit.is_some(),
        admit,
        procs: None,
        replay: false,
    };
    let mut code = 0;
    fs_cli::par::ordered(
        decks.len(),
        threads,
        &budget,
        &std::sync::atomic::AtomicU64::new(0),
        |i, _| {
            let mut err = Vec::new();
            let r = job::run_batch_with(&decks[i], o, &sj, &mut err);
            (err, r)
        },
        |_| false,
        |i, (err, r)| {
            let mut e = std::io::stderr().lock();
            let _ = e.write_all(&err);
            match r {
                Ok(s) => {
                    let _ = writeln!(e, "{}", done_line(&s));
                    if code == 0 {
                        code = done_code(&s);
                    }
                }
                Err(x) => {
                    let _ = writeln!(e, "fastspice: {}: {}", decks[i].display(), x.message());
                    if code == 0 {
                        code = x.exit_code();
                    }
                }
            }
            std::ops::ControlFlow::Continue(())
        },
    );
    code
}

// The CPU gate runs before anything compiled for x86-64-v3 (fs_cli::cpu); keep `main` to the
// two calls.
fn main() -> std::process::ExitCode {
    fs_cli::cpu::gate();
    entry()
}

// `main` returns the code instead of calling `std::process::exit`. On
// Windows that is `ExitProcess`, which skips the C runtime's atexit handlers of a static-CRT
// exe, so an instrumented (FS_PGO=gen) build wrote no LLVM profile.
// Returning runs the CRT's normal exit path on every platform; on Unix both end in
// libc `exit`. Every code fits a byte (0-7, 70, 75, 124, 130); a value outside 0-255 keeps its
// low byte, as the Unix exit status always did. A worker's `exit(70)` when its parent's pipe
// closes or fails (`watch_parent`, `admit_watched`, `pool::worker_admit`, steppool's
// `ParentWatch`) stays: the parent is gone, nobody reads this process's results or profile,
// and those run on threads or deep in a deck's run, where no return reaches `main`.
// Test: tests/e2e_exit_codes.rs (codes pinned at v1.0.2).
#[inline(never)]
fn entry() -> std::process::ExitCode {
    fs_cli::qos::install();
    let args: Vec<String> = std::env::args().skip(1).collect();
    model_cache::install(model_cache::option(&args));
    let code = real_main(&args);
    // `--notices summary`: one line per counted notice kind (nothing in the default mode)
    fs_cli::notices::flush(&mut std::io::stderr());
    std::process::ExitCode::from(code as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn args() {
        let Ok(Cmd::Batch(d, o, j, pass)) = parse_args(&a(
            "-b x.net --mode check --spec fsspec-1 --raw-double --lib L",
        )) else {
            panic!()
        };
        assert_eq!(d, vec![PathBuf::from("x.net")]);
        assert_eq!((j.spec, j.mem), (JobsSpec::N(1), job::DEFAULT_JOBS_MEM));
        // the options passed on to worker processes: everything but decks and --jobs*
        assert_eq!(
            pass,
            a("-b --mode check --spec fsspec-1 --raw-double --lib L")
        );
        let Ok(Cmd::Batch(d, _, j, pass)) = parse_args(&a(
            "-b x.net d/y.cir -j 8 --jobs-mem 100 --stats --jobs-report r.jsonl --option a=1",
        )) else {
            panic!()
        };
        assert_eq!(d.len(), 2);
        assert_eq!((j.spec, j.mem), (JobsSpec::N(8), 100 << 20));
        assert_eq!(j.report, Some(PathBuf::from("r.jsonl")));
        assert_eq!(pass, a("-b --stats --option a=1"));
        for (v, spec) in [("auto", JobsSpec::Auto), ("max", JobsSpec::Max)] {
            let Ok(Cmd::Batch(_, _, j, _)) = parse_args(&a(&format!("-b x.net y.net -j {v}")))
            else {
                panic!()
            };
            assert_eq!(j.spec, spec);
        }
        assert_eq!((o.mode, o.raw_double), (Mode::Check, true));
        // --lib first, then the LTspice install's library folders that exist
        let installed: Vec<PathBuf> = fs_front::ltspice_lib_candidates()
            .into_iter()
            .filter(|p| p.is_dir())
            .collect();
        let mut want = vec![PathBuf::from("L")];
        want.extend(installed.iter().cloned());
        assert_eq!(o.lib_dirs, want);
        for cmd in [
            "-b x.net --lib L --no-ltspice-lib",
            "ir x.net --no-ltspice-lib --lib L",
        ] {
            let lib = match parse_args(&a(cmd)) {
                Ok(Cmd::Batch(_, o, _, _)) => o.lib_dirs,
                Ok(Cmd::Ir(_, l, _)) => l,
                _ => panic!("{cmd}"),
            };
            assert_eq!(lib, vec![PathBuf::from("L")], "{cmd}");
        }
        let Ok(Cmd::Ir(_, l, _)) = parse_args(&a("ir x.net")) else {
            panic!()
        };
        assert_eq!(l, installed);
        assert!(matches!(parse_args(&a("ir x.net")), Ok(Cmd::Ir(..))));
        assert!(matches!(parse_args(&a("x.net")), Ok(Cmd::Batch(..))));
        for bad in [
            "-b",
            "-b x.net --mode fast",
            "-b x.net --spec FSSPEC-9",
            "ir x.net y.net",
            "-b x.net --wat",
            "-b x.net --jobs 0",
            "-b x.net --jobs two",
            "-b x.net --jobs",
            "-b x.net --jobs-mem 0",
            "-b x.net --jobs Auto",
            "-b x.net y.net --jobs-worker",
            "-b x.net x.net",
            "-b x.net x.cir",
            "-b d/x.net ./d/X.net",
        ] {
            assert_eq!(
                parse_args(&a(bad)).map(|_| ()).unwrap_err().exit_code(),
                2,
                "{bad}"
            );
        }
        assert!(matches!(parse_args(&a("--help")), Ok(Cmd::Help(None))));
    }

    /// The same outputs through `..` or a symlinked directory are refused; two decks of
    /// one name in different directories, and a symlinked deck file (it writes under its own
    /// name), are not.
    #[test]
    fn same_outputs_resolved() {
        let t = std::env::temp_dir().join(format!("fastspice-dup-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("d")).unwrap();
        std::fs::create_dir_all(t.join("e")).unwrap();
        let p = |s: &str| t.join(s).display().to_string();
        let args =
            |x: &str, y: &str| vec!["-b".to_string(), p(x), p(y), "--jobs".into(), "2".into()];
        let refused = |x: &str, y: &str| {
            parse_args(&args(x, y))
                .map(|_| ())
                .is_err_and(|e| e.exit_code() == 2)
        };
        assert!(refused("d/x.net", "d/../d/x.net"));
        assert!(refused("d/x.net", "e/../d/x.cir"));
        assert!(!refused("d/x.net", "e/x.net"));
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(t.join("d"), t.join("l")).unwrap();
            assert!(refused("d/x.net", "l/x.net"));
            std::os::unix::fs::symlink(t.join("d/x.net"), t.join("d/y.net")).unwrap();
            assert!(!refused("d/x.net", "d/y.net"));
        }
        let _ = std::fs::remove_dir_all(&t);
    }

    #[test]
    fn exit_codes() {
        let dir = std::env::temp_dir();
        let missing = dir.join("fastspice-no-such-deck.net");
        assert_eq!(real_main(&[missing.display().to_string()]), 4);
        assert_eq!(real_main(&a("--version")), 0);
        assert_eq!(real_main(&a("-b")), 2);
    }

    /// G0: `fastspice batch` is `-b` (Q-A): the same command, the same options passed on.
    #[test]
    fn g0_batch_is_the_b_alias() {
        for (x, y) in [
            (
                "batch x.net y.net -j 2 --stats",
                "-b x.net y.net -j 2 --stats",
            ),
            (
                "batch x.net --hosts local,local --remote-raw drop",
                "-b x.net --hosts local,local --remote-raw drop",
            ),
            ("batch x.net -b", "-b x.net -b"),
        ] {
            let (p, q) = (parse_args(&a(x)), parse_args(&a(y)));
            assert!(matches!(p, Ok(Cmd::Batch(..))), "{x}");
            assert_eq!(format!("{p:?}"), format!("{q:?}"), "{x} vs {y}");
        }
        assert_eq!(real_main(&a("batch")), 2, "no deck");
        assert_eq!(real_main(&a("batch x.net --hosts local -j 2")), 2);
        assert!(
            matches!(parse_args(&a("batch --help")), Ok(Cmd::Help(Some(h))) if h.name == "batch")
        );
    }

    /// G0 help (restyled): batch's help shows the host syntax (ssh, tcp with its
    /// fingerprint or auth=none), `worker --listen`, `id`, `--ssh-cmd`, `--remote-raw`; the
    /// stdin/stdout worker is not shown.
    #[test]
    fn g0_help_text() {
        let b = usage::BATCH.render(80);
        for s in [
            "fastspice batch DECK...",
            "--ssh-cmd CMD",
            "--remote-raw MODE",
            "tcp://HOST:PORT",
            "?fp=sha256:",
            "?auth=none",
        ] {
            assert!(b.contains(s), "{s:?} missing from batch --help");
        }
        let w = usage::WORKER.render(80);
        for s in [
            "fastspice worker --listen ADDR:PORT",
            "--allow FP",
            "--authorized FILE",
        ] {
            assert!(w.contains(s), "{s:?} missing from worker --help");
        }
        assert!(w.contains("--no-auth") && w.contains("--cache-max GIB"));
        let o = usage::overview(80);
        for c in ["run, -b", "batch", "worker", "id", "emi", "completions"] {
            assert!(
                o.contains(&format!("\n  {c} ")),
                "{c} missing from the overview"
            );
        }
        assert!(!w.contains("stdin/stdout") && !o.contains("stdin/stdout"));
    }

    /// Aliases (`run`, `help CMD`), help topics, completions, no arguments, and the
    /// error format (one line, a did-you-mean hint, no usage dump).
    #[test]
    fn cli1_aliases_and_errors() {
        let (p, q) = (
            parse_args(&a("run x.net -j 2")),
            parse_args(&a("-b x.net -j 2")),
        );
        assert_eq!(format!("{p:?}"), format!("{q:?}"));
        for (cmd, topic) in [
            ("help run", "run"),
            ("help -b", "run"),
            ("run --help", "run"),
            ("-b x.net --help", "run"),
            ("x.net --help", "run"),
            ("help batch", "batch"),
            ("help worker", "worker"),
            ("id --help", "id"),
            ("ir --help", "ir"),
            ("help emi", "emi"),
            ("help analyze power", "analyze power"),
            ("completions --help", "completions"),
        ] {
            match parse_args(&a(cmd)) {
                Ok(Cmd::Help(Some(h))) => assert_eq!(h.name, topic, "{cmd}"),
                x => panic!("{cmd}: {x:?}"),
            }
        }
        assert!(matches!(parse_args(&a("help")), Ok(Cmd::Help(None))));
        assert!(matches!(parse_args(&[]), Ok(Cmd::Help(None))));
        assert_eq!(real_main(&[]), 0);
        assert!(matches!(
            parse_args(&a("completions zsh")),
            Ok(Cmd::Completions(_))
        ));
        for bad in ["completions fish", "completions", "help nosuch", "help emj"] {
            assert_eq!(real_main(&a(bad)), 2, "{bad}");
        }
        let msg = |cmd: &str| match parse_args(&a(cmd)) {
            Err(JobError::Usage(m)) => m,
            x => panic!("{cmd}: {x:?}"),
        };
        assert_eq!(
            msg("-b x.net --jbos 2"),
            "unknown option '--jbos'\n  hint: did you mean '--jobs'?"
        );
        assert_eq!(msg("-b x.net --wat"), "unknown option '--wat'");
        assert_eq!(msg("-b"), "no deck given");
        assert!(msg("worker --cahce d").contains("did you mean '--cache'?"));
        assert!(msg("help emj").contains("did you mean 'emi'?"));
        assert_eq!(help_topic(&a("worker --x")), "worker");
        assert_eq!(help_topic(&a("-b x.net --x")), "");
        assert_eq!(mistyped_command(&a("emj x.raw")), Some("emi"));
        assert_eq!(mistyped_command(&a("rc.net")), None);
        assert_eq!(mistyped_command(&a("ir x.net")), None);
        assert!(matches!(parse_args(&a("ir x.net")), Ok(Cmd::Ir(..))));
        // every flag the run help lists parses (with a value where it takes one)
        for o in usage::RUN.all_opts().chain(usage::BATCH.all_opts()) {
            if !o.flags.starts_with('-') {
                continue;
            }
            for f in o.names() {
                let v = match f {
                    "--mode" => "check",
                    "--spec" => "FSSPEC-2",
                    "--notices" => "summary",
                    "--dialect" => "pspice",
                    "--remote-raw" => "drop",
                    "--option" => "a=1",
                    "-j" | "--jobs" | "--jobs-mem" | "--rows-mem" => "2",
                    "--hosts" => "local",
                    _ => "v",
                };
                let mut args = a("-b x.net");
                args.push(f.to_string());
                if !o.value.is_empty() {
                    args.push(v.to_string());
                }
                if let Err(JobError::Usage(m)) = parse_args(&args) {
                    assert!(!m.contains("unknown option"), "{f}: {m}");
                }
            }
        }
        for o in usage::WORKER.all_opts() {
            for f in o.names() {
                let v = if o.value.is_empty() { "" } else { " 1" };
                if let Err(JobError::Usage(m)) = parse_args(&a(&format!("worker {f}{v}"))) {
                    assert!(!m.contains("unknown option"), "{f}: {m}");
                }
            }
        }
    }

    /// G0 worker flags: `--listen` and its auth flags, `--cache-max`, and the errors.
    #[test]
    fn g0_worker_flags() {
        let fp = format!("sha256:{}", "AB".repeat(32));
        let Ok(Cmd::Listen(c)) = parse_args(&a(&format!(
            "worker --listen 47800 --allow {fp} --cache-max 0.5 --jobs 2 --cache /tmp/c"
        ))) else {
            panic!("worker --listen");
        };
        assert_eq!(c.addr, "127.0.0.1:47800");
        let allow = vec![format!("sha256:{}", "ab".repeat(32))];
        assert_eq!(
            c.auth,
            fs_cli::tcp::ListenAuth::Pinned {
                allow,
                authorized: None
            }
        );
        assert_eq!(c.worker.cache_max, 1 << 29);
        assert_eq!(c.worker.cache, PathBuf::from("/tmp/c"));
        let Ok(Cmd::Listen(c)) = parse_args(&a("worker --listen [::1]:5 --authorized f")) else {
            panic!("--authorized");
        };
        assert_eq!(c.addr, "[::1]:5");
        assert!(matches!(
            c.auth,
            fs_cli::tcp::ListenAuth::Pinned {
                authorized: Some(_),
                ..
            }
        ));
        let Ok(Cmd::Worker(w)) = parse_args(&a("worker")) else {
            panic!("stdio worker");
        };
        assert_eq!(w.cache_max, fs_cli::remote::DEFAULT_CACHE_MAX);
        for bad in [
            "worker --no-auth",
            "worker --allow x",
            &format!("worker --allow {fp}"),
            "worker --authorized f",
            &format!("worker --listen 47800 --no-auth --allow {fp}"),
            "worker --listen 47800 --no-auth --authorized f",
            "worker --listen",
            "worker --listen nohost.invalid:",
            "worker --listen 1.2.3.4:x",
            "worker --cache-max -1",
            "worker --cache-max lots",
            "id extra",
        ] {
            assert_eq!(real_main(&a(bad)), 2, "{bad}");
        }
    }

    /// `worker --help` / `-h` print the worker's help and exit 0.
    #[test]
    fn worker_help() {
        for h in ["worker --help", "worker -h", "worker --cache x --help"] {
            assert!(
                matches!(parse_args(&a(h)), Ok(Cmd::Help(Some(w))) if w.name == "worker"),
                "{h}"
            );
            assert_eq!(real_main(&a(h)), 0, "{h}");
        }
    }

    /// A relative `--cache` is made absolute at worker start.
    #[test]
    fn worker_cache_is_absolute() {
        for cmd in ["worker --cache rel/c", "worker --listen 47800 --cache c"] {
            let cache = match parse_args(&a(cmd)) {
                Ok(Cmd::Worker(w)) => w.cache,
                Ok(Cmd::Listen(l)) => l.worker.cache,
                _ => panic!("{cmd}"),
            };
            assert!(cache.is_absolute(), "{cmd}: {}", cache.display());
            assert!(cache.starts_with(std::env::current_dir().unwrap()), "{cmd}");
        }
    }

    /// G0: `--no-auth` on a public address (0.0.0.0 counts as public, Q-D) reaches NET's
    /// guard in `tcp::listen`: a usage error, nothing bound, no override.
    #[test]
    fn g0_no_auth_public_is_refused() {
        for addr in ["0.0.0.0:47800", "8.8.8.8:47800", "[::]:47800"] {
            let cmd = format!("worker --listen {addr} --no-auth --cache-max 0");
            let Ok(Cmd::Listen(c)) = parse_args(&a(&cmd)) else {
                panic!("{cmd}");
            };
            assert_eq!(c.auth, fs_cli::tcp::ListenAuth::NoAuth);
            assert_eq!(real_main(&a(&cmd)), 2, "{cmd}");
        }
        assert_eq!(listen_exit_code(&std::io::Error::other("x")), 4);
    }
}
