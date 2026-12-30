//! Raw stream FSRS-1, writer side (fastspice's own format, not an
//! LTspice format). A [`Hub`] owns the stream target and a writer thread fed through a bounded
//! queue (backpressure: a sender waits while the queue is full). Each `.step` point feeds rows
//! through its own [`PointTap`] (the row store's tap, [`crate::rows::RowStore::set_tap`]); the
//! hub sends the point being streamed live and holds later points' blocks until their turn
//! (reorder buffer), so the frames are always in step order. The records are those of the file
//! raw ([`crate::raw::encode_record`]), so the values are the file's bytes.
//!
//! Loud ends: [`Hub::end`] writes `END` only when every point is complete and every count
//! adds up; [`Hub::fail`] writes `ERRO`; a hub dropped without either leaves no terminal frame
//! (a reader reports `TRUNCATED`). A failed write stops the stream: every later call reports
//! it ([`Hub::broken`]), and the run turns it into an error.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg_attr(target_family = "wasm", allow(unused_imports))] // no writer thread there
use std::sync::mpsc::{RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::raw::{RawHeader, encode_record, utf16};
use crate::rows::Row;

pub const MAGIC: [u8; 8] = *b"FSRSTRM\0";
pub const MAJOR: u16 = 1;
pub const MINOR: u16 = 0;
/// Frame flag: a reader that does not know the tag skips the frame.
pub const FLAG_OPTIONAL: u32 = 1;
/// Longest payload a reader accepts.
pub const MAX_PAYLOAD: u64 = 256 << 20;
/// A `ROWS` block is sent once its records reach this size ...
pub const BLOCK_BYTES: usize = 256 << 10;
/// Block size for a `.raw` file target: smaller copies per writer wake-up (less cache traffic
/// next to the solver thread at once); still one write per block, never per row.
pub const FILE_BLOCK_BYTES: usize = 64 << 10;
/// ... or when a row arrives and the block's oldest row has waited this long.
pub const BLOCK_WAIT: Duration = Duration::from_millis(100);
/// A stream's writer thread advances the hub's epoch once per tick; a block goes out once the
/// epoch is two ticks past the one its oldest row saw, so its age is about
/// `[BLOCK_WAIT / 2, BLOCK_WAIT]` and the solver thread reads no clock per row.
pub const TICK: Duration = Duration::from_millis(50);

static WRITER_INIT: std::sync::OnceLock<fn()> = std::sync::OnceLock::new();

/// Set once by the binary (later calls are ignored): runs first on every writer thread, e.g. to
/// give the writer a lower scheduling class than the solver thread. The library itself sets
/// nothing (it has no unsafe code).
pub fn set_writer_init(f: fn()) {
    let _ = WRITER_INIT.set(f);
}
/// Frames the writer thread's queue holds before senders wait.
pub const QUEUE_FRAMES: usize = 8;
/// Value of `No. Points:` in `HEAD`'s header text.
pub const STREAM_POINTS: &str = "stream";
/// Bytes of held (out-of-order) blocks the reorder buffer keeps in memory over all points;
/// above it the point holding the most moves its blocks to a spill file (read back in order
/// when it goes live). Held memory stays <= this plus one block.
pub const HELD_MEM: usize = 64 << 20;

pub const TAG_HEAD: [u8; 4] = *b"HEAD";
pub const TAG_STEP: [u8; 4] = *b"STEP";
pub const TAG_ROWS: [u8; 4] = *b"ROWS";
pub const TAG_END: [u8; 4] = *b"END\0";
pub const TAG_ERRO: [u8; 4] = *b"ERRO";

pub const PREAMBLE_LEN: usize = 16;
pub const FRAME_HEADER_LEN: usize = 16;
/// Frame header plus the `ROWS` fields before the records.
const ROWS_PREFIX: usize = FRAME_HEADER_LEN + 16;

pub fn preamble() -> [u8; PREAMBLE_LEN] {
    let mut p = [0u8; PREAMBLE_LEN];
    p[..8].copy_from_slice(&MAGIC);
    p[8..10].copy_from_slice(&MAJOR.to_le_bytes());
    p[10..12].copy_from_slice(&MINOR.to_le_bytes());
    p
}

fn frame_header(tag: [u8; 4], flags: u32, len: u64) -> [u8; FRAME_HEADER_LEN] {
    let mut h = [0u8; FRAME_HEADER_LEN];
    h[..4].copy_from_slice(&tag);
    h[4..8].copy_from_slice(&flags.to_le_bytes());
    h[8..].copy_from_slice(&len.to_le_bytes());
    h
}

/// One frame: header and payload.
pub fn frame(tag: [u8; 4], flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(FRAME_HEADER_LEN + payload.len());
    f.extend_from_slice(&frame_header(tag, flags, payload.len() as u64));
    f.extend_from_slice(payload);
    f
}

fn u32_len(n: usize, what: &str) -> io::Result<u32> {
    u32::try_from(n).map_err(|_| io::Error::other(format!("raw stream: {what} too long")))
}

/// Bytes of one record of `h` (0 without variables: the file then has no points).
pub fn record_len(h: &RawHeader) -> usize {
    let nv = h.vars.len();
    if nv == 0 {
        0
    } else if h.complex {
        16 * nv
    } else if h.double {
        8 * nv
    } else {
        8 + 4 * (nv - 1)
    }
}

/// The `HEAD` payload of `h`.
pub fn head_payload(h: &RawHeader) -> io::Result<Vec<u8>> {
    let text = utf16(&h.text_points(STREAM_POINTS));
    let form: u8 = if h.complex {
        2
    } else if h.double {
        1
    } else {
        0
    };
    let mut p = Vec::with_capacity(16 + text.len());
    p.extend_from_slice(&u32_len(h.vars.len(), "variable list")?.to_le_bytes());
    p.extend_from_slice(&u32_len(record_len(h), "record")?.to_le_bytes());
    p.extend_from_slice(&[form, 0, 0, 0]);
    p.extend_from_slice(&u32_len(text.len(), "header")?.to_le_bytes());
    p.extend_from_slice(&text);
    Ok(p)
}

fn step_payload(index: u64, first_row: u64, label: &str) -> io::Result<Vec<u8>> {
    let mut p = Vec::with_capacity(20 + label.len());
    p.extend_from_slice(&index.to_le_bytes());
    p.extend_from_slice(&first_row.to_le_bytes());
    p.extend_from_slice(&u32_len(label.len(), "step label")?.to_le_bytes());
    p.extend_from_slice(label.as_bytes());
    Ok(p)
}

/// Where the columns `all` stand in `own`; the n-th of a name belongs to the n-th. `Err`: a name that
/// is not there.
pub(crate) fn places(all: &[String], own: &[String]) -> Result<Vec<usize>, String> {
    let mut at: std::collections::BTreeMap<&str, Vec<usize>> = Default::default();
    for (i, n) in own.iter().enumerate().rev() {
        at.entry(n).or_default().push(i);
    }
    (all.iter())
        .map(|n| {
            at.get_mut(n.as_str())
                .and_then(Vec::pop)
                .ok_or_else(|| n.clone())
        })
        .collect()
}

/// How one point's rows become records (the file raw's [`crate::raw::RowsPart`] rule).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RecordShape {
    pub double: bool,
    pub complex: bool,
    /// Variables of the header (axis or lead included).
    pub nvars: usize,
    /// `Some(offset)`: the scale is the first variable, stored as `scale - offset`.
    pub axis_offset: Option<f64>,
    /// Without an axis: the constant first variable (stepped `.op`/`.tf`).
    pub lead: Option<f64>,
    /// The rows are complex (`.ac`: re, im per column).
    pub complex_rows: bool,
}

impl RecordShape {
    fn has_first(&self) -> bool {
        self.axis_offset.is_some() || self.lead.is_some()
    }
    /// Values per row the record takes (the rest are ignored, as the file writer does).
    fn nvals(&self) -> usize {
        self.nvars.saturating_sub(usize::from(self.has_first()))
    }
    /// Bytes of a value that is not the first variable.
    fn value_len(&self) -> usize {
        match (self.complex, self.double) {
            (true, _) => 16,
            (_, true) => 8,
            _ => 4,
        }
    }
    pub fn record_len(&self) -> usize {
        let nv = self.nvars;
        if nv == 0 {
            0
        } else if self.complex {
            16 * nv
        } else if self.double {
            8 * nv
        } else {
            8 + 4 * (nv - 1)
        }
    }
}

/// What a point tells the hub when it begins: its record shape, and (point 0) the header.
pub struct PointBegin {
    pub shape: RecordShape,
    /// Point 0 only: the run's header (fixed before its first row).
    pub header: Option<RawHeader>,
}

#[derive(Default)]
struct PointState {
    /// Record length once the point began.
    rec: Option<usize>,
    /// Its columns, unless they are known to be those of the header; the bytes of a value.
    columns: Option<Vec<String>>,
    value: usize,
    /// Blocks held until the point is streamed (reorder buffer), after those in `spill`.
    held: Vec<(Vec<u8>, u32)>,
    /// The point's older held blocks, moved to a file when held memory passed its bound.
    spill: Option<HeldSpill>,
    done: bool,
}

/// A point's spilled held blocks: per block its row count (u32 LE) and its records, in order.
/// The file has no name (nothing is left behind when the process is killed); its data
/// goes when this drops. Read back through the same handle.
struct HeldSpill {
    f: crate::tmpfile::ScratchFile,
    blocks: u64,
}

/// Distinct held-spill file names within a process.
static HELD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Where [`Hub::send`] puts a frame: the writer thread's bounded queue.
#[cfg(not(target_family = "wasm"))]
type FrameTx = SyncSender<Vec<u8>>;
/// WebAssembly (wasm32-wasip1, browser build): std cannot spawn threads, so the sender writes
/// each frame itself, under the hub lock, in send order (the same bytes as the writer thread).
/// A stream's epoch does not advance there (only a writer thread advances it).
#[cfg(target_family = "wasm")]
type FrameTx = Box<dyn FrameSink>;

struct HubState {
    tx: Option<FrameTx>,
    points: Vec<PointState>,
    labels: Vec<String>,
    /// The names of the header: those of point 0.
    columns: Option<Vec<String>>,
    /// Of the live point: per value of a header record its place in the point's own records, and
    /// the bytes of a value; `None`: the same order.
    order: Option<(Vec<usize>, usize)>,
    /// Record length of the header (`None` until `HEAD` is sent).
    rec: Option<usize>,
    /// The point being streamed.
    live: usize,
    rows: u64,
    bytes: u64,
    frames: u64,
    /// Frames that found the writer's queue full (the sender waited; diagnostic).
    blocked: u64,
    terminal: bool,
    /// First internal error (the run fails with it; nothing more is sent but `ERRO`).
    error: Option<String>,
    /// Bytes of the held blocks in memory, and their bound ([`HELD_MEM`]).
    held_bytes: usize,
    held_mem: usize,
    /// Blocks moved to held-spill files (diagnostic; tests).
    spilled_blocks: u64,
}

/// A stream target with its writer thread. Shared by the run's points (`Arc`).
pub struct Hub {
    st: Mutex<HubState>,
    writer: Mutex<Option<JoinHandle<io::Result<()>>>>,
    broken: Arc<AtomicBool>,
    write_error: Arc<Mutex<Option<String>>>,
    /// The target is a `.raw` file at this path ([`Hub::raw_file`]), not a stream.
    file: Option<std::path::PathBuf>,
    /// Directory of the reorder buffer's spill files.
    hold_dir: std::path::PathBuf,
    /// Ticks ([`TICK`]) since the writer started; advanced by a stream's writer only.
    epoch: Arc<AtomicU64>,
    /// WebAssembly (no writer thread): the hub's start; the solver thread advances `epoch`
    /// from it every [`WASM_TICK_ROWS`] rows of a stream block ([`Hub::wasm_tick`]).
    #[cfg(target_family = "wasm")]
    t0: Instant,
}

/// WebAssembly: rows of a stream block between two clock reads (block-cut timing only).
#[cfg(target_family = "wasm")]
const WASM_TICK_ROWS: u32 = 64;

/// What the writer thread does with each frame.
trait FrameSink: Send {
    fn frame(&mut self, f: &[u8]) -> io::Result<()>;
    fn finish(&mut self) -> io::Result<()>;
}

/// The stream itself: every frame as it is.
struct Frames<W: Write + Send>(W);

impl<W: Write + Send> FrameSink for Frames<W> {
    fn frame(&mut self, f: &[u8]) -> io::Result<()> {
        self.0.write_all(f)?;
        self.0.flush()
    }
    fn finish(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `No. Points:` value while a live `.raw` file is written: the field's width (12), never a
/// count, so a file of a killed run reads as incomplete (no reader takes it for a result).
pub const RAW_POINTS_PENDING: &str = "  incomplete";

/// The `.raw` file written during the run: `HEAD`'s header with [`RAW_POINTS_PENDING`], the
/// records of every `ROWS`, and at `END` the point count patched into its fixed-width field
/// (as [`crate::raw::RawSink`]): the bytes of the file writer. `STEP` adds nothing (stepped
/// points are concatenated); `ERRO` ends the writing (the hub removes the file).
struct RawFile {
    f: std::fs::File,
    /// Byte offset just after `No. Points:` (`None` until `HEAD`).
    count_pos: Option<u64>,
    ended: bool,
}

impl FrameSink for RawFile {
    fn frame(&mut self, f: &[u8]) -> io::Result<()> {
        use std::io::{Seek, SeekFrom};
        let bad = |m: &str| io::Error::other(format!("raw file: {m}"));
        let (tag, p) = (&f[..4], &f[FRAME_HEADER_LEN..]);
        if self.ended {
            return Err(bad("a frame after END"));
        }
        match <[u8; 4]>::try_from(tag).expect("4") {
            TAG_HEAD => {
                let hl = u32::from_le_bytes(p[12..16].try_into().expect("4")) as usize;
                let t: Vec<u16> = p[16..16 + hl]
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let t = String::from_utf16(&t).map_err(|_| bad("header text"))?;
                let marker = "No. Points:";
                let at = t.find(marker).ok_or_else(|| bad("no points field"))? + marker.len();
                let from = format!("{marker} {STREAM_POINTS}\n");
                if !t[at - marker.len()..].starts_with(&from) {
                    return Err(bad("points field"));
                }
                let t = t.replacen(&from, &format!("{marker} {RAW_POINTS_PENDING}\n"), 1);
                self.count_pos = Some(2 * t[..at].encode_utf16().count() as u64);
                self.f.write_all(&utf16(&t))
            }
            TAG_ROWS => self.f.write_all(&p[16..]),
            TAG_STEP => Ok(()),
            TAG_END => {
                let rows = u64::from_le_bytes(p[..8].try_into().expect("8"));
                self.ended = true;
                // no point began: no raw (the hub removes the empty file, as the file writer
                // writes none)
                let Some(pos) = self.count_pos else {
                    return Ok(());
                };
                let end = self.f.stream_position()?;
                self.f.seek(SeekFrom::Start(pos))?;
                self.f.write_all(&utf16(&format!(" {rows:>12}")))?;
                self.f.seek(SeekFrom::Start(end))?;
                Ok(())
            }
            _ => {
                self.ended = true;
                Ok(())
            }
        }
    }
    fn finish(&mut self) -> io::Result<()> {
        self.f.flush()
    }
}

impl std::fmt::Debug for Hub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("fsrs::Hub")
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // a panic while holding the lock leaves consistent counters (every update is one step)
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl Hub {
    /// The run's points, before the first one begins (`labels[k]` = point k's `STEP` label;
    /// one point: unstepped, no `STEP` frames). Without this call the run has one point.
    pub fn set_points(&self, labels: Vec<String>) {
        let mut st = lock(&self.st);
        let st = &mut *st;
        if st.rec.is_some() || st.points.iter().any(|p| p.rec.is_some()) {
            return self.fail_internal(st, "points set after the first began".into());
        }
        st.points = (0..labels.len().max(1))
            .map(|_| PointState::default())
            .collect();
        st.labels = labels;
    }

    /// A hub writing to `w` (one point until [`Hub::set_points`]). Writes the preamble at once.
    pub fn new<W: Write + Send + 'static>(mut w: W) -> io::Result<Arc<Hub>> {
        w.write_all(&preamble())?;
        w.flush()?;
        // std::env::temp_dir() panics on wasm32-wasip1 ("no filesystem on wasm"): there the
        // spill dir is $TMPDIR (the browser shim sets TMPDIR=/tmp and preopens /tmp)
        #[cfg(target_family = "wasm")]
        #[allow(clippy::needless_return)]
        return Self::start(
            Box::new(Frames(w)),
            None,
            std::env::var_os("TMPDIR").map_or_else(|| "/tmp".into(), std::path::PathBuf::from),
        );
        #[cfg(not(target_family = "wasm"))]
        Self::start(Box::new(Frames(w)), None, std::env::temp_dir())
    }

    /// A hub writing the run's `.raw` file at `path` during the run (the default output):
    /// created now (truncated), the same bytes as the file writer once [`Hub::end`] patched the
    /// point count; [`Hub::fail`] removes it, so a failed run leaves no raw. A killed run leaves
    /// one whose `No. Points:` reads [`RAW_POINTS_PENDING`]. The reorder buffer spills next to it.
    pub fn raw_file(path: &std::path::Path) -> io::Result<Arc<Hub>> {
        let f = std::fs::File::create(path)?;
        let dir = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."))
            .to_path_buf();
        let sink = RawFile {
            f,
            count_pos: None,
            ended: false,
        };
        Self::start(Box::new(sink), Some(path.to_path_buf()), dir)
    }

    /// The target is a `.raw` file (not a stream).
    pub fn is_file(&self) -> bool {
        self.file.is_some()
    }

    /// Tests: the reorder buffer's memory bound and where it spills.
    #[cfg(test)]
    fn set_held(&self, mem: usize) {
        lock(&self.st).held_mem = mem;
    }

    /// Blocks moved to held-spill files so far.
    pub fn spilled_blocks(&self) -> u64 {
        lock(&self.st).spilled_blocks
    }

    #[cfg(target_family = "wasm")]
    fn start(
        sink: Box<dyn FrameSink>,
        file: Option<std::path::PathBuf>,
        hold_dir: std::path::PathBuf,
    ) -> io::Result<Arc<Hub>> {
        Ok(Arc::new(Hub {
            file,
            hold_dir,
            epoch: Arc::new(AtomicU64::new(0)),
            st: Mutex::new(HubState {
                tx: Some(sink),
                points: vec![PointState::default()],
                labels: Vec::new(),
                columns: None,
                order: None,
                rec: None,
                live: 0,
                rows: 0,
                bytes: 0,
                frames: 0,
                blocked: 0,
                terminal: false,
                error: None,
                held_bytes: 0,
                held_mem: HELD_MEM,
                spilled_blocks: 0,
            }),
            writer: Mutex::new(None),
            broken: Arc::new(AtomicBool::new(false)),
            write_error: Arc::new(Mutex::new(None)),
            t0: Instant::now(),
        }))
    }

    /// WebAssembly: advance the epoch from the clock (a writer thread does it natively), so a
    /// live block is cut at about [`BLOCK_WAIT`] as on native. Block timing only: the bytes of
    /// the stream's rows and of the `.raw` are the same.
    #[cfg(target_family = "wasm")]
    fn wasm_tick(&self) {
        let ticks = self.t0.elapsed().as_nanos() / TICK.as_nanos();
        self.epoch
            .fetch_max(u64::try_from(ticks).unwrap_or(u64::MAX), Ordering::Relaxed);
    }

    #[cfg(not(target_family = "wasm"))]
    fn start(
        mut sink: Box<dyn FrameSink>,
        file: Option<std::path::PathBuf>,
        hold_dir: std::path::PathBuf,
    ) -> io::Result<Arc<Hub>> {
        let labels: Vec<String> = Vec::new();
        let n = 1;
        let (tx, rx) = sync_channel::<Vec<u8>>(QUEUE_FRAMES);
        let broken = Arc::new(AtomicBool::new(false));
        let write_error = Arc::new(Mutex::new(None));
        let (b, we) = (Arc::clone(&broken), Arc::clone(&write_error));
        let epoch = Arc::new(AtomicU64::new(0));
        let ep = Arc::clone(&epoch);
        // a file has no reader waiting: its writer keeps no clock
        let stream = file.is_none();
        let writer = std::thread::Builder::new()
            .name("fsrs-writer".into())
            .spawn(move || -> io::Result<()> {
                if let Some(init) = WRITER_INIT.get() {
                    init();
                }
                let fail = |e: io::Error| {
                    *lock(&we) = Some(e.to_string());
                    b.store(true, Ordering::SeqCst);
                    // dropping the receiver makes every later send fail at once
                    Err(e)
                };
                if stream {
                    let start = Instant::now();
                    let tick = TICK.as_nanos();
                    loop {
                        let got = rx.recv_timeout(TICK);
                        let now =
                            u64::try_from(start.elapsed().as_nanos() / tick).unwrap_or(u64::MAX);
                        ep.fetch_max(now, Ordering::Relaxed);
                        match got {
                            Ok(f) => {
                                if let Err(e) = sink.frame(&f) {
                                    return fail(e);
                                }
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                            Err(RecvTimeoutError::Disconnected) => break,
                        }
                    }
                } else {
                    for f in rx {
                        if let Err(e) = sink.frame(&f) {
                            return fail(e);
                        }
                    }
                }
                sink.finish()
            })?;
        Ok(Arc::new(Hub {
            file,
            hold_dir,
            epoch,
            st: Mutex::new(HubState {
                tx: Some(tx),
                points: (0..n).map(|_| PointState::default()).collect(),
                labels,
                columns: None,
                order: None,
                rec: None,
                live: 0,
                rows: 0,
                bytes: 0,
                frames: 0,
                blocked: 0,
                terminal: false,
                error: None,
                held_bytes: 0,
                held_mem: HELD_MEM,
                spilled_blocks: 0,
            }),
            writer: Mutex::new(Some(writer)),
            broken,
            write_error,
        }))
    }

    /// The stream failed (a write error or an internal error): the run must stop and fail.
    pub fn broken(&self) -> bool {
        self.broken.load(Ordering::Relaxed)
    }

    /// The failure behind [`Hub::broken`], if any.
    pub fn error(&self) -> Option<String> {
        if let Some(e) = lock(&self.write_error).clone() {
            return Some(format!("raw stream: write failed: {e}"));
        }
        lock(&self.st).error.clone()
    }

    fn stepped(st: &HubState) -> bool {
        st.points.len() > 1
    }

    /// Send one frame (waits while the queue is full). False once the writer has failed.
    fn send(&self, st: &mut HubState, f: Vec<u8>) -> bool {
        #[cfg(target_family = "wasm")]
        let sent = {
            let Some(sink) = &mut st.tx else { return false };
            sink.frame(&f)
                .map_err(|e| *lock(&self.write_error) = Some(e.to_string()))
        };
        #[cfg(not(target_family = "wasm"))]
        let Some(tx) = &st.tx else { return false };
        #[cfg(not(target_family = "wasm"))]
        let sent = match tx.try_send(f) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(f)) => {
                st.blocked += 1;
                tx.send(f).map_err(|_| ())
            }
            Err(TrySendError::Disconnected(_)) => Err(()),
        };
        if sent.is_err() {
            self.broken.store(true, Ordering::SeqCst);
            st.tx = None;
            return false;
        }
        st.frames += 1;
        true
    }

    fn fail_internal(&self, st: &mut HubState, m: String) {
        if st.error.is_none() {
            st.error = Some(format!("raw stream: {m}"));
        }
        self.broken.store(true, Ordering::SeqCst);
    }

    fn send_step(&self, st: &mut HubState, k: usize) {
        let label = st.labels.get(k).cloned().unwrap_or_default();
        match step_payload(k as u64, st.rows, &label) {
            Ok(p) => {
                self.send(st, frame(TAG_STEP, 0, &p));
            }
            Err(e) => self.fail_internal(st, e.to_string()),
        }
    }

    /// The columns of point `k`, before it begins. Every point writes under the header of point 0.
    pub(crate) fn columns(&self, k: usize, columns: &[String]) {
        let mut st = lock(&self.st);
        let st = &mut *st;
        if k == 0 {
            st.columns = Some(columns.to_vec());
        } else if st.columns.as_deref() != Some(columns)
            && let Some(p) = st.points.get_mut(k)
        {
            p.columns = Some(columns.to_vec());
        }
    }

    /// Point `k` begins its rows (point 0 brings the header and sends `HEAD`).
    pub fn begin(&self, k: usize, b: &PointBegin) {
        let mut st = lock(&self.st);
        let st = &mut *st;
        if st.terminal || st.error.is_some() {
            return;
        }
        let Some(p) = st.points.get_mut(k) else {
            self.fail_internal(st, format!("point {k} outside the run"));
            return;
        };
        if p.rec.is_some() {
            self.fail_internal(
                st,
                format!("point {k} began twice (one analysis per point)"),
            );
            return;
        }
        p.rec = Some(b.shape.record_len());
        p.value = b.shape.value_len();
        if let Some(h) = &b.header {
            if k != 0 || st.rec.is_some() {
                self.fail_internal(st, "a header after the first point".into());
                return;
            }
            let rec = record_len(h);
            if rec != b.shape.record_len() {
                self.fail_internal(st, "header and first point's records differ".into());
                return;
            }
            st.rec = Some(rec);
            match head_payload(h) {
                Ok(pl) => {
                    self.send(st, frame(TAG_HEAD, 0, &pl));
                }
                Err(e) => return self.fail_internal(st, e.to_string()),
            }
            if Self::stepped(st) {
                self.send_step(st, 0);
            }
        }
        if st.live == k {
            self.check_live(st);
        }
    }

    /// The live point began and its records have the header's length.
    fn check_live(&self, st: &mut HubState) {
        let k = st.live;
        let (Some(rec), Some(p)) = (st.rec, st.points.get(k).and_then(|p| p.rec)) else {
            return;
        };
        if rec != p {
            self.fail_internal(
                st,
                format!("point {k}: {p}-byte records, the header has {rec} (columns differ)"),
            );
            return;
        }
        // the same number of columns: other names would be a wrong result that looks right
        st.order = None;
        let own = st.points[k].columns.take();
        if let (Some(all), Some(own)) = (&st.columns, own)
            && *all != own
        {
            match places(all, &own) {
                Ok(o) => st.order = Some((o, st.points[k].value)),
                Err(name) => {
                    let e = format!("point {k} has no column {name} (columns differ)");
                    self.fail_internal(st, e);
                }
            }
        }
    }

    fn send_rows(&self, st: &mut HubState, mut block: Vec<u8>, n: u32) {
        let recs = block.len() - ROWS_PREFIX;
        if st.rec.is_none_or(|r| r == 0 || recs != r * n as usize) {
            return self.fail_internal(st, "a block of the wrong size".into());
        }
        if let (Some((order, value)), Some(rec)) = (&st.order, st.rec) {
            let head = rec - order.len() * value;
            let mut own = vec![0; rec - head];
            for r in block[ROWS_PREFIX..].chunks_exact_mut(rec) {
                own.copy_from_slice(&r[head..]);
                for (to, &from) in r[head..].chunks_exact_mut(*value).zip(order) {
                    to.copy_from_slice(&own[from * value..][..*value]);
                }
            }
        }
        let len = (block.len() - FRAME_HEADER_LEN) as u64;
        block[..FRAME_HEADER_LEN].copy_from_slice(&frame_header(TAG_ROWS, 0, len));
        block[16..24].copy_from_slice(&st.rows.to_le_bytes());
        block[24..28].copy_from_slice(&n.to_le_bytes());
        block[28..32].copy_from_slice(&0u32.to_le_bytes());
        if self.send(st, block) {
            st.rows += u64::from(n);
            st.bytes += recs as u64;
        }
    }

    /// A block of `n` records of point `k` (with [`ROWS_PREFIX`] bytes reserved in front).
    fn rows(&self, k: usize, block: Vec<u8>, n: u32) {
        let mut st = lock(&self.st);
        let st = &mut *st;
        if st.terminal || st.error.is_some() || st.tx.is_none() {
            return;
        }
        if k == st.live {
            self.send_rows(st, block, n);
        } else if k > st.live && k < st.points.len() {
            st.held_bytes += block.len();
            st.points[k].held.push((block, n));
            while st.held_bytes > st.held_mem && st.error.is_none() {
                self.spill_held(st);
            }
        } else {
            self.fail_internal(st, format!("rows of point {k} after it ended"));
        }
    }

    /// Point `k` has sent all its rows: the next points in step order go live in turn.
    fn done(&self, k: usize) {
        let mut st = lock(&self.st);
        let st = &mut *st;
        if st.terminal || st.error.is_some() {
            return;
        }
        match st.points.get_mut(k) {
            Some(p) if !p.done && p.rec.is_some() => p.done = true,
            _ => return self.fail_internal(st, format!("point {k} ended twice or never began")),
        }
        while st.live < st.points.len() && st.points[st.live].done {
            st.live += 1;
            if st.live == st.points.len() {
                break;
            }
            let k = st.live;
            self.send_step(st, k);
            self.check_live(st);
            // the spilled blocks are the older ones
            if let Some(sp) = st.points[k].spill.take() {
                self.replay_held(st, k, sp);
            }
            let held = std::mem::take(&mut st.points[k].held);
            st.held_bytes -= held.iter().map(|(b, _)| b.len()).sum::<usize>();
            for (b, n) in held {
                if st.error.is_some() {
                    break;
                }
                self.send_rows(st, b, n);
            }
        }
    }

    /// Held memory passed its bound: the point holding the most in memory appends those
    /// blocks to its spill file (created in `hold_dir`). An I/O error fails the run.
    fn spill_held(&self, st: &mut HubState) {
        let size = |p: &PointState| p.held.iter().map(|(b, _)| b.len()).sum::<usize>();
        let Some(k) = (0..st.points.len()).max_by_key(|&k| size(&st.points[k])) else {
            return;
        };
        let held = std::mem::take(&mut st.points[k].held);
        let bytes: usize = held.iter().map(|(b, _)| b.len()).sum();
        st.held_bytes -= bytes;
        if bytes == 0 {
            return self.fail_internal(st, "held bytes without a held block".into());
        }
        let p = &mut st.points[k];
        let r = (|| -> io::Result<u64> {
            if p.spill.is_none() {
                let path = self.hold_dir.join(format!(
                    ".fshold-{}-{}.tmp",
                    crate::tmpfile::proc_tag(),
                    HELD_SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                let f = crate::tmpfile::ScratchFile::create(path, true)?;
                p.spill = Some(HeldSpill { f, blocks: 0 });
            }
            let sp = p.spill.as_mut().expect("spill");
            let mut w = io::BufWriter::with_capacity(1 << 16, &sp.f.file);
            for (b, n) in &held {
                w.write_all(&n.to_le_bytes())?;
                w.write_all(&b[ROWS_PREFIX..])?;
            }
            w.flush()?;
            drop(w);
            sp.blocks += held.len() as u64;
            Ok(held.len() as u64)
        })();
        match r {
            Ok(n) => st.spilled_blocks += n,
            Err(e) => {
                let d = self.hold_dir.display();
                self.fail_internal(st, format!("reorder spill in {d}: {e}"));
            }
        }
    }

    /// Point `k` went live: its spilled blocks go out in order (one block in memory at a time).
    fn replay_held(&self, st: &mut HubState, k: usize, sp: HeldSpill) {
        use std::io::Read;
        let Some(rec) = st.points[k].rec.filter(|&r| r > 0) else {
            return self.fail_internal(st, format!("point {k}: held blocks before it began"));
        };
        let r = (|| -> io::Result<()> {
            let mut rd =
                io::BufReader::with_capacity(1 << 16, crate::tmpfile::PosReader::new(&sp.f.file));
            let mut nb = [0u8; 4];
            for _ in 0..sp.blocks {
                rd.read_exact(&mut nb)?;
                let n = u32::from_le_bytes(nb);
                let mut b = vec![0u8; ROWS_PREFIX + rec * n as usize];
                rd.read_exact(&mut b[ROWS_PREFIX..])?;
                self.send_rows(st, b, n);
                if st.error.is_some() || st.tx.is_none() {
                    return Ok(());
                }
            }
            Ok(())
        })();
        if let Err(e) = r {
            self.fail_internal(st, format!("reorder spill {}: {e}", sp.f.path.display()));
        }
    }

    fn close(&self) -> Result<(), String> {
        // the inline writer ends here, as the writer thread does after its queue closed
        #[cfg(target_family = "wasm")]
        let inline = lock(&self.st).tx.take();
        #[cfg(target_family = "wasm")]
        if let Some(Err(e)) = inline.map(|mut s| s.finish()) {
            if let Some(e) = self.error() {
                return Err(e);
            }
            return Err(format!("raw stream: write failed: {e}"));
        }
        lock(&self.st).tx = None;
        let h = lock(&self.writer).take();
        let joined = h.map(|h| h.join());
        if let Some(e) = self.error() {
            return Err(e);
        }
        match joined {
            Some(Ok(Ok(()))) | None => Ok(()),
            Some(Ok(Err(e))) => Err(format!("raw stream: write failed: {e}")),
            Some(Err(_)) => Err("raw stream: the writer thread panicked".into()),
        }
    }

    /// The run is complete: `END` (after checking that every point ended and the counts add
    /// up), then the writer drains and ends. Any failure, earlier or now, is the error.
    pub fn end(&self) -> Result<(), String> {
        {
            let mut st = lock(&self.st);
            let st = &mut *st;
            if st.terminal {
                return Err("raw stream: ended twice".into());
            }
            if st.error.is_none() && st.live != st.points.len() {
                let m = format!("{} of {} points sent", st.live, st.points.len());
                self.fail_internal(st, m);
            }
            if st.error.is_none() && st.rec.is_some_and(|r| st.bytes != st.rows * r as u64) {
                self.fail_internal(st, "records and rows differ".into());
            }
            if st.error.is_none() && st.tx.is_some() {
                let points = if Self::stepped(st) {
                    st.points.len() as u64
                } else {
                    0
                };
                let mut p = Vec::with_capacity(32);
                for v in [st.rows, points, st.bytes, st.frames] {
                    p.extend_from_slice(&v.to_le_bytes());
                }
                st.terminal = true;
                self.send(st, frame(TAG_END, 0, &p));
            }
        }
        let (headless, frames, blocked) = {
            let st = lock(&self.st);
            (st.rec.is_none(), st.frames, st.blocked)
        };
        if std::env::var_os("FASTSPICE_FSRS_STATS").is_some() {
            eprintln!("fsrs: frames {frames} queue-full waits {blocked}");
        }
        let r = self.close();
        if let Some(path) = &self.file {
            // a run without any point writes no raw file (as the file writer); a failed end
            // leaves none either (the run's error is reported)
            if headless || r.is_err() {
                let _ = std::fs::remove_file(path);
            }
        }
        r
    }

    /// The run failed: `ERRO` with the exit code and message (nothing after it). A stream that
    /// cannot be written any more just ends (its reader sees `TRUNCATED`).
    pub fn fail(&self, code: i32, message: &str) {
        {
            let mut st = lock(&self.st);
            let st = &mut *st;
            if !st.terminal {
                st.terminal = true;
                let mut p = Vec::with_capacity(20 + message.len());
                p.extend_from_slice(&code.to_le_bytes());
                p.extend_from_slice(&0u32.to_le_bytes());
                p.extend_from_slice(&st.rows.to_le_bytes());
                let m = message.as_bytes();
                let m = &m[..m.len().min(1 << 20)];
                p.extend_from_slice(&(m.len() as u32).to_le_bytes());
                p.extend_from_slice(m);
                self.send(st, frame(TAG_ERRO, 0, &p));
            }
        }
        let _ = self.close();
        if let Some(path) = &self.file {
            // a failed run leaves no raw (never a partial one that reads as a result)
            let _ = std::fs::remove_file(path);
        }
    }
}

/// One point's row feed: encodes rows into blocks and hands them to the hub.
pub struct PointTap {
    hub: Arc<Hub>,
    point: usize,
    shape: Option<RecordShape>,
    block: Vec<u8>,
    /// End of the records in `block`.
    at: usize,
    n: u32,
    /// Hub epoch when the block's oldest row came (streams only; a file is cut by size).
    since: Option<u64>,
    /// Block size cut ([`BLOCK_BYTES`] for a stream, [`FILE_BLOCK_BYTES`] for a file).
    cap: usize,
}

impl std::fmt::Debug for PointTap {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "fsrs::PointTap(point {})", self.point)
    }
}

impl PointTap {
    pub fn new(hub: Arc<Hub>, point: usize) -> Self {
        let cap = if hub.is_file() {
            FILE_BLOCK_BYTES
        } else {
            BLOCK_BYTES
        };
        PointTap {
            hub,
            point,
            shape: None,
            block: Vec::new(),
            at: 0,
            n: 0,
            since: None,
            cap,
        }
    }

    pub fn hub(&self) -> &Arc<Hub> {
        &self.hub
    }

    /// The point's rows begin (once per point).
    pub fn begin(&mut self, b: PointBegin) {
        self.shape = Some(b.shape);
        self.hub.begin(self.point, &b);
    }

    fn flush(&mut self) {
        if self.n > 0 {
            let mut b = std::mem::take(&mut self.block);
            b.truncate(self.at);
            self.hub.rows(self.point, b, self.n);
            self.n = 0;
            self.since = None;
        }
    }

    /// One final row (smoothed, as the file raw gets it).
    #[inline]
    pub fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_any(scale, Row::F64(values));
    }

    /// [`PointTap::row`] for a stored row of either precision.
    pub fn row_any(&mut self, scale: f64, row: Row<'_>) {
        let Some(s) = self.shape else { return };
        let rec = s.record_len();
        if rec == 0 {
            return;
        }
        if self.n == 0 {
            // the whole block at once (a record ends at most `rec` bytes past `cap`), so that a row
            // is one write into it: no growth and no zero fill per row
            self.block.clear();
            self.block.resize(ROWS_PREFIX + self.cap + rec, 0);
            self.at = ROWS_PREFIX;
            // a file has no reader waiting: its blocks are cut by size only (no clock per row)
            self.since = (!self.hub.is_file()).then(|| self.hub.epoch.load(Ordering::Relaxed));
        }
        let at = self.at;
        self.at += rec;
        let axis = match s.axis_offset {
            Some(off) => Some(if off != 0.0 { scale - off } else { scale }),
            None => s.lead,
        };
        encode_record(
            s.double,
            s.complex,
            s.nvals(),
            axis,
            row,
            s.complex_rows,
            &mut self.block[at..at + rec],
        );
        self.n += 1;
        #[cfg(target_family = "wasm")]
        if self.since.is_some() && self.n % WASM_TICK_ROWS == 0 {
            self.hub.wasm_tick();
        }
        if self.at - ROWS_PREFIX >= self.cap
            || self
                .since
                .is_some_and(|e0| self.hub.epoch.load(Ordering::Relaxed) >= e0 + 2)
        {
            self.flush();
        }
    }

    /// All the point's rows are in: the last block goes out and the point ends.
    pub fn finish(mut self) {
        self.flush();
        self.hub.done(self.point);
    }
}

/// Builds a point's [`PointBegin`] from its columns and whether its rows are complex.
pub type BeginFn = Box<dyn Fn(&[String], bool) -> PointBegin + Send + Sync>;

/// A [`PointTap`] inside a [`crate::rows::RowStore`]: the store calls `begin` at its
/// analysis' start and `row` for every stored (final) row.
pub struct StoreTap {
    tap: PointTap,
    make: BeginFn,
}

impl StoreTap {
    pub fn new(tap: PointTap, make: BeginFn) -> Self {
        StoreTap { tap, make }
    }
    pub(crate) fn begin(&mut self, columns: &[String], complex: bool) {
        self.tap.hub.columns(self.tap.point, columns);
        let b = (self.make)(columns, complex);
        self.tap.begin(b);
    }
    #[inline]
    pub(crate) fn row(&mut self, scale: f64, values: &[f64]) {
        self.tap.row(scale, values);
    }
    pub fn hub(&self) -> &Arc<Hub> {
        self.tap.hub()
    }
    /// The point's rows are complete (after the store's [`crate::rows::RowStore::finish`]).
    pub fn finish(self) {
        self.tap.finish();
    }
}

/// The `.raw` file bytes of a complete stream (`HEAD`'s header with the point count of `END`,
/// then the records): the oracle of the writer's tests. Checks the frames strictly.
pub fn to_file_bytes(data: &[u8]) -> Result<Vec<u8>, String> {
    let rd = |o: usize, n: usize| -> Result<&[u8], String> {
        o.checked_add(n)
            .and_then(|e| data.get(o..e))
            .ok_or_else(|| "truncated".to_string())
    };
    let sub = |p: &[u8], a: usize, n: usize| -> Result<Vec<u8>, String> {
        a.checked_add(n)
            .and_then(|e| p.get(a..e))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| "frame payload too short".to_string())
    };
    let short = |p: &[u8], n: usize| -> Result<(), String> {
        if p.len() < n {
            Err("frame payload too short".into())
        } else {
            Ok(())
        }
    };
    let u32a = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().expect("4"));
    let u64a = |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().expect("8"));
    if rd(0, 8)? != MAGIC || rd(8, 2)? != MAJOR.to_le_bytes() {
        return Err("not an FSRS-1 stream".into());
    }
    let mut o = PREAMBLE_LEN;
    let mut head: Option<(String, usize)> = None;
    let mut recs: Vec<u8> = Vec::new();
    let (mut rows, mut frames, mut steps) = (0u64, 0u64, 0u64);
    loop {
        let fh = rd(o, FRAME_HEADER_LEN)?;
        let tag: [u8; 4] = fh[..4].try_into().expect("4");
        let len = usize::try_from(u64a(fh, 8)).map_err(|_| "length")?;
        let p = rd(o + FRAME_HEADER_LEN, len)?;
        o += FRAME_HEADER_LEN + len;
        match tag {
            TAG_HEAD if head.is_none() && frames == 0 => {
                short(p, 16)?;
                let (nv, rec, hl) = (u32a(p, 0), u32a(p, 4) as usize, u32a(p, 12) as usize);
                let t: Vec<u16> = sub(p, 16, hl)?
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let t = String::from_utf16(&t).map_err(|e| e.to_string())?;
                if !t.contains(&format!("No. Variables: {nv}\n")) {
                    return Err("HEAD: variable count".into());
                }
                head = Some((t, rec));
            }
            TAG_STEP if head.is_some() => {
                short(p, 20)?;
                if u64a(p, 0) != steps || u64a(p, 8) != rows {
                    return Err("STEP out of order".into());
                }
                steps += 1;
            }
            TAG_ROWS if head.is_some() => {
                short(p, 16)?;
                let rec = head.as_ref().expect("head").1;
                let n = u64::from(u32a(p, 8));
                if u64a(p, 0) != rows || n == 0 || p.len() - 16 != rec * n as usize {
                    return Err("ROWS out of order or of the wrong size".into());
                }
                rows += n;
                recs.extend_from_slice(&p[16..]);
            }
            TAG_END if head.is_some() => {
                short(p, 32)?;
                let want = [rows, steps, recs.len() as u64, frames];
                if (0..4).any(|i| u64a(p, 8 * i) != want[i]) || o != data.len() {
                    return Err("END counts differ (or bytes after END)".into());
                }
                let (t, _) = head.expect("head");
                let t = t.replace(
                    &format!("No. Points: {STREAM_POINTS}\n"),
                    &format!("No. Points: {rows:>12}\n"),
                );
                let mut f = utf16(&t);
                f.extend_from_slice(&recs);
                return Ok(f);
            }
            TAG_ERRO => {
                short(p, 20)?;
                let ml = u32a(p, 16) as usize;
                return Err(format!(
                    "ERRO {}: {}",
                    u32a(p, 0) as i32,
                    String::from_utf8_lossy(&sub(p, 20, ml)?)
                ));
            }
            _ if u32a(fh, 4) & FLAG_OPTIONAL != 0 => {}
            _ => {
                return Err(format!(
                    "unexpected frame {:?}",
                    String::from_utf8_lossy(&tag)
                ));
            }
        }
        frames += 1;
    }
}

#[cfg(test)]
#[path = "fsrs_tests.rs"]
mod tests;
