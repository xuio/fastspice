//! IEC 61000-3-3:2013+AMD1:2017+AMD2:2021, voltage changes and flicker of equipment up to 16 A.

pub const STANDARD: &str = "IEC 61000-3-3:2013+AMD1:2017+AMD2:2021";
pub const PST: f64 = 1.0;
pub const PLT: f64 = 0.65;
/// Difference of two neighbouring steady states (relative to the nominal voltage).
pub const DC: f64 = 3.3e-2;
/// During one change the voltage may differ by more than the first value (relative) for at most
/// the second (s).
pub const DT: (f64, f64) = (3.3e-2, 0.5);
/// Largest change (relative): no conditions; switched by hand, or automatically more than twice a
/// day with a delayed or manual restart; attended, or automatically at most twice a day.
pub const DMAX: [f64; 3] = [4e-2, 6e-2, 7e-2];
/// Reference impedance: resistance and 50 Hz reactance (ohm) of a phase and of the neutral.
pub const ZREF_PHASE: (f64, f64) = (0.24, 0.15);
pub const ZREF_NEUTRAL: (f64, f64) = (0.16, 0.10);
