//! `.four` against LTspice 17.2.4: [`fs_out::four::log_lines`] on LTspice's own stored
//! waveforms (`tests/fixtures/ltspice/meas/four_*.raw`, already smoothed and float32 unless the
//! deck sets numdgt) must reproduce the Fourier section of LTspice's log
//! (`four_*.log`, written by `xtask ltspice`): the same lines and blank lines, the table to its
//! printed digits (except components below 1e-5 of the fundamental, which are interpolation
//! noise), DC to 6 digits and the distortion percentages to 1e-5 relative or 0.05 points (the
//! documented residual of `fs_out::four`).

use std::path::PathBuf;

use fs_ir::{FourCard, FourTrace};
use fs_out::four::log_lines;
use fs_out::plot::AnalysisKind;

fn fixtures() -> PathBuf {
    fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/meas")
}

fn card(freq: f64, nharm: u32, nperiods: i64, traces: &[(&str, Option<f64>)]) -> FourCard {
    FourCard {
        freq,
        nharm,
        nperiods,
        ignored: false,
        traces: traces
            .iter()
            .map(|(t, p)| FourTrace {
                text: t.to_string(),
                sin_phase: *p,
            })
            .collect(),
        loc: None,
    }
}

fn ignored() -> FourCard {
    FourCard {
        ignored: true,
        ..card(1e3, 2, 1, &[("V(b)", None)])
    }
}

/// Numbers in a line (`1.000e+3`, `-0.00`, `nan`), and the line with them replaced by `#`.
fn split_numbers(l: &str) -> (String, Vec<f64>) {
    let mut shape = String::new();
    let mut nums = Vec::new();
    let b = l.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let start_num = (b[i].is_ascii_digit()
            || ((b[i] == b'-' || b[i] == b'.')
                && i + 1 < b.len()
                && (b[i + 1].is_ascii_digit() || b[i + 1] == b'.')))
            && (i == 0 || !(b[i - 1].is_ascii_alphabetic() || b[i - 1] == b'('));
        if l[i..].starts_with("nan") {
            nums.push(f64::NAN);
            shape.push('#');
            i += 3;
            continue;
        }
        if !start_num {
            shape.push(l[i..].chars().next().unwrap());
            i += l[i..].chars().next().unwrap().len_utf8();
            continue;
        }
        let mut j = i + 1;
        while j < b.len()
            && (b[j].is_ascii_digit()
                || b[j] == b'.'
                || ((b[j] == b'e' || b[j] == b'E')
                    && j + 1 < b.len()
                    && (b[j + 1] == b'+' || b[j + 1] == b'-' || b[j + 1].is_ascii_digit()))
                || ((b[j] == b'+' || b[j] == b'-') && (b[j - 1] == b'e' || b[j - 1] == b'E')))
        {
            j += 1;
        }
        nums.push(l[i..j].parse().unwrap());
        shape.push('#');
        i = j;
    }
    (shape, nums)
}

fn close(a: f64, b: f64, rel: f64, abs: f64) -> bool {
    (a.is_nan() && b.is_nan())
        || a == b
        || (a - b).abs() <= fs_spec::fmax(abs, rel * fs_spec::fmax(a.abs(), b.abs()))
}

/// Compare our Fourier lines with LTspice's log; returns (lines, exactly equal lines).
fn check(name: &str, cards: &[FourCard], noise: &[&str]) -> (usize, usize) {
    let raw = std::fs::read(fixtures().join(format!("{name}.raw"))).expect("fixture raw");
    let rf = fs_out::raw::read_raw(&raw).expect("raw");
    let plot = &rf.plots[0];
    assert_eq!(plot.kind, AnalysisKind::Tran);
    let ours = log_lines(cards, Some(plot));
    let lt_text = std::fs::read_to_string(fixtures().join(format!("{name}.log"))).unwrap();
    let lt: Vec<&str> = lt_text.lines().collect();
    // align: our first non-blank line in LTspice's log, minus our leading blank lines
    let lead = ours.iter().take_while(|l| l.is_empty()).count();
    let first = &ours[lead];
    let at = lt
        .iter()
        .position(|l| l == first)
        .unwrap_or_else(|| panic!("{name}: {first:?} not in LTspice's log"));
    assert!(at >= lead, "{name}: alignment");
    let lt = &lt[at - lead..];
    assert!(lt.len() >= ours.len(), "{name}: LTspice's log is shorter");
    let (mut exact, mut c1, mut block_noise) = (0, f64::NAN, false);
    let mut pending_dc: Option<(f64, f64, String)> = None;
    for (k, (o, l)) in ours.iter().zip(lt).enumerate() {
        if let Some(tr) = o.strip_prefix("Fourier components of ") {
            block_noise = noise.contains(&tr);
        }
        let (so, no) = split_numbers(o);
        let (sl, nl) = split_numbers(l);
        let ctx = format!("{name} line {k}\n ours {o:?}\n   lt {l:?}");
        // number widths differ when the digits do
        assert_eq!(so.replace(' ', ""), sl.replace(' ', ""), "shape {ctx}");
        let row = so.trim_start().starts_with("#   \t");
        if row && no[0] == 1.0 {
            c1 = nl[2];
            // DC to 6 digits, or within 1e-6 of the fundamental when it is near zero
            if let Some((a, b, c)) = pending_dc.take() {
                assert!(block_noise || close(a, b, 2e-6, 1e-6 * c1.abs()), "DC {c}");
            }
        }
        if o == l {
            exact += 1;
            continue;
        }
        if block_noise {
            continue;
        }
        if o.starts_with("DC component:") {
            pending_dc = Some((no[0], nl[0], ctx));
        } else if o.starts_with("Partial") || o.starts_with("Total") {
            // percent: 1e-5 relative, or 0.05 points: the distortion of a pure tone is
            // interpolation noise (LTspice 0.001275%, here 0.023277%: probe four_pf I(v7))
            assert!(close(no[0], nl[0], 1e-5, 5e-2), "{ctx}");
            if no.len() > 1 {
                assert!(close(no[1], nl[1], 1e-5, 2e-6), "PF {ctx}");
            }
        } else if row {
            // k, f, |c|, |c|/|c1|, phase, phase - phase1
            assert_eq!(no[0..2], nl[0..2], "{ctx}");
            let tiny = nl[2].abs() < 1e-5 * c1.abs() && no[2].abs() < 1e-5 * c1.abs();
            if tiny {
                continue;
            }
            // the last printed digit may differ at a rounding boundary
            assert!(close(no[2], nl[2], 1.5e-3, 0.0), "magnitude {ctx}");
            assert!(close(no[3], nl[3], 1.5e-3, 0.0), "normalized {ctx}");
            // phases of components below 1e-3 of the fundamental to 0.5 degree
            let ptol = if nl[2].abs() < 1e-3 * c1.abs() {
                0.5
            } else {
                0.011
            };
            for i in [4, 5] {
                let d = (no[i] - nl[i]).abs();
                assert!(d <= ptol || (d - 360.0).abs() <= ptol, "phase {ctx}");
            }
        } else {
            panic!("{ctx}");
        }
    }
    assert!(pending_dc.is_none(), "{name}: DC line without a table");
    eprintln!("{name}: {exact}/{} lines identical", ours.len());
    (ours.len(), exact)
}

#[test]
fn single_card_shapes() {
    // coarse grid (no maxstep): the interpolation decides the noise rows
    check("four_b2", &[card(1e3, 9, 1, &[("V(a)", None)])], &[]);
    // numdgt=15: double stored values
    check("four_b2d", &[card(1e3, 9, 1, &[("V(a)", None)])], &[]);
    // piecewise-linear square wave with 1 ns edges (exact data)
    check("four_sq", &[card(1e3, 20, 1, &[("V(sq)", None)])], &[]);
    // documented residual: 49.983717% here vs LTspice's 49.983394% (6.5e-6 relative)
    check("four_g10", &[card(1e3, 10, 1, &[("V(a)", None)])], &[]);
}

#[test]
fn multiple_cards_periods_and_pf() {
    let cards = [
        card(1e3, 9, 1, &[("V(a)", None)]),
        card(1e3, 7, 1, &[("V(a)", None)]),
        card(
            1e3,
            7,
            3,
            &[("V(a)", None), ("V(b)", None), ("I(v1)", Some(30.0))],
        ),
        card(1e3, 3, -1, &[("V(b)", None)]),
    ];
    check("four_b3", &cards, &[]);
}

#[test]
fn clamped_window_and_missing_trace() {
    let cards = [
        card(1e3, 3, 1, &[("V(b)", None)]),
        card(1e3, 3, 5, &[("V(b)", None)]),
        card(1e3, 3, 1, &[("V(nosuch)", None)]),
        card(300.0, 2, 1, &[("V(b)", None)]),
    ];
    check("four_l4", &cards, &[]);
}

#[test]
fn ignored_card_whole_run_zero_trace_many_harmonics() {
    let cards = [
        ignored(),
        card(1e3, 2, -1, &[("V(b)", None)]),
        card(1e3, 2, 1, &[("Ix(d1:1)", None)]),
        card(1e3, 2, 1, &[("V(z)", None)]),
        card(1e3, 101, 1, &[("V(b)", None)]),
    ];
    check("four_misc", &cards, &[]);
}

#[test]
fn power_factor_rule() {
    let cards = [card(
        1e3,
        2,
        1,
        &[
            ("I(v1)", Some(45.0)),
            ("I(v2)", Some(0.0)),
            ("I(v3)", None),
            ("I(v4)", Some(0.0)),
            ("I(v5)", Some(0.0)),
            ("I(v6)", None),
            ("I(v7)", Some(20.0)),
            ("V(b)", None),
            ("V(g)", None),
        ],
    )];
    // I(v4) (a 2 kHz source) and I(v6) (DC) have no 1 kHz content: their figures are noise
    check("four_pf", &cards, &["I(v4)", "I(v6)"]);
}

#[test]
fn trace_spelling_and_period_counts() {
    let cards = [
        card(
            1e3,
            2,
            1,
            &[
                ("V(b)", None),
                ("I(v1)", Some(0.0)),
                ("V(b)", None),
                ("I(r1)", None),
                ("V(x1:out)", None),
                ("I(x1:r2)", None),
            ],
        ),
        card(1e3, 2, 0, &[("V(b)", None)]),
        card(1e3, 2, 2, &[("V(b)", None)]),
        ignored(),
        card(1e3, 2, -2, &[("V(b)", None)]),
    ];
    check("four_names", &cards, &[]);
}
