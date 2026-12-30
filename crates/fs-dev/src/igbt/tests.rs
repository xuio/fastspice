//! The IGBT against numbers of `scripts/featval/igbtmodel.py` (own script from the published
//! equations: nested bisection, no Newton), its slopes against differences, T0 ≡ T1.

use fs_ir::Circuit;
use fs_spec::fmax;

use super::*;
use crate::devlanes::testutil::{run_of, t0_equals_t1};

fn circuit(models: &str, inst: &str) -> Circuit {
    let text = format!("* igbt\nVC c 0 5\nVG g 0 10\n{inst}\n{models}\n.op\n.end\n");
    let dir = fs_spec::tempdir::TempDir::new("fs-dev-igbt");
    let p = dir.path().join("t.net");
    std::fs::write(&p, text).unwrap();
    let d = fs_front::load(&p, &fs_front::FrontOptions::default()).expect("deck loads");
    assert!(!d.has_errors(), "{}", d.render_diagnostics());
    let c = d.circuits.into_iter().next().unwrap();
    std::sync::Arc::unwrap_or_clone(c)
}

fn params(card: &str) -> IgbtP<f64> {
    params_at(card, 27.0)
}

fn params_at(card: &str, temp: f64) -> IgbtP<f64> {
    let c = circuit(&format!(".model ig NIGBT({card})"), "Z1 c g 0 ig");
    let i = c
        .instances
        .iter()
        .position(|i| i.kind == InstKind::Igbt)
        .unwrap();
    resolve(&c, i as u32, temp, 27.0).expect("resolve")
}

/// The published equations at the script's own solution: with its V(d') and Q both balances
/// must close and the current must be the script's.
#[test]
fn dc_matches_the_script() {
    let b =
        "tau=1e-6 wb=6e-5 nb=4e14 kf=1.5 mun=900 mup=300 jsne=3e-12 area=2e-5 agd=8e-6 subthres=0";
    for (card, vge, vce, it, v, q) in [
        (
            "subthres=0",
            6.0,
            0.8,
            2.821305319777e-1,
            1.226202161030e-1,
            3.462460343134e-7,
        ),
        (
            "subthres=0",
            10.0,
            3.0,
            7.707815280339e0,
            2.108656734695e0,
            5.863014068584e-6,
        ),
        (
            "subthres=0",
            10.0,
            20.0,
            1.155674057840e1,
            1.908380435688e1,
            7.018540259462e-6,
        ),
        (
            "subthres=0",
            10.0,
            400.0,
            1.879522378010e1,
            3.991286008703e2,
            3.855233251913e-6,
        ),
        (
            b,
            6.0,
            0.8,
            2.432287027461e-1,
            1.686156205546e-1,
            1.062532296971e-7,
        ),
        (
            b,
            10.0,
            3.0,
            7.523399893658e0,
            2.090412301956e0,
            2.265904527352e-6,
        ),
        (
            b,
            10.0,
            400.0,
            2.340453291551e1,
            3.991400204213e2,
            1.960726228231e-6,
        ),
    ] {
        let p = params(card);
        let pt = point(&p, [vce, vge, v, q / p.ku], 1e-12);
        for (what, got) in [("IT", pt.it.x), ("drain", pt.drain.x), ("base", pt.loss.x)] {
            assert!(
                (got / it - 1.0).abs() < 2e-9,
                "{card} vge {vge} vce {vce} {what}: {got:e} script {it:e}"
            );
        }
    }
}

/// Every slope against a central difference, over all branches of the equations.
#[test]
fn slopes_match_differences() {
    slopes(&params("subthres=0.1 vtd=0.5"));
    slopes(&params_at("subthres=0.1 vtd=-6", 175.0));
}

fn slopes(p: &IgbtP<f64>) {
    let mut n = 0;
    for vce in [-20.0, 0.3, 1.0, 40.0, 700.0] {
        for vge in [-5.0, 4.6, 6.0, 15.0] {
            for v in [-0.4, 0.2, 3.0, 300.0, 1003.5] {
                for u in [-3.0, 1e-7, 0.4, 0.9, 5.0, 3e3, 2e5] {
                    let at = [vce, vge, v, u];
                    let all = |a: [f64; 4]| {
                        let q = point(p, a, 1e-12);
                        let (x, y) = charges(p, a);
                        [q.it, q.drain, q.loss, q.ccer, x, y]
                    };
                    let mid = all(at);
                    for k in 0..4 {
                        let h = 1e-6 * fmax(at[k].abs(), if k == 3 { 1e-9 } else { 1e-2 });
                        let (mut hi, mut lo) = (at, at);
                        hi[k] += h;
                        lo[k] -= h;
                        let (hi, lo) = (all(hi), all(lo));
                        for j in 0..6 {
                            let num = (hi[j].x - lo[j].x) / (2.0 * h);
                            let d = mid[j].d[k];
                            // round-off of the difference: eps * |value| / h
                            let tol = 2e-4 * fmax(num.abs(), d.abs())
                                + 1e-15 * mid[j].x.abs() / h
                                + 1e-18;
                            assert!(
                                (num - d).abs() <= tol,
                                "{at:?} out {j} var {k}: {d:e} difference {num:e}"
                            );
                            n += 1;
                        }
                    }
                }
            }
        }
    }
    assert_eq!(n, 5 * 4 * 5 * 7 * 24);
}

/// The two forms of the emitter-base voltage and of every charge meet without a jump.
#[test]
fn no_jumps() {
    jumps(&params(""));
    // hot, the diffusion voltage at Q0 is above the 0.6 V of the junction
    jumps(&params_at("", 175.0));
    jumps(&params_at("tau=100n", 150.0));
}

fn jumps(p: &IgbtP<f64>) {
    let gap = |a: [f64; 4], b: [f64; 4]| {
        let (x, y) = (point(p, a, 0.0), point(p, b, 0.0));
        let ((s, t), (c, d)) = (charges(p, a), charges(p, b));
        [
            (x.it.x - y.it.x).abs(),
            (x.drain.x - y.drain.x).abs(),
            (x.loss.x - y.loss.x).abs(),
            1e9 * (s.x - c.x).abs(),
            1e9 * (t.x - d.x).abs(),
        ]
        .into_iter()
        .fold(0.0, fmax)
    };
    let e = 1e-11;
    for (a, b) in [
        ([5.0, 10.0, 1.0, -e], [5.0, 10.0, 1.0, e * 1e-3]),
        ([5.0, 10.0, 1.0, 0.6 - e], [5.0, 10.0, 1.0, 0.6 + e]),
        ([5.0, 10.0, -e, 10.0], [5.0, 10.0, e, 10.0]),
        ([5.0, 10.0, -0.3 - e, 10.0], [5.0, 10.0, -0.3 + e, 10.0]),
        ([5.0, 10.0, 5.3 - e, 10.0], [5.0, 10.0, 5.3 + e, 10.0]),
        (
            [5.0, 5.0 + 1e-3 - e, 5.0, 10.0],
            [5.0, 5.0 + 1e-3 + e, 5.0, 10.0],
        ),
    ] {
        assert!(gap(a, b) < 2e-5, "{a:?}: jump {:e}", gap(a, b));
    }
}

#[test]
fn values_out_of_range_are_refused() {
    let refused = |card: &str| {
        let c = circuit(&format!(".model ig NIGBT({card})"), "Z1 c g 0 ig");
        let i = c
            .instances
            .iter()
            .position(|i| i.kind == InstKind::Igbt)
            .unwrap();
        resolve(&c, i as u32, 27.0, 27.0).is_err()
    };
    for bad in [
        "nb=0", "tau=-1", "agd=2e-5", "wb=1e-6", "nb=1e18", "cgs=-1n", "area=0",
    ] {
        assert!(refused(bad), "{bad} accepted");
    }
    assert!(!refused("nb=1e15 wb=2e-4 foo=3"));
    assert_eq!(
        unknown_words(&circuit(".model ig NIGBT(foo=3 vt=4 rg=1)", "Z1 c g 0 ig").models[0].params),
        ["foo", "rg"]
    );
}

#[test]
fn tiers_agree() {
    let c = circuit(
        ".model ig NIGBT()\n.model pg PIGBT(tau=2e-6 vt=-4)",
        "Z1 c g 0 ig\nZ2 c g 0 ig m=2\nZ3 0 g c pg\nZ4 c g 0 ig 2e-5 off\nZ5 c g 0 ig",
    );
    assert!(t0_equals_t1(&c, run_of(&c), 7, 60, 20.0) > 0);
}
