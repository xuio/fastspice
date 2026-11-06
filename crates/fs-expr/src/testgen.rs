//! Deterministic random expressions over the full op set incl. domain edges, for the T0 ≡ T1
//! tests here and the T2 (fs-exprjit) differential tests. Not part of the engine.

use fs_ir::{ExprId, ExprNode, ExprPool, Leaf, Op};

use crate::prim;

/// xorshift64* (tests only; deterministic).
pub struct Rng(u64);
impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub const EDGES: &[f64] = &[
    0.0,
    -0.0,
    0.5,
    1.0,
    -1.0,
    2.0,
    -2.0,
    1e-30,
    -1e-30,
    1.5,
    0.25,
    3.0,
    1e300,
    -1e300,
    1e200,
    460.0,
    800.0,
    prim::LN_EPS_X,
    1.0000001,
    0.9999999,
    -0.5,
    7.0,
    f64::INFINITY,
    f64::NEG_INFINITY,
    f64::NAN,
    5e-324,
    710.0,
    -710.0,
    1e-200,
    0.5000000000000001,
    22.0,
];

pub fn value(r: &mut Rng) -> f64 {
    match r.below(3) {
        0 => EDGES[r.below(EDGES.len())],
        1 => (r.unit() - 0.5) * 8.0,
        _ => (r.unit() - 0.5) * 2.0,
    }
}

pub const ALL_OPS: &[Op] = &[
    Op::Neg,
    Op::Add,
    Op::Sub,
    Op::Mul,
    Op::Div,
    Op::Pow,
    Op::Eq,
    Op::Ne,
    Op::Lt,
    Op::Le,
    Op::Gt,
    Op::Ge,
    Op::Not,
    Op::And,
    Op::Or,
    Op::Xor,
    Op::If,
    Op::Abs,
    Op::Sqrt,
    Op::Exp,
    Op::Ln,
    Op::Log10,
    Op::Sin,
    Op::Cos,
    Op::Tan,
    Op::Asin,
    Op::Acos,
    Op::Atan,
    Op::Atan2,
    Op::Sinh,
    Op::Cosh,
    Op::Tanh,
    Op::Asinh,
    Op::Acosh,
    Op::Atanh,
    Op::Hypot,
    Op::Min,
    Op::Max,
    Op::Limit,
    Op::Table,
    Op::Pwr,
    Op::Pwrs,
    Op::Sgn,
    Op::U,
    Op::Uramp,
    Op::Int,
    Op::Floor,
    Op::Ceil,
    Op::Round,
    Op::Buf,
    Op::Inv,
    Op::Stp,
];

pub const LEAVES: &[Leaf] = &[
    Leaf::V(1),
    Leaf::V(2),
    Leaf::V(3),
    Leaf::Branch(7),
    Leaf::Time,
    Leaf::Temp,
    Leaf::V(0),
];

/// Random expression into `pool`; constants are pushed per use (hash-consing is the front end's
/// business), leaves are shared through `leaf_ids` like a hash-consed pool.
pub fn gen_expr(
    r: &mut Rng,
    pool: &mut ExprPool,
    leaf_ids: &mut Vec<(Leaf, ExprId)>,
    depth: u32,
) -> ExprId {
    if depth == 0 || r.below(4) == 0 {
        if r.below(3) == 0 {
            return pool.push(ExprNode::Const(value(r)));
        }
        let l = LEAVES[r.below(LEAVES.len())];
        if let Some(&(_, id)) = leaf_ids.iter().find(|(x, _)| *x == l) {
            return id;
        }
        let id = pool.push(ExprNode::Leaf(l));
        leaf_ids.push((l, id));
        return id;
    }
    let op = ALL_OPS[r.below(ALL_OPS.len())];
    let n = match prim::arity(op) {
        Some(n) => n,
        None => 1 + 2 * (1 + r.below(4)),
    };
    let mut args = Vec::with_capacity(n);
    for k in 0..n {
        if op == Op::Table && k > 0 {
            // points: constants or time (tangent-free)
            args.push(if r.below(5) == 0 {
                gen_leaf(pool, leaf_ids, Leaf::Time)
            } else {
                pool.push(ExprNode::Const(value(r)))
            });
        } else if op == Op::Pow && k == 1 && r.below(2) == 0 {
            // constant integer exponents exercise PowInt
            args.push(pool.push(ExprNode::Const((r.below(7) as f64) - 3.0)));
        } else {
            args.push(gen_expr(r, pool, leaf_ids, depth - 1));
        }
    }
    // occasionally reuse an existing subexpression (DAG sharing)
    if r.below(6) == 0 && !args.is_empty() {
        let k = r.below(args.len());
        if op != Op::Table || k == 0 {
            args[k] = r.below(pool.nodes.len()) as ExprId;
        }
    }
    pool.push(ExprNode::Op(op, args))
}

pub fn gen_leaf(pool: &mut ExprPool, leaf_ids: &mut Vec<(Leaf, ExprId)>, l: Leaf) -> ExprId {
    if let Some(&(_, id)) = leaf_ids.iter().find(|(x, _)| *x == l) {
        return id;
    }
    let id = pool.push(ExprNode::Leaf(l));
    leaf_ids.push((l, id));
    id
}

pub fn par_value(l: Leaf, t: f64, temp: f64) -> f64 {
    match l {
        Leaf::Time => t,
        Leaf::Temp => temp,
        _ => 0.0,
    }
}

/// One random case: 1–2 roots of depth 2–6 (the generator of `t0_equals_t1_random`).
pub fn random_case(r: &mut Rng) -> (ExprPool, Vec<ExprId>) {
    let mut pool = ExprPool::default();
    let mut leaves = Vec::new();
    let n_roots = 1 + r.below(2);
    let roots = (0..n_roots)
        .map(|_| {
            let depth = 2 + r.below(5) as u32;
            gen_expr(r, &mut pool, &mut leaves, depth)
        })
        .collect();
    (pool, roots)
}

/// One random `uplim`/`dnlim` (not in [`gen_expr`]'s op set) over random operands (constants
/// incl. a zero and a negative band, or random subexpressions), sometimes nested in a product,
/// plus sometimes a second random root.
pub fn random_lim_case(r: &mut Rng) -> (ExprPool, Vec<ExprId>) {
    let mut pool = ExprPool::default();
    let mut leaves = Vec::new();
    let op = if r.below(2) == 0 {
        Op::Uplim
    } else {
        Op::Dnlim
    };
    let args: Vec<ExprId> = (0..3)
        .map(|k| {
            if k > 0 && r.below(3) == 0 {
                pool.push(ExprNode::Const(match r.below(4) {
                    0 => 0.0,
                    1 => -0.5,
                    _ => value(r),
                }))
            } else {
                gen_expr(r, &mut pool, &mut leaves, 2)
            }
        })
        .collect();
    let mut root = pool.push(ExprNode::Op(op, args));
    if r.below(2) == 0 {
        let other = gen_expr(r, &mut pool, &mut leaves, 2);
        root = pool.push(ExprNode::Op(Op::Mul, vec![root, other]));
    }
    let mut roots = vec![root];
    if r.below(3) == 0 {
        roots.push(gen_expr(r, &mut pool, &mut leaves, 3));
    }
    (pool, roots)
}

/// One random expression with stateful calls (`ddt`, `sdt` with 1–3 operands, `delay` with 2–3
/// and a constant or computed delay), some nested in other calls and in `if` arms, combined
/// with plain random subexpressions (for [`crate::Canon::with_state`]).
pub fn random_state_case(r: &mut Rng) -> (ExprPool, ExprId) {
    let mut pool = ExprPool::default();
    let mut leaves = Vec::new();
    let mut calls: Vec<ExprId> = Vec::new();
    for _ in 0..1 + r.below(4) {
        let sub = |r: &mut Rng, pool: &mut ExprPool, leaves: &mut Vec<(Leaf, ExprId)>| {
            let d = 1 + r.below(3) as u32;
            gen_expr(r, pool, leaves, d)
        };
        // the integrand/argument: plain, or an earlier call (nesting)
        let x = if !calls.is_empty() && r.below(3) == 0 {
            calls[r.below(calls.len())]
        } else {
            sub(r, &mut pool, &mut leaves)
        };
        let call = match r.below(3) {
            0 => pool.push(ExprNode::Op(Op::Ddt, vec![x])),
            1 => {
                let mut a = vec![x];
                for _ in 0..r.below(3) {
                    a.push(sub(r, &mut pool, &mut leaves));
                }
                pool.push(ExprNode::Op(Op::Sdt, a))
            }
            _ => {
                let td = if r.below(2) == 0 {
                    pool.push(ExprNode::Const(1e-6 * (1.0 + r.unit())))
                } else {
                    let e = sub(r, &mut pool, &mut leaves);
                    // a constant delay must be positive (declined otherwise)
                    match pool.nodes[e as usize] {
                        ExprNode::Const(v) if !(v > 0.0 && v.is_finite()) => {
                            pool.push(ExprNode::Const(1e-6))
                        }
                        _ => e,
                    }
                };
                let mut a = vec![x, td];
                if r.below(3) == 0 {
                    a.push(pool.push(ExprNode::Const(1e-3)));
                }
                pool.push(ExprNode::Op(Op::Delay, a))
            }
        };
        calls.push(call);
    }
    // combine: sums, products and if() arms over the calls and plain subexpressions
    let mut acc = calls[0];
    for &c in &calls[1..] {
        acc = match r.below(3) {
            0 => pool.push(ExprNode::Op(Op::Add, vec![acc, c])),
            1 => pool.push(ExprNode::Op(Op::Mul, vec![acc, c])),
            _ => {
                let cond = gen_expr(r, &mut pool, &mut leaves, 2);
                let (a, b) = if r.below(2) == 0 { (acc, c) } else { (c, acc) };
                pool.push(ExprNode::Op(Op::If, vec![cond, a, b]))
            }
        };
    }
    if r.below(3) == 0 {
        let cond = gen_expr(r, &mut pool, &mut leaves, 2);
        let other = gen_expr(r, &mut pool, &mut leaves, 2);
        acc = pool.push(ExprNode::Op(Op::If, vec![cond, other, acc]));
    }
    (pool, acc)
}

/// Constant slots for `lanes` instances of one shape: per slot either the same value in every
/// lane (uniform) or a random value per lane; lane 0 keeps the canonical values.
pub fn lane_consts(r: &mut Rng, consts: &[f64], lanes: usize) -> Vec<Vec<f64>> {
    let mut out = vec![consts.to_vec(); lanes];
    for s in 0..consts.len() {
        if r.below(2) == 0 {
            for l in out.iter_mut().skip(1) {
                l[s] = value(r);
            }
        }
    }
    out
}
