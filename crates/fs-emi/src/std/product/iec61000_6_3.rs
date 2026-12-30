//! IEC 61000-6-3:2026: emission in homes.
use super::{Asked, Place, Product, emits};

pub const STANDARD: &str = "IEC 61000-6-3:2026";

const ASKS: &[Asked] = &[
    emits(
        Place::Enclosure,
        "radiated-emission",
        "30 MHz to 1 GHz, above by the highest clock",
    ),
    Asked {
        when: "wireless power transfer below 30 MHz and plasma screens",
        ..emits(
            Place::Enclosure,
            "radiated-emission",
            "magnetic field, 0.15 to 30 MHz, quasi-peak",
        )
    },
    emits(
        Place::Ac,
        "conducted-emission",
        "9 kHz to 30 MHz, quasi-peak, from 0.15 MHz also average; limits = \"iec61000-6-3\"",
    ),
    emits(
        Place::Ac,
        "harmonics",
        "IEC 61000-3-2, up to 16 A per phase",
    ),
    emits(Place::Ac, "flicker", "IEC 61000-3-3, up to 16 A per phase"),
    emits(
        Place::Dc,
        "conducted-emission",
        "0.15 to 30 MHz, quasi-peak and average",
    ),
    emits(
        Place::Signal,
        "conducted-emission",
        "common mode, 0.15 to 30 MHz",
    ),
];

pub static PRODUCT: Product = Product {
    name: "61000-6-3",
    standard: STANDARD,
    summary: "emission, homes",
    note: "from the first print of the standard (2026-04); the corrected print of 2026-11 has not been compared",
    asks: ASKS,
};
