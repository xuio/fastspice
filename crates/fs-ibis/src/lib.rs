//! fs-ibis: IBIS buffer models (I/O Buffer Information Specification, .ibs and .pkg files).
//!
//! * [`Ibis`]: the reader. [`Ibis::read`] makes an index of the keyword lines only; a model, a
//!   component or a package matrix is parsed when it is asked for, so one model of a 60 MB file
//!   costs little. Bytes in, no file access.
//! * [`IbisPart`]: **the interface to the engine**: everything one buffer needs for one corner (I/V
//!   tables, switching tables, capacitances, supplies, thresholds, submodels), made by
//!   [`Ibis::part`].
//! * [`ktab`]: extraction of the switching functions `ku(t)`, `kd(t)` from the waveforms.
//! * [`edges`]: the rule for edges that start before the last one has ended.
//! * [`supply`]: the supply current that the tables do not explain.
//! * [`element`]: the part as the engine evaluates it, and as a list of numbers.
//! * [`package`]: the coupled package of several pins as elements.
//! * [`replay`]: simulation of a waveform fixture, the self-test of an extraction.
//! * [`check`]: everything in a file that contradicts itself, with numbers and line; data are
//!   never changed.
//! * [`selfmade`]: a writer for test files and reference drivers with known behaviour.
//!
//! **Model.** With `v` the voltage of the die pad and currents counted into the component:
//!
//! ```text
//! I(v,t) = ku(t) Ipu(v - Vpu) + kd(t) Ipd(v - Vpd) + Ipc(v - Vpc) + Igc(v - Vgc)
//! C_comp dv/dt + I(v,t) + I_load = 0
//! ```
//!
//! Sources: the four tables, their supplies and signs: IBIS 8.0, sections "Pulldown, Pullup, GND
//! Clamp, POWER Clamp" and "Voltage Range"; two switching coefficients solved from two waveforms:
//! P. F. Tehrani, Y. Chen, J. Fang, "Extraction of transient behavioral model of digital I/O
//! buffers from IBIS", ECTC 1996; with C_comp in closed form: A. Muranyi, IBIS Summit, June 2003.
//!
//! **Same bits everywhere.** Only `+ - * /` and `sqrt` on f64, no fused operations, tables and
//! waveforms in the order of the file, ties to the first.

// `!(x > 0.0)` is written on purpose: a missing value (NaN) must fail the test
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod check;
mod data;
pub mod edges;
pub mod element;
#[doc(hidden)]
pub mod fuzz;
mod index;
mod keyword;
pub mod ktab;
mod num;
pub mod package;
mod parse;
mod part;
mod pwl;
pub mod replay;
pub mod select;
pub mod selfmade;
pub mod supply;

pub use data::*;
pub use index::{Header, Ibis, Limits, Named};
pub use keyword::Class;
pub use num::{Number, number};
pub use part::{
    BusHold, CComp, Composite, Hysteresis, IbisPart, PartOptions, Polarity, PulsedClamp,
    StaticClamp, Supplies, Terminator, Thresholds, Triggered,
};
pub use pwl::Pwl;

/// An error of this crate: a message for the user and the line of the file it refers to.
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

/// How serious a [`Note`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// An assumption or a fact the user should know.
    Notice,
    /// The file contradicts itself or a result may be wrong by the amount stated.
    Warning,
    /// The model cannot be used.
    Error,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Notice => "notice",
            Level::Warning => "warning",
            Level::Error => "error",
        }
    }
}

/// Something the reader, the extraction or the checks found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    pub level: Level,
    /// A stable short name, e.g. `iv-end-slope`.
    pub code: &'static str,
    /// 1-based line of the file; 0 = no particular line.
    pub line: usize,
    /// What it is about, e.g. `model DQ_40` (empty: the file).
    pub subject: String,
    pub msg: String,
}

pub(crate) fn fmax(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

pub(crate) fn fmin(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

#[cfg(test)]
mod tests;
