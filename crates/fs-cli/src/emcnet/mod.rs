//! `fastspice networks`: the networks and generators of EMC tests as plain SPICE subcircuits.
//!
//! ```text
//! fastspice networks list [--json]
//! fastspice networks write <NAME | all> [-o PATH]
//! fastspice networks field --length M --height M ... [-o PATH]
//! ```
//!
//! Networks for emission ([`lisn`]), for conducted RF ([`cdn`], [`clamp`]) and for pulses ([`couple`]);
//! supplies: flicker impedance ([`zref`]), dips ([`dip`]); touch current ([`touch`]); fields into wires and loops ([`field`]); generators `gen_*` with the pins `p n`
//! and the parameters `level` (V) and `t0` (s) ([`crate::pulses::generators`]). Standard elements
//! only: the text runs in LTspice too. `fastspice emc` builds its decks from the same entries
//! ([`find`], [`Net::subckt`]).

mod cdn;
pub(crate) use cdn::CDN_C;
mod clamp;
pub(crate) mod cm;
pub(crate) mod couple;
pub mod dip;
pub mod field;
mod lisn;
mod touch;
mod zref;

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use crate::pulses::json_str;
use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// See [`Net::fine_step`]: so the first step is 1/200 of the way between two corners.
const CORNERS: f64 = 500.0;

/// One network or generator.
#[derive(Debug, Clone)]
pub struct Net {
    /// The subcircuit's name.
    pub name: &'static str,
    /// In the order of the `.subckt` line: `eut1..eutN` (board side), `ae1..aeN` (supply / other
    /// device), `ref` (test ground plane), then `rx` (reading) or `src` (generator).
    pub pins: &'static [&'static str],
    /// Parameters with their defaults (`level=0 t0=0`), or empty.
    pub params: &'static str,
    pub standard: &'static str,
    pub summary: &'static str,
    /// The numbers in it that nobody has compared with the standard's text yet (names of
    /// `fs_emi::standards`). Empty: every number is the standard's or stated as our own.
    pub unconfirmed: &'static [&'static str],
    body: String,
    length: f64,
    front: f64,
    corner: f64,
}

fn leak(s: &str) -> &'static str {
    Box::leak(s.to_string().into_boxed_str())
}

impl Net {
    /// A passive network. (The strings live as long as the program: the catalogue is built once.)
    fn new(
        name: &str,
        pins: Vec<String>,
        params: &str,
        standard: &'static str,
        summary: &str,
        unconfirmed: &'static [&'static str],
        body: String,
    ) -> Net {
        let pins: Vec<&'static str> = pins.iter().map(|p| leak(p)).collect();
        Net {
            name: leak(name),
            pins: Box::leak(pins.into_boxed_slice()),
            params: leak(params),
            standard,
            summary: leak(summary),
            unconfirmed,
            body,
            length: 0.0,
            front: 0.0,
            corner: 0.0,
        }
    }

    /// A generator: pins `p n`, parameters `level` and `t0`, over after `length` seconds.
    pub(crate) fn generator(
        name: &str,
        standard: &'static str,
        summary: &str,
        unconfirmed: &'static [&'static str],
        body: String,
        length: f64,
    ) -> Net {
        let pins = vec!["p".to_string(), "n".to_string()];
        let mut g = Net::new(
            name,
            pins,
            "level=0 t0=0",
            standard,
            summary,
            unconfirmed,
            body,
        );
        g.length = length;
        g
    }

    /// The time in which the pulse of a generator rises, s.
    pub(crate) fn rising_in(mut self, front: f64) -> Net {
        self.front = front;
        self
    }

    /// The shortest time between two corners of its source, s, where the first moments of the pulse matter.
    pub(crate) fn corner(mut self, corner: f64) -> Net {
        self.corner = corner;
        self
    }

    pub fn is_generator(&self) -> bool {
        self.length > 0.0
    }

    /// `.subckt ... .ends`, with a comment for every number that is not from the text of the standard.
    pub fn subckt(&self) -> String {
        let mut s = format!(".subckt {} {}", self.name, self.pins.join(" "));
        if !self.params.is_empty() {
            let _ = write!(s, " params: {}", self.params);
        }
        s.push('\n');
        for u in self.open() {
            let _ = writeln!(s, "* {}", u.say());
        }
        s.push_str(&self.body);
        let _ = writeln!(s, ".ends {}", self.name);
        s
    }

    /// The numbers in it that are unconfirmed or our own choice.
    pub fn open(&self) -> Vec<fs_emi::standards::Unconfirmed> {
        let all = fs_emi::standards::unconfirmed();
        self.unconfirmed
            .iter()
            .filter_map(|n| {
                all.iter()
                    .find(|u| u.name == *n && u.standard == self.standard)
                    .copied()
            })
            .collect()
    }

    /// Generators: seconds from `t0` until the pulse on its calibration load stays below 1 % of
    /// its peak for good. 0 for a network.
    pub fn duration(&self) -> f64 {
        self.length
    }

    /// See [`Net::rising_in`]; 0: its source has points of its own that are close enough.
    pub fn front(&self) -> f64 {
        self.front
    }

    /// The largest step for a run that has to see the peaks of this generator. After a corner a run starts again
    /// with 1e-5 of its largest step, and that is 1/1024 of the run without a wish: with 1 ms of settling 10 to
    /// 20 ps, against a ringing of 90 ps at a port in an ESD, whose peak was 5 % off at any reltol.
    pub fn fine_step(&self) -> Option<f64> {
        (self.corner > 0.0).then_some(CORNERS * self.corner)
    }

    /// The `.lib` file: a head that says what it is and how to use it, and the subcircuit.
    pub fn lib_text(&self) -> String {
        let args = if self.is_generator() {
            " level=1000 t0=0"
        } else {
            ""
        };
        let mut s = format!(
            "* fastspice EMC networks: {}, {}\n",
            self.name, self.standard
        );
        let _ = writeln!(s, "* {}", self.summary);
        let _ = writeln!(
            s,
            "* use: .lib {}.lib  +  X1 {} {}{args}",
            self.name,
            self.pins.join(" "),
            self.name
        );
        if self.is_generator() {
            s.push_str(
                "* level = the set voltage in V (negative: the other polarity), t0 = start in s\n",
            );
        }
        s + &self.subckt()
    }
}

/// Every network and generator, in `list` order.
pub fn catalog() -> &'static [Net] {
    static ALL: OnceLock<Vec<Net>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut v = Vec::new();
        lisn::nets(&mut v);
        cdn::nets(&mut v);
        couple::nets(&mut v);
        crate::pulses::generators::nets(&mut v);
        zref::nets(&mut v);
        touch::nets(&mut v);
        dip::nets(&mut v);
        field::nets(&mut v);
        clamp::nets(&mut v);
        v
    })
}

/// The entry called `name`.
pub fn find(name: &str) -> Option<&'static Net> {
    catalog().iter().find(|n| n.name == name)
}

// ---------------------------------------------------------------------------------------------
// text blocks the networks share

/// One line of a body.
pub(crate) fn push(b: &mut String, line: &str) {
    b.push_str(line);
    b.push('\n');
}

/// `eut1..eutN ae1..aeN`
fn wires(n: usize) -> Vec<String> {
    let side = |s: &'static str| (1..=n).map(move |k| format!("{s}{k}"));
    side("eut").chain(side("ae")).collect()
}

/// A common-mode choke of inductance `l` from `ae1..N` to `eut1..N` with perfect coupling: the sum
/// of the wire currents flows through one inductor, its voltage stands in every wire. Currents
/// that cancel see only the 1 mohm per wire. (Coupled inductors would need K = 1.)
fn choke(b: &mut String, n: usize, l: &str, reference: &str) {
    push(b, "* common-mode choke, perfectly coupled");
    for k in 1..=n {
        push(b, &format!("Rk{k} ae{k} a{k} 1m"));
        push(b, &format!("Vk{k} a{k} b{k} 0"));
        push(b, &format!("Ek{k} b{k} eut{k} cc {reference} 1"));
        push(b, &format!("Fk{k} {reference} cc Vk{k} 1"));
    }
    push(b, &format!("Lk cc {reference} {l}"));
}

/// An ideal centre tap `t1..` for every pair of `eut1..N`: V(t) = the mean voltage of the pair, a
/// current into `t` comes out of its two wires in equal parts. The voltage between the wires is
/// not loaded. One tap per pair, so an unused open pair does not stop the others.
fn taps(b: &mut String, pairs: usize, reference: &str) {
    push(b, "* ideal centre tap t of each pair");
    for p in 1..=pairs {
        let (x, y) = (2 * p - 1, 2 * p);
        push(b, &format!("Et{x} m{x} {reference} eut{x} {reference} 0.5"));
        push(b, &format!("Et{y} m{y} m{x} eut{y} {reference} 0.5"));
        push(b, &format!("Vt{p} m{y} t{p} 0"));
        push(b, &format!("Ft{x} eut{x} {reference} Vt{p} 0.5"));
        push(b, &format!("Ft{y} eut{y} {reference} Vt{p} 0.5"));
    }
}

// ---------------------------------------------------------------------------------------------
// command line

/// `fastspice networks --help`
pub static HELP: Help = Help {
    name: "networks",
    summary: "EMC test networks and generators as subcircuits",
    usage: &[
        "networks list [--json]",
        "networks write NAME|all [-o PATH]",
        "networks field --length M --height M ... [-o PATH]",
    ],
    about: "The networks of EMC tests (LISN, AAN, coupling / decoupling networks, burst clamp, \
            surge coupling, flicker impedance, supply dips, touch current) and generators with adjustable level and start (gen_*: ESD, burst, \
            surge, ring wave, damped oscillation) as plain SPICE subcircuits for fastspice and \
            LTspice. Numbers marked UNCONFIRMED have not been compared with the standard yet.",
    positionals: &[
        Pos {
            name: "action",
            comp: Comp::Values(&["list", "write", "field"]),
            rest: false,
        },
        Pos {
            name: "network",
            comp: Comp::Dyn(names),
            rest: false,
        },
    ],
    sections: &[
        Section {
            title: "Actions",
            opts: &[
                opt(
                    "list",
                    "",
                    Comp::Flag,
                    "Names, pins, parameters, standards.",
                ),
                opt(
                    "write NAME",
                    "",
                    Comp::Flag,
                    "NAME.lib into the directory -o PATH (default .).",
                ),
                opt(
                    "write all",
                    "",
                    Comp::Flag,
                    "Every entry into the directory -o PATH.",
                ),
                opt(
                    "field",
                    "",
                    Comp::Flag,
                    "field_line.lib (or -o PATH): a plane wave onto a wire or trace over a plane.",
                ),
            ],
        },
        Section {
            title: "field: the wire (m, `50m` = 50 mm) and the wave",
            opts: &[
                opt("--length", "M", Comp::Free, "Length of the wire."),
                opt("--height", "M", Comp::Free, "Height above the plane."),
                opt("--radius", "M", Comp::Free, "Radius of a round wire."),
                opt("--width", "M", Comp::Free, "Or: width of a trace."),
                opt(
                    "--azimuth",
                    "DEG",
                    Comp::Free,
                    "The wave comes from: 0 = along the wire from the far end (ae1).",
                ),
                opt(
                    "--elevation",
                    "DEG",
                    Comp::Free,
                    "0 = along the plane, 90 = from above.",
                ),
                opt(
                    "--pol",
                    "v|h",
                    Comp::Values(&["v", "h"]),
                    "Polarisation of the electric field.",
                ),
                opt(
                    "--fmax",
                    "HZ",
                    Comp::Free,
                    "Highest frequency; decides if the method holds: refused when the height is above 1/10 of the wavelength, a warning from 1/50 on.",
                ),
            ],
        },
        Section {
            title: "Options",
            opts: &[
                flag("--json", "list: as JSON (fastspice-networks-1)."),
                opt(
                    "-o, --out",
                    "PATH",
                    Comp::File,
                    "write: a directory, a file name (one entry), or - for stdout.",
                ),
            ],
        },
    ],
    examples: &[
        ("networks list", "Show what there is"),
        (
            "networks write lisn_50u_2",
            "Write lisn_50u_2.lib to the current directory",
        ),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error (unknown name)"),
        ("4", "I/O error"),
    ],
    hidden: false,
    extends: None,
};

fn names() -> Vec<String> {
    catalog()
        .iter()
        .map(|n| n.name.to_string())
        .chain(["all".to_string()])
        .collect()
}

fn list_text() -> String {
    let mut o = String::new();
    for n in catalog() {
        let _ = writeln!(o, "{:<21} {}", n.name, n.summary);
        let sep = if n.params.is_empty() {
            ""
        } else {
            "  params: "
        };
        let _ = writeln!(o, "{:<21} pins: {}{sep}{}", "", n.pins.join(" "), n.params);
        let open = n.open();
        let mark = if open.iter().any(|u| u.open()) {
            "  (UNCONFIRMED numbers, see the file)"
        } else {
            ""
        };
        let _ = writeln!(o, "{:<21} {}{mark}", "", n.standard);
    }
    o
}

/// `networks list --json`
pub fn list_json() -> String {
    let strs = |v: &[&str]| v.iter().map(|s| json_str(s)).collect::<Vec<_>>().join(",");
    let rows: Vec<String> = catalog()
        .iter()
        .map(|n| {
            format!(
                "{{\"name\":{},\"kind\":{},\"standard\":{},\"summary\":{},\"pins\":[{}],\"params\":{},\"duration\":{},\"unconfirmed\":[{}]}}",
                json_str(n.name),
                json_str(if n.is_generator() { "generator" } else { "network" }),
                json_str(n.standard),
                json_str(n.summary),
                strs(n.pins),
                json_str(n.params),
                if n.is_generator() { crate::pulses::num(n.length) } else { "null".into() },
                strs(
                    &(n.open().iter().filter(|u| u.open()))
                        .map(|u| u.what)
                        .collect::<Vec<_>>()
                ),
            )
        })
        .collect();
    format!(
        "{{\"format\":\"fastspice-networks-1\",\"networks\":[{}]}}",
        rows.join(",")
    )
}

/// Run `fastspice networks ARGS`: prints, returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let (mut out, mut err) = (String::new(), String::new());
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

fn usage_err(err: &mut String, m: &str) -> i32 {
    err.push_str(&crate::cli::usage_error("networks", m));
    2
}

/// [`main`] with the outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        [] | ["-h" | "--help" | "help", ..] => {
            out.push_str(&HELP.render(crate::cli::help_width()));
            0
        }
        ["list"] => {
            out.push_str(&list_text());
            0
        }
        ["list", "--json"] => {
            out.push_str(&list_json());
            out.push('\n');
            0
        }
        ["list", x, ..] => usage_err(err, &format!("list: unexpected argument {x:?}")),
        ["write", rest @ ..] => write_cmd(rest, out, err),
        ["field", rest @ ..] => field::command(rest, out, err),
        [x, ..] => {
            let hint = crate::cli::suggest(x, ["list", "write", "field"])
                .map_or(String::new(), |c| format!("\n  hint: did you mean '{c}'?"));
            usage_err(
                err,
                &format!("unknown action '{x}' (list, write, field){hint}"),
            )
        }
    }
}

fn write_cmd(args: &[&str], out: &mut String, err: &mut String) -> i32 {
    let (mut name, mut path) = (None, None);
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        match a {
            "-o" | "--out" => match it.next() {
                Some(p) => path = Some(*p),
                None => return usage_err(err, "-o needs a path"),
            },
            x if x.starts_with('-') => {
                return usage_err(err, &crate::cli::unknown_option(x, HELP.flags()));
            }
            x if name.is_none() => name = Some(x),
            x => return usage_err(err, &format!("write: unexpected argument {x:?}")),
        }
    }
    let Some(name) = name else {
        return usage_err(err, "write: a name is needed (fastspice networks list)");
    };
    let all = name == "all";
    let jobs: Vec<&Net> = if all {
        catalog().iter().collect()
    } else if let Some(n) = find(name) {
        vec![n]
    } else {
        let hint = crate::cli::suggest(name, catalog().iter().map(|n| n.name))
            .map_or(String::new(), |c| format!("\n  hint: did you mean '{c}'?"));
        return usage_err(
            err,
            &format!("unknown network {name:?} (fastspice networks list){hint}"),
        );
    };
    if path == Some("-") {
        if all {
            return usage_err(err, "-o - (stdout) needs one name");
        }
        out.push_str(&jobs[0].lib_text());
        return 0;
    }
    let base = PathBuf::from(path.unwrap_or("."));
    let to_dir = all || path.is_none() || Path::new(&base).is_dir();
    if to_dir && let Err(e) = std::fs::create_dir_all(&base) {
        let _ = writeln!(err, "fastspice networks: {}: {e}", base.display());
        return 4;
    }
    for n in jobs {
        let file = if to_dir {
            base.join(format!("{}.lib", n.name))
        } else {
            base.clone()
        };
        if let Err(e) = std::fs::write(&file, n.lib_text()) {
            let _ = writeln!(err, "fastspice networks: {}: {e}", file.display());
            return 4;
        }
        let _ = writeln!(out, "{}", file.display());
    }
    0
}

#[cfg(test)]
mod tests;
