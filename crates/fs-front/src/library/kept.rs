//! A model library that is read once ([`Library`]): the state of the loader after it is
//! kept, and a circuit goes on from a copy of it.

use super::*;

/// Items by number, some of them shared with the [`Library`] that they come from.
#[derive(Clone, Debug)]
pub struct Table<T> {
    own: Vec<T>,
    /// The shared items stand behind so many own ones.
    at: usize,
    shared: Arc<Vec<T>>,
}

impl<T> Default for Table<T> {
    fn default() -> Self {
        let (own, shared) = (Vec::new(), Arc::default());
        Table { own, at: 0, shared }
    }
}

impl<T> Table<T> {
    pub fn iter(&self) -> impl Iterator<Item = &T> {
        let (before, behind) = self.own.split_at(self.at);
        before.iter().chain(&*self.shared).chain(behind)
    }

    pub fn first(&self) -> Option<&T> {
        self.iter().next()
    }

    pub(super) fn len(&self) -> usize {
        self.own.len() + self.shared.len()
    }

    pub(super) fn push(&mut self, item: T) {
        self.own.push(item);
    }

    /// Shares the items from number `at` on with every copy; they do not change any more.
    fn share(&mut self, at: usize) {
        (self.at, self.shared) = (at, self.own.split_off(at).into());
    }
}

impl<T> std::ops::Index<usize> for Table<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        match i.checked_sub(self.at) {
            None => &self.own[i],
            Some(k) => (self.shared.get(k)).unwrap_or_else(|| &self.own[i - self.shared.len()]),
        }
    }
}

impl<T> std::ops::IndexMut<usize> for Table<T> {
    fn index_mut(&mut self, i: usize) -> &mut T {
        let n = if i < self.at { 0 } else { self.shared.len() };
        assert!(i < self.at || i >= self.at + n, "a shared item changes");
        &mut self.own[i - n]
    }
}

/// Model libraries that were read once, for any number of circuits and threads
/// ([`FrontOptions::library`]). Cheap to clone; it never changes: a later change of a file is not
/// seen.
///
/// The circuit is the one whose first card, right after the title, is `.include <path>`. Its own
/// text has no such card; one that includes the file again gets its definitions twice.
///
/// The files are read again for a circuit where they could mean something else: in an ngspice
/// circuit or a schematic, and if the library includes a file that is not found from its own
/// folder.
#[derive(Clone)]
pub struct Library(Arc<Kept>);

struct Kept {
    /// Canonical path, and the section of a `.lib` card.
    files: Vec<(PathBuf, Option<String>)>,
    /// The cards, with the paths as given.
    cards: String,
    /// File 0 and the global scope's dialect stand for those of the circuit.
    lib: Lib,
    cache: HashMap<PathBuf, Loaded>,
    sx_files: Vec<u32>,
    diags: Diags,
    /// Nothing in it depends on the circuit.
    alone: bool,
}

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("Library").field(&self.0.files).finish()
    }
}

impl Library {
    /// The library at `path`, as `.include <path>`.
    pub fn read(path: impl AsRef<Path>) -> std::io::Result<Library> {
        Library::load(vec![(path.as_ref().into(), None)])
    }

    /// Several libraries, one after the other.
    pub fn read_all<P: AsRef<Path>>(paths: &[P]) -> std::io::Result<Library> {
        Library::load(paths.iter().map(|p| (p.as_ref().into(), None)).collect())
    }

    /// One section of the library at `path`, as `.lib '<path>' <section>`.
    pub fn read_section(path: impl AsRef<Path>, section: &str) -> std::io::Result<Library> {
        Library::load(vec![(path.as_ref().into(), Some(section.into()))])
    }

    fn load(mut files: Vec<(PathBuf, Option<String>)>) -> std::io::Result<Library> {
        let card = |(f, section): &(PathBuf, Option<String>)| match section {
            Some(s) => format!(".lib '{}' {s}\n", f.display()),
            None => format!(".include {}\n", f.display()),
        };
        let cards = files.iter().map(card).collect();
        for (f, _) in &mut files {
            let e = match std::fs::File::open(&*f).and_then(|h| h.metadata()) {
                Ok(m) if m.is_file() => {
                    *f = canonical(f);
                    continue;
                }
                Ok(_) => std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a file"),
                Err(e) => e,
            };
            let m = format!("{}: {e}", f.display());
            return Err(std::io::Error::new(e.kind(), m));
        }
        let (opts, mut diags) = (FrontOptions::default(), Diags::default());
        let mut l = Loader::new(&opts, &mut diags, Path::new(""));
        let (path, dialect) = (PathBuf::new(), Dialect::LtSpice);
        l.lib.files.push(FileInfo { path, dialect });
        let loc = SrcLoc { file: 0, line: 1 };
        (l.lib.scopes).push(Scope::new("", None, loc, dialect));
        l.include_first(&files);
        let (mut lib, cache) = (std::mem::take(&mut l.lib), std::mem::take(&mut l.cache));
        let sx_files = std::mem::take(&mut l.sx_files);
        // a file that the first place of the search does not have may come from the folder of the
        // circuit, and the message about an encrypted file names the circuit
        let alone = lib.encrypted_files.is_empty()
            && (lib.resolved.iter()).all(|(target, from, to)| {
                to.is_some() && resolve_ci(from.parent().unwrap_or(Path::new(".")), target) == *to
            });
        lib.scopes[0].signature.clear(); // the global scope has no duplicate
        if !has_random(&lib) {
            lib.not_random = (lib.scopes.len(), lib.models.len());
        }
        lib.scopes.share(1);
        lib.models.share(0);
        Ok(Library(Arc::new(Kept {
            files,
            cards,
            lib,
            cache,
            sx_files,
            diags,
            alone,
        })))
    }
}

impl Library {
    /// The errors that every circuit with it has, each with its file (empty: about the library as
    /// a whole). None if the files are read again for the circuit, which may find what is missing.
    pub fn errors(&self) -> Vec<(&Path, &crate::Diagnostic)> {
        let k = &*self.0;
        let named = k.files.iter().filter_map(|f| f.1.as_ref());
        let named: Vec<_> = named
            .map(|s| format!(".lib section {s} not found"))
            .collect();
        let bad = |d: &crate::Diagnostic| {
            d.severity >= Severity::Unsupported
                || d.key == "lt:lib:section-missing"
                    && named.iter().any(|m| d.message.starts_with(m))
        };
        let file = |d: &crate::Diagnostic| {
            let f = d.loc.and_then(|l| k.lib.files.get(l.file as usize));
            f.map_or(Path::new(""), |f| &f.path)
        };
        let bad = k.diags.list.iter().filter(|d| k.alone && bad(d));
        bad.map(|d| (file(d), d)).collect()
    }

    /// The cards that stand for it: their paths count for the dialect of the circuit.
    pub(super) fn cards(&self) -> String {
        self.0.cards.clone()
    }
}

impl Loader<'_> {
    fn include_first(&mut self, files: &[(PathBuf, Option<String>)]) {
        let at = SrcLoc { file: 0, line: 1 };
        for (f, section) in files {
            let (f, in_lib) = (f.to_string_lossy(), section.is_some());
            let word = if in_lib { "lib" } else { "include" };
            self.include(&f, section.as_deref(), at, &mut vec![0], word, in_lib);
        }
    }

    /// Puts `library` before the first card of the deck, whose text is read and split.
    pub(super) fn start_from(&mut self, library: &Library) {
        let k = &library.0;
        let deck = self.lib.files[0].clone();
        for (_, section) in &k.files {
            let word = section.as_ref().map_or("include", |_| "lib");
            (self.diags).feature(format!("{}:dot:{word}", deck.dialect.prefix()));
        }
        if !k.alone
            || self.run_dialect.is_some()
            || self.diags.sheet.is_some()
            || k.cache.contains_key(&deck.path)
        {
            return self.include_first(&k.files);
        }
        let own = std::mem::replace(&mut self.lib, k.lib.clone());
        self.lib.title = own.title;
        self.lib.opened.splice(0..0, own.opened);
        for r in (self.lib.resolved.iter_mut()).filter(|r| r.1.as_os_str().is_empty()) {
            r.1.clone_from(&deck.path);
        }
        self.lib.scopes[0].dialect = deck.dialect;
        self.lib.files[0] = deck;
        (self.cache).extend(k.cache.iter().map(|(p, l)| (p.clone(), l.clone())));
        self.sx_files.clone_from(&k.sx_files);
        self.diags.absorb(k.diags.clone());
    }
}

#[cfg(test)]
mod tests;
