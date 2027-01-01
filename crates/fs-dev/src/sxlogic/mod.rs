//! Simple logic parts with analog inputs and outputs (SIMPLIS `!D` elements).
//! Terminals: outputs, reference, inputs. An input becomes a bit by its own hysteresis;
//! [`table::next`] gives the output, a level behind ROUT: this part stamps the current
//! `level / ROUT`, the resistances (ROUT, RIN) are resistors of the front end.
//!
//! - The memory is that of the last accepted point: a rejected attempt leaves nothing behind.
//!   Inside a step an input in its hysteresis band keeps the bit of the iteration before, as a
//!   switch does.
//! - A chain of parts without delay settles in Newton iterations, one part per iteration.
//! - The step is cut at the first threshold an input crosses, as for a hard switch
//!   ([`Group::xhard_cross`]). A bit that changed only after the analog circuit had settled was
//!   changed by another logic part at that instant: it has no crossing of its own, and it is not
//!   what a clocked part reads as data. Nor has an input at an output that jumps
//!   ([`Group::xdrv_outputs`]): it changed at the start of the step, however short that is.
//! - Edges of sources take up to 1 ps ([`INSTANT`]), and what changes in them is one instant: in
//!   steps that short all outputs wait until 1 ps after the first crossing. Then every input is
//!   read at once, whatever the thresholds are.
//! - `delay`: every change comes out that much later (transport delay).

pub mod table;

use std::collections::VecDeque;

use fs_ir::{Circuit, InstId, InstKind, UnknownId, Value};

use crate::api::{
    AcSupport, CellId, Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus,
    NonconClass, Phase, PlanCx, StateId, States, StepCx, Tier,
};
use crate::memory::{Memory, Pack, Unpack};
use crate::params;
use table::{Func, band, next};

pub struct SxLogic;

/// States: input word + 1, output (1 / -1), word of the step before any output changed, changes of the
/// output in this solve, the time until which all outputs wait (of the first part, 0: none), then
/// the input voltages, then those before any output changed. 0 in the first two: no point yet.
/// While the outputs wait, the word is that of the time before.
const WORD: usize = 0;
const Q: usize = 1;
const FIRST: usize = 2;
const TURNS: usize = 3;
const DUE: usize = 4;
const V: usize = 5;
/// Changes within this time are one instant (the length of a vertical edge of a source).
const INSTANT: f64 = 1e-12;
/// Changes of an output in one solve after which it goes on from the iteration before (a part
/// that its own output feeds) and takes turns with the others (two gates that feed each other).
const MANY: f64 = 3.0;
/// An input is at rest when an iteration moves it by less than this (relative, and in volts).
const SETTLED: f64 = 1e-3;

struct Lane {
    inst: InstId,
    func: Func,
    /// Inputs of `func`; `diff`: one, the difference of two nodes (comparator).
    n: u32,
    diff: bool,
    pins: Vec<UnknownId>,
    /// The inputs at outputs that jump.
    jumps: u32,
    refn: UnknownId,
    /// Bits inverted at the input: negative logic, falling clock edge, low enable.
    flip: u32,
    neg: bool,
    lo: f64,
    hi: f64,
    /// Current of a low and a high output.
    amps: [f64; 2],
    /// The outputs without DELAY and without a capacitor at the node: they jump.
    driven: Vec<UnknownId>,
    /// Right-hand sides of the outputs and of the reference.
    outs: Vec<CellId>,
    back: CellId,
    ic: bool,
    st: StateId,
    delay: f64,
    /// With a delay: the output before the first pending change, the times of the pending changes,
    /// that of the point being accepted, and whether they still need breakpoints.
    out: bool,
    queue: VecDeque<f64>,
    staged: Option<f64>,
    post: bool,
}

/// Does a capacitor keep the voltage of `u` from jumping?
pub(crate) fn slow(c: &Circuit, u: UnknownId) -> bool {
    let mut all = c.instances.iter();
    all.any(|i| i.kind == InstKind::Capacitor && i.terminals.contains(&u))
}

struct SxGroup {
    lanes: Vec<Lane>,
    /// The outputs still wait for the analog circuit in this solve (set by its first iteration).
    waits: bool,
    /// [`DUE`] of the point being accepted, a breakpoint.
    due: f64,
    /// The last accepted point.
    now: f64,
}

impl Lane {
    fn volts(&self, k: usize, x: &[f64]) -> f64 {
        let r = if self.diff { self.pins[1] } else { self.refn };
        x[self.pins[k] as usize] - x[r as usize]
    }

    /// The input word before any point: an input inside its band has the bit with which the output
    /// is the start value, if there is one.
    fn start(&self, volts: impl Fn(usize) -> f64) -> u32 {
        let with = |b: bool| self.word(&volts, if b { u32::MAX } else { 0 });
        let (w0, w1) = (with(false), with(true));
        let q = |w: u32| next(self.func, self.n, self.ic, w, w, w);
        if q(w0) != self.ic && q(w1) == self.ic {
            w1
        } else {
            w0
        }
    }

    /// The bits of the inputs; `before`: those of an input inside its band.
    fn word(&self, volts: impl Fn(usize) -> f64, before: u32) -> u32 {
        let before = before ^ self.flip;
        let bit = |k: u32| {
            u32::from(band(
                volts(k as usize),
                self.lo,
                self.hi,
                (before >> k) & 1 != 0,
            ))
        };
        (0..self.n).map(|k| bit(k) << k).sum::<u32>() ^ self.flip
    }

    /// The inputs that crossed a threshold in this step by themselves.
    fn crossed(&self, st: &States) -> u32 {
        let s = self.st as usize;
        let (was, now) = (st.hist[0][s + WORD], st.s0[s + WORD]);
        if was == 0.0 || now == 0.0 {
            return 0; // no point yet, or a solve that failed before this part was evaluated
        }
        let was = was as u32 - 1;
        (was ^ (now as u32 - 1)) & (was ^ st.s0[s + FIRST] as u32)
    }

    /// Where in the step input `k` crossed, its voltage linear over the step. (That before any output
    /// changed: a comparator that opens a switch turns the current it looks at.)
    fn at(&self, k: u32, st: &States) -> f64 {
        if (self.jumps >> k) & 1 != 0 {
            return 0.0;
        }
        let i = self.st as usize + V + k as usize;
        let (v0, v1) = (st.hist[0][i], st.s0[i + self.n as usize]);
        let f = ((if v1 > v0 { self.hi } else { self.lo }) - v0) / (v1 - v0);
        if f.is_finite() {
            f.clamp(0.0, 1.0)
        } else {
            0.0
        }
    }

    /// The word a clocked part reads its data from: that before any output changed, without the inputs
    /// that crossed after the clock.
    fn data(&self, was: u32, first: u32, h: f64, st: &States) -> u32 {
        let clock = self.n - 1;
        let moved = was ^ first;
        if !self.func.clocked() || (moved >> clock) & 1 == 0 {
            return first;
        }
        let t = self.at(clock, st) + INSTANT / h;
        let late = (0..clock).filter(|&k| (moved >> k) & 1 != 0 && self.at(k, st) > t);
        late.fold(first, |w, k| w ^ (1 << k))
    }

    /// The output at the end `t` of a step; `q`: the output without delay.
    fn output(&self, t: f64, q: bool) -> bool {
        if self.delay == 0.0 {
            return q;
        }
        // (every change turns it)
        self.out ^ (self.queue.iter().take_while(|e| **e < t).count() % 2 == 1)
    }
}

impl SxGroup {
    /// The end of the wait that the last accepted point has left, 0 when there is none.
    fn due(&self, st: &States) -> f64 {
        st.hist[0][self.lanes[0].st as usize + DUE]
    }

    /// Do all outputs wait in this step?
    fn holds(&self, cx: &StepCx, st: &States) -> bool {
        match self.due(st) {
            0.0 => cx.h <= 1.000_001 * INSTANT,
            // (a point this close to a breakpoint counts as there)
            due => cx.t < due - fs_spec::fmin(cx.minbreak, 0.5 * INSTANT),
        }
    }

    /// After a step in which the outputs waited: without a crossing the inputs are taken over (0),
    /// else the wait goes on until 1 ps after the first one. An output that does not fit its
    /// inputs (a start value) counts as a crossing at the start of the step.
    fn wait(&self, cx: &StepCx, st: &mut States) -> f64 {
        let mut first: Option<f64> = None;
        for l in &self.lanes {
            let s = l.st as usize;
            let was = st.s0[s + WORD] as u32 - 1;
            let moved = was ^ l.word(|k| st.s0[s + V + k], was);
            for k in (0..l.n).filter(|k| (moved >> k) & 1 != 0) {
                let f = l.at(k, st);
                first = Some(first.map_or(f, |g| fs_spec::fmin(f, g)));
            }
            let q = st.s0[s + Q] > 0.0;
            if next(l.func, l.n, q, was, was, was) != q {
                first = Some(0.0);
            }
        }
        first.map_or(0.0, |f| cx.t - cx.h + f * cx.h + INSTANT)
    }

    /// The first crossing of the step, over all parts; `jumps`: also of the inputs that jump.
    fn first(&self, st: &States, jumps: bool) -> Option<f64> {
        let of = |l: &Lane| {
            let c = l.crossed(st) & if jumps { !0 } else { !l.jumps };
            (0..l.n)
                .filter(|k| (c >> k) & 1 != 0)
                .map(|k| l.at(k, st))
                .reduce(fs_spec::fmin)
        };
        self.lanes.iter().filter_map(of).reduce(fs_spec::fmin)
    }
}

impl Group for SxGroup {
    fn memory(&self) -> Memory {
        if self.lanes.iter().any(|l| l.delay > 0.0) {
            Memory::Own
        } else {
            Memory::States
        }
    }
    /// The output, the number of pending changes, their times from here on.
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for l in &self.lanes {
            let mut w = Pack::default();
            if l.delay > 0.0 {
                w.f(f64::from(u8::from(l.out))).f(l.queue.len() as f64);
                l.queue.iter().for_each(|e| {
                    w.f(e - self.now);
                });
            }
            sink(l.inst, w);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let l = (self.lanes.iter_mut().find(|l| l.inst == inst)).ok_or("no such part")?;
        self.now = t;
        if l.delay > 0.0 {
            l.out = w.f()? > 0.0;
            let n = w.f()? as usize;
            l.queue = (0..n)
                .map(|_| Ok(t + w.f()?))
                .collect::<Result<_, String>>()?;
            l.post = n > 0;
        }
        w.end()
    }
    fn noncon_class(&self) -> NonconClass {
        NonconClass::Flip
    }
    fn lin_check(&self) -> bool {
        true
    }
    /// Small signals do not pass a logic part.
    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }
    fn noise_support(&self) -> bool {
        true
    }

    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        let op = cx.mode.phase != Phase::Tran;
        let begins = cx.iter <= 1;
        let mut rest = !begins;
        for l in &self.lanes {
            for k in 0..l.n as usize {
                let v = l.volts(k, x);
                if !v.is_finite() {
                    return Err(EvalError {
                        inst: l.inst,
                        what: "logic input not finite",
                    });
                }
                let last = &mut st.s0[l.st as usize + V + k];
                rest &= (v - *last).abs() <= SETTLED * (1.0 + v.abs());
                *last = v;
            }
        }
        // All outputs stay as they were until no input moves any more from one iteration to the
        // next. So the data of a clocked part is that of the instant after its sources and before
        // every logic part, however many iterations the analog circuit takes.
        let holds = !op && self.holds(cx.step, st);
        let fresh = !op && (begins || self.waits);
        for l in self.lanes.iter().filter(|_| fresh || op) {
            let (v, n) = (l.st as usize + V, l.n as usize);
            st.s0.copy_within(v..v + n, v + n);
        }
        self.waits = fresh && !rest;
        let h = if self.due(st) > 0.0 {
            0.0 // one instant
        } else {
            cx.step.h
        };
        for l in &self.lanes {
            let s = l.st as usize;
            let v = &st.s0[s + V..s + V + l.n as usize];
            // the last accepted point; the start values before the first one
            let had = st.hist[0][s + Q];
            let (was, q0) = if op || had == 0.0 {
                (l.start(|k| v[k]), l.ic)
            } else {
                (st.hist[0][s + WORD] as u32 - 1, had > 0.0)
            };
            let (word, q1, turns) = if begins {
                (was, q0, 0.0)
            } else {
                (
                    st.s0[s + WORD] as u32 - 1,
                    st.s0[s + Q] > 0.0,
                    st.s0[s + TURNS],
                )
            };
            let many = turns >= MANY;
            let mut now = l.word(|k| v[k], if fresh || (op && !many) { was } else { word });
            let first = if op || fresh {
                now
            } else {
                st.s0[s + FIRST] as u32
            };
            // An input that crossed inside the step by itself stays so to its end, wherever the
            // outputs then move it: the way back is a change of the next one.
            let back = (now ^ first) & (was ^ first);
            for k in (0..l.n).filter(|k| (back >> k) & 1 != 0) {
                if l.at(k, st) > 0.0 {
                    now ^= 1 << k;
                }
            }
            let from = if many && !l.func.clocked() { q1 } else { q0 };
            let mut q = next(l.func, l.n, from, was, l.data(was, first, h, st), now);
            if holds || (op && l.func.clocked()) {
                q = q0;
            }
            if q != q1 {
                status.noncon += 1;
                // of two parts that turn each other for ever one waits
                let i = cx.iter;
                if self.waits || (many && ((l.inst >> (i % 8)) ^ (i / 8)) & 1 != 0) {
                    q = q1;
                }
            }
            st.s0[s + WORD] = f64::from(if holds { was } else { now }) + 1.0;
            st.s0[s + Q] = if q { 1.0 } else { -1.0 };
            st.s0[s + FIRST] = f64::from(first);
            st.s0[s + TURNS] = turns + f64::from(u8::from(q != q1));
            let level = if op { q } else { l.output(cx.step.t, q) } ^ l.neg;
            let mut sum = 0.0;
            for (&c, level) in l.outs.iter().zip([level, !level]) {
                let i = l.amps[usize::from(level)];
                out[c as usize] = i;
                sum += i;
            }
            out[l.back as usize] = -sum;
        }
        Ok(status)
    }

    fn accept(&mut self, cx: &StepCx, _x: &[f64], st: &mut States) {
        // the instant of this step's changes
        let due = self.due(st);
        let mut at = cx.t - cx.h + self.first(st, true).unwrap_or(1.0) * cx.h;
        self.due = 0.0;
        if cx.h > 0.0 && self.holds(cx, st) {
            self.due = if due > 0.0 { due } else { self.wait(cx, st) };
        } else if due > 0.0 {
            at = due - INSTANT;
        }
        st.s0[self.lanes[0].st as usize + DUE] = self.due;
        for l in self.lanes.iter_mut().filter(|l| l.delay > 0.0) {
            // (0: no point before this one, or no operating point: the start value)
            let of = |v: f64| if v == 0.0 { l.ic } else { v > 0.0 };
            let i = l.st as usize + Q;
            let (was, q) = (of(st.hist[0][i]), of(st.s0[i]));
            if cx.h == 0.0 {
                (l.out, l.staged) = (q, None);
                l.queue.clear();
            } else {
                l.staged = (q != was).then_some(at + l.delay);
            }
        }
    }

    fn commit(&mut self, cx: &StepCx) {
        self.now = cx.t;
        for l in self.lanes.iter_mut().filter(|l| l.delay > 0.0) {
            while l.queue.front().is_some_and(|e| *e < cx.t) {
                l.queue.pop_front();
                l.out ^= true;
            }
            l.post = l.staged.is_some();
            l.queue.extend(l.staged.take());
        }
    }

    fn breakpoints(&mut self, _cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        if self.due > 0.0 {
            sink(self.due);
            // (what jumps then takes one short step, so that it stands at the same place in every run)
            sink(self.due + INSTANT);
        }
        for l in self.lanes.iter_mut().filter(|l| l.post) {
            l.post = false;
            l.queue.iter().for_each(|e| sink(*e));
        }
    }

    /// A switch on an output jumps with it: the place of both is that of the input here.
    fn xdrv_outputs(&self, sink: &mut dyn FnMut(UnknownId)) {
        for l in &self.lanes {
            l.driven.iter().for_each(|&u| sink(u));
        }
    }
    fn xhard_mark(&mut self, outs: &[UnknownId]) -> bool {
        let jumps = |u: &UnknownId| outs.binary_search(u).is_ok();
        for l in &mut self.lanes {
            l.jumps = if l.diff {
                u32::from(l.pins.iter().any(jumps))
            } else {
                (0..l.n)
                    .map(|k| u32::from(jumps(&l.pins[k as usize])) << k)
                    .sum()
            };
        }
        true
    }
    fn xhard_switched(&self, st: &States) -> bool {
        self.lanes.iter().any(|l| l.crossed(st) != 0)
    }
    fn xhard_unlatch(&self, st: &mut States) -> bool {
        self.xhard_switched(st)
    }
    fn xhard_cross(
        &self,
        st: &States,
        _xn: &[f64],
        _x: &[f64],
        _prev: Option<(&[f64], f64)>,
    ) -> Option<f64> {
        self.first(st, false)
    }
}

impl DeviceKind for SxLogic {
    fn key(&self) -> &'static str {
        "sx:prim:logic"
    }
    /// The parts change their outputs together.
    fn whole(&self) -> bool {
        true
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::SxLogic
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut lanes = Vec::new();
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let num = |k: &str| params::num(&inst.params, k).unwrap_or(0.0);
            let name = match params::get(&inst.params, "type") {
                Some(Value::Str(s)) => s.as_str(),
                _ => "",
            };
            let func = Func::by_name(name).ok_or_else(|| {
                Decline::new("sx:prim:logic:type", Some(i), "unknown logic function")
            })?;
            let nout = num("outputs") as usize;
            let (outs, rest) = inst.terminals.split_at(nout);
            let (refn, pins) = (rest[0], rest[1..].to_vec());
            let diff = num("diff") != 0.0;
            let n = if diff { 1 } else { pins.len() as u32 };
            let (th, half) = (num("th"), 0.5 * num("hystwd"));
            let all = if num("neg") != 0.0 { (1 << n) - 1 } else { 0 };
            let last = if num("low") != 0.0 { 1 << (n - 1) } else { 0 };
            let mut driven = outs.to_vec();
            driven
                .retain(|o| num("delay") == 0.0 && *o != fs_ir::GROUND && !slow(cx.circuit(), *o));
            let outs = outs.iter().map(|&o| cx.rhs(i, o, Class::Iter)).collect();
            lanes.push(Lane {
                inst: i,
                func,
                n,
                diff,
                pins,
                jumps: 0,
                refn,
                flip: all ^ last,
                neg: num("neg") != 0.0,
                lo: th - half,
                hi: th + half,
                amps: [num("vol") / num("rout"), num("voh") / num("rout")],
                driven,
                outs,
                back: cx.rhs(i, refn, Class::Iter),
                ic: num("ic") != 0.0,
                st: cx.states(i, V as u32 + 2 * n),
                delay: num("delay"),
                out: num("ic") != 0.0,
                queue: VecDeque::new(),
                staged: None,
                post: false,
            });
        }
        Ok(Some(Box::new(SxGroup {
            lanes,
            waits: false,
            due: 0.0,
            now: 0.0,
        })))
    }
}
