//! Web splitting before the `ddx2` transform.
//!
//! The lowering's dependency analysis is flow-insensitive: a variable carries the union of
//! what all its assignments depend on. Compact models reuse temporaries (an operating-point
//! block assigns `ddx()` results to a variable that also holds an intermediate of the
//! current computation), which makes a `ddx()` argument look like it depends on a `ddx()`
//! result (`va:ddx_nested`) although no value flows that way.
//!
//! This pass renames such reuses apart. Reaching definitions on the structured analog block
//! connect every use to the assignments that can reach it; uses and definitions linked that
//! way form a web. Every web of a variable becomes its own variable, except the web that
//! holds the value at the start of the analog block (initializer or the previous evaluation)
//! or at its end (operating-point output, next evaluation): that web keeps the original name
//! and declaration. A renamed web is assigned on every path before each of its uses, so the
//! rename does not change any computed value (exact).
//!
//! Conservative points: an output argument of an analog function call does not kill earlier
//! definitions; loops iterate to a fixpoint; a variable passed as a bare argument to a system
//! function that may write it (`$random`, `$rdist_*`, `$dist_*`, `$*scanf`) is not renamed.

use std::collections::{BTreeMap, HashMap};

use crate::ast::{self, Dir, Expr, ExprKind, Stmt, StmtKind};

/// Name of web `w` of variable `name` (not a Verilog-A identifier, so it cannot clash).
fn wname(name: &str, w: usize) -> String {
    format!("{name}'w{w}")
}

/// Per variable: the definitions that may reach this point (sorted, deduplicated).
type State = Vec<Vec<u32>>;

fn join(a: &mut State, b: &State) {
    for (x, y) in a.iter_mut().zip(b) {
        if y.iter().any(|d| x.binary_search(d).is_err()) {
            x.extend_from_slice(y);
            x.sort_unstable();
            x.dedup();
        }
    }
}

fn addr<T>(x: &T) -> usize {
    std::ptr::from_ref(x) as usize
}

fn writes_args(sys: &str) -> bool {
    sys.contains("random") || sys.contains("dist_") || sys.contains("scanf")
}

struct Rd<'m> {
    /// candidate variables (real and integer, module level and named-block level)
    vars: BTreeMap<&'m str, u32>,
    var_ty: Vec<ast::Ty>,
    funcs: HashMap<&'m str, &'m ast::Function>,
    /// definition id -> variable; ids `0..n` are the entry definitions
    def_var: Vec<u32>,
    /// output argument address / assignment statement address | 1 (a statement may share
    /// its address with its right-hand side) -> definition id
    defs: HashMap<usize, u32>,
    /// identifier use address -> (variable, reaching definitions)
    uses: HashMap<usize, (u32, Vec<u32>)>,
}

impl<'m> Rd<'m> {
    fn def(&mut self, key: usize, v: u32) -> u32 {
        if let Some(&d) = self.defs.get(&key) {
            return d;
        }
        let d = self.def_var.len() as u32;
        self.def_var.push(v);
        self.defs.insert(key, d);
        d
    }

    fn use_(&mut self, e: &Expr, v: u32, st: &State) {
        let u = self.uses.entry(addr(e)).or_insert_with(|| (v, Vec::new()));
        let s = &st[v as usize];
        if s.iter().any(|d| u.1.binary_search(d).is_err()) {
            u.1.extend_from_slice(s);
            u.1.sort_unstable();
            u.1.dedup();
        }
    }

    fn var(&self, n: &str) -> Option<u32> {
        self.vars.get(n).copied()
    }

    fn expr(&mut self, e: &'m Expr, st: &mut State) {
        match &e.kind {
            ExprKind::Int(_) | ExprKind::Real(_) | ExprKind::Str(_) | ExprKind::PortRef(_) => {}
            ExprKind::Ident(n) => {
                if let Some(v) = self.var(n) {
                    self.use_(e, v, st);
                }
            }
            ExprKind::Call { name, args } => {
                let f = self.funcs.get(name.as_str()).copied();
                let mut outs = Vec::new();
                for (i, a) in args.iter().enumerate() {
                    let dir = f.and_then(|f| f.args.get(i)).map(|&(d, _)| d);
                    if let (Some(Dir::Output | Dir::Inout), ExprKind::Ident(n)) = (dir, &a.kind) {
                        if let Some(v) = self.var(n) {
                            if dir == Some(Dir::Inout) {
                                self.use_(a, v, st);
                            }
                            outs.push((a, v));
                            continue;
                        }
                    }
                    self.expr(a, st);
                }
                // written inside the function: a definition that does not kill (it may be
                // conditional); an inout argument's use and definition share one name
                for (a, v) in outs {
                    let d = self.def(addr(a), v);
                    let s = &mut st[v as usize];
                    if let Err(p) = s.binary_search(&d) {
                        s.insert(p, d);
                    }
                    if let Some(u) = self.uses.get_mut(&addr(a)) {
                        if let Err(p) = u.1.binary_search(&d) {
                            u.1.insert(p, d);
                        }
                    }
                }
            }
            ExprKind::SysCall { args, .. } => {
                for a in args {
                    self.expr(a, st);
                }
            }
            ExprKind::Unary(_, a) => self.expr(a, st),
            ExprKind::Binary(_, a, b) => {
                self.expr(a, st);
                self.expr(b, st);
            }
            ExprKind::Cond(c, a, b) => {
                self.expr(c, st);
                let mut s2 = st.clone();
                self.expr(a, st);
                self.expr(b, &mut s2);
                join(st, &s2);
            }
        }
    }

    fn stmt(&mut self, s: &'m Stmt, st: &mut State) {
        match &s.kind {
            StmtKind::Block { stmts, .. } => {
                for x in stmts {
                    self.stmt(x, st);
                }
            }
            StmtKind::Assign { lhs, rhs } => {
                self.expr(rhs, st);
                if let Some(v) = self.var(lhs) {
                    let d = self.def(addr(s) | 1, v);
                    st[v as usize] = vec![d];
                }
            }
            StmtKind::Contrib { lhs, rhs } => {
                self.expr(lhs, st);
                self.expr(rhs, st);
            }
            StmtKind::If { cond, then, els } => {
                self.expr(cond, st);
                let mut s2 = st.clone();
                self.stmt(then, st);
                if let Some(e) = els {
                    self.stmt(e, &mut s2);
                }
                join(st, &s2);
            }
            StmtKind::Case { scrut, items } => {
                self.expr(scrut, st);
                // labels are evaluated in order until one matches; every item may run, and
                // no item may run (no default): join everything with the entry state
                let mut acc = st.clone();
                let mut lab = st.clone();
                for (labels, body) in items {
                    for l in labels {
                        self.expr(l, &mut lab);
                    }
                    let mut b = lab.clone();
                    self.stmt(body, &mut b);
                    join(&mut acc, &b);
                }
                join(&mut acc, &lab);
                *st = acc;
            }
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => {
                self.stmt(init, st);
                self.repeat(st, Some(cond), body, Some(step));
            }
            StmtKind::While { cond, body } => self.repeat(st, Some(cond), body, None),
            StmtKind::Repeat { count, body } => {
                self.expr(count, st);
                self.repeat(st, None, body, None);
            }
            StmtKind::Event { args, body, .. } => {
                for a in args {
                    self.expr(a, st);
                }
                let mut b = st.clone();
                self.stmt(body, &mut b);
                join(st, &b);
            }
            StmtKind::SysTask { args, .. } => {
                for a in args {
                    self.expr(a, st);
                }
            }
            StmtKind::Empty => {}
        }
    }

    /// Loop to the fixpoint of the head state; `st` becomes the exit state (after the
    /// condition that ends the loop).
    fn repeat(
        &mut self,
        st: &mut State,
        cond: Option<&'m Expr>,
        body: &'m Stmt,
        step: Option<&'m Stmt>,
    ) {
        let mut head = st.clone();
        loop {
            let mut c = head.clone();
            if let Some(e) = cond {
                self.expr(e, &mut c);
            }
            let mut b = c.clone();
            self.stmt(body, &mut b);
            if let Some(x) = step {
                self.stmt(x, &mut b);
            }
            let mut next = head.clone();
            join(&mut next, &b);
            if next == head {
                *st = c;
                return;
            }
            head = next;
        }
    }
}

struct Uf(Vec<u32>);

impl Uf {
    fn find(&mut self, x: u32) -> u32 {
        let p = self.0[x as usize];
        if p == x {
            return x;
        }
        let r = self.find(p);
        self.0[x as usize] = r;
        r
    }

    fn union(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            // the smaller id is the root, so an entry definition roots its web
            let (lo, hi) = (a.min(b), a.max(b));
            self.0[hi as usize] = lo;
        }
    }
}

struct Rw {
    /// use or output argument address / assignment address | 1 -> new name
    names: HashMap<usize, String>,
    /// assignment address | 1 -> variable that also stores the assigned value
    stores: HashMap<usize, String>,
}

impl Rw {
    fn expr(&self, e: &Expr) -> Expr {
        let kind = match &e.kind {
            ExprKind::Ident(n) => ExprKind::Ident(
                self.names
                    .get(&addr(e))
                    .cloned()
                    .unwrap_or_else(|| n.clone()),
            ),
            ExprKind::Int(_) | ExprKind::Real(_) | ExprKind::Str(_) | ExprKind::PortRef(_) => {
                e.kind.clone()
            }
            ExprKind::Call { name, args } => ExprKind::Call {
                name: name.clone(),
                args: args.iter().map(|a| self.expr(a)).collect(),
            },
            ExprKind::SysCall { name, args } => ExprKind::SysCall {
                name: name.clone(),
                args: args.iter().map(|a| self.expr(a)).collect(),
            },
            ExprKind::Unary(op, a) => ExprKind::Unary(*op, Box::new(self.expr(a))),
            ExprKind::Binary(op, a, b) => {
                ExprKind::Binary(*op, Box::new(self.expr(a)), Box::new(self.expr(b)))
            }
            ExprKind::Cond(c, a, b) => ExprKind::Cond(
                Box::new(self.expr(c)),
                Box::new(self.expr(a)),
                Box::new(self.expr(b)),
            ),
        };
        Expr { kind, loc: e.loc }
    }

    fn stmt(&self, s: &Stmt) -> Stmt {
        let b = |x: &Stmt| Box::new(self.stmt(x));
        let kind = match &s.kind {
            StmtKind::Block { name, vars, stmts } => StmtKind::Block {
                name: name.clone(),
                vars: vars.clone(),
                stmts: stmts.iter().map(|x| self.stmt(x)).collect(),
            },
            StmtKind::Assign { lhs, rhs } => {
                let key = addr(s) | 1;
                let lhs = self.names.get(&key).cloned().unwrap_or_else(|| lhs.clone());
                let a = StmtKind::Assign {
                    lhs: lhs.clone(),
                    rhs: self.expr(rhs),
                };
                match self.stores.get(&key) {
                    None => a,
                    Some(var) => {
                        // the value also goes to the stored variable
                        let st = |kind| Stmt { kind, loc: s.loc };
                        let rhs = Expr {
                            kind: ExprKind::Ident(lhs),
                            loc: s.loc,
                        };
                        let store = StmtKind::Assign {
                            lhs: var.clone(),
                            rhs,
                        };
                        StmtKind::Block {
                            name: None,
                            vars: Vec::new(),
                            stmts: vec![st(a), st(store)],
                        }
                    }
                }
            }
            StmtKind::Contrib { lhs, rhs } => StmtKind::Contrib {
                lhs: self.expr(lhs),
                rhs: self.expr(rhs),
            },
            StmtKind::If { cond, then, els } => StmtKind::If {
                cond: self.expr(cond),
                then: b(then),
                els: els.as_deref().map(b),
            },
            StmtKind::Case { scrut, items } => StmtKind::Case {
                scrut: self.expr(scrut),
                items: items
                    .iter()
                    .map(|(l, x)| (l.iter().map(|e| self.expr(e)).collect(), self.stmt(x)))
                    .collect(),
            },
            StmtKind::For {
                init,
                cond,
                step,
                body,
            } => StmtKind::For {
                init: b(init),
                cond: self.expr(cond),
                step: b(step),
                body: b(body),
            },
            StmtKind::While { cond, body } => StmtKind::While {
                cond: self.expr(cond),
                body: b(body),
            },
            StmtKind::Repeat { count, body } => StmtKind::Repeat {
                count: self.expr(count),
                body: b(body),
            },
            StmtKind::Event { name, args, body } => StmtKind::Event {
                name: name.clone(),
                args: args.iter().map(|a| self.expr(a)).collect(),
                body: b(body),
            },
            StmtKind::SysTask { name, args } => StmtKind::SysTask {
                name: name.clone(),
                args: args.iter().map(|a| self.expr(a)).collect(),
            },
            StmtKind::Empty => StmtKind::Empty,
        };
        Stmt { kind, loc: s.loc }
    }
}

fn block_vars<'m>(s: &'m Stmt, out: &mut Vec<&'m ast::VarDecl>) {
    match &s.kind {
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
        StmtKind::For {
            init, step, body, ..
        } => {
            block_vars(init, out);
            block_vars(step, out);
            block_vars(body, out);
        }
        StmtKind::While { body, .. }
        | StmtKind::Repeat { body, .. }
        | StmtKind::Event { body, .. } => block_vars(body, out),
        StmtKind::Assign { .. }
        | StmtKind::Contrib { .. }
        | StmtKind::SysTask { .. }
        | StmtKind::Empty => {}
    }
}

/// Bare identifier arguments of system functions that may write them.
fn written_by_sys(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::SysCall { name, args } => {
            for a in args {
                if let (true, ExprKind::Ident(n)) = (writes_args(name), &a.kind) {
                    out.push(n.clone());
                }
                written_by_sys(a, out);
            }
        }
        ExprKind::Call { args, .. } => args.iter().for_each(|a| written_by_sys(a, out)),
        ExprKind::Unary(_, a) => written_by_sys(a, out),
        ExprKind::Binary(_, a, b) => {
            written_by_sys(a, out);
            written_by_sys(b, out);
        }
        ExprKind::Cond(c, a, b) => {
            written_by_sys(c, out);
            written_by_sys(a, out);
            written_by_sys(b, out);
        }
        _ => {}
    }
}

fn stmt_exprs<'m>(s: &'m Stmt, out: &mut Vec<&'m Expr>) {
    match &s.kind {
        StmtKind::Block { stmts, .. } => stmts.iter().for_each(|x| stmt_exprs(x, out)),
        StmtKind::Assign { rhs, .. } => out.push(rhs),
        StmtKind::Contrib { lhs, rhs } => out.extend([lhs, rhs]),
        StmtKind::If { cond, then, els } => {
            out.push(cond);
            stmt_exprs(then, out);
            if let Some(e) = els {
                stmt_exprs(e, out);
            }
        }
        StmtKind::Case { scrut, items } => {
            out.push(scrut);
            for (l, x) in items {
                out.extend(l.iter());
                stmt_exprs(x, out);
            }
        }
        StmtKind::For {
            init,
            cond,
            step,
            body,
        } => {
            out.push(cond);
            stmt_exprs(init, out);
            stmt_exprs(step, out);
            stmt_exprs(body, out);
        }
        StmtKind::While { cond, body } | StmtKind::Repeat { count: cond, body } => {
            out.push(cond);
            stmt_exprs(body, out);
        }
        StmtKind::Event { args, body, .. } => {
            out.extend(args.iter());
            stmt_exprs(body, out);
        }
        StmtKind::SysTask { args, .. } => out.extend(args.iter()),
        StmtKind::Empty => {}
    }
}

/// `m` with each web of a reused variable renamed apart (see the module docs), and the
/// number of new variables.
pub(super) fn split(m: &ast::Module) -> (ast::Module, usize) {
    let mut decls: Vec<&ast::VarDecl> = m.vars.iter().collect();
    for s in &m.analog {
        block_vars(s, &mut decls);
    }
    let mut excluded = Vec::new();
    let mut exprs = Vec::new();
    for s in &m.analog {
        stmt_exprs(s, &mut exprs);
    }
    for e in exprs {
        written_by_sys(e, &mut excluded);
    }
    let mut rd = Rd {
        vars: BTreeMap::new(),
        var_ty: Vec::new(),
        funcs: m.functions.iter().map(|f| (f.name.as_str(), f)).collect(),
        def_var: Vec::new(),
        defs: HashMap::new(),
        uses: HashMap::new(),
    };
    for d in decls {
        if matches!(d.ty, ast::Ty::Real | ast::Ty::Integer)
            && !excluded.contains(&d.name)
            && !rd.vars.contains_key(d.name.as_str())
        {
            let v = rd.var_ty.len() as u32;
            rd.vars.insert(d.name.as_str(), v);
            rd.var_ty.push(d.ty);
        }
    }
    let n = rd.var_ty.len();
    if n == 0 {
        return (m.clone(), 0);
    }
    rd.def_var = (0..n as u32).collect();
    let mut st: State = (0..n as u32).map(|v| vec![v]).collect();
    for s in &m.analog {
        rd.stmt(s, &mut st);
    }
    // webs: a use joins the definitions reaching it
    let mut uf = Uf((0..rd.def_var.len() as u32).collect());
    for (_, ds) in rd.uses.values() {
        for w in ds.windows(2) {
            uf.union(w[0], w[1]);
        }
    }
    // The value at the end is the next evaluation's start value. A real variable whose
    // start value is read and whose end value can come from another web is split: every
    // assignment that reaches the end also stores its value to the variable (the last one
    // executed on the path is the end value), and the start web reads the stored value
    // through a value barrier (a value of the previous evaluation does not depend on this
    // one's unknowns). Otherwise (integers; start value unread; an output argument reaches
    // the end) the end joins the start, as one web.
    let stmt_def: HashMap<u32, usize> = rd
        .defs
        .iter()
        .filter(|(k, _)| *k & 1 == 1)
        .map(|(&k, &d)| (d, k))
        .collect();
    let mut entry_read = vec![false; n];
    for (v, ds) in rd.uses.values() {
        if uf.find(ds[0]) == uf.find(*v) {
            entry_read[*v as usize] = true;
        }
    }
    let mut barrier = vec![false; n];
    let mut stores: HashMap<usize, String> = HashMap::new();
    let names_by_var: Vec<&str> = {
        let mut v = vec![""; n];
        for (&name, &i) in &rd.vars {
            v[i as usize] = name;
        }
        v
    };
    for (v, ds) in st.iter().enumerate() {
        let v32 = v as u32;
        let ends: Vec<u32> = ds.iter().copied().filter(|&d| d != v32).collect();
        let split = rd.var_ty[v] == ast::Ty::Real
            && entry_read[v]
            && ends.iter().all(|d| stmt_def.contains_key(d))
            && ends.iter().any(|&d| uf.find(d) != uf.find(v32));
        if split {
            barrier[v] = true;
            for d in ends {
                stores.insert(stmt_def[&d], names_by_var[v].to_string());
            }
        } else {
            for &d in ds {
                uf.union(v32, d);
            }
        }
    }
    // web numbering per variable in definition order; the start web keeps the name unless
    // it reads through the barrier
    let mut web_name: HashMap<u32, String> = HashMap::new();
    let mut count = vec![0usize; n];
    let mut new_vars = Vec::new();
    for d in 0..rd.def_var.len() as u32 {
        let r = uf.find(d);
        if web_name.contains_key(&r) {
            continue;
        }
        let v = rd.def_var[r as usize] as usize;
        let name = if (r as usize) < n && !barrier[v] {
            names_by_var[v].to_string()
        } else {
            count[v] += 1;
            let w = wname(names_by_var[v], count[v]);
            new_vars.push((w.clone(), rd.var_ty[v]));
            w
        };
        web_name.insert(r, name);
    }
    if new_vars.is_empty() {
        return (m.clone(), 0);
    }
    let mut names = HashMap::new();
    for (&a, &d) in &rd.defs {
        let r = uf.find(d);
        names.insert(a, web_name[&r].clone());
    }
    for (&a, (_, ds)) in &rd.uses {
        let r = uf.find(ds[0]);
        names.insert(a, web_name[&r].clone());
    }
    let rw = Rw { names, stores };
    let mut m2 = m.clone();
    let mut analog = Vec::new();
    for (v, &b) in barrier.iter().enumerate() {
        if b {
            let arg = Expr {
                kind: ExprKind::Ident(names_by_var[v].to_string()),
                loc: m.loc,
            };
            let rhs = Expr {
                kind: ExprKind::Call {
                    name: super::STALE.to_string(),
                    args: vec![arg],
                },
                loc: m.loc,
            };
            analog.push(Stmt {
                kind: StmtKind::Assign {
                    lhs: web_name[&uf.find(v as u32)].clone(),
                    rhs,
                },
                loc: m.loc,
            });
        }
    }
    analog.extend(m.analog.iter().map(|s| rw.stmt(s)));
    m2.analog = analog;
    let k = new_vars.len();
    for (name, ty) in new_vars {
        m2.vars.push(ast::VarDecl {
            ty,
            name,
            init: None,
            attrs: Vec::new(),
            loc: m.loc,
        });
    }
    (m2, k)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceMap, parse_file};

    fn webs(body: &str) -> Vec<String> {
        let src = format!(
            "`include \"disciplines.vams\"\nmodule w(a); inout a; electrical a;
  real t, u; integer i;
  analog function real f; input x; output y; real x, y; begin y = x; f = x; end endfunction
  analog begin {body} end
endmodule
"
        );
        let mut sm = SourceMap::default();
        let mut rd = |_: &str| Some(src.clone());
        let file = parse_file("t.va", &mut rd, &mut sm).unwrap();
        let (m2, k) = split(&file.modules[0]);
        let names: Vec<String> = m2.vars.iter().map(|v| v.name.clone()).collect();
        assert_eq!(names.len(), 3 + k);
        names[3..].to_vec()
    }

    #[test]
    fn webs_rename_only_separable_reuses() {
        // two straight-line webs: the first is renamed, the last (reaches the end) keeps t
        assert_eq!(webs("t = V(a); I(a) <+ t; t = 2 * V(a); u = t;"), ["t'w1"]);
        // a conditional definition: the start value reaches the use; split from the end web
        assert_eq!(
            webs("if (V(a) > 0) t = V(a); I(a) <+ t; t = 1;"),
            ["t'w1", "t'w2"]
        );
        // both branches define: separable from the final definition
        assert_eq!(
            webs("if (V(a) > 0) t = V(a); else t = 0; I(a) <+ t; t = 1;"),
            ["t'w1"]
        );
        // a loop carries its definition around the back edge: one web with the start
        assert!(
            webs("for (i = 0; i < 3; i = i + 1) begin u = t; t = V(a); end I(a) <+ u;").is_empty()
        );
        // a value read in the next evaluation: the start web reads it through the barrier,
        // the end web is copied back
        assert_eq!(webs("I(a) <+ t; t = V(a);"), ["t'w1", "t'w2"]);
        // integers: the end joins the start
        assert!(webs("I(a) <+ i; i = 1;").is_empty());
        // the start value or an assignment reaches the end: split, the assignment stores
        assert_eq!(webs("I(a) <+ t; if (V(a) > 0) t = V(a);"), ["t'w1", "t'w2"]);
        // the start value is not read: one web
        assert!(webs("t = V(a); if (V(a) > 0) t = 2 * V(a); I(a) <+ t;").is_empty());
        // an output argument does not kill: the earlier definition still reaches, so both
        // form one web (one rename)
        assert_eq!(webs("t = V(a); u = f(1.0, t); I(a) <+ t; t = 0;"), ["t'w1"]);
        // $random writes its argument: never renamed
        assert!(webs("u = 1; t = $random(u); I(a) <+ t + u; u = 2;").is_empty());
    }
}
