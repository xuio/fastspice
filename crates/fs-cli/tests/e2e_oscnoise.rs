//! `.noise ... hb` with `.hb ... osc=`: the noise of oscillators (docs/USER-GUIDE.md 4.10). Known answers:
//! the tank by hand, the width of the line and its power, van der Pol's equation with an adjoint
//! integration of our own, and how far a direct current or the supply pull the frequency.

mod common;
use fs_libm::{hypot, log10, pow};
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::f64::consts::{PI, TAU};
use std::path::PathBuf;
use std::process::Command;

/// `k T` at the 27 C of a deck.
const KT: f64 = 1.380649e-23 * 300.15;

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

struct Out {
    code: Option<i32>,
    text: String,
    plots: Vec<Plot>,
}

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-oscn-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn run(&self, name: &str, text: &str) -> Out {
        let deck = self.0.join(name).with_extension("net");
        std::fs::write(&deck, format!("* t\n{text}\n.end\n")).unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        let read = |ext: &str| std::fs::read(deck.with_extension(ext)).unwrap_or_default();
        Out {
            code: o.status.code(),
            text: format!(
                "{}{}",
                fs_out::log::decode_log(&read("log")),
                String::from_utf8_lossy(&o.stderr)
            ),
            plots: fs_out::raw::read_raw(&read("raw"))
                .map(|r| r.plots)
                .unwrap_or_default(),
        }
    }
}

impl Out {
    fn says(&self, text: &str) {
        assert!(self.text.contains(text), "{text}: {}", self.text);
    }
    fn fails(&self, text: &str) {
        assert_ne!(self.code, Some(0), "{}", self.text);
        self.says(text);
    }
    fn no_warning(&self) {
        assert!(!self.text.contains("WARNING"), "{}", self.text);
    }
    fn ok(&self) -> &Plot {
        assert_eq!(self.code, Some(0), "{}", self.text);
        &self.plots[0]
    }
    /// A column of the noise, over the offsets.
    fn col(&self, name: &str) -> Vec<f64> {
        match self.ok().column(&name.to_lowercase()) {
            Some(Column::Real(v)) => v.clone(),
            Some(Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
            _ => panic!("no {name}: {:?}", self.plots[0].names),
        }
    }
    /// The size of harmonic `k` of a column of `.hb`.
    fn line(&self, name: &str, k: usize) -> f64 {
        match self.ok().column(name) {
            Some(Column::Complex(v)) => hypot(v[k].re, v[k].im),
            _ => panic!("no {name}: {:?}", self.plots[0].names),
        }
    }
    /// The number after `key` in the log.
    fn number(&self, key: &str) -> f64 {
        self.says(key);
        let t = self.text.split(key).nth(1).unwrap().trim_start();
        let end = t
            .find(|c: char| !(c.is_ascii_digit() || "+-.e".contains(c)))
            .unwrap_or(t.len());
        t[..end].parse().unwrap()
    }
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol * b.abs(), "{a:.15e} {b:.15e}");
}

/// Two values in dB, `tol` in dB.
fn near_db(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a:.6} {b:.6} dB");
}

fn db(x: f64) -> f64 {
    10.0 * log10(x)
}

/// A tank of 1 uH and 1 nF with 10 kohm, held at 1 V: a white current `4 k T G` gives
/// `k T G / (4 pi^2 A^2 C^2 fm^2)` through the phase, and through the amplitude, which comes back with
/// `a / C`, the same times `fm^2 / (fm^2 + (a / 2 pi C)^2)`.
#[test]
fn a_tank_by_hand() {
    let d = Dir::new("tank");
    let o = d.run(
        "a",
        "C1 t 0 1n\nL1 t 0 1u Rser=0\nR1 t 0 10k\nB1 t 0 I=-1.1e-4*V(t)+(4e-5/3)*V(t)**3\nV1 x 0 0\n\
         .hb 5Meg osc=V(t) order=9\n.noise V(t) V1 dec 2 1 10k hb",
    );
    o.no_warning();
    let (g, a, c) = (1e-4, 1e-5, 1e-9);
    let (ssb, pn, noise) = (o.col("V(ssb)"), o.col("V(pn)"), o.col("V(onoise)"));
    for (k, &f) in o.ok().x().iter().enumerate() {
        let want = KT * g / (TAU * TAU * c * c * f * f);
        near_db(pn[k], db(want), 1e-3);
        let back = a / (TAU * c);
        let all = want * (1.0 + f * f / (f * f + back * back));
        near_db(ssb[k], db(all), 0.02);
        near(noise[k], (0.5 * all).sqrt(), 3e-3);
    }
    // c = k T G / (A C w)^2
    near(o.number("by c = "), KT * g / (c * c * 1e15), 1e-4);
}

/// The second harmonic moves with twice the phase: 6 dB more, a corner four times as far away.
#[test]
fn harmonics() {
    let d = Dir::new("harm");
    let run = |k: &str| {
        d.run(
            &format!("a{k}"),
            &format!(
                "C1 t 0 1n\nL1 t 0 1u Rser=0\nR1 t 0 10k\nB1 t 0 I=-2e-4*V(t)+4e-5*V(t)**2+1.33e-4*V(t)**3\n\
                 V1 x 0 0\n.hb 5Meg osc=V(t) order=9\n.noise V(t) V1 dec 1 1 1k hb {k}"
            ),
        )
    };
    let (a, b, c) = (run(""), run("2"), run("3"));
    for (b, i) in [(&b, 2.0), (&c, 3.0)] {
        b.no_warning();
        for (x, y) in a.col("V(pn)").iter().zip(b.col("V(pn)")) {
            near_db(y, x + 2.0 * db(i), 3e-5);
        }
        near(
            b.number("flat up to "),
            i * i * a.number("flat up to "),
            1e-3,
        );
    }
}

/// A line that is wide: its shape near the carrier, and all of its power.
#[test]
fn the_width_of_a_line() {
    let d = Dir::new("wide");
    let deck = |more: &str| {
        format!(
            "C1 t 0 1f\nL1 t 0 25u Rser=0\nR1 t 0 1k\nB1 t 0 I=-1.0001e-3*V(t)+(4e-7/3)*V(t)**3\nV1 x 0 0\n\
             .hb 1G osc=V(t) order=9\n.noise V(t) V1 dec 50 100 100Meg hb{more}"
        )
    };
    let o = d.run("a", &deck(""));
    let w2 = 1.0 / (1e-15 * 25e-6);
    let c = KT * 1e-3 / (1e-30 * w2);
    let f0 = f64::sqrt(w2) / TAU;
    let corner = PI * f0 * f0 * c;
    near(o.number("flat up to "), corner, 1e-3);
    let x = o.ok().x();
    let pn: Vec<f64> = (o.col("V(pn)").iter())
        .map(|v| pow(10.0, v / 10.0))
        .collect();
    for (f, l) in x.iter().zip(&pn) {
        near(*l, f0 * f0 * c / (corner * corner + f * f), 1e-3);
    }
    // the amplitude adds next to nothing there
    for ((s, p), f) in o.col("V(ssb)").iter().zip(o.col("V(pn)")).zip(x) {
        assert!(*f > 1e6 || (s - p).abs() < 0.03, "{f} {s} {p}");
    }
    // both sides: the part outside of the sweep is known
    let sum: f64 = (x.windows(2).zip(pn.windows(2)))
        .map(|(x, p)| 0.5 * (x[1] - x[0]) * (p[0] + p[1]))
        .sum();
    let out = pn[0] * x[0] + f0 * f0 * c / x[x.len() - 1];
    near(2.0 * (sum + out), 1.0, 1e-3);
    // the third harmonic is so weak that the noise of the resistor counts beside it: no step at the
    // corner (3 MHz)
    let ssb = d.run("c", &deck(" 3")).col("V(ssb)");
    for v in ssb.windows(2) {
        assert!((v[1] - v[0]).abs() < 0.4, "{v:?}");
    }
}

/// `mean(v1^2)` of the current into the capacitor of van der Pol's circuit (L = C = 1, `I = e (v^3/3 -
/// v)`), by a classical Runge-Kutta integration of the adjoint equations backwards along the orbit.
fn adjoint(e: f64) -> f64 {
    let rate = |[v, i]: [f64; 2]| [e * (v - v * v * v / 3.0) - i, v];
    let step = |s: [f64; 2], h: f64| {
        let go = |k: [f64; 2], h: f64| [s[0] + h * k[0], s[1] + h * k[1]];
        let a = rate(s);
        let b = rate(go(a, 0.5 * h));
        let c = rate(go(b, 0.5 * h));
        let d = rate(go(c, h));
        [0, 1].map(|i| s[i] + h / 6.0 * (a[i] + 2.0 * b[i] + 2.0 * c[i] + d[i]))
    };
    // from one rising zero of the coil's current to the next
    let h = 1e-3;
    let (mut s, mut period) = ([2.0, 0.0], 0.0);
    for _ in 0..15 {
        let mut t = 0.0;
        loop {
            let n = step(s, h);
            t += h;
            if t > 1.0 && s[1] < 0.0 && n[1] >= 0.0 {
                let mut part = h * s[1] / (s[1] - n[1]);
                for _ in 0..5 {
                    let m = step(s, part);
                    part -= m[1] / rate(m)[1];
                }
                t += part - h;
                s = [step(s, part)[0], 0.0];
                break;
            }
            s = n;
        }
        period = t;
    }
    let n = 40_000;
    let h = period / n as f64;
    let mut orbit = vec![s];
    for k in 0..2 * n {
        orbit.push(step(orbit[k], 0.5 * h));
    }
    let back = |w: [f64; 2], v: f64| [e * (1.0 - v * v) * w[0] + w[1], -w[0]];
    let mut w = [1.0, 0.0];
    let mut mean = 0.0;
    for _ in 0..8 {
        // v1^T C dx/dt = 1
        let u = rate(orbit[2 * n]);
        let q = w[0] * u[0] + w[1] * u[1];
        w = w.map(|w| w / q);
        mean = 0.0;
        for k in (1..=n).rev() {
            let v = [2 * k, 2 * k - 1, 2 * k - 2].map(|k| orbit[k][0]);
            let go = |k: [f64; 2], h: f64| [w[0] + h * k[0], w[1] + h * k[1]];
            let a = back(w, v[0]);
            let b = back(go(a, 0.5 * h), v[1]);
            let c = back(go(b, 0.5 * h), v[1]);
            let d = back(go(c, h), v[2]);
            w = [0, 1].map(|i| w[i] + h / 6.0 * (a[i] + 2.0 * b[i] + 2.0 * c[i] + d[i]));
            mean += w[0] * w[0] / n as f64;
        }
    }
    mean
}

/// Strongly nonlinear: `c` is `2 k T G mean(v1^2)`.
#[test]
fn van_der_pol_against_its_adjoint() {
    let d = Dir::new("vdp");
    for (e, order) in [(1.0, 31), (5.0, 127)] {
        let o = d.run(
            &format!("a{e}"),
            &format!(
                "C1 t 0 1\nL1 t 0 1 Rser=0\nR1 t 0 1\nB1 t 0 I=-({e}+1)*V(t)+{e}*V(t)**3/3\nV1 x 0 0\n\
                 .hb 0.12 osc=V(t) order={order}\n.noise V(t) V1 dec 1 1u 1m hb"
            ),
        );
        o.no_warning();
        near(o.number("by c = "), 2.0 * KT * adjoint(e), 3e-6);
    }
}

const RING: &str = "XA a b vdd inv\nXB b c vdd inv\nXC c a vdd inv\n\
    .subckt inv i o vdd\nMP o i vdd vdd p1 W=20u L=1u\nMN o i 0 0 n1 W=10u L=1u\nCL o 0 0.1p\n.ends\n\
    .model n1 NMOS(VTO=0.7 KP=100u LAMBDA=0.05)\n.model p1 PMOS(VTO=-0.7 KP=50u LAMBDA=0.05)\n\
    .hb 1.7G osc=V(a) order=31\n";

/// Slow ripple of the supply moves the frequency by `K` per volt, which makes a sideband of
/// `A K / (2 fm)`: `K` from two runs with another supply.
#[test]
fn the_supply_pulls_the_frequency() {
    let d = Dir::new("push");
    let f = |k: &str, v: f64| {
        let o = d.run(k, &format!("Vdd vdd 0 {v}\n{RING}"));
        (o.ok().x()[1], o.line("v(a)", 1))
    };
    let (h, l, m) = (f("h", 3.01), f("l", 2.99), f("m", 3.0));
    let k = (h.0 - l.0) / 0.02;
    let o = d.run(
        "n",
        &format!("Vdd vdd 0 3\n{RING}.noise V(a) Vdd dec 1 1k 1Meg hb"),
    );
    o.no_warning();
    for (g, fm) in o.col("gain").iter().zip(o.ok().x()) {
        near(*g, m.1 * k / (2.0 * fm), 2e-3);
    }
}

/// The noise of a resistor that an output multiplies with the oscillation: from `fm` and from `2 f0 + fm`,
/// half of it each. With `order=1` the second is missing, and said.
#[test]
fn noise_from_beside_the_second_harmonic() {
    let d = Dir::new("mix");
    let run = |n: u32| {
        d.run(
            &format!("o{n}"),
            &format!(
                "C1 t 0 1n\nL1 t 0 1u Rser=0\nR1 t 0 10k\nB1 t 0 I=-1.1e-4*V(t)+(4e-5/3)*V(t)**3\nV1 b 0 1\n\
                 Rn b n 10k\nBout out 0 V=V(n)*V(t)\n.hb 5Meg osc=V(t) order={n}\n\
                 .noise V(out) V1 dec 1 10k 1Meg hb"
            ),
        )
    };
    let (few, good) = (run(1), run(5));
    // 4 k T R A^2 / 2 over the power A^2 / 2, and as much of the tank's as beside V(t)
    near_db(good.col("V(ssb)")[2], db(4.0 * KT * 1e4), 0.02);
    good.no_warning();
    near_db(few.col("V(ssb)")[2], db(2.0 * KT * 1e4), 0.02);
    few.says("WARNING: .noise hb: too few harmonics: with twice the order= in .hb V(ssb) would change by +3.0");
}

/// Close to the line strong flicker noise is not known: `.meas` says so and gives no number that leaves
/// these rows out; outside of them it measures.
#[test]
fn measured_where_the_noise_is_not_known() {
    let o = Dir::new("unknown").run(
        "a",
        "C1 t 0 1n\nL1 t m 1u Rser=0\nR9 m 0 100\nC9 m 0 1u\nB1 t 0 I=-1.2e-2*V(t)-2e-3*V(t)**2+3e-3*V(t)**3\n\
         V2 y 0 5\nR2 y m 1Meg\nD1 m 0 DX\n.model DX D(IS=1e-9 N=2 KF=1e-3 AF=1)\n\
         .hb 5Meg osc=V(t) order=15\n.noise V(t) V2 dec 5 1 1Meg hb\n\
         .meas noise big MAX V(ssb)\n.meas noise low MIN V(pn)\n.meas noise pp PP V(ssb)\n\
         .meas noise all INTEG V(onoise)\n.meas noise eff RMS V(onoise)\n.meas noise at1 FIND V(ssb) AT=1.3\n\
         .meas noise far MAX V(ssb) FROM 100k TO 1Meg\n.meas noise sum INTEG V(onoise) FROM 100k TO 1Meg\n\
         .meas noise at2 FIND V(ssb) AT=100k",
    );
    let ssb = o.col("V(ssb)");
    let x = o.ok().x();
    let gone = ssb.iter().filter(|v| v.is_nan()).count();
    assert!(gone > 2 && x[gone] < 5e4, "{gone} {x:?}");
    assert!(ssb[gone..].iter().all(|v| v.is_finite()), "{ssb:?}");
    o.says("these rows are NaN");
    // from the first row on 30 dB per decade: flicker noise makes no corner
    let pn = o.col("V(pn)");
    near_db(pn[gone] - pn[gone + 5], 30.0, 0.02);
    let value = |name: &str| {
        let line = (o.text.lines()).find(|l| l.to_lowercase().starts_with(&format!("{name}:")));
        line.unwrap_or_else(|| panic!("{name}: {}", o.text))
            .to_lowercase()
    };
    for name in ["big", "low", "pp", "all", "eff", "at1"] {
        assert!(value(name).contains("nan"), "{}", value(name));
    }
    for name in ["far", "sum", "at2"] {
        assert!(!value(name).contains("nan"), "{}", value(name));
    }
    for op in ["MAX", "MIN", "PP", "INTEG", "RMS"] {
        o.says(&format!("no {op}: the noise is not known from 1 to "));
    }
}

/// Flicker noise of a diode that carries a direct current: it moves the frequency as a slow current does.
/// `S = KF (I + 2 IS)^AF / f` (LTspice's junction noise current), `K` from two runs with a little more and less current, `L = K^2 S / (2 fm^2)`.
#[test]
fn flicker_noise_pulls_the_frequency() {
    let d = Dir::new("flicker");
    // an odd part (the square) makes the frequency depend on a direct current through the coil's resistor
    let deck = |i: f64, more: &str| {
        format!(
            "C1 t 0 1n\nL1 t m 1u Rser=0\nR9 m 0 100\nC9 m 0 1u\nB1 t 0 I=-1.2e-2*V(t)-2e-3*V(t)**2+3e-3*V(t)**3\n\
             I1 0 m {i}\nV2 y 0 5\nR2 y m 1Meg\nD1 m 0 DX\n.model DX D(IS=1e-9 N=2 KF=1e-9 AF=1)\n\
             .hb 5Meg osc=V(t) order=15\n{more}"
        )
    };
    let f = |k: &str, i: f64| d.run(k, &deck(i, "")).ok().x()[1];
    let k = (f("h", 1e-6) - f("l", -1e-6)) / 2e-6;
    let at = d.run("m", &deck(0.0, ""));
    let i = at.line("i(d1)", 0);
    let o = d.run("n", &deck(0.0, ".noise V(t) V2 dec 1 10 100 hb"));
    let (pn, quiet) = (o.col("V(pn)"), o.number("by c = "));
    let f0 = at.ok().x()[1];
    for (l, &fm) in pn.iter().zip(o.ok().x()) {
        let slow = k * k * 1e-9 * (i + 2e-9) / fm / (2.0 * fm * fm);
        let white = f0 * f0 * quiet / (fm * fm);
        assert!(slow > white, "{slow} {white}");
        near_db(*l, db(slow + white), 0.01);
    }
}

#[test]
fn what_is_refused() {
    let d = Dir::new("no");
    let run = |k: &str, card: &str| {
        d.run(
            k,
            &format!(
                "C1 t 0 1n\nL1 t 0 1u Rser=0\nR1 t 0 10k\nB1 t 0 I=-2e-4*V(t)+1e-4*V(t)**3\nV1 x 0 0\n\
                 .hb 5Meg osc=V(t) order=9\n{card}"
            ),
        )
    };
    run("far", ".noise V(t) V1 dec 1 1k 1G hb").fails("at most half of the");
    run("zero", ".noise V(t) V1 dec 1 1k 1Meg hb 0").fails("the number is the harmonic");
    run("high", ".noise V(t) V1 dec 1 1k 1Meg hb 10").fails("the number is the harmonic");
    run("still", ".noise V(x) V1 dec 1 1k 1Meg hb").fails("the output has no line at harmonic 1");
}

/// The example of the guide: what its text says.
#[test]
fn the_example() {
    let d = Dir::new("example");
    let deck = fs_spec::manifest_dir!().join("../../docs/examples/hb/osc_noise.cir");
    let o = d.run("a", &std::fs::read_to_string(deck).unwrap());
    o.no_warning();
    o.says("shares of c: ");
    let (ssb, pn) = (o.col("V(ssb)"), o.col("V(pn)"));
    near_db(ssb[0], pn[0], 0.1);
    assert!(ssb[ssb.len() - 1] > pn[pn.len() - 1] + 3.0);
    // flicker noise: steeper than 20 dB per decade at first
    assert!(pn[0] - pn[10] > 20.2, "{} {}", pn[0], pn[10]);
}

/// A shorted line as the resonator: what stores the energy is the slope of its admittance over the
/// frequency, `L = 4 k T G / (A B' 2 pi fm)^2` (a tank has `B' = 2 C`).
#[test]
fn a_line_as_the_resonator() {
    let d = Dir::new("line");
    let o = d.run(
        "a",
        "T1 t 0 0 0 Z0=50 Td=1n\nC1 t 0 5p\nR1 t 0 10k\nB1 t 0 I=-1.1e-4*V(t)+(4e-5/3)*V(t)**3\nV1 x 0 0\n\
         .hb 200Meg osc=V(t) order=9\n.noise V(t) V1 dec 1 10 10k hb",
    );
    o.no_warning();
    // `w C = cot(w Td) / Z0` at 201.266 MHz
    let (w, c, z, td) = (TAU * 201_265_999.56, 5e-12, 50.0, 1e-9);
    let slope = c + td / z / fs_libm::powi(fs_libm::sin(w * td), 2);
    for (l, fm) in o.col("V(pn)").iter().zip(o.ok().x()) {
        let want = 4.0 * KT * 1e-4 / fs_libm::powi(slope * TAU * fm, 2);
        near_db(*l, db(want), 1e-3);
    }
}

/// A crystal with Q = 100 000: narrow, but the two ways to `c` agree. From the gate and from the drain
/// the phase is the same.
#[test]
fn a_crystal() {
    let d = Dir::new("xtal");
    let run = |k: &str| {
        d.run(
            k,
            &format!(
                "Vdd vdd 0 3\nM1 d g 0 0 n1 W=50u L=1u\nRf d g 1Meg\nRd vdd d 5k\nC1 g 0 20p\nC2 d 0 20p\n\
                 Ls g m 10m Rser=0\nCs m n 25.3303f\nRs n d 6.28\nCp g d 4p\n\
                 .model n1 NMOS(VTO=0.7 KP=100u LAMBDA=0.02)\n.hb 10Meg osc=V({k}) order=31\n\
                 .noise V({k}) Vdd dec 1 1 100k hb"
            ),
        )
    };
    let (g, dr) = (run("g"), run("d"));
    g.no_warning();
    dr.no_warning();
    for (a, b) in g.col("V(pn)").iter().zip(dr.col("V(pn)")) {
        // (the edges of the transistor: 0.002 dB with order=61)
        near_db(*a, b, 0.02);
    }
    let (ssb, pn) = (g.col("V(ssb)"), g.col("V(pn)"));
    near_db(ssb[0], pn[0], 0.05);
    // far from the line the drain has the noise of the transistor, the gate has it through the crystal
    let far = dr.col("V(ssb)")[5];
    assert!(
        far > pn[5] + 10.0 && ssb[5] < far - 10.0,
        "{far} {ssb:?} {pn:?}"
    );
}
