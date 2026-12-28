//! Closed-form circuits with known budget and worst case, and the numbers of the arithmetic.

use std::collections::HashMap;

use super::budget::{self, Budget, Limits};
use super::dist::{Change, Dist, Model, Quantity, nearest};
use super::interval::{Verdict, better, boards_needed, clopper_pearson, mean_difference, verdict};
use super::worst::{Axis, Point, STARTS, Search, Seen, sign_corner};

// ---- circuits --------------------------------------------------------------------------------

type Circuit = (Vec<f64>, Vec<f64>, fn(&[f64]) -> f64);

fn divider() -> Circuit {
    let f = |x: &[f64]| x[0] * x[2] / (x[1] + x[2]);
    (vec![5.0, 1e4, 1e4], vec![0.02, 0.01, 0.01], f)
}

fn rc() -> Circuit {
    let f = |x: &[f64]| 1.0 / (2.0 * std::f64::consts::PI * x[0] * x[1]);
    (vec![1e3, 1e-7], vec![0.01, 0.1], f)
}

fn db(re: f64, im: f64) -> f64 {
    20.0 * fs_libm::log10(fs_libm::hypot(re, im))
}

/// Band-pass with multiple feedback, |H| in dB at 1 kHz; R1 R2 R3 C1 C2.
fn band_pass(x: &[f64]) -> f64 {
    let w = 2.0 * std::f64::consts::PI * 1000.0;
    let (r1, r2, r3, c1, c2) = (x[0], x[1], x[2], x[3], x[4]);
    // -(s/(R1 C1)) / (s^2 + s (1/C1 + 1/C2)/R3 + (1/R1 + 1/R2)/(R3 C1 C2)), s = jw
    let num = w / (r1 * c1);
    let re = (1.0 / r1 + 1.0 / r2) / (r3 * c1 * c2) - w * w;
    let im = w * (1.0 / c1 + 1.0 / c2) / r3;
    20.0 * fs_libm::log10(num) - db(re, im)
}

/// Q = 10 at 1 kHz, gain 1.
fn band_pass_parts() -> (Vec<f64>, Vec<f64>) {
    let (c, q) = (1e-8, 10.0);
    let r3 = 2.0 * q / (2.0 * std::f64::consts::PI * 1000.0 * c);
    let r1 = r3 / 2.0;
    let r2 = r1 / (2.0 * q * q - 1.0);
    (vec![r1, r2, r3, c, c], vec![0.01, 0.01, 0.01, 0.05, 0.05])
}

fn one_band_pass() -> Circuit {
    let (n, t) = band_pass_parts();
    (n, t, band_pass)
}

fn two_band_passes() -> Circuit {
    let (n, t) = band_pass_parts();
    let f = |x: &[f64]| band_pass(&x[..5]) + band_pass(&x[5..]);
    (n.repeat(2), t.repeat(2), f)
}

/// Fifth-order LC low-pass between two resistors, |H| in dB at 0.95 of the corner.
fn ladder() -> Circuit {
    fn f(x: &[f64]) -> f64 {
        type C = (f64, f64);
        let mul = |a: C, b: C| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        let add = |a: C, b: C| (a.0 + b.0, a.1 + b.1);
        // voltage and current at the load, back to the source
        let mut v: C = (1.0, 0.0);
        let mut i: C = (1.0 / x[6], 0.0);
        for k in (1..6).rev() {
            let z = (0.0, 0.95 * x[k]);
            if k % 2 == 1 {
                i = add(i, mul(v, z));
            } else {
                v = add(v, mul(i, z));
            }
        }
        let s = add(v, mul(i, (x[0], 0.0)));
        20.0 * fs_libm::log10(2.0) - db(s.0, s.1)
    }
    (
        vec![1.0, 1.7058, 1.2296, 2.5408, 1.2296, 1.7058, 1.0],
        vec![0.01, 0.05, 0.1, 0.05, 0.1, 0.05, 0.01],
        f,
    )
}

/// The study's own way from deviations to a result.
struct Lab {
    m: Model,
    nominal: Vec<f64>,
    f: fn(&[f64]) -> f64,
}

impl Lab {
    fn new((nominal, tol, f): Circuit, dist: Dist) -> Lab {
        let mut m = Model::default();
        for (i, t) in tol.iter().enumerate() {
            let name = format!("p{i}");
            m.part(
                &name.clone(),
                false,
                Quantity {
                    name,
                    lo: -t,
                    hi: *t,
                    dist,
                },
            );
        }
        Lab { m, nominal, f }
    }
    fn run(&self, dev: &[f64]) -> f64 {
        let mut x = self.nominal.clone();
        for (t, c) in self.m.changes(dev) {
            let i: usize = t[1..].parse().unwrap();
            match c {
                Change::Scale(k) => x[i] *= k,
                Change::Add(d) => x[i] += d,
            }
        }
        (self.f)(&x)
    }
    fn at(&self, p: &[i8]) -> f64 {
        let d: Vec<f64> = (self.m.quantities.iter().zip(p))
            .map(|(q, l)| q.level(*l))
            .collect();
        self.run(&d)
    }
    fn limits(&self) -> Vec<Limits> {
        let n = self.m.quantities.len();
        (0..n)
            .map(|i| {
                let mut p = vec![0; n];
                p[i] = -1;
                let at_lo = Some(self.at(&p));
                p[i] = 1;
                let q = &self.m.quantities[i];
                Limits {
                    lo: q.lo,
                    hi: q.hi,
                    at_lo,
                    at_hi: Some(self.at(&p)),
                }
            })
            .collect()
    }
    fn nominal(&self) -> f64 {
        self.run(&vec![0.0; self.m.quantities.len()])
    }
    fn budget(&self, seed: u64, n: u64) -> Budget {
        let boards: Vec<Vec<f64>> = (1..=n).map(|b| self.m.board(seed, b)).collect();
        let results: Vec<Option<f64>> = boards.iter().map(|b| Some(self.run(b))).collect();
        budget::budget(&budget::Input {
            nominal: self.nominal(),
            limits: &self.limits(),
            noise: &[],
            boards: &boards,
            results: &results,
        })
    }
    /// (value found, runs)
    fn worst(&self, maximize: bool, seed: u64, starts: usize) -> (f64, usize) {
        let mut known: HashMap<Point, f64> = HashMap::new();
        let mut s = Search::new(&self.axes(), self.nominal(), maximize, 0.0, seed, starts);
        loop {
            let need = s.step(&|p| known.get(p).map_or(Seen::Unknown, |v| Seen::Value(*v)));
            if need.is_empty() {
                break;
            }
            for p in need {
                let v = self.at(&p);
                assert!(known.insert(p, v).is_none(), "asked for twice");
            }
        }
        let best = known
            .values()
            .copied()
            .reduce(|a, b| if (b > a) == maximize { b } else { a });
        (best.unwrap(), known.len())
    }
    fn axes(&self) -> Vec<Axis> {
        (self.m.quantities.iter().zip(self.limits()))
            .map(|(q, l)| Axis {
                name: q.name.clone(),
                lo: q.lo != 0.0,
                hi: q.hi != 0.0,
                at_lo: l.at_lo,
                at_hi: l.at_hi,
                idle: false,
            })
            .collect()
    }
    fn corner(&self, maximize: bool) -> f64 {
        self.at(&sign_corner(&self.axes(), self.nominal(), maximize))
    }
    /// The extreme over all 3^n levels.
    fn truth(&self, maximize: bool) -> f64 {
        let n = self.m.quantities.len();
        let mut p = vec![-1i8; n];
        let mut best = self.at(&p);
        'all: loop {
            for x in p.iter_mut() {
                *x += 1;
                if *x < 2 {
                    let v = self.at(&p);
                    if (v > best) == maximize && v != best {
                        best = v;
                    }
                    continue 'all;
                }
                *x = -1;
            }
            return best;
        }
    }
}

fn close(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} {b}");
}

// ---- draws and distributions -----------------------------------------------------------------

fn quantity(lo: f64, hi: f64, dist: Dist) -> Quantity {
    Quantity {
        name: "r1".into(),
        lo,
        hi,
        dist,
    }
}

#[test]
fn a_board_does_not_depend_on_the_other_parts() {
    // python: k = int.from_bytes(hashlib.sha256(b"fs-draw-1|1|r1|517").digest()[:8], "big") >> 12
    //         (2 * (k + 0.5) / 2**52 - 1) * 0.01
    let q = quantity(-0.01, 0.01, Dist::Uniform);
    assert_eq!(q.draw(1, 517), -0.0055029425149974625);
    let mut a = Model::default();
    a.part("R1", false, q.clone());
    let mut b = Model::default();
    b.group("a", &["R7".into(), "R8".into()], 0.01, 0.001, Dist::Uniform)
        .unwrap();
    b.part("R1", false, q);
    for n in [1, 2, 517] {
        assert_eq!(a.board(1, n)[0], *b.board(1, n).last().unwrap());
        assert_ne!(a.board(1, n), a.board(2, n));
    }
}

#[test]
fn values_stay_between_the_limits() {
    let normal = |sigma| Dist::Normal { sigma };
    // (limits, distribution, mean, sigma); a cut normal is narrower than its sigma
    for (lo, hi, dist, mean, sigma) in [
        (-0.01, 0.01, Dist::Uniform, 0.0, 0.01 / 3f64.sqrt()),
        (-0.2, 0.8, Dist::Uniform, 0.3, 0.5 / 3f64.sqrt()),
        (-0.03, 0.03, normal(None), 0.0, 0.01 * 0.98658),
        (-0.03, 0.03, normal(Some(1.0)), 0.0, 0.03 / 3f64.sqrt()),
        (0.0, 0.06, normal(None), 0.03, 0.01 * 0.98658),
        (-0.01, 0.01, Dist::Corner, 0.0, 0.01),
    ] {
        let q = quantity(lo, hi, dist);
        let v: Vec<f64> = (1..=4000).map(|b| q.draw(1, b)).collect();
        assert!(v.iter().all(|x| *x >= lo && *x <= hi), "{q:?}");
        let m = v.iter().sum::<f64>() / v.len() as f64;
        let s = budget::variance(v.iter().copied()).sqrt();
        close(m, mean, 0.05 * sigma);
        close(s, sigma, 0.03 * sigma);
        // grows with u, and the middle is the middle
        close(
            q.at(0.5 - 1e-9),
            if dist == Dist::Corner { lo } else { mean },
            1e-9,
        );
        assert!(q.at(0.1) <= q.at(0.2) && q.at(0.8) <= q.at(0.9));
        assert!(q.at(1e-16) >= lo && q.at(1.0 - 1e-16) <= hi);
    }
}

#[test]
fn matched_parts_keep_both_limits() {
    let mut m = Model::default();
    let parts = ["R1".to_string(), "R2".to_string()];
    m.group("Divider", &parts, 0.01, 0.001, Dist::Corner)
        .unwrap();
    let mut top = (0.0f64, 0.0f64);
    for b in 1..=200 {
        let d = m.board(1, b);
        let v: Vec<f64> = (m.changes(&d).iter())
            .map(|(_, c)| match c {
                Change::Scale(k) => *k,
                Change::Add(_) => panic!(),
            })
            .collect();
        for x in &v {
            assert!((x - 1.0).abs() <= 0.01 + 1e-15, "{x}");
        }
        let r = if v[0] > v[1] {
            v[0] / v[1]
        } else {
            v[1] / v[0]
        };
        assert!(r - 1.0 <= 0.001 + 1e-15, "{r}");
        top = (top.0.max_(v[0] - 1.0), top.1.max_(r - 1.0));
    }
    // both limits are reached
    close(top.0, 0.01, 1e-14);
    close(top.1, 0.001, 1e-14);
    assert_eq!(m.quantities[0].name, "[group.divider]");
    for (tol, ratio) in [(0.0, 0.0), (1.0, 0.1), (0.01, 0.03), (0.01, -0.1)] {
        assert!(m.group("x", &parts, tol, ratio, Dist::Uniform).is_err());
    }
}

trait Max {
    fn max_(self, o: f64) -> f64;
}
impl Max for f64 {
    fn max_(self, o: f64) -> f64 {
        if o > self { o } else { self }
    }
}

#[test]
fn nothing_changed_means_no_change() {
    let mut m = Model::default();
    m.part("R1", false, quantity(-0.01, 0.01, Dist::Uniform));
    m.part("Vos", true, quantity(-2e-3, 2e-3, Dist::Uniform));
    assert!(m.changes(&[0.0, 0.0]).is_empty());
    assert_eq!(m.changes(&[0.0, 1e-3]), [("Vos", Change::Add(1e-3))]);
    assert_eq!(m.changes(&[0.01, 0.0]), [("R1", Change::Scale(1.01))]);
}

#[test]
fn nearest_preferred_value() {
    let e6 = [100, 150, 220, 330, 470, 680];
    for (v, want) in [
        (4.7e-9, 4.7e-9),
        (9.9, 10.0),
        (0.0083, 0.01),
        (0.0082, 0.0068),
        (8.3e3, 1e4),
        (1200.0, 1000.0),
        (1230.0, 1500.0),
        (-2.0, -2.2),
    ] {
        assert_eq!(nearest(&e6, v), want, "{v}");
    }
}

// ---- interval --------------------------------------------------------------------------------

#[test]
fn yield_interval() {
    // checked with the closed form for n of n, and an independent sum in Python for the others
    for (k, n, lo, hi) in [
        (1000, 1000, 0.996318, 1.0),
        (100, 100, 0.963783, 1.0),
        (997, 1000, 0.991258, 0.999381),
        (950, 1000, 0.934610, 0.962665),
        (0, 10, 0.0, 0.308497),
        (5, 10, 0.187086, 0.812914),
    ] {
        let (a, b) = clopper_pearson(k, n);
        close(a, lo, 1e-6);
        close(b, hi, 1e-6);
    }
    assert_eq!(clopper_pearson(0, 0), (0.0, 1.0));
    // large counts neither overflow nor take long
    let (a, b) = clopper_pearson(999_000, 1_000_000);
    assert!(
        a > 0.99893 && a < 0.999 && b > 0.999 && b < 0.99907,
        "{a} {b}"
    );
}

#[test]
fn the_number_of_boards_decides() {
    for (y, n) in [(0.9, 36), (0.99, 368), (0.999, 3688)] {
        assert_eq!(boards_needed(y), Some(n));
        assert_eq!(verdict(n, n, y), Verdict::Met);
        assert_eq!(verdict(n - 1, n - 1, y), Verdict::Undecided);
    }
    assert_eq!(boards_needed(1.0), None);
    assert_eq!(verdict(900, 1000, 0.99), Verdict::Missed);
    assert_eq!(verdict(1000, 1000, 1.0), Verdict::Undecided);
}

// ---- budget ----------------------------------------------------------------------------------

#[test]
fn shares_of_circuits_with_independent_parts() {
    // tolerances 2 % and twice 1 % with half the weight; the squares are 16 : 1 : 1
    let b = Lab::new(divider(), Dist::Uniform).budget(1, 2000);
    for (l, want) in b.lines.iter().zip([0.889, 0.0556, 0.0556]) {
        close(l.share.unwrap(), want, 0.01);
        assert!(!l.same_side && !l.below_noise);
    }
    assert!(b.explained.unwrap() > 0.9998 && !b.incomplete());
    assert_eq!(b.ranking()[0], 0);
    close(b.lines[0].at_hi.unwrap(), 0.05, 1e-12);

    let b = Lab::new(rc(), Dist::Uniform).budget(1, 2000);
    close(b.lines[0].share.unwrap(), 0.01, 0.002);
    assert!(b.explained.unwrap() > 0.999);
    assert_eq!(b.ranking(), [1, 0]);
}

#[test]
fn parts_that_act_together_are_admitted() {
    // several seeds: 0.29 +- 0.04 over 1,000 boards
    for seed in 1..=5 {
        let b = Lab::new(one_band_pass(), Dist::Uniform).budget(seed, 1000);
        close(b.explained.unwrap(), 0.29, 0.12);
        assert!(b.incomplete());
        assert!(b.lines[3].same_side && b.lines[4].same_side);
    }
}

#[test]
fn freezing_a_part_finds_what_the_ranking_misses() {
    let l = Lab::new(one_band_pass(), Dist::Uniform);
    let boards: Vec<Vec<f64>> = (1..=300).map(|b| l.m.board(1, b)).collect();
    let run = |freeze: usize| -> Vec<Option<f64>> {
        (boards.iter())
            .map(|b| {
                let mut b = b.clone();
                if freeze < b.len() {
                    b[freeze] = 0.0;
                }
                Some(l.run(&b))
            })
            .collect()
    };
    let all = run(usize::MAX);
    let drop: Vec<f64> = (0..5)
        .map(|q| budget::frozen(&all, &run(q)).unwrap())
        .collect();
    // together more than 100 %
    close(drop[3], 0.73, 0.1);
    close(drop[4], 0.75, 0.1);
    assert!(drop[..3].iter().all(|d| *d < 0.3), "{drop:?}");
}

#[test]
fn noise_failed_limits_and_useless_percentages() {
    let l = |a, b| Limits {
        lo: -1.0,
        hi: 1.0,
        at_lo: a,
        at_hi: b,
    };
    let boards: Vec<Vec<f64>> = (0..50)
        .map(|i| vec![f64::from(i % 7) / 7.0, f64::from(i % 5) / 5.0, 0.3])
        .collect();
    let limits = [
        l(Some(9.0), Some(11.0)),
        l(Some(10.02), Some(9.99)),
        l(Some(9.5), None),
    ];
    let line = |b: &Vec<f64>| Some(10.0 + b[0]);
    let input = |results| budget::Input {
        nominal: 10.0,
        limits: &limits,
        noise: &[Some(10.01), None, Some(9.995)],
        boards: &boards,
        results,
    };
    let results: Vec<Option<f64>> = boards.iter().map(line).collect();
    let b = budget::budget(&input(&results));
    close(b.noise, 0.01, 1e-12);
    assert!(b.lines[1].below_noise && b.lines[1].share.is_none());
    // one limit failed: a line through the other, and it is not called small
    assert!(!b.lines[2].below_noise && b.lines[2].at_hi.is_none());
    close(b.explained.unwrap(), 1.0, 1e-12);
    assert_eq!(b.ranking(), [0, 2]);

    // results that go against the prediction: no percentages at all
    let against: Vec<Option<f64>> = boards.iter().map(|b| Some(10.0 - b[0])).collect();
    let b = budget::budget(&input(&against));
    assert!(b.explained.unwrap() < 0.0);
    assert!(b.lines.iter().all(|l| l.share.is_none()));
    // no boards: the budget stands, how much it explains is unknown
    let b = budget::budget(&input(&vec![None; 50]));
    assert_eq!((b.explained, b.boards), (None, 0));
    assert!(b.lines[0].share.is_some());
}

// ---- worst case ------------------------------------------------------------------------------

#[test]
fn the_corner_alone_is_not_safe() {
    let l = Lab::new(one_band_pass(), Dist::Uniform);
    close(l.corner(false), -0.83, 0.01);
    // five quantities: all 243 combinations
    let (v, runs) = l.worst(false, 1, STARTS);
    close(v, -4.16, 0.01);
    assert_eq!((v, runs), (l.truth(false), 243));
    // the quick search
    let (quick, runs) = l.worst(false, 1, 1);
    assert!(quick <= l.corner(false) && runs < 50, "{quick} {runs}");

    let l = Lab::new(rc(), Dist::Uniform);
    close(l.worst(true, 1, STARTS).0, 1786.3, 0.05);
    close(l.worst(false, 1, STARTS).0, 1432.5, 0.05);
}

#[test]
fn the_search_finds_the_extreme_of_larger_circuits() {
    let l = Lab::new(two_band_passes(), Dist::Uniform);
    let truth = l.truth(false);
    close(truth, -8.32, 0.01);
    close(l.corner(false), -1.67, 0.01);
    for seed in 1..=10 {
        let (v, runs) = l.worst(false, seed, STARTS);
        assert_eq!(v, truth, "seed {seed}");
        assert!(runs < 500, "{runs}");
    }
    let l = Lab::new(ladder(), Dist::Uniform);
    let (v, runs) = l.worst(false, 1, STARTS);
    assert_eq!(v, l.truth(false));
    assert!(runs < 300, "{runs}");
    // five of its parts at nominal: no corner reaches it, the passes from the best corners do
    assert_eq!(l.worst(true, 1, STARTS).0, l.truth(true));
    assert!(l.corner(true) < -0.9);
}

#[test]
fn failed_points_and_one_sided_limits() {
    // the upper corner of quantity 0 never gives a value; quantity 1 has an upper limit only
    let axis = |lo, name: &str| Axis {
        name: name.into(),
        lo,
        hi: true,
        at_lo: Some(-1.0),
        at_hi: Some(1.0),
        idle: name == "c",
    };
    let axes: Vec<Axis> = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l"]
        .iter()
        .map(|n| axis(*n != "b", n))
        .collect();
    let mut s = Search::new(&axes, 0.0, true, 0.0, 1, STARTS);
    let mut known: HashMap<Point, Seen> = HashMap::new();
    loop {
        let need = s.step(&|p| known.get(p).copied().unwrap_or(Seen::Unknown));
        if need.is_empty() {
            break;
        }
        for p in need {
            assert!(p[1] >= 0 && p[2] == 0, "{p:?}");
            let v = p.iter().map(|x| f64::from(*x)).sum();
            let v = if p[0] == 1 {
                Seen::NoValue
            } else {
                Seen::Value(v)
            };
            known.insert(p, v);
        }
    }
    let best = known.values().filter_map(|v| match v {
        Seen::Value(v) => Some(*v),
        _ => None,
    });
    assert_eq!(best.fold(-99.0, f64::max_), 10.0);
}

#[test]
fn two_versions_of_the_same_boards() {
    use std::cmp::Ordering;
    // n - 1 degrees of freedom; t from the usual tables
    for (n, t) in [
        (6, 2.570582),
        (11, 2.228139),
        (31, 2.042272),
        (1001, 1.962339),
    ] {
        // mean 1, and a sum of squares that makes the error of the mean 1
        let h = ((n * (n - 1)) as f64 / 2.0).sqrt();
        let mut d = vec![1.0; n];
        (d[0], d[1]) = (1.0 - h, 1.0 + h);
        let m = mean_difference(&d).unwrap();
        let (lo, hi) = m.interval.unwrap();
        assert!((m.mean - 1.0).abs() < 1e-12 && m.boards == n);
        assert!((hi - 1.0 - t).abs() < 2e-3 * t, "{n}: {hi}");
        assert!((lo + hi - 2.0).abs() < 1e-12);
    }
    assert_eq!(mean_difference(&[]), None);
    assert_eq!(mean_difference(&[1.0; 5]).unwrap().interval, None);
    // 0 against 5: 2 * 0.5^5 = 6.25 %; against 6: 3.1 %
    assert_eq!(better(0, 5), None);
    assert_eq!(better(0, 6), Some(Ordering::Less));
    assert_eq!(better(6, 0), Some(Ordering::Greater));
    assert_eq!((better(0, 0), better(30, 30)), (None, None));
}
