//! Declined-corpus classes made runnable (Isrc/Isink, load waveforms). Decks `tests/decks/decl11/`, LTspice
//! 17.2.4 fixtures `tests/fixtures/ltspice/decl11/`. Skips when the decks are not present.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

fn root() -> PathBuf {
    fs_spec::manifest_dir!().join("../..")
}

/// Run deck `name`; returns the raw file bytes, None when the deck is missing.
fn run_raw(name: &str) -> Option<Vec<u8>> {
    let src = root().join(format!("tests/decks/decl11/{name}.net"));
    if !fs_spec::test_input(&src) {
        return None;
    }
    let dir = std::env::temp_dir().join(format!("fs-e2e-decl11-{name}-{}", common::tmp_tag()));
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

/// Worst deviation of deck `name` from its LTspice fixture over every LTspice vector (each
/// must exist in ours): operating points `|a-b|/(|b|+floor)`; AC at each LTspice frequency
/// `|a-b|/(|b|+floor)` on the complex value; transients at LTspice's time points, relative to
/// the LTspice vector's peak-to-peak span plus `floor`, with a time-shift tolerance `dt`. None
/// when the deck is missing.
fn lt_dev(name: &str, floor: f64, dt: f64) -> Option<(f64, String)> {
    use fs_out::plot::{AnalysisKind, Column};
    let ours = fs_out::raw::read_raw(&run_raw(name)?).expect("our raw");
    let lt = std::fs::read(root().join(format!("tests/fixtures/ltspice/decl11/{name}.raw")))
        .expect("LTspice fixture");
    let lt = fs_out::raw::read_raw(&lt).expect("LTspice raw");
    let (o, l) = (&ours.plots[0], &lt.plots[0]);
    assert_eq!(o.kind, l.kind, "{name}: analysis");
    let mut worst = (0.0f64, String::new());
    for (j, n) in l.names.iter().enumerate().skip(1) {
        let low = n.to_lowercase();
        // A-device pin currents (`I8(a1)`, `I7(a1)`, `I6(a1)`) are checked by e2e_adpins
        // with its current rule; here LTspice's ramp across an output edge breaks its own KCL
        // (rclamp_tran I8(A3) 8.0e-3 of span at 1.02 us, isrc_tran I8(A4) 3.4e-3 at 1.509 ms;
        // the edge argument), so this voltage-level tolerance does not apply to them
        if ["i6(a", "i7(a", "i8(a"].iter().any(|p| low.starts_with(p)) {
            continue;
        }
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
                // time-shift tolerance `dt`: the distance of LTspice's value from the range our
                // trajectory covers in [t - dt, t + dt] (edge placement and the integration
                // error of a fast decay right after an edge are not what these decks check)
                let ox = o.x();
                for (k, &t) in l.x().iter().enumerate() {
                    let (mut ylo, mut yhi) = (f64::INFINITY, f64::NEG_INFINITY);
                    let mut take = |v: f64| {
                        ylo = fs_spec::fmin(ylo, v);
                        yhi = fs_spec::fmax(yhi, v);
                    };
                    take(common::interp(ox, a, t - dt));
                    take(common::interp(ox, a, t + dt));
                    for (x, &v) in ox.iter().zip(a.iter()) {
                        if (t - dt..=t + dt).contains(x) {
                            take(v);
                        }
                    }
                    let d = fs_spec::fmax(fs_spec::fmax(ylo - b[k], b[k] - yhi), 0.0);
                    put(d / (hi - lo + floor), t);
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

fn check(cases: &[(&str, f64, f64)], floor: f64) {
    let mut bad = Vec::new();
    for &(name, tol, dt) in cases {
        let Some((e, at)) = lt_dev(name, floor, dt) else {
            return;
        };
        eprintln!("DEV {name}: worst {e:e} at {at}");
        if e.is_nan() || e > tol {
            bad.push(format!("{name}: worst {e:e} at {at} > {tol:e}"));
        }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// I `load` with SIN, PULSE and EXP values (negative `I0` parts, the
/// knee region, C loads) follows the law with `I0` the waveform's value at `t`.
#[test]
fn iload_waves_match_ltspice() {
    check(&[("iload_wave", 5e-3, 2e-6)], 1e-12);
}

/// Spec 6.4 `Rclamp` (probes r01-r10): the clamp resistance of the current-source
/// stage; I-V across both clamps and a transient edge into the clamp.
#[test]
fn rclamp_matches_ltspice() {
    check(&[("rclamp_iv", 1e-9, 0.0)], 1e-6);
    check(&[("rclamp_tran", 2e-3, 2e-6)], 1e-12);
}

/// An I `load` source driven through its knee (0.5 V) within one step. The
/// FSSPEC-2 S1 iteration-1 acceptance must check the load law's linearization residual: before
/// the fix it accepted the first iterate and `I(I2)` missed the resistor current by 1.9e-4 A
/// (11 %) at 207.5 us. KCL at node b holds within Newton's tolerance at every point, and the
/// trajectory matches LTspice 17.2.4. The stored `I(I2)` is the plain solve value while `V(b)` is
/// smoothed, so each row satisfies KCL either plain (breakpoint rows) or
/// against the modified-trap average of `I(I2)` (LTspice 17.2.4 the same: probe c3_load,
/// KCL vs the smoothed I-source law 7.5e-10 A).
#[test]
fn iload_knee_ramp_kcl_and_ltspice() {
    use fs_out::plot::Column;
    let Some(raw) = run_raw("iload_kcl") else {
        return;
    };
    let ours = fs_out::raw::read_raw(&raw).expect("our raw");
    let p = &ours.plots[0];
    let col = |n: &str| match p.column(n) {
        Some(Column::Real(v)) => v.clone(),
        _ => panic!("iload_kcl: no real {n}"),
    };
    let (vs, vb, ii) = (col("v(s2)"), col("v(b)"), col("i(i2)"));
    let im = fs_out::modtrap::modified_trap(p.x(), &ii);
    for k in 0..ii.len() {
        let ir = (vs[k] - vb[k]) / 1e3;
        // default reltol 1e-3 of the largest current the row mixes plus abstol 1e-12
        let near = ii[k.saturating_sub(1)..(k + 2).min(ii.len())]
            .iter()
            .fold(ir.abs(), |m, v| fs_spec::fmax(m, v.abs()));
        let tol = 1e-3 * near + 1e-12;
        assert!(
            (ii[k] - ir).abs() <= tol || (im[k] - ir).abs() <= tol,
            "iload_kcl t={:e}: I(I2) {:e} (smoothed {:e}) vs (V(s2)-V(b))/1k {ir:e}",
            p.x()[k],
            ii[k],
            im[k]
        );
    }
    check(&[("iload_kcl", 2e-3, 2e-6)], 1e-12);
}

/// (fs-out modtrap), corrected LTspice
/// 17.2.4 stores the current `I(I..)` of an independent current source plain (the source law)
/// but smooths `V()` at its terminals like any node. Probe `iplain_pw0` = `iplain_smooth` at
/// `plotwinsize=0` (no compression): LT's I(I1) is the SIN law to 3e-18 A and its V(a) equals
/// 1k times its smoothed I(R1) to 2e-15 V; the compressed `iplain_smooth` rows had suggested an
/// unsmoothed V(a). Ours before stored V(a) plain: V(a) - 1k*I(R1) up to ~1e-5 V.
/// The same invariants are asserted on LT's fixture and on ours.
#[test]
fn isource_current_plain_terminal_v_smoothed_like_ltspice() {
    use fs_out::plot::{Column, Plot};
    let Some(raw) = run_raw("iplain_pw0") else {
        return;
    };
    let ours = fs_out::raw::read_raw(&raw).expect("our raw");
    let lt = std::fs::read(root().join("tests/fixtures/ltspice/decl11/iplain_pw0.raw"))
        .expect("LTspice fixture");
    let lt = fs_out::raw::read_raw(&lt).expect("LTspice raw");
    let w = 2.0 * std::f64::consts::PI;
    let verify = |who: &str, p: &Plot| {
        let col = |n: &str| match p.column(n) {
            Some(Column::Real(v)) => v.clone(),
            _ => panic!("iplain_pw0 {who}: no real {n}"),
        };
        let (i1, i2, va, ir1) = (col("i(i1)"), col("i(i2)"), col("v(a)"), col("i(r1)"));
        let (ve, ir5) = (col("v(e)"), col("i(r5)"));
        for (k, &t) in p.x().iter().enumerate() {
            // I1 SIN(0.5m 1.8m 1k); I2 SIN(0 2m 3k 0 0 30): phase 30 degrees
            let l1 = 0.5e-3 + 1.8e-3 * fs_libm::sin(w * 1e3 * t);
            let l2 = 2e-3 * fs_libm::sin(w * 3e3 * t + std::f64::consts::FRAC_PI_6);
            for (what, got, want, tol) in [
                // I(I) plain: the source law
                ("I(I1)", i1[k], l1, 1e-12),
                ("I(I2)", i2[k], l2, 1e-12),
                // V() at an I-source terminal smoothed like the (smoothed) resistor current:
                // R1 alone at node a; R5 from the 2 V source node s5 to the `load` node e
                ("V(a)", va[k], 1e3 * ir1[k], 1e-12),
                ("V(e)", ve[k], 2.0 - 1e3 * ir5[k], 1e-12),
            ] {
                assert!(
                    (got - want).abs() <= tol,
                    "iplain_pw0 {who} t={t:e}: {what} {got:e} vs {want:e}"
                );
            }
        }
    };
    verify("LTspice", &lt.plots[0]);
    verify("ours", &ours.plots[0]);
    check(
        &[("iplain_pw0", 2e-3, 1e-7), ("iplain_smooth", 2e-3, 1e-7)],
        1e-12,
    );
}

/// `burst`: accepted without effect on SCHMITT/OR/AND/SRFLOP. Each
/// deck holds twins with and without `burst` (LT 17.2.4 probes b2, b3 and these fixtures: the
/// twin columns are identical in LTspice, scratch twinlt.py); ours are identical too, and the
/// decks match LTspice (time-shift tolerance 0.1 % of the 100 us run). The SCHMITT/OR outputs
/// with `Trise=10n` into 1k overshoot after the 2 us edge in LTspice (1.0129 V at 2.021 us) and
/// differ from ours by 1.1-1.3 % of the span there, in the twin without `burst` equally, hence
/// 1.5e-2 for those decks. Cause: not the gate model (`slewing_gate_edge_*`
/// below matches LTspice to 1e-11 on the same grid) but the time grid: the overshoot is the
/// trapezoidal step across the slew clamp's release, its size set by where in the
/// step the release falls, and the grid phase at 2 us differs by the first transient step (F2,
/// LTspice lands on the breakpoint with 9.216 ns and restarts with 0.9216 ns,
/// we with 10 ns and 1 ns). The tolerance tightens only if F2 is adopted.
#[test]
fn burst_has_no_effect_like_ltspice() {
    use fs_out::plot::Column;
    let twins: [(&str, [(&str, &str); 2]); 6] = [
        ("burst_mutual", [("v(s)", "v(st)"), ("v(oo)", "v(oot)")]),
        ("burst_eadflop", [("v(s)", "v(st)"), ("v(oo)", "v(oot)")]),
        ("burst_or", [("v(s)", "v(st)"), ("v(oo)", "v(oot)")]),
        ("burst_self", [("v(s)", "v(st)"), ("v(f)", "v(ft)")]),
        ("burst_ota", [("v(s)", "v(st)"), ("v(oo)", "v(oot)")]),
        ("burst_otaref", [("v(s)", "v(st)"), ("v(oo)", "v(oot)")]),
    ];
    for (name, pairs) in twins {
        let Some(raw) = run_raw(name) else {
            return;
        };
        let ours = fs_out::raw::read_raw(&raw).expect("our raw");
        let p = &ours.plots[0];
        for (a, b) in pairs {
            match (p.column(a), p.column(b)) {
                (Some(Column::Real(x)), Some(Column::Real(y))) => {
                    assert!(x == y, "{name}: {a} differs from its twin {b}")
                }
                _ => panic!("{name}: no real {a} / {b}"),
            }
        }
    }
    check(
        &[
            ("burst_mutual", 1.5e-2, 1e-7),
            ("burst_eadflop", 1.5e-2, 1e-7),
            ("burst_or", 1.5e-2, 1e-7),
            ("burst_self", 2e-3, 1e-7),
            ("burst_ota", 1.5e-2, 1e-7),
            ("burst_otaref", 1.5e-2, 1e-7),
        ],
        1e-12,
    );
}

/// Post-edge overshoot: a slewing gate output overshoots after the edge in LTspice
/// (OR Trise=10n into 1k: 0.18 % at maxstep 10n, 2.3 % without maxstep; BUF Rout=100: 1.6 %).
/// It is the trapezoidal step across the clamp release (the stage's 0.5 ns time constant Cs/G
/// against nanosecond steps), not a law of the stage: LTspice shows none at maxstep 1 ns. On
/// these single-gate decks our grid is LTspice's from the edge on, so the overshoot must match
/// exactly (LT 17.2.4 probes, plotwinsize=0; ours 1.7e-14 to 1.8e-11 of the span).
#[test]
fn slewing_gate_edge_overshoot_matches_ltspice_on_the_same_grid() {
    check(
        &[
            ("edge_or_tr10n", 1e-9, 0.0),
            ("edge_or_def", 1e-9, 0.0),
            ("edge_buf_rout100", 1e-9, 0.0),
        ],
        1e-12,
    );
}

#[test]
fn isrc_isink_stage_matches_ltspice() {
    // The Isrc/Isink current-source stage, pin I-V of 19 instances in both states
    // (Norton with R or V/I conductance, Thevenin other state, the 1 Ohm rail clamp and its
    // levels; BUF, SCHMITT, AND, SRFLOP, DFLOP), and a transient with Cout and loads.
    // iv: floor 1 uA keeps the zero crossings of the uA-scale currents at an absolute 1e-15 A
    check(&[("isrc_iv", 1e-9, 0.0)], 1e-6);
    // tran: 2 us time-shift tolerance (0.1 % of the run) for edge placement
    check(&[("isrc_tran", 2e-3, 2e-6)], 1e-12);
}

/// The Isrc/Isink combinations no probe pinned stay loud declines (exit 3, key).
#[test]
fn isrc_unmeasured_combinations_decline() {
    for (k, (adev, key)) in [
        (
            "A1 in 0 0 0 0 0 o 0 BUF Isrc=10u Rout=1k Trise=1u",
            "lt:adev:combo:isrc-trise",
        ),
        (
            "A1 in 0 0 0 0 0 o 0 BUF Isrc=10u Rout=1k Tau=1u",
            "lt:adev:combo:isrc-tau",
        ),
        (
            "A1 in 0 0 0 0 0 o 0 BUF Isink=10u Rout=1k Td=1u",
            "lt:adev:combo:isrc-td",
        ),
        (
            "A1 in 0 0 0 0 0 o 0 BUF Isrc=0 Vhigh=0",
            "lt:adev:value:isrc",
        ),
        (
            "A1 in 0 0 0 0 0 o 0 BUF Isink=0 Vlow=0",
            "lt:adev:value:isink",
        ),
        (
            "A1 o 0 in 0 0 o q 0 DFLOP Isrc=10u Rout=1k",
            "lt:adev:combo:isrc-toggle",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let text = format!(
            "* t\nV1 in 0 PULSE(0 1 1u 1n 1n 5u 10u)\n{adev}\nR1 o 0 1k\nR2 q 0 1k\n.tran 20u\n.end\n"
        );
        match common::try_run_text(&format!("decl11-isrc-decl{k}"), &text, &[]) {
            Ok(_) => panic!("{adev}: ran, want decline {key}"),
            Err(e) => assert!(
                e.contains("declined:") && e.contains(key),
                "{adev}: want {key}, got {e}"
            ),
        }
    }
}

/// notice `adev:isrc:schmitt-hiz:unverified`: a SCHMITT with the
/// Isrc/Isink stage and Rout >= 1G next to other A-devices runs (exit 0) and is named on stderr
/// (isrc_iv A16); a deck without that shape (isrc_tran) gets no notice. Result-neutral: the raw
/// comparisons of isrc_isink_stage_matches_ltspice hold with the notice.
#[test]
fn schmitt_hiz_isrc_runs_with_notice() {
    for (name, want) in [("isrc_iv", true), ("isrc_tran", false)] {
        let src = root().join(format!("tests/decks/decl11/{name}.net"));
        if !fs_spec::test_input(&src) {
            return;
        }
        let dir =
            std::env::temp_dir().join(format!("fs-e2e-decl11-hiz-{name}-{}", common::tmp_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join(format!("{name}.net"));
        std::fs::copy(&src, &deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&deck)
            .arg("--stats")
            .output_timeout()
            .expect("spawn fastspice");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{name}: {err}");
        // the log is UTF-16LE like LTspice's
        let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
        let log: Vec<u16> = (log.chunks_exact(2))
            .map(|b| u16::from_le_bytes([b[0], b[1]]))
            .collect();
        let log = String::from_utf16_lossy(&log);
        let stats = std::fs::read_to_string(deck.with_extension("stats.json")).unwrap_or_default();
        let key = "adev:isrc:schmitt-hiz:unverified";
        assert_eq!(err.contains(key), want, "{name} stderr: {err}");
        assert_eq!(log.contains(key), want, "{name} log");
        assert_eq!(
            stats.contains("adev_isrc_hiz_notices"),
            want,
            "{name} stats"
        );
        if want {
            assert!(err.contains("a16"), "{name}: names the instance: {err}");
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// An AND with both inputs on one node is a buffer, and its
/// implicit slewing output brackets the input crossing like BUF's. Before, the switching test
/// flipped one input bit at a time, AND(1, 0) did not switch, and the step across the crossing
/// was never bracketed (probes b_and_tr1n vs b_or_tr1n). Both decks must run the same
/// steps and give the same output.
#[test]
fn same_node_and_brackets_like_buf() {
    let deck = |a: &str| {
        format!(
            "* same-node AND vs BUF\n{a}\nV1 in 0 PULSE(0 1 2u 10n 10n 3u 10u)\n\
             R1 o 0 1k\n.tran 0 8u 0 10n\n.end\n"
        )
    };
    let run = |name: &str, a: &str| common::try_run_text(name, &deck(a), &[]).unwrap();
    let and = run("f1199_and", "A1 in in 0 0 0 0 o 0 AND Trise=1n");
    let buf = run("f1199_buf", "A1 in 0 0 0 0 0 o 0 BUF Trise=1n");
    let bits = |r: &common::Run, n: &str| -> Vec<u64> {
        common::real(&r.plots[0], n)
            .iter()
            .map(|x| x.to_bits())
            .collect()
    };
    assert_eq!(
        bits(&and, "time").len(),
        bits(&buf, "time").len(),
        "AND(in, in) and BUF(in) take different step counts"
    );
    assert!(
        bits(&and, "time") == bits(&buf, "time"),
        "step grids differ"
    );
    assert!(bits(&and, "v(o)") == bits(&buf, "v(o)"), "v(o) differs");
}

/// (closed LTspice-consistent): the A-device pin columns obey KCL as written
/// by the output rule, on EVERY row. The engine forms `I8` from the cells x was solved with
/// (KCL exact, `I8 = V/RL` for an output whose only other element is its load); the modified
/// trap output then smooths the current column while the A-device terminal voltage stays
/// unsmoothed (fs-out modtrap, `pins_unsmoothed`). Smoothing is linear, so each stored `I8` is
/// `modified_trap(V)/RL` (smoothed row) or `V/RL` (breakpoint row, stored unsmoothed). Next to
/// an edge that breaks `I8 = V/RL` by up to 0.29 of span; LTspice 17.2.4 breaks it on the same
/// rows (fixtures here): our break stays <= 2x LTspice's per device.
#[test]
fn pin_columns_kcl_is_the_smoothed_load_current_like_ltspice() {
    use fs_out::plot::{Column, Plot};
    type Out = (&'static str, &'static str, f64);
    let decks: [(&str, &[Out]); 2] = [
        (
            "rclamp_tran",
            &[("a1", "o1", 1e5), ("a2", "o2", 1e3), ("a3", "o3", 1e5)],
        ),
        (
            "isrc_tran",
            &[
                ("a1", "o1", 1e6),
                ("a2", "o2", 1e6),
                ("a3", "o3", 1e6),
                ("a4", "o4", 1e6),
                ("a9", "r", 1e3),
            ],
        ),
    ];
    let col = |p: &Plot, n: &str| match p.column(n) {
        Some(Column::Real(v)) => v.clone(),
        _ => panic!("no real column {n}; have {:?}", p.names),
    };
    let span = |v: &[f64]| {
        let (lo, hi) = (v.iter()).fold((f64::MAX, f64::MIN), |(l, h), &x| {
            (fs_spec::fmin(l, x), fs_spec::fmax(h, x))
        });
        hi - lo
    };
    // worst |I8 - V/RL| / span(I8) over the rows
    let kcl_break = |i8: &[f64], v: &[f64], rl: f64| {
        let s = span(i8);
        (i8.iter().zip(v)).fold(0.0, |w, (&i, &u)| fs_spec::fmax(w, (i - u / rl).abs() / s))
    };
    let mut bad = Vec::new();
    for (deck, outs) in decks {
        let Some(raw) = run_raw(deck) else {
            continue;
        };
        let ours = fs_out::raw::read_raw(&raw).expect("our raw");
        let lt = std::fs::read(root().join(format!("tests/fixtures/ltspice/decl11/{deck}.raw")))
            .expect("LTspice fixture");
        let lt = fs_out::raw::read_raw(&lt).expect("LTspice raw");
        let (o, l) = (&ours.plots[0], &lt.plots[0]);
        let t = o.x().to_vec();
        for &(a, node, rl) in outs {
            let (i8, v) = (col(o, &format!("i8({a})")), col(o, &format!("v({node})")));
            let sm = fs_out::modtrap::modified_trap(&t, &v);
            let s = span(&i8);
            assert!(s > 0.0, "{deck} {a}: flat I8");
            for k in 0..t.len() {
                let e = |w: f64| (i8[k] - w / rl).abs() / s;
                let e = fs_spec::fmin(e(sm[k]), e(v[k]));
                // roundoff: outputs without a capacitor agree to 1e-13 of span; with Cout the
                // column's capacitor term cancels a companion current 2C/h * V of up to ~1e3 A
                // at sub-ns steps after an edge (worst seen 1.6e-8 of span, rclamp_tran A3)
                if e.is_nan() || e > 1e-7 {
                    bad.push(format!("{deck} {a} row {k} t {:.6e}: {e:.2e}", t[k]));
                    break;
                }
            }
            let ob = kcl_break(&i8, &v, rl);
            let lb = kcl_break(
                &col(l, &format!("i8({a})")),
                &col(l, &format!("v({node})")),
                rl,
            );
            eprintln!("{deck} {a}: KCL break ours {ob:.2e} LTspice {lb:.2e} of span");
            if ob.is_nan() || ob > 2.0 * lb + 1e-9 {
                bad.push(format!("{deck} {a}: break {ob:.2e} > 2 x LTspice {lb:.2e}"));
            }
        }
    }
    assert!(bad.is_empty(), "pin-column KCL: {bad:?}");
}
