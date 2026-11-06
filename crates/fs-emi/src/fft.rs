//! FFT and linear resampling: the shared primitives of fs-dsp, re-exported under
//! their former fs-emi paths. `fft_in_place` uses fs-dsp's cached plans and is bit-identical
//! to the reference loop this module had before (fs-dsp's tests).

pub use fs_dsp::fft::{fft_in_place, next_pow2};
pub use fs_dsp::spectrum::resample;
