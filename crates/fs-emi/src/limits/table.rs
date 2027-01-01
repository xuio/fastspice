//! Limits as data: one [`Table`] per kind of port and class, in a file per standard.
//!
//! A name such as `cispr11a-dc` finds its table ([`find`]). A field limit belongs to a distance;
//! the same name can have several ([`field`]). At another distance there is no limit, except
//! where the standard itself has a rule for it ([`Table::other`]). Names of limits that are not
//! here on purpose give the reason ([`missing`]).

use super::log_interp;
use crate::rx::{BAND_A, BAND_B, BAND_C, BAND_D, BAND_E, Band};

/// What is limited.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quantity {
    Voltage,
    Current,
    Power,
    Field,
}

impl Quantity {
    pub fn unit(self) -> &'static str {
        match self {
            Quantity::Voltage => "dBuV",
            Quantity::Current => "dBuA",
            Quantity::Power => "dBpW",
            Quantity::Field => "dBuV/m",
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Quantity::Voltage => "voltage",
            Quantity::Current => "current",
            Quantity::Power => "power",
            Quantity::Field => "field",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Detector {
    Peak,
    QuasiPeak,
    Average,
}

impl Detector {
    pub fn name(self) -> &'static str {
        match self {
            Detector::Peak => "peak",
            Detector::QuasiPeak => "quasi-peak",
            Detector::Average => "average",
        }
    }
}

/// How the quantity is measured: the network at the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum With {
    /// V-network on the supply lines.
    Lisn,
    /// Delta network on a DC supply.
    Delta,
    /// Asymmetric artificial network on balanced pairs.
    Aan,
    /// Current probe around a cable that ends in 150 ohm against the plane.
    CurrentProbe,
    /// Voltage probe on a wire.
    VoltageProbe,
    /// Common-mode network on a cable, 30 MHz and more.
    Cdne,
    /// Absorbing clamp on a cable.
    Clamp,
    /// Antenna at a distance.
    Antenna,
}

/// A piece of a limit line: `l0` dB at `f0` to `l1` dB at `f1` (Hz), straight over the logarithm
/// of the frequency or (`linear`) over the frequency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub f0: f64,
    pub f1: f64,
    pub l0: f64,
    pub l1: f64,
    pub linear: bool,
}

/// `f0` and `f1` in MHz.
pub(super) const fn seg(f0: f64, f1: f64, l0: f64, l1: f64) -> Seg {
    Seg {
        f0: f0 * 1e6,
        f1: f1 * 1e6,
        l0,
        l1,
        linear: false,
    }
}

/// The same level from `f0` to `f1` (MHz).
pub(super) const fn flat(f0: f64, f1: f64, l: f64) -> Seg {
    seg(f0, f1, l, l)
}

/// Straight over the frequency itself.
pub(super) const fn linear(f0: f64, f1: f64, l0: f64, l1: f64) -> Seg {
    Seg {
        linear: true,
        ..seg(f0, f1, l0, l1)
    }
}

impl Seg {
    pub(super) fn at(&self, f: f64) -> f64 {
        if self.linear {
            self.l0 + (self.l1 - self.l0) * ((f - self.f0) / (self.f1 - self.f0))
        } else if self.l0 == self.l1 {
            self.l0
        } else {
            log_interp(f, self.f0, self.l0, self.f1, self.l1)
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Table {
    /// Name on the command line and in a plan.
    pub id: &'static str,
    pub label: &'static str,
    /// Edition and clause.
    pub standard: &'static str,
    pub quantity: Quantity,
    pub with: With,
    /// Of a field limit (m).
    pub distance: Option<f64>,
    /// The nearest and the farthest distance (m) to which the standard lets the limit be
    /// converted, by 20 dB per decade. `None`: not at all.
    pub other: Option<(f64, f64)>,
    pub peak: &'static [Seg],
    pub qp: &'static [Seg],
    pub average: &'static [Seg],
    /// What `qp` is held against: the peak in [`Table::peaks`].
    pub first: Detector,
    /// Limits of the user ([`super::own`]).
    pub own: bool,
    /// `peak` in the place of `qp`, for a pass with [`crate::QpModel::Peak`]. Only for `own`: the
    /// built-in peak limits are above 1 GHz.
    pub peaks: Option<&'static Table>,
    /// Why a part of the limits is open: the receiver does not read there.
    pub unread: Option<&'static str>,
}

/// The basis of the tables: no line, no distance.
pub(super) const NONE: Table = Table {
    id: "",
    label: "",
    standard: "",
    quantity: Quantity::Voltage,
    with: With::Lisn,
    distance: None,
    other: None,
    peak: &[],
    qp: &[],
    average: &[],
    first: Detector::QuasiPeak,
    own: false,
    peaks: None,
    unread: None,
};

/// The same limits have the same name and distance; two tables of the user can share a name.
impl PartialEq for Table {
    fn eq(&self, o: &Table) -> bool {
        let lines = |t: &Table| [t.peak, t.qp, t.average];
        self.id == o.id && self.distance == o.distance && (!self.own || lines(self) == lines(o))
    }
}
impl Eq for Table {}

impl Table {
    pub fn line(&self, d: Detector) -> &'static [Seg] {
        match d {
            Detector::Peak => self.peak,
            Detector::QuasiPeak => self.qp,
            Detector::Average => self.average,
        }
    }

    /// The detectors that have a limit.
    pub fn detectors(&self) -> impl Iterator<Item = Detector> + '_ {
        [Detector::Peak, Detector::QuasiPeak, Detector::Average]
            .into_iter()
            .filter(|d| !self.line(*d).is_empty())
    }

    /// The limit in dB at `f` (Hz); at a break the lower one. `None`: there is none.
    pub fn at(&self, d: Detector, f: f64) -> Option<f64> {
        (self.line(d).iter())
            .filter(|s| (s.f0..=s.f1).contains(&f))
            .map(|s| s.at(f))
            .reduce(|a, b| if b < a { b } else { a })
    }

    /// Lowest and highest frequency with a limit (Hz).
    pub fn range(&self) -> (f64, f64) {
        (self.peak.iter().chain(self.qp).chain(self.average)).fold(
            (f64::INFINITY, 0.0),
            |(a, b), s| {
                (
                    if s.f0 < a { s.f0 } else { a },
                    if s.f1 > b { s.f1 } else { b },
                )
            },
        )
    }

    /// The receiver bands of the range.
    pub fn bands(&self) -> Vec<Band> {
        let (lo, hi) = self.range();
        [BAND_A, BAND_B, BAND_C, BAND_D, BAND_E]
            .into_iter()
            .filter(|b| b.f0 < hi && b.f1 > lo)
            .collect()
    }
}

/// Every table, by standard.
pub fn all() -> impl Iterator<Item = &'static Table> {
    (super::cispr32::TABLES.iter())
        .chain(super::cispr11::TABLES)
        .chain(super::cispr14_1::TABLES)
        .chain(super::cispr15::TABLES)
        .chain(super::iec61000_6_3::TABLES)
}

/// The first table called `id` (the only one except for field limits).
pub fn find(id: &str) -> Option<&'static Table> {
    all().find(|t| t.id.eq_ignore_ascii_case(id))
}

/// The field limits `id` at `distance` (m), and what has to be added to them (dB).
pub fn field(id: &str, distance: f64) -> Result<(&'static Table, f64), String> {
    let own: Vec<&'static Table> = all().filter(|t| t.id.eq_ignore_ascii_case(id)).collect();
    if own.is_empty() || own.iter().any(|t| t.quantity != Quantity::Field) {
        return Err(format!("{id} is no field limit"));
    }
    if let Some(t) = own.iter().find(|t| t.distance == Some(distance)) {
        return Ok((t, 0.0));
    }
    let near = |t: &&&Table| t.other.is_some_and(|(a, b)| (a..=b).contains(&distance));
    if let Some((t, d)) = own.iter().find(near).and_then(|t| Some((*t, t.distance?))) {
        return Ok((t, 20.0 * fs_libm::log10(d / distance)));
    }
    let at: Vec<String> = (own.iter().filter_map(|t| t.distance))
        .map(|d| format!("{d} m"))
        .collect();
    Err(format!(
        "{id} has limits at {}, none at {distance} m, and no rule to convert them to it",
        at.join(" and ")
    ))
}

/// Why there are no limits of this name; `None`: the name says nothing.
pub fn missing(name: &str) -> Option<&'static str> {
    let n = name.to_ascii_lowercase();
    let has = |w: &str| n.contains(w);
    if has("6-4") {
        Some("IEC 61000-6-4: its limits are not in fastspice yet")
    } else if has("cispr25") || has("cispr-25") {
        Some("CISPR 25: its limits are not in fastspice yet")
    } else if has("cispr11") && has("group2") && has("radiated") {
        Some(
            "CISPR 11 group 2 field limits: a table of many narrow ranges that is not in fastspice \
             yet",
        )
    } else if has("cispr11") && has("ghz") {
        Some("CISPR 11 above 1 GHz: these limits are not in fastspice yet")
    } else {
        None
    }
}
