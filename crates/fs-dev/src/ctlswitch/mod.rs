//! Controlled switches beyond LTspice `SW`, as LTspice reads them (D16):
//! - [`PSwitch`]: `S p n cp cn <VSWITCH model>` (PSpice voltage switch);
//! - [`PCSwitch`]: `W p n Vctl <ISWITCH model>` (PSpice current switch);
//! - [`LtCSwitch`]: `W p n Vctl <CSW model>` (LTspice current switch).
//!
//! Evidence: probes `ps_dc`, `ps_tran`, `pcs_dc`, `cs_dc`, `cs_tran`, `k1_gmin`. In short:
//! - VSWITCH/ISWITCH: `ln R` is the PSpice log-cubic between Voff and Von (Ioff, Ion), which
//!   equals LTspice's smooth SW (`Vh < 0`) with `Vt = (Von+Voff)/2`, `|Vh| = |Von-Voff|/2`, the
//!   control negated when `Von < Voff`; `Von = Voff`: sharp (`on` iff control > Von). No
//!   hysteresis. Defaults Ron = 1, Roff = 1/gmin, Von = 1 V, Voff = 0 (Ion = 1 mA, Ioff = 0).
//! - CSW: LTspice's SW law on the control current (`It`, `Ih`; [`crate::switch::next_state`],
//!   [`crate::switch::smooth`]), defaults Ron = 1, Roff = 1/gmin, It = Ih = 0.
//! - gmin in parallel for S (VSWITCH) only; W (CSW, ISWITCH) has none.
//! - The conductance functions are the shared spec functions of `crate::switch`.
//! - `.noise`: `4kT*G` of the load's conductance (S with gmin, W without); a
//!   smooth W declines (see `CsGroup::noise_support`); `noiseless` on VSWITCH only.

use fs_ir::{InstId, InstKind, UnknownId};

use crate::api::{
    CellId, Class, DecisionId, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx,
    IterStatus, Phase, PhaseCx, PlanCx, StateId, States, Tier,
};
use crate::params;
use crate::switch::{SmoothConsts, next_state};

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ctl {
    /// Control voltage `x[cp] - x[cn]`.
    V(UnknownId, UnknownId),
    /// Control current = branch unknown of the controlling source.
    I(UnknownId),
}

/// Normalized switch law on `c = sign * control`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Law {
    pub sign: f64,
    pub vt: f64,
    /// < 0: smooth over `vt ± |vh|`; 0: sharp; > 0: hysteresis.
    pub vh: f64,
    pub ron: f64,
    pub roff: f64,
}

impl Law {
    /// PSpice VSWITCH/ISWITCH thresholds (`on`, `off`) as LTspice reads them.
    pub fn pspice(on: f64, off: f64, ron: f64, roff: f64) -> Law {
        if on == off {
            return Law {
                sign: 1.0,
                vt: on,
                vh: 0.0,
                ron,
                roff,
            };
        }
        let sign = if on > off { 1.0 } else { -1.0 };
        let (on, off) = (sign * on, sign * off);
        Law {
            sign,
            vt: 0.5 * (on + off),
            vh: -(0.5 * (on - off)),
            ron,
            roff,
        }
    }
}

pub struct PSwitch;
pub struct PCSwitch;
pub struct LtCSwitch;

/// Most ITER cells of a lane: (p,p) (p,n) (n,p) (n,n), 4 control columns, 2 rhs.
const MAX_CELLS: usize = 10;

struct Lane {
    inst: InstId,
    p: UnknownId,
    n: UnknownId,
    ctl: Ctl,
    law: Law,
    /// The smooth law's parameter-only terms (`smooth` with them hoisted: same bits).
    sm: SmoothConsts,
    /// gmin in parallel (S only).
    gpar: bool,
    /// VSWITCH model flag `noiseless` (no `.noise` column; W ignores the flag as LTspice).
    noiseless: bool,
    /// LTspice reports `I(S)` as the current from n to p, `I(W)` from p to n.
    cur_sign: f64,
    st: StateId,
    dec: Option<DecisionId>,
    /// (p,p) (p,n) (n,p) (n,n) [smooth: control columns of rows p then n, rhs p, rhs n].
    /// (the first `nc` entries are used; fixed arrays: no heap indirection per lane)
    cells: [CellId; MAX_CELLS],
    nc: usize,
    last: [u64; 6],
    post: f64,
    have_last: bool,
    /// The stamp of the last evaluation, `nc` values; the unused tail stays 0.0.
    stamp: [f64; MAX_CELLS],
    noncon: bool,
    bit: bool,
    cross: f64,
}

struct CsGroup {
    /// `(evaluated, total)` lanes of the last load (diagnostic, `Group::eval_lanes`).
    evald: (u32, u32),
    lanes: Vec<Lane>,
    gmin: f64,
    key: [u64; 1],
    key_valid: bool,
    /// The phase of the loads (`currents` re-evaluates a smooth lane at DCOP).
    phase: Phase,
}

impl Lane {
    /// The conductance of the last load from the lane's state: smooth `g` (state, the
    /// parallel gmin included), hard `1/R` of the state's position plus the parallel gmin.
    fn op_g(&self, gmin: f64, st: &States) -> f64 {
        let s = self.st as usize;
        if self.law.vh < 0.0 {
            st.s0[s]
        } else {
            let gp = if self.gpar { gmin } else { 0.0 };
            (if st.s0[s] > 0.5 {
                1.0 / self.law.ron
            } else {
                1.0 / self.law.roff
            }) + gp
        }
    }

    fn control(&self, x: &[f64]) -> f64 {
        match self.ctl {
            Ctl::V(a, b) => x[a as usize] - x[b as usize],
            Ctl::I(br) => x[br as usize],
        }
    }

    /// Conductance (with the parallel gmin) and on/off state at control `c` (normalized).
    fn conductance(&self, gmin: f64, c: f64, prev_on: bool) -> (f64, f64, bool) {
        let gp = if self.gpar { gmin } else { 0.0 };
        let l = &self.law;
        if l.vh < 0.0 {
            let (g, dg) = self.sm.eval(c);
            (g + gp, dg, false)
        } else {
            let on = next_state(c, l.vt, l.vh, prev_on);
            let g = if on { 1.0 / l.ron } else { 1.0 / l.roff };
            (g + gp, 0.0, on)
        }
    }

    /// Scalar spec evaluation (T0 and T1).
    fn eval(&mut self, gmin: f64, cx: &IterCx, x: &[f64], st: &mut States) {
        let s = self.st as usize;
        let ctl = self.control(x);
        let c = self.law.sign * ctl;
        let prev = st.hist[0][s] > 0.5;
        let (g, dg, on) = self.conductance(gmin, c, prev);
        self.stamp[..4].copy_from_slice(&[g, -g, -g, g]);
        if self.law.vh < 0.0 {
            let v = x[self.p as usize] - x[self.n as usize];
            // d i / d control = dg/dc * sign * v
            let dgv = dg * self.law.sign * v;
            let ieq = -(dgv * ctl);
            match self.ctl {
                Ctl::V(..) => self.stamp[4..10].copy_from_slice(&[dgv, -dgv, -dgv, dgv, -ieq, ieq]),
                Ctl::I(_) => self.stamp[4..8].copy_from_slice(&[dgv, -dgv, -ieq, ieq]),
            }
            self.noncon = false;
            st.s0[s] = g;
        } else {
            let was = st.s0[s] > 0.5;
            self.noncon = cx.mode.init == Init::Float && was != on;
            st.s0[s] = if on { 1.0 } else { 0.0 };
            self.bit = on;
            let l = &self.law;
            self.cross = if l.vh > 0.0 {
                if on {
                    c - (l.vt - l.vh)
                } else {
                    c - (l.vt + l.vh)
                }
            } else {
                c - l.vt
            };
        }
    }
}

impl Group for CsGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn eval_lanes(&self) -> Option<(u32, u32)> {
        Some(self.evald)
    }
    /// NONCON here is an on/off region flip, not voltage limiting (limiting cut, 4.2 16).
    fn noncon_class(&self) -> crate::api::NonconClass {
        crate::api::NonconClass::Flip
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// `I()` of VSWITCH flows from the second terminal to the first (`cur_sign` < 0).
    /// LTspice's AC matrix has no control dependence for current-controlled switches (ISWITCH,
    /// probe `tests/decks/ac/ac_vsw`: W1's output stays 0 with AC on the control current): the
    /// control column of the smooth law is dropped, the conductance at the OP stays. VSWITCH
    /// keeps its control transconductance (same probe; LTspice's is 1.0 % smaller, open).
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), EvalError> {
        let g = ac.g(Class::Iter);
        for l in &self.lanes {
            if l.nc > 4 && matches!(l.ctl, Ctl::I(_)) {
                for &c in &l.cells[4..l.nc - 2] {
                    g[c as usize] = 0.0;
                }
            }
        }
        Ok(())
    }
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        crate::api::AcProbe::Terminal(if self.lanes[k].cur_sign < 0.0 { 1 } else { 0 })
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.gmin = cx.run.gmin;
        self.phase = cx.phase;
        self.key_valid = false;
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
        let key = [self.gmin.to_bits()];
        let skip_ok =
            tier == Tier::Fast && cx.mode.init == Init::Float && self.key_valid && self.key == key;
        self.key = key;
        self.key_valid = true;
        let mut status = IterStatus::default();
        self.evald = (0, self.lanes.len() as u32);
        for l in &mut self.lanes {
            let s = l.st as usize;
            let (c0, c1) = match l.ctl {
                Ctl::V(a, b) => (x[a as usize], x[b as usize]),
                Ctl::I(br) => (x[br as usize], 0.0),
            };
            // every input of the evaluation: terminals, control, state0 (noncon) and state1
            // (hysteresis memory)
            let inputs = [
                x[l.p as usize].to_bits(),
                x[l.n as usize].to_bits(),
                c0.to_bits(),
                c1.to_bits(),
                st.s0[s].to_bits(),
                st.hist[0][s].to_bits(),
            ];
            // branch-free compare (one data-dependent branch per lane, not one per word)
            if skip_ok & l.have_last & crate::lanes::same_bits(&l.last, &inputs) {
                // a skip equals a fresh evaluation: restore the state it would write
                st.s0[s] = l.post;
            } else {
                self.evald.0 += 1;
                l.eval(self.gmin, cx, x, st);
                l.last = inputs;
                l.post = st.s0[s];
                // only a FLOAT evaluation is reusable (the convergence flags are computed in
                // FLOAT only)
                l.have_last = cx.mode.init == Init::Float;
            }
            // the unused tail is 0.0 (finite): the whole fixed array is tested, branch-free
            if !l.stamp.iter().fold(true, |a, v| a & v.is_finite()) {
                return Err(EvalError {
                    inst: l.inst,
                    what: "switch stamp not finite",
                });
            }
            for (c, v) in l.cells[..l.nc].iter().zip(&l.stamp) {
                out[*c as usize] = *v;
            }
            if let Some(d) = l.dec {
                dec.bits[d as usize] = l.bit;
                dec.cross[d as usize] = l.cross;
            }
            status.noncon += l.noncon as u32;
        }
        if cx.step.hb_load() {
            status.noncon = 0; // no limiting: `.hb` takes only laws without a memory
        }
        Ok(status)
    }

    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        for l in &self.lanes {
            let s = l.st as usize;
            let c = l.law.sign * l.control(x);
            let prev = st.hist[0][s] > 0.5;
            let (g1, _, on) = l.conductance(self.gmin, c, prev);
            if l.law.vh < 0.0 {
                let g0 = st.s0[s];
                let tol = cx.step.run.reltol * fs_spec::fmax(g1.abs(), g0.abs());
                if !((g1 - g0).abs() <= tol) {
                    return Some(false);
                }
            } else if on != (st.s0[s] > 0.5) {
                return Some(false);
            }
        }
        Some(true)
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            sink(l.inst, "I");
        }
    }

    /// `cur_sign * g * V(p,n)` with the last load's conductance; a smooth lane at a `.op`/`.dc`
    /// point (phase DCOP) takes it at the returned solution's control instead
    /// (as /LTspice 17.2.4 reports the law at the final point, probes
    /// tests/decks/core/opcur_psw_dc.net, opcur_csw_op.net); a hard lane keeps its state.
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        let dcop = self.phase == Phase::DcOp;
        for (o, l) in out.iter_mut().zip(&self.lanes) {
            let g = if dcop && l.law.vh < 0.0 {
                l.conductance(self.gmin, l.law.sign * l.control(x), false).0
            } else {
                l.op_g(self.gmin, st)
            };
            *o = l.cur_sign * g * (x[l.p as usize] - x[l.n as usize]);
        }
    }

    /// Noise (probes `tests/decks/noise/nz_psw*`, `nz_csw*`, `nz_pcsw*`,
    /// `nz_wmap*`): one thermal source `4kT*G` across p-n per switch at the circuit
    /// temperature, `G` the conductance of the last load ([`Lane::op_g`]: S with gmin, W
    /// without). VSWITCH honours `noiseless` (`nz_pswnl`); W ignores it (`nz_cswoff`,
    /// `nz_pswnl`). A smooth W (CSW `Ih < 0`, ISWITCH `Ion != Ioff`) declines
    /// `core:noise:<kind>`: LTspice's noise resistance of a smooth W is `Ron` or `Roff`
    /// independent of the control current, and which one depends on the neighbouring W
    /// instances (`nz_wmap` against the same models alone), not on the device.
    fn noise_support(&self) -> bool {
        self.lanes
            .iter()
            .all(|l| matches!(l.ctl, Ctl::V(..)) || l.law.vh >= 0.0)
    }
    fn noise_names(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in self.lanes.iter().filter(|l| !l.noiseless) {
            sink(l.inst, "");
        }
    }
    fn ac_noise(
        &mut self,
        cx: &crate::api::AcCx,
        _x: &[f64],
        st: &States,
        sink: &mut dyn FnMut(u32, UnknownId, UnknownId, crate::api::noise::Psd),
    ) {
        for (k, l) in self.lanes.iter().filter(|l| !l.noiseless).enumerate() {
            let psd = crate::api::noise::thermal(cx.run.temp, l.op_g(self.gmin, st));
            sink(k as u32, l.p, l.n, crate::api::noise::Psd::White(psd));
        }
    }
}

/// Which model type/parameter set a kind reads.
struct Spec {
    kind: InstKind,
    key: &'static str,
    model: &'static str,
    /// Accepted model parameters (`noiseless`: a flag, LTspice probes `nz_pswnl`, `nz_cswoff`).
    known: &'static [&'static str],
    voltage: bool,
}

const PS: Spec = Spec {
    kind: InstKind::PSwitch,
    key: "lt:model:VSWITCH",
    model: "vswitch",
    // `#nogmin`: from the front end, for PSpice files
    known: &["ron", "roff", "von", "voff", "noiseless", "#nogmin"],
    voltage: true,
};
const PCS: Spec = Spec {
    kind: InstKind::PCSwitch,
    key: "lt:model:ISWITCH",
    model: "iswitch",
    known: &["ron", "roff", "ion", "ioff", "noiseless"],
    voltage: false,
};
const CS: Spec = Spec {
    kind: InstKind::LtCSwitch,
    key: "lt:model:CSW",
    model: "csw",
    known: &["ron", "roff", "it", "ih", "noiseless"],
    voltage: false,
};

fn plan(
    spec: &Spec,
    insts: &[InstId],
    cx: &mut dyn PlanCx,
) -> Result<Option<Box<dyn Group>>, Decline> {
    let gmin = cx.run().gmin;
    let mut lanes = Vec::new();
    for &i in insts {
        let inst = cx.circuit().instances[i as usize].clone();
        params::check_known(&inst, i, &[], &format!("lt:inst:{}", &spec.key[9..]))?;
        if inst.m != 1.0 {
            return Err(Decline::new(
                format!("{}:m", spec.key),
                Some(i),
                "m on a switch",
            ));
        }
        let Some(m) = inst.model else {
            return Err(Decline::new(
                format!("{}:model", spec.key),
                Some(i),
                "switch without a model",
            ));
        };
        let model = &cx.circuit().models[m as usize];
        if model.type_name != spec.model {
            return Err(Decline::new(
                format!("{}:{}", spec.key, model.type_name),
                Some(i),
                "unexpected switch model type",
            ));
        }
        let mp = model.params.clone();
        for p in &mp {
            if !spec.known.contains(&p.key.as_str()) {
                return Err(Decline::new(
                    format!("{}:{}", spec.key, p.key),
                    Some(i),
                    format!("switch model parameter `{}`", p.key),
                ));
            }
            if !matches!(p.value, fs_ir::Value::Num(_)) {
                return Err(Decline::new(
                    format!("{}:{}:nonnumeric", spec.key, p.key),
                    Some(i),
                    "non-numeric switch model parameter",
                ));
            }
        }
        let ron = params::num(&mp, "ron").unwrap_or(1.0);
        let roff = params::num(&mp, "roff").unwrap_or(1.0 / gmin);
        let law = match spec.kind {
            InstKind::PSwitch => Law::pspice(
                params::num(&mp, "von").unwrap_or(1.0),
                params::num(&mp, "voff").unwrap_or(0.0),
                ron,
                roff,
            ),
            InstKind::PCSwitch => Law::pspice(
                params::num(&mp, "ion").unwrap_or(1e-3),
                params::num(&mp, "ioff").unwrap_or(0.0),
                ron,
                roff,
            ),
            _ => Law {
                sign: 1.0,
                vt: params::num(&mp, "it").unwrap_or(0.0),
                vh: params::num(&mp, "ih").unwrap_or(0.0),
                ron,
                roff,
            },
        };
        if !(ron > 0.0
            && roff > 0.0
            && ron.is_finite()
            && roff.is_finite()
            && law.vt.is_finite()
            && law.vh.is_finite())
        {
            return Err(Decline::new(
                format!("{}:value", spec.key),
                Some(i),
                "invalid switch parameters",
            ));
        }
        let (p, n) = (inst.terminals[0], inst.terminals[1]);
        let ctl = if spec.voltage {
            Ctl::V(inst.terminals[2], inst.terminals[3])
        } else {
            Ctl::I(params::control_branch(cx.circuit(), &inst, i, spec.key)?)
        };
        let mut cells = vec![
            cx.matrix(i, p, p, Class::Iter),
            cx.matrix(i, p, n, Class::Iter),
            cx.matrix(i, n, p, Class::Iter),
            cx.matrix(i, n, n, Class::Iter),
        ];
        if law.vh < 0.0 {
            match ctl {
                Ctl::V(a, b) => cells.extend([
                    cx.matrix(i, p, a, Class::Iter),
                    cx.matrix(i, p, b, Class::Iter),
                    cx.matrix(i, n, a, Class::Iter),
                    cx.matrix(i, n, b, Class::Iter),
                ]),
                Ctl::I(br) => cells.extend([
                    cx.matrix(i, p, br, Class::Iter),
                    cx.matrix(i, n, br, Class::Iter),
                ]),
            }
            cells.extend([cx.rhs(i, p, Class::Iter), cx.rhs(i, n, Class::Iter)]);
        }
        let st = cx.states(i, 1);
        let dec = if law.vh < 0.0 {
            None
        } else {
            Some(cx.decision(i))
        };
        let nc = cells.len();
        let mut cell_arr = [0; MAX_CELLS];
        cell_arr[..nc].copy_from_slice(&cells);
        lanes.push(Lane {
            inst: i,
            p,
            n,
            ctl,
            law,
            sm: SmoothConsts::new(law.vt, law.vh, law.ron, law.roff),
            gpar: spec.voltage && params::num(&mp, "#nogmin").is_none(),
            noiseless: spec.voltage && params::get(&mp, "noiseless").is_some(),
            cur_sign: if spec.voltage { -1.0 } else { 1.0 },
            st,
            dec,
            cells: cell_arr,
            nc,
            last: [0; 6],
            post: 0.0,
            have_last: false,
            stamp: [0.0; MAX_CELLS],
            noncon: false,
            bit: false,
            cross: 0.0,
        });
    }
    Ok(Some(Box::new(CsGroup {
        evald: (0, 0),
        lanes,
        gmin,
        key: [0],
        key_valid: false,
        phase: Phase::Tran,
    })))
}

macro_rules! kind {
    ($t:ty, $spec:expr) => {
        impl DeviceKind for $t {
            fn key(&self) -> &'static str {
                $spec.key
            }
            fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
                ir.instances[inst as usize].kind == $spec.kind
            }
            fn plan(
                &self,
                insts: &[InstId],
                cx: &mut dyn PlanCx,
            ) -> Result<Option<Box<dyn Group>>, Decline> {
                plan(&$spec, insts, cx)
            }
        }
    };
}
kind!(PSwitch, PS);
kind!(PCSwitch, PCS);
kind!(LtCSwitch, CS);

#[cfg(test)]
mod tests;
