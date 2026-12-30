//! An EMI filter for one wire and its return, worked out from one switching run (`fastspice emc
//! --filter`): the arithmetic, without a deck and without a simulation.
//!
//! What the board is at its port, at every harmonic: the voltages it would have with nothing connected
//! and its impedance, both lines against the ground plane ([`Point`]). From there to the network of the
//! measurement every part changes that source and its impedance ([`Port::levels`]). The 2 x 2
//! impedance keeps what the board turns from common into differential mode.
//!
//! Sizing ([`Port::design`]): the smallest choke that brings the common mode below its target, then of
//! all pairs of coil and X capacitor that hold both lines the one that stores the least energy. Two
//! stages are equal: for a given sum of inductance and capacitance that holds back the most.
//!
//! A converter takes more current when its voltage falls: a negative resistance. It swings with a
//! filter whose impedance comes close to it (R. D. Middlebrook, "Input filter considerations in design
//! and application of switching regulators", 1976), so every filter gets a damping branch ([`damp`]).
//!
//! The result is a proposal. The verdict is for a run of the whole circuit.

use fs_libm::{log10, sqrt};
use std::f64::consts::PI;

use crate::noisepath::Phasor;
use crate::opt::space::Series;

/// The common mode stays this much below the target, because the differential mode adds to it (dB).
const SHARE_DB: f64 = 3.0;
/// The input resistance of the converter is at least this much larger than the impedance of the filter.
pub const APART: f64 = 2.0;
/// Differential part of a common-mode choke, of its inductance.
pub const LEAK: f64 = 0.01;
/// Series resistance (ohm): of a coil or a winding, of an X capacitor, of a Y capacitor.
const R_COIL: f64 = 10e-3;
const R_X: f64 = 5e-3;
const R_Y: f64 = 20e-3;
/// A wire without a part in it (ohm).
const WIRE: f64 = 1e-3;
/// Above this frequency a coil, and a choke, is a resistor: the losses of its core (Hz).
const LOSSY_COIL: f64 = 30e6;
const LOSSY_CHOKE: f64 = 1e6;
/// Ranges of the values: choke, coil (H), X capacitor, damping capacitor (F).
const CHOKES: [f64; 2] = [100e-6, 47e-3];
const COILS: [f64; 2] = [1e-6, 470e-6];
const XS: [f64; 2] = [100e-9, 47e-6];
const DAMPERS: [f64; 2] = [100e-9, 4.7e-3];

/// What real parts have beside their value.
#[derive(Clone, Copy, Debug)]
pub struct Stray {
    /// Series inductance of a capacitor of this value (H).
    pub esl: fn(f64) -> f64,
    /// Capacitance across a coil and across every winding of a choke (F).
    pub coil: f64,
    pub choke: f64,
}

/// From the line to the board: X capacitor, choke, coil in the wire, damping branch, Y capacitors.
/// A value of 0: without this part.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    /// Equal ones in a row; the values are those of each.
    pub stages: usize,
    pub x: f64,
    pub choke: f64,
    pub coil: f64,
    /// Damping capacitor and the resistor in series with it.
    pub cd: f64,
    pub rd: f64,
    /// From each line to the plane.
    pub y: f64,
    pub stray: Stray,
}

/// The port at one harmonic; all voltages against the ground plane, as peaks.
#[derive(Clone, Copy, Debug)]
pub struct Point {
    pub f: f64,
    /// Impedance of the board.
    pub z: [[Phasor; 2]; 2],
    /// Voltages with nothing connected.
    pub open: [Phasor; 2],
    /// Impedance of the network of the measurement, each line.
    pub net: Phasor,
    /// Where both lines have to stay (dBuV).
    pub target: f64,
}

/// The input of a converter.
#[derive(Clone, Debug)]
pub struct Port {
    pub points: Vec<Point>,
    /// Mean voltage and current.
    pub volts: f64,
    pub amps: f64,
    /// Input resistance the damping is for; infinite: the converter takes no current.
    pub r_in: f64,
    /// Capacitance between the lines of the board (F).
    pub c_in: f64,
}

/// What the user allows.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bounds {
    /// Y capacitor of each line; 0: none.
    pub y: f64,
    pub l_max: f64,
    pub x_max: f64,
}

/// Why there is no filter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Miss {
    /// The best one is still over its target: by so many dB, and at which frequency.
    Common(f64, f64),
    Differential(f64, f64),
    /// No damping capacitor is large enough.
    Damping,
}

fn real(r: f64) -> Phasor {
    Phasor::new(r, 0.0)
}

fn inv(a: Phasor) -> Phasor {
    let s = a.re * a.re + a.im * a.im;
    Phasor::new(a.re / s, -a.im / s)
}

fn inv2(m: Pair) -> Pair {
    let [[a, b], [c, d]] = m;
    let k = inv(a.times(d).minus(b.times(c)));
    let (b, c) = (b.scaled(-1.0), c.scaled(-1.0));
    [[d.times(k), b.times(k)], [c.times(k), a.times(k)]]
}

type Pair = [[Phasor; 2]; 2];

fn sum(a: Pair, b: Pair) -> Pair {
    [0, 1].map(|k: usize| [0, 1].map(|n: usize| a[k][n].plus(b[k][n])))
}

fn times(m: Pair, v: [Phasor; 2]) -> [Phasor; 2] {
    m.map(|m| m[0].times(v[0]).plus(m[1].times(v[1])))
}

/// `one` between the lines and `each` from every line to the plane.
fn shunt(one: Phasor, each: Phasor) -> Pair {
    let (own, other) = (one.plus(each), one.scaled(-1.0));
    [[own, other], [other, own]]
}

/// Level of a sine with this peak.
pub fn dbuv(v: Phasor) -> f64 {
    fs_emi::dbu_of_peak(v.size())
}

fn loud(v: [Phasor; 2]) -> f64 {
    fs_spec::fmax(dbuv(v[0]), dbuv(v[1]))
}

/// A capacitor with its series resistance and inductance.
fn cap(w: f64, c: f64, r: f64, l: f64) -> Phasor {
    Phasor::new(r, w * l - 1.0 / (w * c))
}

/// `z` with a capacitor and a resistor across it.
fn across(w: f64, z: Phasor, c: f64, r: f64) -> Phasor {
    inv(inv(z).plus(Phasor::new(1.0 / r, w * c)))
}

/// The two digits of `v` nobody has to round.
fn two_digits(v: f64) -> f64 {
    let e = log10(v).floor() as i32 - 1;
    let k = fs_libm::pow(10.0, f64::from(e.abs()));
    match e < 0 {
        true => (v * k).round() / k,
        false => (v / k).round() * k,
    }
}

impl Filter {
    /// Of one stage: admittance at the line, impedance in the wires, admittance at the board.
    fn stage(&self, w: f64) -> [Pair; 3] {
        let esl = self.stray.esl;
        let part = |c: f64, r: f64| match c > 0.0 {
            true => inv(cap(w, c, r, esl(c))),
            false => real(0.0),
        };
        let line = shunt(part(self.x, R_X), real(0.0));
        let board = shunt(part(self.cd, self.rd), part(self.y, R_Y));
        let mut z = [[real(WIRE), real(0.0)], [real(0.0), real(WIRE)]];
        if self.coil > 0.0 {
            let own = Phasor::new(R_COIL, w * self.coil);
            z[0][0] = across(w, own, self.stray.coil, loss(self.coil, LOSSY_COIL));
        }
        if self.choke > 0.0 {
            // what a winding is for equal and for opposite currents
            let of = |k: f64| {
                let own = Phasor::new(0.0, w * self.choke * k);
                let r = loss(self.choke, LOSSY_CHOKE);
                across(w, own, self.stray.choke, r)
            };
            let (cm, dm) = (of(2.0 - LEAK), of(LEAK));
            let (own, other) = (cm.plus(dm).scaled(0.5), cm.minus(dm).scaled(0.5));
            let own = own.plus(real(R_COIL));
            z = sum(z, [[own, other], [other, own]]);
        }
        [line, z, board]
    }

    /// The largest impedance the board sees between its lines, with its own capacitance `c` and a
    /// stiff supply in front (ohm), and where.
    fn seen(&self, c: f64) -> (f64, f64) {
        let both = |a: Phasor, b: Phasor| inv(inv(a).plus(inv(b)));
        let at = |k: u32| {
            let f = fs_libm::pow(10.0, 2.0 + f64::from(k) / 100.0);
            let w = 2.0 * PI * f;
            let wires = Phasor::new(2.0 * R_COIL, w * self.loop_l());
            let mut z = real(0.0);
            for k in 0..self.stages {
                if k > 0 {
                    z = both(z, cap(w, self.x, R_X, 0.0));
                }
                z = both(z.plus(wires), cap(w, self.cd, self.rd, 0.0));
            }
            (both(z, cap(w, c, 0.0, 0.0)).size(), f)
        };
        (0..=500).map(at).fold((0.0, 0.0), more)
    }

    /// Inductance of the way to the converter and back.
    pub fn loop_l(&self) -> f64 {
        self.coil + 2.0 * LEAK * self.choke
    }

    /// Energy in its parts (J): a measure of their size.
    fn energy(&self, volts: f64, amps: f64) -> f64 {
        let one = self.loop_l() * amps * amps + (self.x + self.cd) * volts * volts;
        0.5 * one * self.stages as f64
    }

    /// The cards of a subcircuit with the pins `in1 in2 out1 out2 pe`.
    pub fn cards(&self, name: &str) -> Vec<String> {
        let esl = self.stray.esl;
        let mut v = vec![format!(".subckt {name} in1 in2 out1 out2 pe")];
        let c = |n: &str, at: &str, c: f64, r: f64| {
            format!("{n} {at} {c:e} Rser={r:e} Lser={:e}", esl(c))
        };
        let l = |n: &str, at: &str, l: f64, stray: f64, f: f64| {
            let r = two_digits(loss(l, f));
            format!("{n} {at} {l:e} Rser={R_COIL:e} Cpar={stray:e} Rpar={r}")
        };
        if self.x > 0.0 {
            v.push(c("CX", "in1 in2", self.x, R_X));
        }
        let mut at = "in1";
        if self.choke > 0.0 {
            let to = if self.coil > 0.0 { "m1" } else { "out1" };
            let own = |n: &str, at: &str| l(n, at, self.choke, self.stray.choke, LOSSY_CHOKE);
            v.push(own("L1", &format!("in1 {to}")));
            v.push(own("L2", "in2 out2"));
            v.push(format!("K1 L1 L2 {}", 1.0 - LEAK));
            at = to;
        } else {
            v.push(format!("R2 in2 out2 {WIRE:e}"));
        }
        if self.coil > 0.0 {
            let at = format!("{at} out1");
            v.push(l("LD", &at, self.coil, self.stray.coil, LOSSY_COIL));
        } else if self.choke == 0.0 {
            v.push(format!("R1 in1 out1 {WIRE:e}"));
        }
        if self.cd > 0.0 {
            v.push(format!("CD out1 d1 {:e} Lser={:e}", self.cd, esl(self.cd)));
            v.push(format!("RD d1 out2 {}", self.rd));
        }
        if self.y > 0.0 {
            v.push(c("CY1", "out1 pe", self.y, R_Y));
            v.push(c("CY2", "out2 pe", self.y, R_Y));
        }
        v.push(".ends".into());
        v
    }
}

/// The larger of two (value, frequency).
fn more(m: (f64, f64), x: (f64, f64)) -> (f64, f64) {
    if x.0 > m.0 { x } else { m }
}

/// The resistor across a coil for the losses of its core.
fn loss(l: f64, f: f64) -> f64 {
    2.0 * PI * f * l
}

/// A damping branch at the input of a converter.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Damping {
    pub c: f64,
    pub r: f64,
    /// Largest impedance the converter sees (ohm), and where.
    pub peak: f64,
    pub f: f64,
}

/// The best damping branch with every capacitor, the smallest first, for a filter with the inductance
/// `l` and the capacitance `c` of the board. With `n = Cd / c` the resistor and the peak are from
/// R. W. Erickson, D. Maksimovic, "Fundamentals of Power Electronics", chapter on input filters.
fn dampings(l: f64, c: f64) -> impl Iterator<Item = Damping> {
    let r0 = sqrt(l / c);
    let from = fs_spec::fmax(c, DAMPERS[0]);
    let caps = Series::E6.values(from, DAMPERS[1]).into_iter();
    caps.map(move |cd| {
        let n = cd / c;
        let peak = r0 * sqrt(2.0 * (2.0 + n)) / n;
        let r = r0 * sqrt((2.0 + n) * (4.0 + 3.0 * n) / (2.0 * n * n * (4.0 + n)));
        let f = sqrt(2.0 / (2.0 + n)) / (2.0 * PI * sqrt(l * c));
        let r = two_digits(r);
        Damping { c: cd, r, peak, f }
    })
}

impl Port {
    /// Both lines at the network, at the harmonic `p`.
    fn lines(p: &Point, filter: Option<&Filter>) -> [Phasor; 2] {
        // a source and its impedance, on the way from the board to the line
        let (mut z, mut v) = (p.z, p.open);
        let mut load = |z: &mut Pair, y: Pair| {
            let own = inv2(*z);
            *z = inv2(sum(own, y));
            v = times(*z, times(own, v));
        };
        if let Some(filter) = filter {
            let [line, wires, board] = filter.stage(2.0 * PI * p.f);
            for _ in 0..filter.stages {
                load(&mut z, board);
                z = sum(z, wires);
                load(&mut z, line);
            }
        }
        load(&mut z, shunt(real(0.0), inv(p.net)));
        v
    }

    /// The louder line at every harmonic: (Hz, dBuV).
    pub fn levels(&self, filter: Option<&Filter>) -> Vec<(f64, f64)> {
        let loud = |p: &Point| (p.f, loud(Port::lines(p, filter)));
        self.points.iter().map(loud).collect()
    }

    /// The largest distance over the target (dB), and where. `level`: of the two lines.
    fn over(&self, filter: Option<&Filter>, level: fn([Phasor; 2]) -> f64) -> (f64, f64) {
        let all = (self.points.iter())
            .map(|p| (level(Port::lines(p, filter)) - p.target, p.f))
            .filter(|x| !x.0.is_nan());
        all.fold((f64::NEG_INFINITY, 0.0), more)
    }

    /// The louder line over the target (dB), and where.
    pub fn worst(&self, filter: Option<&Filter>) -> (f64, f64) {
        self.over(filter, loud)
    }

    /// The common mode over the target (dB), and where.
    fn common(&self, filter: &Filter) -> (f64, f64) {
        self.over(Some(filter), |v| dbuv(v[0].plus(v[1]).scaled(0.5)))
    }

    /// Gives the filter its smallest damping branch. The formula knows one stage; two are looked at.
    fn damped(&self, filter: &mut Filter) -> Option<Damping> {
        dampings(filter.loop_l(), self.c_in).find_map(|mut d| {
            (filter.cd, filter.rd) = (d.c, d.r);
            if filter.stages > 1 {
                (d.peak, d.f) = filter.seen(self.c_in);
            }
            (d.peak <= self.r_in / APART).then_some(d)
        })
    }

    /// One filter that keeps both lines at or below the target of every point.
    pub fn design(
        &self,
        bounds: &Bounds,
        stray: Stray,
        stages: usize,
    ) -> Result<(Filter, Option<Damping>), Miss> {
        // what the user allows is for all stages together
        let y = match stages {
            1 => bounds.y,
            n => (Series::E6.values(1e-12, bounds.y / n as f64).pop()).unwrap_or(0.0),
        };
        let list = |r: [f64; 2], max: f64| Series::E6.values(r[0], fs_spec::fmin(r[1], max));
        let parts = |x, choke, coil| Filter {
            stages,
            x,
            choke,
            coil,
            cd: 0.0,
            rd: 0.0,
            y,
            stray,
        };
        let mut best = (f64::INFINITY, 0.0);
        let mut choke = None;
        for l in [0.0].into_iter().chain(list(CHOKES, bounds.l_max)) {
            let over = self.common(&parts(1e-6, l, 1e-6));
            let over = (over.0 + SHARE_DB, over.1);
            if over.0 < best.0 {
                best = over;
            }
            if over.0 <= 0.0 {
                choke = Some(l);
                break;
            }
        }
        let (short, f) = best;
        let choke = choke.ok_or(Miss::Common(short, f))?;
        let mut all: Vec<(f64, Filter, Option<Damping>)> = Vec::new();
        for coil in [0.0].into_iter().chain(list(COILS, bounds.l_max)) {
            for x in list(XS, bounds.x_max) {
                let mut filter = parts(x, choke, coil);
                let l = filter.loop_l();
                let damping = match l > 0.0 {
                    true => self.damped(&mut filter),
                    false => None,
                };
                if damping.is_none() && l > 0.0 {
                    continue;
                }
                all.push((filter.energy(self.volts, self.amps), filter, damping));
            }
        }
        if all.is_empty() {
            return Err(Miss::Damping);
        }
        all.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut best = (f64::INFINITY, 0.0);
        for (_, filter, damping) in all {
            let over = self.worst(Some(&filter));
            if over.0 <= 0.0 {
                return Ok((filter, damping));
            }
            if over.0 < best.0 {
                best = over;
            }
        }
        let (short, f) = best;
        Err(Miss::Differential(short, f))
    }
}

#[cfg(test)]
#[path = "emifilter_tests.rs"]
mod tests;
