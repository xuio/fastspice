//! Capacitor with series resistance as ONE branch (`C a b <c> Rser=<r>` under
//! the default `fs_crser=1`). The opt-out `.options fs_crser=0` keeps the
//! chain `a -[Rser]- c#n1 -[C]- b` of the front end, bit for bit as before.
//!
//! Why: in the chain the capacitor's companion conductance `ag0*C` (4e9 S for 20 uF at
//! h = 1e-14 s) sits in the KCL row of the internal node and of `b`. On a floating island
//! whose only ground path is weak, LU cancellation leaves `eps * ag0*C * v` of current noise
//! that a neighbouring LTE chases, and a smaller step makes it worse: the step crawls to the
//! floor (`tests/decks/crawl/island_crser.net`). LTspice 17.2.4 behaves as if C+Rser
//! were one branch whose conductance is bounded by 1/Rser (points vs Rser: 1n crawls, 1u..1
//! Ohm ~1.4k). Here the KCL rows only see the branch current
//! (`+-1`), so no conductance larger than 1/Rser enters a node row.
//!
//! - Unknowns: branch current `i` (a -> b through the element), no internal node (no
//!   `V(c#n1)`). Capacitor voltage `vc = v(a) - v(b) - Rser*i`, charge state `q = C*vc`
//!   declared with [`PlanCx::charge`] (LTE on q by the core, as for any charge).
//! - Values as the chain: `C = c * tc_factor * m`, `Rser/m` (elab's m-parasitics rule).
//! - Transient (trap/BE/Gear through the core's integration coefficients): `i = ag0*q + h`
//!   with the history current `h` (the core's `coeffs::history` formula), divided by `ag0*C`:
//!   row `v(a) - v(b) - (Rser + 1/(ag0*C))*i = -h/(ag0*C)` (STEP cells).
//! - Operating points: the capacitor is LTspice's OP conductance `G = CAP_OP_G*C`
//!   (as every netlist capacitor), plus the `ic=` hold `G_h = CAP_IC_HOLD_G` where
//!   [`crate::api::RunCx::ic_hold`] holds it: row `G*(v(a)-v(b)) - (1 + G*Rser)*i = G_h*ic`
//!   (undivided: G is tiny, the `-1` keeps the row well scaled).
//! - Transient init (`accept` at h = 0): `q = C*ic` under `uic` with `ic=`, else `C*vc`;
//!   current state 0 (the core's linear capacitors start the same way).
//! - AC: `jwC*(v(a)-v(b)) - (1 + jwC*Rser)*i = 0`; noise: Rser's thermal noise `4kT*Rser/m`
//!   as a series voltage source `e` at the circuit temperature; the row is scaled by jwC, so
//!   the row injection is `jwC*e`, PSD `(2*pi*f*C)^2 * 4kT*Rser/m` (the chain's
//!   synthetic resistor has no `temp=`/`noiseless` of its own), column `V(<cap>)`.
//! - `I(C)` is the branch unknown (the core reports branch unknowns).

use fs_ir::{InstId, InstKind, Method, UnknownId};

use crate::api::{
    CellId, Class, Decline, DeviceKind, Group, PhaseCx, PlanCx, StateId, States, StepCx,
};
use crate::linear::CAP_IC_HOLD_G;
use crate::memory::{Pack, Unpack};
use crate::params;

const PREFIX: &str = "lt:elem:C:rser";
const KNOWN: &[&str] = &[
    "value",
    "c",
    "rser",
    "ic",
    "tc",
    "tc1",
    "tc2",
    "temp",
    "noiseless",
];

/// `.options` keys this module understands (accepted by the core's option resolver).
pub const OPTIONS: &[&str] = &["fs_crser"];

pub struct CapRser;

struct Dev {
    inst: InstId,
    a: UnknownId,
    b: UnknownId,
    br: UnknownId,
    st: StateId,
    /// C * tc_factor * m.
    c: f64,
    /// Rser / m.
    r: f64,
    ic: Option<f64>,
    /// CONST: (a,i) (b,i).
    kcells: [CellId; 2],
    /// STEP: (i,a) (i,b) (i,i) rhs i.
    scells: [CellId; 4],
}

struct CrGroup {
    devs: Vec<Dev>,
    /// (instance, branch, psd) of the Rser thermal noise, as injected on the branch row.
    noise: Vec<(InstId, UnknownId, crate::api::noise::Psd)>,
    op: bool,
    hold: bool,
    uic: bool,
}

/// History current of a charge state (the core's `coeffs::history`, spec 4.3): Gear
/// `sum ag[k]*q_k`, BE `ag1*q1`, trap `-ag1*i1 - ag0*q1`; `i = ag0*q0 + h`.
#[inline]
fn history(cx: &StepCx, st: &States, q: usize, i: usize) -> f64 {
    let ag = &cx.ag;
    match (cx.method, cx.order) {
        (Method::Gear, o) => {
            let mut acc = 0.0;
            for k in (1..=o as usize).rev() {
                acc += ag[k] * st.hist[k - 1][q];
            }
            acc
        }
        (_, 1) => ag[1] * st.hist[0][q],
        _ => -ag[1] * st.hist[0][i] - ag[0] * st.hist[0][q],
    }
}

impl Group for CrGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    /// The charge with the capacitance it belongs to: with another one the voltage stays.
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for d in &self.devs {
            let mut p = Pack::default();
            p.f(d.c);
            sink(d.inst, p);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        _t: f64,
        w: &mut Unpack,
        s0: &mut [f64],
    ) -> Result<(), String> {
        let d = (self.devs.iter().find(|d| d.inst == inst)).ok_or("no such capacitor")?;
        let c = w.f()?;
        if c != d.c {
            let q = &mut s0[d.st as usize];
            *q = if c == 0.0 { 0.0 } else { d.c * (*q / c) };
        }
        w.end()
    }
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    fn noise_support(&self) -> bool {
        true
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(i, ..) in &self.noise {
            sink(i, "");
        }
    }
    fn ac_noise(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &States,
        sink: &mut dyn FnMut(u32, u32, u32, crate::api::noise::Psd),
    ) {
        for (k, &(_, br, psd)) in self.noise.iter().enumerate() {
            sink(k as u32, br, 0, psd);
        }
    }
    /// Small signal: `jwC*(v(a)-v(b)) - (1 + jwC*Rser)*i = 0` (no OP conductance, no hold:
    /// as the chain's capacitor, LTspice probe q6 `c_ac`).
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        {
            let g = ac.g(Class::Step);
            for d in &self.devs {
                let s = &d.scells;
                g[s[0] as usize] = 0.0;
                g[s[1] as usize] = 0.0;
                g[s[2] as usize] = -1.0;
            }
        }
        let c = ac.c(Class::Step);
        for d in &self.devs {
            let s = &d.scells;
            c[s[0] as usize] = d.c;
            c[s[1] as usize] = -d.c;
            c[s[2] as usize] = -(d.c * d.r);
        }
        Ok(())
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.op = cx.phase != crate::api::Phase::Tran;
        self.hold = cx.run.ic_hold(cx.phase);
        self.uic = cx.run.uic;
    }
    /// KCL incidence: the branch current leaves `a` and enters `b`.
    fn eval_const(&self, out: &mut [f64]) {
        for d in &self.devs {
            out[d.kcells[0] as usize] = 1.0;
            out[d.kcells[1] as usize] = -1.0;
        }
    }
    fn eval_step(&mut self, cx: &StepCx, st: &mut States, out: &mut [f64]) {
        for d in &self.devs {
            let s = &d.scells;
            if self.op {
                let gh = if self.hold && d.ic.is_some() {
                    CAP_IC_HOLD_G
                } else {
                    0.0
                };
                let g = fs_spec::defaults::CAP_OP_G.value * d.c + gh;
                out[s[0] as usize] = g;
                out[s[1] as usize] = -g;
                out[s[2] as usize] = -(1.0 + g * d.r);
                out[s[3] as usize] = gh * d.ic.unwrap_or(0.0);
            } else {
                let gc = cx.ag[0] * d.c;
                let h = history(cx, st, d.st as usize, (d.st + 1) as usize);
                out[s[0] as usize] = 1.0;
                out[s[1] as usize] = -1.0;
                out[s[2] as usize] = -(d.r + 1.0 / gc);
                out[s[3] as usize] = -(h / gc);
            }
        }
    }
    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut States,
    ) -> Option<bool> {
        Some(true)
    }
    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        let init = cx.h == 0.0;
        for d in &self.devs {
            let (q, i) = (d.st, d.st + 1);
            let vc = x[d.a as usize] - x[d.b as usize] - d.r * x[d.br as usize];
            st.s0[q as usize] = match d.ic {
                Some(ic) if init && self.uic => d.c * ic,
                _ => d.c * vc,
            };
            if init {
                st.s0[i as usize] = 0.0;
            } else {
                crate::api::integrate(cx, st, q, i, 0.0);
            }
        }
    }
}

impl DeviceKind for CapRser {
    fn key(&self) -> &'static str {
        PREFIX
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::CapRser
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (temp, tnom) = (cx.run().temp, cx.run().tnom);
        let mut devs = Vec::new();
        let mut noise = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, KNOWN, PREFIX)?;
            let c0 = match params::opt_num(&inst, i, "c", PREFIX)? {
                Some(v) => Some(v),
                None => params::opt_num(&inst, i, "value", PREFIX)?,
            };
            let r0 = params::opt_num(&inst, i, "rser", PREFIX)?;
            let ic = params::opt_num(&inst, i, "ic", PREFIX)?;
            let m = inst.m;
            let (Some(c0), Some(r0)) = (c0, r0) else {
                return Err(Decline::new(
                    format!("{PREFIX}:novalue"),
                    Some(i),
                    format!("{}: no capacitance or Rser", inst.name),
                ));
            };
            let c = c0 * params::tc_factor(&inst, temp, tnom) * m;
            let r = r0 / m;
            // elab makes the branch only for a finite positive Rser; a zero or negative C
            // would make `1/(ag0*C)` meaningless
            if !(c.is_finite() && c > 0.0 && r.is_finite() && r > 0.0)
                || ic.is_some_and(|v| !v.is_finite())
            {
                return Err(Decline::new(
                    format!("{PREFIX}:value"),
                    Some(i),
                    format!("{}: C and Rser must be finite and positive", inst.name),
                ));
            }
            let Some(br) = inst.branch else {
                return Err(Decline::new(
                    format!("{PREFIX}:branch"),
                    Some(i),
                    format!("{}: no branch unknown", inst.name),
                ));
            };
            let (a, b) = (inst.terminals[0], inst.terminals[1]);
            let kcells = [
                cx.matrix(i, a, br, Class::Const),
                cx.matrix(i, b, br, Class::Const),
            ];
            let scells = [
                cx.matrix(i, br, a, Class::Step),
                cx.matrix(i, br, b, Class::Step),
                cx.matrix(i, br, br, Class::Step),
                cx.rhs(i, br, Class::Step),
            ];
            let st = cx.states(i, 2);
            cx.charge(i, st, st + 1);
            // the AC branch row is `jwC*(v(a)-v(b)) - (1 + jwC*Rser)*i = jwC*e` for a series
            // source `e` (4kT*Rser V^2/Hz): the row sees `|2*pi*f*C|^2 * 4kT*Rser`, an f^2 PSD
            // (`num / (den * f^-2)`)
            let w = 2.0 * std::f64::consts::PI * c;
            noise.push((
                i,
                br,
                crate::api::noise::Psd::OverPowF {
                    num: crate::api::noise::thermal(temp, r),
                    den: 1.0 / (w * w),
                    ef: -2.0,
                },
            ));
            devs.push(Dev {
                inst: i,
                a,
                b,
                br,
                st,
                c,
                r,
                ic,
                kcells,
                scells,
            });
        }
        Ok(Some(Box::new(CrGroup {
            devs,
            noise,
            op: true,
            hold: false,
            uic: false,
        })))
    }
}
