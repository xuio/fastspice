//! Bounds of an expression over a box of its variables (interval arithmetic: R. E. Moore,
//! "Interval Analysis", Prentice-Hall 1966; Moore, Kearfott, Cloud, "Introduction to Interval
//! Analysis", SIAM 2009, ch. 2 and 5). Harmonic balance proves with them that a guard
//! ([`crate::events`]) has no step between two time samples. The bounds hold the values, they are
//! not tight; on a box that is halved they come together.
//!
//! What has no bounds here (a pole inside the box, a function that is not in the list) is
//! everything: [`ALL`].
#![forbid(unsafe_code)]

use fs_ir::Op;
use fs_libm as m;
use fs_spec::{fmax, fmin};

use crate::canon::{CNode, Canon};
use crate::prim::eval;

pub type Range = (f64, f64);

/// No bounds.
pub const ALL: Range = (f64::NEG_INFINITY, f64::INFINITY);

/// Rounding of the bounds themselves, relative.
const ROUND: f64 = 8.0 * f64::EPSILON;

fn wide((a, b): Range) -> Range {
    if a.is_nan() || b.is_nan() {
        return ALL;
    }
    (a - ROUND * a.abs(), b + ROUND * b.abs())
}

fn hull(v: &[f64]) -> Range {
    if v.iter().any(|v| v.is_nan()) {
        return ALL;
    }
    v.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |r, &v| {
        (fmin(r.0, v), fmax(r.1, v))
    })
}

fn join(a: Range, b: Range) -> Range {
    (fmin(a.0, b.0), fmax(a.1, b.1))
}

/// 0 times no bound is 0: the end of a box that is reached by nothing.
fn times(a: f64, b: f64) -> f64 {
    if a == 0.0 || b == 0.0 { 0.0 } else { a * b }
}

fn mul(a: Range, b: Range) -> Range {
    hull(&[
        times(a.0, b.0),
        times(a.0, b.1),
        times(a.1, b.0),
        times(a.1, b.1),
    ])
}

fn div(a: Range, b: Range) -> Range {
    if b.0 <= 0.0 && b.1 >= 0.0 {
        return ALL;
    }
    mul(a, (1.0 / b.1, 1.0 / b.0))
}

fn neg(a: Range) -> Range {
    (-a.1, -a.0)
}

fn abs(a: Range) -> Range {
    if a.0 >= 0.0 {
        a
    } else if a.1 <= 0.0 {
        neg(a)
    } else {
        (0.0, fmax(-a.0, a.1))
    }
}

/// `f` that only rises, on the part of the box where it has a value.
fn up(f: impl Fn(f64) -> f64, a: Range) -> Range {
    hull(&[f(a.0), f(a.1)])
}

fn both(a: Range) -> Range {
    if a.0 > 0.5 {
        (1.0, 1.0)
    } else if a.1 <= 0.5 {
        (0.0, 0.0)
    } else {
        (0.0, 1.0)
    }
}

/// `(1, 1)`, `(0, 0)` or both, for a truth that is known or not.
fn known(yes: bool, no: bool) -> Range {
    if yes {
        (1.0, 1.0)
    } else if no {
        (0.0, 0.0)
    } else {
        (0.0, 1.0)
    }
}

/// `x ** n`, sign-correct for a whole `n`.
fn power(a: Range, n: f64) -> Range {
    if n == 0.0 {
        return (1.0, 1.0);
    }
    let f = |x: f64| m::pow(x, n);
    if n < 0.0 {
        return div((1.0, 1.0), power(a, -n));
    }
    if n % 2.0 == 0.0 {
        up(f, abs(a))
    } else {
        up(f, a)
    }
}

/// Sine: its ends, and the peaks inside.
fn sine(a: Range) -> Range {
    let turn = std::f64::consts::TAU;
    if !(a.1 - a.0 < turn) || fmax(a.0.abs(), a.1.abs()) > 1e9 {
        return (-1.0, 1.0);
    }
    let mut r = hull(&[m::sin(a.0), m::sin(a.1)]);
    // (a peak that rounding puts beside the box still counts)
    let has = |at: f64| {
        let k = ((a.0 - 1e-6 - at) / turn).ceil();
        at + k * turn <= a.1 + 1e-6
    };
    if has(0.25 * turn) {
        r.1 = 1.0;
    }
    if has(-0.25 * turn) {
        r.0 = -1.0;
    }
    r
}

/// Tangent: between two of its poles it only rises.
fn tangent(a: Range) -> Range {
    let half = 0.5 * std::f64::consts::PI;
    let branch = |x: f64| ((x + half) / (2.0 * half)).floor();
    let far = fmax(a.0.abs(), a.1.abs());
    // (a pole that rounding puts beside the box still counts)
    if !(far < 1e9) || branch(a.0 - 1e-6) != branch(a.1 + 1e-6) {
        return ALL;
    }
    up(|x| eval(Op::Tan, &[x]), a)
}

/// `atan2(y, x)`: over a box that does not reach the negative `x` axis or 0 the largest and the
/// smallest angle are at corners.
fn angle(y: Range, x: Range) -> Range {
    if x.0 <= 0.0 && y.0 <= 0.0 && y.1 >= 0.0 {
        return (-std::f64::consts::PI, std::f64::consts::PI);
    }
    let f = |y: f64, x: f64| m::atan2(y, x);
    hull(&[f(y.0, x.0), f(y.0, x.1), f(y.1, x.0), f(y.1, x.1)])
}

/// A table over the points `x1, y1, x2, y2 ..`: its ends and the points inside.
fn table(x: Range, p: &[Range]) -> Range {
    let points: Vec<(f64, f64)> = p.chunks_exact(2).map(|p| (p[0].0, p[1].0)).collect();
    let plain = p.iter().all(|r| r.0 == r.1) && points.windows(2).all(|w| w[0].0 < w[1].0);
    if !plain || points.is_empty() {
        // every value is between two of its points
        let y = p.iter().skip(1).step_by(2);
        return y.fold((f64::INFINITY, f64::NEG_INFINITY), |s, &y| join(s, y));
    }
    let at = |x: f64| {
        let k = points.partition_point(|p| p.0 <= x);
        if k == 0 {
            points[0].1
        } else if k == points.len() {
            points[k - 1].1
        } else {
            let (a, b) = (points[k - 1], points[k]);
            a.1 + (b.1 - a.1) * ((x - a.0) / (b.0 - a.0))
        }
    };
    let mut all = vec![at(x.0), at(x.1)];
    all.extend(
        points
            .iter()
            .filter(|p| p.0 >= x.0 && p.0 <= x.1)
            .map(|p| p.1),
    );
    hull(&all)
}

/// The bounds of every node for the bounds `vars` of the variables and the values `pars`.
pub(crate) fn nodes(c: &Canon, vars: &[Range], pars: &[f64]) -> Vec<Range> {
    let mut v: Vec<Range> = Vec::with_capacity(c.nodes.len());
    let one = |x: f64| hull(&[x]);
    for n in &c.nodes {
        let r = match n {
            CNode::Var(k) => vars[*k as usize],
            CNode::Par(k) => one(pars[*k as usize]),
            CNode::Const(s) => one(c.consts[*s as usize]),
            CNode::PowInt(a, b, _) => match v[*b as usize] {
                (n, end) if n == end => power(v[*a as usize], n),
                _ => ALL,
            },
            CNode::Op(op, a) => {
                let arg: Vec<Range> = a.iter().map(|&a| v[a as usize]).collect();
                op_range(*op, &arg, a)
            }
            CNode::SPar(_) | CNode::Pseudo { .. } => ALL,
        };
        // (a number of the law itself is not rounded: the points of a table, a whole exponent)
        let exact = match n {
            CNode::Par(_) | CNode::Const(_) => !r.0.is_nan(),
            CNode::Op(Op::Neg, a) => r.0 == r.1 && v[a[0] as usize].0 == v[a[0] as usize].1,
            _ => false,
        };
        v.push(if exact { r } else { wide(r) });
    }
    v
}

/// The nodes that the root can depend on: not those of an `if` arm that the bounds `v` never take.
pub(crate) fn live(c: &Canon, v: &[Range]) -> Vec<bool> {
    let mut live = vec![false; c.nodes.len()];
    c.roots.iter().for_each(|&r| live[r as usize] = true);
    // (operands stand before their node)
    for (k, n) in c.nodes.iter().enumerate().rev() {
        if !live[k] {
            continue;
        }
        let mut on = |k: u32| live[k as usize] = true;
        match n {
            CNode::Op(Op::If, a) => {
                on(a[0]);
                let cond = both(v[a[0] as usize]);
                if cond.1 == 1.0 {
                    on(a[1]);
                }
                if cond.0 == 0.0 {
                    on(a[2]);
                }
            }
            CNode::Op(_, a) => a.iter().for_each(|&a| on(a)),
            CNode::PowInt(a, b, _) => [*a, *b].into_iter().for_each(on),
            CNode::Pseudo { value, .. } => on(*value),
            _ => {}
        }
    }
    live
}

/// `at`: the nodes of the operands (the same node is the same value).
pub(crate) fn op_range(op: Op, a: &[Range], at: &[u32]) -> Range {
    use Op::*;
    let same = at.len() > 1 && at[0] == at[1];
    match op {
        Neg => neg(a[0]),
        Add => (a[0].0 + a[1].0, a[0].1 + a[1].1),
        Sub if same && a[0].0.is_finite() && a[0].1.is_finite() => (0.0, 0.0),
        Sub => (a[0].0 - a[1].1, a[0].1 - a[1].0),
        Mul if same => power(a[0], 2.0),
        Mul => mul(a[0], a[1]),
        Div => div(a[0], a[1]),
        Eq => known(same, a[0].1 < a[1].0 || a[0].0 > a[1].1),
        Ne => known(a[0].1 < a[1].0 || a[0].0 > a[1].1, same),
        Lt => known(a[0].1 < a[1].0, a[0].0 >= a[1].1),
        Le => known(a[0].1 <= a[1].0, a[0].0 > a[1].1),
        Gt => known(a[0].0 > a[1].1, a[0].1 <= a[1].0),
        Ge => known(a[0].0 >= a[1].1, a[0].1 < a[1].0),
        Not | Inv => {
            let t = both(a[0]);
            (1.0 - t.1, 1.0 - t.0)
        }
        And => a
            .iter()
            .map(|&a| both(a))
            .fold((1.0, 1.0), |s, t| (fmin(s.0, t.0), fmin(s.1, t.1))),
        Or => a
            .iter()
            .map(|&a| both(a))
            .fold((0.0, 0.0), |s, t| (fmax(s.0, t.0), fmax(s.1, t.1))),
        Xor => {
            let all: Vec<Range> = a.iter().map(|&a| both(a)).collect();
            if all.iter().all(|t| t.0 == t.1) {
                hull(&[all.iter().fold(0.0, |s, t| (s - t.0).abs())])
            } else {
                (0.0, 1.0)
            }
        }
        If => match both(a[0]) {
            (1.0, _) => a[1],
            (_, 0.0) => a[2],
            _ => join(a[1], a[2]),
        },
        Abs => abs(a[0]),
        Sqrt => up(|x| m::sqrt(fmax(x, 0.0)), a[0]),
        Exp => up(m::exp, a[0]),
        // (one way over the whole axis, with what LTspice has beyond the range of the function)
        Ln | Log10 | Asin | Acos | Acosh | Atanh => up(|x| eval(op, &[x]), a[0]),
        Tan => tangent(a[0]),
        Atan2 => angle(a[0], a[1]),
        Sin => sine(a[0]),
        Cos => {
            let q = 0.5 * std::f64::consts::PI;
            sine((a[0].0 + q, a[0].1 + q))
        }
        Atan => up(m::atan, a[0]),
        Sinh => up(m::sinh, a[0]),
        Cosh => up(m::cosh, abs(a[0])),
        Tanh => up(m::tanh, a[0]),
        Asinh => up(m::asinh, a[0]),
        Hypot => {
            let (x, y) = (abs(a[0]), abs(a[1]));
            (m::hypot(x.0, y.0), m::hypot(x.1, y.1))
        }
        Min => (fmin(a[0].0, a[1].0), fmin(a[0].1, a[1].1)),
        Max => (fmax(a[0].0, a[1].0), fmax(a[0].1, a[1].1)),
        Limit => {
            let lo = (fmin(a[1].0, a[2].0), fmin(a[1].1, a[2].1));
            let hi = (fmax(a[1].0, a[2].0), fmax(a[1].1, a[2].1));
            let x = (fmax(a[0].0, lo.0), fmax(a[0].1, lo.1));
            (fmin(x.0, hi.0), fmin(x.1, hi.1))
        }
        // (rising in `x` and in the limit; a wider knee is further inside)
        Uplim if a[2].0 >= 0.0 => (
            eval(op, &[a[0].0, a[1].0, a[2].1]),
            eval(op, &[a[0].1, a[1].1, a[2].0]),
        ),
        Dnlim if a[2].0 >= 0.0 => (
            eval(op, &[a[0].0, a[1].0, a[2].0]),
            eval(op, &[a[0].1, a[1].1, a[2].1]),
        ),
        Table => table(a[0], &a[1..]),
        Pwr | Pwrs | Pow if a[1].0 == a[1].1 && a[1].0 > 0.0 && (op != Pow || a[0].0 >= 0.0) => {
            let n = a[1].0;
            let f = |x: f64| m::pow(x.abs(), n);
            match op {
                Pwrs => up(|x| if x < 0.0 { -f(x) } else { f(x) }, a[0]),
                _ => up(f, abs(a[0])),
            }
        }
        // `exp(y ln |x|)`: the largest and the smallest are at corners
        Pwr | Pwrs | Pow if a[0].0 > 0.0 || a[0].1 < 0.0 => {
            let f = |x: f64, y: f64| eval(op, &[x, y]);
            let (x, y) = (a[0], a[1]);
            hull(&[f(x.0, y.0), f(x.0, y.1), f(x.1, y.0), f(x.1, y.1)])
        }
        Sgn => up(|x| f64::from(i8::from(x > 0.0) - i8::from(x < 0.0)), a[0]),
        U | Stp => known(a[0].0 > 0.0, a[0].1 <= 0.0),
        Uramp => up(|x| fmax(x, 0.0), a[0]),
        Int => up(f64::trunc, a[0]),
        Floor => up(f64::floor, a[0]),
        Ceil => up(f64::ceil, a[0]),
        Round => up(|x| (x.abs() + 0.5).floor().copysign(x), a[0]),
        Buf => both(a[0]),
        _ => ALL,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::Events;
    use fs_ir::{ExprNode, ExprPool, Leaf};

    /// Every value on a box is inside its bounds, and they come together on a small one.
    #[test]
    fn bounds_hold_every_value() {
        use Op::*;
        let one = [
            Neg, Abs, Exp, Sin, Cos, Atan, Sinh, Cosh, Tanh, Asinh, Uramp, Floor, Ceil, Int, Round,
            Sgn, U, Buf, Inv, Not, Sqrt, Ln, Log10, Asin, Acos, Acosh, Atanh, Tan,
        ];
        let two = [
            Add, Sub, Mul, Div, Lt, Le, Gt, Ge, And, Or, Xor, Hypot, Min, Max, Pwr, Pwrs, Pow,
            Atan2,
        ];
        let mut bits = 1u64;
        let mut random = || {
            bits = bits
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            (bits >> 33) as f64 / f64::from(1u32 << 31)
        };
        for (op, n) in (one.iter().map(|o| (*o, 1))).chain(two.iter().map(|o| (*o, 2))) {
            let mut p = ExprPool::default();
            let mut put = |n: ExprNode| {
                p.nodes.push(n);
                p.nodes.len() as u32 - 1
            };
            let (x, y) = (
                put(ExprNode::Leaf(Leaf::V(1))),
                put(ExprNode::Leaf(Leaf::V(2))),
            );
            // (a power needs a constant exponent, a comparison makes `f` a guard)
            let y = if matches!(op, Pwr | Pwrs | Pow) {
                put(ExprNode::Const(1.5))
            } else {
                y
            };
            let f = put(ExprNode::Op(op, if n == 1 { vec![x] } else { vec![x, y] }));
            let z = put(ExprNode::Leaf(Leaf::V(3)));
            let root = put(ExprNode::Op(Gt, vec![f, z]));
            let c = Canon::new(&p, &[root]).unwrap();
            let mut e = Events::new(&c).unwrap();
            let g = e.guards().len() - 1;
            let nv = c.n_vars();
            for round in 0..200 {
                let wide = if round % 2 == 0 { 3.0 } else { 1e-6 };
                let b: Vec<Range> = (0..nv)
                    .map(|_| {
                        let a = 6.0 * random() - 3.0;
                        (a, a + wide * random())
                    })
                    .collect();
                let r = e.ranges(&b, &[])[g].unwrap();
                for _ in 0..20 {
                    let v: Vec<f64> = b.iter().map(|b| b.0 + (b.1 - b.0) * random()).collect();
                    let u = e.at(&v, &[]).u[g];
                    assert!(
                        u.is_nan() || (r.0 <= u && u <= r.1),
                        "{op:?} {b:?}: {u} {r:?}"
                    );
                }
            }
        }
    }

    /// The same for a base and an exponent that both move, and for the soft limits; and none of the
    /// functions is without bounds on a small box where it has a value.
    #[test]
    fn bounds_of_two_and_three_variables() {
        use Op::*;
        let mut bits = 7u64;
        let mut random = || {
            bits = bits
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            (bits >> 33) as f64 / f64::from(1u32 << 31)
        };
        for op in [Pow, Pwr, Pwrs, Atan2, Uplim, Dnlim] {
            for round in 0..400 {
                let wide = if round % 2 == 0 { 2.0 } else { 1e-9 };
                let mut b: Vec<Range> = (0..3)
                    .map(|_| {
                        let a = 4.0 * random() - 2.0;
                        (a, a + wide * random())
                    })
                    .collect();
                b[2] = (b[2].0.abs(), b[2].0.abs() + wide * random());
                b.truncate(if matches!(op, Uplim | Dnlim) { 3 } else { 2 });
                let r = wide_range(op, &b);
                assert!(wide > 1.0 || r.1 - r.0 < 7.0, "{op:?} {b:?} {r:?}");
                for _ in 0..20 {
                    let v: Vec<f64> = b.iter().map(|b| b.0 + (b.1 - b.0) * random()).collect();
                    let u = eval(op, &v);
                    assert!(r.0 <= u && u <= r.1, "{op:?} {b:?}: {u} {r:?}");
                }
            }
        }
    }

    fn wide_range(op: Op, b: &[Range]) -> Range {
        wide(op_range(op, b, &[0, 1, 2]))
    }

    /// A guard in an arm that is never taken on the box.
    #[test]
    fn an_arm_that_is_not_taken_is_dead() {
        use ExprNode as N;
        let p = ExprPool {
            nodes: vec![
                N::Leaf(Leaf::V(1)),
                N::Const(2.0),
                N::Op(Op::Gt, vec![0, 1]),
                N::Op(Op::Floor, vec![0]),
                N::Op(Op::If, vec![2, 3, 0]),
            ],
        };
        let e = Events::new(&Canon::new(&p, &[4]).unwrap()).unwrap();
        let on = |b: Range| e.ranges(&[b], &[]).iter().flatten().count();
        // (the condition itself, its comparison, floor)
        assert_eq!(on((0.0, 3.0)), e.guards().len());
        assert_eq!(on((0.0, 1.0)), e.guards().len() - 1);
    }

    /// The numbers of a law stay exact on the way to a table and to a whole power: with rounded ones
    /// the bounds would be those of the whole table, and none for the power.
    #[test]
    fn a_table_in_a_condition_has_the_bounds_of_its_piece() {
        use ExprNode as N;
        let mut nodes = vec![N::Leaf(Leaf::V(1))];
        nodes.extend([1.0, 3.0, 2.0, 0.5, 4.3].map(N::Const));
        // table(V(1), -1, 3, 2, -0.5, 3, 4.3) > 3.8, V(1)**2 > 3.8
        nodes.extend([
            N::Op(Op::Neg, vec![1]),
            N::Op(Op::Neg, vec![4]),
            N::Op(Op::Table, vec![0, 6, 2, 3, 7, 2, 5]),
            N::Op(Op::Pow, vec![0, 3]),
            N::Const(3.8),
            N::Op(Op::Gt, vec![8, 10]),
            N::Op(Op::Gt, vec![9, 10]),
        ]);
        let p = ExprPool { nodes };
        for (root, at) in [(11, 3.0 - 3.5 / 3.0 - 3.8), (12, 0.0 - 3.8)] {
            let e = Events::new(&Canon::new(&p, &[root]).unwrap()).unwrap();
            let far = |r: Range| fs_spec::fmax((r.0 - at).abs(), (r.1 - at).abs());
            let on: Vec<Range> = (e.ranges(&[(0.0, 1e-6)], &[]).into_iter().flatten()).collect();
            assert!(on.iter().any(|r| far(*r) < 1e-5), "{on:?} {at}");
        }
    }

    #[test]
    fn a_product_with_itself_and_a_table() {
        assert_eq!(op_range(Op::Mul, &[(-1.0, 2.0); 2], &[3, 3]), (0.0, 4.0));
        assert_eq!(op_range(Op::Mul, &[(-1.0, 2.0); 2], &[3, 4]), (-2.0, 4.0));
        let p = [0.0, 1.0, 1.0, 5.0, 2.0, -1.0].map(|v| (v, v));
        assert_eq!(table((0.5, 1.5), &p), (2.0, 5.0));
        assert_eq!(table((-3.0, 0.25), &p), (1.0, 2.0));
    }
}
