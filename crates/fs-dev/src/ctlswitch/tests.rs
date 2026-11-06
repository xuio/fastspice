use super::Law;
use crate::devtest::{col, fixture};
use crate::switch::{next_state, smooth};

/// Conductance of a law at control `ctl` (no hysteresis memory: `prev` = off).
fn g(l: &Law, ctl: f64, prev: bool) -> (f64, bool) {
    let c = l.sign * ctl;
    if l.vh < 0.0 {
        (smooth(c, l.vt, l.vh, l.ron, l.roff).0, prev)
    } else {
        let on = next_state(c, l.vt, l.vh, prev);
        (if on { 1.0 / l.ron } else { 1.0 / l.roff }, on)
    }
}

/// `(column, law, gmin in parallel)` against a DC sweep of the control (`ctl` column), the
/// switch directly across a 1 V source. `sign` = LTspice's current convention (S: -1, W: +1).
fn check_dc(name: &str, ctl: &str, sign: f64, gmin: f64, cases: &[(&str, Law, bool)]) {
    let Some((names, rows)) = fixture(name) else {
        return;
    };
    let jc = col(&names, ctl);
    let va = col(&names, "v(a)");
    for (c, law, gpar) in cases {
        let j = col(&names, c);
        let mut worst = (0.0f64, 0.0, 0.0, 0.0);
        for r in &rows {
            let ours = sign * (g(law, r[jc], false).0 + if *gpar { gmin } else { 0.0 }) * r[va];
            let lt = r[j];
            let err = (ours - lt).abs() / fs_spec::fmax(lt.abs(), 1e-300);
            if !(err <= worst.0) {
                worst = (err, r[jc], ours, lt);
            }
        }
        assert!(
            worst.0 <= 1e-12,
            "{name} {c}: rel err {:e} at ctl={} ours {:e} LTspice {:e}",
            worst.0,
            worst.1,
            worst.2,
            worst.3
        );
    }
}

#[test]
fn vswitch_dc_vs_ltspice() {
    let gmin = 1e-12;
    let ps = |on, off, ron, roff| Law::pspice(on, off, ron, roff);
    check_dc(
        "ps_dc",
        "v(c)",
        -1.0,
        gmin,
        &[
            ("i(s1)", ps(1.0, 0.0, 1.0, 1.0 / gmin), true),
            ("i(s2)", ps(0.8, 0.2, 1.0, 1e6), true),
            ("i(s3)", ps(0.0, 1.0, 1.0, 1e12), true),
            ("i(s4)", ps(0.5, 0.5, 1.0, 1e6), true),
            ("i(s5)", ps(0.75, 0.25, 1e-3, 1e9), true),
            ("i(s6)", ps(1.0, 0.0, 2.0, 1e4), true),
            ("i(s7)", ps(2.0, 0.0, 1.0, 1.0 / gmin), true),
            ("i(s8)", ps(2.5, 1.0, 50.0, 1e15), true),
            ("i(s9)", ps(1.5, 1.4, 1e-6, 1e3), true),
        ],
    );
    // gmin = 1e-10: default Roff = 1/gmin, gmin in parallel
    check_dc(
        "k1_gmin",
        "v(a)",
        -1.0,
        1e-10,
        &[("i(s2)", ps(1.0, 0.0, 1.0, 1e10), true)],
    );
}

#[test]
fn iswitch_and_csw_dc_vs_ltspice() {
    let gmin = 1e-12;
    let ps = |on, off, ron, roff| Law::pspice(on, off, ron, roff);
    let sw = |vt, vh, ron, roff| Law {
        sign: 1.0,
        vt,
        vh,
        ron,
        roff,
    };
    check_dc(
        "pcs_dc",
        "i(vs)",
        1.0,
        gmin,
        &[
            ("i(w1)", ps(1e-3, 0.0, 1.0, 1.0 / gmin), false),
            ("i(w2)", ps(2e-3, 0.5e-3, 1.0, 1e6), false),
            ("i(w3)", ps(0.0, 1e-3, 1.0, 1e6), false),
            ("i(w4)", ps(-1e-3, -3e-3, 0.5, 1e5), false),
        ],
    );
    check_dc(
        "cs_dc",
        "i(vs)",
        1.0,
        gmin,
        &[
            ("i(w1)", sw(0.5e-3, -0.2e-3, 1.0, 1e6), false),
            ("i(w2)", sw(0.4e-3, 0.0, 2.0, 1e4), false),
            ("i(w3)", sw(0.0, 0.0, 1.0, 1.0 / gmin), false),
        ],
    );
    // gmin = 1e-10: W default Roff = 1/gmin and no gmin in parallel
    check_dc(
        "k1_gmin",
        "i(vs)",
        1.0,
        1e-10,
        &[
            ("i(w1)", sw(0.0, 0.0, 1.0, 1e10), false),
            ("i(w2)", ps(1e-3, 0.0, 1.0, 1e10), false),
        ],
    );
}

/// CSW hysteresis in a transient (`cs_tran`): rows with a stable state agree exactly after
/// LTspice's modified-trap smoothing of the (k-1, k, k+1) triple.
#[test]
fn csw_hysteresis_vs_ltspice() {
    let Some((names, rows)) = fixture("cs_tran") else {
        return;
    };
    let sw = |vt, vh, ron, roff| Law {
        sign: 1.0,
        vt,
        vh,
        ron,
        roff,
    };
    let cases = [
        ("i(r1)", "i(vs)", sw(0.5e-3, 0.2e-3, 1.0, 1e6)),
        ("i(r2)", "i(vs)", sw(0.4e-3, 0.0, 2.0, 1e4)),
        ("i(r4)", "i(vs)", sw(0.0, 0.0, 1.0, 1e12)),
        ("i(r5)", "i(vt)", sw(0.0, 0.0, 1.0, 1e12)),
        ("i(r6)", "i(vt)", sw(0.5e-3, 0.2e-3, 1.0, 1e6)),
    ];
    for (ic, cc, law) in cases {
        let (ji, jc) = (col(&names, ic), col(&names, cc));
        let mut prev = false;
        let mut checked = 0;
        for tr in rows.chunks_exact(3) {
            let mut cur = [0.0; 3];
            let mut states = [false; 3];
            for (q, row) in tr.iter().enumerate() {
                let (gg, on) = g(&law, row[jc], prev);
                prev = on;
                states[q] = on;
                cur[q] = 1.0 / (1.0 / gg + 1.0);
            }
            if !(states[0] == states[1] && states[1] == states[2]) {
                continue;
            }
            let ts = [tr[0][0], tr[1][0], tr[2][0]];
            let w = (ts[1] - ts[0]) / (ts[2] - ts[0]);
            let ours = 0.5 * (cur[1] + cur[0] + (cur[2] - cur[0]) * w);
            let lt = tr[1][ji];
            assert!(
                (ours - lt).abs() <= 1e-12 * lt.abs(),
                "{ic} at t={}: ours {ours:e} LTspice {lt:e}",
                ts[1]
            );
            checked += 1;
        }
        assert!(checked > 100, "{ic}: {checked}");
    }
}

#[test]
fn pspice_law_mapping() {
    let l = Law::pspice(0.8, 0.2, 1.0, 1e6);
    assert_eq!((l.sign, l.vt, l.vh), (1.0, 0.5, -0.30000000000000004));
    let l = Law::pspice(0.0, 1.0, 1.0, 1e6);
    assert_eq!((l.sign, l.vt, l.vh), (-1.0, -0.5, -0.5));
    // inverted: on below Von
    assert!(g(&l, -0.1, false).0 == 1.0 && g(&l, 1.1, false).0 == 1e-6);
    let l = Law::pspice(0.5, 0.5, 1.0, 1e6);
    assert_eq!((l.vt, l.vh), (0.5, 0.0));
}
