use super::*;

const U: f64 = 1e-6;
const P: f64 = 1e-12;

/// Self-made lines: symmetric skin effect `r0 sqrt(1 + s k)` per entry and a wideband Debye
/// dielectric.
struct Test {
    n: usize,
    l: Vec<f64>,
    c: Vec<f64>,
    r0: Vec<f64>,
    rs: Vec<f64>,
    g0: f64,
    tand: f64,
    /// `r0 + (1 + j) sqrt(f) rs` instead (L grows without limit towards 0 Hz).
    sum: bool,
}

impl Test {
    fn law(&self, w: f64, z: &mut [C64], y: &mut [C64]) {
        let pi = std::f64::consts::PI;
        for e in 0..self.n * self.n {
            let (r0, rs) = (self.r0[e], self.rs[e]);
            let q = if r0 > 0.0 {
                scale(eig::sqrt(C64::new(1.0, w * rs * rs / (pi * r0 * r0))), r0)
            } else {
                ZERO
            };
            let q = if self.sum {
                let x = (w / (2.0 * pi)).sqrt() * rs;
                C64::new(r0 + x, x)
            } else {
                q
            };
            z[e] = C64::new(q.re, q.im + w * self.l[e]);
            let (a, b) = (2.0 * pi * 1e4, 2.0 * pi * 1e13);
            let re = 0.5 * fs_libm::log((b * b + w * w) / (a * a + w * w));
            let im = fs_libm::atan(w / b) - fs_libm::atan(w / a);
            let k = 2.0 / pi * self.tand;
            let c = self.c[e];
            y[e] = C64::new(-w * c * k * im, w * c * (1.0 + k * re));
            if e % (self.n + 1) == 0 {
                y[e].re += self.g0;
            }
        }
    }
}

fn one(l: f64, c: f64, r0: f64, rs: f64, tand: f64) -> Test {
    Test {
        n: 1,
        l: vec![l * U],
        c: vec![c * P],
        r0: vec![r0],
        rs: vec![rs],
        g0: 0.0,
        tand,
        sum: false,
    }
}

fn full(n: usize, t: &[f64], k: f64) -> Vec<f64> {
    let mut m = vec![0.0; n * n];
    let mut q = 0;
    for i in 0..n {
        for j in 0..=i {
            m[i * n + j] = t[q] * k;
            m[j * n + i] = t[q] * k;
            q += 1;
        }
    }
    m
}

fn case(name: &str) -> Test {
    match name {
        "board" => one(0.333, 133.0, 5.0, 6e-4, 0.02),
        "low loss" => one(0.333, 133.0, 0.01, 1e-5, 1e-5),
        "chip" => one(0.4, 120.0, 5000.0, 1e-3, 0.001),
        "no skin" => one(0.4, 120.0, 5000.0, 0.0, 0.0),
        "eight" => {
            let tri = |f: &dyn Fn(usize, usize) -> f64| -> Vec<f64> {
                (0..64)
                    .map(|e| f((e / 8).max(e % 8), (e / 8).min(e % 8)))
                    .collect()
            };
            let falling = |k: f64, i: usize, j: usize| (1..i - j).fold(1.0, |v, _| v * k);
            Test {
                n: 8,
                l: tri(&|i, j| {
                    U * if i == j {
                        0.35 * (1.0 + 0.01 * i as f64)
                    } else {
                        0.07 * falling(0.35, i, j)
                    }
                }),
                c: tri(&|i, j| {
                    P * match i - j {
                        0 => 125.0,
                        1 => -10.0,
                        _ => -falling(0.3, i, j + 1),
                    }
                }),
                r0: tri(&|i, j| if i == j { 5.5 } else { 0.5 }),
                rs: tri(&|i, j| if i == j { 6e-4 } else { 6e-5 }),
                g0: 0.0,
                tand: 0.02,
                sum: false,
            }
        }
        // L, C and R of a deck that was refused (its dielectric is another one). Six delays at
        // 0.1 m and 20 GHz: the search asks for 135 unknowns per conductor, the limit is 125
        "lossy eight" => {
            let at = |f: &dyn Fn(usize) -> f64| {
                (0..64).map(|e: usize| f((e / 8).abs_diff(e % 8))).collect()
            };
            let own = |a: f64, b: f64| at(&|d| if d == 0 { a } else { b });
            Test {
                c: at(&|d| {
                    P * if d == 0 {
                        130.0
                    } else {
                        (1..d).fold(-12.0, |v, _| 0.3 * v)
                    }
                }),
                r0: own(6.0, 0.4),
                rs: own(1.1e-3, 1e-4),
                tand: 0.011,
                sum: true,
                ..case("eight")
            }
        }
        // every conductor has its own delay, and neighbours couple
        "nine" => {
            let at = |f: &dyn Fn(usize, usize) -> f64| -> Vec<f64> {
                (0..81)
                    .map(|e: usize| f((e / 9).abs_diff(e % 9), e / 9))
                    .collect()
            };
            let own = |a: f64, b: f64| at(&|d, _| if d == 0 { a } else { b });
            let falling = |a: f64, k: f64, d: usize| (1..d).fold(a, |v, _| v * k);
            Test {
                n: 9,
                l: at(&|d, i| {
                    U * if d == 0 {
                        0.35 * (1.0 + 0.1 * i as f64)
                    } else {
                        falling(0.07, 0.35, d)
                    }
                }),
                c: at(&|d, _| {
                    P * if d == 0 {
                        125.0
                    } else {
                        falling(-10.0, 0.1, d)
                    }
                }),
                r0: own(5.5, 0.5),
                rs: own(6e-4, 6e-5),
                g0: 0.0,
                tand: 0.02,
                sum: false,
            }
        }
        "cable" => one(0.25, 100.0, 0.15, 1.2e-4, 5e-4),
        "sum" => Test {
            sum: true,
            ..one(0.25, 100.0, 0.15, 1.2e-4, 0.0)
        },
        "pair" => Test {
            n: 2,
            l: full(2, &[0.35, 0.07, 0.35], U),
            c: full(2, &[120.0, -9.0, 120.0], P),
            r0: full(2, &[5.0, 0.5, 5.0], 1.0),
            rs: full(2, &[6e-4, 6e-5, 6e-4], 1.0),
            g0: 0.0,
            tand: 0.02,
            sum: false,
        },
        "equal" => {
            // homogeneous: C = L^-1 / v^2
            let l = full(2, &[0.35, 0.05, 0.35], U);
            let det = (l[0] * l[3] - l[1] * l[2]) * 1.5e8 * 1.5e8;
            Test {
                c: vec![l[3] / det, -l[1] / det, -l[2] / det, l[0] / det],
                l,
                ..case("pair")
            }
        }
        "unequal" => Test {
            l: full(2, &[0.35, 0.06, 0.30], U),
            c: full(2, &[60.0, -5.0, 300.0], P),
            r0: full(2, &[8.0, 1.0, 3.0], 1.0),
            rs: full(2, &[8e-4, 1e-4, 4e-4], 1.0),
            ..case("pair")
        },
        // a regular bus: the modes lie 2 to 8 rad apart at 0.2 m and 10 GHz
        "bus" => Test {
            n: 4,
            l: full(
                4,
                &[
                    0.35, 0.07, 0.3535, 0.0245, 0.07, 0.357, 0.008_575, 0.0245, 0.07, 0.3605,
                ],
                U,
            ),
            c: full(
                4,
                &[
                    125.0, -10.0, 125.0, -1.0, -10.0, 125.0, -0.3, -1.0, -10.0, 125.0,
                ],
                P,
            ),
            r0: full(4, &[5.5, 0.5, 5.5, 0.5, 0.5, 5.5, 0.5, 0.5, 0.5, 5.5], 1.0),
            rs: full(4, &[6.0, 0.6, 6.0, 0.6, 0.6, 6.0, 0.6, 0.6, 0.6, 6.0], 1e-4),
            g0: 0.0,
            tand: 0.02,
            sum: false,
        },
        // strips of 0.15 mm, 0.15 mm apart, 0.1 mm above the plane, under solder mask; from a field
        // solver. The eigenvectors turn where R = w L (1 MHz)
        "microstrip" => Test {
            n: 4,
            l: full(
                4,
                &[
                    0.3463, 0.0417, 0.3453, 0.01179, 0.04155, 0.3453, 0.00519, 0.01179, 0.0417,
                    0.3463,
                ],
                U,
            ),
            c: full(
                4,
                &[
                    111.3, -8.171, 112.07, -1.037, -8.093, 112.07, -0.457, -1.037, -8.171, 111.3,
                ],
                P,
            ),
            r0: full(4, &[7.6, 0.2, 7.6, 0.2, 0.2, 7.6, 0.2, 0.2, 0.2, 7.6], 1.0),
            rs: full(
                4,
                &[19.8, 2.75, 19.8, 0.89, 2.75, 19.8, 0.42, 0.89, 2.75, 19.8],
                1e-4,
            ),
            g0: 0.0,
            tand: 0.015,
            sum: true,
        },
        "four" => Test {
            n: 4,
            l: full(
                4,
                &[0.35, 0.07, 0.34, 0.02, 0.07, 0.33, 0.01, 0.02, 0.06, 0.36],
                U,
            ),
            c: full(
                4,
                &[
                    120.0, -10.0, 125.0, -1.0, -10.0, 128.0, -0.3, -1.0, -8.0, 118.0,
                ],
                P,
            ),
            r0: full(4, &[5.5, 0.5, 6.5, 0.5, 0.5, 5.5, 0.5, 0.5, 0.5, 4.5], 1.0),
            rs: full(4, &[6.6, 0.6, 7.6, 0.6, 0.6, 6.6, 0.6, 0.6, 0.6, 5.6], 1e-4),
            g0: 0.0,
            tand: 0.02,
            sum: false,
        },
        _ => unreachable!(),
    }
}

fn run(name: &str, len: f64, f_max: f64) -> (Model, Report) {
    let t = case(name);
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    // C at high frequency = the constant of the law
    let line = Line {
        n: t.n,
        len,
        law: &law,
        l: &t.l,
        c: &t.c,
        reference: None,
    };
    // a test run shares its machine; the number of threads changes no bit
    crate::linalg::limit_threads(2);
    fit(&line, 2.0 * std::f64::consts::PI * f_max, 1e-3).unwrap()
}

/// Every kind of line: short and long (also at the limit of the form without a delay), low and very
/// high loss, one to eight conductors, equal and strongly unequal delays. The error stays well
/// below the limit of the element (1e-2), S and its transpose agree, and nothing above 1 shows up on
/// a dense grid of true phases (the correction works with free ones).
#[test]
fn lines_of_all_kinds() {
    let list = [
        ("board", 0.005, 1e10, 3e-3),
        ("board", 0.05, 1e10, 3e-3),
        ("board", 0.5, 1e10, 3e-3),
        ("board", 5.0, 1e10, 3e-3),
        ("low loss", 0.005, 2e10, 1e-3),
        ("low loss", 0.5, 1e10, 1e-3),
        ("chip", 0.05, 1e10, 1e-3),
        ("chip", 0.002, 1e10, 1e-3),
        ("no skin", 0.002, 1.1e10, 1e-3),
        ("no skin", 0.002, 3.333e10, 2e-3),
        ("no skin", 0.004, 2e10, 1e-3),
        ("cable", 5.0, 1e10, 2e-3),
        ("pair", 0.5, 1e10, 5e-3),
        ("equal", 0.5, 1e10, 3e-3),
        ("unequal", 0.5, 1e10, 5e-3),
        ("bus", 0.2, 1e10, 5e-3),
        ("bus", 0.05, 1e10, 5e-3),
        ("four", 0.2, 1e10, 5e-3),
        ("four", 0.005, 3e10, 5e-3),
        ("eight", 0.02, 1e10, 3e-3),
        // two to four delays: a pole search on the parts of the eigenvectors ended at 2e-1
        ("microstrip", 0.1, 1e10, 2e-3),
        ("microstrip", 0.3, 1e10, 2e-3),
        ("microstrip", 0.2, 2e10, 2e-3),
        ("eight", 0.1, 1e10, 3e-3),
        // too large at first
        ("lossy eight", 0.1, 2e10, 3e-3),
    ];
    let results = crate::linalg::each(list.len(), 1e9, |k| {
        let (name, len, f, limit) = list[k];
        let (m, r) = run(name, len, f);
        let q = |f: &[Rational]| f.iter().map(Rational::order).collect::<Vec<_>>();
        let grid = [r.band.0, r.band.1];
        let (dense, at) = passive::largest(&m, &grid, if m.n > 4 { 4 } else { 10 });
        let dense = dense - 1.0;
        let asymmetry = passive::asymmetry(&m, r.band.1);
        let text = format!(
            "{name:8} {len:5} m {f:.1e} Hz: {} delay(s), order {} {:?} {:?}, error {:.1e}, sigma-1 {:.1e} \
             -> {:.1e}, dense {dense:.1e}, {} rounds, {} fits, asymmetry {asymmetry:.1e}, largest at {:.2} x the band",
            m.delays.len(),
            m.p.order(),
            q(&m.a),
            q(&m.c),
            r.error,
            r.passivity.before - 1.0,
            r.passivity.after - 1.0,
            r.passivity.rounds,
            r.fits,
            at / r.band.1,
        );
        let basis = m.states() - m.c.iter().map(Rational::order).sum::<usize>();
        let fits = !is_large(m.n, m.delays.len(), basis, m.states() - basis);
        let good =
            fits && r.passivity.passive && dense <= 1e-7 && r.error <= limit && asymmetry < 1e-4;
        (good, text)
    });
    for (_, t) in &results {
        println!("{t}");
    }
    let bad: Vec<&String> = results.iter().filter(|r| !r.0).map(|r| &r.1).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// The same bits on every platform (the digest was checked on arm64 and x86-64).
#[test]
fn the_bits_are_fixed() {
    let mut d: u64 = 0xcbf2_9ce4_8422_2325;
    let mut put = |v: f64| {
        for b in v.to_bits().to_le_bytes() {
            d = (d ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    };
    for (name, len, f) in [
        ("board", 0.5, 1e10),
        ("no skin", 0.002, 3.333e10),
        ("low loss", 0.5, 1e10),
        ("unequal", 0.5, 1e10),
        ("four", 0.005, 3e10),
    ] {
        let (m, _) = run(name, len, f);
        m.w.iter().chain(&m.delays).for_each(|v| put(*v));
        for f in std::iter::once(&m.p).chain(&m.a).chain(&m.c) {
            f.poles.iter().for_each(|p| {
                put(p.re);
                put(p.im);
            });
            f.coef.iter().chain(&f.d).for_each(|v| put(*v));
        }
    }
    assert_eq!(d, 0x4d87_2f5f_7b14_4599, "{d:#x}");
}

// ------------------------------------------------------------------ files

use super::file::{FileModel, fit_file};
use crate::NPort;

/// S of a chain of lines `(line, length)` in 50 ohm, with a capacitor (F) at either end.
fn chain(parts: &[(&Test, f64)], pads: (f64, f64), w: f64) -> Vec<C64> {
    let one = C64::new(1.0, 0.0);
    let shunt = |c: f64| vec![one, ZERO, C64::new(0.0, w * c), one];
    let mut m = shunt(pads.0);
    for (t, len) in parts {
        let (mut z, mut y) = ([ZERO], [ZERO]);
        t.law(w, &mut z, &mut y);
        let g = scale(eig::sqrt(mul(z[0], y[0])), *len);
        let (e, i) = (
            scale(unit(g.im), fs_libm::exp(g.re)),
            scale(unit(-g.im), fs_libm::exp(-g.re)),
        );
        let (ch, sh) = (scale(add(e, i), 0.5), scale(sub(e, i), 0.5));
        // sinh(g) / g is finite at 0
        let q = if abs(g) < 1e-9 {
            one
        } else {
            crate::dense::div(sh, g)
        };
        let (b, c) = (mul(scale(z[0], *len), q), mul(scale(y[0], *len), q));
        m = matmul(2, &m, &[ch, b, c, ch]);
    }
    m = matmul(2, &m, &shunt(pads.1));
    let (a, b, c, d) = (m[0], scale(m[1], 0.02), scale(m[2], 50.0), m[3]);
    let sum = add(add(a, b), add(c, d));
    let over = |x: C64| crate::dense::div(x, sum);
    let thru = over(C64::new(2.0, 0.0));
    vec![
        over(sub(add(a, b), add(c, d))),
        thru,
        thru,
        over(sub(add(d, b), add(c, a))),
    ]
}

fn file_of(s: impl Fn(f64) -> Vec<C64>, df: f64, count: usize, noise: f64) -> (NPort, Vec<f64>) {
    let mut seed = 1u64;
    let mut normal = || {
        // sum of 12 uniform numbers
        let mut x = -6.0;
        for _ in 0..12 {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            x += (seed >> 11) as f64 / (1u64 << 53) as f64;
        }
        x
    };
    let f: Vec<f64> = (1..=count).map(|k| df * k as f64).collect();
    let mut v = Vec::new();
    for f in &f {
        for x in s(std::f64::consts::TAU * f) {
            v.push(C64::new(x.re + noise * normal(), x.im + noise * normal()));
        }
    }
    let s0: Vec<f64> = s(0.0).iter().map(|x| x.re).collect();
    let p = s0.len().isqrt();
    (NPort::new(f, vec![50.0; p], v).unwrap(), s0)
}

fn tell(name: &str, r: &Result<FileModel, String>) -> String {
    match r {
        Ok(m) => {
            let r = &m.report;
            format!(
                "{name}: ports {:?}, delays {:?} s, modes {:?}, order {:?}, error {:.1e} at {:.2e} Hz (limit {:.1e}), noise {:.1e}, \
                 unlike {:.1e}, S(0) {:.1e}, sigma-1 {:.1e} -> {:.1e}, {} rounds, {} fits",
                m.ports,
                m.model.delays,
                r.modes,
                m.orders(),
                r.error,
                r.error_f,
                r.limit,
                r.noise,
                r.unlike,
                r.s0_change,
                r.passivity.before - 1.0,
                r.passivity.after - 1.0,
                r.passivity.rounds,
                r.fits
            )
        }
        Err(e) => format!("{name}: {e}"),
    }
}

/// Files of uniform lines: 0.5 to 30 ns, matched and not, low and high loss, with noise.
#[test]
fn files_of_long_lines() {
    let (cable, board, low, chip, sum) = (
        case("cable"),
        case("board"),
        case("low loss"),
        case("chip"),
        case("sum"),
    );
    let mism = one(0.5, 100.0, 5.0, 6e-4, 0.02);
    // line, length, step, points, noise, delay, limit of the error
    type Row<'a> = (&'a str, &'a Test, f64, f64, usize, f64, f64, f64);
    let list: [Row; 16] = [
        ("cable 0.5 ns", &cable, 0.1, 10e6, 1000, 0.0, 0.5e-9, 3e-3),
        ("cable 3 ns", &cable, 0.6, 10e6, 1000, 0.0, 3e-9, 3e-3),
        ("cable 10 ns", &cable, 2.0, 10e6, 1000, 0.0, 10e-9, 3e-3),
        ("cable 30 ns", &cable, 6.0, 5e6, 1000, 0.0, 30e-9, 3e-3),
        ("board 3 ns", &board, 0.45, 10e6, 1000, 0.0, 3e-9, 4e-3),
        ("70 ohm 0.5 ns", &mism, 0.07, 10e6, 1000, 0.0, 0.5e-9, 4e-3),
        ("70 ohm 3 ns", &mism, 0.42, 10e6, 1000, 0.0, 3e-9, 4e-3),
        ("70 ohm 10 ns", &mism, 1.4, 10e6, 1000, 0.0, 10e-9, 4e-3),
        ("low loss 3 ns", &low, 0.45, 10e6, 1000, 0.0, 3e-9, 3e-3),
        ("low loss 30 ns", &low, 4.5, 5e6, 2000, 0.0, 30e-9, 3e-3),
        ("chip", &chip, 0.05, 10e6, 1000, 0.0, 0.31e-9, 4e-3),
        ("70 ohm, noise", &mism, 1.4, 10e6, 1000, 1e-3, 10e-9, 9e-3),
        ("sum 10 ns", &sum, 2.0, 10e6, 1000, 0.0, 10e-9, 5e-3),
        ("sum 30 ns", &sum, 6.0, 5e6, 1000, 0.0, 30e-9, 7e-3),
        ("sum 15 ns", &sum, 3.0, 10e6, 1000, 0.0, 15e-9, 7e-3),
        ("few points", &cable, 6.0, 15e6, 330, 0.0, 30e-9, 5e-3),
    ];
    let results = crate::linalg::each(list.len(), 1e9, |k| {
        let (name, t, len, df, count, noise, delay, limit) = list[k];
        let (net, s0) = file_of(|w| chain(&[(t, len)], (0.0, 0.0), w), df, count, noise);
        let r = fit_file(&net, &s0, 1e-3, 1e-2, 0.0);
        let good = r.as_ref().is_ok_and(|m| {
            let w = [
                std::f64::consts::TAU * df,
                std::f64::consts::TAU * df * count as f64,
            ];
            let dense = passive::largest(&m.model, &w, 5);
            println!(
                "{name}: sigma-1 {:.1e} at {:.3e} rad/s",
                dense.0 - 1.0,
                dense.1
            );
            (m.model.delays[0] / delay - 1.0).abs() < 0.1
                && m.report.error <= limit
                && m.report.s0_change < 1e-5
                && dense.0 <= 1.0 + 1e-7
        });
        (good, tell(name, &r))
    });
    for (_, t) in &results {
        println!("{t}");
    }
    let bad: Vec<&String> = results.iter().filter(|r| !r.0).map(|r| &r.1).collect();
    assert!(bad.is_empty(), "{bad:#?}");
}

/// Four ports: a pair of equal lines, whatever the order of the ports.
#[test]
fn files_of_pairs() {
    let t = case("pair");
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    let s = |w: f64, order: [usize; 4]| {
        let (mut z, mut y) = (vec![ZERO; 4], vec![ZERO; 4]);
        law(w, &mut z, &mut y);
        let e = uniform_line(2, &z, &y, 0.5, 50.0).unwrap();
        let one = identity(2);
        let mut s = vec![ZERO; 16];
        for i in 0..4 {
            for j in 0..4 {
                let q = i % 2 * 2 + j % 2;
                // Se = 1 - rho_e, So = rho_o - 1
                let (a, b) = (sub(one[q], e.rho_e[q]), sub(e.rho_o[q], one[q]));
                let v = if i / 2 == j / 2 { add(a, b) } else { sub(a, b) };
                s[order[i] * 4 + order[j]] = scale(v, 0.5);
            }
        }
        s
    };
    for order in [[0, 1, 2, 3], [0, 2, 1, 3], [0, 1, 3, 2]] {
        let (net, s0) = file_of(|w| s(w, order), 10e6, 1000, 0.0);
        let r = fit_file(&net, &s0, 1e-3, 1e-2, 0.0);
        println!("{}", tell(&format!("pair {order:?}"), &r));
        let m = r.unwrap();
        assert_eq!(m.ports, order);
        assert!(m.model.delays.len() == 2 && m.report.error < 5e-3);
    }
}

/// What is no uniform line with equal ends, and what cannot be seen.
#[test]
fn files_that_are_no_line() {
    let (a, b) = (
        one(0.3, 120.0, 5.0, 6e-4, 0.02),
        one(0.4, 110.0, 5.0, 6e-4, 0.02),
    );
    let cable = case("cable");
    let not = |name: &str, parts: &[(&Test, f64)], pads: (f64, f64), words: &str| {
        let (net, s0) = file_of(|w| chain(parts, pads, w), 10e6, 1000, 0.0);
        let r = fit_file(&net, &s0, 1e-3, 1e-2, 0.0);
        println!("{}", tell(name, &r));
        assert!(r.is_err_and(|e| e.contains(words)), "{name}");
    };
    not(
        "two lines",
        &[(&a, 0.4), (&b, 0.4)],
        (0.0, 0.0),
        "not alike",
    );
    not("one pad", &[(&a, 0.8)], (0.5e-12, 0.0), "not alike");
    not("pads", &[(&a, 0.8)], (0.5e-12, 0.5e-12), "");
    not("small pads", &[(&a, 0.8)], (0.2e-12, 0.2e-12), "");
    not(
        "three lines",
        &[(&a, 0.3), (&b, 0.3), (&a, 0.3)],
        (0.0, 0.0),
        "",
    );
    // a delay longer than the points can show looks like a shorter one: only the log can say so
    let (net, s0) = file_of(|w| chain(&[(&cable, 5.0)], (0.0, 0.0), w), 50e6, 200, 0.0);
    let r = fit_file(&net, &s0, 1e-3, 1e-2, 0.0);
    println!("{}", tell("coarse", &r));
    assert!(r.is_ok_and(|m| m.model.delays[0] < 1e-8));
}

/// Different references per port: the same line, and S(0) in the references of the file.
#[test]
fn a_file_with_two_references() {
    let t = one(0.5, 100.0, 5.0, 6e-4, 0.02);
    let (net, s0) = file_of(|w| chain(&[(&t, 1.4)], (0.0, 0.0), w), 20e6, 500, 0.0);
    let plain = fit_file(&net, &s0, 1e-3, 1e-2, 0.0).unwrap();
    let r = [75.0, 40.0];
    let other = net.renormalize(&r).unwrap();
    let zero: Vec<C64> = s0.iter().map(|v| C64::new(*v, 0.0)).collect();
    let zero = crate::convert::renormalize_matrix(&zero, None, net.z0(), &r).0;
    let zero: Vec<f64> = zero.iter().map(|v| v.re).collect();
    let m = fit_file(&other, &zero, 1e-3, 1e-2, 0.0).unwrap();
    println!("{}", tell("75 and 40 ohm", &Ok(m.clone())));
    let (a, b) = (m.model.delays[0], plain.model.delays[0]);
    assert!((a / b - 1.0).abs() < 1e-9, "{a:e} {b:e}");
    assert!(m.report.error < 6e-3 && m.report.s0_change < 1e-5);
    for (a, b) in m.report.s0.iter().zip(&zero) {
        assert!((a - b).abs() < 1e-5, "{a} {b}");
    }
}

/// Transfer `V2 / Vs` through a line given by its `(Se, So)` with the reference `r`, from a source
/// with `gs` into a load `gl` (S).
fn transfer(se: C64, so: C64, r: f64, gs: f64, gl: f64) -> C64 {
    let one = C64::new(1.0, 0.0);
    let y = |s: C64| scale(crate::dense::div(sub(one, s), add(one, s)), 1.0 / r);
    let (e, o) = (y(se), y(so));
    let (y11, y21) = (scale(add(e, o), 0.5), scale(sub(e, o), 0.5));
    let (a, d) = (add(y11, C64::new(gs, 0.0)), add(y11, C64::new(gl, 0.0)));
    let det = sub(mul(a, d), mul(y21, y21));
    crate::dense::div(scale(y21, -gs), det)
}

/// Lines without inductance, 1 Ohm to 1 MOhm in all, with a reference between the total resistance
/// and `Zc` at the end of the band: S, and what circuits with stiff and weak ends see of it.
#[test]
fn lines_without_inductance() {
    let pi = std::f64::consts::PI;
    for (r, c) in [
        (1.0, 1e-12),
        (100.0, 1e-11),
        (1e3, 1e-12),
        (1e4, 1e-11),
        (1e6, 1e-12),
    ] {
        for f in [1e8, 1e10] {
            let law = |w: f64, z: &mut [C64], y: &mut [C64]| {
                z[0] = C64::new(r, 0.0);
                y[0] = C64::new(0.0, w * c);
            };
            let wm = 2.0 * pi * f;
            let reference = (r * (r / (wm * c)).sqrt()).sqrt();
            let line = Line {
                n: 1,
                len: 1.0,
                law: &law,
                l: &[0.0],
                c: &[c],
                reference: Some(reference),
            };
            let (m, q) = fit(&line, wm, 1e-3).unwrap();
            assert!(
                m.is_short() && q.passivity.passive && q.error < 1e-3,
                "{r} {c} {f}: {q:?}"
            );
            let own = |v: f64| vec![C64::new(v, 0.0)];
            let exact = Exact {
                line: &line,
                w: own(reference.sqrt()),
                w_inv: own(1.0 / reference.sqrt()),
            };
            for (gs, gl) in [
                (1.0, 1e-9),
                (0.02, 0.0133),
                (0.02, 1e-4),
                (1.0 / r, 1.0 / r),
            ] {
                for k in 0..200 {
                    let w = wm * fs_libm::pow(10.0, -6.0 * k as f64 / 199.0);
                    let ((e, o), (a, b)) = (exact.ends(w).unwrap(), m.ends(w));
                    let d = sub(
                        transfer(e[0], o[0], reference, gs, gl),
                        transfer(a[0], b[0], reference, gs, gl),
                    );
                    assert!(
                        abs(d) < 2e-3,
                        "{r} {c} {f} {gs} {gl} at {w:e}: {:.1e}",
                        abs(d)
                    );
                }
            }
        }
    }
}

/// More than eight delays: large, and the model is as good as any other.
#[test]
fn a_large_line() {
    assert!(!is_large(8, 6, 120, 125));
    assert!(is_large(8, 6, 121, 54));
    assert!(is_large(8, 6, 120, 131));
    assert!(is_large(9, 9, 10, 10));
    let t = case("nine");
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    let line = Line {
        n: t.n,
        len: 0.3,
        law: &law,
        l: &t.l,
        c: &t.c,
        reference: None,
    };
    let of = |threads: usize| {
        crate::linalg::limit_threads(threads);
        fit(&line, 3e10, 1e-3).unwrap()
    };
    let (m, r) = of(2);
    assert_eq!(m.delays.len(), 9);
    assert!(r.passivity.passive && r.error < 5e-3, "{r:?}");
    let grid: Vec<f64> = vec![r.band.0, r.band.1];
    let (dense, _) = passive::largest(&m, &grid, 3);
    assert!(dense < 1.0 + 1e-7, "{dense}");
    // the cheap way to the worst phases finds no less (there are several maxima); both stop where the
    // rest changes no verdict, so the closer to 1 the more exact
    let (mut near, mut less) = (0, Vec::new());
    for i in 0..60 {
        let w = r.band.1 * fs_libm::pow(10.0, 0.05 * i as f64 - 1.5);
        let [a, b] = passive::worst_both(&m, w);
        near += usize::from(a > 0.9);
        if b < a - 1e-7 - 2e-2 * (1.0 - a).abs() {
            less.push((i, a, b));
        }
    }
    assert!(near > 10 && less.is_empty(), "{near} {less:?}");
    // the same bits with any number of threads
    assert_eq!(of(3), (m, r));
}

/// The echoes as blocks of their sum describe a line as well as those of the single modes.
#[test]
fn echoes_by_blocks() {
    let t = case("bus");
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    let line = Line {
        n: t.n,
        len: 0.2,
        law: &law,
        l: &t.l,
        c: &t.c,
        reference: None,
    };
    let (w, w_inv, tau) = modal(t.n, &t.l, &t.c).unwrap();
    let real = |m: &[f64]| m.iter().map(|v| C64::new(*v, 0.0)).collect::<Vec<C64>>();
    let x = Exact {
        line: &line,
        w: real(&w),
        w_inv: real(&w_inv),
    };
    let own: Vec<f64> = tau.iter().map(|t| t * 0.2).collect();
    let (d, _) = prepare(&x, &own, 6e7, 6e10, false, 1.0).unwrap();
    assert!(d.members.len() > 1);
    let of = |blocks: bool| {
        let (m, _) = fit_parts(&d, (&w, &w_inv), 1e-3, None, blocks).unwrap();
        on_grid(&d, &m)
    };
    let (parts, blocks) = (of(false), of(true));
    assert!(parts < 3e-3 && blocks < 3e-3, "{parts:e} {blocks:e}");
}

/// The steps of [`large`] lead to the solution of the whole factorization.
#[test]
fn large_solves_the_same_problem() {
    // several delays always come with the ridge; its size there leaves the echoes out
    for (name, len, w_max, ridge) in [("bus", 0.2, 6e10, RIDGE), ("pair", 0.1, 3e10, 0.0)] {
        let t = case(name);
        let n = t.n;
        let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
        let line = Line {
            n,
            len,
            law: &law,
            l: &t.l,
            c: &t.c,
            reference: None,
        };
        let (w, w_inv, tau) = modal(n, &t.l, &t.c).unwrap();
        let real = |m: &[f64]| m.iter().map(|v| C64::new(*v, 0.0)).collect::<Vec<C64>>();
        let x = Exact {
            line: &line,
            w: real(&w),
            w_inv: real(&w_inv),
        };
        let own: Vec<f64> = tau.iter().map(|t| t * len).collect();
        let (d, _) = prepare(&x, &own, 1e-3 * w_max, w_max, false, 1.0).unwrap();
        // far from the solution at the start
        let mut m = once(&d, (&w, &w_inv), 1e-3).unwrap();
        for v in
            m.a.iter_mut()
                .flat_map(|a| &mut a.coef)
                .chain(&mut m.p.coef)
        {
            *v *= 0.7;
        }
        let (mut a, mut b) = (m.clone(), m.clone());
        solve(&d, &mut a, ridge);
        large::solve(&d, &mut b, ridge);
        let mut by = 0.0;
        for w in &d.w {
            let ((e, o), (f, p)) = (a.ends(*w), b.ends(*w));
            for (x, y) in e.iter().chain(&o).zip(f.iter().chain(&p)) {
                let v = abs(sub(*x, *y));
                if v > by {
                    by = v;
                }
            }
        }
        assert!(by < 1e-5, "{name}: {by:e}");
    }
}

/// The work of a fit is announced before it starts. A limit never leaves a line without a model: it only
/// ends the search for a better one, at the same place with any number of threads.
#[test]
fn a_limit_ends_the_search_for_a_better_model() {
    let t = case("bus");
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    let line = Line {
        n: t.n,
        len: 0.2,
        law: &law,
        l: &t.l,
        c: &t.c,
        reference: None,
    };
    let within = |limit: f64| {
        let mut said = Vec::new();
        let mut begin = |work: f64, delays: usize| said.push((work, delays));
        let r = fit_within(
            &line,
            2.0 * std::f64::consts::PI * 1e10,
            1e-3,
            limit,
            &mut begin,
        );
        (r.unwrap(), said)
    };
    let (free, said) = within(0.0);
    let [(expected, delays)] = said[..] else {
        panic!("{said:?}");
    };
    assert_eq!(delays, free.0.delays.len());
    assert_eq!(within(1e15).0, free);
    for part in [1e-6, 0.3] {
        let mut all = Vec::new();
        for threads in [1, 2] {
            crate::linalg::limit_threads(threads);
            let (r, said) = within(part * expected);
            assert_eq!(said.len(), 1);
            assert!(r.1.passivity.passive && r.1.error < 1e-2);
            assert!(r.1.fits <= free.1.fits);
            all.push(r);
        }
        assert_eq!(all[0], all[1]);
    }
}

/// A stop flag ends a fit that is running: by unwinding, on the calling thread only.
#[test]
fn a_flag_stops_the_fit() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    crate::linalg::limit_threads(2);
    let flag = Arc::new(AtomicBool::new(false));
    let begun = Arc::clone(&flag);
    let t = case("bus");
    let law = |w: f64, z: &mut [C64], y: &mut [C64]| t.law(w, z, y);
    let line = Line {
        n: t.n,
        len: 0.2,
        law: &law,
        l: &t.l,
        c: &t.c,
        reference: None,
    };
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        work::with_stop(Arc::clone(&flag), || {
            // set where the long part begins
            let mut begin = |_: f64, _: usize| begun.store(true, Ordering::Relaxed);
            fit_within(&line, 6e10, 1e-3, 0.0, &mut begin)
        })
    }));
    assert!(r.err().is_some_and(|p| p.is::<work::Stopped>()));
    // the thread is as before
    assert!(fit(&line, 6e9, 1e-3).is_ok());
}
