//! G17 linear-solve accuracy: threshold pivoting at pivrel 1e-3
//! admits a factor 1e3 of element growth per step. A device that stamps the classic growth
//! matrix (unit diagonal, -999 below it, ones in the last column; every diagonal pivot passes
//! `|v| >= 1e-3 * cmax`) makes the LU grow by ~1e3^(n-2) although the matrix is well
//! conditioned (cond ~3.5e3 at n = 6). n = 6: backward error ~3e-5, error ~4e-4 (within the node
//! tolerance): G17 refines and keeps the refined iterate (a polish). n = 8: error ~3e2: the
//! refined iterate is farther than the node tolerance, so Newton continues from it with every
//! solve of the attempt refined, and converges to the exact solution. n = 16: refinement does not
//! converge (growth ~1e42): the iterate is kept unchanged and reported (unresolved). The growth
//! device has no S1 rule, so the iteration-1 path is exercised by IBM ibmpg1t (linear, S1). All
//! runs in check mode (T0 == T1).

mod common;

use common::*;
use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan_with};
use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus, PlanCx, States,
    StepCx, Tier,
};
use fs_ir::output::Waveforms;
use fs_ir::{Circuit, InstId, InstKind};

const G: f64 = 999.0;

fn m(n: usize, i: usize, j: usize) -> f64 {
    if j == n - 1 || i == j {
        1.0
    } else if j < i {
        -G
    } else {
        0.0
    }
}

/// The exact solution the RHS is built from.
fn xt(i: usize) -> f64 {
    1.0 + (i % 7) as f64 / 7.0
}

/// Stamps `M x = M xt` on its terminals (marker kind Jfet); n = number of terminals.
struct Growth;
struct GrowthGroup {
    mat: Vec<(u32, f64)>,
    rhs: Vec<(u32, f64)>,
}
impl DeviceKind for Growth {
    fn key(&self) -> &'static str {
        "test:growth"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (mut mat, mut rhs) = (Vec::new(), Vec::new());
        for &k in insts {
            let t = cx.circuit().instances[k as usize].terminals.clone();
            let n = t.len();
            for i in 0..n {
                let mut b = 0.0;
                for j in 0..n {
                    if m(n, i, j) != 0.0 {
                        mat.push((cx.matrix(k, t[i], t[j], Class::Iter), m(n, i, j)));
                        b += m(n, i, j) * xt(j);
                    }
                }
                rhs.push((cx.rhs(k, t[i], Class::Iter), b));
            }
        }
        Ok(Some(Box::new(GrowthGroup { mat, rhs })))
    }
}
impl Group for GrowthGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        for &(c, v) in self.mat.iter().chain(&self.rhs) {
            out[c as usize] = v;
        }
        Ok(IterStatus::default())
    }
}

static GROWTH: Growth = Growth;
static REG_GROWTH: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &GROWTH];

/// Nodes n0..n{n-1}, each with 1 POhm to ground (a DC path; 1e-15 S changes the solution by
/// ~1e-12), and the growth device on them.
fn circuit(n: usize, tstop: f64) -> Circuit {
    let mut b = B::new();
    for i in 0..n {
        b.r(&format!("r{i}"), &format!("n{i}"), "0", 1e15);
    }
    // an independent source elsewhere, so the OP is solved (not taken by inspection)
    b.v("v1", "s", "0", TWave::Dc(1.0));
    b.r("rs", "s", "0", 1e3);
    b.tran(0.0, tstop, None, false);
    let mut c = b.build();
    let mut d = c.instances[0].clone();
    d.name = "x1".into();
    d.kind = InstKind::Jfet;
    d.params.clear();
    d.terminals = (0..n).map(|i| c.instances[i].terminals[0]).collect();
    c.instances.push(d);
    c
}

fn run(c: &Circuit) -> Result<(Waveforms, RunStats), SimError> {
    let p = plan_with(c, &PlanOptions::default(), REG_GROWTH).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p)?;
    let mut w = Waveforms::default();
    let st = sim.run_tran(ExecTier::Check, &mut w)?;
    Ok((w, st))
}

fn max_err(w: &Waveforms, n: usize) -> f64 {
    let mut err = 0.0f64;
    for i in 0..n {
        let c = col(w, &format!("V(n{i})"));
        for v in &w.data[c] {
            err = fs_spec::fmax(err, (v - xt(i)).abs());
        }
    }
    err
}

#[test]
fn g17_refines_a_grown_factorization() {
    let (w, st) = run(&circuit(6, 1e-6)).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("{g:?}; points {} iterations {}", st.points, st.iterations);
    let err = max_err(&w, 6);
    println!("max |x - xt| {err:e}");
    // without refinement the error is ~4e-4 (numpy model of the same elimination)
    assert!(err < 1e-9, "error {err:e}");
    // every firing kept its refined iterate; at most G17_MAX_REFINE solves per firing
    assert!(g.g17 >= 1 && g.g17_kept == g.g17 && g.g17_unresolved == 0);
    // the growth shows from the first factorization on: after the first firing every
    // candidate is checked (watch mode)
    assert!(g.g17_watch >= 1 && g.g17_cands - g.g17_checks < fs_spec::guards::G17_EVERY);
    assert!(g.g17_first.is_none());
    assert!(g.g17_refines >= g.g17);
    assert!(g.g17_refines <= u64::from(fs_spec::guards::G17_MAX_REFINE) * g.g17);
}

#[test]
fn g17_continues_newton_from_a_refined_iterate_within_its_budget() {
    // this deck needs one continuation at every point (~1030 points): the first
    // G17_CONT_MIN (1000) points converge to the exact solution, the rest keep the unrefined
    // iterate, counted (g17_saturated, g17_unresolved) and warned (g17_first)
    let (w, st) = run(&circuit(8, 1e-6)).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("{g:?}; points {} iterations {}", st.points, st.iterations);
    let budget = fs_spec::guards::G17_CONT_MIN;
    assert!(
        st.points > budget,
        "the test needs more points than the budget"
    );
    assert_eq!(g.g17_continued, budget);
    // G17 reorder: each point's attempt starts on the order of an earlier
    // attempt, so a fresh order is tried first; it cannot help here (the growth is the
    // threshold order's own), and the per-analysis budget bounds the wasted reorders
    let ro = fs_spec::fmax(
        fs_spec::guards::G17_REORDER_MIN as f64,
        fs_spec::guards::G17_REORDER_FRACTION * (st.points + st.rows) as f64,
    ) as u64;
    assert_eq!(g.g17_reorders, ro);
    assert!(g.g17_saturated >= 1 && g.g17_unresolved == g.g17_saturated);
    // every firing is counted, the ones ending in a reorder too (s3adevA12: they were
    // not, so a G17 firing changed sx_vh0's trajectory with g17 = 0)
    assert_eq!(
        g.g17,
        g.g17_kept + g.g17_continued + g.g17_unresolved + g.g17_reorders
    );
    assert!(g.g17_refines >= g.g17);
    let h = g.g17_first.expect("first unresolved firing");
    // the points accepted before the budget ran out (OP + one continuation per point) are exact
    // (unrefined: error ~3e2, numpy model); `h.t` is the time of the first unresolved attempt
    assert!(h.t > 0.0);
    let mut err = 0.0f64;
    for i in 0..8 {
        let c = col(&w, &format!("V(n{i})"));
        for (k, v) in w.data[c].iter().enumerate() {
            if k < budget as usize {
                err = fs_spec::fmax(err, (v - xt(i)).abs());
            }
        }
    }
    println!("max |x - xt| over the first {budget} points: {err:e}");
    assert!(err < 1e-9, "error {err:e}");
}

#[test]
fn g17_unresolved_keeps_the_iterate_and_reports() {
    let (w, st) = run(&circuit(16, 1e-6)).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("{g:?}; points {} iterations {}", st.points, st.iterations);
    let err = max_err(&w, 16);
    println!("max |x - xt| {err:e}");
    // refinement cannot converge: the unrefined iterate is kept, the run is not degraded
    assert!(g.g17 >= 1 && g.g17_kept == 0 && g.g17_continued == 0);
    assert!(g.g17_unresolved == g.g17);
    let h = g.g17_first.expect("first unresolved firing");
    assert!(h.omega > fs_spec::guards::G17_OMEGA && h.worst >= h.omega);
    assert!(err.is_finite());
}

#[test]
fn g17_acc_counts_accepted_points_with_an_unresolved_solve() {
    // (stats only): `g17_unresolved` counts iterates of every attempt; `g17_acc_points`
    // only the accepted transient points whose accepted iterate is an unresolved firing
    let (_, st) = run(&circuit(16, 1e-6)).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!(
        "points {} unresolved {} acc {} worst {:e}",
        st.points, g.g17_unresolved, g.g17_acc_points, g.g17_acc_worst
    );
    let h = g.g17_first.expect("first unresolved firing");
    assert!(g.g17_acc_points >= 1 && g.g17_acc_points <= g.g17_unresolved);
    assert!(g.g17_acc_points <= st.points);
    assert!(g.g17_acc_worst > fs_spec::guards::G17_OMEGA && g.g17_acc_worst <= h.worst);
    assert!(g.g17_last.is_none(), "cleared by the last accepted point");
    // every firing resolved by refinement: no accepted point carries one
    let (_, st) = run(&circuit(6, 1e-6)).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    assert!(g.g17 >= 1 && g.g17_unresolved == 0);
    assert_eq!((g.g17_acc_points, g.g17_acc_worst), (0, 0.0));
}

#[test]
fn g17_silent_on_a_sound_circuit() {
    for (name, c) in circuits::all_tran() {
        let p =
            plan_with(&c, &PlanOptions::default(), REG).unwrap_or_else(|d| panic!("{name}: {d:?}"));
        let mut sim = Sim::new(&p).unwrap();
        sim.set_g17_cw_stats(true);
        let mut w = Waveforms::default();
        let st = sim
            .run_tran(ExecTier::Check, &mut w)
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let g = &st.guards;
        assert_eq!((g.g17, g.g17_refines, g.g17_watch), (0, 0, 0), "{name}");
        // Nothing hidden from the normwise measure on well-scaled circuits
        assert_eq!((g.g17_cw_hidden, g.g17_cw_sig), (0, 0), "{name}");
        // the schedule: every G17_EVERY-th candidate at least, never more than all of them
        assert!(
            g.g17_checks >= g.g17_cands.div_ceil(fs_spec::guards::G17_EVERY)
                && g.g17_checks <= g.g17_cands,
            "{name}: {} checks of {} candidates",
            g.g17_checks,
            g.g17_cands
        );
    }
}

#[test]
fn g17_repivot_option_replaces_the_grown_order() {
    // `.options fs_g17repivot=1e-2`: the unresolved n = 16 case reorders once at pivrel 1e-2
    // (the -999 entries become the pivots: no growth) and runs exact; default off (above)
    let mut c = circuit(16, 1e-6);
    c.options.other.push(fs_ir::Param {
        key: "fs_g17repivot".into(),
        value: fs_ir::Value::Num(1e-2),
    });
    let (w, st) = run(&c).unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    println!("{g:?}; points {} iterations {}", st.points, st.iterations);
    let err = max_err(&w, 16);
    println!("max |x - xt| {err:e}");
    assert_eq!(g.g17_repivots, 1);
    assert!(g.g17_unresolved == 0 && g.g17_first.is_none());
    // the firing that re-pivoted is counted
    assert_eq!(
        g.g17,
        g.g17_kept + g.g17_continued + g.g17_unresolved + g.g17_reorders + g.g17_repivots
    );
    assert!(err < 1e-9, "error {err:e}");
}

/// A STEP-class stamp whose values change at `TSW` so that
/// the pivot order chosen before it turns bad. Before: unit diagonal, `1e-4` below it and in the
/// corner (0, n-1) (diagonal pivots, no growth). After: `d I + P` (`P` the cyclic shift, cond ~1):
/// the old diagonal order grows by ~`1/d^(n-1)` (`d` passes fs-lu's absolute pivot test, so the
/// refactorization keeps the order). The deck is linear: S1 accepts each step's first solve, and
/// G17 checks only its schedule (`G17_WARM` after a reorder, every `G17_EVERY`-th candidate, all
/// once watch is on). Measured (n = 4): max error 4e-5 at d = 1e-4, 5e-2 at 1e-5,
/// 1.29 at 1e-6 on the ~6 points between `TSW` and the first scheduled check; from that check
/// on every candidate is refined to exact. Fixed by the G17 pivot-move indicator
/// the diagonal pivots move from 1 to ~d (> `G17_PIVMOVE`), so the first point
/// after `TSW` is checked and refined; the exact solution on every point.
const TSW: f64 = 0.3e-6;
struct Shift(f64);
struct ShiftGroup {
    d: f64,
    mat: Vec<(u32, usize, usize)>,
    rhs: Vec<(u32, usize)>,
    n: usize,
}
fn ms(n: usize, i: usize, j: usize, after: bool, d: f64) -> f64 {
    if i == j {
        if after { d } else { 1.0 }
    } else if i == j + 1 || (i == 0 && j == n - 1) {
        if after { 1.0 } else { 1e-4 }
    } else {
        0.0
    }
}
impl DeviceKind for Shift {
    fn key(&self) -> &'static str {
        "test:shift"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (mut mat, mut rhs) = (Vec::new(), Vec::new());
        let mut n = 0;
        for &k in insts {
            let t = cx.circuit().instances[k as usize].terminals.clone();
            n = t.len();
            for i in 0..n {
                for j in 0..n {
                    if ms(n, i, j, false, 1.0) != 0.0 {
                        mat.push((cx.matrix(k, t[i], t[j], Class::Step), i, j));
                    }
                }
                rhs.push((cx.rhs(k, t[i], Class::Step), i));
            }
        }
        Ok(Some(Box::new(ShiftGroup {
            d: self.0,
            mat,
            rhs,
            n,
        })))
    }
}
impl Group for ShiftGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        let after = cx.t > TSW || self.d < 0.0;
        let (n, d) = (self.n, self.d.abs());
        for &(c, i, j) in &self.mat {
            out[c as usize] = ms(n, i, j, after, d);
        }
        for &(c, i) in &self.rhs {
            out[c as usize] = (0..n).map(|j| ms(n, i, j, after, d) * xt(j)).sum();
        }
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        _out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        Ok(IterStatus::default())
    }
}

fn run_shift(n: usize, d: f64) -> Result<(Waveforms, RunStats), SimError> {
    let sh: &'static Shift = Box::leak(Box::new(Shift(d)));
    let reg: &'static [&'static dyn DeviceKind] = Box::leak(
        vec![&fs_dev::resistor::Resistor as &dyn DeviceKind, &TVsrc, sh].into_boxed_slice(),
    );
    let c = circuit(n, 1e-6);
    let p = plan_with(&c, &PlanOptions::default(), reg).unwrap_or_else(|e| panic!("{e:?}"));
    let mut sim = Sim::new(&p)?;
    let mut w = Waveforms::default();
    let st = sim.run_tran(ExecTier::Check, &mut w)?;
    Ok((w, st))
}

#[test]
fn g17_shift_after_a_step_value_change_is_exact() {
    let n = 4;
    for d in [1e-4, 1e-5, 1e-6, -1e-6] {
        let (w, st) = run_shift(n, d).unwrap_or_else(|e| panic!("{e}"));
        let g = &st.guards;
        let err = max_err(&w, n);
        println!(
            "d {d:e}: points {} g17 {} kept {} unresolved {} grown {} max |x - xt| {err:e}",
            st.points, g.g17, g.g17_kept, g.g17_unresolved, g.g17_grown
        );
        assert!(err < 1e-12, "d {d:e}: error {err:e}");
        // the stale order is caught by the pivot-move indicator; a fresh order (d < 0) never
        // fires it
        assert_eq!(g.g17_grown > 0, d > 0.0, "d {d:e}: grown {}", g.g17_grown);
    }
}

/// Row scaling hides a stale pivot from a normwise backward error. Two
/// nodes a, b with a STEP-class stamp. Before `TSW`: `[[0, -2e-6], [-1e-6, 1e-6]]` (a's diagonal
/// fails the static check; Markowitz ties and the largest |v| pivots column b on row a: a weak
/// coupling, like a 1 Meg resistor from a clamp node to a soft-start node whose column is dense).
/// After: `[[S, -2e-6], [-1e-6, 2]]` (a: a `C/h`-like row, S = 1e10; b: a clamp turned on). The
/// stale pivot -2e-6 solves `x_b = (rhs_a - S x_a) / -2e-6`, an error of ~`ulp(S x_a) / 2e-6`
/// ~ 1 V, at a normwise backward error ~`1e-10` (below `G17_OMEGA`: row a dominates the norm);
/// the componentwise backward error of row b is ~1. Seven corpus decks of the VARISTOR soft-start
/// family solved the clamp node as `k * ulp / 1e-6` and crawled into G6.
struct Scaled;
struct ScaledGroup {
    mat: Vec<(u32, usize, usize)>,
    rhs: Vec<(u32, usize)>,
}
fn mscaled(i: usize, j: usize, after: bool) -> f64 {
    match (i, j, after) {
        (0, 0, false) => 0.0,
        (0, 0, true) => 1e10,
        (0, 1, _) => -2e-6,
        (1, 0, _) => -1e-6,
        (1, 1, false) => 1e-6,
        (1, 1, true) => 2.0,
        _ => unreachable!(),
    }
}
impl DeviceKind for Scaled {
    fn key(&self) -> &'static str {
        "test:scaled"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (mut mat, mut rhs) = (Vec::new(), Vec::new());
        for &k in insts {
            let t = cx.circuit().instances[k as usize].terminals.clone();
            for i in 0..2 {
                for j in 0..2 {
                    mat.push((cx.matrix(k, t[i], t[j], Class::Step), i, j));
                }
                rhs.push((cx.rhs(k, t[i], Class::Step), i));
            }
        }
        Ok(Some(Box::new(ScaledGroup { mat, rhs })))
    }
}
impl Group for ScaledGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        let after = cx.t > TSW;
        for &(c, i, j) in &self.mat {
            out[c as usize] = mscaled(i, j, after);
        }
        for &(c, i) in &self.rhs {
            out[c as usize] = (0..2).map(|j| mscaled(i, j, after) * xt(j)).sum();
        }
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        _x: &[f64],
        _st: &mut States,
        _out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        Ok(IterStatus::default())
    }
}

static SCALED: Scaled = Scaled;
static REG_SCALED: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &SCALED];

/// The probe circuit in check mode; `cw`: the counters on (`FASTSPICE_G17_CW`).
fn run_scaled(cw: bool) -> (Waveforms, RunStats) {
    let c = circuit(2, 1e-6);
    let p = plan_with(&c, &PlanOptions::default(), REG_SCALED).unwrap_or_else(|e| panic!("{e:?}"));
    let mut sim = Sim::new(&p).unwrap_or_else(|e| panic!("{e}"));
    sim.set_g17_cw_stats(cw);
    let mut w = Waveforms::default();
    let st = sim
        .run_tran(ExecTier::Check, &mut w)
        .unwrap_or_else(|e| panic!("{e}"));
    (w, st)
}

#[test]
fn g17_componentwise_catches_a_row_scaled_stale_pivot() {
    let (w, st) = run_scaled(false);
    let g = &st.guards;
    let err = max_err(&w, 2);
    println!(
        "points {} g17 {} kept {} unresolved {} reorders {} grown {} max |x - xt| {err:e}",
        st.points, g.g17, g.g17_kept, g.g17_unresolved, g.g17_reorders, g.g17_grown
    );
    // normwise (the earlier engine): G17 silent, max error 0.19 V after TSW;
    // componentwise: every candidate refined (kept), max error 1.6e-9
    assert!(err < 1e-7, "error {err:e}");
    assert!(g.g17 > 0 && g.g17_unresolved == 0);
}

/// G17 stall rule: the growth matrix of `Growth` (n = 8) with diagonal
/// entries `1 + J (1 + sin(1e6 x_i)) / 2` (only upward, so the threshold pivot order is kept):
/// the fixed point is `xt` for every x, but every iteration's matrix differs by up to `J`, so
/// the grown solve's error changes from iteration to iteration by more than the node tolerance
/// and the node test fails although no device limits: no iterate is a candidate, so no solve
/// is checked. Without the rule (`G17_STALL_ITER = u32::MAX`)
/// 1163 points, 39764 iterations, error 1.3e2 V; with it: 1031 points, 8672
/// iterations, error 8.9e-14 (the stall checks refine the crawling iterates to exact).
struct Stall;
struct StallGroup {
    mat: Vec<(u32, usize, usize)>,
    rhs: Vec<(u32, usize)>,
    t: Vec<u32>,
}
const J: f64 = 1e-2;
fn stall_a(n: usize, i: usize, j: usize, x: &[f64], t: &[u32]) -> f64 {
    let v = m(n, i, j);
    if i == j && j != n - 1 {
        v * (1.0 + J * (0.5 + 0.5 * fs_libm::sin(1e6 * x[t[i] as usize])))
    } else {
        v
    }
}
impl DeviceKind for Stall {
    fn key(&self) -> &'static str {
        "test:stall"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (mut mat, mut rhs, mut tt) = (Vec::new(), Vec::new(), Vec::new());
        for &k in insts {
            let t = cx.circuit().instances[k as usize].terminals.clone();
            let n = t.len();
            for i in 0..n {
                for j in 0..n {
                    if m(n, i, j) != 0.0 {
                        mat.push((cx.matrix(k, t[i], t[j], Class::Iter), i, j));
                    }
                }
                rhs.push((cx.rhs(k, t[i], Class::Iter), i));
            }
            tt = t;
        }
        Ok(Some(Box::new(StallGroup { mat, rhs, t: tt })))
    }
}
impl Group for StallGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        _cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let n = self.t.len();
        for &(c, i, j) in &self.mat {
            out[c as usize] = stall_a(n, i, j, x, &self.t);
        }
        for &(c, i) in &self.rhs {
            out[c as usize] = (0..n)
                .filter(|&j| m(n, i, j) != 0.0)
                .map(|j| stall_a(n, i, j, x, &self.t) * xt(j))
                .sum();
        }
        Ok(IterStatus::default())
    }
}

static STALL: Stall = Stall;
static REG_STALL: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &STALL];

#[test]
fn g17_stall_rule_checks_a_crawl_that_never_yields_a_candidate() {
    let n = 8;
    let mut b = B::new();
    for i in 0..n {
        b.r(&format!("r{i}"), &format!("n{i}"), "0", 1e15);
    }
    b.v("v1", "s", "0", TWave::Dc(1e6));
    b.r("rs", "s", "0", 1e3);
    b.tran(0.0, 1e-6, None, false);
    let mut c = b.build();
    let mut d = c.instances[0].clone();
    d.name = "x1".into();
    d.kind = InstKind::Jfet;
    d.params.clear();
    d.terminals = (0..n).map(|i| c.instances[i].terminals[0]).collect();
    c.instances.push(d);
    let p = plan_with(&c, &PlanOptions::default(), REG_STALL).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap_or_else(|e| panic!("{e}"));
    let mut w = Waveforms::default();
    let st = sim
        .run_tran(ExecTier::Check, &mut w)
        .unwrap_or_else(|e| panic!("{e}"));
    let g = &st.guards;
    let err = max_err(&w, n);
    println!(
        "{g:?}; points {} iterations {} err {err:e}",
        st.points, st.iterations
    );
    // stall candidates were checked, and the refined iterates end the crawls exactly
    assert!(g.g17_stall >= 1 && g.g17_kept >= 1);
    assert!(err < 1e-9, "err {err:e}");
    // the step grid stays as without growth (1031 points), Newton within ~9 iterations a point
    assert!(st.points < 1100, "points {}", st.points);
    assert!(
        st.iterations < 10 * st.points,
        "iterations {}",
        st.iterations
    );
}

/// probe: the growth matrix of `Growth`, scaled by `S` (its rows lie decades
/// below the rows of a 1 MV source, so the normwise backward error of its solves stays below
/// `G17_OMEGA`), with diagonal entries `1 + J (1 + sin(1e6 x_i)) / 2` (only upward, so the
/// threshold pivot order is kept): the fixed point is `xt` for every x, but every iteration's
/// matrix differs by up to `J`, so the grown solve's row-local error changes from iteration
/// to iteration.
/// `CwStall(J, t_off, t_on)`: from `t_off` until `t_on` the growth entries (-999 below the
/// diagonal) are 0.
struct CwStall(f64, f64, f64);
struct CwStallGroup {
    mat: Vec<(u32, usize, usize)>,
    rhs: Vec<(u32, usize)>,
    t: Vec<u32>,
    j: f64,
    off: f64,
    on: f64,
}
const CW_S: f64 = 1e-6;
fn cw_stall_a(n: usize, i: usize, j: usize, x: &[f64], t: &[u32], jj: f64, grown: bool) -> f64 {
    let v = if grown || j >= i {
        CW_S * m(n, i, j)
    } else {
        0.0
    };
    if i == j && j != n - 1 {
        v * (1.0 + jj * (0.5 + 0.5 * fs_libm::sin(1e6 * x[t[i] as usize])))
    } else {
        v
    }
}
impl DeviceKind for CwStall {
    fn key(&self) -> &'static str {
        "test:cwstall"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Jfet
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (mut mat, mut rhs, mut tt) = (Vec::new(), Vec::new(), Vec::new());
        for &k in insts {
            let t = cx.circuit().instances[k as usize].terminals.clone();
            let n = t.len();
            for i in 0..n {
                for j in 0..n {
                    if m(n, i, j) != 0.0 {
                        mat.push((cx.matrix(k, t[i], t[j], Class::Iter), i, j));
                    }
                }
                rhs.push((cx.rhs(k, t[i], Class::Iter), i));
            }
            tt = t;
        }
        Ok(Some(Box::new(CwStallGroup {
            mat,
            rhs,
            t: tt,
            j: self.0,
            off: self.1,
            on: self.2,
        })))
    }
}
impl Group for CwStallGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let n = self.t.len();
        let grown = cx.step.t < self.off || cx.step.t >= self.on;
        for &(c, i, j) in &self.mat {
            out[c as usize] = cw_stall_a(n, i, j, x, &self.t, self.j, grown);
        }
        for &(c, i) in &self.rhs {
            out[c as usize] = (0..n)
                .filter(|&j| m(n, i, j) != 0.0)
                .map(|j| cw_stall_a(n, i, j, x, &self.t, self.j, grown) * xt(j))
                .sum();
        }
        Ok(IterStatus::default())
    }
}

static CW_STALL_6: CwStall = CwStall(1e-6, f64::INFINITY, f64::INFINITY);
static CW_STALL_3: CwStall = CwStall(1e-3, f64::INFINITY, f64::INFINITY);
static CW_STALL_OFF: CwStall = CwStall(1e-6, 0.5e-6, f64::INFINITY);
static CW_STALL_GAP: CwStall = CwStall(1e-6, 0.3e-6, 0.6e-6);
static REG_STALL_OFF: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &CW_STALL_OFF];
static REG_STALL_GAP: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &CW_STALL_GAP];
static REG_STALL_6: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &CW_STALL_6];
static REG_STALL_3: &[&dyn DeviceKind] = &[&fs_dev::resistor::Resistor, &TVsrc, &CW_STALL_3];

/// The probe circuit on `n` nodes (1 MV source elsewhere), run in check mode with the
/// counters on (`FASTSPICE_G17_CW`, set by `xtask gates`).
fn run_stall(n: usize, reg: &'static [&'static dyn DeviceKind]) -> (Waveforms, RunStats) {
    run_stall_cw(n, reg, true)
}

fn run_stall_cw(
    n: usize,
    reg: &'static [&'static dyn DeviceKind],
    cw: bool,
) -> (Waveforms, RunStats) {
    let mut b = B::new();
    for i in 0..n {
        b.r(&format!("r{i}"), &format!("n{i}"), "0", 1e15 / CW_S);
    }
    b.v("v1", "s", "0", TWave::Dc(1e6));
    b.r("rs", "s", "0", 1e3);
    b.tran(0.0, 1e-6, None, false);
    let mut c = b.build();
    let mut d = c.instances[0].clone();
    d.name = "x1".into();
    d.kind = InstKind::Jfet;
    d.params.clear();
    d.terminals = (0..n).map(|i| c.instances[i].terminals[0]).collect();
    c.instances.push(d);
    let p = plan_with(&c, &PlanOptions::default(), reg).unwrap_or_else(|d| panic!("{d:?}"));
    let mut sim = Sim::new(&p).unwrap_or_else(|e| panic!("{e}"));
    if cw {
        sim.set_g17_cw_stats(true); // off: the default
    }
    let mut w = Waveforms::default();
    let st = sim
        .run_tran(ExecTier::Check, &mut w)
        .unwrap_or_else(|e| panic!("{e}"));
    (w, st)
}

/// The probe matrix: (n, J, registry).
const STALL_CASES: [(usize, f64, &[&dyn DeviceKind]); 4] = [
    (7, 1e-6, REG_STALL_6),
    (7, 1e-3, REG_STALL_3),
    (8, 1e-6, REG_STALL_6),
    (8, 1e-3, REG_STALL_3),
];

/// counters (report-only, `FASTSPICE_G17_CW`): `g17_cw_hidden` counts the checked
/// candidates whose normwise backward error passes G17 while the probe's componentwise one fails,
/// `g17_cw_sig` those whose componentwise refinement leaves the node-test tolerance.
/// On the probe the componentwise probe runs (stale order) and fires: hidden and
/// significant. On the stall probe the probe is skipped (`g17_cw_skipped`: fresh order)
/// and the significance refinement runs on a copy.
#[test]
fn g17_cw_counts_hidden_and_significant_candidates() {
    let (_, st) = run_scaled(true);
    let g = &st.guards;
    println!(
        "scaled: g17 {} checks {} cw_skipped {} cw_hidden {} cw_sig {}",
        g.g17, g.g17_checks, g.g17_cw_skipped, g.g17_cw_hidden, g.g17_cw_sig
    );
    assert!(g.g17_cw_hidden > 0 && g.g17_cw_sig > 0, "scaled probe");
    assert!(g.g17_cw_sig <= g.g17_cw_hidden);
    for (n, jj, reg) in STALL_CASES {
        let (w, st) = run_stall(n, reg);
        let g = &st.guards;
        println!(
            "stall n={n} J={jj:e}: err {:e} points {} g17 {} checks {} cw_skipped {} cw_hidden {} cw_sig {}",
            max_err(&w, n),
            st.points,
            g.g17,
            g.g17_checks,
            g.g17_cw_skipped,
            g.g17_cw_hidden,
            g.g17_cw_sig
        );
        assert!(g.g17_cw_hidden > 0, "n {n} J {jj:e}: no hidden candidate");
        assert!(g.g17_cw_sig > 0, "n {n} J {jj:e}: no significant candidate");
        assert!(g.g17_cw_sig <= g.g17_cw_hidden);
    }
    // n = 5, 6: hidden, but the row-local error stays inside the node tolerance
    for n in [5, 6] {
        let (w, st) = run_stall(n, REG_STALL_6);
        let g = &st.guards;
        println!(
            "stall small n={n}: err {:e} checks {} cw_skipped {} cw_hidden {} cw_sig {}",
            max_err(&w, n),
            g.g17_checks,
            g.g17_cw_skipped,
            g.g17_cw_hidden,
            g.g17_cw_sig
        );
        assert!(g.g17_cw_hidden > 0, "n {n}: no hidden candidate");
        assert_eq!(g.g17_cw_sig, 0, "n {n}");
    }
}

/// Without the switch (the default, also for plain `--stats` runs such as Tier-1/Tier-L timing)
/// the counters stay 0 and no significance refinement runs; with it the run is identical
/// (waveforms, points, iterations, solves, every other G17 counter).
#[test]
fn g17_cw_counters_run_only_with_the_switch() {
    let mut runs = vec![("scaled".to_string(), run_scaled(true), run_scaled(false))];
    for (n, jj, reg) in STALL_CASES {
        runs.push((
            format!("stall n {n} J {jj:e}"),
            run_stall_cw(n, reg, true),
            run_stall_cw(n, reg, false),
        ));
    }
    for (name, (w1, s1), (w0, s0)) in runs {
        let (g1, g0) = (&s1.guards, &s0.guards);
        assert!(g1.g17_cw_hidden > 0, "{name}: probe lost");
        assert_eq!((g0.g17_cw_hidden, g0.g17_cw_sig), (0, 0), "{name}");
        assert_eq!(
            (s0.points, s0.iterations, s0.solves),
            (s1.points, s1.iterations, s1.solves),
            "{name}"
        );
        assert_eq!(
            (
                g0.g17,
                g0.g17_checks,
                g0.g17_refines,
                g0.g17_watch,
                g0.g17_kept,
                g0.g17_cw_skipped,
                g0.g17_reorders
            ),
            (
                g1.g17,
                g1.g17_checks,
                g1.g17_refines,
                g1.g17_watch,
                g1.g17_kept,
                g1.g17_cw_skipped,
                g1.g17_reorders
            ),
            "{name}"
        );
        assert!(w0 == w1, "{name}: waveforms differ");
    }
}

/// The error-bound gate takes the
/// componentwise refinement of the stall probe's grown solves (base: max error 0.28-1.86 V at
/// every step; the gate without the sticky mode left n=7, J=1e-6 at 0.284 V after the
/// continuation budget ran out at step 1000, `g17_saturated` 32), and the sticky mode keeps
/// every later attempt exact without spending that budget. n = 5, 6: the row-local error stays
/// inside the node tolerance, nothing provable, the gate never engages.
#[test]
fn g17_error_bound_gate_fixes_the_hidden_row_local_error() {
    let line = |name: &str, e: f64, st: &RunStats| {
        let g = &st.guards;
        println!(
            "gate {name}: err {e:e} points {} iters {} g17 {} kept {} cont {} sat {} ferr {} prov {} engaged {} disengaged {} reorders {}",
            st.points,
            st.iterations,
            g.g17,
            g.g17_kept,
            g.g17_continued,
            g.g17_saturated,
            g.g17_ferr,
            g.g17_cw_prov,
            g.g17_cw_engaged,
            g.g17_cw_disengaged,
            g.g17_reorders
        );
    };
    for (n, jj, reg) in STALL_CASES {
        let (w, st) = run_stall(n, reg);
        let (g, e) = (&st.guards, max_err(&w, n));
        line(&format!("n={n} J={jj:e}"), e, &st);
        assert!(e < 1e-9, "n {n} J {jj:e}: err {e:e}");
        assert!(g.g17_cw_prov > 0 && g.g17_cw_engaged > 0, "n {n} J {jj:e}");
        assert_eq!(g.g17_saturated, 0, "n {n} J {jj:e}");
        assert_eq!(g.g17_unresolved, 0, "n {n} J {jj:e}");
        // the grown order stays: one engagement for the analysis, no step crawls
        assert!(st.iterations < 3 * st.points, "n {n} J {jj:e}: iterations");
    }
    for n in [5, 6] {
        let (w, st) = run_stall(n, REG_STALL_6);
        let g = &st.guards;
        line(&format!("small n={n}"), max_err(&w, n), &st);
        assert_eq!((g.g17_cw_prov, g.g17_cw_engaged), (0, 0), "n {n}");
    }
    // the probe (stale order: the componentwise probe fires on it) is not provable
    let (_, st) = run_scaled(true);
    line("scaled", 0.0, &st);
    assert_eq!((st.guards.g17_cw_prov, st.guards.g17_cw_engaged), (0, 0));
    // growth only up to t = 0.5 us: engaged, then disengaged after `G17_CW_QUIET` iterations
    // without a provable refinement, exact throughout
    let (w, st) = run_stall(7, REG_STALL_OFF);
    let (g, e) = (&st.guards, max_err(&w, 7));
    line("growth off at 0.5 us", e, &st);
    assert!(e < 1e-9, "err {e:e}");
    assert_eq!((g.g17_cw_engaged, g.g17_cw_disengaged), (1, 1));
    assert!(!g.g17_cw_on);
}

/// Growth off from 0.3 us to 0.6 us. The sticky mode disengages in the gap;
/// when the growth returns, the factors use a pivot order from an earlier attempt, so the
/// gate's provable refinement ends in a G17 reorder (Newton repeats the iteration under a fresh
/// order). That firing is counted in `g17_cw_prov` and `g17_cw_reord` (it was not counted
/// before: a private-corpus deck changed with `g17_cw_prov` 0), and the run stays
/// exact. (n = 8 also reorders once, on the kind-scaled move test, not the gate.)
#[test]
fn g17_error_bound_gate_counts_a_firing_that_ends_in_a_reorder() {
    {
        let n = 7;
        let (w, st) = run_stall(n, REG_STALL_GAP);
        let (g, e) = (&st.guards, max_err(&w, n));
        println!(
            "gap n={n}: err {e:e} iters {} g17 {} ferr {} prov {} reord {} engaged {} disengaged {} reorders {}",
            st.iterations,
            g.g17,
            g.g17_ferr,
            g.g17_cw_prov,
            g.g17_cw_reord,
            g.g17_cw_engaged,
            g.g17_cw_disengaged,
            g.g17_reorders
        );
        assert!(e < 1e-9, "n {n}: err {e:e}");
        assert!(g.g17_cw_reord >= 1, "n {n}: the reorder firing is counted");
        assert!(g.g17_cw_reord <= g.g17_reorders.min(g.g17_cw_prov), "n {n}");
        assert!(g.g17_cw_disengaged >= 1, "n {n}: disengaged in the gap");
        assert_eq!((g.g17_saturated, g.g17_unresolved), (0, 0), "n {n}");
    }
}
