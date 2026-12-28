//! A recorded view of a deck's inputs (fs-cli multi-machine batch, "Multi-machine
//! batch").
//!
//! The coordinator loads the deck once with the real file system and records every answer the
//! loader got from it ([`crate::input_files`]): each path it opened, as opened, with its
//! canonical path and content, and each include resolution (target as written, including
//! file) with its result. A worker host replays these answers through
//! [`crate::FrontOptions::vfs`]: the loader asks the table instead of the disk, so every path
//! string the run computes, prints or hashes is the coordinator's (drive letters, separators
//! and case as there), on any worker OS, and no path is ever interpreted with the worker's
//! path rules. The loader is deterministic in its inputs, so the worker asks exactly the
//! recorded questions; a question the table cannot answer is a miss ([`Vfs::missed`]): the
//! worker reports a host failure and the deck runs elsewhere, never with a guessed answer.

use std::collections::HashMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

/// The content of a path in the table.
#[derive(Debug, Clone)]
pub enum Content {
    /// A file of this host.
    File(PathBuf),
    /// Held by the caller: a deck that is on no disk (`fastspice snp`).
    Bytes(std::sync::Arc<[u8]>),
}

/// One opened path: its canonical path on the coordinator and its content.
#[derive(Debug, Clone)]
pub struct VEntry {
    pub canonical: String,
    pub content: Content,
}

/// The replay table of one deck.
#[derive(Debug, Default)]
pub struct Vfs {
    files: HashMap<String, VEntry>,
    resolved: HashMap<(String, String), Option<String>>,
    miss: AtomicBool,
}

impl Vfs {
    /// `path` (as the loader opens it) reads `content` and canonicalises to `canonical`.
    pub fn add_file(&mut self, path: String, canonical: String, content: PathBuf) {
        let content = Content::File(content);
        self.files.insert(path, VEntry { canonical, content });
    }

    /// `path`, which is its own canonical path, reads `bytes`.
    pub fn add_bytes(&mut self, path: &str, bytes: std::sync::Arc<[u8]>) {
        let e = VEntry {
            canonical: path.to_string(),
            content: Content::Bytes(bytes),
        };
        self.files.insert(path.to_string(), e);
    }

    /// The include `target` written in the file whose canonical path is `from` resolves to
    /// `to` (`None`: not found).
    pub fn add_resolution(&mut self, target: String, from: String, to: Option<String>) {
        self.resolved.insert((target, from), to);
    }

    /// Some question was not in the table (the run is not the coordinator's).
    pub fn missed(&self) -> bool {
        self.miss.load(Ordering::Relaxed)
    }

    /// Records a question the table cannot answer (the run then reports a host failure instead
    /// of reading the worker's own file system).
    pub fn miss(&self, what: &str) -> io::Error {
        self.miss.store(true, Ordering::Relaxed);
        io::Error::new(
            io::ErrorKind::NotFound,
            format!("{what}: not in the batch bundle"),
        )
    }

    fn entry(&self, path: &Path) -> io::Result<&VEntry> {
        let key = path.to_str().unwrap_or_default();
        self.files
            .get(key)
            .ok_or_else(|| self.miss(&path.display().to_string()))
    }

    pub fn canonical(&self, path: &Path) -> io::Result<PathBuf> {
        Ok(PathBuf::from(&self.entry(path)?.canonical))
    }

    pub fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        match &self.entry(path)?.content {
            Content::File(p) => std::fs::read(p),
            Content::Bytes(b) => Ok(b.to_vec()),
        }
    }

    /// The files of the table in the directory of `path` whose names end in `.ext`, sorted. The
    /// paths are the coordinator's, so both separators count.
    pub fn beside(&self, path: &Path, ext: &str) -> Vec<PathBuf> {
        let dir = |s: &str| {
            s.rfind(['/', '\\'])
                .map_or(String::new(), |k| s[..=k].into())
        };
        let own = dir(path.to_str().unwrap_or_default());
        let ext = format!(".{ext}");
        let mut v: Vec<PathBuf> = (self.files.keys())
            .filter(|k| dir(k) == own && k.to_ascii_lowercase().ends_with(&ext))
            .map(PathBuf::from)
            .collect();
        v.sort();
        v
    }

    /// Whether `path` is in the table (the deck's existence check).
    pub fn has(&self, path: &Path) -> bool {
        path.to_str().is_some_and(|k| self.files.contains_key(k))
    }

    pub fn resolve(&self, target: &str, from: &Path) -> Option<PathBuf> {
        let key = (
            target.to_string(),
            from.to_str().unwrap_or_default().to_string(),
        );
        match self.resolved.get(&key) {
            Some(r) => r.as_ref().map(PathBuf::from),
            None => {
                self.miss(target);
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Coordinator paths are opaque strings: Windows forms replay on every host OS.
    #[test]
    fn windows_paths_replay_verbatim() {
        let mut v = Vfs::default();
        let c = std::env::temp_dir().join(format!("fs-vfs-{}", std::process::id()));
        std::fs::write(&c, b"* x\n").unwrap();
        v.add_file(r"C:\D\deck.cir".into(), r"C:\D\deck.cir".into(), c.clone());
        v.add_file(
            r"C:\D\MODELS\m.lib".into(),
            r"C:\D\models\m.lib".into(),
            c.clone(),
        );
        v.add_resolution(
            r"models\M.LIB".into(),
            r"C:\D\deck.cir".into(),
            Some(r"C:\D\MODELS\m.lib".into()),
        );
        v.add_resolution(r"\\srv\s\x.lib".into(), r"C:\D\deck.cir".into(), None);
        let deck = Path::new(r"C:\D\deck.cir");
        assert!(v.has(deck));
        assert_eq!(v.read(deck).unwrap(), b"* x\n");
        let inc = v.resolve(r"models\M.LIB", deck).unwrap();
        assert_eq!(inc, Path::new(r"C:\D\MODELS\m.lib"));
        assert_eq!(v.canonical(&inc).unwrap(), Path::new(r"C:\D\models\m.lib"));
        assert_eq!(v.resolve(r"\\srv\s\x.lib", deck), None);
        assert!(!v.missed());
        assert_eq!(v.resolve("other.lib", deck), None);
        assert!(v.missed());
        std::fs::remove_file(c).ok();
    }
}
