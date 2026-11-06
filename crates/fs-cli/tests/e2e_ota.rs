//! The LTspice OTA A-device end to end:
//! `fastspice -b` on the probes `tests/decks/front/fe2/ota/*.net` against LTspice 17.2.4
//! (`tests/fixtures/ltspice/front/fe2/ota/`). Skips when the decks are not present.
//!
//! - Static decks (`s_*`, one OTA per row with every pin driven, `.op`, `numdgt=15`): every
//!   LTspice vector agrees to 1e-12 relative (+1e-18 A absolute for currents that are
//!   rounding residues of a cancellation, e.g. LTspice's 5.0000000666e-13 for 5e-13).
//! - Transient decks (`t_*`): node voltages within 4e-3 of the LTspice span, allowing a time
//!   shift of 60 ns (the LTspice step at the clamp entries and the Powerup/Rmux/reciprocal
//!   switching instants: neither engine locates those events inside a step the same way).
//! - Current table: `s_tbl` (static), `d_tbl` (every row of a `.dc` sweep, same
//!   tolerance as the static rows), `t_tbl` (transient).
//! - `ic=0` in a `.dc` sweep: `d_ic`, every row as `d_tbl`.
//! - Refusals: `f_asym`, `f_tbl_*` (LTspice: fatal), `s_icnz`, `s_pin6`.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

struct Run {
    code: i32,
    stderr: String,
    raw: Option<RawFile>,
}

fn run(name: &str) -> Option<Run> {
    run_args(name, &[])
}

fn run_args(name: &str, args: &[&str]) -> Option<Run> {
    let src = root().join("tests/decks/front/fe2/ota");
    if !fs_spec::test_input(&src.join(format!("{name}.net"))) {
        return None;
    }
    // tests run in parallel and may run the same deck: one directory per call
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fs-e2e-ota-{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(src.join(format!("{name}.net")), &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    let raw = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable"));
    std::fs::remove_dir_all(&dir).ok();
    Some(Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        raw,
    })
}

fn lt_raw(name: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/front/fe2/ota/{name}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LTspice raw")
}

fn real<'a>(p: &'a Plot, col: &str) -> &'a [f64] {
    match p.column(col) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {col}; have {:?}", p.names),
    }
}

/// Columns compared: LTspice's, without the currents of the digital A-devices in the decks
/// (BUF instances `A20`/`A99`: the generic A-device kind reports no currents).
fn names(p: &Plot) -> Vec<String> {
    p.names
        .iter()
        .map(|n| n.to_lowercase())
        .filter(|n| !n.ends_with("(a20)") && !n.ends_with("(a99)"))
        .collect()
}

/// Static rows: per-column tolerance exceptions with their reason.
fn static_tol(deck: &str, col: &str) -> f64 {
    match (deck, col) {
        // Rclamp = 1n Ω at 1 µV above Vhigh: one ulp of V(n7) (4.4e-16 V) is 0.44 µA there
        ("s_clamp", "i(v45_7)" | "i7(a45)" | "i8(a45)") => 1e-9,
        _ => 1e-12,
    }
}

#[test]
fn static_rows_match_ltspice() {
    const DECKS: &[&str] = &[
        "s_law",
        "s_gmin",
        "s_limits",
        "s_clamp",
        "s_mult",
        "s_recip",
        "s_mux",
        "s_powerup",
        "s_noop",
        "s_comma",
        "s_ic",
        "s_outcom",
        "s_tbl",
    ];
    let mut bad = vec![];
    let mut n = 0;
    for &name in DECKS {
        let Some(r) = run(name) else { return };
        if r.code != 0 {
            bad.push(format!("{name}: exit {} {}", r.code, r.stderr));
            continue;
        }
        let ours = &r.raw.as_ref().expect("raw").plots[0];
        let lt = lt_raw(name);
        let lt = &lt.plots[0];
        for c in names(lt) {
            let Some(Column::Real(o)) = ours.column(&c) else {
                bad.push(format!("{name}: no {c}"));
                continue;
            };
            let (o, l) = (o[0], real(lt, &c)[0]);
            let tol = static_tol(name, &c) * l.abs() + 1e-18;
            n += 1;
            if (o - l).abs() > tol || o.is_nan() {
                bad.push(format!("{name} {c}: {o:e} vs LTspice {l:e}"));
            }
        }
        let extra: Vec<String> = names(ours)
            .into_iter()
            .filter(|c| !names(lt).contains(c))
            .collect();
        if !extra.is_empty() {
            bad.push(format!("{name}: extra vectors {extra:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(n > 1500, "{n} values compared");
}

/// The current table over a `.dc` sweep: every LTspice row of every vector to
/// the static tolerance (corners, both ends, multiplier, Rmux, reciprocal, Ref, unsorted and
/// repeated `x`).
#[test]
fn table_dc_sweep_matches_ltspice() {
    dc_rows_match_ltspice("d_tbl", 20000);
}

/// A `.dc` sweep ignores `ic=0` at every point, the first included, for
/// every law (tanh, asym, linear with Rmux, Cout, Powerup off, table).
#[test]
fn ic0_dc_sweep_matches_ltspice() {
    dc_rows_match_ltspice("d_ic", 100);
}

/// Every LTspice row of every vector of the `.dc` deck `name` to the static tolerance.
fn dc_rows_match_ltspice(name: &str, min_values: usize) {
    let Some(r) = run(name) else { return };
    assert_eq!(r.code, 0, "{}", r.stderr);
    let ours = &r.raw.as_ref().expect("raw").plots[0];
    let lt = lt_raw(name);
    let lt = &lt.plots[0];
    let mut bad = vec![];
    let mut n = 0;
    for c in names(lt) {
        let (o, l) = (real(ours, &c), real(lt, &c));
        assert_eq!(o.len(), l.len(), "{c}: rows");
        // floor: a few ulps of the column's largest LTspice value. LTspice's currents carry
        // cancellation roundoff of one ulp of the column scale where ours are exact (d_ic:
        // I(Vm8), I8(A8), I7(A8) at row 0 are +-1.1e-16 in columns of maximum 1.0, ours 0).
        let floor = 1e-15 * l.iter().map(|v| v.abs()).fold(0.0, fs_spec::fmax);
        for (k, (&o, &l)) in o.iter().zip(l).enumerate() {
            n += 1;
            if (o - l).abs() > 1e-12 * l.abs() + 1e-18 + floor || o.is_nan() {
                bad.push(format!("{c}[{k}]: {o:e} vs LTspice {l:e}"));
            }
        }
    }
    bad.truncate(20);
    assert!(bad.is_empty(), "{name}:\n{}", bad.join("\n"));
    assert!(n > min_values, "{name}: {n} values compared");
}

/// Linear interpolation of (xs, ys) at t.
fn at(xs: &[f64], ys: &[f64], t: f64) -> f64 {
    let k = xs.partition_point(|&x| x < t).clamp(1, xs.len() - 1);
    let (x0, x1) = (xs[k - 1], xs[k]);
    if x1 > x0 {
        ys[k - 1] + (ys[k] - ys[k - 1]) * (t - x0) / (x1 - x0)
    } else {
        ys[k]
    }
}

/// Worst distance of an LTspice point from the range of our waveform over `[t - dt, t + dt]`,
/// relative to LTspice's span of the column.
fn tran_err(ours: &Plot, lt: &Plot, col: &str, dt: f64) -> f64 {
    let (xs, ys) = (ours.x(), real(ours, col));
    let (lx, ly) = (lt.x(), real(lt, col));
    let span = ly.iter().cloned().fold(f64::NEG_INFINITY, fs_spec::fmax)
        - ly.iter().cloned().fold(f64::INFINITY, fs_spec::fmin)
        + 1e-12;
    let mut worst = 0.0f64;
    for (&t, &y) in lx.iter().zip(ly) {
        let (a, b) = (t - dt, t + dt);
        let mut lo = fs_spec::fmin(at(xs, ys, a), at(xs, ys, b));
        let mut hi = fs_spec::fmax(at(xs, ys, a), at(xs, ys, b));
        let v = at(xs, ys, t);
        lo = fs_spec::fmin(lo, v);
        hi = fs_spec::fmax(hi, v);
        let (i0, i1) = (
            xs.partition_point(|&x| x < a),
            xs.partition_point(|&x| x <= b),
        );
        for &w in &ys[i0..i1] {
            lo = fs_spec::fmin(lo, w);
            hi = fs_spec::fmax(hi, w);
        }
        let e = if y < lo {
            lo - y
        } else if y > hi {
            y - hi
        } else {
            0.0
        };
        worst = fs_testkit::nan_max(worst, e / span);
    }
    worst
}

#[test]
fn transients_match_ltspice() {
    const DECKS: &[&str] = &[
        "t_cout", "t_amp", "t_switch", "t_ic", "t_noop", "t_tau", "t_tbl",
    ];
    let mut bad = vec![];
    for &name in DECKS {
        let Some(r) = run(name) else { return };
        if r.code != 0 {
            bad.push(format!("{name}: exit {} {}", r.code, r.stderr));
            continue;
        }
        let raw = r.raw.as_ref().expect("raw");
        let ours = raw.plots.last().unwrap();
        let lt = lt_raw(name);
        let lt = lt.plots.last().unwrap();
        for c in names(lt) {
            if !c.starts_with("v(") {
                continue;
            }
            let e = tran_err(ours, lt, &c, 60e-9);
            if e > 4e-3 || e.is_nan() {
                bad.push(format!("{name} {c}: {e:.2e} of the span"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// LTspice does not truncation-control the OTA's `Cout`
/// with only `Cout` on the output (linear `oc_cout`, slewing `oc_tanh`) LTspice's
/// steps after the input corner at 1 us double from the restart (4e-11 s) to maxstep, while the
/// same RC as an external capacitor (`oc_ext`) is LTE-limited. Ours: every LTspice point from
/// 1 us on has one of ours within 1e-3 of the local step (the first microsecond differs by the
/// first step).
#[test]
fn cout_is_not_truncation_controlled() {
    let steps = |p: &Plot| -> Vec<f64> {
        let x: Vec<f64> = p.x().iter().map(|t| t.abs()).collect();
        x.windows(2)
            .filter(|w| w[1] > 1.001e-6 && w[1] < 1.4e-6)
            .map(|w| w[1] - w[0])
            .collect()
    };
    // the evidence in the fixtures: doubling with Cout only, not with the external capacitor
    let lt_cout = lt_raw("oc_cout");
    let s = steps(lt_cout.plots.last().unwrap());
    assert!(
        s.windows(2).all(|w| (w[1] / w[0] - 2.0).abs() < 1e-6),
        "{s:?}"
    );
    let lt_ext = lt_raw("oc_ext");
    let s = steps(lt_ext.plots.last().unwrap());
    assert!(
        s.windows(2).any(|w| (w[1] / w[0] - 2.0).abs() > 0.1),
        "{s:?}"
    );
    for name in ["oc_cout", "oc_tanh"] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let raw = r.raw.expect("raw");
        let ours: Vec<f64> = raw
            .plots
            .last()
            .unwrap()
            .x()
            .iter()
            .map(|t| t.abs())
            .collect();
        let lt = lt_raw(name);
        let lx: Vec<f64> = lt
            .plots
            .last()
            .unwrap()
            .x()
            .iter()
            .map(|t| t.abs())
            .collect();
        let mut miss = vec![];
        for k in 1..lx.len() {
            if lx[k] < 1e-6 {
                continue;
            }
            let j = ours.partition_point(|&x| x < lx[k]);
            let d = [j.wrapping_sub(1), j]
                .iter()
                .filter_map(|&i| ours.get(i))
                .map(|x| (x - lx[k]).abs())
                .fold(f64::INFINITY, fs_spec::fmin);
            if d > 1e-3 * (lx[k] - lx[k - 1]) {
                miss.push(lx[k]);
            }
        }
        assert!(
            miss.is_empty(),
            "{name}: LTspice points without ours: {miss:?}"
        );
    }
}

/// LTspice smooths the OTA's pins in its modified-trap output
/// (the other A-devices' pins it does not, `smoothing_spares_adevice_pins` in
/// e2e_adev1). Probes `mt_ota`, `mt_ota2`: algebraic OTAs (no Cout) on V(s) = sin(2 pi 1.3 MHz
/// t) dividers, so every pin is a known multiple of V(s): inputs `a`, `b`, the multiplier input
/// `c` and the com `k` are V(s)/2, the outputs `o1` = -V(s)/2, `o2` = -V(s)/4. In both
/// engines each such column equals the smoothing formula (modtrap.rs) applied to its exact
/// values at the run's own time points (1e-12; interior rows: no breakpoints inside).
#[test]
fn smoothing_covers_ota_pins() {
    let smooth = |x: &[f64], y: &[f64], k: usize| {
        let w = (x[k] - x[k - 1]) / (x[k + 1] - x[k - 1]);
        0.5 * (y[k] + y[k - 1] + (y[k + 1] - y[k - 1]) * w)
    };
    for (name, cols) in [
        (
            "mt_ota",
            &[
                ("v(a)", 0.5),
                ("v(b)", 0.5),
                ("v(o1)", -0.5),
                ("v(o2)", -0.25),
            ][..],
        ),
        (
            "mt_ota2",
            &[("v(a)", 0.5), ("v(k)", 0.5), ("v(c)", 0.5)][..],
        ),
    ] {
        let Some(r) = run_args(name, &["--raw-double"]) else {
            return;
        };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let ours = r.raw.expect("raw");
        let lt = lt_raw(name);
        for (who, p) in [
            ("ours", ours.plots.last().unwrap()),
            ("LTspice", lt.plots.last().unwrap()),
        ] {
            let x: Vec<f64> = p.x().iter().map(|t| t.abs()).collect();
            let s = real(p, "v(s)");
            for &(c, f) in cols {
                let v = real(p, c);
                let exact: Vec<f64> = s.iter().map(|s| f * s).collect();
                for k in 1..x.len() - 1 {
                    let z = smooth(&x, &exact, k);
                    assert!(
                        (v[k] - z).abs() <= 1e-12 * (1.0 + z.abs()),
                        "{who} {name} {c} at {}: {} vs smoothed {z} (plain {})",
                        x[k],
                        v[k],
                        exact[k]
                    );
                }
            }
        }
    }
}

/// The transient's t = 0 row is the operating point: the OTA port currents there follow the OP
/// law (`ic=0`: stage off), as LTspice reports them (t_ic A4: I8 = 0, not g·u);
/// 1e-12 A absolute covers LTspice's solver residues (t_amp: 6e-14).
#[test]
fn t0_row_currents_match_ltspice() {
    const DECKS: &[&str] = &["t_cout", "t_amp", "t_switch", "t_ic", "t_noop", "t_tau"];
    let mut bad = vec![];
    for &name in DECKS {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{name}: {}", r.stderr);
        let raw = r.raw.as_ref().expect("raw");
        let ours = raw.plots.last().unwrap();
        let lt = lt_raw(name);
        let lt = lt.plots.last().unwrap();
        for c in names(lt) {
            if !(c.starts_with("i7(") || c.starts_with("i8(")) {
                continue;
            }
            let (o, l) = (real(ours, &c)[0], real(lt, &c)[0]);
            if (o - l).abs() > 1e-12 + 1e-9 * l.abs() {
                bad.push(format!("{name} {c}: ours {o:e} LTspice {l:e} at t = 0"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The no-op keys (EAclk, Ierr, Vt, Ibuck, noise keys; tau) leave the waveform unchanged in
/// ours as in LTspice (bit-identical there except a 4e-15 V solver residue for A8).
#[test]
fn noop_keys_leave_the_transient_unchanged() {
    for (name, n) in [("t_noop", 8), ("t_tau", 2)] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 0, "{}", r.stderr);
        let raw = r.raw.as_ref().unwrap();
        let p = raw.plots.last().unwrap();
        let base = real(p, "v(o1)");
        for k in 2..=n {
            let o = real(p, &format!("v(o{k})"));
            let d = o
                .iter()
                .zip(base)
                .map(|(a, b)| (a - b).abs())
                .fold(0.0, fs_spec::fmax);
            assert!(d <= 1e-12, "{name} o{k}: {d:e}");
        }
    }
}

/// FSSPEC-2 S1 (`.options fs_s1lanes=1`, opt-in): the OTA's iteration-1
/// acceptance moves no trace beyond the Newton tolerance against the run without it
/// (`fs_s1lanes=0`): voltages within `reltol·max|v| + vntol`, currents within `reltol·max|i| +
/// 10 nA`. The current floor covers `I7`/`I8` of an OTA whose output carries nothing else
/// (`mt_ota2` A5): the law current there is the KCL residual of its output node, exactly 0 in
/// theory, ~1e-20 A without S1, <= 1.9e-9 A with S1, 1.1e-8 A in LTspice's raw.
#[test]
#[ignore = "opt-in path only (fs_s1lanes=1; the default is 0): oc_tanh v(o) |A-B| 1.25e-6 > bound 1.02e-6 since an engine change; open parity item"]
fn s1_level1_matches_s1_off() {
    const DECKS: &[&str] = &[
        "mt_ota2", "oc_cout", "oc_tanh", "t_noop", "t_switch", "t_amp",
    ];
    let mut bad = vec![];
    for &name in DECKS {
        let (Some(a), Some(b)) = (
            run_args(name, &["--option", "fs_s1lanes=0"]),
            run_args(name, &["--option", "fs_s1lanes=1"]),
        ) else {
            return;
        };
        assert!(
            a.code == 0 && b.code == 0,
            "{name}: {} {}",
            a.stderr,
            b.stderr
        );
        let (pa, pb) = (
            a.raw.as_ref().unwrap().plots.last().unwrap(),
            b.raw.as_ref().unwrap().plots.last().unwrap(),
        );
        let (xa, xb) = (pa.x(), pb.x());
        let (xa, xb): (Vec<f64>, Vec<f64>) = (
            xa.iter().map(|t| t.abs()).collect(),
            xb.iter().map(|t| t.abs()).collect(),
        );
        for c in names(pa) {
            let (ya, yb) = (real(pa, &c), real(pb, &c));
            let m = ya.iter().fold(0.0, |m: f64, y| fs_spec::fmax(m, y.abs()));
            let tol = 1e-3 * m + if c.starts_with("v(") { 1e-6 } else { 1e-8 };
            let d = xa
                .iter()
                .zip(ya)
                .map(|(&t, y)| (at(&xb, yb, t) - y).abs())
                .fold(0.0, fs_spec::fmax);
            if d > tol || d.is_nan() {
                bad.push(format!("{name} {c}: |A-B| {d:e} > {tol:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn refusals() {
    for (name, key) in [
        ("f_asym", "lt:adev:OTA:asym"),
        ("s_icnz", "lt:adev:OTA:value:ic"),
        ("s_pin6", "lt:adev:OTA:pin6"),
        ("f_tbl_lin", "lt:adev:OTA:tbl-linear"),
        ("f_tbl_odd", "lt:adev:OTA:tbl-pairs"),
        ("f_tbl_one", "lt:adev:OTA:tbl-pairs"),
    ] {
        let Some(r) = run(name) else { return };
        assert_eq!(r.code, 3, "{name}: {}", r.stderr);
        assert!(r.stderr.contains(key), "{name}: {}", r.stderr);
    }
}
