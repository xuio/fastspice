//! The rows of `.print parts`: which columns make up voltage, current and power of an element.

use std::collections::HashSet;

use fs_ir::output::Part;
use fs_ir::{Circuit, InstKind};

use crate::hb::{elements, terms};
use crate::plan::ColNames;

/// `name` matches `pat` (`*` = any characters, `?` = one).
fn matches(pat: &[u8], name: &[u8]) -> bool {
    match (pat.first(), name.first()) {
        (None, None) => true,
        (Some(b'*'), _) => {
            matches(&pat[1..], name) || (!name.is_empty() && matches(pat, &name[1..]))
        }
        (Some(b'?'), Some(_)) => matches(&pat[1..], &name[1..]),
        (Some(p), Some(n)) => p == n && matches(&pat[1..], &name[1..]),
        _ => false,
    }
}

/// The elements that the `.print parts` cards of `c` name, those of them without a current per
/// terminal, and the names that fit no element.
pub fn parts(c: &Circuit) -> (Vec<Part>, Vec<String>, Vec<String>) {
    let mut used = vec![false; c.parts.len()];
    let names = ColNames::new(c);
    let mut wanted = |i: usize| {
        let (flat, dev) = (
            c.instances[i].name.to_lowercase(),
            names.elem(i).to_lowercase(),
        );
        let mut any = false;
        for (pat, used) in c.parts.iter().zip(&mut used) {
            let hit = [&flat, &dev]
                .iter()
                .any(|n| matches(pat.as_bytes(), n.as_bytes()));
            *used |= hit;
            any |= hit;
        }
        any
    };
    let mut known: Vec<Option<_>> = c.instances.iter().map(|_| None).collect();
    for e in elements(c) {
        known[e.inst] = Some((e.ends, e.more));
    }
    let (mut rows, mut without) = (Vec::new(), Vec::new());
    for (i, (inst, ends)) in c.instances.iter().zip(known).enumerate() {
        // (the power of a coupling is in its inductors)
        if inst.flags.synthetic || inst.kind == InstKind::Mutual || !wanted(i) {
            continue;
        }
        let name = inst.name.to_uppercase();
        let Some((ends, more)) = ends else {
            without.push(name);
            continue;
        };
        use InstKind::*;
        let pair = match inst.kind {
            Bjt | Mos1 | Mos2 | Mos3 | Bsim3 | Bsim4 | Vdmos | Jfet | Igbt => Some((0, 2)),
            LossyLine | SParam | Ltra => None,
            _ => {
                let mut on = (0..ends.len()).filter(|&t| ends[t].2 != 0.0);
                on.next().zip(on.next())
            }
        };
        rows.push(Part {
            name,
            across: pair.map(|(a, b)| [ends[a].0.clone(), ends[b].0.clone()]),
            // (what flows beside the element from its first pin)
            through: (pair.iter().map(|&(a, _)| &ends[a]))
                .chain(more.iter().step_by(2).filter(|_| pair.is_some()))
                .map(|e| (e.1.clone(), e.2))
                .collect(),
            power: terms(ends, more),
        });
    }
    let idle = (c.parts.iter().zip(used))
        .filter(|u| !u.1)
        .map(|u| u.0.clone());
    (rows, without, idle.collect())
}

/// The columns these rows read, in lower case.
pub(crate) fn columns(c: &Circuit) -> HashSet<String> {
    if c.parts.is_empty() {
        return HashSet::new();
    }
    let mut out = HashSet::new();
    for p in parts(c).0 {
        out.extend(p.across.into_iter().flatten().flatten());
        out.extend(p.through.into_iter().map(|t| t.0));
        out.extend(p.power.into_iter().flat_map(|(v, i, _)| [v, i]));
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_with_wildcards() {
        let m = |p: &str, n: &str| super::matches(p.as_bytes(), n.as_bytes());
        assert!(m("*", "") && m("*", "r1") && m("r?", "r1") && m("x1.*", "x1.x2.r1"));
        assert!(m("x*.r1", "x1.x2.r1") && !m("r?", "r12") && !m("r1", "r12") && !m("", "r"));
    }
}
