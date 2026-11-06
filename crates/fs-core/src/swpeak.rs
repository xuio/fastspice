//! (result-neutral notice): node groups that an ideal switch closes into
//! and that have no capacitive path to ground.
//!
//! A node voltage is *anchored* when a chain of capacitors and voltage-defining branches ties it
//! to ground: across a switch state jump it stays continuous. The voltage of a node outside
//! ground's anchor set is algebraic: when a switch at its group jumps, the node jumps with it in
//! zero time, and what follows (an L/R decay, a small-capacitor charge) is usually far faster
//! than any time step, so a MAX/MIN decided there is the step's value, not a converged one.
//!
//! Anchoring branches: capacitors (also charge-defined), independent and controlled voltage
//! sources (the output pair), behavioral voltage sources, Laplace outputs. Every device kind not
//! listed as non-anchoring below (semiconductors with junction charge, transmission lines,
//! A-devices, state machines, ...) anchors all of its terminals together: an unknown kind can
//! only make the set smaller, never fire the notice on a node it did not see. Non-anchoring:
//! resistors, inductors and couplings, current sources and current-output controlled sources,
//! behavioral current sources and resistors, ideal diodes, switches.
//!
//! Output only: nothing here is read by the step control or any solve.

use fs_ir::{Circuit, GROUND, InstId, InstKind, UnknownId, UnknownKind};

/// The switch-fed capacitance-free node groups of a circuit ([`switch_fed_free`]).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SwFree {
    /// Node unknowns in a switch-fed group, ascending, each with its anchor component (two nodes
    /// with the same component are tied by capacitors or voltage branches: the voltage between
    /// them is continuous).
    pub nodes: Vec<(UnknownId, u32)>,
    /// The switch instances with a switched terminal in such a group, ascending.
    pub switches: Vec<InstId>,
}

struct Uf(Vec<u32>);

impl Uf {
    fn new(n: usize) -> Uf {
        Uf((0..n as u32).collect())
    }
    fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            let p = self.0[self.0[a as usize] as usize];
            self.0[a as usize] = p;
            a = p;
        }
        a
    }
    fn union(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // the smaller root wins: deterministic and independent of the visiting order
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0[hi as usize] = lo;
        }
    }
}

fn is_switch(k: InstKind) -> bool {
    matches!(
        k,
        InstKind::LtSwitch | InstKind::LtCSwitch | InstKind::PSwitch | InstKind::PCSwitch
    )
}

/// The terminals an instance anchors together (empty: none).
fn anchored(k: InstKind, t: &[UnknownId]) -> &[UnknownId] {
    use InstKind::*;
    match k {
        Resistor | Inductor | FluxInductor | Mutual | Isource | Vccs | Cccs | BehavioralI
        | BehavioralR | IdealDiode => &[],
        k if is_switch(k) => &[],
        Capacitor | ChargeCap | Vsource | Vcvs | Ccvs | BehavioralV | Laplace => {
            &t[..t.len().min(2)]
        }
        _ => t,
    }
}

/// The node groups without a capacitive path to ground that a switch's switched terminals
/// touch (module doc). Empty for a circuit without switches.
pub fn switch_fed_free(c: &Circuit) -> SwFree {
    let n = c.unknowns.len();
    if n == 0 || !c.instances.iter().any(|i| is_switch(i.kind)) {
        return SwFree::default();
    }
    let ok = |u: UnknownId| (u as usize) < n;
    let mut anchor = Uf::new(n);
    for i in &c.instances {
        let t = anchored(i.kind, &i.terminals);
        for w in t.windows(2) {
            if ok(w[0]) && ok(w[1]) {
                anchor.union(w[0], w[1]);
            }
        }
    }
    let g = anchor.find(GROUND);
    let free: Vec<bool> = (0..n as u32)
        .map(|u| {
            matches!(
                c.unknowns[u as usize].kind,
                UnknownKind::Node | UnknownKind::Internal
            ) && anchor.find(u) != g
        })
        .collect();
    // groups: free nodes joined by any instance (never through an anchored node)
    let mut group = Uf::new(n);
    for i in &c.instances {
        let t: Vec<UnknownId> = i
            .terminals
            .iter()
            .copied()
            .filter(|&u| ok(u) && free[u as usize])
            .collect();
        for w in t.windows(2) {
            group.union(w[0], w[1]);
        }
    }
    let mut fed = vec![false; n];
    let mut switches = Vec::new();
    for (k, i) in c.instances.iter().enumerate() {
        if !is_switch(i.kind) {
            continue;
        }
        let mut touches = false;
        for &u in i.terminals.iter().take(2) {
            if ok(u) && free[u as usize] {
                let r = group.find(u);
                fed[r as usize] = true;
                touches = true;
            }
        }
        if touches {
            switches.push(k as InstId);
        }
    }
    let nodes = (0..n as u32)
        .filter(|&u| free[u as usize] && fed[group.find(u) as usize])
        .map(|u| (u, anchor.find(u)))
        .collect();
    SwFree { nodes, switches }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn circuit(nodes: &[&str], insts: &[(&str, InstKind, &[u32])]) -> Circuit {
        let mut c = Circuit::default();
        c.unknowns.push(fs_ir::Unknown {
            name: "0".into(),
            kind: UnknownKind::Ground,
        });
        for n in nodes {
            c.unknowns.push(fs_ir::Unknown {
                name: (*n).into(),
                kind: UnknownKind::Node,
            });
        }
        for (name, kind, t) in insts {
            c.instances.push(fs_ir::Instance {
                name: (*name).into(),
                kind: *kind,
                terminals: t.to_vec(),
                branch: None,
                model: None,
                params: Vec::new(),
                controls: Vec::new(),
                source: None,
                laplace: None,
                m: 1.0,
                temp: None,
                flags: Default::default(),
                loc: None,
            });
        }
        c
    }

    #[test]
    fn esd_gun_into_inductor_return() {
        use InstKind::*;
        // 1 q (gun cap), 2 s, 3 tip, 4 ch (chassis, L to ground), 5 ctl
        let c = circuit(
            &["q", "s", "tip", "ch", "ctl"],
            &[
                ("ct", Capacitor, &[1, 0]),
                ("st", LtSwitch, &[1, 2, 5, 0]),
                ("rt", Resistor, &[2, 3]),
                ("ctvs", Capacitor, &[3, 4]),
                ("lch", Inductor, &[4, 0]),
                ("vctl", Vsource, &[5, 0]),
            ],
        );
        let f = switch_fed_free(&c);
        let ids: Vec<u32> = f.nodes.iter().map(|x| x.0).collect();
        assert_eq!(ids, vec![2, 3, 4]);
        // tip and chassis share the TVS capacitance: one anchor component
        assert_eq!(f.nodes[1].1, f.nodes[2].1);
        assert_ne!(f.nodes[0].1, f.nodes[1].1);
        assert_eq!(f.switches, vec![1]);
    }

    #[test]
    fn capacitance_to_ground_anchors() {
        use InstKind::*;
        let c = circuit(
            &["q", "s", "tip", "ctl"],
            &[
                ("ct", Capacitor, &[1, 0]),
                ("st", LtSwitch, &[1, 2, 4, 0]),
                ("rt", Resistor, &[2, 3]),
                ("cp", Capacitor, &[3, 0]),
                ("vctl", Vsource, &[4, 0]),
            ],
        );
        let f = switch_fed_free(&c);
        // s has no capacitance of its own, tip is anchored: only s
        assert_eq!(f.nodes.iter().map(|x| x.0).collect::<Vec<_>>(), vec![2]);
        // a diode (junction charge) anchors too
        let c = circuit(
            &["q", "s", "ctl"],
            &[
                ("ct", Capacitor, &[1, 0]),
                ("st", LtSwitch, &[1, 2, 3, 0]),
                ("d1", Diode, &[2, 0]),
                ("vctl", Vsource, &[3, 0]),
            ],
        );
        assert_eq!(
            switch_fed_free(&c),
            SwFree {
                nodes: vec![],
                switches: vec![]
            }
        );
    }

    #[test]
    fn no_switch_no_groups() {
        use InstKind::*;
        let c = circuit(&["a"], &[("r1", Resistor, &[1, 0])]);
        assert_eq!(switch_fed_free(&c), SwFree::default());
    }
}
