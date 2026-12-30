//! `max`, `min`, `limit` and the comparisons of complex numbers in `.ac` and `.hb` cards.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

use super::*;
use crate::plot::{AnalysisKind, C64, Column, Plot};

const F: [f64; 4] = [0.0, 10.0, 100.0, 1000.0];

/// The value of the last card, and its note.
fn run(kind: AnalysisKind, a: [C64; 4], b: [C64; 4], cards: &[&str]) -> (Num, Option<String>) {
    let axis = if kind == AnalysisKind::Tran {
        "time"
    } else {
        "frequency"
    };
    let cols = vec![
        Column::Real(F.to_vec()),
        Column::Complex(a.to_vec()),
        Column::Complex(b.to_vec()),
    ];
    let names = [axis, "v(a)", "v(b)"].map(String::from).to_vec();
    let p = Plot::new(kind, Some(0), names, cols).unwrap();
    let mut plots = Plots::default();
    plots.set(&p);
    let env = MeasEnv {
        params: vec![("floor_db".into(), ParamDef::Value(-60.0))],
        funcs: vec![
            ("lev".into(), vec!["u1".into()], "db(u1)".into()),
            (
                "top".into(),
                vec!["u1".into(), "u2".into()],
                "max(u1,u2)".into(),
            ),
        ],
        ..MeasEnv::default()
    };
    let specs: Vec<MeasSpec> = (cards.iter())
        .map(|c| parse_meas(c, kind).unwrap())
        .collect();
    let (r, n) = evaluate_spikes(&specs, plots, &env, SpikeCx::default());
    let v = r.last().unwrap().value.clone();
    (
        v.unwrap_or_else(|e| panic!("{cards:?}: {e:?}")),
        n.order.last().unwrap().clone(),
    )
}

fn draw(k: u64) -> f64 {
    // splitmix64
    let mut z = (k + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
}

/// 40 pairs of signals from 1e-4 to 10 V with any phase.
fn pairs() -> impl Iterator<Item = (f64, C64, f64, C64)> {
    (0..40).map(|k| {
        let one = |j: u64| {
            let m = 10f64.powf(5.0 * draw(4 * k + j) - 4.0);
            let p = std::f64::consts::TAU * draw(4 * k + j + 1);
            (m, C64::new(m * p.cos(), m * p.sin()))
        };
        let ((ma, a), (mb, b)) = (one(0), one(2));
        (ma, a, mb, b)
    })
}

#[test]
fn levels_are_ordered_with_their_sign() {
    for (ma, a, mb, b) in pairs() {
        let (la, lb) = (20.0 * ma.log10(), 20.0 * mb.log10());
        let clamp = |x: f64| x.clamp(-30.0, -10.0);
        let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
        let yes = |c: bool| if c { 1.0 } else { 0.0 };
        for (e, want) in [
            ("max(db(V(a)),db(V(b)))", hi),
            ("min(db(V(a)),db(V(b)))", lo),
            ("top(lev(V(a)),lev(V(b)))", hi),
            ("max(db(V(a)),-20)", if la > -20.0 { la } else { -20.0 }),
            ("min(-20,db(V(a)))", if la < -20.0 { la } else { -20.0 }),
            (
                "max(db(V(a))-3,floor_db)",
                if la > -57.0 { la - 3.0 } else { -60.0 },
            ),
            ("max(ln(V(a)),ln(V(b)))", hi / 20.0 * 10f64.ln()),
            (
                "min(log10(V(a)),-1)",
                if la < -20.0 { la / 20.0 } else { -1.0 },
            ),
            ("limit(db(V(a)),-30,-10)", clamp(la)),
            ("limit(db(V(a)),-10,-30)", clamp(la)),
            ("if(db(V(a))>db(V(b)),1,0)", yes(la > lb)),
            ("if(db(V(a))<=-20,1,0)", yes(la <= -20.0)),
            // real numbers need no rule
            ("max(-mag(V(a)),-0.01)", if ma < 0.01 { -ma } else { -0.01 }),
            (
                "max(re(V(a)),im(V(b)))",
                if a.re > b.im { a.re } else { b.im },
            ),
        ] {
            let card = format!(".meas ac x FIND {e} AT=100");
            let (v, note) = run(AnalysisKind::Ac, [a; 4], [b; 4], &[&card]);
            assert!(
                (v.re() - want).abs() < 1e-9 * (1.0 + want.abs()),
                "{e}: {v:?}, not {want}"
            );
            assert_eq!(note, None, "{e}");
        }
        // by the name of another card, and as it is: the phase part stays
        let cards = [
            ".meas ac lv FIND db(V(a)) AT=100",
            ".meas ac x PARAM max(lv,-1000)",
        ];
        let (v, note) = run(AnalysisKind::Ac, [a; 4], [b; 4], &cards);
        assert_eq!(
            (v, note),
            (run(AnalysisKind::Ac, [a; 4], [b; 4], &cards[..1]).0, None)
        );
    }
}

#[test]
fn signals_are_ordered_by_magnitude_and_said_so() {
    for (ma, a, mb, b) in pairs() {
        let (big, small) = if ma > mb { (a, b) } else { (b, a) };
        let half = C64::real(0.5);
        let one = |c: bool| C64::real(if c { 1.0 } else { 0.0 });
        let (lo, hi) = (C64::real(0.01), C64::real(-0.1));
        for (e, what, want) in [
            ("max(V(a),V(b))", "max()", big),
            ("min(V(a),V(b))", "min()", small),
            ("top(V(a),V(b))", "max()", big),
            ("max(V(a),0.5)", "max()", if ma > 0.5 { a } else { half }),
            // the same answer as max(): not by the real part
            ("if(V(a)>V(b),V(a),V(b))", ">", big),
            ("if(V(a)<V(b),1,0)", "<", one(ma < mb)),
            (
                "limit(V(a),0.01,-0.1)",
                "limit()",
                if ma < 0.01 {
                    lo
                } else if ma > 0.1 {
                    hi
                } else {
                    a
                },
            ),
        ] {
            let card = format!(".meas ac x FIND {e} AT=100");
            let (v, note) = run(AnalysisKind::Ac, [a; 4], [b; 4], &[&card]);
            let z = v.to_c();
            assert!(
                (z.re - want.re).abs() < 1e-12 * ma + 1e-15
                    && (z.im - want.im).abs() < 1e-12 * ma + 1e-15
                    || z == want,
                "{e}: {z:?}, not {want:?}"
            );
            let note = note.unwrap_or_else(|| panic!("no note: {e}"));
            assert!(
                note.starts_with(&format!("{what} of a complex signal")),
                "{note}"
            );
        }
    }
}

/// `.hb`: the line at 0 Hz is a mean value with a sign, the others are phasors.
#[test]
fn a_mean_value_keeps_its_sign() {
    let a = [
        C64::real(-3.0),
        C64::new(0.0, -2.0),
        C64::real(0.1),
        C64::real(0.0),
    ];
    let b = [C64::real(1.0); 4];
    let at = |f: &str| {
        let card = format!(".meas hb x FIND max(V(a),V(b)) AT={f}");
        run(AnalysisKind::Hb, a, b, &[&card])
    };
    assert_eq!(at("0"), (Num::R(1.0), None));
    let (v, note) = at("10");
    assert_eq!(v, Num::C(a[1]));
    assert!(note.is_some());
}

/// LTspice's MAX and MIN take a level by |x| (fixture ac/ac_step): its value, and a note where
/// the sign would give another one.
#[test]
fn the_largest_of_a_level_is_ltspices_and_said() {
    let a = [1.0, 0.1, 0.01, 0.5].map(C64::real);
    let of = |op: &str| {
        let card = format!(".meas ac x {op} db(V(a))");
        run(AnalysisKind::Ac, a, a, &[&card])
    };
    let (v, note) = of("MAX");
    assert!((v.re() + 40.0).abs() < 1e-9, "{v:?}");
    let note = note.unwrap();
    assert!(note.contains("the largest would be 0"), "{note}");
    let (v, note) = of("MIN");
    assert!(v.re().abs() < 1e-9, "{v:?}");
    assert!(note.unwrap().contains("the smallest would be -40"));
    // a gain above 0 dB everywhere: both ways give the same
    let up = a.map(|z| C64::real(1000.0 * z.re));
    assert_eq!(
        run(AnalysisKind::Ac, up, up, &[".meas ac x MAX db(V(a))"]).1,
        None
    );
    assert_eq!(
        run(AnalysisKind::Ac, a, a, &[".meas ac x MAX V(a)"]).1,
        None
    );
}

/// The value of the last card on real waves over the axis [`F`]; no card has a note.
fn run_real(kind: AnalysisKind, a: [f64; 4], b: [f64; 4], cards: &[&str]) -> Num {
    let (v, notes) = run_real_noted(kind, a, b, cards);
    assert!(notes.iter().all(Option::is_none), "{cards:?}: {notes:?}");
    v
}

/// The value of the last card, and the notes of all.
fn run_real_noted(
    kind: AnalysisKind,
    a: [f64; 4],
    b: [f64; 4],
    cards: &[&str],
) -> (Num, Vec<Option<String>>) {
    let axis = if kind == AnalysisKind::Tran {
        "time"
    } else {
        "v1"
    };
    let cols = vec![
        Column::Real(F.to_vec()),
        Column::Real(a.to_vec()),
        Column::Real(b.to_vec()),
    ];
    let names = [axis, "v(a)", "v(b)"].map(String::from).to_vec();
    let p = Plot::new(kind, Some(0), names, cols).unwrap();
    let mut plots = Plots::default();
    plots.set(&p);
    let env = MeasEnv {
        params: vec![("lp".into(), ParamDef::Text("max(db(-0.1),-60)".into()))],
        funcs: vec![("lev".into(), vec!["u1".into()], "db(u1)".into())],
        ..MeasEnv::default()
    };
    let specs: Vec<MeasSpec> = (cards.iter())
        .map(|c| parse_meas(c, kind).unwrap())
        .collect();
    let (r, n) = evaluate_spikes(&specs, plots, &env, SpikeCx::default());
    let v = r.last().unwrap().value.clone();
    (
        v.unwrap_or_else(|e| panic!("{cards:?}: {e:?}")),
        n.order.clone(),
    )
}

/// Outside `.ac` and `.hb` the dB of a negative voltage is a real number with a sign,
/// for every use of it.
#[test]
fn the_db_of_a_negative_voltage_is_a_real_number() {
    let larger = |x: f64, y: f64| if x > y { x } else { y };
    let smaller = |x: f64, y: f64| if x < y { x } else { y };
    for k in 0..40u64 {
        // 1e-4 to 10 V; every second value of `a` is negative at least
        let w = |j: u64| {
            let m = 10f64.powf(5.0 * draw(1000 + 16 * k + j) - 4.0);
            let neg = j == 1 || draw(1008 + 16 * k + j) < 0.5;
            if neg { -m } else { m }
        };
        let (a, b) = ([0, 1, 2, 3].map(w), [4, 5, 6, 7].map(w));
        let (la, lb) = (
            a.map(|x| 20.0 * x.abs().log10()),
            b.map(|x| 20.0 * x.abs().log10()),
        );
        let yes = |c: bool| if c { 1.0 } else { 0.0 };
        let floor = la.map(|x| larger(x, -30.0));
        let (hi, lo) = (
            la.into_iter().reduce(larger),
            la.into_iter().reduce(smaller),
        );
        let (hi, lo) = (hi.unwrap(), lo.unwrap());
        for kind in [AnalysisKind::Tran, AnalysisKind::Dc] {
            for (op, want) in [
                ("FIND db(V(a)) AT=10", la[1]),
                ("FIND max(db(V(a)),-30) AT=10", floor[1]),
                ("FIND min(-30,db(V(a))) AT=10", smaller(la[1], -30.0)),
                ("FIND max(db(V(a)),db(V(b))) AT=10", larger(la[1], lb[1])),
                ("FIND min(lev(V(a)),lev(V(b))) AT=10", smaller(la[1], lb[1])),
                (
                    "FIND limit(db(V(a)),-30,-10) AT=10",
                    la[1].clamp(-30.0, -10.0),
                ),
                ("FIND if(db(V(a))>db(V(b)),1,0) AT=10", yes(la[1] > lb[1])),
                ("FIND if(db(V(a))<=-30,1,0) AT=10", yes(la[1] <= -30.0)),
                ("FIND abs(db(V(a))) AT=10", la[1].abs()),
                ("FIND V(b)*db(V(a)) AT=10", b[1] * la[1]),
                (
                    "DERIV max(db(V(a)),-30) AT=50",
                    (floor[2] - floor[1]) / 90.0,
                ),
                ("MAX db(V(a))", hi),
                ("MIN db(V(a))", lo),
                ("PP db(V(a))", hi - lo),
                ("MAX max(db(V(a)),-30)", larger(hi, -30.0)),
                ("PARAM max(db(-0.1),-60)", -20.0),
                ("PARAM lp", -20.0),
            ] {
                let card = format!(".meas {} x {op}", kind.keyword());
                let v = run_real(kind, a, b, &[&card]);
                let Num::R(v) = v else {
                    panic!("{card}: {v:?}")
                };
                assert!(
                    (v - want).abs() < 1e-9 * (1.0 + want.abs()),
                    "{card}: {v}, not {want}"
                );
            }
        }
        // by the name of another card
        let first = ".meas tran lv FIND db(V(a)) AT=10";
        let last = ".meas tran x PARAM max(lv,-30)";
        let v = run_real(AnalysisKind::Tran, a, b, &[first, last]);
        assert!((v.re() - floor[1]).abs() < 1e-9 * (1.0 + floor[1].abs()));
        // a constant: its mean and its effective value (these were refused)
        let c = [a[1]; 4];
        for (op, want) in [("AVG", la[1]), ("RMS", la[1].abs())] {
            let card = format!(".meas tran x {op} db(V(a))");
            let v = run_real(AnalysisKind::Tran, c, c, &[&card]).re();
            assert!((v - want).abs() < 1e-9 * (1.0 + want.abs()), "{card}: {v}");
        }
        // the other functions have no value there, as in LTspice
        for f in ["log10(V(a))", "ln(V(a))", "sqrt(V(a))", "V(a)**0.5"] {
            let card = format!(".meas tran x FIND {f} AT=10");
            assert!(
                run_real(AnalysisKind::Tran, a, b, &[&card]).re().is_nan(),
                "{card}"
            );
        }
    }
}

/// A sample that is exactly 0 has the dB of a real 0 also between negative ones and among
/// complex ones; it was no number there, and every comparison with it false.
#[test]
fn the_level_of_an_exact_zero() {
    for kind in [AnalysisKind::Dc, AnalysisKind::Tran] {
        let a = [-1.0, 0.0, 1.0, 0.5];
        for (x, want) in [
            ("MAX if(db(V(a))<-40,1,0)", 1.0),
            ("MAX if(db(abs(V(a)))<-40,1,0)", 1.0),
            ("MAX if(db(V(a))>-40,1,0)", 1.0),
            ("MIN if(db(V(a))>-40,1,0)", 0.0),
            ("MAX db(V(a))", 0.0),
        ] {
            let v = run_real(kind, a, a, &[&format!(".meas {} x {x}", kind_name(kind))]);
            assert_eq!(v.re(), want, "{x}");
        }
        let one = |x: &str| {
            let card = format!(".meas {} x MIN {x}", kind_name(kind));
            run_real_noted(kind, a, a, &[&card])
        };
        assert_eq!(one("db(V(a))"), one("db(abs(V(a)))"));
    }
    let a = [
        C64::real(1.0),
        C64::real(0.0),
        C64::new(0.0, 0.1),
        C64::real(-1.0),
    ];
    for (x, want) in [("db(V(a))<-40", 1.0), ("db(V(a))>-40", 0.0)] {
        let card = format!(".meas ac x FIND if({x},1,0) AT=10");
        assert_eq!(run(AnalysisKind::Ac, a, a, &[&card]).0.re(), want, "{x}");
    }
    let (v, _) = run(AnalysisKind::Ac, a, a, &[".meas ac x FIND db(V(a)) AT=10"]);
    assert!(v.re() < -1e300, "{v:?}");
    // MAX goes by the magnitude, here that of the phase of -1; no value on the scale is not the
    // largest one
    let (v, note) = run(AnalysisKind::Ac, a, a, &[".meas ac x MAX db(V(a))"]);
    let phase = 20.0 * std::f64::consts::PI / std::f64::consts::LN_10;
    assert!((v.to_c().abs() - phase).abs() < 1e-9, "{v:?}");
    assert_eq!((v.re(), note), (0.0, None));
}

fn kind_name(kind: AnalysisKind) -> &'static str {
    if kind == AnalysisKind::Tran {
        "tran"
    } else {
        "dc"
    }
}

/// What each measure of an `.ac` does with a sample that is exactly 0: 1.1.0 had no number
/// there, and where a number comes now, a notice says what it is.
#[test]
fn measures_beside_an_exact_zero() {
    let a = [
        C64::real(0.0),
        C64::real(0.1),
        C64::real(1.0),
        C64::real(0.5),
    ];
    let ac = |card: &str| run(AnalysisKind::Ac, a, a, &[&format!(".meas ac x {card}")]);
    let half = 20.0 * 0.5f64.log10();
    for (card, want, said) in [
        ("MAX db(V(a))", -20.0, "the largest would be 0"),
        ("MAX -db(V(a))", 20.0, "the largest would be infinity"),
        ("MAX db(V(a)) FROM=1", -20.0, "the largest would be 0"),
        (
            "MAX db(V(a)) FROM=0 TO=0",
            -1e308,
            "level is minus infinity",
        ),
        ("MIN db(V(a))", 0.0, "the smallest would be minus infinity"),
        ("MAX db(mag(V(a)))", 0.0, ""),
        ("MAX abs(db(V(a)))", 20.0, "the largest would be infinity"),
        ("MAX db(V(a)-V(a))", -1e308, "level is minus infinity"),
        // -20 dB at 10 over the interpolated -11.1 dB at 50
        ("PP db(V(a)) FROM=0 TO=50", 1.8, "PP without the points"),
        ("AVG db(V(a))", f64::NAN, "no AVG"),
        ("RMS db(V(a))", f64::NAN, "no RMS"),
        ("INTEG db(V(a))", f64::NAN, "no INTEG"),
        ("AVG db(V(a)) FROM=1000 TO=1000", -half, ""),
        ("FIND db(V(a)) AT=0", -1e308, "exactly 0 there"),
        ("FIND db(V(a)) AT=5", f64::NAN, "no value in between"),
        ("FIND db(V(a)) AT=10", -20.0, ""),
        ("FIND db(V(a)-V(a)) AT=5", -1e308, "exactly 0 there"),
        ("WHEN db(V(a))=-30", 10.0, "somewhere between them"),
        ("WHEN db(V(a))=-10", 55.0, ""),
        ("FIND V(a) WHEN db(V(a))=-30", 0.1, "points 0 and 10"),
    ] {
        let (v, note) = ac(card);
        let note = note.unwrap_or_default();
        let ok = if want.is_nan() {
            v.re().is_nan()
        } else {
            (v.re() - want).abs() <= 1e-9 * want.abs().max(1.0)
        };
        assert!(ok, "{card}: {v:?}, not {want}; {note}");
        assert_eq!(note.is_empty(), said.is_empty(), "{card}: {note}");
        assert!(note.contains(said), "{card}: {note}");
    }
    // the other analyses count the level as -1e308, as before, and now say so
    let b = [0.0, 0.1, 1.0, -0.5];
    for card in ["AVG", "RMS", "INTEG", "PP", "MIN"] {
        for x in ["db(V(a))", "db(abs(V(a)))"] {
            let s = format!(".meas tran x {card} {x}");
            let (_, note) = run_real_noted(AnalysisKind::Tran, b, b, &[&s]);
            let note = note[0].as_deref().unwrap_or_default();
            assert!(note.contains("minus infinity"), "{s}: {note}");
            let s = format!(".meas tran x {card} {x} FROM=20 TO=90");
            run_real(AnalysisKind::Tran, b, b, &[&s]);
        }
    }
}
