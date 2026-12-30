//! LTspice's default inductor damping: in `.tran`
//! (and its OP) every inductor element without an explicit `Rpar` gets `Rpar = (L/m) * 1e12` in
//! parallel; not in `.ac`; not on a capacitor's `Lser`; `Rpar=0` is no resistor and no default;
//! `.options fs_lrpar=0` / `--no-lrpar` turn it off. Decks `tests/decks/lrpar/`, LTspice 17.2.4
//! fixtures `tests/fixtures/ltspice/lrpar/` (lr_op = probe q5_d, lr_lser = probe q1_lser).
//! Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

fn real<'a>(p: &'a Plot, n: &str) -> &'a [f64] {
    match p.column(n) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {n} in {:?}", p.names),
    }
}

/// Run deck `name` (with extra CLI args); None when the deck is missing.
fn run(name: &str, args: &[&str]) -> Option<RawFile> {
    let src = root().join(format!("tests/decks/lrpar/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let tag = args.join("").replace('-', "");
    let dir = std::env::temp_dir().join(format!("fs-e2e-lrpar-{name}{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).unwrap()).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

fn fixture(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/lrpar/{name}.raw"));
    read_raw(&std::fs::read(p).unwrap()).unwrap()
}

fn rel(a: f64, b: f64) -> f64 {
    (a - b).abs() / b.abs()
}

/// The transient OP current I(V1) of the `lr_op*` decks.
#[test]
fn op_current_follows_the_damping_rule() {
    let lt = fixture("lr_op");
    let lt_i = real(&lt.plots[0], "i(v1)")[0];
    let cases: [(&str, &[&str], f64); 6] = [
        ("lr_op", &[], lt_i),
        ("lr_op_off", &[], -1e-3),
        ("lr_op", &["--no-lrpar"], -1e-3),
        ("lr_op_r0", &[], -1e-3),
        ("lr_op_rp", &[], -2e-3),
        ("lr_op_m2", &[], -2.002e-3),
    ];
    assert!(rel(lt_i, -1.001e-3) < 1e-12, "fixture {lt_i}");
    let mut bad = Vec::new();
    for (name, args, want) in cases {
        let Some(r) = run(name, args) else { return };
        let got = real(&r.plots[0], "i(v1)")[0];
        if rel(got, want) > 1e-12 {
            bad.push(format!("{name} {args:?}: I(V1) {got:e}, want {want:e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// No default damping in `.ac`: |I(V1)| = 1/Rser at 1 Hz.
#[test]
fn ac_has_no_default_damping() {
    let Some(r) = run("lr_ac", &[]) else { return };
    let p = &r.plots[0];
    let Some(Column::Complex(i)) = p.column("i(v1)") else {
        panic!("no complex i(v1) in {:?}", p.names)
    };
    let mag = (i[0].re * i[0].re + i[0].im * i[0].im).sqrt();
    assert!(rel(mag, 1e-3) < 1e-9, "|I(V1)| {mag:e}");
}

/// A capacitor's Lser rings undamped as in LTspice (with the default Rpar = 1 kOhm the ring
/// amplitude at 190-200 ns would be ~9 % lower, probe q1).
#[test]
fn capacitor_lser_is_not_damped() {
    let amp = |p: &Plot| {
        let (t, v) = (real(p, "time"), real(p, "v(n)"));
        let w = t
            .iter()
            .zip(v)
            .filter(|(t, _)| **t >= 190e-9 && **t <= 200e-9)
            .map(|(_, v)| *v);
        let (lo, hi) = w.fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| {
            (fs_spec::fmin(lo, v), fs_spec::fmax(hi, v))
        });
        (hi - lo) / 2.0
    };
    let Some(r) = run("lr_lser", &[]) else { return };
    let ours = amp(&r.plots[0]);
    let lt = amp(&fixture("lr_lser").plots[0]);
    assert!(
        rel(ours, lt) < 0.02,
        "ring amplitude ours {ours:e} LTspice {lt:e}"
    );
}

/// The largest `|sum of sign * column|` of a plot.
fn residual(p: &Plot, sum: &[(f64, &str)]) -> f64 {
    let cols: Vec<_> = sum.iter().map(|(s, n)| (*s, real(p, n))).collect();
    (0..cols[0].1.len())
        .map(|k| cols.iter().map(|(s, c)| s * c[k]).sum::<f64>().abs())
        // a NaN stays and fails the caller's comparison
        .fold(0.0, |m, d| if d > m || d.is_nan() { d } else { m })
}

/// Every reported current of an inductor contains the current of its default damping, a B
/// source reads the branch without it. LTspice 17.2.4 (macOS, 2026-12-29) on the same circuits, a
/// 10 ps edge on 1 nH: `I(L)` minus the series resistor's current at most 4e-16 A for a plain, a
/// coupled and an `m=2` inductor and for `Rpar=`, `Cpar=`, `Rpar=0`, `ic=`; `Ix` of ports at an
/// inductor 3e-16 A; `V(x) - I(L1)` of `B1 x 0 V=I(L1)` 0.98811 mA with 0.98811 V across 1 kohm.
/// Up to 1.1.0 `I(L)` was those 0.99 mA (of 505 mA) off.
#[test]
fn reported_currents_contain_the_damping() {
    const EDGE: &str = "V1 in 0 PULSE(0 1 1n 10p 10p 5n 20n)\n";
    let go = |name: &str, body: &str| {
        let text = format!("* {name}\n{body}.tran 0 6n 0 1p\n.end\n");
        let r = common::try_run_text(name, &text, &["--raw-double"]);
        r.unwrap_or_else(|e| panic!("{name}: {e}"))
    };
    let mut bad = Vec::new();
    let mut check = |name: &str, body: &str, sums: &[&[(f64, &str)]]| {
        let r = go(name, body);
        for s in sums {
            let d = residual(&r.plots[0], s);
            if d > 1e-12 || d.is_nan() {
                bad.push(format!("{name} {s:?}: {d:e}"));
            }
        }
    };
    let one = |l: &str| format!("{EDGE}R1 in a 1\nL1 a b 1n {l}\nR2 b 0 1\n");
    for l in [
        "Rser=0",
        "",
        "m=2",
        "Rpar=1k",
        "Rpar=0",
        "Cpar=10f",
        "Rpar=1k Cpar=10f",
        "ic=0.2 Rser=0.1",
        "ic=0.2 Rser=0",
        "ic=0.2 Rpar=1k",
    ] {
        check(
            "one",
            &one(l),
            &[
                &[(1.0, "i(l1)"), (-1.0, "i(r1)")],
                &[(1.0, "i(l1)"), (-1.0, "i(r2)")],
            ],
        );
        check(
            "saved",
            &(one(l) + ".save I(L1) I(R1)\n"),
            &[&[(1.0, "i(l1)"), (-1.0, "i(r1)")]],
        );
    }
    check(
        "off",
        &(one("") + ".options fs_lrpar=0\n"),
        &[&[(1.0, "i(l1)"), (-1.0, "i(r1)")]],
    );
    check(
        "coupled",
        &(one("Rser=0") + "L2 c d 4n Rser=0\nR3 c 0 5\nR4 d 0 5\nK1 L1 L2 0.9\n"),
        &[
            &[(1.0, "i(l1)"), (-1.0, "i(r1)")],
            &[(1.0, "i(l2)"), (1.0, "i(r3)")],
            &[(1.0, "i(l2)"), (-1.0, "i(r4)")],
        ],
    );
    // ports at an inductor: alone, beside the global ground, two of them on one net, nested
    check(
        "ports",
        &format!(
            "{EDGE}R1 in a 1\nX1 a b coil\nR2 b 0 1\nR3 in c 1\nX2 c 0 gcoil\nR4 in d 1\n\
             X3 d d e two\nR5 e 0 1\nR6 in f 1\nX4 f g outer\nR7 g 0 1\n\
             .subckt coil p q\nL1 p q 1n Rser=0\n.ends\n\
             .subckt gcoil p q\nL1 p 0 1n Rser=1\nR1 q 0 1k\n.ends\n\
             .subckt two p q s\nL1 p s 1n Rser=0\nR1 q s 50\n.ends\n\
             .subckt outer p q\nX1 p q coil\n.ends\n"
        ),
        &[
            &[(1.0, "ix(1:p)"), (-1.0, "i(r1)")],
            &[(1.0, "ix(1:q)"), (1.0, "i(r2)")],
            &[(1.0, "ix(2:p)"), (-1.0, "i(r3)")],
            &[(1.0, "ix(3:p)"), (1.0, "ix(3:q)"), (-1.0, "i(r4)")],
            &[(1.0, "ix(3:s)"), (1.0, "i(r5)")],
            &[(1.0, "ix(4:p)"), (-1.0, "i(r6)")],
        ],
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // the B source and .meas
    let r = go(
        "bsource",
        &(one("Rser=0")
            + "B1 x 0 V=I(L1)\nRx x 0 1k\n.meas tran d MAX abs(I(L1)-I(R1))\n\
               .meas tran v MAX abs(V(a,b))\n.meas tran b MAX abs(V(x)-I(L1))\n"),
    );
    let d = residual(
        &r.plots[0],
        &[
            (1.0, "v(x)"),
            (-1.0, "i(l1)"),
            (1e-3, "v(a)"),
            (-1e-3, "v(b)"),
        ],
    );
    assert!(d <= 1e-12, "the B source reads the branch: {d:e}");
    let m = common::meas_lines(r.log.lines());
    let m = |n: &str| {
        (m.iter().find(|x| x.0 == n))
            .unwrap_or_else(|| panic!("{n}: {}", r.log))
            .1
    };
    assert!(m("d") <= 1e-12, "{:e}", m("d"));
    assert!(rel(m("v"), 0.98811) < 1e-3, "{:e}", m("v"));
    assert!(rel(m("b"), 0.98811e-3) < 1e-3, "{:e}", m("b"));
}
