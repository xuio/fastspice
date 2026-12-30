//! A recording [`PlanCx`] for device tests (and for the core's own tests until its planner
//! exists): numbers cells per class from 1 (0 = discard, ground contributions), appends
//! internal unknowns after the IR's, and records every declaration.

use fs_ir::{Circuit, GROUND, InstId, UnknownId, UnknownKind};

use crate::api::{CellId, Class, DISCARD, DecisionId, Decline, Group, PlanCx, RunCx, StateId};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    Matrix(UnknownId, UnknownId),
    Rhs(UnknownId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub inst: InstId,
    pub target: Target,
    pub class: Class,
    pub id: CellId,
}

pub struct MockPlan {
    pub circuit: Circuit,
    pub run: RunCx,
    pub cells: Vec<Cell>,
    pub next_cell: [u32; 3],
    pub internals: Vec<(InstId, String, UnknownKind)>,
    pub n_states: u32,
    pub charges: Vec<(InstId, StateId, StateId)>,
    pub caps: Vec<(InstId, UnknownId, UnknownId, f64, bool)>,
    pub cap_ics: Vec<(InstId, f64)>,
    pub inds: Vec<(InstId, UnknownId, f64)>,
    pub ind_ics: Vec<(InstId, f64)>,
    pub mutuals: Vec<(InstId, UnknownId, UnknownId, f64)>,
    pub n_decisions: u32,
    /// The code caches lent to the planned groups ([`PlanCx::caches`]).
    pub caches: crate::api::DevCaches,
}

pub fn default_run() -> RunCx {
    RunCx {
        temp: 27.0,
        tnom: 27.0,
        gmin: 1e-12,
        reltol: 1e-3,
        abstol: 1e-12,
        vntol: 1e-6,
        tstep: 1e-6,
        tstop: 1e-3,
        uic: false,
        trtol: 2.0,
        op_ic: false,
        conv_volt: false,
        bypass: 0.0,
        bypass_bsim3: 0.0,
        bypass_bjt: 0.0,
        bypass_diode: 0.0,
        bypass_mos1: 0.0,
        bypass_iter1: false,
        fastexp: true,
        latent_bsim3: 0.0,
        wave_lte: false,
        s1_lanes: 0,
    }
}

fn class_ix(c: Class) -> usize {
    match c {
        Class::Const => 0,
        Class::Step => 1,
        Class::Iter => 2,
    }
}

impl MockPlan {
    pub fn new(circuit: Circuit, run: RunCx) -> MockPlan {
        MockPlan {
            circuit,
            run,
            cells: Vec::new(),
            next_cell: [1, 1, 1],
            internals: Vec::new(),
            n_states: 0,
            charges: Vec::new(),
            caps: Vec::new(),
            cap_ics: Vec::new(),
            inds: Vec::new(),
            ind_ics: Vec::new(),
            mutuals: Vec::new(),
            n_decisions: 0,
            caches: crate::api::DevCaches::new(),
        }
    }

    pub fn n_unknowns(&self) -> usize {
        self.circuit.unknowns.len() + self.internals.len()
    }

    /// Cell array length of a class (including the discard cell 0).
    pub fn n_cells(&self, c: Class) -> usize {
        self.next_cell[class_ix(c)] as usize
    }

    fn cell(&mut self, inst: InstId, target: Target, class: Class) -> CellId {
        let ground = match target {
            Target::Matrix(r, c) => r == GROUND || c == GROUND,
            Target::Rhs(r) => r == GROUND,
        };
        if ground {
            return DISCARD;
        }
        let k = class_ix(class);
        let id = self.next_cell[k];
        self.next_cell[k] += 1;
        self.cells.push(Cell {
            inst,
            target,
            class,
            id,
        });
        id
    }
}

impl PlanCx for MockPlan {
    fn circuit(&self) -> &Circuit {
        &self.circuit
    }
    fn caches(&self) -> crate::api::DevCaches {
        self.caches.clone()
    }
    fn matrix(&mut self, inst: InstId, row: UnknownId, col: UnknownId, class: Class) -> CellId {
        self.cell(inst, Target::Matrix(row, col), class)
    }
    fn rhs(&mut self, inst: InstId, row: UnknownId, class: Class) -> CellId {
        self.cell(inst, Target::Rhs(row), class)
    }
    fn internal(&mut self, inst: InstId, role: &str, kind: UnknownKind) -> UnknownId {
        self.internals.push((inst, role.to_string(), kind));
        (self.circuit.unknowns.len() + self.internals.len() - 1) as UnknownId
    }
    fn states(&mut self, _inst: InstId, n: u32) -> StateId {
        let s = self.n_states;
        self.n_states += n;
        s
    }
    fn charge(&mut self, inst: InstId, q: StateId, i: StateId) {
        self.charges.push((inst, q, i));
    }
    fn own_charge(&mut self, _inst: InstId, _q: StateId) {}
    fn capacitance(&mut self, inst: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool) {
        self.caps.push((inst, a, b, c, lte));
    }
    fn inductance(&mut self, inst: InstId, branch: UnknownId, l: f64) {
        self.inds.push((inst, branch, l));
    }
    fn mutual(&mut self, inst: InstId, b1: UnknownId, b2: UnknownId, m: f64) {
        self.mutuals.push((inst, b1, b2, m));
    }
    fn decision(&mut self, _inst: InstId) -> DecisionId {
        self.n_decisions += 1;
        self.n_decisions - 1
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
    fn capacitance_ic(&mut self, inst: InstId, ic: f64) {
        self.cap_ics.push((inst, ic));
    }
    fn inductance_ic(&mut self, inst: InstId, ic: f64) {
        self.ind_ics.push((inst, ic));
    }
    fn inductance_ic_frac(&mut self, _inst: InstId, _frac: f64) {}
}

/// Plan every instance of `circuit` through the registry, grouping by (kind, group key) in
/// canonical instance order.
pub fn plan_all(circuit: Circuit, run: RunCx) -> Result<(MockPlan, Vec<Box<dyn Group>>), Decline> {
    let mut groups: Vec<(usize, u64, Vec<InstId>)> = Vec::new();
    for i in 0..circuit.instances.len() as InstId {
        let Some(k) = crate::registry()
            .iter()
            .position(|k| k.handles(&circuit, i))
        else {
            return Err(Decline::new("unknown:kind", Some(i), "no device kind"));
        };
        let gk = crate::registry()[k].group_key(&circuit, i);
        match groups.iter_mut().find(|(kk, g, _)| *kk == k && *g == gk) {
            Some((_, _, v)) => v.push(i),
            None => groups.push((k, gk, vec![i])),
        }
    }
    let mut cx = MockPlan::new(circuit, run);
    let mut out = Vec::new();
    for (k, _, insts) in groups {
        if let Some(g) = crate::registry()[k].plan(&insts, &mut cx)? {
            out.push(g);
        }
    }
    Ok((cx, out))
}
