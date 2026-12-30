//! IEC 61000-4-8:2009 (ed. 2.0), magnetic field of the mains frequency.

pub const STANDARD: &str = "IEC 61000-4-8:2009";
/// Levels 1 to 5 (A/m rms): continuous field, and field for 1 to 3 s (levels 4 and 5 only).
pub const CONTINUOUS: [f64; 5] = [1.0, 3.0, 10.0, 30.0, 100.0];
pub const SHORT: [f64; 2] = [300.0, 1000.0];
