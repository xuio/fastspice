//! Tests of the fit and the passivity correction on self-made networks with exact answers.

use crate::dense::{Lu, ZERO, abs, div, largest_singular_value, mul, norm, scale, sub, svd};
use crate::linalg::dot;
use crate::model::*;
use crate::rational::{self, Rational, Samples};
use crate::{C64, NPort, passive};

/// Reproducible numbers in -1..1.
struct Rnd(u64);
impl Rnd {
    fn u(&mut self) -> f64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 52) as f64 - 1.0
    }
    /// About normal: deviation 1.
    fn n(&mut self) -> f64 {
        let s: f64 = (0..12).map(|_| self.u()).sum();
        0.5 * s
    }
}

/// Elements between nodes; 0 = ground. The ports are the nodes `1..=P` against ground.
#[derive(Clone, Copy)]
enum E {
    R(usize, usize, f64),
    L(usize, usize, f64),
    C(usize, usize, f64),
    /// Current `g v(3)` from node 1 to node 2 through the source.
    G(usize, usize, usize, f64),
    /// Lossless line: nodes, impedance, delay.
    T(usize, usize, f64, f64),
    /// Mutual inductance between two of the inductors, counted from 0.
    K(usize, usize, f64),
}
use E::*;

/// S of the network in 50 ohm, from its node equations with the ports terminated.
fn exact(els: &[E], p: usize, f: &[f64]) -> Vec<C64> {
    let mut n = 0;
    for e in els {
        let (a, b) = match *e {
            R(a, b, _) | L(a, b, _) | C(a, b, _) | G(a, b, _, _) | T(a, b, _, _) => (a, b),
            K(..) => continue,
        };
        n = usize::max(n, usize::max(a, b));
    }
    // one more unknown per inductor: its current
    let nodes = n;
    n += els.iter().filter(|e| matches!(e, L(..))).count();
    let mut out = Vec::new();
    for f in f {
        let w = std::f64::consts::TAU * f;
        let mut m = vec![ZERO; n * n];
        let mut put = |i: usize, j: usize, re: f64, im: f64| {
            if i > 0 && j > 0 {
                let x = &mut m[(i - 1) * n + j - 1];
                *x = C64::new(x.re + re, x.im + im);
            }
        };
        let mut branch = nodes;
        for e in els {
            let mut both = |a: usize, b: usize, re: f64, im: f64| {
                put(a, a, re, im);
                put(b, b, re, im);
                put(a, b, -re, -im);
                put(b, a, -re, -im);
            };
            match *e {
                R(a, b, r) => both(a, b, 1.0 / r, 0.0),
                C(a, b, c) => both(a, b, 0.0, w * c),
                L(a, b, l) => {
                    branch += 1;
                    put(a, branch, 1.0, 0.0);
                    put(b, branch, -1.0, 0.0);
                    put(branch, a, 1.0, 0.0);
                    put(branch, b, -1.0, 0.0);
                    put(branch, branch, 0.0, -w * l);
                }
                G(a, b, c, g) => {
                    put(a, c, g, 0.0);
                    put(b, c, -g, 0.0);
                }
                K(a, b, l) => {
                    put(nodes + 1 + a, nodes + 1 + b, 0.0, -w * l);
                    put(nodes + 1 + b, nodes + 1 + a, 0.0, -w * l);
                }
                T(a, b, z, td) => {
                    let mut th = w * td;
                    if fs_libm::sin(th).abs() < 1e-7 {
                        th += 1e-7;
                    }
                    let (s, c) = fs_libm::sincos(th);
                    put(a, a, 0.0, -c / (s * z));
                    put(b, b, 0.0, -c / (s * z));
                    put(a, b, 0.0, 1.0 / (s * z));
                    put(b, a, 0.0, 1.0 / (s * z));
                }
            }
        }
        for i in 1..=p {
            put(i, i, 0.02, 0.0);
        }
        // unit incident wave at port j: V_i = delta_ij + S_ij
        let mut b = vec![ZERO; n * n];
        for j in 0..p {
            b[j * n + j].re = 0.04;
        }
        let mut b2 = b;
        crate::dense::equilibrate_rows(n, &mut m, &mut b2);
        let x = Lu::new(n, &m).expect("regular").solve(&b2);
        for i in 0..p {
            for j in 0..p {
                let v = x[i * n + j];
                out.push(C64::new(v.re - if i == j { 1.0 } else { 0.0 }, v.im));
            }
        }
    }
    out
}

fn linear(top: f64, points: usize) -> Vec<f64> {
    (0..points)
        .map(|k| top * k as f64 / (points - 1) as f64)
        .collect()
}

/// `k` coupled lanes of six sections.
fn lanes(k: usize) -> Vec<E> {
    let mut els = Vec::new();
    let mut next = 2 * k;
    let mut cur: Vec<usize> = (1..=k).collect();
    for _ in 0..6 {
        let to: Vec<usize> = (0..k).map(|q| next + 1 + q).collect();
        next += k;
        for q in 0..k {
            next += 1;
            els.push(L(cur[q], next, (0.6 + 0.05 * q as f64) * 1e-9));
            els.push(R(next, to[q], 0.15));
            els.push(C(to[q], 0, 0.22e-12));
            if q > 0 {
                els.push(C(to[q - 1], to[q], 0.03e-12));
            }
        }
        cur = to;
    }
    for (q, a) in cur.iter().enumerate() {
        els.push(R(*a, k + 1 + q, 0.1));
    }
    els
}

/// `m` lanes of a package, almost without loss: pad, bond wire, trace, ball; coupled wires and pads.
fn package(m: usize) -> Vec<E> {
    let mut els = Vec::new();
    let mut wire = Vec::new();
    for i in 0..m {
        let (a, b, q) = (i + 1, m + i + 1, (i % 4) as f64);
        let n = 2 * m + 4 * i;
        wire.push((0.9 + 0.1 * q) * 1e-9);
        els.extend([
            C(a, 0, 0.3e-12),
            R(a, n + 1, 0.05),
            // the inductors 2 i and 2 i + 1
            L(n + 1, n + 2, wire[i]),
            T(n + 2, n + 3, 45.0 + 3.0 * q, (25.0 + 5.0 * q) * 1e-12),
            R(n + 3, n + 4, 0.1),
            L(n + 4, b, 0.3e-9),
            C(b, 0, 0.3e-12),
        ]);
        if i > 0 {
            els.push(C(a - 1, a, 0.05e-12));
        }
        for (d, k) in [(1, 0.35), (2, 0.15)] {
            if i >= d {
                els.push(K(2 * (i - d), 2 * i, k * (wire[i - d] * wire[i]).sqrt()));
            }
        }
    }
    els
}

/// Elements, ports and frequencies of a named network.
fn network(name: &str) -> (Vec<E>, usize, Vec<f64>) {
    let lossy = vec![
        R(1, 3, 2.0),
        T(3, 4, 60.0, 0.5e-9),
        R(4, 5, 3.0),
        C(5, 0, 0.4e-12),
        T(5, 6, 45.0, 0.5e-9),
        R(6, 2, 2.0),
        R(5, 0, 2e3),
    ];
    match name {
        "line_match" => (vec![T(1, 2, 50.0, 1e-9)], 2, linear(5e9, 401)),
        "line_mism" => (vec![T(1, 2, 75.0, 1e-9)], 2, linear(5e9, 401)),
        "line_long" => (vec![T(1, 2, 50.0, 60e-9)], 2, linear(5e9, 401)),
        "line_loss" => (lossy, 2, linear(5e9, 401)),
        "blockcap" => {
            let mut e = lossy;
            e[0] = R(1, 7, 2.0);
            e.extend([C(7, 3, 100e-9), R(7, 3, 1e9)]);
            (e, 2, linear(5e9, 401))
        }
        "ladder" => {
            let mut e = Vec::new();
            let mut a = 1;
            for i in 0..5 {
                let (m, b) = (3 + 2 * i, 4 + 2 * i);
                e.extend([R(a, m, 0.5), L(m, b, 2.5e-9), C(b, 0, 1e-12)]);
                a = b;
            }
            e.push(R(a, 2, 0.5));
            (e, 2, linear(5e9, 401))
        }
        "connector" => (
            vec![
                L(1, 3, 0.6e-9),
                C(3, 0, 0.2e-12),
                T(3, 4, 48.0, 0.1e-9),
                C(4, 0, 0.15e-12),
                L(4, 5, 0.5e-9),
                R(5, 2, 0.3),
                L(3, 6, 1.8e-9),
                R(6, 7, 0.8),
                C(7, 0, 0.12e-12),
                L(4, 8, 1.2e-9),
                R(8, 9, 0.5),
                C(9, 0, 0.08e-12),
                T(4, 10, 60.0, 0.05e-9),
                R(10, 0, 1e5),
            ],
            2,
            linear(20e9, 401),
        ),
        // 10 uF, 5 mohm, 0.8 nH
        "cap1" | "cap2" => {
            let mut f = vec![0.0];
            f.extend((0..361).map(|k| 1e3 * fs_libm::pow(10.0, k as f64 / 60.0)));
            let one = name == "cap1";
            let (a, b) = if one { (2, 3) } else { (3, 4) };
            let mut e = vec![C(1, a, 10e-6), R(a, b, 5e-3), L(b, 0, 0.8e-9), R(1, a, 1e7)];
            if !one {
                e.push(R(1, 2, 1e-4));
            }
            (e, if one { 1 } else { 2 }, f)
        }
        "active" => (
            vec![
                R(1, 3, 5.0),
                C(3, 0, 0.5e-12),
                R(3, 0, 80.0),
                G(4, 0, 3, 0.4),
                R(4, 0, 150.0),
                C(4, 0, 0.3e-12),
                C(3, 4, 0.02e-12),
                L(4, 2, 0.5e-9),
            ],
            2,
            linear(10e9, 401),
        ),
        // a capacitor in series: 10 uF, 1 nH, 2 mohm at the lowest and 12 mohm at high frequencies
        "mlcc" => {
            let e = vec![
                C(1, 3, 10e-6),
                R(3, 4, 2e-3),
                R(4, 5, 4e-3),
                L(4, 5, 1e-9),
                R(5, 6, 6e-3),
                L(5, 6, 0.1e-9),
                L(6, 2, 1e-9),
            ];
            let mut f = vec![0.0];
            f.extend((0..250).map(|k| 1e4 * fs_libm::pow(10.0, k as f64 / 50.0)));
            (e, 2, f)
        }
        "ideal_cap" => (vec![C(1, 2, 100e-9)], 2, linear(60e6, 61)),
        "cap_and_ohm" => (vec![C(1, 3, 100e-9), R(3, 2, 1.0)], 2, linear(60e6, 61)),
        // 1 mohm, 0.3 nH
        "shunt" => {
            let mut f = vec![0.0];
            f.extend((0..180).map(|k| 1e6 * fs_libm::pow(10.0, k as f64 / 60.0)));
            (vec![R(1, 3, 1e-3), L(3, 2, 0.3e-9)], 2, f)
        }
        // a rail with four pins, 1 uF behind them
        "rail" => {
            let mut e = vec![R(9, 10, 6e-3), L(10, 11, 0.4e-9), C(11, 0, 1e-6)];
            for i in 1..5 {
                e.extend([R(i, 4 + i, 1e-3), L(4 + i, 9, 50e-12)]);
            }
            let mut f = vec![0.0];
            f.extend((0..200).map(|k| 1e6 * fs_libm::pow(10.0, k as f64 / 60.0)));
            (e, 4, f)
        }
        "p8" => (lanes(4), 8, linear(8e9, 201)),
        "p16" => (lanes(8), 16, linear(8e9, 101)),
        _ => unreachable!("{name}"),
    }
}

/// The network with noise of the given deviation of `|S|`; the first `skip` points left out.
fn data(name: &str, noise: f64, skip: usize) -> NPort {
    let (els, p, f) = network(name);
    let mut s = exact(&els, p, &f);
    let mut r = Rnd(5);
    let k = noise / 2.0f64.sqrt();
    for x in &mut s {
        if noise > 0.0 {
            *x = C64::new(x.re + k * r.n(), x.im + k * r.n());
        }
    }
    for x in &mut s[..p * p] {
        x.im = 0.0;
    }
    NPort::new(
        f[skip..].to_vec(),
        vec![50.0; p],
        s[skip * p * p..].to_vec(),
    )
    .unwrap()
}

/// The data with S replaced, value by value (point, entry, value).
fn changed(n: &NPort, g: impl Fn(usize, usize, C64) -> C64) -> NPort {
    let pp = n.n() * n.n();
    let s = n.s().iter().enumerate();
    let s = s.map(|(i, x)| g(i / pp, i % pp, *x)).collect();
    NPort::new(n.f().to_vec(), n.z0().to_vec(), s).unwrap()
}

fn digest(h: &mut u64, x: f64) {
    *h = (*h ^ x.to_bits()).wrapping_mul(0x100_0000_01b3);
}

/// Every singular value on a grid ten times denser than the one of the check (twice in a debug
/// build).
fn passive_on_a_dense_grid(m: &Model, f: &[f64]) {
    let w: Vec<f64> = f
        .iter()
        .filter(|f| **f > 0.0)
        .map(|f| std::f64::consts::TAU * f)
        .collect();
    let parts = if cfg!(debug_assertions) { 2 } else { 10 };
    for x in passive::grid(&m.s, &w).windows(2) {
        for i in 0..parts {
            let w = x[0] + (x[1] - x[0]) * i as f64 / parts as f64;
            let s = passive::sigma_from(m.ports(), &m.s.eval(w), 1.0);
            assert!(s.is_none_or(|s| s <= 1.0 + 1e-14), "{s:?} at {w}");
        }
    }
    assert!(passive::sigma_inf(&m.s) <= 1.0);
}

/// (name, noise, points left out, order, verdict, largest error against the exact network).
type Case = (&'static str, f64, usize, usize, Verdict, f64);

#[test]
fn networks() {
    use Verdict::*;
    let cases = [
        ("line_match", 0.0, 0, 16, Ok, 1e-5),
        ("line_match", 0.0, 1, 16, Warning, 1e-5),
        ("line_mism", 0.0, 0, 37, Ok, 4e-4),
        ("line_loss", 0.0, 0, 30, Ok, 3e-4),
        ("ladder", 0.0, 0, 22, Ok, 1.5e-3),
        ("connector", 0.0, 0, 38, Ok, 1.2e-3),
        ("connector", 0.0, 1, 33, Warning, 1.2e-3),
        ("cap1", 0.0, 0, 2, Ok, 1e-7),
        ("cap1", 1e-3, 0, 2, Warning, 4e-3),
        ("cap2", 0.0, 0, 2, Ok, 1e-7),
        ("active", 0.0, 0, 3, Warning, 1e-12),
        ("active", 0.0, 1, 3, Warning, 1e-12),
    ];
    golden(&cases, 0x7d93_a72c_fbf5_9c53);
}

/// The fit goes down to the noise of the file: the root mean square of the error against the exact
/// network is below the noise that was added, and without noise far below the target.
#[test]
fn the_fit_ends_at_the_noise() {
    for (name, noise, limit) in [
        ("line_loss", 0.0, 1e-4),
        ("line_loss", 1e-5, 1e-4),
        ("line_loss", 1e-4, 1e-4),
        ("line_loss", 1e-3, 1e-3),
        ("connector", 0.0, 2e-4),
        ("connector", 1e-4, 2e-4),
    ] {
        let o = fit(&data(name, noise, 0), &Options::default()).unwrap();
        let m = o.model.unwrap_or_else(|| panic!("{name} {noise}"));
        let clean = data(name, 0.0, 0);
        let (mut sum, mut n) = (0.0, 0);
        for (k, f) in clean.f().iter().enumerate() {
            for (a, b) in m.eval(*f).iter().zip(clean.at(k)) {
                let d = abs(sub(*a, *b));
                sum += d * d;
                n += 1;
            }
        }
        let e = (sum / n as f64).sqrt();
        let order = o.report.order.unwrap();
        assert!(e <= limit, "{name} {noise}: {e:e} order {order}");
    }
}

/// Slow without optimization.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn networks_with_many_ports() {
    use Verdict::*;
    let cases = [
        ("p8", 0.0, 0, 14, Ok, 7e-4),
        ("p16", 0.0, 0, 16, Ok, 6e-4),
        ("p8", 1e-4, 0, 15, Ok, 1e-3),
    ];
    golden(&cases, 0x7b2a_3374_4d38_f52b);
}

fn golden(cases: &[Case], want_digest: u64) {
    let mut h = 0xcbf2_9ce4_8422_2325;
    let (mut seen, mut wrong) = (Vec::new(), false);
    for &(name, noise, skip, order, verdict, limit) in cases {
        let net = data(name, noise, skip);
        let opt = Options {
            active: name == "active",
            ..Options::default()
        };
        let o = fit(&net, &opt).unwrap();
        let r = &o.report;
        let m = o
            .model
            .as_ref()
            .unwrap_or_else(|| panic!("{name}: {}", r.reason()));
        let clean = data(name, 0.0, 0);
        let mut e = 0.0;
        for (k, f) in clean.f().iter().enumerate() {
            for (a, b) in m.eval(*f).iter().zip(clean.at(k)) {
                let d = abs(sub(*a, *b));
                if d > e {
                    e = d;
                }
            }
        }
        seen.push((name, noise, skip, r.order.unwrap(), r.verdict(), e));
        wrong |= (r.order.unwrap(), r.verdict()) != (order, verdict) || !(e <= limit);
        // S(0) is met, and it is the one of the report
        for (a, b) in m.eval(0.0).iter().zip(&m.s0) {
            let off = (a.re - b).abs();
            assert!(off < 1e-11 && a.im == 0.0, "{name} {noise} {skip}: {off:e}");
        }
        if name != "active" {
            passive_on_a_dense_grid(m, net.f());
        }
        let p = m.ports();
        if m.reciprocal {
            for row in m.s.coef.chunks(p * p).chain([&m.s.d[..]]) {
                assert!((0..p * p).all(|e| row[e] == row[(e % p) * p + e / p]));
            }
        }
        for x in &m.s.poles {
            assert!(x.re < 0.0 && x.im >= 0.0);
            digest(&mut h, x.re);
            digest(&mut h, x.im);
        }
        for x in m.s.coef.iter().chain(&m.s.d) {
            digest(&mut h, *x);
        }
        assert!(r.log().len() >= 4);
    }
    assert!(!wrong, "{seen:?}");
    assert_eq!(h, want_digest, "digest {h:#018x} {}", cases[0].0);
}

fn has(r: &Report, v: Verdict, what: fn(&Cause) -> bool) -> bool {
    r.findings.iter().any(|f| f.verdict == v && what(&f.cause))
}

/// Files that could give a silently wrong model: declined, or the fixed message is there.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn traps() {
    use Verdict::*;
    let run = |n: &NPort, dc: Dc| {
        let o = fit(
            n,
            &Options {
                dc,
                ..Options::default()
            },
        )
        .unwrap();
        assert_eq!(o.model.is_none(), o.report.verdict() == Decline);
        o.report
    };
    let loss = data("line_loss", 0.0, 0);

    // 0.3 ns too much delay taken out of the through path: rises with frequency, not causal
    let n = changed(&loss, |k, e, x| {
        let (s, c) = fs_libm::sincos(std::f64::consts::TAU * loss.f()[k] * 1.3e-9);
        if e == 1 || e == 2 {
            C64::new(x.re * c - x.im * s, x.re * s + x.im * c)
        } else {
            x
        }
    });
    let r = run(&n, Dc::Data);
    assert_eq!(r.verdict(), Decline);

    // a line longer than the grid can show, and a grid too coarse for the line
    let r = run(&data("line_long", 0.0, 0), Dc::Data);
    assert!(has(&r, Decline, |c| matches!(c, Cause::FitError { .. })));
    assert!((r.longest_delay - 40e-9).abs() < 1e-15);
    let few = |k: usize| k % 20 == 0;
    let f: Vec<f64> = (0..401).filter(|k| few(*k)).map(|k| loss.f()[k]).collect();
    let s = (0..401)
        .filter(|k| few(*k))
        .flat_map(|k| loss.at(k).to_vec());
    let r = run(
        &NPort::new(f, vec![50.0; 2], s.collect()).unwrap(),
        Dc::Data,
    );
    assert!(has(&r, Decline, |c| matches!(c, Cause::FitError { .. })));

    // gain of a passive part: 6 % calibration error
    let r = run(
        &changed(&loss, |_, _, x| C64::new(1.06 * x.re, 1.06 * x.im)),
        Dc::Data,
    );
    assert!(has(&r, Warning, |c| matches!(c, Cause::Gain { .. })));
    assert!(has(&r, Decline, |c| matches!(c, Cause::FitError { .. })));
    // the same in one direction only: an active part
    let r = run(
        &changed(&loss, |_, e, x| {
            let k = if e == 1 { 1.3 } else { 1.0 };
            C64::new(k * x.re, k * x.im)
        }),
        Dc::Data,
    );
    assert!(has(&r, Decline, |c| matches!(c, Cause::Gain { .. })));
    assert!(r.reason().contains("active=1"), "{}", r.reason());

    // a wrong row at 0 Hz: a passive network could do that, so only a warning
    let r = run(
        &changed(&loss, |k, _, x| {
            if k == 0 {
                C64::new(0.95 * x.re, 0.0)
            } else {
                x
            }
        }),
        Dc::Data,
    );
    assert!(
        has(&r, Warning, |c| matches!(c, Cause::DcNotConfirmed { .. })),
        "{:?}",
        r.findings
    );

    // one bad sample
    let r = run(
        &changed(&loss, |k, e, x| {
            C64::new(
                x.re + if k == 200 && (e == 1 || e == 2) {
                    0.05
                } else {
                    0.0
                },
                x.im,
            )
        }),
        Dc::Data,
    );
    assert_eq!(r.verdict(), Warning);
    assert!(has(&r, Warning, |c| matches!(
        c,
        Cause::NarrowResonance { .. }
    )));

    // a series capacitor below the first frequency cannot be seen: warning and the fixed line
    let r = run(&data("blockcap", 0.0, 1), Dc::Data);
    assert!(
        has(&r, Warning, |c| matches!(c, Cause::DcFromFit { .. })),
        "{:?}",
        r.log()
    );
    assert!(r.log().iter().any(|l| l.contains("series capacitor")));

    // a capacitor without a value at 0 Hz: open and short, and no value
    let cap = data("cap1", 0.0, 1);
    let r = run(&cap, Dc::Data);
    assert!(has(&r, Decline, |c| matches!(c, Cause::NoDc { .. })));
    assert!(r.reason().contains("dc="));
    // a wrong answer to that: possible for a passive network, but far from the data
    let r = run(&cap, Dc::Short);
    assert_eq!(r.verdict(), Warning);
    assert!(has(&r, Warning, |c| matches!(
        c,
        Cause::DcFarFromData { .. }
    )));
    let r = run(&cap, Dc::Open);
    assert_eq!((r.verdict(), r.order), (Warning, Some(2)));
    assert!(has(&r, Warning, |c| matches!(
        c,
        Cause::DcFarFromData { .. }
    )));

    // noise as large as the impedance
    let r = run(&data("cap1", 5e-3, 0), Dc::Data);
    assert!(
        has(&r, Decline, |c| matches!(
            c,
            Cause::NoiseHidesImpedance { .. }
        )),
        "{:?}",
        r.findings
    );
}

#[test]
fn dc_and_requests() {
    let run = |n: &NPort, dc: Dc| {
        fit(
            n,
            &Options {
                dc,
                ..Options::default()
            },
        )
    };
    // thru on unequal resistances: 1 = the wave of a wire between 50 and 75 ohm
    let line = data("line_match", 0.0, 1);
    let n = line.renormalize(&[50.0, 75.0]).unwrap();
    let o = run(&n, Dc::Thru).unwrap();
    let m = o.model.expect("accepted");
    let r = dc_resistances(&m.s0, &m.z0);
    assert_eq!((r.len(), r[0].0, r[0].1), (1, 0, 1));
    assert!(r[0].2.abs() < 1e-3, "{r:?}");
    assert_eq!(o.report.s0_from, DcSource::User);
    // a resistor of 100 ohm: S11 = 0.5, S21 = 0.5
    let r = dc_resistances(&[0.5, 0.5, 0.5, 0.5], &[50.0, 50.0]);
    assert!((r[0].2 - 100.0).abs() < 1e-12);
    assert_eq!(dc_resistances(&[1.0], &[50.0])[0].2, f64::INFINITY);

    assert!(run(&line, Dc::Values(vec![0.0; 3])).is_err());
    assert!(run(&line, Dc::Values(vec![f64::NAN; 4])).is_err());
    let r = run(&line, Dc::Values(vec![0.0, 1.5, 1.5, 0.0]))
        .unwrap()
        .report;
    assert!(has(&r, Verdict::Decline, |c| matches!(
        c,
        Cause::DcGain { .. }
    )));
    let r = run(&line, Dc::Values(vec![0.0, 0.9, 0.8, 0.0]))
        .unwrap()
        .report;
    assert!(has(&r, Verdict::Decline, |c| matches!(
        c,
        Cause::DcAsymmetric { .. }
    )));
    let mode = vec![crate::Mode::Diff(0, 1), crate::Mode::Common(0, 1)];
    assert!(run(&line.clone().with_modes(mode).unwrap(), Dc::Data).is_err());
    let r = run(&data("line_match", 0.0, 0), Dc::Data).unwrap().report;
    assert_eq!(r.edge(0.3e-9), None);
    assert_eq!(r.edge(0.15e-9).unwrap().0, Verdict::Ok);
    let (v, t) = r.edge(20e-12).unwrap();
    assert_eq!(v, Verdict::Warning);
    assert_eq!(
        t,
        "edge 20.000 ps needs data to 50 GHz, the data ends at 5 GHz"
    );
    assert_eq!(r.edge(0.0).unwrap().0, Verdict::Warning);
}

/// The general fit: known poles come back, also as extra poles, and the unit of the frequency
/// (a power of two) changes nothing but the exponents.
#[test]
fn known_poles_and_units() {
    let poles = vec![
        C64::new(-0.02, 0.4),
        C64::new(-0.7, 0.0),
        C64::new(-0.05, 1.1),
    ];
    // three functions, five states
    let mut r = Rnd(9);
    let truth = Rational {
        poles,
        coef: (0..15).map(|_| r.u()).collect(),
        d: vec![0.3, 0.0, -2.0],
    };
    let run = |unit: f64, zero: bool| {
        let w: Vec<f64> = (1..=120).map(|k| k as f64 / 80.0).collect();
        let f: Vec<C64> = w.iter().flat_map(|w| truth.eval(*w)).collect();
        let w: Vec<f64> = w.iter().map(|w| w * unit).collect();
        let z = truth.at_zero();
        let s = Samples {
            w: &w,
            f: &f,
            weight: &vec![1.0; f.len()],
            at_zero: zero.then_some(&z[..]),
            floor: &[],
            sums: &[],
        };
        rational::fit(&s, &rational::Options::default())
            .unwrap()
            .model
    };
    for zero in [false, true] {
        let m = run(1.0, zero);
        assert_eq!(m.order(), 5, "{m:?}");
        for p in &truth.poles {
            assert!(m.poles.iter().any(|q| abs(sub(*p, *q)) < 1e-9), "{m:?}");
        }
        for (a, b) in m.at_zero().iter().zip(truth.at_zero()) {
            assert!((a - b).abs() < 1e-9);
        }
        for e in [-30, 40] {
            let unit = fs_libm::exp2(e as f64);
            let n = run(unit, zero);
            let back = Rational {
                poles: n
                    .poles
                    .iter()
                    .map(|p| C64::new(p.re / unit, p.im / unit))
                    .collect(),
                coef: n.coef.iter().map(|x| x / unit).collect(),
                d: n.d,
            };
            assert_eq!(m, back);
        }
    }
}

#[test]
fn crossings_known() {
    // S = d + r / (s + 1): |S| = 1 at w^2 = (2 d r + r^2) / (1 - d^2) - 1
    let one = Rational {
        poles: vec![C64::new(-1.0, 0.0)],
        coef: vec![1.0],
        d: vec![0.5],
    };
    let w = passive::near_crossings(&one).unwrap();
    assert_eq!(w.len(), 1);
    assert!((w[0] - (2.0f64 / 0.75 - 1.0).sqrt()).abs() < 1e-14);
    // not symmetric: that curve from port 1 to port 2 only, 0.25 back
    let two = Rational {
        poles: one.poles.clone(),
        coef: vec![0.0, 0.0, 1.0, 0.0],
        d: vec![0.0, 0.25, 0.5, 0.0],
    };
    let v = passive::near_crossings(&two).unwrap();
    assert_eq!(v.len(), 1);
    assert!((v[0] - w[0]).abs() < 1e-12);
    // corrected: no crossing left, S(0) as wanted, the zero entries stay zero
    let grid: Vec<f64> = (1..=50).map(|k| k as f64 / 10.0).collect();
    let weight = vec![1.0; 200];
    let zero = [0.0, 0.25, -0.9, 0.0];
    let goal = |at_zero| passive::Target {
        w: &grid,
        weight: &weight,
        sums: &[],
        at_zero,
        enough: f64::INFINITY,
        max_order: 1,
    };
    let (m, c) = passive::enforce(&two, &goal(Some(&zero)));
    assert!(c.passive && c.rounds > 0 && c.dc_factor == 1.0, "{c:?}");
    assert!(c.after.proven && c.after.sigma < 1.0);
    assert!(
        m.at_zero()
            .iter()
            .zip(&zero)
            .all(|(a, b)| (a - b).abs() < 1e-15)
    );
    let (m, c) = passive::enforce(&two, &goal(None));
    assert!(c.passive && c.rounds > 0, "{c:?}");
    assert!(passive::sigma(&m, 0.0) <= 1.0 && passive::sigma(&m, 0.0) > 0.99);
}

/// A shunt of 1 and of 10 mohm with 0.3 nH in series between two ports of 50 ohm: 1 - S is 1e-5 and 1e-4. The
/// margin of the correction must not be seen in the resistance (it read 5 % too high).
#[test]
fn a_milliohm_stays_a_milliohm() {
    for ohm in [1e-3, 1e-2] {
        let mut f = Vec::new();
        crate::rational::log_grid(1e4, 3e9, 330, &mut f);
        f.insert(0, 0.0);
        let mut s = Vec::new();
        for f in &f {
            // in units of the two loads
            let z = C64::new(ohm / 100.0, std::f64::consts::TAU * f * 0.3e-9 / 100.0);
            let t = div(C64::new(1.0, 0.0), C64::new(1.0 + z.re, z.im));
            let r = mul(z, t);
            s.extend([r, t, t, r]);
        }
        let net = NPort::new(f, vec![50.0; 2], s).unwrap();
        let o = fit(&net, &Options::default()).unwrap();
        let model = o.model.unwrap_or_else(|| panic!("{}", o.report.reason()));
        for f in [0.0, 1e4, 1e5] {
            let t = model.eval(f)[1];
            let z = 100.0 * (div(C64::new(1.0, 0.0), t).re - 1.0);
            assert!((z / ohm - 1.0).abs() < 5e-3, "{ohm} at {f}: {z}");
        }
    }
}

/// The supply of a board: planes between regulator, two places of capacitors and a chip, with a row at 0 Hz
/// and then 20 points per decade from 10 kHz on. It is lossless at 0 Hz in all directions, and the capacitors
/// turn S far below 10 kHz: the conditions of the correction one by one do not get there.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn a_supply_network_without_points_at_its_slowest_pole() {
    let p = 4;
    let mut f = vec![0.0];
    f.extend((0..111).map(|k| 1e4 * fs_libm::exp(f64::from(k) * std::f64::consts::LN_10 / 20.0)));
    let one = C64::new(1.0, 0.0);
    let mut s = Vec::new();
    for f in &f {
        let w = std::f64::consts::TAU * f;
        let mut m = vec![ZERO; p * p];
        let mut add = |i: usize, j: usize, y: C64| {
            m[i * p + j].re += 50.0 * y.re;
            m[i * p + j].im += 50.0 * y.im;
        };
        for (i, j, k) in [(0, 1, 2.0), (1, 2, 1.0), (2, 3, 1.0), (1, 3, 1.5)] {
            let y = div(one, C64::new(0.5e-3 * k, w * 50e-12 * k));
            add(i, i, y);
            add(j, j, y);
            add(i, j, C64::new(-y.re, -y.im));
            add(j, i, C64::new(-y.re, -y.im));
        }
        let capacitors = [
            (1, 10e-6, 4e-3, 0.8e-9),
            (3, 200e-9, 15e-3, 0.3e-9),
            (2, 20e-9, 2e-3, 1e-13),
            (3, 10e-9, 5e-3, 0.0),
        ];
        for (i, c, r, l) in capacitors {
            add(
                i,
                i,
                div(
                    C64::new(0.0, w * c),
                    C64::new(1.0 - w * w * l * c, w * c * r),
                ),
            );
        }
        for i in 0..p {
            m[i * p + i].re += 1.0;
        }
        // S = (1 - z Y) (1 + z Y)^-1 = 2 (1 + z Y)^-1 - 1
        let v = Lu::new(p, &m).unwrap().solve(&crate::dense::identity(p));
        for i in 0..p {
            for j in 0..p {
                let v = v[i.max(j) * p + i.min(j)];
                s.push(C64::new(
                    2.0 * v.re - if i == j { 1.0 } else { 0.0 },
                    2.0 * v.im,
                ));
            }
        }
    }
    let net = NPort::new(f, vec![50.0; p], s).unwrap();
    let o = fit(&net, &Options::default()).unwrap();
    let r = &o.report;
    let model = o.model.as_ref().unwrap_or_else(|| panic!("{}", r.reason()));
    let c = &r.passivity.as_ref().unwrap().correction;
    assert!(c.before.sigma > 1.0 && c.passive, "{c:?}");
    assert!(r.after.as_ref().unwrap().weighted < 2e-3);
    passive_on_a_dense_grid(model, net.f());
}

/// Parts with almost no loss: every singular value is close to 1 over the whole band, and the fit has
/// gain above it. The correction has to take that gain away without giving up the band.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn almost_no_loss() {
    for (m, top) in [(2, 20e9), (3, 20e9), (4, 20e9), (3, 25e9)] {
        let f = linear(top, 501);
        let s = exact(&package(m), 2 * m, &f);
        let net = NPort::new(f, vec![50.0; 2 * m], s).unwrap();
        let o = fit(&net, &Options::default()).unwrap();
        let r = &o.report;
        let model = o.model.as_ref();
        let model = model.unwrap_or_else(|| panic!("{m} {top}: {}", r.reason()));
        let c = &r.passivity.as_ref().unwrap().correction;
        assert!(c.before.sigma > 1.05 && c.passive, "{m} {top}: {c:?}");
        let e = r.after.as_ref().unwrap();
        assert!(e.weighted < 5e-3 && e.max < 2e-2, "{m} {top}: {e:?}");
        passive_on_a_dense_grid(model, net.f());
    }
}

#[test]
fn svd_and_the_fast_test() {
    let mut r = Rnd(11);
    for n in [1, 2, 5, 16] {
        for scale in [1.0, 1e-160, 1e150] {
            let a: Vec<C64> = (0..n * n)
                .map(|_| C64::new(scale * r.u(), scale * r.u()))
                .collect();
            let d = svd(n, &a).unwrap();
            let mut top = 0.0;
            for i in 0..n {
                for j in 0..n {
                    let mut x = ZERO;
                    for q in 0..n {
                        let (u, v) = (d.u[q * n + i], d.v[q * n + j]);
                        x.re += d.s[q] * (u.re * v.re + u.im * v.im);
                        x.im += d.s[q] * (u.im * v.re - u.re * v.im);
                    }
                    assert!(abs(sub(x, a[i * n + j])) < 1e-13 * scale);
                }
                if d.s[i] > top {
                    top = d.s[i];
                }
            }
            assert!((top / largest_singular_value(n, &a) - 1.0).abs() < 1e-13);
            assert!((top / norm(n, &a) - 1.0).abs() < 1e-14 * n as f64);
            if scale == 1.0 {
                assert_eq!(passive::sigma_from(n, &a, top * (1.0 + 1e-12)), None);
                assert!(passive::sigma_from(n, &a, top * (1.0 - 1e-12)).is_some());
            }
        }
    }
    assert_eq!(svd(2, &[ZERO; 4]).unwrap().s, [0.0, 0.0]);
    // no coupling, equal values, a zero row and column
    let one = C64::new(0.0, 1.0);
    assert_eq!(norm(1, &[one]), 1.0);
    assert_eq!(norm(2, &[ZERO, one, one, ZERO]), 1.0);
    assert_eq!(
        norm(3, &[ZERO, ZERO, ZERO, ZERO, one, ZERO, ZERO, ZERO, ZERO]),
        1.0
    );
    assert_eq!(norm(2, &[ZERO; 4]), 0.0);
    assert!(norm(1, &[C64::new(f64::NAN, 0.0)]).is_nan());
    assert!(svd(1, &[C64::new(f64::NAN, 0.0)]).is_none());
    assert_eq!(dot(&[1.0; 11], &[2.0; 11]), 22.0);
}

/// Above or below 1 by 1e-12: the fast largest singular value (from `A^H A`) decides as the Jacobi
/// rotations do, also with equal and nearly equal largest values and with rows and columns of very
/// different size. The hash: the same bits on every machine.
#[test]
fn the_largest_value_decides_at_one() {
    let mut r = Rnd(23);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for n in [1, 2, 3, 5, 8, 16, 32] {
        for kind in 0..7 {
            let mut full = || -> Vec<C64> {
                let one = |_| C64::new(r.u(), r.u());
                (0..n * n).map(one).collect()
            };
            let (left, right) = (svd(n, &full()).unwrap(), svd(n, &full()).unwrap());
            let s = |k: usize| match kind {
                // one value alone; all equal; the others below by 1e-15, 1e-12, 1e-9; one more far away
                0 => 1.0 / (1 + k) as f64,
                1 => 1.0,
                2 => 1.0 - 1e-15 * k as f64,
                3 => 1.0 - 1e-12 * k as f64,
                4 => 1.0 - 1e-9 * k as f64,
                _ => [1.0, 1.0, 1e-9][k % 3],
            };
            let mut a = vec![ZERO; n * n];
            for i in 0..n {
                for j in 0..n {
                    let x = &mut a[i * n + j];
                    for q in 0..n {
                        let (u, v) = (left.u[q * n + i], right.v[q * n + j]);
                        x.re += s(q) * (u.re * v.re + u.im * v.im);
                        x.im += s(q) * (u.im * v.re - u.re * v.im);
                    }
                    if kind == 6 {
                        // rows and columns over 9 decades each
                        let k = fs_libm::exp2(-((i * 7 % 11 + j * 5 % 11) as f64) * 3.0);
                        *x = C64::new(k * x.re, k * x.im);
                    }
                }
            }
            let top = largest_singular_value(n, &a);
            for by in [-1e-12, 1e-12] {
                let k = (1.0 + by) / top;
                let b: Vec<C64> = a.iter().map(|x| C64::new(k * x.re, k * x.im)).collect();
                let (slow, fast) = (largest_singular_value(n, &b), norm(n, &b));
                let text = format!("{n} {kind} {by:e}: {slow} {fast}");
                assert_eq!(slow > 1.0, by > 0.0, "{text}");
                assert_eq!(fast > 1.0, by > 0.0, "{text}");
                assert_eq!(
                    passive::sigma_from(n, &b, 1.0).is_some(),
                    by > 0.0,
                    "{text}"
                );
                assert!((fast / slow - 1.0).abs() < 2e-13, "{text}");
                hash = (hash ^ fast.to_bits()).wrapping_mul(0x100_0000_01b3);
            }
        }
    }
    assert_eq!(hash, 0xa9b8_9f6b_d0a3_9057, "{hash:#x}");
}

/// Broken and extreme data: an answer or a decline, never a panic; an accepted passive model is
/// passive.
#[test]
fn fuzz() {
    let mut r = Rnd(77);
    let mut accepted = 0;
    let cases = if cfg!(debug_assertions) { 60 } else { 400 };
    for case in 0..cases {
        let pick = |r: &mut Rnd, n: usize| ((r.u() + 1.0) * 0.5 * n as f64) as usize % n;
        let p = 1 + pick(&mut r, 3);
        let points = if case % 3 == 0 {
            pick(&mut r, 6)
        } else {
            4 + pick(&mut r, 40)
        };
        let unit = [1.0, 1e9, 1e-9, 1e15][pick(&mut r, 4)];
        let mut f = Vec::new();
        let mut x = if pick(&mut r, 2) == 0 { 0.0 } else { unit };
        for _ in 0..points {
            f.push(x);
            // steps from tiny to large
            x += unit * fs_libm::exp(6.0 * r.u());
        }
        let style = pick(&mut r, 5);
        let mut s = Vec::new();
        let turn = 3.0 * r.u();
        for (k, _) in f.iter().enumerate() {
            for e in 0..p * p {
                let (a, b) = fs_libm::sincos(turn * k as f64 + e as f64);
                s.push(match style {
                    0 => C64::new(r.u(), r.u()),
                    1 => C64::new(0.9 / p as f64 * b, -0.9 / p as f64 * a),
                    2 => C64::new(if e % (p + 1) == 0 { 1.0 } else { 0.0 }, 0.0),
                    3 => ZERO,
                    _ => C64::new(1e5 * r.u(), 1e-9 * r.u()),
                });
            }
        }
        if case % 11 == 5 && !s.is_empty() {
            let i = pick(&mut r, s.len());
            s[i].re = [f64::NAN, f64::INFINITY, 1e300][pick(&mut r, 3)];
        }
        let n = NPort::new(f, vec![50.0; p], s).unwrap();
        for active in [false, true] {
            let opt = Options {
                active,
                hold_out: true,
                ..Options::default()
            };
            let o = fit(&n, &opt).unwrap();
            o.report.log();
            if points < 4 {
                assert!(o.model.is_none());
            }
            if let Some(m) = o.model {
                accepted += 1;
                assert!(m.s.coef.iter().chain(&m.s.d).all(|x| x.is_finite()));
                if o.report.passivity.is_some() {
                    passive_on_a_dense_grid(&m, n.f());
                }
            }
        }
    }
    assert!(accepted > cases / 8, "{accepted}");
    // the general fit refuses what an NPort cannot hold
    let f = [ZERO; 5];
    for w in [
        [1.0, 2.0, 2.0, 3.0, 4.0],
        [0.0, 1.0, 2.0, 3.0, 4.0],
        [1.0, f64::NAN, 2.0, 3.0, 4.0],
    ] {
        let s = Samples {
            w: &w,
            f: &f,
            weight: &[1.0; 5],
            at_zero: None,
            floor: &[],
            sums: &[],
        };
        assert!(rational::fit(&s, &rational::Options::default()).is_none());
    }
}

/// S of two ports with `n` series resonances of random frequency, width and place between them, up
/// to `f`: `2 n` true poles.
fn many_resonances(n: usize, seed: u64, f: &[f64]) -> NPort {
    let mut r = Rnd(seed);
    let mut u = |a: f64, b: f64| a + (b - a) * 0.5 * (r.u() + 1.0);
    let (last, step) = (f[f.len() - 1], f[1] - f[0]);
    let branches: Vec<[f64; 5]> = (0..n)
        .map(|k| {
            let at = last * (k as f64 + u(0.1, 0.9)) / n as f64;
            // half width: at least two steps of the grid
            let width = step * u(2.0, 8.0);
            [
                at,
                width,
                fs_libm::pow(10.0, u(-3.0, -1.5)),
                u(-1.0, 1.0),
                u(-1.0, 1.0),
            ]
        })
        .collect();
    let mut s = Vec::new();
    for x in f {
        // I + 50 Y with Y = sum g v v^T j w 2 d / (w0^2 - w^2 + j w 2 d)
        let mut m = [C64::new(1.0, 0.0), ZERO, ZERO, C64::new(1.0, 0.0)];
        for [at, d, g, a, b] in &branches {
            let (re, im) = (at * at - x * x, 2.0 * d * x);
            let q = 50.0 * g * im / (re * re + im * im);
            let y = C64::new(q * im, q * re);
            for (m, v) in m.iter_mut().zip([a * a, a * b, a * b, b * b]) {
                *m = C64::new(m.re + v * y.re, m.im + v * y.im);
            }
        }
        // S = 2 (I + 50 Y)^-1 - I
        let one = [C64::new(2.0, 0.0), ZERO, ZERO, C64::new(2.0, 0.0)];
        let mut v = Lu::new(2, &m).unwrap().solve(&one);
        v[0].re -= 1.0;
        v[3].re -= 1.0;
        s.extend(v);
    }
    NPort::new(f.to_vec(), vec![50.0; 2], s).unwrap()
}

/// An error that falls slowly because the network has many poles does not end the search.
#[test]
fn many_true_poles() {
    for (n, points) in [(30, 801), (50, 1201), (75, 1601)] {
        for seed in 1..=3 {
            let net = many_resonances(n, seed, &linear(10e9, points));
            let o = fit(&net, &Options::default()).unwrap();
            let r = &o.report;
            let e = r.after.unwrap();
            assert!(
                o.model.is_some() && e.max < 1e-2 && r.order.unwrap() <= 2 * n + 10,
                "{n} {seed}: order {:?}, {e:?}, {}",
                r.order,
                r.reason()
            );
        }
    }
}

/// Data no poles can follow above some frequency: the refusal says up to where a model works.
#[test]
fn a_part_of_the_band() {
    let good = data("connector", 0.0, 0);
    let last = good.f()[good.f().len() - 1];
    let from = 0.6 * last;
    // an answer before its cause
    let bad = changed(&good, |k, e, x| {
        let f = good.f()[k];
        // loss, so that the change makes no gain
        let x = C64::new(0.9 * x.re, 0.9 * x.im);
        if f < from || e == 0 || e == 3 {
            return x;
        }
        let (a, t) = (0.03 * (f - from) / (last - from), 100.0 / last * (f - from));
        C64::new(x.re + a * fs_libm::cos(t), x.im + a * fs_libm::sin(t))
    });
    let r = fit(&bad, &Options::default()).unwrap().report;
    let Some(Part::UpTo { f, above }) = r.part else {
        panic!("{:?} {}", r.part, r.reason());
    };
    assert!(f >= 0.45 * last && f <= 0.8 * last, "{f:e} of {last:e}");
    assert!(above.unwrap() > 1e-2);
    let text = r.reason();
    assert!(
        text.contains("; no model follows the data above "),
        "{text}"
    );
    assert!(
        text.ends_with(": cut the file there, or use it in .ac only"),
        "{text}"
    );
    // the whole band within a wider limit: the least one is named, and it is right
    let (least, proven) = r.needs.unwrap_or_else(|| panic!("{text}"));
    assert!(proven && least > 1e-2 && least < 0.1, "{least}");
    let allow = |allow: f64| {
        let opt = Options {
            allow,
            ..Options::default()
        };
        fit(&bad, &opt).unwrap()
    };
    let o = allow(least);
    assert_eq!(o.report.after, r.after);
    let m = o.model.unwrap();
    passive_on_a_dense_grid(&m, bad.f());
    assert_eq!(o.report.verdict(), Verdict::Warning);
    assert!(
        o.report
            .findings
            .iter()
            .any(|f| f.text.contains("it leaves the data from "))
    );
    // a file that contradicts itself runs below that, but never with a narrow limit
    let o = allow(least - 1e-3);
    let against = |c: &Cause| matches!(c, Cause::Contradiction { .. });
    assert!(o.model.is_none() || has(&o.report, Verdict::Warning, against));
    assert!(allow(0.029).model.is_none());
    // the part it names has a model
    let k = bad.f().partition_point(|x| *x <= f);
    let cut = NPort::new(
        bad.f()[..k].to_vec(),
        vec![50.0; 2],
        bad.s()[..4 * k].to_vec(),
    );
    assert!(
        fit(&cut.unwrap(), &Options::default())
            .unwrap()
            .model
            .is_some()
    );
}

/// A limit of the work ends only the search for a better model: there is always one, the same with any
/// number of threads. A limit that is not reached changes nothing. The work is announced before most of it
/// is done.
#[test]
fn a_limit_ends_the_search_for_a_better_model() {
    let net = data("p8", 0.0, 0);
    let within = |limit: f64| {
        let mut said = Vec::new();
        let mut begin = |least: f64, most: f64| said.push((least, most));
        let o = fit_within(&net, &Options::default(), limit, &mut begin).unwrap();
        (o, said)
    };
    let (free, said) = within(0.0);
    let plain = fit(&net, &Options::default()).unwrap();
    assert_eq!(free.report, plain.report);
    assert_eq!(free.model, plain.model);
    assert!(said.iter().all(|(a, b)| *a > 0.0 && a <= b), "{said:?}");
    let total = said[said.len() - 1].0;
    let (far, _) = within(1e3 * total);
    assert_eq!(far.model, plain.model);
    for part in [1e-6, 0.05, 0.3] {
        let mut seen: Option<Outcome> = None;
        for threads in [1, 2] {
            crate::linalg::limit_threads(threads);
            let (o, _) = within(part * total);
            assert!(o.model.is_some(), "{part}: {}", o.report.reason());
            if let Some(s) = &seen {
                assert_eq!(s.report, o.report);
                assert_eq!(s.model, o.model);
            }
            seen = Some(o);
        }
    }
}

/// More states than the eigenvalue test takes, or more poles than the first search: a second search
/// without these limits gives the same model as one that never had them.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn no_size_is_too_large() {
    let net = data("p8", 0.0, 0);
    let free = fit(&net, &Options::default()).unwrap();
    let order = free.report.order.unwrap();
    for (max_order, max_states) in [(4, 2000), (400, 40)] {
        let opt = Options {
            max_order,
            max_states,
            ..Options::default()
        };
        let o = fit(&net, &opt).unwrap();
        assert!(order > 5, "{order}");
        assert_eq!(o.model, free.model, "{}", o.report.reason());
    }
}

/// The limit of the work ends the search for a better model: the one that is there runs if it is passive
/// and within the allowed error, with a warning.
#[test]
fn a_limit_keeps_a_usable_model() {
    let net = data("ladder", 1e-3, 0);
    let run = |limit: f64, allow: f64| {
        let o = Options {
            max_error: 1e-3,
            allow,
            ..Options::default()
        };
        fit_within(&net, &o, limit, &mut |_, _| ()).unwrap()
    };
    let work = |c: &Cause| matches!(c, Cause::Work { .. });
    let mut seen = false;
    for k in 0..24 {
        let limit = 1e6 * fs_libm::pow(1.6, f64::from(k));
        let o = run(limit, 0.03);
        if !has(&o.report, Verdict::Warning, work) {
            continue;
        }
        let text = &o.report.findings;
        assert!(o.model.is_some(), "{text:?}");
        assert!(o.report.after.unwrap().weighted <= 0.03);
        assert!(o.report.passivity.as_ref().unwrap().correction.passive);
        // with the narrow limit that model cannot be used, and the search goes on: the limit never
        // declines a file
        let (o, free) = (run(limit, 0.0), run(0.0, 0.0));
        assert!(
            !has(&o.report, Verdict::Decline, work),
            "{:?}",
            o.report.findings
        );
        assert_eq!(o.model.is_some(), free.model.is_some());
        seen = true;
        break;
    }
    assert!(seen);
}

/// The impedance (ohm) between two ports, or from all ports to ground, of `s`.
fn part(p: usize, s: &[C64], a: usize, b: Option<usize>) -> C64 {
    let mut v = vec![0.0; p];
    match b {
        Some(b) => (v[a], v[b]) = (0.5f64.sqrt(), -(0.5f64.sqrt())),
        None => v.fill(1.0 / (p as f64).sqrt()),
    }
    let d = crate::small::Direction { v, impedance: true };
    let (z, k) = (d.quantity(d.of(s)), d.ohms(&vec![50.0; p]));
    C64::new(z.re * k, z.im * k)
}

/// A capacitor in series between 50 ohm: S shows almost nothing of its impedance.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn a_small_impedance() {
    for (noise, r_off, x_off) in [(0.0, 0.05, 0.01), (1e-5, 0.3, 0.05)] {
        let clean = data("mlcc", 0.0, 1);
        let opt = Options {
            dc: Dc::Open,
            ..Options::default()
        };
        let m = fit(&data("mlcc", noise, 1), &opt).unwrap().model.unwrap();
        for (k, f) in clean.f().iter().enumerate() {
            let a = part(2, &m.eval(*f), 0, Some(1));
            let b = part(2, clean.at(k), 0, Some(1));
            let size = abs(b);
            assert!(
                (a.im - b.im).abs() < x_off * size + 1e-3 * r_off,
                "{noise} {f:e}: {a:?} {b:?}"
            );
            // far from the resonance the reactance hides the loss
            if size < 5.0 * b.re {
                assert!(
                    (a.re / b.re - 1.0).abs() < r_off,
                    "{noise} {f:e}: {a:?} {b:?}"
                );
            }
        }
    }
}

/// The impedance from pin to pin of a rail is some hundred times smaller than that of its capacitor.
#[test]
fn small_quantities_of_different_size() {
    let net = data("rail", 1e-5, 0);
    let d = crate::small::directions(4, net.at(1));
    assert_eq!(d.iter().filter(|d| d.between()).count(), 3, "{d:?}");
    assert!(d.len() == 4 && d.iter().all(|d| d.impedance));
    let clean = data("rail", 0.0, 0);
    let r = fit(&net, &Options::default()).unwrap();
    let m = r.model.unwrap();
    for f in [1e6, 1e7, 1e8] {
        let k = clean
            .f()
            .iter()
            .position(|x| (x / f - 1.0).abs() < 1e-6)
            .unwrap();
        for (b, limit) in [(None, 0.05), (Some(1), 0.2), (Some(2), 0.2), (Some(3), 0.2)] {
            let (x, y) = (part(4, &m.eval(f), 0, b), part(4, clean.at(k), 0, b));
            assert!(abs(sub(x, y)) < limit * abs(y), "{f:e} {b:?}: {x:?} {y:?}");
        }
    }
}

/// A try whose correction was given up never hides a passive one, in either order.
#[test]
fn a_lost_try_hides_no_passive_one() {
    let (passive, lost, failed) = ((true, false), (false, true), (false, false));
    let t = |(a, b): (bool, bool), score| (a, b, score);
    assert!(!replaces(t(lost, 0.02), t(passive, 0.03)));
    assert!(replaces(t(passive, 0.03), t(lost, 0.02)));
    for kind in [passive, lost] {
        assert!(replaces(t(kind, 0.02), t(kind, 0.03)) && !replaces(t(kind, 0.03), t(kind, 0.02)));
        assert!(replaces(t(kind, 0.03), t(failed, f64::INFINITY)));
        assert!(!replaces(t(failed, f64::INFINITY), t(kind, 0.03)));
    }
}

/// Coils and ferrites between two ports, clean data: `S11 + S21 = 1` at all frequencies, and that sum has a weight of
/// its own. The correction must not ask for more below 1 than that leaves (errors 10 to 1000 times
/// those of the fit, by rounding up to 0.4).
#[test]
fn series_impedances_keep_their_fit() {
    // resistance, points, last frequency, sections R || L, all of it || C, skin effect (ohm per root of rad/s), 0 Hz
    type Part = (f64, usize, f64, &'static [(f64, f64)], f64, f64, bool);
    let parts: [Part; 4] = [
        (
            0.12,
            199,
            3.1e9,
            &[(570.0, 5e-10), (310.0, 2.1e-9), (6.4, 3.2e-8)],
            2.1e-13,
            1.2e-4,
            true,
        ),
        (
            0.057,
            203,
            3.1e9,
            &[(30.0, 1.2e-8), (56.0, 1.6e-8)],
            2.6e-13,
            1.9e-4,
            true,
        ),
        (
            0.95,
            176,
            3.9e9,
            &[
                (20.0, 3.3e-9),
                (160.0, 2.2e-8),
                (460.0, 7.8e-9),
                (420.0, 6.2e-10),
            ],
            2e-13,
            0.0,
            false,
        ),
        (
            0.62,
            190,
            2.1e9,
            &[
                (29.0, 3.1e-9),
                (150.0, 1.5e-9),
                (430.0, 1e-8),
                (3.6, 1.1e-9),
            ],
            6.8e-13,
            0.0,
            false,
        ),
    ];
    for (i, (r0, n, top, sections, c, skin, zero)) in parts.into_iter().enumerate() {
        let first = if zero { 0.0 } else { top / n as f64 };
        let f: Vec<f64> = (0..n)
            .map(|k| first + (top - first) * k as f64 / (n - 1) as f64)
            .collect();
        let one = C64::new(1.0, 0.0);
        let mut s = Vec::new();
        for f in &f {
            let w = std::f64::consts::TAU * f;
            let q = skin * (0.5 * w).sqrt();
            let mut z = C64::new(r0 + q, q);
            for (r, l) in sections {
                let v = div(C64::new(0.0, r * w * l), C64::new(*r, w * l));
                z = C64::new(z.re + v.re, z.im + v.im);
            }
            let y = div(one, z);
            let z = div(one, C64::new(y.re, y.im + w * c));
            let d = C64::new(z.re + 100.0, z.im);
            let (a, b) = (div(z, d), div(C64::new(100.0, 0.0), d));
            s.extend([a, b, b, a]);
        }
        let dc = if zero {
            Dc::Data
        } else {
            let a = r0 / (r0 + 100.0);
            Dc::Values(vec![a, 1.0 - a, 1.0 - a, a])
        };
        let net = NPort::new(f, vec![50.0; 2], s).unwrap();
        let r = fit(
            &net,
            &Options {
                dc,
                ..Options::default()
            },
        )
        .unwrap();
        let (before, after) = (r.report.before.unwrap(), r.report.after.unwrap());
        eprintln!("{i}: {:.2e} {:.2e}", before.weighted, after.weighted);
        assert!(r.model.is_some(), "{i}");
        assert!(
            after.weighted < 3.0 * before.weighted,
            "{i}: {before:?} {after:?}"
        );
        assert!(after.weighted < 2e-4, "{i}: {after:?}");
    }
}

/// A capacitor with a lossy dielectric (its C falls by 7 % per decade), data from 1 kHz on with noise:
/// a decade below the data the model still is this capacitor.
#[test]
fn a_capacitor_below_the_data() {
    let z = |f: f64| {
        // Y = j w C (j w / w1)^-0.03
        let (n, x) = (0.03, f / 1e3);
        let size = std::f64::consts::TAU * f * 1e-6 * fs_libm::exp(-n * fs_libm::log(x));
        let a = std::f64::consts::FRAC_PI_2 * (1.0 - n);
        let l = std::f64::consts::TAU * f * 0.5e-9;
        C64::new(fs_libm::cos(a) / size + 5e-3, l - fs_libm::sin(a) / size)
    };
    let mut f = vec![0.0];
    f.extend((0..=200).map(|k| 1e3 * fs_libm::pow(10.0, f64::from(k) / 40.0)));
    let mut r = Rnd(11);
    let mut s = vec![C64::new(1.0, 0.0), ZERO, ZERO, C64::new(1.0, 0.0)];
    for f in &f[1..] {
        let mut n = || C64::new(3e-5 * r.n(), 3e-5 * r.n());
        let z = z(*f);
        let d = C64::new(z.re + 100.0, z.im);
        let (a, b) = (
            crate::dense::div(z, d),
            crate::dense::div(C64::new(100.0, 0.0), d),
        );
        for x in [a, b, b, a] {
            let n = n();
            s.push(C64::new(x.re + n.re, x.im + n.im));
        }
    }
    let net = NPort::new(f, vec![50.0; 2], s).unwrap();
    let r = fit(&net, &Options::default()).unwrap();
    let m = r.model.unwrap_or_else(|| panic!("{}", r.report.reason()));
    for f in [30.0, 100.0, 200.0, 500.0, 1e3, 1e4, 1e5] {
        let (a, b) = (part(2, &m.eval(f), 0, Some(1)), z(f));
        assert!((a.im / b.im - 1.0).abs() < 0.15, "{f:e}: {a:?} {b:?}");
    }
}

/// 1 uF in series from 10 kHz on: with noise the row at 0 Hz is a leak of some megohms or even a gain.
/// Whatever it is, the capacitor stays.
#[test]
fn a_capacitor_with_a_noisy_row_at_zero() {
    let mut bad = Vec::new();
    for noise in [1e-5, 1e-4] {
        for seed in 1..=6 {
            let mut r = Rnd(seed);
            let (mut f, mut s) = (vec![0.0], Vec::new());
            f.extend((0..=200).map(|k| 1e4 * fs_libm::pow(10.0, f64::from(k) / 50.0)));
            for f in &f {
                let w = std::f64::consts::TAU * f;
                let y = C64::new(0.0, w * 1e-6 * 100.0);
                let one = C64::new(1.0, 0.0);
                let d = C64::new(1.0, y.im);
                for x in [one, y, y, one] {
                    let x = crate::dense::div(x, d);
                    let k = noise / 2.0f64.sqrt();
                    let (a, b) = (k * r.n(), k * r.n());
                    s.push(C64::new(x.re + a, if *f > 0.0 { x.im + b } else { 0.0 }));
                }
            }
            let net = NPort::new(f, vec![50.0; 2], s).unwrap();
            let r = fit(&net, &Options::default()).unwrap();
            let Some(m) = r.model else {
                bad.push(format!("{noise} {seed}: {}", r.report.reason()));
                continue;
            };
            for f in [1e4, 1e5] {
                let c = -1.0 / (std::f64::consts::TAU * f * part(2, &m.eval(f), 0, Some(1)).im);
                if !((c / 1e-6 - 1.0).abs() < 0.02) || m.s.order() > 6 {
                    bad.push(format!(
                        "{noise} {seed}: C {c:e} at {f:e}, order {}",
                        m.s.order()
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A model that has ten times a small impedance is refused, one that has a tenth or ten times of a large
/// one (the leak of a filter at its parallel resonance) runs with a warning.
#[test]
fn a_large_impedance_refuses_nothing() {
    let mut r = fit(&data("line_loss", 0.0, 1), &Options::default())
        .unwrap()
        .report;
    let mut judged = |impedance: bool, term: usize, at: f64, model: f64, likely: bool| {
        let v = crate::small::Value {
            term,
            data: 1e-3,
            model,
            unsure: 0.01,
            scatter: 0.01,
            at,
        };
        let v1 = vec![1.0, 0.0];
        r.low = vec![(crate::small::Direction { v: v1, impedance }, vec![v])];
        r.findings.clear();
        r.judge(false, likely, false);
        assert_eq!(r.findings.len(), 1);
        // whether a wider limit is enough is not known here
        assert!(!r.findings[0].text.contains("maxerr"));
        r.findings[0].verdict
    };
    for model in [1e-2, 1e-4] {
        for (term, at) in [(0, 1e9), (3, 1e9), (5, 1e9), (0, 0.0)] {
            let low = judged(true, term, at, model, false);
            let refused = matches!(term, 0 | 3) && at > 0.0;
            let want = if refused {
                Verdict::Decline
            } else {
                Verdict::Warning
            };
            assert_eq!(low, want, "{term} {at:e} {model:e}");
            let high = judged(false, term, at, model, false);
            assert_eq!(high, Verdict::Warning, "{term} {at:e} {model:e}");
        }
        // the C to ground at the low end stays as it was, unless S(0) is only the most likely value
        assert_eq!(judged(false, 1, 0.0, model, false), Verdict::Decline);
        for impedance in [true, false] {
            for term in [1, 2] {
                assert_eq!(judged(impedance, term, 0.0, model, true), Verdict::Warning);
            }
        }
        assert_eq!(judged(true, 3, 1e9, model, true), Verdict::Decline);
    }
}

/// Band filters of three resonators at 2.4 GHz: outside the band S21 is noise, whose phase turns at every
/// sample. That asks for no poles.
#[test]
#[cfg_attr(debug_assertions, ignore = "slow in a debug build")]
fn band_filters_with_noise() {
    let f = linear(6e9, 1501);
    for width in [0.02, 0.1, 0.4] {
        let w0 = std::f64::consts::TAU * 2.4e9;
        let (l, c) = (50.0 / (w0 * width), width / (w0 * 50.0));
        let (l2, c2) = (50.0 * width / (2.0 * w0), 2.0 / (w0 * 50.0 * width));
        let els = [
            R(1, 3, 0.2),
            L(3, 4, l),
            C(4, 5, c),
            L(5, 0, l2),
            C(5, 0, c2),
            R(5, 6, 0.2),
            L(6, 7, l),
            C(7, 2, c),
        ];
        let clean = exact(&els, 2, &f);
        let turns = |s: &[C64]| {
            rational::turns(&Samples {
                w: &f[1..],
                f: &s[4..],
                weight: &[],
                at_zero: None,
                floor: &[],
                sums: &[],
            })
        };
        let t = turns(&clean);
        for noise in [0.0, 1e-5, 1e-4, 1e-3] {
            let mut r = Rnd(5);
            let s: Vec<C64> = (clean.iter().enumerate())
                .map(|(k, x)| {
                    let (a, b) = (noise * r.n(), noise * r.n());
                    C64::new(x.re + a, if k < 4 { 0.0 } else { x.im + b })
                })
                .collect();
            let name = format!("{width} {noise}");
            assert!(turns(&s) < t + 0.5, "{name}: {t} {}", turns(&s));
            let net = NPort::new(f.clone(), vec![50.0; 2], s).unwrap();
            let r = fit(&net, &Options::default()).unwrap();
            let m = (r.model).unwrap_or_else(|| panic!("{name}: {}", r.report.reason()));
            let mut e = 0.0;
            for (f, clean) in f.iter().zip(clean.chunks(4)) {
                for (a, b) in m.eval(*f).iter().zip(clean) {
                    let d = abs(sub(*a, *b));
                    if d > e {
                        e = d;
                    }
                }
            }
            println!("{name}: order {}, error {e:.1e}", m.s.order());
            assert!(m.s.order() <= 12, "{name}: order {}", m.s.order());
            assert!(e < 5e-3 + 5.0 * noise, "{name}: {e:e}");
        }
    }
}

/// Single samples that the largest order cannot meet: the search ends above its target. Taking poles out
/// must not use that to raise the error of all others up to the target again (2.9e-3 here).
#[test]
fn a_few_wrong_samples() {
    let (els, p, f) = network("line_loss");
    let f: Vec<f64> = (1..=2000)
        .map(|k| f[f.len() - 1] * k as f64 / 2000.0)
        .collect();
    let (clean, m) = (exact(&els, p, &f), p * p);
    let mut s = clean.clone();
    let wrong = |k: usize| k % 80 == 40;
    for k in (0..f.len()).filter(|k| wrong(*k)) {
        s[k * m].re += 0.01;
    }
    let w: Vec<f64> = f.iter().map(|f| std::f64::consts::TAU * f).collect();
    let weight = vec![1.0; s.len()];
    let mut others = Vec::new();
    for pairs in 4..=12 {
        let samples = Samples {
            w: &w,
            f: &s,
            weight: &weight,
            at_zero: None,
            floor: &[],
            sums: &[],
        };
        let opt = rational::Options {
            start_pairs: Some(pairs),
            max_order: 44,
            ..rational::Options::default()
        };
        let r = rational::fit(&samples, &opt).unwrap();
        let mut e = 0.0;
        for (k, (w, clean)) in w.iter().zip(clean.chunks(m)).enumerate() {
            for (a, b) in r.model.eval(*w).iter().zip(clean) {
                let d = abs(sub(*a, *b));
                if !wrong(k) && d > e {
                    e = d;
                }
            }
        }
        let n = r.model.order();
        println!("{pairs}: order {n}, others {e:.1e}, {:?}", r.end);
        assert_eq!(r.end, rational::End::OrderLimit);
        others.push(e);
    }
    others.sort_by(f64::total_cmp);
    assert!(others[others.len() / 2] < 1.2e-3, "{others:?}");
}

/// S of a capacitor alone is 1e-3 of a reflection: errors that S does not resolve refuse nothing.
#[test]
fn ideal_capacitors() {
    for name in ["ideal_cap", "cap_and_ohm"] {
        let net = data(name, 0.0, 0);
        let r = fit(&net, &Options::default()).unwrap();
        assert_eq!(
            r.report.verdict(),
            Verdict::Ok,
            "{name}: {}",
            r.report.reason()
        );
        let m = r.model.unwrap();
        for (k, f) in net.f().iter().enumerate().skip(1) {
            let (a, b) = (
                part(2, &m.eval(*f), 0, Some(1)),
                part(2, net.at(k), 0, Some(1)),
            );
            assert!(abs(sub(a, b)) < 0.01 * abs(b), "{name} {f:e}: {a:?} {b:?}");
        }
    }
}

/// The row at 0 Hz is one sample: with noise the low end knows R better, without it the row stays.
#[test]
fn the_row_at_zero_and_the_low_end() {
    let clean = data("shunt", 0.0, 0);
    let r = fit(&clean, &Options::default()).unwrap().report;
    assert_eq!(r.s0_mean, 0);
    // scaled for a passive model, no more
    assert!((r.s0.unwrap()[1] - clean.at(0)[1].re).abs() < 2e-6);
    let noisy = data("shunt", 1e-5, 0);
    let ohms = |s: &[C64]| part(2, s, 0, Some(1)).re;
    let r = fit(&noisy, &Options::default()).unwrap();
    assert_eq!(r.report.s0_mean, 1);
    let r0 = ohms(&r.model.unwrap().eval(0.0));
    assert!(
        (r0 / 1e-3 - 1.0).abs() < 0.15,
        "{r0:e}, row {:e}",
        ohms(noisy.at(0))
    );
    // a row that is off by more than the noise is no noise
    let mut s = noisy.s().to_vec();
    for (e, x) in s.iter_mut().take(4).enumerate() {
        x.re += if e == 0 || e == 3 { 1e-4 } else { -1e-4 };
    }
    let other = NPort::new(noisy.f().to_vec(), noisy.z0().to_vec(), s).unwrap();
    let r = fit(&other, &Options::default()).unwrap().report;
    assert_eq!(r.s0_mean, 0);
}

/// A measurement with a gain error in waves over the band, cut to 1 afterwards as some programs do: no
/// passive causal part has this S. The model is as near as any can be, runs with a warning that says so,
/// and is passive. A narrow limit still refuses the file.
#[test]
fn a_file_that_contradicts_itself() {
    let f: Vec<f64> = (0..=300).map(|k| 3e7 * k as f64).collect();
    let els = [
        L(1, 3, 3e-9),
        R(3, 4, 0.4),
        C(4, 0, 1.2e-12),
        L(4, 5, 2.5e-9),
        R(5, 2, 0.3),
        C(2, 0, 0.6e-12),
        C(4, 6, 0.5e-12),
        L(6, 7, 2e-9),
        R(7, 0, 0.1),
    ];
    let clean = exact(&els, 2, &f);
    let cut = |by: f64| {
        let mut s = clean.clone();
        for (f, m) in f.iter().zip(s.chunks_mut(4)) {
            let k = 1.0 + by * fs_libm::sin(11.0 * f / 9e9);
            m.iter_mut().for_each(|x| *x = C64::new(k * x.re, k * x.im));
            let top = largest_singular_value(2, m);
            if top > 1.0 {
                m.iter_mut()
                    .for_each(|x| *x = C64::new(x.re / top, x.im / top));
            }
        }
        NPort::new(f.clone(), vec![50.0; 2], s).unwrap()
    };
    let run = |allow: f64| Options {
        allow,
        ..Options::default()
    };
    let against = |c: &Cause| matches!(c, Cause::Contradiction { .. });
    let o = fit(&cut(0.2), &run(0.03)).unwrap();
    let text = o.report.reason();
    assert!(
        has(&o.report, Verdict::Warning, against),
        "{text} {:?}",
        o.report.findings
    );
    // nor does such a file tell a small impedance
    let low = |f: &&Finding| matches!(f.cause, Cause::LowEnd { .. });
    let low = o.report.findings.iter().find(low).unwrap();
    assert!(low.text.contains("does not tell this better"), "{low:?}");
    let model = o.model.unwrap();
    passive_on_a_dense_grid(&model, &f);
    let o = fit(&cut(0.2), &run(0.01)).unwrap();
    assert!(o.model.is_none());
    let o = fit(&cut(0.0), &run(0.03)).unwrap();
    assert!(o.model.is_some() && !has(&o.report, Verdict::Warning, against));
}

/// A line of 70 ohm and 0.5 ns with 6 samples per turn of its phase: it takes more than one pole for two
/// samples, and between them the model is right too.
#[test]
fn a_coarse_sweep_of_a_line() {
    let at = |f: f64| {
        // one way: the delay and a loss of one pole at 30 GHz
        let (si, co) = fs_libm::sincos(-std::f64::consts::TAU * 5e-10 * f);
        let x = f / 3e10;
        let k = 1.0 / (1.0 + x * x);
        let t = C64::new(k * (co + x * si), k * (si - x * co));
        let g = 20.0 / 120.0;
        let (one, tt) = (C64::new(1.0, 0.0), mul(t, t));
        let back = sub(one, scale(tt, g * g));
        let r = div(scale(sub(one, tt), g), back);
        let d = div(scale(t, 1.0 - g * g), back);
        [r, d, d, r]
    };
    let f: Vec<f64> = (0..57).map(|k| 3.5e8 * k as f64).collect();
    let s = f.iter().flat_map(|f| at(*f)).collect();
    let net = NPort::new(f, vec![50.0; 2], s).unwrap();
    let o = fit(&net, &Options::default()).unwrap();
    let m = o.model.unwrap();
    let mut top = 0.0;
    for k in 0..896 {
        let f = 2.1875e7 * k as f64;
        for (x, y) in m.s.eval(std::f64::consts::TAU * f).iter().zip(at(f)) {
            let d = abs(sub(*x, y));
            top = if d > top { d } else { top };
        }
    }
    // with at most one pole for two samples there is no model
    assert!(m.s.order() > 28 && top < 0.005, "{} {top}", m.s.order());
}

/// A cable of 10 ns with 2 % too much from 0 Hz on (case 12 of the comparison with ADS). At its resonances
/// the data shows 1 ohm less than there is, by the same error: no reason to refuse it.
#[test]
fn a_cable_with_gain_from_0_hz_on() {
    let f: Vec<f64> = (0..=500).map(|k| 2e6 * k as f64).collect();
    let mut s = Vec::new();
    for f in &f {
        // one pole at 2 GHz
        let (si, co) = fs_libm::sincos(-std::f64::consts::TAU * 1e-8 * f);
        let x = f / 2e9;
        let k = 1.02 / (1.0 + x * x);
        let t = C64::new(k * (co + x * si), k * (si - x * co));
        s.extend([C64::new(0.0, 0.0), t, t, C64::new(0.0, 0.0)]);
    }
    let net = NPort::new(f.clone(), vec![50.0; 2], s).unwrap();
    let o = Options {
        allow: 0.03,
        ..Options::default()
    };
    let o = fit_within(&net, &o, 1.4e11, &mut |_, _| ()).unwrap();
    let gain = |c: &Cause| matches!(c, Cause::Gain { .. });
    let low = |c: &Cause| matches!(c, Cause::LowEnd { .. });
    assert!(has(&o.report, Verdict::Warning, gain));
    assert!(
        has(&o.report, Verdict::Warning, low),
        "{:?}",
        o.report.findings
    );
    let model = o.model.unwrap_or_else(|| panic!("{}", o.report.reason()));
    passive_on_a_dense_grid(&model, &f);
    // the constant term is close to 1, and the first check missed 3e-4 at twice the band
    for k in 0..=200_000 {
        let w = 1e5 * f64::from(k);
        let s = passive::sigma_from(2, &model.s.eval(w), 1.0);
        assert!(s.is_none_or(|s| s <= 1.0 + 1e-14), "{s:?} at {w}");
    }
}

/// A passive part whose data has 2 % too much: the model is passive and off by that, so it runs with the
/// usual limit of a run and says both.
#[test]
fn a_passive_part_with_gain_in_its_data() {
    let f: Vec<f64> = (0..=200).map(|k| 2e7 * k as f64).collect();
    let els = [
        L(1, 4, 1e-9),
        R(4, 3, 0.01),
        C(3, 0, 0.5e-12),
        L(3, 2, 1e-9),
        R(1, 2, 5e3),
    ];
    let mut s = exact(&els, 2, &f);
    for x in s.iter_mut().skip(4) {
        *x = C64::new(1.02 * x.re, 1.02 * x.im);
    }
    let net = NPort::new(f.clone(), vec![50.0; 2], s).unwrap();
    let run = |allow: f64, active: bool| {
        let o = Options {
            allow,
            active,
            ..Options::default()
        };
        fit_within(&net, &o, 1.4e10, &mut |_, _| ()).unwrap()
    };
    let gain = |c: &Cause| matches!(c, Cause::Gain { .. });
    let o = run(0.03, false);
    assert!(
        has(&o.report, Verdict::Warning, gain),
        "{:?}",
        o.report.findings
    );
    let model = o.model.unwrap_or_else(|| panic!("{}", o.report.reason()));
    passive_on_a_dense_grid(&model, &f);
    let e = o.report.after.unwrap();
    assert!(e.max > 0.015 && e.max < 0.03, "{e:?}");
    assert!(run(0.0, false).model.is_none());
    // active=1: the data as they are
    let o = run(0.0, true);
    assert!(o.report.after.unwrap().max < 2e-3, "{:?}", o.report.after);
}

/// An amplifier with one bad sample: nothing bounds a resonance between two samples there, so no pole of
/// the model is narrower than the grid can show. A passive file is not touched by that.
#[test]
fn a_model_with_gain_has_no_narrow_resonance() {
    let bad = |by: f64| {
        changed(&data("line_loss", 0.0, 0), |k, e, x| {
            let more = if k == 200 && (e == 1 || e == 2) {
                0.05
            } else {
                0.0
            };
            C64::new(by * x.re + more, by * x.im)
        })
    };
    let narrow = |c: &Cause| matches!(c, Cause::NarrowResonance { .. });
    let o = Options {
        allow: 0.1,
        active: true,
        ..Options::default()
    };
    let o = fit(&bad(3.0), &o).unwrap();
    assert!(o.report.findings.iter().all(|f| !narrow(&f.cause)));
    let e = o.report.after.unwrap();
    assert!(o.model.is_some() && e.max < 0.06, "{}", o.report.reason());
    let o = fit(&bad(1.0), &Options::default()).unwrap();
    assert!(has(&o.report, Verdict::Warning, narrow));
}

/// An amplifier whose output has a resonance of the half width `a` at `at` (Hz), points every 100 MHz with the
/// error `noise`; its model with the limits of a run and the largest error of S22 on a fine grid around it.
fn sharp_amplifier(a: f64, at: f64, noise: f64) -> (Outcome, f64) {
    let res = |f: f64| {
        let one = |d: f64| {
            let y = a * a + d * d;
            C64::new(0.8 * a * a / y, -0.8 * a * d / y)
        };
        let (x, y) = (one(f - at), one(f + at));
        C64::new(0.1 + x.re + y.re, x.im + y.im)
    };
    let f: Vec<f64> = (0..=100).map(|k| 1e8 * k as f64).collect();
    let mut s = Vec::new();
    for f in &f {
        let x = f / 5e9;
        let g = 3.0 / (1.0 + x * x);
        // S11, S12, S21, S22
        s.extend([
            C64::new(0.1, 0.0),
            C64::new(0.0, 0.0),
            C64::new(g, -g * x),
            res(*f),
        ]);
    }
    let mut r = Rnd(7);
    for x in &mut s {
        *x = C64::new(x.re + noise * r.n(), x.im + noise * r.n());
    }
    let net = NPort::new(f, vec![50.0; 2], s).unwrap();
    let o = Options {
        allow: 0.03,
        active: true,
        ..Options::default()
    };
    let o = fit(&net, &o).unwrap();
    let mut top = 0.0;
    if let Some(m) = &o.model {
        for k in -400..=400 {
            let f = at + 0.05 * a * f64::from(k);
            let d = abs(sub(m.s.eval(std::f64::consts::TAU * f)[3], res(f)));
            top = if d > top { d } else { top };
        }
    }
    (o, top)
}

/// Resonances sharper than half the step, where that limit leaves no model: 0.12 steps, 8 MHz beside a point that
/// shows 0.83 of it, and 0.02 steps, of which no point shows more than 0.07 but the clean flanks tell the rest.
/// The model is right between the points too.
#[test]
fn an_amplifier_with_a_resonance_as_narrow_as_the_grid() {
    let narrow = |c: &Cause| matches!(c, Cause::NarrowResonance { .. });
    for (a, at) in [(1.2e7, 6.008e9), (2e6, 6.03e9)] {
        let (o, top) = sharp_amplifier(a, at, 0.0);
        assert!(o.model.is_some(), "{a}: {}", o.report.reason());
        assert!(has(&o.report, Verdict::Warning, narrow), "{a} {top}");
        assert!(top < 0.01, "{a}: {top}");
    }
    // with noise the data may leave the height open: a model that is off between the points says so
    for (a, at) in [
        (1.2e7, 6.008e9),
        (2e6, 6.03e9),
        (6e6, 6.02e9),
        (6e5, 6.01e9),
    ] {
        for noise in [1e-5, 1e-4, 1e-3] {
            let (o, top) = sharp_amplifier(a, at, noise);
            assert!(o.model.is_some(), "{a} {noise}: {}", o.report.reason());
            let warns = has(&o.report, Verdict::Warning, narrow);
            assert!(top < 0.05 || warns, "{a} {noise}: {top}");
            // "the model does not show it" is said only of a model that does not
            let missing = |f: &&Finding| f.text.contains("the model does not show it");
            if let Some(f) = o.report.findings.iter().find(missing) {
                let Cause::NarrowResonance { f: at, .. } = f.cause else {
                    panic!("{}", f.text)
                };
                let m = o.model.as_ref().unwrap();
                for (p, res) in m.s.poles.iter().zip(m.s.residues().chunks(4)) {
                    let near = (p.im / std::f64::consts::TAU - at).abs() < 1e8;
                    let high = res.iter().any(|x| abs(*x) > 0.1 * p.re.abs());
                    let sharp = p.re.abs() < 0.49 * std::f64::consts::TAU * 1e8;
                    assert!(!(near && high && sharp), "{a} {noise}: {}", f.text);
                }
            }
        }
    }
}

/// One entry with the sign of its imaginary part changed: refused, and the refusal names it.
#[test]
fn an_entry_with_the_wrong_sign_is_named() {
    let net = data("line_mism", 0.0, 0);
    let bad = changed(
        &net,
        |_, e, x| {
            if e == 3 { C64::new(x.re, -x.im) } else { x }
        },
    );
    let o = Options {
        allow: 0.03,
        ..Options::default()
    };
    let o = fit(&bad, &o).unwrap();
    let text = o.report.reason();
    assert!(o.model.is_none());
    assert!(text.contains("the phase of S22 runs backwards"), "{text}");
    assert!(
        !fit(&net, &Options::default())
            .unwrap()
            .report
            .reason()
            .contains("backwards")
    );
}

/// A port that is open in every row next to a measured line, and a file with one side only.
#[test]
fn a_port_that_is_open_or_was_not_measured() {
    let net = data("line_loss", 3e-4, 0);
    let one = C64::new(1.0, 0.0);
    let s = net.s().chunks(4).flat_map(|m| {
        let z = C64::new(0.0, 0.0);
        [m[0], m[1], z, m[2], m[3], z, z, z, one]
    });
    let open = NPort::new(net.f().to_vec(), vec![50.0; 3], s.collect()).unwrap();
    let hidden = |c: &Cause| matches!(c, Cause::NoiseHidesImpedance { .. });
    let o = fit(&open, &Options::default()).unwrap();
    assert!(o.model.is_some(), "{}", o.report.reason());
    assert!(o.report.findings.iter().all(|f| !hidden(&f.cause)));

    // S12 = S22 = 1
    let half = changed(&net, |_, e, x| if e % 2 == 1 { one } else { x });
    let o = Options {
        active: true,
        ..Options::default()
    };
    let text = fit(&half, &o).unwrap().report.reason();
    assert!(text.contains("S12 and S22 are 1 in every row"), "{text}");
    // an ideal connection is none
    let thru = changed(&net, |_, e, _| {
        C64::new(if e == 1 || e == 2 { 1.0 } else { 0.0 }, 0.0)
    });
    let o = fit(&thru, &Options::default()).unwrap();
    assert!(o.model.is_some(), "{}", o.report.reason());
}

/// A transistor with the inductances of its package, S in 50 ohm rounded to three digits as in a data
/// sheet. `gm` in S with a delay of `late` s, `l` in H.
fn transistor(f: &[f64], gm: f64, late: f64, l: f64) -> NPort {
    let c = |re: f64, im: f64| C64::new(re, im);
    let sum = |a: C64, b: C64| C64::new(a.re + b.re, a.im + b.im);
    let round = |x: f64| (x * 1e3).round() / 1e3;
    let mut out = vec![];
    for f in f {
        let w = std::f64::consts::TAU * f;
        let (gs, gd, ds) = (0.4e-12 * w, 0.05e-12 * w, 0.1e-12 * w);
        let y = [
            c(1e-5, gs + gd),
            c(0.0, -gd),
            c(
                gm * fs_libm::cos(w * late),
                -gm * fs_libm::sin(w * late) - gd,
            ),
            c(5e-3, ds + gd),
        ];
        let det = sub(mul(y[0], y[3]), mul(y[1], y[2]));
        let source = c(0.5, 0.1 * l * w);
        let own = c(2.0, l * w);
        let z = [
            sum(sum(div(y[3], det), source), own),
            sum(div(scale(y[1], -1.0), det), source),
            sum(div(scale(y[2], -1.0), det), source),
            sum(sum(div(y[0], det), source), own),
        ];
        // S = 1 - 2 (Z / 50 + 1)^-1
        let a = [0, 1, 2, 3].map(|q| {
            let one = if q == 0 || q == 3 { 1.0 } else { 0.0 };
            c(z[q].re / 50.0 + one, z[q].im / 50.0)
        });
        let det = sub(mul(a[0], a[3]), mul(a[1], a[2]));
        for (q, x) in [a[3], scale(a[1], -1.0), scale(a[2], -1.0), a[0]]
            .iter()
            .enumerate()
        {
            let one = if q == 0 || q == 3 { 1.0 } else { 0.0 };
            let x = div(*x, det);
            out.push(c(round(one - 2.0 * x.re), round(-2.0 * x.im)));
        }
    }
    NPort::new(f.to_vec(), vec![50.0; 2], out).unwrap()
}

/// Tables of a transistor with few points: the plain fit of each has poles far above the band that grow
/// with 10 or 500 ohm at the ports, which the samples do not show. The model that is used has none.
#[test]
fn a_model_with_gain_stays_quiet_with_other_loads() {
    for (top, points, gm, late, l) in [
        (6e9, 12, 0.06, 1e-12, 0.3e-9),
        (3e9, 24, 0.15, 5e-12, 0.3e-9),
        (10e9, 16, 0.15, 1e-12, 0.3e-9),
        (3e9, 12, 0.15, 1e-12, 0.8e-9),
        (6e9, 10, 0.15, 5e-12, 0.8e-9),
    ] {
        let f: Vec<f64> = (1..=points)
            .map(|k| top * f64::from(k) / f64::from(points))
            .collect();
        let net = transistor(&f, gm, late, l);
        let q = crate::block::quality(&net).unwrap();
        let s0 = crate::block::dc_value(&net, &Dc::Data, &q, true)
            .unwrap()
            .s0;
        let o = Options {
            dc: Dc::Values(s0),
            active: true,
            ..Options::default()
        };
        let o = fit(&net, &o).unwrap();
        let m = o
            .model
            .unwrap_or_else(|| panic!("{top} {points}: {}", o.report.reason()));
        let e = o.report.after.unwrap();
        assert!(e.weighted < 0.01, "{top} {points}: {e:?}");
        let w: Vec<f64> = f.iter().map(|f| std::f64::consts::TAU * f).collect();
        let g = crate::loads::grows(&m.s, &[50.0; 2], &w, net.s()).unwrap();
        assert!(g.is_none(), "{top} {points}");
        let grows = |c: &Cause| matches!(c, Cause::Grows { .. });
        assert!(o.report.findings.iter().all(|f| !grows(&f.cause)));
    }
}

/// A resistor with a little L and C, turned by a few degrees and with a smooth ripple of its magnitude, as after
/// smoothing or an inexact de-embedding: no passive part has these values. Many poles follow them and nothing
/// makes that model passive; few poles stay near. With a narrower limit the file is refused, and the error of that
/// model is named.
#[test]
fn a_smooth_resistor_that_no_passive_part_has() {
    let f: Vec<f64> = (0..144).map(|k| 10e6 + 350e6 * f64::from(k)).collect();
    let els = [
        T(1, 3, 50.0, 1e-12),
        T(2, 4, 50.0, 1e-12),
        L(3, 5, 50e-12),
        R(5, 4, 50.0),
        C(5, 4, 10e-15),
        C(3, 0, 5e-15),
        C(4, 0, 5e-15),
    ];
    let part = NPort::new(f.clone(), vec![50.0; 2], exact(&els, 2, &f)).unwrap();
    for (seed, max_peak, runs) in [(1, 0.1, true), (3, 0.1, true), (3, 0.03, false)] {
        let mut rnd = Rnd(seed);
        let waves: Vec<(f64, f64)> = (0..12)
            .map(|_| (3e9 + 5e9 * (1.0 + rnd.u()), 3.2 * rnd.u()))
            .collect();
        let turn = -3f64.to_radians();
        let turn = C64::new(fs_libm::cos(turn), fs_libm::sin(turn));
        let net = changed(&part, |k, e, x| {
            let own = &waves[4 * [0, 1, 1, 2][e]..][..4];
            let wave = |(d, p): &(f64, f64)| fs_libm::cos(std::f64::consts::TAU * f[k] / d + p);
            let m = 1.0 + 0.01 * own.iter().map(wave).sum::<f64>();
            mul(x, scale(turn, m))
        });
        let q = crate::block::quality(&net).unwrap();
        let s0 = crate::block::dc_value(&net, &Dc::Data, &q, false)
            .unwrap()
            .s0;
        let o = Options {
            dc: Dc::Values(s0),
            allow: 0.03,
            max_peak,
            ..Options::default()
        };
        let o = fit(&net, &o).unwrap();
        let (e, why) = (o.report.after.unwrap(), o.report.reason());
        assert_eq!(o.model.is_some(), runs, "{seed} {max_peak}: {why}");
        let gone = |c: &Cause| matches!(c, Cause::NotPassive { .. });
        assert!(
            !has(&o.report, Verdict::Decline, gone),
            "{seed} {max_peak}: {why}"
        );
        assert!(
            e.weighted < 0.03 && e.max < 0.05,
            "{seed} {max_peak}: {e:?}"
        );
        // more points would not help
        assert!(!why.contains("too few"), "{seed} {max_peak}: {why}");
        if let Some(m) = o.model {
            passive_on_a_dense_grid(&m, &f);
        }
    }
}

/// Ten points per decade of a line of 0.8 ns up to 10 GHz, where the phase turns between two points. The fit
/// meets the points and swings between them; the refusal says where, not what the correction made of it.
#[test]
fn a_grid_too_coarse_for_the_part_is_named() {
    let f: Vec<f64> = (0..=60)
        .map(|k| 1e4 * fs_libm::pow(10.0, 0.1 * f64::from(k)))
        .collect();
    let els = [
        R(1, 3, 2.0),
        T(3, 4, 75.0, 8e-10),
        R(4, 2, 2.0),
        C(1, 0, 2e-13),
        C(2, 0, 3e-13),
    ];
    let net = NPort::new(f.clone(), vec![50.0; 2], exact(&els, 2, &f)).unwrap();
    let r = fit(&net, &Options::default()).unwrap().report;
    let before = &r.passivity.as_ref().unwrap().correction.before;
    let at = before.at / std::f64::consts::TAU;
    assert!(before.sigma > 2.0 && at > 1e9 && at < 1e10, "{before:?}");
    let text = r
        .findings
        .iter()
        .find(|f| matches!(f.cause, Cause::NotPassive { .. }));
    let text = &text.expect("no passive model").text;
    assert!(
        text.contains(&hz(at)) && text.contains("a file with more points there"),
        "{text}"
    );
}

/// A supply plane: 5 x 5 nodes of R and L with C to ground, four ports. With `alone` R rises with the frequency
/// without the inductance that belongs to it.
fn plane(f: &[f64], alone: bool) -> NPort {
    let mut rnd = Rnd(7);
    let mut near = |x: f64| x * (1.0 + 0.2 * rnd.u());
    // the ports first, then the others
    let node = |i: usize, j: usize| 1 + (7 * (5 * i + j)) % 25;
    let mut els = Vec::new();
    let mut mid = 25;
    for i in 0..5 {
        for j in 0..5 {
            els.push(C(node(i, j), 0, near(120e-12)));
            for (a, b) in [(i + 1, j), (i, j + 1)] {
                if a < 5 && b < 5 {
                    mid += 1;
                    els.push(R(node(i, j), mid, 6e-3));
                    els.push(L(mid, node(a, b), near(0.5e-9)));
                }
            }
        }
    }
    let at = |f: &f64| {
        let k = if alone { (1.0 + f / 1e7).sqrt() } else { 4.0 };
        let own = els.iter().map(|e| match *e {
            R(a, b, r) => R(a, b, k * r),
            e => e,
        });
        exact(&own.collect::<Vec<E>>(), 4, &[*f])
    };
    NPort::new(f.to_vec(), vec![50.0; 4], f.iter().flat_map(at).collect()).unwrap()
}

/// Its model with the value at 0 Hz given, passive, and the largest error of S between the points.
fn plane_model(f: &[f64], alone: bool) -> (Report, f64) {
    let dc = plane(&[0.0], alone).s().iter().map(|x| x.re).collect();
    let o = Options {
        allow: 0.03,
        dc: Dc::Values(dc),
        ..Options::default()
    };
    let o = fit(&plane(f, alone), &o).unwrap();
    let m = o
        .model
        .unwrap_or_else(|| panic!("{alone}: {}", o.report.reason()));
    passive_on_a_dense_grid(&m, f);
    let between: Vec<f64> = f.windows(2).map(|f| 0.5 * (f[0] + f[1])).collect();
    let exact = plane(&between, alone);
    let mut off = 0.0f64;
    for (f, s) in between.iter().zip(exact.s().chunks(16)) {
        for (a, b) in m.s.eval(std::f64::consts::TAU * f).iter().zip(s) {
            let d = abs(sub(*a, *b));
            off = if d <= off { off } else { d };
        }
    }
    (o.report, off)
}

/// No poles meet a file whose R rises alone; above the band the fit ran away, and its correction never came to
/// an end. Now the model is as near as the file allows, also between the points.
#[test]
fn a_supply_plane() {
    for (alone, most) in [(false, 1e-5), (true, 5e-3)] {
        let (r, off) = plane_model(&linear(2.5e9, 161), alone);
        assert!(off < most, "{alone}: {off}");
        assert!(!has(&r, Verdict::Warning, |c| matches!(
            c,
            Cause::Spacing { .. }
        )));
    }
}

/// 81 logarithmic points for the same plane. With as many poles as they allow the model swings between them; it
/// gets fewer, and a warning from where on the points are too far apart.
#[test]
fn a_supply_plane_with_logarithmic_points() {
    let f: Vec<f64> = (0..81)
        .map(|k| 1e6 * fs_libm::pow(2500.0, f64::from(k) / 80.0))
        .collect();
    let (r, _) = plane_model(&f, true);
    let from = r.findings.iter().find_map(|f| match f.cause {
        Cause::Spacing { f } => Some(f),
        _ => None,
    });
    assert!(
        from.is_some_and(|f| f > 3e8 && f < 1.5e9),
        "{:?}",
        r.findings
    );
}
