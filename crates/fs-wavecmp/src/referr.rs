//! Waveform error of a transient run against a converged reference (D35 accuracy contract)
//! Used by the `fasterr` example and the reference gate `xtask fsref`.
//!
//! Every signal of the reference's first transient plot that the run also has, sampled by linear
//! interpolation at [`N`] uniform instants over the common time span. Per signal, with
//! `scale = max(span_ref, 1e-3 * max|ref|, floor)` (floor 1 mV for `v(...)`, 1 uA otherwise):
//! `rms` = RMS error / scale, `max` = max error / scale (both on the grid), `mean` = error of the
//! time-average over the second half of the common span / scale, `pp` = error of the
//! peak-to-peak over the second half / scale (the stable measures for switching/chaotic signals;
//! both EXACT for the linear interpolant of each raw's own points: trapezoid integral and
//! extrema of the native points, no grid, so switching edges are not aliased; adopted after a probe
//! found the grid mean at 1.5e-3 where the exact error is 7e-6), `init` = error at the first common
//! instant / scale (the operating point or initial state: a reference that settled in another
//! state is not a reference of the run). Aggregates: p50 / p90 / max over
//! signals and the index of the worst signal (never a name).

use crate::stream::RawIndex;
use crate::{Wave, waves_from_raw};
use std::path::Path;

/// Uniform sample instants over the common span.
pub const N: usize = 20_000;

/// p50 / p90 / max over signals of one measure, and the reference index of the worst signal.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Agg {
    pub p50: f64,
    pub p90: f64,
    pub max: f64,
    pub arg: usize,
}

/// Errors of one run against the reference.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RefErr {
    /// Points of the run.
    pub points: usize,
    /// Fraction of the reference's time span both cover.
    pub cover: f64,
    /// Signals compared, and reference signals skipped (non-finite reference values).
    pub signals: usize,
    pub skipped: usize,
    pub rms: Agg,
    pub max: Agg,
    pub mean: Agg,
    pub pp: Agg,
    pub init: Agg,
}

impl RefErr {
    /// One JSON object (no label); NaN as `null`, infinity as `1e999`.
    pub fn to_json_fields(&self) -> String {
        let mut out = format!(
            "\"points\":{},\"cover\":{:.6},\"signals\":{},\"skipped\":{}",
            self.points, self.cover, self.signals, self.skipped
        );
        for (key, a) in [
            ("rms", &self.rms),
            ("max", &self.max),
            ("mean", &self.mean),
            ("pp", &self.pp),
            ("init", &self.init),
        ] {
            out.push_str(&format!(
                ",\"{key}\":[{:.4e},{:.4e},{:.4e}],\"{key}_arg\":{}",
                a.p50, a.p90, a.max, a.arg
            ));
        }
        out.replace("NaN", "null").replace("inf", "1e999")
    }
}

/// The first transient plot of a raw file, with `|t|` (LTspice may mark points with a negative
/// time).
pub fn load_tran(bytes: &[u8]) -> Result<Wave, String> {
    let mut v = waves_from_raw(bytes)?;
    if v.is_empty() {
        return Err("no transient plot".into());
    }
    let mut w = v.swap_remove(0);
    if w.t.is_empty() {
        return Err("empty transient plot".into());
    }
    for t in &mut w.t {
        *t = t.abs();
    }
    Ok(w)
}

/// Linear interpolation of (t, x) at the ascending instants `g`.
fn sample(t: &[f64], x: &[f64], g: &[f64]) -> Vec<f64> {
    let mut out = Vec::with_capacity(g.len());
    let mut k = 0usize;
    for &tg in g {
        while k + 1 < t.len() && t[k + 1] < tg {
            k += 1;
        }
        let v = if k + 1 >= t.len() {
            x[t.len() - 1]
        } else {
            let (t0, t1) = (t[k], t[k + 1]);
            if t1 > t0 && tg >= t0 {
                let a = ((tg - t0) / (t1 - t0)).min(1.0);
                x[k] + a * (x[k + 1] - x[k])
            } else if tg < t0 {
                x[k]
            } else {
                x[k + 1]
            }
        };
        out.push(v);
    }
    out
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    let i = ((v.len() - 1) as f64 * p).round() as usize;
    v[i]
}

fn agg(m: &[(f64, usize)]) -> Agg {
    let mut v: Vec<f64> = m.iter().map(|x| x.0).collect();
    let arg = m
        .iter()
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .map_or(0, |x| x.1);
    let p50 = pct(&mut v, 0.5);
    let p90 = pct(&mut v, 0.9);
    Agg {
        p50,
        p90,
        max: v.last().copied().unwrap_or(f64::NAN),
        arg,
    }
}

/// The common window of a reference and a run, its uniform grid and the start of its second half.
struct Grid {
    lo: f64,
    hi: f64,
    mid: f64,
    cover: f64,
    g: Vec<f64>,
}

impl Grid {
    fn new(rt: &[f64], wt: &[f64]) -> Result<Grid, String> {
        let (Some(&r0), Some(&r1), Some(&w0), Some(&w1)) =
            (rt.first(), rt.last(), wt.first(), wt.last())
        else {
            return Err("empty plot".into());
        };
        let (lo, hi) = (r0.max(w0), r1.min(w1));
        let cover = if r1 > r0 { (hi - lo) / (r1 - r0) } else { 0.0 };
        if hi <= lo {
            return Err("no common span".into());
        }
        let g = (0..N)
            .map(|i| lo + (hi - lo) * i as f64 / (N - 1) as f64)
            .collect();
        Ok(Grid {
            lo,
            hi,
            mid: lo + 0.5 * (hi - lo),
            cover,
            g,
        })
    }
}

/// Value of the linear interpolant of (t, x) at `tq` (constant beyond the ends; at a repeated
/// instant the last point there, the value the waveform continues from).
fn interp(t: &[f64], x: &[f64], tq: f64) -> f64 {
    let k = t.partition_point(|&v| v <= tq);
    if k == 0 {
        x[0]
    } else if k >= t.len() {
        x[t.len() - 1]
    } else {
        // t[k - 1] <= tq < t[k]
        let t0 = t[k - 1];
        x[k - 1] + (tq - t0) / (t[k] - t0) * (x[k] - x[k - 1])
    }
}

/// Exact time-average and peak-to-peak of the linear interpolant of (t, x) over `[a, b]`
/// (`a < b`): the trapezoid integral and the extrema over the raw's own points inside the
/// window plus the interpolated values at its ends. No grid, so no aliasing of switching edges
/// (a 10k-sample grid mean was 1.5e-3 where the exact error is 7e-6). A non-finite
/// value inside the window makes both non-finite.
fn window_stats(t: &[f64], x: &[f64], a: f64, b: f64) -> (f64, f64) {
    let (ya, yb) = (interp(t, x, a), interp(t, x, b));
    let (mut lo, mut hi) = (ya.min(yb), ya.max(yb));
    let mut bad = !(ya.is_finite() && yb.is_finite());
    let mut area = 0.0f64;
    // the piece before the first point (constant extension)
    let mut tp = a;
    let mut yp = ya;
    let first = t.partition_point(|&v| v <= a);
    for k in first..t.len() {
        if t[k] >= b {
            break;
        }
        let y = x[k];
        bad |= !y.is_finite();
        lo = lo.min(y);
        hi = hi.max(y);
        if t[k] > tp {
            area += (t[k] - tp) * 0.5 * (yp + y);
            tp = t[k];
        }
        yp = y;
    }
    area += (b - tp) * 0.5 * (yp + yb);
    if bad {
        return (f64::NAN, f64::NAN);
    }
    (area / (b - a), hi - lo)
}

/// Per-signal measures, accumulated over signals (whole raws or streamed batches).
#[derive(Default)]
struct Acc {
    m: [Vec<(f64, usize)>; 5],
    skipped: usize,
}

impl Acc {
    /// Signal `si` (reference index, axis excluded) named `name`: reference (rt, xr), run (wt, xw).
    #[allow(clippy::too_many_arguments)]
    fn add(
        &mut self,
        gr: &Grid,
        si: usize,
        name: &str,
        rt: &[f64],
        xr: &[f64],
        wt: &[f64],
        xw: &[f64],
    ) {
        let g = &gr.g;
        let xr_g = sample(rt, xr, g);
        let (mr, pr) = window_stats(rt, xr, gr.mid, gr.hi);
        if xr_g.iter().any(|v| !v.is_finite()) || !mr.is_finite() {
            self.skipped += 1;
            return;
        }
        let xw_g = sample(wt, xw, g);
        let (mut mn, mut mx, mut ma) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64);
        for &v in &xr_g {
            mn = mn.min(v);
            mx = mx.max(v);
            ma = ma.max(v.abs());
        }
        let floor = if name.starts_with("v(") { 1e-3 } else { 1e-6 };
        let scale = (mx - mn).max(1e-3 * ma).max(floor);
        let (mut se, mut me) = (0.0f64, 0.0f64);
        for (a, b) in xw_g.iter().zip(&xr_g) {
            let d = a - b;
            se += d * d;
            me = if d.is_finite() {
                me.max(d.abs())
            } else {
                f64::INFINITY
            };
        }
        let rms = (se / N as f64).sqrt() / scale;
        let (mw, pw) = window_stats(wt, xw, gr.mid, gr.hi);
        let rms = if rms.is_finite() { rms } else { f64::INFINITY };
        // a non-finite run value is an infinite error, never a small one
        let fin = |e: f64| if e.is_nan() { f64::INFINITY } else { e };
        self.m[0].push((rms, si));
        self.m[1].push((fin(me / scale), si));
        self.m[2].push((fin((mw - mr).abs() / scale), si));
        self.m[3].push((fin((pw - pr).abs() / scale), si));
        self.m[4].push((fin((xw_g[0] - xr_g[0]).abs() / scale), si));
    }

    fn finish(self, points: usize, cover: f64) -> RefErr {
        let m = &self.m;
        RefErr {
            points,
            cover,
            signals: m[0].len(),
            skipped: self.skipped,
            rms: agg(&m[0]),
            max: agg(&m[1]),
            mean: agg(&m[2]),
            pp: agg(&m[3]),
            init: agg(&m[4]),
        }
    }
}

/// Errors of `w` against the reference `r` (both from [`load_tran`]).
pub fn ref_error(r: &Wave, w: &Wave) -> Result<RefErr, String> {
    let gr = Grid::new(&r.t, &w.t)?;
    let mut acc = Acc::default();
    for (si, name) in r.names.iter().enumerate() {
        let Some(wi) = w.names.iter().position(|n| n == name) else {
            continue;
        };
        acc.add(&gr, si, name, &r.t, &r.cols[si], &w.t, &w.cols[wi]);
    }
    debug_assert!(gr.lo < gr.hi);
    Ok(acc.finish(w.t.len(), gr.cover))
}

/// One run to measure with [`ref_errors_streamed`]: its raw, and optionally the only signal
/// names to compare (e.g. the signals of LTspice's raw).
pub struct RunSel<'a> {
    pub path: &'a Path,
    pub only: Option<&'a [String]>,
}

/// [`ref_error`] of every run in `runs` against the reference raw, streamed (bounded memory):
/// the first transient plot's time axes are read once, then the signals in batches of at most
/// `budget` bytes of reference plus run columns (at least one signal per batch); the reference
/// is read once per batch for all runs. Results equal [`ref_error`] on the fully loaded raws
/// (tested). Raws [`RawIndex`] cannot index (ASCII) are loaded whole. Outer `Err`: the
/// reference is unusable; inner: that run is.
pub fn ref_errors_streamed(
    reference: &Path,
    runs: &[RunSel],
    budget: usize,
) -> Result<Vec<Result<RefErr, String>>, String> {
    let whole = |p: &Path| -> Result<Wave, String> {
        let b = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        load_tran(&b)
    };
    let filt = |w: Wave, only: Option<&[String]>| match only {
        None => w,
        Some(names) => {
            let keep: Vec<usize> = (0..w.names.len())
                .filter(|&i| names.contains(&w.names[i]))
                .collect();
            Wave {
                t: w.t,
                names: keep.iter().map(|&i| w.names[i].clone()).collect(),
                cols: keep.iter().map(|&i| w.cols[i].clone()).collect(),
                compressed: w.compressed,
            }
        }
    };
    let Ok(ri) = RawIndex::open(reference).and_then(|ri| {
        if ri.is_tran() && !ri.complex {
            Ok(ri)
        } else {
            Err("not indexable".into())
        }
    }) else {
        let rw = whole(reference)?;
        return Ok(runs
            .iter()
            .map(|r| whole(r.path).and_then(|w| ref_error(&rw, &filt(w, r.only))))
            .collect());
    };
    let rt_all = ri.read_cols(&[0])?.pop().ok_or("reference axis")?;
    let (ra, rb) = ri.plots(&rt_all)[0];
    let rt = &rt_all[ra..rb];
    if rt.is_empty() {
        return Err("empty transient plot".into());
    }
    enum Src {
        Idx {
            ix: RawIndex,
            t: Vec<f64>,
            a: usize,
            b: usize,
        },
        Whole(Wave),
    }
    struct Run<'a> {
        src: Src,
        only: Option<&'a [String]>,
        gr: Grid,
        acc: Acc,
    }
    let mut out: Vec<Result<Run, String>> = Vec::new();
    for r in runs {
        out.push((|| {
            let src = match RawIndex::open(r.path) {
                Ok(ix) if ix.is_tran() && !ix.complex => {
                    let t = ix.read_cols(&[0])?.pop().ok_or("run axis")?;
                    let (a, b) = ix.plots(&t)[0];
                    if a == b {
                        return Err("empty transient plot".to_string());
                    }
                    Src::Idx { ix, t, a, b }
                }
                _ => Src::Whole(whole(r.path)?),
            };
            let wt = match &src {
                Src::Idx { t, a, b, .. } => &t[*a..*b],
                Src::Whole(w) => &w.t[..],
            };
            let gr = Grid::new(rt, wt)?;
            Ok(Run {
                src,
                only: r.only,
                gr,
                acc: Acc::default(),
            })
        })());
    }
    // the run's column index of a reference signal name (`Idx`: raw variable index; `Whole`:
    // column index), honouring `only`
    let pos = |run: &Run, name: &String| -> Option<usize> {
        if run.only.is_some_and(|o| !o.contains(name)) {
            return None;
        }
        match &run.src {
            Src::Idx { ix, .. } => ix.names[1..].iter().position(|n| n == name).map(|j| j + 1),
            Src::Whole(w) => w.names.iter().position(|n| n == name),
        }
    };
    let maxrun = out
        .iter()
        .flatten()
        .map(|r| match &r.src {
            Src::Idx { ix, .. } => ix.npoints,
            Src::Whole(_) => 0,
        })
        .max()
        .unwrap_or(0);
    let per = 8 * (ri.npoints + maxrun).max(1);
    let k = (budget / per).max(1);
    let sig: Vec<usize> = (1..ri.names.len()).collect();
    for batch in sig.chunks(k) {
        let want: Vec<usize> = batch
            .iter()
            .copied()
            .filter(|&i| out.iter().flatten().any(|r| pos(r, &ri.names[i]).is_some()))
            .collect();
        if want.is_empty() {
            continue;
        }
        let rc = ri.read_cols(&want)?;
        for slot in out.iter_mut() {
            let Ok(run) = slot else { continue };
            let pairs: Vec<(usize, usize)> = want
                .iter()
                .enumerate()
                .filter_map(|(m, &i)| pos(run, &ri.names[i]).map(|j| (m, j)))
                .collect();
            if pairs.is_empty() {
                continue;
            }
            let Run { src, gr, acc, .. } = run;
            match src {
                Src::Idx { ix, t, a, b } => {
                    let jidx: Vec<usize> = pairs.iter().map(|p| p.1).collect();
                    let wc = match ix.read_cols(&jidx) {
                        Ok(c) => c,
                        Err(e) => {
                            *slot = Err(e);
                            continue;
                        }
                    };
                    for (c, &(m, _)) in pairs.iter().enumerate() {
                        let i = want[m];
                        acc.add(
                            gr,
                            i - 1,
                            &ri.names[i],
                            rt,
                            &rc[m][ra..rb],
                            &t[*a..*b],
                            &wc[c][*a..*b],
                        );
                    }
                }
                Src::Whole(w) => {
                    for &(m, j) in &pairs {
                        let i = want[m];
                        acc.add(
                            gr,
                            i - 1,
                            &ri.names[i],
                            rt,
                            &rc[m][ra..rb],
                            &w.t,
                            &w.cols[j],
                        );
                    }
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|r| {
            r.map(|run| {
                let points = match &run.src {
                    Src::Idx { a, b, .. } => b - a,
                    Src::Whole(w) => w.t.len(),
                };
                run.acc.finish(points, run.gr.cover)
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wave(t: Vec<f64>, x: Vec<f64>) -> Wave {
        Wave {
            t,
            names: vec!["v(a)".into()],
            cols: vec![x],
            compressed: false,
        }
    }

    #[test]
    fn identical_is_zero_and_offset_is_seen() {
        let t: Vec<f64> = (0..101).map(|i| i as f64 * 1e-3).collect();
        let x: Vec<f64> = t.iter().map(|t| (t * 50.0).sin()).collect();
        let r = wave(t.clone(), x.clone());
        let e = ref_error(&r, &r).unwrap();
        assert_eq!((e.signals, e.rms.max, e.mean.max), (1, 0.0, 0.0));
        let w = wave(t, x.iter().map(|v| v + 0.01).collect());
        let e = ref_error(&r, &w).unwrap();
        let span = 2.0; // sin over 5 rad: span close to 2
        assert!(
            e.mean.max > 0.004 && e.mean.max < 0.01 / span * 1.2,
            "{e:?}"
        );
        assert!(e.pp.max < 1e-12);
        assert!(e.init.max > 0.004, "{e:?}");
    }

    #[test]
    fn nan_run_is_infinite_error() {
        let t: Vec<f64> = (0..11).map(|i| i as f64).collect();
        let r = wave(t.clone(), t.clone());
        let mut x = t.clone();
        x[7] = f64::NAN;
        let e = ref_error(&r, &wave(t, x)).unwrap();
        assert!(e.max.max.is_infinite() && e.rms.max.is_infinite());
    }
    #[test]
    fn exact_mean_does_not_alias_switching_edges() {
        // a 1 MHz square wave with 1 ns edges over 1 ms (2k edges): the reference and a run
        // sampled at other instants have the same exact mean; a 20k grid aliases the edges
        let sq = |dt: f64, off: f64| {
            let (mut t, mut x) = (vec![0.0], vec![0.0]);
            for k in 0..1000 {
                let t0 = k as f64 * 1e-6 + off;
                for (a, v) in [(0.0, 0.0), (1e-9, 1.0), (0.5e-6, 1.0), (0.5e-6 + 1e-9, 0.0)] {
                    t.push(t0 + a + dt);
                    x.push(v);
                }
            }
            t.push(1e-3 + 2e-6);
            x.push(0.0);
            (t, x)
        };
        let (rt, rx) = sq(0.0, 1e-9);
        let (wt, wx) = sq(0.0, 1e-9);
        let r = wave(rt.clone(), rx.clone());
        let e = ref_error(&r, &wave(wt, wx)).unwrap();
        assert_eq!((e.mean.max, e.pp.max), (0.0, 0.0));
        // exact average of the square wave over its second half: 0.5 within edge effects
        let (m, pp) = window_stats(&rt, &rx, 0.5e-3, 1e-3);
        assert!((m - 0.5).abs() < 2e-3 && pp == 1.0, "{m} {pp}");
        // the same run with an extra point on every flat top (no waveform change) is exact too
        let (mut t2, mut x2) = (Vec::new(), Vec::new());
        for i in 0..rt.len() {
            t2.push(rt[i]);
            x2.push(rx[i]);
            if i + 1 < rt.len() && rx[i] == rx[i + 1] && rt[i + 1] > rt[i] {
                t2.push(0.5 * (rt[i] + rt[i + 1]));
                x2.push(rx[i]);
            }
        }
        let e = ref_error(&r, &wave(t2, x2)).unwrap();
        assert!(e.mean.max < 1e-12 && e.pp.max == 0.0, "{e:?}");
    }

    #[test]
    fn window_stats_piecewise_linear() {
        // ramp 0..1 over [0, 1], then flat: average over [0.5, 2] = (0.375 + 1.0) / 1.5
        let t = [0.0, 1.0, 1.0, 3.0];
        let x = [0.0, 1.0, 1.0, 1.0];
        let (m, pp) = window_stats(&t, &x, 0.5, 2.0);
        assert!((m - 1.375 / 1.5).abs() < 1e-15 && (pp - 0.5).abs() < 1e-15);
        let (m, _) = window_stats(&t, &[0.0, 1.0, f64::NAN, 1.0], 0.5, 2.0);
        assert!(m.is_nan());
    }

    /// A transient raw (stepped when `steps > 1`, the axis restarting per step): `n` points over
    /// 1 ms per step, values `f(step, column, t)`.
    fn write(
        path: &Path,
        names: &[&str],
        steps: usize,
        n: usize,
        double: bool,
        f: impl Fn(usize, usize, f64) -> f64,
    ) {
        use fs_out::{AnalysisKind, Column, raw};
        let mut vars = vec![("time".to_string(), "time".to_string())];
        vars.extend(names.iter().map(|s| (s.to_string(), "voltage".to_string())));
        let mut h = raw::RawHeader::for_kind(AnalysisKind::Tran, "t", "d", vars);
        h.stepped = steps > 1;
        h.double = double;
        let mut cols = vec![Column::Real(vec![]); names.len() + 1];
        for k in 0..steps {
            for p in 0..n {
                // uneven spacing: native points matter for the exact measures
                let u = p as f64 / (n - 1) as f64;
                let t = 1e-3 * u * u;
                for (c, col) in cols.iter_mut().enumerate() {
                    if let Column::Real(v) = col {
                        v.push(if c == 0 { t } else { f(k, c, t) });
                    }
                }
            }
        }
        let mut b = std::fs::File::create(path).expect("create");
        raw::write_raw(&mut b, &h, &cols).expect("write");
    }

    #[test]
    fn streamed_equals_whole() {
        let dir = std::env::temp_dir().join(format!("fswc-referr-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let (rp, wp, lp) = (dir.join("r.raw"), dir.join("w.raw"), dir.join("l.raw"));
        let sq = |c: usize, t: f64| {
            let ph = (t * 1e5 * c as f64).fract();
            if ph < 0.5 { c as f64 } else { -0.3 * c as f64 }
        };
        write(
            &rp,
            &["V(a)", "v(b)", "I(R1)", "v(c)"],
            2,
            4001,
            true,
            |_, c, t| sq(c, t),
        );
        // run: other order, one signal missing, one extra, other grid, float32, steps ignored
        write(
            &wp,
            &["v(c)", "extra", "v(a)", "i(r1)"],
            3,
            1501,
            false,
            |k, c, t| {
                let c = [0, 4, 9, 1, 3][c];
                sq(c, t * 1.001) + 1e-3 * k as f64
            },
        );
        write(&lp, &["v(a)", "v(c)"], 1, 777, true, |_, c, t| {
            sq(c * 3 - 2, t) * 0.99
        });
        let load = |p: &Path| load_tran(&std::fs::read(p).expect("read")).expect("parse");
        let (rw, ww, lw) = (load(&rp), load(&wp), load(&lp));
        let lt_names = lw.names.clone();
        let want = [
            ref_error(&rw, &ww).expect("w"),
            ref_error(&rw, &lw).expect("l"),
            ref_error(&rw, &{
                let keep: Vec<usize> = (0..ww.names.len())
                    .filter(|&i| lt_names.contains(&ww.names[i]))
                    .collect();
                Wave {
                    t: ww.t.clone(),
                    names: keep.iter().map(|&i| ww.names[i].clone()).collect(),
                    cols: keep.iter().map(|&i| ww.cols[i].clone()).collect(),
                    compressed: ww.compressed,
                }
            })
            .expect("w on l"),
        ];
        assert_eq!(
            (want[0].signals, want[1].signals, want[2].signals),
            (3, 2, 2)
        );
        assert!(want[0].mean.max > 0.0 && want[0].pp.max > 0.0);
        for budget in [1, 1 << 30] {
            let runs = [
                RunSel {
                    path: &wp,
                    only: None,
                },
                RunSel {
                    path: &lp,
                    only: None,
                },
                RunSel {
                    path: &wp,
                    only: Some(&lt_names),
                },
            ];
            let got = ref_errors_streamed(&rp, &runs, budget).expect("streamed");
            for (g, w) in got.iter().zip(&want) {
                assert_eq!(g.as_ref().expect("run"), w, "budget {budget}");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
