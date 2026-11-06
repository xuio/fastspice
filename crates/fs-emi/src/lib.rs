//! fs-emi: an emulated CISPR 16-1-1 EMI receiver (bands A-D, PEAK / QP / AVG detectors), the
//! CISPR 32 / EN 55032 conducted mains-port limits (Class A / B, QP + AVG), the final-measurement
//! table with a receiver-style re-tune of each final point, and the time-step resolution check
//! Pure post-processing of transient waveforms: it never changes a simulation.
//! Used by `fastspice emi` (native and wasm32). Port of the web view's TypeScript receiver
//! (web/playground/src/viewer/fft.ts, emc.ts), with the same operation order; transcendentals
//! come from fs-libm, so the readings are the same bits on every platform.

pub mod analyze;
pub mod fft;
pub mod limits;
pub mod rx;

pub use analyze::{Detectors, Measurement, Options, Verdict, cm_dm, measure};
pub use limits::{FinalRow, LimitClass, dbu_of_peak, final_table, limit_at};
pub use rx::{BAND_A, BAND_B, BAND_C, BAND_D, Band, Receiver};

#[cfg(test)]
mod tests;
