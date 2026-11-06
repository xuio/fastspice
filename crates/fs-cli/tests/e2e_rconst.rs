//! A resistor whose value folds to a constant (`{if(p>1, 1k, 2k)}` under
//! `.step`) directly across a voltage source stays a device of the circuit: `I(R1)` is
//! `V(a)/R1` at every point and `I(V1)` carries its current (KCL at node a), as in LTspice
//! 17.2.4 (`.meas` I(V1) 1.248e-3 / 1.748e-3, I(R1) 4.996e-4 / 9.989e-4).
//! The earlier "absent R" was a deck with `time` in the If: LTspice 17.2.4 refuses
//! it ("undefined symbol", rc 255; same job), fastspice declines it (`lt:expr:time-in-param`).
//! Decks `tests/decks/rconst/`.
mod common;

use fs_out::plot::Column;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

fn run(name: &str) -> (TempDir, std::process::Output) {
    let t = TempDir::new(&format!("fs-e2e-rconst-{name}"));
    let deck = t.path().join(format!("{name}.net"));
    std::fs::copy(
        common::root().join(format!("tests/decks/rconst/{name}.net")),
        &deck,
    )
    .unwrap();
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("run fastspice");
    (t, o)
}

fn real(c: &Column) -> &[f64] {
    match c {
        Column::Real(v) => v,
        Column::Complex(_) => panic!("complex column in a transient"),
    }
}

#[test]
fn a_constant_r_across_a_v_source_keeps_its_current() {
    let (t, o) = run("rconst_const");
    assert_eq!(
        o.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    let raw = std::fs::read(t.path().join("rconst_const.raw")).unwrap();
    let rf = fs_out::raw::read_raw(&raw).expect("raw readable");
    assert_eq!(rf.plots.len(), 2, "two .step points");
    for (k, (p, r)) in rf.plots.iter().zip([2e3, 1e3]).enumerate() {
        let col = |n: &str| {
            let i = (p.names.iter())
                .position(|m| m.eq_ignore_ascii_case(n))
                .unwrap_or_else(|| panic!("step {k}: no column {n} in {:?}", p.names));
            real(&p.cols[i])
        };
        let (va, iv, ir1, ir2, ib) = (
            col("V(a)"),
            col("I(V1)"),
            col("I(R1)"),
            col("I(R2)"),
            col("I(B1)"),
        );
        for j in 0..va.len() {
            let scale = va[j].abs() / 1e3 + 1e-12;
            assert!(
                (ir1[j] - va[j] / r).abs() <= 1e-5 * scale,
                "step {k} row {j}: I(R1) {} vs V(a)/R {}",
                ir1[j],
                va[j] / r
            );
            // the source delivers the three branch currents (LTspice sign: into its + node)
            let sum = ir1[j] + ir2[j] + ib[j];
            assert!(
                (iv[j] + sum).abs() <= 1e-5 * scale,
                "step {k} row {j}: I(V1) {} vs -(branches) {}",
                iv[j],
                -sum
            );
        }
    }
}

#[test]
fn time_in_a_folded_r_value_is_declined_as_ltspice_refuses_it() {
    let (_t, o) = run("rconst_if");
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(3), "{err}");
    assert!(err.contains("lt:expr:time-in-param"), "{err}");
}
