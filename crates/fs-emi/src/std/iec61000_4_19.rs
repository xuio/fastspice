//! IEC 61000-4-19:2014, conducted differential-mode disturbances from 2 to 150 kHz, voltage test.

pub const STANDARD: &str = "IEC 61000-4-19:2014";
/// Test levels (Table 1): (number, V rms open circuit) up to 9 kHz.
pub const LEVELS: &[(u64, f64)] = &[(1, 0.5), (2, 3.0), (3, 12.0), (4, 20.0)];
/// The share of the level over frequency (Table 1): (Hz, share), straight in log-log between the
/// two and constant outside: levels 1 to 3, level 4.
pub const PROFILE: &[(f64, f64)] = &[(9e3, 1.0), (95e3, 0.2)];
pub const PROFILE_4: &[(f64, f64)] = &[(9e3, 1.0), (95e3, 0.5)];
/// Frequency range (Hz) and largest step as a share of the frequency.
pub const RANGE: (f64, f64, f64) = (2e3, 150e3, 0.02);
/// Source resistance at the port (6.1.2), ohm.
pub const SRC_R: f64 = 10.0;
