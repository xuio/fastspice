//! Recursive-descent parser for the compact-model subset of Verilog-A (LRM 2.4).
//!
//! Recognized but unsupported constructs decline with a specific `va:<feature>` key
//! (`va:instance`, `va:array`, `va:genvar`, `va:analog_initial`, ...); anything else
//! unexpected declines with `va:parse:syntax`.

use crate::ast::*;
use crate::lex::{Tok, Token};
use crate::{Decline, Loc, VaResult};
use std::collections::HashSet;

/// Guard: expression/statement nesting depth (stack safety on hostile input).
pub const MAX_NEST: usize = 256;

pub fn parse(toks: &[Token]) -> VaResult<SourceFile> {
    let mut p = Parser {
        t: toks,
        i: 0,
        disciplines: HashSet::new(),
        depth: 0,
    };
    p.file()
}

struct Parser<'a> {
    t: &'a [Token],
    i: usize,
    /// Discipline names declared so far (net declarations start with one).
    disciplines: HashSet<String>,
    depth: usize,
}

fn decl(key: &str, loc: Loc, msg: impl Into<String>) -> Decline {
    Decline::new(key, loc, msg)
}

impl<'a> Parser<'a> {
    fn peek(&self) -> &Tok {
        &self.t[self.i.min(self.t.len() - 1)].tok
    }
    fn peek_at(&self, k: usize) -> &Tok {
        &self.t[(self.i + k).min(self.t.len() - 1)].tok
    }
    fn loc(&self) -> Loc {
        self.t[self.i.min(self.t.len() - 1)].loc
    }
    fn bump(&mut self) -> Tok {
        let t = self.peek().clone();
        if self.i < self.t.len() - 1 {
            self.i += 1;
        }
        t
    }
    fn is_p(&self, p: &str) -> bool {
        matches!(self.peek(), Tok::P(q) if *q == p)
    }
    fn is_kw(&self, k: &str) -> bool {
        matches!(self.peek(), Tok::Ident(s) if s == k)
    }
    fn eat_p(&mut self, p: &str) -> bool {
        if self.is_p(p) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn eat_kw(&mut self, k: &str) -> bool {
        if self.is_kw(k) {
            self.bump();
            true
        } else {
            false
        }
    }
    fn syntax(&self, want: &str) -> Decline {
        decl(
            "va:parse:syntax",
            self.loc(),
            format!("expected {want}, found {}", show(self.peek())),
        )
    }
    fn expect_p(&mut self, p: &str) -> VaResult<()> {
        if self.eat_p(p) {
            Ok(())
        } else {
            Err(self.syntax(&format!("'{p}'")))
        }
    }
    fn expect_kw(&mut self, k: &str) -> VaResult<()> {
        if self.eat_kw(k) {
            Ok(())
        } else {
            Err(self.syntax(&format!("'{k}'")))
        }
    }
    fn ident(&mut self) -> VaResult<String> {
        match self.peek().clone() {
            Tok::Ident(s) if !is_reserved(&s) => {
                self.bump();
                Ok(s)
            }
            _ => Err(self.syntax("an identifier")),
        }
    }
    fn enter(&mut self) -> VaResult<()> {
        self.depth += 1;
        if self.depth > MAX_NEST {
            return Err(decl(
                "va:parse:nesting",
                self.loc(),
                format!("nesting deeper than {MAX_NEST}"),
            ));
        }
        Ok(())
    }

    fn file(&mut self) -> VaResult<SourceFile> {
        let mut f = SourceFile::default();
        loop {
            let _attrs = self.attrs()?;
            let loc = self.loc();
            match self.peek().clone() {
                Tok::Eof => return Ok(f),
                Tok::Ident(k) => match k.as_str() {
                    "nature" => f.natures.push(self.nature()?),
                    "discipline" => {
                        let d = self.discipline()?;
                        self.disciplines.insert(d.name.clone());
                        f.disciplines.push(d);
                    }
                    "module" | "macromodule" => f.modules.push(self.module()?),
                    "connectrules" | "paramset" | "primitive" | "config" | "connectmodule" => {
                        return Err(decl(
                            &format!("va:{k}"),
                            loc,
                            format!("`{k}` is not supported"),
                        ));
                    }
                    _ => return Err(self.syntax("module, nature or discipline")),
                },
                _ => return Err(self.syntax("module, nature or discipline")),
            }
        }
    }

    /// `(* a = e, b *)`, possibly several in a row.
    fn attrs(&mut self) -> VaResult<Attrs> {
        let mut v = Vec::new();
        while self.eat_p("(*") {
            loop {
                if self.eat_p("*)") {
                    break;
                }
                let n = match self.bump() {
                    Tok::Ident(s) => s,
                    _ => return Err(self.syntax("an attribute name")),
                };
                let val = if self.eat_p("=") {
                    Some(self.expr()?)
                } else {
                    None
                };
                v.push((n, val));
                if !self.eat_p(",") {
                    self.expect_p("*)")?;
                    break;
                }
            }
        }
        Ok(v)
    }

    fn nature(&mut self) -> VaResult<Nature> {
        let loc = self.loc();
        self.expect_kw("nature")?;
        let name = self.ident()?;
        let parent = if self.eat_p(":") {
            Some(self.ident()?)
        } else {
            None
        };
        self.eat_p(";");
        let mut attrs = Vec::new();
        while !self.eat_kw("endnature") {
            if matches!(self.peek(), Tok::Eof) {
                return Err(self.syntax("'endnature'"));
            }
            let a = match self.bump() {
                Tok::Ident(s) => s,
                _ => return Err(self.syntax("a nature attribute")),
            };
            self.expect_p("=")?;
            let e = self.expr()?;
            self.expect_p(";")?;
            attrs.push((a, e));
        }
        Ok(Nature {
            name,
            parent,
            attrs,
            loc,
        })
    }

    fn discipline(&mut self) -> VaResult<Discipline> {
        let loc = self.loc();
        self.expect_kw("discipline")?;
        let name = self.ident()?;
        self.eat_p(";");
        let mut d = Discipline {
            name,
            potential: None,
            flow: None,
            discrete: false,
            loc,
        };
        while !self.eat_kw("enddiscipline") {
            match self.bump() {
                Tok::Ident(k) if k == "potential" => d.potential = Some(self.ident()?),
                Tok::Ident(k) if k == "flow" => d.flow = Some(self.ident()?),
                Tok::Ident(k) if k == "domain" => {
                    d.discrete = self.ident()? == "discrete";
                }
                Tok::Eof => return Err(self.syntax("'enddiscipline'")),
                _ => {
                    return Err(decl(
                        "va:discipline_item",
                        self.loc(),
                        "unsupported discipline item",
                    ));
                }
            }
            self.expect_p(";")?;
        }
        Ok(d)
    }

    fn is_discipline(&self) -> bool {
        matches!(self.peek(), Tok::Ident(s) if self.disciplines.contains(s) || s == "wire")
    }

    fn module(&mut self) -> VaResult<Module> {
        let loc = self.loc();
        self.bump();
        let mut m = Module {
            name: self.ident()?,
            loc,
            ..Default::default()
        };
        if self.is_p("#") {
            return Err(decl(
                "va:ansi_parameters",
                self.loc(),
                "module parameter port list #(...) is not supported",
            ));
        }
        if self.eat_p("(") {
            if !self.eat_p(")") {
                loop {
                    let ploc = self.loc();
                    if let Some(d) = self.direction() {
                        // ANSI port: dir [discipline] name
                        let disc = if self.is_discipline() {
                            Some(self.ident_any()?)
                        } else {
                            None
                        };
                        let n = self.ident()?;
                        m.port_dirs.push((d, n.clone(), ploc));
                        if let Some(dn) = disc {
                            m.nets.push(NetDecl {
                                discipline: Some(dn),
                                ground: false,
                                names: vec![n.clone()],
                                loc: ploc,
                            });
                        }
                        m.ports.push(n);
                    } else {
                        m.ports.push(self.ident()?);
                    }
                    if !self.eat_p(",") {
                        break;
                    }
                }
                self.expect_p(")")?;
            }
        }
        self.expect_p(";")?;
        loop {
            let attrs = self.attrs()?;
            let loc = self.loc();
            if self.eat_kw("endmodule") {
                return Ok(m);
            }
            let k = match self.peek().clone() {
                Tok::Ident(k) => k,
                Tok::Eof => return Err(self.syntax("'endmodule'")),
                _ => return Err(self.syntax("a module item")),
            };
            if let Some(d) = self.direction() {
                let disc = if self.is_discipline() {
                    Some(self.ident_any()?)
                } else {
                    None
                };
                let names = self.ident_list()?;
                self.expect_p(";")?;
                for n in &names {
                    m.port_dirs.push((d, n.clone(), loc));
                }
                if disc.is_some() {
                    m.nets.push(NetDecl {
                        discipline: disc,
                        ground: false,
                        names,
                        loc,
                    });
                }
                continue;
            }
            match k.as_str() {
                "ground" => {
                    self.bump();
                    let disc = if self.is_discipline() {
                        Some(self.ident_any()?)
                    } else {
                        None
                    };
                    let names = self.ident_list()?;
                    self.expect_p(";")?;
                    m.nets.push(NetDecl {
                        discipline: disc,
                        ground: true,
                        names,
                        loc,
                    });
                }
                "branch" => {
                    self.bump();
                    self.expect_p("(")?;
                    if self.is_p("<") {
                        return Err(decl(
                            "va:port_branch",
                            loc,
                            "port branches (<p>) are not supported",
                        ));
                    }
                    let a = self.ident()?;
                    let b = if self.eat_p(",") {
                        Some(self.ident()?)
                    } else {
                        None
                    };
                    self.expect_p(")")?;
                    let names = self.ident_list()?;
                    self.expect_p(";")?;
                    m.branches.push(BranchDecl { a, b, names, loc });
                }
                "parameter" | "localparam" => {
                    self.bump();
                    self.params(&mut m, k == "localparam", attrs)?;
                }
                "aliasparam" => {
                    self.bump();
                    let a = self.ident()?;
                    self.expect_p("=")?;
                    let t = self.ident()?;
                    self.expect_p(";")?;
                    m.aliases.push((a, t, loc));
                }
                "real" | "integer" | "string" => {
                    let vs = self.var_decl(attrs)?;
                    m.vars.extend(vs);
                }
                "analog" => {
                    self.bump();
                    if self.is_kw("function") {
                        self.bump();
                        m.functions.push(self.function(loc)?);
                    } else if self.is_kw("initial") {
                        return Err(decl(
                            "va:analog_initial",
                            loc,
                            "`analog initial` is not supported",
                        ));
                    } else {
                        let s = self.stmt()?;
                        m.analog.push(s);
                    }
                }
                "genvar" => return Err(decl("va:genvar", loc, "genvar is not supported")),
                "function" | "task" | "initial" | "always" | "assign" | "reg" | "defparam"
                | "specparam" | "generate" => {
                    return Err(decl(
                        &format!("va:{k}"),
                        loc,
                        format!("`{k}` is not supported in an analog module"),
                    ));
                }
                _ if self.is_discipline() => {
                    self.bump();
                    if self.is_p("[") {
                        return Err(decl("va:bus", loc, "vector nets are not supported"));
                    }
                    let names = self.ident_list()?;
                    self.expect_p(";")?;
                    m.nets.push(NetDecl {
                        discipline: Some(k.clone()),
                        ground: false,
                        names,
                        loc,
                    });
                }
                _ if matches!(self.peek_at(1), Tok::Ident(_) | Tok::P("#")) => {
                    return Err(decl(
                        "va:instance",
                        loc,
                        format!("module instantiation `{k}` is not supported"),
                    ));
                }
                _ => {
                    return Err(decl(
                        "va:parse:module_item",
                        loc,
                        format!("unexpected module item {k}"),
                    ));
                }
            }
        }
    }

    /// Identifier that may be a keyword-like name (disciplines).
    fn ident_any(&mut self) -> VaResult<String> {
        match self.bump() {
            Tok::Ident(s) => Ok(s),
            _ => Err(self.syntax("an identifier")),
        }
    }

    fn direction(&mut self) -> Option<Dir> {
        let d = match self.peek() {
            Tok::Ident(s) if s == "input" => Dir::Input,
            Tok::Ident(s) if s == "output" => Dir::Output,
            Tok::Ident(s) if s == "inout" => Dir::Inout,
            _ => return None,
        };
        self.bump();
        Some(d)
    }

    fn ident_list(&mut self) -> VaResult<Vec<String>> {
        let mut v = vec![self.ident()?];
        while self.eat_p(",") {
            v.push(self.ident()?);
        }
        if self.is_p("[") {
            return Err(decl("va:array", self.loc(), "arrays are not supported"));
        }
        Ok(v)
    }

    fn ty(&mut self) -> Option<Ty> {
        let t = match self.peek() {
            Tok::Ident(s) if s == "real" => Ty::Real,
            Tok::Ident(s) if s == "integer" => Ty::Integer,
            Tok::Ident(s) if s == "string" => Ty::Str,
            _ => return None,
        };
        self.bump();
        Some(t)
    }

    fn params(&mut self, m: &mut Module, local: bool, attrs: Attrs) -> VaResult<()> {
        let ty = self.ty();
        if self.is_p("[") {
            return Err(decl(
                "va:array",
                self.loc(),
                "array/vector parameters are not supported",
            ));
        }
        loop {
            let loc = self.loc();
            let name = self.ident()?;
            if self.is_p("[") {
                return Err(decl("va:array", loc, "array parameters are not supported"));
            }
            self.expect_p("=")?;
            if self.is_p("'") || self.is_p("{") {
                return Err(decl(
                    "va:array",
                    loc,
                    "array parameter values are not supported",
                ));
            }
            let default = self.expr()?;
            let mut ranges = Vec::new();
            loop {
                let exclude = if self.eat_kw("from") {
                    false
                } else if self.eat_kw("exclude") {
                    true
                } else {
                    break;
                };
                let kind = if self.is_p("[") || self.is_p("(") {
                    let lo_incl = self.is_p("[");
                    self.bump();
                    let lo = self.bound()?;
                    self.expect_p(":")?;
                    let hi = self.bound()?;
                    let hi_incl = if self.eat_p("]") {
                        true
                    } else {
                        self.expect_p(")")?;
                        false
                    };
                    RangeKind::Interval {
                        lo,
                        lo_incl,
                        hi,
                        hi_incl,
                    }
                } else if self.is_p("'") {
                    return Err(decl(
                        "va:param_value_set",
                        self.loc(),
                        "from '{...} value sets are not supported",
                    ));
                } else {
                    RangeKind::Value(self.expr()?)
                };
                ranges.push(Range { exclude, kind });
            }
            m.params.push(ParamDecl {
                name,
                ty,
                default,
                ranges,
                local,
                attrs: attrs.clone(),
                loc,
            });
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(";")
    }

    /// A range bound: expression, `inf` or `-inf` (`None`).
    fn bound(&mut self) -> VaResult<Option<Expr>> {
        if self.is_kw("inf") {
            self.bump();
            return Ok(None);
        }
        if self.is_p("-") && matches!(self.peek_at(1), Tok::Ident(s) if s == "inf") {
            self.bump();
            self.bump();
            return Ok(None);
        }
        Ok(Some(self.expr()?))
    }

    fn var_decl(&mut self, attrs: Attrs) -> VaResult<Vec<VarDecl>> {
        let ty = self.ty().ok_or_else(|| self.syntax("a type"))?;
        let mut v = Vec::new();
        loop {
            let loc = self.loc();
            let name = self.ident()?;
            if self.is_p("[") {
                return Err(decl("va:array", loc, "array variables are not supported"));
            }
            let init = if self.eat_p("=") {
                Some(self.expr()?)
            } else {
                None
            };
            v.push(VarDecl {
                ty,
                name,
                init,
                attrs: attrs.clone(),
                loc,
            });
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(";")?;
        Ok(v)
    }

    fn function(&mut self, loc: Loc) -> VaResult<Function> {
        let ret = self.ty().unwrap_or(Ty::Real);
        let name = self.ident()?;
        self.expect_p(";")?;
        let mut args: Vec<(Dir, String)> = Vec::new();
        let mut vars = Vec::new();
        let body;
        loop {
            let attrs = self.attrs()?;
            if let Some(d) = self.direction() {
                if self.ty().is_some() {
                    // `input real x;` declares type too; handled via vars below
                }
                for n in self.ident_list()? {
                    args.push((d, n));
                }
                self.expect_p(";")?;
                continue;
            }
            if matches!(self.peek(), Tok::Ident(s) if s == "real" || s == "integer" || s == "string")
            {
                vars.extend(self.var_decl(attrs)?);
                continue;
            }
            body = self.stmt()?;
            break;
        }
        self.expect_kw("endfunction")?;
        Ok(Function {
            name,
            ret,
            args,
            vars,
            body,
            loc,
        })
    }

    fn stmt(&mut self) -> VaResult<Stmt> {
        self.enter()?;
        let r = self.stmt_inner();
        self.depth -= 1;
        r
    }

    fn stmt_inner(&mut self) -> VaResult<Stmt> {
        let _attrs = self.attrs()?;
        let loc = self.loc();
        let mk = |kind| Ok(Stmt { kind, loc });
        match self.peek().clone() {
            Tok::P(";") => {
                self.bump();
                mk(StmtKind::Empty)
            }
            Tok::P("@") => {
                self.bump();
                self.expect_p("(")?;
                let name = self.ident_any()?;
                let mut args = Vec::new();
                if self.eat_p("(") && !self.eat_p(")") {
                    loop {
                        args.push(self.expr()?);
                        if !self.eat_p(",") {
                            break;
                        }
                    }
                    self.expect_p(")")?;
                }
                if self.is_kw("or") {
                    return Err(decl(
                        "va:event_or",
                        loc,
                        "event `or` lists are not supported",
                    ));
                }
                self.expect_p(")")?;
                let body = Box::new(self.stmt()?);
                mk(StmtKind::Event { name, args, body })
            }
            Tok::Sys(name) => {
                self.bump();
                let args = if self.eat_p("(") {
                    self.args()?
                } else {
                    Vec::new()
                };
                self.expect_p(";")?;
                mk(StmtKind::SysTask { name, args })
            }
            Tok::Ident(k) => match k.as_str() {
                "begin" => {
                    self.bump();
                    let name = if self.eat_p(":") {
                        Some(self.ident()?)
                    } else {
                        None
                    };
                    let mut vars = Vec::new();
                    let mut stmts = Vec::new();
                    loop {
                        if self.eat_kw("end") {
                            break;
                        }
                        if matches!(self.peek(), Tok::Eof) {
                            return Err(self.syntax("'end'"));
                        }
                        // LRM 6.2: attribute instances may precede a block item
                        // declaration (CMC `OPPATTR(...) real x;` inside named blocks).
                        let attrs = self.attrs()?;
                        if matches!(self.peek(), Tok::Ident(s) if s == "real" || s == "integer" || s == "string")
                        {
                            vars.extend(self.var_decl(attrs)?);
                            continue;
                        }
                        stmts.push(self.stmt()?);
                    }
                    mk(StmtKind::Block { name, vars, stmts })
                }
                "if" => {
                    self.bump();
                    self.expect_p("(")?;
                    let cond = self.expr()?;
                    self.expect_p(")")?;
                    let then = Box::new(self.stmt()?);
                    let els = if self.eat_kw("else") {
                        Some(Box::new(self.stmt()?))
                    } else {
                        None
                    };
                    mk(StmtKind::If { cond, then, els })
                }
                "case" | "casex" | "casez" => {
                    if k != "case" {
                        return Err(decl(
                            &format!("va:{k}"),
                            loc,
                            format!("`{k}` is not supported"),
                        ));
                    }
                    self.bump();
                    self.expect_p("(")?;
                    let scrut = self.expr()?;
                    self.expect_p(")")?;
                    let mut items = Vec::new();
                    while !self.eat_kw("endcase") {
                        if matches!(self.peek(), Tok::Eof) {
                            return Err(self.syntax("'endcase'"));
                        }
                        let mut labels = Vec::new();
                        if self.eat_kw("default") {
                            self.eat_p(":");
                        } else {
                            loop {
                                labels.push(self.expr()?);
                                if !self.eat_p(",") {
                                    break;
                                }
                            }
                            self.expect_p(":")?;
                        }
                        items.push((labels, self.stmt()?));
                    }
                    mk(StmtKind::Case { scrut, items })
                }
                "for" => {
                    self.bump();
                    self.expect_p("(")?;
                    let init = Box::new(self.assign_no_semi()?);
                    self.expect_p(";")?;
                    let cond = self.expr()?;
                    self.expect_p(";")?;
                    let step = Box::new(self.assign_no_semi()?);
                    self.expect_p(")")?;
                    let body = Box::new(self.stmt()?);
                    mk(StmtKind::For {
                        init,
                        cond,
                        step,
                        body,
                    })
                }
                "while" | "repeat" => {
                    self.bump();
                    self.expect_p("(")?;
                    let cond = self.expr()?;
                    self.expect_p(")")?;
                    let body = Box::new(self.stmt()?);
                    if k == "while" {
                        mk(StmtKind::While { cond, body })
                    } else {
                        mk(StmtKind::Repeat { count: cond, body })
                    }
                }
                "disable" | "forever" | "fork" | "wait" | "generate" => Err(decl(
                    &format!("va:{k}"),
                    loc,
                    format!("`{k}` is not supported"),
                )),
                _ => {
                    if matches!(self.peek_at(1), Tok::P("=")) {
                        let s = self.assign_no_semi()?;
                        self.expect_p(";")?;
                        return Ok(s);
                    }
                    if matches!(self.peek_at(1), Tok::P("[")) {
                        return Err(decl("va:array", loc, "array element assignment"));
                    }
                    let lhs = self.expr()?;
                    if self.is_p(":") {
                        return Err(decl(
                            "va:indirect_contribution",
                            loc,
                            "indirect branch assignments are not supported",
                        ));
                    }
                    if !self.eat_p("<+") {
                        return Err(self.syntax("'<+' or '='"));
                    }
                    let rhs = self.expr()?;
                    self.expect_p(";")?;
                    mk(StmtKind::Contrib { lhs, rhs })
                }
            },
            _ => Err(self.syntax("a statement")),
        }
    }

    fn assign_no_semi(&mut self) -> VaResult<Stmt> {
        let loc = self.loc();
        let lhs = self.ident()?;
        if self.is_p("[") {
            return Err(decl("va:array", loc, "array element assignment"));
        }
        self.expect_p("=")?;
        let rhs = self.expr()?;
        Ok(Stmt {
            kind: StmtKind::Assign { lhs, rhs },
            loc,
        })
    }

    /// Arguments after '(' up to and including ')'.
    fn args(&mut self) -> VaResult<Vec<Expr>> {
        let mut v = Vec::new();
        if self.eat_p(")") {
            return Ok(v);
        }
        loop {
            if self.is_p("<") {
                // port flow probe I(<p>)
                let loc = self.loc();
                self.bump();
                let n = self.ident()?;
                self.expect_p(">")?;
                v.push(Expr {
                    kind: ExprKind::PortRef(n),
                    loc,
                });
            } else {
                v.push(self.expr()?);
            }
            if !self.eat_p(",") {
                break;
            }
        }
        self.expect_p(")")?;
        Ok(v)
    }

    pub fn expr(&mut self) -> VaResult<Expr> {
        self.enter()?;
        let r = self.ternary();
        self.depth -= 1;
        r
    }

    fn ternary(&mut self) -> VaResult<Expr> {
        let c = self.binary(0)?;
        if self.eat_p("?") {
            let loc = c.loc;
            let a = self.expr()?;
            self.expect_p(":")?;
            let b = self.expr()?;
            return Ok(Expr {
                kind: ExprKind::Cond(Box::new(c), Box::new(a), Box::new(b)),
                loc,
            });
        }
        Ok(c)
    }

    fn binop(&self) -> Option<(BinOp, u8)> {
        let p = match self.peek() {
            Tok::P(p) => *p,
            Tok::Ident(s) if s == "or" => return None,
            _ => return None,
        };
        Some(match p {
            "||" => (BinOp::Or, 1),
            "&&" => (BinOp::And, 2),
            "|" => (BinOp::BitOr, 3),
            "^" => (BinOp::BitXor, 4),
            "&" => (BinOp::BitAnd, 5),
            "==" => (BinOp::Eq, 6),
            "!=" => (BinOp::Ne, 6),
            "<" => (BinOp::Lt, 7),
            "<=" => (BinOp::Le, 7),
            ">" => (BinOp::Gt, 7),
            ">=" => (BinOp::Ge, 7),
            "<<" => (BinOp::Shl, 8),
            ">>" => (BinOp::Shr, 8),
            "+" => (BinOp::Add, 9),
            "-" => (BinOp::Sub, 9),
            "*" => (BinOp::Mul, 10),
            "/" => (BinOp::Div, 10),
            "%" => (BinOp::Mod, 10),
            "**" => (BinOp::Pow, 11),
            _ => return None,
        })
    }

    /// Precedence climbing; all binary operators are left associative (Verilog-2005).
    fn binary(&mut self, min: u8) -> VaResult<Expr> {
        let mut lhs = self.unary()?;
        loop {
            if let Tok::P(p) = self.peek()
                && matches!(*p, "===" | "!==" | "~^" | "^~" | "<<<" | ">>>")
            {
                return Err(decl(
                    "va:operator",
                    self.loc(),
                    format!("operator {p} is not supported"),
                ));
            }
            let Some((op, prec)) = self.binop() else {
                break;
            };
            if prec < min {
                break;
            }
            self.bump();
            let rhs = self.binary(prec + 1)?;
            let loc = lhs.loc;
            lhs = Expr {
                kind: ExprKind::Binary(op, Box::new(lhs), Box::new(rhs)),
                loc,
            };
        }
        Ok(lhs)
    }

    fn unary(&mut self) -> VaResult<Expr> {
        let loc = self.loc();
        let op = match self.peek() {
            Tok::P("-") => Some(UnOp::Neg),
            Tok::P("+") => Some(UnOp::Plus),
            Tok::P("!") => Some(UnOp::Not),
            Tok::P("~") => Some(UnOp::BitNot),
            Tok::P("&") | Tok::P("|") | Tok::P("~&") | Tok::P("~|") => {
                return Err(decl(
                    "va:operator",
                    loc,
                    "reduction operators are not supported",
                ));
            }
            _ => None,
        };
        if let Some(op) = op {
            self.bump();
            self.enter()?;
            let e = self.unary();
            self.depth -= 1;
            return Ok(Expr {
                kind: ExprKind::Unary(op, Box::new(e?)),
                loc,
            });
        }
        self.primary()
    }

    fn primary(&mut self) -> VaResult<Expr> {
        let loc = self.loc();
        let kind = match self.bump() {
            Tok::Int(v) => ExprKind::Int(v),
            Tok::Real(v) => ExprKind::Real(v),
            Tok::Str(s) => ExprKind::Str(s),
            Tok::P("(") => {
                let e = self.expr()?;
                self.expect_p(")")?;
                return Ok(e);
            }
            Tok::Sys(name) => {
                let args = if self.eat_p("(") {
                    self.args()?
                } else {
                    Vec::new()
                };
                ExprKind::SysCall { name, args }
            }
            Tok::Ident(name) if !is_reserved(&name) => {
                if self.eat_p("(") {
                    let args = self.args()?;
                    ExprKind::Call { name, args }
                } else if self.is_p("[") {
                    return Err(decl("va:array", loc, "array indexing is not supported"));
                } else if self.is_p(".") {
                    return Err(decl(
                        "va:hierarchical_name",
                        loc,
                        "hierarchical names are not supported",
                    ));
                } else {
                    ExprKind::Ident(name)
                }
            }
            Tok::P("{") => {
                return Err(decl(
                    "va:concatenation",
                    loc,
                    "concatenation is not supported",
                ));
            }
            Tok::P("'") => {
                return Err(decl("va:array", loc, "array literals are not supported"));
            }
            t => {
                self.i -= 1;
                let _ = t;
                return Err(self.syntax("an expression"));
            }
        };
        Ok(Expr { kind, loc })
    }
}

fn is_reserved(s: &str) -> bool {
    matches!(
        s,
        "begin"
            | "end"
            | "if"
            | "else"
            | "case"
            | "endcase"
            | "for"
            | "while"
            | "module"
            | "endmodule"
            | "analog"
            | "parameter"
            | "from"
            | "exclude"
            | "endfunction"
            | "default"
    )
}

fn show(t: &Tok) -> String {
    match t {
        Tok::Ident(s) | Tok::Sys(s) => s.clone(),
        Tok::Int(v) => v.to_string(),
        Tok::Real(v) => v.to_string(),
        Tok::Str(s) => format!("\"{s}\""),
        Tok::P(p) => format!("'{p}'"),
        Tok::Eof => "end of input".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{SourceMap, parse_file};

    fn p(src: &str) -> VaResult<SourceFile> {
        let mut sm = SourceMap::default();
        let s = src.to_string();
        let mut rd = |_: &str| Some(s.clone());
        parse_file("t.va", &mut rd, &mut sm)
    }

    #[test]
    fn resistor_with_ranges_and_attrs() {
        let f = p(r#"`include "disciplines.vams"
module res(a, b);
  inout a, b; electrical a, b;
  (* desc = "resistance", units = "Ohm" *)
  parameter real r = 1k from (0:inf) exclude 5;
  parameter integer n = 2 from [1:10];
  real g;
  analog begin
    g = 1.0 / r;
    I(a, b) <+ g * V(a, b) + ddt(1p * V(a,b));
  end
endmodule
"#)
        .unwrap();
        assert!(f.disciplines.iter().any(|d| d.name == "electrical"));
        let m = &f.modules[0];
        assert_eq!(m.ports, vec!["a", "b"]);
        assert_eq!(m.params.len(), 2);
        assert_eq!(m.params[0].ranges.len(), 2);
        assert_eq!(m.params[0].attrs.len(), 2);
        assert_eq!(m.analog.len(), 1);
    }

    #[test]
    fn statements() {
        let f = p(r#"`include "disciplines.vams"
module m(a);
  inout electrical a;
  analog function real f2;
    input x; real x;
    begin f2 = x * x; end
  endfunction
  analog begin : blk
    integer i; real s;
    @(initial_step) s = 0;
    for (i = 0; i < 3; i = i + 1) s = s + f2(i);
    case (i) 0, 1: s = 1; default: s = 2; endcase
    if (s > 1 && !(s < 0)) $strobe("%g", s); else ;
    V(a) <+ s ? 1 : -2 ** 2;
  end
endmodule
"#)
        .unwrap();
        assert_eq!(f.modules[0].functions[0].args.len(), 1);
    }

    #[test]
    fn declines_with_keys() {
        let hdr = "`include \"disciplines.vams\"\nmodule m(a); electrical a;\n";
        let cases = [
            ("analog V(a) : V(a) == 0;", "va:indirect_contribution"),
            ("real x[0:2];", "va:array"),
            ("res r1(a, a);", "va:instance"),
            ("genvar k;", "va:genvar"),
            ("analog initial x = 1;", "va:analog_initial"),
        ];
        for (body, key) in cases {
            let e = p(&format!("{hdr}{body}\nendmodule")).unwrap_err();
            assert_eq!(e.key, key, "{body}");
            assert_eq!(e.loc.line, 3, "{body}");
        }
    }

    #[test]
    fn named_block_attr_decl_and_line_continuation() {
        let f = p("`include \"disciplines.vams\"\nmodule m(a, b);\n  inout a, b; electrical a, b;\n  electrical x, \\  \r\n  y;\n  analog begin : blk\n    (* desc = \"w\", units = \"m\" *) real w;\n    w = 1.0;\n    I(a, b) <+ w * V(a, b);\n  end\nendmodule\n").unwrap();
        let m = &f.modules[0];
        assert_eq!(m.analog.len(), 1);
    }
}
