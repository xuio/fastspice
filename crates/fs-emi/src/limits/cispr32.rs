//! CISPR 32:2015+AMD1:2019, multimedia equipment. The mains limits of classes A and B are in the
//! parent module.
use super::table::{NONE, Quantity, Seg, Table, With, flat, seg};

const STANDARD: &str = "CISPR 32:2015+AMD1:2019, Annex A";
/// Field limits may be converted between these distances (m).
const OTHER: Option<(f64, f64)> = Some((3.0, 10.0));

const TELECOM_A_QP: &[Seg] = &[seg(0.15, 0.5, 97.0, 87.0), flat(0.5, 30.0, 87.0)];
const TELECOM_A_AV: &[Seg] = &[seg(0.15, 0.5, 84.0, 74.0), flat(0.5, 30.0, 74.0)];
const CURRENT_A_QP: &[Seg] = &[seg(0.15, 0.5, 53.0, 43.0), flat(0.5, 30.0, 43.0)];
const CURRENT_A_AV: &[Seg] = &[seg(0.15, 0.5, 40.0, 30.0), flat(0.5, 30.0, 30.0)];
pub(super) const TELECOM_B_QP: &[Seg] = &[seg(0.15, 0.5, 84.0, 74.0), flat(0.5, 30.0, 74.0)];
pub(super) const TELECOM_B_AV: &[Seg] = &[seg(0.15, 0.5, 74.0, 64.0), flat(0.5, 30.0, 64.0)];
pub(super) const CURRENT_B_QP: &[Seg] = &[seg(0.15, 0.5, 40.0, 30.0), flat(0.5, 30.0, 30.0)];
pub(super) const CURRENT_B_AV: &[Seg] = &[seg(0.15, 0.5, 30.0, 20.0), flat(0.5, 30.0, 20.0)];

pub const CISPR32_TELECOM_A: Table = Table {
    id: "cispr32a-telecom",
    label: "CISPR 32 Class A, wired network ports, voltage",
    standard: STANDARD,
    with: With::Aan,
    qp: TELECOM_A_QP,
    average: TELECOM_A_AV,
    ..NONE
};
pub const CISPR32_TELECOM_B: Table = Table {
    id: "cispr32b-telecom",
    label: "CISPR 32 Class B, wired network ports, voltage",
    qp: TELECOM_B_QP,
    average: TELECOM_B_AV,
    ..CISPR32_TELECOM_A
};
pub const CISPR32_CURRENT_A: Table = Table {
    id: "cispr32a-telecom-current",
    label: "CISPR 32 Class A, wired network ports, current",
    quantity: Quantity::Current,
    with: With::CurrentProbe,
    qp: CURRENT_A_QP,
    average: CURRENT_A_AV,
    ..CISPR32_TELECOM_A
};
pub const CISPR32_CURRENT_B: Table = Table {
    id: "cispr32b-telecom-current",
    label: "CISPR 32 Class B, wired network ports, current",
    qp: CURRENT_B_QP,
    average: CURRENT_B_AV,
    ..CISPR32_CURRENT_A
};
pub const CISPR32_FIELD_A10: Table = Table {
    id: "cispr32a-radiated",
    label: "CISPR 32 Class A, field at 10 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(10.0),
    other: OTHER,
    with: With::Antenna,
    qp: &[flat(30.0, 230.0, 40.0), flat(230.0, 1000.0, 47.0)],
    ..NONE
};
pub const CISPR32_FIELD_A3: Table = Table {
    label: "CISPR 32 Class A, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 230.0, 50.0), flat(230.0, 1000.0, 57.0)],
    ..CISPR32_FIELD_A10
};
pub const CISPR32_FIELD_B10: Table = Table {
    id: "cispr32b-radiated",
    label: "CISPR 32 Class B, field at 10 m",
    qp: &[flat(30.0, 230.0, 30.0), flat(230.0, 1000.0, 37.0)],
    ..CISPR32_FIELD_A10
};
pub const CISPR32_FIELD_B3: Table = Table {
    label: "CISPR 32 Class B, field at 3 m",
    distance: Some(3.0),
    qp: &[flat(30.0, 230.0, 40.0), flat(230.0, 1000.0, 47.0)],
    ..CISPR32_FIELD_B10
};
// AMD1 has one value from 1 to 6 GHz, that of 3 to 6 GHz
pub const CISPR32_GHZ_A: Table = Table {
    id: "cispr32a-radiated-ghz",
    label: "CISPR 32:2015 Class A, field above 1 GHz at 3 m",
    standard: "CISPR 32:2015 (without AMD1), Annex A",
    quantity: Quantity::Field,
    distance: Some(3.0),
    with: With::Antenna,
    peak: &[flat(1e3, 3e3, 76.0), flat(3e3, 6e3, 80.0)],
    average: &[flat(1e3, 3e3, 56.0), flat(3e3, 6e3, 60.0)],
    ..NONE
};
pub(super) const GHZ_B_PEAK: &[Seg] = &[flat(1e3, 3e3, 70.0), flat(3e3, 6e3, 74.0)];
pub(super) const GHZ_B_AV: &[Seg] = &[flat(1e3, 3e3, 50.0), flat(3e3, 6e3, 54.0)];
pub const CISPR32_GHZ_B: Table = Table {
    id: "cispr32b-radiated-ghz",
    label: "CISPR 32:2015 Class B, field above 1 GHz at 3 m",
    peak: GHZ_B_PEAK,
    average: GHZ_B_AV,
    ..CISPR32_GHZ_A
};

pub(super) const TABLES: &[Table] = &[
    CISPR32_TELECOM_A,
    CISPR32_TELECOM_B,
    CISPR32_CURRENT_A,
    CISPR32_CURRENT_B,
    CISPR32_FIELD_A10,
    CISPR32_FIELD_A3,
    CISPR32_FIELD_B10,
    CISPR32_FIELD_B3,
    CISPR32_GHZ_A,
    CISPR32_GHZ_B,
];
