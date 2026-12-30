//! Where an expression jumps or bends (harmonic balance looks between its time samples with it).
//!
//! A [`Guard`] is a number `u` inside the expression and the values of `u` at which the
//! expression changes its law: `a - b` of a comparison at 0, the argument of `floor` at every
//! whole number, the argument of a table at its points. At a jump the expression has two values;
//! [`Events::sides`] gives both, with all other guards as they are, so two jumps that cancel at
//! the same place are still two. Functions that are smooth but can be steep (`tanh`, `exp`) have
//! guards too: steps of their argument between which they are well behaved.
//!
//! A diagnostic beside the solution: nothing here is used by a load.
#![forbid(unsafe_code)]

use fs_ir::Op;
use fs_spec::{fmax, fmin};

use crate::canon::{CNode, Canon};
use crate::prim::{self, truth};
use crate::range::{self, Range};
use crate::{EvalOut, T0};

/// At which values of `u` the law changes.
#[derive(Clone, Debug, PartialEq)]
enum Steps {
    At(f64),
    /// Every whole number, plus this.
    Whole(f64),
    /// The points of a table with constant points, ascending.
    Points(Vec<f64>),
    /// Steps of the argument of a smooth function.
    Smooth(&'static [f64]),
}

/// How `u` is made of the operands of its node.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Of {
    Arg(usize),
    /// Difference of two operands.
    Diff(usize, usize),
    /// `limit`: distance to the lower and to the upper bound.
    Low,
    High,
    /// `uplim`, `dnlim`: distance to the knee in units of `z`.
    Knee,
}

/// One place of a law ([module docs](self)).
#[derive(Clone, Debug, PartialEq)]
pub struct Guard {
    node: u32,
    of: Of,
    steps: Steps,
    /// The value can jump there; else it only bends (or is smooth).
    pub jumps: bool,
}

impl Guard {
    /// Smooth, only steep: of interest where `u` moves by more than about 1.
    pub fn smooth(&self) -> bool {
        matches!(self.steps, Steps::Smooth(_))
    }

    /// Does `u` stand on a step?
    fn on(&self, u: f64) -> bool {
        match &self.steps {
            Steps::At(t) => u == *t,
            Steps::Whole(d) => (u - d).floor() == u - d,
            Steps::Points(p) => p.contains(&u),
            Steps::Smooth(_) => false,
        }
    }

    /// The steps that lie between two values of `u`, in the order from `a` to `b`: those with
    /// `a < t <= b` upwards, and `b < t <= a` downwards, so that a step on a sample belongs to one
    /// side of it. `None`: more than `most`.
    pub fn between(&self, a: f64, b: f64, most: usize) -> Option<Vec<f64>> {
        let (lo, hi) = (fmin(a, b), fmax(a, b));
        let mut t: Vec<f64> = match &self.steps {
            Steps::At(t) => (lo < *t && *t <= hi).then_some(*t).into_iter().collect(),
            Steps::Whole(d) => {
                let (from, to) = ((lo - d).floor() + 1.0, (hi - d).floor());
                if !(to - from < most as f64) {
                    return None;
                }
                (0..)
                    .map(|k| from + f64::from(k))
                    .take_while(|n| *n <= to)
                    .map(|n| n + d)
                    .collect()
            }
            Steps::Points(p) => {
                let at = |v: f64| p.partition_point(|t| *t <= v);
                p[at(lo)..at(hi)].to_vec()
            }
            Steps::Smooth(p) => (p.iter().copied())
                .filter(|t| lo < *t && *t <= hi)
                .collect(),
        };
        if a > b {
            t.reverse();
        }
        (t.len() <= most).then_some(t)
    }
}

/// Between two neighbours `tanh` and the functions of its family are integrated by a few points.
const ROUND: [f64; 21] = [
    -40.0, -28.0, -20.0, -14.0, -10.0, -7.0, -5.0, -3.0, -2.0, -1.0, 0.0, 1.0, 2.0, 3.0, 5.0, 7.0,
    10.0, 14.0, 20.0, 28.0, 40.0,
];
/// `atan` and `asinh` come to rest slowly.
const SLOW: [f64; 21] = [
    -1024.0, -256.0, -64.0, -32.0, -16.0, -8.0, -4.0, -2.0, -1.0, -0.5, 0.0, 0.5, 1.0, 2.0, 4.0,
    8.0, 16.0, 32.0, 64.0, 256.0, 1024.0,
];

/// An expression with its guards.
pub struct Events {
    c: Canon,
    guards: Vec<Guard>,
    t0: T0,
    out: EvalOut,
    val: Vec<f64>,
}

/// The expression at one place.
#[derive(Clone, Debug, Default)]
pub struct Here {
    /// Not a number: no value there.
    pub f: f64,
    /// Slopes by the variables.
    pub df: Vec<f64>,
    /// Per guard: `u`.
    pub u: Vec<f64>,
    /// `f` with every guard that stands exactly on a step just above it, as [`Guard::between`]
    /// counts it (at 0, `sgn` has neither of its two values).
    pub above: f64,
}

impl Events {
    /// `None`: it has calls with a memory (`ddt`, `idt`, `delay`).
    pub fn new(c: &Canon) -> Option<Events> {
        if !c.calls.is_empty() || c.n_pseudo > 0 || c.roots.len() != 1 {
            return None;
        }
        Some(Events {
            guards: guards(c),
            t0: T0::new(c),
            out: EvalOut::default(),
            val: vec![0.0; c.nodes.len()],
            c: c.clone(),
        })
    }

    pub fn canon(&self) -> &Canon {
        &self.c
    }

    pub fn guards(&self) -> &[Guard] {
        &self.guards
    }

    /// The value, its slopes and every guard.
    pub fn at(&mut self, vars: &[f64], pars: &[f64]) -> Here {
        self.t0.eval(&self.c, vars, pars, &mut self.out);
        self.natural(vars, pars);
        let bad = self.out.flags[0] || self.out.tans.iter().any(|t| t.is_nan());
        let f = if bad {
            fs_spec::NAN
        } else {
            self.out.values[0]
        };
        let u: Vec<f64> = self.guards.iter().map(|g| self.u(g)).collect();
        let mut on: Vec<(usize, f64, bool)> = (self.guards.iter().zip(&u).enumerate())
            .filter(|(_, (g, u))| g.on(**u))
            .map(|(g, (_, &u))| (g, u, true))
            .collect();
        let df = self.out.tans.clone();
        // (one that rests there, as `max(x, 0) > 0` does, has its value: it is not passing)
        on.retain(|o| self.slopes(o.0, vars, pars).iter().any(|d| *d != 0.0));
        let mut above = f;
        if !on.is_empty() {
            self.forced(vars, pars, &on);
            above = self.val[self.c.roots[0] as usize];
            self.natural(vars, pars);
        }
        Here { f, df, u, above }
    }

    /// Slopes of the guard `g` by the variables.
    pub fn slopes(&mut self, g: usize, vars: &[f64], pars: &[f64]) -> Vec<f64> {
        self.t0.eval(&self.c, vars, pars, &mut self.out);
        self.natural(vars, pars);
        let g = &self.guards[g];
        let CNode::Op(op, a) = &self.c.nodes[g.node as usize] else {
            return Vec::new();
        };
        let (op, a) = (*op, a.clone());
        let of = g.of;
        let v: Vec<f64> = a.iter().map(|&a| self.val[a as usize]).collect();
        let mut d: Vec<Vec<f64>> = Vec::with_capacity(a.len());
        for &a in a.iter().take(3) {
            d.push(self.t0.slopes_of(&self.c, vars, pars, a));
        }
        let lower = |low: bool| if (v[1] < v[2]) == low { 1 } else { 2 };
        (0..self.c.n_vars())
            .map(|j| match of {
                Of::Arg(q) => d[q][j],
                Of::Diff(p, q) if q < 3 => d[p][j] - d[q][j],
                Of::Diff(p, _) => d[p][j],
                Of::Low => d[0][j] - d[lower(true)][j],
                Of::High => d[0][j] - d[lower(false)][j],
                Of::Knee => {
                    let k = if op == Op::Uplim {
                        d[1][j] - d[2][j]
                    } else {
                        d[1][j] + d[2][j]
                    };
                    let z = if v[2] == 0.0 { 1.0 } else { v[2] };
                    (d[0][j] - k) / z
                }
            })
            .collect()
    }

    /// Bounds of every guard while the variables are inside `vars` ([`crate::range`]); `None`: in an
    /// arm that is never taken there.
    pub fn ranges(&self, vars: &[Range], pars: &[f64]) -> Vec<Option<Range>> {
        let v = range::nodes(&self.c, vars, pars);
        let live = range::live(&self.c, &v);
        (self.guards.iter())
            .map(|g| {
                if !live[g.node as usize] {
                    return None;
                }
                let CNode::Op(_, a) = &self.c.nodes[g.node as usize] else {
                    return Some(range::ALL);
                };
                let at = |q: usize| v[a[q] as usize];
                let less = |a: Range, b: Range| (a.0 - b.1, a.1 - b.0);
                let two = |f: fn(f64, f64) -> f64, a: Range, b: Range| (f(a.0, b.0), f(a.1, b.1));
                Some(match g.of {
                    Of::Arg(q) => at(q),
                    Of::Diff(p, q) if a[p] == a[q] => (0.0, 0.0),
                    Of::Diff(p, q) => less(at(p), at(q)),
                    Of::Low => less(at(0), two(fmin, at(1), at(2))),
                    Of::High => less(at(0), two(fmax, at(1), at(2))),
                    // (smooth: looked at in another way)
                    Of::Knee => range::ALL,
                })
            })
            .map(|r| {
                r.map(|r| {
                    if r.0.is_nan() || r.1.is_nan() {
                        range::ALL
                    } else {
                        r
                    }
                })
            })
            .collect()
    }

    /// The values with guard `g` just below and just above its step `t`. `held`: other guards that
    /// are held on one side of a step: `(guard, step, above)`.
    pub fn sides(
        &mut self,
        vars: &[f64],
        pars: &[f64],
        (g, t): (usize, f64),
        held: &[(usize, f64, bool)],
    ) -> [f64; 2] {
        [false, true].map(|above| {
            let mut all = held.to_vec();
            all.push((g, t, above));
            self.forced(vars, pars, &all);
            self.val[self.c.roots[0] as usize]
        })
    }

    fn natural(&mut self, vars: &[f64], pars: &[f64]) {
        self.forced(vars, pars, &[]);
    }

    fn u(&self, g: &Guard) -> f64 {
        let CNode::Op(op, a) = &self.c.nodes[g.node as usize] else {
            return 0.0;
        };
        let v = |q: usize| self.val[a[q] as usize];
        match g.of {
            Of::Arg(q) => v(q),
            Of::Diff(p, q) => v(p) - v(q),
            Of::Low => v(0) - fmin(v(1), v(2)),
            Of::High => v(0) - fmax(v(1), v(2)),
            Of::Knee => {
                let k = if *op == Op::Uplim {
                    v(1) - v(2)
                } else {
                    v(1) + v(2)
                };
                (v(0) - k) / if v(2) == 0.0 { 1.0 } else { v(2) }
            }
        }
    }

    /// Every node in the order of the pool; a node of `held` takes the value beside its step.
    fn forced(&mut self, vars: &[f64], pars: &[f64], held: &[(usize, f64, bool)]) {
        self.nodes(vars, pars, held, None);
    }

    /// What rounding can leave of the value, to first order: every node wrong in its last digit
    /// (Wilkinson, "Rounding Errors in Algebraic Processes", 1963). A law that is the small
    /// difference of large terms has much of it.
    pub fn rounding(&mut self, vars: &[f64], pars: &[f64]) -> f64 {
        // (a change that is itself far above the last digits, and small enough to be linear)
        const BY: f64 = 1e-9;
        let root = self.c.roots[0] as usize;
        self.forced(vars, pars, &[]);
        let f = self.val[root];
        // (numbers of the deck are what they are)
        let made = |n: &CNode| !matches!(n, CNode::Const(_) | CNode::Par(_) | CNode::SPar(_));
        let nodes: Vec<usize> = (0..=root).filter(|&i| made(&self.c.nodes[i])).collect();
        let sum = nodes.into_iter().fold(0.0, |s, i| {
            self.nodes(vars, pars, &[], Some((i, 1.0 + BY)));
            s + (self.val[root] - f).abs()
        });
        self.forced(vars, pars, &[]);
        sum / BY * f64::EPSILON
    }

    /// [`Events::forced`]; `wrong`: a node, and the factor by which it is wrong.
    fn nodes(
        &mut self,
        vars: &[f64],
        pars: &[f64],
        held: &[(usize, f64, bool)],
        wrong: Option<(usize, f64)>,
    ) {
        let c = &self.c;
        let mut arg: Vec<f64> = Vec::new();
        let mut scratch = Vec::new();
        for (i, n) in c.nodes.iter().enumerate() {
            let v = match n {
                CNode::Var(k) => vars[*k as usize],
                CNode::Par(k) => pars[*k as usize],
                CNode::SPar(k) => pars[c.pars.len() + *k as usize],
                CNode::Const(s) => c.consts[*s as usize],
                CNode::Pseudo { value, .. } => self.val[*value as usize],
                CNode::PowInt(a, b, _) => {
                    prim::pow_int(self.val[*a as usize], self.val[*b as usize])
                }
                CNode::Op(op, a) => {
                    arg.clear();
                    arg.extend(a.iter().map(|&a| self.val[a as usize]));
                    for &(g, t, above) in held {
                        let g = &self.guards[g];
                        if g.node as usize == i {
                            beside(*op, g.of, t, above, &mut arg);
                        }
                    }
                    match op {
                        Op::If => arg[if truth(arg[0]) { 1 } else { 2 }],
                        Op::Table => prim::table(arg[0], &arg[1..], &mut scratch).0,
                        op => prim::eval(*op, &arg),
                    }
                }
            };
            self.val[i] = match wrong {
                Some((at, by)) if at == i => v * by,
                _ => v,
            };
        }
    }
}

/// The operands of a node just below or above the step `t` of its guard.
fn beside(op: Op, of: Of, t: f64, above: bool, arg: &mut [f64]) {
    let next = |t: f64| if above { t.next_up() } else { t.next_down() };
    match (op, of) {
        // the result of a comparison depends on the sign alone
        (Op::Lt | Op::Le | Op::Gt | Op::Ge | Op::Eq | Op::Ne, _) => {
            arg[0] = if above { 1.0 } else { -1.0 };
            arg[1] = 0.0;
        }
        (_, Of::Arg(q)) => arg[q] = next(t),
        // a point of a table; a bend, whose value is the same on both sides but for the last digit
        (_, Of::Diff(p, q)) => arg[p] = next(arg[q]),
        (_, Of::Low) => arg[0] = next(fmin(arg[1], arg[2])),
        (_, Of::High) => arg[0] = next(fmax(arg[1], arg[2])),
        (_, Of::Knee) => {}
    }
}

/// Is the value of the node 0 or 1 (nothing between)?
fn truth_valued(c: &Canon, n: u32) -> bool {
    use Op::*;
    match &c.nodes[n as usize] {
        CNode::Op(op, _) => matches!(
            op,
            Eq | Ne | Lt | Le | Gt | Ge | Not | And | Or | Xor | Buf | Inv | U | Stp
        ),
        CNode::Const(_) => true,
        _ => false,
    }
}

fn guards(c: &Canon) -> Vec<Guard> {
    use Op::*;
    let mut out = Vec::new();
    // Nodes that a step reads: a bend there can be where the law jumps (`max(x, 0) > 0`).
    let mut read = vec![false; c.nodes.len()];
    for (i, n) in c.nodes.iter().enumerate().rev() {
        if let CNode::Op(op, a) = n {
            let steps = matches!(
                op,
                Eq | Ne | Lt | Le | Gt | Ge | U | Stp | Sgn | Buf | Inv | Not | And | Or | Xor | If
            ) || matches!(op, Floor | Ceil | Int | Round | Table);
            if steps || read[i] {
                a.iter().for_each(|&a| read[a as usize] = true);
            }
        }
        if let (CNode::PowInt(a, _, _), true) = (n, read[i]) {
            read[*a as usize] = true;
        }
    }
    for (i, n) in c.nodes.iter().enumerate() {
        let CNode::Op(op, a) = n else {
            // a power with a whole exponent: a pole at a base of 0, no jump
            continue;
        };
        let mut put = |of: Of, steps: Steps, jumps: bool| {
            out.push(Guard {
                node: i as u32,
                of,
                steps,
                jumps,
            });
        };
        // (every operator by name: a new one has to be put here)
        match op {
            Eq | Ne | Lt | Le | Gt | Ge => put(Of::Diff(0, 1), Steps::At(0.0), true),
            U | Stp | Sgn => put(Of::Arg(0), Steps::At(0.0), true),
            Buf | Inv => put(Of::Arg(0), Steps::At(0.5), true),
            Not | And | Or | Xor => {
                for (q, &a) in a.iter().enumerate() {
                    if !truth_valued(c, a) {
                        put(Of::Arg(q), Steps::At(0.5), true);
                    }
                }
            }
            If => {
                if !truth_valued(c, a[0]) {
                    put(Of::Arg(0), Steps::At(0.5), true);
                }
            }
            Floor | Ceil | Int => put(Of::Arg(0), Steps::Whole(0.0), true),
            Round => put(Of::Arg(0), Steps::Whole(0.5), true),
            Table => {
                let fixed: Option<Vec<f64>> = (a[1..].iter().step_by(2))
                    .map(|&n| match &c.nodes[n as usize] {
                        CNode::Const(s) => Some(c.consts[*s as usize]),
                        _ => None,
                    })
                    .collect();
                if let Some(mut p) = fixed {
                    p.sort_by(f64::total_cmp);
                    p.dedup();
                    put(Of::Arg(0), Steps::Points(p), true);
                } else {
                    for q in (1..a.len()).step_by(2) {
                        put(Of::Diff(0, q), Steps::At(0.0), true);
                    }
                }
            }
            Min | Max => put(Of::Diff(0, 1), Steps::At(0.0), read[i]),
            Limit => {
                put(Of::Low, Steps::At(0.0), read[i]);
                put(Of::High, Steps::At(0.0), read[i]);
            }
            Abs | Uramp | Sqrt | Ln | Log10 | Pow | Pwr | Pwrs => {
                put(Of::Arg(0), Steps::At(0.0), read[i]);
            }
            Asin | Acos | Atanh => {
                put(Of::Arg(0), Steps::At(-1.0), false);
                put(Of::Arg(0), Steps::At(1.0), false);
            }
            Acosh => put(Of::Arg(0), Steps::At(1.0), false),
            Uplim | Dnlim => put(Of::Knee, Steps::Smooth(&ROUND), false),
            Exp | Sinh | Cosh | Tanh => put(Of::Arg(0), Steps::Smooth(&ROUND), false),
            Atan | Asinh => put(Of::Arg(0), Steps::Smooth(&SLOW), false),
            // by a turn where the second operand is negative, else by nothing
            Atan2 => put(Of::Arg(0), Steps::At(0.0), true),
            Neg | Add | Sub | Mul | Div | Sin | Cos | Tan | Hypot => {}
            Ddt | Sdt | Delay | Hold => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::{ExprNode, ExprPool, Leaf};

    /// `x`, `y` = variables 0, 1; constants as given.
    struct P(ExprPool);

    impl P {
        fn new() -> P {
            let mut p = ExprPool::default();
            p.push(ExprNode::Leaf(Leaf::V(1)));
            p.push(ExprNode::Leaf(Leaf::V(2)));
            P(p)
        }
        fn c(&mut self, v: f64) -> u32 {
            self.0.push(ExprNode::Const(v))
        }
        fn op(&mut self, op: Op, a: &[u32]) -> u32 {
            self.0.push(ExprNode::Op(op, a.to_vec()))
        }
        fn events(&self, root: u32) -> Events {
            Events::new(&Canon::new(&self.0, &[root]).unwrap()).unwrap()
        }
    }

    /// `(a + b) - a` has the last digits of `a`.
    #[test]
    fn rounding_is_that_of_the_large_terms() {
        let mut p = P::new();
        let sum = p.op(Op::Add, &[0, 1]);
        let r = p.op(Op::Sub, &[sum, 0]);
        let mut e = p.events(r);
        // the sum; the terms themselves: nothing of `a`, which cancels, and the value
        let of = e.rounding(&[1.0, 1e-12], &[]) / f64::EPSILON;
        assert!((of - 1.0).abs() < 1e-6, "{of}");
        let of = e.rounding(&[1.0, 3.0], &[]) / f64::EPSILON;
        assert!((of - 10.0).abs() < 1e-5, "{of}");
    }

    /// `5 u(x - y) - 5 u(-x - y)`: at x = y = 0 both jump, and the sum does not.
    #[test]
    fn jumps_that_cancel_are_two() {
        let mut p = P::new();
        let (n, d) = (p.op(Op::Neg, &[0]), p.op(Op::Sub, &[0, 1]));
        let s = p.op(Op::Sub, &[n, 1]);
        let (a, b, five) = (p.op(Op::U, &[d]), p.op(Op::U, &[s]), p.c(5.0));
        let (a, b) = (p.op(Op::Mul, &[five, a]), p.op(Op::Mul, &[five, b]));
        let r = p.op(Op::Sub, &[a, b]);
        let mut e = p.events(r);
        assert_eq!(e.guards().len(), 2);
        let h = e.at(&[0.0, 0.0], &[]);
        assert_eq!((h.f, &h.u), (0.0, &vec![0.0, 0.0]));
        assert_eq!(e.slopes(0, &[0.0, 0.0], &[]), [1.0, -1.0]);
        assert_eq!(e.slopes(1, &[0.0, 0.0], &[]), [-1.0, -1.0]);
        for (g, step, other) in [(0, 5.0, 1), (1, -5.0, 0)] {
            for above in [false, true] {
                let [lo, hi] = e.sides(&[0.0, 0.0], &[], (g, 0.0), &[(other, 0.0, above)]);
                assert_eq!(hi - lo, step);
            }
        }
    }

    #[test]
    fn steps_between_two_values() {
        let g = |steps| Guard {
            node: 0,
            of: Of::Arg(0),
            steps,
            jumps: true,
        };
        let w = g(Steps::Whole(0.0));
        assert_eq!(w.between(0.2, 3.0, 9), Some(vec![1.0, 2.0, 3.0]));
        assert_eq!(w.between(3.0, 0.2, 9), Some(vec![3.0, 2.0, 1.0]));
        assert_eq!(w.between(3.0, 3.9, 9), Some(vec![]));
        assert_eq!(w.between(-0.5, 0.5, 9), Some(vec![0.0]));
        assert_eq!(w.between(0.0, 1e9, 9), None);
        assert_eq!(
            g(Steps::Whole(0.5)).between(0.0, 2.0, 9),
            Some(vec![0.5, 1.5])
        );
        assert_eq!(g(Steps::At(0.0)).between(-1.0, 0.0, 9), Some(vec![0.0]));
        assert_eq!(g(Steps::At(0.0)).between(0.0, 1.0, 9), Some(vec![]));
        assert_eq!(g(Steps::At(0.0)).between(1.0, 0.0, 9), Some(vec![]));
        assert_eq!(g(Steps::At(0.0)).between(0.0, -1.0, 9), Some(vec![0.0]));
        let t = g(Steps::Points(vec![1.0, 2.0, 5.0]));
        assert_eq!(t.between(1.0, 5.0, 9), Some(vec![2.0, 5.0]));
    }

    /// Quantizer, a table with a vertical step, an `if` with a number as its condition.
    #[test]
    fn values_beside_a_step() {
        let mut p = P::new();
        let f = p.op(Op::Floor, &[0]);
        let mut e = p.events(f);
        assert_eq!(e.sides(&[3.0, 0.0], &[], (0, 3.0), &[]), [2.0, 3.0]);
        let k: Vec<u32> = [0.0, 0.0, 1.0, 1.0, 1.0, 4.0, 2.0, 5.0]
            .iter()
            .map(|&v| p.c(v))
            .collect();
        let mut a = vec![0];
        a.extend(k);
        let t = p.op(Op::Table, &a);
        let mut e = p.events(t);
        let [lo, hi] = e.sides(&[1.0, 0.0], &[], (0, 1.0), &[]);
        assert!(
            (lo - 1.0).abs() < 1e-12 && (hi - 4.0).abs() < 1e-12,
            "{lo} {hi}"
        );
        let (one, two) = (p.c(1.0), p.c(2.0));
        let i = p.op(Op::If, &[0, one, two]);
        let mut e = p.events(i);
        assert_eq!(e.sides(&[0.5, 0.0], &[], (0, 0.5), &[]), [2.0, 1.0]);
        // a comparison for equality has the same value on both sides
        let q = p.op(Op::Eq, &[0, 1]);
        let mut e = p.events(q);
        assert_eq!(e.sides(&[1.0, 1.0], &[], (0, 0.0), &[]), [0.0, 0.0]);
    }
}
