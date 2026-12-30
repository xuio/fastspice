//! IEC 61000-4-5:2014+AMD1:2017 (ed. 3.1), surge: coupling. The generators: fs-cli `pulses`.
use super::Unconfirmed;

pub const STANDARD: &str = "IEC 61000-4-5:2014+AMD1:2017";
/// Power ports, line to line (Tables 4 to 6).
pub const LL_C: f64 = 18e-6;
/// Power ports, line to ground (Tables 4 to 6).
pub const LG_C: f64 = 9e-6;
pub const LG_R: f64 = 10.0;
/// Unshielded interconnection lines (Table 8): 40 ohm with 0.5 uF or with a gas arrestor.
pub const SIGNAL_R: f64 = 40.0;
pub const SIGNAL_C: f64 = 0.5e-6;
/// Outdoor symmetrical lines, 10/700 us (A.3.1): resistor per line, decoupling inductor.
pub const TELECOM_R: f64 = 25.0;
pub const TELECOM_L: f64 = 20e-3;

/// Most decoupling inductance per line of a power port (6.3.2); that of an interconnection line:
/// the text has a value for outdoor symmetrical lines only (A.3.1).
pub const POWER_LDEC: f64 = 1.5e-3;
pub const SIGNAL_LDEC_OWN: f64 = 20e-3;

/// Table 1: (level, V), between lines (no level 1) and line to ground.
pub const LINE_LEVELS: &[(u64, f64)] = &[(2, 500.0), (3, 1e3), (4, 2e3)];
pub const GROUND_LEVELS: &[(u64, f64)] = &[(1, 500.0), (2, 1e3), (3, 2e3), (4, 4e3)];
/// Angles of the mains at which an AC port is hit (degrees).
pub const PHASES: [f64; 4] = [0.0, 90.0, 180.0, 270.0];

/// In series with the generator (2 ohm) into a shield (7.6).
pub const SHIELD_C: f64 = 18e-6;

pub const UNCONFIRMED: &[Unconfirmed] = &[Unconfirmed {
    name: "SIGNAL_LDEC_OWN",
    standard: STANDARD,
    what: "decoupling inductor of an interconnection line 20 mH, as for outdoor symmetrical lines",
}];
