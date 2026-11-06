//! LTspice's "modified trap" output post-processing, exactly as
//! `modified_trap()` (verified against LTspice).
//!
//! The transient solution is plain trapezoidal; every saved interior point is replaced by the
//! average of the original point and the line through its two (original) neighbours:
//!
//! ```text
//! w    = (x[k] - x[k-1]) / (x[k+1] - x[k-1])      (0.5 if x[k+1] - x[k-1] <= 0)
//! z[k] = 0.5 * ((y[k] + y[k-1]) + (y[k+1] - y[k-1]) * w)
//! ```
//!
//! The first and last points are unchanged. Applied before `.meas` and before writing; the
//! stepper never sees it. Fixed `+ - * /` order; part of the spec.
//!
//! **Which values LTspice smooths** (LTspice 17.2.4, double-precision probes in
//! tests/decks/meas/modtrap_*.net, analysed (infra repo); `tests/modtrap_vs_ltspice.rs`
//! reproduces the stored rows to rounding level):
//! * not smoothed: node voltages of the terminals of independent voltage sources (grounded,
//!   stacked, floating, with `Rser`) and of every A-device terminal except the OTA's (inputs,
//!   outputs, com; probe tests/decks/front/fe2/adev1/mt_pins.net): LTspice stores the computed
//!   value (the core sends these nodes as `RowMeta::vsource_nodes`; the rule is
//!   `fs_ir::output::pins_unsmoothed`); and the current `I(I..)` of an independent current
//!   source, which LTspice stores as the plain solve value, i.e. the source law (for `load`: at
//!   the unsmoothed node voltages)
//!   (`fs_ir::output::isource_current_column`);
//! * smoothed: every other node voltage (resistive dividers, B/E outputs, reactive nodes, OTA
//!   terminals: probes tests/decks/front/fe2/ota/mt_ota{,2}.net;
//!   the terminals of independent current sources, plain and `load`: probe
//!   tests/decks/decl11/iplain_pw0.net at `plotwinsize=0`, which
//!   corrects the earlier reading of LTspice's compressed rows) and every other current (`I(R)`,
//!   `I(C)`, `I(L)`, `I(V)`, `I(B)`, ...);
//! * rows at breakpoints (source corners) are not smoothed in any column; neighbours of a
//!   breakpoint row still use its value;
//! * `.options method=trap` / `trapezoidal` also run modified trap in LTspice (log: "method =
//!   modified trap"); plain trapezoidal output cannot be selected from a netlist.

use fs_ir::output::RowSink;
use fs_spec::fmax;

use crate::rows::RowStore;

/// Smoothed copy of one column `y` over the scale `x`.
pub fn modified_trap(x: &[f64], y: &[f64]) -> Vec<f64> {
    let mut z = y.to_vec();
    if y.len() < 3 || x.len() != y.len() {
        return z;
    }
    for k in 1..y.len() - 1 {
        z[k] = smooth(x[k - 1], x[k], x[k + 1], y[k - 1], y[k], y[k + 1]);
    }
    z
}

#[inline]
fn smooth(x0: f64, x1: f64, x2: f64, y0: f64, y1: f64, y2: f64) -> f64 {
    blend(y0, y1, y2, weight(x0, x1, x2))
}

/// The interpolation weight of the middle point (a function of the scale only).
#[inline]
pub(crate) fn weight(x0: f64, x1: f64, x2: f64) -> f64 {
    let dx = x2 - x0;
    if dx > 0.0 { (x1 - x0) / dx } else { 0.5 }
}

/// The smoothed middle value for weight `w` (the spec's operation order).
#[inline]
pub(crate) fn blend(y0: f64, y1: f64, y2: f64, w: f64) -> f64 {
    0.5 * (y1 + y0 + (y2 - y0) * w)
}

/// Maximal runs `[a, b)` of the smoothed columns among `nc` (those without `plain_col[c]`).
pub(crate) fn smoothed_runs(nc: usize, plain_col: &[bool]) -> Vec<(usize, usize)> {
    let plain = |c: usize| plain_col.get(c).copied().unwrap_or(false);
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut c = 0;
    while c < nc {
        if plain(c) {
            c += 1;
            continue;
        }
        let a = c;
        while c < nc && !plain(c) {
            c += 1;
        }
        runs.push((a, c));
    }
    runs
}

/// [`modified_trap`] with rows left unsmoothed where `plain_row[k]` (breakpoint rows); the
/// neighbours of such a row still use its (unchanged) value.
pub fn modified_trap_rows(x: &[f64], y: &[f64], plain_row: &[bool]) -> Vec<f64> {
    let mut z = modified_trap(x, y);
    for (k, &p) in plain_row.iter().enumerate() {
        if p && k < y.len() {
            z[k] = y[k];
        }
    }
    z
}

/// Smooth every column of in-memory waveforms in place.
pub fn apply(w: &mut fs_ir::output::Waveforms) {
    for c in w.data.iter_mut() {
        *c = modified_trap(&w.scale, c);
    }
}

/// LTspice's rule: columns with `plain_col[c]` (voltage-source terminal nodes) and rows with
/// `plain_row[k]` (breakpoints) keep their values; everything else is smoothed.
pub fn apply_lt(w: &mut fs_ir::output::Waveforms, plain_col: &[bool], plain_row: &[bool]) {
    for (c, col) in w.data.iter_mut().enumerate() {
        if plain_col.get(c).copied().unwrap_or(false) {
            continue;
        }
        *col = modified_trap_rows(&w.scale, col, plain_row);
    }
}

/// [`apply_lt`] in place on row-major rows: bitwise the same values (the same [`smooth`]
/// arithmetic on the same original neighbours; the weight `w` depends on the scale only and is
/// computed once per row). Row `k` is smoothed from the original row `k - 1` (kept in a
/// one-row buffer), its own original values and row `k + 1` (not yet smoothed). Columns with
/// `plain_col[c]` and rows with `plain_row[k]` keep their values. (The streaming form with the
/// same arithmetic is [`RowStore::stream_output`].) Errors on a store that is already smoothed
/// or holds float32 values, or is not complete ([`RowStore::check`]).
pub fn apply_lt_rows(
    s: &mut RowStore,
    plain_col: &[bool],
    plain_row: &[bool],
) -> Result<(), String> {
    s.check()?;
    if s.smoothed() {
        return Err("modified trap: the rows are already smoothed".into());
    }
    if s.is_f32() {
        return Err("modified trap: the rows are float32 (smoothing needs the doubles)".into());
    }
    if s.spilled_blocks() > 0 {
        return Err(
            "modified trap: the rows are spilled (in-place smoothing needs them in memory)".into(),
        );
    }
    s.set_smoothed();
    let n = s.len();
    let nc = s.ncols();
    if n < 3 || nc == 0 {
        return Ok(());
    }
    let runs = smoothed_runs(nc, plain_col);
    if runs.is_empty() {
        return Ok(());
    }
    let mut prev = s.values(0).to_f64();
    for k in 1..n - 1 {
        let (x0, x1, x2) = (s.scale()[k - 1], s.scale()[k], s.scale()[k + 1]);
        let Some((cur, next)) = s.row_and_next(k) else {
            return Err("modified trap: the rows are float32".into());
        };
        if plain_row.get(k).copied().unwrap_or(false) {
            prev.copy_from_slice(cur);
            continue;
        }
        let w = weight(x0, x1, x2);
        for &(a, b) in &runs {
            let (cur, next, prev) = (&mut cur[a..b], &next[a..b], &mut prev[a..b]);
            for ((y1, &y2), y0) in cur.iter_mut().zip(next).zip(prev.iter_mut()) {
                let orig = *y1;
                *y1 = blend(*y0, orig, y2, w);
                *y0 = orig;
            }
        }
    }
    Ok(())
}

/// Which smoothing the transient rows get.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Smoothing {
    /// LTspice's modified trap on every row and column of its rule ([`apply_lt_rows`]).
    #[default]
    Lt,
    /// Fast mode: the same blend, only on rows where the points ring ([`apply_ringing_rows`]).
    Ringing,
    /// None: the integrator's own points.
    Off,
}

/// Fast mode's smoothing: [`apply_lt_rows`]'s columns, rows and
/// arithmetic, but row `k` of a column is smoothed only where the points ring, i.e. where the
/// chord deviation `d_j = y_j - (y_{j-1} + (y_{j+1} - y_{j-1})·w_j)` (the original values)
/// alternates in sign across `k` (`d_{k-1}·d_k < 0` and `d_k·d_{k+1} < 0`; `d` of the first and
/// last row is not defined and never counts). A curved but smooth waveform keeps the sign of `d`;
/// the blend would only add its `≈ h1·h2·|y''|/4` error there. A single edge or kink (two corner
/// rows, e.g. the jump after a `uic` t = 0 row) flips it once and is left alone too. Trapezoidal
/// ringing (point-to-point alternation) flips it every row; the blend damps it as in LTspice.
pub fn apply_ringing_rows(
    s: &mut RowStore,
    plain_col: &[bool],
    plain_row: &[bool],
) -> Result<(), String> {
    s.check()?;
    if s.smoothed() {
        return Err("smoothing: the rows are already smoothed".into());
    }
    if s.is_f32() {
        return Err("smoothing: the rows are float32 (smoothing needs the doubles)".into());
    }
    s.set_smoothed();
    let n = s.len();
    let nc = s.ncols();
    if n < 3 || nc == 0 {
        return Ok(());
    }
    let runs = smoothed_runs(nc, plain_col);
    if runs.is_empty() {
        return Ok(());
    }
    let x = s.scale().to_vec();
    let w = |j: usize| weight(x[j - 1], x[j], x[j + 1]);
    // originals of rows k-2, k-1, k and k+2 (row k+1 is still unmodified in the store)
    let mut p2 = vec![0.0; nc];
    let mut p1 = s.values(0).to_f64();
    let mut c0 = vec![0.0; nc];
    let mut n2 = vec![0.0; nc];
    for k in 1..n - 1 {
        let wm = (k >= 2).then(|| w(k - 1));
        let wp = (k + 2 < n).then(|| w(k + 1));
        if wp.is_some() {
            let r = s.values(k + 2);
            for (i, v) in n2.iter_mut().enumerate() {
                *v = r.get(i);
            }
        }
        let wk = w(k);
        let Some((cur, next)) = s.row_and_next(k) else {
            return Err("smoothing: the rows are float32".into());
        };
        c0.copy_from_slice(cur);
        if !plain_row.get(k).copied().unwrap_or(false) {
            for &(a, b) in &runs {
                for i in a..b {
                    let dk = chord_dev(p1[i], c0[i], next[i], wk);
                    let ring = wm.is_some_and(|wm| chord_dev(p2[i], p1[i], c0[i], wm) * dk < 0.0)
                        && wp.is_some_and(|wp| dk * chord_dev(c0[i], next[i], n2[i], wp) < 0.0);
                    if ring {
                        cur[i] = blend(p1[i], c0[i], next[i], wk);
                    }
                }
            }
        }
        std::mem::swap(&mut p2, &mut p1);
        p1.copy_from_slice(&c0);
    }
    Ok(())
}

/// `y1` minus the chord through `y0`, `y2` at weight `w` ([`weight`]).
#[inline]
fn chord_dev(y0: f64, y1: f64, y2: f64, w: f64) -> f64 {
    y1 - (y0 + (y2 - y0) * w)
}

/// What the blend alternation watch saw ([`AltWatch`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct AltStats {
    /// Column-rows whose blend cancelled an alternation above the column tolerance.
    pub rows: u64,
    /// The longest run of consecutive alternating rows of one column.
    pub run_max: u32,
    /// Runs that reached `BLEND_ALT_RUN` rows (sustained alternations).
    pub sustained: u64,
    /// The first sustained run: column, the time of its first alternating row, and the
    /// largest `|d|` of the run up to the row that made it sustained.
    pub first: Option<(usize, f64, f64)>,
}

/// Blend alternation watch (counters; output only: it reads the original rows
/// and never changes a value). Fed with every blended row of the smoothed columns
/// ([`RowStore::stream_output`]); the rule and its constants are in `fs_spec::guards`
/// (`BLEND_ALT_*`).
#[derive(Clone, Debug, Default)]
pub struct AltWatch {
    /// Per column: the last significant chord deviation (0 if the last row's was not).
    last: Vec<f64>,
    run: Vec<u32>,
    /// Per column: the time of the run's first alternating row and the run's largest `|d|`.
    start: Vec<(f64, f64)>,
    floor: Vec<f64>,
    pub stats: AltStats,
}

impl AltWatch {
    pub fn new(columns: &[String]) -> Self {
        use fs_spec::guards::{BLEND_ALT_IFLOOR, BLEND_ALT_VFLOOR};
        let n = columns.len();
        AltWatch {
            last: vec![0.0; n],
            run: vec![0; n],
            start: vec![(0.0, 0.0); n],
            floor: columns
                .iter()
                .map(|c| {
                    if c.starts_with(['V', 'v']) {
                        BLEND_ALT_VFLOOR
                    } else {
                        BLEND_ALT_IFLOOR
                    }
                })
                .collect(),
            stats: AltStats::default(),
        }
    }

    /// One blended row at time `t` with weight `w`: originals `p` (row k-1), `c` (row k),
    /// `f` (row k+1), over the smoothed column runs.
    #[inline]
    pub fn row(
        &mut self,
        runs: &[(usize, usize)],
        p: &[f64],
        c: &[f64],
        f: &[f64],
        w: f64,
        t: f64,
    ) {
        use fs_spec::guards::BLEND_ALT_REL;
        for &(a, b) in runs {
            for i in a..b.min(self.last.len()) {
                let (y0, y1, y2) = (p[i], c[i], f[i]);
                let d = chord_dev(y0, y1, y2, w);
                let tol = BLEND_ALT_REL * fmax(fmax(y0.abs(), y1.abs()), y2.abs()) + self.floor[i];
                let ds = if d.abs() > tol { d } else { 0.0 };
                let alt = ds * self.last[i] < 0.0;
                self.last[i] = ds;
                if !alt {
                    self.run[i] = 0;
                    continue;
                }
                self.alt_row(i, d, t);
            }
        }
    }

    #[cold]
    fn alt_row(&mut self, i: usize, d: f64, t: f64) {
        let r = self.run[i].saturating_add(1);
        self.run[i] = r;
        let s = &mut self.start[i];
        if r == 1 {
            *s = (t, 0.0);
        }
        s.1 = fmax(s.1, d.abs());
        self.stats.rows += 1;
        self.stats.run_max = self.stats.run_max.max(r);
        if r == fs_spec::guards::BLEND_ALT_RUN {
            self.stats.sustained += 1;
            if self.stats.first.is_none() {
                self.stats.first = Some((i, s.0, s.1));
            }
        }
    }
}

/// Columns LTspice leaves unsmoothed: `V(node)` for every node in `vsource_nodes` (terminal
/// nodes of independent sources and A-devices, any case; ground excluded) and the current
/// `I(I..)` of every independent current source (`fs_ir::output::isource_current_column`).
pub fn plain_columns(columns: &[String], vsource_nodes: &[String]) -> Vec<bool> {
    let set: std::collections::HashSet<String> = vsource_nodes
        .iter()
        .filter(|n| !matches!(n.as_str(), "0" | "gnd"))
        .map(|n| format!("v({})", n.to_lowercase()))
        .collect();
    columns
        .iter()
        .map(|c| set.contains(&c.to_lowercase()) || fs_ir::output::isource_current_column(c))
        .collect()
}

/// Streaming form: forwards rows to `inner` with a one-row delay, smoothed exactly as
/// [`modified_trap`] (bitwise equal: the same three original rows feed each output row).
pub struct ModTrapSink<S: RowSink> {
    pub inner: S,
    prev: Option<(f64, Vec<f64>)>,
    cur: Option<(f64, Vec<f64>)>,
    out: Vec<f64>,
}

impl<S: RowSink> ModTrapSink<S> {
    pub fn new(inner: S) -> Self {
        ModTrapSink {
            inner,
            prev: None,
            cur: None,
            out: Vec::new(),
        }
    }
    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: RowSink> RowSink for ModTrapSink<S> {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        self.prev = None;
        self.cur = None;
        self.inner.begin(analysis, columns);
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        match (&self.prev, &self.cur) {
            (None, None) => {
                // first row: emitted unchanged
                self.inner.row(scale, values);
                self.cur = Some((scale, values.to_vec()));
            }
            (None, Some(_)) => {
                self.prev = self.cur.take();
                self.cur = Some((scale, values.to_vec()));
            }
            (Some((x0, y0)), Some((x1, y1))) => {
                self.out.clear();
                for i in 0..values.len() {
                    self.out
                        .push(smooth(*x0, *x1, scale, y0[i], y1[i], values[i]));
                }
                self.inner.row(*x1, &self.out);
                let mut recycled = self.prev.take().expect("prev").1;
                recycled.clear();
                recycled.extend_from_slice(values);
                self.prev = self.cur.take();
                self.cur = Some((scale, recycled));
            }
            (Some(_), None) => unreachable!(),
        }
    }
    fn end(&mut self) {
        // the last row is unchanged; a single-row analysis was already emitted
        if self.prev.is_some() {
            if let Some((x, y)) = self.cur.take() {
                self.inner.row(x, &y);
            }
        }
        self.prev = None;
        self.cur = None;
        self.inner.end();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::output::Waveforms;

    #[test]
    fn reference_values() {
        let x = [0.0, 1.0, 3.0, 4.0];
        let y = [0.0, 2.0, 0.0, 1.0];
        let z = modified_trap(&x, &y);
        // k=1: w = 1/3, 0.5*(2 + 0 + (0-0)*w) = 1
        // k=2: w = 2/3, 0.5*(0 + 2 + (1-2)*(2/3))
        assert_eq!(z[0], 0.0);
        assert_eq!(z[1], 1.0);
        assert_eq!(z[2], 0.5 * (0.0 + 2.0 + (1.0 - 2.0) * (2.0 / 3.0)));
        assert_eq!(z[3], 1.0);
        // neighbours at the same time: w = 0.5
        assert_eq!(
            modified_trap(&[1.0, 1.0, 1.0], &[0.0, 4.0, 8.0])[1],
            0.5 * (4.0 + 0.0 + 8.0 * 0.5)
        );
    }

    #[test]
    fn in_place_rows_equal_columns() {
        // pseudo-random data incl. repeated and decreasing times, NaN, plain rows and columns,
        // over block boundaries
        let mut seed = 0x2545_f491_4f6c_dd1du64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for (n, nc, bv) in [
            (0usize, 3usize, 4usize),
            (2, 3, 4),
            (3, 1, 1),
            (40, 7, 5),
            (57, 13, 1 << 17),
            (31, 4, 9),
        ] {
            let mut x = Vec::new();
            let mut t = 0.0;
            for k in 0..n {
                t += match k % 9 {
                    3 => 0.0,
                    7 => -1e-9,
                    _ => rnd() * 1e-6,
                };
                x.push(if k == 11 { f64::NAN } else { t });
            }
            let cols: Vec<String> = (0..nc).map(|i| format!("V(n{i})")).collect();
            let mut w = Waveforms::default();
            let mut s = RowStore::with_block_values(bv);
            w.begin("tran", &cols);
            s.begin("tran", &cols);
            for &xk in &x {
                let v: Vec<f64> = (0..nc).map(|_| rnd() * 4.0 - 2.0).collect();
                w.row(xk, &v);
                s.row(xk, &v);
            }
            let pc: Vec<bool> = (0..nc).map(|c| c % 3 == 1).collect();
            let pr: Vec<bool> = (0..n).map(|k| k % 5 == 2 || k == 1).collect();
            for (pc, pr) in [
                (&pc[..], &pr[..]),
                (&[][..], &[][..]),
                (&pc[..2.min(nc)], &[]),
                (&vec![true; nc][..], &pr[..]),
            ] {
                let mut w2 = w.clone();
                let mut s2 = s.clone();
                apply_lt(&mut w2, pc, pr);
                apply_lt_rows(&mut s2, pc, pr).unwrap();
                assert!(
                    apply_lt_rows(&mut s2.clone(), pc, pr).is_err(),
                    "never twice"
                );
                let got = s2.to_waveforms();
                for c in 0..nc {
                    let a: Vec<u64> = w2.data[c].iter().map(|v| v.to_bits()).collect();
                    let b: Vec<u64> = got.data[c].iter().map(|v| v.to_bits()).collect();
                    assert_eq!(a, b, "n {n} column {c}");
                }
                // streaming (row_flags carries the breakpoint flag), double and float32 storage
                for f32 in [false, true] {
                    let mut s3 = RowStore::with_block_values(bv);
                    s3.begin("tran", &cols);
                    assert!(s3.stream_output(Some(pc), f32));
                    for (k, &xk) in x.iter().enumerate() {
                        let flags = fs_ir::output::RowFlags {
                            breakpoint: pr.get(k).copied().unwrap_or(false),
                        };
                        s3.row_flags(xk, &s.values(k).to_f64(), flags);
                    }
                    s3.end();
                    assert!(s3.check().is_ok() && s3.smoothed() && s3.is_f32() == f32);
                    assert!(apply_lt_rows(&mut s3.clone(), pc, pr).is_err());
                    let got = s3.to_waveforms();
                    assert_eq!(got.scale.len(), n);
                    for c in 0..nc {
                        let a: Vec<u64> = w2.data[c]
                            .iter()
                            .map(|&v| {
                                if f32 {
                                    (v as f32 as f64).to_bits()
                                } else {
                                    v.to_bits()
                                }
                            })
                            .collect();
                        let b: Vec<u64> = got.data[c].iter().map(|v| v.to_bits()).collect();
                        assert_eq!(a, b, "streaming f32={f32} n {n} column {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn streaming_equals_batch() {
        let x: Vec<f64> = (0..50)
            .map(|k| fs_libm::sin(k as f64 * 0.37).abs() + k as f64)
            .collect();
        let y: Vec<f64> = (0..50).map(|k| fs_libm::cos(k as f64 * 1.3)).collect();
        let y2: Vec<f64> = y.iter().map(|v| v * v - 0.3).collect();
        let mut s = ModTrapSink::new(Waveforms::default());
        s.begin("tran", &["V(a)".into(), "V(b)".into()]);
        for k in 0..x.len() {
            s.row(x[k], &[y[k], y2[k]]);
        }
        s.end();
        let w = s.into_inner();
        assert_eq!(w.scale, x);
        assert_eq!(w.data[0], modified_trap(&x, &y));
        assert_eq!(w.data[1], modified_trap(&x, &y2));
        for n in [0usize, 1, 2, 3] {
            let mut s = ModTrapSink::new(Waveforms::default());
            s.begin("tran", &["V(a)".into()]);
            for k in 0..n {
                s.row(x[k], &[y[k]]);
            }
            s.end();
            assert_eq!(s.into_inner().data[0], modified_trap(&x[..n], &y[..n]));
        }
    }

    /// Column-wise reference of [`apply_ringing_rows`].
    fn ringing_ref(x: &[f64], y: &[f64], plain_row: &[bool]) -> Vec<f64> {
        let n = y.len();
        let mut z = y.to_vec();
        if n < 3 {
            return z;
        }
        let d = |j: usize| {
            if j == 0 || j + 1 >= n {
                0.0
            } else {
                chord_dev(y[j - 1], y[j], y[j + 1], weight(x[j - 1], x[j], x[j + 1]))
            }
        };
        for k in 1..n - 1 {
            if plain_row.get(k).copied().unwrap_or(false) {
                continue;
            }
            if d(k - 1) * d(k) < 0.0 && d(k) * d(k + 1) < 0.0 {
                z[k] = smooth(x[k - 1], x[k], x[k + 1], y[k - 1], y[k], y[k + 1]);
            }
        }
        z
    }

    #[test]
    fn ringing_rows_match_reference() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut rnd = || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        for (n, nc, bv) in [
            (0usize, 2usize, 4usize),
            (2, 2, 4),
            (3, 1, 1),
            (4, 3, 2),
            (45, 7, 5),
            (60, 5, 1 << 17),
        ] {
            let cols: Vec<String> = (0..nc).map(|i| format!("V(n{i})")).collect();
            let mut s = RowStore::with_block_values(bv);
            s.begin("tran", &cols);
            let mut x = Vec::new();
            let mut data = vec![Vec::new(); nc];
            let mut t = 0.0;
            for k in 0..n {
                t += if k % 7 == 3 { 0.0 } else { rnd() * 1e-6 };
                x.push(t);
                // column c: smooth, ringing, or mixed (random) waveforms
                let v: Vec<f64> = (0..nc)
                    .map(|c| match c % 3 {
                        0 => (t * 1e6) * (t * 1e6),
                        1 => (t * 1e6) + if k % 2 == 0 { 1e-3 } else { -1e-3 },
                        _ => rnd() * 2.0 - 1.0,
                    })
                    .collect();
                for c in 0..nc {
                    data[c].push(v[c]);
                }
                s.row(t, &v);
            }
            let pc: Vec<bool> = (0..nc).map(|c| c == 4).collect();
            let pr: Vec<bool> = (0..n).map(|k| k % 11 == 5).collect();
            let mut s2 = s.clone();
            apply_ringing_rows(&mut s2, &pc, &pr).unwrap();
            assert!(
                apply_ringing_rows(&mut s2.clone(), &pc, &pr).is_err(),
                "never twice"
            );
            let got = s2.to_waveforms();
            for c in 0..nc {
                let want = if pc[c] {
                    data[c].clone()
                } else {
                    ringing_ref(&x, &data[c], &pr)
                };
                let a: Vec<u64> = want.iter().map(|v| v.to_bits()).collect();
                let b: Vec<u64> = got.data[c].iter().map(|v| v.to_bits()).collect();
                assert_eq!(a, b, "n {n} column {c}");
            }
        }
    }

    #[test]
    fn ringing_rule_keeps_smooth_curves_and_damps_alternation() {
        let x: Vec<f64> = (0..20).map(|k| k as f64 + 0.1 * (k % 3) as f64).collect();
        // a convex curve: no sign change of the chord deviation, nothing smoothed
        let y: Vec<f64> = x.iter().map(|t| t * t).collect();
        assert_eq!(ringing_ref(&x, &y, &[]), y);
        // point-to-point alternation on a line: LTspice's blend on every row with alternation on
        // both sides (all interior rows but the first and the last)
        let r: Vec<f64> = x
            .iter()
            .enumerate()
            .map(|(k, t)| t + if k % 2 == 0 { 1.0 } else { -1.0 })
            .collect();
        let mut want = modified_trap(&x, &r);
        let n = r.len();
        want[1] = r[1];
        want[n - 2] = r[n - 2];
        assert_eq!(ringing_ref(&x, &r, &[]), want);
        // a single edge (two corner rows): one sign change, nothing smoothed
        let e: Vec<f64> = (0..20).map(|k| if k < 9 { 0.0 } else { 1.0 }).collect();
        assert_eq!(ringing_ref(&x, &e, &[]), e);
    }
}
