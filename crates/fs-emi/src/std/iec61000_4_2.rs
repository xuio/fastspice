//! IEC 61000-4-2:2008 (ed. 2.0), electrostatic discharge: levels and the planes of the set-up. The
//! current of the generator: fs-cli `pulses`. Edition 3.0 (2025) has not been looked at.

pub const STANDARD: &str = "IEC 61000-4-2:2008";
/// Table 1: (level, V).
pub const CONTACT_LEVELS: &[(u64, f64)] = &[(1, 2e3), (2, 4e3), (3, 6e3), (4, 8e3)];
pub const AIR_LEVELS: &[(u64, f64)] = &[(1, 2e3), (2, 4e3), (3, 8e3), (4, 15e3)];
/// A coupling plane is tied to the ground plane by a cable with a resistor at each end: sum (ohm).
pub const PLANE_BLEED: f64 = 940e3;
