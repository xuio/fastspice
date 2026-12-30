//! Part of the fastspice BSIM4 port, derived from the UC Berkeley BSIM4.6.1 model (developed
//! by the UC Berkeley BSIM Research Group). Copyright 2006 Regents of the University of
//! California; used under the BSIM4 terms of use (B4TERMS_OF_USE), reproduced in `mod.rs` and
//! `NOTICE.txt` next to this file. Not MIT-0 (THIRD_PARTY.md).
//!
//! The BSIM4 device kind: model/instance resolution (front-end parameters -> the C records,
//! `b4set.c` defaults, `b4temp.c`), declines, internal nodes and the per-instance load through
//! the [`load::Host`] interface (SPICE3 CKT state, matrix and RHS mapped onto fastspice cells and
//! states). Every lane evaluates the scalar `BSIM4load` transcription; T1 runs
//! the same function per lane (bit-identical by construction).

use fs_ir::{InstId, InstKind, UnknownId, UnknownKind, Value};

use std::collections::HashMap;
use std::sync::Arc;

use super::defs::{Inst, Model, NMOS, PMOS, Size};
use super::load::{self, Host, Ptr};
use super::params::{Ty, set_inst, set_model};
use super::setup::{self, Msg};
use super::temp;
use crate::api::{
    AcCx, AcProbe, AcStamp, AcSupport, CellId, Class, DISCARD, DecisionId, Decisions, Decline,
    DeviceKind, Diagnostic, EvalError, Group, Init, IterCx, IterStatus, Phase, PhaseCx, PlanCx,
    StateId, States, StepCx, Tier, integrate,
};

const KEY: &str = "lt:model:BSIM4";

/// VERSION values LTspice 17.2.4 accepts without its "unrecognized version number" warning
/// (probe bsim4_ver: 4.6.1, 4.5 and none are silent; 4.7.0, 4.8.2, 4.6.5 warn per instance).
fn version_silent(v: &str) -> bool {
    let t = v.trim().trim_matches('"');
    // numeric forms arrive as numbers formatted back (4.5 -> "4.5")
    matches!(
        t,
        "4.6.1" | "4.5" | "4.5.0" | "4.6" | "4.6.0" | "4.0" | "4.1" | "4.2" | "4.3" | "4.4"
    )
}

/// Per-instance warnings LTspice prints (as diagnostics: static key + count).
#[derive(Clone, Copy, Default)]
struct Warn {
    version: bool,
    unknown_params: u32,
    check: u32,
}

/// The instance's node fields (`dNode`, `dNodePrime`, ...) hold SLOT numbers, not circuit
/// unknowns: an internal node the C does not create gets the slot of the node it aliases
/// (b4set.c: `dNodePrime = dNode`, ...). The load only uses the fields as opaque ids (in
/// `v()`, `rhs()` and `ptr_nodes`), so every stamp stays attributable to its terminal even when
/// terminals share a circuit node or sit on ground (terminal currents, `Lane::slot_current`).
/// Slot 0 is ground (`qNode`, never created: NQS is declined).
const NSLOT: usize = 12;
const SL_D: usize = 1;
const SL_G: usize = 2;
const SL_S: usize = 3;
const SL_B: usize = 4;
/// matrix stamps per instance: one per `Ptr` (discriminants 0..NPTR, checked in `plan`)
const NPTR: usize = load::PTR_ALL.len();

struct Lane {
    inst: InstId,
    /// the model and size-dependent records after `b4temp.c`; read-only from here on and shared
    /// by every lane whose record is bit-for-bit equal (`Interner`)
    m: Arc<Model>,
    pp: Arc<Size>,
    h: Inst,
    mult: f64,
    st: StateId,
    dec: DecisionId,
    /// cell per `Ptr` discriminant (DISCARD where not allocated)
    cells: Vec<CellId>,
    /// (cell, `Ptr` index) of the allocated cells (`cells` without DISCARD), in `Ptr` order:
    /// `write` stores exactly what a pass over `cells` stores, aliased cells last-writer-wins
    wcells: Vec<(CellId, u8)>,
    /// (RHS cell, slot) of the allocated RHS cells, in slot order
    wrhs: Vec<(CellId, u8)>,
    /// stamp values per `Ptr` (also those on ground, for the terminal currents)
    vals: [f64; NPTR],
    /// circuit unknown per slot (0 = ground)
    node_of: [UnknownId; NSLOT],
    /// RHS value per slot
    rhsv: [f64; NSLOT],
    s1w: Vec<f64>,
    /// small-signal stamp per `Ptr` of the last `ac_load` (real parts, then the C parts; times
    /// `mult`; also those on ground), for the `AcProbe::Row` of a terminal on a shared ground
    acrow: Vec<f64>,
    noncon: bool,
    convfail: bool,
    cross: f64,
    warn: Warn,
}

/// SPICE3 `CKTmode` of this iteration.
/// Some value is NaN or +-inf (all exponent bits set): the verdict of `!all(is_finite)`, as a
/// branch-free OR over the slice that the compiler can vectorize (bsim4eval2).
#[inline(always)]
fn any_nonfinite(xs: &[f64]) -> bool {
    const EXP: u64 = 0x7ff0_0000_0000_0000;
    xs.iter().fold(false, |a, v| a | (v.to_bits() & EXP == EXP))
}

#[cfg(test)]
pub(super) fn any_nonfinite_for_test(xs: &[f64]) -> bool {
    any_nonfinite(xs)
}

fn ckt_mode(cx: &IterCx, phase: Phase, uic: bool) -> u32 {
    let mut m = match phase {
        Phase::DcOp => load::MODEDCOP,
        Phase::TranOp => load::MODETRANOP,
        Phase::Tran => load::MODETRAN,
    };
    m |= match cx.mode.init {
        Init::Jct => load::MODEINITJCT,
        Init::Fix => load::MODEINITFIX,
        Init::Float => load::MODEINITFLOAT,
        Init::Tran => load::MODEINITTRAN,
        Init::Pred => load::MODEINITPRED,
    };
    if uic {
        m |= load::MODEUIC;
    }
    m
}

struct H<'a, 'b> {
    mode: u32,
    gmin: f64,
    reltol: f64,
    abstol: f64,
    volttol: f64,
    temp: f64,
    delta: f64,
    delta_old1: f64,
    ag0: f64,
    step: &'a crate::api::StepCx,
    x: &'a [f64],
    st: &'a mut States<'b>,
    base: usize,
    vals: &'a mut [f64; NPTR],
    node_of: &'a [UnknownId; NSLOT],
    rhsv: &'a mut [f64; NSLOT],
    /// target of the C's MODEINITTRAN `state1 = state0` charge copy: a copy of state1 (the
    /// history is read-only); `Lane::eval` checks the copy left it unchanged
    s1w: &'a mut [f64],
    noncon: bool,
}

impl Host for H<'_, '_> {
    fn mode(&self) -> u32 {
        self.mode
    }
    fn gmin(&self) -> f64 {
        self.gmin
    }
    fn reltol(&self) -> f64 {
        self.reltol
    }
    fn abstol(&self) -> f64 {
        self.abstol
    }
    fn volttol(&self) -> f64 {
        self.volttol
    }
    fn temp(&self) -> f64 {
        self.temp
    }
    fn delta(&self) -> f64 {
        self.delta
    }
    fn delta_old1(&self) -> f64 {
        self.delta_old1
    }
    fn ag0(&self) -> f64 {
        self.ag0
    }
    fn bypass(&self) -> bool {
        false
    }
    fn v(&self, slot: f64) -> f64 {
        match self.node_of[slot as usize] {
            0 => 0.0,
            n => self.x[n as usize],
        }
    }
    fn s0(&mut self) -> &mut [f64] {
        &mut self.st.s0[self.base..self.base + load::S_NUM]
    }
    fn s1(&self) -> &[f64] {
        &self.st.hist[0][self.base..self.base + load::S_NUM]
    }
    fn s1_mut(&mut self) -> &mut [f64] {
        self.s1w
    }
    fn s2(&self) -> &[f64] {
        &self.st.hist[1][self.base..self.base + load::S_NUM]
    }
    fn integrate(&mut self, q: usize, cap: f64) -> (f64, f64) {
        let b = self.base as u32;
        integrate(self.step, self.st, b + q as u32, b + q as u32 + 1, cap)
    }
    fn stamp(&mut self, p: Ptr, v: f64) {
        self.vals[p as usize] += v;
    }
    fn rhs(&mut self, slot: f64, v: f64) {
        self.rhsv[slot as usize] += v;
    }
    fn noncon(&mut self) {
        self.noncon = true;
    }
}

struct Bsim4Group {
    lanes: Vec<Lane>,
    phase: Phase,
    gmin: f64,
    reltol: f64,
    abstol: f64,
    vntol: f64,
    temp_k: f64,
    uic: bool,
    /// The OP of the current analysis point was found by inspection (x = 0, all states 0, no
    /// load): the transient starts with the priming load in `accept`.
    op_inspected: bool,
}

impl Lane {
    fn eval(
        &mut self,
        g: &Bsim4Group,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
    ) -> Result<(), EvalError> {
        // CONVFAIL on FLOAT iterations: b4cvtest.c's predictions from the previous load at this
        // load's voltages against this load's own currents (`cvtest::resid_fail`)
        let float = cx.mode.init == Init::Float;
        let prev = if float {
            let b = self.st as usize;
            super::cvtest::lin(&self.h, &st.s0[b..b + load::S_NUM])
        } else {
            super::cvtest::Lin::default()
        };
        self.vals = [0.0; NPTR];
        self.rhsv = [0.0; NSLOT];
        let base = self.st as usize;
        let init_tran = cx.mode.init == Init::Tran;
        if init_tran {
            self.s1w
                .copy_from_slice(&st.hist[0][base..base + load::S_NUM]);
        }
        let mut host = H {
            mode: ckt_mode(cx, g.phase, g.uic),
            gmin: g.gmin,
            reltol: g.reltol,
            abstol: g.abstol,
            volttol: g.vntol,
            temp: g.temp_k,
            delta: cx.step.h,
            delta_old1: cx.step.delta_old[1],
            ag0: cx.step.ag[0],
            step: cx.step,
            x,
            st,
            base: self.st as usize,
            vals: &mut self.vals,
            node_of: &self.node_of,
            rhsv: &mut self.rhsv,
            s1w: &mut self.s1w,
            noncon: false,
        };
        let r = load::load(&self.m, &self.pp, &mut self.h, &mut host);
        let noncon = host.noncon;
        self.convfail = float && {
            let now = super::cvtest::lin(&self.h, &host.s0()[..load::S_NUM]);
            super::cvtest::resid_fail(&prev, &now, g.reltol, g.abstol)
        };
        // crossing-only decision on the (type-frame) vds of this load
        self.cross = host.s0()[load::S_VDS];
        self.noncon = noncon && !(self.h.off != 0.0 && cx.mode.init == Init::Fix);
        if let Err(what) = r {
            return Err(EvalError {
                inst: self.inst,
                what,
            });
        }
        // the transient OP stored the charges at the voltages MODEINITTRAN loads at (load.rs
        // FS DEVIATION), so the C's state1 = state0 copy must be a no-op; anything else would
        // integrate the first step against a wrong charge
        if init_tran {
            let h1 = &st.hist[0][base..base + load::S_NUM];
            if self
                .s1w
                .iter()
                .zip(h1)
                .any(|(a, b)| a.to_bits() != b.to_bits())
            {
                return Err(EvalError {
                    inst: self.inst,
                    what: "BSIM4 first transient step: OP charge history differs from MODEINITTRAN charge",
                });
            }
        }
        let m = self.mult;
        if any_nonfinite(&self.vals) | any_nonfinite(&self.rhsv) {
            return Err(EvalError {
                inst: self.inst,
                what: "BSIM4 stamp not finite",
            });
        }
        if m != 1.0 {
            self.vals.iter_mut().for_each(|v| *v *= m);
            self.rhsv.iter_mut().for_each(|v| *v *= m);
        }
        Ok(())
    }

    fn write(&self, out: &mut [f64], dec: &mut Decisions) {
        for &(c, k) in &self.wcells {
            out[c as usize] = self.vals[k as usize];
        }
        for &(c, k) in &self.wrhs {
            out[c as usize] = self.rhsv[k as usize];
        }
        dec.bits[self.dec as usize] = self.cross >= 0.0;
        dec.cross[self.dec as usize] = self.cross;
    }
}

impl Group for Bsim4Group {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.gmin = cx.run.gmin;
        self.reltol = cx.run.reltol;
        self.abstol = cx.run.abstol;
        self.vntol = cx.run.vntol;
        if cx.phase != Phase::Tran {
            self.op_inspected = false;
        }
    }
    /// The OP was found by inspection: no OP load ran, so state1 would be all zero at
    /// MODEINITTRAN; `accept` primes state0 at t = 0 instead.
    fn op_by_inspection(&mut self) {
        self.op_inspected = true;
    }
    /// No heightened-gmin shunt estimate yet: G6 keeps the hard level cap.
    fn defcon_gmin_vmax(&self, _x: &[f64]) -> Option<f64> {
        None
    }
    /// G6 Def Con heightened gmin (LTspice probe
    /// tests/decks/g6/defcon_gmin_dev.net): the junction gmin stamps (no evaluation cache).
    fn defcon_gmin(&mut self, gmin: f64) {
        self.gmin = gmin;
    }

    /// The `uic` initialization (the accept at t = 0, h = 0 of a transient without an OP):
    /// SPICE3's NIiter does ONE load at MODETRANOP | MODEUIC | MODEINITJCT there (no solve), so
    /// state0 holds the instance IC voltages (`icvds`/`icvgs`/`icvbs`, b4ld.c's MODEINITJCT
    /// branch without the 0.1 V kick under UIC) and the charges at them; MODEINITTRAN then
    /// loads at those state1 voltages and copies the charges. fastspice has no OP load under
    /// `uic`, so without this load state1 is all zero while MODEINITTRAN computes the charges
    /// at zero bias, and the first-step guard in `Lane::eval` fails every attempt.
    /// The load's stamps are discarded (the C's NIiter returns before solving). `cx.run.uic`,
    /// not the deck's `uic`: a transient whose OP was skipped starts the same way.
    ///
    /// An OP found by inspection (LTspice 17.2.4 runs such decks, fixture
    /// `devprobe/print_vi_bsim4.json`) has no OP load either: the same priming load runs
    /// at the inspection vector x = 0 as the OP's converged MODETRANOP | MODEINITFLOAT load
    /// would, so state0 holds the zero-bias voltages and the charges at them.
    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        // the inspection OP is accepted in its own phase (TranOp), the `uic` start in Tran
        let t0 = cx.t == 0.0 && cx.h == 0.0;
        let uic = cx.run.uic && self.phase == Phase::Tran;
        let inspected = self.op_inspected && self.phase == Phase::TranOp;
        if !(t0 && (uic || inspected)) {
            return;
        }
        let mode = if uic {
            load::MODETRANOP | load::MODEINITJCT | load::MODEUIC
        } else {
            load::MODETRANOP | load::MODEINITFLOAT
        };
        self.op_inspected = false;
        for l in &mut self.lanes {
            // the stamp cache (`currents` at the t = 0 row) holds this load only, as in a
            // never-loaded lane: after a skipped OP it held the failed methods' last load
            l.vals = [0.0; NPTR];
            l.rhsv = [0.0; NSLOT];
            let mut host = H {
                mode,
                gmin: self.gmin,
                reltol: self.reltol,
                abstol: self.abstol,
                volttol: self.vntol,
                temp: self.temp_k,
                delta: 0.0,
                delta_old1: 0.0,
                ag0: 0.0,
                step: cx,
                x,
                st,
                base: l.st as usize,
                vals: &mut l.vals,
                node_of: &l.node_of,
                rhsv: &mut l.rhsv,
                s1w: &mut l.s1w,
                noncon: false,
            };
            // an error leaves state0 as it is: the first-step guard then fails loudly
            let _ = load::load(&l.m, &l.pp, &mut l.h, &mut host);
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
        let mut status = IterStatus::default();
        let mut lanes = std::mem::take(&mut self.lanes);
        let mut err = None;
        for l in &mut lanes {
            if let Err(e) = l.eval(self, cx, x, st) {
                err.get_or_insert(e);
            }
            l.write(out, dec);
            status.noncon += l.noncon as u32;
            status.convfail += l.convfail as u32;
        }
        self.lanes = lanes;
        match err {
            Some(e) => Err(e),
            None => Ok(status),
        }
    }

    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }

    /// SPICE3 ACan: one load at MODEDCOP | MODEINITSMSIG from the OP's state 0 (it stores the
    /// small-signal capacitances in the instance and stamps nothing), then `BSIM4acLoad`
    /// (acld.rs) at omega = 1: its imaginary parts are `C * omega` (NQS, the only
    /// frequency-dependent path, is declined), so they are the capacitances `dQ/dx`; its real
    /// parts replace the prefilled Newton Jacobian (b4acld.c's own conductance stamp). Runs on
    /// copies of the instance and of its states: nothing of the OP is changed.
    fn ac_load(
        &mut self,
        cx: &AcCx,
        x: &[f64],
        st: &mut States,
        ac: &mut AcStamp,
    ) -> Result<(), EvalError> {
        let step = StepCx {
            run: cx.run,
            t: 0.0,
            h: 0.0,
            order: 1,
            method: fs_ir::Method::Trap,
            ag: [0.0; 7],
            delta_old: [0.0; 7],
            minbreak: 0.0,
            src_fact: 1.0,
            src_lt: false,
        };
        for l in &mut self.lanes {
            let base = l.st as usize;
            let s0 = st.s0[base..base + load::S_NUM].to_vec();
            let mut h = l.h.clone();
            l.vals = [0.0; NPTR];
            l.rhsv.iter_mut().for_each(|v| *v = 0.0);
            let mut host = H {
                mode: load::MODEDCOP
                    | load::MODEINITSMSIG
                    | if self.uic { load::MODEUIC } else { 0 },
                gmin: cx.run.gmin,
                reltol: cx.run.reltol,
                abstol: cx.run.abstol,
                volttol: cx.run.vntol,
                temp: self.temp_k,
                delta: 0.0,
                delta_old1: 0.0,
                ag0: 0.0,
                step: &step,
                x,
                st,
                base,
                vals: &mut l.vals,
                node_of: &l.node_of,
                rhsv: &mut l.rhsv,
                s1w: &mut l.s1w,
                noncon: false,
            };
            let r = load::load(&l.m, &l.pp, &mut h, &mut host);
            st.s0[base..base + load::S_NUM].copy_from_slice(&s0);
            if let Err(what) = r {
                return Err(EvalError { inst: l.inst, what });
            }
            // MODEINITSMSIG stamps nothing (b4ld.c goto line1000)
            if l.vals.iter().chain(&l.rhsv).any(|v| *v != 0.0) {
                return Err(EvalError {
                    inst: l.inst,
                    what: "BSIM4 small-signal load stamped (MODEINITSMSIG must not)",
                });
            }
            let mut a = AcVals {
                s0: &s0,
                re: vec![0.0; l.vals.len()],
                im: vec![0.0; l.vals.len()],
            };
            super::acld::acld(&l.m, &l.pp, &h, 1.0, &mut a);
            let m = l.mult;
            // kept only for a lane with >= 2 terminals on ground (the only `AcProbe::Row` case)
            if [SL_D, SL_G, SL_S, SL_B]
                .iter()
                .filter(|&&s| l.node_of[s] == 0)
                .count()
                >= 2
            {
                l.acrow.clear();
                l.acrow.extend(a.re.iter().chain(&a.im).map(|v| m * v));
            }
            // b4acld.c's real part replaces the prefilled Newton Jacobian of these cells
            let g = ac.g(Class::Iter);
            for cell in &l.cells {
                if *cell != DISCARD {
                    g[*cell as usize] = 0.0;
                }
            }
            for (cell, v) in l.cells.iter().zip(&a.re) {
                if *cell != DISCARD {
                    g[*cell as usize] += m * v;
                }
            }
            let cc = ac.c(Class::Iter);
            for (cell, v) in l.cells.iter().zip(&a.im) {
                if *cell != DISCARD {
                    cc[*cell as usize] += m * v;
                }
            }
            if !a.re.iter().chain(&a.im).all(|v| (m * v).is_finite()) {
                return Err(EvalError {
                    inst: l.inst,
                    what: "BSIM4 AC stamp not finite",
                });
            }
        }
        Ok(())
    }

    /// Id, Ig, Is, Ib in AC: a terminal on its own node is the core's row sum there (at ground
    /// KCL over the others); terminals sharing a node are apart in the slot rows (device.rs
    /// slots), so a shared non-ground node takes the slot row's cells; a shared ground node
    /// has no cells: the slot row of the instance's own small-signal stamp (`AcProbe::Row`,
    /// C19b; before: NaN).
    fn ac_probe(&self, k: usize) -> AcProbe {
        let l = &self.lanes[k / 4];
        let t = k % 4;
        let ext = [SL_D, SL_G, SL_S, SL_B].map(|s| l.node_of[s]);
        let shared = (0..4).any(|j| j != t && ext[j] == ext[t]);
        if !shared {
            AcProbe::Terminal(t)
        } else if ext[t] != 0 {
            AcProbe::Cells
        } else {
            AcProbe::Row
        }
    }

    /// The terminal slot's row of the last small-signal stamp ([`Group::ac_probe`] `Row`).
    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(UnknownId, f64, f64)) {
        if self.ac_probe(k) != AcProbe::Row {
            return;
        }
        let l = &self.lanes[k / 4];
        if l.acrow.len() != 2 * NPTR {
            return;
        }
        let slot = [SL_D, SL_G, SL_S, SL_B][k % 4];
        for p in load::PTR_ALL {
            let (r, c) = load::ptr_nodes(*p, &l.h);
            if r as usize == slot {
                let j = *p as usize;
                sink(l.node_of[c as usize], l.acrow[j], l.acrow[NPTR + j]);
            }
        }
    }

    /// The matrix cells of the terminal's slot row ([`Group::ac_probe`] `Cells`).
    fn ac_probe_cells(&self, k: usize, sink: &mut dyn FnMut(Class, CellId, f64)) {
        if self.ac_probe(k) != AcProbe::Cells {
            return;
        }
        let l = &self.lanes[k / 4];
        let slot = [SL_D, SL_G, SL_S, SL_B][k % 4];
        for p in load::PTR_ALL {
            let (r, _) = load::ptr_nodes(*p, &l.h);
            let c = l.cells[*p as usize];
            if r as usize == slot && c != DISCARD {
                sink(Class::Iter, c, 1.0);
            }
        }
    }

    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for l in &self.lanes {
            for n in ["Id", "Ig", "Is", "Ib"] {
                sink(l.inst, n);
            }
        }
    }

    /// Terminal currents into d, g, s, b from the last load: the terminal slot's row of the
    /// stamp times the voltages minus its RHS (the slots keep terminals on a shared node or on
    /// ground apart).
    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        for (k, l) in self.lanes.iter().enumerate() {
            for (t, slot) in [SL_D, SL_G, SL_S, SL_B].into_iter().enumerate() {
                out[4 * k + t] = l.slot_current(slot, x);
            }
        }
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for l in &self.lanes {
            if l.warn.version {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM4:warn:version",
                    count: 1,
                    message: "LTspice uses BSIM4 version 4.6.1; the model specified an unrecognized version number",
                });
            }
            if l.warn.unknown_params > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM4:warn:param",
                    count: l.warn.unknown_params as u64,
                    message: "unrecognized BSIM4 model parameter ignored (as LTspice)",
                });
            }
            if l.warn.check > 0 {
                sink(&Diagnostic {
                    inst: l.inst,
                    key: "lt:model:BSIM4:warn:check",
                    count: l.warn.check as u64,
                    message: "BSIM4 parameter check warning (b4check.c, as LTspice)",
                });
            }
        }
    }
}

impl Lane {
    /// `BSIM4convTest` (b4cvtest.c): true = this instance has not converged.
    fn slot_current(&self, slot: usize, x: &[f64]) -> f64 {
        let v = |s: f64| match self.node_of[s as usize] {
            0 => 0.0,
            n => x[n as usize],
        };
        let mut acc = 0.0;
        for p in load::PTR_ALL {
            let (r, c) = load::ptr_nodes(*p, &self.h);
            if r as usize == slot {
                acc += self.vals[*p as usize] * v(c);
            }
        }
        acc - self.rhsv[slot]
    }
}

/// [`super::acld::AcHost`] of one instance: the OP's state 0 and the stamps per `Ptr`.
struct AcVals<'a> {
    s0: &'a [f64],
    re: Vec<f64>,
    im: Vec<f64>,
}

impl super::acld::AcHost for AcVals<'_> {
    fn st0(&self, k: usize) -> f64 {
        self.s0[k]
    }
    fn re(&mut self, p: Ptr, v: f64) {
        self.re[p as usize] += v;
    }
    fn im(&mut self, p: Ptr, v: f64) {
        self.im[p as usize] += v;
    }
}

pub struct Bsim4;

/// Declines for features not (yet) verified against LTspice: loud, never silent.
/// Verified and therefore not declined (probes `bsim4_acc_*`, `bsim4_inst`): mtrlMod 1,
/// rbodyMod 2, igcMod 2, JTS* tunnelling, stress/LOD (instance SA/SB/SD).
fn unsupported(m: &Model, h: &Inst, inst: &fs_ir::Instance, i: InstId) -> Result<(), Decline> {
    let d = |k: &str, what: &str| {
        Err(Decline::new(
            format!("{KEY}:{k}"),
            Some(i),
            format!("BSIM4 {what}"),
        ))
    };
    // NQS: LTspice accepts trnqsMod/acnqsMod 1 (probes bsim4_acc_trnqs/acnqs) but the extra
    // charge node and its transient are not ported/verified
    if h.trnqsmod != 0.0 || h.acnqsmod != 0.0 {
        return d("nqs", "NQS (trnqsMod/acnqsMod)");
    }
    // no LTspice probe with SC/SCA/SCB/SCC given
    if m.wpemod != 0.0 && (h.sca_given || h.scb_given || h.scc_given || h.sc_given) {
        return d("wpe", "well-proximity effect (instance SC*)");
    }
    if inst.temp.is_some() {
        return d("temp", "instance temperature");
    }
    Ok(())
}

impl DeviceKind for Bsim4 {
    fn key(&self) -> &'static str {
        KEY
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Bsim4
    }
    fn group_key(&self, _ir: &fs_ir::Circuit, _inst: InstId) -> u64 {
        1
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let temp_k = run.temp + 273.15;
        let tnom_k = run.tnom + 273.15;
        let mut lanes = Vec::with_capacity(insts.len());
        let mut models: Interner<Model> = Interner::default();
        let mut sizes: Interner<Size> = Interner::default();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let model = inst
                .model
                .map(|m| cx.circuit().models[m as usize].clone())
                .ok_or_else(|| {
                    Decline::new(format!("{KEY}:nomodel"), Some(i), "BSIM4 without model")
                })?;
            if inst.terminals.len() != 4 {
                return Err(Decline::new(
                    format!("{KEY}:nodes"),
                    Some(i),
                    "BSIM4 needs 4 nodes",
                ));
            }
            let mut warn = Warn::default();
            let mut m = Model::default();
            m.type_given = true;
            m.type_ = match model.type_name.as_str() {
                "nmos" => NMOS,
                "pmos" => PMOS,
                t => {
                    return Err(Decline::new(
                        format!("{KEY}:type:{t}"),
                        Some(i),
                        "BSIM4 model type",
                    ));
                }
            };
            for p in &model.params {
                let k = p.key.as_str();
                if k == "level" {
                    continue;
                }
                let v = match &p.value {
                    Value::Num(v) => Some(*v),
                    _ => None,
                };
                match set_model(&mut m, k, v.unwrap_or(0.0)) {
                    None => warn.unknown_params += 1,
                    Some(Ty::S) => {
                        let s = match &p.value {
                            Value::Str(s) => s.clone(),
                            Value::Num(v) => format!("{v}"),
                            _ => String::new(),
                        };
                        warn.version |= k == "version" && !version_silent(&s);
                    }
                    Some(Ty::I) => match v {
                        Some(v) if v == v.trunc() => {}
                        _ => {
                            return Err(Decline::new(
                                format!("{KEY}:param:{k}:nonint"),
                                Some(i),
                                format!("BSIM4 model switch `{k}` is not an integer"),
                            ));
                        }
                    },
                    Some(Ty::R) => {
                        if v.is_none() {
                            return Err(Decline::new(
                                format!("{KEY}:param:{k}:nonnumeric"),
                                Some(i),
                                format!("BSIM4 model parameter `{k}` is not a number"),
                            ));
                        }
                    }
                }
            }
            let mut h = Inst::default();
            for p in &inst.params {
                let k = p.key.as_str();
                if k == "ic" || k == "m" {
                    continue;
                }
                let v = match &p.value {
                    Value::Num(v) => *v,
                    _ => {
                        return Err(Decline::new(
                            format!("lt:inst:BSIM4:param:{k}:nonnumeric"),
                            Some(i),
                            format!("BSIM4 instance parameter `{k}` is not a number"),
                        ));
                    }
                };
                if set_inst(&mut h, k, v).is_none() {
                    return Err(Decline::new(
                        format!("lt:inst:BSIM4:param:{k}"),
                        Some(i),
                        format!("BSIM4 instance parameter `{k}`"),
                    ));
                }
            }
            // IC=vds,vgs,vbs (b4par.c BSIM4_IC)
            let ic: Vec<f64> = match crate::params::get(&inst.params, "ic") {
                Some(Value::List(l)) => l
                    .iter()
                    .map(|x| if let Value::Num(x) = x { *x } else { 0.0 })
                    .collect(),
                Some(Value::Num(x)) => vec![*x],
                _ => Vec::new(),
            };
            for (k, v) in ic.iter().take(3).enumerate() {
                match k {
                    0 => (h.icvds, h.icvds_given) = (*v, true),
                    1 => (h.icvgs, h.icvgs_given) = (*v, true),
                    _ => (h.icvbs, h.icvbs_given) = (*v, true),
                }
            }
            let mut msgs: Vec<Msg> = Vec::new();
            setup::model_defaults(&mut m, tnom_k, &mut msgs);
            setup::inst_defaults(&m, &mut h, &mut msgs);
            unsupported(&m, &h, &inst, i)?;
            // nodes: external, then the internal ones b4set.c creates
            let [d, g, s, b] = [
                inst.terminals[0],
                inst.terminals[1],
                inst.terminals[2],
                inst.terminals[3],
            ];
            let nodes = setup::nodes(&m, &h, false, &mut msgs);
            if nodes.qnode {
                return Err(Decline::new(
                    format!("{KEY}:nqs"),
                    Some(i),
                    "BSIM4 NQS charge node",
                ));
            }
            // slots (see NSLOT): terminals 1..4, internal 5..11 when created, else aliased
            let mut node_of: [UnknownId; NSLOT] = [0; NSLOT];
            node_of[SL_D] = d;
            node_of[SL_G] = g;
            node_of[SL_S] = s;
            node_of[SL_B] = b;
            let mut slot = |on: bool, k: usize, role: &str, alias: usize| -> usize {
                if on {
                    node_of[k] = cx.internal(i, role, UnknownKind::Internal);
                    k
                } else {
                    alias
                }
            };
            let dp = slot(nodes.dprime, 5, "d'", SL_D);
            let sp = slot(nodes.sprime, 8, "s'", SL_S);
            let gp = slot(nodes.gprime, 6, "g'", SL_G);
            let gm = slot(nodes.gmid, 7, "gm", gp);
            let bp = slot(nodes.bnodeprime, 9, "b'", SL_B);
            let db = slot(nodes.dbnode, 10, "db", bp);
            let sb = slot(nodes.sbnode, 11, "sb", bp);
            let f = |k: usize| k as f64;
            h.dnode = f(SL_D);
            h.gnodeext = f(SL_G);
            h.snode = f(SL_S);
            h.bnode = f(SL_B);
            h.dnodeprime = f(dp);
            h.gnodeprime = f(gp);
            h.gnodemid = f(gm);
            h.snodeprime = f(sp);
            h.bnodeprime = f(bp);
            h.dbnode = f(db);
            h.sbnode = f(sb);
            h.qnode = 0.0;
            let pp = match temp::temp(
                &mut m,
                &mut h,
                temp_k,
                tnom_k,
                &inst.name,
                &model.name,
                &mut msgs,
            ) {
                Ok(pp) => pp,
                Err(()) => {
                    let text: Vec<String> = msgs
                        .iter()
                        .filter(|m| m.fatal)
                        .map(|m| m.text.clone())
                        .collect();
                    return Err(Decline::new(
                        format!("{KEY}:check:fatal"),
                        Some(i),
                        format!(
                            "{} (LTspice: Fatal error(s) detected during BSIM4.6.1 parameter checking)",
                            text.join(" ")
                        ),
                    ));
                }
            };
            warn.check = msgs.iter().filter(|m| !m.fatal).count() as u32;
            // matrix cells per pointer
            let nptr = load::PTR_ALL.iter().map(|p| *p as usize).max().unwrap_or(0) + 1;
            assert!(
                nptr == NPTR
                    && load::PTR_ALL
                        .iter()
                        .enumerate()
                        .all(|(k, p)| *p as usize == k),
                "BSIM4 Ptr discriminants are 0..PTR_ALL.len() in PTR_ALL order"
            );
            let mut cells = vec![DISCARD; nptr];
            for p in load::PTR_ALL {
                let (r, c) = load::ptr_nodes(*p, &h);
                cells[*p as usize] =
                    cx.matrix(i, node_of[r as usize], node_of[c as usize], Class::Iter);
            }
            // an RHS cell per slot in use (aliased slots are never addressed)
            let mut rhs_cells = [DISCARD; NSLOT];
            for k in [SL_D, SL_G, SL_S, SL_B, dp, gp, gm, sp, bp, db, sb] {
                if rhs_cells[k] == DISCARD && node_of[k] != 0 {
                    rhs_cells[k] = cx.rhs(i, node_of[k], Class::Iter);
                }
            }
            let wcells = (0..NPTR)
                .filter(|k| cells[*k] != DISCARD)
                .map(|k| (cells[k], k as u8))
                .collect();
            let wrhs = (0..NSLOT)
                .filter(|k| rhs_cells[*k] != DISCARD)
                .map(|k| (rhs_cells[k], k as u8))
                .collect();
            let st = cx.states(i, load::S_NUM as u32);
            // LTE on the charges of b4trunc.c (trnqsMod is declined above)
            let mut qs = vec![load::S_QB, load::S_QG, load::S_QD];
            if h.rbodymod != 0.0 {
                qs.extend([load::S_QBS, load::S_QBD]);
            }
            if h.rgatemod == 3.0 {
                qs.push(load::S_QGMID);
            }
            for q in qs {
                cx.charge(i, st + q as u32, st + q as u32 + 1);
            }
            let dec = cx.crossing(i);
            lanes.push(Lane {
                inst: i,
                m: models.get(m, Model::bits_hash, Model::same_bits),
                pp: sizes.get(pp, Size::bits_hash, Size::same_bits),
                h,
                mult: inst.m,
                st,
                dec,
                vals: [0.0; NPTR],
                cells,
                wcells,
                wrhs,
                node_of,
                rhsv: [0.0; NSLOT],
                s1w: vec![0.0; load::S_NUM],
                acrow: Vec::new(),
                noncon: false,
                convfail: false,
                cross: 0.0,
                warn,
            });
        }
        Ok(Some(Box::new(Bsim4Group {
            lanes,
            phase: Phase::Tran,
            gmin: run.gmin,
            reltol: run.reltol,
            abstol: run.abstol,
            vntol: run.vntol,
            temp_k,
            uic: run.uic,
            op_inspected: false,
        })))
    }
}

/// One shared copy per bit-identical record (C BSIM4 shares one size record per L/W/NF too):
/// a lane reads the same bits as from a private copy, and the records of a large circuit fit
/// in cache (c6288: 10k instances, ~9 KB of `Model` + `Size` each).
struct Interner<T> {
    by_hash: HashMap<u64, Vec<Arc<T>>>,
}

impl<T> Default for Interner<T> {
    fn default() -> Self {
        Self {
            by_hash: HashMap::new(),
        }
    }
}

impl<T> Interner<T> {
    fn get(&mut self, v: T, hash: fn(&T) -> u64, same: fn(&T, &T) -> bool) -> Arc<T> {
        let bucket = self.by_hash.entry(hash(&v)).or_default();
        if let Some(a) = bucket.iter().find(|a| same(a, &v)) {
            return a.clone();
        }
        let a = Arc::new(v);
        bucket.push(a.clone());
        a
    }
}
