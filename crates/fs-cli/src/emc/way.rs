//! For [`super::cause`]: over which parts the disturbance gets to the part that reacts, and what other
//! values of these parts do.
//!
//! The current of the disturbance is that of the failing run less that of the board without it. At the
//! moment when most of it enters the node, it is followed from part to part, always through the one that
//! carries most. That a part is the way, and what a value does, is shown by runs of the board as it is,
//! without the twin.

use super::cause::Case;
use super::explain::{Ask, has_value, label, listed};
use super::network::outer;
use super::run::share;
use crate::engine::Mode;
use crate::study::{RunSpec, StudyOptions, many};
use crate::tol::run::Failure;
use fs_front::vary::{Catalog, Op, Override};
use fs_ir::SaveItem;
use std::collections::{BTreeMap, BTreeSet};

/// Parts of a way, at most.
const LONG: usize = 12;
/// Parts that are run again with twice their value when nobody names them.
const PARTS: usize = 6;

/// The extra current into a part at a node.
type Flows = BTreeMap<(String, u32), Vec<f64>>;

/// Follows the current at row `i` out of `node` (`sign` 1) or back to where it comes from (-1): part,
/// current, the node behind it.
fn follow(
    all: &Flows,
    i: usize,
    mut node: u32,
    sign: f64,
    outside: &dyn Fn(u32) -> bool,
) -> Vec<(String, f64, u32)> {
    let mut way: Vec<(String, f64, u32)> = Vec::new();
    let largest = |of: &dyn Fn(&str, u32) -> bool, sign: f64| {
        (all.iter().filter(|x| of(&x.0.0, x.0.1)))
            .map(|(k, y)| (k.clone(), sign * y[i]))
            .filter(|x| x.1 > 0.0)
            .reduce(|a, b| if b.1 > a.1 { b } else { a })
    };
    while way.len() < LONG && !outside(node) {
        let new = |part: &str, n: u32| n == node && !way.iter().any(|w| w.0 == part);
        let Some(((part, _), amps)) = largest(&new, sign) else {
            break;
        };
        let behind = |p: &str, n: u32| p == part && n != node && !way.iter().any(|w| w.2 == n);
        let Some(((_, next), _)) = largest(&behind, -sign) else {
            break;
        };
        way.push((part, amps, next));
        node = next;
    }
    way
}

/// The lines of the answer: the way to one of `nodes` up to the time `until`, the run without its last
/// part, and those with twice a value.
pub(super) fn lines(
    c: &Case<'_>,
    so: &StudyOptions,
    ask: &Ask,
    catalog: &Catalog,
    (nodes, until): (&[u32], f64),
) -> Result<Vec<String>, Failure> {
    let none = |m: String| Ok(vec![format!("way           not found: {m}")]);
    let pins = c.twin.pins();
    let insts: BTreeSet<u32> = pins.iter().map(|p| p.0).collect();
    let items = insts.into_iter().map(SaveItem::I);
    let items: Vec<SaveItem> = items.chain(nodes.iter().map(|n| SaveItem::V(*n))).collect();
    let how = (Mode::Run, c.spec, &c.caches);
    let free = c.twin.parts.iter().map(|_| (None, false));
    let (shadows, held): (Vec<_>, Vec<_>) = free.unzip();
    let g = match c.twin.run((&shadows, &held), &items, how, u64::MAX) {
        Ok(g) => g,
        Err(m) => return none(m),
    };
    let mut all = Flows::new();
    for (_, name, node, column, sign) in &pins {
        let Some([b, q]) = g.column(column) else {
            return none(format!("{column} is not in the results"));
        };
        let sum = (all.entry((outer(name).unwrap_or(name).into(), *node)))
            .or_insert_with(|| vec![0.0; b.len()]);
        sum.iter_mut()
            .zip(b.iter().zip(q))
            .for_each(|(s, (b, q))| *s += sign * (b - q));
    }
    let rows = g.t.partition_point(|t| *t < c.start)..g.t.partition_point(|t| *t <= until);
    // the node that moves most, and the moment when most flows into it
    let most = |n: u32, f: &dyn Fn(usize) -> f64| {
        rows.clone()
            .map(|i| (f(i), i, n))
            .reduce(|a, b| if b.0 > a.0 { b } else { a })
    };
    let largest = |a: (f64, usize, u32), b: (f64, usize, u32)| if b.0 > a.0 { b } else { a };
    let moved = (nodes.iter()).filter_map(|n| {
        let [b, q] = g.node(*n)?;
        most(*n, &|i| (b[i] - q[i]).abs())
    });
    let Some((_, _, node)) = moved.reduce(largest) else {
        return none("no voltage changes before it".into());
    };
    let at: Vec<&Vec<f64>> = all.iter().filter(|x| x.0.1 == node).map(|x| x.1).collect();
    let into = |i: usize| at.iter().map(|y| fs_spec::fmax(-y[i], 0.0)).sum::<f64>();
    let Some((_, i, _)) = most(node, &into) else {
        return none("nothing flows".into());
    };
    let name = |n: u32| match n {
        0 => "ground".to_string(),
        n => c.twin.node(n),
    };
    let outside = |n: u32| n == 0 || name(n).to_ascii_lowercase().starts_with("emc_");
    let place = |n: u32| {
        if outside(n) && n != 0 {
            "outside".into()
        } else {
            name(n)
        }
    };
    let known = |part: &str| label(c.p, part).unwrap_or_else(|| "test network".into());
    let from = follow(&all, i, node, -1.0, &outside);
    let to = follow(&all, i, node, 1.0, &outside);
    let hop =
        |h: &(String, f64, u32)| format!("{} {}", known(&h.0), super::cause::number(h.1, "A", 0.0));
    let mut way: Vec<String> = from
        .iter()
        .rev()
        .flat_map(|h| [place(h.2), hop(h)])
        .collect();
    way.push(place(node));
    way.extend(to.iter().flat_map(|h| [hop(h), place(h.2)]));
    let comes = [&from, &to]
        .into_iter()
        .find(|w| w.last().is_some_and(|h| h.2 != 0 && outside(h.2)));
    let way = way.join(" > ");
    let mut out = vec![match comes {
        Some(_) => format!("way           {way}"),
        // what a coil or a capacitor of the board still holds
        None => format!("way           not found: the largest current comes from the board: {way}"),
    }];

    // from here on the board as it is
    let study = c.p.study(c.run.unit, so)?;
    let columns = c.pass.signal.columns();
    let again = |part: &str, factor: f64| -> Result<(bool, f64), String> {
        let run = |k: usize| {
            let mut overrides = c.set[k].clone();
            overrides.push(Override {
                target: part.into(),
                op: Op::Scale(factor),
            });
            let spec = RunSpec {
                index: 0,
                overrides,
                point: None,
            };
            (study.waves(&spec, &columns)).map_err(|e| format!("does not run: {}", e.message()))
        };
        let w = [run(0)?, run(1)?];
        let cols = [0, 1].map(|k| {
            let of = &w[k].1;
            move |n: &str| of.iter().find(|c| c.0 == n).map(|c| c.1.clone())
        });
        let quiet: (&[f64], _) = (&w[1].0, &cols[1] as _);
        if !c.judge([quiet, quiet], true, None)?.0 {
            return Err("the board fails without the disturbance".into());
        }
        c.judge([(&w[0].0, &cols[0]), quiet], false, None)
    };
    let says = |r: Result<(bool, f64), String>| match r {
        Ok((ok, v)) => format!("{}, {}", c.value(v), if ok { "passes" } else { "fails" }),
        Err(m) => m,
    };
    // a capacitor of nearly nothing, a resistor or a coil of nearly everything is not there
    if let Some((part, ..)) = comes
        .and_then(|w| w.first())
        .filter(|h| has_value(catalog, &h.0))
    {
        let factor = if part.starts_with('c') { 1e-9 } else { 1e9 };
        let r = says(again(part, factor));
        out.push(format!("              without {}: {r}", known(part)));
    }
    let twice: Vec<(String, String)> = match &ask.parts {
        Some(l) => listed(c.p, catalog, l)?,
        None => {
            let own = from.iter().chain(&to).map(|h| &h.0);
            let near = all.keys().filter(|k| k.1 == node).map(|k| &k.0);
            let mut l: Vec<(String, String)> = Vec::new();
            for n in own.chain(near).filter(|n| has_value(catalog, n)) {
                if let Some(shown) = label(c.p, n).filter(|_| !l.iter().any(|x| x.1 == *n)) {
                    l.push((shown, n.clone()));
                }
            }
            l.truncate(PARTS);
            l
        }
    };
    let runs = many::each(twice.len(), share(so, None), |k| {
        Ok::<_, Failure>(again(&twice[k].1, 2.0))
    })?;
    if !twice.is_empty() {
        out.push("part x 2, run again:".into());
    }
    for ((shown, _), r) in twice.iter().zip(runs) {
        out.push(format!("  {shown:<12}{}", says(r)));
    }
    Ok(out)
}
