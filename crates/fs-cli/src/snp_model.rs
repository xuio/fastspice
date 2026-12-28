//! `fastspice snp`: the `.tran` model of an S-parameter file, written to a file of its own.
//!
//! ```text
//! fastspice snp FILE.sNp [dc=..] [active=0|1] -o OUT.lib
//! fastspice snp FILE.sNp [dc=..] [active=0|1] -o OUT.fsmodel
//! fastspice snp FILE.fsmodel -o OUT.lib
//! ```
//!
//! The model is the one a run uses: the arguments are read as those of a `.snp` card, by the front
//! end itself ([`model_of`]), and the fit is that of [`fs_dev::snptran`]. The ending of the output
//! chooses its kind ([`Kind`]); `.lib`, `.sub` and `.cir` are a SPICE subcircuit
//! ([`fs_sparam::spice`]), `.fsmodel` is the model itself ([`fs_sparam::stored`]), for a `.snp` card
//! in place of the S-parameter file. It is also an input.
//!
//! The output is a function of the content of the file, the arguments, the name of the output and the
//! version of the program: no date, no path, no name of the input. A file that another program wrote
//! is never replaced, and nothing is written when there is no model.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_dev::snptran::Fitted;
use fs_front::vfs::Vfs;
use fs_front::{FrontOptions, Severity};
use fs_ir::Circuit;
use fs_sparam::model::Model;
use fs_sparam::spice::{Spice, safe_name, subcircuit};
use fs_sparam::stored::{self, CACHED, Fit, Form};
use fs_sparam::touchstone::{ReadOptions, ports_from_name, read_with};

use crate::cli::{Comp, Help, Pos, Section, flag, opt};
use crate::job::{self, JobError};

/// `fastspice snp --help`.
pub static HELP: Help = Help {
    name: "snp",
    summary: "Write the .tran model of an S-parameter file as a SPICE subcircuit or a model file",
    usage: &[
        "snp FILE.sNp -o OUT.lib [dc=V] [maxerr=V] [active=0|1]",
        "snp FILE.sNp -o OUT.fsmodel [dc=V] [maxerr=V] [active=0|1]",
        "snp FILE.fsmodel -o OUT.lib",
    ],
    about: "Fits the model that .tran uses for a .snp card and writes it as a subcircuit of R, C, E \
            and G parts with plain numbers, for fastspice, LTspice and ngspice. The name of the \
            subcircuit is that of the output file. Its nodes are those of the X part of a .snp card: \
            NAME has one node per port against ground, NAME_REF a common reference node last, \
            NAME_PAIRS two nodes per port. For a long line .tran uses a real delay, which such parts \
            cannot have: the subcircuit then has poles alone, and is refused if they miss the file. \
            With -o OUT.fsmodel the model itself is written, for a .snp card in place of the \
            S-parameter file: .tran gives the same result without a new fit.",
    positionals: &[Pos {
        name: "file",
        comp: Comp::Glob("*.(s<->p|S<->P|ts|TS|fsmodel)"),
        rest: false,
    }],
    sections: &[Section {
        title: "Options",
        opts: &[
            opt(
                "-o, --output",
                "OUT",
                Comp::File,
                "Output file; .lib, .sub or .cir: a subcircuit, .fsmodel: a model file. An existing file is replaced only if this \
                 command wrote it.",
            ),
            flag(
                "dc=VALUE",
                "S at 0 Hz as on the .snp card: open, short, thru or (S11,S12,S21,S22).",
            ),
            flag(
                "maxerr=VALUE",
                "Accept a model that misses the file by up to this value (0.01 to 0.1; default 0.03), \
                 as on the .snp card.",
            ),
            flag(
                "active=0|1",
                "Passive or active part; without it the data decides. An active part gets no passivity correction.",
            ),
        ],
    }],
    examples: &[
        (
            "snp conn.s4p -o conn.lib dc=thru",
            "Then: .include conn.lib and X1 a1 a2 b1 b2 CONN",
        ),
        (
            "snp cap.s2p -o cap.lib dc=open",
            "A capacitor measured in series",
        ),
        (
            "snp conn.s4p -o conn.fsmodel dc=thru",
            "Then: .snp CONN \"conn.fsmodel\"",
        ),
    ],
    exit_codes: &[
        ("0", "ok"),
        ("2", "usage error"),
        (
            "3",
            "no model, or one that has no such form; nothing written",
        ),
        (
            "4",
            "I/O error, or the output exists and is not from this command",
        ),
    ],
    hidden: false,
    extends: None,
};

/// What the ending of the output asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Spice,
    Model,
}

impl Kind {
    pub fn of(out: &Path) -> Result<Kind, String> {
        let e = out.extension().unwrap_or_default().to_string_lossy();
        match e.to_ascii_lowercase().as_str() {
            "lib" | "sub" | "cir" => Ok(Kind::Spice),
            "fsmodel" => Ok(Kind::Model),
            _ => Err(format!(
                "-o {}: the name must end in .lib, .sub or .cir (a SPICE subcircuit) or .fsmodel (a \
                 model file)",
                out.display()
            )),
        }
    }

    /// First line of every file of this kind: a file without it is never replaced.
    fn mark(self) -> &'static str {
        match self {
            Kind::Spice => "* fastspice snp",
            Kind::Model => "FSMODEL\n",
        }
    }
}

/// Name of the file in the deck that [`model_of`] reads; what the user sees has another one.
const INPUT: &str = "input-file";
/// Name of its `.snp` card there. No message has this word but as that name, which is taken out.
const CARD: &str = "input_card";

/// The model of a file and what a run would say about it.
pub struct FileModel {
    /// The model of a run; always `Ok`.
    pub fitted: Arc<Fitted>,
    /// Lines of the log of a run, `NOTICE: ..` or `WARNING: ..`, without the name of the file.
    pub notes: Vec<String>,
    circuit: Arc<Circuit>,
}

/// The deck that asks for the model: every port has two connections, so that nothing is said about
/// open ports.
fn deck(file: &str, args: &str, ports: usize) -> String {
    let nodes: String = (1..=ports).map(|k| format!(" p{k}")).collect();
    let loads: String = (1..=ports).map(|k| format!("R{k} p{k} 0 1\n")).collect();
    format!("* snp\n.snp {CARD} \"{file}\" {args}\nX1{nodes} {CARD}\n{loads}.tran 1\n.end\n")
}

/// Only what the values of a `.snp` card need: nothing that could end the card or begin another.
fn check_arg(a: &str) -> Result<(), String> {
    let bad = |c: char| !(c.is_ascii_alphanumeric() || "_=.,+-*/(){} ".contains(c));
    match a.chars().find(|c| bad(*c)) {
        Some(c) => Err(format!("{a:?}: {c:?} is not allowed here")),
        None => Ok(()),
    }
}

/// The model of the content `bytes` of a Touchstone file or a model file. `ext`: its ending (`s4p`), which gives the
/// number of ports; `args`: `key=value` as on a `.snp` card. Errors do not name the file.
pub fn model_of(bytes: &[u8], ext: &str, args: &[String]) -> Result<FileModel, JobError> {
    for a in args {
        check_arg(a).map_err(JobError::Usage)?;
    }
    let ext: String = ext.chars().filter(char::is_ascii_alphanumeric).collect();
    let file = format!("{INPUT}.{ext}");
    let clean = |t: &str| {
        t.replace(&format!("S-parameter file {file}: "), "")
            .replace(&format!("{file}: "), "")
            .replace(&file, "the file")
            .replace(&format!("{CARD}: "), "")
    };
    let refuse = |text: String| JobError::Declined(vec![finding(clean(&text))]);
    let opt = ReadOptions {
        ports: ports_from_name(&file),
        ..ReadOptions::default()
    };
    let ports = if stored::is_model(bytes) {
        stored::decode(bytes).map(|m| m.ports())
    } else {
        read_with(bytes, &opt).map(|t| t.net.n())
    }
    .map_err(|e| refuse(e.to_string()))?;
    let mut v = Vfs::default();
    v.add_bytes(
        "deck",
        deck(&file, &args.join(" "), ports).into_bytes().into(),
    );
    v.add_bytes(&file, bytes.into());
    v.add_resolution(file.clone(), "deck".into(), Some(file.clone()));
    let fo = FrontOptions {
        vfs: Some(Arc::new(v)),
        ..FrontOptions::default()
    };
    let d = job::guarded("the front end (fs-front)", || {
        fs_front::load(Path::new("deck"), &fo)
    })?
    .map_err(|e| JobError::Io(e.to_string()))?;
    let bad: Vec<String> = (d.diagnostics.iter())
        .filter(|x| matches!(x.severity, Severity::Error | Severity::Unsupported))
        .map(|x| x.message.clone())
        .collect();
    let c = match &d.circuits[..] {
        [c, ..] if bad.is_empty() && c.snps.len() == 1 => c,
        _ => return Err(refuse(bad.join("; "))),
    };
    let fitted =
        job::guarded("the fit", || fs_dev::snp::tran_model(&c.snps[0]))?.map_err(refuse)?;
    // whether it was fitted now is nothing of the model
    let notes = (fs_dev::snp::notices(c).iter())
        .filter(|t| !t.contains(CACHED))
        .map(|t| clean(t))
        .collect();
    let circuit = c.clone();
    Ok(FileModel {
        fitted,
        notes,
        circuit,
    })
}

fn finding(message: String) -> job::Finding {
    job::Finding {
        key: "snp:tran".into(),
        severity: Severity::Unsupported,
        loc: None,
        text: message.clone(),
        message,
    }
}

/// A model without delays, and its lines for the log.
pub struct Poles {
    fitted: Arc<Fitted>,
    pub notes: Vec<String>,
}

impl Poles {
    /// The model of a run, or for a long file, where a run takes a real delay, poles alone within the
    /// same limits. An error if there are none.
    pub fn of(m: &FileModel) -> Result<Poles, JobError> {
        let refuse = |t: String| JobError::Declined(vec![finding(t)]);
        let delay = match &*m.fitted {
            Ok(f) if matches!(f.form, Form::Poles(_)) => {
                return Ok(Poles {
                    fitted: m.fitted.clone(),
                    notes: m.notes.clone(),
                });
            }
            Ok(f) => f.error,
            Err(e) => return Err(refuse(e.clone())),
        };
        let fit = || fs_dev::snp::poles_alone(&m.circuit.snps[0]);
        let mut fit = job::guarded("the fit", fit)?.map_err(|e| {
            refuse(format!(
                "this file is long: .tran of fastspice uses a real delay for it, which R, C, E and G \
                 parts cannot have, and poles alone do not follow the file: {e}"
            ))
        })?;
        const MODEL: &str = "model for .tran: ";
        let mut notes: Vec<String> = (m.notes.iter())
            .filter(|n| !n.contains(MODEL))
            .cloned()
            .collect();
        fit.cached = false;
        let poles = fit.error;
        notes.push(format!(
            "NOTICE: .tran of fastspice uses a real delay for this file (largest error of S {delay:.1e}); \
             this subcircuit has poles instead (largest error of S {poles:.1e})"
        ));
        let lines = fs_dev::snptran::lines(&m.circuit, &fit);
        notes.extend((lines.iter()).map(|(l, t)| format!("{l}: {}", t.replace(MODEL, "poles: "))));
        Ok(Poles {
            fitted: Arc::new(Ok(fit)),
            notes,
        })
    }

    pub fn model(&self) -> &Model {
        self.parts().0
    }

    fn parts(&self) -> (&Model, &Fit) {
        if let Ok(f) = &*self.fitted
            && let Form::Poles(m) = &f.form
        {
            return (m, f);
        }
        unreachable!("Poles::of keeps poles only")
    }
}

/// The subcircuit `name` of a model. `args` as given, `digest`: SHA-256 of the file.
pub fn spice(m: &Poles, name: &str, args: &[String], digest: &str) -> Spice {
    let (model, fit) = m.parts();
    let p = model.ports();
    let z0 = &model.z0;
    let mut head = vec![
        format!(
            "{} ({}): model of an S-parameter file as a subcircuit",
            &Kind::Spice.mark()[2..],
            env!("CARGO_PKG_VERSION")
        ),
        format!("source: SHA-256 {digest}"),
        match args {
            [] => "options: none".into(),
            a => format!("options: {}", a.join(" ")),
        },
        if z0.iter().all(|z| *z == z0[0]) {
            format!("{p} port(s), reference impedance {} ohm", z0[0])
        } else {
            let z: Vec<String> = z0.iter().map(f64::to_string).collect();
            format!("{p} port(s), reference impedances {} ohm", z.join(", "))
        },
        if fit.passive {
            "passive".into()
        } else {
            "active part: not made passive, may be unstable".into()
        },
    ];
    head.extend(m.notes.iter().cloned());
    head.push(format!(
        "nodes: {name} = one per port, against ground; {name}_REF = the same and a common reference \
         node last; {name}_PAIRS = two per port (+ and -)"
    ));
    head.push("for .op, .dc, .ac and .tran; its noise is not that of the S-parameters".into());
    subcircuit(model, name, &head)
}

/// Whether `p` begins like a file of this command.
fn ours(p: &Path, kind: Kind) -> bool {
    use std::io::Read as _;
    let mut head = vec![0; kind.mark().len()];
    std::fs::File::open(p)
        .and_then(|mut f| f.read_exact(&mut head))
        .is_ok()
        && head == kind.mark().as_bytes()
}

/// Parts from which on other programs become slow.
const MANY_PARTS: usize = 10_000;

/// `fastspice snp ARGS`: prints, returns the exit code.
pub fn main(args: &[String]) -> i32 {
    let (mut out, mut err) = (String::new(), String::new());
    let code = run(args, &mut out, &mut err);
    print!("{out}");
    crate::cli::eprint(&err);
    code
}

/// [`main`] with the outputs as strings.
pub fn run(args: &[String], out: &mut String, err: &mut String) -> i32 {
    if args.is_empty() || args.iter().any(|a| matches!(a.as_str(), "-h" | "--help")) {
        out.push_str(&HELP.render(crate::cli::help_width()));
        return 0;
    }
    match go(args, out, err) {
        Ok(()) => 0,
        Err(JobError::Usage(m)) => {
            err.push_str(&crate::cli::usage_error("snp", &m));
            2
        }
        Err(e) => {
            let m = match &e {
                JobError::Declined(f) => {
                    let v: Vec<&str> = f.iter().map(|f| f.message.as_str()).collect();
                    format!("{} (nothing written)", v.join("; "))
                }
                e => e.message(),
            };
            let _ = writeln!(err, "error: {m}");
            e.exit_code()
        }
    }
}

fn go(args: &[String], out: &mut String, err: &mut String) -> Result<(), JobError> {
    let usage = |m: String| Err(JobError::Usage(m));
    let (mut file, mut target, mut card) = (None, None, Vec::new());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "-o" | "--output" => match it.next() {
                Some(v) if target.is_none() => target = Some(PathBuf::from(v)),
                Some(_) => return usage("-o is given twice".into()),
                None => return usage("-o needs a file".into()),
            },
            s if s.starts_with("--output=") && target.is_none() => {
                target = Some(PathBuf::from(&s["--output=".len()..]));
            }
            s if s.starts_with('-') && s.len() > 1 => {
                return usage(crate::cli::unknown_option(s, HELP.flags()));
            }
            // a value of the card, unless a file has that name
            s if s.contains('=') && (file.is_some() || !Path::new(s).exists()) => {
                card.push(s.to_string());
            }
            s if file.is_none() => file = Some(PathBuf::from(s)),
            s => return usage(format!("unexpected argument '{s}'")),
        }
    }
    let Some(file) = file else {
        return usage("an S-parameter file is needed".into());
    };
    let Some(target) = target else {
        return usage("-o OUT.lib or -o OUT.fsmodel is needed".into());
    };
    let kind = Kind::of(&target).map_err(JobError::Usage)?;
    if job::is_deck(&target, &file) {
        return usage(format!(
            "output -o {} is the input {}: it would be overwritten (choose another output)",
            target.display(),
            file.display()
        ));
    }
    let io = |p: &Path, e: std::io::Error| JobError::Io(format!("{}: {e}", p.display()));
    let bytes = std::fs::read(&file).map_err(|e| io(&file, e))?;
    // before the fit, which can take long
    if target.exists() && !ours(&target, kind) {
        return Err(JobError::Io(format!(
            "-o {}: the file exists and was not written by fastspice snp; choose another name",
            target.display()
        )));
    }
    let ext = file.extension().unwrap_or_default().to_string_lossy();
    let m = model_of(&bytes, &ext, &card)?;
    if kind == Kind::Model {
        for n in &m.notes {
            let _ = writeln!(err, "{n}");
        }
        std::fs::write(&target, stored::encode(&m.fitted)).map_err(|e| io(&target, e))?;
        if let Ok(f) = &*m.fitted {
            let _ = writeln!(
                out,
                "{}: model file, {} port(s), order {}, largest error of S {:.1e}",
                target.display(),
                f.ports(),
                f.order(),
                f.error
            );
        }
        return Ok(());
    }
    let m = Poles::of(&m)?;
    let digest = fs_analysis::sha256::hex(&fs_analysis::sha256::sha256(&bytes));
    let name = safe_name(&target.file_stem().unwrap_or_default().to_string_lossy());
    let s = spice(&m, &name, &card, &digest);
    for n in &m.notes {
        let _ = writeln!(err, "{n}");
    }
    std::fs::write(&target, &s.text).map_err(|e| io(&target, e))?;
    let _ = writeln!(
        out,
        "{}: subcircuit {name}, {} port(s), {} parts",
        target.display(),
        m.model().ports(),
        s.parts
    );
    if s.parts > MANY_PARTS {
        let _ = writeln!(
            err,
            "WARNING: {} parts are slow in every program; in fastspice the .snp card is much faster",
            s.parts
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The names of the deck made here are in no message, and the word `part` stays.
    #[test]
    fn messages_without_the_names_of_the_deck() {
        // a low pass with gain at its low end
        let mut text = String::from("# GHZ S RI R 50\n");
        for k in 0..=300 {
            let f = 0.02 * f64::from(k);
            let d = 1.0 + f * f / 4.0;
            let (re, im) = (0.9 / d, -0.45 * f / d);
            text += &format!("{f} 0.12 0 {re} {im} {re} {im} 0.12 0\n");
        }
        let run = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
            model_of(text.as_bytes(), "s2p", &args)
        };
        let notes = run(&["active=0", "maxerr=0.05"]).unwrap().notes.join("\n");
        assert!(
            notes.contains("an error in the data of a passive part: the model has none"),
            "{notes}"
        );
        let mut all = vec![notes];
        for (arg, start) in [
            ("maxerr=0.5", "maxerr=0.5: 0.01 to 0.1"),
            ("active=2", "active=2: 0 or 1"),
            ("dc=(1,2)", "dc= is open"),
            ("gain=1", "gain= is not supported"),
        ] {
            let e = run(&[arg]).err().unwrap().message();
            assert!(e.contains(start), "{arg}: {e}");
            all.push(e);
        }
        for t in &all {
            assert!(!t.contains(CARD) && !t.contains(INPUT), "{t}");
        }
    }
}
