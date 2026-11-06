//! Test helpers for the charge/flux kinds: IR building, a driver over a planned circuit
//! (phases, steps, iterations, states) and a dense assembly of the declared cells.

use fs_ir::{
    Circuit, ExprNode, ExprPool, InstFlags, InstKind, Instance, Leaf, Method, Op, Param, Unknown,
    UnknownKind, Value,
};

use crate::api::{
    Class, Decisions, EvalError, Group, Init, IterCx, IterStatus, Mode, Phase, PhaseCx, States,
    StepCx, Tier,
};
use crate::testkit::{MockPlan, Target, default_run, plan_all};

pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> f64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

pub fn circuit(nodes: usize, branches: &[&str]) -> Circuit {
    let mut c = Circuit {
        temp: 27.0,
        ..Default::default()
    };
    c.unknowns.push(Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    });
    for k in 1..=nodes {
        c.unknowns.push(Unknown {
            name: format!("n{k}").into(),
            kind: UnknownKind::Node,
        });
    }
    for b in branches {
        c.unknowns.push(Unknown {
            name: format!("i({b})").into(),
            kind: UnknownKind::Branch,
        });
    }
    c
}

pub fn inst(name: &str, kind: InstKind, t: &[u32], key: &str, e: u32) -> Instance {
    Instance {
        name: name.into(),
        kind,
        terminals: t.to_vec(),
        branch: None,
        model: None,
        params: vec![Param {
            key: key.into(),
            value: Value::Expr(e),
        }],
        controls: Vec::new(),
        source: None,
        laplace: None,
        m: 1.0,
        temp: None,
        flags: InstFlags::default(),
        loc: None,
    }
}

pub fn num(k: &str, v: f64) -> Param {
    Param {
        key: k.into(),
        value: Value::Num(v),
    }
}

/// Tiny expression builder over a pool.
pub struct B<'a>(pub &'a mut ExprPool);
impl B<'_> {
    pub fn x(&mut self) -> u32 {
        self.0.push(ExprNode::Leaf(Leaf::X))
    }
    pub fn v(&mut self, u: u32) -> u32 {
        self.0.push(ExprNode::Leaf(Leaf::V(u)))
    }
    pub fn time(&mut self) -> u32 {
        self.0.push(ExprNode::Leaf(Leaf::Time))
    }
    pub fn k(&mut self, v: f64) -> u32 {
        self.0.push(ExprNode::Const(v))
    }
    pub fn op(&mut self, o: Op, a: &[u32]) -> u32 {
        self.0.push(ExprNode::Op(o, a.to_vec()))
    }
    /// `c1*x + c2*x**2`
    pub fn poly(&mut self, c1: f64, c2: f64) -> u32 {
        let (x1, x2) = (self.x(), self.x());
        let (k1, k2, two) = (self.k(c1), self.k(c2), self.k(2.0));
        let m1 = self.op(Op::Mul, &[k1, x1]);
        let p = self.op(Op::Pow, &[x2, two]);
        let m2 = self.op(Op::Mul, &[k2, p]);
        self.op(Op::Add, &[m1, m2])
    }
    /// `c*tanh(x/s)`
    pub fn tanh(&mut self, c: f64, s: f64) -> u32 {
        let x = self.x();
        let ks = self.k(s);
        let d = self.op(Op::Div, &[x, ks]);
        let t = self.op(Op::Tanh, &[d]);
        let kc = self.k(c);
        self.op(Op::Mul, &[kc, t])
    }
    /// `table(x, pts...)`
    pub fn table(&mut self, pts: &[f64]) -> u32 {
        let mut a = vec![self.x()];
        for &p in pts {
            a.push(self.k(p));
        }
        self.op(Op::Table, &a)
    }
}

/// ITER cells, decision bits, crossing values, per-group status.
pub type IterOut = (Vec<f64>, Vec<bool>, Vec<f64>, Vec<IterStatus>);

pub struct Sim {
    pub plan: MockPlan,
    pub groups: Vec<Box<dyn Group>>,
    pub s: Vec<Vec<f64>>,
    pub tier: Tier,
}

impl Sim {
    pub fn new(c: &Circuit, tier: Tier) -> Sim {
        let (plan, groups) = plan_all(c.clone(), default_run()).unwrap();
        let n = plan.n_states as usize;
        let mut s = Sim {
            plan,
            groups,
            s: vec![vec![0.0; n]; 4],
            tier,
        };
        s.phase(Phase::Tran, false);
        s
    }

    pub fn phase(&mut self, phase: Phase, uic: bool) {
        let mut run = default_run();
        run.uic = uic;
        for g in &mut self.groups {
            g.begin_phase(&PhaseCx {
                phase,
                tier: self.tier,
                run,
            });
        }
    }

    pub fn consts(&self) -> Vec<f64> {
        let mut out = vec![f64::NAN; self.plan.n_cells(Class::Const)];
        for g in &self.groups {
            g.eval_const(&mut out);
        }
        out
    }

    pub fn iter(&mut self, cx: &IterCx, x: &[f64]) -> Result<IterOut, EvalError> {
        let mut out = vec![f64::NAN; self.plan.n_cells(Class::Iter)];
        let nd = self.plan.n_decisions as usize;
        let (mut bits, mut cross) = (vec![false; nd], vec![0.0; nd]);
        let (s0, rest) = self.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        let mut status = Vec::new();
        for g in &mut self.groups {
            let mut dec = Decisions {
                bits: &mut bits,
                cross: &mut cross,
            };
            status.push(g.eval_iter(self.tier, cx, x, &mut st, &mut out, &mut dec)?);
        }
        Ok((out, bits, cross, status))
    }

    pub fn accept(&mut self, cx: &StepCx, x: &[f64]) {
        let (s0, rest) = self.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        for g in &mut self.groups {
            g.accept(cx, x, &mut st);
        }
    }

    pub fn consistency(&mut self, cx: &IterCx, x: &[f64]) -> Vec<Option<bool>> {
        let (s0, rest) = self.s.split_first_mut().unwrap();
        let mut st = States {
            s0,
            hist: [&rest[0], &rest[1], &rest[2]],
        };
        self.groups
            .iter_mut()
            .map(|g| g.consistency(cx, x, &mut st))
            .collect()
    }

    /// S[k+1] = S[k] (S0 kept).
    pub fn rotate(&mut self) {
        let s0 = self.s[0].clone();
        self.s.rotate_right(1);
        self.s[1] = s0.clone();
        self.s[0] = s0;
    }

    /// Dense `(A, rhs)` of the CONST + ITER cells (n = unknowns incl. ground row/col 0).
    pub fn assemble(&self, konst: &[f64], iter: &[f64]) -> (Vec<Vec<f64>>, Vec<f64>) {
        let n = self.plan.n_unknowns();
        let mut a = vec![vec![0.0; n]; n];
        let mut r = vec![0.0; n];
        for c in &self.plan.cells {
            let v = match c.class {
                Class::Const => konst[c.id as usize],
                Class::Iter => iter[c.id as usize],
                Class::Step => 0.0,
            };
            match c.target {
                Target::Matrix(i, j) => a[i as usize][j as usize] += v,
                Target::Rhs(i) => r[i as usize] += v,
            }
        }
        (a, r)
    }
}

pub fn step_cx(t: f64, h: f64, order: u32) -> StepCx {
    let mut ag = [0.0; 7];
    if order == 1 {
        ag[0] = 1.0 / h;
        ag[1] = -1.0 / h;
    } else {
        ag[0] = 2.0 / h;
        ag[1] = 1.0;
    }
    let mut d = [0.0; 7];
    d[0] = h;
    d[1] = 0.8 * h;
    d[2] = 1.1 * h;
    StepCx {
        run: default_run(),
        t,
        h,
        order,
        method: Method::Trap,
        ag,
        delta_old: d,
        minbreak: 1e-12,
        src_fact: 1.0,
        src_lt: false,
    }
}

/// The initial-point StepCx (t = 0, h = 0, ag = 0) used for the post-OP `accept`.
pub fn init_cx() -> StepCx {
    let mut s = step_cx(0.0, 1.0, 1);
    s.h = 0.0;
    s.ag = [0.0; 7];
    s
}

pub fn icx(step: &StepCx, phase: Phase, init: Init, iter: u32) -> IterCx<'_> {
    IterCx {
        step,
        mode: Mode { phase, init },
        iter,
        lin_check: false,
    }
}

/// Solve the dense system with ground row/col removed (Gaussian elimination, partial pivot).
pub fn solve(a: &[Vec<f64>], r: &[f64]) -> Vec<f64> {
    let n = a.len() - 1;
    let mut m: Vec<Vec<f64>> = (1..=n)
        .map(|i| {
            let mut row: Vec<f64> = a[i][1..].to_vec();
            row.push(r[i]);
            row
        })
        .collect();
    for c in 0..n {
        let p = (c..n)
            .max_by(|&i, &j| m[i][c].abs().total_cmp(&m[j][c].abs()))
            .unwrap();
        m.swap(c, p);
        let pivot = m[c].clone();
        for row in m.iter_mut().skip(c + 1) {
            let f = row[c] / pivot[c];
            for (d, v) in row[c..].iter_mut().zip(&pivot[c..]) {
                *d -= f * v;
            }
        }
    }
    let mut x = vec![0.0; n + 1];
    for c in (0..n).rev() {
        let mut s = m[c][n];
        for k in c + 1..n {
            s -= m[c][k] * x[k + 1];
        }
        x[c + 1] = s / m[c][c];
    }
    x
}

/// LTspice devprobe fixture: (names, rows).
pub fn fixture(name: &str) -> Option<(Vec<String>, Vec<Vec<f64>>)> {
    let p =
        fs_spec::manifest_dir!().join(format!("../../tests/fixtures/ltspice/devprobe/{name}.json"));
    fs_spec::parse_test_input(&p, |s| {
        let v: serde_json::Value = serde_json::from_str(s).ok()?;
        let names = v["names"]
            .as_array()?
            .iter()
            .map(|n| n.as_str().unwrap().to_string())
            .collect();
        let rows = v["rows"]
            .as_array()?
            .iter()
            .map(|r| {
                r.as_array()
                    .unwrap()
                    .iter()
                    .map(|x| x.as_f64().unwrap())
                    .collect()
            })
            .collect();
        Some((names, rows))
    })
}

pub fn col(fx: &(Vec<String>, Vec<Vec<f64>>), name: &str, row: usize) -> f64 {
    let j = fx.0.iter().position(|n| n == name).unwrap();
    fx.1[row][j]
}
