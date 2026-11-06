//! Piecewise-linearity analysis of behavioral expressions (R3b "exact" rule).
//!
//! Every DAG node gets an [`Info`]: its [`Shape`] in the unknowns, its scalar input (for 1-D
//! fits), whether it depends on `time`, and the PWL corners it adds. The rules are local
//! ([`combine`]), so the same table serves the IR pool ([`analyze`]) and text-level scanners that
//! build their own trees.
//!
//! Shape lattice (in the circuit unknowns; `time`/`temp`/constants count as `Const`):
//! - `Const`: no unknowns.
//! - `Pwc`: piecewise constant (comparisons, `u`, `buf`, `int`, ... of PWL arguments).
//! - `Affine`: linear in the unknowns, coefficients may depend on time (no corners).
//! - `Pwl`: piecewise linear (continuous or not).
//! - `NonPwl`: anything else (smooth functions, products of unknowns, ...).
//!
//! `Pwc * Affine` is `Pwl` (linear in every region), which is wider than "at most one operand
//! depends on unknowns" but exact by the same argument.

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Shape {
    Const,
    Pwc,
    Affine,
    Pwl,
    NonPwl,
}

impl Shape {
    pub fn name(self) -> &'static str {
        match self {
            Shape::Const => "const",
            Shape::Pwc => "pwc",
            Shape::Affine => "affine",
            Shape::Pwl => "pwl",
            Shape::NonPwl => "nonpwl",
        }
    }

    pub fn has_unknowns(self) -> bool {
        self != Shape::Const
    }

    /// At most piecewise linear.
    pub fn is_pwl(self) -> bool {
        self != Shape::NonPwl
    }
}

/// Least upper bound for sums and selections.
pub fn join(a: Shape, b: Shape) -> Shape {
    use Shape::*;
    match (a, b) {
        (NonPwl, _) | (_, NonPwl) => NonPwl,
        (Pwl, _) | (_, Pwl) => Pwl,
        (Pwc, Affine) | (Affine, Pwc) => Pwl,
        (x, Const) | (Const, x) => x,
        (x, _) => x,
    }
}

/// The scalar the node is a function of, for 1-D fits: `One(id)` names an affine node
/// (a leaf `V(a)`, a difference `V(a)-V(b)`, ...).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Input {
    None,
    One(u32),
    Many,
}

/// Corners assumed per 1-D fit (3 segments; R3b report rule).
pub const FIT_CORNERS: u32 = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub shape: Shape,
    pub input: Input,
    /// Depends on `time` (directly or through a time-only sub-expression).
    pub time: bool,
    /// Constant value if folded (time-independent constant).
    pub konst: Option<f64>,
    /// Value is 0/1 (comparison, logic, `u`, `buf`, `inv`): as an `if` condition it adds no corner.
    pub boolish: bool,
    /// PWL corners this node adds (comparisons, clamps, `abs`, table points, fits).
    pub corners: u32,
    /// `int`/`floor`/`ceil`/`round` of a continuous argument (corner count unbounded).
    pub stair: bool,
    /// `sdt`/`ddt` (an extra state; exact only for PWL/affine arguments).
    pub stateful: bool,
    /// Contains `sdt`/`ddt`/`delay`: not a static function, never replaced by a 1-D fit.
    pub dynamic: bool,
    /// Where `NonPwl` first arises from non-`NonPwl` operands: the idiom, e.g. `mul(affine,affine)`.
    pub origin: Option<String>,
    /// Replaced by a 1-D fit (fit pass only).
    pub fitted: bool,
}

impl Info {
    fn base(shape: Shape) -> Info {
        Info {
            shape,
            input: Input::None,
            time: false,
            konst: None,
            boolish: false,
            corners: 0,
            stair: false,
            stateful: false,
            dynamic: false,
            origin: None,
            fitted: false,
        }
    }

    pub fn konst(v: f64) -> Info {
        Info {
            konst: Some(v),
            boolish: v == 0.0 || v == 1.0,
            ..Info::base(Shape::Const)
        }
    }

    /// `time` (or any time-only source quantity).
    pub fn time() -> Info {
        Info {
            time: true,
            ..Info::base(Shape::Const)
        }
    }

    /// A parameter-like constant of unknown value (text-level scanners).
    pub fn param() -> Info {
        Info::base(Shape::Const)
    }

    /// An unknown (node voltage, branch current, device current, `x`) identified by `id`.
    pub fn unknown(id: u32) -> Info {
        Info {
            input: Input::One(id),
            ..Info::base(Shape::Affine)
        }
    }
}

pub fn op_name(op: Op) -> String {
    format!("{op:?}").to_lowercase()
}

fn idiom(op: Op, args: &[&Info]) -> String {
    let a: Vec<&str> = args.iter().map(|i| i.shape.name()).collect();
    format!("{}({})", op_name(op), a.join(","))
}

fn merge_inputs(args: &[&Info]) -> Input {
    let mut one: Option<u32> = None;
    for a in args {
        if !a.shape.has_unknowns() {
            continue;
        }
        match a.input {
            Input::None => {}
            Input::Many => return Input::Many,
            Input::One(x) => match one {
                None => one = Some(x),
                Some(y) if y == x => {}
                Some(_) => return Input::Many,
            },
        }
    }
    one.map_or(Input::None, Input::One)
}

/// Shape of a discrete function (comparison, `u`, ...) of an argument of shape `s`, and the
/// corner it adds.
fn discrete_of(s: Shape, boolish: bool) -> (Shape, u32) {
    match s {
        Shape::Const => (Shape::Const, 0),
        Shape::Pwc => (Shape::Pwc, 0),
        Shape::Affine | Shape::Pwl => (Shape::Pwc, if boolish { 0 } else { 1 }),
        Shape::NonPwl => (Shape::NonPwl, 0),
    }
}

/// Info of `op(args)`; `self_id` names the node if it becomes a new affine input.
pub fn combine(op: Op, args: &[&Info], self_id: u32) -> Info {
    use Shape::*;
    let time = args.iter().any(|a| a.time);
    let any_nonpwl = args.iter().any(|a| a.shape == NonPwl);
    let all_const = args.iter().all(|a| a.shape == Const);
    let all_discrete = args.iter().all(|a| matches!(a.shape, Const | Pwc));
    let mut out = Info::base(Const);
    out.time = time;
    let s0 = args.first().map_or(Const, |a| a.shape);
    // shape, corners, new-nonpwl flag
    let (shape, corners, nonpwl_here): (Shape, u32, bool) = if all_const {
        (Const, 0, false)
    } else {
        match op {
            Op::Neg => (s0, 0, false),
            Op::Add | Op::Sub => (args.iter().fold(Const, |s, a| join(s, a.shape)), 0, false),
            Op::Mul | Op::Div => {
                let (a, b) = (args[0].shape, args[1].shape);
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else if b == Const {
                    (a, 0, false)
                } else if op == Op::Mul && a == Const {
                    (b, 0, false)
                } else if b == Pwc && a != NonPwl {
                    (join(a, Pwc), 0, false)
                } else if op == Op::Mul && a == Pwc {
                    (join(b, Pwc), 0, false)
                } else {
                    (NonPwl, 0, true)
                }
            }
            Op::Pow | Op::Pwr | Op::Pwrs => {
                let (a, b) = (args[0], args[1]);
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else if all_discrete {
                    (Pwc, 0, false)
                } else if b.shape == Const && b.konst == Some(0.0) {
                    (Const, 0, false)
                } else if b.shape == Const && b.konst == Some(1.0) {
                    match (op, a.shape) {
                        (Op::Pwr, Affine | Pwl) => (Pwl, 1, false),
                        _ => (a.shape, 0, false),
                    }
                } else {
                    (NonPwl, 0, true)
                }
            }
            Op::Eq | Op::Ne | Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                let j = args.iter().fold(Const, |s, a| join(s, a.shape));
                let (s, c) = discrete_of(j, false);
                (s, c, false)
            }
            Op::Not | Op::And | Op::Or | Op::Xor => {
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else {
                    let c = args.iter().map(|a| discrete_of(a.shape, a.boolish).1).sum();
                    (Pwc, c, false)
                }
            }
            Op::If => {
                let c = args[0];
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else {
                    let (cs, cc) = discrete_of(c.shape, c.boolish);
                    (join(join(cs, args[1].shape), args[2].shape), cc, false)
                }
            }
            Op::Abs | Op::Uramp => match s0 {
                Affine | Pwl => (Pwl, 1, false),
                s => (s, 0, false),
            },
            Op::Sgn | Op::U | Op::Stp | Op::Buf | Op::Inv => {
                let (s, c) = discrete_of(s0, false);
                (s, c, false)
            }
            Op::Int | Op::Floor | Op::Ceil | Op::Round => {
                let (s, c) = discrete_of(s0, false);
                out.stair = c > 0;
                (s, c, false)
            }
            Op::Min | Op::Max | Op::Limit => {
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else {
                    let j = args.iter().fold(Const, |s, a| join(s, a.shape));
                    let nvar = args.len() as u32 - 1;
                    match j {
                        Affine | Pwl => (Pwl, nvar, false),
                        s => (s, 0, false),
                    }
                }
            }
            Op::Table => {
                let x = args[0];
                let ys_const = args[1..].iter().all(|a| a.shape == Const);
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else if !ys_const {
                    if all_discrete {
                        (Pwc, 0, false)
                    } else {
                        (NonPwl, 0, true)
                    }
                } else {
                    match x.shape {
                        Affine | Pwl => (Pwl, (args.len() as u32 - 1) / 2, false),
                        s => (s, 0, false),
                    }
                }
            }
            Op::Sdt => {
                out.stateful = true;
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else {
                    // a new state y' = f(x): affine in the extended state
                    (Affine, 0, false)
                }
            }
            Op::Ddt => {
                out.stateful = true;
                match s0 {
                    Affine => (Affine, 0, false),
                    NonPwl => (NonPwl, 0, false),
                    _ => (NonPwl, 0, true),
                }
            }
            Op::Delay | Op::Hold => {
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else {
                    (NonPwl, 0, true)
                }
            }
            // smooth functions
            _ => {
                if any_nonpwl {
                    (NonPwl, 0, false)
                } else if all_discrete {
                    (Pwc, 0, false)
                } else {
                    (NonPwl, 0, true)
                }
            }
        }
    };
    out.shape = shape;
    out.corners = corners;
    if nonpwl_here {
        out.origin = Some(idiom(op, args));
    }
    out.boolish = matches!(
        op,
        Op::Eq
            | Op::Ne
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::Not
            | Op::And
            | Op::Or
            | Op::Xor
            | Op::U
            | Op::Stp
            | Op::Buf
            | Op::Inv
    ) || (op == Op::If && args[1].boolish && args[2].boolish);
    out.stair |= args.iter().any(|a| a.stair);
    out.stateful |= args.iter().any(|a| a.stateful);
    out.dynamic =
        args.iter().any(|a| a.dynamic) || matches!(op, Op::Sdt | Op::Ddt | Op::Delay | Op::Hold);
    out.input = if shape == Const {
        Input::None
    } else {
        match merge_inputs(args) {
            Input::Many if shape == Affine => Input::One(self_id),
            i => i,
        }
    };
    out
}

/// Info of every node of `pool` (operands precede users).
pub fn analyze(pool: &ExprPool) -> Vec<Info> {
    let mut out: Vec<Info> = Vec::with_capacity(pool.nodes.len());
    for (i, n) in pool.nodes.iter().enumerate() {
        let info = match n {
            ExprNode::Const(v) => Info::konst(*v),
            ExprNode::Leaf(l) => match l {
                Leaf::V(0) | Leaf::Branch(0) => Info::konst(0.0),
                Leaf::V(_) | Leaf::Branch(_) | Leaf::DeviceCurrent(_) | Leaf::X => {
                    Info::unknown(i as u32)
                }
                Leaf::Time => Info::time(),
                Leaf::Temp | Leaf::S => Info::param(),
            },
            ExprNode::Op(op, args) => {
                let a: Vec<&Info> = args.iter().map(|&a| &out[a as usize]).collect();
                combine(*op, &a, i as u32)
            }
        };
        out.push(info);
    }
    out
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verdict {
    /// Piecewise linear as written.
    Exact,
    /// Piecewise linear after replacing smooth single-input sub-expressions by 1-D fits.
    Fit1D,
    Nonlinear,
}

#[derive(Clone, Debug)]
pub struct RootClass {
    pub verdict: Verdict,
    /// Shape of the root (after fits for `Fit1D`).
    pub shape: Shape,
    pub corners: u32,
    /// Number of 1-D fits needed.
    pub fits: u32,
    pub stair: bool,
    pub stateful: bool,
    /// Uses `time` with unknowns (time-varying coefficients or switched waveforms).
    pub time: bool,
    /// For `Fit1D`: idioms inside the fitted sub-expressions; for `Nonlinear`: the idioms that
    /// remain after fits (multi-input), with their node.
    pub idioms: Vec<(String, ExprId)>,
}

/// Classify the expression rooted at `root`, given `analyze(pool)`.
pub fn classify_root(pool: &ExprPool, infos: &[Info], root: ExprId) -> RootClass {
    let mut after: std::collections::HashMap<ExprId, Info> = Default::default();
    let top = fit(pool, infos, root, &mut after);
    // corner sum and idioms over the after-fit DAG
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    let (mut corners, mut fits) = (0u32, 0u32);
    let mut idioms: Vec<(String, ExprId)> = Vec::new();
    let mut fit_idioms: Vec<(String, ExprId)> = Vec::new();
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let info = after.get(&id).unwrap_or(&infos[id as usize]);
        corners = corners.saturating_add(info.corners);
        if info.fitted {
            fits += 1;
            collect_origins(pool, infos, id, &mut fit_idioms);
            continue;
        }
        if info.shape == Shape::NonPwl {
            if let Some(o) = &info.origin {
                idioms.push((o.clone(), id));
            }
        }
        if let ExprNode::Op(_, args) = pool.get(id) {
            stack.extend(args.iter().copied());
        }
    }
    let verdict = if !top.shape.is_pwl() {
        Verdict::Nonlinear
    } else if fits > 0 {
        Verdict::Fit1D
    } else {
        Verdict::Exact
    };
    let info0 = &infos[root as usize];
    RootClass {
        verdict,
        shape: top.shape,
        corners,
        fits,
        stair: top.stair || info0.stair,
        stateful: info0.stateful,
        time: info0.time && info0.shape.has_unknowns(),
        idioms: if verdict == Verdict::Fit1D {
            fit_idioms
        } else {
            idioms
        },
    }
}

fn collect_origins(pool: &ExprPool, infos: &[Info], root: ExprId, out: &mut Vec<(String, ExprId)>) {
    let mut seen = std::collections::HashSet::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if !seen.insert(id) {
            continue;
        }
        let info = &infos[id as usize];
        if let Some(o) = &info.origin {
            out.push((o.clone(), id));
        }
        if info.shape == Shape::NonPwl {
            if let ExprNode::Op(_, args) = pool.get(id) {
                stack.extend(args.iter().copied());
            }
        }
    }
}

/// Top-down: replace maximal smooth single-input, time-free sub-expressions by 1-D fits.
fn fit(
    pool: &ExprPool,
    infos: &[Info],
    id: ExprId,
    memo: &mut std::collections::HashMap<ExprId, Info>,
) -> Info {
    let info = &infos[id as usize];
    if info.shape != Shape::NonPwl {
        return info.clone();
    }
    if let Some(m) = memo.get(&id) {
        return m.clone();
    }
    let r = if matches!(info.input, Input::One(_)) && !info.time && !info.dynamic {
        Info {
            shape: Shape::Pwl,
            input: info.input,
            time: false,
            konst: None,
            boolish: false,
            corners: FIT_CORNERS,
            stair: false,
            stateful: info.stateful,
            dynamic: false,
            origin: None,
            fitted: true,
        }
    } else {
        match pool.get(id) {
            ExprNode::Op(op, args) => {
                let a: Vec<Info> = args.iter().map(|&a| fit(pool, infos, a, memo)).collect();
                let refs: Vec<&Info> = a.iter().collect();
                let mut c = combine(*op, &refs, id);
                c.fitted = false;
                c
            }
            _ => info.clone(),
        }
    };
    memo.insert(id, r.clone());
    r
}

/// Short text of the sub-expression at `id` (for reports), at most `max` characters.
pub fn render(pool: &ExprPool, id: ExprId, name: &dyn Fn(&Leaf) -> String, max: usize) -> String {
    let mut s = String::new();
    render_into(pool, id, name, max, &mut s);
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
        s.push('…');
    }
    s
}

fn render_into(
    pool: &ExprPool,
    id: ExprId,
    name: &dyn Fn(&Leaf) -> String,
    max: usize,
    s: &mut String,
) {
    if s.len() > max {
        return;
    }
    match pool.get(id) {
        ExprNode::Const(v) => s.push_str(&format!("{v}")),
        ExprNode::Leaf(l) => s.push_str(&name(l)),
        ExprNode::Op(op, args) => {
            let infix = match op {
                Op::Add => Some("+"),
                Op::Sub => Some("-"),
                Op::Mul => Some("*"),
                Op::Div => Some("/"),
                Op::Pow => Some("**"),
                Op::Lt => Some("<"),
                Op::Le => Some("<="),
                Op::Gt => Some(">"),
                Op::Ge => Some(">="),
                Op::Eq => Some("=="),
                Op::Ne => Some("!="),
                Op::And => Some("&"),
                Op::Or => Some("|"),
                _ => None,
            };
            match (infix, args.len()) {
                (Some(o), 2) => {
                    s.push('(');
                    render_into(pool, args[0], name, max, s);
                    s.push_str(o);
                    render_into(pool, args[1], name, max, s);
                    s.push(')');
                }
                _ => {
                    s.push_str(if *op == Op::Neg { "-" } else { "" });
                    if *op != Op::Neg {
                        s.push_str(&op_name(*op));
                    }
                    s.push('(');
                    for (k, &a) in args.iter().enumerate() {
                        if k > 0 {
                            s.push(',');
                        }
                        render_into(pool, a, name, max, s);
                    }
                    s.push(')');
                }
            }
        }
    }
}
