//! The spectrum of an emission test for the page: readings and limits over the logarithm of the
//! frequency.

use std::fmt::Write as _;

use fs_emi::analyze::eng_fmt;
use fs_libm::log10;
use fs_spec::{fmax, fmin};

/// The spectrum of one line.
#[derive(Clone, Debug, PartialEq)]
pub struct Spectrum {
    pub title: String,
    pub unit: &'static str,
    /// Name and points (Hz, dB).
    pub curves: Vec<(String, Vec<(f64, f64)>)>,
    pub limits: Vec<(String, Vec<(f64, f64)>)>,
}

const W: f64 = 720.0;
const H: f64 = 260.0;
const LEFT: f64 = 64.0;
const BOTTOM: f64 = 24.0;

/// The highest point of every pixel column.
fn thin(p: &[(f64, f64)], x: impl Fn(f64) -> f64) -> Vec<(f64, f64)> {
    let mut out: Vec<(f64, f64)> = Vec::new();
    for &(f, v) in p {
        let k = x(f).floor();
        match out.last_mut() {
            Some(l) if x(l.0).floor() == k => {
                if v > l.1 {
                    *l = (f, v);
                }
            }
            _ => out.push((f, v)),
        }
    }
    out
}

/// The picture; `esc` makes a text safe for the page.
pub fn svg(s: &Spectrum, esc: fn(&str) -> String) -> String {
    let all = || s.curves.iter().chain(&s.limits).flat_map(|c| &c.1);
    let (f0, f1) = all().fold((f64::INFINITY, 0.0), |(a, b), p| {
        (fmin(a, p.0), fmax(b, p.0))
    });
    let top = all().fold(f64::NEG_INFINITY, |m, p| fmax(m, p.1));
    if !(f1 > f0 && f0 > 0.0 && top.is_finite()) {
        return "<p>no spectrum</p>".into();
    }
    // steps of 20 dB; what is far below the limits is not of interest
    let hi = (top / 20.0).floor() * 20.0 + 20.0;
    let lowest = (s.limits.iter().flat_map(|c| &c.1)).fold(hi, |m, p| fmin(m, p.1));
    let lo = ((lowest - 40.0) / 20.0).floor() * 20.0;
    let span = log10(f1 / f0);
    let x = |f: f64| LEFT + log10(f / f0) / span * (W - LEFT);
    let y = |v: f64| (hi - fmax(v, lo)) / (hi - lo) * (H - BOTTOM);
    let mut o = format!(
        "<svg viewBox=\"0 0 {W} {H}\" role=\"img\" aria-label=\"spectrum, {}\">",
        esc(&s.title)
    );
    let mut v = lo;
    while v <= hi {
        let _ = write!(
            o,
            "<line class=\"grid\" x1=\"{LEFT}\" x2=\"{W}\" y1=\"{0:.1}\" y2=\"{0:.1}\"/>\
             <text x=\"{1}\" y=\"{2:.1}\" text-anchor=\"end\">{v} {3}</text>",
            y(v),
            LEFT - 6.0,
            (y(v) + 4.0).clamp(10.0, H - BOTTOM),
            esc(s.unit)
        );
        v += 20.0;
    }
    let mut decade = fs_libm::pow(10.0, log10(f0).floor());
    while decade <= f1 {
        for k in 1..10 {
            let f = decade * f64::from(k);
            if !(f0..=f1).contains(&f) {
                continue;
            }
            let _ = write!(
                o,
                "<line class=\"grid\" x1=\"{0:.1}\" x2=\"{0:.1}\" y1=\"0\" y2=\"{1}\"/>",
                x(f),
                H - BOTTOM
            );
            if k == 1 {
                let _ = write!(
                    o,
                    "<text x=\"{:.1}\" y=\"{}\" text-anchor=\"middle\">{}</text>",
                    x(f).clamp(LEFT + 16.0, W - 24.0),
                    H - 6.0,
                    esc(&eng_fmt(f, "Hz"))
                );
            }
        }
        decade *= 10.0;
    }
    let mut line = |class: &str, p: &[(f64, f64)]| {
        let _ = write!(o, "<polyline class=\"{class}\" points=\"");
        for &(f, v) in p {
            let _ = write!(o, "{:.1},{:.1} ", x(f), y(v));
        }
        o.push_str("\"/>");
    };
    for (i, c) in s.curves.iter().enumerate() {
        line(if i == 0 { "own" } else { "quiet" }, &thin(&c.1, x));
    }
    for c in &s.limits {
        line("limit", &c.1);
    }
    o.push_str("</svg>");
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_narrow_line_stays() {
        let mut p: Vec<(f64, f64)> = (0..5000).map(|i| (1e5 + 1e3 * f64::from(i), 0.0)).collect();
        p[2345].1 = 77.0;
        let s = Spectrum {
            title: "a<b".into(),
            unit: "dBuV",
            curves: vec![("quasi-peak".into(), p.clone())],
            limits: vec![("limit".into(), vec![(1e5, 60.0), (5e6, 60.0)])],
        };
        let t = thin(&p, |f| LEFT + log10(f / 1e5) / log10(50.0) * (W - LEFT));
        assert!(t.len() < 700 && t.contains(&p[2345]));
        let o = svg(&s, |t| t.replace('<', "&lt;"));
        assert!(o.contains("a&lt;b") && o.contains("80 dBuV") && o.contains("1 MHz"));
    }
}
