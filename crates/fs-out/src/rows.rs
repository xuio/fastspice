//! Row-major in-memory store of one analysis' accepted rows (saved columns only,
//! appended in batches). The CLI's sink: rows are copied contiguously into fixed-size blocks
//! (no per-row allocation, no reallocation copies of earlier rows) and the `.raw` writer streams
//! them ([`crate::raw::write_raw_rows`]). Columns are materialized only for `.meas`.
//!
//! Two output modes keep long transients small (`gen/gen_22.net`: 28.6M rows of 35 columns):
//!
//! - **Streaming modified trap** ([`RowStore::stream_output`] with plain columns): each row is
//!   smoothed as soon as its successor arrives (one original row of delay, [`RowSink::row_flags`]
//!   carries the breakpoint flag), with exactly the arithmetic of
//!   [`crate::modtrap::apply_lt_rows`] on the same original neighbours, so the stored values are
//!   bitwise those of the batch pass. Without it the batch pass smooths in place later.
//! - **float32 storage** (same call, `f32`): when every consumer sees float32 values (the `.raw`
//!   stores float32 and `.meas`/`.four` measure float32, i.e. LTspice's default), the smoothed
//!   value is rounded to float32 once, on entry, instead of at writing and measuring: the same
//!   `as f32` of the same double, half the memory. The scale (time axis) always stays double.
//!
//! - **Spill** ([`RowStore::set_spill`], `fastspice --rows-mem MIB`): above a
//!   memory budget, full blocks go to a temporary file in a given directory (written once, in
//!   order, as their in-memory bytes) and are read back one block at a time by the readers
//!   ([`RowStore::for_each_row`], the column gathers, the `.raw` writer), so a long reference run
//!   (27M rows in 0.8 GB, references of 4.5 GB) holds about the budget instead of every
//!   row. The values are the same bits either way (tested). Random access to a spilled row
//!   ([`RowStore::values`]) and the in-place batch smoothing are not available on a spilled
//!   store; the CLI uses neither on a transient's rows (streamed smoothing). The file is removed
//!   when the store (and every clone of it) is dropped or begins a new analysis.
//!
//! The store records what it did ([`RowStore::smoothed`], [`RowStore::is_f32`]); the output
//! pipeline refuses a combination that would change a result (smoothing twice, double output
//! from float32 rows) instead of producing it.

use fs_ir::output::{RowFlags, RowSink, Waveforms};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Values per block (1 MiB of f64): large enough that block switches are rare, small enough
/// that the unused tail of the last block costs little.
const BLOCK_VALUES: usize = 1 << 17;

/// The stored values: double, or float32 (already rounded; see the module doc).
#[derive(Clone, Debug)]
enum Blocks {
    F64(Vec<Vec<f64>>),
    F32(Vec<Vec<f32>>),
}

/// One stored row (`ncols` values).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Row<'a> {
    F64(&'a [f64]),
    F32(&'a [f32]),
}

impl Row<'_> {
    pub fn len(&self) -> usize {
        match self {
            Row::F64(v) => v.len(),
            Row::F32(v) => v.len(),
        }
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// Value `i` (a float32 value widened exactly).
    #[inline]
    pub fn get(&self, i: usize) -> f64 {
        match self {
            Row::F64(v) => v[i],
            Row::F32(v) => v[i] as f64,
        }
    }
    pub fn to_f64(&self) -> Vec<f64> {
        (0..self.len()).map(|i| self.get(i)).collect()
    }
}

/// A spill file without a name (nothing is left behind when the process is killed);
/// its data goes when the last store holding it drops it. Read back through this handle.
#[derive(Debug)]
struct SpillFile(crate::tmpfile::ScratchFile);

/// Spill state of one analysis: the first `blocks` blocks are in `file` (their in-memory
/// vectors are empty), each the full block's bytes in order.
#[derive(Debug)]
struct Spill {
    file: Arc<SpillFile>,
    /// Append handle; `None` in a clone (a clone keeps further blocks in memory, so the shared
    /// file is only ever appended by its creator, past what any clone reads).
    writer: Option<std::fs::File>,
    blocks: usize,
}

impl Clone for Spill {
    fn clone(&self) -> Self {
        Spill {
            file: Arc::clone(&self.file),
            writer: None,
            blocks: self.blocks,
        }
    }
}

/// Distinct spill file names within a process.
static SPILL_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Streaming modified-trap state: original rows k-1 (`prev`) and k (`cur`, not yet stored).
#[derive(Clone, Debug)]
struct Stream {
    /// Maximal runs `[a, b)` of smoothed columns ([`crate::modtrap::smoothed_runs`]).
    runs: Vec<(usize, usize)>,
    prev: Vec<f64>,
    cur: Vec<f64>,
    /// Row k lies on a breakpoint (stored unsmoothed).
    cur_plain: bool,
    /// Row k is waiting for its successor.
    pending: bool,
    out: Vec<f64>,
    /// The blend alternation watch (counters; output only).
    alt: crate::modtrap::AltWatch,
}

/// Accepted rows of one analysis, row-major: row `k` holds the saved values at `scale[k]`.
#[derive(Clone, Debug)]
pub struct RowStore {
    analysis: String,
    columns: Vec<String>,
    /// Values per row (`columns.len()`; twice that for complex `.ac` rows: re, im per column).
    ncols: usize,
    /// Values per incoming row (`ncols` without a selection) and, with one, which of them are
    /// stored ([`RowStore::select`]).
    wide: usize,
    pick: Option<Vec<usize>>,
    /// Complex rows (`.ac`): column `c` at value positions `2c` (re), `2c + 1` (im).
    complex: bool,
    /// Rows per block (>= 1).
    rows_per_block: usize,
    block_values: usize,
    /// Full blocks hold exactly `rows_per_block * ncols` values; only the last may hold fewer.
    blocks: Blocks,
    /// Rows whose values are in `blocks` (`len()` minus a row held back by the stream).
    stored: usize,
    scale: Vec<f64>,
    /// A row had fewer values than columns (padded with NaN; [`RowStore::check`] reports it).
    ragged: bool,
    stream: Option<Box<Stream>>,
    smoothed: bool,
    /// Spill configuration (directory, in-memory budget in bytes); kept across analyses.
    spill_cfg: Option<(PathBuf, usize)>,
    spill: Option<Spill>,
    /// The spill failed (file not creatable or writable): the store keeps rows in memory.
    spill_error: Option<String>,
    /// Raw stream tap: every stored row also goes to it.
    tap: TapSlot,
    /// Rows are kept (false only with a tap: the store then keeps no values and only the last
    /// few scale values, `scale_base` counting the dropped ones).
    keep: bool,
    scale_base: usize,
    /// (cost only): the blend alternation watch (counters, read only by `--stats`)
    /// is off: [`RowStore::blend_alt`] then reports zeros. Output values are unchanged.
    alt_off: bool,
}

/// A [`RowStore`]'s raw stream tap. Cloning a store drops its tap (one point, one feed).
#[derive(Default)]
struct TapSlot(Option<Box<crate::fsrs::StoreTap>>);

impl Clone for TapSlot {
    fn clone(&self) -> Self {
        TapSlot(None)
    }
}

impl std::fmt::Debug for TapSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "tap" } else { "no tap" })
    }
}

/// Scale values a store without kept rows holds at most before it drops the older ones (the
/// streamed modified trap needs the last three).
const SCALE_WINDOW: usize = 4096;

impl Default for RowStore {
    fn default() -> Self {
        RowStore::with_block_values(BLOCK_VALUES)
    }
}

impl RowStore {
    pub fn new() -> Self {
        RowStore::default()
    }

    /// A store with a given block size in values (tests use tiny blocks to cross boundaries).
    pub fn with_block_values(block_values: usize) -> Self {
        RowStore {
            analysis: String::new(),
            columns: Vec::new(),
            ncols: 0,
            wide: 0,
            pick: None,
            complex: false,
            rows_per_block: 1,
            block_values: block_values.max(1),
            blocks: Blocks::F64(Vec::new()),
            stored: 0,
            scale: Vec::new(),
            ragged: false,
            stream: None,
            smoothed: false,
            spill_cfg: None,
            spill: None,
            spill_error: None,
            tap: TapSlot(None),
            alt_off: false,
            keep: true,
            scale_base: 0,
        }
    }

    /// Feed every stored row to a raw stream tap from the next analysis on; `keep` = false
    /// stores no values (memory O(1) per analysis; nothing can read the rows afterwards).
    pub fn set_tap(&mut self, tap: crate::fsrs::StoreTap, keep: bool) {
        self.tap = TapSlot(Some(Box::new(tap)));
        self.keep = keep;
    }

    /// The tap, removed (the run's end: [`crate::fsrs::StoreTap::finish`]).
    pub fn take_tap(&mut self) -> Option<crate::fsrs::StoreTap> {
        self.tap.0.take().map(|t| *t)
    }

    /// The store keeps its rows (always without a tap).
    pub fn keeps_rows(&self) -> bool {
        self.keep
    }

    /// Free the stored rows (nothing reads them any more): the store then is one that kept none
    /// ([`RowStore::set_tap`] with `keep` = false). The spill file goes too.
    pub fn drop_rows(&mut self) {
        self.finish();
        self.scale_base = self.len();
        self.scale = Vec::new();
        self.keep = false;
        self.blocks = match self.blocks {
            Blocks::F64(_) => Blocks::F64(Vec::new()),
            Blocks::F32(_) => Blocks::F32(Vec::new()),
        };
        self.spill = None;
    }

    /// Spill full blocks to a temporary file in `dir` once the stored values exceed
    /// `mem_bytes` (at least one block stays in memory). Applies from the next stored block on;
    /// kept across analyses. See the module doc.
    pub fn set_spill(&mut self, dir: &Path, mem_bytes: usize) {
        self.spill_cfg = Some((dir.to_path_buf(), mem_bytes));
    }

    /// Blocks of the current analysis on disk.
    pub fn spilled_blocks(&self) -> usize {
        self.spill.as_ref().map_or(0, |s| s.blocks)
    }

    /// Why spilling stopped (the rows then stay in memory), if it did.
    pub fn spill_error(&self) -> Option<&str> {
        self.spill_error.as_deref()
    }

    fn value_bytes(&self) -> usize {
        match self.blocks {
            Blocks::F64(_) => 8,
            Blocks::F32(_) => 4,
        }
    }

    /// After a block filled up: move full in-memory blocks to the spill file while the
    /// in-memory values exceed the budget (the newest block always stays).
    fn maybe_spill(&mut self) {
        let Some((dir, budget)) = self.spill_cfg.clone() else {
            return;
        };
        if self.spill_error.is_some() || self.ncols == 0 {
            return;
        }
        let nblocks = match &self.blocks {
            Blocks::F64(b) => b.len(),
            Blocks::F32(b) => b.len(),
        };
        let done = self.spilled_blocks();
        let block_bytes = self.rows_per_block * self.ncols * self.value_bytes();
        // full blocks in memory: done..nblocks-1 (the last block is being filled)
        let in_mem = nblocks.saturating_sub(done);
        if in_mem < 2 || in_mem * block_bytes <= budget {
            return;
        }
        if self.spill.as_ref().is_some_and(|s| s.writer.is_none()) {
            return; // a clone: never appends to the shared file
        }
        if self.spill.is_none() {
            let name = format!(
                ".fsrows-{}-{}.tmp",
                crate::tmpfile::proc_tag(),
                SPILL_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            let path = dir.join(name);
            match crate::tmpfile::ScratchFile::create(path.clone(), true)
                .and_then(|f| Ok((f.writer()?, f)))
            {
                Ok((w, f)) => {
                    self.spill = Some(Spill {
                        file: Arc::new(SpillFile(f)),
                        writer: Some(w),
                        blocks: 0,
                    })
                }
                Err(e) => {
                    self.spill_error = Some(format!("{}: {e}", path.display()));
                    return;
                }
            }
        }
        let mut bytes: Vec<u8> = Vec::with_capacity(block_bytes);
        for b in done..nblocks - 1 {
            bytes.clear();
            match &self.blocks {
                Blocks::F64(v) => v[b]
                    .iter()
                    .for_each(|x| bytes.extend_from_slice(&x.to_le_bytes())),
                Blocks::F32(v) => v[b]
                    .iter()
                    .for_each(|x| bytes.extend_from_slice(&x.to_le_bytes())),
            }
            let sp = self.spill.as_mut().expect("spill");
            let w = sp.writer.as_mut().expect("writer");
            if let Err(e) = w.write_all(&bytes) {
                self.spill_error = Some(format!("{}: {e}", sp.file.0.path.display()));
                return;
            }
            sp.blocks += 1;
            match &mut self.blocks {
                Blocks::F64(v) => v[b] = Vec::new(),
                Blocks::F32(v) => v[b] = Vec::new(),
            }
        }
        if let Some(w) = self.spill.as_mut().and_then(|s| s.writer.as_mut()) {
            if let Err(e) = w.flush() {
                self.spill_error = Some(e.to_string());
            }
        }
    }

    /// Calls `f` with every stored row in order; spilled blocks are read back one at a time
    /// (bounded memory). `Err`: a spilled block could not be read.
    pub fn for_each_row(&self, mut f: impl FnMut(Row<'_>)) -> Result<(), String> {
        if !self.keep {
            return Err("rows: not kept (they went to the raw stream)".into());
        }
        let n = self.ncols;
        if n == 0 {
            for _ in 0..self.stored {
                f(Row::F64(&[]));
            }
            return Ok(());
        }
        let done = self.spilled_blocks();
        let mut rd = match &self.spill {
            Some(s) if s.blocks > 0 => Some(std::io::BufReader::new(
                crate::tmpfile::PosReader::new(&s.file.0.file),
            )),
            _ => None,
        };
        let full = self.rows_per_block * n;
        let mut bytes = vec![
            0u8;
            if done > 0 {
                full * self.value_bytes()
            } else {
                0
            }
        ];
        let read = |rd: &mut Option<std::io::BufReader<crate::tmpfile::PosReader<'_>>>,
                    bytes: &mut [u8]|
         -> Result<(), String> {
            rd.as_mut()
                .expect("reader")
                .read_exact(bytes)
                .map_err(|e| format!("rows spill: {e}"))
        };
        match &self.blocks {
            Blocks::F64(v) => {
                let mut buf: Vec<f64> = Vec::new();
                for (b, blk) in v.iter().enumerate() {
                    let data: &[f64] = if b < done {
                        read(&mut rd, &mut bytes)?;
                        buf.clear();
                        buf.extend(
                            bytes
                                .chunks_exact(8)
                                .map(|c| f64::from_le_bytes(c.try_into().expect("8 bytes"))),
                        );
                        &buf
                    } else {
                        blk
                    };
                    data.chunks_exact(n).for_each(|r| f(Row::F64(r)));
                }
            }
            Blocks::F32(v) => {
                let mut buf: Vec<f32> = Vec::new();
                for (b, blk) in v.iter().enumerate() {
                    let data: &[f32] = if b < done {
                        read(&mut rd, &mut bytes)?;
                        buf.clear();
                        buf.extend(
                            bytes
                                .chunks_exact(4)
                                .map(|c| f32::from_le_bytes(c.try_into().expect("4 bytes"))),
                        );
                        &buf
                    } else {
                        blk
                    };
                    data.chunks_exact(n).for_each(|r| f(Row::F32(r)));
                }
            }
        }
        Ok(())
    }

    /// Output mode of the analysis just begun, before its first row: `plain_cols` = `Some`
    /// smooths while streaming (modified trap, LTspice's rule: `plain_cols[c]` columns and
    /// breakpoint rows keep their values, [`crate::modtrap::plain_columns`]); `f32` stores the
    /// values rounded to float32. Returns false and changes nothing if the store already holds
    /// rows (the batch path then applies, in double).
    pub fn stream_output(&mut self, plain_cols: Option<&[bool]>, f32: bool) -> bool {
        if !self.scale.is_empty() {
            return false;
        }
        if f32 {
            self.blocks = Blocks::F32(Vec::new());
        }
        self.stream = plain_cols.map(|p| {
            Box::new(Stream {
                runs: crate::modtrap::smoothed_runs(self.ncols, p),
                prev: vec![0.0; self.ncols],
                cur: vec![0.0; self.ncols],
                cur_plain: false,
                pending: false,
                out: vec![0.0; self.ncols],
                alt: crate::modtrap::AltWatch::new(&self.columns),
            })
        });
        self.smoothed = self.stream.is_some();
        true
    }

    /// Keep only the columns with `keep[c]` of the analysis just begun, before its first row and
    /// after [`RowStore::stream_output`]: the smoothing, its counters and the tap still see whole
    /// rows. Real rows only.
    pub fn select(&mut self, keep: &[bool]) {
        assert!(self.scale.is_empty() && !self.complex && self.pick.is_none());
        let pick: Vec<usize> = (0..self.ncols).filter(|&c| keep[c]).collect();
        self.columns = pick.iter().map(|&c| self.columns[c].clone()).collect();
        self.ncols = pick.len();
        self.rows_per_block = (self.block_values / self.ncols.max(1)).max(1);
        self.pick = Some(pick);
    }

    /// The values are modified-trap smoothed (streamed, [`RowStore::stream_output`], or in place,
    /// [`crate::modtrap::apply_lt_rows`]).
    pub fn smoothed(&self) -> bool {
        self.smoothed
    }
    pub(crate) fn set_smoothed(&mut self) {
        self.smoothed = true;
    }
    /// The values are stored as float32.
    pub fn is_f32(&self) -> bool {
        matches!(self.blocks, Blocks::F32(_))
    }

    pub fn analysis(&self) -> &str {
        &self.analysis
    }
    /// Switch the blend alternation watch (counters) on or off; on by default.
    /// Off when nothing reads [`RowStore::blend_alt`] (no `--stats`): the rows are unchanged.
    pub fn set_alt_counters(&mut self, on: bool) {
        self.alt_off = !on;
    }

    /// What the blend alternation watch saw while streaming the modified trap (counters;
    /// `None` without streamed smoothing).
    pub fn blend_alt(&self) -> Option<crate::modtrap::AltStats> {
        self.stream.as_ref().map(|s| s.alt.stats)
    }
    /// Column names as the core sent them (LTspice style: `V(n1)`, `I(V1)`, ...).
    pub fn columns(&self) -> &[String] {
        &self.columns
    }
    /// Number of columns.
    pub fn ncols(&self) -> usize {
        self.columns.len()
    }
    /// Complex rows (`.ac`): every column holds (re, im).
    pub fn is_complex(&self) -> bool {
        self.complex
    }
    /// Complex columns `cols` (indices) as vectors, in one pass (complex stores only).
    pub fn complex_columns(&self, cols: &[usize]) -> Result<Vec<Vec<crate::plot::C64>>, String> {
        assert!(self.complex, "not a complex store");
        let n = self.len();
        let mut out: Vec<Vec<crate::plot::C64>> =
            cols.iter().map(|_| Vec::with_capacity(n)).collect();
        self.for_each_row(|r| {
            for (o, &c) in out.iter_mut().zip(cols) {
                o.push(crate::plot::C64::new(r.get(2 * c), r.get(2 * c + 1)));
            }
        })?;
        Ok(out)
    }
    /// Number of rows.
    pub fn len(&self) -> usize {
        self.scale_base + self.scale.len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    /// The scale (time) of every row.
    pub fn scale(&self) -> &[f64] {
        &self.scale
    }

    #[inline]
    fn at(&self, k: usize) -> (usize, usize) {
        (
            k / self.rows_per_block,
            (k % self.rows_per_block) * self.ncols,
        )
    }

    /// The values of row `k` (`ncols` of them). Panics if row `k` is not stored (`k >= len()`,
    /// or the last row of an unfinished stream: [`RowStore::finish`]).
    #[inline]
    pub fn values(&self, k: usize) -> Row<'_> {
        assert!(k < self.stored, "row {k} out of range");
        let n = self.ncols;
        if n == 0 {
            return Row::F64(&[]);
        }
        let (b, o) = self.at(k);
        assert!(
            b >= self.spilled_blocks(),
            "row {k} is spilled (no random access to a spilled store)"
        );
        match &self.blocks {
            Blocks::F64(v) => Row::F64(&v[b][o..o + n]),
            Blocks::F32(v) => Row::F32(&v[b][o..o + n]),
        }
    }

    /// Row `k` mutably and row `k + 1` (in-place smoothing of a double store). `None` for a
    /// float32 store. Panics if `k + 1` is not stored.
    #[inline]
    pub(crate) fn row_and_next(&mut self, k: usize) -> Option<(&mut [f64], &[f64])> {
        assert!(k + 1 < self.stored, "row {k} has no successor");
        let n = self.ncols;
        let (b0, o0) = self.at(k);
        let (b1, o1) = self.at(k + 1);
        if b0 < self.spilled_blocks() {
            return None;
        }
        let Blocks::F64(blocks) = &mut self.blocks else {
            return None;
        };
        if n == 0 {
            return Some((&mut [], &[]));
        }
        Some(if b0 == b1 {
            let (lo, hi) = blocks[b0].split_at_mut(o1);
            (&mut lo[o0..o0 + n], &hi[..n])
        } else {
            let (lo, hi) = blocks.split_at_mut(b1);
            (&mut lo[b0][o0..o0 + n], &hi[0][o1..o1 + n])
        })
    }

    /// Every stored row in order (empty rows when there are no columns), of a store that has
    /// not spilled (panics otherwise; [`RowStore::for_each_row`] reads any store).
    pub fn rows(&self) -> Box<dyn Iterator<Item = Row<'_>> + '_> {
        assert!(
            self.spilled_blocks() == 0,
            "rows(): the store has spilled; use for_each_row"
        );
        let n = self.ncols;
        if n == 0 {
            return Box::new(std::iter::repeat_n(Row::F64(&[]), self.stored));
        }
        match &self.blocks {
            Blocks::F64(b) => Box::new(b.iter().flat_map(move |b| b.chunks_exact(n).map(Row::F64))),
            Blocks::F32(b) => Box::new(b.iter().flat_map(move |b| b.chunks_exact(n).map(Row::F32))),
        }
    }

    /// Column `c` as a vector (gathered from the rows; complex stores: re, im interleaved).
    /// Panics if a spilled block cannot be read back (the fallible gathers are
    /// [`RowStore::columns_mapped`] and [`RowStore::complex_columns`]).
    pub fn column(&self, c: usize) -> Vec<f64> {
        assert!(c < self.ncols(), "column {c} out of range");
        let mut out = Vec::with_capacity(self.len() * if self.complex { 2 } else { 1 });
        let complex = self.complex;
        self.for_each_row(|r| {
            if complex {
                out.extend([r.get(2 * c), r.get(2 * c + 1)]);
            } else {
                out.push(r.get(c));
            }
        })
        .expect("rows spill read");
        out
    }

    /// The rows with the columns in the order `names`; `Err`: other columns than those.
    pub fn in_order(&self, names: &[String]) -> Result<RowStore, String> {
        if names.len() != self.columns.len() {
            let (a, b) = (names.len(), self.columns.len());
            return Err(format!(
                "raw: a step has {b} columns, the first one {a} (columns differ)"
            ));
        }
        let order = crate::fsrs::places(names, &self.columns)
            .map_err(|n| format!("raw: a step has no column {n} (columns differ)"))?;
        let mut out = RowStore::default();
        out.begin(&self.analysis, names);
        let wide = if self.complex { 2 } else { 1 };
        let mut own = Vec::with_capacity(self.ncols);
        let mut k = 0;
        self.for_each_row(|r| {
            own.clear();
            for &c in &order {
                own.extend((0..wide).map(|i| r.get(wide * c + i)));
            }
            out.push_row(self.scale[k], &own);
            k += 1;
        })?;
        out.finish();
        Ok(out)
    }

    /// Columns `cols` (indices, in this order) as vectors, each mapped by `f`, in one pass.
    pub fn columns_mapped<T>(
        &self,
        cols: &[usize],
        f: impl Fn(f64) -> T,
    ) -> Result<Vec<Vec<T>>, String> {
        let n = self.len();
        let mut out: Vec<Vec<T>> = cols.iter().map(|_| Vec::with_capacity(n)).collect();
        self.for_each_row(|r| {
            for (o, &c) in out.iter_mut().zip(cols) {
                o.push(f(r.get(c)));
            }
        })?;
        Ok(out)
    }

    /// The store is complete and rectangular: every row is stored ([`RowStore::finish`]) and
    /// had a value for every column. Error text for a ragged store as the column-major path
    /// reports a ragged analysis ([`crate::Plot::new`]).
    pub fn check(&self) -> Result<(), String> {
        if self.ragged {
            Err("plot: columns differ in length".into())
        } else if self.stored != self.len() {
            Err("rows: the last row was not stored (stream not finished)".into())
        } else {
            Ok(())
        }
    }

    /// Store the values of the next row (exactly `wide` of them).
    fn store(&mut self, values: &[f64]) {
        if let Some(t) = self.tap.0.as_mut() {
            t.row(self.scale[self.stored - self.scale_base], values);
            if !self.keep {
                self.stored += 1;
                return;
            }
        }
        let n = self.ncols;
        if n > 0 {
            let new_block = self.stored % self.rows_per_block == 0;
            if new_block && self.stored > 0 && self.spill_cfg.is_some() {
                // the previous block is full
                self.maybe_spill();
            }
            let cap = self.rows_per_block * n;
            match &mut self.blocks {
                Blocks::F64(b) => {
                    if new_block {
                        b.push(Vec::with_capacity(cap));
                    }
                    let b = b.last_mut().expect("block");
                    match &self.pick {
                        Some(p) => b.extend(p.iter().map(|&c| values[c])),
                        None => b.extend_from_slice(values),
                    }
                }
                Blocks::F32(b) => {
                    if new_block {
                        b.push(Vec::with_capacity(cap));
                    }
                    // the conversion the raw writer and `.meas` apply to a double value
                    let b = b.last_mut().expect("block");
                    match &self.pick {
                        Some(p) => b.extend(p.iter().map(|&c| values[c] as f32)),
                        None => b.extend(values.iter().map(|&v| v as f32)),
                    }
                }
            }
        }
        self.stored += 1;
    }

    /// Append one row (values beyond `wide` are ignored, missing ones mark the store ragged).
    pub fn push_row(&mut self, scale: f64, values: &[f64]) {
        self.push_row_flags(scale, values, RowFlags::default());
    }

    /// [`RowStore::push_row`] with the row's flags (a breakpoint row stays unsmoothed, and so do
    /// both rows around a located switch flip).
    pub fn push_row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        let n = self.wide;
        let full: std::borrow::Cow<'_, [f64]> = if values.len() >= n {
            std::borrow::Cow::Borrowed(&values[..n])
        } else {
            self.ragged = true;
            let mut v = values.to_vec();
            v.resize(n, f64::NAN);
            std::borrow::Cow::Owned(v)
        };
        self.scale.push(scale);
        if !self.keep && self.scale.len() > SCALE_WINDOW {
            // no rows kept: the stream needs the last three scale values only
            let d = self.scale.len() - 3;
            self.scale.drain(..d);
            self.scale_base += d;
        }
        let Some(mut st) = self.stream.take() else {
            self.store(&full);
            return;
        };
        let b = self.scale_base;
        let k = b + self.scale.len() - 1; // index of the new row
        if st.pending {
            // emit row k-1 now that its successor is known (spec: crate::modtrap)
            let j = k - 1;
            let st = &mut *st;
            if j == 0 || st.cur_plain || flags.flip || st.runs.is_empty() {
                self.store(&st.cur);
            } else {
                let sc = &self.scale;
                let w = crate::modtrap::weight(sc[j - 1 - b], sc[j - b], sc[k - b]);
                st.out.copy_from_slice(&st.cur);
                for &(a, b) in &st.runs {
                    // the same blend per column, over slices (no index checks: it vectorizes)
                    let (o, p, c, f) = (
                        &mut st.out[a..b],
                        &st.prev[a..b],
                        &st.cur[a..b],
                        &full[a..b],
                    );
                    for (((o, &p), &c), &f) in o.iter_mut().zip(p).zip(c).zip(f) {
                        *o = crate::modtrap::blend(p, c, f, w);
                    }
                }
                if !self.alt_off {
                    st.alt
                        .row(&st.runs, &st.prev, &st.cur, &full, w, self.scale[j - b]);
                }
                self.store(&st.out);
            }
            std::mem::swap(&mut st.prev, &mut st.cur);
        }
        st.cur.copy_from_slice(&full);
        st.cur_plain = flags.breakpoint;
        st.pending = true;
        self.stream = Some(st);
    }

    /// Store a row the stream still holds back (the last row, unchanged). Idempotent; called by
    /// [`RowSink::end`] and by the output pipeline before reading.
    pub fn finish(&mut self) {
        if let Some(mut st) = self.stream.take() {
            if st.pending {
                st.pending = false;
                self.store(&st.cur);
            }
            self.stream = Some(st);
        }
    }

    /// Row-major copy of column-major waveforms (columns beyond the shorter of `columns` and
    /// `data` are dropped, as [`crate::Plot::from_waveforms`] does). `with_axis`: the scale is a
    /// column of the analysis (every analysis but the operating point), so its length counts.
    pub fn from_waveforms(w: &Waveforms, with_axis: bool) -> Result<RowStore, String> {
        let nc = w.columns.len().min(w.data.len());
        let data = &w.data[..nc];
        let n = if with_axis {
            w.scale.len()
        } else {
            data.first().map_or(0, Vec::len)
        };
        let width = if matches!(w.analysis.as_str(), "ac" | "hb") {
            2
        } else {
            1
        };
        if data.iter().any(|c| c.len() != width * n) {
            return Err("plot: columns differ in length".into());
        }
        let mut s = RowStore::default();
        s.begin(&w.analysis, &w.columns[..nc]);
        let mut row = vec![0.0; width * nc];
        for k in 0..n {
            for (v, c) in row.chunks_exact_mut(width).zip(data) {
                v.copy_from_slice(&c[width * k..width * (k + 1)]);
            }
            // the operating point has no axis column: its scale is not part of the plot
            s.push_row(w.scale.get(k).copied().unwrap_or(0.0), &row);
        }
        Ok(s)
    }

    /// Column-major copy (of the stored rows).
    pub fn to_waveforms(&self) -> Waveforms {
        Waveforms {
            analysis: self.analysis.clone(),
            columns: self.columns.clone(),
            scale: self.scale[..self.stored].to_vec(),
            data: (0..self.ncols()).map(|c| self.column(c)).collect(),
        }
    }

    /// Serialize the finished store (stream flushed first, [`RowStore::finish`]) for another
    /// process (fs-cli `--jobs` point workers): every field a reader of the store sees and the
    /// stored values bit for bit (spilled blocks are read back). [`RowStore::read_wire`] inverts
    /// it. Little-endian; strings and vectors length-prefixed.
    pub fn write_wire(&mut self, w: &mut dyn Write) -> std::io::Result<()> {
        self.finish();
        let u = |w: &mut dyn Write, v: u64| w.write_all(&v.to_le_bytes());
        let s = |w: &mut dyn Write, v: &str| {
            w.write_all(&(v.len() as u64).to_le_bytes())?;
            w.write_all(v.as_bytes())
        };
        s(w, &self.analysis)?;
        u(w, self.columns.len() as u64)?;
        for c in &self.columns {
            s(w, c)?;
        }
        u(w, self.ncols as u64)?;
        u(w, self.rows_per_block as u64)?;
        u(w, self.block_values as u64)?;
        u(w, self.stored as u64)?;
        let flags = u64::from(self.complex)
            | u64::from(self.ragged) << 1
            | u64::from(self.smoothed) << 2
            | u64::from(self.is_f32()) << 3
            | u64::from(self.spill_error.is_some()) << 4
            | u64::from(!self.keep) << 5;
        u(w, flags)?;
        if let Some(e) = &self.spill_error {
            s(w, e)?;
        }
        u(w, self.scale.len() as u64)?;
        let mut buf = Vec::with_capacity(self.scale.len() * 8);
        for x in &self.scale {
            buf.extend_from_slice(&x.to_le_bytes());
        }
        w.write_all(&buf)?;
        if !self.keep {
            return Ok(());
        }
        let mut err = None;
        let mut buf = Vec::new();
        self.for_each_row(|r| {
            buf.clear();
            match r {
                Row::F64(v) => v
                    .iter()
                    .for_each(|x| buf.extend_from_slice(&x.to_le_bytes())),
                Row::F32(v) => v
                    .iter()
                    .for_each(|x| buf.extend_from_slice(&x.to_le_bytes())),
            }
            if err.is_none()
                && let Err(e) = w.write_all(&buf)
            {
                err = Some(e);
            }
        })
        .map_err(std::io::Error::other)?;
        err.map_or(Ok(()), Err)
    }

    /// The store [`RowStore::write_wire`] wrote; `spill` = [`RowStore::set_spill`]'s
    /// configuration of the receiving side (full blocks then go to its spill file as they are
    /// read, bounded memory).
    pub fn read_wire(r: &mut dyn Read, spill: Option<(&Path, usize)>) -> std::io::Result<RowStore> {
        fn u(r: &mut dyn Read) -> std::io::Result<u64> {
            let mut b = [0u8; 8];
            r.read_exact(&mut b)?;
            Ok(u64::from_le_bytes(b))
        }
        fn n(r: &mut dyn Read) -> std::io::Result<usize> {
            usize::try_from(u(r)?).map_err(std::io::Error::other)
        }
        fn s(r: &mut dyn Read) -> std::io::Result<String> {
            let len = n(r)?;
            let mut b = Vec::new();
            r.take(len as u64).read_to_end(&mut b)?;
            if b.len() != len {
                return Err(std::io::ErrorKind::UnexpectedEof.into());
            }
            String::from_utf8(b).map_err(std::io::Error::other)
        }
        let bad = |m: &str| std::io::Error::new(std::io::ErrorKind::InvalidData, m.to_string());
        let analysis = s(r)?;
        let nc = n(r)?;
        let columns = (0..nc).map(|_| s(r)).collect::<std::io::Result<Vec<_>>>()?;
        let ncols = n(r)?;
        let rows_per_block = n(r)?;
        let block_values = n(r)?;
        let stored = n(r)?;
        let flags = u(r)?;
        if rows_per_block == 0 || block_values == 0 || flags >> 6 != 0 {
            return Err(bad("rows wire: bad header"));
        }
        let spill_error = if flags & 16 != 0 { Some(s(r)?) } else { None };
        let ns = n(r)?;
        // a store without rows ([`RowStore::drop_rows`]): the last few scale entries at most
        let keep = flags & 32 == 0;
        if stored > ns && keep {
            return Err(bad("rows wire: more stored rows than scale entries"));
        }
        let mut st = RowStore::with_block_values(block_values);
        st.analysis = analysis;
        st.columns = columns;
        (st.ncols, st.wide) = (ncols, ncols);
        st.complex = flags & 1 != 0;
        st.ragged = flags & 2 != 0;
        st.smoothed = flags & 4 != 0;
        st.rows_per_block = rows_per_block;
        st.spill_error = spill_error;
        st.keep = keep;
        st.scale_base = if keep { 0 } else { stored.saturating_sub(ns) };
        st.spill_cfg = spill.map(|(d, m)| (d.to_path_buf(), m));
        let mut b8 = [0u8; 8];
        st.scale.reserve_exact(ns);
        for _ in 0..ns {
            r.read_exact(&mut b8)?;
            st.scale.push(f64::from_le_bytes(b8));
        }
        let f32 = flags & 8 != 0;
        st.blocks = if f32 {
            Blocks::F32(Vec::new())
        } else {
            Blocks::F64(Vec::new())
        };
        if ncols > 0 && keep {
            let width = if f32 { 4 } else { 8 };
            let mut left = stored
                .checked_mul(ncols)
                .ok_or_else(|| bad("rows wire: size overflow"))?;
            let full = rows_per_block * ncols;
            let mut bytes = Vec::new();
            let mut nb = 0usize;
            while left > 0 {
                if nb > 0 && st.spill_cfg.is_some() {
                    st.maybe_spill();
                }
                let k = left.min(full);
                bytes.resize(k * width, 0);
                r.read_exact(&mut bytes)?;
                match &mut st.blocks {
                    Blocks::F64(v) => {
                        let mut blk = Vec::with_capacity(full);
                        blk.extend(
                            bytes
                                .chunks_exact(8)
                                .map(|c| f64::from_le_bytes(c.try_into().expect("8 bytes"))),
                        );
                        v.push(blk);
                    }
                    Blocks::F32(v) => {
                        let mut blk = Vec::with_capacity(full);
                        blk.extend(
                            bytes
                                .chunks_exact(4)
                                .map(|c| f32::from_le_bytes(c.try_into().expect("4 bytes"))),
                        );
                        v.push(blk);
                    }
                }
                left -= k;
                nb += 1;
            }
        }
        st.stored = stored;
        Ok(st)
    }
}

impl RowSink for RowStore {
    /// Starts an analysis: double storage, no streaming smoothing (until
    /// [`RowStore::stream_output`]).
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        self.analysis = analysis.to_string();
        self.columns = columns.to_vec();
        self.complex = matches!(analysis, "ac" | "hb");
        self.ncols = columns.len() * if self.complex { 2 } else { 1 };
        (self.wide, self.pick) = (self.ncols, None);
        self.rows_per_block = (self.block_values / self.ncols.max(1)).max(1);
        self.blocks = Blocks::F64(Vec::new());
        self.stored = 0;
        self.scale.clear();
        self.scale_base = 0;
        self.ragged = false;
        self.stream = None;
        self.smoothed = false;
        self.spill = None;
        self.spill_error = None;
        if let Some(t) = self.tap.0.as_mut() {
            t.begin(columns, self.complex);
        }
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.push_row(scale, values);
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        self.push_row_flags(scale, values, flags);
    }
    fn end(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// the wire form gives back the same rows bit for bit and the same flags, for
    /// double, streamed float32, complex, spilled (sender) and spilling (receiver) stores.
    #[test]
    fn wire_round_trip_is_bit_identical() {
        let dir = std::env::temp_dir().join(format!("fsrows-wire-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dump = |s: &RowStore| {
            let mut v = Vec::new();
            s.for_each_row(|r| v.extend(r.to_f64().iter().map(|x| x.to_bits())))
                .unwrap();
            (
                v,
                s.scale().iter().map(|x| x.to_bits()).collect::<Vec<_>>(),
                s.columns().to_vec(),
                (s.is_f32(), s.smoothed(), s.is_complex(), s.len(), s.check()),
            )
        };
        for (analysis, nc, rows, stream, spill_tx, spill_rx) in [
            ("tran", 3, 1000, None, false, false),
            ("tran", 4, 777, Some(true), false, false),
            ("tran", 4, 777, Some(false), true, true),
            ("ac", 2, 50, None, false, true),
            ("op", 0, 1, None, false, false),
        ] {
            let mut a = RowStore::with_block_values(64);
            if spill_tx {
                a.set_spill(&dir, 1);
            }
            a.begin(analysis, &cols(nc));
            if let Some(f32) = stream {
                let plain = vec![false; a.ncols];
                assert!(a.stream_output(Some(&plain), f32));
            }
            for k in 0..rows {
                let v: Vec<f64> = (0..a.ncols)
                    .map(|c| ((k * 37 + c * 11) % 101) as f64 * 1.0e-3 - 0.05)
                    .collect();
                a.push_row_flags(k as f64 * 1e-9, &v, RowFlags::default());
            }
            a.end();
            assert_eq!(spill_tx, a.spilled_blocks() > 0, "{analysis} {nc} {rows}");
            let mut bytes = Vec::new();
            a.write_wire(&mut bytes).unwrap();
            let b =
                RowStore::read_wire(&mut bytes.as_slice(), spill_rx.then_some((&dir, 1))).unwrap();
            assert_eq!(dump(&a), dump(&b), "{analysis} {nc} {rows}");
            if spill_rx && rows * nc > 128 {
                assert!(b.spilled_blocks() > 0);
            }
            // truncated input is an error, never a short store
            if bytes.len() > 8 {
                assert!(RowStore::read_wire(&mut &bytes[..bytes.len() - 1], None).is_err());
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn cols(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("V(n{i})")).collect()
    }

    #[test]
    fn blocks_and_waveforms_agree() {
        for (nc, bv) in [(3usize, 7usize), (1, 1), (5, 5), (4, 1 << 17), (0, 4)] {
            let mut s = RowStore::with_block_values(bv);
            let mut w = Waveforms::default();
            s.begin("tran", &cols(nc));
            w.begin("tran", &cols(nc));
            for k in 0..23 {
                let v: Vec<f64> = (0..nc).map(|c| (k * 10 + c) as f64).collect();
                s.row(k as f64 * 0.5, &v);
                w.row(k as f64 * 0.5, &v);
            }
            assert_eq!(s.len(), 23);
            assert_eq!(s.to_waveforms(), w);
            assert_eq!(
                RowStore::from_waveforms(&w, true).unwrap().to_waveforms(),
                w
            );
            assert!(s.check().is_ok());
            for k in 0..22 {
                let (a, b) = s.row_and_next(k).unwrap();
                assert_eq!(a.len(), nc);
                assert_eq!(b, w.data.iter().map(|c| c[k + 1]).collect::<Vec<_>>());
            }
            assert_eq!(s.rows().count(), 23);
        }
    }

    #[test]
    fn ragged_rows_are_reported() {
        let mut s = RowStore::with_block_values(4);
        s.begin("tran", &cols(3));
        s.row(0.0, &[1.0, 2.0, 3.0, 4.0]);
        assert!(s.check().is_ok());
        assert_eq!(s.values(0), Row::F64(&[1.0, 2.0, 3.0]));
        s.row(1.0, &[1.0]);
        assert_eq!(s.check(), Err("plot: columns differ in length".into()));
        let mut w = Waveforms::default();
        w.begin("tran", &cols(2));
        w.row(0.0, &[1.0]);
        assert!(RowStore::from_waveforms(&w, true).is_err());
    }

    #[test]
    fn float32_rows_are_the_rounded_doubles() {
        let mut s = RowStore::with_block_values(5);
        s.begin("tran", &cols(2));
        assert!(s.stream_output(None, true));
        let v = [0.1f64, -1e-300];
        for k in 0..7 {
            s.row(k as f64, &v);
        }
        s.end();
        assert!(s.is_f32() && !s.smoothed());
        assert_eq!(s.rows().count(), 7);
        for r in s.rows() {
            assert_eq!(r, Row::F32(&[0.1f32, -0.0]));
            assert_eq!(r.get(0), 0.1f32 as f64);
        }
        assert!(s.row_and_next(0).is_none());
        // too late once rows exist
        assert!(!s.stream_output(Some(&[false, false]), false));
        assert!(s.is_f32());
    }

    /// counters: the streamed blend counts the alternations it cancels; a run of
    /// `BLEND_ALT_RUN` consecutive alternating rows is sustained; smooth or tiny (below the
    /// column tolerance) waveforms and unsmoothed columns count nothing; values unchanged.
    #[test]
    fn stream_counts_blend_alternation() {
        use fs_spec::guards::BLEND_ALT_RUN;
        let n = BLEND_ALT_RUN as usize + 50;
        let run = |rows: &dyn Fn(usize) -> [f64; 4], plain: &[bool]| {
            let mut s = RowStore::with_block_values(64);
            s.begin("tran", &cols(4));
            assert!(s.stream_output(Some(plain), false));
            for k in 0..n {
                s.row(k as f64 * 1e-6, &rows(k));
            }
            s.finish();
            s.blend_alt().unwrap()
        };
        let sgn = |k: usize| if k % 2 == 0 { 1.0 } else { -1.0 };
        // col 0 smooth parabola, col 1 alternation 1e-9 V around 1 V (below 1e-3 + 1e-6), col 2 a
        // 1 mV alternation from row 40 on, col 3 constant
        let rows = |k: usize| {
            let a = if k >= 40 { 1e-3 * sgn(k) } else { 0.0 };
            [
                (k as f64 * 0.01) * (k as f64 * 0.01),
                1.0 + 1e-9 * sgn(k),
                a,
                2.0,
            ]
        };
        let a = run(&rows, &[false; 4]);
        // rows 40..=n-2 alternate (row 39's d is the first significant one; the last row is
        // not blended)
        assert_eq!(a.rows as usize, n - 41);
        assert_eq!(a.run_max as usize, n - 41);
        assert_eq!(a.sustained, 1);
        let (col, t, amp) = a.first.unwrap();
        assert_eq!((col, t), (2, 40.0 * 1e-6));
        assert!((amp - 2e-3).abs() < 1e-12, "{amp}");
        // a short burst is not sustained; the plain (unsmoothed) column is not watched
        let short = |k: usize| {
            let a = if (40..60).contains(&k) { sgn(k) } else { 0.0 };
            [0.0, 0.0, a, a]
        };
        let b = run(&short, &[false, false, false, true]);
        assert_eq!((b.sustained, b.first), (0, None));
        assert!(b.rows > 0 && (b.run_max as usize) < 25);
        // smooth / tiny waveforms: nothing
        let quiet = |k: usize| {
            [
                (k as f64 * 0.01) * (k as f64 * 0.01),
                1.0 + 1e-9 * sgn(k),
                3.0,
                -(k as f64),
            ]
        };
        assert_eq!(
            run(&quiet, &[false; 4]),
            crate::modtrap::AltStats::default()
        );
    }

    /// With the alternation watch off (no `--stats`) the streamed rows are bitwise those
    /// with it on, and the watch reports zeros.
    #[test]
    fn stream_without_alt_counters_keeps_rows() {
        let n = fs_spec::guards::BLEND_ALT_RUN as usize + 50;
        let run = |on: bool| {
            let mut s = RowStore::with_block_values(64);
            s.set_alt_counters(on);
            s.begin("tran", &cols(2));
            assert!(s.stream_output(Some(&[false, false]), false));
            for k in 0..n {
                let a = if k % 2 == 0 { 1e-3 } else { -1e-3 };
                s.row(k as f64 * 1e-6, &[(k as f64 * 0.01) * (k as f64 * 0.01), a]);
            }
            s.finish();
            let bits: Vec<Vec<u64>> = (0..2)
                .map(|c| s.column(c).iter().map(|v| v.to_bits()).collect())
                .collect();
            (bits, s.blend_alt().unwrap())
        };
        let (on, a_on) = run(true);
        let (off, a_off) = run(false);
        assert_eq!(on, off);
        assert!(a_on.sustained > 0);
        assert_eq!(a_off, crate::modtrap::AltStats::default());
    }

    #[test]
    fn unfinished_stream_is_not_complete() {
        let mut s = RowStore::with_block_values(4);
        s.begin("tran", &cols(1));
        assert!(s.stream_output(Some(&[false]), false));
        s.row(0.0, &[1.0]);
        s.row(1.0, &[2.0]);
        assert_eq!(s.len(), 2);
        assert!(s.check().is_err());
        assert_eq!(s.rows().count(), 1);
        s.finish();
        s.finish();
        assert!(s.check().is_ok());
        assert_eq!(s.rows().count(), 2);
        assert_eq!(s.column(0), vec![1.0, 2.0]);
    }
    #[test]
    fn spilled_store_reads_the_same_bits_and_cleans_up() {
        let dir = std::env::temp_dir().join(format!("fsrows-spill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("dir");
        let files = |d: &Path| std::fs::read_dir(d).expect("ls").count();
        for (f32, smooth) in [(false, false), (true, false), (false, true), (true, true)] {
            for (nc, bv) in [(3usize, 7usize), (1, 1), (4, 16)] {
                let mk = |spill: bool| {
                    let mut s = RowStore::with_block_values(bv);
                    if spill {
                        s.set_spill(&dir, 1); // spill everything but the newest block
                    }
                    s.begin("tran", &cols(nc));
                    let plain = vec![false; nc];
                    assert!(s.stream_output(smooth.then_some(plain.as_slice()), f32));
                    for k in 0..53 {
                        let v: Vec<f64> = (0..nc)
                            .map(|c| (((k * 7 + c) % 13) as f64 - 6.0) / 3.0)
                            .collect();
                        s.row_flags(k as f64 * 0.5, &v, RowFlags::default());
                    }
                    s.end();
                    s
                };
                let (a, b) = (mk(false), mk(true));
                assert!(b.spilled_blocks() > 0 && b.spill_error().is_none());
                // A live spill file has no name (nothing survives a kill)
                assert_eq!(files(&dir), 0);
                assert_eq!(
                    a.to_waveforms(),
                    b.to_waveforms(),
                    "f32 {f32} smooth {smooth}"
                );
                let idx: Vec<usize> = (0..nc).collect();
                assert_eq!(
                    a.columns_mapped(&idx, |x| x).unwrap(),
                    b.columns_mapped(&idx, |x| x).unwrap()
                );
                // the raw payload is the same bytes
                let h = crate::raw::RawHeader::for_kind(
                    crate::AnalysisKind::Tran,
                    "t",
                    "d",
                    std::iter::once(("time".to_string(), "time".to_string()))
                        .chain(cols(nc).into_iter().map(|c| (c, "voltage".to_string())))
                        .collect(),
                );
                let raw = |s: &RowStore| {
                    let mut out = Vec::new();
                    let part = crate::raw::RowsPart {
                        rows: s,
                        axis_offset: Some(0.0),
                        lead: None,
                    };
                    crate::raw::write_raw_rows(&mut out, &h, &[part]).expect("write");
                    out
                };
                assert_eq!(raw(&a), raw(&b));
                // a clone shares the file; it goes when the last holder drops it
                let c = b.clone();
                drop(b);
                assert_eq!(files(&dir), 0);
                assert_eq!(c.to_waveforms(), a.to_waveforms());
                let mut c = c;
                assert!(c.row_and_next(0).is_none());
                drop(c);
                assert_eq!(files(&dir), 0);
            }
        }
        // a directory that cannot hold the file: the rows stay in memory, reported
        let mut s = RowStore::with_block_values(2);
        s.set_spill(&dir.join("missing"), 1);
        s.begin("tran", &cols(1));
        for k in 0..9 {
            s.row(k as f64, &[k as f64]);
        }
        assert!(s.spill_error().is_some() && s.spilled_blocks() == 0);
        assert_eq!(s.column(0), (0..9).map(|k| k as f64).collect::<Vec<_>>());
        // a new analysis starts without a spill file
        s.set_spill(&dir, 1);
        s.begin("tran", &cols(1));
        for k in 0..9 {
            s.row(k as f64, &[k as f64]);
        }
        assert!(s.spilled_blocks() > 0);
        s.begin("tran", &cols(1));
        assert_eq!(files(&dir), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
