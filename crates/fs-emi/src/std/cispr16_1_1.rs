//! CISPR 16-1-1:2019 (measuring receivers): the average detectors (clauses 7 and 8). Bandwidths
//! (4.5) and the time constants of the quasi-peak detector (Table H.1): [`crate::rx`].

/// Time constant (s) of the meter behind the average detectors (7.3.3, 8.3.4): bands A and B,
/// bands C and D, band E.
pub const METER_AB: f64 = 160e-3;
pub const METER_CD: f64 = 100e-3;
pub const METER_E: f64 = 100e-3;

/// Corner frequency (Hz) of the RMS-average detector (8.2): bands A and B, C and D, E. RMS value
/// above this pulse rate, average below.
pub const CORNERS: [f64; 3] = [10.0, 100.0, 1e3];

/// The corner frequency of a band.
pub fn corner(band: char) -> f64 {
    CORNERS[match band {
        'A' | 'B' => 0,
        'E' => 2,
        _ => 1,
    }]
}
