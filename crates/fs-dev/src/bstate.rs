//! States of the stateful expression functions of behavioral sources (`ddt`, `sdt`/`idt`,
//! `delay`/`absdelay`; rules and LTspice evidence: [`crate::behavioral`] module
//! docs, probes `tests/decks/front/fe2/sdt/`). Shared scalar code of every tier: the state
//! parameters, the state update and the delay history are computed here once per lane, the
//! tiers only evaluate the rewritten expressions (fs-expr `canon` module docs).
//!
//! **Where the states live.** Per lane and call, in the core's state vectors (so a rejected
//! attempt never commits: its `s0` dies with it): `ddt` `[X]`, `idt` `[Y, X]`, `delay`
//! `[x, td]` (the value of `x` and `td` at the last point where the call was evaluated). The
//! delay history `(t, x)` is group-owned and grows only in `commit` (finally accepted points).
//!
//! **Guard (counted, `lt:bfunc:delay:step-floor`).** The step bound `td/20` is not taken below
//! [`STEP_FLOOR_REL`]` * tstop` (a `td` driven towards 0 would otherwise shrink the step without
//! bound; LTspice takes 1e-15 s steps there, probe `dlz_var0`). Never fires on the probes.

use std::cell::Cell;
use std::collections::VecDeque;

use fs_expr::{Call, CallKind, Canon};

use crate::api::StateId;
use crate::memory::{Pack, Unpack};

/// Lower bound of the delay step bound, relative to tstop (module docs).
pub(crate) const STEP_FLOOR_REL: f64 = 1e-12;

/// State parameters of a call in the operating point (fs-expr `canon` module docs): `ddt`
/// `[X, r] = [0, 0]`, `idt` `[w, Y, hh, X] = [1, 0, 0, 0]`, `delay` `[w, c] = [1, 0]`.
pub(crate) fn op_spars(kind: CallKind) -> [f64; 4] {
    match kind {
        CallKind::Ddt => [0.0; 4],
        CallKind::Idt | CallKind::Delay | CallKind::Hold => [1.0, 0.0, 0.0, 0.0],
    }
}

/// The stateful calls of one expression shape and every lane's state data.
pub(crate) struct StateX {
    pub(crate) calls: Vec<Call>,
    /// State slots of each call relative to the lane's base.
    soff: Vec<u32>,
    /// Index of each call among the shape's delays (`u32::MAX` for other calls).
    dl_ix: Vec<u32>,
    /// Delays per lane.
    ndl: usize,
    /// State parameters per lane.
    pub(crate) ns: usize,
    /// Extra roots per lane (the calls' update inputs; root 0 is the source's value).
    pub(crate) nxr: usize,
    /// Leaf parameters (the state parameters follow them).
    pub(crate) np_leaf: usize,
    /// Per lane: first state slot.
    sbase: Vec<StateId>,
    /// State parameters `[l*ns + k]`.
    pub(crate) sp: Vec<f64>,
    /// Lanes whose state parameters changed since their last evaluation.
    pub(crate) dirty: Vec<bool>,
    /// Extra-root values of each lane's last evaluation `[l*nxr + r]`.
    pub(crate) rv: Vec<f64>,
    /// Delay histories `[l*ndl + d]`, and the point of the last `accept`.
    hist: Vec<VecDeque<(f64, f64)>>,
    pending: Vec<(f64, f64)>,
    /// Constant `td` of each delay `[l*ndl + d]` (NaN: variable, the history is kept whole).
    td_const: Vec<f64>,
    /// Scratch: liveness per call and per node.
    live: Vec<bool>,
    live_nodes: Vec<bool>,
    /// Some lane was evaluated since the phase started.
    pub(crate) evald: bool,
    /// Step-floor guard firings (counted from the `&self` step-bound query).
    pub(crate) floor_hits: Cell<u64>,
}

/// State slots of a call.
fn n_states(k: CallKind) -> u32 {
    match k {
        CallKind::Ddt | CallKind::Hold => 1,
        CallKind::Idt | CallKind::Delay => 2,
    }
}

/// States per lane of a canonical form's calls (0: no stateful calls).
pub(crate) fn states_per_lane(c: &Canon) -> u32 {
    c.calls.iter().map(|k| n_states(k.kind)).sum()
}

/// The history at `tq`: linear interpolation between the bracketing entries, clamped to the
/// first and last entries (NaN `tq` gives the first); 0 when empty.
pub(crate) fn lookup(h: &VecDeque<(f64, f64)>, tq: f64) -> f64 {
    let (Some(&(t0, x0)), Some(&(tn, xn))) = (h.front(), h.back()) else {
        return 0.0;
    };
    if !(tq > t0) {
        return x0;
    }
    if !(tq < tn) {
        return xn;
    }
    // first entry after tq: 1..len-1 (t0 < tq < tn)
    let j = h.partition_point(|e| e.0 <= tq);
    let (ta, xa) = h[j - 1];
    let (tb, xb) = h[j];
    xa + (xb - xa) * ((tq - ta) / (tb - ta))
}

impl StateX {
    /// `canons` per lane (equal shapes), `sbase` the lanes' first state slots.
    pub(crate) fn new(canons: &[&Canon], sbase: Vec<StateId>) -> StateX {
        let c0 = canons[0];
        let n = canons.len();
        let mut soff = Vec::new();
        let mut dl_ix = Vec::new();
        let (mut off, mut ndl) = (0u32, 0usize);
        for c in &c0.calls {
            soff.push(off);
            off += n_states(c.kind);
            if c.kind == CallKind::Delay {
                dl_ix.push(ndl as u32);
                ndl += 1;
            } else {
                dl_ix.push(u32::MAX);
            }
        }
        let mut td_const = vec![f64::NAN; n * ndl];
        for (l, c) in canons.iter().enumerate() {
            for (k, call) in c.calls.iter().enumerate() {
                if let (Some(s), d) = (call.td_slot, dl_ix[k]) {
                    td_const[l * ndl + d as usize] = c.consts[s as usize];
                }
            }
        }
        let ns = c0.n_spars;
        let nxr = c0.roots.len() - c0.n_main;
        StateX {
            calls: c0.calls.clone(),
            soff,
            dl_ix,
            ndl,
            ns,
            nxr,
            np_leaf: c0.pars.len(),
            sbase,
            sp: vec![0.0; n * ns],
            dirty: vec![true; n],
            rv: vec![0.0; n * nxr],
            hist: (0..n * ndl).map(|_| VecDeque::new()).collect(),
            pending: vec![(0.0, 0.0); n * ndl],
            td_const,
            live: vec![false; c0.calls.len()],
            live_nodes: Vec::new(),
            evald: false,
            floor_hits: Cell::new(0),
        }
    }

    /// Start of an analysis phase: no evaluation yet; `fresh` (every phase but a transient
    /// continuing from its OP): histories cleared.
    pub(crate) fn reset(&mut self, fresh: bool) {
        if fresh {
            for h in &mut self.hist {
                h.clear();
            }
        }
        self.evald = false;
        self.dirty.fill(true);
    }

    /// The state parameters of every lane for the coming evaluations: the OP forms (`op`), or
    /// the transient ones of the step `cx` from the previous accepted point's states `hist0`
    /// (`first`: the first transient step, where `idt` adds nothing). Marks lanes whose values
    /// changed bitwise.
    pub(crate) fn set_spars(&mut self, op: bool, first: bool, t: f64, h: f64, hist0: &[f64]) {
        let n = self.sbase.len();
        let ns = self.ns;
        for l in 0..n {
            let base = self.sbase[l] as usize;
            for (k, c) in self.calls.iter().enumerate() {
                let s = base + self.soff[k] as usize;
                let o = l * ns + c.spar as usize;
                let vals: [f64; 4] = match (c.kind, op) {
                    // [X, r]
                    (k, true) => op_spars(k),
                    (CallKind::Ddt, false) => [hist0[s], 1.0 / h, 0.0, 0.0],
                    // [w, X]
                    (CallKind::Hold, false) => [0.0, hist0[s], 0.0, 0.0],
                    // [w, Y, hh, X]
                    (CallKind::Idt, false) => {
                        let hh = if first { 0.0 } else { 0.5 * h };
                        [0.0, hist0[s], hh, hist0[s + 1]]
                    }
                    // [w, c]
                    (CallKind::Delay, false) => {
                        let d = l * self.ndl + self.dl_ix[k] as usize;
                        [0.0, lookup(&self.hist[d], t - hist0[s + 1]), 0.0, 0.0]
                    }
                };
                for (j, &v) in vals[..c.kind.n_spars()].iter().enumerate() {
                    let p = &mut self.sp[o + j];
                    if p.to_bits() != v.to_bits() {
                        *p = v;
                        self.dirty[l] = true;
                    }
                }
            }
        }
    }

    /// `accept` of lane `l` at time `t`: the new states in `s0` from the last evaluation
    /// (`bits`, the extra roots `rv`) for the calls it evaluated, carried from `hist0` for the
    /// others; the delay histories' pending points.
    pub(crate) fn accept_lane(
        &mut self,
        l: usize,
        canon: &Canon,
        bits: &[bool],
        t: f64,
        hist0: &[f64],
        s0: &mut [f64],
    ) {
        canon.live_calls(bits, &mut self.live_nodes, &mut self.live);
        let base = self.sbase[l] as usize;
        let rv = &self.rv[l * self.nxr..(l + 1) * self.nxr];
        let nm = canon.n_main as u32;
        for (k, c) in self.calls.iter().enumerate() {
            let s = base + self.soff[k] as usize;
            let (a, b) = (
                rv[(c.roots[0] - nm) as usize],
                rv[(c.roots[1] - nm) as usize],
            );
            let live = self.live[k];
            match c.kind {
                CallKind::Ddt => s0[s] = if live { a } else { hist0[s] },
                // [x]: the condition at this point whether or not an outer `if` selected it
                // (every arm is evaluated), so a later step never reads a stale one
                CallKind::Hold => s0[s] = a,
                // [Y, X] from (x, value)
                CallKind::Idt => {
                    s0[s] = if live { b } else { hist0[s] };
                    s0[s + 1] = if live { a } else { hist0[s + 1] };
                }
                // [x, td]
                CallKind::Delay => {
                    s0[s] = if live { a } else { hist0[s] };
                    s0[s + 1] = if live { b } else { hist0[s + 1] };
                    self.pending[l * self.ndl + self.dl_ix[k] as usize] = (t, s0[s]);
                }
            }
        }
    }

    /// `commit`: the pending points join the histories; histories of constant delays drop the
    /// entries no later lookup can reach (lookups are at `t' - td` with `t' > t`).
    pub(crate) fn commit(&mut self) {
        for (d, h) in self.hist.iter_mut().enumerate() {
            let (t, x) = self.pending[d];
            if h.back().is_some_and(|b| !(t > b.0)) {
                // not after the last entry (cannot happen: accepted times increase); keep the
                // history sorted by replacing it
                h.pop_back();
            }
            h.push_back((t, x));
            let td = self.td_const[d];
            if td > 0.0 {
                while h.len() > 2 && h[1].0 <= t - td {
                    h.pop_front();
                }
            }
        }
    }

    /// The delay histories of lane `l` (`Group::memory_save`).
    pub(crate) fn memory_save(&self, l: usize, p: &mut Pack) {
        p.u(self.ndl as u64);
        for h in &self.hist[l * self.ndl..(l + 1) * self.ndl] {
            p.u(h.len() as u64);
            for &(t, x) in h {
                p.f(t).f(x);
            }
        }
    }

    pub(crate) fn memory_load(&mut self, l: usize, w: &mut Unpack) -> Result<(), String> {
        if w.u()? != self.ndl as u64 {
            return Err("the saved expression has another number of delays".into());
        }
        for h in &mut self.hist[l * self.ndl..(l + 1) * self.ndl] {
            h.clear();
            for _ in 0..w.count()? {
                h.push_back((w.f()?, w.f()?));
            }
        }
        // (a history that begins with the run is complete)
        let short = |(d, h): (usize, &VecDeque<(f64, f64)>)| match (h.front(), h.back()) {
            (Some(a), Some(b)) => a.0 > 0.0 && !(b.0 - self.td_const[l * self.ndl + d] >= a.0),
            _ => false,
        };
        if (self.hist[l * self.ndl..(l + 1) * self.ndl].iter())
            .enumerate()
            .any(short)
        {
            return Err(crate::memory::SHORT.into());
        }
        Ok(())
    }

    /// The longest delay at the accepted point (`s0`).
    pub(crate) fn longest_delay(&self, s0: &[f64]) -> f64 {
        let mut m = 0.0;
        for &base in &self.sbase {
            for (c, &off) in self.calls.iter().zip(&self.soff) {
                if c.kind == CallKind::Delay {
                    let td = s0[(base + off) as usize + 1];
                    if td.is_finite() {
                        m = fs_spec::fmax(m, td);
                    }
                }
            }
        }
        m
    }

    /// Step bound of the delays at the accepted point (`s0`): `td/20` for `td > 0`, not below
    /// the floor (module docs).
    pub(crate) fn max_step(&self, s0: &[f64], tstop: f64) -> f64 {
        let mut m = f64::INFINITY;
        let floor = STEP_FLOOR_REL * tstop;
        for l in 0..self.sbase.len() {
            let base = self.sbase[l] as usize;
            for (k, c) in self.calls.iter().enumerate() {
                if c.kind != CallKind::Delay {
                    continue;
                }
                let td = s0[base + self.soff[k] as usize + 1];
                if td > 0.0 && td.is_finite() {
                    let mut b = td / 20.0;
                    if b < floor {
                        b = floor;
                        self.floor_hits.set(self.floor_hits.get() + 1);
                    }
                    m = fs_spec::fmin(m, b);
                }
            }
        }
        m
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use fs_expr::testgen::{Rng, random_state_case, value};
    use fs_ir::{
        Circuit, ExprId, ExprNode, ExprPool, InstFlags, InstKind, Instance, Leaf, Method, Op,
        Param, Unknown, UnknownKind, Value,
    };

    use super::lookup;
    use crate::api::{
        Class, Decisions, Group, Init, IterCx, Mode, Phase, PhaseCx, States, StepCx, Tier,
    };
    use crate::testkit::{MockPlan, default_run, plan_all};

    #[test]
    fn lookup_rule() {
        let mut h = VecDeque::new();
        assert_eq!(lookup(&h, 1.0), 0.0, "empty history");
        h.push_back((0.0, 1.0));
        assert_eq!(lookup(&h, -1.0), 1.0);
        assert_eq!(lookup(&h, 5.0), 1.0);
        h.push_back((1.0, 3.0));
        h.push_back((3.0, -1.0));
        assert_eq!(lookup(&h, -1.0), 1.0, "before the first entry");
        assert_eq!(lookup(&h, 0.5), 2.0);
        assert_eq!(lookup(&h, 1.0), 3.0, "on an entry");
        assert_eq!(lookup(&h, 2.0), 1.0);
        assert_eq!(lookup(&h, 4.0), -1.0, "after the last entry");
        assert_eq!(lookup(&h, f64::NAN), 1.0, "NaN: the first entry");
        assert_eq!(lookup(&h, f64::INFINITY), -1.0);
    }

    fn b_inst(name: &str, kind: InstKind, p: u32, n: u32, e: ExprId) -> Instance {
        let key = match kind {
            InstKind::BehavioralV => "v",
            InstKind::BehavioralI => "i",
            _ => "r",
        };
        Instance {
            name: name.into(),
            kind,
            terminals: vec![p, n],
            branch: None,
            model: None,
            params: vec![Param {
                key: key.into(),
                value: Value::Expr(e),
            }],
            controls: Vec::new(),
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        }
    }

    /// Unknowns: ground, n1..n6, a branch at 7 (the generators' leaves), then branches of V=.
    fn base_circuit() -> Circuit {
        let mut c = Circuit {
            temp: 27.0,
            ..Default::default()
        };
        c.unknowns.push(Unknown {
            name: "0".into(),
            kind: UnknownKind::Ground,
        });
        for k in 1..=6 {
            c.unknowns.push(Unknown {
                name: format!("n{k}").into(),
                kind: UnknownKind::Node,
            });
        }
        c.unknowns.push(Unknown {
            name: "i(x)".into(),
            kind: UnknownKind::Branch,
        });
        c
    }

    fn finish(mut c: Circuit, insts: Vec<Instance>) -> Circuit {
        let mut insts = insts;
        for inst in &mut insts {
            if inst.kind == InstKind::BehavioralV {
                c.unknowns.push(Unknown {
                    name: format!("i({})", inst.name).into(),
                    kind: UnknownKind::Branch,
                });
                inst.branch = Some(c.unknowns.len() as u32 - 1);
            }
        }
        c.instances = insts;
        c.validate().unwrap();
        c
    }

    fn copy(pool: &ExprPool, root: ExprId, dst: &mut ExprPool) -> ExprId {
        let off = dst.nodes.len() as ExprId;
        for n in &pool.nodes {
            dst.push(match n {
                ExprNode::Const(v) => ExprNode::Const(*v),
                ExprNode::Leaf(l) => ExprNode::Leaf(*l),
                ExprNode::Op(op, a) => ExprNode::Op(*op, a.iter().map(|&x| x + off).collect()),
            });
        }
        root + off
    }

    /// Random B sources with stateful calls (1–3 instances per shape, V=/I=/R=).
    fn random_circuit(r: &mut Rng) -> Circuit {
        let mut c = base_circuit();
        let mut insts = Vec::new();
        for s in 0..4 {
            let (pool, root) = random_state_case(r);
            let kind = match r.below(3) {
                0 => InstKind::BehavioralV,
                1 => InstKind::BehavioralI,
                _ => InstKind::BehavioralR,
            };
            for k in 0..1 + r.below(3) {
                let e = copy(&pool, root, &mut c.exprs);
                let (p, n) = loop {
                    let (p, n) = (r.below(7) as u32, r.below(7) as u32);
                    if p != n {
                        break (p, n);
                    }
                };
                insts.push(b_inst(&format!("b{s}_{k}"), kind, p, n, e));
            }
        }
        finish(c, insts)
    }

    fn cx(t: f64, h: f64) -> StepCx {
        let ag0 = if h > 0.0 { 2.0 / h } else { 0.0 };
        StepCx {
            run: default_run(),
            t,
            h,
            order: 2,
            method: Method::Trap,
            ag: [
                ag0,
                if h > 0.0 { 1.0 } else { 0.0 },
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
            ],
            delta_old: [h; 7],
            minbreak: 1e-12,
            src_fact: 1.0,
            src_lt: false,
        }
    }

    /// The bits of a value. WebAssembly does not fix the sign of a NaN: the two compilers of V8 give
    /// different ones, so there every NaN counts as the same.
    fn bits_of(v: &f64) -> u64 {
        match cfg!(target_family = "wasm") && v.is_nan() {
            true => f64::NAN.to_bits(),
            false => v.to_bits(),
        }
    }

    /// The core's view of a group set: four state vectors (s0 written, hist read-only),
    /// rotated after each committed point; `s0` is garbage (NaN) at every attempt.
    struct TSim {
        plan: MockPlan,
        groups: Vec<Box<dyn Group>>,
        s: [Vec<f64>; 4],
        tier: Tier,
        /// The ITER cell and decision arrays, kept between loads as the core keeps them (api.rs
        /// exact-skip contract: a skipped lane leaves its cells and decisions untouched).
        out: Vec<f64>,
        bits: Vec<bool>,
        cross: Vec<f64>,
    }

    impl TSim {
        fn new(c: &Circuit, tier: Tier) -> TSim {
            let (plan, groups) = plan_all(c.clone(), default_run()).unwrap();
            let n = plan.n_states as usize;
            let nd = plan.n_decisions as usize;
            TSim {
                out: vec![0.0; plan.n_cells(Class::Iter)],
                bits: vec![false; nd],
                cross: vec![0.0; nd],
                plan,
                groups,
                s: [vec![0.0; n], vec![0.0; n], vec![0.0; n], vec![0.0; n]],
                tier,
            }
        }
        fn phase(&mut self, phase: Phase) {
            for g in &mut self.groups {
                g.begin_phase(&PhaseCx {
                    phase,
                    tier: self.tier,
                    run: default_run(),
                });
            }
        }
        fn with_st<R>(
            &mut self,
            f: impl FnOnce(&mut Vec<Box<dyn Group>>, &mut States<'_>) -> R,
        ) -> R {
            let (a, b) = self.s.split_at_mut(1);
            let mut st = States {
                s0: &mut a[0],
                hist: [&b[0], &b[1], &b[2]],
            };
            f(&mut self.groups, &mut st)
        }
        fn step(&mut self, sc: &StepCx, log: &mut Vec<u64>) {
            let mut out = vec![0.0; self.plan.n_cells(Class::Step)];
            self.with_st(|gs, st| {
                for g in gs.iter_mut() {
                    g.eval_step(sc, st, &mut out);
                }
            });
            log.extend(out.iter().map(bits_of));
        }
        fn iter(
            &mut self,
            sc: &StepCx,
            phase: Phase,
            init: Init,
            it: u32,
            x: &[f64],
            log: &mut Vec<u64>,
        ) {
            let (mut out, mut bits, mut cross) = (
                std::mem::take(&mut self.out),
                std::mem::take(&mut self.bits),
                std::mem::take(&mut self.cross),
            );
            let tier = self.tier;
            let icx = IterCx {
                step: sc,
                mode: Mode { phase, init },
                iter: it,
                lin_check: false,
            };
            let errs: Vec<u64> = self.with_st(|gs, st| {
                gs.iter_mut()
                    .map(|g| {
                        let mut dec = Decisions {
                            bits: &mut bits,
                            cross: &mut cross,
                        };
                        match g.eval_iter(tier, &icx, x, st, &mut out, &mut dec) {
                            Ok(_) => u64::MAX,
                            Err(e) => e.inst as u64,
                        }
                    })
                    .collect()
            });
            // cell 0 is the discard cell (ground contributions; never folded): it holds
            // whatever lane wrote it last, and a T1 load writes only its evaluated lanes
            log.extend(out.get(1..).unwrap_or(&[]).iter().map(bits_of));
            log.extend(bits.iter().map(|&b| b as u64));
            log.extend(cross.iter().map(bits_of));
            log.extend(errs);
            (self.out, self.bits, self.cross) = (out, bits, cross);
        }
        /// accept; `commit`: commit, max_step, rotate (else the attempt is dropped).
        fn accept(&mut self, sc: &StepCx, x: &[f64], commit: bool, log: &mut Vec<u64>) {
            self.with_st(|gs, st| {
                for g in gs.iter_mut() {
                    g.accept(sc, x, st);
                }
            });
            let mut cur = Vec::new();
            for g in &self.groups {
                let mut k = 0;
                g.current_probes(&mut |_, _| k += 1);
                let mut o = vec![0.0; k];
                let (a, b) = self.s.split_at_mut(1);
                let st = States {
                    s0: &mut a[0],
                    hist: [&b[0], &b[1], &b[2]],
                };
                g.currents(x, &st, &mut o);
                cur.extend(o);
            }
            if !commit {
                self.s[0].fill(f64::NAN);
                return;
            }
            for g in &mut self.groups {
                g.commit(sc);
            }
            let mut m = f64::INFINITY;
            {
                let (a, b) = self.s.split_at_mut(1);
                let st = States {
                    s0: &mut a[0],
                    hist: [&b[0], &b[1], &b[2]],
                };
                for g in &self.groups {
                    m = fs_spec::fmin(m, g.max_step(sc, x, &st));
                }
            }
            log.extend(self.s[0].iter().map(bits_of));
            log.extend(cur.iter().map(bits_of));
            log.push(bits_of(&m));
            self.s.rotate_right(1);
            self.s[0] = self.s[1].clone();
            self.s[0].fill(f64::NAN);
        }
    }

    fn rand_x(r: &mut Rng, n: usize) -> Vec<f64> {
        let mut x: Vec<f64> = (0..n)
            .map(|_| {
                if r.below(10) == 0 {
                    value(r)
                } else {
                    (r.unit() - 0.5) * 4.0
                }
            })
            .collect();
        x[0] = 0.0;
        x
    }

    /// One transient: OP, then 30 points; `rejects`: rejected attempts (other h and iterates,
    /// accepted but never committed) before some points. Returns (log of every attempt, log
    /// of the committed points only).
    fn drive(c: &Circuit, tier: Tier, seed: u64, rejects: bool) -> (Vec<u64>, Vec<u64>) {
        let mut sim = TSim::new(c, tier);
        let (mut ra, mut rr) = (Rng::new(seed), Rng::new(seed ^ 0xa5a5));
        let n = c.unknowns.len();
        let (mut all, mut acc) = (Vec::new(), Vec::new());
        sim.phase(Phase::TranOp);
        let op = cx(0.0, 0.0);
        sim.step(&op, &mut all);
        let mut x = rand_x(&mut ra, n);
        for (it, init) in [Init::Jct, Init::Fix, Init::Float, Init::Float]
            .into_iter()
            .enumerate()
        {
            x = rand_x(&mut ra, n);
            sim.iter(&op, Phase::TranOp, init, it as u32 + 1, &x, &mut all);
        }
        sim.accept(&op, &x, true, &mut acc);
        sim.phase(Phase::Tran);
        let mut t = 0.0;
        for k in 0..30 {
            if rejects && rr.below(3) == 0 {
                let h = 1e-7 * (0.1 + rr.unit());
                let sc = cx(t + h, h);
                sim.step(&sc, &mut all);
                for it in 0..1 + rr.below(3) {
                    let xr = rand_x(&mut rr, n);
                    let init = if it == 0 { Init::Pred } else { Init::Float };
                    sim.iter(&sc, Phase::Tran, init, it as u32 + 1, &xr, &mut all);
                }
                let xr = rand_x(&mut rr, n);
                let mut drop = Vec::new();
                sim.accept(&sc, &xr, false, &mut drop);
            }
            let h = 1e-7 * (0.1 + ra.unit());
            t += h;
            let sc = cx(t, h);
            let mut step_log = Vec::new();
            sim.step(&sc, &mut step_log);
            all.extend(&step_log);
            acc.extend(&step_log);
            for it in 0..1 + ra.below(3) {
                // repeated iterates exercise the T1 exact skip
                if it == 0 || ra.below(3) != 0 {
                    x = rand_x(&mut ra, n);
                }
                let init = if k == 0 && it == 0 {
                    Init::Tran
                } else if it == 0 {
                    Init::Pred
                } else {
                    Init::Float
                };
                let mut il = Vec::new();
                sim.iter(&sc, Phase::Tran, init, it as u32 + 1, &x, &mut il);
                all.extend(&il);
                acc.extend(&il);
            }
            let mut al = Vec::new();
            sim.accept(&sc, &x, true, &mut al);
            all.extend(&al);
            acc.extend(&al);
        }
        (all, acc)
    }

    /// The fast tier ≡ T0 through transients with stateful calls (cells, decisions, errors,
    /// states, currents, step bounds), rejected attempts included.
    #[test]
    fn stateful_fast_equals_ref() {
        let mut r = Rng::new(0x5d70_0001);
        let mut states = 0;
        for case in 0..60 {
            let c = random_circuit(&mut r);
            states += TSim::new(&c, Tier::Ref).plan.n_states;
            let seed = r.next_u64();
            let (a, _) = drive(&c, Tier::Ref, seed, true);
            let (b, _) = drive(&c, Tier::Fast, seed, true);
            assert_eq!(a.len(), b.len(), "case {case}");
            if let Some(k) = (0..a.len()).find(|&k| a[k] != b[k]) {
                panic!("case {case}: T0 != T1 at log entry {k} of {}", a.len());
            }
        }
        // every case has stateful lanes (1-3 per shape, 1-4 calls each)
        assert!(states > 400, "{states}");
    }

    /// Rejected attempts never commit: a transient with rejected attempts in between gives the
    /// same committed points (states, currents, histories through later values) bit for bit as
    /// one without them, in both tiers.
    #[test]
    fn stateful_rejected_attempts_never_commit() {
        let mut r = Rng::new(0x5d70_0002);
        for case in 0..60 {
            let c = random_circuit(&mut r);
            let seed = r.next_u64();
            for tier in [Tier::Ref, Tier::Fast] {
                let (_, a) = drive(&c, tier, seed, true);
                let (_, b) = drive(&c, tier, seed, false);
                assert!(
                    a == b,
                    "case {case} {tier:?}: a rejected attempt changed the result"
                );
            }
        }
    }

    /// Explicit LTspice rules (bstate / behavioral module docs) through `I=` sources (their
    /// current is the value): OP values, the first step, the trapezoid, the backward
    /// difference, the delay interpolation and its step bound.
    #[test]
    fn stateful_rules() {
        let mut c = base_circuit();
        let mut p = ExprPool::default();
        let x = p.push(ExprNode::Leaf(Leaf::V(1)));
        let ic = p.push(ExprNode::Const(0.5));
        let idt = p.push(ExprNode::Op(Op::Sdt, vec![x, ic]));
        let ddt = p.push(ExprNode::Op(Op::Ddt, vec![x]));
        let td = p.push(ExprNode::Const(2.5));
        let dl = p.push(ExprNode::Op(Op::Delay, vec![x, td]));
        c.exprs = p;
        let insts = vec![
            b_inst("bi", InstKind::BehavioralI, 2, 0, idt),
            b_inst("bd", InstKind::BehavioralI, 3, 0, ddt),
            b_inst("bl", InstKind::BehavioralI, 4, 0, dl),
        ];
        let c = finish(c, insts);
        for tier in [Tier::Ref, Tier::Fast] {
            let mut sim = TSim::new(&c, tier);
            let mut log = Vec::new();
            let cur = |sim: &TSim, x: &[f64]| -> Vec<f64> {
                let mut v = Vec::new();
                for g in &sim.groups {
                    let mut k = 0;
                    g.current_probes(&mut |_, _| k += 1);
                    let mut o = vec![0.0; k];
                    let st = States {
                        s0: &mut sim.s[1].clone(),
                        hist: [&sim.s[1], &sim.s[2], &sim.s[3]],
                    };
                    g.currents(x, &st, &mut o);
                    v.extend(o);
                }
                v
            };
            // x(1) = t^2 at t = 0, 1, 2, ... (h = 1)
            let xa = |t: f64| {
                let mut x = vec![0.0; c.unknowns.len()];
                x[1] = t * t;
                x
            };
            sim.phase(Phase::TranOp);
            let op = cx(0.0, 0.0);
            sim.step(&op, &mut log);
            let x0 = xa(0.0);
            sim.iter(&op, Phase::TranOp, Init::Jct, 1, &x0, &mut log);
            sim.accept(&op, &x0, true, &mut log);
            assert_eq!(cur(&sim, &x0), vec![0.5, 0.0, 0.0], "OP: ic, 0, x");
            sim.phase(Phase::Tran);
            let mut idt_ref = 0.5;
            for k in 1..=8 {
                let t = k as f64;
                let sc = cx(t, 1.0);
                sim.step(&sc, &mut log);
                let x = xa(t);
                sim.iter(&sc, Phase::Tran, Init::Pred, 1, &x, &mut log);
                sim.accept(&sc, &x, true, &mut log);
                // idt: the first step adds nothing, then trapezoids of t^2
                if k > 1 {
                    idt_ref += 0.5 * ((t - 1.0) * (t - 1.0) + t * t);
                }
                // delay: history t^2 at integer t, linear between
                let tq: f64 = t - 2.5;
                let dl_ref = if tq <= 0.0 {
                    0.0
                } else {
                    let (a, b) = (tq.floor(), tq.ceil());
                    a * a + (b * b - a * a) * (tq - a)
                };
                let v = cur(&sim, &x);
                assert_eq!(v[0], idt_ref, "{tier:?} idt at t={t}");
                assert_eq!(v[1], t * t - (t - 1.0) * (t - 1.0), "{tier:?} ddt at t={t}");
                assert_eq!(v[2], dl_ref, "{tier:?} delay at t={t}");
                let st = States {
                    s0: &mut sim.s[1].clone(),
                    hist: [&sim.s[1], &sim.s[2], &sim.s[3]],
                };
                let m = sim
                    .groups
                    .iter()
                    .map(|g| g.max_step(&sc, &x, &st))
                    .fold(f64::INFINITY, fs_spec::fmin);
                assert_eq!(m, 2.5 / 20.0, "{tier:?} delay step bound");
            }
        }
    }
}
