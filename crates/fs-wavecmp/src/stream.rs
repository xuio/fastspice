//! Bounded-memory accuracy of transient raws: the raw is read from disk column subset by column
//! subset (one pass over the file per batch of signals), so a multi-GB reference never sits in
//! memory as a whole. Results equal [`features::deck_error`] on the fully parsed raws (same
//! per-signal function, same aggregation; tested).
//!
//! Peak memory per comparison: the time axes of the reference and the runs, plus one batch of
//! signal columns, sized to `budget` bytes (at least one signal per batch).

use crate::features::{Class, DeckAcc, DeckErr};
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Header cap: a raw whose header (UTF-16) is longer than this is rejected.
const MAX_HEADER: usize = 64 << 20;
/// Records read per chunk while streaming the data section.
const CHUNK_RECORDS: usize = 1 << 15;

/// The header of an LTspice binary raw and where its data starts (no data loaded).
#[derive(Clone, Debug)]
pub struct RawIndex {
    pub path: PathBuf,
    pub plotname: String,
    pub complex: bool,
    pub double: bool,
    pub stepped: bool,
    pub npoints: usize,
    /// Variable names, lower-case (index 0 = the axis).
    pub names: Vec<String>,
    data_off: u64,
    rec: usize,
}

fn bad(p: &Path, m: impl std::fmt::Display) -> String {
    format!("{}: {m}", p.display())
}

impl RawIndex {
    pub fn open(path: &Path) -> Result<RawIndex, String> {
        let mut f = File::open(path).map_err(|e| bad(path, e))?;
        let flen = f.metadata().map_err(|e| bad(path, e))?.len();
        let marker: Vec<u8> = "Binary:\n"
            .encode_utf16()
            .flat_map(|u| u.to_le_bytes())
            .collect();
        let mut head: Vec<u8> = Vec::new();
        let mut buf = vec![0u8; 1 << 16];
        let end = loop {
            if let Some(p) = head
                .windows(marker.len())
                .step_by(2)
                .position(|w| w == marker.as_slice())
            {
                break p * 2;
            }
            if head.len() > MAX_HEADER {
                return Err(bad(path, "no binary data marker in the header"));
            }
            let n = f.read(&mut buf).map_err(|e| bad(path, e))?;
            if n == 0 {
                return Err(bad(path, "not a binary LTspice raw file"));
            }
            head.extend_from_slice(&buf[..n]);
        };
        let hw: Vec<u16> = head[..end]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let header = String::from_utf16_lossy(&hw);
        let field = |key: &str| {
            header
                .lines()
                .find_map(|l| l.strip_prefix(key))
                .map(str::trim)
        };
        let flags = field("Flags:").unwrap_or("").to_lowercase();
        let has = |x: &str| flags.split_whitespace().any(|f| f == x);
        let npoints: usize = field("No. Points:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad(path, "No. Points"))?;
        let nvars: usize = field("No. Variables:")
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| bad(path, "No. Variables"))?;
        let mut names = Vec::new();
        let mut in_vars = false;
        for l in header.lines() {
            if l.starts_with("Variables:") {
                in_vars = true;
                continue;
            }
            if in_vars {
                let parts: Vec<&str> = l.split_whitespace().collect();
                if parts.len() >= 3 && parts[0].parse::<usize>().is_ok() {
                    names.push(parts[1].to_lowercase());
                }
            }
        }
        names.truncate(nvars);
        if names.len() != nvars || nvars == 0 {
            return Err(bad(path, "variable list shorter than No. Variables"));
        }
        let (complex, double) = (has("complex"), has("double"));
        let rec = if complex {
            16 * nvars
        } else if double {
            8 * nvars
        } else {
            8 + 4 * (nvars - 1)
        };
        let data_off = (end + marker.len()) as u64;
        let need = npoints
            .checked_mul(rec)
            .and_then(|n| (n as u64).checked_add(data_off))
            .ok_or_else(|| bad(path, "size overflow"))?;
        if flen < need {
            return Err(bad(path, "truncated data"));
        }
        Ok(RawIndex {
            path: path.to_path_buf(),
            plotname: field("Plotname:").unwrap_or("").to_string(),
            complex,
            double,
            stepped: has("stepped"),
            npoints,
            names,
            data_off,
            rec,
        })
    }

    pub fn is_tran(&self) -> bool {
        fs_out::AnalysisKind::from_plotname(&self.plotname) == Some(fs_out::AnalysisKind::Tran)
    }

    /// Real columns `idx` (variable indices; 0 = the axis, read as `|t|` for a transient), in
    /// one pass over the data section. Not for complex raws.
    pub fn read_cols(&self, idx: &[usize]) -> Result<Vec<Vec<f64>>, String> {
        if self.complex {
            return Err(bad(&self.path, "complex raw: no streamed real columns"));
        }
        if let Some(&i) = idx.iter().find(|&&i| i >= self.names.len()) {
            return Err(bad(&self.path, format!("no variable {i}")));
        }
        let mut f = File::open(&self.path).map_err(|e| bad(&self.path, e))?;
        f.seek(SeekFrom::Start(self.data_off))
            .map_err(|e| bad(&self.path, e))?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut out: Vec<Vec<f64>> = idx
            .iter()
            .map(|_| Vec::with_capacity(self.npoints))
            .collect();
        let off: Vec<(usize, bool)> = idx
            .iter()
            .map(|&i| match (i, self.double) {
                (0, _) => (0, true),
                (i, true) => (8 * i, true),
                (i, false) => (8 + 4 * (i - 1), false),
            })
            .collect();
        let tran = self.is_tran();
        let mut buf = vec![0u8; CHUNK_RECORDS * self.rec];
        let mut left = self.npoints;
        while left > 0 {
            let n = left.min(CHUNK_RECORDS);
            let chunk = &mut buf[..n * self.rec];
            r.read_exact(chunk).map_err(|e| bad(&self.path, e))?;
            for row in chunk.chunks_exact(self.rec) {
                for (k, &(o, wide)) in off.iter().enumerate() {
                    let v = if wide {
                        f64::from_le_bytes(row[o..o + 8].try_into().expect("8 bytes"))
                    } else {
                        f32::from_le_bytes(row[o..o + 4].try_into().expect("4 bytes")) as f64
                    };
                    out[k].push(if tran && idx[k] == 0 { v.abs() } else { v });
                }
            }
            left -= n;
        }
        Ok(out)
    }

    /// Plot boundaries `[start, end)` per `.step` point, split where the axis decreases (as
    /// `fs_out::raw::read_raw`).
    pub fn plots(&self, axis: &[f64]) -> Vec<(usize, usize)> {
        let mut starts = vec![0];
        if self.stepped && axis.len() > 1 {
            for k in 1..axis.len() {
                if axis[k] < axis[k - 1] {
                    starts.push(k);
                }
            }
        }
        starts.push(axis.len());
        starts.windows(2).map(|w| (w[0], w[1])).collect()
    }
}

/// Per-plot transient errors of each run in `runs` against `reference` (both real transient
/// raws), streamed: the reference is read once per batch of signals for all runs together.
/// Outer `Err`: the reference is unusable; inner: that run is (different plot count, not a
/// transient, unreadable).
#[allow(clippy::type_complexity)]
pub fn tran_errors(
    reference: &RawIndex,
    runs: &[&Path],
    class: Class,
    budget: usize,
) -> Result<Vec<Result<Vec<DeckErr>, String>>, String> {
    let sel: Vec<(&Path, Option<&[String]>)> = runs.iter().map(|&p| (p, None)).collect();
    tran_errors_sel(reference, &sel, class, budget)
}

/// [`tran_errors`] with a signal selection per run: `Some(names)` (lower-case, as in
/// [`RawIndex::names`]) compares that run only on the reference signals in `names` (e.g. the
/// signals of LTspice's raw, so two engines are judged on the same signal set); `None` on every
/// signal the run and the reference share.
#[allow(clippy::type_complexity)]
pub fn tran_errors_sel(
    reference: &RawIndex,
    runs: &[(&Path, Option<&[String]>)],
    class: Class,
    budget: usize,
) -> Result<Vec<Result<Vec<DeckErr>, String>>, String> {
    if !reference.is_tran() || reference.complex {
        return Err(bad(&reference.path, "not a real transient raw"));
    }
    let rt = reference.read_cols(&[0])?.pop().ok_or("reference axis")?;
    let rplots = reference.plots(&rt);
    struct Run<'a> {
        ix: RawIndex,
        t: Vec<f64>,
        plots: Vec<(usize, usize)>,
        acc: Vec<DeckAcc>,
        only: Option<&'a [String]>,
    }
    let mut out: Vec<Result<Run, String>> = Vec::new();
    for &(p, only) in runs {
        let r = (|| {
            let ix = RawIndex::open(p)?;
            if !ix.is_tran() || ix.complex {
                return Err(format!("transient plots: reference {} run 0", rplots.len()));
            }
            let t = ix.read_cols(&[0])?.pop().ok_or("run axis")?;
            let plots = ix.plots(&t);
            if plots.len() != rplots.len() {
                return Err(format!(
                    "transient plots: reference {} run {}",
                    rplots.len(),
                    plots.len()
                ));
            }
            let acc = rplots
                .iter()
                .zip(&plots)
                .map(|(&(ra, rb), &(wa, wb))| DeckAcc::new(&rt[ra..rb], &t[wa..wb], class))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(Run {
                ix,
                t,
                plots,
                acc,
                only,
            })
        })();
        out.push(r);
    }
    // batch size: one reference column plus the largest run column per signal
    let maxrun = out
        .iter()
        .flatten()
        .map(|r| r.ix.npoints)
        .max()
        .unwrap_or(0);
    let per = 8 * (reference.npoints + maxrun).max(1);
    let k = (budget / per).max(1);
    let sig: Vec<usize> = (1..reference.names.len()).collect();
    for batch in sig.chunks(k) {
        // only the reference signals some run has
        let want: Vec<usize> = batch
            .iter()
            .copied()
            .filter(|&i| {
                out.iter()
                    .flatten()
                    .any(|r| r.ix.names[1..].contains(&reference.names[i]))
            })
            .collect();
        if want.is_empty() {
            continue;
        }
        let rc = reference.read_cols(&want)?;
        for slot in out.iter_mut() {
            let Ok(run) = slot else { continue };
            let pairs: Vec<(usize, usize)> = want
                .iter()
                .enumerate()
                .filter_map(|(k, &i)| {
                    let name = &reference.names[i];
                    if run.only.is_some_and(|o| !o.contains(name)) {
                        return None;
                    }
                    // signals only (index 0 is the run's axis)
                    run.ix.names[1..]
                        .iter()
                        .position(|n| n == name)
                        .map(|j| (k, j + 1))
                })
                .collect();
            let jidx: Vec<usize> = pairs.iter().map(|p| p.1).collect();
            let wc = match run.ix.read_cols(&jidx) {
                Ok(c) => c,
                Err(e) => {
                    *slot = Err(e);
                    continue;
                }
            };
            for (m, &(k, _)) in pairs.iter().enumerate() {
                let i = want[k];
                for (p, acc) in run.acc.iter_mut().enumerate() {
                    let ((ra, rb), (wa, wb)) = (rplots[p], run.plots[p]);
                    acc.add(
                        i - 1,
                        &reference.names[i],
                        &rt[ra..rb],
                        &rc[k][ra..rb],
                        &run.t[wa..wb],
                        &wc[m][wa..wb],
                    );
                }
            }
        }
    }
    Ok(out
        .into_iter()
        .map(|r| r.map(|r| r.acc.into_iter().map(DeckAcc::finish).collect()))
        .collect())
}

impl RawIndex {
    /// Columns `idx` (variable indices) in one pass over the data section: real columns as
    /// [`RawIndex::read_cols`], complex columns (re, im) for a complex raw.
    pub fn read_columns(&self, idx: &[usize]) -> Result<Vec<fs_out::Column>, String> {
        if !self.complex {
            return Ok(self
                .read_cols(idx)?
                .into_iter()
                .map(fs_out::Column::Real)
                .collect());
        }
        if let Some(&i) = idx.iter().find(|&&i| i >= self.names.len()) {
            return Err(bad(&self.path, format!("no variable {i}")));
        }
        let mut f = File::open(&self.path).map_err(|e| bad(&self.path, e))?;
        f.seek(SeekFrom::Start(self.data_off))
            .map_err(|e| bad(&self.path, e))?;
        let mut r = BufReader::with_capacity(1 << 20, f);
        let mut out: Vec<Vec<fs_out::C64>> = idx
            .iter()
            .map(|_| Vec::with_capacity(self.npoints))
            .collect();
        let f64_at =
            |row: &[u8], o: usize| f64::from_le_bytes(row[o..o + 8].try_into().expect("8 bytes"));
        let mut buf = vec![0u8; CHUNK_RECORDS * self.rec];
        let mut left = self.npoints;
        while left > 0 {
            let n = left.min(CHUNK_RECORDS);
            let chunk = &mut buf[..n * self.rec];
            r.read_exact(chunk).map_err(|e| bad(&self.path, e))?;
            for row in chunk.chunks_exact(self.rec) {
                for (k, &i) in idx.iter().enumerate() {
                    out[k].push(fs_out::C64::new(
                        f64_at(row, 16 * i),
                        f64_at(row, 16 * i + 8),
                    ));
                }
            }
            left -= n;
        }
        Ok(out.into_iter().map(fs_out::Column::Complex).collect())
    }
}

/// Values a streamed p90 selection collects at most (else it narrows the key range by one more
/// radix pass first): 4 Mi values, 32 MB.
const COLLECT_MAX: usize = 1 << 22;

/// [`crate::features::sweep_error_common`] on raws on disk, in bounded memory (for raws too
/// large to parse whole: the in-memory comparison holds every value of every signal). Same
/// results (n, p90, max, arg per measure, e, worst, signals, the counted tail points, the
/// errors and their order): the per-signal errors come from the same function, the p90 is
/// the same rank of the same values (selected exactly by passes over the files with a radix
/// histogram of the total-order key of each value until the remaining bucket is small enough to
/// collect), the max and its signal are the last maximal value in the in-memory push order
/// (plot, signal, point). Peak memory: the sweep axes of both raws, one batch of signal
/// columns (`budget` bytes, at least one signal), 4 x 64 Ki histogram counters, at most
/// [`COLLECT_MAX`] collected values per measure. Every pass re-reads both raws.
pub fn sweep_error_common_stream(
    reference: &Path,
    run: &Path,
    budget: usize,
) -> Result<(DeckErr, usize, usize), String> {
    sweep_stream_impl(
        reference,
        run,
        budget,
        COLLECT_MAX,
        &crate::features::SweepOpts::default(),
    )
    .map(|x| (x.0, x.1, x.2))
}

/// [`sweep_error_common_stream`] with the opt-in relaxations of
/// [`crate::features::SweepOpts`] (the streamed twin of
/// [`crate::features::sweep_error_common_opts`]).
pub fn sweep_error_common_stream_opts(
    reference: &Path,
    run: &Path,
    budget: usize,
    opts: &crate::features::SweepOpts,
) -> Result<(DeckErr, usize, usize, crate::features::SweepNote), String> {
    sweep_stream_impl(reference, run, budget, COLLECT_MAX, opts)
}

/// The total-order key of a value: `a.total_cmp(b)` is `key(a).cmp(&key(b))`.
fn key(v: f64) -> u64 {
    let b = v.to_bits();
    if b >> 63 == 1 { !b } else { b | 1 << 63 }
}

fn unkey(k: u64) -> f64 {
    f64::from_bits(if k >> 63 == 1 { k & !(1 << 63) } else { !k })
}

/// Streamed p90 / max state of one measure.
#[derive(Default)]
struct Sel {
    n: usize,
    /// (key, plot, signal position, signal index) of the last maximal value in push order
    max: Option<(u64, usize, usize, usize)>,
    /// rank still to find within the keys starting with `prefix` (its top `fixed` bits)
    rank: usize,
    prefix: u64,
    fixed: u32,
    hist: Vec<usize>,
    collect: Option<Vec<f64>>,
    p90: Option<f64>,
}

impl Sel {
    fn in_range(&self, k: u64) -> bool {
        self.fixed == 0 || k >> (64 - self.fixed) == self.prefix
    }
    /// One value in the current pass (`first`: the counting pass).
    fn add(&mut self, k: u64, pos: (usize, usize, usize), first: bool) {
        if first {
            self.n += 1;
            if self
                .max
                .is_none_or(|m| (k, pos.0, pos.1) >= (m.0, m.1, m.2))
            {
                self.max = Some((k, pos.0, pos.1, pos.2));
            }
        }
        if self.p90.is_some() || !self.in_range(k) {
            return;
        }
        match &mut self.collect {
            Some(v) => v.push(unkey(k)),
            None => self.hist[(k >> (48 - self.fixed)) as usize & 0xffff] += 1,
        }
    }
    /// After a pass: narrow to the bucket holding the rank, or select from the collected
    /// values; true when the p90 is known.
    fn step(&mut self, first: bool, collect_max: usize) -> bool {
        // a measure without values is done in every pass, not only the first (it walked
        // its all-zero histogram off the end when another measure needed a second pass)
        if self.n == 0 {
            return true;
        }
        if first {
            self.rank = crate::features::p90_rank(self.n);
        }
        if self.p90.is_some() {
            return true;
        }
        if let Some(mut v) = self.collect.take() {
            let (_, x, _) = v.select_nth_unstable_by(self.rank, |a, b| a.total_cmp(b));
            self.p90 = Some(*x);
            return true;
        }
        let mut before = 0;
        let mut b = 0;
        while before + self.hist[b] <= self.rank {
            before += self.hist[b];
            b += 1;
        }
        let count = self.hist[b];
        self.rank -= before;
        self.prefix = self.prefix << 16 | b as u64;
        self.fixed += 16;
        self.hist.iter_mut().for_each(|h| *h = 0);
        if self.fixed == 64 {
            self.p90 = Some(unkey(self.prefix));
            return true;
        }
        if count <= collect_max {
            self.collect = Some(Vec::with_capacity(count));
        }
        false
    }
}

fn col_slice(c: &fs_out::Column, a: usize, b: usize) -> crate::features::ColRef<'_> {
    use crate::features::ColRef;
    match c {
        fs_out::Column::Real(v) => ColRef::Real(&v[a..b]),
        fs_out::Column::Complex(v) => ColRef::Complex(&v[a..b]),
    }
}

fn sweep_stream_impl(
    r: &Path,
    w: &Path,
    budget: usize,
    collect_max: usize,
    opts: &crate::features::SweepOpts,
) -> Result<(DeckErr, usize, usize, crate::features::SweepNote), String> {
    use crate::features::{
        MAgg, MEASURES, SWEEP_MEASURES, SweepNote, finish, sweep_signal, sweep_value,
    };
    let mut note = SweepNote::default();
    use crate::{EN_RAW_ERR, LT_RAW_ERR};
    use fs_out::{AnalysisKind, Column};
    let ri = RawIndex::open(r).map_err(|e| format!("{LT_RAW_ERR}{e}"))?;
    let rk = AnalysisKind::from_plotname(&ri.plotname)
        .ok_or_else(|| format!("{LT_RAW_ERR}unknown plot {}", ri.plotname))?;
    let wi = RawIndex::open(w).map_err(|e| format!("{EN_RAW_ERR}{e}"))?;
    let wk = AnalysisKind::from_plotname(&wi.plotname)
        .ok_or_else(|| format!("{EN_RAW_ERR}unknown plot {}", wi.plotname))?;
    // the sweep axis and the plots (`.step` points) as fs_out::raw::read_raw splits them
    let axis = |ix: &RawIndex, pre: &str| -> Result<Vec<f64>, String> {
        Ok(
            match ix
                .read_columns(&[0])
                .map_err(|e| format!("{pre}{e}"))?
                .pop()
            {
                Some(Column::Real(v)) => v,
                Some(Column::Complex(v)) => v.iter().map(|z| z.re).collect(),
                None => vec![],
            },
        )
    };
    let plots = |ix: &RawIndex, k: AnalysisKind, x: &[f64]| match k {
        AnalysisKind::Tran => vec![],
        AnalysisKind::Op => vec![(0, ix.npoints)],
        _ => ix.plots(x),
    };
    let (xr, xw) = (axis(&ri, LT_RAW_ERR)?, axis(&wi, EN_RAW_ERR)?);
    let (rp, wp) = (plots(&ri, rk, &xr), plots(&wi, wk, &xw));
    if rp.len() != wp.len() {
        return Err(format!("plots: reference {} run {}", rp.len(), wp.len()));
    }
    // the signals compared: every reference variable but the axis that the run has (first
    // match by lower-case name, as fs_out::Plot::column)
    let matched: Vec<(usize, usize)> = (0..ri.names.len())
        .filter(|&i| rk == AnalysisKind::Op || i != 0)
        .filter(|&i| opts.selects(&ri.names[i].to_lowercase()))
        .filter_map(|i| {
            wi.names
                .iter()
                .position(|n| *n == ri.names[i])
                .map(|j| (i, j))
        })
        .collect();
    let px = |k: AnalysisKind, x: &[f64], (a, b): (usize, usize)| -> Vec<f64> {
        if k == AnalysisKind::Op {
            vec![0.0; (b - a).max(1)]
        } else {
            x[a..b].to_vec()
        }
    };
    let (mut ref_only, mut run_only) = (0usize, 0usize);
    for (&pa, &pb) in rp.iter().zip(&wp) {
        if rk != wk {
            return Err(format!("plot kinds differ: {rk:?} vs {wk:?}"));
        }
        let (xa, xb) = (px(rk, &xr, pa), px(wk, &xw, pb));
        ref_only += xa.len().saturating_sub(xb.len());
        run_only += xb.len().saturating_sub(xa.len());
        if xa
            .iter()
            .zip(&xb)
            .any(|(p, q)| (p - q).abs() > 1e-9 * crate::fmax(p.abs(), q.abs()))
        {
            return Err("sweep axes differ".into());
        }
        if ri.complex != wi.complex
            && let Some(&(i, _)) = matched.first()
        {
            return Err(format!("signal {i}: real vs complex"));
        }
    }
    let mut d = DeckErr {
        cover: 1.0,
        e: f64::INFINITY,
        signals: matched.len() * rp.len(),
        ..DeckErr::default()
    };
    let width = |ix: &RawIndex| ix.npoints * if ix.complex { 16 } else { 8 };
    let per = (width(&ri) + width(&wi)).max(1);
    let batch = (budget / per).max(1);
    let mut sel: Vec<Sel> = SWEEP_MEASURES
        .iter()
        .map(|_| Sel {
            hist: vec![0; 1 << 16],
            ..Sel::default()
        })
        .collect();
    let mut first = true;
    loop {
        for (bi, chunk) in matched.chunks(batch).enumerate() {
            let ia: Vec<usize> = chunk.iter().map(|x| x.0).collect();
            let ib: Vec<usize> = chunk.iter().map(|x| x.1).collect();
            let ca = ri
                .read_columns(&ia)
                .map_err(|e| format!("{LT_RAW_ERR}{e}"))?;
            let cb = wi
                .read_columns(&ib)
                .map_err(|e| format!("{EN_RAW_ERR}{e}"))?;
            for (p, (&(ra, rb), &(wa, wb))) in rp.iter().zip(&wp).enumerate() {
                for (s, &(i, _)) in chunk.iter().enumerate() {
                    let pos = (p, bi * batch + s, i);
                    let mut push = |m, e| {
                        if let Some(k) = SWEEP_MEASURES.iter().position(|&x| x == m) {
                            sel[k].add(key(sweep_value(m, e)), pos, first);
                        }
                    };
                    // every pass re-reads the same points: count the skips once
                    let mut later = SweepNote::default();
                    sweep_signal(
                        rk,
                        col_slice(&ca[s], ra, rb),
                        col_slice(&cb[s], wa, wb),
                        &ri.names[i],
                        opts,
                        if first { &mut note } else { &mut later },
                        &mut push,
                    )
                    .map_err(|()| format!("signal {i}: real vs complex"))?;
                }
            }
        }
        let mut done = true;
        for x in sel.iter_mut() {
            done &= x.step(first, collect_max);
        }
        first = false;
        if done {
            break;
        }
    }
    let aggs: Vec<_> = MEASURES
        .iter()
        .filter_map(|&m| {
            let k = SWEEP_MEASURES.iter().position(|&x| x == m)?;
            let x = &sel[k];
            let (mk, _, _, arg) = x.max?;
            Some((
                m,
                MAgg {
                    n: x.n,
                    p90: x.p90?,
                    max: unkey(mk),
                    arg,
                },
            ))
        })
        .collect();
    let e = finish(&mut d, aggs, &SWEEP_MEASURES, 1.0);
    if d.signals > 0 {
        d.e = e;
    }
    Ok((d, ref_only, run_only, note))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::features::deck_error;
    use fs_out::{AnalysisKind, Column, raw};

    type Sig = fn(usize, usize, f64) -> f64;

    /// A transient raw (stepped when `steps > 1`): per step `n` points over 1 ms, one column per
    /// name, values `f(step, column, t)`.
    fn write(path: &Path, names: &[&str], steps: usize, n: usize, double: bool, f: Sig) {
        let mut vars = vec![("time".to_string(), "time".to_string())];
        vars.extend(names.iter().map(|s| (s.to_string(), "voltage".to_string())));
        let mut h = raw::RawHeader::for_kind(AnalysisKind::Tran, "t", "d", vars);
        h.stepped = steps > 1;
        h.double = double;
        let mut cols = vec![Column::Real(vec![]); names.len() + 1];
        for k in 0..steps {
            for p in 0..n {
                let t = 1e-3 * p as f64 / (n - 1) as f64;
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

    fn sig(k: usize, c: usize, t: f64) -> f64 {
        (c as f64) * (2e4 * t * (1.0 + 0.1 * k as f64)).sin() + 0.01 * c as f64
    }

    #[test]
    fn streamed_batches_equal_the_parsed_deck_error() {
        let dir = std::env::temp_dir().join(format!("fswc-stream-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let (rp, wp, lp) = (dir.join("r.raw"), dir.join("w.raw"), dir.join("l.raw"));
        write(&rp, &["V(a)", "v(b)", "I(R1)", "v(c)"], 3, 4001, false, sig);
        // run: other order, one signal missing, one extra, other values, grid and precision
        write(
            &wp,
            &["v(c)", "extra", "v(a)", "i(r1)"],
            3,
            1500,
            true,
            |k, c, t| {
                let c = [0, 4, 9, 1, 3][c];
                (c as f64) * (2.02e4 * t * (1.0 + 0.1 * k as f64)).sin() + 0.011 * c as f64
            },
        );
        // a run with another step count is an error of that run only
        write(&lp, &["v(a)"], 2, 800, false, sig);
        let r = RawIndex::open(&rp).expect("ref");
        let parsed =
            |p: &Path| crate::waves_from_raw(&std::fs::read(p).expect("read")).expect("parse");
        let (rw, ww) = (parsed(&rp), parsed(&wp));
        assert_eq!(rw.len(), 3);
        for class in [Class::C, Class::S, Class::X] {
            let want: Vec<DeckErr> = rw
                .iter()
                .zip(&ww)
                .map(|(a, b)| deck_error(a, b, class).expect("deck_error"))
                .collect();
            assert_eq!(want[0].signals, 3);
            let es: Vec<f64> = want.iter().map(|d| d.e).collect();
            assert!(es.iter().all(|&e| e > 0.0), "{class:?} {es:?}");
            // budget 1 byte: one signal per batch (one pass over each file per signal)
            for budget in [1, 1 << 30] {
                let got = tran_errors(&r, &[&wp, &lp], class, budget).expect("streamed");
                assert_eq!(got[0].as_ref().expect("run"), &want, "budget {budget}");
                assert!(
                    got[1]
                        .as_ref()
                        .is_err_and(|e| e.contains("reference 3 run 2"))
                );
            }
        }
        // a selection judges the run only on the named reference signals; None = all shared
        let only_a = vec!["v(a)".to_string()];
        let none: Vec<String> = vec!["v(z)".into()];
        let sel = tran_errors_sel(
            &r,
            &[(&wp, None), (&wp, Some(&only_a)), (&wp, Some(&none))],
            Class::S,
            1,
        )
        .expect("streamed");
        let all = tran_errors(&r, &[&wp], Class::S, 1).expect("streamed");
        assert_eq!(sel[0].as_ref().expect("all"), all[0].as_ref().expect("all"));
        let a = sel[1].as_ref().expect("v(a)");
        assert!(a.iter().all(|d| d.signals == 1), "{a:?}");
        let z = sel[2].as_ref().expect("v(z)");
        assert!(z.iter().all(|d| d.signals == 0));
        // a truncated raw is refused at open, before any data is read
        let b = std::fs::read(&wp).expect("read");
        std::fs::write(&lp, &b[..b.len() - 7]).expect("write");
        assert!(RawIndex::open(&lp).is_err_and(|e| e.contains("truncated")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A sweep raw (AC complex, noise / DC / OP real): `steps` plots of `n` points, axis then one
    /// column per name (frequency axis times `stretch`), values `f(step, column, point)` (AC: imaginary part 0.3 x that + 1e-3).
    fn write_sweep(
        path: &Path,
        kind: AnalysisKind,
        names: &[&str],
        steps: usize,
        n: usize,
        stretch: f64,
        f: Sig,
    ) {
        use fs_out::C64;
        let axis_name = match kind {
            AnalysisKind::Dc => "v1",
            AnalysisKind::Op => "V(a0)",
            _ => "frequency",
        };
        let mut vars = vec![(axis_name.to_string(), "frequency".to_string())];
        vars.extend(names.iter().map(|s| (s.to_string(), "voltage".to_string())));
        let mut h = raw::RawHeader::for_kind(kind, "t", "d", vars);
        h.stepped = steps > 1;
        let ac = kind == AnalysisKind::Ac;
        let mut re: Vec<Vec<f64>> = vec![vec![]; names.len() + 1];
        for k in 0..steps {
            for i in 0..n {
                let x = match kind {
                    AnalysisKind::Dc => -1.0 + 2.0 * i as f64 / (n.max(2) - 1) as f64,
                    _ => stretch * 10f64.powf(1.0 + 0.05 * i as f64),
                };
                for (c, col) in re.iter_mut().enumerate() {
                    col.push(if c == 0 { x } else { f(k, c, i as f64) });
                }
            }
        }
        let cols: Vec<Column> = re
            .into_iter()
            .enumerate()
            .map(|(c, v)| {
                if ac {
                    Column::Complex(
                        v.iter()
                            .map(|&x| C64 {
                                re: x,
                                im: if c == 0 { 0.0 } else { 0.3 * x + 1e-3 },
                            })
                            .collect(),
                    )
                } else {
                    Column::Real(v)
                }
            })
            .collect();
        let mut b = std::fs::File::create(path).expect("create");
        raw::write_raw(&mut b, &h, &cols).expect("write");
    }

    fn sw_ref(k: usize, c: usize, i: f64) -> f64 {
        (1.0 + 0.1 * k as f64) * (c as f64) * 1e-3 / (1.0 + 1e-3 * i * i)
    }
    /// column 1 equal (ties at 0), column 2 off by a point-dependent factor, column 3 NaN at one point
    fn sw_run(k: usize, c: usize, i: f64) -> f64 {
        let v = sw_ref(k, c, i);
        match c {
            2 => v * (1.0 + 0.004 * (i * 0.7).sin() + 0.001 * k as f64),
            3 if i == 5.0 => f64::NAN,
            3 => v * (1.0 + 0.02 * (i * 0.3).cos()),
            _ => v,
        }
    }

    /// The streamed sweep comparison equals the in-memory one (`Debug` text, so
    /// NaN compares equal) for AC / noise / DC / OP, stepped, a run one point short (counted tail),
    /// NaN, ties, and the comparison errors; budgets from one signal per batch to all at once and
    /// collect limits from 0 (pure radix narrowing over many passes) to COLLECT_MAX. A measure
    /// without values (noise in an AC deck) is done in every pass (it walked off its histogram).
    #[test]
    fn streamed_sweep_equals_in_memory() {
        let dir = std::env::temp_dir().join(format!("fs-wavecmp-sw-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let (rp, wp) = (dir.join("r.raw"), dir.join("w.raw"));
        let names = ["V(a)", "V(b)", "V(c)"];
        // (tag, kind, ref steps, ref n, run steps, run n, run axis stretch, run values)
        type Case = (
            &'static str,
            AnalysisKind,
            usize,
            usize,
            usize,
            usize,
            f64,
            Sig,
        );
        let cases: [Case; 10] = [
            ("ac", AnalysisKind::Ac, 1, 61, 1, 61, 1.0, sw_run),
            ("ac same", AnalysisKind::Ac, 1, 61, 1, 61, 1.0, sw_ref),
            ("ac stepped", AnalysisKind::Ac, 3, 41, 3, 41, 1.0, sw_run),
            ("ac tail", AnalysisKind::Ac, 1, 61, 1, 60, 1.0, sw_run),
            ("noise", AnalysisKind::Noise, 2, 50, 2, 50, 1.0, sw_run),
            ("noise tail", AnalysisKind::Noise, 1, 20, 1, 21, 1.0, sw_run),
            ("dc", AnalysisKind::Dc, 1, 30, 1, 30, 1.0, sw_run),
            ("op", AnalysisKind::Op, 1, 1, 1, 1, 1.0, sw_run),
            ("plots", AnalysisKind::Ac, 3, 20, 2, 20, 1.0, sw_run),
            ("axes", AnalysisKind::Noise, 1, 20, 1, 20, 1.1, sw_run),
        ];
        for (tag, kind, rs, rn, ws, wn, st, f) in cases {
            write_sweep(&rp, kind, &names, rs, rn, 1.0, sw_ref);
            write_sweep(&wp, kind, &names, ws, wn, st, f);
            let want = crate::features::sweep_error_common(
                &std::fs::read(&rp).expect("read"),
                &std::fs::read(&wp).expect("read"),
            );
            match tag {
                "plots" | "axes" => assert!(want.is_err(), "{tag}: {want:?}"),
                "ac tail" => assert_eq!(want.as_ref().map(|w| (w.1, w.2)), Ok((1, 0))),
                "noise tail" => assert_eq!(want.as_ref().map(|w| (w.1, w.2)), Ok((0, 1))),
                _ => assert!(
                    want.as_ref().is_ok_and(|w| w.0.signals > 0),
                    "{tag}: {want:?}"
                ),
            }
            for budget in [1, 4000, 1 << 30] {
                for cm in [0, 3, 50, COLLECT_MAX] {
                    let got = sweep_stream_impl(
                        &rp,
                        &wp,
                        budget,
                        cm,
                        &crate::features::SweepOpts::default(),
                    )
                    .map(|x| (x.0, x.1, x.2));
                    assert_eq!(
                        format!("{got:?}"),
                        format!("{want:?}"),
                        "{tag} budget {budget} collect {cm}"
                    );
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
