//! Declined-corpus classes made runnable. Decks `tests/decks/decl1/`, LTspice
//! 17.2.4 fixtures `tests/fixtures/ltspice/decl1/`. Skips when the decks are not present.
//!
//! Schematic metadata LTspice ignores: `tol=`/`pwr=` on a resistor and `MTBF=`/`ppPkg=` on a
//! capacitor (LTspice: r_tol/c_mtbf bitwise equal to r_plain/c_plain); fastspice must run
//! them and give exactly its own result without them.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run deck `name`; returns the raw file bytes, None when the deck is missing.
fn run_raw(name: &str) -> Option<Vec<u8>> {
    let src = root().join(format!("tests/decks/decl1/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-decl1-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{name}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = std::fs::read(deck.with_extension("raw")).unwrap();
    std::fs::remove_dir_all(&dir).ok();
    Some(raw)
}

/// The data part of a raw file (after the `Binary:` marker): the header names the deck.
fn body(raw: &[u8]) -> &[u8] {
    let marker: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let at = raw
        .windows(marker.len())
        .position(|w| w == marker.as_slice())
        .expect("binary raw");
    &raw[at..]
}

#[test]
fn metadata_parameters_are_ignored_like_ltspice() {
    for (with, without) in [("r_tol", "r_plain"), ("c_mtbf", "c_plain")] {
        let (Some(a), Some(b)) = (run_raw(with), run_raw(without)) else {
            return;
        };
        assert!(body(&a) == body(&b), "{with} differs from {without}");
    }
}

#[test]
fn unknown_parameters_ltspice_rejects_stay_declined() {
    // `tol` on a capacitor, `ppPkg` on an inductor or resistor: LTspice "Unknown parameter"
    let src = root().join("tests/decks/decl1/c_pppkg.net");
    if !fs_spec::test_input(&src) {
        return;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-decl1-pppkg-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("c_pppkg.net");
    std::fs::copy(&src, &deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    std::fs::remove_dir_all(&dir).ok();
    assert!(!out.status.success(), "c_pppkg must decline");
}

/// Worst deviation of deck `name` from its LTspice fixture over every LTspice vector (each
/// must exist in ours): operating points `|a-b|/(|b|+floor)`; AC at each LTspice frequency
/// `|a-b|/(|b|+floor)` on the complex value; transients at LTspice's time points, relative to
/// the LTspice vector's peak-to-peak span plus `floor`. None when the deck is missing.
fn lt_dev(name: &str, floor: f64) -> Option<(f64, String)> {
    lt_dev_from(name, floor, f64::NEG_INFINITY)
}

/// [`lt_dev`] with the transient compared only at LTspice's time points `>= t_min` (the span
/// still over every point).
fn lt_dev_from(name: &str, floor: f64, t_min: f64) -> Option<(f64, String)> {
    use fs_out::plot::{AnalysisKind, Column};
    let ours = fs_out::raw::read_raw(&run_raw(name)?).expect("our raw");
    let lt = std::fs::read(root().join(format!("tests/fixtures/ltspice/decl1/{name}.raw")))
        .expect("LTspice fixture");
    let lt = fs_out::raw::read_raw(&lt).expect("LTspice raw");
    let (o, l) = (&ours.plots[0], &lt.plots[0]);
    assert_eq!(o.kind, l.kind, "{name}: analysis");
    let mut worst = (0.0f64, String::new());
    for (j, n) in l.names.iter().enumerate().skip(1) {
        let low = n.to_lowercase();
        let oc = o
            .column(&low)
            .unwrap_or_else(|| panic!("{name}: no {low} in ours"));
        let mut put = |e: f64, at: f64| {
            if e.is_nan() || e > worst.0 {
                worst = (e, format!("{low} at {at:e}"));
            }
        };
        match (&l.cols[j], oc, l.kind) {
            (Column::Real(b), Column::Real(a), AnalysisKind::Tran) => {
                let (lo, hi) = b
                    .iter()
                    .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), &v| {
                        (fs_spec::fmin(lo, v), fs_spec::fmax(hi, v))
                    });
                assert!(b.len() >= common::MIN_ROWS, "{name}: short fixture");
                for (k, &t) in l.x().iter().enumerate().filter(|(_, t)| **t >= t_min) {
                    let v = common::interp(o.x(), a, t);
                    put((v - b[k]).abs() / (hi - lo + floor), t);
                }
            }
            (Column::Real(b), Column::Real(a), _) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    put(common::rel(a[k], b[k], floor), l.x()[k]);
                }
            }
            (Column::Complex(b), Column::Complex(a), _) => {
                assert_eq!(a.len(), b.len(), "{name}: {low} points");
                for k in 0..b.len() {
                    put(a[k].sub(b[k]).abs() / (b[k].abs() + floor), l.x()[k]);
                }
            }
            _ => panic!("{name}: {low} column types differ"),
        }
    }
    Some(worst)
}

#[test]
fn b_source_cpar_matches_ltspice() {
    // B I= with Cpar: a capacitor across the source, its current part of I(B) (OP, transient,
    // AC; Cpar before I=: br_cpar_before in e2e_fe2_elem). Transient: 2.4e-3 of the span at the
    // 1 us PULSE edges (time points, not the element)
    for (name, tol) in [
        ("b_cpar_op", 1e-6),
        ("b_cpar_tran", 5e-3),
        ("b_cpar_ac", 1e-4),
    ] {
        let Some((e, at)) = lt_dev(name, 1e-9) else {
            return;
        };
        assert!(e <= tol, "{name}: worst {e:e} at {at} > {tol:e}");
    }
}

#[test]
fn b_source_ic_matches_ltspice() {
    // (accepted deviation): LTspice blends IC into the expression over its first ~512
    // first-step sizes; we switch at the first step (compared from 5 ns).
    // B I= with IC=: in every operating point (.op, the .ac OP, the transient's OP) the
    // value is IC while the tangents stay the expression's (AC gain = its derivative, b_ic_ac;
    // the OP Newton converges linearly with that Jacobian, b_ic_tran V(o2)); the transient
    // after the OP uses the expression; `uic` has no OP, so IC is unused (b_ic_uic).
    for (name, tol) in [("b_ic_op", 1e-3), ("b_ic_ac", 1e-3)] {
        let Some((e, at)) = lt_dev(name, 1e-9) else {
            return;
        };
        eprintln!("{name}: worst {e:e} at {at}");
        assert!(e <= tol, "{name}: worst {e:e} at {at} > {tol:e}");
    }
    // LTspice moves from IC to the expression over its first transient steps, also in a `uic`
    // transient (b_ic_tran: I(B1) at 31 ps still IC, at 1.06 ns 1/3 of the way, at 3.06 ns the
    // expression; b_ic_uic: IC = 0.5 A drives Cpar for ~0.1 ns, +2.4 mV on V(o1) that decays
    // with Rpar Cpar); we switch at the first step (the start transient).
    // Compared from 5 ns on
    for (name, tol) in [("b_ic_tran", 1e-2), ("b_ic_uic", 5e-3)] {
        let Some((e, at)) = lt_dev_from(name, 1e-9, 5e-9) else {
            return;
        };
        eprintln!("{name}: worst {e:e} at {at}");
        assert!(e <= tol, "{name}: worst {e:e} at {at} > {tol:e}");
    }
}

#[test]
fn diode_instance_n_matches_ltspice() {
    // Diode instance n=k: k diodes in series (k = 0.5, 2, 2.6; with area/m, Rs, breakdown,
    // CJO/TT; DC sweep, OP, AC, transient). Measured worst: d_inst_n 4.2e-4 on the plain D3
    // near its knee (the n= diodes lower), d_n_op 8.2e-6 (n=2 in breakdown), d_n_ac 5.3e-12,
    // d_inst_n_tran 4.7e-4 of the span at the first time points
    for (name, tol) in [
        ("d_inst_n", 1e-3),
        ("d_n_op", 2e-5),
        ("d_n_ac", 1e-9),
        ("d_inst_n_tran", 1e-3),
    ] {
        let Some((e, at)) = lt_dev(name, 1e-9) else {
            return;
        };
        assert!(e <= tol, "{name}: worst {e:e} at {at} > {tol:e}");
    }
}

#[test]
fn diode_isr_matches_ltspice() {
    // Diode Isr/Nr recombination term (with CJO/M/VJ, Rs, BV; temperature, Tnom; transient
    // with TT). Measured worst: d_isr 1.1e-6, d_isr_t75 0 (equal at LTspice's float32 raw
    // precision; .temp 75, Tnom 50, Nr 3, XTI, EG), d_isr_tran 5.3e-4 of the span. The
    // .dc temp probe d_isr_temp (not runnable here: lt:dc:temp) fits the same law to 2.3e-5.
    for (name, tol) in [("d_isr", 1e-5), ("d_isr_t75", 1e-6), ("d_isr_tran", 1e-3)] {
        let Some((e, at)) = lt_dev(name, 1e-9) else {
            return;
        };
        assert!(e <= tol, "{name}: worst {e:e} at {at} > {tol:e}");
    }
}
