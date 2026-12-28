//! The FRA raws a batch finds at its start.
//!
//! Every run removes the FRA raws `<stem>.fra_<dev>.raw` an earlier run of its deck left
//! and refuses to run when one of those names is the deck itself. The devices of the
//! earlier run are not known, so the names come from a listing of the output folder. One listing
//! per run made a batch of many decks in one folder quadratic; a batch lists each folder once
//! ([`FraListing::new`]) and hands every deck its own names.
//!
//! Only the names come from the listing: whether a file is an FRA raw, and whether it is the
//! deck, is tested on the file when the run starts. What the listing cannot know is a file that
//! appears after it. Such a file was not left by an earlier run, so it is not removed; a link to
//! the deck under the name of an FRA raw the run is about to write is refused once the deck is
//! loaded (`job::check_fra_targets`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::bundle::fra_dev;

/// An existing file with the name of an FRA raw: its extension (`fra_<dev>.raw`) and path.
pub type FraFile = (String, PathBuf);

/// The FRA raw names per output path (`<dir>/<stem>`) of a batch.
#[derive(Debug, Default)]
pub struct FraListing {
    by_out: HashMap<PathBuf, Vec<FraFile>>,
}

/// The directory (`.` when none is given) and the file stem of an output path.
fn split(out: &Path) -> Option<(&Path, String)> {
    let stem = out.file_stem()?.to_string_lossy().into_owned();
    Some(match out.parent() {
        Some(d) if !d.as_os_str().is_empty() => (d, stem),
        _ => (Path::new("."), stem),
    })
}

impl FraListing {
    /// Lists each folder of the output paths `outs` (one per deck: its `.log` or `.raw`) once.
    /// A name that fits two decks (`a.fra_x.fra_1.raw` of `a.net` and `a.fra_x.net`) belongs to
    /// the longer stem. A folder that cannot be read and two decks with one output stem are left
    /// out: their runs list the folder themselves.
    pub fn new<P: AsRef<Path>>(outs: impl IntoIterator<Item = P>) -> FraListing {
        // resolved folder -> stem -> the output paths as given (more than one: left out)
        let mut dirs: HashMap<PathBuf, HashMap<String, Vec<PathBuf>>> = HashMap::new();
        let mut resolved: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
        for out in outs {
            let out = out.as_ref();
            let Some((dir, stem)) = split(out) else {
                continue;
            };
            let real = match resolved.get(dir) {
                Some(r) => r.clone(),
                None => {
                    let r = dir.canonicalize().ok();
                    resolved.insert(dir.to_path_buf(), r.clone());
                    r
                }
            };
            if let Some(real) = real {
                let stems = dirs.entry(real).or_default();
                stems.entry(stem).or_default().push(out.to_path_buf());
            }
        }
        let mut by_out = HashMap::new();
        for (real, stems) in dirs {
            let Ok(names) = std::fs::read_dir(&real) else {
                continue;
            };
            let mut found: HashMap<&str, Vec<String>> = HashMap::new();
            for name in names.flatten().map(|e| e.file_name()) {
                if let Some((stem, ext)) = owner(name, |s| stems.get_key_value(s).map(|x| &**x.0)) {
                    found.entry(stem).or_default().push(ext);
                }
            }
            for (stem, outs) in &stems {
                let [out] = &outs[..] else { continue };
                let Some((dir, _)) = split(out) else { continue };
                let mut fra: Vec<FraFile> = found
                    .remove(stem.as_str())
                    .into_iter()
                    .flatten()
                    .map(|ext| (ext.clone(), dir.join(format!("{stem}.{ext}"))))
                    .filter(|(_, p)| p.is_file())
                    .collect();
                fra.sort();
                by_out.insert(out.with_extension(""), fra);
            }
        }
        FraListing { by_out }
    }

    /// The names found for the deck writing `out`; `None`: not listed (the caller lists).
    pub fn get(&self, out: &Path) -> Option<&[FraFile]> {
        self.by_out.get(&out.with_extension("")).map(Vec::as_slice)
    }

    /// The names found for the deck writing `out` as the value of [`FRA_OLD_FLAG`]; `None` when
    /// they are not listed or do not fit an argument (the worker then lists the folder itself).
    pub fn to_arg(&self, out: &Path) -> Option<String> {
        let exts: Vec<&str> = self.get(out)?.iter().map(|x| x.0.as_str()).collect();
        let arg = if exts.is_empty() {
            NONE.to_string()
        } else {
            exts.join("/")
        };
        (arg.len() <= MAX_ARG).then_some(arg)
    }

    /// [`FraListing::to_arg`] read back for the one deck writing `out`; `None`: malformed.
    pub fn from_arg(out: &Path, arg: &str) -> Option<FraListing> {
        let exts: Vec<&str> = match arg {
            NONE => Vec::new(),
            a => a.split('/').collect(),
        };
        if !exts.iter().all(|x| fra_dev(x).is_some()) {
            return None;
        }
        let (dir, stem) = split(out)?;
        let fra = exts
            .iter()
            .map(|x| (x.to_string(), dir.join(format!("{stem}.{x}"))))
            .collect();
        Some(FraListing {
            by_out: HashMap::from([(out.with_extension(""), fra)]),
        })
    }
}

/// The hidden flag that hands a batch worker (`pool`) the FRA raw names of its deck.
pub const FRA_OLD_FLAG: &str = "--jobs-fra-old";
/// [`FRA_OLD_FLAG`] without a name (an extension always starts with `fra_`).
const NONE: &str = "none";
/// Longest [`FRA_OLD_FLAG`] value (a Windows command line holds 32,767 characters).
const MAX_ARG: usize = 8192;

/// The longest known stem `name` is an FRA raw name of, and its extension.
fn owner<'a>(name: OsString, known: impl Fn(&str) -> Option<&'a str>) -> Option<(&'a str, String)> {
    let name = name.into_string().ok()?;
    name.rmatch_indices(&format!(".{}", fs_out::fra::RAW_EXT_PREFIX))
        .find_map(|(at, _)| {
            let ext = &name[at + 1..];
            fra_dev(ext)?;
            Some((known(&name[..at])?, ext.to_string()))
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs_fralist_{name}_{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn exts(l: &FraListing, out: &Path) -> Option<Vec<String>> {
        l.get(out).map(|v| v.iter().map(|x| x.0.clone()).collect())
    }

    /// The batch listing gives every deck what a listing of its own gives, but a name that fits
    /// two decks goes to the longer stem only.
    #[test]
    fn listing_per_deck() {
        let d = tmp("per_deck");
        for f in [
            "a.fra_2.raw",
            "a.fra_1.raw",
            "a.fra_.raw",
            "a.fra_1.log",
            "ab.fra_1.raw",
            "a.b.fra_1.raw",
            "a.fra_x.fra_1.raw",
            "other.fra_1.raw",
        ] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        std::fs::create_dir(d.join("a.fra_dir.raw")).unwrap();
        let outs = ["a.log", "ab.log", "a.b.log", "a.fra_x.log", "none.log"].map(|f| d.join(f));
        let l = FraListing::new(&outs);
        assert_eq!(exts(&l, &outs[0]).unwrap(), ["fra_1.raw", "fra_2.raw"]);
        assert_eq!(exts(&l, &outs[3]).unwrap(), ["fra_1.raw"]);
        assert!(exts(&l, &outs[4]).unwrap().is_empty());
        for (o, stem) in [(&outs[1], "ab"), (&outs[2], "a.b")] {
            assert_eq!(l.get(o).unwrap(), crate::bundle::fra_outputs_in(&d, stem));
        }
        // the longer stem is not in this batch: the name is `a`'s, as in a run of its own
        let l = FraListing::new(&outs[..1]);
        assert_eq!(
            l.get(&outs[0]).unwrap(),
            crate::bundle::fra_outputs_in(&d, "a")
        );
        std::fs::remove_dir_all(&d).ok();
    }

    /// Two decks with one output stem (also through another spelling of the folder) and a folder
    /// that is not there are not listed.
    #[test]
    fn left_out() {
        let d = tmp("left_out");
        std::fs::write(d.join("a.fra_1.raw"), "x").unwrap();
        std::fs::create_dir(d.join("sub")).unwrap();
        let outs = [
            d.join("a.log"),
            d.join("sub/../a.log"),
            d.join("b.log"),
            d.join("missing/c.log"),
        ];
        let l = FraListing::new(&outs);
        let got = outs.each_ref().map(|o| l.get(o).is_some());
        assert_eq!(got, [false, false, true, false]);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn worker_argument() {
        let d = tmp("arg");
        for f in ["a.fra_1.raw", "a.fra_x y.raw"] {
            std::fs::write(d.join(f), "x").unwrap();
        }
        let outs = [d.join("a.log"), d.join("b.log")];
        let l = FraListing::new(&outs);
        for o in &outs {
            let arg = l.to_arg(o).unwrap();
            let w = FraListing::from_arg(o, &arg).unwrap();
            assert_eq!(w.get(o), l.get(o), "{arg}");
        }
        assert_eq!(l.to_arg(&outs[1]).unwrap(), "none");
        assert!(l.to_arg(&d.join("c.log")).is_none());
        for bad in ["", "log", "fra_1.raw/../x", "fra_1.raw/"] {
            assert!(FraListing::from_arg(&outs[0], bad).is_none(), "{bad:?}");
        }
        std::fs::remove_dir_all(&d).ok();
    }
}
