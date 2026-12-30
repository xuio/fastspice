//! The `fastspice` help texts and completions of the commands parsed in `main.rs`:
//! the overview, `run` (= `-b`), `batch`, `worker`, `id`, `ir`, `completions`, `help`; the
//! post-processing commands keep their tables in their own modules. One source for `--help`,
//! `fastspice help CMD`, the did-you-mean hints and `fastspice completions SHELL`.

use fs_cli::cli::{self, Comp, DECK_GLOB, Help, Opt, Pos, Section, flag, opt};

const DOCS: &str = "https://github.com/xuio/fastspice/blob/main/docs/USER-GUIDE.md";

/// Words that name a command (a deck file of such a name is given as `./NAME`).
pub const COMMAND_WORDS: &[&str] = &[
    "run",
    "batch",
    "worker",
    "id",
    "ir",
    "tol",
    "emi",
    "emc",
    "ddr",
    "level",
    "analyze",
    "opt",
    "fft",
    "pulses",
    "networks",
    "ibis",
    "netlist",
    "snp",
    "completions",
    "help",
];

const EXIT_RUN: &[(&str, &str)] = &[
    ("0", "success (FAILed .meas are results, not errors)"),
    (
        "1",
        "simulation failed (operating point, timestep too small, diverged)",
    ),
    ("2", "usage error"),
    (
        "3",
        "unsupported construct or invalid deck (feature keys on stderr)",
    ),
    ("4", "I/O error (deck missing, outputs not writable)"),
    ("5", "--mode check: the two engines differ"),
    ("6", "an engine component is not available in this build"),
    (
        "70",
        "internal error (a bug: please report it with the deck)",
    ),
];

const DIALECTS: Comp = Comp::Values(&["ltspice", "pspice", "ngspice"]);

pub const PARALLEL: &[Opt] = &[opt(
    "-j, --jobs",
    "N|auto|max",
    Comp::Values(&["auto", "max", "1", "2", "4", "8"]),
    "Run the .step points of one deck on N threads, or several decks on N processes; \
     outputs are identical to a serial run. auto: one per performance core; max: every \
     CPU (both within this process's CPU allocation). Default 1.",
)];

pub const LIBRARIES: &[Opt] = &[
    opt(
        "--lib",
        "DIR",
        Comp::Dir,
        "Library search directory, searched before the LTspice install's library folders; \
         repeatable.",
    )
    .multi(),
    flag(
        "--no-ltspice-lib",
        "Do not search the local LTspice install's libraries (host-independent runs).",
    ),
    opt(
        "--dialect",
        "NAME",
        DIALECTS,
        "Netlist dialect of the main deck: ltspice, pspice or ngspice (default: from the deck).",
    ),
];

pub const OUTPUT: &[Opt] = &[
    flag("--no-raw", "Write no .raw file, only the .log."),
    flag(
        "--snp",
        "Also write the S-parameters of .net as a Touchstone file, DECK.s2p; --snp=ma or \
         --snp=db for magnitude or dB and angle instead of real and imaginary part.",
    ),
    flag(
        "--raw-double",
        "Write double values to the .raw (default: float32 like LTspice, unless the deck \
         sets .options numdgt >= 7).",
    ),
    flag(
        "--stats",
        "Print per-step engine statistics and write DECK.stats.json.",
    ),
    opt(
        "--model-cache",
        "off|FOLDER",
        Comp::Free,
        "Where fitted .tran models of S-parameter files and lossy lines are kept between runs \
         (default: the cache folder of this user, at most 512 MB), or off.",
    ),
    opt(
        "--notices",
        "all|summary",
        Comp::Values(&["all", "summary"]),
        "NOTICE lines on stderr: all (default), or one summary line per kind at the end; the \
         .log keeps them all.",
    ),
    opt(
        "--option",
        "KEY=NUM",
        Comp::Free,
        "Apply .options KEY=NUM after the deck's own; repeatable.",
    )
    .multi(),
];

pub const REMOTE: &[Opt] = &[
    opt(
        "--hosts",
        "HOST,...",
        Comp::Free,
        "Run the decks on worker hosts (see 'fastspice help batch').",
    ),
    opt(
        "--hosts-file",
        "FILE",
        Comp::File,
        "Read the hosts from FILE, one per line, # comments.",
    ),
];

pub const ADVANCED: &[Opt] = &[
    opt(
        "--mode",
        "run|ref|check",
        Comp::Values(&["run", "ref", "check"]),
        "run: the fast engine (default); ref: the plain reference engine (slow, same \
         results); check: both in lockstep, exit 5 on any difference.",
    ),
    opt(
        "--spec",
        "VERSION",
        Comp::Values(&["FSSPEC-2"]),
        "Numerical spec version; FSSPEC-2 is the default and the only one supported.",
    ),
    flag(
        "--meas-f64",
        ".meas on double values (default: on the values the .raw holds).",
    ),
    flag("--meas-f32", ".meas on float32-rounded values."),
    flag(
        "--no-lrpar",
        "No default inductor damping (Rpar = L*1e12) in .tran.",
    ),
    opt(
        "--jobs-mem",
        "MIB",
        Comp::Free,
        "Working-memory budget of the jobs in flight; fewer run at once when it is reached. \
         Default 8192.",
    ),
    opt(
        "--jobs-report",
        "FILE",
        Comp::File,
        "Write one JSON line per deck (timings, exit code).",
    ),
    opt(
        "--rows-mem",
        "MIB",
        Comp::Free,
        "Memory for a transient's stored rows; beyond it they spill to a temporary file next \
         to the deck (same outputs). Default 1024.",
    ),
    opt(
        "--raw-stream",
        "PATH|-",
        Comp::File,
        "Stream the .raw live to PATH, a FIFO or - (stdout), in fastspice's own frame format \
         (not an LTspice format), in place of DECK.raw, which is not written; one deck.",
    ),
    opt(
        "--ssh-cmd",
        "CMD",
        Comp::Free,
        "With --hosts: the ssh program and its options (default: ssh).",
    ),
    opt(
        "--remote-raw",
        "MODE",
        Comp::Values(&["fetch", "keep", "drop"]),
        "With --hosts: fetch the .raw files (default), keep them on the worker, or drop them.",
    ),
];

pub static RUN: Help = Help {
    name: "run",
    summary: "Simulate decks; write DECK.log and DECK.raw next to each",
    usage: &[
        "run [OPTIONS] DECK...",
        "-b DECK... [OPTIONS]",
        "DECK... [OPTIONS]",
    ],
    about: "Simulates each deck like LTspice's batch mode and writes DECK.log (LTspice 17 \
            format) and DECK.raw (LTspice binary format) next to it. Several decks run one \
            after another, or in parallel with --jobs; the outputs are always those of a \
            serial run.\n\n\
            A deck file named like a command (run, batch, worker, id, ir, emi, emc, ddr, level, link, \
            analyze, opt, tol, fft, pulses, networks, ibis, netlist, snp, completions, help) is given as ./NAME.",
    positionals: &[Pos {
        name: "deck",
        comp: Comp::Glob(DECK_GLOB),
        rest: true,
    }],
    sections: &[
        Section {
            title: "Parallel",
            opts: PARALLEL,
        },
        Section {
            title: "Libraries",
            opts: LIBRARIES,
        },
        Section {
            title: "Output",
            opts: OUTPUT,
        },
        Section {
            title: "Remote",
            opts: REMOTE,
        },
        Section {
            title: "Advanced",
            opts: ADVANCED,
        },
    ],
    examples: &[
        ("rc.net", "Simulate rc.net: writes rc.log and rc.raw"),
        (
            "-b sweep.net -j auto",
            "Run the .step points on every performance core",
        ),
        (
            "run amp.net --lib ~/models",
            "Search an extra model library",
        ),
        (
            "-b *.net -j 4 --notices summary",
            "Four decks at a time, notices counted",
        ),
    ],
    exit_codes: EXIT_RUN,
    hidden: false,
    extends: None,
};

const HOST_ENTRIES: &[Opt] = &[
    opt("local", "", Comp::Flag, "This machine (in-process worker)."),
    opt(
        "ssh://[USER@]HOST[:PORT]",
        "",
        Comp::Flag,
        "A host reached over ssh that has the same fastspice build. Options after ?, joined \
         with &: jobs=N, mem=MIB, bin=PATH (the remote fastspice), cache=DIR, identity=FILE, \
         os=windows|posix, qos=utility|background.",
    ),
    opt(
        "tcp://HOST:PORT",
        "",
        Comp::Flag,
        "A 'fastspice worker --listen' host. Needs ?fp=sha256:... (the worker's 'fastspice id') \
         or ?auth=none (a --no-auth worker); optional &jobs=N&mem=MIB.",
    ),
];

const HOSTS: &[Opt] = &[
    opt(
        "--hosts",
        "HOST,...",
        Comp::Free,
        "Comma-separated host entries (below). Not with --jobs: give jobs=N per host.",
    ),
    opt(
        "--hosts-file",
        "FILE",
        Comp::File,
        "Read the host entries from FILE, one per line, # comments.",
    ),
    opt(
        "--ssh-cmd",
        "CMD",
        Comp::Free,
        "The ssh program and its options (split at blanks; default: ssh).",
    ),
    opt(
        "--remote-raw",
        "MODE",
        Comp::Values(&["fetch", "keep", "drop"]),
        "fetch the .raw files (default), keep them in the worker's cache, or drop them.",
    ),
    opt(
        "--jobs-report",
        "FILE",
        Comp::File,
        "Write one JSON line per deck: {i, deck, host, wall, code}.",
    ),
];

pub static BATCH: Help = Help {
    name: "batch",
    summary: "Simulate decks, also on worker hosts (--hosts)",
    usage: &["batch DECK... [--hosts HOST,...] [OPTIONS]"],
    about: "The same command as 'fastspice run' (every run option applies), and the usual \
            form for multi-machine runs: with --hosts the decks are spread over worker hosts \
            that each run 'fastspice worker' of the same build. The outputs land next to the \
            decks as in a local run.",
    positionals: &[Pos {
        name: "deck",
        comp: Comp::Glob(DECK_GLOB),
        rest: true,
    }],
    sections: &[
        Section {
            title: "Hosts",
            opts: HOSTS,
        },
        Section {
            title: "Host entries",
            opts: HOST_ENTRIES,
        },
    ],
    examples: &[
        (
            "batch *.net --hosts local,ssh://lab1?jobs=8",
            "This machine and lab1",
        ),
        (
            "batch *.net --hosts tcp://10.0.0.5:47800?fp=sha256:ab12...",
            "A listening worker, pinned by its fingerprint",
        ),
    ],
    exit_codes: EXIT_RUN,
    hidden: false,
    extends: Some(&RUN),
};

const LISTEN: &[Opt] = &[
    opt(
        "--listen",
        "ADDR:PORT",
        Comp::Free,
        "Address and port to listen on; a bare PORT is 127.0.0.1:PORT.",
    ),
    opt(
        "--allow",
        "FP",
        Comp::Free,
        "A coordinator's fingerprint ('fastspice id' there); repeatable.",
    )
    .multi(),
    opt(
        "--authorized",
        "FILE",
        Comp::File,
        "File of allowed fingerprints, one per line (default: tls/authorized in the fastspice \
         config directory).",
    ),
    flag(
        "--no-auth",
        "TLS without authentication; loopback and private addresses only.",
    ),
];

const WORKER_RES: &[Opt] = &[
    opt(
        "-j, --jobs",
        "N|auto|max",
        Comp::Values(&["auto", "max"]),
        "Decks at a time (default auto).",
    ),
    opt(
        "--jobs-mem",
        "MIB",
        Comp::Free,
        "Working-memory budget of the decks in flight (default 8192).",
    ),
    opt("--cache", "DIR", Comp::Dir, "The blob cache directory."),
    opt(
        "--cache-max",
        "GIB",
        Comp::Free,
        "Cache cap in GiB, the oldest blobs go first (default 10).",
    ),
    opt(
        "--qos",
        "CLASS",
        Comp::Values(&["default", "utility", "background"]),
        "Priority of the deck processes: default, utility (nice 10) or background (nice 19, \
         macOS efficiency cores).",
    ),
];

pub static WORKER: Help = Help {
    name: "worker",
    summary: "Serve decks to a 'batch --hosts' coordinator",
    usage: &["worker --listen ADDR:PORT [OPTIONS]"],
    about: "A listening worker host for tcp:// host entries, up to eight coordinators at a time \
            (--jobs N and --jobs-mem hold for all together). Every connection is TLS; \
            coordinators are pinned by fingerprint (--allow, --authorized) unless --no-auth. ssh:// hosts start their worker themselves.",
    positionals: &[],
    sections: &[
        Section {
            title: "Listening",
            opts: LISTEN,
        },
        Section {
            title: "Resources",
            opts: WORKER_RES,
        },
    ],
    examples: &[(
        "worker --listen 0.0.0.0:47800 --allow sha256:ab12...",
        "Serve one pinned coordinator on every interface",
    )],
    exit_codes: &[
        ("0", "stopped normally"),
        ("2", "usage error or refused configuration"),
        ("4", "I/O error"),
    ],
    hidden: false,
    extends: None,
};

pub static ID: Help = Help {
    name: "id",
    summary: "Print this machine's TLS fingerprint",
    usage: &["id"],
    about: "Prints this machine's TLS fingerprint (sha256:<64 hex>), the value a worker's \
            --allow or a tcp:// host's ?fp= takes. Creates the key on first use.",
    positionals: &[],
    sections: &[],
    examples: &[],
    exit_codes: &[("0", "ok"), ("2", "usage error"), ("4", "I/O error")],
    hidden: false,
    extends: None,
};

pub static DDR: Help = Help {
    name: "ddr",
    summary: "Eye test of a memory interface (not in this source build)",
    usage: &["ddr PLAN.toml"],
    about: "fastspice ddr: this source build does not contain the memory interface test; the released \
            fastspice programs, the Python wheels, the npm package and the playground do.",
    positionals: &[],
    sections: &[],
    examples: &[],
    exit_codes: &[("6", "not in this build")],
    hidden: false,
    extends: None,
};

pub static IR: Help = Help {
    name: "ir",
    summary: "Print the parsed, flattened circuit as JSON (no simulation)",
    usage: &["ir DECK [--lib DIR]... [--no-ltspice-lib] [--dialect NAME]"],
    about: "Parses and flattens the deck and prints the circuit as JSON on stdout, without \
            simulating.",
    positionals: &[Pos {
        name: "deck",
        comp: Comp::Glob(DECK_GLOB),
        rest: false,
    }],
    sections: &[Section {
        title: "Libraries",
        opts: LIBRARIES,
    }],
    examples: &[],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error"),
        ("3", "unsupported construct or invalid deck"),
        ("4", "I/O error"),
    ],
    hidden: false,
    extends: None,
};

pub static COMPLETIONS: Help = Help {
    name: "completions",
    summary: "Print a shell completion script (zsh, bash)",
    usage: &["completions zsh|bash"],
    about: "Prints a completion script for the shell on stdout. zsh: save it as _fastspice in \
            a directory of your $fpath, e.g. mkdir -p ~/.zfunc; fastspice completions zsh > \
            ~/.zfunc/_fastspice; then add fpath+=~/.zfunc before compinit in ~/.zshrc. bash: \
            source it from ~/.bashrc.",
    positionals: &[Pos {
        name: "shell",
        comp: Comp::Values(&["zsh", "bash"]),
        rest: false,
    }],
    sections: &[],
    examples: &[(
        "completions zsh > ~/.zfunc/_fastspice",
        "Install the zsh completion",
    )],
    exit_codes: &[("0", "ok"), ("2", "unknown shell")],
    hidden: false,
    extends: None,
};

fn command_names() -> Vec<String> {
    COMMAND_WORDS.iter().map(|s| s.to_string()).collect()
}

pub static HELP_CMD: Help = Help {
    name: "help",
    summary: "Show help for a command",
    usage: &["help [COMMAND]"],
    about: "Shows the help of COMMAND, or the overview.",
    positionals: &[Pos {
        name: "command",
        comp: Comp::Dyn(command_names),
        rest: false,
    }],
    sections: &[],
    examples: &[],
    exit_codes: &[],
    hidden: false,
    extends: None,
};

/// The overview's own options (also completed at the top level).
pub const TOP: &[Opt] = &[
    flag("-b", "Simulate the decks that follow (the same as 'run')"),
    flag("-h, --help", "Show help (also 'fastspice help COMMAND')"),
    flag("-V, --version", "Show the version"),
];

/// Every command with a help text, in the overview's order (`run` first: the default).
pub fn commands() -> Vec<&'static Help> {
    vec![
        &RUN,
        &BATCH,
        &WORKER,
        &ID,
        &fs_cli::tol::cmd::HELP,
        &fs_cli::emi::HELP,
        &fs_cli::emc::cmd::HELP,
        &DDR,
        &fs_cli::level::HELP,
        &fs_cli::analyze::HELP,
        #[cfg(not(target_family = "wasm"))]
        &fs_cli::opt::HELP,
        &fs_cli::fft::HELP,
        &fs_cli::pulses::HELP,
        &fs_cli::emcnet::HELP,
        &fs_cli::ibis::HELP,
        &fs_cli::netlist::HELP,
        &fs_cli::snp_model::HELP,
        &IR,
        &COMPLETIONS,
        &HELP_CMD,
    ]
}

/// The help of `name` (`-b` is `run`; `analyze KIND` the kind's own).
pub fn find(name: &str, sub: Option<&str>) -> Option<&'static Help> {
    let name = if name == "-b" { "run" } else { name };
    if name == "analyze"
        && let Some(k) = sub
    {
        return fs_cli::analyze::kind_help(k);
    }
    // FRA is a deck's analysis, read by `analyze stability`
    if name.eq_ignore_ascii_case("fra") {
        return fs_cli::analyze::kind_help("stability");
    }
    commands().into_iter().find(|h| h.name == name)
}

/// `fastspice --help`.
pub fn overview(width: usize) -> String {
    use std::fmt::Write as _;
    let st = cli::Style::stdout();
    let mut s = String::new();
    let _ = writeln!(
        s,
        "fastspice {}: a fast SPICE simulator for LTspice and PSpice netlists\n",
        env!("CARGO_PKG_VERSION")
    );
    let _ = writeln!(s, "{} fastspice [run] DECK... [OPTIONS]", st.bold("Usage:"));
    let _ = writeln!(s, "       fastspice COMMAND [ARGS...]\n");
    let _ = writeln!(s, "{}", st.bold("Commands:"));
    cli::two_columns(
        &mut s,
        commands().iter().filter(|h| !h.hidden).map(|h| {
            let name = if h.name == "run" {
                "run, -b".to_string()
            } else {
                h.name.to_string()
            };
            (name, h.summary)
        }),
        width,
    );
    let _ = writeln!(s, "\n{}", st.bold("Common options:"));
    let common = [
        (
            "-j, --jobs N|auto|max",
            "Parallel .step points or decks (default 1)",
        ),
        ("--lib DIR", "Extra library search directory (repeatable)"),
        (
            "--dialect NAME",
            "Netlist dialect: ltspice, pspice or ngspice",
        ),
        ("--no-raw", "Write no .raw, only the .log"),
        (
            "--notices all|summary",
            "All NOTICE lines on stderr, or a summary",
        ),
        ("--hosts HOST,...", "Run the decks on worker hosts"),
        ("-h, --help", TOP[1].help),
        ("-V, --version", TOP[2].help),
    ];
    cli::two_columns(
        &mut s,
        common.into_iter().map(|(l, t)| (l.to_string(), t)),
        width,
    );
    let _ = writeln!(s, "\n{}", st.bold("Examples:"));
    for (cmd, what) in [
        ("rc.net", "simulate rc.net: writes rc.log and rc.raw"),
        ("-b *.net -j auto", "several decks in parallel"),
    ] {
        let _ = writeln!(s, "  fastspice {cmd:<22} # {what}");
    }
    let _ = writeln!(s, "\n{}", st.bold("Exit codes:"));
    let _ = writeln!(
        s,
        "  0 ok, 1 simulation failed, 2 usage, 3 unsupported or invalid deck,\n  \
         4 I/O error, 5 check mismatch, 6 component unavailable, 70 internal error"
    );
    let _ = writeln!(
        s,
        "Run 'fastspice help COMMAND' for a command's options.\nDocs: {DOCS}"
    );
    s
}

/// `fastspice completions SHELL`.
pub fn completions(shell: &str) -> Option<String> {
    let cmds = commands();
    let kinds = fs_cli::analyze::kind_helps();
    match shell {
        "zsh" => Some(cli::zsh(&cmds, &[("analyze", &kinds)], TOP)),
        "bash" => Some(cli::bash(&cmds, TOP)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every help fits 80 columns when not on a terminal (the tests' stdout is not one).
    #[test]
    fn help_fits_80_columns() {
        let mut texts = vec![("overview".to_string(), overview(80))];
        for h in commands().into_iter().chain(fs_cli::analyze::kind_helps()) {
            texts.push((h.name.to_string(), h.render(80)));
        }
        for (name, t) in &texts {
            for l in t.lines() {
                assert!(
                    l.chars().count() <= 80,
                    "{name}: {} cols: {l}",
                    l.chars().count()
                );
            }
        }
        let o = &texts[0].1;
        assert!(
            o.lines().count() <= 47,
            "overview: {} lines",
            o.lines().count()
        );
    }

    #[test]
    fn help_names_what_it_should() {
        // a deck named like a command: every command is in the list
        for w in COMMAND_WORDS {
            assert!(find(w, None).is_some(), "{w} has no help");
            assert!(
                RUN.about.contains(&format!("{w},")) || RUN.about.contains(&format!("{w})")),
                "{w} is missing in the name list"
            );
        }
        for h in commands() {
            assert!(
                COMMAND_WORDS.contains(&h.name),
                "{} is no command word",
                h.name
            );
        }
        for w in ["fra", "FRA"] {
            assert_eq!(find(w, None).unwrap().name, "analyze stability");
        }
        let tol = find("tol", None).unwrap().render(80);
        assert!(
            tol.contains("\n\n  [tolerance]\n  \"R*\" = \"1%\"\n  \"C*\" = \"10%\"\n\n"),
            "{tol}"
        );
        let eye = find("analyze", Some("eye")).unwrap().render(80);
        assert!(
            !eye.contains("jitter:") && eye.contains("eye is closed"),
            "{eye}"
        );
    }

    /// The zsh script names every command, flag and fixed value of the tables, and parses.
    #[test]
    fn zsh_completion_covers_tables() {
        let z = completions("zsh").unwrap();
        assert!(z.starts_with("#compdef fastspice\n"));
        for h in commands().into_iter().chain(fs_cli::analyze::kind_helps()) {
            if !h.hidden && !h.name.contains(' ') {
                assert!(z.contains(&format!("'{}:", h.name)), "command {}", h.name);
            }
            for f in h.flags() {
                assert!(z.contains(f), "{}: flag {f}", h.name);
            }
            for o in h.sections.iter().flat_map(|s| s.opts.iter()) {
                if let Comp::Values(v) = o.comp {
                    for w in v {
                        assert!(z.contains(w), "{}: value {w}", h.name);
                    }
                }
            }
        }
        for p in fs_cli::pulses::CATALOG {
            assert!(z.contains(p.name), "pulse {}", p.name);
        }
        for k in fs_cli::analyze::KINDS {
            assert!(z.contains(k), "kind {k}");
        }
        assert!(
            completions("bash")
                .unwrap()
                .contains("complete -o filenames -F _fastspice")
        );
        assert!(completions("fish").is_none());
        // `zsh -n` when zsh is installed (skipped otherwise)
        let dir = std::env::temp_dir().join(format!("fastspice-zsh-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let f = dir.join("_fastspice");
        std::fs::write(&f, &z).unwrap();
        if let Ok(o) = std::process::Command::new("zsh").arg("-n").arg(&f).output() {
            assert!(
                o.status.success(),
                "zsh -n: {}",
                String::from_utf8_lossy(&o.stderr)
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
