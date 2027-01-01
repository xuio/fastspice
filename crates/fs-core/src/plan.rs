//! S1 compile: registry walk, grouping, `PlanCx`, linear C/L
//! aggregation, fold schedule in canonical order, matrix pattern and ITER partition, symbolic
//! LU, G8, invariants, output columns.
//!
//! Canonical position of a contribution: `(inst, seq)`, `seq` counting the targets an instance
//! declares in call order (devices declare in schema order). The aggregated linear C (L) term of
//! a slot is one STEP contribution at the position of the first capacitor (inductor) target at
//! that slot.

use std::collections::BTreeMap;

use fs_ir::fx::{FxHashMap as HashMap, FxHashSet as HashSet};
use std::sync::Arc;

use fs_dev::api::{
    CellId, Class, DISCARD, DecisionId, Decline, DeviceKind, Group, PlanCx, RunCx, StateId,
};
use fs_ir::{Circuit, InstId, InstKind, SaveItem, UnknownId, UnknownKind, Value, WaveKind};
use fs_spec::SpecVersion;

use crate::lu;
use crate::lublk::{LuBlock, LuSym};
use crate::options::{Opts, TranSpec, analyses};

/// Planner options.
#[derive(Clone, Debug)]
pub struct PlanOptions {
    pub spec: SpecVersion,
    /// Real-LU backend selector (item 1; default auto = the spec).
    pub lu_block: LuBlock,
}

impl Default for PlanOptions {
    fn default() -> Self {
        PlanOptions {
            spec: SpecVersion::LATEST,
            lu_block: LuBlock::Auto,
        }
    }
}

pub(crate) fn class_rank(c: Class) -> usize {
    match c {
        Class::Const => 0,
        Class::Step => 1,
        Class::Iter => 2,
    }
}

/// Where a contribution goes. Unknown ids (never ground).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Target {
    Mat(UnknownId, UnknownId),
    Rhs(UnknownId),
}

/// One contribution of the fold: cell `cell` of class `class` added to `target`
/// at canonical position `(inst, seq)`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contrib {
    pub class: Class,
    pub cell: u32,
    pub target: Target,
    /// Resolved: matrix slot or RHS row.
    pub index: u32,
    pub inst: InstId,
    pub seq: u32,
}

/// CSR list of cells per target.
#[derive(Clone, Debug, Default)]
pub(crate) struct Csr {
    pub ptr: Vec<u32>,
    pub cell: Vec<u32>,
}

impl Csr {
    #[inline(always)]
    pub fn range(&self, t: usize) -> std::ops::Range<usize> {
        self.ptr[t] as usize..self.ptr[t + 1] as usize
    }
}

/// T1 fold schedule: per class, CSR over matrix slots and RHS rows.
#[derive(Clone, Debug, Default)]
pub(crate) struct Schedule {
    pub mat: [Csr; 3],
    pub rhs: [Csr; 3],
    /// Slots with at least one ITER contribution, and the others.
    pub iter_slots: Vec<u32>,
    pub non_iter_slots: Vec<u32>,
    /// Rows with at least one ITER contribution.
    pub iter_rows: Vec<u32>,
}

/// Aggregated linear C or L term of one slot.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Agg {
    pub cell: u32,
    pub sum: f64,
    /// Linear C only: the sum over the capacitances of netlist capacitors (`InstKind::Capacitor`)
    /// at the slot, in canonical order, if any. In OP phases the cell is `CAP_OP_G * op_sum`
    /// (LTspice's OP capacitor conductance); device-internal capacitances
    /// (Laplace states, A-device slewing) and cshunt are not netlist capacitors.
    pub op_sum: Option<f64>,
}

impl Agg {
    /// The aggregated C cell value: `ag0 * sum`, in OP phases `CAP_OP_G * op_sum` where the slot
    /// has netlist capacitors (else `ag0 * sum` with `ag0 = 0` as before).
    #[inline(always)]
    pub fn c_value(&self, a0: f64, op: bool) -> f64 {
        match self.op_sum {
            Some(s) if op => fs_spec::defaults::CAP_OP_G.value * s,
            _ => a0 * self.sum,
        }
    }
}

/// Linear capacitors (SoA). States: `q = q_base + k`, `i = i_base + k`.
#[derive(Clone, Debug, Default)]
pub(crate) struct LinCaps {
    pub a: Vec<u32>,
    pub b: Vec<u32>,
    pub c: Vec<f64>,
    pub inst: Vec<InstId>,
    /// STEP RHS cells for the history term at rows a (value -hist) and b (+hist).
    pub cell_a: Vec<u32>,
    pub cell_b: Vec<u32>,
    pub lte: Vec<bool>,
    /// Instance `IC=` (initial `v(a) - v(b)`), used with `uic`; NaN = none.
    pub ic: Vec<f64>,
    pub q_base: u32,
    pub i_base: u32,
}

/// Linear inductors (SoA). States: `phi = phi_base + k`, `v = v_base + k`. The flux is
/// `L*x[br]` plus `M*x[other]` for each mutual in `mptr[k]..mptr[k+1]` (canonical order).
#[derive(Clone, Debug, Default)]
pub(crate) struct LinInds {
    pub br: Vec<u32>,
    pub l: Vec<f64>,
    pub inst: Vec<InstId>,
    pub cell: Vec<u32>,
    /// Instance `ic=` (initial branch current), used with `uic`; NaN = none.
    pub ic: Vec<f64>,
    /// ([`fs_dev::api::PlanCx::inductance_ic_frac`]): without `uic` the self term of the
    /// starting flux uses `ic + ic_frac*(x[br] - ic)`; NaN = none (flux from `x[br]`).
    pub ic_frac: Vec<f64>,
    /// Some `ic_frac` is set (else `lin_init` skips the correction loop).
    pub any_ic_frac: bool,
    pub mptr: Vec<u32>,
    pub m: Vec<f64>,
    pub other: Vec<u32>,
    pub phi_base: u32,
    pub v_base: u32,
}

/// A node row held during the operating point (`.ic` without `uic`, `.nodeset`;
/// SPICE3 `CKTload` semantics, LTspice probes `tests/decks/core/ic_hold*`): the voltage-column
/// entries of the row are replaced by zeros, the diagonal by 1 (or by 1e10 when the row has
/// branch-current columns, which keep their entries) and the RHS by `value * src_fact` (or
/// `1e10 * value * src_fact`). Applied after the fold and diagGmin.
#[derive(Clone, Debug)]
pub(crate) struct Hold {
    pub row: UnknownId,
    pub value: f64,
    /// The row has branch-current columns: hold through a 1e10 conductance.
    pub big: bool,
    pub diag: u32,
    /// Voltage-column slots of the row other than the diagonal.
    pub zero: Vec<u32>,
    /// `.nodeset` (INITJCT/INITFIX iterations of DC phases) vs `.ic` (every TranOp iteration).
    pub nodeset: bool,
}

/// Conductance of a held row with branch-current columns (SPICE3 / LTspice, probe
/// `ic_hold3`: `I(V2) = 1e10 * (3 - 1)`).
pub(crate) const HOLD_BIG_G: f64 = 1e10;
/// `.ic` in the OP of `.op`/`.ac`/`.noise`: LTspice holds the node by a Norton conductance of
/// 500 S towards the value (probe series q7 `ic_r100`, `ic_noc`, q6 `ic_op`, `ic_ac`: 0.49999,
/// 0.499998, 0.499999 for loads of 10 mS, 2 mS, 1 mS), not exactly as in the transient OP.
pub(crate) const IC_OP_HOLD_G: f64 = 500.0;

/// One output column.
#[derive(Clone, Debug)]
pub(crate) enum SaveCol {
    /// An unknown: `V(node)` or a branch current `I(V1)`.
    Unk(UnknownId),
    /// A device current probe: index into the engine's probe buffer (`Plan::probes`).
    Probe(u32),
    /// A linear capacitor's current: its core-owned `i0` state.
    State(u32),
    /// A linear capacitor's `i0` state plus its device's probe (the IC hold current).
    StateProbe(u32, u32),
    /// The current of an inductor with the default damping `Rpar = L*1e12`: its branch unknown and
    /// its device's probe, which is the branch current plus the damping current. Small
    /// signal and the steady-state test read the unknown.
    UnkProbe(UnknownId, u32),
    /// A current no device reports (`.save I(...)` of such an element): NaN.
    Nan,
    /// A subcircuit port current `Ix(U1:p)`: index into `Plan::port_cols`.
    Port(u32),
    /// A current that is zero by construction (`Is` of a BJT without substrate junction).
    Zero,
    /// The whole element's current `I(L1)`/`I(C1)`: its own current plus the currents of the
    /// parallel parasitics the front end synthesized (`<dev>#rpar`, `<dev>#cpar`), summed in
    /// this order ([`whole_element_currents`]).
    Sum(Vec<SaveCol>),
    /// `sum k * x[u]` over unknowns, accumulated in this order: a top-level T line's internal
    /// node `V(t1#int1) = V(p1) - Z0*I1` (LTspice's node behind the port's Z0 resistor).
    Lin(Vec<(f64, UnknownId)>),
}

/// LTspice reports `I(L)`/`I(C)` of an element with `Rpar=`/`Cpar=` as the current into the
/// whole element's first terminal, the parallel parasitics included (probe
/// devprobe/lpar_cur: `|I(L1) - I(V2)|` <= 4e-13 for coupled and uncoupled inductors with
/// Rpar+Cpar and capacitors with Rser+Rpar+Cpar or Rpar, the V sources ammeters in series;
/// the Flux= inductor likewise, fs-dev fluxind SPEC and probe lf_par; Q= capacitors unprobed,
/// unchanged; a B source's `I=` with `Cpar=`, probes decl1/b_cpar_op, b_cpar_tran, b_cpar_ac,
/// and with `Rpar=`, probes fe2/elem/br_rpar_*). The front end synthesizes those
/// parasitics as separate elements across the same terminals, oriented like the element, so
/// the element's output column becomes the sum of its own current and theirs. Port recipes
/// (`cur_of`, built before this) keep the element's own current: they sum the synthesized
/// elements separately. The default inductor damping `Rpar = L*1e12` (inside the device) is in the
/// inductor's own column already ([`SaveCol::UnkProbe`]).
fn whole_element_currents(c: &Circuit, cands: &mut [OutCand], cur_of: &HashMap<OutKey, SaveCol>) {
    let synth: HashMap<&str, InstId> = c
        .instances
        .iter()
        .enumerate()
        .filter(|(_, x)| x.flags.synthetic)
        .map(|(i, x)| (x.name.as_str(), i as InstId))
        .collect();
    if synth.is_empty() {
        return;
    }
    for cand in cands.iter_mut() {
        let OutKey::I(ii) = cand.key else { continue };
        let inst = &c.instances[ii as usize];
        if inst.flags.synthetic
            || !matches!(
                inst.kind,
                InstKind::Inductor
                    | InstKind::FluxInductor
                    | InstKind::CapRser
                    | InstKind::Capacitor
                    | InstKind::BehavioralI
                    | InstKind::Laplace
            )
            || matches!(cand.col, SaveCol::Nan)
        {
            continue;
        }
        let mut parts = vec![];
        for role in ["rpar", "cpar"] {
            let Some(&j) = synth.get(format!("{}#{role}", inst.name).as_str()) else {
                continue;
            };
            if let Some(col) = cur_of.get(&OutKey::I(j)) {
                parts.push(col.clone());
            }
        }
        if !parts.is_empty() {
            parts.insert(0, cand.col.clone());
            cand.col = SaveCol::Sum(parts);
        }
    }
}

/// How a subcircuit port current `Ix(U1:p)` is formed: the current into the
/// instance's elements at the port's node, as the row sum of their own device contributions
/// at that row (`sign * cell * x[col]` for matrix cells, `sign * cell` for RHS cells; at ground,
/// KCL over each element: minus its other terminal rows) plus their core-owned linear
/// capacitors' `i0` currents. The same lists form the AC value (fs-core `ac.rs`).
#[derive(Clone, Debug, Default)]
pub(crate) struct PortCol {
    /// (contribution index, column, sign).
    pub mat: Vec<(usize, usize, f64)>,
    /// (contribution index, sign).
    pub rhs: Vec<(usize, f64)>,
    /// (linear capacitor index, sign).
    pub caps: Vec<(usize, f64)>,
    /// (output column, sign): terminal currents an element inside reports on its own, for an
    /// element with terminals of different ports on the port's net ([`PortIndex::col`]).
    pub cols: Vec<(SaveCol, f64)>,
    /// The current cannot be formed (an element inside has current-carrying terminals of
    /// different ports on the port's net and reports no current of its own for them): NaN,
    /// with a NOTICE in the log.
    pub nan: bool,
    /// With `nan`: the element and the pins that share the net, for the NOTICE.
    pub nan_why: String,
    /// `mat` and `rhs` with each contribution resolved to its cell `(class rank, cell)`, for
    /// the per-point transient value (engine `port_value`; same terms, same order).
    pub mat_cells: Vec<(u32, u32, u32, f64)>,
    pub rhs_cells: Vec<(u32, u32, f64)>,
}

impl PortCol {
    /// Fill [`PortCol::mat_cells`] and [`PortCol::rhs_cells`] from `mat`/`rhs`.
    pub(crate) fn resolve(&mut self, contribs: &[Contrib]) {
        let at = |ci: usize| {
            let ct = &contribs[ci];
            (class_rank(ct.class) as u32, ct.cell)
        };
        self.mat_cells = self
            .mat
            .iter()
            .map(|&(ci, x, sg)| {
                let (r, c) = at(ci);
                (r, c, x as u32, sg)
            })
            .collect();
        self.rhs_cells = self
            .rhs
            .iter()
            .map(|&(ci, sg)| {
                let (r, c) = at(ci);
                (r, c, sg)
            })
            .collect();
    }
}

/// Device current probes of the runtime groups (fs-dev `Group::current_probes`).
#[derive(Clone, Debug, Default)]
pub(crate) struct Probes {
    /// Per probe: instance and LTspice prefix (`I`, `Id`, ...), grouped per recipe in
    /// declaration order.
    pub list: Vec<(InstId, &'static str)>,
    /// Per recipe index: first probe and count (count 0 for groups without probes).
    pub range: Vec<(u32, u32)>,
    /// Recipes with at least one saved probe (the engine evaluates only these per row).
    pub used: Vec<usize>,
    /// Core-owned capacitor currents added to probes (`Group::probe_caps`): (probe, capacitor
    /// index in `LinCaps`, sign), in declaration order.
    pub caps: Vec<(u32, u32, f64)>,
}

/// Recorded `PlanCx` call, for deterministic replay at `Sim` construction.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Decl {
    Matrix(InstId, UnknownId, UnknownId, Class, CellId),
    Rhs(InstId, UnknownId, Class, CellId),
    Internal(InstId, String, UnknownKind, UnknownId),
    States(InstId, u32, StateId),
    Charge(InstId, StateId, StateId),
    OwnCharge(InstId, StateId),
    Cap(InstId, UnknownId, UnknownId, u64, bool),
    Ind(InstId, UnknownId, u64),
    Mutual(InstId, UnknownId, UnknownId, u64),
    Decision(InstId, DecisionId),
    Crossing(InstId, DecisionId),
    CapIc(InstId, u64),
    IndIc(InstId, u64),
    IndIcFrac(InstId, u64),
    Latch(InstId, StateId),
    SrcScaled(InstId, CellId),
}

/// Runtime groups of one engine: (recipe index, group).
pub(crate) type RuntimeGroups = Vec<(usize, Box<dyn Group>)>;
/// Linear C/L contributions per slot: ((inst, seq), value).
type PosList = Vec<((InstId, u32), f64)>;

pub(crate) struct GroupRecipe {
    pub kind: &'static dyn DeviceKind,
    pub insts: Vec<InstId>,
    pub runtime: bool,
    /// Declared ITER cells, states or charges: needs a consistency rule (FSSPEC-2 S1).
    pub nonlinear: bool,
    pub log: Vec<Decl>,
    /// Current probes the planned group declared (`Group::current_probes`).
    pub probes: Vec<(InstId, &'static str)>,
    /// Small-signal support and the AC node of each probe (`Group::ac_support`,
    /// `Group::ac_probe_node`).
    pub ac: fs_dev::api::AcSupport,
    /// Resolved: `Unknown(node, NaN)` = the instance's row sum at that terminal node,
    /// `Unknown(u, sign)` = a signed unknown, `None`.
    pub ac_probes: Vec<fs_dev::api::AcProbe>,
    /// Per probe: the `(class, cell, sign)` list of an `AcProbe::Cells` probe (else empty).
    pub ac_probe_cells: Vec<Vec<(Class, u32, f64)>>,
    /// `Group::probes_from_cells`: the engine forms the probes' time-domain values from
    /// their AC description (`ac_probes`, `ac_probe_cells`, `probe_caps`).
    pub probes_from_cells: bool,
    /// `Group::probe_caps`: (probe index in the recipe, capacitor ordinal in its instance,
    /// sign).
    pub probe_caps: Vec<(u32, u32, f64)>,
    /// `.noise` support and noise column declarations (`Group::noise_support`,
    /// `Group::noise_names`).
    pub noise: bool,
    pub noise_names: Vec<(InstId, &'static str)>,
    /// Index of the grouping-time recipe this one was split from by the MT chunking (its own
    /// index when unsplit); G9 holds every chunk of the original group, as the unsplit plan.
    pub orig: u32,
    /// What the group's plan declared, as `[lo, hi)` index ranges: ITER cells, states,
    /// decisions (groups are planned one after another, so each range is contiguous; MT-1
    /// partitions the runtime arrays along them).
    pub span: [(u32, u32); 3],
    /// Instances of the original group (all its chunks; `PlanCx::group_insts`).
    pub orig_insts: u32,
}

impl GroupRecipe {
    /// A recipe of the same kind with no instances and nothing planned yet (MT chunking).
    fn clone_empty(&self) -> Self {
        GroupRecipe {
            kind: self.kind,
            insts: Vec::new(),
            runtime: false,
            nonlinear: false,
            log: Vec::new(),
            probes: Vec::new(),
            ac: fs_dev::api::AcSupport::No,
            ac_probes: Vec::new(),
            ac_probe_cells: Vec::new(),
            probes_from_cells: false,
            probe_caps: Vec::new(),
            noise: false,
            noise_names: Vec::new(),
            orig: self.orig,
            span: [(0, 0); 3],
            orig_insts: self.orig_insts,
        }
    }
}

/// Summary numbers of a plan.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PlanStats {
    pub unknowns: usize,
    pub internal_unknowns: usize,
    pub groups: usize,
    pub cells: [usize; 3],
    pub slots: usize,
    pub states: usize,
    pub linear_caps: usize,
    pub linear_inds: usize,
    pub lte_charges: usize,
    pub g8_excluded: usize,
    pub n_rows: usize,
    pub iter_rows: usize,
    pub iter_cols: usize,
    /// OP holds (`.ic` without `uic`, `.nodeset`).
    pub holds: usize,
    /// DC-floating components that get the OP shunt.
    pub floating: usize,
    /// `cshunt` capacitors.
    pub cshunt: usize,
}

/// Immutable S1 result; shareable by several `Sim`s.
pub struct Plan {
    pub(crate) spec: SpecVersion,
    pub(crate) circuit: Arc<Circuit>,
    pub(crate) opts: Opts,
    pub(crate) run: RunCx,
    pub(crate) tran: Option<TranSpec>,
    pub(crate) has_op: bool,
    pub(crate) n_unk: usize,
    pub(crate) unk_kind: Vec<UnknownKind>,
    /// G13 NoJacob exemption: per unknown, a terminal or the branch of a `NoJacob`
    /// B source (whose stamps are no linearization: Newton there is a fixed-point iteration).
    pub(crate) nojac_unk: Vec<bool>,
    pub(crate) unk_name: Vec<fs_ir::IStr>,
    pub(crate) groups: Vec<GroupRecipe>,
    pub(crate) n_cells: [usize; 3],
    /// Device cells are 1..n_dev_cells[c]; core cells follow.
    pub(crate) n_dev_cells: [usize; 3],
    pub(crate) cell_inst: [Vec<InstId>; 3],
    /// Per instance (CSR, `iter_cols_ptr[i]..iter_cols_ptr[i+1]`): the distinct non-ground
    /// columns of its ITER matrix cells, ascending (G7 per-device waiver).
    pub(crate) iter_cols_ptr: Vec<u32>,
    pub(crate) iter_cols: Vec<UnknownId>,
    pub(crate) n_states: usize,
    pub(crate) n_decisions: usize,
    /// Per decision: flips restart at order 1 (G4); false for crossing-only decisions.
    pub(crate) g4_mask: Vec<bool>,
    /// Latched-memory state slots (`PlanCx::latch`): copied from state0 into state1 before
    /// every retry of a step.
    pub(crate) latch: Vec<StateId>,
    /// CONST cells scaled by `srcfact` in the OP's source stepping (`PlanCx::src_scaled`)
    /// the gains of the linear controlled sources.
    pub(crate) src_scaled: Vec<CellId>,
    /// Per decision: the declaring instance (diagnostics, G9).
    pub(crate) dec_inst: Vec<InstId>,
    /// Per decision: declared by a behavioral expression (`PlanCx::behavioral_decision`).
    pub(crate) dec_behav: Vec<bool>,
    /// Per decision: an ideal diode's sharp knee (`PlanCx::knee_decision`).
    pub(crate) dec_knee: Vec<bool>,
    /// The decisions whose flips `.options fs_bloc` locates (`PlanCx::locate`), ascending.
    pub(crate) dec_loc: Vec<u32>,
    /// `[input, output]` decisions of the gates `.options fs_bloc=2` locates
    /// (`PlanCx::locate_gate`).
    pub(crate) dec_gate: Vec<[u32; 2]>,
    /// `PlanCx::gate_delay`.
    pub(crate) gate_delay: f64,
    pub(crate) caps: LinCaps,
    pub(crate) inds: LinInds,
    pub(crate) cagg: Vec<Agg>,
    pub(crate) lagg: Vec<Agg>,
    /// LU dimension (unknowns without ground).
    pub(crate) n: usize,
    pub(crate) sym: LuSym,
    /// Block-path selection notice (`NOTICE: ...`; log and stderr), when the selector is on.
    pub(crate) lu_notice: Option<String>,
    pub(crate) slot_rc: Vec<(UnknownId, UnknownId)>,
    /// Per slot: diagonal entry?
    pub(crate) slot_diag: Vec<bool>,
    /// All contributions in declaration order (T0 builds its own lists from these).
    pub(crate) contribs: Vec<Contrib>,
    pub(crate) sched: Schedule,
    /// LTE states (q, i): non-excluded linear caps, inductors, nonlinear charges.
    pub(crate) lte: Vec<(u32, u32)>,
    /// Per `lte` entry: the declaring instance (diagnostics only, `Plan::lte_names`).
    pub(crate) lte_inst: Vec<InstId>,
    pub(crate) g8_excluded: usize,
    pub(crate) columns: Vec<String>,
    pub(crate) saves: Vec<SaveCol>,
    /// Per [`SaveCol::Port`]: its recipe.
    pub(crate) port_cols: Vec<PortCol>,
    pub(crate) probes: Probes,
    /// G2 initial envelope per unknown (0 for non-voltage unknowns).
    pub(crate) venv0: Vec<f64>,
    /// Source scale: the G2 envelope base amplitude (largest independent voltage source
    /// amplitude and `.ic` value, at least 1 V); the denominator of the unchecked-step
    /// counter `node_rel_milli_max` (reporting only).
    pub(crate) src_scale: f64,
    pub(crate) pattern_iter_rows: usize,
    pub(crate) pattern_iter_cols: usize,
    /// OP holds (`.nodeset` first, then `.ic`; a later hold of the same row wins).
    pub(crate) holds: Vec<Hold>,
    pub(crate) has_nodeset: bool,
    /// Per slot: has ITER contributions (else materialized at S3).
    pub(crate) slot_iter: Vec<bool>,
    /// Per RHS row (unknown id): has ITER contributions.
    pub(crate) row_iter: Vec<bool>,
    /// Matrix slots per row (CSR over unknown ids 0..n_unk, slots ascending).
    pub(crate) row_ptr: Vec<u32>,
    pub(crate) row_slots: Vec<u32>,
    /// Column (unknown id) of each `row_slots` entry (G17 residual: one gather less).
    pub(crate) row_cols: Vec<u32>,
    /// Core CONST cells of the OP floating-node shunts (written per phase).
    pub(crate) op_shunt_cells: Vec<u32>,
    /// Nodes that got an OP floating shunt (diagnostics, tests).
    pub(crate) floating: Vec<UnknownId>,
    /// LTspice's log lines for the floating components ("WARNING: Node Y is floating."),
    /// then one NOTICE per instance with a NaN port current.
    pub(crate) floating_warnings: Vec<String>,
    /// NOTICE / WARNING lines of the lossy lines, the S-parameter files and the
    /// IBIS parts (`notices` of `rlgc`, `snp` and `ibis` in fs-dev), for every analysis.
    pub(crate) line_notices: Vec<String>,
    /// B sources holding quantised state (`held_state_notices`).
    pub(crate) held_notices: Vec<String>,
    /// `cshunt` capacitors added (one per voltage unknown).
    pub(crate) n_cshunt: usize,
    pub(crate) meta: fs_ir::output::RowMeta,
    /// Small-signal and sweep analyses (`.ac`, `.dc`, `.tf`).
    pub(crate) ss: crate::ac::SmallSignal,
}

impl std::fmt::Debug for Plan {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Plan")
            .field("stats", &self.stats())
            .finish()
    }
}

impl Plan {
    pub fn spec(&self) -> SpecVersion {
        self.spec
    }
    /// Whether LTspice's source scaling (`StepCx::src_lt`, op.rs 9.) can change a
    /// source-stepping solve: the plan has a linear controlled source (`src_scaled`), an
    /// independent current source or a B source with a V/I output.
    pub(crate) fn src_lt_differs(&self) -> bool {
        !self.src_scaled.is_empty()
            || self
                .groups
                .iter()
                .any(|g| matches!(g.kind.key(), "lt:elem:I" | "lt:elem:B:V" | "lt:elem:B:I"))
    }
    /// Whether the transient matrix is a function of the integration coefficient `ag0` only
    /// no ITER contribution reaches the matrix, and every STEP
    /// matrix contribution is a linear C or L aggregate (`cagg`: `ag0*C`, `lagg`: `-ag0*L`,
    /// written by `lin_step` only). CONST cells are fixed within a phase; device STEP cells
    /// (sources, behavioral, lines, machines) may reach the matrix with values of `t` or of
    /// state, so any of them on the matrix fails the test. A pure function of the plan.
    pub(crate) fn step_matrix_dt_only(&self) -> bool {
        let lin: std::collections::HashSet<u32> =
            self.cagg.iter().chain(&self.lagg).map(|g| g.cell).collect();
        self.contribs.iter().all(|c| match (c.target, c.class) {
            (Target::Rhs(_), _) | (Target::Mat(..), Class::Const) => true,
            (Target::Mat(..), Class::Step) => lin.contains(&c.cell),
            (Target::Mat(..), Class::Iter) => false,
        })
    }
    /// Whether the transient runs on the step grid: the grid
    /// is on (`Opts::dt_quant`), the matrix depends only on the step, and the static LU
    /// program has at least `Opts::dt_quant_min` L+U entries. The grid buys factorization
    /// reuse at the price of more (rounded-down) steps; on a small LU a factorization costs
    /// about as much as a cache lookup, so the extra steps are a net loss (6-22 % slower
    /// on 5 decks with 14-429 entries, M4). A pure function of the plan.
    pub(crate) fn step_grid(&self) -> bool {
        self.opts.dt_quant
            && self.step_matrix_dt_only()
            && self.sym.static_counts().0 >= self.opts.dt_quant_min
    }
    /// Saved column names (LTspice style).
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
    pub fn circuit(&self) -> &Circuit {
        &self.circuit
    }
    /// Names of all unknowns including device internals (index 0 = ground).
    pub fn unknown_names(&self) -> &[fs_ir::IStr] {
        &self.unk_name
    }
    /// Diagnostics: per LTE state (`RunStats::lte_trace` `who`), the declaring instance's name
    /// with the kind (`C` linear capacitor, `L` inductor, `Q` device charge).
    pub fn lte_names(&self) -> Vec<String> {
        let nc = self.caps.lte.iter().filter(|&&b| b).count();
        let nl = self.inds.l.len();
        self.lte_inst
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let kind = if k < nc {
                    'C'
                } else if k < nc + nl {
                    'L'
                } else {
                    'Q'
                };
                let n = self
                    .circuit
                    .instances
                    .get(i as usize)
                    .map_or("<core>", |x| x.name.as_str());
                format!("{kind}:{n}")
            })
            .collect()
    }
    /// Diagnostics: per device group, the first instance's name (`G:` prefix).
    pub fn group_names(&self) -> Vec<String> {
        self.groups
            .iter()
            .map(|g| {
                let n = g
                    .insts
                    .first()
                    .and_then(|&i| self.circuit.instances.get(i as usize))
                    .map_or("<core>", |x| x.name.as_str());
                format!("G:{n}+{}", g.insts.len().saturating_sub(1))
            })
            .collect()
    }
    /// Diagnostics: per decision, the declaring instance's name.
    pub fn decision_names(&self) -> Vec<String> {
        self.dec_inst
            .iter()
            .map(|&i| {
                self.circuit
                    .instances
                    .get(i as usize)
                    .map_or("<core>".to_string(), |x| x.name.to_string())
            })
            .collect()
    }
    pub fn has_tran(&self) -> bool {
        self.tran.is_some()
    }
    pub fn has_op(&self) -> bool {
        self.has_op
    }
    /// Output metadata (sent to every sink after `begin`): independent-voltage-source terminal
    /// nodes, per-column "never smoothed" flags, `tstart`.
    pub fn row_meta(&self) -> &fs_ir::output::RowMeta {
        &self.meta
    }
    /// Terminal nodes of independent voltage sources (see [`fs_ir::output::RowMeta`]).
    pub fn vsource_nodes(&self) -> &[String] {
        &self.meta.vsource_nodes
    }
    /// LTspice's log lines for the DC-floating components, one per component in node order
    /// ("WARNING: Node Y is floating.", or "ERROR: Node Y is floating and connected to current
    /// source I1" when a current source lies inside it; LTspice runs on in both cases), then
    /// one NOTICE per X instance whose port current is written as NaN.
    pub fn floating_warnings(&self) -> &[String] {
        &self.floating_warnings
    }
    /// What the data of the lossy lines, the S-parameter files and the IBIS parts need said, in every
    /// analysis: the small-signal runs, which print no floating-node lines, print these.
    pub fn line_notices(&self) -> &[String] {
        &self.line_notices
    }
    /// Static NOTICE lines: B sources whose round()/floor()/ceil()/int() reads their own node
    /// voltage (held discrete state whose flips no step rule locates).
    pub fn held_state_notices(&self) -> &[String] {
        &self.held_notices
    }
    /// Nodes that receive the floating-node shunt (one per DC-floating component; OP and
    /// transient).
    pub fn floating_nodes(&self) -> Vec<&str> {
        self.floating
            .iter()
            .map(|&u| self.unk_name[u as usize].as_str())
            .collect()
    }
    /// Sizes and op counts of the static LU program (read-only; `xtask profile`). Builds the
    /// static program if no Sim has yet; [`Plan::lu_counts`] does not.
    pub fn lu_info(&self) -> lu::ProgramInfo {
        self.sym.info()
    }
    /// L+U entries and factor multiply-add pairs of the static LU program, from S1's layout
    /// without building the program (the CLI's `--jobs` memory estimate).
    pub fn lu_counts(&self) -> (u64, u64) {
        self.sym.static_counts()
    }
    /// The narrow edges of behavioral sources are located (`.options fs_bedge`).
    pub fn edges_located(&self) -> bool {
        self.opts.bedge
    }
    /// The block LU path is in use (`PlanOptions::lu_block`).
    pub fn lu_block(&self) -> bool {
        self.sym.is_block()
    }
    /// The block-path selection notice (`NOTICE: ...`), if the selector was on.
    pub fn lu_notice(&self) -> Option<&str> {
        self.lu_notice.as_deref()
    }
    /// Original structural matrix entries `(row, col)` as unknown ids (both >= 1, ground
    /// excluded; device internals included), sorted, without fill (read-only; `xtask profile`).
    pub fn matrix_entries(&self) -> Vec<(UnknownId, UnknownId)> {
        let mut v: Vec<(UnknownId, UnknownId)> = self
            .slot_rc
            .iter()
            .copied()
            .filter(|&(r, c)| r != 0 && c != 0)
            .collect();
        v.sort_unstable();
        v
    }
    /// Number of device decisions (crossing functions).
    pub fn decisions(&self) -> usize {
        self.n_decisions
    }
    pub fn stats(&self) -> PlanStats {
        PlanStats {
            unknowns: self.n_unk,
            internal_unknowns: self.n_unk - self.circuit.unknowns.len(),
            groups: self.groups.len(),
            cells: self.n_cells,
            slots: self.sym.n_slots(),
            states: self.n_states,
            linear_caps: self.caps.c.len(),
            linear_inds: self.inds.l.len(),
            lte_charges: self.lte.len(),
            g8_excluded: self.g8_excluded,
            n_rows: self.n,
            iter_rows: self.pattern_iter_rows,
            iter_cols: self.pattern_iter_cols,
            holds: self.holds.len(),
            floating: self.floating.len(),
            cshunt: self.n_cshunt,
        }
    }

    /// Re-plan the runtime groups for one engine (deterministic replay of the recorded `PlanCx`
    /// calls; any deviation is an internal error naming the kind).
    pub(crate) fn instantiate_groups(
        &self,
        caches: &fs_dev::api::DevCaches,
    ) -> Result<RuntimeGroups, String> {
        let mut out = Vec::new();
        for (gi, r) in self.groups.iter().enumerate() {
            if !r.runtime {
                continue;
            }
            let mut cx = Replay {
                c: &self.circuit,
                run: self.run,
                log: &r.log,
                pos: 0,
                bad: false,
                caches,
                group_insts: r.orig_insts as usize,
                gate_delay: self.gate_delay,
            };
            let g = r
                .kind
                .plan(&r.insts, &mut cx)
                .map_err(|d| format!("{}: replanning declined: {}", r.kind.key(), d.key))?;
            if cx.bad || cx.pos != r.log.len() {
                return Err(format!(
                    "device kind {} plans non-deterministically",
                    r.kind.key()
                ));
            }
            match g {
                Some(g) => out.push((gi, g)),
                None => return Err(format!("device kind {} returned no group", r.kind.key())),
            }
        }
        Ok(out)
    }
}

struct Replay<'a> {
    c: &'a Circuit,
    run: RunCx,
    log: &'a [Decl],
    pos: usize,
    bad: bool,
    /// The engine's code caches, lent to the groups ([`PlanCx::caches`]).
    caches: &'a fs_dev::api::DevCaches,
    /// `PlanCx::group_insts` of the recipe replayed.
    group_insts: usize,
    gate_delay: f64,
}

impl Replay<'_> {
    fn next(&mut self, want: Decl) -> Decl {
        let rec = self.log.get(self.pos).cloned();
        self.pos += 1;
        let same = match (&rec, &want) {
            (Some(Decl::Matrix(a, b, c, d, _)), Decl::Matrix(e, f, g, h, _)) => {
                (a, b, c, d) == (e, f, g, h)
            }
            (Some(Decl::Rhs(a, b, c, _)), Decl::Rhs(e, f, g, _)) => (a, b, c) == (e, f, g),
            (Some(Decl::Internal(a, b, c, _)), Decl::Internal(e, f, g, _)) => {
                (a, b, c) == (e, f, g)
            }
            (Some(Decl::States(a, b, _)), Decl::States(e, f, _)) => (a, b) == (e, f),
            (Some(Decl::Decision(a, _)), Decl::Decision(e, _)) => a == e,
            (Some(Decl::Crossing(a, _)), Decl::Crossing(e, _)) => a == e,
            (Some(r), w) => r == w,
            (None, _) => false,
        };
        if !same {
            self.bad = true;
        }
        rec.unwrap_or(want)
    }
}

impl PlanCx for Replay<'_> {
    fn gate_delay(&self) -> f64 {
        self.gate_delay
    }
    fn circuit(&self) -> &Circuit {
        self.c
    }
    fn caches(&self) -> fs_dev::api::DevCaches {
        self.caches.clone()
    }
    fn matrix(&mut self, inst: InstId, row: UnknownId, col: UnknownId, class: Class) -> CellId {
        match self.next(Decl::Matrix(inst, row, col, class, 0)) {
            Decl::Matrix(.., c) => c,
            _ => DISCARD,
        }
    }
    fn rhs(&mut self, inst: InstId, row: UnknownId, class: Class) -> CellId {
        match self.next(Decl::Rhs(inst, row, class, 0)) {
            Decl::Rhs(.., c) => c,
            _ => DISCARD,
        }
    }
    fn internal(&mut self, inst: InstId, role: &str, kind: UnknownKind) -> UnknownId {
        match self.next(Decl::Internal(inst, role.to_string(), kind, 0)) {
            Decl::Internal(.., u) => u,
            _ => 0,
        }
    }
    fn states(&mut self, inst: InstId, n: u32) -> StateId {
        match self.next(Decl::States(inst, n, 0)) {
            Decl::States(.., s) => s,
            _ => 0,
        }
    }
    fn charge(&mut self, inst: InstId, q: StateId, i: StateId) {
        self.next(Decl::Charge(inst, q, i));
    }
    fn own_charge(&mut self, inst: InstId, q: StateId) {
        self.next(Decl::OwnCharge(inst, q));
    }
    fn capacitance(&mut self, inst: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool) {
        self.next(Decl::Cap(inst, a, b, c.to_bits(), lte));
    }
    fn inductance(&mut self, inst: InstId, branch: UnknownId, l: f64) {
        self.next(Decl::Ind(inst, branch, l.to_bits()));
    }
    fn mutual(&mut self, inst: InstId, b1: UnknownId, b2: UnknownId, m: f64) {
        self.next(Decl::Mutual(inst, b1, b2, m.to_bits()));
    }
    fn decision(&mut self, inst: InstId) -> DecisionId {
        match self.next(Decl::Decision(inst, 0)) {
            Decl::Decision(_, d) => d,
            _ => 0,
        }
    }
    fn crossing(&mut self, inst: InstId) -> DecisionId {
        match self.next(Decl::Crossing(inst, 0)) {
            Decl::Crossing(_, d) => d,
            _ => 0,
        }
    }
    fn latch(&mut self, inst: InstId, s: StateId) {
        self.next(Decl::Latch(inst, s));
    }
    fn src_scaled(&mut self, inst: InstId, cell: CellId) {
        self.next(Decl::SrcScaled(inst, cell));
    }
    fn capacitance_ic(&mut self, inst: InstId, ic: f64) {
        self.next(Decl::CapIc(inst, ic.to_bits()));
    }
    fn inductance_ic(&mut self, inst: InstId, ic: f64) {
        self.next(Decl::IndIc(inst, ic.to_bits()));
    }
    fn inductance_ic_frac(&mut self, inst: InstId, frac: f64) {
        self.next(Decl::IndIcFrac(inst, frac.to_bits()));
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
    fn group_insts(&self) -> Option<usize> {
        Some(self.group_insts)
    }
}

#[derive(Clone, Copy)]
struct CellDecl {
    target: Target,
    inst: InstId,
    seq: u32,
}

struct CapDecl {
    inst: InstId,
    a: UnknownId,
    b: UnknownId,
    c: f64,
    lte: bool,
    seq: u32,
    ic: Option<f64>,
}

struct IndDecl {
    inst: InstId,
    br: UnknownId,
    l: f64,
    seq: u32,
    ic: Option<f64>,
    /// [`PlanCx::inductance_ic_frac`].
    ic_frac: Option<f64>,
}

struct MutDecl {
    inst: InstId,
    b1: UnknownId,
    b2: UnknownId,
    m: f64,
    seq: u32,
}

struct Planner<'c> {
    c: &'c Circuit,
    run: RunCx,
    group_of: Vec<u32>,
    /// `PlanCx::group_insts` of the group being planned.
    cur_group_insts: usize,
    cur_group: u32,
    log: Vec<Decl>,
    seq: Vec<u32>,
    extra: Vec<(String, UnknownKind)>,
    cells: [Vec<CellDecl>; 3],
    n_states: u32,
    charges: Vec<(StateId, StateId)>,
    /// Per charge: the declaring instance (diagnostics).
    charge_inst: Vec<InstId>,
    caps: Vec<CapDecl>,
    inds: Vec<IndDecl>,
    muts: Vec<MutDecl>,
    decisions: u32,
    /// Per decision: a G4 restart trigger (false for crossing-only decisions).
    g4_mask: Vec<bool>,
    /// Latched-memory state slots (`PlanCx::latch`).
    latch: Vec<StateId>,
    /// Source-stepping scaled CONST cells (`PlanCx::src_scaled`).
    src_scaled: Vec<CellId>,
    /// Per decision: the declaring instance.
    dec_inst: Vec<InstId>,
    /// Per decision: a behavioral expression's decision.
    dec_behav: Vec<bool>,
    /// Per decision: an ideal diode's sharp knee.
    dec_knee: Vec<bool>,
    /// The located decisions (`PlanCx::locate`).
    dec_loc: Vec<u32>,
    dec_gate: Vec<[u32; 2]>,
    gate_delay: f64,
    err: Option<Decline>,
}

impl Planner<'_> {
    fn n_unk(&self) -> u32 {
        (self.c.unknowns.len() + self.extra.len()) as u32
    }
    fn fail(&mut self, inst: InstId, key: &str, msg: String) {
        if self.err.is_none() {
            self.err = Some(Decline::new(key, Some(inst), msg));
        }
    }
    fn check_inst(&mut self, inst: InstId) -> bool {
        if self.group_of.get(inst as usize) != Some(&self.cur_group) {
            self.fail(
                inst,
                "core:plan:foreign-instance",
                format!("declaration for instance {inst} outside the planning group"),
            );
            return false;
        }
        true
    }
    fn check_unk(&mut self, inst: InstId, u: UnknownId) -> bool {
        if u >= self.n_unk() {
            self.fail(
                inst,
                "core:plan:unknown-range",
                format!("unknown {u} out of range"),
            );
            return false;
        }
        true
    }
    fn next_seq(&mut self, inst: InstId) -> u32 {
        let s = self.seq[inst as usize];
        self.seq[inst as usize] += 1;
        s
    }
    fn cell(&mut self, inst: InstId, target: Target, class: Class) -> CellId {
        let seq = self.next_seq(inst);
        let v = &mut self.cells[class_rank(class)];
        v.push(CellDecl { target, inst, seq });
        (v.len() - 1) as CellId
    }
}

impl PlanCx for Planner<'_> {
    fn circuit(&self) -> &Circuit {
        self.c
    }
    fn matrix(&mut self, inst: InstId, row: UnknownId, col: UnknownId, class: Class) -> CellId {
        let ok = self.check_inst(inst) && self.check_unk(inst, row) && self.check_unk(inst, col);
        let id = if !ok || row == 0 || col == 0 {
            DISCARD
        } else {
            self.cell(inst, Target::Mat(row, col), class)
        };
        self.log.push(Decl::Matrix(inst, row, col, class, id));
        id
    }
    fn rhs(&mut self, inst: InstId, row: UnknownId, class: Class) -> CellId {
        let ok = self.check_inst(inst) && self.check_unk(inst, row);
        let id = if !ok || row == 0 {
            DISCARD
        } else {
            self.cell(inst, Target::Rhs(row), class)
        };
        self.log.push(Decl::Rhs(inst, row, class, id));
        id
    }
    fn internal(&mut self, inst: InstId, role: &str, kind: UnknownKind) -> UnknownId {
        self.check_inst(inst);
        if kind == UnknownKind::Ground {
            self.fail(inst, "core:plan:internal-ground", "ground internal".into());
        }
        let u = self.n_unk();
        let name = format!("{}#{}", self.c.instances[inst as usize].name, role);
        self.extra.push((name, kind));
        self.log
            .push(Decl::Internal(inst, role.to_string(), kind, u));
        u
    }
    fn states(&mut self, inst: InstId, n: u32) -> StateId {
        self.check_inst(inst);
        let s = self.n_states;
        self.n_states += n;
        self.log.push(Decl::States(inst, n, s));
        s
    }
    fn charge(&mut self, inst: InstId, q: StateId, i: StateId) {
        self.check_inst(inst);
        if q >= self.n_states || i >= self.n_states {
            self.fail(
                inst,
                "core:plan:state-range",
                "charge state out of range".into(),
            );
        }
        self.charges.push((q, i));
        self.charge_inst.push(inst);
        self.log.push(Decl::Charge(inst, q, i));
    }
    fn own_charge(&mut self, inst: InstId, q: StateId) {
        self.log.push(Decl::OwnCharge(inst, q));
    }
    fn capacitance(&mut self, inst: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool) {
        let ok = self.check_inst(inst) && self.check_unk(inst, a) && self.check_unk(inst, b);
        if !c.is_finite() {
            self.fail(inst, "lt:elem:C:nonfinite", "non-finite capacitance".into());
        }
        if ok {
            // six targets: (a,a) (a,b) (b,a) (b,b) and RHS a, b
            let seq = self.seq[inst as usize];
            self.seq[inst as usize] += 6;
            self.caps.push(CapDecl {
                inst,
                a,
                b,
                c,
                lte,
                seq,
                ic: None,
            });
        }
        self.log.push(Decl::Cap(inst, a, b, c.to_bits(), lte));
    }
    fn inductance(&mut self, inst: InstId, branch: UnknownId, l: f64) {
        let ok = self.check_inst(inst) && self.check_unk(inst, branch);
        if !l.is_finite() {
            self.fail(inst, "lt:elem:L:nonfinite", "non-finite inductance".into());
        }
        if branch == 0 {
            self.fail(
                inst,
                "core:plan:inductor-branch",
                "inductor branch is ground".into(),
            );
        } else if ok {
            // two targets: (br,br) and RHS br
            let seq = self.seq[inst as usize];
            self.seq[inst as usize] += 2;
            self.inds.push(IndDecl {
                inst,
                br: branch,
                l,
                seq,
                ic: None,
                ic_frac: None,
            });
        }
        self.log.push(Decl::Ind(inst, branch, l.to_bits()));
    }
    fn mutual(&mut self, inst: InstId, b1: UnknownId, b2: UnknownId, m: f64) {
        let ok = self.check_inst(inst) && self.check_unk(inst, b1) && self.check_unk(inst, b2);
        if !m.is_finite() {
            self.fail(
                inst,
                "lt:elem:K:nonfinite",
                "non-finite mutual inductance".into(),
            );
        }
        if b1 == 0 || b2 == 0 || b1 == b2 {
            self.fail(
                inst,
                "core:plan:mutual-branch",
                "invalid mutual branches".into(),
            );
        } else if ok {
            let seq = self.seq[inst as usize];
            self.seq[inst as usize] += 2;
            self.muts.push(MutDecl {
                inst,
                b1,
                b2,
                m,
                seq,
            });
        }
        self.log.push(Decl::Mutual(inst, b1, b2, m.to_bits()));
    }
    fn decision(&mut self, inst: InstId) -> DecisionId {
        self.check_inst(inst);
        let d = self.decisions;
        self.decisions += 1;
        self.g4_mask.push(true);
        self.dec_inst.push(inst);
        self.dec_behav.push(false);
        self.dec_knee.push(false);
        self.log.push(Decl::Decision(inst, d));
        d
    }
    fn behavioral_decision(&mut self, inst: InstId) -> DecisionId {
        let d = self.decision(inst);
        if let Some(b) = self.dec_behav.last_mut() {
            *b = true;
        }
        d
    }
    fn locate(&mut self, d: DecisionId) {
        self.dec_loc.push(d);
    }
    fn locate_gate(&mut self, d: DecisionId, out: DecisionId) {
        self.dec_gate.push([d, out]);
    }
    fn gate_delay(&self) -> f64 {
        self.gate_delay
    }
    fn knee_decision(&mut self, inst: InstId) -> DecisionId {
        let d = self.decision(inst);
        if let Some(b) = self.dec_knee.last_mut() {
            *b = true;
        }
        d
    }
    fn crossing(&mut self, inst: InstId) -> DecisionId {
        self.check_inst(inst);
        let d = self.decisions;
        self.decisions += 1;
        self.g4_mask.push(false);
        self.dec_inst.push(inst);
        self.dec_behav.push(false);
        self.dec_knee.push(false);
        self.log.push(Decl::Crossing(inst, d));
        d
    }
    fn latch(&mut self, inst: InstId, s: StateId) {
        self.check_inst(inst);
        self.latch.push(s);
        self.log.push(Decl::Latch(inst, s));
    }
    fn src_scaled(&mut self, inst: InstId, cell: CellId) {
        self.check_inst(inst);
        if cell != DISCARD {
            self.src_scaled.push(cell);
        }
        self.log.push(Decl::SrcScaled(inst, cell));
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
    fn group_insts(&self) -> Option<usize> {
        Some(self.cur_group_insts)
    }
    fn capacitance_ic(&mut self, inst: InstId, ic: f64) {
        self.check_inst(inst);
        if !ic.is_finite() {
            self.fail(inst, "lt:elem:C:ic", "non-finite capacitor IC".into());
        }
        match self.caps.iter_mut().rev().find(|c| c.inst == inst) {
            Some(c) => c.ic = Some(ic),
            None => self.fail(
                inst,
                "core:plan:ic-without-capacitance",
                "capacitance_ic before capacitance".into(),
            ),
        }
        self.log.push(Decl::CapIc(inst, ic.to_bits()));
    }
    fn inductance_ic(&mut self, inst: InstId, ic: f64) {
        self.check_inst(inst);
        if !ic.is_finite() {
            self.fail(inst, "lt:elem:L:ic", "non-finite inductor IC".into());
        }
        match self.inds.iter_mut().rev().find(|l| l.inst == inst) {
            Some(l) => l.ic = Some(ic),
            None => self.fail(
                inst,
                "core:plan:ic-without-inductance",
                "inductance_ic before inductance".into(),
            ),
        }
        self.log.push(Decl::IndIc(inst, ic.to_bits()));
    }
    fn inductance_ic_frac(&mut self, inst: InstId, frac: f64) {
        self.check_inst(inst);
        if !(0.0..=1.0).contains(&frac) {
            self.fail(
                inst,
                "core:plan:ic-frac",
                format!("inductor ic share {frac} outside [0, 1]"),
            );
        }
        match self.inds.iter_mut().rev().find(|l| l.inst == inst) {
            Some(l) if l.ic.is_some() => l.ic_frac = Some(frac),
            _ => self.fail(
                inst,
                "core:plan:ic-frac-without-ic",
                "inductance_ic_frac before inductance_ic".into(),
            ),
        }
        self.log.push(Decl::IndIcFrac(inst, frac.to_bits()));
    }
}

fn kind_key(k: InstKind) -> String {
    format!("core:nokind:{k:?}")
}

/// Plan a circuit with the default device registry.
pub fn plan(c: &Circuit, o: &PlanOptions) -> Result<Plan, Decline> {
    plan_with(c, o, fs_dev::registry())
}

/// [`plan`] of a shared circuit: the plan keeps a reference instead of a copy (the IR of a big
/// deck is a large part of its working memory).
pub fn plan_shared(c: &Arc<Circuit>, o: &PlanOptions) -> Result<Plan, Decline> {
    plan_inner(c, || Arc::clone(c), o, fs_dev::registry(), None)
}

/// [`plan_shared`] with the structure cache of the run (`.step` points): the S1
/// analysis comes from `cache` when an earlier plan had the same LU inputs. Bitwise the same
/// plan as [`plan_shared`].
pub fn plan_shared_cached(
    c: &Arc<Circuit>,
    o: &PlanOptions,
    cache: &crate::StepCache,
) -> Result<Plan, Decline> {
    plan_inner(c, || Arc::clone(c), o, fs_dev::registry(), Some(cache))
}

/// Plan with an explicit registry (tests, alternative device sets). First match wins.
pub fn plan_with(
    c: &Circuit,
    o: &PlanOptions,
    reg: &[&'static dyn DeviceKind],
) -> Result<Plan, Decline> {
    plan_inner(c, || Arc::new(c.clone()), o, reg, None)
}

/// Width of the bracket of a located crossing with `fs_bloc=2` (else tran.rs `BLOC_BRACKET_REL`):
/// the end of a period must follow its start smoothly, and an edge that lies half a bracket late moves with the step it was found in (1e-2: 100 times the noise of 1e-3;
/// 1e-4: the settled state of a converter 5 times nearer to the exact one, 0.7 % more points).
pub(crate) const BLOC_BRACKET_REL_GATES: f64 = 1e-4;

/// `.options fs_bloc=2`: a part without `Td` that reads the solution being computed can switch off
/// what made it switch, and no step has a solution then (a latch that is reset by the current it
/// ends). It switches this long after its input crossed instead: 1e-4 of the longest step, the
/// bracket the crossing is located in, and in a run of unknown time scale at most 10 ps.
fn gate_delay(c: &Circuit, o: &Opts, tran: Option<TranSpec>) -> f64 {
    let (Some(t), 2) = (tran, o.bloc) else {
        return 0.0;
    };
    let longest = fs_spec::wave::lt_maxstep(Some(t.tstop), t.tmax, o.maxstep);
    BLOC_BRACKET_REL_GATES
        * match &c.pop {
            Some(p) => fs_spec::fmin(longest, p.maxperiod / crate::pop::PARTS),
            None => fs_spec::fmin(longest, 1e-7),
        }
}

/// The planner; `keep` yields the circuit the plan holds (called once, after the plan succeeded).
fn plan_inner(
    c: &Circuit,
    keep: impl FnOnce() -> Arc<Circuit>,
    o: &PlanOptions,
    reg: &[&'static dyn DeviceKind],
    cache: Option<&crate::StepCache>,
) -> Result<Plan, Decline> {
    if let Some(n) = crate::transtate::injected(c)? {
        let n = Arc::new(n);
        let keep: Box<dyn FnOnce() -> Arc<Circuit>> = Box::new({
            let n = Arc::clone(&n);
            || n
        });
        return plan_inner(&n, keep, o, reg, cache);
    }
    // 9.1: IR valid
    c.validate()
        .map_err(|m| Decline::new("ir:invalid", None, m))?;
    let opts = Opts::resolve(c)?;
    let (tran, has_op) = analyses(c)?;
    let ss = crate::ac::SmallSignal::resolve(c)?;
    // a single `.dc temp` level runs as `.op` points (`crate::sweep::is_dc_temp`)
    if tran.is_none() && !has_op && !ss.any() && !crate::sweep::is_dc_temp(c) {
        return Err(Decline::new("core:noanalysis", None, "no .tran or .op"));
    }
    // `.ic` without `uic` and `.nodeset` hold node rows in the OP (Hold); only voltage nodes
    let uic = tran.is_some_and(|t| t.uic);
    let hold_ok = |list: &[(UnknownId, f64)], key: &str| -> Result<(), Decline> {
        for &(u, v) in list {
            let kind = c.unknowns[u as usize].kind;
            if !matches!(kind, UnknownKind::Node | UnknownKind::Internal) {
                return Err(Decline::new(
                    format!("{key}:branch"),
                    None,
                    format!(
                        "{key}: only node voltages can be held in the OP ({})",
                        c.unknowns[u as usize].name
                    ),
                ));
            }
            if !v.is_finite() {
                return Err(Decline::new(
                    format!("{key}:invalid"),
                    None,
                    "non-finite value",
                ));
            }
        }
        Ok(())
    };
    hold_ok(&c.nodeset, "lt:nodeset")?;
    // `.hb` loads many points in turn: a record of the last evaluation belongs to one point; its
    // settled state has no initial conditions (hb/mod.rs `ic_note`)
    let hb = ss.hb.is_some();
    if !uic && !hb {
        hold_ok(&c.ic, "lt:ic")?;
    }
    let run = RunCx {
        temp: c.temp,
        tnom: opts.tnom,
        gmin: opts.gmin,
        reltol: opts.reltol,
        abstol: opts.abstol,
        vntol: opts.vntol,
        tstep: tran.map_or(0.0, |t| t.tstep),
        // (the length of the run a saved state comes from: limits scaled with it stay)
        tstop: tran.and_then(|_| c.tran_scale()).map_or(0.0, |s| s.0),
        uic: tran.is_some_and(|t| t.uic),
        trtol: opts.trtol,
        op_ic: !c.analyses.iter().any(|a| {
            matches!(
                a,
                fs_ir::Analysis::Dc { .. }
                    | fs_ir::Analysis::Tf { .. }
                    | fs_ir::Analysis::Hb { .. }
            )
        }),
        conv_volt: opts.dvconv,
        wave_lte: false,
        bypass: if hb { 0.0 } else { opts.bypass },
        bypass_bsim3: if hb { 0.0 } else { opts.bypass_bsim3 },
        bypass_bjt: if hb { 0.0 } else { opts.bypass_bjt },
        bypass_diode: if hb { 0.0 } else { opts.bypass_diode },
        bypass_mos1: if hb { 0.0 } else { opts.bypass_mos1 },
        bypass_iter1: opts.bypass_iter1,
        fastexp: opts.fastexp,
        latent_bsim3: opts.latent_bsim3,
        s1_lanes: opts.s1_lanes,
    };

    // Registry walk and grouping: groups in order of their first instance; instances in
    // canonical order within each group.
    let ni = c.instances.len();
    let mut group_of = vec![u32::MAX; ni];
    let mut recipes: Vec<GroupRecipe> = Vec::new();
    let mut index: HashMap<(usize, u64), usize> = HashMap::default();
    for i in 0..ni as InstId {
        let k = reg.iter().position(|k| k.handles(c, i)).ok_or_else(|| {
            Decline::new(
                kind_key(c.instances[i as usize].kind),
                Some(i),
                "no device kind implements this instance",
            )
        })?;
        let key = (k, reg[k].group_key(c, i));
        let gi = *index.entry(key).or_insert_with(|| {
            recipes.push(GroupRecipe {
                kind: reg[k],
                insts: Vec::new(),
                runtime: false,
                nonlinear: false,
                log: Vec::new(),
                probes: Vec::new(),
                ac: fs_dev::api::AcSupport::No,
                ac_probes: Vec::new(),
                ac_probe_cells: Vec::new(),
                probes_from_cells: false,
                probe_caps: Vec::new(),
                noise: false,
                noise_names: Vec::new(),
                orig: recipes.len() as u32,
                span: [(0, 0); 3],
                orig_insts: 0,
            });
            recipes.len() - 1
        });
        recipes[gi].insts.push(i);
        group_of[i as usize] = gi as u32;
    }
    // MT-1: split big groups into consecutive chunks (`mt::chunk_size`; fixed by the plan, the
    // same for every thread count that uses it), so several threads can evaluate one group.
    // Chunks stay adjacent and keep the instance order, so the declaration order of cells,
    // states and decisions (and with it every result) is unchanged.
    for r in recipes.iter_mut() {
        r.orig_insts = r.insts.len() as u32;
    }
    let mt_work: u64 = recipes
        .iter()
        .map(|r| r.insts.len() as u64 * crate::mt::kind_cost(r.kind.key()))
        .sum();
    if let Some(chunk) = crate::mt::chunk_size(ni, mt_work) {
        let mut out: Vec<GroupRecipe> = Vec::with_capacity(recipes.len());
        for r in recipes.drain(..) {
            if r.insts.len() <= chunk || r.kind.whole() {
                out.push(r);
                continue;
            }
            for part in r.insts.chunks(chunk) {
                let mut c2 = r.clone_empty();
                c2.insts = part.to_vec();
                out.push(c2);
            }
        }
        recipes = out;
        for (gi, r) in recipes.iter().enumerate() {
            for &i in &r.insts {
                group_of[i as usize] = gi as u32;
            }
        }
    }
    // 9.1: every instance owned by exactly one group
    debug_assert!(group_of.iter().all(|&g| g != u32::MAX));

    let mut pl = Planner {
        c,
        run,
        group_of,
        cur_group: 0,
        cur_group_insts: 0,
        log: Vec::new(),
        seq: vec![0; ni],
        extra: Vec::new(),
        cells: [
            vec![CellDecl {
                target: Target::Rhs(0),
                inst: u32::MAX,
                seq: 0,
            }],
            vec![CellDecl {
                target: Target::Rhs(0),
                inst: u32::MAX,
                seq: 0,
            }],
            vec![CellDecl {
                target: Target::Rhs(0),
                inst: u32::MAX,
                seq: 0,
            }],
        ],
        n_states: 0,
        charges: Vec::new(),
        charge_inst: Vec::new(),
        caps: Vec::new(),
        inds: Vec::new(),
        muts: Vec::new(),
        decisions: 0,
        g4_mask: Vec::new(),
        latch: Vec::new(),
        src_scaled: Vec::new(),
        dec_inst: Vec::new(),
        dec_behav: Vec::new(),
        dec_knee: Vec::new(),
        dec_loc: Vec::new(),
        dec_gate: Vec::new(),
        gate_delay: gate_delay(c, &opts, tran),
        err: None,
    };
    for (gi, r) in recipes.iter_mut().enumerate() {
        pl.cur_group = gi as u32;
        pl.cur_group_insts = r.orig_insts as usize;
        pl.log.clear();
        let at = (pl.cells[2].len() as u32, pl.n_states, pl.decisions);
        let g = r.kind.plan(&r.insts, &mut pl)?;
        r.span = [
            (at.0, pl.cells[2].len() as u32),
            (at.1, pl.n_states),
            (at.2, pl.decisions),
        ];
        if let Some(e) = pl.err.take() {
            return Err(e);
        }
        r.runtime = g.is_some();
        if let Some(g) = &g {
            g.current_probes(&mut |i, n| r.probes.push((i, n)));
            r.ac = g.ac_support();
            r.ac_probes = (0..r.probes.len())
                .map(|k| match g.ac_probe(k) {
                    fs_dev::api::AcProbe::Terminal(t) => {
                        let inst = &c.instances[r.probes[k].0 as usize];
                        match inst.terminals.get(t) {
                            Some(&u) => fs_dev::api::AcProbe::Unknown(u, f64::NAN),
                            None => fs_dev::api::AcProbe::None,
                        }
                    }
                    p => p,
                })
                .collect();
            r.ac_probe_cells = (0..r.probes.len())
                .map(|k| {
                    let mut v = Vec::new();
                    if r.ac_probes[k] == fs_dev::api::AcProbe::Cells {
                        g.ac_probe_cells(k, &mut |cls, cell, sg| v.push((cls, cell, sg)));
                    }
                    v
                })
                .collect();
            for k in 0..r.probes.len() {
                g.probe_caps(k, &mut |j, sg| r.probe_caps.push((k as u32, j, sg)));
            }
            r.probes_from_cells = g.probes_from_cells() && !r.probes.is_empty();
            r.noise = g.noise_support();
            g.noise_names(&mut |i, n| r.noise_names.push((i, n)));
            if (ss.ac.is_some() || ss.noise.is_some()) && r.ac == fs_dev::api::AcSupport::No {
                return Err(Decline::new(
                    format!("core:ac:{}", r.kind.key()),
                    r.insts.first().copied(),
                    "this device kind has no small-signal (AC) stamp",
                ));
            }
            if c.wants_noise() && !r.noise {
                return Err(Decline::new(
                    format!("core:noise:{}", r.kind.key()),
                    r.insts.first().copied(),
                    if ss.noise.is_some() {
                        "this device kind has no noise sources (.noise)"
                    } else {
                        "this device kind has no noise sources (noise parameters of a network)"
                    },
                ));
            }
        }
        r.nonlinear = pl.log.iter().any(|d| {
            matches!(
                d,
                Decl::Matrix(.., Class::Iter, _)
                    | Decl::Rhs(.., Class::Iter, _)
                    | Decl::States(..)
                    | Decl::Charge(..)
            )
        });
        r.log = std::mem::take(&mut pl.log);
    }
    finish(c, keep, o, opts, run, tran, has_op, recipes, pl, ss, cache)
}

#[allow(clippy::too_many_arguments)]
fn finish(
    c: &Circuit,
    keep: impl FnOnce() -> Arc<Circuit>,
    o: &PlanOptions,
    opts: Opts,
    run: RunCx,
    tran: Option<TranSpec>,
    has_op: bool,
    groups: Vec<GroupRecipe>,
    mut pl: Planner,
    ss: crate::ac::SmallSignal,
    cache: Option<&crate::StepCache>,
) -> Result<Plan, Decline> {
    let n_unk = pl.n_unk() as usize;
    let mut unk_kind: Vec<UnknownKind> = c.unknowns.iter().map(|u| u.kind).collect();
    let mut unk_name: Vec<fs_ir::IStr> = c.unknowns.iter().map(|u| u.name.clone()).collect();
    for (name, k) in &pl.extra {
        unk_name.push(name.clone().into());
        unk_kind.push(*k);
    }
    if n_unk < 2 {
        return Err(Decline::new("core:empty", None, "circuit has no unknowns"));
    }
    let mut nojac_unk = vec![false; unk_kind.len()];
    for i in &c.instances {
        if matches!(i.kind, InstKind::BehavioralV | InstKind::BehavioralI)
            && i.params.iter().any(|p| p.key == "nojacob")
        {
            for &u in i.terminals.iter().chain(i.branch.iter()) {
                if u != 0 {
                    nojac_unk[u as usize] = true;
                }
            }
        }
    }

    let n_dev_cells = [pl.cells[0].len(), pl.cells[1].len(), pl.cells[2].len()];
    let mut n_states = pl.n_states;
    let ni = c.instances.len() as InstId;

    // `cshunt` (LTspice honours it, probe tests/decks/core/cshunt): a capacitor
    // from every voltage unknown (netlist, parasitic and device-internal nodes) to ground,
    // declared after all instances at canonical position (n_inst, 6*(u-1)), excluded from LTE.
    let mut n_cshunt = 0;
    if opts.cshunt > 0.0 {
        for u in 1..n_unk as u32 {
            if matches!(
                unk_kind[u as usize],
                UnknownKind::Node | UnknownKind::Internal
            ) {
                pl.caps.push(CapDecl {
                    inst: ni,
                    a: u,
                    b: 0,
                    c: opts.cshunt,
                    lte: false,
                    seq: 6 * (u - 1),
                    ic: None,
                });
                n_cshunt += 1;
            }
        }
    }

    // Linear capacitors: states, history cells, aggregates.
    let mut caps = LinCaps::default();
    let ncap = pl.caps.len() as u32;
    caps.q_base = n_states;
    caps.i_base = n_states + ncap;
    n_states += 2 * ncap;
    let mut cmap: BTreeMap<(u32, u32), PosList> = BTreeMap::new();
    let caps_decl = std::mem::take(&mut pl.caps);
    for cd in &caps_decl {
        let (a, b, cc, s) = (cd.a, cd.b, cd.c, cd.seq);
        for (k, (r, col, v)) in [(a, a, cc), (a, b, -cc), (b, a, -cc), (b, b, cc)]
            .into_iter()
            .enumerate()
        {
            if r != 0 && col != 0 {
                cmap.entry((r, col))
                    .or_default()
                    .push(((cd.inst, s + k as u32), v));
            }
        }
        let ca = if a != 0 {
            pl.cell_core(Class::Step, Target::Rhs(a), cd.inst, s + 4)
        } else {
            DISCARD
        };
        let cb = if b != 0 {
            pl.cell_core(Class::Step, Target::Rhs(b), cd.inst, s + 5)
        } else {
            DISCARD
        };
        caps.a.push(a);
        caps.b.push(b);
        caps.c.push(cc);
        caps.inst.push(cd.inst);
        caps.cell_a.push(ca);
        caps.cell_b.push(cb);
        caps.lte.push(cd.lte);
        caps.ic.push(cd.ic.unwrap_or(f64::NAN));
    }
    let mut cagg = Vec::new();
    for ((r, col), mut list) in cmap {
        list.sort_by_key(|x| x.0);
        let mut sum = 0.0;
        for &(_, v) in &list {
            sum += v;
        }
        let mut op_sum: Option<f64> = None;
        for &((inst, _), v) in &list {
            let user = c
                .instances
                .get(inst as usize)
                .is_some_and(|i| i.kind == InstKind::Capacitor);
            if user {
                op_sum = Some(op_sum.unwrap_or(0.0) + v);
            }
        }
        let (inst, seq) = list[0].0;
        let cell = pl.cell_core(Class::Step, Target::Mat(r, col), inst, seq);
        cagg.push(Agg { cell, sum, op_sum });
    }

    // Linear inductors and mutuals.
    let mut inds = LinInds::default();
    let nind = pl.inds.len() as u32;
    inds.phi_base = n_states;
    inds.v_base = n_states + nind;
    n_states += 2 * nind;
    let mut lmap: BTreeMap<(u32, u32), PosList> = BTreeMap::new();
    let inds_decl = std::mem::take(&mut pl.inds);
    let muts_decl = std::mem::take(&mut pl.muts);
    let mut br_ind: HashMap<u32, usize> = HashMap::default();
    for (k, id) in inds_decl.iter().enumerate() {
        if br_ind.insert(id.br, k).is_some() {
            return Err(Decline::new(
                "core:plan:inductor-branch",
                Some(id.inst),
                "two inductances on one branch",
            ));
        }
        lmap.entry((id.br, id.br))
            .or_default()
            .push(((id.inst, id.seq), id.l));
        let cell = pl.cell_core(Class::Step, Target::Rhs(id.br), id.inst, id.seq + 1);
        inds.br.push(id.br);
        inds.l.push(id.l);
        inds.inst.push(id.inst);
        inds.cell.push(cell);
        inds.ic.push(id.ic.unwrap_or(f64::NAN));
        inds.ic_frac.push(id.ic_frac.unwrap_or(f64::NAN));
        inds.any_ic_frac |= id.ic_frac.is_some();
    }
    // per inductor: ((inst, seq), M, other branch)
    type MutList = Vec<((InstId, u32), f64, u32)>;
    let mut per_ind: Vec<MutList> = vec![Vec::new(); inds_decl.len()];
    for md in &muts_decl {
        let (Some(&k1), Some(&k2)) = (br_ind.get(&md.b1), br_ind.get(&md.b2)) else {
            return Err(Decline::new(
                "core:plan:mutual-branch",
                Some(md.inst),
                "mutual inductance on a branch without inductance",
            ));
        };
        lmap.entry((md.b1, md.b2))
            .or_default()
            .push(((md.inst, md.seq), md.m));
        lmap.entry((md.b2, md.b1))
            .or_default()
            .push(((md.inst, md.seq + 1), md.m));
        per_ind[k1].push(((md.inst, md.seq), md.m, md.b2));
        per_ind[k2].push(((md.inst, md.seq + 1), md.m, md.b1));
    }
    inds.mptr.push(0);
    for list in &mut per_ind {
        list.sort_by_key(|x| x.0);
        for &(_, m, other) in list.iter() {
            inds.m.push(m);
            inds.other.push(other);
        }
        inds.mptr.push(inds.m.len() as u32);
    }
    let mut lagg = Vec::new();
    for ((r, col), mut list) in lmap {
        list.sort_by_key(|x| x.0);
        let mut sum = 0.0;
        for &(_, v) in &list {
            sum += v;
        }
        let (inst, seq) = list[0].0;
        let cell = pl.cell_core(Class::Step, Target::Mat(r, col), inst, seq);
        lagg.push(Agg {
            cell,
            sum,
            op_sum: None,
        });
    }

    // OP floating-node shunts: one core CONST cell per DC-floating component
    // at canonical position (n_inst + 1, u), written per phase by the engine.
    let floating = floating_nodes(c);
    let mut op_shunt_cells = Vec::new();
    for &u in &floating {
        op_shunt_cells.push(pl.cell_core(Class::Const, Target::Mat(u, u), ni + 1, u));
    }
    if tran.is_some() {
        if let Some(u) = cap_island(c) {
            return Err(Decline::new(
                "lt:floating:island",
                None,
                format!(
                    "node {} belongs to an island of capacitors/current sources without any \
                     path to ground: the transient matrix is singular (LTspice: \"Singular \
                     matrix\")",
                    c.unknowns[u as usize].name
                ),
            ));
        }
    }

    // OP holds: `.nodeset` first, then `.ic` (without uic); the last value per row wins
    let mut hold_rows: Vec<(UnknownId, f64, bool)> = Vec::new();
    let mut add_hold = |u: UnknownId, v: f64, nodeset: bool| {
        if let Some(h) = hold_rows.iter_mut().find(|h| h.0 == u && h.2 == nodeset) {
            h.1 = v;
        } else {
            hold_rows.push((u, v, nodeset));
        }
    };
    for &(u, v) in &c.nodeset {
        add_hold(u, v, true);
    }
    if !run.uic && (tran.is_some() || run.op_ic) {
        for &(u, v) in &c.ic {
            add_hold(u, v, false);
        }
    }

    // Pattern and ITER partition.
    let n = n_unk - 1;
    let mut entries = Vec::new();
    let mut nl_row = vec![false; n];
    let mut nl_col = vec![false; n];
    for (cls, list) in pl.cells.iter().enumerate() {
        for cd in &list[1..] {
            match cd.target {
                Target::Mat(r, col) => {
                    entries.push((r - 1, col - 1));
                    if cls == 2 {
                        nl_row[r as usize - 1] = true;
                        nl_col[col as usize - 1] = true;
                    }
                }
                Target::Rhs(r) => {
                    if cls == 2 {
                        nl_row[r as usize - 1] = true;
                    }
                }
            }
        }
    }
    // Held rows change per iteration (nodeset release) or per phase: make the whole row and
    // every column it touches N, so the per-step L factorization never reads held values
    // (partial refactorization), and make sure the diagonal exists.
    for &(u, _, _) in &hold_rows {
        let r = u - 1;
        entries.push((r, r));
        nl_row[r as usize] = true;
        for &(er, ec) in entries.iter() {
            if er == r {
                nl_col[ec as usize] = true;
            }
        }
    }
    crate::net::pattern(c, &mut entries);
    let pattern = fs_lu::Pattern {
        n,
        entries,
        nonlinear_row: nl_row,
        nonlinear_col: nl_col,
    };
    let pattern_iter_rows = pattern.nonlinear_row.iter().filter(|&&b| b).count();
    let pattern_iter_cols = pattern.nonlinear_col.iter().filter(|&&b| b).count();
    let (sym, lu_notice) = lu_structure(c, o, &opts, &pattern, &unk_kind, &unk_name, cache)?;
    let n_slots = sym.n_slots();
    let mut slot_rc = vec![(0, 0); n_slots];
    let mut slot_diag = vec![false; n_slots];
    let mut ent = pattern.entries.clone();
    ent.sort_unstable();
    ent.dedup();
    for &(r, col) in &ent {
        let s = sym.slot(r, col).expect("pattern entry has a slot") as usize;
        slot_rc[s] = (r + 1, col + 1);
        slot_diag[s] = r == col;
    }

    // Contributions (declaration order) and the T1 schedule.
    let mut contribs = Vec::new();
    for (cls, list) in pl.cells.iter().enumerate() {
        let class = [Class::Const, Class::Step, Class::Iter][cls];
        for (cell, cd) in list.iter().enumerate().skip(1) {
            let index = match cd.target {
                Target::Mat(r, col) => sym.slot(r - 1, col - 1).expect("slot"),
                Target::Rhs(r) => r,
            };
            contribs.push(Contrib {
                class,
                cell: cell as u32,
                target: cd.target,
                index,
                inst: cd.inst,
                seq: cd.seq,
            });
        }
    }
    let sched = build_schedule(&contribs, n_slots, n_unk);
    // 9.1: the fold schedule covers every non-ground contribution exactly once
    let n_cells = [pl.cells[0].len(), pl.cells[1].len(), pl.cells[2].len()];
    for (cls, &nc) in n_cells.iter().enumerate() {
        let mut seen = vec![0u8; nc];
        for csr in [&sched.mat[cls], &sched.rhs[cls]] {
            for &cell in &csr.cell {
                seen[cell as usize] += 1;
            }
        }
        if seen[0] != 0 || seen[1..].iter().any(|&k| k != 1) {
            return Err(Decline::new(
                "core:internal:schedule",
                None,
                "fold schedule does not cover every contribution exactly once",
            ));
        }
    }
    let mut slot_iter = vec![false; n_slots];
    for &s in &sched.iter_slots {
        slot_iter[s as usize] = true;
    }
    let mut row_iter = vec![false; n_unk];
    for &r in &sched.iter_rows {
        row_iter[r as usize] = true;
    }
    // slots per row (ascending slot index): G7 residual bound and holds
    let mut row_ptr = vec![0u32; n_unk + 1];
    for &(r, _) in &slot_rc {
        row_ptr[r as usize + 1] += 1;
    }
    for k in 0..n_unk {
        row_ptr[k + 1] += row_ptr[k];
    }
    let mut row_slots = vec![0u32; row_ptr[n_unk] as usize];
    let mut fill = row_ptr.clone();
    for (s, &(r, _)) in slot_rc.iter().enumerate() {
        row_slots[fill[r as usize] as usize] = s as u32;
        fill[r as usize] += 1;
    }
    let row_cols: Vec<u32> = row_slots.iter().map(|&s| slot_rc[s as usize].1).collect();
    let mut holds = Vec::new();
    for &(u, value, nodeset) in &hold_rows {
        let rs = &row_slots[row_ptr[u as usize] as usize..row_ptr[u as usize + 1] as usize];
        let big = rs
            .iter()
            .any(|&s| unk_kind[slot_rc[s as usize].1 as usize] == UnknownKind::Branch);
        let diag = sym
            .slot(u - 1, u - 1)
            .expect("held diagonal is in the pattern");
        let zero = rs
            .iter()
            .copied()
            .filter(|&s| {
                let col = slot_rc[s as usize].1;
                s != diag && unk_kind[col as usize] != UnknownKind::Branch
            })
            .collect();
        holds.push(Hold {
            row: u,
            value,
            big,
            diag,
            zero,
            nodeset,
        });
    }
    let has_nodeset = holds.iter().any(|h| h.nodeset);
    let cell_inst = [
        pl.cells[0].iter().map(|c| c.inst).collect(),
        pl.cells[1].iter().map(|c| c.inst).collect(),
        pl.cells[2].iter().map(|c| c.inst).collect(),
    ];
    // G7 per-device waiver: per instance, the distinct columns of its ITER matrix cells (the
    // unknowns its linearization, and so its own convergence test, depends on), ascending
    let (iter_cols_ptr, iter_cols) = {
        let n_inst = c.instances.len();
        let mut per: Vec<Vec<UnknownId>> = vec![Vec::new(); n_inst];
        for cd in &pl.cells[class_rank(Class::Iter)] {
            if let Target::Mat(_, col) = cd.target {
                if col != 0 && (cd.inst as usize) < n_inst {
                    per[cd.inst as usize].push(col);
                }
            }
        }
        let mut ptr = Vec::with_capacity(n_inst + 1);
        let mut flat = Vec::new();
        ptr.push(0u32);
        for mut v in per {
            v.sort_unstable();
            v.dedup();
            flat.extend(v);
            ptr.push(flat.len() as u32);
        }
        (ptr, flat)
    };

    // G8: source-defined nodes, transitively from ground.
    let mut defined = vec![false; n_unk];
    defined[0] = true;
    loop {
        let mut changed = false;
        for inst in &c.instances {
            let ideal_v = matches!(
                inst.kind,
                InstKind::Vsource | InstKind::Vcvs | InstKind::Ccvs | InstKind::BehavioralV
            ) && !inst.flags.sensed_i
                && !fs_dev::params::num(&inst.params, "rser").is_some_and(|r| r != 0.0)
                && inst.terminals.len() >= 2;
            if !ideal_v {
                continue;
            }
            let (p, q) = (inst.terminals[0] as usize, inst.terminals[1] as usize);
            if defined[p] != defined[q] {
                defined[p] = true;
                defined[q] = true;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    let mut lte = Vec::new();
    let mut lte_inst = Vec::new();
    let mut g8_excluded = 0;
    for k in 0..caps.c.len() {
        let imposed = defined[caps.a[k] as usize] && defined[caps.b[k] as usize];
        if imposed {
            g8_excluded += 1;
        }
        if imposed || !caps.lte[k] {
            caps.lte[k] = false;
            continue;
        }
        lte.push((caps.q_base + k as u32, caps.i_base + k as u32));
        lte_inst.push(caps.inst[k]);
    }
    for k in 0..inds.l.len() as u32 {
        lte.push((inds.phi_base + k, inds.v_base + k));
        lte_inst.push(inds.inst[k as usize]);
    }
    lte.extend(pl.charges.iter().copied());
    lte_inst.extend(pl.charge_inst.iter().copied());

    // Output columns, in LTspice's order (probes devprobe/of3_order*, of3_sv_*,
    // of3_vorder_op, of3_xs_*): the node voltages in unknown order (first appearance), then the
    // element currents grouped by element type in LTspice's type order (`lt_type_rank`), within
    // a type by model in first-use order, the instances in netlist order (subcircuit contents in
    // place), a device's terminal currents in LTspice's kind order (`fs_ir::term_currents`);
    // the subcircuit port currents `Ix` last. Without `.save` the top-level entries are written
    // (no subcircuit-internal nodes or elements, no synthetic ones); `.save` selects from the
    // same list and never reorders it.
    let mut columns = Vec::new();
    let mut saves = Vec::new();
    // Device currents: the runtime groups' probes, and linear capacitors from their core-owned
    // `i0` state.
    let mut probes = Probes::default();
    for r in &groups {
        probes
            .range
            .push((probes.list.len() as u32, r.probes.len() as u32));
        probes.list.extend_from_slice(&r.probes);
    }
    // `Group::probe_caps`: the instance's capacitor ordinal -> its `LinCaps` index
    {
        let mut inst_caps: Vec<Vec<u32>> = vec![Vec::new(); c.instances.len()];
        for k in 0..caps.c.len() {
            if let Some(v) = inst_caps.get_mut(caps.inst[k] as usize) {
                v.push(k as u32);
            }
        }
        for (gi, r) in groups.iter().enumerate() {
            let first = probes.range[gi].0;
            for &(k, j, sg) in &r.probe_caps {
                let inst = r.probes[k as usize].0 as usize;
                match inst_caps[inst].get(j as usize) {
                    Some(&kc) => probes.caps.push((first + k, kc, sg)),
                    None => {
                        return Err(Decline::new(
                            "core:plan:probe-cap",
                            Some(inst as InstId),
                            format!("current probe names undeclared capacitor {j}"),
                        ));
                    }
                }
            }
        }
    }
    let mut inst_probes: Vec<Vec<u32>> = vec![Vec::new(); c.instances.len()];
    for (k, &(i, _)) in probes.list.iter().enumerate() {
        inst_probes[i as usize].push(k as u32);
    }
    let mut cap_state: Vec<Option<u32>> = vec![None; c.instances.len()];
    for k in 0..caps.c.len() {
        let i = caps.inst[k] as usize;
        if i < c.instances.len()
            && c.instances[i].kind == InstKind::Capacitor
            && cap_state[i].is_none()
        {
            cap_state[i] = Some(caps.i_base + k as u32);
        }
    }
    // LTspice's V(*) also writes the internal nodes of top-level devices (`V(q1#base)`,
    // `V(m1#drain)`, `V(d1#int1)`, probe devprobe/print_vint) and a top-level T line's
    // `V(t1#i1)`, `V(t1#i2)`, `V(t1#int1)`, `V(t1#int2)` (print_w_vstar): mapped per
    // device family ([`lt_internal_node`]); an internal node whose LTspice name is not
    // known is declined, never left out. A pattern writes those it matches
    let all_v = c.saves.contains(&SaveItem::AllV);
    let like = || {
        c.saves.iter().filter_map(|s| match s {
            SaveItem::LikeV(p) => Some(p.as_str()),
            _ => None,
        })
    };
    let dev_v = vstar_internals(c, &unk_name, &unk_kind, &|dev| {
        all_v || like().any(|p| fs_ir::glob_may(p, &format!("{dev}#")))
    })?;
    let mut cands = output_candidates(c, &probes, &inst_probes, &cap_state, &dev_v);
    // every element current an output column could carry (port recipes reuse them)
    let cur_of: HashMap<OutKey, SaveCol> = cands
        .iter()
        .filter(|o| !matches!(o.col, SaveCol::Nan | SaveCol::Port(_)))
        .map(|o| (o.key.clone(), o.col.clone()))
        .collect();
    whole_element_currents(c, &mut cands, &cur_of);
    // the pins of IBIS parts with a package: the sum over the pin; numbered after the ports
    for (k, pin) in c.pins.iter().enumerate() {
        for cand in &mut cands {
            let OutKey::Term(i, n) = &cand.key else {
                continue;
            };
            if *n == pin.port && c.instances[*i as usize].name == pin.inst {
                cand.col = SaveCol::Port((c.ports.len() + k) as u32);
            }
        }
    }
    let mut wanted: HashSet<OutKey> = HashSet::default();
    // `.save I(A1)` of an A-device: the terminal currents it writes (LTspice has no I6/I7
    // column for an output on com, probe devprobe/adp_save), never a NaN one
    let mut wanted_written: HashSet<OutKey> = HashSet::default();
    for s in &c.saves {
        match s {
            SaveItem::V(u) => {
                wanted.insert(OutKey::V(*u));
            }
            SaveItem::I(i) => {
                let inst = &c.instances[*i as usize];
                let kind = inst.kind;
                let mut kinds = fs_ir::term_currents(kind);
                if matches!(kind, InstKind::LossyLine | InstKind::SParam) {
                    kinds = &kinds[..kinds.len().min(inst.terminals.len())];
                }
                if kinds.is_empty() {
                    wanted.insert(OutKey::I(*i));
                }
                // LTspice: `.save I(M1)` saves all of the device's terminal currents (probes
                // devprobe/of3_one_i_m1, _i_q1, _i_j1)
                for k in kinds {
                    let key = OutKey::Term(*i, k.to_string());
                    if matches!(
                        kind,
                        InstKind::LtADevice
                            | InstKind::LossyLine
                            | InstKind::SParam
                            | InstKind::Ibis
                    ) {
                        wanted_written.insert(key);
                    } else {
                        wanted.insert(key);
                    }
                }
            }
            SaveItem::Term(i, k) => {
                wanted.insert(OutKey::Term(*i, k.clone()));
            }
            SaveItem::Port(k) => {
                wanted.insert(OutKey::Port(*k));
            }
            SaveItem::AllV | SaveItem::AllI | SaveItem::LikeV(_) => {}
        }
    }
    // `.print V(*)` / `I(*)`: the default columns of that class; `I(*)` also writes a
    // top-level device's terminal current that is a structural zero (`Is` of a BJT without
    // substrate junction, probe devprobe/print_w_istar)
    let all_i = c.saves.contains(&SaveItem::AllI);
    let top = |i: InstId| {
        let inst = &c.instances[i as usize];
        !inst.flags.synthetic && !fs_ir::inside(&inst.name)
    };
    // saved currents no device reports (written as NaN, named in a NOTICE)
    let mut nan_currents: Vec<String> = Vec::new();
    // `.print parts` reads columns that no `.save` has to name
    let mut for_parts = crate::parts::columns(c);
    // those of `.wave` too
    for w in &c.waves {
        for name in &w.cols {
            let known = |x: &&OutCand| x.name.to_lowercase() == *name;
            if (cands.iter().find(known)).is_none_or(|x| matches!(x.col, SaveCol::Nan)) {
                return Err(Decline::new(
                    "lt:wave:trace",
                    None,
                    format!(
                        ".wave {}: there is no trace {name} (names as in the .raw file, \
                         V(1:m) for node m in X1)",
                        w.file
                    ),
                ));
            }
            for_parts.insert(name.clone());
        }
    }
    let takes = |cand: &OutCand| {
        let saved = if c.saves.is_empty() && c.net_saves.is_empty() {
            cand.default
        } else {
            // I(*) takes the A-device pin columns I8/I7/I6 like any default terminal current
            // (LTspice 17.2.4, probes devprobe/adp_istar, print_a_istar)
            wanted.contains(&cand.key)
                || match &cand.key {
                    OutKey::V(_) => all_v && cand.default,
                    OutKey::DevV(..) => {
                        let name = cand.name.to_lowercase();
                        all_v || like().any(|p| fs_ir::glob_match(&format!("v({p})"), &name))
                    }
                    OutKey::Term(i, _) => {
                        all_i && (cand.default || (top(*i) && matches!(cand.col, SaveCol::Zero)))
                    }
                    _ => all_i && cand.default,
                }
                || (wanted_written.contains(&cand.key) && !matches!(cand.col, SaveCol::Nan))
        };
        saved
            || (!for_parts.is_empty()
                && !matches!(cand.col, SaveCol::Nan)
                && for_parts.contains(&cand.name.to_lowercase()))
    };
    // `.hb`: beside I(V1) the current of its Cpar=, which it leaves out: P(V1) needs both
    let mut shunts: HashSet<OutKey> = HashSet::default();
    if c.analyses
        .iter()
        .any(|a| matches!(a, fs_ir::Analysis::Hb { .. }))
    {
        for (i, j) in beside(c) {
            let own = |o: &&OutCand| o.key == OutKey::I(i as InstId);
            if cands.iter().find(own).is_some_and(&takes) {
                shunts.insert(OutKey::I(j as InstId));
            }
        }
    }
    for cand in cands {
        if takes(&cand) || shunts.contains(&cand.key) {
            if matches!(cand.col, SaveCol::Nan) {
                nan_currents.push(cand.name.clone());
            }
            columns.push(cand.name);
            saves.push(cand.col);
        }
    }
    if columns.is_empty() && like().next().is_some() {
        return Err(Decline::new(
            "lt:print:empty",
            None,
            "nothing matches the names on .save or .print (LTspice: \"Bad .save request\")",
        ));
    }
    let mut port_cols = Vec::new();
    // port currents that cannot be formed: (instance, why, its NaN columns)
    let mut nan_ports: Vec<(String, String, Vec<String>)> = Vec::new();
    if saves.iter().any(|s| matches!(s, SaveCol::Port(_))) {
        let ix = PortIndex::new(c, &contribs, &n_dev_cells, &caps, &saves);
        for s in &mut saves {
            if let SaveCol::Port(k) = s {
                let k = &mut *k;
                let mut recipe = match (*k as usize).checked_sub(c.ports.len()) {
                    None => ix.col(c, &contribs, &caps, &cur_of, *k as usize),
                    Some(pin) => pin_col(c, &cur_of, &c.pins[pin]),
                };
                recipe.resolve(&contribs);
                if recipe.nan {
                    let n = c.ports.len();
                    let sp = c.ports.iter().chain(&c.pins).nth(*k as usize);
                    let sp = sp.expect("a port or a pin");
                    let port_name = |sp: &fs_ir::SubcktPort| {
                        if (*k as usize) < n {
                            port_name(sp)
                        } else {
                            format!("{}({})", sp.port, lt_elem_name(&sp.inst, &x_lines(c)))
                        }
                    };
                    let why = &recipe.nan_why;
                    match nan_ports
                        .iter_mut()
                        .find(|(i, w, _)| *i == sp.inst && w == why)
                    {
                        Some((_, _, v)) => v.push(port_name(sp)),
                        None => nan_ports.push((sp.inst.clone(), why.clone(), vec![port_name(sp)])),
                    }
                }
                *k = port_cols.len() as u32;
                port_cols.push(recipe);
            }
        }
    }
    // never a silent NaN column: one notice per instance and cause (the
    // cause names the element and the pins, a global node included)
    let port_notices: Vec<String> = nan_ports
        .iter()
        .map(|(inst, why, cols)| {
            format!(
                "NOTICE: {} of {}: {}, and it reports no current per pin, so the port current \
                 cannot be split between them (written as NaN).",
                cols.join(", "),
                inst.to_uppercase(),
                why
            )
        })
        .chain((!nan_currents.is_empty()).then(|| {
            format!(
                "NOTICE: {}: no element reports this current (written as NaN).",
                nan_currents.join(", ")
            )
        }))
        .collect();
    for (gi, &(first, n)) in probes.range.iter().enumerate() {
        // also inside a whole element's sum (a B source's I= with Cpar: its own current is a
        // probe, [`whole_element_currents`]; the synthesized `#rpar`/`#cpar` currents of `I(L1)`/
        // `I(C1)` alike: a lone one in its group stayed 0 before)
        fn in_group(s: &SaveCol, first: u32, n: u32) -> bool {
            match s {
                SaveCol::Probe(k) | SaveCol::StateProbe(_, k) | SaveCol::UnkProbe(_, k) => {
                    *k >= first && *k < first + n
                }
                SaveCol::Sum(v) => v.iter().any(|p| in_group(p, first, n)),
                _ => false,
            }
        }
        let in_group = |s: &SaveCol| in_group(s, first, n);
        let saved = saves.iter().any(in_group)
            || port_cols
                .iter()
                .any(|pc: &PortCol| pc.cols.iter().any(|(s, _)| in_group(s)));
        if saved {
            probes.used.push(gi);
        }
    }

    // G2 initial envelopes.
    let mut amp: f64 = 1.0;
    for inst in &c.instances {
        if inst.kind != InstKind::Vsource {
            continue;
        }
        if let Some(src) = &inst.source {
            if let Some(dc) = src.dc {
                amp = fs_spec::fmax(amp, dc.abs());
            }
            if let Some(w) = &src.wave {
                let a = &w.args;
                let g = |k: usize| a.get(k).map_or(0.0, |v: &f64| v.abs());
                let m = match w.kind {
                    WaveKind::Pulse | WaveKind::Exp => fs_spec::fmax(g(0), g(1)),
                    WaveKind::Sin | WaveKind::Sffm => g(0) + g(1),
                    WaveKind::Pwl => w
                        .pwl
                        .iter()
                        .fold(0.0, |m, &(_, v)| fs_spec::fmax(m, v.abs())),
                    WaveKind::File => w.samples.as_ref().map_or(0.0, |s| s.peak()),
                    WaveKind::Tones => g(0) + (1..a.len()).step_by(3).map(g).sum::<f64>(),
                    // the FRA stimulus peak: at most amp per tone
                    WaveKind::Fra => fs_spec::fra::Schedule::decode(a).map_or(0.0, |s| {
                        s.segs.iter().fold(0.0, |m, g| {
                            fs_spec::fmax(m, g.amp.abs() * g.tones.len() as f64)
                        })
                    }),
                };
                amp = fs_spec::fmax(amp, m);
            }
        }
        if let Some(Value::Num(v)) = fs_dev::params::get(&inst.params, "value") {
            amp = fs_spec::fmax(amp, v.abs());
        }
    }
    for &(_, v) in &c.ic {
        amp = fs_spec::fmax(amp, v.abs());
    }
    let base = fs_spec::guards::G2_ENV_FACTOR * amp;
    let mut behavioral = vec![false; n_unk];
    for inst in &c.instances {
        if matches!(
            inst.kind,
            InstKind::BehavioralV
                | InstKind::BehavioralI
                | InstKind::BehavioralR
                | InstKind::Laplace
                | InstKind::LtADevice
                | InstKind::LtMachine
                | InstKind::SxLogic
                | InstKind::SxDigital
                | InstKind::Va
        ) {
            for &t in &inst.terminals {
                behavioral[t as usize] = true;
            }
        }
    }
    let venv0 = (0..n_unk)
        .map(|u| match unk_kind[u] {
            UnknownKind::Node | UnknownKind::Internal => {
                if behavioral[u] {
                    fs_spec::guards::G2_BEHAVIORAL_FACTOR * base
                } else {
                    base
                }
            }
            _ => 0.0,
        })
        .collect();

    // Output metadata: independent-voltage-source terminal nodes (incl. the outer node of a
    // source's synthetic Rser), A-device terminal nodes, and the columns LTspice never smooths.
    let mut vs_nodes: Vec<UnknownId> = Vec::new();
    for inst in &c.instances {
        // V sources (synthetic current-sense sources are not sources) and every terminal of an
        // A-device except the OTA
        let is_v_part = inst.flags.synthetic
            && inst.name.split('#').next().is_some_and(|base| {
                c.instances
                    .iter()
                    .any(|v| v.kind == InstKind::Vsource && v.name == base)
            });
        if fs_ir::output::pins_unsmoothed(inst) || is_v_part {
            for &u in &inst.terminals {
                if u != 0 && !vs_nodes.contains(&u) {
                    vs_nodes.push(u);
                }
            }
        }
    }
    // and the currents of independent current sources (fs_ir::output)
    let plain_columns = saves
        .iter()
        .zip(&columns)
        .map(|(s, name)| {
            matches!(*s, SaveCol::Unk(u) if vs_nodes.contains(&u))
                || fs_ir::output::isource_current_column(name)
        })
        .collect();
    let meta = fs_ir::output::RowMeta {
        vsource_nodes: vs_nodes
            .iter()
            .map(|&u| c.unknowns[u as usize].name.to_string())
            .collect(),
        plain_columns,
        tstart: tran.map_or(0.0, |t| t.tstart),
        ..Default::default()
    };

    let n_decisions = pl.decisions as usize;
    Ok(Plan {
        spec: o.spec,
        circuit: keep(),
        opts,
        run,
        tran,
        has_op,
        n_unk,
        unk_kind,
        nojac_unk,
        unk_name,
        groups,
        n_cells,
        n_dev_cells,
        cell_inst,
        iter_cols_ptr,
        iter_cols,
        n_states: n_states as usize,
        n_decisions,
        g4_mask: std::mem::take(&mut pl.g4_mask),
        latch: std::mem::take(&mut pl.latch),
        src_scaled: std::mem::take(&mut pl.src_scaled),
        dec_inst: std::mem::take(&mut pl.dec_inst),
        dec_behav: std::mem::take(&mut pl.dec_behav),
        dec_knee: std::mem::take(&mut pl.dec_knee),
        dec_loc: std::mem::take(&mut pl.dec_loc),
        dec_gate: std::mem::take(&mut pl.dec_gate),
        gate_delay: pl.gate_delay,
        caps,
        inds,
        cagg,
        lagg,
        n,
        sym,
        lu_notice,
        slot_rc,
        slot_diag,
        contribs,
        sched,
        lte,
        lte_inst,
        g8_excluded,
        columns,
        saves,
        port_cols,
        probes,
        venv0,
        src_scale: amp,
        pattern_iter_rows,
        pattern_iter_cols,
        holds,
        has_nodeset,
        slot_iter,
        row_iter,
        row_ptr,
        row_slots,
        row_cols,
        op_shunt_cells,
        floating,
        floating_warnings: floating_warnings(c)
            .into_iter()
            .chain(port_notices)
            // after the floating-node lines, as LTspice (probe core/r_tcsign2)
            .chain(fs_dev::resistor::tempco_sign_warnings(
                c, run.tnom, run.temp,
            ))
            // LTspice's model-parameter limits: after the node warnings, as LTspice
            .chain(fs_dev::modelwarn::model_param_warnings(
                c, run.tnom, run.temp,
            ))
            .chain(fs_dev::modelwarn::ignored_param_warnings(c, run.temp))
            .chain(fs_dev::linear::coupling_warnings(c))
            .collect(),
        line_notices: (ColNames::new(c).notes().into_iter())
            .chain(fs_dev::rlgc::notices(c))
            .chain(fs_dev::snp::notices(c))
            .chain(fs_dev::ibis::notices(c))
            .chain(fs_dev::igbt::notices(c))
            .collect(),
        held_notices: held_state_notices(c),
        n_cshunt,
        meta,
        ss,
    })
}

/// Union-find over unknown ids.
struct Dsu(Vec<u32>);

impl Dsu {
    fn new(n: usize) -> Self {
        Dsu((0..n as u32).collect())
    }
    fn find(&mut self, mut a: u32) -> u32 {
        while self.0[a as usize] != a {
            let p = self.0[self.0[a as usize] as usize];
            self.0[a as usize] = p;
            a = p;
        }
        a
    }
    fn join(&mut self, a: u32, b: u32) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra != rb {
            // the smaller root wins: deterministic and keeps ground (0) as the root
            let (lo, hi) = if ra < rb { (ra, rb) } else { (rb, ra) };
            self.0[hi as usize] = lo;
        }
    }
}

/// Terminal groups of an instance that conduct at DC (floating-node rule); the
/// members of a group are joined. Sense terminals (controls of E/G/switches, MOS gates),
/// current-source outputs and capacitors do not conduct; everything else conservatively does.
fn dc_groups(inst: &fs_ir::Instance) -> Vec<Vec<UnknownId>> {
    let t = inst.terminals.as_slice();
    let first = |n: usize| t[..n.min(t.len())].to_vec();
    match inst.kind {
        // a capacitor with IC= is a connection for LTspice's floating check, with and without
        // uic (probes core/float_cic*; corpus uic decks with `C bus 0 940u IC=24`); current
        // outputs never are, also when they depend on their own terminals (B4 I=V(q)/1k there)
        InstKind::Capacitor | InstKind::CapRser if inst.params.iter().any(|p| p.key == "ic") => vec![first(2)],
        InstKind::Capacitor
        | InstKind::CapRser
        | InstKind::ChargeCap
        | InstKind::Isource
        | InstKind::Vccs
        | InstKind::Cccs
        | InstKind::BehavioralI
        | InstKind::Mutual
        // (its resistances are resistors of their own)
        | InstKind::SxLogic
        // `.machine` outputs are current sources
        | InstKind::LtMachine => Vec::new(),
        InstKind::Laplace => {
            let current_out = fs_dev::params::get(&inst.params, "output")
                .is_some_and(|v| matches!(v, Value::Str(s) if s == "i"));
            if current_out {
                Vec::new()
            } else {
                vec![first(2)]
            }
        }
        InstKind::Vcvs
        | InstKind::Ccvs
        | InstKind::BehavioralV
        | InstKind::LtSwitch
        | InstKind::LtCSwitch
        | InstKind::PSwitch
        | InstKind::PCSwitch => vec![first(2)],
        // drain, source, bulk (the gate is insulated)
        InstKind::Mos1
        | InstKind::Mos2
        | InstKind::Mos3
        | InstKind::Bsim3
        | InstKind::Bsim4
        | InstKind::Vdmos
        | InstKind::Igbt => {
            vec![
                t.iter()
                    .enumerate()
                    .filter(|&(k, _)| k != 1)
                    .map(|(_, &u)| u)
                    .collect(),
            ]
        }
        // A-device: the output pins with the common pin (inputs are sense terminals)
        // EXTOSC without Icharge/Idischarge: n2 is a Thevenin source behind 100 ohm to com
        // (fs-dev ltadev/config.rs), so n2 conducts to com as in our matrix
        // (LTspice prints no floating line on an LTC3888 deck)
        InstKind::LtADevice if t.len() >= 8 => {
            let mut g = vec![t[5..8].to_vec()];
            if extosc_n2_thevenin(inst) {
                g.push(vec![t[1], t[7]]);
            }
            g
        }
        // pad and supplies conduct (at least gmin), `rx` is a source to ground, `in` and `en` sense
        InstKind::Ibis if t.len() == 6 => vec![vec![t[0], t[4], t[5]], vec![t[3], fs_ir::GROUND]],
        _ => vec![t.to_vec()],
    }
}

/// An EXTOSC A-device whose n2 fastspice stamps as the `Vextres` Thevenin source: n2 not tied
/// to com and neither Icharge nor Idischarge given (the condition of fs-dev
/// `ltadev::config` EXTOSC resolve; other combinations are refused there).
fn extosc_n2_thevenin(inst: &fs_ir::Instance) -> bool {
    let t = inst.terminals.as_slice();
    let is_extosc = matches!(
        fs_dev::params::get(&inst.params, "type"),
        Some(Value::Str(s)) if s.eq_ignore_ascii_case("extosc")
    );
    is_extosc
        && t.len() >= 8
        && t[1] != t[7]
        && fs_dev::params::get(&inst.params, "icharge").is_none()
        && fs_dev::params::get(&inst.params, "idischarge").is_none()
}

/// DC-floating components (LTspice probes `tests/decks/core/caponly*`): nodes
/// joined by DC-conducting terminal groups ([`dc_groups`]); every component without ground
/// gets one shunt at its highest-numbered node (LTspice: "WARNING: Node C is floating.", one
/// per component: probe `caponly_l`).
fn floating_nodes(c: &Circuit) -> Vec<UnknownId> {
    floating_components(c)
        .into_iter()
        .map(|f| f.shunt)
        .collect()
}

/// One DC-floating component (see [`floating_nodes`]).
struct Floating {
    /// Highest-numbered node or internal unknown: gets the shunt.
    shunt: UnknownId,
    /// Highest-numbered netlist node (LTspice's warning names it), else `shunt`.
    named: UnknownId,
    /// The first non-conducting current output (I, G, F, B) with a terminal on `named`
    /// (LTspice: "ERROR: Node Y is floating and connected to current source I1", probes
    /// `core/float_r_isrc`, `float_gb`; `float_r_inject`, a source on the other node: warning).
    isrc: Option<InstId>,
}

fn floating_components(c: &Circuit) -> Vec<Floating> {
    let n = c.unknowns.len();
    let mut d = Dsu::new(n);
    for inst in &c.instances {
        let groups = match inst.kind {
            InstKind::LossyLine | InstKind::Ltra => fs_dev::rlgc::dc_groups(c, inst),
            InstKind::SParam => fs_dev::snp::dc_groups(c, inst),
            _ => dc_groups(inst),
        };
        for g in groups {
            for w in g.windows(2) {
                d.join(w[0], w[1]);
            }
        }
    }
    let g0 = d.find(0);
    // per component root: (shunt, named)
    let mut best: BTreeMap<u32, (u32, Option<u32>)> = BTreeMap::new();
    for u in 1..n as u32 {
        let kind = c.unknowns[u as usize].kind;
        if !matches!(kind, UnknownKind::Node | UnknownKind::Internal) {
            continue;
        }
        let r = d.find(u);
        if r == g0 {
            continue;
        }
        let e = best.entry(r).or_insert((u, None));
        if u > e.0 {
            e.0 = u;
        }
        if kind == UnknownKind::Node && e.1.is_none_or(|v| u > v) {
            e.1 = Some(u);
        }
    }
    let mut out: Vec<Floating> = best
        .iter()
        .map(|(_, &(shunt, named))| {
            let named = named.unwrap_or(shunt);
            // a non-conducting current output (I, G, F, B) on the named node itself
            let isrc = c.instances.iter().position(|i| {
                matches!(
                    i.kind,
                    InstKind::Isource | InstKind::Vccs | InstKind::Cccs | InstKind::BehavioralI
                ) && dc_groups(i).is_empty()
                    && i.terminals.iter().take(2).any(|&t| t == named)
            });
            Floating {
                shunt,
                named,
                isrc: isrc.map(|i| i as InstId),
            }
        })
        .collect();
    out.sort_unstable_by_key(|f| f.shunt);
    out
}

/// LTspice's spelling of a flattened name in its log: upper case, hierarchy separated by `:`,
/// subcircuit instance prefixes without their leading `x` (`xport.damp` -> `PORT:DAMP`, from an
/// LTspice log).
fn lt_log_name(name: &str) -> String {
    let parts: Vec<&str> = name.split('.').collect();
    let last = parts.len().saturating_sub(1);
    parts
        .iter()
        .enumerate()
        .map(|(k, p)| {
            let p = if k < last {
                p.strip_prefix(['x', 'X']).unwrap_or(p)
            } else {
                p
            };
            p.to_uppercase()
        })
        .collect::<Vec<_>>()
        .join(":")
}

/// LTspice's spelling of an instance name: top level upper case (`I1`); inside subcircuits
/// `<letter>:<path>:<rest>` (its "e:1:_u11_abm173" for `x1.e_u11_abm173` in an LTspice log),
/// upper-cased here like the node names (hierarchical form not probed for current sources).
fn lt_inst_name(name: &str) -> String {
    match name.rsplit_once('.') {
        None => name.to_uppercase(),
        Some((path, inst)) => {
            let mut ch = inst.chars();
            let letter: String = ch.next().map(|c| c.to_string()).unwrap_or_default();
            let path = lt_log_name(&format!("{path}.x"))
                .trim_end_matches(":X")
                .to_string();
            format!("{}:{path}:{}", letter, ch.as_str()).to_uppercase()
        }
    }
}

/// LTspice's name of a port current: `Ix(<instance path>:<port>)`, the path's
/// segments without their `X` joined by `:` in lower case, the port in upper case (`XU1` port
/// `Out`: `Ix(u1:OUT)`; probe `devprobe/of1_ix_*`).
/// Identity of an output column candidate: what a `.save` item selects.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum OutKey {
    V(UnknownId),
    I(InstId),
    Term(InstId, String),
    Port(u32),
    /// A top-level device's internal node as `V(*)` writes it (`V(q1#base)`).
    DevV(InstId, &'static str),
}

/// One possible output column, in LTspice's order ([`output_candidates`]).
struct OutCand {
    key: OutKey,
    name: String,
    col: SaveCol,
    /// Written without `.save`.
    default: bool,
}

/// LTspice's element type order of the current columns (probes devprobe/of3_order_op,
/// of3_order2_op, of3_order3_op; BSIM4 of4_b4order_a/b): B (also R=expression), Q, BSIM3,
/// BSIM4, MOS1, MOS2, MOS3, VDMOS, C, F, H, W, D, L, I, J, R, S, T, G, E, V, then the A
/// devices; K has no current.
fn lt_type_rank(inst: &fs_ir::Instance) -> u8 {
    use InstKind as K;
    match inst.kind {
        K::BehavioralV | K::BehavioralI | K::BehavioralR => 0,
        K::Bjt => 1,
        K::Bsim3 => 2,
        K::Bsim4 => 3,
        K::Mos1 => 4,
        K::Mos2 => 5,
        K::Mos3 => 6,
        K::Vdmos => 7,
        K::Capacitor | K::ChargeCap | K::CapRser => 8,
        K::Cccs => 9,
        K::Ccvs => 10,
        K::LtCSwitch | K::PCSwitch => 11,
        K::Diode | K::IdealDiode => 12,
        K::Inductor | K::FluxInductor => 13,
        K::Isource => 14,
        K::Jfet => 15,
        K::Resistor => 16,
        K::LtSwitch | K::PSwitch => 17,
        K::TLine | K::Ltra | K::LossyLine | K::SParam => 18,
        K::Vccs => 19,
        K::Vcvs => 20,
        // a Laplace source sits in its letter's slot (G or E)
        K::Laplace => {
            let leaf = inst.name.rsplit('.').next().unwrap_or("");
            if leaf.starts_with('g') { 19 } else { 20 }
        }
        K::Vsource => 21,
        K::Igbt => 22,
        K::LtADevice | K::LtMachine | K::SxLogic | K::SxDigital | K::Ibis => 23,
        // Verilog-A instances have no current columns yet
        K::Va => 24,
        K::Mutual => 24,
    }
}

/// LTspice's spelling of an element in a column name (probes devprobe/of3_case_op, of3_xs_*):
/// the subcircuit path segments without their `X`, lower case, `:`-joined, then the element
/// name with its first letter upper case and the rest lower case (`xab.mq` -> `ab:Mq`,
/// `rx1` -> `Rx1`). The `<letter>§` the schematic editor puts before a name that does not start
/// with the element's letter is left out (`r§foo` -> `Foo`, probe ltcards/sec_names; a path
/// segment keeps its `§`). A dot after the path is a letter of the name (`x1.r_i.j` -> `1:R_i.j`)
/// and so is one in the name of an X line (`xu1.a.r1` -> `u1.a:R1`): `xs` has the
/// paths of all X lines ([`x_lines`]).
pub(crate) fn lt_elem_name(name: &str, xs: &HashSet<&str>) -> String {
    let (mut out, mut leaf) = lt_path(name, xs).unwrap_or((String::new(), name));
    while let Some((s, rest)) = leaf.strip_prefix('x').and_then(|s| s.split_once('.')) {
        out.push_str(&s.to_lowercase());
        out.push(':');
        leaf = rest;
    }
    let leaf = leaf
        .strip_prefix(|c: char| c.is_ascii_alphabetic())
        .and_then(|s| s.strip_prefix('§'))
        .filter(|s| !s.is_empty())
        .unwrap_or(leaf);
    let mut ch = leaf.chars();
    if let Some(f) = ch.next() {
        out.extend(f.to_uppercase());
        out.push_str(&ch.as_str().to_lowercase());
    }
    out
}

/// LTspice's spelling of a node in a column name (probes tests/decks/front/subnames/
/// sn_*): a node inside a subcircuit instance is `<path>:<node>` with the path segments
/// without their `X`, lower case, `:`-joined (`xu1.n007` -> `u1:n007`, `xu1.x2.mid` ->
/// `u1:2:mid`), the spelling LTspice's `.save`/`.meas` read; a top-level node keeps its name.
/// `paths` holds every flattened instance path; the longest one that prefixes the name wins,
/// so a node name with a `.` of its own keeps it.
pub(crate) fn lt_node_name(name: &str, paths: &HashSet<&str>) -> String {
    lt_path(name, paths).map_or_else(|| name.to_string(), |(path, node)| path + node)
}

/// The longest of `paths` that prefixes the name, in LTspice's spelling with its `:`, and the rest.
fn lt_path<'n>(name: &'n str, paths: &HashSet<&str>) -> Option<(String, &'n str)> {
    let mut cut = name.len();
    while let Some(k) = name[..cut].rfind('.') {
        if paths.contains(&name[..k]) {
            let path = name[..k].to_lowercase();
            let path = path.strip_prefix('x').unwrap_or(&path).replace(".x", ":");
            return Some((path + ":", &name[k + 1..]));
        }
        cut = k;
    }
    None
}

/// The flattened paths of all X lines.
fn x_lines(c: &Circuit) -> HashSet<&str> {
    c.ports.iter().map(|sp| sp.inst.as_str()).collect()
}

/// LTspice's spelling of the name of every unknown ([`lt_node_name`]).
pub fn node_names(c: &Circuit) -> Vec<String> {
    let names = ColNames::new(c);
    (c.unknowns.iter())
        .map(|u| lt_node_name(&u.name, &names.paths))
        .collect()
}

/// A terminal, and the output column with the current into it and its sign. `None`: it has none.
pub type TerminalCurrent = (usize, Option<(String, f64)>);

/// Of every element the terminals that can carry a current.
pub fn terminal_currents(c: &Circuit) -> Vec<Vec<TerminalCurrent>> {
    let names = ColNames::new(c);
    let of = |(i, x): (usize, &fs_ir::Instance)| {
        let pins: Vec<usize> = (0..x.terminals.len()).filter(|&t| carries(x, t)).collect();
        let own = terminal_names(x.kind);
        let column = |t: usize| {
            let (n, sign) = match x.kind {
                InstKind::LtADevice => (*["I6", "I7", "I8"].get(t.checked_sub(5)?)?, 1.0),
                InstKind::Ibis => (*["I1", "I2", "I3", "I4", "I5", "I6"].get(t)?, 1.0),
                _ if !own.is_empty() => (*own.get(t)?, 1.0),
                _ if pins.len() != 2 => return None,
                k if t == pins[0] => ("I", into_first(k)),
                k => ("I", -into_first(k)),
            };
            Some((format!("{n}({})", names.elem(i)), sign))
        };
        // a bulk node written at a part without one is no terminal
        let there = |t: &&usize| own.is_empty() || **t < own.len();
        pins.iter().filter(there).map(|&t| (t, column(t))).collect()
    };
    c.instances.iter().enumerate().map(of).collect()
}

/// The names of nodes and elements in output columns: LTspice's ([`lt_node_name`],
/// [`lt_elem_name`]). With `.hb`, `.wave` or `.print parts` the columns are read back by name, so there one
/// inside a subcircuit whose name another one has too keeps its flattened name (node `n` of `XU`
/// beside a node `u:n`: `V(xu.n)`).
pub(crate) struct ColNames<'c> {
    c: &'c Circuit,
    pub paths: HashSet<&'c str>,
    xs: HashSet<&'c str>,
    nodes: HashSet<usize>,
    insts: HashSet<usize>,
    /// Port currents: LTspice joins the instance and its port with `:`, and both can have one in
    /// their names.
    ports: HashSet<usize>,
}

impl<'c> ColNames<'c> {
    pub fn new(c: &'c Circuit) -> Self {
        let mut out = ColNames {
            c,
            paths: instance_paths(c),
            xs: x_lines(c),
            nodes: HashSet::default(),
            insts: HashSet::default(),
            ports: HashSet::default(),
        };
        let hb = |a: &fs_ir::Analysis| matches!(a, fs_ir::Analysis::Hb { .. });
        if !c.parts.is_empty() || !c.waves.is_empty() || c.analyses.iter().any(hb) {
            let nodes = (1..c.unknowns.len())
                .filter(|&u| c.unknowns[u].kind != UnknownKind::Branch)
                .map(|u| (u, out.node(u), &*c.unknowns[u].name));
            let nodes = same_names(nodes);
            let insts = (c.instances.iter().enumerate())
                .map(|(i, x)| (i, lt_elem_name(&x.name, &out.xs), x.name.as_str()));
            let ports: Vec<_> = (c.ports.iter())
                .map(|sp| (port_name(sp), flat_port(sp)))
                .collect();
            let ports = ports.iter().enumerate();
            let ports = same_names(ports.map(|(i, (lt, flat))| (i, lt.clone(), flat.as_str())));
            (out.nodes, out.insts, out.ports) = (nodes, same_names(insts), ports);
        }
        out
    }

    pub fn node(&self, u: usize) -> String {
        let name = &self.c.unknowns[u].name;
        if self.nodes.contains(&u) {
            name.to_string()
        } else {
            lt_node_name(name, &self.paths)
        }
    }

    pub fn elem(&self, i: usize) -> String {
        let name = &self.c.instances[i].name;
        if self.insts.contains(&i) {
            name.to_string()
        } else {
            lt_elem_name(name, &self.xs)
        }
    }

    /// The column of the current into port `k` of [`Circuit::ports`].
    pub fn port(&self, k: usize) -> String {
        let sp = &self.c.ports[k];
        if self.ports.contains(&k) {
            flat_port(sp)
        } else {
            port_name(sp)
        }
    }

    /// The lines that say so.
    fn notes(&self) -> Vec<String> {
        let mut nodes: Vec<&usize> = self.nodes.iter().collect();
        let mut insts: Vec<&usize> = self.insts.iter().collect();
        let mut ports: Vec<&usize> = self.ports.iter().collect();
        nodes.sort_unstable();
        insts.sort_unstable();
        ports.sort_unstable();
        let say = |what: &str, name: &str, lt: &str| {
            format!(
                "WARNING: two {what}s have the name {lt} in the output: the {what} {name} inside its \
                 subcircuit is called {name} there"
            )
        };
        (nodes.iter())
            .map(|&&u| {
                let name = &self.c.unknowns[u].name;
                say("node", name, &lt_node_name(name, &self.paths))
            })
            .chain(insts.iter().map(|&&i| {
                let name = &self.c.instances[i].name;
                say("element", name, &lt_elem_name(name, &self.xs))
            }))
            .chain(ports.iter().map(|&&k| {
                let sp = &self.c.ports[k];
                format!(
                    "WARNING: two port currents have the name {} in the output: that of port {} of {} is \
                     called {} there",
                    port_name(sp),
                    sp.port,
                    sp.inst,
                    flat_port(sp)
                )
            }))
            .collect()
    }
}

/// Of `(index, name in the output, flattened name)`: those that share the first name with another
/// one and have a second one.
fn same_names<'n>(all: impl Iterator<Item = (usize, String, &'n str)>) -> HashSet<usize> {
    let all: Vec<_> = all
        .map(|(i, lt, name)| (i, lt.to_lowercase(), name))
        .collect();
    let mut count: HashMap<&str, u32> = HashMap::default();
    for (_, lt, _) in &all {
        *count.entry(lt).or_default() += 1;
    }
    (all.iter())
        .filter(|(_, lt, name)| count[lt.as_str()] > 1 && !name.eq_ignore_ascii_case(lt))
        .map(|a| a.0)
        .collect()
}

/// Does the element's own current column leave out its parallel parasitics (`<name>#rpar`,
/// `<name>#cpar`)? The others are sums ([`whole_element_currents`]).
pub(crate) fn own_current_only(kind: InstKind) -> bool {
    matches!(kind, InstKind::Vsource | InstKind::ChargeCap)
}

/// The parallel parasitics of every such element, by instance: `(element, parasitic)`.
pub(crate) fn beside(c: &Circuit) -> Vec<(usize, usize)> {
    let own: HashMap<&str, usize> = (c.instances.iter().enumerate())
        .filter(|(_, x)| !x.flags.synthetic && own_current_only(x.kind))
        .map(|(i, x)| (x.name.as_str(), i))
        .collect();
    (c.instances.iter().enumerate())
        .filter(|(_, x)| x.flags.synthetic)
        .filter_map(|(j, x)| {
            let name = (x.name.strip_suffix("#cpar")).or_else(|| x.name.strip_suffix("#rpar"))?;
            Some((*own.get(name)?, j))
        })
        .collect()
}

/// One `V(*)` column of a top-level device's internal node ([`vstar_internals`]).
struct DevV {
    inst: InstId,
    /// LTspice's order within the device.
    rank: u8,
    /// LTspice's name after `#`.
    lt: &'static str,
    col: SaveCol,
}

/// LTspice 17.2.4's name of a device-internal unknown in `V(*)` and its rank within the
/// device: `Some(None)` LTspice writes no such node, `None` not known (the caller declines).
/// Probes devprobe/print_vint (BJT collector, base, emitter; MOS drain, source; JFET
/// source, drain; diode int1) and print_w_vstar (T line i1, i2).
fn lt_internal_node(
    kind: InstKind,
    unk: UnknownKind,
    role: &str,
) -> Option<Option<(u8, &'static str)>> {
    use InstKind as K;
    if unk == UnknownKind::Branch {
        // only the T line's port currents are written; another device's branch unknowns are
        // no nodes in LTspice
        return Some(match (kind, role) {
            (K::TLine, "i1") => Some((0, "i1")),
            (K::TLine, "i2") => Some((1, "i2")),
            _ => None,
        });
    }
    // a Laplace source's state nodes are no nodes in LTspice (print_vi_lapl), and it
    // writes none of an IGBT
    if unk != UnknownKind::Internal || matches!(kind, K::Laplace | K::Igbt) {
        return Some(None);
    }
    // Declined (None): MOS levels 2 and 3 (LTspice 17.2.4 -b hung on both probes,
    // print_vi_mos2/_mos3); a BSIM4's gate mid node `gm` (rgatemod=3,
    // not probed)
    Some(Some(match (kind, role) {
        // quasi-saturation (RCO): print_vi_qrco
        (K::Bjt, "c'") => (0, "collector"),
        (K::Bjt, "ci") => (1, "quasi"),
        (K::Bjt, "b'") => (2, "base"),
        (K::Bjt, "e'") => (3, "emitter"),
        (K::Mos1 | K::Bsim3, "d'") => (0, "drain"),
        (K::Mos1 | K::Bsim3, "s'") => (1, "source"),
        // print_vi_vdmos (Rg, Rd, Rs)
        (K::Vdmos, "g'") => (0, "gate"),
        (K::Vdmos, "d'") => (1, "drain"),
        (K::Vdmos, "s'") => (2, "source"),
        // LTspice's `body` is the diode/Rb junction with Rb on the drain side, ours has Rb on
        // the source side: [`vstar_internals`] writes it as V(D) + V(S) - V(b')
        (K::Vdmos, "b'") => (3, "body"),
        // print_vi_bsim4 (rdsmod, rgatemod=1, rbodymod=1)
        (K::Bsim4, "d'") => (0, "drain"),
        (K::Bsim4, "s'") => (1, "source"),
        (K::Bsim4, "g'") => (2, "gate"),
        (K::Bsim4, "db") => (3, "dbody"),
        (K::Bsim4, "b'") => (4, "body"),
        (K::Bsim4, "sb") => (5, "sbody"),
        (K::Jfet, "s'") => (0, "source"),
        (K::Jfet, "d'") => (1, "drain"),
        (K::Diode, "a'") => (0, "int1"),
        _ => return None,
    }))
}

/// The `V(*)` columns of top-level devices' internal nodes ([`lt_internal_node`]); a T line's
/// `int1`/`int2` are the nodes behind its ports' Z0 resistors, `V(p) - Z0*I` of the port
/// (LTspice's lossless line; probe devprobe/print_w_vstar).
fn vstar_internals(
    c: &Circuit,
    unk_name: &[fs_ir::IStr],
    unk_kind: &[UnknownKind],
    want: &dyn Fn(&str) -> bool,
) -> Result<Vec<DevV>, Decline> {
    let by_name: HashMap<&str, InstId> = (c.instances.iter().enumerate())
        .filter(|(_, i)| !i.flags.synthetic && !fs_ir::inside(&i.name) && want(&i.name))
        .map(|(k, i)| (&*i.name, k as InstId))
        .collect();
    let mut out = Vec::new();
    for u in c.unknowns.len()..unk_kind.len() {
        let Some((owner, role)) = unk_name[u].as_str().rsplit_once('#') else {
            continue;
        };
        let Some(&i) = by_name.get(owner) else {
            continue;
        };
        let inst = &c.instances[i as usize];
        match lt_internal_node(inst.kind, unk_kind[u], role) {
            Some(Some((rank, lt))) => out.push(DevV {
                inst: i,
                rank,
                lt,
                col: match (inst.kind, role) {
                    // the body diode and Rb in series between S and D carry one current I:
                    // ours S -Rb- b' -|>|- D gives V(b') = V(S) - I*Rb, LTspice's
                    // S -|>|- body -Rb- D gives V(body) = V(D) + I*Rb
                    (InstKind::Vdmos, "b'") => SaveCol::Lin(vec![
                        (1.0, inst.terminals[0]),
                        (1.0, inst.terminals[2]),
                        (-1.0, u as UnknownId),
                    ]),
                    _ => SaveCol::Unk(u as UnknownId),
                },
            }),
            Some(None) => {}
            None => {
                return Err(Decline::new(
                    "lt:print:vstar-internal",
                    Some(i),
                    format!(
                        ".print V(*) with the device-internal node {}: LTspice also writes \
                         the internal nodes of top-level devices, and its name for this one \
                         is not known",
                        unk_name[u].as_str()
                    ),
                ));
            }
        }
    }
    // a T line's int1/int2 after its i1/i2 (`V(p) - Z0*I` of port 1, 2)
    let mut ints = Vec::new();
    for d in &out {
        let inst = &c.instances[d.inst as usize];
        let (InstKind::TLine, &SaveCol::Unk(b), k @ 0..=1) = (inst.kind, &d.col, d.rank) else {
            continue;
        };
        let z0 = match fs_dev::tline::z0_param(inst, d.inst)? {
            Some(z) if z.is_finite() => z,
            _ => {
                return Err(Decline::new(
                    "lt:print:vstar-tline",
                    Some(d.inst),
                    format!("{}: no Z0 for V({}#int{})", inst.name, inst.name, k + 1),
                ));
            }
        };
        ints.push(DevV {
            inst: d.inst,
            rank: 2 + k,
            lt: if k == 0 { "int1" } else { "int2" },
            col: SaveCol::Lin(vec![(1.0, inst.terminals[2 * k as usize]), (-z0, b)]),
        });
    }
    out.extend(ints);
    Ok(out)
}

/// Every subcircuit instance path (`xu1`, `xu1.x2`): the proper `.`-prefixes of the flattened
/// element names and the port instance paths with their prefixes.
pub(crate) fn instance_paths(c: &Circuit) -> HashSet<&str> {
    let mut paths: HashSet<&str> = HashSet::default();
    for name in c
        .instances
        .iter()
        .filter(|i| fs_ir::inside(&i.name))
        .map(|i| i.name.rsplit_once('.').map_or("", |(p, _)| p))
        .chain(c.ports.iter().map(|sp| sp.inst.as_str()))
    {
        let mut rest = name;
        while !rest.is_empty() && paths.insert(rest) {
            rest = rest.rsplit_once('.').map_or("", |(p, _)| p);
        }
    }
    paths
}

/// Every output column LTspice can write for this circuit, in its order (see the "Output
/// columns" comment in [`plan`]); `default` marks the ones written without `.save`.
fn output_candidates(
    c: &Circuit,
    probes: &Probes,
    inst_probes: &[Vec<u32>],
    cap_state: &[Option<u32>],
    dev_v: &[DevV],
) -> Vec<OutCand> {
    let mut out = Vec::new();
    // subcircuit instance paths: the first segment of every flattened element or port path
    let sub: HashSet<&str> = c
        .instances
        .iter()
        .filter(|i| fs_ir::inside(&i.name))
        .filter_map(|i| i.name.split_once('.').map(|(p, _)| p))
        .chain(
            c.ports
                .iter()
                .map(|sp| sp.inst.split('.').next().unwrap_or("")),
        )
        .collect();
    let names = ColNames::new(c);
    // LTspice's netlist order (subcircuit contents in place of their X line,
    // `Circuit::out_order`)
    let netlist: Vec<usize> = if c.out_order.len() == c.instances.len() {
        c.out_order.iter().map(|&i| i as usize).collect()
    } else {
        (0..c.instances.len()).collect()
    };
    // LTspice numbers a node where an element first uses it, in netlist order: a node of an X
    // line counts where an element inside the subcircuit first uses it (probe
    // tests/decks/front/subnames/sn_order: `X1 a b c st` whose contents use c, b, a writes
    // V(c) V(b) V(a)); a node no element uses keeps its place after the others
    let mut first_seen = vec![usize::MAX; c.unknowns.len()];
    let mut seen = 0usize;
    for &i in &netlist {
        for &t in &c.instances[i].terminals {
            if let Some(f) = first_seen.get_mut(t as usize) {
                if *f == usize::MAX {
                    *f = seen;
                    seen += 1;
                }
            }
        }
    }
    let mut node_order: Vec<usize> = (1..c.unknowns.len())
        .filter(|&u| c.unknowns[u].kind != UnknownKind::Branch)
        .collect();
    node_order.sort_by_key(|&u| (first_seen[u], u));
    for u in node_order {
        let unk = &c.unknowns[u];
        let internal = unk.kind == UnknownKind::Internal
            || unk
                .name
                .split_once('.')
                .is_some_and(|(p, _)| sub.contains(p));
        out.push(OutCand {
            key: OutKey::V(u as UnknownId),
            name: format!("V({})", names.node(u)),
            col: SaveCol::Unk(u as UnknownId),
            default: !internal,
        });
    }
    // type rank, then the model's first use within the rank, then netlist order
    let mut first_use: HashMap<(u8, Option<fs_ir::ModelId>), usize> = HashMap::default();
    let mut order: Vec<(u8, usize, usize, usize)> = netlist
        .iter()
        .enumerate()
        .map(|(pos, &i)| {
            let inst = &c.instances[i];
            let r = lt_type_rank(inst);
            (r, *first_use.entry((r, inst.model)).or_insert(pos), pos, i)
        })
        .collect();
    order.sort_unstable();
    // `V(*)`'s device-internal nodes after the circuit nodes, per device in the current
    // columns' order, each device's in LTspice's own order (probe devprobe/print_vint)
    for &(_, _, _, i) in &order {
        let mut mine: Vec<&DevV> = dev_v.iter().filter(|d| d.inst as usize == i).collect();
        mine.sort_by_key(|d| d.rank);
        for d in mine {
            out.push(OutCand {
                key: OutKey::DevV(d.inst, d.lt),
                name: format!("V({}#{})", c.instances[i].name, d.lt),
                col: d.col.clone(),
                default: false,
            });
        }
    }
    for (_, _, _, i) in order {
        let inst = &c.instances[i];
        let top = !inst.flags.synthetic && !fs_ir::inside(&inst.name);
        let dev = names.elem(i);
        let ii = i as InstId;
        let mut push = |key, name, col, default| {
            out.push(OutCand {
                key,
                name,
                col,
                default,
            })
        };
        let kinds = fs_ir::term_currents(inst.kind);
        if !kinds.is_empty() {
            // a terminal current the device does not report: a BJT without substrate junction
            // has Is = 0 (LTspice writes 0, probe of3_one_i_q1); any other is NaN (a NOTICE
            // names it, never a silent value)
            for &n in kinds.iter().take(match inst.kind {
                InstKind::LossyLine => inst.terminals.len(),
                InstKind::SParam => inst.terminals.len() / 2,
                _ => kinds.len(),
            }) {
                let p = inst_probes[i]
                    .iter()
                    .copied()
                    .find(|&k| probes.list[k as usize].1 == n);
                let col = match p {
                    Some(k) => SaveCol::Probe(k),
                    None if n == "Is" && inst.kind == InstKind::Bjt => SaveCol::Zero,
                    None => SaveCol::Nan,
                };
                push(
                    OutKey::Term(ii, n.into()),
                    format!("{n}({dev})"),
                    col,
                    top && p.is_some(),
                );
            }
            continue;
        }
        if let Some(b) = inst.branch {
            let col = match (inst.kind, inst_probes[i].first()) {
                (InstKind::Inductor, Some(&k)) => SaveCol::UnkProbe(b, k),
                _ => SaveCol::Unk(b),
            };
            push(OutKey::I(ii), format!("I({dev})"), col, top);
            continue;
        }
        if let Some(s) = cap_state[i] {
            // the core's charge current plus the device's own part (IC hold), if any
            let col = match inst_probes[i].first() {
                Some(&k) => SaveCol::StateProbe(s, k),
                None => SaveCol::State(s),
            };
            push(OutKey::I(ii), format!("I({dev})"), col, top);
            continue;
        }
        let named_i = inst_probes[i]
            .iter()
            .any(|&k| probes.list[k as usize].1 == "I");
        if !named_i {
            // `.save I(..)` of an element without an `I` probe: its first probe, or NaN when it
            // reports none (K); never written by default
            let col = inst_probes[i]
                .first()
                .map_or(SaveCol::Nan, |&k| SaveCol::Probe(k));
            push(OutKey::I(ii), format!("I({dev})"), col, false);
        }
        for &k in &inst_probes[i] {
            let n = probes.list[k as usize].1;
            let key = if n == "I" {
                OutKey::I(ii)
            } else {
                OutKey::Term(ii, n.into())
            };
            push(key, format!("{n}({dev})"), SaveCol::Probe(k), top);
        }
    }
    for (k, sp) in c.ports.iter().enumerate() {
        // like LTspice (probe devprobe/tg_x_unknown_param): the port currents of every
        // top-level subcircuit instance, after the element currents
        out.push(OutCand {
            key: OutKey::Port(k as u32),
            name: names.port(k),
            col: SaveCol::Port(k as u32),
            default: !sp.inst.contains(".x"),
        });
    }
    out
}

/// Whether terminal `t` of `inst` can carry current (`Ix`): the inputs of an A-device
/// (n1..n5) and its pins tied to com sense only (they are not part of the device),
/// as do the control pins of controlled sources and voltage-controlled switches (terminals
/// after the output pair); everything else may carry current.
pub(crate) fn carries(inst: &fs_ir::Instance, t: usize) -> bool {
    let n = inst.terminals.len();
    match inst.kind {
        InstKind::LtADevice if n == 8 => {
            t == 7 || (t >= 5 && inst.terminals[t] != inst.terminals[7])
        }
        InstKind::Vcvs
        | InstKind::Vccs
        | InstKind::Laplace
        | InstKind::LtSwitch
        | InstKind::PSwitch => t < 2,
        InstKind::Ibis => !matches!(t, 1 | 2),
        _ => true,
    }
}

/// The sign of `I(..)` as the current into the first terminal: LTspice counts the current of a
/// voltage-controlled switch from the second terminal to the first.
pub(crate) fn into_first(kind: InstKind) -> f64 {
    match kind {
        InstKind::LtSwitch | InstKind::PSwitch => -1.0,
        _ => 1.0,
    }
}

/// The current names of a transistor or lossy line by terminal position; empty: the element has
/// one current `I`, or [`term_col`] knows its own rule.
pub(crate) fn terminal_names(kind: InstKind) -> &'static [&'static str] {
    match kind {
        InstKind::Mos1 | InstKind::Mos2 | InstKind::Mos3 | InstKind::Bsim3 | InstKind::Bsim4 => {
            &["Id", "Ig", "Is", "Ib"]
        }
        InstKind::Vdmos | InstKind::Jfet => &["Id", "Ig", "Is"],
        InstKind::Igbt => &["Ic", "Ig", "Ie"],
        InstKind::Bjt => &["Ic", "Ib", "Ie", "Is"],
        InstKind::Ltra => &["Ia", "Ic", "Ib", "Id"],
        _ => &[],
    }
}

/// The current into terminal `t` of element `inst` (id `i`) as one of its own output columns
/// (`OutCand` of [`output_candidates`]) and a sign: a multi-terminal device's terminal current
/// (`Id`/`Ig`/`Is`/`Ib`, `Ic`/`Ib`/`Ie`/`Is`, in terminal order), or for an element with exactly
/// two current-carrying terminals its current `I(..)`, which flows in at the first and out at
/// the second ([`into_first`]). `None`: the element reports no such current.
fn term_col(
    cur_of: &HashMap<OutKey, SaveCol>,
    inst: &fs_ir::Instance,
    i: InstId,
    t: usize,
) -> Option<(SaveCol, f64)> {
    let names: &[&str] = match inst.kind {
        InstKind::TLine => return None,
        // the reference nodes have no column (written as NaN with the NOTICE)
        InstKind::LossyLine => {
            return (cur_of.get(&OutKey::Term(i, fs_ir::line_currents().get(t)?.to_string())))
                .filter(|s| !matches!(s, SaveCol::Nan))
                .map(|s| (s.clone(), 1.0));
        }
        // out of the `-` node of a port what goes into its `+` node
        InstKind::SParam => {
            let name = fs_ir::line_currents().get(t / 2)?.to_string();
            return (cur_of.get(&OutKey::Term(i, name)))
                .filter(|s| !matches!(s, SaveCol::Nan))
                .map(|s| (s.clone(), if t % 2 == 0 { 1.0 } else { -1.0 }));
        }
        InstKind::Ibis => &["I1", "I2", "I3", "I4", "I5", "I6"],
        // The A-device's own pin currents, into com / n7 / n6; inputs carry
        // none ([`carries`]), an output on com writes no column (lookup fails: NaN)
        InstKind::LtADevice if inst.terminals.len() == 8 => {
            let n = match t {
                7 => "I8",
                6 => "I7",
                5 => "I6",
                _ => return None,
            };
            return cur_of
                .get(&OutKey::Term(i, n.to_string()))
                .map(|s| (s.clone(), 1.0));
        }
        kind => terminal_names(kind),
    };
    if !names.is_empty() {
        let n = names.get(t)?;
        return cur_of
            .get(&OutKey::Term(i, (*n).to_string()))
            .map(|s| (s.clone(), 1.0));
    }
    let carrying: Vec<usize> = (0..inst.terminals.len())
        .filter(|&k| carries(inst, k))
        .collect();
    if carrying.len() != 2 || !carrying.contains(&t) {
        return None;
    }
    let sg = into_first(inst.kind) * if t == carrying[0] { 1.0 } else { -1.0 };
    cur_of.get(&OutKey::I(i)).map(|s| (s.clone(), sg))
}

/// [`port_name`] with a `.` before the port: no two are the same.
fn flat_port(sp: &fs_ir::SubcktPort) -> String {
    format!("Ix({}.{})", sp.inst, sp.port)
}

pub(crate) fn port_name(sp: &fs_ir::SubcktPort) -> String {
    let path = sp.inst.strip_prefix('x').unwrap_or(&sp.inst);
    format!("Ix({}:{})", path.replace(".x", ":"), sp.port.to_uppercase())
}

/// The current into a pin of an IBIS part: the currents of all elements there ([`Circuit::pins`]).
fn pin_col(c: &Circuit, cur_of: &HashMap<OutKey, SaveCol>, pin: &fs_ir::SubcktPort) -> PortCol {
    let mut col = PortCol::default();
    for &(i, t) in &pin.terms {
        let inst = &c.instances[i as usize];
        match term_col(cur_of, inst, i, t as usize) {
            Some(x) => col.cols.push(x),
            None => {
                col.nan = true;
                col.nan_why = format!("element {} at the pin", inst.name.to_uppercase());
            }
        }
    }
    col
}

/// Lookup tables for the saved port currents' recipes ([`PortCol`]): per saved instance path
/// its elements (every instance whose name has the path as a `.`-prefix, nested ones
/// included), per such element its device contributions and core-owned linear capacitors.
struct PortIndex {
    insts_of: HashMap<String, Vec<InstId>>,
    contribs_of: HashMap<InstId, Vec<usize>>,
    caps_of: HashMap<InstId, Vec<usize>>,
}

impl PortIndex {
    fn new(
        c: &Circuit,
        contribs: &[Contrib],
        n_dev_cells: &[usize; 3],
        caps: &LinCaps,
        saves: &[SaveCol],
    ) -> Self {
        let mut insts_of: HashMap<String, Vec<InstId>> = saves
            .iter()
            .filter_map(|s| match *s {
                SaveCol::Port(k) => {
                    let sp = c.ports.get(k as usize)?;
                    Some((sp.inst.clone(), Vec::new()))
                }
                _ => None,
            })
            .collect();
        let mut member = vec![false; c.instances.len()];
        for (i, inst) in c.instances.iter().enumerate() {
            for (pos, _) in inst.name.match_indices('.') {
                if let Some(v) = insts_of.get_mut(&inst.name[..pos]) {
                    v.push(i as InstId);
                    member[i] = true;
                }
            }
        }
        let is_member = |i: InstId| member.get(i as usize).copied().unwrap_or(false);
        let mut contribs_of: HashMap<InstId, Vec<usize>> = HashMap::default();
        for (k, ct) in contribs.iter().enumerate() {
            // device cells only: core cells (linear C/L aggregates) are not per instance
            if is_member(ct.inst) && (ct.cell as usize) < n_dev_cells[class_rank(ct.class)] {
                contribs_of.entry(ct.inst).or_default().push(k);
            }
        }
        let mut caps_of: HashMap<InstId, Vec<usize>> = HashMap::default();
        for k in 0..caps.c.len() {
            if is_member(caps.inst[k]) {
                caps_of.entry(caps.inst[k]).or_default().push(k);
            }
        }
        PortIndex {
            insts_of,
            contribs_of,
            caps_of,
        }
    }

    /// The recipe of port `k` of `c.ports` ([`PortCol`]).
    fn col(
        &self,
        c: &Circuit,
        contribs: &[Contrib],
        caps: &LinCaps,
        cur_of: &HashMap<OutKey, SaveCol>,
        k: usize,
    ) -> PortCol {
        let sp = &c.ports[k];
        let mut col = PortCol::default();
        // a net nothing but X lines connect to: no current
        let Some(u) = sp.node else {
            return col;
        };
        let mine: HashSet<(InstId, u32)> = sp.terms.iter().copied().collect();
        for &i in self.insts_of.get(&sp.inst).map_or(&[][..], |v| &v[..]) {
            let inst = &c.instances[i as usize];
            // a `.machine` output is not part of the port current: LTspice counts no connection
            // for a machine and reports no current of it (probes
            // m17_subckt, m36_abbrev: `Ix` is the inner resistor's current alone)
            if inst.kind == InstKind::LtMachine {
                continue;
            }
            // the element's terminals on the port's net, and those written as this port
            let on_net = (0..inst.terminals.len()).filter(|&t| inst.terminals[t] == u);
            let (n_on, n_mine) = on_net.fold((0, 0), |(a, b), t| {
                (a + 1, b + usize::from(mine.contains(&(i, t as u32))))
            });
            if n_mine == 0 {
                continue;
            }
            if n_mine < n_on {
                // terminals of one element on the net belong to different ports (ports tied
                // together, or a port and the global net it is tied to): the row sum cannot
                // split them. A resistor or capacitor with both ends on the net carries no
                // current. Otherwise only the current-carrying terminals count (inputs and
                // control pins sense only, [`carries`]): none written as this port: no
                // current; all of them written as this port: the row sum below; else the
                // element's own terminal currents ([`term_col`]), or NaN (said once per
                // instance) when it reports none for one of them
                if inst.terminals.len() == 2
                    && matches!(
                        inst.kind,
                        InstKind::Resistor | InstKind::Capacitor | InstKind::CapRser
                    )
                {
                    continue;
                }
                let on: Vec<usize> = (0..inst.terminals.len())
                    .filter(|&t| inst.terminals[t] == u && carries(inst, t))
                    .collect();
                let is_mine = |t: usize| mine.contains(&(i, t as u32));
                if !on.iter().any(|&t| is_mine(t)) {
                    continue;
                }
                if on.iter().any(|&t| !is_mine(t)) {
                    let own: Option<Vec<(SaveCol, f64)>> = on
                        .iter()
                        .filter(|&&t| is_mine(t))
                        .map(|&t| term_col(cur_of, inst, i, t))
                        .collect();
                    match own {
                        Some(v) => col.cols.extend(v),
                        None => {
                            // Say which pins share the net (other ports of this
                            // instance, or a global node the port is tied to)
                            let mut what: Vec<String> = on
                                .iter()
                                .map(|&t| {
                                    let p = c.ports.iter().find(|p| {
                                        p.inst == sp.inst && p.terms.contains(&(i, t as u32))
                                    });
                                    match p {
                                        Some(p) => format!("port {}", p.port.to_uppercase()),
                                        None if u == 0 => "the global node 0".to_string(),
                                        None => "a global node".to_string(),
                                    }
                                })
                                .collect();
                            what.sort();
                            what.dedup();
                            let name = inst.name.rsplit('.').next().unwrap_or(&inst.name);
                            col.nan = true;
                            col.nan_why = format!(
                                "element {} inside has current-carrying pins on one net \
                                 written as {}",
                                name.to_uppercase(),
                                what.join(" and ")
                            );
                            return col;
                        }
                    }
                    continue;
                }
            }
            let rows: Vec<(UnknownId, f64)> = if u != 0 {
                vec![(u, 1.0)]
            } else {
                // KCL over the element: minus the currents into its other terminals
                let mut r: Vec<UnknownId> =
                    inst.terminals.iter().copied().filter(|&r| r != 0).collect();
                r.sort_unstable();
                r.dedup();
                r.into_iter().map(|r| (r, -1.0)).collect()
            };
            for &(row, sg) in &rows {
                for &ci in self.contribs_of.get(&i).map_or(&[][..], |v| &v[..]) {
                    match contribs[ci].target {
                        Target::Mat(r, cl) if r == row => col.mat.push((ci, cl as usize, sg)),
                        Target::Rhs(r) if r == row => col.rhs.push((ci, -sg)),
                        _ => {}
                    }
                }
                for &kc in self.caps_of.get(&i).map_or(&[][..], |v| &v[..]) {
                    if caps.a[kc] == row {
                        col.caps.push((kc, sg));
                    }
                    if caps.b[kc] == row {
                        col.caps.push((kc, -sg));
                    }
                }
            }
        }
        col
    }
}

/// Static notice (warn only, G16 row): a B source whose `round()`,
/// `floor()`, `ceil()` or `int()` reads one of its own terminal voltages holds discrete state
/// (a quantised counter or latch cell, tests/decks/guards/newton_jump_counter*). Its value
/// flips at a threshold crossing that no step rule locates (LTspice does not either), so the
/// held value can depend on the step size. One line per such source, the first
/// `HELD_NOTICE_MAX`, then the count.
fn held_state_notices(c: &Circuit) -> Vec<String> {
    const HELD_NOTICE_MAX: usize = 5;
    let mut hits = Vec::new();
    for inst in &c.instances {
        if !matches!(
            inst.kind,
            InstKind::BehavioralV | InstKind::BehavioralI | InstKind::BehavioralR
        ) {
            continue;
        }
        let own: Vec<UnknownId> = (inst.terminals.iter().copied())
            .filter(|&u| u != fs_ir::GROUND)
            .collect();
        let hit = inst.params.iter().find_map(|p| match p.value {
            Value::Expr(e) => quantised_own(&c.exprs, e, &own),
            _ => None,
        });
        if let Some((f, u)) = hit {
            hits.push((lt_inst_name(&inst.name), f, u));
        }
    }
    let mut out: Vec<String> = (hits.iter().take(HELD_NOTICE_MAX))
        .map(|(name, f, u)| {
            format!(
                "NOTICE: {name} applies {f}() to its own node voltage V({}) (held discrete \
                 state, e.g. a counter): its flips are not located in time, so the held value can \
                 depend on the step size; compare with a smaller maxstep",
                lt_log_name(&c.unknowns[*u as usize].name)
            )
        })
        .collect();
    if hits.len() > HELD_NOTICE_MAX {
        out.push(format!(
            "NOTICE: {} B sources hold quantised state ({HELD_NOTICE_MAX} listed)",
            hits.len()
        ));
    }
    out
}

/// The first `round`/`floor`/`ceil`/`int` under `root` whose argument reads one of the node
/// voltages `own`, as (function name, node).
fn quantised_own(
    pool: &fs_ir::ExprPool,
    root: fs_ir::ExprId,
    own: &[UnknownId],
) -> Option<(&'static str, UnknownId)> {
    use fs_ir::{ExprNode, Leaf, Op};
    if own.is_empty() || own.len() > 64 || root as usize >= pool.nodes.len() {
        return None;
    }
    // the subexpressions of `root` (operands precede users: ascending ids are bottom-up)
    let mut ids = vec![root];
    let mut stack = vec![root];
    let mut seen = std::collections::HashSet::from([root]);
    while let Some(id) = stack.pop() {
        if let ExprNode::Op(_, args) = pool.get(id) {
            for &a in args {
                if (a as usize) < pool.nodes.len() && seen.insert(a) {
                    ids.push(a);
                    stack.push(a);
                }
            }
        }
    }
    ids.sort_unstable();
    // the own node voltages each subexpression reads, as a bit set over `own`
    let mut reads: HashMap<fs_ir::ExprId, u64> =
        HashMap::with_capacity_and_hasher(ids.len(), Default::default());
    for id in ids {
        let r = match pool.get(id) {
            ExprNode::Leaf(Leaf::V(u)) => own.iter().position(|x| x == u).map_or(0, |k| 1 << k),
            ExprNode::Op(op, args) => {
                let r = (args.iter()).fold(0, |m, a| m | reads.get(a).copied().unwrap_or(0));
                let f = match op {
                    Op::Round => "round",
                    Op::Floor => "floor",
                    Op::Ceil => "ceil",
                    Op::Int => "int",
                    _ => "",
                };
                if !f.is_empty() && r != 0 {
                    return Some((f, own[r.trailing_zeros() as usize]));
                }
                r
            }
            _ => 0,
        };
        reads.insert(id, r);
    }
    None
}

/// The log lines LTspice writes for the DC-floating components (probes
/// `core/float_*`, `core/caponly*`), one per component, in node order.
fn floating_warnings(c: &Circuit) -> Vec<String> {
    floating_components(c)
        .iter()
        .map(|f| {
            let node = lt_log_name(&c.unknowns[f.named as usize].name);
            match f.isrc {
                Some(i) => format!(
                    "ERROR: Node {node} is floating and connected to current source {}",
                    lt_inst_name(&c.instances[i as usize].name)
                ),
                None => format!("WARNING: Node {node} is floating."),
            }
        })
        .collect()
}

/// A node of a component that touches only linear capacitors and independent current sources
/// and has no path to ground through anything (the transient matrix is singular), if any.
fn cap_island(c: &Circuit) -> Option<UnknownId> {
    let n = c.unknowns.len();
    let mut d = Dsu::new(n);
    let mut other = vec![false; n];
    for inst in &c.instances {
        let t = &inst.terminals;
        for w in t.windows(2) {
            d.join(w[0], w[1]);
        }
        if let Some(b) = inst.branch {
            if let Some(&f) = t.first() {
                d.join(b, f);
            }
        }
        if !matches!(inst.kind, InstKind::Capacitor | InstKind::Isource) {
            for &u in t {
                other[u as usize] = true;
            }
        }
    }
    let g = d.find(0);
    let mut comp_other: BTreeMap<u32, bool> = BTreeMap::new();
    for u in 1..n as u32 {
        let r = d.find(u);
        *comp_other.entry(r).or_insert(false) |= other[u as usize];
    }
    (1..n as u32).find(|&u| {
        let r = d.find(u);
        r != g && matches!(c.unknowns[u as usize].kind, UnknownKind::Node) && !comp_other[&r]
    })
}

impl Planner<'_> {
    /// A core-owned cell (linear C/L aggregate or history) at canonical position (inst, seq).
    fn cell_core(&mut self, class: Class, target: Target, inst: InstId, seq: u32) -> CellId {
        let v = &mut self.cells[class_rank(class)];
        v.push(CellDecl { target, inst, seq });
        (v.len() - 1) as CellId
    }
}

/// Sort contributions per target by (class, inst, seq) and emit CSR lists per class.
fn build_schedule(contribs: &[Contrib], n_slots: usize, n_unk: usize) -> Schedule {
    let mut order: Vec<usize> = (0..contribs.len()).collect();
    order.sort_by_key(|&k| {
        let c = &contribs[k];
        (c.inst, c.seq)
    });
    let mut s = Schedule::default();
    for cls in 0..3 {
        let mut mat: Vec<Vec<u32>> = vec![Vec::new(); n_slots];
        let mut rhs: Vec<Vec<u32>> = vec![Vec::new(); n_unk];
        for &k in &order {
            let c = &contribs[k];
            if class_rank(c.class) != cls {
                continue;
            }
            match c.target {
                Target::Mat(..) => mat[c.index as usize].push(c.cell),
                Target::Rhs(_) => rhs[c.index as usize].push(c.cell),
            }
        }
        for (dst, lists) in [(&mut s.mat[cls], mat), (&mut s.rhs[cls], rhs)] {
            dst.ptr.push(0);
            for l in lists {
                dst.cell.extend_from_slice(&l);
                dst.ptr.push(dst.cell.len() as u32);
            }
        }
    }
    for slot in 0..n_slots {
        if s.mat[2].range(slot).is_empty() {
            s.non_iter_slots.push(slot as u32);
        } else {
            s.iter_slots.push(slot as u32);
        }
    }
    for row in 1..n_unk {
        if !s.rhs[2].range(row).is_empty() {
            s.iter_rows.push(row as u32);
        }
    }
    s
}

/// Symbolic LU of the plan: the sparse S1 analysis, or the block path when
/// `PlanOptions::lu_block` selects it (M2). The block path is chosen once here and never
/// switched later; a circuit it cannot take falls back to the sparse analysis with a NOTICE
/// (never silently).
fn lu_structure(
    c: &Circuit,
    o: &PlanOptions,
    opts: &Opts,
    pattern: &fs_lu::Pattern,
    unk_kind: &[UnknownKind],
    unk_name: &[fs_ir::IStr],
    cache: Option<&crate::StepCache>,
) -> Result<(LuSym, Option<String>), Decline> {
    let sparse_err = |e: fs_lu::LuError| {
        let col = match e {
            fs_lu::LuError::StructurallySingular { col }
            | fs_lu::LuError::Pivot { col, .. }
            | fs_lu::LuError::Singular { col }
            | fs_lu::LuError::InvalidPattern { col, .. } => col,
            // G14: the static program exceeds the size budget
            fs_lu::LuError::TooLarge(sz) => {
                return Decline::new("core:matrix:too-large", None, sz.to_string());
            }
        };
        Decline::new(
            "core:matrix:structurally-singular",
            None,
            format!(
                "matrix is structurally singular at unknown {}",
                unk_name.get(col as usize + 1).map_or("?", |s| s.as_str())
            ),
        )
    };
    // G14 loop tier: real-LU analyses only (the complex LU of .ac/.noise/.tf has none)
    let loop_fma = if c.analyses.iter().all(|a| {
        matches!(
            a,
            fs_ir::Analysis::Tran { .. } | fs_ir::Analysis::Op | fs_ir::Analysis::Dc { .. }
        )
    }) {
        opts.lu_loop_fma
    } else {
        0
    };
    let sparse = || {
        let lphase = lu::LPhase::for_spec(o.spec);
        match cache {
            Some(k) => k.symbolic(pattern, lphase, opts.lu_max_fma, opts.lu_s1, loop_fma),
            None => lu::Symbolic::analyze_s1_loop(
                pattern,
                lphase,
                opts.lu_max_fma,
                opts.lu_s1,
                loop_fma,
            ),
        }
    };
    let block = || -> Result<fs_lu::BlockLu, String> {
        crate::lublk::eligible(c)?;
        let br = crate::lublk::branch_flags(c, unk_kind, pattern.n);
        fs_lu::BlockLu::analyze_branches(pattern, &br).map_err(|e| match e {
            fs_lu::LuError::TooLarge(sz) => format!("block program over G14b: {sz}"),
            e => format!("block analysis failed: {e:?}"),
        })
    };
    let used = |b: &fs_lu::BlockLu, why: &str| {
        let z = b.size();
        format!(
            "NOTICE: block LU used ({why}; block path): {} unknowns, {} \
             supernodes, {:.3e} multiply-adds per factorization, {:.1} MB",
            z.n,
            z.supernodes,
            z.fma as f64,
            z.bytes() as f64 / 1e6
        )
    };
    match o.lu_block {
        LuBlock::Off => Ok((LuSym::Sparse(sparse().map_err(sparse_err)?), None)),
        LuBlock::Force => match block() {
            Ok(b) => {
                let n = used(&b, "forced");
                Ok((LuSym::Block(Box::new(b)), Some(n)))
            }
            Err(why) => {
                let n = format!(
                    "NOTICE: core:matrix:block-declined: block LU not used ({why}); the sparse LU \
                     runs instead"
                );
                Ok((LuSym::Sparse(sparse().map_err(sparse_err)?), Some(n)))
            }
        },
        LuBlock::Auto => match sparse() {
            // Block LU selection: an S1 program over the pair budget (a loop program,
            // `fs_lumaxfma`, default G14_LU_MAX_FMA multiply-adds) takes the block path when
            // the circuit is eligible; an ineligible one keeps the loop tier (no notice: today's
            // engine). Structure and constants only, decided once per plan.
            Ok(s) if s.static_looped() => match block() {
                Ok(b) => {
                    let (_, fma) = s.static_counts();
                    let n = used(
                        &b,
                        &format!(
                            "sparse S1 program is a loop program: {fma} multiply-adds over \
                             fs_lumaxfma={}",
                            opts.lu_max_fma
                        ),
                    );
                    Ok((LuSym::Block(Box::new(b)), Some(n)))
                }
                Err(_) => Ok((LuSym::Sparse(s), None)),
            },
            // Block LU selection: a static S1 program of at least MIN_PAIRS pairs
            // takes the block path when the circuit is eligible and the block program's
            // modelled cost per step (`lublk::block_wins`: multiply-adds, stored values and
            // supernode widths against the sparse tape model) is lower by the margin. The
            // block fill decides: on meshes whose branch groups break the orders the block
            // program has many times the sparse pairs (pdn_mesh 17x, stays sparse).
            Ok(s) if s.info().pairs >= crate::lublk::select::MIN_PAIRS => match block() {
                Ok(b) => {
                    let (win, sparse_cyc, block_cyc) =
                        crate::lublk::block_wins(&s.info(), &b.size());
                    if win {
                        let n = used(
                            &b,
                            &format!(
                                "modelled {block_cyc:.3e} cycles per step against \
                                 {sparse_cyc:.3e} for the sparse S1 program of {} \
                                 multiply-adds",
                                s.info().pairs
                            ),
                        );
                        Ok((LuSym::Block(Box::new(b)), Some(n)))
                    } else {
                        Ok((LuSym::Sparse(s), None))
                    }
                }
                Err(_) => Ok((LuSym::Sparse(s), None)),
            },
            Ok(s) => Ok((LuSym::Sparse(s), None)),
            Err(fs_lu::LuError::TooLarge(sz)) => match block() {
                Ok(b) => {
                    let n = used(&b, &format!("sparse program over G14: {sz}"));
                    Ok((LuSym::Block(Box::new(b)), Some(n)))
                }
                Err(why) => Err(Decline::new(
                    "core:matrix:too-large",
                    None,
                    format!("{sz}; block LU declined: {why}"),
                )),
            },
            Err(e) => Err(sparse_err(e)),
        },
    }
}

#[cfg(test)]
mod port_name_tests {
    use super::port_name;

    /// LTspice's spelling (probe devprobe/of1_ix_op): instance lower case without its X,
    /// nested segments joined by `:`, the port upper case.
    #[test]
    fn port_names_as_ltspice() {
        let sp = |inst: &str, port: &str| fs_ir::SubcktPort {
            inst: inst.into(),
            port: port.into(),
            node: None,
            terms: Vec::new(),
        };
        assert_eq!(port_name(&sp("xu1", "vdd")), "Ix(u1:VDD)");
        assert_eq!(port_name(&sp("x1", "p")), "Ix(1:P)");
        assert_eq!(port_name(&sp("xu1.x2", "a")), "Ix(u1:2:A)");
        assert_eq!(port_name(&sp("x_u.v", "p")), "Ix(_u.v:P)");
    }

    /// LTspice's element spelling in column names (probes devprobe/of3_case_op, of3_xs_*).
    #[test]
    fn element_names_as_ltspice() {
        use super::HashSet;
        let xs: HashSet<&str> = ["xu1.a", "x.1", "x2", "x2.x_i.n"].into_iter().collect();
        let lt_elem_name = |s| super::lt_elem_name(s, &xs);
        assert_eq!(lt_elem_name("rx1"), "Rx1");
        assert_eq!(lt_elem_name("my3"), "My3");
        assert_eq!(lt_elem_name("xab.mq"), "ab:Mq");
        assert_eq!(lt_elem_name("r§foo"), "Foo");
        assert_eq!(lt_elem_name("x§u1.m§q1"), "§u1:Q1");
        assert_eq!(lt_elem_name("xu1.x2.rq"), "u1:2:Rq");
        assert_eq!(lt_elem_name("r_a.b"), "R_a.b");
        assert_eq!(lt_elem_name("x1.r_i.j"), "1:R_i.j");
        assert_eq!(lt_elem_name("xu1.a.r1"), "u1.a:R1");
        assert_eq!(lt_elem_name("x.1.r.top"), ".1:R.top");
        assert_eq!(lt_elem_name("x2.x_i.n.r.top"), "2:_i.n:R.top");
        let paths: HashSet<&str> = ["xu1", "xu1.x2", "x1"].into_iter().collect();
        let n = |s| super::lt_node_name(s, &paths);
        assert_eq!(n("out"), "out");
        assert_eq!(n("xu1.n007"), "u1:n007");
        assert_eq!(n("xu1.x2.mid"), "u1:2:mid");
        assert_eq!(n("x1.a.b"), "1:a.b");
        assert_eq!(n("n.1"), "n.1");
        assert_eq!(n("xu1.c1#n1"), "u1:c1#n1");
    }
}

#[cfg(test)]
mod port_split_tests {
    use super::{HashMap, InstKind, OutKey, SaveCol, carries, term_col};

    fn inst(kind: InstKind, terminals: &[u32]) -> fs_ir::Instance {
        fs_ir::Instance {
            name: "x1.e".into(),
            kind,
            terminals: terminals.to_vec(),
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
        }
    }

    /// A-device inputs and pins tied to com sense only; com and a driven output carry
    /// current; controlled sources and V-switches carry on their output pair only.
    #[test]
    fn carrying_terminals() {
        let a = inst(InstKind::LtADevice, &[0, 0, 18, 0, 0, 0, 17, 0]);
        let c: Vec<bool> = (0..8).map(|t| carries(&a, t)).collect();
        assert_eq!(c, [false, false, false, false, false, false, true, true]);
        let a = inst(InstKind::LtADevice, &[3, 0, 0, 0, 0, 5, 6, 0]);
        assert!(carries(&a, 5) && carries(&a, 6) && carries(&a, 7) && !carries(&a, 0));
        for k in [
            InstKind::Vcvs,
            InstKind::Vccs,
            InstKind::Laplace,
            InstKind::LtSwitch,
            InstKind::PSwitch,
        ] {
            let e = inst(k, &[1, 0, 2, 0]);
            assert_eq!(
                (0..4).map(|t| carries(&e, t)).collect::<Vec<_>>(),
                [true, true, false, false]
            );
        }
        let q = inst(InstKind::Bjt, &[1, 2, 0, 0]);
        assert!((0..4).all(|t| carries(&q, t)));
    }

    /// Terminal currents: device terminal probes in terminal order (not column order);
    /// two carrying terminals: `I(..)` in at the first, out at the second; nothing else.
    #[test]
    fn terminal_columns() {
        let mut cur: HashMap<OutKey, SaveCol> = HashMap::default();
        for (k, n) in ["Ic", "Ib", "Is", "Ie"].iter().enumerate() {
            cur.insert(OutKey::Term(7, (*n).into()), SaveCol::Probe(k as u32));
        }
        let q = inst(InstKind::Bjt, &[1, 2, 0, 0]);
        let probe = |c: Option<(SaveCol, f64)>| match c {
            Some((SaveCol::Probe(k), s)) => Some((k, s)),
            _ => None,
        };
        assert_eq!(probe(term_col(&cur, &q, 7, 2)), Some((3, 1.0))); // Ie
        assert_eq!(probe(term_col(&cur, &q, 7, 3)), Some((2, 1.0))); // Is
        cur.insert(OutKey::I(8), SaveCol::Probe(9));
        let i = inst(InstKind::Isource, &[1, 1]);
        assert_eq!(probe(term_col(&cur, &i, 8, 0)), Some((9, 1.0)));
        assert_eq!(probe(term_col(&cur, &i, 8, 1)), Some((9, -1.0)));
        let s = inst(InstKind::LtSwitch, &[1, 0, 2, 0]);
        assert_eq!(probe(term_col(&cur, &s, 8, 0)), Some((9, -1.0)));
        assert_eq!(probe(term_col(&cur, &s, 8, 1)), Some((9, 1.0)));
        assert_eq!(probe(term_col(&cur, &s, 8, 3)), None);
        let t = inst(InstKind::TLine, &[1, 0, 1, 0]);
        assert!(term_col(&cur, &t, 8, 0).is_none());
        // an element that reports no current of its own
        assert!(term_col(&cur, &i, 5, 0).is_none());
        // A-device pins: com -> I8, n7 -> I7, n6 -> I6 (in), inputs none; an output
        // whose column is not written (on com) has none
        for (k, n) in ["I8", "I7"].iter().enumerate() {
            cur.insert(OutKey::Term(4, (*n).into()), SaveCol::Probe(20 + k as u32));
        }
        let a = inst(InstKind::LtADevice, &[3, 0, 0, 0, 0, 0, 6, 5]);
        assert_eq!(probe(term_col(&cur, &a, 4, 7)), Some((20, 1.0)));
        assert_eq!(probe(term_col(&cur, &a, 4, 6)), Some((21, 1.0)));
        assert_eq!(probe(term_col(&cur, &a, 4, 5)), None);
        assert_eq!(probe(term_col(&cur, &a, 4, 0)), None);
    }
}
