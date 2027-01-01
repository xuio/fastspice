//! The columns that make up the power into an element: `P(R1)` of `.print hb` and `.meas hb`.

use std::collections::{HashMap, HashSet};

use fs_ir::{Analysis, Circuit, InstKind};

use crate::plan::{ColNames, beside, carries, into_first, terminal_names};

/// The power into an element is the sum of `sign * V * I` over these terminals: voltage column,
/// current column, sign (all columns in lower case).
pub type PowerTerms = Vec<(String, String, f64)>;

/// An element: its index and what is known of each terminal.
pub(crate) struct Element {
    pub inst: usize,
    /// Voltage column (`None`: the reference node), current column, sign (0: no current), in the
    /// order of the terminals, all in lower case.
    pub ends: Vec<End>,
    /// The same of the parallel parasitics that its own current leaves out, two each, the first
    /// pin's end first; of a lossy line the way back through its two references.
    pub more: Vec<End>,
}

type End = (Option<String>, String, f64);

/// The elements whose terminal currents are columns.
pub(crate) fn elements(c: &Circuit) -> Vec<Element> {
    let names = ColNames::new(c);
    let mut out = Vec::new();
    // An element with a series Rser= or Lser= ends at an inner node of the front end, which is no
    // column: its terminal is the far end of that chain, so that P(V1) = V(a,b) I(V1) at the outside.
    let mut series: HashMap<&str, Vec<[u32; 2]>> = HashMap::new();
    for i in c.instances.iter().filter(|i| i.flags.synthetic) {
        if let Some((name, "rser" | "lser")) = i.name.rsplit_once('#') {
            let ends = [i.terminals[0], i.terminals[1]];
            series.entry(name).or_default().push(ends);
        }
    }
    let outside = |name: &str, mut node: u32| {
        let inner = |n: u32| {
            (c.unknowns[n as usize].name.rsplit_once("#n"))
                .is_some_and(|(n, _)| n.eq_ignore_ascii_case(name))
        };
        let mut left: Vec<[u32; 2]> = series.get(name).cloned().unwrap_or_default();
        while inner(node)
            && let Some(at) = left.iter().position(|e| e.contains(&node))
        {
            let [a, b] = left.swap_remove(at);
            node = if a == node { b } else { a };
        }
        node
    };
    let volts =
        |node: u32| (node != 0).then(|| format!("v({})", names.node(node as usize)).to_lowercase());
    let mut shunts: HashMap<usize, Vec<End>> = HashMap::new();
    for (i, j) in beside(c) {
        let current = format!("i({})", names.elem(j)).to_lowercase();
        let ends = c.instances[j].terminals.iter().zip([1.0, -1.0]);
        let ends = ends.map(|(&n, sign)| (volts(n), current.clone(), sign));
        shunts.entry(i).or_default().extend(ends);
    }
    for (index, inst) in (c.instances.iter().enumerate()).filter(|(_, i)| !i.flags.synthetic) {
        let currents: Option<Vec<(&str, f64)>> = match inst.kind {
            // no currents of all terminals as columns
            InstKind::Mutual | InstKind::TLine | InstKind::LtADevice | InstKind::Ibis => None,
            InstKind::Va | InstKind::LtMachine | InstKind::SxLogic | InstKind::SxDigital => None,
            // the reference of each end takes what its conductors bring (below)
            InstKind::LossyLine => (0..inst.terminals.len())
                .map(|t| {
                    let own = (t + 1) % (inst.terminals.len() / 2) != 0;
                    Some((*fs_ir::line_currents().get(t)?, f64::from(own)))
                })
                .collect(),
            InstKind::SParam => (0..inst.terminals.len())
                .map(|t| {
                    let sign = if t % 2 == 0 { 1.0 } else { -1.0 };
                    Some((*fs_ir::line_currents().get(t / 2)?, sign))
                })
                .collect(),
            _ => {
                let names = terminal_names(inst.kind);
                if names.is_empty() {
                    let on: Vec<usize> = (0..inst.terminals.len())
                        .filter(|&t| carries(inst, t))
                        .collect();
                    let first = into_first(inst.kind);
                    let sign = |t| if t == on[0] { first } else { -first };
                    (on.len() == 2).then(|| {
                        let of = |t| {
                            if on.contains(&t) {
                                ("I", sign(t))
                            } else {
                                ("I", 0.0)
                            }
                        };
                        (0..inst.terminals.len()).map(of).collect()
                    })
                } else {
                    let of = |t: usize| names.get(t).map(|n| (*n, 1.0));
                    (0..inst.terminals.len()).map(of).collect()
                }
            }
        };
        let Some(currents) = currents else { continue };
        let dev = names.elem(index).to_lowercase();
        let mut more = shunts.remove(&index).unwrap_or_default();
        if inst.kind == InstKind::LossyLine {
            let n = inst.terminals.len() / 2;
            for (t, (cur, _)) in currents.iter().enumerate().filter(|(_, c)| c.1 != 0.0) {
                let back = inst.terminals[t / n * n + n - 1];
                more.push((volts(back), format!("{cur}({dev})").to_lowercase(), -1.0));
            }
        }
        let ends = inst.terminals.iter().map(|&n| outside(&inst.name, n));
        let ends = (ends.zip(currents))
            .map(|(node, (cur, sign))| (volts(node), format!("{cur}({dev})").to_lowercase(), sign))
            .collect();
        out.push(Element {
            inst: index,
            ends,
            more,
        });
    }
    out
}

/// The elements of a `.hb` circuit whose terminal currents are columns, by their names in lower
/// case (as flattened, `x1.r1`, and as LTspice writes them, `1:r1`), and its subcircuits
/// (`x1`). Empty for other circuits.
pub fn power_terms(c: &Circuit) -> Vec<(String, PowerTerms)> {
    if !(c.analyses.iter()).any(|a| matches!(a, Analysis::Hb { .. })) {
        return Vec::new();
    }
    let names = ColNames::new(c);
    let mut out = Vec::new();
    for e in elements(c) {
        let flat = c.instances[e.inst].name.to_lowercase();
        let dev = names.elem(e.inst).to_lowercase();
        let terms = terms(e.ends, e.more);
        if flat != dev {
            out.push((flat, terms.clone()));
        }
        out.push((dev, terms));
    }
    // a whole subcircuit: what its port currents bring in
    let mut subs: Vec<(String, PowerTerms)> = Vec::new();
    for (k, p) in c.ports.iter().enumerate() {
        if subs.last().is_none_or(|s| s.0 != p.inst) {
            subs.push((p.inst.clone(), Vec::new()));
        }
        if let Some(node) = p.node.filter(|&n| n != 0) {
            let term = (
                format!("v({})", names.node(node as usize)).to_lowercase(),
                names.port(k).to_lowercase(),
                1.0,
            );
            subs.last_mut().expect("just pushed").1.push(term);
        }
    }
    // a `.global` node brings in a current that is no port's: no value rather than a wrong one.
    // A port of an inner subcircuit is none of the outer one's: a net can go around that
    let mut ported: HashMap<&str, HashSet<(u32, u32)>> = HashMap::new();
    for p in &c.ports {
        let own = ported.entry(&p.inst).or_default();
        own.extend(p.terms.iter().copied());
    }
    subs.retain(|(sub, _)| {
        let ported = &ported[sub.as_str()];
        let inside = |name: &str| {
            let rest = name.strip_prefix(sub.as_str());
            rest.is_some_and(|r| r.starts_with('.'))
        };
        (c.instances.iter().enumerate())
            .filter(|(_, inst)| inside(&inst.name))
            .all(|(i, inst)| {
                (inst.terminals.iter().enumerate()).all(|(t, &node)| {
                    node == 0
                        || inside(&c.unknowns[node as usize].name)
                        || ported.contains(&(i as u32, t as u32))
                })
            })
    });
    out.extend(subs);
    out
}

/// The terminals of an element that count for its power.
pub(crate) fn terms(ends: Vec<End>, more: Vec<End>) -> PowerTerms {
    (ends.into_iter().chain(more))
        .filter(|e| e.2 != 0.0)
        .filter_map(|(v, i, sign)| Some((v?, i, sign)))
        .collect()
}
