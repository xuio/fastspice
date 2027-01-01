//! LTspice/PSpice netlist front end.
//!
//! Entry point: [`load`] turns a deck into one [`fs_ir::Circuit`] per `.step` point plus
//! diagnostics with feature keys. Semantics are ported from the reference
//! converter (validated against LTspice) and from LTspice probes committed under
//! `tests/decks/front/`, never re-guessed.
//!
//! Pipeline: [`source`] (decode, cards) -> [`library`] (includes, scopes, definitions) ->
//! [`step`] (step points) -> [`elab`] (parameters, subcircuit flattening, elements, IR) with
//! expressions parsed by [`ast`] into the hash-consed, exactly folded [`pool`].
#![forbid(unsafe_code)]

pub mod asc;
pub mod ast;
pub mod diag;
pub mod elab;
mod files;
pub mod laplace;
pub mod lex;
pub mod library;
pub mod num;
pub mod options;
pub mod pool;
pub mod psrules;
pub mod source;
pub mod step;
pub mod sx;
pub mod typed;
pub mod vary;
pub mod vfs;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fs_ir::{Circuit, SrcLoc};
pub use library::Library;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// Says how a card was read; nothing written was dropped or changed (`.log` only).
    Note,
    /// A value or a statement was read differently than written, or dropped, as the dialect's
    /// own simulator does (`.log` and a `NOTICE` line on stderr).
    Notice,
    Warning,
    /// Understood but not implemented (`.machine`, wavefile, encrypted, SIMPLIS, ...).
    Unsupported,
    /// Not understood: the deck was not fully parsed.
    Error,
}

#[derive(Clone, Debug)]
pub struct Diagnostic {
    pub severity: Severity,
    /// Feature key (`lt:elem:C:rser`, `ps:abm:table`, `syntax:...`).
    pub key: String,
    pub loc: Option<SrcLoc>,
    pub message: String,
}

#[derive(Clone, Debug, Default)]
pub struct FrontOptions {
    /// LTspice library directories searched after the deck directory (D18); each is searched
    /// directly and through its `sub/` and `cmp/` subdirectories.
    pub lib_dirs: Vec<PathBuf>,
    /// Dialect of the main deck (`--dialect`); None detects it ([`library::Dialect`]).
    pub dialect: Option<library::Dialect>,
    /// A multi-machine batch worker's replay table ([`vfs`]): the loader asks it instead of
    /// the file system. `None`: the file system.
    pub vfs: Option<std::sync::Arc<vfs::Vfs>>,
    /// The caller is a process that loads this one deck and exits: [`load`] does not free the
    /// loaded library and its parse cache (they are leaked; the OS reclaims them at exit). Only
    /// for one-shot command-line runs; a long-lived caller (batch, server, tests) keeps `false`,
    /// or every load leaks its library. Changes no output.
    pub one_shot: bool,
    /// The command line's `fs_crser` (`--option fs_crser=N`): overrides the
    /// deck's `.options fs_crser`, which the elements need before `.options` is elaborated.
    /// `None`: the deck's setting.
    pub crser: Option<bool>,
    /// Parts of the board to exchange (a study's alternatives).
    pub swaps: Swaps,
    /// Model libraries that were read before, in front of the deck's first card.
    pub library: Option<Library>,
}

/// What a study changes on the deck: other parts on the board, and values to measure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Swaps {
    pub parts: Vec<Swap>,
    /// Places whose part is chosen per run ([`vary::Slot::Part`]).
    pub places: Vec<Place>,
    /// Model files, each read as if the deck had a `.lib` card for it at its end.
    pub files: Vec<PathBuf>,
    /// Values of the operating point that a goal names itself, as `V(out)`: each is read as if
    /// the deck had the card `.meas op V(out) max V(out)`.
    pub values: Vec<String>,
    /// Read instead of the deck's file: a deck made from it ([`typed::rewire`]). Its includes are
    /// found from the folder of the deck.
    pub text: Option<std::sync::Arc<[u8]>>,
    /// The path of a deck read from `text` is only a name in messages and the place of its
    /// folder: the file system is not asked for it.
    pub name_only: bool,
}

/// Another type for one part: its card gets the name `model` instead of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Swap {
    /// A part at the top level of the deck.
    pub elem: String,
    /// A `.model`, for an X part a subcircuit.
    pub model: String,
}

/// An X line at the top level of the deck and the parts that can stand on it. A run names the part
/// by its number; without one the deck's own line stays.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub elem: String,
    /// What stands behind the nodes (`C100N`, `a.s2p dc=open`), or `open`: no part there.
    pub choices: Vec<String>,
}

impl FrontOptions {
    /// These options with the netlist of `path` as its text ([`Swaps::text`]), if `path` is a
    /// schematic that can be read: what rewrites a deck works on a netlist.
    fn netlisted(&self, path: &Path) -> Self {
        let mut o = self.clone();
        if o.swaps.text.is_none()
            && let Ok(Some(Schematic {
                netlist: Some(n), ..
            })) = schematic(path, self)
        {
            o.swaps.text = Some(n.into_bytes().into());
        }
        o
    }

    /// Appends the local LTspice installation's library directories that exist, in this order
    /// ([`ltspice_lib_candidates`]), after the ones already given (`--lib DIR` wins). Used by
    /// `fastspice -b` and `fastspice ir` unless `--no-ltspice-lib` (as
    /// LTspice, which searches its library folders). A run's result can then depend on the
    /// install (a deck whose include is found only there); `--no-ltspice-lib` gives
    /// host-independent runs. A `--hosts` batch resolves includes on the coordinator, so its
    /// workers need no install (their loader replays the coordinator's [`vfs`]).
    pub fn with_ltspice_install(self) -> Self {
        self.with_lib_candidates(ltspice_lib_candidates())
    }

    /// Appends each candidate that is an existing directory and not yet listed.
    pub fn with_lib_candidates(mut self, cands: impl IntoIterator<Item = PathBuf>) -> Self {
        for p in cands {
            if p.is_dir() && !self.lib_dirs.contains(&p) {
                self.lib_dirs.push(p);
            }
        }
        self
    }
}

/// Where LTspice keeps its standard libraries (D18), newest layout first:
/// - macOS: `~/Library/Application Support/LTspice/lib`;
/// - Windows: `%LOCALAPPDATA%\LTspice\lib` (LTspice 24 and later), then
///   `%USERPROFILE%\Documents\LTspiceXVII\lib` (LTspice XVII);
/// - Linux (LTspice under Wine): the same two below `~/.wine/drive_c/users/$USER/`.
pub fn ltspice_lib_candidates() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut v = vec![];
    if cfg!(target_os = "macos") {
        if let Some(h) = env("HOME") {
            v.push(h.join("Library/Application Support/LTspice/lib"));
        }
    } else if cfg!(windows) {
        if let Some(l) = env("LOCALAPPDATA") {
            v.push(l.join("LTspice").join("lib"));
        }
        if let Some(u) = env("USERPROFILE") {
            v.push(u.join("Documents").join("LTspiceXVII").join("lib"));
        }
    } else if let (Some(h), Some(u)) = (env("HOME"), env("USER")) {
        let w = h.join(".wine/drive_c/users").join(u);
        v.push(w.join("AppData/Local/LTspice/lib"));
        v.push(w.join("Documents/LTspiceXVII/lib"));
    }
    v
}

#[derive(Clone, Debug, Default)]
pub struct Deck {
    /// One circuit per `.step` point (one if there is no `.step`).
    pub circuits: Vec<std::sync::Arc<Circuit>>,
    pub diagnostics: Vec<Diagnostic>,
    /// Feature key -> uses (recognised constructs and declines), for the coverage report.
    pub features: BTreeMap<String, u32>,
    /// Paths of the files read (index = `SrcLoc::file`).
    pub files: Vec<PathBuf>,
}

impl Deck {
    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity >= Severity::Unsupported)
    }

    /// `file:line: severity [key] message` lines.
    pub fn render_diagnostics(&self) -> String {
        let mut s = String::new();
        for d in &self.diagnostics {
            let at = match d.loc {
                Some(l) => format!(
                    "{}:{}",
                    self.files
                        .get(l.file as usize)
                        .map_or("?".into(), |p| p.display().to_string()),
                    l.line
                ),
                None => "-".into(),
            };
            s.push_str(&format!(
                "{at}: {:?} [{}] {}\n",
                d.severity, d.key, d.message
            ));
        }
        s
    }
}

/// An outer `.dc` level's point (`step` module docs): the top-level independent V or I source
/// `name` gets the DC value `v` (its AC part stays; a waveform is replaced, as the core's
/// sweep of the innermost level does). Declined when there is no such source (reported once).
fn set_source_dc(c: &mut fs_ir::Circuit, diags: &mut diag::Diags, name: &str, v: f64, first: bool) {
    use fs_ir::InstKind;
    let inst = c.instances.iter_mut().find(|x| {
        matches!(x.kind, InstKind::Vsource | InstKind::Isource)
            && !x.flags.synthetic
            && x.name.eq_ignore_ascii_case(name)
    });
    match inst.and_then(|x| x.source.as_mut()) {
        Some(src) => {
            src.dc = Some(v);
            src.wave = None;
        }
        None if first => diags.push(
            Severity::Unsupported,
            "lt:dc:source",
            None,
            format!(".dc sweeps {name}: not an independent V or I source"),
        ),
        None => {}
    }
}

/// What [`schematic`] made of a sheet.
pub struct Schematic {
    /// The netlist; `None` if the sheet cannot be read, for the reasons in `messages`.
    pub netlist: Option<String>,
    /// Their lines are lines of the sheet.
    pub messages: Vec<Diagnostic>,
}

/// The netlist of the schematic at `path` ([`asc`]). `None`: the file is not a schematic.
pub fn schematic(path: &Path, opts: &FrontOptions) -> std::io::Result<Option<Schematic>> {
    let mut diags = diag::Diags::default();
    let raw = match &opts.vfs {
        Some(v) => v.read(path)?,
        None => std::fs::read(path)?,
    };
    let (text, _) = source::decode(&raw);
    if source::is_lt_binary(&raw) || !asc::is_sheet(&text) {
        return Ok(None);
    }
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let net = library::Loader::new(opts, &mut diags, &dir).schematic(path, &text);
    let failed = diags.worst() >= Some(Severity::Unsupported);
    Ok(Some(Schematic {
        netlist: (!failed).then_some(net),
        messages: diags.list,
    }))
}

/// Every answer the loader got from the file system for a deck ([`vfs`]; fs-cli `bundle`).
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    /// (path as opened, canonical path), in load order; repeats included.
    pub opened: Vec<(PathBuf, PathBuf)>,
    /// (include target as written, canonical path of the including file, result as opened).
    pub resolved: Vec<(String, PathBuf, Option<PathBuf>)>,
    /// A card writes a file of a name of its own (`.savebias`, `.wave`).
    pub writes: bool,
}

/// The file-system answers of loading `path` ([`Inputs`]): the include structure only, nothing
/// is parsed beyond it. The loader asks the same questions in [`load`].
pub fn input_files(path: &Path, opts: &FrontOptions) -> std::io::Result<Inputs> {
    let mut diags = diag::Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = library::Loader::new(opts, &mut diags, &dir);
    loader.load_deck(path)?;
    loader.swap();
    let lib = loader.lib;
    if let Some(h) = lib.hdl.first() {
        // the Verilog-A source (and its `include files) is read by fs-va outside the loader's
        // file table, so a worker could not replay it: the deck runs where its files are
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!(
                "{}: .hdl Verilog-A sources are not shipped to --hosts workers yet",
                h.path
            ),
        ));
    }
    Ok(Inputs {
        writes: (lib.directives.iter()).any(|d| matches!(&*d.word, "savebias" | "wave")),
        opened: lib.opened,
        resolved: lib.resolved,
    })
}

/// Every file [`load`] reads for the deck at `path` (itself, includes, libraries, S-parameter
/// and line tables, `.hdl` sources with their `` `include `` files) as (path as opened,
/// canonical path), from the structure pass only (known before a run touches an output).
pub fn files_read(path: &Path, opts: &FrontOptions) -> std::io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut diags = diag::Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = library::Loader::new(opts, &mut diags, &dir);
    loader.load_deck(path)?;
    loader.swap();
    let mut v = loader.lib.opened;
    v.sort();
    v.dedup();
    Ok(v)
}

/// Load, parse and elaborate a deck.
pub fn load(path: &Path, opts: &FrontOptions) -> std::io::Result<Deck> {
    let mut s = Source::open(path, opts)?;
    let mut diags = s.base.clone();
    let circuits = (0..s.points.len())
        .map(|i| std::sync::Arc::new(s.elaborate(i, &mut diags)))
        .collect();
    let deck = s.deck(circuits, diags);
    if opts.one_shot {
        // the process exits after this deck: leave the library text and parse cache to the OS
        // instead of freeing them piece by piece ([`FrontOptions::one_shot`])
        std::mem::forget(s);
    }
    Ok(deck)
}

/// A subcircuit: its name, its pins, and the parameters that an `X` line can set.
#[derive(Clone, Debug)]
pub struct Block {
    pub name: String,
    pub pins: Vec<String>,
    pub params: Vec<String>,
}

/// A deck that is read and parsed once; its circuits are elaborated on demand, per `.step` point
/// ([`Source::circuit`]) or per run with changed values ([`Source::run`]).
pub struct Source {
    lib: std::sync::Arc<library::Lib>,
    crser: Option<bool>,
    cache: elab::ParseCache,
    /// The messages of reading the files.
    loaded: diag::Diags,
    /// ... and of the step plan on top: what every circuit's own messages come after.
    base: diag::Diags,
    specs: Vec<step::StepSpec>,
    temp: f64,
    points: Vec<fs_ir::StepPoint>,
    /// `mc()`, `flat()`, `gauss()` in the deck: the generator's state before each point known so
    /// far (their draws continue from one point to the next). `None`: no random function.
    draws: Option<Vec<fs_spec::random::LtRandom>>,
    /// The generator before the first evaluation.
    seed: fs_spec::random::LtRandom,
}

impl Source {
    pub fn open(path: &Path, opts: &FrontOptions) -> std::io::Result<Source> {
        let mut loaded = diag::Diags::default();
        let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        let lib = {
            let mut loader = library::Loader::new(opts, &mut loaded, &dir);
            loader.load_deck(path)?;
            loader.swap();
            loader.lib
        };
        let mut cache = elab::ParseCache::default();
        if lib.scopes.first().map(|s| s.dialect) == Some(library::Dialect::Ngspice) {
            cache.syn = ast::Syntax::Ng;
        }
        let seed = cache.rng.clone();
        let mut base = loaded.clone();
        let (specs, temp, points) = plan_points(&lib, &mut base, &mut cache, None);
        let draws = library::has_random(&lib).then(|| vec![cache.rng.clone()]);
        Ok(Source {
            lib: std::sync::Arc::new(lib),
            crser: opts.crser,
            cache,
            loaded,
            base,
            specs,
            temp,
            points,
            draws,
            seed,
        })
    }

    /// A second reader of the same deck, for another thread: the text is shared, what is parsed
    /// from here on is not.
    pub fn fork(&self) -> Source {
        let mut cache = elab::ParseCache::default();
        cache.syn = self.cache.syn;
        cache.rng = self.cache.rng.clone();
        Source {
            lib: std::sync::Arc::clone(&self.lib),
            crser: self.crser,
            cache,
            loaded: self.loaded.clone(),
            base: self.base.clone(),
            specs: self.specs.clone(),
            temp: self.temp,
            points: self.points.clone(),
            draws: self.draws.clone(),
            seed: self.seed.clone(),
        }
    }

    /// This deck with `card` where its own analysis cards are; no file is read again. `Err`: why
    /// that is no card for it.
    pub fn with_analysis(&self, card: &str) -> Result<Source, String> {
        const WORDS: [&str; 8] = ["op", "dc", "ac", "tran", "noise", "tf", "hb", "sp"];
        let is = |w: &str| WORDS.contains(&w);
        let text = card.trim();
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        let word = word.to_ascii_lowercase();
        let word = (word.strip_prefix('.')).filter(|w| is(w) && !text.contains(['\n', '\r']));
        let word = word.ok_or_else(|| format!("{card:?} is not one analysis card"))?;
        // (the loader reads the file that the word names)
        if rest
            .to_ascii_lowercase()
            .replace(' ', "")
            .contains("start=")
        {
            return Err(format!(
                "{text}: start= works in the text of the circuit only"
            ));
        }
        let mut lib = library::Lib::clone(&self.lib);
        let at = lib.directives.iter().position(|d| is(&d.word));
        let at = at.ok_or("the circuit has no analysis card")?;
        lib.directives[at] = library::Directive {
            word: word.into(),
            rest: rest.trim().into(),
            text: text.into(),
            ..lib.directives[at].clone()
        };
        let mut i = 0..;
        (lib.directives).retain(|d| i.next() == Some(at) || !is(&d.word));
        let mut s = self.fork();
        s.cache.rng = self.seed.clone();
        s.base = self.loaded.clone();
        (s.specs, s.temp, s.points) = plan_points(&lib, &mut s.base, &mut s.cache, None);
        s.draws = library::has_random(&lib).then(|| vec![s.cache.rng.clone()]);
        s.lib = std::sync::Arc::new(lib);
        Ok(s)
    }

    /// The `.step` points (one without `.step`).
    pub fn points(&self) -> &[fs_ir::StepPoint] {
        &self.points
    }

    /// The deck draws random values (`mc()`, `flat()`, `gauss()`).
    pub fn is_random(&self) -> bool {
        self.draws.is_some()
    }

    /// The messages of reading the deck, before any circuit.
    pub fn diagnostics(&self) -> &diag::Diags {
        &self.base
    }

    /// The circuit of `.step` point `i` and the messages of its elaboration; points may be asked
    /// for in any order and more than once.
    pub fn circuit(&mut self, i: usize) -> (Circuit, diag::Diags) {
        let mut diags = diag::Diags::default();
        let c = self.circuit_with(i, &mut diags);
        (c, diags)
    }

    /// [`Source::circuit`], its messages added to `diags`.
    pub fn circuit_with(&mut self, i: usize, diags: &mut diag::Diags) -> Circuit {
        if self.draws.is_some() {
            // the draws of point i follow those of all points before it
            loop {
                let known = self.draws.as_ref().map_or(0, Vec::len);
                let k = (known - 1).min(i);
                if let Some(d) = &self.draws {
                    self.cache.rng = d[k].clone();
                }
                if k == i {
                    break;
                }
                self.elaborate(k, &mut diag::Diags::default());
                if let Some(d) = &mut self.draws {
                    d.push(self.cache.rng.clone());
                }
            }
        }
        let c = self.elaborate(i, diags);
        if let Some(d) = self.draws.as_mut().filter(|d| d.len() == i + 1) {
            d.push(self.cache.rng.clone());
        }
        c
    }

    fn elaborate(&mut self, i: usize, diags: &mut diag::Diags) -> Circuit {
        point_circuit(
            &self.lib,
            &mut self.cache,
            diags,
            &self.specs,
            &self.points[i],
            self.temp,
            self.crser,
            &mut elab::Vary::None,
        )
    }

    /// The deck without its `.step` cards: the settling run of `.tran ... then=`.
    pub fn unstepped(&mut self) -> (Circuit, diag::Diags) {
        let mut diags = diag::Diags::default();
        self.cache.rng = self.seed.clone();
        let c = point_circuit(
            &self.lib,
            &mut self.cache,
            &mut diags,
            &[],
            &fs_ir::StepPoint::default(),
            self.temp,
            self.crser,
            &mut elab::Vary::None,
        );
        (c, diags)
    }

    /// The [`Deck`] of `circuits` with the messages `diags`.
    pub fn deck(&self, circuits: Vec<std::sync::Arc<Circuit>>, diags: diag::Diags) -> Deck {
        Deck {
            circuits,
            diagnostics: diags.list,
            features: diags.features,
            files: (self.lib.files.iter().enumerate())
                .filter(|&(i, _)| Some(i as u32) != self.lib.ps_stdlib_file)
                .map(|(_, f)| f.path.clone())
                .collect(),
        }
    }

    /// The subcircuits outside of others, in the order of the files.
    pub fn blocks(&self) -> Vec<Block> {
        let mut ids: Vec<usize> = (self.lib.scopes.first().into_iter())
            .flat_map(|s| s.subckts.values().copied())
            .collect();
        ids.sort_unstable();
        (ids.iter().map(|&i| &self.lib.scopes[i]))
            .map(|s| {
                let line = s.defaults.iter().map(|d| d.0.to_lowercase());
                let mut params: Vec<String> = line.chain(s.params.keys().cloned()).collect();
                params.sort_unstable();
                params.dedup();
                Block {
                    name: s.name.clone(),
                    pins: s.ports.clone(),
                    params,
                }
            })
            .collect()
    }

    /// Every value of the deck that has a name, from its first point.
    pub fn catalog(&mut self) -> vary::Catalog {
        self.cache.rng = self.seed.clone();
        let mut rec = elab::Vary::Record(vary::Catalog::default());
        let c = point_circuit(
            &self.lib,
            &mut self.cache,
            &mut diag::Diags::default(),
            &self.specs,
            &self.points[0],
            self.temp,
            self.crser,
            &mut rec,
        );
        let mut cat = match rec {
            elab::Vary::Record(cat) => cat,
            _ => vary::Catalog::default(),
        };
        cat.temp = c.temp;
        cat.places = (self.lib.places.iter())
            .map(|p| (p.name.clone(), p.own))
            .collect();
        cat.swept = (self.specs.iter())
            .map(|s| match (s.temperature, s.source) {
                (true, _) => vary::Slot::Temp,
                (_, true) => vary::Slot::Main(s.name.to_lowercase()),
                _ => vary::Slot::Param(s.name.clone()),
            })
            .collect();
        for a in &c.analyses {
            if let fs_ir::Analysis::Dc { sweeps } = a {
                cat.swept
                    .extend(sweeps.iter().map(|s| match s.source.as_str() {
                        "temp" => vary::Slot::Temp,
                        n => vary::Slot::Main(n.to_lowercase()),
                    }));
            }
        }
        cat
    }

    /// The deck with the values of a run: what [`load`] returns for the deck with the numbers
    /// typed in, and those numbers. `point`: only this `.step` point. Runs do not depend on each
    /// other.
    pub fn run(
        &mut self,
        set: &vary::Resolved,
        point: Option<usize>,
    ) -> (Deck, Vec<vary::Applied>) {
        self.run_asking(set, point, || ())
    }

    /// [`Source::run`]; `ask` is called before each `.step` point and may unwind.
    pub fn run_asking(
        &mut self,
        set: &vary::Resolved,
        point: Option<usize>,
        ask: impl Fn(),
    ) -> (Deck, Vec<vary::Applied>) {
        self.cache.rng = self.seed.clone();
        let mut diags = self.loaded.clone();
        let (specs, temp, points) = plan_points(&self.lib, &mut diags, &mut self.cache, Some(set));
        let mut applied: Vec<Option<f64>> = Vec::new();
        let mut temp = temp;
        let mut temp_done = None;
        if let Some(i) = set.find(&vary::Slot::Temp) {
            // read back as the number on a .temp card
            match vary::new_text(&set.slots()[i].1, temp) {
                Ok(t) => {
                    temp = num::signed_value(&t).unwrap_or(temp);
                    temp_done = Some((i, t.parse().unwrap_or(temp)));
                }
                Err(m) => {
                    diags.push(Severity::Error, "fs:vary:value", None, format!("temp: {m}"));
                }
            }
        }
        let mut circuits = Vec::with_capacity(points.len());
        let picked: Vec<&fs_ir::StepPoint> = match point {
            Some(i) => points.get(i).into_iter().collect(),
            None => points.iter().collect(),
        };
        if picked.is_empty() {
            let (i, n) = (point.unwrap_or(0), points.len());
            let m = format!("there is no .step point {i} (the deck has {n}, counted from 0)");
            diags.push(Severity::Error, "fs:vary:point", None, m);
        }
        for p in picked {
            ask();
            let mut v = elab::Vary::Apply {
                set,
                done: Vec::new(),
            };
            circuits.push(std::sync::Arc::new(point_circuit(
                &self.lib,
                &mut self.cache,
                &mut diags,
                &specs,
                p,
                temp,
                self.crser,
                &mut v,
            )));
            if let elab::Vary::Apply { done, .. } = v
                && applied.is_empty()
            {
                applied = done;
            }
        }
        if let Some((i, t)) = temp_done
            && let Some(a) = applied.get_mut(i)
        {
            *a = Some(t);
        }
        let applied = (set.slots().iter().zip(applied))
            .filter_map(|((slot, _), v)| {
                v.map(|value| vary::Applied {
                    slot: slot.clone(),
                    value,
                })
            })
            .collect();
        (self.deck(circuits, diags), applied)
    }
}

/// The step plan of a deck and its points.
fn plan_points(
    lib: &library::Lib,
    diags: &mut diag::Diags,
    cache: &mut elab::ParseCache,
    set: Option<&vary::Resolved>,
) -> (Vec<step::StepSpec>, f64, Vec<fs_ir::StepPoint>) {
    let (specs, temp) = step::plan(lib, diags, cache, set);
    for (key, loc, msg) in library::random_unsupported(lib) {
        diags.push(Severity::Unsupported, key, Some(loc), msg);
    }
    let points = match step::points(&specs) {
        Ok(p) => p,
        Err(e) => {
            diags.push(e.sev, e.key, None, e.msg);
            vec![fs_ir::StepPoint::default()]
        }
    };
    (specs, temp, points)
}

/// The checked circuit of one `.step` point.
#[allow(clippy::too_many_arguments)]
fn point_circuit(
    lib: &library::Lib,
    cache: &mut elab::ParseCache,
    diags: &mut diag::Diags,
    specs: &[step::StepSpec],
    p: &fs_ir::StepPoint,
    temp: f64,
    crser: Option<bool>,
    vary: &mut elab::Vary<'_>,
) -> Circuit {
    let (t, params) = step::point_env(specs, p, temp);
    let mut c = elab::elaborate(lib, diags, cache, p, t, &params, crser, vary);
    for (name, v) in step::point_sources(specs, p) {
        set_source_dc(&mut c, diags, &name, v, p.index == 0);
    }
    match step::nested_dc_drop(specs, p, &c) {
        Ok(drop) => c.dc_drop_first = drop,
        // once, at the first point
        Err(msg) if p.index == 0 => diags.push(
            Severity::Unsupported,
            "lt:dc:nested-plotwinsize-step",
            None,
            msg,
        ),
        Err(_) => {}
    }
    files::choose(&mut c, specs, p, diags);
    if let Err(e) = c.validate() {
        diags.push(
            Severity::Error,
            "internal:ir-invalid",
            None,
            format!("IR validation failed: {e}"),
        );
    }
    c
}
