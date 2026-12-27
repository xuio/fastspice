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

pub mod ast;
pub mod diag;
pub mod elab;
pub mod laplace;
pub mod lex;
pub mod library;
pub mod num;
pub mod options;
pub mod pool;
pub mod source;
pub mod step;
pub mod sx;
pub mod vfs;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use fs_ir::{Circuit, SrcLoc};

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
}

impl FrontOptions {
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

/// Every answer the loader got from the file system for a deck ([`vfs`]; fs-cli `bundle`).
#[derive(Debug, Clone, Default)]
pub struct Inputs {
    /// (path as opened, canonical path), in load order; repeats included.
    pub opened: Vec<(PathBuf, PathBuf)>,
    /// (include target as written, canonical path of the including file, result as opened).
    pub resolved: Vec<(String, PathBuf, Option<PathBuf>)>,
}

/// The file-system answers of loading `path` ([`Inputs`]): the include structure only, nothing
/// is parsed beyond it. The loader asks the same questions in [`load`].
pub fn input_files(path: &Path, opts: &FrontOptions) -> std::io::Result<Inputs> {
    let mut diags = diag::Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let mut loader = library::Loader::new(opts, &mut diags, &dir);
    loader.load_deck(path)?;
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
        opened: lib.opened,
        resolved: lib.resolved,
    })
}

/// Load, parse and elaborate a deck.
pub fn load(path: &Path, opts: &FrontOptions) -> std::io::Result<Deck> {
    let mut diags = diag::Diags::default();
    let dir = path.parent().unwrap_or(Path::new(".")).to_path_buf();
    let lib = {
        let mut loader = library::Loader::new(opts, &mut diags, &dir);
        loader.load_deck(path)?;
        loader.lib
    };
    let mut cache = elab::ParseCache::default();
    if lib.scopes.first().map(|s| s.dialect) == Some(library::Dialect::Ngspice) {
        cache.syn = ast::Syntax::Ng;
    }
    let (specs, temp) = step::plan(&lib, &mut diags, &mut cache);
    for (key, loc, msg) in library::random_unsupported(&lib) {
        diags.push(Severity::Unsupported, key, Some(loc), msg);
    }
    let points = match step::points(&specs) {
        Ok(p) => p,
        Err(e) => {
            diags.push(e.sev, e.key, None, e.msg);
            vec![fs_ir::StepPoint::default()]
        }
    };
    let mut circuits = Vec::with_capacity(points.len());
    for p in &points {
        let (t, params) = step::point_env(&specs, p, temp);
        let mut c = elab::elaborate(&lib, &mut diags, &mut cache, p, t, &params, opts.crser);
        if p.index == 0 && points.len() > 1 && !c.fras.is_empty() {
            // tier F1
            diags.push(
                Severity::Unsupported,
                "lt:fra:step",
                None,
                ".step together with .fra is not supported yet".to_string(),
            );
        }
        for (name, v) in step::point_sources(&specs, p) {
            set_source_dc(&mut c, &mut diags, &name, v, p.index == 0);
        }
        match step::nested_dc_drop(&specs, p, &c) {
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
        if let Err(e) = c.validate() {
            diags.push(
                Severity::Error,
                "internal:ir-invalid",
                None,
                format!("IR validation failed: {e}"),
            );
        }
        circuits.push(std::sync::Arc::new(c));
    }
    let deck = Deck {
        circuits,
        diagnostics: diags.list,
        features: diags.features,
        files: lib
            .files
            .iter()
            .enumerate()
            .filter(|&(i, _)| Some(i as u32) != lib.ps_stdlib_file)
            .map(|(_, f)| f.path.clone())
            .collect(),
    };
    if opts.one_shot {
        // the process exits after this deck: leave the library text and parse cache to the OS
        // instead of freeing them piece by piece ([`FrontOptions::one_shot`])
        std::mem::forget(lib);
        std::mem::forget(cache);
    }
    Ok(deck)
}
