//! Validity rules for generated circuits: connected, a DC path to ground for every
//! node, no loops of voltage-defined elements (V, L, E, H, B-V), no cutsets of current-like
//! elements (C, I, G, F, B-I), consistent references, an excitation, and (optional) a
//! non-singular linearized DC MNA matrix (catches controlled-source algebraic loops).
//!
//! Rules are checked on the generator's circuit model, not on the text, so they are exact.
//! "No I/C cutset" and "DC path for every node" are equivalent for a connected circuit (a cutset
//! made only of current-like elements exists iff removing those elements disconnects a node from
//! ground); both are reported so each rule has its own diagnostic and test.

use crate::netlist::{Kind, Netlist, Node};

#[derive(Clone, Debug, PartialEq)]
pub enum Violation {
    DuplicateName {
        elem: String,
    },
    BadArity {
        elem: String,
    },
    BadNode {
        elem: String,
    },
    SelfLoop {
        elem: String,
    },
    BadRef {
        elem: String,
        what: String,
    },
    /// Node not connected to ground through element ports (only control connections, or a
    /// separate sub-circuit).
    Floating {
        node: String,
    },
    NoDcPath {
        node: String,
    },
    /// This element closes a loop made only of voltage-defined elements.
    VoltageLoop {
        elem: String,
    },
    /// These current-like elements form a cutset separating `nodes` from ground.
    CurrentCutset {
        nodes: Vec<String>,
        elems: Vec<String>,
    },
    NoExcitation,
    SingularDc {
        detail: String,
    },
    /// Node with a single element terminal (legal, but LTspice warns; off by default).
    Dangling {
        node: String,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct CheckOpts {
    pub dc_matrix: bool,
    /// Report nodes with a single element terminal.
    pub no_dangling: bool,
}

impl Default for CheckOpts {
    fn default() -> Self {
        CheckOpts {
            dc_matrix: true,
            no_dangling: true,
        }
    }
}

/// Union-find over node indices.
#[derive(Clone, Debug)]
pub struct Dsu {
    p: Vec<usize>,
}

impl Dsu {
    pub fn new(n: usize) -> Dsu {
        Dsu {
            p: (0..n).collect(),
        }
    }
    pub fn find(&mut self, x: usize) -> usize {
        let mut r = x;
        while self.p[r] != r {
            r = self.p[r];
        }
        let mut y = x;
        while self.p[y] != r {
            let nx = self.p[y];
            self.p[y] = r;
            y = nx;
        }
        r
    }
    /// Returns false if already joined.
    pub fn union(&mut self, a: usize, b: usize) -> bool {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return false;
        }
        // deterministic: smaller root wins
        if ra < rb {
            self.p[rb] = ra;
        } else {
            self.p[ra] = rb;
        }
        true
    }
}

#[allow(clippy::needless_range_loop)]
pub fn check(n: &Netlist, opts: CheckOpts) -> Vec<Violation> {
    let mut out = Vec::new();
    let nn = n.nodes.len();

    // names, arity, node indices, self loops, references
    for (i, e) in n.elems.iter().enumerate() {
        if n.elems[..i]
            .iter()
            .any(|o| o.name.eq_ignore_ascii_case(&e.name))
        {
            out.push(Violation::DuplicateName {
                elem: e.name.clone(),
            });
        }
        if e.nodes.len() != e.kind.terminals() {
            out.push(Violation::BadArity {
                elem: e.name.clone(),
            });
            continue;
        }
        if e.nodes.iter().any(|&x| x >= nn) {
            out.push(Violation::BadNode {
                elem: e.name.clone(),
            });
            continue;
        }
        if e.kind != Kind::K && e.nodes[0] == e.nodes[1] {
            out.push(Violation::SelfLoop {
                elem: e.name.clone(),
            });
        }
        match e.kind {
            Kind::F | Kind::H => {
                let ok = e.refs.len() == 1 && n.find(&e.refs[0]).is_some_and(|c| c.kind == Kind::V);
                if !ok {
                    out.push(Violation::BadRef {
                        elem: e.name.clone(),
                        what: "controlling element must be one V source".into(),
                    });
                }
            }
            Kind::K => {
                let all_l = e.refs.len() >= 2
                    && e.refs
                        .iter()
                        .all(|r| n.find(r).is_some_and(|c| c.kind == Kind::L));
                let distinct = e
                    .refs
                    .iter()
                    .enumerate()
                    .all(|(k, r)| !e.refs[..k].iter().any(|o| o.eq_ignore_ascii_case(r)));
                if !all_l || !distinct || (e.val.is_nan() || e.val.abs() > 1.0) {
                    out.push(Violation::BadRef {
                        elem: e.name.clone(),
                        what: "K needs >= 2 distinct inductors and |k| <= 1".into(),
                    });
                }
            }
            _ => {}
        }
    }
    if !out.is_empty() {
        return out;
    }

    let ports = || n.elems.iter().filter(|e| e.kind != Kind::K);

    // connectivity through element ports (any class)
    let mut all = Dsu::new(nn);
    let mut touched = vec![false; nn];
    touched[0] = true;
    for e in ports() {
        all.union(e.nodes[0], e.nodes[1]);
        touched[e.nodes[0]] = true;
        touched[e.nodes[1]] = true;
    }
    let mut floating = vec![false; nn];
    for k in 1..nn {
        if !touched[k] || all.find(k) != all.find(0) {
            floating[k] = true;
            out.push(Violation::Floating {
                node: n.nodes[k].clone(),
            });
        }
    }

    if opts.no_dangling {
        // all terminals count (control pins too), like LTspice's "Less than two connections"
        let mut uses = vec![0usize; nn];
        for e in ports() {
            for &x in &e.nodes {
                uses[x] += 1;
            }
        }
        for k in 1..nn {
            if uses[k] == 1 {
                out.push(Violation::Dangling {
                    node: n.nodes[k].clone(),
                });
            }
        }
    }

    // DC path: conductive ports only
    let mut dc = Dsu::new(nn);
    for e in ports().filter(|e| e.kind.conductive()) {
        dc.union(e.nodes[0], e.nodes[1]);
    }
    for k in 1..nn {
        if !floating[k] && dc.find(k) != dc.find(0) {
            out.push(Violation::NoDcPath {
                node: n.nodes[k].clone(),
            });
        }
    }

    // I/C cutsets: each conductive component not containing ground (inside the connected part)
    // is separated from ground only by current-like elements
    let mut comps: Vec<(usize, Vec<Node>)> = Vec::new();
    for k in 1..nn {
        if floating[k] {
            continue;
        }
        let r = dc.find(k);
        if r == dc.find(0) {
            continue;
        }
        match comps.iter_mut().find(|(root, _)| *root == r) {
            Some((_, v)) => v.push(k),
            None => comps.push((r, vec![k])),
        }
    }
    for (root, nodes) in comps {
        let elems: Vec<String> = ports()
            .filter(|e| e.kind.current_like())
            .filter(|e| (dc.find(e.nodes[0]) == root) != (dc.find(e.nodes[1]) == root))
            .map(|e| e.name.clone())
            .collect();
        out.push(Violation::CurrentCutset {
            nodes: nodes.iter().map(|&k| n.nodes[k].clone()).collect(),
            elems,
        });
    }

    // V/L loops
    let mut vl = Dsu::new(nn);
    for e in ports().filter(|e| e.kind.voltage_defined()) {
        if !vl.union(e.nodes[0], e.nodes[1]) {
            out.push(Violation::VoltageLoop {
                elem: e.name.clone(),
            });
        }
    }

    if !n.elems.iter().any(|e| matches!(e.kind, Kind::V | Kind::I)) && n.ics.is_empty() {
        out.push(Violation::NoExcitation);
    }

    if opts.dc_matrix && out.is_empty() {
        if let Err(detail) = dc_matrix_check(n) {
            out.push(Violation::SingularDc { detail });
        }
    }
    out
}

/// Builds the linearized DC MNA matrix (C open, L short, D/S as their initial conductance, B
/// sources as independent sources) and checks it is numerically non-singular after row
/// equilibration (partial pivoting, relative pivot threshold 1e-14; gmin-level
/// diode conductances of 1e-12 S next to O(1) entries must pass). Deterministic f64 code.
pub fn dc_matrix_check(n: &Netlist) -> Result<(), String> {
    let nv = n.nodes.len() - 1;
    let mut branch = vec![usize::MAX; n.elems.len()];
    let mut nb = 0;
    for (i, e) in n.elems.iter().enumerate() {
        if e.kind.has_branch() {
            branch[i] = nv + nb;
            nb += 1;
        }
    }
    let dim = nv + nb;
    if dim == 0 {
        return Ok(());
    }
    let mut m = vec![0.0f64; dim * dim];
    let idx = |node: Node| if node == 0 { None } else { Some(node - 1) };
    let mut add = |r: Option<usize>, c: Option<usize>, v: f64| {
        if let (Some(r), Some(c)) = (r, c) {
            m[r * dim + c] += v;
        }
    };
    let vbranch = |name: &str| {
        n.elems
            .iter()
            .position(|o| o.name.eq_ignore_ascii_case(name))
            .map(|p| branch[p])
    };
    for (i, e) in n.elems.iter().enumerate() {
        if e.kind == Kind::K {
            continue;
        }
        let (a, b) = (idx(e.nodes[0]), idx(e.nodes[1]));
        let cond = |g: f64, add: &mut dyn FnMut(Option<usize>, Option<usize>, f64)| {
            add(a, a, g);
            add(b, b, g);
            add(a, b, -g);
            add(b, a, -g);
        };
        match e.kind {
            Kind::R => cond(1.0 / e.val, &mut add),
            Kind::D | Kind::S => cond(e.val, &mut add),
            Kind::C | Kind::I | Kind::Bi | Kind::K | Kind::M | Kind::Q => {}
            Kind::G => {
                let (c, d) = (idx(e.nodes[2]), idx(e.nodes[3]));
                add(a, c, e.val);
                add(a, d, -e.val);
                add(b, c, -e.val);
                add(b, d, e.val);
            }
            Kind::F => {
                let kx = vbranch(&e.refs[0]);
                add(a, kx, e.val);
                add(b, kx, -e.val);
            }
            Kind::V | Kind::L | Kind::Bv | Kind::E | Kind::H => {
                let k = Some(branch[i]);
                add(a, k, 1.0);
                add(b, k, -1.0);
                add(k, a, 1.0);
                add(k, b, -1.0);
                if e.kind == Kind::E {
                    let (c, d) = (idx(e.nodes[2]), idx(e.nodes[3]));
                    add(k, c, -e.val);
                    add(k, d, e.val);
                }
                if e.kind == Kind::H {
                    add(k, vbranch(&e.refs[0]), -e.val);
                }
            }
        }
    }
    // row equilibration
    for r in 0..dim {
        let mx = (0..dim).fold(0.0f64, |acc, c| {
            let v = m[r * dim + c].abs();
            if v > acc { v } else { acc }
        });
        if mx.is_nan() || mx <= 0.0 || !mx.is_finite() {
            return Err(format!("row {} is empty or non-finite", row_name(n, r, nv)));
        }
        for c in 0..dim {
            m[r * dim + c] /= mx;
        }
    }
    // Gaussian elimination with partial pivoting
    for k in 0..dim {
        let mut p = k;
        let mut best = m[k * dim + k].abs();
        for r in (k + 1)..dim {
            let v = m[r * dim + k].abs();
            if v > best {
                best = v;
                p = r;
            }
        }
        if best.is_nan() || best <= 1e-14 {
            return Err(format!(
                "pivot {k} ~ {best:e} (column {})",
                row_name(n, k, nv)
            ));
        }
        if p != k {
            for c in 0..dim {
                m.swap(k * dim + c, p * dim + c);
            }
        }
        let piv = m[k * dim + k];
        for r in (k + 1)..dim {
            let f = m[r * dim + k] / piv;
            if f != 0.0 {
                for c in k..dim {
                    m[r * dim + c] -= f * m[k * dim + c];
                }
            }
        }
    }
    Ok(())
}

fn row_name(n: &Netlist, r: usize, nv: usize) -> String {
    if r < nv {
        format!("V({})", n.nodes[r + 1])
    } else {
        let k = r - nv;
        n.elems
            .iter()
            .filter(|e| e.kind.has_branch())
            .nth(k)
            .map(|e| format!("I({})", e.name))
            .unwrap_or_else(|| format!("branch {k}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Netlist {
        let mut n = Netlist::new("t");
        let a = n.node("a");
        let b = n.node("b");
        n.add(Kind::V, &[a, 0], &[], "1".into(), 1.0);
        n.add(Kind::R, &[a, b], &[], "1k".into(), 1e3);
        n.add(Kind::R, &[b, 0], &[], "1k".into(), 1e3);
        n
    }

    fn has(v: &[Violation], f: impl Fn(&Violation) -> bool) -> bool {
        v.iter().any(f)
    }

    #[test]
    fn valid_divider() {
        assert_eq!(check(&base(), CheckOpts::default()), vec![]);
    }

    #[test]
    fn voltage_loop_parallel_sources() {
        let mut n = base();
        let a = n.node("a");
        n.add(Kind::V, &[a, 0], &[], "2".into(), 2.0);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::VoltageLoop { elem } if elem == "V2")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn voltage_loop_through_inductor_and_vcvs() {
        let mut n = base();
        let (a, b) = (n.node("a"), n.node("b"));
        n.add(Kind::L, &[a, b], &[], "1m".into(), 1e-3);
        n.add(Kind::E, &[b, 0, a, 0], &[], "1".into(), 1.0);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::VoltageLoop { elem } if elem == "E1")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn capacitor_cutset() {
        // node c reached only through a capacitor: no DC path, I/C cutset {C1}
        let mut n = base();
        let (b, c) = (n.node("b"), n.node("c"));
        n.add(Kind::C, &[b, c], &[], "1n".into(), 1e-9);
        n.add(Kind::I, &[c, 0], &[], "1m".into(), 1e-3);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::NoDcPath { node } if node == "c")
            ),
            "{v:?}"
        );
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::CurrentCutset { nodes, elems }
                if nodes == &["c"] && elems.contains(&"C1".to_string()) && elems.contains(&"I1".to_string()))
            ),
            "{v:?}"
        );
    }

    #[test]
    fn series_current_source_cutset() {
        // a current source in series with a capacitor island: {I1, C1} cut node m off
        let mut n = base();
        let (b, m) = (n.node("b"), n.node("m"));
        n.add(Kind::I, &[b, m], &[], "1m".into(), 1e-3);
        n.add(Kind::G, &[m, 0, b, 0], &[], "1m".into(), 1e-3);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::CurrentCutset { nodes, .. } if nodes == &["m"])
            ),
            "{v:?}"
        );
    }

    #[test]
    fn floating_control_only_node() {
        let mut n = base();
        let (a, x) = (n.node("a"), n.node("x"));
        let o = n.node("o");
        n.add(Kind::E, &[o, 0, x, 0], &[], "2".into(), 2.0);
        n.add(Kind::R, &[o, a], &[], "1k".into(), 1e3);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::Floating { node } if node == "x")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn disconnected_island() {
        let mut n = base();
        let (p, q) = (n.node("p"), n.node("q"));
        n.add(Kind::R, &[p, q], &[], "1k".into(), 1e3);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::Floating { node } if node == "p")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn bad_references() {
        let mut n = base();
        let a = n.node("a");
        n.add(Kind::F, &[a, 0], &["R1"], "2".into(), 2.0);
        n.add(Kind::K, &[], &["L1", "L2"], "0.5".into(), 0.5);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::BadRef { elem, .. } if elem == "F1")
            ),
            "{v:?}"
        );
        assert!(
            has(
                &v,
                |x| matches!(x, Violation::BadRef { elem, .. } if elem == "K1")
            ),
            "{v:?}"
        );
    }

    #[test]
    fn self_loop_and_duplicates() {
        let mut n = base();
        let a = n.node("a");
        n.add(Kind::R, &[a, a], &[], "1".into(), 1.0);
        n.elems.push(n.elems[0].clone());
        let v = check(&n, CheckOpts::default());
        assert!(
            has(&v, |x| matches!(x, Violation::SelfLoop { .. })),
            "{v:?}"
        );
        assert!(
            has(&v, |x| matches!(x, Violation::DuplicateName { .. })),
            "{v:?}"
        );
    }

    #[test]
    fn dangling_node() {
        let mut n = base();
        let (b, x) = (n.node("b"), n.node("x"));
        n.add(Kind::R, &[b, x], &[], "1k".into(), 1e3);
        let v = check(&n, CheckOpts::default());
        assert_eq!(v, vec![Violation::Dangling { node: "x".into() }]);
        assert_eq!(
            check(
                &n,
                CheckOpts {
                    dc_matrix: true,
                    no_dangling: false
                }
            ),
            vec![]
        );
    }

    #[test]
    fn no_excitation() {
        let mut n = Netlist::new("t");
        let a = n.node("a");
        n.add(Kind::R, &[a, 0], &[], "1".into(), 1.0);
        n.add(Kind::R, &[a, 0], &[], "2".into(), 2.0);
        let v = check(&n, CheckOpts::default());
        assert_eq!(v, vec![Violation::NoExcitation]);
    }

    #[test]
    fn singular_controlled_loop() {
        // E1: V(o) = 1 * V(o): rank deficient, no V/L loop in the graph sense
        let mut n = base();
        let o = n.node("o");
        n.add(Kind::E, &[o, 0, o, 0], &[], "1".into(), 1.0);
        n.add(Kind::R, &[o, 0], &[], "1k".into(), 1e3);
        let v = check(&n, CheckOpts::default());
        assert!(
            has(&v, |x| matches!(x, Violation::SingularDc { .. })),
            "{v:?}"
        );
        // gain 2 is fine (unique solution 0)
        n.elems.iter_mut().find(|e| e.name == "E1").unwrap().val = 2.0;
        assert_eq!(check(&n, CheckOpts::default()), vec![]);
    }

    #[test]
    fn diode_only_path_is_valid() {
        // a node held only by a reverse diode (gmin-level conductance) still has a DC path
        let mut n = base();
        let (b, d) = (n.node("b"), n.node("d"));
        n.add(Kind::D, &[d, b], &[], "dm".into(), 1e-12);
        n.add(Kind::C, &[d, 0], &[], "1n".into(), 1e-9);
        assert_eq!(check(&n, CheckOpts::default()), vec![]);
    }
}
