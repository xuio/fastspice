//! The transient's t = 0 row against LTspice.
//! Decks `tests/decks/front/t0/` (+ `front/fe/an_op_tran_ic`), fixtures
//! `tests/fixtures/ltspice/front/...`. Under `uic` LTspice writes an unsolved t = 0 row: every
//! node voltage and device current 0, each V source's current column its own t = 0 value; the
//! `.ic` / `ic=` values appear from the next row on.

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::{RawFile, read_raw};

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run `fastspice -b` on a copy of `tests/decks/<rel>.net`; `None` without the deck (nix build).
fn run(rel: &str) -> Option<RawFile> {
    run_log(rel).map(|(r, _)| r)
}

/// A UTF-16LE (LTspice, ours) or UTF-8 log as text.
fn log_text(b: &[u8]) -> String {
    if b.len() > 1 && b[1] == 0 {
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    } else {
        String::from_utf8_lossy(b).into_owned()
    }
}

/// [`run`] plus the log text.
fn run_log(rel: &str) -> Option<(RawFile, String)> {
    let src = root().join(format!("tests/decks/{rel}.net"));
    let text = fs_spec::read_test_input(&src)?;
    let name = rel.replace('/', "_");
    // tests run in parallel and may run the same deck: one directory per call
    static SEQ: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("fs-e2e-t0-{name}-{}-{seq}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{rel}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = read_raw(&std::fs::read(deck.with_extension("raw")).expect("raw")).expect("raw");
    let log = log_text(&std::fs::read(deck.with_extension("log")).unwrap_or_default());
    std::fs::remove_dir_all(&dir).ok();
    Some((raw, log))
}

fn lt(rel: &str) -> RawFile {
    let p = root().join(format!("tests/fixtures/ltspice/{rel}.raw"));
    read_raw(&std::fs::read(&p).unwrap_or_else(|_| panic!("{}", p.display()))).expect("LT raw")
}

fn col<'a>(p: &'a Plot, c: &str) -> &'a [f64] {
    match p.column(c) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {c}; have {:?}", p.names),
    }
}

/// Every column of LTspice's t = 0 row (except time) equals ours to 1e-12 absolute.
fn t0_row_matches(rel: &str) -> Vec<String> {
    let Some(ours) = run(rel) else {
        return vec![];
    };
    let lt = lt(rel);
    let (o, l) = (ours.plots.last().unwrap(), lt.plots.last().unwrap());
    let mut bad = vec![];
    for c in l.names.iter().skip(1) {
        let c = c.to_lowercase();
        let (a, b) = (col(o, &c)[0], col(l, &c)[0]);
        if (a - b).abs() > 1e-12 {
            bad.push(format!("{rel} {c}: ours {a:e} LTspice {b:e} at t = 0"));
        }
    }
    bad
}

#[test]
fn uic_t0_row_matches_ltspice() {
    let mut bad = vec![];
    for rel in [
        "front/t0/u1_vdc_uic",
        "front/t0/u3_capic_uic",
        "front/t0/u4_lic_uic",
        "front/t0/u5_off_uic",
        "front/fe/an_op_tran_ic",
    ] {
        bad.extend(t0_row_matches(rel));
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The `.ic` / `ic=` values hold from the first step on (the t = 0 row is only the report):
/// u1 (`.ic V(b)=0.5`) has v(b) within 1e-4 of 0.5 from 2 ns on, in LTspice and in ours. The
/// rows before lie on the line from the t = 0 row (LTspice 0.375 at its first row; ours at 1 ns
/// likewise: output rows between the t = 0 row and the first point are interpolated).
#[test]
fn uic_initial_conditions_apply_after_t0() {
    let Some(ours) = run("front/t0/u1_vdc_uic") else {
        return;
    };
    let lt = lt("front/t0/u1_vdc_uic");
    for (who, p) in [
        ("ours", ours.plots.last().unwrap()),
        ("LTspice", lt.plots.last().unwrap()),
    ] {
        let k = p.x().partition_point(|&t| t < 2e-9);
        let v = col(p, "v(b)")[k];
        assert!((v - 0.5).abs() < 1e-4, "{who}: v(b) = {v} at row {k}");
    }
}

const INSPECTION: &str = ".OP point found by inspection.";

/// LTspice's "OP point found by inspection" (probe series q4/q5):
/// the same OP message and, at every step's t = 0 row (`.op`: its row), the same zero vector
/// with the off switch's `-Vser*(1/Roff+gmin)` (abs 1e-12 + rel 1e-9 of LTspice). Decks
/// `tests/decks/front/t0/i_*`: inspection (switch, `.op`, B `sin(V+1)` reported 0, `I(R1)`,
/// C `ic=0`, K, MOS/D currents 0, `.step` z = 0 then 1) and Newton (`ln(exp(V)+1)`,
/// `exp(0*V)`, `.step` z = 1).
#[test]
fn op_by_inspection_matches_ltspice() {
    let mut bad = vec![];
    for name in [
        "i_base",
        "i_base_op",
        "i_sw_vser0",
        "i_b2_sin1",
        "i_f4_ln_exp1",
        "i_b2_exp0",
        "i_mos",
        "i_step01",
        "i_step01_op",
        "i_b_ir",
        "i_cap_ic0",
        "i_k_mut_op",
    ] {
        let rel = format!("front/t0/{name}");
        let Some((ours, log)) = run_log(&rel) else {
            return;
        };
        let lt_log = log_text(
            &std::fs::read(root().join(format!("tests/fixtures/ltspice/{rel}.log"))).unwrap(),
        );
        let (a, b) = (log.contains(INSPECTION), lt_log.contains(INSPECTION));
        if a != b {
            bad.push(format!("{name}: inspection message ours {a} LTspice {b}"));
        }
        let lt = lt(&rel);
        let (o, l) = (ours.plots.last().unwrap(), lt.plots.last().unwrap());
        let rows = |p: &Plot| -> Vec<usize> {
            let x = p.x();
            (0..x.len())
                .filter(|&k| x[k] == 0.0 || x.len() == 1)
                .collect()
        };
        let (ro, rl) = (rows(o), rows(l));
        if ro.len() != rl.len() {
            bad.push(format!(
                "{name}: {} t = 0 rows, LTspice {}",
                ro.len(),
                rl.len()
            ));
        }
        for (&ko, &kl) in ro.iter().zip(&rl) {
            for c in l.names.iter().skip(1) {
                let c = c.to_lowercase();
                // LTspice's MOS gate/source/bulk currents: not among our saves
                if o.column(&c).is_none() {
                    continue;
                }
                let (x, y) = (col(o, &c)[ko], col(l, &c)[kl]);
                if (x - y).abs() > 1e-12 + 1e-9 * y.abs() {
                    bad.push(format!("{name} {c} row {kl}: ours {x:e} LTspice {y:e}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `.ic` and C/L `ic=` in the OP of `.op`/`.ac`/`.noise` (LTspice
/// probe series q6/q7): held as in the transient OP (`.ic`: Norton 500 S) (the `.op` row reports the hold current as
/// `I(C)`), not in a `.dc` sweep and not in the small-signal matrix. Decks
/// `tests/decks/front/t0/h_*`; every LTspice column we also write, every row (rel 1e-9 + abs
/// 1e-15; `.noise` rel 1e-3).
#[test]
fn ic_holds_in_op_analyses_match_ltspice() {
    let mut bad = vec![];
    for name in [
        "h_c_op",
        "h_c_op_v1",
        "h_l_op",
        "h_ic_op",
        "h_c_op_step",
        "h_c_dc",
        "h_ic_dc",
        "h_c_ac",
        "h_ic_ac",
        "h_c_noise",
        "h_ic_r100",
        "h_l_10m",
    ] {
        let rel = format!("front/t0/{name}");
        let Some(ours) = run(&rel) else {
            return;
        };
        let lt = lt(&rel);
        let tol = if name.contains("noise") { 1e-3 } else { 1e-9 };
        let (o, l) = (ours.plots.last().unwrap(), lt.plots.last().unwrap());
        for c in l.names.iter().skip(1) {
            let c = c.to_lowercase();
            let (Some(a), Some(b)) = (o.column(&c), l.column(&c)) else {
                continue;
            };
            // (re, im) pairs
            let pairs: Vec<((f64, f64), (f64, f64))> = match (a, b) {
                (Column::Real(a), Column::Real(b)) => a
                    .iter()
                    .zip(b)
                    .map(|(&x, &y)| ((x, 0.0), (y, 0.0)))
                    .collect(),
                (Column::Complex(a), Column::Complex(b)) => a
                    .iter()
                    .zip(b)
                    .map(|(x, y)| ((x.re, x.im), (y.re, y.im)))
                    .collect(),
                _ => {
                    bad.push(format!("{name} {c}: column types differ"));
                    continue;
                }
            };
            if a.len() != b.len() {
                bad.push(format!("{name} {c}: {} rows, LTspice {}", a.len(), b.len()));
            }
            for (k, (x, y)) in pairs.iter().enumerate() {
                // max-norm of the complex difference against that of LTspice's value
                let d = fs_spec::fmax((x.0 - y.0).abs(), (x.1 - y.1).abs());
                if d > 1e-15 + tol * fs_spec::fmax(y.0.abs(), y.1.abs()) {
                    bad.push(format!("{name} {c} row {k}: ours {x:?} LTspice {y:?}"));
                }
            }
        }
    }
    // the inductor hold `ic + (1e-12/L)*v_L` in the transient OP (its t = 0 row)
    bad.extend(t0_row_matches("front/t0/h_l_tran"));
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
