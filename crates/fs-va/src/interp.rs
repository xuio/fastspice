//! T0 interpreter of the fs-va IR (reference semantics for T1/T2). Values are `f64`; `Int`
//! values are exact `i32` held in an `f64` (wrapping two's-complement ops), `Str` values index
//! the instance string table. Transcendentals only through fs-libm.

use std::collections::HashMap;

use crate::ir::{
    BinF, Env, Func, LIMEXP_X, LimitFn, MAX_LOOP_ITERS, Module, Node, Op, Out, Ty, UnF,
};
use crate::keep::{self, Keep};

#[derive(Clone, Debug, PartialEq)]
pub enum EvalError {
    /// `$error`/`$fatal`/range violation message
    Fail(String),
    LoopLimit,
    DivByZero,
    UnknownSimParam(String),
}

/// Per-instance state.
#[derive(Clone, Debug)]
pub struct Instance {
    pub params: Vec<f64>,
    pub given: Vec<bool>,
    pub vars: Vec<f64>,
    /// previous limited value per `$limit` site (None before the first evaluation)
    pub lim_state: Vec<Option<f64>>,
    /// some `$limit` site changed its input in the last [`eval`] (the glue reports NONCON)
    pub limited: bool,
    pub port_connected: Vec<bool>,
    /// per collapse site: reached by the collapse function
    pub collapsed: Vec<bool>,
    pub strings: Vec<String>,
    /// variables that carry a value from one evaluation into the next ([`crate::keep`]); empty
    /// for most models. [`eval`] leaves their new values in `vars`; [`Instance::start_from`]
    /// sets the values the next evaluation starts from.
    pub keep: Keep,
}

/// Simulator side of one evaluation.
pub struct Ctx<'e> {
    /// model node potentials (index = model node)
    pub x: &'e [f64],
    pub temperature: f64,
    pub abstime: f64,
    pub initial_step: bool,
    pub final_step: bool,
    /// active analysis names (`"dc"`, `"static"`, `"tran"`, ...)
    pub analysis: &'e [&'e str],
    pub simparam: &'e dyn Fn(&str) -> Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct EvalOut {
    /// aligned with [`Module::outs`]
    pub outs: Vec<f64>,
    pub bound_step: Option<f64>,
    pub discontinuity: bool,
}

impl EvalOut {
    pub fn get(&self, m: &Module, o: Out) -> f64 {
        m.outs
            .iter()
            .position(|x| *x == o)
            .map_or(0.0, |i| self.outs[i])
    }
}

impl Instance {
    /// Resolve parameters (`given`: parameter index -> value), initialize variables, run the
    /// collapse decision (on a scratch copy of the variables, at zero potentials).
    pub fn new(m: &Module, given: &[(u32, f64)], ctx_temp: f64) -> Result<Self, EvalError> {
        let mut inst = Instance {
            params: vec![0.0; m.params.len()],
            given: vec![false; m.params.len()],
            vars: vec![0.0; m.vars.len()],
            lim_state: vec![None; m.limits.len()],
            limited: false,
            port_connected: vec![true; m.ports.len()],
            collapsed: vec![false; m.collapses.len()],
            strings: m.strings.clone(),
            keep: Keep::default(),
        };
        for &(i, v) in given {
            // LRM 4.2.1.1: a real value converts to an integer parameter by rounding
            inst.params[i as usize] = match m.params[i as usize].ty {
                Ty::Int => un(UnF::RToI, v),
                _ => v,
            };
            inst.given[i as usize] = true;
        }
        let zeros = vec![0.0; m.n_nodes()];
        let none = |_: &str| None;
        let ctx = Ctx {
            x: &zeros,
            temperature: ctx_temp,
            abstime: 0.0,
            initial_step: true,
            final_step: false,
            analysis: &["static", "dc"],
            simparam: &none,
        };
        run(m, &m.param_init, &mut inst, &ctx, &mut EvalOut::default())?;
        run(m, &m.var_init, &mut inst, &ctx, &mut EvalOut::default())?;
        let saved = inst.vars.clone();
        run(m, &m.collapse, &mut inst, &ctx, &mut EvalOut::default())?;
        inst.vars = saved;
        inst.keep = keep::analyze(m, &inst, ctx_temp);
        Ok(inst)
    }

    /// The kept values as `vars` holds them (after [`Instance::new`]: the initial values; after
    /// [`eval`]: this evaluation's).
    pub fn kept(&self) -> impl Iterator<Item = f64> + '_ {
        self.keep.vals.iter().map(|k| self.vars[k.0 as usize])
    }

    /// Start the next evaluation from these kept values (in [`Instance::kept`] order), whatever
    /// earlier trial evaluations left in the variables.
    pub fn start_from(&mut self, vals: &[f64]) {
        for (k, &v) in self.keep.vals.iter().zip(vals) {
            self.vars[k.0 as usize] = v;
        }
        for k in &self.keep.derivs {
            self.vars[k.0 as usize] = 0.0;
        }
    }
}

/// One evaluation of the analog block.
pub fn eval(m: &Module, inst: &mut Instance, ctx: &Ctx<'_>) -> Result<EvalOut, EvalError> {
    let mut out = EvalOut {
        outs: vec![0.0; m.outs.len()],
        ..Default::default()
    };
    inst.limited = false;
    run(m, &m.eval, inst, ctx, &mut out)?;
    Ok(out)
}

struct Run<'m, 'i, 'c, 'e> {
    m: &'m Module,
    inst: &'i mut Instance,
    ctx: &'c Ctx<'e>,
    out: &'c mut EvalOut,
    vals: Vec<f64>,
    out_idx: HashMap<Out, usize>,
}

fn run(
    m: &Module,
    f: &Func,
    inst: &mut Instance,
    ctx: &Ctx<'_>,
    out: &mut EvalOut,
) -> Result<(), EvalError> {
    let out_idx = m.outs.iter().enumerate().map(|(i, o)| (*o, i)).collect();
    if out.outs.len() != m.outs.len() {
        out.outs = vec![0.0; m.outs.len()];
    }
    let mut r = Run {
        m,
        inst,
        ctx,
        out,
        vals: vec![0.0; f.n_vals()],
        out_idx,
    };
    r.block(&f.body)
}

fn i(x: f64) -> i32 {
    x as i32
}

fn b(x: bool) -> f64 {
    if x { 1.0 } else { 0.0 }
}

fn powi(a: i32, e: i32) -> i32 {
    if e >= 0 {
        a.wrapping_pow(e as u32)
    } else {
        match a {
            1 => 1,
            -1 => {
                if e % 2 == 0 {
                    1
                } else {
                    -1
                }
            }
            _ => 0,
        }
    }
}

impl Run<'_, '_, '_, '_> {
    fn block(&mut self, nodes: &[Node]) -> Result<(), EvalError> {
        for n in nodes {
            match n {
                Node::Inst(ins) => {
                    let v = self.op(&ins.op)?;
                    if let Some(d) = ins.dst {
                        self.vals[d.0 as usize] = v;
                    }
                }
                Node::If { cond, then, els } => {
                    if self.vals[cond.0 as usize] != 0.0 {
                        self.block(then)?;
                    } else {
                        self.block(els)?;
                    }
                }
                Node::Loop { pre, cond, body } => {
                    let mut n = 0u64;
                    loop {
                        self.block(pre)?;
                        if self.vals[cond.0 as usize] == 0.0 {
                            break;
                        }
                        n += 1;
                        if n > MAX_LOOP_ITERS {
                            return Err(EvalError::LoopLimit);
                        }
                        self.block(body)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn acc(&mut self, o: Out, v: f64) {
        if let Some(&k) = self.out_idx.get(&o) {
            self.out.outs[k] += v;
        }
    }

    fn op(&mut self, op: &Op) -> Result<f64, EvalError> {
        let v = |x: &crate::ir::Val| self.vals[x.0 as usize];
        Ok(match op {
            Op::ConstR(x) => *x,
            Op::ConstI(x) => *x as f64,
            Op::ConstS(x) => *x as f64,
            Op::Param(p) => self.inst.params[*p as usize],
            Op::ParamGiven(p) => b(self.inst.given[*p as usize]),
            Op::PortConnected(p) => b(self.inst.port_connected[*p as usize]),
            Op::Node(n) => self.ctx.x[*n as usize],
            Op::Env(e) => match e {
                Env::Temperature => self.ctx.temperature,
                Env::Abstime => self.ctx.abstime,
                Env::Mfactor => 1.0,
                Env::InitialStep => b(self.ctx.initial_step),
                Env::FinalStep => b(self.ctx.final_step),
            },
            Op::SimParam(id, def) => {
                let name = &self.inst.strings[*id as usize];
                match (self.ctx.simparam)(name) {
                    Some(x) => x,
                    None => match def {
                        Some(d) => v(d),
                        None => return Err(EvalError::UnknownSimParam(name.clone())),
                    },
                }
            }
            Op::Analysis(ids) => b(ids.iter().any(|id| {
                self.ctx
                    .analysis
                    .contains(&self.inst.strings[*id as usize].as_str())
            })),
            Op::Un(f, a) => un(*f, v(a)),
            Op::Bin(f, a, c) => {
                let (x, y) = (v(a), v(c));
                if matches!(f, BinF::EqS | BinF::NeS) {
                    let eq = self.inst.strings[x as usize] == self.inst.strings[y as usize];
                    b(if *f == BinF::EqS { eq } else { !eq })
                } else {
                    bin(*f, x, y)?
                }
            }
            Op::Select(c, a, d) => {
                if v(c) != 0.0 {
                    v(a)
                } else {
                    v(d)
                }
            }
            Op::Load(x) => self.inst.vars[x.0 as usize],
            Op::Store(x, a) => {
                let y = v(a);
                self.inst.vars[x.0 as usize] = y;
                0.0
            }
            Op::Limit {
                site,
                func,
                input,
                args,
            } => {
                let vin = v(input);
                let s = *site as usize;
                let lim = match self.inst.lim_state[s] {
                    None => vin,
                    Some(vold) => match func {
                        LimitFn::Pnjlim => {
                            let (y, hit) =
                                fs_spec::limit::pnjlim(vin, vold, v(&args[0]), v(&args[1]));
                            self.inst.limited |= hit;
                            y
                        }
                        LimitFn::Fetlim => {
                            let y = fs_spec::limit::fetlim(vin, vold, v(&args[0])).0;
                            self.inst.limited |= y != vin;
                            y
                        }
                        LimitFn::None => vin,
                    },
                };
                self.inst.lim_state[s] = Some(lim);
                lim
            }
            Op::Acc(o, a) => {
                let y = v(a);
                self.acc(*o, y);
                0.0
            }
            Op::AccSub(o, a) => {
                let y = v(a);
                self.acc(*o, -y);
                0.0
            }
            Op::SetParam(p, a) => {
                let y = v(a);
                self.inst.params[*p as usize] = y;
                0.0
            }
            Op::AccRead(o) => self.out_idx.get(o).map_or(0.0, |&k| self.out.outs[k]),
            Op::ClearRow(n) => {
                for (k, o) in self.m.outs.iter().enumerate() {
                    let (Out::F(r) | Out::Q(r) | Out::JF(r, _) | Out::JQ(r, _)) = *o;
                    if r == *n {
                        self.out.outs[k] = 0.0;
                    }
                }
                0.0
            }
            Op::Collapse(s) => {
                self.inst.collapsed[*s as usize] = true;
                0.0
            }
            Op::Fail(id) => return Err(EvalError::Fail(self.inst.strings[*id as usize].clone())),
            Op::BoundStep(a) => {
                let y = v(a);
                self.out.bound_step =
                    Some(self.out.bound_step.map_or(y, |s| if y < s { y } else { s }));
                0.0
            }
            Op::Discontinuity => {
                self.out.discontinuity = true;
                0.0
            }
        })
    }
}

pub(crate) fn un(f: UnF, x: f64) -> f64 {
    use fs_libm as l;
    match f {
        UnF::NegR => -x,
        UnF::NegI => i(x).wrapping_neg() as f64,
        UnF::Not => b(x == 0.0),
        UnF::BitNotI => (!i(x)) as f64,
        UnF::Exp => l::exp(x),
        UnF::Ln => l::log(x),
        UnF::Log10 => l::log10(x),
        UnF::Sqrt => l::sqrt(x),
        UnF::Sin => l::sin(x),
        UnF::Cos => l::cos(x),
        UnF::Tan => l::tan(x),
        UnF::Asin => l::asin(x),
        UnF::Acos => l::acos(x),
        UnF::Atan => l::atan(x),
        UnF::Sinh => l::sinh(x),
        UnF::Cosh => l::cosh(x),
        UnF::Tanh => l::tanh(x),
        UnF::Asinh => l::asinh(x),
        UnF::Acosh => l::acosh(x),
        UnF::Atanh => l::atanh(x),
        UnF::AbsR => x.abs(),
        UnF::AbsI => i(x).wrapping_abs() as f64,
        UnF::Floor => x.floor(),
        UnF::Ceil => x.ceil(),
        UnF::LimExp => {
            if x < LIMEXP_X {
                l::exp(x)
            } else {
                l::exp(LIMEXP_X) * (1.0 + (x - LIMEXP_X))
            }
        }
        UnF::LimExpD => l::exp(if x < LIMEXP_X { x } else { LIMEXP_X }),
        UnF::IToR => x,
        UnF::RToI => (x.round() as i32) as f64,
    }
}

pub(crate) fn bin(f: BinF, x: f64, y: f64) -> Result<f64, EvalError> {
    use fs_libm as l;
    let (a, c) = (i(x), i(y));
    Ok(match f {
        BinF::AddR => x + y,
        BinF::SubR => x - y,
        BinF::MulR => x * y,
        BinF::DivR => x / y,
        BinF::PowR => l::pow(x, y),
        BinF::Atan2 => l::atan2(x, y),
        BinF::Hypot => l::hypot(x, y),
        BinF::MaxR => {
            if x > y {
                x
            } else {
                y
            }
        }
        BinF::MinR => {
            if x < y {
                x
            } else {
                y
            }
        }
        BinF::ModR => l::fmod(x, y),
        BinF::AddI => a.wrapping_add(c) as f64,
        BinF::SubI => a.wrapping_sub(c) as f64,
        BinF::MulI => a.wrapping_mul(c) as f64,
        BinF::DivI => {
            if c == 0 {
                return Err(EvalError::DivByZero);
            }
            a.wrapping_div(c) as f64
        }
        BinF::ModI => {
            if c == 0 {
                return Err(EvalError::DivByZero);
            }
            a.wrapping_rem(c) as f64
        }
        BinF::PowI => powi(a, c) as f64,
        BinF::MaxI => a.max(c) as f64,
        BinF::MinI => a.min(c) as f64,
        // LRM 4.2.11: both shifts fill with zeros; the count is unsigned, so a count of 32 or
        // more (or a negative one) shifts every bit out
        BinF::ShlI => (a as u32).checked_shl(c as u32).unwrap_or(0) as i32 as f64,
        BinF::ShrI => (a as u32).checked_shr(c as u32).unwrap_or(0) as i32 as f64,
        BinF::AndI => (a & c) as f64,
        BinF::OrI => (a | c) as f64,
        BinF::XorI => (a ^ c) as f64,
        BinF::LtR => b(x < y),
        BinF::LeR => b(x <= y),
        BinF::GtR => b(x > y),
        BinF::GeR => b(x >= y),
        BinF::EqR => b(x == y),
        BinF::NeR => b(x != y),
        BinF::LtI => b(a < c),
        BinF::LeI => b(a <= c),
        BinF::GtI => b(a > c),
        BinF::GeI => b(a >= c),
        BinF::EqI => b(a == c),
        BinF::NeI => b(a != c),
        BinF::EqS | BinF::NeS => unreachable!("strings handled by the caller"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lower::{VT_K, VT_Q};
    use crate::{SourceMap, lower, parse_file};

    fn compile(src: &str) -> Module {
        let mut sm = SourceMap::default();
        let s = src.to_string();
        let mut rd = |_: &str| Some(s.clone());
        let f = parse_file("t.va", &mut rd, &mut sm).unwrap();
        lower::lower(&f, None).unwrap_or_else(|d| panic!("{}", d.render(&sm)))
    }

    const DIODE: &str = r#"`include "disciplines.vams"
`include "constants.vams"
module d(a, c);
  inout a, c; electrical a, c, ai;
  parameter real is = 1e-14 from (0:inf);
  parameter real n = 1.0;
  parameter real rs = 0.0 from [0:inf);
  parameter real cj = 1p;
  real vd, id, vt;
  analog begin
    vt = n * $vt;
    vd = $limit(V(ai, c), "pnjlim", vt, 0.6);
    id = is * (limexp(vd / vt) - 1.0);
    I(ai, c) <+ id + ddt(cj * vd);
    if (rs > 0) I(a, ai) <+ V(a, ai) / rs;
    else V(a, ai) <+ 0;
  end
endmodule
"#;

    fn ctx<'e>(x: &'e [f64], none: &'e dyn Fn(&str) -> Option<f64>) -> Ctx<'e> {
        Ctx {
            x,
            temperature: 300.15,
            abstime: 0.0,
            initial_step: false,
            final_step: false,
            analysis: &["tran"],
            simparam: none,
        }
    }

    #[test]
    fn diode_values_jacobian_and_collapse() {
        let m = compile(DIODE);
        assert_eq!(m.n_nodes(), 3);
        assert_eq!(m.collapses.len(), 1);
        let none = |_: &str| None;
        // rs = 0: a and ai collapse
        let inst0 = Instance::new(&m, &[], 300.15).unwrap();
        assert!(inst0.collapsed[0]);
        // rs = 10: no collapse; check F and dF/dx against central differences
        let mut inst = Instance::new(&m, &[(2, 10.0)], 300.15).unwrap();
        assert!(!inst.collapsed[0]);
        let x = [0.7, 0.0, 0.65];
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        let vt = VT_K * 300.15 / VT_Q;
        let id = 1e-14 * (fs_libm::exp(0.65 / vt) - 1.0);
        let f_ai = o.get(&m, Out::F(2));
        assert!(
            (f_ai - (id - 0.05 / 10.0)).abs() <= 1e-15 + 1e-12 * id.abs(),
            "{f_ai}"
        );
        assert!((o.get(&m, Out::Q(2)) - 1e-12 * 0.65).abs() < 1e-24);
        let g = o.get(&m, Out::JF(2, 2));
        let gd = (id + 1e-14) / vt;
        assert!((g - (gd + 0.1)).abs() < 1e-9 * g.abs(), "{g} {gd}");
        // second evaluation far away: pnjlim limits, residual corrected to the true point
        let x2 = [1.5, 0.0, 1.5];
        let o2 = eval(&m, &mut inst, &ctx(&x2, &none)).unwrap();
        let lim = inst.lim_state[0].unwrap();
        assert!(lim < 1.5, "limited {lim}");
        let il = 1e-14 * (fs_libm::exp(lim / vt) - 1.0);
        let gl = 1e-14 * fs_libm::exp(lim / vt) / vt;
        let want = il + gl * (1.5 - lim);
        let got = o2.get(&m, Out::F(2));
        assert!((got - want).abs() <= 1e-9 * want.abs(), "{got} {want}");
    }

    #[test]
    fn resistor_and_param_range() {
        let m = compile(
            r#"`include "disciplines.vams"
module r(a, b);
  inout a, b; electrical a, b;
  parameter real r = 1k from (0:inf);
  analog I(a, b) <+ V(a, b) / r;
endmodule
"#,
        );
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.0).unwrap();
        let o = eval(&m, &mut inst, &ctx(&[2.0, 1.0], &none)).unwrap();
        assert_eq!(o.get(&m, Out::F(0)), 1e-3);
        assert_eq!(o.get(&m, Out::F(1)), -1e-3);
        assert_eq!(o.get(&m, Out::JF(0, 0)), 1e-3);
        assert_eq!(o.get(&m, Out::JF(0, 1)), -1e-3);
        assert_eq!(o.get(&m, Out::JF(1, 0)), -1e-3);
        assert!(matches!(
            Instance::new(&m, &[(0, -1.0)], 300.0),
            Err(EvalError::Fail(_))
        ));
    }

    fn var(m: &Module, inst: &Instance, name: &str) -> f64 {
        let i = m.vars.iter().position(|v| v.name == name).expect(name);
        inst.vars[i]
    }

    fn node(m: &Module, name: &str) -> u32 {
        m.nodes.iter().position(|n| n.name == name).expect(name) as u32
    }

    fn compile_err(src: &str) -> String {
        let mut sm = SourceMap::default();
        let s = src.to_string();
        let mut rd = |_: &str| Some(s.clone());
        let f = parse_file("t.va", &mut rd, &mut sm).unwrap();
        match lower::lower(&f, None) {
            Ok(_) => "ok".into(),
            Err(d) => d.key.clone(),
        }
    }

    /// F rows and dF/dx against central differences at `x` (no `$limit` in the module).
    fn fd_check(m: &Module, inst: &mut Instance, x: &[f64]) {
        let none = |_: &str| None;
        let n = m.n_nodes();
        let o = eval(m, inst, &ctx(x, &none)).unwrap();
        for c in 0..n {
            let h = 1e-6 * (1.0 + x[c].abs());
            let mut xp = x.to_vec();
            let mut xm = x.to_vec();
            xp[c] += h;
            xm[c] -= h;
            let op = eval(m, inst, &ctx(&xp, &none)).unwrap();
            let om = eval(m, inst, &ctx(&xm, &none)).unwrap();
            for r in 0..n as u32 {
                let fd = (op.get(m, Out::F(r)) - om.get(m, Out::F(r))) / (2.0 * h);
                let j = o.get(m, Out::JF(r, c as u32));
                assert!(
                    (fd - j).abs() <= 1e-6 * (1.0 + j.abs()),
                    "dF({r})/dx({c}): jac {j} fd {fd}"
                );
            }
        }
    }

    const HDR: &str = "`include \"disciplines.vams\"\n`include \"constants.vams\"\n";

    #[test]
    fn ddx_partials_lrm_examples() {
        let m = compile(&format!(
            "{HDR}module d(a, c, pin, nin);
  inout a, c, pin, nin; electrical a, c, pin, nin;
  parameter real is = 1e-14;
  real idio, gdio, vin, one, minusone, zero;
  analog begin
    idio = is * (limexp(V(a, c) / $vt) - 1);
    gdio = ddx(idio, V(a));
    vin = V(pin, nin);
    one = ddx(vin, V(pin));
    minusone = ddx(vin, V(nin));
    zero = ddx(vin, V(a));
    I(a, c) <+ idio;
  end
endmodule
"
        ));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let x = [0.6, 0.1, 2.0, 0.5];
        eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        let vt = VT_K * 300.15 / VT_Q;
        let g = 1e-14 * fs_libm::exp(0.5 / vt) / vt;
        let gd = var(&m, &inst, "gdio");
        assert!((gd - g).abs() <= 1e-12 * g, "{gd} {g}");
        assert_eq!(var(&m, &inst, "one"), 1.0);
        assert_eq!(var(&m, &inst, "minusone"), -1.0);
        assert_eq!(var(&m, &inst, "zero"), 0.0);
        // a ddx argument that depends on a ddx result: a second ddx2 pass (third derivatives)
        let m3 = compile(&format!(
            "{HDR}module d(a, c); inout a, c; electrical a, c; real g, h;
  analog begin g = ddx(V(a, c) * V(a, c), V(a)); h = ddx(g * V(a) * V(a), V(a)); I(a, c) <+ h; end
endmodule
"
        ));
        let mut i3 = Instance::new(&m3, &[], 300.15).unwrap();
        let x3 = [0.7, 0.2];
        // h = d(2 (a - c) a^2)/da = 6 a^2 - 4 a c
        let o = eval(&m3, &mut i3, &ctx(&x3, &none)).unwrap();
        let h = 6.0 * 0.49 - 4.0 * 0.7 * 0.2;
        assert!(
            (o.get(&m3, Out::F(0)) - h).abs() <= 1e-14,
            "{}",
            o.get(&m3, Out::F(0))
        );
        fd_check(&m3, &mut i3, &x3);
        // a ddx argument through an analog function call: no tangent, declines
        let e = compile_err(&format!(
            "{HDR}module d(a, c); inout a, c; electrical a, c; real g;
  analog function real sq; input x; real x; sq = x * x; endfunction
  analog begin g = ddx(sq(V(a, c)), V(a)); I(a, c) <+ g; end
endmodule
"
        ));
        assert_eq!(e, "va:ddx_function");
        // V(a,b) is not an unknown
        let e = compile_err(&format!(
            "{HDR}module d(a, c); inout a, c; electrical a, c; real g;
  analog begin g = ddx(V(a, c), V(a, c)); I(a, c) <+ V(a, c); end
endmodule
"
        ));
        assert_eq!(e, "va:ddx_probe");
    }

    /// Ddx results in contributions (second derivatives via the ddx2 tangents):
    /// Jacobian against central differences, ddx values against differences of the primal.
    #[test]
    fn ddx_result_in_contribution_second_derivatives() {
        let m = compile(&format!(
            "{HDR}module d2(a, c, b, n);
  inout a, c, b, n; electrical a, c, b, n;
  real q, t, cg, s, u, k;
  integer i;
  analog begin
    t = V(a, c) * V(b, c);
    q = 1e-3 * (exp(V(a, c) / 2) + t * t + sqrt(1 + V(b) * V(b)) + pow(1.5 + V(a), 1.7)
        + tanh(V(b, a)) + abs(V(a, b)) + max(V(a), V(b)) * limexp(V(c)) + V(a) / (2 + V(b) * V(b))
        + (V(a) + 2) ** 1.3 + log(3 + V(b)) + ln(2 + V(a)) * cos(V(b)) + atan(V(a)) + sinh(V(b)));
    if (V(a) > 0.3) q = q * V(a); else q = q + V(b);
    s = 1;
    for (i = 0; i < 3; i = i + 1) s = s * V(b) + q;
    k = (V(c) > 0) ? V(c) * V(c) : -V(c);
    cg = ddx(q, V(a));
    u = ddx(s, V(b));
    I(a, c) <+ cg * V(n) + ddx(k * V(a), V(c));
    I(b, c) <+ u + ddx(atan2(V(a), 1 + V(b) * V(b)) + hypot(V(a), V(b)) + min(V(a), 0.2 * V(b)), V(b));
    I(n) <+ V(n) + 1e-3 * ddx(q, V(b)) * ddx(q, V(c));
  end
endmodule
"
        ));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        for x in [[0.6, 0.1, 0.4, 0.7], [0.2, -0.3, 0.9, -0.4]] {
            fd_check(&m, &mut inst, &x);
            // cg = dq/dV(a) and u = ds/dV(b) against differences of q and s
            eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
            let (cg, u) = (var(&m, &inst, "cg"), var(&m, &inst, "u"));
            for (c, name, d) in [(0usize, "q", cg), (2, "s", u)] {
                let h = 1e-6;
                let mut xp = x;
                let mut xm = x;
                xp[c] += h;
                xm[c] -= h;
                eval(&m, &mut inst, &ctx(&xp, &none)).unwrap();
                let p = var(&m, &inst, name);
                eval(&m, &mut inst, &ctx(&xm, &none)).unwrap();
                let fd = (p - var(&m, &inst, name)) / (2.0 * h);
                assert!(
                    (fd - d).abs() <= 1e-7 * (1.0 + d.abs()),
                    "d{name}: {d} fd {fd}"
                );
            }
        }
    }

    /// A temporary reused for a ddx() result (operating-point style) after it fed a
    /// ddx() argument: the webs are renamed apart, the second derivatives are exact. Without
    /// the split the two ddx() calls block each other (va:ddx_nested).
    #[test]
    fn ddx_reused_temporary_webs() {
        let m = compile(&format!(
            "{HDR}module w(a, c); inout a, c; electrical a, c; real t, q, op;
  analog begin
    t = V(a, c) * V(a, c) * V(a, c);
    if (V(c) > 0.5) t = t + V(c) * V(a);
    q = ddx(t, V(a));
    I(a, c) <+ q;
    t = ddx(q * V(a, c), V(a));
    op = t;
  end
endmodule
"
        ));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        for x in [[0.7, 0.2], [0.3, 0.9]] {
            fd_check(&m, &mut inst, &x);
            let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
            let v = x[0] - x[1];
            let cv = if x[1] > 0.5 { x[1] } else { 0.0 };
            let q = 3.0 * v * v + cv;
            assert!(
                (o.get(&m, Out::F(0)) - q).abs() <= 1e-14,
                "{}",
                o.get(&m, Out::F(0))
            );
            // op = d(q (a - c))/da = 6 v^2 + (3 v^2 + cv)
            let op = 9.0 * v * v + cv;
            assert!((var(&m, &inst, "op") - op).abs() <= 1e-14);
            assert_eq!(var(&m, &inst, "t"), var(&m, &inst, "op"));
        }
        // a value of the previous evaluation (read before the assignment) is a constant
        // of this evaluation: no derivatives through the ddx() result stored at the end
        let m = compile(&format!(
            "{HDR}module p(a); inout a; electrical a; real t, q;
  analog begin
    q = ddx(t * V(a) * V(a), V(a));
    I(a) <+ q;
    t = ddx(V(a) * V(a) * V(a), V(a));
  end
endmodule
"
        ));
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let x = [0.5];
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        assert_eq!((o.get(&m, Out::F(0)), o.get(&m, Out::JF(0, 0))), (0.0, 0.0));
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        // t = 3 a^2 from the first evaluation; q = 2 t a, dq/da = 2 t
        let t = 3.0 * 0.25;
        assert_eq!(o.get(&m, Out::F(0)), 2.0 * t * 0.5);
        assert_eq!(o.get(&m, Out::JF(0, 0)), 2.0 * t);
        assert_eq!(var(&m, &inst, "t"), t);
        // true nesting through an analog function still declines
        let e = compile_err(&format!(
            "{HDR}module d(a, c); inout a, c; electrical a, c; real g, h;
  analog function real sq; input x; real x; sq = x * x; endfunction
  analog begin g = ddx(V(a, c) * V(a, c), V(a)); h = sq(g); I(a, c) <+ ddx(h, V(a)); end
endmodule
"
        ));
        assert!(e == "va:ddx_function" || e == "va:ddx_nested", "{e}");
        // A ddx() argument that depends on a ddx() result through plain variables, with
        // the result in a contribution (third derivatives in the Jacobian): the ddx() calls
        // become symbolic derivatives, so it lowers exactly (never with dropped terms).
        // g = 3 v^2, h = 3 v^3, ddx(h, V(a)) = 9 v^2 (3 v^2 if g were a constant), and the
        // Jacobian 18 v needs d2g/dv2 (12 v without it): fd_check pins both.
        let m = compile(&format!(
            "{HDR}module q(a, c); inout a, c; electrical a, c; real g, h;
  analog begin
    g = ddx(V(a, c) * V(a, c) * V(a, c), V(a)); h = g * V(a, c); I(a, c) <+ ddx(h, V(a));
  end
endmodule
"
        ));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        for x in [[0.7, 0.2], [0.3, 0.9]] {
            fd_check(&m, &mut inst, &x);
            let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
            let v = x[0] - x[1];
            let f = o.get(&m, Out::F(0));
            assert!((f - 9.0 * v * v).abs() <= 1e-14, "{f}");
            let j = o.get(&m, Out::JF(0, 0));
            assert!((j - 18.0 * v).abs() <= 1e-13, "{j}");
        }
    }

    #[test]
    fn potential_source_resistor_and_inductor() {
        // LRM 5.6.3: V(res) <+ R * I(res); inductor V <+ L * ddt(I)
        let m = compile(&format!(
            "{HDR}module r(p, n, q);
  inout p, n, q; electrical p, n, q;
  parameter real r = 50, l = 1u;
  branch (p, n) res;
  analog begin
    V(res) <+ r * I(res);
    V(n, q) <+ l * ddt(I(n, q));
  end
endmodule
"
        ));
        assert_eq!(m.n_nodes(), 5);
        let br = node(&m, "flow(res)");
        let bl = node(&m, "flow(n,q)");
        assert_eq!(m.nodes[br as usize].flow_of, Some((Some(0), Some(1))));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let x = [3.0, 1.0, 0.25, 0.04, -0.5];
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        // KCL: branch flows leave p (res) and n (inductor), enter n and q
        assert_eq!(o.get(&m, Out::F(0)), 0.04);
        assert_eq!(o.get(&m, Out::F(1)), -0.04 - 0.5);
        assert_eq!(o.get(&m, Out::F(2)), 0.5);
        // rows: V(p,n) - r i = 2 - 2 = 0; V(n,q) with Q = -l i
        assert_eq!(o.get(&m, Out::F(br)), 2.0 - 50.0 * 0.04);
        assert_eq!(o.get(&m, Out::F(bl)), 0.75);
        assert_eq!(o.get(&m, Out::Q(bl)), -1e-6 * -0.5);
        assert_eq!(o.get(&m, Out::JQ(bl, bl)), -1e-6);
        assert_eq!(o.get(&m, Out::JF(br, br)), -50.0);
        fd_check(&m, &mut inst, &x);
    }

    #[test]
    fn flow_probe_of_flow_source_and_probe_branch() {
        // LRM 4.5.6: implicit equation I(a,c) = f(V(a,c) - RS * I(a,c)); LRM 5.6.1.3 ex. 3:
        // CCCS with a zero-potential probe branch
        let m = compile(&format!(
            "{HDR}module d(a, c, p, n, ps, ns);
  inout a, c, p, n, ps, ns; electrical a, c, p, n, ps, ns;
  parameter real is = 1e-14, rs = 2.0, k = 3.0;
  real idio;
  analog begin
    idio = is * (limexp((V(a, c) - rs * I(a, c)) / $vt) - 1);
    I(a, c) <+ idio;
    I(p, n) <+ k * I(ps, ns);
  end
endmodule
"
        ));
        let fd = node(&m, "flow(a,c)");
        let fp = node(&m, "flow(ps,ns)");
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let mut x = vec![0.0; m.n_nodes()];
        x[0] = 0.7;
        x[fd as usize] = 1e-3;
        x[4] = 0.3;
        x[5] = 0.1;
        x[fp as usize] = 2e-3;
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        let vt = VT_K * 300.15 / VT_Q;
        let id = 1e-14 * (fs_libm::exp((0.7 - 2.0 * 1e-3) / vt) - 1.0);
        assert_eq!(o.get(&m, Out::F(0)), 1e-3);
        assert_eq!(o.get(&m, Out::F(fd)), 1e-3 - id);
        // probe branch: row V(ps) - V(ns), KCL with the probed flow; CCCS from p to n
        assert_eq!(o.get(&m, Out::F(fp)), 0.3 - 0.1);
        assert_eq!(o.get(&m, Out::F(4)), 2e-3);
        assert_eq!(o.get(&m, Out::F(2)), 3.0 * 2e-3);
        fd_check(&m, &mut inst, &x);
    }

    #[test]
    fn switch_branch_value_retention() {
        // LRM 5.6.1.3 example 2 (potential of 7 retained) and the relay of 5.4.3
        let m = compile(&format!(
            "{HDR}module s(p, n, a, b, ps, ns);
  inout p, n, a, b, ps, ns; electrical p, n, a, b, ps, ns;
  analog begin
    V(p, n) <+ 1.0;
    I(p, n) <+ 2.0;
    V(p, n) <+ 3.0;
    V(p, n) <+ 4.0;
    if (V(ps, ns) > 0.5) V(a, b) <+ 0;
    else I(a, b) <+ 0;
    I(a, b) <+ 0 * I(a, b);
  end
endmodule
"
        ));
        let f1 = node(&m, "flow(p,n)");
        let f2 = node(&m, "flow(a,b)");
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let mut x = vec![0.0; m.n_nodes()];
        x[0] = 10.0;
        x[2] = 1.5;
        x[3] = 0.5;
        x[f2 as usize] = 0.25;
        // closed switch then flow contribution 0: the flow source wins (retention)
        x[4] = 1.0;
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        assert_eq!(o.get(&m, Out::F(f1)), 10.0 - 7.0);
        assert_eq!(o.get(&m, Out::F(f2)), 0.25);
        assert_eq!(o.get(&m, Out::JF(f2, 2)), 0.0);
        fd_check(&m, &mut inst, &x);
    }

    #[test]
    fn relay_switch_branch() {
        let m = compile(&format!(
            "{HDR}module relay(p, n, ps, ns);
  inout p, n, ps, ns; electrical p, n, ps, ns;
  parameter real vth = 0.5;
  integer closed;
  analog begin
    closed = (V(ps, ns) > vth ? 1 : 0);
    if (closed) V(p, n) <+ 0;
    else I(p, n) <+ 0;
  end
endmodule
"
        ));
        let f = node(&m, "flow(p,n)");
        assert!(m.collapses.is_empty());
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[], 300.15).unwrap();
        let mut x = vec![2.0, 0.5, 1.0, 0.0, 0.125];
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        assert_eq!(o.get(&m, Out::F(f)), 1.5);
        assert_eq!(o.get(&m, Out::JF(f, 0)), 1.0);
        assert_eq!(o.get(&m, Out::F(0)), 0.125);
        x[2] = 0.0;
        let o = eval(&m, &mut inst, &ctx(&x, &none)).unwrap();
        assert_eq!(o.get(&m, Out::F(f)), 0.125);
        assert_eq!(o.get(&m, Out::JF(f, 0)), 0.0);
        assert_eq!(o.get(&m, Out::JF(f, f)), 1.0);
    }

    /// A real value converts to an integer by rounding to the nearest, ties away from
    /// zero (LRM 4.2.1.1), for variables, parameter defaults and given parameter values alike;
    /// the shifts work on the 32-bit pattern (LRM 4.2.11).
    #[test]
    fn integers_round_and_shift_logically() {
        let m = compile(&format!(
            "{HDR}module d(a, c); inout a, c; electrical a, c;
  parameter integer k = 1.5; parameter integer g = 0 from [0:3];
  integer n1, n2, n3, n4, s1, s2, s3, s4, s5;
  analog begin n1 = 2.5; n2 = -2.5; n3 = 2.4999; n4 = V(a, c);
    s1 = -8 >> 1; s2 = 8 >> 1; s3 = -8 >> 32; s4 = 1 << 31; s5 = -8 >> 0;
    I(a, c) <+ k * n1 + g; end
endmodule
"
        ));
        let none = |_: &str| None;
        let mut inst = Instance::new(&m, &[(1, 2.7)], 300.0).unwrap();
        assert_eq!(inst.params, [2.0, 3.0]);
        eval(&m, &mut inst, &ctx(&[-0.5, 0.0], &none)).unwrap();
        for (n, want) in [
            ("n1", 3.0),
            ("n2", -3.0),
            ("n3", 2.0),
            ("n4", -1.0),
            ("s1", 2147483644.0),
            ("s2", 4.0),
            ("s3", 0.0),
            ("s4", -2147483648.0),
            ("s5", -8.0),
        ] {
            assert_eq!(var(&m, &inst, n), want, "{n}");
        }
        // the range check sees the rounded value
        assert!(Instance::new(&m, &[(1, 3.4)], 300.0).is_ok());
        assert!(matches!(
            Instance::new(&m, &[(1, 3.6)], 300.0),
            Err(EvalError::Fail(_))
        ));
    }

    #[test]
    fn event_analysis_lists_are_names() {
        let e = |ev: &str| {
            compile_err(&format!(
                "{HDR}module d(a, c); inout a, c; electrical a, c; real g;
  analog begin @({ev}) g = 1; I(a, c) <+ g * V(a, c); end
endmodule
"
            ))
        };
        assert_eq!(e("initial_step(\"tran\", \"dc\")"), "ok");
        assert_eq!(e("final_step(\"tran\")"), "ok");
        assert_eq!(e("initial_step(1)"), "va:event:args");
    }
}
