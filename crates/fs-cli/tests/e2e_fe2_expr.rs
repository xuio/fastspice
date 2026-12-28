//! Expression-level items end to end: `fastspice -b` on the probes
//! `tests/decks/front/fe2/expr/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/expr/`). Bitwise checks of the formulas are in
//! `crates/fs-front/tests/fe2_expr.rs`; here: operating points, transients with stated
//! tolerances, and LTspice's failures. Skips when the decks are not present.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    raw: Option<RawFile>,
    log: String,
}

fn run(name: &str) -> Option<Run> {
    let src = root().join("tests/decks/front/fe2/expr");
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    // One directory per call: several tests run the same deck in parallel threads of one
    // process, so deck + pid alone is not unique (one test's cleanup removed another's files).
    static SEQ: AtomicUsize = AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fs-e2e-fe2x-{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--raw-double")
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
        log,
    })
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/expr/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn lt_log(name: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/expr/{name}.log"));
    fs_out::log::decode_log(&std::fs::read(p).unwrap())
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Worst |a - b| at b's points (a interpolated), relative to b's span.
fn tran_err(a: &Plot, b: &Plot, col: &str, bcol: &str) -> f64 {
    tran_err_skip(a, b, col, bcol, &[])
}

/// [`tran_err`] without the reference points within 3 us of the instants in `skip`.
fn tran_err_skip(a: &Plot, b: &Plot, col: &str, bcol: &str, skip: &[f64]) -> f64 {
    let (xs, ys) = (a.x(), real(a, col));
    let (lx, ly) = (b.x(), real(b, bcol));
    let span = ly.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
        - ly.iter().cloned().fold(f64::INFINITY, fs_spec::fmin)
        + 1e-12;
    let mut worst = 0.0f64;
    for (&t, &y) in lx.iter().zip(ly) {
        if skip.iter().any(|&s| (t - s).abs() <= 3e-6) {
            continue;
        }
        let k = xs.partition_point(|&x| x < t).clamp(1, xs.len() - 1);
        let (x0, x1) = (xs[k - 1], xs[k]);
        let v = if x1 > x0 {
            ys[k - 1] + (ys[k] - ys[k - 1]) * (t - x0) / (x1 - x0)
        } else {
            ys[k]
        };
        worst = fs_testkit::nan_max(worst, (v - y).abs() / span);
    }
    worst
}

fn ok_run(name: &str) -> Option<Plot> {
    let r = run(name)?;
    assert_eq!(r.code, 0, "{name}: {}", r.stderr);
    Some(r.raw.expect("raw").plots.into_iter().next().expect("plot"))
}

/// Operating points: every LTspice node voltage and source/element current agrees (Newton's
/// stopping point, reltol 1e-3, differs slightly for nonlinear elements: 1e-4 relative).
#[test]
fn operating_points_match_ltspice() {
    const OP: &[&str] = &[
        "eg_e",
        "eg_e_sp",
        "eg_g",
        "pg_e",
        "pg_g",
        "qt_temp",
        "qt_expr",
        "rs_const",
        "rs_space_eq",
        "rs_behav",
        "rs_behav2",
        "mp_d",
        "mp_d_mid",
        "ts_edge",
        "ul_brace",
        "ul_loop",
        "nj_op_ref",
        "nj_vself_ref",
        "dc_mos_op",
        "dc_pmos_op",
        "dc_mos_sub",
        "nm_dd",
        "nm_ddd",
        "nm_ver",
        "nm_dot2",
        "up_param",
        "up_param2",
        "ss_params",
        "nm_gtab",
        // `R=` that is 0 at the all-zero first iterate (open there, LTspice's direct
        // Newton passes), also as the only DC path of a node; 0 at the solution with v = 0
        "rz_ratio",
        "rz_first",
        "rz_neg0",
        "rz_src",
        "rz_float",
        "rz_zero0",
        // Such an `R=` keeps a small conductance there (not open): LTspice also solves
        // nodes and inductor islands whose only DC paths are these resistors (charge-form
        // capacitors are open in the OP)
        "rz_isl_q",
        "rz_isl_fl",
        "rz_isl_l",
        "rz_isl_qv",
        "rz_float_q",
        "rz_only",
    ];
    let mut bad = vec![];
    for &name in OP {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        assert_eq!(ours.kind, AnalysisKind::Op, "{name}");
        for n in lt.names.iter().map(|n| n.to_lowercase()) {
            // MOSFET Ig/Is/Ib and subcircuit pin currents are not written
            if ["ig(", "is(", "ib(", "ix("]
                .iter()
                .any(|p| n.starts_with(p))
            {
                continue;
            }
            let Some(Column::Real(o)) = ours.column(&n) else {
                bad.push(format!("{name}: no {n} (have {:?})", ours.names));
                continue;
            };
            let (o, l) = (o[0], real(lt, &n)[0]);
            if (o - l).abs() > 1e-4 * l.abs() + 1e-11 {
                bad.push(format!("{name} {n}: {o} vs LTspice {l}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Device terminal currents: our B source reads the current into the terminal through a sense
/// source, i.e. LTspice's own device current vector (`Id(M1)`, `Is(M1)`, `Ib(M1)`) to Newton
/// accuracy; LTspice's B source itself reads a lagging value (0.25 ppm off at this OP).
#[test]
fn terminal_currents_are_device_currents() {
    for name in ["dc_mos_op", "dc_pmos_op"] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for (o, dev) in [
            ("v(o1)", "id(m1)"),
            ("v(o3)", "is(m1)"),
            ("v(o4)", "ib(m1)"),
        ] {
            let (a, b) = (real(&ours, o)[0], real(lt, dev)[0]);
            assert!(
                (a - b).abs() <= 1e-7 * b.abs(),
                "{name} {o} {a} vs LTspice {dev} {b}"
            );
            let c = real(lt, o)[0];
            assert!(
                (a - c).abs() <= 1e-6 * c.abs(),
                "{name} {o} {a} vs LTspice B {c}"
            );
        }
        if name == "dc_mos_op" {
            assert_eq!(real(&ours, "v(o2)")[0], 0.0);
        }
    }
    // a switching VDMOS: gate charge currents included (Ig is the current through Rg)
    let Some(ours) = ok_run("dc_vdmos") else {
        return;
    };
    let lt = lt_raw("dc_vdmos");
    let lt = &lt.plots[0];
    let e = tran_err(&ours, &ours, "v(o2)", "i(rg)");
    assert!(e < 1e-6, "ours Ig vs ours I(Rg): {e:e}");
    for (o, dev) in [
        ("v(o1)", "id(m1)"),
        ("v(o2)", "ig(m1)"),
        ("v(o3)", "is(m1)"),
    ] {
        let e = tran_err(&ours, lt, o, dev);
        // ours vs LTspice at fast gate edges (step placement), measured 1.7e-2 of the span
        assert!(e < 3e-2, "{o} vs LTspice {dev}: {e:e}");
    }
}

/// `R=` that stays exactly 0 with a voltage across: LTspice stops with "Iteration limit
/// reached"; ours fails the OP on the NaN current (G1).
#[test]
fn zero_resistance_with_voltage_fails_like_ltspice() {
    let Some(r) = run("rz_zero") else { return };
    assert!(lt_log("rz_zero").contains("Analysis Failed: Iteration limit reached"));
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("operating point failed"), "{}", r.stderr);
}

/// `R=` that is 0 at the all-zero first iterate as the only DC path of a node or inductor
/// island: LTspice's direct Newton succeeds, and so does ours (an open lane made the
/// first iterate singular, so ours reached the same OP only by gmin stepping, and on
/// an external deck not at all).
#[test]
fn zero_resistance_first_iterate_direct_newton_like_ltspice() {
    const OK: &str = "Direct Newton iteration for .op point succeeded";
    for name in [
        "rz_isl_q",
        "rz_isl_fl",
        "rz_isl_l",
        "rz_isl_qv",
        "rz_float_q",
        "rz_only",
    ] {
        let Some(r) = run(name) else { return };
        assert!(lt_log(name).contains(OK), "{name}: LTspice fixture");
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        assert!(r.log.contains(OK), "{name}: {}", r.log);
    }
}

/// `NoJacob`: the derivative stamps are dropped, a fixed-point iteration. Where Newton needs the
/// Jacobian (`x + 10 x^3 = 1`, a V source reading its own node with gain 2) LTspice stops with
/// "Iteration limit reached" and so do we; without NoJacob both converge. In a transient both
/// converge; ours with NoJacob stays within LTspice's own NoJacob-vs-Jacobian difference.
#[test]
fn nojacob_follows_ltspice() {
    for name in ["nj_op", "nj_op_lower", "nj_op_mixed", "nj_vself"] {
        let Some(r) = run(name) else { return };
        assert!(lt_log(name).contains("Iteration limit reached"), "{name}");
        assert_eq!(r.code, 1, "{name}: {}", r.stderr);
        assert!(
            r.stderr.contains("operating point failed"),
            "{name}: {}",
            r.stderr
        );
    }
    let ours = ok_run("nj_tran").unwrap();
    let lt = lt_raw("nj_tran");
    let lt_ref = lt_raw("nj_tran_ref");
    for col in ["v(x)", "v(y)", "i(b1)", "i(c1)"] {
        let e = tran_err(&ours, &lt.plots[0], col, col);
        let lt_own = tran_err(&lt.plots[0], &lt_ref.plots[0], col, col);
        // measured: 4.5e-4 (v(x)) .. 2.3e-3 (i(c1)); LTspice NoJacob vs Jacobian 4.6e-4 .. 2.4e-3
        assert!(
            e < 1.2 * lt_own + 1e-4,
            "{col}: {e:e} vs LTspice's own {lt_own:e}"
        );
    }
}

/// `NoJacob` with `Rpar`: the parallel resistor keeps its derivative stamps, only
/// the expression is a fixed-point term. A contraction `o <- 1 + o/2` stops at LTspice's iterate
/// (`nj_rpar_fp`, 1.998046875 = 2 - 2^-9, reltol 1e-3 against the last step); a NoJacob
/// switch-current sense into a node with nothing but Rpar converges (`nj_rpar_isw`; before it
/// diverged by a factor ~ -1e9 per iteration); gain 2 fails in both (`nj_rpar_gain2`).
#[test]
fn nojacob_keeps_rpar_jacobian() {
    for (name, cols) in [
        ("nj_rpar_fp", &["v(o)"][..]),
        ("nj_rpar_isw", &["v(o)", "v(b)", "i(s1)", "i(v1)"][..]),
    ] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for &c in cols {
            let (o, l) = (real(&ours, c)[0], real(lt, c)[0]);
            // LTspice's .op raw holds float32 for these decks: 1e-7 relative, else exact
            assert!(
                (o - l).abs() <= 1e-7 * fs_spec::fmax(o.abs(), l.abs()) + 1e-15,
                "{name} {c}: ours {o:e} LTspice {l:e}"
            );
        }
    }
    // I(B1): LTspice evaluates the expression at the final x, ours reports the last load's
    // value (one iterate earlier, as for every I= source); with NoJacob the two differ by up to
    // the convergence step through the Rpar term: |dv|/Rpar <= (reltol*|v| + vntol)/Rpar
    if let Some(ours) = ok_run("nj_rpar_fp") {
        let lt = lt_raw("nj_rpar_fp");
        let (o, l) = (real(&ours, "i(b1)")[0], real(&lt.plots[0], "i(b1)")[0]);
        let v = real(&ours, "v(o)")[0];
        assert!(
            (o - l).abs() <= (1e-3 * v.abs() + 1e-6) / 1e3,
            "i(b1): {o:e} vs {l:e}"
        );
    }
    assert!(lt_log("nj_rpar_fp").contains("Direct Newton iteration for .op point succeeded"));
    assert!(lt_log("nj_rpar_isw").contains("Direct Newton iteration for .op point succeeded"));
    let Some(r) = run("nj_rpar_gain2") else {
        return;
    };
    assert!(lt_log("nj_rpar_gain2").contains("Iteration limit reached"));
    assert_eq!(r.code, 1, "{}", r.stderr);
    assert!(r.stderr.contains("operating point failed"), "{}", r.stderr);
}

/// B-source `Rpar` is a plain resistor `<B>#rpar`, never saturated
/// (LTspice 17.2.4): `B11 0 n19 I=1m*V(en)/V(bx)/0.9 Rpar=1k` divides
/// by `V(bx)` = 0 once `en` rises (a/0 = 1e200), so n19 sits at 1e200/(1e-3 + 1e-9) =
/// 9.99998999e202 in LTspice, in every printed digit the same as with a separate 1k resistor
/// (`rp_div0_sep`). Before, the term was lowered into the expression as `(0 - V(n19))/1k`,
/// whose ops saturate at 1e200: the resistor current stopped at ~1e197 while its tangent stayed
/// -1/Rpar, and the run stopped ("Timestep too small"). `I(B)` is the whole element's current,
/// the Rpar current included: rp_sat2 `I(B1)` = 1e200 - 2e203/1k = -1e200, rp_div0 `I(B11)` =
/// 1e200 - 9.99998999e199 (LTspice 1.000997995e194; rp_div0_sep: 1e200 without the resistor).
#[test]
fn rpar_term_is_an_unsaturated_resistor() {
    let near = |name: &str, c: &str, o: f64, l: f64, scale: f64| {
        assert!(
            (o - l).abs() <= 1e-6 * scale,
            "{name} {c}: ours {o:e} LTspice {l:e}"
        );
    };
    for (name, ib) in [("rp_div0", 1.000997995e194), ("rp_div0_sep", 1e200)] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        let o = *real(&ours, "i(b11)").last().unwrap();
        let l = *real(lt, "i(b11)").last().unwrap();
        assert!((l - ib).abs() <= 1e-9 * ib, "{name}: LTspice I(B11) {l:e}");
        // a difference of two currents of 1e200: compared on that scale
        near(name, "i(b11)", o, l, 1e200);
        for c in ["v(n19)", "v(n20)", "v(n22)", "v(out)"] {
            let (o, l) = (
                *real(&ours, c).last().unwrap(),
                *real(lt, c).last().unwrap(),
            );
            assert!(
                (o - l).abs() <= 1e-6 * fs_spec::fmax(o.abs(), l.abs()),
                "{name} {c}: ours {o:e} LTspice {l:e}"
            );
        }
        let n19 = *real(&ours, "v(n19)").last().unwrap();
        assert!(n19 > 9.9e202, "{name}: v(n19) {n19:e}");
        let e = tran_err(&ours, lt, "v(out)", "v(out)");
        assert!(e < 1e-3, "{name} v(out): {e:e}");
    }
    let Some(ours) = ok_run("rp_sat2") else {
        return;
    };
    let lt = lt_raw("rp_sat2");
    let lt = &lt.plots[0];
    for (c, want) in [("v(n)", 2e203), ("i(b1)", -1e200), ("i(b2)", 1e200)] {
        let (o, l) = (
            *real(&ours, c).last().unwrap(),
            *real(lt, c).last().unwrap(),
        );
        near("rp_sat2", c, l, want, want.abs());
        near("rp_sat2", c, o, l, l.abs());
    }
}

/// `I(B)` of a B current source with `Rpar=` read by another expression includes the
/// resistor's current, like its output column (LTspice 17.2.4)
/// rp_iref `I(B2) = I(B1) = 1.998 mA`, not the 2 A of the expression alone,
/// with and without NoJacob; rp_iref_x the vendor reference pattern (`Bref 7 2 I=.. Rpar=1`,
/// supply `B8 1 7 I=I(Bref)`), whose supply pin drew the 2.4 A expression value (I(Vin) =
/// -2.4 A instead of -12 uA) with the resistor outside the sense source.
#[test]
fn rpar_current_is_part_of_i_b_in_expressions() {
    let cases: [(&str, &[&str], f64); 2] = [
        (
            "rp_iref",
            &["i(b1)", "i(b2)", "i(vs)", "i(b3)", "i(b4)", "i(vs3)"],
            1e-3,
        ),
        (
            "rp_iref_x",
            &["i(vin)", "ix(u1:1)", "ix(u1:2)", "ix(u1:7)", "i(r2)"],
            1e-5,
        ),
    ];
    for (name, cols, scale) in cases {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for c in cols {
            let (o, l) = (
                *real(&ours, c).last().unwrap(),
                *real(lt, c).last().unwrap(),
            );
            assert!(
                (o - l).abs() <= 1e-6 * fs_spec::fmax(l.abs(), scale),
                "{name} {c}: ours {o:e} LTspice {l:e}"
            );
        }
    }
    // rp_iref_x on the ramp, the reference clamped (0.48 us < t < 1 us): the supply current is
    // the reference current plus C8's 50 uA, constant (the last point at or before 0.75 us)
    let Some(ours) = ok_run("rp_iref_x") else {
        return;
    };
    let lt = lt_raw("rp_iref_x");
    let at = |p: &Plot, c: &str| {
        let t = real(p, "time");
        let k = t.iter().rposition(|&x| x.abs() <= 0.75e-6).unwrap();
        real(p, c)[k]
    };
    for c in ["i(vin)", "ix(u1:1)", "ix(u1:7)"] {
        let (o, l) = (at(&ours, c), at(&lt.plots[0], c));
        assert!(
            (o - l).abs() <= 1e-6 * l.abs(),
            "rp_iref_x {c} at 0.75 us: ours {o:e} LTspice {l:e}"
        );
    }
}

/// `uplim`/`dnlim` in transients (trap with LTspice's output smoothing, Gear without): at
/// LTspice's points within interpolation error of our points (kinks of z = 0 dominate).
#[test]
fn uplim_dnlim_transients() {
    for (name, tol) in [
        ("ul_t", 2e-4),
        ("ul_tg", 2e-4),
        ("ul_t_dyn", 1e-5),
        ("ul_tran", 1e-3),
        ("ul_knee_k1", 1e-9),
        ("ul_knee_k4", 1e-8),
        ("ul_kneeg_k2", 1e-9),
        ("ul_kneeg_k4", 1e-7),
    ] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for n in lt
            .names
            .iter()
            .map(|n| n.to_lowercase())
            .filter(|n| n.starts_with("v("))
        {
            let e = tran_err(&ours, lt, &n, &n);
            assert!(e < tol, "{name} {n}: {e:e}");
        }
    }
}

/// LTspice's fatal errors are ours: an expression-only node, `I(M1)`, `idt()` with 4 arguments,
/// `I()` of an element that does not exist.
#[test]
fn ltspice_errors_decline() {
    for (name, key) in [
        ("nn_v", "lt:expr:unknown-node"),
        ("nn_v2", "lt:expr:unknown-node"),
        ("nn_sub", "lt:expr:unknown-node"),
        ("dc_mos_i", "lt:expr:device-current"),
        ("ar_idt4", "lt:expr:arity"),
        // LTspice: "b1 calls unknown device named i(vnone)"
        ("ue_top", "lt:expr:unknown-element"),
        ("ue_sub", "lt:expr:unknown-element"),
    ] {
        let Some(r) = run(name) else { return };
        assert!(lt_log(name).contains("Fatal Error"), "{name}");
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stderr.contains(key), "{name}: {}", r.stderr);
    }
}

/// Tables with node-dependent x points (written out by the front end, derivatives w.r.t. the
/// points included) and a capacitor sized by `softstart()`: transients against LTspice.
#[test]
fn dynamic_tables_and_softstart() {
    // ts_varg: time-dependent points, linear in time: interpolation error at the kinks only.
    // ts_varn: 2.11e-3 since the kinks are located (`fs_bloc`); the error against a converged run
    // fell from 1.8e-4 to 2.5e-5, the rest is LTspice's own interpolation
    for (name, tol) in [("ts_varn", 2.5e-3), ("ts_varg", 2e-3), ("ss_cap", 1e-3)] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for n in lt
            .names
            .iter()
            .map(|n| n.to_lowercase())
            .filter(|n| n.starts_with("v("))
        {
            let e = tran_err(&ours, lt, &n, &n);
            assert!(e < tol, "{name} {n}: {e:e}");
        }
    }
}

/// A switch model with `Vh=-.0.01` is the model with `Vh=0` (LTspice: bitwise equal raws).
#[test]
fn model_value_with_second_dot() {
    let Some(ours) = ok_run("nm_model_dd") else {
        return;
    };
    let zero = ok_run("nm_model_zero").unwrap();
    assert_eq!(real(&ours, "v(o)"), real(&zero, "v(o)"));
    let lt = lt_raw("nm_model_dd");
    // the switching instants at the 1 us scale of a 2 ms ramp. The flips themselves (+-3 us
    // around 0.5 and 1.5 ms) are left out (main accept): the switch
    // takes a 2-point stair (0.7495, 0.2505 of v(o)) at its flip; converged (5 ns maxstep)
    // it sits at 0.5000 ms; LTspice's and the fs_swloc=0 run's on the 1.95 us grid are
    // centred at 0.49955 ms, ours with the switch-crossing location (default) at 0.50005 ms,
    // 0.25 of the span off LTspice pointwise at its one point inside the stair
    let e = tran_err_skip(&ours, &lt.plots[0], "v(o)", "v(o)", &[0.5e-3, 1.5e-3]);
    assert!(e < 5e-2, "{e:e}");
}

/// `idt(x, ic[, rst])` / `sdt` with `x` = 0 at t = 0 starts at its `ic` (LTspice: a
/// Newton OP, `ic` in the t = 0 row K(idt) = K(ic)). Before,
/// the OP was taken by inspection: V(o) = 0 at t = 0, 0.075 on the next row. The whole run
/// at LTspice's points: 0.6 % of the 0.3 mV span (ar_idt2). Not compared: the rows at the edges
/// of the reset, which `fs_bloc` puts at V(r) = 0.5 V and LTspice at the end of its step
/// (rms error against a converged run 1.9e-3 -> 1.1e-5).
#[test]
fn idt_ic_starts_at_ic() {
    let edges = [0.5005e-3, 0.6015e-3, 1.5005e-3, 1.6015e-3];
    for (name, tol) in [("ar_idt2", 0.01), ("ar_idt3", 0.05), ("ar_sdt3", 0.05)] {
        let Some(ours) = ok_run(name) else { return };
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        assert!(lt_log(name).contains("Direct Newton iteration for .op point succeeded"));
        let (o, l) = (real(&ours, "v(o)"), real(lt, "v(o)"));
        // t = 0 exactly ic; the next rows add the integral of sin over < 0.1 us (< 1e-9)
        assert!((o[0] - 0.1).abs() <= 1e-15, "{name} t = 0: {:e}", o[0]);
        for (k, &v) in o.iter().enumerate().take(3).skip(1) {
            assert!((v - 0.1).abs() <= 1e-9, "{name} row {k}: {v:e}");
        }
        assert!(
            (l[0] - 0.1).abs() <= 1e-12,
            "{name}: LTspice t = 0 {:e}",
            l[0]
        );
        let e = tran_err_skip(&ours, lt, "v(o)", "v(o)", &edges);
        assert!(e <= tol, "{name}: worst {e:e} of the span (tol {tol})");
    }
}

/// A one-point `table(x, x1, y1)` is the constant `y1` in the OP-by-inspection rules
/// so LTspice solves `limit(table(time,..)+2,..)` and `sqrt(table(V(s),..))`
/// by Newton, while two points (also equal ones) keep the argument's dependence and the OP is
/// found by inspection. The OP path and the t = 0 row agree with LTspice 17.2.4.
#[test]
fn one_point_table_is_constant_for_inspection() {
    const INSP: &str = "OP point found by inspection";
    for (name, cols) in [
        ("tb_onept_lim", &["v(q)"][..]),
        ("tb_onept_sqrt", &["v(q)"][..]),
        ("tb_twopt", &["v(q)", "v(r)"][..]),
    ] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let lt_insp = lt_log(name).contains(INSP);
        assert_eq!(
            r.log.contains(INSP),
            lt_insp,
            "{name}: OP path, LTspice inspection {lt_insp}"
        );
        let ours = r.raw.expect("raw").plots.into_iter().next().expect("plot");
        let lt = lt_raw(name);
        for c in cols {
            let (o, l) = (real(&ours, c)[0], real(&lt.plots[0], c)[0]);
            assert!(
                (o - l).abs() <= 1e-6 * fs_spec::fmax(l.abs(), 1.0),
                "{name} {c} t = 0: {o:e} vs {l:e}"
            );
        }
    }
}
