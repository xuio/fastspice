//! CISPR 11:2024, industrial, scientific and medical equipment. Class A by rated power. The field
//! limits of group 2 are not here ([`super::missing`]).
use super::iec61000_6_3::{MAINS_B_AV, MAINS_B_QP};
use super::table::{NONE, Quantity, Table, With, flat, seg};

const STANDARD: &str = "CISPR 11:2024, clause 6";

pub const CISPR11_A: Table = Table {
    id: "cispr11a",
    label: "CISPR 11 group 1 Class A up to 20 kVA, mains",
    standard: STANDARD,
    qp: &[flat(0.15, 0.5, 79.0), flat(0.5, 30.0, 73.0)],
    average: &[flat(0.15, 0.5, 66.0), flat(0.5, 30.0, 60.0)],
    ..NONE
};
pub const CISPR11_A75: Table = Table {
    id: "cispr11a-75kva",
    label: "CISPR 11 Class A above 20 kVA up to 75 kVA (group 2: up to 75 kVA), mains",
    qp: &[
        flat(0.15, 0.5, 100.0),
        flat(0.5, 5.0, 86.0),
        seg(5.0, 30.0, 90.0, 73.0),
    ],
    average: &[
        flat(0.15, 0.5, 90.0),
        flat(0.5, 5.0, 76.0),
        seg(5.0, 30.0, 80.0, 60.0),
    ],
    ..CISPR11_A
};
pub const CISPR11_A_MORE: Table = Table {
    id: "cispr11a-over75kva",
    label: "CISPR 11 Class A above 75 kVA, mains",
    qp: &[
        flat(0.15, 0.5, 130.0),
        flat(0.5, 5.0, 125.0),
        flat(5.0, 30.0, 115.0),
    ],
    average: &[
        flat(0.15, 0.5, 120.0),
        flat(0.5, 5.0, 115.0),
        flat(5.0, 30.0, 105.0),
    ],
    ..CISPR11_A
};
pub const CISPR11_B: Table = Table {
    id: "cispr11b",
    label: "CISPR 11 Class B, mains",
    qp: &MAINS_B_QP,
    average: MAINS_B_AV,
    ..CISPR11_A
};
pub const CISPR11_DC_A: Table = Table {
    id: "cispr11a-dc",
    label: "CISPR 11 Class A up to 20 kVA, DC port",
    with: With::Delta,
    qp: &[seg(0.15, 5.0, 97.0, 89.0), flat(5.0, 30.0, 89.0)],
    average: &[seg(0.15, 5.0, 84.0, 76.0), flat(5.0, 30.0, 76.0)],
    ..CISPR11_A
};
pub const CISPR11_DC_A75: Table = Table {
    id: "cispr11a-dc-75kva",
    label: "CISPR 11 Class A above 20 kVA up to 75 kVA, DC port",
    with: With::Delta,
    qp: &[seg(0.15, 5.0, 116.0, 106.0), seg(5.0, 30.0, 106.0, 89.0)],
    average: &[seg(0.15, 5.0, 106.0, 96.0), seg(5.0, 30.0, 96.0, 76.0)],
    ..CISPR11_A
};
pub const CISPR11_DC_A_MORE: Table = Table {
    id: "cispr11a-dc-over75kva",
    label: "CISPR 11 Class A above 75 kVA, DC port",
    with: With::Delta,
    qp: &[seg(0.15, 5.0, 132.0, 122.0), seg(5.0, 30.0, 122.0, 105.0)],
    average: &[seg(0.15, 5.0, 122.0, 112.0), seg(5.0, 30.0, 112.0, 92.0)],
    ..CISPR11_A
};
pub const CISPR11_DC_B: Table = Table {
    id: "cispr11b-dc",
    label: "CISPR 11 Class B, DC port",
    with: With::Delta,
    qp: &[seg(0.15, 0.5, 84.0, 74.0), flat(0.5, 30.0, 74.0)],
    average: &[seg(0.15, 0.5, 74.0, 64.0), flat(0.5, 30.0, 64.0)],
    ..CISPR11_A
};
pub const CISPR11_FIELD_A10: Table = Table {
    id: "cispr11a-radiated",
    label: "CISPR 11 group 1 Class A up to 20 kVA, field at 10 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(10.0),
    with: With::Antenna,
    qp: &[flat(30.0, 230.0, 40.0), flat(230.0, 1000.0, 47.0)],
    ..NONE
};
pub const CISPR11_FIELD_A3: Table = Table {
    label: "CISPR 11 group 1 Class A up to 20 kVA, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 230.0, 50.0), flat(230.0, 1000.0, 57.0)],
    ..CISPR11_FIELD_A10
};
pub const CISPR11_FIELD_P10: Table = Table {
    id: "cispr11a-radiated-over20kva",
    label: "CISPR 11 group 1 Class A above 20 kVA, field at 10 m",
    qp: &[flat(30.0, 1000.0, 50.0)],
    ..CISPR11_FIELD_A10
};
pub const CISPR11_FIELD_P3: Table = Table {
    label: "CISPR 11 group 1 Class A above 20 kVA, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 1000.0, 60.0)],
    ..CISPR11_FIELD_P10
};
pub const CISPR11_FIELD_B10: Table = Table {
    id: "cispr11b-radiated",
    label: "CISPR 11 group 1 Class B, field at 10 m",
    qp: &[flat(30.0, 230.0, 30.0), flat(230.0, 1000.0, 37.0)],
    ..CISPR11_FIELD_A10
};
pub const CISPR11_FIELD_B3: Table = Table {
    label: "CISPR 11 group 1 Class B, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 230.0, 40.0), flat(230.0, 1000.0, 47.0)],
    ..CISPR11_FIELD_B10
};

pub(super) const TABLES: &[Table] = &[
    CISPR11_A,
    CISPR11_A75,
    CISPR11_A_MORE,
    CISPR11_B,
    CISPR11_DC_A,
    CISPR11_DC_A75,
    CISPR11_DC_A_MORE,
    CISPR11_DC_B,
    CISPR11_FIELD_A10,
    CISPR11_FIELD_A3,
    CISPR11_FIELD_P10,
    CISPR11_FIELD_P3,
    CISPR11_FIELD_B10,
    CISPR11_FIELD_B3,
];
