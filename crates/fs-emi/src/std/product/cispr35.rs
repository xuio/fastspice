//! CISPR 35:2016: immunity of multimedia equipment.
use super::{Asked, LEAVES, LONG, MAGNETIC, Place, Product, SHIELDED, at, burst_5k, more};

pub const STANDARD: &str = "CISPR 35:2016";

/// One level covers it all.
const RF: &str = "3 V emf from 0.15 to 10 MHz, falling to 1 V at 30 MHz and 1 V to 80 MHz, 80 % AM (3 V \
                  everywhere covers it)";

const ASKS: &[Asked] = &[
    more(Place::Enclosure, "esd", "4 kV contact, 8 kV air", 'B', ""),
    more(
        Place::Enclosure,
        "radiated-rf",
        "3 V/m, 80 MHz to 1 GHz",
        'A',
        "",
    ),
    more(
        Place::Enclosure,
        "radiated-rf",
        "3 V/m at 1.8, 2.6, 3.5 and 5 GHz",
        'A',
        "",
    ),
    at(
        Place::Enclosure,
        "magnetic-field",
        1.0,
        "1 A/m at 50 / 60 Hz",
        'A',
        MAGNETIC,
    ),
    at(Place::Signal, "conducted-rf", 3.0, RF, 'A', LONG),
    at(Place::Dc, "conducted-rf", 3.0, RF, 'A', LONG),
    at(Place::Ac, "conducted-rf", 3.0, RF, 'A', ""),
    burst_5k(
        Place::Signal,
        500.0,
        "0.5 kV through the clamp, 5 kHz (xDSL ports: 100 kHz)",
        'B',
        LONG,
    ),
    burst_5k(Place::Dc, 500.0, "0.5 kV, 5 kHz", 'B', LONG),
    burst_5k(Place::Ac, 1000.0, "1 kV, 5 kHz", 'B', ""),
    more(
        Place::Signal,
        "surge",
        "10/700 us, 1 kV from the lines to ground (with a protector fitted also 4 kV)",
        'C',
        LEAVES,
    ),
    more(
        Place::Signal,
        "surge",
        "0.5 kV from the shield to ground",
        'B',
        SHIELDED,
    ),
    more(Place::Dc, "surge", "0.5 kV line to ground", 'B', LEAVES),
    more(
        Place::Ac,
        "surge",
        "1 kV line to line, 2 kV line to ground",
        'B',
        "",
    ),
    more(Place::Ac, "dips", "0 % for half a period", 'B', ""),
    more(Place::Ac, "dips", "70 % for 25 / 30 periods", 'C', ""),
    more(
        Place::Ac,
        "dips",
        "interruption: 0 % for 250 / 300 periods",
        'C',
        "",
    ),
];

pub static PRODUCT: Product = Product {
    name: "cispr35",
    standard: STANDARD,
    summary: "immunity, multimedia equipment",
    note: "not covered: the impulse noise tests of xDSL ports",
    asks: ASKS,
};
