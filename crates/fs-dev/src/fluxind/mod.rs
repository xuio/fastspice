//! Flux-defined inductor `L a c Flux=f(x)` (LTspice "arbitrary inductor").
//!
//! - One branch unknown `i` (from a through the element to c); `x = i`. The flux
//!   `phi = f(x, other unknowns, time, temp) / m` is integrated with [`integrate`] over
//!   core-owned states declared with [`PlanCx::charge`] (LTE by the core); `v_L = dphi/dt` is the
//!   total derivative (probe `lf_ext`).
//! - Branch equation `v(a) - v(c) - (Rser/m)*i - v_L = 0`; **no** default Rser (probe `lf_op`:
//!   unlike the linear inductor's 1 mOhm), `Rser` given → `Rser/m` (probe `lf_mr`).
//! - Stamps: CONST `(a,i) = +1`, `(c,i) = -1`, `(i,a) = +1`, `(i,c) = -1`, `(i,i) = -Rser/m`;
//!   ITER (columns `c` = distinct non-ground controlling unknowns, `i` first) `(i,c) = -g_c`,
//!   `g_c = ag0 * (dphi/dx_c)`, `rhs(i) = v0 - g_1*x_1 - g_2*x_2 - ...` (left fold), `v0` the
//!   integrated voltage state.
//! - Operating points: short circuit through Rser. Transient OP with `ic=` (no `uic`):
//!   LTspice holds the current through a `1e5` Ohm branch term: `v(a) - v(c) = (Rser/m)*i +
//!   1e5*(i - ic)` (probe `lf_ic2`, exact to the printed digits on four cases). With `uic` the
//!   flux state starts at `f(ic)/m` while the t = 0 point keeps the uic vector's branch current
//!   (probe `lf_icu`: LTspice prints 0 A at t = 0, then the current decays from ic).
//! - G1: a raised expression flag, a NaN value or tangent, or a non-finite stamp is an
//!   [`EvalError`].

use fs_expr::EvalOut;
use fs_ir::{InstId, InstKind, UnknownId};

use crate::api::{
    CellId, Class, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx, IterStatus,
    Phase, PhaseCx, PlanCx, StateId, States, StepCx, Tier, integrate,
};
use crate::chargecap::expr::{self, Exprs, Lane, XSrc};
use crate::params;

const PREFIX: &str = "lt:elem:L:flux";
const KNOWN: &[&str] = &["flux", "rser", "ic", "rpar"];
/// LTspice's branch resistance holding a Flux= inductor at `ic=` in the transient OP (probe
/// `lf_ic2`).
pub const FLUX_IC_HOLD_R: f64 = 1e5;

pub struct FluxInductor;

struct Dev {
    br: UnknownId,
    st: StateId,
    m: f64,
    /// Rser / m.
    rser: f64,
    ic: Option<f64>,
    /// CONST: (a,i) (c,i) (i,a) (i,c) (i,i), rhs i.
    kcells: [CellId; 6],
    cols: Vec<UnknownId>,
    contrib: Vec<(usize, usize, bool)>,
    /// ITER: (i, c) per column, rhs i.
    cells: Vec<CellId>,
    dcol: Vec<f64>,
    have: Vec<bool>,
    stamp: Vec<f64>,
}

struct FGroup {
    ex: Exprs<Dev>,
    phase: Phase,
    tier: Tier,
    temp: f64,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    hold: bool,
    uic: bool,
    pending: Option<InstId>,
    buf: Vec<f64>,
    eo: EvalOut,
    /// Lanes whose small-signal slope the last `ac_load` found forced to 0 at a base
    /// of exactly 0 (result-neutral NOTICE, `diagnostics`).
    zero_pow: Vec<InstId>,
    /// Lanes whose slopes the last `ac_load` resolved as a limit (NOTICE).
    zero_lim: Vec<InstId>,
}

/// Flux, voltage and stamps of one lane at `x` (shared by T0 and T1).
fn load(lane: &mut Lane<Dev>, cx: &StepCx, x: &[f64], st: &mut States) {
    let d = &mut lane.dev;
    let s = d.st;
    st.s0[s as usize] = lane.f / d.m;
    integrate(cx, st, s, s + 1, 0.0);
    let v0 = st.s0[(s + 1) as usize];
    expr::fold_columns(&lane.tans, &d.contrib, &mut d.have, &mut d.dcol);
    let ag0 = cx.ag[0];
    d.stamp.clear();
    let mut veq = v0;
    for c in 0..d.cols.len() {
        let g = ag0 * (d.dcol[c] / d.m);
        d.stamp.push(-g);
        veq -= g * x[d.cols[c] as usize];
    }
    d.stamp.push(veq);
}

impl Group for FGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.time_held = phase.is_some();
    }
    /// Small signal: the branch row gets `-dPhi/di / m` per
    /// controlling column as `C` (the transient's `-ag0*...`, probe `tests/decks/ac/ac_qflux`).
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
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
                    what: "Flux= expression is NaN or raised an error",
                });
            }
            let d = &mut lane.dev;
            let tans = fx.as_deref().unwrap_or(&lane.tans);
            expr::fold_columns(tans, &d.contrib, &mut d.have, &mut d.dcol);
            for k in 0..d.cols.len() {
                c[d.cells[k] as usize] = -(d.dcol[k] / d.m);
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
        self.hold = cx.phase == Phase::TranOp && !cx.run.uic;
        self.uic = cx.run.uic;
    }

    fn eval_const(&self, out: &mut [f64]) {
        for lane in self.ex.lanes() {
            let d = &lane.dev;
            let k = &d.kcells;
            out[k[0] as usize] = 1.0;
            out[k[1] as usize] = -1.0;
            out[k[2] as usize] = 1.0;
            out[k[3] as usize] = -1.0;
            match d.ic {
                Some(ic) if self.hold => {
                    out[k[4] as usize] = -d.rser - FLUX_IC_HOLD_R;
                    out[k[5] as usize] = -(FLUX_IC_HOLD_R * ic);
                }
                _ => {
                    out[k[4] as usize] = -d.rser;
                    out[k[5] as usize] = 0.0;
                }
            }
        }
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
                    for &c in &lane.dev.cells {
                        out[c as usize] = 0.0;
                    }
                    lane.write_dec(dec);
                }
                Ok(IterStatus::default())
            }
            Phase::Tran => {
                if let Some(inst) = self.pending {
                    return Err(EvalError {
                        inst,
                        what: "Flux= is not finite at the initial point",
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
                            what: "Flux= expression is NaN or raised an error",
                        });
                    }
                    load(lane, cx.step, x, st);
                    if lane.dev.stamp.iter().any(|v| !v.is_finite()) {
                        return Err(EvalError {
                            inst: lane.inst,
                            what: "Flux= inductor stamp not finite",
                        });
                    }
                    let run = &cx.step.run;
                    let (k, v) = (
                        cx.step.ag[0] / lane.dev.m,
                        st.s0[(lane.dev.st + 1) as usize],
                    );
                    status.convfail +=
                        u32::from(lane.fn_check(cx.fn_test(), k, v, run.reltol, run.vntol));
                    for (&c, &v) in lane.dev.cells.iter().zip(&lane.dev.stamp) {
                        out[c as usize] = v;
                    }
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
        // flux state re-evaluated at the converged point (see ChargeCap::accept)
        let init = cx.h == 0.0;
        self.pending = None;
        if init && self.uic && self.ex.lanes().any(|l| l.dev.ic.is_some()) {
            // uic: the flux starts at f(ic) while the t = 0 point keeps the branch current
            // of the uic vector (probe lf_icu: LTspice prints 0 A at t = 0, then decays from
            // ic). Once per run, so the copy is not in the time loop.
            let mut xs = x.to_vec();
            for l in self.ex.lanes() {
                if let Some(ic) = l.dev.ic {
                    xs[l.dev.br as usize] = ic;
                }
            }
            self.ex.eval(
                self.tier,
                &xs,
                crate::api::held_time(self.time_held, cx.t),
                self.temp,
                false,
            );
        } else {
            self.ex.eval(
                self.tier,
                x,
                crate::api::held_time(self.time_held, cx.t),
                self.temp,
                !init,
            );
        }
        for lane in self.ex.lanes() {
            let s = lane.dev.st;
            st.s0[s as usize] = lane.f / lane.dev.m;
            if init {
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
        // DcOp/TranOp: `eval_iter` writes 0 to every ITER cell (the short through Rser is
        // x-independent), so the linearization is exact (check)
        if self.phase != Phase::Tran {
            return Some(true);
        }
        let ag0 = cx.step.ag[0];
        let (reltol, vntol) = (cx.step.run.reltol, cx.step.run.vntol);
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
            let v0 = st.s0[(lane.dev.st + 1) as usize];
            let v1 = v0 + ag0 * ((f1 - f0) / m);
            let r = ag0 * ((f1 - lin) / m);
            let tol = reltol * fs_spec::fmax(v1.abs(), v0.abs()) + vntol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }
    // I(L) is the branch unknown: the core reports it (no current probes)
}

impl DeviceKind for FluxInductor {
    fn key(&self) -> &'static str {
        PREFIX
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::FluxInductor
    }

    fn group_key(&self, ir: &fs_ir::Circuit, inst: InstId) -> u64 {
        match expr::canon_of(ir, inst, "flux", PREFIX) {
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
                    format!("{}: temp= on a Flux= inductor", inst.name),
                ));
            }
            let m = inst.m;
            if !(m.is_finite() && m > 0.0) {
                return Err(Decline::new(
                    format!("{PREFIX}:m"),
                    Some(i),
                    format!("{}: m must be finite and positive", inst.name),
                ));
            }
            let rser = params::opt_num(&inst, i, "rser", PREFIX)?.unwrap_or(0.0);
            let ic = params::opt_num(&inst, i, "ic", PREFIX)?;
            if !rser.is_finite() || ic.is_some_and(|v| !v.is_finite()) {
                return Err(Decline::new(
                    format!("{PREFIX}:value"),
                    Some(i),
                    format!("{}: non-finite Rser or ic", inst.name),
                ));
            }
            let Some(br) = inst.branch else {
                return Err(Decline::new(
                    format!("{PREFIX}:branch"),
                    Some(i),
                    "Flux= inductor without a branch unknown",
                ));
            };
            let (a, c) = (inst.terminals[0], inst.terminals[1]);
            let kcells = [
                cx.matrix(i, a, br, Class::Const),
                cx.matrix(i, c, br, Class::Const),
                cx.matrix(i, br, a, Class::Const),
                cx.matrix(i, br, c, Class::Const),
                cx.matrix(i, br, br, Class::Const),
                cx.rhs(i, br, Class::Const),
            ];
            let st = cx.states(i, 2);
            cx.charge(i, st, st + 1);
            let dev = Dev {
                br,
                st,
                m,
                rser: rser / m,
                ic,
                kcells,
                cols: Vec::new(),
                contrib: Vec::new(),
                cells: Vec::new(),
                dcol: Vec::new(),
                have: Vec::new(),
                stamp: Vec::new(),
            };
            let mut lane = expr::lane(cx, i, "flux", PREFIX, XSrc::Unk(br), dev)?;
            let (cols, contrib) = expr::columns(&lane.vars, &[(br, false)]);
            let mut cells = Vec::new();
            for &u in &cols {
                cells.push(cx.matrix(i, br, u, Class::Iter));
            }
            cells.push(cx.rhs(i, br, Class::Iter));
            let nc = cols.len();
            let d = &mut lane.dev;
            d.cols = cols;
            d.contrib = contrib;
            d.cells = cells;
            d.dcol = vec![0.0; nc];
            d.have = vec![false; nc];
            d.stamp = Vec::with_capacity(nc + 1);
            lanes.push(lane);
        }
        let run = *cx.run();
        Ok(Some(Box::new(FGroup {
            ex: Exprs::new(lanes),
            phase: Phase::Tran,
            tier: Tier::Fast,
            temp: run.temp,
            time_held: false,
            hold: false,
            uic: false,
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
