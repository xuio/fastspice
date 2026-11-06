//! AST of the Verilog-A compact-model subset (one per source file after preprocessing).

use crate::Loc;

#[derive(Clone, Debug, Default)]
pub struct SourceFile {
    pub natures: Vec<Nature>,
    pub disciplines: Vec<Discipline>,
    pub modules: Vec<Module>,
}

#[derive(Clone, Debug)]
pub struct Nature {
    pub name: String,
    pub parent: Option<String>,
    /// `units`, `access`, `abstol`, `ddt_nature`, `idt_nature`, ...
    pub attrs: Vec<(String, Expr)>,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub struct Discipline {
    pub name: String,
    pub potential: Option<String>,
    pub flow: Option<String>,
    pub discrete: bool,
    pub loc: Loc,
}

/// `(* name = value, ... *)` attributes (value `None` for a bare name).
pub type Attrs = Vec<(String, Option<Expr>)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Real,
    Integer,
    Str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    Input,
    Output,
    Inout,
}

#[derive(Clone, Debug, Default)]
pub struct Module {
    pub name: String,
    pub loc: Loc,
    /// Port names in header order.
    pub ports: Vec<String>,
    pub port_dirs: Vec<(Dir, String, Loc)>,
    pub nets: Vec<NetDecl>,
    pub branches: Vec<BranchDecl>,
    pub params: Vec<ParamDecl>,
    /// `aliasparam alias = target;`
    pub aliases: Vec<(String, String, Loc)>,
    pub vars: Vec<VarDecl>,
    pub functions: Vec<Function>,
    /// The `analog` blocks in source order.
    pub analog: Vec<Stmt>,
}

#[derive(Clone, Debug)]
pub struct NetDecl {
    /// Discipline name; `None` for `ground x;` without a discipline or `wire`.
    pub discipline: Option<String>,
    pub ground: bool,
    pub names: Vec<String>,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub struct BranchDecl {
    pub a: String,
    pub b: Option<String>,
    pub names: Vec<String>,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub struct ParamDecl {
    pub name: String,
    /// `None`: type follows the default value (LRM 3.4.1).
    pub ty: Option<Ty>,
    pub default: Expr,
    pub ranges: Vec<Range>,
    pub local: bool,
    pub attrs: Attrs,
    pub loc: Loc,
}

/// One `from`/`exclude` clause.
#[derive(Clone, Debug)]
pub struct Range {
    pub exclude: bool,
    pub kind: RangeKind,
}

#[derive(Clone, Debug)]
pub enum RangeKind {
    /// `[lo:hi]` with inclusive flags; `None` bound = infinite.
    Interval {
        lo: Option<Expr>,
        lo_incl: bool,
        hi: Option<Expr>,
        hi_incl: bool,
    },
    /// `exclude value`
    Value(Expr),
}

#[derive(Clone, Debug)]
pub struct VarDecl {
    pub ty: Ty,
    pub name: String,
    pub init: Option<Expr>,
    pub attrs: Attrs,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub struct Function {
    pub name: String,
    pub ret: Ty,
    /// Arguments in declaration order with their direction.
    pub args: Vec<(Dir, String)>,
    pub vars: Vec<VarDecl>,
    pub body: Stmt,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub struct Stmt {
    pub kind: StmtKind,
    pub loc: Loc,
}

#[derive(Clone, Debug)]
pub enum StmtKind {
    Block {
        name: Option<String>,
        vars: Vec<VarDecl>,
        stmts: Vec<Stmt>,
    },
    Assign {
        lhs: String,
        rhs: Expr,
    },
    /// `access(a[,b]) <+ rhs`; `lhs` is the access call.
    Contrib {
        lhs: Expr,
        rhs: Expr,
    },
    If {
        cond: Expr,
        then: Box<Stmt>,
        els: Option<Box<Stmt>>,
    },
    /// `case`; an item with no labels is `default`.
    Case {
        scrut: Expr,
        items: Vec<(Vec<Expr>, Stmt)>,
    },
    For {
        init: Box<Stmt>,
        cond: Expr,
        step: Box<Stmt>,
        body: Box<Stmt>,
    },
    While {
        cond: Expr,
        body: Box<Stmt>,
    },
    Repeat {
        count: Expr,
        body: Box<Stmt>,
    },
    /// `@(name[(args)]) body`, e.g. `initial_step`, `final_step`.
    Event {
        name: String,
        args: Vec<Expr>,
        body: Box<Stmt>,
    },
    /// `$strobe(...)`, `$warning(...)`, `$discontinuity`, ...
    SysTask {
        name: String,
        args: Vec<Expr>,
    },
    Empty,
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub kind: ExprKind,
    pub loc: Loc,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Plus,
    Not,
    BitNot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinOp {
    Pow,
    Mul,
    Div,
    Mod,
    Add,
    Sub,
    Shl,
    Shr,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    BitAnd,
    BitXor,
    BitOr,
    And,
    Or,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Int(i64),
    Real(f64),
    Str(String),
    Ident(String),
    /// `name(args)`: access function, analog operator, math function or analog function.
    Call {
        name: String,
        args: Vec<Expr>,
    },
    /// `$name[(args)]`
    SysCall {
        name: String,
        args: Vec<Expr>,
    },
    /// `<port>` inside an access call (port flow probe).
    PortRef(String),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    Cond(Box<Expr>, Box<Expr>, Box<Expr>),
}
