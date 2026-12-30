//! The LTspice `OTA` A-device.
//!
//! `Aname n1 n2 n3 n4 n5 n6 n7 n8 OTA params`: a transconductance stage from `V(n2) - V(n1) +
//! Ref` (times the n3-n4 multiplier) into n7, returning through com n8, with an output
//! conductance, clamps to `Vhigh`/`Vlow` above com and an optional `Cout` from n7 to com. The
//! law is [`law`] (pure scalar functions, shared by T0 and T1: declared shared);
//! parameters and refusals are [`config`].
//!
//! Engine realization (spec 13.8): per instance 12 ITER matrix cells (rows n7, n8 × columns
//! n1, n2, n3, n4, n7, n8, in that order; the core folds coinciding unknowns) and 2 ITER RHS
//! cells; `Cout` is a device-integrated charge (q, i states; NOT declared with
//! [`PlanCx::charge`]: LTspice does not truncation-control it) so that `I7(Ax)`
//! includes its current as LTspice reports it. Decisions (G4): clamp
//! kinks (only with `epsilon = 0`) and the asym kink at `x = 0` when one half is zero are
//! crossing-only (no order-1 restart); the mux select, the reciprocal sign jump, Powerup restart. A change of a discontinuous selection (mux,
//! reciprocal side, Powerup) since the previous Newton iteration reports NONCON; an A B A B
//! cycle of them from iteration [`HOLD_MIN_ITER`] on is held (guard, spec 13.9).

pub mod config;
pub mod law;
#[cfg(test)]
mod tests;

use fs_expr::{Canon, EvalOut, T0};
use fs_ir::{InstId, InstKind, Leaf, UnknownId, Value};

use crate::api::{
    AcCx, AcProbe, AcStamp, AcSupport, CellId, Class, DISCARD, DecisionId, Decisions, Decline,
    DeviceKind, Diagnostic, EvalError, Group, Init, IterCx, IterStatus, Phase, PhaseCx, PlanCx,
    StateId, States, StepCx, Tier, integrate,
};
use config::{Cfg, PREFIX, Powerup};
use law::{Law, Mult, Sw};

/// Earliest Newton iteration at which an A B A B cycle of an instance's discontinuous
/// selections is held for the rest of the attempt (spec 13.9).
pub const HOLD_MIN_ITER: u32 = 4;

/// The OTA kind (registered before the generic A-device kind: first match wins).
pub struct LtOta;

fn is_ota(ir: &fs_ir::Circuit, inst: InstId) -> bool {
    let i = &ir.instances[inst as usize];
    i.kind == InstKind::LtADevice
        && matches!(crate::params::get(&i.params, "type"), Some(Value::Str(t)) if t.eq_ignore_ascii_case("ota"))
}

impl DeviceKind for LtOta {
    fn key(&self) -> &'static str {
        PREFIX
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        is_ota(ir, inst)
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut cfgs = Vec::with_capacity(insts.len());
        for &i in insts {
            cfgs.push(config::resolve(
                i,
                &cx.circuit().instances[i as usize],
                &run,
            )?);
        }
        Ok(Some(Box::new(OtaGroup::plan(cfgs, cx)?)))
    }
}

/// Source of a Powerup expression parameter.
#[derive(Clone, Copy, Debug)]
enum PPar {
    Time,
    Temp,
}

/// A Powerup expression (T0 tree walk; the same code in every tier).
struct PuExpr {
    canon: Canon,
    t0: T0,
    vars: Vec<UnknownId>,
    pars: Vec<PPar>,
    /// The expression's own decisions, then the threshold decision.
    dec: Vec<DecisionId>,
    eo: EvalOut,
    buf: Vec<f64>,
}

impl PuExpr {
    fn plan(cx: &mut dyn PlanCx, i: InstId, e: fs_ir::ExprId) -> Result<PuExpr, Decline> {
        let canon = Canon::new(&cx.circuit().exprs, &[e])
            .map_err(|u| Decline::new(u.key, Some(i), u.message))?;
        let mut vars = Vec::new();
        for v in &canon.vars {
            match v {
                Leaf::V(u) | Leaf::Branch(u) => vars.push(*u),
                _ => {
                    return Err(Decline::new(
                        format!("{PREFIX}:powerup:leaf"),
                        Some(i),
                        "Powerup reads a quantity other than node voltages and branch currents",
                    ));
                }
            }
        }
        let mut pars = Vec::new();
        for p in &canon.pars {
            pars.push(match p {
                Leaf::Time => PPar::Time,
                Leaf::Temp => PPar::Temp,
                _ => {
                    return Err(Decline::new(
                        format!("{PREFIX}:powerup:leaf"),
                        Some(i),
                        "Powerup reads an unsupported parameter",
                    ));
                }
            });
        }
        let nd = canon.decisions.len();
        let dec = (0..=nd).map(|_| cx.decision(i)).collect();
        let t0 = T0::new(&canon);
        let eo = EvalOut::new(1, canon.n_vars(), nd);
        Ok(PuExpr {
            canon,
            t0,
            vars,
            pars,
            dec,
            eo,
            buf: Vec::new(),
        })
    }

    /// Evaluate at `x`; returns the value (NaN on an expression error flag).
    fn eval(&mut self, x: &[f64], t: f64, temp: f64) -> f64 {
        self.buf.clear();
        for &u in &self.vars {
            self.buf.push(x[u as usize]);
        }
        for p in &self.pars {
            self.buf.push(match p {
                PPar::Time => t,
                PPar::Temp => temp,
            });
        }
        let nv = self.vars.len();
        let (vars, pars) = self.buf.split_at(nv);
        self.t0.eval(&self.canon, vars, pars, &mut self.eo);
        if self.eo.flags[0] {
            f64::NAN
        } else {
            self.eo.values[0]
        }
    }

    fn write_dec(&self, val: f64, dec: &mut Decisions) {
        let nd = self.dec.len() - 1;
        for k in 0..nd {
            dec.bits[self.dec[k] as usize] = self.eo.bits[k];
            dec.cross[self.dec[k] as usize] = self.eo.cross[k];
        }
        dec.bits[self.dec[nd] as usize] = val > law::POWERUP_ON;
        dec.cross[self.dec[nd] as usize] = val - law::POWERUP_ON;
    }
}

/// Decision slots of one instance (`NO_DEC` = not declared).
#[derive(Clone, Copy, Debug)]
struct Decs {
    hi: DecisionId,
    lo: DecisionId,
    kink: DecisionId,
    mux: DecisionId,
    sign: DecisionId,
}

const NO_DEC: DecisionId = u32::MAX;
const NO_STATE: StateId = u32::MAX;

/// Selection bits used for NONCON and the hold guard: bit 0 mux on, bit 1 reciprocal side
/// (f < 0), bit 2 Powerup on.
type Sel = u8;

/// Counters reported through [`Group::diagnostics`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub holds: u64,
    /// Accepted steps whose Cout was integrated by backward Euler ([`COUT_BE_K`]).
    pub cout_be_steps: u64,
}

pub struct OtaGroup {
    n: usize,
    /// Output not tied to com.
    live: Vec<bool>,
    inst: Vec<InstId>,
    par: Vec<law::Par>,
    pins: Vec<[UnknownId; 6]>,
    /// 12 matrix cells then 2 RHS cells per instance.
    cells: Vec<[CellId; 14]>,
    cout: Vec<f64>,
    /// Accepted backward-Euler Cout steps per instance ([`COUT_BE_K`]).
    be_steps: Vec<u64>,
    /// `Group::diag_save`.
    diag_saved: Option<(Vec<u64>, Counters)>,
    /// First of the (q, i) states of Cout, `NO_STATE` without Cout.
    st: Vec<StateId>,
    ic0: Vec<bool>,
    pu_const: Vec<Option<bool>>,
    /// Index into `pu_expr` per instance (usize::MAX = none).
    pu_idx: Vec<usize>,
    pu_expr: Vec<PuExpr>,
    decs: Vec<Decs>,
    /// Terminal index of each current probe, in `current_probes` order (AC probes).
    probe_t: Vec<usize>,
    /// Powerup value of the last evaluation per instance (currents use it).
    pu_last: Vec<bool>,
    // per-attempt scratch (NONCON, hold guard)
    sel1: Vec<Sel>,
    sel2: Vec<Sel>,
    sel3: Vec<Sel>,
    held: Vec<Option<Sel>>,
    /// FSSPEC-2 S1: the last load's output current law `i7`, its gradient and
    /// pin voltages, valid since the last `begin_phase`.
    lin_i7: Vec<f64>,
    lin_d: Vec<[f64; 6]>,
    lin_v: Vec<[f64; 6]>,
    lin_ok: Vec<bool>,
    /// The function test of the last load failed.
    cf: Vec<bool>,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the S1 rule is on.
    s1: bool,
    phase: Phase,
    /// The last accepted point is the transient's operating point (`h = 0`): its output row
    /// reports the OP law (`ic=0` stage off, 13.5), as the solution it belongs to.
    op_row: bool,
    /// A `.dc` source sweep runs (`Group::dc_sweep_mode`): `ic=0` is not applied at its points
    /// (LTspice; 13.5).
    dc_sweep: bool,
    temp: f64,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    counters: Counters,
}

impl OtaGroup {
    fn plan(cfgs: Vec<Cfg>, cx: &mut dyn PlanCx) -> Result<OtaGroup, Decline> {
        let n = cfgs.len();
        let mut g = OtaGroup {
            n,
            live: Vec::with_capacity(n),
            inst: Vec::with_capacity(n),
            par: Vec::with_capacity(n),
            pins: Vec::with_capacity(n),
            cells: Vec::with_capacity(n),
            cout: Vec::with_capacity(n),
            be_steps: Vec::with_capacity(n),
            diag_saved: None,
            st: Vec::with_capacity(n),
            ic0: Vec::with_capacity(n),
            pu_const: Vec::with_capacity(n),
            pu_idx: Vec::with_capacity(n),
            pu_expr: Vec::new(),
            decs: Vec::with_capacity(n),
            probe_t: Vec::with_capacity(2 * n),
            pu_last: vec![true; n],
            sel1: vec![0; n],
            sel2: vec![0; n],
            sel3: vec![0; n],
            held: vec![None; n],
            lin_i7: vec![0.0; n],
            lin_d: vec![[0.0; 6]; n],
            lin_v: vec![[0.0; 6]; n],
            lin_ok: vec![false; n],
            cf: vec![false; n],
            s1: cx.run().s1_lanes >= 1,
            phase: Phase::DcOp,
            op_row: false,
            dc_sweep: false,
            temp: cx.run().temp,
            time_held: false,
            counters: Counters::default(),
        };
        for c in cfgs {
            let i = c.inst;
            let [_, _, _, _, o, com] = c.pins;
            let mut cells = [DISCARD; 14];
            if o != com {
                let mut k = 0;
                for row in [o, com] {
                    for &col in &c.pins {
                        cells[k] = cx.matrix(i, row, col, Class::Iter);
                        k += 1;
                    }
                }
                cells[12] = cx.rhs(i, o, Class::Iter);
                cells[13] = cx.rhs(i, com, Class::Iter);
            }
            let st = if c.cout > 0.0 && o != com {
                // q, i states integrated by the device; NOT declared with `cx.charge`: LTspice
                // does not truncation-control Cout
                // (probes tests/decks/front/fe2/ota/oc_*)
                let st = cx.states(i, 2);
                cx.own_charge(i, st);
                st
            } else {
                NO_STATE
            };
            let p = c.par;
            // an output tied to com drives nothing (noise-only OTAs): no stamps, no decisions
            let live = o != com;
            let decl = |cx: &mut dyn PlanCx, on: bool| {
                if live && on { cx.decision(i) } else { NO_DEC }
            };
            // the clamp kinks and the asym kink are slope kinks (the output current stays
            // continuous): crossing-only, no G4 order-1 restart at their flip
            // (LTspice steps through an OTA clamp entry/exit at its full step, e.g.
            // 1 us -> 1 us, where the restart regrew fastspice from 48 ns)
            // Mux, reciprocal side and Powerup jump: decisions.
            let cross = |cx: &mut dyn PlanCx, on: bool| {
                if live && on { cx.crossing(i) } else { NO_DEC }
            };
            let kinks = p.eps == 0.0;
            let asym_zero = matches!(p.law, Law::Asym { src, snk } if src == 0.0 || snk == 0.0);
            let decs = Decs {
                hi: cross(cx, kinks),
                lo: cross(cx, kinks),
                kink: cross(cx, asym_zero),
                mux: decl(cx, p.gmux > 0.0),
                sign: decl(cx, matches!(p.mult, Mult::Recip(_))),
            };
            let (pu_const, pu_idx) = match c.powerup {
                Powerup::None => (Some(true), usize::MAX),
                Powerup::Const(b) => (Some(b), usize::MAX),
                Powerup::Expr(_) if !live => (Some(true), usize::MAX),
                Powerup::Expr(e) => {
                    g.pu_expr.push(PuExpr::plan(cx, i, e)?);
                    (None, g.pu_expr.len() - 1)
                }
            };
            g.live.push(live);
            g.inst.push(i);
            g.par.push(p);
            g.pins.push(c.pins);
            g.cells.push(cells);
            g.cout.push(c.cout);
            g.be_steps.push(0);
            g.st.push(st);
            g.ic0.push(c.ic0);
            g.pu_const.push(pu_const);
            g.pu_idx.push(pu_idx);
            g.decs.push(decs);
            // probe order of `current_probes`: I8 (terminal 7), then I7 (terminal 6) if live
            g.probe_t.push(7);
            if live {
                g.probe_t.push(6);
            }
        }
        Ok(g)
    }

    #[inline]
    fn volts(&self, k: usize, x: &[f64]) -> [f64; 6] {
        let p = &self.pins[k];
        [
            x[p[0] as usize],
            x[p[1] as usize],
            x[p[2] as usize],
            x[p[3] as usize],
            x[p[4] as usize],
            x[p[5] as usize],
        ]
    }

    fn op_phase(&self) -> bool {
        self.phase != Phase::Tran
    }

    /// The `ic=0` stage of instance `k` at an operating point: `.op` and the transient OP, not
    /// a `.dc` sweep point.
    fn ic_hold(&self, k: usize) -> bool {
        self.ic0[k] && !self.dc_sweep
    }

    pub fn counters(&self) -> Counters {
        self.counters
    }
}

/// Selection code of an evaluation.
fn sel_of(o: &law::Out, recip_neg: bool, pu: bool) -> Sel {
    (o.mux_on as u8) | ((recip_neg as u8) << 1) | ((pu as u8) << 2)
}

impl Group for OtaGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn diag_save(&mut self) {
        self.diag_saved = Some((self.be_steps.clone(), self.counters));
    }

    fn diag_restore(&mut self) {
        if let Some((b, c)) = self.diag_saved.take() {
            self.be_steps = b;
            self.counters = c;
        }
    }

    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.time_held = phase.is_some();
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.temp = cx.run.temp;
        // a new operating point: the last accepted point is not its result. (Not at the start of
        // the transient phase: that comes after the operating point is accepted.) Without it a
        // pseudo-transient without a step left `.hb` the OP law in the output current
        if self.op_phase() {
            self.op_row = false;
        }
        self.lin_ok.iter_mut().for_each(|b| *b = false);
        // (every attempt's first load does the same; `.hb` has none)
        self.held.fill(None);
    }

    fn dc_sweep_mode(&mut self, on: bool) {
        self.dc_sweep = on;
        // a changed law invalidates the S1 linearization cache, as a new phase does
        self.lin_ok.iter_mut().for_each(|b| *b = false);
    }

    /// FSSPEC-2 S1 inside the load: see `eval_iter`; with `fs_s1lanes=1`
    /// (else no rule: S1 off for the run).
    fn lin_check(&self) -> bool {
        self.s1
    }

    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        let op = self.op_phase();
        let t = crate::api::held_time(self.time_held, cx.step.t);
        for k in 0..self.n {
            if !self.live[k] {
                continue;
            }
            let v = self.volts(k, x);
            let pu = match self.pu_const[k] {
                Some(b) => b,
                None => {
                    let e = &mut self.pu_expr[self.pu_idx[k]];
                    let val = e.eval(x, t, self.temp);
                    if val.is_nan() {
                        return Err(EvalError {
                            inst: self.inst[k],
                            what: "OTA Powerup expression is NaN or raised an error",
                        });
                    }
                    e.write_dec(val, dec);
                    val > law::POWERUP_ON
                }
            };
            let p = &self.par[k];
            let f = v[2] - v[3];
            let recip_neg = matches!(p.mult, Mult::Recip(_)) && f < 0.0;
            let sw = Sw::on(pu, op && self.ic_hold(k));
            let mut o = law::eval(p, sw, &v);
            // NONCON on a changed discontinuous selection; A B A B cycles are held (13.9)
            let mut sel = sel_of(&o, recip_neg, pu);
            if cx.iter <= 1 || cx.step.hb_load() {
                // a new attempt
                self.held[k] = None;
                self.sel1[k] = sel;
                self.sel2[k] = sel;
                self.sel3[k] = sel;
            } else {
                if let Some(h) = self.held[k] {
                    sel = h;
                } else if cx.iter >= HOLD_MIN_ITER
                    && sel == self.sel2[k]
                    && self.sel1[k] == self.sel3[k]
                    && sel != self.sel1[k]
                {
                    self.held[k] = Some(self.sel1[k]);
                    self.counters.holds += 1;
                    sel = self.sel1[k];
                }
                if sel != self.sel1[k] {
                    status.noncon += 1;
                }
                self.sel3[k] = self.sel2[k];
                self.sel2[k] = self.sel1[k];
                self.sel1[k] = sel;
            }
            if self.held[k].is_some() {
                // evaluate with the held selections
                let hsw = Sw {
                    pu: sel & 4 != 0,
                    ic_op: sw.ic_op,
                    mux: Some(sel & 1 != 0),
                    neg: Some(sel & 2 != 0),
                };
                o = law::eval(p, hsw, &v);
            }
            self.pu_last[k] = sel & 4 != 0;
            // FSSPEC-2 S1: on the load at x1 (transient FLOAT), the output law
            // against the previous load's linearization `i7_0 + d0 (v - v0)` within
            // `reltol max(|i7|, |i7_0|) + abstol`; a changed selection reports NONCON above, a
            // held selection fails (its stamp is not the law at x1). The Cout charge current is
            // linear in vo (exact). Anything else fails.
            // The same residual is the convergence test of every FLOAT load after the
            // attempt's first, in every phase (`IterCx::fn_test`; `o` is the law as stamped, a
            // held selection included)
            self.cf[k] = false;
            if (cx.lin_check && self.s1) || cx.fn_test() {
                let lin = self.lin_d[k]
                    .iter()
                    .zip(v.iter().zip(&self.lin_v[k]))
                    .fold(self.lin_i7[k], |a, (g, (v1, v0))| a + g * (v1 - v0));
                let tol = cx.step.run.reltol * fs_spec::fmax(o.i7.abs(), self.lin_i7[k].abs())
                    + cx.step.run.abstol;
                let fits = (o.i7 - lin).abs() <= tol;
                if cx.lin_check && self.s1 {
                    let pass = self.phase == Phase::Tran
                        && cx.mode.init == Init::Float
                        && self.lin_ok[k]
                        && self.held[k].is_none()
                        && fits;
                    status.lin_fail += !pass as u32;
                }
                self.cf[k] = cx.fn_test() && self.lin_ok[k] && !fits;
                status.convfail += self.cf[k] as u32;
            }
            self.lin_i7[k] = o.i7;
            self.lin_d[k] = o.d;
            self.lin_v[k] = v;
            self.lin_ok[k] = true;
            let d = &self.decs[k];
            let vo = v[4] - v[5];
            if d.hi != NO_DEC {
                dec.bits[d.hi as usize] = vo > p.vhigh;
                dec.cross[d.hi as usize] = vo - p.vhigh;
                dec.bits[d.lo as usize] = vo < p.vlow;
                dec.cross[d.lo as usize] = p.vlow - vo;
            }
            if d.kink != NO_DEC {
                dec.bits[d.kink as usize] = o.x > 0.0;
                dec.cross[d.kink as usize] = o.x;
            }
            if d.mux != NO_DEC {
                dec.bits[d.mux as usize] = o.mux_on;
                dec.cross[d.mux as usize] = o.m - law::MUX_ON;
            }
            if d.sign != NO_DEC {
                dec.bits[d.sign as usize] = f >= 0.0;
                dec.cross[d.sign as usize] = f;
            }
            let c = &self.cells[k];
            let mut i7 = o.i7;
            let mut dd = o.d;
            if !op && self.st[k] != NO_STATE {
                let s = self.st[k];
                st.s0[s as usize] = self.cout[k] * vo;
                let be = cout_int(cx.step, st, s, self.cout[k], p.gout);
                let geq = if be {
                    self.cout[k] / cx.step.h
                } else {
                    cx.step.ag[0] * self.cout[k]
                };
                i7 += st.s0[(s + 1) as usize];
                dd[4] += geq;
                dd[5] -= geq;
            }
            let mut ieq = i7;
            for j in 0..6 {
                ieq -= dd[j] * v[j];
            }
            if !ieq.is_finite() || dd.iter().any(|g| !g.is_finite()) {
                return Err(EvalError {
                    inst: self.inst[k],
                    what: "OTA stamp not finite",
                });
            }
            for j in 0..6 {
                out[c[j] as usize] = dd[j];
                out[c[6 + j] as usize] = -dd[j];
            }
            out[c[12] as usize] = -ieq;
            out[c[13] as usize] = ieq;
        }
        Ok(status)
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        let init = cx.h == 0.0;
        self.op_row = init;
        for k in 0..self.n {
            let s = self.st[k];
            if s == NO_STATE {
                continue;
            }
            let v = self.volts(k, x);
            st.s0[s as usize] = self.cout[k] * (v[4] - v[5]);
            if init {
                st.s0[(s + 1) as usize] = 0.0;
            } else if cout_int(cx, st, s, self.cout[k], self.par[k].gout) {
                self.be_steps[k] += 1;
                self.counters.cout_be_steps += 1;
            }
        }
    }

    /// `I8`, `I7` per instance; an output tied to com has `I8` only, 0 (as LTspice saves it).
    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (&i, &cf) in self.inst.iter().zip(&self.cf) {
            if cf {
                sink(i);
            }
        }
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for k in 0..self.n {
            sink(self.inst[k], "I8");
            if self.live[k] {
                sink(self.inst[k], "I7");
            }
        }
    }

    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        // the t = 0 row is the OP solution: report the OP law with it (LTspice t_ic: I8 = 0)
        let op = self.op_phase() || self.op_row;
        let mut j = 0;
        for k in 0..self.n {
            if !self.live[k] {
                out[j] = 0.0;
                j += 1;
                continue;
            }
            let v = self.volts(k, x);
            let sw = Sw::on(self.pu_last[k], op && self.ic_hold(k));
            let mut i7 = law::eval(&self.par[k], sw, &v).i7;
            if !op && self.st[k] != NO_STATE {
                i7 += st.s0[(self.st[k] + 1) as usize];
            }
            out[j] = -i7;
            out[j + 1] = i7;
            j += 2;
        }
    }

    /// Small signal: [`law::ac`] replaces the 12 ITER cells of the DC load at
    /// the OP; Cout is `jwC` from n7 to com.
    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }
    fn ac_load(
        &mut self,
        _cx: &AcCx,
        x: &[f64],
        _st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        for k in 0..self.n {
            if !self.live[k] {
                continue;
            }
            let d = law::ac(&self.par[k], self.ic0[k], &self.volts(k, x));
            if d.iter().any(|g| !g.is_finite()) {
                return Err(EvalError {
                    inst: self.inst[k],
                    what: "OTA small-signal stamp not finite",
                });
            }
            let c = &self.cells[k];
            let g = ac.g(Class::Iter);
            for j in 0..6 {
                g[c[j] as usize] = d[j];
                g[c[6 + j] as usize] = -d[j];
            }
            if self.st[k] != NO_STATE {
                let cap = ac.c(Class::Iter);
                let co = self.cout[k];
                cap[c[4] as usize] = co;
                cap[c[5] as usize] = -co;
                cap[c[10] as usize] = -co;
                cap[c[11] as usize] = co;
            }
        }
        Ok(())
    }
    /// `I8` is the current into n8 (terminal 7), `I7` into n7 (terminal 6).
    fn ac_probe(&self, k: usize) -> AcProbe {
        AcProbe::Terminal(self.probe_t[k])
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if self.counters.holds > 0 {
            sink(&Diagnostic {
                inst: self.inst[0],
                key: "lt:adev:OTA:hold",
                count: self.counters.holds,
                message: "OTA selection (mux/reciprocal side/Powerup) held after an A B A B cycle",
            });
        }
        for k in 0..self.n {
            let n = self.be_steps[k];
            if n == 0 {
                continue;
            }
            // one info line per run (grouped over the instances) plus the run counters
            // ota_cout_be_steps and ota_cout_be_instances (api::STAT_ONLY)
            sink(&Diagnostic {
                inst: self.inst[k],
                key: "lt:adev:OTA:cout-be",
                count: n,
                message: "info: OTA Cout with Rout*Cout < h/10 integrated by backward Euler \
                          (stiff mode; LTspice's trapezoid leaves a non-decaying offset)",
            });
            sink(&Diagnostic {
                inst: self.inst[k],
                key: "lt:adev:OTA:cout-be-steps",
                count: n,
                message: "",
            });
            sink(&Diagnostic {
                inst: self.inst[k],
                key: "lt:adev:OTA:cout-be-inst",
                count: 1,
                message: "",
            });
        }
    }
}

/// Backward Euler for an OTA Cout whose own time constant `Rout*Cout` is below `h / COUT_BE_K`
/// the trapezoidal history current of such a
/// stiff mode never decays (a persistent alternating offset at the output). Sensitivity: K = 5,
/// 10, 20 give the same LT1641-1 latch-off time and probe settling.
pub const COUT_BE_K: f64 = 10.0;

/// Whether instance Cout `cap` with output conductance `gout` is integrated by backward Euler at
/// this step: a trapezoidal method (Gear is L-stable), and `h > COUT_BE_K * Cout / Gout`.
#[inline]
pub fn cout_be(cx: &StepCx, cap: f64, gout: f64) -> bool {
    !matches!(cx.method, fs_ir::Method::Gear) && cx.h * gout > COUT_BE_K * cap && !cx.hb_load()
}

/// Integrates the Cout (q, i) states at `s`: backward Euler under [`cout_be`] (from the stored
/// charge history only, so a switch between the regimes uses the actual previous current state
/// and is continuous), else [`integrate`]. Returns whether backward Euler was used; the companion
/// conductance is `Cout / h` then, `ag[0] * Cout` otherwise.
#[inline]
fn cout_int(cx: &StepCx, st: &mut States, s: StateId, cap: f64, gout: f64) -> bool {
    if cout_be(cx, cap, gout) {
        let (q, i) = (s as usize, s as usize + 1);
        st.s0[i] = (st.s0[q] - st.hist[0][q]) / cx.h;
        true
    } else {
        integrate(cx, st, s, s + 1, cap);
        false
    }
}
