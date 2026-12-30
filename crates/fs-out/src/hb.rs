//! What the output stage makes of a `.hb` spectrum: the settled waveform (`.hb ...
//! wave`), the table of lines in the log (`.print hb`) and its power column. The rows of the
//! spectrum are the lines in ascending frequency: the mean value at 0 Hz, then `X` with
//! `x(t) = |X| cos(2 pi f t + arg X)`.

use fs_ir::output::RowSink;

use crate::fmt::c_e;
use crate::meas::value::V;
use crate::meas::{MeasEnv, evaluate_items};
use crate::plot::{C64, Plot};
use crate::rows::RowStore;

/// The extension of the waveform's raw file, next to the `.raw` with the spectrum.
pub const WAVE_EXT: &str = "wave.raw";
/// The extension of the file that `.hb ... save` writes ([`fs_ir::hbfile`]).
pub const SAVE_EXT: &str = "hbs";
/// The start of the title line of the waveform's raw file: it tells the file from the `.raw` of a deck that is
/// named `<deck>.wave.net`.
pub const WAVE_TITLE: &str = "* .hb waveform: ";

/// Lines whose items are all below this part of their largest value are not printed.
const SMALL: f64 = 1e-6;

/// The waveforms of the spectrum `lines` over `time` seconds in `steps` steps, as the rows of a
/// transient. `modtrap`: the output stage smooths transients; these rows are exact, so the
/// store counts as smoothed already and nothing changes them.
pub fn wave(lines: &RowStore, time: f64, steps: usize, modtrap: bool) -> Result<RowStore, String> {
    let all: Vec<usize> = (0..lines.ncols()).collect();
    let cols = lines.complex_columns(&all)?;
    let freqs = lines.scale();
    // the parts of each column's sum; a line that is zero there adds nothing
    let parts: Vec<Vec<(usize, C64)>> = (cols.iter())
        .map(|c| {
            let some = |z: &C64| !(z.re == 0.0 && z.im == 0.0);
            c.iter()
                .copied()
                .enumerate()
                .filter(|(_, z)| some(z))
                .collect()
        })
        .collect();
    // a line with whole periods in the time runs through a table of the circle
    let turns: Vec<Option<u64>> = (freqs.iter())
        .map(|f| {
            let n = f * time;
            // (rounding only: two tones 0.5 Hz apart at 1 GHz differ by 5e-10)
            ((n - n.round()).abs() <= 1e-13 * n).then(|| n.round() as u64)
        })
        .collect();
    let at = |x: f64| {
        let w = std::f64::consts::TAU * x;
        (fs_libm::cos(w), fs_libm::sin(w))
    };
    let circle: Vec<(f64, f64)> = (0..steps).map(|k| at(k as f64 / steps as f64)).collect();

    let mut out = RowStore::new();
    out.begin("tran", lines.columns());
    if modtrap {
        out.stream_output(Some(&vec![true; lines.ncols()]), false);
    }
    let mut now = vec![(1.0, 0.0); freqs.len()];
    let mut row = vec![0.0; lines.ncols()];
    for j in 0..=steps {
        let t = time * (j as f64 / steps as f64);
        for ((z, f), n) in now.iter_mut().zip(freqs).zip(&turns) {
            *z = match n {
                Some(n) => circle[(n * j as u64 % steps as u64) as usize],
                None => {
                    let x = f * t;
                    at(x - x.floor())
                }
            };
        }
        for (v, p) in row.iter_mut().zip(&parts) {
            *v = p.iter().fold(0.0, |s, &(k, x)| {
                let (c, sn) = now[k];
                s + (x.re * c - x.im * sn)
            });
        }
        out.row(t, &row);
    }
    out.end();
    Ok(out)
}

/// The log lines of a `.print hb` card with these items, and what could not be printed. A
/// complex item is written as amplitude and phase in degrees, a real one as its value.
pub fn table(items: &[String], plot: Option<&Plot>, env: &MeasEnv) -> (Vec<String>, Vec<String>) {
    let Some(p) = plot else {
        let w = "NOTICE: .print hb: the deck has no .hb card, no table is written".to_string();
        return (Vec::new(), vec![w]);
    };
    let (x, n) = (p.x(), p.npoints());
    let mut warnings = Vec::new();
    let mut cols: Vec<(&str, V, bool)> = Vec::new();
    let mut log_of = Vec::new();
    for (item, r) in items.iter().zip(evaluate_items(items, p, env)) {
        match r {
            Ok(i) => {
                log_of.push(i.log_of);
                cols.push((item, i.value, i.power));
                let say = |n| format!("NOTICE: core:meas:order: .print hb: {item}: {n}");
                warnings.extend(i.note.map(say));
            }
            Err(e) => warnings.push(format!("WARNING: .print hb: {item} is left out: {e}")),
        }
    }
    if cols.is_empty() {
        return (Vec::new(), warnings);
    }
    let one = |v: &V, k: usize| match v {
        V::R(_) | V::C(_) => v.c_at(0),
        _ => v.c_at(k),
    };
    let size = |v: &V, k: usize| one(v, k).abs();
    let mut out = vec![format!(
        ".hb lines: 0 Hz = mean value, else amplitude A and phase p of A*cos(2*pi*f*t + p){}",
        if cols.iter().any(|c| c.2) {
            "; P = power into the element"
        } else {
            ""
        }
    )];
    if cols
        .iter()
        .all(|(_, v, _)| (0..n).all(|k| size(v, k).is_nan()))
    {
        out.push("no solution: every value is NaN".into());
        out.push(String::new());
        return (out, warnings);
    }
    // small means something for amplitudes and powers only; a value in dB is as small as what its
    // logarithm was taken of
    let limit = |of: &dyn Fn(usize) -> f64| {
        SMALL * (0..n).map(of).fold(0.0, |a, b| if b > a { b } else { a })
    };
    let limits: Vec<Option<f64>> = (cols.iter())
        .map(|(_, v, power)| (v.is_complex() || *power).then(|| limit(&|k| size(v, k))))
        .collect();
    let tops: Vec<Vec<f64>> = (log_of.iter())
        .map(|of| of.iter().map(|a| limit(&|k| a[k].abs())).collect())
        .collect();
    let small = |k: usize| {
        (0..cols.len()).all(|c| match &log_of[c][..] {
            [] => limits[c].is_some_and(|l| size(&cols[c].1, k) <= l),
            of => of.iter().zip(&tops[c]).all(|(a, l)| a[k].abs() <= *l),
        })
    };
    let widths: Vec<usize> = (cols.iter())
        .map(|(name, v, _)| {
            let w = if v.is_complex() { 24 } else { 14 };
            if name.chars().count() > w {
                name.chars().count()
            } else {
                w
            }
        })
        .collect();
    let mut head = format!("{:>14}", "f (Hz)");
    for ((name, _, _), w) in cols.iter().zip(&widths) {
        head.push_str(&format!("  {name:>w$}"));
    }
    out.push(head);
    let mut hidden = 0;
    for (k, f) in x.iter().enumerate() {
        if small(k) && k > 0 {
            hidden += 1;
            continue;
        }
        let mut l = format!("{:>14}", c_e(*f, 6));
        for ((_, v, _), w) in cols.iter().zip(&widths) {
            let z = one(v, k);
            let cell = if v.is_complex() && *f != 0.0 {
                let deg = z.arg().to_degrees();
                // no phase of nothing
                let deg = if z.re == 0.0 && z.im == 0.0 { 0.0 } else { deg };
                format!("{} {:>8.3}°", c_e(z.abs(), 6), deg)
            } else if v.is_complex() {
                // the mean value under the amplitudes
                format!("{}          ", c_e(z.re, 6))
            } else {
                c_e(z.re, 6)
            };
            l.push_str(&format!("  {cell:>w$}"));
        }
        out.push(l);
    }
    if hidden > 0 {
        out.push(format!(
            "{hidden} of {n} lines not shown: every item below {SMALL:e} of its largest value"
        ));
    }
    for (name, v, _) in cols.iter().filter(|c| c.2) {
        let sum = (0..n).fold(0.0, |s, k| s + one(v, k).re);
        out.push(format!("sum of {name} over all lines: {}", c_e(sum, 6)));
    }
    out.push(String::new());
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plot::{AnalysisKind, Column};

    fn store(freqs: &[f64], values: &[C64]) -> RowStore {
        let mut s = RowStore::new();
        s.begin("hb", &["V(a)".to_string()]);
        for (f, z) in freqs.iter().zip(values) {
            s.row(*f, &[z.re, z.im]);
        }
        s.end();
        s
    }

    /// The waveform is the sum of its lines, with whole and with broken periods, and the output
    /// smoothing has nothing left to do.
    #[test]
    fn a_waveform_is_the_sum_of_its_lines() {
        let f = [0.0, 1e3, 3e3, 7e3];
        let z = [(0.5, 0.0), (1.0, -0.25), (0.0, 0.3), (-0.02, 0.01)].map(|(a, b)| C64::new(a, b));
        for time in [1e-3, 0.77e-3] {
            let w = wave(&store(&f, &z), time, 512, true).unwrap();
            assert!(w.smoothed() && w.len() == 513 && w.columns() == ["V(a)"]);
            for (j, t) in w.scale().iter().enumerate() {
                let want: f64 = (f.iter().zip(&z))
                    .map(|(f, z)| {
                        let a = std::f64::consts::TAU * f * t;
                        z.re * fs_libm::cos(a) - z.im * fs_libm::sin(a)
                    })
                    .sum();
                let got = w.values(j).get(0);
                assert!((got - want).abs() < 1e-12, "{time} {t}: {got} {want}");
            }
        }
        assert!(!wave(&store(&f, &z), 1e-3, 256, false).unwrap().smoothed());
    }

    /// Two tones 0.5 Hz apart at 1 GHz do not cancel over 1 us.
    #[test]
    fn close_tones_are_two() {
        let z = [C64::new(0.0, 0.0), C64::new(0.0, -1e3), C64::new(0.0, 1e3)];
        let w = wave(&store(&[0.0, 1e9, 1_000_000_000.5], &z), 1e-6, 8192, false).unwrap();
        let end = w.values(w.len() - 1).get(0);
        let want = -1e3 * fs_libm::sin(std::f64::consts::TAU * 5e-7);
        assert!((end - want).abs() < 1e-8, "{end:e} {want:e}");
    }

    #[test]
    fn a_table_of_lines_with_powers() {
        let c =
            |v: &[(f64, f64)]| Column::Complex(v.iter().map(|&(a, b)| C64::new(a, b)).collect());
        let p = Plot::new(
            AnalysisKind::Hb,
            Some(0),
            vec!["frequency".into(), "V(a)".into(), "I(R1)".into()],
            vec![
                Column::Real(vec![0.0, 1e6, 2e6, 3e6]),
                c(&[(2.0, 0.0), (0.0, -4.0), (1e-9, 0.0), (0.4, 0.0)]),
                c(&[(1.0, 0.0), (0.0, -2.0), (5e-10, 0.0), (0.2, 0.0)]),
            ],
        )
        .unwrap();
        let env = MeasEnv {
            powers: vec![("r1".into(), vec![("v(a)".into(), "i(r1)".into(), 1.0)])],
            ..MeasEnv::default()
        };
        let items = ["V(a)", "P(R1)", "V(nowhere)", "P(C7)"].map(String::from);
        let (t, w) = table(&items, Some(&p), &env);
        let text = t.join("\n");
        assert!(text.contains("4.000000e+00  -90.000°"), "{text}");
        // 2 V * 1 A, 4 V * 2 A / 2, 0.4 V * 0.2 A / 2
        assert!(
            text.contains("sum of P(R1) over all lines: 6.040000e+00"),
            "{text}"
        );
        assert!(text.contains("1 of 4 lines not shown"), "{text}");
        assert_eq!(w.len(), 2, "{w:?}");
        assert!(
            w[0].contains("V(nowhere)") && w[1].contains("P(C7)"),
            "{w:?}"
        );
        // A value in dB is that of the size, without a phase, and small by its size
        for x in [
            "db(V(a))",
            "db(-V(a))",
            "20*log10(V(a))",
            "20*log10(mag(V(a)))",
        ] {
            let (t, _) = table(&[x.into()], Some(&p), &env);
            let rows: Vec<Vec<&str>> = (t.iter().skip(2).take(3))
                .map(|l| l.split_whitespace().collect())
                .collect();
            let want = [
                ["0.000000e+00", "6.020600e+00"],
                ["1.000000e+06", "1.204120e+01"],
                ["3.000000e+06", "-7.958800e+00"],
            ];
            assert_eq!(rows, want, "{x}: {t:?}");
            assert!(t[5].starts_with("1 of 4 lines not shown"), "{x}: {t:?}");
        }
        let (t, _) = table(&["-db(V(a))".into(), "V(a)".into()], Some(&p), &env);
        assert!(t[3].contains(" -1.204120e+01 ") && t.len() == 7, "{t:?}");
        let (t, w) = table(&items, None, &env);
        assert!(t.is_empty() && w[0].contains("no .hb card"));
    }
}
