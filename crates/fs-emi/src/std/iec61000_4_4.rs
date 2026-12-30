//! IEC 61000-4-4:2012 (ed. 3.0), burst: coupling. The pulse itself: fs-cli `pulses`.
use super::Unconfirmed;

pub const STANDARD: &str = "IEC 61000-4-4:2012";
/// Coupling capacitor per line of the coupling / decoupling network (6.3.1).
pub const CDN_C: f64 = 33e-9;
/// The decoupling inductor is larger than this (6.3.1).
pub const CDN_L_MIN: f64 = 100e-6;
/// Largest rest of the pulse on the supply side, relative to the set voltage (6.3.1: 400 V at 4 kV).
pub const CDN_RESIDUAL: f64 = 0.1;

/// Capacitive coupling clamp: length, height and width of the plate (m).
pub const CLAMP_LENGTH: f64 = 1.0;
pub const CLAMP_HEIGHT: f64 = 0.1;
pub const CLAMP_WIDTH: f64 = 0.14;
/// Capacitance between clamp and cable (depends on the cable; a parameter of the network).
pub const CLAMP_C_OWN: f64 = 100e-12;

/// Table 1: (level, V), supply and earth ports; signal and control ports.
pub const SUPPLY_LEVELS: &[(u64, f64)] = &[(1, 500.0), (2, 1e3), (3, 2e3), (4, 4e3)];
pub const SIGNAL_LEVELS: &[(u64, f64)] = &[(1, 250.0), (2, 500.0), (3, 1e3), (4, 2e3)];

pub const UNCONFIRMED: &[Unconfirmed] = &[Unconfirmed {
    name: "CLAMP_C_OWN",
    standard: STANDARD,
    what: "coupling clamp: 100 pF to the cable",
}];
