//! Which tests a product standard asks for, with the level and the criterion: one file per
//! standard, for the presets of a test plan (`fastspice emc`). A row is one test at one kind of
//! port, in our words, compared with the text of its edition.

pub mod cispr14_2;
pub mod cispr35;
pub mod en301489_1;
pub mod iec61000_6_1;
pub mod iec61000_6_2;
pub mod iec61000_6_3;
pub mod iec61326_1;

/// Where a test acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    /// The device as a whole; no port of a circuit stands for it.
    Enclosure,
    /// Supply from the AC mains.
    Ac,
    /// Supply with DC.
    Dc,
    /// Signal, control and telecommunication lines.
    Signal,
}

impl Place {
    pub const ALL: [Place; 4] = [Place::Enclosure, Place::Ac, Place::Dc, Place::Signal];

    pub fn name(self) -> &'static str {
        match self {
            Place::Enclosure => "enclosure",
            Place::Ac => "AC supply",
            Place::Dc => "DC supply",
            Place::Signal => "signal lines",
        }
    }
}

/// One test a standard asks for.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Asked {
    /// The kind of test in a plan (`burst`).
    pub kind: &'static str,
    pub place: Place,
    /// Level and coupling, in words.
    pub what: &'static str,
    /// The level in the unit of the test, where one number says it.
    pub needed: Option<f64>,
    /// `A`: works on during the test; `B`: may be disturbed and comes back by itself; `C`: may
    /// need the user. `None`: emission, a limit.
    pub criterion: Option<char>,
    /// When it applies at all; empty: always.
    pub when: &'static str,
    /// Repetition rate of the pulses of a burst (Hz), where the standard has only one.
    pub rate: Option<f64>,
}

/// The tests of a product standard.
#[derive(Clone, Copy, Debug)]
pub struct Product {
    /// `preset` in a plan.
    pub name: &'static str,
    pub standard: &'static str,
    /// What it is for.
    pub summary: &'static str,
    /// What a report with it has to say besides; may be empty.
    pub note: &'static str,
    pub asks: &'static [Asked],
}

pub const ALL: &[&Product] = &[
    &iec61000_6_1::PRODUCT,
    &iec61000_6_2::PRODUCT,
    &iec61000_6_3::PRODUCT,
    &cispr35::PRODUCT,
    &cispr14_2::PRODUCT,
    &iec61326_1::PRODUCT,
    &en301489_1::PRODUCT,
];

/// The preset with this name, however its author writes it: `IEC 61000-6-1`, `CISPR 35`,
/// `EN 55035`.
pub fn find(name: &str) -> Option<&'static Product> {
    let plain = |s: &str| -> String {
        let s: String = (s.to_lowercase().chars())
            .filter(|c| c.is_ascii_alphanumeric())
            .collect();
        s.trim_start_matches("en").trim_start_matches("iec").into()
    };
    let n = match plain(name).as_str() {
        "55035" => "cispr35".to_string(),
        "550142" => "cispr142".into(),
        n => n.to_string(),
    };
    ALL.iter().copied().find(|p| plain(p.name) == n)
}

/// An immunity test with one number as its level.
const fn at(
    place: Place,
    kind: &'static str,
    needed: f64,
    what: &'static str,
    criterion: char,
    when: &'static str,
) -> Asked {
    Asked {
        kind,
        place,
        what,
        needed: Some(needed),
        criterion: Some(criterion),
        when,
        rate: None,
    }
}

/// A burst with 5 kHz; the other standards leave the choice of 5 or 100 kHz.
const fn burst_5k(
    place: Place,
    needed: f64,
    what: &'static str,
    criterion: char,
    when: &'static str,
) -> Asked {
    Asked {
        rate: Some(5e3),
        ..at(place, "burst", needed, what, criterion, when)
    }
}

/// An immunity test that needs more than one number.
const fn more(
    place: Place,
    kind: &'static str,
    what: &'static str,
    criterion: char,
    when: &'static str,
) -> Asked {
    Asked {
        kind,
        place,
        what,
        needed: None,
        criterion: Some(criterion),
        when,
        rate: None,
    }
}

/// An emission test.
const fn emits(place: Place, kind: &'static str, what: &'static str) -> Asked {
    Asked {
        kind,
        place,
        what,
        needed: None,
        criterion: None,
        when: "",
        rate: None,
    }
}

/// Cables that stay short are not tested.
const LONG: &str = "lines that can be longer than 3 m";
/// Lines that lightning reaches.
const OUTDOOR: &str = "lines that can be longer than 30 m or leave the building";
/// The same without a length.
const LEAVES: &str = "lines that leave the building";
/// The same for lines with a shield.
const SHIELDED: &str = "shielded lines that leave the building";
/// A field at mains frequency.
const MAGNETIC: &str = "devices with parts that react to magnetic fields";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        for (n, want) in [
            ("61000-6-1", "61000-6-1"),
            ("IEC 61000-6-2", "61000-6-2"),
            ("EN IEC 61000-6-3", "61000-6-3"),
            ("CISPR 35", "cispr35"),
            ("EN 55035", "cispr35"),
            ("cispr14-2", "cispr14-2"),
            ("EN 55014-2", "cispr14-2"),
            ("61326-1", "61326-1"),
            ("EN 301 489-1", "301489-1"),
        ] {
            assert_eq!(find(n).map(|p| p.name), Some(want), "{n}");
        }
        for n in ["61000-6-4", "", "iec", "cispr3"] {
            assert!(find(n).is_none(), "{n}");
        }
    }

    #[test]
    fn rows_make_sense() {
        for p in ALL {
            assert!(!p.asks.is_empty() && !p.summary.is_empty(), "{}", p.name);
            for (i, a) in p.asks.iter().enumerate() {
                assert!(!a.what.is_empty() && a.needed.is_none_or(|n| n > 0.0));
                assert!(a.criterion.is_none_or(|c| "ABC".contains(c)), "{a:?}");
                assert!(!p.asks[..i].contains(a), "{}: twice: {a:?}", p.name);
            }
        }
    }
}
