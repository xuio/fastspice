//! IEC 61000-4-12:2017 (ed. 3.0), ring wave.
use super::Unconfirmed;

pub const STANDARD: &str = "IEC 61000-4-12:2017";
pub const FREQ: f64 = 100e3;
/// 10-90 % rise time of the first peak (open circuit).
pub const RISE: f64 = 0.5e-6;
/// Our own fit: time constants (s) of (1 - exp(-t/tau1)) exp(-t/tau2) cos(2 pi f t).
pub const TAU_OWN: (f64, f64) = (0.533e-6, 9.788e-6);
/// Output impedances: power ports and shielded lines, unshielded lines.
pub const IMPEDANCE: [f64; 2] = [12.0, 30.0];
/// Second peak / first peak, and each later peak / the one before: (lowest, highest).
pub const PEAK2: (f64, f64) = (0.4, 1.1);
pub const PEAK_NEXT: (f64, f64) = (0.4, 0.8);

/// Least coupling capacitor, between two lines as well as line to ground (F, 6.2.1); the generator
/// has its impedance inside. Most decoupling inductance per line (H, 6.2.2).
pub const COUPLING: f64 = 3e-6;
pub const LDEC: f64 = 1.5e-3;
/// (level, V): between lines, line to ground.
pub const LINE_LEVELS: &[(u64, f64)] = &[(1, 250.0), (2, 500.0), (3, 1e3), (4, 2e3)];
pub const GROUND_LEVELS: &[(u64, f64)] = &[(1, 500.0), (2, 1e3), (3, 2e3), (4, 4e3)];
/// Angles of the mains at which an AC port is hit (degrees).
pub const PHASES: [f64; 4] = [0.0, 90.0, 180.0, 270.0];

pub const UNCONFIRMED: &[Unconfirmed] = &[Unconfirmed {
    name: "TAU_OWN",
    standard: STANDARD,
    what: "ring wave: the formula of the wave, fitted to frequency, rise time and peak ratios of the text",
}];
