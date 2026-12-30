//! Run times of the decks of earlier `--hosts` batches: they order the queue of the next one
//! ([`crate::dist`]) when the caller gives no `estimates`.
//!
//! One file `runtimes` in the folder of the model cache, on and off with it
//! ([`crate::model_cache`]). It holds no names and no text: per deck a hash of the contents of
//! its files, a hash of its path (for a deck that was edited since) and the seconds it took on a
//! host of probe speed 1; the newest [`MOST`] decks. It never fails a run: a missing, damaged or
//! foreign file counts as empty, and of two batches that end at the same time one may lose its
//! times.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::bundle::{self, Bundle};
use crate::model_cache;

const NAME: &str = "runtimes";
const MAGIC: &[u8; 8] = b"fsrunt01";
/// Entries kept, and the bytes of one.
const MOST: usize = 4096;
const ENTRY: usize = 20;

/// A deck: a hash of its contents and one of its path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Key {
    contents: u64,
    path: u64,
}

impl Key {
    pub fn of(b: &Bundle) -> Key {
        let head = |h: [u8; 32]| u64::from_le_bytes(std::array::from_fn(|i| h[i]));
        let deck = b.files.iter().find(|f| f.opened == b.deck);
        let mut path = crate::wire::Sha256::default();
        path.update(deck.map_or(&b.deck, |f| &f.canonical).as_bytes());
        Key {
            contents: head(bundle::content_hash(b)),
            path: head(path.finish()),
        }
    }
}

/// The times of the earlier batches and those of this one.
pub struct RunTimes {
    /// `None`: off.
    dir: Option<PathBuf>,
    new: Vec<(Key, f32)>,
}

impl RunTimes {
    /// `args`: the options of the batch (`--model-cache`).
    pub fn new(args: &[String]) -> RunTimes {
        RunTimes {
            dir: model_cache::dir(args),
            new: Vec::new(),
        }
    }

    /// The seconds of each deck at probe speed 1, where known: by its contents, else by its path.
    pub fn of(&self, decks: &[Option<Key>]) -> Vec<Option<f64>> {
        let old = self.dir.as_deref().map(read).unwrap_or_default();
        let (mut contents, mut path) = (HashMap::new(), HashMap::new());
        for (k, secs) in old {
            contents.entry(k.contents).or_insert(f64::from(secs));
            path.entry(k.path).or_insert(f64::from(secs));
        }
        let find = |k: &Key| contents.get(&k.contents).or_else(|| path.get(&k.path));
        decks
            .iter()
            .map(|k| k.as_ref().and_then(find).copied())
            .collect()
    }

    /// A deck took `secs` at probe speed 1.
    pub fn add(&mut self, deck: Key, secs: f64) {
        let secs = secs as f32;
        if usable(secs) {
            self.new.push((deck, secs));
        }
    }

    /// Writes the times of this batch in front of those now in the file.
    pub fn save(&self) {
        let Some(dir) = self.dir.as_deref().filter(|_| !self.new.is_empty()) else {
            return;
        };
        let (mut contents, mut path) = (HashSet::new(), HashSet::new());
        let mut first = |k: &Key| contents.insert(k.contents) & path.insert(k.path);
        let mut bytes = MAGIC.to_vec();
        let all = self.new.iter().rev().copied().chain(read(dir));
        for (k, secs) in all.filter(|e| first(&e.0)).take(MOST) {
            bytes.extend(k.contents.to_le_bytes());
            bytes.extend(k.path.to_le_bytes());
            bytes.extend(secs.to_le_bytes());
        }
        let _ = model_cache::write_whole(dir, NAME, &bytes);
    }
}

fn usable(secs: f32) -> bool {
    secs > 0.0 && secs < 1e9
}

/// The entries, newest first; none when the file is not one of ours.
fn read(dir: &Path) -> Vec<(Key, f32)> {
    let p = dir.join(NAME);
    let most = (MAGIC.len() + MOST * ENTRY) as u64;
    if !std::fs::metadata(&p).is_ok_and(|m| m.is_file() && m.len() <= most) {
        return Vec::new();
    }
    let bytes = std::fs::read(&p).unwrap_or_default();
    let Some(rest) = bytes.strip_prefix(MAGIC) else {
        return Vec::new();
    };
    let word = |e: &[u8], at: usize| u64::from_le_bytes(std::array::from_fn(|i| e[at + i]));
    let entries = rest.chunks_exact(ENTRY);
    if !entries.remainder().is_empty() {
        return Vec::new();
    }
    entries
        .map(|e| {
            let key = Key {
                contents: word(e, 0),
                path: word(e, 8),
            };
            (key, f32::from_le_bytes(std::array::from_fn(|i| e[16 + i])))
        })
        .filter(|e| usable(e.1))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_spec::tempdir::TempDir;

    fn key(contents: u64, path: u64) -> Key {
        Key { contents, path }
    }

    fn at(dir: &Path) -> RunTimes {
        RunTimes {
            dir: Some(dir.to_path_buf()),
            new: Vec::new(),
        }
    }

    #[test]
    fn times_are_found_by_contents_then_by_path() {
        let t = TempDir::new("runtimes");
        let dir = t.path().join("models");
        let ask = |k: Key| at(&dir).of(&[Some(k), None])[0];
        assert_eq!(ask(key(1, 10)), None);
        let mut r = at(&dir);
        r.add(key(1, 10), 2.0);
        r.add(key(2, 20), 3.0);
        for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
            r.add(key(3, 30), bad);
        }
        r.save();
        // a moved deck, an edited one, both at once, another one
        assert_eq!(ask(key(1, 99)), Some(2.0));
        assert_eq!(ask(key(9, 20)), Some(3.0));
        assert_eq!(ask(key(1, 20)), Some(2.0));
        assert_eq!(ask(key(3, 30)), None);
        // the next batch replaces its decks and keeps the others
        let mut r = at(&dir);
        r.add(key(5, 10), 7.0);
        r.save();
        assert_eq!(ask(key(5, 0)), Some(7.0));
        assert_eq!(ask(key(1, 0)), None);
        assert_eq!(ask(key(2, 0)), Some(3.0));
        // off: nothing is read or written
        let mut off = RunTimes {
            dir: None,
            new: Vec::new(),
        };
        off.add(key(1, 1), 1.0);
        off.save();
        assert_eq!(off.of(&[Some(key(5, 10))]), [None]);
    }

    #[test]
    fn the_file_is_bounded_and_a_foreign_one_is_ignored() {
        let t = TempDir::new("runtimes");
        let (dir, file) = (t.path(), t.path().join(NAME));
        let mut r = at(dir);
        for i in 0..5000 {
            r.add(key(i, i), 1.0);
        }
        r.save();
        let good = std::fs::read(&file).unwrap();
        assert_eq!(good.len(), 8 + 4096 * 20);
        let known = |i| at(dir).of(&[Some(key(i, i))])[0].is_some();
        assert!(known(4999) && !known(0));
        // cut off, another version, too long, no file at all: empty, and the next batch writes it
        let (cut, mut other, mut long) = (&good[..good.len() - 7], good.clone(), good.clone());
        other[7] = b'2';
        long.extend([0; 20]);
        for bad in [cut, &other, &long, b"", b"text"] {
            std::fs::write(&file, bad).unwrap();
            assert!(!known(4999));
        }
        at(dir).save();
        assert!(!known(4999));
        r.save();
        assert_eq!(std::fs::read(&file).unwrap(), good);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
        r.save();
        assert!(!known(4999));
        assert_eq!(
            std::fs::read_dir(dir).unwrap().count(),
            1,
            "no temporary file stays"
        );
    }
}
