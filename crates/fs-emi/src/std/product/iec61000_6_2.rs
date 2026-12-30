//! IEC 61000-6-2:2016: immunity in industry.
use super::{Asked, LONG, MAGNETIC, OUTDOOR, Place, Product, at, more};

pub const STANDARD: &str = "IEC 61000-6-2:2016";

const ASKS: &[Asked] = &[
    more(Place::Enclosure, "esd", "4 kV contact, 8 kV air", 'B', ""),
    more(
        Place::Enclosure,
        "radiated-rf",
        "10 V/m, 80 MHz to 1 GHz",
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
        30.0,
        "30 A/m at 50 / 60 Hz",
        'A',
        MAGNETIC,
    ),
    at(
        Place::Signal,
        "conducted-rf",
        10.0,
        "10 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        LONG,
    ),
    at(
        Place::Dc,
        "conducted-rf",
        10.0,
        "10 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        "",
    ),
    at(
        Place::Ac,
        "conducted-rf",
        10.0,
        "10 V emf, 0.15 to 80 MHz, 80 % AM",
        'A',
        "",
    ),
    at(
        Place::Signal,
        "burst",
        1000.0,
        "1 kV through the clamp",
        'B',
        LONG,
    ),
    more(
        Place::Dc,
        "burst",
        "level not built in: see the standard",
        'B',
        "",
    ),
    at(Place::Ac, "burst", 2000.0, "2 kV", 'B', ""),
    more(Place::Signal, "surge", "1 kV line to ground", 'B', OUTDOOR),
    more(
        Place::Dc,
        "surge",
        "0.5 kV line to line; line to ground: level not built in, see the standard",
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
    more(Place::Ac, "dips", "0 % for 1 period", 'B', ""),
    more(Place::Ac, "dips", "40 % for 10 / 12 periods", 'C', ""),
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
    name: "61000-6-2",
    standard: STANDARD,
    summary: "immunity, industry",
    note: "two DC levels are not built in: the burst, and the surge from line to ground. See the standard; they are not judged",
    asks: ASKS,
};
