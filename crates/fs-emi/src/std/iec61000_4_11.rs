//! IEC 61000-4-11:2020 (ed. 3.0), dips, interruptions and variations on AC supply ports up to
//! 16 A.

pub const STANDARD: &str = "IEC 61000-4-11:2020";
/// 10-90 % time of the voltage step into the load below: (shortest, longest) (s).
pub const EDGE: (f64, f64) = (1e-6, 5e-6);
pub const LOAD: f64 = 100.0;
/// Overshoot and undershoot, part of the rated voltage.
pub const OVERSHOOT: f64 = 0.05;
/// Error of the phase angle (degrees).
pub const PHASE_TOL: f64 = 10.0;
/// Dips: remaining voltage (%), periods at 50 Hz, periods at 60 Hz, asked for in class 2.
pub const DIPS: [(f64, f64, f64, bool); 5] = [
    (0.0, 0.5, 0.5, true),
    (0.0, 1.0, 1.0, true),
    (40.0, 10.0, 12.0, false),
    (70.0, 25.0, 30.0, true),
    (80.0, 250.0, 300.0, false),
];
/// Short interruption (0 %): periods at 50 and 60 Hz.
pub const INTERRUPTION: (f64, f64) = (250.0, 300.0);

/// Angles of the mains at which a dip starts (degrees): both zero crossings.
pub const PHASES: [f64; 2] = [0.0, 180.0];
