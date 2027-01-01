//! A part whose junction temperature is an unknown of the circuit (`.heat`).
//!
//! The ordinary kind of the part does the work and does not know: it is planned at the junction
//! temperature of the present iterate instead of the circuit's, and once 0.01 K hotter for the
//! slopes. From its cells `A` and right-hand side `b` come the currents out of the nodes,
//! `f = A x - b`, the power `x f`, and what couples them to the temperature: `df/dT` in the
//! column of `Tj`, the power and its derivatives in the row of `Tj` (1 V = 1 degree, 1 A = 1 W).
//! So voltages, currents and temperatures are solved together in every iteration
//! (Hefner, Blackburn: simulating the dynamic electrothermal behavior of power electronic
//! circuits and systems, 1993).
//!
//! In a transient the part stays planned while `Tj` is within [`NEAR`] of that temperature; the
//! slope carries the difference. A CONST cell of the kind is an ITER cell here, because it can
//! move with the temperature.

use fs_ir::{Circuit, InstId, InstKind, UnknownId, UnknownKind};

use crate::api::*;

/// How much hotter the second planning is, for the slopes, K.
const DT: f64 = 0.01;
/// How far `Tj` moves in one iteration of an operating point, K: the loss of a junction grows
/// exponentially, a longer step ends in a balance that no real part has.
const MOVE: f64 = 20.0;
/// How far `Tj` may be from the temperature of the planning in a transient, K.
const NEAR: f64 = 0.05;
/// The part is not planned outside this range, °C: an iterate can be anywhere.
const RANGE: (f64, f64) = (-200.0, 1000.0);

pub struct Hot;

/// What the kind declared at its first planning, in order.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Decl {
    Matrix(UnknownId, UnknownId, Class, CellId),
    Rhs(UnknownId, Class, CellId),
    States(StateId, u32),
    /// An unknown or a decision.
    Id(u32),
    Cap(f64),
}

/// The run at the temperature `t` of the part (BSIM3 and BSIM4 have no `temp=` of their own), and
/// without the bypass levers: they leave cells as an earlier load wrote them, and here two groups
/// write the same cells.
fn part_run(run: &RunCx, t: f64) -> RunCx {
    RunCx {
        temp: t,
        bypass: 0.0,
        bypass_bsim3: 0.0,
        bypass_bjt: 0.0,
        bypass_diode: 0.0,
        bypass_mos1: 0.0,
        bypass_iter1: false,
        latent_bsim3: 0.0,
        ..*run
    }
}

/// The first planning: forwards, but keeps the CONST cells to itself.
struct First<'a> {
    outer: &'a mut dyn PlanCx,
    c: &'a Circuit,
    run: RunCx,
    log: Vec<Decl>,
    /// CONST cells so far (0 = discard), and why the kind cannot be heated.
    local: u32,
    refused: Option<&'static str>,
}

impl First<'_> {
    fn id(&mut self, u: u32) -> u32 {
        self.log.push(Decl::Id(u));
        u
    }
}

impl PlanCx for First<'_> {
    fn circuit(&self) -> &Circuit {
        self.c
    }
    fn matrix(&mut self, i: InstId, r: UnknownId, c: UnknownId, k: Class) -> CellId {
        let id = if k == Class::Iter {
            self.outer.matrix(i, r, c, k)
        } else if r == 0 || c == 0 {
            DISCARD
        } else {
            if k == Class::Step {
                self.refused = Some("cells per time step");
            }
            self.local += 1;
            self.local
        };
        self.log.push(Decl::Matrix(r, c, k, id));
        id
    }
    fn rhs(&mut self, i: InstId, r: UnknownId, k: Class) -> CellId {
        if k != Class::Iter {
            self.refused = Some("a constant source");
        }
        let id = self.outer.rhs(i, r, k);
        self.log.push(Decl::Rhs(r, k, id));
        id
    }
    fn internal(&mut self, i: InstId, role: &str, k: UnknownKind) -> UnknownId {
        if k == UnknownKind::Branch {
            self.refused = Some("a branch current");
        }
        let u = self.outer.internal(i, role, k);
        self.id(u)
    }
    fn states(&mut self, i: InstId, n: u32) -> StateId {
        let s = self.outer.states(i, n);
        self.log.push(Decl::States(s, n));
        s
    }
    fn charge(&mut self, i: InstId, q: StateId, c: StateId) {
        self.outer.charge(i, q, c)
    }
    fn own_charge(&mut self, i: InstId, q: StateId) {
        self.outer.own_charge(i, q)
    }
    fn capacitance(&mut self, i: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool) {
        self.log.push(Decl::Cap(c));
        self.outer.capacitance(i, a, b, c, lte)
    }
    fn inductance(&mut self, _: InstId, _: UnknownId, _: f64) {
        self.refused = Some("an inductance");
    }
    fn mutual(&mut self, _: InstId, _: UnknownId, _: UnknownId, _: f64) {
        self.refused = Some("an inductance");
    }
    fn decision(&mut self, i: InstId) -> DecisionId {
        let d = self.outer.decision(i);
        self.id(d)
    }
    fn crossing(&mut self, i: InstId) -> DecisionId {
        let d = self.outer.crossing(i);
        self.id(d)
    }
    fn knee_decision(&mut self, i: InstId) -> DecisionId {
        let d = self.outer.knee_decision(i);
        self.id(d)
    }
    fn locate(&mut self, d: DecisionId) {
        self.outer.locate(d)
    }
    fn latch(&mut self, i: InstId, s: StateId) {
        self.outer.latch(i, s)
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
    fn heated(&self) -> bool {
        true
    }
    fn capacitance_ic(&mut self, i: InstId, ic: f64) {
        self.outer.capacitance_ic(i, ic)
    }
    fn inductance_ic(&mut self, _: InstId, _: f64) {}
    fn inductance_ic_frac(&mut self, _: InstId, _: f64) {}
}

/// A later planning, at another temperature: the same answers.
struct Again<'a> {
    c: &'a Circuit,
    run: RunCx,
    log: &'a [Decl],
    pos: usize,
    /// It asked for something else.
    other: bool,
}

impl Again<'_> {
    fn next(&mut self, same: impl Fn(&Decl) -> Option<u32>) -> u32 {
        self.pos += 1;
        self.log
            .get(self.pos - 1)
            .and_then(same)
            .unwrap_or_else(|| {
                self.other = true;
                0
            })
    }
    fn id(&mut self) -> u32 {
        self.next(|d| match *d {
            Decl::Id(u) => Some(u),
            _ => None,
        })
    }
}

impl PlanCx for Again<'_> {
    fn circuit(&self) -> &Circuit {
        self.c
    }
    fn matrix(&mut self, _: InstId, r: UnknownId, c: UnknownId, k: Class) -> CellId {
        self.next(|d| match *d {
            Decl::Matrix(r0, c0, k0, id) if (r0, c0, k0) == (r, c, k) => Some(id),
            _ => None,
        })
    }
    fn rhs(&mut self, _: InstId, r: UnknownId, k: Class) -> CellId {
        self.next(|d| match *d {
            Decl::Rhs(r0, k0, id) if (r0, k0) == (r, k) => Some(id),
            _ => None,
        })
    }
    fn internal(&mut self, _: InstId, _: &str, _: UnknownKind) -> UnknownId {
        self.id()
    }
    fn states(&mut self, _: InstId, n: u32) -> StateId {
        self.next(|d| match *d {
            Decl::States(s, n0) if n0 == n => Some(s),
            _ => None,
        })
    }
    fn charge(&mut self, _: InstId, _: StateId, _: StateId) {}
    fn own_charge(&mut self, _: InstId, _: StateId) {}
    fn capacitance(&mut self, _: InstId, _: UnknownId, _: UnknownId, c: f64, _: bool) {
        // the core keeps the capacitance of the first planning
        self.next(|d| match *d {
            Decl::Cap(c0) if c0 == c => Some(0),
            _ => None,
        });
    }
    fn inductance(&mut self, _: InstId, _: UnknownId, _: f64) {}
    fn mutual(&mut self, _: InstId, _: UnknownId, _: UnknownId, _: f64) {}
    fn decision(&mut self, _: InstId) -> DecisionId {
        self.id()
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
    fn heated(&self) -> bool {
        true
    }
    fn capacitance_ic(&mut self, _: InstId, _: f64) {}
    fn inductance_ic(&mut self, _: InstId, _: f64) {}
    fn inductance_ic_frac(&mut self, _: InstId, _: f64) {}
}

/// A cell and its place: the row and the column in [`HotGroup::nodes`], no column for a
/// right-hand side.
struct At {
    row: usize,
    col: Option<usize>,
    cell: CellId,
}

struct HotGroup {
    kind: &'static dyn DeviceKind,
    inst: InstId,
    /// The circuit without its heated parts.
    c: Circuit,
    log: Vec<Decl>,
    tj: UnknownId,
    phase: Option<PhaseCx>,
    /// Heightened gmin in force ([`Group::defcon_gmin`]).
    gmin: Option<f64>,
    /// The part at `at` degrees, and [`DT`] hotter.
    cold: Box<dyn Group>,
    hot: Option<Box<dyn Group>>,
    at: f64,
    /// The unknowns the part touches.
    nodes: Vec<UnknownId>,
    /// Its CONST cells: the place with the ITER cell of the matrix, and the cell of `lc`.
    consts: Vec<(At, u32)>,
    lc: Vec<f64>,
    iters: Vec<At>,
    /// Per node: (row, Tj), its right-hand side, (Tj, column).
    side: Vec<[CellId; 3]>,
    /// (Tj, Tj) and the right-hand side of Tj.
    own: [CellId; 2],
    states: Vec<(StateId, u32)>,
    keep: Vec<f64>,
    /// Currents out of the nodes, of both loads.
    f: Vec<f64>,
    f1: Vec<f64>,
    /// d(power)/d(node voltage).
    dp: Vec<f64>,
}

/// Why the loss of the part follows its temperature too little, for the log: `(ambient, Tj,
/// tnom, gmin)`. `None`: it follows, or the words of the model for it are given.
pub fn too_constant(c: &Circuit, i: InstId, run: (f64, f64, f64, f64)) -> Option<String> {
    let inst = &c.instances[i as usize];
    let model = crate::params::model_params(c, inst);
    let given = |k: &[&str]| {
        let mut all = model.iter().chain(&inst.params);
        all.any(|p| k.contains(&&*p.key))
    };
    let (amb, tj, tnom, gmin) = run;
    match inst.kind {
        InstKind::Vdmos if !given(&["trd1", "trd2", "trs1", "trs2"]) => {
            // fully on, 10 V at the gate
            let on = |t: f64| {
                let mut c = c.clone();
                c.instances[i as usize].temp = Some(t);
                let p = crate::vdmos::resolve(&c, i, t, tnom, gmin).ok()?;
                let v = 10.0 - p.vto;
                let r = |g: f64| if g > 0.0 { 1.0 / g } else { 0.0 };
                (v > 0.0).then(|| (1.0 + p.theta * v) / (p.beta * p.mtr * v) + r(p.gd) + r(p.gs))
            };
            let rise = 100.0 * (on(tj)? / on(amb)? - 1.0);
            (rise < 10.0).then(|| {
                format!(
                    "RDS(on) of its model rises by only {rise:.1} % from {amb:.0} to {tj:.0} C: Tj \
                     may come out too low. Give trd1= (1/K) on the .model card, and compare \
                     RDS(on) at Tj with the data sheet"
                )
            })
        }
        InstKind::Resistor if !given(&["tc", "tc1", "tc2", "tce"]) => Some(format!(
            "its resistance is the same at {amb:.0} and at {tj:.0} C: Tj may come out too low. Give \
             tc= on its line, tc=0 if it is really constant"
        )),
        InstKind::Igbt => Some(format!(
            "the turn-off of its model is as fast at {tj:.0} C as at {amb:.0} C: Tj may come out too \
             low. Give tau= for the hot part on the .model card, and compare the switching \
             losses at Tj with the data sheet"
        )),
        _ => None,
    }
}

pub use crate::diode::floods;

/// The node of the temperature, and whether the loss is counted elsewhere.
fn tj_of(c: &Circuit, i: InstId) -> Option<(UnknownId, bool)> {
    (c.heats.iter())
        .find(|h| h.insts.contains(&i))
        .map(|h| (h.tj, h.pins))
}

impl DeviceKind for Hot {
    fn key(&self) -> &'static str {
        "fs:hot"
    }
    fn handles(&self, ir: &Circuit, i: InstId) -> bool {
        !ir.heats.is_empty() && tj_of(ir, i).is_some()
    }
    fn group_key(&self, _: &Circuit, i: InstId) -> u64 {
        u64::from(i)
    }
    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let &[inst] = insts else {
            return Err(Decline::new("fs:hot", None, "one part per group"));
        };
        let no = |m: String| Decline::new("fs:heat:kind", Some(inst), m);
        let mut c = cx.circuit().clone();
        let (tj, pins) = tj_of(&c, inst).ok_or_else(|| no("not a heated part".into()))?;
        c.heats.clear();
        let run = part_run(cx.run(), cx.run().temp);
        let kind = *(crate::registry::registry().iter())
            .find(|k| k.handles(&c, inst))
            .ok_or_else(|| no("no model for this part".into()))?;
        let mut first = First {
            outer: &mut *cx,
            c: &c,
            run,
            log: Vec::new(),
            local: 0,
            refused: None,
        };
        let cold = kind.plan(insts, &mut first)?;
        let (log, local, refused) = (first.log, first.local, first.refused);
        let cold = match (cold, refused) {
            (Some(g), None) => g,
            (_, why) => {
                let (n, k) = (&c.instances[inst as usize].name, kind.key());
                let why = why.unwrap_or("nothing to calculate");
                return Err(no(format!(
                    ".heat {n}: a {k} has {why}: it cannot be heated"
                )));
            }
        };
        let mut nodes: Vec<UnknownId> = Vec::new();
        let mut at = |u: UnknownId| {
            nodes.iter().position(|&w| w == u).unwrap_or_else(|| {
                nodes.push(u);
                nodes.len() - 1
            })
        };
        let (mut consts, mut iters, mut states) = (Vec::new(), Vec::new(), Vec::new());
        for d in &log {
            match *d {
                Decl::Matrix(r, c, k, id) if id != DISCARD => {
                    let (row, col) = (at(r), Some(at(c)));
                    if k == Class::Iter {
                        iters.push(At { row, col, cell: id });
                    } else {
                        let cell = cx.matrix(inst, r, c, Class::Iter);
                        consts.push((At { row, col, cell }, id));
                    }
                }
                Decl::Rhs(r, _, cell) if cell != DISCARD => iters.push(At {
                    row: at(r),
                    col: None,
                    cell,
                }),
                Decl::States(s, n) => states.push((s, n)),
                _ => {}
            }
        }
        let k = Class::Iter;
        // (row 0 is thrown away)
        let row = if pins { 0 } else { tj };
        let side = (nodes.iter())
            .map(|&u| {
                [
                    cx.matrix(inst, u, tj, k),
                    cx.rhs(inst, u, k),
                    cx.matrix(inst, row, u, k),
                ]
            })
            .collect();
        let own = [cx.matrix(inst, row, tj, k), cx.rhs(inst, row, k)];
        let zero = || vec![0.0; nodes.len()];
        Ok(Some(Box::new(HotGroup {
            kind,
            inst,
            at: run.temp,
            tj,
            phase: None,
            gmin: None,
            cold,
            hot: None,
            consts,
            lc: vec![0.0; local as usize + 1],
            iters,
            side,
            own,
            keep: vec![0.0; states.iter().map(|s| s.1 as usize).sum()],
            states,
            f: zero(),
            f1: zero(),
            dp: zero(),
            nodes,
            log,
            c,
        })))
    }
}

impl HotGroup {
    /// The part at `t` degrees.
    fn planned(&mut self, t: f64, run: &RunCx) -> Result<Box<dyn Group>, EvalError> {
        let run = part_run(run, t);
        let mut cx = Again {
            c: &self.c,
            run,
            log: &self.log,
            pos: 0,
            other: false,
        };
        match self.kind.plan(&[self.inst], &mut cx) {
            Ok(Some(mut g)) if !cx.other && cx.pos == self.log.len() => {
                if let Some(p) = &self.phase {
                    g.begin_phase(&PhaseCx { run, ..*p });
                }
                if let Some(v) = self.gmin {
                    g.defcon_gmin(v);
                }
                Ok(g)
            }
            _ => Err(EvalError {
                inst: self.inst,
                what: "the model has no values at the temperature the part reaches",
            }),
        }
    }

    /// One load of the part at `x`, its currents out of the nodes into `f`.
    #[allow(clippy::too_many_arguments)]
    fn load(
        &mut self,
        hotter: bool,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let (g, f) = match &mut self.hot {
            Some(g) if hotter => (g, &mut self.f1),
            _ => (&mut self.cold, &mut self.f),
        };
        g.eval_const(&mut self.lc);
        // (the fast tier skips a load at the inputs of the one before and leaves its cells)
        let s = g.eval_iter(Tier::Ref, cx, x, st, out, dec)?;
        f.fill(0.0);
        for (a, l) in &self.consts {
            out[a.cell as usize] = self.lc[*l as usize];
        }
        for a in self.consts.iter().map(|c| &c.0).chain(&self.iters) {
            let v = out[a.cell as usize];
            f[a.row] += a.col.map_or(-v, |c| v * x[self.nodes[c] as usize]);
        }
        Ok(s)
    }
}

impl Group for HotGroup {
    fn memory(&self) -> crate::memory::Memory {
        self.cold.memory()
    }
    fn begin_phase(&mut self, cx: &PhaseCx) {
        let cx = PhaseCx {
            run: part_run(&cx.run, self.at),
            ..*cx
        };
        self.phase = Some(cx);
        self.gmin = None;
        self.cold.begin_phase(&cx);
        self.hot = None;
    }
    fn defcon_gmin(&mut self, gmin: f64) {
        self.gmin = Some(gmin);
        for g in [&mut self.cold].into_iter().chain(&mut self.hot) {
            g.defcon_gmin(gmin);
        }
    }
    fn defcon_gmin_vmax(&self, x: &[f64]) -> Option<f64> {
        self.cold.defcon_gmin_vmax(x)
    }
    fn op_by_inspection(&mut self) {
        self.cold.op_by_inspection()
    }
    fn eval_iter(
        &mut self,
        _: Tier,
        cx: &IterCx,
        x: &[f64],
        st: &mut States,
        out: &mut [f64],
        dec: &mut Decisions,
    ) -> Result<IterStatus, EvalError> {
        let step = StepCx {
            run: part_run(&cx.step.run, self.at),
            ..*cx.step
        };
        let cx = &IterCx {
            step: &step,
            mode: cx.mode,
            iter: cx.iter,
            lin_check: false,
        };
        let tran = cx.mode.phase == Phase::Tran;
        let mut limited = false;
        if !tran || cx.iter <= 1 || self.hot.is_none() {
            let want = x[self.tj as usize];
            let mut t = want.clamp(RANGE.0, RANGE.1);
            let near = if tran { NEAR } else { 0.0 };
            if !tran {
                t = t.clamp(self.at - MOVE, self.at + MOVE);
                limited = t != want;
            }
            if self.hot.is_none() || (t - self.at).abs() > near {
                self.hot = Some(self.planned(t + DT, &step.run)?);
                self.cold = self.planned(t, &step.run)?;
                self.at = t;
            }
        }
        // In every iteration: the slopes at the first one, where a switched junction can be far from
        // its voltage, would stay in the currents that are accepted.
        // The second load leaves no trace in the states.
        let mut k = 0;
        for &(s, n) in &self.states {
            let (s, n) = (s as usize, n as usize);
            self.keep[k..k + n].copy_from_slice(&st.s0[s..s + n]);
            k += n;
        }
        self.load(true, cx, x, st, out, dec)?;
        k = 0;
        for &(s, n) in &self.states {
            let (s, n) = (s as usize, n as usize);
            st.s0[s..s + n].copy_from_slice(&self.keep[k..k + n]);
            k += n;
        }
        let mut status = self.load(false, cx, x, st, out, dec)?;
        status.noncon += u32::from(limited);
        let v = |k: usize| x[self.nodes[k] as usize];
        let (mut p, mut pt) = (0.0, 0.0);
        for (r, &[to_tj, rhs, _]) in self.side.iter().enumerate() {
            let d = (self.f1[r] - self.f[r]) / DT;
            out[to_tj as usize] = d;
            out[rhs as usize] = d * self.at;
            p += v(r) * self.f[r];
            pt += v(r) * d;
            self.dp[r] = self.f[r];
        }
        for a in self.consts.iter().map(|c| &c.0).chain(&self.iters) {
            if let Some(c) = a.col {
                self.dp[c] += v(a.row) * out[a.cell as usize];
            }
        }
        let mut b = p - pt * self.at;
        for (c, s) in self.side.iter().enumerate() {
            out[s[2] as usize] = -self.dp[c];
            b -= self.dp[c] * v(c);
        }
        out[self.own[0] as usize] = -pt;
        out[self.own[1] as usize] = b;
        Ok(status)
    }
    fn convfail_insts(&self, f: &mut dyn FnMut(InstId)) {
        self.cold.convfail_insts(f)
    }
    fn noncon_class(&self) -> NonconClass {
        self.cold.noncon_class()
    }
    // (the kinds that can be heated read neither the temperature nor gmin nor the bypass options of
    // `cx` when a point is accepted)
    fn accept(&mut self, cx: &StepCx, x: &[f64], st: &mut States) {
        self.cold.accept(cx, x, st)
    }
    fn commit(&mut self, cx: &StepCx) {
        self.cold.commit(cx)
    }
    fn current_probes(&self, f: &mut dyn FnMut(InstId, &'static str)) {
        self.cold.current_probes(f)
    }
    fn currents(&self, x: &[f64], st: &States, out: &mut [f64]) {
        self.cold.currents(x, st, out)
    }
    fn currents_unloaded(&self, x: &[f64], st: &States, out: &mut [f64]) {
        self.cold.currents_unloaded(x, st, out)
    }
    fn probe_caps(&self, k: usize, f: &mut dyn FnMut(u32, f64)) {
        self.cold.probe_caps(k, f)
    }
}
