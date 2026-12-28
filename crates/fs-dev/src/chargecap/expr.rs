//! Expression evaluation shared by the charge-defined elements (ChargeCap `Q=f(x)`,
//! FluxInductor `Flux=f(x)`): one T1 [`Program`] per expression shape, T0 tree-walk per lane,
//! bitwise equal (fs-expr contract), exact skipping in T1.
//!
//! The canonical variable `x` ([`Leaf::X`]) is the element's own controlling quantity (the
//! branch voltage `V(a) - V(b)` of a capacitor, the branch current of an inductor); other
//! variables are node voltages / branch currents (`V(n)`, `I(Vx)`), parameters are `time`,
//! `temp` and `V(0)`.
//!
//! **Skip inputs** (complete): the variable values (`x` as computed by [`XSrc::value`], other
//! unknowns' values) and the parameter values. The expression output (value, flag, tangents,
//! decision bits and crossing values) is a pure function of these, so an unchanged input vector
//! reuses the previous output bitwise. Stamps are not cached: the integration (history,
//! coefficients) is recomputed on every evaluation.

use fs_expr::{Canon, Consts, EvalOut, Program, Singular, T0, Vm};
use fs_ir::{Circuit, ExprNode, ExprPool, InstId, Leaf, UnknownId, Value};

use crate::api::{DecisionId, Decisions, Decline, PlanCx, Tier};
use crate::params;

/// Where the element's own variable `x` comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XSrc {
    /// `x[a] - x[b]` (capacitor branch voltage).
    Diff(UnknownId, UnknownId),
    /// `x[u]` (inductor branch current).
    Unk(UnknownId),
}

impl XSrc {
    #[inline]
    pub fn value(self, x: &[f64]) -> f64 {
        match self {
            XSrc::Diff(a, b) => x[a as usize] - x[b as usize],
            XSrc::Unk(u) => x[u as usize],
        }
    }
}

/// Source of one canonical variable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Var {
    X,
    U(UnknownId),
}

#[derive(Clone, Copy, Debug)]
enum Par {
    Time,
    Temp,
    Zero,
}

/// One instance's expression plus the device payload `D`.
pub struct Lane<D> {
    pub inst: InstId,
    pub canon: Canon,
    t0: T0,
    pub xsrc: XSrc,
    pub vars: Vec<Var>,
    pars: Vec<Par>,
    pub dec: Vec<DecisionId>,
    /// Outputs of the last evaluation.
    pub f: f64,
    pub flag: bool,
    /// Tangent per canonical variable.
    pub tans: Vec<f64>,
    bits: Vec<bool>,
    cross: Vec<f64>,
    /// Inputs of the last evaluation: variable values, then parameter values.
    pub last_in: Vec<f64>,
    /// function test: what the linearization before the last [`Exprs::eval`] gives at
    /// that evaluation's inputs (`f` itself when they did not change), and the test's outcome
    /// (kept by the owning group).
    pub lin: f64,
    pub cf: bool,
    have_last: bool,
    pub dev: D,
}

impl<D> Lane<D> {
    /// The present linearization at the inputs `new` (before they replace `last_in`).
    fn predict(&mut self, new: &[f64]) {
        self.lin = self.f;
        if self.have_last {
            for ((t, a), b) in self.tans.iter().zip(new).zip(&self.last_in) {
                self.lin += t * (a - b);
            }
        }
    }

    /// function test of a charge or flux: `k` = `d(output)/d(f)`, `i` the output, `atol`
    /// its absolute tolerance. A difference of a few roundings of `f` is none (at a small step
    /// `k` is large).
    pub fn fn_check(&mut self, on: bool, k: f64, i: f64, reltol: f64, atol: f64) -> bool {
        let d = (self.f - self.lin).abs();
        let round = 8.0 * f64::EPSILON * fs_spec::fmax(self.f.abs(), self.lin.abs());
        self.cf = on && !(d <= round || k.abs() * d <= reltol * i.abs() + atol);
        self.cf
    }

    fn inputs(&self, x: &[f64], t: f64, temp: f64, buf: &mut Vec<f64>) {
        buf.clear();
        for v in &self.vars {
            buf.push(match v {
                Var::X => self.xsrc.value(x),
                Var::U(u) => x[*u as usize],
            });
        }
        for p in &self.pars {
            buf.push(match p {
                Par::Time => t,
                Par::Temp => temp,
                Par::Zero => 0.0,
            });
        }
    }

    fn take(&mut self, eo: &EvalOut) {
        self.f = eo.values[0];
        self.flag = eo.flags[0];
        self.tans.clear();
        self.tans.extend_from_slice(&eo.tans[..self.canon.n_vars()]);
        self.bits.clone_from(&eo.bits);
        self.cross.clone_from(&eo.cross);
    }

    /// Write this lane's decision bits and crossing values.
    pub fn write_dec(&self, dec: &mut Decisions) {
        for (k, &id) in self.dec.iter().enumerate() {
            dec.bits[id as usize] = self.bits[k];
            dec.cross[id as usize] = self.cross[k];
        }
    }

    /// True if the last evaluation is an evaluation error (G1): flag, NaN value or tangent.
    pub fn bad(&self) -> bool {
        self.flag || self.f.is_nan() || self.tans.iter().any(|d| d.is_nan())
    }
}

pub struct Shape<D> {
    prog: Program,
    /// The lanes' constant slots (uniform ones set and lane-invariant instructions hoisted
    /// once in `vm`; constant-point tables prepared once), as the behavioural groups.
    consts: Consts,
    vm: Vm,
    /// `active` as the VM's lane list.
    act: Vec<u32>,
    pub lanes: Vec<Lane<D>>,
    active: Vec<usize>,
    eo: EvalOut,
    inbuf: Vec<f64>,
}

/// All expressions of a group, by shape.
pub struct Exprs<D> {
    pub shapes: Vec<Shape<D>>,
}

/// The instance's expression parameter `key` as (own pool, root).
fn expr_of(
    ir: &Circuit,
    i: InstId,
    key: &str,
    prefix: &str,
) -> Result<(Option<ExprPool>, u32), Decline> {
    let inst = &ir.instances[i as usize];
    match params::get(&inst.params, key) {
        Some(Value::Expr(e)) => Ok((None, *e)),
        Some(Value::Num(v)) => {
            let mut p = ExprPool::default();
            let id = p.push(ExprNode::Const(*v));
            Ok((Some(p), id))
        }
        _ => Err(Decline::new(
            format!("{prefix}:novalue"),
            Some(i),
            format!("{}: no {key}= expression", inst.name),
        )),
    }
}

pub fn canon_of(ir: &Circuit, i: InstId, key: &str, prefix: &str) -> Result<Canon, Decline> {
    let (own, root) = expr_of(ir, i, key, prefix)?;
    let pool = own.as_ref().unwrap_or(&ir.exprs);
    Canon::new(pool, &[root]).map_err(|u| Decline::new(u.key, Some(i), u.message))
}

/// `table()` in a Q=/Flux= expression must have constant, non-decreasing x points. LTspice
/// does not sort them there (probe cq_table: `Q=table(x, 3,5n, -2,-3n, 1,1n, 0,0)` gave zero
/// current for x in [-1, 2], i.e. the first point's value; fs-expr sorts like B-source tables),
/// and one probe does not establish its lookup rule, so other tables are declined.
fn check_tables(canon: &Canon, i: InstId, prefix: &str) -> Result<(), Decline> {
    for n in &canon.nodes {
        let fs_expr::canon::CNode::Op(fs_ir::Op::Table, args) = n else {
            continue;
        };
        let mut prev = f64::NEG_INFINITY;
        for &a in args.iter().skip(1).step_by(2) {
            let fs_expr::canon::CNode::Const(s) = canon.nodes[a as usize] else {
                return Err(Decline::new(
                    format!("{prefix}:table-nonconst"),
                    Some(i),
                    "table() x points must be constants in a charge/flux expression",
                ));
            };
            let v = canon.consts[s as usize];
            if !(v >= prev) {
                return Err(Decline::new(
                    format!("{prefix}:table-unsorted"),
                    Some(i),
                    "table() x points not ascending in a charge/flux expression \
                     (LTspice does not sort them there)",
                ));
            }
            prev = v;
        }
    }
    Ok(())
}

/// Build a lane for instance `i` (declares its decisions).
pub fn lane<D>(
    cx: &mut dyn PlanCx,
    i: InstId,
    key: &str,
    prefix: &str,
    xsrc: XSrc,
    dev: D,
) -> Result<Lane<D>, Decline> {
    let canon = canon_of(cx.circuit(), i, key, prefix)?;
    check_tables(&canon, i, prefix)?;
    let mut vars = Vec::new();
    for v in &canon.vars {
        vars.push(match v {
            Leaf::X => Var::X,
            Leaf::V(u) | Leaf::Branch(u) => Var::U(*u),
            _ => {
                return Err(Decline::new(
                    format!("{prefix}:leaf"),
                    Some(i),
                    "unsupported variable in a charge/flux expression",
                ));
            }
        });
    }
    let pars = canon
        .pars
        .iter()
        .map(|l| match l {
            Leaf::Time => Par::Time,
            Leaf::Temp => Par::Temp,
            _ => Par::Zero,
        })
        .collect();
    let nd = canon.decisions.len();
    let dec = (0..nd).map(|_| cx.decision(i)).collect();
    let t0 = T0::new(&canon);
    Ok(Lane {
        inst: i,
        canon,
        t0,
        xsrc,
        vars,
        pars,
        dec,
        f: 0.0,
        flag: false,
        tans: Vec::new(),
        bits: vec![false; nd],
        cross: vec![0.0; nd],
        last_in: Vec::new(),
        lin: 0.0,
        cf: false,
        have_last: false,
        dev,
    })
}

impl<D> Exprs<D> {
    /// Group lanes by shape key (one T1 program per shape).
    pub fn new(lanes: Vec<Lane<D>>) -> Exprs<D> {
        let mut by: Vec<(Vec<u64>, Vec<Lane<D>>)> = Vec::new();
        for l in lanes {
            let key = l.canon.shape_key();
            match by.iter_mut().find(|(k, _)| *k == key) {
                Some((_, v)) => v.push(l),
                None => by.push((key, vec![l])),
            }
        }
        let shapes = by
            .into_iter()
            .map(|(_, lanes)| {
                let prog = Program::compile(&lanes[0].canon);
                let refs: Vec<&[f64]> = lanes.iter().map(|l| l.canon.consts.as_slice()).collect();
                let consts = Consts::new(&prog, &refs);
                let vm = Vm::with_consts(&prog, lanes.len(), &consts);
                let n = lanes.len();
                Shape {
                    prog,
                    consts,
                    vm,
                    act: Vec::with_capacity(n),
                    lanes,
                    active: Vec::with_capacity(n),
                    eo: EvalOut::default(),
                    inbuf: Vec::new(),
                }
            })
            .collect();
        Exprs { shapes }
    }

    pub fn lanes(&self) -> impl Iterator<Item = &Lane<D>> {
        self.shapes.iter().flat_map(|s| s.lanes.iter())
    }

    pub fn lanes_mut(&mut self) -> impl Iterator<Item = &mut Lane<D>> {
        self.shapes.iter_mut().flat_map(|s| s.lanes.iter_mut())
    }

    /// Evaluate every lane at `x`, time `t`: T0 tree-walk (`Tier::Ref`) or the shape's VM over
    /// the lanes whose inputs changed (`Tier::Fast`; with `skip = false` every lane).
    pub fn eval(&mut self, tier: Tier, x: &[f64], t: f64, temp: f64, skip: bool) {
        for sh in &mut self.shapes {
            match tier {
                Tier::Ref => {
                    for lane in &mut sh.lanes {
                        lane.inputs(x, t, temp, &mut sh.inbuf);
                        // before `take` replaces the linearization
                        lane.predict(&sh.inbuf);
                        let nv = lane.canon.n_vars();
                        let (vars, pars) = sh.inbuf.split_at(nv);
                        lane.t0.eval(&lane.canon, vars, pars, &mut sh.eo);
                        lane.take(&sh.eo);
                        lane.last_in.clone_from(&sh.inbuf);
                        lane.have_last = true;
                    }
                }
                Tier::Fast => {
                    sh.active.clear();
                    for (k, lane) in sh.lanes.iter_mut().enumerate() {
                        lane.inputs(x, t, temp, &mut sh.inbuf);
                        let same = skip
                            && lane.have_last
                            && lane
                                .last_in
                                .iter()
                                .zip(&sh.inbuf)
                                .all(|(a, b)| a.to_bits() == b.to_bits());
                        lane.predict(&sh.inbuf);
                        if !same {
                            lane.last_in.clone_from(&sh.inbuf);
                            lane.have_last = true;
                            sh.active.push(k);
                        }
                    }
                    let p = &sh.prog;
                    sh.act.clear();
                    for (slot, &k) in sh.active.iter().enumerate() {
                        let lane = &sh.lanes[k];
                        let nv = p.n_vars;
                        for (j, &v) in lane.last_in.iter().enumerate() {
                            if j < nv {
                                sh.vm.set_var(j, slot, v);
                            } else {
                                sh.vm.set_par(p, j - nv, slot, v);
                            }
                        }
                        sh.act.push(k as u32);
                    }
                    // the lanes' constants: varying slots gathered, prepared tables
                    sh.vm.run_lanes(p, &sh.consts, &sh.act);
                    for (slot, &k) in sh.active.iter().enumerate() {
                        sh.vm.read(p, slot, &mut sh.eo);
                        sh.lanes[k].take(&sh.eo);
                    }
                }
            }
        }
    }

    /// (small signal): per lane in [`Exprs::lanes`] order, its tangents at `x` by
    /// T0 with the slopes through a singular power root (`pwr`/`pwrs`/`**`/`sqrt` at a base of
    /// exactly 0, exponent in (0, 1)) resolved as a limit (`T0::singular_slopes`; the same
    /// bits on every tier): `fix[i]` = Some(tangents) for a resolved lane (its instance
    /// pushed to `lim`), None otherwise (an unresolved one's instance pushed to `zero`: the
    /// rule slope 0 stays). Touches no lane output.
    pub fn singular_slopes(
        &mut self,
        x: &[f64],
        t: f64,
        temp: f64,
        fix: &mut Vec<Option<Vec<f64>>>,
        zero: &mut Vec<InstId>,
        lim: &mut Vec<InstId>,
    ) {
        fix.clear();
        for sh in &mut self.shapes {
            for lane in &mut sh.lanes {
                lane.inputs(x, t, temp, &mut sh.inbuf);
                let nv = lane.canon.n_vars();
                let (vars, pars) = sh.inbuf.split_at(nv);
                let mut tans = vec![0.0; nv];
                let r = lane
                    .t0
                    .singular_slopes(&lane.canon, vars, pars, &mut sh.eo, &mut tans);
                fix.push(match r {
                    Singular::None => None,
                    Singular::Unresolved => {
                        zero.push(lane.inst);
                        None
                    }
                    Singular::Resolved => {
                        lim.push(lane.inst);
                        Some(tans)
                    }
                });
            }
        }
    }

    /// T0 evaluation of one lane at `x` into `eo` without touching the lane's outputs (for the
    /// FSSPEC-2 consistency hook). Returns (value, flag); tangents stay in `eo`.
    pub fn probe(
        lane: &mut Lane<D>,
        x: &[f64],
        t: f64,
        temp: f64,
        buf: &mut Vec<f64>,
        eo: &mut EvalOut,
    ) -> (f64, bool) {
        lane.inputs(x, t, temp, buf);
        let nv = lane.canon.n_vars();
        let (vars, pars) = buf.split_at(nv);
        lane.t0.eval(&lane.canon, vars, pars, eo);
        (eo.values[0], eo.flags[0])
    }
}

/// Distinct non-ground controlling columns of a lane and the (variable, column, negate)
/// contributions in variable order. `x` maps to `first` (+) and `second` (-, capacitors only).
pub fn columns(
    vars: &[Var],
    xcols: &[(UnknownId, bool)],
) -> (Vec<UnknownId>, Vec<(usize, usize, bool)>) {
    let mut cols: Vec<UnknownId> = Vec::new();
    let mut contrib = Vec::new();
    let col = |u: UnknownId, cols: &mut Vec<UnknownId>| -> usize {
        match cols.iter().position(|&c| c == u) {
            Some(k) => k,
            None => {
                cols.push(u);
                cols.len() - 1
            }
        }
    };
    for (j, v) in vars.iter().enumerate() {
        match v {
            Var::X => {
                for &(u, neg) in xcols {
                    if u != fs_ir::GROUND {
                        let c = col(u, &mut cols);
                        contrib.push((j, c, neg));
                    }
                }
            }
            Var::U(u) => {
                if *u != fs_ir::GROUND {
                    let c = col(*u, &mut cols);
                    contrib.push((j, c, false));
                }
            }
        }
    }
    (cols, contrib)
}

/// Column derivatives from per-variable tangents: per column a left fold of the present
/// contributions in variable order (`-d` for negated ones); absent columns are `+0.0`.
pub fn fold_columns(
    tans: &[f64],
    contrib: &[(usize, usize, bool)],
    have: &mut [bool],
    out: &mut [f64],
) {
    for (h, o) in have.iter_mut().zip(out.iter_mut()) {
        *h = false;
        *o = 0.0;
    }
    for &(j, c, neg) in contrib {
        let t = if neg { -tans[j] } else { tans[j] };
        out[c] = if have[c] { out[c] + t } else { t };
        have[c] = true;
    }
}
