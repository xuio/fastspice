//! The resistances that `S(0)` stands for, and how well the data tells them.
//!
//! An error `dS` of `S(0)` changes a resistance `R` by `sum (dR/dS_kl) dS_kl`. With independent errors of
//! deviation `s` in all entries its deviation is `s |dR/dS|` (first order). A small impedance between two
//! ports of 50 ohm has `|dR/dS| = 50 ohm`: noise of 1e-4 in the file is 5 mohm.

use crate::C64;
use crate::dense::svd;
use crate::model::ohm;
use crate::nport::NPort;
use crate::rational::{median, noise_profile};

/// The error of `S(0)`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spread {
    /// Deviation of every entry; 0: not known.
    pub noise: f64,
    /// Directions `v` (unit vectors, orthogonal) in which `v^T S(0) v` is the mean of this many samples.
    pub means: Vec<(Vec<f64>, usize)>,
}

/// So many points from the low end tell the noise there.
const NEAR: usize = 64;
/// The uncertainty in the messages: this many deviations.
const DEVIATIONS: f64 = 2.0;
/// A small resistance with an uncertainty above this share of it is worth a warning.
const UNSURE: f64 = 0.2;
/// An uncertainty below this share is not written: the value has four digits.
const DIGITS: f64 = 1e-3;
/// No warning if the value is 0 within an uncertainty below this share of the reference (50 micro-ohm at
/// 50 ohm): a connection without a loss, written with six digits.
const WIRE: f64 = 1e-6;
/// S of an open port says nothing about the resistance: errors of this size, the last digit of many files, or
/// the noise move it by more than the reference. `S11 = 1`, `S21 = 1e-6` would be -50 ohm to ground.
const DIGIT: f64 = 1e-6;

/// How the text of [`uncertain`] starts.
pub const HIDES: &str = "the noise of the data hides";

impl Spread {
    /// The error of a row at 0 Hz: the noise of the points next to it. What the network itself does between
    /// the points does not count as noise ([`noise_profile`]), so fewer than 20 points tell nothing.
    pub fn of_row(net: &NPort) -> Spread {
        let start = usize::from(net.f().first() == Some(&0.0));
        let pp = net.n() * net.n();
        let end = net.f().len().min(start + NEAR);
        let own = noise_profile(&net.f()[start..end], &net.s()[start * pp..end * pp], 1.0);
        let mut per: Vec<f64> = (0..pp)
            .map(|e| {
                let mut v: Vec<f64> = own.iter().skip(e).step_by(pp).copied().collect();
                if v.is_empty() { 0.0 } else { median(&mut v) }
            })
            .collect();
        Spread {
            noise: if pp == 0 { 0.0 } else { median(&mut per) },
            means: Vec::new(),
        }
    }

    /// The error of a value continued from the low end with the measured error `error`
    /// ([`crate::low_end`]): `(4 S1 - S2)/3` has 1.4 times the noise of a point.
    pub fn of_low_end(net: &NPort, error: f64) -> Spread {
        let mut s = Spread::of_row(net);
        s.noise *= 1.4;
        if 0.5 * error > s.noise {
            s.noise = 0.5 * error;
        }
        s
    }

    /// Uncertainty of a value with the gradient `g` (row by row).
    fn uncertainty(&self, g: &[f64]) -> f64 {
        let mut sum = g.iter().map(|x| x * x).sum::<f64>();
        for (v, count) in &self.means {
            let p = v.len();
            let along = (g.iter().enumerate())
                .map(|(e, x)| x * v[e / p] * v[e % p])
                .sum::<f64>();
            sum -= along * along * (1.0 - 1.0 / *count as f64);
        }
        DEVIATIONS * self.noise * if sum > 0.0 { sum.sqrt() } else { 0.0 }
    }
}

/// A resistance with its uncertainty (ohm) and the reference of its ports.
#[derive(Clone, Copy)]
struct Value {
    r: f64,
    off: f64,
    z: f64,
    /// Open within the errors of the data.
    open: bool,
}

impl Value {
    fn new(r: f64, g: &[f64], z: f64, e: &Spread) -> Value {
        let off = e.uncertainty(g);
        let digit = DIGIT * g.iter().map(|x| x * x).sum::<f64>().sqrt();
        let open = r.abs() <= z && (off > z || digit > z);
        Value { r, off, z, open }
    }

    fn small(&self) -> bool {
        self.r.abs() <= self.z && !self.open
    }

    fn unsure(&self) -> bool {
        let wire = self.r.abs() <= self.off && self.off <= WIRE * self.z;
        self.off > UNSURE * self.r.abs() && !wire
    }

    /// `7.763 mohm +- 7.1 mohm`; of a large one that the noise does not tell, what it can be at least.
    fn text(&self) -> String {
        if self.open {
            return "open within the errors of the data".into();
        }
        let r = ohm(self.r);
        if !(self.off > DIGITS * self.r.abs()) || r == "open" {
            return r;
        }
        if self.small() || !self.unsure() {
            return format!("{r} +- {}", short(self.off));
        }
        let g = 1.0 / self.r;
        let most = if g > 0.0 { g } else { 0.0 } + self.off * g * g;
        format!("{r} (the noise allows all above {})", short(1.0 / most))
    }
}

/// Two digits.
fn short(r: f64) -> String {
    let (x, unit) = match r {
        r if r >= 1e6 => (r / 1e6, "Mohm"),
        r if r >= 1e3 => (r / 1e3, "kohm"),
        r if r >= 1.0 => (r, "ohm"),
        r => (r * 1e3, "mohm"),
    };
    match x {
        x if x >= 9.95 => format!("{x:.0} {unit}"),
        x if x >= 0.995 => format!("{x:.1} {unit}"),
        x if x >= 0.0995 => format!("{x:.2} {unit}"),
        x => format!("{x:.1e} {unit}"),
    }
}

/// The resistances `S(0)` stands for: of a one-port, its input resistance; else for each port the
/// resistance to the port it is best connected to,
/// `sqrt(R_i R_j) ((1 + S_ii)(1 + S_jj) - S_ij S_ji) / (2 S_ji)` (`B` of the chain matrix from i to
/// j, all other ports terminated).
pub fn dc_resistances(s0: &[f64], z0: &[f64]) -> Vec<(usize, usize, f64)> {
    let all = between(s0, z0).into_iter();
    all.map(|(i, j, r, _)| (i, j, r)).collect()
}

/// [`dc_resistances`] with their gradients.
fn between(s0: &[f64], z0: &[f64]) -> Vec<(usize, usize, f64, Vec<f64>)> {
    let p = z0.len();
    if p == 1 {
        let d = 1.0 - s0[0];
        let r = z0[0] * (1.0 + s0[0]) / d;
        return vec![(0, 0, r, vec![2.0 * z0[0] / (d * d)])];
    }
    let mut out: Vec<(usize, usize, f64, Vec<f64>)> = Vec::new();
    for i in 0..p {
        let j = partner(p, i, &|i, j| s0[j * p + i].abs());
        let (a, b) = if i < j { (i, j) } else { (j, i) };
        if out.iter().any(|x| (x.0, x.1) == (a, b)) {
            continue;
        }
        let s = |i: usize, j: usize| s0[i * p + j];
        let num = (1.0 + s(a, a)) * (1.0 + s(b, b)) - s(a, b) * s(b, a);
        let den = 2.0 * s(b, a);
        let mut g = vec![0.0; p * p];
        let r = if den == 0.0 {
            f64::INFINITY
        } else {
            let z = (z0[a] * z0[b]).sqrt();
            g[a * p + a] = z * (1.0 + s(b, b)) / den;
            g[b * p + b] = z * (1.0 + s(a, a)) / den;
            g[a * p + b] = -0.5 * z;
            g[b * p + a] = -z * (s(a, b) + 2.0 * num / den) / den;
            z * num / den
        };
        out.push((a, b, r, g));
    }
    out
}

/// The resistance from each port to ground that `S(0)` stands for, all other ports open: `Z_ii` of
/// `Z = 2 (I - S)^-1 - I`. Infinite if the port has no path to ground: then its vector `e_i` has a part in
/// the kernel of `I - S`.
pub fn dc_to_ground(s0: &[f64], z0: &[f64]) -> Vec<f64> {
    let all = to_ground(s0, z0).into_iter();
    all.map(|(r, _)| r).collect()
}

/// [`dc_to_ground`] with the gradients: `dZ = 2 G dS G`, `G = (I - S)^-1`.
fn to_ground(s0: &[f64], z0: &[f64]) -> Vec<(f64, Vec<f64>)> {
    let p = z0.len();
    let mut m: Vec<C64> = s0.iter().map(|x| C64::new(-x, 0.0)).collect();
    for i in 0..p {
        m[i * p + i].re += 1.0;
    }
    let Some(d) = svd(p, &m) else {
        return vec![(f64::NAN, vec![0.0; p * p]); p];
    };
    // entry (i, k) of G
    let of = |i: usize, k: usize| {
        let mut x = 0.0;
        for q in (0..p).filter(|q| d.s[*q] > 1e-11) {
            let (u, v) = (d.u[q * p + k], d.v[q * p + i]);
            x += (v.re * u.re + v.im * u.im) / d.s[q];
        }
        x
    };
    (0..p)
        .map(|i| {
            let mut z = -1.0;
            for q in 0..p {
                let (u, v) = (d.u[q * p + i], d.v[q * p + i]);
                let x = 2.0 * (v.re * u.re + v.im * u.im);
                if d.s[q] > 1e-11 {
                    z += x / d.s[q];
                } else if v.re * v.re + v.im * v.im > 1e-11 {
                    return (f64::INFINITY, vec![0.0; p * p]);
                }
            }
            let row: Vec<f64> = (0..p).map(|k| of(i, k)).collect();
            let col: Vec<f64> = (0..p).map(|k| of(k, i)).collect();
            let g = (row.iter())
                .flat_map(|a| col.iter().map(move |b| 2.0 * z0[i] * a * b))
                .collect();
            (z0[i] * z, g)
        })
        .collect()
}

/// The other port with the largest `size(i, j)`, the lowest number on ties.
pub(crate) fn partner(p: usize, i: usize, size: &dyn Fn(usize, usize) -> f64) -> usize {
    let mut best = if i == 0 { 1 } else { 0 };
    for j in 0..p {
        if j != i && size(i, j) > size(i, best) {
            best = j;
        }
    }
    best
}

/// The resistances of the ports to ground; ports with the same value (to 0.1 %, or within the uncertainty)
/// together, the smallest first, and the ports from 1.
fn grounds(s0: &[f64], z0: &[f64], e: &Spread) -> Vec<(Value, Vec<usize>)> {
    let mut all: Vec<(Value, usize)> = (to_ground(s0, z0).into_iter().enumerate())
        .map(|(i, (r, g))| (Value::new(r, &g, z0[i], e), i + 1))
        .filter(|(v, _)| v.r.abs() < 1e9)
        .collect();
    all.sort_by(|a, b| a.0.r.total_cmp(&b.0.r).then(a.1.cmp(&b.1)));
    let mut groups: Vec<(Value, Vec<usize>)> = Vec::new();
    for (v, i) in all {
        match groups.last_mut() {
            Some((x, of))
                if (v.r - x.r).abs() <= 1e-3 * x.r.abs() || (v.r - x.r).abs() <= x.off =>
            {
                of.push(i);
            }
            _ => groups.push((v, vec![i])),
        }
    }
    for (_, of) in &mut groups {
        of.sort_unstable();
    }
    groups
}

fn ground_name(of: &[usize]) -> String {
    let names: Vec<String> = of.iter().take(4).map(usize::to_string).collect();
    let more = if of.len() > 4 {
        format!(" and {} more", of.len() - 4)
    } else {
        String::new()
    };
    let s = if of.len() > 1 { "s" } else { "" };
    format!("port{s} {}{more} to ground", names.join(", "))
}

/// [`dc_resistances`] with names and uncertainties.
fn pairs(s0: &[f64], z0: &[f64], e: &Spread) -> Vec<(String, Value)> {
    (between(s0, z0).into_iter())
        .map(|(i, j, r, g)| {
            let name = if z0.len() == 1 {
                "port 1".to_string()
            } else {
                format!("port {} to {}", i + 1, j + 1)
            };
            (name, Value::new(r, &g, (z0[i] * z0[j]).sqrt(), e))
        })
        .collect()
}

/// [`dc_resistances`] and [`dc_to_ground`] as text, with the uncertainty that `e` means for them.
pub fn resistances(s0: &[f64], z0: &[f64], e: &Spread) -> String {
    let all = pairs(s0, z0, e);
    let mut v: Vec<String> = (all.iter().take(8))
        .map(|(name, x)| format!("{name}: {}", x.text()))
        .collect();
    if all.len() > 8 {
        v.push(format!("{} more", all.len() - 8));
    }
    if z0.len() > 1 {
        let all = grounds(s0, z0, e);
        if all.is_empty() {
            v.push("nothing to ground".into());
        }
        let some = all.iter().take(4);
        v.extend(some.map(|(x, of)| format!("{}: {}", ground_name(of), x.text())));
        if all.len() > 4 {
            v.push(format!("{} more to ground", all.len() - 4));
        }
    }
    v.join(", ")
}

/// The small resistances of a value from the data that its noise leaves uncertain by more than 20 %, as a
/// warning; `None`: there is none.
pub fn uncertain(s0: &[f64], z0: &[f64], e: &Spread) -> Option<String> {
    if !(e.noise > 0.0) {
        return None;
    }
    let mut bad = pairs(s0, z0, e);
    if z0.len() > 1 {
        let all = grounds(s0, z0, e).into_iter();
        bad.extend(all.map(|(x, of)| (ground_name(&of), x)));
    }
    bad.retain(|(_, x)| x.small() && x.unsure());
    if bad.is_empty() {
        return None;
    }
    let mut v: Vec<String> = (bad.iter().take(4))
        .map(|(name, x)| format!("{name}: {}", x.text()))
        .collect();
    if bad.len() > 4 {
        v.push(format!("{} more", bad.len() - 4));
    }
    Some(format!(
        "{HIDES} how large a small resistance is at 0 Hz: {} (noise {:.1e}). If it matters, dc= sets the \
         value, or use a file with less noise",
        v.join(", "),
        e.noise
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dense::sub;

    /// Noise of deviation 1 (12 uniform values), fixed.
    struct Rnd(u64);

    impl Rnd {
        fn one(&mut self) -> f64 {
            let mut sum = -6.0;
            for _ in 0..12 {
                self.0 = (self.0.wrapping_mul(6_364_136_223_846_793_005)).wrapping_add(1);
                sum += (self.0 >> 11) as f64 / (1u64 << 53) as f64;
            }
            sum
        }
    }

    /// `r` and `l` in series between ports of 50 ohm.
    fn series(r: f64, x: f64) -> [C64; 4] {
        let d = (100.0 + r) * (100.0 + r) + x * x;
        let a = C64::new((r * (100.0 + r) + x * x) / d, 100.0 * x / d);
        let b = sub(C64::new(1.0, 0.0), a);
        [a, b, b, a]
    }

    /// `r` and 1 nH, 0 Hz and `points` from 100 kHz to 1 GHz, six digits.
    fn file(r: f64, points: usize, noise: f64) -> NPort {
        let mut rnd = Rnd(7);
        let mut f = vec![0.0];
        f.extend((0..points).map(|k| {
            1e5 * fs_libm::exp(4.0 * std::f64::consts::LN_10 * k as f64 / (points - 1) as f64)
        }));
        let mut s = Vec::new();
        for f in &f {
            for v in series(r, std::f64::consts::TAU * f * 1e-9) {
                let mut six = |x: f64| ((x + noise * rnd.one()) * 1e6).round() / 1e6;
                s.push(C64::new(six(v.re), if *f > 0.0 { six(v.im) } else { 0.0 }));
            }
        }
        NPort::new(f, vec![50.0; 2], s).unwrap()
    }

    /// The deviation of all resistances over 4000 noisy copies of a network of three ports is the one of the
    /// gradients: 5 ohm from port 1 to 2, 20 ohm from there to port 3, 8 ohm to ground.
    #[test]
    fn the_uncertainty_is_that_of_many_copies() {
        let z0 = [50.0, 25.0, 75.0];
        // conductances: node 2 is the middle
        let y = [
            [0.2, -0.2, 0.0],
            [-0.2, 0.2 + 0.05 + 0.125, -0.05],
            [0.0, -0.05, 0.05],
        ];
        let y: Vec<C64> = (0..9)
            .map(|e| C64::new(y[e / 3][e % 3] * f64::sqrt(z0[e / 3] * z0[e % 3]), 0.0))
            .collect();
        let s: Vec<f64> = (crate::convert::to_s(crate::convert::Kind::Y, &y, &[1.0; 3])
            .unwrap()
            .iter())
        .map(|x| x.re)
        .collect();
        let to = dc_to_ground(&s, &z0);
        for (a, b) in to.iter().zip([13.0, 8.0, 28.0]) {
            assert!((a / b - 1.0).abs() < 1e-9, "{to:?}");
        }
        let noise = 1e-5;
        let e = Spread {
            noise,
            means: Vec::new(),
        };
        let all = |s: &[f64]| -> Vec<f64> {
            let pairs = dc_resistances(s, &z0).into_iter().map(|x| x.2);
            pairs.chain(dc_to_ground(s, &z0)).collect()
        };
        let said: Vec<f64> = (between(&s, &z0).iter().map(|x| e.uncertainty(&x.3)))
            .chain(to_ground(&s, &z0).iter().map(|x| e.uncertainty(&x.1)))
            .collect();
        let right = all(&s);
        let mut sum = vec![0.0; right.len()];
        let mut rnd = Rnd(1);
        for _ in 0..4000 {
            let copy: Vec<f64> = s.iter().map(|x| x + noise * rnd.one()).collect();
            for (sum, (a, b)) in sum.iter_mut().zip(all(&copy).iter().zip(&right)) {
                *sum += (a - b) * (a - b) / 4000.0;
            }
        }
        for (sum, said) in sum.iter().zip(&said) {
            assert!(
                (2.0 * sum.sqrt() / said - 1.0).abs() < 0.05,
                "{sum:e} {said:e}"
            );
        }
    }

    /// 1 mohm in a file with noise 7e-5 is known to 7 mohm. The text says so and there is a warning;
    /// 100 mohm there has the uncertainty in the text only, and without noise there is neither.
    #[test]
    fn noise_hides_a_small_resistance() {
        let of = |net: &NPort| {
            let s0: Vec<f64> = net.at(0).iter().map(|x| x.re).collect();
            let e = Spread::of_row(net);
            (
                resistances(&s0, net.z0(), &e),
                uncertain(&s0, net.z0(), &e),
                e.noise,
            )
        };
        let (text, warning, noise) = of(&file(1e-3, 401, 7e-5));
        assert!((noise / 7e-5 - 1.0).abs() < 0.2, "{noise:e}");
        assert!(text.contains(" mohm +- "), "{text}");
        let warning = warning.unwrap();
        assert!(warning.contains("port 1 to 2: "), "{warning}");
        let (text, warning, _) = of(&file(0.1, 401, 7e-5));
        assert!(text.contains(" mohm +- "), "{text}");
        assert_eq!(warning, None);
        // what noise makes of an open circuit is no value
        let open =
            text.contains("nothing to ground") || text.contains("the noise allows all above");
        assert!(open, "{text}");
        for points in [41, 401] {
            for r in [0.0, 1e-3] {
                let (text, warning, noise) = of(&file(r, points, 0.0));
                assert_eq!(warning, None, "{r} {points}: {text} {noise:e}");
            }
        }
    }

    /// `S11 = S22 = 1` and `S21 = 1e-6`, a capacitor with an error in the last digit, is no part of -50 ohm.
    #[test]
    fn an_open_circuit_has_no_small_resistance() {
        let s = [1.0, 1e-6, 1e-6, 1.0];
        assert!((dc_to_ground(&s, &[50.0; 2])[0] + 50.0).abs() < 1e-3);
        for noise in [0.0, 1e-6, 1e-4] {
            let e = Spread {
                noise,
                means: Vec::new(),
            };
            let text = resistances(&s, &[50.0; 2], &e);
            let right = "ports 1, 2 to ground: open within the errors of the data";
            assert!(text.contains(right), "{text}");
            assert_eq!(uncertain(&s, &[50.0; 2], &e), None);
        }
    }

    /// The mean of `n` samples in a direction has the noise of one over `sqrt(n)`; what is across has all of it.
    #[test]
    fn a_mean_has_less_noise() {
        let half = 0.5f64.sqrt();
        let mut e = Spread {
            noise: 1e-4,
            means: Vec::new(),
        };
        let s = [1e-5, 1.0 - 1e-5, 1.0 - 1e-5, 1e-5];
        let g = between(&s, &[50.0; 2]).remove(0).3;
        let one = e.uncertainty(&g);
        assert!((one / 0.01 - 1.0).abs() < 1e-3, "{one}");
        e.means.push((vec![half, -half], 100));
        let mean = e.uncertainty(&g);
        assert!((mean / 0.001 - 1.0).abs() < 0.01, "{mean}");
    }
}
