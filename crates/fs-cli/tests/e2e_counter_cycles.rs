//! COUNTER `cycles` from the circuit: `cycles`
//! given as `{V(x)}` / `3+V(x)` is evaluated at run time and rounded halves away from zero.
//! Expectations: LTspice 17.2.4 edge instants of the counter-cycles probe deck (with
//! Q = n7 through Ref = 2.5): the first 14 rising and falling
//! edges per output, rounded to 1 ns there (`edges.py`). A cycles value that changes during
//! the transient runs, except a downward step to a count n >= 2N (not measured); that
//! one, one that rounds below 1 and a `uic` transient decline the run (exit 3). Every accepted
//! deck also runs in check mode.

mod common;

use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

use fs_out::plot::{Column, Plot};
use fs_out::raw::read_raw;

thread_local! {
    /// The last [`run`] left a .raw or .log next to the deck.
    static LEFT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// `fastspice -b --mode m` on the deck text: `(exit, stderr, plot)`.
fn run(name: &str, text: &str, mode: &str) -> (i32, String, Option<Plot>) {
    let dir: PathBuf =
        std::env::temp_dir().join(format!("fs-e2e-cyc-{name}-{mode}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(["--mode", mode])
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let plot = std::fs::read(deck.with_extension("raw"))
        .ok()
        .and_then(|b| read_raw(&b).ok())
        .map(|mut r| r.plots.remove(0));
    // main 04:3x: a declined run leaves no result file (raw or log with .meas) behind; its
    // `.log` is LTspice's short failure log: `Fatal Error:` lines, never finished
    let finished_log = std::fs::read(deck.with_extension("log")).is_ok_and(|b| {
        let l = fs_out::log::decode_log(&b);
        !l.contains("Fatal Error:") || l.contains("elapsed time")
    });
    let left = deck.with_extension("raw").exists() || finished_log;
    LEFT.with(|l| l.set(left));
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        plot,
    )
}

/// Rising and falling crossings of `col` through `mid` (linear interpolation), in µs.
fn edges(p: &Plot, col: &str, mid: f64) -> (Vec<f64>, Vec<f64>) {
    let (t, v) = match (p.column("time"), p.column(col)) {
        (_, Some(Column::Real(v))) => (p.x(), v),
        _ => panic!("no column {col}: {:?}", p.names),
    };
    let (mut r, mut f) = (Vec::new(), Vec::new());
    for i in 1..t.len() {
        let (a, b) = (v[i - 1] - mid, v[i] - mid);
        if (a < 0.0) != (b < 0.0) {
            let x = (t[i - 1] + (t[i] - t[i - 1]) * a / (a - b)) * 1e6;
            if b >= 0.0 { r.push(x) } else { f.push(x) }
        }
    }
    (r, f)
}

const STIM: &str = "Vck ck 0 PULSE(0 5 0.5u 1n 1n 0.1u 0.2u)
V3 n3 0 3
V25 n25 0 2.5
V24 n24 0 2.4
V26 n26 0 2.6
V35 n35 0 3.5
V05 n05 0 0.5
";

/// LTspice 17.2.4: the first 14 rising / falling edges in µs of the outputs of
/// the counter-cycles probe decks with constant cycles: N = 3 (`3`, `{V(n3)}`,
/// `{V(n25)}` = 2.5, `{V(n26)}` = 2.6, `V(n3)`), N = 2 (`{V(n24)}` = 2.4) and N = 4
/// (`{V(n35)}` = 3.5, `3+V(n05)`).
const N3_R: [f64; 14] = [
    0.901, 1.501, 2.101, 2.701, 3.301, 3.901, 4.501, 5.101, 5.701, 6.301, 6.901, 7.501, 8.101,
    8.701,
];
const N3_F: [f64; 14] = [
    0.501, 1.101, 1.701, 2.301, 2.901, 3.501, 4.101, 4.701, 5.301, 5.901, 6.501, 7.101, 7.701,
    8.301,
];
const N2_R: [f64; 14] = [
    0.701, 1.101, 1.501, 1.901, 2.301, 2.701, 3.101, 3.501, 3.901, 4.301, 4.701, 5.101, 5.501,
    5.901,
];
const N2_F: [f64; 14] = [
    0.501, 0.901, 1.301, 1.701, 2.101, 2.501, 2.901, 3.301, 3.701, 4.101, 4.501, 4.901, 5.301,
    5.701,
];
const N4_R: [f64; 12] = [
    1.101, 1.901, 2.701, 3.501, 4.301, 5.101, 5.901, 6.701, 7.501, 8.301, 9.101, 9.901,
];
const N4_F: [f64; 12] = [
    0.701, 1.501, 2.301, 3.101, 3.901, 4.701, 5.501, 6.301, 7.101, 7.901, 8.701, 9.501,
];

/// Edges agree with LTspice's (printed to 1 ns) within 3 ns, in count and instant.
fn agree(p: &Plot, col: &str, want_r: &[f64], want_f: &[f64]) {
    let (r, f) = edges(p, col, 2.5);
    for (what, got, want) in [("rise", &r, want_r), ("fall", &f, want_f)] {
        assert!(
            got.len() >= want.len(),
            "{col} {what}: {got:?} vs LTspice {want:?}"
        );
        for (g, w) in got.iter().zip(want) {
            assert!(
                (g - w).abs() < 3e-3,
                "{col} {what}: {got:?} vs LTspice {want:?}"
            );
        }
    }
}

/// (spec 4.5): constant cycles from the circuit, rounded halves away from zero, with the
/// default phases of the rounded N, match LTspice; T0 ≡ T1 in check mode.
#[test]
fn counter_cycles_from_circuit_match_ltspice() {
    let text = format!(
        "* COUNTER cycles from node voltages (LTspice counter-cycles probes)
{STIM}A0 ck 0 0 0 0 qn0 q0 0 COUNTER Vhigh=5 Ref=2.5 cycles=3
A1 ck 0 0 0 0 qn1 q1 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(n3)}}
A2 ck 0 0 0 0 qn2 q2 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(n25)}}
A3 ck 0 0 0 0 qn3 q3 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(n24)}}
A4 ck 0 0 0 0 qn4 q4 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(n26)}}
A5 ck 0 0 0 0 qn5 q5 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(n35)}}
A7 ck 0 0 0 0 qn7 q7 0 COUNTER Vhigh=5 Ref=2.5 cycles=3+V(n05)
A8 ck 0 0 0 0 qn8 q8 0 COUNTER Vhigh=5 Ref=2.5 cycles=V(n3)
A9 ck 0 0 0 0 qn9 q9 0 COUNTER Vhigh=5 Ref=2.5 cycles=2.5
R0 q0 0 1Meg
R1 q1 0 1Meg
R2 q2 0 1Meg
R3 q3 0 1Meg
R4 q4 0 1Meg
R5 q5 0 1Meg
R7 q7 0 1Meg
R8 q8 0 1Meg
R9 q9 0 1Meg
.tran 0 10u 0 5n
.end
"
    );
    let (rc, err, plot) = run("const", &text, "run");
    assert_eq!(rc, 0, "{err}");
    let p = plot.expect("raw");
    for c in ["v(q0)", "v(q1)", "v(q2)", "v(q4)", "v(q8)", "v(q9)"] {
        agree(&p, c, &N3_R, &N3_F);
    }
    agree(&p, "v(q3)", &N2_R, &N2_F);
    for c in ["v(q5)", "v(q7)"] {
        agree(&p, c, &N4_R, &N4_F);
    }
    let (rc, err, _) = run("const", &text, "check");
    assert_eq!(rc, 0, "check mode: {err}");
}

/// A cycles from the circuit that steps N up during the transient runs
/// (the count advances with the N current at each clock): rc 0 in run and check mode, no
/// decline key, the N = 3 edges of LTspice before the step and a period of 5 clocks (1 µs)
/// after it. LTspice's own edges of N changes are pinned in e2e_counter_clk (counter_vcycles).
#[test]
fn counter_cycles_stepped_up_runs_with_the_new_period() {
    let text = "* cycles 3->5 at 5.055u\nVck ck 0 PULSE(0 5 0.5u 1n 1n 0.1u 0.2u)\n\
                Vs ns 0 PWL(0 3 5.05u 3 5.06u 5)\nA1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 \
                Ref=2.5 cycles={V(ns)}\nR1 q 0 1Meg\n.tran 0 10u 0 5n\n.end\n";
    for mode in ["run", "check"] {
        let (rc, err, _) = run("up35", text, mode);
        assert_eq!(rc, 0, "{mode}: {err}");
        assert!(!err.contains("lt:adev:"), "{mode}: {err}");
    }
    let (_, _, plot) = run("up35", text, "run");
    let (r, f) = edges(&plot.expect("raw"), "v(q)", 2.5);
    let before = |e: &[f64]| e.iter().copied().filter(|&x| x < 5.05).collect::<Vec<_>>();
    let want_r: Vec<f64> = N3_R.iter().copied().filter(|&x| x < 5.05).collect();
    let want_f: Vec<f64> = N3_F.iter().copied().filter(|&x| x < 5.05).collect();
    for (got, want) in [(before(&r), want_r), (before(&f), want_f)] {
        assert_eq!(got.len(), want.len(), "N = 3 part: {got:?} vs {want:?}");
        for (g, w) in got.iter().zip(&want) {
            assert!((g - w).abs() <= 3e-3, "N = 3 part: {got:?} vs {want:?}");
        }
    }
    for e in [&r, &f] {
        let after: Vec<f64> = e.iter().copied().filter(|&x| x > 5.2).collect();
        assert!(after.len() >= 4, "too few edges after the step: {e:?}");
        for w in after.windows(2) {
            assert!((w[1] - w[0] - 1.0).abs() <= 3e-3, "N = 5 period: {e:?}");
        }
    }
}

/// A cycles from the circuit that steps N down below half the count (n >= 2N: not measured),
/// rounds below 1, or runs without an operating point declines the run with its key (exit 3),
/// in run and check mode.
#[test]
fn counter_cycles_unmeasured_cases_decline_the_run() {
    let cases = [
        (
            "Vs ns 0 PWL(0 20 2.05u 20 2.06u 2)\nA1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 Ref=2.5 \
             cycles={V(ns)}\n.tran 0 10u 0 5n",
            "lt:adev:cycles-changed",
        ),
        (
            "Vs ns 0 0.4\nA1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 Ref=2.5 cycles={V(ns)}\n\
             .tran 0 10u 0 5n",
            "lt:adev:cycles-invalid",
        ),
        (
            "Vs ns 0 3\nA1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 Ref=2.5 cycles={V(ns)}\n\
             .tran 0 10u 0 5n uic",
            "lt:adev:cycles-uic",
        ),
        (
            "Vs ns 0 3\nA1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 Ref=2.5 cycles={abs(V(ns))}\n\
             .tran 0 10u 0 5n",
            "lt:adev:value:cycles",
        ),
    ];
    for (i, (body, key)) in cases.iter().enumerate() {
        let text = format!(
            "* run decline {i}\nVck ck 0 PULSE(0 5 0.5u 1n 1n 0.1u 0.2u)\n{body}\n\
             R1 q 0 1Meg\n.end\n"
        );
        for mode in ["run", "check"] {
            let (rc, err, plot) = run(&format!("decl{i}"), &text, mode);
            assert_eq!(rc, 3, "{key} {mode}: {err}");
            assert!(
                plot.is_none() && !LEFT.with(|l| l.get()),
                "{key} {mode}: a declined run left a raw/log behind"
            );
            assert!(err.contains(key), "{key} {mode}: {err}");
        }
    }
}

/// The operating point's N is used: cycles read from an A-device output that is constant (a
/// BUF of a DC level) behaves as the literal (consistency, no LTspice fixture).
#[test]
fn counter_cycles_from_a_device_output_use_the_op_value() {
    let text = format!(
        "* COUNTER cycles from a BUF output (Vhigh=3)
{STIM}Ah n3 0 0 0 0 0 b 0 BUF Vhigh=3 Ref=1.5
A0 ck 0 0 0 0 qn0 q0 0 COUNTER Vhigh=5 Ref=2.5 cycles={{V(b)}}
R0 q0 0 1Meg
Rb b 0 1Meg
.tran 0 10u 0 5n
.end
"
    );
    let (rc, err, plot) = run("buf", &text, "run");
    assert_eq!(rc, 0, "{err}");
    agree(&plot.expect("raw"), "v(q0)", &N3_R, &N3_F);
}

/// Spec 4.5: a two-channel part whose second channel is the
/// first channel's clock divided by a COUNTER with `cycles={V(div)}`, the DIV pin settling from
/// 2 V through 3 V to 4 V during the transient (upward N steps; LTspice 17.2.4 runs the vendor
/// carriers of this shape with a 4.000x second-channel period). After the DIV pin settles the
/// second channel's period is N = 4 times the first's, in run and in check mode.
#[test]
fn counter_cycles_div_pin_divides_the_second_channel() {
    let text = "* DIV-pin run-time N, two channels\n\
                Vck ck 0 PULSE(0 5 0 1n 1n 0.5u 1u)\n\
                Vd dv 0 PWL(0 2 3u 4)\nRd dv div 1k\nCd div 0 1n\n\
                A1 ck 0 0 0 0 qn q 0 COUNTER Vhigh=5 Ref=2.5 cycles={V(div)}\n\
                R1 q 0 1Meg\n.tran 0 40u 0 5n\n.end\n";
    let median_period = |e: &[f64]| {
        let mut d: Vec<f64> = e
            .windows(2)
            .filter(|w| w[0] > 20.0)
            .map(|w| w[1] - w[0])
            .collect();
        assert!(d.len() >= 3, "too few edges after 20 us: {e:?}");
        d.sort_by(f64::total_cmp);
        d[d.len() / 2]
    };
    for mode in ["run", "check"] {
        let (rc, err, plot) = run("divpin", text, mode);
        assert_eq!(rc, 0, "{mode}: {err}");
        assert!(!err.contains("lt:adev:"), "{mode}: {err}");
        let p = plot.unwrap_or_else(|| panic!("{mode}: no raw"));
        let (r1, _) = edges(&p, "v(ck)", 2.5);
        let (r2, _) = edges(&p, "v(q)", 2.5);
        let ratio = median_period(&r2) / median_period(&r1);
        assert!(
            (ratio - 4.0).abs() <= 0.008,
            "{mode}: period ratio {ratio}, want 4"
        );
    }
}
