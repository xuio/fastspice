//! Semantic analysis and lowering of one Verilog-A module to [`ir::Module`].
//!
//! - Names: ports and nets -> model nodes (ports first, header order; ground -> folded 0),
//!   named branches, parameters, variables (one flat namespace per module: module-level and
//!   named-block variables; one per analog function: arguments, locals, return value).
//! - Forward-mode AD by source transformation: every real value carries its partial
//!   derivatives w.r.t. the columns it depends on as ordinary IR values. Columns are the model
//!   nodes (`0..n_nodes`) and the `$limit` sites (`n_nodes + s`). Variables get one derivative
//!   shadow slot per column of their flow-insensitive dependency set (prepass fixpoint).
//! - F/Q split: an expression value is a resistive part plus an optional reactive part (the
//!   argument of `ddt`). `ddt` is accepted only where the result stays linear in the charge
//!   (sums, and products/quotients with unknown- and time-independent factors), else
//!   `va:ddt_nonlinear`.
//! - `$limit(access, "pnjlim"|"fetlim", ...)`: the limited value `L_s` is a pseudo-unknown with
//!   `dL_s/dx = d(input)/dx` plus its own column; at the end of the evaluation the residual is
//!   corrected Newton-consistently: `F(r) += dF(r)/dL_s * (input_s - L_s)` (same for Q), so the
//!   linearization at the limited point is evaluated at the true unknowns.
//! - `V(a,b) <+ 0` collapses node `a` into `b`. The decision runs once per instance in
//!   [`ir::Module::collapse`] (the analog block without contributions and without derivatives);
//!   a `V(a,b) <+ 0` under control flow that depends on unknowns, time or the analysis phase
//!   makes the branch a switch branch instead (next item).
//! - Branch flow unknowns (LRM 5.4.2, 5.6.1.3): a branch with a potential contribution other
//!   than `<+ 0` (potential source), a dynamic `V(a,b) <+ 0`, or a probed flow `I(a,b)` gets
//!   one extra unknown `i` after the nets (`NodeInfo::flow_of`). KCL: `F(a) += i`,
//!   `F(b) -= i`. Its row: `V(a,b) - sum(potential contributions)` while the branch is a
//!   potential source in this evaluation, else `i - sum(flow contributions)` (a flow source;
//!   0 contributed = `i = 0`); a pure probe branch has the row `V(a,b)` (zero potential). A
//!   contribution of the other kind discards the retained value (`ClearRow`).
//! - `ddx(expr, V(n) | I(br))` (LRM 4.5.6) is the AD partial of `expr` for that column; the
//!   result carries no derivatives, so a result that depends on unknowns may not reach a
//!   contribution (`va:ddx_jacobian`).
//! - Noise sources (`white_noise`, `flicker_noise`, `noise_table`) evaluate to 0 (LRM: outside
//!   a noise analysis); noise analysis itself is not supported yet.
//!
//! Contribution sign: `I(a,b) <+ x` is the current `x` flowing from `a` through the device to
//! `b`: `F(a) += x`, `F(b) -= x` (F = current leaving the node into the device).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::ast::{self, BinOp, Dir, Expr, ExprKind, Stmt, StmtKind, UnOp};
use crate::ir::{
    self, BinF, CollapseSite, Env, Func, Inst, LimitFn, LimitSite, Node, NodeInfo, Op, Out,
    ParamInfo, Ty, UnF, Val, VarId, VarInfo,
};
use crate::{Decline, Loc, VaResult};

mod ddx2;
mod webs;

/// Internal value barrier (webs: a variable's value from the previous evaluation, without
/// derivatives); not a Verilog-A identifier.
const STALE: &str = "'stale";

/// Column bit set (nets, flow unknowns, then limit sites).
type Cols = u128;
const MAX_COLS: u32 = 127;

/// LRM 2.4 physical constants (same values as our `constants.vams`).
pub const P_Q: f64 = 1.602176462e-19;
pub const P_K: f64 = 1.3806503e-23;
/// Boltzmann constant and elementary charge of `$vt` (LRM 9.18 leaves the values open):
/// CODATA 2010, the values OpenVAF (and so ngspice + OSDI) hard-codes for `$vt`, so a model
/// that uses `$vt` matches the ngspice + OSDI flow it was calibrated in (oracle: with
/// the 1998 values of `P_K`/`P_Q`, diode currents differed by (V/vt) * 1.15e-6, 1.5e-5 rel).
pub const VT_K: f64 = 1.3806488e-23;
pub const VT_Q: f64 = 1.602176565e-19;

fn dec(key: impl Into<String>, loc: Loc, msg: impl Into<String>) -> Decline {
    Decline::new(key, loc, msg)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Access {
    Pot,
    Flow,
}

/// Prepass facts about an expression.
#[derive(Clone, Copy, Default, Debug)]
struct Info {
    /// derivative columns
    cols: Cols,
    /// depends on unknowns, time, analysis phase or limit state (not param-only)
    dynm: bool,
    /// carries a `ddt` part
    react: bool,
    /// derived from a `ddx()` of an unknown-dependent expression: its own derivatives would
    /// be second derivatives, which fs-va does not compute
    ddx: bool,
}

impl Info {
    fn or(self, o: Info) -> Info {
        Info {
            cols: self.cols | o.cols,
            dynm: self.dynm || o.dynm,
            react: self.react || o.react,
            ddx: self.ddx || o.ddx,
        }
    }
}

struct VarEnt<'a> {
    name: String,
    ty: Ty,
    module_level: bool,
    desc: Option<String>,
    units: Option<String>,
    init: Option<&'a Expr>,
    info: Info,
    slot: VarId,
    d: BTreeMap<u32, VarId>,
    q: Option<VarId>,
    dq: BTreeMap<u32, VarId>,
}

#[derive(Clone)]
struct FuncSym<'a> {
    body: &'a Stmt,
    locals: HashMap<String, usize>,
    ret: usize,
    args: Vec<(Dir, usize)>,
}

#[derive(Clone, Copy)]
enum Sym {
    Var(usize),
    Param(u32),
    Missing,
}

/// Branch identity (LRM 3.12): named branches are distinct even between the same nets;
/// unnamed branches are identified by their ordered net pair.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
enum BrKey {
    Named(u32),
    Pair(Option<u32>, Option<u32>),
}

/// Pre-scan facts of one branch (contributions and flow probes anywhere in the analog block).
#[derive(Clone, Copy, Default, Debug)]
struct BrEnt {
    a: Option<u32>,
    b: Option<u32>,
    /// some potential contribution
    pot_any: bool,
    /// a potential contribution other than the literal `0`
    pot_nz: bool,
    /// a potential contribution under control flow that depends on unknowns, time or the
    /// analysis phase (prepass): a switch branch, not a collapse
    pot_dyn: bool,
    /// some flow contribution
    flow: bool,
    /// its flow appears in an expression
    probed: bool,
    /// flow unknown (model node index) when the branch needs one: a potential source
    /// (`pot_nz`) or a probed flow
    col: Option<u32>,
    /// branch kind of the current evaluation (Int: 0 none, 1 flow, 2 potential), only for
    /// branches with a flow unknown and potential contributions
    kind: Option<VarId>,
    loc: Loc,
}

const KIND_FLOW: i32 = 1;
const KIND_POT: i32 = 2;

struct Sema<'a> {
    m: &'a ast::Module,
    access: HashMap<String, Access>,
    nodes: HashMap<String, Option<u32>>,
    node_info: Vec<NodeInfo>,
    branches: HashMap<String, (Option<u32>, Option<u32>)>,
    /// named branch -> index (declaration order)
    br_index: HashMap<String, u32>,
    brs: BTreeMap<BrKey, BrEnt>,
    params: HashMap<String, u32>,
    param_ty: Vec<Ty>,
    vars: Vec<VarEnt<'a>>,
    mvars: HashMap<String, usize>,
    funcs: HashMap<String, FuncSym<'a>>,
    /// `$limit` call (expression address) -> site
    limit_sites: HashMap<usize, u32>,
    limits: Vec<LimitSite>,
    n_nodes: u32,
    changed: bool,
    /// `ddx` results may reach contributions: the prepass of the [`ddx2`] transform
    allow_ddx: bool,
    // output tables
    var_info: Vec<VarInfo>,
    strings: Vec<String>,
    outs: BTreeSet<Out>,
    collapses: Vec<CollapseSite>,
    /// per limit site: (input slot, limited slot)
    lim_slots: Vec<(VarId, VarId)>,
}

fn attr_str(attrs: &ast::Attrs, key: &str) -> Option<String> {
    attrs.iter().find_map(|(k, v)| match v {
        Some(Expr {
            kind: ExprKind::Str(s),
            ..
        }) if k == key => Some(s.clone()),
        _ => None,
    })
}

fn ir_ty(t: ast::Ty) -> Ty {
    match t {
        ast::Ty::Real => Ty::Real,
        ast::Ty::Integer => Ty::Int,
        ast::Ty::Str => Ty::Str,
    }
}

fn lit_zero(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Int(0) => true,
        ExprKind::Real(x) => *x == 0.0,
        _ => false,
    }
}

fn bit(c: u32) -> Cols {
    1u128 << c
}

fn cols_iter(c: Cols) -> impl Iterator<Item = u32> {
    (0..128u32).filter(move |i| c & (1u128 << i) != 0)
}

const NOISE_FNS: &[&str] = &[
    "white_noise",
    "flicker_noise",
    "noise_table",
    "noise_table_log",
];
const UNSUPPORTED_OPS: &[&str] = &[
    "idt",
    "idtmod",
    "laplace_nd",
    "laplace_np",
    "laplace_zd",
    "laplace_zp",
    "zi_nd",
    "zi_np",
    "zi_zd",
    "zi_zp",
    "transition",
    "slew",
    "absdelay",
    "last_crossing",
    "cross",
    "above",
    "timer",
];

fn math_name(name: &str) -> &str {
    name.strip_prefix('$').unwrap_or(name)
}

fn is_math(name: &str) -> bool {
    matches!(
        math_name(name),
        "exp"
            | "ln"
            | "log"
            | "log10"
            | "sqrt"
            | "pow"
            | "abs"
            | "min"
            | "max"
            | "sin"
            | "cos"
            | "tan"
            | "asin"
            | "acos"
            | "atan"
            | "atan2"
            | "sinh"
            | "cosh"
            | "tanh"
            | "asinh"
            | "acosh"
            | "atanh"
            | "hypot"
            | "floor"
            | "ceil"
            | "limexp"
    )
}

impl<'a> Sema<'a> {
    fn new(file: &'a ast::SourceFile, m: &'a ast::Module) -> VaResult<Self> {
        // access functions from disciplines -> natures
        let mut access = HashMap::new();
        let nat_access = |n: &str| -> Option<String> {
            file.natures.iter().find(|x| x.name == n).and_then(|x| {
                x.attrs.iter().find_map(|(k, e)| match &e.kind {
                    ExprKind::Ident(s) | ExprKind::Str(s) if k == "access" => Some(s.clone()),
                    _ => None,
                })
            })
        };
        for d in &file.disciplines {
            if let Some(p) = d.potential.as_deref().and_then(nat_access) {
                access.insert(p, Access::Pot);
            }
            if let Some(f) = d.flow.as_deref().and_then(nat_access) {
                access.insert(f, Access::Flow);
            }
        }
        // nodes: ports first, then nets in declaration order
        let mut nodes: HashMap<String, Option<u32>> = HashMap::new();
        let mut node_info = Vec::new();
        for (i, p) in m.ports.iter().enumerate() {
            if nodes.contains_key(p) {
                return Err(dec(
                    "va:port_twice",
                    m.loc,
                    format!("port {p} listed twice"),
                ));
            }
            nodes.insert(p.clone(), Some(node_info.len() as u32));
            node_info.push(NodeInfo {
                name: p.clone(),
                port: Some(i as u32),
                flow_of: None,
            });
        }
        for n in &m.nets {
            for name in &n.names {
                if n.ground {
                    if m.ports.contains(name) {
                        return Err(dec("va:ground_port", n.loc, "a port declared ground"));
                    }
                    nodes.insert(name.clone(), None);
                } else if !nodes.contains_key(name) {
                    nodes.insert(name.clone(), Some(node_info.len() as u32));
                    node_info.push(NodeInfo {
                        name: name.clone(),
                        port: None,
                        flow_of: None,
                    });
                }
            }
        }
        let n_nodes = node_info.len() as u32;
        let mut s = Sema {
            m,
            access,
            nodes,
            node_info,
            branches: HashMap::new(),
            br_index: HashMap::new(),
            brs: BTreeMap::new(),
            params: HashMap::new(),
            param_ty: Vec::new(),
            vars: Vec::new(),
            mvars: HashMap::new(),
            funcs: HashMap::new(),
            limit_sites: HashMap::new(),
            limits: Vec::new(),
            n_nodes,
            changed: false,
            allow_ddx: false,
            var_info: Vec::new(),
            strings: Vec::new(),
            outs: BTreeSet::new(),
            collapses: Vec::new(),
            lim_slots: Vec::new(),
        };
        for b in &m.branches {
            let a = s.node(&b.a, b.loc)?;
            let bb = match &b.b {
                Some(x) => s.node(x, b.loc)?,
                None => None,
            };
            for name in &b.names {
                s.branches.insert(name.clone(), (a, bb));
                let k = s.br_index.len() as u32;
                s.br_index.entry(name.clone()).or_insert(k);
            }
        }
        // parameters (types: declared, else the default's type)
        for (i, p) in m.params.iter().enumerate() {
            if s.params.contains_key(&p.name) {
                return Err(dec(
                    "va:param_twice",
                    p.loc,
                    format!("parameter {} declared twice", p.name),
                ));
            }
            let ty = match p.ty {
                Some(t) => ir_ty(t),
                None => s.ty_of(None, &p.default),
            };
            s.params.insert(p.name.clone(), i as u32);
            s.param_ty.push(ty);
        }
        // module variables + named-block variables (flat)
        for v in &m.vars {
            s.add_mvar(v, true)?;
        }
        fn block_vars<'b>(st: &'b Stmt, out: &mut Vec<&'b ast::VarDecl>) {
            match &st.kind {
                StmtKind::Block { vars, stmts, .. } => {
                    out.extend(vars.iter());
                    for x in stmts {
                        block_vars(x, out);
                    }
                }
                StmtKind::If { then, els, .. } => {
                    block_vars(then, out);
                    if let Some(e) = els {
                        block_vars(e, out);
                    }
                }
                StmtKind::Case { items, .. } => {
                    for (_, x) in items {
                        block_vars(x, out);
                    }
                }
                StmtKind::For { body, .. }
                | StmtKind::While { body, .. }
                | StmtKind::Repeat { body, .. }
                | StmtKind::Event { body, .. } => block_vars(body, out),
                _ => {}
            }
        }
        let mut bv = Vec::new();
        for st in &m.analog {
            block_vars(st, &mut bv);
        }
        for v in bv {
            s.add_mvar(v, false)?;
        }
        // analog functions
        for f in &m.functions {
            let mut locals = HashMap::new();
            let ret = s.new_var(&f.name, ir_ty(f.ret), false, None, None, None);
            locals.insert(f.name.clone(), ret);
            for v in &f.vars {
                if locals.contains_key(&v.name) {
                    continue;
                }
                let i = s.new_var(
                    &format!("{}.{}", f.name, v.name),
                    ir_ty(v.ty),
                    false,
                    None,
                    None,
                    None,
                );
                locals.insert(v.name.clone(), i);
            }
            let mut args = Vec::new();
            for (d, a) in &f.args {
                let i = match locals.get(a) {
                    Some(&i) => i,
                    None => {
                        let i = s.new_var(
                            &format!("{}.{}", f.name, a),
                            Ty::Real,
                            false,
                            None,
                            None,
                            None,
                        );
                        locals.insert(a.clone(), i);
                        i
                    }
                };
                args.push((*d, i));
            }
            s.funcs.insert(
                f.name.clone(),
                FuncSym {
                    body: &f.body,
                    locals,
                    ret,
                    args,
                },
            );
        }
        Ok(s)
    }

    fn new_var(
        &mut self,
        name: &str,
        ty: Ty,
        module_level: bool,
        desc: Option<String>,
        units: Option<String>,
        init: Option<&'a Expr>,
    ) -> usize {
        self.vars.push(VarEnt {
            name: name.to_string(),
            ty,
            module_level,
            desc,
            units,
            init,
            info: Info::default(),
            slot: VarId(u32::MAX),
            d: BTreeMap::new(),
            q: None,
            dq: BTreeMap::new(),
        });
        self.vars.len() - 1
    }

    fn add_mvar(&mut self, v: &'a ast::VarDecl, module_level: bool) -> VaResult<()> {
        let ty = ir_ty(v.ty);
        if let Some(&i) = self.mvars.get(&v.name) {
            if self.vars[i].ty != ty {
                return Err(dec(
                    "va:shadowing",
                    v.loc,
                    format!("variable {} redeclared with another type", v.name),
                ));
            }
            return Ok(());
        }
        if self.params.contains_key(&v.name) || self.nodes.contains_key(&v.name) {
            return Err(dec(
                "va:shadowing",
                v.loc,
                format!("variable {} shadows a parameter or net", v.name),
            ));
        }
        let i = self.new_var(
            &v.name,
            ty,
            module_level,
            attr_str(&v.attrs, "desc"),
            attr_str(&v.attrs, "units"),
            if module_level { v.init.as_ref() } else { None },
        );
        self.mvars.insert(v.name.clone(), i);
        Ok(())
    }

    fn node(&self, name: &str, loc: Loc) -> VaResult<Option<u32>> {
        self.nodes
            .get(name)
            .copied()
            .ok_or_else(|| dec("va:unknown_net", loc, format!("unknown net {name}")))
    }

    fn lookup(&self, f: Option<&str>, name: &str) -> Sym {
        if let Some(fname) = f {
            if let Some(&i) = self.funcs.get(fname).and_then(|fs| fs.locals.get(name)) {
                return Sym::Var(i);
            }
        }
        if let Some(&p) = self.params.get(name) {
            return Sym::Param(p);
        }
        if f.is_none() {
            if let Some(&i) = self.mvars.get(name) {
                return Sym::Var(i);
            }
        }
        Sym::Missing
    }

    /// Branch of an access call: `(a)`, `(a, b)` or `(branch)`.
    /// Branch of an access-function argument list: identity and its (a, b) model nodes.
    fn br_of(&self, args: &[Expr], loc: Loc) -> VaResult<(BrKey, Option<u32>, Option<u32>)> {
        let name = |e: &Expr| -> VaResult<String> {
            match &e.kind {
                ExprKind::Ident(s) => Ok(s.clone()),
                ExprKind::PortRef(_) => Err(dec(
                    "va:port_flow",
                    e.loc,
                    "port flow probes I(<p>) are not supported",
                )),
                _ => Err(dec(
                    "va:access_arg",
                    e.loc,
                    "access function argument must be a net or branch",
                )),
            }
        };
        match args {
            [a] => {
                let n = name(a)?;
                if let Some(&(x, y)) = self.branches.get(&n) {
                    return Ok((BrKey::Named(self.br_index[&n]), x, y));
                }
                let x = self.node(&n, a.loc)?;
                Ok((BrKey::Pair(x, None), x, None))
            }
            [a, b] => {
                let x = self.node(&name(a)?, a.loc)?;
                let y = self.node(&name(b)?, b.loc)?;
                Ok((BrKey::Pair(x, y), x, y))
            }
            _ => Err(dec(
                "va:access_arg",
                loc,
                "access function takes one or two arguments",
            )),
        }
    }

    fn branch_of(&self, args: &[Expr], loc: Loc) -> VaResult<(Option<u32>, Option<u32>)> {
        let (_, a, b) = self.br_of(args, loc)?;
        Ok((a, b))
    }

    fn br_ent(&mut self, args: &[Expr], loc: Loc) -> VaResult<&mut BrEnt> {
        let (k, a, b) = self.br_of(args, loc)?;
        Ok(self.brs.entry(k).or_insert(BrEnt {
            a,
            b,
            loc,
            ..Default::default()
        }))
    }

    /// Pre-scan: flow probes in an expression (the probe argument of `ddx` is not a probe).
    fn scan_expr(&mut self, e: &Expr) -> VaResult<()> {
        match &e.kind {
            ExprKind::Call { name, args } => match self.access.get(name) {
                Some(Access::Flow) => self.br_ent(args, e.loc)?.probed = true,
                Some(Access::Pot) => {}
                None => {
                    let n = if name == "ddx" {
                        args.len().min(1)
                    } else {
                        args.len()
                    };
                    for a in &args[..n] {
                        self.scan_expr(a)?;
                    }
                }
            },
            ExprKind::SysCall { args, .. } => {
                for a in args {
                    self.scan_expr(a)?;
                }
            }
            ExprKind::Unary(_, a) => self.scan_expr(a)?,
            ExprKind::Binary(_, a, b) => {
                self.scan_expr(a)?;
                self.scan_expr(b)?;
            }
            ExprKind::Cond(c, a, b) => {
                self.scan_expr(c)?;
                self.scan_expr(a)?;
                self.scan_expr(b)?;
            }
            ExprKind::Int(_)
            | ExprKind::Real(_)
            | ExprKind::Str(_)
            | ExprKind::Ident(_)
            | ExprKind::PortRef(_) => {}
        }
        Ok(())
    }

    /// Pre-scan: contributions and flow probes of the analog block (LRM 5.4.2: a branch is a
    /// source or a probe by what appears anywhere in the module).
    fn scan_stmt(&mut self, s: &Stmt) -> VaResult<()> {
        match &s.kind {
            StmtKind::Block { vars, stmts, .. } => {
                for v in vars {
                    if let Some(i) = &v.init {
                        self.scan_expr(i)?;
                    }
                }
                for x in stmts {
                    self.scan_stmt(x)?;
                }
            }
            StmtKind::Assign { rhs, .. } => self.scan_expr(rhs)?,
            StmtKind::Contrib { lhs, rhs } => {
                self.scan_expr(rhs)?;
                if let ExprKind::Call { name, args } = &lhs.kind {
                    if let Some(&k) = self.access.get(name) {
                        let zero = lit_zero(rhs);
                        let ent = self.br_ent(args, s.loc)?;
                        match k {
                            Access::Pot => {
                                ent.pot_any = true;
                                ent.pot_nz |= !zero;
                            }
                            Access::Flow => ent.flow = true,
                        }
                    }
                }
            }
            StmtKind::If { cond, then, els } => {
                self.scan_expr(cond)?;
                self.scan_stmt(then)?;
                if let Some(e) = els {
                    self.scan_stmt(e)?;
                }
            }
            StmtKind::Case { scrut, items } => {
                self.scan_expr(scrut)?;
                for (labels, x) in items {
                    for l in labels {
                        self.scan_expr(l)?;
                    }
                    self.scan_stmt(x)?;
                }
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.scan_stmt(init)?;
                self.scan_expr(cond)?;
                self.scan_stmt(step)?;
                self.scan_stmt(body)?;
            }
            StmtKind::While { cond, body } => {
                self.scan_expr(cond)?;
                self.scan_stmt(body)?;
            }
            StmtKind::Repeat { count, body } => {
                self.scan_expr(count)?;
                self.scan_stmt(body)?;
            }
            StmtKind::Event { body, .. } => self.scan_stmt(body)?,
            StmtKind::SysTask { args, .. } => {
                for a in args {
                    self.scan_expr(a)?;
                }
            }
            StmtKind::Empty => {}
        }
        Ok(())
    }

    /// Flow unknowns: every potential source (a
    /// potential contribution other than `<+ 0`) and every branch whose flow is probed gets
    /// one extra model unknown after the nets; its row is the branch equation. Runs after
    /// the pre-scan and before the prepass (columns of limit sites follow the unknowns).
    fn assign_flow_unknowns(&mut self) -> VaResult<()> {
        let names: HashMap<u32, String> =
            self.br_index.iter().map(|(n, &i)| (i, n.clone())).collect();
        let node_name = |s: &Self, n: Option<u32>| match n {
            Some(i) => s.node_info[i as usize].name.clone(),
            None => "0".to_string(),
        };
        let keys: Vec<BrKey> = self.brs.keys().copied().collect();
        for k in keys {
            let e = self.brs[&k];
            if !(e.probed || e.pot_nz || e.pot_dyn) || e.col.is_some() {
                continue;
            }
            if e.a == e.b {
                return Err(dec(
                    "va:branch_degenerate",
                    e.loc,
                    "potential source or flow probe between a net and itself",
                ));
            }
            if let BrKey::Pair(a, b) = k {
                if self.brs.contains_key(&BrKey::Pair(b, a)) {
                    return Err(dec(
                        "va:branch_reversed",
                        e.loc,
                        "unnamed branches (a,b) and (b,a) where one is a potential source or flow probe",
                    ));
                }
            }
            let col = self.node_info.len() as u32;
            if col + 1 >= MAX_COLS {
                return Err(dec(
                    "va:too_many_columns",
                    e.loc,
                    "more than 127 nodes + flow unknowns + limit sites",
                ));
            }
            let label = match k {
                BrKey::Named(i) => format!("flow({})", names[&i]),
                BrKey::Pair(a, b) => {
                    format!("flow({},{})", node_name(self, a), node_name(self, b))
                }
            };
            let kind = e
                .pot_any
                .then(|| self.new_slot(format!("{label}.kind"), Ty::Int, false, None));
            self.node_info.push(NodeInfo {
                name: label,
                port: None,
                flow_of: Some((e.a, e.b)),
            });
            let ent = self.brs.get_mut(&k).expect("branch");
            ent.col = Some(col);
            ent.kind = kind;
        }
        self.n_nodes = self.node_info.len() as u32;
        Ok(())
    }

    fn ty_of(&self, f: Option<&str>, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Real(_) => Ty::Real,
            ExprKind::Str(_) => Ty::Str,
            ExprKind::Ident(n) => match self.lookup(f, n) {
                Sym::Var(i) => self.vars[i].ty,
                Sym::Param(p) => self.param_ty.get(p as usize).copied().unwrap_or(Ty::Real),
                Sym::Missing => Ty::Real,
            },
            ExprKind::Call { name, args } => {
                if name == "analysis" {
                    return Ty::Int;
                }
                if let Some(fs) = self.funcs.get(name) {
                    return self.vars[fs.ret].ty;
                }
                match math_name(name) {
                    "abs" | "min" | "max"
                        if args.iter().all(|a| self.ty_of(f, a) == Ty::Int) && !args.is_empty() =>
                    {
                        Ty::Int
                    }
                    _ => Ty::Real,
                }
            }
            ExprKind::SysCall { name, args } => match name.as_str() {
                "$param_given" | "$port_connected" => Ty::Int,
                "$simparam$str" | "$simparam_str" => Ty::Str,
                n if is_math(n) && matches!(math_name(n), "abs" | "min" | "max") => {
                    if !args.is_empty() && args.iter().all(|a| self.ty_of(f, a) == Ty::Int) {
                        Ty::Int
                    } else {
                        Ty::Real
                    }
                }
                _ => Ty::Real,
            },
            ExprKind::PortRef(_) => Ty::Real,
            ExprKind::Unary(op, a) => match op {
                UnOp::Not | UnOp::BitNot => Ty::Int,
                _ => self.ty_of(f, a),
            },
            ExprKind::Binary(op, a, b) => match op {
                BinOp::Lt
                | BinOp::Le
                | BinOp::Gt
                | BinOp::Ge
                | BinOp::Eq
                | BinOp::Ne
                | BinOp::And
                | BinOp::Or
                | BinOp::BitAnd
                | BinOp::BitOr
                | BinOp::BitXor
                | BinOp::Shl
                | BinOp::Shr => Ty::Int,
                _ => {
                    if self.ty_of(f, a) == Ty::Int && self.ty_of(f, b) == Ty::Int {
                        Ty::Int
                    } else {
                        Ty::Real
                    }
                }
            },
            ExprKind::Cond(_, a, b) => {
                let (ta, tb) = (self.ty_of(f, a), self.ty_of(f, b));
                if ta == tb { ta } else { Ty::Real }
            }
        }
    }

    /// Column of the unknown named by the second argument of `ddx` (LRM 4.5.6: the potential
    /// of a scalar net or the flow of a branch); `None` = ground or a branch without a flow
    /// unknown (nothing can depend on it: the derivative is 0).
    fn ddx_col(&self, probe: &Expr) -> VaResult<Option<u32>> {
        let bad = || {
            dec(
                "va:ddx_probe",
                probe.loc,
                "the second argument of ddx() must be V(net) or I(branch)",
            )
        };
        let ExprKind::Call { name, args } = &probe.kind else {
            return Err(bad());
        };
        match self.access.get(name) {
            Some(Access::Pot) => match args.as_slice() {
                [net] => match &net.kind {
                    ExprKind::Ident(n) if !self.branches.contains_key(n) => self.node(n, probe.loc),
                    _ => Err(bad()),
                },
                _ => Err(bad()),
            },
            Some(Access::Flow) => {
                let (key, _, _) = self.br_of(args, probe.loc)?;
                Ok(self.brs.get(&key).and_then(|b| b.col))
            }
            None => Err(bad()),
        }
    }

    fn merge(&mut self, v: usize, i: Info) {
        let old = self.vars[v].info;
        let new = old.or(i);
        if new.cols != old.cols
            || new.dynm != old.dynm
            || new.react != old.react
            || new.ddx != old.ddx
        {
            self.vars[v].info = new;
            self.changed = true;
        }
    }

    /// Prepass facts of an expression (registers `$limit` sites, propagates analog-function
    /// argument facts).
    fn info(&mut self, f: Option<&'a str>, e: &'a Expr) -> VaResult<Info> {
        let mut acc = Info::default();
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Real(_) | ExprKind::Str(_) | ExprKind::PortRef(_) => {}
            ExprKind::Ident(n) => {
                if let Sym::Var(i) = self.lookup(f, n) {
                    acc = self.vars[i].info;
                }
            }
            ExprKind::Call { name, args } => {
                if let Some(&k) = self.access.get(name) {
                    if k == Access::Pot {
                        let (a, b) = self.branch_of(args, e.loc)?;
                        for n in [a, b].into_iter().flatten() {
                            acc.cols |= bit(n);
                            acc.dynm = true;
                        }
                    } else {
                        let (key, _, _) = self.br_of(args, e.loc)?;
                        if let Some(c) = self.brs.get(&key).and_then(|b| b.col) {
                            acc.cols |= bit(c);
                        }
                        acc.dynm = true;
                    }
                } else if name == "ddx" {
                    // the result carries no derivatives; it is tainted when the argument
                    // depends on unknowns (its derivatives would be second derivatives)
                    if let Some(a) = args.first() {
                        let i = self.info(f, a)?;
                        acc.dynm = i.dynm;
                        acc.ddx = i.cols != 0 || i.ddx;
                        if self.allow_ddx {
                            // ddx2 prepass: d/dx_k of a partial of e is 0 unless e
                            // depends on x_k
                            acc.cols = i.cols;
                        }
                    }
                } else if name == "ddt" {
                    if let Some(a) = args.first() {
                        acc = self.info(f, a)?;
                        acc.react = true;
                    }
                } else if NOISE_FNS.contains(&name.as_str()) {
                } else if name == "analysis" || name == STALE {
                    acc.dynm = true;
                } else if self.funcs.contains_key(name) {
                    let fs = self.funcs[name].clone();
                    for (k, a) in args.iter().enumerate() {
                        let Some(&(dir, v)) = fs.args.get(k) else {
                            break;
                        };
                        if dir != Dir::Output {
                            let i = self.info(f, a)?;
                            self.merge(v, i);
                        }
                        if dir != Dir::Input {
                            if let ExprKind::Ident(n) = &a.kind {
                                if let Sym::Var(cv) = self.lookup(f, n) {
                                    let i = self.vars[v].info;
                                    self.merge(cv, i);
                                }
                            }
                        }
                    }
                    acc = self.vars[fs.ret].info;
                } else {
                    for a in args {
                        acc = acc.or(self.info(f, a)?);
                    }
                }
            }
            ExprKind::SysCall { name, args } => match name.as_str() {
                "$abstime" | "$realtime" => acc.dynm = true,
                "$limit" => {
                    if f.is_some() {
                        return Err(dec(
                            "va:limit_in_function",
                            e.loc,
                            "$limit inside an analog function",
                        ));
                    }
                    let key = e as *const Expr as usize;
                    let site = match self.limit_sites.get(&key) {
                        Some(&s) => s,
                        None => {
                            let s = self.limits.len() as u32;
                            let func = match args.get(1).map(|a| &a.kind) {
                                None => LimitFn::None,
                                Some(ExprKind::Str(s)) if s == "pnjlim" => LimitFn::Pnjlim,
                                Some(ExprKind::Str(s)) if s == "fetlim" => LimitFn::Fetlim,
                                _ => {
                                    return Err(dec(
                                        "va:limit_fn",
                                        e.loc,
                                        "$limit supports only \"pnjlim\" and \"fetlim\"",
                                    ));
                                }
                            };
                            self.limits.push(LimitSite { func });
                            self.limit_sites.insert(key, s);
                            s
                        }
                    };
                    if let Some(a) = args.first() {
                        acc = self.info(f, a)?;
                    }
                    let c = self.n_nodes + site;
                    if c >= MAX_COLS {
                        return Err(dec(
                            "va:too_many_columns",
                            e.loc,
                            "more than 127 nodes + limit sites",
                        ));
                    }
                    acc.cols |= bit(c);
                    acc.dynm = true;
                }
                _ => {
                    for a in args {
                        acc = acc.or(self.info(f, a)?);
                    }
                }
            },
            ExprKind::Unary(_, a) => acc = self.info(f, a)?,
            ExprKind::Binary(_, a, b) => acc = self.info(f, a)?.or(self.info(f, b)?),
            ExprKind::Cond(c, a, b) => {
                let ic = self.info(f, c)?;
                acc = self.info(f, a)?.or(self.info(f, b)?);
                acc.dynm |= ic.dynm;
            }
        }
        Ok(acc)
    }

    fn walk(&mut self, f: Option<&'a str>, s: &'a Stmt, ctrl: bool) -> VaResult<()> {
        match &s.kind {
            StmtKind::Block { vars, stmts, .. } => {
                for v in vars {
                    if let Some(init) = &v.init {
                        let i = self.info(f, init)?;
                        if let Sym::Var(x) = self.lookup(f, &v.name) {
                            self.merge(
                                x,
                                Info {
                                    dynm: i.dynm || ctrl,
                                    ..i
                                },
                            );
                        }
                    }
                }
                for x in stmts {
                    self.walk(f, x, ctrl)?;
                }
            }
            StmtKind::Assign { lhs, rhs } => {
                let i = self.info(f, rhs)?;
                match self.lookup(f, lhs) {
                    Sym::Var(x) => self.merge(
                        x,
                        Info {
                            dynm: i.dynm || ctrl,
                            ..i
                        },
                    ),
                    _ => {
                        return Err(dec(
                            "va:assign_target",
                            s.loc,
                            format!("{lhs} is not a variable"),
                        ));
                    }
                }
            }
            StmtKind::Contrib { lhs, rhs } => {
                if ctrl {
                    if let ExprKind::Call { name, args } = &lhs.kind {
                        if self.access.get(name) == Some(&Access::Pot) {
                            let (k, _, _) = self.br_of(args, s.loc)?;
                            if let Some(e) = self.brs.get_mut(&k) {
                                e.pot_dyn = true;
                            }
                        }
                    }
                }
                if self.info(f, rhs)?.ddx && !self.allow_ddx {
                    return Err(dec(
                        "va:ddx_jacobian",
                        s.loc,
                        "a ddx() result of an unknown-dependent expression reaches a contribution (second derivatives are not supported)",
                    ));
                }
            }
            StmtKind::If { cond, then, els } => {
                let c = self.info(f, cond)?;
                self.walk(f, then, ctrl || c.dynm)?;
                if let Some(e) = els {
                    self.walk(f, e, ctrl || c.dynm)?;
                }
            }
            StmtKind::Case { scrut, items } => {
                let mut c = self.info(f, scrut)?;
                for (labels, _) in items {
                    for l in labels {
                        c = c.or(self.info(f, l)?);
                    }
                }
                for (_, x) in items {
                    self.walk(f, x, ctrl || c.dynm)?;
                }
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.walk(f, init, ctrl)?;
                let c = self.info(f, cond)?;
                self.walk(f, step, ctrl || c.dynm)?;
                self.walk(f, body, ctrl || c.dynm)?;
                // the loop variable is updated under the loop condition
                self.walk(f, init, ctrl || c.dynm)?;
            }
            StmtKind::While { cond, body } => {
                let c = self.info(f, cond)?;
                self.walk(f, body, ctrl || c.dynm)?;
            }
            StmtKind::Repeat { count, body } => {
                let c = self.info(f, count)?;
                self.walk(f, body, ctrl || c.dynm)?;
            }
            StmtKind::Event { name, body, .. } => {
                let dynm = matches!(name.as_str(), "initial_step" | "final_step");
                self.walk(f, body, ctrl || dynm)?;
            }
            StmtKind::SysTask { args, .. } => {
                for a in args {
                    self.info(f, a)?;
                }
            }
            StmtKind::Empty => {}
        }
        Ok(())
    }

    fn fixpoint(&mut self) -> VaResult<()> {
        let m = self.m;
        let mut rounds = 0;
        loop {
            self.changed = false;
            for st in &m.analog {
                self.walk(None, st, false)?;
            }
            for fd in &m.functions {
                let body = self.funcs[fd.name.as_str()].body;
                self.walk(Some(fd.name.as_str()), body, false)?;
            }
            if !self.changed {
                return Ok(());
            }
            rounds += 1;
            if rounds > 4 * (MAX_COLS as usize + 4) {
                return Err(dec(
                    "va:internal",
                    m.loc,
                    "dependency fixpoint did not converge",
                ));
            }
        }
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(i) = self.strings.iter().position(|x| x == s) {
            return i as u32;
        }
        self.strings.push(s.to_string());
        (self.strings.len() - 1) as u32
    }

    fn new_slot(
        &mut self,
        name: String,
        ty: Ty,
        module_level: bool,
        deriv_of: Option<(VarId, u32)>,
    ) -> VarId {
        self.var_info.push(VarInfo {
            name,
            ty,
            module_level,
            desc: None,
            units: None,
            deriv_of,
        });
        VarId((self.var_info.len() - 1) as u32)
    }

    fn alloc_slots(&mut self, v: usize) {
        let (name, ty, ml, info) = {
            let e = &self.vars[v];
            (e.name.clone(), e.ty, e.module_level, e.info)
        };
        let slot = self.new_slot(name.clone(), ty, ml, None);
        let li = self.var_info.len() - 1;
        self.var_info[li].desc = self.vars[v].desc.clone();
        self.var_info[li].units = self.vars[v].units.clone();
        self.vars[v].slot = slot;
        if ty == Ty::Real {
            for c in cols_iter(info.cols) {
                let d = self.new_slot(format!("{name}'d{c}"), Ty::Real, false, Some((slot, c)));
                self.vars[v].d.insert(c, d);
            }
            if info.react {
                let q = self.new_slot(format!("{name}'q"), Ty::Real, false, None);
                self.vars[v].q = Some(q);
                for c in cols_iter(info.cols) {
                    let d = self.new_slot(format!("{name}'q'd{c}"), Ty::Real, false, Some((q, c)));
                    self.vars[v].dq.insert(c, d);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------------------
// lowering

#[derive(Clone, Debug)]
struct D {
    v: Val,
    ty: Ty,
    d: BTreeMap<u32, Val>,
}

#[derive(Clone, Debug)]
struct Ev {
    r: D,
    q: Option<D>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Eval,
    Collapse,
    ParamInit,
    VarInit,
}

struct Lw<'s, 'a> {
    s: &'s mut Sema<'a>,
    mode: Mode,
    ad: bool,
    val_ty: Vec<Ty>,
    stack: Vec<Vec<Node>>,
    /// collapse mode: inside control flow that is not param-only
    ctrl_dyn: bool,
    in_loop: u32,
    /// inside a `@(final_step)` body
    in_final: bool,
    inline: Vec<String>,
    /// param-init mode: index of the parameter being resolved
    cur_param: Option<u32>,
}

fn nonlin(loc: Loc) -> Decline {
    dec(
        "va:ddt_nonlinear",
        loc,
        "ddt() result used nonlinearly (only sums and products with unknown-independent factors)",
    )
}

impl<'s, 'a> Lw<'s, 'a> {
    fn new(s: &'s mut Sema<'a>, mode: Mode) -> Self {
        Lw {
            s,
            mode,
            ad: mode == Mode::Eval,
            val_ty: Vec::new(),
            stack: vec![Vec::new()],
            ctrl_dyn: false,
            in_loop: 0,
            in_final: false,
            inline: Vec::new(),
            cur_param: None,
        }
    }

    fn finish(mut self) -> Func {
        debug_assert_eq!(self.stack.len(), 1);
        Func {
            body: self.stack.pop().unwrap_or_default(),
            val_ty: self.val_ty,
        }
    }

    fn emit(&mut self, op: Op, ty: Ty) -> Val {
        let v = Val(self.val_ty.len() as u32);
        self.val_ty.push(ty);
        self.stack
            .last_mut()
            .expect("node stack")
            .push(Node::Inst(Inst { dst: Some(v), op }));
        v
    }

    fn emit0(&mut self, op: Op) {
        if let Op::Acc(o, _) | Op::AccSub(o, _) = &op {
            self.s.outs.insert(*o);
        }
        self.stack
            .last_mut()
            .expect("node stack")
            .push(Node::Inst(Inst { dst: None, op }));
    }

    fn cr(&mut self, x: f64) -> Val {
        self.emit(Op::ConstR(x), Ty::Real)
    }

    fn bin(&mut self, f: BinF, a: Val, b: Val) -> Val {
        use BinF::*;
        let ty = match f {
            AddR | SubR | MulR | DivR | PowR | Atan2 | Hypot | MaxR | MinR | ModR => Ty::Real,
            _ => Ty::Int,
        };
        self.emit(Op::Bin(f, a, b), ty)
    }

    fn un(&mut self, f: UnF, a: Val) -> Val {
        let ty = match f {
            UnF::NegI | UnF::Not | UnF::BitNotI | UnF::AbsI | UnF::RToI => Ty::Int,
            _ => Ty::Real,
        };
        self.emit(Op::Un(f, a), ty)
    }

    fn plain(v: Val, ty: Ty) -> D {
        D {
            v,
            ty,
            d: BTreeMap::new(),
        }
    }

    fn ev(r: D) -> Ev {
        Ev { r, q: None }
    }

    /// Run `f` collecting its nodes into a separate list.
    fn region<T>(&mut self, f: impl FnOnce(&mut Self) -> VaResult<T>) -> VaResult<(Vec<Node>, T)> {
        self.stack.push(Vec::new());
        let r = f(self);
        let nodes = self.stack.pop().unwrap_or_default();
        Ok((nodes, r?))
    }

    fn push_node(&mut self, n: Node) {
        self.stack.last_mut().expect("node stack").push(n);
    }

    // ----- dual arithmetic

    fn real(&mut self, x: D, loc: Loc) -> VaResult<D> {
        match x.ty {
            Ty::Real => Ok(x),
            Ty::Int => Ok(Self::plain(self.un(UnF::IToR, x.v), Ty::Real)),
            Ty::Str => Err(dec("va:type", loc, "string used as a number")),
        }
    }

    fn int(&mut self, x: D, loc: Loc) -> VaResult<Val> {
        match x.ty {
            Ty::Int => Ok(x.v),
            Ty::Real => Ok(self.un(UnF::RToI, x.v)),
            Ty::Str => Err(dec("va:type", loc, "string used as a number")),
        }
    }

    fn truth(&mut self, x: Ev, loc: Loc) -> VaResult<Val> {
        if x.q.is_some() {
            return Err(nonlin(loc));
        }
        match x.r.ty {
            Ty::Int => {
                let z = self.emit(Op::ConstI(0), Ty::Int);
                Ok(self.bin(BinF::NeI, x.r.v, z))
            }
            Ty::Real => {
                let z = self.cr(0.0);
                Ok(self.bin(BinF::NeR, x.r.v, z))
            }
            Ty::Str => Err(dec("va:type", loc, "string used as a condition")),
        }
    }

    fn neg(&mut self, a: D) -> D {
        if a.ty == Ty::Int {
            return Self::plain(self.un(UnF::NegI, a.v), Ty::Int);
        }
        let v = self.un(UnF::NegR, a.v);
        let mut d = BTreeMap::new();
        for (c, x) in a.d {
            d.insert(c, self.un(UnF::NegR, x));
        }
        D { v, ty: Ty::Real, d }
    }

    fn addsub(&mut self, a: D, b: D, sub: bool) -> D {
        let op = if sub { BinF::SubR } else { BinF::AddR };
        let v = self.bin(op, a.v, b.v);
        let mut d = BTreeMap::new();
        let cols: BTreeSet<u32> = a.d.keys().chain(b.d.keys()).copied().collect();
        for c in cols {
            let x = match (a.d.get(&c), b.d.get(&c)) {
                (Some(&x), Some(&y)) => self.bin(op, x, y),
                (Some(&x), None) => x,
                (None, Some(&y)) => {
                    if sub {
                        self.un(UnF::NegR, y)
                    } else {
                        y
                    }
                }
                (None, None) => continue,
            };
            d.insert(c, x);
        }
        D { v, ty: Ty::Real, d }
    }

    fn mul(&mut self, a: D, b: D) -> D {
        let v = self.bin(BinF::MulR, a.v, b.v);
        let mut d = BTreeMap::new();
        let cols: BTreeSet<u32> = a.d.keys().chain(b.d.keys()).copied().collect();
        for c in cols {
            let t1 = a.d.get(&c).map(|&x| (x, b.v));
            let t2 = b.d.get(&c).map(|&y| (a.v, y));
            let x = match (t1, t2) {
                (Some((x, bv)), Some((av, y))) => {
                    let p = self.bin(BinF::MulR, x, bv);
                    let q = self.bin(BinF::MulR, av, y);
                    self.bin(BinF::AddR, p, q)
                }
                (Some((x, bv)), None) => self.bin(BinF::MulR, x, bv),
                (None, Some((av, y))) => self.bin(BinF::MulR, av, y),
                (None, None) => continue,
            };
            d.insert(c, x);
        }
        D { v, ty: Ty::Real, d }
    }

    fn div(&mut self, a: D, b: D) -> D {
        let v = self.bin(BinF::DivR, a.v, b.v);
        let mut d = BTreeMap::new();
        let cols: BTreeSet<u32> = a.d.keys().chain(b.d.keys()).copied().collect();
        for c in cols {
            let x = match (a.d.get(&c), b.d.get(&c)) {
                (Some(&x), None) => self.bin(BinF::DivR, x, b.v),
                (None, Some(&y)) => {
                    let t = self.bin(BinF::MulR, v, y);
                    let t = self.bin(BinF::DivR, t, b.v);
                    self.un(UnF::NegR, t)
                }
                (Some(&x), Some(&y)) => {
                    let t = self.bin(BinF::MulR, v, y);
                    let t = self.bin(BinF::SubR, x, t);
                    self.bin(BinF::DivR, t, b.v)
                }
                (None, None) => continue,
            };
            d.insert(c, x);
        }
        D { v, ty: Ty::Real, d }
    }

    /// `d = da * factor` for every column of `a`.
    fn chain(&mut self, a: &D, v: Val, factor: Option<Val>) -> D {
        let mut d = BTreeMap::new();
        if let Some(f) = factor {
            for (&c, &x) in &a.d {
                d.insert(c, self.bin(BinF::MulR, x, f));
            }
        }
        D { v, ty: Ty::Real, d }
    }

    fn math1(&mut self, name: &str, a: D, loc: Loc) -> VaResult<D> {
        if a.ty == Ty::Int && name == "abs" {
            return Ok(Self::plain(self.un(UnF::AbsI, a.v), Ty::Int));
        }
        let a = self.real(a, loc)?;
        let need = self.ad && !a.d.is_empty();
        let one = |s: &mut Self| s.cr(1.0);
        let r = match name {
            "exp" => {
                let v = self.un(UnF::Exp, a.v);
                self.chain(&a, v, Some(v))
            }
            "limexp" => {
                let v = self.un(UnF::LimExp, a.v);
                let f = if need {
                    Some(self.un(UnF::LimExpD, a.v))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "ln" | "log" | "log10" => {
                let ln = name == "ln";
                let v = self.un(if ln { UnF::Ln } else { UnF::Log10 }, a.v);
                let mut d = BTreeMap::new();
                if need {
                    let den = if ln {
                        a.v
                    } else {
                        let k = self.cr(std::f64::consts::LN_10);
                        self.bin(BinF::MulR, a.v, k)
                    };
                    for (&c, &x) in &a.d {
                        d.insert(c, self.bin(BinF::DivR, x, den));
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            "sqrt" => {
                let v = self.un(UnF::Sqrt, a.v);
                let mut d = BTreeMap::new();
                if need {
                    let two = self.cr(2.0);
                    let den = self.bin(BinF::MulR, two, v);
                    for (&c, &x) in &a.d {
                        d.insert(c, self.bin(BinF::DivR, x, den));
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            "sin" => {
                let v = self.un(UnF::Sin, a.v);
                let f = if need {
                    Some(self.un(UnF::Cos, a.v))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "cos" => {
                let v = self.un(UnF::Cos, a.v);
                let f = if need {
                    let s = self.un(UnF::Sin, a.v);
                    Some(self.un(UnF::NegR, s))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "tan" | "tanh" => {
                let v = self.un(if name == "tan" { UnF::Tan } else { UnF::Tanh }, a.v);
                let f = if need {
                    let o = one(self);
                    let vv = self.bin(BinF::MulR, v, v);
                    Some(self.bin(
                        if name == "tan" {
                            BinF::AddR
                        } else {
                            BinF::SubR
                        },
                        o,
                        vv,
                    ))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "asin" | "acos" | "asinh" | "acosh" => {
                let op = match name {
                    "asin" => UnF::Asin,
                    "acos" => UnF::Acos,
                    "asinh" => UnF::Asinh,
                    _ => UnF::Acosh,
                };
                let v = self.un(op, a.v);
                let f = if need {
                    let o = one(self);
                    let aa = self.bin(BinF::MulR, a.v, a.v);
                    let rad = match name {
                        "asin" | "acos" => self.bin(BinF::SubR, o, aa),
                        "asinh" => self.bin(BinF::AddR, aa, o),
                        _ => self.bin(BinF::SubR, aa, o),
                    };
                    let sq = self.un(UnF::Sqrt, rad);
                    let o2 = one(self);
                    let f = self.bin(BinF::DivR, o2, sq);
                    Some(if name == "acos" {
                        self.un(UnF::NegR, f)
                    } else {
                        f
                    })
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "atan" | "atanh" => {
                let v = self.un(
                    if name == "atan" {
                        UnF::Atan
                    } else {
                        UnF::Atanh
                    },
                    a.v,
                );
                let f = if need {
                    let o = one(self);
                    let aa = self.bin(BinF::MulR, a.v, a.v);
                    let den = self.bin(
                        if name == "atan" {
                            BinF::AddR
                        } else {
                            BinF::SubR
                        },
                        o,
                        aa,
                    );
                    let o2 = one(self);
                    Some(self.bin(BinF::DivR, o2, den))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "sinh" => {
                let v = self.un(UnF::Sinh, a.v);
                let f = if need {
                    Some(self.un(UnF::Cosh, a.v))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "cosh" => {
                let v = self.un(UnF::Cosh, a.v);
                let f = if need {
                    Some(self.un(UnF::Sinh, a.v))
                } else {
                    None
                };
                self.chain(&a, v, f)
            }
            "abs" => {
                let v = self.un(UnF::AbsR, a.v);
                let mut d = BTreeMap::new();
                if need {
                    let z = self.cr(0.0);
                    let neg = self.bin(BinF::LtR, a.v, z);
                    for (&c, &x) in &a.d {
                        let nx = self.un(UnF::NegR, x);
                        d.insert(c, self.emit(Op::Select(neg, nx, x), Ty::Real));
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            "floor" | "ceil" => {
                let v = self.un(
                    if name == "floor" {
                        UnF::Floor
                    } else {
                        UnF::Ceil
                    },
                    a.v,
                );
                Self::plain(v, Ty::Real)
            }
            _ => return Err(dec(format!("va:op:{name}"), loc, "unsupported function")),
        };
        Ok(r)
    }

    fn math2(&mut self, name: &str, a: D, b: D, loc: Loc) -> VaResult<D> {
        if a.ty == Ty::Int && b.ty == Ty::Int && matches!(name, "min" | "max") {
            let f = if name == "min" {
                BinF::MinI
            } else {
                BinF::MaxI
            };
            return Ok(Self::plain(self.bin(f, a.v, b.v), Ty::Int));
        }
        let a = self.real(a, loc)?;
        let b = self.real(b, loc)?;
        let need = self.ad && !(a.d.is_empty() && b.d.is_empty());
        let cols: BTreeSet<u32> = a.d.keys().chain(b.d.keys()).copied().collect();
        let r = match name {
            "pow" => {
                let v = self.bin(BinF::PowR, a.v, b.v);
                let mut d = BTreeMap::new();
                if need {
                    let fa = if a.d.is_empty() {
                        None
                    } else {
                        let o = self.cr(1.0);
                        let bm1 = self.bin(BinF::SubR, b.v, o);
                        let p = self.bin(BinF::PowR, a.v, bm1);
                        Some(self.bin(BinF::MulR, b.v, p))
                    };
                    let fb = if b.d.is_empty() {
                        None
                    } else {
                        let l = self.un(UnF::Ln, a.v);
                        Some(self.bin(BinF::MulR, v, l))
                    };
                    for c in cols {
                        let ta = match (a.d.get(&c), fa) {
                            (Some(&x), Some(f)) => Some(self.bin(BinF::MulR, x, f)),
                            _ => None,
                        };
                        let tb = match (b.d.get(&c), fb) {
                            (Some(&y), Some(f)) => Some(self.bin(BinF::MulR, y, f)),
                            _ => None,
                        };
                        let x = match (ta, tb) {
                            (Some(x), Some(y)) => self.bin(BinF::AddR, x, y),
                            (Some(x), None) | (None, Some(x)) => x,
                            (None, None) => continue,
                        };
                        d.insert(c, x);
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            "min" | "max" => {
                let max = name == "max";
                let v = self.bin(if max { BinF::MaxR } else { BinF::MinR }, a.v, b.v);
                let mut d = BTreeMap::new();
                if need {
                    // same decision as MaxR/MinR: a if a > b (max) / a < b (min), else b
                    let pick_a = self.bin(if max { BinF::GtR } else { BinF::LtR }, a.v, b.v);
                    for c in cols {
                        let x = match a.d.get(&c) {
                            Some(&x) => x,
                            None => self.cr(0.0),
                        };
                        let y = match b.d.get(&c) {
                            Some(&y) => y,
                            None => self.cr(0.0),
                        };
                        d.insert(c, self.emit(Op::Select(pick_a, x, y), Ty::Real));
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            "atan2" | "hypot" => {
                // atan2(y=a, x=b): (x dy - y dx)/(x^2+y^2); hypot(a, b): (a da + b db)/v
                let at = name == "atan2";
                let v = self.bin(if at { BinF::Atan2 } else { BinF::Hypot }, a.v, b.v);
                let mut d = BTreeMap::new();
                if need {
                    let den = if at {
                        let xx = self.bin(BinF::MulR, b.v, b.v);
                        let yy = self.bin(BinF::MulR, a.v, a.v);
                        self.bin(BinF::AddR, xx, yy)
                    } else {
                        v
                    };
                    for c in cols {
                        let ta = a.d.get(&c).map(|&x| (x, if at { b.v } else { a.v }));
                        let tb = b.d.get(&c).map(|&y| (y, if at { a.v } else { b.v }));
                        let ta = ta.map(|(x, k)| self.bin(BinF::MulR, k, x));
                        let tb = tb.map(|(y, k)| self.bin(BinF::MulR, k, y));
                        let num = match (ta, tb) {
                            (Some(x), Some(y)) => {
                                self.bin(if at { BinF::SubR } else { BinF::AddR }, x, y)
                            }
                            (Some(x), None) => x,
                            (None, Some(y)) => {
                                if at {
                                    self.un(UnF::NegR, y)
                                } else {
                                    y
                                }
                            }
                            (None, None) => continue,
                        };
                        d.insert(c, self.bin(BinF::DivR, num, den));
                    }
                }
                D { v, ty: Ty::Real, d }
            }
            _ => return Err(dec(format!("va:op:{name}"), loc, "unsupported function")),
        };
        Ok(r)
    }

    // ----- variables

    fn load_var(&mut self, v: usize) -> Ev {
        let (slot, ty) = (self.s.vars[v].slot, self.s.vars[v].ty);
        let pv = self.emit(Op::Load(slot), ty);
        let mut r = Self::plain(pv, ty);
        let mut q = None;
        if self.ad && ty == Ty::Real {
            let ds: Vec<(u32, VarId)> = self.s.vars[v].d.iter().map(|(&c, &x)| (c, x)).collect();
            for (c, x) in ds {
                r.d.insert(c, self.emit(Op::Load(x), Ty::Real));
            }
        }
        if let Some(qs) = self.s.vars[v].q {
            let qv = self.emit(Op::Load(qs), Ty::Real);
            let mut qd = Self::plain(qv, Ty::Real);
            if self.ad {
                let ds: Vec<(u32, VarId)> =
                    self.s.vars[v].dq.iter().map(|(&c, &x)| (c, x)).collect();
                for (c, x) in ds {
                    qd.d.insert(c, self.emit(Op::Load(x), Ty::Real));
                }
            }
            q = Some(qd);
        }
        Ev { r, q }
    }

    fn store_slots(
        &mut self,
        slot: VarId,
        ds: &BTreeMap<u32, VarId>,
        x: &D,
        loc: Loc,
    ) -> VaResult<()> {
        self.emit0(Op::Store(slot, x.v));
        if self.ad {
            if let Some(c) = x.d.keys().find(|c| !ds.contains_key(c)) {
                return Err(dec(
                    "va:internal",
                    loc,
                    format!("derivative column {c} missing from the variable's dependency set"),
                ));
            }
            for (c, &s) in ds {
                let v = match x.d.get(c) {
                    Some(&v) => v,
                    None => self.cr(0.0),
                };
                self.emit0(Op::Store(s, v));
            }
        }
        Ok(())
    }

    fn store_var(&mut self, v: usize, x: Ev, loc: Loc) -> VaResult<()> {
        let ty = self.s.vars[v].ty;
        match ty {
            Ty::Int => {
                if x.q.is_some() {
                    return Err(nonlin(loc));
                }
                let iv = self.int(x.r, loc)?;
                self.emit0(Op::Store(self.s.vars[v].slot, iv));
            }
            Ty::Str => {
                if x.r.ty != Ty::Str {
                    return Err(dec("va:type", loc, "number assigned to a string variable"));
                }
                self.emit0(Op::Store(self.s.vars[v].slot, x.r.v));
            }
            Ty::Real => {
                let r = self.real(x.r, loc)?;
                let (slot, ds) = (self.s.vars[v].slot, self.s.vars[v].d.clone());
                self.store_slots(slot, &ds, &r, loc)?;
                match (self.s.vars[v].q, x.q) {
                    (Some(qs), q) => {
                        let q = match q {
                            Some(q) => q,
                            None => Self::plain(self.cr(0.0), Ty::Real),
                        };
                        let dq = self.s.vars[v].dq.clone();
                        self.store_slots(qs, &dq, &q, loc)?;
                    }
                    (None, Some(_)) => {
                        return Err(dec(
                            "va:internal",
                            loc,
                            "ddt part assigned to a non-reactive variable",
                        ));
                    }
                    (None, None) => {}
                }
            }
        }
        Ok(())
    }

    /// Temporary variable with the given facts (ternary, short-circuit, repeat counters).
    fn temp(&mut self, ty: Ty, info: Info) -> usize {
        let n = self.s.vars.len();
        let v = self
            .s
            .new_var(&format!("tmp{n}"), ty, false, None, None, None);
        self.s.vars[v].info = info;
        self.s.alloc_slots(v);
        v
    }

    // ----- expressions

    fn node_val(&mut self, n: Option<u32>) -> Option<Val> {
        n.map(|i| self.emit(Op::Node(i), Ty::Real))
    }

    fn expr(&mut self, f: Option<&'a str>, e: &'a Expr) -> VaResult<Ev> {
        let loc = e.loc;
        Ok(match &e.kind {
            ExprKind::Int(i) => {
                if let Ok(x) = i32::try_from(*i) {
                    Self::ev(Self::plain(self.emit(Op::ConstI(x), Ty::Int), Ty::Int))
                } else {
                    Self::ev(Self::plain(self.cr(*i as f64), Ty::Real))
                }
            }
            ExprKind::Real(x) => Self::ev(Self::plain(self.cr(*x), Ty::Real)),
            ExprKind::Str(s) => {
                let i = self.s.intern(s);
                Self::ev(Self::plain(self.emit(Op::ConstS(i), Ty::Str), Ty::Str))
            }
            ExprKind::Ident(n) => match self.s.lookup(f, n) {
                Sym::Var(v) => {
                    if matches!(self.mode, Mode::ParamInit | Mode::VarInit) {
                        return Err(dec(
                            "va:init_uses_var",
                            loc,
                            format!("variable {n} in a parameter or variable initializer"),
                        ));
                    }
                    self.load_var(v)
                }
                Sym::Param(p) => {
                    if self.mode == Mode::ParamInit {
                        if let Some(cur) = self.cur_param {
                            if p >= cur {
                                return Err(dec(
                                    "va:param_forward_ref",
                                    loc,
                                    format!("parameter {n} used before its declaration"),
                                ));
                            }
                        }
                    }
                    let ty = self.s.param_ty[p as usize];
                    Self::ev(Self::plain(self.emit(Op::Param(p), ty), ty))
                }
                Sym::Missing if n == "inf" => {
                    Self::ev(Self::plain(self.cr(f64::INFINITY), Ty::Real))
                }
                Sym::Missing => {
                    return Err(dec(
                        "va:unknown_ident",
                        loc,
                        format!("unknown identifier {n}"),
                    ));
                }
            },
            ExprKind::PortRef(_) => {
                return Err(dec(
                    "va:flow_probe",
                    loc,
                    "port flow probes are not supported",
                ));
            }
            ExprKind::Call { name, args } => return self.call(f, name, args, e),
            ExprKind::SysCall { name, args } => return self.syscall(f, name, args, e),
            ExprKind::Unary(op, a) => {
                let x = self.expr(f, a)?;
                match op {
                    UnOp::Plus => x,
                    UnOp::Neg => {
                        if x.r.ty == Ty::Str {
                            return Err(dec("va:type", loc, "string negated"));
                        }
                        let r = self.neg(x.r);
                        let q = x.q.map(|q| self.neg(q));
                        Ev { r, q }
                    }
                    UnOp::Not => {
                        let t = self.truth(x, loc)?;
                        Self::ev(Self::plain(self.un(UnF::Not, t), Ty::Int))
                    }
                    UnOp::BitNot => {
                        if x.r.ty != Ty::Int {
                            return Err(dec("va:type", loc, "~ needs an integer"));
                        }
                        Self::ev(Self::plain(self.un(UnF::BitNotI, x.r.v), Ty::Int))
                    }
                }
            }
            ExprKind::Binary(op, a, b) => return self.binary(f, *op, a, b, loc),
            ExprKind::Cond(c, a, b) => {
                let cv = self.expr(f, c)?;
                let cv = self.truth(cv, loc)?;
                let ia = self.s.info(f, a)?;
                let ib = self.s.info(f, b)?;
                let info = ia.or(ib);
                if info.react {
                    return Err(dec(
                        "va:ddt_in_cond",
                        loc,
                        "ddt() inside a conditional expression",
                    ));
                }
                let (ta, tb) = (self.s.ty_of(f, a), self.s.ty_of(f, b));
                let ty = if ta == tb { ta } else { Ty::Real };
                let t = self.temp(ty, info);
                let (then, _) = self.region(|s| {
                    let x = s.expr(f, a)?;
                    s.store_var(t, x, loc)
                })?;
                let (els, _) = self.region(|s| {
                    let x = s.expr(f, b)?;
                    s.store_var(t, x, loc)
                })?;
                self.push_node(Node::If {
                    cond: cv,
                    then,
                    els,
                });
                self.load_var(t)
            }
        })
    }

    fn binary(
        &mut self,
        f: Option<&'a str>,
        op: BinOp,
        a: &'a Expr,
        b: &'a Expr,
        loc: Loc,
    ) -> VaResult<Ev> {
        if matches!(op, BinOp::And | BinOp::Or) {
            let x = self.expr(f, a)?;
            let tx = self.truth(x, loc)?;
            let t = self.temp(Ty::Int, Info::default());
            let tslot = self.s.vars[t].slot;
            self.emit0(Op::Store(tslot, tx));
            let (rest, _) = self.region(|s| {
                let y = s.expr(f, b)?;
                let ty = s.truth(y, loc)?;
                s.emit0(Op::Store(tslot, ty));
                Ok(())
            })?;
            // a && b: evaluate b only if a; a || b: only if !a
            let (then, els) = if op == BinOp::And {
                (rest, Vec::new())
            } else {
                (Vec::new(), rest)
            };
            self.push_node(Node::If {
                cond: tx,
                then,
                els,
            });
            return Ok(Self::ev(Self::plain(
                self.emit(Op::Load(tslot), Ty::Int),
                Ty::Int,
            )));
        }
        let x = self.expr(f, a)?;
        let y = self.expr(f, b)?;
        let (tx, ty) = (x.r.ty, y.r.ty);
        if tx == Ty::Str || ty == Ty::Str {
            if tx != ty || !matches!(op, BinOp::Eq | BinOp::Ne) {
                return Err(dec("va:type", loc, "unsupported string operation"));
            }
            let fop = if op == BinOp::Eq {
                BinF::EqS
            } else {
                BinF::NeS
            };
            return Ok(Self::ev(Self::plain(self.bin(fop, x.r.v, y.r.v), Ty::Int)));
        }
        let both_int = tx == Ty::Int && ty == Ty::Int;
        let int_op = |o: BinOp| -> Option<BinF> {
            Some(match o {
                BinOp::Pow => BinF::PowI,
                BinOp::Mul => BinF::MulI,
                BinOp::Div => BinF::DivI,
                BinOp::Mod => BinF::ModI,
                BinOp::Add => BinF::AddI,
                BinOp::Sub => BinF::SubI,
                BinOp::Shl => BinF::ShlI,
                BinOp::Shr => BinF::ShrI,
                BinOp::BitAnd => BinF::AndI,
                BinOp::BitOr => BinF::OrI,
                BinOp::BitXor => BinF::XorI,
                BinOp::Lt => BinF::LtI,
                BinOp::Le => BinF::LeI,
                BinOp::Gt => BinF::GtI,
                BinOp::Ge => BinF::GeI,
                BinOp::Eq => BinF::EqI,
                BinOp::Ne => BinF::NeI,
                BinOp::And | BinOp::Or => return None,
            })
        };
        if both_int {
            let fop = int_op(op).expect("int op");
            return Ok(Self::ev(Self::plain(self.bin(fop, x.r.v, y.r.v), Ty::Int)));
        }
        if matches!(
            op,
            BinOp::Shl | BinOp::Shr | BinOp::BitAnd | BinOp::BitOr | BinOp::BitXor
        ) {
            return Err(dec("va:type", loc, "bitwise operator on a real value"));
        }
        let cmp = match op {
            BinOp::Lt => Some(BinF::LtR),
            BinOp::Le => Some(BinF::LeR),
            BinOp::Gt => Some(BinF::GtR),
            BinOp::Ge => Some(BinF::GeR),
            BinOp::Eq => Some(BinF::EqR),
            BinOp::Ne => Some(BinF::NeR),
            _ => None,
        };
        if let Some(c) = cmp {
            if x.q.is_some() || y.q.is_some() {
                return Err(nonlin(loc));
            }
            let xr = self.real(x.r, loc)?;
            let yr = self.real(y.r, loc)?;
            return Ok(Self::ev(Self::plain(self.bin(c, xr.v, yr.v), Ty::Int)));
        }
        let xr = self.real(x.r, loc)?;
        let yr = self.real(y.r, loc)?;
        // a factor of a ddt part must be independent of unknowns and time (checked below)
        Ok(match op {
            BinOp::Add | BinOp::Sub => {
                let sub = op == BinOp::Sub;
                let r = self.addsub(xr, yr, sub);
                let q = match (x.q, y.q) {
                    (None, None) => None,
                    (Some(p), None) => Some(p),
                    (None, Some(q)) => Some(if sub { self.neg(q) } else { q }),
                    (Some(p), Some(q)) => Some(self.addsub(p, q, sub)),
                };
                Ev { r, q }
            }
            BinOp::Mul => {
                let q = match (&x.q, &y.q) {
                    (None, None) => None,
                    (Some(p), None) => {
                        if self.s.info(f, b)?.dynm {
                            return Err(nonlin(loc));
                        }
                        Some(self.mul(p.clone(), yr.clone()))
                    }
                    (None, Some(q)) => {
                        if self.s.info(f, a)?.dynm {
                            return Err(nonlin(loc));
                        }
                        Some(self.mul(xr.clone(), q.clone()))
                    }
                    (Some(_), Some(_)) => return Err(nonlin(loc)),
                };
                let r = self.mul(xr, yr);
                Ev { r, q }
            }
            BinOp::Div => {
                if y.q.is_some() {
                    return Err(nonlin(loc));
                }
                let q = match &x.q {
                    Some(p) => {
                        if self.s.info(f, b)?.dynm {
                            return Err(nonlin(loc));
                        }
                        Some(self.div(p.clone(), yr.clone()))
                    }
                    None => None,
                };
                let r = self.div(xr, yr);
                Ev { r, q }
            }
            BinOp::Pow => {
                if x.q.is_some() || y.q.is_some() {
                    return Err(nonlin(loc));
                }
                Self::ev(self.math2("pow", xr, yr, loc)?)
            }
            BinOp::Mod => {
                if x.q.is_some() || y.q.is_some() {
                    return Err(nonlin(loc));
                }
                if !yr.d.is_empty() {
                    return Err(dec(
                        "va:mod_derivative",
                        loc,
                        "% with an unknown-dependent divisor",
                    ));
                }
                let v = self.bin(BinF::ModR, xr.v, yr.v);
                Self::ev(D {
                    v,
                    ty: Ty::Real,
                    d: xr.d,
                })
            }
            _ => unreachable!("handled above"),
        })
    }

    fn call(
        &mut self,
        f: Option<&'a str>,
        name: &'a str,
        args: &'a [Expr],
        e: &'a Expr,
    ) -> VaResult<Ev> {
        let loc = e.loc;
        if let Some(&k) = self.s.access.get(name) {
            if matches!(self.mode, Mode::ParamInit | Mode::VarInit) {
                return Err(dec(
                    "va:init_uses_net",
                    loc,
                    "net access in a parameter or variable initializer",
                ));
            }
            if k == Access::Flow {
                let (key, _, _) = self.s.br_of(args, loc)?;
                let Some(c) = self.s.brs.get(&key).and_then(|b| b.col) else {
                    return Err(dec(
                        "va:flow_probe",
                        loc,
                        "flow probe outside the analog block",
                    ));
                };
                let v = self.node_val(Some(c)).expect("flow unknown");
                let mut d = BTreeMap::new();
                if self.ad {
                    d.insert(c, self.cr(1.0));
                }
                return Ok(Self::ev(D { v, ty: Ty::Real, d }));
            }
            let (a, b) = self.s.branch_of(args, loc)?;
            if a == b {
                return Ok(Self::ev(Self::plain(self.cr(0.0), Ty::Real)));
            }
            let va = self.node_val(a);
            let vb = self.node_val(b);
            let v = match (va, vb) {
                (Some(x), Some(y)) => self.bin(BinF::SubR, x, y),
                (Some(x), None) => x,
                (None, Some(y)) => self.un(UnF::NegR, y),
                (None, None) => self.cr(0.0),
            };
            let mut d = BTreeMap::new();
            if self.ad {
                if let Some(i) = a {
                    d.insert(i, self.cr(1.0));
                }
                if let Some(i) = b {
                    d.insert(i, self.cr(-1.0));
                }
            }
            return Ok(Self::ev(D { v, ty: Ty::Real, d }));
        }
        if name == "ddt" {
            let Some(arg) = args.first() else {
                return Err(dec("va:arity", loc, "ddt() needs an argument"));
            };
            let x = self.expr(f, arg)?;
            if x.q.is_some() {
                return Err(dec("va:ddt_nested", loc, "nested ddt()"));
            }
            let q = self.real(x.r, loc)?;
            let zero = Self::plain(self.cr(0.0), Ty::Real);
            return Ok(Ev {
                r: zero,
                q: if self.mode == Mode::Eval {
                    Some(q)
                } else {
                    None
                },
            });
        }
        if NOISE_FNS.contains(&name) {
            return Ok(Self::ev(Self::plain(self.cr(0.0), Ty::Real)));
        }
        if name == STALE {
            let [arg] = args else {
                return Err(dec("va:arity", loc, "internal barrier takes one argument"));
            };
            let x = self.expr(f, arg)?;
            if x.q.is_some() {
                return Err(dec(
                    "va:ddx_ddt",
                    loc,
                    "a ddt() part carried into the next evaluation",
                ));
            }
            let r = self.real(x.r, loc)?;
            return Ok(Self::ev(Self::plain(r.v, Ty::Real)));
        }
        if name == "ddx" {
            let [arg, probe] = args else {
                return Err(dec("va:arity", loc, "ddx() takes two arguments"));
            };
            let col = self.s.ddx_col(probe)?;
            let x = self.expr(f, arg)?;
            if x.q.is_some() {
                return Err(dec("va:ddx_ddt", loc, "ddx() of an expression with ddt()"));
            }
            let r = self.real(x.r, loc)?;
            let v = match col.and_then(|c| r.d.get(&c).copied()) {
                Some(v) => v,
                None => self.cr(0.0),
            };
            return Ok(Self::ev(Self::plain(v, Ty::Real)));
        }
        if UNSUPPORTED_OPS.contains(&name) {
            return Err(dec(
                format!("va:op:{name}"),
                loc,
                format!("analog operator {name}() is not supported"),
            ));
        }
        if name == "analysis" {
            let mut ids = Vec::new();
            for a in args {
                match &a.kind {
                    ExprKind::Str(s) => ids.push(self.s.intern(s)),
                    _ => {
                        return Err(dec(
                            "va:analysis_arg",
                            a.loc,
                            "analysis() takes string literals",
                        ));
                    }
                }
            }
            return Ok(Self::ev(Self::plain(
                self.emit(Op::Analysis(ids), Ty::Int),
                Ty::Int,
            )));
        }
        if self.s.funcs.contains_key(name) {
            return self.inline_call(f, name, args, loc);
        }
        if is_math(name) {
            return self.math_call(f, math_name(name), args, loc);
        }
        Err(dec(
            "va:unknown_function",
            loc,
            format!("unknown function {name}"),
        ))
    }

    fn math_call(
        &mut self,
        f: Option<&'a str>,
        name: &str,
        args: &'a [Expr],
        loc: Loc,
    ) -> VaResult<Ev> {
        let two = matches!(name, "pow" | "min" | "max" | "atan2" | "hypot");
        let want = if two { 2 } else { 1 };
        if args.len() != want {
            return Err(dec(
                "va:arity",
                loc,
                format!("{name}() takes {want} argument(s)"),
            ));
        }
        let mut xs = Vec::new();
        for a in args {
            let x = self.expr(f, a)?;
            if x.q.is_some() {
                return Err(nonlin(loc));
            }
            xs.push(x.r);
        }
        let r = if two {
            let b = xs.pop().expect("arg");
            let a = xs.pop().expect("arg");
            self.math2(name, a, b, loc)?
        } else {
            let a = xs.pop().expect("arg");
            self.math1(if name == "log" { "log10" } else { name }, a, loc)?
        };
        Ok(Self::ev(r))
    }

    fn inline_call(
        &mut self,
        f: Option<&'a str>,
        name: &'a str,
        args: &'a [Expr],
        loc: Loc,
    ) -> VaResult<Ev> {
        if self.inline.iter().any(|x| x == name) {
            return Err(dec(
                "va:recursive_function",
                loc,
                format!("recursive analog function {name}"),
            ));
        }
        let fs = self.s.funcs[name].clone();
        if fs.args.len() != args.len() {
            return Err(dec(
                "va:arity",
                loc,
                format!("{name}() takes {} arguments", fs.args.len()),
            ));
        }
        // evaluate all inputs first, then bind
        let mut ins = Vec::new();
        for (&(dir, v), a) in fs.args.iter().zip(args) {
            if dir != Dir::Output {
                ins.push((v, self.expr(f, a)?));
            }
        }
        for (v, x) in ins {
            self.store_var(v, x, loc)?;
        }
        self.inline.push(name.to_string());
        self.stmt(Some(name), fs.body)?;
        self.inline.pop();
        for (&(dir, v), a) in fs.args.iter().zip(args) {
            if dir == Dir::Input {
                continue;
            }
            let ExprKind::Ident(n) = &a.kind else {
                return Err(dec(
                    "va:output_arg",
                    a.loc,
                    "output argument must be a variable",
                ));
            };
            let Sym::Var(cv) = self.s.lookup(f, n) else {
                return Err(dec(
                    "va:output_arg",
                    a.loc,
                    "output argument must be a variable",
                ));
            };
            let x = self.load_var(v);
            self.store_var(cv, x, loc)?;
        }
        Ok(self.load_var(fs.ret))
    }

    fn syscall(
        &mut self,
        f: Option<&'a str>,
        name: &'a str,
        args: &'a [Expr],
        e: &'a Expr,
    ) -> VaResult<Ev> {
        let loc = e.loc;
        fn real(_: &mut Lw<'_, '_>, v: Val) -> VaResult<Ev> {
            Ok(Lw::ev(Lw::plain(v, Ty::Real)))
        }
        match name {
            "$temperature" => {
                let v = self.emit(Op::Env(Env::Temperature), Ty::Real);
                real(self, v)
            }
            "$abstime" => {
                let v = self.emit(Op::Env(Env::Abstime), Ty::Real);
                real(self, v)
            }
            "$mfactor" => {
                let v = self.emit(Op::Env(Env::Mfactor), Ty::Real);
                real(self, v)
            }
            "$vt" => {
                let t = match args.first() {
                    Some(a) => {
                        let x = self.expr(f, a)?;
                        if x.q.is_some() {
                            return Err(nonlin(loc));
                        }
                        self.real(x.r, loc)?.v
                    }
                    None => self.emit(Op::Env(Env::Temperature), Ty::Real),
                };
                let k = self.cr(VT_K);
                let kt = self.bin(BinF::MulR, k, t);
                let q = self.cr(VT_Q);
                let v = self.bin(BinF::DivR, kt, q);
                real(self, v)
            }
            "$simparam" => {
                let Some(ExprKind::Str(n)) = args.first().map(|a| &a.kind) else {
                    return Err(dec(
                        "va:simparam",
                        loc,
                        "$simparam needs a string literal name",
                    ));
                };
                let id = self.s.intern(n);
                let def = match args.get(1) {
                    Some(a) => {
                        let x = self.expr(f, a)?;
                        Some(self.real(x.r, loc)?.v)
                    }
                    None => None,
                };
                let v = self.emit(Op::SimParam(id, def), Ty::Real);
                real(self, v)
            }
            "$param_given" => {
                let Some(ExprKind::Ident(n)) = args.first().map(|a| &a.kind) else {
                    return Err(dec(
                        "va:param_given",
                        loc,
                        "$param_given needs a parameter name",
                    ));
                };
                let Some(&p) = self.s.params.get(n) else {
                    return Err(dec(
                        "va:param_given",
                        loc,
                        format!("{n} is not a parameter"),
                    ));
                };
                Ok(Self::ev(Self::plain(
                    self.emit(Op::ParamGiven(p), Ty::Int),
                    Ty::Int,
                )))
            }
            "$port_connected" => {
                let Some(ExprKind::Ident(n)) = args.first().map(|a| &a.kind) else {
                    return Err(dec(
                        "va:port_connected",
                        loc,
                        "$port_connected needs a port name",
                    ));
                };
                let Some(p) = self.s.m.ports.iter().position(|x| x == n) else {
                    return Err(dec("va:port_connected", loc, format!("{n} is not a port")));
                };
                Ok(Self::ev(Self::plain(
                    self.emit(Op::PortConnected(p as u32), Ty::Int),
                    Ty::Int,
                )))
            }
            "$limit" => {
                let Some(a0) = args.first() else {
                    return Err(dec("va:arity", loc, "$limit needs an argument"));
                };
                let x = self.expr(f, a0)?;
                if x.q.is_some() {
                    return Err(nonlin(loc));
                }
                let input = self.real(x.r, loc)?;
                if self.mode != Mode::Eval {
                    return Ok(Self::ev(input));
                }
                let site = *self
                    .s
                    .limit_sites
                    .get(&(e as *const Expr as usize))
                    .ok_or_else(|| dec("va:internal", loc, "$limit site not registered"))?;
                let mut lim_args = Vec::new();
                for a in args.iter().skip(2) {
                    let y = self.expr(f, a)?;
                    if y.q.is_some() {
                        return Err(nonlin(loc));
                    }
                    lim_args.push(self.real(y.r, loc)?.v);
                }
                let func = self.s.limits[site as usize].func;
                let want = match func {
                    LimitFn::Pnjlim => 2,
                    LimitFn::Fetlim => 1,
                    LimitFn::None => 0,
                };
                if lim_args.len() != want {
                    return Err(dec(
                        "va:arity",
                        loc,
                        "wrong number of $limit function arguments",
                    ));
                }
                let lv = self.emit(
                    Op::Limit {
                        site,
                        func,
                        input: input.v,
                        args: lim_args,
                    },
                    Ty::Real,
                );
                let (si, so) = self.s.lim_slots[site as usize];
                self.emit0(Op::Store(si, input.v));
                self.emit0(Op::Store(so, lv));
                let mut d = input.d.clone();
                let col = self.s.n_nodes + site;
                d.insert(col, self.cr(1.0));
                Ok(Self::ev(D {
                    v: lv,
                    ty: Ty::Real,
                    d,
                }))
            }
            n if is_math(n) => self.math_call(f, math_name(n), args, loc),
            _ => Err(dec(
                format!("va:op:{name}"),
                loc,
                format!("system function {name} is not supported"),
            )),
        }
    }

    // ----- statements

    fn stmt(&mut self, f: Option<&'a str>, s: &'a Stmt) -> VaResult<()> {
        let loc = s.loc;
        match &s.kind {
            StmtKind::Block { vars, stmts, .. } => {
                for v in vars {
                    if let Some(init) = &v.init {
                        let x = self.expr(f, init)?;
                        if let Sym::Var(i) = self.s.lookup(f, &v.name) {
                            self.store_var(i, x, v.loc)?;
                        }
                    }
                }
                for x in stmts {
                    self.stmt(f, x)?;
                }
            }
            StmtKind::Assign { lhs, rhs } => {
                let x = self.expr(f, rhs)?;
                let Sym::Var(v) = self.s.lookup(f, lhs) else {
                    return Err(dec(
                        "va:assign_target",
                        loc,
                        format!("{lhs} is not a variable"),
                    ));
                };
                self.store_var(v, x, loc)?;
            }
            StmtKind::Contrib { lhs, rhs } => self.contrib(f, lhs, rhs, loc)?,
            StmtKind::If { cond, then, els } => {
                let c = self.expr(f, cond)?;
                let c = self.truth(c, loc)?;
                let dynm = self.mode == Mode::Collapse && self.s.info(f, cond)?.dynm;
                let saved = self.ctrl_dyn;
                self.ctrl_dyn |= dynm;
                let (tn, _) = self.region(|x| x.stmt(f, then))?;
                let (en, _) = self.region(|x| match els {
                    Some(e) => x.stmt(f, e),
                    None => Ok(()),
                })?;
                self.ctrl_dyn = saved;
                self.push_node(Node::If {
                    cond: c,
                    then: tn,
                    els: en,
                });
            }
            StmtKind::Case { scrut, items } => {
                let sx = self.expr(f, scrut)?;
                if sx.q.is_some() {
                    return Err(nonlin(loc));
                }
                let mut dynm = false;
                if self.mode == Mode::Collapse {
                    dynm = self.s.info(f, scrut)?.dynm;
                    for (labels, _) in items {
                        for l in labels {
                            dynm |= self.s.info(f, l)?.dynm;
                        }
                    }
                }
                let saved = self.ctrl_dyn;
                self.ctrl_dyn |= dynm;
                let default = items.iter().find(|(l, _)| l.is_empty()).map(|(_, st)| st);
                let labeled: Vec<&'a (Vec<Expr>, Stmt)> =
                    items.iter().filter(|(l, _)| !l.is_empty()).collect();
                self.case_chain(f, &sx.r, &labeled, default, loc)?;
                self.ctrl_dyn = saved;
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.stmt(f, init)?;
                self.lower_loop(f, cond, |x| {
                    x.stmt(f, body)?;
                    x.stmt(f, step)
                })?;
            }
            StmtKind::While { cond, body } => self.lower_loop(f, cond, |x| x.stmt(f, body))?,
            StmtKind::Repeat { count, body } => {
                let n = self.expr(f, count)?;
                let n = self.int(n.r, loc)?;
                let i = self.temp(Ty::Int, Info::default());
                let islot = self.s.vars[i].slot;
                let z = self.emit(Op::ConstI(0), Ty::Int);
                self.emit0(Op::Store(islot, z));
                let dynm = self.mode == Mode::Collapse && self.s.info(f, count)?.dynm;
                let saved = self.ctrl_dyn;
                self.ctrl_dyn |= dynm;
                self.in_loop += 1;
                let (pre, c) = self.region(|x| {
                    let iv = x.emit(Op::Load(islot), Ty::Int);
                    Ok(x.bin(BinF::LtI, iv, n))
                })?;
                let (bn, _) = self.region(|x| {
                    x.stmt(f, body)?;
                    let iv = x.emit(Op::Load(islot), Ty::Int);
                    let o = x.emit(Op::ConstI(1), Ty::Int);
                    let nx = x.bin(BinF::AddI, iv, o);
                    x.emit0(Op::Store(islot, nx));
                    Ok(())
                })?;
                self.in_loop -= 1;
                self.ctrl_dyn = saved;
                self.push_node(Node::Loop {
                    pre,
                    cond: c,
                    body: bn,
                });
            }
            StmtKind::Event { name, args, body } => match name.as_str() {
                "initial_step" | "final_step" => {
                    let last = name == "final_step";
                    let env = if last {
                        Env::FinalStep
                    } else {
                        Env::InitialStep
                    };
                    let mut c = self.emit(Op::Env(env), Ty::Int);
                    // the analysis list (LRM 5.10.2): only in the named analyses
                    if !args.is_empty() {
                        let mut ids = Vec::new();
                        for a in args {
                            let ExprKind::Str(n) = &a.kind else {
                                return Err(dec(
                                    "va:event:args",
                                    a.loc,
                                    format!("@({name}) takes analysis names (strings)"),
                                ));
                            };
                            ids.push(self.s.intern(n));
                        }
                        let on = self.emit(Op::Analysis(ids), Ty::Int);
                        c = self.bin(BinF::AndI, c, on);
                    }
                    let saved = (self.ctrl_dyn, self.in_final);
                    self.ctrl_dyn |= self.mode == Mode::Collapse;
                    self.in_final |= last;
                    let (tn, _) = self.region(|x| x.stmt(f, body))?;
                    (self.ctrl_dyn, self.in_final) = saved;
                    self.push_node(Node::If {
                        cond: c,
                        then: tn,
                        els: Vec::new(),
                    });
                }
                "initial_model" | "initial_instance" => self.stmt(f, body)?,
                _ => {
                    return Err(dec(
                        format!("va:event:{name}"),
                        loc,
                        format!("event @({name}) is not supported"),
                    ));
                }
            },
            // output, file and stop tasks at the last point cannot change a result
            StmtKind::SysTask { .. } if self.in_final => {}
            StmtKind::SysTask { name, args } => match name.as_str() {
                "$strobe" | "$display" | "$write" | "$monitor" | "$debug" | "$warning"
                | "$info" => {}
                "$discontinuity" => {
                    if self.mode == Mode::Eval {
                        self.emit0(Op::Discontinuity);
                    }
                }
                "$bound_step" => {
                    if self.mode == Mode::Eval {
                        let Some(a) = args.first() else {
                            return Err(dec("va:arity", loc, "$bound_step needs an argument"));
                        };
                        let x = self.expr(f, a)?;
                        let x = self.real(x.r, loc)?;
                        self.emit0(Op::BoundStep(x.v));
                    }
                }
                "$error" | "$fatal" | "$finish" | "$stop" => {
                    if self.mode != Mode::Collapse {
                        let msg = match args.first().map(|a| &a.kind) {
                            Some(ExprKind::Str(s)) => format!("{name}: {s}"),
                            _ => name.clone(),
                        };
                        let id = self.s.intern(&msg);
                        self.emit0(Op::Fail(id));
                    }
                }
                _ => {
                    return Err(dec(
                        format!("va:task:{name}"),
                        loc,
                        format!("system task {name} is not supported"),
                    ));
                }
            },
            StmtKind::Empty => {}
        }
        Ok(())
    }

    fn lower_loop(
        &mut self,
        f: Option<&'a str>,
        cond: &'a Expr,
        body: impl FnOnce(&mut Self) -> VaResult<()>,
    ) -> VaResult<()> {
        let loc = cond.loc;
        let dynm = self.mode == Mode::Collapse && self.s.info(f, cond)?.dynm;
        let saved = self.ctrl_dyn;
        self.ctrl_dyn |= dynm;
        self.in_loop += 1;
        let (pre, c) = self.region(|x| {
            let c = x.expr(f, cond)?;
            x.truth(c, loc)
        })?;
        let (bn, _) = self.region(body)?;
        self.in_loop -= 1;
        self.ctrl_dyn = saved;
        self.push_node(Node::Loop {
            pre,
            cond: c,
            body: bn,
        });
        Ok(())
    }

    fn case_chain(
        &mut self,
        f: Option<&'a str>,
        scrut: &D,
        items: &[&'a (Vec<Expr>, Stmt)],
        default: Option<&'a Stmt>,
        loc: Loc,
    ) -> VaResult<()> {
        let Some((first, rest)) = items.split_first() else {
            if let Some(d) = default {
                self.stmt(f, d)?;
            }
            return Ok(());
        };
        let (labels, body) = (&first.0, &first.1);
        let mut m: Option<Val> = None;
        for l in labels {
            let x = self.expr(f, l)?;
            if x.q.is_some() {
                return Err(nonlin(loc));
            }
            let eq = if scrut.ty == Ty::Int && x.r.ty == Ty::Int {
                self.bin(BinF::EqI, scrut.v, x.r.v)
            } else if scrut.ty == Ty::Str || x.r.ty == Ty::Str {
                if scrut.ty != x.r.ty {
                    return Err(dec("va:type", loc, "case label type mismatch"));
                }
                self.bin(BinF::EqS, scrut.v, x.r.v)
            } else {
                let a = self.real(scrut.clone(), loc)?;
                let b = self.real(x.r, loc)?;
                self.bin(BinF::EqR, a.v, b.v)
            };
            m = Some(match m {
                Some(p) => self.bin(BinF::OrI, p, eq),
                None => eq,
            });
        }
        let c = m.expect("labels non-empty");
        let (tn, _) = self.region(|x| x.stmt(f, body))?;
        let (en, _) = self.region(|x| x.case_chain(f, scrut, rest, default, loc))?;
        self.push_node(Node::If {
            cond: c,
            then: tn,
            els: en,
        });
        Ok(())
    }

    fn contrib(
        &mut self,
        f: Option<&'a str>,
        lhs: &'a Expr,
        rhs: &'a Expr,
        loc: Loc,
    ) -> VaResult<()> {
        let ExprKind::Call { name, args } = &lhs.kind else {
            return Err(dec(
                "va:contrib_target",
                loc,
                "contribution target must be an access function",
            ));
        };
        let Some(&k) = self.s.access.get(name) else {
            return Err(dec(
                "va:contrib_target",
                loc,
                format!("{name} is not an access function"),
            ));
        };
        if f.is_some() {
            return Err(dec(
                "va:contrib_in_function",
                loc,
                "contribution inside an analog function",
            ));
        }
        let (key, mut a, mut b) = self.s.br_of(args, loc)?;
        if let Some(e) = self.s.brs.get(&key).copied().filter(|e| e.col.is_some()) {
            return self.contrib_row(f, k, e, rhs, loc);
        }
        if k == Access::Pot {
            if !lit_zero(rhs) {
                return Err(dec(
                    "va:potential_source",
                    loc,
                    "potential contributions other than V(a,b) <+ 0",
                ));
            }
            if self.mode == Mode::Collapse {
                if self.ctrl_dyn || self.in_loop > 0 {
                    return Err(dec(
                        "va:collapse_dynamic",
                        loc,
                        "V(a,b) <+ 0 under control flow that depends on unknowns, time or a loop",
                    ));
                }
                if a.is_none() {
                    std::mem::swap(&mut a, &mut b);
                }
                if let Some(an) = a {
                    if Some(an) != b {
                        let site = self.s.collapses.len() as u32;
                        self.s.collapses.push(CollapseSite { a: an, b });
                        self.emit0(Op::Collapse(site));
                    }
                }
            }
            return Ok(());
        }
        if self.mode != Mode::Eval {
            return Ok(());
        }
        if a == b {
            return Ok(());
        }
        let x = self.expr(f, rhs)?;
        let r = self.real(x.r, loc)?;
        self.acc_branch(a, b, &r, false);
        if let Some(q) = x.q {
            self.acc_branch(a, b, &q, true);
        }
        Ok(())
    }

    /// Contribution to a branch with a flow unknown `c`: the value goes into the branch row
    /// with a minus sign (row = V(a,b) - sum of potential contributions, or i - sum of flow
    /// contributions; [`Lw::branch_terms`] adds the first term). A switch branch that changes
    /// kind discards its retained value (LRM 5.6.1.3).
    fn contrib_row(
        &mut self,
        f: Option<&'a str>,
        k: Access,
        e: BrEnt,
        rhs: &'a Expr,
        loc: Loc,
    ) -> VaResult<()> {
        if self.mode != Mode::Eval {
            return Ok(());
        }
        let c = e.col.expect("flow unknown");
        let x = self.expr(f, rhs)?;
        let r = self.real(x.r, loc)?;
        if let Some(kv) = e.kind {
            let (code, other) = match k {
                Access::Pot => (KIND_POT, KIND_FLOW),
                Access::Flow => (KIND_FLOW, KIND_POT),
            };
            if e.pot_any && e.flow {
                let cur = self.emit(Op::Load(kv), Ty::Int);
                let o = self.emit(Op::ConstI(other), Ty::Int);
                let sw = self.bin(BinF::EqI, cur, o);
                let (then, _) = self.region(|x| {
                    x.emit0(Op::ClearRow(c));
                    Ok(())
                })?;
                self.push_node(Node::If {
                    cond: sw,
                    then,
                    els: Vec::new(),
                });
            }
            let cv = self.emit(Op::ConstI(code), Ty::Int);
            self.emit0(Op::Store(kv, cv));
        }
        self.acc_row(c, &r, false);
        if let Some(q) = x.q {
            self.acc_row(c, &q, true);
        }
        Ok(())
    }

    fn acc_row(&mut self, c: u32, x: &D, react: bool) {
        self.emit0(Op::AccSub(if react { Out::Q(c) } else { Out::F(c) }, x.v));
        for (&col, &dv) in &x.d {
            let o = if react {
                Out::JQ(c, col)
            } else {
                Out::JF(c, col)
            };
            self.emit0(Op::AccSub(o, dv));
        }
    }

    /// End of the evaluation: KCL terms of every flow unknown (the flow leaves `a` and enters
    /// `b`) and the first term of its branch row: `V(a) - V(b)` for a potential source in this
    /// evaluation and for a probe branch (zero potential), else the flow itself (a flow source,
    /// value 0 when nothing was contributed).
    fn branch_terms(&mut self) -> VaResult<()> {
        let ents: Vec<BrEnt> = self
            .s
            .brs
            .values()
            .copied()
            .filter(|e| e.col.is_some())
            .collect();
        for e in ents {
            let c = e.col.expect("flow unknown");
            let i = self.node_val(Some(c)).expect("flow unknown");
            let one = self.cr(1.0);
            if let Some(a) = e.a {
                self.emit0(Op::Acc(Out::F(a), i));
                self.emit0(Op::Acc(Out::JF(a, c), one));
            }
            if let Some(b) = e.b {
                self.emit0(Op::AccSub(Out::F(b), i));
                self.emit0(Op::AccSub(Out::JF(b, c), one));
            }
            let pot = |x: &mut Self| -> VaResult<()> {
                let va = x.node_val(e.a);
                let vb = x.node_val(e.b);
                let v = match (va, vb) {
                    (Some(p), Some(q)) => x.bin(BinF::SubR, p, q),
                    (Some(p), None) => p,
                    (None, Some(q)) => x.un(UnF::NegR, q),
                    (None, None) => x.cr(0.0),
                };
                x.emit0(Op::Acc(Out::F(c), v));
                if let Some(a) = e.a {
                    x.emit0(Op::Acc(Out::JF(c, a), one));
                }
                if let Some(b) = e.b {
                    x.emit0(Op::AccSub(Out::JF(c, b), one));
                }
                Ok(())
            };
            let flow = |x: &mut Self| -> VaResult<()> {
                x.emit0(Op::Acc(Out::F(c), i));
                x.emit0(Op::Acc(Out::JF(c, c), one));
                Ok(())
            };
            if !e.pot_any && !e.flow {
                pot(self)?;
            } else if let Some(kv) = e.kind {
                let k = self.emit(Op::Load(kv), Ty::Int);
                let two = self.emit(Op::ConstI(KIND_POT), Ty::Int);
                let is_pot = self.bin(BinF::EqI, k, two);
                let (then, _) = self.region(pot)?;
                let (els, _) = self.region(flow)?;
                self.push_node(Node::If {
                    cond: is_pot,
                    then,
                    els,
                });
            } else {
                flow(self)?;
            }
        }
        Ok(())
    }

    fn acc_branch(&mut self, a: Option<u32>, b: Option<u32>, x: &D, react: bool) {
        for (n, sub) in [(a, false), (b, true)] {
            let Some(n) = n else { continue };
            let mk = |o: Out, v: Val| if sub { Op::AccSub(o, v) } else { Op::Acc(o, v) };
            self.emit0(mk(if react { Out::Q(n) } else { Out::F(n) }, x.v));
            for (&c, &dv) in &x.d {
                self.emit0(mk(if react { Out::JQ(n, c) } else { Out::JF(n, c) }, dv));
            }
        }
    }
}

/// Lower module `name` (default: the last module of the file).
pub fn lower(file: &ast::SourceFile, name: Option<&str>) -> VaResult<ir::Module> {
    let m = match name {
        Some(n) => file.modules.iter().find(|m| m.name == n).ok_or_else(|| {
            dec(
                "va:no_module",
                Loc::default(),
                format!("module {n} not found"),
            )
        })?,
        None => file
            .modules
            .last()
            .ok_or_else(|| dec("va:no_module", Loc::default(), "no module in the file"))?,
    };
    match lower_module(file, m) {
        // second derivatives: forward-mode tangents of the ddx() arguments as variables
        // ([`ddx2`]), then the ordinary lowering differentiates them once more
        Err(d) if d.key == "va:ddx_jacobian" => {
            // a pass leaves the ddx() calls whose arguments depend on other ddx() results;
            // when the passes stop with a ddx() result still reaching a contribution, the
            // decline names why its tangent could not be formed
            // reused temporaries renamed apart first: the dependency analysis is
            // flow-insensitive ([`webs`])
            let (split, _) = webs::split(m);
            let (mut cur, mut n, mut why) = ddx2::transform(file, &split)?;
            for _ in 0..4 {
                if n == 0 {
                    break;
                }
                match lower_module(file, &cur) {
                    Err(d) if d.key == "va:ddx_jacobian" => {
                        let (next, n2, w2) = ddx2::transform(file, &cur)?;
                        (cur, n, why) = (next, n2, w2);
                    }
                    r => return r,
                }
            }
            Err(why.unwrap_or(d))
        }
        r => r,
    }
}

/// Sema of `m` after the prepass (scan, dependency fixpoint, flow unknowns).
fn prepare<'a>(
    file: &'a ast::SourceFile,
    m: &'a ast::Module,
    allow_ddx: bool,
) -> VaResult<Sema<'a>> {
    let mut s = Sema::new(file, m)?;
    s.allow_ddx = allow_ddx;
    for st in &m.analog {
        s.scan_stmt(st)?;
    }
    // prepass fixpoint (twice: the first finds `V(a,b) <+ 0` under unknown-dependent
    // control, which makes the branch a switch branch with a flow unknown; the second runs
    // with the final columns)
    let infos: Vec<Info> = s.vars.iter().map(|v| v.info).collect();
    s.fixpoint()?;
    for (v, i) in s.vars.iter_mut().zip(infos) {
        v.info = i;
    }
    s.assign_flow_unknowns()?;
    s.fixpoint()?;
    Ok(s)
}

fn lower_module<'a>(file: &'a ast::SourceFile, m: &'a ast::Module) -> VaResult<ir::Module> {
    let mut s = prepare(file, m, false)?;
    for v in 0..s.vars.len() {
        s.alloc_slots(v);
    }
    for site in 0..s.limits.len() {
        let i = s.new_slot(format!("$limit{site}.in"), Ty::Real, false, None);
        let o = s.new_slot(format!("$limit{site}.out"), Ty::Real, false, None);
        s.lim_slots.push((i, o));
    }
    // parameter resolution
    let param_init = {
        let mut lw = Lw::new(&mut s, Mode::ParamInit);
        for (i, p) in m.params.iter().enumerate() {
            let i = i as u32;
            lw.cur_param = Some(i);
            let ty = lw.s.param_ty[i as usize];
            let (set, _) = lw.region(|x| {
                let v = x.expr(None, &p.default)?;
                let v = match ty {
                    Ty::Int => x.int(v.r, p.loc)?,
                    Ty::Real => x.real(v.r, p.loc)?.v,
                    Ty::Str => {
                        if v.r.ty != Ty::Str {
                            return Err(dec(
                                "va:type",
                                p.loc,
                                "string parameter with a numeric default",
                            ));
                        }
                        v.r.v
                    }
                };
                x.emit0(Op::SetParam(i, v));
                Ok(())
            })?;
            if p.local {
                for n in set {
                    lw.push_node(n);
                }
            } else {
                let g = lw.emit(Op::ParamGiven(i), Ty::Int);
                let ng = lw.un(UnF::Not, g);
                lw.push_node(Node::If {
                    cond: ng,
                    then: set,
                    els: Vec::new(),
                });
            }
            if !p.ranges.is_empty() && ty != Ty::Str {
                lw.cur_param = Some(i + 1);
                let viol = range_violation(&mut lw, p, i, ty)?;
                let id = lw.s.intern(&format!("parameter {} out of range", p.name));
                let (then, _) = lw.region(|x| {
                    x.emit0(Op::Fail(id));
                    Ok(())
                })?;
                lw.push_node(Node::If {
                    cond: viol,
                    then,
                    els: Vec::new(),
                });
            }
        }
        lw.finish()
    };
    // variable initializers
    let var_init = {
        let mut lw = Lw::new(&mut s, Mode::VarInit);
        for v in 0..lw.s.vars.len() {
            if let Some(init) = lw.s.vars[v].init {
                let x = lw.expr(None, init)?;
                lw.store_var(v, x, init.loc)?;
            }
        }
        lw.finish()
    };
    // evaluation
    let eval = {
        let mut lw = Lw::new(&mut s, Mode::Eval);
        let slots = lw.s.lim_slots.clone();
        for (i, o) in slots {
            let z = lw.cr(0.0);
            lw.emit0(Op::Store(i, z));
            lw.emit0(Op::Store(o, z));
        }
        let kinds: Vec<VarId> = lw.s.brs.values().filter_map(|e| e.kind).collect();
        for kv in kinds {
            let z = lw.emit(Op::ConstI(0), Ty::Int);
            lw.emit0(Op::Store(kv, z));
        }
        for st in &m.analog {
            lw.stmt(None, st)?;
        }
        lw.branch_terms()?;
        // Newton-consistent $limit correction
        let n_nodes = lw.s.n_nodes;
        let slots = lw.s.lim_slots.clone();
        for (site, (i, o)) in slots.into_iter().enumerate() {
            let col = n_nodes + site as u32;
            let jac: Vec<Out> =
                lw.s.outs
                    .iter()
                    .copied()
                    .filter(|o| matches!(o, Out::JF(_, c) | Out::JQ(_, c) if *c == col))
                    .collect();
            if jac.is_empty() {
                continue;
            }
            let vi = lw.emit(Op::Load(i), Ty::Real);
            let vo = lw.emit(Op::Load(o), Ty::Real);
            let diff = lw.bin(BinF::SubR, vi, vo);
            for j in jac {
                let t = lw.emit(Op::AccRead(j), Ty::Real);
                let corr = lw.bin(BinF::MulR, t, diff);
                let row = match j {
                    Out::JF(r, _) => Out::F(r),
                    Out::JQ(r, _) => Out::Q(r),
                    _ => unreachable!(),
                };
                lw.emit0(Op::Acc(row, corr));
            }
        }
        lw.finish()
    };
    // collapse decision
    let collapse = {
        let mut lw = Lw::new(&mut s, Mode::Collapse);
        for st in &m.analog {
            lw.stmt(None, st)?;
        }
        lw.finish()
    };
    let params = m
        .params
        .iter()
        .enumerate()
        .map(|(i, p)| ParamInfo {
            name: p.name.clone(),
            ty: s.param_ty[i],
            desc: attr_str(&p.attrs, "desc"),
            units: attr_str(&p.attrs, "units"),
            instance: attr_str(&p.attrs, "type").as_deref() == Some("instance"),
            local: p.local,
        })
        .collect();
    let mut aliases = Vec::new();
    for (al, target, loc) in &m.aliases {
        let Some(&p) = s.params.get(target) else {
            return Err(dec(
                "va:alias",
                *loc,
                format!("aliasparam target {target} is not a parameter"),
            ));
        };
        aliases.push((al.clone(), p));
    }
    let ports = m
        .ports
        .iter()
        .map(|p| s.nodes[p].expect("ports are never ground"))
        .collect();
    Ok(ir::Module {
        name: m.name.clone(),
        ports,
        nodes: s.node_info,
        params,
        vars: s.var_info,
        strings: s.strings,
        param_init,
        aliases,
        var_init,
        collapse,
        eval,
        outs: s.outs.into_iter().collect(),
        limits: s.limits,
        collapses: s.collapses,
        noise: Vec::new(),
    })
}

/// Int 1 if parameter `i` violates its `from`/`exclude` ranges (LRM 3.4.2: inside at least one
/// `from` range when any is given, and outside every `exclude`).
fn range_violation<'s, 'a>(
    lw: &mut Lw<'s, 'a>,
    p: &'a ast::ParamDecl,
    i: u32,
    ty: Ty,
) -> VaResult<Val> {
    let pv = lw.emit(Op::Param(i), ty);
    let pv = lw.real(Lw::plain(pv, ty), p.loc)?.v;
    let mut in_from: Option<Val> = None;
    let mut excl: Option<Val> = None;
    let or = |lw: &mut Lw<'_, '_>, acc: Option<Val>, v: Val| match acc {
        Some(a) => lw.bin(BinF::OrI, a, v),
        None => v,
    };
    for r in &p.ranges {
        let inside = match &r.kind {
            ast::RangeKind::Value(e) => {
                let x = lw.expr(None, e)?;
                let x = lw.real(x.r, p.loc)?;
                lw.bin(BinF::EqR, pv, x.v)
            }
            ast::RangeKind::Interval {
                lo,
                lo_incl,
                hi,
                hi_incl,
            } => {
                let mut c: Option<Val> = None;
                if let Some(e) = lo {
                    let x = lw.expr(None, e)?;
                    let x = lw.real(x.r, p.loc)?;
                    let t = lw.bin(if *lo_incl { BinF::GeR } else { BinF::GtR }, pv, x.v);
                    c = Some(t);
                }
                if let Some(e) = hi {
                    let x = lw.expr(None, e)?;
                    let x = lw.real(x.r, p.loc)?;
                    let t = lw.bin(if *hi_incl { BinF::LeR } else { BinF::LtR }, pv, x.v);
                    c = Some(match c {
                        Some(a) => lw.bin(BinF::AndI, a, t),
                        None => t,
                    });
                }
                match c {
                    Some(c) => c,
                    None => lw.emit(Op::ConstI(1), Ty::Int),
                }
            }
        };
        if r.exclude {
            excl = Some(or(lw, excl, inside));
        } else {
            in_from = Some(or(lw, in_from, inside));
        }
    }
    let mut viol = match in_from {
        Some(v) => lw.un(UnF::Not, v),
        None => lw.emit(Op::ConstI(0), Ty::Int),
    };
    if let Some(e) = excl {
        viol = lw.bin(BinF::OrI, viol, e);
    }
    Ok(viol)
}
