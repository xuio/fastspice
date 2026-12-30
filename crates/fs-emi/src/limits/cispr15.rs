//! CISPR 15:2018, lighting equipment.
use super::iec61000_6_3::{MAINS_B_AV, MAINS_B_QP};
use super::table::{NONE, Quantity, Table, With, flat, seg};

const STANDARD: &str = "CISPR 15:2018, clause 4";

pub const CISPR15_MAINS: Table = Table {
    id: "cispr15",
    label: "CISPR 15, supply, 9 kHz to 30 MHz",
    standard: STANDARD,
    qp: &[
        flat(0.009, 0.05, 110.0),
        seg(0.05, 0.15, 90.0, 80.0),
        MAINS_B_QP[0],
        MAINS_B_QP[1],
        MAINS_B_QP[2],
    ],
    average: MAINS_B_AV,
    ..NONE
};
pub const CISPR15_PORTS: Table = Table {
    id: "cispr15-ports",
    label: "CISPR 15, local wired ports, voltage",
    with: With::VoltageProbe,
    qp: &[flat(0.15, 0.5, 80.0), flat(0.5, 30.0, 74.0)],
    average: &[flat(0.15, 0.5, 70.0), flat(0.5, 30.0, 64.0)],
    ..CISPR15_MAINS
};
pub const CISPR15_CDNE: Table = Table {
    id: "cispr15-cdne",
    label: "CISPR 15, terminal voltage at the CDNE, 30 to 300 MHz",
    standard: STANDARD,
    with: With::Cdne,
    qp: &[
        seg(30.0, 100.0, 64.0, 54.0),
        flat(100.0, 200.0, 54.0),
        seg(200.0, 300.0, 54.0, 51.0),
    ],
    ..NONE
};
pub const CISPR15_FIELD10: Table = Table {
    id: "cispr15-radiated",
    label: "CISPR 15, field at 10 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(10.0),
    with: With::Antenna,
    qp: &[flat(30.0, 230.0, 30.0), flat(230.0, 1000.0, 37.0)],
    ..NONE
};
pub const CISPR15_FIELD3: Table = Table {
    label: "CISPR 15, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 230.0, 40.0), flat(230.0, 1000.0, 47.0)],
    ..CISPR15_FIELD10
};

pub(super) const TABLES: &[Table] = &[
    CISPR15_MAINS,
    CISPR15_PORTS,
    CISPR15_CDNE,
    CISPR15_FIELD10,
    CISPR15_FIELD3,
];
