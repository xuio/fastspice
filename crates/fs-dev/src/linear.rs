//! Linear kinds: C, L, K, E, G, F, H. All stamps are CONST; capacitances and
//! inductances are declared to the core, which owns their companion model.
//!
//! - **C**: `C(T) = C * (1 + tc1*dT + tc2*dT^2) * m`. `IC=`: declared to the core for `uic`;
//!   without `uic` held in the transient OP by a Norton hold of 1000 S towards IC (LTspice;
//!   probe `l_ic`), released at the first step; likewise in the OP of
//!   `.op`/`.ac`/`.noise` (`RunCx::ic_hold`; probe series q6), never in a `.dc` sweep or AC.
//! - **L**: one branch `V = L*di/dt + Rser*i`, `Rser` 1 mΩ unless given (`Rser=0` keeps 0;
//!   an inductor coupled by a K statement defaults to 0, LTspice probes `ac/k_op`, `k_tran`);
//!   `m` in parallel divides L and Rser. `ic=`: declared for `uic`; without `uic` the branch
//!   current is held in the transient OP and in the `.op`/`.ac`/`.noise` OP (q6 `l_op`), not
//!   in AC: `i = ic + (1e-12/L)*v_L` (q7; probe `l_ic` has v_L = 0, an exact hold there).
//!   In `.tran` decks, an inductor without an `rpar` marker (explicit Rpar, capacitor Lser)
//!   gets LTspice's damping `Rpar = L*1e12` a-c in the transient phases; its current
//!   is part of the reported `I(L)` (a probe), not of the branch unknown.
//! - **K**: every pair of its inductors gets `M = k*sqrt(Li*Lj)`.
//! - **E/G/F/H**: textbook MNA stamps; `m != 1` is declined (unprobed).

use fs_ir::{InstId, InstKind, Value};

use crate::api::{CellId, Class, Decline, DeviceKind, Group, Phase, PhaseCx, PlanCx};
use crate::params;

/// LTspice's capacitor IC hold conductance in the transient OP.
pub const CAP_IC_HOLD_G: f64 = 1000.0;
/// LTspice's inductor `ic=` hold in an OP: the current source `ic` in parallel with
/// `IND_IC_HOLD_GL / L` siemens (probe series q7 `l_10m`, `l_r100`, `l_tran`: 1e-9 S at 1 mH,
/// 1e-10 S at 10 mH, independent of Rser and of the load; `.op` and transient OP alike).
pub const IND_IC_HOLD_GL: f64 = 1e-12;
/// The extra parallel conductance of the inductor `ic=` hold when `Rser = 0` (LTspice
/// 17.2.4 probes tests/decks/devprobe/l_ic_rser0 and a second one: `i = ic + (1e-5 +
/// 1e-12/L)*v_L` to the last digit at R = 100 / 1k, L = 1m / 10m / 1, m = 2, coupled or not,
/// `.op` and transient OP alike; not added for any `Rser > 0`, even 1e-30).
pub const IND_IC_HOLD_G_RSER0: f64 = 1e-5;
/// The parallel conductance of the hold of an ideal coil (the mark `ideal`; P10).
const IND_IC_HOLD_G_IDEAL: f64 = 1e-12;

/// The parallel conductance of the inductor `ic=` hold: the default damping `1e-12/L`
/// ([`IND_IC_HOLD_GL`]) unless an explicit `Rpar` replaces it (its resistor comes from the front
/// end; probe l_ic_rser0: L1/L2 with Rpar=1Meg hold `ic + 1e-6*v_L` exactly), plus
/// [`IND_IC_HOLD_G_RSER0`] when `Rser = 0` (`l`, `rser` after `m`).
/// Returns `(g, frac)`: `frac = damp / g` is the share of the held current's deviation
/// `g*v_L` that is the inductor's state current (LTspice starts the transient's flux from
/// `ic + damp*v_L`, without the `Rser = 0` part; fixtures l_ic_rser0, tg_ic_l_op), `None` when
/// the whole hold is state current (`Rser != 0`).
fn ind_ic_hold_g(inst: &fs_ir::Instance, l: f64, rser: f64) -> (f64, Option<f64>) {
    if params::get(&inst.params, "ideal").is_some() {
        // a PSpice file's coil carries `ic` itself; gmin keeps an open end defined
        return (IND_IC_HOLD_G_IDEAL, None);
    }
    let damp = if params::get(&inst.params, "rpar").is_some() {
        0.0
    } else {
        IND_IC_HOLD_GL / l
    };
    if rser == 0.0 {
        let g = damp + IND_IC_HOLD_G_RSER0;
        // a negative L (unprobed) keeps the flux from the branch current
        (g, (l > 0.0).then_some(damp / g))
    } else {
        (damp, None)
    }
}

/// A group writing fixed CONST values.
struct ConstGroup {
    cells: Vec<CellId>,
    vals: Vec<f64>,
}

impl Group for ConstGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noiseless in `.noise` (LTspice probes tests/decks/noise/).
    fn noise_support(&self) -> bool {
        true
    }
    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        Some(true)
    }
    fn eval_const(&self, out: &mut [f64]) {
        for (&c, &v) in self.cells.iter().zip(&self.vals) {
            out[c as usize] = v;
        }
    }
}

fn kind_is(ir: &fs_ir::Circuit, inst: InstId, k: InstKind) -> bool {
    ir.instances[inst as usize].kind == k
}

fn value_or_decline(
    inst: &fs_ir::Instance,
    i: InstId,
    keys: &[&str],
    prefix: &str,
) -> Result<f64, Decline> {
    for k in keys {
        match params::get(&inst.params, k) {
            Some(Value::Num(v)) => return Ok(*v),
            Some(_) => {
                return Err(Decline::new(
                    format!("{prefix}:{k}:nonnumeric"),
                    Some(i),
                    format!("{}: value is not a number", inst.name),
                ));
            }
            None => {}
        }
    }
    Err(Decline::new(
        format!("{prefix}:novalue"),
        Some(i),
        format!("{}: no value", inst.name),
    ))
}

// ---------------------------------------------------------------- capacitor

pub struct Capacitor;

struct CapGroup {
    /// Per instance with IC: cells (aa, ab, ba, bb, rhs a, rhs b) and IC.
    hold: Vec<([CellId; 6], f64)>,
    /// Per held instance: id and terminals (a, b).
    hold_inst: Vec<(InstId, [u32; 2])>,
    /// Per held instance: the hold current at the last accepted point (non-zero only for the
    /// transient OP's point, reported in the t = 0 row).
    hold_i: Vec<f64>,
    active: bool,
}

impl Group for CapGroup {
    /// Only the hold of the operating point; the charge is the core's.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noiseless in `.noise` (LTspice probes tests/decks/noise/).
    fn noise_support(&self) -> bool {
        true
    }
    /// Held capacitors report the hold current of the transient OP (LTspice's `I(C)` at t = 0
    /// is the current through the hold, devprobe cq_ic) and 0 afterwards; the core adds its
    /// own charge-state current `i0` to the column (0 at the OP point).
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for &(i, _) in &self.hold_inst {
            sink(i, "I");
        }
    }

    fn accept(&mut self, _cx: &crate::api::StepCx, x: &[f64], _st: &mut crate::api::States) {
        for (k, (&(_, [a, b]), (_, ic))) in self.hold_inst.iter().zip(&self.hold).enumerate() {
            self.hold_i[k] = if self.active {
                CAP_IC_HOLD_G * (x[a as usize] - x[b as usize] - ic)
            } else {
                0.0
            };
        }
    }

    /// While the hold is active (`.op`/`.ac`/`.noise` OP rows) the hold current at `x`, else
    /// the one latched at the last accepted point.
    fn currents(&self, x: &[f64], _st: &crate::api::States, out: &mut [f64]) {
        if self.active {
            for (o, (&(_, [a, b]), (_, ic))) in
                out.iter_mut().zip(self.hold_inst.iter().zip(&self.hold))
            {
                *o = CAP_IC_HOLD_G * (x[a as usize] - x[b as usize] - ic);
            }
        } else {
            out.copy_from_slice(&self.hold_i);
        }
    }

    /// The `ic=` hold is OP-only: not in AC (LTspice probe q6 `c_ac`: the OP at IC, the small
    /// signal without the 1000 S).
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut crate::api::States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        let g = ac.g(Class::Const);
        for (c, _) in &self.hold {
            for &k in &c[..4] {
                g[k as usize] = 0.0;
            }
        }
        Ok(())
    }

    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        Some(true)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.active = cx.run.ic_hold(cx.phase);
    }
    fn eval_const(&self, out: &mut [f64]) {
        let g = if self.active { CAP_IC_HOLD_G } else { 0.0 };
        for (c, ic) in &self.hold {
            let gi = if self.active { CAP_IC_HOLD_G * ic } else { 0.0 };
            out[c[0] as usize] = g;
            out[c[1] as usize] = -g;
            out[c[2] as usize] = -g;
            out[c[3] as usize] = g;
            out[c[4] as usize] = gi;
            out[c[5] as usize] = -gi;
        }
    }
}

impl DeviceKind for Capacitor {
    fn key(&self) -> &'static str {
        "lt:elem:C"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        kind_is(ir, inst, InstKind::Capacitor)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (temp, tnom) = (cx.run().temp, cx.run().tnom);
        let mut hold = Vec::new();
        let mut hold_inst = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(
                &inst,
                i,
                &["value", "c", "ic", "tc", "tc1", "tc2", "temp", "noiseless"],
                "lt:elem:C",
            )?;
            let c0 = value_or_decline(&inst, i, &["c", "value"], "lt:elem:C")?;
            let c = c0 * params::tc_factor(&inst, temp, tnom) * inst.m;
            if !c.is_finite() {
                return Err(Decline::new(
                    "lt:elem:C:value",
                    Some(i),
                    "non-finite capacitance",
                ));
            }
            let (a, b) = (inst.terminals[0], inst.terminals[1]);
            cx.capacitance(i, a, b, c, true);
            if let Some(ic) = params::opt_num(&inst, i, "ic", "lt:elem:C")? {
                cx.capacitance_ic(i, ic);
                let cells = [
                    cx.matrix(i, a, a, Class::Const),
                    cx.matrix(i, a, b, Class::Const),
                    cx.matrix(i, b, a, Class::Const),
                    cx.matrix(i, b, b, Class::Const),
                    cx.rhs(i, a, Class::Const),
                    cx.rhs(i, b, Class::Const),
                ];
                hold.push((cells, ic));
                hold_inst.push((i, [a, b]));
            }
        }
        if hold.is_empty() {
            return Ok(None);
        }
        Ok(Some(Box::new(CapGroup {
            hold,
            hold_i: vec![0.0; hold_inst.len()],
            hold_inst,
            active: false,
        })))
    }
}

// ---------------------------------------------------------------- inductor

pub struct Inductor;

/// Resolved inductance and series resistance of an inductor instance (shared with K).
pub fn inductor_values(
    ir: &fs_ir::Circuit,
    i: InstId,
    temp: f64,
    tnom: f64,
) -> Result<(f64, f64), Decline> {
    let inst = &ir.instances[i as usize];
    params::check_known(
        inst,
        i,
        &[
            "value",
            "l",
            "ic",
            "rser",
            // marker from the front end: an explicit Rpar (its resistor is synthesized there)
            "rpar",
            "ideal",
            "tc",
            "tc1",
            "tc2",
            "temp",
            "noiseless",
        ],
        "lt:elem:L",
    )?;
    let l0 = value_or_decline(inst, i, &["l", "value"], "lt:elem:L")?;
    // LTspice: the 1 mOhm default applies to uncoupled inductors only; an inductor named by a
    // K statement has Rser = 0 unless given (probes tests/decks/ac/k_op, k_tran: I(L1) =
    // 1 V / 10 Ohm exactly, while the uncoupled L3 drops 1 mOhm; ac_ctl in AC).
    let coupled = ir
        .instances
        .iter()
        .any(|k| k.kind == InstKind::Mutual && k.controls.contains(&i));
    // `.options Thev_Induc=1` (LTspice's own): no default Rser
    let dflt = if coupled || option_on(ir, "thev_induc", false) {
        0.0
    } else {
        fs_spec::defaults::INDUCTOR_RSER.value
    };
    let rser = params::opt_num(inst, i, "rser", "lt:elem:L")?.unwrap_or(dflt);
    let m = inst.m;
    let l = l0 * params::tc_factor(inst, temp, tnom) / m;
    if !(l.is_finite() && l != 0.0 && rser.is_finite()) {
        return Err(Decline::new(
            "lt:elem:L:value",
            Some(i),
            "zero or non-finite inductance",
        ));
    }
    Ok((l, rser / m))
}

/// LTspice's minimum inductor damping in the transient (L): an inductor
/// without an explicit `Rpar` gets `Rpar = L * 1e12` in parallel (`L` after `tc` and `m`).
pub const LRPAR_PER_HENRY: f64 = 1e12;

/// `.options fs_lrpar=0` turns the default inductor damping off (default 1 = on, as LTspice's
/// Control Panel default "Supply a min. inductor damping if no Rpar is specified"). The CLI
/// flag `--no-lrpar` sets it.
pub const OPTIONS: &[&str] = &["fs_lrpar", "thev_induc"];

/// Is the option `key` other than 0? Its last setting wins.
fn option_on(ir: &fs_ir::Circuit, key: &str, default: bool) -> bool {
    let mut set = ir.options.other.iter().rev().filter(|p| p.key == key);
    set.next()
        .map_or(default, |p| !matches!(p.value, Value::Num(v) if v == 0.0))
}

/// Whether the default inductor damping applies to this circuit: a `.tran` is present and
/// `fs_lrpar` is not 0 (the last setting wins). Never in `.op`/`.dc`/`.ac`/`.noise`-only decks,
/// so their matrix pattern is unchanged.
pub fn lrpar_default(ir: &fs_ir::Circuit) -> bool {
    option_on(ir, "fs_lrpar", true)
        && ir
            .analyses
            .iter()
            .any(|a| matches!(a, fs_ir::Analysis::Tran { .. }))
}

/// The default damping ([`LRPAR_PER_HENRY`]) of one inductor.
struct Damping {
    /// (a,a), (c,c), (a,c), (c,a).
    cells: [CellId; 4],
    /// Index in [`IndGroup::rows`].
    row: usize,
    /// `1/(L*1e12)`.
    g: f64,
    inst: InstId,
    /// The unknowns of the terminals a, c and of the branch.
    ends: [u32; 3],
}

struct IndGroup {
    /// Per instance: (b,a), (b,c), (b,b) cells, rhs b cell, rser, ic, the OP hold's parallel
    /// conductance `1e-12/L` ([`IND_IC_HOLD_GL`]).
    rows: Vec<([CellId; 4], f64, Option<f64>, f64)>,
    incidence: ConstGroup,
    hold: bool,
    /// Default damping, stamped in the transient and its OP only (not while the row's `ic=` hold is
    /// on, which carries it).
    damp: Vec<Damping>,
    tran: bool,
    /// The `ic=` holds were on at the last accepted point (the t = 0 row is written after the
    /// transient phase has begun).
    held: bool,
    /// Noise: per noisy instance (instance, branch unknown, 4kT*Rser).
    noise: Vec<(InstId, u32, f64)>,
}

impl Group for IndGroup {
    /// Only the hold of the operating point; the flux is the core's.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// Small signal: the DC load at the OP is the small-signal model.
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
        _st: &crate::api::States,
        sink: &mut dyn FnMut(u32, u32, u32, crate::api::noise::Psd),
    ) {
        for (k, &(_, br, psd)) in self.noise.iter().enumerate() {
            sink(k as u32, br, 0, crate::api::noise::Psd::White(psd));
        }
    }
    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        Some(true)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.hold = cx.run.ic_hold(cx.phase);
        self.tran = matches!(cx.phase, Phase::TranOp | Phase::Tran);
    }
    fn drop_damping(&mut self) -> bool {
        self.damp.iter_mut().for_each(|d| d.g = 0.0);
        !self.damp.is_empty()
    }
    fn accept(&mut self, _cx: &crate::api::StepCx, _x: &[f64], _st: &mut crate::api::States) {
        self.held = self.hold;
    }
    /// The reported current: the branch current plus the current of the default damping, as
    /// in LTspice.
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for d in &self.damp {
            sink(d.inst, "");
        }
    }
    fn currents(&self, x: &[f64], _st: &crate::api::States, out: &mut [f64]) {
        let total = |d: &Damping| {
            let [a, c, b] = d.ends.map(|u| x[u as usize]);
            b + d.g * (a - c)
        };
        if self.tran && !self.held {
            for (o, d) in out.iter_mut().zip(&self.damp) {
                *o = total(d);
            }
            return;
        }
        for (o, d) in out.iter_mut().zip(&self.damp) {
            // an `ic=` hold has the damping in the branch already
            let held = self.held && self.rows[d.row].2.is_some();
            *o = if self.tran && !held {
                total(d)
            } else {
                x[d.ends[2] as usize]
            };
        }
    }
    /// The `ic=` hold is OP-only: AC sees the plain branch (as without the hold).
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut crate::api::States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        if self.hold {
            let g = ac.g(Class::Const);
            for (c, rser, ic, _) in &self.rows {
                if ic.is_some() {
                    g[c[0] as usize] = 1.0;
                    g[c[1] as usize] = -1.0;
                    g[c[2] as usize] = -rser;
                    g[c[3] as usize] = 0.0;
                }
            }
        }
        Ok(())
    }
    fn eval_const(&self, out: &mut [f64]) {
        self.incidence.eval_const(out);
        for d in &self.damp {
            // an `ic=` hold carries this conductance itself (`i = ic + (1e-12/L)*v_L` is the
            // branch current LTspice reports, probe q7 `l_tran`): not twice
            let held = self.hold && self.rows[d.row].2.is_some();
            let (c, g) = (&d.cells, if self.tran && !held { d.g } else { 0.0 });
            out[c[0] as usize] = g;
            out[c[1] as usize] = g;
            out[c[2] as usize] = -g;
            out[c[3] as usize] = -g;
        }
        for (c, rser, ic, g) in &self.rows {
            match ic {
                // i = ic + g*(va - vc)
                Some(ic) if self.hold => {
                    out[c[0] as usize] = -g;
                    out[c[1] as usize] = *g;
                    out[c[2] as usize] = 1.0;
                    out[c[3] as usize] = *ic;
                }
                _ => {
                    out[c[0] as usize] = 1.0;
                    out[c[1] as usize] = -1.0;
                    out[c[2] as usize] = -rser;
                    out[c[3] as usize] = 0.0;
                }
            }
        }
    }
}

impl DeviceKind for Inductor {
    fn key(&self) -> &'static str {
        "lt:elem:L"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        kind_is(ir, inst, InstKind::Inductor)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (temp, tnom) = (cx.run().temp, cx.run().tnom);
        let mut rows = Vec::new();
        let mut noise = Vec::new();
        let mut inc = ConstGroup {
            cells: Vec::new(),
            vals: Vec::new(),
        };
        let damp_on = lrpar_default(cx.circuit());
        let mut damp = Vec::new();
        for &i in insts {
            let (l, rser) = inductor_values(cx.circuit(), i, temp, tnom)?;
            let inst = cx.circuit().instances[i as usize].clone();
            let Some(b) = inst.branch else {
                return Err(Decline::new(
                    "lt:elem:L:branch",
                    Some(i),
                    "inductor without branch",
                ));
            };
            let (a, c) = (inst.terminals[0], inst.terminals[1]);
            inc.cells.push(cx.matrix(i, a, b, Class::Const));
            inc.vals.push(1.0);
            inc.cells.push(cx.matrix(i, c, b, Class::Const));
            inc.vals.push(-1.0);
            let ic = params::opt_num(&inst, i, "ic", "lt:elem:L")?;
            let cells = [
                cx.matrix(i, b, a, Class::Const),
                cx.matrix(i, b, c, Class::Const),
                if rser != 0.0 || ic.is_some() {
                    cx.matrix(i, b, b, Class::Const)
                } else {
                    crate::api::DISCARD
                },
                if ic.is_some() {
                    cx.rhs(i, b, Class::Const)
                } else {
                    crate::api::DISCARD
                },
            ];
            cx.inductance(i, b, l);
            let (hold_g, ic_frac) = ind_ic_hold_g(&inst, l, rser);
            if let Some(ic) = ic {
                cx.inductance_ic(i, ic);
                if let Some(frac) = ic_frac {
                    cx.inductance_ic_frac(i, frac);
                }
            }
            rows.push((cells, rser, ic, hold_g));
            // LTspice's default inductor damping: an explicit
            // Rpar (any value) is a separate resistor from the front end and replaces it.
            if damp_on && params::get(&inst.params, "rpar").is_none() && l > 0.0 {
                let g = 1.0 / (l * LRPAR_PER_HENRY);
                if g.is_finite() && g > 0.0 {
                    let cells = [
                        cx.matrix(i, a, a, Class::Const),
                        cx.matrix(i, c, c, Class::Const),
                        cx.matrix(i, a, c, Class::Const),
                        cx.matrix(i, c, a, Class::Const),
                    ];
                    damp.push(Damping {
                        cells,
                        row: rows.len() - 1,
                        g,
                        inst: i,
                        ends: [a, c, b],
                    });
                }
            }
            // noise: an explicitly given Rser is a thermal series voltage
            // source on the branch row (4kT*Rser, V^2/Hz); LTspice's default 1 mOhm is silent
            // (probes tests/decks/noise/nz_lser, nz_lser2)
            if params::num(&inst.params, "rser").is_some()
                && params::get(&inst.params, "noiseless").is_none()
                && rser != 0.0
            {
                let t = inst.temp.unwrap_or(temp);
                noise.push((i, b, crate::api::noise::thermal(t, rser.abs())));
            }
        }
        Ok(Some(Box::new(IndGroup {
            rows,
            incidence: inc,
            hold: false,
            noise,
            damp,
            tran: false,
            held: false,
        })))
    }
}

// ---------------------------------------------------------------- mutual

pub struct Mutual;

impl DeviceKind for Mutual {
    fn key(&self) -> &'static str {
        "lt:elem:K"
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        kind_is(ir, inst, InstKind::Mutual)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let (temp, tnom) = (cx.run().temp, cx.run().tnom);
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, &["value", "k"], "lt:elem:K")?;
            let k = value_or_decline(&inst, i, &["k", "value"], "lt:elem:K")?;
            if !(k.abs() <= 1.0) {
                return Err(Decline::new("lt:elem:K:range", Some(i), "|k| > 1"));
            }
            if inst.controls.len() < 2 {
                return Err(Decline::new(
                    "lt:elem:K:inductors",
                    Some(i),
                    "K needs 2 inductors",
                ));
            }
            let mut ls = Vec::new();
            for &c in &inst.controls {
                let ci = &cx.circuit().instances[c as usize];
                if ci.kind == InstKind::FluxInductor {
                    // LTspice: "Mutual inductance statements aren't supported between arbitrary
                    // inductors" (fatal; probe lf_k)
                    return Err(Decline::new(
                        "lt:elem:K:flux",
                        Some(i),
                        format!(
                            "{}: K cannot couple {}, a coil with Flux= or with a magnetic core \
                             (nor in LTspice): put it across one side of an ideal transformer",
                            inst.name, ci.name
                        ),
                    ));
                }
                if ci.kind != InstKind::Inductor {
                    return Err(Decline::new(
                        "lt:elem:K:target",
                        Some(i),
                        "K couples a non-inductor",
                    ));
                }
                let b = ci.branch.ok_or_else(|| {
                    Decline::new("lt:elem:L:branch", Some(c), "inductor without branch")
                })?;
                let (l, _) = inductor_values(cx.circuit(), c, temp, tnom)?;
                ls.push((b, l));
            }
            for x in 0..ls.len() {
                for y in x + 1..ls.len() {
                    if ls[x].0 == ls[y].0 {
                        return Err(Decline::new(
                            "lt:elem:K:duplicate-inductor",
                            Some(i),
                            "the same inductor twice on one K (LTspice: \"Duplicate inductor\")",
                        ));
                    }
                    let m = k * (ls[x].1 * ls[y].1).sqrt();
                    cx.mutual(i, ls[x].0, ls[y].0, m);
                }
            }
        }
        // once per plan, over all K of the circuit (a group may be split into chunks)
        let c = cx.circuit();
        let first = c.instances.iter().position(|x| x.kind == InstKind::Mutual);
        if first.is_some() && first == insts.first().map(|&i| i as usize) {
            check_coupled_sets(c)?;
        }
        Ok(None)
    }
}

/// How far below zero the smallest eigenvalue of `n` coupled inductors' matrix of k may be and
/// still be read as rounding of the given k: six typed decimals (`0.707107` for 1/sqrt(2)) are
/// off by up to 5e-7 each, which moves an eigenvalue by up to `n - 1` times that. Measured
/// (three windings, k = 1, 1, 1 - eps): LTspice runs off to 1e308 from -3e-6 on with 10 and
/// 50 ohm loads, and still gives the right waveforms at -3e-7.
fn k_rounding(n: usize) -> f64 {
    (n - 1) as f64 * 5e-7
}

/// Below this the sign of an eigenvalue has no effect: at -3e-10 both programs give the k = 1
/// result even with 1 mohm in every winding, at -3e-9 both run off.
const K_HARMLESS: f64 = 1e-10;

/// Declines K statements that describe no physical set of windings.
/// - A pair of inductors coupled by two statements (`lt:elem:K:multiply-defined`): LTspice
///   stops with "Mutual inductance between Inductors .. is multiply defined", also for k = 0
///   and for a pair inside a longer list.
/// - A set whose inductance matrix has a negative eigenvalue (`lt:elem:K:not-positive`): it
///   can give off energy without end, and the transient runs to infinity (as in LTspice, which
///   says nothing). `L = D K D` with `D = diag(sqrt(L))`, so the test is on the matrix `K` of
///   the coupling coefficients (unit diagonal) and does not depend on the inductances.
///
/// `K` may be singular (k = 1 is an ideal transformer) and negative within the rounding of the
/// given k ([`k_rounding`]; [`coupling_warnings`] names such a set).
fn check_coupled_sets(c: &fs_ir::Circuit) -> Result<(), Decline> {
    let pairs = coupled_pairs(c)?;
    let name = |i: InstId| c.instances[i as usize].name.as_str();
    if let Some(w) = pairs
        .windows(2)
        .filter(|w| (w[0].0, w[0].1) == (w[1].0, w[1].1))
        .min_by_key(|w| w[1].2)
    {
        return Err(Decline::new(
            "lt:elem:K:multiply-defined",
            Some(w[1].2),
            format!(
                "the coupling of {} and {} is already given by {} (LTspice: \"Mutual inductance \
                 between Inductors is multiply defined\")",
                name(w[1].0),
                name(w[1].1),
                name(w[0].2)
            ),
        ));
    }
    match indefinite_set(c, &pairs, k_rounding) {
        Some((k, set)) => Err(Decline::new(
            "lt:elem:K:not-positive",
            Some(k),
            format!(
                "{set} cannot exist together: the inductance matrix is not positive definite and \
                 the run would grow without bound (a missing K, a wrong sign or a too large k)"
            ),
        )),
        None => Ok(()),
    }
}

/// Warning line of a coupled set that passes [`check_coupled_sets`] only as rounding of its k.
pub fn coupling_warnings(c: &fs_ir::Circuit) -> Vec<String> {
    let Ok(pairs) = coupled_pairs(c) else {
        return Vec::new();
    };
    indefinite_set(c, &pairs, |_| K_HARMLESS)
        .map(|(_, set)| {
            format!(
                "WARNING: lt:elem:K:rounded-indefinite: {set} are slightly too large to exist \
                 together (rounded k?): with small winding resistances the run can grow without \
                 bound; lower one k a little"
            )
        })
        .into_iter()
        .collect()
}

/// A coupled pair: lower inductor, higher inductor, K instance, k.
type Pair = (InstId, InstId, InstId, f64);

/// The pairs of every K of the circuit, sorted by pair, then card.
fn coupled_pairs(c: &fs_ir::Circuit) -> Result<Vec<Pair>, Decline> {
    let mut pairs: Vec<Pair> = Vec::new();
    for (i, inst) in c.instances.iter().enumerate() {
        if inst.kind != InstKind::Mutual {
            continue;
        }
        let k = value_or_decline(inst, i as InstId, &["k", "value"], "lt:elem:K")?;
        for (x, &a) in inst.controls.iter().enumerate() {
            for &b in &inst.controls[x + 1..] {
                pairs.push((a.min(b), a.max(b), i as InstId, k));
            }
        }
    }
    pairs.sort_unstable_by_key(|p| (p.0, p.1, p.2));
    Ok(pairs)
}

/// The first coupled set whose matrix of k has an eigenvalue below `-tol(n)`: its first K and
/// the text "the couplings <K names> of <inductors>".
fn indefinite_set(
    c: &fs_ir::Circuit,
    pairs: &[Pair],
    tol: impl Fn(usize) -> f64,
) -> Option<(InstId, String)> {
    let name = |i: InstId| c.instances[i as usize].name.as_str();
    // the coupled sets: union of the inductors, the lowest one is the root
    let mut ind: Vec<InstId> = pairs.iter().flat_map(|p| [p.0, p.1]).collect();
    ind.sort_unstable();
    ind.dedup();
    let at = |i: InstId| ind.binary_search(&i).expect("listed");
    let mut root: Vec<usize> = (0..ind.len()).collect();
    fn find(root: &mut [usize], mut i: usize) -> usize {
        while root[i] != i {
            root[i] = root[root[i]];
            i = root[i];
        }
        i
    }
    // row sums of |k|
    let mut sum = vec![0.0f64; ind.len()];
    for p in pairs {
        let (a, b) = (at(p.0), at(p.1));
        sum[a] += p.3.abs();
        sum[b] += p.3.abs();
        let (ra, rb) = (find(&mut root, a), find(&mut root, b));
        root[ra.max(rb)] = ra.min(rb);
    }
    // per root: its inductors (ascending) and its pairs
    let mut sets: Vec<(Vec<usize>, Vec<&Pair>)> = vec![Default::default(); ind.len()];
    for i in 0..ind.len() {
        let r = find(&mut root, i);
        sets[r].0.push(i);
    }
    for p in pairs {
        let r = find(&mut root, at(p.0));
        sets[r].1.push(p);
    }
    for (set, own) in &sets {
        // no row above 1: never negative (Gershgorin); two inductors: |k| <= 1 is enough
        if set.len() < 3 || set.iter().all(|&i| sum[i] <= 1.0) {
            continue;
        }
        let n = set.len();
        let col = |i: InstId| set.binary_search(&at(i)).expect("in the set");
        let mut m = vec![0.0f64; n * n];
        for p in own {
            m[col(p.1) * n + col(p.0)] = p.3;
        }
        for x in 0..n {
            m[x * n + x] = 1.0 + tol(n);
        }
        if cholesky_exists(&mut m, n) {
            continue;
        }
        let mut ks: Vec<InstId> = own.iter().map(|p| p.2).collect();
        ks.sort_unstable();
        ks.dedup();
        let list = |v: &mut dyn Iterator<Item = InstId>| {
            let v: Vec<&str> = v.map(name).collect();
            match v.len() {
                0..=6 => v.join(", "),
                len => format!("{} (+{} more)", v[..6].join(", "), len - 6),
            }
        };
        return Some((
            ks[0],
            format!(
                "the couplings {} of {}",
                list(&mut ks.iter().copied()),
                list(&mut set.iter().map(|&i| ind[i]))
            ),
        ));
    }
    None
}

/// Whether the symmetric `n` x `n` matrix (lower triangle of `m`, row by row; overwritten) has
/// a Cholesky factor, i.e. is positive definite up to rounding of order `n` * 1e-16.
fn cholesky_exists(m: &mut [f64], n: usize) -> bool {
    for y in 0..n {
        for x in 0..=y {
            let mut s = m[y * n + x];
            for z in 0..x {
                s -= m[y * n + z] * m[x * n + z];
            }
            if x < y {
                m[y * n + x] = s / m[x * n + x];
            } else if s > 0.0 {
                m[y * n + y] = s.sqrt();
            } else {
                return false;
            }
        }
    }
    true
}

// ---------------------------------------------------------------- controlled sources

pub struct Controlled(pub InstKind);

/// G/F output current from the first terminal through the source to the second: `k * u`
/// with `u` the controlling voltage (G: `v(c+) - v(c-)`) or branch current (F).
struct CtlGroup {
    stamps: ConstGroup,
    probes: Vec<(InstId, f64, [u32; 2])>,
    /// Per probe: both output terminals on ground (C19b: the row sum at ground is KCL over the
    /// non-ground terminals, which do not carry the output current; AC takes `AcProbe::Row`).
    out_gnd: Vec<bool>,
}

impl Group for CtlGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// Small signal: the DC load at the OP is the small-signal model.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noiseless in `.noise` (LTspice probes tests/decks/noise/).
    fn noise_support(&self) -> bool {
        true
    }
    fn consistency(
        &mut self,
        _cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        Some(true)
    }
    fn eval_const(&self, out: &mut [f64]) {
        self.stamps.eval_const(out);
    }
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        for p in &self.probes {
            sink(p.0, "I");
        }
    }
    fn currents(&self, x: &[f64], _st: &crate::api::States, out: &mut [f64]) {
        for (o, &(_, k, [a, b])) in out.iter_mut().zip(&self.probes) {
            *o = k * (x[a as usize] - x[b as usize]);
        }
    }
    /// The current into the first output terminal: its row sum (at ground KCL over the other
    /// terminals), or with both outputs on ground the output row `k * u` itself.
    fn ac_probe(&self, k: usize) -> crate::api::AcProbe {
        if self.out_gnd[k] {
            crate::api::AcProbe::Row
        } else {
            crate::api::AcProbe::Terminal(0)
        }
    }
    fn ac_probe_row(&self, k: usize, sink: &mut dyn FnMut(u32, f64, f64)) {
        if self.out_gnd.get(k) == Some(&true) {
            let (_, g, [a, b]) = self.probes[k];
            sink(a, g, 0.0);
            sink(b, -g, 0.0);
        }
    }
}

impl DeviceKind for Controlled {
    fn key(&self) -> &'static str {
        match self.0 {
            InstKind::Vcvs => "lt:elem:E",
            InstKind::Vccs => "lt:elem:G",
            InstKind::Cccs => "lt:elem:F",
            _ => "lt:elem:H",
        }
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        kind_is(ir, inst, self.0)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let prefix = self.key();
        let mut g = ConstGroup {
            cells: Vec::new(),
            vals: Vec::new(),
        };
        let mut probes = Vec::new();
        let mut out_gnd = Vec::new();
        let mut put = |cx: &mut dyn PlanCx, i, r, c, v: f64| {
            let cell = cx.matrix(i, r, c, Class::Const);
            g.cells.push(cell);
            g.vals.push(v);
            cell
        };
        // the gain entries are the output coefficients LTspice scales during source stepping
        // (`PlanCx::src_scaled`); the incidence is not scaled
        let gain = |cx: &mut dyn PlanCx, i, cell| cx.src_scaled(i, cell);
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            params::check_known(&inst, i, &["value", "gain"], prefix)?;
            if inst.m != 1.0 {
                return Err(Decline::new(
                    format!("{prefix}:m"),
                    Some(i),
                    "m on a controlled source",
                ));
            }
            let k = value_or_decline(&inst, i, &["gain", "value"], prefix)?;
            let t = &inst.terminals;
            match self.0 {
                InstKind::Vcvs | InstKind::Ccvs => {
                    let b = inst.branch.ok_or_else(|| {
                        Decline::new(format!("{prefix}:branch"), Some(i), "no branch unknown")
                    })?;
                    put(cx, i, t[0], b, 1.0);
                    put(cx, i, t[1], b, -1.0);
                    put(cx, i, b, t[0], 1.0);
                    put(cx, i, b, t[1], -1.0);
                    if self.0 == InstKind::Vcvs {
                        let c = put(cx, i, b, t[2], -k);
                        gain(cx, i, c);
                        let c = put(cx, i, b, t[3], k);
                        gain(cx, i, c);
                    } else {
                        let bc = params::control_branch(cx.circuit(), &inst, i, prefix)?;
                        let c = put(cx, i, b, bc, -k);
                        gain(cx, i, c);
                    }
                }
                InstKind::Vccs => {
                    for (r, q, v) in [(0, 2, k), (0, 3, -k), (1, 2, -k), (1, 3, k)] {
                        let c = put(cx, i, t[r], t[q], v);
                        gain(cx, i, c);
                    }
                    probes.push((i, k, [t[2], t[3]]));
                    out_gnd.push(t[0] == fs_ir::GROUND && t[1] == fs_ir::GROUND);
                }
                _ => {
                    let bc = params::control_branch(cx.circuit(), &inst, i, prefix)?;
                    let c = put(cx, i, t[0], bc, k);
                    gain(cx, i, c);
                    let c = put(cx, i, t[1], bc, -k);
                    gain(cx, i, c);
                    probes.push((i, k, [bc, 0]));
                    out_gnd.push(t[0] == fs_ir::GROUND && t[1] == fs_ir::GROUND);
                }
            }
        }
        Ok(Some(Box::new(CtlGroup {
            stamps: g,
            probes,
            out_gnd,
        })))
    }
}
