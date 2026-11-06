//! A capacitor with Rser as one branch (default; `.options fs_crser=0` opts out, "C Rser
//! branch"). LTspice 17.2.4 behaves as if `C Rser=` were a single element whose conductance is
//! bounded by 1/Rser (Rser sweep on the island deck): an R + internal node + C
//! expansion puts 2C/h into the KCL rows of a floating island, and the roundoff of that
//! cancellation makes the LTE of the island's ground inductor crawl to femtosecond steps.
//! Fixture `tests/fixtures/ltspice/crawl/island_crser.json` (LTspice 17.2.4).

mod common;
use fs_out::plot::{Column, Plot};

fn col<'a>(p: &'a Plot, name: &str) -> &'a [f64] {
    match p.column(&name.to_ascii_lowercase()) {
        Some(Column::Real(v)) => v,
        _ => panic!("no real column {name}; have {:?}", p.names),
    }
}

fn win_max(t: &[f64], v: &[f64], t0: f64, t1: f64) -> f64 {
    t.iter()
        .zip(v)
        .filter(|(t, _)| (t0..=t1).contains(*t))
        .map(|(_, v)| v.abs())
        .fold(0.0, fs_spec::fmax)
}

struct Lt {
    points: usize,
    time: Vec<f64>,
    sig: std::collections::HashMap<String, Vec<f64>>,
}

fn lt_fixture() -> Option<Lt> {
    let p = common::root().join("tests/fixtures/ltspice/crawl/island_crser.json");
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        assert_eq!(v["lt_version"].as_str(), Some("17.2.4"));
        let arr = |x: &serde_json::Value| -> Vec<f64> {
            x.as_array()
                .unwrap()
                .iter()
                .map(|y| y.as_f64().unwrap())
                .collect()
        };
        let sig = v["signals"]
            .as_object()?
            .iter()
            .map(|(k, x)| (k.clone(), arr(x)))
            .collect();
        Some(Lt {
            points: v["points"].as_u64()? as usize,
            time: arr(&v["time"]),
            sig,
        })
    })
}

fn island_text(extra: &str) -> Option<String> {
    let src = common::root().join("tests/decks/crawl/island_crser.net");
    let text = fs_spec::read_test_input(&src)?;
    Some(text.replace("\n.end", &format!("\n{extra}\n.end")))
}

/// With the branch form the switch opening finishes in LTspice's point count range, the
/// island voltages match, and I(CHPP) stays at LTspice's pA level (no C*dv/h current from
/// femtosecond steps: the reported KCL break of the chain form).
#[test]
fn island_crser_branch_matches_ltspice() {
    let (Some(lt), Some(text)) = (lt_fixture(), island_text("")) else {
        return;
    };
    let run = common::try_run_text("island_crser", &text, &["--raw-double"])
        .unwrap_or_else(|e| panic!("{e}"));
    let p = &run.plots[0];
    let t = col(p, "time");
    assert!(
        t.len() <= 3 * lt.points,
        "points {} vs LTspice {} (crawl)",
        t.len(),
        lt.points
    );
    let (t0, t1) = (2.0e-6, 2.1e-6);
    for (name, tol) in [("v(jack)", 0.01), ("v(audio0)", 0.01)] {
        let a = win_max(t, col(p, name), t0, t1);
        let b = win_max(&lt.time, &lt.sig[name], t0, t1);
        assert!(
            (a - b).abs() <= tol * b,
            "{name} max in 2.0-2.1 us: fs {a} vs LTspice {b}"
        );
    }
    // v(chassis) at the opening is LCH's current forced into its Rpar (L/Rpar = 1 ps): its
    // sampled peak is a matter of where the points fall (LTspice 7.55 V from one point), so
    // the comparison starts after it (2.01 us on): the island floats, LCH carries the nA
    // leak through the switch's Roff ((v(q) - v(jack))/Roff ~ 4.65 nA: 1 % = 0.05 V of the
    // 4.65 V difference)
    let ch = win_max(t, col(p, "v(chassis)"), 2.01e-6, t1);
    assert!(
        ch <= 1e-6,
        "|v(chassis)| after the opening {ch} V (LTspice ~1e-11 V)"
    );
    let a = win_max(t, col(p, "I(LCH)"), 2.01e-6, t1);
    let b = win_max(&lt.time, &lt.sig["i(lch)"], 2.01e-6, t1);
    assert!(
        (a - b).abs() <= 1e-2 * b,
        "max |I(LCH)| in 2.01-2.1 us: fs {a} vs LTspice {b}"
    );
    let ic = win_max(t, col(p, "I(CHPP)"), t0, t1);
    assert!(
        ic < 1e-9,
        "I(CHPP) max in the window {ic} A (LTspice ~1e-11 A)"
    );
    // the final values (2.1 us)
    let a = *col(p, "v(jack)").last().unwrap();
    let b = *lt.sig["v(jack)"].last().unwrap();
    assert!((a - b).abs() <= 1e-3 * b.abs(), "final v(jack) {a} vs {b}");
}

/// A plain C Rser charging circuit: the branch form and the chain form agree (same mathematics,
/// a different matrix), in the transient (trap and gear), with IC= and with uic, and in AC.
#[test]
fn crser_branch_equals_chain_on_rc() {
    let base = "* rc
V1 in 0 PULSE(0 1 10u 1u 1u 1m 2m) AC 1
R1 in a 1k
C1 a b 1u Rser=100 IC=0.25
R2 b 0 10
C2 a 0 10n Rser=1
.tran 0 3m 0 1u
.end
";
    for (tag, extra) in [
        ("trap", ""),
        ("gear", ".options method=gear\n"),
        ("uic", ""),
    ] {
        let mut deck = base.replace(".end", &format!("{extra}.end"));
        if tag == "uic" {
            deck = deck.replace(".tran 0 3m 0 1u", ".tran 0 3m 0 1u uic");
        }
        // the chain is the opt-out `fs_crser=0`; the branch is the default (no option)
        let (on, deck) = (
            deck.clone(),
            deck.replace(".end", ".options fs_crser=0\n.end"),
        );
        let (Ok(a), Ok(b)) = (
            common::try_run_text("crser_rc", &deck, &["--raw-double"]),
            common::try_run_text("crser_rc", &on, &["--raw-double"]),
        ) else {
            panic!("run failed ({tag})");
        };
        let (pa, pb) = (&a.plots[0], &b.plots[0]);
        let (ta, tb) = (col(pa, "time"), col(pb, "time"));
        for name in ["v(a)", "v(b)", "I(C1)", "I(C2)"] {
            let (ya, yb) = (col(pa, name), col(pb, name));
            let scale = ya.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
            let mut worst = 0.0f64;
            for (k, &tt) in tb.iter().enumerate() {
                let ref_v = common::interp(ta, ya, tt);
                worst = fs_spec::fmax(worst, (yb[k] - ref_v).abs());
            }
            assert!(
                worst <= 2e-3 * scale,
                "{tag} {name}: branch vs chain worst {worst} (scale {scale})"
            );
        }
    }
}

/// AC: Rser + 1/(jwC) of the branch equals the chain's.
#[test]
fn crser_branch_equals_chain_in_ac() {
    let deck = "* rc ac
V1 in 0 AC 1
R1 in a 1k
C1 a 0 1u Rser=100
.ac dec 5 10 1Meg
.end
";
    // the chain is the opt-out `fs_crser=0`; the branch is the default (no option)
    let (on, deck) = (
        deck.to_string(),
        deck.replace(".end", ".options fs_crser=0\n.end"),
    );
    let a = common::try_run_text("crser_ac", &deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    let b = common::try_run_text("crser_ac", &on, &[]).unwrap_or_else(|e| panic!("{e}"));
    let (pa, pb) = (&a.plots[0], &b.plots[0]);
    for name in ["V(a)", "I(C1)"] {
        let lower = name.to_ascii_lowercase();
        let (Some(Column::Complex(x)), Some(Column::Complex(y))) =
            (pa.column(&lower), pb.column(&lower))
        else {
            panic!("{name} not complex");
        };
        assert_eq!(x.len(), y.len());
        for (u, v) in x.iter().zip(y) {
            let d = fs_libm::hypot(u.re - v.re, u.im - v.im);
            let m = fs_libm::hypot(u.re, u.im);
            assert!(
                d <= 1e-9 * fs_spec::fmax(m, 1e-12),
                "{name}: {u:?} vs {v:?}"
            );
        }
    }
}

/// Real columns of a run's first plot, by lower-case name.
fn real(p: &Plot, name: &str) -> Vec<f64> {
    match p.column(name) {
        Some(Column::Real(v)) => v.clone(),
        _ => panic!("{name}: no real column"),
    }
}

/// `.noise`: Rser's thermal noise as a series voltage source on the branch row equals the
/// chain's resistor noise (column `V(c1)` holds the capacitor's Rser, then `onoise`).
#[test]
fn crser_branch_equals_chain_in_noise() {
    let deck = "* rc noise
V1 in 0 AC 1
R1 in a 1k
C1 a 0 1u Rser=100 m=2
.noise V(a) V1 dec 5 10 1Meg
.end
";
    // the chain is the opt-out `fs_crser=0`; the branch is the default (no option)
    let (on, deck) = (
        deck.to_string(),
        deck.replace(".end", ".options fs_crser=0\n.end"),
    );
    let a = common::try_run_text("crser_nz", &deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    let b = common::try_run_text("crser_nz", &on, &[]).unwrap_or_else(|e| panic!("{e}"));
    let (pa, pb) = (&a.plots[0], &b.plots[0]);
    for name in ["v(c1)", "v(onoise)", "v(r1)"] {
        let (x, y) = (real(pa, name), real(pb, name));
        assert_eq!(x.len(), y.len(), "{name}");
        for (u, v) in x.iter().zip(&y) {
            assert!(
                (u - v).abs() <= 1e-9 * fs_spec::fmax(u.abs(), 1e-30),
                "{name}: {u} vs {v}"
            );
        }
    }
}

/// `.step` over C with a temperature coefficient (`tc1`, `.temp`) and `ic=`: the branch form
/// follows every point as the chain does; the `.op` with `ic=` (LTspice's 1000 S hold) gives
/// the same node voltage and I(C1).
#[test]
fn crser_branch_equals_chain_step_tc_and_op_ic() {
    let base = "* rc step
V1 in 0 PULSE(0 1 10u 1u 1u 1m 2m)
R1 in a 1k
C1 a 0 {cc} Rser={rs} tc1=0.01 IC=0.3
.param cc=1u rs=50
.step param cc list 1u 2u
.temp 60
.tran 0 2m 0 2u
.end
";
    // the chain is the opt-out `fs_crser=0`; the branch is the default (no option)
    let (on, base) = (
        base.to_string(),
        base.replace(".end", ".options fs_crser=0\n.end"),
    );
    let a = common::try_run_text("crser_st", &base, &["--raw-double"])
        .unwrap_or_else(|e| panic!("{e}"));
    let b =
        common::try_run_text("crser_st", &on, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(a.plots.len(), b.plots.len());
    for (pa, pb) in a.plots.iter().zip(&b.plots) {
        let (ta, tb) = (col(pa, "time"), col(pb, "time"));
        for name in ["v(a)", "I(C1)"] {
            let (ya, yb) = (col(pa, name), col(pb, name));
            let scale = ya.iter().fold(0.0f64, |m, v| fs_spec::fmax(m, v.abs()));
            let mut worst = 0.0f64;
            for (k, &tt) in tb.iter().enumerate() {
                worst = fs_spec::fmax(worst, (yb[k] - common::interp(ta, ya, tt)).abs());
            }
            assert!(
                worst <= 2e-3 * scale,
                "step {name}: worst {worst} (scale {scale})"
            );
        }
    }
    let op = "* op ic
V1 in 0 1
R1 in a 1k
C1 a 0 1u Rser=100 IC=0.3
R2 a 0 10k
.op
.end
";
    // the chain is the opt-out `fs_crser=0`; the branch is the default (no option)
    let (on, op) = (
        op.to_string(),
        op.replace(".end", ".options fs_crser=0\n.end"),
    );
    let a =
        common::try_run_text("crser_op", &op, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    let b =
        common::try_run_text("crser_op", &on, &["--raw-double"]).unwrap_or_else(|e| panic!("{e}"));
    for name in ["v(a)", "I(C1)"] {
        let (x, y) = (col(&a.plots[0], name)[0], col(&b.plots[0], name)[0]);
        assert!(
            (x - y).abs() <= 1e-9 * fs_spec::fmax(x.abs(), 1e-12),
            "op {name}: {x} vs {y}"
        );
    }
}

/// The default is the branch (`fs_crser=1` reproduces it bit for bit); `.options fs_crser=0`
/// and the CLI `--option fs_crser=0` (which overrides the deck) both select the chain, bit for
/// bit equal to each other and different from the branch (another matrix, other roundoff).
#[test]
fn crser_default_on_and_opt_out() {
    let deck = "* rc default
V1 in 0 PULSE(0 1 10u 1u 1u 1m 2m)
R1 in a 1k
C1 a b 1u Rser=100
R2 b 0 10
.tran 0 3m 0 1u
.end
";
    let with = |o: &str| deck.replace(".end", &format!(".options fs_crser={o}\n.end"));
    let run = |text: &str, args: &[&str]| {
        let r = common::try_run_text("crser_dflt", text, args).unwrap_or_else(|e| panic!("{e}"));
        let p = &r.plots[0];
        ["time", "v(a)", "v(b)", "I(C1)"].map(|n| col(p, n).to_vec())
    };
    let raw = ["--raw-double"];
    let dflt = run(deck, &raw);
    assert!(dflt == run(&with("1"), &raw), "default != fs_crser=1");
    let off = run(&with("0"), &raw);
    let off_cli = run(&with("1"), &["--raw-double", "--option", "fs_crser=0"]);
    assert!(
        off == off_cli,
        ".options fs_crser=0 != --option fs_crser=0 over the deck's fs_crser=1"
    );
    assert!(
        dflt != off,
        "the opt-out did not select the chain (bitwise equal to the default)"
    );
}
