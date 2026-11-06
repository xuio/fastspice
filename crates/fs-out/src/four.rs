//! LTspice `.four`: Fourier analysis of the end of a transient run, printed into the
//! `.log`. helper.
//!
//! Algorithm (LTspice 17.2.4, probes `tests/decks/meas/four_*.net`, fixtures under
//! `tests/fixtures/ltspice/meas/`):
//!
//! * data: the stored waveform, i.e. after modified-trap smoothing and, unless `numdgt > 6`,
//!   rounded to float32 (probe pair four_b2/four_b2d: the near-zero harmonics follow the stored
//!   precision), on the raw file's time axis (`time - tstart`; phases refer to that axis,
//!   probe four_l4);
//! * window: the last `Nperiods` periods, `[t_end - N/f, t_end]` with the start interpolated
//!   linearly, clamped to the first stored point (probe four_l4: 1 ms requested, 0.5 ms
//!   stored); `Nperiods` 0 is 1, negative is the whole run;
//! * `DC` = mean of the piecewise-linear waveform over the window (`T` = window length);
//! * harmonic k: `c_k = 2/T ∫ (x(t) - DC) e^{i 2π k f t} dt`, integrated exactly on the
//!   piecewise-linear interpolant of the stored points; printed magnitude `|c_k|`, phase
//!   `atan2(Im, Re)` in degrees (a sine at phase 0 prints 90°, a cosine 0°). Subtracting the DC
//!   first only matters for windows that are not whole periods (probe four_l4: `1 - 8/π²`);
//! * normalized: `|c_k| / |c_1|` and `phase_k - phase_1` (not wrapped);
//! * partial THD: `sqrt(Σ_{k=2..N} |c_k|²) / |c_1|`; total THD from Parseval:
//!   `sqrt(2·mean((x-DC)²) - |c_1|²) / |c_1|` (0 when the radicand is not positive);
//! * `I(V)` of a SIN voltage source adds ` PF=cos(phase_1 + 90° - phi)/sqrt(1 + THD²)` with
//!   `phi` the source's SIN phase argument (as given; delay and frequency play no role:
//!   probe four_pf), for both THD figures.
//!
//! Residual: LTspice's distortion figures differ from this exact integral by up to ~3e-6
//! relative (e.g. 49.983394% vs 49.983717% on a 1 µs grid with a 10th harmonic, probe four_g10:
//! LTspice attenuates the harmonics ~2% more than linear interpolation does); the printed
//! 4-digit table agrees except for components below ~1e-5 of the fundamental. For a pure tone
//! LTspice's total THD prints 0.000000% where the exact Parseval figure is interpolation noise
//! (0.0049% on a 5 µs grid at 1 kHz, probe four_pf).
//!
//! Log layout per card: for each trace a block followed by a blank line (or the line
//! `.fourier quantity "<trace>" not present in data.` without one), then a blank line; a card
//! LTspice skips (non-integer `Nperiods`) prints only that blank line. Decks without `.tran`
//! print a note instead.

use fs_ir::FourCard;

use crate::fmt::{c_e, g6};
use crate::meas::eval::np_interp;
use crate::plot::{AnalysisKind, Column, Plot};

/// Fourier analysis of one trace.
#[derive(Clone, Debug, PartialEq)]
pub struct Fourier {
    pub dc: f64,
    /// `|c_k|` for k = 1..=nharm.
    pub mag: Vec<f64>,
    /// Phase of `c_k` in degrees, LTspice's convention.
    pub phase: Vec<f64>,
    /// Partial THD (harmonics 2..=nharm) as a fraction.
    pub phd: f64,
    /// Total THD (Parseval) as a fraction.
    pub thd: f64,
    /// Length of the stored run in periods (`N-Period` of a negative `Nperiods`).
    pub run_periods: f64,
}

/// `∫_0^1 e^{iθu} du` and `∫_0^1 u e^{iθu} du` as (re, im) pairs.
fn kernels(theta: f64) -> ((f64, f64), (f64, f64)) {
    if theta.abs() < 0.05 {
        // series: E1 = Σ (iθ)^n/(n+1)!, E2 = Σ (iθ)^n/(n!(n+2)); |θ|^12/12! < 1e-24
        let (mut e1, mut e2) = ((0.0, 0.0), (0.0, 0.0));
        let mut p = (1.0, 0.0); // (iθ)^n / n!
        for n in 0..12u32 {
            let nf = f64::from(n);
            e1.0 += p.0 / (nf + 1.0);
            e1.1 += p.1 / (nf + 1.0);
            e2.0 += p.0 / (nf + 2.0);
            e2.1 += p.1 / (nf + 2.0);
            // p *= iθ/(n+1)
            p = (-p.1 * theta / (nf + 1.0), p.0 * theta / (nf + 1.0));
        }
        return (e1, e2);
    }
    let (s, c) = fs_libm::sincos(theta);
    // E1 = (e^{iθ} - 1)/(iθ) = (sin θ + i(1 - cos θ))/θ
    let e1 = (s / theta, (1.0 - c) / theta);
    // E2 = (e^{iθ}(iθ - 1) + 1)/(iθ)^2 = -(e^{iθ}(iθ - 1) + 1)/θ²
    let re = -(1.0 - c - s * theta) / (theta * theta);
    let im = -(c * theta - s) / (theta * theta);
    (e1, (re, im))
}

/// LTspice's `.four` computation on the stored points `(t, x)` (ascending `t`).
pub fn analyze(t: &[f64], x: &[f64], freq: f64, nharm: usize, nperiods: i64) -> Fourier {
    let n = t.len().min(x.len());
    let nan = Fourier {
        dc: f64::NAN,
        mag: vec![f64::NAN; nharm],
        phase: vec![f64::NAN; nharm],
        phd: f64::NAN,
        thd: f64::NAN,
        run_periods: f64::NAN,
    };
    if n == 0 {
        return nan;
    }
    let (t, x) = (&t[..n], &x[..n]);
    let (ts, t1) = (t[0], t[n - 1]);
    let t0 = if nperiods < 0 {
        ts
    } else {
        fs_spec::fmax(t1 - nperiods.max(1) as f64 / freq, ts)
    };
    let span = t1 - t0;
    // window points: interpolated start, the stored points strictly inside, the last point
    let mut tw = Vec::with_capacity(n + 2);
    let mut xw = Vec::with_capacity(n + 2);
    tw.push(t0);
    xw.push(np_interp(t0, t, x));
    for (&ti, &xi) in t.iter().zip(x) {
        if ti > t0 && ti < t1 {
            tw.push(ti);
            xw.push(xi);
        }
    }
    tw.push(t1);
    xw.push(x[n - 1]);
    let mut area = 0.0;
    for k in 1..tw.len() {
        let h = tw[k] - tw[k - 1];
        if h > 0.0 {
            area += (xw[k - 1] + xw[k]) * 0.5 * h;
        }
    }
    let dc = area / span;
    let y: Vec<f64> = xw.iter().map(|v| v - dc).collect();
    let mut ms = 0.0;
    for k in 1..tw.len() {
        let h = tw[k] - tw[k - 1];
        if h > 0.0 {
            let (a, b) = (y[k - 1], y[k]);
            ms += (a * a + a * b + b * b) / 3.0 * h;
        }
    }
    let ms = ms / span;
    let w1 = 2.0 * std::f64::consts::PI * freq;
    let mut mag = Vec::with_capacity(nharm);
    let mut phase = Vec::with_capacity(nharm);
    for kh in 1..=nharm {
        let w = w1 * kh as f64;
        // Σ e^{iω(ta - t0)} h (ya E1 + (yb - ya) E2), then times e^{iω t0}
        let (mut re, mut im) = (0.0, 0.0);
        for k in 1..tw.len() {
            let h = tw[k] - tw[k - 1];
            if h <= 0.0 {
                continue;
            }
            let (ya, yb) = (y[k - 1], y[k]);
            let (e1, e2) = kernels(w * h);
            let pr = ya * e1.0 + (yb - ya) * e2.0;
            let pi = ya * e1.1 + (yb - ya) * e2.1;
            let (s, c) = fs_libm::sincos(w * (tw[k - 1] - t0));
            re += h * (c * pr - s * pi);
            im += h * (c * pi + s * pr);
        }
        let (s, c) = fs_libm::sincos(w * t0);
        let (zr, zi) = (c * re - s * im, c * im + s * re);
        let (zr, zi) = (2.0 * zr / span, 2.0 * zi / span);
        mag.push(fs_libm::hypot(zr, zi));
        phase.push(fs_libm::atan2(zi, zr) * (180.0 / std::f64::consts::PI));
    }
    let c1 = mag.first().copied().unwrap_or(f64::NAN);
    let rest: f64 = mag.iter().skip(1).map(|m| m * m).sum();
    let phd = fs_libm::sqrt(rest) / c1;
    let rad = 2.0 * ms - c1 * c1;
    let thd = if rad > 0.0 {
        fs_libm::sqrt(rad) / c1
    } else {
        0.0
    };
    Fourier {
        dc,
        mag,
        phase,
        phd,
        thd,
        run_periods: (t1 - ts) * freq,
    }
}

/// C `%10.3e` with a one-digit exponent where it has a leading zero (` 1.000e+3`,
/// ` 1.287e-12`, `       nan`): LTspice's table format.
fn e3(v: f64) -> String {
    let s = format!("{:>10}", c_e(v, 3));
    match s.rfind('e') {
        Some(p) if s.len() == p + 4 && s.as_bytes()[p + 2] == b'0' => {
            format!("{}{}", &s[..p + 2], &s[p + 3..])
        }
        _ => s,
    }
}

/// C `%.{prec}f`.
fn c_f(v: f64, prec: usize) -> String {
    if v.is_nan() {
        "nan".into()
    } else if v.is_infinite() {
        if v > 0.0 { "inf".into() } else { "-inf".into() }
    } else {
        format!("{v:.prec$}")
    }
}

/// The values of a trace in a transient plot: `V(a)`, `V(a,b)`, `I(dev)` (lower-case lookup).
/// LTspice reports hierarchical names (`V(x1:out)`, `Ix(d1:1)`) as not present.
pub fn trace_values(p: &Plot, text: &str) -> Option<Vec<f64>> {
    let low = text.to_lowercase();
    if low.contains(':') {
        return None;
    }
    let real = |name: &str| -> Option<Vec<f64>> {
        match p.column(name)? {
            Column::Real(v) => Some(v.clone()),
            Column::Complex(_) => None,
        }
    };
    let node = |n: &str| -> Option<Vec<f64>> {
        if n == "0" || n == "gnd" {
            Some(vec![0.0; p.npoints()])
        } else {
            real(&format!("v({n})"))
        }
    };
    if let Some(inner) = low.strip_prefix("v(").and_then(|s| s.strip_suffix(')')) {
        return match inner.split_once(',') {
            Some((a, b)) => {
                let (va, vb) = (node(a)?, node(b)?);
                Some(va.iter().zip(&vb).map(|(x, y)| x - y).collect())
            }
            None => node(inner),
        };
    }
    if low.starts_with("i(") && low.ends_with(')') {
        return real(&low);
    }
    None
}

/// The log block of one trace (without the trailing blank line).
pub fn block_lines(card: &FourCard, trace: &fs_ir::FourTrace, f: &Fourier) -> Vec<String> {
    let mut out = Vec::with_capacity(f.mag.len() + 8);
    out.push(if card.nperiods < 0 {
        format!("N-Period={:.2}", f.run_periods)
    } else {
        format!("N-Period={}", card.nperiods.max(1))
    });
    out.push(format!("Fourier components of {}", trace.text));
    out.push(format!("DC component:{}", g6(f.dc)));
    out.push(String::new());
    out.push("Harmonic\tFrequency\t Fourier \tNormalized\t Phase  \tNormalized".into());
    out.push(" Number \t  [Hz]   \tComponent\t Component\t[degree]\tPhase [deg]".into());
    let (c1, p1) = (f.mag[0], f.phase[0]);
    for (k, (m, p)) in f.mag.iter().zip(&f.phase).enumerate() {
        out.push(format!(
            "{:>5}   \t{}\t{}\t{}\t{:>8}°\t{:>8}°",
            k + 1,
            e3(card.freq * (k + 1) as f64),
            e3(*m),
            e3(m / c1),
            c_f(*p, 2),
            c_f(p - p1, 2)
        ));
    }
    let pf = |thd: f64| match trace.sin_phase {
        Some(phi) => {
            let a = (p1 + 90.0 - phi) * (std::f64::consts::PI / 180.0);
            format!(
                " PF={}",
                g6(fs_libm::cos(a) / fs_libm::sqrt(1.0 + thd * thd))
            )
        }
        None => String::new(),
    };
    out.push(format!(
        "Partial Harmonic Distortion: {}%{}",
        c_f(f.phd * 100.0, 6),
        pf(f.phd)
    ));
    out.push(format!(
        "Total Harmonic Distortion:   {}%{}",
        c_f(f.thd * 100.0, 6),
        pf(f.thd)
    ));
    out
}

/// The `.log` lines of all `.four` cards for one run (`plot`: its transient data, if any).
pub fn log_lines(cards: &[FourCard], plot: Option<&Plot>) -> Vec<String> {
    let mut out = Vec::new();
    if cards.is_empty() {
        return out;
    }
    let Some(p) = plot.filter(|p| p.kind == AnalysisKind::Tran) else {
        out.push("Note: .fourier statements are only valid with a .tran command.".into());
        out.push("      No Fourier analysis performed.".into());
        out.push(String::new());
        return out;
    };
    for card in cards {
        if !card.ignored {
            for tr in &card.traces {
                match trace_values(p, &tr.text) {
                    Some(x) => {
                        let nh = card.nharm.max(1) as usize;
                        let f = analyze(p.x(), &x, card.freq, nh, card.nperiods);
                        out.extend(block_lines(card, tr, &f));
                        out.push(String::new());
                    }
                    None => out.push(format!(
                        ".fourier quantity \"{}\" not present in data.",
                        tr.text
                    )),
                }
            }
        }
        out.push(String::new());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn number_formats() {
        assert_eq!(e3(1000.0), " 1.000e+3");
        assert_eq!(e3(1.287e-12), " 1.287e-12");
        assert_eq!(e3(0.0), " 0.000e+0");
        assert_eq!(e3(f64::NAN), "       nan");
        assert_eq!(e3(8.659e11), " 8.659e+11");
        assert_eq!(c_f(-0.001, 2), "-0.00");
        assert_eq!(format!("{:>8}°", c_f(-289.33, 2)), " -289.33°");
        assert_eq!(c_f(f64::NAN, 6), "nan");
    }

    #[test]
    fn kernels_series_matches_closed_form() {
        for &th in &[0.049, 0.051, 0.3, 2.0, -0.7] {
            let ((a, b), (c, d)) = kernels(th);
            // reference by brute-force midpoint quadrature
            let m = 200_000;
            let (mut r1, mut i1, mut r2, mut i2) = (0.0, 0.0, 0.0, 0.0);
            for j in 0..m {
                let u = (j as f64 + 0.5) / m as f64;
                let (s, co) = (fs_libm::sin(th * u), fs_libm::cos(th * u));
                r1 += co / m as f64;
                i1 += s / m as f64;
                r2 += u * co / m as f64;
                i2 += u * s / m as f64;
            }
            for (x, y) in [(a, r1), (b, i1), (c, r2), (d, i2)] {
                assert!((x - y).abs() < 1e-9, "θ={th}: {x} vs {y}");
            }
        }
    }

    /// Exact cases: a sampled sine/cosine with a DC offset over whole periods on a fine grid.
    #[test]
    fn analytic_tones() {
        let f = 1e3;
        let n = 20_000;
        let t: Vec<f64> = (0..=n).map(|i| 3e-3 * i as f64 / n as f64).collect();
        let x: Vec<f64> = t
            .iter()
            .map(|&t| {
                let w = 2.0 * std::f64::consts::PI * f * t;
                0.5 + fs_libm::sin(w) + 0.25 * fs_libm::cos(3.0 * w)
            })
            .collect();
        let r = analyze(&t, &x, f, 4, 1);
        assert!((r.dc - 0.5).abs() < 1e-9, "{}", r.dc);
        assert!((r.mag[0] - 1.0).abs() < 1e-6, "{}", r.mag[0]);
        assert!((r.phase[0] - 90.0).abs() < 1e-9, "{}", r.phase[0]);
        assert!((r.mag[2] - 0.25).abs() < 1e-6, "{}", r.mag[2]);
        assert!(r.phase[2].abs() < 1e-9, "{}", r.phase[2]);
        assert!(r.mag[1] < 1e-8 && r.mag[3] < 1e-8, "{:?}", r.mag);
        assert!((r.phd - 0.25).abs() < 1e-6 && (r.thd - 0.25).abs() < 1e-6);
        // the whole run (3 periods) gives the same numbers
        let w = analyze(&t, &x, f, 4, -1);
        assert!((w.mag[0] - 1.0).abs() < 1e-6 && (w.run_periods - 3.0).abs() < 1e-12);
    }

    /// A piecewise-linear wave is integrated exactly: a trapezoid pulse (duty 0.3, 1 ns edges).
    #[test]
    fn pwl_exact() {
        let tt = 1e-3;
        let (a, b) = (0.1234e-3, 0.4234e-3);
        let t = vec![0.0, a, a + 1e-9, b + 1e-9, b + 2e-9, tt];
        let x = vec![0.0, 0.0, 1.0, 1.0, 0.0, 0.0];
        let r = analyze(&t, &x, 1e3, 20, 1);
        assert!((r.dc - 0.300001).abs() < 1e-15, "{}", r.dc);
        // c_10 of the trapezoid: 2/(10π) |sin(10π·0.300001)| sinc(10π·1e-6) (exact closed form)
        for k in [1usize, 10, 20] {
            let w = 2.0 * std::f64::consts::PI * 1e3 * k as f64;
            // c_k = 2/T ∫ x e^{iwt}: rising ramp + plateau + falling ramp
            let ramp = |t0: f64, up: bool| {
                let (e1, e2) = kernels(w * 1e-9);
                let (s, c) = (fs_libm::sin(w * t0), fs_libm::cos(w * t0));
                let (pr, pi) = if up { e2 } else { (e1.0 - e2.0, e1.1 - e2.1) };
                (1e-9 * (c * pr - s * pi), 1e-9 * (c * pi + s * pr))
            };
            let (r1, i1) = ramp(a, true);
            let (r3, i3) = ramp(b + 1e-9, false);
            let (p0, p1) = (a + 1e-9, b + 1e-9);
            let r2 = (fs_libm::sin(w * p1) - fs_libm::sin(w * p0)) / w;
            let i2 = (fs_libm::cos(w * p0) - fs_libm::cos(w * p1)) / w;
            let (zr, zi) = (2.0 / tt * (r1 + r2 + r3), 2.0 / tt * (i1 + i2 + i3));
            let m = fs_libm::hypot(zr, zi);
            assert!(
                (r.mag[k - 1] - m).abs() < 1e-12,
                "k={k}: {} vs {m}",
                r.mag[k - 1]
            );
        }
    }

    /// Window longer than the data: clamped, DC removed first (LTspice probe four_l4: half a
    /// period of -sin gives c1 = 1 - 8/π², c3 = 8/(3π²)).
    #[test]
    fn clamped_window_subtracts_dc() {
        let n = 20_000;
        let t: Vec<f64> = (0..=n).map(|i| 0.5e-3 * i as f64 / n as f64).collect();
        let x: Vec<f64> = t
            .iter()
            .map(|&t| -fs_libm::sin(2.0 * std::f64::consts::PI * 1e3 * t))
            .collect();
        let r = analyze(&t, &x, 1e3, 3, 1);
        let pi2 = std::f64::consts::PI * std::f64::consts::PI;
        assert!((r.dc + 2.0 / std::f64::consts::PI).abs() < 1e-8, "{}", r.dc);
        assert!((r.mag[0] - (1.0 - 8.0 / pi2)).abs() < 1e-7, "{}", r.mag[0]);
        assert!((r.mag[1] - 4.0 / (3.0 * std::f64::consts::PI)).abs() < 1e-7);
        assert!((r.mag[2] - 8.0 / (3.0 * pi2)).abs() < 1e-7, "{}", r.mag[2]);
    }

    #[test]
    fn zero_signal_prints_nan_like_ltspice() {
        let t = vec![0.0, 1e-3, 2e-3];
        let x = vec![0.0; 3];
        let r = analyze(&t, &x, 1e3, 2, 1);
        let card = FourCard {
            freq: 1e3,
            nharm: 2,
            nperiods: 1,
            ignored: false,
            traces: vec![],
            loc: None,
        };
        let tr = fs_ir::FourTrace {
            text: "V(z)".into(),
            sin_phase: None,
        };
        let l = block_lines(&card, &tr, &r);
        assert_eq!(l[2], "DC component:0");
        assert_eq!(
            l[6],
            "    1   \t 1.000e+3\t 0.000e+0\t       nan\t    0.00°\t    0.00°"
        );
        assert_eq!(l[8], "Partial Harmonic Distortion: nan%");
        assert_eq!(l[9], "Total Harmonic Distortion:   0.000000%");
    }
}
