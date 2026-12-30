//! End to end: `laplace=H(s)` on a B source is the Laplace source of E and G with the
//! expression as its input. Values of LTspice 17.2.4 (and 26.2.1) for the same decks.

mod common;

use common::{Run, complex, interp, real, try_run_text};

fn go(text: &str, args: &[&str]) -> Run {
    try_run_text("blap", text, args).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn refusal(text: &str) -> String {
    match try_run_text("blap", text, &[]) {
        Ok(_) => panic!("runs:\n{text}"),
        Err(e) => e,
    }
}

const SRC: &str = "* b laplace\nV1 a 0 DC 3 AC 1 PWL(0 0 1m 0 1.01m 1)\n";

/// The columns of each pair have the same values.
fn same(r: &Run, pairs: &[(&str, &str)]) {
    for (b, e) in pairs {
        let (x, y) = (complex(&r.plots[0], b), complex(&r.plots[0], e));
        assert!(x.iter().any(|v| *v != (0.0, 0.0)), "{b} is 0");
        for (x, y) in x.iter().zip(&y) {
            let d = (x.0 - y.0).abs() + (x.1 - y.1).abs();
            assert!(d <= 1e-9 * (y.0.abs() + y.1.abs()), "{b} {x:?} {e} {y:?}");
        }
    }
}

#[test]
fn b_is_e_and_g() {
    let deck = "B1 o1 0 V=V(a) laplace=2/(1+s*1m)\nE1 e1 0 a 0 laplace=2/(1+s*1m)\n\
        B2 0 o2 I=V(a) laplace=2/(1 + s*1m) window=1 nfft=1024 tripdv=1 tripdt=1u\nR2 o2 0 1\n\
        G2 0 g2 a 0 laplace=2/(1+s*1m)\nR3 g2 0 1\n\
        B3 o3 0 V=V(a)*V(a)+1 laplace=2/(1+s*1m)\nE3 e3 0 LAPLACE {V(a)*V(a)+1} = {2/(1+s*1m)}\n\
        B4 o4 0 laplace={2^3/(1+s*1m)} V=V(a)\nE4 e4 0 a 0 laplace=8/(1+s*1m)\n";
    let pairs = [
        ("v(o1)", "v(e1)"),
        ("v(o2)", "v(g2)"),
        ("v(o3)", "v(e3)"),
        ("v(o4)", "v(e4)"),
    ];
    for a in [
        ".op",
        ".ac list 1 159.154943 1k",
        ".tran 0 6m 0 10u",
        ".dc V1 0 2 0.5",
        ".noise V(o1) V1 list 1 1k",
    ] {
        let text = format!("{SRC}{deck}{a}\n.end\n");
        go(&text, &["--mode", "check"]);
        if !a.starts_with(".noise") {
            same(&go(&text, &["--raw-double"]), &pairs);
        }
    }
}

/// The numbers of LTspice (its `.tran` is an FFT: 0.2 %). Rpar and Cpar stand after H (1 ohm in
/// all at o5) and count in I(B5).
#[test]
fn numbers_of_ltspice() {
    let deck = "B3 o3 0 V=V(a)*V(a)+1 laplace=2/(1+s*1m)\n\
        B5 0 o5 I=V(a) laplace=2/(1+s*1m) Cpar=1m Rpar=1k\nR5 o5 0 1.001001\n\
        B7 o7 0 V=V(a) laplace=exp(-s*1m)/(1+s*0.2m)\n";
    let r = go(
        &format!("{SRC}{deck}.tran 0 6m 0 10u\n.end\n"),
        &["--raw-double"],
    );
    let p = &r.plots[0];
    for (col, want) in [
        ("v(o3)", [2.0008, 2.781, 3.2618, 3.7304]),
        ("v(o5)", [0.0, 0.17747, 0.52511, 1.18603]),
        ("v(o7)", [0.0, 0.0, 0.0, 0.99386]),
    ] {
        for (t, w) in [1e-3, 1.5e-3, 2e-3, 3e-3].iter().zip(want) {
            let y = interp(real(p, "time"), real(p, col), *t);
            assert!((y - w).abs() < 4e-3, "{col} at {t}: {y} {w}");
        }
    }
    let r = go(&format!("{SRC}{deck}.ac list 159.154943\n.end\n"), &[]);
    let b5 = complex(&r.plots[0], "i(b5)")[0];
    assert!(b5.0.abs() < 2e-3 && (b5.1 + 1.0).abs() < 2e-3, "{b5:?}");
}

/// All sources 0 at t = 0: the input's own offset counts for the operating point, of E and G too
/// (before, `.OP point found by inspection` started them from 0).
#[test]
fn an_offset_in_the_input_starts_settled() {
    for card in [
        "B1 o 0 V=V(a)+1 laplace=2/(1+s*1m)",
        "B1 0 o I=(V(a)+1)*1m laplace=2/(1+s*1m)",
        "E1 o 0 LAPLACE {V(a)+1} = {2/(1+s*1m)}",
    ] {
        let r = go(
            &format!("{SRC}{card}\nR1 o 0 1k\n.tran 0 6m 0 10u\n.end\n"),
            &["--raw-double"],
        );
        let p = &r.plots[0];
        for t in [0.0, 1e-4, 9e-4] {
            let y = interp(real(p, "time"), real(p, "v(o)"), t);
            assert!((y - 2.0).abs() < 1e-6, "{card} at {t}: {y}");
        }
    }
}

#[test]
fn refusals_have_names() {
    for (card, key) in [
        ("R=1k laplace=1/(1+s*1m)", "lt:elem:B:laplace:r"),
        ("V=V(a) laplace=1/(1+s*1m) ic=1", "lt:elem:B:laplace:ic"),
        (
            "V=V(a) NoJacob laplace=1/(1+s*1m)",
            "lt:elem:B:laplace:nojacob",
        ),
        ("V=ddt(V(a)) laplace=1/(1+s*1m)", "lt:bfunc:ddt"),
        (
            "V=V(a)*V(a) laplace=exp(-s*1m)",
            "lt:laplace:non-rational:input",
        ),
        ("V=V(a) laplace=sqrt(s)", "lt:laplace:non-rational"),
        ("I=V(a) laplace=1/s", "lt:laplace:singular-dc"),
    ] {
        let e = refusal(&format!("{SRC}B1 o 0 {card}\nR1 o 0 1k\n.tran 6m\n.end\n"));
        assert!(e.contains(key), "{card}: {e}");
    }
}

/// `.hb` and `.step` take it as the E source.
#[test]
fn harmonic_balance_and_step() {
    for a in [".hb 1k", ".tran 2m\n.step param q list 1 2"] {
        go(
            &format!(
                "* hb\n.param q=1\nV1 a 0 SIN(0 {{q}} 1k)\n\
                 B1 o 0 V=V(a)*V(a) laplace=2/(1+s*1m)\nR1 o 0 1k\n{a}\n.end\n"
            ),
            &[],
        );
    }
}
