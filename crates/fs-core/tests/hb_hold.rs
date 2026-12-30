//! Does the state of `.hb` hold (hb/floquet.rs)? Circuits whose growth is known from a formula or
//! from a reference of its own.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;

fn try_text(text: &str, tier: ExecTier) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    // (wasm has neither a temporary folder nor process ids)
    let (tmp, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = tmp.join(format!("fs_hbh_{id}_{n}.net"));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    if d.has_errors() {
        return Err(d.render_diagnostics());
    }
    let c = d
        .circuits
        .into_iter()
        .next()
        .map(std::sync::Arc::unwrap_or_clone);
    let c = c.unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut s = Sim::new(&p).unwrap();
    let r = s.run_hb(tier, &mut w);
    match r {
        Ok(st) => Ok((w, st)),
        Err(SimError::OpFailed { reason }) => Err(reason),
        Err(SimError::RunDeclined { key, reason }) => Err(format!("{key}: {reason}")),
        Err(e) => Err(e.to_string()),
    }
}

/// What the log says about the state.
#[derive(Debug, PartialEq)]
enum Says {
    Nothing,
    /// Rate in 1/s, frequency.
    Grows(f64, Option<f64>),
    Undecided(String),
    Unchecked(String),
}

fn says(text: &str) -> Says {
    let (_, st) = try_text(text, ExecTier::Check).unwrap_or_else(|e| panic!("{e}\n{text}"));
    let Some(l) = st.notes.iter().find(|n| n.contains("stab")) else {
        return Says::Nothing;
    };
    let after = |a: &str| l.split(a).nth(1).map(|l| l.to_string());
    if l.starts_with("NOTICE: .hb: stability not decided: ") {
        return Says::Undecided(l.clone());
    }
    if l.starts_with("NOTICE: .hb: stability not checked: ") {
        return Says::Unchecked(l.clone());
    }
    assert!(
        l.starts_with("WARNING: .hb: the solution is not stable"),
        "{l}"
    );
    let number = |l: String| -> f64 { l.split(' ').next().unwrap().parse().unwrap() };
    Says::Grows(
        after("grows at ").map(number).unwrap(),
        after("oscillates near ").map(number),
    )
}

/// `rate` in 1/s within `tol`, `f` in Hz (0: none).
fn grows(text: &str, rate: f64, f: f64, tol: f64) {
    match says(text) {
        Says::Grows(r, o) => {
            assert!((r / rate - 1.0).abs() < tol, "{r:e} for {rate:e}\n{text}");
            assert_eq!(o.is_some(), f > 0.0, "{text}");
            let o = o.unwrap_or(0.0);
            assert!((o - f).abs() <= 0.01 * f, "{o:e} Hz for {f:e}\n{text}");
        }
        s => panic!("{s:?}\n{text}"),
    }
}

fn holds(text: &str) {
    let s = says(text);
    assert_eq!(s, Says::Nothing, "{text}");
}

/// A growth far faster or slower than the samples: the closed form of a constant circuit.
#[test]
fn growth_of_constant_circuits() {
    // (gm - 1/R) / C: 1e10 periods' worth in one period
    grows(
        "* t\nI1 0 x SINE(0 1m 1)\nR1 x 0 100\nG1 0 x x 0 20m\nC1 x 0 1p\n.hb 1\n.end\n",
        1e10,
        0.0,
        0.01,
    );
    // G / 2C of a resonator 159155 times above the tone
    grows(
        "* t\nI1 0 x SINE(0 1m 1k)\nL1 x 0 1u Rser=0\nC1 x 0 1p\nG1 0 x x 0 100n\n.hb 1k order=1\n.end\n",
        5e4,
        159.155e6,
        0.01,
    );
    // its coil with the default resistance of 1 mOhm: damped by 500 1/s, fed with 1000 or 100
    for (g, up) in [(2e-6, true), (0.2e-6, false)] {
        let t = format!(
            "* t\nV1 p 0 SINE(0 1 50)\nR1 p 0 1k\nL1 a 0 253.3n Rser=0.253m\nC1 a 0 1n\n\
             B1 a 0 I=-{g}*V(a)+1m*V(a)**3\n.hb 50 order=5\n.end\n"
        );
        if up {
            grows(&t, 1000.0 - 499.4, 1e7, 0.01);
        } else {
            holds(&t);
        }
    }
}

/// 1 fF beside 10 uF: the common voltage grows with 1 uS / 1 fF, the difference decays.
#[test]
fn small_beside_large_capacitance() {
    for (g, up) in [("2n", true), ("0.5n", false)] {
        let t = format!(
            "* t\nI1 a b SINE(0 1m 1Meg)\nR1 a b 0.1\nC1 a b 10u\nC2 a 0 1f\nR2 a 0 1G\n\
             G1 0 a a 0 {g}\n.hb 1Meg order=1\n.end\n"
        );
        if up {
            grows(&t, 1e6, 0.0, 0.01);
        } else {
            holds(&t);
        }
    }
}

/// `C x' = -g(t) x` with `g` fast against the samples: only its mean counts, though a deviation
/// grows and falls by orders of magnitude within the period.
#[test]
fn mean_of_a_fast_conductance() {
    let deck = |s: f64, mean: f64, c: &str| {
        format!(
            "* t\nVP p 0 SINE(0 1 1Meg)\nR1 x 0 1k\nC1 x 0 {c}\n\
             B1 x 0 I=({s}m*(0.4*V(p)+0.4*V(p)*V(p)-{mean})-1m)*V(x)\n.hb 1Meg order=1\n.end\n"
        )
    };
    // exponent 32 mS (0.2 - 0.204) / 1 nF, the sign as the current flows out of the node
    grows(&deck(32.0, 0.204, "1n"), 1.28e5, 0.0, 0.01);
    holds(&deck(-32.0, 0.20001, "1n"));
    grows(&deck(32.0, 0.204, "10p"), 1.28e7, 0.0, 0.01);
    holds(&deck(32.0, 0.196, "10p"));
    holds(&deck(32.0, 0.196, "1n"));
}

/// The verdict on a linear circuit does not depend on the order of its tones.
#[test]
fn order_of_the_tones() {
    for tones in ["10Meg 1Meg", "1Meg 10Meg"] {
        grows(
            &format!(
                "* t\nI1 0 x SINE(0 1u 10Meg)\nI2 0 x SINE(0 1u 1Meg)\nC1 x 0 1n\nR1 x 0 1Meg\n\
                 G1 0 x x 0 1.005u\n.hb {tones} order=1\n.end\n"
            ),
            5.0,
            0.0,
            0.01,
        );
    }
}

/// One unstable node beside 260 quiet ones, and in one circuit with them: many states around an active
/// device are never called stable.
#[test]
fn one_among_many() {
    use std::fmt::Write;
    let mut cells = String::new();
    for k in 0..260 {
        writeln!(cells, "R{k} n{k} 0 0.1\nC{k} n{k} 0 1u").unwrap();
    }
    let deck = |g: f64, cells: &str| {
        format!(
            "* t\nV1 p 0 SINE(0 1 1Meg)\nR p 0 1k\n{cells}CU u 0 10p\n\
             BU u 0 I=-{g}u*V(u)+1m*V(u)**3\n.hb 1Meg order=7\n.end\n"
        )
    };
    grows(&deck(16.1, &cells), 1.61e6, 0.0, 0.01);
    holds(&deck(-16.1, &cells));
    // connected: a ladder
    for k in 0..260 {
        writeln!(
            cells,
            "RL{k} n{k} {} 1k",
            if k == 0 {
                "u".into()
            } else {
                format!("n{}", k - 1)
            }
        )
        .unwrap();
    }
    // 1 mS to the first cell, which hardly moves
    grows(&deck(1016.1, &cells), 1.61e6, 0.0, 0.02);
    match says(&deck(900.0, &cells)) {
        Says::Undecided(l) => assert!(l.contains("261 capacitors"), "{l}"),
        s => panic!("{s:?}"),
    }
    // resistors, capacitors, coils and diodes hold whatever their number
    let diodes: String = (0..260).map(|k| format!("D{k} n{k} p DX\n")).collect();
    holds(&format!(
        "* t\nV1 p 0 SINE(0 1 1Meg)\n{cells}RU u 0 1k\n{diodes}L1 u n5 1u\n\
         .model DX D(IS=1n CJO=1n TT=10n)\n.hb 1Meg order=7\n.end\n"
    ));
}

/// A multiplier of 1e183, and a capacitance that is there only between the samples of the first grid.
#[test]
fn numbers_out_of_range() {
    grows(
        "* t\nV1 p 0 SINE(0 1 1k)\nR1 p 0 1k\nC1 a 0 1n\nC2 b 0 1n\nB1 a 0 I=-0.4m*V(b)+1m*V(a)**3\n\
         B2 b 0 I=-0.4m*V(a)+1m*V(b)**3\n.hb 1k order=63\n.end\n",
        4e5,
        0.0,
        0.01,
    );
    grows(
        "* t\nV1 p 0 SINE(0 1 1Meg 0 0 -2.8125)\nR1 p 0 1k\nRx x 0 1k\n\
         Cx x 0 Q=1u*x*max(0, V(p)-0.999)**2\nBu u 0 I=-20u*V(u)+1m*V(u)**3\nCu u 0 10p\n\
         .hb 1Meg order=15\n.end\n",
        2e6,
        0.0,
        0.01,
    );
}

/// Random circuits (constant and periodic conductances and capacitances, one and two tones, C over ten
/// decades) against `ln` of the growth per period from a reference of its own: a commutator-free Magnus
/// rule of fourth order in double-double numbers and Gelfand's formula, `hb_hold.txt`.
#[test]
fn random_circuits() {
    let (mut up, mut down) = (0, 0);
    for d in include_str!("hb_hold.txt").split("\n#").skip(1) {
        let (head, deck) = d.split_once('\n').unwrap();
        let v: Vec<f64> = (head.split_whitespace())
            .map(|v| v.parse().unwrap())
            .collect();
        let (ln, period) = (v[1], v[2]);
        match says(&format!("{deck}\n")) {
            Says::Grows(rate, _) => {
                up += 1;
                assert!(ln > 1e-6, "{head}: grows at {rate:e}\n{deck}");
                assert!((rate * period / ln - 1.0).abs() < 0.03, "{head}: {rate:e}");
            }
            Says::Nothing => {
                down += 1;
                assert!(ln < 1e-6, "{head}: missed\n{deck}");
            }
            s => panic!("{head}: {s:?}"),
        }
    }
    assert!(up >= 15 && down >= 15, "{up} {down}");
}

/// The decks of two outside reviews; the values are closed forms.
#[test]
fn decks_of_the_reviews() {
    // a pulse of gain or loss between the samples of the result; the check of the slopes
    // between them may speak first
    for (gain, more, rate) in [
        (
            "Rx x 0 1k\nBx x 0 I=-0.1*exp(500*(V(p)-1))*V(x)",
            "",
            7.846e5,
        ),
        ("Bx x 0 I=(0.1*exp(500*(V(p)-1))-1m)*V(x)", "", 0.0),
        (
            "Rx x 0 1k\nBx x 0 I=-0.1*exp(60*(V(p)-1))*V(x)",
            "",
            4.161e6,
        ),
        (
            "Rx x 0 1k\nBx x 0 I=-0.1*exp(60*(V(p)-1))*V(x)",
            " oversample=16",
            4.161e6,
        ),
    ] {
        let s = says(&format!(
            "* t\nVp p 0 SINE(0 1 1Meg 0 0 11.25)\nCx x 0 1n\n{gain}\n.hb 1Meg order=1{more}\n.end\n"
        ));
        match s {
            Says::Grows(r, None) if rate > 0.0 => assert!((r / rate - 1.0).abs() < 0.01),
            Says::Nothing if rate == 0.0 => {}
            Says::Unchecked(why) if more.is_empty() => {
                assert!(why.contains("faster than the time samples"), "{why}");
            }
            s => panic!("{gain}{more}: {s:?}"),
        }
    }
    // a capacitance pumped at eight times the tone
    grows(
        "* t\n\
         V1 p 0 SINE(0 1 1Meg)\n\
         R0 p 0 1k\n\
         C1 a 0 Q=1n*x*(1+0.4*(128*V(p)**8-256*V(p)**6+160*V(p)**4-32*V(p)**2+1))\n\
         L1 a 0 1.583143u Rser=0\n\
         R1 a 0 100k\n\
         .hb 1Meg order=1\n\
         .end\n",
        2.5452e6,
        4000000.0,
        0.04,
    );
    // two growing modes, each the other's decay: their product has nothing left of either
    grows(
        "* t\n\
         Vp p 0 SINE(0 1 1k 0 0 90)\n\
         Cx x 0 1n\n\
         Cy y 0 1n\n\
         Bx x 0 I=-(2u+10m*V(p))*V(x)\n\
         By y 0 I=-(2u-10m*V(p))*V(y)\n\
         Gxy x 0 y 0 1u\n\
         .hb 1k order=1\n\
         .end\n",
        2000.0,
        0.0,
        0.01,
    );
    // what a row lacks is less than the rounding of its largest entry
    grows(
        "* t\n\
         Vp p 0 SINE(0 1 1)\n\
         Rp p 0 1k\n\
         Rab a b 0.00000095367431640625\n\
         Ga 0 a a 0 1.862645149230957e-9\n\
         Gb 0 b b 0 1.862645149230957e-9\n\
         Ca a 0 1n\n\
         Cb b 0 1n\n\
         .hb 1 order=1\n\
         .end\n",
        1.8626,
        0.0,
        0.03,
    );
    // a growth so fast that it looks like no state
    grows(
        "* t\n\
         Vp p 0 SINE(0 1 1)\n\
         Rx x 0 1e11\n\
         Cx x 0 1p\n\
         Bx x 0 I=-1e4*V(p)*V(p)*V(x)\n\
         .hb 1 order=1\n\
         .end\n",
        5000000000000000.0,
        0.0,
        0.01,
    );
    grows(
        "* t\n\
         V1 p 0 SINE(0 1 1)\n\
         R0 p 0 1k\n\
         C1 a 0 1p\n\
         R1 a 0 1G\n\
         B1 a 0 I=-1e5*V(p)**2*V(a)\n\
         .hb 1 order=1\n\
         .end\n",
        5e+16,
        0.0,
        0.01,
    );
    grows(
        "* t\n\
         V1 p 0 SINE(0 1 1k)\n\
         R0 p 0 1k\n\
         L1 a 0 1u Rser=0\n\
         R1 a 0 1G\n\
         G1 0 a a 0 10n\n\
         .hb 1k order=1\n\
         .end\n",
        111100000000000.0,
        0.0,
        0.01,
    );
    // a small capacitor beside a large one
    grows(
        "* t\n\
         Vp p 0 SINE(0 1 1k)\n\
         Rp p 0 1k\n\
         Cab a b 0.1\n\
         Ca a 0 1f\n\
         Rab a b 1k\n\
         Ga 0 a a 0 1u\n\
         .hb 1k order=1\n\
         .end\n",
        1000000000.0,
        0.0,
        0.03,
    );
    grows(
        "* t\n\
         I1 a b SINE(0 1m 1Meg)\n\
         R1 a b 1\n\
         C1 a b 100m\n\
         C2 a 0 1f\n\
         R2 a 0 10G\n\
         G1 0 a a 0 2n\n\
         .hb 1Meg order=1\n\
         .end\n",
        1900000.0,
        0.0,
        0.03,
    );
    // many parts
    grows(
        "* t\n\
         .subckt cell g\n\
         R1 x g 1k\n\
         C1 x g 1u\n\
         .ends cell\n\
         .subckt bank g\n\
         X1 g cell\n\
         X2 g cell\n\
         X3 g cell\n\
         X4 g cell\n\
         X5 g cell\n\
         X6 g cell\n\
         X7 g cell\n\
         X8 g cell\n\
         .ends bank\n\
         .subckt bank64 g\n\
         X1 g bank\n\
         X2 g bank\n\
         X3 g bank\n\
         X4 g bank\n\
         X5 g bank\n\
         X6 g bank\n\
         X7 g bank\n\
         X8 g bank\n\
         .ends bank64\n\
         X1 0 bank64\n\
         X2 0 bank64\n\
         X3 0 bank64\n\
         X4 0 bank64\n\
         X5 0 bank64\n\
         X6 0 bank64\n\
         X7 0 bank64\n\
         X8 0 bank64\n\
         Vp p 0 SINE(0 1 1k)\n\
         Rp p 0 1k\n\
         Ca a 0 1u\n\
         Ga 0 a a 0 1m\n\
         .hb 1k order=1\n\
         .end\n",
        1000.0,
        0.0,
        0.01,
    );
    // coils whose flux has a negative energy
    grows(
        "* t\n\
         I1 0 a SINE(0 1m 1k)\n\
         R1 a 0 1\n\
         R2 b 0 1\n\
         R3 c 0 1\n\
         L1 a 0 Flux=100u*x+9u*I(L2)+9u*I(L3) Rser=1\n\
         L2 b 0 Flux=9u*I(L1)+1u*x Rser=1\n\
         L3 c 0 Flux=9u*I(L1)+1u*x Rser=1\n\
         .hb 1k order=1\n\
         .end\n",
        3278000.0,
        0.0,
        0.01,
    );
    // a circuit that passes on far more than comes in
    holds(
        "* t\n\
         V1 p 0 SINE(0 1 1)\n\
         R0 p 0 1k\n\
         C1 a 0 1u\n\
         C2 b 0 1u\n\
         B1 a 0 I=(10u-0.33*V(p))*V(a)\n\
         R2 b 0 1Meg\n\
         G1 b 0 a 0 1m\n\
         .hb 1 order=255\n\
         .end\n",
    );
    // a decay far below the numbers, then a growth
    grows(
        "* t\n\
         V1 p 0 SINE(0 1 1 0 0 90)\n\
         R0 p 0 1k\n\
         C1 a 0 100f\n\
         R1 a 0 10G\n\
         B1 a 0 I=(100m*max(0,V(p)-0.8)**2-300m*max(0,-V(p)-0.8)**2)*V(a)\n\
         .hb 1 order=15\n\
         .end\n",
        8652500000.0,
        0.0,
        0.01,
    );
}

/// Rounding covers the answer: silence and a wrong rate are both an error, "not decided" is none.
#[test]
fn covered_by_rounding() {
    let s = says(
        "* t\n\
         I1 0 a SINE(0 1m 1)\n\
         R1 a b 1u\n\
         C1 a 0 1p\n\
         G1 0 a a 0 2n\n\
         R2 b 0 10G\n\
         .hb 1 order=1\n\
         .end\n",
    );
    assert!(
        matches!(s, Says::Undecided(_))
            || matches!(s, Says::Grows(r, _) if (r / 1.9e3 - 1.0).abs() < 0.1),
        "{s:?}"
    );
    let s = says(
        "* t\n\
         V1 p 0 SINE(0 1 1Meg)\n\
         R0 p 0 1k\n\
         C1 a 0 1n\n\
         C2 b 0 1n\n\
         B1 a 0 I=(35m+39.26990817m*V(p))*V(a)+(25m-117.8097245m*V(p))*V(b)\n\
         B2 b 0 I=(25m-117.8097245m*V(p))*V(a)+(35m+39.26990817m*V(p))*V(b)\n\
         .hb 1Meg order=15\n\
         .end\n",
    );
    assert!(matches!(s, Says::Undecided(_) | Says::Nothing), "{s:?}");
}

/// An exponent that goes through infinity within the period: no solution there and no limit of the
/// growth over the period, so there is no answer, neither a rate nor silence.
#[test]
fn through_infinity() {
    let deck =
        |of: &str| format!("* t\nV1 p 0 SINE(0 1 1k)\nR0 p 0 1k\n{of}\n.hb 1k order=5\n.end\n");
    for of in [
        // a coil on a conductance that changes its sign
        "L1 a 0 1m Rser=0\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(0.2m+1m*V(p))",
        "L1 a 0 100 Rser=0\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(0.2m+1m*V(p))",
        // exactly at a sample
        "L1 a 0 1m Rser=0\nB1 a 0 I=V(a)*1m*V(p)",
        // a fast loss in the same block
        "L1 a b 1m Rser=0\nC1 b 0 1p\nR2 b 0 1\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(0.2m+1m*V(p))",
        "L1 a b 1 Rser=0\nC1 b 0 1n\nR2 b 0 1k\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(2m+3m*V(p))",
        // two alike at the same instant
        "L1 a 0 1 Rser=0\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(2m+3m*V(p))\nR3 a b 1Meg\n\
         L2 b 0 1 Rser=0\nR2 b 0 1Meg\nB2 b 0 I=V(b)*(2m+3m*V(p))",
        // a capacitor beside a resistance that changes its sign
        "C1 a b 1u\nB1 b 0 V=I(B1)*(200+1k*V(p))\nR1 a 0 1",
    ] {
        let s = says(&deck(of));
        assert!(matches!(&s, Says::Undecided(_)), "{of}\n{s:?}");
    }
    // more states than are followed exactly: the growth at x is clear, but the circuit beside it has
    // no solution at one instant
    let many = |g: &str| {
        let mut of = format!(
            "L1 a n1 100 Rser=0\nR1 a 0 1Meg\nB1 a 0 I=V(a)*({g})\nRE n301 0 1k\n\
             CO x 0 1u\nRO x 0 -1k\nRX x n40 100k"
        );
        for i in 1..=300 {
            of += &format!("\nC{i} n{i} 0 1n\nRL{i} n{i} n{} 1k", i + 1);
        }
        says(&deck(&of))
    };
    let s = many("0.2m+1m*V(p)");
    assert!(matches!(&s, Says::Undecided(_)), "{s:?}");
    let s = many("1.2m+1m*V(p)");
    assert!(
        matches!(&s, Says::Grows(r, _) if (r / 990.0 - 1.0).abs() < 0.03),
        "{s:?}"
    );
    // the sign stays, or a capacitance keeps the voltage finite
    for of in [
        "L1 a 0 1m Rser=0\nR1 a 0 1Meg\nB1 a 0 I=V(a)*(1.2m+1m*V(p))",
        "L1 a 0 1m Rser=0\nC1 a 0 1n\nR1 a 0 1k\nB1 a 0 I=V(a)*(0.2m+1m*V(p))",
    ] {
        let s = says(&deck(of));
        assert!(matches!(&s, Says::Nothing), "{of}\n{s:?}");
    }
}
