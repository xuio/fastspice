//! End to end: lossy coupled lines from R, L, G, C per metre (`W` with `N=`) in `.op`,
//! `.ac`, `.noise` and `.step`, against closed forms computed here (telegrapher's equations:
//! `g = sqrt(z y)`, `Zc = sqrt(z / y)`), and every refusal of the element. Each accepted deck also
//! runs in check mode (T0 = T1).

mod common;

use common::{Run, tmp_tag, try_run_text};
use fs_out::plot::Plot;

/// Columns by the name LTspice shows (the lookup wants lower case).
fn complex(p: &Plot, col: &str) -> Vec<(f64, f64)> {
    common::complex(p, &col.to_lowercase())
}
fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    common::real(p, &col.to_lowercase())
}

const PI: f64 = std::f64::consts::PI;
/// 4 k (the simulator's constant).
const K4: f64 = 4.0 * 1.3806503e-23;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Z(f64, f64);

impl std::ops::Add for Z {
    type Output = Z;
    fn add(self, o: Z) -> Z {
        Z(self.0 + o.0, self.1 + o.1)
    }
}
impl std::ops::Sub for Z {
    type Output = Z;
    fn sub(self, o: Z) -> Z {
        Z(self.0 - o.0, self.1 - o.1)
    }
}
impl std::ops::Mul for Z {
    type Output = Z;
    fn mul(self, o: Z) -> Z {
        Z(self.0 * o.0 - self.1 * o.1, self.0 * o.1 + self.1 * o.0)
    }
}
impl std::ops::Div for Z {
    type Output = Z;
    fn div(self, o: Z) -> Z {
        let d = o.0 * o.0 + o.1 * o.1;
        Z(
            (self.0 * o.0 + self.1 * o.1) / d,
            (self.1 * o.0 - self.0 * o.1) / d,
        )
    }
}
impl Z {
    fn abs(self) -> f64 {
        fs_libm::hypot(self.0, self.1)
    }
    fn k(self, k: f64) -> Z {
        Z(self.0 * k, self.1 * k)
    }
    /// Principal root (re >= 0).
    fn sqrt(self) -> Z {
        let m = self.abs();
        let re = ((m + self.0.abs()) * 0.5).sqrt();
        if re == 0.0 {
            return Z(0.0, 0.0);
        }
        let im = self.1.abs() * 0.5 / re;
        let (re, im) = if self.0 >= 0.0 { (re, im) } else { (im, re) };
        Z(re, if self.1 < 0.0 { -im } else { im })
    }
    fn exp(self) -> Z {
        let e = fs_libm::exp(self.0);
        Z(e * fs_libm::cos(self.1), e * fs_libm::sin(self.1))
    }
}

/// `(cosh gl, Zc sinh gl, sinh gl / Zc)` of a line.
fn abcd(z: Z, y: Z, l: f64) -> (Z, Z, Z) {
    let (g, zc) = ((z * y).sqrt(), (z / y).sqrt());
    let (p, m) = (g.k(l).exp(), g.k(-l).exp());
    let (c, s) = ((p + m).k(0.5), (p - m).k(0.5));
    (c, zc * s, s / zc)
}

/// Node voltages at both ends: 1 V behind `rs`, load `rl`.
fn ends(z: Z, y: Z, l: f64, rs: f64, rl: f64) -> (Z, Z) {
    let (a, b, c) = abcd(z, y, l);
    // v1 = a v2 + b i, i1 = c v2 + a i, i = v2 / rl
    let v1 = a + b.k(1.0 / rl);
    let i1 = c + a.k(1.0 / rl);
    let v2 = Z(1.0, 0.0) / (v1 + i1.k(rs));
    (v1 * v2, v2)
}

fn run(name: &str, text: &str) -> Run {
    try_run_text(name, text, &["--mode", "check"]).unwrap_or_else(|e| panic!("check: {e}"));
    try_run_text(name, text, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"))
}

fn worst(name: &str, got: &[(f64, f64)], want: impl Fn(usize) -> Z) -> f64 {
    let mut m: f64 = 0.0;
    for (k, g) in got.iter().enumerate() {
        let e = (Z(g.0, g.1) - want(k)).abs();
        assert!(e.is_finite());
        if e > m {
            m = e;
        }
    }
    eprintln!("{name}: {m:.2e}");
    m
}

fn freqs(p: &Plot) -> Vec<f64> {
    complex(p, "frequency").iter().map(|v| v.0).collect()
}

/// Per-metre laws of the test lines at `f`: IBIS-ISS constants without Gd.
fn law(f: f64, r: f64, l: f64, g: f64, c: f64, rs: f64) -> (Z, Z) {
    let (w, s) = (2.0 * PI * f, f.sqrt());
    (Z(r + s * rs, w * l + s * rs), Z(g, w * c))
}

/// Test 1: without loss the line is the T line, with total reflection on both ends.
#[test]
fn lossless_line_equals_the_t_line() {
    let r = run(
        "line_t",
        "* W against T\n\
         V1 s 0 AC 1\nRa s a 7\nT1 a 0 b 0 Z0=50 Td=1.5n\nRb b 0 900\nCb b 0 1p\n\
         Rc s c 7\nW1 c 0 d 0 N=1 L=0.3 RLGCMODEL=m\nRd d 0 900\nCd d 0 1p\n\
         .model m W MODELTYPE=RLGC N=1 Lo=250n Co=100p\n\
         .ac dec 20 1k 20g\n.end\n",
    );
    let p = &r.plots[0];
    for (t, w) in [("V(a)", "V(c)"), ("V(b)", "V(d)")] {
        let t = complex(p, t);
        let e = worst(w, &complex(p, w), |k| Z(t[k].0, t[k].1));
        // 190 rad at the top, resonances with a gain of about 7
        assert!(e < 1e-11, "{w}: {e:e}");
    }
}

/// Test 2, one conductor: every constant except Gd, matched and mismatched, short and long.
#[test]
fn one_conductor_matches_the_telegraph_equations() {
    let (r, l, g, c, rs) = (5.0, 0.333e-6, 1e-4, 133e-12, 6e-4);
    for (len, src, load) in [(0.005, 20.0, 500.0), (0.5, 50.0, 50.0), (5.0, 1.0, 1e6)] {
        let deck = format!(
            "* W closed form\nV1 s 0 AC 1\nR1 s a {src}\nW1 a 0 b 0 N=1 L={len} RLGCMODEL=m\n\
             R2 b 0 {load}\n.model m W MODELTYPE=RLGC N=1\n+ Lo={l} Co={c} Ro={r} Go={g} Rs={rs}\n\
             .ac dec 10 1 10g\n.end\n"
        );
        let run = run("line_one", &deck);
        let p = &run.plots[0];
        let f = freqs(p);
        let want = |k: usize| {
            let (z, y) = law(f[k], r, l, g, c, rs);
            ends(z, y, len, src, load)
        };
        let a = worst("near", &complex(p, "V(a)"), |k| want(k).0);
        let b = worst("far", &complex(p, "V(b)"), |k| want(k).1);
        assert!(a < 1e-12 && b < 1e-12, "{len}: {a:e} {b:e}");
        // I1(W1), I3(W1): the currents into a and b
        let i = worst("I1", &complex(p, "I1(W1)"), |k| {
            (Z(1.0, 0.0) - want(k).0).k(1.0 / src)
        });
        let o = worst("I3", &complex(p, "I3(W1)"), |k| want(k).1.k(-1.0 / load));
        assert!(i < 1e-12 && o < 1e-12, "{len}: {i:e} {o:e}");
    }
}

/// Test 2, coupled: a symmetric pair is a common and a differential line. Unequal delays, and
/// equal ones (homogeneous dielectric: L C is a multiple of the identity).
#[test]
fn coupled_pair_matches_its_modes() {
    let (r, rm, rs, rsm, len, term) = (5.0, 0.5, 6e-4, 6e-5, 0.5, 60.0);
    let (l, lm) = (0.35e-6, 0.07e-6);
    let v2 = 1.0 / (1.5e8 * 1.5e8);
    let d = l * l - lm * lm;
    for (what, c, cm) in [
        ("unequal", 120e-12, -9e-12),
        ("equal", l / d * v2, -lm / d * v2),
    ] {
        let deck = format!(
            "* pair\nV1 s 0 AC 1\nR1 s a1 {term}\nR2 a2 0 {term}\n\
             W1 a1 a2 0 b1 b2 0 N=2 L={len} RLGCMODEL=m\nR3 b1 0 {term}\nR4 b2 0 {term}\n\
             .model m W MODELTYPE=RLGC N=2 Lo={l} {lm} {l} Co={c} {cm} {c}\n\
             + Ro={r} {rm} {r} Rs={rs} {rsm} {rs}\n.ac dec 10 100 10g\n.end\n"
        );
        let run = run("line_pair", &deck);
        let p = &run.plots[0];
        let f = freqs(p);
        // half of the common mode plus or minus half of the differential mode
        let mode = |k: usize, s: f64| {
            let (z, y) = law(f[k], r + s * rm, l + s * lm, 0.0, c + s * cm, rs + s * rsm);
            ends(z, y, len, term, term)
        };
        for (col, far, s) in [
            ("V(a1)", false, 1.0),
            ("V(a2)", false, -1.0),
            ("V(b1)", true, 1.0),
            ("V(b2)", true, -1.0),
        ] {
            let e = worst(&format!("{what} {col}"), &complex(p, col), |k| {
                let (e, o) = (mode(k, 1.0), mode(k, -1.0));
                let (e, o) = if far { (e.1, o.1) } else { (e.0, o.0) };
                (e + o.k(s)).k(0.5)
            });
            assert!(e < 1e-12, "{what} {col}: {e:e}");
        }
    }
}

/// Test 5: two uncoupled conductors are two lines; a line is two of half the length.
#[test]
fn uncoupled_and_split_lines_agree() {
    let r = run(
        "line_split",
        "* identities\nV1 s 0 AC 1\nRa s a 30\nRb s b 80\n\
         W1 a b 0 c d 0 N=2 L=0.4 RLGCMODEL=two\nRc c 0 300\nRd d 0 20\n\
         Re s e 30\nW2 e 0 f 0 N=1 L=0.4 RLGCMODEL=m1\nRf f 0 300\n\
         Rg s g 80\nW3 g 0 h 0 N=1 L=0.2 RLGCMODEL=m2\nW4 h 0 i 0 N=1 L=0.2 RLGCMODEL=m2\nRi i 0 20\n\
         .model two W MODELTYPE=RLGC N=2 Lo=0.3u 0 0.4u Co=120p 0 90p Ro=5 0 2 Rs=6e-4 0 1m\n\
         + Go=1e-4 0 0 Gd=1e-11 0 5e-12\n\
         .model m1 W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p Ro=5 Rs=6e-4 Go=1e-4 Gd=1e-11\n\
         .model m2 W MODELTYPE=RLGC N=1 Lo=0.4u Co=90p Ro=2 Rs=1m Gd=5e-12\n\
         .ac dec 10 10 10g\n.end\n",
    );
    let p = &r.plots[0];
    for (x, y) in [
        ("V(a)", "V(e)"),
        ("V(c)", "V(f)"),
        ("V(b)", "V(g)"),
        ("V(d)", "V(i)"),
    ] {
        let y = complex(p, y);
        let e = worst(x, &complex(p, x), |k| Z(y[k].0, y[k].1));
        assert!(e < 1e-12, "{x}: {e:e}");
    }
}

/// Dielectric loss: G(f) = Gd f and C = Co at 1 GHz, from the input admittance of a short piece.
#[test]
fn dielectric_loss_is_gd_times_f_and_co_at_1_ghz() {
    let r = run(
        "line_gd",
        "* Gd\nV1 a 0 AC 1\nW1 a 0 b 0 N=1 L=1u RLGCMODEL=m\nRb b 0 1e18\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=100p Gd=1.2566e-11\n\
         .ac list 1meg 1g 10g\n.end\n",
    );
    let p = &r.plots[0];
    let y = complex(p, "I1(W1)");
    for (f, y) in freqs(p).iter().zip(&y) {
        let (g, c) = (y.0 / 1e-6 / f, y.1 / 1e-6 / (2.0 * PI * f));
        // tan d = Gd / (2 pi Co) = 0.02: C falls by (2/pi) tan d ln(10) = 2.93 % per decade
        let want = 100e-12 * (1.0 - 0.0293 * fs_libm::log10(f / 1e9));
        assert!((g / 1.2566e-11 - 1.0).abs() < 0.02, "G at {f:e}: {g:e}");
        assert!((c / want - 1.0).abs() < 2e-3, "C at {f:e}: {c:e} {want:e}");
    }
    let said = "NOTICE: lossy line w1: Gd > 0: C(f) equals Co at 1 GHz and falls by about 2.93 %";
    assert!(r.log.contains(said), "{}", r.log);
}

/// The trap of the doubling: the resistance of a line at 1 Hz keeps ten digits.
#[test]
fn resistance_at_1_hz_keeps_its_digits() {
    let r = run(
        "line_1hz",
        "* R l at 1 Hz\nI1 0 a AC 1\nW1 a 0 b 0 N=1 L=0.25 RLGCMODEL=m\nVb b 0 0\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p Ro=1m\n.ac list 1 10\n.end\n",
    );
    let v = complex(&r.plots[0], "V(a)");
    for v in v {
        assert!((v.0 / 0.25e-3 - 1.0).abs() < 1e-10, "{v:?}");
    }
}

/// DC: R0 l alone, and R0 l with G0 l; a floating victim conductor gets the shunt of the
/// floating-node rule instead of a singular matrix.
#[test]
fn operating_point_is_the_resistive_line() {
    let r = run(
        "line_op",
        "* DC\nV1 a 0 1\nW1 a v1 0 b v2 0 N=2 L=0.5 RLGCMODEL=m\nR1 b 0 10\n\
         V2 c 0 1\nW2 c 0 d 0 N=1 L=100 RLGCMODEL=g\nR2 d 0 10\n\
         .model m W MODELTYPE=RLGC N=2 Lo=0.3u 0.05u 0.3u Co=120p -5p 120p Ro=5 0.5 5 Rs=1m 0 1m\n\
         .model g W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p Ro=0.2 Go=1m\n.op\n.end\n",
    );
    let p = &r.plots[0];
    let v = |c: &str| complex(p, c)[0].0;
    assert!((v("V(b)") - 0.8).abs() < 1e-12, "{}", v("V(b)"));
    assert!((v("I1(W1)") - 0.08).abs() < 1e-13);
    assert!((v("I4(W1)") + 0.08).abs() < 1e-13);
    // no current in the victim: 0.5 ohm/m * 0.5 m * 80 mA induced along it
    assert!(
        (v("V(v1)") - v("V(v2)") - 0.02).abs() < 1e-9,
        "{} {}",
        v("V(v1)"),
        v("V(v2)")
    );
    let (_, d) = ends(Z(0.2, 0.0), Z(1e-3, 0.0), 100.0, 0.0, 10.0);
    assert!((v("V(d)") - d.0).abs() < 1e-12, "{} {}", v("V(d)"), d.0);
}

/// `.noise`: a network of passive parts at one temperature has the output density
/// 4 k T Re Z(out); the line alone by its own column, at two temperatures, matched and not.
#[test]
fn thermal_noise_matches_nyquist() {
    let (r, l, g, c, rs, len) = (5.0, 0.333e-6, 1e-3, 133e-12, 6e-4, 0.5);
    for (src, load) in [(50.0, 50.0), (3.0, 2000.0)] {
        let mut columns = Vec::new();
        for temp in [27.0, 125.0] {
            let deck = format!(
                "* noise\n.temp {temp}\nV1 s 0 AC 1\nR1 s a {src}\n\
                 W1 a 0 b 0 N=1 L={len} RLGCMODEL=m\nR2 b 0 {load}\n\
                 .model m W MODELTYPE=RLGC N=1 Lo={l} Co={c} Ro={r} Go={g} Rs={rs}\n\
                 .noise V(b) V1 dec 5 1k 10g\n.end\n"
            );
            let run = run("line_noise", &deck);
            let p = &run.plots[0];
            let f = freqs(p);
            let t = temp + 273.15;
            let (tot, w, r1, r2) = (
                real(p, "V(onoise)"),
                real(p, "V(w1)"),
                real(p, "V(r1)"),
                real(p, "V(r2)"),
            );
            for k in 0..f.len() {
                let (z, y) = law(f[k], r, l, g, c, rs);
                let (a, b, cc) = abcd(z, y, len);
                // impedance back into the line with src at its other end, parallel to the load
                let back = (a.k(src) + b) / (cc.k(src) + a);
                let out = Z(1.0, 0.0) / (Z(1.0, 0.0) / back + Z(1.0 / load, 0.0));
                let want = K4 * t * out.0;
                assert!(
                    (tot[k] * tot[k] / want - 1.0).abs() < 1e-9,
                    "{temp} {}",
                    f[k]
                );
                // the line's part: the total less the two resistors by their transfer
                let (_, h) = ends(z, y, len, src, load);
                let own =
                    want - K4 * t * src * h.abs() * h.abs() - K4 * t / load * out.abs() * out.abs();
                assert!(
                    (w[k] * w[k] - own).abs() < 1e-9 * want,
                    "{temp} {} own",
                    f[k]
                );
                let sum = w[k] * w[k] + r1[k] * r1[k] + r2[k] * r2[k];
                assert!((sum / (tot[k] * tot[k]) - 1.0).abs() < 1e-12);
            }
            columns.push(w.to_vec());
        }
        // temp= on the element alone
        let ratio = columns[1][0] / columns[0][0];
        assert!((ratio * ratio / (398.15 / 300.15) - 1.0).abs() < 1e-12);
    }
    let own = run(
        "line_noise_temp",
        "* temp=\nV1 a 0 AC 1\nW1 a 0 b 0 N=1 L=1 RLGCMODEL=m temp=127\nR2 b 0 1g\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p Ro=5\n.noise V(b) V1 list 1k\n.end\n",
    );
    let w = real(&own.plots[0], "V(w1)")[0];
    assert!((w * w / (K4 * 400.15 * 5.0) - 1.0).abs() < 1e-6, "{w:e}");
    // no loss, no noise (and no negative power)
    let own = run(
        "line_noise_lossless",
        "* lossless\nV1 s 0 AC 1\nR1 s a 50\nW1 a 0 b 0 N=1 L=1 RLGCMODEL=m\nR2 b 0 75\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p\n.noise V(b) V1 dec 5 1k 10g\n.end\n",
    );
    let p = &own.plots[0];
    for (w, t) in real(p, "V(w1)").iter().zip(real(p, "V(onoise)")) {
        assert!(*w < 1e-6 * t, "{w:e} {t:e}");
    }
}

/// `.step` over the length: every point is the line of that length.
#[test]
fn step_over_the_length() {
    let r = run(
        "line_step",
        "* step\n.param len=1\nV1 s 0 AC 1\nR1 s a 50\nW1 a 0 b 0 N=1 L={len} RLGCMODEL=m\n\
         R2 b 0 100\n.model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=120p Ro=5\n\
         .step param len list 0.01 0.1 2\n.ac list 1meg 700meg\n.end\n",
    );
    assert_eq!(r.plots.len(), 3);
    for (p, len) in r.plots.iter().zip([0.01, 0.1, 2.0]) {
        let f = freqs(p);
        let e = worst("step", &complex(p, "V(b)"), |k| {
            let (z, y) = law(f[k], 5.0, 0.3e-6, 0.0, 120e-12, 0.0);
            ends(z, y, len, 50.0, 100.0).1
        });
        assert!(e < 1e-12, "{len}: {e:e}");
    }
}

// ---------------------------------------------------------------------------- tables

/// A causal conductor with a smooth onset of the skin effect, z = r0 sqrt(1 + j f/f0) + jw l.
fn skin(f: f64) -> Z {
    Z(1.0, f / 2e5).sqrt().k(5.0) + Z(0.0, 2.0 * PI * f * 0.333e-6)
}
const CAP: f64 = 133e-12;

/// The rows `f R L G C` of that conductor; `edit` changes a row.
fn table(first: f64, dc: bool, edit: impl Fn(&mut [f64; 5])) -> String {
    let mut t = String::from("# rlgc 1\nconductors 1\nunit f Hz  R ohm/m  L H/m  G S/m  C F/m\n");
    let n = (8.0 * fs_libm::log10(1e10 / first)).round() as usize;
    let grid = (0..=n).map(|k| first * fs_libm::pow(10.0, k as f64 / 8.0));
    for f in dc.then_some(0.0).into_iter().chain(grid) {
        // the inductance at 0 Hz is the limit
        let at = if f == 0.0 { 1.0 } else { f };
        let z = skin(at);
        let mut r = [
            f,
            if f == 0.0 { 5.0 } else { z.0 },
            z.1 / (2.0 * PI * at),
            0.0,
            CAP,
        ];
        edit(&mut r);
        let r: Vec<String> = r.iter().map(|v| format!("{v:.9e}")).collect();
        t += &(r.join(" ") + "\n");
    }
    t
}

/// Runs a table line of `len` m between 50 ohm and 100 ohm; extra keys on the card.
fn with_table(table: &str, len: f64, keys: &str) -> Result<Run, String> {
    let file = std::env::temp_dir().join(format!("fs-line-{}.rlgc", tmp_tag()));
    std::fs::write(&file, table).unwrap();
    let deck = format!(
        "* table\nV1 s 0 AC 1\nR1 s a 50\nW1 a 0 b 0 N=1 L={len} FILE=\"{}\" {keys}\nR2 b 0 100\n\
         .ac dec 20 10k 10g\n.end\n",
        file.display()
    );
    let r = try_run_text("line_table", &deck, &["--mode", "check"])
        .and_then(|_| try_run_text("line_table", &deck, &["--raw-double"]));
    std::fs::remove_file(&file).ok();
    r
}

fn table_error(r: &Run, len: f64) -> f64 {
    let p = &r.plots[0];
    let f = freqs(p);
    worst("table", &complex(p, "V(b)"), |k| {
        ends(skin(f[k]), Z(0.0, 2.0 * PI * f[k] * CAP), len, 50.0, 100.0).1
    })
}

#[test]
fn table_line_matches_the_true_line() {
    for len in [0.05, 0.5, 2.0] {
        let r = with_table(&table(1e5, true, |_| ()), len, "").unwrap();
        assert!(table_error(&r, len) < 2e-3);
        assert!(!r.log.contains("lossy line"), "{}", r.log);
    }
    // no row at 0 Hz: R0 comes from the fit and is named
    let r = with_table(&table(1e4, false, |_| ()), 0.5, "").unwrap();
    assert!(table_error(&r, 0.5) < 5e-3);
    assert!(r.log.contains("no row at 0 Hz"), "{}", r.log);
}

#[test]
fn constant_inductance_needs_causal_rg() {
    let top = skin(1e10).1 / (2.0 * PI * 1e10);
    let t = table(1e5, true, |r| r[2] = top);
    let e = with_table(&t, 0.5, "").err().expect("must decline");
    assert!(
        e.contains("line:not-causal") && e.contains("causal=RG"),
        "{e}"
    );
    assert!(e.contains("L(f) does not belong to R(f)"), "{e}");
    let r = with_table(&t, 0.5, "causal=RG").unwrap();
    assert!(table_error(&r, 0.5) < 2e-3);
    assert!(r.log.contains("causal=RG: L(f) and C(f)"), "{}", r.log);
    // a ripple of L: too small to matter, a warning, too much
    let ripple = |a: f64, len: f64| {
        let t = table(1e5, true, |r| {
            r[2] *= 1.0 + a * fs_libm::sin(3.0 * fs_libm::log(1.0 + r[0]));
        });
        with_table(&t, len, "")
    };
    let said = "WARNING: lossy line w1: the table is not causal";
    assert!(!ripple(1e-3, 0.5).unwrap().log.contains(said));
    let r = ripple(5e-3, 0.5).unwrap();
    assert!(r.log.contains(said), "{}", r.log);
    // the waves die out on the long line before the error shows
    assert!(!ripple(5e-3, 5.0).unwrap().log.contains(said));
    let e = ripple(3e-2, 0.5).err().expect("must decline");
    assert!(e.contains("line:not-causal"), "{e}");
}

/// Every row of the refusal list: key in the message.
#[test]
fn bad_data_is_refused_with_its_key() {
    let head = "V1 a 0 AC 1\nR1 b 0 50\n";
    let ok = "Lo=0.3u Co=120p";
    let deck = |card: &str, model: &str, more: &str| {
        format!(
            "* bad\n{head}{card}\n.model m W MODELTYPE=RLGC {model}\n{more}.ac dec 5 1k 1g\n.end\n"
        )
    };
    let w = "W1 a 0 b 0 N=1 L=1 RLGCMODEL=m";
    let pair = "W1 a c 0 b d 0 N=2 L=1 RLGCMODEL=m";
    let base = deck(w, &format!("N=1 {ok}"), "");
    try_run_text("line_ok", &base, &[]).expect("the unchanged deck runs");
    let two = "Lo=0.3u 0.1u 0.3u";
    let cases: Vec<(String, &str)> = vec![
        (
            deck("W1 a 0 b 0 N=1 L=0 RLGCMODEL=m", &format!("N=1 {ok}"), ""),
            "line:length",
        ),
        (
            deck("W1 a 0 b 0 N=1 RLGCMODEL=m", &format!("N=1 {ok}"), ""),
            "line:length",
        ),
        (
            deck("W1 a 0 b N=1 L=1 RLGCMODEL=m", &format!("N=1 {ok}"), ""),
            "line:nodes",
        ),
        (deck(w, &format!("N=2 {ok}"), ""), "line:n"),
        (
            deck("W1 a 0 b 0 N=1 L=1 RLGCMODEL=q", &format!("N=1 {ok}"), ""),
            "line:model",
        ),
        (
            deck("W1 a 0 b 0 N=1 L=1", &format!("N=1 {ok}"), ""),
            "line:data",
        ),
        (
            deck(&format!("{w} m=2"), &format!("N=1 {ok}"), ""),
            "line:param:m",
        ),
        (
            deck(&format!("{w} FGD=1g"), &format!("N=1 {ok}"), ""),
            "line:param:fgd",
        ),
        (
            deck(&format!("{w} causal=LC"), &format!("N=1 {ok}"), ""),
            "line:param:causal",
        ),
        (
            deck(&format!("{w} causal=RG"), &format!("N=1 {ok}"), ""),
            "line:param:causal",
        ),
        (
            deck(w, &format!("N=1 {ok} Rognd=1"), ""),
            "line:model:rognd",
        ),
        (deck(w, &format!("N=1 {ok} len=2"), ""), "line:model:len"),
        (deck(w, "N=1 Co=120p", ""), "line:entries"),
        (
            deck(pair, &format!("N=2 {two} Co=120p -5p"), ""),
            "line:entries",
        ),
        (deck(w, "N=1 Lo=-1u Co=120p", ""), "line:definite"),
        (
            deck(pair, "N=2 Lo=0.3u 0.31u 0.3u Co=120p -5p 120p", ""),
            "line:definite",
        ),
        (
            deck(pair, &format!("N=2 {two} Co=120p 5p 120p"), ""),
            "line:maxwell",
        ),
        (deck(w, &format!("N=1 {ok} Ro=-1"), ""), "line:semidefinite"),
        (
            deck(pair, &format!("N=2 {two} Co=120p -5p 120p Ro=1 2 1"), ""),
            "line:semidefinite",
        ),
        (deck(w, &format!("N=1 {ok} Gd=4e-10"), ""), "line:definite"),
        (
            deck(
                "W1 a 0 b 0 N=1 L=1 FILE=nofile.rlgc",
                &format!("N=1 {ok}"),
                "",
            ),
            "line:file-missing",
        ),
    ];
    for (deck, key) in &cases {
        match try_run_text("line_bad", deck, &[]) {
            Ok(_) => panic!("{key}: ran\n{deck}"),
            Err(e) => assert!(e.contains(key), "{key}:\n{e}\n{deck}"),
        }
    }
    // tables
    let edit = |f: &dyn Fn(&mut [f64; 5])| table(1e5, true, f);
    let tables: Vec<(String, &str, &str)> = vec![
        (
            table(1e5, true, |_| ()).replace("H/m", "nH/m"),
            "line:file",
            "units are fixed",
        ),
        (
            edit(&|r| r[2] = if r[0] > 1e9 { -r[2] } else { r[2] }),
            "line:definite",
            "Hz",
        ),
        (
            edit(&|r| r[1] = if r[0] > 1e9 { -r[1] } else { r[1] }),
            "line:semidefinite",
            "Hz",
        ),
        (
            edit(&|r| r[0] = if r[0] > 1e9 { 1e9 } else { r[0] }),
            "line:frequency",
            "does not rise",
        ),
        (table(1e8, false, |_| ()), "line:dc-row", "row `0`"),
        (table(1e9, false, |_| ()), "line:dc-row", "row `0`"),
        (table(1e10, true, |_| ()), "line:rows", "at least 4"),
    ];
    for (t, key, text) in &tables {
        let e = with_table(t, 0.5, "")
            .err()
            .unwrap_or_else(|| panic!("{key}: ran\n{t}"));
        assert!(e.contains(key) && e.contains(text), "{key} {text}:\n{e}");
    }
}

/// A `W` without `N=` is still the current-controlled switch.
#[test]
fn w_without_n_stays_the_switch() {
    let r = run(
        "line_csw",
        "* switch\nV1 a 0 1\nI1 0 c 1m\nV2 c 0 0\nW1 a b V2 sw\nR1 b 0 1k\n\
         .model sw CSW(Ron=1k Roff=1g It=0.5m)\n.op\n.end\n",
    );
    let v = complex(&r.plots[0], "V(b)")[0].0;
    assert!((v - 0.5).abs() < 1e-3, "{v}");
}

/// A passive causal line whose R falls with the frequency, `z = s 250 nH + 0.5/(1 + s/w0)`
/// per metre, `w0 = 2 pi 1 MHz`, C = 100 pF/m, 0.1 m, shorted: `sqrt(z/y) tanh(l sqrt(z y))`. At the
/// rows of the table `.ac` gives the table's line (1.1.0: 50.0 instead of 0.495 mohm at 10 MHz), and
/// `.tran` names the error of its fit.
#[test]
fn falling_resistance_follows_the_table() {
    let z = |f: f64| Z(0.5, 0.0) / Z(1.0, f / 1e6) + Z(0.0, 2.0 * PI * f * 250e-9);
    let input = |f: f64| {
        let (a, b, _) = abcd(z(f), Z(0.0, 2.0 * PI * f * 100e-12), 0.1);
        b / a
    };
    let table = |per_decade: u32| {
        let mut t = String::from(
            "# rlgc 1\nconductors 1\nunit f Hz  R ohm/m  L H/m  G S/m  C F/m\n\
             0 0.5 1.704225284540523e-07 0 1e-10\n",
        );
        for k in 0..=2 * per_decade {
            let f = 1e5 * fs_libm::pow(10.0, f64::from(k) / f64::from(per_decade));
            let z = z(f);
            t += &format!(
                "{f:.17e} {:.17e} {:.17e} 0 1e-10\n",
                z.0,
                z.1 / (2.0 * PI * f)
            );
        }
        t
    };
    let file = std::env::temp_dir().join(format!("fs-fall-{}.rlgc", tmp_tag()));
    let deck = |more: &str| {
        format!(
            "* short\nI1 0 a AC 1\nVs b 0 0\nW1 a 0 b 0 N=1 L=0.1 FILE=\"{}\"\n{more}\n.end\n",
            file.display()
        )
    };
    for (per_decade, between) in [(1, 0.35), (10, 0.02)] {
        std::fs::write(&file, table(per_decade)).unwrap();
        let r = run("line_fall", &deck(".ac dec 20 100k 10meg"));
        let p = &r.plots[0];
        for (k, (f, v)) in freqs(p).iter().zip(complex(p, "V(a)")).enumerate() {
            let want = input(*f);
            let e = v.0 / want.0 - 1.0;
            let limit = if k % (20 / per_decade) as usize == 0 {
                1e-6
            } else {
                between
            };
            assert!(
                e.abs() < limit,
                "{per_decade}: R at {f:e}: {} {}",
                v.0,
                want.0
            );
        }
        assert!(
            !r.log.contains("the fit of the table for .tran"),
            "{}",
            r.log
        );
    }
    let r = run(
        "line_fall",
        &deck("I2 0 a PULSE(0 1m 0 1u 1u 5u 20u)\n.tran 10u"),
    );
    std::fs::remove_file(&file).ok();
    let said = "WARNING: lossy line w1: the fit of the table for .tran, largest errors at its rows";
    assert!(r.log.contains(said), "{}", r.log);
}

/// G = f Gd from 1 Hz to 15 GHz within 1 %; outside the notice gives the deviation.
#[test]
fn dielectric_loss_holds_from_1_hz() {
    let deck = |sweep: &str| {
        format!(
            "* Gd\nV1 a 0 AC 1\nW1 a 0 b 0 N=1 L=1u RLGCMODEL=m\nRb b 0 1e18\n\
             .model m W MODELTYPE=RLGC N=1 Lo=0.3u Co=100p Gd=1e-11\n.ac {sweep}\n.end\n"
        )
    };
    let r = run("line_gd1", &deck("list 1 1k 1meg 1g 15g"));
    let p = &r.plots[0];
    for (f, y) in freqs(p).iter().zip(complex(p, "I1(W1)")) {
        // the load of 1e18 ohm is in y
        let g = (y.0 - 1e-18) / 1e-6 / f;
        assert!((g / 1e-11 - 1.0).abs() < 0.01, "G at {f:e}: {g:e}");
    }
    assert!(
        r.log
            .contains("G = Go + f Gd within 1 % from 1 Hz to 15 GHz")
    );
    assert!(!r.log.contains("the part f Gd is"), "{}", r.log);
    // 1 - (2/pi) atan(1 THz / 100 GHz) = (2/pi) atan(0.1)
    let r = run("line_gd2", &deck("dec 1 1 100g"));
    let said = "at 1.000e11 Hz the part f Gd is 6.3 % smaller";
    assert!(r.log.contains(said), "{}", r.log);
}
