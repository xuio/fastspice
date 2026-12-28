//! Network parameters of `.net`, `.lin` and `.sp`: against LTspice 17.2.4,
//! against closed forms, on both tiers.

mod common;

use common::{Run, try_run_text};
use fs_out::plot::{C64, Column, Plot};

fn run(text: &str) -> Run {
    try_run_text("net", text, &[]).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn complex(p: &Plot, col: &str) -> Vec<C64> {
    let z = common::complex(p, col);
    z.into_iter().map(|(re, im)| C64::new(re, im)).collect()
}

fn is_net(name: &str) -> bool {
    fs_ir::output::net_type(name.split('(').next().unwrap()).is_some()
}

fn net_names(p: &Plot) -> Vec<String> {
    p.names.iter().filter(|n| is_net(n)).cloned().collect()
}

type Bits = Vec<(u64, u64)>;

/// Every value of the columns `keep` picks, as bits.
fn bits(p: &Plot, keep: impl Fn(&str) -> bool) -> Bits {
    let mut v = Vec::new();
    for (n, c) in p.names.iter().zip(&p.cols).filter(|(n, _)| keep(n)) {
        let Column::Complex(c) = c else {
            assert_eq!(n, "frequency");
            continue;
        };
        v.extend(c.iter().map(|z| (z.re.to_bits(), z.im.to_bits())));
    }
    v
}

fn near(a: C64, re: f64, im: f64, tol: f64, what: &str) {
    let e = fs_libm::hypot(a.re - re, a.im - im);
    assert!(
        e <= tol * fs_spec::fmax(fs_libm::hypot(re, im), 1e-3),
        "{what}: {a:?}, want {re} {im}"
    );
}

/// Names, order, types and values of LTspice's columns. The decks: every form of the card with
/// loads, default and overriding impedances, current sources and an external source resistor;
/// ports between two nodes; one-ports; `.step`; `.save`; networks without Z, Y or H; an
/// amplifier stage. LTspice writes numbers such as 1e17 where a matrix does not exist: only
/// there ours may be NaN.
#[test]
fn as_ltspice() {
    for (name, tol) in [
        ("net_forms", 1e-9),
        ("net_float", 1e-9),
        ("net_oneport", 1e-9),
        ("net_stepmeas", 1e-9),
        ("net_save", 1e-9),
        ("net_singular", 1e-9),
        ("net_cs", 1e-6),
    ] {
        let Some((names, rows)) = net_fixture(name) else {
            return;
        };
        for mode in ["run", "check"] {
            let r = common::run_deck(name, &["--mode", mode]).unwrap();
            let have: Vec<String> = (r.plots[0].names.iter())
                .filter(|n| *n == "frequency" || is_net(n) || n.starts_with("V("))
                .cloned()
                .collect();
            assert_eq!(have, names, "{name}");
            let (mut nan, mut compared) = (0, 0);
            for (c, n) in names.iter().enumerate().skip(1) {
                let ours: Vec<C64> = (r.plots.iter())
                    .flat_map(|p| complex(p, &n.to_lowercase()))
                    .collect();
                assert_eq!(ours.len(), rows.len(), "{name} {n}");
                let top = rows
                    .iter()
                    .map(|r| fs_libm::hypot(r[c].0, r[c].1))
                    .fold(1e-9, fs_spec::fmax);
                for (z, r) in ours.iter().zip(&rows) {
                    if z.re.is_nan() {
                        assert!(name == "net_singular" && is_net(n), "{name} {n}");
                        nan += 1;
                        continue;
                    }
                    let e = fs_libm::hypot(z.re - r[c].0, z.im - r[c].1);
                    // 1e-12: a floating node where LTspice shows rounding of zero
                    assert!(
                        e <= tol * top || e <= 1e-12,
                        "{name} {n}: {z:?}, LTspice {:?}",
                        r[c]
                    );
                    compared += 1;
                }
            }
            // singular: Z, Y (4 columns) of two networks each, H, Zin, Yin.. of the third
            assert_eq!(nan > 0, name == "net_singular", "{name}");
            assert!(compared >= 6, "{name}");
        }
    }
}

/// The fixture with `null` (LTspice's NaN) read as NaN.
fn net_fixture(name: &str) -> Option<(Vec<String>, common::ComplexRows)> {
    let p = common::root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let num = |x: &serde_json::Value| x.as_f64().unwrap_or(f64::NAN);
        let cell = |x: &serde_json::Value| match x.as_array() {
            Some(z) => (num(&z[0]), num(&z[1])),
            None => (num(x), 0.0),
        };
        let names = v["names"].as_array()?.iter();
        Some((
            names.map(|n| n.as_str().unwrap().to_string()).collect(),
            (v["rows"].as_array()?.iter())
                .map(|r| r.as_array().unwrap().iter().map(cell).collect())
                .collect(),
        ))
    })
}

const STAR: &str = "R1 a m 30\nR2 m b 70\nR3 m c 20\nR4 m 0 200\nC4 m 0 1n\n";

/// The same network in the three ways of writing ports: the same bits; a deck's own columns are
/// those of the deck without a request; T0 = T1 (check mode).
#[test]
fn three_forms_same_bits() {
    let forms = [
        (
            "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\nV3 c 0 Rser=60\n",
            ".net V1 V2 V3\n.ac dec 5 1k 100meg\n",
        ),
        (
            "P3 c 0 port=3 z0=60\nP2 b 0 port=2 z0=75\nP1 a 0 AC 1 port=1\n",
            ".lin\n.ac dec 5 1k 100meg\n",
        ),
        (
            "V1 a 0 AC 1 portnum 1\nV2 b 0 portnum 2 z0 75\nV3 c 0 portnum 3 z0 60\n",
            ".sp dec 5 1k 100meg\n",
        ),
    ];
    let first = |p: &Plot| {
        let mut n = net_names(p);
        n.sort();
        n.iter()
            .map(|n| n.split('(').next().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    let mut want: Option<(Vec<String>, Bits)> = None;
    for (ports, cards) in forms {
        let text = format!("* t\n{ports}{STAR}{cards}.end\n");
        let r = run(&text);
        let c = try_run_text("net", &text, &["--mode", "check"]).unwrap();
        assert_eq!(bits(&r.plots[0], |_| true), bits(&c.plots[0], |_| true));
        let got = (first(&r.plots[0]), bits(&r.plots[0], is_net));
        assert_eq!(got.0.len(), 30);
        match &want {
            None => want = Some(got),
            // the order of the elements in the deck changes the order of the additions
            Some(w) => {
                assert_eq!(got.0, w.0);
                for (a, b) in got.1.iter().zip(&w.1) {
                    let (a, b) = (f64::from_bits(a.0), f64::from_bits(b.0));
                    assert!(
                        (a - b).abs() <= 1e-12 * fs_spec::fmax(a.abs(), 1e-3),
                        "{a} {b}"
                    );
                }
            }
        }
        // without the request: the same voltages and currents
        if cards.starts_with(".net") {
            let plain = run(&text.replace(".net V1 V2 V3\n", ""));
            assert_eq!(
                bits(&plain.plots[0], |_| true),
                bits(&r.plots[0], |n| !is_net(n))
            );
            let line = ".net v1: 3 ports: 1 v1 50, 2 v2 75, 3 v3 60 ohm";
            assert!(r.log.lines().any(|l| l == line), "{}", r.log);
        }
    }
}

/// Z of the star is known element by element, and S from a three-port with unequal reference
/// impedances obeys its definition: with every port terminated, `V_p = sqrt(R_p) S_pq a_q`.
#[test]
fn three_port_closed_form() {
    let text = format!(
        "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0\nV3 c 0\n{STAR}.net V1 V2 V3 z0=75\n.ac lin 3 1k 1meg\n.end\n"
    );
    let r = run(&text);
    let p = &r.plots[0];
    let w: Vec<f64> = (complex(p, "frequency").iter())
        .map(|f| 2.0 * std::f64::consts::PI * f.re)
        .collect();
    for (k, &w) in w.iter().enumerate() {
        // the common branch 200 ohm || 1 nF
        let (g, b) = (1.0 / 200.0, w * 1e-9);
        let d = g * g + b * b;
        let (zr, zi) = (g / d, -b / d);
        for (i, arm) in [30.0, 70.0, 20.0].into_iter().enumerate() {
            for j in 0..3 {
                let z = complex(p, &format!("z{}{}(v1)", i + 1, j + 1))[k];
                let own = if i == j { arm } else { 0.0 };
                near(z, zr + own, zi, 1e-11, "Z");
            }
        }
        // Zin1: arm 1 + branch || (145 ohm) || (95 ohm)
        let g = g + 1.0 / (70.0 + 75.0) + 1.0 / (20.0 + 75.0);
        let d = g * g + b * b;
        near(
            complex(p, "zin1(v1)")[k],
            30.0 + g / d,
            -b / d,
            1e-11,
            "Zin1",
        );
    }
}

/// A quarter-wave 75 ohm line between 50 ohm ports (a frequency-dependent device: one frequency
/// at a time): Zin = 75^2/50, S11 = 5/13, |S21| = 12/13, phase -90 degrees.
#[test]
fn quarter_wave_line() {
    let text = "* t\nV1 a 0 AC 1 Rser=50\nT1 a 0 b 0 Td=1n Z0=75\n.net V(b) V1 Rout=50\n\
                .ac list 250meg\n.end\n";
    for mode in ["run", "check"] {
        let r = try_run_text("net", text, &["--mode", mode]).unwrap();
        let v = |n: &str| complex(&r.plots[0], n)[0];
        near(v("zin(v1)"), 112.5, 0.0, 1e-9, "Zin");
        near(v("s11(v1)"), 5.0 / 13.0, 0.0, 1e-9, "S11");
        near(v("s21(v1)"), 0.0, -12.0 / 13.0, 1e-9, "S21");
        near(v("s12(v1)"), 0.0, -12.0 / 13.0, 1e-9, "S12");
    }
}

/// `stab=1`: K, mu and the maximum gain from S, in the documented form.
#[test]
fn stability_columns() {
    let text = "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a m 30\nR2 m b 70\nR3 m 0 200\n\
                G1 b 0 a 0 0.1\nR4 b 0 300\n.net V1 V2 stab=1\n.ac lin 1 1k 1k\n.end\n";
    let r = run(text);
    let v = |n: &str| complex(&r.plots[0], &format!("{n}(v1)"))[0];
    let (a, b, c, d) = (v("s11").re, v("s12").re, v("s21").re, v("s22").re);
    let det = a * d - b * c;
    let k = (1.0 - a * a - d * d + det * det) / (2.0 * (b * c).abs());
    near(v("k"), k, 0.0, 1e-9, "K");
    let mu = |a: f64, d: f64| (1.0 - a * a) / ((d - det * a).abs() + (b * c).abs());
    near(v("mu1"), mu(a, d), 0.0, 1e-9, "mu1");
    near(v("mu2"), mu(d, a), 0.0, 1e-9, "mu2");
    assert!(k > 1.0 && mu(a, d) > 1.0, "stable: maximum available gain");
    let mag = (c / b).abs() * (k - (k * k - 1.0).sqrt());
    near(v("gmax"), 10.0 * fs_libm::log10(mag), 0.0, 1e-9, "Gmax");
    // only on request
    let r = run(&text.replace(" stab=1", ""));
    assert!(r.plots[0].column("k(v1)").is_none());
}

#[test]
fn save_picks_columns() {
    let deck = |save: &str| {
        run(&format!(
            "* t\nV1 a 0 AC 1 Rser=50\nR1 a b 30\nR2 b 0 70\n.net V(b) V1 Rout=50\n{save}\n\
             .ac lin 2 1k 2k\n.end\n"
        ))
    };
    let names = |r: &Run| r.plots[0].names.join(" ");
    let r = deck(".save db(S21(v1)) V(b) s21( V1 ) Zin(v1)");
    assert_eq!(names(&r), "frequency V(b) S21(v1) Zin(v1)");
    assert_eq!(names(&deck(".save S11(v1)")), "frequency S11(v1)");
    assert_eq!(names(&deck(".save V(b)")), "frequency V(b)");
    assert!(names(&deck("")).contains(" S11(v1) S21(v1) "));
    let r = deck(".save V(b) S33(v1)");
    assert_eq!(names(&r), "frequency V(b)");
    assert!(r.stderr.contains("S33(v1) not understood"), "{}", r.stderr);
}

/// `.meas` reads the columns; a deck's own function of such a name still works.
#[test]
fn meas_reads_network_parameters() {
    let r = run(
        "* t\nV1 a 0 AC 1 Rser=50\nR1 a b 50\nR2 b 0 50\n.net V(b) V1 Rout=50\n\
         .func k(x) {x*3}\n.func y11(x) {x+1}\n.save S11(v1) S21(v1) Zin(v1)\n\
         .meas ac s FIND mag(S21(v1)) AT 1k\n.meas ac z MAX re(zin(V1))\n\
         .meas ac p PARAM re(S11(v1))*k(2)\n.meas ac q PARAM y11(4)\n.meas ac n FIND Z11(v1) AT 1k\n\
         .ac lin 2 1k 2k\n.end\n",
    );
    // Zin = 50 + 25; S11 = 25/125; S21 = 2 V(b)/E = 2 * 25/125
    let db = |x: f64| 20.0 * fs_libm::log10(x);
    let line = |n: &str| {
        let l = r.log.lines().find(|l| l.starts_with(&format!("{n}: ")));
        l.unwrap_or_else(|| panic!("no {n}\n{}", r.log)).to_string()
    };
    let val = |n: &str| -> f64 {
        let l = line(n);
        let t = l.split_once('=').unwrap().1.trim_start_matches('(');
        let end = t.find(|c: char| !(c.is_ascii_digit() || "+-.e".contains(c)));
        t[..end.unwrap_or(t.len())].parse().unwrap()
    };
    assert!((val("s") - db(0.4)).abs() < 1e-4, "{}", line("s"));
    assert!((val("z") - db(75.0)).abs() < 1e-3, "{}", line("z"));
    assert!((val("p") - db(1.2)).abs() < 1e-3, "{}", line("p"));
    assert!((val("q") - db(5.0)).abs() < 1e-3, "{}", line("q"));
    // not saved: a failed measurement, not a function call
    assert!(r.log.contains("Measurement \"n\" FAIL'ed"), "{}", r.log);
}

// ---- noise ----

/// `NF NFmin Rn` and `Gopt` of the network `src` at every frequency.
fn noise_columns(p: &Plot, src: &str) -> Vec<(f64, f64, f64, C64)> {
    let v = |n: &str| complex(p, &format!("{n}({src})"));
    let (nf, min, rn, g) = (v("nf"), v("nfmin"), v("rn"), v("gopt"));
    (0..nf.len())
        .map(|k| (nf[k].re, min[k].re, rn[k].re, g[k]))
        .collect()
}

/// A run in both modes: check mode compares T0 with T1 (all solves and the source list), and the
/// values are the same bits.
fn run_both(text: &str) -> Run {
    let r = run(text);
    let c = try_run_text("net", text, &["--mode", "check"]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(bits(&r.plots[0], |_| true), bits(&c.plots[0], |_| true));
    r
}

/// A matched 10 dB pad: its noise figure is its loss when it has the 290 K of the definition,
/// and `1 + (L - 1) T/290` at LTspice's default temperature of 27 C.
#[test]
fn matched_pad_noise_figure() {
    // pi pad, 10 dB in 50 ohm
    let k = 10.0f64.sqrt();
    let (shunt, series) = (
        50.0 * (k + 1.0) / (k - 1.0),
        50.0 * (10.0 - 1.0) / (2.0 * k),
    );
    for (temp, t) in [("", 300.15), (".temp 16.85\n", 290.0)] {
        let text = format!(
            "* pad\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a 0 {shunt:?}\nR2 a b {series:?}\n\
             R3 b 0 {shunt:?}\n.net V1 V2 noise=1\n{temp}.ac lin 2 1k 1meg\n.end\n"
        );
        let r = run_both(&text);
        let want = 10.0 * fs_libm::log10(1.0 + 9.0 * t / 290.0);
        for (nf, min, _, g) in noise_columns(&r.plots[0], "v1") {
            assert!((nf - want).abs() < 1e-10, "{nf} {want}");
            // matched on both sides: the reference impedance is the best source
            assert!(
                (min - want).abs() < 1e-10 && g.re.abs() < 1e-7,
                "{min} {g:?}"
            );
        }
        if t == 290.0 {
            assert!((want - 10.0).abs() < 1e-12);
        }
    }
}

/// Passive networks at one temperature: the noise waves are `k T (1 - S S^H)` (Bosma 1967), so
/// the four values follow from the S columns alone. Every kind of port: sources with and without
/// `Rser`, another reference impedance than the element's, a current source, a node pair whose
/// load belongs to the network, a resistor; two networks in one deck; a deck with a
/// frequency-dependent device.
#[test]
fn passive_network_noise_follows_from_s() {
    let body = "R1 a m 30\nC1 m 0 1n\nR2 m x 45\nL2 x b 2u Rser=3\nR3 a b 700\n";
    // a frequency-dependent source that loads nothing: one frequency at a time
    let ddt = format!("{body}B1 y 0 V=ddt(1u*V(m))\nR9 y 0 1k\n");
    let tline = "R1 a m 30\nT1 m 0 x 0 Td=1n Z0=75\nR2 x b 20\nR3 b 0 300\n";
    let ports = [
        (
            "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n",
            ".net V1 V2 noise=1",
            "v1",
        ),
        (
            "V1 a 0 AC 1 Rser=20\nV2 b 0\n",
            ".net V1 V2 noise=1 z0=60",
            "v1",
        ),
        (
            "I1 0 a AC 1\nRL b 0 200\n",
            ".net V(b) I1 Rin=40 Rout=90 noise=1",
            "i1",
        ),
        (
            "V1 a 0 AC 1\nRL b 0 200\n",
            ".net I(RL) V1 Rin=10 noise=1",
            "v1",
        ),
        (
            "V1 a 0 AC 1 Rser=20\nRL b 0 200\n",
            ".net I(RL) V1 Rout=33 noise=1",
            "v1",
        ),
    ];
    let mut decks: Vec<(String, Vec<&str>)> = Vec::new();
    for (p, card, src) in ports {
        for b in [body, &ddt, tline] {
            let t = format!("* t\n{p}{b}{card}\n.temp 60\n.ac dec 2 100k 100meg\n.end\n");
            decks.push((t, vec![src]));
        }
    }
    // two networks that contain each other's port resistors
    decks.push((
        format!(
            "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n{body}V3 m 0 Rser=90\nRL x 0 55\n\
             .net V1 V2 noise=1\n.net I(RL) V3 noise=1\n.temp 60\n.ac dec 2 100k 100meg\n.end\n"
        ),
        vec!["v1", "v3"],
    ));
    for (text, sources) in &decks {
        noise_of_passive(text, sources, 333.15);
    }
}

/// Runs a deck of passive parts at `t` kelvin and compares the noise columns of its networks with
/// those of `k T (1 - S S^H)`.
fn noise_of_passive(text: &str, sources: &[&str], t: f64) {
    let r = run_both(text);
    let p = &r.plots[0];
    for src in sources {
        let s: Vec<Vec<C64>> = (["s11", "s12", "s21", "s22"].iter())
            .map(|n| complex(p, &format!("{n}({src})")))
            .collect();
        let line = (r.log.lines())
            .find(|l| l.starts_with(&format!(".net {src}: ")))
            .unwrap();
        let r1: f64 = line.split([' ', ',']).nth(6).unwrap().parse().unwrap();
        for (k, have) in noise_columns(p, src).into_iter().enumerate() {
            let m: Vec<fs_sparam::C64> = (s.iter())
                .map(|c| fs_sparam::C64::new(c[k].re, c[k].im))
                .collect();
            let c = fs_sparam::noise::passive_waves(2, &m, t);
            let w = fs_sparam::noise::noise(&m, &c, r1);
            let db = fs_sparam::noise::db10;
            let what = format!("{src} {k}\n{text}");
            near(C64::new(have.0, 0.0), db(w.f), 0.0, 1e-8, &what);
            near(C64::new(have.1, 0.0), db(w.fmin), 0.0, 1e-6, &what);
            near(C64::new(have.2, 0.0), w.rn, 0.0, 1e-8, &what);
            near(have.3, w.gopt.re, w.gopt.im, 1e-5, &what);
        }
    }
}

/// A transistor stage: the noise factor from `.noise` with several source impedances (real and
/// complex) is the one the four noise parameters predict. `.noise` gives the output noise with
/// every contribution, so `F = 1 + (total - source - load) / (4 k 290 K Rs gain^2)`.
#[test]
fn noise_parameters_predict_noise_analysis() {
    let stage = "Vdd vdd 0 5\nVg vg 0 1.5\nRg1 g vg 20k\nCc in g 1n\nRgg g gi 60\n\
                 M1 d gi s 0 N1 W=200u L=1u\nRs s 0 120\nCs s 0 2n\nRd vdd d 1k\nRf d g 15k\n\
                 Co d out 10n\n\
                 .model N1 NMOS(VTO=0.8 KP=120u LAMBDA=0.02 RD=5 RS=4 CGSO=2n CGDO=0.5n \
                 KF=1e-25 AF=1 TOX=20n)\n";
    let grid = ".ac list 100k 3meg 50meg";
    let r = run_both(&format!(
        "* t\nV1 in 0 AC 1 Rser=50\nRL out 0 75\n{stage}.net I(RL) V1 noise=1\n{grid}\n.end\n"
    ));
    let par = noise_columns(&r.plots[0], "v1");
    let f = complex(&r.plots[0], "frequency");
    let (k_b, two_pi) = (fs_sparam::noise::BOLTZ, 2.0 * std::f64::consts::PI);
    let mut spread = 0.0;
    for (rs, cs) in [
        (50.0, None),
        (10.0, None),
        (900.0, None),
        (50.0, Some(300e-12)),
        (200.0, Some(40e-12)),
    ] {
        for (k, f) in f.iter().map(|f| f.re).enumerate() {
            let input = match cs {
                None => format!("V1 in 0 Rser={rs}\n"),
                Some(c) => format!("V1 in1 0 Rser={rs}\nCser in1 in {c:e}\n"),
            };
            let n = run(&format!(
                "* t\n{input}RL out 0 75\n{stage}.noise V(out) V1 lin 1 {f:?} {f:?}\n.end\n"
            ));
            let v = |c: &str| common::real(&n.plots[0], c)[0];
            let sq = |x: f64| x * x;
            let own = sq(v("v(onoise)")) - sq(v("v(v1)")) - sq(v("v(rl)"));
            let have = 1.0 + own / (4.0 * k_b * 290.0 * rs * sq(v("gain")));
            // the source reflection coefficient in 50 ohm
            let z = fs_sparam::C64::new(rs, cs.map_or(0.0, |c| -1.0 / (two_pi * f * c)));
            let d = sq(z.re + 50.0) + sq(z.im);
            let gs = fs_sparam::C64::new(
                ((z.re - 50.0) * (z.re + 50.0) + sq(z.im)) / d,
                2.0 * z.im * 50.0 / d,
            );
            let (nf, min, rn, g) = par[k];
            let p = fs_sparam::noise::Noise {
                f: f64::NAN,
                fmin: fs_libm::pow(10.0, min / 10.0),
                gopt: fs_sparam::C64::new(g.re, g.im),
                rn,
            };
            let want = fs_sparam::noise::noise_factor(&p, 50.0, gs);
            // the .raw of .noise holds single precision
            assert!(
                (have - want).abs() < 2e-6 * want,
                "{rs} {cs:?} {f}: {have} {want}"
            );
            if rs == 50.0 && cs.is_none() {
                assert!(
                    (10.0 * fs_libm::log10(have) - nf).abs() < 1e-5,
                    "{have} {nf}"
                );
            }
            spread = fs_spec::fmax(spread, want / p.fmin);
        }
    }
    assert!(spread > 2.0, "the source impedance matters: {spread}");
}

/// No transmission from port 1 to port 2: an infinite noise figure, no noise parameters, a
/// notice; S and the rest of the run are unharmed.
#[test]
fn noise_without_transmission() {
    let r = run_both(
        "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a 0 30\nR2 b 0 70\n.net V1 V2 noise=1\n\
         .ac lin 2 1k 2k\n.end\n",
    );
    for (nf, min, rn, g) in noise_columns(&r.plots[0], "v1") {
        assert!(nf == f64::INFINITY && min.is_nan() && rn.is_nan() && g.re.is_nan());
    }
    near(complex(&r.plots[0], "s11(v1)")[1], -0.25, 0.0, 1e-12, "S11");
    assert!(r.log.contains("does not transmit from port 1"), "{}", r.log);
}

/// The other spellings give the bits of `.net`; noise changes no other column; `.save` picks the
/// noise columns; more or fewer than two ports are refused.
#[test]
fn noise_request_forms() {
    let body = format!("{}.end\n", STAR.replace("R3 m c 20\n", ""));
    let net = |key: &str, more: &str| {
        run(&format!(
            "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n.net V1 V2{key}\n{more}.ac dec 3 1k 100meg\n{body}"
        ))
    };
    let want = net(" noise=1", "");
    let names = net_names(&want.plots[0]);
    assert_eq!(names[20..], ["NF(v1)", "NFmin(v1)", "Rn(v1)", "Gopt(v1)"]);
    let is_noise = |n: &str| {
        ["NF(", "NFmin(", "Rn(", "Gopt("]
            .iter()
            .any(|w| n.starts_with(w))
    };
    assert_eq!(
        bits(&net("", "").plots[0], |_| true),
        bits(&want.plots[0], |n| !is_noise(n))
    );
    let saved = net(" noise=1 stab=1", ".save NFmin(v1) S21(v1)\n");
    assert_eq!(saved.plots[0].names, ["frequency", "S21(v1)", "NFmin(v1)"]);
    assert_eq!(
        bits(&saved.plots[0], |n| is_noise(n)),
        bits(&want.plots[0], |n| n.starts_with("NFmin("))
    );
    for deck in [
        format!(
            "* t\nP1 a 0 port=1\nP2 b 0 port=2 z0=75\n.lin noise=1\n.ac dec 3 1k 100meg\n{body}"
        ),
        format!("* t\nV1 a 0 portnum 1\nV2 b 0 portnum 2 z0 75\n.sp dec 3 1k 100meg 1\n{body}"),
    ] {
        let r = run(&deck);
        assert_eq!(
            bits(&r.plots[0], is_noise),
            bits(&want.plots[0], is_noise),
            "{deck}"
        );
    }
    let e = try_run_text(
        "net",
        &format!("* t\nV1 a 0 portnum 1\n.sp dec 3 1k 100meg 1\n{body}"),
        &[],
    );
    let e = e.err().expect("one port");
    assert!(e.contains("net:two-port"), "{e}");
}

/// A device without a noise model stops the run as in `.noise`, but only when noise is asked for.
#[test]
fn noise_needs_noise_models() {
    let deck = |key: &str| {
        format!(
            "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nR1 a b 50\nW1 b 0 Vc SWI\nVc c 0 0\n\
             Ic 0 c 0.4m\n.model SWI ISWITCH(RON=1k ROFF=100k ION=1m IOFF=0)\n\
             .net V1 V2{key}\n.ac lin 2 1k 2k\n.end\n"
        )
    };
    run(&deck(""));
    let e = (try_run_text("net", &deck(" noise=1"), &[]).err()).expect("declined");
    assert!(e.contains("core:noise:lt:model:ISWITCH"), "{e}");
}

/// `.net` and `.loopgain` in one deck: both sets of columns, with the bits of the deck
/// that has only one of the cards, one frequency at a time (transmission line) and in lanes.
/// Without `Rser` the terminations need matrix cells of their own, which may change the pivot
/// order of the deck's matrix: there the loop gain is compared with a tolerance.
#[test]
fn with_loopgain_same_bits() {
    let deck = |rser: &str, line: bool, cards: &str| {
        let back = match line {
            true => "T1 f 0 g 0 Z0=50 Td=1n\nRf g n 10k",
            false => "Rf f n 10k",
        };
        format!(
            "* t\nV1 a 0 AC 1{rser}\nV2 o 0{rser}\nRin a n 1k\nE1 e 0 0 n 1e4\nR1 e p 1k\n\
             C1 p 0 1n\nE2 q 0 p 0 1\nRo q o 20\nVp o f 0\n{back}\n{cards}\
             .ac dec 7 1k 100meg\n.end\n"
        )
    };
    let lg = ".loopgain Vp\n";
    let meas = ".meas ac s FIND mag(S21(v1)) AT 1meg\n.meas ac t FIND mag(loopgain(vp)) AT 1meg\n";
    let is_lg = |n: &str| n.starts_with("loopgain(");
    for (rser, line) in [(" Rser=50", false), (" Rser=50", true), ("", false)] {
        let net = match rser {
            "" => ".net V1 V2 z0=50\n",
            _ => ".net V1 V2\n",
        };
        for mode in ["run", "check"] {
            let go = |cards: &str| {
                let text = deck(rser, line, cards);
                try_run_text("net", &text, &["--mode", mode])
                    .unwrap_or_else(|e| panic!("{e}\n{text}"))
            };
            let what = format!("{rser} {line} {mode}");
            let both = go(&format!("{net}{lg}{meas}"));
            let (n, l) = (go(net), go(lg));
            let (b, n, l) = (&both.plots[0], &n.plots[0], &l.plots[0]);
            assert_eq!(net_names(b).len(), 20, "{what}");
            assert_eq!(b.names.last().unwrap(), "loopgain(vp)", "{what}");
            // the names of the deck with `.net`, then the loop gain
            assert_eq!(b.names[..b.names.len() - 1], n.names[..], "{what}");
            assert_eq!(bits(b, |c| !is_lg(c)), bits(n, |_| true), "{what}");
            if rser.is_empty() {
                let (x, y) = (complex(b, "loopgain(vp)"), complex(l, "loopgain(vp)"));
                for (x, y) in x.iter().zip(&y) {
                    near(*x, y.re, y.im, 1e-11, &what);
                }
            } else {
                assert_eq!(bits(b, |c| !is_net(c)), bits(l, |_| true), "{what}");
            }
            for t in [".net v1: 2 ports", "Loop gain vp:", "s: ", "t: "] {
                assert!(both.log.contains(t), "{what}: no {t}\n{}", both.log);
            }
            assert!(!both.log.contains("FAIL'ed"), "{what}\n{}", both.log);
        }
    }
}

/// Network parameters with noise and a `.loopgain` probe in one deck: the columns of both, with
/// the bits each has alone (three matrices with their own factorizations in one sweep).
#[test]
fn noise_with_loopgain_same_bits() {
    let deck = |cards: &str| {
        run_both(&format!(
            "* t\nV1 in 0 AC 1 Rser=50\nR1 in x 200\nCx x 0 20p\nVp x y 0\nRy y 0 100k\n\
             G1 out 0 y 0 40m\nR2 out 0 300\nC2 out 0 5p\nRf out x 2k\nV2 out 0 Rser=75\n\
             {cards}.ac dec 3 100k 1g\n.end\n"
        ))
    };
    let (net, lg) = (".net V1 V2 noise=1\n", ".loopgain Vp\n");
    let (both, a, b) = (deck(&format!("{net}{lg}")), deck(net), deck(lg));
    let loopgain = |n: &str| n.starts_with("loopgain(");
    let of = |r: &Run, keep: &dyn Fn(&str) -> bool| bits(&r.plots[0], keep);
    assert_eq!(of(&both, &|n| !loopgain(n)), of(&a, &|_| true));
    assert_eq!(of(&both, &|n| !is_net(n)), of(&b, &|_| true));
    assert!(!of(&both, &loopgain).is_empty());
    assert!(
        noise_columns(&both.plots[0], "v1")
            .iter()
            .all(|v| v.0 > v.1 && v.1 > 0.0)
    );
}

/// Lossy lines have correlated noise of their own, which reaches a network through
/// `Group::ac_noise_freq`: with series, skin and shunt loss, one line and one pair of a coupled
/// line, the other pair ended in resistors, `k T (1 - S S^H)` holds at the deck's temperature.
#[test]
fn lossy_line_noise_follows_from_s() {
    let one = "W1 a 0 b 0 N=1 L=0.5 RLGCMODEL=m\n\
               .model m W MODELTYPE=RLGC N=1 Lo=0.33u Co=133p Ro=5 Go=1m Rs=6e-4\n";
    let two = "W1 a c 0 b d 0 N=2 L=0.4 RLGCMODEL=m\nR1 c 0 35\nR2 d 0 220\n\
               .model m W MODELTYPE=RLGC N=2\n+ Lo=0.33u 0.07u 0.35u Co=130p -20p 140p Ro=5 1 7\n\
               + Go=1m -0.1m 2m Rs=6e-4 1e-4 8e-4\n";
    let ports = "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n.net V1 V2 noise=1\n";
    // through and far-end coupling
    let cross = "V1 a 0 AC 1 Rser=50\nV2 d 0 Rser=75\nR3 b 0 60\n.net V1 V2 noise=1\n";
    for body in [
        format!("{ports}{one}"),
        format!("{ports}{two}"),
        format!("{cross}{}", two.replace("R2 d 0 220\n", "")),
    ] {
        let text = format!("* t\n{body}.temp 60\n.ac dec 3 10k 5g\n.end\n");
        noise_of_passive(&text, &["v1"], 333.15);
    }
}

/// A distortionless line (`R/L = G/C`) of 50 ohm: at 290 K its noise figure is its loss,
/// `2 sqrt(R G) l` neper. It is the only noise source of the deck.
#[test]
fn matched_lossy_line_noise_figure() {
    let r = run_both(
        "* t\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\nW1 a 0 b 0 N=1 L=5 RLGCMODEL=m\n\
         .model m W MODELTYPE=RLGC N=1 Lo=0.25u Co=100p Ro=5 Go=2m\n\
         .net V1 V2 noise=1\n.temp 16.85\n.ac dec 1 1k 1g\n.end\n",
    );
    let want = 10.0 * fs_libm::log10(fs_libm::exp(2.0 * 5.0 * (5.0f64 * 2e-3).sqrt()));
    for (nf, min, _, _) in noise_columns(&r.plots[0], "v1") {
        assert!(
            (nf - want).abs() < 1e-9 && (min - want).abs() < 1e-9,
            "{nf} {min} {want}"
        );
    }
}
