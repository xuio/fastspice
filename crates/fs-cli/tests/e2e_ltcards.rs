//! Keys and cards of LTspice's example circuits that were declined up to 1.0.5. Decks
//! `tests/decks/ltcards/`, LTspice 17.2.4 runs `tests/fixtures/ltspice/ltcards/`. Skips when
//! the decks are not present.

mod common;
use fs_out::plot::{AnalysisKind, Column, Plot};
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run the deck text; returns (stderr, the plot), the plot only of a run that ended well.
fn run_text(tag: &str, deck: &[u8], check: bool) -> (String, Option<Plot>) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-ltcards-{tag}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{tag}.net"));
    std::fs::write(&path, deck).unwrap();
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
    c.arg("-b");
    if check {
        c.arg("--mode").arg("check");
    }
    let out = c.arg(&path).output_timeout().expect("spawn fastspice");
    let err = String::from_utf8_lossy(&out.stderr).into_owned()
        + &std::fs::read_to_string(path.with_extension("log")).unwrap_or_default();
    let plot = out.status.success().then(|| {
        let raw = std::fs::read(path.with_extension("raw")).unwrap();
        fs_out::raw::read_raw(&raw)
            .expect("our raw")
            .plots
            .remove(0)
    });
    std::fs::remove_dir_all(&dir).ok();
    (err, plot)
}

/// Run deck `name`; None when the deck is missing.
fn run(name: &str) -> Option<(String, Plot)> {
    let src = root().join(format!("tests/decks/ltcards/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let (err, plot) = run_text(name, &std::fs::read(&src).unwrap(), false);
    let plot = plot.unwrap_or_else(|| panic!("{name}: {err}"));
    Some((err, plot))
}

fn real<'a>(p: &'a Plot, name: &str) -> &'a [f64] {
    match p.column(name) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real vector {name}"),
    }
}

/// Worst deviation of deck `name` from its LTspice run over LTspice's vectors that `keep`
/// accepts: `|a-b| / (|b| + floor)` point by point; in a transient the distance of LTspice's
/// value from the range ours covers in `[t - dt, t + dt]`, relative to the vector's span.
fn lt_dev(name: &str, floor: f64, dt: f64, keep: &dyn Fn(&str, f64) -> bool) -> f64 {
    let Some((_, o)) = run(name) else { return 0.0 };
    let lt = std::fs::read(root().join(format!("tests/fixtures/ltspice/ltcards/{name}.raw")));
    let lt = fs_out::raw::read_raw(&lt.expect("LTspice fixture")).expect("LTspice raw");
    let l = &lt.plots[0];
    assert_eq!(o.kind, l.kind, "{name}: analysis");
    let first = usize::from(l.kind != AnalysisKind::Op);
    let (mut worst, mut at, mut compared) = (0.0f64, String::new(), 0);
    for (j, n) in l.names.iter().enumerate().skip(first) {
        let low = n.to_lowercase();
        let Some(oc) = o.column(&low) else {
            assert!(!keep(&low, f64::NAN), "{name}: no {low} in ours");
            continue;
        };
        let mut put = |e: f64, x: f64| {
            compared += 1;
            if e.is_nan() || e > worst {
                worst = e;
                at = format!("{low} at {x:e}");
            }
        };
        match (&l.cols[j], oc) {
            (Column::Real(b), Column::Real(a)) if l.kind == AnalysisKind::Tran => {
                let lo = b.iter().fold(f64::INFINITY, |m, &v| fs_spec::fmin(m, v));
                let hi = b
                    .iter()
                    .fold(f64::NEG_INFINITY, |m, &v| fs_spec::fmax(m, v));
                let ox = o.x();
                for (k, &t) in l.x().iter().enumerate() {
                    if !keep(&low, t) {
                        continue;
                    }
                    let ends = [common::interp(ox, a, t - dt), common::interp(ox, a, t + dt)];
                    let (mut ylo, mut yhi) = (f64::INFINITY, f64::NEG_INFINITY);
                    let inside = ox.iter().zip(a.iter());
                    let inside = inside.filter(|(x, _)| (t - dt..=t + dt).contains(*x));
                    for v in inside.map(|(_, v)| *v).chain(ends) {
                        ylo = fs_spec::fmin(ylo, v);
                        yhi = fs_spec::fmax(yhi, v);
                    }
                    let d = fs_spec::fmax(fs_spec::fmax(ylo - b[k], b[k] - yhi), 0.0);
                    put(d / (hi - lo + floor), t);
                }
            }
            (Column::Real(b), Column::Real(a)) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    let x = if first == 1 { l.x()[k] } else { 0.0 };
                    if keep(&low, x) {
                        put(common::rel(a[k], b[k], floor), x);
                    }
                }
            }
            (Column::Complex(b), Column::Complex(a)) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    if keep(&low, l.x()[k]) {
                        put(a[k].sub(b[k]).abs() / (b[k].abs() + floor), l.x()[k]);
                    }
                }
            }
            _ => panic!("{name}: {low} column types differ"),
        }
    }
    println!("{name}: worst {worst:.2e} ({at}), {compared} values");
    assert!(compared > 0, "{name}: nothing compared");
    worst
}

#[track_caller]
fn lt_close(name: &str, floor: f64, tol: f64) {
    let e = lt_dev(name, floor, 0.0, &|_, _| true);
    assert!(e <= tol, "{name}: {e:e} > {tol:e}");
}

/// Pin voltages of A-device decks only (`V(q0)`, ...), with an edge tolerance.
#[track_caller]
fn lt_edges(name: &str, dt: f64, tol: f64) {
    let e = lt_dev(name, 1e-9, dt, &|n, _| n.starts_with("v("));
    assert!(e <= tol, "{name}: {e:e} > {tol:e}");
}

#[test]
fn softstart_card() {
    for n in ["ss_def", "ss_card", "ss_bare"] {
        lt_close(n, 1e-12, 1e-9);
    }
    let bad = b"* t\n.param x=1\nV1 a 0 {softstart(.1,1)}\nR1 a 0 1\n.softstart {x}\n.op\n.end\n";
    let (err, plot) = run_text("ss_bad", bad, false);
    assert!(plot.is_none() && err.contains("softstart"), "{err}");
    // where it cannot stand: the message names the place
    for (tag, card, place) in [
        (
            "ss_r",
            "R2 a 0 {softstart(1k,2k)}",
            "in the value of a resistor",
        ),
        (
            "ss_e",
            "E1 b 0 VALUE={softstart(1,2)}",
            "in a controlled source",
        ),
        ("ss_b", "B1 b 0 V=softstart(1,2)", "in a B source"),
    ] {
        let t = format!("* t\nV1 a 0 1\nR1 a 0 1k\n{card}\n.op\n.end\n");
        let (err, plot) = run_text(tag, t.as_bytes(), false);
        assert!(plot.is_none() && err.contains(place), "{tag}: {err}");
        assert_eq!(err.contains("in a B source"), tag == "ss_b", "{err}");
    }
}

#[test]
fn smallsig() {
    lt_close("sm_op", 1e-12, 1e-9);
    lt_close("sm_ac", 1e-12, 1e-9);
    let e = lt_dev("sm_tran", 1e-9, 20e-9, &|_, _| true);
    assert!(e <= 2e-3, "{e:e}");
}

#[test]
fn section_sign_names() {
    lt_close("sec_top", 1e-12, 1e-9);
    // columns `I(Foo)`, `Id(Tr)`; `.save` and `.meas` read the short name
    // (constant voltages and currents: the deviation is relative to 1 mV, 1 mA;
    // LTspice's first point is 1.1 uV off its own later points)
    let e = lt_dev("sec_names", 1e-3, 0.0, &|_, _| true);
    assert!(e <= 2e-3, "{e:e}");
    let e = lt_dev("sec_save", 1e-3, 0.0, &|_, _| true);
    assert!(e <= 1e-3, "{e:e}");
    if let Some((log, p)) = run("sec_save") {
        assert_eq!(p.names, ["time", "V(1)", "Id(Tr)", "I(Foo)", "I(Rbar)"]);
        let log = log.replace('\0', "").to_lowercase();
        assert!(log.contains("a1: avg(i(foo))=0.001"), "{log}");
    }
    if let Some((err, p)) = run("sec_sub") {
        assert!(err.contains("section-name-in-subckt"), "{err}");
        assert!((real(&p, "v(o)")[0] - 1.0).abs() < 1e-9);
    }
}

#[test]
fn model_card_spellings() {
    lt_close("mp_noeq", 1e-9, 1e-5);
}

#[test]
fn ideal_diode_with_junction_keys() {
    lt_close("id_mixed", 1e-9, 1e-5);
}

#[test]
fn quasimod_temperature() {
    lt_close("bjt_qmod", 1e-9, 1e-5);
    // RCO and QCO scale with the instance area
    lt_close("bjt_rco_area", 1e-9, 1e-5);
    lt_close("bjt_rco_area_ac", 1e-9, 1e-5);
}

/// The whole deck is in saturation (LTspice keeps a stale current outside it).
#[test]
fn jfet_ionization() {
    lt_close("jf_ion", 1e-9, 1e-5);
    if let Some((err, _)) = run("jf_ion") {
        assert!(err.contains("saturation only"), "{err}");
    }
    // the AC matrix has no slopes of that current (LTspice 17.2.4, fixture devprobe/j_ac.json,
    // 1 Hz: Id = 2.2297919193544425e-3, Ig = 6.6e-12 per volt at the gate)
    let src = root().join("tests/decks/devprobe/j_ac.net");
    if !fs_spec::test_input(&src) {
        return;
    }
    let (err, p) = run_text("j_ac", &std::fs::read(&src).unwrap(), false);
    let p = p.unwrap_or_else(|| panic!("{err}"));
    let at = |n: &str| match p.column(n) {
        Some(Column::Complex(v)) => v[0].re,
        _ => panic!("no {n}"),
    };
    let (id, ig) = (at("id(jc1g)"), at("ig(jc1g)"));
    assert!((id / 2.2297919193544425e-3 - 1.0).abs() < 1e-4, "{id:e}");
    assert!(ig.abs() < 1e-10, "{ig:e}");
}

#[test]
fn vdmos_cgso_and_thermal_keys() {
    lt_close("vd_cgso", 1e-9, 1e-5);
    lt_close("vd_thermal", 1e-9, 1e-5);
}

#[test]
fn ota_infinite_clamps() {
    lt_close("ota_lim", 1e-6, 1e-5);
}

#[test]
fn expressions_and_sources() {
    lt_close("lap_ne", 1e-9, 1e-6);
    lt_close("fh_value", 1e-12, 1e-9);
    let e = lt_dev("ic_unknown", 1e-9, 5e-9, &|_, _| true);
    assert!(e <= 2e-3, "{e:e}");
}

#[test]
fn adevice_keys() {
    lt_edges("ad_flags", 20e-9, 2e-3);
    lt_edges("ad_linear", 20e-9, 1e-2);
    lt_edges("ad_vhneg", 20e-9, 2e-3);
    lt_edges("ad_div1clk", 20e-9, 2e-3);
}

/// T0 = T1 on the decks with new device equations.
#[test]
fn check_mode() {
    for n in [
        "jf_ion",
        "bjt_qmod",
        "id_mixed",
        "vd_cgso",
        "ad_div1clk",
        "ad_flags",
    ] {
        let src = root().join(format!("tests/decks/ltcards/{n}.net"));
        if !fs_spec::test_input(&src) {
            return;
        }
        let (err, p) = run_text(&format!("{n}_check"), &std::fs::read(&src).unwrap(), true);
        assert!(p.is_some(), "{n}: {err}");
    }
}

/// `rand`, `random`, `white` and COUNTER `pseudo`: the shape LTspice has, the numbers of
/// `fs_ir::rnd`, a notice, and the same values in check mode.
#[test]
fn random_numbers() {
    let deck = b"* t\nV1 t 0 0\nB1 a 0 V=rand(V(t))\nB2 b 0 V=random(V(t))\nB3 c 0 V=white(V(t))\n\
                 R1 t 0 1\n.dc V1 -2 40 .0625\n.options numdgt=15\n.end\n";
    let (err, p) = run_text("rnd", deck, false);
    let p = p.unwrap_or_else(|| panic!("{err}"));
    assert!(
        err.contains("rand(): the random numbers are fastspice's own"),
        "{err}"
    );
    let u = |n: f64| fs_ir::rnd::unit(n);
    let s = |t: f64| t * t * (3.0 - 2.0 * t);
    let (a, b, c) = (real(&p, "v(a)"), real(&p, "v(b)"), real(&p, "v(c)"));
    for (k, &x) in p.x().iter().enumerate() {
        let n = x.floor();
        let (u0, u1, f) = (u(n), u(n + 1.0), x - n);
        let g = ((f - 0.125) / 0.75).clamp(0.0, 1.0);
        assert!((a[k] - u0).abs() < 1e-12, "rand({x}) {} {u0}", a[k]);
        assert!(
            (b[k] - (u0 + (u1 - u0) * s(g))).abs() < 1e-12,
            "random({x})"
        );
        assert!(
            (c[k] - (u0 + (u1 - u0) * s(f) - 0.5)).abs() < 1e-12,
            "white({x})"
        );
    }
    let (err, q) = run_text("rnd_check", deck, true);
    let q = q.unwrap_or_else(|| panic!("{err}"));
    assert_eq!(real(&q, "v(b)"), b, "check mode");
}

#[test]
fn counter_pseudo() {
    let deck = b"* t\nV1 t 0 PULSE(0 1 .5u 1n 1n .5u 1u)\nA1 t 0 0 0 a 0 0 0 COUNTER pseudo=3 \
                 Iout=1m cycles=1\nR1 a 0 1k\nA2 t 0 0 0 b 0 0 0 COUNTER pseudo=1 cycles=1\n\
                 R2 b 0 1k\n.tran 20u\n.end\n";
    let (err, p) = run_text("pseudo", deck, false);
    let p = p.unwrap_or_else(|| panic!("{err}"));
    assert!(err.contains("pseudo"), "{err}");
    let (x, a, b) = (p.x(), real(&p, "v(a)"), real(&p, "v(b)"));
    for k in 0..20 {
        // the rising edge number k + 1 is at 0.5 us + k us
        let edges = f64::from(k + 1);
        let v = common::interp(x, a, 0.8e-6 + f64::from(k) * 1e-6);
        let want = fs_ir::rnd::unit((edges / 3.0).floor());
        assert!((v - want).abs() < 1e-6, "after edge {edges}: {v} {want}");
    }
    assert!(b.iter().all(|v| v.abs() < 1e-9), "no Iout: no current");
    let (err, q) = run_text("pseudo_check", deck, true);
    assert_eq!(
        real(&q.unwrap_or_else(|| panic!("{err}")), "v(a)"),
        a,
        "check mode"
    );
}
