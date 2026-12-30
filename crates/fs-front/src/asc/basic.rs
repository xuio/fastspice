//! Pins of the basic parts, for sheets read on a computer without LTspice's symbol files: where
//! each pin is and which place it has on the part's card. Nothing here is used when a symbol file
//! is found.

/// Pins in the order of the SPICE card.
pub type Pins = &'static [(i64, i64)];

/// (names, prefix, model or value when the sheet gives none, pins)
type Row = (&'static [&'static str], &'static str, &'static str, Pins);

const TALL: Pins = &[(16, 16), (16, 96)];
const SHORT: Pins = &[(16, 0), (16, 64)];
const SOURCE: Pins = &[(0, 16), (0, 96)];
const ARROW: Pins = &[(0, 0), (0, 80)];
const BIPOLAR: Pins = &[(64, 0), (0, 48), (64, 96)];
const BIPOLAR4: Pins = &[(64, 0), (0, 48), (64, 96), (64, 48)];
const MOS: Pins = &[(48, 0), (0, 80), (48, 96)];
const MOS4: Pins = &[(48, 0), (0, 80), (48, 96), (48, 48)];
const JFET: Pins = &[(48, 0), (0, 64), (48, 96)];

const PARTS: &[Row] = &[
    (&["res"], "R", "R", TALL),
    (&["res2"], "R", "R", SHORT),
    (&["cap", "polcap"], "C", "C", SHORT),
    (&["ind", "ind2"], "L", "L", TALL),
    (
        &["voltage", "misc/battery", "misc/signal"],
        "V",
        "V",
        SOURCE,
    ),
    (&["misc/cell"], "V", "V", &[(0, 0), (0, 64)]),
    (&["current", "load2"], "I", "I", ARROW),
    (&["load"], "I", "I", SHORT),
    (
        &["diode", "zener", "schottky", "led", "varactor"],
        "D",
        "D",
        SHORT,
    ),
    (&["npn", "npn2", "npn3"], "QN", "NPN", BIPOLAR),
    (&["npn4"], "QN", "NPN", BIPOLAR4),
    (&["pnp", "pnp2"], "QP", "PNP", BIPOLAR),
    (&["pnp4"], "QP", "PNP", BIPOLAR4),
    (&["lpnp"], "QP", "LPNP", BIPOLAR4),
    (&["nmos"], "MN", "NMOS", MOS),
    (&["nmos4"], "MN", "NMOS", MOS4),
    (&["pmos"], "MP", "PMOS", MOS),
    (&["pmos4"], "MP", "PMOS", MOS4),
    (&["njf"], "JN", "NJF", JFET),
    (&["pjf"], "JP", "PJF", JFET),
    (&["e"], "E", "E", &[(0, 16), (0, 96), (-48, 32), (-48, 80)]),
    (&["e2"], "E", "E", &[(0, 16), (0, 96), (-48, 80), (-48, 32)]),
    (&["g"], "G", "G", &[(0, 96), (0, 16), (-48, 32), (-48, 80)]),
    (&["g2"], "G", "G", &[(0, 96), (0, 16), (-48, 80), (-48, 32)]),
    (&["f"], "F", "F", ARROW),
    (&["h"], "H", "H", SOURCE),
    (&["bv"], "B", "B", SOURCE),
    (&["bi"], "B", "B", ARROW),
    (&["bi2"], "B", "B", &[(0, 80), (0, 0)]),
    (
        &["sw"],
        "S",
        "SW",
        &[(0, 16), (0, 96), (-48, 80), (-48, 32)],
    ),
    (&["csw"], "W", "CSW", ARROW),
    (
        &["tline"],
        "T",
        "T",
        &[(-48, -16), (-48, 16), (48, -16), (48, 16)],
    ),
    (
        &["ltline"],
        "O",
        "LTRA",
        &[(-48, -16), (-48, 16), (48, -16), (48, 16)],
    ),
    (&["misc/jumper"], "J", "", &[(-32, 64), (32, 64)]),
];

/// Prefix, model and pins of the part whose symbol is called `name`.
pub fn basic(name: &str) -> Option<(&'static str, &'static str, Pins)> {
    (PARTS.iter())
        .find(|r| r.0.iter().any(|n| n.eq_ignore_ascii_case(name)))
        .map(|r| (r.1, r.2, r.3))
}
