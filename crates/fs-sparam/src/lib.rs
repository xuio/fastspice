//! fs-sparam: network parameters of N-ports.
//!
//! * [`NPort`]: the data type (frequencies, one real reference resistance per port, S; optional
//!   noise). S is the stored form because it exists for every network with resistive
//!   terminations; Z, Y and H are always computed from it ([`convert`]).
//! * [`convert`]: Z, Y, H from S and back, input impedances, change of the reference resistance.
//! * [`twoport`]: stability factors, gains, VSWR, group delay.
//! * [`circles`]: stability and noise circles.
//! * [`noise`]: noise figure and noise parameters from the noise wave correlation matrix.
//! * [`mixed`]: differential/common mode; [`deembed`]: removal of fixtures;
//!   [`embed`]: the opposite, and chains of two-ports.
//! * [`impedance`]: supply impedance against a target, resonance peaks, parts in two-port files.
//! * [`part`]: value, ESR, ESL and resonance of the part in a file.
//! * [`check`]: passivity, reciprocity and causality indicators for measured or foreign files.
//! * [`line`]: the exact network of a uniform line; [`delay`]: its time-domain model, delays taken
//!   out and the rest rational.
//! * [`block`]: the data as a function of the frequency, for the circuit element.
//! * [`low_end`]: S at 0 Hz when the file has no row there.
//! * [`below`]: S between 0 Hz and the first point.
//! * [`memo`]: results of fits, shared by the threads of a process.
//! * [`stored`]: fitted models as bytes (`.fsmodel`), and the hook of the model cache.
//! * [`tdr`]: the impedance along a line, from the reflection of a step.
//! * [`touchstone`]: reader and writer for `.sNp` / `.ts` files.
//! * [`model`]: a passive pole-residue model for time-domain simulation, with a report; built on
//!   [`rational`] (fit of any functions of frequency with common poles), [`passive`] (check and
//!   correction) and [`linalg`] (QR, eigenvalues, dual quadratic program).
//! * [`spice`]: such a model as a subcircuit of R, C, E and G for other programs.
//!
//! The crate has no file access (bytes in, bytes out) and one code path for all platforms:
//! transcendentals and fma come from fs-libm, the complex arithmetic is fs-lu's [`C64`], and every
//! sum runs in the written order, so results are the same bits everywhere.
//!
//! **Waves.** Power waves with a real reference resistance `R_i > 0` per port, port current `I_i`
//! into the network: `a_i = (V_i + R_i I_i) / (2 sqrt(R_i))`, `b_i = (V_i - R_i I_i) / (2 sqrt(R_i))`,
//! `b = S a` (K. Kurokawa, "Power Waves and the Scattering Matrix", IEEE Trans. MTT-13, 1965,
//! p. 194; the same definition as in the Touchstone 2.1 specification, "Option Line").
//!
//! **What does not exist is NaN.** A matrix that does not exist at a frequency (Z of a series
//! resistor, Y of a shunt one) is NaN there, never a large number; the rules are written at each
//! function.

// `!(x > limit)` is written on purpose where NaN has to take the same branch as a failed limit
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod below;
pub mod block;
mod change;
pub mod check;
pub mod circles;
pub mod convert;
pub mod deembed;
pub mod delay;
pub mod dense;
pub mod embed;
#[doc(hidden)]
pub mod fuzz;
pub mod impedance;
pub mod joint;
pub mod linalg;
pub mod line;
mod loads;
pub mod low_end;
pub mod memo;
pub mod mixed;
pub mod model;
pub mod noise;
mod nport;
pub mod ohms;
pub mod packed;
pub mod part;
pub mod passive;
mod planes;
mod ports;
mod proof;
pub mod rational;
pub mod small;
pub mod spice;
mod split;
pub mod stored;
pub mod tdr;
pub mod touchstone;
pub mod twoport;
pub mod work;

pub use fs_lu::C64;
pub use nport::{Mode, NPort, NoisePoint};

/// An error of this crate: a message for the user and, for files, the line it refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    /// 1-based line of the file; 0 = no particular line.
    pub line: usize,
    pub msg: String,
}

impl Error {
    pub(crate) fn new(msg: impl Into<String>) -> Error {
        Error::at(0, msg)
    }
    pub(crate) fn at(line: usize, msg: impl Into<String>) -> Error {
        Error {
            line,
            msg: msg.into(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.line > 0 {
            write!(f, "line {}: ", self.line)?;
        }
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Error {}

#[cfg(test)]
mod low_end_tests;
#[cfg(test)]
mod model_tests;
#[cfg(test)]
mod passive_tests;
#[cfg(test)]
mod stability_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tools_tests;
