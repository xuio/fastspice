//! IEC 61000-4-29:2000 (ed. 1.0), dips, interruptions and variations on DC supply ports. Every
//! number is an estimate from secondary sources, not compared with the text of the standard. The
//! current edition is IEC 61000-4-29:2026 (ed. 2.0); it seems to allow edges from 0.5 us.
use super::Unconfirmed;

pub const STANDARD: &str = "IEC 61000-4-29:2000";
/// 10-90 % time of the voltage step into the load below: (shortest, longest) (s).
pub const EDGE_ESTIMATE: (f64, f64) = (1e-6, 50e-6);
pub const LOAD_ESTIMATE: f64 = 100.0;
/// Overshoot and undershoot, part of the voltage change.
pub const OVERSHOOT_ESTIMATE: f64 = 0.1;
/// Least resistance of the open source in an interruption of high impedance (ohm).
pub const OPEN_R_ESTIMATE: f64 = 100e3;
/// Dips: remaining voltages (%) and durations (s).
pub const DIPS_ESTIMATE: ([f64; 2], [f64; 5]) = ([40.0, 70.0], [0.01, 0.03, 0.1, 0.3, 1.0]);
/// Interruptions: durations (s).
pub const INTERRUPTIONS_ESTIMATE: [f64; 7] = [0.001, 0.003, 0.01, 0.03, 0.1, 0.3, 1.0];
/// Variations: voltages (%, either pair) and durations (s).
pub const VARIATIONS_ESTIMATE: ([[f64; 2]; 2], [f64; 5]) =
    ([[85.0, 120.0], [80.0, 120.0]], [0.1, 0.3, 1.0, 3.0, 10.0]);

pub const UNCONFIRMED: &[Unconfirmed] = &[
    Unconfirmed {
        name: "EDGE_ESTIMATE",
        standard: STANDARD,
        what: "DC dips: edge 1 to 50 us",
    },
    Unconfirmed {
        name: "LOAD_ESTIMATE",
        standard: STANDARD,
        what: "DC dips: edge and overshoot into 100 ohm",
    },
    Unconfirmed {
        name: "OVERSHOOT_ESTIMATE",
        standard: STANDARD,
        what: "DC dips: overshoot below 10 % of the change",
    },
    Unconfirmed {
        name: "OPEN_R_ESTIMATE",
        standard: STANDARD,
        what: "DC interruption, high impedance: at least 100 kohm",
    },
    Unconfirmed {
        name: "DIPS_ESTIMATE",
        standard: STANDARD,
        what: "DC dips: 40 and 70 %, 0.01 to 1 s",
    },
    Unconfirmed {
        name: "INTERRUPTIONS_ESTIMATE",
        standard: STANDARD,
        what: "DC interruptions: 0.001 to 1 s",
    },
    Unconfirmed {
        name: "VARIATIONS_ESTIMATE",
        standard: STANDARD,
        what: "DC variations: 85 / 120 or 80 / 120 %, 0.1 to 10 s",
    },
];
