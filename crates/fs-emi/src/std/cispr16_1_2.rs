//! CISPR 16-1-2:2014+AMD1:2017, networks for conducted disturbance measurement.
use super::Unconfirmed;

pub const STANDARD: &str = "CISPR 16-1-2:2014+AMD1:2017";

/// V-network 9 kHz to 150 kHz (4.3): 50 ohm / 50 uH + 5 ohm.
pub const V50U_L: f64 = 50e-6;
pub const V50U_R: f64 = 5.0;
/// The receiver's input resistance.
pub const RX_R: f64 = 50.0;
/// Impedance at the EUT port, (Hz, ohm, degrees): check points of 4.3 Table 1 and, from 150 kHz
/// on, of 4.4 Table 2.
pub const V50U_POINTS: &[(f64, f64, f64)] = &[
    (9e3, 5.22, 26.55),
    (20e3, 7.25, 44.97),
    (50e3, 14.41, 56.40),
    (100e3, 25.11, 51.22),
    (150e3, 32.72, 43.35),
    (500e3, 47.65, 17.66),
    (1e6, 49.38, 9.04),
];
/// Tolerance of the impedance: magnitude (relative) and phase (degrees).
pub const V50U_TOL: (f64, f64) = (0.20, 11.5);

pub const V5U_L: f64 = 5e-6;
pub const V5U_R1: f64 = 1.0;
/// The least capacitor across the supply side of the 5 uH network.
pub const V5U_CSUPPLY: f64 = 2e-6;
/// Common-mode and differential-mode impedance of the delta network.
pub const DELTA_ZCM: f64 = 150.0;
pub const DELTA_ZDM: f64 = 150.0;
/// Asymmetric artificial network: common-mode impedance.
pub const AAN_ZCM: f64 = 150.0;
/// Longitudinal conversion loss at low frequency for cable categories 3, 5, 6 in dB; it falls
/// by 10 log10(1 + (f / corner)^2).
pub const AAN_LCL_DB: [(u8, f64); 3] = [(3, 55.0), (5, 65.0), (6, 75.0)];
pub const AAN_LCL_CORNER: f64 = 5e6;

/// Common-mode impedance of the network for emission above 30 MHz (CDNE).
pub const CDNE_ZCM: f64 = 150.0;
/// What ends a cable for the common mode while its current is measured with a probe: from the
/// set-up of CISPR 32.
pub const PROBE_ZCM_OWN: f64 = 150.0;
/// Input resistance of the voltage probe.
pub const VPROBE_R: f64 = 1500.0;

pub const UNCONFIRMED: &[Unconfirmed] = &[Unconfirmed {
    name: "PROBE_ZCM_OWN",
    standard: STANDARD,
    what: "current probe method: the cable ends in 150 ohm for the common mode",
}];
