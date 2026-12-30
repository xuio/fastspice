//! MODULATOR: voltage-controlled oscillator / modulator.
//!
//! FM `u = V(n1) - V(n8)` (n1 tied to com reads 1), frequency `f = space + (mark - space)*u`;
//! AM `a = V(n2) - V(n8)` (tied: 1); enable n3: `V(n3) - V(n8) >= Ref` (default 0.5; tied:
//! always enabled). Phase `phi` (state): 0 at the OP; the first transient point keeps it; later
//! `phi += 2*pi*h*f` (backward Euler, `f` at the point, implicit in Newton) unless the point and
//! the previous one are both disabled. Outputs (Thevenin behind Rout, default 1): enabled,
//! n7 = `mid + half*a*sin(phi)`, n6 = `mid + half*a*cos(phi)` with `mid = (Vhigh+Vlow)/2`,
//! `half = (Vhigh-Vlow)/2` (defaults 1, -1); disabled, both `Vlow`. After an enabled accepted
//! point the next step is at most `0.2/(2*pi*|f|)` when both outputs are driven, and at most
//! `(pi/8)/(2*pi*|f|) = 1/(16*|f|)` when one output is tied to com (LTspice's 16 points per cycle).

use std::f64::consts::PI;

use fs_ir::{InstId, UnknownId};

use crate::api::Init;

use super::common::{FlipGuard, HoldCounters, Params, Pins, is_type, quad};
use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group,
    IterCx, IterStatus, Phase, PlanCx, StateId, States, StepCx, Tier,
};

const KNOWN: &[&str] = &["space", "mark", "vhigh", "vlow", "ref", "rout", "tripdt"];
const TWO_PI: f64 = 2.0 * PI;
/// Phase advance per step bound (probes mo_step, mo_negf: h = 0.2/(2*pi*|f_prev|)), both
/// outputs driven.
pub const DPHI_MAX: f64 = 0.2;
/// Phase advance per step bound with one output tied to com (probes mo_tied, mo_tied7: LTspice
/// has no 0.2 cap there and takes 16 points per cycle, phase-adaptive 0.23..0.73 rad; we bound
/// at its mean, pi/8, i.e. h = 1/(16*|f_prev|)).
pub const DPHI_TIED: f64 = PI / 8.0;

#[derive(Clone, Debug, PartialEq)]
pub struct MoCfg {
    pub space: f64,
    pub mark: f64,
    pub vhigh: f64,
    pub vlow: f64,
    pub rf: f64,
    /// 1/Rout.
    pub go: f64,
}

impl MoCfg {
    #[inline]
    pub fn freq(&self, u: f64) -> f64 {
        self.space + (self.mark - self.space) * u
    }
    /// `(sin output, cos output)` relative to com and their derivatives with respect to the
    /// phase and the AM input (spec 14.4).
    #[inline]
    pub fn outputs(&self, en: bool, phi: f64, a: f64) -> ([f64; 2], [f64; 2], [f64; 2]) {
        if !en {
            return ([self.vlow; 2], [0.0; 2], [0.0; 2]);
        }
        let mid = (self.vhigh + self.vlow) / 2.0;
        let half = (self.vhigh - self.vlow) / 2.0;
        let (s, c) = fs_libm::sincos(phi);
        (
            [mid + half * a * s, mid + half * a * c],
            [half * a * c, -half * a * s],
            [half * s, half * c],
        )
    }
}

/// Resolve one MODULATOR instance (spec 14.4).
pub fn resolve(ir: &fs_ir::Circuit, id: InstId) -> Result<(MoCfg, Pins), Decline> {
    let inst = &ir.instances[id as usize];
    let p = Params::read(id, inst, "MODULATOR", KNOWN)?;
    let pins = Pins::of(inst);
    for k in [4, 5] {
        if pins.conn(k).is_some() {
            return Err(p.refuse(
                &format!("pin{k}"),
                format!("MODULATOR n{k} is not measured"),
            ));
        }
    }
    let mark = p.get("mark").ok_or_else(|| {
        p.refuse(
            "mark",
            "MODULATOR needs mark (LTspice: fatal \"Missing mark frequency\")",
        )
    })?;
    let space = p.get("space").ok_or_else(|| {
        p.refuse(
            "space",
            "MODULATOR needs space (LTspice: fatal \"Missing space frequency\")",
        )
    })?;
    let rout = match p.get("rout") {
        None => 1.0,
        Some(r) if r > 0.0 => r,
        Some(_) => return Err(p.bad_value("rout", "Rout <= 0 is not measured")),
    };
    if let Some(t) = p.get("tripdt") {
        // accepted, no effect on the steps (probe mo_levels A7)
        if t < 0.0 {
            return Err(p.bad_value("tripdt", "negative value"));
        }
    }
    let (vhigh, vlow) = (p.get("vhigh").unwrap_or(1.0), p.get("vlow").unwrap_or(-1.0));
    if vhigh < vlow {
        return Err(p.bad_value("vhigh", "Vhigh below Vlow is not measured"));
    }
    Ok((
        MoCfg {
            space,
            mark,
            vhigh,
            vlow,
            rf: p.get("ref").unwrap_or(0.5),
            go: 1.0 / rout,
        },
        pins,
    ))
}

pub struct Modulator;

const S_PHI: usize = 0;
const S_EN: usize = 1; // enable bit at the point
const S_F: usize = 2; // frequency at the point (step bound)
const S_FIRST: usize = 3; // 1: the OP state; the next point keeps the phase
const S_INIT: usize = 4;
const NSTATE: u32 = 5;

/// One driven output pin (n7: sin, n6: cos).
struct Out {
    /// 0 = sin (n7), 1 = cos (n6).
    which: usize,
    /// CONST: Rout quad (p, c).
    m_out: [CellId; 4],
    /// ITER: (p,c) (c,c) [Jacobian through com], (p,fm) (c,fm), (p,am) (c,am).
    m_j: [CellId; 6],
    rhs: [CellId; 2],
}

struct Lane {
    inst: InstId,
    cfg: MoCfg,
    c: UnknownId,
    fm: Option<UnknownId>,
    am: Option<UnknownId>,
    en: Option<UnknownId>,
    outs: Vec<Out>,
    st: StateId,
    d_en: Option<(DecisionId, DecisionId)>,
    guard: FlipGuard,
    /// FSSPEC-2 S1: the last load's linearization, `None` after an OP load.
    lin: Option<MoLin>,
}

/// FSSPEC-2 S1: one load's Thevenin voltages per output and their gradients in `u` and `a`.
#[derive(Clone, Copy, Debug)]
struct MoLin {
    v: [f64; 2],
    gu: [f64; 2],
    ga: [f64; 2],
    u: f64,
    a: f64,
    en: bool,
}

pub struct MoGroup {
    lanes: Vec<Lane>,
    /// Per lane, the function test of the last load failed.
    cf: Vec<bool>,
    /// Current columns I8/I7/I6 (`common::TermProbes`) and, per probe, the cells of an
    /// output pin's current (`AcProbe::Cells`; empty for I8).
    probes: super::common::TermProbes,
    probe_cells: Vec<Vec<(Class, CellId, f64)>>,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the FSSPEC-2 S1 rule is on.
    s1: bool,
    last_op: bool,
    counters: HoldCounters,
}

/// Committed or trial state.
#[derive(Clone, Copy, Debug, PartialEq)]
struct MoState {
    phi: f64,
    en: bool,
    first: bool,
}

impl Lane {
    #[inline]
    fn rel(&self, x: &[f64], n: Option<UnknownId>, tied: f64) -> f64 {
        match n {
            Some(n) => x[n as usize] - x[self.c as usize],
            None => tied,
        }
    }
    #[inline]
    fn en_bit(&self, x: &[f64]) -> (bool, f64) {
        match self.en {
            Some(n) => {
                let c = x[n as usize] - x[self.c as usize] - self.cfg.rf;
                (c >= 0.0, c)
            }
            None => (true, 1.0),
        }
    }
    #[inline]
    fn committed(&self, hist0: &[f64]) -> MoState {
        let s = self.st as usize;
        if hist0[s + S_INIT] == 0.0 {
            // uic: the first point applies the OP rules [I]
            return MoState {
                phi: 0.0,
                en: false,
                first: true,
            };
        }
        MoState {
            phi: hist0[s + S_PHI],
            en: hist0[s + S_EN] != 0.0,
            first: hist0[s + S_FIRST] != 0.0,
        }
    }
    /// The phase at a transient point and whether it advanced (spec 14.4).
    #[inline]
    fn advance(&self, c: &MoState, en: bool, f: f64, h: f64) -> (f64, bool) {
        if !c.first && (en || c.en) {
            (c.phi + TWO_PI * h * f, true)
        } else {
            (c.phi, false)
        }
    }
    fn store(&self, s0: &mut [f64], phi: f64, en: bool, f: f64, first: bool) {
        let s = self.st as usize;
        s0[s + S_PHI] = phi;
        s0[s + S_EN] = f64::from(u8::from(en));
        s0[s + S_F] = f;
        s0[s + S_FIRST] = f64::from(u8::from(first));
        s0[s + S_INIT] = 1.0;
    }
}

impl Group for MoGroup {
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
    fn ac_probe_cells(&self, k: usize, sink: &mut dyn FnMut(Class, CellId, f64)) {
        for &(cl, c, sg) in &self.probe_cells[k] {
            sink(cl, c, sg);
        }
    }
    fn eval_const(&self, out: &mut [f64]) {
        for l in &self.lanes {
            for o in &l.outs {
                quad(out, &o.m_out, l.cfg.go);
            }
        }
    }

    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (l, &cf) in self.lanes.iter().zip(&self.cf) {
            if cf {
                sink(l.inst);
            }
        }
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
        for (l, cf) in self.lanes.iter_mut().zip(&mut self.cf) {
            let (raw, cross) = l.en_bit(x);
            if let Some((dc, dg)) = l.d_en {
                dec.bits[dc as usize] = raw;
                dec.cross[dc as usize] = cross;
                dec.bits[dg as usize] = raw;
                dec.cross[dg as usize] = cross;
            }
            let (w, nc) = l.guard.step(cx.iter, u32::from(raw), &mut self.counters);
            let en = w != 0;
            status.noncon += u32::from(nc);
            let u = l.rel(x, l.fm, 1.0);
            let a = l.rel(x, l.am, 1.0);
            let f = l.cfg.freq(u);
            let (phi, adv) = if op {
                (0.0, false)
            } else {
                let c = l.committed(st.hist[0]);
                l.advance(&c, en, f, cx.step.h)
            };
            l.store(st.s0, phi, en, f, op);
            let (v, dphi, da) = l.cfg.outputs(en, phi, a);
            // d(phi)/du through the frequency (only when the phase advanced at this point)
            let dphidu = if adv && l.fm.is_some() {
                TWO_PI * cx.step.h * (l.cfg.mark - l.cfg.space)
            } else {
                0.0
            };
            let g = l.cfg.go;
            let gus = [0, 1].map(|k| dphi[k] * dphidu);
            let gas = [0, 1].map(|k| if l.am.is_some() { da[k] } else { 0.0 });
            if cx.lin_check && self.s1 {
                // FSSPEC-2 S1: the Thevenin voltage of every output against the
                // previous load's linearization in u and a, within reltol max(|v1|, |v0|) +
                // vntol (a voltage law, as B-source voltages); the enable word used must be the
                // raw bit at x1 and the previous load's (else the phase rule differs). Outside
                // transient FLOAT or without a previous transient load: fail.
                let (rt, vn) = (cx.step.run.reltol, cx.step.run.vntol);
                let pass = !op
                    && cx.mode.init == Init::Float
                    && w == u32::from(raw)
                    && l.lin.is_some_and(|p| {
                        p.en == en
                            && l.outs.iter().all(|o| {
                                let k = o.which;
                                let hat = p.v[k] + p.gu[k] * (u - p.u) + p.ga[k] * (a - p.a);
                                (v[k] - hat).abs()
                                    <= rt * fs_spec::fmax(v[k].abs(), p.v[k].abs()) + vn
                            })
                    });
                status.lin_fail += u32::from(!pass);
            }
            // The same residual as the convergence test (an enable change is NONCON)
            *cf = cx.fn_test()
                && l.lin.is_some_and(|p| {
                    p.en == en
                        && l.outs.iter().any(|o| {
                            let k = o.which;
                            let hat = p.v[k] + p.gu[k] * (u - p.u) + p.ga[k] * (a - p.a);
                            !((v[k] - hat).abs()
                                <= cx.step.run.reltol * fs_spec::fmax(v[k].abs(), p.v[k].abs())
                                    + cx.step.run.vntol)
                        })
                });
            status.convfail += u32::from(*cf);
            l.lin = (!op).then_some(MoLin {
                v,
                gu: gus,
                ga: gas,
                u,
                a,
                en,
            });
            for o in &l.outs {
                let gu = gus[o.which];
                let ga = gas[o.which];
                // J = g*(V(p) - V(c) - Vt(x)), Vt linearized in u = V(fm)-V(c), a = V(am)-V(c)
                let jc = g * (gu + ga);
                out[o.m_j[0] as usize] = jc;
                out[o.m_j[1] as usize] = -jc;
                out[o.m_j[2] as usize] = -g * gu;
                out[o.m_j[3] as usize] = g * gu;
                out[o.m_j[4] as usize] = -g * ga;
                out[o.m_j[5] as usize] = g * ga;
                let i = g * (v[o.which] - gu * u - ga * a);
                if !i.is_finite() {
                    return Err(EvalError {
                        inst: l.inst,
                        what: "MODULATOR stamp not finite",
                    });
                }
                out[o.rhs[0] as usize] = i;
                out[o.rhs[1] as usize] = -i;
            }
        }
        Ok(status)
    }

    /// FSSPEC-2 S1 inside the load, with `fs_s1lanes=1` (else no rule): see
    /// `eval_iter`.
    fn lin_check(&self) -> bool {
        self.s1
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        for l in &self.lanes {
            let (en, _) = l.en_bit(x);
            let f = l.cfg.freq(l.rel(x, l.fm, 1.0));
            if self.last_op {
                l.store(st.s0, 0.0, en, f, true);
                continue;
            }
            let c = l.committed(st.hist[0]);
            let (phi, _) = l.advance(&c, en, f, cx.h);
            // keep the committed phase in [0, 2*pi) (sin/cos argument precision) [I]
            let phi = phi - TWO_PI * (phi / TWO_PI).floor();
            l.store(st.s0, phi, en, f, false);
        }
    }

    fn max_step(&self, _cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        let mut lim = f64::INFINITY;
        for l in &self.lanes {
            let s = l.st as usize;
            // only after an enabled point (probe mo_step: no bound while disabled)
            if st.s0[s + S_EN] == 0.0 {
                continue;
            }
            let f = st.s0[s + S_F].abs();
            if f > 0.0 {
                // one output tied to com (not driven): LTspice's 16-points-per-cycle law
                let dphi = if l.outs.len() == 2 {
                    DPHI_MAX
                } else {
                    DPHI_TIED
                };
                lim = fs_spec::fmin(lim, dphi / (TWO_PI * f));
            }
        }
        lim
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if let Some(l) = self.lanes.first() {
            if self.counters.holds > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold",
                    count: self.counters.holds,
                    message: "MODULATOR enable-bit branch holds engaged (group total)",
                });
            }
            if self.counters.releases > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:adev:hold-release",
                    count: self.counters.releases,
                    message: "MODULATOR branch holds released as inconsistent (group total)",
                });
            }
        }
    }
}

impl DeviceKind for Modulator {
    fn key(&self) -> &'static str {
        "lt:adev:MODULATOR"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        is_type(ir, inst, "modulator")
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut lanes = Vec::with_capacity(insts.len());
        let mut probes = super::common::TermProbes::default();
        let mut probe_cells = Vec::new();
        for &i in insts {
            let (cfg, pins) = resolve(cx.circuit(), i)?;
            let c = pins.com();
            probes.add(i, false);
            probe_cells.push(Vec::new());
            let (fm, am, en) = (pins.conn(1), pins.conn(2), pins.conn(3));
            let mut outs = Vec::new();
            for (n, which) in [(7usize, 0usize), (6, 1)] {
                let Some(p) = pins.conn(n) else { continue };
                let m_out = [
                    cx.matrix(i, p, p, Class::Const),
                    cx.matrix(i, p, c, Class::Const),
                    cx.matrix(i, c, p, Class::Const),
                    cx.matrix(i, c, c, Class::Const),
                ];
                // inputs tied to com have no Jacobian cells (ground -> discard as well)
                let fm_n = fm.unwrap_or(0);
                let am_n = am.unwrap_or(0);
                let m_j = [
                    cx.matrix(i, p, c, Class::Iter),
                    cx.matrix(i, c, c, Class::Iter),
                    cx.matrix(i, p, fm_n, Class::Iter),
                    cx.matrix(i, c, fm_n, Class::Iter),
                    cx.matrix(i, p, am_n, Class::Iter),
                    cx.matrix(i, c, am_n, Class::Iter),
                ];
                let rhs = [cx.rhs(i, p, Class::Iter), cx.rhs(i, c, Class::Iter)];
                // the pin's current: its own row's cells, or with the pin on ground the com
                // row's negated (the output stage is a two-terminal element p..com)
                let (r, sg) = if p == fs_ir::GROUND {
                    (1, -1.0)
                } else {
                    (0, 1.0)
                };
                let cells = [
                    (Class::Const, m_out[2 * r]),
                    (Class::Const, m_out[2 * r + 1]),
                    (Class::Iter, m_j[r]),
                    (Class::Iter, m_j[2 + r]),
                    (Class::Iter, m_j[4 + r]),
                    (Class::Iter, rhs[r]),
                ];
                let name = if which == 0 { "I7" } else { "I6" };
                probes.push(i, name, crate::api::AcProbe::Cells);
                probe_cells.push(
                    (cells.into_iter())
                        .filter(|&(_, c)| c != crate::api::DISCARD)
                        .map(|(cl, c)| (cl, c, sg))
                        .collect(),
                );
                outs.push(Out {
                    which,
                    m_out,
                    m_j,
                    rhs,
                });
            }
            let st = cx.states(i, NSTATE);
            let d_en = en.map(|_| (cx.crossing(i), cx.decision(i)));
            lanes.push(Lane {
                inst: i,
                cfg,
                c,
                fm,
                am,
                en,
                outs,
                st,
                d_en,
                guard: FlipGuard::default(),
                lin: None,
            });
        }
        let cf = vec![false; lanes.len()];
        Ok(Some(Box::new(MoGroup {
            lanes,
            probes,
            probe_cells,
            s1: cx.run().s1_lanes >= 1,
            last_op: true,
            counters: HoldCounters::default(),
            cf,
        })))
    }
}
