//! Behavioral sources: B `V=`/`I=`/`R=`, E/G `VALUE=`/`TABLE=`/`POLY` (lowered to expressions
//! by the front end).
//!
//! One group per expression shape (several shapes only on a hash collision); each shape has one
//! T1 [`Program`]. Controlling unknowns (`x_j`, stamp order) = the canonical variable order of
//! fs-expr (first appearance in the expression), plus `p`, `n` for `R=`.
//!
//! Stamps (value `f`, tangents `d_j`; RHS a left fold, products rounded):
//! - `V=`: CONST incidence `(p,b)+1 (n,b)-1 (b,p)+1 (b,n)-1`; ITER `(b,x_j) = -d_j`,
//!   `rhs(b) = f - d_1*x_1 - d_2*x_2 - ...`.
//! - `I=` (current from p through the source to n): ITER `(p,x_j) = +d_j`, `(n,x_j) = -d_j`,
//!   `ieq = f - d_1*x_1 - ...`, `rhs(p) = -ieq`, `rhs(n) = +ieq`.
//! - `R=`: `r = f`, `g = 1/r`, `i = (x_p - x_n)/r`; `d_j = gv_j - (i*g)*dr_j` with
//!   `gv_p = g`, `gv_n = -g` (absent terms elided); stamped like `I=` with `f = i`. `r = 0`:
//!   `g = RZ_OPEN_G` (1e-12), `i = 0` at `x_p = x_n`, else an evaluation error
//!   (`r_gi`).
//! - Expressions without controlling unknowns (time/temp only) are STEP class (RHS only).
//! - LTspice's `NoJacob` flag (instance parameter `nojacob`, `V=`/`I=` only): every `d_j` is 0,
//!   so the source is its value at the last iterate (`rhs = f`), a fixed-point iteration as in
//!   LTspice (probes tests/decks/front/fe2/expr/nj_*: `x + 10 x^3 = 1` with NoJacob is
//!   LTspice's "Iteration limit reached", converges without it).
//!
//! LTspice run-time rules (probe F6): the V/I output is clamped to ±1e200 (tangents 0 there);
//! a NaN value or tangent is an evaluation error (G1).
//!
//! Exact skipping (T1, FLOAT mode only): a lane whose inputs (controlling values and
//! parameters) are bitwise equal to its previous evaluation reuses its stamps, decisions and
//! error status.
//!
//! Layout: per shape, every lane's data lives in flat lane-major arrays
//! (variable unknowns, last inputs, cells and stamps, decisions, linearization). An evaluation
//! compares the inputs over those arrays, compacts the changed lanes into one list, gathers
//! their variables straight into the VM's input columns (constants: uniform slots are set in
//! the VM once at plan time, varying ones gathered by `fs_expr::Consts`), runs the VM (or T2,
//! feature `jit`) over the list, computes the stamps from the VM's output columns, and writes
//! all cells and decisions with one flat loop each.
//!
//! **Stateful functions** (`ddt`, `sdt`/`idt`, `delay`/`absdelay`; LTspice 17.2.4
//! probes `tests/decks/front/fe2/sdt/`): fs-expr rewrites each call into ordinary ops over per-lane
//! *state parameters* (`fs_expr::canon` module docs); this group sets them before every
//! evaluation step ([`StateX::set_spars`]) from the core-owned states of the previous accepted
//! point, and updates the states in `accept` from the last evaluation, only for the calls
//! LTspice's lazy `if` evaluated (others carry their states forward). Rules:
//! - `ddt(x)`: 0 in the OP; `(x - X)/h` (backward difference with the previous point's `x`,
//!   whatever the method; implicit: Jacobian `dx/h`).
//! - `idt(x, ic, rst)` = `sdt`: `ic` in the OP and while `rst > 0.5`; else trapezoidal
//!   `Y + h/2*(x + X)` (whatever the method; implicit). The first transient step adds nothing
//!   (LTspice integrates from the first time point on: probe `first_gear`).
//! - `delay(x, td)` = `absdelay`: `x` in the OP; the linear interpolation at `t - td` of the
//!   history of `(t, x)` stored at every finally accepted point (`commit`), clamped to its first
//!   and last entries (`td` and the stored `x` are those of the last point where the call was
//!   evaluated; never evaluated: 0). Step bound `td/20` (`max_step`) for `td > 0`. No
//!   breakpoints.
//!
//! None of them takes part in the LTE (LTspice: probes `lteh_*`).

use std::cell::RefCell;

use fs_expr::t1::DecPlan;
use fs_expr::{Canon, Consts, EvalOut, Program, Singular, T0, Vm, prim};
use fs_ir::{ExprNode, ExprPool, InstId, InstKind, Leaf, UnknownId, Value};
use fs_spec::wave::{BreakCursor, times_lazy};

use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init,
    IterCx, IterStatus, JumpedEdge, Phase, PhaseCx, PlanCx, StateId, States, StepCx, Tier,
};
use crate::bsmall::{SsLane, SsOut};
use crate::bstate::{StateX, states_per_lane};
use crate::memory::{Pack, Unpack};
use crate::params;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Out {
    V,
    I,
    R,
}

/// `R=` conductance and current `(g, i)` for resistance `r` and terminal voltage `v`:
/// `(1/r, v/r)` for `r != 0`. A zero resistance (either sign) with no voltage across carries
/// no current but keeps the small conductance `RZ_OPEN_G` (`g = 1e-12`, `i = 0`); with a
/// voltage across, the current is NaN (an evaluation error, G1).
/// (LTspice probes `tests/decks/front/fe2/expr/rz_*`): LTspice's direct Newton passes
/// `R=V(a)*1k` at the all-zero first iterate, also where the resistor is the only DC path of a
/// node (so not a 1e200 conductance, whose elimination cancels to a zero pivot), and fails
/// ("Iteration limit reached") where the resistance stays 0 with a voltage across.
/// (probes `rz_isl*`, `rz_only`): not open (`g = 0`, the first rule),
/// since LTspice also solves nodes and inductor islands whose only DC paths are such resistors
/// (no capacitor, or only charge-form ones, which are open in the OP).
#[inline]
fn r_gi(r: f64, v: f64) -> (f64, f64) {
    if r != 0.0 {
        (1.0 / r, v / r)
    } else if v == 0.0 {
        (fs_spec::defaults::RZ_OPEN_G.value, 0.0)
    } else {
        (0.0, f64::NAN)
    }
}

pub struct Behavioral(pub InstKind);

impl Behavioral {
    fn out(&self) -> Out {
        match self.0 {
            InstKind::BehavioralV => Out::V,
            InstKind::BehavioralI => Out::I,
            _ => Out::R,
        }
    }
    fn param_key(&self) -> &'static str {
        match self.out() {
            Out::V => "v",
            Out::I => "i",
            Out::R => "r",
        }
    }
}

/// The instance's expression as (pool, root). Numeric values become a one-node pool.
fn expr_of(
    ir: &fs_ir::Circuit,
    i: InstId,
    key: &str,
    prefix: &str,
) -> Result<(Option<ExprPool>, u32), Decline> {
    let inst = &ir.instances[i as usize];
    match params::get(&inst.params, key).or_else(|| params::get(&inst.params, "value")) {
        Some(Value::Expr(e)) => Ok((None, *e)),
        Some(Value::Num(v)) => {
            let mut p = ExprPool::default();
            let id = p.push(ExprNode::Const(*v));
            Ok((Some(p), id))
        }
        _ => Err(Decline::new(
            format!("{prefix}:novalue"),
            Some(i),
            format!("{}: no {key}= expression", inst.name),
        )),
    }
}

fn canon_of(ir: &fs_ir::Circuit, i: InstId, key: &str, prefix: &str) -> Result<Canon, Decline> {
    let (own, root) = expr_of(ir, i, key, prefix)?;
    let pool = own.as_ref().unwrap_or(&ir.exprs);
    Canon::with_state(pool, &[root]).map_err(|u| Decline::new(u.key, Some(i), u.message))
}

#[derive(Clone, Copy)]
enum Par {
    Time,
    Temp,
    Zero,
}

impl BGroup {
    /// Some lane has `NoJacob` (fixed at construction; asked once per iteration).
    fn has_nojac(&self) -> bool {
        self.nojac_any
    }
}

struct BGroup {
    /// Lanes with stateful calls in `.ac`/`.noise`/`.tf` (bsmall), and whether the analysis is
    /// `.ac`/`.noise` (frequency part) rather than `.tf`.
    ss: Vec<SsLane>,
    ss_ac: bool,
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    out: Out,
    shapes: Vec<Shape>,
    incidence: Vec<CellId>,
    /// No controlling unknowns: stamps are STEP class.
    step_class: bool,
    /// Some lane has `NoJacob`.
    nojac_any: bool,
    tier: Tier,
    temp: f64,
    /// Corners of the lanes' expressions at known times (`timetable`), ascending, and
    /// the posting cursor of the current analysis phase.
    corners: Vec<f64>,
    corner_cur: BreakCursor,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    /// Stateful functions (module docs): the current phase, the finally accepted points since
    /// the analysis started (the OP's included), tstop (the delay step floor).
    phase: Phase,
    commits: u64,
    tstop: f64,
    /// Trip cut: the shapes with a lane that can cut (`trip_any`),
    /// in shape order; fixed after setup. `btrip_event` and `btrip_mindt` visit only
    /// these (empty: the rule costs nothing per point in this group).
    trip_sh: Vec<u32>,
    /// Trip cut epoch: counts the finally accepted points (`commit`),
    /// never reset, from 1. A lane's committed value is kept lazily (`trip_keep`): the first
    /// load after a commit that overwrites its `f0` saves the old one in `facc` and stamps
    /// `trip_ep` with this epoch, so a commit costs no per-lane copy.
    trip_ep: u64,
    /// The lanes whose small-signal slope the last `ac_load` found forced to 0 at a
    /// base of exactly 0 (`T0::zero_power_slope`); result-neutral NOTICE (`diagnostics`).
    zero_pow: Vec<InstId>,
    /// The lanes whose slopes the last `ac_load` resolved as a limit (NOTICE).
    zero_lim: Vec<InstId>,
}

/// One expression shape: its program, the VM (and T2), and every lane's data.
struct Shape {
    prog: Program,
    consts: Consts,
    vm: Vm,
    /// The program's decisions as kernels over `vm`'s registers.
    dplan: DecPlan,
    #[cfg(feature = "jit")]
    jit: jit::Slot,
    ln: Lanes,
}

/// Every lane's data of one shape as flat lane-major arrays.
struct Lanes {
    /// Lanes.
    n: usize,
    /// Some lane is `NoJacob` (fixed at construction).
    nojac_any: bool,
    /// Canonical variables per lane (= controlling unknowns of V=/I=).
    nv: usize,
    /// Decisions per lane.
    nd: usize,
    insts: Vec<InstId>,
    /// T0 and the consistency test (per lane). In a `RefCell` for [`Lanes::value_at`], which
    /// `Group::currents` (`&self`) calls; every other use goes through `get_mut` (no runtime
    /// borrow).
    canons: Vec<Canon>,
    t0s: Vec<RefCell<T0>>,
    /// Unknown of each canonical variable, `[l*nv + j]`.
    var_unk: Vec<UnknownId>,
    /// Parameters (shared by the shape's lanes: the shape key includes their kinds).
    pars: Vec<Par>,
    /// R=: terminals (p, n) per lane.
    terms: Vec<[UnknownId; 2]>,
    /// Controlling unknowns in stamp order, lane `l` at `ctrl_beg[l]..ctrl_beg[l+1]`.
    ctrl_beg: Vec<u32>,
    ctrl: Vec<UnknownId>,
    /// R=: conductance term per controlling unknown (0 none, 1 +g at p, 2 -g at n).
    gv: Vec<u8>,
    /// R=: the root's tangent w.r.t. variable j is not structurally zero.
    has_dr: Vec<bool>,
    /// Per lane: `NoJacob` (no derivative stamps).
    nojac: Vec<bool>,
    /// Cells and their stamp values, lane `l` at `cell_beg[l]..cell_beg[l+1]`.
    cell_beg: Vec<u32>,
    cells: Vec<CellId>,
    stamp: Vec<f64>,
    /// Decisions `[l*nd + k]`.
    dec: Vec<DecisionId>,
    bits: Vec<bool>,
    cross: Vec<f64>,
    /// Linearization of the last load (FSSPEC-2 consistency): value, tangents `[l*nv + j]`.
    f0: Vec<f64>,
    j0: Vec<f64>,
    /// Exact-skip state: variable inputs of the last load `[l*nv + j]`, R= terminal bits.
    last_x: Vec<f64>,
    last_terms: Vec<[u64; 2]>,
    /// Parameter values (bits) of the last load (every lane: parameters are shared).
    last_par: Vec<u64>,
    /// The output scale of V=/I= lanes, `srcfact` during
    /// OP source stepping (LTspice 17.2.4 scales B/E/F/G/H outputs like the independent
    /// voltage sources), else 1; always 1 for R=. Value and tangents are multiplied
    /// by it before the S1 check and the stamps (a multiplication by 1 is exact). `last_k`:
    /// the last load's (bits); a change re-evaluates every lane, like a parameter change.
    k: f64,
    last_k: u64,
    /// Parameter values held by the VM's parameter columns.
    vm_par: Vec<u64>,
    vm_par_ok: bool,
    /// Every lane has been loaded at least once (`last_*`, `f0`, `j0`, stamps valid).
    valid: bool,
    /// T1: the core's ITER cells and decisions hold every lane's `stamp`, `bits` and `cross`
    /// (set by a full write of an ITER load; cleared by any evaluation that is not written,
    /// e.g. `accept`'s T0 evaluation of a stateful shape).
    synced: bool,
    /// FSSPEC-2 S1 in-load check: the inputs of each lane's current stamps `[l*nv + j]` and
    /// R= terminal bits (the linearization point), whether every lane has stamps
    /// (`lin_valid`), the check's `(reltol, tolerance)` for this load (None: off) and its
    /// failures.
    x0: Vec<f64>,
    x0_terms: Vec<[u64; 2]>,
    lin_valid: bool,
    chk: Option<(f64, f64)>,
    /// The lanes that failed (`Group::convfail_insts`), in lane order.
    chk_bad: Vec<u32>,
    err: Vec<bool>,
    n_err: usize,
    /// Compacted active lanes of the current evaluation.
    active: Vec<u32>,
    /// Column stamping (`stamp_cols`): every lane has `nv` controlling unknowns and the V=
    /// (`nv + 1` cells) or I= (`2 nv + 2` cells) stamp layout, so lane `l`'s controlling
    /// unknowns start at `l*nv` and its cells at `l*(nv + 1)` or `l*(2 nv + 2)`.
    lay_v: bool,
    lay_i: bool,
    /// Scratch of `stamp_cols` per active slot: RHS, error, saturated root op (derivative 0).
    crhs: Vec<f64>,
    cerr: Vec<bool>,
    czero: Vec<bool>,
    /// Scratch: tangents of one lane, stamp derivatives of one lane (R=), T0 inputs.
    tans: Vec<f64>,
    dbuf: Vec<f64>,
    inbuf: Vec<f64>,
    eo: EvalOut,
    /// Scratch of [`Lanes::value_at`] (T0 inputs, outputs): `Group::currents` takes `&self`.
    cur: RefCell<(Vec<f64>, EvalOut)>,
    /// Stateful functions of the shape (None without).
    sx: Option<StateX>,
    /// Each lane's `IC=` (NaN: none), whether any lane has
    /// one, and whether the current phase is an operating point (`.op`/`.dc`/`.ac` OP, the
    /// transient's OP), where an `IC=` replaces the expression's value while the tangents
    /// stay the expression's (LTspice 17.2.4, probes tests/decks/decl1/b_ic_*). `ic_on`
    /// implies `ic_any`.
    ic: Vec<f64>,
    ic_any: bool,
    ic_on: bool,
    /// Trip cut: per lane `[tripdv, tripdt]` (`tripdt` = +inf: the
    /// lane never cuts: R=, or a source form the rule does not cover), some lane can cut, and
    /// each lane's value `f0` at the last committed point (NaN: none yet, e.g. a never-loaded
    /// lane at a skipped OP).
    trip: Vec<[f64; 2]>,
    trip_any: bool,
    /// Smallest `tripdt` of the shape (+inf: no lane cuts): a step `h <= trip_mindt` cannot cut
    /// any lane, so [`Group::btrip_event`] skips the shape without touching its lanes.
    trip_mindt: f64,
    /// Lazy snapshot: `facc[l]` is lane `l`'s value at the last
    /// committed point iff `trip_ep[l]` equals the group's epoch; otherwise the lane has not
    /// been evaluated since that commit and its `f0` is that value (`Lanes::committed`).
    facc: Vec<f64>,
    trip_ep: Vec<u64>,
    /// Kept only for a steep shape (`Canon::steep`) once `Group::edge_arm` was called.
    edge: Option<EdgeAt>,
}

/// The inputs and parameters of a shape's lanes at the last committed point (empty: none
/// yet), the values, and how fast these moved in the step to it (1/s).
#[derive(Default)]
struct EdgeAt {
    x: Vec<f64>,
    p: Vec<u64>,
    f: Vec<f64>,
    rate: Vec<f64>,
}

/// An edge is a move of a source of which 80 % lie within this part of the step. 0.25
/// leaves the bends of an edge as wide as the step to the grid, which shifts the instants of a
/// closed loop by up to an eighth of a step; 0.8 is a straight line.
const EDGE_WIDTH: f64 = 0.5;
/// A move below this part of the value is no edge.
const EDGE_MOVE: f64 = 1e-2;
/// Nor is one that goes on at between 1/3 and this many times the rate of the step before (a
/// smooth signal; no evaluation needed).
const EDGE_RATE: f64 = 1.3;
/// An edge starts and ends where the source is this part of its move from its levels.
const EDGE_FLAT: f64 = 1e-3;
/// .. but at most this many times the width of its steep part (10..90 %) before and after that:
/// `tanh` needs 1.07, the long tails of `atan` are left to the ordinary steps.
const EDGE_TAIL: f64 = 1.2;

/// Trip cut lazy snapshot: before the loads of `lanes` overwrite their
/// `f0`, keep each lane's committed value once per epoch `ep`: its current `f0` (the value at
/// the last commit: no load has written it since), or NaN before the shape's first load
/// (`fresh`; no committed value yet, as the eager snapshot of a never-loaded shape). Called
/// only for shapes with a lane that can cut (`trip_any`).
#[inline]
fn trip_keep(
    lanes: impl Iterator<Item = usize>,
    f0: &[f64],
    facc: &mut [f64],
    tep: &mut [u64],
    ep: u64,
    fresh: bool,
) {
    for l in lanes {
        if tep[l] != ep {
            facc[l] = if fresh { f64::NAN } else { f0[l] };
            tep[l] = ep;
        }
    }
}

fn par_value(p: Par, t: f64, temp: f64) -> f64 {
    match p {
        Par::Time => t,
        Par::Temp => temp,
        Par::Zero => 0.0,
    }
}

impl Lanes {
    /// Keeps the committed point of a steep shape (`Lanes::edge`), reached with step `h`.
    fn edge_commit(&mut self, h: f64) {
        if let (Some(e), true) = (&mut self.edge, self.valid) {
            if e.f.is_empty() {
                (e.x, e.p) = (self.last_x.clone(), self.last_par.clone());
                (e.f, e.rate) = (self.f0.clone(), vec![0.0; self.n]);
                return;
            }
            // (a few numbers each: loops, no calls)
            for (r, (a, &b)) in e.rate.iter_mut().zip(e.f.iter_mut().zip(&self.f0)) {
                *r = (b - *a) / h;
                *a = b;
            }
            for (a, &b) in e.x.iter_mut().zip(&self.last_x) {
                *a = b;
            }
            for (a, &b) in e.p.iter_mut().zip(&self.last_par) {
                *a = b;
            }
        }
    }

    /// The edges between the committed point and the last load, a step `h` later, each
    /// lane's inputs on the straight line between the two (T0, the same bits in every tier).
    fn edges(&self, kind: Out, h: f64, sink: &mut dyn FnMut(JumpedEdge)) {
        let Some(e) = self.edge.as_ref().filter(|e| !e.f.is_empty()) else {
            return;
        };
        let small = match kind {
            Out::V => 1e-4,
            Out::I => 1e-9,
            Out::R => 1e-6,
        };
        let nv = self.nv;
        for l in 0..self.n {
            let (a, d) = (e.f[l], self.f0[l] - e.f[l]);
            let least = EDGE_MOVE * fs_spec::fmax(a.abs(), self.f0[l].abs());
            // (false for a NaN)
            if !(d.abs() > small && d.abs() > least) {
                continue;
            }
            let faster = d / (e.rate[l] * h);
            if faster > 1.0 / 3.0 && faster < EDGE_RATE {
                continue;
            }
            // the rest of a move the step before has all but ended
            if faster.abs() < EDGE_MOVE {
                continue;
            }
            let part = |s: f64| {
                let mut cur = self.cur.borrow_mut();
                let (inbuf, eo) = &mut *cur;
                inbuf.clear();
                let on = |a: f64, b: f64| a + s * (b - a);
                let xs = e.x[l * nv..].iter().zip(&self.last_x[l * nv..]).take(nv);
                inbuf.extend(xs.map(|(&a, &b)| on(a, b)));
                let ps = e.p.iter().zip(&self.last_par);
                inbuf.extend(ps.map(|(&a, &b)| on(f64::from_bits(a), f64::from_bits(b))));
                let (vars, pars) = inbuf.split_at(nv);
                let mut t0 = self.t0s[l].borrow_mut();
                t0.eval(&self.canons[l], vars, pars, eo);
                (eo.values[0] * self.k - a) / d
            };
            // the places of 10 % and 90 % between two bounds each, only as close as the answer
            // needs: a smooth move is decided by two to a few evaluations
            let (mut lo, mut hi) = ((0.0, 1.0), (0.0, 1.0));
            let mut s = 0.5 * (1.0 - EDGE_WIDTH);
            let mut width = None;
            for i in 0..60 {
                let v = part(s);
                for (level, at) in [(0.1, &mut lo), (0.9, &mut hi)] {
                    if v < level {
                        at.0 = fs_spec::fmax(at.0, s);
                    } else {
                        at.1 = fs_spec::fmin(at.1, s);
                    }
                }
                let (least, most) = (hi.0 - lo.1, hi.1 - lo.0);
                // too wide, or no width at all: a jump, which its comparison locates
                if least >= EDGE_WIDTH || most <= 1e-8 {
                    break;
                }
                let (a, b): (f64, f64) = if lo.1 - lo.0 > hi.1 - hi.0 { lo } else { hi };
                if most <= EDGE_WIDTH && b - a <= 0.02 * least {
                    width = Some(most);
                    break;
                }
                s = if i == 0 { 1.0 - s } else { 0.5 * (a + b) };
            }
            let Some(width) = width else { continue };
            // where the move starts and ends, at most a tail away from the steep part
            let place = |level: f64, mut a: f64, mut b: f64| {
                for _ in 0..8 {
                    let m = 0.5 * (a + b);
                    if part(m) < level {
                        a = m;
                    } else {
                        b = m;
                    }
                }
                0.5 * (a + b)
            };
            let tail = EDGE_TAIL * width;
            let from = place(EDGE_FLAT, fs_spec::fmax(lo.0 - tail, 0.0), lo.1);
            let to = place(1.0 - EDGE_FLAT, hi.0, fs_spec::fmin(hi.1 + tail, 1.0));
            sink(JumpedEdge {
                inst: self.insts[l],
                from,
                to,
            });
        }
    }

    /// Lane `l`'s output value (before the output scale `k`) from its expression value
    /// `f_raw`: the lane's `IC=` in an operating-point phase, else `f_raw`.
    #[inline]
    fn out_raw(&self, l: usize, f_raw: f64) -> f64 {
        if self.ic_on && !self.ic[l].is_nan() {
            self.ic[l]
        } else {
            f_raw
        }
    }

    /// Lane `l`: stamps, error, linearization from value `f`, its flag and the tangents in
    /// `self.tans` (stamp rules; RHS a left fold in controlling-unknown order,
    /// products rounded).
    #[inline]
    fn stamp_lane(&mut self, kind: Out, l: usize, x: &[f64], f_raw: f64, flag: bool) {
        let f_raw = self.out_raw(l, f_raw);
        let k = self.k;
        let f = f_raw * k;
        if let Some((rt, tol)) = self.chk {
            if self.lin_valid && !self.lin_check(kind, l, x, f, flag, rt, tol) {
                self.chk_bad.push(l as u32);
            }
        }
        let nv = self.nv;
        self.x0[l * nv..(l + 1) * nv].copy_from_slice(&self.last_x[l * nv..(l + 1) * nv]);
        self.x0_terms[l] = self.last_terms[l];
        if self.nojac[l] {
            // NoJacob: the stamped linearization is the constant f, so the FSSPEC-2 lin check
            // (output against the stamps' affine function) fails on any change of f: safe
            // (an `Rpar` is the separate resistor `<B>#rpar` and keeps its stamps)
            self.tans[..nv].fill(0.0);
        } else if f_raw.abs() == prim::BIG && (kind == Out::V || kind == Out::I) {
            // the root op saturated: its derivative is 0 (LTspice writes exactly 1e200 for
            // `V(one)*1e250`, probe front/exprrt/rt_clamp; with the unsaturated Jacobian the
            // companion model (f - J x) + J x cancels). Saturation inside the expression keeps
            // the tangent (open)
            self.tans[..nv].fill(0.0);
        }
        if k != 1.0 {
            for t in &mut self.tans[..nv] {
                *t *= k;
            }
        }
        let tans = &self.tans[..nv];
        self.f0[l] = f;
        let mut err = flag || f.is_nan();
        for (o, &t) in self.j0[l * nv..(l + 1) * nv].iter_mut().zip(tans) {
            *o = t;
            err |= t.is_nan();
        }
        let (cb, ce) = (self.ctrl_beg[l] as usize, self.ctrl_beg[l + 1] as usize);
        let ctrl = &self.ctrl[cb..ce];
        let (sb, se) = (self.cell_beg[l] as usize, self.cell_beg[l + 1] as usize);
        let s = &mut self.stamp[sb..se];
        let mut fin = true;
        match kind {
            Out::V | Out::I => {
                // V=/I=: the controlling unknowns are the variables (nc = nv). No output clamp:
                // the ±1e200 saturation is per op
                let mut rhs = f;
                if kind == Out::V {
                    for ((o, &t), &u) in s.iter_mut().zip(tans).zip(ctrl) {
                        let dj = t;
                        rhs -= dj * x[u as usize];
                        *o = -dj;
                        fin &= o.is_finite();
                    }
                    s[nv] = rhs;
                    fin &= rhs.is_finite();
                } else {
                    let (sp, sn) = s.split_at_mut(nv);
                    for (((op, on), &t), &u) in sp.iter_mut().zip(sn.iter_mut()).zip(tans).zip(ctrl)
                    {
                        let dj = t;
                        rhs -= dj * x[u as usize];
                        *op = dj;
                        *on = -dj;
                        fin &= dj.is_finite();
                    }
                    sn[nv] = -rhs;
                    sn[nv + 1] = rhs;
                    fin &= rhs.is_finite();
                }
            }
            Out::R => {
                let [p, n] = self.terms[l];
                let r = f;
                let (g, i) = r_gi(r, x[p as usize] - x[n as usize]);
                if !(g.is_finite() && i.is_finite()) {
                    err = true;
                }
                let ig = i * g;
                let nc = ctrl.len();
                let d = &mut self.dbuf[..nc];
                for (j, (o, &code)) in d.iter_mut().zip(&self.gv[cb..ce]).enumerate() {
                    let gv = match code {
                        1 => Some(g),
                        2 => Some(-g),
                        _ => None,
                    };
                    let dr = if j < nv && self.has_dr[j] {
                        Some(tans[j])
                    } else {
                        None
                    };
                    *o = match (gv, dr) {
                        (Some(a), Some(b)) => a - ig * b,
                        (Some(a), None) => a,
                        (None, Some(b)) => -(ig * b),
                        (None, None) => 0.0,
                    };
                }
                let mut rhs = i;
                for (&dj, &u) in d.iter().zip(ctrl) {
                    rhs -= dj * x[u as usize];
                }
                for (k, &dj) in d.iter().enumerate() {
                    s[k] = dj;
                    s[nc + k] = -dj;
                    fin &= dj.is_finite();
                }
                s[2 * nc] = -rhs;
                s[2 * nc + 1] = rhs;
                fin &= rhs.is_finite();
            }
        }
        err |= !fin;
        if self.err[l] != err {
            self.err[l] = err;
            if err {
                self.n_err += 1;
            } else {
                self.n_err -= 1;
            }
        }
    }

    /// T1/T2, V= (`I = false`) and I= (`I = true`) with the uniform layout (`lay_v`/`lay_i`):
    /// the active lanes' stamps exactly as `stamp_lane` gives them (value `vcol[slot]`, flag
    /// `fcol[slot]`, tangents from the root tangent registers), computed column by column
    /// (variable `j` over all active lanes) instead of lane by lane. Every lane sees the same
    /// operations in the same order (the S1 check before its stamps change, the RHS a left fold
    /// in variable order), so the stamps, linearization and errors are bitwise the same.
    /// With `THRU`, each stamp value is also written into `out` at its cell.
    fn stamp_cols<const I: bool, const THRU: bool>(
        &mut self,
        x: &[f64],
        vm: &Vm,
        rt: &[Option<fs_expr::t1::Reg>],
        vcol: &[f64],
        fcol: &[bool],
        out: &mut [f64],
    ) {
        let kind = if I { Out::I } else { Out::V };
        let (nv, m) = (self.nv, self.active.len());
        let stride = if I { 2 * nv + 2 } else { nv + 1 };
        let (vcol, fcol) = (&vcol[..m], &fcol[..m]);
        let k = self.k;
        if let Some((rtol, tol)) = self.chk {
            if self.lin_valid {
                for (slot, (&f, &flag)) in vcol.iter().zip(fcol).enumerate() {
                    let l = self.active[slot] as usize;
                    let fk = f * k;
                    if !self.lin_check(kind, l, x, fk, flag, rtol, tol) {
                        self.chk_bad.push(l as u32);
                    }
                }
            }
        }
        for (slot, (&f, &flag)) in vcol.iter().zip(fcol).enumerate() {
            let l = self.active[slot] as usize;
            self.x0[l * nv..(l + 1) * nv].copy_from_slice(&self.last_x[l * nv..(l + 1) * nv]);
            self.x0_terms[l] = self.last_terms[l];
            let fk = f * k;
            self.f0[l] = fk;
            self.cerr[slot] = flag || fk.is_nan();
            // no output clamp; a saturated root op has derivative 0 (`stamp_lane`)
            self.czero[slot] = f.abs() == prim::BIG;
            self.crhs[slot] = fk;
        }
        let active = &self.active[..m];
        for (j, r) in rt.iter().enumerate().take(nv) {
            let col = r.map(|r| &vm.reg(r)[..m]);
            for (slot, &l) in active.iter().enumerate() {
                let l = l as usize;
                let u = self.ctrl[l * nv + j];
                // as `stamp_lane`: NoJacob has no derivative stamps; a saturated root op has
                // no derivative
                let t = (if self.nojac[l] || self.czero[slot] {
                    0.0
                } else {
                    match col {
                        Some(c) => prim::sat(c[slot]),
                        None => 0.0,
                    }
                }) * k;
                self.j0[l * nv + j] = t;
                let dj = t;
                self.crhs[slot] -= dj * x[u as usize];
                let sb = l * stride;
                if I {
                    self.stamp[sb + j] = dj;
                    self.stamp[sb + nv + j] = -dj;
                    if THRU {
                        out[self.cells[sb + j] as usize] = dj;
                        out[self.cells[sb + nv + j] as usize] = -dj;
                    }
                } else {
                    self.stamp[sb + j] = -dj;
                    if THRU {
                        out[self.cells[sb + j] as usize] = -dj;
                    }
                }
                self.cerr[slot] |= t.is_nan() | !dj.is_finite();
            }
        }
        for (slot, &l) in active.iter().enumerate() {
            let l = l as usize;
            let rhs = self.crhs[slot];
            let sb = l * stride;
            if I {
                self.stamp[sb + 2 * nv] = -rhs;
                self.stamp[sb + 2 * nv + 1] = rhs;
                if THRU {
                    out[self.cells[sb + 2 * nv] as usize] = -rhs;
                    out[self.cells[sb + 2 * nv + 1] as usize] = rhs;
                }
            } else {
                self.stamp[sb + nv] = rhs;
                if THRU {
                    out[self.cells[sb + nv] as usize] = rhs;
                }
            }
            let err = self.cerr[slot] | !rhs.is_finite();
            if self.err[l] != err {
                self.err[l] = err;
                if err {
                    self.n_err += 1;
                } else {
                    self.n_err -= 1;
                }
            }
        }
    }

    /// [`Lanes::stamp_cols`] lane by lane for `nv == N`: each active lane's S1 check, then its
    /// linearization record, stamps (variable order) and RHS, in one pass over the active
    /// lanes. Every lane sees exactly the operations of `stamp_cols` in the same order (lanes
    /// are independent: own stamps, cells, decisions; the counters are integers), so the
    /// results are bitwise the same.
    #[allow(clippy::too_many_arguments)]
    fn stamp_fused<const I: bool, const THRU: bool, const N: usize>(
        &mut self,
        x: &[f64],
        vm: &Vm,
        rt: &[Option<fs_expr::t1::Reg>],
        vcol: &[f64],
        fcol: &[bool],
        out: &mut [f64],
    ) {
        if self.nojac_any {
            self.stamp_fused_nj::<I, THRU, N, true>(x, vm, rt, vcol, fcol, out)
        } else {
            self.stamp_fused_nj::<I, THRU, N, false>(x, vm, rt, vcol, fcol, out)
        }
    }

    /// [`Lanes::stamp_fused`] with `NJ` = some lane of the shape is `NoJacob` (without, the
    /// per-lane NoJacob data is not read: the same operations as for a lane whose flag is
    /// false). V=/I= only, so the R= terminal bits (`last_terms`, `x0_terms`) are `[0; 2]`
    /// throughout and their copy and comparison are left out.
    #[allow(clippy::too_many_arguments)]
    fn stamp_fused_nj<const I: bool, const THRU: bool, const N: usize, const NJ: bool>(
        &mut self,
        x: &[f64],
        vm: &Vm,
        rt: &[Option<fs_expr::t1::Reg>],
        vcol: &[f64],
        fcol: &[bool],
        out: &mut [f64],
    ) {
        debug_assert_eq!(self.nv, N);
        debug_assert_eq!(NJ, self.nojac.iter().any(|&b| b));
        let m = self.active.len();
        let stride = if I { 2 * N + 2 } else { N + 1 };
        let (vcol, fcol) = (&vcol[..m], &fcol[..m]);
        let cols: [Option<&[f64]>; N] = std::array::from_fn(|j| rt[j].map(|r| &vm.reg(r)[..m]));
        let chk = match self.chk {
            Some(c) if self.lin_valid => Some(c),
            _ => None,
        };
        let mut n_err = self.n_err;
        let k = self.k;
        // per lane: its slices of constant length (`stride`, `N`), indexed by constants
        let lanes = self.active[..m].iter().zip(vcol).zip(fcol);
        for (slot, ((&l, &f_raw), &flag)) in lanes.enumerate() {
            let l = l as usize;
            let f = f_raw * k;
            let (xb, sb) = (l * N, l * stride);
            let lx: [f64; N] = self.last_x[xb..xb + N].try_into().unwrap();
            let ctrl: [UnknownId; N] = self.ctrl[xb..xb + N].try_into().unwrap();
            let x0: &mut [f64; N] = (&mut self.x0[xb..xb + N]).try_into().unwrap();
            if let Some((rtol, tol)) = chk {
                // `lin_check` for this layout (the stamps are still the previous load's)
                debug_assert!(self.last_terms[l] == [0; 2] && self.x0_terms[l] == [0; 2]);
                let same = lx
                    .iter()
                    .zip(x0.iter())
                    .all(|(a, b)| a.to_bits() == b.to_bits());
                let ok = same
                    || (NJ && self.nojac[l])
                    || (!(flag || f.is_nan()) && {
                        let s = &self.stamp[sb..sb + stride];
                        let lin = if I {
                            let mut lin = s[2 * N + 1];
                            for j in 0..N {
                                lin += s[j] * x[ctrl[j] as usize];
                            }
                            lin
                        } else {
                            let mut lin = s[N];
                            for j in 0..N {
                                lin -= s[j] * x[ctrl[j] as usize];
                            }
                            lin
                        };
                        // no output clamp (`lin_check`)
                        let truth = f;
                        (truth - lin).abs() <= rtol * fs_spec::fmax(truth.abs(), lin.abs()) + tol
                    });
                if !ok {
                    self.chk_bad.push(l as u32);
                }
            }
            *x0 = lx;
            self.f0[l] = f;
            let mut cerr = flag || f.is_nan();
            // no output clamp; a saturated root op has derivative 0 (`stamp_cols`)
            let czero = f_raw.abs() == prim::BIG;
            let mut rhs = f;
            let nojac = NJ && self.nojac[l];
            let st = &mut self.stamp[sb..sb + stride];
            let ce = &self.cells[sb..sb + stride];
            let j0: &mut [f64; N] = (&mut self.j0[xb..xb + N]).try_into().unwrap();
            for j in 0..N {
                let u = ctrl[j];
                // as `stamp_cols`: NoJacob has no derivative stamps; a saturated root op has
                // no derivative
                let t = (if nojac || czero {
                    0.0
                } else {
                    match cols[j] {
                        Some(c) => prim::sat(c[slot]),
                        None => 0.0,
                    }
                }) * k;
                j0[j] = t;
                let dj = t;
                rhs -= dj * x[u as usize];
                if I {
                    st[j] = dj;
                    st[N + j] = -dj;
                    if THRU {
                        out[ce[j] as usize] = dj;
                        out[ce[N + j] as usize] = -dj;
                    }
                } else {
                    st[j] = -dj;
                    if THRU {
                        out[ce[j] as usize] = -dj;
                    }
                }
                cerr |= t.is_nan() | !dj.is_finite();
            }
            if I {
                st[2 * N] = -rhs;
                st[2 * N + 1] = rhs;
                if THRU {
                    out[ce[2 * N] as usize] = -rhs;
                    out[ce[2 * N + 1] as usize] = rhs;
                }
            } else {
                st[N] = rhs;
                if THRU {
                    out[ce[N] as usize] = rhs;
                }
            }
            let err = cerr | !rhs.is_finite();
            let e = &mut self.err[l];
            n_err = n_err + (err & !*e) as usize - (!err & *e) as usize;
            *e = err;
        }
        self.n_err = n_err;
    }

    /// FSSPEC-2 S1: lane `l`'s output at `x` (value `f`, flag) against the affine function its
    /// current stamps (the previous load's) give at `x`: V= the branch voltage `rhs + sum
    /// dj*x_j`, I= the current `rhs + sum dj*x_j`, R= the current `rhs + sum d_k*x_k` against
    /// `V(p,n)/R`; within `rt*max(|true|, |lin|) + tol`. Lanes whose inputs are bitwise those
    /// of their stamps pass (T1 skips them; T0 must decide the same). Outputs as stamped
    /// (clamped values: a clamped stamp is constant).
    #[allow(clippy::too_many_arguments)]
    fn lin_check(
        &self,
        kind: Out,
        l: usize,
        x: &[f64],
        f: f64,
        flag: bool,
        rt: f64,
        tol: f64,
    ) -> bool {
        let nv = self.nv;
        let same = self.last_x[l * nv..(l + 1) * nv]
            .iter()
            .zip(&self.x0[l * nv..(l + 1) * nv])
            .all(|(a, b)| a.to_bits() == b.to_bits())
            && self.last_terms[l] == self.x0_terms[l];
        // NoJacob: the stamps are no linearization, there is nothing to compare with
        if same || self.nojac[l] {
            return true;
        }
        if flag || f.is_nan() {
            return false;
        }
        let (cb, ce) = (self.ctrl_beg[l] as usize, self.ctrl_beg[l + 1] as usize);
        let ctrl = &self.ctrl[cb..ce];
        let (sb, se) = (self.cell_beg[l] as usize, self.cell_beg[l + 1] as usize);
        let s = &self.stamp[sb..se];
        let (truth, lin) = match kind {
            Out::V => {
                let mut lin = s[nv];
                for (&o, &u) in s[..nv].iter().zip(ctrl) {
                    lin -= o * x[u as usize];
                }
                (f, lin)
            }
            Out::I => {
                let mut lin = s[2 * nv + 1];
                for (&o, &u) in s[..nv].iter().zip(ctrl) {
                    lin += o * x[u as usize];
                }
                (f, lin)
            }
            Out::R => {
                let nc = ctrl.len();
                let mut lin = s[2 * nc + 1];
                for (&o, &u) in s[..nc].iter().zip(ctrl) {
                    lin += o * x[u as usize];
                }
                let [p, n] = self.terms[l];
                (r_gi(f, x[p as usize] - x[n as usize]).1, lin)
            }
        };
        (truth - lin).abs() <= rt * fs_spec::fmax(truth.abs(), lin.abs()) + tol
    }

    /// Parameter values: record them as the last load's; true if any changed.
    fn update_pars(&mut self, t: f64, temp: f64) -> bool {
        let mut changed = false;
        for (k, &p) in self.pars.iter().enumerate() {
            let v = par_value(p, t, temp).to_bits();
            changed |= v != self.last_par[k];
            self.last_par[k] = v;
        }
        changed |= self.k.to_bits() != self.last_k;
        self.last_k = self.k.to_bits();
        changed
    }

    /// Lane `l`'s output value at `x`: the last load's `f0` where its inputs were `x`'s
    /// (bitwise), else re-evaluated by T0 at `x` with the last load's leaf parameters
    /// (`last_par`) and state parameters (`sx.sp`); every tier gives the same bits (T0 is the
    /// reference). Reads only: no stamp, state or linearization changes. The lane's T0 may
    /// grow its table scratch on its first use (once per lane).
    fn value_at(&self, l: usize, x: &[f64]) -> f64 {
        let nv = self.nv;
        let (vu, lx) = (
            &self.var_unk[l * nv..(l + 1) * nv],
            &self.last_x[l * nv..(l + 1) * nv],
        );
        if !self.valid
            || vu
                .iter()
                .zip(lx)
                .all(|(&u, &o)| x[u as usize].to_bits() == o.to_bits())
        {
            return self.f0[l];
        }
        let mut cur = self.cur.borrow_mut();
        let (inbuf, eo) = &mut *cur;
        inbuf.clear();
        inbuf.extend(vu.iter().map(|&u| x[u as usize]));
        inbuf.extend(self.last_par.iter().map(|&b| f64::from_bits(b)));
        if let Some(sx) = &self.sx {
            inbuf.extend_from_slice(&sx.sp[l * sx.ns..(l + 1) * sx.ns]);
        }
        let (vars, pars) = inbuf.split_at(nv);
        self.t0s[l]
            .borrow_mut()
            .eval(&self.canons[l], vars, pars, eo);
        // the output scale of the last load, as `f0` holds it (`k = 1` outside OP
        // source stepping, where this is the plain value bit for bit): an OP's `IC=`
        self.out_raw(l, eo.values[0]) * self.k
    }

    /// lane `l`'s tangents at `x` (T0, the last load's leaf and state parameters)
    /// with the slopes through a singular power root (`pwr`/`pwrs`/`**`/`sqrt` at a base of
    /// exactly 0, exponent in (0, 1)) resolved as a limit (`T0::singular_slopes`) into `tans`
    /// (`nv`): the outcome and the expression value. Reads only, like [`Lanes::value_at`].
    fn singular_slopes(&self, l: usize, x: &[f64], tans: &mut [f64]) -> (Singular, f64) {
        let nv = self.nv;
        let mut cur = self.cur.borrow_mut();
        let (inbuf, eo) = &mut *cur;
        inbuf.clear();
        inbuf.extend(
            self.var_unk[l * nv..(l + 1) * nv]
                .iter()
                .map(|&u| x[u as usize]),
        );
        inbuf.extend(self.last_par.iter().map(|&b| f64::from_bits(b)));
        if let Some(sx) = &self.sx {
            inbuf.extend_from_slice(&sx.sp[l * sx.ns..(l + 1) * sx.ns]);
        }
        let (vars, pars) = inbuf.split_at(nv);
        let mut t0 = self.t0s[l].borrow_mut();
        let r = t0.singular_slopes(&self.canons[l], vars, pars, eo, tans);
        (r, eo.values[0])
    }

    /// T0: every lane through the tree interpreter.
    fn eval_ref(&mut self, kind: Out, x: &[f64], t: f64, temp: f64, ep: u64) {
        let (nv, nd) = (self.nv, self.nd);
        self.update_pars(t, temp);
        if self.trip_any {
            trip_keep(
                0..self.n,
                &self.f0,
                &mut self.facc,
                &mut self.trip_ep,
                ep,
                !self.valid,
            );
        }
        for l in 0..self.n {
            self.inbuf.clear();
            for &u in &self.var_unk[l * nv..(l + 1) * nv] {
                self.inbuf.push(x[u as usize]);
            }
            for &p in &self.pars {
                self.inbuf.push(par_value(p, t, temp));
            }
            if let Some(sx) = &self.sx {
                self.inbuf
                    .extend_from_slice(&sx.sp[l * sx.ns..(l + 1) * sx.ns]);
            }
            let (vars, pars) = self.inbuf.split_at(nv);
            self.t0s[l]
                .get_mut()
                .eval(&self.canons[l], vars, pars, &mut self.eo);
            if let Some(sx) = &mut self.sx {
                let nx = sx.nxr;
                sx.rv[l * nx..(l + 1) * nx].copy_from_slice(&self.eo.values[1..1 + nx]);
                sx.dirty[l] = false;
                sx.evald = true;
            }
            self.bits[l * nd..(l + 1) * nd].copy_from_slice(&self.eo.bits);
            self.cross[l * nd..(l + 1) * nd].copy_from_slice(&self.eo.cross);
            self.last_x[l * nv..(l + 1) * nv].copy_from_slice(&self.inbuf[..nv]);
            self.last_terms[l] = if kind == Out::R {
                let [p, n] = self.terms[l];
                [x[p as usize].to_bits(), x[n as usize].to_bits()]
            } else {
                [0; 2]
            };
            self.tans[..nv].copy_from_slice(&self.eo.tans[..nv]);
            let (f, fl) = (self.eo.values[0], self.eo.flags[0]);
            self.stamp_lane(kind, l, x, f, fl);
        }
        self.valid = true;
        self.lin_valid = true;
        // stamps changed for every lane: the caller writes them all or the arrays are stale
        self.synced = false;
    }

    /// The compacted list of lanes to evaluate (all without `skip`, after a parameter change or
    /// before the first load; else those whose inputs changed bitwise), their inputs recorded.
    fn select(&mut self, kind: Out, x: &[f64], all: bool) {
        let nv = self.nv;
        self.active.clear();
        let is_r = kind == Out::R;
        if all {
            for (o, &u) in self.last_x.iter_mut().zip(&self.var_unk) {
                *o = x[u as usize];
            }
            for l in 0..self.n {
                self.last_terms[l] = if is_r {
                    let [p, q] = self.terms[l];
                    [x[p as usize].to_bits(), x[q as usize].to_bits()]
                } else {
                    [0; 2]
                };
                self.active.push(l as u32);
            }
        } else if !is_r && self.sx.is_none() && (1..=4).contains(&nv) {
            match nv {
                1 => self.select_vars::<1>(x),
                2 => self.select_vars::<2>(x),
                3 => self.select_vars::<3>(x),
                _ => self.select_vars::<4>(x),
            }
        } else if nv > 0 || is_r || self.sx.is_some() {
            // branch-free (about 40 % of the lanes change per load, an unpredictable branch):
            // every lane's inputs are recorded (an unchanged lane's are bitwise the recorded
            // ones already) and every lane is written to the compacted list, which advances
            // only past changed lanes
            let n = self.n;
            self.active.resize(n, 0);
            let mut cnt = 0;
            for l in 0..n {
                let (vu, lx) = (
                    &self.var_unk[l * nv..(l + 1) * nv],
                    &mut self.last_x[l * nv..(l + 1) * nv],
                );
                // new state parameters are new inputs
                let mut changed = self.sx.as_ref().is_some_and(|s| s.dirty[l]);
                for (&u, o) in vu.iter().zip(lx.iter_mut()) {
                    let v = x[u as usize];
                    changed |= v.to_bits() != o.to_bits();
                    *o = v;
                }
                // R= stamps use V(p,n) besides the expression inputs
                let terms = if is_r {
                    let [p, q] = self.terms[l];
                    [x[p as usize].to_bits(), x[q as usize].to_bits()]
                } else {
                    [0; 2]
                };
                changed |= self.last_terms[l] != terms;
                self.last_terms[l] = terms;
                self.active[cnt] = l as u32;
                cnt += changed as usize;
            }
            self.active.truncate(cnt);
        }
        self.valid = true;
    }

    /// `select` without `skip`-all, R= terminals or state parameters, `nv == N`: the same
    /// recording and compaction (`last_terms` stays `[0; 2]` for V=/I=).
    fn select_vars<const N: usize>(&mut self, x: &[f64]) {
        let n = self.n;
        self.active.resize(n, 0);
        let mut cnt = 0;
        let lanes = self
            .var_unk
            .chunks_exact(N)
            .zip(self.last_x.chunks_exact_mut(N));
        for (l, (vu, lx)) in lanes.enumerate() {
            let mut changed = false;
            for j in 0..N {
                let v = x[vu[j] as usize];
                changed |= v.to_bits() != lx[j].to_bits();
                lx[j] = v;
            }
            self.active[cnt] = l as u32;
            cnt += changed as usize;
        }
        self.active.truncate(cnt);
        self.valid = true;
    }

    /// [`Lanes::select_vars`] that also gathers the active lanes' variables into the VM's
    /// input columns (`cols`, variable `j` at `j*cap`; slot `cnt` of every lane is written,
    /// the compacted list keeps only the changed lanes' slots): the same recording, compaction
    /// and inputs as `select_vars` followed by the gather.
    fn select_vars_into<const N: usize>(&mut self, x: &[f64], cols: &mut [f64], cap: usize) {
        let n = self.n;
        assert!(
            n <= cap && cols.len() >= N * cap,
            "lane count above capacity"
        );
        self.active.resize(n, 0);
        let mut cnt = 0;
        let lanes = self
            .var_unk
            .chunks_exact(N)
            .zip(self.last_x.chunks_exact_mut(N));
        for (l, (vu, lx)) in lanes.enumerate() {
            let mut changed = false;
            for j in 0..N {
                let v = x[vu[j] as usize];
                changed |= v.to_bits() != lx[j].to_bits();
                lx[j] = v;
                cols[j * cap + cnt] = v;
            }
            self.active[cnt] = l as u32;
            cnt += changed as usize;
        }
        self.active.truncate(cnt);
        self.valid = true;
    }

    fn write(&self, out: &mut [f64]) {
        for (&c, &v) in self.cells.iter().zip(&self.stamp) {
            out[c as usize] = v;
        }
    }

    /// The active lanes' cells and decisions (the others already hold theirs).
    fn write_active(&self, out: &mut [f64], dec: &mut Decisions) {
        let nd = self.nd;
        for &l in &self.active {
            let l = l as usize;
            let (b, e) = (self.cell_beg[l] as usize, self.cell_beg[l + 1] as usize);
            for (&c, &v) in self.cells[b..e].iter().zip(&self.stamp[b..e]) {
                out[c as usize] = v;
            }
            for k in l * nd..(l + 1) * nd {
                let id = self.dec[k] as usize;
                dec.bits[id] = self.bits[k];
                dec.cross[id] = self.cross[k];
            }
        }
    }

    fn write_dec(&self, dec: &mut Decisions) {
        for ((&id, &b), &c) in self.dec.iter().zip(&self.bits).zip(&self.cross) {
            dec.bits[id as usize] = b;
            dec.cross[id as usize] = c;
        }
    }
}

impl Shape {
    /// T1/T2: the lanes whose inputs changed (all of them without `skip`), compacted. Returns
    /// whether every lane was evaluated and whether the evaluated lanes' stamps and decisions
    /// were written into `thru` (the core's cells and decisions; only when not every lane was
    /// evaluated and the column stamping applies; the caller writes them otherwise).
    #[allow(clippy::too_many_arguments)]
    fn eval_fast(
        &mut self,
        kind: Out,
        x: &[f64],
        t: f64,
        temp: f64,
        skip: bool,
        thru: Option<(&mut [f64], &mut Decisions)>,
        ep: u64,
    ) -> (bool, bool) {
        let ln = &mut self.ln;
        let fresh = !ln.valid;
        // parameters are shared by all lanes: a change re-evaluates every lane
        let all = ln.update_pars(t, temp) | !skip | !ln.valid;
        for (k, &p) in ln.pars.iter().enumerate() {
            let v = par_value(p, t, temp);
            if !ln.vm_par_ok || ln.vm_par[k] != v.to_bits() {
                self.vm.par_col(&self.prog, k).fill(v);
                ln.vm_par[k] = v.to_bits();
            }
        }
        ln.vm_par_ok = true;
        let (nv, nd) = (ln.nv, ln.nd);
        // the common case: the variables gathered while selecting
        // an OP with an `IC=` lane stamps lane by lane (`stamp_lane`, as T0 does)
        let fused = !all && !ln.ic_on && kind != Out::R && ln.sx.is_none() && (1..=4).contains(&nv);
        if fused {
            let (cols, cap) = self.vm.var_cols(nv);
            match nv {
                1 => ln.select_vars_into::<1>(x, cols, cap),
                2 => ln.select_vars_into::<2>(x, cols, cap),
                3 => ln.select_vars_into::<3>(x, cols, cap),
                _ => ln.select_vars_into::<4>(x, cols, cap),
            }
        } else {
            ln.select(kind, x, all);
        }
        if ln.active.is_empty() {
            return (all, false);
        }
        // trip cut: only the lanes evaluated now overwrite their `f0`
        if ln.trip_any {
            trip_keep(
                ln.active.iter().map(|&l| l as usize),
                &ln.f0,
                &mut ln.facc,
                &mut ln.trip_ep,
                ep,
                fresh,
            );
        }
        let cols = !ln.ic_on
            && match kind {
                Out::V => ln.lay_v,
                Out::I => ln.lay_i,
                Out::R => false,
            };
        let mut thru = if cols && !all { thru } else { None };
        for j in 0..nv * !fused as usize {
            let col = self.vm.var_col(j);
            for (c, &l) in col.iter_mut().zip(&ln.active) {
                *c = ln.last_x[l as usize * nv + j];
            }
        }
        // state parameters: per lane, gathered like the variables
        if let Some(sx) = &mut ln.sx {
            for k in 0..sx.ns {
                let col = self.vm.par_col(&self.prog, sx.np_leaf + k);
                for (c, &l) in col.iter_mut().zip(&ln.active) {
                    *c = sx.sp[l as usize * sx.ns + k];
                }
            }
            for &l in &ln.active {
                sx.dirty[l as usize] = false;
            }
            sx.evald = true;
        }
        // VM or T2 (bitwise equal; the tier is chosen at this evaluation boundary)
        #[cfg(feature = "jit")]
        self.jit
            .run(&mut self.vm, &self.prog, &self.consts, &ln.active);
        #[cfg(not(feature = "jit"))]
        self.vm.run_lanes(&self.prog, &self.consts, &ln.active);
        if let Some(sx) = &mut ln.sx {
            let nx = sx.nxr;
            for r in 0..nx {
                let col = self.vm.reg(self.prog.root_values()[1 + r]);
                for (&v, &l) in col.iter().zip(&ln.active) {
                    sx.rv[l as usize * nx + r] = v;
                }
            }
        }
        let rv = self.prog.root_values()[0];
        let (vcol, fcol) = (self.vm.reg(rv), self.vm.reg_flag(rv));
        let rt = &self.prog.root_tangents()[..nv];
        // decisions per decision (the kernel dispatch out of the lane loop), each slot's value
        // written straight to the lane's arrays (and the core's, through `thru`)
        let active = &ln.active;
        let (vm, prog, plan) = (&self.vm, &self.prog, &self.dplan);
        assert!(
            plan.fits(prog, vm),
            "decision plan of another program or VM"
        );
        let (bits, cross, ids) = (&mut ln.bits[..], &mut ln.cross[..], &ln.dec[..]);
        match thru.as_mut() {
            Some((_, d)) => {
                let (dbits, dcross) = (&mut *d.bits, &mut *d.cross);
                for k in 0..nd {
                    vm.decision_lanes_each(prog, plan, k, active, |l, b, c| {
                        let i = l as usize * nd + k;
                        bits[i] = b;
                        cross[i] = c;
                        let id = ids[i] as usize;
                        dbits[id] = b;
                        dcross[id] = c;
                    });
                }
            }
            None => {
                for k in 0..nd {
                    vm.decision_lanes_each(prog, plan, k, active, |l, b, c| {
                        let i = l as usize * nd + k;
                        bits[i] = b;
                        cross[i] = c;
                    });
                }
            }
        }
        if cols {
            let written = thru.is_some();
            macro_rules! fused {
                ($n:literal) => {
                    match (kind == Out::I, thru) {
                        (false, None) => {
                            ln.stamp_fused::<false, false, $n>(x, &self.vm, rt, vcol, fcol, &mut [])
                        }
                        (true, None) => {
                            ln.stamp_fused::<true, false, $n>(x, &self.vm, rt, vcol, fcol, &mut [])
                        }
                        (false, Some((o, _))) => {
                            ln.stamp_fused::<false, true, $n>(x, &self.vm, rt, vcol, fcol, o)
                        }
                        (true, Some((o, _))) => {
                            ln.stamp_fused::<true, true, $n>(x, &self.vm, rt, vcol, fcol, o)
                        }
                    }
                };
            }
            match nv {
                1 => fused!(1),
                2 => fused!(2),
                3 => fused!(3),
                4 => fused!(4),
                _ => match (kind == Out::I, thru) {
                    (false, None) => {
                        ln.stamp_cols::<false, false>(x, &self.vm, rt, vcol, fcol, &mut [])
                    }
                    (true, None) => {
                        ln.stamp_cols::<true, false>(x, &self.vm, rt, vcol, fcol, &mut [])
                    }
                    (false, Some((o, _))) => {
                        ln.stamp_cols::<false, true>(x, &self.vm, rt, vcol, fcol, o)
                    }
                    (true, Some((o, _))) => {
                        ln.stamp_cols::<true, true>(x, &self.vm, rt, vcol, fcol, o)
                    }
                },
            }
            ln.lin_valid = true;
            return (all, written);
        }
        for slot in 0..ln.active.len() {
            let l = ln.active[slot] as usize;
            for (o, r) in ln.tans.iter_mut().zip(rt) {
                *o = match *r {
                    Some(r) => prim::sat(self.vm.reg(r)[slot]),
                    None => 0.0,
                };
            }
            ln.stamp_lane(kind, l, x, vcol[slot], fcol[slot]);
        }
        ln.lin_valid = true;
        (all, false)
    }
}

impl BGroup {
    /// The probe currents (`Group::currents`): `I=` the (output-clamped) value of the last load,
    /// `R=` `V(p,n) / R` with the converged terminal voltages and the resistance of the last
    /// load; `unloaded`: of a lane never loaded (`f0` = 0).
    fn lane_currents(&self, x: &[f64], out: &mut [f64], unloaded: bool) {
        if self.out == Out::V {
            return;
        }
        // A `.op`/`.dc` point reports the value at the returned solution: a
        // never-loaded lane (t = 0 row of a skipped-OP transient) reports 0
        let dcop = self.phase == Phase::DcOp;
        let lanes = self
            .shapes
            .iter()
            .flat_map(|s| (0..s.ln.n).map(move |l| (&s.ln, l)));
        for (o, (ln, l)) in out.iter_mut().zip(lanes) {
            let f = if unloaded {
                0.0
            } else if dcop {
                ln.value_at(l, x)
            } else {
                ln.f0[l]
            };
            let [p, n] = ln.terms[l];
            *o = match self.out {
                Out::R => r_gi(f, x[p as usize] - x[n as usize]).1,
                _ => f,
            };
        }
    }

    /// Evaluate every lane (T0) or the changed lanes (T1/T2); `skip` allows exact skipping;
    /// `chk`: the FSSPEC-2 S1 in-load check's `(reltol, tolerance)` (None: off). An ITER load
    /// (with decisions) records the evaluated / total lanes in `evald`. Returns the S1 failures, or the first shape's error
    /// (in shape order, after every shape was evaluated and written).
    #[allow(clippy::too_many_arguments)]
    fn eval(
        &mut self,
        tier: Tier,
        x: &[f64],
        t: f64,
        skip: bool,
        out: &mut [f64],
        mut dec: Option<&mut Decisions>,
        chk: Option<(f64, f64)>,
    ) -> Result<u32, EvalError> {
        let temp = self.temp;
        let kind = self.out;
        let ep = self.trip_ep;
        let (mut lin_fail, mut evald, mut first_err) = (0, (0, 0), None);
        for (i, sh) in self.shapes.iter_mut().enumerate() {
            let mut thru_done = false;
            sh.ln.chk = chk;
            sh.ln.chk_bad.clear();
            // T1: once the core's arrays hold every lane's stamps and decisions (`synced`), a
            // load writes only the lanes it evaluated; the skipped lanes' cells and decisions
            // still hold exactly these values (api.rs exact-skip contract)
            let full = match tier {
                Tier::Ref => {
                    sh.ln.eval_ref(kind, x, t, temp, ep);
                    true
                }
                Tier::Fast => {
                    // synced ITER load: the evaluated lanes' stamps and decisions may be
                    // written straight into the core's arrays (`eval_fast`)
                    let thru = match dec.as_deref_mut() {
                        Some(d) if sh.ln.synced => Some((&mut *out, d)),
                        _ => None,
                    };
                    let (all, written) = sh.eval_fast(kind, x, t, temp, skip, thru, ep);
                    thru_done = written;
                    all | !sh.ln.synced
                }
            };
            let ln = &mut sh.ln;
            if full || dec.is_none() {
                ln.write(out);
                if let Some(d) = dec.as_deref_mut() {
                    ln.write_dec(d);
                }
            } else if !thru_done {
                if let Some(d) = dec.as_deref_mut() {
                    ln.write_active(out, d);
                }
            }
            // only an ITER load (with decisions) syncs the arrays; T0 never relies on it
            ln.synced = tier == Tier::Fast && dec.is_some();
            ln.chk = None;
            lin_fail += ln.chk_bad.len() as u32;
            let n = ln.n as u32;
            evald.0 += if tier == Tier::Ref {
                n
            } else {
                ln.active.len() as u32
            };
            evald.1 += n;
            if first_err.is_none() && ln.n_err > 0 {
                first_err = Some(i);
            }
        }
        if dec.is_some() {
            self.evald = evald;
        }
        match first_err {
            None => Ok(lin_fail),
            Some(i) => Err(self.shape_error(i)),
        }
    }

    /// The output scale `srcfact` of V=/I= sources (R= is
    /// a resistance, not a source output: 1). LTspice 17.2.4 multiplies the outputs of B/E/F/G/H
    /// by the factor of the independent voltage sources during OP source stepping (probes
    /// tests/decks/core/srcstep_ctl*); A-devices stay unscaled.
    fn set_out_scale(&mut self, src_fact: f64) {
        let k = if self.out == Out::R { 1.0 } else { src_fact };
        for sh in &mut self.shapes {
            sh.ln.k = k;
        }
    }

    /// The error of shape `i` (which has an erroneous lane).
    fn shape_error(&self, i: usize) -> EvalError {
        let ln = &self.shapes[i].ln;
        let l = ln.err.iter().position(|&e| e).expect("error count");
        EvalError {
            inst: ln.insts[l],
            what: "behavioral expression is NaN or its stamp is not finite",
        }
    }

    fn check(&self) -> Result<(), EvalError> {
        for sh in &self.shapes {
            if sh.ln.n_err > 0 {
                let l = sh.ln.err.iter().position(|&e| e).expect("error count");
                return Err(EvalError {
                    inst: sh.ln.insts[l],
                    what: "behavioral expression is NaN or its stamp is not finite",
                });
            }
        }
        Ok(())
    }
}

/// x for STEP-class evaluations (no controlling unknowns are read).
static NO_X: [f64; 1] = [0.0];

impl Group for BGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    /// The histories of `delay()`; `ddt`, `idt` and the held conditions have slots.
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for sh in &self.shapes {
            for (l, &inst) in sh.ln.insts.iter().enumerate() {
                let mut p = Pack::default();
                if let Some(sx) = &sh.ln.sx {
                    sx.memory_save(l, &mut p);
                }
                sink(inst, p);
            }
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        _t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        // the first step after a saved point is not the first one after an operating point, in
        // which `idt` adds nothing (`eval_step`)
        self.commits = self.commits.max(2);
        for sh in &mut self.shapes {
            if let Some(l) = sh.ln.insts.iter().position(|&i| i == inst) {
                if let Some(sx) = &mut sh.ln.sx {
                    sx.memory_load(l, w)?;
                }
                return w.end();
            }
        }
        Err("no such source".into())
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.time_held = phase.is_some();
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// Small signal: the DC load at the OP is the small-signal model,
    /// plus the frequency part of the stateful functions (bsmall).
    fn ac_support(&self) -> crate::api::AcSupport {
        if self.ss.is_empty() || !self.ss_ac {
            crate::api::AcSupport::Static
        } else {
            crate::api::AcSupport::Frequency
        }
    }
    /// Stateful functions (bsmall): their partial derivatives at the OP `x`. The leaf
    /// parameters are the OP load's (`last_par`), the state parameters their OP forms.
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        let kind = match self.out {
            Out::V => SsOut::V,
            Out::I => SsOut::I,
            Out::R => SsOut::R,
        };
        // slopes through a singular power root (base exactly 0, exponent in
        // (0, 1)). Resolved as a limit (T0 only, so every tier gets the same bits) on V=/I=
        // lanes without NoJacob, output saturation or state: the lane's own ITER cells of the
        // OP load are rewritten with the T0 tangents, NOTICE zero-power-limit.
        // Otherwise the rule slope 0 stays, NOTICE zero-power-slope.
        self.zero_pow.clear();
        self.zero_lim.clear();
        let out = self.out;
        let g = ac.g(Class::Iter);
        let mut tans = Vec::new();
        for sh in &self.shapes {
            let ln = &sh.ln;
            let nv = ln.nv;
            tans.clear();
            tans.resize(nv, 0.0);
            for l in 0..ln.n {
                if ln.nojac[l] {
                    continue;
                }
                let (r, f) = ln.singular_slopes(l, x, &mut tans);
                match r {
                    Singular::None => {}
                    Singular::Resolved
                        if out != Out::R
                            && ln.sx.is_none()
                            && ln.out_raw(l, f).abs() != prim::BIG =>
                    {
                        let sb = ln.cell_beg[l] as usize;
                        for (j, &t) in tans.iter().enumerate() {
                            let dj = t * ln.k;
                            if out == Out::V {
                                g[ln.cells[sb + j] as usize] = -dj;
                            } else {
                                g[ln.cells[sb + j] as usize] = dj;
                                g[ln.cells[sb + nv + j] as usize] = -dj;
                            }
                        }
                        self.zero_lim.push(ln.insts[l]);
                    }
                    _ => self.zero_pow.push(ln.insts[l]),
                }
            }
        }
        for ss in &mut self.ss {
            let ln = &mut self.shapes[ss.shape].ln;
            let (l, nv) = (ss.lane, ln.nv);
            let mut inb: Vec<f64> = ln.var_unk[l * nv..(l + 1) * nv]
                .iter()
                .map(|&u| x[u as usize])
                .collect();
            inb.extend(ln.last_par.iter().map(|&b| f64::from_bits(b)));
            ss.op_spars(&mut inb);
            let (vars, pars) = inb.split_at(nv);
            ln.t0s[l]
                .get_mut()
                .eval(&ln.canons[l], vars, pars, &mut ln.eo);
            let f = ln.eo.values[0];
            let [p, n] = ln.terms[l];
            let vpn = x[p as usize] - x[n as usize];
            let jdc = ln.eo.tans[..nv].to_vec();
            ss.load(vars, pars, f, &jdc, kind, vpn)
                .map_err(|()| EvalError {
                    inst: ss.inst,
                    what: "small signal of a stateful function (ddt/idt/delay)",
                })?;
        }
        Ok(())
    }
    /// `.tf`: the rows of the lanes with an `idt` in the small signal (bsmall).
    fn tf_undefined(&self, sink: &mut dyn FnMut(UnknownId)) {
        for ss in &self.ss {
            ss.tf_undefined(sink);
        }
    }
    fn ac_freq(&mut self, _cx: &crate::api::AcCx, omega: f64, out: &mut crate::api::AcFreq) {
        let k = crate::api::class_index(Class::Iter);
        for ss in &mut self.ss {
            ss.freq(omega, out.re[k], out.im[k]);
        }
    }
    /// Noiseless in `.noise` (LTspice probes tests/decks/noise/).
    fn noise_support(&self) -> bool {
        true
    }
    /// `I=` and `R=` outputs (`V=` outputs are branch unknowns): the current from the first
    /// terminal through the source to the second, in shape/lane order.
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        if self.out == Out::V {
            return;
        }
        for sh in &self.shapes {
            for &inst in &sh.ln.insts {
                sink(inst, "I");
            }
        }
    }

    /// `I=`: the output value; `R=`: `V(p,n) / R` with the converged terminal voltages. The
    /// value (the current, the resistance) is the last load's in the transient (also its
    /// operating point and t = 0 row); a `.op`/`.dc` point (phase DCOP) reports it at the
    /// returned solution `x` instead ([`Lanes::value_at`], as for
    /// diodes: LTspice 17.2.4 reports `I(B)` = f(V) exactly at the final point, bitwise at all
    /// 836 points of probes/kcl81 `.dc` and kclop stepped `.op`, while its KCL
    /// residual at the node reaches 5.4e-3; the last load's value was one Newton iterate
    /// stale: k_dir81 printed I(B1) 9.02099 for 8.97267).
    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        self.lane_currents(x, out, false);
    }

    /// A never-loaded lane's `f0` is 0 (`I=` 0; `R=` from a zero resistance value).
    fn currents_unloaded(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        self.lane_currents(x, out, true);
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], _st: &mut States) -> Option<bool> {
        if self.has_nojac() {
            // no S1 rule (see `lin_check`): FSSPEC-2 S1 off for the analysis
            return None;
        }
        let (reltol, tol) = (
            cx.step.run.reltol,
            match self.out {
                Out::V => cx.step.run.vntol,
                _ => cx.step.run.abstol,
            },
        );
        let temp = self.temp;
        for sh in &mut self.shapes {
            let ln = &mut sh.ln;
            let nv = ln.nv;
            for l in 0..ln.n {
                ln.inbuf.clear();
                for &u in &ln.var_unk[l * nv..(l + 1) * nv] {
                    ln.inbuf.push(x[u as usize]);
                }
                for &p in &ln.pars {
                    ln.inbuf.push(par_value(
                        p,
                        crate::api::held_time(self.time_held, cx.step.t),
                        temp,
                    ));
                }
                if let Some(sx) = &ln.sx {
                    ln.inbuf
                        .extend_from_slice(&sx.sp[l * sx.ns..(l + 1) * sx.ns]);
                }
                let (vars, pars) = ln.inbuf.split_at(nv);
                ln.t0s[l]
                    .get_mut()
                    .eval(&ln.canons[l], vars, pars, &mut ln.eo);
                let f1 = ln.out_raw(l, ln.eo.values[0]) * ln.k;
                let mut lin = ln.f0[l];
                // before the first load there is no linearization (no terms)
                if ln.valid {
                    for j in 0..nv {
                        lin += ln.j0[l * nv + j] * (ln.inbuf[j] - ln.last_x[l * nv + j]);
                    }
                }
                let ok = (f1 - lin).abs() <= reltol * fs_spec::fmax(f1.abs(), ln.f0[l].abs()) + tol;
                if !ok || ln.eo.flags[0] {
                    return Some(false);
                }
            }
        }
        Some(true)
    }

    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.tier = cx.tier;
        self.temp = cx.run.temp;
        self.tstop = cx.run.tstop;
        // a transient continues from its OP (accepted and committed before this call); every
        // other phase start (OPs, a `uic` transient) starts the states afresh
        let fresh = !(cx.phase == Phase::Tran && self.phase == Phase::TranOp);
        self.phase = cx.phase;
        self.corner_cur = BreakCursor::default();
        if fresh {
            self.commits = 0;
        }
        let op = cx.phase != Phase::Tran;
        for sh in &mut self.shapes {
            if let Some(sx) = &mut sh.ln.sx {
                sx.reset(fresh);
            }
            // `IC=` holds in the OPs only; a switch re-evaluates every lane (the exact
            // skip must not keep the other phase's value)
            let ln = &mut sh.ln;
            let on = ln.ic_any && op;
            if ln.ic_on != on {
                ln.ic_on = on;
                ln.valid = false;
            }
        }
    }

    fn eval_const(&self, out: &mut [f64]) {
        for (k, &c) in self.incidence.iter().enumerate() {
            out[c as usize] = if k % 2 == 0 { 1.0 } else { -1.0 };
        }
    }

    fn eval_step(&mut self, cx: &StepCx, st: &mut States, out: &mut [f64]) {
        // state parameters of the stateful functions (bstate): OP forms in the operating
        // points, else from the previous accepted point
        let op = self.phase != Phase::Tran;
        let first = self.commits <= 1;
        for sh in &mut self.shapes {
            if let Some(sx) = &mut sh.ln.sx {
                sx.set_spars(op, first, cx.t, cx.h, st.hist[0]);
            }
        }
        if !self.step_class {
            return;
        }
        self.set_out_scale(cx.ctl_fact());
        // no controlling unknowns: x is not read. Errors are kept per lane and reported by
        // the next eval_iter (eval_step has no error channel).
        let _ = self.eval(
            self.tier,
            &NO_X,
            crate::api::held_time(self.time_held, cx.t),
            false,
            out,
            None,
            None,
        );
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        if self.step_class {
            for sh in &self.shapes {
                sh.ln.write_dec(dec);
            }
            self.check()?;
            return Ok(IterStatus::default());
        }
        self.set_out_scale(cx.step.ctl_fact());
        let skip = cx.mode.init == Init::Float;
        let chk = (cx.lin_check || cx.fn_test()).then(|| {
            let tol = match self.out {
                Out::V => cx.step.run.vntol,
                _ => cx.step.run.abstol,
            };
            (cx.step.run.reltol, tol)
        });
        let lin_fail = self.eval(
            tier,
            x,
            crate::api::held_time(self.time_held, cx.step.t),
            skip,
            out,
            Some(dec),
            chk,
        )?;
        // The same residual is the convergence test of the source
        Ok(IterStatus {
            convfail: lin_fail,
            ..IterStatus::default()
        })
    }

    fn fn_test(&self) -> bool {
        true
    }

    /// The lanes whose function test failed in the last load (G7 waiver, warnings).
    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for sh in &self.shapes {
            for &l in &sh.ln.chk_bad {
                sink(sh.ln.insts[l as usize]);
            }
        }
    }

    /// FSSPEC-2 S1: the residual is checked inside the load (`Lanes::lin_check`). Not with a
    /// `NoJacob` lane: its stamps are no linearization (a fixed-point iteration converges
    /// linearly, so a small one-step residual does not bound the error of x1; nj_tran under S1
    /// was 3.3x LTspice's own NoJacob error, merge-nwb): the group then has no S1 rule
    /// (`consistency` -> None, S1 off for the analysis).
    fn lin_check(&self) -> bool {
        !self.has_nojac()
    }

    /// By the shared T0 code in every tier; the state parameters are those of the
    /// operating point ([`Group::accept`]).
    fn start_decisions(&self, t: f64, x: &[f64], dec: &mut Decisions) {
        let t = crate::api::held_time(self.time_held, t);
        for ln in self.shapes.iter().map(|sh| &sh.ln).filter(|ln| ln.nd > 0) {
            let mut cur = ln.cur.borrow_mut();
            let (inbuf, eo) = &mut *cur;
            for l in 0..ln.n {
                inbuf.clear();
                let vars = &ln.var_unk[l * ln.nv..(l + 1) * ln.nv];
                inbuf.extend(vars.iter().map(|&u| x[u as usize]));
                inbuf.extend(ln.pars.iter().map(|&p| par_value(p, t, self.temp)));
                if let Some(sx) = &ln.sx {
                    inbuf.extend_from_slice(&sx.sp[l * sx.ns..(l + 1) * sx.ns]);
                }
                let (vars, pars) = inbuf.split_at(ln.nv);
                ln.t0s[l].borrow_mut().eval(&ln.canons[l], vars, pars, eo);
                let ids = &ln.dec[l * ln.nd..(l + 1) * ln.nd];
                for ((&id, &b), &c) in ids.iter().zip(&eo.bits).zip(&eo.cross) {
                    dec.bits[id as usize] = b;
                    dec.cross[id as usize] = c;
                }
            }
        }
    }

    /// Stateful functions: the states of the accepted point from each lane's last evaluation
    /// (bstate). A shape not evaluated in this phase (the transient's `uic` start) is first
    /// evaluated at `x` with the OP forms, by the shared T0 code.
    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        let (kind, temp, ep) = (self.out, self.temp, self.trip_ep);
        for sh in &mut self.shapes {
            let ln = &mut sh.ln;
            let Some(sx) = &mut ln.sx else { continue };
            if !sx.evald {
                sx.set_spars(true, true, cx.t, cx.h, st.hist[0]);
                let xs: &[f64] = if self.step_class { &NO_X } else { x };
                ln.eval_ref(
                    kind,
                    xs,
                    crate::api::held_time(self.time_held, cx.t),
                    temp,
                    ep,
                );
                if let Some(sx) = &mut ln.sx {
                    sx.dirty.fill(true);
                }
            }
            let nd = ln.nd;
            let sx = ln.sx.as_mut().expect("stateful shape");
            for l in 0..ln.n {
                sx.accept_lane(
                    l,
                    &ln.canons[l],
                    &ln.bits[l * nd..(l + 1) * nd],
                    cx.t,
                    st.hist[0],
                    st.s0,
                );
            }
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        self.commits += 1;
        // trip cut: a new epoch; each lane keeps the committed point's
        // value lazily before its next load overwrites it (`trip_keep`; `accept` also runs on
        // candidates that the LTE rejects, `commit` only on the finally accepted point)
        self.trip_ep += 1;
        for sh in &mut self.shapes {
            if let Some(sx) = &mut sh.ln.sx {
                sx.commit();
            }
            sh.ln.edge_commit(cx.h);
        }
    }

    fn edge_arm(&mut self) -> bool {
        for ln in self.shapes.iter_mut().map(|sh| &mut sh.ln) {
            if ln.canons[0].steep() {
                ln.edge = Some(Default::default());
            }
        }
        self.shapes.iter().any(|sh| sh.ln.edge.is_some())
    }

    fn edges(&self, h: f64, sink: &mut dyn FnMut(JumpedEdge)) {
        for sh in &self.shapes {
            sh.ln.edges(self.out, h, sink);
        }
    }

    /// Trip cut: some lane's value at the candidate (its last load,
    /// the same bits in every tier) moved by more than its `tripdv` from the last committed
    /// point in a step longer than its `tripdt`. A shape whose smallest `tripdt` is `>= h` cannot
    /// cut (same predicate per lane), so it is skipped without a lane loop; the lane loop itself
    /// is branch-free (a NaN `facc`, no committed value yet, compares false as before). Only the
    /// shapes that can cut are visited (`trip_sh`).
    fn btrip_event(&self, cx: &StepCx, _x: &[f64], _st: &States) -> bool {
        let (h, ep) = (cx.h, self.trip_ep);
        self.trip_sh.iter().any(|&s| {
            let ln = &self.shapes[s as usize].ln;
            h > ln.trip_mindt
                && ln.valid
                && ln
                    .trip
                    .iter()
                    .zip(ln.f0.iter().zip(ln.facc.iter().zip(&ln.trip_ep)))
                    .fold(false, |c, (&[dv, dt], (&f, (&a, &e)))| {
                        // not evaluated since the commit: its value then is `f` itself
                        let a = if e == ep { a } else { f };
                        c | ((h > dt) & ((f - a).abs() > dv))
                    })
        })
    }

    fn btrip_mindt(&self) -> f64 {
        self.trip_sh.iter().fold(f64::INFINITY, |m, &s| {
            fs_spec::fmin(m, self.shapes[s as usize].ln.trip_mindt)
        })
    }

    /// The corners at known times, each once (as the sources' corners).
    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        if self.phase == Phase::DcOp || self.corners.is_empty() {
            return;
        }
        times_lazy(
            &self.corners,
            &mut self.corner_cur,
            cx.t,
            cx.bk_near(),
            sink,
        );
    }

    /// `delay`: `td/20` (bstate).
    fn max_step(&self, _cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        let mut m = f64::INFINITY;
        for sh in &self.shapes {
            if let Some(sx) = &sh.ln.sx {
                m = fs_spec::fmin(m, sx.max_step(st.s0, self.tstop));
            }
        }
        m
    }

    fn longest_delay(&self, st: &States) -> f64 {
        let s = self.shapes.iter().filter_map(|s| s.ln.sx.as_ref());
        s.fold(0.0, |a, sx| fs_spec::fmax(a, sx.longest_delay(st.s0)))
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for &inst in &self.zero_pow {
            sink(&Diagnostic {
                inst,
                key: crate::api::ZERO_POWER_SLOPE_KEY,
                count: 1,
                message: crate::api::ZERO_POWER_SLOPE_MSG,
            });
        }
        for &inst in &self.zero_lim {
            sink(&Diagnostic {
                inst,
                key: crate::api::ZERO_POWER_LIMIT_KEY,
                count: 1,
                message: crate::api::ZERO_POWER_LIMIT_MSG,
            });
        }
        for sh in &self.shapes {
            if let Some(sx) = &sh.ln.sx {
                if sx.floor_hits.get() > 0 {
                    sink(&Diagnostic {
                        inst: sh.ln.insts[0],
                        key: "lt:bfunc:delay:step-floor",
                        count: sx.floor_hits.get(),
                        message: "delay() step bound td/20 held at its floor (1e-12*tstop)",
                    });
                }
            }
        }
    }
}

impl DeviceKind for Behavioral {
    fn key(&self) -> &'static str {
        match self.out() {
            Out::V => "lt:elem:B:V",
            Out::I => "lt:elem:B:I",
            Out::R => "lt:elem:B:R",
        }
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == self.0
    }

    fn group_key(&self, ir: &fs_ir::Circuit, inst: InstId) -> u64 {
        match canon_of(ir, inst, self.param_key(), self.key()) {
            Ok(c) => c.shape_hash(),
            Err(_) => 0,
        }
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let out = self.out();
        let prefix = self.key();
        let mut shapes: Vec<(Vec<u64>, Vec<LaneInit>)> = Vec::new();
        let mut incidence = Vec::new();
        let mut step_class = None;
        let mut corners = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            // `IC=` is measured for I= only (B:V:ic, B:R:ic stay declined); trip cut
            // parameters: only on the forms the front end marks `btrip` (B V=/I=, E/G
            // VALUE=); R= keeps declining them (not probed)
            let known: &[&str] = if out == Out::I {
                &[
                    self.param_key(),
                    "value",
                    "nojacob",
                    "ic",
                    "btrip",
                    "tripdv",
                    "tripdt",
                ]
            } else if out == Out::R {
                &[self.param_key(), "value", "nojacob"]
            } else {
                &[
                    self.param_key(),
                    "value",
                    "nojacob",
                    "btrip",
                    "tripdv",
                    "tripdt",
                ]
            };
            params::check_known(&inst, i, known, prefix)?;
            let ic = params::opt_num(&inst, i, "ic", prefix)?;
            if ic.is_some_and(|v| !v.is_finite()) {
                return Err(Decline::new(
                    format!("{prefix}:ic:nonfinite"),
                    Some(i),
                    "IC= of a B source is not finite",
                ));
            }
            let trip = trip_params(&inst, i, out, prefix)?;
            let nojac = params::get(&inst.params, "nojacob").is_some();
            if nojac && out == Out::R {
                return Err(Decline::new(
                    format!("{prefix}:nojacob"),
                    Some(i),
                    "NoJacob on an R= source is not probed",
                ));
            }
            if inst.m != 1.0 {
                return Err(Decline::new(
                    format!("{prefix}:m"),
                    Some(i),
                    "m on a B source",
                ));
            }
            let canon = canon_of(cx.circuit(), i, self.param_key(), prefix)?;
            if canon.pars.contains(&Leaf::Time) {
                let (own, root) = expr_of(cx.circuit(), i, self.param_key(), prefix)?;
                let pool = own.as_ref().unwrap_or(&cx.circuit().exprs);
                corners.extend(crate::timetable::corners(pool, root));
            }
            let mut var_unk = Vec::new();
            for v in &canon.vars {
                var_unk.push(match v {
                    Leaf::V(u) | Leaf::Branch(u) => *u,
                    _ => {
                        return Err(Decline::new(
                            format!("{prefix}:leaf"),
                            Some(i),
                            "unsupported leaf in a B source",
                        ));
                    }
                });
            }
            let pars = canon
                .pars
                .iter()
                .map(|l| match l {
                    Leaf::Time => Par::Time,
                    Leaf::Temp => Par::Temp,
                    _ => Par::Zero,
                })
                .collect();
            let (p, n) = (inst.terminals[0], inst.terminals[1]);
            if out == Out::R && p == fs_ir::GROUND && n == fs_ir::GROUND {
                return Err(Decline::new(
                    format!("{prefix}:shorted"),
                    Some(i),
                    "R= between ground and ground",
                ));
            }
            let mut ctrl = var_unk.clone();
            let mut pn = (None, None);
            if out == Out::R {
                for (slot, u) in [(0, p), (1, n)] {
                    if u == fs_ir::GROUND {
                        continue;
                    }
                    let k = match ctrl.iter().position(|&c| c == u) {
                        Some(k) => k,
                        None => {
                            ctrl.push(u);
                            ctrl.len() - 1
                        }
                    };
                    if slot == 0 {
                        pn.0 = Some(k);
                    } else {
                        pn.1 = Some(k);
                    }
                }
            }
            // conductance term per controlling unknown (p takes precedence, as written)
            let gv = (0..ctrl.len())
                .map(|j| {
                    if Some(j) == pn.0 {
                        1
                    } else if Some(j) == pn.1 {
                        2
                    } else {
                        0
                    }
                })
                .collect();
            let is_step = ctrl.is_empty();
            if *step_class.get_or_insert(is_step) != is_step {
                return Err(Decline::new(
                    format!("{prefix}:group"),
                    Some(i),
                    "mixed group",
                ));
            }
            let class = if is_step { Class::Step } else { Class::Iter };
            let mut cells = Vec::new();
            match out {
                Out::V => {
                    let b = inst.branch.ok_or_else(|| {
                        Decline::new(format!("{prefix}:branch"), Some(i), "no branch unknown")
                    })?;
                    incidence.push(cx.matrix(i, p, b, Class::Const));
                    incidence.push(cx.matrix(i, n, b, Class::Const));
                    incidence.push(cx.matrix(i, b, p, Class::Const));
                    incidence.push(cx.matrix(i, b, n, Class::Const));
                    for &u in &ctrl {
                        cells.push(cx.matrix(i, b, u, class));
                    }
                    cells.push(cx.rhs(i, b, class));
                }
                Out::I | Out::R => {
                    for &u in &ctrl {
                        cells.push(cx.matrix(i, p, u, class));
                    }
                    for &u in &ctrl {
                        cells.push(cx.matrix(i, n, u, class));
                    }
                    cells.push(cx.rhs(i, p, class));
                    cells.push(cx.rhs(i, n, class));
                }
            }
            // condition-only comparisons are crossing-only (G4): their `if` restarts
            let dec = canon
                .condition_only()
                .into_iter()
                .zip(canon.locatable())
                .map(|(c, loc)| {
                    let d = if c {
                        cx.crossing(i)
                    } else {
                        cx.behavioral_decision(i)
                    };
                    if loc {
                        cx.locate(d);
                    }
                    d
                })
                .collect();
            // stateful functions: the lane's states (bstate)
            let nst = states_per_lane(&canon);
            let sbase = if nst > 0 { cx.states(i, nst) } else { 0 };
            let key = canon.shape_key();
            let lane = LaneInit {
                inst: i,
                canon,
                var_unk,
                pars,
                ctrl,
                gv,
                terms: [p, n],
                cells,
                dec,
                nojac,
                ic,
                sbase,
                trip,
            };
            match shapes.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(lane),
                None => shapes.push((key, vec![lane])),
            }
        }
        #[cfg(feature = "jit")]
        let policy = jit::policy();
        #[cfg(feature = "jit")]
        let cache = jit::cache_of(&cx.caches());
        let shapes: Vec<Shape> = shapes
            .into_iter()
            .map(|(_, lanes)| {
                let sh = Shape::new(lanes);
                #[cfg(feature = "jit")]
                let sh = Shape {
                    jit: jit::Slot::new(&sh.prog, sh.vm.capacity(), policy, &cache),
                    ..sh
                };
                sh
            })
            .collect();
        corners.sort_by(f64::total_cmp);
        corners.dedup();
        let nojac_any = shapes.iter().any(|sh| sh.ln.nojac.iter().any(|&b| b));
        let (ss, ss_ac) = small_signal_plan(cx.circuit(), &shapes, out, self.param_key(), prefix)?;
        let trip_sh = (0..shapes.len() as u32)
            .filter(|&s| shapes[s as usize].ln.trip_any)
            .collect();
        Ok(Some(Box::new(BGroup {
            trip_sh,
            trip_ep: 1,
            ss,
            ss_ac,
            nojac_any,
            evald: (0, 0),
            out,
            shapes,
            incidence,
            step_class: step_class.unwrap_or(false),
            tier: Tier::Fast,
            temp: cx.run().temp,
            corners,
            corner_cur: BreakCursor::default(),
            time_held: false,
            phase: Phase::DcOp,
            commits: 0,
            tstop: cx.run().tstop,
            zero_pow: Vec::new(),
            zero_lim: Vec::new(),
        })))
    }
}

/// The small-signal lanes (bsmall) of a group, and the `.tf`/`.ac`/`.noise` declines of the
/// stateful functions:
///
/// - `.tf` with a stateful call inside an `if`, or a `delay` whose delay is not a constant
///   (anywhere in the deck's B sources): LTspice's fatal "Unsupported mixture of time dependent
///   and arbitrary behavior" (probes `bp_mix_m10`, `bp_mix_m20`, `bp_tf_v`; `bp_tf_s`,
///   `bp_tf_t`): `lt:tf:bfunc:mixture`;
/// - `.tf` with an `idt`/`sdt` in the small signal at the OP: its DC gain `1/(j0)` is LTspice's
///   NaN in every output that depends on it (`tg_bfunc_tf_c`, `bp_tf_x`), finite in the others
///   (`bp_tf_u`, `tg_bfunc_tf_b`): the lane's rows are [`Group::tf_undefined`]. `ddt` (0) and
///   `delay` (1) are the DC Jacobian (`tg_bfunc_tf_b`, `tg_bfunc_tf_d`, `bp_tf_w`, `bp_tf_z`);
/// - `.ac`/`.noise` with `NoJacob` on a lane with stateful calls (not probed):
///   `lt:ac:bfunc:nojacob`.
fn small_signal_plan(
    ir: &fs_ir::Circuit,
    shapes: &[Shape],
    out: Out,
    key: &str,
    prefix: &str,
) -> Result<(Vec<SsLane>, bool), Decline> {
    let ac = ir.analyses.iter().any(|a| {
        matches!(
            a,
            fs_ir::Analysis::Ac { .. } | fs_ir::Analysis::Noise { .. }
        )
    });
    let tf = ir
        .analyses
        .iter()
        .any(|a| matches!(a, fs_ir::Analysis::Tf { .. }));
    let mut ss = Vec::new();
    if !ac && !tf {
        return Ok((ss, ac));
    }
    for (si, sh) in shapes.iter().enumerate() {
        let ln = &sh.ln;
        if ln.sx.is_none() {
            continue;
        }
        for l in 0..ln.n {
            let i = ln.insts[l];
            let (own, root) = expr_of(ir, i, key, prefix)?;
            let pool = own.as_ref().unwrap_or(&ir.exprs);
            if tf {
                if let Some((k, m)) = tf_stateful(pool, root) {
                    return Err(Decline::new(k, Some(i), m));
                }
            }
            if ln.nv == 0 {
                continue;
            }
            if ln.nojac[l] {
                return Err(Decline::new(
                    "lt:ac:bfunc:nojacob",
                    Some(i),
                    "NoJacob on a behavioral source with ddt/idt/delay in .ac/.noise/.tf is not probed",
                ));
            }
            let canon = Canon::for_ac(pool, &[root])
                .map_err(|u| Decline::new(u.key, Some(i), u.message))?;
            let st = &ln.canons[l];
            if canon.vars != st.vars || canon.pars != st.pars || canon.n_spars != st.n_spars {
                return Err(Decline::new(
                    "lt:bfunc:ac:internal",
                    Some(i),
                    "small-signal canon differs from the state canon",
                ));
            }
            let nv = ln.nv;
            let nc = (ln.ctrl_beg[l + 1] - ln.ctrl_beg[l]) as usize;
            let c = &ln.cells[ln.cell_beg[l] as usize..ln.cell_beg[l + 1] as usize];
            let cells = (0..nv)
                .map(|j| match out {
                    Out::V => (c[j], 0),
                    Out::I => (c[j], c[nv + j]),
                    Out::R => (c[j], c[nc + j]),
                })
                .collect();
            let inst = &ir.instances[i as usize];
            let rows = match out {
                Out::V => vec![inst.branch.unwrap_or(fs_ir::GROUND)],
                Out::I | Out::R => vec![inst.terminals[0], inst.terminals[1]],
            };
            ss.push(SsLane::new(si, l, i, canon, cells, rows));
        }
    }
    Ok((ss, ac))
}

/// `.tf` decline of a B-source expression (see `small_signal_plan`): a stateful call under an
/// `if`, a `delay` with a non-constant delay.
fn tf_stateful(pool: &ExprPool, root: u32) -> Option<(&'static str, &'static str)> {
    fn walk(
        pool: &ExprPool,
        id: u32,
        under_if: bool,
        seen: &mut std::collections::HashSet<(u32, bool)>,
    ) -> Option<(&'static str, &'static str)> {
        if !seen.insert((id, under_if)) {
            return None;
        }
        let ExprNode::Op(op, args) = pool.get(id) else {
            return None;
        };
        let stateful = matches!(op, fs_ir::Op::Ddt | fs_ir::Op::Sdt | fs_ir::Op::Delay);
        let var_td = *op == fs_ir::Op::Delay
            && args
                .get(1)
                .is_some_and(|&t| !matches!(pool.get(t), ExprNode::Const(_)));
        if (stateful && under_if) || var_td {
            return Some((
                "lt:tf:bfunc:mixture",
                "ddt/idt/delay inside an if, or a delay with a variable delay, in a .tf (LTspice: \"Unsupported mixture of time dependent and arbitrary behavior\")",
            ));
        }
        let inner = under_if || *op == fs_ir::Op::If;
        for &a in args.clone().iter() {
            if let Some(r) = walk(pool, a, inner, seen) {
                return Some(r);
            }
        }
        None
    }
    walk(pool, root, false, &mut std::collections::HashSet::new())
}

/// One instance as planned (before the shape's flat arrays are built).
/// Trip cut parameters `[tripdv, tripdt]` of a V=/I= lane: the
/// LTspice 17.2.4 defaults (`TRIPDV`, `TRIPDT`) or the given values on a source the front end
/// marked `btrip` (B V=/I=, E/G VALUE=, E/G TABLE {x}=, E/G and F/H POLY); `[_, +inf]` (no
/// cut) on any other lane. Unprobed values (not positive and finite) and the parameters on an
/// unmarked form decline.
fn trip_params(
    inst: &fs_ir::Instance,
    i: InstId,
    out: Out,
    prefix: &str,
) -> Result<[f64; 2], Decline> {
    let none = [f64::INFINITY, f64::INFINITY];
    if out == Out::R {
        return Ok(none);
    }
    let marked = params::get(&inst.params, "btrip").is_some();
    let dv = params::opt_num(inst, i, "tripdv", prefix)?;
    let dt = params::opt_num(inst, i, "tripdt", prefix)?;
    if !marked {
        if dv.is_some() || dt.is_some() {
            return Err(Decline::new(
                format!("{prefix}:tripdv:form"),
                Some(i),
                "tripdv/tripdt on a source form whose trip rule is not probed",
            ));
        }
        return Ok(none);
    }
    let dv = dv.unwrap_or(fs_spec::defaults::TRIPDV.value);
    let dt = dt.unwrap_or(fs_spec::defaults::TRIPDT.value);
    for (k, v) in [("tripdv", dv), ("tripdt", dt)] {
        if !(v.is_finite() && v > 0.0) {
            return Err(Decline::new(
                format!("{prefix}:{k}:range"),
                Some(i),
                format!("{k}={v} on {} is not probed", inst.name),
            ));
        }
    }
    Ok([dv, dt])
}

struct LaneInit {
    inst: InstId,
    canon: Canon,
    var_unk: Vec<UnknownId>,
    pars: Vec<Par>,
    ctrl: Vec<UnknownId>,
    gv: Vec<u8>,
    terms: [UnknownId; 2],
    cells: Vec<CellId>,
    dec: Vec<DecisionId>,
    nojac: bool,
    /// `IC=` (I= only).
    ic: Option<f64>,
    /// First state slot (stateful functions; 0 without).
    sbase: StateId,
    /// Trip cut `[tripdv, tripdt]` (`tripdt` +inf: none).
    trip: [f64; 2],
}

impl Shape {
    fn new(lanes: Vec<LaneInit>) -> Shape {
        let c0 = &lanes[0].canon;
        let prog = Program::compile(c0);
        let refs: Vec<&[f64]> = lanes.iter().map(|l| l.canon.consts.as_slice()).collect();
        let consts = Consts::new(&prog, &refs);
        let n = lanes.len();
        let vm = Vm::with_consts(&prog, n, &consts);
        let (nv, nd) = (c0.n_vars(), c0.decisions.len());
        let has_dr = (0..nv)
            .map(|j| c0.deps[c0.roots[0] as usize].contains(&(j as u16)))
            .collect();
        let pars = lanes[0].pars.clone();
        let np = pars.len();
        let mut ln = Lanes {
            n,
            nojac_any: false,
            nv,
            nd,
            insts: Vec::with_capacity(n),
            canons: Vec::with_capacity(n),
            t0s: Vec::with_capacity(n),
            var_unk: Vec::with_capacity(n * nv),
            pars,
            terms: Vec::with_capacity(n),
            ctrl_beg: vec![0],
            ctrl: Vec::new(),
            gv: Vec::new(),
            has_dr,
            nojac: Vec::with_capacity(n),
            cell_beg: vec![0],
            cells: Vec::new(),
            stamp: Vec::new(),
            dec: Vec::with_capacity(n * nd),
            bits: vec![false; n * nd],
            cross: vec![0.0; n * nd],
            f0: vec![0.0; n],
            j0: vec![0.0; n * nv],
            last_x: vec![0.0; n * nv],
            last_terms: vec![[0; 2]; n],
            x0: vec![0.0; n * nv],
            x0_terms: vec![[0; 2]; n],
            lin_valid: false,
            chk: None,
            chk_bad: Vec::new(),
            last_par: vec![0; np],
            k: 1.0,
            last_k: 1f64.to_bits(),
            vm_par: vec![0; np],
            vm_par_ok: false,
            valid: false,
            synced: false,
            err: vec![false; n],
            n_err: 0,
            active: Vec::with_capacity(n),
            lay_v: false,
            lay_i: false,
            crhs: vec![0.0; n],
            cerr: vec![false; n],
            czero: vec![false; n],
            tans: vec![0.0; nv],
            dbuf: Vec::new(),
            inbuf: Vec::with_capacity(nv + c0.n_pars()),
            eo: EvalOut::default(),
            cur: RefCell::new((Vec::with_capacity(nv + c0.n_pars()), EvalOut::default())),
            sx: None,
            ic: Vec::with_capacity(n),
            ic_any: false,
            ic_on: false,
            trip: Vec::with_capacity(n),
            trip_any: false,
            trip_mindt: f64::INFINITY,
            facc: vec![f64::NAN; n],
            edge: None,
            trip_ep: vec![0; n],
        };
        let mut max_nc = 0;
        let sbases: Vec<StateId> = lanes.iter().map(|l| l.sbase).collect();
        for l in lanes {
            debug_assert_eq!(l.var_unk.len(), nv);
            ln.insts.push(l.inst);
            ln.t0s.push(RefCell::new(T0::new(&l.canon)));
            ln.canons.push(l.canon);
            ln.var_unk.extend_from_slice(&l.var_unk);
            ln.terms.push(l.terms);
            max_nc = max_nc.max(l.ctrl.len());
            ln.ctrl.extend_from_slice(&l.ctrl);
            ln.gv.extend_from_slice(&l.gv);
            ln.ctrl_beg.push(ln.ctrl.len() as u32);
            ln.cells.extend_from_slice(&l.cells);
            ln.cell_beg.push(ln.cells.len() as u32);
            ln.dec.extend_from_slice(&l.dec);
            ln.nojac.push(l.nojac);
            ln.ic.push(l.ic.unwrap_or(f64::NAN));
            ln.trip.push(l.trip);
        }
        ln.nojac_any = ln.nojac.iter().any(|&b| b);
        ln.ic_any = ln.ic.iter().any(|v| !v.is_nan());
        // the group starts in DCOP (`BGroup::phase`); `begin_phase` sets it per phase
        ln.ic_on = ln.ic_any;
        ln.trip_mindt = ln
            .trip
            .iter()
            .fold(f64::INFINITY, |m, t| fs_spec::fmin(m, t[1]));
        ln.trip_any = ln.trip_mindt < f64::INFINITY;
        ln.stamp = vec![0.0; ln.cells.len()];
        ln.dbuf = vec![0.0; max_nc];
        let uniform = |stride: usize| {
            (0..=n)
                .all(|l| ln.ctrl_beg[l] as usize == l * nv && ln.cell_beg[l] as usize == l * stride)
        };
        ln.lay_v = uniform(nv + 1);
        ln.lay_i = uniform(2 * nv + 2);
        if !ln.canons[0].calls.is_empty() {
            let refs: Vec<&Canon> = ln.canons.iter().collect();
            ln.sx = Some(StateX::new(&refs, sbases));
        }
        let dplan = vm.dec_plan(&prog);
        Shape {
            prog,
            consts,
            vm,
            dplan,
            #[cfg(feature = "jit")]
            jit: jit::Slot::off(),
            ln,
        }
    }
}

/// May the expression JIT compile on a background thread? Default yes (a single-deck run
/// normally has idle cores, so the compile costs no wall time). Callers that keep every core
/// busy (fs-cli `--jobs` > 1, its worker processes, `FASTSPICE_MT_THREADS` > 1) set `false`: the
/// compile then runs on the evaluating thread (same decision, same bits) instead of stealing a
/// worker's core.
/// Performance only: results are the same either way.
pub fn set_expr_jit_background(on: bool) {
    #[cfg(feature = "jit")]
    jit::BACKGROUND.store(on, std::sync::atomic::Ordering::Relaxed);
    #[cfg(not(feature = "jit"))]
    let _ = on;
}

/// The expression-JIT cache for [`crate::api::DevCaches::new`] (none without feature `jit`).
pub(crate) fn new_expr_cache() -> Option<std::sync::Arc<dyn std::any::Any + Send + Sync>> {
    #[cfg(feature = "jit")]
    {
        Some(std::sync::Arc::new(fs_exprjit::Cache::new(4096)))
    }
    #[cfg(not(feature = "jit"))]
    {
        None
    }
}

/// T2 (fs-exprjit) for one shape. Default (tiered): the shape runs on the VM until
/// `fs_exprjit::policy::decide` (evaluation and lane counts against the modelled compile cost)
/// says the run pays for a compile; the program is then compiled on the cache's background
/// thread and runs on T2 from the first evaluation after the code is ready (no trial: the model
/// decided), or, when [`set_expr_jit_background`] is off, compiled on the evaluating thread and
/// used from the next evaluation. Code compiled earlier in the job (the `Sim`'s cache,
/// [`crate::api::PlanCx::caches`]: `.step` points, other analyses) attaches at plan time. VM and
/// T2 are bitwise equal, so the switch point never changes a result. Every switch happens at an
/// evaluation boundary. Any compile error keeps the VM.
///
/// `FS_EXPR_JIT=off` disables T2; `FS_EXPR_JIT=sync` compiles every shape at plan time and uses
/// T2 from the first evaluation (tests and check-mode runs of the T2 path; `sync-speed`: the
/// same with Cranelift's optimizer); `FS_EXPR_JIT=tiered` / `tiered-bg` force the synchronous /
/// background compile of the tiered policy; `FS_EXPR_JIT=background`: the older policy
/// (cost model with payback 1, background compile, then a live timed A/B trial keeps T2 only
/// if it is faster).
#[cfg(feature = "jit")]
mod jit {
    use std::sync::Arc;
    use std::time::Instant;

    use fs_expr::t1::TableScratch;
    use fs_expr::{Consts, Program, Vm};
    use fs_exprjit::{Cache, ExprJit, Options, Pending, cost::Model};

    use crate::api::DevCaches;

    /// The `Sim`'s expression cache, or a private one when the planner lends none (tests, the
    /// S1 planning pass whose groups never evaluate).
    pub(super) fn cache_of(c: &DevCaches) -> Arc<Cache> {
        c.expr
            .clone()
            .and_then(|a| a.downcast::<Cache>().ok())
            .unwrap_or_else(|| Arc::new(Cache::new(4096)))
    }

    /// [`super::set_expr_jit_background`].
    pub(super) static BACKGROUND: std::sync::atomic::AtomicBool =
        std::sync::atomic::AtomicBool::new(true);

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) enum Policy {
        Off,
        /// Background compile plus timed trial (`FS_EXPR_JIT=background`).
        Background,
        Sync(Options),
        /// Tiered, decided by counts, compiled on the evaluating thread (`FS_EXPR_JIT=tiered`;
        /// the default when [`BACKGROUND`] is off).
        Quick,
        /// Tiered, decided by counts, compiled on the cache's background thread and attached
        /// when ready (`FS_EXPR_JIT=tiered-bg`; the default when [`BACKGROUND`] is on).
        QuickBg,
    }

    #[cfg(test)]
    thread_local! {
        /// Tests: the policy for groups planned on this thread (instead of `FS_EXPR_JIT`).
        pub(super) static FORCE: std::cell::Cell<Option<Policy>> = const { std::cell::Cell::new(None) };
        /// Tests of `Policy::Quick`: decide every 8 evaluations and always compile.
        pub(super) static QUICK_TEST: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Tests: quick compiles attached on this thread.
        pub(super) static QUICK_SWITCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// `Policy::Quick` decision for a shape at `evals` evaluations.
    fn quick_decide(evals: u64, lane_evals: u64, ins: usize, bg: bool) -> bool {
        #[cfg(test)]
        if QUICK_TEST.with(|f| f.get()) {
            return evals % 8 == 0;
        }
        fs_exprjit::policy::decide(evals, lane_evals, ins, bg)
    }

    pub(super) fn policy() -> Policy {
        #[cfg(test)]
        if let Some(p) = FORCE.with(|f| f.get()) {
            return p;
        }
        match std::env::var("FS_EXPR_JIT").as_deref() {
            Ok("off") | Ok("0") => Policy::Off,
            Ok("sync") => Policy::Sync(Options::default()),
            Ok("sync-speed") => Policy::Sync(Options {
                speed: true,
                ..Options::default()
            }),
            Ok("background") => Policy::Background,
            Ok("tiered") | Ok("batch") => Policy::Quick,
            Ok("tiered-bg") => Policy::QuickBg,
            // unset, `auto` and anything else
            _ if BACKGROUND.load(std::sync::atomic::Ordering::Relaxed) => Policy::QuickBg,
            _ => Policy::Quick,
        }
    }

    /// Evaluations per tier in the A/B trial (alternating; the clock ticks at 24 MHz, so many
    /// short evaluations are summed).
    const TRIAL: u32 = 256;
    /// Trial samples above this (a preempted evaluation) are ignored.
    const OUTLIER_NS: u64 = 200_000;
    /// T2 must take at most this fraction of the VM's time per lane.
    const KEEP: f64 = 0.9;

    enum State {
        Vm {
            evals: u64,
            lane_evals: u64,
        },
        Pending(Pending),
        Trial {
            j: Arc<ExprJit>,
            k: u32,
            /// (ns, lanes) per tier: [VM, T2].
            acc: [(u64, u64); 2],
        },
        Ready(Arc<ExprJit>),
        Off,
    }

    pub(super) struct Slot {
        state: State,
        sc: TableScratch,
        cache: Option<Arc<Cache>>,
        /// `Policy::Quick`: decide by `fs_exprjit::policy`, compile on this thread.
        quick: bool,
        /// `Policy::QuickBg`: as `quick`, but compile on the cache's thread, attach when ready.
        bg: bool,
    }

    impl Slot {
        pub(super) fn off() -> Slot {
            Slot {
                state: State::Off,
                sc: TableScratch::default(),
                cache: None,
                quick: false,
                bg: false,
            }
        }

        /// `cap`: capacity of the VM the slot will run with.
        pub(super) fn new(p: &Program, cap: usize, policy: Policy, cache: &Arc<Cache>) -> Slot {
            let state = match policy {
                Policy::Off => State::Off,
                // code compiled earlier in this job (.step points, other analyses): attach now
                Policy::Quick | Policy::QuickBg => {
                    match cache.get(p, &fs_exprjit::batch::quick_options().for_cap(cap)) {
                        Some(j) if j.matches(p) => State::Ready(j),
                        _ => State::Vm {
                            evals: 0,
                            lane_evals: 0,
                        },
                    }
                }
                Policy::Background => State::Vm {
                    evals: 0,
                    lane_evals: 0,
                },
                Policy::Sync(o) => match cache.get_or_compile(p, &o.for_cap(cap)) {
                    Ok(j) if j.matches(p) => State::Ready(j),
                    _ => State::Off,
                },
            };
            Slot {
                state,
                sc: TableScratch::default(),
                cache: Some(cache.clone()),
                quick: matches!(policy, Policy::Quick | Policy::QuickBg),
                bg: policy == Policy::QuickBg,
            }
        }

        /// Evaluate `lanes` (slots `0..lanes.len()`, inputs set) on the VM or T2.
        pub(super) fn run(&mut self, vm: &mut Vm, p: &Program, c: &Consts, lanes: &[u32]) {
            if let State::Pending(w) = &mut self.state {
                let r = w.poll();
                // tests of the tiered background path: attach at the first evaluation after
                // the decision (deterministic switch point)
                #[cfg(test)]
                let r = match r {
                    None if QUICK_TEST.with(|f| f.get()) => loop {
                        if let Some(r) = w.poll() {
                            break Some(r);
                        }
                        std::thread::yield_now();
                    },
                    r => r,
                };
                match r {
                    None => {}
                    // the tiered policy's model already decided: no trial
                    Some(Ok(j)) if j.matches(p) && self.quick => {
                        #[cfg(test)]
                        QUICK_SWITCHES.with(|f| f.set(f.get() + 1));
                        self.state = State::Ready(j)
                    }
                    Some(Ok(j)) if j.matches(p) => {
                        self.state = State::Trial {
                            j,
                            k: 0,
                            acc: [(0, 0); 2],
                        }
                    }
                    // compile error or foreign code: the VM for good
                    Some(_) => self.state = State::Off,
                }
            }
            match &mut self.state {
                State::Ready(j) => j.run_lanes(vm, p, c, lanes, &mut self.sc),
                State::Trial { j, k, acc } => {
                    let t2 = *k % 2 == 1;
                    let t = Instant::now();
                    if t2 {
                        j.run_lanes(vm, p, c, lanes, &mut self.sc);
                    } else {
                        vm.run_lanes(p, c, lanes);
                    }
                    let ns = t.elapsed().as_nanos() as u64;
                    if ns <= OUTLIER_NS {
                        let a = &mut acc[t2 as usize];
                        a.0 += ns;
                        a.1 += lanes.len() as u64;
                    }
                    *k += 1;
                    if *k >= 2 * TRIAL {
                        let per = |x: (u64, u64)| x.0 as f64 / x.1 as f64;
                        let keep =
                            acc[0].1 > 0 && acc[1].1 > 0 && per(acc[1]) <= KEEP * per(acc[0]);
                        self.state = if keep {
                            State::Ready(j.clone())
                        } else {
                            State::Off
                        };
                    }
                }
                State::Vm { evals, lane_evals } => {
                    vm.run_lanes(p, c, lanes);
                    *evals += 1;
                    *lane_evals += lanes.len() as u64;
                    let cap = vm.capacity();
                    // re-decide every 64 evaluations (cheap)
                    if self.quick {
                        if self.bg && quick_decide(*evals, *lane_evals, p.len(), true) {
                            self.state = match &self.cache {
                                Some(c) => State::Pending(c.compile_background(
                                    p,
                                    fs_exprjit::batch::quick_options().for_cap(cap),
                                )),
                                None => State::Off,
                            };
                        } else if !self.bg && quick_decide(*evals, *lane_evals, p.len(), false) {
                            // on this thread (single-core metric); the result is the same
                            // bits as the VM, so the switch point never changes a result
                            self.state = match fs_exprjit::batch::compile_quick(p, cap) {
                                Ok(j) if j.matches(p) => {
                                    if let Some(c) = &self.cache {
                                        c.insert(j.clone());
                                    }
                                    #[cfg(test)]
                                    QUICK_SWITCHES.with(|f| f.set(f.get() + 1));
                                    State::Ready(j)
                                }
                                _ => State::Off,
                            };
                        }
                    } else if *evals % 64 == 0
                        && Model::current().worth_compiling(*evals, *lane_evals, p.len(), 1.0)
                    {
                        self.state = match &self.cache {
                            Some(c) => State::Pending(
                                c.compile_background(p, Options::default().for_cap(cap)),
                            ),
                            None => State::Off,
                        };
                    }
                }
                State::Pending(_) | State::Off => vm.run_lanes(p, c, lanes),
            }
        }

        /// The tier in use: 0 VM, 1 trial, 2 T2 (reports and tests).
        #[allow(dead_code)]
        pub(super) fn tier(&self) -> u8 {
            match self.state {
                State::Trial { .. } => 1,
                State::Ready(_) => 2,
                _ => 0,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use fs_expr::testgen::{Rng, random_case, value};
    use fs_ir::{
        Circuit, ExprId, ExprNode, ExprPool, InstFlags, InstKind, Instance, Method, Param, Unknown,
        UnknownKind, Value,
    };

    use crate::api::{
        Class, Decisions, Group, Init, IterCx, Mode, Phase, PhaseCx, States, StepCx, Tier,
    };
    use crate::testkit::{MockPlan, default_run, plan_all};

    /// Copy `root` of `pool` into `dst` (all nodes, index order), constants through `k`.
    fn copy(
        pool: &ExprPool,
        root: ExprId,
        dst: &mut ExprPool,
        k: &mut dyn FnMut(f64) -> f64,
    ) -> ExprId {
        let off = dst.nodes.len() as ExprId;
        for n in &pool.nodes {
            dst.push(match n {
                ExprNode::Const(v) => ExprNode::Const(k(*v)),
                ExprNode::Leaf(l) => ExprNode::Leaf(*l),
                ExprNode::Op(op, a) => ExprNode::Op(*op, a.iter().map(|&x| x + off).collect()),
            });
        }
        root + off
    }

    /// Random B sources: shapes from fs-expr's generator (full op set, domain edges), 1–4
    /// instances per shape with uniform and varying constants, V=/I=/R=.
    fn circuit(r: &mut Rng) -> Circuit {
        let mut c = Circuit {
            temp: 27.0,
            ..Default::default()
        };
        let mut unk = |name: String, kind| {
            c.unknowns.push(Unknown {
                name: name.into(),
                kind,
            });
        };
        unk("0".into(), UnknownKind::Ground);
        for k in 1..=6 {
            unk(format!("n{k}"), UnknownKind::Node);
        }
        // the generator's Branch(7)
        unk("i(x)".into(), UnknownKind::Branch);
        let mut insts = Vec::new();
        for s in 0..10 {
            let (pool, roots) = random_case(r);
            let kind = match r.below(3) {
                0 => InstKind::BehavioralV,
                1 => InstKind::BehavioralI,
                _ => InstKind::BehavioralR,
            };
            let copies = 1 + r.below(4);
            let vary: Vec<bool> = pool.nodes.iter().map(|_| r.below(2) == 0).collect();
            for k in 0..copies {
                let mut ci = 0;
                let mut f = |v: f64| {
                    let changed = k > 0 && vary[ci % vary.len()];
                    ci += 1;
                    if changed {
                        // keep integer exponents integer-ish so most copies share the shape
                        v + 1.0
                    } else {
                        v
                    }
                };
                let e = copy(&pool, roots[0], &mut c.exprs, &mut f);
                let (p, n) = loop {
                    let (p, n) = (r.below(7) as u32, r.below(7) as u32);
                    if p != n {
                        break (p, n);
                    }
                };
                let key = match kind {
                    InstKind::BehavioralV => "v",
                    InstKind::BehavioralI => "i",
                    _ => "r",
                };
                insts.push(Instance {
                    name: format!("b{s}_{k}").into(),
                    kind,
                    terminals: vec![p, n],
                    branch: None,
                    model: None,
                    params: vec![Param {
                        key: key.into(),
                        value: Value::Expr(e),
                    }],
                    controls: Vec::new(),
                    source: None,
                    laplace: None,
                    m: 1.0,
                    temp: None,
                    flags: InstFlags::default(),
                    loc: None,
                });
            }
        }
        for inst in &mut insts {
            if inst.kind == InstKind::BehavioralV {
                c.unknowns.push(Unknown {
                    name: format!("i({})", inst.name).into(),
                    kind: UnknownKind::Branch,
                });
                inst.branch = Some(c.unknowns.len() as u32 - 1);
            }
        }
        c.instances = insts;
        c.validate().unwrap();
        c
    }

    struct Sim {
        plan: MockPlan,
        groups: Vec<Box<dyn Group>>,
        s: Vec<f64>,
        /// The ITER cell and decision arrays, kept between loads as the core keeps them (api.rs
        /// exact-skip contract: a skipped lane leaves its cells and decisions untouched).
        out: Vec<f64>,
        bits: Vec<bool>,
        cross: Vec<f64>,
    }

    fn sim(c: &Circuit, tier: Tier) -> Sim {
        let (plan, mut groups) = plan_all(c.clone(), default_run()).unwrap();
        for g in &mut groups {
            g.begin_phase(&PhaseCx {
                phase: Phase::Tran,
                tier,
                run: default_run(),
            });
        }
        let n = plan.n_states as usize;
        Sim {
            plan,
            groups,
            s: vec![0.0; n],
            out: Vec::new(),
            bits: Vec::new(),
            cross: Vec::new(),
        }
    }

    type IterOut = (
        Vec<f64>,
        Vec<bool>,
        Vec<f64>,
        Vec<Option<(u32, &'static str)>>,
    );

    fn same(a: &[f64], b: &[f64]) -> bool {
        a.len() == b.len()
            && a.iter()
                .zip(b)
                .all(|(x, y)| x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan()))
    }

    fn step(sim: &mut Sim, cx: &StepCx) -> Vec<f64> {
        let mut out = vec![0.0; sim.plan.n_cells(Class::Step)];
        let h = sim.s.clone();
        for g in &mut sim.groups {
            let mut st = States {
                s0: &mut sim.s,
                hist: [&h, &h, &h],
            };
            g.eval_step(cx, &mut st, &mut out);
        }
        out
    }

    fn iter(sim: &mut Sim, tier: Tier, cx: &IterCx, x: &[f64]) -> IterOut {
        let nd = sim.plan.n_decisions as usize;
        if sim.out.is_empty() {
            sim.out = vec![0.0; sim.plan.n_cells(Class::Iter)];
            (sim.bits, sim.cross) = (vec![false; nd], vec![0.0; nd]);
        }
        let (out, bits, cross) = (&mut sim.out, &mut sim.bits, &mut sim.cross);
        let h = sim.s.clone();
        let mut errs = Vec::new();
        for g in &mut sim.groups {
            let mut st = States {
                s0: &mut sim.s,
                hist: [&h, &h, &h],
            };
            let mut dec = Decisions {
                bits: &mut *bits,
                cross: &mut *cross,
            };
            errs.push(
                g.eval_iter(tier, cx, x, &mut st, &mut *out, &mut dec)
                    .err()
                    .map(|e| (e.inst, e.what)),
            );
        }
        (out.clone(), bits.clone(), cross.clone(), errs)
    }

    /// The fast tier (VM, and T2 with feature `jit`) ≡ T0 per iteration: ITER and STEP cells,
    /// decision bits and crossing values, evaluation errors; with exact skipping (partial input
    /// changes), parameter (time) changes and non-FLOAT iterations.
    fn differential(seed: u64, jit_sync: bool) -> usize {
        #[cfg(feature = "jit")]
        super::jit::FORCE.with(|f| {
            f.set(Some(if jit_sync {
                super::jit::Policy::Sync(fs_exprjit::Options::default())
            } else {
                super::jit::Policy::Off
            }))
        });
        #[cfg(not(feature = "jit"))]
        let _ = jit_sync;
        differential_run(seed)
    }

    /// [`differential`] under the policy already set on this thread.
    fn differential_run(seed: u64) -> usize {
        let mut r = Rng::new(seed);
        let mut n = 0;
        for _case in 0..30 {
            let c = circuit(&mut r);
            let mut s0 = sim(&c, Tier::Ref);
            let mut s1 = sim(&c, Tier::Fast);
            let mut x: Vec<f64> = (0..c.unknowns.len()).map(|_| value(&mut r)).collect();
            x[0] = 0.0;
            let mut t = 1e-6;
            for it in 0..60 {
                for v in x.iter_mut().skip(1) {
                    if r.below(10) < 3 {
                        *v = if r.below(8) == 0 {
                            value(&mut r)
                        } else {
                            (r.unit() - 0.5) * 6.0
                        };
                    }
                }
                let new_step = it == 0 || r.below(5) == 0;
                if new_step {
                    t += 1e-7 * (1.0 + r.unit());
                }
                let cx = StepCx {
                    run: default_run(),
                    t,
                    h: 1e-7,
                    order: 2,
                    method: Method::Trap,
                    ag: [2e7, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0],
                    delta_old: [1e-7; 7],
                    minbreak: 1e-12,
                    src_fact: 1.0,
                    src_lt: false,
                };
                if new_step {
                    let (a, b) = (step(&mut s0, &cx), step(&mut s1, &cx));
                    assert!(same(&a, &b), "seed {seed:#x} it {it}: STEP cells differ");
                }
                let init = if r.below(6) == 0 {
                    Init::Jct
                } else {
                    Init::Float
                };
                let icx = IterCx {
                    step: &cx,
                    mode: Mode {
                        phase: Phase::Tran,
                        init,
                    },
                    iter: 1 + it as u32,
                    lin_check: false,
                };
                let a = iter(&mut s0, Tier::Ref, &icx, &x);
                let b = iter(&mut s1, Tier::Fast, &icx, &x);
                // cell 0 is the discard cell (ground contributions; never folded): it holds
                // whatever lane wrote it last, and a T1 load writes only its evaluated lanes
                assert!(
                    same(&a.0[1..], &b.0[1..]),
                    "seed {seed:#x} it {it}: ITER cells differ"
                );
                assert_eq!(a.1, b.1, "seed {seed:#x} it {it}: decision bits differ");
                assert!(
                    same(&a.2, &b.2),
                    "seed {seed:#x} it {it}: crossing values differ"
                );
                assert_eq!(a.3, b.3, "seed {seed:#x} it {it}: errors differ");
                n += 1;
            }
        }
        n
    }

    #[test]
    fn fast_equals_ref_random_sources() {
        assert!(differential(0xbe4a_0001, false) >= 1800);
    }

    /// The same with T2 used from the first evaluation (feature `jit`).
    #[cfg(feature = "jit")]
    #[test]
    fn t2_equals_ref_random_sources() {
        assert!(differential(0xbe4a_0002, true) >= 1800);
    }

    /// `Policy::Quick`: every shape starts on the VM and switches to quick-compiled T2
    /// mid-run (test override: decide every 8 evaluations, always worth it); every iteration
    /// before and after the switch must equal T0 bitwise.
    #[cfg(feature = "jit")]
    #[test]
    fn quick_t2_switch_equals_ref_random_sources() {
        super::jit::FORCE.with(|f| f.set(Some(super::jit::Policy::Quick)));
        super::jit::QUICK_TEST.with(|f| f.set(true));
        let n = differential_run(0xbe4a_0003);
        let switched = super::jit::QUICK_SWITCHES.with(|f| f.get());
        super::jit::QUICK_TEST.with(|f| f.set(false));
        assert!(n >= 1800, "{n}");
        assert!(switched >= 30, "only {switched} shapes switched to T2");
    }

    /// The tiered policy's background path (`Policy::QuickBg`, the default of a single-deck
    /// run): compiled on the cache's thread, attached without trial (test override: at the
    /// first evaluation after the decision); every iteration must equal T0 bitwise.
    #[cfg(feature = "jit")]
    #[test]
    fn quick_bg_t2_switch_equals_ref_random_sources() {
        super::jit::FORCE.with(|f| f.set(Some(super::jit::Policy::QuickBg)));
        super::jit::QUICK_TEST.with(|f| f.set(true));
        super::jit::QUICK_SWITCHES.with(|f| f.set(0));
        let n = differential_run(0xbe4a_0004);
        let switched = super::jit::QUICK_SWITCHES.with(|f| f.get());
        super::jit::QUICK_TEST.with(|f| f.set(false));
        assert!(n >= 1800, "{n}");
        assert!(switched >= 30, "only {switched} shapes switched to T2");
    }
}
