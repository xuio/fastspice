//! IEC 61000-4-18:2019 (ed. 2.0), damped oscillatory wave: our own formula, which
//! meets the figures of the standard.

pub const STANDARD: &str = "IEC 61000-4-18:2019";
/// Slow (100 kHz, 1 MHz) and fast (3, 10, 30 MHz) waves.
pub const FREQ: [f64; 5] = [100e3, 1e6, 3e6, 10e6, 30e6];
/// 10-90 % rise time of the first peak: slow, fast.
pub const RISE: (f64, f64) = (75e-9, 5e-9);
/// Output impedance: slow, fast.
pub const IMPEDANCE: (f64, f64) = (200.0, 50.0);
/// The fifth peak is above, the tenth below this part of the first.
pub const DECAY: f64 = 0.5;

/// Coupling capacitor per line (F): slow, fast.
pub const COUPLING: (f64, f64) = (0.5e-6, 33e-9);
/// Most inductance of the decoupling on the mains (H), both waves (6.3.2, 6.3.3).
pub const LDEC: f64 = 1.5e-3;
/// (level, V): slow wave between lines, slow wave to ground (Table 2, no level 4); fast wave, to
/// ground only (Table 3).
pub const LINE_LEVELS: &[(u64, f64)] = &[(1, 250.0), (2, 500.0), (3, 1e3)];
pub const GROUND_LEVELS: &[(u64, f64)] = &[(1, 500.0), (2, 1e3), (3, 2e3)];
pub const FAST_LEVELS: &[(u64, f64)] = &[(1, 500.0), (2, 1e3), (3, 2e3), (4, 4e3)];
