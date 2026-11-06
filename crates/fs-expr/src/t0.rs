//! T0: the reference tree interpreter (the executable spec for expressions).
//!
//! Recursive walk over the canonical DAG with memoization; `if` is evaluated **lazily** (only the
//! selected arm is walked), all other ops evaluate every operand. Tangents are dual numbers with
//! structural zeros (a tangent exists exactly where [`Canon::deps`] says so). Decisions are a
//! separate eager pass that forces the operand values of every decision node.
#![forbid(unsafe_code)]

use fs_ir::Op;
use fs_spec::{fmax, fmin};

use crate::EvalOut;
use crate::canon::{CNode, Canon, decide};
use crate::prim::{self, BIG, LN_EPS_X, sat, sgn, truth};

/// Scratch state of the T0 interpreter for one canonical form (allocated once).
pub struct T0 {
    nv: usize,
    val: Vec<f64>,
    flag: Vec<bool>,
    done: Vec<bool>,
    tan: Vec<f64>,
    pts: Vec<f64>,
    scratch: Vec<(f64, f64)>,
    opv: Vec<f64>,
}

impl T0 {
    pub fn new(c: &Canon) -> T0 {
        let n = c.nodes.len();
        let nv = c.n_vars();
        T0 {
            nv,
            val: vec![0.0; n],
            flag: vec![false; n],
            done: vec![false; n],
            tan: vec![0.0; n * nv],
            pts: Vec::new(),
            scratch: Vec::new(),
            opv: Vec::new(),
        }
    }

    /// Evaluate all roots at variable values `vars` and parameter values `pars` (the leaf
    /// parameters, then the state parameters: [`Canon::n_pars`] values).
    pub fn eval(&mut self, c: &Canon, vars: &[f64], pars: &[f64], out: &mut EvalOut) {
        self.done.iter_mut().for_each(|d| *d = false);
        out.resize(c.roots.len(), self.nv, c.decisions.len());
        for (r, &root) in c.roots.iter().enumerate() {
            self.node(c, vars, pars, root);
            out.values[r] = self.val[root as usize];
            out.flags[r] = self.flag[root as usize];
            for j in 0..self.nv {
                out.tans[r * self.nv + j] = if c.has_dep(root, j) {
                    sat(self.tan[root as usize * self.nv + j])
                } else {
                    0.0
                };
            }
        }
        // eager decisions
        for (k, d) in c.decisions.iter().enumerate() {
            let CNode::Op(op, args) = &c.nodes[d.node as usize] else {
                unreachable!()
            };
            let mut a = [0.0; 3];
            for (q, &x) in args.iter().enumerate() {
                self.node(c, vars, pars, x);
                a[q] = self.val[x as usize];
            }
            let (bit, cross) = decide(*op, d.which, &a[..args.len()]);
            out.bits[k] = bit;
            out.cross[k] = cross;
        }
    }

    fn tz(&self, c: &Canon, node: u32, j: usize) -> f64 {
        if c.has_dep(node, j) {
            self.tan[node as usize * self.nv + j]
        } else {
            0.0
        }
    }

    fn t(&self, c: &Canon, node: u32, j: usize) -> Option<f64> {
        if c.has_dep(node, j) {
            Some(self.tan[node as usize * self.nv + j])
        } else {
            None
        }
    }

    fn node(&mut self, c: &Canon, vars: &[f64], pars: &[f64], i: u32) {
        let iu = i as usize;
        if self.done[iu] {
            return;
        }
        match &c.nodes[iu] {
            CNode::Var(k) => {
                self.val[iu] = vars[*k as usize];
                self.flag[iu] = false;
                for j in 0..self.nv {
                    self.tan[iu * self.nv + j] = if j == *k as usize { 1.0 } else { 0.0 };
                }
            }
            CNode::Par(k) => {
                self.val[iu] = pars[*k as usize];
                self.flag[iu] = false;
            }
            CNode::SPar(k) => {
                self.val[iu] = pars[c.pars.len() + *k as usize];
                self.flag[iu] = false;
            }
            CNode::Pseudo { var, value } => {
                let (var, value) = (*var as usize, *value);
                self.node(c, vars, pars, value);
                self.val[iu] = self.val[value as usize];
                self.flag[iu] = self.flag[value as usize];
                for j in 0..self.nv {
                    self.tan[iu * self.nv + j] = if j == var { 1.0 } else { 0.0 };
                }
            }
            CNode::Const(s) => {
                let v = c.consts[*s as usize];
                self.val[iu] = v;
                self.flag[iu] = !v.is_finite();
            }
            CNode::PowInt(a, b) => {
                let (a, b) = (*a, *b);
                self.node(c, vars, pars, a);
                self.node(c, vars, pars, b);
                let (va, vb) = (self.val[a as usize], self.val[b as usize]);
                let v = prim::pow_int(va, vb);
                self.val[iu] = v;
                self.flag[iu] = self.flag[a as usize] | self.flag[b as usize] | !v.is_finite();
                for &j in &c.deps[iu] {
                    let j = j as usize;
                    let d = self.tan[a as usize * self.nv + j];
                    self.tan[iu * self.nv + j] = (vb * fs_libm::pow(va, vb - 1.0)) * d;
                }
            }
            CNode::Op(Op::If, args) => {
                let (cn, an, bn) = (args[0], args[1], args[2]);
                self.node(c, vars, pars, cn);
                let take_a = truth(self.val[cn as usize]);
                let sel = if take_a { an } else { bn };
                self.node(c, vars, pars, sel);
                self.val[iu] = self.val[sel as usize];
                self.flag[iu] = self.flag[cn as usize] | self.flag[sel as usize];
                for &j in &c.deps[iu] {
                    let j = j as usize;
                    self.tan[iu * self.nv + j] = self.tz(c, sel, j);
                }
            }
            CNode::Op(op, args) => {
                let op = *op;
                for &a in args.iter() {
                    self.node(c, vars, pars, a);
                }
                self.opv.clear();
                for &a in args.iter() {
                    self.opv.push(self.val[a as usize]);
                }
                let mut slope = 0.0;
                let v = if op == Op::Table {
                    self.pts.clear();
                    self.pts.extend_from_slice(&self.opv[1..]);
                    let (v, s) = prim::table(self.opv[0], &self.pts, &mut self.scratch);
                    slope = s;
                    v
                } else {
                    prim::eval(op, &self.opv)
                };
                let mut f = !v.is_finite();
                for &a in args.iter() {
                    f |= self.flag[a as usize];
                }
                self.val[iu] = v;
                self.flag[iu] = f;
                for &j in &c.deps[iu] {
                    let j = j as usize;
                    let d = self.rule(c, op, args, v, slope, j);
                    self.tan[iu * self.nv + j] = d;
                }
            }
        }
        self.done[iu] = true;
    }

    /// Forward-mode rule for op at variable j (normative formulas; see crate docs).
    fn rule(&self, c: &Canon, op: Op, args: &[u32], r: f64, slope: f64, j: usize) -> f64 {
        use fs_libm as m;
        use std::f64::consts::LN_10;
        let v = |k: usize| self.val[args[k] as usize];
        let t = |k: usize| self.t(c, args[k], j);
        let tz = |k: usize| self.tz(c, args[k], j);
        let sum2 = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => a + b,
            (Some(a), None) => a,
            (None, Some(b)) => b,
            (None, None) => unreachable!("structural zero"),
        };
        let d0 = || t(0).expect("dep");
        // left fold over the present terms (operand order)
        let sum3 = |ts: [Option<f64>; 3]| {
            ts.into_iter()
                .flatten()
                .reduce(|a, b| a + b)
                .expect("structural zero")
        };
        match op {
            Op::Neg => -d0(),
            Op::Add => sum2(t(0), t(1)),
            Op::Sub => match (t(0), t(1)) {
                (Some(a), Some(b)) => a - b,
                (Some(a), None) => a,
                (None, Some(b)) => -b,
                (None, None) => unreachable!(),
            },
            Op::Mul => sum2(t(0).map(|d| d * v(1)), t(1).map(|d| v(0) * d)),
            Op::Div => {
                if v(1) == 0.0 {
                    0.0
                } else {
                    let num = match (t(0), t(1)) {
                        (Some(da), Some(db)) => da - r * db,
                        (Some(da), None) => da,
                        (None, Some(db)) => -(r * db),
                        (None, None) => unreachable!(),
                    };
                    num / v(1)
                }
            }
            Op::Pow => {
                if v(0) > 0.0 {
                    sum2(
                        t(0).map(|d| (v(1) * m::pow(v(0), v(1) - 1.0)) * d),
                        t(1).map(|d| (m::log(v(0)) * r) * d),
                    )
                } else {
                    0.0
                }
            }
            Op::Pwr | Op::Pwrs => {
                if v(0) == 0.0 {
                    0.0
                } else {
                    let x = v(0).abs();
                    sum2(
                        t(0).map(|d| {
                            let k = v(1) * m::pow(x, v(1) - 1.0);
                            if op == Op::Pwr {
                                (k * sgn(v(0))) * d
                            } else {
                                k * d
                            }
                        }),
                        t(1).map(|d| (m::log(x) * r) * d),
                    )
                }
            }
            Op::Sqrt => {
                if v(0) > 0.0 {
                    (0.5 / r) * d0()
                } else {
                    0.0
                }
            }
            Op::Exp => {
                if r < BIG {
                    r * d0()
                } else {
                    0.0
                }
            }
            Op::Ln => {
                if v(0) < LN_EPS_X {
                    d0() / LN_EPS_X
                } else {
                    d0() / v(0)
                }
            }
            Op::Log10 => {
                if v(0) < LN_EPS_X {
                    d0() / (LN_EPS_X * LN_10)
                } else {
                    d0() / (v(0) * LN_10)
                }
            }
            Op::Sin => m::cos(v(0)) * d0(),
            Op::Cos => (-m::sin(v(0))) * d0(),
            Op::Tan => (1.0 + r * r) * d0(),
            Op::Asin => {
                if v(0).abs() < 1.0 {
                    d0() / (1.0 - v(0) * v(0)).sqrt()
                } else {
                    0.0
                }
            }
            Op::Acos => {
                if v(0).abs() < 1.0 {
                    -(d0() / (1.0 - v(0) * v(0)).sqrt())
                } else {
                    0.0
                }
            }
            Op::Atan => d0() / (1.0 + v(0) * v(0)),
            Op::Atan2 => {
                let den = v(0) * v(0) + v(1) * v(1);
                if den == 0.0 {
                    0.0
                } else {
                    let num = match (t(0), t(1)) {
                        (Some(dy), Some(dx)) => v(1) * dy - v(0) * dx,
                        (Some(dy), None) => v(1) * dy,
                        (None, Some(dx)) => -(v(0) * dx),
                        (None, None) => unreachable!(),
                    };
                    num / den
                }
            }
            Op::Sinh => {
                if r.abs() < BIG {
                    m::cosh(v(0)) * d0()
                } else {
                    0.0
                }
            }
            Op::Cosh => {
                if r < BIG {
                    m::sinh(v(0)) * d0()
                } else {
                    0.0
                }
            }
            Op::Tanh => (1.0 - r * r) * d0(),
            Op::Asinh => d0() / (v(0) * v(0) + 1.0).sqrt(),
            Op::Acosh => {
                if v(0) > 1.0 {
                    d0() / (v(0) * v(0) - 1.0).sqrt()
                } else {
                    0.0
                }
            }
            // The linear branch's slope
            Op::Atanh => {
                if fs_spec::exprop::atanh_lin(v(0)) {
                    d0() * fs_spec::exprop::ATANH_K
                } else {
                    d0() / (1.0 - v(0) * v(0))
                }
            }
            Op::Hypot => {
                if r == 0.0 {
                    0.0
                } else {
                    sum2(t(0).map(|d| v(0) * d), t(1).map(|d| v(1) * d)) / r
                }
            }
            Op::Abs => sgn(v(0)) * d0(),
            Op::Min => {
                if v(0) < v(1) {
                    tz(0)
                } else {
                    tz(1)
                }
            }
            Op::Max => {
                if v(0) > v(1) {
                    tz(0)
                } else {
                    tz(1)
                }
            }
            Op::Limit => {
                let (x, a, b) = (v(0), v(1), v(2));
                let lo = fmin(a, b);
                let hi = fmax(a, b);
                let dlo = if a < b { tz(1) } else { tz(2) };
                let dhi = if a > b { tz(1) } else { tz(2) };
                let mm = fmax(x, lo);
                let dm = if x > lo { tz(0) } else { dlo };
                if mm < hi { dm } else { dhi }
            }
            Op::Uramp => {
                if v(0) > 0.0 {
                    d0()
                } else {
                    0.0
                }
            }
            Op::Table => slope * d0(),
            Op::Uplim | Op::Dnlim => {
                // exp branch (beyond the knee k): with E = exp(a), uplim a = (k - x)/z,
                // y = pos - z*E: dy/dx = E, dy/dpos = 1 - E, dy/dz = E*a; dnlim a = (x - k)/z,
                // y = neg + z*E: dy/dx = E, dy/dneg = 1 - E, dy/dz = -(E*a). Linear branch:
                // dy/dx = 1. (`E*a` is 0 where E is 0, so z = 0 gives no NaN.)
                let (x, p, z) = (v(0), v(1), v(2));
                let up = op == Op::Uplim;
                let k = if up { p - z } else { p + z };
                let beyond = if up { x > k } else { x < k };
                if beyond {
                    let a = if up { (k - x) / z } else { (x - k) / z };
                    let e = m::exp(a);
                    let ea = if e == 0.0 { 0.0 } else { e * a };
                    let dz = if up { ea } else { -ea };
                    let terms = [
                        t(0).map(|d| e * d),
                        t(1).map(|d| (1.0 - e) * d),
                        t(2).map(|d| dz * d),
                    ];
                    sum3(terms)
                } else {
                    tz(0)
                }
            }
            _ => unreachable!("no derivative rule for {op:?} (zero-derivative ops have no deps)"),
        }
    }
}
