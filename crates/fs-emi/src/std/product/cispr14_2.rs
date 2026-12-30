//! CISPR 14-2:2020: immunity of household appliances and tools (category V, the widest).
use super::{Asked, LEAVES, LONG, Place, Product, SHIELDED, at, burst_5k, more};

pub const STANDARD: &str = "CISPR 14-2:2020";

const ASKS: &[Asked] = &[
    more(Place::Enclosure, "esd", "4 kV contact, 8 kV air", 'B', ""),
    more(
        Place::Enclosure,
        "radiated-rf",
        "3 V/m, 80 MHz to 6 GHz",
        'A',
        "",
    ),
    at(
        Place::Signal,
        "conducted-rf",
        1.0,
        "1 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        LONG,
    ),
    at(
        Place::Dc,
        "conducted-rf",
        1.0,
        "1 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        LONG,
    ),
    at(
        Place::Ac,
        "conducted-rf",
        3.0,
        "3 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        "",
    ),
    burst_5k(
        Place::Signal,
        500.0,
        "0.5 kV through the clamp, 5 kHz",
        'B',
        LONG,
    ),
    burst_5k(Place::Dc, 500.0, "0.5 kV, 5 kHz", 'B', LONG),
    burst_5k(Place::Ac, 1000.0, "1 kV, 5 kHz", 'B', ""),
    more(Place::Signal, "surge", "1 kV line to ground", 'B', LEAVES),
    more(
        Place::Signal,
        "surge",
        "0.5 kV from the shield to ground",
        'B',
        SHIELDED,
    ),
    more(
        Place::Ac,
        "surge",
        "1 kV line to line, 2 kV line to ground",
        'B',
        "",
    ),
    more(Place::Ac, "dips", "0 % for half a period", 'C', ""),
    more(Place::Ac, "dips", "40 % for 10 / 12 periods", 'C', ""),
    more(Place::Ac, "dips", "70 % for 25 / 30 periods", 'C', ""),
];

pub static PRODUCT: Product = Product {
    name: "cispr14-2",
    standard: STANDARD,
    summary: "immunity, household appliances and tools",
    note: "for category V, the widest; mains equipment without a clock above 15 MHz (category II) also needs conducted RF up to 230 MHz, which is not covered",
    asks: ASKS,
};
