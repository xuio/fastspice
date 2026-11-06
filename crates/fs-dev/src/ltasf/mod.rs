//! LTspice analog special-function A-devices VARISTOR, SAMPLEHOLD, MODULATOR and DAC5
//! (probes
//! `tests/decks/front/fe2/adev1/`).
//!
//! One [`crate::api::DeviceKind`] per type; each claims `InstKind::LtADevice` instances of its
//! TYPE and is registered before [`crate::ltadev::LtADevice`] (first match wins). State lives in
//! the core's state vectors (trial state in `s0`, committed state `hist[0]`), so rejected steps
//! never commit. The scalar code is the spec for T0 and T1 alike (declared shared):
//! no tier-specific path.

pub mod common;
pub mod dac5;
pub mod modulator;
pub mod samplehold;
pub mod varistor;

pub use dac5::Dac5;
pub use modulator::Modulator;
pub use samplehold::SampleHold;
pub use varistor::Varistor;

#[cfg(test)]
mod tests;
