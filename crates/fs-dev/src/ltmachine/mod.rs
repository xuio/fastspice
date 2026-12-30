//! LTspice `.machine` state machines (`InstKind::LtMachine`). Evidence:
//! probes `tests/decks/front/fe2/machine/`.
//!
//! The machine is **explicit** (spec 3): at every accepted point (S5 `accept`, also the one call
//! after the transient OP or the `uic` initialization) the rules are evaluated on the accepted
//! solution and the committed state, at most one transition fires (`*` rules first, then the
//! current state's rules, each in card order; the first true condition wins, a self-transition
//! included), and the outputs are evaluated with the new state on the same solution. During the
//! next step every output is an ideal current source of `value * 1e-3` A from `n-` into `n+`
//! (STEP class); in the OP phases (`.op`, `.dc`, the transient OP) every output is 0.
//!
//! **State** lives in the core's state vectors ([`NSLOT`] slots + one per output): `hist[0]` is the
//! committed state, `accept` writes the candidate into `s0`, so a rejected attempt never
//! commits (by construction).
//!
//! **Step control** (spec 4, LTspice's measured behaviour): a candidate point at which the
//! state changes with `h > tres` is rejected through [`Group::trunc`] with `h/8`; after an
//! accepted transition [`Group::max_step`] bounds the next step by `tres`, where `tres =
//! max(tripdt, 1e-12 + 1e-9·t)` (and at least `minbreak`). A machine that changed state on more
//! than half of a window of [`CHATTER_WINDOW`] accepted points gets neither bound for the next
//! window (chatter guard, counted as `lt:machine:chatter`; LTspice crawls forever there).
//!
//! Expressions run on the fs-expr T1 VM (one lane) in every tier (one scalar code path, declared
//! shared; T1 is bit-identical to the T0 interpreter by the fs-expr tier contract): the machine
//! is evaluated once per accepted point, never inside Newton. Only root values and flags are read.

use fs_expr::{Canon, EvalOut, Program, Vm, prim};
use fs_ir::{ExprId, InstId, InstKind, Leaf, UnknownId, Value};

use crate::api::{
    CellId, Class, Decline, DeviceKind, Diagnostic, Group, Phase, PhaseCx, PlanCx, States, StepCx,
};
use crate::params;

#[cfg(test)]
mod tests;

const KEY: &str = "lt:machine";

/// State slots per instance before the per-output values.
pub const NSLOT: u32 = 7;
const S_IDX: usize = 0; // state index
const S_CHG: usize = 1; // 1 if the state changed at this point
const S_ERR: usize = 2; // 1 if an evaluated expression raised its error flag (G1)
const S_WFIRE: usize = 3; // chatter window: points with a transition
const S_WPTS: usize = 4; // chatter window: points
const S_CHAT: usize = 5; // chattering windows so far
const S_SUP: usize = 6; // 1 while the step bounds are suspended (chatter guard)
const S_OUT: usize = 7; // output values (before the 1e-3 A/V scale)

/// Output current per unit of the output expression (spec 2.3, probes m02, m21: `value * 1e-3`).
pub const OUT_SCALE: f64 = 1e-3;
/// Default time resolution `TRES_ABS + TRES_REL·t` (spec 4, probes m01, m14, m20*).
pub const TRES_ABS: f64 = 1e-12;
pub const TRES_REL: f64 = 1e-9;
/// Step cut on a transition with `h > tres` (spec 4, probe m01: LTspice's /8 sequence).
pub const CUT: f64 = 8.0;
/// Chatter guard window (accepted points).
pub const CHATTER_WINDOW: u32 = 64;

pub struct LtMachine;

/// Where a canonical variable comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Src {
    U(UnknownId),
    State,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Par {
    Time,
    Temp,
    Zero,
}

/// One canonical expression set (rule conditions or outputs) and its one-lane T1 VM.
struct Prog {
    prog: Program,
    vm: Vm,
    vars: Vec<Src>,
    pars: Vec<Par>,
}

impl Prog {
    fn new(
        ir: &fs_ir::Circuit,
        i: InstId,
        roots: &[ExprId],
        n_states: usize,
    ) -> Result<Prog, Decline> {
        let canon =
            Canon::new(&ir.exprs, roots).map_err(|u| Decline::new(u.key, Some(i), u.message))?;
        let mut vars = Vec::with_capacity(canon.vars.len());
        for v in &canon.vars {
            vars.push(match v {
                Leaf::V(u) | Leaf::Branch(u) => Src::U(*u),
                Leaf::X if n_states > 0 => Src::State,
                Leaf::X => {
                    return Err(Decline::new(
                        format!("{KEY}:state:none"),
                        Some(i),
                        "`state` in a .machine without .state cards (not probed)",
                    ));
                }
                other => {
                    return Err(Decline::new(
                        format!("{KEY}:leaf"),
                        Some(i),
                        format!("unsupported leaf {other:?} in a .machine expression"),
                    ));
                }
            });
        }
        let pars = canon
            .pars
            .iter()
            .map(|l| match l {
                Leaf::Time => Par::Time,
                Leaf::Temp => Par::Temp,
                _ => Par::Zero,
            })
            .collect();
        let prog = Program::compile(&canon);
        let mut vm = Vm::new(&prog, 1);
        // constant registers are program inputs (never written by the code): set once
        for (s, &v) in canon.consts.iter().enumerate() {
            vm.set_const(&prog, s, 0, v);
        }
        Ok(Prog {
            prog,
            vm,
            vars,
            pars,
        })
    }

    /// Evaluate every root at solution `x`, state value `sv`, time `t`: root values and flags
    /// into `eo` (tangents and decisions are not read by the machine and stay untouched).
    fn eval(&mut self, x: &[f64], sv: f64, t: f64, temp: f64, eo: &mut EvalOut) {
        for (j, v) in self.vars.iter().enumerate() {
            let v = match v {
                Src::U(u) => x[*u as usize],
                Src::State => sv,
            };
            self.vm.set_var(j, 0, v);
        }
        for (j, p) in self.pars.iter().enumerate() {
            let v = match p {
                Par::Time => t,
                Par::Temp => temp,
                Par::Zero => 0.0,
            };
            self.vm.set_par(&self.prog, j, 0, v);
        }
        self.vm.run(&self.prog, 1);
        let n = self.prog.n_roots();
        eo.values.resize(n, 0.0);
        eo.flags.resize(n, false);
        for r in 0..n {
            eo.values[r] = self.vm.value(&self.prog, r, 0);
            eo.flags[r] = self.vm.flag(&self.prog, r, 0);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Rule {
    to: u32,
    /// Root index in the rule program.
    root: u32,
}

/// One machine.
struct Mach {
    inst: InstId,
    base: usize,
    values: Vec<f64>,
    star: Vec<Rule>,
    from: Vec<Vec<Rule>>,
    rules: Option<Prog>,
    outs: Option<Prog>,
    cells: Vec<[CellId; 2]>,
    tripdt: f64,
}

/// Scratch of the evaluations (allocated once; the time loop never allocates).
#[derive(Default)]
struct Scratch {
    eo: EvalOut,
    /// Output values of the last [`Mach::evaluate`] (NaN where the expression raised its flag).
    outs: Vec<f64>,
}

impl Mach {
    /// Spec 3: from state `cur` at solution `x` and time `t`: the next state (first true rule:
    /// `*` rules, then `cur`'s rules, card order; a NaN condition is false) and whether an
    /// evaluated expression raised its error flag; the outputs with the next state go to
    /// `sc.outs`.
    fn evaluate(
        &mut self,
        cur: u32,
        x: &[f64],
        t: f64,
        temp: f64,
        sc: &mut Scratch,
    ) -> (u32, bool) {
        let values = &self.values;
        let sv = |k: u32| values.get(k as usize).copied().unwrap_or(0.0);
        let mut next = cur;
        let mut err = false;
        if let Some(p) = self.rules.as_mut() {
            p.eval(x, sv(cur), t, temp, &mut sc.eo);
            let own = self.from.get(cur as usize).map_or(&[][..], |v| &v[..]);
            for r in self.star.iter().chain(own) {
                err |= sc.eo.flags[r.root as usize];
                if prim::truth(sc.eo.values[r.root as usize]) {
                    next = r.to;
                    break;
                }
            }
        }
        sc.outs.clear();
        if let Some(p) = self.outs.as_mut() {
            p.eval(x, sv(next), t, temp, &mut sc.eo);
            for (&v, &f) in sc.eo.values.iter().zip(&sc.eo.flags) {
                let v = if f || !v.is_finite() { f64::NAN } else { v };
                err |= v.is_nan();
                sc.outs.push(v);
            }
        }
        (next, err)
    }

    /// Spec 4: the time resolution at `cx`.
    fn tres(&self, cx: &StepCx) -> f64 {
        let d = TRES_ABS + TRES_REL * cx.t;
        fs_spec::fmax(fs_spec::fmax(self.tripdt, d), cx.minbreak)
    }
}

pub struct MachGroup {
    m: Vec<Mach>,
    op: bool,
    temp: f64,
    /// The explicit `time` is held at the OP time 0 (pseudo-transient OP;
    /// `Group::hold_sources`).
    time_held: bool,
    sc: Scratch,
    staged_chat: Vec<u32>,
    chat: Vec<u32>,
    /// `RunCx::s1_lanes` (`.options fs_s1lanes=1`): the FSSPEC-2 S1 rule is on.
    s1: bool,
}

impl MachGroup {
    /// Committed state index at `hist0` (a damaged index reads as the initial state).
    fn cur(&self, k: usize, hist0: &[f64]) -> u32 {
        let v = hist0[self.m[k].base + S_IDX];
        if v >= 0.0 && (v as usize) < self.m[k].values.len().max(1) {
            v as u32
        } else {
            0
        }
    }
}

impl Group for MachGroup {
    /// The chatter mirror is written again from the slots at every accepted point.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::States
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.time_held = phase.is_some();
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.op = matches!(cx.phase, Phase::DcOp | Phase::TranOp);
        self.temp = cx.run.temp;
    }

    /// FSSPEC-2 S1, with `fs_s1lanes=1` (else no rule): the machine stamps
    /// only STEP cells (the outputs of the committed state) and no ITER cells, so its part of
    /// the system does not depend on x within a step: every iterate passes. (The state rules
    /// run at `accept` on the accepted solution, as without S1.)
    fn consistency(
        &mut self,
        cx: &crate::api::IterCx,
        _x: &[f64],
        _st: &mut States,
    ) -> Option<bool> {
        self.s1.then_some(cx.mode.phase == Phase::Tran)
    }

    /// The output currents of the committed point; 0 in the OP phases (probes m04, m05, m22).
    fn eval_step(&mut self, _cx: &StepCx, st: &mut States, out: &mut [f64]) {
        for m in &self.m {
            let h = st.hist[0];
            let err = !self.op && h[m.base + S_ERR] != 0.0;
            for (k, c) in m.cells.iter().enumerate() {
                let i = if self.op {
                    0.0
                } else if err {
                    f64::NAN
                } else {
                    h[m.base + S_OUT + k] * OUT_SCALE
                };
                out[c[0] as usize] = i;
                out[c[1] as usize] = -i;
            }
        }
    }

    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        // the call after the OP / uic initialization (h = 0): the first state, empty window
        let init = cx.h == 0.0;
        for k in 0..self.m.len() {
            let b = self.m[k].base;
            let h = st.hist[0];
            let (cur, mut fires, mut pts, mut chat, mut sup) = if init {
                (0, 0, 0, 0, 0)
            } else {
                (
                    self.cur(k, h),
                    h[b + S_WFIRE] as u32,
                    h[b + S_WPTS] as u32,
                    h[b + S_CHAT] as u32,
                    h[b + S_SUP] as u32,
                )
            };
            let (next, err) = self.m[k].evaluate(
                cur,
                x,
                crate::api::held_time(self.time_held, cx.t),
                self.temp,
                &mut self.sc,
            );
            let changed = next != cur;
            if !init {
                fires += u32::from(changed);
                pts += 1;
                if pts >= CHATTER_WINDOW {
                    sup = u32::from(2 * fires > CHATTER_WINDOW);
                    chat += sup;
                    fires = 0;
                    pts = 0;
                }
            }
            let s0 = &mut *st.s0;
            s0[b + S_IDX] = f64::from(next);
            s0[b + S_CHG] = f64::from(u32::from(changed));
            s0[b + S_ERR] = f64::from(u32::from(err));
            s0[b + S_WFIRE] = f64::from(fires);
            s0[b + S_WPTS] = f64::from(pts);
            s0[b + S_CHAT] = f64::from(chat);
            s0[b + S_SUP] = f64::from(sup);
            for (j, v) in self.sc.outs.iter().enumerate() {
                s0[b + S_OUT + j] = *v;
            }
            self.staged_chat[k] = chat;
        }
    }

    fn commit(&mut self, _cx: &StepCx) {
        self.chat.copy_from_slice(&self.staged_chat);
    }

    /// Spec 4: a transition with `h > tres` rejects the point (`h/8`); an evaluation error is
    /// G1 (NaN).
    fn trunc(&self, cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        let mut lim = f64::INFINITY;
        for m in &self.m {
            let s0 = &*st.s0;
            if s0[m.base + S_ERR] != 0.0 {
                return f64::NAN;
            }
            if s0[m.base + S_CHG] != 0.0 && s0[m.base + S_SUP] == 0.0 && cx.h > m.tres(cx) {
                lim = fs_spec::fmin(lim, cx.h / CUT);
            }
        }
        lim
    }

    /// Spec 4: after a transition the next step is at most `tres`.
    fn max_step(&self, cx: &StepCx, _x: &[f64], st: &States) -> f64 {
        let mut lim = f64::INFINITY;
        for m in &self.m {
            let s0 = &*st.s0;
            if s0[m.base + S_CHG] != 0.0 && s0[m.base + S_SUP] == 0.0 {
                lim = fs_spec::fmin(lim, m.tres(cx));
            }
        }
        lim
    }

    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        for (m, &c) in self.m.iter().zip(&self.chat) {
            if c > 0 {
                sink(&Diagnostic {
                    inst: m.inst,
                    key: "lt:machine:chatter",
                    count: u64::from(c),
                    message: ".machine changed state on more than half of 64 accepted points; step bounds suspended for the next window",
                });
            }
        }
    }
}

/// The machine's IR parameters (fs-ir `InstKind::LtMachine`).
struct Cfg {
    tripdt: f64,
    values: Vec<f64>,
    rules: Vec<(i64, u32, ExprId)>,
    outputs: Vec<ExprId>,
}

fn bad(i: InstId, what: &str) -> Decline {
    Decline::new(
        format!("{KEY}:ir"),
        Some(i),
        format!("malformed .machine instance: {what}"),
    )
}

fn cfg(inst: &fs_ir::Instance, i: InstId) -> Result<Cfg, Decline> {
    params::check_known(inst, i, &["tripdt", "state", "rule", "output"], KEY)?;
    if inst.m != 1.0 {
        return Err(Decline::new(format!("{KEY}:m"), Some(i), "m on a .machine"));
    }
    let mut c = Cfg {
        tripdt: 0.0,
        values: Vec::new(),
        rules: Vec::new(),
        outputs: Vec::new(),
    };
    for p in &inst.params {
        match (p.key.as_str(), &p.value) {
            ("tripdt", Value::Num(v)) if v.is_finite() && *v > 0.0 => c.tripdt = *v,
            ("state", Value::List(l)) => match l.as_slice() {
                [Value::Str(_), Value::Num(v)] if v.is_finite() => c.values.push(*v),
                _ => return Err(bad(i, "state")),
            },
            ("rule", Value::List(l)) => match l.as_slice() {
                [Value::Num(f), Value::Num(t), Value::Expr(e)] => {
                    c.rules.push((*f as i64, *t as u32, *e));
                }
                _ => return Err(bad(i, "rule")),
            },
            ("output", Value::Expr(e)) => c.outputs.push(*e),
            _ => return Err(bad(i, &p.key)),
        }
    }
    let n = c.values.len() as i64;
    for &(f, t, _) in &c.rules {
        if !(f == -1 || (0..n).contains(&f)) || i64::from(t) >= n {
            return Err(bad(i, "rule state index"));
        }
    }
    if inst.terminals.len() != 2 * c.outputs.len() {
        return Err(bad(i, "terminals"));
    }
    Ok(c)
}

impl DeviceKind for LtMachine {
    fn key(&self) -> &'static str {
        "lt:dot:machine"
    }

    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::LtMachine
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut ms = Vec::with_capacity(insts.len());
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let c = cfg(&inst, i)?;
            let ns = c.values.len();
            let mut star = Vec::new();
            let mut from = vec![Vec::new(); ns];
            let mut roots = Vec::new();
            for (k, &(f, t, e)) in c.rules.iter().enumerate() {
                let r = Rule {
                    to: t,
                    root: k as u32,
                };
                if f < 0 {
                    star.push(r);
                } else {
                    from[f as usize].push(r);
                }
                roots.push(e);
            }
            let rules = if roots.is_empty() {
                None
            } else {
                Some(Prog::new(cx.circuit(), i, &roots, ns)?)
            };
            let outs = if c.outputs.is_empty() {
                None
            } else {
                Some(Prog::new(cx.circuit(), i, &c.outputs, ns)?)
            };
            let base = cx.states(i, NSLOT + c.outputs.len() as u32) as usize;
            let cells = inst
                .terminals
                .chunks(2)
                .map(|pn| [cx.rhs(i, pn[0], Class::Step), cx.rhs(i, pn[1], Class::Step)])
                .collect();
            ms.push(Mach {
                inst: i,
                base,
                values: c.values,
                star,
                from,
                rules,
                outs,
                cells,
                tripdt: c.tripdt,
            });
        }
        let n = ms.len();
        Ok(Some(Box::new(MachGroup {
            m: ms,
            op: true,
            temp: cx.run().temp,
            time_held: false,
            sc: Scratch::default(),
            staged_chat: vec![0; n],
            chat: vec![0; n],
            s1: cx.run().s1_lanes >= 1,
        })))
    }
}
