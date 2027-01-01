//! `fastspice emc PLAN.toml`: EMC tests of a board deck. A plan names the ports of the
//! board, the tests and what must not happen; the program puts the test networks into a copy of
//! the deck, runs it at every level and says what passes.
//!
//! - [`plan`] reads the file, [`preset`] adds the tests of a product standard, [`tests`] has the kinds of tests, each gives its circuits;
//! - [`deck`] makes the deck of a test, [`judge`] reads and judges the waveforms;
//! - [`tone`] is the settled state under a continuous tone, [`sample`] what an ADC reads of it;
//! - [`run`] does the runs with their journal, [`report`] and [`html`] show the result,
//!   [`spectrum`] draws that of an emission test;
//! - [`measured`] puts a measurement of the laboratory beside it, [`labfile`] reads its file;
//! - [`explain`] says where an emission peak comes from, with the circuit of [`network`], and
//!   [`cause`] why an immunity test fails, with parts held back by [`hold`];
//! - [`filter`] works out an EMI filter for a port and runs the test with it;
//! - [`ideal`] says which parts are too ideal for the result, with the same circuit.

pub mod boards;
mod cause;
pub mod cmd;
pub mod deck;
pub mod explain;
pub mod filter;
pub mod finer;
pub mod fit;
pub(crate) mod hold;
pub mod html;
pub mod ideal;
pub mod judge;
pub mod labfile;
pub mod measured;
pub(crate) mod network;
mod peaks;
pub mod plan;
pub mod preset;
pub(crate) mod progress;
pub mod report;
pub mod run;
mod sample;
pub mod spectrum;
pub mod tests;
pub mod tone;
mod way;
