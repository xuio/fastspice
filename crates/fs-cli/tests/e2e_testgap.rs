//! probe decks end to end (`tests/decks/devprobe/tg_*.net`, LTspice 17.2.4 outputs in
//! `tests/fixtures/ltspice/devprobe/tg_*.json`): gshunt, maxord=1, trtol=1,
//! `.tran` tstart with and without nodiscard, `.tf` under `.step`, T-line input impedance,
//! coupled inductors in `.ac`/`.noise`, B-source `ddt`/`idt`/`sdt`/`delay`/`absdelay` in the
//! small-signal analyses, `.ic` on branch currents, unknown X parameters, the decks LTspice
//! refuses (duplicate `.func`, parallel voltage sources), and the recursion and size guards.
//!
//! Tests marked `#[ignore = "bparity1"]` assert LTspice's behaviour where fastspice knowingly
//! differs today is changing the engine; they turn on with its fix. Other
//! `#[ignore]` tests name the deviation they pin. Skips when the decks are not present (nix
//! build without `tests/`).

mod common;

use std::process::Command;
use std::time::{Duration, Instant};

use common::{interp, root};
use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_testkit::Worst;

/// One fastspice run: exit code, stderr, plots (one per step; empty without a raw), log.
struct Out {
    code: i32,
    stderr: String,
    plots: Vec<Plot>,
    /// The raw header's variables (name as written, type).
    vars: Vec<(String, String)>,
    /// The raw header's `Flags:` (this run forces `--raw-double`).
    flags: String,
    log: String,
}

/// `fastspice -b --raw-double` on `text` written as `<name>.net` into a fresh temp directory.
fn run_text(name: &str, text: &str) -> Out {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fs-e2e-tg-{name}-{}-{k}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let mut child = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--raw-double")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn fastspice");
    // every deck here finishes in well under a second; a hang (0 tolerances, a recursion guard
    // that does not fire) is a failure, not a stuck test run
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if t0.elapsed() > Duration::from_secs(120) {
            child.kill().ok();
            panic!("{name}: fastspice did not finish within 120 s");
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let mut stderr = String::new();
    std::io::Read::read_to_string(&mut child.stderr.take().unwrap(), &mut stderr).unwrap();
    let (plots, vars, flags) = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| {
            let r = fs_out::raw::read_raw(&b).expect("raw readable");
            let flags = r.header.flags();
            (r.plots, r.header.vars, flags)
        })
        .unwrap_or_default();
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    Out {
        code: status.code().unwrap_or(-1),
        stderr,
        plots,
        vars,
        flags,
        log,
    }
}

/// [`run_text`] on `tests/decks/devprobe/<name>.net`; `None` if the deck is not present.
fn run(name: &str) -> Option<Out> {
    let text = fs_spec::read_test_input(root().join(format!("tests/decks/devprobe/{name}.net")))?;
    Some(run_text(name, &text))
}

/// LTspice fixture: exit code, plot name, column names, rows of (re, im) (real data: im = 0;
/// NaN in the raw is kept as NaN).
struct Fix {
    code: i64,
    plot: String,
    names: Vec<String>,
    rows: Vec<Vec<(f64, f64)>>,
}

fn fixture(name: &str) -> Option<Fix> {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    // the fixture writer (Python json) spells a NaN in the raw as a bare NaN token
    let text = fs_spec::read_test_input(p)?.replace("NaN", "null");
    let v: serde_json::Value = serde_json::from_str(&text).unwrap();
    let num = |x: &serde_json::Value| x.as_f64().unwrap_or(f64::NAN);
    let names = v["names"]
        .as_array()
        .map(|a| a.iter().map(|n| n.as_str().unwrap().to_string()).collect())
        .unwrap_or_default();
    let rows = v["rows"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|r| {
                    r.as_array()
                        .unwrap()
                        .iter()
                        .map(|x| match x.as_array() {
                            Some(c) => (num(&c[0]), num(&c[1])),
                            None => (num(x), 0.0),
                        })
                        .collect()
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Fix {
        code: v["returncode"].as_i64().unwrap(),
        plot: v["plot"].as_str().unwrap_or("").to_string(),
        names,
        rows,
    })
}

fn value(c: &Column, k: usize) -> (f64, f64) {
    match c {
        Column::Real(v) => (v[k], 0.0),
        Column::Complex(v) => (v[k].re, v[k].im),
    }
}

/// Absolute floor of a column's error scale: noise densities are tiny, currents smaller than
/// voltages; the floor keeps a column that is ~0 on both sides (an open node's 1e-21 A) from
/// turning roundoff into a relative error of 1.
fn floor_of(plot: &str, col: &str) -> f64 {
    if plot.starts_with("Noise") {
        1e-20
    } else if col.starts_with('i') {
        1e-12
    } else {
        1e-9
    }
}

/// Compare every fixture column except `skip` (and the sweep axis) with ours: per column the
/// worst `|ours - lt| / (max |lt| + floor)` over the rows (transient: ours interpolated at
/// LTspice's time points) must stay below `tol`. Returns the columns compared; a column the
/// fixture has and we lack fails unless skipped.
fn compare(name: &str, ours: &[Plot], fx: &Fix, skip: &[&str], tol: f64) -> usize {
    assert!(!ours.is_empty(), "{name}: no plots");
    let tran = ours[0].kind == AnalysisKind::Tran;
    let has_axis = matches!(
        ours[0].kind,
        AnalysisKind::Tran | AnalysisKind::Ac | AnalysisKind::Dc | AnalysisKind::Noise
    );
    if !tran {
        let n: usize = ours.iter().map(Plot::npoints).sum();
        assert_eq!(n, fx.rows.len(), "{name}: point count");
    }
    if has_axis && !tran {
        let xs: Vec<f64> = ours.iter().flat_map(|p| p.x().iter().copied()).collect();
        for (k, r) in fx.rows.iter().enumerate() {
            let d = (xs[k].abs() - r[0].0.abs()).abs() / fs_spec::fmax(r[0].0.abs(), 1e-300);
            assert!(d < 1e-12, "{name}: axis at {k}: {} vs {}", xs[k], r[0].0);
        }
    }
    let mut compared = 0;
    for (j, col) in fx.names.iter().enumerate() {
        if (has_axis && j == 0) || skip.contains(&col.as_str()) {
            continue;
        }
        let lt: Vec<(f64, f64)> = fx.rows.iter().map(|r| r[j]).collect();
        let ourv: Vec<(f64, f64)> = if tran {
            let p = &ours[0];
            let Some(Column::Real(ys)) = p.column(col) else {
                panic!("{name}: no real column {col}; have {:?}", p.names)
            };
            fx.rows
                .iter()
                .map(|r| (interp(p.x(), ys, r[0].0), 0.0))
                .collect()
        } else {
            ours.iter()
                .flat_map(|p| {
                    let c = p
                        .column(col)
                        .unwrap_or_else(|| panic!("{name}: no column {col}; have {:?}", p.names));
                    (0..p.npoints()).map(move |k| value(c, k))
                })
                .collect()
        };
        let scale = lt.iter().fold(0.0, |m, &(a, b)| {
            fs_testkit::nan_max(m, (a * a + b * b).sqrt())
        }) + floor_of(&fx.plot, col);
        let mut w = Worst::new();
        for (k, (o, l)) in ourv.iter().zip(&lt).enumerate() {
            let (dr, di) = (o.0 - l.0, o.1 - l.1);
            w.add((dr * dr + di * di).sqrt() / scale, k);
        }
        w.assert_below(&format!("{name} {col}"), lt.len(), tol);
        compared += 1;
    }
    compared
}

/// Run `name`, require LTspice and fastspice to succeed and compare (see [`compare`]); returns
/// the run. `min_cols`: columns that must be compared.
fn check(name: &str, skip: &[&str], tol: f64, min_cols: usize) -> Option<Out> {
    let fx = fixture(name)?;
    let out = run(name)?;
    assert_eq!(fx.code, 0, "{name}: LTspice fixture is a failed run");
    assert_eq!(out.code, 0, "{name}: {}", out.stderr);
    let n = compare(name, &out.plots, &fx, skip, tol);
    fs_testkit::require_compared(name, "columns", n, min_cols);
    Some(out)
}

fn real0(p: &Plot, col: &str) -> f64 {
    match p.column(col) {
        Some(Column::Real(v)) => v[0],
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

// --- gshunt: G = gshunt from every node to ground ------------------------------

/// `.options gshunt=1e-6` adds 1 uS from every node to ground at the OP: the divider node
/// b is R2 || 1 Meg = 0.5 Meg, so V(b) = 1/3 exactly as LTspice; the floating diode chain
/// settles where LTspice puts it. Without gshunt V(b) = 1/2 and the chain floats to V(a).
#[test]
fn gshunt_op_matches_ltspice() {
    let Some(out) = check("tg_gshunt_op", &[], 1e-4, 9) else {
        return;
    };
    assert!((real0(&out.plots[0], "v(b)") - 1.0 / 3.0).abs() < 1e-9);
    let Some(out) = check("tg_gshunt_none", &[], 1e-4, 9) else {
        return;
    };
    assert!((real0(&out.plots[0], "v(b)") - 0.5).abs() < 1e-12);
}

#[test]
fn gshunt_dc_matches_ltspice() {
    // worst v(f) 3.5e-4 of its span (the diode chain at 1 uS shunts)
    check("tg_gshunt_dc", &[], 1e-3, 10);
}

/// gshunt in `.tran`: interpolation of ours at LTspice's points across the pulse edges of a
/// diode chain driving 1 nF dominates (worst: currents near 10 us, 5 % of their span; voltages
/// 1.5 %).
#[test]
fn gshunt_tran_matches_ltspice() {
    check("tg_gshunt_tran", &[], 0.06, 10);
}

// --- integration options ------------------------------------------------------------------

#[test]
fn maxord1_and_trtol1_match_ltspice() {
    check("tg_opt_maxord1", &[], 1e-3, 5);
    check("tg_opt_trtol1", &[], 1e-3, 5);
}

// --- .tran tstart / nodiscard ---------------------------------------------------------------

/// `.tran 0 2m 1m` with and without nodiscard: the raw rows and the `.meas` results as
/// LTspice: AVG/MAX FROM 0 TO 1m see the discarded interval; a window ending at tstop
/// (avg_all, avg_post: `TO 2m`) FAILs in both.
#[test]
fn tran_tstart_and_nodiscard_match_ltspice() {
    for name in ["tg_tran_tstart", "tg_tran_nodiscard"] {
        let Some(out) = check(name, &[], 1e-3, 3) else {
            return;
        };
        let fx = fixture(name).unwrap();
        let x0 = out.plots[0].x()[0];
        assert_eq!(x0, fx.rows[0][0].0.abs(), "{name}: first raw time");
        for want in [
            "avg_pre: AVG(v(a))=0.25 FROM 0 TO 0.001",
            "max_pre: MAX(v(a))=1.24998 FROM 0 TO 0.0009",
            "Measurement \"avg_all\" FAIL'ed",
            "Measurement \"avg_post\" FAIL'ed",
        ] {
            assert!(
                out.log.contains(want),
                "{name}: log lacks {want:?}:\n{}",
                out.log
            );
        }
    }
}

// --- .tf under .step ------------------------------------------------------------------------

#[test]
fn stepped_tf_matches_ltspice() {
    check("tg_step_tf", &["rl"], 1e-9, 3);
}

/// LTspice writes the stepped parameter as the first column of a stepped `.tf` raw (`rl`);
/// so do we (pinned by a test).
#[test]
fn stepped_tf_has_step_column() {
    check("tg_step_tf", &[], 1e-9, 4);
}

// --- T-line, coupled inductors --------------------------------------------------------------

#[test]
fn tline_input_impedance_matches_ltspice() {
    check("tg_tline_zin", &[], 1e-6, 9);
}

#[test]
fn coupled_inductors_ac_and_noise_match_ltspice() {
    check("tg_xfmr_ac", &[], 1e-6, 8);
    check("tg_xfmr_noise", &[], 1e-6, 5);
}

// --- X instance parameter the subcircuit does not declare -----------------------------------

/// `X1 o sub foo=3` where sub has no parameter foo: LTspice (and we, with the warning
/// `lt:elem:X:unknown-param`) use the instance value inside the subcircuit: V(o) = 3*2.
#[test]
fn x_unknown_param_is_used_like_ltspice() {
    let Some(out) = check("tg_x_unknown_param", &["ix(1:out)"], 1e-12, 2) else {
        return;
    };
    assert!(
        out.stderr.contains("lt:elem:X:unknown-param"),
        "{}",
        out.stderr
    );
    assert_eq!(real0(&out.plots[0], "v(o)"), 6.0);
}

/// LTspice saves the subcircuit port current `Ix(1:OUT)` of a top-level X instance by default;
/// so do we (`Ix(1:out)`, pinned by a test): -6 mA, out of the port.
#[test]
fn x_port_current_is_saved() {
    check("tg_x_unknown_param", &[], 1e-12, 3);
}

// --- B-source stateful functions in the small-signal analyses -------------------------------

/// `.tf` of B-source outputs: `ddt` (b) and `delay` (d) as LTspice; see
/// [`b_idt_tf_matches_ltspice`] for `idt`.
#[test]
fn b_stateful_tf_matches_ltspice() {
    check("tg_bfunc_tf_b", &[], 1e-9, 3);
    check("tg_bfunc_tf_d", &[], 1e-9, 3);
}

/// `.noise` at a `delay()` output: |H| = 0.5 at every frequency, as LTspice.
#[test]
fn b_delay_noise_matches_ltspice() {
    check("tg_bfunc_noise_d", &[], 1e-6, 9);
}

/// LTspice linearizes B-source `ddt`/`idt`/`sdt`/`delay`/`absdelay` with jw in `.ac`:
/// V(b) = jw*1m*V(a), V(c) = V(g) = V(a)/(jw), V(d) = V(e) = V(a)*exp(-jwT). Ours uses the DC
/// Jacobian (0 / 0 / V(a)) today.
#[test]
#[ignore = "bparity1"]
fn b_stateful_ac_matches_ltspice() {
    check("tg_bfunc_ac", &[], 1e-6, 20);
}

/// The same linearization in `.noise`: gain = |H| of `ddt` (b) and `idt` (c), and the input
/// referred noise finite (ours: gain 0 and inoise NaN today).
#[test]
#[ignore = "bparity1"]
fn b_stateful_noise_matches_ltspice() {
    check("tg_bfunc_noise_b", &[], 1e-6, 10);
    check("tg_bfunc_noise_c", &[], 1e-6, 10);
}

/// `.tf V(c) V1` with `V(c) = idt(V(a))`: LTspice writes NaN for the transfer function and
/// the output impedance (the DC gain of an integrator is unbounded); ours writes 0.
#[test]
#[ignore = "bparity1"]
fn b_idt_tf_matches_ltspice() {
    let (Some(fx), Some(out)) = (fixture("tg_bfunc_tf_c"), run("tg_bfunc_tf_c")) else {
        return;
    };
    assert_eq!(out.code, 0, "{}", out.stderr);
    for (j, col) in fx.names.iter().enumerate() {
        let lt = fx.rows[0][j].0;
        let ours = real0(&out.plots[0], col);
        if lt.is_nan() {
            assert!(ours.is_nan(), "{col}: ours {ours}, LTspice NaN");
        } else {
            assert!(
                (ours - lt).abs() <= 1e-9 * lt.abs(),
                "{col}: ours {ours}, LTspice {lt}"
            );
        }
    }
}

// --- decks LTspice refuses ------------------------------------------------------------------

/// Duplicate `.func f` (global, plus a subcircuit-local f): LTspice stops with a fatal error.
/// Ours warns `lt:func:duplicate` and uses the last definition today.
#[test]
#[ignore = "bparity1"]
fn duplicate_func_is_refused_like_ltspice() {
    let (Some(fx), Some(out)) = (fixture("tg_func_dup"), run("tg_func_dup")) else {
        return;
    };
    assert_ne!(fx.code, 0);
    assert_ne!(out.code, 0, "duplicate .func accepted:\n{}", out.stderr);
    assert!(out.stderr.contains("lt:func:duplicate"), "{}", out.stderr);
}

/// Two ideal voltage sources in parallel: LTspice refuses (over-defined matrix), so do we.
#[test]
fn parallel_voltage_sources_are_refused() {
    let (Some(fx), Some(out)) = (fixture("tg_par_vsrc"), run("tg_par_vsrc")) else {
        return;
    };
    assert_ne!(fx.code, 0);
    assert_ne!(out.code, 0, "parallel V sources accepted");
    assert!(
        out.stderr.contains("core:matrix:structurally-singular"),
        "{}",
        out.stderr
    );
}

// --- .ic on branch currents -----------------------------------------------------------------

/// `.ic I(L)` with uic: L1 starts at its `.ic` value, L2's instance `ic=2m` wins over the
/// `.ic I(L2)=1m` (LTspice fixture tg_ic_l_uic). Both write 0 in every column of the t = 0 row
/// of a uic run. LTspice's rows strictly between t = 0 and our second point are not compared:
/// its first step is 1000x smaller than ours, and the first raw point after t = 0 is
/// modified-trap smoothed with that zero row on both sides ((0 + 2 x1 + x2) / 4: 0.75 of the
/// value for ours), so across our first step unlike things meet.
#[test]
fn ic_inductor_currents_match_ltspice() {
    let (Some(mut fx), Some(out)) = (fixture("tg_ic_l_uic"), run("tg_ic_l_uic")) else {
        return;
    };
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert!(
        fx.rows[0].iter().all(|v| *v == (0.0, 0.0)),
        "LTspice t=0 row"
    );
    let p = &out.plots[0];
    for c in &p.names {
        assert_eq!(real0(p, &c.to_lowercase()), 0.0, "our t=0 row: {c}");
    }
    let t2 = p.x()[2];
    fx.rows.retain(|r| !(r[0].0 > 0.0 && r[0].0 < t2));
    let n = compare("tg_ic_l_uic", &out.plots, &fx, &[], 2e-3);
    fs_testkit::require_compared("tg_ic_l_uic", "columns", n, 6);
}

/// `.ic` node voltages with uic on capacitors with Rser/Lser/Rpar/Cpar (LTspice fixture
/// tg_ic_cser_uic): each starts at its `.ic` voltage like a plain C. Before the chain's
/// internal nodes started at 0, so these capacitors started discharged (V(a) 0 instead of 1).
/// Rows before 100 ns are skipped: C2's Lser (1n) rings with its Cpar (1p, LTspice's minimum)
/// at 5 GHz (the R2 load current through Z0 = 32 ohm, a few % of 1 V); LTspice resolves it
/// from a 2.9 ps first step, ours is 2.9 ns, so V(b) differs by 2.6e-3 at 3 ns, 2.4e-4 at
/// 23 ns, 4e-5 from 0.2 us on (first-step follow-up in its notes).
#[test]
fn ic_capacitors_with_series_parasitics_match_ltspice() {
    let (Some(mut fx), Some(out)) = (fixture("tg_ic_cser_uic"), run("tg_ic_cser_uic")) else {
        return;
    };
    assert_eq!(out.code, 0, "{}", out.stderr);
    fx.rows.retain(|r| !(r[0].0 > 0.0 && r[0].0 < 1e-7));
    let n = compare("tg_ic_cser_uic", &out.plots, &fx, &[], 2e-3);
    fs_testkit::require_compared("tg_ic_cser_uic", "columns", n, 25);
}

/// `.ic I(L)` without uic (LTspice fixture tg_ic_l_op): LTspice treats it exactly as the
/// inductor's `ic=`, so the current is held in the transient OP (V(n) =
/// 1 - 100 * 2m), then released. Before the deck was declined (`lt:ic:branch`). Rows
/// inside our first step are skipped as above. L4 has Rser=0: LTspice's OP current there is
/// 0.990098 mA (its hold carries an extra 1e-5 S with Rser=0, `l_ic_rser0`), compared at
/// t = 0 as well since (before: from the first step on).
#[test]
fn ic_inductor_currents_without_uic_match_ltspice() {
    let (Some(mut fx), Some(out)) = (fixture("tg_ic_l_op"), run("tg_ic_l_op")) else {
        return;
    };
    assert_eq!(out.code, 0, "{}", out.stderr);
    let p = &out.plots[0];
    let t2 = p.x()[2];
    fx.rows.retain(|r| !(r[0].0 > 0.0 && r[0].0 < t2));
    let n = compare("tg_ic_l_op", &out.plots, &fx, &[], 2e-3);
    fs_testkit::require_compared("tg_ic_l_op", "columns", n, 17);
}

/// LTspice's inductor `ic=` hold is `i = ic + g*v_L` with g = 1e-12/L (none with an
/// explicit Rpar, whose resistor is there anyway) plus 1e-5 S when Rser = 0 (not for Rser =
/// 1e-30; L = 1m / 1, m = 2, coupled, R = 100 / 1k, ic < 0), in the transient OP and in a `.op`
/// alike (LTspice 17.2.4 fixtures l_ic_rser0, l_ic_rser0_op). The OP row agrees
/// to rounding (before 1 % off on the Rser=0 rows, 1e-6 on the Rpar rows). The flux
/// starts from the state current `ic + 1e-12/L*v_L` (the `1e-5` S part is not in it; for
/// a coupled inductor only its self term), so the transient matches from fs's third point on.
#[test]
fn ic_inductor_hold_with_rser0_matches_ltspice() {
    if let (Some(mut fx0), Some(out)) = (fixture("l_ic_rser0"), run("l_ic_rser0")) {
        assert_eq!(out.code, 0, "{}", out.stderr);
        fx0.rows.retain(|r| r[0].0 == 0.0);
        assert_eq!(fx0.rows.len(), 1);
        let n = compare("l_ic_rser0 t=0", &out.plots, &fx0, &[], 1e-12);
        fs_testkit::require_compared("l_ic_rser0 t=0", "columns", n, 30);
        // the transient starts from the state current without the Rser=0 part (LTspice relaxes
        // to it within two tiny steps, whose rows inside our first steps are skipped as in
        // tg_ic_l_op; before: 1 % off for the whole transient)
        let mut fx1 = fixture("l_ic_rser0").expect("fixture read above");
        let t2 = out.plots[0].x()[2];
        fx1.rows.retain(|r| r[0].0 >= t2);
        let n = compare("l_ic_rser0 t>0", &out.plots, &fx1, &[], 2e-3);
        fs_testkit::require_compared("l_ic_rser0 t>0", "columns", n, 30);
    }
    check("l_ic_rser0_op", &[], 1e-12, 24);
}

/// `.ic I(V1)=5m` is declined with `lt:ic:branch-current-unsupported`, as LTspice refuses the
/// deck (only inductor currents or node voltages on a `.ic` line). Setting the source's
/// branch-current unknown would be a silent no-op (it is algebraic)
/// The same for other non-inductor elements and without `uic`.
#[test]
fn ic_non_inductor_current_is_declined_like_ltspice() {
    const KEY: &str = "lt:ic:branch-current-unsupported";
    if let (Some(fx), Some(out)) = (fixture("tg_ic_branch_uic"), run("tg_ic_branch_uic")) {
        assert_ne!(fx.code, 0, "LTspice refuses .ic I(V1)");
        assert_ne!(out.code, 0, "accepted:\n{}", out.stderr);
        assert!(out.stderr.contains(KEY), "{}", out.stderr);
    }
    refused(
        "ic_i_e_uic",
        "* .ic on a VCVS current\nV1 a 0 1\nE1 b 0 a 0 2\nR1 b 0 1k\n.ic I(E1)=1m\n.tran 1u 10u uic\n.end\n",
        KEY,
    );
    refused(
        "ic_i_v_nouic",
        "* .ic on a V source current, no uic\nV1 a 0 1\nL1 a b 1m\nR1 b 0 10\n.ic I(V1)=1m\n.tran 1u 10u\n.end\n",
        KEY,
    );
    refused(
        "ic_i_r_uic",
        "* .ic on a resistor current\nV1 a 0 1\nR1 a 0 1k\n.ic I(R1)=1m\n.tran 1u 10u uic\n.end\n",
        KEY,
    );
}

// --- recursion and size guards (1a) ------------------------------------------------

/// Run a deck that must be refused with `key` (exit status != 0, the key on stderr).
fn refused(name: &str, deck: &str, key: &str) {
    let out = run_text(name, deck);
    assert_ne!(out.code, 0, "{name}: accepted:\n{}", out.stderr);
    assert!(
        out.stderr.contains(key),
        "{name}: stderr lacks {key}:\n{}",
        out.stderr
    );
}

#[test]
fn recursion_guards_fire() {
    refused(
        "rec_func",
        "* t\n.func f(x) {f(x)+1}\nB1 o 0 V=f(1)\nR1 o 0 1k\n.op\n.end\n",
        "lt:func:recursive",
    );
    refused(
        "rec_func_mutual",
        "* t\n.func f(x) {g(x)}\n.func g(x) {f(x)}\nB1 o 0 V=f(1)\nR1 o 0 1k\n.op\n.end\n",
        "lt:func:recursive",
    );
    refused(
        "rec_subckt",
        "* t\nX1 a s\nR1 a 0 1k\n.subckt s p\nX1 p s\nR1 p 0 1k\n.ends\n.op\n.end\n",
        "lt:subckt:recursive",
    );
    refused(
        "rec_param",
        "* t\n.param a={b+1} b={a+1}\nV1 o 0 {a}\nR1 o 0 1k\n.op\n.end\n",
        "lt:param:cycle",
    );
    refused(
        "rec_ako",
        "* t\n.model m1 AKO:m2 (Is=1e-14)\n.model m2 AKO:m1 (N=1)\nV1 a 0 1\nD1 a 0 m1\n.op\n.end\n",
        "lt:model:ako-cycle",
    );
    // a file that includes itself
    let dir = std::env::temp_dir().join(format!("fs-e2e-tg-inc-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let inc = dir.join("self.inc");
    std::fs::write(&inc, format!(".include {}\nR9 x 0 1k\n", inc.display())).unwrap();
    refused(
        "rec_include",
        &format!("* t\n.include {}\nV1 x 0 1\n.op\n.end\n", inc.display()),
        "lt:include:recursive",
    );
    std::fs::remove_dir_all(&dir).ok();
}

/// Just below a guard's bound passes: 64 nested `.func` calls, 200 nested subcircuits.
#[test]
fn recursion_guards_leave_deep_but_finite_nesting_alone() {
    let mut d = String::from("* t\n.func f0(x) {x+1}\n");
    for k in 1..=60 {
        d += &format!(".func f{k}(x) {{f{}(x)+1}}\n", k - 1);
    }
    d += "B1 o 0 V=f60(0)\nR1 o 0 1k\n.op\n.end\n";
    let out = run_text("deep_func", &d);
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(real0(&out.plots[0], "v(o)"), 61.0);
    let mut d = String::from("* t\nX1 a s0\n");
    for k in 0..150 {
        d += &format!(".subckt s{k} p\nX1 p s{}\n.ends\n", k + 1);
    }
    d += ".subckt s150 p\nR1 p 0 1k\n.ends\nV1 a 0 1\n.op\n.end\n";
    let out = run_text("deep_subckt", &d);
    assert_eq!(out.code, 0, "{}", out.stderr);
}

#[test]
fn size_and_range_guards_fire() {
    let rc = "V1 a 0 1\nR1 a b 1k\nC1 b 0 1n\n";
    refused(
        "lim_step",
        &format!("* t\n{rc}.param r=1\n.step param r 1 1e6 1\n.op\n.end\n"),
        "lt:step:too-many",
    );
    refused(
        "lim_step_nested",
        &format!(
            "* t\n{rc}.param r=1 q=1\n.step param r 1 1000 1\n.step param q 1 1000 1\n.op\n.end\n"
        ),
        "lt:step:too-many",
    );
    refused(
        "lim_step_log",
        &format!("* t\n{rc}.param r=1\n.step dec param r 0 10 5\n.op\n.end\n"),
        "lt:step:log-range",
    );
    refused(
        "lim_dc",
        &format!("* t\n{rc}.dc V1 0 1e8 1\n.end\n"),
        "lt:dc:too-many",
    );
    refused(
        "lim_dc_log",
        &format!("* t\n{rc}.dc dec V1 -1 10 5\n.end\n"),
        "lt:dc:log-range",
    );
    refused(
        "lim_ac",
        "* t\nV1 a 0 0 AC 1\nR1 a b 1k\nC1 b 0 1n\n.ac dec 1e7 1 1e3\n.end\n",
        "lt:sweep:too-many",
    );
    refused(
        "lim_ac_range",
        "* t\nV1 a 0 0 AC 1\nR1 a b 1k\nC1 b 0 1n\n.ac dec 10 0 1e3\n.end\n",
        "lt:ac:range",
    );
}

/// Zero tolerances are taken as given (FSSPEC-1 "Option value ranges"): an RC transient with
/// `reltol=0 trtol=0` still ends (G6 bounds the step-size control), with a result close to
/// the analytic one.
#[test]
fn zero_tolerances_terminate() {
    let out = run_text(
        "zero_tol",
        "* t\nV1 a 0 PULSE(0 1 0 1n 1n 1 2)\nR1 a b 1k\nC1 b 0 1u\n\
         .options reltol=0 trtol=0\n.tran 0 3m\n.end\n",
    );
    if out.code == 0 {
        let p = &out.plots[0];
        let Some(Column::Real(v)) = p.column("v(b)") else {
            panic!("no v(b)");
        };
        let (t, y) = (p.x()[p.npoints() - 1], v[p.npoints() - 1]);
        assert!(
            (y - (1.0 - fs_libm::exp(-(t - 1e-9) / 1e-3))).abs() < 1e-3,
            "v(b)({t}) = {y}"
        );
    } else {
        // a loud decline is acceptable too; a hang is not (run_text's time bound)
        assert!(out.stderr.contains(':'), "{}", out.stderr);
    }
}

// --- startup with sources inside subcircuits (task 3) ------------------------------

/// ENGINE BUG (silent wrong; not fixed here): `.tran ... startup` ramps
/// only top-level sources in both engines' transients (src_startup_sub: V(o) of a subcircuit
/// source is at full value from the first step). LTspice's startup OP agrees with that: the
/// subcircuit source is at full value at t = 0, so a capacitor behind it starts charged and
/// V(o) = 1 throughout (fixture src_startup_subcap). Ours solves the startup OP with that
/// source at 0, then runs the transient with it at full value: V(o) starts at 0 and charges
/// with tau = 5 us (0.18 V at 1 us, 0.87 V at 10 us; LTspice 1 V). The same mismatch makes our
/// t = 0 row of src_startup_sub read 0 where LTspice writes 1 mA (e2e_currents).
#[test]
#[ignore = "engine bug: startup OP zeroes subcircuit sources the transient does not ramp"]
fn startup_subckt_source_and_cap_match_ltspice() {
    let (Some(mut fx), Some(out)) = (fixture("src_startup_subcap"), run("src_startup_subcap"))
    else {
        return;
    };
    assert_eq!(out.code, 0, "{}", out.stderr);
    // the first point after t = 0 is smoothed with the t = 0 row (see the .ic test above)
    let t2 = out.plots[0].x()[2];
    fx.rows.retain(|r| !(r[0].0 > 0.0 && r[0].0 < t2));
    let n = compare("src_startup_subcap", &out.plots, &fx, &["ix(1:out)"], 1e-3);
    fs_testkit::require_compared("src_startup_subcap", "columns", n, 5);
}

// --- subcircuit port currents Ix and the stepped .op/.tf step column ------------------------
// LTspice 17.2.4 fixtures `devprobe/of1_*` (probed 2026-10-10).

/// The raw variable `k` as written (name, type).
fn var(out: &Out, k: usize) -> (&str, &str) {
    let (n, t) = &out.vars[k];
    (n.as_str(), t.as_str())
}

/// Default `Ix(<inst>:<PORT>)` of every top-level X port, LTspice's spelling (instance lower
/// case without its X, port upper case), values and KCL: nested X, MOS, C and D inside, a
/// ground port; the per-instance sum is 0 and `Ix(u1:VDD)` = -I(V1).
#[test]
fn ix_op_matches_ltspice() {
    let Some(out) = check("of1_ix_op", &[], 1e-5, 10) else {
        return;
    };
    let ix: Vec<&str> = out
        .vars
        .iter()
        .filter(|(_, t)| t == "subckt_current")
        .map(|(n, _)| n.as_str())
        .collect();
    assert_eq!(
        ix,
        [
            "Ix(u1:VDD)",
            "Ix(u1:OUT)",
            "Ix(u1:GND)",
            "Ix(foo:A)",
            "Ix(foo:B)",
            "Ix(foo:GND)"
        ]
    );
    let p = &out.plots[0];
    let g = |c: &str| real0(p, c);
    let sum_u1 = g("ix(u1:vdd)") + g("ix(u1:out)") + g("ix(u1:gnd)");
    let sum_foo = g("ix(foo:a)") + g("ix(foo:b)") + g("ix(foo:gnd)");
    assert!(
        sum_u1.abs() < 1e-15 && sum_foo.abs() < 1e-15,
        "{sum_u1} {sum_foo}"
    );
    assert!((g("ix(u1:vdd)") + g("i(v1)")).abs() < 1e-15);
    assert!((g("ix(u1:out)") + g("ix(foo:a)")).abs() < 1e-15);
}

#[test]
fn ix_dc_ac_tran_match_ltspice() {
    // .dc: our V(q) itself is 3e-4 off LTspice's on this deck; Ix follows it
    check("of1_ix_dc", &[], 1e-3, 11);
    check("of1_ix_ac", &[], 1e-6, 6);
    let Some(out) = check("of1_ix_tran", &[], 1e-3, 6) else {
        return;
    };
    // `.meas tran ipk max Ix(1:p)`: LTspice 0.000666444
    let line = out
        .log
        .lines()
        .find(|l| l.starts_with("ipk:"))
        .unwrap_or_else(|| panic!("no ipk in log:\n{}", out.log));
    let v: f64 = line
        .split('=')
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|t| t.parse().ok())
        .unwrap_or_else(|| panic!("{line}"));
    assert!((v - 0.000666444).abs() < 1e-3 * 0.000666444, "{line}");
}

/// Two ports of one instance on one net: LTspice splits the current by the terminal each
/// inside element was written with (R3 at A, R2 at B; R1 between A and B carries none).
#[test]
fn ix_tied_ports_split_like_ltspice() {
    let Some(out) = check("of1_ix_same", &[], 1e-12, 6) else {
        return;
    };
    assert!(!out.log.contains("NOTICE"), "{}", out.log);
}

/// Tied ports where an element inside is not separable from the row sums (a current source
/// between them): its own current `I(I1)` splits it, in at A and out at B (LTspice:
/// fixture `of1_ix_tied2`). A transmission line between tied ports reports no terminal
/// currents of its own: NaN, and a NOTICE once for the instance, never a silent NaN.
#[test]
fn ix_inseparable_split_by_own_current_else_nan_with_notice() {
    let out = run_text(
        "ix_tied_isrc",
        "* tied ports, current source between them\nV1 in 0 1\nR1 in a 1k\nX1 a a 0 s\n\
         .subckt s A B G\nI1 A B 1m\nR2 B G 2k\n.ends\n.op\n.end\n",
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let p = &out.plots[0];
    // V(a) = 2/3 V; I(R2) = 1/3 mA
    let (a, b, g) = (
        real0(p, "ix(1:a)"),
        real0(p, "ix(1:b)"),
        real0(p, "ix(1:g)"),
    );
    assert!((a - 1e-3).abs() < 1e-12, "{a}");
    assert!((b + 2e-3 / 3.0).abs() < 1e-12, "{b}");
    assert!((a + b + g).abs() < 1e-15, "{a} {b} {g}");
    assert!(!out.log.contains("NOTICE"), "{}", out.log);
    let out = run_text(
        "ix_tied_tline",
        "* tied ports, transmission line between them\nV1 in 0 1\nR1 in a 1k\nX1 a a 0 s\n\
         .subckt s A B G\nT1 A B R G Z0=50 Td=1n\nR3 R G 1k\nR2 B G 2k\n.ends\n.op\n.end\n",
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let p = &out.plots[0];
    assert!(real0(p, "ix(1:a)").is_nan() && real0(p, "ix(1:b)").is_nan());
    let notices = out.log.lines().filter(|l| l.starts_with("NOTICE:")).count();
    assert_eq!(notices, 1, "{}", out.log);
    assert!(out.log.contains("Ix(1:A), Ix(1:B)"), "{}", out.log);
}

/// (k5): an A-device output written as a port tied to 0 while its inverted
/// output is on the global 0 inside. The port current is the output pin's own current (the
/// A-device's `I7`), as LTspice 17.2.4 writes it (-12.5 mA), with no NOTICE; the same
/// subcircuit with the port on another net (X2) is a plain row sum.
#[test]
fn ix_port_and_global_zero_on_one_adev_uses_pin_current() {
    let out = run_text(
        "ix_adev_glob0",
        "* k5\nV1 x 0 0\nV2 h 0 2\nX1 x 0 h s\nX2 x y h s\nRY y 0 10\n\
         .subckt s a o p\nR1 p cm 10\nA1 a 0 0 0 0 0 o cm BUF Vhigh=5 Vlow=0 Rout=100\n.ends\n\
         .op\n.end\n",
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let p = &out.plots[0];
    let o1 = real0(p, "ix(1:o)");
    assert!((o1 + 12.5e-3).abs() < 1e-12, "{o1}");
    assert!(real0(p, "ix(2:o)").is_finite());
    assert!(!out.log.contains("NOTICE"), "{}", out.log);
}

/// Ports tied to one net, or a port tied to ground with a global `0` inside, and an element
/// that is not a resistor or capacitor on both: I source, BJT emitter vs substrate, A-device
/// com vs inputs tied to it, switch control, MOS source vs bulk. Every column as LTspice
/// (parity backlog: these were NaN).
#[test]
fn ix_tied_non_rc_elements_match_ltspice() {
    let Some(out) = check("of1_ix_tied2", &[], 1e-6, 20) else {
        return;
    };
    // no notice (the one on A-device pin currents is gone with)
    assert!(!out.log.contains("NOTICE"), "{}", out.log);
    let p = &out.plots[0];
    for x in ["1", "2", "3", "4", "5"] {
        let v: Vec<(String, f64)> = p
            .names
            .iter()
            .map(|n| n.to_lowercase())
            .filter(|n| n.starts_with(&format!("ix({x}:")))
            .map(|n| {
                let y = real0(p, &n);
                (n, y)
            })
            .collect();
        // X2's emitter and X5's source port share the net with the substrate / bulk written as
        // the global 0 (mixed terminals), so their columns are the device's own `Ie` / `Is`
        // probe, which differ from minus the other terminals' row sums by 3.7e-11 A (8.5e-9
        // relative) and 1.5e-9 A (3.9e-7 relative; LTspice's sum is the 1.1e-12 A bulk-drain
        // junction current to the global 0). Was vacuous before (names are not lower
        // case); the probe accuracy is a follow-up. Every other instance is a row sum.
        let scale = v.iter().fold(0.0f64, |a, (_, y)| fs_spec::fmax(a, y.abs()));
        let rel = match x {
            "2" => 2e-8,
            "5" => 1e-6,
            _ => 1e-12,
        };
        let s: f64 = v.iter().map(|(_, y)| y).sum();
        assert!(
            s.abs() <= rel * scale,
            "X{x}: port currents sum to {s}: {v:?}"
        );
    }
}

/// KCL over the ports: an element inside that reaches the global `0` directly (R, D, S
/// output, a nested subcircuit's R, an A-device com) is part of no port current, also not of a
/// port tied to 0, as in LTspice (fixture `of1_ix_glob`); X7..X9 are X1, X3, X4 with that `0`
/// written as an extra port FSGND tied to 0 (the same circuit): every port current is the
/// same, FSGND carries exactly what the other ports miss, and their sum is 0.
#[test]
fn ix_global_ground_inside_is_no_port_current() {
    let Some(out) = check("of1_ix_glob", &[], 1e-6, 20) else {
        return;
    };
    let p = &out.plots[0];
    let sum = |x: &str| -> f64 {
        p.names
            .iter()
            .filter(|n| n.to_lowercase().starts_with(&format!("ix({x}:")))
            .map(|n| real0(p, &n.to_lowercase()))
            .sum()
    };
    for (x, t) in [("1", "7"), ("3", "8"), ("4", "9")] {
        let tol = 1e-12 * fs_spec::fmax(real0(p, &format!("ix({x}:a)")).abs(), 1e-3);
        for port in ["a", "g"] {
            let (u, v) = (
                real0(p, &format!("ix({x}:{port})")),
                real0(p, &format!("ix({t}:{port})")),
            );
            assert!((u - v).abs() < tol, "X{x} vs X{t} port {port}: {u} {v}");
        }
        let g = real0(p, &format!("ix({t}:fsgnd)"));
        assert!(g.abs() > 1e-5, "X{t}: FSGND carries {g}");
        assert!((sum(x) + g).abs() < tol, "X{x}: sum {} FSGND {g}", sum(x));
        assert!(sum(t).abs() < tol, "X{t}: port currents sum to {}", sum(t));
    }
}

/// LTspice writes no column for `Ix(..)` on `.save` in any spelling; we warn.
#[test]
fn ix_on_save_writes_no_column() {
    for name in ["of1_ix_save1", "of1_ix_save2", "of1_ix_save3"] {
        let Some(out) = check(name, &[], 1e-6, 1) else {
            return;
        };
        let names: Vec<&str> = out.vars.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["V(o)"], "{name}");
        assert!(out.stderr.contains("lt:save:ix"), "{name}: {}", out.stderr);
    }
}

/// Stepped `.op`/`.tf`: the first variable is the FIRST `.step` card's parameter (the
/// innermost sweep), type `param`; `.step temp` writes `temperature temperature`.
#[test]
fn step_column_is_first_card_param() {
    for (name, cols) in [
        ("of1_step_op2", 6),
        ("of1_step_tf2", 4),
        ("of1_step_tf_i", 4),
    ] {
        let Some(out) = check(name, &[], 1e-9, cols) else {
            return;
        };
        assert_eq!(var(&out, 0), ("rl", "param"), "{name}");
    }
    let Some(out) = check("of1_step_temp", &[], 1e-9, 4) else {
        return;
    };
    assert_eq!(var(&out, 0), ("temperature", "temperature"));
}

/// A port terminal whose current an expression reads (`I(D1)`: a 0 V sense source is put in
/// series with it) still counts for the port: Ix(1:A) is the current R1 feeds in.
#[test]
fn ix_counts_a_sensed_terminal() {
    let out = run_text(
        "ix_sensed",
        "* sensed port terminal\nV1 in 0 1\nR1 in a 1k\nX1 a 0 s\n.subckt s A G\nD1 A G dx\n\
         B1 m G V=I(D1)*1k\nR9 m G 1k\n.model dx d\n.ends\n.op\n.end\n",
    );
    assert_eq!(out.code, 0, "{}", out.stderr);
    let p = &out.plots[0];
    let (ix, ir) = (real0(p, "ix(1:a)"), real0(p, "i(r1)"));
    assert!(
        ir > 1e-5 && (ix - ir).abs() < 1e-12 * fs_spec::fmax(ir.abs(), 1e-3),
        "{ix} {ir}"
    );
    assert!((ix + real0(p, "ix(1:g)")).abs() < 1e-15);
}

// --- output columns as LTspice (LTspice 17.2.4 probes devprobe/of3_*) ------------------

/// The LTspice fixture's column names as LTspice wrote them (`names_raw`) and its raw flags.
fn lt_columns(name: &str) -> (Vec<String>, String) {
    let p = root().join(format!("tests/fixtures/ltspice/devprobe/{name}.json"));
    let text = std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let v: serde_json::Value = serde_json::from_str(&text.replace("NaN", "null")).unwrap();
    let names = v["names_raw"]
        .as_array()
        .unwrap_or_else(|| panic!("{name}: no names_raw"))
        .iter()
        .map(|n| n.as_str().unwrap().to_string())
        .collect();
    (names, v["flags"].as_str().unwrap_or("").to_string())
}

/// Column names, case and order exactly as LTspice writes them: one canonical list
/// (node voltages, element currents by type / model / netlist order with subcircuit contents in
/// place, device terminal currents in LTspice's kind order, `Ix` last), the top-level entries
/// by default, `.save` selecting from it without reordering; `.save Id(M1)`-style kinds, `I(M1)`
/// = all terminal currents, invalid kinds and dotted subcircuit names write no column. Flags:
/// `nocompression` on `.op` iff `plotwinsize=0`, `double` also for `.ac` (compared without
/// `double` where the fixture deck has no `numdgt`, as this run forces `--raw-double`).
#[test]
fn output_columns_match_ltspice() {
    let decks = [
        "of3_def_op",
        "of3_def_dc",
        "of3_def_tran",
        "of3_def_ac",
        "of3_sv_op",
        "of3_sv_dc",
        "of3_sv_tran",
        "of3_sv_ac",
        "of3_order_op",
        "of3_order2_op",
        "of4_b4order_a",
        "of4_b4order_b",
        "of3_case_op",
        "of3_vorder_op",
        "of3_opflag",
        "of3_acflag2",
        "of3_one_i_m1",
        "of3_one_i_q1",
        "of3_one_i_j1",
        "of3_one_is_q1",
        "of3_one_ig_q1",
        "of3_one_id_d1",
        "of3_one_ia_d1",
        "of3_one_ib_m3",
        "of3_one_ic_m1",
        "of3_one_id_r1",
        "of3_one_ir_r1",
        "of3_one_id_m99",
        "of3_one_sp_m1",
        "of3_one_dup_m1",
        "of3_one_r_m1",
        "of3_one_x_dot",
        "of3_one_x_colon",
        "of3_one_u_colon",
        "of3_one_mx",
        "of3_one_xr_dot",
        "of3_one_ur_colon",
        "of3_one_xr_colon",
        "of3_xs_order",
        "of3_xs_case",
        "of3_xs_nest",
        "of3_xs_i",
        "of3_xs_before",
    ];
    let mut bad = Vec::new();
    for name in decks {
        let Some(out) = run(name) else {
            panic!("{name}: deck missing");
        };
        assert_eq!(out.code, 0, "{name}: {}", out.stderr);
        let (want, lt_flags) = lt_columns(name);
        let got: Vec<String> = out.vars.iter().map(|(n, _)| n.clone()).collect();
        if got != want {
            bad.push(format!("{name}:\n  ours {got:?}\n  LT   {want:?}"));
        }
        let strip = |f: &str| f.replace(" double", "");
        let flags_ok = if lt_flags.contains("double") {
            out.flags == lt_flags
        } else {
            strip(&out.flags) == lt_flags
        };
        if !flags_ok {
            bad.push(format!(
                "{name}: flags ours `{}` LT `{lt_flags}`",
                out.flags
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The values of saved device terminal currents agree with LTspice (`.save` of every kind on
/// every analysis; the transient compared by interpolation at LTspice's points).
#[test]
fn saved_terminal_currents_match_ltspice() {
    // VDMOS M3 (off, vds 5 V) at `.op` only: LTspice reports Ig -1.69e-10, Id -3.0e-11,
    // Is 1.99e-10 A, while its `.dc` and its transient t = 0 row report what we do at `.op`
    // (Id = -Is = gmin * vds = 5.01e-12, Ig = 0; of3_def_tran). An
    // unexplained `.op` reporting quirk of LTspice, ~1e-10 A against a 1e-12 floor: not compared
    // here (open item).
    let vdmos_op_quirk = ["id(m3)", "ig(m3)", "is(m3)"];
    check("of3_sv_op", &vdmos_op_quirk, 1e-3, 20);
    for name in ["of3_sv_dc", "of3_sv_ac"] {
        check(name, &[], 1e-3, 20);
    }
    check("of3_xs_order", &[], 1e-6, 5);
    check("of3_xs_nest", &[], 1e-6, 3);
}

/// `.meas` value `key` from log lines (`key: ... = <v> ...` or `key=<v>`).
fn meas_in<'a>(mut lines: impl Iterator<Item = &'a str>, key: &str) -> Option<f64> {
    let line = lines.find(|l| {
        let l = l.trim_start().to_ascii_lowercase();
        l.starts_with(&format!("{key}:")) || l.starts_with(&format!("{key}="))
    })?;
    line.split('=')
        .nth(1)
        .and_then(|r| r.split_whitespace().next())
        .and_then(|t| t.parse().ok())
}

/// (the default; `.options fs_uicfirst=0` opts out): after a `uic` start the first step
/// is LTspice's `min(1e-5*maxstep, 1e-9)` (F2), so the charging spike of an RC with tau = 5.5 ns
/// at maxstep 1u is resolved: LTspice 17.2.4's `ipk` (fixture devprobe/tg_uic_rc_spike) is
/// ~15 V / 610 ohm. `fs_uicfirst=0` keeps FSSPEC-1's first step (10 ns > tau) and misses most
/// of it (pinned here).
#[test]
fn uic_first_step_resolves_the_charging_spike_like_ltspice() {
    let deck = root().join("tests/decks/devprobe/tg_uic_rc_spike.net");
    let Some(text) = fs_spec::read_test_input(deck) else {
        return;
    };
    let p = root().join("tests/fixtures/ltspice/devprobe/tg_uic_rc_spike.json");
    let Some(fx) = fs_spec::read_test_input(p) else {
        return;
    };
    let v: serde_json::Value = serde_json::from_str(&fx.replace("NaN", "null")).unwrap();
    let lt_log: Vec<&str> = v["log"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s.as_str())
        .collect();
    let out = run_text("tg_uic_rc_spike", &text);
    assert_eq!(out.code, 0, "{}", out.stderr);
    for (key, tol) in [("ipk", 1e-2), ("vend", 1e-6), ("qin", 1e-3)] {
        let lt = meas_in(lt_log.iter().copied(), key).unwrap_or_else(|| panic!("LT {key}"));
        let ours = meas_in(out.log.lines(), key).unwrap_or_else(|| panic!("{key}:\n{}", out.log));
        assert!(
            (ours - lt).abs() <= tol * lt.abs(),
            "{key}: ours {ours} LTspice {lt}"
        );
    }
    // fs_uicfirst=0 keeps FSSPEC-1's first step: the spike is missed; an explicit
    // fs_uicfirst=1 is the default run
    let off = run_text(
        "tg_uic_rc_spike_off",
        &text.replace(".end", ".options fs_uicfirst=0\n.end"),
    );
    assert_eq!(off.code, 0, "{}", off.stderr);
    let lt = meas_in(lt_log.iter().copied(), "ipk").unwrap();
    let ipk = meas_in(off.log.lines(), "ipk").unwrap();
    assert!(ipk < 0.5 * lt, "fs_uicfirst=0 ipk {ipk} LTspice {lt}");
    let on = run_text(
        "tg_uic_rc_spike_on",
        &text.replace(".end", ".options fs_uicfirst=1\n.end"),
    );
    assert_eq!(on.code, 0, "{}", on.stderr);
    for key in ["ipk", "vend", "qin"] {
        let a = meas_in(out.log.lines(), key).unwrap();
        let b = meas_in(on.log.lines(), key).unwrap();
        assert_eq!(
            a.to_bits(),
            b.to_bits(),
            "{key}: default {a} fs_uicfirst=1 {b}"
        );
    }
}

/// (public `tests/decks/step/dcap_uic.net`; LTspice 17.2.4 fixture
/// devprobe/dcap_uic): a DC source into antiparallel clamp diodes under `uic`;
/// the junction-charge current peaks at LTspice's second point (20 ps). With LTspice's first
/// step after `uic` (the default) our `ipk` is LTspice's (2.49047e-4 vs 2.49041e-4);
/// `fs_uicfirst=0` (FSSPEC-1's first step) gives 1.338e-4.
#[test]
fn uic_first_step_resolves_the_junction_charge_peak_like_ltspice() {
    let deck = root().join("tests/decks/step/dcap_uic.net");
    let Some(text) = fs_spec::read_test_input(deck) else {
        return;
    };
    let p = root().join("tests/fixtures/ltspice/devprobe/dcap_uic.json");
    let Some(fx) = fs_spec::read_test_input(p) else {
        return;
    };
    let v: serde_json::Value = serde_json::from_str(&fx.replace("NaN", "null")).unwrap();
    let lt_log: Vec<&str> = v["log"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|s| s.as_str())
        .collect();
    let lt = meas_in(lt_log.iter().copied(), "ipk").expect("LT ipk");
    let out = run_text("dcap_uic", &text);
    assert_eq!(out.code, 0, "{}", out.stderr);
    let ipk = meas_in(out.log.lines(), "ipk").unwrap_or_else(|| panic!("ipk:\n{}", out.log));
    assert!((ipk - lt).abs() <= 1e-3 * lt, "ipk ours {ipk} LTspice {lt}");
    let old = run_text(
        "dcap_uic_off",
        &text.replace(".end", ".options fs_uicfirst=0\n.end"),
    );
    let ipk0 = meas_in(old.log.lines(), "ipk").unwrap();
    assert!(ipk0 < 0.7 * lt, "fs_uicfirst=0 ipk {ipk0} LTspice {lt}");
}
