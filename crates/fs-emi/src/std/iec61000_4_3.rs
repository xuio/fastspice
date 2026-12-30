//! IEC 61000-4-3:2020 (ed. 4.0), radiated RF field: levels, range, modulation.

pub const STANDARD: &str = "IEC 61000-4-3:2020";
/// Test levels: (number, V/m rms, unmodulated).
pub const LEVELS: &[(u64, f64)] = &[(1, 1.0), (2, 3.0), (3, 10.0), (4, 30.0)];
/// Frequency range (Hz) and largest step as a share of the frequency. The upper end is our own
/// choice: the text leaves the ranges above 80 MHz to the product standard (5.2).
pub const RANGE: (f64, f64, f64) = (80e6, 1e9, 0.01);
/// Amplitude modulation: depth and frequency (Hz).
pub const AM_DEPTH: f64 = 0.8;
pub const AM_FREQ: f64 = 1e3;
/// Shortest time at one frequency, s.
pub const DWELL: f64 = 0.5;
