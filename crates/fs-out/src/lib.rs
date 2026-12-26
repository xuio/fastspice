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

/// The product (release) version written into `.raw` headers and the default `.log` program line
/// It is NOT this crate's `CARGO_PKG_VERSION`: a release may bump only the user-facing
/// crates (fs-cli, fs-py). Bump it with fs-cli/fs-py; the fs-cli and fs-py tests
/// `product_version_matches_crate` fail when they disagree.
pub const PRODUCT_VERSION: &str = "1.0.4";

/// `a == b` for `&str` in const context: fs-cli and fs-py assert at compile time that their
/// `CARGO_PKG_VERSION` equals [`PRODUCT_VERSION`] (a release bump that misses one does not build).
pub const fn same_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}
