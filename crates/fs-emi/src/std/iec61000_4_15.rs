//! IEC 61000-4-15:2010 (ed. 2.0), flicker meter.

pub const STANDARD: &str = "IEC 61000-4-15:2010";

/// The reference lamp and the mains it burns on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lamp {
    pub name: &'static str,
    /// Mains frequency (Hz).
    pub mains: f64,
    /// Corner of the sixth-order Butterworth low-pass (Hz).
    pub low_pass: f64,
    /// Weighting filter k w1 s / (s^2 + 2 lambda s + w1^2) (1 + s/w2) / ((1 + s/w3)(1 + s/w4)):
    /// k, then lambda, w1, w2, w3, w4 divided by 2 pi (Hz).
    pub weight: [f64; 6],
    /// Sine-wave modulation of 8.8 Hz, change from top to bottom (relative), that reads 1.
    pub unit_8_8hz: f64,
}
pub const LAMPS: [Lamp; 2] = [
    Lamp {
        name: "230 V / 50 Hz",
        mains: 50.0,
        low_pass: 35.0,
        weight: [1.74802, 4.05981, 9.15494, 2.27979, 1.22535, 21.9],
        unit_8_8hz: 0.250e-2,
    },
    Lamp {
        name: "120 V / 60 Hz",
        mains: 60.0,
        low_pass: 42.0,
        weight: [1.6357, 4.167375, 9.077169, 2.939902, 1.394468, 17.31512],
        unit_8_8hz: 0.321e-2,
    },
];
/// First-order high-pass (Hz) and the time constant of the smoothing after the squarer (s).
pub const HIGH_PASS: f64 = 0.05;
pub const SMOOTHING: f64 = 0.3;
/// Pst^2 = sum of weight x mean of the levels exceeded during these percentages of the time.
pub const PERCENTILES: [(f64, &[f64]); 5] = [
    (0.0314, &[0.1]),
    (0.0525, &[0.7, 1.0, 1.5]),
    (0.0657, &[2.2, 3.0, 4.0]),
    (0.28, &[6.0, 8.0, 10.0, 13.0, 17.0]),
    (0.08, &[30.0, 50.0, 80.0]),
];
/// Observation time of one Pst (s), and the number of Pst in one Plt.
pub const PST_TIME: f64 = 600.0;
pub const PLT_COUNT: usize = 12;
/// Steady state: the half-cycle voltage stays within +- this part of the nominal voltage for the
/// time (s).
pub const STEADY: (f64, f64) = (0.002, 1.0);
/// Performance test (Table 5): rectangular changes per minute, change (relative) with Pst = 1, for
/// the lamps of 230 V at 50 and 60 Hz, then those of 120 V.
pub const TEST: [[(f64, f64); 7]; 4] = [
    [
        (1.0, 2.715e-2),
        (2.0, 2.191e-2),
        (7.0, 1.450e-2),
        (39.0, 0.894e-2),
        (110.0, 0.722e-2),
        (1620.0, 0.407e-2),
        (4000.0, 2.343e-2),
    ],
    [
        (1.0, 2.719e-2),
        (2.0, 2.194e-2),
        (7.0, 1.450e-2),
        (39.0, 0.895e-2),
        (110.0, 0.723e-2),
        (1620.0, 0.409e-2),
        (4800.0, 3.263e-2),
    ],
    [
        (1.0, 3.178e-2),
        (2.0, 2.561e-2),
        (7.0, 1.694e-2),
        (39.0, 1.045e-2),
        (110.0, 0.844e-2),
        (1620.0, 0.545e-2),
        (4000.0, 3.426e-2),
    ],
    [
        (1.0, 3.181e-2),
        (2.0, 2.564e-2),
        (7.0, 1.694e-2),
        (39.0, 1.040e-2),
        (110.0, 0.844e-2),
        (1620.0, 0.548e-2),
        (4800.0, 4.837e-2),
    ],
];
/// Allowed error of Pst in that test.
pub const TEST_TOL: f64 = 0.05;
