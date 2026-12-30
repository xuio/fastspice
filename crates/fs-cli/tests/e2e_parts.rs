//! `.print parts`: mean, RMS and peak value of power, voltage and current of every part, from
//! `.hb` and from `.tran ... steady`, against closed forms, against each other and against `.meas`.

mod common;

use fs_spec::OutputTimeout as _;
use std::process::Command;

struct Out {
    log: String,
    stderr: String,
    columns: Vec<String>,
}

fn run(name: &str, text: &str) -> Out {
    let dir = std::env::temp_dir().join(format!("fs-e2e-parts-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("t.net");
    std::fs::write(&deck, text).unwrap();
    // a 6 dB attenuator for the `.snp` card
    let att = [0, 1000, 2000, 3000, 4000].map(|f| format!("{f} 0 0 0.5 0 0.5 0 0 0\n"));
    let att = format!("# MHZ S RI R 50\n{}", att.concat());
    std::fs::write(dir.join("att.s2p"), att).unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["--meas-f64", "--option", "measdgt=12", "-b"])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw")).unwrap_or_default();
    let out = Out {
        log: fs_out::log::decode_log(&log),
        stderr: String::from_utf8_lossy(&o.stderr).into_owned(),
        columns: (fs_out::raw::read_raw(&raw).ok())
            .and_then(|r| Some(r.plots.first()?.names.clone()))
            .unwrap_or_default(),
    };
    assert!(o.status.success(), "{}{}", out.log, out.stderr);
    std::fs::remove_dir_all(&dir).ok();
    out
}

impl Out {
    /// P, V, I of a part, each mean, RMS, peak; NaN for a dash.
    fn part(&self, name: &str) -> [f64; 9] {
        let l = (self.log.lines())
            .find(|l| l.split(' ').next() == Some(name) && l.split_whitespace().count() == 10)
            .unwrap_or_else(|| panic!("no row {name}: {}{}", self.log, self.stderr));
        let mut v = l
            .split_whitespace()
            .skip(1)
            .map(|x| x.trim_end_matches('~').parse().unwrap_or(f64::NAN));
        std::array::from_fn(|_| v.next().unwrap())
    }
    fn sum(&self) -> f64 {
        let l = self
            .log
            .lines()
            .find(|l| l.starts_with("sum of the mean powers"))
            .unwrap();
        l.split_whitespace().last().unwrap().parse().unwrap()
    }
    fn meas(&self, name: &str) -> f64 {
        let l = self
            .log
            .lines()
            .find(|l| l.starts_with(&format!("{name}:")))
            .unwrap();
        let v = l
            .split('=')
            .nth(1)
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap();
        v.parse().unwrap_or_else(|_| panic!("{l}"))
    }
    /// `sum of <item> over all lines` of `.print hb`.
    fn lines(&self, item: &str) -> f64 {
        let l = self
            .log
            .split(&format!("sum of {item} over all lines: "))
            .nth(1);
        let l = l.unwrap_or_else(|| panic!("no sum of {item}: {}{}", self.log, self.stderr));
        l.split_whitespace().next().unwrap().parse().unwrap()
    }
    fn says(&self, text: &str) {
        assert!(
            format!("{}{}", self.log, self.stderr).contains(text),
            "{text}: {}{}",
            self.log,
            self.stderr
        );
    }
}

fn near(what: &str, got: f64, want: f64, tol: f64) {
    assert!(
        (got - want).abs() <= tol * want.abs(),
        "{what}: {got:e} instead of {want:e}"
    );
}

/// 1 V DC + 2 V at 1 MHz into R and C in series, and the same with `.tran ... steady`.
#[test]
fn a_resistor_and_a_capacitor() {
    let text = "* t\nV1 a 0 SINE(1 2 1Meg)\nR1 a b 100\nC1 b 0 1n\nR2 b 0 300\n.print parts\n";
    let w = std::f64::consts::TAU * 1e6;
    // node b: Thevenin 0.75 V + 1.5 V behind 75 ohm
    let x = w * 1e-9 * 75.0;
    let (dc, k) = (0.75, 1.5 / (1.0 + x * x));
    let (re, im) = (k, -k * x);
    let amp = fs_libm::hypot(re, im);
    let i1 = fs_libm::hypot((2.0 - re) / 100.0, im / 100.0);
    let want = |o: &Out, tol: f64| {
        let r = o.part("R2");
        let square = |a: f64, b: f64| a * a + b * b / 2.0;
        near("P mean", r[0], square(dc, amp) / 300.0, tol);
        // (dc + a cos)^4: dc^4 + 3 dc^2 a^2 + 3/8 a^4
        let (dc4, amp4) = (fs_libm::powi(dc, 4), fs_libm::powi(amp, 4));
        let four = dc4 + 3.0 * dc * dc * amp * amp + 0.375 * amp4;
        near("P rms", r[1], four.sqrt() / 300.0, tol);
        near("P peak", r[2], (dc + amp) * (dc + amp) / 300.0, tol);
        near("V mean", r[3], dc, tol);
        near("V rms", r[4], square(dc, amp).sqrt(), tol);
        near("V peak", r[5], dc + amp, tol);
        near("I peak", r[8], (dc + amp) / 300.0, tol);
        let v = o.part("V1");
        near(
            "V1 delivers",
            v[0],
            -(0.25 / 100.0 + 2.0 * (2.0 - re) / 100.0 / 2.0),
            tol,
        );
        near("V1 current", v[8], -(0.0025 + i1), tol);
        assert!(
            o.part("C1")[0].abs() < 1e-3 * r[0] && o.sum().abs() < 1e-3 * r[0],
            "{}",
            o.log
        );
    };
    let hb = run("rc_hb", &format!("{text}.hb 1Meg order=3\n.end\n"));
    want(&hb, 6e-6);
    assert!(
        !hb.log.contains("WARNING") && !hb.log.contains('~'),
        "{}",
        hb.log
    );
    let tr = run(
        "rc_tr",
        &format!("{text}.options reltol=1e-5\n.tran 0 200u 0 1n steady\n.end\n"),
    );
    want(&tr, 1e-3);
    tr.says("Parts over the settled periods");
}

/// A rectifier and an amplifier inside a subcircuit: `.hb` and `.tran ... steady` agree, all power
/// adds up to nothing, and `.meas` finds the same numbers in the same rows.
#[test]
fn hb_and_steady_agree() {
    let text = "* t\nVCC vcc 0 5\nV1 in 0 SINE(0 0.3 1Meg) Rser=50\nX1 in out vcc amp\nRL out 0 1k\n\
        .subckt amp i o v\nC1 i b 10n\nRB1 v b 15k\nRB2 b 0 4.7k\nQ1 c b e NX\nRE e 0 47\nRC v c 220\n\
        D1 c o DX\nCO o 0 1n\n.ends\n\
        .model NX NPN(IS=1e-15 BF=120 VAF=60 CJE=1p CJC=0.4p TF=20p)\n.model DX D(IS=1e-12 N=1 RS=2 CJO=1p)\n\
        .save V(out)\n.print parts\n";
    let hb = run("amp_hb", &format!("{text}.hb 1Meg order=40\n.end\n"));
    let tr = run(
        "amp_tr",
        &format!(
            "{text}.options reltol=1e-5 sstol=1e-5\n.tran 0 2m 0 2n steady\n\
             .meas tran p AVG (V(1:c)-V(1:e))*Ic(1:Q1)+(V(1:b)-V(1:e))*Ib(1:Q1)\n\
             .meas tran pr RMS V(out)*I(RL)\n.meas tran i RMS Ic(1:Q1)\n.meas tran v AVG V(1:c,1:e)\n\
             .meas tran top MAX Ic(1:Q1)\n.end\n"
        ),
    );
    for o in [&hb, &tr] {
        assert!(o.sum().abs() < 2e-4 * o.part("VCC")[0].abs(), "{}", o.log);
    }
    for (name, tol) in [
        ("X1.Q1", 1e-3),
        ("X1.RC", 1e-3),
        ("RL", 1e-3),
        ("X1.D1", 3e-3),
        ("VCC", 1e-3),
        ("V1", 1e-3),
    ] {
        let (a, b) = (hb.part(name), tr.part(name));
        for k in [0, 1, 2, 4, 5, 7, 8] {
            near(&format!("{name} {k}"), a[k], b[k], tol);
        }
    }
    let q = tr.part("X1.Q1");
    for (what, got, want) in [
        ("p", q[0], tr.meas("p")),
        ("i", q[7], tr.meas("i")),
        ("v", q[3], tr.meas("v")),
        ("top", q[8], tr.meas("top")),
    ] {
        near(what, got, want, 6e-6);
    }
    near("pr", tr.part("RL")[1], tr.meas("pr"), 6e-6);
    // what the table reads is in the .raw, also with a .save card
    assert!(
        hb.columns
            .iter()
            .any(|c| c.eq_ignore_ascii_case("Ic(1:Q1)")),
        "{:?}",
        hb.columns
    );
}

/// Names and wildcards; two tones with and without a common period; what has no row is named.
#[test]
fn names_tones_and_gaps() {
    let deck = |f2: &str, card: &str, more: &str| {
        format!(
            "* t\nV1 a 0 TONE(1Meg v=1 ph=90)\nV2 b 0 TONE({f2} v=2 ph=90)\nR1 a c 50\nR2 b c 50\nR3 c 0 50\n{card}\n{more}\
             .hb 1Meg {f2} order=3\n.end\n"
        )
    };
    let o = run("names", &deck("1.5Meg", ".print parts r? V1", ""));
    assert!(
        o.log.contains("\nV1 ") && !o.log.contains("\nV2 "),
        "{}",
        o.log
    );
    // v(c) = (cos + 2 cos) / 3, both at their top at t = 0
    let r = o.part("R3");
    near("P mean", r[0], (1.0 + 4.0) / 18.0 / 50.0, 6e-6);
    near("V peak", r[5], 1.0, 6e-6);
    let o = run("free", &deck("1.41421356237Meg", ".print parts", ""));
    let r = o.part("R3");
    near("P mean", r[0], (1.0 + 4.0) / 18.0 / 50.0, 6e-6);
    near("V rms", r[4], (5.0f64 / 18.0).sqrt(), 6e-6);
    assert!(r[1].is_nan() && r[5].is_nan());
    o.says("no peaks and no RMS power: the tones have no common period");
    let o = run(
        "line",
        &deck(
            "1.5Meg",
            ".print parts, Q*",
            "T1 c 0 d 0 Td=10n Z0=50\nR4 d 0 50\n",
        )
        .replace("parts, Q*", "parts * Q*"),
    );
    o.says("no row, not all currents are known: T1");
    o.says("WARNING: .print parts: there is no part Q*");
    // a table per .step point, the mark of a peak that hangs on the last lines
    let text = "* t\n.param r=1\nV1 a 0 SINE(0 1 1Meg)\nB1 b 0 V=tanh(1000*V(a))\nR1 b 0 {r}\n\
                .step param r list 1 2\n.print parts R1\n.hb 1Meg order=15\n.end\n";
    let o = run("step", text);
    assert_eq!(o.log.matches("\nR1 ").count(), 2, "{}", o.log);
    assert!(o.log.contains('~'), "{}", o.log);
}

/// No settled period, or no waveform at all, is said.
#[test]
fn what_it_does_not_mean() {
    let text = "* t\nV1 a 0 SINE(0 1 1Meg)\nR1 a b 50\nC1 b 0 1n\n.print parts\n";
    run("plain", &format!("{text}.tran 3.3u\n.end\n")).says("which is no settled period");
    run("ac", &format!("{text}.ac dec 5 1k 1Meg\n.end\n")).says("needs a .hb or .tran run");
    let net = "* t\nV1 a 0 TONE(1Meg v=1) Rser=50\nR1 a 0 50\n.print parts\n.hb 1Meg order=3\n.net V1 hb\n.end\n";
    run("net", net).says("no part of the card has its voltages and currents");
}

/// Parasitics of the element's own line belong to it: a capacitor with `Rser` and
/// `Lser` at its resonance is 1 ohm; a source with `Cpar` and open ends delivers nothing.
#[test]
fn parasitics_belong_to_their_part() {
    let f = "159154.94309189535";
    let o = run(
        "chain",
        &format!(
            "* t\nV1 a 0 SINE(0 1 {f})\nC1 a 0 1u Rser=1 Lser=1u Cpar=0\n.hb {f} order=7\n.print parts\n\
             .print hb P(C1)\n.end\n"
        ),
    );
    let c = o.part("C1");
    for (k, want) in [(0, 0.5), (2, 1.0), (4, 0.5f64.sqrt()), (5, 1.0), (8, 1.0)] {
        near(&format!("C1 {k}"), c[k], want, 6e-6);
    }
    near("V1", o.part("V1")[0], -0.5, 6e-6);
    assert!(o.sum().abs() < 1e-9, "{}", o.log);
    near("P(C1)", o.lines("P(C1)"), 0.5, 1e-6);
    let shunt = |rest: &str, card: &str| {
        run(
            "shunt",
            &format!("* t\nV1 a 0 SINE(0 1 1Meg) Cpar=1n {rest}\n{card}\n.print parts\n.end\n"),
        )
    };
    let o = shunt("", ".hb 1Meg order=7\n.print hb P(V1)");
    let v = o.part("V1");
    assert!(
        [0, 1, 2, 7, 8].iter().all(|&k| v[k].abs() < 1e-12),
        "{}",
        o.log
    );
    assert!(o.lines("P(V1)").abs() < 1e-12, "{}", o.log);
    // beside 50 ohm at the pins: the capacitor loads the inner resistance, the pins see 50 ohm
    let o = shunt("Rser=50\nR1 a 0 50", ".hb 1Meg order=7");
    let (v, r) = (o.part("V1"), o.part("R1"));
    near("I", v[7], r[7], 6e-6);
    near("P", -v[0], r[0], 6e-6);
    let o = shunt(
        "Rser=50\nR1 a 0 50",
        ".options reltol=1e-5\n.tran 0 50u 0 1n steady",
    );
    near("tran", -o.part("V1")[0], r[0], 1e-3);
}

/// Node `n` and `R2` inside `XR` beside a node `r:n` and an element `R:R2`: LTspice has one name for
/// both.
#[test]
fn two_nodes_of_one_name() {
    let steady = ".options reltol=1e-5\n.tran 0 5m 0 1u steady";
    for (card, tol) in [(".hb 1k order=7", 6e-6), (steady, 1e-3)] {
        let o = run(
            "names2",
            &format!(
                "* t\nV1 r:n 0 SINE(0 {{amp}} 1k)\nXR r:n divider\nR:R2 r:n 0 1k\n.subckt divider p\nR2 p n 1k\n\
                 R3 n 0 1k\n.ends divider\n.step param amp list 2 4\n{card}\n.print parts\n.end\n"
            ),
        );
        // the first step: 1 V at 1 kohm each, and all 2 V at the resistor outside
        for name in ["XR.R2", "XR.R3"] {
            near(name, o.part(name)[0], 0.5e-3, tol);
            near(name, o.part(name)[5].abs(), 1.0, tol);
        }
        near("outside", o.part("R:R2")[0], 2e-3, tol);
        o.says("WARNING: two nodes have the name r:n in the output: the node xr.n inside its subcircuit");
        o.says("the element xr.r2 inside its subcircuit is called xr.r2 there");
        let has = |n: &str| o.columns.iter().any(|c| c.eq_ignore_ascii_case(n));
        assert!(
            has("V(xr.n)") && has("V(r:n)") && has("I(xr.r2)"),
            "{:?}",
            o.columns
        );
    }
}

/// Tones 0.25 Hz apart at 4 THz: one period of the carrier is not theirs.
#[test]
fn a_very_slow_beat_has_no_peaks() {
    let o = run(
        "beat",
        "* t\nV1 out m SINE(0 1 4000000000000)\nV2 0 m SINE(0 1 4000000000000.25)\nR1 out 0 1k\n\
         .hb 4000000000000 4000000000000.25 order=2\n.print parts R1\n.end\n",
    );
    let r = o.part("R1");
    near("P", r[0], 1e-3, 6e-6);
    near("V", r[4], 1.0, 6e-6);
    assert!(r[1].is_nan() && r[2].is_nan() && r[5].is_nan(), "{}", o.log);
    o.says("no peaks and no RMS power");
}

/// Every kind of part between two nodes that both move: the powers of all parts add up to nothing,
/// so each has the sign of its own current right (`I(S1)` counts from the second pin to the
/// first).
#[test]
fn the_powers_add_up_for_every_kind_of_part() {
    let steady = ".options reltol=1e-5 sstol=1e-5\n.tran 0 100u 0 1n steady";
    let hb = ".hb 1Meg order=20";
    let mut wrong = String::new();
    for (parts, card) in [
        ("R9 b c 50", hb),
        ("R9 b c R=50+10*V(b,c)**2", hb),
        ("C9 b c 1n Rser=3 Rpar=1k Cpar=1p", hb),
        ("C9 b c Q=1n*x+0.1n*x**3", hb),
        ("L9 b c 10u Rser=2 Rpar=1k", hb),
        ("L9 b c Flux=10u*tanh(10*x)", hb),
        ("L8 b 0 10u\nL9 c 0 10u\nK1 L8 L9 0.9", hb),
        ("V9 b c 0.1 Rser=1 Cpar=10p", hb),
        ("I9 b c SINE(1m 1m 1Meg)", hb),
        ("E9 b c b 0 0.5", hb),
        ("G9 b c b 0 1m", hb),
        ("F9 b c VG 0.1", hb),
        ("H9 b c VG 5", hb),
        ("E9 b c b 0 Laplace=0.5/(1+s*1e-7)", hb),
        ("G9 b c b 0 Laplace=1m/(1+s*1e-7)", hb),
        ("B9 b c V=0.2*V(b)**2", hb),
        ("B9 b c I=1m*V(b,c)**3 Rpar=1k Cpar=1p", hb),
        ("B9 b c R=50+10*V(b)**2", hb),
        ("D9 b c DX", hb),
        ("D9 b c DI", hb),
        ("S9 b c g 0 SX", hb),
        ("S9 b c g 0 SH", hb),
        ("S9 b c g 0 SL", hb),
        ("S9 b c g 0 SP", hb),
        ("S9 b c g 0 SX", steady),
        ("S9 b c g 0 SP", steady),
        ("W9 b c VG WX", hb),
        ("W9 b c VG WP", hb),
        ("Q9 b g c NX", hb),
        ("Q9 b g c 0 NX", hb),
        ("J9 b g c JX", hb),
        ("M9 b g c 0 M1", hb),
        ("M9 b g c 0 M8 L=1u W=100u", hb),
        ("M9 b g c 0 M14 L=1u W=100u", hb),
        ("M9 b g c VD", hb),
        ("O9 b 0 c 0 OX", hb),
        ("O9 b r c r OX\nRR r 0 5", steady),
        ("W9 b 0 c 0 N=1 L=0.1 RLGCMODEL=WL", hb),
        ("W9 b r c r N=1 L=0.1 RLGCMODEL=WL\nRR r 0 5", hb),
        ("XA b c ATT", hb),
        ("XA b c r ATT\nRR r 0 5", hb),
    ] {
        let text = format!(
            "* t\nV1 a 0 SINE(1.5 1 1Meg) Rser=50\nR1 a b 100\nR2 c 0 75\nVG g 0 SINE(0.5 1 1Meg)\nRG g 0 100\n\
             {parts}\n{card}\n.print parts\n\
             .model DX D(IS=1e-12 RS=2 CJO=1p)\n.model DI D(Ron=1 Roff=1Meg Vfwd=0.2)\n\
             .model SX SW(Ron=1 Roff=1k Vt=0.5 Vh=-0.5)\n.model SH SW(Ron=1 Roff=1k Vt=0.5)\n\
             .model SL SW(Ron=1 Roff=1k Vt=0.5 Vh=-0.5 Vser=0.2 Ilimit=5m)\n\
             .model SP VSWITCH(Ron=1 Roff=1k Von=1 Voff=0)\n.model WX CSW(Ron=1 Roff=1k It=0 Ih=-2m)\n\
             .model WP ISWITCH(Ron=1 Roff=1k Ion=2m Ioff=-2m)\n\
             .model NX NPN(IS=1e-15 BF=20 CJE=1p CJC=0.4p CJS=1p)\n.model JX NJF(Vto=-1 Beta=1m)\n\
             .model M1 NMOS(Vto=0.2 Kp=5m CBD=1p CBS=1p)\n.model M8 NMOS(level=8 vth0=0.2)\n.model M14 NMOS(level=14 vth0=0.2)\n\
             .model VD VDMOS(Vto=0.3 Kp=20m Cgs=10p)\n.model OX LTRA(R=8 L=250n C=100p LEN=0.5)\n\
             .model WL W MODELTYPE=RLGC N=1 Lo=350n Co=120p Ro=5\n.snp ATT \"att.s2p\"\n.end\n"
        );
        let used: Vec<&str> = (text.lines())
            .filter(|l| {
                let mut w = l.split(' ');
                let model = w.next().is_some_and(|w| w == ".model" || w == ".snp");
                !model
                    || w.next().is_some_and(|n| {
                        parts.contains(&format!(" {n}")) || parts.contains(&format!("={n}"))
                    })
            })
            .collect();
        let got = std::panic::catch_unwind(|| {
            let o = run("kinds", &format!("{}\n", used.join("\n")));
            let name = parts.split(' ').next().unwrap();
            assert!(!o.log.contains("no row"), "{}", o.log);
            (o.part("V1")[0], o.part(name), o.sum(), o.log)
        });
        let short = |log: &str| -> String {
            (log.lines())
                .filter(|l| {
                    ["sum of", "no row", "rror", "V1 "]
                        .iter()
                        .any(|t| l.contains(t))
                })
                .map(|l| format!("  {l}\n"))
                .collect()
        };
        let tol = if card == hb { 1e-5 } else { 2e-3 };
        match got {
            Ok((v, _, sum, _)) if sum.abs() <= tol * v.abs() && v.abs() > 1e-3 => {}
            Ok((v, p, sum, log)) => {
                wrong += &format!("{parts}: V1 {v}, {p:?}, sum {sum}\n{}\n", short(&log))
            }
            Err(e) => {
                let e = e.downcast_ref::<String>().cloned().unwrap_or_default();
                wrong += &format!("{parts}: {}\n", short(&e));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// 1 V over a switch of 1 ohm and 1 kohm in turn: it takes 0.5005 W, in the table, in `P(S1)` and in
/// `.tran`. (2 degrees: the edges lie between two samples, half of them are on.)
#[test]
fn a_switch_takes_power() {
    let deck = |card: &str| {
        format!(
            "* t\nV1 a 0 1\nVG g 0 SINE(0 1 1Meg 0 0 2)\nS1 a 0 g 0 SX\n.model SX SW(Ron=1 Roff=1k Vt=0)\n\
             .print parts\n{card}\n.end\n"
        )
    };
    let o = run("switch", &deck(".hb 1Meg order=15\n.print hb P(S1)"));
    let s = o.part("S1");
    for k in [0, 6] {
        near(&format!("S1 {k}"), s[k], 0.5005, 1e-4);
    }
    near("V", s[3], 1.0, 6e-6);
    near("V1", o.part("V1")[0], -0.5005, 1e-4);
    near("P(S1)", o.lines("P(S1)"), 0.5005, 1e-4);
    let o = run("switch-tr", &deck(".tran 0 50u 0 1n steady"));
    near("tran", o.part("S1")[0], 0.5005, 5e-3);
    near("tran I", o.part("S1")[6], 0.5005, 5e-3);
}

/// `Ix(a:B:P)` is port `b:p` of `XA` and port `p` of `XA:B`.
#[test]
fn two_ports_of_one_name() {
    let o = run(
        "ports2",
        "* t\nV1 n 0 SINE(0 2 1k)\nXA n first\nXA:B n second\n.subckt first b:p\nR1 b:p 0 1k\n.ends first\n\
         .subckt second p\nR2 p 0 2k\n.ends second\n.hb 1k order=3\n.print hb P(XA) P(XA:B)\n.end\n",
    );
    near("XA", o.lines("P(XA)"), 2e-3, 1e-6);
    near("XA:B", o.lines("P(XA:B)"), 1e-3, 1e-6);
    o.says("WARNING: two port currents have the name Ix(a:B:P) in the output");
    let has = |n: &str| o.columns.iter().any(|c| c.eq_ignore_ascii_case(n));
    assert!(has("Ix(xa.b:p)") && has("Ix(xa:b.p)"), "{:?}", o.columns);
}

/// `P(..)` of `.print hb` for a switch, alone and inside a subcircuit, also with both pins of the
/// subcircuit on one net, and for a capacitor with `Rser`, `Lser` and `Rpar`.
#[test]
fn powers_of_print_hb_add_up() {
    let o = run(
        "sw",
        "* t\nV1 in 0 SINE(0 2 1Meg)\nVc c 0 5\nS1 in 0 c 0 SX\nX1 in 0 c sub\nX2 in in c sub\n\
         .subckt sub a b g\nS1 a b g 0 SX\n.ends\n.model SX SW(Ron=10 Roff=1Meg Vt=.5)\n.hb 1Meg order=1\n\
         .print hb P(V1) P(S1) P(X1) P(X2)\n.end\n",
    );
    near("S1", o.lines("P(S1)"), 0.2, 1e-5);
    near("X1", o.lines("P(X1)"), 0.2, 1e-5);
    near("V1", o.lines("P(V1)"), -0.4, 1e-5);
    assert!(o.lines("P(X2)").abs() < 1e-9, "{}", o.log);
    let o = run(
        "chain2",
        "* t\nV1 in 0 SINE(0 2 1Meg)\nR1 in a 50\nC1 a 0 1n Rser=50 Lser=1u Rpar=100\nR3 in c 50\n\
         L3 c 0 1u Rser=20 Rpar=100\n.hb 1Meg order=1\n.print hb P(V1) P(R1) P(C1) P(R3) P(L3)\n.end\n",
    );
    let p = ["P(R1)", "P(C1)", "P(R3)", "P(L3)"].map(|n| o.lines(n));
    assert!(p.iter().all(|p| *p > 1e-4), "{p:?}");
    near("sum", p.iter().sum(), -o.lines("P(V1)"), 1e-5);
}
