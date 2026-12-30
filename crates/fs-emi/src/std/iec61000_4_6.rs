//! IEC 61000-4-6:2023 (ed. 5.0), conducted RF: test levels, modulation, coupling / decoupling
//! networks and clamps.
use super::Unconfirmed;

pub const STANDARD: &str = "IEC 61000-4-6:2023";
/// The generator's source resistance.
pub const SRC_R: f64 = 50.0;
/// The resistance between generator and all wires together (common mode 150 ohm in sum).
pub const CDN_R: f64 = 100.0;
/// Common-mode impedance at the EUT port: (from Hz, to Hz, lowest, highest ohm).
pub const CDN_Z: [(f64, f64, f64, f64); 2] =
    [(150e3, 24e6, 130.0, 170.0), (24e6, 80e6, 105.0, 210.0)];
/// Test levels: (number, V rms open circuit, unmodulated).
pub const LEVELS: &[(u64, f64)] = &[(1, 1.0), (2, 3.0), (3, 10.0)];
/// Frequency range (Hz) and largest step as a share of the frequency.
pub const RANGE: (f64, f64, f64) = (150e3, 80e6, 0.01);
/// Amplitude modulation: depth and frequency (Hz).
pub const AM_DEPTH: f64 = 0.8;
pub const AM_FREQ: f64 = 1e3;
/// Shortest time at one frequency, s.
pub const DWELL: f64 = 0.5;
/// Common-mode impedance at the far side of a clamp and at the cable of another port, ohm.
pub const CABLE_Z: f64 = 150.0;
/// Turns of a current clamp (the cable is one turn).
pub const ICLAMP_TURNS_OWN: f64 = 5.0;

pub const UNCONFIRMED: &[Unconfirmed] = &[Unconfirmed {
    name: "ICLAMP_TURNS_OWN",
    standard: STANDARD,
    what: "current clamp: 5 turns",
}];
