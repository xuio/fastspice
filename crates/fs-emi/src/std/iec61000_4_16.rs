//! IEC 61000-4-16:2015, conducted common-mode disturbances from 0 Hz to 150 kHz.

pub const STANDARD: &str = "IEC 61000-4-16:2015";
/// Test levels: (number, V rms open circuit), where the profile is 1.
pub const LEVELS: &[(u64, f64)] = &[(1, 1.0), (2, 3.0), (3, 10.0), (4, 30.0)];
/// Frequency range (Hz) and largest step as a share of the frequency.
pub const RANGE: (f64, f64, f64) = (15.0, 150e3, 0.1);
/// The share of the level over frequency (5.3, Table 3): (Hz, share), straight lines in log-log,
/// constant outside.
pub const PROFILE: &[(f64, f64)] = &[(15.0, 1.0), (150.0, 0.1), (1.5e3, 0.1), (15e3, 1.0)];
/// Generator resistance and the resistance to all wires together, ohm.
pub const SRC_R: f64 = 50.0;
pub const COUPLING_R: f64 = 100.0;
/// Coupling capacitance to each wire, F (none for DC).
pub const COUPLING_C: f64 = 1e-6;
