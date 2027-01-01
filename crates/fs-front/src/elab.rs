//! Elaboration: parameters, functions, models, subcircuit flattening, element recognition and
//! IR emission for one `.step` point.
//!
//! Scoping (LTspice 17.2.4 probes `tests/decks/front/subparam.net`, `f4_*.net`):
//! - lexical: a subcircuit body sees its own parameters, then the scope where the `.subckt` is
//!   defined (global for top-level definitions), never the caller's (`lex` probe); in a
//!   PSpice file a name that no such scope has is looked up in the calling subcircuits
//!   (P7);
//! - inside a subcircuit instance: X-line override > `.subckt` line default > body `.param`
//!   (the body `.param` of a name that is also a subcircuit parameter is shadowed; probe s3);
//! - parameters are evaluated lazily and memoized per instance; cycles are errors.
//!
//! Unknown numbering (fs-ir module docs): ground, then netlist nodes in order of first
//! appearance among the terminals of the flattened instance list, then internal nodes of
//! parasitic expansion, then branch unknowns in instance order. Expressions are lowered with
//! provisional node/current references that are remapped when numbering is complete.

use fs_ir::fx::{FxHashMap as HashMap, FxHashSet as HashSet};
use fs_ir::transtate::TranSave;
use std::sync::Arc;

use fs_ir::{
    Analysis, Circuit, DcKind, DcSweep, ExprId, ExprNode, IStr, InstFlags, InstId, InstKind,
    Instance, Laplace, Leaf, MeasCard, Model, ModelId, Op, Options, Param, SaveItem, Source,
    SrcLoc, StepPoint, Sweep, Unknown, UnknownId, UnknownKind, Value, Wave, WaveKind,
};

use crate::Severity;
use crate::ast::{self, Ast, BinOp, Syn};
use crate::diag::Diags;
use crate::laplace;
use crate::lex::{
    balanced, call_form, glue_param_list, kv, split_args, split_tokens, split_top, unbrace,
};
use crate::library::{Dialect, ElemCard, Lib, model_class};
use crate::num::{lt_value, round15, si_value};
use crate::pool::Pool;
use crate::psrules;
use crate::sx;
use crate::vary::{Catalog, Resolved};

mod hbmem;
mod heat;
pub mod ibis;
pub mod line;
mod machine;
mod net;
mod scale;
mod simplis;
pub mod snp;
pub mod snpports;
mod tone;
mod vary;

/// An elaboration error: severity, feature key, message.
#[derive(Clone, Debug)]
pub struct LErr {
    pub sev: Severity,
    pub key: String,
    pub msg: String,
}

pub fn err(key: impl Into<String>, msg: impl Into<String>) -> LErr {
    LErr {
        sev: Severity::Error,
        key: key.into(),
        msg: msg.into(),
    }
}

pub fn decline(key: impl Into<String>, msg: impl Into<String>) -> LErr {
    LErr {
        sev: Severity::Unsupported,
        key: key.into(),
        msg: msg.into(),
    }
}

/// `a` followed by `b` (the hot `format!("{a}{b}")` of hierarchical names without the
/// formatting machinery).
/// An A-device parameter item that is a plain number (`10n`, `-1.25`, `200m`).
fn is_number_item(t: &str) -> bool {
    let mut c = t.chars();
    let lead = match c.next() {
        Some('+' | '-') => c.next(),
        x => x,
    };
    lead.is_some_and(|ch| ch.is_ascii_digit() || ch == '.') && lt_value(t).is_some()
}

/// LTspice's A-device parameter forms without `=` (probes pa, pc):
/// - `table (x y ...)` / `tbl (...)` with a blank before the list is `table(x y ...)`
///   (VARISTOR and OTA currents equal to the form without the blank);
/// - `name number` is `name=number` (`td 10n`, `Trise 10n`, `Tfall 20n` on BUF and SCHMITT:
///   the same edge times as with `=`). Only plain numbers bind; a word stays a flag.
fn adev_regroup(items: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(items.len());
    let mut it = items.into_iter().peekable();
    while let Some(t) = it.next() {
        let low = t.to_ascii_lowercase();
        if matches!(low.as_str(), "table" | "tbl") && it.peek().is_some_and(|n| n.starts_with('('))
        {
            let n = it.next().expect("peeked");
            out.push(format!("{t}{n}"));
            continue;
        }
        let word = t.starts_with(|c: char| c.is_ascii_alphabetic())
            && t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if word && it.peek().is_some_and(|n| is_number_item(n)) {
            let n = it.next().expect("peeked");
            out.push(format!("{t}={n}"));
            continue;
        }
        out.push(t);
    }
    out
}

fn cat(a: &str, b: &str) -> String {
    let mut s = String::with_capacity(a.len() + b.len());
    s.push_str(a);
    s.push_str(b);
    s
}

/// Expression parse cache shared by all step points (templates are parsed once).
#[derive(Default)]
pub struct ParseCache {
    map: HashMap<String, Result<Arc<Ast>, String>>,
    /// The same with [`ast::Syntax::Ps`].
    ps: HashMap<String, Result<Arc<Ast>, String>>,
    /// [`split_tokens`] of element/instance card texts (a pure function of the text), shared
    /// by every instance of a subcircuit card and by every step point.
    toks: HashMap<String, Arc<[String]>>,
    /// The run's generator of `mc()`/`flat()`/`gauss()` (`fs_spec::random`): one per load,
    /// continued across the step points.
    pub rng: fs_spec::random::LtRandom,
    /// The run's expression syntax (from the main deck's dialect; set before the first parse,
    /// so the text alone keys the map).
    pub syn: ast::Syntax,
    /// Prepared IBIS models.
    ibis: ibis::IbisCache,
}

impl ParseCache {
    pub fn get(&mut self, src: &str) -> Result<Arc<Ast>, LErr> {
        self.get_as(src, self.syn)
    }

    fn get_as(&mut self, src: &str, syn: ast::Syntax) -> Result<Arc<Ast>, LErr> {
        let map = match syn {
            ast::Syntax::Ps => &mut self.ps,
            _ => &mut self.map,
        };
        if let Some(r) = map.get(src) {
            return r.clone().map_err(|m| err("syntax:expr", m));
        }
        let r = ast::parse_with(src, syn).map(Arc::new).map_err(|e| e.0);
        map.insert(src.to_string(), r.clone());
        r.map_err(|m| err("syntax:expr", m))
    }

    /// `split_tokens(text)`, memoized.
    pub fn tokens(&mut self, text: &str) -> Arc<[String]> {
        if let Some(t) = self.toks.get(text) {
            return t.clone();
        }
        let t: Arc<[String]> = split_tokens(text).into();
        self.toks.insert(text.to_string(), t.clone());
        t
    }
}

/// Lowering context.
#[derive(Clone, Copy, Debug)]
pub struct Cx {
    /// Run-time (behavioural) context: V()/I()/time allowed, `temp` is the run-time leaf.
    pub runtime: bool,
    /// `x` of `Q=`/`Flux=` expressions.
    pub allow_x: bool,
    /// A constant of a `Laplace=` expression: `!=` is an operator there.
    pub laplace: bool,
}

/// A-device types handed to fs-dev (one line per type; the kinds refuse what they do not
/// implement). `inv` stays: LTspice rejects it and fs-dev names that.
const ADEV_TYPES: &[&str] = &[
    "buf",
    "inv",
    "and",
    "or",
    "xor",
    "schmitt",
    "dflop",
    "srflop",
    "counter",
    "phasedet",
    "ota",
    "varistor",
    "samplehold",
    "modulator",
    "dac5",
    // LTspice refuses a plain-text EXTOSC in a netlist; the plain model
    // copies spell it, and fs-dev implements it (on by default,
    // `fs_adev_extosc=0` turns it off; documented deviation)
    "extosc",
    // the same for TIMER: fs-dev implements it (on by default,
    // `fs_adev_timer=0` turns it off; documented deviation)
    "timer",
];

/// Internal type name of the PWM latch: the target of the masked type name in the
/// plain models. Only that masked name maps to it; the name itself is not in [`ADEV_TYPES`], so a
/// netlist that spells it is refused like any unknown type (LTspice has no plain-text name for it).
pub const ADEV_PWMLATCH: &str = "pwmlatch";

const PARAM: Cx = Cx {
    runtime: false,
    allow_x: false,
    laplace: false,
};
const LAPLACE: Cx = Cx {
    runtime: false,
    allow_x: false,
    laplace: true,
};
const RUNTIME: Cx = Cx {
    runtime: true,
    allow_x: false,
    laplace: false,
};

struct Env {
    scope: usize,
    /// Card indices from the top level down to this instance's X line: the netlist position
    /// of its contents (LTspice's output order).
    key: Vec<u32>,
    parent: Option<usize>,
    caller: Option<usize>,
    prefix: String,
    ports: HashMap<String, String>,
    /// Per formal port (lower case): the indices into `x_ports` of this instance's port and of
    /// every enclosing instance port the name reaches through (`Ix` attribution).
    port_tags: HashMap<String, Vec<u32>>,
    overrides: HashMap<String, ExprId>,
    memo: HashMap<String, ExprId>,
    busy: HashSet<String>,
    dialect: Dialect,
    /// SIMetrix preprocessor variables of this instance: the `vars:` values before its
    /// program runs, its final variables after.
    sx: Option<std::collections::HashMap<String, sx::Val>>,
    /// The models of the `.IF` branches this instance takes, by name.
    sx_models: HashMap<String, Vec<usize>>,
    /// The parameters of the `.IF` branches this instance takes.
    sx_params: HashMap<String, String>,
}

/// What an X line stands for when it is no subcircuit ([`Elab::file_part`]).
enum FilePart {
    /// Scope instance and index of the `.snp` card.
    Snp((usize, usize)),
    /// Index of the `.ibis` card.
    Ibis(usize),
}

enum Pending {
    Ic {
        target: Target,
        value: f64,
        nodeset: bool,
        loc: SrcLoc,
    },
    Save {
        target: Target,
        /// The name read literally (`v(vvdd:39763)`: a node named `vvdd:39763`) where it
        /// differs from the hierarchical reading `target` (`xvvdd.39763`); LTspice saves the
        /// literal node when both exist (probe tests/decks/front/save_colon*).
        literal: Option<Target>,
        loc: SrcLoc,
    },
    /// A `.print` wildcard: `V(*)` (kind `V`), `I(*)` (`I`) or a terminal-kind
    /// wildcard `IB(*)`, `ID(*)`, `I1(*)` (`Ib`, `Id`, `I1`: LTspice's spelling).
    SaveAll { kind: String },
    /// A `.print V(<pattern>)` / `I(<pattern>)` name glob (`*` = any run of characters,
    /// lowercase): the matching top-level node voltages / element currents (`node` = `V`).
    SaveGlob {
        node: bool,
        pat: String,
        loc: SrcLoc,
    },
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Node(String),
    Current(String),
    /// `Ix(U1:p)`: subcircuit instance path (`xu1`, `xu1.x2`) and lower-case port name.
    Port(String, String),
    /// `Id(M1)` on `.save`: flattened instance name and LTspice's kind spelling (`Id`).
    Term(String, String),
}

/// The nodes LTspice 17.2.4 saves for a `.print` expression item `{...}` (40 probes
/// devprobe/print_e_*, _f_*): at most one `V()`. Skip leading `(` and blanks; if the text
/// then starts with `V(`, that `V()` (one or two nodes) is saved and the rest ignored; otherwise
/// retry after the next comma (at any depth). `I()`, `VR()`/`VM()`/`P()`, names and numbers
/// save nothing; a hierarchical `V(x1.m)` saves nothing either. `None`: nothing saved.
fn print_expr_v(item: &str) -> Option<Vec<String>> {
    let s = item.strip_prefix('{').unwrap_or(item);
    let s = s.strip_suffix('}').unwrap_or(s);
    let mut rest = s;
    loop {
        let r = rest.trim_start_matches(|c: char| c == '(' || c.is_whitespace());
        let b = r.as_bytes();
        if b.len() >= 2 && b[0].eq_ignore_ascii_case(&b'v') && b[1] == b'(' {
            let body = &r[2..];
            let mut depth = 0i32;
            let end = body.char_indices().find_map(|(k, c)| match c {
                '(' => {
                    depth += 1;
                    None
                }
                ')' if depth == 0 => Some(k),
                ')' => {
                    depth -= 1;
                    None
                }
                _ => None,
            })?;
            let args: Vec<String> = body[..end]
                .split(',')
                .map(|p| p.chars().filter(|c| !c.is_whitespace()).collect())
                .collect();
            let ok = (1..=2).contains(&args.len())
                && args
                    .iter()
                    .all(|a: &String| !a.is_empty() && !a.contains(['.', '(', ')']));
            return ok.then_some(args);
        }
        rest = &rest[rest.find(',')? + 1..];
    }
}

/// A device current on `.save` as LTspice reads it (probes devprobe/of3_one_*,
/// of3_xs_*): `I(R1)`, `Id(M1)`, `Ig(u1:m1)`: the flattened instance name, every `:` segment
/// before the element an X instance written without its `X` (`u1:2:m1` is `xu1.x2.m1`;
/// `xu1.m1` and `xu1:m1` name nothing in LTspice), and the kind (`None` for `I`, else `Id`,
/// `Ig`, ... as LTspice spells it). `None` for anything else (`V(..)`, `Ix(..)`).
fn dev_current(tok: &str) -> Option<(String, Option<String>)> {
    let t = tok.trim();
    let open = t.find('(')?;
    let kind = t[..open].trim().to_ascii_lowercase();
    let is_kind = kind == "i"
        || (kind.len() == 2 && kind.starts_with('i') && kind != "ix" && kind.is_ascii());
    if !is_kind {
        return None;
    }
    let close = open + t[open..].find(')')?;
    if !t[close + 1..].trim().is_empty() {
        return None;
    }
    let inner: String = t[open + 1..close]
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    let segs: Vec<&str> = inner.split(':').collect();
    if segs.iter().any(|s| s.is_empty()) {
        return None;
    }
    let (leaf, path) = segs.split_last()?;
    let mut name: String = path.iter().map(|p| format!("x{p}.")).collect();
    name.push_str(leaf);
    let kind = (kind != "i").then(|| match (&kind[1..], leaf.starts_with('z')) {
        // an IGBT's currents under the names of LTspice 17
        ("d", true) => "Ic".to_string(),
        ("s", true) => "Ie".to_string(),
        (k, _) => format!("I{k}"),
    });
    Some((name, kind))
}

/// `Ix(U1:X2:p)` read as LTspice names it: the instance path segments without their
/// `X` (`U1:X2` is `xu1.xx2`), the last segment the port. `literal`: the segments as written
/// (`XU1:p` is `xu1`). `None` without a `:`.
fn port_target(prefix: &str, inner: &str, literal: bool) -> Option<Target> {
    let (path, port) = inner.rsplit_once(':')?;
    if path.is_empty() || port.is_empty() || path.split(':').any(str::is_empty) {
        return None;
    }
    let segs: Vec<String> = path
        .split(':')
        .map(|s| {
            let s = s.to_lowercase();
            if literal { s } else { format!("x{s}") }
        })
        .collect();
    Some(Target::Port(
        format!("{prefix}{}", segs.join(".")),
        port.to_lowercase(),
    ))
}

pub struct Elab<'a> {
    pub(crate) lib: &'a Lib,
    pub diags: &'a mut Diags,
    cache: &'a mut ParseCache,
    pool: Pool,
    envs: Vec<Env>,
    insts: Vec<Instance>,
    inst_ix: HashMap<IStr, InstId>,
    /// Provisional nodes: name, internal?, first expression-reference location.
    nodes: Vec<(String, bool)>,
    node_ix: HashMap<String, u32>,
    node_ref_loc: HashMap<u32, SrcLoc>,
    /// Provisional current references: flattened instance name, terminal letter of a device
    /// terminal current (`Id(M1)`: `d`; None for `I(R1)`), first location.
    currents: Vec<(String, Option<char>, SrcLoc)>,
    current_ix: HashMap<(String, Option<char>), u32>,
    pending_controls: Vec<(InstId, Vec<String>, SrcLoc)>,
    /// `.INIT` start values of SIMPLIS parts by full element name.
    sx_init: std::collections::BTreeMap<String, simplis::Start>,
    /// Digital parts with plain cards (elab/simplis/events.rs).
    sx_parts: Vec<simplis::EventPart>,
    /// Pins of coupled IBIS packages, in deck order.
    ibis_pins: Vec<ibis::PackagePin>,
    pending: Vec<Pending>,
    models: Vec<Model>,
    model_memo: HashMap<(usize, usize), ModelId>,
    /// Per library scope: every `p` with a model named `p.<suffix>` (binned sets).
    set_prefixes: HashMap<usize, HashSet<String>>,
    /// First resistor with an AC resistance (`R n1 n2 1k AC 5k`): only the AC analyses use it.
    r_ac: Option<(String, SrcLoc)>,
    /// `@` FRA devices in card order and the `.fra` card's location, if any.
    fra_devs: Vec<fs_ir::FraDev>,
    fra_card: Option<SrcLoc>,
    /// Ports and network-parameter cards (`.net`, `.lin`, `.sp`).
    net: net::NetState,
    /// Table files of lossy lines (`line.rs`).
    line: line::LineState,
    /// S-parameter blocks used so far (`snp.rs`).
    snp: snp::SnpState,
    /// The deck is stepped (this is one `.step` point).
    stepped: bool,
    /// The run's value overrides, or the catalogue being made.
    vary: Option<Box<vary::State<'a>>>,
    /// The `.scale` cards (`scale.rs`).
    scale: scale::State,
    /// `.loopgain` cards in card order: the words after the card name.
    loop_cards: Vec<(SrcLoc, Vec<String>)>,
    globals: HashSet<String>,
    temp: f64,
    /// `.options fs_crser=<nonzero>`: a capacitor with a numeric Rser
    /// (and no Lser) becomes one branch (`InstKind::CapRser`). Read from the directives in
    /// [`elaborate`] ([`crser_option`], or the command line), since `.options` is elaborated
    /// after the elements.
    crser: bool,
    func_depth: u32,
    cur_loc: Option<SrcLoc>,
    /// The netlist position of the card being elaborated (`Env::key` plus its card index);
    /// recorded per instance in `inst_keys` (output order).
    cur_key: Vec<u32>,
    inst_keys: Vec<Vec<u32>>,
    /// Letter of the element card being elaborated (random functions, `random_call`).
    cur_letter: char,
    model_busy: HashSet<usize>,
    /// `.print` cards (LTspice reads them as `.save`; an empty resulting set is fatal there).
    print_locs: Vec<SrcLoc>,
    /// A `.print ... all` (every vector).
    print_all: bool,
    /// Settings of a PSpice deck that are not used ([`crate::options::PSPICE_UNUSED`]).
    ps_unused: Vec<String>,
    sx_pop: simplis::analysis::PopOptions,
    /// `.save` cards.
    save_locs: Vec<SrcLoc>,
    /// Capacitor series-chain internal nodes and the capacitor's first terminal (node ids),
    /// for the `uic` start values implied by `.ic` (`Circuit::ic_implied`).
    chain_follow: Vec<(u32, u32)>,
    /// Subcircuit instance ports in flattening order: (instance path, port, outer node name).
    x_ports: Vec<(String, String, String)>,
    /// Per `x_ports` entry: the (instance, terminal position) pairs whose terminal was written
    /// as that port inside the instance (nested instances included), for `Ix`.
    port_terms: Vec<Vec<(InstId, u32)>>,
    /// The same for the pins of IBIS parts; their tags are [`PIN_TAG`] + index.
    pin_terms: Vec<PinTerms>,
    /// Port-tagged terminals read since the current element card started: (reading position
    /// among the card's terminals, node, `x_ports` indices); [`Self::push`] assigns them to
    /// each new instance's terminal positions.
    term_pending: Vec<(u32, u32, Vec<u32>)>,
    /// Where a value was computed from `temp` before the run (paths of subcircuits), for `.heat`.
    temp_read: HashSet<String>,
    /// Terminals read since the current element card started (the next one's position).
    term_seq: u32,
    /// Flattened names of element cards that were declined or failed, and the flattened names
    /// of all their other words (possible nodes): a current or node only they would have
    /// provided is reported as a Note, not as a second error.
    failed_elems: HashSet<String>,
    failed_words: HashSet<String>,
    /// D/Q/M models whose `T_ABS` was applied to their instances or ignored.
    t_abs_models: HashSet<ModelId>,
    /// Inside `ICMODE=`: the value of `ANALYSIS` ([`Self::icmode`]).
    analysis: Option<f64>,
    /// `.options gmin`, for the name `GMIN` of a PSpice file; `None`: not a plain number.
    gmin: Option<f64>,
    /// C and L with `ICMODE=0`.
    icmode0: HashSet<String>,
    /// C and L of SIMetrix files with `IC=`.
    sx_ic: HashSet<String>,
    /// The `FREQ` tables: line, first and last frequency ([`Self::freq_range`]).
    freq_rows: Vec<(SrcLoc, f64, f64)>,
    /// Inside the arguments of `IFF`.
    in_iff: bool,
    /// The reading of LOG in a LAPLACE model was named.
    log_told: bool,
    /// Inside `cur=`, `vol=` or `chg=`: `pwr` keeps the sign of its base.
    signed_pwr: bool,
}

/// `term_pending`: indices from here on are those of `pin_terms`.
const PIN_TAG: u32 = 1 << 31;
/// A pin of an IBIS part: (part, name of the pin's current, node, terminals).
type PinTerms = (String, &'static str, String, Vec<(InstId, u32)>);

/// Device-model parameters of the LTspice ideal diode.
/// LTspice's reading of the text `1e308` (probe parity/num_exp); an infinite `.param` used in a
/// B source becomes this (probe parity/ctx_div0_bp).
const LT_1E308: f64 = 9.999999999999998e307;

const IDEAL_DIODE_PARAMS: [&str; 9] = [
    "ron",
    "roff",
    "vfwd",
    "vrev",
    "rrev",
    "ilimit",
    "revilimit",
    "epsilon",
    "revepsilon",
];

/// A source table token (`table(...)`, `tbl(...)`, `table=(...)`, or `table`/`tbl` followed by a
/// `(...)` token, case-insensitive): the text inside the parentheses, and whether the next
/// token was used.
fn source_table_args(t: &str, next: Option<&String>) -> Option<(String, bool)> {
    let is_kw = |s: &str| s.eq_ignore_ascii_case("table") || s.eq_ignore_ascii_case("tbl");
    let inner = |s: &str| {
        let s = s.trim();
        (s.starts_with('(') && s.ends_with(')') && s.len() >= 2)
            .then(|| s[1..s.len() - 1].to_string())
    };
    if let Some((n, args)) = call_form(t) {
        if is_kw(n.trim()) {
            return Some((args.to_string(), false));
        }
    }
    if let Some((k, v)) = kv(t) {
        if is_kw(k.trim()) {
            return inner(v).map(|a| (a, false));
        }
    }
    if is_kw(t) {
        return next.and_then(|n| inner(n)).map(|a| (a, true));
    }
    None
}

/// The upper-case form of a latin-1 letter as LTspice prints it (`å` -> `Å`); characters
/// without a single-character latin-1 upper case (`ß`, `ÿ`, `µ`) stay as they are.
fn upper_latin1(c: char) -> char {
    let mut u = c.to_uppercase();
    match (u.next(), u.next()) {
        (Some(x), None) if (x as u32) < 0x100 => x,
        _ => c,
    }
}

/// Elements whose current is a branch unknown (voltage-defined elements, 3.1).
/// Whether an instance dimension `x` lies in a bin `[lo, hi]` (both ends inclusive, LTspice
/// 17.2.4: probes devprobe/bsim4_bb_l_eq_40n, l_eq_20u, w_eq_wmin, w_eq_wmax).
fn bin_fits(x: f64, lo: f64, hi: f64) -> bool {
    lo <= x && x <= hi
}

/// `.options fs_crser=<x>` of the top-level directives: `Ok(x != 0)` for
/// the last setting (fastspice-only keys keep the last setting, options),
/// `Ok(true)` when absent (default on since; `fs_crser=0` opts out and reproduces the
/// R + internal node + C chain bit for bit), `Err(loc)` when the last setting is not a number literal (a bare
/// flag, a string or an expression: the option must be known before the elements are
/// elaborated, so nothing is evaluated).
fn crser_option(lib: &Lib) -> Result<bool, SrcLoc> {
    match option_num(lib, "fs_crser") {
        None => Ok(true),
        Some((v, loc)) => v.map(|x| x != 0.0).ok_or(loc),
    }
}

/// The last `.options <name>=<x>` of the deck, read before the elements: the number (`None`: not a
/// plain one) and the place.
fn option_num(lib: &Lib, name: &str) -> Option<(Option<f64>, SrcLoc)> {
    let mut out = None;
    for d in &lib.directives {
        if !matches!(d.word.as_str(), "options" | "option" | "opt" | "opts") {
            continue;
        }
        for t in split_tokens(&d.rest) {
            let (key, val) = match kv(&t) {
                Some((k, v)) => (k.to_ascii_lowercase(), Some(v)),
                None => (t.to_ascii_lowercase(), None),
            };
            if key == name {
                out = Some((val.and_then(si_value), d.loc));
            }
        }
    }
    out
}

fn has_branch(inst: &Instance) -> bool {
    matches!(
        inst.kind,
        InstKind::Vsource
            | InstKind::Inductor
            | InstKind::FluxInductor
            | InstKind::CapRser
            | InstKind::Vcvs
            | InstKind::Ccvs
            | InstKind::BehavioralV
    ) || (inst.kind == InstKind::Laplace
        && inst
            .params
            .iter()
            .any(|p| p.key == "output" && p.value == Value::Str("v".into())))
}

/// Two-terminal-current elements whose `I(...)` an expression may read through a series sense
/// source: the terminal whose inflow is LTspice's `I(dev)` (the element's whole current;
/// control terminals of G/S/W draw none). LTspice reports voltage-controlled switches from the
/// second terminal to the first (devprobe sw_tran, ps_dc), everything else into the first.
/// Multi-terminal devices have per-terminal currents ([`device_terminal`]; `I(M1)` is an error
/// like in LTspice); A and T stay `Leaf::DeviceCurrent` (declined `lt:bfunc:i(device)`).
fn sense_terminal(kind: InstKind) -> Option<usize> {
    match kind {
        InstKind::LtSwitch | InstKind::PSwitch => Some(1),
        InstKind::Resistor
        | InstKind::Capacitor
        | InstKind::ChargeCap
        | InstKind::Isource
        | InstKind::Vccs
        | InstKind::Cccs
        | InstKind::BehavioralI
        | InstKind::BehavioralR
        | InstKind::Laplace
        | InstKind::Diode
        | InstKind::IdealDiode
        | InstKind::LtCSwitch
        | InstKind::PCSwitch => Some(0),
        _ => None,
    }
}

/// MOSFETs, BJTs and JFETs: currents are per terminal (`Id(M1)`), `I(M1)` is LTspice's fatal
/// "Unknown device current" (probes fe2/expr/dc_mos_i, dc_bjt_i).
fn is_terminal_device(kind: InstKind) -> bool {
    matches!(
        kind,
        InstKind::Mos1
            | InstKind::Mos2
            | InstKind::Mos3
            | InstKind::Bsim3
            | InstKind::Bsim4
            | InstKind::Vdmos
            | InstKind::Bjt
            | InstKind::Jfet
            | InstKind::Igbt
    )
}

/// The terminal whose inflow is LTspice's `I<t>(dev)` (probes tests/decks/front/fe2/expr/dc_*:
/// every value is the current INTO the terminal: `Is(M1) < 0` for a conducting NMOS,
/// `Ie(Q1) < 0` for an active NPN, PMOS/PNP mirrored; inside subcircuits by the local name,
/// dc_mos_sub). MOS (all levels): d g s b; VDMOS: d g s; BJT: c b e; JFET: d g s; IGBT: LTspice
/// calls its collector `d` and its emitter `s`.
/// Other combinations (BJT substrate, VDMOS `Ib`, other elements) are not probed: None.
/// A VDMOS's 4th node is its source (LTspice: fatal error otherwise), and LTspice 17.2.4
/// stops on `Ib(M1)` with "Unknown device current" (probe devprobe/vdmos_bulk_ib).
fn device_terminal(kind: InstKind, t: char, n_terms: usize) -> Option<usize> {
    let k = match (kind, t) {
        (InstKind::Vdmos, 'b') => return None,
        (
            InstKind::Mos1
            | InstKind::Mos2
            | InstKind::Mos3
            | InstKind::Bsim3
            | InstKind::Bsim4
            | InstKind::Vdmos,
            _,
        ) => match t {
            'd' => 0,
            'g' => 1,
            's' => 2,
            'b' => 3,
            _ => return None,
        },
        (InstKind::Bjt, 'c') => 0,
        (InstKind::Bjt, 'b') => 1,
        (InstKind::Bjt, 'e') => 2,
        (InstKind::Jfet, 'd') => 0,
        (InstKind::Jfet, 'g') => 1,
        (InstKind::Jfet, 's') => 2,
        // Ic Ig Ie in LTspice 26, Id Ig Is in LTspice 17
        (InstKind::Igbt, 'c' | 'd') => 0,
        (InstKind::Igbt, 'g') => 1,
        (InstKind::Igbt, 'e' | 's') => 2,
        _ => return None,
    };
    (k < n_terms).then_some(k)
}

fn lt_hier_node(node: &str) -> String {
    // `Q8:11` -> `xq8.11`
    if !node.contains(':') {
        return node.to_string();
    }
    let parts: Vec<&str> = node.split(':').collect();
    let (leaf, path) = parts.split_last().expect("non-empty");
    let mut out: Vec<String> = path
        .iter()
        .map(|p| {
            if p.to_lowercase().starts_with('x') {
                p.to_string()
            } else {
                format!("x{p}")
            }
        })
        .collect();
    out.push(leaf.to_string());
    out.join(".")
}

/// Does the transient, or the search of `.pop`, start with `uic`?
fn with_uic(c: &Circuit) -> bool {
    c.pop.as_ref().is_some_and(|p| p.uic)
        || (c.analyses.iter()).any(|a| matches!(a, Analysis::Tran { uic: true, .. }))
}

fn assert_word(stop: bool) -> &'static str {
    if stop { "STOP" } else { "ERROR" }
}

/// A `.param` value with `(` left open: LTspice closes them at the end, inside the value's `{}`
/// (`.param p=if(1>0,2,if(1<0,3,4)` is 2, `{1m/Pwr(10,(q/20)}` is 1m/10**(q/20); probes
/// fe2/expr/up_param, up_param2). Instance values and B sources with a missing `)` stay errors
/// (LTspice: "unbalanced parentheses", up_inst; Syntax Error, up_b). None if balanced.
fn close_parens(text: &str) -> Option<String> {
    let mut depth = 0i64;
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
    }
    if depth <= 0 {
        return None;
    }
    let t = text.trim_end();
    let close = ")".repeat(depth as usize);
    Some(match t.strip_suffix('}') {
        Some(inner) => format!("{inner}{close}}}"),
        None => format!("{t}{close}"),
    })
}

/// A plain value whose number is followed by a second `.` (`3..01k`, `1.2.3`, `4.6.1`,
/// `2.5.k`, `-.0.01`): LTspice's reader takes the (signed) number before it and ignores the
/// rest, suffix included (probes fe2/expr/nm_dd, nm_ddd, nm_ver, nm_dot2 for instance values;
/// nm_model_dd (`Vh=-.0.01` is bitwise `Vh=0`) for model parameters; nm_gtab (`-.0.4` is -0)
/// for E/G table points). None for anything else.
fn number_before_dot(text: &str) -> Option<f64> {
    let t = text.trim();
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let (num_end, end) = crate::num::match_number(body)?;
    // the mantissa ends at a '.' (no suffix letters in between)
    if end != num_end || !body[num_end..].starts_with('.') {
        return None;
    }
    let v = lt_value(&body[..num_end])?;
    Some(if neg { -v } else { v })
}

/// `text` without the whitespace-separated words equal to `word` (ASCII case-insensitive)
/// outside brackets, and whether there was one.
fn strip_word(text: &str, word: &str) -> (String, bool) {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut found = false;
    let (mut i, mut depth) = (0usize, 0i32);
    while i < b.len() {
        let at_word = depth == 0
            && (i == 0 || b[i - 1].is_ascii_whitespace())
            && text[i..].len() >= word.len()
            && text.is_char_boundary(i + word.len())
            && text[i..i + word.len()].eq_ignore_ascii_case(word)
            && b.get(i + word.len())
                .is_none_or(|c| c.is_ascii_whitespace());
        if at_word {
            found = true;
            i += word.len();
            continue;
        }
        let c = text[i..].chars().next().expect("in range");
        match c {
            '(' | '{' => depth += 1,
            ')' | '}' => depth -= 1,
            _ => {}
        }
        out.push(c);
        i += c.len_utf8();
    }
    (out.trim().to_string(), found)
}

/// Skip `k` whitespace-separated words (bracket groups kept) and return the rest.
fn after_tokens(text: &str, k: usize) -> &str {
    let mut i = 0usize;
    let b = text.as_bytes();
    for _ in 0..k {
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut depth = 0i32;
        while i < b.len() && (depth > 0 || !b[i].is_ascii_whitespace()) {
            match b[i] {
                b'(' | b'{' => depth += 1,
                b')' | b'}' => depth -= 1,
                _ => {}
            }
            i += 1;
        }
    }
    text[i..].trim()
}

/// Find a top-level ` kw=` (kw in `opts`, case-insensitive) in `s`; returns its byte offset.
/// (trip cut): mark a behavioral source for the LTspice
/// `tripdv`/`tripdt` step rule (`btrip` = 1; the device applies the defaults or the given
/// values). LTspice 17.2.4 applies it to B `V=`/`I=`, E/G `VALUE=`, E/G `TABLE {x} =`, E/G
/// POLY(n) and F/H POLY(n); not to B `R=`, linear E/G/F/H, the E/G `nc+ nc- table=` form or
/// the I/V `table(...)` load line (devprobe btrip_*): those stay unmarked.
fn mark_btrip(i: &mut Instance) {
    i.params.push(Param {
        key: "btrip".into(),
        value: Value::Num(1.0),
    });
}

fn find_option(s: &str, opts: &[&str]) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    for i in 0..b.len() {
        match b[i] {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth -= 1,
            _ => {}
        }
        if depth != 0 || !(i == 0 || b[i - 1].is_ascii_whitespace()) {
            continue;
        }
        for o in opts {
            let e = i + o.len();
            if e <= b.len() && b[i..e].eq_ignore_ascii_case(o.as_bytes()) {
                let mut k = e;
                while k < b.len() && b[k] == b' ' {
                    k += 1;
                }
                if k < b.len() && b[k] == b'=' && i > 0 {
                    return Some(i);
                }
            }
        }
    }
    None
}

/// The node names of a parenthesized node group `(a,b)`, `(a, b)`, `( a , b )`, `(a)`: LTspice
/// reads the parentheses and commas around nodes as separators (probes
/// `tests/decks/front/fe/np_*`, E/G linear and POLY, S, R, D, also on output nodes). None for
/// anything else (expressions, keywords, values with operators inside braces).
fn node_group(t: &str) -> Option<Vec<&str>> {
    let inner = t.strip_prefix('(')?.strip_suffix(')')?;
    if inner.contains(['(', ')', '{', '}', '=', '\'', '"']) {
        return None;
    }
    let parts: Vec<&str> = inner
        .split([',', ' ', '\t'])
        .filter(|p| !p.is_empty())
        .collect();
    (!parts.is_empty()).then_some(parts)
}

/// Expand node groups among the first `max_nodes` node fields of an element card (see
/// [`node_group`]). Scanning stops at the first field that cannot be a node (a `key=value`, a
/// `{}` expression, a call form like `POLY(2)` or `table(...)`, or a controlled-source keyword),
/// so value lists after the nodes are never touched. None when nothing was expanded.
pub(crate) fn expand_node_groups(text: &str, max_nodes: usize) -> Option<String> {
    let toks = split_tokens(text);
    let mut out: Vec<String> = vec![toks.first()?.clone()];
    let mut nodes = 0usize;
    let mut changed = false;
    let mut i = 1;
    while i < toks.len() && nodes < max_nodes {
        let t = &toks[i];
        if let Some(parts) = node_group(t) {
            if nodes + parts.len() > max_nodes {
                break;
            }
            nodes += parts.len();
            out.extend(parts.iter().map(|p| p.to_string()));
            changed = true;
            i += 1;
            continue;
        }
        let low = t.to_ascii_lowercase();
        let keyword = ["poly", "value", "table", "laplace", "freq", "chebyshev"]
            .iter()
            .any(|k| kw_at(&low, k));
        if kv(t).is_some() || t.contains(['{', '(', '=']) || keyword {
            break;
        }
        nodes += 1;
        out.push(t.clone());
        i += 1;
    }
    if !changed {
        return None;
    }
    out.extend(toks[i..].iter().cloned());
    Some(out.join(" "))
}

/// `xN` / `XN` with a decimal integer N >= 1 (a capacitor's parallel count, see `elem_rcl`).
fn cap_parallel_count(t: &str) -> Option<u32> {
    let d = t.strip_prefix(['x', 'X'])?;
    if d.is_empty() || !d.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    d.parse::<u32>().ok().filter(|&n| n >= 1)
}

pub(crate) fn is_valueish(t: &str) -> bool {
    si_value(t).is_some()
        || t.starts_with('{')
        || t.starts_with('\'')
        || t.starts_with('-')
        || t.starts_with('+')
        || t.starts_with('.')
        || t.starts_with('(')
}

impl<'a> Elab<'a> {
    pub fn new(
        lib: &'a Lib,
        diags: &'a mut Diags,
        cache: &'a mut ParseCache,
        step: &[(String, f64)],
        temp: f64,
    ) -> Self {
        let mut e = Elab {
            lib,
            diags,
            cache,
            pool: Pool::default(),
            envs: Vec::new(),
            insts: Vec::new(),
            inst_ix: HashMap::default(),
            nodes: vec![("0".to_string(), false)],
            node_ix: HashMap::from_iter([("0".to_string(), 0)]),
            node_ref_loc: HashMap::default(),
            currents: Vec::new(),
            current_ix: HashMap::default(),
            pending_controls: Vec::new(),
            sx_init: std::collections::BTreeMap::new(),
            sx_parts: Vec::new(),
            ibis_pins: Vec::new(),
            pending: Vec::new(),
            models: Vec::new(),
            model_memo: HashMap::default(),
            set_prefixes: HashMap::default(),
            r_ac: None,
            fra_devs: Vec::new(),
            fra_card: None,
            net: net::NetState::default(),
            line: line::LineState::default(),
            snp: snp::SnpState::default(),
            stepped: false,
            vary: None,
            scale: scale::State::default(),
            loop_cards: Vec::new(),
            globals: lib.globals.iter().cloned().collect(),
            temp,
            crser: false,
            func_depth: 0,
            cur_loc: None,
            cur_key: Vec::new(),
            inst_keys: Vec::new(),
            cur_letter: ' ',
            model_busy: HashSet::default(),
            print_locs: Vec::new(),
            print_all: false,
            ps_unused: Vec::new(),
            sx_pop: Default::default(),
            save_locs: Vec::new(),
            chain_follow: Vec::new(),
            x_ports: Vec::new(),
            port_terms: Vec::new(),
            pin_terms: Vec::new(),
            term_pending: Vec::new(),
            temp_read: HashSet::default(),
            term_seq: 0,
            failed_elems: HashSet::default(),
            failed_words: HashSet::default(),
            t_abs_models: HashSet::default(),
            analysis: None,
            gmin: option_num(lib, "gmin").map_or(Some(1e-12), |(v, _)| v),
            icmode0: HashSet::default(),
            sx_ic: HashSet::default(),
            freq_rows: Vec::new(),
            in_iff: false,
            log_told: false,
            signed_pwr: false,
        };
        // `step`: the swept parameters without the temperature sweep (step::point_env); a
        // `.step param temp` value shadows the builtin `temp` like any parameter
        let mut overrides = HashMap::default();
        for (n, v) in step {
            let id = e.pool.konst(*v);
            overrides.insert(n.clone(), id);
        }
        e.envs.push(Env {
            key: Vec::new(),
            scope: 0,
            parent: None,
            caller: None,
            prefix: String::new(),
            ports: HashMap::default(),
            port_tags: HashMap::default(),
            overrides,
            memo: HashMap::default(),
            busy: HashSet::default(),
            dialect: lib.scopes.first().map_or(Dialect::LtSpice, |s| s.dialect),
            sx: None,
            sx_models: HashMap::default(),
            sx_params: HashMap::default(),
        });
        e
    }

    fn report(&mut self, e: LErr, loc: Option<SrcLoc>) {
        self.diags.push(e.sev, e.key, loc, e.msg);
    }

    /// A `.model` on a resistor or capacitor as LTspice 17.2.4 reads it (probes
    /// tests/decks/front/fe/mn_r_*, mn_c_model3, fe2/elem/rm_*): the value is multiplied by the
    /// model's `R` / `C` (default 1; `RES` or `R` type, `CAP` or `C` with `C=` only). A resistor
    /// model's `TC1`/`TC2` (polynomial) and `TCE` (PSpice exponential, `1.01^(TCE*dT)`) apply
    /// at its `T_ABS` (else the instance or circuit temperature) against its `TNOM` (else the
    /// run's tnom; the model TNOM also serves the instance's own tc/tce, rm_tnom_inst_tc,
    /// rm_tnom_inst_tce), multiplied with the instance's coefficients (rm_model_inst_tc,
    /// rm_tnom_inst_both); `T_ABS` or `TNOM` alone change nothing (`mn_r_tabs`, rm_tnom_only),
    /// `LEVEL` is ignored (rm_level), `RSH` only matters without a value (rm_rsh,
    /// rm_rsh_val_lw; the caller declines that case). Returns (scale, the device parameters
    /// `mtc1 mtc2 mtce tnom` that are given, T_ABS). Anything else declines
    /// (`lt:elem:<R|C|L>:model`; LTspice ignores `TC3`/a `TC` list with a message, rm_model_tc3,
    /// rm_model_tclist, and reads `L n1 n2 model value` as its nonlinear inductor, mn_l_model).
    #[allow(clippy::type_complexity)]
    fn passive_model(
        &self,
        m: ModelId,
        letter: char,
        name: &str,
    ) -> Result<(f64, Vec<Param>, Option<f64>), LErr> {
        let up = letter.to_ascii_uppercase();
        let md = &self.models[m as usize];
        let decl = |what: String| {
            Err(decline(
                format!("lt:elem:{up}:model"),
                format!("{name}: {what}"),
            ))
        };
        let (scale_key, allowed): (&str, &[&str]) = match (letter, md.type_name.as_str()) {
            ('r', "res" | "r") => (
                "r",
                &["r", "tc1", "tc2", "tce", "tnom", "t_abs", "rsh", "level"],
            ),
            // only the C scale is probed for capacitor models
            ('c', "cap" | "c") => ("c", &["c"]),
            _ => {
                return decl(format!(
                    "model {} of type {} on {up} is not supported",
                    md.name, md.type_name
                ));
            }
        };
        for p in &md.params {
            if !allowed.contains(&p.key.as_str()) || !matches!(p.value, Value::Num(_)) {
                return decl(format!(
                    "model parameter {} of {} is not supported",
                    p.key, md.name
                ));
            }
        }
        let scale = self.model_num(m, scale_key).unwrap_or(1.0);
        let mut extra = Vec::new();
        for (mk, dk) in [
            ("tc1", "mtc1"),
            ("tc2", "mtc2"),
            ("tce", "mtce"),
            ("tnom", "tnom"),
        ] {
            if let Some(v) = self.model_num(m, mk) {
                extra.push(Param {
                    key: dk.into(),
                    value: Value::Num(v),
                });
            }
        }
        Ok((scale, extra, self.model_num(m, "t_abs")))
    }

    /// An unresolved subcircuit or model: an error, or only a Note when the deck loaded an
    /// encrypted binary model file (already declined with `lt:enc:binary`), whose definitions
    /// are unknown, so the coverage report shows the one real cause.
    fn unresolved(&self, key: impl Into<String>, msg: String) -> LErr {
        if self.lib.encrypted_files.is_empty() {
            return match &self.lib.ps_nom {
                Some(n) => err(
                    key,
                    format!("{msg} (perhaps a part of PSpice's {n}, which is not there)"),
                ),
                None => err(key, msg),
            };
        }
        LErr {
            sev: Severity::Note,
            key: key.into(),
            msg: format!("{msg} (possibly defined in an encrypted model file)"),
        }
    }

    // ------------------------------------------------------------------ parameters

    /// Look up a parameter lexically from `env`.
    pub fn param(&mut self, env: usize, name: &str) -> Result<Option<ExprId>, LErr> {
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(v) = self.param_here(e, name)? {
                if e != env
                    && let Some(vars) = &self.envs[e].sx
                    && vars.contains_key(name)
                {
                    return Err(decline(
                        "sx:pp:var-scope",
                        format!(
                            "{name} is a .VAR outside this subcircuit, which does not see it: pass it on the X line, `vars: {name}={{{name}}}`"
                        ),
                    ));
                }
                if e != env && self.ps_env(env) {
                    self.caller_differs(env, name, v);
                }
                return Ok(Some(v));
            }
            cur = self.envs[e].parent;
        }
        Ok(None)
    }

    /// The parameter `name` of the scope `e` itself.
    fn param_here(&mut self, e: usize, name: &str) -> Result<Option<ExprId>, LErr> {
        if let Some(&v) = self.envs[e].overrides.get(name) {
            return Ok(Some(v));
        }
        if let Some(&v) = self.envs[e].memo.get(name) {
            return Ok(Some(v));
        }
        let lib = self.lib;
        let scope = &lib.scopes[self.envs[e].scope];
        let block = self.envs[e].sx_params.get(name).cloned();
        let def = scope
            .defaults
            .iter()
            .rev()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .or_else(|| scope.params.get(name).map(|p| p.text.as_str()))
            .or(block.as_deref());
        let Some(text) = def else {
            return Ok(None);
        };
        let closed = close_parens(text);
        let text = closed.as_deref().unwrap_or(text);
        if !self.envs[e].busy.insert(name.to_string()) {
            // `DM={DM}` in a PSpice file: the DM outside (P7)
            let itself = || {
                text.split(|c: char| !c.is_alphanumeric() && c != '_')
                    .any(|w| w.eq_ignore_ascii_case(name))
            };
            if self.ps_env(e)
                && itself()
                && let Some(v) = self.param_outside(e, name)?
            {
                return Ok(Some(v));
            }
            return Err(err(
                "lt:param:cycle",
                format!("parameter {name} depends on itself"),
            ));
        }
        // a parameter has one value: `ANALYSIS` is not known in it
        let analysis = self.analysis.take();
        let in_iff = std::mem::take(&mut self.in_iff);
        let r = match self.vary_param(name, text, e) {
            Ok(Some(t)) => self.eval_text(&t, e, PARAM),
            Ok(None) => self.eval_text(text, e, PARAM),
            Err(x) => Err(x),
        };
        self.analysis = analysis;
        self.in_iff = in_iff;
        self.envs[e].busy.remove(name);
        let v = r.map_err(|mut x| {
            x.msg = format!("in parameter {name}: {}", x.msg);
            x
        })?;
        self.envs[e].memo.insert(name.to_string(), v);
        Ok(Some(v))
    }

    /// The body of `env` follows PSpice ([`Self::rule_dialect`]).
    fn ps_env(&self, env: usize) -> bool {
        let lib = self.lib;
        self.rule_dialect(lib.scopes[self.envs[env].scope].loc) == Dialect::PSpice
    }

    /// The syntax tree of an expression of the scope instance `env`: powers in a PSpice file are
    /// [`ast::Syntax::Ps`]'s.
    fn parsed(&mut self, t: &str, env: usize) -> Result<Arc<Ast>, LErr> {
        if (t.contains('^') || t.contains("**")) && self.ps_env(env) {
            return self.cache.get_as(t, ast::Syntax::Ps);
        }
        self.cache.get(t)
    }

    /// The text of an E/G `VALUE=` expression or a Laplace transfer function H(s) with every `^`
    /// read as `**` (power). Everywhere else LTspice reads `^` as XOR (`.param`, `.func` bodies even
    /// when called from a VALUE, B sources, TABLE and LAPLACE inputs, `.meas`); in these two texts it
    /// is power with `**`'s binding: `2*3^2` = 18, `-2^2` = 4, `2^3^2` = 512, `0.4^0.6` = 0.577
    /// (LTspice 17.2.4 probes tests/decks/front/fe2/expr/cp_value, cp_laplace).
    /// A PSpice file's text stays as it is ([`Self::parsed`]).
    fn caret_pow<'t>(&self, t: &'t str, env: usize) -> std::borrow::Cow<'t, str> {
        if t.contains('^') && !self.ps_env(env) {
            t.replace('^', "**").into()
        } else {
            t.into()
        }
    }

    /// A power of a PSpice file: `**` and `PWR` of the size of the base (`(-2)**3` = 8), `PWRS` with its
    /// sign; `0**0` = 0 (P10).
    fn ps_pow(&mut self, op: Op, a: ExprId, b: ExprId, rt: bool) -> ExprId {
        let (x, y) = (self.pool.get_const(a), self.pool.get_const(b));
        let zero = self.pool.konst(0.0);
        if x == Some(0.0) && y == Some(0.0) {
            return zero;
        }
        // an even exponent does not see the sign
        let even = op == Op::Pwr && y.is_some_and(|y| y != 0.0 && y % 2.0 == 0.0);
        let p = (self.pool).op(if even { Op::Pow } else { op }, vec![a, b], rt);
        if x.is_some_and(|x| x != 0.0) || y.is_some_and(|y| y != 0.0) {
            return p;
        }
        let a = self.pool.op(Op::Ne, vec![a, zero], rt);
        let b = self.pool.op(Op::Ne, vec![b, zero], rt);
        let any = self.pool.op(Op::Or, vec![a, b], rt);
        self.pool.op(Op::If, vec![any, p, zero], rt)
    }

    /// The value of `name` in the nearest calling subcircuit that has it.
    fn caller_param(&mut self, env: usize, name: &str) -> Result<Option<ExprId>, LErr> {
        let mut c = self.envs[env].caller;
        // (the deck itself, env 0, is on the lexical chain of every scope)
        while let Some(e) = c.filter(|e| *e != 0) {
            if let Some(v) = self.param_here(e, name)? {
                return Ok(Some(v));
            }
            c = self.envs[e].caller;
        }
        Ok(None)
    }

    /// The value that `name` has outside the subcircuit instance `env`: that of the deck, else
    /// that of a calling subcircuit (P7).
    fn param_outside(&mut self, env: usize, name: &str) -> Result<Option<ExprId>, LErr> {
        if let Some(p) = self.envs[env].parent
            && let Some(v) = self.param(p, name)?
        {
            self.caller_differs(env, name, v);
            return Ok(Some(v));
        }
        let v = self.caller_param(env, name)?;
        if v.is_some() {
            self.caller_only(name);
        }
        Ok(v)
    }

    /// Said once per name that only a calling subcircuit has: PSpice does not look there.
    fn caller_only(&mut self, name: &str) {
        self.diags.push(
            Severity::Warning,
            "ps:param:caller-scope",
            None,
            format!(
                "{name} is not given in the subcircuit that uses it nor by a .PARAM of the deck: the \
                 value of the calling subcircuit is used; pass it on the X line to be sure"
            ),
        );
    }

    /// `v`, the value of `name` found outside the instance `env`, is used although a calling
    /// subcircuit gives another one: said once per name and values.
    fn caller_differs(&mut self, env: usize, name: &str, v: ExprId) {
        // (an error in the caller's value is reported where that value is used)
        let Ok(Some(c)) = self.caller_param(env, name) else {
            return;
        };
        if let (Some(a), Some(b)) = (self.pool.get_const(v), self.pool.get_const(c))
            && a != b
        {
            self.diags.push(
                Severity::Warning,
                "ps:param:caller-or-global",
                None,
                format!(
                    "{name}: the value {a} of the .PARAM outside is used; a calling subcircuit has \
                     {b}, which may be meant"
                ),
            );
        }
    }

    /// Lower an expression text (with optional braces/quotes) or number in `env`.
    pub fn eval_text(&mut self, text: &str, env: usize, cx: Cx) -> Result<ExprId, LErr> {
        let t = unbrace(text);
        if let Some(v) = si_value(t) {
            // a B-source literal is read with the netlist parser (`crate::num`)
            let v = if cx.runtime {
                lt_value(t).unwrap_or(v)
            } else {
                v
            };
            return Ok(self.pool.konst(v));
        }
        if t.is_empty() {
            return Err(err("syntax:expr", "empty value"));
        }
        let a = self.parsed(t, env)?;
        self.lower(&a, env, cx, None)
    }

    /// A constant in the global scope (for `.step`/`.temp` values).
    pub fn eval_num_pub(&mut self, text: &str) -> Result<f64, LErr> {
        self.eval_num(text, 0)
    }

    /// A source DC value or waveform argument as LTspice hands it to the device:
    /// [`Self::eval_value`]'s rule (probe parity/sub_dev: `PULSE({1/3} ...)`).
    fn eval_inst_num(&mut self, text: &str, env: usize) -> Result<f64, LErr> {
        if let Some(n) = lt_value(text.trim()) {
            return Ok(n);
        }
        Ok(round15(self.eval_num(text, env)?, true))
    }

    /// A waveform argument: [`Self::eval_inst_num`], but in a deck with `.hb` (not in LTspice) a computed
    /// one is not rounded to 15 digits. The tones of the card are not either, and a source has
    /// to be on the line that the same expression makes there.
    fn eval_wave_num(&mut self, text: &str, env: usize) -> Result<f64, LErr> {
        if has_hb(self.lib) && lt_value(text.trim()).is_none() {
            return self.eval_num(text, env);
        }
        self.eval_inst_num(text, env)
    }

    /// The levels of a `.dc` card in card order (the innermost first): `[lin|oct|dec]`
    /// (`src` | `temp` | `param X`) (`start stop step` | `list v1 v2 ...`); a `param` level
    /// only as the first one (LTspice 17.2.4 stops with "Syntax error in .DC command" else,
    /// probe `devprobe/rs4_dpnest`; `step` module docs).
    pub(crate) fn dc_card(&mut self, toks: &[String]) -> Result<Vec<DcLevel>, LErr> {
        let kind_of = |t: &str| match t.to_ascii_lowercase().as_str() {
            "lin" => Some(DcKind::Lin),
            "oct" => Some(DcKind::Oct),
            "dec" => Some(DcKind::Dec),
            _ => None,
        };
        // an incomplete sweep group (`src start stop` without its step, a stray type word):
        // declined, never dropped silently (LTspice's handling is not probed)
        let incomplete = |from: usize| {
            decline(
                "lt:dc:incomplete-sweep",
                format!(
                    ".dc: incomplete sweep `{}` (needs src start stop step, or src list values)",
                    toks[from.min(toks.len())..].join(" ")
                ),
            )
        };
        // a list value: a number or a braced expression (a source name starts with a letter)
        let is_value = |t: &str| {
            t.starts_with(|ch: char| ch.is_ascii_digit() || matches!(ch, '.' | '+' | '-' | '{'))
        };
        let mut levels: Vec<DcLevel> = Vec::new();
        let mut i = 0;
        while i < toks.len() {
            let from = i;
            let mut kind = DcKind::Plain;
            if let Some(k) = kind_of(&toks[i]) {
                kind = k;
                i += 1;
            }
            let word = toks.get(i).ok_or_else(|| incomplete(from))?.to_lowercase();
            i += 1;
            if word == "list" {
                // `.dc list V1 ...` (probe `ac/dc_list2`)
                return Err(decline(
                    "lt:dc:syntax",
                    ".dc: `list` before the source stops LTspice 17.2.4 (\"Syntax error in .DC \
                     command\")",
                ));
            }
            let param = word == "param";
            let source = if param {
                if !levels.is_empty() {
                    return Err(decline(
                        "lt:dc:param-outer",
                        ".dc: a param sweep after the first level stops LTspice 17.2.4 \
                         (\"Syntax error in .DC command\")",
                    ));
                }
                i += 1;
                toks.get(i - 1)
                    .ok_or_else(|| incomplete(from))?
                    .to_lowercase()
            } else {
                word
            };
            if toks.get(i).is_some_and(|t| t.eq_ignore_ascii_case("list")) {
                if kind != DcKind::Plain {
                    // not probed
                    return Err(decline(
                        "lt:dc:sweep-type",
                        format!(".dc: a sweep type word before a list level (`{source}`)"),
                    ));
                }
                i += 1;
                let mut list = Vec::new();
                while let Some(t) = toks.get(i).filter(|t| is_value(t)) {
                    list.push(self.sweep_num(t)?);
                    i += 1;
                }
                let (Some(&start), Some(&stop)) = (list.first(), list.last()) else {
                    return Err(incomplete(from));
                };
                levels.push(DcLevel {
                    sweep: DcSweep {
                        source,
                        start,
                        stop,
                        step: 0.0,
                        kind: DcKind::List,
                        list,
                    },
                    param,
                });
                continue;
            }
            if i + 2 >= toks.len() {
                return Err(incomplete(from));
            }
            levels.push(DcLevel {
                sweep: DcSweep {
                    source,
                    start: self.sweep_num(&toks[i])?,
                    stop: self.sweep_num(&toks[i + 1])?,
                    step: self.sweep_num(&toks[i + 2])?,
                    kind,
                    list: Vec::new(),
                },
                param,
            });
            i += 3;
        }
        if levels.is_empty() {
            return Err(err("syntax:dc", "unparsable .dc"));
        }
        Ok(levels)
    }

    /// `.hb f1 [f2 ...] [order=n[,n..]] [maxorder=n] [oversample=n[,n..]] [wave[=time]] [save]
    /// [start=file] [osc=V(a[,b])]`.
    fn hb_card(&mut self, c: &mut Circuit, toks: &[String], from: u32) -> Result<Analysis, LErr> {
        let bad = |t: String| err("syntax:hb", format!("unparsable .hb: {t}"));
        let (mut tones, mut order, mut over) = (Vec::new(), Vec::new(), Vec::new());
        let (mut maxorder, mut wave, mut osc) = (None, None, None);
        for t in hb_words(&toks.join(" ")) {
            if t.eq_ignore_ascii_case("wave") {
                wave = Some(0.0);
                continue;
            }
            if t.eq_ignore_ascii_case("save") {
                self.diags.feature("fs:dot:hb:save");
                c.hb_save = true;
                continue;
            }
            if let Some(name) = crate::library::start_of(&t) {
                self.diags.feature("fs:dot:hb:start");
                let file = self
                    .lib
                    .hb_starts
                    .iter()
                    .find(|s| s.0 == from && s.1 == name);
                c.hb_start = match file.map(|s| &s.2) {
                    Some(Ok(f)) => Some(f.clone()),
                    Some(Err(e)) => {
                        return Err(err("fs:hb:start", format!(".hb start={name}: {e}")));
                    }
                    None => return Err(bad(t)),
                };
                continue;
            }
            let Some((key, val)) = t.split_once('=').filter(|_| !t.starts_with('{')) else {
                let first = order.is_empty() && over.is_empty() && maxorder.is_none();
                if !(first && wave.is_none() && !c.hb_save && c.hb_start.is_none()) {
                    return Err(bad(format!("{t} after the options")));
                }
                tones.push(self.sweep_num(&t)?);
                continue;
            };
            if key.eq_ignore_ascii_case("osc") {
                self.diags.feature("fs:dot:hb:osc");
                osc = Some(val.to_lowercase());
                continue;
            }
            if key.eq_ignore_ascii_case("wave") {
                let x = self.sweep_num(val)?;
                if !(x > 0.0 && x.is_finite()) {
                    return Err(bad(format!("{t} is not a time above 0")));
                }
                wave = Some(x);
                continue;
            }
            let mut list = Vec::new();
            for v in split_top(val, ',') {
                let x = self.sweep_num(&v)?;
                if !(x.fract() == 0.0 && (0.0..=1e6).contains(&x)) {
                    return Err(bad(format!("{key}={v} is not a count")));
                }
                list.push(x as u32);
            }
            match key.to_ascii_lowercase().as_str() {
                "order" => order = list,
                "oversample" => over = list,
                "maxorder" if list.len() == 1 => maxorder = Some(list[0]),
                _ => {
                    return Err(bad(format!(
                        "{t}: known are order, maxorder, oversample, wave, save, start, osc"
                    )));
                }
            }
        }
        if tones.is_empty() {
            return Err(bad("no frequency".into()));
        }
        Ok(Analysis::Hb {
            tones,
            order,
            maxorder,
            oversample: over,
            wave,
            osc,
        })
    }

    fn sweep_num(&mut self, t: &str) -> Result<f64, LErr> {
        let s = t.trim();
        let (neg, body) = match s.as_bytes().first() {
            Some(b'-') => (true, &s[1..]),
            Some(b'+') => (false, &s[1..]),
            _ => (false, s),
        };
        match crate::num::lt_value(body) {
            Some(v) if neg => Ok(-v),
            Some(v) => Ok(v),
            None => self.eval_num(t, 0),
        }
    }

    fn eval_num(&mut self, text: &str, env: usize) -> Result<f64, LErr> {
        let id = self.eval_text(text, env, PARAM)?;
        self.pool
            .get_const(id)
            .ok_or_else(|| err("lt:value:not-constant", format!("{text} is not a constant")))
    }

    fn to_value(&self, id: ExprId) -> Value {
        match self.pool.get_const(id) {
            Some(v) => Value::Num(v),
            None => Value::Expr(id),
        }
    }

    /// Instance value: a plain literal is read with LTspice's netlist parser, a computed value is
    /// handed on as 15-digit text (`crate::num`, probes parity/num_v, sub_chain, sub_where).
    fn eval_value(&mut self, text: &str, env: usize) -> Result<Value, LErr> {
        self.eval_value_mode(text, env, true)
    }

    fn eval_value_mode(&mut self, text: &str, env: usize, round: bool) -> Result<Value, LErr> {
        if let Some(v) = number_before_dot(text) {
            // `3..01k` is 3, `1.2.3` is 1.2, `2.5.k` is 2.5 (probes fe2/expr/nm_*)
            self.diags.push(
                Severity::Notice,
                "lt:value:trailing-dot",
                self.cur_loc,
                format!("value {text} read as {v} (LTspice ignores the text from the second '.')"),
            );
            return Ok(Value::Num(v));
        }
        let parts = split_top(unbrace_list(text), ',');
        if parts.len() > 1 {
            let mut l = Vec::new();
            for p in parts {
                let id = self.eval_text(&p, env, PARAM)?;
                l.push(self.inst_value(&p, id, round));
            }
            return Ok(Value::List(l));
        }
        let id = self.eval_text(text, env, PARAM)?;
        Ok(self.inst_value(text, id, round))
    }

    fn inst_value(&self, text: &str, id: ExprId, round: bool) -> Value {
        match (self.pool.get_const(id), round) {
            (Some(v), true) => Value::Num(match lt_value(text.trim()) {
                Some(n) => n,
                None => round15(v, true),
            }),
            _ => self.to_value(id),
        }
    }

    /// Model-card value: number/expression, or a string for bare words that are not
    /// parameters (`mfg=...`, `type=...`).
    fn eval_value_or_str(&mut self, text: &str, env: usize) -> Result<Value, LErr> {
        let t = text.trim();
        let bare = !t.is_empty()
            && t.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'))
            && t.starts_with(|c: char| c.is_ascii_alphabetic());
        if bare && si_value(t).is_none() {
            let low = t.to_ascii_lowercase();
            if !low.contains(['-', '/']) {
                if let Some(id) = self.param(env, &low)? {
                    return Ok(self.to_value(id));
                }
            }
            return Ok(Value::Str(t.to_string()));
        }
        if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
            return Ok(Value::Str(t[1..t.len() - 1].to_string()));
        }
        // model parameters: not probed for the 15-digit hand-over, kept exact
        self.eval_value_mode(text, env, false)
    }

    // ------------------------------------------------------------------ lowering

    fn node_ref(&mut self, env: usize, raw: &str, loc: Option<SrcLoc>) -> ExprId {
        let loc = loc.or(self.cur_loc);
        let name = self.node_name(env, &lt_hier_node(raw));
        if name == "0" {
            return self.pool.konst(0.0);
        }
        let id = self.node_id(&name, false);
        if let Some(l) = loc {
            self.node_ref_loc.entry(id).or_insert(l);
        }
        self.pool.leaf(Leaf::V(id))
    }

    /// The condition `c` of an `if`/ternary in run-time context that reads a device terminal
    /// current (`Id(M1)`, `Ic(Q1)`, ... expression items):
    /// `hold(c > 0.5)` (the comparison only when `c` is not one already), so the
    /// branch is chosen from the previous accepted point's values and held for the step. Other
    /// conditions are returned unchanged.
    fn hold_terminal_condition(&mut self, c: ExprId, rt: bool) -> ExprId {
        if !rt || !self.reads_terminal_current(c) {
            return c;
        }
        let truth = matches!(
            self.pool.pool.get(c),
            ExprNode::Op(Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge, _)
        );
        let c = if truth {
            c
        } else {
            let half = self.pool.konst(0.5);
            self.pool.op(Op::Gt, vec![c, half], rt)
        };
        self.pool.op(Op::Hold, vec![c], rt)
    }

    /// Does `e` read a device terminal current (a `DeviceCurrent` leaf with a terminal)?
    fn reads_terminal_current(&self, e: ExprId) -> bool {
        let mut seen = HashSet::default();
        let mut stack = vec![e];
        while let Some(id) = stack.pop() {
            if !seen.insert(id) {
                continue;
            }
            match self.pool.pool.get(id) {
                ExprNode::Leaf(Leaf::DeviceCurrent(ci)) => {
                    if self
                        .currents
                        .get(*ci as usize)
                        .is_some_and(|c| c.1.is_some())
                    {
                        return true;
                    }
                }
                ExprNode::Op(_, args) => stack.extend(args.iter().copied()),
                _ => {}
            }
        }
        false
    }

    fn current_ref(&mut self, env: usize, raw: &str, loc: SrcLoc, term: Option<char>) -> ExprId {
        let loc = if loc.line == 0 {
            self.cur_loc.unwrap_or(loc)
        } else {
            loc
        };
        let name = format!(
            "{}{}",
            self.envs[env].prefix,
            lt_hier_node(raw).to_lowercase()
        );
        let next = self.currents.len() as u32;
        let id = *self.current_ix.entry((name.clone(), term)).or_insert(next);
        if id == next {
            self.currents.push((name, term, loc));
        }
        self.pool.leaf(Leaf::DeviceCurrent(id))
    }

    fn lower(
        &mut self,
        a: &Ast,
        env: usize,
        cx: Cx,
        args: Option<&HashMap<String, ExprId>>,
    ) -> Result<ExprId, LErr> {
        fs_spec::stack::check(0);
        let rt = cx.runtime;
        Ok(match a {
            Ast::Num(v) => self.pool.konst(*v),
            Ast::Lit { param, netlist } => self.pool.konst(if rt { *netlist } else { *param }),
            Ast::Syn(k, inner) => {
                if self.envs[env].dialect == Dialect::Ngspice {
                    self.ng_syntax(*k)?;
                } else if self.envs[env].dialect != Dialect::Simetrix {
                    self.syntax(*k, rt || (cx.laplace && *k == Syn::Ne))?;
                }
                self.lower(inner, env, cx, args)?
            }
            Ast::Name(n) => {
                if let Some(&v) = args.and_then(|m| m.get(n)) {
                    return Ok(v);
                }
                if cx.allow_x && n == "x" {
                    return Ok(self.pool.leaf(Leaf::X));
                }
                if let (Some(v), "analysis") = (self.analysis, n.as_str()) {
                    return Ok(self.pool.konst(v));
                }
                if let Some(v) = self.param(env, n)? {
                    return if rt {
                        self.param_in_runtime(n, v)
                    } else {
                        Ok(v)
                    };
                }
                // (names with a value of their own in a PSpice file)
                let own = matches!(
                    n.as_str(),
                    "time" | "temp" | "temper" | "freq" | "frequency" | "pi" | "vt" | "gmin"
                );
                if !own
                    && self.ps_env(env)
                    && let Some(v) = self.caller_param(env, n)?
                {
                    self.caller_only(n);
                    return if rt {
                        self.param_in_runtime(n, v)
                    } else {
                        Ok(v)
                    };
                }
                let ps = self.ps_env(env);
                match n.as_str() {
                    "time" if rt => self.pool.leaf(Leaf::Time),
                    "time" => {
                        return Err(err(
                            "lt:expr:time-in-param",
                            "time used in a parameter context",
                        ));
                    }
                    "pi" => self.pool.konst(std::f64::consts::PI),
                    // PSpice's names (P5): kT/q and the option, but no K, Q, E
                    "vt" if ps => {
                        let t = self.temp_leaf(rt, env);
                        let zero = self.pool.konst(273.15);
                        let t = self.pool.op(Op::Add, vec![t, zero], rt);
                        let kq = self.pool.konst(1.3806503e-23 / 1.60217646e-19);
                        self.pool.op(Op::Mul, vec![t, kq], rt)
                    }
                    "gmin" if ps && self.gmin.is_some() => {
                        self.pool.konst(self.gmin.expect("just checked"))
                    }
                    "k" | "q" | "e" if ps => {
                        return Err(err(
                            "lt:expr:unknown-name",
                            format!(
                                "unknown parameter {}: a PSpice file has no constant of that name, write the number",
                                n.to_uppercase()
                            ),
                        ));
                    }
                    "e" => self.pool.konst(std::f64::consts::E),
                    // LTspice uses the CODATA-2000 values (probe numbers.net:
                    // (k-1.38e-23)*1e29 = 650.3, (q-1.602e-19)*1e25 = 176.462)
                    "k" => self.pool.konst(1.3806503e-23),
                    "q" => self.pool.konst(1.60217646e-19),
                    "temp" | "temper" => self.temp_leaf(rt, env),
                    "temperature" if self.envs[env].dialect == Dialect::Simetrix => {
                        self.temp_leaf(rt, env)
                    }
                    "freq" | "frequency" => {
                        return Err(decline(
                            "lt:expr:freq",
                            "freq in a time-domain expression is not supported",
                        ));
                    }
                    _ => {
                        return Err(err(
                            "lt:expr:unknown-name",
                            format!("unknown parameter {n}"),
                        ));
                    }
                }
            }
            Ast::Probe(kind, pargs)
                if !matches!(kind.as_str(), "v" | "i") && self.find_func(env, kind).is_some() =>
            {
                // a `.func` named like a probe word other than v/i (`ib(x)`, `VR(x)`: the
                // PSpice AC words vm/vr/vdb/... are probes only when no user .func has the name):
                // a call
                let mut cargs = Vec::with_capacity(pargs.len());
                for a in pargs {
                    cargs.push((*self.parsed(a, env)?).clone());
                }
                self.lower_call(kind, &cargs, env, cx, args)?
            }
            Ast::Probe(kind, pargs) => {
                if !rt {
                    return Err(err(
                        "lt:expr:probe-in-param",
                        format!("{kind}({}) used in a parameter context", pargs.join(",")),
                    ));
                }
                let loc = None;
                match (kind.as_str(), pargs.len()) {
                    ("v", 1) => self.node_ref(env, &pargs[0], loc),
                    ("v", 2) => {
                        let p = self.node_ref(env, &pargs[0], loc);
                        let m = self.node_ref(env, &pargs[1], loc);
                        self.pool.op(Op::Sub, vec![p, m], true)
                    }
                    ("i", 1) => self.current_ref(env, &pargs[0], SrcLoc { file: 0, line: 0 }, None),
                    (t, 1) if ast::TERMINAL_PROBES.contains(&t) => {
                        // device terminal current: the inflow at terminal `t[1]` (probes
                        // fe2/expr/dc_*); resolved in `finish`
                        let letter = t.chars().nth(1).expect("two letters");
                        self.diags.feature(format!("lt:expr:terminal-current:{t}"));
                        self.current_ref(env, &pargs[0], SrcLoc { file: 0, line: 0 }, Some(letter))
                    }
                    _ => {
                        return Err(decline(
                            format!("lt:expr:probe:{kind}"),
                            format!("probe {kind}({}) is not supported", pargs.join(",")),
                        ));
                    }
                }
            }
            Ast::Un(op, x) => {
                let v = self.lower(x, env, cx, args)?;
                match op {
                    '-' => self.pool.op(Op::Neg, vec![v], rt),
                    '+' => v,
                    _ if self.envs[env].dialect == Dialect::Ngspice => {
                        // ngspice truth is `x != 0` (oracle: !0.4 = 0)
                        let z = self.pool.konst(0.0);
                        self.pool.op(Op::Eq, vec![v, z], rt)
                    }
                    _ => self.pool.op(Op::Not, vec![v], rt),
                }
            }
            Ast::Bin(op, l, r) => {
                let ng = self.envs[env].dialect == Dialect::Ngspice;
                if *op == BinOp::Xor && self.envs[env].dialect == Dialect::Simetrix {
                    // the power there, but LTspice's exclusive or in how it is read here
                    return Err(decline(
                        "sx:expr:caret",
                        "`^` in a simulator expression of a SIMetrix file is not supported: write `**`",
                    ));
                }
                let mut a = self.lower(l, env, cx, args)?;
                let mut b = self.lower(r, env, cx, args)?;
                if ng && matches!(op, BinOp::And | BinOp::Or | BinOp::Xor) {
                    // ngspice truth is `x != 0` (oracle: 0.4 && 1 = 1, 0.3 || 0 = 1); the 0/1
                    // operands then read the same under the `> 0.5` ops
                    a = self.ng_truth(a, rt);
                    b = self.ng_truth(b, rt);
                }
                if ng && *op == BinOp::Pow && !rt {
                    // ngspice numparam (`.param`, `{}` values): `x^y` = `x**y` = |x|**y
                    // (oracle: (-2)^3 = 8, (-8)^(1/3) = 2; B sources: -8 and 0)
                    let ab = self.pool.op(Op::Abs, vec![a], rt);
                    return Ok(self.pool.op(Op::Pow, vec![ab, b], rt));
                }
                if *op == BinOp::Pow && self.ps_env(env) {
                    return Ok(self.ps_pow(Op::Pwr, a, b, rt));
                }
                let o = match op {
                    BinOp::Or => Op::Or,
                    BinOp::Xor => Op::Xor,
                    BinOp::And => Op::And,
                    BinOp::Eq => Op::Eq,
                    BinOp::Ne => Op::Ne,
                    BinOp::Lt => Op::Lt,
                    BinOp::Gt => Op::Gt,
                    BinOp::Le => Op::Le,
                    BinOp::Ge => Op::Ge,
                    BinOp::Add => Op::Add,
                    BinOp::Sub => Op::Sub,
                    BinOp::Mul => Op::Mul,
                    BinOp::Div => Op::Div,
                    BinOp::Pow => Op::Pow,
                };
                if o == Op::Pow && !rt {
                    if let (Some(x), Some(y)) = (self.pool.get_const(a), self.pool.get_const(b)) {
                        if fs_spec::exprop::pow_domain(x, y) {
                            // LTspice: "WARNING: Can't resolve .param", fatal where it is used
                            return Err(err(
                                "lt:param:pow-domain",
                                format!(
                                    "({x})**({y}): negative base with a non-integer exponent cannot be resolved in a parameter (LTspice leaves it undefined)"
                                ),
                            ));
                        }
                    }
                }
                self.pool.op(o, vec![a, b], rt)
            }
            Ast::Tern(c, x, y) if self.envs[env].dialect == Dialect::Ngspice => {
                // ngspice: `c ? x : y` in both contexts, truth `c != 0` (oracle: 0.4 ? 2 : 3 = 2)
                let c = self.lower(c, env, cx, args)?;
                let c = self.ng_truth(c, rt);
                let x = self.lower(x, env, cx, args)?;
                let y = self.lower(y, env, cx, args)?;
                self.pool.op(Op::If, vec![c, x, y], rt)
            }
            Ast::Tern(c, x, y) => {
                if !rt {
                    return Err(err(
                        "lt:syntax:ternary",
                        "?: in a parameter expression: LTspice cannot resolve it (use if())",
                    ));
                }
                self.diags.feature("lt:syntax:ternary");
                let c = self.lower(c, env, cx, args)?;
                let c = self.hold_terminal_condition(c, rt);
                let x = self.lower(x, env, cx, args)?;
                let y = self.lower(y, env, cx, args)?;
                self.pool.op(Op::If, vec![c, x, y], rt)
            }
            Ast::Call(name, cargs) => self.lower_call(name, cargs, env, cx, args)?,
            Ast::Assert { stop, .. } => {
                let word = assert_word(*stop);
                return Err(decline(
                    "ps:expr:assert-value",
                    format!(
                        "the value of an {word}(condition, \"message\") assertion is not known; \
                         it is supported only as the whole value of a parameter that nothing reads"
                    ),
                ));
            }
        })
    }

    /// `x != 0` as 0/1: ngspice's truth, readable by the `> 0.5` logic ops.
    fn ng_truth(&mut self, x: ExprId, rt: bool) -> ExprId {
        let z = self.pool.konst(0.0);
        self.pool.op(Op::Ne, vec![x, z], rt)
    }

    /// The LTspice-specific spellings in an ngspice deck: `&&`, `||` and `!=` are ngspice's own
    /// operators in both contexts (oracle probes ng_expr*); a single `=` as a comparison is
    /// not probed (declined).
    fn ng_syntax(&mut self, k: Syn) -> Result<(), LErr> {
        match k {
            Syn::AndAnd | Syn::OrOr | Syn::Ne | Syn::NameNe => Ok(()),
            Syn::Eq1 => Err(decline(
                "ng:syntax:eq1",
                "`=` as a comparison in an ngspice expression is not supported (use ==)",
            )),
        }
    }

    /// Context-dependent spellings (probes `tests/decks/front/parity/syn_*`, `syn2_*`).
    fn syntax(&mut self, k: Syn, rt: bool) -> Result<(), LErr> {
        if self.analysis.is_some() || self.in_iff {
            return Ok(()); // SIMetrix's own operators
        }
        let key = format!("lt:syntax:{}", k.key());
        let msg = match (k, rt) {
            (Syn::AndAnd | Syn::OrOr, true) => {
                "LTspice rejects && and || in B sources (Grammatical Error); use & and |"
            }
            (Syn::AndAnd | Syn::OrOr, false) => {
                "LTspice cannot resolve && or || in a parameter; use & and |"
            }
            (Syn::NameNe | Syn::Eq1, true) => {
                "LTspice rejects this in B sources (Unexpected equal sign): use == for equality and a space between a name and !="
            }
            (Syn::Ne | Syn::NameNe, false) => {
                "LTspice rejects != in a parameter (Missing expression); use <>"
            }
            (Syn::Ne, true) | (Syn::Eq1, false) => {
                self.diags.feature(key);
                return Ok(());
            }
        };
        Err(err(key, msg))
    }

    /// A `.param` value read by a B source: LTspice substitutes it as 15-digit text read back
    /// with the netlist parser; +-inf becomes +-1e308 (Singular deck expression), NaN is fatal
    /// (probes parity/sub_b, ctx_*_bp, ctx_inf_*).
    fn param_in_runtime(&mut self, name: &str, id: ExprId) -> Result<ExprId, LErr> {
        let Some(v) = self.pool.get_const(id) else {
            return Ok(id);
        };
        if v.is_nan() {
            return Err(err(
                "lt:param:nan",
                format!(
                    "parameter {name} is NaN in a B source; LTspice stops (Unknown symbol: nan)"
                ),
            ));
        }
        if v.is_infinite() {
            self.diags.push(
                Severity::Warning,
                "lt:param:singular",
                self.cur_loc,
                format!("Singular deck expression: {name}={v}, used as 1e308 like LTspice"),
            );
            return Ok(self.pool.konst(LT_1E308.copysign(v)));
        }
        Ok(self.pool.konst(round15(v, true)))
    }

    /// `mc(x, tol)`, `flat(x)`, `gauss(x)` (`fs_spec::random`): one sample per evaluation, in
    /// parameter contexts and element values. LTspice stops on `mc()` in a B source ("mc(): No
    /// such function", probe mc5); `flat`/`gauss` there and any of them in E/F/G/H
    /// expressions are not probed (declined).
    fn random_call(&mut self, name: &str, v: &[ExprId], rt: bool) -> Result<ExprId, LErr> {
        let behavioral = matches!(self.cur_letter, 'b' | 'e' | 'g' | 'f' | 'h');
        if rt && behavioral {
            if self.cur_letter != 'b' {
                return Err(decline(
                    format!("lt:func:{name}:behavioral"),
                    format!("{name}() in a controlled source (not probed)"),
                ));
            }
            return Err(if name == "mc" {
                err(
                    "lt:func:mc:runtime",
                    "mc(): No such function (LTspice: mc() only in parameter expressions)",
                )
            } else {
                decline(
                    format!("lt:func:{name}:runtime"),
                    format!("{name}() in a B source or other runtime expression"),
                )
            });
        }
        let mut a = [0.0; 2];
        for (k, &id) in v.iter().enumerate() {
            match self.pool.get_const(id) {
                Some(x) => a[k] = x,
                None => {
                    return Err(decline(
                        format!("lt:func:{name}:nonconst"),
                        format!("{name}() with a non-constant argument"),
                    ));
                }
            }
        }
        self.diags.feature(format!("lt:func:{name}"));
        let r = &mut self.cache.rng;
        let x = match name {
            "mc" => r.mc(a[0], a[1]),
            "flat" => r.flat(a[0]),
            _ => r.gauss(a[0]),
        };
        Ok(self.pool.konst(x))
    }

    /// The value of `.softstart` (the first card counts; a bare card is 0; LTspice reads a
    /// literal number only: "Numerical value expected here"), 1 without the card.
    fn softstart_scale(&self) -> Result<f64, LErr> {
        let Some(d) = (self.lib.directives.iter()).find(|d| d.word == "softstart") else {
            return Ok(1.0);
        };
        let t = d.rest.trim();
        if t.is_empty() {
            return Ok(0.0);
        }
        si_value(t).ok_or_else(|| {
            err(
                "syntax:softstart",
                format!(".softstart {t}: a number is expected (as LTspice)"),
            )
        })
    }

    /// `rand(x)`, `random(x)`, `white(x)` of a B source: one number `u(n)` per integer `n`,
    /// 0.5 below `x = 1`. `rand` holds `u(floor x)`; `random` goes from `u(n)` to `u(n + 1)` by
    /// `3 t^2 - 2 t^3` between the fractions 1/8 and 7/8 of the interval; `white` does so over
    /// the whole interval, minus 0.5 (LTspice 17.2.4 probes; test e2e_ltcards random_numbers). LTspice's own numbers are not
    /// known, so `u` is `fs_ir::rnd` (built here from the same exact steps), with a notice.
    fn random_stream(&mut self, name: &str, x: ExprId) -> ExprId {
        use fs_ir::rnd;
        self.diags.push(
            Severity::Notice,
            format!("lt:func:{name}"),
            self.cur_loc,
            format!(
                "{name}(): the random numbers are fastspice's own (uniform, repeatable), not \
                 LTspice's; compare averages and spectra, not single values"
            ),
        );
        let k = |s: &mut Self, v: f64| s.pool.konst(v);
        let op = |s: &mut Self, o: Op, a: ExprId, b: ExprId| s.pool.op(o, vec![a, b], true);
        let unit = |s: &mut Self, n: ExprId| {
            let (m, one) = (k(s, rnd::M), k(s, 1.0));
            let wrap = |s: &mut Self, v: ExprId| {
                let q = op(s, Op::Div, v, m);
                let q = s.pool.op(Op::Floor, vec![q], true);
                let q = op(s, Op::Mul, m, q);
                op(s, Op::Sub, v, q)
            };
            let mut y = wrap(s, n);
            for (a, c) in rnd::ROUNDS {
                let (a, c) = (k(s, a), k(s, c));
                let t = op(s, Op::Add, y, a);
                let t = op(s, Op::Mul, t, y);
                let t = op(s, Op::Add, t, c);
                y = wrap(s, t);
            }
            let y = op(s, Op::Add, y, one);
            let m1 = k(s, rnd::M + 1.0);
            let y = op(s, Op::Div, y, m1);
            let (on, start) = (op(s, Op::Ge, n, one), k(s, rnd::START));
            s.pool.op(Op::If, vec![on, y, start], true)
        };
        let n = self.pool.op(Op::Floor, vec![x], true);
        let u0 = unit(self, n);
        if name == "rand" {
            return u0;
        }
        let one = k(self, 1.0);
        let n1 = op(self, Op::Add, n, one);
        let u1 = unit(self, n1);
        let mut t = op(self, Op::Sub, x, n);
        if name == "random" {
            let (lo, w, zero) = (k(self, 0.125), k(self, 0.75), k(self, 0.0));
            t = op(self, Op::Sub, t, lo);
            t = op(self, Op::Div, t, w);
            t = op(self, Op::Max, t, zero);
            t = op(self, Op::Min, t, one);
        }
        let (two, three) = (k(self, 2.0), k(self, 3.0));
        let p = op(self, Op::Mul, two, t);
        let p = op(self, Op::Sub, three, p);
        let tt = op(self, Op::Mul, t, t);
        let p = op(self, Op::Mul, tt, p);
        let d = op(self, Op::Sub, u1, u0);
        let d = op(self, Op::Mul, d, p);
        let r = op(self, Op::Add, u0, d);
        if name == "white" {
            let half = k(self, 0.5);
            return op(self, Op::Sub, r, half);
        }
        r
    }

    fn find_func(&self, env: usize, name: &str) -> Option<(usize, &'a crate::library::FuncDef)> {
        let lib = self.lib;
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(f) = lib.scopes[self.envs[e].scope].funcs.get(name) {
                return Some((e, f));
            }
            cur = self.envs[e].parent;
        }
        None
    }

    fn lower_call(
        &mut self,
        name: &str,
        cargs: &[Ast],
        env: usize,
        cx: Cx,
        args: Option<&HashMap<String, ExprId>>,
    ) -> Result<ExprId, LErr> {
        let rt = cx.runtime;
        // `IFF(c, x, y)` is `IF` in files for SIMetrix, also in those without a mark of it; LTspice has no
        // such function. `&&` and `||` stand in its arguments
        let iff = name == "iff" && self.find_func(env, name).is_none();
        let outer = self.in_iff;
        self.in_iff |= iff;
        let v = cargs.iter().map(|c| self.lower(c, env, cx, args));
        let v: Result<Vec<_>, _> = v.collect();
        self.in_iff = outer;
        let mut v = v?;
        let arity = |n: usize| -> Result<(), LErr> {
            if cargs.len() == n {
                Ok(())
            } else {
                Err(err(
                    "lt:expr:arity",
                    format!("{name}() expects {n} arguments, got {}", cargs.len()),
                ))
            }
        };
        if fs_spec::random::is_random_fn(name) {
            arity(if name == "mc" { 2 } else { 1 })?;
            return self.random_call(name, &v, rt);
        }
        if name == "if" || iff {
            arity(3)?;
            self.diags.feature("lt:func:if");
            v[0] = self.hold_terminal_condition(v[0], rt);
            return Ok(self.pool.op(Op::If, v, rt));
        }
        if let Some((fenv, f)) = self.find_func(env, name) {
            if f.args.len() != v.len() {
                return Err(err(
                    "lt:expr:arity",
                    format!(
                        ".func {name} expects {} arguments, got {}",
                        f.args.len(),
                        v.len()
                    ),
                ));
            }
            if self.func_depth > 64 {
                return Err(err(
                    "lt:func:recursive",
                    format!(".func {name} is recursive"),
                ));
            }
            self.diags.feature("lt:dot:func:call");
            let bind: HashMap<String, ExprId> = f.args.iter().cloned().zip(v).collect();
            let body = self.parsed(&f.body, fenv)?;
            self.func_depth += 1;
            let r = self.lower(&body, fenv, cx, Some(&bind));
            self.func_depth -= 1;
            return r;
        }
        if name == "softstart" {
            // parameters only (LTspice probes fe2/expr/ss_grid, ss_grid2, ss_params, ss_cap):
            // softstart(a, b) = a > s ? a : min(b, s), constant in a transient, with s = 1 or the
            // value of `.softstart s` (probes ltcards/ss_*); in a B source LTspice stops
            // ("softstart(): No such function", ss_tran)
            if rt {
                let place = match self.cur_letter {
                    'b' => {
                        return Err(err(
                            "lt:func:softstart:runtime",
                            "softstart() in a B source: LTspice stops (No such function)",
                        ));
                    }
                    'r' => "the value of a resistor",
                    'c' => "the value of a capacitor",
                    'l' => "the value of an inductor",
                    'e' | 'f' | 'g' | 'h' => "a controlled source",
                    _ => "an expression that is evaluated during the run",
                };
                return Err(err(
                    "lt:func:softstart:runtime",
                    format!(
                        "softstart() in {place}: it works only in .param and in the value of a V \
                         or I source (set a .param with it and use that one here)"
                    ),
                ));
            }
            arity(2)?;
            self.diags.feature("lt:func:softstart");
            let s = self.softstart_scale()?;
            let s = self.pool.konst(s);
            let gt = self.pool.op(Op::Gt, vec![v[0], s], false);
            let mn = self.pool.op(Op::Min, vec![v[1], s], false);
            return Ok(self.pool.op(Op::If, vec![gt, v[0], mn], false));
        }
        if name == "smallsig" && rt {
            // 1 in a small-signal analysis (its operating point included), else 0
            // (probes ltcards/sm_*)
            arity(0)?;
            self.diags.feature("lt:func:smallsig");
            let on =
                (self.lib.directives.iter()).any(|d| matches!(d.word.as_str(), "ac" | "noise"));
            return Ok(self.pool.konst(f64::from(u8::from(on))));
        }
        if rt
            && matches!(name, "rand" | "random" | "white")
            && self.envs[env].dialect != Dialect::Ngspice
        {
            arity(1)?;
            return Ok(self.random_stream(name, v[0]));
        }
        // ngspice B sources: `pwr(x, y)` keeps the sign of x (oracle: pwr(-2, 2) = -4,
        // pwr(-8, 1/3) = -2; numparam: 4 and 2, LTspice's pwr)
        // `cur=`, `vol=`, `chg=`: the same (IBIS-ISS 1.0, the public text on these cards)
        let signed = self.signed_pwr || self.envs[env].dialect == Dialect::Ngspice;
        let name = if rt && name == "pwr" && signed {
            "pwrs"
        } else {
            name
        };
        let (op, n): (Op, usize) = match name {
            "abs" => (Op::Abs, 1),
            "sqrt" => (Op::Sqrt, 1),
            "exp" => (Op::Exp, 1),
            "ln" | "log" => (Op::Ln, 1),
            "log10" => (Op::Log10, 1),
            "sin" => (Op::Sin, 1),
            "cos" => (Op::Cos, 1),
            "tan" => (Op::Tan, 1),
            "asin" | "arcsin" => (Op::Asin, 1),
            "acos" | "arccos" => (Op::Acos, 1),
            "atan" | "arctan" => (Op::Atan, 1),
            "atan2" => (Op::Atan2, 2),
            "sinh" => (Op::Sinh, 1),
            "cosh" => (Op::Cosh, 1),
            "tanh" => (Op::Tanh, 1),
            "asinh" => (Op::Asinh, 1),
            "acosh" => (Op::Acosh, 1),
            "atanh" => (Op::Atanh, 1),
            "hypot" => (Op::Hypot, 2),
            "min" => (Op::Min, 2),
            "max" => (Op::Max, 2),
            "limit" => (Op::Limit, 3),
            "pwr" => (Op::Pwr, 2),
            "pwrs" => (Op::Pwrs, 2),
            "pow" => (Op::Pow, 2),
            "sgn" => (Op::Sgn, 1),
            "u" => (Op::U, 1),
            "stp" => (Op::Stp, 1),
            "uramp" => (Op::Uramp, 1),
            "int" => (Op::Int, 1),
            "floor" => (Op::Floor, 1),
            "ceil" => (Op::Ceil, 1),
            "round" => (Op::Round, 1),
            "buf" => (Op::Buf, 1),
            "inv" => (Op::Inv, 1),
            "uplim" => (Op::Uplim, 3),
            "dnlim" => (Op::Dnlim, 3),
            "ddt" => (Op::Ddt, 1),
            // `tbl` is `table` (probe fe2/expr/tb_tbl: bitwise equal)
            "table" | "tbl" => {
                if cargs.len() < 3 || cargs.len() % 2 == 0 {
                    return Err(err(
                        "lt:expr:arity",
                        "table() needs x followed by x,y pairs",
                    ));
                }
                // LTspice reads the points as written (fs-expr `prim::table`, probes
                // fe2/expr/ts_*); Q=/Flux= expressions: the charge device declines unsorted
                // tables itself (`lt:elem:C:q:table-unsorted`, fs-dev chargecap SPEC)
                self.diags.feature(format!("lt:func:{name}"));
                if self.ps_env(env) {
                    self.sort_table(&mut v[1..]);
                }
                if !cx.allow_x && v[1..].iter().any(|&p| self.reads_unknowns(p)) {
                    return self.table_dynamic(&v, rt);
                }
                return Ok(self.pool.op(Op::Table, v, rt));
            }
            // stateful (fs-expr canon, fs-dev bstate; probes tests/decks/front/fe2/sdt): sdt/idt
            // (x[, ic[, reset]]), delay/absdelay (x, td[, tmax]); B sources only
            "sdt" | "idt" | "delay" | "absdelay" => {
                let (op, lo, hi) = match name {
                    "sdt" | "idt" => (Op::Sdt, 1, 3),
                    _ => (Op::Delay, 2, 3),
                };
                if cargs.len() < lo || cargs.len() > hi {
                    return Err(err(
                        "lt:expr:arity",
                        format!("{name}() expects {lo} to {hi} arguments"),
                    ));
                }
                if !rt {
                    return Err(err(
                        "lt:expr:stateful-in-param",
                        format!("{name}() in a parameter context"),
                    ));
                }
                self.diags.feature(format!("lt:func:{name}"));
                return Ok(self.pool.op(op, v, rt));
            }
            _ => {
                return Err(decline(
                    format!("lt:func:{name}"),
                    format!("unknown or unsupported function {name}()"),
                ));
            }
        };
        arity(n)?;
        if op == Op::Stp && self.ps_env(env) {
            // 1 at 0 (P10)
            self.diags.feature("ps:func:stp");
            let zero = self.pool.konst(0.0);
            return Ok(self.pool.op(Op::Ge, vec![v[0], zero], rt));
        }
        if matches!(op, Op::Pwr | Op::Pwrs) && self.ps_env(env) {
            self.diags.feature(format!("lt:func:{name}"));
            return Ok(self.ps_pow(op, v[0], v[1], rt));
        }
        if matches!(op, Op::Ddt) && !rt {
            return Err(err(
                "lt:expr:stateful-in-param",
                format!("{name}() in a parameter context"),
            ));
        }
        if matches!(op, Op::Uplim | Op::Dnlim) && !rt {
            // LTspice: "WARNING: Can't resolve .param" (probe fe2/expr/ul_param)
            return Err(err(
                "lt:expr:uplim-in-param",
                format!("{name}() in a parameter: LTspice cannot resolve it"),
            ));
        }
        self.diags.feature(format!("lt:func:{name}"));
        Ok(self.pool.op(op, v, rt))
    }

    /// The points `x1, y1, x2, y2, ...` of a `table()` of a PSpice file in the order of x
    /// (P10), when every x is a number; points of equal x keep their order.
    fn sort_table(&self, points: &mut [ExprId]) {
        let xs = points.chunks_exact(2).map(|c| self.pool.get_const(c[0]));
        let Some(xs) = xs.collect::<Option<Vec<f64>>>() else {
            return;
        };
        if !xs.is_sorted() {
            let mut p: Vec<_> = (xs.into_iter())
                .zip(points.chunks_exact(2).map(|c| [c[0], c[1]]))
                .collect();
            p.sort_by(|a, b| a.0.total_cmp(&b.0));
            for (to, (_, from)) in points.chunks_exact_mut(2).zip(p) {
                to.copy_from_slice(&from);
            }
        }
    }

    /// Does expression `id` read a node voltage or a current (an unknown)?
    fn reads_unknowns(&self, id: ExprId) -> bool {
        let p = &self.pool.pool;
        let mut stack = vec![id];
        let mut seen = HashSet::default();
        while let Some(i) = stack.pop() {
            if !seen.insert(i) {
                continue;
            }
            match p.get(i) {
                fs_ir::ExprNode::Leaf(Leaf::V(_) | Leaf::DeviceCurrent(_) | Leaf::Branch(_)) => {
                    return true;
                }
                fs_ir::ExprNode::Op(_, args) => stack.extend(args.iter().copied()),
                _ => {}
            }
        }
        false
    }

    /// `table(x, x1,y1, ...)` with points that read unknowns (`V(AA)` as an x point): the same
    /// rule as fs-expr's `prim::table` written out with plain ops, so the derivatives w.r.t.
    /// the points follow from the op rules (fs-expr declines tables whose points depend on
    /// unknowns): `x < x1 ? y1 : x > xn ? yn : x <= x2 ? s1 : x <= x3 ? s2 : ... : s(n-1)`,
    /// `s_i = x == x_i ? y_i : y_i + (x - x_i) * ((y_{i+1} - y_i) / (x_{i+1} - x_i))` (an
    /// unselected arm's error flag does not count, 4.6). The product is rounded on its own
    /// where `prim::table` fuses it (at most one ulp; LTspice fuses, probe ts_fma). Probe
    /// fe2/expr/ts_varn. At most 64 points (`lt:bfunc:table:dynamic-size`).
    fn table_dynamic(&mut self, v: &[ExprId], rt: bool) -> Result<ExprId, LErr> {
        let x = v[0];
        let pts: Vec<(ExprId, ExprId)> = v[1..].chunks_exact(2).map(|c| (c[0], c[1])).collect();
        let n = pts.len();
        if n > 64 {
            return Err(decline(
                "lt:bfunc:table:dynamic-size",
                format!("table() with {n} points, some not constant (at most 64)"),
            ));
        }
        self.diags.feature("lt:func:table:dynamic-points");
        let p = &mut self.pool;
        let seg = |p: &mut Pool, i: usize| -> ExprId {
            let ((x0, y0), (x1, y1)) = (pts[i], pts[i + 1]);
            let dy = p.op(Op::Sub, vec![y1, y0], rt);
            let dx = p.op(Op::Sub, vec![x1, x0], rt);
            let s = p.op(Op::Div, vec![dy, dx], rt);
            let t = p.op(Op::Sub, vec![x, x0], rt);
            let m = p.op(Op::Mul, vec![t, s], rt);
            let val = p.op(Op::Add, vec![y0, m], rt);
            let at = p.op(Op::Eq, vec![x, x0], rt);
            p.op(Op::If, vec![at, y0, val], rt)
        };
        if n == 1 {
            return Ok(pts[0].1);
        }
        // innermost: the last segment
        let mut e = seg(p, n - 2);
        for i in (0..n - 2).rev() {
            let s = seg(p, i);
            let c = p.op(Op::Le, vec![x, pts[i + 1].0], rt);
            e = p.op(Op::If, vec![c, s, e], rt);
        }
        let hi = p.op(Op::Gt, vec![x, pts[n - 1].0], rt);
        e = p.op(Op::If, vec![hi, pts[n - 1].1, e], rt);
        let lo = p.op(Op::Lt, vec![x, pts[0].0], rt);
        Ok(p.op(Op::If, vec![lo, pts[0].1, e], rt))
    }

    // ------------------------------------------------------------------ nodes and instances

    fn node_name(&self, env: usize, raw: &str) -> String {
        let low = raw.to_lowercase();
        if low == "0" || low == "gnd" {
            return "0".into();
        }
        if self.globals.contains(&low) {
            return low;
        }
        if self.envs[env].dialect == Dialect::PSpice && low.starts_with("$g_") {
            return low;
        }
        if let Some(o) = self.envs[env].ports.get(&low) {
            return o.clone();
        }
        cat(&self.envs[env].prefix, &low)
    }

    fn node_id(&mut self, name: &str, internal: bool) -> u32 {
        if let Some(&i) = self.node_ix.get(name) {
            return i;
        }
        let i = self.nodes.len() as u32;
        self.nodes.push((name.to_string(), internal));
        self.node_ix.insert(name.to_string(), i);
        i
    }

    fn term(&mut self, env: usize, raw: &str) -> u32 {
        let n = self.node_name(env, raw);
        let id = self.node_id(&n, false);
        let seq = self.term_seq;
        self.term_seq += 1;
        // a terminal written as a subcircuit port: remember which ports carry its current
        if let Some(tags) = self.envs[env].port_tags.get(&raw.to_lowercase()) {
            self.term_pending.push((seq, id, tags.clone()));
        }
        id
    }

    fn is_part(&self, i: InstId, name: &str) -> bool {
        self.insts[i as usize].name == name
    }

    /// The temperature in an expression: at run time, or its value now.
    fn temp_leaf(&mut self, rt: bool, env: usize) -> ExprId {
        if rt {
            return self.pool.leaf(Leaf::Temp);
        }
        self.temp_read.insert(self.envs[env].prefix.clone());
        self.pool.konst(self.temp)
    }

    fn internal(&mut self, name: &str) -> u32 {
        self.node_id(name, true)
    }

    fn inst(&self, name: String, kind: InstKind, terminals: Vec<u32>, loc: SrcLoc) -> Instance {
        Instance {
            name: name.into(),
            kind,
            terminals,
            branch: None,
            model: None,
            params: Vec::new(),
            controls: Vec::new(),
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: Some(loc),
        }
    }

    fn push(&mut self, inst: Instance) -> Result<InstId, LErr> {
        if self.inst_ix.contains_key(&inst.name) {
            return Err(err(
                "lt:elem:duplicate",
                format!("duplicate element name {}", inst.name),
            ));
        }
        let id = self.insts.len() as InstId;
        // the card's port-tagged terminals in reading order onto their own reading position
        // when the instance has that node there, else the first free terminal position on the
        // same node (`Ix` attribution: an A-device's com written as a port after
        // inputs written as the global `0` is the com); every instance of the
        // card (a synthesized series/parallel part too) matches afresh, controlling nodes
        // match nothing
        let mut used = vec![false; inst.terminals.len()];
        for (seq, node, tags) in &self.term_pending {
            let own = *seq as usize;
            let t = if own < inst.terminals.len() && inst.terminals[own] == *node {
                Some(own).filter(|&t| !used[t])
            } else {
                None
            };
            let Some(t) = t.or_else(|| {
                (0..inst.terminals.len()).find(|&t| !used[t] && inst.terminals[t] == *node)
            }) else {
                continue;
            };
            used[t] = true;
            for &k in tags {
                let list = if k >= PIN_TAG {
                    (self.pin_terms.get_mut((k - PIN_TAG) as usize)).map(|p| &mut p.3)
                } else {
                    self.port_terms.get_mut(k as usize)
                };
                if let Some(v) = list {
                    v.push((id, t as u32));
                }
            }
        }
        self.inst_ix.insert(inst.name.clone(), id);
        self.insts.push(inst);
        self.inst_keys.push(self.cur_key.clone());
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    fn synth(
        &mut self,
        base: &str,
        role: &str,
        kind: InstKind,
        a: u32,
        b: u32,
        value: Value,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let mut i = self.inst(format!("{base}#{role}"), kind, vec![a, b], loc);
        i.flags.synthetic = true;
        i.params.push(Param {
            key: "value".into(),
            value,
        });
        self.push(i)?;
        Ok(())
    }

    /// The element `<letter>§name` that `name` (with its path) stands for; `None` without one or
    /// with several.
    fn section_name(&self, name: &str) -> Option<String> {
        let (path, last) = name.split_at(name.rfind('.').map_or(0, |p| p + 1));
        let mut found = ('a'..='z')
            .map(|c| format!("{path}{c}\u{a7}{last}"))
            .filter(|s| self.inst_ix.contains_key(s.as_str()) || self.failed_elems.contains(s));
        match (found.next(), found.next()) {
            (Some(full), None) => Some(full),
            _ => None,
        }
    }

    /// The schematic editor writes a part whose name does not start with its element letter as
    /// `<letter>§name`; `I(name)` finds it (probe ltcards/sec_top). In a subcircuit LTspice
    /// stops there (17.2.4, probe sec_sub), although its own model files do it: accepted with a
    /// notice. A name with several such elements stays unknown.
    fn resolve_section_names(&mut self) {
        for i in 0..self.currents.len() {
            let (n, term, loc) = &self.currents[i];
            if term.is_some()
                || self.inst_ix.contains_key(n.as_str())
                || self.failed_elems.contains(n)
            {
                continue;
            }
            let Some(full) = self.section_name(n) else {
                continue;
            };
            if n.contains('.') {
                let l = (loc.line != 0).then_some(*loc);
                let msg = format!("I({n}) reads the element {full}; LTspice 17.2.4 stops here");
                self.diags
                    .push(Severity::Notice, "lt:expr:section-name-in-subckt", l, msg);
            }
            self.diags.feature("lt:expr:section-name");
            self.currents[i].0 = full;
        }
    }

    /// `I(dev)` read by an expression (B source, E/G `VALUE=`) where `dev` has no branch
    /// unknown, and device terminal currents `Id(M1)`, `Ic(Q1)`, ...: a synthetic 0 V source
    /// `<dev>#isense` (`<dev>#i<t>` for terminal `t`) in series with the sensed terminal
    /// ([`sense_terminal`], [`device_terminal`]; `+` at the original node, `-` at a new
    /// internal node of the same name that replaces it), whose branch current is exactly the
    /// current into that terminal, implicit in Newton. Returns (element, terminal letter) ->
    /// sense source. The sense source is `synthetic` and `sensed_i` (so G8 and the
    /// modified-trap voltage-source rule ignore it).
    fn insert_current_senses(&mut self) -> HashMap<(InstId, Option<char>), InstId> {
        // no element card is open: nothing may match the last card's port terminals
        self.term_pending.clear();
        self.term_seq = 0;
        let mut out = HashMap::default();
        let refs: Vec<(String, Option<char>)> = self
            .currents
            .iter()
            .map(|(n, t, _)| (n.clone(), *t))
            .collect();
        for (n, term) in refs {
            let Some(&ci) = self.inst_ix.get(n.as_str()) else {
                continue;
            };
            let inst = &self.insts[ci as usize];
            let k = match term {
                None if has_branch(inst) => continue,
                None => sense_terminal(inst.kind),
                Some(t) => device_terminal(inst.kind, t, inst.terminals.len()),
            };
            let Some(k) = k else {
                continue;
            };
            if out.contains_key(&(ci, term)) || inst.terminals.len() <= k {
                continue;
            }
            let name = match term {
                None => format!("{}#isense", inst.name),
                Some(t) => format!("{}#i{t}", inst.name),
            };
            let a = inst.terminals[k];
            let src_loc = inst.loc;
            let loc = src_loc.unwrap_or(SrcLoc { file: 0, line: 0 });
            // a VDMOS's 4th node is its source (`M1 d g s s`, LTspice: fatal error otherwise):
            // it moves behind the sense source with the source, so `Is` reads the whole
            // source current and the device keeps bulk == source (LTspice 17.2.4 probe
            // devprobe/vdmos_bulk: equal to the 3-node form; LT3905.sub `Is(M1)`)
            let moved: Vec<usize> = (0..inst.terminals.len())
                .filter(|&j| {
                    j == k
                        || (inst.kind == InstKind::Vdmos
                            && k == 2
                            && j == 3
                            && inst.terminals[j] == a)
                })
                .collect();
            let mid = self.internal(&name);
            for &j in &moved {
                self.insts[ci as usize].terminals[j] = mid;
            }
            // `I(B)` of a B current source with `Rpar=` includes the resistor's current, like
            // its output column (LTspice 17.2.4 probes fe2/expr/rp_iref, rp_iref_x: I(B2) =
            // I(B1) = 1.998 mA for `B1 0 r I=2 Rpar=1` into 1k), so the synthesized `<B>#rpar`
            // (same terminals and orientation, [`Self::synth`]) moves behind the sense source
            // too. made it a separate element; before, it was part of the expression.
            if term.is_none() && self.insts[ci as usize].kind == InstKind::BehavioralI {
                let rp = format!("{}#rpar", self.insts[ci as usize].name);
                if let Some(&ri) = self.inst_ix.get(rp.as_str()) {
                    let r = &mut self.insts[ri as usize];
                    if r.flags.synthetic && r.terminals.get(k) == Some(&a) {
                        r.terminals[k] = mid;
                    }
                }
            }
            let mut v = self.inst(name, InstKind::Vsource, vec![a, mid], loc);
            v.flags.synthetic = true;
            v.flags.sensed_i = true;
            v.source = Some(Source {
                dc: Some(0.0),
                ac: None,
                wave: None,
            });
            match self.push(v) {
                Ok(vid) => {
                    out.insert((ci, term), vid);
                    // the sensed terminal moved to `mid`: its port (`Ix`) now
                    // reaches the element through the sense source's `+` terminal
                    let pins = self.pin_terms.iter_mut().map(|p| &mut p.3);
                    for v in self.port_terms.iter_mut().chain(pins) {
                        if moved.iter().any(|&j| v.contains(&(ci, j as u32))) {
                            v.push((vid, 0));
                        }
                    }
                }
                Err(e) => self.diags.push(e.sev, e.key, src_loc, e.msg),
            }
        }
        out
    }

    // ------------------------------------------------------------------ models

    /// The models `low` that the scope of instance `e` itself has, in card order.
    fn own_models(&self, e: usize, low: &str) -> Option<&Vec<usize>> {
        let env = &self.envs[e];
        (env.sx_models.get(low)).or_else(|| self.lib.scopes[env.scope].model_defs.get(low))
    }

    fn find_model(&mut self, env: usize, name: &str) -> Result<Option<ModelId>, LErr> {
        let low = name.to_lowercase();
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(&def) = self.own_models(e, &low).and_then(|d| d.last()) {
                return self.instantiate_model(def, e).map(Some);
            }
            cur = self.envs[e].parent;
        }
        Ok(None)
    }

    /// The model `name` for an element of `letter`: the innermost scope with a definition of
    /// that name in the element's model family wins, and in that scope the last such
    /// definition (LTspice 17.2.4 keeps one model per name and family: `.model S SW` and
    /// `.model S D` serve `S1` and `D1`, an `S` element in a subcircuit with only a local
    /// `.model S D` finds a global `.model S SW`; probes tests/decks/front/fe2/elem/dm_*).
    /// Falls back to [`Self::find_model`] (any type) when no definition fits, so a wrong type
    /// is still reported by the caller. An AKO model without a type fits every family.
    fn find_model_for(
        &mut self,
        env: usize,
        name: &str,
        letter: char,
    ) -> Result<Option<ModelId>, LErr> {
        match self.find_model_typed(env, name, letter)? {
            Some(m) => Ok(Some(m)),
            None => self.find_model(env, name),
        }
    }

    /// [`Self::find_model_for`] without the fallback: only a definition of the element's
    /// family (`None` for letters without a family).
    fn find_model_typed(
        &mut self,
        env: usize,
        name: &str,
        letter: char,
    ) -> Result<Option<ModelId>, LErr> {
        let fam = match letter {
            'd' => "d",
            's' => "sw",
            'w' => "csw",
            'm' => "m",
            'q' => "q",
            'j' => "j",
            'z' => "z",
            'r' => "r",
            'c' => "c",
            'l' => "l",
            _ => return Ok(None),
        };
        let lib = self.lib;
        let low = name.to_lowercase();
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(defs) = self.own_models(e, &low) {
                let fit = defs.iter().rev().copied().find(|&d| {
                    let c = model_class(&lib.models[d].type_name);
                    c == fam || c.is_empty()
                });
                if let Some(def) = fit {
                    return self.instantiate_model(def, e).map(Some);
                }
            }
            cur = self.envs[e].parent;
        }
        Ok(None)
    }

    /// The candidates of a binned model set for a MOSFET model token `name` (LTspice 17.2.4,
    /// probes tests/decks/devprobe/bsim4_bb_*): in the innermost scope with a member
    /// `name.<suffix>` (any suffix without a further dot; the last definition of each name in
    /// the MOSFET family, as [`Self::find_model_typed`]), every member plus a plain model
    /// `name` of that scope, in definition order; `bool` = plain. `None` when no scope up to
    /// the first one with a plain `name` has a member (the plain lookup applies).
    fn find_model_set(
        &mut self,
        env: usize,
        name: &str,
    ) -> Result<Option<Vec<(ModelId, bool)>>, LErr> {
        let lib = self.lib;
        let low = name.to_lowercase();
        let prefix = format!("{low}.");
        let fam = |d: usize| {
            let c = model_class(&lib.models[d].type_name);
            c == "m" || c.is_empty()
        };
        let mut cur = Some(env);
        while let Some(e) = cur {
            let sc = self.envs[e].scope;
            let has = self
                .set_prefixes
                .entry(sc)
                .or_insert_with(|| {
                    let mut h = HashSet::default();
                    for k in lib.scopes[sc].model_defs.keys() {
                        for (i, _) in k.match_indices('.') {
                            h.insert(k[..i].to_string());
                        }
                    }
                    h
                })
                .contains(&low);
            let plain = self
                .own_models(e, &low)
                .and_then(|defs| defs.iter().rev().copied().find(|&d| fam(d)));
            if !has {
                if plain.is_some() {
                    return Ok(None);
                }
                cur = self.envs[e].parent;
                continue;
            }
            let mut defs: Vec<(usize, bool)> = lib.scopes[sc]
                .model_defs
                .iter()
                .filter(|(k, _)| {
                    k.len() > prefix.len()
                        && k.starts_with(&prefix)
                        && !k[prefix.len()..].contains('.')
                })
                .filter_map(|(_, defs)| defs.iter().rev().copied().find(|&d| fam(d)))
                .map(|d| (d, false))
                .collect();
            if defs.is_empty() {
                if plain.is_some() {
                    return Ok(None);
                }
                cur = self.envs[e].parent;
                continue;
            }
            defs.extend(plain.map(|d| (d, true)));
            // definition order (library model index = card order)
            defs.sort_unstable();
            let mut out = Vec::with_capacity(defs.len());
            for (d, p) in defs {
                out.push((self.instantiate_model(d, e)?, p));
            }
            return Ok(Some(out));
        }
        Ok(None)
    }

    /// The model of a binned set for an instance: the LAST defined candidate that fits wins
    /// (LTspice 17.2.4, probes bsim4_bb_overlap/order_fwd/order_names: overlapping members and
    /// shared range ends go to the later definition; bsim4_bb_plain_*: a plain model of the
    /// set's name always fits). A member fits when `lmin <= L <= lmax` and `wmin <= W <= wmax`
    /// (both ends inclusive, bsim4_bb_l_eq_*/w_eq_*; BSIM defaults 0, 1 m) on the drawn L and
    /// the total W (not L+XL, bsim4_bb_xl; not W/NF, bsim4_bb_nf). `Err` when no candidate fits
    /// (LTspice: fatal "Unable to find definition of model", bsim4_bin_out) or when the
    /// ranges are needed and L, W or a range is not a number or L/W is not given (defaults not
    /// probed: declined).
    fn select_bin(
        &self,
        name: &str,
        set: &[(ModelId, bool)],
        inst: &Instance,
    ) -> Result<ModelId, LErr> {
        let num = |ps: &[Param], k: &str, def: Option<f64>| -> Result<f64, LErr> {
            match ps.iter().rev().find(|p| p.key == k).map(|p| &p.value) {
                Some(Value::Num(v)) => Ok(*v),
                None => def.ok_or_else(|| {
                    decline(
                        "lt:model:bin:default-lw",
                        format!("{name}: a binned model set needs {k} on the instance (the default is not probed)"),
                    )
                }),
                Some(_) => Err(decline(
                    "lt:model:bin:expr",
                    format!("{name}: {k} of a binned model set must be a number"),
                )),
            }
        };
        for &(m, plain) in set.iter().rev() {
            if plain {
                return Ok(m);
            }
            let (l, w) = (num(&inst.params, "l", None)?, num(&inst.params, "w", None)?);
            let mp = &self.models[m as usize].params;
            let fits = |x: f64, lo: &str, hi: &str| -> Result<bool, LErr> {
                Ok(bin_fits(
                    x,
                    num(mp, lo, Some(0.0))?,
                    num(mp, hi, Some(1.0))?,
                ))
            };
            if fits(l, "lmin", "lmax")? && fits(w, "wmin", "wmax")? {
                return Ok(m);
            }
        }
        Err(self.unresolved(
            "lt:model:unresolved:M".to_string(),
            format!("{name}: no model of the binned set {} fits its L and W (LTspice: Unable to find definition of model)", self.models[set[0].0 as usize].name),
        ))
    }

    /// A built-in PSpice standard-library part served a PSpice-dialect card (P3).
    fn ps_stdlib_used(&mut self, name: &str, loc: SrcLoc) {
        self.diags.push(
            Severity::Note,
            format!("ps:stdlib:{name}"),
            Some(loc),
            format!(
                "{name}: built-in PSpice standard-library part (clean-room; not defined by any file of the run)"
            ),
        );
    }

    fn instantiate_model(&mut self, def: usize, env: usize) -> Result<ModelId, LErr> {
        if let Some(&m) = self.model_memo.get(&(def, env)) {
            return Ok(m);
        }
        let lib = self.lib;
        let md = &lib.models[def];
        if !self.model_busy.insert(def) {
            return Err(err(
                "lt:model:ako-cycle",
                format!("AKO cycle at model {}", md.name),
            ));
        }
        let r = self.instantiate_model_inner(def, env);
        self.model_busy.remove(&def);
        r
    }

    fn instantiate_model_inner(&mut self, def: usize, env: usize) -> Result<ModelId, LErr> {
        let lib = self.lib;
        let md = &lib.models[def];
        let mut params: Vec<Param> = Vec::new();
        let mut type_name = md.type_name.clone();
        if let Some(base) = &md.ako {
            // AKO: copy the base (resolved lexically from the model's scope) and override
            let b = self.find_model(env, base)?.ok_or_else(|| {
                err(
                    "lt:model:ako-unresolved",
                    format!("AKO base model {base} of {} not found", md.name),
                )
            })?;
            let bm = self.models[b as usize].clone();
            params = bm.params;
            if type_name.is_empty() {
                type_name = bm.type_name;
            }
        }
        let mut toks: Vec<String> = Vec::new();
        for part in split_top(&md.body, ',') {
            toks.extend(split_tokens(&part));
        }
        if matches!(type_name.as_str(), "w" | "ltra" | "cpl") {
            self.line_model(&type_name, &md.name, &toks, env, &mut params)?;
            toks.clear();
        }
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            i += 1;
            // `nmos (level=7 tnom=27)` and more parameters after it: brackets are blanks
            // (Berkeley SPICE3 manual)
            if t.starts_with('(') && t.ends_with(')') && t.contains('=') {
                let inner = split_tokens(&t[1..t.len() - 1]);
                i -= 1;
                toks.splice(i..=i, inner);
                continue;
            }
            let low = t.to_ascii_lowercase();
            if low.starts_with("dev") || low.starts_with("lot") {
                // PSpice Monte-Carlo tolerances (DEV=5%, LOT/GAUSS=...): no effect on a
                // nominal run
                if low.contains('=') || low.contains('/') {
                    self.diags.feature("ps:model:tolerance");
                    continue;
                }
            }
            // `LIMIT(vds)=(*, 55)`: limits that SIMetrix checks and reports (its public manual, SOA)
            if low.starts_with("limit(") && low.contains(")=") {
                self.diags.push(
                    Severity::Notice,
                    "sx:model:limit",
                    Some(md.loc),
                    format!("model {}: {t} is not checked", md.name),
                );
                continue;
            }
            match kv(t) {
                Some((k, v)) => {
                    let key = k.to_ascii_lowercase();
                    // `VERSION=4.7.0`: a dotted release number is a version string (BSIM cards;
                    // LTspice reports it verbatim in its version warning), not an expression
                    let value = if key == "version" && is_dotted_version(v) {
                        Value::Str(v.trim().to_string())
                    } else if key == "mfg" {
                        // the maker's name is text, whatever it contains (`mfg=Alpha_&_Omega`)
                        Value::Str(v.trim().trim_matches('"').to_string())
                    } else {
                        self.eval_value_or_str(v, env)?
                    };
                    params.retain(|p| p.key != key);
                    params.push(Param {
                        key: key.into(),
                        value,
                    });
                }
                None => {
                    // a `+` alone is ignored (probe ltcards/mp_noeq)
                    if t.ends_with('%') || t == "+" {
                        continue;
                    }
                    let key = low;
                    // `key value` without `=` is `key=value` (`Roff 10G`; probes ltcards/mp_noeq,
                    // id_mixed)
                    let value = match toks.get(i) {
                        Some(v)
                            if key.starts_with(|c: char| c.is_ascii_alphabetic())
                                && kv(v).is_none()
                                && si_value(v.trim_start_matches(['-', '+'])).is_some() =>
                        {
                            i += 1;
                            self.diags.feature("lt:model:param-without-equal");
                            self.eval_value_or_str(v, env)?
                        }
                        _ => Value::Num(1.0),
                    };
                    params.retain(|p| p.key != key);
                    params.push(Param {
                        key: key.into(),
                        value,
                    });
                }
            }
        }
        let name = format!("{}{}", self.envs[env].prefix, md.name);
        self.vary_model(&name, &mut params)?;
        self.model_vendor_keys(md, &type_name, &mut params);
        if self.rule_dialect(md.loc) == Dialect::PSpice {
            if let Some(t) = self.ps_switch(md, &type_name, &mut params)? {
                type_name = t.into();
            }
            // PBSW means something at level 3 (P9); the device ignores the plain key
            if matches!(type_name.as_str(), "nmos" | "pmos")
                && (params.iter()).any(|p| p.key == "level" && p.value == Value::Num(3.0))
            {
                for p in params.iter_mut().filter(|p| p.key == "pbsw") {
                    p.key = "#pbsw".into();
                }
            }
        } else if type_name == "vswitch" && self.hysteresis_switch(md, &params) {
            type_name = "sw".into();
        }
        if matches!(type_name.as_str(), "njf" | "pjf")
            && (params.iter()).any(|p| p.key == "alpha" && p.value != Value::Num(0.0))
        {
            // probe ltcards/jf_ion
            self.diags.push(
                Severity::Notice,
                "lt:model:JFET:alpha",
                Some(md.loc),
                format!(
                    "{}: ionization current (Alpha, Vk) in saturation only, 0 elsewhere; LTspice \
                     keeps its last saturation value there",
                    md.name
                ),
            );
        }
        self.diags
            .feature(format!("{}:model:{type_name}", md.dialect.prefix()));
        let id = self.models.len() as ModelId;
        self.models.push(Model {
            name,
            type_name,
            params,
            loc: Some(md.loc),
        });
        self.model_memo.insert((def, env), id);
        Ok(id)
    }

    /// Keys of vendor cards that every device would refuse. `T_MEASURED` is the
    /// temperature the card's values were measured at, i.e. its own TNOM (a card with both keeps
    /// both and declines). `CAPOP` on a level-3 MOSFET selects a gate capacitance model of other
    /// simulators; there is one here, so the key goes with a warning.
    fn model_vendor_keys(
        &mut self,
        md: &crate::library::ModelDef,
        type_name: &str,
        params: &mut Vec<Param>,
    ) {
        let find = |params: &[Param], k: &str| params.iter().position(|p| p.key == k);
        let kind = matches!(
            type_name,
            "res" | "r" | "d" | "npn" | "pnp" | "lpnp" | "njf" | "pjf" | "nmos" | "pmos"
        );
        // the diode's other name for it (SIMetrix's public help, diode level 3)
        let tref = || find(params, "tref").filter(|_| type_name == "d");
        if let Some(i) = find(params, "t_measured").or_else(tref)
            && kind
            && md.dialect != Dialect::Ngspice
            && find(params, "tnom").is_none()
        {
            params[i].key = "tnom".into();
            self.diags.feature("ps:model:t_measured");
        }
        if md.dialect != Dialect::Ngspice {
            self.model_ignored_keys(md, type_name, params);
        }
        let level3 = params
            .iter()
            .any(|p| p.key == "level" && p.value == Value::Num(3.0));
        if let Some(i) = find(params, "capop")
            && matches!(type_name, "nmos" | "pmos")
            && level3
        {
            params.remove(i);
            self.diags.push(
                Severity::Warning,
                "lt:model:MOS3:capop-ignored",
                Some(md.loc),
                format!(
                    "CAPOP of model {} is ignored: level 3 has one gate capacitance model here; \
                     DC results do not depend on it, .tran and .ac can",
                    md.name
                ),
            );
        }
    }

    /// A switch model of a PSpice file (P6). With `VT` (`IT`) it is the switch with
    /// hysteresis, i.e. an SW (CSW) model, whose type is returned; with a negative `VH` the one with
    /// `VON` / `VOFF`, the range as wide. Without `VT` a `VH` says nothing. What the card leaves out
    /// has PSpice's default, and no gmin lies across the switch. A delay `TD` other than 0 declines
    /// with `VT`, else it says nothing.
    fn ps_switch(
        &mut self,
        md: &crate::library::ModelDef,
        type_name: &str,
        params: &mut Vec<Param>,
    ) -> Result<Option<&'static str>, LErr> {
        let (t, h, on, off, to) = match type_name {
            "vswitch" => ("vt", "vh", "von", "voff", "sw"),
            "iswitch" => ("it", "ih", "ion", "ioff", "csw"),
            _ => return Ok(None),
        };
        let up = type_name.to_uppercase();
        let has = |p: &[Param], k: &str| p.iter().any(|p| p.key == k);
        let set = |p: &mut Vec<Param>, key: &str, v: f64| {
            p.push(Param {
                key: key.into(),
                value: Value::Num(v),
            });
        };
        let (tu, hu) = (t.to_uppercase(), h.to_uppercase());
        let mut to = Some(to);
        if !has(params, t) {
            to = None;
            let idle = |p: &&Param| p.key == h || p.key == "td" && p.value != Value::Num(0.0);
            let said: Vec<_> = (params.iter().filter(idle))
                .map(|p| p.key.to_uppercase())
                .collect();
            params.retain(|p| p.key != h && p.key != "td");
            if !said.is_empty() {
                self.diags.push(
                    Severity::Warning,
                    format!("ps:model:{up}:no-{t}"),
                    Some(md.loc),
                    format!(
                        "model {}: {} without {tu} ignored: the switch works between {} and {}",
                        md.name,
                        said.join(" "),
                        on.to_uppercase(),
                        off.to_uppercase()
                    ),
                );
            }
        } else if let Some(i) = params.iter().position(|p| p.key == "td") {
            if params[i].value != Value::Num(0.0) {
                return Err(decline(
                    format!("ps:model:{up}:td"),
                    format!("model {}: a switching delay TD is not supported", md.name),
                ));
            }
            params.remove(i);
        }
        if to.is_some()
            && !(params.iter()).all(|p| {
                ["ron", "roff", t, h].contains(&&*p.key) && matches!(p.value, Value::Num(_))
            })
        {
            // both kinds of threshold, or an unknown word: the device declines the card
            return Ok(None);
        }
        let num = |p: &[Param], k: &str| match p.iter().find(|p| p.key == k).map(|p| &p.value) {
            Some(Value::Num(v)) => Some(*v),
            _ => None,
        };
        if !has(params, "roff") {
            let roff = if to.is_some() { 1e12 } else { 1e6 };
            set(params, "roff", roff);
        }
        if to.is_some()
            && let (Some(vt), Some(vh)) = (num(params, t), num(params, h))
            && vh < 0.0
        {
            to = None;
            params.retain(|p| p.key != t && p.key != h);
            set(params, on, vt - vh);
            set(params, off, vt + vh);
        }
        if type_name == "vswitch" {
            set(params, "#nogmin", 1.0);
        }
        if to.is_some() {
            self.diags.push(
                Severity::Notice,
                format!("ps:model:{up}:hysteresis"),
                Some(md.loc),
                format!(
                    "model {}: a switch with hysteresis, on above {tu}+{hu} and off below {tu}-{hu}",
                    md.name
                ),
            );
        }
        Ok(to)
    }

    /// Is this VSWITCH card written with `VT` and `VH`: on above VT + VH, off below VT - VH (public
    /// manuals of vendor libraries), which is the law of an SW model? LTspice 26 ignores the two.
    fn hysteresis_switch(&mut self, md: &crate::library::ModelDef, params: &[Param]) -> bool {
        let num = |key: &str| {
            let p = params.iter().find(|p| p.key == key)?;
            match p.value {
                Value::Num(v) => Some(v),
                _ => None,
            }
        };
        let is = params.len() == 4
            && ["ron", "roff", "vt"].iter().all(|k| num(k).is_some())
            && num("vh").is_some_and(|h| h >= 0.0);
        if is {
            self.diags.push(
                Severity::Warning,
                "lt:model:VSWITCH:hysteresis",
                Some(md.loc),
                format!(
                    "model {}: a switch with hysteresis, on above VT+VH and off below VT-VH; \
                     LTspice ignores VT and VH and switches between 0 and 1 V",
                    md.name
                ),
            );
        }
        is
    }

    /// Keys that LTspice 26 ignores on a D or a level 1 or 3 M card: here too, with a warning that
    /// names them. `XQC` is without effect there at any value; 1 is also the default elsewhere.
    fn model_ignored_keys(
        &mut self,
        md: &crate::library::ModelDef,
        type_name: &str,
        params: &mut Vec<Param>,
    ) {
        let level =
            (params.iter().rev().find(|p| p.key == "level")).map_or(1.0, |p| match p.value {
                Value::Num(v) => v,
                _ => f64::NAN,
            });
        let keys: &[&str] = match type_name {
            "d" if level == 1.0 => &["tcv", "tlev", "tlevc"],
            "nmos" | "pmos" if level == 1.0 => &["diomod", "xqc", "temp"],
            "nmos" | "pmos" if level == 3.0 => {
                &["diomod", "xqc", "temp", "leta", "weta", "vdd", "xpart"]
            }
            _ => return,
        };
        let mut said = Vec::new();
        params.retain(|p| {
            if !keys.contains(&p.key.as_str()) {
                return true;
            }
            if p.key != "xqc" || p.value != Value::Num(1.0) {
                said.push(p.key.to_uppercase());
            }
            false
        });
        if !said.is_empty() {
            self.diags.push(
                Severity::Warning,
                "lt:model:param-ignored",
                Some(md.loc),
                format!(
                    "model {}: {} ignored, as in LTspice; programs that use it can give other results",
                    md.name,
                    said.join(" ")
                ),
            );
        }
    }

    /// `RG` and `RB` of a level 1 or 3 MOSFET model: resistances in series with the gate and the bulk
    /// pin, `R/M` as RD and RS.
    fn mos_series(&mut self, i: &mut Instance, name: &str, loc: SrcLoc) -> Result<(), LErr> {
        let level = match i.kind {
            InstKind::Mos1 => 1,
            InstKind::Mos3 => 3,
            _ => return Ok(()),
        };
        let Some(m) = i.model else {
            return Ok(());
        };
        for (key, pin) in [("rg", 1), ("rb", 3)] {
            let Some(r) = self.model_num(m, key).filter(|r| *r != 0.0) else {
                continue;
            };
            if !(r > 0.0 && r.is_finite()) {
                return Err(decline(
                    format!("lt:model:MOS{level}:value:{key}"),
                    format!(
                        "{name}: {} = {r} of the model is not a resistance",
                        key.to_uppercase()
                    ),
                ));
            }
            let x = self.internal(&format!("{name}#{key}n"));
            let ext = std::mem::replace(&mut i.terminals[pin], x);
            let value = Value::Num(r / i.m);
            self.synth(name, key, InstKind::Resistor, ext, x, value, loc)?;
        }
        Ok(())
    }

    fn model_num(&self, m: ModelId, key: &str) -> Option<f64> {
        self.models[m as usize]
            .params
            .iter()
            .rev()
            .find(|p| p.key == key)
            .and_then(|p| match p.value {
                Value::Num(v) => Some(v),
                _ => None,
            })
    }

    // ------------------------------------------------------------------ flattening

    /// Evaluate the `ERROR`/`STOP` assertions of scope instance `env`, also those no
    /// expression reads. A true condition is an error with the instance and the message, a
    /// false one does nothing; whatever cannot be decided stops the run too. An assertion whose
    /// parameter the X line sets is replaced by that value.
    fn check_asserts(&mut self, env: usize) {
        let lib = self.lib;
        for def in &lib.scopes[self.envs[env].scope].asserts {
            if self.envs[env].overrides.contains_key(&def.name) {
                continue;
            }
            if let Err(mut e) = self.check_assert(env, &def.text) {
                let at = self.envs[env].prefix.trim_end_matches('.');
                let at = if at.is_empty() { "top level" } else { at };
                e.msg = format!("{at}, parameter {}: {}", def.name, e.msg);
                self.report(e, Some(def.loc));
            }
        }
    }

    fn check_assert(&mut self, env: usize, text: &str) -> Result<(), LErr> {
        let t = unbrace(text);
        if !t.contains('"') {
            return Ok(()); // the quotes enclosed the whole value: no message
        }
        if self.envs[env].dialect == Dialect::Ngspice {
            return Err(decline(
                "ng:expr:assert",
                "ERROR/STOP(condition, \"message\") assertions are not supported in ngspice decks",
            ));
        }
        let ast = self.parsed(t, env)?;
        let Ast::Assert { stop, cond, msg } = &*ast else {
            return Err(decline(
                "ps:expr:assert-nested",
                "an ERROR/STOP(condition, \"message\") assertion inside a larger expression is \
                 not supported",
            ));
        };
        let word = assert_word(*stop);
        let c = self.lower(cond, env, PARAM, None)?;
        let (one, zero) = (self.pool.konst(1.0), self.pool.konst(0.0));
        let known = self.pool.get_const(c);
        // the truth of if()
        let hit = self.pool.op(Op::If, vec![c, one, zero], false);
        match (known, self.pool.get_const(hit)) {
            (Some(c), _) if c.is_nan() => Err(err(
                "ps:assert:nan",
                format!("the condition of {word}(..., \"{msg}\") is NaN"),
            )),
            (Some(_), Some(0.0)) => {
                self.diags.feature("ps:expr:assert");
                Ok(())
            }
            (Some(_), Some(_)) => Err(err("ps:assert:error", format!("{word}: {msg}"))),
            _ => Err(decline(
                "ps:expr:assert-unknown",
                format!("the condition of {word}(..., \"{msg}\") is not a constant"),
            )),
        }
    }

    /// Flatten scope instance `env`: its elements in card order, then its subcircuit
    /// instances depth-first in card order.
    pub fn flatten(&mut self, env: usize, depth: u32) {
        fs_spec::stack::check(0);
        let lib = self.lib;
        let scope = &lib.scopes[self.envs[env].scope];
        let generated: Vec<ElemCard>;
        let elems: &[ElemCard] = match &scope.sx {
            None => &scope.elems,
            Some(prog) => {
                generated = self.sx_run(env, prog);
                &generated
            }
        };
        self.simplis_init(elems, env);
        let mut xs: Vec<(u32, &ElemCard)> = Vec::new();
        for (k, card) in elems.iter().enumerate() {
            if card.text.starts_with(['x', 'X']) {
                xs.push((k as u32, card));
                continue;
            }
            self.cur_key.clone_from(&self.envs[env].key);
            self.cur_key.push(k as u32);
            self.cur_loc = Some(card.loc);
            if let Err(e) = self.element(card, env) {
                self.report(e, Some(card.loc));
                self.note_failed(card, env);
            }
        }
        for (card, nodeset) in &scope.ics {
            if let Err(e) = self.ic_card(card, env, *nodeset) {
                self.report(e, Some(card.loc));
            }
        }
        for (k, card) in xs {
            self.cur_key.clone_from(&self.envs[env].key);
            self.cur_key.push(k);
            let card = match self.vary_place(card, env) {
                Ok(Some(c)) => c,
                Ok(None) => {
                    self.scale_open(card, env);
                    continue;
                }
                Err(e) => {
                    self.report(e, Some(card.loc));
                    self.note_failed(card, env);
                    continue;
                }
            };
            let made = self.subckt_instance(card, env, depth);
            let scaled = made.is_ok() && self.scale_part(card, env, matches!(made, Ok(Some(_))));
            match made {
                Ok(Some(child)) => {
                    self.check_asserts(child);
                    self.flatten(child, depth + 1);
                    if scaled {
                        self.scale_part_end();
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    self.report(e, Some(card.loc));
                    self.note_failed(card, env);
                }
            }
        }
    }

    /// Remember a failed element card (see `failed_elems`).
    fn note_failed(&mut self, card: &ElemCard, env: usize) {
        let toks = split_tokens(&card.text);
        let Some(first) = toks.first() else { return };
        let prefix = self.envs[env].prefix.clone();
        self.failed_elems
            .insert(format!("{prefix}{}", lt_hier_node(first).to_lowercase()));
        for t in &toks[1..] {
            for w in t.split(['(', ')', ',', ' ', '=']).filter(|w| !w.is_empty()) {
                let n = self.node_name(env, w);
                self.failed_words.insert(n);
            }
        }
    }

    fn find_subckt(&self, env: usize, name: &str) -> Option<usize> {
        let lib = self.lib;
        let mut s = Some(self.envs[env].scope);
        while let Some(i) = s {
            if let Some(&c) = lib.scopes[i].subckts.get(name) {
                return Some(c);
            }
            s = lib.scopes[i].parent;
        }
        None
    }

    /// The `.snp` or `.ibis` card that an X line means by `name`. A name that is also a subcircuit
    /// (`sub`), or both cards, is an error: neither is taken silently.
    fn file_part(
        &self,
        env: usize,
        name: &str,
        sub: Option<usize>,
    ) -> Result<Option<FilePart>, LErr> {
        let snp = self.find_snp(env, name);
        let ibis = self.ibis_card(name);
        let lib = self.lib;
        let snp_at = snp.map(|(_, id)| ("an S-parameter block", lib.snps[id].loc));
        let ibis_at = ibis.map(|c| ("an .ibis card", lib.ibis[c].loc));
        let sub_at = sub.map(|s| ("a subcircuit", lib.scopes[s].loc));
        let all = [snp_at, ibis_at, sub_at];
        let mut all = all.into_iter().flatten();
        if let (Some(a), Some(b)) = (all.next(), all.next()) {
            let place = |(what, at): (&str, SrcLoc)| {
                let file = lib.files[at.file as usize].path.display();
                format!("{what} ({file}:{})", at.line)
            };
            let msg = format!(
                "{name} is the name of {} and of {}: rename the card",
                place(a),
                place(b)
            );
            return Err(err("front:name:ambiguous", msg));
        }
        Ok(snp.map(FilePart::Snp).or(ibis.map(FilePart::Ibis)))
    }

    /// Run the preprocessor program of `env`'s body (SX-1): the element cards it emits for
    /// this instance. Its numeric variables become parameters of the instance (models and
    /// simulator expressions read them). Another subcircuit does not see them ([`Self::param`]).
    fn sx_run(&mut self, env: usize, prog: &[sx::Node]) -> Vec<ElemCard> {
        let vars = self.envs[env].sx.take().unwrap_or_default();
        let mut run = sx::Run::new(vars, &[], prog);
        let ok = run.run(prog);
        for (id, text, now) in &run.models {
            let md = &self.lib.models[*id];
            // the elaborator reads the card with the last value of every variable
            let late = sx::substitute(text, &run.scope()).0 != *now;
            let of_scope = &self.lib.scopes[self.envs[env].scope].model_defs;
            let in_block = !(of_scope.get(&md.name)).is_some_and(|d| d.contains(id));
            let why = if late {
                Some(("late", "reads a variable that is set again after it"))
            } else if in_block && self.own_models(env, &md.name).is_some() {
                Some(("in-block", "of an .IF block is defined twice here"))
            } else {
                None
            };
            if let Some((key, why)) = why {
                let msg = format!("{}: model {} {why}", self.envs[env].prefix, md.name);
                let key = format!("sx:pp:model-{key}");
                (self.diags).push(Severity::Unsupported, key, Some(md.loc), msg);
            }
            if in_block {
                (self.envs[env].sx_models).insert(md.name.clone(), vec![*id]);
            }
        }
        let sx::Run {
            vars,
            cards,
            params,
            left,
            diags,
            ..
        } = run;
        // what the preprocessor leaves is evaluated with the last value of every variable
        let is_late = |text: &str, at: &std::collections::HashMap<String, sx::Val>| {
            sx::words(text).any(|w| at.contains_key(&w) && at.get(&w) != vars.get(&w))
        };
        for (text, loc, at) in left {
            if is_late(&text, &at) {
                let msg = format!(
                    "{}: {text} reads a parameter and a variable that is set again after it",
                    self.envs[env].prefix
                );
                let key = "sx:pp:elem-late";
                (self.diags).push(Severity::Unsupported, key, Some(loc), msg);
            }
        }
        for (p, at) in params {
            let own = &self.lib.scopes[self.envs[env].scope].params;
            let bad = if own.contains_key(&p.name) || self.envs[env].sx_params.contains_key(&p.name)
            {
                Some(("twice", "is defined twice"))
            } else {
                is_late(&p.text, &at)
                    .then_some(("late", "reads a variable that is set again after it"))
            };
            if let Some((key, why)) = bad {
                let (key, msg) = (
                    format!("sx:pp:param-{key}"),
                    format!("parameter {} {why}", p.name),
                );
                (self.diags).push(Severity::Unsupported, key, Some(p.loc), msg);
            }
            self.envs[env].sx_params.insert(p.name, p.text);
        }
        for d in diags {
            let msg = format!("{}{}", self.envs[env].prefix, d.msg);
            self.diags.push(Severity::Error, d.key, Some(d.loc), msg);
        }
        let mut keys: Vec<&String> = vars.keys().collect();
        keys.sort_unstable();
        for k in keys {
            if let sx::Val::Num(x) = vars[k] {
                let own = self.lib.scopes[self.envs[env].scope].params.get(k);
                if env == 0 && (own.is_some() || self.envs[0].overrides.contains_key(k)) {
                    // the variable of a library would replace the parameter of the deck
                    self.diags.push(
                        Severity::Unsupported,
                        "sx:pp:var-param",
                        prog.iter().find_map(|n| match n {
                            sx::Node::Var { name, loc, .. } if name == k => Some(*loc),
                            _ => None,
                        }),
                        format!(
                            "{k} is a .VAR and also a parameter of the deck: rename one of them"
                        ),
                    );
                }
                let id = self.pool.konst(x);
                self.envs[env].overrides.insert(k.clone(), id);
            }
        }
        self.envs[env].sx = Some(vars);
        if ok { cards } else { Vec::new() }
    }

    /// The `vars:` values of a SIMetrix instance: the X line's, evaluated by the
    /// preprocessor in the caller (a name it does not know is read as a parameter of the
    /// caller), then the `.subckt` defaults not given, in order.
    fn sx_args(
        &mut self,
        given: &[(String, String)],
        defaults: &[(String, String)],
        env: usize,
    ) -> Result<std::collections::HashMap<String, sx::Val>, LErr> {
        let empty = std::collections::HashMap::new();
        let mut vars = std::collections::HashMap::new();
        for (k, v) in given {
            let r = {
                let local = self.envs[env].sx.as_ref().unwrap_or(&empty);
                let sc = sx::Scope {
                    local,
                    options: &[],
                };
                // (a plain number as every X line has it: `10uF`, `4k7`)
                match si_value(v.trim()) {
                    Some(x) => Ok(sx::Val::Num(x)),
                    None => sx::eval_text(sx::control_expr(v), &sc),
                }
            };
            let val = match r {
                Ok(x) => x,
                Err(sx::Fail::Unknown(_)) => {
                    let id = self.eval_text(v, env, PARAM)?;
                    match self.pool.get_const(id) {
                        Some(x) => sx::Val::Num(x),
                        None => {
                            return Err(err(
                                "sx:pp:expr",
                                format!("vars: {k}={v} is not a constant"),
                            ));
                        }
                    }
                }
                Err(sx::Fail::Bad(m)) => {
                    return Err(err("sx:pp:expr", format!("vars: {k}={v}: {m}")));
                }
            };
            vars.insert(k.clone(), val);
        }
        for (k, v) in defaults {
            if vars.contains_key(k) {
                continue;
            }
            let r = {
                let sc = sx::Scope {
                    local: &vars,
                    options: &[],
                };
                sx::eval_text(sx::control_expr(v), &sc)
            };
            match r {
                Ok(x) => {
                    vars.insert(k.clone(), x);
                }
                Err(f) => {
                    return Err(err(
                        "sx:pp:expr",
                        format!("vars: default {k}={v}: {}", f.msg()),
                    ));
                }
            }
        }
        Ok(vars)
    }

    /// A SIMetrix element that needs a SIMPLIS primitive or an XSPICE code model:
    /// declined by name (fastspice has no PWL/event engine).
    fn sx_prim(&mut self, card: &ElemCard, env: usize) -> Result<(), LErr> {
        let lib = self.lib;
        let toks = self.cache.tokens(&card.text);
        let letter = card.text.chars().next().unwrap_or(' ').to_ascii_lowercase();
        let empty = std::collections::HashMap::new();
        if matches!(letter, 'v' | 'i')
            && let Some(kind) = toks.get(3)
            && kind.chars().all(|c| c.is_ascii_alphabetic() || c == '_')
            && toks.get(4).is_some_and(|t| kv(t).is_some())
            && !matches!(
                kind.to_ascii_lowercase().as_str(),
                "dc" | "ac" | "pulse" | "sin" | "sine" | "exp" | "pwl" | "sffm" | "am" | "tbl"
            )
        {
            // a SIMPLIS source kind with named parameters (`V1 a b SQU V1=0 V2=5 ...`)
            let kind = kind.to_ascii_lowercase();
            return Err(decline(
                format!("sx:prim:{kind}"),
                format!("{}: SIMPLIS source {kind} is not supported", toks[0]),
            ));
        }
        for t in toks.iter().skip(1) {
            // `MODEL=name` (A elements) names the model too
            let t = match kv(t) {
                Some((k, v)) if k.eq_ignore_ascii_case("model") => v,
                _ => t.as_str(),
            };
            if t.contains(['=', '{', '[', ']']) {
                continue;
            }
            let low = t.to_lowercase();
            let mut cur = Some(env);
            let mut def = None;
            while let Some(e) = cur {
                if let Some(&d) = self.own_models(e, &low).and_then(|d| d.last()) {
                    def = Some((d, e));
                    break;
                }
                cur = self.envs[e].parent;
            }
            let Some((d, e)) = def else { continue };
            let mut ty = lib.models[d].type_name.clone();
            if ty.contains('{') {
                // a type chosen by a preprocessor variable of the defining instance
                let sc = sx::Scope {
                    local: self.envs[e].sx.as_ref().unwrap_or(&empty),
                    options: &[],
                };
                ty = sx::substitute(&ty, &sc).0.to_lowercase();
            }
            if sx::is_simplis_primitive(&ty) {
                return Err(decline(
                    format!("sx:prim:{ty}"),
                    format!("{}: SIMPLIS primitive {ty} is not supported", toks[0]),
                ));
            }
            if letter == 'a' {
                return Err(decline(
                    format!("sx:xspice:{ty}"),
                    format!("{}: XSPICE code model {ty} is not supported", toks[0]),
                ));
            }
        }
        if let ('a', Some(last)) = (letter, toks.last()) {
            return Err(decline(
                "sx:xspice",
                format!(
                    "{}: no model {last} (include the library that has it)",
                    toks[0]
                ),
            ));
        }
        Ok(())
    }

    fn subckt_instance(
        &mut self,
        card: &ElemCard,
        env: usize,
        depth: u32,
    ) -> Result<Option<usize>, LErr> {
        // the last element's port terminals are not those of a part from a file on this line
        self.term_pending.clear();
        self.term_seq = 0;
        let lib = self.lib;
        let mut toks = self.cache.tokens(&card.text);
        if card.dialect == Dialect::Simetrix
            && toks
                .iter()
                .any(|t| t.to_ascii_lowercase().starts_with("pinnames:"))
        {
            // SIMetrix `pinnames: a b ...` (pin names for the schematic, no effect on the
            // circuit) up to the next `params:`/`vars:`
            let mut keep = Vec::with_capacity(toks.len());
            let mut skip = false;
            for t in toks.iter() {
                let tl = t.to_ascii_lowercase();
                if tl.starts_with("pinnames:") {
                    skip = true;
                    continue;
                }
                if tl.starts_with("params:") || tl.starts_with("vars:") {
                    skip = false;
                }
                if !skip {
                    keep.push(t.clone());
                }
            }
            toks = keep.into();
        }
        let named = |t: &String| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("subckt"));
        if card.dialect == Dialect::Simetrix
            && let Some(i) = toks.iter().position(named)
        {
            // `SUBCKT=name` is the word `name` after the nodes
            let (_, sub) = kv(&toks[i]).unwrap_or_default();
            let mut keep = toks.to_vec();
            keep[i] = sub.trim().to_string();
            toks = keep.into();
        }
        // `X1 a b "part.s2p" dc=open`: the file itself, unless something has this name
        if !lib.snps.is_empty()
            && let Some((c, line, i)) = snp::on_line(&toks, card.loc)
            && let name = line[i].to_lowercase()
            && self.find_subckt(env, &name).is_none()
            && self.file_part(env, &name, None)?.is_none()
            && let Some(at) = self.find_snp(env, &c.name)
        {
            if line.get(2).is_some_and(|t| i == 1 && snpports::is_named(t)) {
                self.elem_snp_named(&line, env, card.loc, at)?;
            } else {
                self.elem_snp(&line, i + 1, env, card.loc, at, snp::Form::X)?;
            }
            return Ok(None);
        }
        // `X1 BOARD VIN=(in,0) ..`: ports by name
        if let [_, b, p, ..] = &toks[..]
            && snpports::is_named(p)
        {
            let b = b.to_lowercase();
            if self.find_snp(env, &b).is_some()
                && let Some(FilePart::Snp(at)) =
                    self.file_part(env, &b, self.find_subckt(env, &b))?
            {
                self.elem_snp_named(&toks, env, card.loc, at)?;
                return Ok(None);
            }
        }
        let name = toks[0].to_lowercase();
        // subcircuit name = last bare token before `params:` or the first name=value
        let mut end = toks.len();
        for (i, t) in toks.iter().enumerate().skip(1) {
            let tl = t.to_ascii_lowercase();
            if tl.starts_with("params:")
                || tl.starts_with("vars:")
                || (card.dialect == Dialect::PSpice && tl.starts_with("text:"))
                || kv(t).is_some()
            {
                end = i;
                break;
            }
        }
        if end < 2 {
            return Err(err("syntax:elem:X", "X without a subcircuit name"));
        }
        let sname = toks[end - 1].to_lowercase();
        let nodes = &toks[1..end - 1];
        let stdlib = if card.dialect == Dialect::PSpice {
            lib.ps_stdlib
                .and_then(|s| lib.scopes[s].subckts.get(&sname).copied())
        } else {
            None
        };
        let found = self.find_subckt(env, &sname);
        if let Some(at) = self.file_part(env, &sname, found.or(stdlib))? {
            match at {
                FilePart::Snp(at) => {
                    self.elem_snp(&toks, end, env, card.loc, at, snp::Form::X)?;
                }
                FilePart::Ibis(c) => self.elem_ibis(&toks, end, c, env, card.loc)?,
            }
            return Ok(None);
        }
        if found.is_none() && stdlib.is_some() {
            self.ps_stdlib_used(&sname, card.loc);
        }
        let Some(sc) = found.or(stdlib) else {
            // no subcircuit: an X element whose model is a Verilog-A module
            // (`.model <name> <module>`, then `N` or `X` instances)
            if !lib.hdl.is_empty()
                && let Some(m) = self.find_model(env, &sname)?
                && self.va_module(m).is_some()
            {
                self.elem_va(&toks, env, card.loc, card.dialect.prefix(), 'X')?;
                return Ok(None);
            }
            return Err(self.unresolved(
                "lt:elem:X:unresolved",
                format!("subcircuit {sname} not found"),
            ));
        };
        let def = &lib.scopes[sc];
        if def.encrypted {
            return Err(decline(
                "lt:enc",
                format!("subcircuit {sname} is Cadence-encrypted (D19)"),
            ));
        }
        // LTspice drops surplus trailing node tokens equal to the subcircuit name (any case),
        // only down to the port count (`X1 a b DIV DIV`, a `.asc` symbol whose pin list repeats
        // the model name; LTspice 17.2.4 probes devprobe/x_name1..12, backlog C10): `X1 a DIV DIV
        // DIV` keeps node DIV on the last port, `X1 a DIV b DIV` is still a port mismatch.
        let mut nodes = nodes;
        while nodes.len() > def.ports.len()
            && nodes.last().is_some_and(|t| t.eq_ignore_ascii_case(&sname))
        {
            nodes = &nodes[..nodes.len() - 1];
            self.diags.feature("lt:elem:X:name-repeat");
        }
        // the last nodes may be left out when the PSpice file gives them a default
        let left = def.ports.len().saturating_sub(nodes.len());
        if nodes.len() > def.ports.len() || left > def.optional.len() {
            let or = match def.optional.len() {
                0 => String::new(),
                n => format!(", the last {n} optional"),
            };
            return Err(err(
                "lt:elem:X:ports",
                format!(
                    "{name}: {} nodes given, subcircuit {sname} has {} ports{or}",
                    nodes.len(),
                    def.ports.len()
                ),
            ));
        }
        if depth > 200 {
            return Err(err(
                "lt:subckt:recursive",
                format!("subcircuit nesting deeper than 200 at {sname}"),
            ));
        }
        self.diags
            .feature(format!("{}:elem:X", card.dialect.prefix()));
        let mut ports = HashMap::default();
        let path = cat(&self.envs[env].prefix, &name);
        let mut x_ports = Vec::with_capacity(def.ports.len());
        let mut port_tags = HashMap::default();
        let base = self.x_ports.len() as u32;
        for (i, (p, n)) in def.ports.iter().zip(nodes).enumerate() {
            let outer = self.node_name(env, n);
            x_ports.push((path.clone(), p.to_lowercase(), outer.clone()));
            let mut tags = vec![base + i as u32];
            if let Some(up) = self.envs[env].port_tags.get(&n.to_lowercase()) {
                tags.extend_from_slice(up);
            }
            port_tags.insert(p.clone(), tags);
            ports.insert(p.clone(), outer);
        }
        for (i, p) in def.ports.iter().enumerate().skip(nodes.len()) {
            // only a default that is the same node everywhere: 0, a .GLOBAL one, `$G_...`
            let n = def.optional[i + def.optional.len() - def.ports.len()].to_lowercase();
            let outer = self.node_name(0, &n);
            if outer != "0" && !self.globals.contains(&n) && !n.starts_with("$g_") {
                return Err(decline(
                    "ps:subckt:optional-local",
                    format!(
                        "{name}: the default node {n} of port {p} of {sname} is not global; give the \
                         node on the X line"
                    ),
                ));
            }
            x_ports.push((path.clone(), p.to_lowercase(), outer.clone()));
            port_tags.insert(p.clone(), vec![base + i as u32]);
            ports.insert(p.clone(), outer);
        }
        let mut overrides = HashMap::default();
        // `a = 24, b=1k`: a comma separates parameters (the tokenizer glues `a=24,` to the next
        // token as a value list); split where every part after the first is `name=value`
        // (LTspice examples LTP8800-1A, AD5423; probe fe2/elem/x_comma)
        // A bare token continues the value before it; a token starting with `*` ends the list
        // (LTspice 17.2.4, `lex::glue_param_list`). A SIMetrix X line keeps the unglued
        // token list (its own `vars:` reading; the glue is an LTspice rule).
        // `vars:` on the X line of an LTspice deck is read the same way
        let sxd = card.dialect == Dialect::Simetrix
            || (toks[end..].iter()).any(|t| t.to_ascii_lowercase().starts_with("vars:"));
        let (glued, ignored) = if sxd {
            (toks[end..].to_vec(), &toks[toks.len()..])
        } else {
            glue_param_list(&toks[end..])
        };
        if !ignored.is_empty() {
            self.diags.push(
                Severity::Warning,
                "lt:elem:X:param-tail-ignored",
                Some(card.loc),
                format!(
                    "{name}: `{}` ignored (LTspice ends the parameter list at a token starting with `*`)",
                    ignored.join(" ")
                ),
            );
        }
        let mut ptoks: Vec<String> = Vec::with_capacity(glued.len());
        for t in &glued {
            let parts = split_top(t, ',');
            if kv(t).is_some()
                && parts.len() > 1
                && parts[1..].iter().all(|p| p.is_empty() || kv(p).is_some())
            {
                ptoks.extend(parts.into_iter().filter(|p| !p.is_empty()));
            } else {
                ptoks.push(t.clone());
            }
        }
        // SIMetrix `vars:` values for a body with a preprocessor program
        let mut sx_given: Vec<(String, String)> = Vec::new();
        let mut in_vars = false;
        let mut in_text = false;
        for t in &ptoks {
            let tl = t.to_ascii_lowercase();
            if card.dialect == Dialect::PSpice {
                // `TEXT: NAME="..."`: names of files and tables, used by digital parts only
                in_text = tl.starts_with("text:") || in_text && !tl.starts_with("params:");
                if in_text {
                    continue;
                }
            }
            let t2 = if tl.starts_with("params:") {
                in_vars = false;
                &t[7..]
            } else if sxd && tl.starts_with("vars:") {
                in_vars = true;
                &t[5..]
            } else {
                t.as_str()
            };
            if t2.is_empty() {
                continue;
            }
            let Some((k, v)) = kv(t2) else {
                return Err(err(
                    "syntax:elem:X",
                    format!("unexpected token {t} in subcircuit parameters"),
                ));
            };
            let key = k.to_ascii_lowercase();
            // without `vars:`: what is no parameter of the subcircuit is one of its variables
            let is_param =
                || def.defaults.iter().any(|(d, _)| *d == key) || def.params.contains_key(&key);
            if def.sx.is_some() && (in_vars || !is_param()) {
                sx_given.push((key, v.to_string()));
                continue;
            }
            // a parameter of the subcircuit: a `params:` default or a `.param` of its body,
            // which the instance value overrides too (no notice for the latter), or a word
            // of one of its elements that has no value without it (a block of a schematic declares
            // nothing); with a `.param` outside, the instance hides that one: worth a notice
            let used = |c: &ElemCard| {
                let word = |t: &str| {
                    t.split(|c: char| !c.is_alphanumeric() && c != '_')
                        .any(|w| w.eq_ignore_ascii_case(k))
                };
                // without the element's own name and its nodes
                let nodes = match c.text.chars().next().map(|c| c.to_ascii_lowercase()) {
                    Some('x') => usize::MAX - 1,
                    Some('e' | 'g' | 's' | 't' | 'o' | 'a') => 4,
                    Some('q' | 'j' | 'm' | 'z' | 'w') => 3,
                    _ => 2,
                };
                let value = c.text.find(['{', '\'', '=']).unwrap_or(c.text.len());
                word(&c.text[value..])
                    || (c.text[..value].split_whitespace().skip(nodes + 1)).any(word)
            };
            let outside = || {
                let mut up = def.parent;
                while let Some(s) = up {
                    if lib.scopes[s].params.contains_key(&key) {
                        return true;
                    }
                    up = lib.scopes[s].parent;
                }
                false
            };
            if !def.defaults.iter().any(|(d, _)| *d == key)
                && !def.params.contains_key(&key)
                && (outside() || !def.elems.iter().any(used))
            {
                self.diags.push(
                    Severity::Warning,
                    "lt:elem:X:unknown-param",
                    Some(card.loc),
                    format!("{name}: {sname} has no parameter {k}"),
                );
            }
            let v = &*self.vary_x(&path, &key, v, env)?;
            let mut id = self.eval_text(v, env, PARAM)?;
            // a computed value reaches the subcircuit as 15-digit text read with the expression
            // parser; a plain literal keeps its exact reading (probe parity/sub_where X1, X2)
            if si_value(v.trim()).is_none() {
                if let Some(x) = self.pool.get_const(id) {
                    id = self.pool.konst(round15(x, false));
                }
            }
            overrides.insert(key, id);
        }
        for (key, v) in self.vary_x_end(&path, def)? {
            let id = self.eval_text(&v, env, PARAM)?;
            overrides.insert(key, id);
        }
        if !overrides.is_empty() {
            self.diags.feature("lt:elem:X:params");
        }
        let sx_vars = match &def.sx {
            Some(_) => {
                let a = self.sx_args(&sx_given, &def.sx_vars, env)?;
                let mut keys: Vec<&String> = a.keys().collect();
                keys.sort_unstable();
                for k in keys {
                    if let sx::Val::Num(x) = a[k] {
                        let id = self.pool.konst(x);
                        overrides.entry(k.clone()).or_insert(id);
                    }
                }
                Some(a)
            }
            None => None,
        };
        // lexical parent: the env of the scope where the subcircuit is defined, found on the
        // current env's lexical chain
        let def_parent = def.parent.unwrap_or(0);
        let mut parent = Some(env);
        while let Some(p) = parent {
            if self.envs[p].scope == def_parent {
                break;
            }
            parent = self.envs[p].parent;
        }
        let parent = parent.unwrap_or(0);
        let prefix = format!("{}{}.", self.envs[env].prefix, name);
        self.port_terms
            .resize(self.x_ports.len() + x_ports.len(), Vec::new());
        self.x_ports.extend(x_ports);
        self.envs.push(Env {
            scope: sc,
            key: self.cur_key.clone(),
            parent: Some(parent),
            caller: Some(env),
            prefix,
            ports,
            port_tags,
            overrides,
            memo: HashMap::default(),
            busy: HashSet::default(),
            dialect: def.dialect,
            sx: sx_vars,
            sx_models: HashMap::default(),
            sx_params: HashMap::default(),
        });
        Ok(Some(self.envs.len() - 1))
    }

    // ------------------------------------------------------------------ elements

    fn element(&mut self, card: &ElemCard, env: usize) -> Result<(), LErr> {
        // port-tagged terminals of an earlier card that pushed no instance (declined) are stale
        self.term_pending.clear();
        self.term_seq = 0;
        if card.text.starts_with('.') && card.dialect != Dialect::Simetrix {
            // a `.machine` block (library.rs keeps it as one card)
            return self.elem_machine(card, env);
        }
        let lowered;
        let card = if card.dialect == Dialect::Simetrix {
            let Some(text) = self.simplis(card, env)? else {
                return Ok(());
            };
            lowered = ElemCard {
                text,
                ..card.clone()
            };
            self.sx_prim(&lowered, env)?;
            &lowered
        } else if card.loc.file != 0
            && card.text.starts_with(['L', 'l'])
            && card.text.to_ascii_lowercase().contains("icmode")
            && let Some(text) = self.simplis(card, env)?
        {
            // `ICMODE=` is SIMetrix's word: its coil, in a library without any other mark
            lowered = ElemCard {
                text,
                ..card.clone()
            };
            &lowered
        } else {
            card
        };
        let letter = card.text.chars().next().unwrap_or(' ').to_ascii_lowercase();
        // PSpice node groups `(n+,n-)` (probes fe/np_*): read as plain node fields
        let max_nodes = match letter {
            'e' | 'g' | 's' | 'm' | 'q' => 4,
            'j' | 'z' => 3,
            'r' | 'c' | 'l' | 'd' | 'w' => 2,
            _ => 0,
        };
        let expanded;
        let card = match expand_node_groups(&card.text, max_nodes) {
            Some(text) => {
                self.diags
                    .feature(format!("{}:elem:node-group", card.dialect.prefix()));
                expanded = ElemCard {
                    text,
                    loc: card.loc,
                    dialect: card.dialect,
                };
                &expanded
            }
            None => card,
        };
        let toks = self.cache.tokens(&card.text);
        let name = cat(&self.envs[env].prefix, &toks[0].to_lowercase());
        let toks = self.vary_card(&name, letter, toks, env)?;
        let dp = card.dialect.prefix();
        let upper = letter.to_ascii_uppercase();
        self.diags.feature(format!("{dp}:elem:{upper}"));
        let need = |n: usize| -> Result<(), LErr> {
            if toks.len() < n {
                Err(err(
                    format!("syntax:elem:{upper}"),
                    format!("{} needs at least {} fields", toks[0], n),
                ))
            } else {
                Ok(())
            }
        };
        let loc = card.loc;
        self.cur_letter = letter;
        match letter {
            'r' => {
                need(3)?;
                if toks.len() > 4
                    && self.envs[env].dialect != Dialect::Ngspice
                    && let Some((t, n)) = r_value_tc(&toks)
                {
                    let tc2 = (n == 3).then(|| format!(", TC2 {}", toks[5]));
                    self.diags.push(
                        Severity::Warning,
                        "lt:elem:R:value-tc1-tc2",
                        Some(loc),
                        format!(
                            "{name}: {} numbers read as value {}, TC1 {}{} (LTspice 26 refuses \
                             the line); TC=tc1,tc2 is the clear form",
                            if n == 3 { "three" } else { "two" },
                            toks[3],
                            toks[4],
                            tc2.unwrap_or_default()
                        ),
                    );
                    return self.elem_rcl(&t, &name, env, loc, 'r', dp);
                }
                self.elem_rcl(&toks, &name, env, loc, 'r', dp)
            }
            'c' | 'l' => {
                need(3)?;
                self.elem_rcl(&toks, &name, env, loc, letter, dp)
            }
            'k' => {
                need(4)?;
                let mut i = self.inst(name, InstKind::Mutual, vec![], loc);
                let k = self.vary_main(&i.name, &toks[toks.len() - 1], env)?;
                let k = self.eval_value(&k, env)?;
                i.params.push(Param {
                    key: "k".into(),
                    value: k,
                });
                let ls: Vec<String> = toks[1..toks.len() - 1]
                    .iter()
                    .map(|t| cat(&self.envs[env].prefix, &t.to_lowercase()))
                    .collect();
                let id = self.push(i)?;
                self.pending_controls.push((id, ls, loc));
                Ok(())
            }
            'v' | 'i' => {
                need(3)?;
                if letter == 'v'
                    && let Some(r) = self.elem_portnum(&toks, &name, env, loc, dp)
                {
                    return r;
                }
                self.elem_source(&toks, &name, env, loc, letter, dp)
            }
            '@' => {
                need(3)?;
                self.elem_fra(&toks, &name, env, loc)
            }
            'e' | 'g' => {
                need(4)?;
                self.elem_eg(card, &toks, &name, env, loc, letter, dp)
            }
            'f' | 'h' => {
                need(4)?;
                self.elem_fh(&toks, &name, env, loc, letter, dp)
            }
            'b' => {
                need(4)?;
                self.elem_b(card, &toks, &name, env, loc, dp)
            }
            'n' => self.elem_va(&toks, env, loc, dp, 'N'),
            'o' => {
                need(6)?;
                self.elem_ltra(&toks, &name, env, loc)
            }
            'w' if Self::is_line(&toks) => self.elem_line(&toks, &name, env, loc, dp),
            'd' | 's' | 'w' | 'm' | 'q' | 'j' | 'z' => {
                self.elem_semi(&toks, &name, env, loc, letter, dp)
            }
            't' => {
                need(5)?;
                let terms: Vec<u32> = toks[1..5].iter().map(|n| self.term(env, n)).collect();
                let mut i = self.inst(name, InstKind::TLine, terms, loc);
                self.kv_params(&mut i, &toks[5..], env, dp, 'T')?;
                self.push(i)?;
                Ok(())
            }
            'a' => {
                need(10)?;
                let terms: Vec<u32> = toks[1..9].iter().map(|n| self.term(env, n)).collect();
                let mut typ = toks[9].to_lowercase();
                // plain copies of LTspice's encrypted models replace LTspice-internal type names
                // by masked bytes: never guess what they are. The one masked type
                // name in the plain models (six equal masked bytes, read as latin-1) is the PWM
                // latch
                // it goes to fs-dev as `pwmlatch` (LTspice refuses every
                // plain-text form of it, so `pwmlatch` typed in a deck stays refused below).
                let masked_latch = typ == "\u{fd}\u{fd}\u{fd}\u{fd}\u{fd}\u{fd}";
                if masked_latch {
                    self.diags.feature("lt:adev:hidden");
                    typ = ADEV_PWMLATCH.to_string();
                } else if !typ.is_ascii() {
                    self.diags.feature("lt:adev:hidden");
                    return Err(decline(
                        "lt:adev:hidden",
                        "A-device type name is not readable (non-ASCII bytes: an LTspice-internal \
                         type hidden in a plain model copy)",
                    ));
                } else {
                    self.diags
                        .feature(format!("lt:adev:{}", typ.to_uppercase()));
                }
                // types some fs-dev kind implements (one line per type); every other type is
                // refused here so a deck reports all of its A-device keys
                if !masked_latch && !ADEV_TYPES.contains(&typ.as_str()) {
                    return Err(decline(
                        format!("lt:adev:{}", typ.to_uppercase()),
                        format!("A-device type {} is not supported", typ.to_uppercase()),
                    ));
                }
                let mut i = self.inst(name, InstKind::LtADevice, terms, loc);
                i.params.push(Param {
                    key: "type".into(),
                    value: Value::Str(typ),
                });
                self.adev_params(&mut i, &toks[10..], env)?;
                self.push(i)?;
                Ok(())
            }
            // latin-1 letters: LTspice 17.2.4 knows two of them as element types (`Å`/`å` and
            // `Ö`/`ö`: undocumented devices; `Ö1 p q 0 p 0 Gm1=1m Ibias=1m` runs and draws
            // current, two nodes are "Too few nodes"); every other byte 0x80-0xFF is its fatal
            // "Unknown SPICE device type" (probes tests/decks/front/fe2/elem/ch_*, cs_*)
            'å' | 'Å' | 'ö' | 'Ö' => {
                let up = upper_latin1(letter);
                Err(decline(
                    format!("{dp}:elem:{up}"),
                    format!(
                        "element type {up} is an undocumented LTspice-internal device ({})",
                        toks[0]
                    ),
                ))
            }
            c if !c.is_ascii() => {
                let up = upper_latin1(c);
                Err(err(
                    format!("{dp}:elem:{up}"),
                    format!(
                        "unknown element type {up} ({}; LTspice: Unknown SPICE device type)",
                        toks[0]
                    ),
                ))
            }
            _ => {
                if letter == 'y' && toks[0].eq_ignore_ascii_case("ylin") {
                    return self.elem_ylin(&toks, env, loc);
                }
                if letter == 'u'
                    && let Some((h, scope)) = self.laplace_model(&toks, env)
                {
                    return self.elem_laplace_u(&toks, &name, env, loc, &h, scope);
                }
                if letter == 'p'
                    && let Some(r) = self.elem_port(&toks, &name, env, loc, dp)
                {
                    return r;
                }
                if letter == 'p'
                    && let Some(r) = self.elem_cpl(&toks, &name, env, loc)
                {
                    return r;
                }
                Err(decline(
                    format!("{dp}:elem:{upper}"),
                    format!("element type {upper} is not supported ({})", toks[0]),
                ))
            }
        }
    }

    /// A-device parameters. Items are separated by blanks or by commas at bracket
    /// depth 0 (`G = 1, Vhigh = 5`). Forms, as IR params with lower-case keys:
    /// - `key=value` folded in the parameter context: `Num` (the 15-digit hand-over of other
    ///   instance values) or `List`;
    /// - `key=expr` that reads the circuit (`Powerup=V(5,3)>3`, `Ibuck=I(R9)-I(I1)`): the
    ///   run-time expression, `Expr`;
    /// - `key=word` naming no parameter (`EAclk=A26`, another instance): `Str` of the word in the
    ///   instance's scope (`<prefix><word>`, lower case);
    /// - noise-only keys (`en enk in ink incm incmk`) whose value reads `freq`, and the OTA's
    ///   `ibuck` whose value names device pin currents (`Ibuck=I7(A6)`): `Str` of
    ///   the raw text (the kind decides; both are measured no-ops in `.op`/`.tran`); a noise
    ///   value with blanks around operators (`en=16n + 50f*freq`) continues over the items that
    ///   follow an operator or start with one;
    /// - `table(...)` / `tbl(...)`: key `table`, a `List` of numbers (instance-value reading);
    /// - a bare word: a flag, `Num(1)`.
    ///
    /// The fs-dev kinds refuse every key and value form they do not implement.
    fn adev_params(
        &mut self,
        inst: &mut Instance,
        toks: &[String],
        env: usize,
    ) -> Result<(), LErr> {
        let mut items: Vec<String> = Vec::new();
        for t in toks {
            for p in split_top(t, ',') {
                if !p.is_empty() {
                    items.push(p);
                }
            }
        }
        // a noise-only value written with blanks around operators continues over the next item
        // (`en=16n + 50f*freq`, `en= 1n + 128n/ (1.1+ ...)`): text only, so the
        // join cannot change a simulated value
        let mut joined: Vec<String> = Vec::with_capacity(items.len());
        for p in items {
            let ops = ['+', '-', '*', '/', '^'];
            let cont = joined.last().is_some_and(|l: &String| {
                kv(l).is_some_and(|(k, v)| {
                    matches!(
                        k.to_ascii_lowercase().as_str(),
                        "en" | "enk" | "in" | "ink" | "incm" | "incmk"
                    ) && (v.trim_end().ends_with(ops) || p.starts_with(ops))
                })
            });
            match joined.last_mut() {
                Some(l) if cont => {
                    l.push(' ');
                    l.push_str(&p);
                }
                _ => joined.push(p),
            }
        }
        let items = adev_regroup(joined);
        let typ = inst
            .params
            .iter()
            .find(|p| p.key == "type")
            .and_then(|p| match &p.value {
                Value::Str(s) => Some(s.clone()),
                _ => None,
            })
            .unwrap_or_default();
        // a number right after a bare `table(..)` / `tbl(..)` (or after such a continuation)
        let mut after_table = false;
        for (ix, t) in items.iter().enumerate() {
            let prev_table = std::mem::take(&mut after_table);
            // a number standing alone (probes pa/pb, LTspice
            // 17.2.4, every type it knows): directly after the type (`VARISTOR 1`,
            // `OTA 200m Iout=2`, `BUF 0.37 Vhigh=5`) it is ignored (the same outputs as without
            // it); after a bare table list it continues the list (`DAC5 table(100 200) 0.37`
            // selects 0.37 for word 2; `VARISTOR table(-2 -1 0 0 2 1) 0.37` is LTspice's
            // odd-count fatal); anywhere else LTspice stops with `Unknown parameter`
            if is_number_item(t) {
                if ix == 0 {
                    self.diags.feature("lt:elem:A:positional");
                    continue;
                }
                if prev_table {
                    let x = self.eval_inst_num(t, env)?;
                    if let Some(Param {
                        value: Value::List(l),
                        ..
                    }) = inst.params.last_mut()
                    {
                        self.diags.feature("lt:elem:A:table-cont");
                        l.push(Value::Num(x));
                        after_table = true;
                        continue;
                    }
                }
                return Err(decline(
                    "lt:adev:positional",
                    format!(
                        "A-device {}: value {t} without a parameter name after other parameters \
                         (LTspice 17.2.4: fatal \"Unknown parameter\")",
                        typ.to_uppercase()
                    ),
                ));
            }
            // a parenthesized value list (`tbl=(0,1u 1,2u)`, `G=table(0 4u 0.5 4u)`): LTspice
            // reads it as a table (probe pb: `G=table(..)` and `tbl=(..)` give the
            // same OTA currents); a `List` of the numbers under the key as written, which the
            // kinds refuse or read
            if let Some((k, v)) = kv(t) {
                let key = k.to_ascii_lowercase();
                if let Some(l) = self.adev_list(&key, v, env)? {
                    self.diags.feature(format!("lt:elem:A:{key}"));
                    inst.params.push(Param {
                        key: key.into(),
                        value: Value::List(l),
                    });
                    continue;
                }
            }
            let low = t.to_ascii_lowercase();
            if let Some((k, v)) = kv(t) {
                let key = k.to_ascii_lowercase();
                self.diags.feature(format!("lt:elem:A:{key}"));
                // the OTA's `ibuck` is kept as text: read as an expression, its pin currents
                // would add sense elements for a value the kind ignores
                let rng = self.cache.rng.clone();
                let value = match if key == "ibuck" {
                    Ok(Value::Str(v.trim().to_string()))
                } else {
                    self.eval_value(v, env)
                } {
                    Ok(value) => value,
                    Err(e) => {
                        let word = v.trim();
                        let bare = !word.is_empty()
                            && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            && word.starts_with(|c: char| c.is_ascii_alphabetic());
                        if bare && si_value(word).is_none() {
                            Value::Str(format!(
                                "{}{}",
                                self.envs[env].prefix,
                                word.to_ascii_lowercase()
                            ))
                        } else {
                            // the failed attempt's random samples are not used
                            self.cache.rng = rng;
                            match self.eval_text(v, env, RUNTIME) {
                                Ok(id) => self.to_value(id),
                                Err(_)
                                    if matches!(
                                        key.as_str(),
                                        "en" | "enk" | "in" | "ink" | "incm" | "incmk"
                                    ) =>
                                {
                                    Value::Str(word.to_string())
                                }
                                Err(_) => return Err(e),
                            }
                        }
                    }
                };
                inst.params.push(Param {
                    key: key.into(),
                    value,
                });
            } else if (low.starts_with("table(") || low.starts_with("tbl(")) && low.ends_with(')') {
                self.diags.feature("lt:elem:A:table");
                let inner = &t[t.find('(').map_or(0, |i| i + 1)..t.len() - 1];
                let mut l = Vec::new();
                for part in split_top(inner, ',') {
                    for x in split_tokens(&part) {
                        l.push(Value::Num(self.eval_inst_num(&x, env)?));
                    }
                }
                inst.params.push(Param {
                    key: "table".into(),
                    value: Value::List(l),
                });
                after_table = true;
            } else if low.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                && low.starts_with(|c: char| c.is_ascii_alphabetic())
            {
                self.diags.feature(format!("lt:elem:A:{low}"));
                inst.params.push(Param {
                    key: low.into(),
                    value: Value::Num(1.0),
                });
            } else {
                return Err(err("syntax:elem:A", format!("unexpected token {t}")));
            }
        }
        Ok(())
    }

    /// An A-device value that is a table list: `table(...)` / `tbl(...)` (any key), or a bare
    /// `(...)` under the keys `tbl` / `table`, holding at least two items separated by commas
    /// and/or blanks that all read as constant numbers (instance-value reading). `None` leaves
    /// the value to the expression path (`table(V(a),...)` stays a run-time expression).
    fn adev_list(&mut self, key: &str, v: &str, env: usize) -> Result<Option<Vec<Value>>, LErr> {
        let s = v.trim();
        let low = s.to_ascii_lowercase();
        let rest = if let Some(r) = low.strip_prefix("table") {
            &s[s.len() - r.len()..]
        } else if let Some(r) = low.strip_prefix("tbl") {
            &s[s.len() - r.len()..]
        } else if matches!(key, "tbl" | "table") {
            s
        } else {
            return Ok(None);
        };
        let rest = rest.trim_start();
        if !rest.starts_with('(') || !rest.ends_with(')') {
            return Ok(None);
        }
        // the first `(` must close at the end (`(a)*(b)` is an expression)
        let mut depth = 0i32;
        for (i, c) in rest.char_indices() {
            match c {
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 && i + 1 != rest.len() {
                        return Ok(None);
                    }
                }
                _ => {}
            }
        }
        let inner = &rest[1..rest.len() - 1];
        let parts: Vec<String> = split_top(inner, ',')
            .iter()
            .flat_map(|p| split_tokens(p))
            .collect();
        if parts.len() < 2 {
            return Ok(None);
        }
        let rng = self.cache.rng.clone();
        let mut l = Vec::with_capacity(parts.len());
        for x in &parts {
            match self.eval_inst_num(x, env) {
                Ok(n) => l.push(Value::Num(n)),
                Err(_) => {
                    self.cache.rng = rng;
                    return Ok(None);
                }
            }
        }
        Ok(Some(l))
    }

    /// Generic `key=value` / flag parameters; `m` and `temp` go to the instance fields.
    /// The `.hdl` module a model's type names (case-insensitive; the first `.hdl` file and
    /// module in card order wins): (module name as written, port count).
    fn va_module(&self, m: ModelId) -> Option<(String, usize)> {
        let ty = &self.models[m as usize].type_name;
        self.lib.hdl.iter().find_map(|h| {
            h.modules
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(ty))
                .cloned()
        })
    }

    /// A Verilog-A instance: `N<name> n1 .. nk <model> [k=v ..]` (also `X` with a model
    /// instead of a subcircuit). The model is the last bare token before the first `k=v`;
    /// the nodes before it are the module ports in header order.
    fn elem_va(
        &mut self,
        toks: &[String],
        env: usize,
        loc: SrcLoc,
        dp: &str,
        letter: char,
    ) -> Result<(), LErr> {
        // `X1 a b mod params: p=1`: the `params:` marker carries no meaning here
        let toks: Vec<String> = toks
            .iter()
            .filter(|t| !t.eq_ignore_ascii_case("params:"))
            .cloned()
            .collect();
        let toks = toks.as_slice();
        let name = cat(&self.envs[env].prefix, &toks[0].to_lowercase());
        let end = toks
            .iter()
            .skip(1)
            .position(|t| kv(t).is_some())
            .map_or(toks.len(), |i| i + 1);
        if end < 3 {
            return Err(err(
                format!("syntax:elem:{letter}"),
                format!("{} needs nodes and a model", toks[0]),
            ));
        }
        let mname = &toks[end - 1];
        let Some(m) = self.find_model(env, mname)? else {
            return Err(self.unresolved(
                format!("{dp}:elem:{letter}:model"),
                format!("model {mname} not found"),
            ));
        };
        let Some((module, nports)) = self.va_module(m) else {
            return Err(err(
                "va:elem:module",
                format!(
                    "model {mname} has type {} which is no module of a .hdl file",
                    self.models[m as usize].type_name
                ),
            ));
        };
        let nodes = &toks[1..end - 1];
        if nodes.len() != nports {
            return Err(err(
                "va:elem:ports",
                format!(
                    "{}: module {module} has {nports} ports, {} nodes given",
                    toks[0],
                    nodes.len()
                ),
            ));
        }
        self.diags.feature(format!("va:elem:{letter}"));
        let terms: Vec<u32> = nodes.iter().map(|n| self.term(env, n)).collect();
        let mut i = self.inst(name, InstKind::Va, terms, loc);
        i.model = Some(m);
        self.kv_params(&mut i, &toks[end..], env, "va", letter)?;
        self.push(i)?;
        Ok(())
    }

    fn kv_params(
        &mut self,
        inst: &mut Instance,
        toks: &[String],
        env: usize,
        dp: &str,
        letter: char,
    ) -> Result<(), LErr> {
        for t in toks {
            match kv(t) {
                Some((k, v)) => {
                    let key = k.to_ascii_lowercase();
                    self.diags.feature(format!("{dp}:elem:{letter}:{key}"));
                    match key.as_str() {
                        "m" => inst.m = self.eval_num(v, env)?,
                        "temp" => inst.temp = Some(self.eval_num(v, env)?),
                        _ => {
                            let value = self.eval_value(v, env)?;
                            inst.params.push(Param {
                                key: key.into(),
                                value,
                            });
                        }
                    }
                }
                None => {
                    let key = t.to_ascii_lowercase();
                    if key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && key.starts_with(|c: char| c.is_ascii_alphabetic())
                    {
                        self.diags.feature(format!("{dp}:elem:{letter}:{key}"));
                        inst.params.push(Param {
                            key: key.into(),
                            value: Value::Num(1.0),
                        });
                    } else {
                        return Err(err(
                            format!("syntax:elem:{letter}"),
                            format!("unexpected token {t}"),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    /// The body of `env` has a source written with `cur=`, `vol=` or `chg=` (the IBIS-ISS way):
    /// there a bare name as a value is a parameter.
    fn keyed_sources(&self, env: usize) -> bool {
        (self.lib.scopes[self.envs[env].scope].elems.iter()).any(|c| {
            c.text.starts_with(['e', 'E', 'g', 'G'])
                && keyed_expr(after_tokens(&c.text, 3), &["cur", "vol", "chg"]).is_some()
        })
    }

    /// `ICMODE=` of a C or L (SIMetrix files). 0: `IC=` holds only with `uic`
    /// ([`Self::icmode_ic`]). The value may ask which analysis runs (`ANALYSIS`, 1 to 6), with
    /// `&&` and `||`; anything but 0 in all of them is refused.
    fn icmode(&mut self, name: &str, v: &str, env: usize, up: char) -> Result<(), LErr> {
        if self.by_analysis(v, env)? != [0.0; 6] {
            return Err(decline(
                format!("lt:elem:{up}:icmode"),
                format!("{name}: ICMODE= is not 0; only ICMODE=0 (IC= with uic) is supported"),
            ));
        }
        self.icmode0.insert(name.to_string());
        Ok(())
    }

    /// The value of `v` with each `ANALYSIS`, 1 to 6.
    fn by_analysis(&mut self, v: &str, env: usize) -> Result<[f64; 6], LErr> {
        let mut on = [0.0; 6];
        for (k, x) in on.iter_mut().enumerate() {
            self.analysis = Some(k as f64 + 1.0);
            let r = self.eval_num(v, env);
            self.analysis = None;
            *x = r?;
        }
        Ok(on)
    }

    /// The initial conditions of [`Self::icmode`]: without `uic` they do nothing. Those of other
    /// SIMetrix files are the start of a `.tran`; the makers' coils have `IC=0` by default, which
    /// must not stop the current of an operating point (SX-2).
    fn icmode_ic(&mut self, c: &Circuit) {
        let uic = with_uic(c);
        // the search of `.pop` is a transient, also when the answer is an `.ac`
        let tran =
            c.pop.is_some() || (c.analyses.iter()).any(|a| matches!(a, Analysis::Tran { .. }));
        if uic || tran && self.icmode0.is_empty() || self.icmode0.len() + self.sx_ic.len() == 0 {
            return;
        }
        for inst in &mut self.insts {
            let n = inst.name.as_str();
            if self.icmode0.contains(n) || !tran && self.sx_ic.contains(n) {
                inst.params.retain(|p| p.key != "ic");
            }
        }
    }

    fn elem_rcl(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
    ) -> Result<(), LErr> {
        let up = letter.to_ascii_uppercase();
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        let mut value: Option<(String, bool)> = None; // (text, given as key=)
        let mut model: Option<ModelId> = None;
        let mut model_after = false; // the model name follows the value
        let mut rest: Vec<String> = Vec::new();
        let mut para: Vec<(String, String)> = Vec::new();
        let mut charge: Option<String> = None;
        // `R=` expressions continue over the following words up to the next `key=` (LTspice
        // probes fe2/expr/rs_const, rs_space_eq, rs_behav, rs_behav2, rs_tail)
        let mut r_expr = false;
        // `tc = a b c d`: blank-separated values after `tc=` continue its list (LTspice 17.2.4,
        // probes fe2/elem/rm_tc_list4, rm_tc_list2sp, rm_tc_list_neg, rm_tc_list_par)
        let mut tc_at: Option<usize> = None;
        // `AC 5k` / `ac=5k`: the resistance of the AC analyses; DC and transient use the value
        // (probes rm_ac, rm_ac_eq, rm_ac_tran)
        let mut ac_next = false;
        let mut has_ac = false;
        // capacitor `xN` after the value (the schematic's parallel count): LTspice reads the
        // first such word as `m=N` at its place, so the last of it and `m=` wins; a second `xN`,
        // `x0`, `x1.5` and `xN` on R/L are "Unknown parameter" for LTspice (probes
        // front/coverage/cx_tran, cx_prec, cx_r, cx_l) and stay unknown here
        let mut c_mult_seen = false;
        for (at, t) in toks.iter().enumerate().skip(3) {
            if letter == 'c' && value.is_some() && !c_mult_seen && kv(t).is_none() {
                if let Some(n) = cap_parallel_count(t) {
                    c_mult_seen = true;
                    self.diags.feature(format!("{dp}:elem:C:xN"));
                    rest.push(format!("m={n}"));
                    continue;
                }
            }
            if ac_next {
                ac_next = false;
                has_ac = true;
                continue;
            }
            if r_expr && kv(t).is_none() {
                if let Some((v, _)) = value.as_mut() {
                    v.push(' ');
                    v.push_str(t);
                    continue;
                }
            }
            r_expr = false;
            if let Some((k, v)) = kv(t) {
                let key = k.to_ascii_lowercase();
                tc_at = None;
                // schematic attributes LTspice ignores (probe fe2/expr/mf_lc: bitwise equal
                // to mf_lc_ref without them; R tol/pwr and C MTBF/ppPkg: probes decl1/r_tol,
                // c_mtbf, c_pppkg bitwise equal to r_plain, c_plain, c_pppkg_ref, also with
                // ppPkg=2; LTspice rejects `tol` on a C and `ppPkg` on an L or R as "Unknown
                // parameter", so those stay declined)
                let meta = match letter {
                    'l' => matches!(key.as_str(), "ipk" | "mfg" | "pn" | "type"),
                    'c' => matches!(
                        key.as_str(),
                        "v" | "irms" | "mfg" | "pn" | "type" | "mtbf" | "pppkg"
                    ),
                    'r' => matches!(key.as_str(), "tol" | "pwr" | "mfg" | "pn"),
                    _ => false,
                };
                if meta {
                    self.diags.feature(format!("{dp}:elem:{up}:meta:{key}"));
                    continue;
                }
                match (letter, key.as_str()) {
                    ('r', "r") if value.is_none() => {
                        value = Some((v.to_string(), true));
                        r_expr = true;
                    }
                    ('c', "c") | ('l', "l") if value.is_none() => {
                        value = Some((v.to_string(), true))
                    }
                    ('c', "q") | ('l', "flux") => charge = Some(v.to_string()),
                    (_, "rser" | "lser" | "rpar" | "cpar") => para.push((key, v.to_string())),
                    ('r', "ac") if value.is_some() => has_ac = true,
                    ('c' | 'l', "icmode") => self.icmode(name, v, env, up)?,
                    ('c', "branch") if dp == "sx" => {
                        // 1 only in a `.tran`: it starts from `IC=`, as without this word
                        let ic = |t: &String| kv(t).is_some_and(|k| k.0.eq_ignore_ascii_case("ic"));
                        let on = self.by_analysis(v, env)?;
                        if on != [0.0, 1.0, 0.0, 0.0, 0.0, 0.0] || !toks.iter().any(ic) {
                            let msg = format!(
                                "{name}: BRANCH= is supported with IC= and 1 in .tran only"
                            );
                            return Err(decline("sx:elem:C:branch", msg));
                        }
                    }
                    ('c' | 'l', "ic") if dp == "sx" => {
                        self.sx_ic.insert(name.to_string());
                        rest.push(t.clone());
                    }
                    ('r', "tc") => {
                        tc_at = Some(rest.len());
                        rest.push(t.clone());
                    }
                    _ => rest.push(t.clone()),
                }
                continue;
            }
            if let Some(ix) = tc_at {
                if is_valueish(t) {
                    self.diags.feature(format!("{dp}:elem:R:tc-blank-list"));
                    rest[ix].push(',');
                    rest[ix].push_str(t);
                    continue;
                }
                tc_at = None;
            }
            if letter == 'r' && value.is_some() && t.eq_ignore_ascii_case("ac") {
                ac_next = true;
                continue;
            }
            if value.is_none() && model.is_none() && !is_valueish(t) {
                // PSpice `R n1 n2 model value` / `C n1 n2 model value`
                if let Some(m) = self.find_model_for(env, t, letter)? {
                    model = Some(m);
                    continue;
                }
            }
            // The SPICE3 order `R n1 n2 value model` (also C, L: the same rule). Only a
            // model of the element's own family counts; any other word stays a parameter and
            // declines in the device. `noiseless` stays LTspice's flag. LTspice 17.2.4 does not
            // know this order: `Unknown parameter "rmod"`, and it drops the word and the rest
            // of the line, so neither the model's R/C and TC nor a following `tc=` or `Rser=`
            // applies (probes front/pscompat/rc_*); the same here in a run of an LTspice deck,
            // except for an element card of a PSpice file (P4).
            if value.is_some()
                && !model_after
                && model.is_none()
                && !is_valueish(t)
                && !t.eq_ignore_ascii_case("noiseless")
            {
                if let Some(m) = self.find_model_typed(env, t, letter)? {
                    model_after = true;
                    if self.rule_dialect(loc) == Dialect::LtSpice {
                        self.diags.push(
                            Severity::Warning,
                            format!("lt:elem:{up}:model-ignored"),
                            Some(loc),
                            format!(
                                "{name}: ignored from the model name after the value on: {} (as \
                                 LTspice); write the model name before the value to use it",
                                toks[at..].join(" ")
                            ),
                        );
                        break;
                    }
                    model = Some(m);
                    continue;
                }
            }
            if value.is_none() {
                value = Some((t.clone(), false));
            } else if letter == 'r'
                && !model_after
                && is_valueish(t)
                && matches!(value, Some((_, false)))
            {
                // a second plain value on an R (`R1 a 0 1k 2k`, `R1 a 0 2N3904 1k`): LTspice
                // 17.2.4 silently uses the LAST plain value (probes devprobe/valparse_r2_two,
                // valparse_r2_rkm_two, valparse_r2_pn_nomod, valparse_r2_pn_npn). Same value
                // here, with a warning naming the dropped token. L and C are left as they are
                // (LTspice: an error on L, a floating-node error on C).
                if let Some((old, _)) = value.replace((t.clone(), false)) {
                    // the model may be one of the library that is not there
                    if self.lib.ps_nom.is_some() && !is_valueish(&old) {
                        let msg = format!("{name}: model {old} not found");
                        return Err(self.unresolved("lt:model:unresolved:R", msg));
                    }
                    self.diags.feature(format!("{dp}:elem:R:value-replaced"));
                    self.diags.push(
                        Severity::Warning,
                        "lt:elem:R:value-replaced",
                        Some(loc),
                        format!(
                            "{name}: more than one value; dropped {old}, using the last one, {t} \
                             (as LTspice)"
                        ),
                    );
                }
            } else {
                rest.push(t.clone());
            }
        }
        // A bare name as the value (`C1 a b CW` with `.param CW=1u`, no
        // model CW) is a model name to LTspice 17.2.4, which stops: R/C "Unable to find
        // definition of model "cw"" (also `CW*2`), L "Unknown parameter" (probes
        // bp_*; `{CW}` and `R=CW` work). An error here
        // too, in LTspice-dialect netlists only (PSpice and ngspice libraries keep the name as
        // a parameter); a later plain value on an R still replaces it.
        if let (Some((t, false)), None) = (&value, model.filter(|_| !model_after)) {
            let bare = t.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_');
            if bare && !is_valueish(t) && self.envs[env].dialect == Dialect::LtSpice {
                if self.keyed_sources(env) {
                    self.diags.push(
                        Severity::Warning,
                        "lt:elem:RCL:bare-name-value",
                        Some(loc),
                        format!(
                            "{name}: value {t} is read as the parameter {t}, as the sources with \
                             cur=, vol= or chg= next to it are written (LTspice stops at it)"
                        ),
                    );
                } else {
                    return Err(err(
                        format!("lt:elem:{up}:bare-name"),
                        format!(
                            "{name}: value {t} is a bare name, which LTspice reads as a model name \
                         and stops (no model {t}); write {{{t}}} for a parameter"
                        ),
                    ));
                }
            }
        }
        // PSpice-style `R n1 n2 model value` / `C n1 n2 model value` (the devices take no model;
        // the model is folded into the instance here or declined): `model_scale` multiplies
        // the value, `model_tc` and `model_temp` are the model's TC1/TC2 and T_ABS
        let mut model_scale = 1.0;
        let mut model_tc: Vec<Param> = Vec::new();
        let mut model_temp: Option<f64> = None;
        if let Some(m) = model {
            let (scale, tc, temp) = self.passive_model(m, letter, name)?;
            model_scale = scale;
            if model_after && scale != 1.0 {
                // ngspice: an explicit resistance replaces the model's R.
                if letter == 'r' && self.envs[env].dialect == Dialect::Ngspice {
                    model_scale = 1.0;
                } else {
                    return Err(decline(
                        format!("lt:elem:{up}:model"),
                        format!(
                            "{name}: model {} after the value has {up}={scale}: whether it \
                             scales the value in this order is not known; write the model name \
                             before the value",
                            self.models[m as usize].name
                        ),
                    ));
                }
            }
            model_tc = tc;
            model_temp = temp;
            self.diags.feature(format!("{dp}:elem:{up}:model"));
            if value.is_none() && self.model_num(m, "rsh").is_some() {
                return Err(decline(
                    "lt:elem:R:rsh",
                    format!("{name}: a resistor from the model's RSH (no value) is not supported"),
                ));
            }
        }
        // the data of a magnetic core with hysteresis (Hc= Bs= Br= with A= Lm= Lg= N=)
        let core = |t: &String| {
            kv(t).is_some_and(|(k, _)| {
                matches!(
                    k.to_ascii_lowercase().as_str(),
                    "hc" | "bs" | "br" | "lm" | "lg"
                )
            })
        };
        if letter == 'l' && rest.iter().any(core) {
            return Err(decline(
                "lt:elem:L:core",
                format!(
                    "{name}: this source build does not contain the coil on a magnetic core with \
                     hysteresis (Hc=, Bs=, Br=, A=, Lm=, Lg=, N=); the released fastspice \
                     programs, the Python wheels, the npm package and the playground do. \
                     Flux= describes a core that saturates without hysteresis"
                ),
            ));
        }
        let mut inst;
        if let Some(q) = charge {
            let kind = if letter == 'c' {
                InstKind::ChargeCap
            } else {
                InstKind::FluxInductor
            };
            let key = if letter == 'c' { "q" } else { "flux" };
            self.diags.feature(format!("{dp}:elem:{up}:{key}"));
            let e = self.eval_text(
                &q,
                env,
                Cx {
                    runtime: true,
                    allow_x: true,
                    laplace: false,
                },
            )?;
            let value = self.scaled(letter, Value::Expr(e))?;
            inst = self.inst(name.to_string(), kind, vec![a, b], loc);
            inst.params.push(Param {
                key: key.into(),
                value,
            });
        } else {
            let Some((vtext, _)) = value else {
                return Err(err(
                    format!("lt:elem:{up}:novalue"),
                    format!("{name} has no value"),
                ));
            };
            let vtext = self.vary_main(name, &vtext, env)?.into_owned();
            let (kind, pv) = if letter == 'r' && number_before_dot(&vtext).is_some() {
                (InstKind::Resistor, self.eval_value(&vtext, env)?)
            } else if letter == 'r' {
                // the probing RUNTIME lowering must not consume random samples: the value is
                // drawn once, by the evaluation whose result is used (fs_spec::random docs)
                let rng = self.cache.rng.clone();
                let e = self.eval_text(&vtext, env, RUNTIME)?;
                if self.pool.get_const(e).is_some() {
                    // a constant resistance is a parameter-context value handed on as 15
                    // digits (probe parity/sub_dev: R {1/3} gives I = 3.0000000000000027)
                    self.cache.rng = rng;
                    let p = self.eval_text(&vtext, env, PARAM)?;
                    (InstKind::Resistor, self.inst_value(&vtext, p, true))
                } else {
                    self.diags.feature(format!("{dp}:elem:R:behavioral"));
                    (InstKind::BehavioralR, Value::Expr(e))
                }
            } else {
                let k = if letter == 'c' {
                    InstKind::Capacitor
                } else {
                    InstKind::Inductor
                };
                (k, self.eval_value(&vtext, env)?)
            };
            let pv = self.scaled(letter, pv)?;
            inst = self.inst(name.to_string(), kind, vec![a, b], loc);
            let key = if kind == InstKind::BehavioralR {
                "r"
            } else {
                "value"
            };
            inst.params.push(Param {
                key: key.into(),
                value: pv,
            });
        }
        if ac_next {
            return Err(err("syntax:elem:R", format!("{name}: AC without a value")));
        }
        if has_ac {
            self.diags.feature(format!("{dp}:elem:R:ac"));
            if self.r_ac.is_none() {
                self.r_ac = Some((name.to_string(), loc));
            }
        }
        if letter == 'r' {
            // device parameters the front end derives from a model: on the card they are
            // LTspice's "Unknown parameter" (ignored with a message; probe rm_inst_tnom)
            for t in &rest {
                if let Some((k, _)) = kv(t) {
                    let k = k.to_ascii_lowercase();
                    if matches!(k.as_str(), "tnom" | "mtc1" | "mtc2" | "mtce") {
                        return Err(decline(
                            format!("lt:elem:R:{k}"),
                            format!("{name}: {k}= on a resistor (LTspice: Unknown parameter)"),
                        ));
                    }
                }
            }
        }
        // tc=a,b and other parameters
        self.kv_params(&mut inst, &rest, env, dp, up)?;
        if model.is_some() {
            let decl = |what: &str| {
                decline(
                    format!("lt:elem:{up}:model"),
                    format!("{name}: {what} with a .model is not supported"),
                )
            };
            if model_scale != 1.0 {
                let key = if inst.kind == InstKind::BehavioralR {
                    "r"
                } else {
                    "value"
                };
                match inst.params.iter_mut().find(|p| p.key == key) {
                    Some(Param {
                        value: Value::Num(v),
                        ..
                    }) => *v *= model_scale,
                    _ => return Err(decl("a non-constant value")),
                }
            }
            // the model's coefficients multiply the instance's (rm_model_inst_tc); T_ABS sets
            // the temperature of both, unless the instance has its own temp= (LTspice 17.2.4,
            // probe front/pscompat/rc_tabs_temp; cards of other dialects decline that)
            let model_coef = model_tc
                .iter()
                .any(|p| matches!(p.key.as_str(), "mtc1" | "mtc2" | "mtce"));
            if let Some(t) = model_temp.filter(|_| model_coef) {
                let inst_tc = inst
                    .params
                    .iter()
                    .any(|p| matches!(p.key.as_str(), "tc" | "tc1" | "tc2" | "tce"));
                let own = inst.temp.is_some() && self.rule_dialect(loc) != Dialect::LtSpice;
                if own || inst_tc {
                    return Err(decl("an instance temp or tc with the model's T_ABS"));
                }
                inst.temp = inst.temp.or(Some(t));
            } else if let (Some(t), None) = (model_temp, inst.temp) {
                // T_ABS without model coefficients: no DC effect, but it is the resistor's
                // noise temperature (LTspice probe tests/decks/noise/nz_tabs: T_ABS=100 gives
                // 4kT/R at 100 C, TI's T_ABS=-273.15 resistors are noiseless).
                inst.temp = Some(t);
            }
            if inst.kind != InstKind::Resistor && !model_tc.is_empty() {
                return Err(decl("a behavioral value"));
            }
            inst.params.extend(model_tc);
            if inst.kind == InstKind::Resistor {
                // the model's name for LTspice's tempco sign-change warning; the key
                // cannot be written on a netlist line
                if let Some(m) = model {
                    inst.params.push(Param {
                        key: "#model".into(),
                        value: Value::Str(self.models[m as usize].name.to_lowercase()),
                    });
                }
            }
        }
        if letter == 'l' {
            // inductor Rser stays a parameter (the device applies the 1 mOhm default)
            if let Some(pos) = para.iter().position(|(k, _)| k == "rser") {
                let (_, v) = para.remove(pos);
                self.diags.feature("lt:elem:L:rser");
                let value = self.eval_value(&v, env)?;
                let value = self.scaled('r', value)?;
                inst.params.push(Param {
                    key: "rser".into(),
                    value,
                });
            } else {
                self.diags.feature("lt:elem:L:rser-default");
            }
        }
        // `L1 a b 0` (vendor files with a package inductance of 0): its series resistance is left
        let zero = |p: &Param| p.key == "rser" && p.value == Value::Num(0.0);
        if letter == 'l' && params_value(&inst.params) == Some(&Value::Num(0.0)) {
            if inst.params.iter().any(zero) && (dp == "sx" || self.icmode0.contains(name)) {
                // an ideal one is a short
                self.diags.feature("sx:elem:L:zero");
                inst.kind = InstKind::Vsource;
                inst.params.clear();
                inst.source = Some(Source {
                    dc: Some(0.0),
                    ac: None,
                    wave: None,
                });
                return self.push(inst).map(|_| ());
            }
            inst.kind = InstKind::Resistor;
            inst.params.retain(|p| p.key == "rser");
            let given = !inst.params.is_empty();
            if let Some(p) = inst.params.first_mut() {
                p.key = "value".into();
            } else {
                for (key, v) in [
                    ("value", fs_spec::defaults::INDUCTOR_RSER.value),
                    ("noiseless", 1.0),
                ] {
                    inst.params.push(Param {
                        key: key.into(),
                        value: Value::Num(v),
                    });
                }
            }
            self.diags.push(
                Severity::Warning,
                "lt:elem:L:zero",
                Some(loc),
                format!(
                    "{name}: an inductor of 0 H is its series resistance alone{}",
                    if given { "" } else { ", 1 mOhm by default" }
                ),
            );
        }
        if inst.kind == InstKind::ChargeCap && !para.is_empty() {
            // LTspice ignores the parasitics of a Q= capacitor with a warning ("Ignoring Rser
            // for arbitrary capacitance device."; probes cq_rser, cq_par2)
            for (k, _) in std::mem::take(&mut para) {
                self.diags.feature(format!("{dp}:elem:C:q:{k}-ignored"));
                self.diags.push(
                    Severity::Warning,
                    "lt:elem:C:q:parasitic-ignored",
                    Some(loc),
                    format!("{name}: ignoring {k} for a Q= capacitor (as LTspice)"),
                );
            }
        }
        let mut pvals: HashMap<String, Value> = HashMap::default();
        for (k, v) in &para {
            self.diags.feature(format!("{dp}:elem:{up}:{k}"));
            let val = self.eval_value(v, env)?;
            let val = self.scaled(k.chars().next().unwrap_or(' '), val)?;
            pvals.insert(k.clone(), val);
        }
        let nonzero = |v: Option<&Value>| match v {
            None => false,
            Some(Value::Num(x)) => *x != 0.0,
            Some(_) => true,
        };
        // series chain for capacitors: a -[rser]- n1 -[lser]- n2 -[C]- b
        let mut chain: Vec<(&str, InstKind, Value)> = Vec::new();
        if letter == 'c' {
            if let Some(v) = pvals.get("rser").filter(|v| nonzero(Some(v))) {
                chain.push(("rser", InstKind::Resistor, v.clone()));
            }
            if let Some(v) = pvals.get("lser").filter(|v| nonzero(Some(v))) {
                chain.push(("lser", InstKind::Inductor, v.clone()));
            }
            // `fs_crser` (default on): a numeric Rser without Lser makes the
            // capacitor one branch (InstKind::CapRser) instead of R + internal node + C
            if self.crser
                && inst.kind == InstKind::Capacitor
                && chain.len() == 1
                && chain[0].0 == "rser"
                && matches!(chain[0].2, Value::Num(r) if r.is_finite() && r > 0.0)
                && matches!(params_value(&inst.params), Some(Value::Num(c)) if c.is_finite() && *c > 0.0)
                && inst.m > 0.0
            {
                let (_, _, v) = chain.pop().expect("one");
                self.diags.feature(format!("{dp}:elem:C:rser-branch"));
                inst.kind = InstKind::CapRser;
                inst.params.push(Param {
                    key: "rser".into(),
                    value: v,
                });
            }
        } else if letter == 'r' && (pvals.contains_key("rser") || pvals.contains_key("lser")) {
            return Err(decline(
                "lt:elem:R:series-parasitic",
                "Rser/Lser on a resistor is not supported",
            ));
        } else if letter == 'l' && pvals.contains_key("lser") {
            return Err(decline(
                "lt:elem:L:lser",
                "Lser on an inductor is not supported",
            ));
        }
        // `C1 a b 1u Rpar=0`: no Rpar (LTspice 26)
        let rpar = pvals.get("rpar").cloned();
        let rpar = rpar.filter(|v| letter != 'c' || nonzero(Some(v)));
        let mut cpar = pvals.get("cpar").cloned();
        // LTspice: a capacitor with Lser and without Cpar gets Cpar = 1e-6 * C ("c1: Increased
        // Cpar to 1e-10" in the log), in AC and in the transient; an explicit Cpar is kept,
        // also below that value (probes tests/decks/ac/cpar_lser, cpar_t_*)
        if letter == 'c' && nonzero(pvals.get("lser")) && cpar.is_none() {
            if let Some(Value::Num(c)) = params_value(&inst.params) {
                let min = c * 1e-6;
                if min.is_finite() && min > 0.0 {
                    self.diags.push(
                        Severity::Note,
                        "lt:elem:C:cpar-min",
                        Some(loc),
                        format!("{name}: Increased Cpar to {min:e} (LTspice's minimum with Lser)"),
                    );
                    cpar = Some(Value::Num(min));
                }
            }
        }
        if letter == 'r' && rpar.is_some() {
            return Err(decline(
                "lt:elem:R:rpar",
                "Rpar on a resistor is not supported",
            ));
        }
        if letter == 'l' {
            if let Some(v) = &rpar {
                // marker for the device: an explicit Rpar replaces LTspice's default transient
                // damping Rpar = L*1e12; the resistor itself is synthesized below
                inst.params.push(Param {
                    key: "rpar".into(),
                    value: v.clone(),
                });
            }
        }
        let mut chain_nodes = vec![a];
        for k in 0..chain.len() {
            let n = self.internal(&format!("{name}#n{}", k + 1));
            chain_nodes.push(n);
            self.chain_follow.push((n, a));
        }
        inst.terminals[0] = *chain_nodes.last().expect("non-empty");
        // a capacitor with m (or xN) is m parallel copies of the whole element, parasitics
        // included: Rser/m, Lser/m, Rpar/m, Cpar*m (probe front/coverage/cx_tran: `1u x2 Rser=100`
        // == `1u m=2 Rser=100`, both charging as 2u through 50 ohm)
        let para_m = if letter == 'c' { inst.m } else { 1.0 };
        if para_m != 1.0
            && (!chain.is_empty()
                || inst.kind == InstKind::CapRser
                || rpar.is_some()
                || nonzero(cpar.as_ref()))
        {
            self.diags.feature(format!("{dp}:elem:C:m-parasitics"));
        }
        self.push(inst)?;
        let set_m = |s: &mut Self| {
            if para_m != 1.0 {
                let id = s.insts.len() - 1;
                s.insts[id].m = para_m;
            }
        };
        for (k, (role, kind, v)) in chain.into_iter().enumerate() {
            self.synth(name, role, kind, chain_nodes[k], chain_nodes[k + 1], v, loc)?;
            set_m(self);
            if kind == InstKind::Inductor {
                // the series inductance of a capacitor has no implicit 1 mOhm Rser
                let id = self.insts.len() - 1;
                self.insts[id].params.push(Param {
                    key: "rser".into(),
                    value: Value::Num(0.0),
                });
                // ... and no default transient damping Rpar (LTspice probe Q1: the ring
                // amplitude of C+Lser equals a hand-built L-C chain without Rpar); the marker
                // Rpar=0 means "no resistor" (probe Q3)
                self.insts[id].params.push(Param {
                    key: "rpar".into(),
                    value: Value::Num(0.0),
                });
            }
        }
        // an inductor's Rpar=0 is no resistor at all (LTspice: bit-identical to Rpar=1e30, not
        // a short; probe Q3), only the marker that turns the default damping off
        if let Some(v) = rpar.filter(|v| letter != 'l' || nonzero(Some(v))) {
            self.synth(name, "rpar", InstKind::Resistor, a, b, v, loc)?;
            set_m(self);
        }
        if nonzero(cpar.as_ref()) {
            self.synth(
                name,
                "cpar",
                InstKind::Capacitor,
                a,
                b,
                cpar.expect("given"),
                loc,
            )?;
            set_m(self);
        }
        Ok(())
    }

    /// `@name out in [zm] key=value ...`: LTspice's FRA device (fs-spec `fra`). The
    /// stimulus is a V source `out -> in` (`zm`: a current source into `out`) driven by the
    /// segment schedule; the analysis (fs-out) runs when the deck has a `.fra` card.
    fn elem_fra(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        if !self.envs[env].prefix.is_empty() {
            return Err(decline(
                "lt:fra:subckt",
                format!("{name}: an FRA device inside a subcircuit is not supported"),
            ));
        }
        let (out, inp) = (self.node_name(env, &toks[1]), self.node_name(env, &toks[2]));
        let mut zm = false;
        let mut kvs: Vec<(String, Vec<String>)> = Vec::new();
        for t in &toks[3..] {
            if let Some((k, v)) = kv(t) {
                kvs.push((k.to_ascii_lowercase(), vec![v.to_string()]));
            } else if t.eq_ignore_ascii_case("zm") && kvs.is_empty() {
                zm = true;
            } else if let Some(last) = kvs.last_mut().filter(|_| is_valueish(t)) {
                // list values (`flist=1k 2k`, `nmax=1 3 8k 3`)
                last.1.push(t.clone());
            } else {
                return Err(err(
                    "syntax:elem:@",
                    format!("unexpected token {t} in FRA device {name}"),
                ));
            }
        }
        let num = |this: &mut Self, k: &str| -> Result<Option<Vec<f64>>, LErr> {
            let Some((_, vs)) = kvs.iter().find(|(key, _)| key == k) else {
                return Ok(None);
            };
            let mut out = Vec::with_capacity(vs.len());
            for v in vs {
                out.push(this.eval_inst_num(v, env)?);
            }
            Ok(Some(out))
        };
        const KEYS: [&str; 16] = [
            "fstart", "fend", "oct", "fcoarse", "flist", "nmax", "pp0", "pp1", "f0", "f1",
            "tavgmin", "tsettle", "delay", "intnode", "refnode", "enabled",
        ];
        if let Some((k, _)) = kvs.iter().find(|(k, _)| !KEYS.contains(&k.as_str())) {
            return Err(decline(
                format!("lt:fra:param:{k}"),
                format!("{name}: FRA parameter {k} is not supported"),
            ));
        }
        let one = |this: &mut Self, k: &str| -> Result<Option<f64>, LErr> {
            Ok(num(this, k)?.and_then(|v| v.first().copied()))
        };
        let (Some(fstart), Some(fend)) = (one(self, "fstart")?, one(self, "fend")?) else {
            let miss = if one(self, "fstart")?.is_none() {
                "fstart"
            } else {
                "fend"
            };
            return Err(err(
                "lt:fra:missing",
                format!("Instance {name}: Missing parameter \"{miss}\" (LTspice: Fatal Error)"),
            ));
        };
        let mut p = fs_spec::fra::FraParams::new(fstart, fend);
        if let Some(x) = one(self, "oct")? {
            p.oct = x;
        }
        p.fcoarse = one(self, "fcoarse")?;
        p.flist = num(self, "flist")?.unwrap_or_default();
        p.nmax = num(self, "nmax")?.unwrap_or_default();
        if let Some(x) = one(self, "pp0")? {
            p.pp0 = x;
        }
        p.pp1 = one(self, "pp1")?;
        p.f0 = one(self, "f0")?;
        p.f1 = one(self, "f1")?;
        if let Some(x) = one(self, "tavgmin")? {
            p.tavgmin = x;
        }
        p.tsettle = one(self, "tsettle")?;
        if let Some(x) = one(self, "delay")? {
            p.delay = x;
        }
        let enabled = one(self, "enabled")?.is_none_or(|x| x != 0.0);
        let node_kv = |k: &str| {
            kvs.iter()
                .find(|(key, _)| key == k)
                .and_then(|(_, v)| v.first().cloned())
        };
        let intnode = node_kv("intnode").map(|n| self.node_name(env, &n));
        let refnode = node_kv("refnode").map(|n| self.node_name(env, &n));
        let sched = p
            .schedule()
            .map_err(|m| err("lt:fra:param", format!("{name}: {m}")))?;
        let schedule = sched.encode();
        if enabled {
            let (a, b) = (self.term(env, &toks[1]), self.term(env, &toks[2]));
            let (kind, terms) = if zm {
                // the current flows into `out` (a current source in -> out)
                (InstKind::Isource, vec![b, a])
            } else {
                (InstKind::Vsource, vec![a, b])
            };
            let mut inst = self.inst(name.to_string(), kind, terms, loc);
            inst.source = Some(Source {
                dc: None,
                ac: None,
                wave: Some(Wave {
                    kind: WaveKind::Fra,
                    args: schedule.clone(),
                    ncycles: None,
                    pwl: Vec::new(),
                    pwl_repeat: None,
                    samples: None,
                }),
            });
            self.push(inst)?;
        } else if self.stepped {
            // Every `.step` point has the same columns, so a device that is disabled in
            // some points keeps its `I(@n)`: an open circuit (a 0 A source), as LTspice's
            let (a, b) = (self.term(env, &toks[1]), self.term(env, &toks[2]));
            let mut inst = self.inst(name.to_string(), InstKind::Isource, vec![a, b], loc);
            inst.source = Some(Source {
                dc: Some(0.0),
                ac: None,
                wave: None,
            });
            self.push(inst)?;
        }
        self.fra_devs.push(fs_ir::FraDev {
            name: name.trim_start_matches('@').to_string(),
            out,
            inp,
            intnode,
            refnode,
            zm,
            enabled,
            schedule,
        });
        Ok(())
    }

    fn elem_source(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
    ) -> Result<(), LErr> {
        let up = letter.to_ascii_uppercase();
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        let mut src = Source {
            dc: None,
            ac: None,
            wave: None,
        };
        let mut params: Vec<Param> = Vec::new();
        let mut para: HashMap<String, Value> = HashMap::default();
        let rest = &toks[3..];
        let mut i = 0;
        let mut m = 1.0;
        let mut temp = None;
        let mut tones: Vec<String> = Vec::new();
        let (mut file, mut chan) = (None, 0.0);
        let sound = (rest.iter()).any(|t| {
            t.get(..8)
                .is_some_and(|w| w.eq_ignore_ascii_case("wavefile"))
        });
        while i < rest.len() {
            let t = &rest[i];
            let low = t.to_ascii_lowercase();
            i += 1;
            // `table(x1 y1 ...)`, `tbl(...)`, `table=(...)`, `table (...)`: the I(v) table
            if let Some(args) = source_table_args(t, rest.get(i)) {
                if args.1 {
                    i += 1;
                }
                let first = i == 1 || (i == 2 && args.1);
                if !first || i < rest.len() {
                    return Err(decline(
                        format!("lt:elem:{up}:table-extra"),
                        format!(
                            "{name}: a source table with other values or options is not probed"
                        ),
                    ));
                }
                return self.source_table(toks, name, env, loc, letter, dp, &args.0);
            }
            if let Some((k, v)) = kv(t) {
                let key = k.to_ascii_lowercase();
                self.diags.feature(format!("{dp}:elem:{up}:{key}"));
                match key.as_str() {
                    "wavefile" => file = Some(v.trim_matches(['"', '\'']).to_string()),
                    "chan" if sound => chan = self.eval_num(v, env)?,
                    "rser" | "cpar" | "rpar" => {
                        let val = self.eval_value(v, env)?;
                        let val = self.scaled(key.chars().next().unwrap_or(' '), val)?;
                        para.insert(key, val);
                    }
                    "m" => m = self.eval_num(v, env)?,
                    "temp" => temp = Some(self.eval_num(v, env)?),
                    "dc" => {
                        let v = self.vary_main(name, v, env)?;
                        src.dc = Some(self.eval_inst_num(&v, env)?);
                    }
                    _ => {
                        let value = self.eval_value(v, env)?;
                        params.push(Param {
                            key: key.into(),
                            value,
                        });
                    }
                }
                continue;
            }
            if low == "dc" && i < rest.len() {
                let v = self.vary_main(name, &rest[i], env)?;
                src.dc = Some(self.eval_inst_num(&v, env)?);
                i += 1;
                continue;
            }
            if low == "ac" {
                let mut vals = Vec::new();
                while i < rest.len() && vals.len() < 2 && is_valueish(&rest[i]) {
                    vals.push(self.eval_num(&rest[i], env)?);
                    i += 1;
                }
                self.diags.feature(format!("{dp}:elem:{up}:ac"));
                src.ac = Some((
                    vals.first().copied().unwrap_or(1.0),
                    vals.get(1).copied().unwrap_or(0.0),
                ));
                continue;
            }
            if low == "load" || low == "load2" || low == "noiseless" || low == "inject" {
                self.diags.feature(format!("{dp}:elem:{up}:{low}"));
                if low == "load2" {
                    return Err(decline(
                        "lt:elem:I:load2",
                        "current source load2 is not supported",
                    ));
                }
                params.push(Param {
                    key: low.into(),
                    value: Value::Num(1.0),
                });
                continue;
            }
            if let ("wavefile" | "chan", true, Some(v)) = (low.as_str(), sound, rest.get(i)) {
                i += 1;
                if low == "chan" {
                    chan = self.eval_num(v, env)?;
                } else {
                    file = Some(v.trim_matches(['"', '\'']).to_string());
                }
                continue;
            }
            // waveform: NAME(args) or NAME (args) or NAME args...
            let (wname, wargs): (String, Option<String>) = match call_form(t) {
                Some((n, inner)) => (n.to_ascii_lowercase(), Some(inner.to_string())),
                None => (low.clone(), None),
            };
            if wname == "tone" {
                let text = match wargs {
                    Some(s) => s,
                    None => {
                        let next = rest.get(i).and_then(|s| s.strip_prefix('('));
                        let Some(s) = next.and_then(|s| s.strip_suffix(')')) else {
                            return Err(err(
                                "syntax:src:tone",
                                format!(
                                    "{name}: TONE needs its values in brackets: TONE(1Meg v=1)"
                                ),
                            ));
                        };
                        i += 1;
                        s.to_string()
                    }
                };
                tones.push(text);
                continue;
            }
            if matches!(
                wname.as_str(),
                "pulse" | "sin" | "sine" | "exp" | "sffm" | "pwl"
            ) {
                let args_text = match wargs {
                    Some(s) => s,
                    None => {
                        if i < rest.len() && rest[i].starts_with('(') && rest[i].ends_with(')') {
                            let s = rest[i][1..rest[i].len() - 1].to_string();
                            i += 1;
                            s
                        } else {
                            // `PWL REPEAT ...` / `PWL FILE ...` without parentheses
                            if wname == "pwl" {
                                let nx = rest.get(i).map(|s| s.to_ascii_lowercase());
                                if nx.as_deref() == Some("repeat") && has_hb(self.lib) {
                                    let n = (rest[i..].iter())
                                        .position(|t| t.eq_ignore_ascii_case("endrepeat"))
                                        .map_or(rest.len() - i, |n| n + 1);
                                    let text = rest[i..i + n].join(" ");
                                    i += n;
                                    self.diags.feature(format!("{dp}:src:pwl"));
                                    src.wave = Some(self.wave(&wname, &text, env)?);
                                    continue;
                                }
                                for w in ["repeat", "file"] {
                                    if nx.as_deref().is_some_and(|n| n.starts_with(w)) {
                                        return Err(decline(
                                            format!("lt:src:pwl:{w}"),
                                            format!(
                                                "PWL {} is not supported yet",
                                                w.to_uppercase()
                                            ),
                                        ));
                                    }
                                }
                            }
                            // bare arguments up to the next keyword
                            let mut parts = Vec::new();
                            while i < rest.len() && kv(&rest[i]).is_none() && is_valueish(&rest[i])
                            {
                                parts.push(rest[i].clone());
                                i += 1;
                            }
                            parts.join(" ")
                        }
                    }
                };
                self.diags.feature(format!("{dp}:src:{wname}"));
                src.wave = Some(self.wave(&wname, &args_text, env)?);
                continue;
            }
            if src.dc.is_none() && src.wave.is_none() && is_valueish(t) {
                let v = self.vary_main(name, t, env)?;
                src.dc = Some(self.eval_inst_num(&v, env)?);
                continue;
            }
            if src.dc.is_none() && src.wave.is_none() {
                // a bare parameter name as the value
                if self.eval_inst_num(t, env).is_ok() {
                    let v = self.vary_main(name, t, env)?;
                    src.dc = Some(self.eval_inst_num(&v, env)?);
                    continue;
                }
            }
            if low == "trigger" && src.wave.as_ref().is_some_and(|w| w.kind == WaveKind::Pwl) {
                // LTspice 17.2.4 runs `PWL(...) trigger <condition>` (probe fe2/elem/vt_trigger)
                return Err(decline(
                    "lt:src:pwl:trigger",
                    format!("{name}: PWL trigger is not supported yet"),
                ));
            }
            return Err(err(
                format!("syntax:elem:{up}"),
                format!("unexpected token {t} in source {name}"),
            ));
        }
        if let Some(file) = file {
            if src.wave.is_some() || !tones.is_empty() {
                return Err(err(
                    "syntax:src:wavefile",
                    format!("{name}: wavefile= beside another waveform"),
                ));
            }
            self.diags.feature(format!("{dp}:src:wavefile"));
            src.wave = Some(crate::files::wavefile(self, name, &file, chan, loc)?);
        }
        if !tones.is_empty() {
            if src.wave.is_some() {
                return Err(err(
                    "syntax:src:tone",
                    format!("{name}: TONE beside another waveform; write all of it as TONE(...)"),
                ));
            }
            let wave = self.tones(name, letter, &tones, para.get("rser"), env)?;
            src.wave = Some(wave);
        }
        self.vary_source(name, &mut src, env)?;
        if let Some(w) = src.wave.as_mut().filter(|w| w.kind == WaveKind::Tones) {
            // the DC value of the card is the mean value in every analysis
            w.args[0] = *src.dc.get_or_insert(0.0);
        }
        let kind = if letter == 'v' {
            InstKind::Vsource
        } else {
            InstKind::Isource
        };
        let rser = para.remove("rser");
        let cpar = para.remove("cpar");
        let rpar = para.remove("rpar");
        let nonzero = |v: &Option<Value>| match v {
            None => false,
            Some(Value::Num(x)) => *x != 0.0,
            Some(_) => true,
        };
        // Rpar= and Cpar= on an independent current source: LTspice 17.2.4 logs
        // `Unknown parameter "rpar"` ("cpar") as an error on that line and runs the source
        // without them (laptop probes tests/decks/front/fe2/elem/i_rpar, i_rpar_dc, i_cpar:
        // `I1 0 a 1m Rpar=1k` into 1k gives V(a) = 1 V, not 0.5 V). Declined like the other
        // unknown parameters: a synthesized resistor or capacitor would silently change
        // the circuit relative to LTspice.
        if letter == 'i' {
            for (key, v) in [("rpar", &rpar), ("cpar", &cpar)] {
                if v.is_some() {
                    return Err(decline(
                        format!("lt:elem:I:{key}"),
                        format!(
                            "{name}: {key}= on a current source (LTspice: Unknown parameter \"{key}\", ignored)"
                        ),
                    ));
                }
            }
        }
        let mut inst = self.inst(name.to_string(), kind, vec![a, b], loc);
        inst.source = Some(src);
        inst.params = params;
        inst.m = m;
        inst.temp = temp;
        if letter == 'v' && nonzero(&rser) {
            // V in series with Rser: a -[V]- n1 -[rser]- b
            let n = self.internal(&format!("{name}#n1"));
            inst.terminals[1] = n;
            self.push(inst)?;
            self.synth(
                name,
                "rser",
                InstKind::Resistor,
                n,
                b,
                rser.expect("given"),
                loc,
            )?;
        } else {
            // LTspice 17.2.4 knows Rser/Cpar only on V sources: Rser, Cpar and Rpar on a
            // current source and Rpar on a voltage source are its "Error on line N ... Unknown
            // parameter", the value is ignored and the run goes on (probe td/all.net,
            // 10-14). Declined like the other "Unknown parameter" forms (rm_inst_tnom,
            // it_v_table): never applied silently.
            if letter == 'i' {
                for (k, v) in [("rser", &rser), ("cpar", &cpar), ("rpar", &rpar)] {
                    if v.is_some() {
                        return Err(decline(
                            format!("lt:elem:I:{k}"),
                            format!(
                                "{name}: {k}= on a current source (LTspice: Unknown parameter, ignored)"
                            ),
                        ));
                    }
                }
            }
            self.push(inst)?;
        }
        if letter == 'v' && rpar.is_some() {
            return Err(decline(
                "lt:elem:V:rpar",
                format!("{name}: rpar= on a voltage source (LTspice: Unknown parameter, ignored)"),
            ));
        }
        if let Some(v) = rpar {
            self.synth(name, "rpar", InstKind::Resistor, a, b, v, loc)?;
        }
        if nonzero(&cpar) {
            self.synth(
                name,
                "cpar",
                InstKind::Capacitor,
                a,
                b,
                cpar.expect("given"),
                loc,
            )?;
        }
        Ok(())
    }

    /// `I n+ n- table(x1 y1 x2 y2 ...)` (also `tbl`, `table=`, commas or blanks): LTspice's
    /// "I(v) table", the current (n+ through the source to n-, as a DC value) as the linear
    /// table of the source's own voltage V(n+,n-), clamped outside (probes
    /// fe2/elem/it_table_op, it_table_op_rev, it_table_op_neg2, it_table_tran, it_tbl_comma,
    /// it_tbl_upper, it_table_sp, it_table_sub, it_table_param, it_table_eq). Lowered to a
    /// behavioral current source `I=table(V(n+,n-), ...)`. An odd value count is LTspice's
    /// fatal "Missing value for final in I(v) table" (it_table_odd), descending x its fatal
    /// "Load I(v) pairs out of order" (it_table_unsorted). On a V source LTspice reports
    /// "Unknown parameter" and runs a 0 V source (it_v_table): declined.
    #[allow(clippy::too_many_arguments)]
    fn source_table(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
        args: &str,
    ) -> Result<(), LErr> {
        if letter != 'i' {
            return Err(decline(
                "lt:elem:V:table",
                format!("{name}: table on a voltage source (LTspice: Unknown parameter, runs 0 V)"),
            ));
        }
        self.diags.feature(format!("{dp}:elem:I:table"));
        let vals = split_args(args);
        if vals.is_empty() || vals.len() % 2 != 0 {
            return Err(err(
                "lt:elem:I:table",
                format!(
                    "{name}: odd number of table values (LTspice: Missing value for final in I(v) table)"
                ),
            ));
        }
        let mut xs = Vec::new();
        for v in vals.iter().step_by(2) {
            xs.push(self.eval_num(v, env)?);
        }
        if xs.windows(2).any(|w| w[1] < w[0]) {
            return Err(err(
                "lt:elem:I:table-order",
                format!(
                    "{name}: table x points out of order (LTspice: Load I(v) pairs out of order)"
                ),
            ));
        }
        let p = self.node_ref(env, &toks[1], Some(loc));
        let n = self.node_ref(env, &toks[2], Some(loc));
        let x = self.pool.op(Op::Sub, vec![p, n], true);
        let mut targs = vec![x];
        targs.extend(self.table_points(args, env)?);
        let e = self.pool.op(Op::Table, targs, true);
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        let i = self.behavioral(name, InstKind::BehavioralI, vec![a, b], e, loc);
        self.push(i)?;
        Ok(())
    }

    fn wave(&mut self, wname: &str, args_text: &str, env: usize) -> Result<Wave, LErr> {
        if wname == "exp" && self.envs[env].dialect == Dialect::Simetrix {
            // its fall is another formula
            return Err(decline(
                "sx:src:exp",
                "the EXP source of a SIMetrix / SIMPLIS file is not supported: its fall follows another formula than LTspice's EXP; write it as a B source",
            ));
        }
        // `PWL REPEAT FOREVER (...) ENDREPEAT`: read where the settled state is computed
        // directly (`.hb`); the other analyses do not repeat a PWL yet
        let forever = (wname == "pwl" && has_hb(self.lib))
            .then(|| pwl_forever(args_text))
            .flatten();
        let args = split_args(forever.unwrap_or(args_text));
        let kind = match wname {
            "pulse" => WaveKind::Pulse,
            "sin" | "sine" => WaveKind::Sin,
            "exp" => WaveKind::Exp,
            "sffm" => WaveKind::Sffm,
            _ => WaveKind::Pwl,
        };
        let mut w = Wave {
            kind,
            args: Vec::new(),
            ncycles: None,
            pwl: Vec::new(),
            pwl_repeat: forever.map(|_| fs_ir::PwlRepeat::Forever),
            samples: None,
        };
        if kind == WaveKind::Pwl {
            let mut vals: Vec<(String, bool)> = Vec::new();
            // a lone `+` before a time is the relative mark: `+ 10m` is `+10m` (probe
            // pwl_plus, the form of LTspice's LTC4228-2 example)
            let mut merged: Vec<String> = Vec::with_capacity(args.len());
            let mut it = args.iter().peekable();
            while let Some(a) = it.next() {
                if a.trim() == "+"
                    && let Some(n) = it.next()
                {
                    merged.push(format!("+{}", n.trim_start()));
                    continue;
                }
                merged.push(a.clone());
            }
            for a in &merged {
                let low = a.to_ascii_lowercase();
                if low.starts_with("repeat") || low.starts_with("endrepeat") || low == "forever" {
                    return Err(decline(
                        "lt:src:pwl:repeat",
                        "PWL REPEAT is not supported yet",
                    ));
                }
                if low.starts_with("file=") || low.starts_with("trigger") {
                    return Err(decline(
                        format!("lt:src:pwl:{}", low.split('=').next().unwrap_or("x")),
                        format!("PWL {a} is not supported yet"),
                    ));
                }
                if let Some((k, _)) = kv(a) {
                    return Err(decline(
                        format!("lt:src:pwl:{}", k.to_ascii_lowercase()),
                        format!("PWL option {a} is not supported yet"),
                    ));
                }
                vals.push((a.clone(), a.starts_with('+')));
            }
            if vals.len() % 2 != 0 {
                return Err(err("syntax:src:pwl", "PWL needs time/value pairs"));
            }
            if vals.is_empty() {
                // LTspice: "Missing time points in PWL source" (probe fe2/elem/wv_pwl0)
                return Err(err("syntax:src:pwl", "PWL without time/value pairs"));
            }
            let mut last_t = 0.0;
            for p in vals.chunks(2) {
                let (tt, rel) = &p[0];
                let t = self.eval_wave_num(tt.trim_start_matches('+'), env)?;
                let t = if *rel {
                    self.diags.feature("lt:src:pwl:relative");
                    last_t + t
                } else {
                    t
                };
                let v = self.eval_wave_num(&p[1].0, env)?;
                w.pwl.push((t, v));
                last_t = t;
            }
            return Ok(w);
        }
        let mut nums = Vec::with_capacity(args.len());
        for a in &args {
            nums.push(self.eval_wave_num(a, env)?);
        }
        let (max, ncyc_at) = match kind {
            WaveKind::Pulse => (8, Some(7)),
            WaveKind::Sin => (7, Some(6)),
            // LTspice accepts and ignores a 6th and 7th SFFM value (probe rs1_sffm_x7)
            WaveKind::Sffm => (7, None),
            WaveKind::Exp => (7, None),
            WaveKind::Pwl | WaveKind::Fra | WaveKind::Tones | WaveKind::File => unreachable!(),
        };
        if nums.len() > max {
            return Err(err(
                "syntax:src:args",
                format!("{wname} takes at most {max} arguments, got {}", nums.len()),
            ));
        }
        if kind == WaveKind::Pulse && nums.len() < 5 {
            // LTspice 17.2.4's fatal "requires a minimum of 5 parameters" (V and I, 0-4
            // values; probes fe2/elem/wv_pulse0..4, wv_ipulse1..4, wv_pulse4_sp)
            return Err(err(
                "lt:src:pulse:args",
                format!(
                    "PULSE with {} values (LTspice: requires a minimum of 5 parameters)",
                    nums.len()
                ),
            ));
        }
        if let Some(k) = ncyc_at {
            if nums.len() > k {
                w.ncycles = Some(nums[k]);
                self.diags.feature(format!("lt:src:{wname}:ncycles"));
                nums.truncate(k);
            }
        }
        w.args = nums;
        Ok(w)
    }

    fn behavioral(
        &mut self,
        name: &str,
        kind: InstKind,
        terms: Vec<u32>,
        e: ExprId,
        loc: SrcLoc,
    ) -> Instance {
        let mut i = self.inst(name.to_string(), kind, terms, loc);
        let key = match kind {
            InstKind::BehavioralV => "v",
            InstKind::BehavioralI => "i",
            _ => "r",
        };
        i.params.push(Param {
            key: key.into(),
            value: Value::Expr(e),
        });
        i
    }

    /// SPICE POLY(n): p0 + p1*x1 + ... + pn*xn + p*x1*x1 + p*x1*x2 + ... (terms by degree,
    /// then lexicographic), summed left to right; powers as repeated products.
    fn poly(&mut self, xs: &[ExprId], coeffs: &[f64]) -> ExprId {
        let n = xs.len();
        let mut terms: Vec<Vec<usize>> = vec![vec![]];
        let mut deg = 1;
        while terms.len() < coeffs.len() {
            // combinations with replacement of size deg in lexicographic order
            let mut idx = vec![0usize; deg];
            loop {
                terms.push(idx.clone());
                // next
                let mut k = deg;
                loop {
                    if k == 0 {
                        break;
                    }
                    k -= 1;
                    if idx[k] + 1 < n {
                        idx[k] += 1;
                        for j in k + 1..deg {
                            idx[j] = idx[k];
                        }
                        break;
                    }
                    if k == 0 {
                        idx.clear();
                        break;
                    }
                }
                if idx.is_empty() || terms.len() >= coeffs.len() {
                    break;
                }
            }
            deg += 1;
            if n == 0 {
                break;
            }
        }
        let mut acc: Option<ExprId> = None;
        for (c, t) in coeffs.iter().zip(terms) {
            let mut term = self.pool.konst(*c);
            for v in t {
                term = self.pool.op(Op::Mul, vec![term, xs[v]], true);
            }
            acc = Some(match acc {
                None => term,
                Some(a) => self.pool.op(Op::Add, vec![a, term], true),
            });
        }
        acc.unwrap_or_else(|| self.pool.konst(0.0))
    }

    /// The `x,y` points of a TABLE: parentheses outside `{}` and commas separate (`(0,0) (1,1m)`,
    /// `(0,0,1,1m)`, `0,0,1,1m`); values in the parameter context; an even count of at least 2
    /// (LTspice: "a table needs to be followed by pairs of numbers", probe fe/gt_g5_odd) with
    /// x in any order (LTspice reads them as written: fs-expr `prim::table`).
    fn table_points(&mut self, rest: &str, env: usize) -> Result<Vec<ExprId>, LErr> {
        let mut flat = String::new();
        let mut depth = 0;
        for c in rest.chars() {
            match c {
                '{' => {
                    depth += 1;
                    flat.push(c)
                }
                '}' => {
                    depth -= 1;
                    flat.push(c)
                }
                '(' | ')' if depth == 0 => flat.push(' '),
                _ => flat.push(c),
            }
        }
        let vals = split_args(&flat);
        if vals.len() < 2 || vals.len() % 2 != 0 {
            return Err(err("syntax:abm:table", "TABLE needs (x,y) pairs"));
        }
        let mut pts = Vec::with_capacity(vals.len());
        for v in &vals {
            pts.push(match number_before_dot(v) {
                Some(n) => self.pool.konst(n),
                None => self.eval_text(v, env, PARAM)?,
            });
        }
        Ok(pts)
    }

    /// An expression of `cur=`, `vol=` or `chg=`.
    fn signed_expr(&mut self, text: &str, env: usize) -> Result<ExprId, LErr> {
        self.signed_pwr = true;
        let e = self.eval_text(&self.caret_pow(text, env), env, RUNTIME);
        self.signed_pwr = false;
        e
    }

    /// A charge between two nodes given by an expression (`G` and `B` with `Q=`, `G` with `chg=`):
    /// the element of `C a b Q=...`, so the current from `a` to `b` is its derivative and an
    /// operating point has none.
    fn charge(&mut self, name: &str, a: u32, b: u32, e: ExprId, loc: SrcLoc) -> Result<(), LErr> {
        self.diags.feature("lt:elem:charge-source");
        let value = self.scaled('c', Value::Expr(e))?;
        let mut i = self.inst(name.to_string(), InstKind::ChargeCap, vec![a, b], loc);
        i.params.push(Param {
            key: "q".into(),
            value,
        });
        self.push(i).map(|_| ())
    }

    #[allow(clippy::too_many_arguments)]
    fn elem_eg(
        &mut self,
        card: &ElemCard,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
    ) -> Result<(), LErr> {
        let up = letter.to_ascii_uppercase();
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        let raw = after_tokens(&card.text, 3);
        let low = raw.to_ascii_lowercase();
        let (bkind, lkind) = if letter == 'e' {
            (InstKind::BehavioralV, InstKind::Vcvs)
        } else {
            (InstKind::BehavioralI, InstKind::Vccs)
        };
        // The IBIS-ISS way (IBIS-ISS 1.0): `E1 a b vol='...'`, `G1 a b cur='...'`, `chg='...'`
        let key = if letter == 'e' { "vol" } else { "cur" };
        if low.starts_with(key)
            && let Some(x) = keyed_expr(raw, &[key])
        {
            self.diags.feature(format!("{dp}:elem:{up}:cur-vol"));
            let e = self.signed_expr(x, env)?;
            let i = self.behavioral(name, bkind, vec![a, b], e, loc);
            return self.push(i).map(|_| ());
        }
        if letter == 'g' && low.starts_with(['c', 'q']) {
            if let Some(x) = keyed_expr(raw, &["chg"]) {
                let e = self.signed_expr(x, env)?;
                return self.charge(name, a, b, e, loc);
            }
            if let Some(x) = keyed_expr(raw, &["q"]) {
                let e = self.eval_text(x, env, RUNTIME)?;
                return self.charge(name, a, b, e, loc);
            }
        }
        if kw_at(&low, "value") {
            self.diags.feature(format!("{dp}:elem:{up}:value"));
            let mut t = raw[5..].trim_start();
            t = t.strip_prefix('=').unwrap_or(t).trim();
            // `tripdv=`/`tripdt=` after the expression (LTspice 17.2.4 honours them on
            // E VALUE=, probes f81g e_val_dv10, devprobe/btrip_evdv, btrip_gvdv)
            let (t, opts) = match find_option(t, &["tripdv", "tripdt"]) {
                Some(p) => (t[..p].trim(), &t[p..]),
                None => (t, ""),
            };
            let e = self.eval_text(&self.caret_pow(t, env), env, RUNTIME)?;
            let mut i = self.behavioral(name, bkind, vec![a, b], e, loc);
            self.kv_params(&mut i, &split_tokens(opts), env, dp, up)?;
            mark_btrip(&mut i);
            self.push(i)?;
            return Ok(());
        }
        if kw_at(&low, "table") {
            self.diags.feature(format!("{dp}:abm:table"));
            let t = raw[5..].trim_start();
            let t = t.strip_prefix('=').unwrap_or(t).trim_start();
            // input expression: a {..} group or a token, then [=] pairs
            let (inp, rest) = if t.starts_with('{') {
                let mut depth = 0;
                let mut end = 0;
                for (k, c) in t.char_indices() {
                    match c {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                end = k + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                (&t[..end], &t[end..])
            } else {
                let e = t.find(['=', ' ']).unwrap_or(t.len());
                (&t[..e], &t[e..])
            };
            let x = self.eval_text(inp, env, RUNTIME)?;
            let rest = rest.trim_start();
            let rest = rest.strip_prefix('=').unwrap_or(rest);
            let mut args = vec![x];
            args.extend(self.table_points(rest, env)?);
            let e = self.pool.op(Op::Table, args, true);
            let mut i = self.behavioral(name, bkind, vec![a, b], e, loc);
            // LTspice 17.2.4 trip-cuts E/G `TABLE {x} =` (devprobe btrip_etab, btrip_gtab)
            mark_btrip(&mut i);
            self.push(i)?;
            return Ok(());
        }
        if kw_at(&low, "laplace") {
            self.diags.feature(format!("{dp}:abm:laplace"));
            let t = raw[7..].trim_start();
            let t = t.strip_prefix('=').unwrap_or(t).trim_start();
            // {in} = {H}
            let split = top_level_eq(t)
                .ok_or_else(|| err("syntax:abm:laplace", "LAPLACE needs {input} = {H(s)}"))?;
            let (inp, h) = (t[..split].trim(), t[split + 1..].trim());
            let x = self.eval_text(inp, env, RUNTIME)?;
            return self.laplace_inst(name, letter, vec![a, b], x, h, env, loc);
        }
        if kw_at(&low, "freq") {
            self.diags.feature(format!("{dp}:abm:freq"));
            return self.freq_table(name, letter, vec![a, b], raw[4..].trim(), env, loc);
        }
        if kw_at(&low, "chebyshev") {
            return Err(decline(
                format!("{dp}:abm:chebyshev"),
                "CHEBYSHEV is not supported",
            ));
        }
        if kw_at(&low, "poly") {
            let (n, after) = poly_head(raw)?;
            self.diags.feature(format!("{dp}:elem:{up}:poly"));
            // controlling nodes may be written as groups `(a,b)` / `(a, b)` (probes
            // fe/np_poly_*); only the first 2n node fields are expanded
            let mut ts: Vec<String> = Vec::new();
            let mut nodes = 0;
            // groups written without a space, `POLY(2)(12,11)(15,14)` (probes fe2/expr/pg_e,
            // pg_g): one group per `(...)`
            let after = after.replace(")(", ") (");
            for t in split_args(&after) {
                match node_group(&t) {
                    Some(parts) if nodes < 2 * n && nodes + parts.len() <= 2 * n => {
                        nodes += parts.len();
                        ts.extend(parts.iter().map(|p| p.to_string()));
                        self.diags.feature(format!("{dp}:elem:node-group"));
                    }
                    _ => {
                        nodes += 1;
                        ts.push(t);
                    }
                }
            }
            if ts.len() < 2 * n {
                return Err(err("syntax:poly", "POLY: not enough controlling nodes"));
            }
            let mut xs = Vec::new();
            for k in 0..n {
                let p = self.node_ref(env, &ts[2 * k], Some(loc));
                let m = self.node_ref(env, &ts[2 * k + 1], Some(loc));
                xs.push(self.pool.op(Op::Sub, vec![p, m], true));
            }
            let mut coeffs = Vec::new();
            for c in &poly_coeffs(&ts[2 * n..]) {
                coeffs.push(self.eval_num(c, env)?);
            }
            let e = self.poly(&xs, &coeffs);
            let mut i = self.behavioral(name, bkind, vec![a, b], e, loc);
            // LTspice 17.2.4 trip-cuts E/G POLY(n) (devprobe btrip_epoly; laptop probes
            // E POLY(2), G POLY(1))
            mark_btrip(&mut i);
            self.push(i)?;
            return Ok(());
        }
        // linear: nc+ nc- gain, or LTspice nc+ nc- laplace=H / table=(...) / value=
        if toks.len() < 5 {
            return Err(err(
                format!("syntax:elem:{up}"),
                format!("{name}: expected controlling nodes and a gain"),
            ));
        }
        let cp = self.term(env, &toks[3]);
        let cm = self.term(env, &toks[4]);
        let rest5 = after_tokens(&card.text, 5);
        let r5 = rest5.to_ascii_lowercase();
        if kw_at(&r5, "laplace") {
            self.diags.feature(format!("{dp}:elem:{up}:laplace"));
            let t = rest5[7..].trim_start();
            let t = t.strip_prefix('=').unwrap_or(t).trim();
            let (h, opts) = match find_option(t, &["window", "nfft", "mtol"]) {
                Some(p) => (t[..p].trim(), Some(&t[p..])),
                None => (t, None),
            };
            if opts.is_some() {
                self.diags.push(
                    Severity::Note,
                    "lt:laplace:fft-options",
                    Some(loc),
                    "Laplace window/nfft/mtol options only tune LTspice's FFT method; ignored",
                );
            }
            let p = self.node_ref(env, &toks[3], Some(loc));
            let m = self.node_ref(env, &toks[4], Some(loc));
            let x = self.pool.op(Op::Sub, vec![p, m], true);
            return self.laplace_inst(name, letter, vec![a, b, cp, cm], x, h, env, loc);
        }
        if kw_at(&r5, "table") {
            // `nc+ nc- table(x1,y1,...)` / `table=(...)` / `table (x1,y1) ...`: the table of
            // V(nc+,nc-) (probes fe/gt_g5, gt_g5eq, gt_e5, gt_g5sp; clamped outside, gt_g5out,
            // gt_g5_below; the same values as the form `TABLE {V(nc+,nc-)} = ...`, gt_*_tran)
            self.diags.feature(format!("{dp}:elem:{up}:ctrl-table"));
            let t = rest5[5..].trim_start();
            let t = t.strip_prefix('=').unwrap_or(t);
            let p = self.node_ref(env, &toks[3], Some(loc));
            let m = self.node_ref(env, &toks[4], Some(loc));
            let x = self.pool.op(Op::Sub, vec![p, m], true);
            let mut args = vec![x];
            args.extend(self.table_points(t, env)?);
            let e = self.pool.op(Op::Table, args, true);
            let i = self.behavioral(name, bkind, vec![a, b], e, loc);
            self.push(i)?;
            return Ok(());
        }
        if kw_at(&r5, "value") {
            return Err(decline(
                format!("lt:elem:{up}:ctrl-{}", &r5[..5]),
                format!(
                    "{name}: controlled-source form '{}' is not supported",
                    &rest5[..5]
                ),
            ));
        }
        if toks.len() < 6 {
            return Err(err(
                format!("syntax:elem:{up}"),
                format!("{name}: missing gain"),
            ));
        }
        // `Gain=3` / `gain = 3` (probes fe2/expr/eg_e, eg_g, eg_e_sp)
        let gtext = match kv(&toks[5]) {
            Some((k, v)) if k.eq_ignore_ascii_case("gain") => {
                self.diags.feature(format!("{dp}:elem:{up}:gain-key"));
                v
            }
            _ => toks[5].as_str(),
        };
        let gain = self.eval_value(gtext, env)?;
        let mut extra: Vec<String> = toks[6..].to_vec();
        if letter == 'g'
            && let Some(e) = self.g_dir(name, &mut extra, &gain, &toks[3..5], env, loc, dp)?
        {
            let i = self.behavioral(name, bkind, vec![a, b], e, loc);
            self.push(i)?;
            return Ok(());
        }
        let mut i = self.inst(name.to_string(), lkind, vec![a, b, cp, cm], loc);
        i.params.push(Param {
            key: "value".into(),
            value: gain,
        });
        self.kv_params(&mut i, &extra, env, dp, up)?;
        self.push(i)?;
        Ok(())
    }

    /// LTspice's linear G with `dir=` / `vto=` (undocumented instance keys; LTspice 17.2.4 probes
    /// tests/decks/devprobe/g_dir, g_dir2, g_dir3, g_dir_ac, g_dir_tran; backlog C11/C13):
    /// `d = trunc(dir)` (0 when absent: dir 0.999, 0.5, -0.7, 1e-9 act as 0, +-1.5 as +-1, 2 as
    /// 1). `d = 0` is the plain linear G (vto ignored). Otherwise the one-sided square law
    /// `I = s*gain*max(s*(V(nc+,nc-) - vto), 0)^2`, `s = sign(d)`, vto default 0, independent of
    /// the output voltage (the AC gain is its derivative). Takes both keys out of `rest`;
    /// returns the current expression when the square law applies (then no other key may
    /// follow: declined `lt:elem:G:dir:extra`, not probed).
    #[allow(clippy::too_many_arguments)]
    fn g_dir(
        &mut self,
        name: &str,
        rest: &mut Vec<String>,
        gain: &Value,
        ctrl: &[String],
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Result<Option<ExprId>, LErr> {
        let mut dir = None;
        let mut vto = None;
        let mut keep = Vec::with_capacity(rest.len());
        for t in rest.drain(..) {
            match kv(&t) {
                Some((k, v)) if k.eq_ignore_ascii_case("dir") => dir = Some(v.to_string()),
                Some((k, v)) if k.eq_ignore_ascii_case("vto") => vto = Some(v.to_string()),
                _ => keep.push(t),
            }
        }
        *rest = keep;
        if dir.is_none() && vto.is_none() {
            return Ok(None);
        }
        if dir.is_some() {
            self.diags.feature(format!("{dp}:elem:G:dir"));
        }
        if vto.is_some() {
            self.diags.feature(format!("{dp}:elem:G:vto"));
        }
        let d = match &dir {
            Some(t) => self.eval_num(t, env)?.trunc(),
            None => 0.0,
        };
        if d == 0.0 || d.is_nan() {
            if vto.is_some() {
                self.diags.push(
                    Severity::Notice,
                    "lt:elem:G:vto:ignored",
                    Some(loc),
                    format!("{name}: vto= without a nonzero dir= is ignored (as LTspice)"),
                );
            }
            return Ok(None);
        }
        if !rest.is_empty() {
            return Err(decline(
                "lt:elem:G:dir:extra",
                format!("{name}: other options with dir= are not probed"),
            ));
        }
        let g = match gain {
            Value::Num(x) => self.pool.konst(*x),
            Value::Expr(e) => *e,
            _ => {
                return Err(decline(
                    "lt:elem:G:dir:gain",
                    format!("{name}: dir= with a non-numeric gain"),
                ));
            }
        };
        let v0 = match &vto {
            Some(t) => match self.eval_value(t, env)? {
                Value::Num(x) => self.pool.konst(x),
                Value::Expr(e) => e,
                _ => {
                    return Err(decline(
                        "lt:elem:G:vto:value",
                        format!("{name}: vto= is not a number"),
                    ));
                }
            },
            None => self.pool.konst(0.0),
        };
        let p = self.node_ref(env, &ctrl[0], Some(loc));
        let m = self.node_ref(env, &ctrl[1], Some(loc));
        let v = self.pool.op(Op::Sub, vec![p, m], true);
        let mut x = self.pool.op(Op::Sub, vec![v, v0], true);
        let mut k = g;
        if d < 0.0 {
            x = self.pool.op(Op::Neg, vec![x], true);
            k = self.pool.op(Op::Neg, vec![k], true);
        }
        let zero = self.pool.konst(0.0);
        let x = self.pool.op(Op::Max, vec![x, zero], true);
        let kx = self.pool.op(Op::Mul, vec![k, x], true);
        Ok(Some(self.pool.op(Op::Mul, vec![kx, x], true)))
    }

    /// The `.model name LAPLACE ...` of a `U` line of SIMetrix, and the scope it stands in.
    fn laplace_model(&self, toks: &[String], env: usize) -> Option<(String, usize)> {
        let low = toks.get(5)?.to_lowercase();
        let lib = self.lib;
        let mut cur = Some(env);
        while let Some(e) = cur {
            if let Some(defs) = self.own_models(e, &low) {
                let m = &lib.models[*defs.last()?];
                return (m.type_name == "laplace").then(|| (m.body.clone(), e));
            }
            cur = self.envs[e].parent;
        }
        None
    }

    /// `U1 p n cp cn model VOLTAGE_MODE=0` with `.model model LAPLACE EXPR="H(s)"` (public SIMetrix
    /// manual): the current `H(s) V(cp,cn)` from p through the part to n. The words for the
    /// numerical convolution have no meaning here.
    fn elem_laplace_u(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        body: &str,
        scope: usize,
    ) -> Result<(), LErr> {
        let no = |what: String| decline("sx:elem:U:laplace", format!("{name}: {what}"));
        let mut current = false;
        for t in &toks[6..] {
            match kv(t) {
                Some((k, v)) if k.eq_ignore_ascii_case("voltage_mode") => {
                    current = self.eval_num(v, env)? == 0.0;
                }
                _ => return Err(no(format!("{t} on a LAPLACE element is not supported"))),
            }
        }
        if !current {
            return Err(no(
                "a LAPLACE element runs with VOLTAGE_MODE=0 (output is a current) only".into(),
            ));
        }
        let mut h = None;
        let words = split_tokens(body);
        for t in &words {
            let k = kv(t).map(|(k, v)| (k.to_ascii_lowercase(), v));
            match k {
                Some((k, v)) if k == "expr" => h = Some(v),
                Some((k, _)) if k == "conv_n" || k.starts_with("impulse_") => {}
                _ => return Err(no(format!("{t} in a LAPLACE model is not supported"))),
            }
        }
        let h = h.ok_or_else(|| no("the LAPLACE model has no EXPR".into()))?;
        let low = h.to_ascii_lowercase();
        if !self.log_told && low.replace(' ', "").contains("log(") {
            self.log_told = true;
            self.diags.push(
                Severity::Warning,
                "sx:laplace:log",
                Some(loc),
                format!(
                    "{name}: LOG in a LAPLACE model is read as the natural logarithm (base e); \
                     LN() and LOG10() say it without doubt"
                ),
            );
        }
        let terms: Vec<u32> = toks[1..5].iter().map(|n| self.term(env, n)).collect();
        let p = self.node_ref(env, &toks[3], Some(loc));
        let m = self.node_ref(env, &toks[4], Some(loc));
        let x = self.pool.op(Op::Sub, vec![p, m], true);
        self.laplace_inst(name, 'u', terms, x, h, scope, loc)
    }

    #[allow(clippy::too_many_arguments)]
    fn laplace_inst(
        &mut self,
        name: &str,
        letter: char,
        terms: Vec<u32>,
        input: ExprId,
        h: &str,
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let htext = self.caret_pow(unbrace(h), env);
        let ast = self.parsed(&htext, env)?;
        let mut konst = |a: &Ast| -> Result<f64, LErr> {
            // `!=` is accepted here, unlike in a parameter (probe ltcards/lap_ne)
            let id = self.lower(a, env, LAPLACE, None)?;
            self.pool.get_const(id).ok_or_else(|| {
                decline(
                    "lt:laplace:non-constant",
                    "Laplace coefficient is not a constant",
                )
            })
        };
        let r = laplace::rational(&ast, &mut konst);
        // Evaluated directly at s = jω (`.ac`, OP); in `.tran` the device looks for a sum. A `U`
        // always: it may have a pole at s = 0
        let tree = |e: &LErr| e.key == "lt:laplace:non-rational";
        let (num, den, h) = if letter == 'u' || r.as_ref().is_err_and(tree) {
            (vec![], vec![], Some(laplace::direct(&ast, &mut konst)?))
        } else {
            let (num, den) = laplace::normalize(r?)?;
            (num, den, None)
        };
        let lp = Laplace { input, num, den, h };
        if lp.h.is_some() {
            self.diags.feature("lt:laplace:direct");
        }
        let mut i = self.inst(name.to_string(), InstKind::Laplace, terms, loc);
        i.laplace = Some(lp);
        i.params.push(Param {
            key: "output".into(),
            value: Value::Str(if letter == 'e' { "v" } else { "i" }.into()),
        });
        if letter == 'u' {
            i.params.push(Param {
                key: "near_dc".into(),
                value: Value::Num(1.0),
            });
        }
        self.push(i)?;
        Ok(())
    }

    /// `E1 a b FREQ {input} = [DB|MAG] [DEG|RAD] [R_I] (f, size, phase) ...`.
    #[allow(clippy::too_many_arguments)]
    fn freq_table(
        &mut self,
        name: &str,
        letter: char,
        terms: Vec<u32>,
        text: &str,
        env: usize,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let bad = |m: &str| err("syntax:abm:freq", format!("{name}: FREQ {m}"));
        let text = text.strip_prefix('=').unwrap_or(text).trim_start();
        let at = top_level_eq(text).ok_or_else(|| bad("needs {input} = (f, size, phase) ..."))?;
        let input = self.eval_text(text[..at].trim(), env, RUNTIME)?;
        let flat = text[at + 1..].replace(['(', ')'], " ");
        let (mut mag, mut rad, mut ri, mut v) = (false, false, false, Vec::new());
        for t in split_args(&flat) {
            match t.to_ascii_lowercase().as_str() {
                "db" => mag = false,
                "mag" => mag = true,
                "deg" => rad = false,
                "rad" => rad = true,
                "r_i" => ri = true,
                w if w.starts_with("delay") => {
                    return Err(decline(
                        "lt:abm:freq:delay",
                        format!("{name}: DELAY= on a FREQ table is not supported"),
                    ));
                }
                _ => v.push(self.eval_num(&t, env)?),
            }
        }
        if v.is_empty() || v.len() % 3 != 0 || v.iter().any(|x| !x.is_finite()) {
            return Err(bad("needs whole rows of frequency, size and phase"));
        }
        // a size of 0 is -2000 dB, as in LTspice
        let db = |m: f64| fs_spec::fmax(20.0 * fs_libm::log10(m), -2000.0);
        let deg = 180.0 / std::f64::consts::PI;
        let mut rows: Vec<[f64; 3]> = Vec::with_capacity(v.len() / 3);
        for r in v.chunks_exact(3) {
            rows.push(match (ri, mag, rad) {
                (true, ..) => {
                    let (size, a) = (fs_libm::hypot(r[1], r[2]), fs_libm::atan2(r[2], r[1]));
                    [r[0], db(size), a * deg]
                }
                (_, m, a) => {
                    if m && r[1] < 0.0 {
                        return Err(bad("with a negative size"));
                    }
                    let size = if m { db(r[1]) } else { r[1] };
                    [r[0], size, if a { r[2] * deg } else { r[2] }]
                }
            });
        }
        if rows[0][0] < 0.0 || rows.windows(2).any(|w| w[1][0] <= w[0][0]) {
            return Err(bad("needs rising frequencies from 0 Hz"));
        }
        // phases folded into +-180 degrees (3.1416 rad), as instruments write them: without the jumps
        if rows.iter().all(|r| r[2].abs() <= 180.01) {
            for k in 1..rows.len() {
                // (a step of 180 degrees is no jump, also written as 3.1416 rad: 0.01 degrees more)
                let turns = (rows[k][2] - rows[k - 1][2]) / 360.0;
                rows[k][2] -= 360.0 * (turns.abs() - 180.01 / 360.0).ceil().copysign(turns);
            }
        }
        self.freq_rows
            .push((loc, rows[0][0], rows[rows.len() - 1][0]));
        let mut i = self.inst(name.to_string(), InstKind::Laplace, terms, loc);
        i.laplace = Some(Laplace {
            input,
            num: vec![],
            den: vec![],
            h: Some(fs_ir::HExpr::Table(rows)),
        });
        i.params.push(Param {
            key: "output".into(),
            value: Value::Str(if letter == 'e' { "v" } else { "i" }.into()),
        });
        self.push(i).map(|_| ())
    }

    /// What the analyses of `c` ask of the `FREQ` tables: `.tran` is refused, a frequency outside
    /// a table is named once.
    fn freq_range(&mut self, c: &Circuit) {
        let Some(&(loc, ..)) = self.freq_rows.first() else {
            return;
        };
        let (mut lo, mut hi, mut dc) = (f64::INFINITY, 0.0, false);
        for a in &c.analyses {
            match a {
                Analysis::Ac {
                    fstart,
                    fstop,
                    list,
                    ..
                }
                | Analysis::Noise {
                    fstart,
                    fstop,
                    list,
                    ..
                } => {
                    let ends = [*fstart, *fstop];
                    for &f in if list.is_empty() { &ends[..] } else { list } {
                        (lo, hi) = (fs_spec::fmin(lo, f), fs_spec::fmax(hi, f));
                    }
                }
                Analysis::Tran { .. } => {
                    return self.diags.push(
                        Severity::Unsupported,
                        "lt:abm:freq:tran",
                        Some(loc),
                        "a FREQ table has no .tran (.op, .dc and .ac work); measured S-parameters \
                         as a file run in .tran: a .snp card or fastspice snp",
                    );
                }
                _ => dc = true,
            }
            if let Analysis::Hb { tones, .. } = a {
                for (f, n) in tones.iter().zip(a.hb_orders().unwrap_or_default()) {
                    hi = fs_spec::fmax(hi, f * f64::from(n));
                }
            }
        }
        let out = |&&(_, a, b): &&(SrcLoc, f64, f64)| lo < a || hi > b || dc && a > 0.0;
        let n = self.freq_rows.iter().filter(out).count();
        if let Some(&(loc, a, b)) = self.freq_rows.iter().find(out) {
            self.diags.push(
                Severity::Warning,
                "lt:abm:freq:range",
                Some(loc),
                format!(
                    "{n} FREQ table(s) used outside their rows (this one: {a} Hz to {b} Hz): the \
                     first or last row holds there, at 0 Hz as a real gain"
                ),
            );
        }
    }

    fn elem_fh(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
    ) -> Result<(), LErr> {
        let up = letter.to_ascii_uppercase();
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        let t3 = toks[3].to_ascii_lowercase();
        if t3.starts_with("poly") {
            let joined = toks[3..].join(" ");
            let (n, after) = poly_head(&joined)?;
            self.diags.feature(format!("{dp}:elem:{up}:poly"));
            let ts = split_args(after);
            if ts.len() < n {
                return Err(err("syntax:poly", "POLY: not enough controlling sources"));
            }
            let mut xs = Vec::new();
            for t in &ts[..n] {
                xs.push(self.current_ref(env, t, loc, None));
            }
            let mut coeffs = Vec::new();
            for c in &poly_coeffs(&ts[n..]) {
                coeffs.push(self.eval_num(c, env)?);
            }
            let e = self.poly(&xs, &coeffs);
            let kind = if letter == 'f' {
                InstKind::BehavioralI
            } else {
                InstKind::BehavioralV
            };
            let mut i = self.behavioral(name, kind, vec![a, b], e, loc);
            // LTspice 17.2.4 trip-cuts F/H POLY(n) (devprobe btrip_hpoly; laptop probe
            // F POLY(1))
            mark_btrip(&mut i);
            self.push(i)?;
            return Ok(());
        }
        // `F1 a b VALUE={expr}` / `H1 a b VALUE={expr}`: `B1 a b I={expr}` / `V={expr}` (probe
        // ltcards/fh_value)
        if toks.len() == 4
            && let Some((k, v)) = kv(&toks[3])
            && k.eq_ignore_ascii_case("value")
        {
            self.diags.feature(format!("{dp}:elem:{up}:value"));
            let e = self.eval_text(v, env, RUNTIME)?;
            let kind = if letter == 'f' {
                InstKind::BehavioralI
            } else {
                InstKind::BehavioralV
            };
            let i = self.behavioral(name, kind, vec![a, b], e, loc);
            self.push(i)?;
            return Ok(());
        }
        if toks.len() < 5 {
            return Err(err(
                format!("syntax:elem:{up}"),
                format!("{name}: expected a controlling source and a gain"),
            ));
        }
        let kind = if letter == 'f' {
            InstKind::Cccs
        } else {
            InstKind::Ccvs
        };
        let gain = self.eval_value(&toks[4], env)?;
        let mut i = self.inst(name.to_string(), kind, vec![a, b], loc);
        i.params.push(Param {
            key: "value".into(),
            value: gain,
        });
        self.kv_params(&mut i, &toks[5..], env, dp, up)?;
        let ctrl = cat(&self.envs[env].prefix, &toks[3].to_lowercase());
        let id = self.push(i)?;
        self.pending_controls.push((id, vec![ctrl], loc));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn elem_b(
        &mut self,
        card: &ElemCard,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Result<(), LErr> {
        let a = self.term(env, &toks[1]);
        let b = self.term(env, &toks[2]);
        // LTspice's `NoJacob` flag, anywhere after the nodes (probes fe2/expr/nj_*,
        // fe2/elem/br_nojacob_before): the B source's derivative stamps are left out (fs-dev
        // behavioral, instance flag `nojacob`)
        let (stripped, nojacob) = strip_word(after_tokens(&card.text, 3), "nojacob");
        let mut raw = stripped.as_str();
        // `Rpar=`/`Cpar=` may stand before `I=` (LTspice 17.2.4, probes
        // fe2/elem/br_rpar_before, br_cpar_before); other words there are not probed (`ic=0
        // I=1m` gives 0 A, br_ic_before; an unknown one is fatal, br_unknown_before)
        let mut pre: Vec<String> = Vec::new();
        loop {
            let t = after_tokens(raw, 0);
            let first = split_tokens(t).into_iter().next().unwrap_or_default();
            let is_pre = kv(&first).is_some_and(|(k, _)| {
                matches!(k.to_ascii_lowercase().as_str(), "rpar" | "cpar" | "laplace")
            });
            if !is_pre {
                break;
            }
            pre.push(first);
            raw = after_tokens(raw, 1);
        }
        if raw.starts_with(['q', 'Q'])
            && let (Some(x), true, false) = (keyed_expr(raw, &["q"]), pre.is_empty(), nojacob)
        {
            let e = self.eval_text(x, env, RUNTIME)?;
            return self.charge(name, a, b, e, loc);
        }
        let mut ch = raw.chars();
        let k = ch.next().unwrap_or(' ').to_ascii_lowercase();
        let after = ch.as_str().trim_start();
        // `I{expr}` / `V{expr}` without `=` is `I={expr}` (probes br_curly, br_curly_if,
        // br_curly_v)
        let body = match after.strip_prefix('=') {
            Some(b) => b,
            None if after.starts_with('{') && matches!(k, 'v' | 'i' | 'r') => {
                self.diags.feature(format!("{dp}:elem:B:brace-value"));
                after
            }
            None => {
                return Err(err(
                    "syntax:elem:B",
                    format!("{name}: expected V=, I=, R= or Q="),
                ));
            }
        };
        let opts_list = [
            "rpar",
            "cpar",
            "ic",
            "tripdv",
            "tripdt",
            "laplace",
            "window",
            "nfft",
            "mtol",
            "noiseless",
        ];
        let (expr, opts) = match find_option(body, &opts_list) {
            Some(p) => (&body[..p], &body[p..]),
            None => (body, ""),
        };
        let kind = match k {
            'v' => InstKind::BehavioralV,
            'i' => InstKind::BehavioralI,
            'r' => InstKind::BehavioralR,
            _ => {
                return Err(err(
                    "syntax:elem:B",
                    format!("{name}: expected V=, I=, R= or Q="),
                ));
            }
        };
        self.diags.feature(format!("{dp}:elem:B:{k}"));
        let e = self.eval_text(expr.trim(), env, RUNTIME)?;
        let mut otoks = pre;
        // `laplace=H(s)`, before or (then blanks may stand in H) after `V=`/`I=`
        let mut h: Option<String> = None;
        if let Some(pos) = otoks
            .iter()
            .position(|t| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("laplace")))
        {
            h = kv(&otoks.remove(pos)).map(|(_, v)| v.to_string());
        }
        // (`find_option` does not look at the very start)
        let opts = format!(" {opts}");
        match find_option(&opts, &["laplace"]) {
            Some(p) if h.is_none() => {
                let t = opts[p + "laplace".len()..].trim_start();
                let t = t.strip_prefix('=').unwrap_or(t);
                let end = find_option(t, &opts_list).unwrap_or(t.len());
                h = Some(t[..end].trim().to_string());
                otoks.extend(split_tokens(&opts[..p]));
                otoks.extend(split_tokens(&t[end..]));
            }
            _ => otoks.extend(split_tokens(&opts)),
        }
        // Rpar on an I= source: a resistor across the source whose current is part of I(B)
        // (I(B1) = 2 mA for `I=1m Rpar=1k` at 1 V, probes br_rpar_after, br_rpar_before,
        // br_rpar_expr, br_rpar_tran), synthesized as the plain resistor `<name>#rpar` like
        // Cpar below (I(B) sums it: fs-core plan `whole_element_currents`); on V= it is
        // LTspice's fatal "Parallel resistance is only allowed for behavioral current sources"
        // (br_rpar_v); R= is not probed. It was
        // lowered into the expression as `expr + V(n+,n-)/Rpar`, where the run-time ops
        // saturate at 1e200, so a node pushed beyond that by a saturated source (`I=x/0`) got
        // a capped resistor current with an uncapped tangent and never converged; LTspice's
        // Rpar is never saturated (probes fe2/expr/rp_div0 = rp_div0_sep: 9.99998999e202 V).
        // As a separate resistor it also keeps its stamps under NoJacob (probes nj_rpar_fp/
        // _isw), conducts for the floating-node check (core/float_brpar) and is not scaled by
        // OP source stepping (core/srcstep_rpar*).
        let mut rpar: Option<Value> = None;
        if let Some(pos) = otoks
            .iter()
            .position(|t| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("rpar")))
        {
            let t = otoks.remove(pos);
            let v = kv(&t).map(|(_, v)| v.to_string()).unwrap_or_default();
            match k {
                'i' => {
                    self.diags.feature(format!("{dp}:elem:B:I:rpar"));
                    let rv = self.eval_inst_num(&v, env)?;
                    if !(rv.is_finite() && rv != 0.0) {
                        return Err(decline(
                            "lt:elem:B:I:rpar",
                            format!("{name}: Rpar={rv} is not probed"),
                        ));
                    }
                    rpar = Some(self.scaled('r', Value::Num(rv))?);
                }
                'v' => {
                    return Err(err(
                        "lt:elem:B:V:rpar",
                        format!(
                            "{name}: Rpar on a V= source (LTspice: Parallel resistance is only allowed for behavioral current sources)"
                        ),
                    ));
                }
                _ => {
                    return Err(decline(
                        "lt:elem:B:R:rpar",
                        format!("{name}: Rpar on an R= source is not supported"),
                    ));
                }
            }
        }
        // Cpar on an I= source: a capacitor across the source whose current is part of I(B),
        // in the transient and in AC (LTspice 17.2.4 probes tests/decks/decl1/b_cpar_op,
        // b_cpar_tran, b_cpar_ac, b_cpar_m, fe2/elem/br_cpar_before), synthesized as
        // `<name>#cpar` (I(B) sums it: fs-core plan `whole_element_currents`); Cpar=0 is no
        // capacitor. V= and R= are not probed and stay declined (device check_known).
        let mut cpar: Option<Value> = None;
        if k == 'i'
            && let Some(pos) = otoks
                .iter()
                .position(|t| kv(t).is_some_and(|(k, _)| k.eq_ignore_ascii_case("cpar")))
        {
            let t = otoks.remove(pos);
            let v = kv(&t).map(|(_, v)| v.to_string()).unwrap_or_default();
            self.diags.feature(format!("{dp}:elem:B:I:cpar"));
            let cv = self.eval_inst_num(&v, env)?;
            if !cv.is_finite() || cv < 0.0 {
                return Err(decline(
                    "lt:elem:B:I:cpar",
                    format!("{name}: Cpar={cv} is not probed"),
                ));
            }
            if cv != 0.0 {
                cpar = Some(self.scaled('c', Value::Num(cv))?);
            }
        }
        if let Some(h) = h {
            self.b_laplace(name, k, vec![a, b], e, &h, &otoks, nojacob, env, loc, dp)?;
        } else {
            let mut i = self.behavioral(name, kind, vec![a, b], e, loc);
            self.kv_params(&mut i, &otoks, env, dp, 'B')?;
            if k != 'r' {
                mark_btrip(&mut i);
            } else {
                i.params[0].value = self.scaled('r', i.params[0].value.clone())?;
            }
            if nojacob {
                self.diags.feature("lt:elem:B:nojacob");
                i.params.push(Param {
                    key: "nojacob".into(),
                    value: Value::Num(1.0),
                });
            }
            self.push(i)?;
        }
        if let Some(r) = rpar {
            self.synth(name, "rpar", InstKind::Resistor, a, b, r, loc)?;
        }
        if let Some(c) = cpar {
            self.synth(name, "cpar", InstKind::Capacitor, a, b, c, loc)?;
        }
        Ok(())
    }

    /// `B1 a b V=x laplace=H(s)` (also `I=`): the Laplace source of E and G with the input x
    /// (LTspice 17.2.4 and 26.2.1: the same `.ac`, `.tran` and `.noise` as E/G, `^` in
    /// H is power). `ic=` (LTspice: only in `.op`), NoJacob (LTspice: 0 in `.ac`) and `R=` are
    /// refused; `tripdv`/`tripdt` change nothing there either.
    #[allow(clippy::too_many_arguments)]
    fn b_laplace(
        &mut self,
        name: &str,
        k: char,
        terms: Vec<u32>,
        x: ExprId,
        h: &str,
        rest: &[String],
        nojacob: bool,
        env: usize,
        loc: SrcLoc,
        dp: &str,
    ) -> Result<(), LErr> {
        self.diags.feature(format!("{dp}:elem:B:laplace"));
        let no = |key: &str, what: &str| {
            Err(decline(
                format!("lt:elem:B:laplace:{key}"),
                format!("{name}: {what} together with laplace= is not supported"),
            ))
        };
        if k == 'r' {
            return no("r", "R=");
        }
        if nojacob {
            return no("nojacob", "NoJacob");
        }
        for t in rest {
            let key = kv(t).map_or(t.as_str(), |(k, _)| k).to_ascii_lowercase();
            match key.as_str() {
                "window" | "nfft" | "mtol" => self.diags.push(
                    Severity::Note,
                    "lt:laplace:fft-options",
                    Some(loc),
                    "Laplace window/nfft/mtol options only tune LTspice's FFT method; ignored",
                ),
                "tripdv" | "tripdt" => self.diags.push(
                    Severity::Note,
                    "lt:elem:B:laplace:trip",
                    Some(loc),
                    format!("{name}: {key} has no effect together with laplace=; ignored"),
                ),
                _ => return no(&key, t),
            }
        }
        let letter = if k == 'v' { 'e' } else { 'g' };
        self.laplace_inst(name, letter, terms, x, h, env, loc)
    }

    fn elem_semi(
        &mut self,
        toks: &[String],
        name: &str,
        env: usize,
        loc: SrcLoc,
        letter: char,
        dp: &str,
    ) -> Result<(), LErr> {
        // `Q1 c b e [s] model`, as LTspice exports a transistor with a substrate pin: the node s
        // (LTspice 17.2.4)
        let mut plain = Vec::new();
        let node = toks
            .get(4)
            .and_then(|t| t.strip_prefix('[')?.strip_suffix(']'));
        if let ('q', Some(t)) = (letter, node) {
            plain = toks.to_vec();
            plain[4] = t.to_string();
        }
        let toks = if plain.is_empty() { toks } else { &plain };
        let up = letter.to_ascii_uppercase();
        // candidate model positions; the model is found by name, also when the name reads as a
        // number (`D1 a b 300pA`, `.model 300pA D(...)`): LTspice 17.2.4, probes
        // tests/decks/front/fe/mn_{d,s,w,m_vd3,m_vd4,m_nmos,q,j}. For M and Q the first
        // position that names a model wins (4 before 5: `Q1 c b e 100 2` with models 100 and 2
        // is model 100 with area 2, `mn_q_both`; `Q1 c b e qa qb` is model qa, `mn_q_names`;
        // NMOS/PMOS models at both 4 and 5 take token 5, below).
        let cands: &[usize] = match letter {
            'd' => &[3],
            's' => &[5],
            'w' => &[4],
            // `[sub]` is the node also when a model has that name
            'q' if !plain.is_empty() => &[5],
            'm' | 'q' => &[4, 5],
            'j' | 'z' => &[4],
            _ => &[],
        };
        // a model of the element's family at any candidate position first (fe2/elem/dm_*),
        // then any model (reported as a misfit below)
        let mut found: Option<(usize, ModelId)> = None;
        // a binned model set `t.1`, `t.2`, ... (MOSFETs) comes before a plain model `t`
        // (probes devprobe/bsim4_bb_plain_*); the member is chosen by L/W below
        let mut bin_set: Option<Vec<(ModelId, bool)>> = None;
        if letter == 'm' {
            for &p in cands {
                if let Some(t) = toks.get(p).filter(|t| kv(t).is_none()) {
                    if let Some(set) = self.find_model_set(env, t)? {
                        found = Some((p, set[0].0));
                        bin_set = Some(set);
                        break;
                    }
                }
            }
        }
        for typed in [true, false] {
            if found.is_some() {
                break;
            }
            for &p in cands {
                if let Some(t) = toks.get(p) {
                    if kv(t).is_some() {
                        continue;
                    }
                    let m = if typed {
                        self.find_model_typed(env, t, letter)?
                    } else {
                        self.find_model(env, t)?
                    };
                    if let Some(m) = m {
                        found = Some((p, m));
                        break;
                    }
                }
            }
            if found.is_some() {
                break;
            }
        }
        // P3: a PSpice-dialect card may name a built-in standard-library model
        if found.is_none()
            && dp == "ps"
            && let Some(std) = self.lib.ps_stdlib
        {
            for &p in cands {
                let Some(t) = toks.get(p).filter(|t| kv(t).is_none()) else {
                    continue;
                };
                let low = t.to_lowercase();
                if let Some(&def) = self.lib.scopes[std].models.get(&low) {
                    let m = self.instantiate_model(def, 0)?;
                    self.ps_stdlib_used(&low, loc);
                    found = Some((p, m));
                    break;
                }
            }
        }
        let Some((mp, model)) = found else {
            // the last candidate that is no number (`Q1 c b e model 1.5`: 1.5 is the area)
            let words = |num: bool| {
                (cands.iter().rev())
                    .filter_map(|&p| toks.get(p))
                    .find(|t| kv(t).is_none() && (num || si_value(t).is_none()))
            };
            let mname = words(false)
                .or_else(|| words(true))
                .cloned()
                .unwrap_or_default();
            let msg = match toks[0].to_ascii_lowercase().as_str() {
                w if !mname.is_empty() && w != "subckt" => {
                    format!("{name}: model {mname} not found")
                }
                "subckt" => "SUBCKT without its dot: this line has to begin with .SUBCKT".into(),
                w => format!("{w}: no element line (nodes and model are missing)"),
            };
            return Err(self.unresolved(format!("lt:model:unresolved:{up}"), msg));
        };
        // M with NMOS/PMOS models at both 4 and 5: LTspice takes token 5 (4 nodes; the bulk
        // node keeps the model's name). Probes fe/mn_m_nmos_names (model mb, bulk node ma
        // floating) and fe/mn_m_nmos_bulk (model ma, bulk node mb). VDMOS keeps token 4
        // (3 nodes, mn_m_names).
        let (mp, model) = {
            let is_mos = |t: &str| matches!(t, "nmos" | "pmos");
            let mut r = (mp, model);
            if letter == 'm' && mp == 4 && is_mos(&self.models[model as usize].type_name) {
                if let Some(t5) = toks.get(5).filter(|t| kv(t).is_none()) {
                    if let Some(m5) = self.find_model_typed(env, t5, letter)? {
                        if is_mos(&self.models[m5 as usize].type_name) {
                            r = (5, m5);
                            // the bulk node merely shares a set's name (token 5 is the model)
                            bin_set = None;
                        }
                    }
                }
            }
            r
        };
        let model = match bin_set {
            // the member is chosen by L and W below
            Some(_) => model,
            None => self.vary_copy(name, model)?,
        };
        let mtype = self.models[model as usize].type_name.clone();
        let mkeys: Vec<String> = self.models[model as usize]
            .params
            .iter()
            .map(|p| p.key.to_string())
            .collect();
        let (kind, ctrl_tok) = match (letter, mtype.as_str()) {
            ('d', "d") => {
                if mkeys
                    .iter()
                    .any(|k| IDEAL_DIODE_PARAMS.contains(&k.as_str()))
                {
                    self.diags.feature("lt:model:D:ideal");
                    (InstKind::IdealDiode, None)
                } else {
                    (InstKind::Diode, None)
                }
            }
            ('s', "sw") => {
                // level=2 needs Vh != 0 (either sign: sw_level2_vhpos, sw_level2_vhneg run
                // alike): else LTspice's fatal "Missing negative hysteresis in model" (probes
                // fe2/elem/sw_level2, sw_level2_novh, sw_level2_vh0_eps, sw_ilimit_l2)
                if self.model_num(model, "level") == Some(2.0)
                    && !self.model_num(model, "vh").is_some_and(|v| v != 0.0)
                {
                    return Err(err(
                        "lt:model:SW:level2-vh",
                        format!(
                            "{name}: a level=2 switch model needs Vh != 0 (LTspice: Missing negative hysteresis)"
                        ),
                    ));
                }
                (InstKind::LtSwitch, None)
            }
            ('s', "vswitch") => (InstKind::PSwitch, None),
            ('w', "csw") => (InstKind::LtCSwitch, Some(3)),
            ('w', "iswitch") => (InstKind::PCSwitch, Some(3)),
            ('m', "vdmos") => (InstKind::Vdmos, None),
            ('m', "nmos" | "pmos") => {
                let level = self.model_num(model, "level").unwrap_or(1.0);
                // SIMetrix's level 17, a level 1 with its own gate-drain charge; its older cards
                // say LEVEL=7 and have one of these words (its public manual)
                let l17 = level as i64 == 17
                    || level as i64 == 7
                        && (mkeys.iter()).any(|k| {
                            matches!(
                                k.as_str(),
                                "cgdmax" | "cgdmin" | "xg1cgd" | "xg2cgd" | "vtcgd"
                            )
                        });
                match level as i64 {
                    _ if l17 => (InstKind::Mos1, None),
                    1 => (InstKind::Mos1, None),
                    2 => (InstKind::Mos2, None),
                    3 => (InstKind::Mos3, None),
                    // LTspice reads LEVEL=7 like LEVEL=8 (BSIM3; probe level7.net, F9)
                    7 | 8 | 49 => (InstKind::Bsim3, None),
                    // LTspice runs BSIM4 4.6.1 for LEVEL=14 and 54 alike (probe bsim4_ver)
                    14 | 54 => (InstKind::Bsim4, None),
                    l => {
                        return Err(decline(
                            format!("lt:model:{mtype}:level{l}"),
                            format!("MOSFET level {l} is not supported"),
                        ));
                    }
                }
            }
            ('q', "npn" | "pnp" | "lpnp") => (InstKind::Bjt, None),
            ('j', "njf" | "pjf") => (InstKind::Jfet, None),
            ('z', "nigbt" | "pigbt") => (InstKind::Igbt, None),
            ('z', "nmf" | "pmf") => {
                return Err(decline(
                    format!("lt:model:{mtype}"),
                    format!(
                        "{name}: MESFETs (.model {}) are not supported",
                        mtype.to_uppercase()
                    ),
                ));
            }
            _ => {
                return Err(err(
                    format!("lt:model:type:{up}:{mtype}"),
                    format!("{name}: model type {mtype} does not fit element {up}"),
                ));
            }
        };
        let node_end = match ctrl_tok {
            Some(c) => c,
            None => mp,
        };
        if kind != InstKind::Vdmos && letter == 'm' && mp == 4 {
            return Err(err(
                "syntax:elem:M",
                format!("{name}: a {mtype} MOSFET needs 4 nodes"),
            ));
        }
        let terms: Vec<u32> = toks[1..node_end]
            .iter()
            .map(|n| self.term(env, n))
            .collect();
        let mut i = self.inst(name.to_string(), kind, terms, loc);
        i.model = Some(model);
        if let Some(c) = ctrl_tok {
            let ctrl = cat(&self.envs[env].prefix, &toks[c].to_lowercase());
            let mut rest: Vec<String> = Vec::new();
            for t in &toks[mp + 1..] {
                rest.push(t.clone());
            }
            self.flags_and_values(&mut i, &rest, env, dp, up)?;
            let id = self.push(i)?;
            self.pending_controls.push((id, vec![ctrl], loc));
            return Ok(());
        }
        let rest: Vec<String> = toks[mp + 1..].to_vec();
        self.flags_and_values(&mut i, &rest, env, dp, up)?;
        if let Some(set) = &bin_set {
            // probed for BSIM3 and BSIM4 (bsim4_bb_bsim3, bsim4_bb_*) only
            if !matches!(kind, InstKind::Bsim3 | InstKind::Bsim4) {
                return Err(decline(
                    "lt:model:bin:level",
                    format!("{name}: binned model sets are supported for BSIM3/BSIM4 only"),
                ));
            }
            let m = self.select_bin(name, set, &i)?;
            let m = self.vary_copy(name, m)?;
            // every member must give the element kind of the first (type and level)
            let same = {
                let (a, b) = (&self.models[m as usize], &self.models[model as usize]);
                a.type_name == b.type_name
                    && self.model_num(m, "level") == self.model_num(model, "level")
            };
            if !same {
                return Err(decline(
                    "lt:model:bin:mixed",
                    format!("{name}: the binned model set mixes types or levels"),
                ));
            }
            self.diags.feature(format!("{dp}:model:bin"));
            i.model = Some(m);
        }
        self.model_t_abs(&mut i, name, up, loc)?;
        self.mos_series(&mut i, name, loc)?;
        // SW `Lser > 0` at level 1: a series inductance in the switch branch, n1 -[S]- x -[L]-
        // n2 (probes front/fe2/sw/tr_lser, front/coverage/sw_lser_dcbias). The switch
        // keeps its law on V(n1) - V(x) and is told by `#lser` that its model's Lser is this
        // inductor. Level 2 ignores Lser (LTspice: "Unrecognized parameter").
        // With `Ilimit` or `Vser` (probes devprobe/sw_lser_*, front/coverage/sw_lser_*)
        // LTspice's limit and one-way rule read the WHOLE element's `V(n1) - V(n2) + Vser`, so
        // the switch gets n2 as a fifth (sense) terminal; law and transient start in
        // fs-dev switch.rs. Declined: `Von`/`Voff` with Lser (no corpus model).
        if kind == InstKind::LtSwitch && self.model_num(model, "level") != Some(2.0) {
            if let Some(l) = self
                .model_num(model, "lser")
                .filter(|l| *l > 0.0 && l.is_finite())
            {
                let mps = &self.models[model as usize].params;
                let given = |k: &str| {
                    mps.iter()
                        .rev()
                        .find(|p| p.key == k)
                        .map(|p| p.value != Value::Num(0.0))
                };
                if given("von").is_some() || given("voff").is_some() {
                    return Err(decline(
                        format!("{dp}:model:SW:lser:vonvoff"),
                        format!("{name}: SW Lser together with Von/Voff is not supported"),
                    ));
                }
                let far = given("ilimit") == Some(true) || given("vser") == Some(true);
                self.diags.feature(format!("{dp}:model:SW:lser"));
                let n2 = i.terminals[1];
                let x = self.internal(&format!("{name}#n1"));
                i.terminals[1] = x;
                if far {
                    self.diags.feature(format!("{dp}:model:SW:lser:far"));
                    i.terminals.push(n2);
                }
                i.params.push(Param {
                    key: "#lser".into(),
                    value: Value::Num(l),
                });
                self.push(i)?;
                self.synth(name, "lser", InstKind::Inductor, x, n2, Value::Num(l), loc)?;
                let id = self.insts.len() - 1;
                self.insts[id].params.push(Param {
                    key: "rser".into(),
                    value: Value::Num(0.0),
                });
                return Ok(());
            }
        }
        self.push(i)?;
        Ok(())
    }

    /// Dialect of the main deck, i.e. the simulator whose run this is. An included library keeps
    /// its own dialect for its syntax (`envs[..].dialect`).
    fn deck_dialect(&self) -> Dialect {
        self.envs[0].dialect
    }

    /// Whose rules the card at `loc` follows (P4): a card of a PSpice file is
    /// PSpice's, whatever deck includes the file; every other card is the main deck's
    /// simulator's (an unmarked library in a PSpice or ngspice deck is read for that deck).
    fn rule_dialect(&self, loc: SrcLoc) -> Dialect {
        match self.lib.files[loc.file as usize].dialect {
            Dialect::PSpice => Dialect::PSpice,
            _ => self.deck_dialect(),
        }
    }

    /// `T_ABS` of a D, Q or M model: the absolute temperature of its devices, as on a
    /// resistor model ([`Self::passive_model`]). It becomes the instance temperature, so `.temp`
    /// and temperature sweeps do not move the device; the model's TNOM stays the reference. The
    /// parameter leaves the model in [`Self::finish`].
    ///
    /// The `.model` card decides by its own file ([`Self::rule_dialect`], P4). A model
    /// that follows LTspice 17.2.4 (probes front/pscompat/ta_*): MOSFET level 2, BSIM and VDMOS
    /// models do not have the parameter (`Unrecognized parameter "t_abs" -- ignored`), so it is
    /// dropped with a warning. PSpice models: level 2 and VDMOS take the temperature, BSIM
    /// declines. ngspice models decline every `T_ABS` here: what ngspice does with it is not
    /// probed. An instance `temp=` belongs to the element card: on an LTspice card it wins over
    /// `T_ABS`, else the pair declines. Values that are no number above absolute zero decline
    /// (LTspice: NaN). `T_REL_GLOBAL` and `T_REL_LOCAL` stay on the model, so the device declines
    /// them.
    fn model_t_abs(
        &mut self,
        i: &mut Instance,
        name: &str,
        up: char,
        loc: SrcLoc,
    ) -> Result<(), LErr> {
        let Some(m) = i.model.filter(|_| matches!(up, 'D' | 'Q' | 'M')) else {
            return Ok(());
        };
        let md = &self.models[m as usize];
        let Some(p) = md.params.iter().rev().find(|p| p.key == "t_abs") else {
            return Ok(());
        };
        let dialect = md
            .loc
            .map_or_else(|| self.deck_dialect(), |l| self.rule_dialect(l));
        let lt = dialect == Dialect::LtSpice;
        let lt_card = self.rule_dialect(loc) == Dialect::LtSpice;
        let bsim = matches!(i.kind, InstKind::Bsim3 | InstKind::Bsim4);
        if lt && (bsim || matches!(i.kind, InstKind::Mos2 | InstKind::Vdmos)) {
            let msg = format!(
                "T_ABS of model {} is ignored: LTspice has no T_ABS on this MOSFET type; its \
                 devices are at the circuit temperature or their own temp=",
                md.name
            );
            if self.t_abs_models.insert(m) {
                self.diags.push(
                    Severity::Warning,
                    "lt:model:M:t_abs-ignored",
                    Some(loc),
                    msg,
                );
            }
            return Ok(());
        }
        let why = match p.value {
            _ if dialect == Dialect::Ngspice => "in an ngspice deck",
            Value::Num(t) if t.is_finite() && t > -273.15 => {
                if i.temp.is_some() && !lt_card {
                    "together with an instance temp="
                } else if bsim {
                    "on a BSIM model"
                } else {
                    i.temp = i.temp.or(Some(t));
                    self.t_abs_models.insert(m);
                    self.diags.feature(format!("ps:model:{up}:t_abs"));
                    return Ok(());
                }
            }
            _ => "that is not a number above -273.15 C",
        };
        Err(decline(
            format!("lt:model:{up}:t_abs"),
            format!("{name}: T_ABS of model {} {why} is not supported", md.name),
        ))
    }

    /// Positional values (area), `on`/`off` flags and key=value parameters of semiconductors
    /// and switches.
    ///
    /// LTspice 17.2.4 (85 probes): on D, Q, J and M a bare number is the area
    /// only directly after the model name. After `IC=` it is one more value of that list (Q and J
    /// take 2 values, M 3, VDMOS 2, separated by blanks or commas); any other bare number is an
    /// error in LTspice's log, and the rest of the card is dropped with it ([`Self::extra_values`]).
    /// M has no area: LTspice ignores a number directly after its model name and reads on.
    fn flags_and_values(
        &mut self,
        inst: &mut Instance,
        rest: &[String],
        env: usize,
        dp: &str,
        up: char,
    ) -> Result<(), LErr> {
        let device = matches!(up, 'D' | 'Q' | 'J' | 'M' | 'Z');
        let ic_values: usize = match up {
            'Q' | 'J' => 2,
            'M' if inst.kind == InstKind::Vdmos => 2,
            'M' => 3,
            _ => 1,
        };
        // values the `IC=` just read still takes
        let mut ic_open = 0usize;
        let mut kvs: Vec<String> = Vec::new();
        for (n, t) in rest.iter().enumerate() {
            if let Some((k, v)) = kv(t) {
                ic_open = if device && k.eq_ignore_ascii_case("ic") {
                    let v = v
                        .strip_prefix('(')
                        .and_then(|v| v.strip_suffix(')'))
                        .unwrap_or(v);
                    ic_values.saturating_sub(split_top(v, ',').len())
                } else {
                    0
                };
                kvs.push(t.clone());
                continue;
            }
            let low = t.to_ascii_lowercase();
            if low == "off" || low == "on" {
                ic_open = 0;
                self.diags.feature(format!("{dp}:elem:{up}:{low}"));
                if up == 'D' && low == "off" {
                    self.diags.push(
                        Severity::Note,
                        "lt:elem:D:off",
                        inst.loc,
                        format!(
                            "{}: OFF is only a hint for the first iteration; not used",
                            inst.name
                        ),
                    );
                    continue;
                }
                inst.params.push(Param {
                    key: low.into(),
                    value: Value::Num(1.0),
                });
                continue;
            }
            if device && n > 0 {
                if !is_valueish(t) {
                    // a word is never the area here; the device declines names it does not know
                    kvs.push(t.clone());
                    ic_open = 0;
                } else if ic_open > 0 {
                    let list = kvs.last_mut().expect("the IC= read before");
                    list.push(',');
                    list.push_str(t);
                    ic_open -= 1;
                } else {
                    self.extra_values(inst, rest, n, dp, up)?;
                    break;
                }
                continue;
            }
            if n == 0 && up == 'M' && dp == "lt" && is_valueish(t) {
                self.diags.push(
                    Severity::Notice,
                    format!("{dp}:elem:{up}:extra-value"),
                    self.cur_loc,
                    format!(
                        "{}: {t} ignored, as LTspice does (it logs an error): a MOSFET has no area, \
                         use m= or w= and l=",
                        inst.name
                    ),
                );
                continue;
            }
            if is_valueish(t) || inst.params.iter().all(|p| p.key != "area") {
                self.diags.feature(format!("{dp}:elem:{up}:area"));
                let t = self.vary_area(&inst.name, t, env)?;
                let v = self.eval_value(&t, env)?;
                inst.params.push(Param {
                    key: "area".into(),
                    value: v,
                });
                continue;
            }
            kvs.push(t.clone());
        }
        self.vary_area_end(&inst.name, &mut kvs)?;
        self.kv_params(inst, &kvs, env, dp, up)
    }

    /// The bare number `rest[n]` that is neither the area nor a value of `IC=`: LTspice stops
    /// reading the card there (log: `Unknown parameter "5"`), so the number and everything after
    /// it, also an `m=2`, is ignored with a Notice (65 probes). In
    /// other dialects this holds only when nothing but bare numbers follows; more is declined.
    fn extra_values(
        &mut self,
        inst: &Instance,
        rest: &[String],
        n: usize,
        dp: &str,
        up: char,
    ) -> Result<(), LErr> {
        let key = format!("{dp}:elem:{up}:extra-value");
        let text = rest[n..].join(" ");
        if dp != "lt"
            && ((n == 1 && is_valueish(&rest[0])) || !rest[n..].iter().all(|t| is_valueish(t)))
        {
            return Err(decline(
                key,
                format!(
                    "{}: {text}: a number that is neither the area (it follows the model name) nor \
                     a value of IC=, with more after it or after the area, is not supported",
                    inst.name
                ),
            ));
        }
        self.diags.push(
            Severity::Notice,
            key,
            self.cur_loc,
            format!(
                "{}: {text} ignored, as LTspice does (it logs an error): only the number directly \
                 after the model name is an area, and LTspice stops reading the card at any other",
                inst.name
            ),
        );
        Ok(())
    }

    // ------------------------------------------------------------------ .ic / .nodeset / .save

    fn probe_target(&self, env: usize, tok: &str) -> Option<(Target, String)> {
        // `V(a)=1`, `V( a )`, `I(L1)=0.5`; returns the target and the text after `)`
        let t = tok.trim();
        let open = t.find('(')?;
        let kind = t[..open].trim().to_ascii_lowercase();
        let close = open + t[open..].find(')')?;
        let inner: String = t[open + 1..close]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        let after = t[close + 1..].to_string();
        let target = match kind.as_str() {
            "v" => Target::Node(self.node_name(env, &lt_hier_node(&inner))),
            "i" => Target::Current(format!(
                "{}{}",
                self.envs[env].prefix,
                lt_hier_node(&inner).to_lowercase()
            )),
            "ix" => port_target(&self.envs[env].prefix, &inner, false)?,
            _ => return None,
        };
        Some((target, after))
    }

    /// [`Self::probe_target`] with the name read literally (no `a:b` -> `xa.b` mapping).
    fn probe_literal(&self, env: usize, tok: &str) -> Option<Target> {
        let t = tok.trim();
        let open = t.find('(')?;
        let kind = t[..open].trim().to_ascii_lowercase();
        let close = open + t[open..].find(')')?;
        let inner: String = t[open + 1..close]
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        match kind.as_str() {
            "v" => Some(Target::Node(self.node_name(env, &inner))),
            "i" => Some(Target::Current(format!(
                "{}{}",
                self.envs[env].prefix,
                inner.to_lowercase()
            ))),
            "ix" => port_target(&self.envs[env].prefix, &inner, true),
            _ => None,
        }
    }

    fn ic_card(&mut self, card: &ElemCard, env: usize, nodeset: bool) -> Result<(), LErr> {
        let toks = split_tokens(&card.text);
        let mut i = 0;
        while i < toks.len() {
            let t = &toks[i];
            i += 1;
            let Some((target, after)) = self.probe_target(env, t) else {
                return Err(err("syntax:ic", format!("unexpected token {t} in .ic")));
            };
            let after = after.trim();
            let vtext = if let Some(v) = after.strip_prefix('=') {
                if v.trim().is_empty() {
                    i += 1;
                    toks.get(i - 1).cloned().unwrap_or_default()
                } else {
                    v.to_string()
                }
            } else if after.is_empty() {
                // PSpice `.IC V(x) value` (no '=')
                i += 1;
                let v = toks.get(i - 1).cloned().unwrap_or_default();
                v.strip_prefix('=').map(str::to_string).unwrap_or(v)
            } else {
                return Err(err("syntax:ic", format!("unexpected text {after} in .ic")));
            };
            let value = self.eval_num(&vtext, env)?;
            self.pending.push(Pending::Ic {
                target,
                value,
                nodeset,
                loc: card.loc,
            });
        }
        Ok(())
    }

    /// LTspice 17.2.4 takes `IC=` on a D card and never uses it (the same start
    /// with `uic`), and on a VDMOS it uses it only with `uic` (the capacitances start
    /// charged), which is declined. Dropped with one notice per element kind. Q, J and M: 4.10.
    /// Not in an ngspice deck ([`Self::ng_element_ic`]).
    fn unused_ic(&mut self, c: &Circuit) {
        if (self.lib.scopes.first()).is_some_and(|s| s.dialect == Dialect::Ngspice) {
            return;
        }
        let uic = with_uic(c);
        for (kind, up, what) in [
            (InstKind::Diode, 'D', "a diode"),
            (InstKind::Vdmos, 'M', "a VDMOS"),
        ] {
            let mut names: Vec<String> = Vec::new();
            for inst in self.insts.iter_mut().filter(|i| i.kind == kind) {
                if let Some(at) = inst.params.iter().position(|p| p.key == "ic") {
                    inst.params.remove(at);
                    names.push(inst.name.to_string());
                }
            }
            let Some(first) = names.first() else {
                continue;
            };
            let who = match names.len() {
                1 => first.clone(),
                n => format!("{first} (+{} more)", n - 1),
            };
            let (severity, text) = if uic && kind == InstKind::Vdmos {
                (
                    Severity::Unsupported,
                    format!(
                        "IC= of {who} with uic: LTspice starts {what} at the given voltages, \
                         which is not supported"
                    ),
                )
            } else {
                (
                    Severity::Notice,
                    format!("IC= of {who} ignored: LTspice does not use the IC= of {what} here"),
                )
            };
            self.diags
                .push(severity, format!("lt:elem:{up}:ic-unused"), None, text);
        }
    }

    /// Ngspice uses an element's `IC=` only in a transient with `uic`; every operating
    /// point (of `.op`, `.ac`, `.dc` and a `.tran` without `uic`) is solved without it, also for
    /// coupled inductors and inside subcircuits (ngspice-46). LTspice holds the `IC=` of C and L
    /// in the operating point, which is what the planner does with the parameter, so in an
    /// ngspice deck it is dropped here, with one notice.
    ///
    /// With `uic` ngspice starts Q, M and J at their `IC=` voltages; LTspice ignores these
    /// and so does the engine, so an ngspice deck that needs them is declined.
    fn ng_element_ic(&mut self, c: &Circuit) {
        /// Elements named in the message.
        const NAMES: usize = 4;
        let ng = self
            .lib
            .scopes
            .first()
            .is_some_and(|s| s.dialect == Dialect::Ngspice);
        if !ng {
            return;
        }
        let uic = with_uic(c);
        let mut names: Vec<String> = Vec::new();
        for inst in &mut self.insts {
            let held = matches!(
                inst.kind,
                InstKind::Capacitor
                    | InstKind::CapRser
                    | InstKind::ChargeCap
                    | InstKind::Inductor
                    | InstKind::FluxInductor
            );
            // Q, M and J by the element letter: their models decide the kind later
            let device = inst.model.is_some()
                && inst
                    .name
                    .rsplit(':')
                    .next()
                    .is_some_and(|n| n.starts_with(['q', 'm', 'j']));
            if !(if uic { device } else { held }) {
                continue;
            }
            if let Some(at) = inst.params.iter().position(|p| p.key == "ic") {
                if !uic {
                    inst.params.remove(at);
                }
                names.push(inst.name.to_string());
            }
        }
        if names.is_empty() {
            return;
        }
        let more = match names.len().saturating_sub(NAMES) {
            0 => String::new(),
            n => format!(" (+{n} more)"),
        };
        names.truncate(NAMES);
        let names = names.join(", ");
        if uic {
            self.diags.push(
                Severity::Unsupported,
                "ng:elem:ic-uic",
                None,
                format!(
                    "IC= of {names}{more} with uic: ngspice starts these devices at the given \
                     voltages, which is not supported"
                ),
            );
        } else {
            self.diags.push(
                Severity::Notice,
                "ng:elem:ic-without-uic",
                None,
                format!(
                    "IC= of {names}{more} ignored: ngspice uses an element's IC= only with uic on \
                     .tran"
                ),
            );
        }
    }

    // ------------------------------------------------------------------ finalization

    pub fn finish(mut self, mut c: Circuit) -> Circuit {
        self.simplis_init_unused();
        self.digital_nets();
        let (deck, files) = (self.deck_dialect() == Dialect::PSpice, &self.lib.files);
        let coils = psrules::ideal_coils(&mut self.insts, |l| {
            deck || files[l.file as usize].dialect == Dialect::PSpice
        });
        if coils > 0 && !deck {
            self.diags.push(
                Severity::Notice,
                "ps:coil:ideal",
                None,
                format!(
                    "{coils} coil(s) of PSpice library files have no Rser=: they are ideal here as in \
                     PSpice (LTspice gives each 1 mOhm); Rser=1m on the coil brings it back"
                ),
            );
        }
        self.resolve_section_names();
        self.hb_memory(&c);
        let sense_of = self.insert_current_senses();
        let n_prov = self.nodes.len();
        // numbering: ground, netlist nodes by first terminal appearance, internals, branches
        let mut map: Vec<Option<UnknownId>> = vec![None; n_prov];
        map[0] = Some(0);
        let mut unknowns = vec![Unknown {
            name: "0".into(),
            kind: UnknownKind::Ground,
        }];
        for pass_internal in [false, true] {
            for inst in &self.insts {
                for &t in &inst.terminals {
                    let t = t as usize;
                    if map[t].is_none() && self.nodes[t].1 == pass_internal {
                        map[t] = Some(unknowns.len() as UnknownId);
                        unknowns.push(Unknown {
                            name: IStr::from(self.nodes[t].0.as_str()),
                            kind: if pass_internal {
                                UnknownKind::Internal
                            } else {
                                UnknownKind::Node
                            },
                        });
                    }
                }
            }
        }
        for inst in &mut self.insts {
            for t in &mut inst.terminals {
                *t = map[*t as usize].expect("numbered");
            }
        }
        for h in &mut c.heats {
            (h.tj, h.tc) = (
                map[h.tj as usize].expect("numbered"),
                map[h.tc as usize].expect("numbered"),
            );
            for n in &mut h.cold {
                *n = map[*n as usize].expect("numbered");
            }
        }
        for inst in &mut self.insts {
            if has_branch(inst) {
                inst.branch = Some(unknowns.len() as UnknownId);
                unknowns.push(Unknown {
                    name: format!("i({})", inst.name).into(),
                    kind: UnknownKind::Branch,
                });
            }
        }
        // controls (F/H/W controlling sources, K inductors)
        let pending = std::mem::take(&mut self.pending_controls);
        for (id, names, loc) in pending {
            for n in names {
                match self.inst_ix.get(n.as_str()) {
                    Some(&ci) => {
                        let ok = {
                            let ctl = &self.insts[ci as usize];
                            let k = self.insts[id as usize].kind;
                            if k == InstKind::Mutual {
                                matches!(ctl.kind, InstKind::Inductor | InstKind::FluxInductor)
                            } else {
                                ctl.branch.is_some()
                            }
                        };
                        if !ok {
                            self.diags.push(
                                Severity::Error,
                                "lt:elem:control-kind",
                                Some(loc),
                                format!(
                                    "{}: {n} cannot be a controlling element",
                                    self.insts[id as usize].name
                                ),
                            );
                        }
                        self.insts[ci as usize].flags.sensed_i = true;
                        self.insts[id as usize].controls.push(ci);
                    }
                    None => self.diags.push(
                        Severity::Error,
                        "lt:elem:control-unresolved",
                        Some(loc),
                        format!(
                            "{}: controlling element {n} not found",
                            self.insts[id as usize].name
                        ),
                    ),
                }
            }
        }
        // current references in expressions
        let mut cur_leaf: Vec<Leaf> = Vec::with_capacity(self.currents.len());
        for (n, term, loc) in &self.currents {
            let l = (loc.line != 0).then_some(*loc);
            let shown = match term {
                None => format!("I({n})"),
                Some(t) => format!("I{t}({n})"),
            };
            match self.inst_ix.get(n.as_str()) {
                Some(&ci) => {
                    self.insts[ci as usize].flags.sensed_i = true;
                    let kind = self.insts[ci as usize].kind;
                    // a device without a branch, or a terminal current, reads its sense source
                    // (insert_current_senses)
                    let own = if term.is_none() {
                        self.insts[ci as usize].branch
                    } else {
                        None
                    };
                    let branch = own.or_else(|| {
                        sense_of
                            .get(&(ci, *term))
                            .and_then(|&s| self.insts[s as usize].branch)
                    });
                    match (term, branch) {
                        (_, Some(u)) => cur_leaf.push(Leaf::Branch(u)),
                        (None, None) if is_terminal_device(kind) => {
                            // LTspice: "Unknown device current, i(m1)" (fatal; probes
                            // fe2/expr/dc_mos_i, dc_bjt_i)
                            self.diags.push(
                                Severity::Error,
                                "lt:expr:device-current",
                                l,
                                format!(
                                    "{shown}: a multi-terminal device has no I(); LTspice stops (Unknown device current); use Id/Ig/Is/Ib or Ic/Ib/Ie"
                                ),
                            );
                            cur_leaf.push(Leaf::DeviceCurrent(ci));
                        }
                        (None, None) => cur_leaf.push(Leaf::DeviceCurrent(ci)),
                        (Some(t), None) => {
                            self.diags.push(
                                Severity::Unsupported,
                                format!("lt:expr:terminal-current:{kind:?}:{t}").to_lowercase(),
                                l,
                                format!(
                                    "{shown}: this terminal current of a {kind:?} is not probed"
                                ),
                            );
                            cur_leaf.push(Leaf::DeviceCurrent(ci));
                        }
                    }
                }
                None if self.failed_elems.contains(n) => {
                    self.diags.push(
                        Severity::Note,
                        "lt:expr:element-declined",
                        l,
                        format!("{shown}: the element was declined (reported there)"),
                    );
                    cur_leaf.push(Leaf::DeviceCurrent(0));
                }
                None => {
                    self.diags.push(
                        Severity::Error,
                        "lt:expr:unknown-element",
                        l,
                        format!("{shown}: element not found"),
                    );
                    cur_leaf.push(Leaf::DeviceCurrent(0));
                }
            }
        }
        // nodes used only in expressions
        let mut node_map: Vec<UnknownId> = Vec::with_capacity(n_prov);
        for (i, m) in map.iter().enumerate() {
            match m {
                Some(u) => node_map.push(*u),
                None if !self.node_ref_loc.contains_key(&(i as u32)) => node_map.push(0),
                None if self.failed_words.contains(&self.nodes[i].0) => {
                    self.diags.push(
                        Severity::Note,
                        "lt:expr:node-of-declined",
                        self.node_ref_loc.get(&(i as u32)).copied(),
                        format!(
                            "node {} is connected only to a declined element (reported there)",
                            self.nodes[i].0
                        ),
                    );
                    node_map.push(0);
                }
                None => {
                    self.diags.push(
                        Severity::Error,
                        "lt:expr:unknown-node",
                        self.node_ref_loc.get(&(i as u32)).copied(),
                        format!(
                            "node {} is referenced but connected to nothing",
                            self.nodes[i].0
                        ),
                    );
                    node_map.push(0);
                }
            }
        }
        // compact the pool, remap expression ids
        let mut roots = Vec::new();
        fn collect(v: &Value, out: &mut Vec<ExprId>) {
            match v {
                Value::Expr(e) => out.push(*e),
                Value::List(l) => l.iter().for_each(|x| collect(x, out)),
                _ => {}
            }
        }
        for inst in &self.insts {
            inst.params
                .iter()
                .for_each(|p| collect(&p.value, &mut roots));
            if let Some(l) = &inst.laplace {
                roots.push(l.input);
            }
        }
        for m in &self.models {
            m.params.iter().for_each(|p| collect(&p.value, &mut roots));
        }
        let (pool, idmap) = self.pool.compact(&roots, |l| match l {
            Leaf::V(u) => Leaf::V(node_map[u as usize]),
            Leaf::DeviceCurrent(k) => cur_leaf[k as usize],
            other => other,
        });
        fn remap(v: &mut Value, m: &[Option<ExprId>]) {
            match v {
                Value::Expr(e) => *e = m[*e as usize].expect("live"),
                Value::List(l) => l.iter_mut().for_each(|x| remap(x, m)),
                _ => {}
            }
        }
        for inst in &mut self.insts {
            inst.params
                .iter_mut()
                .for_each(|p| remap(&mut p.value, &idmap));
            if let Some(l) = &mut inst.laplace {
                l.input = idmap[l.input as usize].expect("live");
            }
        }
        for m in &mut self.models {
            m.params
                .iter_mut()
                .for_each(|p| remap(&mut p.value, &idmap));
        }
        // .ic / .nodeset / .save
        let node_by_name: HashMap<&str, UnknownId> = unknowns
            .iter()
            .enumerate()
            .filter(|(_, u)| u.kind != UnknownKind::Branch)
            .map(|(i, u)| (u.name.as_str(), i as UnknownId))
            .collect();
        // subcircuit ports (`Ix(U1:p)`)
        let port_terms = std::mem::take(&mut self.port_terms);
        c.ports = std::mem::take(&mut self.x_ports)
            .into_iter()
            .zip(port_terms)
            .map(|((inst, port, node), terms)| fs_ir::SubcktPort {
                inst,
                port,
                node: node_by_name.get(node.as_str()).copied(),
                terms,
            })
            .collect();
        c.pins = std::mem::take(&mut self.pin_terms)
            .into_iter()
            .filter(|p| p.3.len() > 1 || p.3.iter().any(|t| !self.is_part(t.0, &p.0)))
            .map(|(inst, port, node, terms)| fs_ir::SubcktPort {
                inst,
                port: port.into(),
                node: node_by_name.get(node.as_str()).copied(),
                terms,
            })
            .collect();
        // `.ic I(L)` of a transient without uic becomes the inductor's `ic=`
        // (the search of `.pop` before an `.ac` too; with uic both forms are the start value)
        let tran_no_uic = matches!(c.analyses.as_slice(), [Analysis::Tran { uic: false, .. }])
            || c.pop.is_some() && matches!(c.analyses.as_slice(), [Analysis::Ac { .. }]);
        self.icmode_ic(&c);
        self.freq_range(&c);
        self.ng_element_ic(&c);
        self.unused_ic(&c);
        let mut ic_set: HashSet<InstId> = HashSet::default();
        let bias = &self.lib.bias_files;
        let mut loaded: Vec<crate::files::Loaded> = Vec::new();
        loaded.resize_with(bias.len(), Default::default);
        for p in std::mem::take(&mut self.pending) {
            match p {
                Pending::Ic {
                    target,
                    value,
                    nodeset,
                    loc,
                } => {
                    // LTspice refuses `.ic I(x)` for anything but an inductor ("Only inductor
                    // currents or node voltages may be specified on a .ic line", fixture
                    // tg_ic_branch_uic); setting the branch unknown of a V/E/H/B source would
                    // be a silent no-op (it is algebraic), so the deck is declined loudly.
                    // `.nodeset` keeps its Newton-guess meaning.
                    if let (Target::Current(n), false) = (&target, nodeset) {
                        if let Some(&i) = self.inst_ix.get(n.as_str()) {
                            let kind = self.insts[i as usize].kind;
                            if !matches!(kind, InstKind::Inductor | InstKind::FluxInductor) {
                                self.diags.push(
                                    Severity::Unsupported,
                                    "lt:ic:branch-current-unsupported",
                                    Some(loc),
                                    format!(
                                        ".ic I({n}): only inductor currents or node voltages \
                                         may be given on a .ic line (LTspice refuses the deck)"
                                    ),
                                );
                                continue;
                            }
                            // Without uic, LTspice 17.2.4 treats `.ic I(L)` exactly as
                            // the element's `ic=` (probe both forms equal to all
                            // digits; fixture tg_ic_l_op), so it becomes that parameter. Only
                            // in a transient without uic: under uic `.ic` sets the start value
                            // directly, and `.op`/`.ac` with `.ic I(L)` are unprobed (the
                            // planner keeps declining them, `lt:ic:branch`).
                            if kind == InstKind::Inductor && tran_no_uic {
                                let inst = &mut self.insts[i as usize];
                                let given = inst.params.iter().position(|p| p.key == "ic");
                                match given {
                                    // a later `.ic` of the same inductor wins, as for nodes
                                    Some(p) if ic_set.contains(&i) => {
                                        inst.params.remove(p);
                                    }
                                    Some(_) => {
                                        self.diags.push(
                                            Severity::Unsupported,
                                            "lt:ic:inductor-ic-twice",
                                            Some(loc),
                                            format!(
                                                ".ic I({n}): the inductor already has ic= \
                                                 (which one LTspice uses is unprobed)"
                                            ),
                                        );
                                        continue;
                                    }
                                    None => {}
                                }
                                inst.params.push(Param {
                                    key: "ic".into(),
                                    value: Value::Num(value),
                                });
                                ic_set.insert(i);
                                continue;
                            }
                        }
                    }
                    let u = match &target {
                        Target::Node(n) => node_by_name.get(n.as_str()).copied(),
                        Target::Current(n) => self
                            .inst_ix
                            .get(n.as_str())
                            .and_then(|&i| self.insts[i as usize].branch),
                        Target::Port(..) | Target::Term(..) => None,
                    };
                    // a `.loadbias` file: one line for all names that do not fit
                    let from = bias.iter().position(|b| b.0.contains(&loc.file));
                    if let (Some(k), Target::Node(n)) = (from, &target) {
                        match u {
                            Some(_) => loaded[k].fit += 1,
                            None if n.contains('#') => continue,
                            None => {
                                loaded[k].gone.push(n.clone());
                                continue;
                            }
                        }
                    }
                    match u {
                        Some(u) => {
                            if nodeset {
                                c.nodeset.push((u, value))
                            } else {
                                c.ic.push((u, value))
                            }
                        }
                        // LTspice: `Unknown node in .nodeset card: "x" -- ignoring` (a bias file
                        // of a since changed circuit)
                        None => match &target {
                            Target::Node(n) if nodeset => self.diags.push(
                                Severity::Warning,
                                "lt:nodeset:unknown-node",
                                Some(loc),
                                format!("unknown node {n} in .nodeset ignored (as LTspice)"),
                            ),
                            // LTspice: `Unknown node in .ic card: "x" -- ignoring` (probe
                            // ltcards/ic_unknown)
                            Target::Node(n) => self.diags.push(
                                Severity::Warning,
                                "lt:ic:unknown-node",
                                Some(loc),
                                format!("unknown node {n} in .ic ignored (as LTspice)"),
                            ),
                            _ => self.diags.push(
                                Severity::Error,
                                "lt:ic:unresolved",
                                Some(loc),
                                format!("initial condition target {target:?} not found"),
                            ),
                        },
                    }
                }
                Pending::Save {
                    target,
                    literal,
                    loc,
                } => {
                    // `I(foo)` also names the element `<letter>§foo` (probe ltcards/sec_save)
                    let elem = |n: &str| {
                        (self.inst_ix.get(n).copied())
                            .or_else(|| self.inst_ix.get(self.section_name(n)?.as_str()).copied())
                    };
                    let find = |t: &Target| match t {
                        Target::Node(n) => node_by_name.get(n.as_str()).map(|&u| SaveItem::V(u)),
                        Target::Current(n) => elem(n).map(SaveItem::I),
                        Target::Port(i, p) => c
                            .ports
                            .iter()
                            .position(|sp| sp.inst == *i && sp.port == *p)
                            .map(|k| SaveItem::Port(k as u32)),
                        Target::Term(n, k) => elem(n).map(|i| SaveItem::Term(i, k.clone())),
                    };
                    // the literal name first (`Pending::Save::literal`)
                    let item = literal.as_ref().and_then(find).or_else(|| find(&target));
                    match item {
                        // LTspice writes no column for a kind the device does not have
                        // (`Ig(Q1)`, `Id(D1)`, `Ib` of a VDMOS; probes devprobe/of3_one_*)
                        Some(SaveItem::Term(i, k))
                            if !fs_ir::term_currents(self.insts[i as usize].kind)
                                .contains(&k.as_str()) =>
                        {
                            self.diags.push(
                                Severity::Warning,
                                "lt:save:kind",
                                Some(loc),
                                format!(
                                    ".save {k}({}): no such current of this element; \
                                     LTspice writes no column (ignored)",
                                    self.insts[i as usize].name
                                ),
                            )
                        }
                        Some(s) => c.saves.push(s),
                        None => self.diags.push(
                            Severity::Warning,
                            "lt:save:unresolved",
                            Some(loc),
                            format!(".save target {target:?} not found (ignored)"),
                        ),
                    }
                }
                Pending::SaveGlob { node, pat, loc } => {
                    // LTspice 17.2.4 matches the top-level names (probes
                    // devprobe/print_vglob: `V(b*)` -> v(b); _iglob: `I(R*)` -> the
                    // top-level resistors, not those inside X1); sorted for a stable order
                    // LTspice's V(*) also writes device-internal nodes (`v(q1#base)`, probe
                    // print_vint), and so does a pattern that matches their names
                    let mut add: Vec<SaveItem> = if node {
                        let mut v: Vec<(&str, UnknownId)> = (node_by_name.iter())
                            .filter(|(n, _)| {
                                let hidden = fs_ir::inside(n) || n.contains('#');
                                !hidden && fs_ir::glob_match(&pat, &n.to_lowercase())
                            })
                            .map(|(n, &u)| (*n, u))
                            .collect();
                        v.sort_unstable();
                        v.into_iter().map(|(_, u)| SaveItem::V(u)).collect()
                    } else {
                        let mut v: Vec<(&str, InstId)> = (self.inst_ix.iter())
                            .filter(|&(n, &i)| {
                                let inst = &self.insts[i as usize];
                                !inst.flags.synthetic
                                    && !fs_ir::inside(n)
                                    && fs_ir::glob_match(&pat, &n.to_lowercase())
                            })
                            .map(|(n, &i)| (n.as_str(), i))
                            .collect();
                        v.sort_unstable();
                        v.into_iter().map(|(_, i)| SaveItem::I(i)).collect()
                    };
                    let inner = |i: &fs_ir::Instance| {
                        let kind = !fs_ir::term_currents(i.kind).is_empty()
                            || matches!(i.kind, InstKind::Diode | InstKind::TLine);
                        let top = !i.flags.synthetic && !fs_ir::inside(&i.name);
                        kind && top && fs_ir::glob_may(&pat, &format!("{}#", i.name.to_lowercase()))
                    };
                    if node && self.insts.iter().any(inner) {
                        add.push(SaveItem::LikeV(pat.clone()));
                    }
                    if add.is_empty() {
                        self.diags.push(
                            Severity::Warning,
                            "lt:save:unresolved",
                            Some(loc),
                            format!(".print pattern {pat:?} matches no top-level name (ignored)"),
                        );
                    }
                    for s in add.drain(..) {
                        if !c.saves.contains(&s) {
                            c.saves.push(s);
                        }
                    }
                }
                Pending::SaveAll { kind } => {
                    let top = |i: &fs_ir::Instance| !i.flags.synthetic && !fs_ir::inside(&i.name);
                    match kind.as_str() {
                        "V" => {
                            // a top-level T line's and device's internal nodes (`V(t1#int1)`,
                            // `V(q1#base)`, ...) are written by the core's plan
                            if !c.saves.contains(&SaveItem::AllV) {
                                c.saves.push(SaveItem::AllV);
                            }
                        }
                        "I" => {
                            if !c.saves.contains(&SaveItem::AllI) {
                                c.saves.push(SaveItem::AllI);
                            }
                        }
                        k => {
                            // `IB(*)`: that terminal current of every top-level device that
                            // has it, then the port currents of every top-level subcircuit
                            // instance (LTspice writes these for any `I<x>(*)`, probes
                            // devprobe/print_w_ibstar, _w_idstar, _d_i1star, _d_ibonly)
                            let mut add = Vec::new();
                            for (i, inst) in self.insts.iter().enumerate() {
                                if top(inst) && fs_ir::term_currents(inst.kind).contains(&k) {
                                    add.push(SaveItem::Term(i as InstId, k.to_string()));
                                }
                            }
                            for (j, sp) in c.ports.iter().enumerate() {
                                if !sp.inst.contains(".x") {
                                    add.push(SaveItem::Port(j as u32));
                                }
                            }
                            for s in add {
                                if !c.saves.contains(&s) {
                                    c.saves.push(s);
                                }
                            }
                        }
                    }
                }
            }
        }
        for (b, l) in bias.iter().zip(&loaded) {
            crate::files::loaded(&b.1, b.2, l, self.diags);
        }
        // Under `uic`, LTspice 17.2.4 starts a capacitor with Rser/Lser at the `.ic`
        // voltage of its terminals, as one without (probe tests/decks/devprobe/tg_ic_cser_uic);
        // the chain's internal nodes take the `.ic` value of the capacitor's first terminal
        // (the last `.ic` of a node wins, as in the transient start). A chain node whose outer
        // terminal has no `.ic` starts at 0 like that terminal, so nothing is implied for it.
        if !c.ic.is_empty() {
            let mut last: HashMap<UnknownId, f64> = HashMap::default();
            for &(u, v) in &c.ic {
                last.insert(u, v);
            }
            for &(n, a) in &self.chain_follow {
                let (n, a) = (node_map[n as usize], node_map[a as usize]);
                if let (Some(&v), true) = (last.get(&a), n != 0 && !last.contains_key(&n)) {
                    c.ic_implied.push((n, v));
                }
            }
        }
        if !c.saves.is_empty() {
            // the FRA analysis reads its nodes from the transient (a deviation from LTspice,
            // whose raw holds only the .save columns: here they are written too)
            for d in &c.fras {
                let nodes = [
                    Some(&d.out),
                    Some(&d.inp),
                    d.intnode.as_ref(),
                    d.refnode.as_ref(),
                ];
                for n in nodes.into_iter().flatten() {
                    if let Some(&u) = node_by_name.get(n.as_str()) {
                        if !c.saves.contains(&SaveItem::V(u)) {
                            c.saves.push(SaveItem::V(u));
                        }
                    }
                }
            }
        }
        if self.print_all {
            // `.print all` saves every vector (probe fe/pr_all); with `.save` not probed
            if let Some(&loc) = self.save_locs.first() {
                self.diags.push(
                    Severity::Unsupported,
                    "lt:print:all-with-save",
                    Some(loc),
                    ".print all together with .save: LTspice's choice is not probed",
                );
            }
            c.saves.clear();
        } else if let (Some(&loc), true) = (self.print_locs.first(), c.saves.is_empty()) {
            // LTspice: "Fatal Error: Bad .save request." (probes fe/pr_none, pr_vm, pr_sub)
            self.diags.push(
                Severity::Error,
                "lt:print:empty",
                Some(loc),
                ".print saves no existing vector: LTspice stops (\"Bad .save request\")",
            );
        }
        // `.four I(V)` of a SIN voltage source: LTspice prints a power factor from its phase
        for tr in c.fours.iter_mut().flat_map(|f| f.traces.iter_mut()) {
            let Some(name) = tr.text.strip_prefix("I(").and_then(|s| s.strip_suffix(')')) else {
                continue;
            };
            let Some(inst) = self.inst_ix.get(name).map(|&i| &self.insts[i as usize]) else {
                continue;
            };
            if inst.kind != InstKind::Vsource || inst.flags.synthetic {
                continue;
            }
            if let Some(w) = inst.source.as_ref().and_then(|s| s.wave.as_ref()) {
                if w.kind == WaveKind::Sin {
                    tr.sin_phase = Some(w.args.get(5).copied().unwrap_or(0.0));
                }
            }
        }
        self.net_fixup(&mut c, &node_by_name);
        self.snp_wiring_end();
        // the circuit lives for the whole run: no growth slack (up to ~2x on a big deck)
        c.unknowns = unknowns;
        // LTspice's netlist order (subcircuit contents in place of their X line), kept only where
        // it differs from the instance order
        let mut order: Vec<InstId> = (0..self.insts.len() as InstId).collect();
        order.sort_by(|&a, &b| self.inst_keys[a as usize].cmp(&self.inst_keys[b as usize]));
        if order.iter().enumerate().any(|(k, &i)| k as InstId != i) {
            c.out_order = order;
        }
        c.unknowns.shrink_to_fit();
        c.instances = std::mem::take(&mut self.insts);
        self.inject_check(&mut c);
        c.instances.shrink_to_fit();
        // T_ABS is handled (`model_t_abs`)
        for &m in &self.t_abs_models {
            self.models[m as usize].params.retain(|p| p.key != "t_abs");
        }
        c.models = self.models;
        c.snps = self.snp.blocks;
        c.exprs = pool.pool;
        c
    }

    // ------------------------------------------------------------------ directives

    pub fn directives(&mut self, c: &mut Circuit) {
        let lib = self.lib;
        let mut analysis_cards: Vec<(usize, &crate::library::Directive)> = Vec::new();
        for d in &lib.directives {
            self.cur_loc = Some(d.loc);
            let before = c.analyses.len();
            if let Err(e) = self.directive(d, c) {
                self.report(e, Some(d.loc));
            }
            if c.analyses.len() > before {
                analysis_cards.push((c.analyses.len() - 1, d));
            }
        }
        if !self.ps_unused.is_empty() {
            self.diags.push(
                Severity::Notice,
                "ps:settings-not-used",
                None,
                format!(
                    "not used: {} (settings for PSpice's own solver or its reports; they change \
                     nothing in the circuit)",
                    std::mem::take(&mut self.ps_unused).join(", ")
                ),
            );
        }
        self.select_analysis(c, &analysis_cards);
        if let Err(e) = self.simplis_pop_fixup(c) {
            self.report(e, None);
        }
        self.pop_fixup(c);
        self.fra_fixup(c);
        self.loopgain_fixup(c);
        heat::check(self, c);
        if let Some((name, loc)) = &self.r_ac {
            if c.analyses
                .iter()
                .any(|a| matches!(a, Analysis::Ac { .. } | Analysis::Noise { .. }))
            {
                self.diags.push(
                    Severity::Unsupported,
                    "lt:elem:R:ac",
                    Some(*loc),
                    format!("{name}: an AC resistance in an AC or noise analysis is not supported"),
                );
            }
        }
    }

    /// `.pop V(node)=level [rise|fall] maxperiod=t [tol=] [passes=] [cycles=] [onfail=] [uic]`
    /// the settled state of a switching circuit.
    fn pop_card(&mut self, c: &mut Circuit, toks: &[String]) -> Result<(), LErr> {
        let bad = |t: String| Err(err("syntax:pop", format!(".pop: {t}")));
        if c.pop.is_some() {
            return bad("there is more than one".into());
        }
        let mut p = fs_ir::Pop {
            node: String::new(),
            level: 0.0,
            rise: true,
            maxperiod: 0.0,
            tol: 1e-9,
            passes: 20,
            cycles: 5,
            uic: false,
            onfail: 0.0,
        };
        for t in toks {
            if let Some((Target::Node(n), after)) = self.probe_target(0, t) {
                p.node = n;
                p.level = self.eval_num(after.trim().trim_start_matches('='), 0)?;
                continue;
            }
            let Some((k, v)) = kv(t) else {
                match &*t.to_ascii_lowercase() {
                    "rise" => p.rise = true,
                    "fall" => p.rise = false,
                    "uic" => p.uic = true,
                    _ => return bad(format!("unknown word {t}")),
                }
                continue;
            };
            let x = self.eval_num(v, 0)?;
            let count = || (x.fract() == 0.0 && (1.0..=1e6).contains(&x)).then_some(x as u32);
            match (&*k.to_ascii_lowercase(), count()) {
                ("maxperiod", _) => p.maxperiod = x,
                ("tol", _) if x > 0.0 => p.tol = x,
                ("passes", Some(n)) => p.passes = n,
                ("cycles", Some(n)) => p.cycles = n,
                ("onfail", _) if x >= 0.0 || x == -1.0 => p.onfail = x,
                _ => return bad(format!("{t} is no value of the card")),
            }
        }
        if p.node.is_empty() || !p.level.is_finite() {
            return bad("the trigger is missing, V(node)=level".into());
        }
        if !(p.maxperiod > 0.0 && p.maxperiod.is_finite()) {
            return bad("maxperiod= is missing, the longest time between two triggers".into());
        }
        c.pop = Some(p);
        Ok(())
    }

    /// `.pop` by itself writes some periods; the edges of gates and switches are placed exactly.
    fn pop_fixup(&mut self, c: &mut Circuit) {
        let Some(p) = &mut c.pop else {
            return;
        };
        match c.analyses.as_mut_slice() {
            [] => c.analyses.push(Analysis::Tran {
                tstep: 0.0,
                // (the period is not known yet)
                tstop: p.maxperiod * f64::from(p.cycles),
                tstart: 0.0,
                tmax: None,
                uic: p.uic,
                startup: false,
                steady: fs_ir::SteadyStop::Off,
            }),
            [
                Analysis::Tran {
                    steady: fs_ir::SteadyStop::Off,
                    startup: false,
                    uic,
                    ..
                },
            ] if c.tran_start.is_none() && c.tran_save.is_none() => {
                p.cycles = 0;
                *uic |= p.uic;
            }
            [Analysis::Ac { hb: false, .. }] => {}
            _ => self.diags.push(
                Severity::Unsupported,
                "fs:pop:analysis",
                None,
                ".pop goes with an .ac, with a .tran without steady, startup, save= and start=, or alone",
            ),
        }
        for (key, x) in [("fs_bloc", 2.0), ("fs_swlocj", 5.0)] {
            if !c.options.other.iter().any(|p| &*p.key == key) {
                c.options.other.push(Param {
                    key: key.into(),
                    value: Value::Num(x),
                });
            }
        }
    }

    /// A source with the word `inject` in a `.tran` that has no save point would never start.
    fn inject_check(&mut self, c: &mut Circuit) {
        if !matches!(c.analyses.first(), Some(Analysis::Tran { .. })) {
            (c.tran_save, c.tran_start) = (None, None);
            return;
        }
        if c.tran_save.is_some() || c.tran_start.is_some() {
            return;
        }
        let i = (c.instances.iter()).find(|i| i.params.iter().any(|p| &*p.key == "inject"));
        if let Some(i) = i {
            self.diags.push(
                Severity::Error,
                "fs:tran:inject",
                i.loc,
                format!(
                    "{}: inject starts the source at the save point, and this .tran has none: add \
                     save, then= or start= to the card",
                    i.name
                ),
            );
        }
    }

    /// `.loopgain Vname`, `.loopgain V1 V2 dm|cm` (fastspice's own card):
    /// the probes go to the IR once every device is known. Without `.ac` (a deck switched
    /// between analyses) the card is dropped with a notice.
    fn loopgain_fixup(&mut self, c: &mut Circuit) {
        use fs_ir::{LoopGain, LoopGainMode};
        for (loc, toks) in std::mem::take(&mut self.loop_cards) {
            let text = toks.join(" ");
            if !matches!(c.analyses.first(), Some(Analysis::Ac { .. })) {
                self.diags.push(
                    Severity::Notice,
                    "fs:loopgain:no-ac",
                    Some(loc),
                    format!(".loopgain {text} ignored: the loop gain needs an .ac analysis"),
                );
                continue;
            }
            let r = match toks.as_slice() {
                [v] => self
                    .loop_source(v)
                    .map(|i| (LoopGainMode::Single, vec![i.clone()], i.1)),
                [a, b, m] if m.eq_ignore_ascii_case("dm") || m.eq_ignore_ascii_case("cm") => {
                    let dm = m.eq_ignore_ascii_case("dm");
                    self.loop_source(a).and_then(|a| {
                        let b = self.loop_source(b)?;
                        if a.0 == b.0 {
                            return Err(err(
                                "fs:loopgain:pair",
                                format!(".loopgain {text}: the pair needs two different sources"),
                            ));
                        }
                        // one node for both sides: the differential injection cancels
                        if dm && (a.2 == b.2 || a.3 == b.3) {
                            return Err(err(
                                "fs:loopgain:pair",
                                format!(
                                    ".loopgain {text}: both sources share a node, so there is no \
                                     differential signal to break"
                                ),
                            ));
                        }
                        let mode = if dm {
                            LoopGainMode::Dm
                        } else {
                            LoopGainMode::Cm
                        };
                        let name = format!("{},{},{}", a.1, b.1, if dm { "dm" } else { "cm" });
                        Ok((mode, vec![a, b], name))
                    })
                }
                _ => Err(err(
                    "syntax:loopgain",
                    format!(
                        ".loopgain {text}: write .loopgain Vname, or .loopgain V1 V2 dm (or cm) \
                         for a pair"
                    ),
                )),
            };
            let (mode, srcs, name) = match r {
                Ok(v) => v,
                Err(e) => {
                    self.report(e, Some(loc));
                    continue;
                }
            };
            let column = format!("loopgain({name})");
            if c.loopgains.iter().any(|l| l.column == column) {
                self.report(
                    err(
                        "fs:loopgain:duplicate",
                        format!(".loopgain {text}: the same probe twice"),
                    ),
                    Some(loc),
                );
                continue;
            }
            // `.ac ... hb` follows a switch along the large signal
            if !matches!(c.analyses.first(), Some(Analysis::Ac { hb: true, .. })) {
                self.switching_notice(&text, loc);
            }
            c.loopgains.push(LoopGain {
                mode,
                sources: srcs.iter().map(|s| s.0).collect(),
                column,
            });
        }
    }

    /// The V source `name` of a `.loopgain` card: instance, name, and its two nodes (with
    /// `Rser` the far end of that resistor, which belongs to the second side of the probe).
    fn loop_source(&self, name: &str) -> Result<(InstId, String, u32, u32), LErr> {
        let low = name.to_lowercase();
        let found = self.inst_ix.get(low.as_str()).copied();
        let is_v = |i: &Instance| i.kind == InstKind::Vsource && !i.flags.synthetic;
        let Some(id) = found.filter(|&i| is_v(&self.insts[i as usize])) else {
            const LIST: usize = 20;
            let all: Vec<&str> = (self.insts.iter())
                .filter(|i| is_v(i))
                .map(|i| i.name.as_str())
                .collect();
            let what = if found.is_some() {
                "is not a voltage source"
            } else {
                "does not exist"
            };
            let have = match all.len() {
                0 => "the circuit has none".to_string(),
                n if n > LIST => {
                    format!("use one of {} (+{} more)", all[..LIST].join(", "), n - LIST)
                }
                _ => format!("use one of {}", all.join(", ")),
            };
            return Err(err(
                "fs:loopgain:source",
                format!(
                    ".loopgain: {name} {what}; the probe is a voltage source in the loop: {have}"
                ),
            ));
        };
        let part = |role: &str| {
            let i = self.inst_ix.get(format!("{low}#{role}").as_str())?;
            Some(&self.insts[*i as usize])
        };
        if part("cpar").is_some() {
            return Err(decline(
                "fs:loopgain:cpar",
                format!(
                    ".loopgain {name}: Cpar= of the source bridges the probe and changes the loop \
                     gain; remove it, or draw the capacitor where it belongs"
                ),
            ));
        }
        let inst = &self.insts[id as usize];
        let a = inst.terminals[0];
        let b = part("rser").map_or(inst.terminals[1], |r| r.terminals[1]);
        if a == b || a == 0 || b == 0 {
            let what = if a == b {
                "both ends of the source are the same node"
            } else {
                "one end of the source is ground"
            };
            return Err(err(
                "fs:loopgain:nodes",
                format!(
                    ".loopgain {name}: {what}, so it does not cut a loop; put a 0 V source in \
                     series with the loop's wire"
                ),
            ));
        }
        Ok((id, low, a, b))
    }

    /// A circuit with switching parts has no loop gain in `.ac` (every switch is frozen at the
    /// operating point). Structural test, never an error: the part may be unrelated to the loop.
    fn switching_notice(&mut self, card: &str, loc: SrcLoc) {
        const NAMES: usize = 4;
        let switching = |i: &&Instance| match i.kind {
            InstKind::LtSwitch
            | InstKind::LtCSwitch
            | InstKind::PSwitch
            | InstKind::PCSwitch
            | InstKind::SxLogic
            | InstKind::SxDigital
            | InstKind::LtMachine => true,
            InstKind::LtADevice => !matches!(
                i.params.iter().find(|p| p.key == "type").map(|p| &p.value),
                Some(Value::Str(t)) if ["ota", "varistor"].iter().any(|k| t.eq_ignore_ascii_case(k))
            ),
            InstKind::Vsource | InstKind::Isource => (i.source.as_ref())
                .and_then(|s| s.wave.as_ref())
                .is_some_and(|w| w.kind == WaveKind::Pulse),
            _ => false,
        };
        let hits: Vec<&str> = (self.insts.iter().filter(switching))
            .map(|i| i.name.as_str())
            .collect();
        if hits.is_empty() {
            return;
        }
        let more = match hits.len().saturating_sub(NAMES) {
            0 => String::new(),
            n => format!(" (+{n} more)"),
        };
        let msg = format!(
            ".loopgain {card}: this circuit contains switching parts ({}{more}). .ac sees them \
             frozen at the operating point, so the loop gain of a switching converter is not \
             valid here. Use an averaged model, or .fra with an @ device (transient injection)",
            hits[..hits.len().min(NAMES)].join(", ")
        );
        self.diags
            .push(Severity::Notice, "fs:loopgain:switching", Some(loc), msg);
    }

    /// `.fra`: the transient ends with the last enabled device's schedule (unless Tstop
    /// is given) and the devices go to the IR for fs-out. Without `.fra` an `@` device only
    /// injects its stimulus (LTspice ends such a `.tran` after 5 points).
    fn fra_fixup(&mut self, c: &mut Circuit) {
        let mut devs = std::mem::take(&mut self.fra_devs);
        let fra_tran =
            self.fra_card.is_some() && matches!(c.analyses.first(), Some(Analysis::Tran { .. }));
        if !fra_tran {
            if let Some(d) = devs.first() {
                self.diags.push(
                    Severity::Warning,
                    "lt:fra:no-fra-card",
                    self.fra_card,
                    format!(
                        "@{}: an FRA device without a .fra analysis only injects its stimulus \
                         (LTspice ends such a transient after 5 points)",
                        d.name
                    ),
                );
            }
            return;
        }
        let end = devs
            .iter()
            .filter(|d| d.enabled)
            .filter_map(|d| fs_spec::fra::Schedule::decode(&d.schedule).ok())
            .map(|s| s.end())
            .fold(f64::NAN, fs_spec::fmax);
        if let Some(Analysis::Tran { tstop, .. }) = c.analyses.first_mut() {
            if tstop.is_nan() {
                *tstop = end;
            }
            if tstop.is_nan() || *tstop <= 0.0 {
                self.diags.push(
                    Severity::Error,
                    "lt:fra:no-device",
                    self.fra_card,
                    ".fra without an enabled @ FRA device",
                );
            }
        }
        // The clock of the circuit: the longest period of a PULSE source that fits
        // twice into the shortest tone period (not a slow load step)
        let periods: Vec<f64> = (self.insts.iter())
            .filter_map(|i| i.source.as_ref()?.wave.as_ref())
            .filter(|w| w.kind == WaveKind::Pulse && w.ncycles.is_none_or(|n| n == 0.0))
            .filter_map(|w| w.args.get(6).copied())
            .collect();
        let clocked = |a: &[f64]| -> Option<Vec<f64>> {
            let mut s = fs_spec::fra::Schedule::decode(a).ok()?;
            let thi = (s.segs.iter().map(|g| g.t_hi())).fold(f64::INFINITY, fs_spec::fmin);
            let fits = periods.iter().filter(|p| **p > 0.0 && 2.0 * **p <= thi);
            s.tsw = fits.copied().fold(0.0, fs_spec::fmax);
            Some(s.encode())
        };
        for d in &mut devs {
            d.schedule = clocked(&d.schedule).unwrap_or_default();
        }
        for i in &mut self.insts {
            if let Some(w) = i.source.as_mut().and_then(|s| s.wave.as_mut())
                && w.kind == WaveKind::Fra
                && let Some(a) = clocked(&w.args)
            {
                w.args = a;
            }
        }
        c.fras = devs;
    }

    /// LTspice 17.2.4's rule for several analysis cards (probes `tests/decks/front/fe/an_*`):
    /// `.op` is not exclusive: with any other analysis card (before or after it, in the deck or
    /// an `.include`d file) LTspice runs only that analysis, byte-identical to the deck without
    /// the `.op` (raw and `.op.raw`), and repeated `.op` cards run one OP. Two cards of
    /// `.tran`/`.ac`/`.dc`/`.noise`/`.tf` (any order, also the same kind twice) stop LTspice
    /// with "Fatal Error: Previous analysis already found: <first card>". The IR therefore
    /// carries exactly the one analysis LTspice runs.
    fn select_analysis(&mut self, c: &mut Circuit, cards: &[(usize, &crate::library::Directive)]) {
        // a `.dc param` card is a stepped `.op` in the IR but an analysis card of its own
        // (whether LTspice also runs it alone next to `.op` is not probed)
        let is_op = |i: usize, d: &crate::library::Directive| {
            matches!(c.analyses[i], Analysis::Op) && d.word != "dc"
        };
        let mut others: Vec<&(usize, &crate::library::Directive)> =
            cards.iter().filter(|(i, d)| !is_op(*i, d)).collect();
        // `.ac ... hb`, `.noise ... hb` run on the solution of the deck's `.hb` card: one
        // analysis
        let on_hb = |i: usize| c.analyses[i].on_hb();
        if let Some(&&(ac, d)) = others.iter().find(|o| on_hb(o.0)) {
            let hb = |i: usize| matches!(c.analyses[i], Analysis::Hb { .. });
            if let Some(at) = others.iter().position(|o| hb(o.0)) {
                let (hb, _) = *others.remove(at);
                if hb < ac {
                    // the analysis that is run comes first
                    c.analyses.swap(hb, ac);
                    return self.select_analysis(c, &swapped(cards, hb, ac));
                }
            } else {
                self.diags.push(
                    Severity::Error,
                    "fs:hb:no-card",
                    Some(d.loc),
                    format!(
                        "{}: the word hb needs a .hb card in the deck (the large signal the small \
                         one is added to), e.g. .hb 100Meg",
                        d.text
                    ),
                );
            }
        }
        if let [(_, first), (_, second), ..] = others.as_slice() {
            self.diags.push(
                Severity::Error,
                "lt:analysis:multiple",
                Some(second.loc),
                format!(
                    "a second analysis card .{}: LTspice stops (\"Previous analysis already found: {}\")",
                    second.word, first.text
                ),
            );
        }
        let n_op = cards.iter().filter(|(i, d)| is_op(*i, d)).count();
        if !others.is_empty() && n_op > 0 {
            for (i, d) in cards {
                if is_op(*i, d) {
                    self.diags.push(
                        Severity::Notice,
                        "lt:op:with-analysis",
                        Some(d.loc),
                        format!(
                            ".op with .{}: LTspice runs only the .{} (its operating point is the analysis' own)",
                            others[0].1.word, others[0].1.word
                        ),
                    );
                }
            }
            let keep: Vec<bool> = (0..c.analyses.len())
                .map(|i| !cards.iter().any(|(j, d)| *j == i && is_op(i, d)))
                .collect();
            let mut k = keep.iter();
            c.analyses.retain(|_| k.next().copied().unwrap_or(true));
        } else if n_op > 1 {
            c.analyses.truncate(1);
        }
    }

    /// `.noise ... hb [k]`: the card without the word, and the sideband of the input. As on
    /// the `.ac` card `hb` is the word only where no frequency of a list can have that name.
    #[allow(clippy::type_complexity)]
    fn noise_sideband(
        &mut self,
        mut toks: Vec<String>,
    ) -> Result<(Vec<String>, Option<Vec<i32>>), LErr> {
        let list = toks.get(2).is_some_and(|t| t.eq_ignore_ascii_case("list"));
        let from = if list { 4 } else { 6 };
        let word = |t: &String| t.eq_ignore_ascii_case("hb");
        let Some(at) = (from..toks.len()).find(|&i| word(&toks[i])) else {
            return Ok((toks, None));
        };
        if list && self.sweep_num("hb").is_ok() {
            return Ok((toks, None));
        }
        let rest = toks.split_off(at).split_off(1);
        let k = match rest.as_slice() {
            [] => Some(Vec::new()),
            [k] => k.split(':').map(|v| v.parse::<i32>().ok()).collect(),
            _ => None,
        };
        match k {
            Some(k) if at == from || list => Ok((toks, Some(k))),
            _ => Err(err(
                "fs:hb:noise",
                "after the word hb a .noise card has at most the sideband of the input: hb, hb 1, \
                 hb -1, with two tones hb 1:-1",
            )),
        }
    }

    /// The words of a `.tran` card about saved states.
    fn tran_words(&mut self, toks: &[String], from: u32) -> Result<TranWords, LErr> {
        let bad = |t: String| err("syntax:tran", t);
        let mut w = TranWords::default();
        for t in toks.iter().filter(|t| is_tran_word(t)) {
            let (key, val) = t.split_once('=').unwrap_or((t, ""));
            let key = key.to_ascii_lowercase();
            self.diags.feature(format!("fs:tran:{key}"));
            let time = |e: &mut Self| match e.eval_num(val, 0)? {
                x if x > 0.0 && x.is_finite() => Ok(x),
                _ => Err(bad(format!(".tran {t}: a time above 0 is needed"))),
            };
            match key.as_str() {
                "save" if val.is_empty() => w.save.file = true,
                "save" => {
                    return Err(bad(
                        ".tran save= : write save alone, the file is <deck>.fst".into(),
                    ));
                }
                "at" => w.save.at = Some(time(self)?),
                "then" => w.save.then = Some(time(self)?),
                "phases" => {
                    let n = self.eval_num(val, 0)?;
                    if !(n.fract() == 0.0 && (2.0..=MAX_PHASES).contains(&n)) {
                        return Err(bad(format!(".tran {t}: a whole number from 2 to 64")));
                    }
                    w.save.phases = n as u32;
                }
                _ => {
                    let name = crate::library::start_of(t);
                    let file = (self.lib.tran_starts.iter())
                        .find(|s| s.0 == from && Some(&*s.1) == name)
                        .ok_or_else(|| bad(format!("unparsable .tran: {t}")))?;
                    w.start = Some(file.clone());
                }
            }
        }
        Ok(w)
    }

    /// `phases=` of a card, for the points of the deck; what is wrong with it the card says.
    pub(crate) fn phases(&mut self, toks: &[String]) -> Option<u32> {
        let v = toks.iter().find_map(|t| {
            let (k, v) = t.split_once('=')?;
            k.eq_ignore_ascii_case("phases").then_some(v)
        })?;
        let n = self.eval_num(v, 0).ok()?;
        (n.fract() == 0.0 && (2.0..=MAX_PHASES).contains(&n)).then_some(n as u32)
    }

    /// What a `.tran` card keeps and goes on from.
    fn tran_state(
        &mut self,
        c: &mut Circuit,
        w: TranWords,
        steady: bool,
        fresh: bool,
    ) -> Result<(), LErr> {
        let bad = |t: &str| Err(err("syntax:tran", format!(".tran {t}")));
        let s = &w.save;
        if s.at.is_some() && !s.file {
            return bad("at= is the time of save: write save too");
        }
        if s.at.is_some() && (steady || s.then.is_some()) {
            return bad("at= does not go with steady or then=, which take the end of the run");
        }
        if s.phases > 0 && (s.then.is_none() || !steady) {
            return bad("phases= needs steady, which finds the period, and then=");
        }
        if w.start.is_some() && fresh {
            return bad("start= does not go with uic or startup: the run goes on from the state");
        }
        c.tran_save = (*s != TranSave::default()).then_some(w.save);
        c.tran_start = match w.start {
            None => None,
            Some((_, name, file)) => {
                let step: Vec<_> = (c.step.values.iter())
                    .filter(|v| v.0 != crate::step::PHASE)
                    .cloned()
                    .collect();
                let state = file.and_then(|f| f.pick(&step).cloned());
                let no = |e| err("fs:tran:start", format!(".tran start={name}: {e}"));
                Some(state.map_err(no)?)
            }
        };
        Ok(())
    }

    fn directive(&mut self, d: &crate::library::Directive, c: &mut Circuit) -> Result<(), LErr> {
        let dp = d.dialect.prefix();
        let toks = split_tokens(&d.rest);
        match d.word.as_str() {
            // read by softstart(); checked here for a deck that does not call it
            "softstart" if d.dialect == Dialect::LtSpice => {
                self.diags.feature("lt:dot:softstart");
                self.softstart_scale()?;
            }
            "tran" => {
                self.diags.feature(format!("{dp}:dot:tran"));
                if d.text.as_bytes().get(5) == Some(&b'/') {
                    self.ps_not_used("/OP of .TRAN");
                }
                let mut args = Vec::new();
                let mut mods = Vec::new();
                let mut toks = toks;
                if d.dialect == Dialect::Simetrix {
                    simplis::analysis::simplis_words(&mut toks);
                }
                let words = self.tran_words(&toks, d.loc.file)?;
                for t in toks.iter().filter(|t| !is_tran_word(t)) {
                    if mods.is_empty() && (t.starts_with('{') || si_value(t).is_some()) {
                        args.push(self.eval_num(t, 0)?);
                    } else {
                        mods.push(t.to_ascii_lowercase());
                    }
                }
                let (tstep, tstop, tstart, tmax) = match args.len() {
                    1 => (0.0, args[0], 0.0, None),
                    // `.TRAN tstop tsave`, tsave < tstop (SIMETRIX.md section 7)
                    2 if d.dialect == Dialect::Simetrix && args[0] > args[1] => {
                        (0.0, args[0], args[1], None)
                    }
                    2 => (args[0], args[1], 0.0, None),
                    3 => (args[0], args[1], args[2], None),
                    4 => (args[0], args[1], args[2], Some(args[3])),
                    _ => return Err(err("syntax:tran", "unparsable .tran")),
                };
                let (mut uic, mut startup, mut steady) = (false, false, fs_ir::SteadyStop::Off);
                let nodiscard = mods.iter().any(|m| m == "nodiscard");
                let to_steady = mods.iter().any(|m| m == "steady");
                let how = match mods.iter().rfind(|m| *m == "jump" || *m == "wait") {
                    Some(m) if m == "jump" => fs_ir::SteadyStop::Jump,
                    Some(_) => fs_ir::SteadyStop::Window,
                    None => fs_ir::SteadyStop::PLAIN,
                };
                for m in mods {
                    self.diags.feature(format!("{dp}:tran:{m}"));
                    match m.as_str() {
                        "uic" => uic = true,
                        // PSpice's word for `uic`
                        "skipbp" if self.deck_dialect() == Dialect::PSpice => uic = true,
                        "startup" => startup = true,
                        "nodiscard" | "jump" | "wait" if to_steady => {}
                        "nodiscard" => self.diags.push(
                            Severity::Notice,
                            "lt:tran:nodiscard",
                            Some(d.loc),
                            ".tran nodiscard ignored (it has a meaning only with steady)",
                        ),
                        "steady" => {
                            steady = if nodiscard {
                                fs_ir::SteadyStop::All
                            } else {
                                how
                            };
                        }
                        _ => {
                            let m = m.split('=').next().unwrap_or("");
                            if ["savestate", "savestatetime", "loadstate"].contains(&m) {
                                return Err(decline(
                                    format!("{dp}:tran:{m}"),
                                    format!(".tran {m}: {STATE_WORDS}"),
                                ));
                            }
                            return Err(err("syntax:tran", format!("unknown .tran modifier {m}")));
                        }
                    }
                }
                self.tran_state(c, words, steady != fs_ir::SteadyStop::Off, uic || startup)?;
                c.analyses.push(Analysis::Tran {
                    tstep,
                    tstop,
                    tstart,
                    tmax,
                    uic,
                    startup,
                    steady,
                });
            }
            "fra" => {
                // `.fra [Tstart=t] [Tstop=t] [dTmax=t] [uic] [startup]`: a transient that
                // ends with the last FRA segment unless Tstop is given (fixed up in
                // `directives` once every device is known)
                self.diags.feature(format!("{dp}:dot:fra"));
                let (mut tstart, mut tstop, mut tmax) = (0.0, f64::NAN, None);
                let (mut uic, mut startup) = (false, false);
                for t in &toks {
                    match kv(t) {
                        Some((k, v)) => {
                            let x = self.eval_num(v, 0)?;
                            match k.to_ascii_lowercase().as_str() {
                                "tstart" => tstart = x,
                                "tstop" => tstop = x,
                                "dtmax" => tmax = Some(x),
                                _ => {
                                    return Err(err(
                                        "syntax:fra",
                                        format!("unknown .fra parameter {k}"),
                                    ));
                                }
                            }
                        }
                        None => match t.to_ascii_lowercase().as_str() {
                            "uic" => uic = true,
                            "startup" => startup = true,
                            _ => {
                                return Err(err("syntax:fra", format!("unknown .fra token {t}")));
                            }
                        },
                    }
                }
                self.fra_card = Some(d.loc);
                c.analyses.push(Analysis::Tran {
                    tstep: 0.0,
                    tstop,
                    tstart,
                    tmax,
                    uic,
                    startup,
                    steady: fs_ir::SteadyStop::Off,
                });
            }
            "op" => {
                self.diags.feature(format!("{dp}:dot:op"));
                c.analyses.push(Analysis::Op);
            }
            "ac" => {
                self.diags.feature(format!("{dp}:dot:ac"));
                // numbers with the netlist reader (probes tests/decks/ac/ac_oct2, ac_list:
                // 0.7 = 7*0.1 = 0.7000000000000001 on LTspice's axis)
                let word = |t: Option<&String>| t.is_some_and(|t| t.eq_ignore_ascii_case("hb"));
                if toks.first().is_some_and(|t| t.eq_ignore_ascii_case("list")) {
                    // `hb` at the end is the word unless it is a parameter of the deck
                    let hb = word(toks.last()) && self.sweep_num("hb").is_err();
                    let mut list = Vec::new();
                    for t in &toks[1..toks.len() - usize::from(hb)] {
                        list.push(self.sweep_num(t)?);
                    }
                    if list.is_empty() {
                        return Err(err("syntax:ac", "unparsable .ac list"));
                    }
                    c.analyses.push(Analysis::Ac {
                        sweep: Sweep::List,
                        points: list.len() as f64,
                        fstart: list[0],
                        fstop: list[list.len() - 1],
                        list,
                        hb,
                    });
                } else {
                    if toks.len() < 4 {
                        return Err(err("syntax:ac", "unparsable .ac"));
                    }
                    let sweep = sweep_kind(&toks[0])?;
                    c.analyses.push(Analysis::Ac {
                        sweep,
                        points: self.sweep_num(&toks[1])?,
                        fstart: self.sweep_num(&toks[2])?,
                        fstop: self.sweep_num(&toks[3])?,
                        list: Vec::new(),
                        hb: toks.len() == 5 && word(toks.get(4)),
                    });
                }
            }
            "net" => {
                self.diags.feature(format!("{dp}:dot:net"));
                self.net_card(&toks, d.loc)?;
            }
            "lin" => {
                self.diags.feature(format!("{dp}:dot:lin"));
                self.lin_card(&toks, d.loc)?;
            }
            "sp" => {
                self.diags.feature(format!("{dp}:dot:sp"));
                let a = self.sp_card(&toks, d.loc)?;
                c.analyses.push(a);
            }
            "noise" => {
                self.diags.feature(format!("{dp}:dot:noise"));
                // `.noise out in list f1 f2 ...` (probe tests/decks/front/fe2/parse/noise_list:
                // LTspice's values at those frequencies equal the `dec` run's)
                let (toks, hb) = self.noise_sideband(toks)?;
                if toks.get(2).is_some_and(|t| t.eq_ignore_ascii_case("list")) {
                    let mut list = Vec::new();
                    for t in &toks[3..] {
                        list.push(self.sweep_num(t)?);
                    }
                    if list.is_empty() {
                        return Err(err("syntax:noise", "unparsable .noise list"));
                    }
                    c.analyses.push(Analysis::Noise {
                        output: toks[0].to_lowercase(),
                        input: toks[1].to_lowercase(),
                        sweep: Sweep::List,
                        points: list.len() as f64,
                        fstart: list[0],
                        fstop: list[list.len() - 1],
                        list,
                        hb,
                    });
                } else {
                    if toks.len() < 6 {
                        return Err(err("syntax:noise", "unparsable .noise"));
                    }
                    c.analyses.push(Analysis::Noise {
                        output: toks[0].to_lowercase(),
                        input: toks[1].to_lowercase(),
                        sweep: sweep_kind(&toks[2])?,
                        points: self.eval_num(&toks[3], 0)?,
                        fstart: self.eval_num(&toks[4], 0)?,
                        fstop: self.eval_num(&toks[5], 0)?,
                        list: Vec::new(),
                        hb,
                    });
                }
            }
            "hb" => {
                self.diags.feature("fs:dot:hb");
                let a = self.hb_card(c, &toks, d.loc.file)?;
                c.analyses.push(a);
            }
            "pop" => {
                self.diags.feature("fs:dot:pop");
                let gate =
                    |t: &String| kv(t).is_some_and(|k| k.0.eq_ignore_ascii_case("trig_gate"));
                match d.dialect == Dialect::Simetrix && toks.iter().any(gate) {
                    true => self.simplis_pop(c, toks, d.loc)?,
                    false => self.pop_card(c, &toks)?,
                }
            }
            "loopgain" => {
                self.diags.feature(format!("{dp}:dot:loopgain"));
                self.loop_cards.push((d.loc, toks));
            }
            "tf" => {
                self.diags.feature(format!("{dp}:dot:tf"));
                if toks.len() < 2 {
                    return Err(err("syntax:tf", "unparsable .tf"));
                }
                c.analyses.push(Analysis::Tf {
                    output: toks[0].to_lowercase(),
                    input: toks[1].to_lowercase(),
                });
            }
            "dc" => {
                self.diags.feature(format!("{dp}:dot:dc"));
                let mut levels = self.dc_card(&toks)?;
                // the outer levels (all levels after a `param` first one) run as step points
                // (`step::plan`, which declines what it cannot run)
                // an inner `temp` level stays the `.dc` analysis: its points are warm-started
                // `.op`s of one sweep (`step` module docs)
                let inner = levels.swap_remove(0);
                if inner.param {
                    // a stepped `.op` (`step` module docs)
                    c.analyses.push(Analysis::Op);
                } else {
                    c.analyses.push(Analysis::Dc {
                        sweeps: vec![inner.sweep],
                    });
                }
            }
            "four" | "fourier" => {
                self.diags.feature(format!("{dp}:dot:four"));
                let card = self.four_card(&toks, d.loc)?;
                c.fours.push(card);
            }
            "options" | "option" | "opt" | "opts" => {
                self.diags.feature(format!("{dp}:dot:options"));
                let toks = match d.dialect {
                    Dialect::Simetrix => self.simplis_options(toks, d.loc)?,
                    _ => toks,
                };
                self.options(&toks, &mut c.options)?;
            }
            // how far PSpice may loosen its limits when it finds no solution; the ports of its
            // timing report for digital parts
            w @ ("autoconverge" | "external") if self.deck_dialect() == Dialect::PSpice => {
                self.diags.feature(format!("ps:dot:{w}"));
                self.ps_not_used(&format!(".{w}"));
            }
            "temp" => {
                // handled with .step (circuit temperature)
            }
            "step" => {}
            "save" => {
                self.diags.feature(format!("{dp}:dot:save"));
                self.save_locs.push(d.loc);
                for t in &toks {
                    if t.contains('*') {
                        // as on `.print` (`save_wildcard`)
                        let queued = match call_form(t) {
                            Some((f, inner)) => self.save_wildcard(
                                &f.to_ascii_lowercase(),
                                inner,
                                t,
                                d.loc,
                                "save",
                            )?,
                            None => false,
                        };
                        if !queued {
                            self.diags.push(
                                Severity::Warning,
                                "lt:save:wildcard",
                                Some(d.loc),
                                format!(".save {t}: this wildcard saves no column (ignored)"),
                            );
                        }
                        continue;
                    }
                    if let Some((name, kind)) = dev_current(t) {
                        // LTspice names a subcircuit element `u1:r1` only: a dotted name
                        // (`I(xu1.r1)`) writes no column (probes devprobe/of3_one_x*_dot); the
                        // names of the element and the X line may have a dot (`I(r_a.b)`;
                        // `I(u1.a:r1)`)
                        let written = t[t.find('(').map_or(0, |k| k + 1)..].trim_start();
                        let (path, leaf) = written.rsplit_once(':').unwrap_or(("", written));
                        if path.to_lowercase().contains(".x") || fs_ir::inside(leaf) {
                            self.diags.push(
                                Severity::Warning,
                                "lt:save:unresolved",
                                Some(d.loc),
                                format!(
                                    ".save {t}: LTspice names subcircuit elements as \
                                     `u1:r1`; no column (ignored)"
                                ),
                            );
                            continue;
                        }
                        let target = match kind {
                            Some(k) => Target::Term(name, k),
                            None => Target::Current(name),
                        };
                        self.pending.push(Pending::Save {
                            target,
                            literal: None,
                            loc: d.loc,
                        });
                        continue;
                    }
                    // `V(a,b)` saves `V(a)` and `V(b)` (ground writes
                    // no column), as on `.print`; LTspice 17.2.4 probes
                    // sv_*: `V(ss,vic)`, `V(ss, vic)`, `V(vic,ss)` ->
                    // columns V(ss) V(vic); `V(vic,0)` -> V(vic); `V(vic,nope)` -> V(vic)
                    if let Some((f, inner)) = call_form(t)
                        && f.eq_ignore_ascii_case("v")
                        && let [p, q] = inner.split(',').map(str::trim).collect::<Vec<_>>()[..]
                        && !p.is_empty()
                        && !q.is_empty()
                    {
                        for n in [p, q] {
                            if n == "0" {
                                continue;
                            }
                            let one = format!("V({n})");
                            if let Some((target, _)) = self.probe_target(0, &one) {
                                let literal = self.probe_literal(0, &one).filter(|l| *l != target);
                                self.pending.push(Pending::Save {
                                    target,
                                    literal,
                                    loc: d.loc,
                                });
                            }
                        }
                        continue;
                    }
                    if self.net_save(t, d.loc) {
                        continue;
                    }
                    match self.probe_target(0, t) {
                        // LTspice 17.2.4 writes no column for `Ix(..)` on `.save`, in any
                        // spelling (probes devprobe/of1_ix_save1..3); said, not silent
                        Some((Target::Port(..), _)) => self.diags.push(
                            Severity::Warning,
                            "lt:save:ix",
                            Some(d.loc),
                            format!(
                                ".save {t}: a subcircuit port current on .save writes no \
                                 column (as LTspice; ignored)"
                            ),
                        ),
                        Some((target, _)) => {
                            let literal = self.probe_literal(0, t).filter(|l| *l != target);
                            self.pending.push(Pending::Save {
                                target,
                                literal,
                                loc: d.loc,
                            })
                        }
                        None => self.diags.push(
                            Severity::Warning,
                            "lt:save:form",
                            Some(d.loc),
                            format!(".save item {t} not understood (ignored)"),
                        ),
                    }
                }
            }
            "savebias" => {
                self.diags.feature(format!("{dp}:dot:savebias"));
                let s = crate::files::savebias(self, &d.rest, d.loc)?;
                c.savebias.push(s);
            }
            "wave" => {
                self.diags.feature(format!("{dp}:dot:wave"));
                let w = crate::files::wave(self, &d.rest, d.loc)?;
                c.waves.push(w);
            }
            "scale" => self.diags.feature("fs:dot:scale"), // read before the elements
            "heat" => {
                self.diags.feature("fs:dot:heat");
                heat::card(self, &d.rest, d.loc, c)?;
            }
            "print" => {
                if let Some((_, items)) = toks
                    .split_first()
                    .filter(|t| t.0.eq_ignore_ascii_case("hb"))
                {
                    // a table of lines in the log; it saves and drops no column
                    self.diags.feature("fs:dot:print:hb");
                    let items: Vec<String> = (items.iter())
                        .flat_map(|t| split_top(t, ','))
                        .filter(|t| !t.is_empty())
                        .map(
                            |t| match t.strip_prefix('{').and_then(|t| t.strip_suffix('}')) {
                                Some(t) => t.to_string(),
                                None => t,
                            },
                        )
                        .collect();
                    if items.is_empty() {
                        return Err(err("syntax:print:hb", ".print hb without an item"));
                    }
                    c.hb_tables.push(items);
                    return Ok(());
                }
                if let Some((_, names)) = toks
                    .split_first()
                    .filter(|t| t.0.eq_ignore_ascii_case("parts"))
                {
                    self.diags.feature("fs:dot:print:parts");
                    let names = names.iter().flat_map(|t| split_top(t, ','));
                    let names = names.filter(|t| !t.is_empty()).map(|t| t.to_lowercase());
                    let before = c.parts.len();
                    c.parts.extend(names);
                    if c.parts.len() == before {
                        c.parts.push("*".into());
                    }
                    return Ok(());
                }
                self.diags.feature(format!("{dp}:dot:print"));
                self.print_card(&toks, d.loc)?;
            }
            "meas" | "measure" => {
                self.diags.feature(format!("{dp}:dot:meas"));
                c.meas.push(MeasCard {
                    text: d.text.clone(),
                    loc: Some(d.loc),
                });
            }
            "title" => {
                // LTspice 17.2.4 ignores `.title` (probes tests/decks/front/title_*: the raw
                // `Title:` and the log's `Circuit:` stay the deck's first line, no message)
                self.diags.feature(format!("{dp}:dot:title"));
            }
            w => {
                return Err(err(
                    format!("{dp}:dot:unknown:{w}"),
                    format!("unknown dot card .{w}"),
                ));
            }
        }
        Ok(())
    }

    /// A wildcard item `<f>(<inner>)` (`inner` contains `*`) of `.print` or `.save` (`card`):
    /// `Ok(true)` when it was queued, `Ok(false)` when LTspice writes no column for it (the
    /// caller reports it). LTspice 17.2.4 treats the two cards alike (`.save I(*)` writes
    /// only the current columns, fixture devprobe/adp_istar).
    /// (probes devprobe/print_w_*, _m_stars, _d_*): V(*) and I(*) save every
    /// top-level node / element current, I<x>(*) one terminal kind; W(*), P(*) save nothing.
    /// A name pattern other than a bare `*`: LTspice 17.2.4 saves nothing for `i2(R*)` (probe
    /// devprobe/print_d_i1star); for `V(b*)`, `I(R*)` it saves the matching top-level
    /// nodes / element currents (probes print_vglob, _iglob). Unprobed and
    /// declined: a pattern that could match a hierarchical name (leading `*`, leading `x`),
    /// `?`/`[`, a node pair.
    fn save_wildcard(
        &mut self,
        fl: &str,
        inner: &str,
        t: &str,
        loc: SrcLoc,
        card: &str,
    ) -> Result<bool, LErr> {
        if inner.trim() == "*" {
            if fl == "v" || fl.starts_with('i') {
                let kind = if fl == "v" {
                    "V".to_string()
                } else {
                    format!("I{}", &fl[1..])
                };
                self.pending.push(Pending::SaveAll { kind });
                return Ok(true);
            }
            return Ok(false);
        }
        if fl != "v" && fl != "i" {
            return Ok(false);
        }
        let pat: String = (inner.chars())
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .to_lowercase();
        if pat.starts_with('*') || pat.starts_with('x') || pat.contains(['?', '[', ',', ':']) {
            return Err(decline(
                format!("lt:{card}:item"),
                format!(".{card} item {t}: this name pattern is not supported"),
            ));
        }
        self.pending.push(Pending::SaveGlob {
            node: fl == "v",
            pat,
            loc,
        });
        Ok(true)
    }

    /// `.print [tran|ac|dc|op|noise|tf] item ...`: LTspice 17.2.4 reads it as `.save` of its
    /// items (probes `tests/decks/front/fe/pr_*`): the raw holds exactly the printed vectors
    /// (which changes the compressed points and hence `.meas` results), the analysis word is
    /// dropped whatever the analysis (`pr_ac`, `pr_dc`), `V(a,b)` saves `V(a)` and `V(b)`
    /// (`pr_diff`), commas separate (`pr_comma`), several `.print`/`.save` cards add up
    /// (`pr_two`, `pr_save`), an unknown node is skipped (`pr_unres`), `all` saves every vector
    /// (`pr_all`), other items are ignored with a Warning (`format=csv`, `precision=10`,
    /// `file=x`, `vm(a)`, `VR(a)`, `IM(V1)`/`IP`/`IR`/`II`/`IDB`, `-I(R1)`, `R1:R`, `PZ`: `pr_kv`, `pr_prec`, `pr_file`,
    /// `pr_vm_mix`, `pr_vr_mix`, `pr_neg`, `pr_colon`, `pr_word`), and an empty set is fatal
    /// ("Bad .save request", `pr_none`, `pr_vm`, `pr_print_bad`, `pr_sub`). An expression item
    /// `{...}` saves at most one `V()` ([`print_expr_v`]); `V(*)`, `I(*)`, `IB(*)`-like
    /// wildcards save the top-level vectors of that class (`Pending::SaveAll`; `V(*)` also
    /// writes top-level device and T line internal nodes), `W(*)`/`P(*)` nothing. Declined: `Ic(Q1)`-like device
    /// currents, hierarchical `x1.n` names.
    fn print_card(&mut self, toks: &[String], loc: SrcLoc) -> Result<(), LErr> {
        let mut items: Vec<String> = Vec::new();
        for t in toks {
            items.extend(split_top(t, ',').into_iter().filter(|p| !p.is_empty()));
        }
        if items.first().is_some_and(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "tran" | "ac" | "dc" | "op" | "noise" | "tf"
            )
        }) {
            items.remove(0);
        }
        let bad = |t: &str, why: &str| decline("lt:print:item", format!(".print item {t}: {why}"));
        let mut ignored = Vec::new();
        for t in &items {
            if t.eq_ignore_ascii_case("all") {
                self.print_all = true;
                continue;
            }
            if t.starts_with('{') {
                // LTspice saves at most one V() of an expression (below)
                match print_expr_v(t) {
                    Some(nodes) => {
                        for p in nodes {
                            let target = Target::Node(self.node_name(0, &lt_hier_node(&p)));
                            let literal =
                                Some(Target::Node(self.node_name(0, &p))).filter(|l| *l != target);
                            self.pending.push(Pending::Save {
                                target,
                                literal,
                                loc,
                            });
                        }
                    }
                    None => ignored.push(t.clone()),
                }
                continue;
            }
            let Some((f, inner)) = call_form(t) else {
                ignored.push(t.clone());
                continue;
            };
            let fl = f.to_ascii_lowercase();
            if inner.contains('*') {
                if !self.save_wildcard(&fl, inner, t, loc, "print")? {
                    ignored.push(t.clone());
                }
                continue;
            }
            if fl == "ix" {
                // a subcircuit port current, as on `.save`
                let inner: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
                let Some(target) = port_target("", &inner, false) else {
                    return Err(bad(t, "expected Ix(<instance>:<port>)"));
                };
                let literal = port_target("", &inner, true).filter(|l| *l != target);
                self.pending.push(Pending::Save {
                    target,
                    literal,
                    loc,
                });
                continue;
            }
            if fl != "v" && fl != "i" {
                // The complex-part forms IM/IP/IR/II/IDB save nothing in LTspice 17.2.4,
                // like VM/VR (probe `.print ac IM(V1) IR(R1) IP(Q1) ...` -> no vector)
                if fl.starts_with('i') && !matches!(fl.as_str(), "im" | "ip" | "ir" | "ii" | "idb")
                {
                    // Ic(Q1), Ix(X1:p): device and pin currents LTspice may save
                    return Err(bad(t, "device terminal currents are not supported"));
                }
                ignored.push(t.clone());
                continue;
            }
            let inner: String = inner.chars().filter(|c| !c.is_whitespace()).collect();
            let parts: Vec<&str> = inner.split(',').collect();
            if parts.iter().any(|p| p.is_empty() || fs_ir::inside(p)) {
                // LTspice cannot resolve `x1.n` ("Bad .save request", pr_sub)
                return Err(bad(t, "hierarchical or empty names are not supported"));
            }
            match (fl.as_str(), parts.len()) {
                ("v", 1 | 2) => {
                    for p in parts {
                        let target = Target::Node(self.node_name(0, &lt_hier_node(p)));
                        let literal =
                            Some(Target::Node(self.node_name(0, p))).filter(|l| *l != target);
                        self.pending.push(Pending::Save {
                            target,
                            literal,
                            loc,
                        });
                    }
                }
                ("i", 1) => {
                    let target = Target::Current(lt_hier_node(parts[0]).to_lowercase());
                    let literal =
                        Some(Target::Current(parts[0].to_lowercase())).filter(|l| *l != target);
                    self.pending.push(Pending::Save {
                        target,
                        literal,
                        loc,
                    });
                }
                _ => return Err(bad(t, "unexpected argument count")),
            }
        }
        if !ignored.is_empty() {
            self.diags.push(
                Severity::Warning,
                "lt:print:ignored",
                Some(loc),
                format!(".print items ignored as by LTspice: {}", ignored.join(" ")),
            );
        }
        self.print_locs.push(loc);
        Ok(())
    }

    /// `.four <freq> [Nharmonics] [Nperiods] <trace> ...` (LTspice 17.2.4, probes
    /// tests/decks/meas/four_*): numbers until the first trace; Nharmonics 0 = the default 9, a
    /// negative one is LTspice's fatal error (declined); Nperiods 0 = 1, negative = the whole
    /// run, a non-integer literal (`2.5`, `1.0`) makes LTspice skip the card silently. A trace is
    /// `name(args)`; LTspice ignores anything after the closing parenthesis (`V(b)*2` is
    /// `V(b)`).
    fn four_card(&mut self, toks: &[String], loc: SrcLoc) -> Result<fs_ir::FourCard, LErr> {
        let numeric = |t: &str| {
            t.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | '+' | '-' | '{'))
        };
        let n_nums = toks.iter().take_while(|t| numeric(t)).count();
        if n_nums == 0 || n_nums > 3 {
            return Err(err("syntax:four", "unparsable .four"));
        }
        let freq = self.eval_num(&toks[0], 0)?;
        if !(freq.is_finite() && freq > 0.0) {
            return Err(decline(
                "lt:four:freq",
                format!(".four frequency {freq} is not positive"),
            ));
        }
        // integer argument: a plain integer literal or a `{}` expression with an integral value
        let int_arg = |s: &mut Self, t: &str| -> Result<Option<i64>, LErr> {
            let body = t.strip_prefix(['+', '-']).unwrap_or(t);
            if !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()) {
                return Ok(t.parse::<i64>().ok());
            }
            if t.starts_with('{') {
                let v = s.eval_num(t, 0)?;
                if v.fract() == 0.0 && v.abs() < 1e15 {
                    return Ok(Some(v as i64));
                }
            }
            Ok(None)
        };
        let mut nharm = 9u32;
        if n_nums >= 2 {
            match int_arg(self, &toks[1])? {
                Some(0) => {}
                Some(n) if n > 0 && n <= 100_000 => nharm = n as u32,
                Some(n) if n < 0 => {
                    return Err(decline(
                        "lt:four:nharm",
                        format!(".four harmonics {n}: LTspice stops with a fatal error"),
                    ));
                }
                _ => {
                    return Err(decline(
                        "lt:four:nharm",
                        format!(".four harmonics {} not understood", toks[1]),
                    ));
                }
            }
        }
        let (mut nperiods, mut ignored) = (1i64, false);
        if n_nums == 3 {
            match int_arg(self, &toks[2])? {
                Some(n) => nperiods = n,
                // LTspice prints nothing for a card with a non-integer period count literal
                None if si_value(&toks[2]).is_some() && !toks[2].starts_with('{') => ignored = true,
                None => {
                    return Err(decline(
                        "lt:four:nperiods",
                        format!(".four periods {} not understood", toks[2]),
                    ));
                }
            }
        }
        let mut traces = Vec::new();
        for t in &toks[n_nums..] {
            let (Some(open), Some(close)) = (t.find('('), t.find(')')) else {
                return Err(decline(
                    "lt:four:trace",
                    format!(".four trace {t} is not of the form V(...) or I(...)"),
                ));
            };
            if close < open || open == 0 {
                return Err(decline(
                    "lt:four:trace",
                    format!(".four trace {t} is not of the form V(...) or I(...)"),
                ));
            }
            let f = &t[..open];
            let f = if f.eq_ignore_ascii_case("v") || f.eq_ignore_ascii_case("i") {
                f.to_ascii_uppercase()
            } else {
                f.to_string()
            };
            let inner: String = t[open + 1..close]
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_lowercase();
            traces.push(fs_ir::FourTrace {
                text: format!("{f}({inner})"),
                sin_phase: None,
            });
        }
        if traces.is_empty() {
            return Err(err("syntax:four", ".four without a trace"));
        }
        Ok(fs_ir::FourCard {
            freq,
            nharm,
            nperiods,
            ignored,
            traces,
            loc: Some(loc),
        })
    }

    fn ps_not_used(&mut self, what: &str) {
        let what = what.to_ascii_uppercase();
        if !self.ps_unused.contains(&what) {
            self.ps_unused.push(what);
        }
    }

    fn options(&mut self, toks: &[String], o: &mut Options) -> Result<(), LErr> {
        use crate::options::{Applied, OptErr, OptVal, PSPICE_UNUSED, set_deck_option};
        for t in toks {
            let (key, val) = match kv(t) {
                Some((k, v)) => (k.to_ascii_lowercase(), Some(v)),
                None => (t.to_ascii_lowercase(), None),
            };
            self.diags.feature(format!("lt:option:{key}"));
            if self.deck_dialect() == Dialect::PSpice && PSPICE_UNUSED.contains(&key.as_str()) {
                self.ps_not_used(&key);
                continue;
            }
            // LTspice 17.2.4 has no seed option: "unrecognized option: seed", fatal (probe
            // mc_seed); its random functions always start from the same state
            if key == "seed" {
                return Err(err(
                    "lt:option:seed",
                    "unrecognized option: seed (LTspice stops; its mc() sequence is fixed)",
                ));
            }
            // a value that does not evaluate stays text (kept by unknown keys); a numeric key
            // reports the evaluation error
            let mut eval_err = None;
            let arg = match val {
                None => OptVal::Flag,
                Some(v) if key == "method" => OptVal::Text(v),
                Some(v) => match self.eval_num(v, 0) {
                    Ok(x) => OptVal::Num(x),
                    Err(e) => {
                        eval_err = Some(e);
                        OptVal::Text(v)
                    }
                },
            };
            // the first setting of an LTspice key wins (`set_deck_option`)
            match set_deck_option(o, &key, arg) {
                Ok(Applied::Set | Applied::Duplicate) => {}
                Ok(Applied::PivtolIgnored) => self.diags.push(
                    Severity::Note,
                    "lt:option:pivtol-ignored",
                    None,
                    ".options pivtol is ignored (LTspice has no absolute pivot threshold)",
                ),
                Ok(Applied::BaudrateIgnored) => self.diags.push(
                    Severity::Notice,
                    "lt:option:baudrate-ignored",
                    None,
                    ".options baudrate is ignored: it only folds the traces to an eye in LTspice's \
                     waveform window (here: fastspice analyze eye)",
                ),
                // (option a): accepted, loudly ignored
                Ok(Applied::PtrantauIgnored) => self.diags.push(
                    Severity::Warning,
                    "lt:option:ptrantau-ignored",
                    None,
                    ".options ptrantau is IGNORED: fastspice's pseudo transient holds the sources \
                     instead of ramping them with LTspice's time constant; a circuit with more \
                     than one DC operating point may settle in another one than LTspice's",
                ),
                // fs-out never compresses waveforms (LTspice's plotwinsize=0, `nocompression`);
                // the value still selects LTspice's nested-.dc point drop (`.dc`)
                Ok(Applied::PlotwinsizeNoCompression) => self.diags.push(
                    Severity::Note,
                    "lt:option:plotwinsize-no-compression",
                    None,
                    ".options plotwinsize: no waveform compression, every point is written as with \
                     plotwinsize=0 (nested .dc sweeps still drop points as LTspice does)",
                ),
                Err(OptErr::NeedsValue) => {
                    return Err(err("syntax:options", format!("option {key} needs a value")));
                }
                Err(OptErr::NotNumeric) => {
                    return Err(eval_err.unwrap_or_else(|| {
                        err("syntax:options", format!("option {key} needs a number"))
                    }));
                }
                Err(OptErr::Method(v)) => {
                    return Err(err(
                        "lt:syntax:method",
                        format!("unknown integration method {v} (LTspice accepts trap and gear)"),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `4.7.0`, `3.2.4`: digits in two or more dot-separated groups (a plain `4.7` stays a number).
fn is_dotted_version(v: &str) -> bool {
    let t = v.trim();
    let groups: Vec<&str> = t.split('.').collect();
    groups.len() >= 3
        && groups
            .iter()
            .all(|g| !g.is_empty() && g.bytes().all(|b| b.is_ascii_digit()))
}

fn unbrace_list(s: &str) -> &str {
    let t = s.trim();
    if t.starts_with('{') && t.ends_with('}') && balanced(&t[1..t.len() - 1]) {
        // a braced expression is a single value even with commas inside calls
        return "";
    }
    t
}

/// `R1 a b 0.55 -2e-3 1e-5`: exactly three plain numbers after the nodes, without a model name and
/// without `R=` or `TC=` on the line, are the value, TC1 and TC2: the line with `tc=`, and
/// how many numbers. Of exactly two the second one is TC1 when it is at most 0.1 in size and smaller
/// than the first; other pairs stay LTspice 17.2.4's (the last one is the value).
fn r_value_tc(toks: &[String]) -> Option<(Vec<String>, usize)> {
    let key = |t: &String| kv(t).map(|(k, _)| k.to_ascii_lowercase());
    let num = |t: &String| match key(t) {
        None => si_value(t.trim_start_matches(['+', '-'])),
        Some(_) => None,
    };
    let rest = toks.get(3..)?;
    let n = rest.iter().take_while(|t| num(t).is_some()).count();
    let (nums, more) = rest.split_at(n);
    let tc1 = |v: &String, tc: &String| num(tc) <= Some(0.1) && num(tc) < num(v);
    if !(n == 3 || n == 2 && tc1(&nums[0], &nums[1]))
        || !(more.iter()).all(|t| key(t).is_some_and(|k| !k.starts_with("tc") && k != "r"))
    {
        return None;
    }
    let mut out = toks[..4].to_vec();
    out.push(format!("tc={}", nums[1..].join(",")));
    out.extend_from_slice(more);
    Some((out, n))
}

/// The expression after `key=` at the start of `raw` (E `vol=`, G `cur=`/`chg=`/`q=`, B `q=`).
fn keyed_expr<'a>(raw: &'a str, keys: &[&str]) -> Option<&'a str> {
    let n = raw.find(|c: char| !c.is_ascii_alphanumeric())?;
    if !keys.iter().any(|k| raw[..n].eq_ignore_ascii_case(k)) {
        return None;
    }
    let e = raw[n..].trim_start().strip_prefix('=')?;
    (!e.starts_with('=')).then(|| e.trim())
}

/// `s` starts with keyword `kw` followed by `=`, `{`, `(` or whitespace.
fn kw_at(s: &str, kw: &str) -> bool {
    s.starts_with(kw)
        && s[kw.len()..]
            .chars()
            .next()
            .is_none_or(|c| c == '=' || c == '{' || c == '(' || c.is_whitespace())
}

/// What to write instead of LTspice's words for saved states.
pub(crate) const STATE_WORDS: &str = "fastspice has its own words for saved states: .tran ... save \
    writes one, .tran ... start=<file> goes on from it (USER-GUIDE 4.11); files of LTspice cannot \
    be read";

const MAX_PHASES: f64 = 64.0;

/// The words of a `.tran` card about saved states.
#[derive(Default)]
struct TranWords {
    save: TranSave,
    start: Option<crate::library::TranStartFile>,
}

fn is_tran_word(t: &str) -> bool {
    let key = t.split('=').next().unwrap_or("");
    t.eq_ignore_ascii_case("save")
        || t.contains('=')
            && ["save", "at", "then", "phases", "start"]
                .iter()
                .any(|k| key.eq_ignore_ascii_case(k))
}

/// The words of a `.hb` card: blanks around `=` and after `,` do not separate, except in quotes.
pub(crate) fn hb_words(card: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for t in split_tokens(card) {
        match words.last_mut() {
            Some(w) if w.ends_with(['=', ',']) || t.starts_with(['=', ',']) => w.push_str(&t),
            _ => words.push(t),
        }
    }
    words
}

/// The analysis cards after the analyses `a` and `b` have changed places.
fn swapped<'d>(
    cards: &[(usize, &'d crate::library::Directive)],
    a: usize,
    b: usize,
) -> Vec<(usize, &'d crate::library::Directive)> {
    let to = |i: usize| match i {
        i if i == a => b,
        i if i == b => a,
        i => i,
    };
    cards.iter().map(|&(i, d)| (to(i), d)).collect()
}

fn sweep_kind(t: &str) -> Result<Sweep, LErr> {
    Ok(match t.to_ascii_lowercase().as_str() {
        "lin" => Sweep::Lin,
        "oct" => Sweep::Oct,
        "dec" => Sweep::Dec,
        "list" => Sweep::List,
        o => return Err(err("syntax:sweep", format!("unknown sweep type {o}"))),
    })
}

/// The element value (`value` parameter) of an instance's parameter list.
fn params_value(ps: &[Param]) -> Option<&Value> {
    ps.iter().find(|p| p.key == "value").map(|p| &p.value)
}

/// `POLY(n) rest` -> (n, rest).
fn poly_head(s: &str) -> Result<(usize, &str), LErr> {
    let t = s.trim_start();
    let open = t
        .find('(')
        .ok_or_else(|| err("syntax:poly", "POLY without (n)"))?;
    let close = t
        .find(')')
        .ok_or_else(|| err("syntax:poly", "POLY without (n)"))?;
    let n: usize = t[open + 1..close]
        .trim()
        .parse()
        .map_err(|_| err("syntax:poly", "POLY(n): n is not an integer"))?;
    if n == 0 {
        return Err(err("syntax:poly", "POLY(0)"));
    }
    Ok((n, &t[close + 1..]))
}

/// POLY coefficient fields with a parenthesized list `(c0, c1, ...)` / `(c0 c1 ...)` expanded
/// (LTspice 17.2.4, probes lt2 and `tests/decks/front/fe2/parse/poly_paren`); a
/// group with one item stays an expression (`(2*3)`).
fn poly_coeffs(ts: &[String]) -> Vec<String> {
    let mut out = Vec::with_capacity(ts.len());
    for t in ts {
        let inner = t
            .strip_prefix('(')
            .and_then(|r| r.strip_suffix(')'))
            .filter(|r| balanced(r));
        match inner.map(split_args) {
            Some(parts) if parts.len() > 1 => out.extend(parts),
            _ => out.push(t.clone()),
        }
    }
    out
}

/// Offset of the first top-level `=` that is not part of `==`, `<=`, `>=`, `!=`.
fn top_level_eq(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut depth = 0i32;
    for i in 0..b.len() {
        match b[i] {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth -= 1,
            b'=' if depth == 0 => {
                let prev = if i > 0 { b[i - 1] } else { b' ' };
                let next = b.get(i + 1).copied().unwrap_or(b' ');
                if !matches!(prev, b'<' | b'>' | b'!' | b'=') && next != b'=' {
                    return Some(i);
                }
            }
            _ => {}
        }
    }
    None
}

/// What [`elaborate`] does about value overrides.
pub enum Vary<'a> {
    None,
    /// Applies them; afterwards `done` has what each slot of the run became.
    Apply {
        set: &'a Resolved,
        done: Vec<Option<f64>>,
    },
    /// Lists every value of the deck that has a name.
    Record(Catalog),
}

/// Does the deck have a `.hb` card?
pub(crate) fn has_hb(lib: &Lib) -> bool {
    lib.directives.iter().any(|d| d.word == "hb")
}

/// The points of `REPEAT FOREVER (...) ENDREPEAT` around the whole list.
fn pwl_forever(text: &str) -> Option<&str> {
    let word = |s: &str, w: &str| {
        s.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w)) as usize * w.len()
    };
    let t = text.trim();
    let t = t[word(t, "repeat")..].trim_start();
    let n = word(t, "forever");
    let t = t[n..].trim();
    let end = t.len().checked_sub("endrepeat".len())?;
    let tail = t.get(end..)?;
    if n == 0 || !tail.eq_ignore_ascii_case("endrepeat") {
        return None;
    }
    let t = t[..end].trim();
    let inner = t
        .strip_prefix('(')
        .and_then(|t| t.strip_suffix(')'))
        .unwrap_or(t);
    (!inner.contains(['(', ')'])).then_some(inner)
}

/// Step-point construction helpers live in `step.rs`; this is the entry for one point, at
/// circuit temperature `temp` with the swept parameter values `params` (`step::point_env`).
/// `crser`: the command line's `fs_crser` (`--option fs_crser=N`), which overrides the deck's
/// `.options fs_crser` (it must be known before the elements are elaborated).
#[allow(clippy::too_many_arguments)]
pub fn elaborate(
    lib: &Lib,
    diags: &mut Diags,
    cache: &mut ParseCache,
    point: &StepPoint,
    temp: f64,
    params: &[(String, f64)],
    crser: Option<bool>,
    vary: &mut Vary<'_>,
) -> Circuit {
    let mut e = Elab::new(lib, diags, cache, params, temp);
    e.vary_start(vary);
    e.stepped = !point.values.is_empty();
    e.crser = match (crser, crser_option(lib)) {
        (Some(on), _) => on,
        (None, Ok(on)) => on,
        (None, Err(loc)) => {
            if point.index == 0 {
                e.diags.push(
                    Severity::Warning,
                    "fs:option:fs_crser:nonliteral",
                    Some(loc),
                    ".options fs_crser needs a number literal; ignored (the default stays: \
                     capacitors with Rser are one series-RC branch; fs_crser=0 opts out)",
                );
            }
            true
        }
    };
    let mut c = Circuit {
        title: lib.title.clone(),
        files: lib
            .files
            .iter()
            .map(|f| f.path.display().to_string())
            .collect(),
        temp,
        step: point.clone(),
        hdl: lib.hdl.iter().map(|h| h.path.clone()).collect(),
        ..Default::default()
    };
    // the global parameters that use a random function, in reverse card order, before the
    // elements (fs_spec::random docs, probe mc_order)
    if let Some(g) = lib.scopes.first() {
        let mut ps: Vec<&crate::library::ParamDef> = g
            .params
            .values()
            .filter(|p| crate::library::has_random_call(&p.text))
            .collect();
        ps.sort_by_key(|p| (p.loc.file, p.loc.line, p.name.clone()));
        for p in ps.into_iter().rev() {
            if let Err(x) = e.param(0, &p.name) {
                e.diags.push(x.sev, x.key, Some(p.loc), x.msg);
            }
        }
    }
    e.check_asserts(0);
    e.scale_start(point.index == 0);
    e.flatten(0, 0);
    e.scale_end();
    e.ibis_packages();
    e.directives(&mut c);
    // top-level .param values and .func definitions for .meas (fs-out): LTspice's .meas sees
    // the global parameters of the step point, not subcircuit ones (probes parity/mp_*)
    if let Some(g) = lib.scopes.first() {
        let mut ps: Vec<&crate::library::ParamDef> = g.params.values().collect();
        ps.sort_by_key(|p| (p.loc.file, p.loc.line, p.name.clone()));
        for p in ps {
            if let Ok(Some(id)) = e.param(0, &p.name) {
                if let Some(v) = e.pool.get_const(id) {
                    c.params.push((p.name.clone(), v));
                }
            }
        }
        let mut fs: Vec<(&String, &crate::library::FuncDef)> = g.funcs.iter().collect();
        fs.sort_by_key(|(n, f)| (f.loc.file, f.loc.line, (*n).clone()));
        c.funcs = fs
            .into_iter()
            .map(|(n, f)| fs_ir::FuncDef {
                name: n.clone(),
                args: f.args.clone(),
                body: f.body.clone(),
            })
            .collect();
    }
    e.vary_end(vary, &c);
    e.finish(c)
}

/// One level of a `.dc` card ([`Elab::dc_card`]): `param` marks a `.dc param X` level, whose
/// `sweep.source` is the lower-case parameter name.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DcLevel {
    pub sweep: DcSweep,
    pub param: bool,
}

#[cfg(test)]
mod port_tests {
    use super::{Target, port_target};

    fn port(i: &str, p: &str) -> Option<Target> {
        Some(Target::Port(i.into(), p.into()))
    }

    /// `Ix(U1:X2:p)` as LTspice names ports: segments without their X, case-free.
    #[test]
    fn ix_names_parse() {
        assert_eq!(port_target("", "U1:Out", false), port("xu1", "out"));
        assert_eq!(port_target("", "u1:X2:A", false), port("xu1.xx2", "a"));
        assert_eq!(port_target("xa.", "1:p", false), port("xa.x1", "p"));
        // literal: the segments as written
        assert_eq!(port_target("", "XU1:Out", true), port("xu1", "out"));
        assert_eq!(port_target("", "XU1:X2:a", true), port("xu1.x2", "a"));
        for bad in ["U1", "U1:", ":p", "U1::p", ""] {
            assert_eq!(port_target("", bad, false), None, "{bad}");
        }
    }
}

#[cfg(test)]
mod dev_current_tests {
    use super::dev_current;

    /// `.save` device currents as LTspice reads them (probes devprobe/of3_one_*,
    /// of3_xs_*): kind case-free and spelled `Id`, path segments are X instances without
    /// their X.
    #[test]
    fn device_current_names_parse() {
        let dc = |n: &str, k: Option<&str>| Some((n.to_string(), k.map(str::to_string)));
        assert_eq!(dev_current("I(R1)"), dc("r1", None));
        assert_eq!(dev_current("id(M1)"), dc("m1", Some("Id")));
        assert_eq!(dev_current("IS( m1 )"), dc("m1", Some("Is")));
        assert_eq!(dev_current("Id(AB:MQ)"), dc("xab.mq", Some("Id")));
        assert_eq!(dev_current("Id(u1:2:mq)"), dc("xu1.x2.mq", Some("Id")));
        // `xu1:m1` is instance XXU1's m1 in LTspice; a dotted name is one element name
        assert_eq!(dev_current("Id(xu1:m1)"), dc("xxu1.m1", Some("Id")));
        assert_eq!(dev_current("Id(xu1.m1)"), dc("xu1.m1", Some("Id")));
        for other in ["V(a)", "Ix(u1:a)", "I(a)=1", "I(:a)", "Ixy(a)", "I()"] {
            assert_eq!(dev_current(other), None, "{other}");
        }
    }

    #[test]
    fn glob_match_star_runs() {
        for (p, n, want) in [
            ("b*", "b", true),
            ("b*", "bb2", true),
            ("b*", "ab", false),
            ("r*", "rm", true),
            ("a*b*c", "axxbyyc", true),
            ("a*b*c", "axxbyy", false),
            ("a**", "a", true),
            ("ab", "ab", true),
            ("ab", "abc", false),
            ("q*", "q1#", true),
        ] {
            assert_eq!(fs_ir::glob_match(p, n), want, "{p} {n}");
        }
    }
}
