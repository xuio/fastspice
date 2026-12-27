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

/// [`run`] with command-line options and environment; also returns stderr.
fn run_with(
    name: &str,
    deck: &str,
    files: &[(&str, &str)],
    args: &[&str],
    env: &[(&str, &str)],
) -> (Vec<fs_out::plot::Plot>, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-va-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for (f, src) in files {
        std::fs::write(dir.join(f), src).unwrap();
    }
    let path = dir.join(format!("{name}.net"));
    std::fs::write(&path, deck).unwrap();
    let out = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(args)
        .envs(env.iter().copied())
        .arg(&path)
        .output_timeout()
        .expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(out.status.success(), "{name}: {err}");
    let raw = std::fs::read(path.with_extension("raw")).expect("raw written");
    std::fs::remove_dir_all(&dir).ok();
    (
        fs_out::raw::read_raw(&raw).expect("raw readable").plots,
        err,
    )
}

fn deck_file(name: &str) -> String {
    std::fs::read_to_string(common::root().join("tests/decks/va").join(name)).unwrap()
}

/// A value that only a Newton iterate reached must not stay in a variable. The diode
/// node ends at 0.752 V (converged value, reltol 1e-9 below); its iterates go above 0.755 V.
/// LTspice has no Verilog-A; the reference is the waveform itself.
#[test]
fn va_memory_ignores_newton_iterates() {
    let va = deck_file("latch.va");
    let deck = deck_file("va_latch_op.net");
    let pulse = deck.replace("V1 a 0 5", "V1 a 0 PULSE(0 5 1u 10n 10n 1u 10u)");
    for (name, d) in [("latch_op", &deck), ("latch_pulse", &pulse)] {
        for tight in [false, true] {
            let d = if tight {
                d.replace(".tran 5u", ".options reltol=1e-9\n.tran 0 5u 0 2n")
            } else {
                d.clone()
            };
            let (p, _) = run_with(name, &d, &[("latch.va", &va)], &["--mode", "check"], &[]);
            let (vd, q, pk) = (
                real(&p[0], "v(d)"),
                real(&p[0], "v(q)"),
                real(&p[0], "v(p)"),
            );
            let top = vd.iter().fold(0.0, |a: f64, &v| fs_spec::fmax(a, v));
            assert!((0.7515..0.7525).contains(&top), "{name}: max V(d) = {top}");
            assert!(q.iter().all(|&v| v == 0.0), "{name}: latch set at {top} V");
            let held = pk[pk.len() - 1];
            assert!((held - top).abs() < 1e-9, "{name}: held {held}, max {top}");
        }
    }
}

const CNT: &str = "`include \"disciplines.vams\"\nmodule cnt(p, n);\n  inout p, n; \
electrical p, n;\n  parameter integer inc = 1;\n  integer k;\n  \
analog begin k = k + inc; V(p, n) <+ k; end\nendmodule\n";

/// A counter of evaluations advances once per accepted point: not per Newton iteration,
/// not for a rejected step, per instance, from its initial value in every `.step` point, with
/// and without an operating point, and the same with the groups split over threads.
#[test]
fn va_variables_commit_once_per_accepted_point() {
    let deck = "va counter\n.hdl cnt.va\n.model c1 cnt\n.model c3 cnt inc=3\n\
                V1 a 0 PULSE(0 5 1u 1n 1n 2u 5u)\nR1 a d {r}\nD1 d 0 dd\nC1 d 0 1n\n\
                .model dd D(Is=1e-14 Cjo=100p Tt=20n)\nN1 p 0 c1\nRp p 0 1k\nN2 q 0 c3\nRq q 0 1k\n\
                N3 s 0 c1\nRs s 0 1k\n.step param r list 100 1k\n.options plotwinsize=0 method=gear\n\
                .tran 0 20u 0 1u UIC\n.end\n";
    let split = [("FASTSPICE_MT_THREADS", "2"), ("FASTSPICE_MT_CHUNK", "1")];
    for uic in [false, true] {
        let d = if uic {
            deck.to_string()
        } else {
            deck.replace(" UIC", "")
        };
        let (p, err) = run_with("cnt", &d, &[("cnt.va", CNT)], &["--stats"], &[]);
        assert!(!err.contains(" rejected 0 "), "no step was rejected: {err}");
        let steps: Vec<(f64, f64, f64)> = p
            .iter()
            .flat_map(|p| {
                let (a, b, c) = (real(p, "v(p)"), real(p, "v(q)"), real(p, "v(s)"));
                (0..a.len()).map(|k| (a[k], b[k], c[k])).collect::<Vec<_>>()
            })
            .collect();
        // the row of t = 0: the operating point's evaluation (1), or the zero row of `uic`
        let mut starts = 0;
        let mut want = 0.0;
        for (k, &(a, b, c)) in steps.iter().enumerate() {
            let first = if uic { 0.0 } else { 1.0 };
            if a == first && (k == 0 || steps[k - 1].0 > 1.5) {
                (starts, want) = (starts + 1, first);
            } else {
                want += if uic && want == 0.0 { 2.0 } else { 1.0 };
            }
            assert!(
                (a - want).abs() <= 1e-9 * want,
                "uic {uic} row {k}: {a}, {want}"
            );
            assert!((b - 3.0 * want).abs() <= 1e-8 * want, "row {k}: {b}");
            assert_eq!(a, c, "row {k}");
        }
        assert_eq!(starts, 2, "one start per .step point");
        let (m, _) = run_with("cntmt", &d, &[("cnt.va", CNT)], &[], &split);
        for (x, y) in p.iter().zip(&m) {
            assert_eq!(real(x, "v(p)"), real(y, "v(p)"), "threads");
        }
        run_with("cntck", &d, &[("cnt.va", CNT)], &["--mode", "check"], &[]);
    }
}

/// in a `.dc` sweep: the memory passes from accepted point to accepted point (a Schmitt
/// trigger keeps its branch: up at 0.7 V, down at 0.3 V), and a counter advances once per point.
/// `@(initial_step)` is true at the first point only, `@(final_step)` at the last (LRM 5.10.2).
#[test]
fn va_dc_sweep_memory_and_events() {
    let st = "`include \"disciplines.vams\"\nmodule st(i, p, n);\n  inout i, p, n; \
              electrical i, p, n;\n  integer s, a, z;\n  analog begin\n    \
              if (V(i,n) > 0.7) s = 1; else if (V(i,n) < 0.3) s = 0;\n    V(p,n) <+ s;\n  \
              end\nendmodule\n\
              module ev(p, n);\n  inout p, n; electrical p, n;\n  integer k;\n  analog begin\n    \
              @(initial_step) k = k + 100;\n    @(final_step(\"dc\")) k = k + 1000;\n    \
              @(final_step(\"tran\")) k = k + 5000;\n    k = k + 1;\n    V(p,n) <+ k;\n  \
              end\nendmodule\n";
    let body = "va schmitt\n.hdl st.va\n.model m st\n.model e ev\nV1 a 0 0\nN1 a q 0 m\nR1 q 0 1k\n\
                N2 k 0 e\nR2 k 0 1k\n";
    for (dc, rising) in [(".dc V1 0 1 0.05", true), (".dc V1 1 0 -0.05", false)] {
        let d = format!("{body}{dc}\n.end\n");
        let (p, _) = run_with("schmitt", &d, &[("st.va", st)], &["--mode", "check"], &[]);
        let (q, k) = (real(&p[0], "v(q)"), real(&p[0], "v(k)"));
        assert_eq!(q.len(), 21);
        for i in 0..21 {
            let v = if rising { i as f64 } else { 20.0 - i as f64 } * 0.05;
            let on = if rising { v > 0.72 } else { v > 0.28 };
            // skip the points on the thresholds (0.7, 0.3 are rounded sweep values)
            if (v - 0.7).abs() > 0.01 && (v - 0.3).abs() > 0.01 {
                assert!((q[i] - f64::from(on)).abs() < 1e-9, "{dc} at {v}: {}", q[i]);
            }
            let want = 101.0 + i as f64 + if i == 20 { 1000.0 } else { 0.0 };
            assert!(
                (k[i] - want).abs() < 1e-6,
                "{dc} point {i}: {} vs {want}",
                k[i]
            );
        }
    }
    let d = format!("{body}.op\n.end\n");
    let (p, _) = run_with("ev_op", &d, &[("st.va", st)], &[], &[]);
    assert!(
        (real(&p[0], "v(k)")[0] - 1101.0).abs() < 1e-6,
        "one point: first and last"
    );
}

/// `@(initial_step)` runs at the first point of a `uic` transient (no operating point):
/// the divider of 1k and g = 1 mS gives 0.5 V either way. The analysis list selects the
/// analyses, and `@(final_step)` runs at the transient's last point.
#[test]
fn va_initial_and_final_step() {
    let g = "`include \"disciplines.vams\"\nmodule gi(p, n);\n  inout p, n; electrical p, n;\n  \
             real g;\n  analog begin\n    @(initial_stepLIST) g = 1e-3;\n    \
             I(p,n) <+ g*V(p,n);\n  end\nendmodule\n\
             module fi(p, n);\n  inout p, n; electrical p, n;\n  \
             real v;\n  analog begin\n    v = 1;\n    @(final_step) v = 2;\n    \
             V(p,n) <+ v;\n  end\nendmodule\n";
    // `method=gear`: unsmoothed output rows
    let body = "va initial_step\n.options method=gear\n.hdl gi.va\n.model g gi\n.model f fi\nV1 a 0 1\nR1 a b 1k\n\
                N1 b 0 g\nN2 c 0 f\nR2 c 0 1k\n";
    for (list, an, want) in [
        ("", ".tran 1u", 0.5),
        ("", ".tran 1u uic", 0.5),
        ("(\"tran\")", ".tran 1u", 0.5),
        ("(\"tran\")", ".tran 1u uic", 0.5),
        ("(\"dc\", \"tran\")", ".tran 1u uic", 0.5),
        ("(\"dc\")", ".tran 1u", 1.0),
        ("(\"dc\")", ".tran 1u uic", 1.0),
        ("", ".op", 0.5),
        ("(\"dc\")", ".op", 0.5),
        ("(\"tran\")", ".op", 1.0),
    ] {
        let va = g.replace("LIST", list);
        let d = format!("{body}{an}\n.end\n");
        let (p, _) = run_with("ini", &d, &[("gi.va", &va)], &["--mode", "check"], &[]);
        let (b, c) = (real(&p[0], "v(b)"), real(&p[0], "v(c)"));
        let n = b.len();
        // row 0 of a `uic` run is the zero row
        let from = usize::from(an.contains("uic"));
        for (k, v) in b.iter().enumerate().skip(from) {
            assert!(
                (v - want).abs() < 1e-9,
                "{list} {an} row {k}: {v}, want {want}"
            );
        }
        assert!(
            (c[n - 1] - 2.0).abs() < 1e-9,
            "{an}: final_step {}",
            c[n - 1]
        );
        assert!(
            c[from..n - 1].iter().all(|v| (v - 1.0).abs() < 1e-9),
            "{an}"
        );
    }
}

/// Under `.tran uic` a module's `ddt()` charges start from the initial node voltages, as
/// the built-in capacitors do (the same circuits side by side), and from 0 V without `.ic`; also
/// with a kept variable, `m=`, several charges and a charge offset. References: exp(-1) and the
/// root of ln v + v = 0. LTspice has no Verilog-A. With an operating point (the `.ic` held in
/// it) the results are the same.
#[test]
fn va_charges_start_at_the_initial_voltages() {
    let va = deck_file("charge.va");
    let deck = deck_file("va_uic_charge.net");
    for d in [deck.clone(), deck.replace(" uic\n", "\n")] {
        let uic = d == deck;
        let args = ["--mode", "check"];
        let (p, _) = run_with("qstart", &d, &[("charge.va", &va)], &args, &[]);
        let p = &p[0];
        let end = |n: &str| *real(p, n).last().unwrap();
        let near = |n: &str, want: f64, tol: f64| {
            let v = end(n);
            assert!((v - want).abs() < tol, "uic {uic}: {n} = {v}, want {want}");
        };
        let e1 = fs_libm::exp(-1.0);
        for (n, want) in [("a1", e1), ("b1", e1), ("a2", e1)] {
            near(&format!("v({n})"), want, 2e-5);
        }
        for n in ["a3", "b3", "a4"] {
            near(&format!("v({n})"), 0.567143290409784, 2e-5);
        }
        let from = usize::from(uic);
        for (a, b) in [
            ("v(a1)", "v(b1)"),
            ("v(a3)", "v(b3)"),
            ("v(a5)", "v(b5)"),
            ("v(c5)", "v(d5)"),
        ] {
            for (k, (x, y)) in real(p, a).iter().zip(real(p, b)).enumerate().skip(from) {
                assert!((x - y).abs() < 1e-5, "uic {uic} row {k}: {a} {x}, {b} {y}");
            }
        }
        for (n, want) in [("v(p4)", 1.0), ("v(a6)", 0.0)] {
            // from row 3 on: the output smoothing blends the zero row of `uic` into its neighbours
            for v in real(p, n).iter().skip(3) {
                assert!((v - want).abs() < 1e-6, "uic {uic}: {n} = {v}, want {want}");
            }
        }
    }
}

/// A transient whose operating point was skipped (every method failed: the module has no
/// DC solution) starts at 0 V with the charges of 0 V: the offset charge leaves the node at 0.
#[test]
fn va_charges_start_after_a_skipped_op() {
    let va = deck_file("charge.va");
    let d = "va skipped op\n.hdl charge.va\n.model n noop\n.model q qnl q0=1u\nN1 a 0 n\n\
             N2 a 0 q\nR1 a 0 1k\n.tran 0 1m 0 10u\n.end\n";
    let (p, err) = run_with("qskip", d, &[("charge.va", &va)], &["--mode", "check"], &[]);
    assert!(err.contains("core:op:skipped"), "{err}");
    for (k, v) in real(&p[0], "v(a)").iter().enumerate() {
        assert!(v.abs() < 1e-6, "row {k}: {v}");
    }
}

/// `$bound_step` of the t = 0 evaluation bounds the first step of a transient without
/// operating point, as it does after one (the smallest of all instances).
#[test]
fn va_bound_step_bounds_the_first_uic_step() {
    let va = "`include \"disciplines.vams\"\nmodule bs(a, b);\n  inout a, b; electrical a, b;\n  \
              parameter real t1 = 1;\n  analog begin\n    \
              if ($abstime == 0) $bound_step(t1);\n    I(a,b) <+ V(a,b) / 1k;\n  end\nendmodule\n";
    for (tran, opt) in [
        (".tran 0 1m 0 100u", ""),
        (".tran 0 1m 0 100u uic", ""),
        (".tran 0 1m 0 100u uic", ".options fs_uicfirst=0\n"),
    ] {
        let first = |inst: &str| {
            let d = format!(
                "va bound\n.options plotwinsize=0\n{opt}.hdl bs.va\n.model b bs\nV1 a 0 1\n\
                 R1 a c 1k\nC1 c 0 1n\n{inst}{tran}\n.end\n"
            );
            let (p, _) = run_with("bound", &d, &[("bs.va", va)], &["--mode", "check"], &[]);
            let t = real(&p[0], "time");
            t[1].abs() - t[0].abs()
        };
        let free = first("N1 c 0 b\n");
        assert!(free > 5e-11, "{tran} {opt}: {free}");
        let h = first("N1 c 0 b t1=20p\nN2 c 0 b t1=10p\n");
        assert!(
            h > 0.0 && h <= 1.0001e-11,
            "{tran} {opt}: first step {h}, bound 10p"
        );
    }
}

/// An integer parameter rounds a real value (2.7 -> 3, LRM 4.2.1.1) in every use, and
/// `>>` fills with zeros (-8 >> 28 = 15; an arithmetic shift gives -1).
#[test]
fn va_integer_rounding_and_shift() {
    let va = "`include \"disciplines.vams\"\nmodule iv(p, q, n);\n  inout p, q, n; \
              electrical p, q, n;\n  parameter integer k = 1;\n  integer m;\n  analog begin\n    \
              m = -8;\n    V(p,n) <+ k * 0.5;\n    V(q,n) <+ (m >> 28) * 1.0;\n  end\nendmodule\n";
    let d = "va int\n.hdl iv.va\n.model m iv\nN1 p q 0 m k=2.7\nR1 p 0 1k\nR2 q 0 1k\n.op\n.end\n";
    let p = run("va_int", d, &[("iv.va", va)]).expect("runs");
    assert!((real(&p[0], "v(p)")[0] - 1.5).abs() < 1e-9);
    assert!((real(&p[0], "v(q)")[0] - 15.0).abs() < 1e-9);
}

/// An unstable Laplace pole runs as written (1/(1 - 1u s): 1 - exp(t/1u) after the step)
/// with a NOTICE that names the source; the stable twin has none.
#[test]
fn laplace_unstable_pole_notice() {
    let d = "laplace rhp\nV1 a 0 PWL(0 0 1n 1)\nE1 b 0 a 0 Laplace=1/(1-1u*s)\nR1 b 0 1k\n\
             E2 c 0 a 0 Laplace=1/(1+1u*s)\nR2 c 0 1k\n.tran 0 1u 0 1n\n.end\n";
    let (p, err) = run_with("lap_rhp", d, &[], &[], &[]);
    let l: Vec<&str> = err
        .lines()
        .filter(|l| l.contains("lt:laplace:unstable"))
        .collect();
    assert_eq!(l.len(), 1, "{err}");
    let l = l[0].to_ascii_lowercase();
    assert!(
        l.contains("notice") && l.contains("e1") && !l.contains("e2"),
        "{l}"
    );
    let b = real(&p[0], "v(b)");
    let want = 1.0 - fs_libm::exp(1.0);
    assert!(
        (b[b.len() - 1] - want).abs() < 5e-3,
        "{} vs {want}",
        b[b.len() - 1]
    );
}
