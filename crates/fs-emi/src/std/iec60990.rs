//! IEC 60990:2016 (EN 60990:2016), measuring networks for touch current. The standard has no limits
//! (clause 1): those are in the standards of the products.

pub const STANDARD: &str = "IEC 60990:2016";

/// The body in all three networks (Figures 3 to 5): `BODY_RS` (ohm) parallel to `BODY_CS` (F) from the part that is
/// touched, then `BODY_RB` (ohm). A reading in volts divided by `BODY_RB` is the current.
pub const BODY_RS: f64 = 1500.0;
pub const BODY_CS: f64 = 0.22e-6;
pub const BODY_RB: f64 = 500.0;
/// Weighting for perception and startle (Figure 4): series resistance (ohm), capacitance (F).
pub const PERCEPTION: (f64, f64) = (10e3, 0.022e-6);
/// Weighting for let-go (Figure 5): series resistance, capacitance; parallel to it a resistance and a
/// capacitance in series.
pub const LET_GO: (f64, f64) = (10e3, 0.0091e-6);
pub const LET_GO_FOOT: (f64, f64) = (20e3, 0.0062e-6);
