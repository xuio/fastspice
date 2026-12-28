//! The keywords of the format and what this crate does with them.

/// What happens with a keyword.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Read into typed data.
    Read,
    /// Descriptive text or file structure.
    Text,
    /// Known, not read: a model, pin or package that contains it must be declined by name.
    Declined,
    /// Known, not read, and what contains it is complete without it: programs for the
    /// equalisation of a channel, reference curves for comparisons.
    Unused,
    /// Not a keyword of the format (or misspelled): treated like [`Class::Declined`].
    Unknown,
}

/// Lower case, every run of blanks and underscores one blank ("SYNTAX RULES", item 7).
pub(crate) fn normal(s: &[u8]) -> String {
    let mut o = String::with_capacity(s.len());
    for &c in s {
        if matches!(c, b' ' | b'_' | b'\t') {
            if !o.is_empty() && !o.ends_with(' ') {
                o.push(' ');
            }
        } else {
            o.push(c.to_ascii_lowercase() as char);
        }
    }
    o.truncate(o.trim_end().len());
    o
}

const READ: &[&str] = &[
    "add submodel",
    "bandwidth",
    "c comp corner",
    "cac",
    "capacitance matrix",
    "component",
    "composite current",
    "define package model",
    "diff pin",
    "external reference",
    "falling waveform",
    "gnd clamp",
    "gnd clamp reference",
    "gnd pulse table",
    "inductance matrix",
    "initial delay",
    "isso pd",
    "isso pu",
    "merged pins",
    "model",
    "model data",
    "model selector",
    "model spec",
    "number of pins",
    "package",
    "package model",
    "pin",
    "pin mapping",
    "pin numbers",
    "power clamp",
    "power clamp reference",
    "power pulse table",
    "pulldown",
    "pulldown reference",
    "pullup",
    "pullup reference",
    "rac",
    "ramp",
    "receiver thresholds",
    "resistance matrix",
    "rgnd",
    "rising waveform",
    "row",
    "rpower",
    "series pin mapping",
    "submodel",
    "submodel spec",
    "temperature range",
    "ttgnd",
    "ttpower",
    "voltage range",
];

const TEXT: &[&str] = &[
    "comment char",
    "copyright",
    "date",
    "description",
    "disclaimer",
    "end",
    "end model data",
    "end package model",
    "file name",
    "file rev",
    "ibis ver",
    "manufacturer",
    "notes",
    "oem",
    "source",
];

const UNUSED: &[&str] = &[
    "algorithmic model",
    "diff falling waveform far",
    "diff falling waveform near",
    "diff rising waveform far",
    "diff rising waveform near",
    "end algorithmic model",
    "falling waveform far",
    "falling waveform near",
    "repeater pin",
    "rising waveform far",
    "rising waveform near",
    "test data",
    "test load",
];

const DECLINED: &[&str] = &[
    "alternate package models",
    "begin board description",
    "begin emd",
    "begin emi component",
    "begin emi model",
    "bus label",
    "c comp model",
    "c series",
    "circuit call",
    "clock pins",
    "designator pin list",
    "die supply pads",
    "driver schedule",
    "emd designator list",
    "emd group",
    "emd model",
    "emd parts",
    "emd pin list",
    "emd set",
    "end alternate package models",
    "end board description",
    "end c comp model",
    "end circuit call",
    "end designator pin list",
    "end emd",
    "end emd designator list",
    "end emd group",
    "end emd model",
    "end emd parts",
    "end emd pin list",
    "end emd set",
    "end emi component",
    "end emi model",
    "end external circuit",
    "end external model",
    "end interconnect model",
    "end interconnect model group",
    "end interconnect model set",
    "end node declarations",
    "end pdn domain",
    "end pdn model",
    "end voltage list",
    "external circuit",
    "external model",
    "interconnect model",
    "interconnect model group",
    "interconnect model set",
    "l series",
    "lc series",
    "node declarations",
    "number of emd pins",
    "number of sections",
    "off",
    "on",
    "path description",
    "pdn domain",
    "pdn model",
    "pin domain emi",
    "pin emi",
    "pin list",
    "r series",
    "rc series",
    "reference designator map",
    "rl series",
    "series current",
    "series mosfet",
    "series switch groups",
    "voltage list",
];

/// The class of a keyword in normal form.
pub(crate) fn class(key: &str) -> Class {
    let has = |t: &[&str]| t.binary_search(&key).is_ok();
    if has(READ) {
        Class::Read
    } else if has(TEXT) {
        Class::Text
    } else if has(UNUSED) {
        Class::Unused
    } else if has(DECLINED) {
        Class::Declined
    } else {
        Class::Unknown
    }
}

/// Keywords that end whatever block was open.
pub(crate) fn top_level(key: &str) -> bool {
    matches!(
        key,
        "component"
            | "model"
            | "model selector"
            | "submodel"
            | "define package model"
            | "end package model"
            | "external circuit"
            | "test data"
            | "test load"
            | "interconnect model set"
            | "begin board description"
            | "begin emd"
            | "emd set"
            | "begin emi model"
            | "end"
    )
}

#[test]
fn tables_are_sorted_and_disjoint() {
    for t in [READ, TEXT, UNUSED, DECLINED] {
        assert!(t.windows(2).all(|w| w[0] < w[1]), "{t:?}");
        for k in t {
            assert_eq!(normal(k.to_uppercase().replace(' ', "_").as_bytes()), **k);
        }
    }
    assert_eq!(class("driver schedule"), Class::Declined);
    assert_eq!(class("algorithmic model"), Class::Unused);
    assert_eq!(class("voltage range"), Class::Read);
    assert_eq!(class("notes"), Class::Text);
    assert_eq!(class("pull up"), Class::Unknown);
    assert_eq!(normal(b" GND__Clamp_ "), "gnd clamp");
}
