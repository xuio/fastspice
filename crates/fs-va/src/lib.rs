//! fastspice's own Verilog-A compiler.
//!
//! Pipeline: [`pp`] (preprocessor: `` `define``/`` `ifdef``/`` `include``, macros with
//! arguments, our own `disciplines.vams`/`constants.vams`) -> [`lex`] -> [`parse`] (AST of
//! the compact-model subset) -> `sema` -> SSA IR with forward-mode AD -> T0 interpreter.
//!
//! Every construct outside the supported subset produces a [`Decline`] with a `va:<feature>`
//! key and the file:line of the construct; nothing is dropped silently.

pub mod ast;
pub mod interp;
pub mod ir;
pub mod keep;
pub mod lex;
pub mod lower;
pub mod parse;
pub mod pp;

use std::fmt;

/// A source location: file index into a [`SourceMap`] and 1-based line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Loc {
    pub file: u32,
    pub line: u32,
}

/// The files read while compiling one top-level source (includes included).
#[derive(Clone, Debug, Default)]
pub struct SourceMap {
    /// Display name per file (the path as given, or `<builtin>/name` for our own headers).
    pub files: Vec<String>,
}

impl SourceMap {
    pub fn add(&mut self, name: &str) -> u32 {
        self.files.push(name.to_string());
        (self.files.len() - 1) as u32
    }
    pub fn name(&self, loc: Loc) -> &str {
        self.files
            .get(loc.file as usize)
            .map(String::as_str)
            .unwrap_or("?")
    }
    pub fn show(&self, loc: Loc) -> String {
        format!("{}:{}", self.name(loc), loc.line)
    }
}

/// A refusal to compile: feature key (`va:<feature>`), location and message.
#[derive(Clone, Debug, PartialEq)]
pub struct Decline {
    pub key: String,
    pub loc: Loc,
    pub msg: String,
}

impl Decline {
    pub fn new(key: impl Into<String>, loc: Loc, msg: impl Into<String>) -> Self {
        let key = key.into();
        debug_assert!(key.starts_with("va:"));
        Decline {
            key,
            loc,
            msg: msg.into(),
        }
    }
    /// `va:key at file:line: msg`.
    pub fn render(&self, sm: &SourceMap) -> String {
        format!("{} at {}: {}", self.key, sm.show(self.loc), self.msg)
    }
}

impl fmt::Display for Decline {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at file#{}:{}: {}",
            self.key, self.loc.file, self.loc.line, self.msg
        )
    }
}

pub type VaResult<T> = Result<T, Decline>;

/// Preprocess and parse one top-level file. `read` resolves file names (the caller decides
/// the search path and file access; tests pass an in-memory map).
pub fn parse_file(
    path: &str,
    read: &mut dyn FnMut(&str) -> Option<String>,
    sm: &mut SourceMap,
) -> VaResult<ast::SourceFile> {
    let out = pp::preprocess(path, read, sm, &pp::Options::default())?;
    let toks = lex::lex(&out)?;
    parse::parse(&toks)
}

/// Filesystem reader for [`parse_file`]: a name is tried as given, then relative to the
/// directory of the top-level file and the extra include directories.
pub fn fs_reader(top: &str, include_dirs: &[String]) -> impl FnMut(&str) -> Option<String> {
    let mut rd = fs_reader_at(top, include_dirs);
    move |name: &str| rd(name).map(|(_, s)| s)
}

/// [`fs_reader`] that also returns the path of the file it read.
pub fn fs_reader_at(
    top: &str,
    include_dirs: &[String],
) -> impl FnMut(&str) -> Option<(std::path::PathBuf, String)> {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(p) = std::path::Path::new(top).parent() {
        dirs.push(p.to_path_buf());
    }
    dirs.extend(include_dirs.iter().map(std::path::PathBuf::from));
    move |name: &str| {
        let p = std::path::PathBuf::from(name);
        let read = |p: std::path::PathBuf| std::fs::read_to_string(&p).ok().map(|s| (p, s));
        if p.is_absolute() || name == top {
            return read(p);
        }
        dirs.iter()
            .find_map(|d| read(d.join(&p)))
            .or_else(|| read(p))
    }
}
