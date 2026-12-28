//! `.tran ... steady` end to end: the run ends at its steady state, never before one.
mod common;

use common::{Run, meas_lines, real, try_run_text};

const BUCK: &str = "Vin vin 0 12
Vg gate 0 PULSE(0 5 0 100n 100n 4.9u 10u)
S1 vin sw gate 0 SWH
S2 sw 0 0 gate SWL
L1 sw out 100u
C1 out 0 10u
R1 out 0 {R}
.param R=5
.model SWH SW(Ron=10m Roff=100meg Vt=2.5 Vh=0)
.model SWL SW(Ron=10m Roff=100meg Vt=-2.5 Vh=0)
.options plotwinsize=0 numdgt=15
";
const T: f64 = 1e-5;

fn run(name: &str, cards: &str, args: &[&str]) -> Run {
    let text = format!("* {name}\n{cards}\n.end\n");
    try_run_text(name, &text, args).unwrap()
}

fn message(r: &Run) -> String {
    let l = (r.log.lines()).find(|l| l.contains("Steady state:") || l.contains("lt:tran:steady"));
    l.unwrap_or_else(|| panic!("no message in {}", r.log))
        .to_string()
}

fn meas(r: &Run, name: &str) -> f64 {
    let v = meas_lines(r.log.lines());
    v.iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("{name}: {}", r.log))
        .1
}

fn end(r: &Run) -> f64 {
    *real(&r.plots[0], "time").last().unwrap()
}

/// Mean and RMS of a column over the last `span` of the run.
fn tail(r: &Run, col: &str, span: f64) -> [f64; 2] {
    let (t, y) = (real(&r.plots[0], "time"), real(&r.plots[0], col));
    let m = fs_analysis::cycles::metrics(t, y, end(r) - span, end(r));
    [m.mean, m.rms]
}

#[test]
fn the_window_is_the_steady_state_and_starts_at_zero() {
    let card = "\n.meas tran va AVG V(out)\n.meas tran t1 WHEN V(out)=1 RISE=1";
    let w = run("win", &format!("{BUCK}.tran 20m steady{card}"), &[]);
    let m = message(&w);
    assert!(
        m.contains("stopped at") && m.contains("last 10 periods"),
        "{m}"
    );
    // ten whole periods on an axis that starts at 0, as LTspice's
    let t = real(&w.plots[0], "time");
    assert!(
        t[0] == 0.0 && (end(&w) - 10.0 * T).abs() < 1e-12,
        "{:e}",
        end(&w)
    );
    // `.meas` sees this window only: the start-up crossing is not in it
    assert!(!w.log.lines().any(|l| l.starts_with("t1:")), "{}", w.log);
    let full = run("winf", &format!("{BUCK}.tran 20m"), &[]);
    let truth = tail(&full, "v(out)", 10.0 * T);
    assert!((meas(&w, "va") - truth[0]).abs() < 1e-3 * truth[0]);
    for col in ["v(out)", "i(l1)"] {
        let (a, b) = (tail(&w, col, 10.0 * T), tail(&full, col, 10.0 * T));
        for (a, b) in a.iter().zip(&b) {
            assert!((a - b).abs() <= 1e-3 * b.abs(), "{col}: {a} {b}");
        }
    }
}

#[test]
fn nodiscard_is_the_full_run_up_to_the_stop() {
    let n = run("nod", &format!("{BUCK}.tran 20m steady nodiscard"), &[]);
    let f = run("nodf", &format!("{BUCK}.tran 20m"), &[]);
    assert!(end(&n) < 5e-3, "{:e}", end(&n));
    // the breakpoint at the end is the only difference
    for col in ["time", "v(out)", "i(l1)", "v(sw)"] {
        let (a, b) = (real(&n.plots[0], col), real(&f.plots[0], col));
        let k = real(&n.plots[0], "time").partition_point(|&t| t < end(&n) - 0.5 * T);
        assert!(k > 1000 && a[..k] == b[..k], "{col}");
    }
}

/// The transformer's DC current decays over 25 mains periods and more; two periods look
/// the same long before it is gone.
#[test]
fn a_slow_part_holds_the_stop_back() {
    let card = "V1 a 0 SIN(0 325 50)\nR1 a b 20\nL1 b 0 10\nR2 b c 1k\nD1 c d D\nC1 d 0 10u\n\
                R3 d 0 10k\n.model D D(Is=1n N=1.8 Rs=0.1)\n.options plotwinsize=0 numdgt=15\n";
    let s = run("slow", &format!("{card}.tran 0 14 0 200u steady"), &[]);
    let f = run("slowf", &format!("{card}.tran 0 14 0 200u"), &[]);
    let m = message(&s);
    assert!(m.contains("stopped at"), "{m}");
    let peak = 0.15;
    for (a, b) in tail(&s, "i(l1)", 0.2).iter().zip(tail(&f, "i(l1)", 0.2)) {
        assert!((a - b).abs() <= 1e-3 * peak, "{a} {b}: {m}");
    }
}

#[test]
fn no_early_stop_without_proof() {
    for (name, cards, why) in [
        // a load step comes later; a slow part of 10 s in a run of 20 ms
        ("time", "B1 out 0 I=if(time>15m,1,0)\n", "reads `time`"),
        (
            "hid",
            "R9 out z 10meg\nC9 z 0 1u\n.ic V(z)=5.5\n",
            "V(z) drifts",
        ),
        (
            "beat",
            "I2 out 0 SIN(0 0.5 1234.5)\n",
            "no usable common multiple",
        ),
        ("pwl", "I2 out 0 PWL(0 0 1 1)\n", "I2 changes up to the end"),
    ] {
        let r = run(name, &format!("{BUCK}{cards}.tran 20m steady"), &[]);
        let m = message(&r);
        assert!(
            m.contains("NOTICE") && m.to_lowercase().contains(&why.to_lowercase()),
            "{m}"
        );
        assert_eq!(end(&r), 20e-3, "{name}");
        assert_eq!(real(&r.plots[0], "time")[0], 0.0);
    }
    // a rectifier with about 50 points per period: the time step is what differs
    let rect = "V1 a 0 SIN(0 20 50)\nD1 a b D\nL1 b c 50m Rser=0.5\nD2 0 b D\nC1 c 0 4700u\n\
                R1 c 0 50\n.model D D(Is=1n N=1.5 Rs=20m)\n.options plotwinsize=0 numdgt=15\n";
    let r = run("rect", &format!("{rect}.tran 0 6 0 steady"), &[]);
    assert!(
        message(&r).contains("a smaller maximum time step"),
        "{}",
        message(&r)
    );
    let r = run("rectf", &format!("{rect}.tran 0 6 0 50u steady"), &[]);
    assert!(message(&r).contains("stopped at"), "{}", message(&r));
    // no period at all
    let r = run(
        "rc",
        "V1 a 0 1\nR1 a b 1k\nC1 b 0 1n ic=0\n.tran 1m steady",
        &[],
    );
    assert!(
        message(&r).contains("no period to compare"),
        "{}",
        message(&r)
    );
    assert_eq!(end(&r), 1e-3);
}

#[test]
fn a_run_goes_past_its_last_event() {
    let step = "I2 out 0 PWL(0 0 5m 0 5.001m 1)\n";
    let r = run(
        "ev",
        &format!("{BUCK}{step}.tran 20m steady nodiscard"),
        &[],
    );
    assert!(end(&r) > 5.2e-3 && end(&r) < 19e-3, "{}", message(&r));
    let i = tail(&r, "i(l1)", 10.0 * T)[0];
    assert!((i - 2.2).abs() < 0.02, "{i}");
}

#[test]
fn an_oscillator_has_its_own_clock() {
    let vdp = "C1 v 0 1u\nL1 v 0 1m\nB1 v 0 I=V(v)*V(v)*V(v)*10m-V(v)*10m\n.ic V(v)=10m\n\
               .options plotwinsize=0 numdgt=15\n";
    let r = run("vdp", &format!("{vdp}.tran 0 200m 0 2u steady"), &[]);
    let m = message(&r);
    assert!(m.contains("stopped at"), "{m}");
    // 10 periods of 2 pi sqrt(LC)
    assert!(
        (end(&r) / (20.0 * std::f64::consts::PI * 31.623e-6) - 1.0).abs() < 0.2,
        "{m}"
    );
}

#[test]
fn step_points_stop_on_their_own_and_jobs_change_nothing() {
    let cards =
        format!("{BUCK}.step param R list 5 20\n.tran 20m steady\n.meas tran va AVG V(out)");
    let a = run("step", &cards, &["--jobs", "1"]);
    let b = run("step", &cards, &["--jobs", "2"]);
    let c = run("step", &cards, &["--mode", "check"]);
    assert_eq!(
        a.log
            .lines()
            .filter(|l| l.contains("Steady state:"))
            .count(),
        2
    );
    for o in [&b, &c] {
        assert_eq!(a.plots.len(), o.plots.len());
        for (p, q) in a.plots.iter().zip(&o.plots) {
            for col in ["time", "v(out)", "i(l1)"] {
                assert_eq!(real(p, col), real(q, col), "{col}");
            }
        }
    }
}

#[test]
fn sstol_sets_the_tolerance() {
    let stop = |tol: &str| {
        end(&run(
            "tol",
            &format!("{BUCK}.options sstol={tol}\n.tran 20m steady nodiscard"),
            &[],
        ))
    };
    assert!(stop("0.01") < stop("1e-4"));
    for bad in ["0", "0.5", "-1"] {
        let text = format!("* bad\n{BUCK}.options sstol={bad}\n.tran 1m steady\n.end\n");
        let e = try_run_text("bad", &text, &[]);
        assert!(e.err().unwrap().contains("sstol"));
    }
}
