//! PWL-ability classifier ("R3 in two phases", D30): labels every instance of an
//! [`fs_ir::Circuit`] as `exact`, `fit-1D`, `fit-device`, `observer` or `nonlinear`, estimates
//! the PWL corners (possible events) per element and records why behavioral sources are not
//! exact. Static analysis only: no event rates, no fit accuracy (those need the engine).
//!
//! Rules (normative for the report, not for the engine):
//! - **exact:** linear R/L/C/K/V/I/E/F/G/H, Laplace with a PWL input, TLine (linear, delayed),
//!   ideal diodes, LTspice SW/CSW with `Vh >= 0` (`Ih >= 0`), A-devices, behavioral sources /
//!   `R=`/`Q=`/`Flux=` expressions that are PWL in the unknowns ([`expr`]).
//! - **fit-1D:** junction diodes, PSpice VSWITCH/ISWITCH, smooth SW/CSW (`Vh < 0`), `I ... load`,
//!   expressions that become PWL after replacing smooth single-input, time-free sub-expressions
//!   by 1-D tables.
//! - **fit-device:** MOSFETs (VDMOS, level 1-3, BSIM3), BJT, JFET.
//! - **observer:** one-way elements (and their passive loads) whose outputs no non-observer
//!   reads, computed transitively over clusters ([`observers`]).
//! - **nonlinear:** everything else (multi-input smooth expressions, `delay`, `ddt` of PWL).
//!
//! Corner estimates (from the SIMetrix extraction scripts' defaults): 1-D fit 2 (3 segments),
//! junction diode 2 (I-V) + 3 (Q-V, when `cjo`/`cj0` is given), MOSFET 8 (switch with gain,
//! body diode, 3 PWL capacitors, typical), BJT 3, JFET 5.

pub mod expr;

use std::collections::BTreeMap;

use fs_ir::{Circuit, ExprId, GROUND, InstId, InstKind, Instance, Leaf, UnknownId, Value};

pub use expr::{FIT_CORNERS, Shape, Verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Class {
    Exact,
    Fit1D,
    FitDevice,
    Observer,
    Nonlinear,
}

impl Class {
    pub const ALL: [Class; 5] = [
        Class::Exact,
        Class::Fit1D,
        Class::FitDevice,
        Class::Observer,
        Class::Nonlinear,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Class::Exact => "exact",
            Class::Fit1D => "fit-1D",
            Class::FitDevice => "fit-device",
            Class::Observer => "observer",
            Class::Nonlinear => "nonlinear",
        }
    }
}

pub const DIODE_IV_CORNERS: u32 = 2;
pub const DIODE_QV_CORNERS: u32 = 3;
pub const MOS_CORNERS: u32 = 8;
pub const BJT_CORNERS: u32 = 3;
pub const JFET_CORNERS: u32 = 5;

#[derive(Clone, Debug, PartialEq)]
pub struct Reason {
    /// Op and operand shapes, e.g. `mul(affine,affine)`, `exp(affine)`, or a device key.
    pub idiom: String,
    /// The sub-expression (rendered, truncated) or a device note.
    pub example: String,
}

#[derive(Clone, Debug)]
pub struct InstClass {
    pub inst: InstId,
    /// Final class (observer overrides the intrinsic class).
    pub class: Class,
    /// Class ignoring the observer analysis.
    pub intrinsic: Class,
    /// Estimated PWL corners (0 for nonlinear elements).
    pub corners: u32,
    /// Why not exact (behavioral sources: blocking or fitted idioms; devices: the kind).
    pub reasons: Vec<Reason>,
    /// Staircase ops (`int`/`floor`/...) of continuous arguments: corner count unbounded.
    pub stair: bool,
    /// Uses `time` together with unknowns (time-varying coefficients).
    pub time_varying: bool,
}

#[derive(Clone, Debug, Default)]
pub struct CircuitClass {
    pub insts: Vec<InstClass>,
}

impl CircuitClass {
    pub fn count(&self, c: Class) -> usize {
        self.insts.iter().filter(|i| i.class == c).count()
    }

    /// No fit-device and no nonlinear element (observers excluded).
    pub fn pwl_after_1d(&self) -> bool {
        self.insts
            .iter()
            .all(|i| !matches!(i.class, Class::FitDevice | Class::Nonlinear))
    }

    /// No nonlinear element (observers excluded).
    pub fn pwl_after_device(&self) -> bool {
        self.insts.iter().all(|i| i.class != Class::Nonlinear)
    }

    /// Without fits.
    pub fn natively_pwl(&self) -> bool {
        self.insts
            .iter()
            .all(|i| matches!(i.class, Class::Exact | Class::Observer))
    }

    pub fn corners(&self) -> u64 {
        self.insts
            .iter()
            .filter(|i| i.class != Class::Observer)
            .map(|i| i.corners as u64)
            .sum()
    }
}

fn param<'a>(params: &'a [fs_ir::Param], key: &str) -> Option<&'a Value> {
    params.iter().rev().find(|p| p.key == key).map(|p| &p.value)
}

fn num(params: &[fs_ir::Param], key: &str) -> Option<f64> {
    match param(params, key) {
        Some(Value::Num(v)) => Some(*v),
        _ => None,
    }
}

fn model_params<'a>(c: &'a Circuit, i: &Instance) -> &'a [fs_ir::Param] {
    i.model
        .and_then(|m| c.models.get(m as usize))
        .map_or(&[], |m| &m.params)
}

/// Expression roots an instance evaluates at run time.
pub fn expr_roots(i: &Instance) -> Vec<ExprId> {
    let mut v: Vec<ExprId> = i
        .params
        .iter()
        .filter_map(|p| match &p.value {
            Value::Expr(e) => Some(*e),
            _ => None,
        })
        .collect();
    if let Some(l) = &i.laplace {
        v.push(l.input);
    }
    v
}

struct Cx<'a> {
    c: &'a Circuit,
    infos: Vec<expr::Info>,
}

impl Cx<'_> {
    fn leaf_name(&self, l: &Leaf) -> String {
        let un = |u: UnknownId| {
            self.c
                .unknowns
                .get(u as usize)
                .map_or("?".to_string(), |x| x.name.to_string())
        };
        match l {
            Leaf::V(u) => format!("V({})", un(*u)),
            Leaf::Branch(u) => format!("I[{}]", un(*u)),
            Leaf::DeviceCurrent(i) => format!(
                "I({})",
                self.c
                    .instances
                    .get(*i as usize)
                    .map_or("?", |x| x.name.as_str())
            ),
            Leaf::Time => "time".into(),
            Leaf::Temp => "temp".into(),
            Leaf::S => "s".into(),
            Leaf::X => "x".into(),
        }
    }

    fn render(&self, id: ExprId) -> String {
        expr::render(&self.c.exprs, id, &|l| self.leaf_name(l), 90)
    }

    /// Classify an expression-defined element; returns (class, corners, reasons, stair, tv).
    fn expr_class(&self, roots: &[ExprId]) -> (Class, u32, Vec<Reason>, bool, bool) {
        let mut class = Class::Exact;
        let (mut corners, mut stair, mut tv) = (0u32, false, false);
        let mut reasons = Vec::new();
        for &r in roots {
            let rc = expr::classify_root(&self.c.exprs, &self.infos, r);
            corners = corners.saturating_add(rc.corners);
            stair |= rc.stair;
            tv |= rc.time;
            let cl = match rc.verdict {
                Verdict::Exact => Class::Exact,
                Verdict::Fit1D => Class::Fit1D,
                Verdict::Nonlinear => Class::Nonlinear,
            };
            if cl == Class::Nonlinear {
                corners = corners.saturating_sub(rc.corners);
            }
            class = class.max(cl);
            for (idiom, id) in rc.idioms {
                reasons.push(Reason {
                    idiom,
                    example: self.render(id),
                });
            }
        }
        if class == Class::Exact {
            reasons.clear();
        }
        (class, corners, reasons, stair, tv)
    }
}

fn reason(idiom: impl Into<String>, example: impl Into<String>) -> Vec<Reason> {
    vec![Reason {
        idiom: idiom.into(),
        example: example.into(),
    }]
}

/// Is the expression `id` the terminal difference `V(a) - V(b)` of a two-terminal element?
fn is_own_voltage(c: &Circuit, id: ExprId, a: UnknownId, b: UnknownId) -> bool {
    use fs_ir::{ExprNode, Op};
    let is_v =
        |e: ExprId, u: UnknownId| matches!(c.exprs.get(e), ExprNode::Leaf(Leaf::V(x)) if *x == u);
    match c.exprs.get(id) {
        ExprNode::Leaf(Leaf::V(x)) => *x == a && b == GROUND,
        ExprNode::Op(Op::Sub, args) => is_v(args[0], a) && is_v(args[1], b),
        _ => false,
    }
}

fn classify_inst(cx: &Cx, idx: usize, i: &Instance) -> InstClass {
    let c = cx.c;
    let mp = model_params(c, i);
    let mut stair = false;
    let mut tv = false;
    let (class, corners, reasons): (Class, u32, Vec<Reason>) = match i.kind {
        InstKind::Resistor
        | InstKind::Capacitor
        | InstKind::CapRser
        | InstKind::Inductor
        | InstKind::Mutual
        | InstKind::Vsource
        | InstKind::Vcvs
        | InstKind::Vccs
        | InstKind::Cccs
        | InstKind::Ccvs
        | InstKind::TLine => (Class::Exact, 0, vec![]),
        // explicit (evaluated at accepted points): not classified yet
        InstKind::Va => (Class::Nonlinear, 0, reason("dev:va", "Verilog-A module")),
        InstKind::LossyLine | InstKind::Ltra => (
            Class::Nonlinear,
            0,
            reason("dev:lossy-line", "frequency-dependent line"),
        ),
        InstKind::SParam => (
            Class::Nonlinear,
            0,
            reason("dev:sparam", "S-parameter file"),
        ),
        InstKind::Ibis => (Class::Nonlinear, 0, reason("dev:ibis", "IBIS buffer")),
        InstKind::SxDigital => (Class::Nonlinear, 0, reason("dev:digital", "digital part")),
        InstKind::LtMachine => (
            Class::Nonlinear,
            0,
            reason("dev:machine", ".machine state machine"),
        ),
        InstKind::SxLogic => (Class::Nonlinear, 0, reason("dev:sxlogic", "logic part")),
        InstKind::Isource => {
            if num(&i.params, "load").is_some() {
                (
                    Class::Fit1D,
                    FIT_CORNERS,
                    reason("isource:load", "I source with load"),
                )
            } else {
                (Class::Exact, 0, vec![])
            }
        }
        InstKind::BehavioralV
        | InstKind::BehavioralI
        | InstKind::ChargeCap
        | InstKind::FluxInductor
        | InstKind::Laplace => {
            let roots = expr_roots(i);
            let (mut cl, k, r, s, t) = cx.expr_class(&roots);
            if roots.is_empty() && i.kind == InstKind::FluxInductor {
                cl = Class::Nonlinear; // no expression: a law of its own
            }
            stair = s;
            tv = t;
            (cl, k, r)
        }
        InstKind::BehavioralR => {
            // I = V(a,b) / r(...): exact if r is constant/time-only/piecewise constant; a 1-D fit
            // if r depends only on the element's own voltage; else nonlinear.
            let roots = expr_roots(i);
            let mut cl = Class::Exact;
            let mut k = 0;
            let mut rs = Vec::new();
            for r in roots {
                let info = &cx.infos[r as usize];
                let (a, b) = (
                    i.terminals.first().copied().unwrap_or(0),
                    i.terminals.get(1).copied().unwrap_or(0),
                );
                match info.shape {
                    Shape::Const | Shape::Pwc => {
                        let rc = expr::classify_root(&c.exprs, &cx.infos, r);
                        k += rc.corners;
                    }
                    _ => {
                        let own = match info.input {
                            expr::Input::One(x) => is_own_voltage(c, x, a, b) && !info.time,
                            _ => false,
                        };
                        if own {
                            cl = cl.max(Class::Fit1D);
                            k += FIT_CORNERS;
                            rs.push(Reason {
                                idiom: format!("r=f(own v) [{}]", info.shape.name()),
                                example: cx.render(r),
                            });
                        } else {
                            cl = Class::Nonlinear;
                            rs.push(Reason {
                                idiom: format!("div(affine,{}) [R=expr]", info.shape.name()),
                                example: cx.render(r),
                            });
                        }
                    }
                }
            }
            (cl, k, rs)
        }
        InstKind::Diode => {
            let qv = ["cjo", "cj0", "cj"]
                .iter()
                .any(|k| num(mp, k).is_some_and(|v| v != 0.0));
            let k = DIODE_IV_CORNERS + if qv { DIODE_QV_CORNERS } else { 0 };
            (
                Class::Fit1D,
                k,
                reason(
                    "dev:diode",
                    if qv {
                        "junction I-V + Q-V"
                    } else {
                        "junction I-V"
                    },
                ),
            )
        }
        InstKind::IdealDiode => {
            let mut k = 1;
            for key in ["vrev", "ilimit", "revilimit"] {
                if num(mp, key).is_some() {
                    k += 1;
                }
            }
            (Class::Exact, k, vec![])
        }
        InstKind::LtSwitch | InstKind::LtCSwitch => {
            let key = if i.kind == InstKind::LtSwitch {
                "vh"
            } else {
                "ih"
            };
            let h = num(mp, key).unwrap_or(0.0);
            let lim = num(mp, "ilimit").is_some();
            if h < 0.0 {
                (
                    Class::Fit1D,
                    FIT_CORNERS,
                    reason(format!("dev:sw:{key}<0"), "smooth switch transition"),
                )
            } else {
                let k = if h > 0.0 { 2 } else { 1 } + u32::from(lim);
                (Class::Exact, k, vec![])
            }
        }
        InstKind::PSwitch | InstKind::PCSwitch => (
            Class::Fit1D,
            FIT_CORNERS,
            reason("dev:vswitch", "PSpice smooth switch"),
        ),
        InstKind::Vdmos
        | InstKind::Mos1
        | InstKind::Mos2
        | InstKind::Mos3
        | InstKind::Bsim3
        | InstKind::Bsim4 => (
            Class::FitDevice,
            MOS_CORNERS,
            reason(format!("dev:{:?}", i.kind).to_lowercase(), "MOSFET"),
        ),
        InstKind::Bjt => (Class::FitDevice, BJT_CORNERS, reason("dev:bjt", "BJT")),
        InstKind::Jfet => (Class::FitDevice, JFET_CORNERS, reason("dev:jfet", "JFET")),
        InstKind::Igbt => (Class::Nonlinear, 0, reason("dev:igbt", "IGBT")),
        InstKind::LtADevice => {
            // one input threshold per connected input (SCHMITT: two)
            let ins = i.terminals.iter().take(5).filter(|&&t| t != GROUND).count() as u32;
            let schmitt = matches!(param(&i.params, "type"), Some(Value::Str(s)) if s == "schmitt");
            (Class::Exact, ins + u32::from(schmitt), vec![])
        }
    };
    // Expressions on otherwise linear kinds (should not occur; be conservative).
    let (class, corners, reasons) = if class == Class::Exact
        && !matches!(
            i.kind,
            InstKind::BehavioralV
                | InstKind::BehavioralI
                | InstKind::BehavioralR
                | InstKind::ChargeCap
                | InstKind::FluxInductor
                | InstKind::Laplace
        )
        && !expr_roots(i).is_empty()
    {
        let (cl, k, r, s, t) = cx.expr_class(&expr_roots(i));
        stair |= s;
        tv |= t;
        (cl, corners + k, r)
    } else {
        (class, corners, reasons)
    };
    InstClass {
        inst: idx as InstId,
        class,
        intrinsic: class,
        corners,
        reasons,
        stair,
        time_varying: tv,
    }
}

/// Classify every instance of `c` (call with the first `.step` point).
pub fn classify(c: &Circuit) -> CircuitClass {
    let cx = Cx {
        c,
        infos: expr::analyze(&c.exprs),
    };
    let mut insts: Vec<InstClass> = c
        .instances
        .iter()
        .enumerate()
        .map(|(k, i)| classify_inst(&cx, k, i))
        .collect();
    let obs = observers(c);
    for (k, ic) in insts.iter_mut().enumerate() {
        if obs[k] {
            ic.class = Class::Observer;
        }
    }
    CircuitClass { insts }
}

/// Elements whose stamps reach only the terminals they write (no current through inputs).
fn one_way(k: InstKind) -> bool {
    matches!(
        k,
        InstKind::Vcvs
            | InstKind::Vccs
            | InstKind::Cccs
            | InstKind::Ccvs
            | InstKind::BehavioralV
            | InstKind::BehavioralI
            | InstKind::Laplace
            | InstKind::LtADevice
    )
}

/// Passive loads allowed inside an observer cluster.
fn passive_load(k: InstKind) -> bool {
    matches!(
        k,
        InstKind::Resistor | InstKind::Capacitor | InstKind::CapRser | InstKind::Inductor
    )
}

enum Read {
    Node(UnknownId),
    Inst(InstId),
}

/// Terminals an instance writes (bidirectionally coupled) and what it reads.
fn writes_reads(
    c: &Circuit,
    i: &Instance,
    branch_owner: &BTreeMap<UnknownId, InstId>,
) -> (Vec<UnknownId>, Vec<Read>) {
    let t = &i.terminals;
    let mut reads: Vec<Read> = Vec::new();
    for &ctl in &i.controls {
        reads.push(Read::Inst(ctl));
    }
    let mut stack: Vec<ExprId> = expr_roots(i);
    let mut seen = std::collections::HashSet::new();
    while let Some(e) = stack.pop() {
        if !seen.insert(e) {
            continue;
        }
        match c.exprs.get(e) {
            fs_ir::ExprNode::Leaf(Leaf::V(u)) => reads.push(Read::Node(*u)),
            fs_ir::ExprNode::Leaf(Leaf::Branch(u)) => {
                if let Some(&o) = branch_owner.get(u) {
                    reads.push(Read::Inst(o));
                }
            }
            fs_ir::ExprNode::Leaf(Leaf::DeviceCurrent(d)) => reads.push(Read::Inst(*d)),
            fs_ir::ExprNode::Op(_, args) => stack.extend(args.iter().copied()),
            _ => {}
        }
    }
    let writes: Vec<UnknownId> = match i.kind {
        InstKind::Vcvs | InstKind::Vccs | InstKind::LtSwitch | InstKind::PSwitch => {
            for &u in t.iter().skip(2).take(2) {
                reads.push(Read::Node(u));
            }
            // an SW with Lser and Ilimit/Vser: the series inductor's far end (fifth terminal)
            // is coupled both ways like the switched pair
            t.iter().take(2).chain(t.get(4)).copied().collect()
        }
        InstKind::Cccs
        | InstKind::Ccvs
        | InstKind::BehavioralV
        | InstKind::BehavioralI
        | InstKind::Laplace
        | InstKind::LtCSwitch
        | InstKind::PCSwitch => t.iter().take(2).copied().collect(),
        InstKind::LtADevice => {
            for &u in t.iter().take(5) {
                reads.push(Read::Node(u));
            }
            t.iter().skip(5).copied().collect()
        }
        InstKind::Mutual => i
            .controls
            .iter()
            .filter_map(|&l| c.instances.get(l as usize))
            .flat_map(|l| l.terminals.iter().copied())
            .collect(),
        _ => t.clone(),
    };
    (writes.into_iter().filter(|&u| u != GROUND).collect(), reads)
}

fn find(p: &mut [u32], mut x: u32) -> u32 {
    while p[x as usize] != x {
        p[x as usize] = p[p[x as usize] as usize];
        x = p[x as usize];
    }
    x
}

/// Observer flags per instance (R3b "observer"): clusters of nodes coupled by
/// bidirectional elements, written only by one-way elements and passive loads, whose nodes,
/// branch and device currents are read only by observer clusters (transitively).
pub fn observers(c: &Circuit) -> Vec<bool> {
    let n = c.unknowns.len();
    let mut branch_owner = BTreeMap::new();
    for (k, i) in c.instances.iter().enumerate() {
        if let Some(b) = i.branch {
            branch_owner.insert(b, k as InstId);
        }
    }
    let wr: Vec<(Vec<UnknownId>, Vec<Read>)> = c
        .instances
        .iter()
        .map(|i| writes_reads(c, i, &branch_owner))
        .collect();
    let mut p: Vec<u32> = (0..n as u32).collect();
    for (w, _) in &wr {
        for win in w.windows(2) {
            let (a, b) = (find(&mut p, win[0]), find(&mut p, win[1]));
            if a != b {
                p[a as usize] = b;
            }
        }
    }
    // cluster of each instance (None: writes only ground)
    let icl: Vec<Option<u32>> = wr
        .iter()
        .map(|(w, _)| w.first().map(|&u| find(&mut p, u)))
        .collect();
    // eligibility per cluster
    let mut has_oneway: BTreeMap<u32, bool> = BTreeMap::new();
    let mut bad: BTreeMap<u32, bool> = BTreeMap::new();
    for (k, i) in c.instances.iter().enumerate() {
        if let Some(cl) = icl[k] {
            if one_way(i.kind) {
                has_oneway.insert(cl, true);
            } else if !passive_load(i.kind) {
                bad.insert(cl, true);
            }
        }
    }
    let eligible = |cl: u32| {
        has_oneway.get(&cl).copied().unwrap_or(false) && !bad.get(&cl).copied().unwrap_or(false)
    };
    // readers per cluster: (reader instance)
    let mut readers: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
    for (k, (_, reads)) in wr.iter().enumerate() {
        for r in reads {
            let cl = match r {
                Read::Node(u) if *u != GROUND && (*u as usize) < n => Some(find(&mut p, *u)),
                Read::Inst(j) => icl.get(*j as usize).copied().flatten(),
                _ => None,
            };
            if let Some(cl) = cl {
                if icl[k] != Some(cl) {
                    readers.entry(cl).or_default().push(k);
                }
            }
        }
    }
    let clusters: Vec<u32> = has_oneway
        .keys()
        .copied()
        .filter(|&cl| eligible(cl))
        .collect();
    let mut obs: std::collections::BTreeSet<u32> = Default::default();
    loop {
        let mut changed = false;
        for &cl in &clusters {
            if obs.contains(&cl) {
                continue;
            }
            let ok = readers.get(&cl).is_none_or(|rs| {
                rs.iter()
                    .all(|&r| icl[r].is_some_and(|rc| obs.contains(&rc)))
            });
            if ok {
                obs.insert(cl);
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    icl.iter()
        .map(|cl| cl.is_some_and(|cl| obs.contains(&cl)))
        .collect()
}

#[cfg(test)]
mod tests;
