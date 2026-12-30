//! SAMPLEHOLD: sample and hold.
//!
//! Input `u = V(n1) - V(n2)`; exactly one of n3 (CLK: edge mode) and n4 (S/H: level mode) is
//! connected; the control bit is `V(ctl) - V(n8) >= Ref` (Ref default 0.5). The held value `H`:
//! - OP: `H = ic` (default 0) whatever the control; the control bit at the OP is the edge
//!   memory (a CLK already high at the OP never samples);
//! - edge mode: a rising control bit samples `H = u` at the detecting point (implicitly, in
//!   Newton); otherwise `H` decays, `H = H_prev*exp(-h/Tau)` (Tau = 0: no decay);
//! - level mode: while the bit is high `H = u` (tracking); a hold point decays only when the
//!   previous point held too (the first hold point keeps the last tracked value).
//!
//! Output (n7): Thevenin `V(n8) + H` behind `Rout` (default 1k), a clamp `Rclamp` (default
//! Rout/1000) to `Vhigh`/`Vlow` (defaults +-10) beyond them, and `Cout` at the pin.

use fs_ir::{InstId, UnknownId};

use super::common::{FlipGuard, HoldCounters, Params, Pins, is_type, quad};
use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init,
    IterCx, IterStatus, Phase, PhaseCx, PlanCx, StateId, States, StepCx, Tier,
};

const KNOWN: &[&str] = &[
    "vhigh", "vlow", "rout", "rclamp", "ref", "cout", "tau", "ic", "tripdt",
];

/// Constants of one instance.
#[derive(Clone, Debug, PartialEq)]
pub struct ShCfg {
    pub level: bool,
    pub rf: f64,
    pub ic: f64,
    /// 0 = no decay.
    pub tau: f64,
    pub vhigh: f64,
    pub vlow: f64,
    /// 1/Rout.
    pub go: f64,
    /// 1/Rclamp.
    pub gc: f64,
    pub cout: f64,
}

impl ShCfg {
    /// Clamp current leaving the pin at `v = V(n7) - V(n8)` and its conductance (spec 14.3:
    /// the upper limit is tested first, probe sh_stage).
    #[inline]
    pub fn clamp(&self, v: f64) -> (f64, f64) {
        if v > self.vhigh {
            ((v - self.vhigh) * self.gc, self.gc)
        } else if v < self.vlow {
            ((v - self.vlow) * self.gc, self.gc)
        } else {
            (0.0, 0.0)
        }
    }

    /// Hold-mode decay factor over a step `h`.
    #[inline]
    pub fn decay(&self, h: f64) -> f64 {
        if self.tau > 0.0 {
            fs_libm::exp(-h / self.tau)
        } else {
            1.0
        }
    }

    /// The state transition (spec 14.3): from the committed `(h_prev, c_prev)`, the control bit
    /// `c` and the input `u` at point t, the new held value and whether it follows `u` (sample
    /// or track) at this point.
    #[inline]
    pub fn next(&self, h_prev: f64, c_prev: bool, c: bool, u: f64, h: f64) -> (f64, bool) {
        let follow = if self.level { c } else { c && !c_prev };
        if follow {
            (u, true)
        } else if self.level && c_prev {
            // the first hold point keeps the last tracked value (probe sh_level A5/A6)
            (h_prev, false)
        } else {
            (h_prev * self.decay(h), false)
        }
    }
}

/// Resolve one SAMPLEHOLD instance (spec 14.3).
pub fn resolve(ir: &fs_ir::Circuit, id: InstId) -> Result<(ShCfg, Pins), Decline> {
    let inst = &ir.instances[id as usize];
    let p = Params::read(id, inst, "SAMPLEHOLD", KNOWN)?;
    let pins = Pins::of(inst);
    let level = match (pins.conn(3), pins.conn(4)) {
        (Some(_), None) => false,
        (None, Some(_)) => true,
        (Some(_), Some(_)) => {
            return Err(p.refuse(
                "clk-sh",
                "only one of S/H and CLK may be connected (LTspice: fatal)", // probe sh_err_both
            ));
        }
        (None, None) => {
            return Err(p.refuse(
                "noclock",
                "either S/H or CLK must be connected (LTspice: fatal)", // probe sh_err_none
            ));
        }
    };
    for k in [5, 6] {
        if pins.conn(k).is_some() {
            return Err(p.refuse(
                &format!("pin{k}"),
                format!("SAMPLEHOLD n{k} is not measured (n6 is driven)"), // probe sh_pin6
            ));
        }
    }
    if pins.conn(7).is_none() {
        return Err(p.refuse("pin7", "SAMPLEHOLD output n7 tied to com"));
    }
    // Rout 0 means the default 1k (sh_stage A7); Rclamp defaults to Rout/1000 (sh_op, sh_stage)
    let rout = match p.get("rout") {
        None | Some(0.0) => 1000.0,
        Some(r) if r > 0.0 => r,
        Some(_) => return Err(p.bad_value("rout", "negative output resistance")),
    };
    let rclamp = match p.get("rclamp") {
        None => rout / 1000.0,
        Some(r) if r > 0.0 => r,
        Some(_) => return Err(p.bad_value("rclamp", "Rclamp <= 0 is not measured")),
    };
    let nonneg = |k: &str| -> Result<f64, Decline> {
        match p.get(k) {
            None => Ok(0.0),
            Some(v) if v >= 0.0 => Ok(v),
            Some(_) => Err(p.bad_value(k, "negative value")),
        }
    };
    let (tau, cout) = (nonneg("tau")?, nonneg("cout")?);
    // tripdt: accepted, no effect on the time steps (probes sh_coarse_none/_tripdt)
    let _ = nonneg("tripdt")?;
    let (vhigh, vlow) = (
        p.get("vhigh").unwrap_or(10.0),
        p.get("vlow").unwrap_or(-10.0),
    );
    if vhigh < vlow {
        return Err(p.bad_value(
            "vhigh",
            "Vhigh below Vlow (LTspice then clamps both ways to the swapped levels; unmeasured)",
        ));
    }
    let cfg = ShCfg {
        level,
        rf: p.get("ref").unwrap_or(0.5),
        ic: p.get("ic").unwrap_or(0.0),
        tau,
        vhigh,
        vlow,
        go: 1.0 / rout,
        gc: 1.0 / rclamp,
        cout,
    };
    Ok((cfg, pins))
}

pub struct SampleHold;

const S_H: usize = 0; // held value (relative to com)
const S_C: usize = 1; // control bit at the point (0/1)
const S_INIT: usize = 2; // 1 once an OP or a transient point stored a state
// last load of the clamp (current-prediction test)
const S_V: usize = 3;
const S_IC: usize = 4;
const S_GC: usize = 5;
const NSTATE: u32 = 6;

struct Lane {
    inst: InstId,
    cfg: ShCfg,
    a: UnknownId,
    b: UnknownId,
    ctl: UnknownId,
    o: UnknownId,
    c: UnknownId,
    st: StateId,
    /// CONST: Rout quad (o, c).
    m_out: [CellId; 4],
    /// ITER: input VCCS (o,a) (o,b) (c,a) (c,b).
    m_in: [CellId; 4],
    /// ITER: clamp quad (o, c).
    m_cl: [CellId; 4],
    rhs: [CellId; 2],
    /// control threshold (crossing-only), follow state (G4), clamp knees high/low.
    d_ctl: DecisionId,
    d_follow: DecisionId,
    d_knee: [DecisionId; 2],
    guard: FlipGuard,
    /// Edge-sample latch of the current Newton attempt (spec 14.3).
    latch: EdgeLatch,
    convfail: bool,
}

/// Edge-sample latch: per Newton attempt,
/// the edge-mode sample (`follow`) rising a second time (true, false, true) means the sampled
/// output feeds back into the instance's own control within the point (a peak detector whose
/// clock charges while the input exceeds the output): the implicit sample then has no fixed
/// point once a step crosses Ref, and the step size shrinks toward the crossing without end.
/// The sample latches for the rest of the attempt, and the accepted point stores it with the
/// control bit high (the edge consumed: one sample per crossing, as LTspice 17.2.4 does,
/// probe `tests/decks/devprobe/samplehold_fb.net`). Reset at the attempt's first load, like
/// [`FlipGuard`]; without a second rise the follow state passes through unchanged.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct EdgeLatch {
    prev: bool,
    rises: u8,
    pub(crate) on: bool,
}

impl EdgeLatch {
    /// The follow state to use at load `iter` given the raw one.
    #[inline]
    pub(crate) fn step(&mut self, iter: u32, follow: bool) -> bool {
        if iter <= 1 {
            *self = EdgeLatch {
                prev: follow,
                rises: u8::from(follow),
                on: false,
            };
            return follow;
        }
        if self.on {
            return true;
        }
        if follow && !self.prev {
            self.rises = self.rises.saturating_add(1);
            self.on = self.rises >= 2;
        }
        self.prev = follow;
        follow
    }
}

/// Spec 14.3: the clamp's current-prediction CONVFAIL test at the iterate. `prev` = (v, I, G)
/// of the last load, `now` = (v, I, G) at this iterate, `tol` = (reltol, abstol, vntol). The
/// clamp current `I` against the last load's linear prediction `I0 + G0·(v − v0)`, within
/// `reltol·max(|Î|, |I|) + abstol` a miss within
/// `max(G0, G)·(reltol·max(|v|, |v0|) + vntol)` also passes (volt form). Only a knee crossing
/// misses (the law is linear on each side), by `G·|v − knee| <= G·|v − v0|`, so the volt form
/// passes it exactly when the node's own voltage test can: before, at rails far from 0 V
/// (2^17 V) the solve's rounding alone moved the iterate across the knee in a 2-cycle that no
/// step size breaks (Cout = 0), and every attempt at such a sample point failed.
#[inline]
pub(crate) fn clamp_convfail(
    prev: (f64, f64, f64),
    now: (f64, f64, f64),
    tol: (f64, f64, f64),
) -> bool {
    let ((v0, i0, g0), (v, i, g), (reltol, abstol, vntol)) = (prev, now, tol);
    let ihat = i0 + g0 * (v - v0);
    let miss = (ihat - i).abs();
    let itol = reltol * fs_spec::fmax(ihat.abs(), i.abs()) + abstol;
    let vtol = reltol * fs_spec::fmax(v.abs(), v0.abs()) + vntol;
    // NaN anywhere fails (both comparisons false)
    !(miss <= itol || miss <= fs_spec::fmax(g0, g) * vtol)
}

pub struct ShGroup {
    lanes: Vec<Lane>,
    /// Current columns I8/I7/I6 (`common::TermProbes`).
    probes: super::common::TermProbes,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the FSSPEC-2 S1 rule is on.
    s1: bool,
    last_op: bool,
    reltol: f64,
    abstol: f64,
    vntol: f64,
    counters: HoldCounters,
    /// Converged attempts (`accept`, before LTE) whose edge sample the latch kept (group total).
    latched: u64,
}

impl Lane {
    #[inline]
    fn ctl_bit(&self, x: &[f64]) -> (bool, f64) {
        let c = x[self.ctl as usize] - x[self.c as usize] - self.cfg.rf;
        (c >= 0.0, c)
    }
    #[inline]
    fn u(&self, x: &[f64]) -> f64 {
        x[self.a as usize] - x[self.b as usize]
    }
    /// Committed `(H, c)` from hist[0]; `None` without a stored state (`uic`).
    #[inline]
    fn committed(&self, hist0: &[f64]) -> Option<(f64, bool)> {
        let s = self.st as usize;
        (hist0[s + S_INIT] != 0.0).then(|| (hist0[s + S_H], hist0[s + S_C] != 0.0))
    }
    /// Trial `(H, follow)` at a transient point from the committed state.
    #[inline]
    fn trial(&self, hist0: &[f64], c: bool, u: f64, h: f64) -> (f64, bool) {
        match self.committed(hist0) {
            Some((hp, cp)) => self.cfg.next(hp, cp, c, u, h),
            // uic: the first point applies the OP rules (H = ic, no edge) [I]
            None => (self.cfg.ic, false),
        }
    }
}

impl Group for ShGroup {
    /// The edge latch lives within one Newton attempt.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        self.probes.names(sink);
    }
    fn probes_from_cells(&self) -> bool {
        true
    }
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        self.probes.ac(k)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vntol = cx.run.vntol;
    }

    fn eval_const(&self, out: &mut [f64]) {
        for l in &self.lanes {
            quad(out, &l.m_out, l.cfg.go);
        }
    }

    /// FSSPEC-2 S1 inside the load, with `fs_s1lanes=1` (else no rule): see
    /// `eval_iter`.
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
        let op = matches!(cx.mode.phase, Phase::DcOp | Phase::TranOp);
        self.last_op = op;
        let mut status = IterStatus::default();
        let (reltol, abstol, vntol) = (self.reltol, self.abstol, self.vntol);
        let s1 = cx.lin_check && self.s1;
        for l in &mut self.lanes {
            let s = l.st as usize;
            // FSSPEC-2 S1: the previous load (state0 on entry)
            let (init0, c0, v0, ic0, gc0) = (
                st.s0[s + S_INIT],
                st.s0[s + S_C],
                st.s0[s + S_V],
                st.s0[s + S_IC],
                st.s0[s + S_GC],
            );
            let (raw, cross) = l.ctl_bit(x);
            dec.bits[l.d_ctl as usize] = raw;
            dec.cross[l.d_ctl as usize] = cross;
            let (w, nc) = l.guard.step(cx.iter, u32::from(raw), &mut self.counters);
            let c = w != 0;
            status.noncon += u32::from(nc);
            let u = l.u(x);
            let (hv, follow) = if op {
                (l.cfg.ic, false)
            } else {
                let (hv, f) = l.trial(st.hist[0], c, u, cx.step.h);
                if !l.cfg.level && l.latch.step(cx.iter, f) && !f {
                    (u, true)
                } else {
                    (hv, f)
                }
            };
            st.s0[s + S_H] = hv;
            st.s0[s + S_C] = f64::from(u8::from(c || (follow && !l.cfg.level)));
            st.s0[s + S_INIT] = 1.0;
            // output: Thevenin V(c) + H behind Rout; following, H = V(a) - V(b) (a VCCS)
            let g = l.cfg.go;
            let gi = if follow { g } else { 0.0 };
            out[l.m_in[0] as usize] = -gi;
            out[l.m_in[1] as usize] = gi;
            out[l.m_in[2] as usize] = gi;
            out[l.m_in[3] as usize] = -gi;
            let isrc = if follow { 0.0 } else { hv * g };
            // clamp at the iterate (piecewise linear), current-prediction test
            let v = x[l.o as usize] - x[l.c as usize];
            let (icl, gcl) = l.cfg.clamp(v);
            let mut fail = false;
            if cx.mode.init == Init::Float {
                let prev = (st.s0[s + S_V], st.s0[s + S_IC], st.s0[s + S_GC]);
                fail = clamp_convfail(prev, (v, icl, gcl), (reltol, abstol, vntol));
            }
            l.convfail = fail;
            status.convfail += u32::from(fail);
            if s1 {
                // FSSPEC-2 S1: within one step the stamp is exact for an
                // unchanged control bit (follow: the input VCCS; hold: H does not depend on x),
                // so the load at x1 passes iff it saw a previous load, the control word used
                // equals the raw bit and the previous load's, and the clamp current matches the
                // previous load's linearization within reltol max(|icl|, |ic0|) + abstol.
                // Outside transient FLOAT: fail.
                let pass = !op
                    && cx.mode.init == Init::Float
                    && init0 != 0.0
                    && w == u32::from(raw)
                    && (c0 != 0.0) == c
                    && (icl - (ic0 + gc0 * (v - v0))).abs()
                        <= reltol * fs_spec::fmax(icl.abs(), ic0.abs()) + abstol;
                status.lin_fail += u32::from(!pass);
            }
            st.s0[s + S_V] = v;
            st.s0[s + S_IC] = icl;
            st.s0[s + S_GC] = gcl;
            quad(out, &l.m_cl, gcl);
            let ieq = icl - gcl * v;
            out[l.rhs[0] as usize] = isrc - ieq;
            out[l.rhs[1] as usize] = ieq - isrc;
            if !(isrc.is_finite() && ieq.is_finite()) {
                return Err(EvalError {
                    inst: l.inst,
                    what: "SAMPLEHOLD stamp not finite",
                });
            }
            dec.bits[l.d_follow as usize] = follow;
            dec.cross[l.d_follow as usize] = if follow { 1.0 } else { -1.0 };
            let (k0, k1) = (l.d_knee[0] as usize, l.d_knee[1] as usize);
            dec.bits[k0] = v > l.cfg.vhigh;
            dec.cross[k0] = v - l.cfg.vhigh;
            dec.bits[k1] = v < l.cfg.vlow;
            dec.cross[k1] = l.cfg.vlow - v;
        }
        Ok(status)
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for l in self.lanes.iter().filter(|l| l.convfail) {
            sink(l.inst);
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        let mut latched = 0;
        for l in &self.lanes {
            let s = l.st as usize;
            let (mut c, _) = l.ctl_bit(x);
            let hv = if self.last_op {
                l.cfg.ic
            } else if !l.cfg.level && l.latch.on {
                // the latched edge sample (EdgeLatch): H = u, the edge consumed
                c = true;
                latched += 1;
                l.u(x)
            } else {
                l.trial(st.hist[0], c, l.u(x), cx.h).0
            };
            st.s0[s + S_H] = hv;
            st.s0[s + S_C] = f64::from(u8::from(c));
            st.s0[s + S_INIT] = 1.0;
        }
        self.latched += latched;
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if let Some(l) = self.lanes.first() {
            if self.counters.holds > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold",
                    count: self.counters.holds,
                    message: "SAMPLEHOLD control-bit branch holds engaged (group total)",
                });
            }
            if self.counters.releases > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold-release",
                    count: self.counters.releases,
                    message: "SAMPLEHOLD branch holds released as inconsistent (group total)",
                });
            }
            if self.latched > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:SAMPLEHOLD:latch",
                    count: self.latched,
                    message: "SAMPLEHOLD edge samples latched against own-output feedback (converged attempts, incl. LTE-rejected)",
                });
            }
        }
    }
}

impl DeviceKind for SampleHold {
    fn key(&self) -> &'static str {
        "lt:adev:SAMPLEHOLD"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        is_type(ir, inst, "samplehold")
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let mut lanes = Vec::with_capacity(insts.len());
        let mut probes = super::common::TermProbes::default();
        for &i in insts {
            let (cfg, pins) = resolve(cx.circuit(), i)?;
            // n7 is always driven here (tied to com is refused), n6 is refused when driven
            probes.add(i, true);
            let (a, b, c) = (pins.n(1), pins.n(2), pins.com());
            let ctl = if cfg.level { pins.n(4) } else { pins.n(3) };
            let o = pins.n(7);
            let q = |cx: &mut dyn PlanCx, cl: Class| {
                [
                    cx.matrix(i, o, o, cl),
                    cx.matrix(i, o, c, cl),
                    cx.matrix(i, c, o, cl),
                    cx.matrix(i, c, c, cl),
                ]
            };
            let m_out = q(cx, Class::Const);
            let m_in = [
                cx.matrix(i, o, a, Class::Iter),
                cx.matrix(i, o, b, Class::Iter),
                cx.matrix(i, c, a, Class::Iter),
                cx.matrix(i, c, b, Class::Iter),
            ];
            let m_cl = q(cx, Class::Iter);
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, c, Class::Iter)];
            if cfg.cout > 0.0 {
                // a pin capacitor behind Rout, LTE-controlled (probe sh_edge A3: trapezoidal)
                cx.capacitance(i, o, c, cfg.cout, true);
            }
            let st = cx.states(i, NSTATE);
            let d_ctl = cx.crossing(i);
            let d_follow = cx.decision(i);
            let d_knee = [cx.decision(i), cx.decision(i)];
            lanes.push(Lane {
                inst: i,
                cfg,
                a,
                b,
                ctl,
                o,
                c,
                st,
                m_out,
                m_in,
                m_cl,
                rhs,
                d_ctl,
                d_follow,
                d_knee,
                guard: FlipGuard::default(),
                latch: EdgeLatch::default(),
                convfail: false,
            });
        }
        Ok(Some(Box::new(ShGroup {
            lanes,
            probes,
            s1: run.s1_lanes >= 1,
            last_op: true,
            reltol: run.reltol,
            abstol: run.abstol,
            vntol: run.vntol,
            counters: HoldCounters::default(),
            latched: 0,
        })))
    }
}
