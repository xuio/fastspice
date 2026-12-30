//! CISPR 16-2-3:2016+AMD1:2019+AMD2:2023 (radiated disturbance, method of measurement).

/// Lowest and highest height of the receiving antenna over the ground plane during
/// the height scan, 30 MHz to 1 GHz (m), 7.3.1.
pub const ANTENNA_HEIGHT: (f64, f64) = (1.0, 4.0);
