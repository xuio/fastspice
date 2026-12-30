use super::*;
use crate::analyze::{Options, Verdict, measure};
use std::f64::consts::PI;

fn at(id: &str, d: Detector, f: f64) -> f64 {
    let t = find(id).unwrap_or_else(|| panic!("{id}"));
    t.at(d, f).unwrap_or_else(|| panic!("{id} {f}"))
}

/// Every line has no gap and no overlap, and names are unique (field limits: per distance).
#[test]
fn tables_are_whole() {
    for t in all() {
        assert!(t.detectors().count() > 0, "{}", t.id);
        for d in t.detectors() {
            let l = t.line(d);
            for s in l {
                assert!(s.f0 < s.f1, "{} {s:?}", t.id);
            }
            for w in l.windows(2) {
                assert_eq!(w[0].f1, w[1].f0, "{} {}", t.id, d.name());
            }
            // all lines of a table end together
            assert_eq!(l[l.len() - 1].f1, t.range().1, "{}", t.id);
        }
        let same = all().filter(|x| *x == t).count();
        assert_eq!(same, 1, "{} {:?}", t.id, t.distance);
        assert_eq!(
            t.distance.is_some(),
            t.quantity == Quantity::Field,
            "{}",
            t.id
        );
        let with = match t.quantity {
            Quantity::Field => vec![With::Antenna],
            Quantity::Power => vec![With::Clamp],
            Quantity::Current => vec![With::CurrentProbe],
            Quantity::Voltage => vec![
                With::Lisn,
                With::Delta,
                With::Aan,
                With::VoltageProbe,
                With::Cdne,
            ],
        };
        assert!(with.contains(&t.with), "{} {:?}", t.id, t.with);
        // names of `emi` before the tables stay what they were
        assert!(!["cispr32a", "cispr32b", "iec61000-6-3-lf"].contains(&t.id));
    }
}

#[test]
fn values_and_breaks() {
    let (qp, av) = (Detector::QuasiPeak, Detector::Average);
    // at a break the lower limit
    assert_eq!(at("iec61000-6-3", qp, 50e3), 104.0);
    assert_eq!(at("iec61000-6-3", qp, 150e3), 66.0);
    assert_eq!(at("iec61000-6-3", qp, 5e6), 56.0);
    assert_eq!(at("cispr15", qp, 50e3), 90.0);
    // no average limit below 150 kHz
    assert_eq!(find("cispr15").unwrap().at(av, 149e3), None);
    // straight over log f; the power over f
    assert!((at("cispr32b-telecom", qp, (150e3f64 * 500e3).sqrt()) - 79.0).abs() < 1e-9);
    assert_eq!(at("cispr14-1-power", qp, 165e6), 50.0);
    assert_eq!(at("cispr14-1-power", av, 30e6), 35.0);
    // the CDNE goes on to 300 MHz, falling from 200 MHz on
    assert_eq!(at("cispr15-cdne", qp, 200e6), 54.0);
    assert_eq!(at("cispr15-cdne", qp, 300e6), 51.0);
    // drives: more room from 50 to 150 kHz, the rest is the same
    let drives = "iec61000-6-3-drives";
    assert_eq!(at(drives, qp, 50e3), 110.0);
    assert!((at(drives, qp, 149.999e3) - 82.5).abs() < 1e-3);
    for f in [9e3, 40e3, 150e3, 1e6, 30e6] {
        assert_eq!(at(drives, qp, f), at("iec61000-6-3", qp, f), "{f}");
    }
    // the data give class B the bits of `LimitClass::Cispr32B`
    for f in [150e3, 211e3, 499e3, 500e3, 1e6, 5e6, 6e6, 30e6] {
        let l = limit_at(LimitClass::Cispr32B, f).unwrap();
        assert_eq!(at("cispr11b", qp, f), l.qp, "{f}");
        assert_eq!(Some(at("cispr11b", av, f)), l.avg, "{f}");
        let t = limit_at(LimitClass::parse("CISPR11B").unwrap(), f).unwrap();
        assert_eq!(t, l);
    }
}

#[test]
fn a_field_limit_belongs_to_a_distance() {
    let (t, more) = field("cispr11b-radiated", 10.0).unwrap();
    assert_eq!((t.distance, more), (Some(10.0), 0.0));
    assert_eq!(
        field("cispr11b-radiated", 3.0).unwrap().0.distance,
        Some(3.0)
    );
    // no rule in this standard
    let e = field("cispr11b-radiated", 5.0).unwrap_err();
    assert!(e.contains("10 m and 3 m") && e.contains("no rule"), "{e}");
    let (t, more) = field("cispr32b-radiated", 5.0).unwrap();
    let back = t.distance.unwrap() / 5.0;
    assert!((more - 20.0 * fs_libm::log10(back)).abs() < 1e-12);
    assert!(field("cispr32b-radiated", 1.0).is_err());
    // no values of their own at 3 m: those at 10 m, moved
    for id in ["cispr14-1-radiated", "iec61000-6-3-radiated"] {
        let (t, more) = field(id, 3.0).unwrap();
        assert_eq!(t.distance, Some(10.0), "{id}");
        assert!((more - 10.4576).abs() < 1e-4, "{id}: {more}");
    }
    assert!(
        field("cispr15", 3.0)
            .unwrap_err()
            .contains("no field limit")
    );
    // not for one trace
    assert_eq!(LimitClass::parse("cispr32b-radiated"), None);
    assert_eq!(LimitClass::parse("cispr14-1-power"), None);
    for n in ["iec61000-6-4", "cispr25", "cispr11a-group2-radiated"] {
        assert!(missing(n).is_some() && find(n).is_none(), "{n}");
    }
    assert_eq!(missing("fcc"), None);
}

/// A table from 9 kHz to 30 MHz takes both bands.
#[test]
fn a_measurement_against_a_table() {
    let n = 1 << 19;
    let t_end = 25e-3;
    // 1 mV rms = 60 dBuV at 1 MHz: 4 dB above the limit
    let x: Vec<f64> = (0..=n).map(|i| i as f64 * t_end / n as f64).collect();
    let y: Vec<f64> = (x.iter())
        .map(|t| SQRT_2 * 1e-3 * fs_libm::sin(2.0 * PI * 1e6 * t))
        .collect();
    let o = Options {
        limits: LimitClass::parse("iec61000-6-3"),
        ..Options::default()
    };
    let m = measure(&x, &y, 0.0, t_end, &o, true);
    let bands: String = m.scans.iter().map(|s| s.band.id).collect();
    assert_eq!(bands, "AB");
    assert_eq!(m.verdict, Some(Verdict::Fail));
    let worst = (m.rows.iter()).min_by(|a, b| a.row.margin().total_cmp(&b.row.margin()));
    // the average limit is 10 dB lower
    let w = worst.unwrap();
    assert!((w.row.margin() + 14.0).abs() < 0.3, "{w:?}");
}
