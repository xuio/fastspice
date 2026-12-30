//! Verilog-A module instances (`InstKind::Va`; engine glue). The module
//! comes from a `.hdl` file, compiled by fs-va (our own compiler) at S1 once per group (one
//! group per `.model` card); every load runs the fs-va T0 interpreter per instance. Both
//! tiers run the same interpreter, so T0 = T1 holds by construction.
//!
//! Stamps (per instance, after the module's collapse decisions merged nodes):
//! - model node k -> unknown: ports -> terminals, internal nodes -> `Internal` unknowns, flow
//!   unknowns (branch currents of potential sources, flow probes) -> `Branch` unknowns;
//! - `F(r)` is the current out of row r into the device, `JF` its Jacobian; `Q(r)` is a
//!   charge integrated by [`integrate`] in the transient (open in DC), `JQ` scaled by `ag0`;
//! - Norton form: matrix = J, rhs = J x - F (sums in model output order, fixed);
//! - `$mfactor` / instance `m=` multiplies every output; no gmin is added.
//!
//! Variables that keep a value between evaluations (fs-va `keep`): every trial
//! evaluation starts from their values at the last accepted point, never from what another
//! Newton iterate or a rejected step left. The accepted values live in the engine's state
//! vectors in a transient (so every rollback of the core covers them) and in `Lane::base` for
//! operating points; they are computed by one evaluation at the accepted solution. Instances
//! without such a variable do none of this.
//!
//! A transient without operating point (`uic`, or a skipped one) starts with one evaluation at
//! the initial solution, which sets the charge states and the bound of the first step

use fs_ir::{Circuit, InstId, InstKind, UnknownId, UnknownKind, Value};
use fs_va::interp::{self, Ctx, Instance};
use fs_va::ir::{Module, Out};

use crate::memory::{Pack, Unpack};

use crate::api::{
    CellId, Class, Decisions, Decline, DeviceKind, EvalError, Group, IterCx, IterStatus, Phase,
    PhaseCx, PlanCx, StateId, States, StepCx, Tier, integrate,
};

pub struct VaKind;

/// One instance's planned stamp layout.
struct Lane {
    inst: InstId,
    va: Instance,
    m: f64,
    temp_k: f64,
    /// unknown per model node
    node_u: Vec<UnknownId>,
    /// per module output: (slot, kind) where kind 0 = F, 1 = Q, 2 = JF, 3 = JQ, 4 = dropped
    map: Vec<(u32, u8)>,
    /// matrix slots: (row slot, col unknown, cell)
    mat: Vec<(u32, UnknownId, CellId)>,
    /// row slots: (row unknown, rhs cell, charge state if the row has a charge)
    rows: Vec<(UnknownId, CellId, Option<StateId>)>,
    /// scratch
    xm: Vec<f64>,
    g: Vec<f64>,
    gq: Vec<f64>,
    f: Vec<f64>,
    q: Vec<f64>,
    /// function test: per row, the branch `(a, b)` of a potential source's own equation
    /// (its flow unknown's row, in volts) or None (a KCL row, in amperes); the residual row the
    /// previous load's linearization gives at this x; whether that load exists in this phase;
    /// the test's failure.
    rbr: Vec<Option<(UnknownId, UnknownId)>>,
    lin: Vec<f64>,
    lin_ok: bool,
    cf: bool,
    bound: f64,
    /// first state of the kept variables (`va.keep.vals`, one state each)
    keep0: StateId,
    /// their values where the present operating point starts: the initial ones, or those of the
    /// previous `.dc` point
    base: Vec<f64>,
    /// the evaluation that starts the kept values and the charges failed: the run must not go on
    /// without it
    start_err: bool,
}

struct VaGroup {
    module: Module,
    lanes: Vec<Lane>,
    phase: Phase,
    /// The phase of the operating point a pseudo transient computes: `$abstime` is held at 0
    /// (`Group::hold_sources`), and it is an operating point for the module.
    held: Option<Phase>,
    /// The operating point is the first / the last point of its analysis (`Group::dc_point`).
    dc_first: bool,
    dc_last: bool,
}

/// The analysis point of one evaluation as the module sees it.
struct Point {
    names: &'static [&'static str],
    abstime: f64,
    first: bool,
    last: bool,
}

fn decline(key: &str, inst: InstId, msg: String) -> Decline {
    Decline::new(key, Some(inst), msg)
}

/// Compile the module named by the model's type from the circuit's `.hdl` files.
fn compile(c: &Circuit, ty: &str, inst: InstId) -> Result<Module, Decline> {
    for path in &c.hdl {
        let mut sm = fs_va::SourceMap::default();
        let mut rd = fs_va::fs_reader(path, &[]);
        let f = fs_va::parse_file(path, &mut rd, &mut sm)
            .map_err(|d| decline(&d.key, inst, d.render(&sm)))?;
        if let Some(m) = f.modules.iter().find(|m| m.name.eq_ignore_ascii_case(ty)) {
            return fs_va::lower::lower(&f, Some(&m.name))
                .map_err(|d| decline(&d.key, inst, d.render(&sm)));
        }
    }
    Err(decline(
        "va:elem:module",
        inst,
        format!("no .hdl file defines module {ty}"),
    ))
}

/// Model then instance parameters onto module parameters (names case-insensitive, aliases
/// included). Only numbers are accepted.
fn given(m: &Module, c: &Circuit, i: InstId) -> Result<Vec<(u32, f64)>, Decline> {
    let inst = &c.instances[i as usize];
    let model = inst.model.map(|k| &c.models[k as usize]);
    let mut out: Vec<(u32, f64)> = Vec::new();
    let all = model
        .map(|md| md.params.as_slice())
        .unwrap_or(&[])
        .iter()
        .chain(inst.params.iter());
    for p in all {
        let key = p.key.as_ref();
        let idx = m
            .params
            .iter()
            .position(|q| q.name.eq_ignore_ascii_case(key))
            .map(|k| k as u32)
            .or_else(|| {
                m.aliases
                    .iter()
                    .find(|(n, _)| n.eq_ignore_ascii_case(key))
                    .map(|&(_, k)| k)
            });
        let Some(idx) = idx else {
            return Err(decline(
                "va:param:unknown",
                i,
                format!("module {} has no parameter {key}", m.name),
            ));
        };
        let Value::Num(v) = p.value else {
            return Err(decline(
                "va:param:value",
                i,
                format!("parameter {key}: only numeric values are supported"),
            ));
        };
        match out.iter_mut().find(|(k, _)| *k == idx) {
            Some(e) => e.1 = v,
            None => out.push((idx, v)),
        }
    }
    Ok(out)
}

fn find(uf: &mut [usize], a: usize) -> usize {
    let mut r = a;
    while uf[r] != r {
        r = uf[r];
    }
    uf[a] = r;
    r
}

impl DeviceKind for VaKind {
    fn key(&self) -> &'static str {
        "va:module"
    }
    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::Va
    }
    fn group_key(&self, ir: &Circuit, inst: InstId) -> u64 {
        ir.instances[inst as usize]
            .model
            .map_or(u64::MAX, u64::from)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let run = *cx.run();
        let i0 = insts[0];
        let ty = {
            let c = cx.circuit();
            let Some(mid) = c.instances[i0 as usize].model else {
                return Err(decline("va:elem:module", i0, "no model".into()));
            };
            c.models[mid as usize].type_name.clone()
        };
        let module = compile(cx.circuit(), &ty, i0)?;
        let n = module.n_nodes();
        let mut lanes = Vec::with_capacity(insts.len());
        for &i in insts {
            let (terms, m, temp_c, g) = {
                let c = cx.circuit();
                let inst = &c.instances[i as usize];
                (
                    inst.terminals.clone(),
                    inst.m,
                    inst.temp.unwrap_or(run.temp),
                    given(&module, c, i)?,
                )
            };
            if terms.len() != module.ports.len() {
                return Err(decline(
                    "va:elem:ports",
                    i,
                    format!("module {} has {} ports", module.name, module.ports.len()),
                ));
            }
            let temp_k = temp_c + crate::diode::CTOK;
            let va = Instance::new(&module, &g, temp_k).map_err(|e| {
                decline(
                    "va:param:init",
                    i,
                    format!("module {} parameter setup: {e:?}", module.name),
                )
            })?;
            // node classes: index n = ground; collapse sites merge
            let mut uf: Vec<usize> = (0..=n).collect();
            for (s, site) in module.collapses.iter().enumerate() {
                if va.collapsed[s] {
                    let a = find(&mut uf, site.a as usize);
                    let b = find(&mut uf, site.b.map_or(n, |b| b as usize));
                    let (lo, hi) = if a < b { (a, b) } else { (b, a) };
                    uf[hi] = lo;
                }
            }
            // a fixed unknown per class: ground or a port terminal (two different ones in one
            // class would short them: declined)
            let mut fixed: Vec<Option<UnknownId>> = vec![None; n + 1];
            let mut set = |uf: &mut Vec<usize>, k: usize, u: UnknownId| -> Result<(), ()> {
                let r = find(uf, k);
                match fixed[r] {
                    Some(v) if v != u => Err(()),
                    _ => {
                        fixed[r] = Some(u);
                        Ok(())
                    }
                }
            };
            let mut bad = set(&mut uf, n, fs_ir::GROUND).is_err();
            for (k, &pn) in module.ports.iter().enumerate() {
                bad |= set(&mut uf, pn as usize, terms[k]).is_err();
            }
            if bad {
                return Err(decline(
                    "va:collapse:ports",
                    i,
                    format!(
                        "module {}: a collapsed branch joins two different terminals",
                        module.name
                    ),
                ));
            }
            let mut node_u = vec![fs_ir::GROUND; n];
            for (k, nu) in node_u.iter_mut().enumerate() {
                let r = find(&mut uf, k);
                *nu = match fixed[r] {
                    Some(u) => u,
                    None => {
                        let info = &module.nodes[k];
                        let kind = if info.flow_of.is_some() {
                            UnknownKind::Branch
                        } else {
                            UnknownKind::Internal
                        };
                        let u = cx.internal(i, &info.name, kind);
                        fixed[r] = Some(u);
                        u
                    }
                };
            }
            // output slots
            let mut mat: Vec<(u32, UnknownId, CellId)> = Vec::new();
            let mut rows: Vec<(UnknownId, CellId, Option<StateId>)> = Vec::new();
            let mut row_slot = |cx: &mut dyn PlanCx, u: UnknownId| -> u32 {
                match rows.iter().position(|r| r.0 == u) {
                    Some(s) => s as u32,
                    None => {
                        let cell = cx.rhs(i, u, Class::Iter);
                        rows.push((u, cell, None));
                        (rows.len() - 1) as u32
                    }
                }
            };
            let mut map = Vec::with_capacity(module.outs.len());
            for o in &module.outs {
                let (r, col, kind) = match *o {
                    Out::F(r) => (r, None, 0u8),
                    Out::Q(r) => (r, None, 1),
                    Out::JF(r, c) => (r, Some(c), 2),
                    Out::JQ(r, c) => (r, Some(c), 3),
                };
                let ru = node_u[r as usize];
                let cu = col.map(|c| node_u.get(c as usize).copied());
                if ru == fs_ir::GROUND || matches!(cu, Some(None) | Some(Some(fs_ir::GROUND))) {
                    // ground row/col, or a limit-site column (folded by fs-va)
                    map.push((0, 4));
                    continue;
                }
                match cu {
                    None => {
                        let s = row_slot(cx, ru);
                        map.push((s, kind));
                    }
                    Some(Some(cu)) => {
                        // every matrix row also has its rhs slot
                        let rs = row_slot(cx, ru);
                        let s = match mat.iter().position(|e| e.0 == rs && e.1 == cu) {
                            Some(s) => s,
                            None => {
                                let cell = cx.matrix(i, ru, cu, Class::Iter);
                                mat.push((rs, cu, cell));
                                mat.len() - 1
                            }
                        };
                        map.push((s as u32, kind));
                    }
                    Some(None) => unreachable!(),
                }
            }
            // charge states for rows with a charge
            let qrows: Vec<usize> = module
                .outs
                .iter()
                .zip(&map)
                .filter(|(_, m)| m.1 == 1)
                .map(|(_, m)| m.0 as usize)
                .collect();
            for s in qrows {
                if rows[s].2.is_none() {
                    let st = cx.states(i, 2);
                    cx.charge(i, st, st + 1);
                    rows[s].2 = Some(st);
                }
            }
            let (nm, nr) = (mat.len(), rows.len());
            // a flow unknown's row is its branch's voltage equation
            let node = |k: Option<u32>| k.map_or(fs_ir::GROUND, |k| node_u[k as usize]);
            let mut rbr = vec![None; nr];
            for (k, info) in module.nodes.iter().enumerate() {
                if let Some((a, b)) = info.flow_of {
                    if let Some(s) = rows.iter().position(|r| r.0 == node_u[k]) {
                        rbr[s] = Some((node(a), node(b)));
                    }
                }
            }
            let base: Vec<f64> = va.kept().collect();
            let keep0 = if base.is_empty() {
                0
            } else {
                cx.states(i, base.len() as u32)
            };
            lanes.push(Lane {
                inst: i,
                va,
                m,
                temp_k,
                node_u,
                map,
                mat,
                rows,
                xm: vec![0.0; n],
                g: vec![0.0; nm],
                gq: vec![0.0; nm],
                f: vec![0.0; nr],
                q: vec![0.0; nr],
                rbr,
                lin: vec![0.0; nr],
                lin_ok: false,
                cf: false,
                bound: f64::INFINITY,
                keep0,
                base,
                start_err: false,
            });
        }
        Ok(Some(Box::new(VaGroup {
            module,
            lanes,
            phase: Phase::Tran,
            held: None,
            dc_first: true,
            dc_last: true,
        })))
    }
}

/// Analysis names of `analysis()` per phase (LRM 4.6.1 table: "static" in every equilibrium
/// point, "ic" in the transient's initial point).
fn analysis(p: Phase) -> &'static [&'static str] {
    match p {
        Phase::DcOp => &["dc", "static"],
        Phase::TranOp => &["tran", "ic", "static"],
        Phase::Tran => &["tran"],
    }
}

impl Lane {
    /// function test: every row's F (`f`) against the previous load's linearization
    /// (`lin`) at this x. A potential source's row is a voltage: within `reltol` of its branch
    /// voltage plus `vntol`. A KCL row is a current: within `reltol` of the largest KCL row of
    /// the instance (an internal node's own sum is 0 at the solution) plus `abstol`.
    fn fn_check(&mut self, reltol: f64, vntol: f64, abstol: f64, x: &[f64]) {
        let mut imax = 0.0f64;
        for (s, b) in self.rbr.iter().enumerate() {
            if b.is_none() {
                imax = fs_spec::fmax(imax, fs_spec::fmax(self.f[s].abs(), self.lin[s].abs()));
            }
        }
        self.cf = false;
        for (s, b) in self.rbr.iter().enumerate() {
            let tol = match *b {
                // `m` multiplies every output, a voltage row's too
                Some((p, n)) => {
                    self.m.abs() * (reltol * (x[p as usize] - x[n as usize]).abs() + vntol)
                }
                None => reltol * imax + abstol,
            };
            self.cf |= !((self.f[s] - self.lin[s]).abs() <= tol);
        }
    }

    fn load_x(&mut self, x: &[f64]) {
        for (v, &u) in self.xm.iter_mut().zip(&self.node_u) {
            *v = x[u as usize];
        }
    }

    fn kept<'s>(&self, st: &'s [f64]) -> &'s [f64] {
        &st[self.keep0 as usize..][..self.base.len()]
    }

    fn eval(&mut self, m: &Module, p: &Point) -> Result<interp::EvalOut, interp::EvalError> {
        let ctx = Ctx {
            x: &self.xm,
            temperature: self.temp_k,
            abstime: p.abstime,
            initial_step: p.first,
            final_step: p.last,
            analysis: p.names,
            simparam: &|_| None,
        };
        interp::eval(m, &mut self.va, &ctx)
    }

    /// Evaluate at the accepted solution `x` for the kept variables' new values (then in
    /// `va.vars`), starting from `from` (None: `base`). The limiting history stays that of the
    /// Newton iterations; `exact` evaluates without it, at `x` itself.
    fn accept(
        &mut self,
        m: &Module,
        p: &Point,
        x: &[f64],
        from: Option<&[f64]>,
        exact: bool,
    ) -> Option<interp::EvalOut> {
        self.load_x(x);
        self.va.start_from(from.unwrap_or(&self.base));
        let lim = self.va.lim_state.clone();
        if exact {
            self.va.lim_state.fill(None);
        }
        let eo = self.eval(m, p).ok();
        self.va.lim_state = lim;
        eo
    }

    /// The charges of `eo` as the start of a transient without operating point, current 0
    /// (as `chargecap`). False: a charge is not finite.
    fn start_charges(&mut self, eo: &interp::EvalOut, st: &mut States) -> bool {
        self.q.fill(0.0);
        for (&(s, kind), &v) in self.map.iter().zip(&eo.outs) {
            if kind == 1 {
                self.q[s as usize] += self.m * v;
            }
        }
        let mut finite = true;
        for (r, &q) in self.rows.iter().zip(&self.q) {
            if let Some(qs) = r.2 {
                st.s0[qs as usize] = q;
                st.s0[(qs + 1) as usize] = 0.0;
                finite &= q.is_finite();
            }
        }
        finite
    }
}

impl VaGroup {
    /// The point of an evaluation. A pseudo transient computes an operating point.
    fn point(&self, cx: &StepCx) -> Point {
        let op = self
            .held
            .or((self.phase != Phase::Tran).then_some(self.phase));
        match op {
            Some(p) => Point {
                names: analysis(p),
                abstime: 0.0,
                first: self.dc_first,
                last: p == Phase::DcOp && self.dc_last,
            },
            None => Point {
                names: analysis(Phase::Tran),
                abstime: cx.t,
                // the t = 0 point of a transient without operating point (`uic`)
                first: cx.h == 0.0,
                last: cx.t >= cx.run.tstop || fs_spec::almost_equal_ulps(cx.t, cx.run.tstop, 100),
            },
        }
    }
}

impl Group for VaGroup {
    fn memory(&self) -> crate::memory::Memory {
        crate::memory::Memory::Own
    }
    /// The bound of the next step and the limiter's history; the kept variables have slots.
    fn memory_save(&self, sink: &mut dyn FnMut(InstId, Pack)) {
        for l in &self.lanes {
            let mut p = Pack::default();
            p.f(l.bound).u(l.va.lim_state.len() as u64);
            for v in &l.va.lim_state {
                p.of(*v);
            }
            sink(l.inst, p);
        }
    }
    fn memory_load(
        &mut self,
        inst: InstId,
        _t: f64,
        w: &mut Unpack,
        _s0: &mut [f64],
    ) -> Result<(), String> {
        let l = (self.lanes.iter_mut().find(|l| l.inst == inst)).ok_or("no such module")?;
        l.bound = w.f()?;
        if w.count()? != l.va.lim_state.len() {
            return Err("the saved limiter history belongs to another module".into());
        }
        for v in &mut l.va.lim_state {
            *v = w.of()?;
        }
        w.end()
    }
    fn hold_sources(&mut self, phase: Option<Phase>) {
        self.held = phase;
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        self.phase = cx.phase;
        for l in &mut self.lanes {
            l.lin_ok = false;
        }
    }

    fn fn_test(&self) -> bool {
        true
    }

    fn convfail_insts(&self, sink: &mut dyn FnMut(InstId)) {
        for l in &self.lanes {
            if l.cf {
                sink(l.inst);
            }
        }
    }

    /// The kept variables' values at a converged transient point (final when the core
    /// keeps the point: they are states). `h = 0`: the transient's start, from the operating
    /// point's start values.
    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        // a pseudo transient's points are trials of one operating point
        if self.held.is_some() {
            return;
        }
        let p = self.point(cx);
        let start = cx.h == 0.0;
        // `uic` or a skipped operating point: no load has set the charges yet
        let no_op = start && cx.run.uic;
        for l in &mut self.lanes {
            if l.base.is_empty() && !no_op {
                continue;
            }
            let from = (!start).then(|| l.kept(st.hist[0]));
            let eo = l.accept(&self.module, &p, x, from, no_op);
            if start {
                l.start_err = eo.is_none();
            }
            // a failure at a later point leaves the values of its last load
            let Some(eo) = eo else { continue };
            if !l.base.is_empty() {
                for (s, v) in st.s0[l.keep0 as usize..].iter_mut().zip(l.va.kept()) {
                    *s = v;
                }
            }
            if no_op {
                l.start_err = !l.start_charges(&eo, st);
                // No load has set the bound of the first step either
                l.bound = eo.bound_step.unwrap_or(f64::INFINITY);
            }
        }
    }
    fn dc_point(&mut self, cx: &StepCx, prev: Option<&[f64]>, last: bool) {
        if let Some(x) = prev {
            let p = self.point(cx);
            for l in self.lanes.iter_mut().filter(|l| !l.base.is_empty()) {
                l.start_err = l.accept(&self.module, &p, x, None, false).is_none();
                l.base = l.va.kept().collect();
            }
        }
        self.dc_first = prev.is_none();
        self.dc_last = last;
    }
    fn eval_iter(
        &mut self,
        _tier: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        _dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let mut status = IterStatus::default();
        let tran = self.phase == Phase::Tran;
        let p = self.point(cx.step);
        // the kept variables start from the last accepted transient point
        let stepping = tran && self.held.is_none();
        let ag0 = cx.step.ag[0];
        for l in &mut self.lanes {
            l.load_x(x);
            let fail = EvalError {
                inst: l.inst,
                what: "Verilog-A evaluation failed ($finish, range or evaluation error)",
            };
            let keeps = !l.base.is_empty();
            if l.start_err {
                return Err(fail);
            }
            if keeps {
                let from = if stepping {
                    l.kept(st.hist[0])
                } else {
                    &l.base
                };
                l.va.start_from(from);
            }
            let eo = l.eval(&self.module, &p).map_err(|_| fail)?;
            if keeps && stepping {
                for (s, v) in st.s0[l.keep0 as usize..].iter_mut().zip(l.va.kept()) {
                    *s = v;
                }
            }
            if l.va.limited {
                status.noncon += 1;
            }
            l.bound = eo.bound_step.unwrap_or(f64::INFINITY);
            // The previous load's F at this x, `J x - rhs`, before its stamps go
            let chk = cx.fn_test() && l.lin_ok;
            if chk {
                for (o, &r) in l.lin.iter_mut().zip(&l.f) {
                    *o = -r;
                }
                for (&(rs, cu, _), &g) in l.mat.iter().zip(&l.g) {
                    l.lin[rs as usize] += g * x[cu as usize];
                }
            }
            l.g.fill(0.0);
            l.gq.fill(0.0);
            l.f.fill(0.0);
            l.q.fill(0.0);
            for (&(s, kind), &v) in l.map.iter().zip(&eo.outs) {
                let v = l.m * v;
                let s = s as usize;
                match kind {
                    0 => l.f[s] += v,
                    1 => l.q[s] += v,
                    2 => l.g[s] += v,
                    3 => l.gq[s] += v,
                    _ => {}
                }
            }
            for (s, r) in l.rows.iter().enumerate() {
                if let Some(qs) = r.2 {
                    st.s0[qs as usize] = l.q[s];
                    if tran {
                        integrate(cx.step, st, qs, qs + 1, 0.0);
                        l.f[s] += st.s0[(qs + 1) as usize];
                    } else {
                        st.s0[(qs + 1) as usize] = 0.0;
                    }
                }
            }
            if tran {
                for (g, gq) in l.g.iter_mut().zip(&l.gq) {
                    *g += ag0 * gq;
                }
            }
            if chk {
                l.fn_check(cx.step.run.reltol, cx.step.run.vntol, cx.step.run.abstol, x);
            } else {
                l.cf = false;
            }
            status.convfail += u32::from(l.cf);
            // rhs = J x - F per row, matrix slots in plan order
            let mut rhs = std::mem::take(&mut l.f);
            for v in rhs.iter_mut() {
                *v = -*v;
            }
            for (k, &(rs, cu, cell)) in l.mat.iter().enumerate() {
                rhs[rs as usize] += l.g[k] * x[cu as usize];
                out[cell as usize] = l.g[k];
            }
            for (s, r) in l.rows.iter().enumerate() {
                out[r.1 as usize] = rhs[s];
            }
            let finite = rhs.iter().chain(&l.g).all(|v| v.is_finite());
            l.f = rhs;
            l.lin_ok = true;
            if !finite {
                return Err(EvalError {
                    inst: l.inst,
                    what: "Verilog-A stamp not finite",
                });
            }
        }
        Ok(status)
    }
    fn max_step(&self, _cx: &StepCx, _x: &[f64], _st: &States) -> f64 {
        self.lanes
            .iter()
            .fold(f64::INFINITY, |a, l| if l.bound < a { l.bound } else { a })
    }
}

#[cfg(test)]
mod tests;
