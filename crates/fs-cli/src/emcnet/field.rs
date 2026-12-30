//! Fields into wires and loops.
//!
//! # Plane wave onto a wire or trace over a plane ([`Line`])
//! The line equations with the field as a source, in the form of A. K. Agrawal, H. J. Price,
//! S. H. Gurbaxani, "Transient response of multiconductor transmission lines excited by a
//! nonuniform electromagnetic field", IEEE Trans. EMC 22, 1980: the electric field along the wire
//! (incident + reflected from the plane) stands in series with the line, the vertical field
//! between plane and wire in series with its two ends. The integral along the wire is taken at
//! Gauss points: pieces of ideal line between them, one source at each. The sources come out of
//! one pin `src`, whose voltage is the field strength E(t), through delay lines, so any waveform
//! and any analysis (`.ac`, `.hb`, `.tran`) can drive it.
//!
//! The line equations have no radiation loss. How far they are off was measured with a thin-wire
//! field solver; [`rule`] holds the result.
//!
//! # Magnetic field into a loop
//! `gen_hloop_sine`, `gen_hloop_pulse`: the voltage mu0 N A cos(angle) dH/dt, in series with
//! the loop. For a wave of 30 MHz and more into a loop: `fs_emi::radiate::Loop`.

use super::{Net, push};
use crate::pulses::{CWG_CC, CWG_LR, CWG_RM, CWG_RS1, cwg_current, num};
use fs_emi::analyze::eng_fmt;
use fs_emi::standards::{iec61000_4_8 as std8, iec61000_4_9 as std9};
use fs_libm::{acosh, cos, log, powi, sincos, sqrt};
use std::f64::consts::PI;

const C0: f64 = 299_792_458.0;
const MU0: f64 = 4e-7 * PI;
const ETA0: f64 = MU0 * C0;

// ---------------------------------------------------------------------------------------------
// the rule

/// Height / wavelength up to which the line equations hold without a warning, and at all.
const GOOD: f64 = 1.0 / 50.0;
const LAST: f64 = 1.0 / 10.0;
/// Largest error against the field solver in these two ranges (dB; 1 m wire, 10 to 300 mm high,
/// three pairs of loads, 16 waves). It can have either sign.
pub const ERROR_DB: [f64; 2] = [3.5, 7.0];

/// May the line equations be used for a wire at `height` (m) at frequency `f`? `Ok(None)`: yes;
/// `Ok(Some(text))`: with this warning; `Err`: no.
pub fn rule(height: f64, f: f64) -> Result<Option<String>, String> {
    let part = height * f / C0;
    let what = || {
        format!(
            "a wire {} above the plane at {}",
            eng_fmt(height, "m"),
            eng_fmt(f, "Hz")
        )
    };
    // the bound itself is allowed, also after rounding
    if part <= GOOD * (1.0 + 1e-9) {
        Ok(None)
    } else if part <= LAST * (1.0 + 1e-9) {
        Ok(Some(format!(
            "{}: higher than 1/50 of the wavelength, error up to {} dB either way (line \
             equations without radiation loss; below {} up to {} dB)",
            what(),
            ERROR_DB[1],
            eng_fmt(GOOD * C0 / height, "Hz"),
            ERROR_DB[0]
        )))
    } else {
        Err(format!(
            "{}: higher than 1/10 of the wavelength, the line equations do not hold there (up to \
             {}); use the cable estimate or a field solver",
            what(),
            eng_fmt(LAST * C0 / height, "Hz")
        ))
    }
}

// ---------------------------------------------------------------------------------------------
// plane wave onto a line

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Conductor {
    /// Round wire of this radius (m).
    Wire { radius: f64 },
    /// Flat trace of this width (m).
    Trace { width: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wave {
    /// Where it comes from: degrees from the direction eut1 -> ae1, and above the horizon.
    pub azimuth: f64,
    pub elevation: f64,
    /// Electric field in the plane of incidence ("vertical"), else horizontal.
    pub vertical: bool,
}

/// A straight wire or trace over a conducting plane, in air. Lengths in m.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Line {
    pub length: f64,
    pub height: f64,
    pub conductor: Conductor,
    pub wave: Wave,
}

/// Pins of [`Line::subckt`]: the two ends of the wire, the plane, the field strength (V = V/m).
pub const LINE_PINS: [&str; 4] = ["eut1", "ae1", "ref", "src"];

impl Line {
    /// Refuses what cannot be meant, by name.
    pub fn check(&self) -> Result<(), String> {
        let (name, thick) = match self.conductor {
            Conductor::Wire { radius } => ("radius", radius),
            Conductor::Trace { width } => ("width", width),
        };
        for (name, v, lo, hi) in [
            ("length", self.length, 1e-3, 20.0),
            ("height", self.height, 5e-5, 1.0),
            (name, thick, 1e-6, 0.1),
            ("azimuth", self.wave.azimuth, -360.0, 360.0),
            ("elevation", self.wave.elevation, 0.0, 90.0),
        ] {
            if !(lo..=hi).contains(&v) {
                return Err(format!(
                    "field onto a line: {name} = {v} is not in {lo} to {hi}"
                ));
            }
        }
        if self.length < 3.0 * self.height {
            return Err(format!(
                "field onto a line: length {} m is less than three times the height {} m, that is \
                 no line",
                self.length, self.height
            ));
        }
        match self.conductor {
            Conductor::Wire { radius } if radius > 0.5 * self.height => Err(format!(
                "field onto a line: radius {radius} m is more than half the height {} m",
                self.height
            )),
            _ => Ok(()),
        }
    }

    /// Characteristic impedance in air (ohm). Wire: exact. Trace: the usual approximations for a
    /// strip over a plane (Pozar, Microwave Engineering, section 3.8).
    pub fn z0(&self) -> f64 {
        match self.conductor {
            Conductor::Wire { radius } => ETA0 / (2.0 * PI) * acosh(self.height / radius),
            Conductor::Trace { width } => {
                let u = width / self.height;
                if u < 1.0 {
                    ETA0 / (2.0 * PI) * log(8.0 / u + u / 4.0)
                } else {
                    ETA0 / (u + 1.393 + 0.667 * log(u + 1.444))
                }
            }
        }
    }

    /// The subcircuit for frequencies up to `fmax` (its number of sources follows from it), and
    /// the warning of [`rule`] at `fmax`.
    pub fn subckt(&self, name: &str, fmax: f64) -> Result<(String, Option<String>), String> {
        self.check()?;
        if !(fmax.is_finite() && fmax > 0.0) {
            return Err(format!("field onto a line: highest frequency = {fmax} Hz"));
        }
        let warning = rule(self.height, fmax)?;
        let (l, h) = (self.length, self.height);
        let k = 2.0 * PI * fmax / C0;
        let ((se, ce), (sa, ca)) = (
            sincos(self.wave.elevation.to_radians()),
            sincos(self.wave.azimuth.to_radians()),
        );
        // field components along the wire and upwards, for 1 V/m
        let (vx, vz) = if self.wave.vertical {
            (-se * ca, ce)
        } else {
            (-sa, 0.0)
        };
        let some = |x: f64| x.abs() > 1e-9;
        // what the wave needs along the wire and from the wire's height to the plane
        let along = ce * ca * l / C0;
        let up = h * se / C0;
        let mut b = String::new();
        let pol = if self.wave.vertical {
            "vertical"
        } else {
            "horizontal"
        };
        push(
            &mut b,
            &format!(
                "* plane wave from azimuth {} (0: from the side of ae1), elevation {} degrees, {pol} polarisation",
                self.wave.azimuth, self.wave.elevation
            ),
        );
        push(
            &mut b,
            &format!(
                "* onto a wire {l} m long, {h} m above the plane ref, {} ohm, in air; good to {}",
                num(self.z0()),
                eng_fmt(fmax, "Hz")
            ),
        );
        push(
            &mut b,
            "* V(src) = field strength of the wave in V/m, without the reflection from the plane (that is inside).",
        );
        push(
            &mut b,
            "* Connect the loads from eut1 and ae1 to ref. Not included: the substrate of a board, the board's own",
        );
        push(&mut b, "* effect on the field, radiation loss.");
        if let Some(w) = &warning {
            push(&mut b, &format!("* WARNING: {w}"));
        }

        // field along the wire (node ex) and the integral of the vertical field (node ez), both
        // seen at x = 0 but for the delay along the wire
        push(&mut b, "Rsrc src ref 1g");
        push(&mut b, "Eb d0 ref src ref 1");
        if 2.0 * PI * fmax * up > 0.025 {
            // the wave passes the wire, two Gauss points of the riser, their mirror images, and the
            // mirror image of the wire
            let g = 1.0 / sqrt(3.0);
            for (i, d) in [1.0 - g, 2.0 * g, 1.0 - g].iter().enumerate() {
                push(
                    &mut b,
                    &delay(
                        &format!("Tu{i}"),
                        &format!("d{i}"),
                        &format!("d{}", i + 1),
                        50.0,
                        d * up,
                    ),
                );
            }
            push(&mut b, "Ru d3 ref 50");
            push(&mut b, &format!("Ex1 ex exm d0 ref {}", num(vx)));
            push(&mut b, &format!("Ex2 exm ref d3 ref {}", num(-vx)));
            push(&mut b, &format!("Ez1 ez ezm d1 ref {}", num(h * vz)));
            push(&mut b, &format!("Ez2 ezm ref d2 ref {}", num(h * vz)));
        } else {
            // so low that the difference of the two is the derivative (1 nH as the measure)
            const LD: f64 = 1e-9;
            push(&mut b, "Gd ref dd d0 ref 1");
            push(&mut b, &format!("Ld dd ref {} Rser=0", num(LD)));
            push(
                &mut b,
                &format!("Ex1 ex ref dd ref {}", num(vx * 2.0 * up / LD)),
            );
            push(&mut b, &format!("Ez1 ez ref d0 ref {}", num(2.0 * h * vz)));
        }

        // Gauss points along the wire, and the wave at each of them
        let points = if some(vx) {
            gauss(sources(0.5 * k * l * (1.0 + (ce * ca).abs())))
        } else {
            vec![]
        };
        let still = 2.0 * PI * fmax * along.abs() < 0.01;
        let n = points.len();
        // the wave meets the ae1 side first when it comes from there
        let first = |i: usize| if along > 0.0 { n - 1 - i } else { i };
        let (mut from, mut at) = ("ex".to_string(), 0.0);
        for i in 0..n {
            let j = first(i);
            let x = if along > 0.0 {
                1.0 - points[j].0
            } else {
                points[j].0
            };
            if !still {
                push(
                    &mut b,
                    &delay(
                        &format!("Tx{j}"),
                        &from,
                        &format!("x{j}"),
                        50.0,
                        (x - at) * along.abs(),
                    ),
                );
                (from, at) = (format!("x{j}"), x);
            }
        }
        if !still && n > 0 {
            push(&mut b, &format!("Rx {from} ref 50"));
        }
        let (mut z_left, mut z_right) = ("ez", "ez");
        if !still && some(vz) {
            push(&mut b, &delay("Tz", "ez", "ezd", 50.0, along.abs()));
            push(&mut b, "Rz ezd ref 50");
            *(if along > 0.0 {
                &mut z_left
            } else {
                &mut z_right
            }) = "ezd";
        }

        // the wire itself
        let z0 = self.z0();
        push(&mut b, &format!("Er1 a0 eut1 {z_left} ref 1"));
        let mut x0 = 0.0;
        for (i, &(x, w)) in points.iter().enumerate() {
            push(
                &mut b,
                &delay(
                    &format!("T{i}"),
                    &format!("a{i}"),
                    &format!("b{i}"),
                    z0,
                    (x - x0) * l / C0,
                ),
            );
            let node = if still {
                "ex".to_string()
            } else {
                format!("x{i}")
            };
            push(
                &mut b,
                &format!("Es{i} a{} b{i} {node} ref {}", i + 1, num(w * l)),
            );
            x0 = x;
        }
        push(
            &mut b,
            &delay(
                &format!("T{n}"),
                &format!("a{n}"),
                "end",
                z0,
                (1.0 - x0) * l / C0,
            ),
        );
        push(&mut b, &format!("Er2 ae1 end {z_right} ref -1"));
        Ok((
            format!(".subckt {name} {}\n{b}.ends {name}\n", LINE_PINS.join(" ")),
            warning,
        ))
    }
}

fn delay(name: &str, from: &str, to: &str, z: f64, td: f64) -> String {
    format!("{name} {from} ref {to} ref Z0={} Td={}", num(z), num(td))
}

/// Number of Gauss points for a source whose phase turns by +-`phi` along the wire: the smallest
/// with an error of the integral below 1e-4 (remainder of Gauss's rule for e^(j phi u)).
fn sources(phi: f64) -> usize {
    let mut n = 1;
    loop {
        // phi^(2n) 2^(2n+1) (n!)^4 / ((2n+1) ((2n)!)^3), by its factors
        let mut r = 2.0 / (2 * n + 1) as f64;
        for i in 1..=n {
            let (i, two) = (i as f64, (2 * i) as f64);
            r *= 4.0 * phi * phi * powi(i, 4) / powi(two * (two - 1.0), 3);
        }
        if r < 1e-4 || n == 200 {
            return n;
        }
        n += 1;
    }
}

/// Points and weights of Gauss's rule on 0..1, rising (Newton's method on the Legendre
/// polynomial).
fn gauss(n: usize) -> Vec<(f64, f64)> {
    (0..n)
        .map(|i| {
            let mut x = -cos(PI * (i as f64 + 0.75) / (n as f64 + 0.5));
            let mut slope = 1.0;
            for _ in 0..20 {
                let (mut p, mut q) = (1.0, 0.0);
                for j in 0..n {
                    let j = j as f64;
                    (p, q) = (((2.0 * j + 1.0) * x * p - j * q) / (j + 1.0), p);
                }
                slope = n as f64 * (x * p - q) / (x * x - 1.0);
                let d = p / slope;
                x -= d;
                if d.abs() < 1e-15 {
                    break;
                }
            }
            (0.5 * (1.0 + x), 1.0 / ((1.0 - x * x) * slope * slope))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// magnetic field into a loop

/// Length told for the continuous field: ten periods of 50 Hz.
const SINE_LENGTH: f64 = 0.2;

pub(super) fn nets(out: &mut Vec<Net>) {
    let head = |level: &str| {
        let mut b = String::new();
        for l in [
            "* p, n in series with the loop. The caller must give loop_area (m2; over a plane: length x height).",
            "* turns = number of turns, angle = degrees between the field and the axis of the loop (0 = most voltage).",
            level,
            "* The field is that of the empty coil. The inductance of the loop is not in here.",
        ] {
            push(&mut b, l);
        }
        push(
            &mut b,
            &format!(
                ".param flux={{{:e}*turns*loop_area*cos(angle*{:e})}}",
                MU0,
                PI / 180.0
            ),
        );
        b
    };

    let mut b = head(
        "* level = field strength in A/m rms, a sine of `freq` Hz that begins at t0 and goes on.",
    );
    push(
        &mut b,
        &format!(
            "Vu p n SINE(0 {{flux*level*{:e}*freq}} {{freq}} {{t0}})",
            2.0 * PI * sqrt(2.0)
        ),
    );
    let mut sine = Net::generator(
        "gen_hloop_sine",
        std8::STANDARD,
        "magnetic field of the mains into a loop: series voltage, level in A/m rms; needs loop_area",
        &[],
        b,
        SINE_LENGTH,
    );
    sine.params = "level=0 t0=0 turns=1 angle=0 freq=50";
    out.push(sine);

    // the current of the shorted surge generator is the shape of the field, so the voltage of its
    // inductor is the derivative
    let mut b = head(
        "* level = peak field strength in A/m, shape 8/20 us (short-circuit current of the surge generator).",
    );
    let i = |t: f64| cwg_current(t, false);
    let peak = crate::pulses::grid_peak(&i, 100e-6, 20_000);
    push(&mut b, "Vu s n PWL(0 0 {t0} 0 +1n 1)");
    push(&mut b, &format!("Cc s a {}", num(CWG_CC)));
    push(&mut b, &format!("Rs1 a n {}", num(CWG_RS1)));
    push(&mut b, &format!("Rm a m {}", num(CWG_RM)));
    push(&mut b, &format!("Lr m n {} Rser=0", num(CWG_LR)));
    push(
        &mut b,
        &format!("Eu p n m n {{flux*level*{}}}", num(1.0 / (peak * CWG_LR))),
    );
    let mut pulse = Net::generator(
        "gen_hloop_pulse",
        std9::STANDARD,
        "magnetic field pulse 8/20 us into a loop: series voltage, level in A/m peak; needs loop_area",
        &[],
        b,
        crate::pulses::generators::over(&i, 2e-3),
    );
    pulse.params = "level=0 t0=0 turns=1 angle=0";
    out.push(pulse.rising_in(std9::WAVE.0));
}

// ---------------------------------------------------------------------------------------------
// command line

/// `fastspice networks field ...`: the options into a [`Line`], its text to a file or stdout.
pub(super) fn command(args: &[&str], out: &mut String, err: &mut String) -> i32 {
    match text(args) {
        Ok((path, text, warning)) => {
            if let Some(w) = warning {
                err.push_str(&format!("WARNING: {w}\n"));
            }
            if path == "-" {
                out.push_str(&text);
                return 0;
            }
            if let Err(e) = std::fs::write(&path, text) {
                err.push_str(&format!("fastspice networks: {path}: {e}\n"));
                return 4;
            }
            out.push_str(&format!("{path}\n"));
            0
        }
        Err(m) => super::usage_err(err, &format!("field: {m}")),
    }
}

/// Options with a value: name, needed.
const OPTIONS: [(&str, bool); 8] = [
    ("--length", true),
    ("--height", true),
    ("--radius", false),
    ("--width", false),
    ("--fmax", true),
    ("--azimuth", true),
    ("--elevation", true),
    ("--pol", true),
];

fn text(args: &[&str]) -> Result<(String, String, Option<String>), String> {
    let mut path = "field_line.lib".to_string();
    let mut given: [Option<&str>; OPTIONS.len()] = [None; OPTIONS.len()];
    let mut it = args.iter();
    while let Some(&a) = it.next() {
        let mut value = || {
            it.next()
                .copied()
                .ok_or_else(|| format!("{a} needs a value"))
        };
        if a == "-o" || a == "--out" {
            path = value()?.to_string();
        } else if let Some(i) = OPTIONS.iter().position(|o| o.0 == a) {
            given[i] = Some(value()?);
        } else {
            return Err(format!("unexpected argument {a:?}"));
        }
    }
    for (o, g) in OPTIONS.iter().zip(&given) {
        if o.1 && g.is_none() {
            return Err(format!("{} is missing", o.0));
        }
    }
    let number = |i: usize| -> Result<Option<f64>, String> {
        given[i]
            .map(|s| {
                crate::study_file::number_text(s)
                    .ok_or_else(|| format!("{}: {s:?} is not a number", OPTIONS[i].0))
            })
            .transpose()
    };
    let need = |i: usize| number(i).map(|v| v.unwrap_or(f64::NAN));
    let conductor = match (number(2)?, number(3)?) {
        (Some(radius), None) => Conductor::Wire { radius },
        (None, Some(width)) => Conductor::Trace { width },
        _ => return Err("give either --radius (wire) or --width (trace)".into()),
    };
    let line = Line {
        length: need(0)?,
        height: need(1)?,
        conductor,
        wave: Wave {
            azimuth: need(5)?,
            elevation: need(6)?,
            vertical: match given[7] {
                Some("v") => true,
                Some("h") => false,
                _ => return Err("--pol is v or h".into()),
            },
        },
    };
    let (sub, warning) = line.subckt("field_line", need(4)?)?;
    let head = format!(
        "* fastspice EMC networks: field_line, a plane wave onto a wire over a plane\n\
         * use: .lib {path}  +  X1 {} field_line  +  a source from src to ref, 1 V = 1 V/m\n",
        LINE_PINS.join(" ")
    );
    Ok((path, head + &sub, warning))
}
