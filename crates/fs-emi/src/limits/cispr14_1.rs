//! CISPR 14-1:2020, household appliances and tools.
use super::iec61000_6_3::{MAINS_B_AV, MAINS_B_QP};
use super::table::{NONE, Quantity, Table, With, flat, linear, seg};

const STANDARD: &str = "CISPR 14-1:2020, clause 4";

pub const CISPR14_MAINS: Table = Table {
    id: "cispr14-1",
    label: "CISPR 14-1, mains",
    standard: STANDARD,
    qp: &MAINS_B_QP,
    average: &[
        seg(0.15, 0.5, 59.0, 46.0),
        flat(0.5, 5.0, 46.0),
        flat(5.0, 30.0, 50.0),
    ],
    ..NONE
};
pub const CISPR14_TOOL700: Table = Table {
    id: "cispr14-1-tool-700w",
    label: "CISPR 14-1, tools up to 700 W, mains",
    qp: &[
        seg(0.15, 0.35, 66.0, 59.0),
        flat(0.35, 5.0, 59.0),
        flat(5.0, 30.0, 64.0),
    ],
    average: &[
        seg(0.15, 0.35, 59.0, 49.0),
        flat(0.35, 5.0, 49.0),
        flat(5.0, 30.0, 54.0),
    ],
    ..CISPR14_MAINS
};
pub const CISPR14_TOOL1000: Table = Table {
    id: "cispr14-1-tool-1000w",
    label: "CISPR 14-1, tools above 700 W up to 1000 W, mains",
    qp: &[
        seg(0.15, 0.35, 70.0, 63.0),
        flat(0.35, 5.0, 63.0),
        flat(5.0, 30.0, 68.0),
    ],
    average: &[
        seg(0.15, 0.35, 63.0, 53.0),
        flat(0.35, 5.0, 53.0),
        flat(5.0, 30.0, 58.0),
    ],
    ..CISPR14_MAINS
};
pub const CISPR14_TOOL_MORE: Table = Table {
    id: "cispr14-1-tool-over1000w",
    label: "CISPR 14-1, tools above 1000 W, mains",
    qp: &[
        seg(0.15, 0.35, 76.0, 69.0),
        flat(0.35, 5.0, 69.0),
        flat(5.0, 30.0, 74.0),
    ],
    average: &[
        seg(0.15, 0.35, 69.0, 59.0),
        flat(0.35, 5.0, 59.0),
        flat(5.0, 30.0, 64.0),
    ],
    ..CISPR14_MAINS
};
pub const CISPR14_IPT: Table = Table {
    id: "cispr14-1-ipt",
    label: "CISPR 14-1, inductive power transfer, mains, 9 kHz to 30 MHz",
    qp: &[
        flat(0.009, 0.05, 110.0),
        seg(0.05, 0.15, 90.0, 80.0),
        MAINS_B_QP[0],
        MAINS_B_QP[1],
        MAINS_B_QP[2],
    ],
    average: MAINS_B_AV,
    ..CISPR14_MAINS
};
pub const CISPR14_IPT100: Table = Table {
    id: "cispr14-1-ipt-100v",
    label: "CISPR 14-1, inductive power transfer at 100 V without earth, mains, 9 kHz to 30 MHz",
    qp: &[
        flat(0.009, 0.05, 122.0),
        seg(0.05, 0.15, 102.0, 92.0),
        seg(0.15, 0.5, 72.0, 62.0),
        MAINS_B_QP[1],
        MAINS_B_QP[2],
    ],
    average: &[
        seg(0.15, 0.5, 62.0, 52.0),
        flat(0.5, 5.0, 46.0),
        flat(5.0, 30.0, 50.0),
    ],
    ..CISPR14_MAINS
};
pub const CISPR14_PORTS: Table = Table {
    id: "cispr14-1-ports",
    label: "CISPR 14-1, associated ports, voltage",
    with: With::VoltageProbe,
    qp: &[flat(0.15, 0.5, 80.0), flat(0.5, 30.0, 74.0)],
    average: &[flat(0.15, 0.5, 70.0), flat(0.5, 30.0, 64.0)],
    ..CISPR14_MAINS
};
pub const CISPR14_POWER: Table = Table {
    id: "cispr14-1-power",
    label: "CISPR 14-1, disturbance power",
    quantity: Quantity::Power,
    with: With::Clamp,
    qp: &[linear(30.0, 300.0, 45.0, 55.0)],
    average: &[linear(30.0, 300.0, 35.0, 45.0)],
    ..CISPR14_MAINS
};
pub const CISPR14_POWER700: Table = Table {
    id: "cispr14-1-power-tool-700w",
    label: "CISPR 14-1, tools up to 700 W, disturbance power",
    ..CISPR14_POWER
};
pub const CISPR14_POWER1000: Table = Table {
    id: "cispr14-1-power-tool-1000w",
    label: "CISPR 14-1, tools above 700 W up to 1000 W, disturbance power",
    qp: &[linear(30.0, 300.0, 49.0, 59.0)],
    average: &[linear(30.0, 300.0, 39.0, 49.0)],
    ..CISPR14_POWER
};
pub const CISPR14_POWER_MORE: Table = Table {
    id: "cispr14-1-power-tool-over1000w",
    label: "CISPR 14-1, tools above 1000 W, disturbance power",
    qp: &[linear(30.0, 300.0, 55.0, 65.0)],
    average: &[linear(30.0, 300.0, 45.0, 55.0)],
    ..CISPR14_POWER
};
pub const CISPR14_FIELD10: Table = Table {
    id: "cispr14-1-radiated",
    label: "CISPR 14-1, field at 10 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(10.0),
    // nearer than 10 m, down to 3 m: 20 dB per decade; the text has no values of its own
    other: Some((3.0, 10.0)),
    with: With::Antenna,
    qp: &[flat(30.0, 230.0, 30.0), flat(230.0, 1000.0, 37.0)],
    ..NONE
};

pub(super) const TABLES: &[Table] = &[
    CISPR14_MAINS,
    CISPR14_TOOL700,
    CISPR14_TOOL1000,
    CISPR14_TOOL_MORE,
    CISPR14_IPT,
    CISPR14_IPT100,
    CISPR14_PORTS,
    CISPR14_POWER,
    CISPR14_POWER700,
    CISPR14_POWER1000,
    CISPR14_POWER_MORE,
    CISPR14_FIELD10,
];
