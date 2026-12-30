//! Currents at the pins of IBIS parts and the termination of `odt=`, against Kirchhoff's law at the
//! sources outside the part and closed forms; `.meas` reads every current
//! column. All files are invented.

mod common;
use common::{Run, tmp_tag, try_run_text};
use fs_out::plot::Plot;

const TAU: f64 = 2.0 * std::f64::consts::PI;

fn complex(p: &Plot, name: &str) -> Vec<(f64, f64)> {
    common::complex(p, &name.to_lowercase())
}

fn real(p: &Plot, name: &str) -> Vec<f64> {
    common::real(p, &name.to_lowercase()).to_vec()
}

fn run(ibs: &str, body: &str) -> Run {
    let file = std::env::temp_dir().join(format!("fs-ibispins-{}.ibs", tmp_tag()));
    std::fs::write(&file, ibs).unwrap();
    let deck = format!(
        "* pins\n.ibis chip file=\"{}\"\n{body}\n.options plotwinsize=0 numdgt=15 measdgt=12\n.end\n",
        file.display()
    );
    let go = |more: &[&str]| try_run_text("ibispins", &deck, more);
    let r = go(&["--mode", "check"]).and_then(|_| go(&["--raw-double"]));
    std::fs::remove_file(&file).ok();
    r.unwrap_or_else(|e| panic!("{e}\n{deck}"))
}

fn head(package: &str, pins: &str) -> String {
    format!(
        "[IBIS Ver] 4.2\n[File Name] pins.ibs\n[File Rev] 1.0\n[Component] Probe\n[Manufacturer] \
         Synthetic\n[Package]\n{package}\n[Pin] signal_name model_name R_pin L_pin C_pin\n{pins}\n\
         A2 VDD POWER\nA3 VSS GND\n"
    )
}

/// An input with a clamp that is a resistor of 100 ohm, and 4 pF.
const INPUT: &str = "[Model] DUT\nModel_type Input\nVinl = 0.5\nVinh = 1.1\nC_comp 4pF 3pF 5pF\n\
    [Voltage Range] 1.8 1.5 2.0\n[GND Clamp]\n-2 -.02 -.02 -.02\n0 0 0 0\n1 .01 .01 .01\n\
    4 .04 .04 .04\n";

fn close(a: f64, b: f64, rel: f64, what: &str) {
    assert!((a - b).abs() <= rel * b.abs(), "{what}: {a:e} for {b:e}");
}

#[test]
fn odt_brings_its_transit_time() {
    // 50 ohm and 1 ns make 20 pF, next to 2 pF: |V| = 1/|2 + jw 50 (22 pF)|, with odt= as alone
    let ibs = head("R_pkg 0 0 0\nL_pkg 0 0 0\nC_pkg 0 0 0", "A1 DQ DUT")
        + "[Model] DUT\nModel_type 3-state\nPolarity Inverting\nEnable Active-Low\n\
           C_comp 2pF 1pF 3pF\n[Voltage Range] 1.8 1.5 2.0\n[Pulldown]\n-2 -.08 -.05 -.1\n0 0 0 0\n\
           4 .16 .1 .2\n[Pullup]\n-2 .05 .04 .08\n0 0 0 0\n4 -.1 -.08 -.16\n[Ramp]\n\
           dV/dt_r 0.6/1n 0.45/1.5n 0.8/0.75n\ndV/dt_f 0.72/1n 0.50/1.5n 0.8/0.75n\nR_load = 50\n\
           [Model] TERM\nModel_type Terminator\nC_comp 2pF 1pF 3pF\n[Voltage Range] 1.8 1.5 2.0\n\
           [TTgnd] 1n 1n 1n\n[GND Clamp]\n-2 -.04 -.04 -.04\n0 0 0 0\n1 .02 .02 .02\n\
           4 .08 .08 .08\n[End]\n";
    let body = "Voff en 0 1\nVsrc s 0 PULSE(0 1 1n .2n .2n 3n 8n) AC 1\nR1 s p 50\nR2 s q 50\n\
        X1 p 0 en NC NC NC chip model=DUT odt=TERM pkg=none supply=file\n\
        X2 q NC NC NC NC NC chip model=TERM pkg=none supply=file\n";
    let r = run(&ibs, &format!("{body}.ac list 100meg 1g 3g"));
    let p = &r.plots[0];
    for (k, f) in [1e8f64, 1e9, 3e9].into_iter().enumerate() {
        let want = 1.0 / fs_libm::hypot(2.0, TAU * f * 50.0 * 22e-12);
        for n in ["V(p)", "V(q)"] {
            let v = complex(p, n)[k];
            close(fs_libm::hypot(v.0, v.1), want, 1e-6, n);
        }
    }
    let r = run(&ibs, &format!("{body}.tran 0 16n 0 20p"));
    let (a, b) = (real(&r.plots[0], "V(p)"), real(&r.plots[0], "V(q)"));
    assert!(b.iter().any(|v| *v > 0.45));
    for (a, b) in a.iter().zip(&b) {
        assert!((a - b).abs() < 1e-6, "{a} {b}");
    }
    // while the driver is on its own clamps count: it has none, and switching makes no pulse
    let on = body.replace("Voff en 0 1", "Voff en 0 PULSE(1 0 5n .1n .1n 5n)");
    let r = run(&ibs, &format!("{on}.tran 0 16n 0 20p"));
    assert!(
        real(&r.plots[0], "V(p)")
            .iter()
            .all(|v| (-0.2..2.0).contains(v))
    );
}

#[test]
fn port_currents_of_a_coupled_package() {
    let ibs = head(
        "R_pkg 2 4 1\nL_pkg 1nH 1.5nH .5nH\nC_pkg 1pF 1.5pF .5pF",
        "A1 DQ DUT\nB1 DQB DUT",
    ) + "[Package Model] PK\n"
        + INPUT
        + "[Define Package Model] PK\n[Description] Test\n[Number Of Pins] 2\n[Pin Numbers]\nA1\nB1\n\
           [Model Data]\n[Resistance Matrix] Full_matrix\n[Row] A1\n10 1\n[Row] B1\n20\n\
           [Inductance Matrix] Full_matrix\n[Row] A1\n4n 1n\n[Row] B1\n4n\n\
           [Capacitance Matrix] Full_matrix\n[Row] A1\n2p -1p\n[Row] B1\n2p\n[End Model Data]\n\
           [End Package Model]\n[End]\n";
    let parts = [
        "X1 p NC NC NC NC NC chip pin=A1 supply=file",
        "X2 q NC NC NC NC NC chip pin=B1 supply=file",
    ];
    for order in [[0, 1], [1, 0]] {
        let body = format!(
            ".subckt Wrap p q\n{}\n{}\nRsh1 p 0 1k\nRsh2 q 0 2k\n.ends Wrap\nXw a b Wrap\n\
             V1 a 0 1 AC 1\nV2 b 0 1.2 AC 0.5\n",
            parts[order[0]], parts[order[1]]
        );
        let r = run(&ibs, &format!("{body}.op"));
        let p = &r.plots[0];
        for (port, v) in [("Ix(w:P)", "I(V1)"), ("Ix(w:Q)", "I(V2)")] {
            close(real(p, port)[0], -real(p, v)[0], 1e-9, port);
        }
        // mutual capacitance and inductance too
        let r = run(&ibs, &format!("{body}.ac list 10meg 1g"));
        let p = &r.plots[0];
        for (port, v) in [("Ix(w:P)", "I(V1)"), ("Ix(w:Q)", "I(V2)")] {
            for (a, b) in complex(p, port).iter().zip(complex(p, v)) {
                let size = fs_libm::hypot(b.0, b.1);
                assert!(fs_libm::hypot(a.0 + b.0, a.1 + b.1) < 1e-9 * size, "{port}");
            }
        }
    }
    // the same without a subcircuit: the pins themselves
    let body = format!("{}\n{}\nV1 p 0 AC 1\nV2 q 0 AC 0.5\n", parts[0], parts[1]);
    let r = run(&ibs, &format!("{body}.ac list 10meg 1g"));
    let p = &r.plots[0];
    for (pin, v) in [("I1(X1)", "I(V1)"), ("I1(X2)", "I(V2)")] {
        for (a, b) in complex(p, pin).iter().zip(complex(p, v)) {
            let size = fs_libm::hypot(b.0, b.1);
            assert!(fs_libm::hypot(a.0 + b.0, a.1 + b.1) < 1e-9 * size, "{pin}");
        }
    }
}

#[test]
fn the_pin_current_contains_the_package() {
    // 4 pF at the die, 16 pF at the pin, no R and L: 2 pi 1e8 (20 pF) = 12.566 mA for 1 V
    let ibs = head(
        "R_pkg 0 0 0\nL_pkg 0 0 0\nC_pkg 0 0 0",
        "A1 DQ DUT 0 0 16pF",
    ) + &INPUT.replace(
        "[GND Clamp]\n-2 -.02 -.02 -.02\n0 0 0 0\n1 .01 .01 .01\n4 .04 .04 .04\n",
        "",
    ) + "[End]\n";
    let r = run(
        &ibs,
        "V1 p 0 AC 1\nX1 p NC NC NC NC NC chip pin=A1 supply=file\n.ac list 100meg\n\
         .meas ac pad FIND mag(I1(X1)) AT=100meg",
    );
    let i = complex(&r.plots[0], "I1(X1)")[0];
    close(fs_libm::hypot(i.0, i.1), TAU * 1e8 * 20e-12, 1e-6, "I1");
    assert!(r.log.to_lowercase().contains("pad:"), "{}", r.log);
    // random packages, supply and ground from outside: the currents of the sources there
    let mut seed = 0x51ed_270b_9f3a_1c55u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    for case in 0..20 {
        let mut some = |size: f64, zero: bool| if zero { 0.0 } else { size * (0.1 + rnd()) };
        let (r, l, c) = (
            some(5.0, case % 4 == 1),
            some(5e-9, case % 2 == 1),
            some(5e-12, case % 5 == 4),
        );
        let ibs = head(
            "R_pkg 2 4 1\nL_pkg 1nH 1.5nH .5nH\nC_pkg 1pF 1.5pF .5pF",
            &format!("A1 DQ DUT {r:.6e} {l:.6e} {c:.6e}"),
        ) + INPUT
            + "[End]\n";
        let body = "V1 p 0 PULSE(0 1 1n 1n 1n 3n) AC 1\nVs s 0 1.8\nVg g 0 0\n\
             X1 p NC NC NC s g chip pin=A1\n";
        let ac = run(&ibs, &format!("{body}.ac list 100meg 2g"));
        // the currents of capacitors are those of the last Newton step but one, up to `reltol` and
        // `vntol` off
        let tran = run(
            &ibs,
            &format!("{body}.options reltol=1e-8 vntol=1e-10\n.tran 0 8n 0 50p"),
        );
        for (pin, v) in [
            ("I1(X1)", "I(V1)"),
            ("I5(X1)", "I(Vs)"),
            ("I6(X1)", "I(Vg)"),
        ] {
            let p = &ac.plots[0];
            for (a, b) in complex(p, pin).iter().zip(complex(p, v)) {
                let d = fs_libm::hypot(a.0 + b.0, a.1 + b.1);
                assert!(d < 1e-10, "{case} {pin}: {a:?} {b:?}");
            }
            let p = &tran.plots[0];
            for (a, b) in real(p, pin).iter().zip(real(p, v)) {
                assert!((a + b).abs() < 1e-8, "{case} {pin}: {a:e} {b:e}");
            }
        }
    }
}

/// Every current column of a run is a name for `.meas`.
#[test]
fn meas_reads_every_current_column() {
    let ibs = head(
        "R_pkg 2 4 1\nL_pkg 1nH 1.5nH .5nH\nC_pkg 1pF 1.5pF .5pF",
        "A1 DQ DUT",
    ) + INPUT
        + "[End]\n";
    let body = "V1 a 0 1\nO1 a 0 c 0 mo\n.model mo LTRA(R=5 L=300n C=120p len=.3)\nRk c 0 70\n\
        W1 a a 0 d e 0 N=2 L=.1 RLGCMODEL=mw\n.model mw W MODELTYPE=RLGC N=2 Lo=350n 70n 350n \
        Co=120p -9p 120p Ro=5 .5 5\nRd d 0 50\nRe e 0 60\nX1 c NC NC rx NC NC chip pin=A1 supply=file\n\
        Rx rx 0 1k\nQ1 c a f 0 qn\n.model qn NPN\nRf f 0 1k\nM1 c a g 0 mn\n\
        .model mn NMOS(VTO=.4 KP=1m)\nRg g 0 1k\nA1 a 0 0 0 0 0 h 0 BUF\nRh h 0 1k\n\
        T1 a 0 k 0 Z0=50 Td=1n\nRt k 0 50\nXs a c sub\n.subckt sub p q\nR1 p q 1k\n.ends\n.op\n";
    let r = run(&ibs, body);
    let p = &r.plots[0];
    let names: Vec<String> = (p.names.iter())
        .filter(|n| n.to_lowercase().starts_with('i'))
        .cloned()
        .collect();
    for n in [
        "I1(X1)", "I4(X1)", "I1(W1)", "I2(W1)", "I4(W1)", "Ia(O1)", "Ix(s:P)", "Ic(Q1)",
    ] {
        let has = |m: &String| m.eq_ignore_ascii_case(n);
        assert!(names.iter().any(has), "{n} is no column: {names:?}");
    }
    let meas: String = (names.iter().enumerate())
        .map(|(k, n)| format!(".meas op m{k} param {n}\n"))
        .collect();
    let r = run(&ibs, &(body.to_string() + &meas));
    for (k, n) in names.iter().enumerate() {
        let start = format!("m{k}:");
        let line = (r.log.lines())
            .find(|l| l.to_lowercase().starts_with(&start))
            .unwrap_or_else(|| panic!("{n}: no result\n{}", r.log));
        let v = line.rsplit('=').next().unwrap().trim();
        let v: f64 = v.parse().unwrap_or_else(|_| panic!("{line}"));
        let want = real(&r.plots[0], n)[0];
        assert!((v - want).abs() <= 1e-5 * want.abs(), "{n}: {v} {want}");
    }
    // `.save` knows the same names (`.save Ix(..)` writes no column, as LTspice)
    let ports = |n: &&String| !n.starts_with("Ix(");
    let named: Vec<&str> = names.iter().filter(ports).map(String::as_str).collect();
    let r = run(&ibs, &format!("{body}.save {}\n", named.join(" ")));
    for n in &named {
        let (a, b) = (real(&r.plots[0], n)[0], real(p, n)[0]);
        assert!((a - b).abs() <= 1e-9 * b.abs(), ".save {n}: {a} {b}");
    }
}

/// A deck's own function with the name of a current stays one.
#[test]
fn a_function_named_like_a_current() {
    let deck =
        "* f\nV1 a 0 2\nR1 a 0 1\n.func i1(x,y) {x*y+1}\n.op\n.meas op m param i1(V(a),3)\n.end\n";
    let r = try_run_text("ibispins_f", deck, &[]).unwrap();
    let line = (r.log.lines()).find(|l| l.starts_with("m:")).expect("m");
    let v: f64 = line.rsplit('=').next().unwrap().trim().parse().unwrap();
    close(v, 7.0, 1e-6, line);
}

/// Two components in one file are two chips, each with its own package, in either order and
/// next to a third part that does share a chip.
#[test]
fn another_component_is_another_chip() {
    let component = |name: &str, model: &str| {
        format!(
            "[Component] {name}\n[Manufacturer] Synthetic\n[Package]\nR_pkg 0 0 0\nL_pkg 0 0 0\n\
             C_pkg 0 0 0\n[Package Model] {model}\n[Pin] signal_name model_name R_pin L_pin C_pin\n\
             1 D1 DUT\n2 D2 DUT\n"
        )
    };
    let package = |name: &str, r: [f64; 2]| {
        format!(
            "[Define Package Model] {name}\n[Description] Test\n[Number Of Pins] 2\n[Pin Numbers]\n1\n2\n\
             [Model Data]\n[Resistance Matrix] Full_matrix\n[Row] 1\n{} 0\n[Row] 2\n{}\n\
             [Inductance Matrix] Full_matrix\n[Row] 1\n1n 0.1n\n[Row] 2\n1n\n\
             [Capacitance Matrix] Full_matrix\n[Row] 1\n1p -0.1p\n[Row] 2\n1p\n[End Model Data]\n\
             [End Package Model]\n",
            r[0], r[1]
        )
    };
    let ibs = "[IBIS Ver] 4.2\n[File Name] pins.ibs\n[File Rev] 1.0\n".to_string()
        + &component("CHIP_A", "PKG_A")
        + &component("CHIP_B", "PKG_B")
        + INPUT
        + &package("PKG_A", [1.0, 2.0])
        + &package("PKG_B", [10.0, 50.0])
        + "[End]\n";
    let parts = [
        "X1 a NC NC NC NC NC chip component=CHIP_A pin=1 supply=file",
        "X2 b NC NC NC NC NC chip component=CHIP_B pin=2 supply=file",
        "X3 c NC NC NC NC NC chip component=CHIP_B pin=1 supply=file",
    ];
    for order in [[0, 1, 2], [1, 0, 2], [2, 1, 0]] {
        let cards: Vec<&str> = order.iter().map(|k| parts[*k]).collect();
        let r = run(
            &ibs,
            &format!(
                "V1 s 0 1\nR1 s a 50\nR2 s b 50\nR3 s c 50\n{}\n.op",
                cards.join("\n")
            ),
        );
        // 50 ohm, the package, 100 ohm of the clamp
        for (node, package) in [("V(a)", 1.0), ("V(b)", 50.0), ("V(c)", 10.0)] {
            let want = (package + 100.0) / (150.0 + package);
            close(real(&r.plots[0], node)[0], want, 1e-6, node);
        }
    }
}

/// Levels of a differential pair only: `rx` of one pin has none, and the defaults of the format
/// (0.8 V, 2.0 V) are not made up. Without `rx` the part runs.
#[test]
fn no_receiver_from_differential_levels() {
    let ibs = head("R_pkg 0 0 0\nL_pkg 0 0 0\nC_pkg 0 0 0", "A1 DQ DUT")
        + &INPUT.replace("Vinl = 0.5\nVinh = 1.1\n", "")
        + "[Receiver Thresholds]\nVdiff_ac = 150m\nVdiff_dc = 100m\n[End]\n";
    let file = std::env::temp_dir().join(format!("fs-ibisdiff-{}.ibs", tmp_tag()));
    std::fs::write(&file, &ibs).unwrap();
    let deck = format!(
        "* d\n.ibis chip file=\"{}\"\nV1 a 0 PULSE(0 1.8 1n .1n .1n 2n 5n)\n\
         X1 a NC NC rx NC NC chip pin=A1 supply=file\nR1 rx 0 1k\n.tran 5n\n.end\n",
        file.display()
    );
    let e = try_run_text("ibisdiff", &deck, &[])
        .err()
        .expect("an error");
    std::fs::remove_file(&file).ok();
    assert!(
        e.contains("rx is connected") && e.contains("differential"),
        "{e}"
    );
    let r = run(
        &ibs,
        "V1 a 0 1\nX1 a NC NC NC NC NC chip pin=A1 supply=file\n.op",
    );
    close(real(&r.plots[0], "I(V1)")[0], -0.01, 1e-6, "I(V1)");
    assert!(
        (r.log.clone() + &r.stderr).contains("Vdiff_ac"),
        "{}",
        r.log
    );
}
