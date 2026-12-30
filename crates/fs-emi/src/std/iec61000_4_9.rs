//! IEC 61000-4-9:2016 (ed. 2.0), impulse magnetic field.

pub const STANDARD: &str = "IEC 61000-4-9:2016";
/// The field has the shape of the short-circuit current of the surge generator: front and
/// duration (s).
pub const WAVE: (f64, f64) = (8e-6, 20e-6);
/// Levels 3 to 5 (A/m, peak).
pub const LEVELS: [f64; 3] = [100.0, 300.0, 1000.0];
