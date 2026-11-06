//! Point density against LTspice's TRUE step counts (report-only dry run).
//!
//! LTspice writes its transient raw compressed by default (`plotwinsize` 300): its rows are a
//! subset of its accepted time points, so the density rule of [`crate::compare`] counts fewer
//! LTspice points than it took and is more lenient than the rule says (never stricter). The
//! true axis comes from an LTspice run of the same deck with `.options plotwinsize=0`
//! (LTspice's .log prints no step count), made in ONE LTspice session together with a default
//! (compressed) run of the same deck, stored as an *axis file*: `b"FSLTAXIS2\n"`, `u64` step
//! count, per `.step` point a `u64` count and that many `f64` times of the plotwinsize=0 run, then
//! a `u64` count and that many `f64` rows of the default run (|t| as stored in the raw, split
//! where the axis decreases, as `fs_out::raw::read_raw`; all little endian). `FSLTAXIS1` (axis
//! only) is refused: it carries no same-session rows.
//!
//! [`density_true`] evaluates the same rule (same windows over the same common span, same
//! `dens_min` / `dens_ratio`, [`crate::density_score`]) with the true LTspice counts and reports
//! old and new scores per judged window. It never changes a [`crate::Report`] or a verdict.
//!
//! Guard: the axis must have the `.step` count of the LTspice raw; otherwise it is not used
//! (`unusable` with the reason). The LTspice raw's rows (a fixture from an older session) are
//! never required to lie on the axis. Measured on LTspice 17.2.4
//! (public decks): the default run reproduces the fixture rows exactly, but in 84 decks some
//! compressed rows are not on the plotwinsize=0 axis of the SAME session (up to 23 % of t), so
//! plotwinsize=0 does not only add rows. That same-session offset is reported (`rows_off`,
//! `rows_off_rel`), not used as a guard.

use std::cmp::Ordering;

use crate::{Tol, Wave, count_in, density_score, fmax, fmin, window_bounds};

const MAGIC: &[u8] = b"FSLTAXIS2\n";

/// One `.step` point of an axis file: the true LTspice time points (plotwinsize=0 run) and the
/// compressed rows of the default run from the same LTspice session.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisStep {
    pub axis: Vec<f64>,
    pub rows: Vec<f64>,
}

/// Parse an axis file (see the module doc).
pub fn read_axis(b: &[u8]) -> Result<Vec<AxisStep>, String> {
    if b.starts_with(b"FSLTAXIS1\n") {
        return Err("ltaxis: FSLTAXIS1 has no same-session rows: regenerate it".into());
    }
    let rest = b.strip_prefix(MAGIC).ok_or("ltaxis: bad magic")?;
    let mut pos = 0usize;
    let u64_at = |pos: &mut usize| -> Result<u64, String> {
        let s = rest.get(*pos..*pos + 8).ok_or("ltaxis: truncated")?;
        *pos += 8;
        Ok(u64::from_le_bytes(s.try_into().expect("8 bytes")))
    };
    let nsteps = u64_at(&mut pos)?;
    let times = |pos: &mut usize| -> Result<Vec<f64>, String> {
        let n = usize::try_from(u64_at(pos)?).map_err(|_| "ltaxis: count")?;
        let len = n.checked_mul(8).ok_or("ltaxis: count")?;
        let end = pos.checked_add(len).ok_or("ltaxis: count")?;
        let s = rest.get(*pos..end).ok_or("ltaxis: truncated")?;
        *pos = end;
        let t: Vec<f64> = s
            .chunks_exact(8)
            .map(|c| f64::from_le_bytes(c.try_into().expect("8 bytes")))
            .collect();
        if t.windows(2).any(|w| {
            !matches!(
                w[0].partial_cmp(&w[1]),
                Some(Ordering::Less | Ordering::Equal)
            )
        }) {
            return Err("ltaxis: time not ascending".into());
        }
        Ok(t)
    };
    let mut out = vec![];
    for _ in 0..nsteps {
        let axis = times(&mut pos)?;
        let rows = times(&mut pos)?;
        out.push(AxisStep { axis, rows });
    }
    if pos != rest.len() {
        return Err("ltaxis: trailing bytes".into());
    }
    Ok(out)
}

/// Write an axis file (tests and tools).
pub fn write_axis(steps: &[AxisStep]) -> Vec<u8> {
    let mut b = MAGIC.to_vec();
    b.extend_from_slice(&(steps.len() as u64).to_le_bytes());
    for s in steps.iter().flat_map(|s| [&s.axis, &s.rows]) {
        b.extend_from_slice(&(s.len() as u64).to_le_bytes());
        for t in s {
            b.extend_from_slice(&t.to_le_bytes());
        }
    }
    b
}

/// One judged window (LTspice took at least `dens_min` points by either count).
#[derive(Clone, Debug, PartialEq)]
pub struct DensWin {
    pub step: usize,
    pub t0: f64,
    pub t1: f64,
    /// LTspice raw rows (compressed), LTspice true points, engine points.
    pub lt_rows: usize,
    pub lt_true: usize,
    pub en: usize,
    /// Score with the rows (today's rule) and with the true points; `None`: not judged.
    pub old: Option<f64>,
    pub new: Option<f64>,
}

/// The report-only density evaluation with true LTspice counts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DensTrue {
    /// Why the axis was not used (step count or subset guard); `None`: used.
    pub unusable: Option<String>,
    /// Over the compared span, all steps: LTspice rows, LTspice true points, engine points.
    pub lt_rows: usize,
    pub lt_true: usize,
    pub en: usize,
    /// Windows with a score > 1 by today's rule / with true counts.
    pub old_flagged: usize,
    pub new_flagged: usize,
    pub old_max: f64,
    pub new_max: f64,
    /// Same-session compressed rows not on the true axis (exact times), all steps, and their
    /// largest offset to the nearest axis point relative to |t|. Report-only (module doc).
    pub rows_off: usize,
    pub rows_off_rel: f64,
    /// Every judged window (either score present).
    pub windows: Vec<DensWin>,
}

impl DensTrue {
    /// Flagged by the true counts but not by today's rule.
    pub fn newly_flagged(&self) -> bool {
        self.unusable.is_none() && self.new_flagged > 0 && self.old_flagged == 0
    }
}

/// Evaluate the density rule of [`crate::compare`] with the true LTspice axis (`steps[k]` for
/// `.step` point `k` of `lt`). Report-only.
pub fn density_true(lt: &[Wave], en: &[Wave], steps: &[AxisStep], tol: &Tol) -> DensTrue {
    let mut d = DensTrue::default();
    if steps.len() != lt.len() {
        d.unusable = Some(format!(
            "ltaxis steps {} vs LTspice raw steps {}",
            steps.len(),
            lt.len()
        ));
        return d;
    }
    for s in steps {
        for &t in &s.rows {
            let ax = &s.axis;
            let i = ax.partition_point(|&a| a < t);
            if ax.get(i) == Some(&t) {
                continue;
            }
            d.rows_off += 1;
            let near = [i.checked_sub(1), Some(i)]
                .into_iter()
                .flatten()
                .filter_map(|j| ax.get(j))
                .map(|&a| (a - t).abs())
                .fold(f64::INFINITY, fmin);
            let rel = if t != 0.0 {
                near / t.abs()
            } else {
                f64::INFINITY
            };
            d.rows_off_rel = fmax(d.rows_off_rel, rel);
        }
    }
    let nw = tol.windows.max(1);
    for (step, ((l, e), s)) in lt.iter().zip(en).zip(steps).enumerate() {
        let ax = &s.axis;
        // the span and windows of compare_plot
        if l.t.len() < 2 || e.t.len() < 2 {
            continue;
        }
        let ta = fmax(l.t[0], e.t[0]);
        let tb = fmin(l.t[l.t.len() - 1], e.t[e.t.len() - 1]);
        if tb <= ta {
            continue;
        }
        d.lt_rows += count_in(&l.t, ta, tb, true);
        d.lt_true += count_in(ax, ta, tb, true);
        d.en += count_in(&e.t, ta, tb, true);
        for k in 0..nw {
            let (a, b) = window_bounds(ta, tb, nw, k);
            let last = k + 1 == nw;
            let (nr, nt, ne) = (
                count_in(&l.t, a, b, last),
                count_in(ax, a, b, last),
                count_in(&e.t, a, b, last),
            );
            let (old, new) = (density_score(nr, ne, tol), density_score(nt, ne, tol));
            if old.is_none() && new.is_none() {
                continue;
            }
            for (s, n, m) in [
                (old, &mut d.old_flagged, &mut d.old_max),
                (new, &mut d.new_flagged, &mut d.new_max),
            ] {
                if let Some(s) = s {
                    *m = fmax(*m, s);
                    if s > 1.0 {
                        *n += 1;
                    }
                }
            }
            d.windows.push(DensWin {
                step,
                t0: a,
                t1: b,
                lt_rows: nr,
                lt_true: nt,
                en: ne,
                old,
                new,
            });
        }
    }
    d
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Kind, compare};

    fn wave(t: Vec<f64>, compressed: bool) -> Wave {
        let x: Vec<f64> = t.iter().map(|&s| (s * 7.0).sin()).collect();
        Wave {
            t,
            names: vec!["v(a)".into()],
            cols: vec![x],
            compressed,
        }
    }
    fn grid(n: usize, t1: f64) -> Vec<f64> {
        (0..=n).map(|k| t1 * k as f64 / n as f64).collect()
    }

    #[test]
    fn axis_round_trip_and_rejects() {
        let st = |axis: Vec<f64>, rows: Vec<f64>| AxisStep { axis, rows };
        let a = vec![
            st(grid(10, 1.0), vec![0.0, 1.0]),
            st(vec![0.0, 0.5, 1.0], vec![]),
        ];
        let b = write_axis(&a);
        assert_eq!(read_axis(&b).unwrap(), a);
        assert!(read_axis(&b[..b.len() - 1]).is_err());
        assert!(read_axis(b"FSLTAXIS0\n").is_err());
        let v1 = read_axis(b"FSLTAXIS1\n\0\0\0\0\0\0\0\0").unwrap_err();
        assert!(v1.contains("same-session"), "{v1}");
        let mut extra = b.clone();
        extra.push(0);
        assert!(read_axis(&extra).is_err());
        assert!(read_axis(&write_axis(&[st(vec![1.0, 0.5], vec![])])).is_err());
        assert!(read_axis(&write_axis(&[st(vec![0.5], vec![1.0, 0.5])])).is_err());
    }

    /// LTspice rows 1 of 8 true points: today's rule passes (rows 401 vs fs 401), the true
    /// counts (3201 vs 401) flag every window; the old score is the gated rule's own score.
    #[test]
    fn true_counts_flag_what_rows_hide() {
        let truth = grid(3200, 1.0);
        let rows: Vec<f64> = truth.iter().step_by(8).copied().collect();
        let lt = [wave(rows, true)];
        let en = [wave(grid(400, 1.0), false)];
        let tol = Tol {
            windows: 4,
            ..Tol::default()
        };
        let ax = AxisStep {
            axis: truth.clone(),
            rows: lt[0].t.clone(),
        };
        let d = density_true(&lt, &en, &[ax], &tol);
        assert_eq!(d.unusable, None);
        assert_eq!((d.rows_off, d.rows_off_rel), (0, 0.0));
        assert_eq!((d.lt_rows, d.lt_true, d.en), (401, 3201, 401));
        assert_eq!((d.old_flagged, d.new_flagged, d.windows.len()), (0, 4, 4));
        assert!(d.newly_flagged());
        assert!(d.new_max > 1.9 && d.new_max < 2.1, "{}", d.new_max);
        let r = compare(&lt, &en, &tol);
        assert_eq!(r.counts[Kind::Density as usize], 0);
        assert_eq!(r.max_score[Kind::Density as usize], d.old_max);
        // the true LTspice points as the raw: today's rule gives the new scores
        let r2 = compare(&[wave(truth.clone(), false)], &en, &tol);
        assert_eq!(r2.max_score[Kind::Density as usize], d.new_max);
        assert_eq!(r2.counts[Kind::Density as usize], d.new_flagged);
    }

    #[test]
    fn guard_step_mismatch_only_and_off_rows_reported() {
        let truth = grid(100, 1.0);
        let en = [wave(grid(100, 1.0), false)];
        // fixture rows off the axis (other session) and same-session rows off the axis: both
        // used; the same-session offset is reported
        let off = [wave(vec![0.0, 0.333, 1.0], true)];
        let s = AxisStep {
            axis: truth.clone(),
            rows: vec![0.0, 0.5, 0.505, 1.0],
        };
        let d = density_true(&off, &en, std::slice::from_ref(&s), &Tol::default());
        assert_eq!(d.unusable, None);
        assert_eq!(d.rows_off, 1);
        assert!(
            (d.rows_off_rel - 0.005 / 0.505).abs() < 1e-12,
            "{}",
            d.rows_off_rel
        );
        assert_eq!(d.lt_true, 101);
        let d = density_true(&off, &en, &[s.clone(), s], &Tol::default());
        assert!(d.unusable.as_deref().unwrap().contains("steps 2 vs"));
        assert!(d.windows.is_empty() && !d.newly_flagged());
    }
}
