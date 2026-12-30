//! fs-core with the real device kinds of fs-dev: analytic checks with
//! instance `IC=`/`ic=` under `uic` (`PlanCx::capacitance_ic`/`inductance_ic`), real sources,
//! diode, coupled inductors, and the public A-device probe decks; every run in check mode
//! (T0 and T1 in lockstep, bitwise) and compared with separate T0/T1 runs.

mod common;

#[path = "../../fs-dev/tests/support/minicore.rs"]
#[allow(clippy::all)]
mod minicore;

use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, Model, Param, Source, Value, Wave, WaveKind};

fn set(c: &mut Circuit, i: InstId, key: &str, v: f64) {
    c.instances[i as usize].params.push(Param {
        key: key.into(),
        value: Value::Num(v),
    });
}

fn bits(w: &Waveforms) -> Vec<Vec<u64>> {
    let mut v = vec![w.scale.iter().map(|x| x.to_bits()).collect::<Vec<_>>()];
    v.extend(
        w.data
            .iter()
            .map(|c| c.iter().map(|x| x.to_bits()).collect()),
    );
    v
}

/// Run in check mode, then T0 and T1 separately; all bitwise equal. Returns the check run.
fn run3(c: &Circuit) -> Result<(Waveforms, RunStats), SimError> {
    run_tiers(c, &[ExecTier::Check, ExecTier::T0, ExecTier::T1])
}

fn run_tiers(c: &Circuit, tiers: &[ExecTier]) -> Result<(Waveforms, RunStats), SimError> {
    let p = plan(c, &PlanOptions::default()).unwrap_or_else(|d| panic!("{d:?}"));
    let mut out = Vec::new();
    for &tier in tiers {
        let mut sim = Sim::new(&p)?;
        let mut w = Waveforms::default();
        let mut st = if p.has_tran() {
            sim.run_tran(tier, &mut w)?
        } else {
            sim.run_op(tier, &mut w)?
        };
        st.tier = "";
        out.push((w, st));
    }
    for k in 1..out.len() {
        assert_eq!(bits(&out[0].0), bits(&out[k].0), "tiers differ");
        assert_eq!(out[0].1, out[k].1, "stats differ");
    }
    Ok(out.swap_remove(0))
}

/// Worst error after t = 0 (under `uic` the t = 0 row is LTspice's unsolved report row of
/// zeros).
fn max_err(w: &Waveforms, name: &str, f: impl Fn(f64) -> f64) -> f64 {
    let c = col(w, name);
    w.scale
        .iter()
        .zip(&w.data[c])
        .skip(1)
        .map(|(&t, &v)| (v - f(t)).abs())
        .fold(0.0, |m, e| if e > m { e } else { m })
}

#[test]
fn rc_with_capacitor_ic_uic() {
    let mut b = B::new();
    b.r("r1", "n1", "0", 1e3);
    let c1 = b.cap("c1", "n1", "0", 1e-6);
    b.tran(0.0, 5e-3, Some(5e-3), true);
    let mut c = b.build();
    set(&mut c, c1, "ic", 1.0);
    let (w, st) = run3(&c).unwrap();
    // node starts at 0 (uic, no .ic) but the charge state is C*IC: the first step jumps to ~1
    let e = max_err(&w, "V(n1)", |t| {
        if t == 0.0 {
            0.0
        } else {
            fs_libm::exp(-t / 1e-3)
        }
    });
    println!("real RC with IC=: err {e:.3e}, points {}", st.points);
    assert!(e < 1.5e-2, "{e}");
}

#[test]
fn rl_with_inductor_ic_uic() {
    let mut b = B::new();
    b.r("r1", "n1", "0", 10.0);
    let l1 = b.ind("l1", "n1", "0", 10e-3);
    b.tran(0.0, 5e-3, Some(5e-3), true);
    let mut c = b.build();
    set(&mut c, l1, "ic", 0.1);
    set(&mut c, l1, "rser", 0.0);
    let (w, st) = run3(&c).unwrap();
    let e = max_err(&w, "I(l1)", |t| 0.1 * fs_libm::exp(-t / 1e-3));
    println!("real RL with ic=: err {e:.3e}, points {}", st.points);
    assert!(e < 1.5e-3, "{e}");
}

#[test]
fn rlc_pulse_diode_transformer_run_bitwise() {
    let mut cases: Vec<(&str, Circuit)> = Vec::new();
    // RLC driven by a PULSE (real source waveform, breakpoints)
    {
        let mut b = B::new();
        b.v(
            "v1",
            "in",
            "0",
            TWave::Pulse([0.0, 1.0, 1e-5, 1e-7, 1e-7, 1e-4, 2e-4]),
        );
        b.r("r1", "in", "a", 10.0);
        b.ind("l1", "a", "b", 1e-3);
        b.cap("c1", "b", "0", 1e-6);
        b.tran(0.0, 1e-3, None, false);
        cases.push(("rlc_pulse", b.build()));
    }
    // half-wave rectifier with a real diode model
    {
        let mut b = B::new();
        b.v("v1", "in", "0", TWave::Sin(0.0, 10.0, 1e3));
        let d = b.diode("d1", "in", "out", 0.0, 0.0, 0.0);
        b.r("rl", "out", "0", 1e3);
        b.cap("cl", "out", "0", 10e-6);
        b.tran(0.0, 5e-3, None, false);
        let mut c = b.build();
        c.models.push(Model {
            name: "dx".into(),
            type_name: "d".into(),
            params: vec![
                Param {
                    key: "is".into(),
                    value: Value::Num(1e-14),
                },
                Param {
                    key: "cjo".into(),
                    value: Value::Num(10e-12),
                },
            ],
            loc: None,
        });
        let inst = &mut c.instances[d as usize];
        inst.model = Some(0);
        inst.params.clear();
        cases.push(("rectifier", c));
    }
    // coupled inductors
    {
        let mut b = B::new();
        b.v("v1", "in", "0", TWave::Sin(0.0, 5.0, 10e3));
        b.r("rs", "in", "p", 1.0);
        let l1 = b.ind("l1", "p", "0", 1e-3);
        let l2 = b.ind("l2", "s", "0", 4e-3);
        b.k("k1", l1, l2, 0.95);
        b.r("rl", "s", "0", 100.0);
        b.tran(0.0, 3e-4, None, false);
        cases.push(("transformer", b.build()));
    }
    for (name, c) in cases {
        let (w, st) = run3(&c).unwrap_or_else(|e| panic!("{name}: {e}"));
        println!(
            "real {name}: points {} rejected {} iters {} g4 {} op {:?}",
            st.points, st.rejected, st.iterations, st.guards.g4_flips, st.op_path
        );
        if name == "rectifier" {
            let out = &w.data[col(&w, "V(out)")];
            let mx = out.iter().fold(0.0f64, |m, &v| if v > m { v } else { m });
            assert!(mx > 9.0 && mx < 9.5, "rectifier peak {mx}");
        }
    }
}

/// minicore's deck parser keeps V waveforms aside; put them into the IR sources.
fn deck_circuit(text: &str) -> Circuit {
    let d = minicore::parse(text);
    let mut c = d.ir;
    for (i, w) in d.waves {
        let (dc, wave) = match w {
            minicore::Wave::Dc(v) => (Some(v), None),
            minicore::Wave::Pwl(p) => (
                None,
                Some(Wave {
                    kind: WaveKind::Pwl,
                    args: vec![],
                    ncycles: None,
                    pwl: p,
                    pwl_repeat: None,
                    samples: None,
                }),
            ),
            minicore::Wave::Pulse(a, nc) => (
                None,
                Some(Wave {
                    kind: WaveKind::Pulse,
                    args: a.to_vec(),
                    ncycles: nc,
                    pwl: vec![],
                    pwl_repeat: None,
                    samples: None,
                }),
            ),
        };
        c.instances[i as usize].source = Some(Source { dc, ac: None, wave });
    }
    c.analyses.push(fs_ir::Analysis::Tran {
        tstep: 0.0,
        tstop: d.tstop,
        tstart: 0.0,
        tmax: Some(d.tmax),
        uic: false,
        startup: false,
        steady: Default::default(),
    });
    c
}

#[test]
fn adevice_probe_decks_through_the_core() {
    let root = fs_spec::manifest_dir!().join("../../tests/decks/ltadev");
    let mut decks = Vec::new();
    for dir in ["", "semantics", "random"] {
        let Ok(rd) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "net") {
                decks.push(p);
            }
        }
    }
    decks.sort();
    let (mut ran, mut declined) = (0, Vec::new());
    for p in &decks {
        let text = std::fs::read_to_string(p).unwrap();
        let c = std::panic::catch_unwind(|| deck_circuit(&text));
        let Ok(c) = c else {
            declined.push(format!("{}: minicore cannot parse", p.display()));
            continue;
        };
        match plan(&c, &PlanOptions::default()) {
            Err(d) => declined.push(format!("{}: {}", p.display(), d.key)),
            Ok(_) => {
                // check mode runs T0 and T1 in lockstep (bitwise per iteration)
                let (_, st) = run_tiers(&c, &[ExecTier::Check])
                    .unwrap_or_else(|e| panic!("{}: {e}", p.display()));
                ran += 1;
                println!(
                    "{}: points {} rejected {} iters {} g4 flips {} restarts {} diag {}",
                    p.file_name().unwrap().to_string_lossy(),
                    st.points,
                    st.rejected,
                    st.iterations,
                    st.guards.g4_flips,
                    st.guards.g4_restarts,
                    st.diagnostics.len()
                );
            }
        }
    }
    for d in &declined {
        println!("declined/skipped: {d}");
    }
    println!(
        "{ran} A-device decks ran in check mode (T0 == T1), {} declined",
        declined.len()
    );
    if !decks.is_empty() {
        assert!(ran > 0);
    }
}

/// Crossing cut of the step controller: an implicit slewing
/// SCHMITT (tripdt 100n) behind a saturated OTA comparator flips inside a step the 5.4
/// extrapolation could not bound. The cut retries at `h/8`, order 1, until the step across the
/// flip is within the bracket: a handful of cuts (8: each attempt about half the last) for this one
/// crossing, the SCHMITT's 0.5 V point within 3 tripdt of LTspice's 50.0101 ms (fixture
/// `xc_ota`), bitwise across T0/T1/check; `fs_xcut=0` cuts nothing and puts the edge late;
/// without a given tripdt nothing is cut (as LTspice).
#[test]
fn crossing_cut_bounded_and_on_time() {
    let deck = |opt: &str| {
        format!(
            "* xcut\nVr in 0 PWL(0 -10m 100m 10m)\n\
             A1 0 in 0 0 0 0 ota 0 OTA cout=1f rout=10Meg vhigh=2 vlow=0\n\
             A2 ota 0 0 0 0 0 tmr 0 SCHMITT vt=0.1 vh=0.01 trise=20u tfall=100n tripdt=100n\n\
             {opt}.tran 0 200m\n.end\n"
        )
    };
    let t50 = |w: &Waveforms| {
        let v = &w.data[col(w, "V(tmr)")];
        let k = (1..v.len())
            .find(|&k| v[k - 1] < 0.5 && v[k] >= 0.5)
            .expect("edge");
        let f = (0.5 - v[k - 1]) / (v[k] - v[k - 1]);
        w.scale[k - 1] + f * (w.scale[k] - w.scale[k - 1])
    };
    let (w, st) = run3(&deck_circuit(&deck(""))).unwrap();
    // each cut retries at h/8 and the points short of the crossing regrow the step 2x each:
    // here every attempt across the edge is half the last (trace: cuts at
    // 24.4u, 12.2u, ... 95n, 8 cuts); tmax = tstop/1000 = 200 us: ceil(log2(200u/100n)) = 11
    let x = st.guards.xcuts;
    assert!((1..=11).contains(&x), "xcuts {x}");
    let t = t50(&w);
    assert!((t - 50.0101e-3).abs() <= 3e-7, "edge at {t:e}");
    let (w, st) = run3(&deck_circuit(&deck(".options fs_xcut=0\n"))).unwrap();
    assert_eq!(st.guards.xcuts, 0);
    let t = t50(&w);
    assert!((t - 50.0101e-3).abs() > 1e-5, "fs_xcut=0 edge at {t:e}");
    // without a given tripdt LTspice is late too (49.9692 ms, probe d3probe/xota_nt): no cut
    let nt = deck("").replace(" tripdt=100n", "");
    let (_, st) = run3(&deck_circuit(&nt)).unwrap();
    assert_eq!(st.guards.xcuts, 0, "no given tripdt");
}
