//! Topology builders. Everything that reaches the text is an exact decimal ([`Num`]) chosen by
//! the seeded [`Rng`]; floats are used only for the validity heuristics.
//!
//! Scales: each circuit has an impedance decade `z` (10^z ohms) and a time decade `t` (10^t s).
//! R ~ 10^z, C ~ 10^(t-z), L ~ 10^(t+z), so RC and L/R time constants sit near 10^t and the
//! transient (tens of time constants or switching periods) shows real dynamics.

use crate::expr::{BinOp, Expr, ExprGen, Func, Leaves, Spell};
use crate::netlist::{Kind, Netlist, Node};
use crate::num::{Num, NumStyle, e12, sig};
use crate::rng::Rng;
use crate::validity::Dsu;
use crate::{GenConfig, Method, Topology};

struct Ctx<'a> {
    rng: &'a mut Rng,
    cfg: &'a GenConfig,
    n: Netlist,
    /// impedance and time decades
    z: i32,
    t: i32,
    style: NumStyle,
    /// tstop
    tstop: Num,
    /// largest source amplitude (V)
    amp: f64,
    params: Vec<String>,
    /// nodes a .ic may target (have a capacitor)
    cap_nodes: Vec<Node>,
    /// nodes `.meas` may probe; empty = every node (the bench topology lists its signal nodes)
    probe_nodes: Vec<Node>,
}

const VT: f64 = 0.025852;

impl Ctx<'_> {
    fn s(&self, x: Num) -> String {
        x.text(self.style)
    }

    /// E12 value at a random leading decade in [lo, hi].
    fn e12r(&mut self, lo: i64, hi: i64) -> Num {
        let d = self.rng.int(lo, hi) as i32;
        e12(self.rng, d)
    }

    fn jitter(&mut self) -> i32 {
        self.rng.int(-1, 1) as i32
    }

    fn r(&mut self) -> (String, f64) {
        let lead = self.z + self.jitter();
        let v = e12(self.rng, lead);
        (self.s(v), v.value())
    }

    fn c(&mut self) -> (String, f64) {
        let lead = self.t - self.z + self.jitter();
        let v = e12(self.rng, lead);
        (self.s(v), v.value())
    }

    fn l(&mut self) -> (String, f64) {
        let lead = self.t + self.z + self.jitter();
        let v = e12(self.rng, lead);
        (self.s(v), v.value())
    }

    fn add_r(&mut self, a: Node, b: Node) -> String {
        let (s, v) = self.r();
        self.n.add(Kind::R, &[a, b], &[], s, v)
    }

    fn add_c(&mut self, a: Node, b: Node) -> String {
        let (s, v) = self.c();
        for x in [a, b] {
            if x != 0 && !self.cap_nodes.contains(&x) {
                self.cap_nodes.push(x);
            }
        }
        self.n.add(Kind::C, &[a, b], &[], s, v)
    }

    fn add_l(&mut self, a: Node, b: Node) -> String {
        let (s, v) = self.l();
        self.n.add(Kind::L, &[a, b], &[], s, v)
    }

    /// A time near the circuit's time scale: E12 at decade t + [0, 1].
    fn period(&mut self) -> Num {
        let lead = self.t + self.rng.int(0, 1) as i32;
        e12(self.rng, lead)
    }

    /// Random fraction of x with 2 significant digits in [0.01, 0.99] * x.
    fn frac(&mut self, x: Num, lo: i64, hi: i64) -> Num {
        Num::new(x.m * self.rng.int(lo, hi), x.e - 2)
    }

    fn amplitude(&mut self) -> Num {
        let a = {
            let d = self.rng.int(0, 1) as i32;
            e12(self.rng, d)
        };
        if a.value() > self.amp {
            self.amp = a.value();
        }
        a
    }

    /// Independent-source spec (waveform) scaled by `scale_dec` decades (0 for volts, -z for
    /// amperes). Returns (spec text, DC value at t=0 for the DC check).
    fn wave(&mut self, scale_dec: i32) -> (String, f64) {
        let cfg = self.cfg;
        let w = &cfg.waves;
        let weights = [
            w.dc as u32 * 2,
            w.pulse as u32 * 3,
            w.sin as u32 * 3,
            w.pwl as u32 * 2,
            w.exp as u32,
        ];
        let kind = if weights.iter().all(|&x| x == 0) {
            0
        } else {
            self.rng.weighted(&weights)
        };
        let a = self.amplitude().scale10(scale_dec);
        let omit = |rng: &mut Rng, v: &mut Vec<String>, min: usize| {
            if w.omit_trailing && rng.chance(0.3) && v.len() > min {
                let k = rng.int(min as i64, v.len() as i64 - 1) as usize;
                v.truncate(k);
            }
        };
        match kind {
            0 => {
                let v = if self.rng.chance(0.3) { a.negated() } else { a };
                let s = if self.rng.chance(0.5) {
                    format!("DC {}", self.s(v))
                } else {
                    self.s(v)
                };
                (s, v.value())
            }
            1 => {
                let p = self.period();
                let v1 = if self.rng.chance(0.3) {
                    a.negated()
                } else {
                    Num::ZERO
                };
                let td = self.frac(p, 0, 50);
                let tr = self.frac(p, 1, 10);
                let tf = self.frac(p, 1, 10);
                let ton = self.frac(p, 10, 70);
                let mut v = vec![
                    self.s(v1),
                    self.s(a),
                    self.s(td),
                    self.s(tr),
                    self.s(tf),
                    self.s(ton),
                    self.s(p),
                ];
                // LTspice: "requires a minimum of 5 parameters" (probes/wave/pulse*)
                omit(self.rng, &mut v, 5);
                (format!("PULSE({})", v.join(" ")), v1.value())
            }
            2 => {
                let p = self.period();
                let off = if self.rng.chance(0.5) {
                    Num::ZERO
                } else {
                    self.frac(a, 1, 99)
                };
                let freq_m = p; // frequency = 1/p is not exact: spell it as {1/p}? use a decimal
                // 1/p for E12 mantissas is not a short decimal; use the reciprocal decade with
                // its own E12 mantissa instead
                let f = e12(self.rng, -freq_m.lead());
                let td = self.frac(p, 0, 30);
                let theta = if self.rng.chance(0.3) {
                    e12(self.rng, -self.t - 1)
                } else {
                    Num::ZERO
                };
                let phi = Num::int(self.rng.int(0, 3) * 45);
                let mut v = vec![
                    self.s(off),
                    self.s(a),
                    self.s(f),
                    self.s(td),
                    self.s(theta),
                    self.s(phi),
                ];
                omit(self.rng, &mut v, 3);
                (format!("SIN({})", v.join(" ")), off.value())
            }
            3 => {
                let npts = self.rng.int(2, 7) as usize;
                let mut tt = Num::ZERO;
                let mut pts = Vec::new();
                let mut v0 = 0.0;
                let step_dec = self.tstop.lead() - 1;
                for k in 0..npts {
                    if k > 0 {
                        let dt = {
                            let d = step_dec - self.rng.int(0, 1) as i32;
                            sig(self.rng, 2, d)
                        };
                        tt = add(tt, dt);
                    } else if self.rng.chance(0.5) {
                        tt = sig(self.rng, 1, step_dec - 1);
                    }
                    let val = Num::new(a.m * self.rng.int(-100, 100), a.e - 2);
                    if k == 0 {
                        v0 = val.value();
                    }
                    pts.push(format!("{} {}", self.s(tt), self.s(val)));
                }
                (format!("PWL({})", pts.join(" ")), v0)
            }
            _ => {
                let v1 = Num::ZERO;
                let td1 = self.frac(self.tstop, 1, 20);
                let tau1 = e12(self.rng, self.t);
                let td2 = self.frac(self.tstop, 30, 70);
                let tau2 = e12(self.rng, self.t);
                let mut v = vec![
                    self.s(v1),
                    self.s(a),
                    self.s(td1),
                    self.s(tau1),
                    self.s(td2),
                    self.s(tau2),
                ];
                omit(self.rng, &mut v, 2);
                (format!("EXP({})", v.join(" ")), 0.0)
            }
        }
    }

    fn add_vsrc(&mut self, a: Node, b: Node) -> String {
        let (s, v) = self.wave(0);
        self.n.add(Kind::V, &[a, b], &[], s, v)
    }

    fn add_isrc(&mut self, a: Node, b: Node) -> String {
        let (s, v) = self.wave(-self.z);
        self.n.add(Kind::I, &[a, b], &[], s, v)
    }

    fn diode_model(&mut self) -> (String, f64) {
        let name = format!("DM{}", self.n.models.len() + 1);
        let is = {
            let d = self.rng.int(-15, -9) as i32;
            e12(self.rng, d)
        };
        let nn = Num::new(self.rng.int(10, 20), -1);
        let mut parts = vec![format!("Is={}", self.s(is)), format!("N={}", self.s(nn))];
        if self.rng.chance(0.7) {
            parts.push(format!("Rs={}", {
                let v = self.e12r(-2, 0);
                self.s(v)
            }));
        }
        if self.rng.chance(0.6) {
            parts.push(format!("Cjo={}", {
                let v = self.e12r(-12, -10);
                self.s(v)
            }));
        }
        if self.rng.chance(0.3) {
            parts.push(format!("Tt={}", {
                let v = self.e12r(-9, -7);
                self.s(v)
            }));
        }
        if self.rng.chance(0.2) {
            let (bv, ibv) = (e12(self.rng, 2), e12(self.rng, -4));
            parts.push(format!("BV={} IBV={}", self.s(bv), self.s(ibv)));
        }
        self.n
            .models
            .push(format!(".model {name} D({})", parts.join(" ")));
        let g0 = is.value() / (nn.value() * VT) + 1e-12;
        (name, g0)
    }

    fn switch_model(&mut self, vt: Num) -> (String, f64) {
        let name = format!("SM{}", self.n.models.len() + 1);
        let ron = {
            let d = self.rng.int(-2, 0) as i32;
            e12(self.rng, d)
        };
        let roff = {
            let d = self.rng.int(6, 8) as i32;
            e12(self.rng, d)
        };
        let vh = if self.rng.chance(0.5) {
            Num::ZERO
        } else {
            self.frac(vt, 1, 20)
        };
        self.n.models.push(format!(
            ".model {name} SW(Ron={} Roff={} Vt={} Vh={})",
            self.s(ron),
            self.s(roff),
            self.s(vt),
            self.s(vh)
        ));
        (name, 1.0 / roff.value())
    }

    fn add_diode(&mut self, anode: Node, cathode: Node) -> String {
        let (m, g) = self.diode_model();
        self.n.add(Kind::D, &[anode, cathode], &[], m, g)
    }

    fn add_switch(&mut self, a: Node, b: Node, cp: Node, cn: Node, vt: Num) -> String {
        let (m, g) = self.switch_model(vt);
        self.n.add(Kind::S, &[a, b, cp, cn], &[], m, g)
    }

    fn spell(&self) -> Spell {
        Spell {
            full_parens: self.cfg.full_parens,
            num_style: self.style,
        }
    }

    /// A random expression over the given nodes (ground excluded), V sources and params.
    fn expr(&mut self, nodes: &[Node]) -> Expr {
        let leaves = Leaves {
            nodes: nodes
                .iter()
                .filter(|&&k| k != 0)
                .map(|&k| self.n.nodes[k].clone())
                .collect(),
            vsources: self
                .n
                .elems
                .iter()
                .filter(|e| e.kind == Kind::V)
                .map(|e| e.name.clone())
                .collect(),
            params: self.params.clone(),
        };
        let g = ExprGen {
            ops: &self.cfg.ops,
            leaves: &leaves,
            max_depth: self.cfg.expr_depth,
            domain_edges: self.cfg.domain_edges,
        };
        let mut e = g.generate(self.rng);
        // time enters through a bounded periodic function of the circuit's time scale
        let w = self.period();
        replace_time(&mut e, &w);
        if !self.cfg.domain_edges {
            let lim = Num::int(self.rng.int(2, 20) * 5);
            e = Expr::Call(
                Func::Limit,
                vec![e, Expr::Num(lim.negated()), Expr::Num(lim)],
            );
        }
        e
    }

    fn add_bv(&mut self, a: Node, b: Node, read: &[Node]) -> String {
        let e = self.expr(read);
        let spec = format!("V={}", e.text(self.spell()));
        self.n.add(Kind::Bv, &[a, b], &[], spec, 0.0)
    }

    fn add_bi(&mut self, a: Node, b: Node, read: &[Node]) -> String {
        let e = self.expr(read);
        let r = e12(self.rng, self.z);
        let e = Expr::Bin(BinOp::Div, Box::new(e), Box::new(Expr::Num(r)));
        let spec = format!("I={}", e.text(self.spell()));
        self.n.add(Kind::Bi, &[a, b], &[], spec, 0.0)
    }

    fn allows(&self, k: Kind) -> bool {
        self.cfg.devices.allows(k)
    }

    fn vsource_names(&self) -> Vec<String> {
        self.n
            .elems
            .iter()
            .filter(|e| e.kind == Kind::V)
            .map(|e| e.name.clone())
            .collect()
    }
}

fn add(a: Num, b: Num) -> Num {
    let e = a.e.min(b.e);
    let am = a.m * 10i64.pow((a.e - e) as u32);
    let bm = b.m * 10i64.pow((b.e - e) as u32);
    Num::new(am + bm, e)
}

/// `time` -> `sin(2*pi*time/w)`-like bounded forms so expressions stay periodic.
fn replace_time(e: &mut Expr, w: &Num) {
    match e {
        Expr::Time => {
            *e = Expr::Call(
                Func::Sin,
                vec![Expr::Bin(
                    BinOp::Div,
                    Box::new(Expr::Bin(
                        BinOp::Mul,
                        Box::new(Expr::Bin(
                            BinOp::Mul,
                            Box::new(Expr::Num(Num::int(2))),
                            Box::new(Expr::Pi),
                        )),
                        Box::new(Expr::Time),
                    )),
                    Box::new(Expr::Num(*w)),
                )],
            );
        }
        Expr::Un(_, x) => replace_time(x, w),
        Expr::Bin(_, a, b) => {
            replace_time(a, w);
            replace_time(b, w);
        }
        Expr::Tern(a, b, c) => {
            replace_time(a, w);
            replace_time(b, w);
            replace_time(c, w);
        }
        Expr::Call(_, xs) => xs.iter_mut().for_each(|x| replace_time(x, w)),
        _ => {}
    }
}

pub(crate) fn build(rng: &mut Rng, cfg: &GenConfig) -> (Topology, Method, Netlist) {
    let topology = *rng.pick(&cfg.topologies);
    let style = *rng.pick(&cfg.num_styles);
    let z = rng.int(1, 4) as i32;
    let t = rng.int(-6, -3) as i32;
    // tstop: 20..100 time constants
    let tstop = Num::new(*rng.pick(&[2i64, 3, 5, 8, 10]), t + 1);
    let mut cx = Ctx {
        rng,
        cfg,
        n: Netlist::new(&format!("fs-testgen {} circuit", topology.name())),
        z,
        t,
        style,
        tstop,
        amp: 1.0,
        params: Vec::new(),
        cap_nodes: Vec::new(),
        probe_nodes: Vec::new(),
    };
    if cfg.params && cfg.devices.b && cx.rng.chance(0.5) {
        for k in 0..cx.rng.int(1, 3) {
            let name = format!("p{}", k + 1);
            let v = {
                let d = cx.rng.int(-1, 1) as i32;
                sig(cx.rng, 2, d)
            };
            cx.n.params.push(format!(".param {name}={}", cx.s(v)));
            cx.params.push(name);
        }
    }
    let used = match topology {
        Topology::Ladder => {
            ladder(&mut cx);
            Topology::Ladder
        }
        Topology::Graph => {
            graph(&mut cx);
            Topology::Graph
        }
        Topology::Converter => {
            if converter(&mut cx) {
                Topology::Converter
            } else {
                ladder(&mut cx);
                Topology::Ladder
            }
        }
        Topology::Bench => {
            bench(&mut cx);
            Topology::Bench
        }
        Topology::Behavioral => {
            if cx.allows(Kind::Bv) {
                behavioral(&mut cx);
                Topology::Behavioral
            } else {
                graph(&mut cx);
                Topology::Graph
            }
        }
    };
    let method = analysis(&mut cx);
    (used, method, cx.n)
}

/// Series/shunt ladder from one source.
fn ladder(cx: &mut Ctx) {
    let src = cx.n.fresh("n");
    if cx.allows(Kind::I) && cx.rng.chance(0.2) {
        cx.add_isrc(0, src);
        cx.add_r(src, 0);
    } else {
        cx.add_vsrc(src, 0);
    }
    let sections = cx.rng.int(cx.cfg.nodes.0 as i64, cx.cfg.nodes.1 as i64) as usize;
    let mut prev = src;
    let mut inductors = Vec::new();
    for _ in 0..sections {
        let next = cx.n.fresh("n");
        // series element
        let use_l = cx.allows(Kind::L) && cx.rng.chance(0.4);
        if use_l && cx.rng.chance(0.5) {
            let mid = cx.n.fresh("n");
            cx.add_r(prev, mid);
            inductors.push(cx.add_l(mid, next));
        } else if use_l {
            inductors.push(cx.add_l(prev, next));
        } else {
            cx.add_r(prev, next);
        }
        // shunt element
        let c_ok = cx.allows(Kind::C);
        match cx.rng.below(4) {
            0 if c_ok => {
                cx.add_c(next, 0);
            }
            1 if c_ok => {
                cx.add_c(next, 0);
                cx.add_r(next, 0);
            }
            2 if c_ok && cx.allows(Kind::L) => {
                let mid = cx.n.fresh("n");
                inductors.push(cx.add_l(next, mid));
                cx.add_c(mid, 0);
            }
            _ => {
                if c_ok && cx.rng.chance(0.5) {
                    cx.add_c(next, 0);
                } else {
                    cx.add_r(next, 0);
                }
            }
        }
        prev = next;
    }
    cx.add_r(prev, 0);
    if cx.allows(Kind::K) && inductors.len() >= 2 && cx.rng.chance(0.5) {
        let a = cx.rng.below(inductors.len());
        let mut b = cx.rng.below(inductors.len() - 1);
        if b >= a {
            b += 1;
        }
        let k = Num::new(cx.rng.int(10, 99), -2);
        let (la, lb) = (inductors[a].clone(), inductors[b].clone());
        let ks = cx.s(k);
        cx.n.add(Kind::K, &[], &[&la, &lb], ks, k.value());
    }
}

const GRAPH_TREE: [(Kind, u32); 8] = [
    (Kind::R, 10),
    (Kind::L, 3),
    (Kind::D, 2),
    (Kind::S, 1),
    (Kind::V, 1),
    (Kind::E, 1),
    (Kind::H, 1),
    (Kind::Bv, 1),
];

const GRAPH_EXTRA: [(Kind, u32); 13] = [
    (Kind::R, 5),
    (Kind::C, 5),
    (Kind::L, 2),
    (Kind::I, 1),
    (Kind::G, 1),
    (Kind::F, 1),
    (Kind::E, 1),
    (Kind::H, 1),
    (Kind::Bv, 1),
    (Kind::Bi, 1),
    (Kind::D, 1),
    (Kind::S, 1),
    (Kind::V, 1),
];

/// Random graph: a conductive spanning tree (DC path for every node, no loops) plus extra
/// elements; voltage-defined extras that would close a V/L loop are replaced by resistors.
fn graph(cx: &mut Ctx) {
    let nn = cx.rng.int(cx.cfg.nodes.0 as i64, cx.cfg.nodes.1 as i64) as usize;
    let nodes: Vec<Node> = (0..nn).map(|_| cx.n.fresh("n")).collect();
    let mut all = vec![0];
    all.extend(&nodes);
    let mut vl = Dsu::new(nn + 1);
    // node indices in the netlist are 1..=nn in creation order (fresh after "0")
    for (k, &node) in nodes.iter().enumerate() {
        let parent = all[cx.rng.below(k + 1)];
        let kind = if k == 0 {
            Kind::V
        } else {
            pick_kind(cx, &GRAPH_TREE, true)
        };
        let (a, b) = if cx.rng.chance(0.5) {
            (node, parent)
        } else {
            (parent, node)
        };
        place(cx, kind, a, b, &all, &mut vl);
    }
    let extra = (cx.cfg.density * nn as f64) as usize + cx.rng.below(2);
    for _ in 0..extra {
        let a = all[cx.rng.below(all.len())];
        let mut b = all[cx.rng.below(all.len() - 1)];
        if b == a {
            b = *all.last().expect("nodes");
        }
        if a == b {
            continue;
        }
        let kind = pick_kind(cx, &GRAPH_EXTRA, false);
        place(cx, kind, a, b, &all, &mut vl);
    }
    // no dangling nodes (LTspice warns "Less than two connections"): tie them with a resistor
    for &node in &nodes {
        let uses =
            cx.n.elems
                .iter()
                .filter(|e| e.kind != Kind::K)
                .map(|e| e.nodes.iter().filter(|&&x| x == node).count())
                .sum::<usize>();
        if uses < 2 {
            let cands: Vec<Node> = all.iter().copied().filter(|&x| x != node).collect();
            let other = *cx.rng.pick(&cands);
            cx.add_r(node, other);
        }
    }
    // couple some inductors
    let ls: Vec<String> =
        cx.n.elems
            .iter()
            .filter(|e| e.kind == Kind::L)
            .map(|e| e.name.clone())
            .collect();
    if cx.allows(Kind::K) && ls.len() >= 2 && cx.rng.chance(0.4) {
        let k = Num::new(cx.rng.int(10, 99), -2);
        let ks = cx.s(k);
        cx.n.add(Kind::K, &[], &[&ls[0], &ls[1]], ks, k.value());
    }
}

fn pick_kind(cx: &mut Ctx, table: &[(Kind, u32)], conductive_only: bool) -> Kind {
    let has_v = cx.n.count(Kind::V) > 0;
    let w: Vec<u32> = table
        .iter()
        .map(|&(k, w)| {
            let ok = cx.allows(k)
                && (!conductive_only || k.conductive())
                && (!matches!(k, Kind::F | Kind::H) || has_v);
            if ok { w } else { 0 }
        })
        .collect();
    if w.iter().all(|&x| x == 0) {
        return Kind::R;
    }
    table[cx.rng.weighted(&w)].0
}

fn place(cx: &mut Ctx, kind: Kind, a: Node, b: Node, all: &[Node], vl: &mut Dsu) {
    let kind = if kind.voltage_defined() {
        if vl.find(a) == vl.find(b) {
            Kind::R
        } else {
            vl.union(a, b);
            kind
        }
    } else {
        kind
    };
    let other = |cx: &mut Ctx, not: &[Node]| -> Node {
        let cands: Vec<Node> = all.iter().copied().filter(|x| !not.contains(x)).collect();
        if cands.is_empty() {
            0
        } else {
            *cx.rng.pick(&cands)
        }
    };
    match kind {
        Kind::R => {
            cx.add_r(a, b);
        }
        Kind::C => {
            cx.add_c(a, b);
        }
        Kind::L => {
            cx.add_l(a, b);
        }
        Kind::V => {
            cx.add_vsrc(a, b);
        }
        Kind::I => {
            cx.add_isrc(a, b);
        }
        Kind::D => {
            cx.add_diode(a, b);
        }
        Kind::S => {
            let cp = other(cx, &[]);
            let cn = other(cx, &[cp]);
            let vt = Num::new(cx.rng.int(0, 30), -1);
            cx.add_switch(a, b, cp, cn, vt);
        }
        Kind::E | Kind::G => {
            let cp = other(cx, &[]);
            let cn = other(cx, &[cp]);
            let gain = if kind == Kind::E {
                Num::new(cx.rng.int(-20, 20), -1)
            } else {
                let g = e12(cx.rng, -cx.z);
                if cx.rng.chance(0.3) { g.negated() } else { g }
            };
            let gs = cx.s(gain);
            cx.n.add(kind, &[a, b, cp, cn], &[], gs, gain.value());
        }
        Kind::F | Kind::H => {
            let vs = cx.vsource_names();
            let ctrl = cx.rng.pick(&vs).clone();
            let gain = if kind == Kind::F {
                Num::new(cx.rng.int(-20, 20), -1)
            } else {
                e12(cx.rng, cx.z)
            };
            let gs = cx.s(gain);
            cx.n.add(kind, &[a, b], &[&ctrl], gs, gain.value());
        }
        Kind::Bv => {
            let read: Vec<Node> = all.iter().copied().filter(|&x| x != a && x != b).collect();
            cx.add_bv(a, b, &read);
        }
        Kind::Bi => {
            cx.add_bi(a, b, all);
        }
        Kind::K | Kind::M | Kind::Q => {}
    }
}

/// Switch-mode and rectifier circuits. Returns false if the device set cannot build any.
fn converter(cx: &mut Ctx) -> bool {
    let (d, s, l, c, k) = (
        cx.allows(Kind::D),
        cx.allows(Kind::S),
        cx.allows(Kind::L),
        cx.allows(Kind::C),
        cx.allows(Kind::K),
    );
    let mut kinds = Vec::new();
    if d && s && l && c {
        kinds.extend(["buck", "boost", "buckboost"]);
        if k {
            kinds.push("flyback");
        }
    }
    if d && c {
        kinds.extend(["doubler", "bridge"]);
    }
    if kinds.is_empty() {
        return false;
    }
    let kind = *cx.rng.pick(&kinds);
    // switching period 1..100 us, load 1..820 ohm
    let pl = cx.rng.int(-6, -5) as i32;
    let p = e12(cx.rng, pl);
    cx.t = pl;
    let rl_lead = cx.rng.int(0, 2) as i32;
    cx.z = rl_lead;
    let periods = *cx.rng.pick(&[20i64, 50, 100, 200]);
    cx.tstop = Num::new(p.m * periods, p.e);
    let vin = e12(cx.rng, 1);
    cx.amp = vin.value();
    let vin_s = cx.s(vin);
    let lval = |cx: &mut Ctx| {
        let v = {
            let d = pl + rl_lead + cx.rng.int(0, 1) as i32;
            e12(cx.rng, d)
        };
        (cx.s(v), v.value())
    };
    let cval = |cx: &mut Ctx| {
        let v = {
            let d = pl - rl_lead + cx.rng.int(1, 2) as i32;
            e12(cx.rng, d)
        };
        (cx.s(v), v.value())
    };
    let rload = |cx: &mut Ctx| {
        let v = e12(cx.rng, rl_lead);
        (cx.s(v), v.value())
    };
    match kind {
        "doubler" | "bridge" => {
            let src = cx.n.node("src");
            let out = cx.n.node("out");
            let f = e12(cx.rng, -pl);
            let fs = cx.s(f);
            if kind == "doubler" {
                cx.n.add(Kind::V, &[src, 0], &[], format!("SIN(0 {vin_s} {fs})"), 0.0);
                let a = cx.n.node("a");
                let (cs, cv) = cval(cx);
                cx.n.add(Kind::C, &[src, a], &[], cs, cv);
                cx.add_diode(0, a);
                cx.add_diode(a, out);
            } else {
                let m = cx.n.node("m");
                cx.n.add(Kind::V, &[src, m], &[], format!("SIN(0 {vin_s} {fs})"), 0.0);
                cx.add_diode(src, out);
                cx.add_diode(m, out);
                cx.add_diode(0, src);
                cx.add_diode(0, m);
            }
            let (cs, cv) = cval(cx);
            cx.n.add(Kind::C, &[out, 0], &[], cs, cv);
            cx.cap_nodes.push(out);
            let (rs, rv) = rload(cx);
            cx.n.add(Kind::R, &[out, 0], &[], rs, rv);
            return true;
        }
        _ => {}
    }
    // gate drive: fixed PULSE or closed-loop B-source PWM
    let vin_n = cx.n.node("vin");
    cx.n.add(Kind::V, &[vin_n, 0], &[], vin_s.clone(), vin.value());
    let gate = cx.n.node("gate");
    let out = cx.n.node("out");
    let ps = cx.s(p);
    let duty = cx.rng.int(20, 70);
    let ton = Num::new(p.m * duty, p.e - 2);
    let tr = Num::new(p.m, p.e - 2);
    let vg = Num::int(5);
    if cx.allows(Kind::Bv) && cx.rng.chance(0.4) {
        // ramp 0..1 V, duty from a proportional controller on V(out), clamped
        let ramp = cx.n.node("ramp");
        let trise = Num::new(p.m * 99, p.e - 2);
        let trs = cx.s(trise);
        let trf = cx.s(tr);
        cx.n.add(
            Kind::V,
            &[ramp, 0],
            &[],
            format!("PULSE(0 1 0 {trs} {trf} 0 {ps})"),
            0.0,
        );
        let vref = Num::new(vin.m * cx.rng.int(20, 80), vin.e - 2);
        let kp = Num::new(cx.rng.int(1, 30), -1);
        let spec = format!(
            "V=if(V(ramp)<limit({}*({}-V(out)),0.05,0.9),{},0)",
            cx.s(kp),
            cx.s(vref),
            cx.s(vg)
        );
        cx.n.add(Kind::Bv, &[gate, 0], &[], spec, 0.0);
    } else {
        let s = format!(
            "PULSE(0 {} 0 {} {} {} {ps})",
            cx.s(vg),
            cx.s(tr),
            cx.s(tr),
            cx.s(ton)
        );
        cx.n.add(Kind::V, &[gate, 0], &[], s, 0.0);
    }
    let vt = Num::new(25, -1);
    let sw = cx.n.node("sw");
    match kind {
        "buck" => {
            cx.add_switch(vin_n, sw, gate, 0, vt);
            cx.add_diode(0, sw);
            let (ls, lv) = lval(cx);
            cx.n.add(Kind::L, &[sw, out], &[], ls, lv);
        }
        "boost" => {
            let (ls, lv) = lval(cx);
            cx.n.add(Kind::L, &[vin_n, sw], &[], ls, lv);
            cx.add_switch(sw, 0, gate, 0, vt);
            cx.add_diode(sw, out);
        }
        "buckboost" => {
            cx.add_switch(vin_n, sw, gate, 0, vt);
            let (ls, lv) = lval(cx);
            cx.n.add(Kind::L, &[sw, 0], &[], ls, lv);
            cx.add_diode(out, sw);
        }
        _ => {
            // flyback: primary vin-sw, switch sw-0, secondary sec-0, diode sec->out, RC snubber
            let (ls, lv) = lval(cx);
            let l1 = cx.n.add(Kind::L, &[vin_n, sw], &[], ls, lv);
            cx.add_switch(sw, 0, gate, 0, vt);
            let sec = cx.n.node("sec");
            let (ls2, lv2) = lval(cx);
            let l2 = if cx.rng.chance(0.5) {
                cx.n.add(Kind::L, &[0, sec], &[], ls2, lv2)
            } else {
                cx.n.add(Kind::L, &[sec, 0], &[], ls2, lv2)
            };
            let kq = Num::new(cx.rng.int(90, 99), -2);
            let kqs = cx.s(kq);
            cx.n.add(Kind::K, &[], &[&l1, &l2], kqs, kq.value());
            cx.add_diode(sec, out);
            let snub = cx.n.node("snub");
            let rs = e12(cx.rng, rl_lead + 1);
            let rss = cx.s(rs);
            cx.n.add(Kind::R, &[sw, snub], &[], rss, rs.value());
            let cs = e12(cx.rng, pl - rl_lead - 2);
            let css = cx.s(cs);
            cx.n.add(Kind::C, &[snub, 0], &[], css, cs.value());
        }
    }
    let (cs, cv) = cval(cx);
    cx.n.add(Kind::C, &[out, 0], &[], cs, cv);
    cx.cap_nodes.push(out);
    let (rs, rv) = rload(cx);
    cx.n.add(Kind::R, &[out, 0], &[], rs, rv);
    true
}

/// B sources driving RC loads, reading source nodes and each other (feedback allowed except a
/// B-V source reading its own output).
fn behavioral(cx: &mut Ctx) {
    let mut readable = Vec::new();
    for _ in 0..cx.rng.int(1, 2) {
        let s = cx.n.fresh("s");
        cx.add_vsrc(s, 0);
        cx.add_r(s, 0);
        readable.push(s);
    }
    let blocks = cx
        .rng
        .int(cx.cfg.nodes.0 as i64, cx.cfg.nodes.1 as i64)
        .clamp(1, 8) as usize;
    let outs: Vec<Node> = (0..blocks).map(|_| cx.n.fresh("b")).collect();
    let mut all_read = readable.clone();
    all_read.extend(&outs);
    for &o in &outs {
        let filt = cx.n.fresh("f");
        if cx.rng.chance(0.6) {
            let read: Vec<Node> = all_read.iter().copied().filter(|&x| x != o).collect();
            cx.add_bv(o, 0, &read);
            cx.add_r(o, filt);
        } else {
            cx.add_bi(0, o, &all_read);
            cx.add_r(o, 0);
            cx.add_r(o, filt);
        }
        if cx.allows(Kind::C) {
            cx.add_c(filt, 0);
        } else {
            cx.add_r(filt, 0);
        }
        all_read.push(filt);
    }
}

/// Surface potential written into the bench NMOS models (and used for their body effect).
const MOS_PHI: f64 = 0.6;

/// A bench NMOS model as the stage design sees it.
#[derive(Clone)]
struct MosModel {
    name: String,
    vto: f64,
    kp: f64,
    gamma: f64,
}

/// Two significant digits of a positive finite `x`; plain IEEE arithmetic only (platform
/// independent).
fn round_num(x: f64) -> Num {
    let (mut v, mut e) = (x, 0i32);
    while v >= 100.0 {
        v /= 10.0;
        e += 1;
    }
    while v < 10.0 {
        v *= 10.0;
        e -= 1;
    }
    Num::new(v.round() as i64, e)
}

impl Ctx<'_> {
    fn res(&mut self, a: Node, b: Node, v: Num) {
        let s = self.s(v);
        self.n.add(Kind::R, &[a, b], &[], s, v.value());
    }

    fn cap(&mut self, a: Node, b: Node, v: Num) {
        let s = self.s(v);
        self.n.add(Kind::C, &[a, b], &[], s, v.value());
    }

    /// Coupling capacitor for a node with a bias resistance of about `10^rdec` ohms: time
    /// constant near the circuit's time decade.
    fn coupling(&mut self, a: Node, b: Node, rdec: i32) {
        let c = e12(self.rng, self.t - rdec);
        self.cap(a, b, c);
    }

    /// Bias divider from `rail` to ground giving about `vg` volts at `g` (supply `vdd`).
    /// Returns the resistor decade of the divider.
    fn divider(&mut self, rail: Node, g: Node, vdd: f64, vg: f64) -> i32 {
        let rdec = self.rng.int(4, 5) as i32;
        let r2 = e12(self.rng, rdec);
        let r1 = round_num(r2.value() * (vdd / vg - 1.0));
        self.res(rail, g, r1);
        self.res(g, 0, r2);
        rdec
    }

    /// Emitter/source degeneration `total` ohms split into an unbypassed part `r1` (sets the
    /// stage gain) and, when something remains, a bypassed part with its capacitor.
    fn degeneration(&mut self, node: Node, total: f64, r1: f64) {
        let r1 = r1.clamp(10.0, total.max(10.0));
        if total - r1 < 10.0 {
            self.res(node, 0, round_num(total));
            return;
        }
        let mid = self.n.fresh("x");
        self.res(node, mid, round_num(r1));
        let r2 = round_num(total - r1);
        self.res(mid, 0, r2);
        // bypass corner a decade below the signal: r2 * C ~ 10^(t+1)
        let c = e12(self.rng, self.t + 1 - r2.lead());
        self.cap(mid, 0, c);
    }

    /// Load capacitor at an output with source resistance `r`: corner about a decade above the
    /// signal (r * C ~ 10^(t-1)).
    fn load_cap(&mut self, node: Node, r: Num) {
        let c = e12(self.rng, self.t - 1 - r.lead());
        self.cap(node, 0, c);
    }

    /// NMOS common-source stage designed for saturation: drain current, overdrive and source
    /// voltage are drawn first; W (square law, body effect included), the gate divider, the
    /// drain resistor (drain halfway between the saturation edge and the rail) and the source
    /// degeneration (small-signal gain 1.5..3) follow from them. Returns the drain node.
    fn mos_stage(&mut self, input: Node, rail: Node, vdd: f64, models: &[MosModel]) -> Node {
        let m = models[self.rng.below(models.len())].clone();
        let (g, d, s) = (self.n.fresh("g"), self.n.fresh("d"), self.n.fresh("s"));
        let l = Num::new(self.rng.int(10, 40), -7);
        let vov = self.rng.int(2, 4) as f64 / 10.0;
        let vs = vdd * self.rng.int(10, 20) as f64 / 100.0;
        let id0 = e12(self.rng, -4).value();
        // id = kp/2 * W/L * vov^2 (lambda ignored); W in [1u, 1m], id follows a clamped W
        let w = round_num((2.0 * id0 * l.value() / (m.kp * vov * vov)).clamp(1e-6, 1e-3));
        let id = 0.5 * m.kp * (w.value() / l.value()) * vov * vov;
        let vt = m.vto + m.gamma * ((MOS_PHI + vs).sqrt() - MOS_PHI.sqrt());
        let vg = (vs + vt + vov).min(0.85 * vdd);
        let vd = 0.5 * (vdd + vs + vov);
        let rdec = self.divider(rail, g, vdd, vg);
        self.coupling(input, g, rdec);
        let rd = round_num((vdd - vd) / id);
        self.res(rail, d, rd);
        let gm = 2.0 * id / vov;
        let gain = self.rng.int(15, 30) as f64 / 10.0;
        self.degeneration(s, vs / id, (gm * rd.value() / gain - 1.0) / gm);
        let spec = format!("{} L={} W={}", m.name, self.s(l), self.s(w));
        self.n.add(Kind::M, &[d, s, g, 0], &[], spec, 0.0);
        self.load_cap(d, rd);
        d
    }

    /// NPN common-emitter stage designed for the active region: emitter current and voltage
    /// are drawn first; the base divider (current ten times the emitter current / 10, so the
    /// base current of Bf >= 80 moves the bias by at most about 10 %), the collector resistor
    /// (collector halfway between the emitter and the rail) and the emitter degeneration
    /// (small-signal gain 1.5..3) follow. Returns the collector node.
    fn bjt_stage(&mut self, input: Node, rail: Node, vdd: f64, models: &[String]) -> Node {
        let model = models[self.rng.below(models.len())].clone();
        let (b, c, e) = (self.n.fresh("b"), self.n.fresh("c"), self.n.fresh("e"));
        let ie = e12(self.rng, -4).value();
        let ve = (vdd * self.rng.int(10, 20) as f64 / 100.0).max(0.3);
        let vb = ve + 0.65;
        let vc = 0.5 * (vdd + ve);
        let idiv = ie / 10.0;
        let r2 = round_num(vb / idiv);
        let r1 = round_num((vdd - vb) / idiv);
        self.res(rail, b, r1);
        self.res(b, 0, r2);
        self.coupling(input, b, r2.lead());
        let rc = round_num((vdd - vc) / ie);
        self.res(rail, c, rc);
        let gm = ie / VT;
        let gain = self.rng.int(15, 30) as f64 / 10.0;
        self.degeneration(e, ve / ie, rc.value() / gain - 1.0 / gm);
        self.n.add(Kind::Q, &[c, e, b, 0], &[], model, 0.0);
        self.load_cap(c, rc);
        c
    }

    /// AC-coupled series-L section with shunt C and R. Returns the output node.
    fn rlc_stage(&mut self, input: Node) -> Node {
        let (a, b) = (self.n.fresh("a"), self.n.fresh("o"));
        let rdec = self.rng.int(3, 4) as i32;
        self.coupling(input, a, rdec);
        let r1 = e12(self.rng, rdec);
        self.res(a, 0, r1);
        let rs = self.e12r(1, 2);
        let mid = self.n.fresh("m");
        self.res(a, mid, rs);
        let l = e12(self.rng, self.t + 2);
        let ls = self.s(l);
        self.n.add(Kind::L, &[mid, b], &[], ls, l.value());
        let c = e12(self.rng, self.t - 2);
        self.cap(b, 0, c);
        let r2 = e12(self.rng, rdec);
        self.res(b, 0, r2);
        b
    }

    /// Forward-biased diode stage: the AC-coupled input node sits on a stiff divider from the
    /// rail (`vdd` * 0.15..0.3), the diode feeds an R || C load carrying 0.1..0.8 mA, so the
    /// signal passes through the diode's exponential characteristic. Returns the output node.
    fn diode_stage(&mut self, input: Node, rail: Node, vdd: f64) -> Node {
        let (a, b) = (self.n.fresh("a"), self.n.fresh("o"));
        let va = (vdd * self.rng.int(15, 30) as f64 / 100.0).max(0.9);
        let id = e12(self.rng, -4).value();
        // divider current twice the diode current (Thevenin resistance well below the load)
        let idiv = 2.0 * id;
        let rb = round_num(va / idiv);
        self.res(rail, a, round_num((vdd - va) / (idiv + id)));
        self.res(a, 0, rb);
        self.coupling(input, a, rb.lead());
        self.add_diode(a, b);
        let rl = round_num((va - 0.6) / id);
        self.res(b, 0, rl);
        self.load_cap(b, rl);
        b
    }
}

/// Large benchmark circuit, well-posed by construction (see [`Topology::Bench`]):
///
/// * one DC supply and a tree of supply taps (series R and L, decoupling C) with no loops;
/// * independent sources are small (tens of mV to about 1 V, or 10 uA to 1 mA into a resistor)
///   and each drives its own root node that has a resistor to ground;
/// * every stage is AC-coupled from its parent (coupling C) and biased from its own supply tap
///   by a divider, so every node has a resistive DC path and the operating point decouples into
///   independent local solves; stage outputs are bounded by the supply;
/// * transistor gains are modest (collector/drain resistors dropping about half the supply) and
///   the tree has bounded fanout, so there is no unbounded growth or algebraic loop.
fn bench(cx: &mut Ctx) {
    let target = cx.cfg.elems.unwrap_or(1000);
    let vdd = *cx
        .rng
        .pick(&[Num::new(33, -1), Num::int(5), Num::int(9), Num::int(12)]);
    let vddf = vdd.value();
    let top = cx.n.fresh("vdd");
    let vs = cx.s(vdd);
    cx.n.add(Kind::V, &[top, 0], &[], format!("DC {vs}"), vddf);
    let want_m = cx.allows(Kind::M);
    let want_q = cx.allows(Kind::Q);
    // small model pools (shared by many devices, as in real designs)
    let mut nm: Vec<MosModel> = Vec::new();
    if want_m {
        for k in 0..3 {
            let name = format!("NM{}", k + 1);
            let vto = Num::new(cx.rng.int(5, 12), -1);
            let kd = -5 + cx.rng.int(0, 1) as i32;
            let kp = e12(cx.rng, kd);
            let lambda = Num::new(cx.rng.int(1, 10), -2);
            let gamma = Num::new(cx.rng.int(2, 6), -1);
            let cgso = e12(cx.rng, -10);
            let cgdo = e12(cx.rng, -10);
            let cbd = e12(cx.rng, -14);
            let line = format!(
                ".model {name} NMOS(Level=1 Vto={} Kp={} Lambda={} Gamma={} Phi={MOS_PHI} Cgso={} Cgdo={} Cbd={})",
                cx.s(vto),
                cx.s(kp),
                cx.s(lambda),
                cx.s(gamma),
                cx.s(cgso),
                cx.s(cgdo),
                cx.s(cbd)
            );
            cx.n.models.push(line);
            nm.push(MosModel {
                name,
                vto: vto.value(),
                kp: kp.value(),
                gamma: gamma.value(),
            });
        }
    }
    let mut qm: Vec<String> = Vec::new();
    if want_q {
        for k in 0..3 {
            let name = format!("QN{}", k + 1);
            let is = e12(cx.rng, -15);
            let bf = Num::new(cx.rng.int(80, 300), 0);
            let vaf = Num::new(cx.rng.int(40, 150), 0);
            let cje = e12(cx.rng, -12);
            let cjc = e12(cx.rng, -13);
            let tf = e12(cx.rng, -10);
            let rb = Num::new(cx.rng.int(10, 100), 0);
            let line = format!(
                ".model {name} NPN(Is={} Bf={} Vaf={} Cje={} Cjc={} Tf={} Rb={})",
                cx.s(is),
                cx.s(bf),
                cx.s(vaf),
                cx.s(cje),
                cx.s(cjc),
                cx.s(tf),
                cx.s(rb)
            );
            cx.n.models.push(line);
            qm.push(name);
        }
    }
    // source roots: (node, remaining fanout)
    let mut avail: Vec<(Node, u32)> = Vec::new();
    let roots = 1 + target / 600;
    for _ in 0..roots {
        let r = cx.n.fresh("in");
        let rin = cx.e12r(3, 4);
        cx.res(r, 0, rin);
        if cx.allows(Kind::I) && cx.rng.chance(0.25) {
            let (s, v) = cx.wave(-5);
            cx.n.add(Kind::I, &[0, r], &[], s, v);
        } else {
            let sn = cx.n.fresh("s");
            let (s, v) = cx.wave(-2);
            cx.n.add(Kind::V, &[sn, 0], &[], s, v);
            let rs = cx.e12r(3, 4);
            cx.res(sn, r, rs);
        }
        avail.push((r, 3));
        cx.probe_nodes.push(r);
    }
    // stage kinds with weights
    let kinds: [(u32, u8); 4] = [
        (if want_m { 3 } else { 0 }, 0),
        (if want_q { 3 } else { 0 }, 1),
        (2, 2),
        (if cx.allows(Kind::D) { 2 } else { 0 }, 3),
    ];
    let w: Vec<u32> = kinds.iter().map(|k| k.0).collect();
    let mut rail = top;
    let mut rail_left = 0;
    while cx.n.elems.len() < target {
        if rail_left == 0 {
            // new supply tap: R + L from the main rail, decoupling C
            let (mid, tap) = (cx.n.fresh("r"), cx.n.fresh("vt"));
            let rr = cx.e12r(0, 0);
            cx.res(top, mid, rr);
            let l = e12(cx.rng, cx.t + 1);
            let ls = cx.s(l);
            cx.n.add(Kind::L, &[mid, tap], &[], ls, l.value());
            let c = e12(cx.rng, cx.t - 1);
            cx.cap(tap, 0, c);
            rail = tap;
            rail_left = cx.rng.int(5, 12);
        }
        rail_left -= 1;
        let pi = cx.rng.below(avail.len());
        let input = avail[pi].0;
        avail[pi].1 -= 1;
        if avail[pi].1 == 0 {
            avail.swap_remove(pi);
        }
        let out = match kinds[cx.rng.weighted(&w)].1 {
            0 => cx.mos_stage(input, rail, vddf, &nm),
            1 => cx.bjt_stage(input, rail, vddf, &qm),
            2 => cx.rlc_stage(input),
            _ => cx.diode_stage(input, rail, vddf),
        };
        avail.push((out, 2));
        cx.probe_nodes.push(out);
    }
}

/// .tran, .ic/uic, .options and .meas.
fn analysis(cx: &mut Ctx) -> Method {
    let cfg = cx.cfg;
    let tstop = cx.tstop;
    let ts = cx.s(tstop);
    let method = *cx.rng.pick(&cfg.methods);
    match method {
        // LTspice's default; `.options method=modtrap` is rejected ("Unknown integration method")
        Method::ModTrap => {}
        Method::Trap => cx.n.options.push(".options method=trap".into()),
        Method::Gear => cx.n.options.push(".options method=gear".into()),
    }
    if cfg.plotwinsize0 {
        cx.n.options.push(".options plotwinsize=0".into());
    }
    let tstart = if cx.rng.chance(cfg.tstart_prob) {
        cx.frac(tstop, 10, 50)
    } else {
        Num::ZERO
    };
    let uic = cx.rng.chance(cfg.uic_prob);
    let mut tran = match cx.rng.below(4) {
        0 if tstart.m == 0 => format!(".tran {ts}"),
        1 => format!(
            ".tran {} {ts}{}",
            cx.s(Num::new(tstop.m, tstop.e - 3)),
            tail(cx, tstart)
        ),
        2 => {
            let tmax = Num::new(tstop.m * cx.rng.int(1, 9), tstop.e - 3);
            format!(".tran 0 {ts} {} {}", cx.s(tstart), cx.s(tmax))
        }
        _ => format!(".tran 0 {ts}{}", tail(cx, tstart)),
    };
    if uic {
        tran.push_str(" uic");
    }
    cx.n.tran = tran;
    if cx.rng.chance(cfg.ic_prob) && !cx.cap_nodes.is_empty() {
        let k = cx.rng.int(1, 3.min(cx.cap_nodes.len() as i64)) as usize;
        let mut nodes = cx.cap_nodes.clone();
        for _ in 0..k {
            let i = cx.rng.below(nodes.len());
            let node = nodes.remove(i);
            let v = Num::new(cx.rng.int(-50, 50), -1);
            let vs = cx.s(v);
            cx.n.ics.push((node, vs));
        }
    }
    // measurements over the second half (or [tstart, tstop])
    let from = if tstart.m != 0 {
        tstart
    } else {
        Num::new(tstop.m * 5, tstop.e - 1)
    };
    let nm = cx.rng.int(cfg.meas.0 as i64, cfg.meas.1 as i64) as usize;
    let probes: Vec<String> = if cx.probe_nodes.is_empty() {
        cx.n.nodes[1..].iter().map(|x| format!("V({x})")).collect()
    } else {
        let nodes = &cx.n.nodes;
        cx.probe_nodes
            .iter()
            .map(|&x| format!("V({})", nodes[x]))
            .collect()
    };
    let vsrc = cx.vsource_names();
    for k in 0..nm {
        let probe = if !vsrc.is_empty() && cx.rng.chance(0.15) {
            format!("I({})", cx.rng.pick(&vsrc))
        } else {
            cx.rng.pick(&probes).clone()
        };
        let fs = cx.s(from);
        let line = match cx.rng.below(7) {
            // no TO=tstop: LTspice FAILs a window ending past the last point, which can land a
            // rounding error before tstop
            0 => format!(".meas tran m{} AVG {probe} FROM={fs}", k + 1),
            1 => format!(".meas tran m{} MAX {probe}", k + 1),
            2 => format!(".meas tran m{} MIN {probe}", k + 1),
            3 => format!(".meas tran m{} PP {probe} FROM={fs}", k + 1),
            4 => format!(".meas tran m{} RMS {probe} FROM={fs}", k + 1),
            5 => format!(".meas tran m{} INTEG {probe}", k + 1),
            _ => {
                let at = cx.frac(tstop, 50, 99);
                format!(".meas tran m{} FIND {probe} AT={}", k + 1, cx.s(at))
            }
        };
        cx.n.meas.push(line);
        if cfg.elems.is_some() && !cx.n.saves.contains(&probe) {
            cx.n.saves.push(probe);
        }
    }
    method
}

fn tail(cx: &Ctx, tstart: Num) -> String {
    if tstart.m == 0 {
        String::new()
    } else {
        format!(" {}", cx.s(tstart))
    }
}
