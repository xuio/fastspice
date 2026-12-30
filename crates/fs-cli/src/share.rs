//! Several `--hosts` batches of one user on one machine: how many runs each may have.
//!
//! There is no common queue and nobody owns anything: every coordinator assigns its own decks,
//! the batches only see each other. Each worker process, and each `local` host on threads of a
//! script, has two files in `share-1` of its cache folder: `<pid>-<k>.lock`, locked while it
//! lives, and `<pid>-<k>.now` with the runs it wants, the runs it
//! has and their memory estimates. Locks are only tried, never waited for; the system ends them
//! with the process, and the next reader removes the files. Without such a folder, and for one
//! batch alone, nothing changes.
//!
//! The rule for large decks, looked at when a run starts or ends: `max(M / batches, M - runs of
//! the others)`, at most its own `jobs`, with `M` the number of performance cores: more runs than
//! that bring nothing. So what one does not use goes to the others. A batch that is starting
//! counts with all the runs it wants. No run is ever stopped. Small decks lose nothing when they
//! overlap and are not limited. Memory is shared by the same rule.

use std::fs::{File, TryLockError};
use std::io::{Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::pool::{self, HEAVY_BYTES, Topo};
use crate::tcp::lock;

/// Set by a listening worker with `--jobs N` for its worker processes: at most N runs for all
/// batches together.
pub const MOST: &str = "FASTSPICE_SHARE_RUNS";

/// What a batch tells the others; of several batches the largest `want` and the sums.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Now {
    want: u64,
    runs: u64,
    /// Memory estimates of its runs, bytes.
    held: u64,
}

impl Now {
    /// `None`: damaged.
    fn read(p: &Path) -> Option<Now> {
        let s = std::fs::read_to_string(p).ok()?;
        let v: Option<Vec<u64>> = (s.strip_suffix('\n')?.split_whitespace())
            .map(|x| x.parse().ok())
            .collect();
        let [want, runs, held] = v?[..] else {
            return None;
        };
        Some(Now { want, runs, held })
    }
}

struct Files {
    lock: PathBuf,
    now: File,
    _held: File,
}

/// This batch among the others.
pub struct Share {
    files: Option<Files>,
    topo: Topo,
    /// [`MOST`]
    most: u64,
    want: u64,
    /// [`Share::places`] was asked: the start is over.
    asked: AtomicBool,
    me: Mutex<Now>,
}

/// The runs a batch may have now, and how many other batches there are.
pub type Places = (usize, usize);

impl Share {
    /// Joins the batches that use `cache`, with at most `want` runs.
    pub fn join(cache: Option<&Path>, want: usize) -> Share {
        // a script may have several at the same time
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let k = NEXT.fetch_add(1, Ordering::Relaxed);
        Share::named(cache, want, &format!("{}-{k}", std::process::id()))
    }

    fn named(cache: Option<&Path>, want: usize, id: &str) -> Share {
        let share = Share {
            files: cache.and_then(|c| (0..3).find_map(|_| Files::new(&folder(c), id))),
            topo: pool::detect(),
            most: (std::env::var(MOST).ok().and_then(|n| n.parse().ok())).unwrap_or(u64::MAX),
            want: want.max(1) as u64,
            asked: AtomicBool::new(false),
            me: Mutex::default(),
        };
        share.write(share.want, share.want * HEAVY_BYTES);
        share
    }

    /// This batch has `runs` runs with memory estimates of `held` bytes. Not looked at before the
    /// first [`Share::places`]: those are the runs of the probe.
    pub fn set(&self, runs: usize, held: u64) {
        if self.asked.load(Ordering::SeqCst) {
            self.write(runs as u64, held);
        }
    }

    fn write(&self, runs: u64, held: u64) {
        let want = self.want;
        let mut me = lock(&self.me);
        let new = Now { want, runs, held };
        if let (true, Some(f)) = (new != *me, &self.files) {
            // always of the same length, so there is never a rest of older numbers
            let mut w = &f.now;
            let text = format!("{want:20} {runs:20} {held:20}\n");
            let _ = w.rewind().and_then(|()| w.write_all(text.as_bytes()));
        }
        *me = new;
    }

    fn others(&self) -> (usize, Now) {
        (self.files.as_ref()).map_or_else(Default::default, |f| others(&f.lock))
    }

    pub fn places(&self) -> Places {
        self.asked.store(true, Ordering::SeqCst);
        let (n, o) = self.others();
        (places(*lock(&self.me), n, o, &self.topo, self.most), n)
    }

    /// The part of `limit` bytes that this batch may use.
    pub fn memory(&self, limit: u64) -> u64 {
        let (n, o) = self.others();
        fair(limit, n, o.held)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        if let Some(f) = &self.files {
            remove(&f.lock);
            // the last one takes the folder along
            let _ = f.lock.parent().map(std::fs::remove_dir);
        }
    }
}

/// `all / batches`, or more when the others use less.
fn fair(all: u64, others: usize, used: u64) -> u64 {
    (all / (others as u64 + 1)).max(all.saturating_sub(used))
}

fn places(me: Now, others: usize, o: Now, topo: &Topo, most: u64) -> usize {
    if others == 0 {
        return me.want as usize;
    }
    let mean = me.held.saturating_add(o.held) / (me.runs + o.runs).max(1);
    let all = if mean >= HEAVY_BYTES {
        me.want.max(o.want).max(topo.perf as u64)
    } else {
        u64::MAX
    };
    fair(all.min(most), others, o.runs).clamp(1, me.want) as usize
}

/// The folder of this machine: a home folder on a server is the same on several (Linux).
fn folder(cache: &Path) -> PathBuf {
    let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default();
    cache.join(format!("share-1{}", boot.trim()))
}

fn remove(lock: &Path) {
    let _ = std::fs::remove_file(lock.with_extension("now"));
    let _ = std::fs::remove_file(lock);
}

impl Files {
    fn new(dir: &Path, id: &str) -> Option<Files> {
        std::fs::create_dir_all(dir).ok()?;
        let lock = dir.join(format!("{id}.lock"));
        let open = |p: &Path| File::create(p).ok();
        let held = open(&lock)?;
        // a reader that was faster takes it for a dead one and removes it: another try
        held.try_lock().ok()?;
        let now = open(&lock.with_extension("now"))?;
        lock.exists().then_some(Files {
            lock,
            now,
            _held: held,
        })
    }
}

/// The other live batches next to `me`; the files of dead ones are removed.
fn others(me: &Path) -> (usize, Now) {
    let (mut n, mut all) = (0, Now::default());
    let dir = me.parent().and_then(|d| std::fs::read_dir(d).ok());
    for e in dir.into_iter().flatten().flatten() {
        let p = e.path();
        if p == me || p.extension().is_none_or(|x| x != "lock") {
            continue;
        }
        let f = File::options().write(true).open(&p);
        match f.map(|f| f.try_lock()) {
            Ok(Err(TryLockError::WouldBlock)) => {}
            Ok(Ok(())) => {
                remove(&p);
                continue;
            }
            // no locks on this file system
            _ => continue,
        }
        // damaged numbers: a batch without runs
        let now = Now::read(&p.with_extension("now")).unwrap_or_default();
        n += 1;
        all.want = all.want.max(now.want);
        all.runs = all.runs.saturating_add(now.runs);
        all.held = all.held.saturating_add(now.held);
    }
    (n, all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_spec::tempdir::TempDir;

    fn topo(perf: usize, logical: usize) -> Topo {
        Topo {
            logical,
            physical: perf,
            perf,
            llc_domains: 1,
            source: "test",
        }
    }

    #[test]
    fn the_rule() {
        let me = |want, runs, held| Now { want, runs, held };
        let with = |n: usize, want, runs, held| (n, me(want, runs, held));
        let big = 100 << 20;
        let t = topo(8, 16);
        let ask = |m: Now, (n, o)| places(m, n, o, &t, u64::MAX);
        // alone: its own number, also above the CPUs
        assert_eq!(ask(me(8, 8, 8 * big), (0, Now::default())), 8);
        assert_eq!(ask(me(99, 0, 0), (0, Now::default())), 99);
        // large decks: half each; what the other one leaves; a newcomer gets its half at once
        assert_eq!(ask(me(8, 4, 4 * big), with(1, 8, 4, 4 * big)), 4);
        assert_eq!(ask(me(8, 4, 4 * big), with(1, 8, 1, big)), 7);
        assert_eq!(ask(me(8, 8, 8 * HEAVY_BYTES), with(1, 8, 8, 8 * big)), 4);
        assert_eq!(ask(me(8, 0, 0), with(20, 8, 40, 40 * big)), 1);
        // three runs each fit: nobody is cut; more `jobs` than cores is what the user asked for
        assert_eq!(ask(me(3, 3, 3 * big), with(1, 3, 3, 3 * big)), 3);
        assert_eq!(ask(me(16, 8, 8 * big), with(1, 8, 8, 8 * big)), 8);
        // small decks are not cut
        assert_eq!(ask(me(8, 8, 8 << 20), with(7, 8, 56, 56 << 20)), 8);
        // a listener with `--jobs 4`
        assert_eq!(places(me(4, 4, 0), 1, me(4, 4, 0), &t, 4), 2);
        // four that start together, nothing known yet; then one small or one large deck is
        let new = HEAVY_BYTES;
        assert_eq!(ask(me(8, 8, 8 * new), with(3, 8, 24, 24 * new)), 2);
        assert_eq!(ask(me(8, 2, new + 5000), with(3, 8, 24, 24 * new)), 8);
        assert_eq!(ask(me(8, 2, new + big), with(3, 8, 24, 24 * new)), 2);
        // memory: the limit of a listener holds for its workers together
        assert_eq!(fair(8000, 0, 0), 8000);
        assert_eq!(fair(8000, 7, 7000), 1000);
        assert_eq!(fair(8000, 1, 1000), 7000);
        assert_eq!(fair(8000, 1, 8000), 4000);
    }

    #[test]
    fn batches_see_each_other_and_dead_ones_leave() {
        let t = TempDir::new("share");
        let cache = Some(t.path());
        let dir = folder(t.path());
        let a = Share::named(cache, 8, "1");
        assert_eq!(a.others(), (0, Now::default()));
        let b = Share::named(cache, 5, "2");
        let start = Now {
            want: 5,
            runs: 5,
            held: 5 * HEAVY_BYTES,
        };
        b.set(1, 1); // the probe
        assert_eq!(a.others(), (1, start));
        b.places();
        b.set(3, 700);
        let sum = Now {
            want: 5,
            runs: 3,
            held: 700,
        };
        assert_eq!(a.others(), (1, sum));
        // a dead process (its lock is free), foreign files, damaged numbers (half written)
        for f in ["3.lock", "3.now", "x.txt"] {
            std::fs::write(dir.join(f), "12345678").unwrap();
        }
        assert_eq!(a.others(), (1, sum));
        assert!(!dir.join("3.lock").exists() && !dir.join("3.now").exists());
        let now = b.files.as_ref().unwrap().lock.with_extension("now");
        for bad in ["", "5 3", "5 3 700", "a b c\n", "1 2 3 4\n"] {
            std::fs::write(&now, bad).unwrap();
            let none = Now::default();
            assert_eq!(a.others(), (1, none));
        }
        std::fs::remove_file(dir.join("x.txt")).unwrap();
        drop(b);
        assert_eq!(a.others(), (0, Now::default()));
        drop(a);
        assert!(!dir.exists());
        // no folder: alone
        let file = t.path().join("file");
        std::fs::write(&file, "").unwrap();
        let c = Share::join(Some(&file), 4);
        c.set(4, 1);
        assert!(c.files.is_none());
        assert_eq!(c.places(), (4, 0));
        assert_eq!(c.memory(100), 100);
    }
}
