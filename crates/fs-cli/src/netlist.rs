//! `fastspice netlist`: the netlist of an LTspice schematic (`.asc`), as a run of the schematic
//! reads it (fs-front `asc`).

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use fs_front::{FrontOptions, Severity};
use std::fmt::Write as _;
use std::path::PathBuf;

/// `fastspice netlist --help`.
pub static HELP: Help = Help {
    name: "netlist",
    summary: "Write the netlist of an LTspice schematic (.asc)",
    usage: &["netlist SHEET.asc [-o FILE] [--lib DIR]... [--no-ltspice-lib]"],
    about: "Prints the netlist LTspice would export for the schematic, or writes it with -o. \
            Every command that takes a deck also takes the schematic itself; this one is for \
            looking at the netlist or for changing it by hand. The symbols (.asy) are looked for \
            beside the schematic, in each --lib folder and its sym folder, and in the LTspice \
            installation of this computer.",
    positionals: &[Pos {
        name: "schematic",
        comp: Comp::Glob("*.(asc|ASC)"),
        rest: false,
    }],
    sections: &[Section {
        title: "Options",
        opts: &[
            opt(
                "-o, --output",
                "FILE",
                Comp::File,
                "Write to FILE instead of stdout.",
            ),
            opt(
                "--lib",
                "DIR",
                Comp::Dir,
                "Folder with symbols, or with a sym folder; repeatable.",
            ),
            flag(
                "--no-ltspice-lib",
                "Do not look into the LTspice installation.",
            ),
        ],
    }],
    examples: &[
        ("netlist board.asc", "Print the netlist"),
        ("netlist board.asc -o board.cir", "Write it to board.cir"),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error (not a schematic)"),
        (
            "3",
            "the schematic cannot be read; the reasons are on stderr",
        ),
        ("4", "I/O error"),
    ],
    hidden: false,
    extends: None,
};

/// `fastspice netlist ARGS`: prints or writes, returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let (mut out, mut err) = (Vec::new(), String::new());
    let code = run(args, &mut out, &mut err);
    let shown = std::io::Write::write_all(&mut std::io::stdout(), &out);
    crate::cli::eprint(&err);
    if code == 0 && shown.is_err() { 4 } else { code }
}

/// The bytes of a netlist file: Latin-1 as LTspice writes, UTF-16 when that is not enough.
fn encode(text: &str) -> Vec<u8> {
    let small: Option<Vec<u8>> = text.chars().map(|c| u8::try_from(c as u32).ok()).collect();
    small.unwrap_or_else(|| {
        let wide = text.encode_utf16().flat_map(u16::to_le_bytes);
        [0xff, 0xfe].into_iter().chain(wide).collect()
    })
}

fn run(args: &[String], out: &mut Vec<u8>, err: &mut String) -> i32 {
    let usage = |err: &mut String, m: &str| {
        err.push_str(&crate::cli::usage_error("netlist", m));
        2
    };
    let (mut sheet, mut to, mut install) = (None, None, true);
    let mut fo = FrontOptions::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-h" | "--help" => {
                out.extend(HELP.render(crate::cli::help_width()).bytes());
                return 0;
            }
            "-o" | "--output" | "--lib" => match it.next() {
                Some(v) if a == "--lib" => fo.lib_dirs.push(PathBuf::from(v)),
                Some(v) => to = Some(PathBuf::from(v)),
                None => return usage(err, &format!("{a} needs a value")),
            },
            "--no-ltspice-lib" => install = false,
            s if s.starts_with('-') && s.len() > 1 => {
                return usage(err, &format!("unknown option {s}"));
            }
            s if sheet.is_none() => sheet = Some(PathBuf::from(s)),
            s => return usage(err, &format!("one schematic at a time, not also {s}")),
        }
    }
    let Some(sheet) = sheet else {
        return usage(err, "which schematic?");
    };
    if install {
        fo = fo.with_ltspice_install();
    }
    let read = match fs_front::schematic(&sheet, &fo) {
        Ok(Some(s)) => s,
        Ok(None) => {
            let m = format!("{} is not an LTspice schematic", sheet.display());
            return usage(err, &m);
        }
        Err(e) => {
            let _ = writeln!(err, "fastspice netlist: {}: {e}", sheet.display());
            return 4;
        }
    };
    for m in &read.messages {
        let _ = writeln!(
            err,
            "{}:{}: {}: {}",
            sheet.display(),
            m.loc.map_or(1, |l| l.line),
            match m.severity {
                Severity::Note | Severity::Notice => "note",
                Severity::Warning => "WARNING",
                Severity::Unsupported | Severity::Error => "ERROR",
            },
            m.message
        );
    }
    let Some(text) = read.netlist else { return 3 };
    let Some(to) = to else {
        out.extend(text.bytes());
        return 0;
    };
    let same = |a: &PathBuf, b: &PathBuf| {
        a.canonicalize()
            .ok()
            .is_some_and(|a| b.canonicalize().is_ok_and(|b| a == b))
    };
    if same(&sheet, &to) {
        return usage(err, "-o would overwrite the schematic");
    }
    match std::fs::write(&to, encode(&text)) {
        Ok(()) => 0,
        Err(e) => {
            let _ = writeln!(err, "fastspice netlist: {}: {e}", to.display());
            4
        }
    }
}
