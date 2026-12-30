//! Independent sources V and I: waveforms from `fs_spec::wave`, `startup`.
//!
//! Value rule (STEP class): DC OP (`Phase::DcOp`): the DC value if given, else the waveform at
//! t = 0, else 0. Transient OP and transient: the waveform at `t` if any, else the DC value
//! (with `startup`: a top-level DC-only source ramps linearly from 0 over 20 µs, as LTspice;
//! `fs_spec::wave::startup_ramps`). The
//! value is multiplied by the source-stepping factor. V: incidence CONST, branch RHS STEP.
//! I: current from the first to the second terminal through the source (RHS STEP).
//! `Rser`/`Cpar`/`Rpar` are front-end expansions and declined here.
//!
//! I `load` (LTspice; probes tests/decks/decl1/i_load_*): the source behaves as a load. With
//! `I0` the value above (DC, or PWL/SIN/EXP/PULSE at `t`, times the
//! source-stepping factor) and
//! `V = V(p) - V(n)`, the current from p through the source to n is `I = max(I0, 0) * g(V)`,
//! `g = 1` for `V >= 0.5`, `g = 4V - 4V^2` for `0 <= V < 0.5`, `g = 4V` for `V < 0` (knee fixed at
//! 0.5 V, independent of `I0`; a negative `I0` gives 0 A). `g` is C1, so the load is an ordinary
//! ITER-class conductance `I0 g'(V)` plus RHS (its FSSPEC-2 S1 residual is checked against the
//! last load); AC sees that conductance at the OP. Combinations no probe covers (SFFM, FRA, AC excitation, `.dc` sweep of the source, `.noise`, `.tf`)
//! are declined. `.tran startup` (probe decl1/i_load_startup): `I0` follows the startup
//! rule above (a top-level DC-only `load` source ramps `I0` from 0 over 20 µs; PWL and
//! subcircuit `load` sources are not ramped) and the law applies to that `I0`.

use fs_ir::{InstId, InstKind, WaveKind};
use fs_spec::wave::{
    BreakCursor, WaveError, Waveform, exp_scale, lt_maxstep, startup_ramp, startup_ramps,
};

use crate::api::{
    CellId, Class, Decline, DeviceKind, Group, Phase, PhaseCx, PlanCx, States, StepCx,
};
use crate::params;

/// Scale of the defaults of EXP in the run of `c` ([`exp_scale`]).
pub(crate) fn run_exp_scale(c: &fs_ir::Circuit) -> f64 {
    exp_scale(match c.tran_scale() {
        Some((tstop, max)) => lt_maxstep(Some(tstop), max, None),
        None => lt_maxstep(None, None, c.options.maxstep),
    })
}

pub struct Source(pub InstKind);

struct Inst {
    dc: f64,
    dc_given: bool,
    wave: Option<Waveform>,
    /// V: (p,b), (n,b), (b,p), (b,n), rhs b. I: rhs p, rhs n.
    cells: [CellId; 5],
    inst: InstId,
    /// Value of the last S3 evaluation (I: the reported current `I(I1)`).
    val: f64,
    /// A DC-only source ramped by `startup`: when the OP was found by inspection (no load),
    /// LTspice reports its DC value in the OP row (devprobe src_startup, src_startup_short:
    /// `I(I1)` = 2m at t = 0 while the source is at 0); after a solved OP the value it loaded,
    /// 0 (src_startup_kinds).
    ramped: bool,
    /// `AC mag phase` (small signal).
    ac: Option<(f64, f64)>,
    /// `.dc` swept value (replaces the DC value and the waveform in the DC phase).
    swept: Option<f64>,
    /// V: the branch unknown.
    br: u32,
    /// I `load`: ITER cells (p,p), (p,n), (n,p), (n,n), rhs p, rhs n; `None` for a plain source.
    load: Option<[CellId; 6]>,
    /// I `load`: terminals p, n.
    pn: [u32; 2],
    /// I `load`: `V(p) - V(n)` of the last load (`eval_iter`), the linearization point that
    /// [`Group::consistency`] checks against (FSSPEC-2 S1).
    load_v0: f64,
}

/// I `load` law (module doc): `(I, dI/dV)` for value `i0` at `v = V(p) - V(n)`.
#[inline]
fn load_law(i0: f64, v: f64) -> (f64, f64) {
    let a = fs_spec::fmax(i0, 0.0);
    if v >= 0.5 {
        (a, 0.0)
    } else if v >= 0.0 {
        (a * (4.0 * v - 4.0 * v * v), a * (4.0 - 8.0 * v))
    } else {
        (a * 4.0 * v, a * 4.0)
    }
}

struct SourceGroup {
    is_v: bool,
    insts: Vec<Inst>,
    phase: Phase,
    /// Lazy breakpoint cursors per instance, reset per analysis phase.
    cursors: Vec<BreakCursor>,
    /// The last accepted point is an operating point (until the first transient step).
    at_op: bool,
    /// The OP of the current phase was found by inspection (`Group::op_by_inspection`).
    op_inspected: bool,
    /// The OP phase whose values the sources hold (`Group::hold_sources`, pseudo-transient OP).
    held: Option<Phase>,
}

fn wave_decline(i: InstId, e: WaveError) -> Decline {
    Decline::new(e.key, Some(i), e.message)
}

impl SourceGroup {
    /// [`Group::currents`] of the I sources; `unloaded`: as before the first S3 evaluation
    /// (`val` = 0, its value at plan time).
    fn i_currents(&self, x: &[f64], out: &mut [f64], unloaded: bool) {
        if !self.is_v {
            for (o, s) in out.iter_mut().zip(&self.insts) {
                let val = if unloaded { 0.0 } else { s.val };
                *o = if s.load.is_some() {
                    load_law(val, x[s.pn[0] as usize] - x[s.pn[1] as usize]).0
                } else if s.ramped && self.at_op && self.op_inspected {
                    s.dc
                } else {
                    val
                };
            }
        }
    }

    fn value(&self, s: &Inst, t: f64) -> f64 {
        // Held (pseudo-transient OP): the value of the held OP phase, i.e. at t = 0; the
        // pseudo time of the steps must not reach the waveform (a PULSE would toggle).
        let (phase, t) = match self.held {
            Some(p) => (p, 0.0),
            None => (self.phase, t),
        };
        if let (Some(v), Phase::DcOp) = (s.swept, phase) {
            return v;
        }
        match (&s.wave, phase) {
            (_, Phase::DcOp) if s.dc_given => s.dc,
            (Some(w), Phase::DcOp) => w.value(0.0),
            (Some(w), _) => w.value(t),
            (None, _) => s.dc,
        }
    }
}

impl Group for SourceGroup {
    /// Its value is a function of time; the break-point cursors find their place again.
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Nothing
    }
    /// FSSPEC-2 S1: plain sources are linear (always consistent); an I `load` instance checks
    /// the residual rule of [`Group::consistency`] for its law against its last load (
    /// `Some(true)` for loads accepted iteration-1 points whose voltage still moved through the
    /// knee, I(I2) off KCL by 11 % on probe k1_load).
    fn consistency(
        &mut self,
        cx: &crate::api::IterCx,
        x: &[f64],
        _st: &mut crate::api::States,
    ) -> Option<bool> {
        for s in &self.insts {
            if s.load.is_none() {
                continue;
            }
            let v1 = x[s.pn[0] as usize] - x[s.pn[1] as usize];
            let (f0, g0) = load_law(s.val, s.load_v0);
            let (f1, _) = load_law(s.val, v1);
            let r = f1 - (f0 + g0 * (v1 - s.load_v0));
            let tol = cx.step.run.reltol * fs_spec::fmax(f1.abs(), f0.abs()) + cx.step.run.abstol;
            if !(r.abs() <= tol) {
                return Some(false);
            }
        }
        Some(true)
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        self.cursors
            .iter_mut()
            .for_each(|c| *c = BreakCursor::default());
        if cx.phase != Phase::Tran {
            self.at_op = true;
            self.op_inspected = false;
        }
    }

    fn op_by_inspection(&mut self) {
        self.op_inspected = true;
    }

    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.held = phase;
    }

    fn eval_const(&self, out: &mut [f64]) {
        if self.is_v {
            for s in &self.insts {
                out[s.cells[0] as usize] = 1.0;
                out[s.cells[1] as usize] = -1.0;
                out[s.cells[2] as usize] = 1.0;
                out[s.cells[3] as usize] = -1.0;
            }
        }
    }

    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        if self.phase == Phase::Tran {
            self.at_op = false;
        }
        for k in 0..self.insts.len() {
            // (LTspice 17.2.4 probes
            // tests/decks/core/srcstep_ctl*): source stepping scales the independent VOLTAGE
            // sources (and the controlled-source outputs); current sources keep their value,
            // with LTspice's scaling only (`StepCx::src_lt`, op.rs item 9; FSSPEC-1 scales all)
            let sf = if self.is_v {
                cx.src_fact
            } else {
                cx.isrc_fact()
            };
            let v = self.value(&self.insts[k], cx.t) * sf;
            let s = &mut self.insts[k];
            s.val = v;
            if self.is_v {
                out[s.cells[4] as usize] = v;
            } else if s.load.is_none() {
                out[s.cells[0] as usize] = -v;
                out[s.cells[1] as usize] = v;
            }
        }
    }

    /// I `load`: the law's linearization at `x` (module doc), `s.val` = the step's `I0`.
    fn eval_iter(
        &mut self,
        _tier: crate::api::Tier,
        _cx: &crate::api::IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        _dec: &mut crate::api::Decisions,
    ) -> Result<crate::api::IterStatus, crate::api::EvalError> {
        for s in &mut self.insts {
            let Some(c) = s.load else { continue };
            let v = x[s.pn[0] as usize] - x[s.pn[1] as usize];
            s.load_v0 = v;
            let (i, g) = load_law(s.val, v);
            let ieq = i - g * v;
            if !(ieq.is_finite() && g.is_finite()) {
                return Err(crate::api::EvalError {
                    inst: s.inst,
                    what: "I load stamp not finite",
                });
            }
            out[c[0] as usize] = g;
            out[c[1] as usize] = -g;
            out[c[2] as usize] = -g;
            out[c[3] as usize] = g;
            out[c[4] as usize] = -ieq;
            out[c[5] as usize] = ieq;
        }
        Ok(crate::api::IterStatus::default())
    }

    /// I sources: the source value of the step (from the first terminal through the source to
    /// the second; LTspice's `I(I1)`). V sources report their branch unknown (core).
    fn current_probes(&self, sink: &mut dyn FnMut(InstId, &'static str)) {
        if !self.is_v {
            for s in &self.insts {
                sink(s.inst, "I");
            }
        }
    }

    /// `uic` t = 0 row: a V source's branch column holds its t = 0 value (LTspice, probes q3
    /// u1_vdc_uic `I(V2)` = 1 for V2 = 1, u5_off_uic SINE offset 0.2 gives 0.2).
    fn uic_row(&self, x: &mut [f64]) {
        if self.is_v {
            for s in &self.insts {
                x[s.br as usize] = match &s.wave {
                    Some(w) => w.value(0.0),
                    None => s.dc,
                };
            }
        }
    }

    fn currents(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        self.i_currents(x, out, false);
    }

    /// A never-evaluated I source's `val` is 0 (the t = 0 row of a skipped-OP transient
    /// reports what its `uic` twin does, not the failed OP's last source-stepped value).
    fn currents_unloaded(&self, x: &[f64], _st: &States, out: &mut [f64]) {
        self.i_currents(x, out, true);
    }

    /// Small signal: the AC excitation at the RHS cells (V: branch row, I: `-ac` at p, `+ac` at
    /// n, the DC value's signs). LTspice probe `ac_src`: `AC mag phase` with the defaults
    /// mag 1 (`AC` alone), phase 0; DC value and waveform do not matter.
    fn ac_support(&self) -> crate::api::AcSupport {
        crate::api::AcSupport::Static
    }
    /// Noiseless in `.noise` (LTspice probes tests/decks/noise/).
    fn noise_support(&self) -> bool {
        true
    }
    fn ac_load(
        &mut self,
        _cx: &crate::api::AcCx,
        _x: &[f64],
        _st: &mut States,
        ac: &mut crate::api::AcStamp,
    ) -> Result<(), crate::api::EvalError> {
        for s in &self.insts {
            let Some((mag, ph)) = s.ac else { continue };
            if self.is_v {
                ac.source(Class::Step, s.cells[4], mag, ph, 1.0);
            } else {
                ac.source(Class::Step, s.cells[0], mag, ph, -1.0);
                ac.source(Class::Step, s.cells[1], mag, ph, 1.0);
            }
        }
        Ok(())
    }
    fn dc_sweep(&mut self, inst: InstId, value: f64) -> bool {
        match self.insts.iter_mut().find(|s| s.inst == inst) {
            Some(s) => {
                s.swept = Some(value);
                true
            }
            None => false,
        }
    }

    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        if self.phase == Phase::DcOp {
            return;
        }
        // each corner once, at the first accepted point whose window holds it (the eager
        // per-point re-posting cost ~1k table insertions per point on 120-source decks)
        let near = cx.bk_near();
        for (s, cur) in self.insts.iter().zip(&mut self.cursors) {
            if let Some(w) = &s.wave {
                w.breakpoints_lazy(cur, cx.t, near, sink);
            }
        }
    }
}

impl DeviceKind for Source {
    fn key(&self) -> &'static str {
        if self.0 == InstKind::Vsource {
            "lt:elem:V"
        } else {
            "lt:elem:I"
        }
    }
    fn handles(&self, ir: &fs_ir::Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == self.0
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let is_v = self.0 == InstKind::Vsource;
        let prefix = self.key();
        let startup = cx
            .circuit()
            .analyses
            .iter()
            .any(|a| matches!(a, fs_ir::Analysis::Tran { startup: true, .. }));
        let ramp = fs_spec::defaults::STARTUP_RAMP.value;
        // EXP defaults scale with LTspice's transient maxstep (fs_spec::wave::exp_scale)
        let exp_h = run_exp_scale(cx.circuit());
        let mut out = Vec::with_capacity(insts.len());
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let load = !is_v && params::get(&inst.params, "load").is_some();
            params::check_known(&inst, i, if load { &["load"] } else { &[] }, prefix)?;
            if load {
                load_unprobed(cx.circuit(), &inst, i)?;
            }
            if inst.m != 1.0 {
                return Err(Decline::new(
                    format!("{prefix}:m"),
                    Some(i),
                    "m on a source",
                ));
            }
            let src = inst.source.clone();
            let dc = src.as_ref().and_then(|s| s.dc);
            let wave = match src.as_ref().and_then(|s| s.wave.as_ref()) {
                None => None,
                Some(w) => Some(
                    match w.kind {
                        WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
                        WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
                        WaveKind::Exp => Waveform::exp(&w.args, exp_h),
                        WaveKind::Pwl => {
                            // `.hb` reads one period of it (fs-core hb/source.rs), also under
                            // `.ac ... hb`
                            let hb = (cx.circuit().analyses.iter())
                                .all(|a| matches!(a, fs_ir::Analysis::Hb { .. }) || a.on_hb());
                            if w.pwl_repeat.is_some() && !hb {
                                return Err(Decline::new(
                                    "lt:wave:pwl:repeat",
                                    Some(i),
                                    "PWL repeat is M2",
                                ));
                            }
                            Waveform::pwl(&w.pwl)
                        }
                        WaveKind::Sffm => Waveform::sffm(&w.args),
                        WaveKind::Fra => Waveform::fra(&w.args),
                        WaveKind::Tones => Waveform::tones(&w.args),
                        WaveKind::File => Waveform::file(w),
                    }
                    .map_err(|e| wave_decline(i, e))?,
                ),
            };
            // `startup` ramps the top-level DC-only sources only (fs_spec::wave::startup_ramps)
            let ramped = startup && startup_ramps(&inst.name, wave.is_some());
            let wave = match wave {
                None if ramped => Some(startup_ramp(dc.unwrap_or(0.0), ramp)),
                w => w,
            };
            let (p, n) = (inst.terminals[0], inst.terminals[1]);
            let load = load.then(|| {
                [
                    cx.matrix(i, p, p, Class::Iter),
                    cx.matrix(i, p, n, Class::Iter),
                    cx.matrix(i, n, p, Class::Iter),
                    cx.matrix(i, n, n, Class::Iter),
                    cx.rhs(i, p, Class::Iter),
                    cx.rhs(i, n, Class::Iter),
                ]
            });
            let cells = if load.is_some() {
                [crate::api::DISCARD; 5]
            } else if is_v {
                let b = inst.branch.ok_or_else(|| {
                    Decline::new(format!("{prefix}:branch"), Some(i), "V without branch")
                })?;
                [
                    cx.matrix(i, p, b, Class::Const),
                    cx.matrix(i, n, b, Class::Const),
                    cx.matrix(i, b, p, Class::Const),
                    cx.matrix(i, b, n, Class::Const),
                    cx.rhs(i, b, Class::Step),
                ]
            } else {
                [
                    cx.rhs(i, p, Class::Step),
                    cx.rhs(i, n, Class::Step),
                    crate::api::DISCARD,
                    crate::api::DISCARD,
                    crate::api::DISCARD,
                ]
            };
            out.push(Inst {
                dc: dc.unwrap_or(0.0),
                dc_given: dc.is_some(),
                wave,
                cells,
                inst: i,
                val: 0.0,
                ramped,
                ac: src.as_ref().and_then(|s| s.ac),
                swept: None,
                br: inst.branch.unwrap_or(0),
                load,
                pn: [p, n],
                load_v0: 0.0,
            });
        }
        let cursors = vec![BreakCursor::default(); out.len()];
        Ok(Some(Box::new(SourceGroup {
            is_v,
            insts: out,
            phase: Phase::Tran,
            cursors,
            at_op: false,
            op_inspected: false,
            held: None,
        })))
    }
}

/// I `load` combinations no LTspice probe covers (tests/decks/decl1/i_load_*: DC value and PWL
/// in `.op`/`.dc`/`.tran`/`.ac`, negative values): declined, never approximated.
fn load_unprobed(c: &fs_ir::Circuit, inst: &fs_ir::Instance, i: InstId) -> Result<(), Decline> {
    let d = |what: &str, msg: &str| {
        Err(Decline::new(
            format!("lt:elem:I:load:{what}"),
            Some(i),
            format!("{}: current source `load` {msg} is not probed", inst.name),
        ))
    };
    let src = inst.source.as_ref();
    // (fixture decl11/iload_wave): SIN, EXP and PULSE follow the same
    // law with `I0` the waveform's value at `t` (worst 3.2e-3 of span with a 2 us time-shift
    // tolerance). The PULSE edge through the knee (I2 of that deck) was 2 % off until the S1
    // residual check of the load (`consistency`); now 2.6e-6. SFFM and the FRA stimulus
    // are not probed.
    if let Some(w) = src.and_then(|s| s.wave.as_ref()) {
        match w.kind {
            WaveKind::Pwl | WaveKind::Sin | WaveKind::Exp | WaveKind::Pulse => {}
            WaveKind::Sffm | WaveKind::Fra | WaveKind::Tones | WaveKind::File => {
                return d("wave", "with a waveform other than PWL, PULSE, SIN or EXP");
            }
        }
    }
    if src.is_some_and(|s| s.ac.is_some()) {
        return d("ac", "with an AC excitation");
    }
    if c.wants_noise() {
        return d("noise", "in a noise analysis");
    }
    for a in &c.analyses {
        match a {
            fs_ir::Analysis::Tf { .. } => return d("tf", "in .tf"),
            fs_ir::Analysis::Dc { sweeps }
                if sweeps
                    .iter()
                    .any(|s| s.source.eq_ignore_ascii_case(&inst.name)) =>
            {
                return d("dcsweep", "swept by .dc");
            }
            _ => {}
        }
    }
    Ok(())
}
