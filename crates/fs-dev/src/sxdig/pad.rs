//! The analog side of a bridge between a digital net and an analog node: a current into the bridge
//! that depends on the voltage of the node.

use fs_ir::{Instance, UnknownId};

use crate::api::CellId;
use crate::params;

/// Slope that the matrix gets where the current does not depend on the voltage (the current itself
/// is exact).
const FLAT: f64 = 1e-9;
/// Thermal voltage of the clamps, 300.15 K.
const VT: f64 = 0.025_865;

/// One output transistor: a resistor up to the knee, then a constant current, a parabola between.
struct Stage {
    /// Voltage at which its current is 0; +1: it takes current above it, -1: it gives below it.
    at: f64,
    sign: f64,
    g: f64,
    knee: f64,
    smooth: f64,
}

impl Stage {
    fn current(&self, v: f64) -> [f64; 2] {
        let (u, w) = (self.sign * (v - self.at), self.smooth);
        let past = u - (self.knee - w);
        let [i, g] = if past <= 0.0 {
            [self.g * u, self.g]
        } else if past >= 2.0 * w {
            [self.g * self.knee, 0.0]
        } else {
            let bend = past * past / (4.0 * w);
            [self.g * (u - bend), self.g * (1.0 - past / (2.0 * w))]
        };
        [self.sign * i, g]
    }
}

enum Shape {
    /// The digital side drives: the stages for 0 and 1, seconds from 0 to 1 and from 1 to 0.
    Drives { stages: [Stage; 2], time: [f64; 2] },
    /// The digital side reads: a line, current at 0 V and slope; clamps below and above two
    /// voltages, their resistance and the voltage from which on they are resistors.
    Reads {
        line: [f64; 2],
        clamp: [f64; 2],
        res: f64,
        bias: f64,
    },
}

pub struct Pad {
    /// The part it belongs to, the signal that drives it.
    pub part: u32,
    pub sig: u32,
    /// The node and the one that its voltage counts from; their cells: diagonal, then across.
    pub at: [UnknownId; 2],
    pub cells: [CellId; 4],
    pub rhs: [CellId; 2],
    shape: Shape,
}

impl Pad {
    pub fn new(
        i: &Instance,
        part: u32,
        sig: Option<u32>,
        at: [UnknownId; 2],
        cells: [CellId; 4],
        rhs: [CellId; 2],
    ) -> Pad {
        let num = |k: &str| params::num(&i.params, k).unwrap_or(0.0);
        let shape = if sig.is_some() {
            // behind a pull resistor alone: a resistor
            let weak = num("weak") == 1.0;
            let stage = |at: &str, sign: f64, g: &str, knee: &str| Stage {
                at: num(at),
                sign,
                g: num(if weak { "g_resistive" } else { g }),
                knee: if weak {
                    f64::INFINITY
                } else {
                    sign * (num(knee) - num(at))
                },
                smooth: num("v_smooth"),
            };
            Shape::Drives {
                stages: [
                    stage("out_low", 1.0, "g_pulldown", "knee_low"),
                    stage("out_high", -1.0, "g_pullup", "knee_high"),
                ],
                time: [num("t_rise"), num("t_fall")],
            }
        } else {
            let (lo, sink) = (num("out_low"), num("sink"));
            let slope = (num("source") - sink) / (num("out_high") - lo);
            Shape::Reads {
                line: [sink - slope * lo, slope],
                clamp: [num("clamp_low"), num("clamp_high")],
                res: num("clamp_res"),
                bias: num("clamp_bias"),
            }
        };
        Pad {
            part,
            sig: sig.unwrap_or(u32::MAX),
            at,
            cells,
            rhs,
            shape,
        }
    }

    /// Where between 0 and 1 the output is at time `t`, on its way since `t0` from `from` to the
    /// level of the state `v`; and when it arrives.
    pub fn way(&self, [t0, from]: [f64; 2], v: u8, t: f64) -> (f64, f64) {
        let Shape::Drives { time, .. } = &self.shape else {
            return (0.0, t0);
        };
        let to = [0.0, 1.0, 0.5][v as usize];
        let whole = time[usize::from(to < from)];
        let end = t0 + (to - from).abs() * whole;
        if t >= end {
            return (to, end);
        }
        (from + (to - from).signum() * (t - t0) / whole, end)
    }

    /// Current into the bridge and its slope.
    pub fn current(&self, v: f64, way: f64) -> [f64; 2] {
        let [i, g] = match &self.shape {
            Shape::Drives { stages, .. } => {
                let [a, b] = stages.each_ref().map(|s| s.current(v));
                [0, 1].map(|k| (1.0 - way) * a[k] + way * b[k])
            }
            Shape::Reads {
                line,
                clamp,
                res,
                bias,
            } => {
                let (mut i, mut g) = (line[0] + line[1] * v, line[1]);
                for (sign, at) in [(-1.0, clamp[0]), (1.0, clamp[1])] {
                    // a diode whose slope at `bias` is that of the resistor above it
                    let u = sign * (v - at);
                    let slope = fs_libm::exp(fs_spec::fmin(u - bias, 0.0) / VT) / res;
                    i += sign * (VT * slope + fs_spec::fmax(u - bias, 0.0) / res);
                    g += slope;
                }
                [i, g]
            }
        };
        [i, fs_spec::fmax(g, FLAT)]
    }
}
