//! IEC 61000-6-1:2016: immunity in homes, shops and light industry.
use super::{Asked, LONG, MAGNETIC, OUTDOOR, Place, Product, at, more};

pub const STANDARD: &str = "IEC 61000-6-1:2016";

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
        "3 V/m, 1.4 to 6 GHz",
        'A',
        "",
    ),
    at(
        Place::Enclosure,
        "magnetic-field",
        3.0,
        "3 A/m at 50 / 60 Hz",
        'A',
        MAGNETIC,
    ),
    at(
        Place::Signal,
        "conducted-rf",
        3.0,
        "3 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        LONG,
    ),
    at(
        Place::Dc,
        "conducted-rf",
        3.0,
        "3 V emf, 0.15 to 80 MHz, 80 % AM",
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
    at(
        Place::Signal,
        "burst",
        500.0,
        "0.5 kV through the clamp",
        'B',
        LONG,
    ),
    at(Place::Dc, "burst", 500.0, "0.5 kV", 'B', LONG),
    at(Place::Ac, "burst", 1000.0, "1 kV", 'B', ""),
    more(Place::Signal, "surge", "1 kV line to ground", 'B', OUTDOOR),
    more(
        Place::Dc,
        "surge",
        "0.5 kV line to line, 1 kV line to ground",
        'B',
        OUTDOOR,
    ),
    more(
        Place::Ac,
        "surge",
        "1 kV line to line, 2 kV line to ground",
        'B',
        "",
    ),
    more(Place::Ac, "dips", "0 % for half a period", 'B', ""),
    more(Place::Ac, "dips", "0 % for 1 period", 'B', ""),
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
    name: "61000-6-1",
    standard: STANDARD,
    summary: "immunity, homes and light industry",
    note: "",
    asks: ASKS,
};
