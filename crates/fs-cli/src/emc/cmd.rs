//! `fastspice emc PLAN.toml`: the command line of the EMC test plan.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use super::boards::{self, Boards};
use super::explain::{self, Ask};
use super::filter;
use super::finer;
use super::fit::{self, Fitted, Ready};
use super::html::{self, Curve};
use super::ideal;
use super::measured::{self, Lab, Measured};
use super::plan::Plan;
use super::report::{INCOMPLETE, Report, TestReport, Word, eng};
use super::run::{self, Done, Prepared, Run, Unit};
use super::spectrum::Spectrum;
use super::tests::{self, OwnReader, Reader};
use super::tone::Way;
use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use crate::job;
use crate::study::StudyOptions;
use crate::study::many;
use crate::study_file::{Data, Entry, Node, Table, exit, from_json};
use crate::study_journal as journal;
use crate::tol::cmd::EngineParser;
use crate::tol::run::Failure;

pub static HELP: Help = Help {
    name: "emc",
    summary: "EMC test plan: which tests a board passes, and by how much",
    usage: &[
        "emc PLAN.toml [OPTIONS] [ENGINE OPTIONS]",
        "emc DECK --test TYPE --port \"NODE,RETURN\" [OPTIONS]",
    ],
    about: "Puts EMC test networks at the ports of a board, runs every test at every level and \
            says what passes. The deck stays as it is: the board with its supply and loads. The \
            plan names it, its ports, the tests and what must not happen:\n\n\
            \x20 deck = \"board.cir\"\n\n\
            \x20 [board]\n  plane = { C = \"20p\" }\n\n\
            \x20 [port.dcin]\n  wires = [\"vin\"]\n  outside = [\"V1\"]\n\n\
            \x20 [pass.reset]\n  signal = \"V(nrst)\"\n  min = 2.4\n\n\
            \x20 [test.burst]\n  ports = [\"dcin\"]\n  levels = [500, 1000, 2000]\n\n\
            find = \"lowest\" in a test searches the lowest failing level, [variant.NAME] runs \
            everything again with a change; the user guide has all keys (5.12). A result holds \
            for the circuit as modelled: coupling that is not in the deck is not in the result. \
            The plan can also be a JSON file with the same names. \
            Every run is written to PLAN.runs.jsonl; after an interruption the same command goes \
            on from there. The options of 'fastspice run' for libraries, dialect, --mode, --option \
            and --jobs are accepted too.",
    positionals: &[Pos {
        name: "plan",
        comp: Comp::Glob("*.toml"),
        rest: false,
    }],
    sections: &[
        Section {
            title: "Plan",
            opts: &[
                opt(
                    "--only",
                    "TESTS",
                    Comp::Free,
                    "Only these tests, by name or type, separated by commas.",
                ),
                opt("--port", "NAME", Comp::Free, "Only the tests at this port."),
                opt(
                    "--measured",
                    "FILE",
                    Comp::File,
                    "A table or trace of the laboratory (frequency, level) to put beside the \
                     spectrum of the emission test.",
                ),
                flag(
                    "--list",
                    "Print every run of the plan and stop: nothing is simulated.",
                ),
                flag(
                    "--tune",
                    "For the next step of tuning: only what decides, without [variant], in the order \
                     of the margins of the last test. Ends at the first FAIL; PASS is that of the \
                     whole test.",
                ),
                flag("--tests", "List the kinds of tests and stop."),
            ],
        },
        Section {
            title: "One test without a plan",
            opts: &[
                opt(
                    "--test",
                    "TYPE",
                    Comp::Free,
                    "The kind of test (see --tests).",
                ),
                opt(
                    "--outside",
                    "PARTS",
                    Comp::Free,
                    "The parts at the port that are not on the board, separated by commas.",
                ),
                opt(
                    "--level",
                    "V",
                    Comp::Free,
                    "The level or levels, separated by commas.",
                ),
                opt(
                    "--pass",
                    "COND",
                    Comp::Free,
                    "What has to hold, as \"V(out) > 4.5\". Repeatable.",
                )
                .multi(),
                opt(
                    "--plane",
                    "C",
                    Comp::Free,
                    "Capacitance between the board and the ground plane, or 'direct'.",
                ),
                opt(
                    "--settle",
                    "T",
                    Comp::Free,
                    "Time before the disturbance. Default: the stop time of the deck's .tran.",
                ),
            ],
        },
        Section {
            title: "Journal",
            opts: &[
                flag(
                    "--restart",
                    "Start over although PLAN.runs.jsonl holds runs.",
                ),
                opt(
                    "--run",
                    "K",
                    Comp::Free,
                    "Repeat run K as a normal run: writes PLAN.runK.raw and .log.",
                ),
                opt(
                    "--deck",
                    "K",
                    Comp::Free,
                    "Write run K as a deck with the test network in it, PLAN.runK.cir next to the \
                     deck.",
                ),
            ],
        },
        Section {
            title: "Where an emission peak comes from, why an immunity test fails",
            opts: &[
                opt(
                    "--explain",
                    "PORT[@FREQ|@LEVEL]",
                    Comp::Free,
                    "The sources of a conducted-emission reading, their ways to the receiver and what \
                     the parts change; without FREQ the reading with the smallest margin. For an \
                     immunity test that fails: which part reacts first, and the way to it.",
                ),
                opt(
                    "--parts",
                    "LIST",
                    Comp::Free,
                    "With --explain: run the test again with each of these parts 10 % larger \
                     (immunity: twice the value), or 'none'. Default: up to 12 (6) parts on the ways.",
                ),
            ],
        },
        Section {
            title: "An EMI filter for a port",
            opts: &[opt(
                "--filter",
                "PORT",
                Comp::Free,
                "Work out one filter for the conducted emission of this port, write the deck and the \
                 plan with it (PLAN.filter.cir, PLAN.filter.toml) and run the test again.",
            )],
        },
        Section {
            title: "Tolerances of the parts",
            opts: &[
                opt(
                    "--boards",
                    "N",
                    Comp::Free,
                    "Test N boards with the tolerances of the plan ([tolerance], [group] as for tol): \
                     which share passes, the worst margin found, and which parts go with it. 50 are \
                     a good number. Goes on from PLAN.boards.jsonl.",
                ),
                opt("--seed", "S", Comp::Free, "Other boards. Default: 1."),
                opt(
                    "--board",
                    "K",
                    Comp::Free,
                    "The normal test of board K, with all its options (--html, --run, --deck).",
                ),
            ],
        },
        Section {
            title: "Parts that are too ideal",
            opts: &[flag(
                "--check-parts",
                "Which capacitors, coils and nodes without parasitics make a conducted-emission \
                 result too good: each with a typical value, run again.",
            )],
        },
        Section {
            title: "Output",
            opts: &[
                flag("--json", "Print the report as JSON."),
                opt(
                    "--html",
                    "FILE",
                    Comp::File,
                    "Also write the report as one HTML page with the waveforms of the worst cases.",
                ),
                flag("-h, --help", "Show this help."),
            ],
        },
    ],
    examples: &[
        ("emc board.toml", "the whole plan"),
        (
            "emc board.toml --only burst --html burst.html",
            "one test, with a page to look at",
        ),
        ("emc board.toml --deck 7", "run 7 as a deck, for LTspice"),
        (
            "emc board.toml --only supply --measured scan.csv",
            "a measurement beside the simulated spectrum",
        ),
        (
            "emc board.toml --explain dcin@1.2meg",
            "which part makes the peak at 1.2 MHz",
        ),
    ],
    exit_codes: &[
        ("0", "every test with a verdict passed"),
        ("1", "the board breaks a criterion without a disturbance"),
        ("2", "usage error, or an error in the plan"),
        ("3", "unsupported construct or invalid deck"),
        ("4", "I/O error"),
        ("7", "a test failed"),
        (
            "8",
            "nothing failed, but a test is incomplete, not available, or there is no verdict",
        ),
        (
            "70",
            "internal error, or a repeated run differs from the journal",
        ),
    ],
    hidden: false,
    extends: None,
};

#[derive(Debug, Default)]
struct Args {
    file: PathBuf,
    only: Vec<String>,
    port: Option<String>,
    measured: Option<PathBuf>,
    list: bool,
    tune: bool,
    tests: bool,
    test: Option<String>,
    outside: Option<String>,
    level: Option<String>,
    pass: Vec<String>,
    plane: Option<String>,
    settle: Option<String>,
    restart: bool,
    run: Option<u64>,
    deck: Option<u64>,
    explain: Option<Ask>,
    filter: Option<String>,
    check_parts: bool,
    boards: Option<u64>,
    board: Option<u64>,
    seed: Option<u64>,
    json: bool,
    html: Option<PathBuf>,
    engine: Vec<String>,
}

fn ends(s: &str, ext: &str) -> bool {
    let e = Path::new(s).extension();
    e.is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

fn parse(args: &[String]) -> Result<Option<Args>, String> {
    let mut a = Args::default();
    let mut file: Option<&String> = None;
    let (mut explain, mut parts) = (None, None);
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut value = || (it.next().cloned()).ok_or_else(|| format!("{s} needs a value"));
        match s.as_str() {
            "-h" | "--help" => return Ok(None),
            "--only" => a.only.extend(commas(&value()?)),
            "--port" => a.port = Some(value()?),
            "--measured" => a.measured = Some(value()?.into()),
            "--list" => a.list = true,
            "--tune" => a.tune = true,
            "--tests" => a.tests = true,
            "--test" => a.test = Some(value()?),
            "--outside" => a.outside = Some(value()?),
            "--level" => a.level = Some(value()?),
            "--pass" => a.pass.push(value()?),
            "--plane" => a.plane = Some(value()?),
            "--settle" => a.settle = Some(value()?),
            "--restart" => a.restart = true,
            "--json" => a.json = true,
            "--html" => a.html = Some(value()?.into()),
            "--explain" => explain = Some(value()?),
            "--parts" => parts = Some(value()?),
            "--filter" => a.filter = Some(value()?),
            "--check-parts" => a.check_parts = true,
            "--run" | "--deck" | "--boards" | "--board" | "--seed" => {
                let v = value()?;
                let n = v.parse().map_err(|_| format!("{s} {v}: need a number"))?;
                *match s.as_str() {
                    "--run" => &mut a.run,
                    "--deck" => &mut a.deck,
                    "--boards" => &mut a.boards,
                    "--board" => &mut a.board,
                    _ => &mut a.seed,
                } = Some(n);
            }
            // a plan, or with --test a deck: the value of an engine option is neither
            s if !s.starts_with('-')
                && file.is_none()
                && (ends(s, "toml") || ends(s, "json") || args.iter().any(|a| a == "--test"))
                && Path::new(s).extension().is_some() =>
            {
                file = args.iter().find(|x| *x == s);
            }
            s => a.engine.push(s.into()),
        }
    }
    if a.tests {
        return Ok(Some(a));
    }
    let none = || {
        let deck = |s: &&String| {
            ["cir", "net", "asc", "sp", "ckt"]
                .iter()
                .any(|e| ends(s, e))
        };
        match args.iter().find(deck) {
            Some(d) => format!(
                "{d} is a deck, not a plan: write a plan PLAN.toml with deck = \"{d}\" and give \
                 that, or run one test of the deck: emc {d} --test TYPE --port \"NODE,RETURN\" (all \
                 options, --json too, go with both)"
            ),
            None => "give the plan PLAN.toml, or a deck with --test".into(),
        }
    };
    a.file = file.ok_or_else(none)?.into();
    if parts.is_some() && explain.is_none() {
        return Err("--parts belongs to --explain".into());
    }
    let choice = parts.map(|l| match l.trim() {
        "none" => Vec::new(),
        l => commas(l),
    });
    a.explain = explain.map(|e| Ask::parse(&e, choice)).transpose()?;
    if a.explain.is_some() && (a.list || a.run.is_some() || a.deck.is_some()) {
        return Err("--explain does not go with --list, --run or --deck".into());
    }
    let other = a.list || a.run.is_some() || a.deck.is_some() || a.explain.is_some();
    if a.filter.is_some() && (other || a.test.is_some()) {
        return Err("--filter does not go with --list, --run, --deck, --explain or --test".into());
    }
    if a.check_parts
        && (a.filter.is_some()
            || a.explain.is_some()
            || a.list
            || a.run.is_some()
            || a.deck.is_some())
    {
        return Err(
            "--check-parts does not go with --filter, --explain, --list, --run or --deck".into(),
        );
    }
    if a.measured.is_some()
        && (a.filter.is_some()
            || a.check_parts
            || a.explain.is_some()
            || a.list
            || a.run.or(a.deck).is_some())
    {
        return Err(
            "--measured does not go with --filter, --check-parts, --explain, --list, --run or \
             --deck"
                .into(),
        );
    }
    let more = a.explain.is_some() || a.filter.is_some() || a.check_parts || a.measured.is_some();
    if a.tune && (more || a.list || a.restart || a.test.is_some()) {
        return Err(
            "--tune does not go with --explain, --filter, --check-parts, --measured, --list, --restart \
             or --test"
                .into(),
        );
    }
    if a.boards.is_some() && (more || other || a.tune || a.board.is_some() || a.html.is_some()) {
        return Err(
            "--boards goes with --only, --port, --seed, --restart and --json; --board K gives the report \
             of one board"
                .into(),
        );
    }
    let some = a.boards.or(a.board).is_some();
    if a.boards == Some(0) || a.seed.is_some() && !some || some && (a.test.is_some() || a.tune) {
        return Err(
            "--boards needs a number from 1 on; --seed belongs to --boards or --board, and these do not go \
             with --test or --tune"
                .into(),
        );
    }
    if a.run.is_some() && a.deck.is_some() {
        return Err("give --run or --deck".into());
    }
    let single = [&a.outside, &a.level, &a.plane, &a.settle];
    if a.test.is_none() && (single.iter().any(|v| v.is_some()) || !a.pass.is_empty()) {
        return Err(
            "--outside, --level, --pass, --plane and --settle belong to --test; a plan has them \
             inside"
                .into(),
        );
    }
    Ok(Some(a))
}

fn commas(s: &str) -> Vec<String> {
    (s.split(',').map(str::trim))
        .filter(|s| !s.is_empty())
        .map(String::from)
        .collect()
}

/// The plan of one test, from the command line.
fn single(a: &Args, kind: &str) -> Result<Table, String> {
    let node = |data| Node { line: 0, data };
    let entry = |key: &str, data| Entry {
        key: key.into(),
        line: 0,
        value: node(data),
    };
    let text = |s: &str| Data::Text(s.into());
    let list = |v: Vec<String>| Data::List(v.into_iter().map(|s| node(Data::Text(s))).collect());
    let table = |v: Vec<Entry>| Data::Table(Table(v));
    let name = a.file.file_name().unwrap_or_default().to_string_lossy();
    let mut all = vec![entry("deck", text(&name))];
    all.extend(a.settle.iter().map(|s| entry("settle", text(s))));
    if let Some(p) = &a.plane {
        let v = match p.as_str() {
            "direct" => text(p),
            c => table(vec![entry("C", text(c))]),
        };
        all.push(entry("board", table(vec![entry("plane", v)])));
    }
    let mut nodes = commas(a.port.as_deref().unwrap_or(""));
    // the last one is the return when there are several
    let ret = if nodes.len() > 1 { nodes.pop() } else { None };
    if nodes.is_empty() {
        return Err("--port \"NODE,RETURN\" is missing: the nodes of the port".into());
    }
    let mut port = vec![
        entry("wires", list(nodes)),
        entry("return", text(ret.as_deref().unwrap_or("0"))),
    ];
    port.extend(a.outside.iter().map(|o| entry("outside", list(commas(o)))));
    all.push(entry("port", table(vec![entry("port", table(port))])));
    let mut test = vec![entry("type", text(kind))];
    test.extend(a.level.iter().map(|l| entry("levels", list(commas(l)))));
    all.push(entry("test", table(vec![entry(kind, table(test))])));
    let mut pass = Vec::new();
    for p in &a.pass {
        let (key, (signal, limit)) = match (p.rsplit_once('>'), p.rsplit_once('<')) {
            (Some(s), None) => ("min", s),
            (None, Some(s)) => ("max", s),
            _ => return Err(format!("--pass {p}: write it as \"V(out) > 4.5\"")),
        };
        let limit = limit.trim_start_matches('=');
        pass.push(entry(
            p,
            table(vec![
                entry("signal", text(signal.trim())),
                entry(key, text(limit.trim())),
            ]),
        ));
    }
    if !pass.is_empty() {
        all.push(entry("pass", table(pass)));
    }
    Ok(Table(all))
}

/// The command. `engine` reads the options this command does not know, for the given deck.
pub fn main(args: &[String], engine: EngineParser<'_>, out: &mut String, err: &mut String) -> i32 {
    let a = match parse(args) {
        Ok(Some(a)) => a,
        Ok(None) => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            return 0;
        }
        Err(m) => {
            err.push_str(&crate::cli::usage_error("emc", &m));
            return exit::USAGE;
        }
    };
    match work(&a, engine, out) {
        Ok(code) => code,
        Err(f) => {
            let _ = writeln!(err, "fastspice emc: {}", f.message);
            f.code
        }
    }
}

/// The plan and the bytes that stand for it in the journal.
fn read(a: &Args) -> Result<(Plan, Vec<u8>), Failure> {
    let dir = a.file.parent().unwrap_or(Path::new(""));
    if let Some(kind) = &a.test {
        let t = single(a, kind).map_err(|m| Failure::new(exit::USAGE, m))?;
        return Ok((Plan::from_table(t, "", dir)?, Vec::new()));
    }
    let bytes = std::fs::read(&a.file)
        .map_err(|e| Failure::new(exit::IO, format!("{}: {e}", a.file.display())))?;
    let name = a.file.file_name().unwrap_or_default().to_string_lossy();
    Ok((plan_text(&bytes, &name, dir)?, measured::without(&bytes)))
}

fn plan_text(bytes: &[u8], name: &str, dir: &Path) -> Result<Plan, Failure> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| Failure::new(exit::USAGE, format!("{name}: it is not UTF-8 text")))?;
    if ends(name, "json") {
        return Ok(Plan::from_table(from_json(text, name)?, name, dir)?);
    }
    #[cfg(not(target_family = "wasm"))]
    return Ok(Plan::parse(text, name, dir)?);
    #[cfg(target_family = "wasm")]
    Err(Failure::new(
        exit::USAGE,
        "the browser build reads no TOML: give the plan as JSON with the same names",
    ))
}

fn work(a: &Args, engine: EngineParser<'_>, out: &mut String) -> Result<i32, Failure> {
    if a.tests {
        out.push_str(&kinds());
        return Ok(0);
    }
    let (mut plan, bytes) = read(a)?;
    plan.measured.extend(a.measured.iter().map(|f| Measured {
        name: f.file_name().unwrap_or_default().to_string_lossy().into(),
        file: f.clone(),
        ..Measured::default()
    }));
    let deck = plan.deck_path();
    let e = engine(&a.engine, &deck)?;
    let mut so = StudyOptions::new(e.opts);
    so.jobs = e.jobs.max(1);
    so.mem = Some(e.mem);
    let mut o = run::Options {
        only: a.only.clone(),
        port: a.port.clone(),
        journal: None,
        restart: a.restart,
        progress: true,
    };
    if a.test.is_some() {
        plan.name = plan.deck.clone();
        o.port = None;
    } else {
        // a step of tuning only reads the order from it
        o.journal = (!a.tune).then(|| journal::path_for(&a.file));
    }
    if a.boards.or(a.board).is_some() {
        let b = Boards::new(plan, &so, a.seed.unwrap_or(boards::SEED))?;
        let stem = a.file.file_stem().unwrap_or_default().to_string_lossy();
        let seed = a.seed.unwrap_or(boards::SEED);
        let Some(n) = a.boards else {
            let k = a.board.unwrap_or(0);
            // the plan file and these two give all values of the board
            let own = format!("{stem}.board{k}-seed{seed}.runs.jsonl");
            o.journal = Some(a.file.with_file_name(own));
            return normal(a, (b.plan(k), &bytes), so, o, out);
        };
        let j = a.file.with_file_name(format!("{stem}.boards.jsonl"));
        job::check_journal(&deck, &so.opts, &j)
            .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
        let p = Prepared::new(b.plan(0), &so, &o)?;
        let mut h = run::header(&p, &bytes, &so, &o)?;
        h.option("seed", seed);
        let j = journal::Journal::open(&j, &h, o.restart)?;
        (o.journal, o.progress) = (None, false);
        let r = b.run(n, &so, &o, Some(j))?;
        out.push_str(&if a.json { r.json() + "\n" } else { r.text() });
        return Ok(r.exit_code());
    }
    normal(a, (plan, &bytes), so, o, out)
}

/// The test of one board, or what else is asked about it.
fn normal(
    a: &Args,
    (plan, bytes): (Plan, &[u8]),
    so: StudyOptions,
    mut o: run::Options,
    out: &mut String,
) -> Result<i32, Failure> {
    let deck = plan.deck_path();
    if let Some(h) = &a.html {
        check_page(h, &deck, a.test.is_none().then_some(&*a.file), &so)?;
    }
    let lab = |m: &Measured| a.html.as_ref().is_some_and(|h| job::is_deck(h, &m.file));
    if plan.measured.iter().any(lab) {
        return Err(Failure::new(exit::USAGE, "--html: this is the measurement"));
    }
    if let Some(port) = &a.filter {
        o.port = Some(port.clone());
        o.journal = None;
        let p = Prepared::new(plan, &so, &o)?;
        let from = (&**port, &*a.file, bytes, a.html.is_some());
        let x = filter::filter(&p, &so, from, &mut |m| eprintln!("{m}"))?;
        if let Some(h) = &a.html {
            save(h, x.page())?;
        }
        match a.json {
            true => _ = writeln!(out, "{}", x.json()),
            false => out.push_str(&x.text()),
        }
        return Ok(x.exit_code());
    }
    if let Some(e) = &a.explain {
        // its runs are no runs of the plan: no journal
        o.port = Some(e.port.clone());
        o.journal = None;
        let p = Prepared::new(plan, &so, &o)?;
        let x = explain::explain(&p, &so, e, &mut |m| eprintln!("{m}"))?;
        if a.json {
            let _ = writeln!(out, "{}", x.json);
        } else {
            out.push_str(&x.text);
        }
        if let Some(h) = &a.html {
            save(h, x.page)?;
        }
        return Ok(x.code);
    }
    if a.check_parts {
        o.journal = None;
        let p = Prepared::new(plan, &so, &o)?;
        let x = ideal::check(&p, &so, &|m| eprintln!("{m}"))?;
        if a.json {
            let _ = writeln!(out, "{}", x.json());
        } else {
            out.push_str(&x.text());
        }
        if let Some(h) = &a.html {
            save(h, x.page())?;
        }
        return Ok(x.exit_code());
    }
    let p = Prepared::new(plan, &so, &o)?;
    if a.list {
        out.push_str(&list(&p));
        return Ok(0);
    }
    let head = match &o.journal {
        Some(j) => {
            job::check_journal(&deck, &so.opts, j)
                .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
            Some(run::header(&p, bytes, &so, &o)?)
        }
        None => None,
    };
    if let Some(k) = a.run.or(a.deck) {
        // the runs of the plan are known without a journal
        let there = o.journal.as_ref().filter(|j| j.exists());
        let old = match (there, &head) {
            (Some(j), Some(h)) => journal::read_for(j, h)?,
            _ => Vec::new(),
        };
        let r = run::find(&p, k, &old)?;
        let so = finer::limited(&p, &so, std::iter::once((k, &r)), &|first| {
            let is = |e: &&journal::Entry| run::find(&p, e.run, &old).is_ok_and(|x| x == *first);
            old.iter().rfind(is).cloned()
        });
        let stem = a.file.file_stem().unwrap_or_default().to_string_lossy();
        if a.run.is_some() {
            let raw = a.file.with_file_name(format!("{stem}.run{k}.raw"));
            let old = usize::try_from(k).ok().and_then(|k| old.get(k));
            let e = run::repeat(&p, &so, (k, &r), &raw, old)?;
            crate::tol::cmd::print(&e, out);
            let log = raw.with_extension("log");
            let _ = writeln!(out, "written: {} and {}", raw.display(), log.display());
            return Ok(0);
        }
        let path = deck.with_file_name(format!("{stem}.run{k}.cir"));
        write_deck(&p, &so, k, &r, &path)?;
        let _ = writeln!(out, "written: {}", path.display());
        return Ok(0);
    }
    // a file that cannot be read is said before the runs
    let (labs, ready) = match a.tune {
        // a step of tuning runs only what decides: no comparison and no fit
        true => (Vec::new(), None),
        false => {
            let l = measured::load(&p, !o.only.is_empty() || o.port.is_some())?;
            let ready = fit::ready(&p, &so, &l)?;
            (l, ready)
        }
    };
    let j = match (&o.journal, &head) {
        (Some(p), Some(h)) => Some(journal::Journal::open(p, h, o.restart)?),
        _ => None,
    };
    let done = if a.tune {
        let last = journal::read_any(&journal::path_for(&a.file), "emc");
        run::tuned(&p, &so, &last, None)?
    } else {
        run::run(&p, &so, j, None)?
    };
    let mut r = Report::new(&p, &done);
    for (i, l) in labs.iter().enumerate() {
        let fit = ready.as_ref().filter(|r| r.lab == i);
        measure((l, fit), (&p, &so), &done, &mut r)?;
    }
    if let Some(h) = &a.html {
        write_page(h, &p, &so, &done, &r)?;
    }
    if a.json {
        let _ = writeln!(out, "{}", r.json());
    } else {
        out.push_str(&r.text());
    }
    Ok(r.exit_code())
}

/// The HTML report must not go over the deck, its files or the plan.
pub fn check_page(
    to: &Path,
    deck: &Path,
    plan: Option<&Path>,
    so: &StudyOptions,
) -> Result<(), Failure> {
    let outs = [("HTML report".to_string(), to.to_path_buf())];
    job::check_paths(deck, &outs)
        .and_then(|()| job::check_inputs(&[deck], &so.opts, &outs))
        .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
    if plan.is_some_and(|p| job::is_deck(to, p)) {
        return Err(Failure::new(exit::USAGE, "--html: this is the plan itself"));
    }
    Ok(())
}

/// Writes the report as a page, with the curves of the worst cases.
pub fn write_page(
    to: &Path,
    p: &Prepared,
    so: &StudyOptions,
    done: &Done,
    r: &Report,
) -> Result<(), Failure> {
    let page = html::page(r, &curves(p, so, done, r)?, &spectra(p, so, done, r)?);
    save(to, page)
}

fn save(to: &Path, page: String) -> Result<(), Failure> {
    std::fs::write(to, page).map_err(|e| Failure::new(exit::IO, format!("{}: {e}", to.display())))
}

/// Writes run `k` as a deck.
pub fn write_deck(
    p: &Prepared,
    so: &StudyOptions,
    k: u64,
    r: &Run,
    path: &Path,
) -> Result<(), Failure> {
    let made = "made by fastspice emc --deck";
    save_deck(&p.plan.deck_path(), so, path, made, &|| {
        run::typed(p, so, k, r)
    })
}

/// Writes the deck `text` made from `deck` to `path`. A file that is there already goes only if it is
/// one of these: `made` is in its second line.
pub fn save_deck(
    deck: &Path,
    so: &StudyOptions,
    path: &Path,
    made: &str,
    text: &dyn Fn() -> Result<Vec<u8>, Failure>,
) -> Result<(), Failure> {
    let outs = [("deck".to_string(), path.to_path_buf())];
    job::check_paths(deck, &outs)
        .and_then(|()| job::check_inputs(&[deck], &so.opts, &outs))
        .map_err(|e| Failure::new(e.exit_code(), e.message()))?;
    let io = |e: std::io::Error| Failure::new(exit::IO, format!("{}: {e}", path.display()));
    if path.exists() {
        let there = std::fs::read(path).map_err(io)?;
        let (old, _) = fs_front::source::decode(&there);
        if !old.lines().nth(1).is_some_and(|l| l.contains(made)) {
            return Err(Failure::new(
                exit::USAGE,
                format!("{} is there already and is not {made}", path.display()),
            ));
        }
    }
    std::fs::write(path, text()?).map_err(io)
}

fn kinds() -> String {
    let mut o = String::from("Kinds of tests:\n");
    for t in tests::ALL {
        let i = t.info();
        let std = match i.standard {
            "" => String::new(),
            s => format!(" ({s})"),
        };
        let _ = writeln!(o, "  {:<20} {}{std}", i.name, i.summary);
        if !i.keys.is_empty() {
            let _ = writeln!(o, "  {:<20} own keys: {}", "", i.keys.join(", "));
        }
    }
    let _ = writeln!(
        o,
        "\nNot available yet (a plan may name them, they are NOT RUN):\n  {}",
        tests::PLANNED.join(", ")
    );
    let _ = writeln!(o, "\nPresets (preset = \"NAME\"):");
    for p in fs_emi::standards::product::ALL {
        let _ = writeln!(o, "  {:<20} {} ({})", p.name, p.summary, p.standard);
    }
    o
}

fn list(p: &Prepared) -> String {
    let mut o = String::new();
    for (k, r) in p.runs.iter().enumerate() {
        let u = &p.units[r.unit];
        let of = |v: usize| format!(" + {}", p.plan.variants[v].name);
        let level = match r.level {
            0.0 => "without disturbance".into(),
            l => eng(l, u.info.unit),
        };
        let at: Vec<String> = p
            .at(r)
            .into_iter()
            .map(|(k, v)| format!("{k} {v}"))
            .collect();
        let line = format!(
            "run {k}: {}{} at {}: {level}{}{}, {}",
            p.plan.tests[u.test].name,
            u.variant.map_or(String::new(), of),
            p.plan.ports[u.port].name,
            if at.is_empty() { "" } else { ", " },
            at.join(", "),
            match u.way {
                None => format!(".tran to {}", eng(u.made.stop, "s")),
                Some(Way::Steady) => {
                    format!(".tran ... steady, at most to {}", eng(u.made.stop, "s"))
                }
                Some(w) => w.name().into(),
            }
        );
        let _ = writeln!(o, "{line}");
    }
    for u in p.units.iter().filter(|u| u.of.is_none()) {
        if let (Some(Way::Steady), Some(f), Reader::Tone(t)) =
            (u.way, u.setup.freqs.last(), &u.setup.reader)
        {
            let why = match u.why.as_str() {
                "" => "as the plan asks".into(),
                w => format!("because {w}"),
            };
            let (most, least) = t.steps(*f, u.made.stop - u.made.starts[0]);
            let _ = writeln!(
                o,
                "{}: .tran ... steady {why}: a run at {} takes from {least} to about {} time steps",
                u.kind,
                eng(*f, "Hz"),
                eng(most, "")
            );
        }
    }
    for s in &p.skipped {
        let (t, x) = (&p.plan.tests[s.test], &p.plan.ports[s.port]);
        let _ = writeln!(o, "NOT RUN: {} at {}: {}", t.name, x.name, s.reason);
    }
    for l in &p.plan.left_out {
        let _ = writeln!(o, "LEFT OUT: {}", l.text());
    }
    for n in &p.notices {
        let _ = writeln!(o, "NOTICE: {n}");
    }
    let search = p.plan.tests.iter().filter(|t| t.search).count();
    if p.units.iter().any(Unit::is_finer) {
        o.push_str("A run whose peak is near its limit runs once more, finer.\n");
    }
    if p.units.iter().any(|u| u.of.is_some() && !u.is_finer()) {
        o.push_str(
            "The worst case of a tone runs once more in a second way, and a .hb that warns runs \
             again with more harmonics.\n",
        );
    }
    let _ = writeln!(
        o,
        "{} runs{}",
        p.runs.len(),
        match search {
            0 => String::new(),
            n => format!(", and those of the search in {n} tests"),
        }
    );
    o
}

/// The curves of the worst cases.
fn curves(p: &Prepared, so: &StudyOptions, d: &Done, r: &Report) -> Result<Vec<Curve>, Failure> {
    // (test, run, its number, criterion); the finer run where there is one
    let mut cases = Vec::new();
    for (i, t) in r.tests.iter().enumerate() {
        let Some(row) = t.worst.map(|w| &t.rows[w]) else {
            continue;
        };
        let Some(n) = row.run.filter(|_| row.word != Word::NotRun) else {
            continue;
        };
        let finer = row.finer.as_ref().filter(|f| f.why.is_empty());
        let n = finer.map_or(n, |f| f.run);
        let Some((run, _)) = d.results.runs.iter().find(|r| r.1.run == n) else {
            continue;
        };
        let u = &p.units[run.unit];
        if let (Reader::Pass, Some(pass)) = (
            &u.setup.reader,
            u.passes.iter().find(|x| x.name == row.criterion),
        ) {
            cases.push((i, run, n, pass));
        }
    }
    many::each(cases.len(), run::share(so, None), |i| {
        let (test, run, n, pass) = cases[i];
        let u = &p.units[run.unit];
        let read = |r: &Run| -> Result<(Vec<f64>, Vec<f64>), Failure> {
            let (t, cols) = run::waves(p, so, r, &pass.signal.columns())?;
            let col = |n: &str| cols.iter().find(|c| c.0 == n).map(|c| c.1.clone());
            let y =
                (pass.signal.values(t.len(), &col)).map_err(|m| Failure::new(exit::INTERNAL, m))?;
            Ok((t, y))
        };
        let (time, y) = read(run)?;
        let quiet = run.reference();
        let start = u.start(run);
        let mut c = Curve {
            test,
            title: format!("{} ({}), run {n}", pass.name, pass.signal.text),
            unit: pass.signal.unit(),
            t: time,
            y,
            quiet: match run.level > 0.0 {
                true => Some(read(&quiet)?),
                false => None,
            },
            min: None,
            max: None,
            start,
            end: start + u.setup.length,
        };
        c.limits(pass);
        Ok(c)
    })
}

/// Run, reader and waveforms of the worst case of a test that reads itself.
fn worst<'a>(
    p: &'a Prepared,
    so: &StudyOptions,
    d: &'a Done,
    t: &TestReport,
) -> Result<Option<(&'a Run, &'a dyn OwnReader, run::Read)>, Failure> {
    let n = t.worst.and_then(|w| t.rows[w].run);
    let run = d.results.runs.iter().find(|r| Some(r.1.run) == n);
    let Some((run, _)) = run.filter(|_| n.is_some()) else {
        return Ok(None);
    };
    let Reader::Own(own) = &p.units[run.unit].setup.reader else {
        return Ok(None);
    };
    let study = p.study(run.unit, so)?;
    // a run without a result has no spectrum
    let w = run::read_run(&study, &**own, p.overrides(run), &[]).ok();
    Ok(w.map(|w| (run, &**own, w)))
}

/// Puts a measurement beside the worst case of its test, and fits `[fit]` to it.
fn measure(
    (l, fit): (&Lab, Option<&Ready>),
    (p, so): (&Prepared, &StudyOptions),
    d: &Done,
    r: &mut Report,
) -> Result<(), Failure> {
    let Some(u) = l.unit.map(|i| &p.units[i]) else {
        let name = &l.plan.name;
        r.notices
            .push(format!("measurement {name}: its test was not asked for"));
        return Ok(());
    };
    let at = (&*p.plan.tests[u.test].name, &*p.plan.ports[u.port].name);
    let is = |t: &&TestReport| t.variant.is_none() && (&*t.test, &*t.port) == at;
    let found = match r.tests.iter().find(is) {
        Some(t) => worst(p, so, d, t)?,
        None => None,
    };
    let fitted = fit.zip(found.as_ref()).map(|(f, x)| {
        let say = &mut |m: &str| eprintln!("{m}");
        fit::work((p, so), l, (x.0, x.1), f, say).unwrap_or_else(Fitted::none)
    });
    let levels = match found {
        Some((_, own, w)) => own.levels(&w.t, &w.y),
        None => Err("this test has no reading".into()),
    };
    r.measured.push(measured::compare(l, at, levels, fitted));
    Ok(())
}

/// The spectra of the worst cases of tests that read themselves.
pub fn spectra(
    p: &Prepared,
    so: &StudyOptions,
    d: &Done,
    r: &Report,
) -> Result<Vec<(usize, Spectrum)>, Failure> {
    let mut out = Vec::new();
    for (i, t) in r.tests.iter().enumerate() {
        if let Some((_, own, w)) = worst(p, so, d, t)? {
            out.extend(own.spectra(&w.t, &w.y).into_iter().map(|s| (i, s)));
        }
    }
    Ok(out)
}

const _: () = assert!(INCOMPLETE == 8);

#[cfg(test)]
mod test {
    use super::*;

    fn a(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn options() {
        let p = parse(&a("x.toml --only a,b --port p --lib d.lib -j 4 --json"))
            .unwrap()
            .unwrap();
        assert_eq!((p.file, p.only), ("x.toml".into(), a("a b")));
        assert_eq!(p.engine, a("--lib d.lib -j 4"));
        let p = parse(&a(
            "--test burst b.cir --port vin,0 --level 500,1k --plane 20p",
        ));
        let p = p.unwrap().unwrap();
        assert_eq!(p.file, Path::new("b.cir"));
        assert!(single(&p, "burst").is_ok());
        for bad in [
            "",
            "x.cir",
            "x.toml --level 5",
            "x.toml --run 1 --deck 1",
            "x.toml --deck x",
            "x.toml --html",
            "x.toml --check-parts --list",
            "x.toml --tune --list",
            "x.toml --tune --explain p",
            "x.toml --boards 3 --board 3",
            "x.toml --boards 3 --html o.html",
        ] {
            assert!(parse(&a(bad)).is_err(), "{bad}");
        }
    }

    #[test]
    fn every_listed_flag_is_accepted() {
        for o in HELP.all_opts() {
            for f in o.names() {
                let v = if o.value.is_empty() { "" } else { " 3" };
                let with = match f {
                    "--parts" => "--test burst --explain p",
                    "--filter" | "--tune" | "--boards" | "--board" => "",
                    "--seed" => "--boards 3",
                    _ => "--test burst",
                };
                let p = parse(&a(&format!("x.toml {with} {f}{v}"))).unwrap();
                assert!(p.is_none_or(|p| p.engine.is_empty()), "{f}");
            }
        }
    }
}
