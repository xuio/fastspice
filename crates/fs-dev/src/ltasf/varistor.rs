//! VARISTOR: a voltage-controlled symmetric clamp between n7 and n8.
//!
//! Control `u = V(n1) - V(n2)`; breakdown voltage `Vbr = table(-u)` with a table, else
//! `Vbr = 0` for `|u| < Vt` and `G*|u + Ref|` otherwise; with `v = V(n7) - V(n8)` the current
//! from n7 through the device to n8 is
//! `(v - Vbr)/Rclamp` for `v >= Vbr`, `(v + Vbr)/Rclamp` for `v <= -Vbr`, else 0, plus `v/Roff`.
//! Memoryless; implicit in Newton with the full Jacobian (the control pins included); the knees
//! are ordinary decisions (kinks), the `Vt` edge a discontinuity decision; convergence by the
//! current-prediction test (CONVFAIL), as the ideal diode.

use fs_ir::{InstId, UnknownId};

use super::common::{Params, Pins, is_type};
use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError, Group, Init,
    IterCx, IterStatus, Phase, PhaseCx, PlanCx, StateId, States, StepCx, Tier,
};

const KNOWN: &[&str] = &["rclamp", "roff", "rout", "g", "ref", "vt", "table"];

/// The static law of one instance (spec function shared by every tier).
#[derive(Clone, Debug, PartialEq)]
pub struct VaLaw {
    /// 1/Rclamp.
    pub gc: f64,
    /// 1/Roff (0 = none).
    pub goff: f64,
    pub g: f64,
    pub rf: f64,
    pub vt: f64,
    /// `(x, y)` points of the table (x non-decreasing), or empty for the `G|u + Ref|` law.
    pub tab: Vec<(f64, f64)>,
}

impl VaLaw {
    /// Breakdown voltage at control `u` and its derivative d(Vbr)/du.
    #[inline]
    pub fn vbr(&self, u: f64) -> (f64, f64) {
        if !self.tab.is_empty() {
            // the table reads -u = V(n2) - V(n1), constant beyond its ends (probes va_ctl,
            // va_tran); at a repeated x the left segment's end value (va_out A15)
            let x = -u;
            let n = self.tab.len();
            if x <= self.tab[0].0 {
                return (self.tab[0].1, 0.0);
            }
            if x >= self.tab[n - 1].0 {
                return (self.tab[n - 1].1, 0.0);
            }
            for k in 0..n - 1 {
                let (x0, y0) = self.tab[k];
                let (x1, y1) = self.tab[k + 1];
                if x <= x1 {
                    let s = (y1 - y0) / (x1 - x0);
                    return (y0 + s * (x - x0), -s);
                }
            }
            return (self.tab[n - 1].1, 0.0);
        }
        // |u| < Vt: no breakdown voltage (probe va_vt: the boundary itself uses G|u + Ref|)
        if u.abs() < self.vt {
            return (0.0, 0.0);
        }
        let s = u + self.rf;
        if s >= 0.0 {
            (self.g * s, self.g)
        } else {
            (-self.g * s, -self.g)
        }
    }

    /// Current n7 -> n8 at `v = V(n7) - V(n8)` and breakdown voltage `vbr`, with dI/dv and
    /// dI/dVbr. The branch order matters only for a negative Vbr (probe va_out A17/A18).
    #[inline]
    pub fn current(&self, v: f64, vbr: f64) -> (f64, f64, f64) {
        let (mut i, mut gv, gb) = if v >= vbr {
            ((v - vbr) * self.gc, self.gc, -self.gc)
        } else if v <= -vbr {
            ((v + vbr) * self.gc, self.gc, self.gc)
        } else {
            (0.0, 0.0, 0.0)
        };
        i += v * self.goff;
        gv += self.goff;
        (i, gv, gb)
    }

    /// Current at `(v, u)` and the conductances dI/dv, dI/du.
    #[inline]
    pub fn eval(&self, v: f64, u: f64) -> (f64, f64, f64, f64) {
        let (vbr, dvdu) = self.vbr(u);
        let (i, gv, gb) = self.current(v, vbr);
        (i, gv, gb * dvdu, vbr)
    }
}

/// Resolve one VARISTOR instance (spec 14.2).
pub fn resolve(ir: &fs_ir::Circuit, id: InstId) -> Result<(VaLaw, Pins), Decline> {
    let inst = &ir.instances[id as usize];
    let p = Params::read(id, inst, "VARISTOR", KNOWN)?;
    let pins = Pins::of(inst);
    // n6 conducts like a second clamp output (one probe point, va_pins A6): unmeasured
    if pins.conn(6).is_some() {
        return Err(p.refuse(
            "pin6",
            "VARISTOR n6 acts as a second clamp output (one probe point only): not supported",
        ));
    }
    // Rclamp 0 means the default 1 (va_out A3); Roff/Rout are one parameter, the last given
    // wins, 0 = none (va_out A6-A8)
    let rclamp = match p.get("rclamp") {
        None => 1.0,
        Some(0.0) => 1.0,
        Some(r) if r > 0.0 => r,
        Some(_) => return Err(p.bad_value("rclamp", "negative clamp resistance")),
    };
    let roff_key = inst
        .params
        .iter()
        .rev()
        .find(|q| q.key == "roff" || q.key == "rout")
        .map(|q| q.key.as_str());
    let goff = match roff_key.and_then(|k| p.get(k)) {
        None | Some(0.0) => 0.0,
        Some(r) if r > 0.0 => 1.0 / r,
        Some(_) => return Err(p.bad_value("roff", "negative off resistance")),
    };
    let mut tab = Vec::new();
    if let Some(t) = p.table() {
        if t.len() < 4 {
            return Err(p.refuse(
                "table",
                "a table needs at least two pairs (LTspice: fatal)", // probe va_err_tab1
            ));
        }
        if t.len() % 2 != 0 {
            return Err(p.refuse(
                "table",
                "a table needs pairs of numbers (LTspice: fatal)", // probe va_err_tabodd
            ));
        }
        for c in t.chunks(2) {
            tab.push((c[0], c[1]));
        }
        if tab.windows(2).any(|w| w[1].0 < w[0].0) {
            return Err(p.refuse(
                "table-order",
                "table x values must not decrease (LTspice's lookup of unsorted tables is \
                 position dependent)", // probe va_unsorted
            ));
        }
    }
    let law = VaLaw {
        gc: 1.0 / rclamp,
        goff,
        g: p.get("g").unwrap_or(1.0),
        rf: p.get("ref").unwrap_or(0.0),
        vt: p.get("vt").unwrap_or(0.0),
        tab,
    };
    Ok((law, pins))
}

pub struct Varistor;

// states of the last load (convergence test)
const S_V: u32 = 0;
const S_U: u32 = 1;
const S_I: u32 = 2;
const S_GV: u32 = 3;
const S_GU: u32 = 4;
const NSTATE: u32 = 5;

struct Lane {
    inst: InstId,
    law: VaLaw,
    o: UnknownId,
    c: UnknownId,
    a: UnknownId,
    b: UnknownId,
    st: StateId,
    /// rows o, c x cols o, c, a, b; then rhs o, c.
    m: [CellId; 8],
    rhs: [CellId; 2],
    /// knee v - Vbr, knee v + Vbr, Vt edge (only with Vt > 0 and no table).
    dec: [DecisionId; 2],
    dec_vt: Option<DecisionId>,
}

pub struct VaGroup {
    lanes: Vec<Lane>,
    /// Current columns I8/I7/I6 (`common::TermProbes`).
    probes: super::common::TermProbes,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the FSSPEC-2 S1 rule is on.
    s1: bool,
    reltol: f64,
    abstol: f64,
    convfail: Vec<bool>,
    staged_neg: u64,
    neg: u64,
}

impl Lane {
    #[inline]
    fn vu(&self, x: &[f64]) -> (f64, f64) {
        (
            x[self.o as usize] - x[self.c as usize],
            x[self.a as usize] - x[self.b as usize],
        )
    }
}

impl Group for VaGroup {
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
        let mut status = IterStatus::default();
        for (k, l) in self.lanes.iter().enumerate() {
            let s = l.st as usize;
            let (v, u) = l.vu(x);
            let (i, gv, gu, vbr) = l.law.eval(v, u);
            // current-prediction test against the last load (ideal-diode pattern)
            let mut fail = false;
            if cx.mode.init == Init::Float {
                let (v0, u0, i0, gv0, gu0) = (
                    st.s0[s + S_V as usize],
                    st.s0[s + S_U as usize],
                    st.s0[s + S_I as usize],
                    st.s0[s + S_GV as usize],
                    st.s0[s + S_GU as usize],
                );
                let ihat = i0 + gv0 * (v - v0) + gu0 * (u - u0);
                let tol = self.reltol * fs_spec::fmax(ihat.abs(), i.abs()) + self.abstol;
                fail = !((ihat - i).abs() <= tol);
                if cx.lin_check && self.s1 {
                    // FSSPEC-2 S1: the memoryless law against the previous
                    // load's linearization, within reltol max(|i|, |i0|) + abstol (a law jump
                    // at a negative breakdown voltage fails it); outside the transient: fail
                    let tol1 = self.reltol * fs_spec::fmax(i.abs(), i0.abs()) + self.abstol;
                    let pass = cx.mode.phase == Phase::Tran && (ihat - i).abs() <= tol1;
                    status.lin_fail += u32::from(!pass);
                }
            } else if cx.lin_check && self.s1 {
                status.lin_fail += 1;
            }
            self.convfail[k] = fail;
            status.convfail += u32::from(fail);
            st.s0[s + S_V as usize] = v;
            st.s0[s + S_U as usize] = u;
            st.s0[s + S_I as usize] = i;
            st.s0[s + S_GV as usize] = gv;
            st.s0[s + S_GU as usize] = gu;
            let ieq = i - gv * v - gu * u;
            if !(ieq.is_finite() && gv.is_finite() && gu.is_finite()) {
                return Err(EvalError {
                    inst: l.inst,
                    what: "VARISTOR stamp not finite",
                });
            }
            let vals = [gv, -gv, gu, -gu, -gv, gv, -gu, gu];
            for (c, val) in l.m.iter().zip(vals) {
                out[*c as usize] = val;
            }
            out[l.rhs[0] as usize] = -ieq;
            out[l.rhs[1] as usize] = ieq;
            let (d0, d1) = (l.dec[0] as usize, l.dec[1] as usize);
            dec.bits[d0] = v >= vbr;
            dec.cross[d0] = v - vbr;
            dec.bits[d1] = v <= -vbr;
            dec.cross[d1] = -vbr - v;
            if let Some(d) = l.dec_vt {
                let c = u.abs() - l.law.vt;
                dec.bits[d as usize] = c >= 0.0;
                dec.cross[d as usize] = c;
            }
        }
        Ok(status)
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for (l, f) in self.lanes.iter().zip(&self.convfail) {
            if *f {
                sink(l.inst);
            }
        }
    }

    fn accept(&mut self, _cx: &StepCx, x: &[f64], _st: &mut States) {
        // a negative breakdown voltage (G < 0, a negative table value) makes the law jump at
        // v = Vbr (probe va_out A17/A18): counted for the log
        self.staged_neg = 0;
        for l in &self.lanes {
            let (_, u) = l.vu(x);
            if l.law.vbr(u).0 < 0.0 {
                self.staged_neg += 1;
            }
        }
    }

    fn commit(&mut self, _cx: &StepCx) {
        self.neg += self.staged_neg;
        self.staged_neg = 0;
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if self.neg > 0 && !self.lanes.is_empty() {
            sink(&Diagnostic {
                inst: self.lanes[0].inst,
                key: "lt:adev:VARISTOR:negvbr",
                count: self.neg,
                message: "VARISTOR breakdown voltage below 0 at accepted points (the law jumps \
                          at v = Vbr; LTspice's branch order reproduced)",
            });
        }
    }
}

impl DeviceKind for Varistor {
    fn key(&self) -> &'static str {
        "lt:adev:VARISTOR"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        is_type(ir, inst, "varistor")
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
            let (law, pins) = resolve(cx.circuit(), i)?;
            probes.add(i, pins.conn(7).is_some());
            // n7 tied to com: no clamp (an unused pin)
            let Some(o) = pins.conn(7) else { continue };
            let (c, a, b) = (pins.com(), pins.n(1), pins.n(2));
            let mut m = [0; 8];
            for (k, (r, col)) in [
                (o, o),
                (o, c),
                (o, a),
                (o, b),
                (c, o),
                (c, c),
                (c, a),
                (c, b),
            ]
            .into_iter()
            .enumerate()
            {
                m[k] = cx.matrix(i, r, col, Class::Iter);
            }
            let rhs = [cx.rhs(i, o, Class::Iter), cx.rhs(i, c, Class::Iter)];
            let st = cx.states(i, NSTATE);
            let dec = [cx.decision(i), cx.decision(i)];
            let dec_vt = (law.tab.is_empty() && law.vt > 0.0).then(|| cx.decision(i));
            lanes.push(Lane {
                inst: i,
                law,
                o,
                c,
                a,
                b,
                st,
                m,
                rhs,
                dec,
                dec_vt,
            });
        }
        let n = lanes.len();
        Ok(Some(Box::new(VaGroup {
            lanes,
            probes,
            s1: run.s1_lanes >= 1,
            reltol: run.reltol,
            abstol: run.abstol,
            convfail: vec![false; n],
            staged_neg: 0,
            neg: 0,
        })))
    }
}
