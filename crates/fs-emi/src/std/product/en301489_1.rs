//! ETSI EN 301 489-1 V2.2.3: radio equipment, common requirements.
use super::{Asked, LONG, OUTDOOR, Place, Product, at, burst_5k, emits, more};

pub const STANDARD: &str = "ETSI EN 301 489-1 V2.2.3";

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
        "10/700 us, 1 kV from the lines to ground",
        'C',
        "symmetrical lines that leave the building",
    ),
    more(
        Place::Signal,
        "surge",
        "1 kV line to ground outdoors; indoors 0.5 kV, for cables longer than 30 m",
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
    more(Place::Ac, "dips", "70 % for 25 periods of 50 Hz", 'C', ""),
    more(
        Place::Ac,
        "dips",
        "interruption: 0 % for 250 periods of 50 Hz",
        'C',
        "",
    ),
    emits(Place::Enclosure, "radiated-emission", "30 MHz to 6 GHz"),
    emits(
        Place::Ac,
        "conducted-emission",
        "0.15 to 30 MHz, quasi-peak and average",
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
    name: "301489-1",
    standard: STANDARD,
    summary: "emission and immunity, radio equipment",
    note: "the standard has criteria for continuous and for transient phenomena, here A and B, and C where functions may be lost. Not covered: the pulses of vehicle supplies (ISO 7637-2)",
    asks: ASKS,
};
