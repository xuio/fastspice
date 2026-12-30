//! `.hb f osc=V(a,b)`: oscillators (docs/USER-GUIDE.md 4.8). Known answers: van der Pol's equation (its
//! series for a small nonlinearity, an integration of our own for a large one), and what does not
//! depend on the way: the node of the probe, the harmonics, `.tran`.

mod common;
use fs_libm::{hypot, powi};
use fs_out::plot::{Column, Plot};
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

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
    waves: Vec<Plot>,
}

impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-osc-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }

    fn run(&self, name: &str, text: &str) -> Out {
        let deck = self.0.join(name).with_extension("net");
        std::fs::write(&deck, text).unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .output_timeout()
            .expect("spawn fastspice");
        let read = |ext: &str| std::fs::read(deck.with_extension(ext)).unwrap_or_default();
        let plots = |ext: &str| {
            fs_out::raw::read_raw(&read(ext))
                .map(|r| r.plots)
                .unwrap_or_default()
        };
        Out {
            code: o.status.code(),
            text: format!(
                "{}{}",
                fs_out::log::decode_log(&read("log")),
                String::from_utf8_lossy(&o.stderr)
            ),
            plots: plots("raw"),
            waves: plots("wave.raw"),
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
    /// The frequency found, per plot.
    fn f0(&self) -> Vec<f64> {
        assert_eq!(self.code, Some(0), "{}", self.text);
        self.plots.iter().map(|p| p.x()[1]).collect()
    }
    /// The size of harmonic `k` of a column.
    fn line(&self, name: &str, k: usize) -> f64 {
        assert_eq!(self.code, Some(0), "{}", self.text);
        match self.plots[0].column(name) {
            Some(Column::Complex(v)) => hypot(v[k].re, v[k].im),
            _ => panic!("no {name}: {:?}", self.plots[0].names),
        }
    }
    /// The value of a measurement in the log.
    fn meas(&self, name: &str) -> f64 {
        let l = (self.text.lines()).find(|l| l.starts_with(&format!("{name}:")) && l.contains('='));
        let l = l.unwrap_or_else(|| panic!("no {name}: {}", self.text));
        let v = l.rsplit('=').next().unwrap();
        let v = v.split_whitespace().next().unwrap();
        v.trim_matches(['(', ')'])
            .split("dB")
            .next()
            .unwrap()
            .parse()
            .unwrap_or_else(|_| panic!("{l}"))
    }
    /// The time of a `.meas ... when`.
    fn at(&self, name: &str) -> f64 {
        let l = (self.text.lines()).find(|l| l.starts_with(&format!("{name}:")));
        let l = l.unwrap_or_else(|| panic!("no {name}: {}", self.text));
        l.split("AT ").nth(1).unwrap().trim().parse().unwrap()
    }
    fn no_warning(&self) {
        assert!(!self.text.contains("WARNING"), "{}", self.text);
    }
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol * b.abs(), "{a:.15e} {b:.15e}");
}

/// `x'' - e (1 - x^2) x' + x = 0` as a circuit: L = C = 1, and its period and largest value by a
/// classical Runge-Kutta integration from the settled orbit.
fn van_der_pol(e: f64) -> (f64, f64) {
    let rate = |[x, y]: [f64; 2]| [y, e * (1.0 - x * x) * y - x];
    let step = |s: [f64; 2], h: f64| {
        let go = |k: [f64; 2], h: f64| [s[0] + h * k[0], s[1] + h * k[1]];
        let a = rate(s);
        let b = rate(go(a, 0.5 * h));
        let c = rate(go(b, 0.5 * h));
        let d = rate(go(c, h));
        [0, 1].map(|i| s[i] + h / 6.0 * (a[i] + 2.0 * b[i] + 2.0 * c[i] + d[i]))
    };
    let h = 1e-4;
    // from a maximum of x to the next: y = 0 falling, the crossing by one last short step
    let mut s = [2.0, 0.0];
    let mut period = 0.0;
    for _ in 0..12 {
        let mut t = 0.0;
        loop {
            let n = step(s, h);
            t += h;
            if t > 1.0 && s[1] > 0.0 && n[1] <= 0.0 {
                let mut part = h * s[1] / (s[1] - n[1]);
                for _ in 0..4 {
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
    (period, s[0])
}

fn deck_vdp(e: f64, card: &str) -> String {
    format!("* t\nL1 t 0 1 Rser=0\nC1 t 0 1\nB1 t 0 I={e}*(V(t)**3/3-V(t))\n{card}\n.end\n")
}

/// A weak nonlinearity: frequency `1 - e^2/16 + 17 e^4/3072`, first line `2 + e^2/64`, third `e/4`.
#[test]
fn a_weakly_driven_tank() {
    let d = Dir::new("weak");
    let e = powi(1000.0, 1).sqrt() * 1e-3;
    let o = d.run(
        "a",
        "* t\nL1 t 0 1u Rser=0\nC1 t 0 1n\nB1 t 0 I=-1m*V(t)+(1m/3)*V(t)**3\n.hb 5Meg osc=V(t) order=9\n\
         .meas hb f0 PARAM OSCFREQ\n.meas hb d THD V(t) AT=OSCFREQ\n.meas hb v3 FIND mag(V(t)) AT=3*OSCFREQ\n.end\n",
    );
    o.no_warning();
    let f = 1.0 / (std::f64::consts::TAU * 1e-15f64.sqrt());
    let f = f * (1.0 - e * e / 16.0 + 17.0 * powi(e, 4) / 3072.0);
    near(o.f0()[0], f, 2e-10);
    near(o.line("v(t)", 1), 2.0 + e * e / 64.0, 1e-7);
    near(o.line("v(t)", 3), e / 4.0, 1e-3);
    // the same in measures: the third line is all the distortion but e^2
    near(o.meas("f0"), f, 1e-6);
    near(o.meas("v3"), e / 4.0, 1e-3);
    near(o.meas("d"), e / 8.0, 2e-3);
    // the tone found is the tone of the log line, which Python and the playground read
    let tones = o.text.split(".hb: tones ").nth(1).unwrap();
    let tone: f64 = tones.split(' ').next().unwrap().parse().unwrap();
    near(tone, f, 2e-10);
}

/// A strong one: period and peak against the integration.
#[test]
fn van_der_pol_with_a_strong_nonlinearity() {
    let d = Dir::new("strong");
    for (k, (e, order, guess)) in [(1.0, 63, 0.16), (5.0, 127, 0.1)].into_iter().enumerate() {
        let (period, peak) = van_der_pol(e);
        let o = d.run(
            &format!("a{k}"),
            &deck_vdp(e, &format!(".hb {guess} osc=V(t) order={order} wave")),
        );
        o.no_warning();
        near(o.f0()[0], 1.0 / period, 1e-9);
        // the waveform: one period of the frequency found, up to its largest value
        let w = &o.waves[0];
        let t = w.x();
        near(t[t.len() - 1], period, 1e-9);
        let Some(Column::Real(v)) = w.column("v(t)") else {
            panic!("{:?}", w.names)
        };
        let top = v.iter().fold(0.0, |m, v| fs_spec::fmax(m, *v));
        assert!(
            top <= peak * (1.0 + 1e-6) && top > peak * 0.998,
            "{top} {peak}"
        );
    }
}

const RING: &str = "* t\nVdd vdd 0 3\nXA a b vdd inv\nXB b c vdd inv\nXC c a vdd inv\n\
    .subckt inv i o vdd\nMP o i vdd vdd p1 W=20u L=1u\nMN o i 0 0 n1 W=10u L=1u\nCL o 0 0.1p\n.ends\n\
    .model n1 NMOS(VTO=0.7 KP=100u LAMBDA=0.05)\n.model p1 PMOS(VTO=-0.7 KP=50u LAMBDA=0.05)\n";

/// Three inverters: the same from every node and between two of them, the guess far away, and
/// `.tran` has the same period.
#[test]
fn a_ring_is_tran() {
    let d = Dir::new("ring");
    let run = |k: &str, card: &str| d.run(k, &format!("{RING}{card}\n.end\n"));
    let a = run("a", ".hb 2g osc=V(a) order=31");
    let (f, v) = (a.f0()[0], a.line("v(a)", 1));
    for (k, card) in [
        ("b", ".hb 1.2g osc=V(b) order=31"),
        ("c", ".hb 200Meg osc=V(a,c) order=31"),
    ] {
        let o = run(k, card);
        near(o.f0()[0], f, 1e-8);
        near(o.line("v(a)", 1), v, 1e-6);
        near(o.line("v(c)", 3), a.line("v(a)", 3), 1e-5);
    }
    let t = run(
        "t",
        ".ic V(a)=2 V(b)=0.5\n.tran 0 40n 20n 0.1p\n.meas t1 when V(a)=1.5 rise=2\n.meas t2 when V(a)=1.5 rise=32",
    );
    assert_eq!(t.code, Some(0), "{}", t.text);
    near(30.0 / (t.at("t2") - t.at("t1")), f, 2e-5);
}

/// A crystal with Q = 100 000: the start is narrow, `.tran` would need seconds. From the gate and from the
/// drain the same oscillation.
#[test]
fn a_crystal() {
    let d = Dir::new("xtal");
    let run = |k: &str, node: &str| d.run(k, &crystal(node, 1e7));
    let (g, dr) = (run("g", "g"), run("d", "d"));
    near(g.f0()[0], dr.f0()[0], 1e-10);
    near(g.line("v(d)", 1), dr.line("v(d)", 1), 1e-6);
}

fn crystal(node: &str, card: f64) -> String {
    format!(
        "* t\nVdd vdd 0 3\nM1 d g 0 0 n1 W=50u L=1u\nRf d g 1Meg\nRd vdd d 5k\nC1 g 0 20p\nC2 d 0 20p\n\
         Ls g m 10m Rser=0\nCs m n 25.3303f\nRs n d 6.28\nCp g d 4p\n\
         .model n1 NMOS(VTO=0.7 KP=100u LAMBDA=0.02)\n.hb {card} osc=V({node}) order=31\n.end\n"
    )
}

/// The card's frequency 0.1 % and 1 % beside the crystal's: 100 and 1000 times its width.
#[test]
fn a_crystal_beside_the_card() {
    let d = Dir::new("beside");
    let at = |f: f64| d.run("a", &crystal("g", f)).f0()[0];
    let f = at(1e7);
    for off in [1.001, 0.999, 1.01, 0.99] {
        near(at(f * off), f, 1e-10);
    }
}

/// A bipolar Colpitts oscillator with much more gain than it needs: it starts at 23.6 MHz, ends near 19 MHz
/// and is driven into saturation. The same from the emitter, and as `.tran`.
#[test]
fn a_saturated_colpitts_is_tran() {
    let d = Dir::new("colpitts");
    let run = |k: &str, card: &str| {
        d.run(
            k,
            &format!(
                "* t\nVcc vcc 0 5\nL1 vcc c 1u Rser=0\nR1 vcc c 5k\nC1 c e 100p\nC2 e 0 220p\nRE e 0 1k\n\
                 RB1 vcc b 20k\nRB2 b 0 10k\nCB b 0 1n\nQ1 c b e n1\n\
                 .model n1 NPN(IS=1e-15 BF=150 CJE=1p CJC=0.5p TF=50p VAF=80)\n{card}\n.end\n"
            ),
        )
    };
    let c = run("c", ".hb 19Meg osc=V(c) order=63");
    let e = run("e", ".hb 19Meg osc=V(e) order=63");
    near(e.f0()[0], c.f0()[0], 1e-8);
    near(e.line("v(c)", 1), c.line("v(c)", 1), 1e-6);
    let t = run(
        "t",
        "I9 0 c PULSE(0 1m 0 1n 1n 20n)\n.tran 0 160u 150u 0.02n\n\
         .meas t1 when V(c)=5 rise=2\n.meas t2 when V(c)=5 rise=152",
    );
    near(150.0 / (t.at("t2") - t.at("t1")), c.f0()[0], 2e-5);
}

/// The eighth power of the oscillation has a mean value of 35/128. On eight samples it is 36/128, and
/// no device reads that node: said all the same.
#[test]
fn an_output_behind_a_nonlinear_part() {
    let d = Dir::new("detector");
    let run = |name: &str, more: &str| {
        d.run(
            name,
            &format!(
                "* t\nC1 t 0 1n\nL1 t 0 1u Rser=0\nR1 t 0 10k\nB1 t 0 I=-1.1e-4*V(t)+(4e-5/3)*V(t)**3\n\
                 Bdet out 0 V=V(t)**8\nRload out 0 1k\n.hb 5Meg osc=V(t) {more}"
            ),
        )
    };
    let few = run("few", "order=1 oversample=2");
    few.says("WARNING: .hb: too few harmonics (order=1): with order=5, ");
    let good = run("good", "order=9");
    good.no_warning();
    near(good.line("v(out)", 0), 35.0 / 128.0, 1e-5);
}

/// A shorted line as the resonator (its matrix is that of the frequency found): `w C = cot(w Td) / Z0`,
/// moved by the third harmonic. The cubic current makes `g A^3 / 4` there, the resonator turns it into the
/// voltage `V3` (in quadrature), and that comes back at the fundamental as the susceptance `g V3 / A`. At
/// three times the frequency this resonator is inductive, so it goes up; a tank of L and C goes down.
#[test]
fn a_line_as_the_resonator() {
    let d = Dir::new("line");
    let o = d.run(
        "a",
        "* t\nT1 t 0 0 0 Z0=50 Td=1n\nC1 t 0 5p\nB1 t 0 I=-10u*V(t)+10u*V(t)**3\n\
         .hb 200Meg osc=V(t) order=9\n.end\n",
    );
    o.no_warning();
    let (c, z, td, g) = (5e-12, 50.0, 1e-9, 1e-5);
    let (sin, tan) = (fs_libm::sin, fs_libm::tan);
    let (mut lo, mut hi) = (1e8, 1.57e9);
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if mid * c * z * tan(mid * td) < 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let w = lo;
    let a = (4.0f64 / 3.0).sqrt();
    let v3 = -g * powi(a, 3) / 4.0 / (3.0 * w * c - 1.0 / (z * tan(3.0 * w * td)));
    // w dB/dw of the resonator
    let slope = w * c + w * td / z / powi(sin(w * td), 2);
    let moved = g * v3 / a / slope;
    near(moved, 1.352e-7, 1e-3);
    near(o.f0()[0], w * (1.0 + moved) / std::f64::consts::TAU, 1e-11);
    near(o.line("v(t)", 1), a, 1e-6);
    near(o.line("v(t)", 3), v3, 1e-4);
}

/// Every step finds its own frequency.
#[test]
fn stepped() {
    let d = Dir::new("step");
    let o = d.run(
        "a",
        &deck_vdp(1.0, ".step param q list 1 4\n.hb 0.16 osc=V(t) order=63")
            .replace("C1 t 0 1\n", "C1 t 0 {q}\nC2 t 0 1n\n"),
    );
    let f = o.f0();
    assert_eq!(f.len(), 2);
    // C = 4 with e = 1 / 2 in its own time
    near(f[0], 1.0 / van_der_pol(1.0).0, 1e-8);
    near(f[1], 0.5 / van_der_pol(0.5).0, 1e-8);
}

/// No oscillation, or none that ends: an error with the reason.
#[test]
fn without_an_oscillation() {
    let d = Dir::new("none");
    let tank = "* t\nL1 t 0 1u\nC1 t 0 1n\n";
    let run = |k: &str, more: &str, card: &str| d.run(k, &format!("{tank}{more}\n{card}\n.end\n"));
    let card = ".hb 5Meg osc=V(t) order=9";
    run("dead", "R1 t 0 1k\nD1 t 0 DX\n.model DX D(IS=1e-14)", card)
        .fails("no oscillation found at V(t): at small signal no oscillation grows there");
    run("dead2", "R1 t 0 1k\nD1 t 0 DX\n.model DX D(IS=1e-14)", card).fails(
        "can miss a narrow resonance (a crystal) unless the card's frequency is close to it",
    );
    run("linear", "G1 t 0 t 0 -1m", card)
        .fails("no oscillation found at V(t): the circuit is linear");
    run("free", "G1 t 0 t 0 -1m\nB1 t 0 I=-1n*V(t)**3", card).fails("the amplitude grows beyond");
    // what is not there yet is refused by name
    let b1 = "B1 t 0 I=-1m*V(t)+1m*V(t)**3";
    run("two", b1, ".hb 5Meg 1Meg osc=V(t)").fails("an oscillator with further tones");
    run("driven", &format!("{b1}\nI2 0 t SINE(0 1u 1Meg)"), card)
        .fails("cannot take i2: no source may repeat beside an oscillator");
    run(
        "ac",
        &format!("{b1}\nI2 0 t AC 1\n.ac dec 5 1k 1Meg hb"),
        card,
    )
    .fails(".ac ... hb of an oscillator");
    run("save", b1, &format!("{card} save")).fails("save or start= of an oscillator");
    // one side of a differential oscillator: the message names the way out
    let pair = "* t\nVDD vdd 0 1.9\nLa vdd a 700n Rser=2\nCa a 0 17p\nRa vdd a 3.5k\nMa a b s 0 M L=1u W=1u\n\
                Lb vdd b 700n Rser=2\nCb b 0 17p\nRb vdd b 3.5k\nMb b a s 0 M L=1u W=1u\nRS s 0 1.2k\n\
                CS s 0 3p\n.model M NMOS(LEVEL=1 VTO=0.58 KP=3.3m)\n";
    let of = |k: &str, osc: &str| d.run(k, &format!("{pair}.hb 45Meg osc={osc} order=9\n.end\n"));
    of("side", "V(a)").fails("for a differential oscillator name both sides: osc=V(a,b)");
    assert_eq!(of("sides", "V(a,b)").f0().len(), 1);
    run("node", b1, ".hb 5Meg osc=V(x)").fails("there is no node x");
    run("volt", b1, ".hb 5Meg osc=I(L1)").fails("a voltage V(node[,node]) is needed");
}

/// Two tanks in one circuit: the frequency of the card chooses, and the log names the other one.
#[test]
fn two_oscillations() {
    let d = Dir::new("two");
    let run = |k: &str, f: &str| {
        d.run(
            k,
            &format!(
                "* t\nL1 t a 1u Rser=0\nC1 t a 1n\nL2 a 0 1u Rser=0\nC2 a 0 1.4n\n\
                 B1 t 0 I=-1m*V(t)+1m*V(t)**3\n.hb {f} osc=V(t) order=9\n.end\n"
            ),
        )
    };
    let (hi, lo) = (run("hi", "5Meg"), run("lo", "4.3Meg"));
    near(hi.f0()[0], 5.03292e6, 1e-3);
    near(lo.f0()[0], 4.25360e6, 1e-3);
    hi.says("NOTICE: .hb: an oscillation can also start at 4.25");
    lo.says("NOTICE: .hb: an oscillation can also start at 5.03");
}

/// The example of the guide: more capacitance, less frequency.
#[test]
fn the_example() {
    let d = Dir::new("example");
    let at = common::root().join("docs/examples/hb/osc_colpitts.cir");
    let o = d.run("osc", &std::fs::read_to_string(at).unwrap());
    o.no_warning();
    let f = o.f0();
    assert!(f.len() == 3 && f[0] > f[1] && f[1] > f[2], "{f:?}");
    // the tank with both capacitors in series and the junctions: within 2 % of LC alone
    for (f, c2) in f.iter().zip([180e-12, 220e-12, 270e-12]) {
        let c: f64 = 100e-12 * c2 / (100e-12 + c2);
        near(*f, 1.0 / (std::f64::consts::TAU * (1e-6 * c).sqrt()), 2e-2);
    }
}
