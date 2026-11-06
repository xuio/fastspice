//! fs-dsp: shared spectral primitives for post-processing transient waveforms.
//!
//! Used by fs-emi (the EMI receiver), the CLI (`fastspice fft`, `fastspice emi`) and the wasm
//! build (the web view's FFT), and meant as the base of later analysis stages. Pure functions of
//! their inputs: transcendentals come from fs-libm, so results are the same bits on every
//! platform; the caches only hold tables computed from their key, so a hit never changes a
//! result.
//!
//! API (stable):
//! - [`fft::fft_in_place`] / [`fft::plan`] / [`fft::FftPlan`]: radix-2 complex FFT with cached,
//!   thread-shared plans, bit-identical to [`fft::fft_reference`] (the loop fs-emi used before);
//! - [`spectrum::rfft`]: real-input FFT (bins 0..=n/2) via one half-length complex FFT;
//! - [`spectrum::Window`], [`spectrum::window`]: rect / hann / hamming / blackman, cached tables;
//! - [`spectrum::resample`] / [`spectrum::resample_into`]: linear resampling to a uniform grid;
//! - [`spectrum::spectrum`]: one-sided amplitude spectrum (the web view's FFT definition);
//! - [`fft::next_pow2`], [`spectrum::db`]: helpers.

mod cache;
pub mod fft;
pub mod spectrum;

pub use fft::{FftPlan, fft_in_place, next_pow2, plan};
pub use spectrum::{Spectrum, Window, db, resample, resample_into, rfft, spectrum, window};

#[cfg(test)]
mod tests;
