//! fs-va IR: SSA values, explicit mutable variable slots, structured control flow.
//!
//! Every [`Val`] is defined by exactly one instruction; a value defined inside a loop body is
//! redefined on every iteration (data crosses iterations and branches only through
//! [`VarId`] slots via `Load`/`Store`). This maps 1:1 onto Cranelift's frontend variables
//! (T2) and onto `let`/`let mut` in generated Rust (T1); T0 ([`crate::interp`]) runs it
//! directly. Op order is the program order of [`Node`]s; no tier may reassociate, contract
//! (`a*b+c` stays two rounded ops) or replace a transcendental by anything but fs-libm.
//!
//! Derivatives are already explicit ops (forward-mode AD by source transformation in
//! [`crate::lower`]); no tier differentiates.

/// SSA value.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Val(pub u32);

/// Mutable variable slot (persists per instance across evaluations, LRM 2.4 semantics).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VarId(pub u32);

/// Value type. `Int` is Verilog-A `integer` (32-bit two's complement, wrapping); booleans
/// are `Int` 0/1; `Str` values index the module's string table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    Real,
    Int,
    Str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnF {
    NegR,
    NegI,
    /// logical not (Int)
    Not,
    BitNotI,
    Exp,
    Ln,
    Log10,
    Sqrt,
    Sin,
    Cos,
    Tan,
    Asin,
    Acos,
    Atan,
    Sinh,
    Cosh,
    Tanh,
    Asinh,
    Acosh,
    Atanh,
    AbsR,
    AbsI,
    Floor,
    Ceil,
    /// `limexp(x)`: `exp(x)` for `x < LIMEXP_X`, else `exp(LIMEXP_X) * (1 + (x - LIMEXP_X))`.
    LimExp,
    /// derivative factor of `limexp`: `exp(min(x, LIMEXP_X))`.
    LimExpD,
    /// Int -> Real (exact).
    IToR,
    /// Real -> Int: round half away from zero, saturating, NaN -> 0 (LRM: nearest).
    RToI,
}

/// `limexp` linearization point (fs-va spec choice; the LRM leaves it to the simulator).
pub const LIMEXP_X: f64 = 80.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BinF {
    AddR,
    SubR,
    MulR,
    DivR,
    /// `pow(a, b)` (fs-libm).
    PowR,
    Atan2,
    Hypot,
    /// `max`/`min` as `if a > b {a} else {b}` / `if a < b {a} else {b}`.
    MaxR,
    MinR,
    /// `fmod`-style real `%` (fs-libm fmod).
    ModR,
    AddI,
    SubI,
    MulI,
    /// Int division truncating toward zero; divisor 0 is an evaluation error.
    DivI,
    ModI,
    PowI,
    MaxI,
    MinI,
    /// `<<`, `>>` on the 32-bit pattern, filled with zeros; the count is unsigned.
    ShlI,
    ShrI,
    AndI,
    OrI,
    XorI,
    // comparisons -> Int 0/1
    LtR,
    LeR,
    GtR,
    GeR,
    EqR,
    NeR,
    LtI,
    LeI,
    GtI,
    GeI,
    EqI,
    NeI,
    EqS,
    NeS,
}

/// `$limit` functions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LimitFn {
    /// `"pnjlim"`, args (vt, vcrit)
    Pnjlim,
    /// `"fetlim"`, args (vto)
    Fetlim,
    /// `$limit(x)` without a function: no limiting (identity).
    None,
}

/// Simulator quantities.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Env {
    /// `$temperature` (K)
    Temperature,
    /// `$abstime` (s)
    Abstime,
    /// `$mfactor` (always 1 in fs-va: instance multipliers are applied by the glue)
    Mfactor,
    /// `@(initial_step)` guard (Int): 1 at the first point of the analysis (LRM 5.10.2): every
    /// evaluation of an operating point (of a `.dc` sweep: its first point only) and the t = 0
    /// point of a transient without operating point (`uic`); 0 elsewhere
    InitialStep,
    /// `@(final_step)` guard (Int): 1 at the last point of the analysis: an `.op`, the last
    /// point of a `.dc` sweep, the transient point at tstop
    FinalStep,
}

/// Output accumulators of the evaluation (zeroed at the start of every eval).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Out {
    /// resistive residual (current into the node's KCL row) of model node `n`
    F(u32),
    /// charge of row `n`
    Q(u32),
    /// `dF(row)/dx(col)`; columns are model nodes (`col < n_nodes`) or limit sites
    /// (`n_nodes + s`) before the limit correction folds the latter away
    JF(u32, u32),
    JQ(u32, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    ConstR(f64),
    ConstI(i32),
    ConstS(u32),
    /// resolved parameter value
    Param(u32),
    /// `$param_given` (Int)
    ParamGiven(u32),
    /// `$port_connected` (Int) of port index
    PortConnected(u32),
    /// potential of model node (ground never appears: it is folded to 0)
    Node(u32),
    Env(Env),
    /// `$simparam(name, default)`: name index in the string table; default value
    SimParam(u32, Option<Val>),
    /// `analysis(names...)`: Int 1 if the current analysis matches one of the names
    Analysis(Vec<u32>),
    Un(UnF, Val),
    Bin(BinF, Val, Val),
    /// pure selection between two already computed values (no evaluation of either side)
    Select(Val, Val, Val),
    Load(VarId),
    Store(VarId, Val),
    /// `$limit` site `s`: computes the limited value of `input` from the site's state
    /// (previous limited value) and stores it as the new state; result is the limited value.
    Limit {
        site: u32,
        func: LimitFn,
        input: Val,
        args: Vec<Val>,
    },
    /// add `val` to an output accumulator
    Acc(Out, Val),
    /// subtract `val` from an output accumulator (row b of a branch)
    AccSub(Out, Val),
    /// param_init only: set the resolved value of parameter `i`
    SetParam(u32, Val),
    /// read an output accumulator (limit correction)
    AccRead(Out),
    /// zero every output of row `n` (`F(n)`, `Q(n)`, `JF(n, *)`, `JQ(n, *)`): a switch branch
    /// changes kind and discards its retained value (LRM 5.6.1.3)
    ClearRow(u32),
    /// collapse site reached (`V(a,b) <+ 0`)
    Collapse(u32),
    /// evaluation error with message index (`$error`, `$fatal`, range violations)
    Fail(u32),
    /// `$bound_step(dt)`
    BoundStep(Val),
    /// `$discontinuity` (recorded only)
    Discontinuity,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Inst {
    pub dst: Option<Val>,
    pub op: Op,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Node {
    Inst(Inst),
    If {
        cond: Val,
        then: Vec<Node>,
        els: Vec<Node>,
    },
    /// `loop { pre; if !cond break; body }`
    Loop {
        pre: Vec<Node>,
        cond: Val,
        body: Vec<Node>,
    },
}

/// Guard: iterations of one loop execution (T0 and every tier); exceeding it is an
/// evaluation error `va:loop_limit`.
pub const MAX_LOOP_ITERS: u64 = 10_000_000;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Func {
    pub body: Vec<Node>,
    pub val_ty: Vec<Ty>,
}

impl Func {
    pub fn n_vals(&self) -> usize {
        self.val_ty.len()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct VarInfo {
    pub name: String,
    pub ty: Ty,
    /// declared at module level (OP variable candidate)
    pub module_level: bool,
    pub desc: Option<String>,
    pub units: Option<String>,
    /// for derivative shadow slots: (primal var, column)
    pub deriv_of: Option<(VarId, u32)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub ty: Ty,
    pub desc: Option<String>,
    pub units: Option<String>,
    /// `(* type="instance" *)`
    pub instance: bool,
    pub local: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NodeInfo {
    pub name: String,
    /// port index if the node is a port
    pub port: Option<u32>,
    /// `Some((a, b))`: this unknown is not a potential but the flow (A) through the source or
    /// probe branch from model node `a` to `b` (`None` = ground); its row is the branch
    /// equation
    pub flow_of: Option<(Option<u32>, Option<u32>)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoiseKind {
    White,
    Flicker,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NoiseSrc {
    pub kind: NoiseKind,
    /// branch nodes (b = None: ground)
    pub a: Option<u32>,
    pub b: Option<u32>,
    /// variable holding the power spectral density (and the flicker exponent)
    pub pwr: VarId,
    pub exp: Option<VarId>,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CollapseSite {
    pub a: u32,
    /// None = ground
    pub b: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LimitSite {
    pub func: LimitFn,
}

/// A compiled Verilog-A module.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Module {
    pub name: String,
    /// port node indices in header order
    pub ports: Vec<u32>,
    pub nodes: Vec<NodeInfo>,
    pub params: Vec<ParamInfo>,
    pub vars: Vec<VarInfo>,
    pub strings: Vec<String>,
    /// parameter resolution in declaration order: `Param(i)` reads the given value,
    /// `SetParam(i, v)` writes the resolved one (given, else default), range checks `Fail`
    pub param_init: Func,
    /// `aliasparam` names -> parameter index
    pub aliases: Vec<(String, u32)>,
    /// variable initial values (declaration initializers, else 0) at instance setup
    pub var_init: Func,
    /// collapse decision function (slice of `eval` with only param-dependent control)
    pub collapse: Func,
    /// the analog block with explicit derivatives
    pub eval: Func,
    pub outs: Vec<Out>,
    pub limits: Vec<LimitSite>,
    pub collapses: Vec<CollapseSite>,
    pub noise: Vec<NoiseSrc>,
}

impl Module {
    pub fn n_nodes(&self) -> usize {
        self.nodes.len()
    }
}
