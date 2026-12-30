//! IEC 61000-6-3:2026, generic standard for homes: mains, DC and wired network ports, field. From
//! the first print (2026-04); the corrected print of 2026-11 has not been compared.
use super::cispr32::{
    CURRENT_B_AV, CURRENT_B_QP, GHZ_B_AV, GHZ_B_PEAK, TELECOM_B_AV, TELECOM_B_QP,
};
use super::table::{NONE, Quantity, Seg, Table, With, flat, seg};

const STANDARD: &str = "IEC 61000-6-3:2026, first print 2026-04, clause 8";

/// Class B on the mains from 150 kHz on: several standards have it.
pub(super) const MAINS_B_QP: [Seg; 3] = [
    seg(0.15, 0.5, 66.0, 56.0),
    flat(0.5, 5.0, 56.0),
    flat(5.0, 30.0, 60.0),
];
pub(super) const MAINS_B_AV: &[Seg] = &[
    seg(0.15, 0.5, 56.0, 46.0),
    flat(0.5, 5.0, 46.0),
    flat(5.0, 30.0, 50.0),
];

pub const G63_MAINS: Table = Table {
    id: "iec61000-6-3",
    label: "IEC 61000-6-3:2026 (first print 2026-04), AC mains, 9 kHz to 30 MHz",
    standard: STANDARD,
    qp: &[
        seg(0.009, 0.05, 120.5, 110.0),
        seg(0.05, 0.15, 104.0, 80.0),
        MAINS_B_QP[0],
        MAINS_B_QP[1],
        MAINS_B_QP[2],
    ],
    average: MAINS_B_AV,
    ..NONE
};
/// Uninterruptible supplies and speed-controlled drives have more room from 50 to 150 kHz.
pub const G63_DRIVES: Table = Table {
    id: "iec61000-6-3-drives",
    label: "IEC 61000-6-3:2026 (first print 2026-04), AC mains of UPS and speed-controlled drives, 9 kHz to 30 MHz",
    qp: &[
        seg(0.009, 0.05, 120.5, 110.0),
        seg(0.05, 0.15, 110.0, 82.5),
        MAINS_B_QP[0],
        MAINS_B_QP[1],
        MAINS_B_QP[2],
    ],
    ..G63_MAINS
};
pub const G63_DC: Table = Table {
    id: "iec61000-6-3-dc",
    label: "IEC 61000-6-3:2026 (first print 2026-04), DC supply, V-network",
    qp: &[flat(0.15, 0.5, 79.0), flat(0.5, 30.0, 73.0)],
    average: &[flat(0.15, 0.5, 66.0), flat(0.5, 30.0, 60.0)],
    ..G63_MAINS
};
pub const G63_DELTA: Table = Table {
    id: "iec61000-6-3-dc-delta",
    label: "IEC 61000-6-3:2026 (first print 2026-04), DC supply, delta network",
    with: With::Delta,
    qp: TELECOM_B_QP,
    average: TELECOM_B_AV,
    ..G63_MAINS
};
pub const G63_TELECOM: Table = Table {
    id: "iec61000-6-3-telecom",
    label: "IEC 61000-6-3:2026 (first print 2026-04), wired network ports, voltage",
    with: With::Aan,
    ..G63_DELTA
};
pub const G63_CURRENT: Table = Table {
    id: "iec61000-6-3-telecom-current",
    label: "IEC 61000-6-3:2026 (first print 2026-04), wired network ports, current",
    quantity: Quantity::Current,
    with: With::CurrentProbe,
    qp: CURRENT_B_QP,
    average: CURRENT_B_AV,
    ..G63_DELTA
};
pub const G63_FIELD10: Table = Table {
    id: "iec61000-6-3-radiated",
    label: "IEC 61000-6-3:2026 (first print 2026-04), field at 10 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(10.0),
    // nearer than 10 m, down to 3 m: 20 dB per decade; the text has no values of its own
    other: Some((3.0, 10.0)),
    with: With::Antenna,
    qp: &[flat(30.0, 230.0, 30.0), flat(230.0, 1000.0, 37.0)],
    ..NONE
};
pub const G63_GHZ: Table = Table {
    id: "iec61000-6-3-radiated-ghz",
    label: "IEC 61000-6-3:2026 (first print 2026-04), field above 1 GHz at 3 m",
    standard: STANDARD,
    quantity: Quantity::Field,
    distance: Some(3.0),
    with: With::Antenna,
    peak: GHZ_B_PEAK,
    average: GHZ_B_AV,
    ..NONE
};

pub(super) const TABLES: &[Table] = &[
    G63_MAINS,
    G63_DRIVES,
    G63_DC,
    G63_DELTA,
    G63_TELECOM,
    G63_CURRENT,
    G63_FIELD10,
    G63_GHZ,
];
