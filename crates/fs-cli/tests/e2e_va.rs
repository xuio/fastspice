//! Verilog-A modules end to end (`.hdl "file.va"`, `.model <name> <module>`, `N`/`X`
//! instances) through the real `fastspice -b` binary. Each deck runs a
//! VA element next to the built-in element with the same closed form, so the VA glue
//! (stamps, charges, flow unknowns) is checked against the engine's own R, C and L.
mod common;

use common::real;
use fs_spec::OutputTimeout as _;

const RVA: &str = "`include \"disciplines.vams\"\nmodule rva(a, b);\n  inout a, b;\n  \
electrical a, b;\n  parameter real r = 1k from (0:inf);\n  analog I(a, b) <+ V(a, b) / r;\n\
endmodule\n";
const CVA: &str = "`include \"disciplines.vams\"\nmodule cva(a, b);\n  inout a, b;\n  \
electrical a, b;\n  parameter real c = 1p;\n  analog I(a, b) <+ ddt(c * V(a, b));\nendmodule\n";
const LVA: &str = "`include \"disciplines.vams\"\nmodule lva(a, b);\n  inout a, b;\n  \
electrical a, b;\n  branch (a, b) br;\n  parameter real l = 1u;\n  \
analog V(br) <+ l * ddt(I(br));\nendmodule\n";

/// Runs `deck` with the given `.va` files in a fresh temp dir; returns the raw plots.
fn run(name: &str, deck: &str, files: &[(&str, &str)]) -> Result<Vec<fs_out::plot::Plot>, String> {
    let dir = std::env::temp_dir().join(format!("fs-e2e-va-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for (f, src) in files {
        std::fs::write(dir.join(f), src).unwrap();
    }
    let path = dir.join(format!("{name}.net"));
    std::fs::write(&path, deck).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&path)
        .output_timeout()
        .expect("spawn fastspice");
    let res = if out.status.success() {
        let raw = std::fs::read(path.with_extension("raw")).expect("raw written");
        Ok(fs_out::raw::read_raw(&raw).expect("raw readable").plots)
    } else {
        Err(String::from_utf8_lossy(&out.stderr).into_owned())
    };
    std::fs::remove_dir_all(&dir).ok();
    res
}

#[test]
fn va_resistor_n_and_x_instances_op() {
    let deck = "va resistor\n.hdl \"rva.va\"\n.model r2k rva r=2k\nV1 1 0 3\nR1 1 2 1k\n\
                N1 2 0 r2k\nR2 1 3 1k\nX1 3 0 r2k r=1k\n.op\n.end\n";
    let p = run("va_r", deck, &[("rva.va", RVA)]).expect("runs");
    let v2 = real(&p[0], "v(2)")[0];
    let v3 = real(&p[0], "v(3)")[0];
    assert!((v2 - 2.0).abs() < 1e-9, "v(2) = {v2}");
    assert!((v3 - 1.5).abs() < 1e-9, "v(3) = {v3}");
}

#[test]
fn va_capacitor_and_inductor_match_builtin_tran() {
    let deck = "va c and l\n.hdl cva.va\n.hdl lva.va\n.model c1u cva c=1u\n.model l1m lva l=1m\n\
                V1 1 0 PULSE(0 1 0 1u 1u 1m 2m)\nR1 1 2 1k\nN1 2 0 c1u\nR2 1 3 1k\nC1 3 0 1u\n\
                R3 1 4 1k\nN2 4 0 l1m\nR4 1 5 1k\nL1 5 0 1m\n.tran 0 3m 0 10u\n.end\n";
    let p = run("va_cl", deck, &[("cva.va", CVA), ("lva.va", LVA)]).expect("runs");
    let p = &p[0];
    let t = real(p, "time");
    let mut worst: f64 = 0.0;
    for (va, b) in [("v(2)", "v(3)"), ("v(4)", "v(5)")] {
        let (ya, yb) = (real(p, va), real(p, b));
        for (k, &tk) in t.iter().enumerate() {
            worst = fs_spec::fmax(worst, (ya[k] - yb[k]).abs());
            // RC: 1 - exp(-t/1ms) while the pulse is high
            if va == "v(2)" && (0.2e-3..1e-3).contains(&tk) {
                let want = 1.0 - fs_libm::exp(-(tk - 1e-6) / 1e-3);
                assert!(
                    (ya[k] - want).abs() < 5e-3,
                    "rc at {tk}: {} vs {want}",
                    ya[k]
                );
            }
        }
    }
    assert!(worst < 2e-3, "VA vs built-in worst |dv| = {worst}");
}

#[test]
fn va_declines_are_reported() {
    let deck = "va bad\n.hdl \"rva.va\"\n.model r2k rva nope=2\nV1 1 0 1\nN1 1 0 r2k\n.op\n.end\n";
    let e = run("va_bad", deck, &[("rva.va", RVA)]).expect_err("declines");
    assert!(e.contains("va:param:unknown"), "{e}");
    let deck = "va missing\n.hdl \"none.va\"\nV1 1 0 1\nR1 1 0 1k\n.op\n.end\n";
    let e = run("va_missing", deck, &[]).expect_err("missing file");
    assert!(e.contains("va:hdl:missing"), "{e}");
}

/// Oracle agreement: our own VA modules (diode with series R, temperature scaling and
/// charges; resistor with TC1/TC2; square-law MOSFET) against ngspice 47 + OSDI compiled by
/// openvaf-r, reference rows in tests/fixtures/ngspice_osdi/va.json. Both
/// engines ran with reltol=1e-7. DC: every point within 1e-6 rel + abstol (1e-12 A, 1e-9 V;
/// measured <= 0.1 of that at the fixture's commit). Tran: node voltages, ours interpolated
/// onto the reference times, within 2e-3 of the column range (measured <= 4.2e-4).
#[test]
fn va_matches_ngspice_osdi_oracle() {
    let dir = common::root().join("tests/fixtures/ngspice_osdi");
    let fx: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("va.json")).unwrap()).unwrap();
    let mut worst: Vec<(String, f64)> = Vec::new();
    for (name, e) in fx["decks"].as_object().unwrap() {
        let va = e["va"].as_str().unwrap();
        let src = std::fs::read_to_string(dir.join(va)).unwrap();
        // a nested .dc sweep reads back as one plot per outer value: concatenate them
        let plots = run(name, e["deck"].as_str().unwrap(), &[(va, &src)]).expect("runs");
        let col_of = |c: &str| -> Vec<f64> {
            plots
                .iter()
                .flat_map(|p| real(p, c).iter().copied())
                .collect()
        };
        let names: Vec<&str> = e["names"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        let rows: Vec<Vec<f64>> = e["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect();
        let tran = e["analysis"] == "tran";
        let mut w: f64 = 0.0;
        for (k, col) in names.iter().enumerate().skip(1) {
            // internal module nodes (ngspice `n1#ai`) have no deck-level name
            if col.contains('#') || (tran && !col.starts_with("v(")) {
                continue;
            }
            let ours = col_of(col);
            let refv: Vec<f64> = rows.iter().map(|r| r[k]).collect();
            if tran {
                let t = col_of("time");
                let (lo, hi) = refv.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| {
                    (fs_spec::fmin(a, x), fs_spec::fmax(b, x))
                });
                let rng = if hi > lo { hi - lo } else { 1.0 };
                for (r, &y) in rows.iter().zip(&refv) {
                    let e = (common::interp(&t, &ours, r[0]) - y).abs() / rng / 2e-3;
                    w = fs_spec::fmax(w, e);
                }
            } else {
                assert_eq!(ours.len(), refv.len(), "{name} {col}: point count");
                let at = if col.starts_with("i(") { 1e-12 } else { 1e-9 };
                for (&a, &b) in ours.iter().zip(&refv) {
                    let e = (a - b).abs() / (1e-6 * fs_spec::fmax(a.abs(), b.abs()) + at);
                    w = fs_spec::fmax(w, e);
                }
            }
        }
        worst.push((name.clone(), w));
    }
    assert!(worst.len() >= 7, "{worst:?}");
    assert!(
        worst.iter().all(|(_, w)| *w <= 1.0),
        "tolerance units per deck: {worst:?}"
    );
}
