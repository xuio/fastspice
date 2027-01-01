//! Limit lines of the user: rows of text, one per piece of a line.
//!
//! ```text
//! unit dBuV
//! with lisn
//! quasi-peak 150k 500k 71 61     # from, to, level there and there: straight over log f
//! average 150k 30meg 50          # one level
//! ```
//!
//! What no row covers has no limit; the label says where. What the receiver does not read is in
//! [`Table::unread`].

use super::table::{NONE, Quantity, Seg, Table, With};
use super::{Detector, LimitClass};
use crate::analyze::eng_fmt;
use crate::rx::{BAND_A, BAND_D};

const DETECTORS: [Detector; 3] = [Detector::Peak, Detector::QuasiPeak, Detector::Average];
const NETWORKS: [(&str, With); 5] = [
    ("lisn", With::Lisn),
    ("delta", With::Delta),
    ("aan", With::Aan),
    ("probe", With::VoltageProbe),
    ("cdne", With::Cdne),
];
const FORM: &str = "need a row such as: quasi-peak 150k 500k 71 61 (detector peak, quasi-peak or \
                    average, from, to, level, level at the end)";

/// The limits in `rows`; `number` reads `150k`. `ask`: a voltage needs the row `with`.
pub fn parse<'a>(
    name: &str,
    rows: impl Iterator<Item = &'a str>,
    number: fn(&str) -> Option<f64>,
    ask: bool,
) -> Result<LimitClass, String> {
    use Quantity::{Current, Field, Power, Voltage};
    let (mut unit, mut with, mut distance) = (None, None, None);
    let mut lines: [Vec<Seg>; 3] = Default::default();
    let (lo, hi) = (BAND_A.f0, BAND_D.f1);
    let (mut first, mut last, mut said) = (f64::INFINITY, 0.0, Vec::new());
    for (i, row) in rows.enumerate() {
        let no = |why: &str| format!("{name}, row {}: {why}", i + 1);
        let w: Vec<&str> = (row.split('#').next().unwrap_or(""))
            .split(|c: char| c.is_whitespace() || c == ',' || c == ';')
            .filter(|w| !w.is_empty())
            .collect();
        if w.len() == 2 && said.contains(&w[0]) {
            return Err(no(&format!("{} is there twice", w[0])));
        }
        said.extend(w.first());
        match w[..] {
            [] => {}
            ["unit", u] => {
                let mut all = [Voltage, Current, Power, Field].into_iter();
                let hit = all.find(|q| q.unit().eq_ignore_ascii_case(u));
                unit = Some(hit.ok_or_else(|| no("unit: need dBuV, dBuA, dBpW or dBuV/m"))?);
            }
            ["with", n] => {
                let hit = NETWORKS.iter().find(|x| x.0.eq_ignore_ascii_case(n));
                let need = || no("with: need lisn, delta, aan, probe or cdne");
                with = Some(hit.ok_or_else(need)?.1);
            }
            ["distance", d] => {
                let d = number(d).filter(|d| *d > 0.0);
                distance = Some(d.ok_or_else(|| no("distance: need a length above 0 m"))?);
            }
            [d, ref v @ ..] => {
                let at = (DETECTORS.iter()).position(|x| x.name().eq_ignore_ascii_case(d));
                let v: Option<Vec<f64>> = v.iter().map(|x| number(x)).collect();
                let (at, f0, f1, l0, l1) = match (at, v.as_deref()) {
                    (Some(d), Some(&[a, b, l])) => (d, a, b, l, l),
                    (Some(d), Some(&[a, b, l, m])) => (d, a, b, l, m),
                    _ => return Err(no(&format!("{d}: {FORM}"))),
                };
                if !(f0 > 0.0
                    && f1 > f0
                    && f1.is_finite()
                    && l0.abs() <= 400.0
                    && l1.abs() <= 400.0)
                {
                    return Err(no(
                        "the frequencies have to rise from above 0, a level is in dB",
                    ));
                }
                first = if f0 < first { f0 } else { first };
                last = if f1 > last { f1 } else { last };
                let mut s = Seg {
                    f0,
                    f1,
                    l0,
                    l1,
                    linear: false,
                };
                let (a, b) = (if f0 < lo { lo } else { f0 }, if f1 > hi { hi } else { f1 });
                (s.l0, s.l1, s.f0, s.f1) = (s.at(a), s.at(b), a, b);
                if a < b {
                    lines[at].push(s);
                }
            }
        }
    }
    let quantity = unit.ok_or(format!(
        "{name}: the unit is missing, a row such as: unit dBuV (or dBuA, dBpW, dBuV/m)"
    ))?;
    let only = match quantity {
        Voltage if ask => None,
        Voltage => Some(With::Lisn),
        Current => Some(With::CurrentProbe),
        Power => Some(With::Clamp),
        Field => Some(With::Antenna),
    };
    let mut all = lines.concat();
    all.sort_by(|a, b| a.f0.total_cmp(&b.f0));
    let why = match (all.first(), with.or(only)) {
        (None, _) if first < lo || last > hi => "no row is between 9 kHz and 1 GHz",
        (None, _) => FORM,
        (_, None) => {
            "say what the voltage is measured with, a row such as: with lisn (or delta, aan, \
             probe, cdne)"
        }
        _ if with.is_some() && quantity != Voltage => "with is for dBuV only",
        _ if distance.is_none() && quantity == Field => {
            "the distance (m) of the limits is missing, a row such as: distance 3"
        }
        _ if distance.is_some() && quantity != Field => "distance is for dBuV/m only",
        _ => "",
    };
    if !why.is_empty() {
        return Err(format!("{name}: {why}"));
    }
    let hz = |f: f64| eng_fmt(f, "Hz");
    let of: Vec<&str> = (DETECTORS.iter().zip(&lines))
        .filter(|x| !x.1.is_empty())
        .map(|x| x.0.name())
        .collect();
    let mut label = format!("{name}, limits of the user for {}", of.join(", "));
    let mut to = f64::INFINITY;
    for s in &all {
        if s.f0 > to {
            label += &format!(", none from {} to {}", hz(to), hz(s.f0));
        }
        to = if to.is_finite() && to > s.f1 {
            to
        } else {
            s.f1
        };
    }
    let unread = (first < lo || last > hi).then(|| {
        &*String::leak(format!(
            "there are limits from {} to {}: the receiver reads from 9 kHz to 1 GHz",
            hz(first),
            hz(last)
        ))
    });
    let [peak, qp, average] = lines.map(|l| &*l.leak());
    let base = Table {
        id: String::leak(name.to_string()),
        label: String::leak(label),
        quantity,
        with: with.or(only).unwrap_or(With::Lisn),
        distance,
        own: true,
        ..NONE
    };
    // the peaks are read in a pass of their own, in the place of the quasi-peak
    let peaks = Table {
        qp: peak,
        first: Detector::Peak,
        ..base
    };
    let table = Table {
        peak,
        qp,
        average,
        peaks: (!peak.is_empty()).then(|| &*Box::leak(Box::new(peaks))),
        unread,
        ..base
    };
    Ok(LimitClass::Table(Box::leak(Box::new(table))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Values worked out by hand: 71 - 10 log10(274 / 150) / log10(500 / 150) = 65.99579384.
    #[test]
    fn slopes_steps_and_holes() {
        let rows = "unit dbuv\nquasi-peak 150e3 500e3 71 61\nquasi-peak 500e3 5e6 57\n\n\
                    average 1e7;3e7;50\nPeak 1e3 1e5 100 60 # below 9 kHz too";
        let own = |ask| parse("x.lim", rows.lines(), |s| s.parse().ok(), ask);
        assert!(own(true).unwrap_err().contains("with lisn"));
        let Ok(LimitClass::Table(t)) = own(false) else {
            panic!("no table")
        };
        let qp = |f: f64| t.at(Detector::QuasiPeak, f);
        assert!((qp(274e3).unwrap() - 65.995_793_841).abs() < 2e-9);
        let at = [150e3, 500e3, 5e6, 6e6].map(qp);
        assert_eq!(at, [Some(71.0), Some(57.0), Some(57.0), None]);
        let holes = "none from 100 kHz to 150 kHz, none from 5 MHz to 10 MHz";
        assert!(t.label.ends_with(holes), "{}", t.label);
        assert!(t.unread.unwrap().contains("limits from 1 kHz to 30 MHz"));
        // 100 - 40 log10(9) / 2 at 9 kHz, on the same line as before
        let p = t.peaks.unwrap();
        assert!(p.first == Detector::Peak && p.average.is_empty() && p.peak.is_empty());
        assert!((p.at(Detector::QuasiPeak, 9e3).unwrap() - 80.915_149_811).abs() < 1e-9);
        assert!((p.at(Detector::QuasiPeak, 1e4).unwrap() - 80.0).abs() < 1e-9);
    }
}
