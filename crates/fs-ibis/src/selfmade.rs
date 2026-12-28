//! Drivers with known behaviour and a writer that turns them into IBIS files.
//!
//! The tests of this crate and of the engine element use only these files. A [`Toy`] is a small
//! transistor circuit (square-law FETs, gates that follow the input with a delay and a time
//! constant) that can be simulated directly, also with overlapping edges and a moving supply, so
//! the IBIS model made from it has a reference. Only `+ - * /`: same bits everywhere.

use crate::edges::Edge;
use std::fmt::Write as _;

/// Time step of the reference simulation.
pub const DT: f64 = 1e-12;
/// Fixture resistance of the waveforms.
pub const R_FIXTURE: f64 = 50.0;
/// FET threshold and output conductance.
const VT: f64 = 0.35;
const LAMBDA: f64 = 0.1;

/// The circuit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Two FETs with their own pre-drivers.
    Cmos,
    /// The same with a second pair three times as strong that helps during the edge only
    /// (`k` goes well above 1, as in pre-emphasis drivers).
    Boost,
    /// Only the lower FET.
    OpenDrain,
    /// A follower at the upper supply whose gate moves between two levels.
    EclLike,
}

/// A driver.
#[derive(Clone, Copy, Debug)]
pub struct Toy {
    pub kind: Kind,
    pub vdd: f64,
    /// Capacitance of the pad.
    pub c: f64,
    /// Strength of the lower and the upper FET, A/V^2.
    pub kn: f64,
    pub kp: f64,
    /// Delay from the input to the gates.
    pub delay: f64,
    /// Time constants of a gate that switches its FET on and off.
    pub on: f64,
    pub off: f64,
    /// On-die termination: this resistance to half the supply (0 = none).
    pub odt: f64,
    /// Capacitance of each gate, charged from the supply by the pre-driver (helpers: 3 times).
    pub cg: f64,
    /// Part of `c` that ends at the upper supply instead of ground.
    pub up: f64,
    /// Constant current of the pre-driver.
    pub bias: f64,
}

/// From `start` on the output is to be `high` or low, and the driver `on` or off.
#[derive(Clone, Copy, Debug)]
pub struct Order {
    pub start: f64,
    pub high: bool,
    pub on: bool,
}

/// A load: `r` to `v`, `c` to ground.
#[derive(Clone, Copy, Debug)]
pub struct Load {
    pub r: f64,
    pub v: f64,
    pub c: f64,
}

/// Current and slope of an n FET over its drain voltage; odd in `vd`.
fn fet(k: f64, vg: f64, vd: f64) -> (f64, f64) {
    let o = if vg > VT { vg - VT } else { 0.0 };
    let a = vd.abs();
    let (i, g) = if a < o {
        ((o - 0.5 * a) * a, o - a)
    } else {
        (0.5 * o * o, 0.0)
    };
    let m = 1.0 + LAMBDA * a;
    let i = k * i * m;
    let g = k
        * (g * m
            + LAMBDA
                * if a < o {
                    (o - 0.5 * a) * a
                } else {
                    0.5 * o * o
                });
    (if vd < 0.0 { -i } else { i }, g)
}

/// Gate drives of the four FETs: lower, upper, lower helper, upper helper. For the ECL-like
/// circuit the first is the gate voltage of the follower.
pub type Gates = [f64; 4];

impl Toy {
    /// A 1.2 V driver of about 40 ohm with 60 ps edges.
    pub fn cmos() -> Toy {
        Toy {
            kind: Kind::Cmos,
            vdd: 1.2,
            c: 2e-12,
            kn: 20e-3,
            kp: 18e-3,
            delay: 250e-12,
            on: 60e-12,
            off: 30e-12,
            odt: 0.0,
            cg: 0.0,
            up: 0.0,
            bias: 0.0,
        }
    }
    /// The same with a supply current of its own: gates that are charged, a bias current.
    pub fn with_predriver(self) -> Toy {
        Toy {
            cg: 0.15e-12,
            bias: 1e-3,
            ..self
        }
    }
    pub fn boost() -> Toy {
        Toy {
            kind: Kind::Boost,
            ..Toy::cmos()
        }
    }
    pub fn open_drain() -> Toy {
        Toy {
            kind: Kind::OpenDrain,
            ..Toy::cmos()
        }
    }
    pub fn ecl() -> Toy {
        Toy {
            kind: Kind::EclLike,
            vdd: 3.3,
            ..Toy::cmos()
        }
    }

    /// The driver of a corner (0 typ, 1 min, 2 max): 5 % supply, 20 % strength and speed.
    pub fn corner(mut self, c: usize) -> Toy {
        let (s, k) = [(1.0, 1.0), (0.95, 0.8), (1.05, 1.25)][c];
        self.vdd *= s;
        self.kn *= k;
        self.kp *= k;
        self.on /= k;
        self.off /= k;
        self.delay /= k;
        self
    }

    /// Gates of the settled output.
    pub fn settled(&self, high: bool) -> Gates {
        let v = self.vdd;
        match (self.kind, high) {
            (Kind::EclLike, true) => [v - 0.55, 0.0, 0.0, 0.0],
            (Kind::EclLike, false) => [v - 1.35, 0.0, 0.0, 0.0],
            (_, true) => [0.0, v, 0.0, 0.0],
            (_, false) => [v, 0.0, 0.0, 0.0],
        }
    }

    /// Gates at `0, DT, 2 DT, ...` (`n` values) for an input that is `high` before the first edge.
    pub fn gates(&self, high: bool, edges: &[Edge], n: usize) -> Vec<Gates> {
        let orders: Vec<Order> = (edges.iter())
            .map(|e| Order {
                start: e.start,
                high: e.rising,
                on: true,
            })
            .collect();
        self.gates_by((high, true), &orders, n)
    }

    /// The same for a driver that is also switched on and off; `was`: high and on before that.
    /// Off means that all gates go to 0 with their own time constants.
    pub fn gates_by(&self, was: (bool, bool), orders: &[Order], n: usize) -> Vec<Gates> {
        let target = |(high, on): (bool, bool)| if on { self.settled(high) } else { [0.0; 4] };
        let mut g = target(was);
        let mut out = Vec::with_capacity(n);
        out.push(g);
        for i in 1..n {
            let t = i as f64 * DT;
            // the last edge that has passed the delay, and how long ago that was
            let last = orders.iter().rev().find(|e| t >= e.start + self.delay);
            let mut to = target(last.map_or(was, |e| (e.high, e.on)));
            if self.kind == Kind::Boost
                && let Some(e) = last
                && t < e.start + self.delay + 3.0 * self.on
            {
                (to[2], to[3]) = (to[0], to[1]);
            }
            for k in 0..4 {
                let tau = if to[k] > g[k] { self.on } else { self.off };
                g[k] += (to[k] - g[k]) * (DT / (tau + DT));
            }
            out.push(g);
        }
        out
    }

    /// Current into the pad and its slope with the lower supply at 0 and the upper at `vdd`.
    pub fn current(&self, v: f64, g: &Gates, vdd: f64) -> (f64, f64) {
        let mut s = (0.0, 0.0);
        let mut add = |i: f64, d: f64| s = (s.0 + i, s.1 + d);
        if self.kind == Kind::EclLike {
            // square law below its gate, off above
            let o = g[0] - v;
            if o > 0.0 {
                add(-self.kn * o * o, 2.0 * self.kn * o);
            }
        } else {
            for (k, vn, vp) in [(1.0, g[0], g[1]), (3.0, g[2], g[3])] {
                let (i, d) = fet(k * self.kn, vn, v);
                add(i, d);
                if self.kind != Kind::OpenDrain {
                    // the source of the upper FET follows the supply, its gate does not
                    let vgs = vp - (self.vdd - vdd);
                    let (i, d) = fet(k * self.kp, vgs, vdd - v);
                    add(-i, d);
                }
            }
        }
        if self.odt > 0.0 {
            add((v - 0.5 * vdd) / self.odt, 1.0 / self.odt);
        }
        s
    }

    /// Current out of the upper supply at `0, DT, ...` for the pad voltages `v` of
    /// [`Toy::simulate`] and the gates `g` of [`Toy::gates`]: upper FETs, pre-driver, `up`.
    pub fn supply_current(&self, v: &[f64], g: &[Gates]) -> Vec<f64> {
        (0..v.len())
            .map(|i| {
                let (a, b) = (
                    fet(self.kp, g[i][1], self.vdd - v[i]),
                    fet(3.0 * self.kp, g[i][3], self.vdd - v[i]),
                );
                let j = if i > 0 { i - 1 } else { 0 };
                // a gate takes its charge from the supply when its FET is switched on
                let up = |k: usize| {
                    let d = g[i][k] - g[j][k];
                    if d > 0.0 { d } else { 0.0 }
                };
                let gates = (up(0) + up(1)) + 3.0 * (up(2) + up(3));
                let caps = self.cg * gates - self.up * (v[i] - v[j]);
                ((a.0 + b.0) + self.bias) + caps / DT
            })
            .collect()
    }

    /// Pad voltage at `0, DT, ...` (`n` values) by the trapezoidal rule.
    pub fn simulate(&self, high: bool, edges: &[Edge], l: Load, n: usize) -> Vec<f64> {
        self.simulate_gates(&self.gates(high, edges, n), l)
    }

    /// Pad voltage for these gates.
    pub fn simulate_gates(&self, g: &[Gates], l: Load) -> Vec<f64> {
        let n = g.len();
        let c = self.c + l.c;
        let f = |v: f64, i: usize| {
            let (a, d) = self.current(v, &g[i], self.vdd);
            (a + (v - l.v) / l.r, d + 1.0 / l.r)
        };
        let (mut lo, mut hi) = (-10.0, 10.0);
        for _ in 0..80 {
            let m = 0.5 * (lo + hi);
            if f(m, 0).0 > 0.0 {
                hi = m;
            } else {
                lo = m;
            }
        }
        let mut v = 0.5 * (lo + hi);
        let mut out = Vec::with_capacity(n);
        out.push(v);
        for i in 1..n {
            let f0 = f(v, i - 1).0;
            let mut x = v;
            for _ in 0..30 {
                let (a, d) = f(x, i);
                let s = (c * (x - v) + 0.5 * DT * (f0 + a)) / (c + 0.5 * DT * d);
                x -= s;
                if s.abs() < 1e-13 {
                    break;
                }
            }
            v = x;
            out.push(v);
        }
        out
    }
}

/// How the on-die termination is written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OdtForm {
    /// A model of type Input whose clamp tables hold the termination.
    InputModel,
    /// An I/O model with a static clamp submodel, active when not driving.
    Submodel,
    /// An I/O model whose own clamp tables hold the termination.
    Clamps,
}

/// What the text of a model contains.
#[derive(Clone, Copy, Debug)]
pub struct Contents {
    /// Fixtures per edge: 0 (ramp only), 1 or 2.
    pub waveforms: usize,
    pub composite: bool,
    pub isso: bool,
    /// Termination of this resistance to half the supply, in one of three forms.
    pub odt: Option<(OdtForm, f64)>,
    /// Length of the waveform tables and distance of their rows.
    pub length: f64,
    pub row: f64,
    /// `Vinl` and `Vinh` as parts of the typical supply.
    pub input: [f64; 2],
}

impl Default for Contents {
    fn default() -> Contents {
        Contents {
            waveforms: 2,
            composite: false,
            isso: false,
            odt: None,
            length: 1.2e-9,
            row: 10e-12,
            input: [0.3, 0.7],
        }
    }
}

fn row(s: &mut String, x: f64, f: impl Fn(usize) -> f64) {
    let _ = writeln!(s, "{x:e} {:e} {:e} {:e}", f(0), f(1), f(2));
}

/// Header of a file.
pub fn header(name: &str) -> String {
    format!(
        "[IBIS Ver] 5.0\n[File Name] {name}\n[File Rev] 1.0\n[Source] made by fs-ibis\n\
         [Notes] a circuit invented for tests, no real part\n"
    )
}

/// A component whose pins `1, 2, ...` use `models`, then a supply and a ground pin.
pub fn component(name: &str, models: &[&str]) -> String {
    let mut s = format!(
        "[Component] {name}\n[Manufacturer] nobody\n[Package]\nR_pkg 0.1 0.08 0.12\n\
         L_pkg 1n 0.8n 1.2n\nC_pkg 0.3p 0.2p 0.4p\n\
         [Pin] signal_name model_name R_pin L_pin C_pin\n"
    );
    for (i, m) in models.iter().enumerate() {
        let _ = writeln!(s, "{} DQ{i} {m} 0.15 1.1nH NA", i + 1);
    }
    let _ = writeln!(s, "V1 VDD POWER\nG1 VSS GND");
    s
}

/// The model of `t` as text, with everything in all three corners.
pub fn model(name: &str, t: &Toy, o: &Contents) -> String {
    // the I/V tables hold the switched current only; the waveforms see a termination that is
    // part of the model's own clamps
    let toys = [0, 1, 2].map(|c| Toy {
        odt: 0.0,
        ..t.corner(c)
    });
    let own = match o.odt {
        Some((OdtForm::Clamps, r)) => r,
        _ => 0.0,
    };
    let driven = toys.map(|t| Toy { odt: own, ..t });
    let receiver = matches!(o.odt, Some((OdtForm::InputModel, _)));
    let ty = match (t.kind, receiver) {
        (_, true) => "Input",
        (Kind::OpenDrain, _) => "I/O_open_drain",
        (Kind::EclLike, _) => "Output_ECL",
        _ => "I/O",
    };
    let vdd = |c: usize| toys[c].vdd;
    let mut s = format!("[Model] {name}\nModel_type {ty}\n");
    if t.kind != Kind::EclLike {
        let _ = writeln!(
            s,
            "Vinl = {}V\nVinh = {}V",
            o.input[0] * t.vdd,
            o.input[1] * t.vdd
        );
    }
    let _ = writeln!(s, "C_comp {0:e} {0:e} {0:e}", t.c);
    let _ = writeln!(s, "[Voltage Range] {:e} {:e} {:e}", vdd(0), vdd(1), vdd(2));
    if let Some((OdtForm::Submodel, _)) = o.odt {
        let _ = writeln!(s, "[Add Submodel]\n{name}_odt Non-Driving");
    }
    // from one supply below ground to one above the supply, as the format asks
    // the ECL output rests on the bend of its curve: as many rows as the format allows
    let n = if t.kind == Kind::EclLike { 99 } else { 72 };
    let volts = |i: usize| t.vdd * (-1.0 + 3.0 * i as f64 / n as f64);
    if let Some((OdtForm::InputModel | OdtForm::Clamps, r)) = o.odt {
        clamps(&mut s, t.vdd, r);
    }
    if receiver {
        return s;
    }
    let ecl = t.kind == Kind::EclLike;
    let iv =
        |c: usize, high: bool, v: f64| toys[c].current(v, &toys[c].settled(high), toys[c].vdd).0;
    let _ = writeln!(s, "[Pulldown]");
    for i in 0..=n {
        let v = volts(i);
        row(&mut s, v, |c| {
            iv(c, false, if ecl { vdd(c) - v } else { v })
        });
    }
    if t.kind != Kind::OpenDrain {
        let _ = writeln!(s, "[Pullup]");
        for i in 0..=n {
            row(&mut s, volts(i), |c| iv(c, true, vdd(c) - volts(i)));
        }
    }
    if o.isso {
        for up in [true, false] {
            let _ = writeln!(s, "[ISSO {}]", if up { "PU" } else { "PD" });
            for i in 0..=40 {
                let x = t.vdd * (-1.0 + i as f64 / 20.0);
                row(&mut s, x, |c| {
                    // gate and drain both lose what the supply has moved
                    let left = vdd(c) - x;
                    if up {
                        -fet(toys[c].kp, left, left).0
                    } else {
                        fet(toys[c].kn, left, left).0
                    }
                });
            }
        }
    }
    // the fixtures: to ground and to the supply; ECL: 2 V and 1.5 V below the supply
    let fixture = |k: usize, c: usize| match (t.kind, k) {
        (Kind::EclLike, 0) => vdd(c) - 2.0,
        (Kind::EclLike, _) => vdd(c) - 1.5,
        (Kind::OpenDrain, _) => vdd(c),
        (_, 0) => 0.0,
        _ => vdd(c),
    };
    let len = (o.length / DT + 0.5) as usize + 1;
    let every = (o.row / DT + 0.5) as usize;
    let wave = |c: usize, rising: bool, k: usize| {
        let e = [Edge { start: 0.0, rising }];
        let l = Load {
            r: if t.kind == Kind::OpenDrain && k == 1 {
                4.0 * R_FIXTURE
            } else {
                R_FIXTURE
            },
            v: fixture(k, c),
            c: 0.0,
        };
        (l, driven[c].simulate(!rising, &e, l, len))
    };
    let _ = writeln!(s, "[Ramp]");
    for rising in [true, false] {
        let _ = write!(s, "dV/dt_{}", if rising { 'r' } else { 'f' });
        for c in 0..3 {
            let k = usize::from(!rising && !ecl);
            let v = wave(c, rising, k).1;
            let (a, z) = (v[0], v[len - 1]);
            let cross = |x: f64| {
                let l = a + x * (z - a);
                v.iter()
                    .position(|v| (*v - l) * (z - a) >= 0.0)
                    .unwrap_or(0) as f64
                    * DT
            };
            let _ = write!(
                s,
                " {:e}/{:e}",
                0.6 * (z - a).abs(),
                cross(0.8) - cross(0.2)
            );
        }
        s.push('\n');
    }
    let _ = writeln!(s, "R_load = {R_FIXTURE}");
    for rising in [true, false] {
        for k in 0..o.waveforms {
            let w = [0, 1, 2].map(|c| wave(c, rising, k));
            let _ = writeln!(
                s,
                "[{} Waveform]\nR_fixture = {}\nV_fixture = {:e}\nV_fixture_min = {:e}\nV_fixture_max = {:e}",
                if rising { "Rising" } else { "Falling" },
                w[0].0.r,
                w[0].0.v,
                w[1].0.v,
                w[2].0.v
            );
            for i in (0..len).step_by(every) {
                row(&mut s, i as f64 * DT, |c| w[c].1[i]);
            }
            if o.composite {
                let e = [Edge { start: 0.0, rising }];
                let g = toys.map(|t| t.gates(!rising, &e, len));
                let q = [0, 1, 2].map(|c| toys[c].supply_current(&w[c].1, &g[c]));
                let _ = writeln!(s, "[Composite Current]");
                for i in (0..len).step_by(every) {
                    row(&mut s, i as f64 * DT, |c| q[c][i]);
                }
            }
        }
    }
    if let Some((OdtForm::Submodel, r)) = o.odt {
        let _ = writeln!(s, "[Submodel] {name}_odt\nSubmodel_type Dynamic_clamp");
        clamps(&mut s, t.vdd, r);
    }
    s
}

/// A termination of `r` to half the supply as two resistors of `2 r`, one per clamp table.
fn clamps(s: &mut String, vdd: f64, r: f64) {
    for (k, sign) in [("GND Clamp", 1.0), ("POWER Clamp", -1.0)] {
        let _ = writeln!(s, "[{k}]");
        for i in 0..=6 {
            let v = vdd * (-1.0 + 0.5 * i as f64);
            row(s, v, |_| sign * v / (2.0 * r));
        }
    }
}

/// A whole file with one model and one pin.
pub fn file(name: &str, t: &Toy, o: &Contents) -> String {
    format!(
        "{}{}{}[End]\n",
        header("selfmade.ibs"),
        component("TOY", &[name]),
        model(name, t, o)
    )
}

/// A model of two resistors `r` that a driver of type `ty` switches in `span` seconds, straight from
/// 0 to 1, without capacitance: everything about it can be written down. `add` goes into the
/// model (`[Add Submodel]` lines).
pub fn linear(name: &str, ty: &str, vdd: f64, r: f64, span: f64, add: &str) -> String {
    let swing = 0.6 * vdd * R_FIXTURE / (R_FIXTURE + r);
    let dt = 0.6 * span;
    let input = if ty.starts_with("I/O") || ty == "Input" {
        format!("Vinl = {}\nVinh = {}\n", 0.3 * vdd, 0.7 * vdd)
    } else {
        String::new()
    };
    let mut s = format!(
        "[Model] {name}\nModel_type {ty}\n{input}C_comp 0 0 0\n{add}[Voltage Range] {vdd} NA NA\n"
    );
    if ty != "Input" {
        s += &sides(vdd, Some(r), Some(r));
        let _ = writeln!(
            s,
            "[Ramp]\ndV/dt_r {swing:e}/{dt:e} NA NA\ndV/dt_f {swing:e}/{dt:e} NA NA\n\
             R_load = {R_FIXTURE}"
        );
    }
    s
}

/// `[Pullup]` and `[Pulldown]` of two resistors.
fn sides(vdd: f64, up: Option<f64>, down: Option<f64>) -> String {
    let mut s = String::new();
    for (k, r, sign) in [("Pulldown", down, 1.0), ("Pullup", up, -1.0)] {
        let Some(r) = r else { continue };
        let _ = writeln!(s, "[{k}]");
        for v in [-vdd, 0.0, 2.0 * vdd] {
            let _ = writeln!(s, "{v:e} {:e} NA NA", sign * v / r);
        }
    }
    s
}

/// A bus hold of resistors that switches in `span` seconds; `spec`: the lines of `[Submodel Spec]`.
pub fn bus_hold(
    name: &str,
    vdd: f64,
    (up, down): (Option<f64>, Option<f64>),
    span: f64,
    spec: &str,
) -> String {
    let dt = 0.6 * span;
    format!(
        "[Submodel] {name}\nSubmodel_type Bus_hold\n[Submodel Spec]\n{spec}{}[Ramp]\n\
         dV/dt_r 1/{dt:e} NA NA\ndV/dt_f 1/{dt:e} NA NA\nR_load = 500\n",
        sides(vdd, up, down)
    )
}

/// A dynamic clamp: each side is a resistor `r` that conducts beyond its supply only, with the rows
/// `(time, offset)` of its pulse table (empty: a static clamp).
pub fn dynamic_clamp(
    name: &str,
    vdd: f64,
    r: f64,
    spec: &str,
    power: &[(f64, f64)],
    gnd: &[(f64, f64)],
) -> String {
    let mut s = format!("[Submodel] {name}\nSubmodel_type Dynamic_clamp\n[Submodel Spec]\n{spec}");
    for (k, rows, sign) in [("POWER", power, 1.0), ("GND", gnd, -1.0)] {
        if !rows.is_empty() {
            let _ = writeln!(s, "[{k} Pulse Table]");
            for (t, v) in rows {
                let _ = writeln!(s, "{t:e} {v:e} NA NA");
            }
        }
        let _ = writeln!(
            s,
            "[{k} Clamp]\n{:e} {:e} NA NA\n0 0 NA NA\n1 0 NA NA",
            -vdd,
            sign * vdd / r
        );
    }
    s
}
