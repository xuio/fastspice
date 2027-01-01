//! Structure pass: files, includes/libraries, and the definition tree of scopes.
//! Element cards are kept as text and interpreted per instance by the elaborator; definitions
//! (params, funcs, models, subcircuits) are indexed by case-folded name per scope.
//!
//! Duplicate definitions (probe `tests/decks/front/f4_*.net`, LTspice 17.2.4, F4):
//! - `.subckt` defined twice in one scope (same file or across includes): the FIRST wins
//!   (silently in LTspice; a Warning here when the bodies differ);
//! - `.model` defined twice: the LAST wins, LTspice warns "Multiple definitions of model";
//! - `.param` defined twice in one scope (same line, deck vs include, two includes): LTspice
//!   stops with "Fatal Error: Duplicate definitions for <name>" -> Error here;
//! - LTspice does NOT load `lib/cmp/standard.*` implicitly in batch mode (probe `f4_std.net`:
//!   "Unable to find definition of model 1n4148"); an undefined model is an error.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_ir::SrcLoc;

use crate::diag::Diags;
use crate::lex::{glue_param_list, kv, split_tokens};
use crate::source::{self, Card, SplitFile};
use crate::sx;
use crate::{FrontOptions, Severity, Swap, Swaps};

mod kept;
mod place;
pub use kept::{Library, Table};
pub use place::Place;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialect {
    LtSpice,
    PSpice,
    /// ngspice 47: forced by `FrontOptions::dialect` or a `.control` block in the
    /// main deck; an ngspice run reads every file it includes as ngspice.
    Ngspice,
    /// SIMetrix/SIMPLIS: a library file whose header carries the
    /// SIMPLIS library marker (`*?@ Start SIMPLIS ...`); read with the netlist preprocessor
    /// ([`crate::sx`]).
    Simetrix,
}

impl Dialect {
    pub fn prefix(self) -> &'static str {
        match self {
            Dialect::LtSpice => "lt",
            Dialect::PSpice => "ps",
            Dialect::Ngspice => "ng",
            Dialect::Simetrix => "sx",
        }
    }
}

#[derive(Clone, Debug)]
pub struct FileInfo {
    pub path: PathBuf,
    pub dialect: Dialect,
}

#[derive(Clone, Debug)]
pub struct ParamDef {
    pub name: String,
    pub text: String,
    pub loc: SrcLoc,
}

#[derive(Clone, Debug)]
pub struct FuncDef {
    pub args: Vec<String>,
    pub body: String,
    pub loc: SrcLoc,
}

#[derive(Clone, Debug)]
pub struct ModelDef {
    /// Lower-case name.
    pub name: String,
    /// Lower-case type as written (`d`, `nmos`, ...); empty for AKO without a type.
    pub type_name: String,
    /// AKO base model name (lower case).
    pub ako: Option<String>,
    /// Parameter text (without the enclosing parentheses).
    pub body: String,
    pub scope: usize,
    pub loc: SrcLoc,
    pub dialect: Dialect,
}

#[derive(Clone, Debug)]
pub struct ElemCard {
    pub text: String,
    pub loc: SrcLoc,
    pub dialect: Dialect,
}

/// The element family a model type belongs to (models of one name are kept per family, as in
/// LTspice 17.2.4: probes tests/decks/front/fe2/elem/dm_*). Unknown types are their own family;
/// an AKO model without a type is family "".
pub fn model_class(type_name: &str) -> &str {
    match type_name {
        "d" => "d",
        "sw" | "vswitch" => "sw",
        "csw" | "iswitch" => "csw",
        "nmos" | "pmos" | "vdmos" => "m",
        "npn" | "pnp" | "lpnp" => "q",
        "njf" | "pjf" => "j",
        "nigbt" | "pigbt" | "nmf" | "pmf" => "z",
        "res" | "r" => "r",
        "cap" | "c" => "c",
        "ind" | "l" => "l",
        t => t,
    }
}

#[derive(Clone, Debug)]
pub struct Scope {
    /// Lower-case subcircuit name ("" for the global scope).
    pub name: String,
    pub parent: Option<usize>,
    pub ports: Vec<String>,
    /// `params:` defaults on the `.subckt` line (name, value text).
    pub defaults: Vec<(String, String)>,
    pub params: HashMap<String, ParamDef>,
    /// The parameters (`params:` defaults and `.param`) that hold an `ERROR`/`STOP` assertion
    /// with a message ([`is_assertion`]), in card order: evaluated for every instance, used or
    /// not.
    pub asserts: Vec<ParamDef>,
    pub funcs: HashMap<String, FuncDef>,
    pub models: HashMap<String, usize>,
    /// Every definition of a model name in this scope, in card order. LTspice keeps one
    /// model per name and type class ([`model_class`]): `.model S SW(...)` and `.model S
    /// D(...)` are both found, by the element that fits (probes tests/decks/front/fe2/elem/dm_*).
    pub model_defs: HashMap<String, Vec<usize>>,
    pub subckts: HashMap<String, usize>,
    /// S-parameter blocks by lower-case name (index into [`Lib::snps`]).
    pub snps: HashMap<String, usize>,
    pub elems: Vec<ElemCard>,
    /// `vars:` defaults on a SIMetrix `.subckt` line (name, expression text).
    pub sx_vars: Vec<(String, String)>,
    /// Default nodes of the last ports: `OPTIONAL: node=default` of a PSpice file.
    pub optional: Vec<String>,
    /// The preprocessor program of a SIMetrix body: set once the body uses `vars:`,
    /// `.VAR`, `.IF`, `.WHILE`, `.ERROR` or a `{` line; then it holds every element card of
    /// the body (and `elems` stays empty), run per instance by the elaborator.
    pub sx: Option<Vec<crate::sx::Node>>,
    /// `.ic` / `.nodeset` cards (true = nodeset), applied per instance of this scope.
    pub ics: Vec<(ElemCard, bool)>,
    /// Card texts of the body, for duplicate comparison.
    pub signature: String,
    /// The body contains a Cadence-encrypted block.
    pub encrypted: bool,
    pub loc: SrcLoc,
    pub dialect: Dialect,
}

impl Scope {
    fn new(name: &str, parent: Option<usize>, loc: SrcLoc, dialect: Dialect) -> Scope {
        Scope {
            name: name.to_string(),
            parent,
            ports: Vec::new(),
            defaults: Vec::new(),
            asserts: Vec::new(),
            params: HashMap::new(),
            funcs: HashMap::new(),
            models: HashMap::new(),
            model_defs: HashMap::new(),
            subckts: HashMap::new(),
            snps: HashMap::new(),
            elems: Vec::new(),
            sx_vars: Vec::new(),
            optional: Vec::new(),
            sx: None,
            ics: Vec::new(),
            signature: String::new(),
            encrypted: false,
            loc,
            dialect,
        }
    }
}

/// A global dot card kept for the elaborator (analyses, options, .step, .save, .meas, ...).
#[derive(Clone, Debug)]
pub struct Directive {
    /// Lower-case card name without the dot (`tran`, `step`, `options`, ...).
    pub word: String,
    /// Text after the card name.
    pub rest: String,
    /// Whole card text.
    pub text: String,
    pub loc: SrcLoc,
    pub dialect: Dialect,
}

#[derive(Clone, Debug, Default)]
pub struct Lib {
    pub title: String,
    pub files: Vec<FileInfo>,
    pub scopes: Table<Scope>,
    pub models: Table<ModelDef>,
    pub directives: Vec<Directive>,
    /// `.global` node names (lower case).
    pub globals: Vec<String>,
    /// Files that are LTspice-encrypted binary models (declined, `lt:enc:binary`): their
    /// definitions are unknown, so unresolved names are reported as consequences.
    pub encrypted_files: Vec<u32>,
    /// Every path the loader opened (or found in its cache), as opened (the deck as given,
    /// include targets as resolved), with its canonical path: recorded for a multi-machine
    /// batch ([`crate::vfs`]).
    pub opened: Vec<(PathBuf, PathBuf)>,
    /// Every include resolution: (target as written, canonical path of the including file,
    /// the path as opened or `None` when not found), recorded for [`crate::vfs`].
    pub resolved: Vec<(String, PathBuf, Option<PathBuf>)>,
    /// `.hdl "file.va"` cards: resolved Verilog-A source paths in card order
    /// (deck syntax); compiled by fs-front (module names) and fs-dev (the kind).
    pub hdl: Vec<HdlFile>,
    /// Table files of lossy lines (`W ... N= FILE=`), read with the deck.
    pub line_files: Vec<crate::elab::line::LineFile>,
    /// The texts between `.file NAME` and `.endf`, by lower-case name; `None`: two that differ.
    pub texts: HashMap<String, Option<String>>,
    /// The files of `wavefile=` sources.
    pub wave_files: Vec<WaveFile>,
    /// The files that `.hb ... start=` names: file of the card, name as written, content.
    pub hb_starts: Vec<HbStartFile>,
    /// The files that `.tran ... start=` names.
    pub tran_starts: Vec<TranStartFile>,
    /// The files that `.loadbias` cards read: from the first to behind the last file id of each, the
    /// name as written, the card.
    pub bias_files: Vec<(std::ops::Range<u32>, String, SrcLoc)>,
    /// The files of `.step ... file=`.
    pub step_files: Vec<StepFile>,
    /// `.snp` cards (and `.model .. LIN TSTONEFILE=`) with their data, in card order.
    pub snps: Vec<crate::elab::snp::SnpCard>,
    /// `.ibis` cards with their files.
    pub ibis: Vec<crate::elab::ibis::IbisCard>,
    /// Scope of the built-in PSpice standard-library parts ([`PS_STDLIB`], P3), read
    /// only when a PSpice-dialect file names one of them that no file defines; its parts serve
    /// PSpice-dialect cards only, after every scope of the run.
    pub ps_stdlib: Option<usize>,
    /// File id of the built-in library text (not a file of the run: kept out of `Deck::files`).
    pub ps_stdlib_file: Option<u32>,
    /// PSpice's own model library ([`PS_NOM`]) as a PSpice deck names it, when it is not there
    pub ps_nom: Option<String>,
    /// So many scopes (but the global one) and models, those of a [`Library`], are known to have
    /// no random function ([`has_random`]).
    pub not_random: (usize, usize),
    /// Places whose part is chosen per run.
    pub places: Vec<Place>,
}

/// Text of the built-in PSpice standard-library parts (clean-room, P3).
pub const PS_STDLIB: &str = include_str!("ps_stdlib.lib");
/// Lower-case names [`PS_STDLIB`] defines.
pub const PS_STDLIB_NAMES: [&str; 8] = [
    "dbreak", "qbreakn", "qbreakp", "mbreakn", "mbreakp", "jbreakn", "jbreakp", "zx",
];

/// The [`PS_STDLIB_NAMES`] that are a whole token of a card of the file.
fn std_names(split: &SplitFile) -> &BTreeSet<&'static str> {
    split.std_names.get_or_init(|| {
        (split.cards.iter())
            .flat_map(|c| c.text.split(|ch: char| ch.is_ascii_whitespace()))
            .filter_map(|t| (PS_STDLIB_NAMES.into_iter()).find(|n| n.eq_ignore_ascii_case(t)))
            .collect()
    })
}

/// One `.hdl` Verilog-A source.
#[derive(Clone, Debug)]
pub struct HdlFile {
    /// resolved path
    pub path: String,
    pub loc: SrcLoc,
    /// modules of the file: name (as written) and port count
    pub modules: Vec<(String, usize)>,
}

#[derive(Clone)]
struct Loaded {
    id: u32,
    split: Arc<SplitFile>,
}

/// A file named by `.tran ... start=`: as [`HbStartFile`].
pub type TranStartFile = (
    u32,
    String,
    Result<std::sync::Arc<fs_ir::transtate::TranFile>, String>,
);

/// A file named by `.hb ... start=`: the deck file of the card, the name as written, the content.
pub type HbStartFile = (
    u32,
    String,
    Result<std::sync::Arc<fs_ir::hbfile::HbFile>, String>,
);

/// The file of a `wavefile=` source: file of the card, name as written, canonical path and content.
pub type WaveFile = (
    u32,
    String,
    Result<(String, std::sync::Arc<fs_ir::pcm::Pcm>), String>,
);

/// A file named by `.step ... file=`: the deck file of the card, the name as written, its words
/// with their line numbers.
pub type StepFile = (u32, String, Result<Vec<(usize, String)>, String>);

/// The file name in the word `start=<file>` of a `.hb` card.
pub(crate) fn start_of(word: &str) -> Option<&str> {
    let (key, v) = word.split_once('=')?;
    let v = v.trim_matches(['"', '\'']);
    (key.eq_ignore_ascii_case("start") && !v.is_empty()).then_some(v)
}

pub struct Loader<'a> {
    opts: &'a FrontOptions,
    pub lib: Lib,
    diags: &'a mut Diags,
    cache: HashMap<PathBuf, Loaded>,
    stack: Vec<PathBuf>,
    deck_dir: PathBuf,
    /// Files already reported as SIMetrix dialect (one `sx:dialect` per file).
    sx_files: Vec<u32>,
    /// Ngspice once the main deck is read as ngspice: every included file follows it (ngspice
    /// reads all files of a run with one parser).
    run_dialect: Option<Dialect>,
    /// Open `.IF`/`.WHILE` blocks of SIMetrix bodies, per scope.
    sx_open: HashMap<usize, Vec<crate::sx::Frame>>,
}

/// PSpice's own model libraries, which every deck it writes names, needed or not.
const PS_NOM: [&str; 2] = ["nom.lib", "nom_pspti.lib"];

/// Dot cards of the SIMetrix/SIMPLIS dialect that neither LTspice nor PSpice has
/// (`.simulator` blocks, `.node_map`, `.var`, `.if/.while` preprocessing, ...). Any of them declines the deck with `sx:dialect`.
const SIMETRIX_CARDS: [&str; 19] = [
    ".simulator",
    ".node_map",
    ".var",
    ".if",
    ".elseif",
    ".else",
    ".endif",
    ".while",
    ".endwhile",
    ".graph",
    ".post_process",
    ".required_version",
    ".global_node",
    ".license_feature",
    ".systemlib",
    ".globalvar",
    ".credit",
    ".file",
    ".endf",
];

/// Dialect of a library file from its header: an LTspice-port header
/// means LTspice; PSpice/Cadence markers mean PSpice; otherwise LTspice.
fn detect_dialect(text: &str) -> Dialect {
    let head: String = text.chars().take(4000).collect::<String>().to_lowercase();
    let first: String = head.lines().take(60).collect::<Vec<_>>().join("\n");
    // the SIMPLIS library marker as the first text of a line
    if first
        .lines()
        .any(|l| l.trim_start().starts_with("*?@ start simplis"))
    {
        return Dialect::Simetrix;
    }
    if first.contains("ltspice") && first.contains("port") {
        return Dialect::LtSpice;
    }
    if first.contains("simulator: pspice") || head.contains("$cdnenc") || first.contains("pspice") {
        return Dialect::PSpice;
    }
    Dialect::LtSpice
}

/// A library file written for SIMetrix or SIMPLIS without the marker line (SX-2): it has a
/// `.node_map` or `.simulator` card or, in a subcircuit, `vars:` on the `.subckt` card, `.var` or
/// `.if {`. LTspice and PSpice have none of them, so a file with one was refused before.
fn is_sx_library(text: &str) -> bool {
    let (mut sub, mut head) = (false, false);
    for line in text.lines() {
        let l = line.trim_start().as_bytes();
        let is = |w: &str| {
            l.len() >= w.len()
                && l[..w.len()].eq_ignore_ascii_case(w.as_bytes())
                && (l.get(w.len())).is_none_or(|c| c.is_ascii_whitespace() || *c == b'{')
        };
        let rest = |n: usize| l[n..].trim_ascii();
        match l.first() {
            Some(b'.') => {
                head = is(".subckt");
                sub = (sub || head) && !is(".ends");
                if is(".node_map")
                    || is(".simulator") && !rest(10).eq_ignore_ascii_case(b"default")
                    || sub && (is(".var") || is(".if") && rest(3).starts_with(b"{"))
                {
                    return true;
                }
            }
            Some(b'+' | b'*') | None => {}
            Some(_) => head = false,
        }
        let comment = matches!(l.first(), Some(b'*') | None);
        if head && !comment && l.windows(5).any(|w| w.eq_ignore_ascii_case(b"vars:")) {
            return true;
        }
    }
    false
}

/// ngspice control-language commands that run an analysis themselves (manual ch. 17.5).
const NG_CONTROL_ANALYSES: [&str; 11] = [
    "op", "tran", "ac", "dc", "noise", "tf", "pz", "sens", "disto", "pss", "sp",
];

/// Dialect of the main deck: ngspice if it has a `.control` block (a card neither LTspice nor
/// PSpice reads; ngspice's own example and test decks and xschem output carry one), else the
/// library rule [`detect_dialect`].
pub fn detect_deck_dialect(text: &str) -> Dialect {
    let control = text.lines().any(|l| {
        let t = l.trim_start();
        t.len() >= 8
            && t.as_bytes()[..8].eq_ignore_ascii_case(b".control")
            && t[8..].chars().next().is_none_or(char::is_whitespace)
    });
    if control {
        return Dialect::Ngspice;
    }
    match detect_dialect(text) {
        Dialect::LtSpice if is_simplis_deck(text) => Dialect::Simetrix,
        d => d,
    }
}

/// A main file for SIMPLIS without the marker line: it has an `.init` card, a `.pop` card with a
/// logic part as its trigger, or the option `psp_npt`. LTspice has none of them.
fn is_simplis_deck(text: &str) -> bool {
    text.lines().filter(|l| l.starts_with('.')).any(|l| {
        let l = l.to_ascii_lowercase();
        let has = |w: &str| l.contains(w);
        match l.split_whitespace().next() {
            Some(".init") => true,
            Some(".pop") => has("trig_gate="),
            Some(".option" | ".options") => has("psp_npt"),
            _ => false,
        }
    })
}

/// A file name of a deck with the separators of this system (rule of [`resolve_ci`]).
pub fn separators(name: &str) -> String {
    if cfg!(windows) {
        name.to_string()
    } else {
        name.replace('\\', "/")
    }
}

/// Resolve a path case-insensitively, component by component (the corpus
/// was written on case-insensitive file systems; backslashes are separators). On Windows the
/// text is kept as written (both separators are native there, and `\\server\share` stays a UNC
/// prefix); elsewhere backslashes become `/`. An absolute `rel` (root, drive or UNC prefix)
/// ignores `base`.
pub fn resolve_ci(base: &Path, rel: &str) -> Option<PathBuf> {
    use std::path::Component;
    let rel = separators(rel);
    let relp = Path::new(&rel);
    let direct = base.join(relp);
    if direct.is_file() {
        return Some(direct);
    }
    let mut cur = if relp.has_root() || relp.is_absolute() {
        PathBuf::new()
    } else {
        base.to_path_buf()
    };
    for comp in relp.components() {
        let name = match comp {
            Component::Prefix(_) | Component::RootDir => {
                cur.push(comp.as_os_str());
                continue;
            }
            Component::CurDir => continue,
            Component::ParentDir => {
                cur.push("..");
                continue;
            }
            Component::Normal(n) => n,
        };
        let exact = cur.join(name);
        if exact.exists() {
            cur = exact;
            continue;
        }
        let low = name.to_str()?.to_lowercase();
        let found = std::fs::read_dir(&cur).ok()?.flatten().find(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.to_lowercase() == low)
        })?;
        cur = found.path();
    }
    cur.is_file().then_some(cur)
}

/// `canonicalize`, falling back to the path itself, without Windows' verbatim prefix
/// (`\\?\C:\x` -> `C:\x`, `\\?\UNC\s\h\x` -> `\\s\h\x`) where the plain form names the same
/// file: verbatim paths take no `/` or `..` in later joins (relative includes) and would leak
/// into diagnostics and the IR. Paths too long for the plain form keep the prefix.
pub fn canonical(path: &Path) -> PathBuf {
    let c = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    strip_verbatim(c)
}

/// The plain form of a Windows verbatim path (see [`canonical`]); other paths are returned
/// unchanged (on every OS, so the rule is testable everywhere).
pub fn strip_verbatim(p: PathBuf) -> PathBuf {
    let Some(s) = p.to_str() else { return p };
    let plain = if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{r}")
    } else if let Some(r) = s.strip_prefix(r"\\?\") {
        let b = r.as_bytes();
        if b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\' {
            r.to_string()
        } else {
            return p;
        }
    } else {
        return p;
    };
    // MAX_PATH is 260 including the terminator; `.`/`..` components would change meaning
    if plain.len() >= 260 || plain.split('\\').any(|c| c == "." || c == "..") {
        return p;
    }
    PathBuf::from(plain)
}

/// The types of the global `.model` cards of a name (a binned set: of its first member).
fn model_types<'l>(lib: &'l Lib, name: &str) -> Vec<&'l str> {
    let n = name.to_lowercase();
    (lib.scopes.iter().enumerate())
        .filter(|(i, _)| *i == 0 || Some(*i) == lib.ps_stdlib)
        .filter_map(|(_, s)| (s.model_defs.get(&n)).or_else(|| s.model_defs.get(&format!("{n}.1"))))
        .flatten()
        .map(|&m| lib.models[m].type_name.as_str())
        .collect()
}

/// `name` is a global subcircuit.
fn is_subckt(lib: &Lib, name: &str) -> bool {
    let n = name.to_lowercase();
    (lib.scopes[0].subckts.contains_key(&n))
        || lib
            .ps_stdlib
            .is_some_and(|s| lib.scopes[s].subckts.contains_key(&n))
}

/// Which token of the card of the element `name` (lower case, at the top level) is the name of
/// its model or subcircuit: where the elaborator reads it.
pub(crate) fn model_at(lib: &Lib, name: &str, toks: &[String]) -> Result<usize, String> {
    let bare = |p: usize| toks.get(p).filter(|t| kv(t).is_none());
    let is_model = |p: usize| bare(p).is_some_and(|t| !model_types(lib, t).is_empty());
    let mos = |p: usize| {
        bare(p).is_some_and(|t| (model_types(lib, t).iter()).any(|t| matches!(*t, "nmos" | "pmos")))
    };
    let p = match name.chars().next().unwrap_or(' ') {
        'd' => 3,
        'w' | 'j' | 'z' => 4,
        's' => 5,
        'm' if mos(4) && mos(5) => 5,
        'm' | 'q' if is_model(4) => 4,
        'm' | 'q' => 5,
        'x' => {
            let params = |t: &String| {
                let l = t.to_ascii_lowercase();
                kv(t).is_some() || l.starts_with("params:") || l.starts_with("vars:")
            };
            toks.iter().position(params).unwrap_or(toks.len()) - 1
        }
        _ => {
            return Err(
                "a part of this kind has no model to exchange; give `value` instead".into(),
            );
        }
    };
    if p == 0 || bare(p).is_none() {
        return Err("its card has no model name".into());
    }
    Ok(p)
}

/// `.param` assignments: split at top-level `name=` (not `==`, `<=`, `>=`, `!=`), trailing
/// commas allowed; PSpice `.PARAM name value` without `=`.
pub fn split_assignments(rest: &str) -> Vec<(String, String)> {
    let b = rest.as_bytes();
    let mut starts: Vec<(usize, usize, String)> = Vec::new(); // (name start, value start, name)
    let mut depth = 0i32;
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        match c {
            // the message of an assertion: its brackets do not count
            b'"' if depth > 0 => {
                if let Some(n) = rest[i + 1..].find('"') {
                    i += n + 2;
                    continue;
                }
            }
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth -= 1,
            _ => {}
        }
        if depth == 0
            && (c.is_ascii_alphabetic() || c == b'_')
            && (i == 0 || matches!(b[i - 1], b' ' | b'\t' | b','))
        {
            let mut j = i;
            while j < b.len()
                && (b[j].is_ascii_alphanumeric() || matches!(b[j], b'_' | b'.' | b'#'))
            {
                j += 1;
            }
            let name = &rest[i..j];
            let mut k = j;
            while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
                k += 1;
            }
            if k < b.len() && b[k] == b'=' && (k + 1 >= b.len() || b[k + 1] != b'=') {
                let prev = rest[..i].trim_end();
                if !prev.ends_with(['<', '>', '!', '=']) {
                    starts.push((i, k + 1, name.to_string()));
                    i = k + 1;
                    continue;
                }
            }
            i = j;
            continue;
        }
        i += 1;
    }
    let mut out = Vec::new();
    for (idx, (_, vstart, name)) in starts.iter().enumerate() {
        let end = starts.get(idx + 1).map_or(rest.len(), |s| s.0);
        let v = rest[*vstart..end].trim().trim_end_matches(',').trim();
        out.push((name.clone(), v.to_string()));
    }
    if out.is_empty() {
        // PSpice `.PARAM name value`
        let t = rest.trim();
        if let Some(sp) = t.find(char::is_whitespace) {
            let (n, v) = t.split_at(sp);
            if n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                out.push((n.to_string(), v.trim().to_string()));
            }
        }
    }
    out
}

/// Symbols and sheets of blocks on disk, or from the replay table of a batch worker.
struct Folders<'a> {
    opts: &'a FrontOptions,
    deck_dir: &'a Path,
    lib: &'a mut Lib,
    /// Every symbol below the library folders by its lower-case file name, first path first.
    tree: Option<HashMap<String, PathBuf>>,
}

impl Folders<'_> {
    /// Folders with symbols: each library folder's `sym`, then the folder itself.
    fn roots(&self) -> Vec<PathBuf> {
        (self.opts.lib_dirs.iter())
            .flat_map(|d| [d.join("sym"), d.clone()])
            .filter(|d| d.is_dir())
            .collect()
    }

    fn in_tree(&mut self, file: &str) -> Option<PathBuf> {
        if self.tree.is_none() {
            let mut t = HashMap::new();
            for d in &self.opts.lib_dirs {
                // the folder given may be the symbol folder itself
                let sym = d.join("sym");
                symbols_below(if sym.is_dir() { &sym } else { d }, 0, &mut t);
            }
            self.tree = Some(t);
        }
        self.tree.as_ref()?.get(&file.to_lowercase()).cloned()
    }

    fn open(
        &mut self,
        target: &str,
        from: &str,
        find: impl FnOnce(&mut Self) -> Option<PathBuf>,
    ) -> Option<crate::asc::Page> {
        let from = PathBuf::from(from);
        let path = match &self.opts.vfs {
            Some(v) => v.resolve(target, &from),
            None => {
                let r = find(self);
                (self.lib.resolved).push((target.to_string(), from, r.clone()));
                r
            }
        }?;
        let raw = match &self.opts.vfs {
            Some(v) => v.read(&path).ok()?,
            None => {
                self.lib.opened.push((path.clone(), canonical(&path)));
                std::fs::read(&path).ok()?
            }
        };
        Some(crate::asc::Page {
            path: path.to_string_lossy().into_owned(),
            text: source::decode(&raw).0.into_owned(),
        })
    }
}

/// The symbol files below `dir`, folders in the order of their names.
fn symbols_below(dir: &Path, depth: u32, out: &mut HashMap<String, PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let (mut dirs, mut files) = (Vec::new(), Vec::new());
    for e in rd.flatten() {
        // the listing knows the type; only a link has to be followed
        let folder = match e.file_type() {
            Ok(t) if !t.is_symlink() => t.is_dir(),
            _ => e.path().is_dir(),
        };
        if folder { &mut dirs } else { &mut files }.push(e.path());
    }
    dirs.sort();
    files.sort();
    for p in files {
        if let Some(n) = p.file_name().and_then(|n| n.to_str()) {
            let n = n.to_lowercase();
            if n.ends_with(".asy") {
                out.entry(n).or_insert(p);
            }
        }
    }
    if depth < 8 {
        for d in dirs {
            symbols_below(&d, depth + 1, out);
        }
    }
}

impl crate::asc::Shelf for Folders<'_> {
    /// Beside the sheet, beside the deck, then the library folders with the symbol's own folder;
    /// after that by the file name alone, as sheets often leave the folder out.
    fn symbol(&mut self, name: &str, from: &str) -> Option<crate::asc::Page> {
        let target = format!("{name}.asy");
        self.open(&target, from, |s| {
            let beside = Path::new(from).parent().map(Path::to_path_buf);
            let mut bases = vec![beside.unwrap_or_default(), s.deck_dir.to_path_buf()];
            let file = target.rsplit('/').next().unwrap_or(&target);
            bases.extend(s.roots());
            (bases.iter().find_map(|b| resolve_ci(b, &target)))
                .or_else(|| bases.iter().find_map(|b| resolve_ci(b, file)))
                .or_else(|| s.in_tree(file))
        })
    }

    fn sheet(&mut self, name: &str, symbol: &str, from: &str) -> Option<crate::asc::Page> {
        let target = format!("{name}.asc");
        self.open(&target, from, |s| {
            let dirs = [Path::new(from).parent(), Path::new(symbol).parent()];
            (dirs.into_iter().flatten())
                .chain([s.deck_dir])
                .find_map(|b| resolve_ci(b, &target))
        })
    }

    fn searched(&self) -> String {
        let mut v = vec!["the folder of the schematic".to_string()];
        v.extend(self.roots().iter().map(|d| d.display().to_string()));
        v.join(", ")
    }
}

impl<'a> Loader<'a> {
    pub fn new(opts: &'a FrontOptions, diags: &'a mut Diags, deck_dir: &Path) -> Self {
        Loader {
            opts,
            lib: Lib::default(),
            diags,
            cache: HashMap::new(),
            stack: Vec::new(),
            deck_dir: deck_dir.to_path_buf(),
            sx_files: Vec::new(),
            run_dialect: None,
            sx_open: HashMap::new(),
        }
    }

    /// One card of an ngspice `.control` ... `.endc` block (the control language is a script
    /// run around the simulation, not netlist cards). The block is skipped with a note; one that
    /// runs an analysis command itself declines the deck (`ng:control:analysis`): its results
    /// come from the script, which is not implemented yet.
    fn control_card(
        &mut self,
        word: &str,
        loc: SrcLoc,
        control: &mut Option<(SrcLoc, Vec<String>)>,
    ) {
        match control {
            None => *control = Some((loc, Vec::new())),
            Some((start, cmds)) => {
                if word == ".endc" {
                    let (start, cmds) = (*start, std::mem::take(cmds));
                    *control = None;
                    if cmds.is_empty() {
                        self.diags.push(
                            Severity::Notice,
                            "ng:control",
                            Some(start),
                            ".control block ignored (ngspice control language not supported yet; the deck's dot analyses run)",
                        );
                    } else {
                        self.diags.push(
                            Severity::Unsupported,
                            "ng:control:analysis",
                            Some(start),
                            format!(
                                ".control block runs analysis commands ({}); the ngspice control language is not supported yet",
                                cmds.join(", ")
                            ),
                        );
                    }
                } else if NG_CONTROL_ANALYSES.contains(&word) && !cmds.iter().any(|c| c == word) {
                    cmds.push(word.to_string());
                }
            }
        }
    }

    fn read(&mut self, path: &Path, is_deck: bool) -> std::io::Result<Loaded> {
        let canon = match &self.opts.vfs {
            Some(v) => v.canonical(path)?,
            None if is_deck && self.opts.swaps.name_only => path.to_path_buf(),
            None => canonical(path),
        };
        self.lib.opened.push((path.to_path_buf(), canon.clone()));
        if let Some(l) = self.cache.get(&canon) {
            return Ok(Loaded {
                id: l.id,
                split: l.split.clone(),
            });
        }
        let raw = match (&self.opts.swaps.text, &self.opts.vfs) {
            (Some(t), _) if is_deck => t.to_vec(),
            (_, Some(v)) => v.read(path)?,
            (_, None) => std::fs::read(path)?,
        };
        let mut included_sheet = false;
        let (split, dialect) = if source::is_lt_binary(&raw) {
            let s = SplitFile {
                binary: true,
                encoding: "lt-binary",
                ..SplitFile::default()
            };
            (s, Dialect::LtSpice)
        } else {
            let (mut text, _enc) = source::decode(&raw);
            let sheet = crate::asc::is_sheet(&text);
            if sheet && is_deck {
                text = self.schematic(path, &text).into();
            } else if sheet {
                included_sheet = true;
                text = "".into();
            }
            let dialect = match (self.run_dialect, is_deck) {
                (Some(d), _) => d,
                (None, true) if sheet => self.opts.dialect.unwrap_or(Dialect::LtSpice),
                (None, true) => self
                    .opts
                    .dialect
                    .unwrap_or_else(|| match &self.opts.library {
                        Some(l) => detect_deck_dialect(&(l.cards() + &text)),
                        None => detect_deck_dialect(&text),
                    }),
                (None, false) if is_sx_library(&text) => Dialect::Simetrix,
                (None, false) => detect_dialect(&text),
            };
            if is_deck && dialect == Dialect::Ngspice {
                self.run_dialect = Some(Dialect::Ngspice);
            }
            let split = if dialect == Dialect::PSpice {
                source::split_ps(&text, is_deck)
            } else {
                source::split(&text, is_deck)
            };
            (split, dialect)
        };
        let split = Arc::new(split);
        let id = self.lib.files.len() as u32;
        self.lib.files.push(FileInfo {
            path: canon.clone(),
            dialect,
        });
        if included_sheet {
            self.diags.push(
                Severity::Unsupported,
                "asc:include",
                Some(SrcLoc { file: id, line: 1 }),
                "this is a schematic, which cannot be included; `fastspice netlist` writes its netlist",
            );
        }
        for (l, sev, key, msg) in &split.ps_rules {
            self.diags
                .push(*sev, *key, Some(SrcLoc { file: id, line: *l }), msg.clone());
        }
        for &l in &split.orphan_continuations {
            self.diags.push(
                Severity::Warning,
                "syntax:continuation-without-card",
                Some(SrcLoc { file: id, line: l }),
                "'+' continuation line without a preceding card (ignored)",
            );
        }
        self.cache.insert(
            canon,
            Loaded {
                id,
                split: split.clone(),
            },
        );
        Ok(Loaded { id, split })
    }

    /// The netlist of the schematic `text` ([`crate::asc`]); only its title if it cannot be read
    /// (the messages say why).
    pub(crate) fn schematic(&mut self, path: &Path, text: &str) -> String {
        let page = crate::asc::Page {
            path: path.to_string_lossy().into_owned(),
            text: text.to_string(),
        };
        let title = format!("* {}", page.path);
        let mut shelf = Folders {
            opts: self.opts,
            deck_dir: &self.deck_dir,
            lib: &mut self.lib,
            tree: None,
        };
        let n = crate::asc::netlist(&page, &title, &mut shelf);
        let failed = n.failed();
        for m in n.messages {
            let loc = SrcLoc {
                file: 0,
                line: m.line,
            };
            self.diags.push(m.severity, m.key, Some(loc), m.text);
        }
        // from here on messages about a card name the line of the schematic
        self.diags.sheet = Some(std::sync::Arc::new(n.lines));
        if failed { title } else { n.text }
    }

    /// Load the deck (top-level file) and everything it includes.
    pub fn load_deck(&mut self, path: &Path) -> std::io::Result<()> {
        let f = self.read(path, true)?;
        self.lib.title = f.split.title.clone();
        self.lib.scopes.push(Scope::new(
            "",
            None,
            SrcLoc {
                file: f.id,
                line: 1,
            },
            self.lib.files[f.id as usize].dialect,
        ));
        if f.split.cards.first().is_some_and(|c| c.line == 2) && self.lib.title.starts_with('.') {
            self.diags.push(
                Severity::Warning,
                "syntax:title-is-card",
                Some(SrcLoc {
                    file: f.id,
                    line: 1,
                }),
                "the first line is the title and is ignored, but it looks like a dot card",
            );
        }
        if f.split.binary {
            self.binary_file(f.id, None);
            return Ok(());
        }
        self.stack.push(path.to_path_buf());
        if let Some(l) = &self.opts.library {
            self.start_from(l);
        }
        let mut scopes = vec![0usize];
        self.process(
            f.id,
            &f.split.clone().cards,
            &f.split,
            &mut scopes,
            None,
            false,
        );
        self.stack.pop();
        self.ps_stdlib();
        Ok(())
    }

    /// Other parts on the board ([`FrontOptions::swaps`]): reads the extra files as `.lib` cards of
    /// the deck, then writes the new model or subcircuit name on the element cards. From there on
    /// it is the deck with these names typed in. What a file adds must not change other parts.
    pub fn swap(&mut self) {
        let swaps = &self.opts.swaps;
        if *swaps == Swaps::default() {
            return;
        }
        let at = SrcLoc { file: 0, line: 1 };
        let (scopes, models) = (self.lib.scopes.len(), self.lib.models.len());
        for f in &swaps.files {
            self.include(&f.to_string_lossy(), None, at, &mut vec![0], "lib", true);
        }
        let mut twice: Vec<(SrcLoc, String)> = Vec::new();
        for s in self.lib.scopes.iter().skip(scopes) {
            if let Some(n) = s.name.strip_suffix("#dup")
                && s.parent == Some(0)
                && let Some(&first) = self.lib.scopes[0].subckts.get(n)
                && (first < scopes || !swaps.places.is_empty())
                && self.lib.scopes[first].signature != s.signature
            {
                twice.push((s.loc, format!("the subcircuit {n}")));
            }
        }
        for (i, m) in self.lib.models.iter().enumerate().skip(models) {
            if m.scope != 0 {
                continue;
            }
            let class = model_class(&m.type_name);
            // the files of a list of parts must agree with each other too
            let before = if swaps.places.is_empty() { models } else { i };
            let old = (self.lib.models.iter().take(before))
                .filter(|o| o.scope == 0 && o.name == m.name && model_class(&o.type_name) == class)
                .last();
            if old
                .is_some_and(|o| (&o.type_name, &o.ako, &o.body) != (&m.type_name, &m.ako, &m.body))
            {
                twice.push((m.loc, format!("the model {}", m.name)));
            }
        }
        for (loc, what) in twice {
            self.diags.push(
                Severity::Error,
                "fs:swap:defined-twice",
                Some(loc),
                format!("{what} is in the deck already, with other content; rename one of them"),
            );
        }
        let op = self.lib.directives.iter().any(|d| d.word == "op");
        for v in &swaps.values {
            if !op {
                let m = "a goal can name a value itself only if the deck has .op; for another \
                         analysis write a .meas card and name that";
                (self.diags).push(Severity::Error, "fs:swap", None, format!("{v}: {m}"));
                continue;
            }
            let rest = format!("op {v} max {v}");
            self.lib.directives.push(Directive {
                word: "meas".into(),
                text: format!(".meas {rest}"),
                rest,
                loc: at,
                dialect: Dialect::LtSpice,
            });
        }
        for s in &swaps.parts {
            if let Err(m) = self.swap_name(s) {
                let m = format!("{}: {m}", s.elem);
                self.diags.push(Severity::Error, "fs:swap", None, m);
            }
        }
        for p in &swaps.places {
            if let Err(m) = self.place(p) {
                let m = format!("{}: {m}", p.elem);
                self.diags.push(Severity::Error, "fs:swap", None, m);
            }
        }
    }

    fn swap_name(&mut self, s: &Swap) -> Result<(), String> {
        let low = s.elem.trim().to_lowercase();
        let new = s.model.trim();
        if split_tokens(new).len() != 1 || kv(new).is_some() {
            return Err(format!(
                "{new:?} is not the name of a model or a subcircuit"
            ));
        }
        let lib = &self.lib;
        let (at, mut toks) = place::top_card(lib, &low)?;
        let p = model_at(lib, &low, &toks)?;
        let letter = low.chars().next().unwrap_or(' ');
        if letter == 'x' && !is_subckt(lib, new) {
            return Err(format!(
                "there is no subcircuit {new} in the deck or in the given file"
            ));
        }
        if letter != 'x' && model_types(lib, new).is_empty() {
            return Err(if is_subckt(lib, new) {
                format!("{new} is a subcircuit, and this part takes a .model; make it an X part")
            } else {
                format!("there is no model {new} in the deck or in the given file")
            });
        }
        toks[p] = new.to_string();
        self.lib.scopes[0].elems[at].text = toks.join(" ");
        Ok(())
    }

    /// The cards of every file read so far, by file id.
    pub(crate) fn splits(&self) -> HashMap<u32, Arc<SplitFile>> {
        (self.cache.values())
            .map(|l| (l.id, l.split.clone()))
            .collect()
    }

    /// Reads [`PS_STDLIB`] into its own scope when a PSpice-dialect file of the run names one of
    /// its parts (a whole token of a card) and no scope defines that name (P3). Runs
    /// without such a name are unchanged.
    fn ps_stdlib(&mut self) {
        let defined = |lib: &Lib, n: &str| {
            lib.scopes
                .iter()
                .any(|s| s.subckts.contains_key(n) || s.models.contains_key(n))
        };
        let wanted = (self.cache.values())
            .filter(|l| self.lib.files[l.id as usize].dialect == Dialect::PSpice)
            .flat_map(|l| std_names(&l.split))
            .any(|n| !defined(&self.lib, n));
        if !wanted {
            return;
        }
        let id = self.lib.files.len() as u32;
        self.lib.files.push(FileInfo {
            path: PathBuf::from("<fastspice PSpice standard library>"),
            dialect: Dialect::PSpice,
        });
        let split = source::split_ps(PS_STDLIB, false);
        let sc = self.lib.scopes.len();
        self.lib.scopes.push(Scope::new(
            "",
            None,
            SrcLoc { file: id, line: 1 },
            Dialect::PSpice,
        ));
        let mut scopes = vec![sc];
        self.process(id, &split.cards, &split, &mut scopes, None, true);
        self.lib.ps_stdlib = Some(sc);
        self.lib.ps_stdlib_file = Some(id);
    }

    /// An LTspice-encrypted binary model file (D19): declined, never read as text.
    fn binary_file(&mut self, id: u32, from: Option<SrcLoc>) {
        if !self.lib.encrypted_files.contains(&id) {
            self.lib.encrypted_files.push(id);
        }
        let path = self.lib.files[id as usize].path.display().to_string();
        let via = match from {
            Some(l) => format!(
                " (included from {}:{})",
                self.lib.files[l.file as usize].path.display(),
                l.line
            ),
            None => String::new(),
        };
        self.diags.push(
            Severity::Unsupported,
            "lt:enc:binary",
            Some(SrcLoc { file: id, line: 1 }),
            format!(
                "{path} is an LTspice-encrypted model file (<Binary File>){via}; encrypted models are declined (D19)"
            ),
        );
    }

    fn loc(file: u32, c: &Card) -> SrcLoc {
        SrcLoc { file, line: c.line }
    }

    /// Search order for an include target: the including file's directory, the deck
    /// directory, then each LTspice library directory and its `sub/` and `cmp/` (D18).
    fn resolve_include(&mut self, target: &str, from: &Path) -> Option<PathBuf> {
        if let Some(v) = &self.opts.vfs {
            return v.resolve(target, from);
        }
        let from_dir = from.parent().unwrap_or(Path::new("."));
        let mut bases: Vec<PathBuf> = vec![from_dir.to_path_buf(), self.deck_dir.clone()];
        for d in &self.opts.lib_dirs {
            bases.push(d.clone());
            bases.push(d.join("sub"));
            bases.push(d.join("cmp"));
        }
        let r = bases.iter().find_map(|b| resolve_ci(b, target));
        self.lib
            .resolved
            .push((target.to_string(), from.to_path_buf(), r.clone()));
        r
    }

    fn include(
        &mut self,
        target: &str,
        section: Option<&str>,
        card_loc: SrcLoc,
        scopes: &mut Vec<usize>,
        word: &str,
        lib_mode: bool,
    ) {
        let from = self.lib.files[card_loc.file as usize].path.clone();
        let Some(path) = self.resolve_include(target, &from) else {
            let key = if target.contains('@') {
                "lt:include:template-placeholder"
            } else {
                "lt:include:missing"
            };
            let mut sev = Severity::Error;
            let mut m = format!(".{word} target not found: {target}");
            // LTspice's netlist of a schematic always names these, also with no model from them
            if self.diags.sheet.is_some() && crate::asc::STANDARD.iter().any(|s| s.2 == target) {
                sev = Severity::Note;
                m += " (LTspice's models; not needed when the schematic has its own)";
            }
            let file = target.rsplit(['/', '\\']).next().unwrap_or(target);
            if self.lib.scopes[0].dialect == Dialect::PSpice
                && PS_NOM.iter().any(|n| file.eq_ignore_ascii_case(n))
            {
                sev = Severity::Notice;
                m += " (PSpice's own models; not needed when the deck's files define every part, \
                      else name its folder with --lib)";
                self.lib.ps_nom = Some(file.to_string());
            }
            self.diags.push(sev, key, Some(card_loc), m);
            return;
        };
        if self.stack.iter().any(|p| p == &path) || self.stack.len() > 64 {
            self.diags.push(
                Severity::Error,
                "lt:include:recursive",
                Some(card_loc),
                format!("recursive include of {}", path.display()),
            );
            return;
        }
        let f = match self.read(&path, false) {
            Ok(f) => f,
            Err(e) => {
                self.diags.push(
                    Severity::Error,
                    "lt:include:unreadable",
                    Some(card_loc),
                    format!("cannot read {}: {e}", path.display()),
                );
                return;
            }
        };
        if f.split.binary {
            self.binary_file(f.id, Some(card_loc));
            return;
        }
        self.stack.push(path);
        let depth = scopes.len();
        self.process(
            f.id,
            &f.split.cards.clone(),
            &f.split,
            scopes,
            section,
            lib_mode,
        );
        if scopes.len() > depth {
            self.diags.push(
                Severity::Error,
                "syntax:subckt-unterminated",
                Some(SrcLoc {
                    file: f.id,
                    line: 1,
                }),
                format!(
                    ".subckt {} (line {}) without .ends at the end of an included file",
                    self.lib.scopes[scopes[depth]].name, self.lib.scopes[scopes[depth]].loc.line
                ),
            );
            scopes.truncate(depth);
        }
        self.stack.pop();
    }

    /// `.func f(x) {...}`, also written `.param f(x)='...'`.
    #[cold]
    fn func_card(&mut self, sc: usize, rest: &str, loc: SrcLoc) {
        match parse_func(rest) {
            Some((name, args, body)) => {
                // LTspice 17.2.4 (probes tests/decks/devprobe/tg_func_dup,
                // bp_func_*): a second global definition of the name (any arity,
                // same body or unused included) or a global .param of that name is
                // the fatal "Duplicate definitions for f"; in a subcircuit the
                // first definition is used; a local .func shadows a global one
                let scope = &mut self.lib.scopes[sc];
                let global = scope.parent.is_none();
                if global && (scope.funcs.contains_key(&name) || scope.params.contains_key(&name)) {
                    self.diags.push(
                                    Severity::Error,
                                    "lt:func:duplicate",
                                    Some(loc),
                                    format!(
                                        "duplicate definition of {name} (LTspice: \"Fatal Error: Duplicate definitions for {name}\")"
                                    ),
                                );
                } else {
                    let sub = scope.name.clone();
                    match scope.funcs.entry(name) {
                        std::collections::hash_map::Entry::Occupied(o) => {
                            self.diags.push(
                                            Severity::Warning,
                                            "lt:func:duplicate-local",
                                            Some(loc),
                                            format!(
                                                "duplicate .func {} in subcircuit {sub}: the first definition is used",
                                                o.key()
                                            ),
                                        );
                        }
                        std::collections::hash_map::Entry::Vacant(v) => {
                            v.insert(FuncDef { args, body, loc });
                        }
                    }
                }
            }
            None => self.diags.push(
                Severity::Error,
                "syntax:func",
                Some(loc),
                format!("unparsable .func {rest}"),
            ),
        }
    }

    /// A Cadence-encrypted block at `line`, attributed to the scope open at that point: inside a
    /// subcircuit the subcircuit is marked (declined when instantiated; LTspice reads the payload
    /// as cards and stops, probe `fe/enc_cdn_use`, but runs when it is not instantiated,
    /// `fe/enc_cdn_plain`). Outside a subcircuit LTspice ignores the payload in a `.lib` file
    /// (`fe/enc_cdn_plain`) and stops on it in a deck or `.include`d file (`fe/enc_cdn_inc`).
    fn encrypted_block(&mut self, file: u32, line: u32, scopes: &[usize], lib_top: bool) {
        let sc = *scopes.last().expect("scope");
        let loc = SrcLoc { file, line };
        if sc != 0 && !lib_top {
            self.lib.scopes[sc].encrypted = true;
        } else if lib_top {
            self.diags.push(
                Severity::Note,
                "lt:enc:lib-top",
                Some(loc),
                "Cadence-encrypted block outside a subcircuit of a .lib file skipped (LTspice ignores it)",
            );
        } else {
            self.diags.push(
                Severity::Unsupported,
                "lt:enc",
                Some(loc),
                "Cadence-encrypted block outside a subcircuit (LTspice reads its payload as cards and stops)",
            );
        }
    }

    /// A dot card inside a subcircuit body that no earlier arm handles (`word`: lower case).
    /// LTspice 17.2.4 (probes `tests/decks/front/fe2/subdot/`):
    /// - `.temp`, `.options`, `.step` (and words starting with `.temp`/`.opt`/`.step`): "Unknown
    ///   control card", the run goes on without them (`sd_temp`, `sd_tempx`, `sd_opt`,
    ///   `sd_step`): ignored with a Warning;
    /// - `.timedomain` (in 972 of ADI's subcircuit models): no message, and the raws of `.tran`
    ///   and `.ac` runs are bitwise equal with and without it: ignored with a Note;
    /// - `.tran` and `.meas` act from inside a subcircuit (`sd_tran`, `sd_meas`), and the card
    ///   word is matched by its prefix (`.paramz`, `.funcx`, `.endss`/`.endsx` act as `.param`,
    ///   `.func`, `.ends`; `.modelz dd D(..)` defines a model named `z`: `sd_paramz`, `sd_funcx`,
    ///   `sd_endss`, `sd_endsx`, `sd_modelz`). Every other word is declined (Unsupported):
    ///   ignoring it could silently change the circuit, the analyses or the measurements.
    fn subckt_dot_card(&mut self, word: &str, dprefix: &str, loc: SrcLoc) {
        let w = &word[1..];
        if w.starts_with("temp") || w.starts_with("opt") || w.starts_with("step") {
            self.diags.push(
                Severity::Warning,
                format!("{dprefix}:dot:{w}:in-subckt"),
                Some(loc),
                format!("{word} inside a subcircuit is ignored (LTspice: unknown control card)"),
            );
        } else if w == "timedomain" {
            self.diags.push(
                Severity::Note,
                format!("{dprefix}:dot:timedomain"),
                Some(loc),
                ".timedomain ignored (no effect on results)",
            );
        } else {
            self.diags.push(
                Severity::Unsupported,
                format!("{dprefix}:dot:{w}:in-subckt"),
                Some(loc),
                format!("{word} inside a subcircuit (LTspice may act on it) is not supported"),
            );
        }
    }

    /// Append an element card to scope `sc`: to its preprocessor program once the body has
    /// one (the innermost open block first), else to its element list.
    fn push_elem(&mut self, sc: usize, card: ElemCard) {
        if let Some(name) = crate::elab::line::table_name(&card.text) {
            self.line_file(card.loc.file, name);
        }
        if let Some(name) = crate::files::wavefile_of(&card.text) {
            self.wave_file(card.loc.file, name);
        }
        if card.text.starts_with(['x', 'X'])
            && card.text.contains('.')
            && let Some((c, ..)) = crate::elab::snp::on_line(&split_tokens(&card.text), card.loc)
            && !self.lib.scopes[sc].snps.contains_key(&c.name)
        {
            self.snp_card(sc, c);
        }
        if self.lib.scopes[sc].sx.is_some() {
            self.sx_push(sc, sx::Node::Card(card));
        } else {
            self.lib.scopes[sc].elems.push(card);
        }
    }

    /// Reads a data file named by a card of file `from`, found like an `.include`: its canonical
    /// path and content, or why there is none.
    fn data_file(&mut self, from: u32, name: &str) -> Result<(String, Vec<u8>), String> {
        let path = self.data_path(from, name)?;
        self.open_data(path)
    }

    fn data_path(&mut self, from: u32, name: &str) -> Result<PathBuf, String> {
        let base = self.lib.files[from as usize].path.clone();
        (self.resolve_include(name, &base)).ok_or_else(|| "file not found".to_string())
    }

    /// Canonical path and content of a file, recorded as read.
    fn open_data(&mut self, path: PathBuf) -> Result<(String, Vec<u8>), String> {
        let (canon, raw) = match &self.opts.vfs {
            Some(v) => (v.canonical(&path), v.read(&path)),
            None => (Ok(canonical(&path)), std::fs::read(&path)),
        };
        match (canon, raw) {
            (Ok(c), Ok(raw)) => {
                self.lib.opened.push((path, c.clone()));
                Ok((c.to_string_lossy().into_owned(), raw))
            }
            (Err(e), _) | (_, Err(e)) => Err(e.to_string()),
        }
    }

    /// Reads a lossy line's table file (`W ... FILE=`).
    fn line_file(&mut self, from: u32, name: String) {
        if (self.lib.line_files.iter()).any(|l| l.from == from && l.name == name) {
            return;
        }
        let data = self.data_file(from, &name);
        let line = crate::elab::line::LineFile { from, name, data };
        self.lib.line_files.push(line);
    }

    /// Reads the file of a `wavefile=` source.
    fn wave_file(&mut self, from: u32, name: String) {
        if (self.lib.wave_files.iter()).any(|l| l.0 == from && l.1 == name) {
            return;
        }
        let file = (self.data_file(from, &name))
            .and_then(|(path, raw)| Ok((path, fs_ir::pcm::Pcm::read(raw)?.into())));
        self.lib.wave_files.push((from, name, file));
    }

    /// Reads the file of `.tran ... start=`.
    fn tran_start(&mut self, from: u32, rest: &str) {
        for name in split_tokens(rest).iter().filter_map(|t| start_of(t)) {
            if (self.lib.tran_starts.iter()).any(|s| s.0 == from && s.1 == name) {
                continue;
            }
            let file = self.data_file(from, name).and_then(|(_, raw)| {
                let text = String::from_utf8(raw).map_err(|_| "it is damaged".to_string())?;
                fs_ir::transtate::TranFile::parse(&text, fs_ir::PRODUCT_VERSION)
            });
            let file = file.map(std::sync::Arc::new);
            self.lib.tran_starts.push((from, name.to_string(), file));
        }
    }

    /// Reads the file of `.step ... file=`.
    fn step_file(&mut self, from: u32, rest: &str) {
        let Some(name) = crate::step::file_of(&split_tokens(rest)) else {
            return;
        };
        if (self.lib.step_files.iter()).any(|s| s.0 == from && s.1 == name) {
            return;
        }
        let file = (self.data_file(from, &name))
            .map(|(_, raw)| crate::step::file_words(&source::decode(&raw).0));
        self.lib.step_files.push((from, name, file));
    }

    /// Reads the file of `.hb ... start=`.
    fn hb_start(&mut self, from: u32, rest: &str) {
        for name in crate::elab::hb_words(rest)
            .iter()
            .filter_map(|t| start_of(t))
        {
            if (self.lib.hb_starts.iter()).any(|s| s.0 == from && s.1 == name) {
                continue;
            }
            let file = self.data_file(from, name).and_then(|(_, raw)| {
                let text = std::str::from_utf8(&raw).map_err(|e| {
                    let line = raw[..e.valid_up_to()]
                        .iter()
                        .filter(|b| **b == b'\n')
                        .count();
                    format!("line {} is damaged", line + 1)
                })?;
                fs_ir::hbfile::HbFile::parse(name, text)
            });
            let file = file.map(std::sync::Arc::new);
            self.lib.hb_starts.push((from, name.to_string(), file));
        }
    }

    /// A card that names an S-parameter file ([`crate::elab::snp`]): the file is read here.
    fn snp_card(&mut self, sc: usize, mut card: crate::elab::snp::SnpCard) {
        let scope = &self.lib.scopes[sc];
        if scope.snps.contains_key(&card.name) {
            self.diags.push(
                Severity::Error,
                "snp:duplicate",
                Some(card.loc),
                format!("two S-parameter blocks with the name {}", card.name),
            );
            return;
        }
        let same =
            |c: &&crate::elab::snp::SnpCard| c.loc.file == card.loc.file && c.file == card.file;
        card.data = match self.lib.snps.iter().find(same) {
            Some(c) => {
                card.own = c.own.clone();
                c.data.clone()
            }
            None => match self.data_path(card.loc.file, &card.file).and_then(|p| {
                let on_disk = self.opts.vfs.is_none() && !self.opts.one_shot;
                let stamp = on_disk.then(|| crate::elab::snp::stamp(&p, 3));
                Ok((stamp.flatten(), self.open_data(p)?))
            }) {
                Ok((stamp, (path, raw))) => {
                    card.own = crate::elab::snpports::of_file(&raw);
                    let known = self.lib.snps.iter().find(|c| c.path == path);
                    card.path = path;
                    match known {
                        Some(c) => c.data.clone(),
                        // a process with one deck has no use for the store
                        None if self.opts.one_shot => crate::elab::snp::read(&card.file, &raw),
                        None => crate::elab::snp::read_shared(&card.file, &raw, stamp),
                    }
                }
                Err(e) => Err(e),
            },
        };
        if let Some(name) = card.arg("ports") {
            let list = self.data_file(card.loc.file, &name);
            let list = list.and_then(|(_, raw)| crate::elab::snpports::of_list(&raw));
            card.list = Some(list.map_err(|e| format!("ports={name}: {e}")));
        }
        let id = self.lib.snps.len();
        self.lib.scopes[sc].snps.insert(card.name.clone(), id);
        self.lib.snps.push(card);
    }

    /// `.ibis <name> file=...`: the file is found like an `.include` and read here, so
    /// that hosts, WebAssembly and step points need no file of their own.
    fn ibis_card(&mut self, from: u32, rest: &str, loc: SrcLoc) {
        self.diags.feature("ibis:dot:ibis");
        let bad = |d: &mut Diags, key, msg| {
            d.push(Severity::Error, key, Some(loc), format!(".ibis: {msg}"));
        };
        let mut card = match crate::elab::ibis::parse_card(rest, loc) {
            Ok(c) => c,
            Err(e) => return bad(self.diags, "ibis:syntax", e),
        };
        if self.lib.ibis.iter().any(|c| c.name == card.name) {
            let msg = format!("the name {} is used twice", card.name);
            return bad(self.diags, "ibis:duplicate", msg);
        }
        let raw = self.data_file(from, &card.file);
        let opened = raw.as_ref().ok().and(self.lib.opened.last());
        let opened = opened.map(|(p, _)| p.clone());
        card.data = raw.and_then(|(path, raw)| {
            card.path = path;
            let same = self.lib.ibis.iter().find(|c| c.path == card.path);
            match same.and_then(|c| c.data.as_ref().ok()) {
                Some(f) => Ok(f.clone()),
                None => match fs_ibis::Ibis::read(raw) {
                    Ok(f) => Ok(std::sync::Arc::new(f)),
                    Err(e) => Err(e.to_string()),
                },
            }
        });
        if let Err(e) = &card.data {
            let msg = format!("{}: {e}", card.file);
            bad(self.diags, "ibis:file", msg);
        }
        let same = self.lib.ibis.iter().find(|c| c.path == card.path);
        card.pkg = match (same.map(|c| c.pkg.clone()), &card.data) {
            (Some(p), _) => p,
            (None, Ok(f)) if f.package_elsewhere() => match opened {
                Some(p) => self.pkg_files(&p),
                None => vec![],
            },
            _ => vec![],
        };
        self.lib.ibis.push(card);
    }

    /// The readable `.pkg` files in the directory of the IBIS file `ibs`, sorted by name. The
    /// format leaves open which of them holds a package model.
    fn pkg_files(&mut self, ibs: &Path) -> Vec<(String, std::sync::Arc<fs_ibis::Ibis>)> {
        let files = match &self.opts.vfs {
            Some(v) => v.beside(ibs, "pkg"),
            None => {
                let dir = ibs.parent().filter(|d| !d.as_os_str().is_empty());
                let list = std::fs::read_dir(dir.unwrap_or(Path::new(".")));
                let mut v: Vec<PathBuf> = (list.into_iter().flatten().flatten())
                    .map(|e| ibs.with_file_name(e.file_name()))
                    .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("pkg")))
                    .collect();
                v.sort();
                v
            }
        };
        let mut o = vec![];
        for p in files {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            let name = name.into_owned();
            // what cannot be read has no package model that a pin could find
            if let Ok((_, raw)) = self.open_data(p)
                && let Ok(f) = fs_ibis::Ibis::read(raw)
            {
                o.push((name, std::sync::Arc::new(f)));
            }
        }
        o
    }

    /// Switch scope `sc` to program mode: its element cards so far become the first
    /// program nodes.
    fn sx_program(&mut self, sc: usize) {
        let scope = &mut self.lib.scopes[sc];
        if scope.sx.is_none() {
            let mut nodes: Vec<_> = std::mem::take(&mut scope.elems)
                .into_iter()
                .map(sx::Node::Card)
                .collect();
            let mut ids: Vec<usize> = scope.model_defs.values().flatten().copied().collect();
            ids.sort_unstable();
            nodes.extend(
                ids.into_iter()
                    .filter_map(|id| model_node(&self.lib.models[id], id)),
            );
            scope.sx = Some(nodes);
        }
    }

    fn sx_push(&mut self, sc: usize, node: sx::Node) {
        self.sx_program(sc);
        if let Some(f) = self.sx_open.get_mut(&sc).and_then(|v| v.last_mut()) {
            match f {
                sx::Frame::If { items, .. } | sx::Frame::While { items, .. } => items.push(node),
            }
        } else if let Some(p) = self.lib.scopes[sc].sx.as_mut() {
            p.push(node);
        }
    }

    /// Report blocks left open (`.IF` without `.ENDIF`, `.WHILE` without `.ENDWHILE`).
    fn sx_nesting(&mut self, frames: &[sx::Frame], at: &str) {
        for f in frames {
            let (w, loc) = match f {
                sx::Frame::If { loc, .. } => (".IF", *loc),
                sx::Frame::While { loc, .. } => (".WHILE", *loc),
            };
            self.diags.push(
                Severity::Error,
                "sx:pp:nesting",
                Some(loc),
                format!("{w} block not closed {at}"),
            );
        }
    }

    /// A card of a SIMetrix file that the preprocessor or the SIMetrix dialect handles;
    /// false: the card is processed as usual.
    fn sx_card(&mut self, sc: usize, word: &str, rest: &str, text: &str, loc: SrcLoc) -> bool {
        let in_block = self.sx_open.get(&sc).is_some_and(|f| !f.is_empty());
        match word {
            ".node_map" => self.diags.feature("sx:dot:node_map"),
            ".file" => {
                let (name, body) = rest.split_once('\n').unwrap_or((rest, ""));
                let Some((body, _)) = body.rsplit_once('\n').filter(|(_, end)| {
                    let end = end.trim_start().to_ascii_lowercase();
                    end.starts_with(".endf")
                }) else {
                    let msg = format!(".file {} without .endf", name.trim());
                    (self.diags).push(Severity::Error, "sx:dot:file", Some(loc), msg);
                    return true;
                };
                self.diags.feature("sx:dot:file");
                let name = name.trim().trim_matches('"').to_lowercase();
                let new = Some(body.to_string());
                let old = self.lib.texts.entry(name).or_insert(new.clone());
                if *old != new {
                    *old = None;
                }
            }
            ".graph" | ".print" | ".credit" | ".required_version" | ".post_process" | ".keep" => {
                self.diags.push(
                    Severity::Note,
                    format!("sx:dot:{}", &word[1..]),
                    Some(loc),
                    format!("{word} ignored (no effect on results)"),
                )
            }
            // once a deck, whatever the number of parts that have it: no line is named
            ".license_feature" => self.diags.push(
                Severity::Notice,
                "sx:dot:license_feature",
                None,
                ".LICENSE_FEATURE not used: it asks the original program for a licence",
            ),
            // start values of SIMPLIS parts, per instance (elab/simplis.rs)
            ".init" => {
                self.diags.feature("sx:dot:init");
                let text = format!(".init {rest}");
                let dialect = Dialect::Simetrix;
                self.sx_push(sc, sx::Node::Card(ElemCard { text, loc, dialect }));
            }
            ".var" => {
                let (name, expr) = match rest.split_once('=') {
                    Some((n, e)) => (n.trim(), e.trim()),
                    None => rest
                        .split_once(char::is_whitespace)
                        .map_or((rest.trim(), ""), |(n, e)| (n.trim(), e.trim())),
                };
                if name.is_empty() || expr.is_empty() || name.contains(char::is_whitespace) {
                    self.diags.push(
                        Severity::Error,
                        "sx:pp:syntax",
                        Some(loc),
                        format!("unparsable .VAR {rest}"),
                    );
                    return true;
                }
                self.diags.feature("sx:pp:var");
                self.sx_push(
                    sc,
                    sx::Node::Var {
                        name: name.to_ascii_lowercase(),
                        expr: expr.to_string(),
                        loc,
                    },
                );
            }
            ".if" | ".while" => {
                let (cond, tail) = sx_control(rest);
                let max = if word == ".while" {
                    match tail.trim() {
                        "" => Some(sx::WHILE_LIMIT),
                        t => t
                            .parse::<f64>()
                            .ok()
                            .filter(|m| m.fract() == 0.0 && *m >= 1.0)
                            .map(|m| {
                                let lim = f64::from(sx::WHILE_LIMIT);
                                (if m < lim { m } else { lim }) as u32
                            }),
                    }
                } else if tail.trim().is_empty() || tail.trim().eq_ignore_ascii_case("then") {
                    Some(0)
                } else {
                    None
                };
                let (Some(max), false) = (max, cond.is_empty()) else {
                    self.diags.push(
                        Severity::Error,
                        "sx:pp:syntax",
                        Some(loc),
                        format!("unparsable {word} {rest}"),
                    );
                    return true;
                };
                self.diags.feature(format!("sx:pp:{}", &word[1..]));
                self.sx_program(sc);
                let frame = if word == ".if" {
                    sx::Frame::If {
                        cond,
                        loc,
                        then: None,
                        items: Vec::new(),
                    }
                } else {
                    sx::Frame::While {
                        cond,
                        max,
                        loc,
                        items: Vec::new(),
                    }
                };
                let open = self.sx_open.entry(sc).or_default();
                // (freeing the tree takes stack)
                fs_spec::stack::check(open.len());
                open.push(frame);
            }
            ".else" | ".endif" | ".endwhile" => {
                let frames = self.sx_open.entry(sc).or_default();
                let node = match (word, frames.last_mut()) {
                    (".else", Some(sx::Frame::If { then, items, .. })) if then.is_none() => {
                        *then = Some(std::mem::take(items));
                        return true;
                    }
                    (".endif", Some(sx::Frame::If { .. }))
                    | (".endwhile", Some(sx::Frame::While { .. })) => frames.pop().map(frame_node),
                    _ => None,
                };
                match node {
                    Some(n) => self.sx_push(sc, n),
                    None => self.diags.push(
                        Severity::Error,
                        "sx:pp:nesting",
                        Some(loc),
                        format!("{word} without a matching open block"),
                    ),
                }
            }
            ".elseif" => self.diags.push(
                Severity::Unsupported,
                "sx:pp:elseif",
                Some(loc),
                ".ELSEIF is not supported: write .ELSE and a nested .IF",
            ),
            ".error" => {
                self.diags.feature("sx:pp:error");
                self.sx_push(
                    sc,
                    sx::Node::Error {
                        msg: rest.to_string(),
                        loc,
                    },
                );
            }
            ".ends" => {
                if in_block {
                    let frames = self.sx_open.remove(&sc).unwrap_or_default();
                    self.sx_nesting(&frames, "before .ends");
                }
                return false;
            }
            _ if word.starts_with('{') => {
                self.diags.feature("sx:pp:textline");
                self.sx_push(
                    sc,
                    sx::Node::Text {
                        text: text.to_string(),
                        loc,
                    },
                );
            }
            // a parameter of the instances that take this branch
            ".param" | ".params" if in_block && rest.contains('=') && !is_param_func(rest) => {
                self.diags.feature("sx:pp:param");
                for (name, text) in split_assignments(rest) {
                    let name = name.to_ascii_lowercase();
                    self.sx_push(sc, sx::Node::Param(ParamDef { name, text, loc }));
                }
            }
            ".subckt" | ".param" | ".params" | ".func" | ".ic" | ".nodeset" | ".include"
            | ".inc" | ".loadbias" | ".lib" | ".global"
                if in_block =>
            {
                self.diags.push(
                    Severity::Unsupported,
                    "sx:pp:def-in-block",
                    Some(loc),
                    format!("{word} inside a .IF/.WHILE block is not supported"),
                );
                return false;
            }
            _ if is_machine_open(word) => {
                self.diags.push(
                    Severity::Unsupported,
                    "sx:dot:machine",
                    Some(loc),
                    ".machine in a SIMetrix file is not supported",
                );
                return true;
            }
            _ if SIMETRIX_CARDS.contains(&word) => self.diags.push(
                Severity::Unsupported,
                format!("sx:dot:{}", &word[1..]),
                Some(loc),
                format!("{word} is not supported"),
            ),
            _ => return false,
        }
        true
    }

    /// Process the cards of one file. `lib_mode`: the file was reached through `.lib` (directly
    /// or through files that one includes). LTspice 17.2.4 then reads only definitions from the
    /// file's top level (outside the subcircuits it defines): probes `tests/decks/front/fe/lb_*`:
    /// - kept: `.subckt`, `.model`, `.param`, `.func`, `.global`, `.options`, `.save`, `.meas`,
    ///   `.four`, `.temp`, `.include`/`.lib`;
    /// - ignored: element cards (`lb_lib_elem`, `lb_lib_xinst`, `lb_lib_nested`), `.tran`,
    ///   `.op`, `.ac` (`lb_lib_tran`, `lb_d_op`, `lb_d_ac`), `.step` (`lb_d_step`), `.ic`
    ///   (`lb_lib_ic`); a Note each;
    /// - declined (not probed): every other dot card (`lt:lib:dot:<card>`).
    fn process(
        &mut self,
        file: u32,
        cards: &[Card],
        split: &SplitFile,
        scopes: &mut Vec<usize>,
        section: Option<&str>,
        lib_mode: bool,
    ) {
        let dialect = self.lib.files[file as usize].dialect;
        let enc_lines = &split.encrypted;
        let base = scopes.len();
        // section filter: Some(name) => only cards between `.lib name` and `.endl`
        let mut in_section = section.is_none();
        let mut found_section = section.is_none();
        // an open `.machine` block: its cards joined by '\n' (header first), scope, location
        let mut machine: Option<(String, usize, SrcLoc)> = None;
        let mut enc_i = 0usize;
        let mut ended = false;
        // an open ngspice `.control` block: its location and the analysis commands seen
        let mut control: Option<(SrcLoc, Vec<String>)> = None;
        // SIMetrix encrypted-library trailer lines (`?#@...`), counted, never decoded
        let mut sx_trailer = 0u32;
        // the program that `.simulator` names in this file
        let mut simulator: Option<String> = None;
        for card in cards {
            // encrypted blocks: attribute to the scope open at that point
            while enc_i < enc_lines.len() && enc_lines[enc_i] < card.line {
                let lib_top = lib_mode && scopes.len() == base;
                self.encrypted_block(file, enc_lines[enc_i], scopes, lib_top);
                enc_i += 1;
            }
            let lib_top = lib_mode && scopes.len() == base;
            let loc = Self::loc(file, card);
            let mut text = card.text.trim();
            if dialect == Dialect::Simetrix {
                if text.starts_with("?#@") {
                    sx_trailer += 1;
                    continue;
                }
                // `!` before an element: a SIMPLIS line marker, the element follows
                if let Some(t) = text.strip_prefix('!') {
                    self.diags.feature("sx:bang");
                    text = t.trim_start();
                }
            }
            let low = text.to_ascii_lowercase();
            let word = low.split_whitespace().next().unwrap_or("").to_string();
            if let Some((buf, msc, mloc)) = machine.as_mut() {
                // `.machine` ... `.endmachine`: kept as one element card
                // of the scope, interpreted per instance by the elaborator
                if is_machine_close(&word) {
                    let (text, msc, mloc) = (std::mem::take(buf), *msc, *mloc);
                    machine = None;
                    // (an empty text: a skipped block, declined at its header)
                    if !text.is_empty() {
                        self.lib.scopes[msc].elems.push(ElemCard {
                            text,
                            loc: mloc,
                            dialect,
                        });
                    }
                } else if word.starts_with(".end") {
                    // `.endm`, `.endma`, `.ends`, `.end` inside a block: LTspice's fatal "Bad
                    // closing machine syntax" (probe m37)
                    self.diags.push(
                        Severity::Error,
                        "lt:machine:close",
                        Some(loc),
                        format!("{word} inside a .machine block: bad closing machine syntax"),
                    );
                    machine = None;
                } else {
                    buf.push('\n');
                    buf.push_str(text);
                }
                continue;
            }
            if dialect == Dialect::Ngspice
                && ((control.is_some() && word != ".end") || word == ".control")
            {
                self.control_card(&word, loc, &mut control);
                continue;
            }
            // .lib sections
            if word == ".endl" {
                if section.is_some() && in_section {
                    in_section = false;
                }
                continue;
            }
            if !in_section {
                if word == ".lib" {
                    let toks = split_tokens(text);
                    if toks.len() == 2 && section.is_some_and(|s| toks[1].eq_ignore_ascii_case(s)) {
                        in_section = true;
                        found_section = true;
                    }
                }
                continue;
            }
            let sc = *scopes.last().expect("scope");
            self.lib.scopes[sc].signature.push_str(&low);
            self.lib.scopes[sc].signature.push('\n');
            let rest = text[word.len()..].trim().to_string();
            let dprefix = dialect.prefix();
            if dialect == Dialect::Ngspice
                && matches!(word.as_str(), ".if" | ".elseif" | ".else" | ".endif")
            {
                // ngspice's netlist conditionals (manual 2.13): not implemented yet
                self.diags.push(
                    Severity::Unsupported,
                    "ng:dot:if",
                    Some(loc),
                    format!("{word}: ngspice .if/.else/.endif blocks are not supported yet"),
                );
                continue;
            }
            if dialect == Dialect::Simetrix && word == ".simulator" && scopes.len() == base {
                // a file for one program is read whole; one with parts for two is refused (SX-2)
                let new = rest.to_ascii_lowercase();
                let known = matches!(new.as_str(), "simplis" | "simetrix" | "default");
                if known && (new == "default" || *simulator.get_or_insert(new.clone()) == new) {
                    self.diags.feature("sx:dot:simulator");
                    continue;
                }
            }
            if dialect == Dialect::Simetrix && self.sx_card(sc, &word, &rest, text, loc) {
                continue;
            }
            if SIMETRIX_CARDS.contains(&word.as_str()) {
                // SIMetrix/SIMPLIS dialect (M2): LTspice reports "Unknown control
                // card" and runs on without the card (probes parity/sx_*), i.e. a different
                // circuit; we decline instead (reported at the first such card of a file).
                // `.simulator default`: the following lines are for every program
                if self.sx_files.contains(&file)
                    || word == ".simulator" && rest.eq_ignore_ascii_case("default")
                {
                    continue;
                }
                self.sx_files.push(file);
                self.diags.push(
                    Severity::Unsupported,
                    "sx:dialect",
                    Some(loc),
                    format!(
                        "{word} is a SIMetrix/SIMPLIS card: put the model into a file of its own and .include it"
                    ),
                );
                continue;
            }
            if word == ".hb" {
                self.hb_start(file, &rest);
            }
            if word == ".tran" {
                self.tran_start(file, &rest);
            }
            if word == ".step" {
                self.step_file(file, &rest);
            }
            match word.as_str() {
                // file 0 is the circuit's own file
                ".end" if scopes.len() == base || file == 0 => {
                    ended = true;
                    break;
                }
                ".subckt" => {
                    let toks = split_tokens(&rest);
                    let Some(name) = toks.first() else {
                        self.diags.push(
                            Severity::Error,
                            "syntax:subckt",
                            Some(loc),
                            ".subckt without a name",
                        );
                        continue;
                    };
                    let name = name.to_ascii_lowercase();
                    let mut s = Scope::new(&name, Some(sc), loc, dialect);
                    let mut in_params = false;
                    // ports, then the parameter list read the LTspice way; a SIMetrix
                    // body keeps the unglued token list (its own `vars:` reading; the
                    // glue is an LTspice rule)
                    let p0 = if dialect == Dialect::Simetrix {
                        toks.len()
                    } else {
                        toks[1..]
                            .iter()
                            .position(|t| {
                                let tl = t.to_ascii_lowercase();
                                kv(t).is_some()
                                    || ["params:", "optional:", "text:"]
                                        .iter()
                                        .any(|m| tl.starts_with(m))
                            })
                            .map_or(toks.len(), |i| i + 1)
                    };
                    let (glued, ignored) = glue_param_list(&toks[p0..]);
                    if !ignored.is_empty() {
                        self.diags.push(
                            Severity::Warning,
                            "lt:subckt:param-tail-ignored",
                            Some(loc),
                            format!(
                                ".subckt {name}: `{}` ignored (LTspice ends the parameter list at a token starting with `*`)",
                                ignored.join(" ")
                            ),
                        );
                    }
                    let mut in_vars = false;
                    let mut section = "";
                    let mut list = toks[1..p0].iter().chain(&glued).peekable();
                    while let Some(t) = list.next() {
                        let tl = t.to_ascii_lowercase();
                        if dialect == Dialect::Simetrix && (in_vars || tl.starts_with("vars:")) {
                            // `vars:` preprocessor variables
                            in_vars = true;
                            let t2 = &t[if tl.starts_with("vars:") { 5 } else { 0 }..];
                            if t2.is_empty() {
                                continue;
                            }
                            match kv(t2) {
                                Some((k, v)) => {
                                    s.sx_vars.push((k.to_ascii_lowercase(), v.to_string()))
                                }
                                None => self.diags.push(
                                    Severity::Error,
                                    "syntax:subckt-param",
                                    Some(loc),
                                    format!("unexpected token {t} among subcircuit vars:"),
                                ),
                            }
                            continue;
                        }
                        if dialect == Dialect::PSpice {
                            // the sections of a PSpice file (P8)
                            let m = ["params:", "optional:", "text:"];
                            let mark = m.iter().find(|m| tl.starts_with(**m));
                            section = mark.copied().unwrap_or(section);
                            if section == "optional:" || section == "text:" {
                                let t2 = &t[mark.map_or(0, |m| m.len())..];
                                match kv(t2) {
                                    Some((k, v)) if section == "optional:" => {
                                        s.ports.push(k.to_ascii_lowercase());
                                        s.optional.push(v.to_string());
                                    }
                                    Some(_) => self.diags.feature("ps:subckt:text"),
                                    None if t2.is_empty() => {}
                                    None => self.diags.push(
                                        Severity::Error,
                                        "syntax:subckt-param",
                                        Some(loc),
                                        format!("unexpected token {t} after {section}"),
                                    ),
                                }
                                continue;
                            }
                        }
                        if tl == "params:" || tl == "optional:" || tl == "text:" {
                            if tl != "params:" {
                                self.diags.push(
                                    Severity::Unsupported,
                                    format!("ps:subckt:{}", tl.trim_end_matches(':')),
                                    Some(loc),
                                    format!("{tl} sections are not supported"),
                                );
                            }
                            in_params = true;
                            continue;
                        }
                        let t2 = t
                            .strip_prefix("params:")
                            .or_else(|| t.strip_prefix("PARAMS:"))
                            .unwrap_or(t);
                        if let Some((k, v)) = kv(t2) {
                            let key = k.to_ascii_lowercase();
                            if is_assertion(v) {
                                s.asserts.push(ParamDef {
                                    name: key.clone(),
                                    text: v.to_string(),
                                    loc,
                                });
                            }
                            s.defaults.push((key, v.to_string()));
                            in_params = true;
                        } else if in_params
                            && t.starts_with(|c: char| c.is_ascii_alphabetic())
                            && let Some(v) = list.next_if(|v| {
                                v.starts_with(['{', '\'']) || crate::num::si_value(v).is_some()
                            })
                        {
                            // `params: N 10 Ue 899`: the `=` may be left out (SIMetrix's public
                            // reference, .SUBCKT)
                            self.diags.push(
                                Severity::Warning,
                                "sx:subckt:param-without-equal",
                                Some(loc),
                                format!(
                                    ".subckt {name}: parameters without `=` are read as name=value; \
                                     LTspice refuses them"
                                ),
                            );
                            s.defaults.push((tl, v.to_string()));
                        } else if in_params {
                            self.diags.push(
                                Severity::Error,
                                "syntax:subckt-param",
                                Some(loc),
                                format!("unexpected token {t} among subcircuit parameters"),
                            );
                        } else {
                            s.ports.push(tl);
                        }
                    }
                    if in_vars {
                        s.sx = Some(Vec::new());
                        self.diags.feature("sx:subckt:vars");
                    }
                    let id = self.lib.scopes.len();
                    self.lib.scopes.push(s);
                    self.diags.feature(format!("{dprefix}:dot:subckt"));
                    if !self.lib.scopes[id].defaults.is_empty() {
                        self.diags.feature(format!("{dprefix}:subckt:params"));
                    }
                    match self.lib.scopes[sc].subckts.get(&name) {
                        Some(_) => {
                            // first definition wins (F4 probe); compare at .ends
                            self.lib.scopes[id].name = format!("{name}#dup");
                        }
                        None => {
                            self.lib.scopes[sc].subckts.insert(name, id);
                        }
                    }
                    scopes.push(id);
                }
                ".ends" | ".end" => {
                    // `.end` with a `.subckt` of this included file still open closes that one,
                    // and reading goes on (LTspice 26; two open ones need two)
                    if word == ".end" {
                        let open = &self.lib.scopes[*scopes.last().expect("scope")];
                        let msg = format!(
                            ".end closes .subckt {} (line {}) in an included file: read as .ends",
                            open.name.trim_end_matches("#dup"),
                            open.loc.line
                        );
                        self.diags.push(
                            Severity::Warning,
                            "syntax:subckt-closed-by-end",
                            Some(loc),
                            msg,
                        );
                    } else if scopes.len() <= 1 {
                        self.diags.push(
                            Severity::Warning,
                            "syntax:ends-without-subckt",
                            Some(loc),
                            ".ends without .subckt (ignored)",
                        );
                        continue;
                    }
                    let id = scopes.pop().expect("scope");
                    if let Some(orig) = self.lib.scopes[id].name.strip_suffix("#dup") {
                        let orig = orig.to_string();
                        let parent = *scopes.last().expect("scope");
                        let first = self.lib.scopes[parent].subckts[&orig];
                        let differs =
                            self.lib.scopes[first].signature != self.lib.scopes[id].signature;
                        self.diags.push(
                            if differs {
                                Severity::Warning
                            } else {
                                Severity::Note
                            },
                            "lt:subckt:duplicate",
                            Some(self.lib.scopes[id].loc),
                            format!(
                                "duplicate .subckt {orig}{}: the first definition is used (LTspice rule, probe F4)",
                                if differs { " with a different body" } else { "" }
                            ),
                        );
                    }
                }
                // `.loadbias file` is `.include file` in LTspice 17.2.4 (33 probes, fixtures
                // tests/decks/front/fe2/loadbias/): any card of the file acts (`.nodeset`, `.ic`,
                // elements, `.param`), in card order with the deck's own `.nodeset`/`.ic`, in the
                // scope of the card, with the same file lookup and the same fatal "Could not open
                // include file"
                ".include" | ".inc" | ".loadbias" => {
                    let dot = if word == ".loadbias" {
                        "loadbias"
                    } else {
                        "include"
                    };
                    let toks = split_tokens(&rest);
                    let before = self.lib.files.len() as u32;
                    match toks.first() {
                        Some(_) if toks.len() >= 2 => {
                            // the rest of the card is the file name: `.include file sec` and
                            // `.include 'file' sec` are LTspice's fatal "Could not open include
                            // file" (probes fe2/elem/ls_inc_sec, ls_inc_sq_sec)
                            let whole = rest.trim().trim_start_matches(['"', '\'']).to_string();
                            let from = self.lib.files[file as usize].path.clone();
                            if self.resolve_include(&whole, &from).is_some() {
                                self.diags.feature(format!("{dprefix}:dot:{dot}"));
                                self.include(&whole, None, loc, scopes, &word[1..], lib_mode);
                            } else {
                                self.diags.push(
                                    Severity::Error,
                                    "lt:include:open",
                                    Some(loc),
                                    format!(
                                        "{word} {rest}: LTspice reads \"{whole}\" as the file name (\"Could not open include file\")"
                                    ),
                                );
                            }
                        }
                        Some(t) => {
                            let t = t.trim_matches(|c| c == '"' || c == '\'').to_string();
                            self.diags.feature(format!("{dprefix}:dot:{dot}"));
                            self.include(&t, None, loc, scopes, &word[1..], lib_mode);
                        }
                        None => self.diags.push(
                            Severity::Error,
                            "syntax:include",
                            Some(loc),
                            format!("{word} without a file"),
                        ),
                    }
                    if word == ".loadbias" {
                        let ids = before..self.lib.files.len() as u32;
                        let name = rest.trim().trim_matches(['"', '\'']).to_string();
                        self.lib.bias_files.push((ids, name, loc));
                    }
                }
                ".ibis" => self.ibis_card(file, &rest, loc),
                ".hdl" => {
                    // `.hdl "file.va"`: a Verilog-A source compiled by fs-va (the whole rest of
                    // the card is the file name, quotes optional); resolved like `.include`
                    let whole = rest.trim().trim_matches(['"', '\'']).to_string();
                    let from = self.lib.files[file as usize].path.clone();
                    if whole.is_empty() {
                        self.diags.push(
                            Severity::Error,
                            "syntax:hdl",
                            Some(loc),
                            ".hdl without a file",
                        );
                    } else if let Some(v) = &self.opts.vfs {
                        // fs-va reads the source outside the replay table ([`crate::input_files`]
                        // keeps such decks on the coordinator): never the worker's own files
                        let e = v.miss(&whole);
                        self.diags.push(
                            Severity::Error,
                            "va:hdl:hosts",
                            Some(loc),
                            format!(".hdl: {e}"),
                        );
                    } else if let Some(path) = self.resolve_include(&whole, &from) {
                        self.diags.feature("va:dot:hdl");
                        let path = path.to_string_lossy().into_owned();
                        if !self.lib.hdl.iter().any(|h| h.path == path) {
                            // parsed here for the module names (fs-dev compiles the module)
                            let mut sm = fs_va::SourceMap::default();
                            let parsed = {
                                let mut at = fs_va::fs_reader_at(&path, &[]);
                                let opened = &mut self.lib.opened;
                                let mut rd = |name: &str| {
                                    at(name).map(|(p, text)| {
                                        let c = canonical(&p);
                                        opened.push((p, c));
                                        text
                                    })
                                };
                                fs_va::parse_file(&path, &mut rd, &mut sm)
                            };
                            match parsed {
                                Ok(f) => self.lib.hdl.push(HdlFile {
                                    path,
                                    loc,
                                    modules: f
                                        .modules
                                        .iter()
                                        .map(|m| (m.name.clone(), m.ports.len()))
                                        .collect(),
                                }),
                                Err(d) => self.diags.push(
                                    Severity::Error,
                                    d.key.clone(),
                                    Some(loc),
                                    format!(".hdl: {}", d.render(&sm)),
                                ),
                            }
                        }
                    } else {
                        self.diags.push(
                            Severity::Error,
                            "va:hdl:missing",
                            Some(loc),
                            format!(".hdl: Verilog-A file \"{whole}\" not found"),
                        );
                    }
                }
                ".lib" => {
                    let toks = split_tokens(&rest);
                    let Some(t) = toks.first() else {
                        self.diags.push(
                            Severity::Error,
                            "syntax:lib",
                            Some(loc),
                            ".lib without a file",
                        );
                        continue;
                    };
                    // LTspice 17.2.4 reads the rest of the card as the file name unless the
                    // name is in single quotes (`.lib 'file' section` selects the section):
                    // `.lib file sec` and `.lib "file" sec` are its fatal "Could not open
                    // library file "file sec"" (also from a .lib, an .include or a PSpice
                    // library; probes tests/decks/front/fe2/elem/ls_sec, ls_sec_dq,
                    // ls_sec_nested, ls_sec_inc, ls_sec_pspice, ls_sec_plain), and a section
                    // header `.lib sec` in a file read without a section request is an
                    // include of the file "sec" (ls_nosec, ls_sq_nosec)
                    if toks.len() >= 2 && !t.starts_with('\'') {
                        let whole = rest.trim().trim_start_matches('"').to_string();
                        let from = self.lib.files[file as usize].path.clone();
                        if self.resolve_include(&whole, &from).is_some() {
                            self.diags.feature(format!("{dprefix}:dot:lib"));
                            self.include(&whole, None, loc, scopes, "lib", true);
                        } else {
                            self.diags.push(
                                Severity::Error,
                                "lt:lib:open",
                                Some(loc),
                                format!(
                                    ".lib {rest}: LTspice reads \"{whole}\" as the file name (\"Could not open library file\"); only '{}' {} selects a section",
                                    t.trim_matches('"'),
                                    toks[1..].join(" ")
                                ),
                            );
                        }
                        continue;
                    }
                    let t = t.trim_matches(|c| c == '"' || c == '\'').to_string();
                    self.diags.feature(format!("{dprefix}:dot:lib"));
                    let sec = toks.get(1).cloned();
                    self.include(&t, sec.as_deref(), loc, scopes, "lib", true);
                }
                // `.param f(x)='...'` is a function (IBIS-ISS 1.0, "User-defined")
                ".param" | ".params" | ".parameter" | ".parameters" if is_param_func(&rest) => {
                    self.func_card(sc, &rest, loc);
                }
                // LTspice matches the card word by its prefix: `.parameter`/`.parameters` are
                // `.param` (probes p1/p2/p8/q7, also the duplicate fatal p4)
                ".param" | ".params" | ".parameter" | ".parameters" => {
                    self.diags.feature(format!("{dprefix}:dot:param"));
                    let asg = split_assignments(&rest);
                    if asg.is_empty() {
                        self.diags.push(
                            Severity::Error,
                            "syntax:param",
                            Some(loc),
                            format!("unparsable .param {rest}"),
                        );
                    }
                    if !rest.contains('=') && !asg.is_empty() {
                        self.diags.feature("ps:param:no-equals");
                    }
                    for (n, v) in asg {
                        let key = n.to_ascii_lowercase();
                        let scope = &mut self.lib.scopes[sc];
                        if scope.parent.is_none() && scope.funcs.contains_key(&key) {
                            // a global .func of that name (LTspice: fatal, probe bp_func_param2)
                            self.diags.push(
                                Severity::Error,
                                "lt:func:duplicate",
                                Some(loc),
                                format!(
                                    "duplicate definition of {n}: a .func of that name exists (LTspice: \"Fatal Error: Duplicate definitions for {key}\")"
                                ),
                            );
                            continue;
                        }
                        if scope.params.contains_key(&key) {
                            self.diags.push(
                                Severity::Error,
                                "lt:param:duplicate",
                                Some(loc),
                                format!(
                                    "duplicate definition of parameter {n} (LTspice: \"Fatal Error: Duplicate definitions\", probe F4)"
                                ),
                            );
                            continue;
                        }
                        let def = ParamDef {
                            name: key.clone(),
                            text: v,
                            loc,
                        };
                        if is_assertion(&def.text) {
                            scope.asserts.push(def.clone());
                        }
                        scope.params.insert(key, def);
                    }
                }
                ".func" => {
                    self.diags.feature(format!("{dprefix}:dot:func"));
                    self.func_card(sc, &rest, loc);
                }
                ".model" => {
                    self.diags.feature(format!("{dprefix}:dot:model"));
                    let parsed = parse_model(&rest).or_else(|| {
                        (dialect == Dialect::Simetrix)
                            .then(|| parse_sx_model(&rest))
                            .flatten()
                    });
                    match parsed {
                        Some((name, type_name, ako, body)) => {
                            let in_block = self.sx_open.get(&sc).is_some_and(|f| !f.is_empty());
                            if type_name == "lin" && !in_block {
                                match crate::elab::snp::lin_model(&name, &body, loc) {
                                    Ok(card) => self.snp_card(sc, card),
                                    Err(e) => self.diags.push(
                                        Severity::Error,
                                        "snp:syntax",
                                        Some(loc),
                                        e,
                                    ),
                                }
                            }
                            let id = self.lib.models.len();
                            if ako.is_some() {
                                self.diags.feature(format!("{dprefix}:model:ako"));
                            }
                            let class = model_class(&type_name).to_string();
                            self.lib.models.push(ModelDef {
                                name: name.clone(),
                                type_name,
                                ako,
                                body,
                                scope: sc,
                                loc,
                                dialect,
                            });
                            if in_block || self.lib.scopes[sc].sx.is_some() {
                                // (outside a block: to see that its variables stay as they are)
                                if let Some(n) = model_node(&self.lib.models[id], id) {
                                    self.sx_push(sc, n);
                                }
                            }
                            if in_block {
                                continue; // only the instances that take the branch have it
                            }
                            let scope = &mut self.lib.scopes[sc];
                            scope.models.insert(name.clone(), id);
                            let defs = scope.model_defs.entry(name.clone()).or_default();
                            let dup = defs
                                .iter()
                                .any(|&d| model_class(&self.lib.models[d].type_name) == class);
                            defs.push(id);
                            if dup {
                                self.diags.push(
                                    Severity::Warning,
                                    "lt:model:duplicate",
                                    Some(loc),
                                    format!(
                                        "multiple definitions of model {name} of one type: the last one is used (LTspice rule, probes F4, fe2/elem/dm_d_d)"
                                    ),
                                );
                            }
                        }
                        None => self.diags.push(
                            Severity::Error,
                            "syntax:model",
                            Some(loc),
                            format!("unparsable .model {rest}"),
                        ),
                    }
                }
                ".snp" => {
                    self.diags.feature("fs:dot:snp");
                    match crate::elab::snp::card(&rest, loc) {
                        Ok(card) => self.snp_card(sc, card),
                        Err(e) => {
                            self.diags
                                .push(Severity::Error, "snp:syntax", Some(loc), e);
                        }
                    }
                }
                ".scale" if file != 0 || sc != 0 => self.diags.push(
                    Severity::Error,
                    "fs:scale:place",
                    Some(loc),
                    ".scale belongs into the deck itself, not into a library or a subcircuit",
                ),
                ".global" => {
                    self.diags.feature(format!("{dprefix}:dot:global"));
                    for t in split_tokens(&rest) {
                        self.lib.globals.push(t.to_ascii_lowercase());
                    }
                }
                _ if is_machine_open(&word) && lib_top => {
                    // the block is skipped; LTspice's reading of it is not probed
                    machine = Some((String::new(), sc, loc));
                    self.diags.push(
                        Severity::Unsupported,
                        "lt:lib:dot:machine",
                        Some(loc),
                        ".machine outside a subcircuit of a .lib file: LTspice's handling is not probed",
                    );
                }
                _ if is_machine_open(&word) => {
                    self.diags.feature("lt:dot:machine");
                    machine = Some((text.to_string(), sc, loc));
                }
                ".ic" if lib_top => self.diags.push(
                    Severity::Notice,
                    "lt:lib:dot:ic-ignored",
                    Some(loc),
                    ".ic outside a subcircuit of a .lib file is ignored (LTspice)",
                ),
                ".nodeset" if lib_top => self.diags.push(
                    Severity::Unsupported,
                    "lt:lib:dot:nodeset",
                    Some(loc),
                    ".nodeset outside a subcircuit of a .lib file: LTspice's handling is not probed",
                ),
                ".ic" | ".nodeset" => {
                    self.diags.feature(format!("{dprefix}:dot:{}", &word[1..]));
                    self.lib.scopes[sc].ics.push((
                        ElemCard {
                            text: rest.clone(),
                            loc,
                            dialect,
                        },
                        word == ".nodeset",
                    ));
                }
                // LTspice's card: read by the elaboration (elab/net.rs)
                ".net" if !lib_top && sc == 0 && dialect == Dialect::LtSpice => {
                    self.lib.directives.push(Directive {
                        word: "net".to_string(),
                        rest,
                        text: text.to_string(),
                        loc,
                        dialect,
                    });
                }
                ".net" if !lib_top => self.diags.push(
                    // in a subcircuit or in another dialect: not probed
                    Severity::Unsupported,
                    format!("{dprefix}:dot:net"),
                    Some(loc),
                    ".net (network parameters) is not supported",
                ),
                ".savestate" | ".loadstate" => self.diags.push(
                    Severity::Unsupported,
                    format!("{dprefix}:dot:{}", &word[1..]),
                    Some(loc),
                    format!("{word}: {}", crate::elab::STATE_WORDS),
                ),
                ".backanno" | ".probe" | ".probe64" | ".net" | ".text" | ".width" | ".lib_end" | ".alias" | ".endalias" | ".plot" => {
                    // `.plot` (probe fe/pr_plot): the raw keeps every vector, results unchanged
                    self.diags.push(
                        Severity::Note,
                        format!("{dprefix}:dot:{}", &word[1..]),
                        Some(loc),
                        format!("{word} ignored (no effect on results)"),
                    );
                }
                _ if word.starts_with('.') && lib_top => {
                    let w = &word[1..];
                    match w {
                        "options" | "option" | "opt" | "opts" | "save" | "meas" | "measure"
                        | "four" | "fourier" | "temp" => self.lib.directives.push(Directive {
                            word: w.to_string(),
                            rest,
                            text: text.to_string(),
                            loc,
                            dialect,
                        }),
                        "tran" | "op" | "ac" | "step" => self.diags.push(
                            Severity::Notice,
                            format!("lt:lib:dot:{w}-ignored"),
                            Some(loc),
                            format!(
                                "{word} outside a subcircuit of a .lib file is ignored (LTspice)"
                            ),
                        ),
                        _ => self.diags.push(
                            Severity::Unsupported,
                            format!("lt:lib:dot:{w}"),
                            Some(loc),
                            format!(
                                "{word} outside a subcircuit of a .lib file: LTspice's handling is not probed"
                            ),
                        ),
                    }
                }
                _ if lib_top => self.diags.push(
                    Severity::Notice,
                    "lt:lib:element-ignored",
                    Some(loc),
                    "element card outside a subcircuit of a .lib file is ignored (LTspice)",
                ),
                _ if word.starts_with('.') => {
                    if sc != 0 && is_machine_body(&word) {
                        // a machine card outside a `.machine` block: the block it belonged to
                        // was not recognised, so ignoring it would silently drop the machine
                        self.diags.push(
                            Severity::Unsupported,
                            format!("{dprefix}:dot:{}:outside-machine", &word[1..]),
                            Some(loc),
                            format!("{word} outside a .machine block"),
                        );
                        continue;
                    }
                    if sc != 0 {
                        self.subckt_dot_card(&word, dprefix, loc);
                        continue;
                    }
                    let word = match &*word {
                        // `/OP` prints the operating point in PSpice's output file
                        ".tran/op" if self.lib.scopes[0].dialect == Dialect::PSpice => ".tran",
                        w => w,
                    };
                    self.lib.directives.push(Directive {
                        word: word[1..].to_string(),
                        rest,
                        text: text.to_string(),
                        loc,
                        dialect,
                    });
                }
                _ => {
                    self.push_elem(
                        sc,
                        ElemCard {
                            text: text.to_string(),
                            loc,
                            dialect,
                        },
                    );
                }
            }
        }
        if sx_trailer > 0 {
            self.diags.push(
                Severity::Warning,
                "sx:trailer",
                Some(SrcLoc { file, line: 1 }),
                format!(
                    "{sx_trailer} encrypted-library trailer line(s) (?#@) skipped, not decoded"
                ),
            );
        }
        // preprocessor blocks left open at the end of the file
        let mut open: Vec<usize> = self
            .sx_open
            .iter()
            .filter(|(_, f)| !f.is_empty())
            .map(|(&k, _)| k)
            .collect();
        open.sort_unstable();
        for k in open {
            let frames = self.sx_open.remove(&k).unwrap_or_default();
            self.sx_nesting(&frames, "at the end of the file");
        }
        if let Some((_, _, mloc)) = machine {
            self.diags.push(
                Severity::Error,
                "lt:machine:unterminated",
                Some(mloc),
                ".machine without .endmachine",
            );
        }
        // blocks after the last card (never silently dropped)
        if !ended && in_section {
            while enc_i < enc_lines.len() {
                let lib_top = lib_mode && scopes.len() == base;
                self.encrypted_block(file, enc_lines[enc_i], scopes, lib_top);
                enc_i += 1;
            }
        }
        if !found_section {
            // LTspice reads nothing and runs on (probe fe2/elem/ls_sq_missing stops only on
            // the subcircuit it did not find)
            self.diags.push(
                Severity::Warning,
                "lt:lib:section-missing",
                Some(SrcLoc { file, line: 1 }),
                format!(
                    ".lib section {} not found in {}",
                    section.unwrap_or(""),
                    self.lib.files[file as usize].path.display()
                ),
            );
        }
    }
}

/// The program node of a `.model` card of a SIMetrix file.
fn model_node(m: &ModelDef, id: usize) -> Option<sx::Node> {
    let text = format!("{} {}", m.type_name, m.body);
    (m.dialect == Dialect::Simetrix).then_some(sx::Node::Model { id, text })
}

/// The program node of a closed block.
fn frame_node(f: sx::Frame) -> sx::Node {
    match f {
        sx::Frame::If {
            cond,
            loc,
            then: Some(then),
            items,
        } => sx::Node::If {
            cond,
            loc,
            then,
            els: items,
        },
        sx::Frame::If {
            cond,
            loc,
            then: None,
            items,
        } => sx::Node::If {
            cond,
            loc,
            then: items,
            els: Vec::new(),
        },
        sx::Frame::While {
            cond,
            max,
            loc,
            items,
        } => sx::Node::While {
            cond,
            max,
            loc,
            body: items,
        },
    }
}

/// The condition of a `.IF`/`.WHILE` card (`{expr}` or bare text) and the text after it.
fn sx_control(rest: &str) -> (String, &str) {
    let t = rest.trim();
    if t.starts_with('{') {
        let mut depth = 0i32;
        let mut quote = false;
        for (i, c) in t.char_indices() {
            match c {
                '\'' => quote = !quote,
                '{' if !quote => depth += 1,
                '}' if !quote => {
                    depth -= 1;
                    if depth == 0 {
                        return (t[1..i].trim().to_string(), &t[i + 1..]);
                    }
                }
                _ => {}
            }
        }
        return (String::new(), "");
    }
    (t.to_string(), "")
}

/// `f(x, y) = ...` after `.param`. Most lines are told by the first character after the name.
fn is_param_func(rest: &str) -> bool {
    let name = |c: u8| c.is_ascii_alphanumeric() || c == b'_';
    let n = rest.bytes().take_while(|&c| name(c)).count();
    let args = |a: &str| !a.is_empty() && a.bytes().all(name);
    n > 0
        && rest.as_bytes().get(n) == Some(&b'(')
        && rest[n + 1..].split_once(')').is_some_and(|(a, r)| {
            a.split(',').all(|a| args(a.trim())) && r.trim_start().starts_with('=')
        })
}

/// `.func name(args) {body}` / `= body` / `body`.
pub fn parse_func(rest: &str) -> Option<(String, Vec<String>, String)> {
    let open = rest.find('(')?;
    let name = rest[..open].trim();
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return None;
    }
    let close = open + rest[open..].find(')')?;
    let args: Vec<String> = rest[open + 1..close]
        .split(',')
        .map(|a| a.trim().to_ascii_lowercase())
        .filter(|a| !a.is_empty())
        .collect();
    let mut body = rest[close + 1..].trim();
    if let Some(b) = body.strip_prefix('=') {
        body = b.trim();
    }
    let body = crate::lex::unbrace(body).to_string();
    if body.is_empty() {
        return None;
    }
    Some((name.to_ascii_lowercase(), args, body))
}

/// `.model name type(params)`, `.model name type params`, `.model name AKO: base [type] (params)`.
/// Returns (name, type, ako base, params text).
pub fn parse_model(rest: &str) -> Option<(String, String, Option<String>, String)> {
    let rest = rest.trim();
    let sp = rest.find(char::is_whitespace)?;
    let name = rest[..sp].to_ascii_lowercase();
    let mut r = rest[sp..].trim_start();
    let mut ako = None;
    if r.len() >= 4 && r[..4].eq_ignore_ascii_case("ako:") {
        r = r[4..].trim_start();
        let end = r
            .find(|c: char| c.is_whitespace() || c == '(')
            .unwrap_or(r.len());
        ako = Some(r[..end].to_ascii_lowercase());
        r = r[end..].trim_start();
    }
    let end = r
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(r.len());
    let mut type_name = r[..end].to_ascii_lowercase();
    let mut body = r[end..].trim();
    if ako.is_none() && type_name.is_empty() {
        return None;
    }
    // AKO without a type: the identifier we read is the first parameter, not a type
    if ako.is_some() && body.starts_with('=') {
        type_name.clear();
        body = r.trim();
    }
    let body = if body.starts_with('(') && body.ends_with(')') {
        body[1..body.len() - 1].trim()
    } else if body.starts_with('(') && open_depth(body) > 0 {
        // the list's `)` is missing (cut by a `;` comment, `D(Ron=1 Vfwd=0.1;)`): LTspice reads
        // every parameter (probe tests/decks/front/fe2/parse/semi, model DY)
        body[1..].trim()
    } else {
        body
    };
    Some((name, type_name, ako, drop_unmatched_close(body)))
}

/// A SIMetrix `.model name {expr} ...` whose type a preprocessor variable chooses: the
/// type is kept as the braced text, resolved per instance.
fn parse_sx_model(rest: &str) -> Option<(String, String, Option<String>, String)> {
    let rest = rest.trim();
    let sp = rest.find(char::is_whitespace)?;
    let r = rest[sp..].trim_start();
    if !r.starts_with('{') {
        return None;
    }
    let close = r.find('}')?;
    let body = r[close + 1..].trim();
    let body = match body.strip_prefix('(').and_then(|b| b.strip_suffix(')')) {
        Some(b) => b.trim(),
        None => body,
    };
    Some((
        rest[..sp].to_ascii_lowercase(),
        r[..=close].to_ascii_lowercase(),
        None,
        body.to_string(),
    ))
}

/// Bracket depth (`(`/`{` minus `)`/`}`, quotes skipped) at the end of `s`.
fn open_depth(s: &str) -> i32 {
    let mut depth = 0i32;
    let mut in_quote = false;
    for &c in s.as_bytes() {
        match c {
            b'"' => in_quote = !in_quote,
            b'(' | b'{' if !in_quote => depth += 1,
            b')' | b'}' if !in_quote => depth -= 1,
            _ => {}
        }
    }
    depth
}

/// A `)` without a matching `(` in a `.model` parameter list is a separator: LTspice reads
/// `.MODEL Q NPN IS=1e-15 BF=50 RB =100)` and `Ron=10) Vfwd=0.5` with every parameter (probes
/// tests/decks/front/fe2/expr/mp_npn (= mp_npn_ref bitwise), mp_d, mp_d_mid).
///
/// Byte scan: every byte it looks at (`"`, brackets) is ASCII, and in UTF-8 an ASCII
/// byte never occurs inside a multi-byte character, so scanning bytes sees the same sequence of
/// these characters as scanning chars; a `)` becomes the one-byte ` `, so the result stays
/// UTF-8. Without an unmatched `)` it is the trimmed input, copied once.
fn drop_unmatched_close(body: &str) -> String {
    let mut depth = 0i32;
    let mut in_quote = false;
    let mut out: Option<Vec<u8>> = None;
    for (i, &c) in body.as_bytes().iter().enumerate() {
        if in_quote {
            if c == b'"' {
                in_quote = false;
            }
            continue;
        }
        match c {
            b'"' => in_quote = true,
            b'(' | b'{' => depth += 1,
            b')' | b'}' if depth > 0 => depth -= 1,
            b')' => out.get_or_insert_with(|| body.as_bytes().to_vec())[i] = b' ',
            _ => {}
        }
    }
    match out {
        None => body.trim().to_string(),
        Some(v) => String::from_utf8(v)
            .expect("ASCII byte replaced by ASCII")
            .trim()
            .to_string(),
    }
}

/// `.machine` header: LTspice accepts every word starting with `.mach` (probes
/// `.mach`, `.machin`, `.machx`, `.machinex` run the machine; `.mac` is an
/// unknown control card).
fn is_machine_open(word: &str) -> bool {
    word.starts_with(".mach")
}

/// `.endmachine`: LTspice accepts every word starting with `.endmach` (`.endmach`, `.endmachin`,
/// `.endmachx`); `.endm`, `.endma`, `.endmac` are a fatal "Bad closing machine syntax".
fn is_machine_close(word: &str) -> bool {
    word.starts_with(".endmach")
}

/// Cards that only have a meaning inside a `.machine` block.
fn is_machine_body(word: &str) -> bool {
    matches!(word, ".state" | ".rule" | ".output") || is_machine_close(word)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assignments() {
        assert_eq!(
            split_assignments("a=1 b={x*2} c = if(x>1, 2, 3),"),
            vec![
                ("a".into(), "1".into()),
                ("b".into(), "{x*2}".into()),
                ("c".into(), "if(x>1, 2, 3)".into())
            ]
        );
        assert_eq!(
            split_assignments("x {a==b}"),
            vec![("x".into(), "{a==b}".into())]
        );
        assert_eq!(
            split_assignments("k = a<=b"),
            vec![("k".into(), "a<=b".into())]
        );
    }

    #[test]
    fn model_unmatched_close() {
        assert_eq!(
            parse_model("QX NPN IS=1e-15 BF=50 RB =100)").unwrap().3,
            "IS=1e-15 BF=50 RB =100"
        );
        assert_eq!(
            parse_model("DX D Ron=10) Vfwd=0.5").unwrap().3,
            "Ron=10  Vfwd=0.5"
        );
        assert_eq!(
            parse_model("DY D(Is={f(1)} N=1)").unwrap().3,
            "Is={f(1)} N=1"
        );
        // missing `)` of the list (a `;` comment cut it)
        assert_eq!(
            parse_model("DZ D(Ron=1 Vfwd={g(2)}").unwrap().3,
            "Ron=1 Vfwd={g(2)}"
        );
    }

    #[test]
    fn models() {
        assert_eq!(
            parse_model("D1 D(Is=1e-14 N=1)").unwrap(),
            ("d1".into(), "d".into(), None, "Is=1e-14 N=1".into())
        );
        assert_eq!(
            parse_model("Q2 AKO: Q1 NPN (BF=200)").unwrap(),
            (
                "q2".into(),
                "npn".into(),
                Some("q1".into()),
                "BF=200".into()
            )
        );
        assert_eq!(
            parse_model("Q2 AKO:Q1 BF=200").unwrap(),
            ("q2".into(), "".into(), Some("q1".into()), "BF=200".into())
        );
        assert_eq!(
            parse_func("f(a, b) {a*b}").unwrap(),
            ("f".into(), vec!["a".into(), "b".into()], "a*b".into())
        );
    }
}

/// Include path handling on every OS (D33: Windows drive letters, verbatim paths, backslashes);
/// the Windows-only cases run on the Windows test machines (`xtask identity`).
#[cfg(test)]
mod path_tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs-front-paths-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("Models/Sub")).unwrap();
        std::fs::write(d.join("Models/Sub/Diode.LIB"), ".model d1 d\n").unwrap();
        std::fs::write(d.join("Models/Sub/Second.lib"), ".model d2 d\n").unwrap();
        std::fs::create_dir_all(d.join("decks")).unwrap();
        d
    }

    #[test]
    fn verbatim_prefix_is_stripped_only_when_equivalent() {
        let s = |x: &str| {
            strip_verbatim(PathBuf::from(x))
                .to_string_lossy()
                .into_owned()
        };
        assert_eq!(s(r"\\?\C:\work\a.net"), r"C:\work\a.net");
        assert_eq!(s(r"\\?\UNC\srv\share\a.net"), r"\\srv\share\a.net");
        assert_eq!(s(r"\\?\GLOBALROOT\Device\x"), r"\\?\GLOBALROOT\Device\x");
        assert_eq!(s(r"\\?\C:\a\..\b"), r"\\?\C:\a\..\b");
        let long = format!(r"\\?\C:\{}", "x".repeat(300));
        assert_eq!(s(&long), long);
        assert_eq!(s("/tmp/a.net"), "/tmp/a.net");
    }

    #[test]
    fn case_insensitive_backslash_and_parent_components() {
        let d = tmp("ci");
        let base = d.join("decks");
        let want = std::fs::canonicalize(d.join("Models/Sub/Diode.LIB")).unwrap();
        for rel in [
            "../models/sub/diode.lib",
            r"..\MODELS\sub\diode.lib",
            "./../Models/Sub/Diode.LIB",
        ] {
            let got = resolve_ci(&base, rel).unwrap_or_else(|| panic!("{rel}"));
            assert_eq!(std::fs::canonicalize(&got).unwrap(), want, "{rel}");
        }
        // absolute paths ignore the base
        let abs = canonical(&want);
        let abs_text = abs.to_str().unwrap().to_string();
        assert!(resolve_ci(Path::new("/nonexistent"), &abs_text).is_some());
        assert!(resolve_ci(&base, "../models/nope.lib").is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A deck reached through its canonical path (on Windows formerly a verbatim `\\?\` path)
    /// includes a library through `/`, `\` and `..`.
    #[test]
    fn relative_include_from_canonical_deck_path() {
        let d = tmp("incl");
        let deck = d.join("decks/top.net");
        let text = "* t\n.include ../Models/Sub/diode.lib\n.lib ..\\models\\SUB\\second.LIB\n\
                    D1 a 0 d1\nD2 a 0 d2\nV1 a 0 1\n.op\n.end\n";
        std::fs::write(&deck, text).unwrap();
        let canon = canonical(&deck);
        assert!(
            !canon.to_string_lossy().starts_with(r"\\?\"),
            "{}",
            canon.display()
        );
        let r = crate::load(&canon, &FrontOptions::default()).unwrap();
        assert!(!r.has_errors(), "{}", r.render_diagnostics());
        assert_eq!(r.files.len(), 3, "{:?}", r.files);
        for f in &r.files {
            assert!(!f.to_string_lossy().starts_with(r"\\?\"), "{}", f.display());
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Windows-made files: a UTF-16LE deck with BOM and CRLF including a UTF-8 library with CRLF
    /// through a backslash path.
    #[test]
    fn utf16_crlf_deck_with_backslash_include() {
        let d = tmp("u16");
        let text = "* t\r\n.include ..\\Models\\Sub\\diode.lib\r\nD1 a 0 d1\r\nV1 a 0 1\r\n.op\r\n.end\r\n";
        let mut b = vec![0xff, 0xfe];
        b.extend(text.encode_utf16().flat_map(u16::to_le_bytes));
        let deck = d.join("decks/u16.net");
        std::fs::write(&deck, b).unwrap();
        std::fs::write(d.join("Models/Sub/Diode.LIB"), ".model d1 d\r\n").unwrap();
        let r = crate::load(&deck, &FrontOptions::default()).unwrap();
        assert!(!r.has_errors(), "{}", r.render_diagnostics());
        assert_eq!(r.circuits.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(windows)]
    #[test]
    fn windows_drive_absolute_forms() {
        let d = tmp("win");
        let lib = canonical(&d.join("Models/Sub/Diode.LIB"));
        let text = lib.to_str().unwrap().to_string();
        assert_eq!(text.as_bytes()[1], b':', "{text}");
        // drive-absolute with either separator and any case, from an unrelated base
        let base = Path::new(r"C:\");
        assert!(resolve_ci(base, &text).is_some());
        assert!(resolve_ci(base, &text.replace('\\', "/")).is_some());
        assert!(resolve_ci(base, &text.to_lowercase()).is_some());
        let _ = std::fs::remove_dir_all(&d);
    }
}

/// Number of calls of the random functions `mc`, `flat`, `gauss` (`fs_spec::random`) in an
/// expression text: an identifier of that name (any case) followed by `(`.
///
/// Allocation-free: identifier bytes are ASCII, so the identifier is lowercased into
/// a stack buffer (longer ones, rare, take the old allocating path). Without a `(` in the text no
/// call is possible.
pub fn random_calls(text: &str) -> usize {
    let b = text.as_bytes();
    if !b.contains(&b'(') {
        return 0;
    }
    let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'$';
    // longer identifiers take the allocating path, so any `is_random_fn` name stays exact
    const MAX: usize = 8;
    let mut n = 0;
    let mut i = 0;
    while i < b.len() {
        if ident(b[i]) && (i == 0 || !ident(b[i - 1])) {
            let s = i;
            while i < b.len() && ident(b[i]) {
                i += 1;
            }
            let mut j = i;
            while j < b.len() && b[j] == b' ' {
                j += 1;
            }
            if j < b.len() && b[j] == b'(' {
                let hit = if i - s <= MAX {
                    let mut w = [0u8; MAX];
                    for (d, c) in w.iter_mut().zip(&b[s..i]) {
                        *d = c.to_ascii_lowercase();
                    }
                    // ASCII bytes only (the `ident` class): always valid UTF-8
                    std::str::from_utf8(&w[..i - s]).is_ok_and(fs_spec::random::is_random_fn)
                } else {
                    fs_spec::random::is_random_fn(&text[s..i].to_ascii_lowercase())
                };
                if hit {
                    n += 1;
                }
            }
        } else {
            i += 1;
        }
    }
    n
}

/// Whether a parameter value holds a string and, outside of strings, a call of `error` or
/// `stop`: the PSpice assertion `ERROR(cond, "message")`.
fn is_assertion(text: &str) -> bool {
    text.contains('"')
        && text.split('"').step_by(2).any(|part| {
            part.match_indices('(').any(|(i, _)| {
                let head = part[..i].trim_end();
                let word = head
                    .rfind(|c: char| !(c.is_ascii_alphanumeric() || "_.$#".contains(c)))
                    .map_or(head, |k| {
                        &head[k + head[k..].chars().next().map_or(0, char::len_utf8)..]
                    });
                word.eq_ignore_ascii_case("error") || word.eq_ignore_ascii_case("stop")
            })
        })
}

/// Whether `text` calls a random function ([`random_calls`]).
pub fn has_random_call(text: &str) -> bool {
    random_calls(text) > 0
}

/// Uses of the random functions outside the probed draw order (`fs_spec::random` docs) as
/// (key, location, message): inside subcircuits, in `.model`/`.func` bodies and dot cards
/// other than `.param`, and several calls on one card or in one parameter.
pub fn random_unsupported(lib: &Lib) -> Vec<(&'static str, SrcLoc, String)> {
    let mut out = Vec::new();
    let known = 1..lib.not_random.0;
    for (k, sc) in (lib.scopes.iter().enumerate()).filter(|(k, _)| !known.contains(k)) {
        let texts = sc
            .params
            .values()
            .map(|p| (p.text.as_str(), p.loc))
            .chain(sc.defaults.iter().map(|(_, t)| (t.as_str(), sc.loc)))
            .chain(sc.elems.iter().map(|e| (e.text.as_str(), e.loc)));
        for (t, loc) in texts {
            let n = random_calls(t);
            if n == 0 {
                continue;
            }
            if k != 0 {
                out.push((
                    "lt:func:random:subckt",
                    loc,
                    "mc()/flat()/gauss() inside a subcircuit (draw order not probed)".into(),
                ));
            } else if n > 1 {
                out.push((
                    "lt:func:random:multi",
                    loc,
                    "several mc()/flat()/gauss() calls on one card (draw order not probed)".into(),
                ));
            }
        }
        for f in sc.funcs.values() {
            if has_random_call(&f.body) {
                out.push((
                    "lt:func:random:func",
                    f.loc,
                    "mc()/flat()/gauss() in a .func body (not probed)".into(),
                ));
            }
        }
    }
    for m in lib.models.iter().skip(lib.not_random.1) {
        if has_random_call(&m.body) {
            out.push((
                "lt:func:random:model",
                m.loc,
                "mc()/flat()/gauss() in a .model card (not probed)".into(),
            ));
        }
    }
    for d in &lib.directives {
        if d.word != "param" && d.word != "params" && has_random_call(&d.rest) {
            out.push((
                "lt:func:random:directive",
                d.loc,
                format!("mc()/flat()/gauss() on a .{} card (not probed)", d.word),
            ));
        }
    }
    out
}

/// The deck may draw random values, so its circuits depend on the order of evaluation. A SIMetrix
/// preprocessor body counts too: its text is not looked through.
pub fn has_random(lib: &Lib) -> bool {
    let top = lib.scopes.first().is_some_and(|g| {
        g.params.values().any(|p| has_random_call(&p.text))
            || g.elems.iter().any(|e| has_random_call(&e.text))
    });
    top || (lib.scopes.iter().skip(lib.not_random.0)).any(|s| s.sx.is_some())
        || !random_unsupported(lib).is_empty()
}

#[cfg(test)]
mod startup_tests {
    use super::*;

    /// The allocating `random_calls` before the change (reference for the exact count).
    fn random_calls_ref(text: &str) -> usize {
        let b = text.as_bytes();
        let ident = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c == b'.' || c == b'$';
        let mut n = 0;
        let mut i = 0;
        while i < b.len() {
            if ident(b[i]) && (i == 0 || !ident(b[i - 1])) {
                let s = i;
                while i < b.len() && ident(b[i]) {
                    i += 1;
                }
                let mut j = i;
                while j < b.len() && b[j] == b' ' {
                    j += 1;
                }
                let w = text[s..i].to_ascii_lowercase();
                if j < b.len() && b[j] == b'(' && fs_spec::random::is_random_fn(&w) {
                    n += 1;
                }
            } else {
                i += 1;
            }
        }
        n
    }

    #[test]
    fn random_calls_matches_reference() {
        let texts = [
            "",
            "mc(1,0.1)",
            "MC (1, .1) + Gauss(2) * fLaT  (3)",
            "x.mc(1) $mc(1) _gauss(1) gauss_(1) gaussx(1) mcmcmcmcmc(1)",
            "{mc(1,tol)}+gauss\t(1)+flat\n(1)",
            "\u{e4}mc(1) mc\u{e4}(1) \u{b5}flat(1) flat(\u{fc}) \u{1d52a}c(1) gauss(1)\u{e9}",
            "mc gauss flat no parens",
            "averyveryverylongidentifier(1) mc(mc(mc(1)))",
            "FLAT(1)GAUSS(2)mc(3)",
            "(((((",
        ];
        for t in texts {
            assert_eq!(random_calls(t), random_calls_ref(t), "{t:?}");
        }
        assert_eq!(random_calls("MC (1, .1) + Gauss(2) * fLaT  (3)"), 3);
    }

    /// The char-mapping `drop_unmatched_close` before the change (reference for the exact text).
    fn drop_unmatched_close_ref(body: &str) -> String {
        let mut depth = 0i32;
        let mut quote: Option<char> = None;
        body.chars()
            .map(|c| {
                if let Some(q) = quote {
                    if c == q {
                        quote = None;
                    }
                    return c;
                }
                match c {
                    '"' => quote = Some(c),
                    '(' | '{' => depth += 1,
                    ')' | '}' if depth > 0 => depth -= 1,
                    ')' => return ' ',
                    _ => {}
                }
                c
            })
            .collect::<String>()
            .trim()
            .to_string()
    }

    #[test]
    fn drop_unmatched_close_matches_reference() {
        let bodies = [
            "",
            "IS=1e-15 BF=50 RB =100)",
            "Ron=10) Vfwd=0.5",
            "a=1)",
            ")",
            ")) )",
            " x=1 ",
            "\u{3000}x=1)\u{3000}",
            "x=1)\u{3000})",
            "x={f(1)}) y=\"a)b\") z=2",
            "x=\"unterminated ) quote",
            "}x=1} (y=2 ) ) )",
            "\u{e4}=1) \u{1d52a}=(2)) \u{b5}",
            "x=1\u{a0})",
        ];
        for b in bodies {
            assert_eq!(
                drop_unmatched_close(b),
                drop_unmatched_close_ref(b),
                "{b:?}"
            );
        }
    }
}
