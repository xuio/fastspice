//! `fastspice analyze sparam NEW --against OLD`: where two S-parameter files differ.
//!
//! Ports are paired by name where both files name all of theirs, else by number. OLD is converted to
//! the reference impedances of NEW. At the frequencies of the file with fewer points (in the common
//! range) the other one is interpolated as the circuit element does it ([`fs_sparam::block`]).

use std::fmt::Write as _;
use std::sync::Arc;

use fs_analysis::json::{Obj, arr, num as jnum, str as js};
use fs_front::elab::snpports::{Names, some};
use fs_sparam::block::{Block, class, coarse, dc_value, quality};
use fs_sparam::model::{Dc, hz};
use fs_sparam::{C64, NPort, convert};
use fs_spec::{fmax, fmin};

/// Largest `|dS|` that counts as the same, without `--limit diff=`.
pub(super) const LIMIT: f64 = 1e-5;
/// Rows of the two lists in the text and in JSON.
const ROWS: usize = 10;

/// One of the two files.
pub(super) struct Side {
    pub file: String,
    pub net: NPort,
    pub names: Names,
}

/// A port of both files: index in NEW and in OLD, and how it is called in the lists.
struct Pair {
    new: usize,
    old: usize,
    label: String,
}

/// The largest difference of one pair of ports (both directions).
struct Diff {
    a: usize,
    b: usize,
    ds: f64,
    f: f64,
    /// Impedance seen at the port there, old and new; one port only.
    z: Option<(C64, C64)>,
}

/// The largest relative change of the impedance seen at a port.
struct Change {
    port: usize,
    share: f64,
    f: f64,
    z: (C64, C64),
}

pub(super) struct Report {
    pairs: Vec<Pair>,
    by_name: bool,
    /// Remarks on ports, impedances and frequencies.
    remarks: Vec<String>,
    /// Ports that were not compared, as in the text.
    left: [Vec<usize>; 2],
    f: Vec<f64>,
    /// Points that were interpolated, in NEW (else in OLD), and the estimated error.
    between: Option<(usize, bool, f64)>,
    diffs: Vec<Diff>,
    changes: Vec<Change>,
    limit: f64,
}

fn abs(z: C64) -> f64 {
    fs_libm::hypot(z.re, z.im)
}

fn minus(a: C64, b: C64) -> C64 {
    C64::new(a.re - b.re, a.im - b.im)
}

/// All names of a file in lower case, if every port has one.
fn all_names(s: &Side) -> Result<Vec<String>, String> {
    let v = s.names.as_ref().map_err(|e| format!("{}: {e}", s.file))?;
    let v: Option<Vec<String>> = (v.iter())
        .map(|n| n.as_ref().map(|n| n.to_lowercase()))
        .collect();
    v.ok_or_else(|| format!("{}: not every port has a name", s.file))
}

/// The ports of both files that belong together, whether by name, and what there is to say.
fn pair(new: &Side, old: &Side) -> (Vec<Pair>, bool, Vec<String>) {
    let mut say = Vec::new();
    let name = |k: usize| (new.names.as_ref().ok()).and_then(|v| v[k].clone());
    match (all_names(new), all_names(old)) {
        (Ok(a), Ok(b)) => {
            let once = |v: &[String], n: &String| v.iter().filter(|x| *x == n).count() == 1;
            let pairs: Vec<Pair> = (a.iter().enumerate())
                .filter(|(_, n)| once(&a, n) && once(&b, n))
                .filter_map(|(i, n)| {
                    let label = name(i)?;
                    let old = b.iter().position(|x| x == n)?;
                    Some(Pair { new: i, old, label })
                })
                .collect();
            for (s, v) in [(new, &a), (old, &b)] {
                let twice: Vec<usize> = (0..v.len()).filter(|&k| !once(v, &v[k])).collect();
                if !twice.is_empty() {
                    say.push(format!(
                        "{}: ports with the same name cannot be paired: {}",
                        s.file,
                        some(&s.names, &twice)
                    ));
                }
            }
            if !pairs.is_empty() {
                let moved = pairs.iter().filter(|p| p.new != p.old).count();
                if moved > 0 {
                    say.push(format!("{moved} port(s) have another number than in OLD"));
                }
                return (pairs, true, say);
            }
            say.push("no port name is in both files: paired by number".into());
        }
        (a, b) => say.extend([a.err(), b.err()].into_iter().flatten()),
    }
    let n = new.net.n().min(old.net.n());
    if let (Ok(a), Ok(b)) = (&new.names, &old.names) {
        let other = |k: &usize| match (&a[*k], &b[*k]) {
            (Some(a), Some(b)) => a.to_lowercase() != b.to_lowercase(),
            _ => false,
        };
        let v: Vec<usize> = (0..n).filter(other).collect();
        if !v.is_empty() {
            say.push(format!(
                "WARNING: paired by number, but these ports have another name in OLD: {}",
                some(&new.names, &v)
            ));
        }
    }
    let one = |k: usize| Pair {
        new: k,
        old: k,
        label: name(k).map_or((k + 1).to_string(), |n| format!("{} ({n})", k + 1)),
    };
    ((0..n).map(one).collect(), false, say)
}

/// `net` at the frequencies `f` inside its range, the number of interpolated ones and the estimated
/// error of these.
fn at_points(net: NPort, f: &[f64]) -> Result<(Vec<C64>, usize, f64), String> {
    let m = net.n() * net.n();
    // files write the same frequency with different digits
    let own = |x: f64| {
        let i = net.f().partition_point(|v| *v < x);
        (i.saturating_sub(1)..(i + 1).min(net.f().len()))
            .find(|&k| (net.f()[k] - x).abs() <= 1e-9 * x)
    };
    let rows: Vec<Option<usize>> = f.iter().map(|x| own(*x)).collect();
    let missing = rows.iter().filter(|r| r.is_none()).count();
    let mut out = vec![C64::default(); m * f.len()];
    for (r, o) in rows.iter().zip(out.chunks_exact_mut(m)) {
        if let Some(k) = r {
            o.copy_from_slice(net.at(*k));
        }
    }
    if missing == 0 {
        return Ok((out, 0, 0.0));
    }
    let e = |e: fs_sparam::Error| format!("cannot interpolate: {e}");
    let q = quality(&net).map_err(e)?;
    let dc = dc_value(&net, &Dc::Data, &q, class(&net, &q).active).map_err(e)?;
    let error = coarse(&net).0;
    let b = Block::new(Arc::new(net), &dc).map_err(e)?;
    for ((r, o), x) in rows.iter().zip(out.chunks_exact_mut(m)).zip(f) {
        if r.is_none() {
            b.s(*x, o);
        }
    }
    Ok((out, missing, error))
}

/// Compares the two files between `from` and `to`.
pub(super) fn compare(
    new: &Side,
    old: &Side,
    range: (f64, f64),
    limit: f64,
) -> Result<Report, String> {
    for s in [new, old] {
        if !s.net.modes().is_empty() {
            return Err(format!("{}: --against needs single-ended ports", s.file));
        }
    }
    let (pairs, by_name, mut remarks) = pair(new, old);
    let left = [(new, true), (old, false)].map(|(s, is_new)| {
        let used = |k: &usize| (pairs.iter()).any(|p| *k == if is_new { p.new } else { p.old });
        (0..s.net.n()).filter(|k| !used(k)).collect::<Vec<_>>()
    });
    // each file as a network of the common ports, the others terminated
    let (za, zb) = (new.net.z0(), old.net.z0());
    let mut z0 = zb.to_vec();
    if za.iter().all(|z| *z == za[0]) {
        // also the ports that are only in OLD, or the two files are terminated differently
        z0.fill(za[0]);
    }
    pairs.iter().for_each(|p| z0[p.old] = za[p.new]);
    let other = z0.iter().zip(zb).filter(|(a, b)| a != b).count();
    let e = |e: fs_sparam::Error| e.to_string();
    // (S alone: the noise parameters are not compared)
    let bare = |n: &NPort| NPort::new(n.f().to_vec(), n.z0().to_vec(), n.s().to_vec()).map_err(e);
    let mut b = bare(&old.net)?;
    if other > 0 {
        remarks.push(format!(
            "{other} port(s) have another reference impedance: OLD is converted to those of NEW"
        ));
        b = b.renormalize(&z0).map_err(e)?;
    }
    let pick = |n: &NPort, v: Vec<usize>| n.select(&v).map_err(e);
    let a = pick(&bare(&new.net)?, pairs.iter().map(|p| p.new).collect())?;
    let b = pick(&b, pairs.iter().map(|p| p.old).collect())?;
    let ends = |n: &NPort| Some((*n.f().first()?, *n.f().last()?));
    let (Some(ra), Some(rb)) = (ends(&a), ends(&b)) else {
        return Err("a file without points".into());
    };
    let (lo, hi) = (
        fmax(fmax(ra.0, rb.0), range.0) * (1.0 - 1e-9),
        fmin(fmin(ra.1, rb.1), range.1) * (1.0 + 1e-9),
    );
    let inside = |n: &NPort| -> Vec<f64> {
        let v = n.f().iter().filter(|f| **f >= lo && **f <= hi);
        v.copied().collect()
    };
    let (fa, fb) = (inside(&a), inside(&b));
    // the file with more points is the one that is interpolated
    let turn_new = fa.len() > fb.len() && !fb.is_empty() || fa.is_empty();
    let f = if turn_new { fb } else { fa };
    if f.is_empty() {
        return Err(format!(
            "no common frequencies: NEW from {} to {}, OLD from {} to {}",
            hz(ra.0),
            hz(ra.1),
            hz(rb.0),
            hz(rb.1)
        ));
    }
    if ra != rb {
        remarks.push(format!(
            "NEW has points from {} to {}, OLD from {} to {}: only the common range is compared",
            hz(ra.0),
            hz(ra.1),
            hz(rb.0),
            hz(rb.1)
        ));
    }
    let r = pairs
        .iter()
        .map(|p| new.net.z0()[p.new])
        .collect::<Vec<_>>();
    let at = |n: NPort, file: &str| at_points(n, &f).map_err(|e| format!("{file}: {e}"));
    let ((sa, ka, ea), (sb, kb, eb)) = (at(a, &new.file)?, at(b, &old.file)?);
    let between = match (ka, kb) {
        (0, 0) => None,
        (k, 0) => Some((k, true, ea)),
        (_, k) => Some((k, false, eb)),
    };
    let (diffs, changes) = differences(&f, &r, &sa, &sb, limit);
    Ok(Report {
        pairs,
        by_name,
        remarks,
        left,
        f,
        between,
        diffs,
        changes,
        limit,
    })
}

/// All pairs of ports by their largest `|dS|`, and the ports by the relative change of the impedance
/// (only those whose reflection differs by more than `limit`).
fn differences(
    f: &[f64],
    r: &[f64],
    sa: &[C64],
    sb: &[C64],
    limit: f64,
) -> (Vec<Diff>, Vec<Change>) {
    let n = r.len();
    let mut top = vec![(0.0, 0); n * n];
    let mut z = vec![(0.0, 0); n];
    for k in 0..f.len() {
        for (e, t) in top.iter_mut().enumerate() {
            let (x, y) = (sa[k * n * n + e], sb[k * n * n + e]);
            let d = abs(minus(x, y));
            // a value that does not exist is a difference
            let d = if d.is_nan() { f64::INFINITY } else { d };
            if d > t.0 {
                *t = (d, k);
            }
            if e % (n + 1) == 0 && d > limit {
                let i = e / n;
                let (x, y) = (convert::z_in(x, r[i]), convert::z_in(y, r[i]));
                let d = abs(minus(x, y)) / fmin(abs(x), abs(y));
                if d > z[i].0 {
                    z[i] = (d, k);
                }
            }
        }
    }
    let seen = |i: usize, k: usize| {
        let e = (k * n + i) * n + i;
        (convert::z_in(sb[e], r[i]), convert::z_in(sa[e], r[i]))
    };
    let mut diffs = Vec::with_capacity(n * (n + 1) / 2);
    for a in 0..n {
        for b in a..n {
            let (x, y) = (top[a * n + b], top[b * n + a]);
            // the larger direction, written as S(a,b)
            let (a, b, (ds, k)) = if y.0 > x.0 { (b, a, y) } else { (a, b, x) };
            diffs.push(Diff {
                a,
                b,
                ds,
                f: f[k],
                z: (a == b).then(|| seen(a, k)),
            });
        }
    }
    diffs.sort_by(|x, y| y.ds.total_cmp(&x.ds));
    let mut changes: Vec<Change> = (z.iter().enumerate())
        .filter(|(_, z)| z.0 > 0.0)
        .map(|(port, &(share, k))| Change {
            port,
            share,
            f: f[k],
            z: seen(port, k),
        })
        .collect();
    changes.sort_by(|x, y| y.share.total_cmp(&x.share));
    // what is far below the largest one is its echo in the rest of the board
    let least = changes.first().map_or(0.0, |c| 0.1 * c.share);
    changes.retain(|c| c.share >= least);
    changes.truncate(ROWS);
    (diffs, changes)
}

fn ohm(z: C64) -> String {
    let sign = if z.im < 0.0 { '-' } else { '+' };
    format!("{:.4e} {sign} j{:.4e}", z.re, z.im.abs())
}

impl Report {
    pub fn same(&self) -> bool {
        self.diffs.iter().all(|d| d.ds <= self.limit) && self.left.iter().all(Vec::is_empty)
    }

    fn entry(&self, d: &Diff) -> String {
        format!("S({}, {})", self.pairs[d.a].label, self.pairs[d.b].label)
    }

    /// The answer in one sentence.
    fn answer(&self) -> String {
        let d = &self.diffs[0];
        if d.ds == 0.0 {
            return "SAME: no difference".into();
        }
        let word = match self.between {
            _ if d.ds <= self.limit => "SAME within the limit",
            Some((.., error)) if d.ds <= error => "NOT CLEAR",
            _ => "DIFFERS",
        };
        let at = format!("{} at {}", self.entry(d), hz(d.f));
        format!(
            "{word}: largest |dS| = {:.3e}, {at} (limit {:e})",
            d.ds, self.limit
        )
    }

    /// How ports and frequencies were brought together.
    fn how(&self, new: &Side, old: &Side) -> Vec<String> {
        let by = if self.by_name { "name" } else { "number" };
        let mut v = vec![format!(
            "{} port(s) compared, paired by {by}",
            self.pairs.len()
        )];
        for (s, left, word) in [(new, &self.left[0], "NEW"), (old, &self.left[1], "OLD")] {
            if !left.is_empty() {
                v.push(format!(
                    "only in {word}, not compared (terminated): {}",
                    some(&s.names, left)
                ));
            }
        }
        v.extend(self.remarks.iter().cloned());
        let mut f = format!(
            "{} frequencies from {} to {}",
            self.f.len(),
            hz(self.f[0]),
            hz(self.f[self.f.len() - 1])
        );
        if let Some((k, is_new, error)) = self.between {
            let word = if is_new { "NEW" } else { "OLD" };
            let _ = write!(
                f,
                "; {word} has no point at {k} of them and is interpolated there, estimated error up \
                 to {error:.1e}"
            );
            if self.diffs[0].ds > self.limit && self.diffs[0].ds <= error {
                f += ": the differences may come from that alone";
            }
        }
        v.push(f);
        v
    }

    pub fn text(&self, new: &Side, old: &Side, out: &mut String) {
        let mut answer = self.answer();
        if self.left.iter().any(|l| !l.is_empty()) {
            answer += ", and the files do not have the same ports";
        }
        let _ = writeln!(out, "{answer}\nNEW {}\nOLD {}", new.file, old.file);
        for l in self.how(new, old) {
            let _ = writeln!(out, "  {l}");
        }
        let shown: Vec<&Diff> = (self.diffs.iter().take(ROWS))
            .filter(|d| d.ds > self.limit)
            .collect();
        if !shown.is_empty() {
            let all = self.diffs.iter().filter(|d| d.ds > self.limit).count();
            let _ = writeln!(
                out,
                "port pairs above the limit: {all}, the largest differences:"
            );
        }
        for d in shown {
            let z = d.z.map_or(String::new(), |(old, new)| {
                format!("; Z old {}, new {} ohm", ohm(old), ohm(new))
            });
            let _ = writeln!(
                out,
                "  |dS| {:.3e} at {:<12} {}{z}",
                d.ds,
                hz(d.f),
                self.entry(d)
            );
        }
        if !self.changes.is_empty() {
            let _ = writeln!(
                out,
                "impedance at a port (the others terminated), the largest relative changes:"
            );
        }
        for c in &self.changes {
            let _ = writeln!(
                out,
                "  {:.3} % at {:<12} {}: old {}, new {} ohm",
                100.0 * c.share,
                hz(c.f),
                self.pairs[c.port].label,
                ohm(c.z.0),
                ohm(c.z.1)
            );
        }
    }

    /// One row per pair of ports, the largest difference first.
    pub fn csv(&self, out: &mut String) {
        out.push_str(
            "port_a,port_b,name_a,name_b,ds,f_hz,z_old_re_ohm,z_old_im_ohm,z_new_re_ohm,z_new_im_ohm\n",
        );
        let cell = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        for d in &self.diffs {
            let (a, b) = (&self.pairs[d.a], &self.pairs[d.b]);
            let z = d.z.map_or(",,,".into(), |(o, n)| {
                format!("{:?},{:?},{:?},{:?}", o.re, o.im, n.re, n.im)
            });
            let _ = writeln!(
                out,
                "{},{},{},{},{:?},{:?},{z}",
                a.new + 1,
                b.new + 1,
                cell(&a.label),
                cell(&b.label),
                d.ds,
                d.f
            );
        }
    }

    pub fn json(&self, new: &Side, old: &Side) -> String {
        let ohms = |z: C64| arr([jnum(z.re), jnum(z.im)]);
        let z = |o: Obj, (old, new): (C64, C64)| o.raw("z_old", ohms(old)).raw("z_new", ohms(new));
        let ports = self.pairs.iter().map(|p| {
            let o = Obj::new().str("name", &p.label);
            o.int("new", p.new + 1).int("old", p.old + 1).finish()
        });
        let left = |v: &[usize]| arr(v.iter().map(|k| (k + 1).to_string()));
        let diffs = self.diffs.iter().take(ROWS).map(|d| {
            let o = Obj::new()
                .str("a", &self.pairs[d.a].label)
                .str("b", &self.pairs[d.b].label);
            let o = o.num("ds", d.ds).num("f", d.f);
            match d.z {
                Some(v) => z(o, v),
                None => o,
            }
            .finish()
        });
        let changes = self.changes.iter().map(|c| {
            let o = Obj::new().str("port", &self.pairs[c.port].label);
            z(o.num("change", c.share).num("f", c.f), c.z).finish()
        });
        let top = &self.diffs[0];
        let mut o = Obj::new()
            .str("format", fs_analysis::FORMAT)
            .str("kind", "sparam-diff")
            .str("source", &new.file)
            .str("against", &old.file)
            .bool("same", self.same())
            .num("limit", self.limit)
            .num("max_ds", top.ds)
            .num("f_max_ds", top.f)
            .str("paired_by", if self.by_name { "name" } else { "number" })
            .raw("ports", arr(ports))
            .raw("only_new", left(&self.left[0]))
            .raw("only_old", left(&self.left[1]))
            .int("points", self.f.len())
            .num("f_min", self.f[0])
            .num("f_max", self.f[self.f.len() - 1]);
        if let Some((k, is_new, error)) = self.between {
            o = o.raw(
                "interpolated",
                Obj::new()
                    .str("file", if is_new { "new" } else { "old" })
                    .int("points", k)
                    .num("error", error)
                    .finish(),
            );
        }
        let how = self.how(new, old);
        let doc = o
            .raw("differences", arr(diffs))
            .raw("impedance", arr(changes))
            .raw("notices", arr(how.iter().map(|n| js(n))))
            .finish();
        doc + "\n"
    }
}
