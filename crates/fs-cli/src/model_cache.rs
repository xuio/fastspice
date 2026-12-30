//! The model cache: fitted models of S-parameter files and lossy lines, kept between runs
//! ([`fs_sparam::stored`] has the format and the key).
//!
//! **Where.** `models` in the cache folder of this user ([`crate::remote::default_cache`]);
//! `FASTSPICE_MODEL_CACHE` or `--model-cache` name another folder, or `off`. Only the user can read it:
//! the models come from files that may be confidential. No name or path of a file is kept in it.
//!
//! **It never fails a run.** A folder that cannot be made, read or written, a full disk, a damaged
//! entry: the model is fitted as without a cache. Entries are written to a temporary file and then
//! renamed, so a reader sees a whole entry or none, and any number of processes may share a folder.
//!
//! **Size.** At most [`MAX_MB`] (`FASTSPICE_MODEL_CACHE_MAX`, in MB). When an entry makes it larger, the
//! ones unused for the longest time go first.

use std::any::Any;
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use fs_sparam::stored::{Disk, Key, set_disk};
use fs_spec::sha256::hex;

/// The environment variables.
pub const VAR: &str = "FASTSPICE_MODEL_CACHE";
pub const VAR_MAX: &str = "FASTSPICE_MODEL_CACHE_MAX";
/// The option of the command line.
pub const FLAG: &str = "--model-cache";
/// Default size limit, MB.
pub const MAX_MB: u64 = 512;

/// The largest entry that is read; a model with 2000 states and 32 ports has 0.5 MB.
const ENTRY: u64 = 64 << 20;
/// The time of the last use of an entry is only as exact as this.
const TOUCH: Duration = Duration::from_secs(3600);
/// Temporary and lock files older than this belong to nobody.
const STALE: Duration = Duration::from_secs(24 * 3600);
/// Between two looks at the lock of another process.
const POLL: Duration = Duration::from_millis(50);

/// A folder of entries.
pub struct Folder {
    dir: PathBuf,
    /// Bytes.
    most: u64,
}

/// The folder that the variables (`get`) ask for; `None` = no cache.
fn wanted(option: Option<OsString>, get: impl Fn(&str) -> Option<OsString>) -> Option<Folder> {
    let set = |v: Option<OsString>| v.filter(|v| !v.is_empty());
    let dir = match set(option).or_else(|| set(get(VAR))) {
        Some(v) if is_off(&v) => return None,
        Some(v) => PathBuf::from(v),
        None => crate::remote::default_cache()?.join("models"),
    };
    // a value that is no number does not turn a limit off
    let mb = set(get(VAR_MAX))
        .and_then(|v| v.to_str()?.trim().parse::<u64>().ok())
        .unwrap_or(MAX_MB);
    Some(Folder::new(dir, mb.saturating_mul(1 << 20)))
}

/// Sets the cache of this process; `option` = the value of `--model-cache`. Nothing is created before
/// the first entry.
pub fn install(option: Option<OsString>) {
    if let Some(f) = wanted(option, |k| std::env::var_os(k)) {
        set_disk(Box::new(f));
    }
}

/// The folder for the options `args`; `None` = no cache.
pub fn dir(args: &[String]) -> Option<PathBuf> {
    wanted(option(args), |k| std::env::var_os(k)).map(|f| f.dir)
}

/// The value of the option in a command line, the last one as for every option. A missing value is
/// left to the parser of the command.
pub fn option(args: &[String]) -> Option<OsString> {
    let at = args.iter().rposition(|a| a == FLAG)?;
    args.get(at + 1).map(OsString::from)
}

/// The options `args` for decks on other machines, and the folder they named: it is one of this machine
/// and goes only to workers here, as [`VAR`]. `off` counts everywhere.
pub fn for_hosts(args: &[String]) -> (Vec<String>, Option<PathBuf>) {
    let folder = option(args).filter(|v| !v.is_empty() && !is_off(v));
    let Some(folder) = folder else {
        return (args.to_vec(), None);
    };
    let mut rest = Vec::with_capacity(args.len());
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == FLAG {
            it.next();
        } else {
            rest.push(a.clone());
        }
    }
    let folder = PathBuf::from(folder);
    (rest, Some(std::path::absolute(&folder).unwrap_or(folder)))
}

fn is_off(v: &std::ffi::OsStr) -> bool {
    v.eq_ignore_ascii_case("off") || v == "0"
}

/// Makes the folder, for this user alone.
fn make_private(dir: &Path) -> std::io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    b.create(dir)
}

/// Opens a file for this user alone. `new`: it must not exist, not even as a link to something else;
/// otherwise it is made if necessary, and what stands in it stays.
fn open_private(p: &Path, new: bool) -> std::io::Result<File> {
    let mut o = File::options();
    o.write(true);
    if new {
        o.create_new(true);
    } else {
        o.create(true).truncate(false);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)
}

/// Writes the file `name` of the folder: a reader sees all of it or what was there before.
pub fn write_whole(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    make_private(dir)?;
    let to = dir.join(name);
    // a name can be taken by a process that ended before the renaming; its file is not ours
    let mut tries = 0;
    let (tmp, mut f) = loop {
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = to.with_extension(format!("{}-{n}.tmp", std::process::id()));
        match open_private(&tmp, true) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == ErrorKind::AlreadyExists && tries < 100 => tries += 1,
            Err(e) => return Err(e),
        }
    };
    let done = f
        .write_all(bytes)
        .map(|()| drop(f))
        .and_then(|()| std::fs::rename(&tmp, &to));
    if done.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    done
}

/// Another process waits while this exists.
struct Claim {
    path: PathBuf,
    /// Its lock ends with it, also when the process is killed.
    _file: File,
}

impl Drop for Claim {
    fn drop(&mut self) {
        // where an open file cannot be removed it stays until `shrink`
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Folder {
    pub fn new(dir: PathBuf, most: u64) -> Folder {
        Folder { dir, most }
    }

    fn path(&self, key: &Key, ext: &str) -> PathBuf {
        self.dir.join(format!("{}.{ext}", hex(key)))
    }

    /// Removes what nobody owns, and the entries unused for the longest time until the rest fits.
    fn shrink(&self) {
        let now = SystemTime::now();
        let mut all: Vec<(SystemTime, PathBuf, u64)> = Vec::new();
        for e in std::fs::read_dir(&self.dir).into_iter().flatten().flatten() {
            let (p, Ok(m)) = (e.path(), e.metadata()) else {
                continue;
            };
            let used = m.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            // only files with our names: the folder may be one the user keeps other things in
            let ours = p.file_stem().and_then(|s| s.to_str()).is_some_and(|s| {
                s.len() >= 64 && s.bytes().take(64).all(|b| b.is_ascii_hexdigit())
            });
            if !ours || !m.is_file() {
                continue;
            }
            match p.extension().and_then(|x| x.to_str()) {
                Some("fsmodel") => all.push((used, p, m.len())),
                Some("tmp" | "lock") if now.duration_since(used).is_ok_and(|d| d > STALE) => {
                    let _ = std::fs::remove_file(&p);
                }
                _ => {}
            }
        }
        let mut total: u64 = all.iter().map(|e| e.2).sum();
        if total <= self.most {
            return;
        }
        all.sort();
        for (_, p, len) in all {
            // some room, so that the next entry does not have to look again
            if total <= self.most / 10 * 9 {
                break;
            }
            if std::fs::remove_file(&p).is_ok() {
                total -= len;
            }
        }
    }
}

impl Disk for Folder {
    fn get(&self, key: &Key) -> Option<Vec<u8>> {
        let p = self.path(key, "fsmodel");
        let m = std::fs::metadata(&p).ok()?;
        if !m.is_file() || m.len() > ENTRY {
            return None;
        }
        let bytes = std::fs::read(&p).ok()?;
        let old = m.modified().ok().and_then(|t| t.elapsed().ok());
        if old.is_some_and(|d| d > TOUCH) {
            let f = File::options().append(true).open(&p);
            let _ = f.and_then(|f| f.set_modified(SystemTime::now()));
        }
        Some(bytes)
    }

    fn put(&self, key: &Key, bytes: &[u8]) {
        let len = bytes.len() as u64;
        if len > ENTRY || len > self.most {
            return;
        }
        if write_whole(&self.dir, &format!("{}.fsmodel", hex(key)), bytes).is_ok() {
            self.shrink();
        }
    }

    fn claim(&self, key: &Key, wait: &dyn Fn()) -> (Option<Box<dyn Any>>, bool) {
        let path = self.path(key, "lock");
        let Ok(file) = make_private(&self.dir).and_then(|()| open_private(&path, false)) else {
            return (None, false);
        };
        let mut waited = false;
        loop {
            match file.try_lock() {
                Ok(()) => return (Some(Box::new(Claim { path, _file: file })), waited),
                Err(TryLockError::WouldBlock) => {
                    waited = true;
                    // a stopped run leaves here
                    wait();
                    std::thread::sleep(POLL);
                }
                // no locks on this file system: two processes may fit the same
                Err(TryLockError::Error(_)) => return (None, waited),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_spec::tempdir::TempDir;

    fn count(d: &Path, ext: &str) -> usize {
        let all = std::fs::read_dir(d).into_iter().flatten().flatten();
        all.filter(|e| e.path().extension().is_some_and(|x| x == ext))
            .count()
    }

    #[test]
    fn variables_and_option() {
        let get = |v: &'static str| move |k: &str| (k == VAR).then(|| OsString::from(v));
        assert!(wanted(None, get("off")).is_none());
        assert!(wanted(Some("OFF".into()), get("/x")).is_none());
        assert_eq!(wanted(None, get("/x")).unwrap().dir, Path::new("/x"));
        let f = wanted(Some("/y".into()), get("off")).unwrap();
        assert_eq!((f.dir.as_path(), f.most), (Path::new("/y"), MAX_MB << 20));
        let small = |k: &str| (k == VAR_MAX).then(|| OsString::from("3"));
        assert_eq!(wanted(Some("/y".into()), small).unwrap().most, 3 << 20);
    }

    #[test]
    fn a_folder_stays_on_this_machine() {
        let a = |s: &str| s.split(' ').map(String::from).collect::<Vec<_>>();
        let (rest, folder) = for_hosts(&a("-b --model-cache off --stats --model-cache /x/y"));
        assert_eq!(rest, a("-b --stats"));
        assert_eq!(folder, std::path::absolute("/x/y").ok());
        for same in ["-b --stats", "-b --model-cache off"] {
            assert_eq!(for_hosts(&a(same)), (a(same), None));
        }
    }

    #[test]
    fn entries_are_private_and_the_unused_ones_leave() {
        let t = TempDir::new("model_cache");
        let dir = t.path().join("a").join("models");
        let f = Folder::new(dir.clone(), 1000);
        assert!(f.get(&[1; 32]).is_none() && !dir.exists());
        for k in 0..3u8 {
            f.put(&[k; 32], &[k; 300]);
            // the first one is the oldest by a day
            let back = SystemTime::now() - Duration::from_secs(86_000 - 1000 * u64::from(k));
            let e = File::options()
                .append(true)
                .open(f.path(&[k; 32], "fsmodel"));
            e.unwrap().set_modified(back).unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(&f.path(&[1; 32], "fsmodel")), 0o600);
        }
        std::fs::write(dir.join("notes.fsmodel"), [0; 5000]).unwrap();
        // used again: now the second one is the oldest
        assert_eq!(f.get(&[0; 32]).unwrap(), [0; 300]);
        f.put(&[3; 32], &[3; 300]);
        assert!(f.get(&[1; 32]).is_none());
        for k in [0u8, 2, 3] {
            assert_eq!(f.get(&[k; 32]).unwrap(), [k; 300]);
        }
        assert!(dir.join("notes.fsmodel").exists());
        f.put(&[4; 32], &[4; 1001]);
        assert!(f.get(&[4; 32]).is_none());
        assert_eq!(count(&dir, "tmp"), 0);
    }

    /// Files that stand where a temporary or a lock file is to be made keep their content, also behind a
    /// link.
    #[test]
    fn files_of_others_are_not_written() {
        let t = TempDir::new("model_cache");
        let dir = t.path().join("models");
        let f = Folder::new(dir.clone(), 1000);
        std::fs::create_dir(&dir).unwrap();
        let mine = t.path().join("mine");
        std::fs::write(&mine, "mine").unwrap();
        let tmp = |n: u32| f.path(&[1; 32], &format!("{}-{n}.tmp", std::process::id()));
        std::fs::write(tmp(0), "other").unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&mine, tmp(1)).unwrap();
            std::os::unix::fs::symlink(&mine, f.path(&[1; 32], "lock")).unwrap();
        }
        let claim = f.claim(&[1; 32], &|| ());
        assert!(claim.0.is_some() && !claim.1);
        f.put(&[1; 32], b"abc");
        assert_eq!(f.get(&[1; 32]).unwrap(), b"abc");
        drop(claim);
        assert_eq!(std::fs::read(tmp(0)).unwrap(), b"other");
        assert_eq!(std::fs::read(&mine).unwrap(), b"mine");
        assert_eq!(count(&dir, "lock"), 0);
    }

    #[test]
    fn a_folder_that_does_not_work_is_an_empty_one() {
        let t = TempDir::new("model_cache");
        let file = t.path().join("file");
        std::fs::write(&file, "x").unwrap();
        let f = Folder::new(file.join("models"), 1000);
        f.put(&[1; 32], b"abc");
        assert!(f.get(&[1; 32]).is_none());
        assert!(!f.claim(&[1; 32], &|| ()).1);
    }

    #[test]
    fn the_second_one_waits() {
        let t = TempDir::new("model_cache");
        let f = Folder::new(t.path().to_path_buf(), 1000);
        let (first, waited) = f.claim(&[1; 32], &|| ());
        assert!(first.is_some() && !waited);
        // another entry is free
        assert!(!f.claim(&[2; 32], &|| ()).1);
        let first = std::cell::RefCell::new(first);
        let (second, waited) = f.claim(&[1; 32], &|| drop(first.borrow_mut().take()));
        assert!(second.is_some() && waited);
        drop(second);
        assert_eq!(count(t.path(), "lock"), 0);
    }
}
