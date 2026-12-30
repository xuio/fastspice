//! `.print parts`: mean, RMS and peak value of power, voltage and current of every element, over
//! the settled period of a `.hb` run or the rows a transient kept.
//!
//! `.hb`: mean values and the RMS of voltage and current come from the lines (Parseval), the mean
//! power too. A peak is a property of the waveform: the lines are summed on a grid of the common
//! period and the largest values followed to where their derivative is zero. A transient is taken
//! as `.meas` takes it: straight lines between the rows, Simpson's rule, the peak from the rows.

use std::f64::consts::TAU;

use fs_ir::output::Part;

use crate::fmt::c_e;
use crate::plot::{AnalysisKind, C64, Column, Plot};

/// What the output stage needs beside the rows.
#[derive(Clone, Debug, Default)]
pub struct PartsJob {
    pub parts: Vec<Part>,
    /// Elements without a current per terminal, and names of the card that fit no element.
    pub without: Vec<String>,
    pub unknown: Vec<String>,
    /// `.hb`: the common period of the tones.
    pub period: Option<f64>,
    /// `.tran`: the kept rows are the settled state (`steady`).
    pub settled: bool,
}

/// Grid points per period of the highest line.
const FINE: usize = 16;
/// The largest grid; a longer common period has no peaks.
const GRID: usize = 1 << 18;
/// A peak is marked when the upper half of the lines makes up this part of it.
const TAIL: f64 = 0.02;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Stat {
    mean: f64,
    rms: Option<f64>,
    peak: Option<f64>,
    /// The part of the peak that the upper half of the lines can make up.
    tail: f64,
}

impl Stat {
    fn loose(&self) -> bool {
        self.peak.is_some_and(|p| self.tail > TAIL * p.abs())
    }
}

/// Power, voltage, current.
type Row = [Option<Stat>; 3];

/// The log lines of the table, and its warnings.
pub fn table(job: &PartsJob, plot: Option<&Plot>) -> (Vec<String>, Vec<String>) {
    let mut warnings = Vec::new();
    if !job.unknown.is_empty() {
        let names = job.unknown.join(", ").to_uppercase();
        warnings.push(format!("WARNING: .print parts: there is no part {names}"));
    }
    let Some(plot) = plot.filter(|p| p.npoints() > 0) else {
        warnings
            .push("NOTICE: .print parts: it needs a .hb or .tran run, no table is written".into());
        return (Vec::new(), warnings);
    };
    let hb = plot.kind == AnalysisKind::Hb;
    let mut without = job.without.clone();
    let mut rows: Vec<(&str, Row)> = Vec::new();
    let mut lines = hb.then(|| Lines::new(plot.x(), job.period));
    for p in &job.parts {
        let row = match &mut lines {
            Some(l) => l.row(p, plot),
            None => tran_row(p, plot),
        };
        match row {
            Some(r) => rows.push((&p.name, r)),
            None => without.push(p.name.clone()),
        }
    }
    let mean = |r: &Row| r[0].map_or(0.0, |s| s.mean);
    let mut out = Vec::new();
    if rows.is_empty() {
        let why = "no part of the card has its voltages and currents in the result";
        warnings.push(format!("WARNING: .print parts: {why}"));
        return (out, warnings);
    }
    if rows.iter().all(|r| mean(&r.1).is_nan()) {
        out.push("Parts: no solution: every value is NaN".into());
        out.push(String::new());
        return (out, warnings);
    }
    if !hb && !job.settled {
        warnings.push(
            "WARNING: .print parts: the values are over the whole time that was kept, which is no \
             settled period: use .tran ... steady, or .hb"
                .into(),
        );
    }
    // the largest power first; equal ones stay in the order of the netlist
    rows.sort_by(|a, b| mean(&b.1).abs().total_cmp(&mean(&a.1).abs()));
    out.push(format!(
        "Parts over {}: P = power into all pins, V and I = the main pins (transistor: c-e and Ic, \
         d-s and Id), peak = largest magnitude",
        match (hb, job.settled) {
            (true, _) => "the settled state of .hb",
            (_, true) => "the settled periods",
            _ => "the kept time",
        }
    ));
    let width =
        (rows.iter().map(|r| r.0.chars().count())).fold(4, |a, b| if b > a { b } else { a });
    let mut head = format!("{:<width$}", "part");
    for q in ["P", "V", "I"] {
        for s in ["mean", "rms", "peak"] {
            head.push_str(&format!(" {:>13}", format!("{q} {s}")));
        }
    }
    out.push(head);
    for (name, r) in &rows {
        let mut l = format!("{name:<width$}");
        for s in r {
            let cell = |x: Option<f64>, mark: &str| match x {
                Some(x) => format!(
                    " {:>12}{}",
                    c_e(x, 5),
                    if mark.is_empty() { " " } else { mark }
                ),
                None => format!(" {:>12} ", "-"),
            };
            l.push_str(&cell(s.map(|s| s.mean), ""));
            l.push_str(&cell(s.and_then(|s| s.rms), ""));
            let mark = if s.is_some_and(|s| s.loose()) {
                "~"
            } else {
                ""
            };
            l.push_str(&cell(s.and_then(|s| s.peak), mark));
        }
        out.push(l.trim_end().to_string());
    }
    let sum = rows.iter().fold(0.0, |s, r| s + mean(&r.1));
    out.push(format!(
        "sum of the mean powers of these {} parts: {}",
        rows.len(),
        c_e(sum, 5)
    ));
    if !without.is_empty() {
        out.push(format!(
            "no row, not all currents are known: {}",
            without.join(", ")
        ));
    }
    if rows.iter().any(|r| r.1.iter().flatten().any(Stat::loose)) {
        out.push(format!(
            "~ the upper half of the lines makes up more than {} % of this peak: a larger order= \
             of the .hb card moves it",
            100.0 * TAIL
        ));
    }
    if let Some(Lines {
        no_peaks: Some(why),
        ..
    }) = &lines
    {
        out.push(format!("no peaks and no RMS power: {why}"));
    }
    out.push(String::new());
    (out, warnings)
}

fn column<'p>(plot: &'p Plot, name: &str) -> Option<&'p Column> {
    plot.column(name)
}

/// The pairs whose products make up the power, one per current: `sum(sign * V)` and `I`.
fn grouped(p: &Part) -> Vec<(Vec<(&str, f64)>, &str)> {
    let mut out: Vec<(Vec<(&str, f64)>, &str)> = Vec::new();
    for (v, i, sign) in &p.power {
        match out.iter_mut().find(|g| g.1 == i) {
            Some(g) => g.0.push((v.as_str(), *sign)),
            None => out.push((vec![(v.as_str(), *sign)], i)),
        }
    }
    out
}

// ---------------------------------------------------------------------- lines

/// The lines of a `.hb` run and the grid of their common period.
struct Lines<'p> {
    f: &'p [f64],
    /// Whole periods of each line in the common period.
    turns: Vec<usize>,
    grid: usize,
    no_peaks: Option<String>,
}

type Cx = Vec<C64>;

impl<'p> Lines<'p> {
    fn new(f: &'p [f64], period: Option<f64>) -> Self {
        let highest = f.iter().fold(0.0, |a, &b| if b > a { b } else { a });
        let turns: Option<Vec<usize>> = period.and_then(|t| {
            // whole within the rounding of a product of the tones
            let near = 1e-12 * (1.0 + highest * t);
            (f.iter())
                .map(|f| {
                    let n = f * t;
                    ((n - n.round()).abs() <= near).then(|| n.round() as usize)
                })
                .collect()
        });
        // (two lines that are one on the grid would cancel or add up there)
        let one_each = |t: &Vec<usize>| {
            let all: std::collections::BTreeSet<_> = t.iter().collect();
            all.len() == t.len()
        };
        let turns = turns.filter(one_each);
        let top = turns
            .iter()
            .flatten()
            .fold(0, |a, &b| if b > a { b } else { a });
        let grid = (top.saturating_mul(FINE))
            .clamp(1024, GRID + 1)
            .next_power_of_two();
        let no_peaks = match &turns {
            None => {
                Some("the tones have no common period within 1000 of the lowest one".to_string())
            }
            Some(_) if grid > GRID => Some(format!(
                "their common period has {top} periods of the highest line"
            )),
            _ => None,
        };
        Lines {
            f,
            turns: turns.unwrap_or_default(),
            grid,
            no_peaks,
        }
    }

    /// The sum of columns with their signs.
    fn sum(&self, plot: &Plot, parts: &[(&str, f64)]) -> Option<Cx> {
        let mut out = vec![C64::default(); self.f.len()];
        for (name, sign) in parts {
            let Column::Complex(v) = column(plot, name)? else {
                return None;
            };
            for (o, z) in out.iter_mut().zip(v) {
                *o = C64::new(o.re + sign * z.re, o.im + sign * z.im);
            }
        }
        Some(out)
    }

    fn row(&mut self, p: &Part, plot: &Plot) -> Option<Row> {
        let terms: Vec<(Cx, Cx)> = (grouped(p).into_iter())
            .map(|(v, i)| Some((self.sum(plot, &v)?, self.sum(plot, &[(i, 1.0)])?)))
            .collect::<Option<_>>()?;
        let mut power = Stat {
            mean: terms
                .iter()
                .fold(0.0, |s, (v, i)| s + self.mean_product(v, i)),
            ..Stat::default()
        };
        let waves: Option<Vec<_>> = self
            .no_peaks
            .is_none()
            .then(|| terms.iter().map(|(v, i)| self.waves(v, i)).collect());
        if let Some(waves) = &waves {
            let now: Vec<f64> = (0..self.grid)
                .map(|k| waves.iter().fold(0.0, |s, (v, i)| s + v[k] * i[k]))
                .collect();
            power.rms = Some(mean_square(&now).sqrt());
            power.peak = Some(self.peak(&now, |t| {
                let mut d = [0.0; 3];
                for (v, i) in &terms {
                    let (v, i) = (self.at(v, t), self.at(i, t));
                    d[0] += v[0] * i[0];
                    d[1] += v[1] * i[0] + v[0] * i[1];
                    d[2] += v[2] * i[0] + 2.0 * v[1] * i[1] + v[0] * i[2];
                }
                d
            }));
            let top = |x: &[f64]| {
                x.iter()
                    .fold(0.0, |a, b| if b.abs() > a { b.abs() } else { a })
            };
            power.tail = (terms.iter().zip(waves)).fold(0.0, |s, ((v, i), (a, b))| {
                s + self.tail(v) * top(b) + top(a) * self.tail(i)
            });
        }
        let [mut volts, mut amps] = [None, None];
        if let Some(across) = &p.across {
            let through: Vec<_> = p.through.iter().map(|(i, s)| (i.as_str(), *s)).collect();
            let ends = across.iter().zip([1.0, -1.0]);
            let ends: Vec<_> = ends.filter_map(|(c, s)| Some((c.as_deref()?, s))).collect();
            let (v, i) = (self.sum(plot, &ends)?, self.sum(plot, &through)?);
            let w = self.no_peaks.is_none().then(|| self.waves(&v, &i));
            let (wv, wi) = w.map_or((None, None), |w| (Some(w.0), Some(w.1)));
            volts = Some(self.stat(&v, wv));
            amps = Some(self.stat(&i, wi));
        }
        Some([Some(power), volts, amps])
    }

    fn stat(&self, x: &Cx, wave: Option<Vec<f64>>) -> Stat {
        Stat {
            mean: (self.f.iter().zip(x))
                .filter(|(f, _)| **f == 0.0)
                .fold(0.0, |s, (_, z)| s + z.re),
            rms: Some(self.mean_product(x, x).sqrt()),
            peak: wave.map(|w| self.peak(&w, |t| self.at(x, t))),
            tail: self.tail(x),
        }
    }

    fn mean_product(&self, a: &Cx, b: &Cx) -> f64 {
        (self.f.iter().zip(a.iter().zip(b))).fold(0.0, |s, (f, (a, b))| {
            let share = if *f == 0.0 { 1.0 } else { 0.5 };
            s + share * (a.re * b.re + a.im * b.im)
        })
    }

    /// What the lines above half the highest frequency can add up to.
    fn tail(&self, x: &Cx) -> f64 {
        let half = self.f.last().copied().unwrap_or(0.0) / 2.0;
        (self.f.iter().zip(x))
            .filter(|(f, _)| **f > half)
            .fold(0.0, |s, (_, z)| s + fs_libm::hypot(z.re, z.im))
    }

    /// Two real waveforms on the grid by one complex transform: `a + j b`, whose line `k` is
    /// `(A + j B) / 2` and line `-k` the same of the conjugates. Exchanging real and imaginary
    /// part before and after makes the forward transform the inverse one.
    fn waves(&self, a: &Cx, b: &Cx) -> (Vec<f64>, Vec<f64>) {
        let n = self.grid;
        let (mut re, mut im) = (vec![0.0; n], vec![0.0; n]);
        for ((&k, a), b) in self.turns.iter().zip(a).zip(b) {
            if k == 0 {
                re[0] += a.re;
                im[0] += b.re;
                continue;
            }
            re[k] += 0.5 * (a.re - b.im);
            im[k] += 0.5 * (a.im + b.re);
            re[n - k] += 0.5 * (a.re + b.im);
            im[n - k] += 0.5 * (b.re - a.im);
        }
        fs_dsp::fft::fft_in_place(&mut im, &mut re);
        (re, im)
    }

    /// Value and two derivatives of a waveform at `t` common periods (derivatives per period).
    fn at(&self, x: &Cx, t: f64) -> [f64; 3] {
        let mut out = [0.0; 3];
        for (&k, z) in self.turns.iter().zip(x) {
            let k = k as f64;
            let turn = k * t;
            let a = TAU * (turn - turn.floor());
            let (c, s) = (fs_libm::cos(a), fs_libm::sin(a));
            let (re, im) = (z.re * c - z.im * s, z.re * s + z.im * c);
            let w = TAU * k;
            out[0] += re;
            out[1] -= w * im;
            out[2] -= w * w * re;
        }
        out
    }

    /// The value of the largest magnitude: from the highest points of the grid to the zero of the
    /// derivative beside them. The points are ordered by the top of the parabola through each and
    /// its neighbours, so that a peak between two points is not taken for a lower one.
    fn peak(&self, x: &[f64], at: impl Fn(f64) -> [f64; 3]) -> f64 {
        let n = x.len();
        let mut tops: Vec<(f64, usize)> = (0..n)
            .filter_map(|k| {
                let (a, b, c) = (x[(k + n - 1) % n], x[k], x[(k + 1) % n]);
                if !(b.abs() > a.abs() && b.abs() >= c.abs()) {
                    return None;
                }
                let (slope, bend) = (c - a, a - 2.0 * b + c);
                let top = b - slope * slope / (8.0 * bend);
                Some((if top.is_finite() { top.abs() } else { b.abs() }, k))
            })
            .collect();
        tops.sort_by(|a, b| b.0.total_cmp(&a.0));
        let step = 1.0 / n as f64;
        let mut best = x[tops.first().map_or(0, |t| t.1)];
        for &(_, k) in tops.iter().take(8) {
            let (from, mut t) = (k as f64 * step, k as f64 * step);
            for _ in 0..12 {
                let [v, d1, d2] = at(t);
                if v.abs() > best.abs() {
                    best = v;
                }
                let next = t - d1 / d2;
                if !next.is_finite() || (next - from).abs() > step || (next - t).abs() < 1e-9 * step
                {
                    break;
                }
                t = next;
            }
        }
        best
    }
}

fn mean_square(x: &[f64]) -> f64 {
    x.iter().fold(0.0, |s, v| s + v * v) / x.len() as f64
}

// ------------------------------------------------------------------ transient

fn tran_row(p: &Part, plot: &Plot) -> Option<Row> {
    let t = plot.x();
    let sum = |parts: &[(&str, f64)]| -> Option<Vec<f64>> {
        let mut out = vec![0.0; t.len()];
        for (name, sign) in parts {
            let Column::Real(v) = column(plot, name)? else {
                return None;
            };
            for (o, x) in out.iter_mut().zip(v) {
                *o += sign * x;
            }
        }
        Some(out)
    };
    let terms: Vec<(Vec<f64>, Vec<f64>)> = (grouped(p).into_iter())
        .map(|(v, i)| Some((sum(&v)?, sum(&[(i, 1.0)])?)))
        .collect::<Option<_>>()?;
    let power = tran_stat(
        t,
        |k| terms.iter().fold(0.0, |s, (v, i)| s + v[k] * i[k]),
        |k| {
            let mid = |x: &[f64]| (x[k] + x[k + 1]) / 2.0;
            terms.iter().fold(0.0, |s, (v, i)| s + mid(v) * mid(i))
        },
    );
    let [mut volts, mut amps] = [None, None];
    if let Some(across) = &p.across {
        let through: Vec<_> = p.through.iter().map(|(i, s)| (i.as_str(), *s)).collect();
        let ends = across.iter().zip([1.0, -1.0]);
        let ends: Vec<_> = ends.filter_map(|(c, s)| Some((c.as_deref()?, s))).collect();
        let of = |x: Vec<f64>| tran_stat(t, |k| x[k], |k| (x[k] + x[k + 1]) / 2.0);
        volts = Some(of(sum(&ends)?));
        amps = Some(of(sum(&through)?));
    }
    Some([Some(power), volts, amps])
}

/// `at(k)`: the value at row `k`, `mid(k)`: between it and the next one.
fn tran_stat(t: &[f64], at: impl Fn(usize) -> f64, mid: impl Fn(usize) -> f64) -> Stat {
    let n = t.len();
    let (mut one, mut two, mut peak) = (0.0, 0.0, 0.0f64);
    for k in 0..n {
        let a = at(k);
        if a.abs() > peak.abs() || a.is_nan() {
            peak = a;
        }
        if k + 1 < n {
            let (m, b, h) = (mid(k), at(k + 1), (t[k + 1] - t[k]) / 6.0);
            one += h * (a + 4.0 * m + b);
            two += h * (a * a + 4.0 * (m * m) + b * b);
        }
    }
    let span = t[n - 1] - t[0];
    let (mean, rms) = if span > 0.0 {
        (one / span, (two / span).sqrt())
    } else {
        (at(0), at(0).abs())
    };
    Stat {
        mean,
        rms: Some(rms),
        peak: Some(peak),
        tail: 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(power: &[(&str, &str, f64)]) -> Part {
        Part {
            name: "R1".into(),
            across: Some([Some("v(a)".into()), None]),
            through: vec![("i(r1)".into(), 1.0)],
            power: power
                .iter()
                .map(|&(v, i, s)| (v.into(), i.into(), s))
                .collect(),
        }
    }

    fn close(what: &str, a: f64, b: f64, tol: f64) {
        assert!(
            (a - b).abs() <= tol * (1.0 + b.abs()),
            "{what}: {a:e} instead of {b:e}"
        );
    }

    /// Voltage 1 + 2 cos(w t) - 3 sin(3 w t) at 2 ohm: means from the lines; the peak that a fine
    /// scan of the formula finds.
    #[test]
    fn a_resistor_from_its_lines() {
        let c = |v: &[(f64, f64)]| Column::Complex(v.iter().map(|z| C64::new(z.0, z.1)).collect());
        let v = [(1.0, 0.0), (2.0, 0.0), (0.0, 0.0), (0.0, 3.0)];
        let plot = Plot::new(
            AnalysisKind::Hb,
            Some(0),
            vec!["frequency".into(), "V(a)".into(), "I(R1)".into()],
            vec![
                Column::Real(vec![0.0, 1e6, 2e6, 3e6]),
                c(&v),
                c(&v.map(|z| (z.0 / 2.0, z.1 / 2.0))),
            ],
        )
        .unwrap();
        let p = part(&[("v(a)", "i(r1)", 1.0)]);
        let mut l = Lines::new(plot.x(), Some(1e-6));
        let [Some(w), Some(u), Some(i)] = l.row(&p, &plot).unwrap() else {
            panic!()
        };
        let wave = |t: f64| 1.0 + 2.0 * fs_libm::cos(TAU * t) - 3.0 * fs_libm::sin(3.0 * TAU * t);
        let n = 2_000_000;
        let peak = (0..n)
            .map(|k| wave(k as f64 / n as f64))
            .fold(0.0f64, |a, b| if b.abs() > a.abs() { b } else { a });
        close("mean", u.mean, 1.0, 1e-15);
        close("rms", u.rms.unwrap(), 7.5f64.sqrt(), 1e-14);
        close("peak", u.peak.unwrap(), peak, 1e-10);
        close("current", i.peak.unwrap(), peak / 2.0, 1e-10);
        close("power", w.mean, 7.5 / 2.0, 1e-14);
        close("peak power", w.peak.unwrap(), peak * peak / 2.0, 1e-9);
        // mean of (v^2/2)^2 with v = 1 + 2 cos x - 3 sin 3x, by the same scan
        let four = (0..n / 1000)
            .map(|k| fs_libm::powi(wave(k as f64 * 1000.0 / n as f64), 4))
            .sum::<f64>()
            / (n / 1000) as f64;
        close("rms power", w.rms.unwrap(), (four / 4.0).sqrt(), 1e-12);
        // no common period: means only
        let mut l = Lines::new(plot.x(), None);
        let [Some(w), Some(u), _] = l.row(&p, &plot).unwrap() else {
            panic!()
        };
        assert!(w.peak.is_none() && w.rms.is_none() && u.peak.is_none() && u.rms.is_some());
        let job = PartsJob {
            parts: vec![p],
            without: vec!["T1".into()],
            unknown: vec!["q*".into()],
            period: Some(1e-6),
            settled: false,
        };
        let (t, w) = table(&job, Some(&plot));
        assert!(w.len() == 1 && w[0].contains("no part Q*"), "{w:?}");
        assert!(t[2].starts_with("R1    3.75000e+00"), "{t:?}");
        assert!(
            t.iter()
                .any(|l| l.contains("not all currents are known: T1")),
            "{t:?}"
        );
    }

    /// Straight lines between the rows, as `.meas`.
    #[test]
    fn a_ramp_from_its_rows() {
        let plot = Plot::new(
            AnalysisKind::Tran,
            Some(0),
            vec!["time".into(), "V(a)".into(), "I(R1)".into()],
            vec![
                Column::Real(vec![0.0, 1.0, 3.0]),
                Column::Real(vec![0.0, -2.0, 0.0]),
                Column::Real(vec![0.0, -1.0, 0.0]),
            ],
        )
        .unwrap();
        let p = part(&[("v(a)", "i(r1)", 1.0)]);
        let [Some(w), Some(u), _] = tran_row(&p, &plot).unwrap() else {
            panic!()
        };
        close("mean", u.mean, -1.0, 1e-15);
        close("rms", u.rms.unwrap(), (4.0f64 / 3.0).sqrt(), 1e-15);
        close("power", w.mean, 2.0 / 3.0, 1e-15);
        assert_eq!((u.peak, w.peak), (Some(-2.0), Some(2.0)));
        let job = PartsJob {
            parts: vec![p],
            ..PartsJob::default()
        };
        assert!(table(&job, Some(&plot)).1[0].contains("no settled period"));
        assert!(table(&job, None).0.is_empty());
    }
}
