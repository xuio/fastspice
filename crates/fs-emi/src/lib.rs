//! fs-emi: an emulated CISPR 16-1-1 EMI receiver (bands A-D, PEAK / QP / AVG detectors), the
//! CISPR 32 / EN 55032 conducted mains-port limits (Class A / B, QP + AVG), the final-measurement
//! table with a receiver-style re-tune of each final point, and the time-step resolution check
//! Pure post-processing of transient waveforms: it never changes a simulation.
//! Used by `fastspice emi` (native and wasm32). Port of the web view's TypeScript receiver
//! (web/playground/src/viewer/fft.ts, emc.ts), with the same operation order; transcendentals
//! come from fs-libm, so the readings are the same bits on every platform.
//!
//! [`detect`]: a quasi-peak detector that meets the pulse response of the standard in all bands and
//! the two average detectors with a meter; [`BAND_E`]. `fastspice emi` keeps the detectors it had.
//! [`radiate`]: estimate of the field of a board with a cable or a loop, and of the voltage a field
//! puts into them. [`standards`]: single numbers of standards.

pub mod alone;
pub mod analyze;
pub mod detect;
pub mod fft;
pub mod judge;
pub mod limits;
pub mod radiate;
pub mod rare;
pub mod record;
pub mod rx;
// the folder is `std`; the module is not, `std` is the standard library's name
#[path = "std/mod.rs"]
pub mod standards;
pub mod swell;

pub use analyze::{Detectors, Measurement, Options, Verdict, cm_dm, measure};
pub use limits::{FinalRow, LimitClass, dbu_of_peak, final_table, limit_at};
pub use rx::{BAND_A, BAND_B, BAND_C, BAND_D, BAND_E, Band, QpModel, Receiver};

#[cfg(test)]
mod detect_tests;
#[cfg(test)]
mod judge_tests;
#[cfg(test)]
mod radiate_tests;
#[cfg(test)]
mod rare_tests;
#[cfg(test)]
mod tests;
