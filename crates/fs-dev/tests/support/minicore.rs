//! A deliberately small transient engine for device tests while fs-front/fs-core are not there:
//! a parser for the simple probe decks (V DC/PWL/PULSE, R, C, A, `.tran`, `.options`), a mock
//! [`PlanCx`], dense MNA with partial-pivoting LU, Newton, and fixed-maximum-step trapezoidal
//! integration with BE after breakpoints and output flips. It is test scaffolding, not the spec:
//! the end-to-end tests switch to fs-front + fs-core once they land.

#![allow(dead_code)]

use std::collections::HashMap;

use fs_dev::api::{
    CellId, Class, DISCARD, DecisionId, Decisions, Decline, EvalError, Group, Init, IterCx, Mode,
    Phase, PlanCx, RunCx, StateId, States, StepCx, Tier,
};
use fs_dev::registry;
use fs_ir::output::{RowSink, Waveforms};
use fs_ir::{
    Circuit, GROUND, InstFlags, InstId, InstKind, Instance, Method, Param, Unknown, UnknownId,
    UnknownKind, Value,
};
use fs_spec::fmax;

// ---------------------------------------------------------------- deck parser

#[derive(Clone, Debug)]
pub enum Wave {
    Dc(f64),
    Pwl(Vec<(f64, f64)>),
    /// v1 v2 td tr tf pw per [ncycles]
    Pulse([f64; 7], Option<f64>),
}

impl Wave {
    pub fn at(&self, t: f64) -> f64 {
        match self {
            Wave::Dc(v) => *v,
            Wave::Pwl(p) => {
                if t <= p[0].0 {
                    return p[0].1;
                }
                for w in p.windows(2) {
                    let ((t0, v0), (t1, v1)) = (w[0], w[1]);
                    if t <= t1 {
                        return if t1 == t0 {
                            v1
                        } else {
                            v0 + (v1 - v0) * (t - t0) / (t1 - t0)
                        };
                    }
                }
                p[p.len() - 1].1
            }
            Wave::Pulse([v1, v2, td, tr, tf, pw, per], nc) => {
                if t <= *td {
                    return *v1;
                }
                let mut tt = t - td;
                if *per > 0.0 {
                    let k = (tt / per).floor();
                    if nc.is_none_or(|n| k < n) {
                        tt -= k * per;
                    } else {
                        return *v1;
                    }
                }
                if tt < *tr {
                    v1 + (v2 - v1) * tt / tr
                } else if tt < tr + pw {
                    *v2
                } else if tt < tr + pw + tf {
                    v2 + (v1 - v2) * (tt - tr - pw) / tf
                } else {
                    *v1
                }
            }
        }
    }

    pub fn corners(&self, tstop: f64) -> Vec<f64> {
        match self {
            Wave::Dc(_) => vec![],
            Wave::Pwl(p) => p.iter().map(|&(t, _)| t).collect(),
            Wave::Pulse([_, _, td, tr, tf, pw, per], nc) => {
                let mut v = Vec::new();
                let mut k = 0.0;
                loop {
                    let b = td + k * per;
                    if b > tstop || nc.is_some_and(|n| k >= n) {
                        break;
                    }
                    v.extend([b, b + tr, b + tr + pw, b + tr + pw + tf]);
                    if *per <= 0.0 {
                        break;
                    }
                    k += 1.0;
                }
                v
            }
        }
    }
}

pub fn si(s: &str) -> f64 {
    let s = s.to_ascii_lowercase();
    // longest numeric prefix, then an SI suffix (trailing letters are units)
    let end = (1..=s.len())
        .rev()
        .find(|&i| {
            s.is_char_boundary(i)
                && s[..i].parse::<f64>().is_ok()
                && !s[..i].ends_with(['i', 'n', 'f'])
        })
        .unwrap_or_else(|| panic!("number {s}"));
    let v: f64 = s[..end].parse().unwrap();
    let suf = &s[end..];
    let f = if suf.starts_with("meg") {
        1e6
    } else {
        match suf.chars().next() {
            Some('t') => 1e12,
            Some('g') => 1e9,
            Some('k') => 1e3,
            Some('m') => 1e-3,
            Some('u') => 1e-6,
            Some('n') => 1e-9,
            Some('p') => 1e-12,
            Some('f') => 1e-15,
            _ => 1.0,
        }
    };
    v * f
}

fn node_id(name: &str, nodes: &mut Vec<String>) -> UnknownId {
    let n = name.to_ascii_lowercase();
    if n == "0" || n == "gnd" {
        return GROUND;
    }
    if let Some(i) = nodes.iter().position(|x| *x == n) {
        return i as UnknownId + 1;
    }
    nodes.push(n);
    nodes.len() as UnknownId
}

pub struct Deck {
    pub ir: Circuit,
    pub waves: HashMap<InstId, Wave>,
    pub tstop: f64,
    pub tmax: f64,
}

pub fn parse(text: &str) -> Deck {
    let mut nodes: Vec<String> = Vec::new();
    let mut insts: Vec<Instance> = Vec::new();
    let mut waves = HashMap::new();
    let (mut tstop, mut tmax) = (0.0, 0.0);
    let mut other = Vec::new();
    for (ln, raw) in text.lines().enumerate() {
        let line = raw.split(';').next().unwrap_or("").trim();
        if ln == 0 || line.is_empty() || line.starts_with('*') {
            continue;
        }
        let norm = line.replace('(', " ( ").replace(')', " ) ");
        let tok: Vec<&str> = norm.split_whitespace().collect();
        let head = tok[0].to_ascii_lowercase();
        if head == ".end" {
            break;
        }
        if head == ".tran" {
            let n: Vec<f64> = tok[1..].iter().map(|t| si(t)).collect();
            tstop = n[1];
            tmax = n.get(3).copied().unwrap_or(0.0);
            continue;
        }
        if head == ".options" {
            for t in &tok[1..] {
                if let Some((k, v)) = t.split_once('=') {
                    let k = k.to_ascii_lowercase();
                    if k.starts_with("fs_") {
                        other.push(Param {
                            key: k.into(),
                            value: Value::Num(si(v)),
                        });
                    }
                }
            }
            continue;
        }
        let mk = |kind, terminals: Vec<UnknownId>, params: Vec<Param>| Instance {
            name: head.clone().into(),
            kind,
            terminals,
            branch: None,
            model: None,
            params,
            controls: vec![],
            source: None,
            laplace: None,
            m: 1.0,
            temp: None,
            flags: InstFlags::default(),
            loc: None,
        };
        let id = insts.len() as InstId;
        match head.as_bytes()[0] {
            b'r' | b'c' => {
                let t = vec![node_id(tok[1], &mut nodes), node_id(tok[2], &mut nodes)];
                let kind = if head.starts_with('r') {
                    InstKind::Resistor
                } else {
                    InstKind::Capacitor
                };
                insts.push(mk(
                    kind,
                    t,
                    vec![Param {
                        key: "value".into(),
                        value: Value::Num(si(tok[3])),
                    }],
                ));
            }
            // structure only: SW / E / G with their four nodes, no
            // model or gain (the A-device plan reads the control nodes)
            b's' | b'e' | b'g' => {
                let t = tok[1..5].iter().map(|n| node_id(n, &mut nodes)).collect();
                let kind = match head.as_bytes()[0] {
                    b's' => InstKind::LtSwitch,
                    b'e' => InstKind::Vcvs,
                    _ => InstKind::Vccs,
                };
                insts.push(mk(kind, t, vec![]));
            }
            b'v' => {
                let t = vec![node_id(tok[1], &mut nodes), node_id(tok[2], &mut nodes)];
                let rest: Vec<&str> = tok[3..]
                    .iter()
                    .copied()
                    .filter(|x| *x != "(" && *x != ")")
                    .collect();
                let w = match rest[0].to_ascii_lowercase().as_str() {
                    "pwl" => Wave::Pwl(rest[1..].chunks(2).map(|c| (si(c[0]), si(c[1]))).collect()),
                    "pulse" => {
                        let n: Vec<f64> = rest[1..].iter().map(|x| si(x)).collect();
                        let mut a = [0.0; 7];
                        a[..7.min(n.len())].copy_from_slice(&n[..7.min(n.len())]);
                        Wave::Pulse(a, n.get(7).copied())
                    }
                    "dc" => Wave::Dc(si(rest[1])),
                    _ => Wave::Dc(si(rest[0])),
                };
                waves.insert(id, w);
                insts.push(mk(InstKind::Vsource, t, vec![]));
            }
            b'a' => {
                let t: Vec<UnknownId> = tok[1..9].iter().map(|n| node_id(n, &mut nodes)).collect();
                let mut params = vec![Param {
                    key: "type".into(),
                    value: Value::Str(tok[9].to_string()),
                }];
                for p in &tok[10..] {
                    let (k, v) = p.split_once('=').expect("k=v");
                    params.push(Param {
                        key: k.to_ascii_lowercase().into(),
                        value: Value::Num(si(v.trim_matches(|c| c == '{' || c == '}'))),
                    });
                }
                insts.push(mk(InstKind::LtADevice, t, params));
            }
            _ => panic!("minicore: unsupported line {line}"),
        }
    }
    let mut unknowns = vec![Unknown {
        name: "0".into(),
        kind: UnknownKind::Ground,
    }];
    unknowns.extend(nodes.iter().map(|n| Unknown {
        name: n.clone().into(),
        kind: UnknownKind::Node,
    }));
    for inst in insts.iter_mut() {
        if inst.kind == InstKind::Vsource {
            inst.branch = Some(unknowns.len() as UnknownId);
            unknowns.push(Unknown {
                name: format!("i({})", inst.name).into(),
                kind: UnknownKind::Branch,
            });
        }
    }
    let mut ir = Circuit {
        title: text.lines().next().unwrap_or("").to_string(),
        unknowns,
        instances: insts,
        temp: 27.0,
        ..Default::default()
    };
    ir.options.other = other;
    ir.validate().expect("valid IR");
    if tmax == 0.0 {
        tmax = tstop / 1000.0;
    }
    Deck {
        ir,
        waves,
        tstop,
        tmax,
    }
}

// ---------------------------------------------------------------- mock planner

#[derive(Clone, Copy, Debug)]
pub enum Target {
    M(UnknownId, UnknownId),
    R(UnknownId),
}

pub struct Mock<'a> {
    pub ir: &'a Circuit,
    pub run: RunCx,
    pub n: usize,
    pub internal: Vec<String>,
    /// Per class (Const, Step, Iter): cell targets; index 0 = discard.
    pub cells: [Vec<Option<Target>>; 3],
    pub nstates: u32,
    pub caps: Vec<(UnknownId, UnknownId, f64, bool)>,
    pub ndec: u32,
    pub out_decisions: Vec<DecisionId>,
    pub crossings: Vec<DecisionId>,
    pub charges: usize,
}

fn ci(c: Class) -> usize {
    match c {
        Class::Const => 0,
        Class::Step => 1,
        Class::Iter => 2,
    }
}

impl<'a> Mock<'a> {
    pub fn new(ir: &'a Circuit) -> Mock<'a> {
        Mock {
            ir,
            run: RunCx {
                temp: 27.0,
                tnom: 27.0,
                gmin: 1e-12,
                reltol: 1e-3,
                abstol: 1e-12,
                vntol: 1e-6,
                tstep: 0.0,
                tstop: 0.0,
                uic: false,
                trtol: 2.0,
                op_ic: false,
                conv_volt: false,
                bypass: 0.0,
                bypass_bsim3: 0.0,
                bypass_bjt: 0.0,
                bypass_diode: 0.0,
                bypass_mos1: 0.0,
                bypass_iter1: false,
                fastexp: true,
                latent_bsim3: 0.0,
                wave_lte: false,
                s1_lanes: 0,
            },
            n: ir.unknowns.len(),
            internal: vec![],
            cells: [vec![None], vec![None], vec![None]],
            nstates: 0,
            caps: vec![],
            ndec: 0,
            out_decisions: vec![],
            crossings: vec![],
            charges: 0,
        }
    }
}

impl PlanCx for Mock<'_> {
    fn circuit(&self) -> &Circuit {
        self.ir
    }
    fn matrix(&mut self, _i: InstId, row: UnknownId, col: UnknownId, class: Class) -> CellId {
        if row == GROUND || col == GROUND {
            return DISCARD;
        }
        let v = &mut self.cells[ci(class)];
        v.push(Some(Target::M(row, col)));
        (v.len() - 1) as CellId
    }
    fn rhs(&mut self, _i: InstId, row: UnknownId, class: Class) -> CellId {
        if row == GROUND {
            return DISCARD;
        }
        let v = &mut self.cells[ci(class)];
        v.push(Some(Target::R(row)));
        (v.len() - 1) as CellId
    }
    fn internal(&mut self, inst: InstId, role: &str, _kind: UnknownKind) -> UnknownId {
        self.internal
            .push(format!("{}#{role}", self.ir.instances[inst as usize].name));
        self.n += 1;
        (self.n - 1) as UnknownId
    }
    fn states(&mut self, _i: InstId, n: u32) -> StateId {
        self.nstates += n;
        self.nstates - n
    }
    fn charge(&mut self, _i: InstId, _q: StateId, _c: StateId) {
        self.charges += 1;
    }
    fn own_charge(&mut self, _i: InstId, _q: StateId) {}
    fn capacitance(&mut self, _i: InstId, a: UnknownId, b: UnknownId, c: f64, lte: bool) {
        self.caps.push((a, b, c, lte));
    }
    fn inductance(&mut self, _i: InstId, _b: UnknownId, _l: f64) {
        unimplemented!()
    }
    fn mutual(&mut self, _i: InstId, _a: UnknownId, _b: UnknownId, _m: f64) {
        unimplemented!()
    }
    fn capacitance_ic(&mut self, _i: InstId, _ic: f64) {
        unimplemented!("A-device tests declare no capacitor IC")
    }
    fn inductance_ic(&mut self, _i: InstId, _ic: f64) {
        unimplemented!()
    }
    fn inductance_ic_frac(&mut self, _i: InstId, _frac: f64) {
        unimplemented!()
    }
    fn decision(&mut self, _i: InstId) -> DecisionId {
        self.ndec += 1;
        self.out_decisions.push(self.ndec - 1);
        self.ndec - 1
    }
    fn crossing(&mut self, _i: InstId) -> DecisionId {
        self.ndec += 1;
        self.crossings.push(self.ndec - 1);
        self.ndec - 1
    }
    fn run(&self) -> &RunCx {
        &self.run
    }
}

// ---------------------------------------------------------------- engine

pub struct Sim {
    pub n: usize,
    pub names: Vec<String>,
    pub cells: [Vec<Option<Target>>; 3],
    pub out: [Vec<f64>; 3],
    pub groups: Vec<Box<dyn Group>>,
    pub caps: Vec<(UnknownId, UnknownId, f64)>,
    pub vsrc: Vec<(UnknownId, UnknownId, UnknownId, Wave)>,
    pub nstates: usize,
    pub ndec: usize,
    pub out_decisions: Vec<DecisionId>,
    pub crossings: Vec<DecisionId>,
    pub run: RunCx,
}

/// Plan every instance: R and A through the fs-dev registry, V and C here.
pub fn plan(deck: &Deck) -> Result<Sim, Decline> {
    let ir = &deck.ir;
    let mut mock = Mock::new(ir);
    mock.run.tstop = deck.tstop;
    let mut groups = Vec::new();
    for kind in registry() {
        let insts: Vec<InstId> = (0..ir.instances.len() as InstId)
            // V and C are stamped by this mini core itself (below), not by the registry kinds.
            .filter(|&i| {
                kind.handles(ir, i)
                    && !matches!(
                        ir.instances[i as usize].kind,
                        InstKind::Capacitor | InstKind::Vsource
                    )
            })
            .collect();
        if insts.is_empty() {
            continue;
        }
        if let Some(g) = kind.plan(&insts, &mut mock)? {
            groups.push(g);
        }
    }
    let mut caps: Vec<(UnknownId, UnknownId, f64)> =
        mock.caps.iter().map(|&(a, b, c, _)| (a, b, c)).collect();
    let mut vsrc = Vec::new();
    for (i, inst) in ir.instances.iter().enumerate() {
        match inst.kind {
            InstKind::Capacitor => {
                let Some(Value::Num(c)) = fs_dev::params::get(&inst.params, "value") else {
                    panic!()
                };
                caps.push((inst.terminals[0], inst.terminals[1], *c));
            }
            InstKind::Vsource => vsrc.push((
                inst.terminals[0],
                inst.terminals[1],
                inst.branch.unwrap(),
                deck.waves[&(i as InstId)].clone(),
            )),
            _ => {}
        }
    }
    let mut names: Vec<String> = ir.unknowns.iter().map(|u| u.name.to_string()).collect();
    names.extend(mock.internal.iter().cloned());
    let out = [
        vec![0.0; mock.cells[0].len()],
        vec![0.0; mock.cells[1].len()],
        vec![0.0; mock.cells[2].len()],
    ];
    Ok(Sim {
        n: mock.n,
        names,
        out,
        cells: mock.cells,
        groups,
        caps,
        vsrc,
        nstates: mock.nstates as usize,
        ndec: mock.ndec as usize,
        out_decisions: mock.out_decisions,
        crossings: mock.crossings,
        run: mock.run,
    })
}

/// Dense LU solve of `a x = b` (unknowns 1..n mapped to 0..n-1), partial pivoting.
fn solve(mut a: Vec<f64>, mut b: Vec<f64>, m: usize) -> Option<Vec<f64>> {
    for k in 0..m {
        let mut p = k;
        for i in k + 1..m {
            if a[i * m + k].abs() > a[p * m + k].abs() {
                p = i;
            }
        }
        if a[p * m + k] == 0.0 || !a[p * m + k].is_finite() {
            return None;
        }
        if p != k {
            for j in 0..m {
                a.swap(k * m + j, p * m + j);
            }
            b.swap(k, p);
        }
        let piv = a[k * m + k];
        for i in k + 1..m {
            let f = a[i * m + k] / piv;
            if f == 0.0 {
                continue;
            }
            for j in k..m {
                a[i * m + j] -= f * a[k * m + j];
            }
            b[i] -= f * b[k];
        }
    }
    let mut x = vec![0.0; m];
    for i in (0..m).rev() {
        let mut s = b[i];
        for j in i + 1..m {
            s -= a[i * m + j] * x[j];
        }
        x[i] = s / a[i * m + i];
    }
    Some(x)
}

pub struct CapState {
    pub v: Vec<f64>,
    pub i: Vec<f64>,
}

pub struct Run {
    pub wf: Waveforms,
    pub points: usize,
    pub rejected: usize,
    pub iterations: usize,
    pub breakpoints_posted: usize,
}

#[derive(Debug)]
pub enum Fail {
    Op(String),
    Step(f64, String),
}

impl Sim {
    pub fn step_cx(&self, t: f64, h: f64, order: u32, minbreak: f64) -> StepCx {
        let mut ag = [0.0; 7];
        if h > 0.0 {
            if order == 1 {
                ag[0] = 1.0 / h;
                ag[1] = -1.0 / h;
            } else {
                ag[0] = 2.0 / h;
                ag[1] = 1.0;
            }
        }
        StepCx {
            run: self.run,
            t,
            h,
            order,
            method: Method::Trap,
            ag,
            delta_old: [h; 7],
            minbreak,
            src_fact: 1.0,
            src_lt: false,
        }
    }

    /// Newton at time `t` (h = 0: DC with capacitors open). Returns x and the output bits.
    #[allow(clippy::too_many_arguments)]
    pub fn newton(
        &mut self,
        phase: Phase,
        sc: &StepCx,
        x0: &[f64],
        st0: &mut [f64],
        hist: &[Vec<f64>; 3],
        cap: &CapState,
        iters: &mut usize,
    ) -> Result<(Vec<f64>, Vec<bool>), String> {
        let m = self.n - 1;
        let mut x = x0.to_vec();
        let mut bits = vec![false; self.ndec];
        let mut cross = vec![0.0; self.ndec];
        for c in 0..3 {
            self.out[c].iter_mut().for_each(|v| *v = 0.0);
        }
        for g in &self.groups {
            g.eval_const(&mut self.out[0]);
        }
        for it in 1..=100u32 {
            *iters += 1;
            let icx = IterCx {
                step: sc,
                mode: Mode {
                    phase,
                    init: if it == 1 { Init::Pred } else { Init::Float },
                },
                iter: it,
                lin_check: false,
            };
            let mut noncon = 0;
            for g in self.groups.iter_mut() {
                let mut st = States {
                    s0: &mut *st0,
                    hist: [&hist[0], &hist[1], &hist[2]],
                };
                let mut dec = Decisions {
                    bits: &mut bits,
                    cross: &mut cross,
                };
                let r: Result<_, EvalError> =
                    g.eval_iter(Tier::Ref, &icx, &x, &mut st, &mut self.out[2], &mut dec);
                match r {
                    Ok(s) => noncon += s.noncon,
                    Err(e) => return Err(format!("eval error {e:?}")),
                }
            }
            let mut a = vec![0.0; m * m];
            let mut b = vec![0.0; m];
            for c in [0usize, 2] {
                for (cell, tgt) in self.cells[c].iter().enumerate() {
                    match tgt {
                        Some(Target::M(r, col)) => {
                            a[(*r as usize - 1) * m + *col as usize - 1] += self.out[c][cell]
                        }
                        Some(Target::R(r)) => b[*r as usize - 1] += self.out[c][cell],
                        None => {}
                    }
                }
            }
            let mut stamp2 = |p: UnknownId, q: UnknownId, g: f64, i: f64| {
                for (u, s) in [(p, 1.0), (q, -1.0)] {
                    if u == GROUND {
                        continue;
                    }
                    b[u as usize - 1] += s * i;
                    for (w, s2) in [(p, 1.0), (q, -1.0)] {
                        if w != GROUND {
                            a[(u as usize - 1) * m + w as usize - 1] += s * s2 * g;
                        }
                    }
                }
            };
            for (k, &(p, q, c)) in self.caps.iter().enumerate() {
                if sc.h > 0.0 {
                    let geq = sc.ag[0] * c;
                    let ieq = if sc.order == 1 {
                        geq * cap.v[k]
                    } else {
                        geq * cap.v[k] + cap.i[k]
                    };
                    stamp2(p, q, geq, ieq);
                }
            }
            for &(p, q, br, ref w) in &self.vsrc {
                let j = br as usize - 1;
                for (u, s) in [(p, 1.0), (q, -1.0)] {
                    if u != GROUND {
                        a[(u as usize - 1) * m + j] += s;
                        a[j * m + u as usize - 1] += s;
                    }
                }
                b[j] = w.at(sc.t);
            }
            let xs = solve(a, b, m).ok_or("singular matrix")?;
            let mut xn = vec![0.0; self.n];
            xn[1..].copy_from_slice(&xs);
            let conv = xn.iter().zip(&x).enumerate().skip(1).all(|(u, (a, b))| {
                let tol = if self.names[u].starts_with("i(") {
                    1e-9
                } else {
                    1e-6
                };
                (a - b).abs() <= 1e-3 * fmax(a.abs(), b.abs()) + tol
            });
            x = xn;
            if it >= 2 && conv && noncon == 0 {
                return Ok((x, bits));
            }
        }
        Err("no convergence".into())
    }

    /// OP, then a transient to `tstop` with steps <= `tmax`.
    pub fn tran(&mut self, tstop: f64, tmax: f64) -> Result<Run, Fail> {
        let minbreak = 1e-10 * tmax;
        let ns = self.nstates;
        let mut hist = [vec![0.0; ns], vec![0.0; ns], vec![0.0; ns]];
        let mut s0 = vec![0.0; ns];
        let mut cap = CapState {
            v: vec![0.0; self.caps.len()],
            i: vec![0.0; self.caps.len()],
        };
        let mut iters = 0;
        let sc0 = self.step_cx(0.0, 0.0, 1, minbreak);
        let x0 = vec![0.0; self.n];
        let (mut x, mut bits) = self
            .newton(Phase::TranOp, &sc0, &x0, &mut s0, &hist, &cap, &mut iters)
            .map_err(Fail::Op)?;
        for g in self.groups.iter_mut() {
            let mut st = States {
                s0: &mut s0,
                hist: [&hist[0], &hist[1], &hist[2]],
            };
            g.accept(&sc0, &x, &mut st);
            g.commit(&sc0);
        }
        for h in hist.iter_mut() {
            h.copy_from_slice(&s0);
        }
        for (k, &(p, q, _)) in self.caps.iter().enumerate() {
            cap.v[k] = x[p as usize] - x[q as usize];
        }
        let mut bk: Vec<f64> = self
            .vsrc
            .iter()
            .flat_map(|v| v.3.corners(tstop))
            .chain([tstop])
            .collect();
        let mut posted = 0;
        let mut wf = Waveforms::default();
        let cols: Vec<String> = self.names[1..]
            .iter()
            .filter(|n| !n.starts_with("i(") && !n.contains('#'))
            .map(|n| format!("v({n})"))
            .collect();
        let col_idx: Vec<usize> = (1..self.n)
            .filter(|&u| !self.names[u].starts_with("i(") && !self.names[u].contains('#'))
            .collect();
        wf.begin("tran", &cols);
        let row = |x: &[f64]| col_idx.iter().map(|&u| x[u]).collect::<Vec<f64>>();
        wf.row(0.0, &row(&x));
        let (mut t, mut points, mut rejected) = (0.0, 1, 0);
        let mut be_next = true;
        let mut h = tmax;
        while t < tstop * (1.0 - 1e-12) {
            bk.retain(|&b| b > t + minbreak);
            bk.sort_by(f64::total_cmp);
            let next_bk = bk.first().copied().unwrap_or(f64::INFINITY);
            let mut hh = fs_spec::fmin(tmax, h);
            let mut t1 = t + hh;
            if t1 >= next_bk - minbreak {
                t1 = next_bk;
                hh = t1 - t;
            }
            let order = if be_next { 1 } else { 2 };
            let sc = self.step_cx(t1, hh, order, minbreak);
            match self.newton(Phase::Tran, &sc, &x, &mut s0, &hist, &cap, &mut iters) {
                Err(e) => {
                    rejected += 1;
                    h = hh / 8.0;
                    if h < 1e-18 {
                        return Err(Fail::Step(t, e));
                    }
                    be_next = true;
                    continue;
                }
                Ok((xn, bn)) => {
                    let mut lim = tmax;
                    for g in self.groups.iter_mut() {
                        let mut st = States {
                            s0: &mut s0,
                            hist: [&hist[0], &hist[1], &hist[2]],
                        };
                        g.accept(&sc, &xn, &mut st);
                        g.commit(&sc);
                        g.breakpoints(&sc, &mut |b| {
                            posted += 1;
                            bk.push(b);
                        });
                        let st = States {
                            s0: &mut s0,
                            hist: [&hist[0], &hist[1], &hist[2]],
                        };
                        lim = fs_spec::fmin(lim, g.max_step(&sc, &xn, &st));
                    }
                    hist.rotate_right(1);
                    hist[0].copy_from_slice(&s0);
                    for (k, &(p, q, c)) in self.caps.iter().enumerate() {
                        let v = xn[p as usize] - xn[q as usize];
                        let geq = sc.ag[0] * c;
                        let ieq = if order == 1 {
                            geq * cap.v[k]
                        } else {
                            geq * cap.v[k] + cap.i[k]
                        };
                        cap.i[k] = geq * v - ieq;
                        cap.v[k] = v;
                    }
                    let flip = self
                        .out_decisions
                        .iter()
                        .any(|&d| bn[d as usize] != bits[d as usize]);
                    be_next = flip || t1 == next_bk;
                    bits = bn;
                    x = xn;
                    t = t1;
                    // after a breakpoint restart with a small step, then double per point
                    h = if t1 == next_bk { 0.1 * hh } else { 2.0 * hh };
                    h = fs_spec::fmin(h, lim);
                    points += 1;
                    wf.row(t, &row(&x));
                }
            }
        }
        wf.end();
        Ok(Run {
            wf,
            points,
            rejected,
            iterations: iters,
            breakpoints_posted: posted,
        })
    }

    /// DC operating point only.
    pub fn op(&mut self) -> Result<Vec<f64>, String> {
        let ns = self.nstates;
        let hist = [vec![0.0; ns], vec![0.0; ns], vec![0.0; ns]];
        let mut s0 = vec![0.0; ns];
        let cap = CapState {
            v: vec![0.0; self.caps.len()],
            i: vec![0.0; self.caps.len()],
        };
        let sc = self.step_cx(0.0, 0.0, 1, 0.0);
        let mut it = 0;
        let (x, _) = self.newton(
            Phase::DcOp,
            &sc,
            &vec![0.0; self.n],
            &mut s0,
            &hist,
            &cap,
            &mut it,
        )?;
        Ok(x)
    }

    pub fn unknown(&self, name: &str) -> usize {
        self.names
            .iter()
            .position(|n| n == name)
            .unwrap_or_else(|| panic!("no unknown {name}"))
    }
}

// ---------------------------------------------------------------- LTspice fixtures

#[derive(Default, Debug)]
pub struct Fixture {
    pub noraw: bool,
    pub tmax: f64,
    pub log: Vec<String>,
    /// name -> (lo, hi, first, last)
    pub nodes: Vec<(String, [f64; 4])>,
    pub edges: HashMap<String, Vec<(char, f64)>>,
}

pub fn fixture(text: &str) -> Fixture {
    let mut f = Fixture::default();
    for line in text.lines() {
        if let Some(l) = line.strip_prefix("# log: ") {
            f.log.push(l.to_string());
            continue;
        }
        let t: Vec<&str> = line.split_whitespace().collect();
        match t.first().copied() {
            Some("noraw") => f.noraw = true,
            Some("tmax") => f.tmax = t[1].parse().unwrap(),
            Some("node") => f.nodes.push((
                t[1].to_string(),
                [
                    t[2].parse().unwrap(),
                    t[3].parse().unwrap(),
                    t[4].parse().unwrap(),
                    t[5].parse().unwrap(),
                ],
            )),
            Some("edge") => f
                .edges
                .entry(t[1].to_string())
                .or_default()
                .push((t[2].chars().next().unwrap(), t[3].parse().unwrap())),
            _ => {}
        }
    }
    f
}

pub fn crossings(t: &[f64], v: &[f64], lvl: f64) -> Vec<(char, f64)> {
    let mut out = Vec::new();
    for i in 0..v.len().saturating_sub(1) {
        if (v[i] > lvl) != (v[i + 1] > lvl) {
            let f = if v[i + 1] != v[i] {
                (lvl - v[i]) / (v[i + 1] - v[i])
            } else {
                0.0
            };
            let k = if v[i + 1] > v[i] { 'r' } else { 'f' };
            out.push((k, t[i] + f * (t[i + 1] - t[i])));
        }
    }
    out
}

/// The A-device acceptance check (spec 10.1, as `test_adevice_vs_ltspice.py`): per LTspice node,
/// levels within `vtol + 1.5 % of the swing`, and the same mid-level crossings with instants
/// within `max(ttol, deck tmax)`. Returns one message per failing node (empty: pass).
pub fn compare(wf: &Waveforms, fx: &Fixture, vtol: f64, ttol: f64) -> (usize, Vec<String>) {
    compare_with(wf, fx, vtol, ttol, true, 0.0)
}

/// Drop pulses (adjacent opposite edges) narrower than `w`, repeatedly.
pub fn drop_glitches(e: &[(char, f64)], w: f64) -> Vec<(char, f64)> {
    let mut v = e.to_vec();
    loop {
        let Some(i) = (0..v.len().saturating_sub(1)).find(|&i| v[i + 1].1 - v[i].1 < w) else {
            return v;
        };
        v.drain(i..i + 2);
    }
}

/// As [`compare`]; with `extremes = false` the level check uses the first (OP) and last values
/// instead of min/max, so overshoot of non-LTE-controlled stiff stages (whose trap ringing depends
/// on the step history of each engine) does not mask the semantics. With `glitch > 0`, pulses
/// narrower than `glitch` are dropped from both edge lists before comparing: race glitches of
/// reconvergent fan-out exist or not depending on step placement in either engine.
pub fn compare_with(
    wf: &Waveforms,
    fx: &Fixture,
    vtol: f64,
    ttol: f64,
    extremes: bool,
    glitch: f64,
) -> (usize, Vec<String>) {
    let ttol = fmax(ttol, fx.tmax);
    let mut checked = 0;
    let mut bad = Vec::new();
    for (name, [lo, hi, first, last]) in &fx.nodes {
        let Some(c) = wf.columns.iter().position(|n| n == name) else {
            continue;
        };
        checked += 1;
        let v = &wf.data[c];
        let (mut nlo, mut nhi) = (f64::INFINITY, f64::NEG_INFINITY);
        for &y in v {
            nlo = fs_spec::fmin(nlo, y);
            nhi = fmax(nhi, y);
        }
        let tol = vtol + 0.015 * (hi - lo);
        let (nfirst, nlast) = (v[0], v[v.len() - 1]);
        if !extremes && ((nfirst - first).abs() > tol || (nlast - last).abs() > tol) {
            bad.push(format!(
                "{name}: first/last LTspice {first:.6}/{last:.6} ours {nfirst:.6}/{nlast:.6}"
            ));
            continue;
        }
        if extremes && ((nlo - lo).abs() > tol || (nhi - hi).abs() > tol) {
            bad.push(format!(
                "{name}: levels LTspice [{lo:.6}, {hi:.6}] ours [{nlo:.6}, {nhi:.6}]"
            ));
            continue;
        }
        if hi - lo > 0.1 {
            let lt = fx.edges.get(name).cloned().unwrap_or_default();
            let ours = crossings(&wf.scale, v, (hi + lo) / 2.0);
            let (lt, ours) = if glitch > 0.0 {
                (drop_glitches(&lt, glitch), drop_glitches(&ours, glitch))
            } else {
                (lt, ours)
            };
            let worst = lt
                .iter()
                .zip(&ours)
                .map(|(a, b)| (a.1 - b.1).abs())
                .fold(0.0, fmax);
            if lt.len() != ours.len()
                || lt.iter().zip(&ours).any(|(a, b)| a.0 != b.0)
                || worst > ttol
            {
                let fmt = |e: &[(char, f64)]| {
                    e.iter()
                        .take(8)
                        .map(|(k, t)| format!("{:.5}{k}", t * 1e6))
                        .collect::<Vec<_>>()
                        .join(" ")
                };
                bad.push(format!(
                    "{name}: {} edges LTspice / {} ours, worst |dt| {:.3} ns\n    LTspice {}\n    ours    {}",
                    lt.len(),
                    ours.len(),
                    worst * 1e9,
                    fmt(&lt),
                    fmt(&ours)
                ));
            }
        }
    }
    (checked, bad)
}
