//! Digital parts of SIMetrix files ([`InstKind::SxDigital`]): one
//! group holds all of them and simulates them by events.
//!
//! A net that touches digital pins only is digital: 0, 1 or X (unknown). It stays an unknown of the
//! matrix that shows 0, 1 or 0.5. At any other node an input pin is a resistor and a threshold with
//! hysteresis, an output pin is a voltage behind a resistor. During a step the outputs stand still:
//! the next change of an output at such a node is a breakpoint, found by running ahead on a copy.
//! What jumps behind it takes one step of [`CLOSE`] and counts as changed at the start of that step.
//! Only [`Group::commit`] moves the state of the run, so a rejected step leaves nothing behind.

use fs_ir::{Circuit, ExprNode, GROUND, InstId, InstKind, Instance, Leaf, UnknownId, Value};

use crate::api::{
    AcSupport, CellId, Class, DecisionId, Decisions, Decline, DeviceKind, Diagnostic, EvalError,
    Group, IterCx, IterStatus, Phase, PhaseCx, PlanCx, States, StepCx, Tier,
};
use crate::memory::{Memory, Pack, Unpack};
use crate::params;
use crate::sxlogic::slow;

mod block;
mod pad;
use block::Block;
use pad::Pad;

pub const KEY: &str = "sx:digital";
/// The third state of a signal.
const X: u8 = 2;
/// A crossing is placed when the step ends soon after it: at most this part of the step or of the
/// reading part's delay, or [`CLOSE`] seconds.
const CLOSE_REL: f64 = 0.01;
const CLOSE: f64 = 1e-12;
const ENDLESS: &str = "the registers of this logic block feed each other and never come to rest";
/// Events of the digital nets that one look ahead passes at most.
const AHEAD: usize = 1000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Func {
    And,
    Or,
    Xor,
    Buffer,
    Constant,
    /// S, R and maybe an enable; the number is what both together give: 0 keeps, 1 sets, 2 resets.
    Latch(u8),
    /// D, enable, S, R.
    Dlatch,
    /// D or T, clock, S, R.
    Dff,
    Tff,
    /// S or J, R or K, clock, S, R.
    Srff,
    Jkff,
    /// Clock, enable, reset.
    Up,
    /// Clock, enable, set.
    Down,
    /// Clock, enable, set, reset, up.
    UpDown,
    /// Two numbers, lowest bit first; how many bits the first one has. Outputs `<`, `<=`, `=`, `>=`,
    /// `>`.
    Compare(u8),
    /// No inputs; its number counts the edges.
    Pulse,
    /// A bridge from a digital net to an analog node: no outputs ([`Pad`]).
    Bridge,
    /// What its text says ([`Block`]).
    Block,
}

impl Func {
    /// Output pin `n` is bit `n` of the number.
    fn bits(self) -> bool {
        use Func::*;
        matches!(self, Constant | Up | Down | UpDown | Compare(_))
    }
}

struct Part {
    inst: InstId,
    f: Func,
    /// Signal of each input pin, in the order of the card.
    ins: Vec<u32>,
    /// Input pins with negative logic; the outputs too.
    inv: u32,
    neg: bool,
    /// Output pin `k` is signal `out + k`.
    out: u32,
    outs: u32,
    /// Delay from the inputs (a clocked part: from the clock), from set, from reset; each output
    /// has one more for its direction (`Net::edge`).
    delay: [f64; 3],
    /// How long the data and the enable stand before the edge, both and the clock after it.
    /// A pulse: period (0: only one), width, start.
    stand: [f64; 4],
    /// An unknown set or reset does not act (else: makes the state unknown).
    lax: bool,
    /// What set and reset give, the largest number, the start value.
    set_to: u32,
    reset_to: u32,
    top: u32,
    ic: u32,
    /// Its registers are outputs behind those of the pins.
    block: Option<Block>,
}

/// An input pin at an analog node: its signal and its levels.
struct In {
    sig: u32,
    at: [UnknownId; 2],
    lo: f64,
    hi: f64,
    /// Between the levels it is X; or keeps its state, which at the start is this.
    band: bool,
    first: u8,
    /// The step may end this long after a crossing.
    close: f64,
}

/// An output pin that stamps: its signal, the currents for 0, 1 and X, their cells.
struct Out {
    sig: u32,
    i: [f64; 3],
    rhs: [CellId; 2],
    /// At an analog node; its decision.
    dec: Option<DecisionId>,
}

/// What a clocked part has seen: data (D, T, the direction, or 3 J + K), enable, clock; when data and enable
/// changed and when an edge counted last; the number before that edge.
#[derive(Clone, Default)]
struct Seen {
    v: [u8; 3],
    at: [f64; 3],
    q: u32,
}

/// Everything that changes with time.
#[derive(Clone)]
struct State {
    /// Per signal: output pins of the parts, then input pins at analog nodes.
    v: Vec<u8>,
    /// Per output pin: when it changes (inf: no change waits), and to what.
    due: Vec<f64>,
    to: Vec<u8>,
    /// Per part: its number (flip-flop, latch, counter) and what it has seen.
    q: Vec<u32>,
    seen: Vec<Seen>,
    /// Per part: changes of its registers since the last one of an input, and what they remember.
    more: Vec<Vec<f64>>,
    /// Voltages of the inputs at analog nodes at the point.
    u: Vec<f64>,
    /// Per bridge to an analog node: since when it is on its way, and from where (0 to 1).
    way: Vec<[f64; 2]>,
    /// An output at an analog node changes at the point: voltages jump behind it.
    jump: bool,
}

/// The circuit of the parts, which does not change.
#[derive(Default)]
struct Net {
    parts: Vec<Part>,
    ins: Vec<In>,
    outs: Vec<Out>,
    pads: Vec<Pad>,
    /// Per output pin: its own delay to 1, to 0.
    edge: Vec<[f64; 2]>,
    /// Per signal: the parts that read it, and whether it changes something at an analog node.
    readers: Vec<Vec<u32>>,
    shown: Vec<bool>,
    /// The analog nodes of outputs that jump.
    jumps: Vec<UnknownId>,
}

fn not(v: u8) -> u8 {
    if v == X { X } else { 1 - v }
}

/// What an edge makes of the state `q`: set by `j`, reset by `k`, both together turn it around.
fn toggled(q: u32, j: u8, k: u8) -> u8 {
    match q {
        0 => j,
        1 => not(k),
        _ if j == not(k) => j,
        _ => X,
    }
}

impl Net {
    fn input(&self, s: &State, p: &Part, k: usize) -> u8 {
        let v = s.v[p.ins[k] as usize];
        if p.inv >> k & 1 == 1 { not(v) } else { v }
    }

    /// Lets part `k` see its inputs at time `t` (-inf: before the start, where no edge counts). Its
    /// first output (a counter: its number is in `q`) and which of its delays counts.
    fn look(&self, s: &mut State, k: usize, t: f64) -> (u8, usize) {
        let p = &self.parts[k];
        let i = |n: usize| self.input(s, p, n);
        let n = |v: u8| (0..p.ins.len()).filter(|&k| i(k) == v).count();
        let (clk, data, on, set, reset) = match p.f {
            Func::And if n(0) > 0 => return (0, 0),
            Func::Or if n(1) > 0 => return (1, 0),
            Func::And | Func::Or | Func::Xor | Func::Buffer if n(X) > 0 => return (X, 0),
            Func::And => return (1, 0),
            Func::Or | Func::Xor | Func::Buffer | Func::Constant => {
                return ((n(1) % 2) as u8, 0);
            }
            Func::Latch(both) => {
                s.q[k] = match (i(0), i(1)) {
                    _ if p.ins.len() == 3 && i(2) != 1 => s.q[k],
                    (1, 1) if both > 0 => u32::from(both == 1),
                    (1, 0) => 1,
                    (0, 1) => 0,
                    _ => s.q[k],
                };
                return (s.q[k] as u8, 0);
            }
            Func::Compare(bits) => {
                let bit = |n: usize| usize::from(i(n) == 1);
                let word =
                    |pins: std::ops::Range<usize>| pins.rev().fold(0, |w, n| w << 1 | bit(n));
                let (a, b) = (word(0..bits as usize), word(bits as usize..p.ins.len()));
                let outs = [a < b, a <= b, a == b, a >= b, a > b];
                s.q[k] = outs.iter().rev().fold(0, |q, &y| q << 1 | u32::from(y));
                return (0, 0);
            }
            Func::Pulse => return ((s.q[k] & 1) as u8, 0),
            Func::Bridge | Func::Block => return (0, 0),
            Func::Dlatch => (0, i(0), i(1), i(2), i(3)),
            Func::Dff | Func::Tff => (i(1), i(0), 1, i(2), i(3)),
            Func::Srff | Func::Jkff => (i(2), 3 * i(0) + i(1), 1, i(3), i(4)),
            Func::Up => (i(0), 1, i(1), 0, i(2)),
            Func::Down => (i(0), 0, i(1), i(2), 0),
            Func::UpDown => (i(0), i(4), i(1), i(2), i(3)),
        };
        let [set, reset] = [set, reset].map(|v| if p.lax && v == X { 0 } else { v });
        let [setup, enable, hold, min_clk] = p.stand;
        let (old, mut q) = (&s.seen[k], s.q[k]);
        // (a clock that passes X keeps its last level: one edge)
        let clk = if clk == X { old.v[2] } else { clk };
        let (v, mut at, mut before) = ([data, on, clk], old.at, old.q);
        for n in 0..2 {
            if v[n] != old.v[n] {
                at[n] = t;
            }
        }
        // data that move, or a clock that ends, too soon after the edge: the edge did not count
        let since = t - at[2];
        if since < hold && v[..2] != old.v[..2] || since < min_clk && clk == 0 {
            (q, at[2]) = (before, f64::NEG_INFINITY);
        }
        let by_level = set == 1 || reset == 1;
        let ready = on == 1 && t - at[0] >= setup && t - at[1] >= enable;
        if by_level {
            at[2] = f64::NEG_INFINITY;
            // both together keep the number
            if set != reset {
                q = if set == 1 { p.set_to } else { p.reset_to };
            }
        } else if p.f == Func::Dlatch {
            q = if on == 1 { u32::from(data) } else { q };
        } else if ready && old.v[2] == 0 && clk == 1 {
            (at[2], before) = (t, q);
            q = match p.f {
                Func::Dff => u32::from(data),
                Func::Tff => u32::from(toggled(q, data, data)),
                Func::Jkff => u32::from(toggled(q, data / 3, data % 3)),
                // (both together keep the state)
                Func::Srff => match (data / 3, data % 3) {
                    (1, k) => u32::from(toggled(q, not(k), 0)),
                    (j, 1) => u32::from(toggled(q, 0, not(j))),
                    (j, k) => u32::from(toggled(q, j, k)),
                },
                _ if data == 1 => q.wrapping_add(1) & p.top,
                _ => q.wrapping_sub(1) & p.top,
            };
        }
        if set == X && q != p.set_to || reset == X && q != p.reset_to {
            q = 2;
        }
        (s.seen[k], s.q[k]) = (Seen { v, at, q: before }, q);
        let cause = [0, 2 - usize::from(set == 1)][usize::from(by_level)];
        (q as u8, cause)
    }

    /// Output pin `n` of part `p` when its first one is `y`.
    fn pin(p: &Part, s: &State, k: usize, y: u8, n: u32) -> u8 {
        match p.f {
            _ if p.f.bits() => (s.q[k] >> n & 1) as u8,
            _ if (n == 1) != p.neg => not(y),
            _ => y,
        }
    }

    /// Part `k` sees its inputs at time `t`: its outputs change one delay later. A change that waits
    /// is replaced by a later one with another value, so a shorter pulse does not come through.
    fn react(&self, s: &mut State, k: usize, t: f64) {
        let p = &self.parts[k];
        if p.f == Func::Pulse {
            return p.pulse(s, k);
        }
        if let Some(b) = &p.block {
            return self.work(b, s, k, t);
        }
        let (y, cause) = self.look(s, k, t);
        for n in 0..p.outs {
            let (v, o) = (Net::pin(p, s, k, y, n), (p.out + n) as usize);
            if v == s.v[o] {
                s.due[o] = f64::INFINITY;
            } else if s.due[o] == f64::INFINITY || s.to[o] != v {
                let d = p.delay[cause] + self.edge[o][usize::from(v == 0)];
                (s.due[o], s.to[o]) = (t + d, v);
            }
        }
    }

    /// Lets the readers of the changed signals react.
    fn spread(&self, s: &mut State, changed: &[u32], t: f64) {
        let mut parts: Vec<u32> = (changed.iter())
            .flat_map(|&c| self.readers[c as usize].iter().copied())
            .collect();
        parts.sort_unstable();
        parts.dedup();
        for k in parts {
            let (k, p) = (k as usize, &self.parts[k as usize]);
            if let Some(b) = &p.block {
                let own = p.out + p.outs - b.bits as u32..p.out + p.outs;
                let other = changed.iter().filter(|c| !own.contains(c));
                let other = other.flat_map(|&c| &self.readers[c as usize]);
                let from = other.into_iter().any(|&r| r as usize == k);
                s.more[k][0] = if from { 0.0 } else { s.more[k][0] + 1.0 };
            }
            self.react(s, k, t);
        }
    }

    /// The next events, up to `end` and `most` of them. When the first of them came that changed an
    /// output at an analog node (`stop`: ends there).
    fn run(&self, s: &mut State, end: f64, most: usize, stop: bool) -> Option<f64> {
        let (mut first, mut last) = (None, 0.0);
        for _ in 0..most {
            let t = s.due.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
            if t > end || t == f64::INFINITY {
                return first;
            }
            last = t;
            let mut changed = Vec::new();
            for o in 0..s.due.len() {
                if s.due[o] <= t * (1.0 + 1e-15) {
                    for k in (0..self.pads.len()).filter(|&k| self.pads[k].sig == o as u32) {
                        s.way[k] = [t, self.way(s, k, t).0];
                    }
                    s.due[o] = f64::INFINITY;
                    s.v[o] = s.to[o];
                    changed.push(o as u32);
                }
            }
            if first.is_none() && changed.iter().any(|&o| self.shown[o as usize]) {
                first = Some(t);
                if stop {
                    return first;
                }
            }
            self.spread(s, &changed, t);
        }
        first.or(Some(last))
    }

    /// The state without delays at the voltages `u`: flip-flops, latches and counters at their start values, every gate
    /// from its inputs; a loop of gates that leaves some open is cut at its first one, which gets
    /// its start value.
    fn rest(&self, s: &mut State) {
        for (i, &u) in self.ins.iter().zip(&s.u) {
            s.v[i.sig as usize] = i.state(u, s.v[i.sig as usize]);
        }
        s.v[..s.due.len()].fill(X);
        s.due.fill(f64::INFINITY);
        for (q, p) in s.q.iter_mut().zip(&self.parts) {
            *q = p.ic;
        }
        for seen in &mut s.seen {
            seen.at = [f64::NEG_INFINITY; 3];
        }
        let mut cut = vec![false; self.parts.len()];
        // (an X that comes from an input is no open loop: such inputs are 0 while the loops are cut)
        let n = s.due.len();
        let ins = s.v[n..].to_vec();
        s.v[n..]
            .iter_mut()
            .filter(|v| **v == X)
            .for_each(|v| *v = 0);
        let mut last = false;
        loop {
            // (latches in a loop may never rest)
            for _ in 0..100 + self.parts.len() {
                let mut changed = false;
                for (k, p) in self.parts.iter().enumerate() {
                    if let Some(b) = &p.block {
                        let mine = p.out as usize..(p.out + p.outs) as usize;
                        let before = s.v[mine.clone()].to_vec();
                        self.settle(b, s, k);
                        let pins = &mut s.v[mine.clone()][..p.outs as usize - b.bits];
                        let open = pins.iter_mut().filter(|v| cut[k] && **v == X);
                        open.for_each(|v| *v = 0);
                        changed |= s.v[mine] != before[..];
                        continue;
                    }
                    let y = if cut[k] {
                        p.ic as u8
                    } else {
                        self.look(s, k, f64::NEG_INFINITY).0
                    };
                    for n in 0..p.outs {
                        let v = Net::pin(p, s, k, y, n);
                        let o = &mut s.v[(p.out + n) as usize];
                        changed |= *o != v;
                        *o = v;
                    }
                }
                if !changed {
                    break;
                }
            }
            let open = |p: &Part| {
                let n = p.block.as_ref().map_or(1, |b| p.outs as usize - b.bits);
                p.outs > 0 && s.v[p.out as usize..][..n].contains(&X)
            };
            match self.parts.iter().position(open) {
                _ if last => break,
                Some(k) => cut[k] = true,
                None if ins.contains(&X) => {
                    last = true;
                    s.v[n..].copy_from_slice(&ins);
                }
                None => break,
            }
        }
        for k in 0..self.pads.len() {
            s.way[k][0] = f64::NEG_INFINITY;
        }
    }

    /// Where bridge `k` is on its way at time `t`, and when it arrives.
    fn way(&self, s: &State, k: usize, t: f64) -> (f64, f64) {
        let v = s.v.get(self.pads[k].sig as usize);
        self.pads[k].way(s.way[k], *v.unwrap_or(&0), t)
    }

    /// Passes all that part `k` remembers through `f`: number, what it has seen, outputs, inputs at
    /// analog nodes.
    fn each(&self, s: &mut State, k: usize, f: &mut dyn FnMut(f64) -> f64) {
        let (p, n) = (&self.parts[k], s.due.len());
        for (pad, way) in self.pads.iter().zip(&mut s.way) {
            if pad.part == k as u32 {
                *way = way.map(&mut *f);
            }
        }
        s.more[k].iter_mut().for_each(|w| *w = f(*w));
        let seen = &mut s.seen[k];
        s.q[k] = f(f64::from(s.q[k])) as u32;
        seen.q = f(f64::from(seen.q)) as u32;
        s.jump = f(f64::from(u8::from(s.jump))) > 0.0;
        for (v, at) in seen.v.iter_mut().zip(&mut seen.at) {
            (*v, *at) = (f(f64::from(*v)) as u8, f(*at));
        }
        // (a damaged state must not point past the three levels)
        let mut level = |v: &mut u8| *v = (f(f64::from(*v)) as u8).min(X);
        for o in p.out as usize..(p.out + p.outs) as usize {
            level(&mut s.v[o]);
            level(&mut s.to[o]);
        }
        let ins = || p.ins.iter().map(|&i| i as usize).filter(|&i| i >= n);
        ins().for_each(|i| level(&mut s.v[i]));
        ins().for_each(|i| s.u[i - n] = f(s.u[i - n]));
        for due in &mut s.due[p.out as usize..(p.out + p.outs) as usize] {
            *due = f(*due);
        }
    }

    /// Voltages of the inputs at `x`.
    fn read(&self, s: &mut State, x: &[f64]) {
        for (i, u) in self.ins.iter().zip(&mut s.u) {
            *u = x[i.at[0] as usize] - x[i.at[1] as usize];
        }
    }
}

impl Part {
    /// A pulse waits for its next edge; it is called at the start and after each of its edges.
    fn pulse(&self, s: &mut State, k: usize) {
        let ([period, width, start, _], outs) = (self.stand, self.out..self.out + self.outs);
        if u32::from(s.v[self.out as usize]) != s.q[k] & 1 {
            s.q[k] += 1;
        }
        let (n, down) = (s.q[k] / 2, s.q[k] % 2 == 1);
        let next = start + f64::from(n) * period + if down { width } else { 0.0 };
        let over = period == 0.0 && n > 0;
        for o in outs.map(|o| o as usize) {
            s.due[o] = if over { f64::INFINITY } else { next };
            s.to[o] = not(s.v[o]);
        }
    }
}

impl In {
    fn state(&self, u: f64, before: u8) -> u8 {
        if u >= self.hi {
            1
        } else if u <= self.lo {
            0
        } else if self.band {
            X
        } else if before == X {
            self.first
        } else {
            before
        }
    }
}

struct DigGroup {
    net: Net,
    /// At the last accepted point; at the candidate.
    now: State,
    next: State,
    /// An operating point, also one that is reached through transient steps (`held`).
    op: bool,
    held: bool,
    /// The next point belongs to the start ([`START`]).
    fresh: bool,
    /// The step that the candidate allows.
    cut: f64,
    /// Start, signal and voltage of the last crossing that asked for a shorter step.
    tried: (f64, u32, f64),
    /// The next look ahead: at once, or when this time has come.
    look: bool,
    until: f64,
    longest: f64,
    cells: Cells,
}

/// So long (s) a run without an operating point is at its start: a part behind others, or behind
/// logic parts, sees its inputs some points later.
const START: f64 = 1e-10;

impl DigGroup {
    /// The state at the end `t` of a step of `h`: `next`, which is a copy of `now`, goes on.
    fn advance(&mut self, t: f64, h: f64, near: f64, x: &[f64]) {
        let (net, s) = (&self.net, &mut self.next);
        net.read(s, x);
        let start = t - h;
        // the crossings in order, on the straight line between the two points
        let mut cross: Vec<(f64, u32, u8)> = Vec::new();
        for (i, (&u0, &u1)) in net.ins.iter().zip(self.now.u.iter().zip(&s.u)) {
            let before = s.v[i.sig as usize];
            let v = i.state(u1, before);
            // (through the band in one step: two crossings)
            let through = i.band && before != X && v != X;
            let skip = if v == before {
                2
            } else {
                usize::from(!through)
            };
            for v in [X, v].into_iter().skip(skip) {
                let top = v == 1 || (v == X && before == 1);
                let level = if top { i.hi } else { i.lo };
                if self.now.jump && h <= 1.5 * CLOSE {
                    cross.push((start, i.sig, v));
                    continue;
                }
                let part = fs_spec::fmin(fs_spec::fmax((level - u0) / (u1 - u0), 0.0), 1.0);
                let tc = start + part * h;
                // the same voltage after a shorter step: it jumped at the start
                let (at, sig, u) = self.tried;
                if (at, sig) == (start, i.sig) && (u1 - u).abs() < 1e-3 * (u1 - u0).abs() {
                    cross.push((start, i.sig, v));
                    continue;
                }
                let close = if self.now.jump { CLOSE } else { i.close };
                if t - tc > fs_spec::fmax(CLOSE_REL * h, close) {
                    let cut = (tc - start) + 0.5 * CLOSE_REL * h;
                    if cut < self.cut {
                        (self.cut, self.tried) = (cut, (start, i.sig, u1));
                    }
                }
                cross.push((tc, i.sig, v));
            }
        }
        cross.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut late = None;
        let mut rest = &cross[..];
        while let Some(&(tc, ..)) = rest.first() {
            let n = rest.partition_point(|c| c.0 <= tc + 1e-15);
            late = late.or(net.run(s, tc, usize::MAX, false));
            let sigs: Vec<u32> = rest[..n].iter().map(|c| c.1).collect();
            for c in &rest[..n] {
                s.v[c.1 as usize] = c.2;
            }
            net.spread(s, &sigs, tc);
            rest = &rest[n..];
        }
        late = late.or(net.run(s, t + near, usize::MAX, false));
        self.look |= !cross.is_empty() || t + near >= self.until;
        s.jump = late.is_some();
        if let Some(e) = late.filter(|e| t - e > CLOSE) {
            self.cut = fs_spec::fmin(self.cut, e - start);
        }
        // (the core takes a step again only for 0.9 of it or less)
        if self.cut < f64::INFINITY {
            self.cut = fs_spec::fmin(self.cut, 0.9 * h);
        }
    }

    /// The first logic block that never rests.
    fn endless(&self) -> Option<InstId> {
        let k = (self.now.more.iter()).position(|m| m.first().is_some_and(|&n| n > block::MOST));
        k.map(|k| self.net.parts[k].inst)
    }

    fn stamp(&self, s: &State, out: &mut [f64], dec: &mut Decisions) {
        for o in &self.net.outs {
            let v = s.v[o.sig as usize];
            let i = o.i[v as usize];
            out[o.rhs[0] as usize] = i;
            out[o.rhs[1] as usize] = -i;
            if let Some(d) = o.dec {
                dec.bits[d as usize] = v == 1;
            }
        }
    }
}

impl Group for DigGroup {
    fn memory(&self) -> Memory {
        Memory::Own
    }
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        let mut s = self.now.clone();
        for (k, p) in self.net.parts.iter().enumerate() {
            let mut w = Pack::default();
            self.net.each(&mut s, k, &mut |x| {
                w.f(x);
                x
            });
            sink(p.inst, w);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        _t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let k = (self.net.parts.iter().position(|p| p.inst == inst)).ok_or("no such part")?;
        let mut all = Ok(());
        self.net.each(&mut self.now, k, &mut |x| {
            w.f().unwrap_or_else(|e| {
                all = Err(e);
                x
            })
        });
        all.and(w.end())
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.op = self.held || cx.phase != Phase::Tran;
        if self.op {
            self.now.v.fill(X);
        }
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.held = phase.is_some();
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        _st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        if let Some(inst) = self.endless() {
            return Err(EvalError {
                inst,
                what: ENDLESS,
            });
        }
        if self.op {
            let before = self.now.v.clone();
            self.net.read(&mut self.now, x);
            self.net.rest(&mut self.now);
            let moved = |o: &&Out| self.now.v[o.sig as usize] != before[o.sig as usize];
            status.noncon = self.net.outs.iter().filter(moved).count() as u32;
        }
        self.stamp(&self.now, out, dec);
        for (k, pad) in self.net.pads.iter().enumerate() {
            let v = x[pad.at[0] as usize] - x[pad.at[1] as usize];
            let [i, g] = pad.current(v, self.net.way(&self.now, k, cx.step.t).0);
            for (cell, g) in pad.cells.iter().zip([g, g, -g, -g]) {
                out[*cell as usize] = g;
            }
            out[pad.rhs[0] as usize] = g * v - i;
            out[pad.rhs[1] as usize] = i - g * v;
        }
        Ok(status)
    }
    fn accept(&mut self, cx: &StepCx, x: &[f64], _st: &mut States) {
        self.next = self.now.clone();
        self.cut = f64::INFINITY;
        if cx.h > 0.0 && (self.op || !self.fresh) {
            // (the steps to an operating point may be years long: no events there)
            if !self.op {
                self.advance(cx.t, cx.h, cx.bk_near(), x);
            }
            return;
        }
        // the start: at rest, then every part looks at its inputs
        self.look = true;
        self.net.read(&mut self.next, x);
        self.net.rest(&mut self.next);
        for k in 0..self.net.parts.len() {
            self.net.react(&mut self.next, k, cx.t);
        }
    }
    fn commit(&mut self, cx: &StepCx) {
        self.fresh = cx.run.uic && cx.t < START;
        std::mem::swap(&mut self.now, &mut self.next);
    }
    fn trunc_strict(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        self.cut
    }
    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        if self.fresh && !self.op {
            sink(START);
        }
        if self.now.jump && !self.op {
            sink(cx.t + CLOSE);
        }
        if std::mem::take(&mut self.look) {
            let ends = (0..self.net.pads.len()).map(|k| self.net.way(&self.now, k, cx.t).1);
            ends.filter(|&end| end > cx.t).for_each(&mut *sink);
            let mut ahead = self.now.clone();
            let next = self.net.run(&mut ahead, f64::INFINITY, AHEAD, true);
            self.until = next.unwrap_or(f64::INFINITY);
            next.into_iter().for_each(sink);
        }
    }
    fn xdrv_outputs(&self, sink: &mut dyn FnMut(UnknownId)) {
        self.net.jumps.iter().for_each(|&u| sink(u));
    }
    fn xhard_mark(&mut self, outs: &[UnknownId]) -> bool {
        // (behind an output that jumps a late crossing is no slope: it is an edge at the wrong time)
        for i in &mut self.net.ins {
            if outs.binary_search(&i.at[0]).is_ok() {
                i.close = CLOSE;
            }
        }
        false
    }
    fn eval_const(&self, out: &mut [f64]) {
        for &(cell, g) in &self.cells {
            out[cell as usize] = g;
        }
    }
    fn longest_delay(&self, _st: &States) -> f64 {
        self.longest
    }
    fn diagnostics(&self, sink: &mut dyn FnMut(&Diagnostic)) {
        if let Some(inst) = self.endless() {
            sink(&Diagnostic {
                inst,
                key: "sx:xspice:endless",
                count: block::MOST as u64,
                message: ENDLESS,
            });
        }
    }
    fn ac_support(&self) -> AcSupport {
        AcSupport::Static
    }
    fn noise_support(&self) -> bool {
        true
    }
}

pub struct SxDigital;

/// Which nodes a digital output drives and only digital pins touch, and which others touch.
fn digital_nodes(c: &Circuit) -> [Vec<bool>; 2] {
    let [mut d, mut analog] = [0; 2].map(|_| vec![false; c.unknowns.len()]);
    for i in c.instances.iter().filter(|i| i.kind == InstKind::SxDigital) {
        let outs = params::num(&i.params, "outs").unwrap_or(0.0) as usize;
        i.terminals[1..=outs]
            .iter()
            .for_each(|&u| d[u as usize] = true);
    }
    analog[GROUND as usize] = true;
    for i in &c.instances {
        let own = i.kind == InstKind::SxDigital;
        let pins = if own { &i.terminals[..1] } else { &i.terminals };
        pins.iter().for_each(|&u| analog[u as usize] = true);
    }
    for e in &c.exprs.nodes {
        if let ExprNode::Leaf(Leaf::V(u)) = e {
            analog[*u as usize] = true;
        }
    }
    (d.iter_mut().zip(&analog)).for_each(|(d, a)| *d &= !a);
    [d, analog]
}

impl DeviceKind for SxDigital {
    fn key(&self) -> &'static str {
        KEY
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::SxDigital
    }
    fn whole(&self) -> bool {
        true
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let [digital, others] = digital_nodes(cx.circuit());
        let all: Vec<Instance> = (insts.iter())
            .map(|&i| cx.circuit().instances[i as usize].clone())
            .collect();
        let bad = |cx: &dyn PlanCx, id: InstId, what: &str, u: UnknownId| {
            let c = cx.circuit();
            let (i, u) = (&c.instances[id as usize].name, &c.unknowns[u as usize].name);
            Err(Decline::new(KEY, Some(id), format!("{i}: {what} {u}")))
        };
        let mut driver = vec![None; digital.len()];
        let mut cells = Vec::new();
        let mut net = Net::default();
        // the outputs first: they are the first signals
        for (&id, i) in insts.iter().zip(&all) {
            let num = |k: &str| params::num(&i.params, k).unwrap_or(0.0);
            // (a net that only inputs touch needs no reference pin)
            let analog = i.terminals[1..].iter().find(|&&u| others[u as usize]);
            if let Some(&u) = analog.filter(|_| num("ref") == 0.0) {
                return bad(cx, id, "no reference pin for the analog node", u);
            }
            let mut p = part(id, i, net.shown.len() as u32)
                .map_err(|e| Decline::new(KEY, Some(id), format!("{}: {e}", i.name)))?;
            for (n, &u) in i.terminals[1..=p.outs as usize].iter().enumerate() {
                net.edge.push(edges(i, n));
                let sig = net.shown.len() as u32;
                let own = digital[u as usize];
                if own && driver[u as usize].replace(sig).is_some() {
                    return bad(cx, id, "a second digital output on the net", u);
                }
                let (com, r, [v0, v1]) = if own {
                    (GROUND, 1.0, [0.0, 1.0])
                } else {
                    (i.terminals[0], num("rout"), [num("vol"), num("voh")])
                };
                resistor(cx, id, [u, com], 1.0 / r, &mut cells);
                net.outs.push(Out {
                    sig,
                    i: [v0 / r, v1 / r, 0.5 * (v0 + v1) / r],
                    rhs: [cx.rhs(id, u, Class::Iter), cx.rhs(id, com, Class::Iter)],
                    dec: (!own).then(|| cx.decision(id)),
                });
                net.shown.push(!own);
                if !own && !slow(cx.circuit(), u) {
                    net.jumps.push(u);
                }
            }
            if let Some(b) = &p.block {
                p.outs += b.bits as u32;
                net.shown.resize((p.out + p.outs) as usize, false);
                for n in 0..p.outs as usize {
                    let o = p.out as usize + n;
                    net.edge.resize(net.edge.len().max(o + 1), [0.0; 2]);
                    net.edge[o] = net.edge[o].map(|load| fs_spec::fmax(load + b.delay[n], CLOSE));
                }
            }
            net.parts.push(p);
        }
        let n_out = net.shown.len();
        net.readers.resize(n_out, Vec::new());
        for (k, (&id, i)) in insts.iter().zip(&all).enumerate() {
            let num = |k: &str| params::num(&i.params, k).unwrap_or(0.0);
            if net.parts[k].f == Func::Pulse {
                net.readers[net.parts[k].out as usize].push(k as u32);
            }
            let p = &net.parts[k];
            let least = |a: &[f64]| a.iter().copied().fold(f64::INFINITY, fs_spec::fmin);
            let edge = net.edge.get(p.out as usize).map_or(0.0, |e| least(e));
            let close = fs_spec::fmax(CLOSE, CLOSE_REL * (least(&p.delay) + edge));
            // a bridge stands at the analog node of its first terminal
            let (mut com, mut pins) = (i.terminals[0], &i.terminals[1 + num("outs") as usize..]);
            if num("bridge") != 0.0 {
                if p.outs == 1 {
                    // (what it reads is against ground or a second node)
                    let other = i.terminals.get(2);
                    (com, pins) = (other.copied().unwrap_or(GROUND), &i.terminals[..1]);
                }
                let u = i.terminals[0];
                let sig = i.terminals.get(1).filter(|_| p.outs == 0);
                let sig = sig.map(|&u| driver[u as usize].unwrap_or(u32::MAX));
                let at = [u, if sig.is_some() { GROUND } else { com }];
                let cells = [(0, 0), (1, 1), (0, 1), (1, 0)]
                    .map(|(r, c)| cx.matrix(id, at[r], at[c], Class::Iter));
                let rhs = at.map(|u| cx.rhs(id, u, Class::Iter));
                let pad = Pad::new(i, k as u32, sig, at, cells, rhs);
                if let Some(shown) = net.shown.get_mut(pad.sig as usize) {
                    *shown = true;
                }
                net.pads.push(pad);
            }
            for &u in pins {
                let sig = match driver[u as usize] {
                    Some(o) => o,
                    None if !others[u as usize] => {
                        // only inputs on the net: unknown for ever
                        let sig = net.readers.len() as u32;
                        resistor(cx, id, [u, GROUND], 1.0, &mut cells);
                        net.outs.push(Out {
                            sig,
                            i: [0.0, 1.0, 0.5],
                            rhs: [u, GROUND].map(|u| cx.rhs(id, u, Class::Iter)),
                            dec: None,
                        });
                        net.ins.push(In {
                            sig,
                            at: [u, GROUND],
                            lo: f64::NEG_INFINITY,
                            hi: f64::INFINITY,
                            band: true,
                            first: X,
                            close,
                        });
                        net.readers.push(Vec::new());
                        sig
                    }
                    None => {
                        let (at, sig) = ([u, com], net.readers.len() as u32);
                        if let Some(r) = params::num(&i.params, "rin") {
                            resistor(cx, id, at, 1.0 / r, &mut cells);
                        }
                        net.ins.push(In {
                            sig,
                            at,
                            lo: num("th") - 0.5 * num("hystwd"),
                            hi: num("th") + 0.5 * num("hystwd"),
                            band: num("band") == 1.0,
                            first: num("init_cond") as u8,
                            close: params::num(&i.params, "time_tol").unwrap_or(close),
                        });
                        net.readers.push(Vec::new());
                        sig
                    }
                };
                net.parts[k].ins.push(sig);
                net.readers[sig as usize].push(k as u32);
            }
            let p = &net.parts[k];
            let own = p.block.as_ref().map_or(0, |b| b.bits as u32);
            for o in p.out + p.outs - own..p.out + p.outs {
                net.readers[o as usize].push(k as u32);
            }
        }
        let state = State {
            v: vec![X; net.readers.len()],
            due: vec![f64::INFINITY; n_out],
            to: vec![X; n_out],
            q: net.parts.iter().map(|p| p.ic).collect(),
            seen: vec![Seen::default(); net.parts.len()],
            more: (net.parts.iter())
                .map(|p| vec![0.0; p.block.as_ref().map_or(0, |b| b.more)])
                .collect(),
            u: vec![0.0; net.ins.len()],
            way: vec![[f64::NEG_INFINITY, 0.0]; net.pads.len()],
            jump: false,
        };
        Ok(Some(Box::new(DigGroup {
            now: state.clone(),
            next: state,
            op: true,
            held: false,
            fresh: false,
            cut: f64::INFINITY,
            tried: (f64::NAN, 0, 0.0),
            look: true,
            until: f64::INFINITY,
            longest: [
                net.parts.iter().flat_map(|p| p.delay).collect::<Vec<_>>(),
                net.edge.iter().flatten().copied().collect(),
            ]
            .map(|d| {
                d.into_iter()
                    .filter(|d| d.is_finite())
                    .fold(0.0, fs_spec::fmax)
            })
            .iter()
            .sum(),
            cells,
            net,
        })))
    }
}

type Cells = Vec<(CellId, f64)>;

fn resistor(cx: &mut dyn PlanCx, id: InstId, [a, b]: [UnknownId; 2], g: f64, cells: &mut Cells) {
    for (r, c, g) in [(a, a, g), (b, b, g), (a, b, -g), (b, a, -g)] {
        cells.push((cx.matrix(id, r, c, Class::Const), g));
    }
}

/// The part of an instance as the reader wrote it (fs-front elab/simplis/digital.rs), without its
/// inputs. The error: what the text of a logic block has wrong.
fn part(inst: InstId, i: &Instance, out: u32) -> Result<Part, String> {
    let num = |k: &str| params::num(&i.params, k);
    let int = |k: &str| num(k).unwrap_or(0.0) as u32;
    let f = match params::get(&i.params, "type") {
        Some(Value::Str(s)) => match s.as_str() {
            "d_and" => Func::And,
            "d_or" => Func::Or,
            "d_xor" => Func::Xor,
            "d_buffer" => Func::Buffer,
            "d_srlatch" | "d_srlatch_en" => Func::Latch(int("both") as u8),
            "d_dlatch" => Func::Dlatch,
            "d_dff" => Func::Dff,
            "d_tff" => Func::Tff,
            "d_srff" => Func::Srff,
            "d_jkff" => Func::Jkff,
            "d_up_counter" => Func::Up,
            "d_down_counter" => Func::Down,
            "d_d_comparator" => Func::Compare(int("numbits_a") as u8),
            "d_pulse" => Func::Pulse,
            "d_updown_counter" => Func::UpDown,
            "dac_bridge" => Func::Bridge,
            "d_logic_block" => Func::Block,
            _ => Func::Constant,
        },
        _ => Func::Constant,
    };
    let outs = int("outs");
    let top = if f.bits() { u32::MAX >> (32 - outs) } else { 1 };
    let stand = match f {
        Func::Pulse => ["period", "width", "delay", ""],
        _ => ["setup_time", "enable_delay", "hold_time", "min_clk"],
    };
    let or = |k: &str, v: f64| num(k).unwrap_or(v);
    // a clock and a level say their delays; the other parts have them per output (`edges`)
    let level = num("level");
    let block = match params::get(&i.params, "text") {
        Some(Value::List(words)) => {
            let pins = [i.terminals.len() - 1 - outs as usize, outs as usize];
            Some(Block::new(words, pins, &|k| or(k, 0.0))?)
        }
        _ => None,
    };
    Ok(Part {
        inst,
        f,
        ins: Vec::new(),
        inv: int("inv"),
        neg: int("neg") == 1,
        out,
        outs,
        delay: match level {
            Some(level) => [or("rise", 0.0), level, level],
            None => ["clk_delay", "set_delay", "reset_delay"].map(|k| or(k, 0.0)),
        },
        stand: stand.map(|k| or(k, 0.0)),
        lax: level.is_some(),
        set_to: num("set_to").map_or(top, |v| v as u32 & top),
        reset_to: int("reset_to") & top,
        top,
        ic: if f.bits() { int("ic") & top } else { int("ic") },
        block,
    })
}

/// Delays of output pin `n` of an instance to 1 and to 0.
fn edges(i: &Instance, n: usize) -> [f64; 2] {
    let num = |k: &str| params::num(&i.params, k);
    if num("level").is_some() {
        return [0.0; 2];
    }
    let rise = num("rise").unwrap_or(f64::INFINITY);
    let fall = num("fall").unwrap_or(rise);
    // (without own values the second output goes with the first; those of a logic block count on)
    let pin = if n == 1 {
        "_n".into()
    } else {
        (n + 1).to_string()
    };
    match (
        n,
        num(&format!("rise{pin}")).zip(num(&format!("fall{pin}"))),
    ) {
        (0, _) => [rise, fall],
        (_, Some((r, f))) => [r, f],
        _ => [fall, rise],
    }
}
