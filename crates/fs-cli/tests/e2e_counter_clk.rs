//! COUNTER `clkoffset` end to end on a synthetic deck.
//! LTspice 17.2.4 refuses a plain-text COUNTER, so the law was measured black-box through the
//! LTC1629-PG carrier (its CLKOUT pin is the COUNTER's n5; `cycles=12`, `clkoffset` from the
//! PHASEMD pin): CLKOUT rises 2.93 / 1.93 / 3.90 counts after TG1 (whose driver delay is the
//! 0.07-count deficit) for PHASEMD float / GND / INTVcc and stays on for floor(N/2) counts. The
//! expectation here is that law: n5 on while `(n − round(clkoffset)) mod N < floor(N/2)`, for a
//! constant and for a run-time `clkoffset=V(x)`. Every deck also runs in check mode under both
//! specs.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

fn run(name: &str, text: &str, mode: &str, spec: Option<&str>) -> (i32, String, Option<Plot>) {
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "fs-e2e-cntclk-{name}-{mode}-{}-{}",
        spec.unwrap_or("default"),
        common::tmp_tag()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(["--mode", mode])
        .args(spec.map(|s| ["--spec", s]).into_iter().flatten())
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .map(|b| read_raw(&b).expect("our raw readable").plots.remove(0));
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    )
}

fn col<'a>(p: &'a Plot, c: &str) -> &'a [f64] {
    match p.column(c) {
        Some(Column::Real(v)) => v,
        _ => panic!("no column {c}: {:?}", p.names),
    }
}

/// Rising (`true`) and falling crossings of `|c|` through `mid`, linearly interpolated.
fn edges(p: &Plot, c: &str, mid: f64) -> Vec<(bool, f64)> {
    let (t, v) = (p.x(), col(p, c));
    let mut e = Vec::new();
    for i in 1..t.len() {
        let (a, b) = (v[i - 1].abs() - mid, v[i].abs() - mid);
        if (a < 0.0) != (b < 0.0) {
            e.push((b >= 0.0, t[i - 1] + (t[i] - t[i - 1]) * a / (a - b)));
        }
    }
    e
}

const DECK: &str = "* COUNTER clkoffset (extgap11)
V1 clk 0 PULSE(0 1 0 1n 1n 0.5u 1u)
Vx x 0 2.4
A1 clk 0 0 0 n5a qb1 q1 0 COUNTER cycles=12 clkoffset=3
R1 n5a 0 1k
A2 clk 0 0 0 n5b qb2 q2 0 COUNTER cycles=12 clkoffset=V(x)
R2 n5b 0 1k
A3 clk 0 0 0 n5c qb3 q3 0 COUNTER cycles=12
R3 n5c 0 1k
A4 clk 0 0 0 n5d qb4 q4 0 COUNTER cycles=12 clkoffset=-13
R4 n5d 0 1k
.tran 0 40u 0 10n
.end
";

/// n5 of each COUNTER rises `shift` clocks (1 us) after its Phi1 (n7) rises and stays on
/// floor(12/2) = 6 clocks.
#[test]
fn clkoffset_shifts_n5() {
    for spec in ["FSSPEC-1", "FSSPEC-2"] {
        let (code, err, _) = run("cntclk", DECK, "check", Some(spec));
        assert_eq!(code, 0, "check mode ({spec}) failed: {err}");
    }
    let (code, err, plot) = run("cntclk", DECK, "run", None);
    assert_eq!(code, 0, "{err}");
    let p = plot.expect("raw");
    // shift: 3 (constant), round(2.4) = 2 (run-time), 0 (none), -13 mod 12 = 11
    for (n5, q, shift) in [
        ("v(n5a)", "v(q1)", 3.0),
        ("v(n5b)", "v(q2)", 2.0),
        ("v(n5c)", "v(q3)", 0.0),
        ("v(n5d)", "v(q4)", 11.0),
    ] {
        let qr: Vec<f64> = edges(&p, q, 0.5)
            .into_iter()
            .filter(|e| e.0)
            .map(|e| e.1)
            .collect();
        let e5 = edges(&p, n5, 0.5);
        let r5: Vec<f64> = e5.iter().filter(|e| e.0).map(|e| e.1).collect();
        assert!(
            qr.len() >= 2 && r5.len() >= 2,
            "{n5}: q rises {qr:?}, n5 rises {r5:?}"
        );
        for &t in &r5 {
            let d = qr
                .iter()
                .map(|&a| (t - a - shift * 1e-6).abs())
                .fold(f64::INFINITY, fs_spec::fmin);
            // a rise at t < shift us has no Phi1 rise before it: compare with the next period
            let d = fs_spec::fmin(
                d,
                qr.iter()
                    .map(|&a| (t + 12e-6 - a - shift * 1e-6).abs())
                    .fold(f64::INFINITY, fs_spec::fmin),
            );
            assert!(
                d < 20e-9,
                "{n5}: n5 rise at {t:e} is not {shift} clocks after a Phi1 rise ({qr:?})"
            );
        }
        for w in e5.windows(2).filter(|w| w[0].0 && !w[1].0) {
            let on = w[1].1 - w[0].1;
            assert!(
                (on - 6e-6).abs() < 20e-9,
                "{n5}: n5 on for {on:e} s, want 6 clocks"
            );
        }
    }
}

/// probe counter_vcycles: ten COUNTERs with `cycles=V(x)` stepped 3->5, 5->3 and
/// 3->2->3 at different count phases.
const COUNTER_VCYCLES: &str = "* COUNTER cycles=V() changing during the run
Vck ck 0 PULSE(0 5 0.5u 1n 1n 0.1u 0.2u)
Vu1 u1 0 PWL(0 3 5.05u 3 5.051u 5)
Vu2 u2 0 PWL(0 3 5.25u 3 5.251u 5)
Vu3 u3 0 PWL(0 3 5.45u 3 5.451u 5)
Vu4 u4 0 PWL(0 3 5.15u 3 5.151u 5)
Vd1 d1 0 PWL(0 5 5.05u 5 5.051u 3)
Vd2 d2 0 PWL(0 5 5.25u 5 5.251u 3)
Vd3 d3 0 PWL(0 5 5.45u 5 5.451u 3)
Vd4 d4 0 PWL(0 5 5.65u 5 5.651u 3)
Vd5 d5 0 PWL(0 5 5.85u 5 5.851u 3)
Vh1 h1 0 PWL(0 3 5.05u 3 5.051u 2.4 6.05u 2.4 6.051u 2.6)
A1 ck 0 0 0 0 qn1 q1 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(u1)
A2 ck 0 0 0 0 qn2 q2 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(u2)
A3 ck 0 0 0 0 qn3 q3 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(u3)
A4 ck 0 0 0 0 qn4 q4 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(u4)
A5 ck 0 0 0 0 qn5 q5 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(d1)
A6 ck 0 0 0 0 qn6 q6 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(d2)
A7 ck 0 0 0 0 qn7 q7 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(d3)
A8 ck 0 0 0 0 qn8 q8 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(d4)
A9 ck 0 0 0 0 qn9 q9 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(d5)
A10 ck 0 0 0 0 qn10 q10 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(h1)
R1 q1 0 1Meg
R2 q2 0 1Meg
R3 q3 0 1Meg
R4 q4 0 1Meg
R5 q5 0 1Meg
R6 q6 0 1Meg
R7 q7 0 1Meg
R8 q8 0 1Meg
R9 q9 0 1Meg
R10 q10 0 1Meg
.tran 0 10u 0 5n
.save V(q1) V(q2) V(q3) V(q4) V(q5) V(q6) V(q7) V(q8) V(q9) V(q10) V(ck)
.end
";

/// LTspice 17.2.4 edges (us, 3 decimals) of q1..q10 through 2.5 V in [4, 9] us
/// (analysis): (column, rising, falling).
#[rustfmt::skip]
const COUNTER_VCYCLES_LT: &[(&str, &[f64], &[f64])] = &[
    ("v(q1)", &[4.501, 5.501, 6.501, 7.501, 8.501], &[4.101, 4.701, 5.901, 6.901, 7.901, 8.901]),
    ("v(q2)", &[4.501, 5.101, 6.101, 7.101, 8.101], &[4.101, 4.701, 5.501, 6.501, 7.501, 8.501]),
    ("v(q3)", &[4.501, 5.101, 5.450, 6.101, 7.101, 8.101], &[4.101, 4.701, 5.301, 5.501, 6.501, 7.501, 8.501]),
    ("v(q4)", &[4.501, 5.101, 6.101, 7.101, 8.101], &[4.101, 4.701, 5.501, 6.501, 7.501, 8.501]),
    ("v(q5)", &[4.301, 5.051, 5.701, 6.301, 6.901, 7.501, 8.101, 8.701], &[4.701, 5.301, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901]),
    ("v(q6)", &[4.301, 5.250, 5.301, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901], &[4.701, 5.251, 5.501, 6.101, 6.701, 7.301, 7.901, 8.501]),
    ("v(q7)", &[4.301, 5.301, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901], &[4.701, 5.501, 6.101, 6.701, 7.301, 7.901, 8.501]),
    ("v(q8)", &[4.301, 5.301, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901], &[4.701, 5.651, 6.101, 6.701, 7.301, 7.901, 8.501]),
    ("v(q9)", &[4.301, 5.301, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901], &[4.701, 5.701, 6.101, 6.701, 7.301, 7.901, 8.501]),
    ("v(q10)", &[4.501, 5.051, 5.501, 5.901, 6.501, 7.101, 7.701, 8.301, 8.901], &[4.101, 4.701, 5.301, 5.701, 6.101, 6.701, 7.301, 7.901, 8.501]),
];

/// Spec 4.5: a run-time N that changes during the transient. The count
/// wraps at the N current at each clock (`n := 0 if n + 1 >= N`), the outputs follow `n mod N`
/// under the current N and switch the moment `round(V)` changes (q3: 3->5 at 5.4503 us gives an
/// edge at 5.450 us; q6: 5->4->3 inside 1 ns gives two edges). Every edge of the ten COUNTERs
/// lies within 3 ns of LTspice's (its edges are rounded to 1 ns, its step is at most 5 ns).
#[test]
fn cycles_change_switches_at_once() {
    for spec in ["FSSPEC-1", "FSSPEC-2"] {
        let (code, err, _) = run("counter_vcycles", COUNTER_VCYCLES, "check", Some(spec));
        assert_eq!(code, 0, "check mode ({spec}) failed: {err}");
    }
    let (code, err, plot) = run("counter_vcycles", COUNTER_VCYCLES, "run", None);
    assert_eq!(code, 0, "{err}");
    let p = plot.expect("raw");
    for &(c, rise, fall) in COUNTER_VCYCLES_LT {
        let got: Vec<(bool, f64)> = edges(&p, c, 2.5)
            .into_iter()
            .filter(|e| (4e-6..9e-6).contains(&e.1))
            .collect();
        let mut want: Vec<(bool, f64)> = rise
            .iter()
            .map(|&t| (true, t * 1e-6))
            .chain(fall.iter().map(|&t| (false, t * 1e-6)))
            .collect();
        want.sort_by(|a, b| a.1.total_cmp(&b.1));
        assert_eq!(got.len(), want.len(), "{c}: {got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!(
                g.0 == w.0 && (g.1 - w.1).abs() < 3e-9,
                "{c}: {got:?} vs {want:?}"
            );
        }
    }
}
