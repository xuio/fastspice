//! Outputs.
//!
//! - [`modtrap`]: modified-trap smoothing (port of meas.py `modified_trap`), batch and streaming;
//! - [`meas`]: `.meas` (the reference converter's semantics, on in-memory doubles);
//! - [`log`]: LTspice 17 `.log` text incl. `.step` tabulation, plus a parser (ltlog.py port);
//! - [`raw`]: LTspice binary `.raw` (float32 values + double axis by default, D17), writer
//!   (batch and streaming [`fs_ir::output::RowSink`]) and reader;
//! - [`rows`]: row-major in-memory rows (the CLI's sink; smoothed in place, streamed to `.raw`);
//! - [`fmt`], [`si`]: C `%g`/`%e` formatting and SPICE number parsing;
//! - [`four`]: LTspice `.four` (Fourier analysis printed into the `.log`);
//! - [`post`]: the output pipeline the CLI runs per job (smoothing, `.meas` per step, files).
#![forbid(unsafe_code)]

pub mod fmt;
pub mod four;
pub mod fra;
pub mod fsrs;
pub mod log;
pub mod meas;
pub mod modtrap;
pub mod plot;
pub mod post;
pub mod raw;
pub mod rawstream;
pub mod rawstream_read;
pub mod rows;
pub mod si;
mod tmpfile;

pub use plot::{AnalysisKind, C64, Column, Plot};
