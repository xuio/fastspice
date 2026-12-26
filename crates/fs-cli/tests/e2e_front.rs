//! Front-end fixes end to end: `fastspice -b` on the probes
//! `tests/decks/front/fe/*.net` against LTspice 17.2.4 (`tests/fixtures/ltspice/front/fe/`):
//! the analysis LTspice runs for several analysis cards, operating points of the decks with
//! `$` comments, node groups, numeric model names, table sources and `.lib` files, and the
//! columns `.print` saves. Skips when the decks are not present (nix build without `tests/`).

mod common;
use fs_spec::OutputTimeout as _;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    log: String,
    raw: Option<RawFile>,
}

/// Run `fastspice -b` on `name` in a fresh copy of the probe directory (decks include
/// library files next to them).
fn run(name: &str) -> Option<Run> {
    run_in("fe", name)
}

/// [`run`] on a deck of `tests/decks/front/<sub>`.
fn run_in(sub: &str, name: &str) -> Option<Run> {
    let src = root().join("tests/decks/front").join(sub);
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-front-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    for e in std::fs::read_dir(&src).unwrap().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if !n.ends_with(".net") || n == format!("{name}.net") {
            std::fs::copy(e.path(), dir.join(&n)).unwrap();
        }
    }
    let deck = dir.join(format!("{name}.net"));
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log,
        raw,
    })
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn lt_log(name: &str) -> String {
    lt_log_in("fe", name)
}

fn lt_log_in(sub: &str, name: &str) -> String {
    let p = root().join(format!("tests/fixtures/ltspice/front/{sub}/{name}.log"));
    fs_out::log::decode_log(&std::fs::read(p).unwrap())
}

/// `name: ...=<value> ...` of a `.meas` result line.
fn meas(log: &str, name: &str) -> Option<f64> {
    let l = log.lines().find(|l| l.starts_with(&format!("{name}: ")))?;
    let v = l.split('=').nth(1)?.split_whitespace().next()?;
    v.parse().ok()
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Worst |ours - LTspice| at LTspice's points (ours interpolated), relative to LTspice's span.
fn tran_err(ours: &Plot, lt: &Plot, col: &str) -> f64 {
    let (xs, ys) = (ours.x(), real(ours, col));
    let (lx, ly) = (lt.x(), real(lt, col));
    let span = ly.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
        - ly.iter().cloned().fold(f64::INFINITY, fs_spec::fmin)
        + 1e-12;
    let mut worst = 0.0f64;
    for (&t, &y) in lx.iter().zip(ly) {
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

/// Vector names, lower case, without the ones the output conventions treat
/// differently from LTspice on purpose: subcircuit pin currents `Ix(..)` and MOSFET terminal
/// currents other than `Id` (not produced), subcircuit-internal vectors (`x1.m`; LTspice
/// leaves them out of these raws).
fn names(p: &Plot) -> BTreeSet<String> {
    p.names
        .iter()
        .map(|n| n.to_lowercase())
        .filter(|n| {
            !n.starts_with("ix(")
                && !n.starts_with("ig(")
                && !n.starts_with("is(")
                && !n.starts_with("ib(")
                && !n.contains(['.', ':'])
        })
        .collect()
}

/// Item 1 (the silent wrong result): `.op` with `.tran` runs the transient, like LTspice, in
/// either order; the result equals the deck without `.op`.
#[test]
fn op_with_tran_runs_the_transient() {
    let Some(base) = run("an_e2e_tran") else {
        eprintln!("skip: decks not present");
        return;
    };
    assert_eq!(base.code, 0, "{}", base.stderr);
    let base_raw = base.raw.expect("raw");
    for name in ["an_e2e_op_tran", "an_e2e_tran_op", "an_e2e_tran"] {
        let r = run(name).unwrap();
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let raw = r.raw.expect("raw");
        let p = &raw.plots[0];
        assert_eq!(p.kind, AnalysisKind::Tran, "{name}");
        let lt = lt_raw(name);
        for col in ["v(a)", "v(b)"] {
            let e = tran_err(p, &lt.plots[0], col);
            assert!(e < 1e-4, "{name} {col}: {e:e}");
        }
        let lt_log = lt_log(name);
        for m in ["vmax", "bavg", "bmax"] {
            let (o, l) = (meas(&r.log, m), meas(&lt_log, m));
            let (Some(o), Some(l)) = (o, l) else {
                panic!("{name} {m}: ours {o:?} LTspice {l:?}\n{}", r.log);
            };
            assert!(
                (o - l).abs() <= 1e-5 * fs_spec::fmax(l.abs(), 1e-3),
                "{name} {m}: {o} vs {l}"
            );
        }
        // identical to the deck without .op
        assert_eq!(p.x(), base_raw.plots[0].x(), "{name}");
        for col in ["v(a)", "v(b)", "i(r1)"] {
            assert_eq!(real(p, col), real(&base_raw.plots[0], col), "{name} {col}");
        }
    }
    // the reported repro (default compression in LTspice: our .meas sees every point, so only
    // close): the transient runs and the .meas succeeds
    let r = run("an_user_repro").unwrap();
    assert_eq!(r.code, 0, "{}", r.stderr);
    let (o, l) = (
        meas(&r.log, "vmax").expect("vmax"),
        meas(&lt_log("an_user_repro"), "vmax").unwrap(),
    );
    assert!((o - l).abs() < 2e-3, "{o} vs {l}");
}

/// Two non-`.op` analysis cards: LTspice stops ("Previous analysis already found"); we decline.
#[test]
fn two_analyses_decline() {
    for name in [
        "an_tran_tran1",
        "an_tran_op_tran1",
        "an_ac_tran",
        "an_tran_dc",
    ] {
        let Some(r) = run(name) else { return };
        assert!(
            lt_log(name).contains("Previous analysis already found"),
            "{name}"
        );
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(
            r.stderr.contains("lt:analysis:multiple"),
            "{name}: {}",
            r.stderr
        );
    }
}

/// Operating points of the probes for `$` comments, node groups, numeric model names, table
/// sources and library files: every LTspice vector (but subcircuit pin currents) exists in
/// ours and agrees.
#[test]
fn operating_points_match_ltspice() {
    const OP: &[&str] = &[
        "an_op_only",
        "an_op_op",
        "dl_alone",
        "dl_b",
        "dl_cont",
        "dl_cont2",
        "dl_dot",
        "dl_e",
        "dl_g",
        "dl_inc",
        "dl_incp",
        "dl_inline_sp",
        "dl_inline_sp2",
        "dl_inline_tab",
        "dl_lead",
        "dl_model",
        "dl_node",
        "dl_param",
        "dl_semi",
        "dl_tab_after",
        "dl_tok",
        "enc_cdn_plain",
        "gt_e5",
        "gt_g5",
        "gt_g5eq",
        "gt_g5out",
        "gt_g5sp",
        "gt_gexpr",
        "gt_g5_below",
        // unsorted tables, read as written
        "gt_g5rev",
        "gt_g5_nonmono",
        "gt_g5_dup",
        "gt_b_rev",
        "gt_ps_rev",
        "lb_lib_elem",
        "lb_inc_elem",
        "lb_lib_func",
        "lb_lib_param",
        "lb_lib_nested",
        "lb_lib_xinst",
        "lb_lib_tran",
        "lb_d_global",
        "mn_d",
        "mn_d_area",
        "mn_d_ideal",
        "mn_d_kv",
        "mn_m_nmos",
        "mn_m_vd3",
        "mn_m_vd4",
        "mn_r",
        "mn_s",
        "mn_w",
        "np_d",
        "np_e",
        "np_e_out",
        "np_e_paren1",
        "np_e_sp",
        "np_e_sp2",
        "np_g",
        "np_poly1",
        "np_poly_bare",
        "np_poly_comma",
        "np_poly_e",
        "np_poly_g",
        "np_poly_mix",
        "np_r",
        "np_s",
        "pr_print_op",
        "mn_r_model",
        "mn_r_tabs",
        "mn_r_tc",
        "mn_r_tabs_tc",
        "mn_r_rtc",
        "mn_r_temp_tc",
        "mn_r_temp",
        "mn_r_type_r",
        "mn_r_inst_tc",
        "mn_r_frac",
    ];
    let mut bad = vec![];
    for &name in OP {
        let Some(r) = run(name) else { return };
        if r.code != 0 {
            bad.push(format!("{name}: exit {} {}", r.code, r.stderr));
            continue;
        }
        let ours = &r.raw.as_ref().expect("raw").plots[0];
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        assert_eq!(ours.kind, AnalysisKind::Op, "{name}");
        for n in names(lt) {
            let Some(Column::Real(o)) = ours.column(&n) else {
                bad.push(format!("{name}: no {n} (have {:?})", ours.names));
                continue;
            };
            let l = real(lt, &n)[0];
            let o = o[0];
            // Newton's stopping point (reltol 1e-3) differs slightly for nonlinear devices
            if (o - l).abs() > 1e-4 * l.abs() + 1e-12 {
                bad.push(format!("{name} {n}: {o} vs LTspice {l}"));
            }
        }
        // nothing LTspice does not have (an element of a .lib file read as a card, ...)
        let extra: Vec<String> = names(ours).difference(&names(lt)).cloned().collect();
        if !extra.is_empty() {
            bad.push(format!("{name}: extra vectors {extra:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `C n1 n2 model value`: C = value times the model's C (RC charge at 1 us, tau 2 us).
#[test]
fn capacitor_model_scales() {
    let Some(r) = run("mn_c_model3") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let (o, l) = (
        meas(&r.log, "x").expect("x"),
        meas(&lt_log("mn_c_model3"), "x").unwrap(),
    );
    assert!((o - l).abs() < 1e-3 * l, "{o} vs {l}");
}

/// A `.param` named `time` or `temp` (W6): the B source reads the `.param` (5) in both
/// decks; `.meas param time` is the last time point (1e-6, the axis shadows the `.param`),
/// `.meas param temp` the `.param` (5, not the circuit temperature 27). LTspice 17.2.4 logs
/// `tests/fixtures/ltspice/front/parity/shd_{time,temp}.log`.
#[test]
fn meas_time_and_temp_against_same_named_params() {
    for name in ["shd_time", "shd_temp"] {
        let Some(r) = run_in("parity", name) else {
            return;
        };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let lt = lt_log_in("parity", name);
        for m in ["mb", "mp"] {
            let (o, l) = (
                meas(&r.log, m).unwrap_or_else(|| panic!("{name} {m}: {}", r.log)),
                meas(&lt, m).unwrap(),
            );
            assert!(
                (o - l).abs() <= 1e-12 * l.abs(),
                "{name} {m}: {o} vs LTspice {l}"
            );
        }
    }
}

/// `.print` saves like `.save`: our raw has exactly LTspice's vectors.
#[test]
fn print_columns_match_ltspice() {
    const PR: &[&str] = &[
        "pr_print",
        "pr_print_bare",
        "pr_ac",
        "pr_dc",
        "pr_diff",
        "pr_comma",
        "pr_two",
        "pr_save",
        "pr_unres",
        "pr_ib",
        "pr_sv",
        // save V(a,b)
        "pr_sv_diff",
        "pr_sv_diff_sp",
        "pr_sv_diff_gnd",
        "pr_ref",
        "pr_plot",
        "pr_print_op",
        "lb_d_save",
        "lb_i_save",
        "pr_kv",
        "pr_prec",
        "pr_file",
        "pr_vm_mix",
        "pr_vr_mix",
        "pr_all",
        "pr_neg",
        "pr_colon",
        "pr_word",
    ];
    for &name in PR {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = &r.raw.as_ref().expect("raw").plots[0];
        let lt = lt_raw(name);
        assert_eq!(names(ours), names(&lt.plots[0]), "{name}");
    }
}

/// `.print ac` with `IM(V1)`/`IP`/`IR`/`II`/`IDB` items (of a source, a resistor and a
/// BJT), a `*` comment inside the continuation and `{ir(v1)...}` expressions runs; LTspice
/// 17.2.4 saves only `I(V1)` of them (probe decks p1/p3/p5, and fixture fe/pr_im_ac: raw vars
/// `frequency I(V1)`), so the complex-part forms are ignored with a Warning, not declined.
#[test]
fn print_complex_part_currents_are_ignored() {
    let Some(r) = run("pr_im_ac") else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let n = names(&r.raw.as_ref().expect("raw").plots[0]);
    assert!(n.contains("i(v1)"), "{n:?}");
    assert_eq!(n, names(&lt_raw("pr_im_ac").plots[0]));
}

/// `.save v(a:b)` (LTspice 17.2.4 probes `save_colon_*`): the name read literally
/// (a node named `a:b`) wins over the hierarchical reading (node `b` of `Xa`) when both exist;
/// either alone is saved. The single saved vector has LTspice's value (1 V literal, 1.5 V
/// subcircuit); the column names of the hierarchical cases differ by design.
#[test]
fn save_colon_literal_first() {
    for name in [
        "save_colon_both",
        "save_colon_hier",
        "save_colon_lit",
        "save_colon_x1",
    ] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = &r.raw.as_ref().expect("raw").plots[0];
        let lt = &lt_raw(name).plots[0];
        assert_eq!(ours.cols.len(), 1, "{name}: {:?}", ours.names);
        assert_eq!(lt.cols.len(), 1, "{name}: {:?}", lt.names);
        let (Column::Real(o), Column::Real(l)) = (&ours.cols[0], &lt.cols[0]) else {
            panic!("{name}: real columns expected");
        };
        assert!(
            (o[0] - l[0]).abs() <= 1e-12 * l[0].abs(),
            "{name}: {o:?} vs {l:?}"
        );
        if name.ends_with("both") || name.ends_with("lit") {
            assert_eq!(
                ours.names[0].to_lowercase(),
                lt.names[0].to_lowercase(),
                "{name}"
            );
        }
    }
}

/// `.step param temp` sets a parameter only, `.step temp` the circuit temperature
/// (fs-front step.rs module docs): every stepped `.meas` of both decks within 1e-5 of
/// LTspice (the diode, the resistor TC and MOS1 stay at 27 °C under `.step param temp`, where
/// 400 °C would make MOS1's phi negative; `{temp}` in an expression is the stepped value).
#[test]
fn step_param_temp_is_not_the_temperature() {
    use fs_out::log::{LogValue, parse_log};
    use fs_out::meas::Num;
    for name in ["step_param_temp", "step_temp_ref"] {
        let Some(r) = run(name) else {
            eprintln!("skip: decks not present");
            return;
        };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let (ours, lt) = (parse_log(&r.log), parse_log(&lt_log(name)));
        for m in ["idd", "id1", "ir", "ip"] {
            let (Some(LogValue::Steps(o)), Some(LogValue::Steps(l))) = (ours.get(m), lt.get(m))
            else {
                panic!(
                    "{name} {m}: stepped results missing: ours {:?}",
                    ours.get(m)
                );
            };
            assert_eq!(o.len(), 2, "{name} {m}");
            assert_eq!(o.len(), l.len(), "{name} {m}");
            for (k, (a, b)) in o.iter().zip(l).enumerate() {
                let (Some(Num::R(a)), Some(Num::R(b))) = (a, b) else {
                    panic!("{name} {m} step {k}: ours {a:?} LTspice {b:?}");
                };
                assert!(
                    (a - b).abs() <= 1e-5 * b.abs(),
                    "{name} {m} step {k}: ours {a} LTspice {b}"
                );
            }
        }
    }
}

/// `atanh` leaves the logarithm where `|x| > x_c =
/// fl(1 - exp(-15))` for LTspice's linear branch `sign(x)*(|x| - x_c)*K` (`.param`, `.meas` and B
/// source alike). Deck `tests/decks/front/atanh/atanh_c.net` straddles `x_c` on both signs;
/// LTspice 17.2.4 fixture `tests/fixtures/ltspice/front/atanh/atanh_c.{log,raw}` (12 digits
/// printed; we print `.meas` with 6, so those compare at 1e-5 and the B source's `V(y)` from the
/// raw at 1e-10).
/// Before the fix `m3`/`m4`/`m6`/`mb` were the logarithm (7.85 instead of 5e-7).
#[test]
fn atanh_linear_branch_matches_ltspice() {
    let Some(r) = run_in("atanh", "atanh_c") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let lt = lt_log_in("atanh", "atanh_c");
    let mut bad = vec![];
    for m in ["m1", "m2", "m3", "m4", "m5", "m6", "m7", "m8", "m9", "mb"] {
        let b = meas(&lt, m).unwrap_or_else(|| panic!("LTspice {m}"));
        match meas(&r.log, m) {
            Some(a) if (a - b).abs() <= 1e-5 * b.abs() => {}
            a => bad.push(format!("{m}: ours {a:?} LTspice {b:e}")),
        }
    }
    let (o, l) = (r.raw.expect("our raw"), {
        let p = root().join("tests/fixtures/ltspice/front/atanh/atanh_c.raw");
        read_raw(&std::fs::read(&p).expect("LTspice raw")).expect("LTspice raw")
    });
    let (a, b) = (real(&o.plots[0], "v(y)")[0], real(&l.plots[0], "v(y)")[0]);
    if (a - b).abs() > 1e-10 * b.abs() {
        bad.push(format!("v(y): ours {a:e} LTspice {b:e}"));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// (option a): `.options ptrantau=<x>` runs instead of declining,
/// with a loud warning that it is ignored (fastspice's pseudo transient holds the sources); the
/// output equals the same deck without the option, bit for bit.
#[test]
fn ptrantau_is_accepted_and_ignored_loudly() {
    let Some(base) = run_in("ptrantau", "ptrantau_none") else {
        eprintln!("skip: decks not present");
        return;
    };
    assert_eq!(base.code, 0, "{}", base.stderr);
    let r = run_in("ptrantau", "ptrantau_set").unwrap();
    assert_eq!(r.code, 0, "{}", r.stderr);
    let all = format!("{}\n{}", r.stderr, r.log);
    assert!(all.contains("ptrantau is IGNORED"), "no warning:\n{all}");
    assert!(
        !base.stderr.contains("ptrantau is IGNORED") && !base.log.contains("ptrantau is IGNORED")
    );
    let (p, q) = (
        &r.raw.expect("raw").plots[0],
        &base.raw.expect("raw").plots[0],
    );
    assert_eq!(p.names, q.names);
    assert_eq!(p.x(), q.x());
    for col in p.names.iter().skip(1) {
        let c = col.to_lowercase();
        assert_eq!(real(p, &c), real(q, &c), "{col}");
    }
}

/// `.subckt`/`X` parameter values written with blanks are read like LTspice 17.2.4
/// (`tests/fixtures/ltspice/front/fe2/parse/subckt_param_blank.log`): a bare token continues the
/// value (`P=2 + 3`), a token starting with `*` ends the list (`PkZ=94.2 * {L} *1e6` is 94.2),
/// with a warning naming the ignored tokens.
#[test]
fn subckt_param_values_with_blanks_match_ltspice() {
    let Some(r) = run_in("fe2/parse", "subckt_param_blank") else {
        return;
    };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let lt = lt_log_in("fe2/parse", "subckt_param_blank");
    for i in 1..=18 {
        let m = format!("r{i}");
        let (o, l) = (
            meas(&r.log, &m).unwrap_or_else(|| panic!("{m}: {}", r.log)),
            meas(&lt, &m).unwrap_or_else(|| panic!("LTspice {m}")),
        );
        assert!((o - l).abs() <= 1e-9 * l.abs(), "{m}: {o} vs LTspice {l}");
    }
    let said = format!("{}\n{}", r.stderr, r.log);
    assert!(said.contains("`* {L} *1e6` ignored"), "{said}");
    assert!(said.contains("x7: `* 3` ignored"), "{said}");
}
