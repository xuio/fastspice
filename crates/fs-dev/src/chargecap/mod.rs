//! Charge-defined capacitor `C a b Q=f(x)` (LTspice "arbitrary capacitance device").
//!
//! - `x = V(a) - V(b)`; the charge `q = m * f(x, other unknowns, time, temp)` is integrated with
//!   [`integrate`] over core-owned states declared with [`PlanCx::charge`] (LTE by the core).
//! - The current from a through the element to b is the **total** derivative `dq/dt` (probe
//!   `cq_ext`): every controlling unknown gets a Jacobian column `g_c = ag0 * (m * dq/dx_c)`.
//! - Stamps (ITER; columns `c` = distinct non-ground controlling unknowns, x's columns a (+),
//!   b (-) first): `(a,c) = g_c`, `(b,c) = -g_c`, `ieq = i0 - g_1*x_1 - g_2*x_2 - ...` (left
//!   fold), `rhs(a) = -ieq`, `rhs(b) = +ieq`.
//! - Operating points (`.op` and the transient OP): open circuit (probe `cq_op`); `ic=` is
//!   ignored with and without `uic` (probes `cq_ic`, `cq_icu`). After the transient OP (or the
//!   `uic` start) the charge state is `q(x)` at that point and the current state 0.
//! - G1: a raised expression flag, a NaN value or tangent, or a non-finite stamp is an
//!   [`EvalError`].

pub(crate) mod expr;
#[cfg(test)]
pub(crate) mod testutil;

use fs_expr::EvalOut;
use fs_ir::{InstId, InstKind, UnknownId};

use crate::api::{
    CellId, Class, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx, IterStatus,
    Phase, PhaseCx, PlanCx, StateId, States, StepCx, Tier, integrate,
};
use crate::params;
use expr::{Exprs, Lane, XSrc};

const PREFIX: &str = "lt:elem:C:q";
/// Instance parameters besides the expression: `ic` is accepted and ignored (as LTspice).
const KNOWN: &[&str] = &["q", "ic"];

pub struct ChargeCap;

struct Dev {
    st: StateId,
    m: f64,
    cols: Vec<UnknownId>,
    contrib: Vec<(usize, usize, bool)>,
    /// ITER cells: a row per column, b row per column, rhs a, rhs b.
    cells: Vec<CellId>,
    dcol: Vec<f64>,
    have: Vec<bool>,
    stamp: Vec<f64>,
}

struct CGroup {
    ex: Exprs<Dev>,
    phase: Phase,
    tier: Tier,
    temp: f64,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    /// Evaluation error found by the initial `accept` (reported by the next `eval_iter`).
    pending: Option<InstId>,
    // consistency scratch
    buf: Vec<f64>,
    eo: EvalOut,
    /// Lanes whose small-signal slope the last `ac_load` found forced to 0 at a base
    /// of exactly 0 (result-neutral NOTICE, `diagnostics`).
    zero_pow: Vec<InstId>,
    /// Lanes whose slopes the last `ac_load` resolved as a limit (NOTICE).
    zero_lim: Vec<InstId>,
}

/// Charge, current and stamps of one lane at `x` (the scalar spec function after the
/// expression evaluation; shared by T0 and T1).
fn load(lane: &mut Lane<Dev>, cx: &StepCx, x: &[f64], st: &mut States) {
    let d = &mut lane.dev;
    let s = d.st;
    st.s0[s as usize] = d.m * lane.f;
    integrate(cx, st, s, s + 1, 0.0);
    let i0 = st.s0[(s + 1) as usize];
    expr::fold_columns(&lane.tans, &d.contrib, &mut d.have, &mut d.dcol);
    let ag0 = cx.ag[0];
    let nc = d.cols.len();
    d.stamp.clear();
    let mut ieq = i0;
    for c in 0..nc {
        let g = ag0 * (d.m * d.dcol[c]);
        d.dcol[c] = g;
        ieq -= g * x[d.cols[c] as usize];
    }
    for c in 0..nc {
        d.stamp.push(d.dcol[c]);
    }
    for c in 0..nc {
        d.stamp.push(-d.dcol[c]);
    }
    d.stamp.push(-ieq);
    d.stamp.push(ieq);
}

fn write(lane: &Lane<Dev>, out: &mut [f64]) {
    for (&c, &v) in lane.dev.cells.iter().zip(&lane.dev.stamp) {
        out[c as usize] = v;
    }
}

fn write_zero(lane: &Lane<Dev>, out: &mut [f64]) {
    for &c in &lane.dev.cells {
        out[c as usize] = 0.0;
    }
}

impl Group for CGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.time_held = phase.is_some();
    }
    /// Small signal: open in DC (the DC load writes 0), capacitance
    /// `m * dQ/dx` per controlling column at the OP (probe `tests/decks/ac/ac_qflux`).
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noiseless; LTspice ignores `Rser=` and `Rpar=` of such a capacitor in `.noise` too (probes
    /// `tests/decks/noise/nz_qcap`, `nz_pdet`).
    fn noise_support(&self) -> bool {
        true
    }
    fn ac_load(
        &mut self,
        cx: &crate::api::AcCx,
        x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        self.ex.eval(cx.tier, x, 0.0, self.temp, false);
        // slopes through a singular power root resolved as a limit (T0 only; the
        // same bits on every tier) or kept at 0, each with a NOTICE; lane outputs untouched
        self.zero_pow.clear();
        self.zero_lim.clear();
        let mut fix = Vec::new();
        self.ex.singular_slopes(
            x,
            0.0,
            self.temp,
            &mut fix,
            &mut self.zero_pow,
            &mut self.zero_lim,
        );
        let c = ac.c(Class::Iter);
        for (lane, fx) in self.ex.lanes_mut().zip(&fix) {
            if lane.bad() {
                return Err(EvalError {
                    inst: lane.inst,
                    what: "Q= expression is NaN or raised an error",
                });
            }
            let d = &mut lane.dev;
            let tans = fx.as_deref().unwrap_or(&lane.tans);
            expr::fold_columns(tans, &d.contrib, &mut d.have, &mut d.dcol);
            let nc = d.cols.len();
            for k in 0..nc {
                let v = d.m * d.dcol[k];
                c[d.cells[k] as usize] = v;
                c[d.cells[nc + k] as usize] = -v;
            }
        }
        Ok(())
    }
    fn diagnostics(&self, sink: &mut dyn FnMut(&crate::api::Diagnostic)) {
        for &inst in &self.zero_pow {
            sink(&crate::api::Diagnostic {
                inst,
                key: crate::api::ZERO_POWER_SLOPE_KEY,
                count: 1,
                message: crate::api::ZERO_POWER_SLOPE_MSG,
            });
        }
        for &inst in &self.zero_lim {
            sink(&crate::api::Diagnostic {
                inst,
                key: crate::api::ZERO_POWER_LIMIT_KEY,
                count: 1,
                message: crate::api::ZERO_POWER_LIMIT_MSG,
            });
        }
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.tier = cx.tier;
        self.temp = cx.run.temp;
    }

    fn eval_iter(
        &mut self,
        tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let skip = cx.mode.init == Init::Float;
        match self.phase {
            Phase::DcOp | Phase::TranOp => {
                // open circuit; in the transient OP the expression is evaluated for its
                // decision bits only (errors are not raised: LTspice does not evaluate it there)
                if self.phase == Phase::TranOp {
                    self.ex.eval(
                        tier,
                        x,
                        crate::api::held_time(self.time_held, cx.step.t),
                        self.temp,
                        skip,
                    );
                }
                for lane in self.ex.lanes() {
                    write_zero(lane, out);
                    lane.write_dec(dec);
                }
                Ok(IterStatus::default())
            }
            Phase::Tran => {
                if let Some(inst) = self.pending {
                    return Err(EvalError {
                        inst,
                        what: "Q= charge is not finite at the initial point",
                    });
                }
                self.ex.eval(
                    tier,
                    x,
                    crate::api::held_time(self.time_held, cx.step.t),
                    self.temp,
                    skip,
                );
                let mut status = IterStatus::default();
                for lane in self.ex.lanes_mut() {
                    if lane.bad() {
                        return Err(EvalError {
                            inst: lane.inst,
                            what: "Q= expression is NaN or raised an error",
                        });
                    }
                    load(lane, cx.step, x, st);
                    if lane.dev.stamp.iter().any(|v| !v.is_finite()) {
                        return Err(EvalError {
                            inst: lane.inst,
                            what: "Q= capacitor stamp not finite",
                        });
                    }
                    let run = &cx.step.run;
                    let (k, i) = (
                        cx.step.ag[0] * lane.dev.m,
                        st.s0[(lane.dev.st + 1) as usize],
                    );
                    status.convfail +=
                        u32::from(lane.fn_check(cx.fn_test(), k, i, run.reltol, run.abstol));
                    write(lane, out);
                    lane.write_dec(dec);
                }
                Ok(status)
            }
        }
    }

    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for l in self.ex.lanes() {
            if l.cf {
                sink(l.inst);
            }
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        // The charge state is re-evaluated at the converged point (not left at the last
        // Newton load): q0 = q(x), i0 by the integration formula, like the core's linear C
        // update at accept. Charge conservation then holds at accepted points
        // (probe cq_isrc: the one-iterate lag of the load's charge drifted V by 1 %).
        let init = cx.h == 0.0;
        self.pending = None;
        // skipping is exact here (pure function of the inputs)
        self.ex.eval(
            self.tier,
            x,
            crate::api::held_time(self.time_held, cx.t),
            self.temp,
            !init,
        );
        for lane in self.ex.lanes() {
            let s = lane.dev.st;
            st.s0[s as usize] = lane.dev.m * lane.f;
            if init {
                // after the transient OP / the uic start: current 0
                st.s0[(s + 1) as usize] = 0.0;
            } else {
                integrate(cx, st, s, s + 1, 0.0);
            }
            if self.pending.is_none() && (lane.bad() || !st.s0[s as usize].is_finite()) {
                self.pending = Some(lane.inst);
            }
        }
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        if self.phase != Phase::Tran {
            return Some(true);
        }
        let ag0 = cx.step.ag[0];
        let (reltol, abstol) = (cx.step.run.reltol, cx.step.run.abstol);
        let temp = self.temp;
        for lane in self.ex.lanes_mut() {
            let f0 = lane.f;
            let nv = lane.canon.n_vars();
            let (f1, flag) = Exprs::probe(
                lane,
                x,
                crate::api::held_time(self.time_held, cx.step.t),
                temp,
                &mut self.buf,
                &mut self.eo,
            );
            if flag {
                return Some(false);
            }
            let mut lin = f0;
            for j in 0..nv.min(lane.tans.len()) {
                lin += lane.tans[j] * (self.buf[j] - lane.last_in[j]);
            }
            let m = lane.dev.m;
            let i0 = st.s0[(lane.dev.st + 1) as usize];
            let i1 = i0 + ag0 * (m * (f1 - f0));
            let r = ag0 * (m * (f1 - lin));
            let tol = reltol * fs_spec::fmax(i1.abs(), i0.abs()) + abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in self.ex.lanes() {
            sink(l.inst, "I");
        }
    }

    fn currents(&self, _x: &[f64], st: &States, out: &mut [f64]) {
        for (o, l) in out.iter_mut().zip(self.ex.lanes()) {
            *o = match self.phase {
                Phase::Tran => st.s0[(l.dev.st + 1) as usize],
                _ => 0.0,
            };
        }
    }
}

impl DeviceKind for ChargeCap {
    fn key(&self) -> &'static str {
        PREFIX
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::ChargeCap
    }

    fn group_key(&self, ir: &fs_ir::Circuit, inst: InstId) -> u64 {
        match expr::canon_of(ir, inst, "q", PREFIX) {
            Ok(c) => c.shape_hash(),
            Err(_) => 0,
        }
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut lanes = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, KNOWN, PREFIX)?;
            if inst.temp.is_some() {
                return Err(Decline::new(
                    format!("{PREFIX}:temp"),
                    Some(i),
                    format!("{}: temp= on a Q= capacitor", inst.name),
                ));
            }
            // ic= must still be a number if given (it is ignored)
            params::opt_num(&inst, i, "ic", PREFIX)?;
            let m = inst.m;
            if !(m.is_finite() && m > 0.0) {
                return Err(Decline::new(
                    format!("{PREFIX}:m"),
                    Some(i),
                    format!("{}: m must be finite and positive", inst.name),
                ));
            }
            let (a, b) = (inst.terminals[0], inst.terminals[1]);
            let st = cx.states(i, 2);
            cx.charge(i, st, st + 1);
            let dev = Dev {
                st,
                m,
                cols: Vec::new(),
                contrib: Vec::new(),
                cells: Vec::new(),
                dcol: Vec::new(),
                have: Vec::new(),
                stamp: Vec::new(),
            };
            let mut lane = expr::lane(cx, i, "q", PREFIX, XSrc::Diff(a, b), dev)?;
            let (cols, contrib) = expr::columns(&lane.vars, &[(a, false), (b, true)]);
            let mut cells = Vec::new();
            for &c in &cols {
                cells.push(cx.matrix(i, a, c, Class::Iter));
            }
            for &c in &cols {
                cells.push(cx.matrix(i, b, c, Class::Iter));
            }
            cells.push(cx.rhs(i, a, Class::Iter));
            cells.push(cx.rhs(i, b, Class::Iter));
            let nc = cols.len();
            let d = &mut lane.dev;
            d.cols = cols;
            d.contrib = contrib;
            d.cells = cells;
            d.dcol = vec![0.0; nc];
            d.have = vec![false; nc];
            d.stamp = Vec::with_capacity(2 * nc + 2);
            lanes.push(lane);
        }
        let run = *cx.run();
        Ok(Some(Box::new(CGroup {
            ex: Exprs::new(lanes),
            phase: Phase::Tran,
            tier: Tier::Fast,
            temp: run.temp,
            time_held: false,
            pending: None,
            buf: Vec::new(),
            eo: EvalOut::default(),
            zero_pow: Vec::new(),
            zero_lim: Vec::new(),
        })))
    }
}

#[cfg(test)]
mod tests;
