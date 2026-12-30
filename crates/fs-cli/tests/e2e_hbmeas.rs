//! `.meas hb` functions (docs/USER-GUIDE.md 4.8): THD, GAIN, DBM, IP3, IP2, P1DB against closed
//! forms, and what they say when the run does not support the number.

mod common;
use fs_libm::{cos, exp, hypot, log10, pow, sin, sqrt, tanh};
use fs_spec::OutputTimeout as _;
use std::f64::consts::{PI, TAU};
use std::process::Command;

struct Out {
    code: Option<i32>,
    log: String,
    stderr: String,
}

fn run(name: &str, text: &str, args: &[&str]) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .args(["--meas-f64", "--option", "measdgt=12", "-b"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: o.status.code(),
        log: fs_out::log::decode_log(&log),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
    }
}

impl Out {
    /// The values of a measurement, one per step.
    fn all(&self, name: &str) -> Vec<f64> {
        let mut lines = self.log.lines();
        if (lines.by_ref()).any(|l| l == format!("Measurement: {name}")) {
            return (lines.skip(1))
                .map_while(|l| l.split('\t').nth(1)?.trim().parse().ok())
                .collect();
        }
        let head = format!("{name}: ");
        let l = (self.log.lines())
            .rfind(|l| l.starts_with(&head) && l.contains('='))
            .unwrap_or_else(|| panic!("no {name}: {}{}", self.log, self.stderr));
        let v = l.rsplit('=').next().unwrap().split_whitespace().next();
        vec![v.unwrap().parse().unwrap()]
    }

    fn one(&self, name: &str) -> f64 {
        self.all(name)[0]
    }

    fn says(&self, text: &str) {
        assert!(self.log.contains(text), "{text}: {}", self.log);
    }
}

fn dbm(w: f64) -> f64 {
    10.0 * log10(w / 1e-3)
}

fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} {b}");
}

/// `a1 v + a2 v^2 + a3 v^3` with two tones: every line has a formula.
#[test]
fn intercepts_of_a_polynomial() {
    let (a1, a2, a3) = (10.0, 0.5, -0.4);
    let deck = |tones: &str, more: &str| {
        format!(
            "* t\nV1 in 0 {tones}\nB1 out 0 V=10*V(in)+0.5*V(in)**2-0.4*V(in)**3\n\
             R1 out 0 1k\nR2 in 0 1k\n.hb 100Meg 101Meg order=5 maxorder=7\n\
             .meas hb i3 IP3 V(out) AT=100Meg,101Meg Z=50\n\
             .meas hb i3i IP3 V(out) AT=100Meg,101Meg Z=50 IN=V(in)\n\
             .meas hb i3o IP3 V(out) AT=100Meg,101Meg Z=50 IN=V(in) REF=OUT\n\
             .meas hb i2 IP2 V(out) AT=100Meg,101Meg Z=50\n\
             .meas hb i2i IP2 V(out) AT=100Meg,101Meg Z=50 IN=V(in)\n{more}.end\n"
        )
    };
    // equal tones, two levels
    let o = run(
        "ip",
        &deck(
            "TONE(100Meg v={a}) TONE(101Meg v={a})",
            ".step param a list 0.01 0.02\n",
        ),
        &[],
    );
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert!(!o.stderr.contains("WARNING"), "{}", o.stderr);
    for (k, a) in [0.01, 0.02].into_iter().enumerate() {
        let p = |v: f64| dbm(v * v / 100.0);
        let fund = p(a1 * a + 2.25 * a3 * a * a * a);
        let (im3, im2) = (p(0.75 * a3 * a * a * a), p(a2 * a * a));
        let gain = fund - p(a);
        let (want3, want2) = (fund + (fund - im3) / 2.0, 2.0 * fund - im2);
        near(o.all("i3")[k], want3, 1e-6);
        near(o.all("i3o")[k], want3, 1e-6);
        near(o.all("i3i")[k], want3 - gain, 1e-6);
        near(o.all("i2")[k], want2, 1e-6);
        near(o.all("i2i")[k], want2 - gain, 1e-6);
        // the textbook's extrapolation: A^2 = 4/3 |a1/a3|, and a1/a2
        near(o.all("i3i")[k], p(sqrt(4.0 / 3.0 * 25.0)), 2e-3);
        near(o.all("i2i")[k], p(20.0), 2e-3);
    }
    o.says("i3: 2f1-f2 at 9.9e+07 Hz: ");
    o.says("; 2f2-f1 at 1.02e+08 Hz: ");
    o.says("slope 3.00; IP3 at the output");
    o.says("i2i: f2-f1 at 1e+06 Hz: ");
    o.says("slope 2.00; IP2 at the input");

    // tones 12 dB apart: the same intercept from both products
    let o = run(
        "ipu",
        &deck("TONE(100Meg v=0.02) TONE(101Meg v=5m)", ""),
        &[],
    );
    near(o.one("i3i"), 10.0 * log10(100.0 / 3.0 / 100.0 / 1e-3), 2e-3);
    o.says("WARNING: .meas hb i3: slope not checked: there is only one level");

    // far too high: the product does not grow with the third power any more
    let o = run(
        "iph",
        &deck(
            "TONE(100Meg v={a}) TONE(101Meg v={a})",
            ".step param a list 0.01 0.02 3 4\n",
        )
        .replace("-0.4*V(in)**3", "-0.4*V(in)**3+0.1*V(in)**5"),
        &[],
    );
    o.says("WARNING: .meas hb i3: the product grows ");
    o.says(" dB per dB instead of 3 at a=3, a=4: this is not the IP3 there");
    assert!(
        o.stderr.contains("instead of 3 at a=3, a=4"),
        "{}",
        o.stderr
    );
}

/// `tanh`: gain and compression by quadrature of the describing function.
#[test]
fn compression_of_tanh() {
    let first = |a: f64| {
        let n = 2000;
        let f = |k: i32| {
            let t = TAU * f64::from(k) / f64::from(n);
            tanh(a * cos(t)) * cos(t)
        };
        2.0 * (0..n).map(f).sum::<f64>() / f64::from(n)
    };
    let loss = |a: f64| -20.0 * log10(first(a) / a);
    // 1 dB below the gain at the lowest level (-20 dBm), the input times `s`
    let point = |s: f64| {
        let (mut lo, mut hi) = (0.1, 3.0);
        for _ in 0..60 {
            let m = 0.5 * (lo + hi);
            if loss(s * m) - loss(s * sqrt(1e-3)) < 1.0 {
                lo = m;
            } else {
                hi = m;
            }
        }
        dbm(lo * lo / 100.0)
    };
    let want = point(1.0);
    let deck = |step: &str, r: &str| {
        format!(
            "* t\nV1 in 0 TONE(1Meg dbm={{p}} z=50)\nB1 out 0 V=tanh(V(in))\nR1 out 0 {r}\n\
             R2 in 0 50\n.step param p {step}\n.hb 1Meg order=31\n\
             .meas hb g GAIN V(out) AT=1Meg IN=V(in)\n\
             .meas hb p1 P1DB V(out) AT=1Meg Z=50 IN=V(in)\n\
             .meas hb o1 P1DB V(out) AT=1Meg Z=50 IN=P(R2) REF=OUT\n.end\n"
        )
    };
    let text = deck("-20 20 1", "50");
    let o = run("p1", &text, &["--jobs", "1"]);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert!(!o.stderr.contains("WARNING"), "{}", o.stderr);
    let (p1, o1) = (o.all("p1"), o.all("o1"));
    assert_eq!(p1.len(), 41);
    assert!(p1.iter().all(|x| x == &p1[0]));
    near(p1[0], want, 2e-3);
    near(o1[0], want - 1.0 - loss(sqrt(1e-3)), 2e-3);
    for (k, g) in o.all("g").iter().enumerate() {
        let a = sqrt(0.1 * pow(10.0, (k as f64 - 20.0) / 10.0));
        near(*g, -loss(a), 1e-6);
    }
    o.says("p1: 1 dB compression at ");
    // the same lines whatever the number of threads
    let cut = |s: &str| {
        let i = s.find(".step p=").unwrap();
        s[i..s.find("Total elapsed").unwrap()].to_string()
    };
    let two = run("p1", &text, &["--jobs", "3"]);
    assert_eq!(cut(&o.log), cut(&two.log));

    let o = run("p1w", &deck("list -20 -10 0 10 20", "50"), &[]);
    o.says("WARNING: .meas hb p1: the levels around the point are 10.00 dB apart");
    let o = run("p1n", &deck("-20 -3 1", "50"), &[]);
    o.says("1 dB of compression is not reached: the gain falls by at most ");
    let o = run("p1h", &deck("0 20 1", "50"), &[]);
    o.says("so the lowest (p=0) is no small signal");

    // the gain rises first: said, and the 1 dB counts from the lowest level
    let o = run(
        "p1x",
        &deck("-20 16 1", "50").replace("V=tanh(V(in))", "V=V(in)+0.2*V(in)**3-0.1*V(in)**5"),
        &[],
    );
    o.says("NOTICE: .meas hb p1: the gain first rises by ");
    // a^2 = 2 * 50 ohm * power: gain 1 + 0.15 a^2 - 0.0625 a^4
    let a2 = 0.1 * pow(10.0, o.one("p1") / 10.0);
    near(20.0 * log10(1.0 + 0.15 * a2 - 0.0625 * a2 * a2), -1.0, 0.2);
    // one level below the compression, the next far in it: no more than a straight line
    o.says("WARNING: .meas hb p1: the levels around the point are 1.00 dB apart");

    // a second parameter: the level is named, one value per group
    let two = |sweep: &str| {
        deck("-20 20 1", "{r}")
            .replace(".hb", ".step param r list 50 100\n.hb")
            .replace("V=tanh(V(in))", "V=tanh(V(in)*r/50)")
            .replace(
                "IN=V(in)\n.meas hb o1",
                &format!("IN=V(in) {sweep}\n.meas hb o1"),
            )
    };
    let o = run("p1t", &two("SWEEP=p"), &[]);
    let v = o.all("p1");
    assert_eq!(v.len(), 82);
    near(v[0], want, 2e-3);
    near(v[81], point(2.0), 2e-3);
    o.says("P1DB needs a sweep of the level: several .step parameters");
    // one group compresses, the other does not
    let o = run("p1g", &two("SWEEP=p").replace("-20 20 1", "-20 5 1"), &[]);
    let v = o.all("p1");
    near(v[51], point(2.0), 2e-3);
    assert!(v.len() == 52 && v[0].is_nan(), "{v:?}");
    o.says("WARNING: .meas hb p1: no value at r=50 p=-20, r=50 p=-19, ");
}

/// Current of a diode on a voltage source: `2 Is I_k(A / Vt)`.
#[test]
fn distortion_of_a_diode() {
    let bessel = |n: i32, x: f64| {
        let m = 400;
        let f = |k: i32| {
            let t = PI * (f64::from(k) + 0.5) / f64::from(m);
            exp(x * cos(t)) * cos(f64::from(n) * t)
        };
        (0..m).map(f).sum::<f64>() / f64::from(m)
    };
    let o = run(
        "thd",
        "* t\nV1 a 0 TONE(1Meg v=0.05)\nD1 a b DX\nV2 b 0 0\n.model DX D(IS=1u N=1)\n\
         .options gmin=1e-18\n.hb 1Meg order=20\n.meas hb d THD I(D1) AT=1Meg\n\
         .meas hb e THD(I(D1)) AT=1Meg\n.meas hb pc PARAM 100*d\n\
         .meas hb i DBM I(D1) AT=1Meg Z=75\n.meas hb dc DBM I(D1) AT=0 Z=75\n.end\n",
        &[],
    );
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    let x = 0.05 / (1.380649e-23 * 300.15 / 1.602176634e-19);
    let sum = (2..=20).fold(0.0, |s, k| hypot(s, bessel(k, x)));
    let want = sum / bessel(1, x);
    near(o.one("d"), want, 1e-4 * want);
    near(o.one("e"), want, 1e-4 * want);
    near(o.one("pc"), 100.0 * o.one("d"), 1e-9);
    let i = 2e-6 * bessel(1, x);
    near(o.one("i"), dbm(i * i * 75.0 / 2.0), 1e-3);
    let i = 1e-6 * (bessel(0, x) - 1.0);
    near(o.one("dc"), dbm(i * i * 75.0), 1e-3);
    o.says("d: THD with the harmonics 2 to 20 (highest line 2e+07 Hz)");

    // the run's own warning goes with the value
    let o = run(
        "thdw",
        "* t\nV1 a 0 TONE(1Meg v=2)\nR1 a b 50\nD1 b 0 DX\n.model DX D(IS=1p N=1)\n\
         .hb 1Meg order=3\n.meas hb d THD V(b) AT=1Meg\n.end\n",
        &[],
    );
    o.says("WARNING: .hb: too few harmonics");
    o.says("WARNING: .meas hb d: the run itself has a WARNING about its solution: the value is an");
}

/// A multiplier: conversion gain between two lines, and an intercept behind it.
#[test]
fn conversion() {
    let o = run(
        "conv",
        "* t\nVLO lo 0 TONE(100Meg v=1)\nVRF rf 0 TONE(111Meg v=1m) Rser=50\nR1 rf 0 50\n\
         B1 if 0 V=2*V(lo)*(V(rf)-0.3*V(rf)**3)\nRL if 0 200\n.hb 100Meg 111Meg order=3\n\
         .meas hb g GAIN V(if) FROM=111Meg TO=11Meg IN=V(rf)\n\
         .meas hb gp GAIN V(if) FROM=111Meg TO=11Meg IN=V(rf) Z=200 ZIN=50\n\
         .meas hb gq GAIN P(RL) FROM=111Meg TO=11Meg IN=P(R1)\n\
         .meas hb gf GAIN (2*V(if)-V(if)/2)/1.5 FROM=111Meg TO=11Meg IN=-V(0,rf)\n\
         .meas hb gs GAIN P(RL) FROM=111Meg TO=11Meg IN=-P(VRF)\n.end\n",
        &[],
    );
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    near(o.one("g"), 0.0, 1e-4);
    near(o.one("gp"), 10.0 * log10(0.25), 1e-4);
    near(o.one("gq"), o.one("gp"), 1e-9);
    near(o.one("gf"), o.one("g"), 1e-9);
    // the power of a source with Rser= is the one at its terminals
    near(o.one("gs"), o.one("gp"), 1e-9);
}

#[test]
fn refused_or_warned_by_name() {
    let deck = |card: &str| {
        format!(
            "* t\nV1 in 0 TONE(100Meg v=0.1) TONE(200Meg v=0.1) TONE(250Meg v=0.1)\nR1 in out 50\n\
             B2 out 0 I=V(out)/50+V(out)**3/100\n.hb 50Meg order=4\n.meas hb x {card}\n.end\n"
        )
    };
    for (card, why) in [
        ("THD V(out)", "THD needs the frequency of one line: AT="),
        ("THD V(out) AT=200Meg", "has no harmonic of 2e8 Hz"),
        (
            "THD V(out) AT=75Meg",
            "no line of the .hb result at 7.5e7 Hz",
        ),
        ("THD P(R1) AT=50Meg", "not a power"),
        ("THD mag(V(out)) AT=50Meg", "without mag()"),
        ("THD V(out) AT=50Meg Z=50", "THD does not take Z="),
        ("DBM V(out) AT=100Meg", "needs its resistance: Z=50"),
        ("DBM V(out) AT=100Meg Z=0", "must be above 0"),
        ("DBM P(V1) AT=100Meg", "the element delivers this power"),
        ("DBM V(out)+I(R1) AT=100Meg Z=50", "mixes voltages"),
        (
            "DBM V(out)*I(R1) AT=100Meg Z=50",
            "a product or quotient of two",
        ),
        (
            "DBM V(out)*V(in) AT=100Meg Z=50",
            "a product or quotient of two",
        ),
        (
            "DBM V(out)/V(in) AT=100Meg Z=50",
            "a product or quotient of two",
        ),
        ("THD 1/V(out) AT=50Meg", "a product or quotient of two"),
        ("DBM P(R1)/P(B2) AT=100Meg", "a product or quotient of two"),
        ("THD V(out)**2 AT=50Meg", "a function or a comparison"),
        ("THD V(out)+1 AT=50Meg", "added to every line"),
        (
            "GAIN V(out) AT=100Meg IN=V(in)*V(out)",
            "a product or quotient of two",
        ),
        ("GAIN V(out) AT=100Meg", "GAIN needs the input"),
        ("GAIN V(out) AT=100Meg IN=I(R1)", "needs its resistance"),
        ("IP3 V(out) AT=100Meg Z=50", "AT=f1,f2"),
        (
            "IP3 V(out) AT=100Meg,200Meg Z=50",
            "2f1-f2 at 0e0 Hz falls on 0 Hz",
        ),
        (
            "IP3 V(out) AT=150Meg,200Meg Z=50",
            "no line 2f2-f1 at 2.5e8 Hz",
        ),
        (
            "IP3 V(out) AT=100Meg,200Meg Z=50 REF=IN",
            "REF=OUT, or REF=IN with IN=",
        ),
        (
            "P1DB V(out) AT=100Meg Z=50 IN=V(in)",
            "the deck has no .step of the level",
        ),
        ("P1DB V(out) AT=100Meg", "P1DB needs the input"),
        ("MAX V(out)", "THD, GAIN, DBM, IP3, IP2, P1DB"),
    ] {
        // only the lines of the set: 0 to 200 MHz
        let o = run("hbno", &deck(card).replace(" TONE(250Meg v=0.1)", ""), &[]);
        let all = o.log + &o.stderr;
        assert!(all.contains(why), "{card}: {why}: {all}");
        assert!(!all.lines().any(|l| l.starts_with("x: ")), "{card}: {all}");
    }
    // a step without a solution is named
    let o = run(
        "hbnan",
        "* t\nV1 in 0 TONE(1Meg v={a})\nB1 0 out I=V(out)*V(out)-V(out)+V(in)\n\
         .step param a list 0.1 0.2 0.4\n.hb 1Meg order=31\n\
         .meas hb d DBM V(out) AT=1Meg Z=50\n.meas hb p P1DB V(out) AT=1Meg Z=50 IN=V(in)\n.end\n"
            .replace("B1 0 out", "B1 out 0")
            .as_str(),
        &[],
    );
    o.says("WARNING: .meas hb d: no value at a=0.4: the run has no solution there");
    o.says("WARNING: .meas hb p: no value at a=0.4");
    // P1DB comes after the sweep: another card cannot read it
    let o = run(
        "hbdep",
        "* t\nV1 in 0 TONE(1Meg v={a})\nB1 out 0 V=tanh(V(in))\n.step param a list 0.1 2\n\
         .hb 1Meg order=31\n.meas hb p P1DB V(out) AT=1Meg Z=50 IN=V(in)\n\
         .meas hb q PARAM p-1\n.end\n",
        &[],
    );
    let all = o.log + &o.stderr;
    assert!(all.contains("no other .meas can read it"), "{all}");
}

/// The examples of the user guide and the numbers it quotes.
#[test]
fn examples_of_the_guide() {
    let read =
        |n: &str| std::fs::read_to_string(common::root().join("docs/examples/hb").join(n)).unwrap();
    let o = run("exip3", &read("amp_ip3.cir"), &[]);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert!(!o.stderr.contains("WARNING"), "{}", o.stderr);
    near(o.all("oip3")[0], 16.04, 0.01);
    near(o.all("iip3")[0], 0.32, 0.01);
    near(o.all("oip2")[0], 26.28, 0.01);
    let o = run("exp1", &read("amp_p1db.cir"), &[]);
    assert_eq!(o.code, Some(0), "{}", o.stderr);
    assert!(!o.stderr.contains("WARNING"), "{}", o.stderr);
    o.says(
        "p1: 1 dB compression at -13.4235 dBm input, 1.29876 dBm output, between pin=-3 and pin=-2",
    );
}

/// A line beside the asked frequency is not that line: 2,000,000.5 Hz is no harmonic of 1 MHz
/// Ten digits of a frequency are enough to name it.
#[test]
fn a_line_beside_a_harmonic() {
    let o = run(
        "beside",
        "* t\nV1 a 0 TONE(1Meg v=1) TONE(2000000.5 v=1)\nR1 a 0 1k\n.hb 1Meg 2000000.5 order=3,1 maxorder=3\n\
         .meas hb missing FIND mag(V(a)) AT=2.5Meg\n.meas hb near FIND mag(V(a)) AT=2000000.1\n\
         .meas hb there FIND mag(V(a)) AT=2000000.5\n.meas hb dist THD V(a) AT=1Meg\n.end\n",
        &[],
    );
    o.says("no line of the .hb result at 2.5e6 Hz, the nearest is at 2.0000005e6 Hz");
    o.says("no line of the .hb result at 2.0000001e6 Hz, the nearest is at 2e6 Hz");
    near(o.one("there"), 1.0, 1e-9);
    near(o.one("dist"), 0.0, 1e-9);
    let o = run(
        "digits",
        "* t\n.param f=1/0.7u\nV1 a 0 SINE(0 1 {f})\nR1 a 0 1k\n.hb {f} order=3\n\
         .meas hb a FIND mag(V(a)) AT=1428571.4286\n.meas hb b FIND mag(V(a)) AT={3*f}\n.end\n",
        &[],
    );
    near(o.one("a"), 1.0, 1e-9);
    near(o.one("b"), 0.0, 1e-9);
}

/// The highest line 1e8 times above the fundamental: the lines are counted, not the harmonic
/// numbers.
#[test]
fn thd_far_below_the_highest_line() {
    let o = run(
        "far",
        "* t\nV1 a 0 SINE(0 1 100)\nV2 b a SINE(0 0.5 10G)\nR1 b 0 1k\n.options fs_hbstable=0\n\
         .hb 100 10G order=2,1 maxorder=2\n.meas hb dist THD V(b) AT=100\n.end\n",
        &[],
    );
    near(o.one("dist"), 0.5, 1e-9);
}

/// The same at the ends of the range: 1 uHz and 10 GHz, and no harmonic at all.
#[test]
fn thd_without_a_harmonic() {
    let o = run(
        "none",
        "* t\nV1 a 0 SINE(0 1 1u)\nR1 a 0 1k\n.options fs_hbstable=0\n\
         .hb 1u 10G order=1,1 maxorder=1\n.meas hb dist THD V(a) AT=1u\n\
         .meas hb top FIND mag(V(a)) AT=1u\n.end\n",
        &[],
    );
    near(o.one("top"), 1.0, 1e-9);
    assert!(!o.log.contains("dist: THD"), "{}", o.log);
}

/// Two tones 0.5 Hz apart at 1 GHz, 1000 V each: after 1 us they differ by 1000 sin(pi 1e-6)
#[test]
fn a_slow_beat_in_the_waveform() {
    let o = run(
        "beat",
        "* t\nV1 out m SINE(0 1000 1G)\nV2 0 m SINE(0 1000 1000000000.5)\nR1 out 0 1k\n\
         .hb 1G 1000000000.5 order=1,1 maxorder=1 wave=1u\n\
         .meas tran end FIND V(out) AT=1u\n.end\n",
        &[],
    );
    near(o.one("end"), -1000.0 * sin(PI * 1e-6), 2e-7);
}
