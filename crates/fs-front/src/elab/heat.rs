//! `.heat PART foster=|cauer=|rth= [sink= [csink=]] [case=NODE] [amb=] [tjmax=]`: the
//! thermal network of a part as synthetic elements, 1 V = 1 degree, 1 A = 1 W, 1 F = 1 J/K. The
//! power of the part comes from its device group (fs-dev `hot.rs`).
//!
//! The capacitors lead to the ambient node, not to ground: with `uic` the part starts at ambient
//! temperature, and the error control sees the rise and not 25 degrees on top of it.

use fs_ir::InstKind::*;
use fs_ir::heat::{Heat, STAGES, ladder};
use fs_ir::{
    Analysis, Circuit, ExprId, ExprNode, InstId, InstKind, Leaf, Op, Param, Source, SrcLoc, Value,
};

use super::{Elab, HashMap, LErr, err, lt_hier_node};
use crate::lex::{kv, split_tokens, split_top};
use crate::pool::Pool;

/// What has a model with a temperature.
const HOT: [InstKind; 12] = [
    Resistor, Diode, IdealDiode, Bjt, Jfet, Vdmos, Mos1, Mos2, Mos3, Bsim3, Bsim4, Igbt,
];

/// `rth=` with `steady`: the time constant that holds the temperature, in units of tstop.
const HOLD: f64 = 1e6;

fn bad(m: impl Into<String>) -> LErr {
    err("syntax:heat", format!(".heat: {}", m.into()))
}

/// One `.heat` card.
pub(super) fn card(e: &mut Elab, rest: &str, loc: SrcLoc, c: &mut Circuit) -> Result<(), LErr> {
    let toks = split_tokens(rest);
    let Some((raw, words)) = toks.split_first() else {
        return Err(bad(
            "which part? as `.heat M1 foster=0.1,1m,0.3,20m sink=2`",
        ));
    };
    let mut part = lt_hier_node(&raw.to_lowercase());
    if !e.inst_ix.contains_key(part.as_str())
        && let Some(full) = e.section_name(&part)
    {
        part = full;
    }
    let shown = raw.to_uppercase();
    let id = e.inst_ix.get(part.as_str()).copied();
    let head = format!("{part}.");
    let inside: Vec<InstId> = match id {
        Some(_) => Vec::new(),
        None => (0..e.insts.len() as InstId)
            .filter(|&i| e.insts[i as usize].name.starts_with(&head))
            .collect(),
    };
    // (nor may one be inside the other)
    if c.heats.iter().any(|h| {
        let other = e.nodes[h.tj as usize].0.trim_end_matches(":tj");
        other == part || other.starts_with(&head) || part.starts_with(&format!("{other}."))
    }) {
        return Err(bad(format!("{shown} has a .heat card already")));
    }
    // m equal parts, each with the network of the card, on one sink
    let mut m = 1.0;
    if let Some(id) = id {
        let inst = &e.insts[id as usize];
        if !HOT.contains(&inst.kind) {
            let which = "only R, D, Q, J, M, Z and X parts can be heated";
            return Err(err(
                "fs:heat:kind",
                format!(".heat {shown}: {which}, and an R whose value is a number"),
            ));
        }
        if inst.temp.is_some() {
            let why = "the part has temp= on its line: it has one temperature or the other";
            return Err(bad(format!("{shown}: {why}")));
        }
        m = inst.m;
    } else if inside.is_empty() {
        // (a part that was refused has its own message)
        if e.failed_elems.contains(&part) {
            return Ok(());
        }
        return Err(bad(format!("there is no part {shown}")));
    }
    let mut h = Heat {
        part: shown.clone(),
        insts: id.into_iter().collect(),
        pins: id.is_none(),
        tj: 0,
        tc: 0,
        cold: Vec::new(),
        amb: e.temp,
        tjmax: 175.0,
        stages: Vec::new(),
        m,
        sink: Some(0.0),
        hold: 0.0,
        loc: Some(loc),
    };
    let (mut given, mut csink, mut case) = (None, 0.0, None);
    for t in words {
        let Some((key, v)) = kv(t).map(|(k, v)| (k.to_ascii_lowercase(), v)) else {
            return Err(bad(format!("unknown word {t}")));
        };
        if key == "case" {
            case = Some(lt_hier_node(&v.to_lowercase()));
            continue;
        }
        let vals = (split_top(v, ',').iter())
            .map(|v| e.eval_num_pub(v))
            .collect::<Result<Vec<f64>, _>>()?;
        let one = || match vals[..] {
            [v] if v.is_finite() => Ok(v),
            _ => Err(bad(format!("{t}: one number"))),
        };
        let above = |v: f64| {
            if v > 0.0 {
                Ok(v)
            } else {
                Err(bad(format!("{t}: above 0")))
            }
        };
        match key.as_str() {
            "foster" | "cauer" | "rth" => {
                if let Some(old) = given.replace(key.clone()) {
                    return Err(bad(format!("{old}= and {key}=: only one of them")));
                }
                let pairs: Vec<(f64, f64)> = match vals.as_chunks::<2>() {
                    _ if key == "rth" => vec![(above(one()?)?, 0.0)],
                    (p, []) if (1..=STAGES).contains(&p.len()) => {
                        p.iter().map(|p| (p[0], p[1])).collect()
                    }
                    _ => {
                        let what = if key == "foster" {
                            "R1,tau1,R2,tau2"
                        } else {
                            "R1,C1,R2,C2"
                        };
                        return Err(bad(format!(
                            "{key}= takes pairs {what},... from 1 to {STAGES} of them"
                        )));
                    }
                };
                for p in &pairs {
                    if key != "rth" && !(p.0 > 0.0 && p.1 > 0.0 && p.0 * p.1 < f64::INFINITY) {
                        return Err(bad(format!("{t}: every value must be above 0")));
                    }
                }
                h.stages = if key == "foster" {
                    ladder(&pairs).ok_or_else(|| {
                        bad(format!(
                            "{t}: two time constants are very close, make them one"
                        ))
                    })?
                } else {
                    pairs
                };
            }
            "sink" => h.sink = Some(above(one()?)?),
            "csink" => csink = above(one()?)?,
            "amb" => h.amb = one()?,
            "tjmax" => h.tjmax = one()?,
            _ => return Err(bad(format!("unknown word {t}"))),
        }
    }
    if h.stages.is_empty() {
        return Err(bad(format!("{shown} needs foster=, cauer= or rth=")));
    }
    let own = h.sink.is_some_and(|r| r > 0.0);
    if case.is_some() && (own || csink > 0.0) {
        return Err(bad("case=NODE takes the place of sink= and csink="));
    }
    if csink > 0.0 && !own {
        return Err(bad("csink= needs sink="));
    }
    if h.amb >= h.tjmax {
        return Err(bad(format!("amb={} is not below tjmax={}", h.amb, h.tjmax)));
    }
    if case.is_some() {
        h.sink = None;
    }
    e.term_pending.clear();
    let held = !own && case.is_none();
    h.tj = heat_node(e, &part, "tj")?;
    h.tc = match &case {
        Some(n) if n == "0" || !e.node_ix.contains_key(n.as_str()) => {
            return Err(bad(format!(
                "case={n}: there is no such node in the circuit"
            )));
        }
        // (a name of its own for the case of every part)
        Some(n) => {
            let (hs, tc) = (e.node_ix[n.as_str()], heat_node(e, &part, "tc")?);
            source(e, format!("{part}#tc"), [tc, hs], 0.0, loc)?;
            tc
        }
        None => heat_node(e, &part, "tc")?,
    };
    let amb = if held {
        h.tc
    } else {
        e.internal(&format!("{part}#amb"))
    };
    source(e, format!("{part}#amb"), [amb, 0], h.amb, loc)?;
    h.cold = vec![amb];
    let mut at = h.tj;
    for (k, &(r, cap)) in h.stages.iter().enumerate() {
        let (r, cap, k1) = (Value::Num(r / m), cap * m, k + 1);
        if cap > 0.0 {
            e.synth(
                &part,
                &format!("cth{k1}"),
                Capacitor,
                at,
                amb,
                Value::Num(cap),
                loc,
            )?;
        }
        let to = if k1 == h.stages.len() {
            h.tc
        } else {
            e.internal(&format!("{part}#t{k1}"))
        };
        e.synth(&part, &format!("rth{k1}"), Resistor, at, to, r, loc)?;
        h.cold.push(at);
        at = to;
    }
    if own {
        h.cold.push(h.tc);
        let r = h.sink.unwrap_or(0.0);
        e.synth(&part, "rsink", Resistor, h.tc, amb, Value::Num(r), loc)?;
        if csink > 0.0 {
            e.synth(&part, "csink", Capacitor, h.tc, amb, Value::Num(csink), loc)?;
        }
    }
    if h.pins {
        x_part(e, &mut h, &part, &inside, loc)?;
    }
    c.heats.push(h);
    Ok(())
}

/// A constant voltage source of the network.
fn source(e: &mut Elab, name: String, at: [u32; 2], dc: f64, loc: SrcLoc) -> Result<(), LErr> {
    let mut v = e.inst(name, Vsource, at.to_vec(), loc);
    v.flags.synthetic = true;
    v.source = Some(Source {
        dc: Some(dc),
        ac: None,
        wave: None,
    });
    e.push(v).map(|_| ())
}

/// The node `m1:tj`. An expression that reads it wrote the name as LTspice reads it (`xm1.tj`).
fn heat_node(e: &mut Elab, part: &str, what: &str) -> Result<u32, LErr> {
    let name = format!("{part}:{what}");
    let id = match e.node_ix.get(&lt_hier_node(&name)) {
        Some(&i) => {
            if e.insts.iter().any(|x| x.terminals.contains(&i)) {
                return Err(bad(format!("the circuit has a node V({name}) of its own")));
            }
            e.nodes[i as usize].0.clone_from(&name);
            i
        }
        None => e.node_id(&name, false),
    };
    Ok(id)
}

/// What a deck with `.heat` cannot do yet, by name.
pub(super) fn check(e: &mut Elab, c: &mut Circuit) {
    let Some(loc) = c.heats.first().map(|h| h.loc) else {
        return;
    };
    let mut flat = c.heats.iter_mut().filter(|h| h.stages[0].1 == 0.0);
    let what = match c.analyses.first() {
        _ if !c.fras.is_empty() => ".fra",
        Some(Analysis::Ac { .. }) => ".ac",
        Some(Analysis::Noise { .. }) => ".noise",
        Some(Analysis::Hb { .. }) => ".hb",
        Some(Analysis::Tf { .. }) => ".tf",
        Some(Analysis::Tran { steady, tstop, .. }) if !steady.is_off() => {
            for h in flat {
                h.hold = HOLD * tstop / h.stages[0].0;
                let Some(loc) = h.loc else { continue };
                let r = |x: &&fs_ir::Instance| x.terminals.first() == Some(&h.tj);
                let part = (e.insts.iter().filter(r)).find_map(|x| x.name.strip_suffix("#rth1"));
                let Some(part) = part.map(str::to_string) else {
                    continue;
                };
                let amb = e.inst_ix[format!("{part}#amb").as_str()];
                let amb = e.insts[amb as usize].terminals[0];
                let c = Value::Num(h.hold);
                if let Err(x) = e.synth(&part, "hold", InstKind::Capacitor, h.tj, amb, c, loc) {
                    e.report(x, h.loc);
                }
            }
            return;
        }
        Some(Analysis::Tran { .. }) => {
            if let Some(h) = flat.next() {
                let why = "rth= says nothing about time: .tran needs foster= or cauer=, or steady";
                e.report(bad(format!("{}: {why}", h.part)), h.loc);
            }
            return;
        }
        _ => return,
    };
    e.report(
        err(
            "fs:heat:analysis",
            format!(".heat: not possible with {what}"),
        ),
        loc,
    );
}

/// `.heat X1 ...`: everything inside the subcircuit is at the one temperature. Its transistors, diodes and
/// resistors are heated as single parts are, `temp` in its expressions is the junction, and its loss
/// is what flows in over the pins: a 0 V source at every node that leads out, and a source
/// `sum V(pin) I(pin)` into the junction. (A way to ground inside needs none: V = 0.)
fn x_part(
    e: &mut Elab,
    h: &mut Heat,
    part: &str,
    inside: &[InstId],
    loc: SrcLoc,
) -> Result<(), LErr> {
    let head = format!("{part}.");
    let cannot = |why: String| err("fs:heat:kind", format!(".heat {}: {why}", h.part));
    if e.temp_read.iter().any(|p| p.starts_with(&head)) {
        return Err(cannot(
            "a value inside it is computed from temp before the run (a .param, or the value of a C \
             or L): it cannot follow the junction. The expression of a B, E, G or R can"
                .into(),
        ));
    }
    let own = |p: &str| {
        matches!(
            p,
            "tj" | "tjunc" | "tjunction" | "t_j" | "tc" | "tcase" | "t_c"
        )
    };
    if let Some(p) = e.x_ports.iter().find(|p| p.0 == part && own(&p.1)) {
        return Err(cannot(format!(
            "it has a pin {} and heats itself: connect its thermal pins to R, C and V for the \
             cooling instead",
            p.1
        )));
    }
    let (mut memo, mut knows) = (HashMap::default(), false);
    for &i in inside {
        let x = &e.insts[i as usize];
        if x.temp.is_some() {
            return Err(cannot(format!("{} inside has temp= of its own", x.name)));
        }
        if matches!(x.kind, Va | Ibis | LtMachine | LtADevice) {
            return Err(cannot(format!("{} inside cannot be heated", x.name)));
        }
        let hot = HOT.contains(&x.kind)
            && (x.kind != Resistor
                || x.model.is_some()
                || x.params.iter().any(|p| p.key.starts_with("tc")));
        if hot {
            h.insts.push(i);
        }
        knows |= hot;
        let behavioral = matches!(x.kind, BehavioralV | BehavioralI | BehavioralR);
        let name = x.name.clone();
        let fixed = || cannot(format!("temp in the expression of {name} inside"));
        let input = x.laplace.as_ref().map(|l| l.input);
        if input.is_some_and(|id| at_junction(&mut e.pool, id, h.tj, &mut memo) != id) {
            return Err(fixed());
        }
        for k in 0..x.params.len() {
            let Value::Expr(id) = e.insts[i as usize].params[k].value else {
                continue;
            };
            let new = at_junction(&mut e.pool, id, h.tj, &mut memo);
            if new != id {
                if !behavioral {
                    return Err(fixed());
                }
                knows = true;
                e.insts[i as usize].params[k].value = Value::Expr(new);
            }
        }
    }
    if !knows {
        return Err(cannot(
            "nothing inside it depends on the temperature".into(),
        ));
    }
    // The ports follow (`Ix`): one of this part or of a block inside it ends at the new node; one of
    // a block around it gets the source in place of what moved. Ports of such a block that are tied
    // together have a source each.
    let mut ports: HashMap<(InstId, u32), (Vec<usize>, Vec<usize>)> = HashMap::default();
    for (k, terms) in e.port_terms.iter().enumerate() {
        let path = &e.x_ports[k].0;
        let around = path != part && !path.starts_with(&head);
        for &at in terms {
            let of = ports.entry(at).or_default();
            (if around { &mut of.1 } else { &mut of.0 }).push(k);
        }
    }
    let mut pins: Vec<(u32, Vec<usize>, u32)> = Vec::new();
    let mut loss = e.pool.konst(0.0);
    for &i in inside {
        for t in 0..e.insts[i as usize].terminals.len() {
            let n = e.insts[i as usize].terminals[t];
            if n == 0 || e.nodes[n as usize].0.starts_with(&head) {
                continue;
            }
            let (own, around) = ports.remove(&(i, t as u32)).unwrap_or_default();
            let to = match pins.iter().find(|p| p.0 == n && p.1 == around) {
                Some(p) => p.2,
                None => {
                    let k = pins.len() + 1;
                    let to = e.internal(&format!("{part}#p{k}"));
                    let mut v = e.inst(format!("{part}#p{k}"), Vsource, vec![n, to], loc);
                    v.flags.synthetic = true;
                    v.flags.sensed_i = true;
                    v.source = Some(Source {
                        dc: Some(0.0),
                        ac: None,
                        wave: None,
                    });
                    let name = v.name.to_string();
                    let v = e.push(v)?;
                    for &k in &around {
                        e.port_terms[k].push((v, 0));
                    }
                    let p = (e.pool.leaf(Leaf::V(n)), e.current_ref(0, &name, loc, None));
                    let p = e.pool.op(Op::Mul, vec![p.0, p.1], true);
                    loss = e.pool.op(Op::Add, vec![loss, p], true);
                    pins.push((n, around, to));
                    to
                }
            };
            for k in own {
                e.x_ports[k].2 = e.nodes[to as usize].0.clone();
            }
            e.insts[i as usize].terminals[t] = to;
        }
    }
    let mut b = e.inst(format!("{part}#loss"), BehavioralI, vec![0, h.tj], loc);
    b.flags.synthetic = true;
    b.params.push(Param {
        key: "i".into(),
        value: Value::Expr(loss),
    });
    e.push(b)?;
    Ok(())
}

/// The expression with `temp` read from the node `tj`.
fn at_junction(p: &mut Pool, id: ExprId, tj: u32, memo: &mut HashMap<ExprId, ExprId>) -> ExprId {
    if let Some(&r) = memo.get(&id) {
        return r;
    }
    let r = match p.pool.get(id).clone() {
        ExprNode::Leaf(Leaf::Temp) => p.leaf(Leaf::V(tj)),
        ExprNode::Op(op, a) => {
            let b: Vec<_> = a.iter().map(|&i| at_junction(p, i, tj, memo)).collect();
            if a == b { id } else { p.op(op, b, true) }
        }
        _ => id,
    };
    memo.insert(id, r);
    r
}
