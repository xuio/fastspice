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

pub(crate) fn is_switch(k: InstKind) -> bool {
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

/// Whether an instance holds charge between its terminals (a closure through it is a
/// capacitive spike): capacitors of non-zero (or run-time) value, diodes with junction or
/// transit-time charge, and every kind not listed as charge-free (an unknown kind can only
/// add a switch, never hide one).
fn charged(c: &Circuit, i: &fs_ir::Instance) -> bool {
    use InstKind::*;
    // the device's own keyword resolution (last given wins; a run-time value is not a number)
    let num =
        |ps: &[fs_ir::Param], keys: &[&str]| keys.iter().find_map(|k| fs_dev::params::num(ps, k));
    match i.kind {
        // a run-time value: assume charge
        Capacitor => num(&i.params, &["value"]).is_none_or(|v| v != 0.0),
        Diode => i
            .model
            .and_then(|m| c.models.get(m as usize))
            .is_some_and(|m| {
                num(&m.params, &["cjo", "cj0", "cj"]).is_some_and(|v| v != 0.0)
                    || num(&m.params, &["tt"]).is_some_and(|v| v != 0.0)
            }),
        Resistor | Inductor | FluxInductor | Mutual | Isource | Vccs | Cccs | BehavioralI
        | BehavioralR | IdealDiode | Vsource | Vcvs | Ccvs | BehavioralV | Laplace => false,
        k if is_switch(k) => false,
        _ => true,
    }
}

/// (output only): the hard switches whose closure is a capacitive spike. A switch
/// qualifies when its two switched terminals are joined by a path of resistors, voltage
/// branches and charge-holding elements ([`charged`]) that needs at least one charge-holding
/// element: closing the switch moves that charge through the switch resistance in a time
/// (`Ron * C`, often picoseconds) far below any ordinary time step. Inductors, current
/// sources, ideal diodes, charge-free diodes and the other switches block the path; a
/// path of resistors and voltage branches alone makes the closure current algebraic
/// (resolved by any step), so the switch does not qualify. Ascending instance ids.
pub fn switch_cap_loops(c: &Circuit) -> Vec<InstId> {
    use InstKind::*;
    let n = c.unknowns.len();
    if n == 0 || !c.instances.iter().any(|i| is_switch(i.kind)) {
        return Vec::new();
    }
    let ok = |u: UnknownId| (u as usize) < n;
    // rv: resistors and voltage branches; all: rv plus the charge-holding elements
    let (mut rv, mut all) = (Uf::new(n), Uf::new(n));
    for i in &c.instances {
        let t: &[UnknownId] = match i.kind {
            Resistor | BehavioralR | Vsource | Vcvs | Ccvs | BehavioralV | Laplace => {
                &i.terminals[..i.terminals.len().min(2)]
            }
            _ if charged(c, i) => match i.kind {
                Capacitor | ChargeCap | Diode => &i.terminals[..i.terminals.len().min(2)],
                _ => &i.terminals,
            },
            _ => &[],
        };
        let fast = matches!(
            i.kind,
            Resistor | BehavioralR | Vsource | Vcvs | Ccvs | BehavioralV | Laplace
        );
        for w in t.windows(2) {
            if ok(w[0]) && ok(w[1]) {
                if fast {
                    rv.union(w[0], w[1]);
                }
                all.union(w[0], w[1]);
            }
        }
    }
    let mut out = Vec::new();
    for (k, i) in c.instances.iter().enumerate() {
        if !is_switch(i.kind) || i.terminals.len() < 2 {
            continue;
        }
        let (a, b) = (i.terminals[0], i.terminals[1]);
        if ok(a) && ok(b) && rv.find(a) != rv.find(b) && all.find(a) == all.find(b) {
            out.push(k as InstId);
        }
    }
    out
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

    /// One lane of a bank of switched coils: the switch closes the lane node onto the ground
    /// return; the lane node's charge path is the diode junction (Cjo) and the decoupling cap.
    #[test]
    fn switch_cap_loops_coil_lane() {
        use InstKind::*;
        let p = |k: &str, v: f64| fs_ir::Param {
            key: k.into(),
            value: fs_ir::Value::Num(v),
        };
        // 1 aon, 2 lg, 3 c (lane), 4 d, 5 ctl
        let lane = |cjo: f64| {
            let mut c = circuit(
                &["aon", "lg", "c", "d", "ctl"],
                &[
                    ("vsup", Vsource, &[1, 0]),
                    ("cdec", Capacitor, &[1, 2]),
                    ("rg", Resistor, &[2, 0]),
                    ("lc", Inductor, &[1, 3]),
                    ("rdd", Resistor, &[3, 4]),
                    ("d1", Diode, &[4, 1]),
                    ("s1", LtSwitch, &[3, 2, 5, 2]),
                    ("vctl", Vsource, &[5, 2]),
                ],
            );
            c.instances[1].params = vec![p("value", 1e-7)];
            c.instances[5].model = Some(0);
            c.models.push(fs_ir::Model {
                name: "df".into(),
                type_name: "d".into(),
                params: vec![p("is", 1e-9), p("cjo", cjo)],
                loc: None,
            });
            c
        };
        assert_eq!(switch_cap_loops(&lane(2e-12)), vec![6]);
        // no junction charge: the lane node reaches the return only through the inductor
        assert!(switch_cap_loops(&lane(0.0)).is_empty());
        // a zero-valued capacitor at the lane node holds no charge either
        let mut c = lane(0.0);
        c.instances.push(c.instances[1].clone());
        c.instances[8].terminals = vec![3, 0];
        c.instances[8].params = vec![p("value", 0.0)];
        assert!(switch_cap_loops(&c).is_empty());
        // a node cap to ground closes the loop (ground - vsup - aon - cdec - lg)
        c.instances[8].params = vec![p("value", 1e-9)];
        assert_eq!(switch_cap_loops(&c), vec![6]);
        // a switch across a voltage branch path (supply to ground through rg): algebraic
        let mut c = lane(2e-12);
        c.instances[6].terminals = vec![1, 0, 5, 2];
        assert!(switch_cap_loops(&c).is_empty());
    }

    #[test]
    fn no_switch_no_groups() {
        use InstKind::*;
        let c = circuit(&["a"], &[("r1", Resistor, &[1, 0])]);
        assert_eq!(switch_fed_free(&c), SwFree::default());
    }
}
