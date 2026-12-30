//! T0 == T1 bitwise on every test circuit, check mode in lockstep, and the safety
//! nets: check mode must catch a tier divergence, T0 must catch a device that leaves a declared
//! cell unwritten, the planner must decline unknown kinds with a key.

mod common;

use common::circuits::*;
use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan_with};
use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus, PlanCx, States,
    Tier,
};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind};

/// FSSPEC-1, pinned: the tier tests below are FSSPEC-1's (FSSPEC-2, the default since
/// 2026-10-09, has its own: `fsspec2_tiers_bitwise_and_levers_fire`).
const FS1: PlanOptions = PlanOptions {
    spec: fs_spec::SpecVersion::Fs1,
    lu_block: fs_core::LuBlock::Off,
};

fn run(
    c: &Circuit,
    reg: &[&'static dyn DeviceKind],
    tier: ExecTier,
) -> Result<(Waveforms, RunStats), SimError> {
    let p = plan_with(c, &FS1, reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p)?;
    let mut w = Waveforms::default();
    let st = if p.has_tran() {
        sim.run_tran(tier, &mut w)?
    } else {
        sim.run_op(tier, &mut w)?
    };
    Ok((w, st))
}

fn bits(w: &Waveforms) -> (Vec<u64>, Vec<Vec<u64>>) {
    (
        w.scale.iter().map(|v| v.to_bits()).collect(),
        w.data
            .iter()
            .map(|c| c.iter().map(|v| v.to_bits()).collect())
            .collect(),
    )
}

#[test]
fn t0_equals_t1_bitwise_and_check_mode_passes() {
    let mut cases = all_tran();
    cases.push(("diode_op", diode_op()));
    for (name, c) in cases {
        let (w0, s0) = run(&c, REG, ExecTier::T0).unwrap_or_else(|e| panic!("{name} T0: {e}"));
        let (w1, s1) = run(&c, REG, ExecTier::T1).unwrap_or_else(|e| panic!("{name} T1: {e}"));
        let (wc, sc) =
            run(&c, REG, ExecTier::Check).unwrap_or_else(|e| panic!("{name} check: {e}"));
        assert_eq!(bits(&w0), bits(&w1), "{name}: T0 and T1 waveforms differ");
        assert_eq!(bits(&w0), bits(&wc), "{name}: check-mode waveforms differ");
        let norm = |mut s: RunStats| {
            s.tier = "";
            s
        };
        assert_eq!(norm(s0.clone()), norm(s1), "{name}: stats differ");
        assert_eq!(norm(s0.clone()), norm(sc), "{name}: check stats differ");
        println!(
            "{name}: rows {} points {} rejected {} iters {} op {:?} g4 {} g3 {}",
            s0.rows,
            s0.points,
            s0.rejected,
            s0.iterations,
            s0.op_path,
            s0.guards.g4_flips,
            s0.guards.g3_fired
        );
    }
}

/// T2 (fs-jit LU kernels, forced: compiled at every reorder point) is bitwise T0 and T1: check
/// mode runs T0 against the fast engine with T2 attached, and the T2 run's waveforms and
/// statistics equal the T1-only run's, in every spec version. A private cache per test keeps
/// the counts exact.
#[test]
fn t2_lu_kernels_equal_t0_and_t1() {
    use fs_core::{JitCache, LuTier};
    use std::sync::Arc;
    let mut cases = all_tran();
    cases.push(("diode_op", diode_op()));
    let mut t2_its = 0;
    // both spec versions (FSSPEC-2 the default since 2026-10-09)
    let specs = fs_spec::SpecVersion::ALL;
    for ((name, c), spec) in cases
        .into_iter()
        .flat_map(|nc| specs.map(|v| (nc.clone(), v)))
    {
        let p = plan_with(
            &c,
            &PlanOptions {
                spec,
                ..Default::default()
            },
            REG,
        )
        .unwrap_or_else(|d| panic!("{d:?}"));
        let go = |tier: ExecTier, lu: LuTier| {
            let mut sim = Sim::new(&p).unwrap();
            sim.set_lu_tier(lu);
            sim.set_jit_cache(Arc::new(JitCache::default()));
            let mut w = Waveforms::default();
            let st = if p.has_tran() {
                sim.run_tran(tier, &mut w)
            } else {
                sim.run_op(tier, &mut w)
            }
            .unwrap_or_else(|e| panic!("{name} {tier:?} {lu:?}: {e}"));
            (w, st, sim.lu_jit_report().clone())
        };
        let (w1, s1, r1) = go(ExecTier::T1, LuTier::T1);
        let (w2, s2, r2) = go(ExecTier::T1, LuTier::T2);
        let (wc, sc, rc) = go(ExecTier::Check, LuTier::T2);
        assert_eq!(bits(&w1), bits(&w2), "{name}: T1 and T2 waveforms differ");
        assert_eq!(bits(&w1), bits(&wc), "{name}: check (T2) waveforms differ");
        let norm = |mut s: RunStats| {
            s.tier = "";
            s
        };
        assert_eq!(norm(s1), norm(s2.clone()), "{name}: stats differ");
        assert_eq!(norm(s2), norm(sc), "{name}: check stats differ");
        assert_eq!(r1.t2_iterations, 0);
        assert_eq!(r2.errors, 0, "{name}: {:?}", r2.first_error);
        // every LU call after the first reorder runs T2 (forced, synchronous)
        assert_eq!(r2.t2_iterations, r2.iterations, "{name}");
        assert_eq!(rc.t2_iterations, rc.iterations, "{name}");
        assert!(r2.attached >= 1 && r2.compiles >= 1, "{name}: {r2:?}");
        t2_its += r2.t2_iterations;
    }
    assert!(t2_its > 1000, "{t2_its}");
}

#[test]
fn diode_op_point() {
    let (w, st) = run(&diode_op(), REG, ExecTier::Check).unwrap();
    let a = w.data[col(&w, "V(a)")][0];
    let i = -w.data[col(&w, "I(v1)")][0];
    // KCL and the diode equation at the OP
    assert!((i - (5.0 - a) / 1e3).abs() < 1e-12, "i {i} a {a}");
    let id = 1e-14 * (fs_libm::exp(a / 0.025852) - 1.0);
    // within Newton's tolerance (vd converged to ~reltol): 1e-3 relative in the current
    assert!((id - i).abs() < 1e-3 * i, "diode current {id} vs {i}");
    assert!(a > 0.6 && a < 0.75);
    assert_eq!(st.rows, 1);
}

// ------------------------------------------------------------ negative tests

/// A conductance device (marker kind Jfet, 2 terminals) whose T1 path differs by 1e-9 relative
/// (a 1-ulp difference can be absorbed by the fold's rounding and is then, correctly, no
/// mismatch: check mode compares the bits the spec defines).
struct Divergent;
struct DivGroup {
    cells: Vec<[u32; 4]>,
}
impl DeviceKind for Divergent {
    fn key(&self) -> &'static str {
        "test:divergent"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut cells = Vec::new();
        for &i in insts {
            let t = cx.circuit().instances[i as usize].terminals.clone();
            cells.push([
                cx.matrix(i, t[0], t[0], Class::Iter),
                cx.matrix(i, t[0], t[1], Class::Iter),
                cx.matrix(i, t[1], t[0], Class::Iter),
                cx.matrix(i, t[1], t[1], Class::Iter),
            ]);
        }
        Ok(Some(Box::new(DivGroup { cells })))
    }
}
impl Group for DivGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let g = if tier == Tier::Fast {
            1e-3 * (1.0 + 1e-9)
        } else {
            1e-3
        };
        for c in &self.cells {
            out[c[0] as usize] = g;
            out[c[1] as usize] = -g;
            out[c[2] as usize] = -g;
            out[c[3] as usize] = g;
        }
        Ok(IterStatus::default())
    }
}

/// Declares an ITER RHS cell and never writes it.
struct Lazy;
struct LazyGroup;
impl DeviceKind for Lazy {
    fn key(&self) -> &'static str {
        "test:lazy"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        for &i in insts {
            let t = cx.circuit().instances[i as usize].terminals[0];
            cx.rhs(i, t, Class::Iter);
        }
        Ok(Some(Box::new(LazyGroup)))
    }
}
impl Group for LazyGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
}

static REG_DIV: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &Divergent];
static REG_LAZY: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &TCap, &Lazy];

fn with_marker() -> Circuit {
    let mut b = B::new();
    b.v(
        "v1",
        "in",
        "0",
        TWave::Pulse([0.0, 1.0, 1e-6, 1e-7, 1e-7, 1e-5, 2e-5]),
    );
    b.r("r1", "in", "a", 1e3);
    b.cap("c1", "a", "0", 1e-9);
    let mut c = b.build();
    let mut marker = c.instances[1].clone();
    marker.name = "x1".into();
    marker.kind = InstKind::Jfet;
    marker.params.clear();
    c.instances.push(marker);
    c.analyses.push(fs_ir::Analysis::Tran {
        tstep: 0.0,
        tstop: 1e-5,
        tstart: 0.0,
        tmax: None,
        uic: false,
        startup: false,
        steady: Default::default(),
    });
    c
}

#[test]
fn check_mode_catches_divergence() {
    let c = with_marker();
    // each tier alone runs fine
    run(&c, REG_DIV, ExecTier::T0).unwrap();
    run(&c, REG_DIV, ExecTier::T1).unwrap();
    match run(&c, REG_DIV, ExecTier::Check) {
        Err(SimError::Mismatch(d)) => {
            let text = d.to_string();
            println!("{text}");
            // caught at the load (the device cells) before the fold reaches A
            assert_eq!(d.stage, "load");
            assert!(text.contains("first difference cells_iter"), "{text}");
            assert!(text.contains("x1"), "report names the instance: {text}");
            assert!(d.ir_json.contains("\"x1\""));
        }
        other => panic!("expected a mismatch, got {other:?}"),
    }
}

#[test]
fn t0_catches_unwritten_cell() {
    let c = with_marker();
    match run(&c, REG_LAZY, ExecTier::T0) {
        Err(SimError::Internal(m)) => assert!(m.contains("did not write"), "{m}"),
        other => panic!("expected an internal error, got {other:?}"),
    }
}

#[test]
fn planner_declines_with_keys() {
    let c = with_marker();
    let d = plan_with(&c, &PlanOptions::default(), REG).unwrap_err();
    assert_eq!(d.key, "core:nokind:Jfet");
    assert_eq!(d.inst, Some(3));
    let mut c2 = rc_pulse();
    c2.analyses.push(fs_ir::Analysis::Ac {
        hb: false,
        sweep: fs_ir::Sweep::Dec,
        points: 10.0,
        fstart: 1.0,
        fstop: 1e6,
        list: vec![],
    });
    assert_eq!(
        plan_with(&c2, &PlanOptions::default(), REG)
            .unwrap_err()
            .key,
        "core:ac:test:V" // a test kind without an AC stamp
    );
    let mut c3 = rc_pulse();
    c3.options.other.push(fs_ir::Param {
        key: "foo".into(),
        value: fs_ir::Value::Num(1.0),
    });
    assert_eq!(
        plan_with(&c3, &PlanOptions::default(), REG)
            .unwrap_err()
            .key,
        "lt:option:foo"
    );
}

#[test]
fn g8_excludes_imposed_capacitors() {
    // c1 across an ideal source (imposed), c2 behind a resistor (free)
    let mut b = B::new();
    b.v("v1", "in", "0", TWave::Dc(1.0));
    b.cap("c1", "in", "0", 1e-9);
    b.r("r1", "in", "a", 1e3);
    b.cap("c2", "a", "0", 1e-9);
    b.tran(0.0, 1e-5, None, false);
    let c = b.build();
    let p = plan_with(&c, &PlanOptions::default(), REG).unwrap();
    let s = p.stats();
    assert_eq!(s.linear_caps, 2);
    assert_eq!(s.g8_excluded, 1);
    assert_eq!(s.lte_charges, 1);
    // sensing the source current makes the capacitor's current matter again
    let mut c = c;
    c.instances[0].flags.sensed_i = true;
    let p = plan_with(&c, &PlanOptions::default(), REG).unwrap();
    assert_eq!(p.stats().g8_excluded, 0);
}

/// FSSPEC-2 S3 hook: the LTE estimate can be evaluated after a failed iteration 2 (from the
/// states at the current iterate) without changing a single result bit.
#[test]
fn elte_probe_changes_nothing() {
    for (name, c) in [("rectifier", rectifier(20e-12)), ("clamp", clamp())] {
        let p = plan_with(&c, &FS1, REG).unwrap();
        let mut sim = Sim::new(&p).unwrap();
        let mut w0 = Waveforms::default();
        let s0 = sim.run_tran(ExecTier::Check, &mut w0).unwrap();
        sim.set_elte_probe(true);
        let mut w1 = Waveforms::default();
        let mut s1 = sim.run_tran(ExecTier::Check, &mut w1).unwrap();
        println!(
            "{name}: {} probes; loads {} solves {} iterations {}",
            s1.elte_probes, s1.loads, s1.solves, s1.iterations
        );
        assert!(s1.elte_probes > 0, "{name}: iteration 2 failed somewhere");
        assert_eq!(bits(&w0), bits(&w1), "{name}: probe changed the waveforms");
        s1.elte_probes = 0;
        assert_eq!(s0, s1, "{name}: probe changed the stats");
        assert_eq!(s0.elte_aborts + s0.iter1_tests + s0.iter1_passes, 0);
        assert_eq!(
            s0.loads, s0.iterations,
            "one load per Newton iteration in FSSPEC-1"
        );
        assert!(s0.solves <= s0.loads);
    }
}

/// FSSPEC-2 on every test circuit: T0 == T1 == check mode bitwise within the
/// version, the levers fire (iteration-1 acceptance, prediction, early-LTE abort), the counters
/// are consistent, and the result is recorded as FSSPEC-2. FSSPEC-1 runs report no FSSPEC-2
/// activity.
#[test]
fn fsspec2_tiers_bitwise_and_levers_fire() {
    use fs_spec::SpecVersion;
    let opts = PlanOptions {
        spec: SpecVersion::Fs2,
        ..Default::default()
    };
    let mut cases = all_tran();
    cases.push(("diode_op", diode_op()));
    let (mut passes, mut preds, mut elte) = (0, 0, 0);
    for (name, c) in cases {
        let p = plan_with(&c, &opts, REG).unwrap_or_else(|d| panic!("{d:?}"));
        let go = |tier: ExecTier| {
            let mut sim = Sim::new(&p).unwrap();
            let mut w = Waveforms::default();
            let st = if p.has_tran() {
                sim.run_tran(tier, &mut w)
            } else {
                sim.run_op(tier, &mut w)
            }
            .unwrap_or_else(|e| panic!("{name} {tier:?}: {e}"));
            (w, st)
        };
        let (w0, s0) = go(ExecTier::T0);
        let (w1, s1) = go(ExecTier::T1);
        let (wc, sc) = go(ExecTier::Check);
        assert_eq!(
            bits(&w0),
            bits(&w1),
            "{name}: FSSPEC-2 T0 and T1 waveforms differ"
        );
        assert_eq!(
            bits(&w0),
            bits(&wc),
            "{name}: FSSPEC-2 check waveforms differ"
        );
        let norm = |mut s: RunStats| {
            s.tier = "";
            s
        };
        assert_eq!(norm(s0.clone()), norm(s1), "{name}: stats differ");
        assert_eq!(norm(s0.clone()), norm(sc), "{name}: check stats differ");
        assert_eq!(s0.spec, "FSSPEC-2");
        assert_eq!(
            s0.iter1_tests,
            s0.iter1_passes + s0.consistency_failures,
            "{name}"
        );
        // a pass costs two loads and one solve
        assert!(s0.loads >= s0.solves + s0.iter1_passes, "{name}");
        assert!(
            !s0.lda_off,
            "{name}: every kind here has a consistency rule"
        );
        let (_, f1) = run(&c, REG, ExecTier::T1).unwrap();
        assert_eq!(
            f1.iter1_tests + f1.predictions + f1.elte_aborts + f1.cool_periods + f1.cool_skips,
            0
        );
        println!(
            "{name}: FSSPEC-1 points {} loads {} solves {} | FSSPEC-2 points {} loads {} \
             solves {} tests {} passes {} predictions {} elte {}",
            f1.points,
            f1.loads,
            f1.solves,
            s0.points,
            s0.loads,
            s0.solves,
            s0.iter1_tests,
            s0.iter1_passes,
            s0.predictions,
            s0.elte_aborts
        );
        passes += s0.iter1_passes;
        preds += s0.predictions;
        elte += s0.elte_aborts;
    }
    assert!(
        passes > 100 && preds > 100 && elte > 0,
        "{passes} {preds} {elte}"
    );
}
