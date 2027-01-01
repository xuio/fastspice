//! The saved state of a transient (`.tran ... save` / `start=`): taken from an engine at an
//! accepted point ([`take`]), fitted to the circuit that goes on ([`resolve`]) and put into a fresh
//! engine ([`put`]).
//!
//! A save point ends a segment of the run. The next segment starts with a fresh engine and a fresh
//! step control, in the run that goes on by itself as in one that starts from a file: one path, so
//! both give the same bits, and nothing the step control has learned can leak. What the path does
//! not carry over is therefore lost on both sides; `tests/transtate.rs` compares every device kind
//! with a run without a save point.
//!
//! The states of linear capacitors and inductors are functions of the solution: their voltages and
//! currents go over, the charges and fluxes are formed with the values of the circuit that goes on.

use std::collections::HashMap;

use fs_dev::api::Decline;
use fs_dev::memory::{Memory, Unpack};
use fs_ir::transtate::{PartState, TranState};
use fs_ir::{Circuit, ExprNode, InstId, InstKind, Leaf, Value, WaveKind};
use fs_spec::wave::Waveform;

use crate::engine::{Bufs, Fnv};
use crate::plan::{Decl, Plan};

/// A saved state in the numbering of a plan.
#[derive(Clone, Debug)]
pub(crate) struct Loaded {
    pub time: f64,
    pub step: f64,
    pub x: Vec<f64>,
    pub s0: Vec<f64>,
    /// Slots whose charge belongs to the saved values of a part that was changed: formed again by a
    /// load at the saved voltages.
    pub renew: Vec<u32>,
    pub bits: Vec<bool>,
    pub cross: Vec<f64>,
    words: Vec<(InstId, Vec<u64>)>,
    /// Added to the charges and fluxes of linear parts: `(slot, change)` (`pop.rs`).
    pub moved: Vec<(u32, f64)>,
    /// Parts with other values than the saved ones, unknowns the saved circuit did not have.
    pub changed: Vec<String>,
    pub new_unknowns: Vec<String>,
}

impl Loaded {
    /// Log lines: what differs from the circuit the state comes from.
    pub fn notes(&self) -> Vec<String> {
        let list = |names: &[String]| {
            let more = names.len().saturating_sub(8);
            let tail = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            names[..names.len() - more].join(", ") + &tail
        };
        let mut n = vec![format!(
            "NOTICE: goes on from a saved state at {:.6e} s",
            self.time
        )];
        if !self.changed.is_empty() {
            n.push(format!(
                "NOTICE: parts with other values than in the saved state: {} (capacitor voltages and \
                 coil currents go on; what follows is the transient after the change)",
                list(&self.changed)
            ));
        }
        if !self.new_unknowns.is_empty() {
            n.push(format!(
                "NOTICE: not in the saved state, start at 0: {}",
                list(&self.new_unknowns)
            ));
        }
        n
    }
}

/// The word `inject` of a source ([`injected`]), a parameter of its instance.
pub const INJECT: &str = "inject";

/// The circuit as it runs: a source with the word `inject` starts its wave at the save point, and
/// has the wave's first value before it. `None`: no such source.
pub(crate) fn injected(c: &Circuit) -> Result<Option<Circuit>, Decline> {
    // (`steady` finds its time while it runs)
    let at = match (&c.tran_start, &c.tran_save) {
        (Some(s), _) => Some(s.time),
        (None, Some(s)) => s.at,
        _ => None,
    };
    inject_at(c, at)
}

/// The circuit before the save point: its sources with the word `inject` keep their first value.
/// `None`: no such source.
pub fn before_injection(c: &Circuit) -> Result<Option<Circuit>, Decline> {
    inject_at(c, None)
}

fn inject_at(c: &Circuit, at: Option<f64>) -> Result<Option<Circuit>, Decline> {
    let has = |i: &fs_ir::Instance| i.params.iter().any(|p| &*p.key == INJECT);
    if !c.instances.iter().any(has) {
        return Ok(None);
    }
    let mut c = c.clone();
    let tran = (c.analyses.iter()).any(|a| matches!(a, fs_ir::Analysis::Tran { .. }));
    let goes_on = c.tran_start.is_some();
    for (k, i) in c.instances.iter_mut().enumerate() {
        if !has(i) {
            continue;
        }
        i.params.retain(|p| &*p.key != INJECT);
        let Some(src) = i.source.as_mut().filter(|_| tran) else {
            continue;
        };
        let Some(w) = &mut src.wave else {
            continue;
        };
        let bad = |why: &str| {
            Decline::new(
                "lt:tran:inject",
                Some(k as InstId),
                format!("{}: inject {why}", i.name),
            )
        };
        let Some(t0) = at else {
            // before the save point: its first value
            let v = match w.kind {
                WaveKind::Pulse => Waveform::pulse(&w.args, w.ncycles),
                WaveKind::Sin => Waveform::sin(&w.args, w.ncycles),
                WaveKind::Exp => Waveform::exp(&w.args, 1.0),
                WaveKind::Pwl => Waveform::pwl(&w.pwl),
                WaveKind::Sffm => Waveform::sffm(&w.args),
                WaveKind::Tones => Waveform::tones(&w.args),
                WaveKind::File => Waveform::file(w),
                WaveKind::Fra => return Err(bad("is not for the source of .fra")),
            };
            let v = v.map_err(|e| Decline::new(e.key, Some(k as InstId), e.message))?;
            src.dc = Some(v.value(0.0));
            src.wave = None;
            continue;
        };
        w.start_at(t0, goes_on).map_err(bad)?;
    }
    Ok(Some(c))
}

/// Where the memory of every instance lies: slots `(first, count)`, capacitors, inductors,
/// decisions; and whether the instance keeps anything.
struct Places {
    slots: Vec<Vec<(u32, u32)>>,
    flows: Vec<Vec<u32>>,
    dec: Vec<Vec<u32>>,
    charges: Vec<Vec<u32>>,
    kind: Vec<String>,
    /// Hash of the content of every expression.
    exprs: Vec<u64>,
}

fn places(p: &Plan) -> Places {
    let n = p.circuit.instances.len();
    let mut w = Places {
        slots: vec![vec![]; n],
        flows: vec![vec![]; n],
        dec: vec![vec![]; n],
        charges: vec![vec![]; n],
        kind: vec![String::new(); n],
        exprs: vec![],
    };
    for e in &p.circuit.exprs.nodes {
        let mut h = Fnv::new();
        match e {
            ExprNode::Const(x) => h.word(x.to_bits()),
            ExprNode::Leaf(Leaf::V(u)) => text(&mut h, &format!("V {}", p.unk_name[*u as usize])),
            ExprNode::Leaf(Leaf::Branch(u)) => text(&mut h, &p.unk_name[*u as usize]),
            ExprNode::Leaf(Leaf::DeviceCurrent(i)) => {
                text(&mut h, &p.circuit.instances[*i as usize].name);
            }
            ExprNode::Leaf(l) => text(&mut h, &format!("{l:?}")),
            ExprNode::Op(op, a) => {
                text(&mut h, &format!("{op:?}"));
                a.iter().for_each(|&a| h.word(w.exprs[a as usize]));
            }
        }
        w.exprs.push(h.0);
    }
    for g in &p.groups {
        for &i in &g.insts {
            let model = p.circuit.instances[i as usize].model;
            let ty = model.map(|m| p.circuit.models[m as usize].type_name.as_str());
            w.kind[i as usize] = match ty {
                Some(t) => format!("{} {t}", g.kind.key()),
                None => g.kind.key().to_string(),
            };
        }
        for d in &g.log {
            match *d {
                Decl::States(i, n, s) => w.slots[i as usize].push((s, n)),
                Decl::Charge(i, q, _) | Decl::OwnCharge(i, q) => w.charges[i as usize].push(q),
                _ => {}
            }
        }
    }
    // (`cshunt` capacitors have no instance: functions of the solution)
    for (k, &i) in p.caps.inst.iter().enumerate() {
        if let Some(f) = w.flows.get_mut(i as usize) {
            f.push(p.caps.i_base + k as u32);
        }
    }
    for (k, &i) in p.inds.inst.iter().enumerate() {
        w.flows[i as usize].push(p.inds.v_base + k as u32);
    }
    for (d, &i) in p.dec_inst.iter().enumerate() {
        w.dec[i as usize].push(d as u32);
    }
    w
}

fn text(h: &mut Fnv, t: &str) {
    t.bytes().for_each(|b| h.word(u64::from(b)));
}

fn value(h: &mut Fnv, exprs: &[u64], v: &Value) {
    match v {
        Value::Num(x) => h.word(x.to_bits()),
        Value::Str(s) => text(h, s),
        Value::Expr(e) => h.word(exprs[*e as usize]),
        Value::List(l) => l.iter().for_each(|v| value(h, exprs, v)),
        Value::Table(t) => h.f64s(&t.0),
    }
}

/// Its model is fitted to data, and its states belong to that fit.
fn fitted(k: InstKind) -> bool {
    matches!(k, InstKind::SParam | InstKind::LossyLine | InstKind::Ltra)
}

/// Hash of the values of an instance and its model, with the temperature.
fn values(p: &Plan, w: &Places, i: usize) -> u64 {
    let (c, q) = (&p.circuit, &p.circuit.instances[i]);
    let mut h = Fnv::new();
    let model = q.model.iter().flat_map(|&m| &c.models[m as usize].params);
    for v in q.params.iter().chain(model) {
        text(&mut h, &v.key);
        value(&mut h, &w.exprs, &v.value);
    }
    text(&mut h, &format!("{:?}", q.source));
    if let Some(l) = &q.laplace {
        h.word(w.exprs[l.input as usize]);
        text(&mut h, &format!("{:?} {:?} {:?}", l.num, l.den, l.h));
    }
    h.word(q.m.to_bits());
    if !fitted(q.kind) {
        h.word(q.temp.unwrap_or(c.temp).to_bits());
    }
    if let (InstKind::SParam, Some(Value::Num(n))) = (
        q.kind,
        q.params.iter().find(|v| &*v.key == "snp").map(|v| &v.value),
    ) {
        let d = &c.snps[*n as usize].data;
        h.f64s(&d.f);
        d.s.iter().for_each(|s| h.f64s(&[s.0, s.1]));
        d.model.iter().for_each(|&b| h.word(u64::from(b)));
    }
    h.0
}

/// The memory every instance keeps outside its slots.
fn own_words(p: &Plan, b: &Bufs, w: &Places) -> Result<Vec<Option<Vec<u64>>>, String> {
    let name = |i: usize| p.circuit.instances[i].name.to_string();
    let mut words: Vec<Option<Vec<u64>>> = vec![None; w.slots.len()];
    for (gi, g) in &b.groups {
        let r = &p.groups[*gi];
        let first = r.insts.first().map_or(String::new(), |&i| name(i as usize));
        match g.memory() {
            Memory::Nothing if r.insts.iter().any(|&i| !w.slots[i as usize].is_empty()) => {
                return Err(format!(
                    "{first}: the device kind {} has state slots and says it remembers nothing",
                    r.kind.key()
                ));
            }
            Memory::Nothing | Memory::States => {}
            Memory::Own => {
                g.memory_save(&mut |i, m| words[i as usize] = Some(m.0));
                if let Some(&i) = r.insts.iter().find(|&&i| words[i as usize].is_none()) {
                    return Err(format!("{}: gave no memory", name(i as usize)));
                }
            }
            Memory::Refused(why) => {
                return Err(format!("{first}: its state cannot be saved: {why}"));
            }
        }
    }
    Ok(words)
}

/// The state of the accepted point at `t` after a step of the length `step`.
pub(crate) fn take(p: &Plan, b: &Bufs, t: f64, step: f64) -> Result<TranState, String> {
    Ok(between(p, b, t, step, &b.x, 1.0)?.save(p))
}

impl Loaded {
    /// The same with other charges and fluxes added.
    pub fn with(&self, moved: Vec<(u32, f64)>) -> Loaded {
        let mut l = self.clone();
        l.moved = moved;
        l
    }

    /// The changes on their way through the DELAY of a logic part, as times from here on: the place of
    /// each in `words`, the part and the delay.
    pub fn on_way(&self, p: &Plan) -> Vec<([usize; 2], InstId, f64)> {
        let of = |(k, (i, w)): (usize, &(InstId, Vec<u64>))| {
            let inst = &p.circuit.instances[*i as usize];
            let n = match inst.kind {
                InstKind::SxLogic => w.len(),
                _ => 0,
            };
            let delay = fs_dev::params::num(&inst.params, "delay").unwrap_or(0.0);
            // (before them: the output and their number)
            (2..n).map(|j| ([k, j], *i, delay)).collect::<Vec<_>>()
        };
        self.words.iter().enumerate().flat_map(of).collect()
    }

    /// A time of [`Loaded::on_way`]; `None`: there is no such change.
    pub fn way(&self, [k, j]: [usize; 2]) -> Option<f64> {
        self.words.get(k)?.1.get(j).map(|w| f64::from_bits(*w))
    }

    pub fn move_way(&mut self, [k, j]: [usize; 2], by: f64) {
        if let Some(w) = self.words.get_mut(k).and_then(|w| w.1.get_mut(j)) {
            *w = (f64::from_bits(*w) + by).to_bits();
        }
    }

    /// What logic parts, counters, state machines and digital parts hold that is no decision.
    pub fn counts(&self, p: &Plan) -> Vec<f64> {
        let inst = |i: InstId| &p.circuit.instances[i as usize];
        let slots = (p.groups.iter().flat_map(|g| &g.log)).flat_map(|d| match *d {
            Decl::States(i, _, s) => match inst(i).kind {
                InstKind::SxLogic => s..s + 2,
                InstKind::LtMachine => s..s + 1,
                InstKind::LtADevice if crate::steadyjump::counts(inst(i)) => s + 2..s + 3,
                _ => 0..0,
            },
            _ => 0..0,
        });
        let own = [InstKind::SxDigital, InstKind::SxLogic];
        let own = (self.words.iter()).filter(|w| own.contains(&inst(w.0).kind));
        let own = own.flat_map(|w| w.1.iter().map(|x| f64::from_bits(*x)));
        slots.map(|k| self.s0[k as usize]).chain(own).collect()
    }

    /// By the names of the parts and nodes (without what `moved` adds).
    pub fn save(&self, p: &Plan) -> TranState {
        let w = places(p);
        let name = |i: usize| p.circuit.instances[i].name.to_string();
        let mut words: HashMap<InstId, &Vec<u64>> =
            self.words.iter().map(|(i, w)| (*i, w)).collect();
        let s0 = &self.s0;
        let node = |u: u32| p.unk_name[u as usize].to_string();
        let parts = (0..w.slots.len())
            .map(|i| {
                let words = words.remove(&(i as InstId));
                let slots: Vec<f64> = (w.slots[i].iter())
                    .flat_map(|&(s, n)| s0[s as usize..(s + n) as usize].iter().copied())
                    .collect();
                PartState {
                    name: name(i),
                    kind: w.kind[i].clone(),
                    nodes: (p.circuit.instances[i].terminals.iter())
                        .map(|&u| node(u))
                        .collect(),
                    values: values(p, &w, i),
                    keeps: !slots.is_empty()
                        || !w.flows[i].is_empty()
                        || words.is_some_and(|w| !w.is_empty()),
                    slots,
                    flows: w.flows[i].iter().map(|&k| s0[k as usize]).collect(),
                    decisions: (w.dec[i].iter())
                        .map(|&d| (self.bits[d as usize], self.cross[d as usize]))
                        .collect(),
                    words: words.cloned().unwrap_or_default(),
                }
            })
            .collect();
        TranState {
            time: self.time,
            step: self.step,
            scale: p.circuit.tran_scale().unwrap_or((self.time, None)),
            unknowns: (0..p.n_unk).map(|u| (node(u as u32), self.x[u])).collect(),
            parts,
        }
    }
}

/// Fits a saved state to the circuit of `p`. A part with memory that only one of them has, or that
/// is another kind of part or connected elsewhere, is an error: its memory cannot be guessed.
pub(crate) fn resolve(p: &Plan, st: &TranState) -> Result<Loaded, String> {
    let w = places(p);
    let saved: HashMap<&str, f64> = st.unknowns.iter().map(|(n, v)| (n.as_str(), *v)).collect();
    let old: HashMap<&str, &PartState> = st.parts.iter().map(|q| (q.name.as_str(), q)).collect();
    let mut l = Loaded {
        time: st.time,
        step: st.step,
        x: vec![0.0; p.n_unk],
        s0: vec![0.0; p.n_states],
        renew: vec![],
        bits: vec![false; p.n_decisions],
        cross: vec![0.0; p.n_decisions],
        words: vec![],
        moved: vec![],
        changed: vec![],
        new_unknowns: vec![],
    };
    for (u, x) in l.x.iter_mut().enumerate().skip(1) {
        match saved.get(&*p.unk_name[u]) {
            Some(v) => *x = *v,
            None => l.new_unknowns.push(p.unk_name[u].to_string()),
        }
    }
    let mut misfits = vec![];
    for (i, inst) in p.circuit.instances.iter().enumerate() {
        let keeps = !w.slots[i].is_empty() || !w.flows[i].is_empty();
        let Some(q) = old.get(&*inst.name) else {
            if keeps {
                misfits.push(format!("{} is new", inst.name));
            } else {
                l.changed.push(format!("{} (new)", inst.name));
            }
            continue;
        };
        let count: u32 = w.slots[i].iter().map(|s| s.1).sum();
        let nodes = inst.terminals.iter().map(|&u| &*p.unk_name[u as usize]);
        if q.kind != w.kind[i] {
            let cap = |k: &str| matches!(k, "lt:elem:C" | "lt:elem:C:rser");
            misfits.push(if cap(&q.kind) && cap(&w.kind[i]) {
                format!(
                    "{} has a series resistance in one of the two circuits only (give Rser= a \
                     small value instead of 0)",
                    inst.name
                )
            } else {
                format!("{} was another kind of part", inst.name)
            });
            continue;
        }
        if !nodes.eq(q.nodes.iter().map(String::as_str)) {
            misfits.push(format!("{} was connected to other nodes", inst.name));
            continue;
        }
        let changed = q.values != values(p, &w, i);
        if changed && fitted(inst.kind) {
            misfits.push(format!(
                "{} has other data (its states belong to the model fitted to the old ones)",
                inst.name
            ));
            continue;
        }
        if q.slots.len() != count as usize
            || q.flows.len() != w.flows[i].len()
            || q.decisions.len() != w.dec[i].len()
        {
            misfits.push(format!("{} keeps another number of values", inst.name));
            continue;
        }
        let mut v = q.slots.iter();
        for &(s, n) in &w.slots[i] {
            for (to, x) in l.s0[s as usize..(s + n) as usize].iter_mut().zip(&mut v) {
                *to = *x;
            }
        }
        for (&k, x) in w.flows[i].iter().zip(&q.flows) {
            l.s0[k as usize] = *x;
        }
        for (&d, x) in w.dec[i].iter().zip(&q.decisions) {
            (l.bits[d as usize], l.cross[d as usize]) = *x;
        }
        if changed {
            l.changed.push(inst.name.to_string());
            l.renew.extend(&w.charges[i]);
        }
        l.words.push((i as InstId, q.words.clone()));
    }
    let now: std::collections::HashSet<&str> =
        p.circuit.instances.iter().map(|i| &*i.name).collect();
    for q in st.parts.iter().filter(|q| !now.contains(q.name.as_str())) {
        if q.keeps {
            misfits.push(format!("{} is missing", q.name));
        } else {
            l.changed.push(format!("{} (missing)", q.name));
        }
    }
    if misfits.is_empty() {
        return Ok(l);
    }
    let more = misfits.len().saturating_sub(8);
    misfits.truncate(8);
    Err(format!(
        "the saved state does not fit this circuit: {}{}",
        misfits.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        }
    ))
}

/// State slots that are quantities of the circuit (charges, fluxes, currents, a semiconductor's
/// voltages), so that a weighted sum of them has a meaning. The other ones are flags, counts,
/// times, the history of a core.
fn sums(p: &Plan) -> Vec<bool> {
    let mut on = vec![false; p.n_states];
    for (base, n) in [
        (p.caps.q_base, p.caps.c.len()),
        (p.caps.i_base, p.caps.c.len()),
        (p.inds.phi_base, p.inds.l.len()),
        (p.inds.v_base, p.inds.l.len()),
    ] {
        on[base as usize..base as usize + n].fill(true);
    }
    for g in &p.groups {
        let k = g.kind.key();
        let all = k.starts_with("lt:elem:B")
            || (k.starts_with("lt:model:") && !["lt:model:SW", "lt:model:D:ideal"].contains(&k));
        for d in &g.log {
            match *d {
                Decl::States(_, n, s) if all => on[s as usize..(s + n) as usize].fill(true),
                Decl::Charge(_, q, i) => (on[q as usize], on[i as usize]) = (true, true),
                Decl::OwnCharge(_, q) => on[q as usize] = true,
                _ => {}
            }
        }
    }
    on
}

/// The state between the last accepted point, at `t` after `step`, and the one before it, whose
/// solution was `back`: `f` (up to 1) of the way.
pub(crate) fn between(
    p: &Plan,
    b: &Bufs,
    t: f64,
    step: f64,
    back: &[f64],
    f: f64,
) -> Result<Loaded, String> {
    let words = own_words(p, b, &places(p))?;
    let on = sums(p);
    let at = |b: f64, a: f64| if f < 1.0 { a + (b - a) * f } else { b };
    let mut l = Loaded {
        time: if f < 1.0 { t - step * (1.0 - f) } else { t },
        step,
        x: b.x.iter().zip(back).map(|(b, a)| at(*b, *a)).collect(),
        s0: (b.st[0].iter().zip(&b.st[1]).zip(&on))
            .map(|((b, a), on)| if *on { at(*b, *a) } else { *b })
            .collect(),
        renew: vec![],
        bits: b.dec_bits.clone(),
        cross: b.dec_cross.clone(),
        words: (words.into_iter().enumerate())
            .filter_map(|(i, w)| Some((i as InstId, w?)))
            .collect(),
        moved: vec![],
        changed: vec![],
        new_unknowns: vec![],
    };
    // (the parts count from the point accepted last)
    for (at, ..) in l.on_way(p) {
        l.move_way(at, t - l.time);
    }
    Ok(l)
}

/// The weighted sum of states of one plan, at the time of the last one; the weights add up to 1.
/// What is no quantity of the circuit is that of the last state; the charges of nonlinear parts
/// are formed again from the voltages.
pub(crate) fn sum(p: &Plan, st: &[&Loaded], weights: &[f64]) -> Result<Loaded, String> {
    let last = st.last().ok_or("no states")?;
    for g in &p.groups {
        for d in &g.log {
            let Decl::States(i, _, s) = *d else { continue };
            let inst = &p.circuit.instances[i as usize];
            // (the state of a machine is its slot 0, the count of a counter slot 2)
            let s = s as usize
                + if inst.kind == InstKind::LtMachine {
                    0
                } else {
                    2
                };
            if crate::steadyjump::counts(inst) && st.iter().any(|q| q.s0[s] != last.s0[s]) {
                return Err(format!("{} counts on from period to period", inst.name));
            }
        }
    }
    let of =
        |v: &dyn Fn(&Loaded) -> f64| (st.iter().zip(weights)).fold(0.0, |s, (q, w)| s + w * v(q));
    let mut l = Loaded::clone(last);
    let hot = crate::heat::nodes(p);
    for (k, x) in l.x.iter_mut().enumerate() {
        if !hot.contains(&(k as u32)) {
            *x = of(&|q| q.x[k]);
        }
    }
    for (k, on) in sums(p).into_iter().enumerate() {
        if on {
            l.s0[k] = of(&|q| q.s0[k]);
        }
    }
    renew(p, &mut l);
    Ok(l)
}

/// The charges of nonlinear parts are formed again from the solution.
pub(crate) fn renew(p: &Plan, l: &mut Loaded) {
    l.renew = places(p).charges.concat();
}

/// Puts the state into a fresh engine: the phase of the transient has begun, no load has run. The
/// linear charges and fluxes are the caller's (`Engine::lin_init`, before this).
pub(crate) fn put(p: &Plan, b: &mut Bufs, l: &Loaded) -> Result<(), String> {
    b.dec_bits.copy_from_slice(&l.bits);
    b.dec_cross.copy_from_slice(&l.cross);
    let q = p.caps.q_base as usize..p.caps.q_base as usize + p.caps.c.len();
    let phi = p.inds.phi_base as usize..p.inds.phi_base as usize + p.inds.l.len();
    for (k, (to, v)) in b.st[0].iter_mut().zip(&l.s0).enumerate() {
        if !q.contains(&k) && !phi.contains(&k) {
            *to = *v;
        }
    }
    if p.inds.any_ic_frac {
        // the hold of the operating point is over: the flux of the current itself
        for (k, s) in phi.enumerate() {
            b.st[0][s] = crate::t0::flux(p, &b.x, k);
        }
    }
    for &(k, d) in &l.moved {
        b.st[0][k as usize] += d;
    }
    let mut words: HashMap<InstId, &[u64]> = l.words.iter().map(|(i, w)| (*i, &w[..])).collect();
    for (_, g) in &mut b.groups {
        if g.memory() != Memory::Own {
            continue;
        }
        let (mut insts, mut own) = (vec![], vec![]);
        g.memory_save(&mut |i, w| {
            insts.push(i);
            if !w.0.is_empty() {
                own.push(i);
            }
        });
        for i in insts {
            let name = &p.circuit.instances[i as usize].name;
            match words.remove(&i) {
                Some(w) => g
                    .memory_load(i, l.time, &mut Unpack::new(w), &mut b.st[0])
                    .map_err(|e| format!("the saved state does not fit {name}: {e}"))?,
                None if own.contains(&i) => {
                    return Err(format!(
                        "the saved state does not fit this circuit: {name} is new"
                    ));
                }
                None => {}
            }
        }
    }
    let [s0, hist @ ..] = &mut b.st;
    hist.iter_mut().for_each(|h| h.copy_from_slice(s0));
    Ok(())
}

/// After the load at the saved solution: the states as they were, with the new charges of changed
/// parts, as every point of the history.
pub(crate) fn loaded(b: &mut Bufs, l: &Loaded) {
    let [s0, hist @ ..] = &mut b.st;
    for &k in &l.renew {
        hist[0][k as usize] = s0[k as usize];
    }
    s0.copy_from_slice(&hist[0]);
    hist[1].copy_from_slice(s0);
    hist[2].copy_from_slice(s0);
    b.dec_bits.copy_from_slice(&l.bits);
    b.dec_cross.copy_from_slice(&l.cross);
}
