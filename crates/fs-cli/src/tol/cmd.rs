//! `fastspice tol NAME.toml`: the command line of the tolerance study.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use crate::dist::HostSpec;
use crate::job::Opts;
use crate::steppool;
use crate::study::hosts::{self, Hosts};
use crate::study::{RUN_WORKER_FLAG, StudyOptions, swap_args};
use crate::study_file::{StudyFile, exit};
use crate::study_journal as journal;
use crate::tol::run::{self, Failure, Only, Options};
use crate::tol::{Config, report};

pub static HELP: Help = Help {
    name: "tol",
    summary: "Tolerance study: error budget, yield and worst case of a deck",
    usage: &["tol NAME.toml [OPTIONS] [ENGINE OPTIONS]"],
    about: "Runs a deck many times with its parts moved inside their tolerances and says which \
            part matters, how many boards will be good and how bad it can get. The deck stays \
            as it is; the study file names it, the tolerances and the limits:\n\n\
            \x20 deck = \"filter.cir\"\n\n\
            \x20 [tolerance]\n  \"R*\" = \"1%\"\n  \"C*\" = \"10%\"\n\n\
            \x20 [goal]\n  gain = { min = 9.5, max = 10.5 }\n\n\
            A goal is a .meas of the deck. Further tables: [condition] (temperatures, supplies), \
            [group] (matched parts), [yield] (share of good boards needed), [alternative] (other \
            parts on the same boards); the user guide has them all (5.11). Every run is written to NAME.runs.jsonl; after an \
            interruption the same command goes on from there. The options of 'fastspice run' \
            for libraries, dialect, --mode, --option and --jobs are accepted too.",
    positionals: &[Pos {
        name: "study",
        comp: Comp::Glob("*.toml"),
        rest: false,
    }],
    sections: &[
        Section {
            title: "Study",
            opts: &[
                opt(
                    "--only",
                    "PART",
                    Comp::Values(&["budget", "worst", "mc"]),
                    "One part of the study: the error budget, the worst case (with the budget it \
                     starts from), or the random boards. Default: all three.",
                ),
                opt(
                    "--runs",
                    "N",
                    Comp::Free,
                    "Random boards. Default: the file's, else 1000.",
                ),
                opt(
                    "--seed",
                    "N",
                    Comp::Free,
                    "Seed of the boards. Default: the file's, else 1.",
                ),
                opt(
                    "--freeze",
                    "N",
                    Comp::Free,
                    "Also run up to 300 of the boards again with one part exact, for the N parts \
                     with the largest effect: what a better part would gain. Default: 0.",
                ),
                opt(
                    "--starts",
                    "N",
                    Comp::Free,
                    "Starting points of the worst-case search. 1 is quick and sure only while \
                     every part always pulls the same way. Default: 8.",
                ),
            ],
        },
        Section {
            title: "Journal",
            opts: &[
                flag(
                    "--restart",
                    "Start over although NAME.runs.jsonl holds runs.",
                ),
                opt(
                    "--run",
                    "K",
                    Comp::Free,
                    "Repeat run K of the journal as a normal run: writes NAME.runK.raw and .log.",
                ),
                opt(
                    "--print",
                    "K",
                    Comp::Free,
                    "Print the values and results of run K.",
                ),
                opt(
                    "--deck",
                    "K",
                    Comp::Free,
                    "Write run K as a deck for LTspice, NAME.runK.cir next to the deck, with its \
                     values typed in.",
                ),
            ],
        },
        Section {
            title: "Several machines",
            opts: hosts::OPTS,
        },
        Section {
            title: "Output",
            opts: &[
                flag("--json", "Print the report as JSON."),
                flag("-h, --help", "Show this help."),
            ],
        },
    ],
    examples: &[
        ("tol filter.toml", "the whole study"),
        (
            "tol filter.toml --only budget",
            "which part matters: a few runs",
        ),
        ("tol filter.toml --run 517", "the waveforms of run 517"),
    ],
    exit_codes: &[
        (
            "0",
            "finished; the required yield is shown, or every run meets every goal",
        ),
        ("1", "the circuit gives no result with its nominal values"),
        ("2", "usage error, or an error in the study file"),
        ("3", "unsupported construct or invalid deck"),
        ("4", "I/O error"),
        ("7", "finished, and a limit or the required yield is missed"),
        (
            "70",
            "internal error, or a repeated run differs from the journal",
        ),
    ],
    hidden: false,
    extends: None,
};

/// The engine side of the command line, read by the parser of `fastspice run`.
pub struct Engine {
    pub opts: Opts,
    pub jobs: usize,
    /// Memory for the runs together, bytes.
    pub mem: u64,
    /// The options as given, for the worker processes.
    pub pass: Vec<String>,
    /// `--hosts` and `--ssh-cmd`.
    pub hosts: Vec<HostSpec>,
    pub ssh: Vec<String>,
}

/// Reads the options a study does not know, for its deck.
pub type EngineParser<'a> = &'a dyn Fn(&[String], &Path) -> Result<Engine, Failure>;

#[derive(Debug, Default)]
struct Args {
    file: PathBuf,
    o: Options,
    json: bool,
    run: Option<u64>,
    print: Option<u64>,
    deck: Option<u64>,
    /// What this command does not know.
    engine: Vec<String>,
}

fn parse(args: &[String]) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut file = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut number = |least: u64| {
            let v = it.next().ok_or_else(|| format!("{s} needs a value"))?;
            (v.parse::<u64>().ok().filter(|n| *n >= least))
                .ok_or_else(|| format!("{s} {v}: need a whole number from {least} on"))
        };
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--runs" => a.o.runs = Some(number(2)?),
            "--seed" => a.o.seed = Some(number(0)?),
            "--freeze" => a.o.freeze = number(0)? as usize,
            "--starts" => a.o.starts = number(1)? as usize,
            "--run" => a.run = Some(number(0)?),
            "--print" => a.print = Some(number(0)?),
            "--deck" => a.deck = Some(number(0)?),
            "--restart" => a.o.restart = true,
            "--json" => a.json = true,
            "--only" => {
                let v = it.next().map_or("", String::as_str);
                a.o.only = match Only::NAMES.iter().find(|n| n.0 == v) {
                    Some(n) => Some(n.1),
                    None => return Err(format!("--only {v}: need budget, worst or mc")),
                };
            }
            s if file.is_none() && !s.starts_with('-') && is_study(s) => file = Some(s.into()),
            s => a.engine.push(s.into()),
        }
    }
    a.file = file.ok_or("give the study file NAME.toml")?;
    if [a.run, a.print, a.deck].iter().flatten().count() > 1 {
        return Err("give one of --run, --print and --deck".into());
    }
    if a.o.freeze > 0 && a.o.only.is_some() {
        return Err("--freeze needs the error budget and the boards: leave --only out".into());
    }
    Ok(Some(a))
}

/// The value of an engine option is no `.toml` file.
fn is_study(s: &str) -> bool {
    Path::new(s)
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("toml"))
}

/// The command. `engine` reads the options this command does not know, for the given deck.
/// `exe`: the program to start as a worker process; `None`: runs on threads.
pub fn main(
    args: &[String],
    engine: EngineParser<'_>,
    exe: Option<PathBuf>,
    out: &mut String,
    err: &mut String,
) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err(m) => {
            err.push_str(&crate::cli::usage_error("tol", &m));
            return exit::USAGE;
        }
    };
    match work(a, engine, exe, out) {
        Ok(code) => code,
        Err(f) => {
            let _ = writeln!(err, "fastspice tol: {}", f.message);
            f.code
        }
    }
}

fn work(
    mut a: Args,
    engine: EngineParser<'_>,
    exe: Option<PathBuf>,
    out: &mut String,
) -> Result<i32, Failure> {
    let file = read(&a.file)?;
    let bytes = std::fs::read(&a.file)
        .map_err(|e| Failure::new(exit::IO, format!("{}: {e}", a.file.display())))?;
    let deck = file.deck_path();
    let e = engine(&a.engine, &deck)?;
    let mut so = StudyOptions::new(e.opts);
    so.jobs = e.jobs.max(1);
    so.mem = Some(e.mem);
    let path = journal::path_for(&a.file);
    if let Some(k) = a.run.or(a.print).or(a.deck) {
        let c = Config::read(&file)?;
        let head = run::header(&file, &bytes, &c, &so, &a.o)?;
        let runs = journal::read_for(&path, &head)?;
        let n = runs.len();
        let old = (usize::try_from(k).ok())
            .and_then(|k| runs.into_iter().nth(k))
            .ok_or_else(|| {
                let m = format!("there is no run {k}: {} has {n} (from 0)", path.display());
                Failure::new(exit::USAGE, m)
            })?;
        if a.deck.is_some() {
            let stem = a.file.file_stem().unwrap_or_default().to_string_lossy();
            let p = run::write_deck(&file, &c, so, &old, &stem)?;
            let _ = writeln!(
                out,
                "written: {} (checked: it gives the results of run {})",
                p.display(),
                old.run
            );
            return Ok(exit::MET);
        }
        return match a.run {
            Some(_) => {
                let raw = a.file.with_extension(format!("run{}.raw", old.run));
                let new = run::repeat(&file, &c, so, &old, &raw)?;
                print(&new, out);
                if raw.exists() {
                    let log = raw.with_extension("log");
                    let _ = writeln!(out, "written: {} and {}", raw.display(), log.display());
                }
                Ok(exit::MET)
            }
            None => {
                print(&old, out);
                Ok(exit::MET)
            }
        };
    }
    a.o.journal = Some(path);
    if !e.hosts.is_empty() {
        let h = Hosts::open(e.hosts, e.ssh, exe.clone(), e.pass.clone());
        so.hosts = Some(h.map_err(|m| Failure::new(exit::USAGE, m))?);
    }
    let alone = so.hosts.is_none() && e.jobs > 1;
    let workers = |swaps: &fs_front::Swaps| {
        exe.clone().filter(|_| alone).map(|exe| {
            Box::new(steppool::Local {
                exe,
                args: [e.pass.clone(), swap_args(swaps)].concat(),
                flag: RUN_WORKER_FLAG,
                deck: deck.clone(),
            }) as Box<dyn steppool::Transport + Send>
        })
    };
    let r = run::run(&file, &bytes, so, Some(&workers), &a.o, None)?;
    if a.json {
        let _ = writeln!(out, "{}", r.json());
    } else {
        out.push_str(&r.text());
    }
    Ok(r.exit_code())
}

#[cfg(not(target_family = "wasm"))]
fn read(path: &Path) -> Result<StudyFile, Failure> {
    StudyFile::read(path).map_err(|e| Failure::new(e.exit_code(), e))
}

#[cfg(target_family = "wasm")]
fn read(_: &Path) -> Result<StudyFile, Failure> {
    Err(Failure::new(
        exit::USAGE,
        "study files are not available in the browser build",
    ))
}

pub(crate) fn print(e: &journal::Entry, out: &mut String) {
    let of = |what: &str, v: Option<u64>| v.map_or(String::new(), |v| format!(", {what} {v}"));
    let _ = writeln!(
        out,
        "run {} ({}{}{}{}): {}{}{}",
        e.run,
        e.kind,
        (e.alternative.as_ref()).map_or(String::new(), |a| format!(", {a}")),
        of("board", e.board),
        of("condition", e.condition),
        e.status,
        if e.reason.is_empty() { "" } else { ": " },
        e.reason
    );
    for (n, v) in &e.set {
        let _ = writeln!(out, "  {n} = {}", report::exact(*v));
    }
    for p in &e.points {
        let step: Vec<String> = p.step.iter().map(|(n, v)| format!("{n}={v}")).collect();
        if !step.is_empty() {
            let _ = writeln!(out, " .step {}", step.join(" "));
        }
        for (n, v) in &p.values {
            let v = match v {
                Ok(fs_out::meas::eval::Num::R(x)) => report::short(*x),
                Ok(fs_out::meas::eval::Num::C(z)) => {
                    format!("{} + j {}", report::short(z.re), report::short(z.im))
                }
                Err(m) => format!("no value: {m}"),
            };
            let _ = writeln!(out, "  {n}: {v}");
        }
    }
    for n in &e.notices {
        let _ = writeln!(out, "  NOTICE: {n}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn options() {
        let p = parse(&a(
            "x.toml --only mc --runs 20 --seed 3 --starts 2 --restart --json --lib d -j 4",
        ))
        .unwrap()
        .unwrap();
        assert_eq!(p.file, Path::new("x.toml"));
        assert_eq!(
            (p.o.only, p.o.runs, p.o.seed),
            (Some(Only::Boards), Some(20), Some(3))
        );
        assert!(p.o.starts == 2 && p.o.restart && p.json);
        assert_eq!(p.engine, a("--lib d -j 4"));
        assert!(parse(&a("--help")).unwrap().is_none());
        for bad in [
            "",
            "x.cir",
            "x.toml --only all",
            "x.toml --runs",
            "x.toml --runs 1",
            "x.toml --starts 0",
            "x.toml --run 1 --print 1",
            "x.toml --deck 1 --print 1",
            "x.toml --only mc --freeze 2",
        ] {
            assert!(parse(&a(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_listed_flag_is_accepted() {
        for f in HELP.flags() {
            let v = match f {
                "-h" | "--help" | "--json" | "--restart" => "",
                "--only" => " mc",
                _ => " 3",
            };
            let p = parse(&a(&format!("x.toml {f}{v}"))).unwrap();
            // those of the machines are read with the options of the deck
            let engine = match hosts::OPTS.iter().any(|o| o.flags == f) {
                true => vec![f.to_string(), "3".into()],
                false => vec![],
            };
            assert!(p.is_none_or(|p| p.engine == engine), "{f}");
        }
    }
}
