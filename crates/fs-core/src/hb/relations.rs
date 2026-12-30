//! Which whole-number combinations of the tones of `.hb` are 0 Hz, `sum d_i f_i = 0` ("relations").
//!
//! The tones are the only inexact numbers here: decimal numbers of the deck or computed from such in
//! a few operations (`{1/3u}`, `{f1+2*df}`), each good to some rounding steps. So one relation
//! alone says little: with large `d` the errors of the tones add up, and 63 f1 - 32 f2 + f3 with
//! f2 = 2 f1 is only another way to write f3 - f1. The question is always asked for ALL relations
//! together: **is there a set of tones, each within [`NEAR`] of the given one, for which every one of
//! them holds exactly?** (Within some more for a number that is itself a rounded one: [`LOOSE`].) The answer that `.hb` gives is then the exact one for those tones.
//! The search goes from small indices to large ones; a relation that needs tones further away than
//! [`FAR`], beside those found already, is none. In between nobody can tell whether two
//! frequencies are meant to be one: that is refused by name, never guessed.
//!
//! The tones closest to the given ones for which some relations hold = least squares of the relative
//! changes (orthogonal projection; Golub, Van Loan, Matrix Computations, ch. 5). A combination is
//! first made as small as the relations allow (rounding to the nearest plane: Babai 1986), so that
//! its own error counts and not that of the way it is written. Residuals are summed with their rounding errors
//! (Ogita, Rump, Oishi 2005).
//!
//! Relations come from the tones alone, never from the orders, a truncation or the cost.

/// Relative changes of the tones that are rounding: four operations of half a step each.
const NEAR: f64 = 2.0 * f64::EPSILON;
/// Beyond this the tones say that the combination is not 0 Hz.
const FAR: f64 = 8.0 * f64::EPSILON;
/// Both are so many times larger for a printed number: 24 steps. The coarsest common way to hand a
/// computed number on is to print 15 digits (`%.15g`: 3333.33333333333 for 10 kHz / 3), up to 22.5
/// steps off. Which tone is one:
/// - a tone whose shortest decimal form has [`DIGITS`] digits or more;
/// - both tones of a relation of two, `m f1 = n f2`: the error of a tone counts once there, however
///   large `m` and `n` are (37.037037037037 is 1000/27, its 15th digit is a 0);
/// - in a relation of more tones those with a factor up to [`FEW`]. One with a larger factor would
///   bring in a multiple of its error: sideband 70 of tones at 100 GHz is not the tone 40 mHz
///   beside it, 100000000070.04 says what it means.
const LOOSE: f64 = 12.0;
const DIGITS: usize = 15;
const FEW: i64 = 8;
/// A sum of large tones that is a small one: what is left over must not be a share of the small one
/// that anybody can see (100 GHz, 13 mHz more, and 12.7 mHz: one line at 13 mHz or two?).
const SEEN: f64 = 1e-6;

/// How exact is this number by itself?
fn slack(f: f64) -> f64 {
    let text = format!("{f:e}");
    let digits = text.split('e').next().unwrap_or("");
    let long = digits.bytes().filter(u8::is_ascii_digit).count() >= DIGITS;
    if long { LOOSE } else { 1.0 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Verdict {
    /// 0 Hz.
    Zero,
    /// 0 Hz or not: the digits of the tones do not tell.
    Unclear,
    Apart,
}

/// `a + b = s + e` exactly.
fn two_sum(a: f64, b: f64) -> (f64, f64) {
    let s = a + b;
    let v = s - a;
    (s, (a - (s - v)) + (b - v))
}

/// `sum k_i f_i`, as if with twice the digits and rounded once.
pub(super) fn dot(k: impl IntoIterator<Item = f64>, f: &[f64]) -> f64 {
    let (mut sum, mut low) = (0.0, 0.0);
    for (k, &f) in k.into_iter().zip(f) {
        let p = k * f;
        let (s, d) = two_sum(sum, p);
        sum = s;
        low += d + fs_libm::fma(k, f, -p);
    }
    sum + low
}

fn times(a: &[f64], b: &[f64]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// The relations found so far.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Relations {
    tones: Vec<f64>,
    /// How far each may move, in units of [`NEAR`]: 1 or [`LOOSE`].
    slack: Vec<f64>,
    /// Whole numbers `d` (none is a combination of the others) with the direction that `d_i f_i s_i`
    /// (`s`: the slack) adds to those before it, length 1.
    rows: Vec<(Vec<i64>, Vec<f64>)>,
    /// Relative changes of the tones that make all of them exact, each in units of its slack.
    moved: Vec<f64>,
}

impl Relations {
    pub fn none(tones: &[f64]) -> Relations {
        Relations {
            tones: tones.to_vec(),
            slack: tones.iter().map(|&f| slack(f)).collect(),
            rows: Vec::new(),
            moved: vec![0.0; tones.len()],
        }
    }

    fn weights(&self, d: &[i64]) -> Vec<f64> {
        (d.iter().zip(self.tones.iter().zip(&self.slack)))
            .map(|(&d, (f, s))| d as f64 * f * s)
            .collect()
    }

    /// `d` less the multiples of the relations that make it smaller; the frequency stays.
    fn smallest(&self, d: &[i64]) -> Vec<i64> {
        let mut d = d.to_vec();
        for (row, along) in self.rows.iter().rev() {
            let times =
                (times(&self.weights(&d), along) / times(&self.weights(row), along)).round() as i64;
            d.iter_mut().zip(row).for_each(|(d, r)| *d -= times * r);
        }
        d
    }

    /// [`Relations::smallest`], or that of a multiple of `d` (0 Hz as `d` is) if nothing but rounding
    /// is left of `d` across the relations: 4 THz - (4 THz + 1 Hz) beside the relation
    /// 2 (4 THz + 1 Hz) - 2 * 4 THz = 2 Hz is half of that, twice it is 2 Hz.
    fn settled(&self, d: &[i64]) -> Vec<i64> {
        (1..=FEW)
            .map(|p| self.smallest(&d.iter().map(|d| p * d).collect::<Vec<i64>>()))
            .find(|d| d.iter().all(|d| *d == 0) || self.with(d).is_some())
            .unwrap_or_else(|| self.smallest(d))
    }

    /// The part of `d_i f_i s_i` across all relations, and the changes of the tones that make `d`
    /// 0 Hz as well. `None`: that part is too small to tell.
    fn with(&self, d: &[i64]) -> Option<(Vec<f64>, Vec<f64>)> {
        let a = self.weights(d);
        let mut across = a.clone();
        // (twice: the first pass leaves the rounding of large parts)
        for _ in 0..2 {
            for (_, along) in &self.rows {
                let t = times(&across, along);
                across.iter_mut().zip(along).for_each(|(a, q)| *a -= t * q);
            }
        }
        let size = times(&across, &across);
        if size <= 1e-20 * times(&a, &a) {
            return None;
        }
        let off = dot(d.iter().map(|&d| d as f64), &self.tones) + times(&a, &self.moved);
        let moved = (self.moved.iter().zip(&across))
            .map(|(m, a)| m - a * off / size)
            .collect();
        let long = size.sqrt();
        across.iter_mut().for_each(|a| *a /= long);
        Some((across, moved))
    }

    /// Is `sum d_i f_i` 0 Hz?
    pub fn judge(&self, d: &[i64]) -> Verdict {
        self.decide(&self.settled(d)).0
    }

    /// The verdict on a settled `d`, and these relations with the slack it was found with if that
    /// is not theirs.
    fn decide(&self, d: &[i64]) -> (Verdict, Option<Relations>) {
        let own = self.within(d);
        if own == Verdict::Zero {
            return (self.told(d), None);
        }
        let Some(more) = self.printed(d) else {
            return (own, None);
        };
        match more.within(d) {
            Verdict::Zero => (more.told(d), Some(more)),
            Verdict::Apart => (own, None),
            Verdict::Unclear => (Verdict::Unclear, None),
        }
    }

    fn within(&self, d: &[i64]) -> Verdict {
        if d.iter().all(|d| *d == 0) {
            return Verdict::Zero;
        }
        let Some((_, moved)) = self.with(d) else {
            return Verdict::Unclear;
        };
        match moved.iter().fold(0.0, |m, x| fs_spec::fmax(m, x.abs())) {
            m if m <= NEAR => Verdict::Zero,
            m if m <= FAR => Verdict::Unclear,
            _ => Verdict::Apart,
        }
    }

    /// `d` is 0 Hz within the slack: does it look like that from its smallest tone, too ([`SEEN`])?
    fn told(&self, d: &[i64]) -> Verdict {
        let parts = || {
            (d.iter().zip(&self.tones))
                .filter(|(d, _)| **d != 0)
                .map(|(d, f)| (*d as f64 * f).abs())
        };
        let off = dot(d.iter().map(|&d| d as f64), &self.tones).abs();
        let least = parts().fold(f64::INFINITY, fs_spec::fmin);
        // what is left over must not be a tone of the card, a part of one or some of them either:
        // 3 * 4 THz + 1.001 Hz - 12000000000001 Hz is 1 mHz, a tone at 1 mHz beside them makes that
        // 0 Hz, not the three alone. (A tone far below what is left over tells nothing.)
        let few = FEW as f64;
        let tone = |&f: &f64| off * few >= f && off <= few * f;
        let near = off <= NEAR * parts().sum::<f64>();
        let far = |&f: &f64| off * few >= f;
        let seen = self.tones.iter().any(tone)
            || !near && (self.tones.iter().any(far) || parts().count() > 2 && off > SEEN * least);
        if !seen {
            Verdict::Zero
        } else {
            Verdict::Unclear
        }
    }

    /// The same relations if the tones of `d` are printed numbers ([`LOOSE`]); `None`: nothing new.
    fn printed(&self, d: &[i64]) -> Option<Relations> {
        let two = d.iter().filter(|d| **d != 0).count() <= 2;
        let slack: Vec<f64> = (d.iter().zip(&self.slack))
            .map(|(&d, &s)| {
                if d != 0 && (two || d.abs() <= FEW) {
                    LOOSE
                } else {
                    s
                }
            })
            .collect();
        if slack == self.slack {
            return None;
        }
        let mut r = Relations {
            slack,
            ..Relations::none(&self.tones)
        };
        self.rows.iter().for_each(|(d, _)| r.push(d.clone()));
        Some(r)
    }

    /// Can `sum d_i f_i`, in floating point `sum`, be 0 Hz at all? `all`: `sum |d_i| f_i`.
    pub fn possible(sum: f64, all: f64) -> bool {
        sum.abs() <= Relations::room(all)
    }

    fn room(all: f64) -> f64 {
        // (twice: the rounding of the two numbers)
        2.0 * FAR * LOOSE * all
    }

    /// `d` holds from now on.
    fn add(&mut self, d: &[i64]) {
        let d = self.settled(d);
        if let (_, Some(more)) = self.decide(&d) {
            *self = more;
        }
        self.push(d);
    }

    fn push(&mut self, d: Vec<i64>) {
        if let Some((along, moved)) = self.with(&d) {
            self.rows.push((d, along));
            self.moved = moved;
        }
    }
}

/// Every vector with `|k_i| <= top_i`, the first axis slowest, until `see` says `false`.
pub(super) fn each(top: &[i64], see: &mut dyn FnMut(&[i64]) -> bool) {
    let mut k: Vec<i64> = top.iter().map(|t| -t).collect();
    loop {
        if !see(&k) {
            return;
        }
        let Some(a) = (0..k.len()).rev().find(|&a| k[a] < top[a]) else {
            return;
        };
        k[a] += 1;
        k[a + 1..]
            .iter_mut()
            .zip(&top[a + 1..])
            .for_each(|(k, t)| *k = -t);
    }
}

/// `d` times the columns of `[tone][column]` from `from` on: all 0 = it follows from the relations
/// that made the columns.
fn columns(w: &[Vec<i64>], d: &[i64]) -> Vec<i64> {
    (0..w.len())
        .map(|c| d.iter().zip(w).map(|(d, w)| d * w[c]).sum())
        .collect()
}

/// Brings `[tone][column]` to the lower echelon form of the row `d` by whole-number column steps
/// from column `from` on: afterwards `d` times the columns behind `from` is 0.
fn clear(w: &mut [Vec<i64>], d: &[i64], from: usize) {
    let n = w.len();
    let mut v = columns(w, d);
    loop {
        // the smallest one that is not 0 reduces the others (Euclid)
        let Some(p) = (from..n).filter(|&c| v[c] != 0).min_by_key(|&c| v[c].abs()) else {
            return;
        };
        let mut done = true;
        for c in (from..n).filter(|&c| c != p) {
            let q = v[c] / v[p];
            if q != 0 {
                v[c] -= q * v[p];
                w.iter_mut().for_each(|w| w[c] -= q * w[p]);
            }
            done &= v[c] == 0;
        }
        if done {
            w.iter_mut().for_each(|w| w.swap(p, from));
            return;
        }
    }
}

/// All relations of the tones with indices up to `top` per tone, and `[tone][axis]`: whole-number
/// axes across them, one less per relation. `Err`: a combination of which nobody can tell.
///
/// `top` limits what is looked for and decides nothing else: a relation beyond it does not make two
/// lines of the set or of its check the same.
pub(super) fn find(tones: &[f64], top: &[i64]) -> Result<(Relations, Vec<Vec<i64>>), Vec<i64>> {
    let n = tones.len();
    let mut r = Relations::none(tones);
    let mut w: Vec<Vec<i64>> = (0..n)
        .map(|i| (0..n).map(|j| i64::from(i == j)).collect())
        .collect();
    let mut found = 0;
    // the tone with the longest axis is not searched but computed
    let last = (0..n).max_by_key(|&i| (top[i], i)).unwrap_or(0);
    let others: Vec<usize> = (0..n).filter(|&i| i != last).collect();
    let longest = top.iter().fold(0, |a, &t| a.max(t));
    let (mut inner, mut outer) = (0, 1);
    // boxes around 0, each twice the one before
    while n > 1 && found + 1 < n && inner < longest {
        let within: Vec<i64> = others.iter().map(|&i| top[i].min(outer)).collect();
        let most = top[last].min(outer);
        let mut open: Vec<Vec<i64>> = Vec::new();
        each(&within, &mut |k| {
            // one of `d` and `-d`; the second half of the box holds the negatives of the first
            if k.iter().all(|v| *v == 0) {
                return false;
            }
            let (mut sum, mut all) = (0.0, 0.0);
            for (&k, &i) in k.iter().zip(&others) {
                let f = k as f64 * tones[i];
                sum += f;
                all += f.abs();
            }
            // every factor of the last tone that can make it 0 Hz: more than one where that tone is
            // smaller than the rounding of the others
            let most = most as f64;
            let room = Relations::room(all + most * tones[last]);
            let from = fs_spec::fmax(((-sum - room) / tones[last]).ceil(), -most);
            let to = fs_spec::fmin(((-sum + room) / tones[last]).floor(), most);
            let mut q = from;
            while q <= to {
                let f = q * tones[last];
                let mut d = vec![0; n];
                others.iter().zip(k).for_each(|(&i, &k)| d[i] = k);
                d[last] = q as i64;
                q += 1.0;
                let new = d.iter().any(|d| d.abs() > inner)
                    && Relations::possible(sum + f, all + f.abs())
                    && columns(&w, &d)[found..].iter().any(|v| *v != 0);
                if new && r.judge(&d) != Verdict::Apart {
                    open.push(d);
                }
            }
            true
        });
        // the simplest first; a second look at what the others leave open
        open.sort_by_cached_key(|d| (d.iter().map(|d| d.abs()).sum::<i64>(), d.clone()));
        for again in [false, true] {
            for d in &open {
                if columns(&w, d)[found..].iter().all(|v| *v == 0) {
                    continue;
                }
                match r.judge(d) {
                    Verdict::Zero => {
                        r.add(d);
                        clear(&mut w, d, found);
                        found += 1;
                    }
                    Verdict::Unclear if again => return Err(d.clone()),
                    _ => {}
                }
            }
        }
        (inner, outer) = (outer, 2 * outer);
    }
    let axes = w.iter().map(|w| w[found..].to_vec()).collect();
    Ok((r, axes))
}
