//! End to end: Laplace functions without a form of fractions in `.tran`, as a sum of first-order terms,
//! and the `U` element with a LAPLACE model of SIMetrix files (fs-dev)
//! The references are closed forms of this file or numerical inverse Laplace transforms
//! (Talbot's contour, in Python; checked with a second method). The decks also run in check mode.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;

use common::{Run, complex, interp, real, try_run_text};
use std::f64::consts::PI;

/// A coil whose resistance rises with sqrt(f), and one whose inductance falls with ln(f).
const HALF: &str = "EXPR=\"1/(0.0014*sqrt(S/(2*PI)))\" conv_n=19";
const COIL: &str = "EXPR=\"1/(S*1e-6*(2.2-(0.00524*LN(9.82e-6*(S/(2*PI))))))\"";
/// `V(a)` across the element, a second one with the same model in series with 1 Ohm.
fn deck(model: &str, src: &str, rest: &str) -> String {
    format!(
        "* U\nV1 a 0 {src}\nU1 a 0 a 0 M voltage_mode=0\nR1 a b 1\nX1 b 0 part\n\
         .subckt part p n params: vm=0\nU1 p n p n M voltage_mode={{vm}}\n.ends\n\
         .model M LAPLACE {model}\n.options plotwinsize=0\n{rest}\n.end\n"
    )
}
const STEP: &str = "PULSE(0 1 1u 1n 1n 1 2)";

fn run(text: &str) -> Run {
    let go = |a: &[&str]| try_run_text("lapsum", text, a).unwrap_or_else(|e| panic!("{e}\n{text}"));
    go(&["--mode", "check"]);
    go(&["--raw-double"])
}

fn refusal(text: &str) -> String {
    match try_run_text("lapsum", text, &[]) {
        Ok(_) => panic!("runs:\n{text}"),
        Err(e) => e,
    }
}

const T: [f64; 5] = [0.02e-6, 0.1e-6, 1e-6, 4e-6, 9e-6];

/// The current of a step of 1 V, and the voltage of `1/(1+sqrt(s*1u))`, at largest steps of 50 ns and
/// 2 ns and both methods.
#[test]
fn step_responses() {
    // 1/sqrt(s) on the ramp of 1 ns, from t^(3/2)
    let half = T.map(|t| {
        let y = |t: f64| (2.0 * PI).sqrt() / 0.0014 * 4.0 / (3.0 * PI.sqrt()) * t.powf(1.5);
        (y(t) - y(t - 1e-9)) / 1e-9
    });
    let coil = [
        0.00896625194,
        0.04557194051,
        0.4552597051,
        1.81571272,
        4.077770262,
    ];
    let lag = [
        0.1399384956,
        0.2758899734,
        0.5723480966,
        0.7445909727,
        0.8209943177,
    ];
    // (20 ns after the edge the default error test leaves 0.8 %)
    for (opt, tol) in [
        (".tran 0 10u 0 50n", 1e-2),
        (".tran 0 10u 0 50n\n.options reltol=1e-5", 1e-3),
        (".tran 0 10u 0 2n", 1e-3),
        (".tran 0 10u 0 50n\n.options method=gear", 2e-3),
    ] {
        for (what, model, want) in [("half", HALF, half), ("coil", COIL, coil)] {
            let r = run(&deck(model, STEP, opt));
            let p = &r.plots[0];
            for (t, w) in T.iter().zip(want) {
                let i = interp(real(p, "time"), real(p, "i(u1)"), 1e-6 + t);
                eprintln!("{what} {opt:?} {t:e}: {i} {w} {:.1e}", i / w - 1.0);
                assert!((i / w - 1.0).abs() < tol, "{what} {opt} {t:e}: {i} {w}");
            }
        }
        let r = run(&format!(
            "* lag\nV1 a 0 {STEP}\nE1 y 0 a 0 Laplace=1/(1+sqrt(s*1u))\nR1 y 0 1k\n\
             .options plotwinsize=0\n{opt}\n.end\n"
        ));
        for (t, w) in T.iter().zip(lag) {
            let p = &r.plots[0];
            let y = interp(real(p, "time"), real(p, "v(y)"), 1e-6 + t);
            eprintln!("lag {opt:?} {t:e}: {y} {w} {:.1e}", y / w - 1.0);
            assert!((y / w - 1.0).abs() < tol, "lag {opt} {t:e}: {y} {w}");
        }
    }
}

/// Energy into the part at every time point of a step and of a burst of 20 pulses, at the largest and the
/// smallest steps.
#[test]
fn takes_up_energy_only() {
    for src in [STEP, "PULSE(-1 1 1u 1n 1n 0.2u 0.4u 20)"] {
        for step in ["1u", "50n", "1n"] {
            for model in [HALF, COIL] {
                let r = run(&deck(model, src, &format!(".tran 0 10u 0 {step} uic")));
                let p = &r.plots[0];
                let (t, v) = (real(p, "time"), real(p, "v(a)"));
                let i = real(p, "i(u1)");
                let (mut e, mut most, mut least) = (0.0, 0.0f64, 0.0f64);
                for k in 1..t.len() {
                    let h = t[k].abs() - t[k - 1].abs();
                    e += h * 0.25 * (v[k] + v[k - 1]) * (i[k] + i[k - 1]);
                    most = most.max(e);
                    least = least.min(e);
                }
                eprintln!("{src} {step}: {} points, {least:e} to {most:e} J", t.len());
                assert!(least >= -1e-9 * most && most > 0.0, "{src} {step} {model}");
            }
        }
    }
}

/// A sine after 18 periods: size and phase of H, and the slow end of the start.
#[test]
fn a_sine_meets_h() {
    let f = 1e5f64;
    let r = run(&deck(HALF, "SIN(0 1 100k)", ".tran 0 200u 0 20n"));
    let p = &r.plots[0];
    // 1/(k sqrt(j f)): 45 degrees behind; the branch point at s = 0 leaves 1/sqrt(pi w t)
    let size = 1.0 / (0.0014 * f.sqrt());
    for k in 0..40 {
        let t = 185e-6 + 0.35e-6 * f64::from(k);
        let w = 2.0 * PI * f;
        let want = size * ((w * t - PI / 4.0).sin() + 1.0 / (PI * w * t).sqrt());
        let i = interp(real(p, "time"), real(p, "i(u1)"), t);
        assert!((i - want).abs() < 2e-3 * size, "{t:e}: {i} {want}");
    }
}

/// `.ac` is H itself; the operating point is almost a short, and says so once per element.
#[test]
fn small_signal_and_operating_point() {
    let r = run(&deck(COIL, "1 AC 1", ".ac dec 1 1 1g\n.options numdgt=12"));
    let p = &r.plots[0];
    for (f, i) in complex(p, "frequency").iter().zip(complex(p, "i(v1)")) {
        // 1/H = R + j X
        let w = 2.0 * PI * f.0;
        let (re, im) = (
            w * 1e-6 * 0.00524 * PI / 2.0,
            w * 1e-6 * (2.2 - 0.00524 * (9.82e-6 * f.0).ln()),
        );
        let y = |r: f64, x: f64| (r / (r * r + x * x), -x / (r * r + x * x));
        let (a, b) = (y(re, im), y(re + 1.0, im));
        let want = (-a.0 - b.0, -a.1 - b.1);
        let off = (i.0 - want.0).hypot(i.1 - want.1) / want.0.hypot(want.1);
        assert!(off < 1e-9, "{}: {i:?} {want:?}", f.0);
    }
    assert!(r.stderr.contains("sx:laplace:dc: 2 "), "{}", r.stderr);
    let r = run(&format!(
        "* op\nV1 a 0 5\nR1 a b 10\nU1 b 0 b 0 M voltage_mode=0\n.model M LAPLACE {COIL}\n.op\n.end\n"
    ));
    let i = real(&r.plots[0], "i(u1)")[0];
    assert!((i - 0.5).abs() < 1e-9, "{i}");
}

#[test]
fn log_is_named_and_the_rest_refused() {
    let r = run(&deck(&COIL.replace("LN", "LOG"), STEP, ".tran 2u"));
    assert_eq!(r.stderr.matches("base e").count(), 1, "{}", r.stderr);
    assert!(
        r.stderr.contains("lt:laplace:pole-sum: 2 ("),
        "{}",
        r.stderr
    );
    let tran = ".tran 2u";
    for (text, word) in [
        (deck("EXPR=\"exp(-sqrt(s*1u))\"", STEP, tran), "LTRA"),
        (deck("EXPR=\"sqrt(s)\"", STEP, tran), "sqrt()"),
        (deck("EXPR=\"1/s\" dcgain=1", STEP, tran), "dcgain"),
        (
            deck(HALF, STEP, tran).replace("M voltage_mode=0", "M"),
            "VOLTAGE_MODE=0",
        ),
        // LTspice 26: "The Laplacian is singular at DC."
        (
            "* e\nV1 a 0 1\nE1 y 0 a 0 Laplace=1/sqrt(s)\nR1 y 0 1\n.tran 1u\n.end\n".into(),
            "sqrt()",
        ),
    ] {
        let e = refusal(&text);
        assert!(e.contains(word), "{word}: {e}");
    }
}
