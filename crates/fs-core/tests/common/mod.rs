//! Test devices and an IR builder for fs-core tests. The real devices are 's; these are
//! minimal kinds exercising every part of the contract: CONST (R, incidence), STEP (sources),
//! ITER (diode), linear C/L/K through `PlanCx`, nonlinear charges, decisions, breakpoints.
#![allow(dead_code)]

pub mod circuits;

use std::collections::HashMap;

use fs_dev::api::{
    Class, Decisions, Decline, DeviceKind, EvalError, Group, Init, IterCx, IterStatus, Phase,
    PlanCx, States, StepCx, Tier, integrate,
};
use fs_ir::{
    Analysis, Circuit, InstFlags, InstId, InstKind, Instance, Param, Source, Unknown, UnknownKind,
    Value, Wave, WaveKind,
};

pub static REG: &[&dyn DeviceKind] = &[
    &fs_dev::resistor::Resistor,
    &TCap,
    &TInd,
    &TMut,
    &TVsrc,
    &TIsrc,
    &TDiode,
];

fn num(i: &Instance, k: &str) -> Option<f64> {
    fs_dev::params::num(&i.params, k)
}

// ---------------------------------------------------------------- waveforms (test-only)

/// Test waveform: DC, PULSE(v1 v2 td tr tf pw per) or SIN(vo va freq).
#[derive(Clone, Copy, Debug)]
pub enum TWave {
    Dc(f64),
    Pulse([f64; 7]),
    Sin(f64, f64, f64),
}

impl TWave {
    fn of(i: &Instance) -> TWave {
        let src = i.source.as_ref();
        let dc = src.and_then(|s| s.dc).or(num(i, "value")).unwrap_or(0.0);
        match src.and_then(|s| s.wave.as_ref()) {
            Some(w) if w.kind == WaveKind::Pulse => {
                let mut a = [0.0, 0.0, 0.0, 1e-9, 1e-9, f64::INFINITY, f64::INFINITY];
                for (k, v) in w.args.iter().enumerate().take(7) {
                    a[k] = *v;
                }
                TWave::Pulse(a)
            }
            Some(w) if w.kind == WaveKind::Sin => TWave::Sin(w.args[0], w.args[1], w.args[2]),
            _ => TWave::Dc(dc),
        }
    }

    pub fn value(&self, t: f64) -> f64 {
        match *self {
            TWave::Dc(v) => v,
            TWave::Sin(vo, va, f) => vo + va * fs_libm::sin(2.0 * std::f64::consts::PI * f * t),
            TWave::Pulse([v1, v2, td, tr, tf, pw, per]) => {
                if t <= td {
                    return v1;
                }
                let mut tt = t - td;
                if per.is_finite() && per > 0.0 {
                    tt -= (tt / per).floor() * per;
                }
                if tt < tr {
                    v1 + (v2 - v1) * tt / tr
                } else if tt <= tr + pw {
                    v2
                } else if tt < tr + pw + tf {
                    v2 + (v1 - v2) * (tt - tr - pw) / tf
                } else {
                    v1
                }
            }
        }
    }

    /// Corners of the period containing `t` and of the next one.
    fn corners(&self, t: f64, sink: &mut dyn FnMut(f64)) {
        if let TWave::Pulse([_, _, td, tr, tf, pw, per]) = *self {
            let k0 = if per.is_finite() && per > 0.0 && t > td {
                ((t - td) / per).floor()
            } else {
                0.0
            };
            for k in [k0, k0 + 1.0] {
                let base = if per.is_finite() { td + k * per } else { td };
                for c in [0.0, tr, tr + pw, tr + pw + tf] {
                    if (base + c).is_finite() {
                        sink(base + c);
                    }
                }
                if !per.is_finite() {
                    break;
                }
            }
        }
    }
}

// ---------------------------------------------------------------- C, L, K

pub struct TCap;
impl DeviceKind for TCap {
    fn key(&self) -> &'static str {
        "test:C"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Capacitor
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let c =
                num(&inst, "value").ok_or_else(|| Decline::new("test:C:novalue", Some(i), ""))?;
            cx.capacitance(i, inst.terminals[0], inst.terminals[1], c * inst.m, true);
        }
        Ok(None)
    }
}

pub struct TInd;
struct IndGroup {
    cells: Vec<[u32; 5]>,
    rser: Vec<f64>,
}
impl DeviceKind for TInd {
    fn key(&self) -> &'static str {
        "test:L"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Inductor
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = IndGroup {
            cells: Vec::new(),
            rser: Vec::new(),
        };
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let (a, b) = (inst.terminals[0], inst.terminals[1]);
            let br = inst
                .branch
                .ok_or_else(|| Decline::new("test:L:nobranch", Some(i), ""))?;
            let l =
                num(&inst, "value").ok_or_else(|| Decline::new("test:L:novalue", Some(i), ""))?;
            // branch row convention: x[a] - x[b] - Rser*i (core adds -ag0*L and +history)
            g.cells.push([
                cx.matrix(i, a, br, Class::Const),
                cx.matrix(i, b, br, Class::Const),
                cx.matrix(i, br, a, Class::Const),
                cx.matrix(i, br, b, Class::Const),
                cx.matrix(i, br, br, Class::Const),
            ]);
            g.rser.push(num(&inst, "rser").unwrap_or(0.0));
            cx.inductance(i, br, l);
        }
        Ok(Some(Box::new(g)))
    }
}
impl Group for IndGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_const(&self, out: &mut [f64]) {
        for (k, c) in self.cells.iter().enumerate() {
            out[c[0] as usize] = 1.0;
            out[c[1] as usize] = -1.0;
            out[c[2] as usize] = 1.0;
            out[c[3] as usize] = -1.0;
            out[c[4] as usize] = -self.rser[k];
        }
    }
}

pub struct TMut;
impl DeviceKind for TMut {
    fn key(&self) -> &'static str {
        "test:K"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Mutual
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        for &i in insts {
            let c = cx.circuit();
            let inst = &c.instances[i as usize];
            let (l1, l2) = (
                &c.instances[inst.controls[0] as usize],
                &c.instances[inst.controls[1] as usize],
            );
            let k = num(inst, "value").unwrap_or(1.0);
            let m = k * (num(l1, "value").unwrap() * num(l2, "value").unwrap()).sqrt();
            let (b1, b2) = (l1.branch.unwrap(), l2.branch.unwrap());
            cx.mutual(i, b1, b2, m);
        }
        Ok(None)
    }
}

// ---------------------------------------------------------------- sources

pub struct TVsrc;
struct VGroup {
    wave: Vec<TWave>,
    cells: Vec<[u32; 4]>,
    rhs: Vec<u32>,
}
impl DeviceKind for TVsrc {
    fn key(&self) -> &'static str {
        "test:V"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Vsource
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = VGroup {
            wave: Vec::new(),
            cells: Vec::new(),
            rhs: Vec::new(),
        };
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let (p, n) = (inst.terminals[0], inst.terminals[1]);
            let br = inst
                .branch
                .ok_or_else(|| Decline::new("test:V:nobranch", Some(i), ""))?;
            g.wave.push(TWave::of(&inst));
            g.cells.push([
                cx.matrix(i, p, br, Class::Const),
                cx.matrix(i, n, br, Class::Const),
                cx.matrix(i, br, p, Class::Const),
                cx.matrix(i, br, n, Class::Const),
            ]);
            g.rhs.push(cx.rhs(i, br, Class::Step));
        }
        Ok(Some(Box::new(g)))
    }
}
impl Group for VGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_const(&self, out: &mut [f64]) {
        for c in &self.cells {
            out[c[0] as usize] = 1.0;
            out[c[1] as usize] = -1.0;
            out[c[2] as usize] = 1.0;
            out[c[3] as usize] = -1.0;
        }
    }
    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        for (k, w) in self.wave.iter().enumerate() {
            out[self.rhs[k] as usize] = cx.src_fact * w.value(cx.t);
        }
    }
    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for w in &self.wave {
            w.corners(cx.t, sink);
        }
    }
}

pub struct TIsrc;
struct IGroup {
    wave: Vec<TWave>,
    rhs: Vec<[u32; 2]>,
}
impl DeviceKind for TIsrc {
    fn key(&self) -> &'static str {
        "test:I"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Isource
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = IGroup {
            wave: Vec::new(),
            rhs: Vec::new(),
        };
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            g.wave.push(TWave::of(&inst));
            g.rhs.push([
                cx.rhs(i, inst.terminals[0], Class::Step),
                cx.rhs(i, inst.terminals[1], Class::Step),
            ]);
        }
        Ok(Some(Box::new(g)))
    }
}
impl Group for IGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_step(&mut self, cx: &StepCx, _st: &mut States, out: &mut [f64]) {
        for (k, w) in self.wave.iter().enumerate() {
            let v = cx.src_fact * w.value(cx.t);
            out[self.rhs[k][0] as usize] = -v;
            out[self.rhs[k][1] as usize] = v;
        }
    }
    fn breakpoints(&mut self, cx: &StepCx, sink: &mut dyn FnMut(f64)) {
        for w in &self.wave {
            w.corners(cx.t, sink);
        }
    }
}

// ---------------------------------------------------------------- diode

/// SPICE3 junction limiting (published algorithm; the `vold <= 0` step only for `vnew > vt`,
/// as fs_spec::limit::pnjlim).
pub fn pnjlim(vnew: f64, vold: f64, vt: f64, vcrit: f64) -> (f64, bool) {
    if vnew > vcrit && (vnew - vold).abs() > 2.0 * vt && (vold > 0.0 || vnew > vt) {
        let v = if vold > 0.0 {
            let arg = 1.0 + (vnew - vold) / vt;
            if arg > 0.0 {
                vold + vt * fs_libm::log(arg)
            } else {
                vcrit
            }
        } else {
            vt * fs_libm::log(vnew / vt)
        };
        (v, true)
    } else {
        (vnew, false)
    }
}

pub struct TDiode;
struct DGroup {
    a: Vec<u32>,
    c: Vec<u32>,
    is: Vec<f64>,
    vt: Vec<f64>,
    vcrit: Vec<f64>,
    cj: Vec<f64>,
    st: Vec<u32>,
    dec: Vec<u32>,
    cells: Vec<[u32; 6]>,
    gmin: f64,
}
impl DeviceKind for TDiode {
    fn key(&self) -> &'static str {
        "test:D"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Diode
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let mut g = DGroup {
            a: vec![],
            c: vec![],
            is: vec![],
            vt: vec![],
            vcrit: vec![],
            cj: vec![],
            st: vec![],
            dec: vec![],
            cells: vec![],
            gmin: cx.run().gmin,
        };
        for &i in insts {
            let inst = cx.circuit().instances[i as usize].clone();
            let (a, c) = (inst.terminals[0], inst.terminals[1]);
            let is = num(&inst, "is").unwrap_or(1e-14);
            let vt = num(&inst, "n").unwrap_or(1.0) * 0.025852;
            let cj = num(&inst, "cj").unwrap_or(0.0);
            g.a.push(a);
            g.c.push(c);
            g.is.push(is);
            g.vt.push(vt);
            g.vcrit
                .push(vt * fs_libm::log(vt / (std::f64::consts::SQRT_2 * is)));
            g.cj.push(cj);
            // states: vd, id, gd, q, iq
            let s = cx.states(i, 5);
            g.st.push(s);
            if cj > 0.0 {
                cx.charge(i, s + 3, s + 4);
            }
            g.dec.push(cx.decision(i));
            g.cells.push([
                cx.matrix(i, a, a, Class::Iter),
                cx.matrix(i, a, c, Class::Iter),
                cx.matrix(i, c, a, Class::Iter),
                cx.matrix(i, c, c, Class::Iter),
                cx.rhs(i, a, Class::Iter),
                cx.rhs(i, c, Class::Iter),
            ]);
        }
        Ok(Some(Box::new(g)))
    }
}
impl Group for DGroup {
    fn memory(&self) -> fs_dev::memory::Memory {
        fs_dev::memory::Memory::Refused("a part of the tests")
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        for k in 0..self.a.len() {
            let s = self.st[k] as usize;
            let (vt, vcrit, is) = (self.vt[k], self.vcrit[k], self.is[k]);
            let vd = match cx.mode.init {
                Init::Jct => vcrit,
                Init::Tran => st.hist[0][s],
                Init::Pred => {
                    let xf = cx.step.h / cx.step.delta_old[1];
                    (1.0 + xf) * st.hist[0][s] - xf * st.hist[1][s]
                }
                Init::Fix | Init::Float => {
                    let v = x[self.a[k] as usize] - x[self.c[k] as usize];
                    let (v, lim) = pnjlim(v, st.s0[s], vt, vcrit);
                    if lim {
                        status.noncon += 1;
                    }
                    v
                }
            };
            let e = fs_libm::exp(vd / vt);
            let mut id = is * (e - 1.0) + self.gmin * vd;
            let mut gd = is * e / vt + self.gmin;
            st.s0[s] = vd;
            st.s0[s + 1] = id;
            st.s0[s + 2] = gd;
            st.s0[s + 3] = self.cj[k] * vd;
            if self.cj[k] > 0.0 && cx.mode.phase == Phase::Tran {
                if cx.mode.init == Init::Tran {
                    st.s0[s + 4] = 0.0;
                }
                let (geq, ceq) = integrate(cx.step, st, s as u32 + 3, s as u32 + 4, self.cj[k]);
                gd += geq;
                id += ceq + geq * vd;
            }
            if !(id.is_finite() && gd.is_finite()) {
                return Err(EvalError {
                    inst: 0,
                    what: "diode overflow",
                });
            }
            let ieq = id - gd * vd;
            let c = &self.cells[k];
            out[c[0] as usize] = gd;
            out[c[1] as usize] = -gd;
            out[c[2] as usize] = -gd;
            out[c[3] as usize] = gd;
            out[c[4] as usize] = -ieq;
            out[c[5] as usize] = ieq;
            dec.bits[self.dec[k] as usize] = vd > vcrit;
            dec.cross[self.dec[k] as usize] = vd - vcrit;
        }
        Ok(status)
    }

    /// FSSPEC-2 S1: the junction current's linearization residual (the charge `cj*vd` is
    /// linear).
    fn consistency(&mut self, cx: &IterCx, x: &[f64], st: &mut States) -> Option<bool> {
        for k in 0..self.a.len() {
            let s = self.st[k] as usize;
            let (vt, is) = (self.vt[k], self.is[k]);
            let f = |v: f64| {
                let e = fs_libm::exp(v / vt);
                (is * (e - 1.0) + self.gmin * v, is * e / vt + self.gmin)
            };
            let v0 = st.s0[s];
            let v1 = x[self.a[k] as usize] - x[self.c[k] as usize];
            let ((f0, g0), (f1, _)) = (f(v0), f(v1));
            let r = f1 - (f0 + g0 * (v1 - v0));
            let tol = cx.step.run.reltol * fs_spec::fmax(f1.abs(), f0.abs()) + cx.step.run.abstol;
            if r.is_nan() || r.abs() > tol {
                return Some(false);
            }
        }
        Some(true)
    }
}

// ---------------------------------------------------------------- IR builder

#[derive(Default)]
pub struct B {
    pub c: Circuit,
    nodes: HashMap<String, u32>,
    needs_branch: Vec<usize>,
}

impl B {
    pub fn new() -> Self {
        let mut b = B::default();
        b.c.unknowns.push(Unknown {
            name: "0".into(),
            kind: UnknownKind::Ground,
        });
        b.c.temp = 27.0;
        b.nodes.insert("0".into(), 0);
        b
    }

    pub fn node(&mut self, n: &str) -> u32 {
        if let Some(&u) = self.nodes.get(n) {
            return u;
        }
        let u = self.c.unknowns.len() as u32;
        self.c.unknowns.push(Unknown {
            name: n.into(),
            kind: UnknownKind::Node,
        });
        self.nodes.insert(n.into(), u);
        u
    }

    fn inst(
        &mut self,
        name: &str,
        kind: InstKind,
        t: &[&str],
        params: &[(&str, f64)],
        branch: bool,
    ) -> InstId {
        let terminals = t.iter().map(|n| self.node(n)).collect();
        let i = self.c.instances.len();
        self.c.instances.push(Instance {
            name: name.into(),
            kind,
            terminals,
            branch: None,
            model: None,
            params: params
                .iter()
                .map(|(k, v)| Param {
                    key: (*k).into(),
                    value: Value::Num(*v),
                })
                .collect(),
            controls: vec![],
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        });
        if branch {
            self.needs_branch.push(i);
        }
        i as InstId
    }

    pub fn r(&mut self, name: &str, a: &str, b: &str, v: f64) -> InstId {
        self.inst(name, InstKind::Resistor, &[a, b], &[("value", v)], false)
    }
    pub fn cap(&mut self, name: &str, a: &str, b: &str, v: f64) -> InstId {
        self.inst(name, InstKind::Capacitor, &[a, b], &[("value", v)], false)
    }
    pub fn ind(&mut self, name: &str, a: &str, b: &str, v: f64) -> InstId {
        self.inst(name, InstKind::Inductor, &[a, b], &[("value", v)], true)
    }
    pub fn k(&mut self, name: &str, l1: InstId, l2: InstId, k: f64) -> InstId {
        let i = self.inst(name, InstKind::Mutual, &[], &[("value", k)], false);
        self.c.instances[i as usize].controls = vec![l1, l2];
        for l in [l1, l2] {
            self.c.instances[l as usize].flags.sensed_i = true;
        }
        i
    }
    pub fn diode(&mut self, name: &str, a: &str, c: &str, is: f64, n: f64, cj: f64) -> InstId {
        self.inst(
            name,
            InstKind::Diode,
            &[a, c],
            &[("is", is), ("n", n), ("cj", cj)],
            false,
        )
    }
    fn src(&mut self, name: &str, kind: InstKind, a: &str, b: &str, w: TWave) -> InstId {
        let i = self.inst(name, kind, &[a, b], &[], kind == InstKind::Vsource);
        let (dc, wave) = match w {
            TWave::Dc(v) => (Some(v), None),
            TWave::Pulse(a) => (
                None,
                Some(Wave {
                    kind: WaveKind::Pulse,
                    args: a.iter().copied().filter(|v| v.is_finite()).collect(),
                    ncycles: None,
                    pwl: vec![],
                    pwl_repeat: None,
                    samples: None,
                }),
            ),
            TWave::Sin(vo, va, f) => (
                None,
                Some(Wave {
                    kind: WaveKind::Sin,
                    args: vec![vo, va, f],
                    ncycles: None,
                    pwl: vec![],
                    pwl_repeat: None,
                    samples: None,
                }),
            ),
        };
        self.c.instances[i as usize].source = Some(Source { dc, ac: None, wave });
        i
    }
    pub fn v(&mut self, name: &str, a: &str, b: &str, w: TWave) -> InstId {
        self.src(name, InstKind::Vsource, a, b, w)
    }
    pub fn i(&mut self, name: &str, a: &str, b: &str, w: TWave) -> InstId {
        self.src(name, InstKind::Isource, a, b, w)
    }
    pub fn tran(&mut self, tstep: f64, tstop: f64, tmax: Option<f64>, uic: bool) {
        self.c.analyses.push(Analysis::Tran {
            tstep,
            tstop,
            tstart: 0.0,
            tmax,
            uic,
            startup: false,
            steady: Default::default(),
        });
    }
    pub fn op(&mut self) {
        self.c.analyses.push(Analysis::Op);
    }
    pub fn ic_node(&mut self, n: &str, v: f64) {
        let u = self.node(n);
        self.c.ic.push((u, v));
    }
    /// Branch unknowns are created at `build` (after all nodes, in instance order).
    pub fn build(mut self) -> Circuit {
        for &i in &self.needs_branch {
            let u = self.c.unknowns.len() as u32;
            self.c.unknowns.push(Unknown {
                name: format!("{}#branch", self.c.instances[i].name).into(),
                kind: UnknownKind::Branch,
            });
            self.c.instances[i].branch = Some(u);
        }
        self.c
    }
    /// After `build`: set `.ic` of an instance's branch current.
    pub fn ic_branch(c: &mut Circuit, inst: InstId, v: f64) {
        let b = c.instances[inst as usize].branch.unwrap();
        c.ic.push((b, v));
    }
}

/// Column index by name (case-free: columns are spelled as LTspice writes them, `I(L1)`).
pub fn col(w: &fs_ir::output::Waveforms, name: &str) -> usize {
    w.columns
        .iter()
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("no column {name} in {:?}", w.columns))
}
