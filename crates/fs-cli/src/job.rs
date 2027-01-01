//! One batch job: deck -> fs-front -> fs-core per `.step` point -> fs-out (`deck.raw`,
//! `deck.log` next to the deck, like `LTspice -b`).
//!
//! Library callers (fs-py) use [`run_job`]: the same load, per-point simulation
//! ([`simulate_point`]), smoothing and `.meas` ([`finish_job_owned`]) as [`run_batch`], in
//! memory and under a [`Control`] (deadline, cancellation), with the requested vectors as the
//! `.raw` stores them and optionally the `.log` text; [`plan_deck`] reports declines and IR
//! hashes without simulating.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::io::Write;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Instant;

use fs_front::{Deck, FrontOptions, Severity};
use fs_ir::output::{RowFlags, RowMeta, RowSink};
use fs_ir::transtate::TranState;
use fs_ir::{Analysis, Circuit, InstKind};
use fs_out::AnalysisKind;
use fs_out::meas::{MeasEnv, MeasResult, ParamDef, Stop};
use fs_out::post::{
    AnalysisData, JobSpec, MeasDiag, MeasPrecision, PointPlan, StepOutput, ctime_utc,
    finish_job_owned, plot_axis, plot_rows,
};
use fs_out::rows::RowStore;
use fs_spec::SpecVersion;

use crate::bundle::{fra_outputs_in, is_output_ext};
use crate::engine::{self, CoreError, Counters, Mode, Partial};
use crate::fralist::{FraFile, FraListing};
use crate::notices::{Notice, StepWarnings};
use crate::par::{self, MemBudget};
use crate::points::{self, Points};

#[derive(Clone, Debug)]
pub struct Opts {
    pub mode: Mode,
    pub spec: SpecVersion,
    pub raw_double: bool,
    pub write_raw: bool,
    /// `--raw-stream PATH|-`: the `.raw` in the stream form to PATH (`-` =
    /// stdout, a FIFO works) instead of the file form next to the deck. None: the default.
    pub raw_stream: Option<PathBuf>,
    /// `--snp`: the S-parameters as Touchstone files next to the `.raw` ([`crate::snp`]).
    pub snp: Option<fs_sparam::touchstone::Format>,
    pub lib_dirs: Vec<PathBuf>,
    /// Model libraries that were read before ([`fs_front::Library`]); library callers only.
    pub library: Option<fs_front::Library>,
    /// `--dialect`: the main deck's dialect (None: detected by the front end).
    pub dialect: Option<fs_front::library::Dialect>,
    /// Print per-step statistics and write `<deck>.stats.json`.
    pub stats: bool,
    /// `.meas` precision override; None = LTspice's rule (float32 unless numdgt >= 7).
    pub meas_precision: Option<MeasPrecision>,
    /// `.options` set from the command line, appended after the deck's own (so they win; the
    /// last setting of a key counts). E.g. `--no-lrpar` = `fs_lrpar=0`.
    pub options: Vec<(String, f64)>,
    /// `--rows-mem`: bytes of a transient's stored rows before they spill to a temporary file
    /// in [`Opts::spill_dir`] (fs-out `RowStore::set_spill`); `None`: [`DEFAULT_ROWS_MEM`]
    /// (applied by [`with_spill_dir`]).
    pub rows_mem: Option<u64>,
    /// The spill directory (the deck's; set by [`run_batch_with`]); `None`: the current one.
    pub spill_dir: Option<PathBuf>,
    /// This process runs a deck for a multi-machine batch worker host ([`RemoteIo`]).
    pub remote: Option<std::sync::Arc<RemoteIo>>,
    /// The FRA raw names a batch found at its start ([`crate::fralist`]); `None`, or a
    /// deck it does not list: the run lists its output folder itself.
    pub fra_old: Option<std::sync::Arc<FraListing>>,
    /// Other parts on the board: read by [`open_source`] with a study only.
    pub swaps: fs_front::Swaps,
    /// The modified-trap smoothing takes the terminals of voltage sources too (LTspice leaves them
    /// out): `V(a,b)` is then the smoothed difference even when both nodes swing.
    pub smooth_all: bool,
    /// The rows of a transient stay as they were solved, without that smoothing: over uneven steps
    /// it changes the area of a narrow spike, which is a flat false spectrum.
    pub unsmoothed: bool,
}

impl Default for Opts {
    /// A run in memory: no files, everything else as the command line's defaults.
    fn default() -> Self {
        Opts {
            mode: Mode::Run,
            spec: SpecVersion::LATEST,
            raw_double: false,
            write_raw: false,
            raw_stream: None,
            fra_old: None,
            snp: None,
            lib_dirs: Vec::new(),
            library: None,
            dialect: None,
            stats: false,
            meas_precision: None,
            options: Vec::new(),
            rows_mem: None,
            spill_dir: None,
            remote: None,
            swaps: Default::default(),
            smooth_all: false,
            unsmoothed: false,
        }
    }
}

/// The deck process of a multi-machine batch worker host (fs-cli `remote`)
/// the inputs come from the coordinator's replay table
/// ([`fs_front::vfs`]), the outputs go to `out_dir` under fixed names ([`RemoteIo::out`]), and
/// every path the run prints is the coordinator's.
#[derive(Debug)]
pub struct RemoteIo {
    pub vfs: std::sync::Arc<fs_front::vfs::Vfs>,
    pub out_dir: PathBuf,
    /// The coordinator's `<deck>.log` (the done line names it).
    pub log_shown: PathBuf,
}

impl RemoteIo {
    /// Where the output `deck.<ext>` is written on this host.
    pub fn out(&self, ext: &str) -> PathBuf {
        self.out_dir.join(format!("deck.{ext}"))
    }
}

/// The path of the output `ext` of `deck`: next to the deck, or in a worker's output directory.
/// Every output a run writes goes through here (the FRA raws through the stem of the
/// `.raw`/`.log` path): an extension [`crate::bundle::is_output_ext`] does not accept would not
/// come back from a worker host, so it is a loud internal error in every run (and test) that
/// writes it, not a silently missing remote file.
fn out_path(deck: &Path, o: &Opts, ext: &str) -> PathBuf {
    assert!(
        is_output_ext(ext),
        "output .{ext} is not a bundle output kind"
    );
    match &o.remote {
        Some(r) => r.out(ext),
        None => deck.with_extension(ext),
    }
}

/// Removes the outputs of an earlier run that this run writes ("Outputs of a
/// failed run"): `.log` always, `.raw` unless `--no-raw`/`--raw-stream`, `.stats.json` with
/// `--stats`, and every FRA raw `<deck>.fra_<dev>.raw` (the deck is not loaded yet, so
/// every file of that name whose header names the FRA plot, also one of a device the deck no
/// longer has; a file of that name that is not an FRA raw, e.g. the `.raw` of a deck named
/// `<deck>.fra_x.net`, stays), and in the same way the waveforms of a `.hb ... wave` run,
/// `<deck>.wave.raw`. The `<deck>.hbs` of `.hb ... save` stays: this run may start from it. Called before the run starts, so a run that fails, is declined
/// or is killed never leaves an older, complete-looking output that reads as its own; a
/// successful run writes the same bytes as before. A path that is the deck itself (a deck named
/// `x.log`, a hard link or symlink to it) never gets here: [`check_outputs`] refuses the run
/// before any output is touched; the skip below is only a second line of defence.
pub fn clear_outputs(deck: &Path, o: &Opts) -> Result<(), JobError> {
    let mut exts: Vec<String> = vec!["log".into()];
    if o.write_raw && o.raw_stream.is_none() {
        exts.push("raw".into());
    }
    if o.stats {
        exts.push("stats.json".into());
    }
    if is_wave_raw(&out_path(deck, o, fs_out::hb::WAVE_EXT)) {
        exts.push(fs_out::hb::WAVE_EXT.into());
    }
    exts.extend(
        fra_names(&out_path(deck, o, "log"), o.fra_old.as_deref())
            .into_iter()
            .filter(|(_, p)| is_fra_raw(p))
            .map(|(x, _)| x),
    );
    for ext in exts {
        let p = out_path(deck, o, &ext);
        if is_deck(&p, deck) {
            continue;
        }
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(JobError::Io(format!(
                    "writing outputs next to {}: {}: {e}{}",
                    deck.display(),
                    p.display(),
                    locked_hint(&e)
                )));
            }
        }
    }
    Ok(())
}

/// A deck path that is missing or a directory, refused before any output next to it is touched
/// (a missing deck in a read-only directory reported the failed output removal). Other
/// metadata errors are left to the load, which reports them.
pub fn check_deck(deck: &Path) -> Result<(), JobError> {
    match std::fs::metadata(deck) {
        Ok(m) if m.is_dir() => Err(JobError::Io(format!(
            "{}: is a directory, not a deck file",
            deck.display()
        ))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(JobError::Io(format!("deck not found: {}", deck.display())))
        }
        _ => Ok(()),
    }
}

/// [`JobRequest::raw`]: remove an earlier run's `.raw` at `raw` and its FRA raws (as
/// [`clear_outputs`]); a path that is the deck is refused (never written over). `listed`: the
/// batch's FRA raw names ([`Opts::fra_old`]).
pub fn clear_raw(deck: &Path, raw: &Path, listed: Option<&FraListing>) -> Result<(), JobError> {
    let io = |p: &Path, e: std::io::Error| {
        JobError::Io(format!("{}: {e}{}", p.display(), locked_hint(&e)))
    };
    let mut old = vec![raw.to_path_buf()];
    // Any FRA raw name may be written later, also one whose file is not an FRA raw
    let fra: Vec<PathBuf> = (fra_names(raw, listed).into_iter().map(|(_, p)| p)).collect();
    if let Some(p) = fra.iter().find(|p| is_deck(p, deck)) {
        return Err(JobError::Usage(format!(
            "{}: an FRA raw path is the deck itself",
            p.display()
        )));
    }
    old.extend(fra.into_iter().filter(|p| is_fra_raw(p)));
    old.extend(Some(raw.with_extension(fs_out::hb::WAVE_EXT)).filter(|p| is_wave_raw(p)));
    for p in old {
        if is_deck(&p, deck) {
            return Err(JobError::Usage(format!(
                "{}: the .raw path is the deck itself",
                p.display()
            )));
        }
        match std::fs::remove_file(&p) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(io(&p, e)),
        }
    }
    Ok(())
}

/// Whether the file at `p` is an FRA raw: its header has the line `Plotname: Frequency Response
/// Analysis`.
fn is_fra_raw(p: &Path) -> bool {
    raw_header_has(p, &format!("Plotname: {}\n", fs_out::fra::PLOTNAME))
}

/// Whether the file at `p` holds the waveforms of a `.hb ... wave` run, by its title.
fn is_wave_raw(p: &Path) -> bool {
    raw_header_has(p, &format!("Title: {}", fs_out::hb::WAVE_TITLE))
}

/// Whether the header of the `.raw` at `p` (the first 4 KiB, UTF-16LE as written or ASCII) has
/// this text.
fn raw_header_has(p: &Path, line: &str) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    let Ok(f) = std::fs::File::open(p) else {
        return false;
    };
    if f.take(4096).read_to_end(&mut head).is_err() {
        return false;
    }
    let u16: Vec<u8> = line.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let has = |n: &[u8]| head.windows(n.len()).any(|w| w == n);
    has(&u16) || has(line.as_bytes())
}

/// `p` names the deck file itself: the same path, the same canonical path (`..`,
/// symlinks; on Windows also the letter case), or, when both exist, the same file by identity
/// (device and inode on Unix, volume serial and file index on Windows), which also catches a
/// hard link and another letter case on a case-insensitive file system. A path that does not
/// exist yet is never the deck: writing it creates a new file.
pub fn is_deck(p: &Path, deck: &Path) -> bool {
    p == deck
        || matches!(
            (p.canonicalize(), deck.canonicalize()),
            (Ok(a), Ok(b)) if a == b
        )
        || matches!((file_id(p), file_id(deck)), (Some(a), Some(b)) if a == b)
}

/// The identity of the existing file at `p` (symlinks followed); None when it does not exist
/// or has none.
#[cfg(unix)]
fn file_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(p).ok().map(|m| (m.dev(), m.ino()))
}

/// The identity of the existing regular file at `p` (symlinks followed): volume serial number
/// and file index. Device-namespace paths (`\\.\pipe\x`, ...) are never opened: opening a
/// named pipe would take one of its instances.
#[cfg(windows)]
#[allow(unsafe_code)] // one kernel32 call (std's file index is unstable)
fn file_id(p: &Path) -> Option<(u64, u64)> {
    use std::os::windows::io::AsRawHandle;
    #[repr(C)]
    #[derive(Default)]
    struct ByHandleFileInformation {
        attributes: u32,
        creation: [u32; 2],
        access: [u32; 2],
        write: [u32; 2],
        volume_serial: u32,
        size_high: u32,
        size_low: u32,
        links: u32,
        index_high: u32,
        index_low: u32,
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetFileInformationByHandle(
            file: *mut core::ffi::c_void,
            info: *mut ByHandleFileInformation,
        ) -> i32;
    }
    let s = p.as_os_str().to_string_lossy();
    if s.starts_with(r"\\.\") || s.starts_with(r"\\?\pipe") || s.starts_with("//./") {
        return None;
    }
    if !std::fs::symlink_metadata(p).is_ok_and(|m| m.is_file() || m.is_symlink()) {
        return None;
    }
    let f = std::fs::File::open(p).ok()?;
    let mut info = ByHandleFileInformation::default();
    // SAFETY: `f` is an open file handle for the call's duration and `info` is a properly
    // sized, writable BY_HANDLE_FILE_INFORMATION.
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle().cast(), &mut info) };
    (ok != 0).then(|| {
        (
            u64::from(info.volume_serial),
            (u64::from(info.index_high) << 32) | u64::from(info.index_low),
        )
    })
}

#[cfg(not(any(unix, windows)))]
fn file_id(_: &Path) -> Option<(u64, u64)> {
    None
}

/// Every file a local run writes, truncates or removes, checked against the input deck
/// before any of them is touched: the `.log`, the `.raw` (unless `--no-raw`/`--raw-stream`),
/// the `.stats.json` (with `--stats`), the `--raw-stream` target (not `-`; a FIFO is never
/// opened here) and every existing FRA raw name `<stem>.fra_<dev>.raw` (the deck is not
/// loaded yet, so any file of that name). A collision is a usage error (exit 2) naming both
/// paths; nothing has been written. A worker host's outputs go to its own directory: not
/// checked.
pub fn check_outputs(deck: &Path, o: &Opts) -> Result<(), JobError> {
    let outs = output_targets(deck, o);
    check_paths(deck, &outs)?;
    check_inputs(&[deck], o, &outs)
}

/// The journal of a study must not be a file its deck reads.
pub fn check_journal(deck: &Path, o: &Opts, journal: &Path) -> Result<(), JobError> {
    let out = [("runs".to_string(), journal.to_path_buf())];
    check_paths(deck, &out)?;
    check_inputs(&[deck], o, &out)
}

/// No output may be a file that one of the `decks` reads: an include, a library,
/// an S-parameter or line table, a Verilog-A source ([`fs_front::files_read`]). The files are
/// known only from the decks' structure pass, so it runs only when an output exists already and
/// does not look like an earlier output ([`is_old_output`]): a plain rerun costs nothing. A deck
/// that cannot be read is left to its own load.
pub fn check_inputs(decks: &[&Path], o: &Opts, outs: &[(String, PathBuf)]) -> Result<(), JobError> {
    let there: Vec<_> = (outs.iter())
        .filter(|(_, p)| p.metadata().is_ok_and(|m| m.is_file()) && !is_old_output(p))
        .collect();
    if there.is_empty() || o.remote.is_some() {
        return Ok(());
    }
    #[allow(clippy::needless_update)] // as in `load_front`
    let fo = FrontOptions {
        lib_dirs: o.lib_dirs.clone(),
        dialect: o.dialect,
        swaps: o.swaps.clone(),
        ..FrontOptions::default()
    };
    for deck in decks {
        let files = guarded("the front end (fs-front)", || {
            fs_front::files_read(deck, &fo)
        })?
        .unwrap_or_default();
        for (_, f) in files {
            for (what, p) in there.iter().filter(|(_, p)| is_deck(p, &f)) {
                let snp = what == crate::snp::FLAG;
                if snp && !crate::snp::replaces(p, decks, o) {
                    continue;
                }
                return Err(JobError::Usage(format!(
                    "output {what} {} is a file the deck {} reads ({}): it would be overwritten \
                     ({})",
                    p.display(),
                    deck.display(),
                    f.display(),
                    if snp {
                        "rename the file or the deck"
                    } else {
                        "choose another output"
                    }
                )));
            }
        }
    }
    Ok(())
}

/// The file at `p` starts like an output of an earlier run, which no deck reads: a `.raw`
/// (`Title:`), a raw stream, a `.log` of fastspice or a JSON object (stats, `--jobs-report`).
fn is_old_output(p: &Path) -> bool {
    use std::io::Read;
    let mut head = Vec::new();
    if !std::fs::File::open(p).is_ok_and(|f| f.take(64).read_to_end(&mut head).is_ok()) {
        return false;
    }
    if head.starts_with(&fs_out::fsrs::MAGIC) {
        return true;
    }
    // the text as ASCII: UTF-16LE (with or without a byte order mark) loses its zero bytes
    let text: Vec<u8> = head
        .strip_prefix(&[0xff, 0xfe])
        .unwrap_or(&head)
        .iter()
        .copied()
        .filter(|&b| b != 0)
        .collect();
    [&b"Title:"[..], b"fastspice ", b"{"]
        .iter()
        .any(|h| text.starts_with(h))
}

/// The output targets [`check_outputs`] checks, as `(what, path)`; none on a worker host.
pub fn output_targets(deck: &Path, o: &Opts) -> Vec<(String, PathBuf)> {
    let mut outs = named_outputs(deck, o);
    if o.remote.is_none() {
        outs.extend(
            fra_names(&out_path(deck, o, "log"), o.fra_old.as_deref())
                .into_iter()
                .map(|(_, p)| ("FRA raw".into(), p)),
        );
    }
    outs
}

/// [`output_targets`] without the FRA raws (their names need a directory listing).
fn named_outputs(deck: &Path, o: &Opts) -> Vec<(String, PathBuf)> {
    if o.remote.is_some() {
        return Vec::new();
    }
    let mut outs: Vec<(String, PathBuf)> = vec![("log".into(), out_path(deck, o, "log"))];
    if o.write_raw && o.raw_stream.is_none() {
        outs.push(("raw".into(), out_path(deck, o, "raw")));
    }
    if o.stats {
        outs.push(("stats".into(), out_path(deck, o, "stats.json")));
    }
    if let Some(t) = o.raw_stream.as_ref().filter(|t| t.as_os_str() != "-") {
        outs.push(("--raw-stream".into(), t.clone()));
    }
    outs
}

/// [`check_outputs`] for a batch: no output of any deck, and none of `extra` (e.g. the
/// `--jobs-report` file), is any input deck of the batch (also another deck's file through a
/// link). One identity lookup per output, so a batch of many decks stays linear; the FRA raw
/// names are checked per deck by [`check_outputs`] when it runs.
pub fn check_batch_outputs(
    decks: &[PathBuf],
    o: &Opts,
    extra: &[(String, PathBuf)],
) -> Result<(), JobError> {
    let inputs = DeckFiles::new(decks);
    let mut all = extra.to_vec();
    for d in decks {
        all.extend(named_outputs(d, o));
    }
    if o.snp.is_some() && o.remote.is_none() {
        all.extend(crate::snp::targets(decks));
    }
    for (what, p) in &all {
        if let Some(input) = inputs.find(p) {
            return check_paths(input, &[(what.clone(), p.clone())]);
        }
    }
    // Nor a file that any deck of the batch reads
    let decks: Vec<&Path> = decks.iter().map(PathBuf::as_path).collect();
    check_inputs(&decks, o, &all)
}

/// The files of a batch's decks, for one identity lookup per tested path ([`is_deck`] against
/// every deck at once).
#[derive(Debug)]
pub struct DeckFiles<'a> {
    paths: std::collections::HashMap<&'a Path, &'a PathBuf>,
    files: std::collections::HashMap<FileKey, &'a PathBuf>,
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum FileKey {
    Id((u64, u64)),
    Path(PathBuf),
}

impl FileKey {
    /// `None`: the file does not exist.
    fn of(p: &Path) -> Option<FileKey> {
        file_id(p)
            .map(FileKey::Id)
            .or_else(|| p.canonicalize().ok().map(FileKey::Path))
    }
}

impl<'a> DeckFiles<'a> {
    pub fn new(decks: &'a [PathBuf]) -> DeckFiles<'a> {
        let mut files = std::collections::HashMap::new();
        for d in decks {
            if let Some(k) = FileKey::of(d) {
                files.entry(k).or_insert(d);
            }
        }
        DeckFiles {
            paths: decks.iter().map(|d| (d.as_path(), d)).collect(),
            files,
        }
    }

    /// The deck that `p` names (the same path, or the same file also through a link).
    pub fn find(&self, p: &Path) -> Option<&'a PathBuf> {
        let same = || FileKey::of(p).and_then(|k| self.files.get(&k));
        self.paths.get(p).or_else(same).copied()
    }
}

/// The FRA raws and `.hb` waveforms this run is about to write (known once the deck is loaded), checked
/// against the deck: a link to it that appeared under such a name after [`check_outputs`]
/// looked (a batch looks once, at its start) would be written through.
pub(crate) fn check_fra_targets(deck: &Path, out: &Path, c0: &Circuit) -> Result<(), JobError> {
    let wave = (c0.analyses.iter().any(|a| a.hb_wave().is_some())).then(|| {
        (
            ".hb waveform".to_string(),
            out.with_extension(fs_out::hb::WAVE_EXT),
        )
    });
    let save = c0.hb_save.then(|| {
        (
            ".hb spectrum".to_string(),
            out.with_extension(fs_out::hb::SAVE_EXT),
        )
    });
    let state = c0.tran_save.as_ref().filter(|s| s.file).map(|_| {
        (
            ".tran state".to_string(),
            out.with_extension(fs_ir::transtate::EXT),
        )
    });
    let outs: Vec<(String, PathBuf)> = (c0.fras.iter())
        .map(|f| {
            let mut p = out.with_extension("").into_os_string();
            p.push(format!(".{}", fs_out::fra::raw_ext(&f.name)));
            ("FRA raw".into(), p.into())
        })
        .chain(wave)
        .chain(save)
        .chain(state)
        .collect();
    check_paths(deck, &outs)
}

/// The existing files named as FRA raws of the output stem of `out` (any content): the batch's
/// names (`listed`), else from a listing of the folder.
fn fra_names(out: &Path, listed: Option<&FraListing>) -> Vec<FraFile> {
    if let Some(v) = listed.and_then(|l| l.get(out)) {
        return v.to_vec();
    }
    let Some(stem) = out.file_stem() else {
        return Vec::new();
    };
    let dir = match out.parent() {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => Path::new("."),
    };
    fra_outputs_in(dir, &stem.to_string_lossy())
}

/// The FRA raw names the decks of a batch start with, one listing per output folder
/// ([`Opts::fra_old`]).
pub fn list_fra_old(decks: &[PathBuf], o: &Opts) -> FraListing {
    FraListing::new(decks.iter().map(|d| out_path(d, o, "log")))
}

/// [`check_outputs`] for an explicit list of `(what, path)` output targets.
pub fn check_paths(deck: &Path, outs: &[(String, PathBuf)]) -> Result<(), JobError> {
    match outs.iter().find(|(_, p)| is_deck(p, deck)) {
        Some((what, p)) => Err(JobError::Usage(format!(
            "output {what} {} is the input deck {}: it would be overwritten (rename the deck \
             or choose another output)",
            p.display(),
            deck.display()
        ))),
        None => Ok(()),
    }
}

/// The `.log` of a run that failed after it started ("Outputs of a failed
/// run"): the job's header, the finished `.step` points, the failing point's lines so far
/// (OP status, Def Con intervals, notices) and its `Fatal Error:` line. Not written over the
/// deck itself.
fn write_failed_log(
    p: &Path,
    deck: &Path,
    job: &JobSpec,
    finished: &[StepOutput],
    failing: Option<&[(String, f64)]>,
    f: &Failure,
) -> std::io::Result<()> {
    if is_deck(p, deck) {
        return Ok(());
    }
    let mut lines = f.partial.log.lines.clone();
    lines.extend(f.partial.notes.iter().cloned());
    let fatal = if f.partial.log.fatal.is_empty() {
        format!("Fatal Error: {}", f.message)
    } else {
        f.partial.log.fatal.clone()
    };
    fs_out::post::write_failed_log(p, job, finished, failing, lines, &[fatal])
}

/// The `.log` of a declined deck or one that did not parse: program, `Circuit:` (the
/// deck's first line) and `Start Time:` lines, then `Fatal Error: <finding>` per finding, as
/// LTspice 17.2.4 writes for a deck it rejects. Never a finished-looking run, never over the
/// deck itself.
fn write_declined_log(deck: &Path, o: &Opts, date: &str, f: &[Finding]) -> std::io::Result<()> {
    let p = out_path(deck, o, "log");
    if is_deck(&p, deck) {
        return Ok(());
    }
    // a `--hosts` worker reads the deck from the coordinator's files, as the run did
    let raw = match &o.remote {
        Some(r) => r.vfs.read(deck)?,
        None => std::fs::read(deck)?,
    };
    let (text, _) = fs_front::source::decode(&raw);
    // the front end's title (the first line, as in a finished run's `Circuit:` line)
    let title = match fs_front::asc::is_sheet(&text) {
        true => format!("* {}", deck.display()),
        false => fs_front::source::split(&text, true).title,
    };
    let fatal: Vec<String> = f
        .iter()
        // `text` is the CLI's indented line; LTspice writes one space after the colon
        .map(|x| format!("Fatal Error: {}", x.text.trim_start()))
        .collect();
    let s = fs_out::log::declined_log_text(&program_line(o), &title, date, &fatal);
    std::fs::write(p, fs_out::log::encode_utf16le(&s))
}

/// The `.log`'s first line (`fastspice <version> (<spec>) for <OS>`).
fn program_line(o: &Opts) -> String {
    format!(
        "fastspice {} ({}) for {}",
        env!("CARGO_PKG_VERSION"),
        o.spec.name(),
        fs_out::log::OS_NAME
    )
}

/// One deck error or decline: a feature key with its location, and the line the CLI prints.
#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    /// Feature key (`syntax:...`, `lt:elem:C:rser`, `core:analysis:ac`, a device decline).
    pub key: String,
    /// `Error`: not understood (a parse error); `Unsupported`: understood but not implemented
    /// (a decline); `Warning`/`Note` only in warning lists.
    pub severity: Severity,
    /// `file:line` when known.
    pub loc: Option<String>,
    pub message: String,
    /// The line the CLI prints for it.
    pub text: String,
}

/// Why a simulation failed: a stable label (see `engine::CoreError::Failed`), the message, and
/// what the run got done (counters up to the failure, failure time; `--stats` writes them).
#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub label: &'static str,
    pub message: String,
    pub partial: Box<Partial>,
    /// The runtime notices up to the failure, of the finished points too ([`run_job`] only;
    /// empty from [`run_batch`], which prints and logs `partial`'s lines).
    pub notices: Vec<Notice>,
}

/// Every way a job can end without results, with its exit code (documented in `main.rs`).
#[derive(Clone, Debug)]
pub enum JobError {
    Usage(String),
    Io(String),
    /// Deck errors or declines, one finding per feature key.
    Declined(Vec<Finding>),
    Failed(Failure),
    Mismatch(String),
    Unavailable(String),
    Internal(String),
    /// Library callers only ([`Control`]): the deadline passed.
    Timeout(String),
    /// Library callers only ([`Control`]): the caller cancelled.
    Cancelled,
}

impl JobError {
    pub fn exit_code(&self) -> i32 {
        match self {
            JobError::Failed(_) => 1,
            JobError::Usage(_) => 2,
            JobError::Declined(_) => 3,
            JobError::Io(_) => 4,
            JobError::Mismatch(_) => 5,
            JobError::Unavailable(_) => 6,
            JobError::Internal(_) => 70,
            // never produced by the CLI (it sets no deadline): the codes of timeout(1) and SIGINT
            JobError::Timeout(_) => 124,
            JobError::Cancelled => 130,
        }
    }
    pub fn message(&self) -> String {
        match self {
            JobError::Usage(m) => format!("usage: {m}"),
            JobError::Io(m) => format!("I/O error: {m}"),
            JobError::Declined(f) => format!("declined:\n{}", render_findings(f)),
            JobError::Failed(f) => format!("simulation failed: {}", f.message),
            JobError::Mismatch(m) => format!("check mode mismatch (T0 vs fast tier):\n{m}"),
            JobError::Unavailable(m) => format!("not available: {m}"),
            JobError::Internal(m) => format!("internal error (please report with the deck): {m}"),
            JobError::Timeout(m) => format!("timeout: {m}"),
            JobError::Cancelled => "cancelled".into(),
        }
    }
}

/// The CLI's text of a list of findings (one line each).
pub fn render_findings(f: &[Finding]) -> String {
    f.iter()
        .map(|x| x.text.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Deadline and cancellation for library callers (fs-py); the CLI uses the default (neither).
///
/// Checked before loading, before every `.step` point, at every Newton iteration inside the
/// engine (fs-core `Sim::set_interrupt`: OP and its homotopies, every transient step including
/// those before `tstart`), at every frequency of `.ac` and `.noise`, every sample of `.hb` and
/// every 8th output row of a transient; a stop takes effect within one Newton iteration (one
/// device load and LU solve). Without a deadline or cancel flag no hook
/// is installed. A stop inside the engine unwinds out of it with [`resume_unwind`] (no panic hook runs) and becomes
/// [`JobError::Timeout`] / [`JobError::Cancelled`] at the [`guarded`] boundary; the `Sim` and
/// its plan are dropped; nothing is shared beyond the job (its code caches, fs-core
/// `JitCaches`, are the job's own; their locks tolerate unwinding: fs-jit/fs-exprjit `cache.rs`).
#[derive(Clone, Copy, Debug, Default)]
pub struct Control<'a> {
    pub deadline: Option<Instant>,
    pub cancel: Option<&'a AtomicBool>,
    /// Ends the run after a number of steps: the same place on every machine, unlike a deadline.
    pub limit: Option<&'a StepLimit>,
    /// The device columns of a stepped `.noise` run (`noisecols.rs`).
    pub noise: Option<&'a [String]>,
}

/// A limit on accepted steps (rows of other analyses) plus Newton iterations of a run.
#[derive(Debug)]
pub struct StepLimit {
    max: u64,
    used: AtomicU64,
}

impl StepLimit {
    /// Counts only, without a limit, for `max = u64::MAX`.
    pub fn new(max: u64) -> StepLimit {
        StepLimit {
            max,
            used: AtomicU64::new(0),
        }
    }
    pub fn used(&self) -> u64 {
        self.used.load(Ordering::Relaxed)
    }
    pub fn exceeded(&self) -> bool {
        self.used() > self.max
    }
    /// One more step; `false`: beyond the limit.
    fn step(&self) -> bool {
        self.used.fetch_add(1, Ordering::Relaxed) < self.max
    }
}

/// Unwind payload of a [`Control`] stop (or of a failed rows spill, [`spill_failed`]).
#[derive(Debug)]
enum Stopped {
    Timeout,
    Cancelled,
    Io(String),
}

/// Disk-full safety a rows spill that could not be written (ENOSPC, EIO, ...)
/// fails the run (exit 4) instead of letting the rows grow in memory past the bound.
fn spill_failed(w: &RowStore) -> Result<(), JobError> {
    match w.spill_error() {
        Some(e) => Err(JobError::Io(format!("rows spill failed: {e}"))),
        None => Ok(()),
    }
}

impl Control<'_> {
    fn stop(&self) -> Option<Stopped> {
        if self.cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
            Some(Stopped::Cancelled)
        } else if self.deadline.is_some_and(|d| Instant::now() >= d) {
            Some(Stopped::Timeout)
        } else {
            None
        }
    }
    pub(crate) fn check(&self) -> Result<(), JobError> {
        self.stop().map_or(Ok(()), |s| Err(stopped_err(s)))
    }
    /// Unwinds out of [`guarded`] if the run is to stop.
    pub(crate) fn ask(&self) {
        if let Some(s) = self.stop() {
            resume_unwind(Box::new(s));
        }
    }
    fn is_active(&self) -> bool {
        self.deadline.is_some() || self.cancel.is_some() || self.limit.is_some()
    }
    /// Counts a step; beyond the limit the run ends as if cancelled (the owner of the limit
    /// asks [`StepLimit::exceeded`]). Caught by `guarded` around the engine call.
    fn count(&self) {
        if self.limit.is_some_and(|l| !l.step()) {
            resume_unwind(Box::new(Stopped::Cancelled));
        }
    }
}

fn stopped_err(s: Stopped) -> JobError {
    match s {
        Stopped::Timeout => JobError::Timeout("the deadline passed".into()),
        Stopped::Cancelled => JobError::Cancelled,
        Stopped::Io(m) => JobError::Io(m),
    }
}

/// The key of a circuit beyond the limit of [`fs_spec::stack`], which only the Rust API sets.
pub(crate) const NESTING: &str = "fs:nesting";

/// Run `f`, turning a panic into an error (the CLI boundary catches panics), and a
/// [`Control`] stop into its error.
pub(crate) fn guarded<T>(what: &str, f: impl FnOnce() -> T) -> Result<T, JobError> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        let p = match p.downcast::<Stopped>() {
            Ok(s) => return stopped_err(*s),
            Err(p) => p,
        };
        if p.is::<fs_spec::stack::TooDeep>() {
            return decline(
                NESTING.into(),
                "the expressions of the circuit are nested too deep".into(),
            );
        }
        if p.is::<fs_spec::stack::TooLate>() {
            let m = "the deadline passed while the expressions of the circuit were expanded \
                     (nested .func calls?)";
            return JobError::Timeout(m.into());
        }
        let msg = p
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
            .unwrap_or_else(|| "panic".into());
        if msg.contains("not yet implemented") || msg.contains("not implemented") {
            JobError::Unavailable(format!("{what} is not implemented in this build ({msg})"))
        } else {
            JobError::Internal(format!("{what} panicked: {msg}{}", crate::panic_location()))
        }
    })
}

/// [`guarded`] for a call of the engine: what it does before its first step ends with `ctl` too.
fn in_time<T>(ctl: Control<'_>, f: impl FnOnce() -> T) -> Result<T, JobError> {
    guarded("the engine (fs-core)", || {
        fs_spec::stack::until(ctl.deadline, f)
    })
}

/// How often a long fit is asked to stop ([`stoppable`]).
const FIT_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// `f` with fits (lossy lines, S-parameter files in `.tran`) that end with `ctl`. They run while
/// the planner works, before the engine and its hook exist, and on threads of their own, so a
/// second thread watches `ctl` and sets the flag they look at. Without such a part, a deadline or
/// a cancel flag: just `f`.
fn stoppable<T>(c: &Circuit, ctl: Control<'_>, f: impl FnOnce() -> T) -> T {
    use fs_ir::InstKind::{LossyLine, Ltra, SParam};
    let fits = |i: &fs_ir::Instance| matches!(i.kind, LossyLine | Ltra | SParam);
    let f = || fs_spec::stack::until(ctl.deadline, f);
    if (ctl.deadline.is_none() && ctl.cancel.is_none()) || !c.instances.iter().any(fits) {
        return f();
    }
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    let r = std::thread::scope(|s| {
        // dropped at the end of `f`, however it ends
        let (end, ended) = std::sync::mpsc::channel::<()>();
        let set = std::sync::Arc::clone(&flag);
        s.spawn(move || {
            while let Err(std::sync::mpsc::RecvTimeoutError::Timeout) = ended.recv_timeout(FIT_POLL)
            {
                if ctl.stop().is_some() {
                    set.store(true, Ordering::Relaxed);
                    return;
                }
            }
        });
        let r = catch_unwind(AssertUnwindSafe(|| fs_sparam::work::with_stop(flag, f)));
        drop(end);
        r
    });
    r.unwrap_or_else(|p| {
        if p.is::<fs_sparam::work::Stopped>() {
            // caught by `guarded`, as a stop inside the engine
            resume_unwind(Box::new(ctl.stop().unwrap_or(Stopped::Cancelled)));
        }
        resume_unwind(p)
    })
}

/// Load and elaborate a deck; deck errors and declines become [`JobError::Declined`] listing
/// every feature key with its location.
pub fn load(
    deck: &Path,
    lib_dirs: &[PathBuf],
    dialect: Option<fs_front::library::Dialect>,
) -> Result<Deck, JobError> {
    load_with(deck, lib_dirs, dialect, None)
}

/// Set once by the `fastspice` binary when this process runs exactly one deck and exits
/// ([`set_one_shot`]); [`load_with`] then passes [`FrontOptions::one_shot`].
static ONE_SHOT: AtomicBool = AtomicBool::new(false);

/// This process loads one deck (a bounded number of times) and exits: the front end may leave
/// its library to the OS instead of freeing it. Never call it in a process that
/// loads decks in a loop (multi-deck batch, worker, server, tests).
pub fn set_one_shot() {
    ONE_SHOT.store(true, Ordering::Relaxed);
}

/// [`load`] reading through a multi-machine batch replay table when `vfs` is given.
pub fn load_with(
    deck: &Path,
    lib_dirs: &[PathBuf],
    dialect: Option<fs_front::library::Dialect>,
    vfs: Option<std::sync::Arc<fs_front::vfs::Vfs>>,
) -> Result<Deck, JobError> {
    load_front(
        deck,
        lib_dirs,
        None,
        dialect,
        vfs,
        None,
        &Default::default(),
    )
}

/// [`load_with`] plus the command line's `fs_crser` ([`FrontOptions::crser`]): the one
/// option the front end needs before the deck's `.options` are elaborated.
fn load_front(
    deck: &Path,
    lib_dirs: &[PathBuf],
    library: Option<&fs_front::Library>,
    dialect: Option<fs_front::library::Dialect>,
    vfs: Option<std::sync::Arc<fs_front::vfs::Vfs>>,
    crser: Option<bool>,
    swaps: &fs_front::Swaps,
) -> Result<Deck, JobError> {
    let fo = front_options(deck, lib_dirs, library, dialect, vfs, crser, swaps)?;
    let d = guarded("the front end (fs-front)", || fs_front::load(deck, &fo))?
        .map_err(|e| JobError::Io(format!("{}: {e}", deck.display())))?;
    check_deck_errors(d)
}

/// The front end's options for `deck`, which must exist, unless `swaps` has its text.
fn front_options(
    deck: &Path,
    lib_dirs: &[PathBuf],
    library: Option<&fs_front::Library>,
    dialect: Option<fs_front::library::Dialect>,
    vfs: Option<std::sync::Arc<fs_front::vfs::Vfs>>,
    crser: Option<bool>,
    swaps: &fs_front::Swaps,
) -> Result<FrontOptions, JobError> {
    let exists = match &vfs {
        _ if swaps.text.is_some() => true,
        Some(v) => v.has(deck),
        None => deck.exists(),
    };
    if !exists {
        return Err(JobError::Io(format!("deck not found: {}", deck.display())));
    }
    #[allow(clippy::needless_update)] // fs-front adds options; keep their defaults
    Ok(FrontOptions {
        lib_dirs: lib_dirs.to_vec(),
        library: library.cloned(),
        dialect,
        vfs,
        one_shot: one_shot(),
        crser,
        swaps: swaps.clone(),
        ..FrontOptions::default()
    })
}

/// [`set_one_shot`] was called.
pub(crate) fn one_shot() -> bool {
    ONE_SHOT.load(Ordering::Relaxed)
}

/// The deck, unless it has errors or declines.
pub(crate) fn check_deck_errors(d: Deck) -> Result<Deck, JobError> {
    if d.has_errors() {
        return Err(JobError::Declined(findings(&d, Severity::Unsupported)));
    }
    if d.circuits.is_empty() {
        return Err(JobError::Declined(vec![Finding {
            key: "syntax:empty".into(),
            severity: Severity::Error,
            loc: None,
            message: "the deck has no circuit".into(),
            text: "syntax:empty: the deck has no circuit".into(),
        }]));
    }
    Ok(d)
}

/// [`load`] for a simulation: also appends the command-line options ([`Opts::options`]) to
/// every circuit, through the `.options` card's own setter (a typed key like `reltol` is set as
/// the card sets it; an unknown key reaches the core's option check and declines there).
pub fn load_run(deck: &Path, o: &Opts) -> Result<Deck, JobError> {
    let mut d = load_front(
        deck,
        &o.lib_dirs,
        o.library.as_ref(),
        o.dialect,
        o.remote.as_ref().map(|r| r.vfs.clone()),
        crser_option(o),
        &o.swaps,
    )?;
    apply_options(&mut d, o)?;
    Ok(d)
}

/// The last `--option fs_crser=N` (the CLI overrides the deck).
fn crser_option(o: &Opts) -> Option<bool> {
    let mut it = o.options.iter().rev();
    it.find(|(k, _)| k == "fs_crser").map(|&(_, v)| v != 0.0)
}

/// A deck read once, its circuits elaborated when needed ([`crate::points`], [`crate::study`]).
pub(crate) fn open_source(deck: &Path, o: &Opts) -> Result<fs_front::Source, JobError> {
    let vfs = o.remote.as_ref().map(|r| r.vfs.clone());
    let fo = front_options(
        deck,
        &o.lib_dirs,
        o.library.as_ref(),
        o.dialect,
        vfs,
        crser_option(o),
        &o.swaps,
    )?;
    guarded("the front end (fs-front)", || {
        fs_front::Source::open(deck, &fo)
    })?
    .map_err(|e| JobError::Io(format!("{}: {e}", deck.display())))
}

/// The deck of one run of `src` with the values `set`, as [`load_run`] gives it. Under
/// [`fs_spec::stack::until`] it ends in time.
pub(crate) fn source_run(
    src: &mut fs_front::Source,
    set: &fs_front::vary::Resolved,
    point: Option<usize>,
    o: &Opts,
) -> Result<(Deck, Vec<fs_front::vary::Applied>), JobError> {
    source_run_in(src, set, point, o, Control::default())
}

/// [`source_run`], which `ctl` may end before each `.step` point.
pub(crate) fn source_run_in(
    src: &mut fs_front::Source,
    set: &fs_front::vary::Resolved,
    point: Option<usize>,
    o: &Opts,
    ctl: Control<'_>,
) -> Result<(Deck, Vec<fs_front::vary::Applied>), JobError> {
    let (d, applied) = guarded("the front end (fs-front)", || {
        src.run_asking(set, point, || ctl.ask())
    })?;
    let mut d = check_deck_errors(d)?;
    apply_options(&mut d, o)?;
    Ok((d, applied))
}

/// Appends the command-line options to every circuit ([`load_run`]).
fn apply_options(d: &mut Deck, o: &Opts) -> Result<(), JobError> {
    for c in d.circuits.iter_mut().filter(|_| !o.options.is_empty()) {
        // unique here (fresh from the front end): no copy
        set_options(std::sync::Arc::make_mut(c), o)?;
    }
    Ok(())
}

/// The command-line options on one circuit.
pub(crate) fn set_options(c: &mut Circuit, o: &Opts) -> Result<(), JobError> {
    use fs_front::options::{OptErr, OptVal, set_option};
    for (k, v) in &o.options {
        set_option(&mut c.options, k, OptVal::Num(*v)).map_err(|e| {
            JobError::Usage(match e {
                OptErr::Method(m) => {
                    format!("--option method={m}: LTspice accepts trap and gear")
                }
                OptErr::NeedsValue | OptErr::NotNumeric => {
                    format!("--option {k} needs a number")
                }
            })
        })?;
    }
    Ok(())
}

fn loc_of(d: &Deck, loc: Option<fs_ir::SrcLoc>) -> Option<String> {
    let l = loc?;
    let file = d
        .circuits
        .first()
        .and_then(|c| c.files.get(l.file as usize).cloned())
        .unwrap_or_else(|| format!("file#{}", l.file));
    Some(format!("{file}:{}", l.line))
}

/// Diagnostics at or above `min`, in deck order.
pub fn findings(d: &Deck, min: Severity) -> Vec<Finding> {
    d.diagnostics
        .iter()
        .filter(|g| g.severity >= min)
        .map(|g| finding(loc_of(d, g.loc), g))
        .collect()
}

/// `g`, whose place is `loc`.
pub(crate) fn finding(loc: Option<String>, g: &fs_front::Diagnostic) -> Finding {
    let at = loc.as_ref().map_or(String::new(), |l| format!(" at {l}"));
    Finding {
        key: g.key.clone(),
        severity: g.severity,
        text: format!("  {}{at}: {}", g.key, g.message),
        loc,
        message: g.message.clone(),
    }
}

/// Diagnostics at or above `min`, one per line: `<key> at <file>:<line>: <message>`.
pub fn render_diags(d: &Deck, min: Severity) -> String {
    render_findings(&findings(d, min))
}

/// The `.log` lines of front-end warnings, LTspice style: `WARNING: <key> at
/// <file>:<line>: <message>`. The location names the file without its directory, so a deck's
/// log is the same wherever it runs (a `--hosts` worker, another checkout).
pub fn warning_lines(f: &[Finding]) -> Vec<String> {
    f.iter().map(|g| finding_line("WARNING", g)).collect()
}

/// `<word>: <key> at <file>:<line>: <message>`, the file without its directory.
fn finding_line(word: &str, g: &Finding) -> String {
    let at = g.loc.as_deref().map_or(String::new(), |l| {
        let (file, line) = l.rsplit_once(':').unwrap_or((l, ""));
        let name = Path::new(file)
            .file_name()
            .map_or_else(|| file.to_string(), |n| n.to_string_lossy().into_owned());
        if line.is_empty() {
            format!(" at {name}")
        } else {
            format!(" at {name}:{line}")
        }
    });
    format!("{word}: {}{at}: {}", g.key, g.message)
}

/// The front end's Notes and Notices of a run, repeats collapsed ([`note_lines`]).
#[derive(Default)]
struct NoteLines {
    /// `.log` lines, `NOTE: ` / `NOTICE: ` and the form of [`warning_lines`].
    log: Vec<String>,
    /// stderr lines: one per Notice key.
    notices: Vec<String>,
}

/// Every Note and Notice of the deck as `.log` lines, the Notices also as stderr lines. Equal
/// texts are one line with their number; the `.log` lists the first [`NOTES_PER_KEY`] different
/// texts of a key and counts the rest, stderr shows the first one of a key and the number.
fn note_lines(d: &Deck) -> NoteLines {
    /// Different texts of one key listed in the `.log`.
    const NOTES_PER_KEY: usize = 10;
    // (finding, how often) per key, in deck order
    type Group = Vec<(Finding, usize)>;
    let mut groups: Vec<Group> = Vec::new();
    let mut by_key: HashMap<(Severity, String), usize> = HashMap::new();
    let mut by_text: HashMap<(usize, String), usize> = HashMap::new();
    for f in findings(d, Severity::Note) {
        if f.severity > Severity::Notice {
            continue;
        }
        let g = *by_key
            .entry((f.severity, f.key.clone()))
            .or_insert_with(|| {
                groups.push(Group::new());
                groups.len() - 1
            });
        match by_text.entry((g, f.message.clone())) {
            Entry::Occupied(e) => groups[g][*e.get()].1 += 1,
            Entry::Vacant(e) => {
                e.insert(groups[g].len());
                groups[g].push((f, 1));
            }
        }
    }
    let mut out = NoteLines::default();
    for g in &groups {
        let (first, _) = &g[0];
        let word = if first.severity == Severity::Notice {
            "NOTICE"
        } else {
            "NOTE"
        };
        for (f, n) in g.iter().take(NOTES_PER_KEY) {
            let times = if *n > 1 {
                format!(" ({n} times)")
            } else {
                String::new()
            };
            out.log.push(finding_line(word, f) + &times);
        }
        if g.len() > NOTES_PER_KEY {
            let rest: usize = g[NOTES_PER_KEY..].iter().map(|(_, n)| n).sum();
            out.log
                .push(format!("{word}: {}: {rest} more not listed", first.key));
        }
        if first.severity == Severity::Notice {
            let n: usize = g.iter().map(|(_, n)| n).sum();
            let times = if n > 1 {
                format!(" ({n} times; see the .log)")
            } else {
                String::new()
            };
            out.notices.push(finding_line(word, first) + &times);
        }
    }
    out
}

/// A decline found by the job layer (no source location).
fn decline(key: String, message: String) -> JobError {
    decline_at(key, message, None)
}

/// A decline with its `file:line` when known (the planner's declines of one instance), printed
/// as the front end prints its findings: `<key> at <file>:<line>: <message>`.
fn decline_at(key: String, message: String, loc: Option<String>) -> JobError {
    let at = loc.as_ref().map_or(String::new(), |l| format!(" at {l}"));
    JobError::Declined(vec![Finding {
        text: format!("  {key}{at}: {message}"),
        key,
        severity: Severity::Unsupported,
        loc,
        message,
    }])
}

/// Drops rows before `tstart` (LTspice saves from tstart on and stores `time - tstart`; the
/// core already starts its rows at tstart), and records the core's per-row breakpoint flags and
/// output metadata (fs-ir `RowFlags`/`RowMeta`) for fs-out's modified trap. Rows go row-major
/// into fs-out's `RowStore` (one contiguous copy per row, no per-column pushes), which smooths
/// them while streaming and keeps float32 when the outputs are float32 ([`OutputPlan`]). Under
/// an active [`Control`] it checks for a stop at every 8th row.
struct FromTstart<'a> {
    inner: &'a mut RowStore,
    /// The analysis' columns (`inner` may keep fewer, [`OutputPlan::keep`]).
    columns: Vec<String>,
    tstart: f64,
    /// Indices (into `inner`'s rows) of rows on a breakpoint.
    breakpoint_rows: Vec<usize>,
    meta: Option<RowMeta>,
    ctl: Control<'a>,
    rows: u32,
    out: OutputPlan<'a>,
    /// The point's circuit (the IR rule for voltage-source nodes without metadata).
    circuit: &'a Circuit,
    /// The store's output mode is set (at the first saved row of the analysis).
    configured: bool,
    /// The raw stream the store feeds: a failed stream stops the run (checked every 8th row).
    stream: Option<std::sync::Arc<fs_out::fsrs::Hub>>,
    /// The unsmoothed rows for `.meas` ([`OutputPlan::meas_plain`]).
    plain: Option<RowStore>,
    /// The `.wave` cards, which take the unsmoothed rows.
    waves: Vec<crate::outfiles::WaveTap>,
}

impl FromTstart<'_> {
    /// The terminal nodes whose `V()` columns stay unsmoothed: the core's metadata when it sent
    /// it (it always does), else the IR rule.
    fn vsource_nodes(&self) -> Vec<String> {
        match &self.meta {
            _ if self.out.smooth_all => Vec::new(),
            Some(m) => m.vsource_nodes.clone(),
            None => vsource_nodes(self.circuit),
        }
    }
}

/// How the job stores a transient's rows (from the first `.step` point's options, like the
/// output stage, so every point is stored the way [`finish_job_owned`] then treats it).
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct OutputPlan<'a> {
    /// Modified trap while streaming (fs-out `smooths`).
    pub(crate) smooth: bool,
    /// [`Opts::smooth_all`].
    pub(crate) smooth_all: bool,
    /// [`Opts::unsmoothed`].
    pub(crate) unsmoothed: bool,
    /// float32 storage: the `.raw` and `.meas` (hence `.four`) both see float32.
    pub(crate) f32: bool,
    /// `.meas` reads the rows before the smoothing (`.options fs_meassmooth=0`): a second
    /// store keeps them ([`AnalysisData::meas_rows`]).
    pub(crate) meas_plain: bool,
    /// `.fra` is the only reader of the rows: a point frees them once it is analysed,
    /// so a stepped run holds the rows of the running points only. Set by [`OutputPlan::fra`].
    pub(crate) fra_only: bool,
    /// Only these vectors of a transient are read afterwards, so only they are stored (`None`:
    /// all). Set by [`OutputPlan::only`].
    pub(crate) vectors: Option<&'a [String]>,
}

impl<'a> OutputPlan<'a> {
    /// The plan of a run whose rows are read afterwards by the `.raw` or vectors
    /// (`rows_read`), besides `.meas`, `.four`, `.loopgain` (its log line) and `.fra`.
    pub(crate) fn fra(self, c0: &Circuit, rows_read: bool) -> Self {
        OutputPlan {
            fra_only: !rows_read
                && c0.meas.is_empty()
                && c0.fours.is_empty()
                && c0.parts.is_empty()
                && c0.loopgains.is_empty(),
            ..self
        }
    }

    /// The plan of a run that reads only `names` of the rows afterwards, besides what the
    /// `.meas` cards name; other cards of `c0` may read any column.
    pub(crate) fn only(self, c0: &Circuit, names: Option<&'a [String]>) -> Self {
        let others = !(c0.fours.is_empty()
            && c0.fras.is_empty()
            && c0.parts.is_empty()
            && c0.loopgains.is_empty());
        OutputPlan {
            vectors: names.filter(|_| !others),
            ..self
        }
    }

    /// The columns of a transient of `c` to store ([`OutputPlan::vectors`]); `None`: all.
    fn keep(&self, c: &Circuit, columns: &[String]) -> Option<Vec<bool>> {
        let names = self.vectors?;
        let mut keep = if c.meas.is_empty() {
            vec![false; columns.len()]
        } else if !c.step.values.is_empty() && c.meas.iter().any(|m| m.text.contains('{')) {
            // the cards are read with the last point's parameters, which may make a name
            return None;
        } else {
            fs_out::post::meas_reads(&c.meas, &point_base(c).env, columns)?
        };
        for n in names.iter().flat_map(|n| spellings(n)) {
            for (k, c) in keep.iter_mut().zip(columns) {
                *k |= c.eq_ignore_ascii_case(&n);
            }
        }
        Some(keep)
    }

    pub(crate) fn new(c0: &Circuit, o: &Opts) -> Self {
        let (raw_double, meas) = precisions(c0, o);
        let smooth = fs_out::post::smooths(AnalysisKind::Tran, c0.options.method);
        OutputPlan {
            smooth,
            smooth_all: o.smooth_all,
            unsmoothed: o.unsmoothed,
            // `.fra` analyses the doubles (fs-out fra)
            f32: !raw_double
                && c0.fras.is_empty()
                && c0.parts.is_empty()
                && meas == MeasPrecision::Float32,
            meas_plain: smooth && !c0.meas.is_empty() && !fs_core::meas_smooth(c0),
            fra_only: false,
            vectors: None,
        }
    }
}

/// How a requested vector may be spelled in the columns: the name as written, else LTspice's
/// spelling of a flattened subcircuit node (`V(xu1.n007)` -> `V(u1:n007)`).
fn spellings(name: &str) -> [String; 2] {
    let lt = fs_out::meas::eval::lt_probe(&name.to_lowercase());
    [name.to_string(), lt]
}

impl RowSink for FromTstart<'_> {
    fn begin(&mut self, analysis: &str, columns: &[String]) {
        self.inner.begin(analysis, columns);
        self.columns = columns.to_vec();
        if let Some(p) = &mut self.plain {
            p.begin(analysis, columns);
        }
        self.waves.iter_mut().for_each(|w| w.begin(columns));
        self.breakpoint_rows.clear();
        self.configured = false;
    }
    fn meta(&mut self, meta: &RowMeta) {
        self.meta = Some(meta.clone());
    }
    fn row(&mut self, scale: f64, values: &[f64]) {
        self.row_flags(scale, values, RowFlags::default());
    }
    fn row_flags(&mut self, scale: f64, values: &[f64], flags: RowFlags) {
        if self.ctl.is_active() {
            self.ctl.count();
            self.rows = self.rows.wrapping_add(1);
            if self.rows % 8 == 0 {
                if let Some(s) = self.ctl.stop() {
                    // caught by `guarded` around the engine call
                    resume_unwind(Box::new(s));
                }
            }
        }
        if let Some(h) = &self.stream
            && h.broken()
        {
            // the run's error is the stream's (run_batch_with); caught by `guarded`
            resume_unwind(Box::new(Stopped::Cancelled));
        }
        if scale >= self.tstart {
            if !self.configured {
                self.configured = true;
                let vs = self.vsource_nodes();
                let mut plain = fs_out::modtrap::plain_columns(self.inner.columns(), &vs);
                // smoothed with no column to smooth: the output stage takes the rows as final
                plain.iter_mut().for_each(|p| *p |= self.out.unsmoothed);
                let smooth = self.out.smooth.then_some(plain.as_slice());
                // false only if rows exist already (impossible here): then the output stage
                // smooths in double as before
                let _ = self.inner.stream_output(smooth, self.out.f32);
                if let Some(p) = &mut self.plain {
                    let _ = p.stream_output(None, self.out.f32);
                }
                if let Some(keep) = self.out.keep(self.circuit, &self.columns) {
                    self.inner.select(&keep);
                    if let Some(p) = &mut self.plain {
                        p.select(&keep);
                    }
                }
            }
            let k = self.inner.len();
            if flags.flip && k > 0 && self.breakpoint_rows.last() != Some(&(k - 1)) {
                self.breakpoint_rows.push(k - 1);
            }
            if flags.breakpoint {
                self.breakpoint_rows.push(k);
            }
            for w in &mut self.waves {
                w.row(self.tstart, scale, values);
            }
            self.inner.row_flags(scale, values, flags);
            if self.inner.spill_error().is_some()
                && let Err(JobError::Io(m)) = spill_failed(self.inner)
            {
                // caught by `guarded` around the engine call (a field test per row, no call)
                resume_unwind(Box::new(Stopped::Io(m)));
            }
            if let Some(p) = &mut self.plain {
                p.row(scale, values);
                if let Err(JobError::Io(m)) = spill_failed(p) {
                    resume_unwind(Box::new(Stopped::Io(m)));
                }
            }
        }
    }
    /// `.tran ... steady`: the kept window starts at the next row, as if `tstart` lay there. The
    /// stores start afresh with the columns they have; their spill settings stay.
    fn restart(&mut self) {
        let columns = std::mem::take(&mut self.columns);
        self.inner.begin("tran", &columns);
        if let Some(p) = &mut self.plain {
            p.begin("tran", &columns);
        }
        self.waves.iter_mut().for_each(|w| w.begin(&columns));
        self.columns = columns;
        self.breakpoint_rows.clear();
        self.configured = false;
        self.tstart = f64::NEG_INFINITY;
    }
    fn end(&mut self) {
        self.inner.end();
        if let Some(p) = &mut self.plain {
            p.end();
        }
    }
}

pub(crate) fn core_err(e: CoreError) -> JobError {
    match e {
        CoreError::Decline { key, message, loc } => decline_at(key, message, loc),
        CoreError::Failed(label, message, partial) => JobError::Failed(Failure {
            label,
            message,
            partial: Box::new(partial),
            notices: Vec::new(),
        }),
        CoreError::Mismatch(m) => JobError::Mismatch(m),
        CoreError::Unavailable(m) => JobError::Unavailable(m),
    }
}

fn analysis_kind(a: &Analysis) -> (AnalysisKind, &'static str) {
    match a {
        Analysis::Tran { .. } => (AnalysisKind::Tran, "tran"),
        Analysis::Op => (AnalysisKind::Op, "op"),
        Analysis::Ac { .. } => (AnalysisKind::Ac, "ac"),
        Analysis::Dc { .. } => (AnalysisKind::Dc, "dc"),
        Analysis::Noise { .. } => (AnalysisKind::Noise, "noise"),
        Analysis::Tf { .. } => (AnalysisKind::Tf, "tf"),
        Analysis::Hb { .. } => (AnalysisKind::Hb, "hb"),
    }
}

/// Terminal nodes of independent voltage sources, including the outer node of a source's
/// synthetic series resistance (`V ... Rser=`), and of A-devices: LTspice leaves their `V()`
/// columns unsmoothed.
fn vsource_nodes(c: &Circuit) -> Vec<String> {
    let mut out = Vec::new();
    for inst in &c.instances {
        // V sources (synthetic current-sense sources are not sources) and A-device terminals
        // except the OTA's
        let is_v_part = inst.flags.synthetic
            && inst.name.split('#').next().is_some_and(|base| {
                c.instances
                    .iter()
                    .any(|v| v.kind == InstKind::Vsource && v.name == base)
            });
        if fs_ir::output::pins_unsmoothed(inst) || is_v_part {
            for &u in &inst.terminals {
                if let Some(n) = c.unknowns.get(u as usize) {
                    out.push(n.name.to_string());
                }
            }
        }
    }
    out
}

/// The job layer's own declines: no analysis, or an analysis the engine does not run yet.
/// The front end puts only the analysis LTspice runs into the IR (`.op` plus another
/// analysis keeps the other; two analyses decline `lt:analysis:multiple`).
fn check_analyses(c: &Circuit) -> Result<&Analysis, JobError> {
    let Some(first) = c.analyses.first() else {
        return Err(decline("core:noanalysis".into(), "no analysis card".into()));
    };
    Ok(first)
}

/// The raw axis flags of a small-signal/sweep analysis: (log, linear, reverse, axis var).
fn sweep_axis(c: &Circuit, a: &Analysis) -> (bool, bool, bool, Option<(String, String)>) {
    match a {
        Analysis::Ac { sweep, .. } | Analysis::Noise { sweep, .. } => (
            matches!(sweep, fs_ir::Sweep::Dec | fs_ir::Sweep::Oct),
            matches!(sweep, fs_ir::Sweep::Lin | fs_ir::Sweep::List),
            false,
            None,
        ),
        Analysis::Dc { sweeps } => {
            let Some(s) = sweeps.last() else {
                return (false, false, false, None);
            };
            // a `.dc temp` sweep's axis is `temperature` (probes `devprobe/rs4_dt*`)
            let temp = s.source.eq_ignore_ascii_case("temp");
            let is_i = c
                .instances
                .iter()
                .any(|i| i.kind == InstKind::Isource && i.name.eq_ignore_ascii_case(&s.source));
            (
                matches!(s.kind, fs_ir::DcKind::Dec | fs_ir::DcKind::Oct),
                // a `list` level is flagged `linear` (probes `devprobe/rs4_dl*`)
                matches!(s.kind, fs_ir::DcKind::Lin | fs_ir::DcKind::List),
                s.stop < s.start,
                Some(if temp {
                    ("temperature".to_string(), "temperature".to_string())
                } else {
                    (
                        s.source.to_lowercase(),
                        if is_i { "current" } else { "voltage" }.to_string(),
                    )
                }),
            )
        }
        _ => (false, false, false, None),
    }
}

/// `.noise` raw header (LTspice 17.2.4 probes `tests/decks/noise/nz_r`, `nz_diff`): `Output:
/// <node>` and, for `V(a,b)`, `Output Reference: <b>`; `gain` is an `impedance` (V/A) when the
/// input is a current source. Empty for every other analysis.
#[allow(clippy::type_complexity)]
fn noise_header(c: &Circuit, a: &Analysis) -> (Vec<String>, Vec<(String, String)>) {
    let Analysis::Noise { output, input, .. } = a else {
        return (Vec::new(), Vec::new());
    };
    let o = output.trim();
    let inner = o
        .get(1..)
        .map(str::trim_start)
        .and_then(|r| r.strip_prefix('('))
        .and_then(|r| r.strip_suffix(')'))
        .unwrap_or(o);
    let mut it = inner.split(',').map(str::trim);
    let mut extra = vec![format!("Output: {}", it.next().unwrap_or(""))];
    if let Some(r) = it.next() {
        extra.push(format!("Output Reference: {r}"));
    }
    let is_i = c
        .instances
        .iter()
        .any(|i| i.kind == InstKind::Isource && i.name.eq_ignore_ascii_case(input));
    let types = if is_i {
        vec![("gain".to_string(), "impedance".to_string())]
    } else {
        Vec::new()
    };
    (extra, types)
}

/// One simulated `.step` point.
#[derive(Clone, Debug, Default)]
pub struct Point {
    pub out: StepOutput,
    /// Engine counters (`RunStats`, guards, LU) of the point.
    pub counters: Counters,
    /// The one-line statistics `--stats` prints.
    pub summary: String,
    /// LTspice's netlist warnings of the point's plan (the job's log prints the first
    /// point's, before the run messages, as LTspice does once per deck).
    pub warnings: Vec<String>,
    /// Guard warnings for stderr (G12, G6, a saturated G13; also in `out.messages`), printed by
    /// the caller as `fastspice: <line>` when it takes the point (in step order with `--jobs`).
    pub notes: Vec<String>,
    /// L+U entries and multiply-add pairs of the point's largest LU program
    /// (`engine::CoreRun::lu_peak`; the `--jobs` estimate of later points learns from it).
    pub lu_peak: (u64, u64),
    /// Non-zero device diagnostics of the point, grouped ([`device_groups`]); the run's log
    /// gets them once, aggregated over its points ([`place_device_lines`]).
    pub device: Vec<DeviceGroup>,
    /// The start of the next point of a [`Chain`].
    pub end: Option<engine::Warm>,
    /// A point of a `.hb` sweep without a solution: its rows are NaN, its log lines say why.
    pub unsolved: bool,
    /// [`StepResult::ahead`].
    pub ahead: Vec<(String, fs_spec::steady::Ahead)>,
    /// [`StepResult::state`].
    pub state: Option<std::sync::Arc<TranState>>,
    pub period: Option<f64>,
}

/// Simulate one `.step` point (of a deck whose first point is `c0`); also returns the engine
/// counters of the run (tests; the batch takes its points through `par::ordered`).
#[cfg(all(test, feature = "fs-core-api"))]
pub(crate) fn run_point(
    c: &std::sync::Arc<Circuit>,
    c0: &Circuit,
    o: &Opts,
    caches: &engine::Caches,
) -> Result<(StepOutput, Counters, Vec<String>), JobError> {
    let p = simulate_point_as(
        c,
        o,
        Control::default(),
        OutputPlan::new(c0, o),
        caches,
        None,
    )?;
    for w in &p.notes {
        crate::notices::eprint(w);
    }
    if o.stats {
        eprintln!("fastspice: step {}: {}", c.step.index, p.summary);
    }
    Ok((p.out, p.counters, p.warnings))
}

/// A point's output before its run: the swept values, `.four` cards and the names `.meas` sees
/// (the swept values, the deck's top-level `.param` values and `.func`s at this point, temp).
pub(crate) fn point_base(c: &Circuit) -> StepOutput {
    let params = c.params.iter().map(|(_, v)| *v);
    point_base_of(c, &c.step.values, c.temp, params)
}

/// [`point_base`] of a point that differs from `c` in its swept values, temperature and
/// parameter values only.
pub(crate) fn point_base_of(
    c: &Circuit,
    values: &[(String, f64)],
    temp: f64,
    params: impl Iterator<Item = f64>,
) -> StepOutput {
    let mut out = StepOutput {
        values: values.to_vec(),
        fours: c.fours.clone(),
        fras: c.fras.clone(),
        hb_tables: c.hb_tables.clone(),
        ..StepOutput::default()
    };
    // `.meas` names: the swept values, the deck's top-level `.param` values and `.func`s at
    // this step point, and temp
    let mut env = MeasEnv::default();
    // the circuit temperature first: a later entry of the same name wins, and a deck's
    // `.param temp` (or a stepped temp) shadows it (probe front/parity/shd_temp: `.meas param
    // temp` is the .param's 5, not 27)
    env.params.push(("temp".into(), ParamDef::Value(temp)));
    for (n, v) in values {
        env.params.push((n.to_lowercase(), ParamDef::Value(*v)));
    }
    for ((n, _), v) in c.params.iter().zip(params) {
        if !values.iter().any(|(s, _)| s.eq_ignore_ascii_case(n)) {
            env.params.push((n.to_lowercase(), ParamDef::Value(v)));
        }
    }
    for f in &c.funcs {
        env.funcs
            .push((f.name.to_lowercase(), f.args.clone(), f.body.clone()));
    }
    env.powers = fs_core::power_terms(c);
    out.env = env;
    out
}

/// Simulate one `.step` point under `ctl` (prints nothing). The rows are stored as the output
/// stage will use them under `c`'s options (smoothed, float32 when every output is float32).
pub fn simulate_point(
    c: &std::sync::Arc<Circuit>,
    o: &Opts,
    ctl: Control<'_>,
) -> Result<Point, JobError> {
    // a bad diagnostic variable is refused here too (the batch entries also warn)
    engine::diag_env().map_err(JobError::Usage)?;
    simulate_point_as(
        c,
        o,
        ctl,
        OutputPlan::new(c, o),
        &engine::Caches::default(),
        None,
    )
}

/// Measures the points of a `.step` run as each ends, so that its rows are freed there:
/// `None` when something reads them after the run (`rows_read`: a `.raw` written at the end),
/// for an unstepped deck, and for a `.dc temp` sweep (a point is one row, joined afterwards).
/// `live`: the hub the rows went out to during the run. `c0`, `n`, `last`: the first circuit,
/// the number of points, the names of the last one.
pub(crate) fn point_plan(
    c0: &Circuit,
    n: usize,
    last: impl FnOnce() -> MeasEnv,
    o: &Opts,
    rows_read: bool,
    live: Option<&std::sync::Arc<fs_out::fsrs::Hub>>,
) -> Option<PointPlan> {
    // the diagnostic trace reads the rows of every step at the end
    let traced = std::env::var_os("FASTSPICE_SWPEAK_TRACE").is_some();
    if rows_read || traced || n < 2 || dc_temp_points(c0).is_some() {
        return None;
    }
    let mut job = job_spec(c0, o);
    job.raw_stream = live.map(|hub| fs_out::post::RawStream {
        hub: std::sync::Arc::clone(hub),
        live: true,
    });
    Some(PointPlan::new(job, &last(), n))
}

/// Point `i` measured by `plan`, its rows freed; unchanged without a plan.
pub(crate) fn measure_point(
    plan: Option<&PointPlan>,
    i: usize,
    mut p: Point,
) -> Result<Point, JobError> {
    if let Some(plan) = plan {
        guarded("the output stage (fs-out)", || plan.run(i, &mut p.out))?;
    }
    Ok(p)
}

/// A run's raw stream feed: the hub, the job spec the header
/// comes from, and whether the points' stores keep their rows (`.meas`/`.four`/`.fra` read
/// them at the end).
#[derive(Clone)]
pub(crate) struct StreamFeed {
    pub(crate) hub: std::sync::Arc<fs_out::fsrs::Hub>,
    pub(crate) job: std::sync::Arc<JobSpec>,
    pub(crate) stepped: bool,
    pub(crate) keep: bool,
}

/// Whether a point's rows reach the raw stream as it simulates (they are final when stored):
/// unless the output stage smooths them in a batch pass, or a `.fra` run on a circuit with a
/// PULSE source may have to be repeated.
pub(crate) fn rows_live(c0: &Circuit, plan: &OutputPlan<'_>) -> bool {
    check_analyses(c0).is_ok_and(|a| {
        let (k, _) = analysis_kind(a);
        let want = fs_out::post::smooths(k, c0.options.method);
        // `.tran ... steady` drops the rows before the window it finds
        let final_rows = !matches!(
            a,
            Analysis::Tran {
                steady: fs_ir::SteadyStop::Window | fs_ir::SteadyStop::Jump,
                ..
            }
        );
        let repeats = !c0.fras.is_empty()
            && (c0.instances.iter())
                .filter_map(|i| i.source.as_ref()?.wave.as_ref())
                .any(|w| w.kind == fs_ir::WaveKind::Pulse);
        final_rows && !repeats && (!want || (k == AnalysisKind::Tran && plan.smooth))
    })
}

/// A point's raw stream `STEP` label: its swept values as `name=value`, blank-separated.
pub(crate) fn step_label(values: &[(String, f64)]) -> String {
    let v: Vec<String> = values.iter().map(|(n, x)| format!("{n}={x}")).collect();
    v.join(" ")
}

/// The analysis of a point without rows: what its raw header and records need, known before
/// the run (the same fields [`simulate_point_as`] stores with the rows).
fn analysis_meta(c: &Circuit, first: &Analysis) -> AnalysisData {
    let (kind, _) = analysis_kind(first);
    match first {
        Analysis::Tran { tstart, .. } => AnalysisData {
            kind,
            tstart: c.tran_start.as_ref().map_or(0.0, |s| s.time) + tstart,
            ..AnalysisData::default()
        },
        Analysis::Ac { .. }
        | Analysis::Dc { .. }
        | Analysis::Tf { .. }
        | Analysis::Noise { .. }
        | Analysis::Hb { .. } => {
            let (axis_log, axis_linear, reverse, axis) = sweep_axis(c, first);
            let (raw_extra, var_types) = noise_header(c, first);
            AnalysisData {
                kind,
                axis,
                axis_log,
                axis_linear,
                reverse,
                raw_extra,
                var_types,
                ..AnalysisData::default()
            }
        }
        _ => AnalysisData {
            kind: AnalysisKind::Op,
            ..AnalysisData::default()
        },
    }
}

/// [`simulate_point`] under the output plan of the deck's first point, with the code caches of
/// the job (shared by its `.step` points). `feed`: the point's rows also go to the raw stream
/// as they become final (point index in step order).
pub(crate) fn simulate_point_as(
    c: &std::sync::Arc<Circuit>,
    o: &Opts,
    ctl: Control<'_>,
    plan: OutputPlan<'_>,
    caches: &engine::Caches,
    feed: Option<(&StreamFeed, usize)>,
) -> Result<Point, JobError> {
    simulate_point_warm(c, o, ctl, plan, caches, feed, None)
}

/// The `.dc temp` sweep of a circuit: its analysis is a single
/// `.dc` level over `temp`. The front end made one circuit per temperature (`fs_front::step`,
/// consecutive points); each runs as an `.op` whose one row is the sweep's row at the
/// circuit's temperature, warm-started from the previous point's solution
/// ([`simulate_point_warm`]); [`join_dc_temp`] makes the points one sweep again.
pub(crate) fn dc_temp_sweep(c: &Circuit) -> Option<&fs_ir::DcSweep> {
    match c.analyses.first() {
        Some(Analysis::Dc { sweeps })
            if sweeps.len() == 1 && sweeps[0].source.eq_ignore_ascii_case("temp") =>
        {
            Some(&sweeps[0])
        }
        _ => None,
    }
}

/// The number of consecutive points that form one `.dc temp` sweep (its values; the level
/// varies fastest, `fs_front::step`), if `c` has one.
pub(crate) fn dc_temp_points(c: &Circuit) -> Option<usize> {
    dc_temp_sweep(c)
        .and_then(|s| fs_spec::sweep::dc_temp_values(s).ok())
        .map(|(v, _)| v.len())
        .filter(|&n| n > 0)
}

/// Points of a stepped `.hb` run in one [`Chain`]. Fixed: who starts from whom decides a
/// result's last bits, so it may not depend on `--jobs`.
///
/// A circuit can have several solutions, and a sweep stays on the one it is on. So the first point
/// of a group is solved once more from the last solution before it; is that another solution than
/// the group's own, the whole group runs again from there ([`Group`]). The points before it are
/// final by then: the result is that of these rules alone.
const HB_CHAIN: usize = 8;

/// Points that ran one after the other on one thread.
struct Group {
    points: Vec<Result<Point, JobError>>,
    /// The solution of its first point (`.hb`), and the last one there is.
    first: Option<engine::Warm>,
    last: Option<engine::Warm>,
}

/// A point and its solution.
type Solved = (Result<Point, JobError>, Option<engine::Warm>);

/// The points `ids` in order, each [`Chain::linked`] one from the last solution before it (`last`:
/// the one before `ids`), up to the first that fails. `begun`: the first one, done already.
fn run_group(
    chain: Option<Chain>,
    ids: std::ops::Range<usize>,
    mut last: Option<engine::Warm>,
    mut begun: Option<Solved>,
    simulate: &dyn Fn(usize, Option<engine::Warm>) -> Solved,
) -> Group {
    let mut points = Vec::with_capacity(ids.len());
    let mut first = None;
    for i in ids.clone() {
        let linked = chain.is_some_and(|c| c.linked(i));
        let start = last.clone().filter(|_| linked);
        let (r, end) = begun.take().unwrap_or_else(|| simulate(i, start));
        if i == ids.start && chain == Some(Chain::Hb) {
            first.clone_from(&end);
        }
        last = end.or(last.filter(|_| linked));
        let stop = r.is_err();
        points.push(r);
        if stop {
            break;
        }
    }
    Group {
        points,
        first,
        last,
    }
}

/// Joins the groups of a stepped `.hb` run in order, by the rule of [`HB_CHAIN`].
#[derive(Default)]
struct Joints {
    /// The last solution before the next group.
    before: Option<engine::Warm>,
    /// The deck has its notice.
    told: bool,
}

impl Joints {
    /// The group `ids` as it stays. `lease`: memory for the points that run here.
    fn join<L>(
        &mut self,
        ids: std::ops::Range<usize>,
        mut g: Group,
        simulate: &dyn Fn(usize, Option<engine::Warm>) -> Solved,
        lease: impl FnOnce() -> L,
    ) -> Group {
        if let Some(start) = self.before.take()
            && g.points.iter().all(Result::is_ok)
        {
            let _lease = lease();
            let (mut r, end) = simulate(ids.start, Some(start.clone()));
            let other = match (&end, &g.first) {
                (Some(on), Some(cold)) => !on.same_hb(cold),
                (on, cold) => on.is_some() && cold.is_none(),
            };
            if let (Ok(p), true) = (&mut r, other) {
                let w = format!(
                    "NOTICE: .hb: the circuit has more than one solution at {}: the sweep \
                     goes on with the one that follows from the step before; the operating \
                     point leads to another one (that step alone, or .nodeset)",
                    fs_out::log::step_line(&p.out.values)
                );
                if !std::mem::replace(&mut self.told, true) {
                    p.notes.push(w.clone());
                    p.out.messages.push(w);
                }
                g = run_group(Some(Chain::Hb), ids, None, Some((r, end)), simulate);
            }
            if g.last.is_none() {
                g.last = Some(start);
            }
        }
        self.before = g.last.take();
        g
    }
}

/// Consecutive points of which each starts from the solution of the one before; the first of
/// every group starts cold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chain {
    /// One `.dc temp` sweep of so many points: they run in order and become one plot.
    DcTemp(usize),
    /// A stepped `.hb` run: groups of [`HB_CHAIN`], compared at their ends.
    Hb,
}

impl Chain {
    /// The chain of a deck with `n` points, `c` being the first.
    pub(crate) fn of(c: &Circuit, n: usize) -> Option<Chain> {
        match c.analyses.first() {
            Some(Analysis::Hb { .. }) => (n > 1).then_some(Chain::Hb),
            _ => dc_temp_points(c).map(Chain::DcTemp),
        }
    }
    /// The points that run one after the other on one thread, and are a [`Group`].
    fn unit(chain: Option<Chain>) -> usize {
        if chain == Some(Chain::Hb) {
            HB_CHAIN
        } else {
            1
        }
    }
    /// Does point `i` start from the one before?
    fn linked(self, i: usize) -> bool {
        let g = match self {
            Chain::DcTemp(g) => g,
            Chain::Hb => HB_CHAIN,
        };
        !i.is_multiple_of(g)
    }
    /// The points that become one plot ([`join_dc_temp`]).
    fn joined(self) -> Option<usize> {
        match self {
            Chain::DcTemp(g) => Some(g),
            Chain::Hb => None,
        }
    }
}

/// The points of `.dc temp` sweeps as sweeps: every `g`
/// consecutive points (one row each, at their temperature) become one point whose rows are
/// theirs in order; its swept values lose the temperature (the innermost level, last in
/// `values`), so only outer levels step the run; the run messages are the points' in order.
/// `.meas` then sees one DC plot per outer point (its `temp` parameter stays the first
/// point's). `steps.len()` is a multiple of `g` (the front end's cartesian product).
pub(crate) fn join_dc_temp(steps: Vec<StepOutput>, g: usize) -> Result<Vec<StepOutput>, JobError> {
    let g = g.max(1);
    let mut out = Vec::with_capacity(steps.len().div_ceil(g));
    let mut it = steps.into_iter().peekable();
    while it.peek().is_some() {
        let mut group: Vec<StepOutput> = it.by_ref().take(g).collect();
        // (every temperature can have the file of a `.savebias` card)
        let files = (group.iter_mut())
            .flat_map(|s| std::mem::take(&mut s.files))
            .collect();
        let mut rows = RowStore::default();
        let mut begun = false;
        let mut messages = Vec::new();
        for s in &group {
            messages.extend(s.messages.iter().cloned());
            let Some(r) = s.data.first().and_then(|d| d.rows.as_ref()) else {
                return Err(JobError::Io(
                    "a .dc temp point without its row (internal)".into(),
                ));
            };
            if !begun {
                rows.begin("dc", r.columns());
                begun = true;
            }
            // (the temperature can move the devices, and with them the order of the columns)
            let turned = (r.columns() != rows.columns())
                .then(|| r.in_order(rows.columns()))
                .transpose()
                .map_err(JobError::Io)?;
            let r = turned.as_ref().unwrap_or(r);
            let scale = r.scale();
            let mut k = 0;
            r.for_each_row(|row| {
                rows.row(scale[k], &row.to_f64());
                k += 1;
            })
            .map_err(JobError::Io)?;
        }
        rows.end();
        let mut base = group.into_iter().next().unwrap_or_default();
        if base.values.last().is_some_and(|(n, _)| n == "temp") {
            base.values.pop();
        }
        base.messages = messages;
        base.files = files;
        if let Some(d) = base.data.first_mut() {
            d.rows = Some(rows);
        }
        out.push(base);
    }
    Ok(out)
}

/// The engine counters of `.dc temp` points summed per sweep ([`join_dc_temp`]; a counter
/// missing in a point counts 0).
fn join_dc_temp_counters(points: Vec<(Counters, String)>, g: usize) -> Vec<(Counters, String)> {
    let g = g.max(1);
    points
        .chunks(g)
        .map(|ch| {
            let mut sum: Counters = Vec::new();
            for (c, _) in ch {
                for &(k, v) in c {
                    match sum.iter_mut().find(|(n, _)| *n == k) {
                        Some(e) => e.1 = e.1.saturating_add(v),
                        None => sum.push((k, v)),
                    }
                }
            }
            let summary = ch.first().map(|p| p.1.clone()).unwrap_or_default();
            (
                sum,
                format!("{summary} (+{} .dc temp points)", ch.len() - 1),
            )
        })
        .collect()
}

/// [`simulate_point_as`] with a warm start: `start` is the solution of the point before in its
/// [`Chain`].
pub(crate) fn simulate_point_warm(
    c: &std::sync::Arc<Circuit>,
    o: &Opts,
    ctl: Control<'_>,
    plan: OutputPlan<'_>,
    caches: &engine::Caches,
    feed: Option<(&StreamFeed, usize)>,
    start: Option<engine::Warm>,
) -> Result<Point, JobError> {
    let mut out = point_base(c);
    let first = check_analyses(c)?;
    let (kind, _) = analysis_kind(first);
    let mut w = RowStore::default();
    if let Some((f, i)) = feed {
        let (job, meta, values, stepped) = (
            std::sync::Arc::clone(&f.job),
            analysis_meta(c, first),
            c.step.values.clone(),
            f.stepped,
        );
        let begin: fs_out::fsrs::BeginFn = Box::new(move |cols, cx| {
            fs_out::post::stream_begin(&job, &meta, cols, cx, &values, stepped, i == 0)
        });
        let tap = fs_out::fsrs::PointTap::new(std::sync::Arc::clone(&f.hub), i);
        w.set_tap(fs_out::fsrs::StoreTap::new(tap, begin), f.keep);
    }
    let stream_hub = feed.map(|(f, _)| std::sync::Arc::clone(&f.hub));
    // the core checks the stop at every Newton iteration (OP, before tstart, between rows)
    let stop = || {
        // (the tests of the Rust API)
        #[cfg(test)]
        assert!(!c.title.contains("panic here"), "a test panics here");
        ctl.count();
        if let Some(s) = ctl.stop() {
            // caught by `guarded` around the engine call
            resume_unwind(Box::new(s));
        }
    };
    let hook: Option<&dyn Fn()> = if ctl.is_active() { Some(&stop) } else { None };
    // A streamed point's rows reach the raw through the tap as they come; the
    // rows it also keeps are read once, at the end, by `.meas`/`.four`/`.fra` (or the one `.op`
    // row), so they spill past the smaller `TAP_KEEP_MEM` instead (same spill file, same bytes)
    let tap_keep = feed.is_some_and(|(f, _)| f.keep);
    let bound = rows_bound(o.rows_mem, tap_keep);
    let spill = |w: &mut RowStore, bound: Option<u64>| {
        if let Some(m) = bound {
            let dir = o.spill_dir.clone().unwrap_or_else(|| PathBuf::from("."));
            w.set_spill(&dir, usize::try_from(m).unwrap_or(usize::MAX));
        }
    };
    spill(&mut w, bound);
    // A transient whose rows outgrew the memory bound says so on stderr (never silent)
    let mut spill_note = None;
    // The output blend's alternation watch (streamed modified trap only; its
    // counters reach `--stats` only, so it runs only then)
    w.set_alt_counters(o.stats);
    let mut blend_alt = None;
    let mut waves = Vec::new();
    let run = match first {
        Analysis::Tran { tstart, .. } => {
            let t0 = c.tran_start.as_ref().map_or(0.0, |s| s.time);
            // read once, at the end, by `.meas`: the smaller bound, like a tap's kept rows
            let plain = plan.meas_plain.then(|| {
                let mut p = RowStore::default();
                spill(&mut p, rows_bound(o.rows_mem, true));
                p
            });
            let mut sink = FromTstart {
                inner: &mut w,
                columns: Vec::new(),
                tstart: t0 + tstart,
                breakpoint_rows: Vec::new(),
                meta: None,
                ctl,
                rows: 0,
                out: plan,
                circuit: c,
                configured: false,
                stream: stream_hub,
                plain,
                waves: crate::outfiles::taps(c),
            };
            let r = in_time(ctl, || {
                stoppable(c, ctl, || {
                    engine::run_tran(c, o.mode, o.spec, o.stats, &mut sink, hook, caches)
                })
            })?;
            let breakpoint_rows = std::mem::take(&mut sink.breakpoint_rows);
            // the core's metadata when it sent it (it always does), else the IR rule
            let vs = sink.vsource_nodes();
            let mut meas_rows = sink.plain.take();
            waves = std::mem::take(&mut sink.waves);
            if let Some(p) = &mut meas_rows {
                p.finish();
                spill_failed(p)?;
            }
            spill_failed(&w)?;
            spill_note = spill_notice(&w, o, tap_keep);
            blend_alt = w.blend_alt();
            let from = (r.as_ref().ok()).and_then(|r| r.steady.as_ref()?.0);
            out.data.push(AnalysisData {
                kind,
                rows: Some(std::mem::take(&mut w)),
                meas_rows,
                tstart: from.unwrap_or(t0 + tstart),
                vsource_nodes: vs,
                breakpoint_rows,
                ..AnalysisData::default()
            });
            r
        }
        Analysis::Dc { .. } if dc_temp_sweep(c).is_some() => {
            // one point of a `.dc temp` sweep: an `.op` (warm-started from the previous point)
            // whose row goes to the sweep at this point's temperature
            let mut op_rows = RowStore::default();
            let start = match start {
                Some(engine::Warm::Op(x)) => Some(x),
                _ => None,
            };
            let r = in_time(ctl, || {
                engine::run_op(c, o.mode, o.spec, &mut op_rows, hook, caches, (start, true))
            })?;
            spill_failed(&op_rows)?;
            let mut rows = std::mem::take(&mut w);
            rows.begin("dc", op_rows.columns());
            op_rows
                .for_each_row(|row| rows.row(c.temp, &row.to_f64()))
                .map_err(JobError::Io)?;
            rows.end();
            spill_failed(&rows)?;
            let (axis_log, axis_linear, reverse, axis) = sweep_axis(c, first);
            out.data.push(AnalysisData {
                kind,
                rows: Some(rows),
                axis,
                axis_log,
                axis_linear,
                reverse,
                ..AnalysisData::default()
            });
            r
        }
        Analysis::Ac { .. }
        | Analysis::Dc { .. }
        | Analysis::Tf { .. }
        | Analysis::Noise { .. }
        | Analysis::Hb { .. } => {
            let what = match kind {
                AnalysisKind::Ac => engine::Small::Ac,
                AnalysisKind::Dc => engine::Small::Dc,
                AnalysisKind::Noise => engine::Small::Noise,
                AnalysisKind::Hb => engine::Small::Hb,
                _ => engine::Small::Tf,
            };
            // a stepped `.hb` run: from the point before, and a failed point does not end it
            let hb =
                (kind == AnalysisKind::Hb && !c.step.values.is_empty()).then_some(match start {
                    Some(engine::Warm::Hb(s)) => Some(*s),
                    _ => None,
                });
            let r = in_time(ctl, || {
                let mut filled;
                let sink: &mut dyn RowSink = match ctl.noise {
                    Some(all) if kind == AnalysisKind::Noise => {
                        filled = crate::noisecols::Filled::new(&mut w, all);
                        &mut filled
                    }
                    _ => &mut w,
                };
                engine::run_small(c, what, o.mode, o.spec, sink, hook, caches, hb)
            })?;
            spill_failed(&w)?;
            let (axis_log, axis_linear, reverse, axis) = sweep_axis(c, first);
            let (raw_extra, var_types) = noise_header(c, first);
            out.data.push(AnalysisData {
                kind,
                rows: Some(std::mem::take(&mut w)),
                axis,
                axis_log,
                axis_linear,
                reverse,
                raw_extra,
                var_types,
                ..AnalysisData::default()
            });
            let lines = out.data[0].rows.as_ref().expect("stored just now");
            // an oscillator: over the period that was found
            let own = (kind == AnalysisKind::Hb).then(|| lines.scale().get(1).copied());
            if let (Ok(_), Some(Ok((time, steps)))) = (&r, first.hb_found(own.flatten()).hb_wave())
            {
                let waves = guarded("the .hb waveform (fs-out)", || {
                    fs_out::hb::wave(lines, time, steps, plan.smooth)
                })?;
                out.data.push(AnalysisData {
                    kind: AnalysisKind::Tran,
                    rows: Some(waves.map_err(JobError::Io)?),
                    ..AnalysisData::default()
                });
            }
            r
        }
        _ => {
            let r = in_time(ctl, || {
                engine::run_op(c, o.mode, o.spec, &mut w, hook, caches, (None, false))
            })?;
            spill_failed(&w)?;
            out.data.push(AnalysisData {
                kind: AnalysisKind::Op,
                rows: Some(std::mem::take(&mut w)),
                ..AnalysisData::default()
            });
            r
        }
    };
    let run = run.map_err(core_err)?;
    // an oscillator (`osc=`): the frequency that was found, for `.meas hb` too
    let own_tone = (out.data.first().filter(|d| d.kind == AnalysisKind::Hb))
        .and_then(|d| d.rows.as_ref()?.scale().get(1).copied());
    if let (Analysis::Hb { osc: Some(_), .. }, Some(f)) = (first, own_tone) {
        (out.env.params).push(("oscfreq".into(), ParamDef::Value(f)));
    }
    if !c.parts.is_empty() {
        let (parts, without, unknown) = fs_core::parts(c);
        out.parts = Some(fs_out::parts::PartsJob {
            parts,
            without,
            unknown,
            period: first.hb_found(own_tone).hb_period(),
            settled: run.steady.as_ref().is_some_and(|s| s.0.is_some()),
        });
    }
    // the point completed: its last rows (the one the streamed smoothing held) go out and the
    // next point in step order streams
    if let Some(r) = out.data.first_mut().and_then(|d| d.rows.as_mut()) {
        r.finish();
        if let Some(t) = r.take_tap() {
            t.finish();
        }
    }
    // Each point's `.fra` analysis at its end, on its own rows (a separate run's result)
    guarded("the .fra analysis (fs-out)", || {
        fs_out::post::analyze_fra(&mut out, plan.smooth, plan.fra_only)
    })?
    .map_err(JobError::Io)?;
    let mut notes: Vec<String> = spill_note.into_iter().collect();
    let unsolved = run.hb_failed.is_some();
    if let Some(why) = run.hb_failed {
        let w = format!(
            "WARNING: .hb: no solution at {}, all its values are NaN: {why}",
            fs_out::log::step_line(&c.step.values)
        );
        notes.push(w.clone());
        out.messages.push(w);
    }
    if matches!(first, Analysis::Ac { .. }) {
        out.messages.extend(c.nets.iter().map(net_line));
    }
    if let Some(n) = c.hb_net() {
        out.messages.push(crate::snp::large_line(c, n));
    }
    out.messages.extend(run.hb_lines);
    if let (Analysis::Ac { .. }, Some(d)) = (first, out.data.first()) {
        let lines = loopgain_lines(c, d)?;
        notes.extend(lines.iter().filter(|l| l.starts_with("WARNING")).cloned());
        out.messages.extend(lines);
    }
    // Block LU path (selection or FASTSPICE_LU_BLOCK): never silent
    if let Some(w) = run.lu_notice {
        notes.push(w.clone());
        out.messages.push(w);
    }
    out.messages.extend(run.op_message);
    out.messages.extend(run.point_messages);
    // A skipped transient OP is never silent: on stderr, and in the log
    // right after LTspice's own "Trouble finding operating point....skipping" line, with the
    // OP's failure (that line alone does not say why, and LTspice prints it only where its own
    // OP failed)
    if let Some(w) = run.op_skipped {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // `.tran ... steady`: where the run ended and why, in the log and on stderr
    for m in run.steady.map_or_else(Vec::new, |(_, m)| m) {
        notes.push(m.clone());
        out.messages.push(m);
    }
    // every Def Con interval, as LTspice (was the first 16): the kept ones are bounded
    // by G6_NOTICE_KEEP = 2^20 (16 MiB of intervals); a run with more says so (an interval
    // still open when a run fails is counted but never closed, so it is not "unlisted")
    for &(a, b) in &run.defcon_all {
        out.messages.push(fs_out::log::defcon_line(a, b));
    }
    let unlisted = run.defcon_count.saturating_sub(run.defcon_all.len() as u64);
    if run.defcon_all.len() >= fs_spec::guards::G6_NOTICE_KEEP && unlisted > 0 {
        out.messages.push(format!(
            "NOTICE: {unlisted} further Heightened Def Con interval(s) not listed (the log keeps \
             the first {} of {})",
            run.defcon_all.len(),
            run.defcon_count
        ));
    }
    // G6 Def Con notice: built after `.meas` by the output stage
    out.defcon = run.defcon_all;
    out.defcon_count = run.defcon_count;
    out.defcon_final = run.final_time;
    out.sw_jumps = run.sw_jumps;
    out.sw_free = run.sw_free;
    out.sw_flips = run.sw_flips;
    out.sw_hj = run.sw_hj;
    out.sw_capflips = run.sw_capflips;
    out.saved = run.hb_saved;
    let (files, missing) = crate::outfiles::bias(c, &run.bias);
    out.files = files;
    let (files, cut) = crate::outfiles::waves(c, waves);
    out.files.extend(files);
    for w in missing.into_iter().chain(cut) {
        notes.push(w.clone());
        out.messages.push(w);
    }
    if let Some(s) = c.tran_save.as_ref().filter(|s| s.file) {
        // (with `then=` the state all points start from, which has no `.step` values)
        let (state, step) = match s.at {
            Some(0.0) => (&c.tran_start, &[][..]),
            _ => (&run.state, &c.step.values[..]),
        };
        out.saved = state.as_ref().map_or(String::new(), |s| s.block(step));
    }
    out.hb_doubt = run.warnings.iter().any(|w| w.starts_with("WARNING: .hb: "));
    // G12: never silent: in the log and on stderr
    if let Some(w) = run.implausible {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // G17: an inaccurate linear solve that refinement could not resolve
    if let Some(w) = run.inaccurate {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // G2 exhaustion notice (G2): an unguarded jump is never silent
    if let Some(w) = run.unguarded {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // OP last resort: an OP found only with frozen A-device decisions
    if let Some(w) = run.op_freeze {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // round-off jump notice (G12): a node jump at a round-off-scale step
    if let Some(w) = run.roundoff_jump {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // Alternations the output blend hides are counted in stats.json only
    // (no WARNING: on the public decks they are mostly ordinary capacitive trap ringing)
    let mut counters = run.counters;
    if let Some(a) = blend_alt {
        counters.push(("blend_alt_rows", a.rows));
        counters.push(("blend_alt_run_max", u64::from(a.run_max)));
        counters.push(("blend_alt_sustained", a.sustained));
    }
    // adev:isrc:schmitt-hiz:unverified (audit): counted in stats.json and
    // named in the log and on stderr below; result-neutral (no counter when there is none)
    let hiz = adev_hiz_hits(c);
    if !hiz.is_empty() {
        counters.push(("adev_isrc_hiz_notices", hiz.len() as u64));
    }
    // G6: much simulated time without error control is never silent either
    if let Some(w) = run.uncontrolled {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // G6: a long LTE-limited fine-step ring that finished is logged (slow, not failed)
    if let Some(w) = run.ring {
        out.messages.push(w);
    }
    // G14: a slower AC/noise solve for lack of budget is never silent
    if let Some(w) = run.tape_over {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // G13: held convergences are logged; a saturated one also warns on stderr
    if let Some(w) = run.creep {
        if w.starts_with("WARNING") {
            notes.push(w.clone());
        }
        out.messages.push(w);
    }
    // (op.rs 10.): an OP found by the pseudo-capacitance method is never silent
    if let Some(w) = run.op_pcap {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // A point a nonlinear source does not agree with is never silent (log and stderr)
    if let Some(w) = run.fn_unmet {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // On stderr once per run (`notices::one_beyond`)
    out.messages.extend(run.op_beyond);
    // An operating point with a node that rounding decides is never silent
    if let Some(w) = run.op_loose {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // G15: an accepted device-test stall is never silent (log and stderr)
    if let Some(w) = run.stall {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // G6 breakpoint sliver: a breakpoint counted as reached by a raise is never silent
    if let Some(w) = run.bk_sliver {
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // G6 crawl (warn only): stderr had it live; the log gets it here
    if let Some(w) = run.crawl {
        out.messages.push(w);
    }
    // G-OPPIN: an .ic OP that a tiny current holds at a one-sided clamp is
    // never silent (log and stderr; result-neutral)
    if !run.oppin.is_empty() {
        let w = oppin_notice(c, &run.oppin);
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    if !hiz.is_empty() {
        let w = adev_hiz_notice(&hiz);
        crate::notices::eprint(&w);
        out.messages.push(w);
    }
    // G16 (warn only): rate-limited notices and the total, in the log and on stderr
    for w in run.jump {
        notes.push(w.clone());
        out.messages.push(w);
    }
    // device diagnostics (chatter, holds, device guards): logged once per run, never silent
    let device = device_groups(c, &run.device);
    Ok(Point {
        out,
        counters,
        summary: run.summary,
        ahead: run.ahead,
        state: run.state,
        period: run.period,
        warnings: run.warnings,
        notes,
        lu_peak: run.lu_peak,
        device,
        end: run.end,
        unsolved,
    })
}

/// The log line of a network-parameter request: what each port number means, and the
/// reference impedances, which the `.raw` has no place for (`analyze sparam` reads them here).
fn net_line(n: &fs_ir::NetSpec) -> String {
    let ports: Vec<String> = (n.ports.iter().enumerate())
        .map(|(i, p)| format!("{} {} {}", i + 1, p.name, p.z0))
        .collect();
    let s = if ports.len() == 1 { "" } else { "s" };
    format!(
        ".net {}: {} port{s}: {} ohm",
        n.source,
        ports.len(),
        ports.join(", ")
    )
}

/// One log line per `.loopgain` probe of a point, in the style of LTspice's `.fra`
/// line; the numbers are those of `fastspice analyze stability` on the column.
fn loopgain_lines(c: &Circuit, d: &AnalysisData) -> Result<Vec<String>, JobError> {
    let Some(rows) = d.rows.as_ref().filter(|_| !c.loopgains.is_empty()) else {
        return Ok(Vec::new());
    };
    let at: Vec<usize> = (c.loopgains.iter())
        .filter_map(|l| rows.columns().iter().position(|n| *n == l.column))
        .collect();
    if at.len() != c.loopgains.len() {
        return Err(JobError::Io("a .loopgain column is missing".into()));
    }
    let re_im: Vec<usize> = at.iter().flat_map(|&k| [2 * k, 2 * k + 1]).collect();
    let v = rows.columns_mapped(&re_im, |x| x).map_err(JobError::Io)?;
    let o = fs_analysis::stability::StabilityOptions::default();
    let lines = c
        .loopgains
        .iter()
        .zip(v.chunks_exact(2))
        .flat_map(|(l, z)| {
            let run = fs_analysis::stability::AcRun {
                f: rows.scale().to_vec(),
                num: z[0].iter().zip(&z[1]).map(|(&r, &i)| [r, i]).collect(),
                trace: Some(l.column.clone()),
                ..Default::default()
            };
            let set = fs_analysis::stability::AcSet {
                runs: vec![run],
                ..Default::default()
            };
            let name = l
                .column
                .trim_start_matches("loopgain(")
                .trim_end_matches(')');
            let rep = fs_analysis::stability::analyze(&set, &o);
            let r = &rep.runs[0];
            let mut lines = vec![loopgain_line(name, r)];
            // A sweep too coarse for the margins is never silent
            let open = r
                .loop_
                .iter()
                .flat_map(|l| [&l.pm_open, &l.gm_open])
                .flatten();
            // and a loop with gain margins of both signs
            let more =
                |n: &&String| n.starts_with("few points") || n.contains("conditionally stable");
            let more = r.notices.iter().filter(more);
            lines.extend((open.chain(more)).map(|m| format!("WARNING: loop gain {name}: {m}")));
            lines
        });
    Ok(lines.collect())
}

fn loopgain_line(name: &str, r: &fs_analysis::stability::RunStability) -> String {
    let hz = fs_out::fra::freq_text;
    let head = format!("Loop gain {name}:");
    let Some(l) = &r.loop_ else {
        let why = r.error.as_deref().unwrap_or("no result");
        return format!("{head} no margins: {why}");
    };
    if l.pm_open.is_some() {
        return format!("{head} Phase Margin not decided: the sweep is too coarse.");
    }
    let (Some(f), Some(pm)) = (l.crossover_freq(), l.phase_margin()) else {
        return format!("{head} Phase margin not found: {}", l.no_crossover());
    };
    let of = match l.gain_crossings.len() {
        1 => String::new(),
        n => format!(" (the smallest of {n} crossovers)"),
    };
    let gm = match (l.gain_margin(), l.phase_crossover_freq()) {
        (Some(g), Some(f)) => format!("Gain Margin = {g:.1} dB at {}.", hz(f)),
        _ if l.gm_open.is_some() => "Gain Margin not decided: the sweep is too coarse.".into(),
        _ => "Gain Margin not found (phase does not cross -180 degrees).".into(),
    };
    format!(
        "{head} F(0dB) = {}, Phase Margin = {pm:.1} degrees{of}, {gm}",
        hz(f)
    )
}

/// The non-zero device diagnostics of one point, one group per (key, message) in first-seen
/// order.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DeviceGroup {
    pub key: &'static str,
    pub message: &'static str,
    /// Summed count (saturating).
    pub count: u64,
    /// Instance names (lowercase), each once, in first-seen order.
    pub names: Vec<String>,
}

/// Group the non-zero device diagnostics of one point by (key, message).
/// The G-OPPIN NOTICE line: the engaged one-sided clamps at the transient
/// OP, by name and current (at most `OPPIN_NAMES` named, then the count of the rest).
/// Notice `adev:isrc:schmitt-hiz:unverified` (audit)
/// the SCHMITT A-devices with the Isrc/Isink current-source stage and Rout >= 1 GOhm (a
/// current-source output, e.g. a fault timer) in a scope (the top level or one subcircuit
/// instance) that holds other A-devices, by LTspice instance name. The stage matches LTspice
/// 17.2.4 in isolation (fixture isrc_iv; a timer probe), but 5 corpus vendor models of
/// this shape miss LTspice (up to 31 % on a .meas) while 5 others match: until finds the
/// cause, such a run is never silent. Static and result-neutral (log, stderr, stats counter).
fn adev_hiz_hits(c: &Circuit) -> Vec<String> {
    use fs_dev::params::{get, num};
    const HIZ_ROUT: f64 = 1e9;
    let scope = |n: &str| {
        n.rsplit_once('.')
            .map_or(String::new(), |(p, _)| p.to_string())
    };
    let adevs = || (c.instances.iter()).filter(|i| i.kind == InstKind::LtADevice);
    let mut per_scope = HashMap::<String, usize>::new();
    for i in adevs() {
        *per_scope.entry(scope(i.name.as_str())).or_default() += 1;
    }
    adevs()
        .filter(|i| {
            let schmitt = matches!(get(&i.params, "type"),
                Some(fs_ir::Value::Str(t)) if t.eq_ignore_ascii_case("schmitt"));
            let stage = get(&i.params, "isrc").is_some() || get(&i.params, "isink").is_some();
            let hiz = num(&i.params, "rout").is_some_and(|r| r >= HIZ_ROUT);
            schmitt && stage && hiz && per_scope.get(&scope(i.name.as_str())).copied() > Some(1)
        })
        .map(|i| i.name.to_lowercase())
        .collect()
}

/// The run-level notes (log option lines and stderr, once per run): the removed fast mode. (The
/// notice on missing A-device pin-current columns is gone: they are written)
fn run_notes(c: &Circuit) -> Vec<String> {
    fast_mode_note(c).into_iter().collect()
}

/// The `adev_hiz_hits` notice line (the first few names, then the count).
fn adev_hiz_notice(hits: &[String]) -> String {
    const HIZ_NAMES: usize = 4;
    let more = hits.len().saturating_sub(HIZ_NAMES);
    let names = hits[..hits.len().min(HIZ_NAMES)].join(", ");
    let tail = if more > 0 {
        format!(" (+{more} more)")
    } else {
        String::new()
    };
    // The vendor models that differ
    format!(
        "NOTICE: adev:isrc:schmitt-hiz:unverified: {names}{tail}: SCHMITT with Isrc/Isink and \
         Rout >= 1G next to other A-devices; the stage matches LTspice alone, but some vendor \
         models of this shape do not: verify the result"
    )
}

fn oppin_notice(c: &Circuit, hits: &[(u32, f64)]) -> String {
    const OPPIN_NAMES: usize = 4;
    let mut names: Vec<String> = hits
        .iter()
        .take(OPPIN_NAMES)
        .map(|&(i, a)| {
            let n = c
                .instances
                .get(i as usize)
                .map_or_else(|| format!("#{i}"), |x| x.name.to_lowercase());
            format!("{n} ({a:.3e} A)")
        })
        .collect();
    if hits.len() > OPPIN_NAMES {
        names.push(format!("and {} more", hits.len() - OPPIN_NAMES));
    }
    format!(
        "NOTICE: G-OPPIN: at the transient operating point with .ic constraints, {} one-sided \
         limit() current clamp(s) hold their node by a current of at most {:e} A: {}. This is a \
         DC equilibrium, but LTspice may start such a circuit from another state (e.g. an \
         integrator at its other clamp), so the waveforms can differ from t = 0",
        hits.len(),
        fs_core::G_OPPIN_I,
        names.join(", ")
    )
}

fn device_groups(c: &Circuit, diags: &[fs_dev::api::Diagnostic]) -> Vec<DeviceGroup> {
    let mut groups: Vec<(DeviceGroup, Vec<u32>)> = Vec::new();
    for d in diags.iter().filter(|d| d.count > 0) {
        let i = match groups
            .iter()
            .position(|g| g.0.key == d.key && g.0.message == d.message)
        {
            Some(i) => i,
            None => {
                let g = DeviceGroup {
                    key: d.key,
                    message: d.message,
                    ..DeviceGroup::default()
                };
                groups.push((g, vec![]));
                groups.len() - 1
            }
        };
        let g = &mut groups[i];
        g.0.count = g.0.count.saturating_add(d.count);
        if !g.1.contains(&d.inst) {
            g.1.push(d.inst);
        }
    }
    groups
        .into_iter()
        .map(|(mut g, insts)| {
            g.names = insts
                .iter()
                .map(|&i| {
                    c.instances
                        .get(i as usize)
                        .map_or_else(|| format!("#{i}"), |x| x.name.to_lowercase())
                })
                .collect();
            g
        })
        .collect()
}

/// Log lines of a run's device diagnostics (`.log`): one line per (key, message) over
/// all points in step order, first-seen order, with the summed count and the instances (at most
/// [`DEVICE_NAMES_MAX`] names, then the number of the others); with several points, also the
/// number of points that reported it. Deterministic: points are taken in step order for every
/// `--jobs N`.
fn device_lines(per_point: &[Vec<DeviceGroup>], points: usize) -> Vec<String> {
    // (group summed over the points, its names as a set, number of points that reported it)
    let mut agg: Vec<(DeviceGroup, std::collections::BTreeSet<String>, usize)> = Vec::new();
    for groups in per_point {
        for g in groups {
            let i = match agg
                .iter()
                .position(|a| a.0.key == g.key && a.0.message == g.message)
            {
                Some(i) => i,
                None => {
                    let a = DeviceGroup {
                        key: g.key,
                        message: g.message,
                        ..DeviceGroup::default()
                    };
                    agg.push((a, Default::default(), 0));
                    agg.len() - 1
                }
            };
            let a = &mut agg[i];
            a.0.count = a.0.count.saturating_add(g.count);
            a.2 += 1;
            for n in &g.names {
                if a.1.insert(n.clone()) {
                    a.0.names.push(n.clone());
                }
            }
        }
    }
    agg.into_iter()
        .map(|(g, _, k)| {
            let mut names: Vec<String> = g.names.iter().take(DEVICE_NAMES_MAX).cloned().collect();
            if g.names.len() > DEVICE_NAMES_MAX {
                names.push(format!("and {} more", g.names.len() - DEVICE_NAMES_MAX));
            }
            // A device warning (message `WARNING: ...`) leads its line with WARNING
            let mut l = match g.message.strip_prefix("WARNING: ") {
                Some(m) => format!(
                    "WARNING: device {}: {} ({}) on {}",
                    g.key,
                    g.count,
                    m,
                    names.join(", ")
                ),
                // A device notice (message `NOTICE: ...`) the same way, result-neutral
                None => match g.message.strip_prefix("NOTICE: ") {
                    Some(m) => format!(
                        "NOTICE: device {}: {} ({}) on {}",
                        g.key,
                        g.count,
                        m,
                        names.join(", ")
                    ),
                    None => format!(
                        "device {}: {} ({}) on {}",
                        g.key,
                        g.count,
                        g.message,
                        names.join(", ")
                    ),
                },
            };
            if points > 1 {
                l += &format!("; {k} of {points} step points");
            }
            l
        })
        .collect()
}

/// Put a run's device diagnostic lines into its log: an unstepped run after the point's run
/// messages, a stepped run once before the `.step` blocks (with the deck-level lines), not per
/// point (a BSIM3 deck repeated hundreds of lines per `.step` point).
fn place_device_lines(job: &mut JobSpec, steps: &mut [StepOutput], per_point: &[Vec<DeviceGroup>]) {
    let lines = device_lines(per_point, steps.len());
    // Device warnings are never silent (log and stderr): device notices neither
    for l in lines
        .iter()
        .filter(|l| l.starts_with("WARNING") || l.starts_with("NOTICE"))
    {
        crate::notices::eprint(l);
    }
    match steps {
        [one] => one.messages.extend(lines),
        _ => job.option_lines.extend(lines),
    }
}

/// Instance names listed per device diagnostic line of the log.
const DEVICE_NAMES_MAX: usize = 8;

/// `.options numdgt=N` (LTspice: N > 6 stores the raw file, and so measures, in double).
fn numdgt(c: &Circuit) -> Option<f64> {
    c.options
        .other
        .iter()
        .rev()
        .find(|p| p.key.eq_ignore_ascii_case("numdgt"))
        .and_then(|p| match p.value {
            fs_ir::Value::Num(x) => Some(x),
            _ => None,
        })
}

/// Raw and `.meas` precision: LTspice measures what it stores, float32
/// values unless the deck sets `numdgt > 6`; `--raw-double` / `--meas-f32` / `--meas-double`
/// override.
fn precisions(c: &Circuit, o: &Opts) -> (bool, MeasPrecision) {
    // LTspice switches to double at numdgt >= 7 (probes tests/decks/front/parity/ndg_*).
    let dbl = fs_out::post::numdgt_double(numdgt(c));
    let raw_double = o.raw_double || dbl;
    let meas = o.meas_precision.unwrap_or(if dbl {
        MeasPrecision::Double
    } else {
        MeasPrecision::Float32
    });
    (raw_double, meas)
}

/// Counters summed over the `.step` points (saturating; `*_trace` fingerprints chained,
/// `*_max` maxima merged by maximum), in first-seen order (the totals of `deck.stats.json`).
pub fn sum_counters(per_step: &[Counters]) -> Counters {
    let mut total: Counters = vec![];
    for s in per_step {
        for &(k, x) in s {
            match total.iter_mut().find(|(n, _)| *n == k) {
                // fingerprints chain over the steps (FNV-1a), counters add up
                Some(t) if k.ends_with("_trace") => t.1 = (t.1 ^ x).wrapping_mul(0x100_0000_01b3),
                // maxima (the unchecked-step counters `*_max`) merge by maximum
                Some(t) if k.ends_with("_max") => t.1 = t.1.max(x),
                Some(t) => t.1 = t.1.saturating_add(x),
                None => total.push((k, x)),
            }
        }
    }
    total
}

/// `--mode` name.
pub fn mode_name(m: Mode) -> &'static str {
    match m {
        Mode::Run => "run",
        Mode::Ref => "ref",
        Mode::Check => "check",
    }
}

/// The failing `.step` point of a failed job (partial `stats.json`).
struct FailedStep<'a> {
    step: usize,
    f: &'a Failure,
}

/// A JSON string literal.
fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The `--stats` line of a failed step: the time of its last accepted point and its
/// non-zero counters up to the failure, in counter order. Stderr is a deterministic output, so
/// the counters that depend on the T2 attach time stay in stats.json only (gen_35's G12
/// stop printed `lu_t2_iterations` 191..716 over 8 check-mode runs of one binary).
fn failed_summary(p: &engine::Partial) -> String {
    let mut s = format!("failed at time {}", p.time);
    let mut any = false;
    let shown = |k: &str, v: u64| v != 0 && !engine::TIMING_COUNTERS.contains(&k);
    for (k, v) in p.counters.iter().filter(|(k, v)| shown(k, *v)) {
        s.push_str(&format!(" {k} {v}"));
        any = true;
    }
    if !any {
        s.push_str(" (no counters: the run failed before it started)");
    }
    s
}

/// `<deck>.stats.json` (`--stats`): counters summed over the `.step` points plus one object per
/// point. Hand-written JSON: the values are integers and plain strings. A failed job
/// lists the finished points, then the failing point's counters up to the failure, and
/// `"failed": {"step", "label", "message", "t"}` (`t`: the last accepted time, 0 for an OP
/// failure); the `nsteps` field counts the points listed. The job's walls ([`Walls`]) follow
/// `wall_s`. A deck with front-end warnings gets `"warnings": [...]`, its `.log`'s
/// `WARNING:` lines ([`warning_lines`]); a deck without has no such field.
fn stats_json(
    o: &Opts,
    per_step: &[Counters],
    w: &Walls,
    failed: Option<&FailedStep>,
    warnings: &[String],
) -> String {
    let obj = |v: &[(&'static str, u64)]| {
        v.iter()
            .map(|(k, x)| format!("\"{k}\": {x}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let total = sum_counters(per_step);
    let mode = mode_name(o.mode);
    let steps: Vec<String> = per_step.iter().map(|s| format!("{{{}}}", obj(s))).collect();
    let fail = failed.map_or(String::new(), |fs| {
        format!(
            ", \"failed\": {{\"step\": {}, \"label\": {}, \"message\": {}, \"t\": {:e}}}",
            fs.step,
            json_str(fs.f.label),
            json_str(&fs.f.message),
            fs.f.partial.time
        )
    });
    // an empty counter set (a failure before the run started) leaves no dangling comma
    let total = obj(&total);
    let sep = if total.is_empty() { "" } else { ", " };
    let warn = if warnings.is_empty() {
        String::new()
    } else {
        let w: Vec<String> = warnings.iter().map(|w| json_str(w)).collect();
        format!(", \"warnings\": [{}]", w.join(", "))
    };
    format!(
        "{{\"spec\": \"{}\", \"mode\": \"{mode}\", \"wall_s\": {:.6}, \"load_wall_s\": {:.6}, \
         \"sim_wall_s\": {:.6}, \"meas_wall_s\": {:.6}, \"output_wall_s\": {:.6}, \
         \"nsteps\": {}{sep}{total}, \"steps\": [{}]{fail}{warn}}}\n",
        o.spec.name(),
        w.wall,
        w.load,
        w.sim,
        w.meas,
        w.output,
        per_step.len(),
        steps.join(", ")
    )
}

/// A job's walls in seconds for `<deck>.stats.json` (timing, never compared): `wall`
/// the whole job up to the stats write, `load` reading and elaborating the deck, `sim` the
/// `.step` points' simulation (with their `.meas`/`.four`/`.fra` when each point is measured as
/// it ends, [`point_plan`]), `meas` smoothing and `.meas`/`.four`/`.fra`, `output` the rest
/// (the `.raw` and `.log` writes). A failed job's are `load` and `sim` (the rest 0).
#[derive(Clone, Copy, Debug, Default)]
struct Walls {
    wall: f64,
    load: f64,
    sim: f64,
    meas: f64,
    output: f64,
}

impl Walls {
    /// A job that ended at `wall` after loading for `load` and measuring for `meas`, its
    /// points done at `points` (all seconds from the job start).
    fn new(wall: f64, load: f64, points: f64, meas: f64) -> Walls {
        Walls {
            wall,
            load,
            sim: fs_spec::fmax(points - load, 0.0),
            meas,
            output: fs_spec::fmax(wall - points - meas, 0.0),
        }
    }
}

/// `.options fsmode=fast`: fast mode was removed; the normal engine runs and one
/// notice says so (stderr and log). `fs_core::fsmode` is the one `fsmode` parser; a bad
/// value declines there, so it is not a note here.
fn fast_mode_note(c: &Circuit) -> Option<String> {
    (fs_core::fsmode(c) == Ok(fs_core::FsMode::Fast))
        .then(|| fs_core::FAST_MODE_REMOVED.to_string())
}

fn option_lines(c: &Circuit) -> Vec<String> {
    let g = fs_out::fmt::g6;
    let o = &c.options;
    let mut v = vec![];
    if let Some(x) = o.abstol {
        v.push(format!("abstol = {}", g(x)));
    }
    if let Some(x) = o.reltol {
        v.push(format!("reltol = {}", g(x)));
    }
    if let Some(x) = o.vntol {
        v.push(format!("volttol = {}", g(x)));
    }
    let tran = matches!(c.analyses.first(), Some(Analysis::Tran { .. }));
    if tran
        && !c.meas.is_empty()
        && fs_out::post::uses_modtrap(o.method)
        && !fs_core::meas_smooth(c)
    {
        v.push("fs_meassmooth = 0 (.meas on the unsmoothed values; the .raw is smoothed)".into());
    }
    v
}

/// fs-out's job settings for a deck whose first `.step` point is `c0`.
pub(crate) fn job_spec(c0: &Circuit, o: &Opts) -> JobSpec {
    let (raw_double, meas_precision) = precisions(c0, o);
    let default_analysis = c0
        .analyses
        .first()
        .map_or(AnalysisKind::Tran, |a| analysis_kind(a).0);
    JobSpec {
        title: c0.title.clone(),
        meas: c0.meas.clone(),
        default_analysis,
        method: c0.options.method,
        tnom: c0.options.tnom.unwrap_or(27.0),
        temp: c0.temp,
        raw_double,
        plotwinsize0: c0.options.plotwinsize == Some(0),
        date: ctime_utc(std::time::SystemTime::now()),
        program: program_line(o),
        option_lines: option_lines(c0),
        meas_precision,
        cplx_fmt: c0
            .options
            .other
            .iter()
            .rev()
            .find(|p| p.key.eq_ignore_ascii_case("meascplxfmt"))
            .and_then(|p| match &p.value {
                fs_ir::Value::Str(s) => Some(fs_out::log::CplxFmt::parse(s)),
                _ => None,
            })
            .unwrap_or_default(),
        meas_digits: c0
            .options
            .other
            .iter()
            .rev()
            .find(|p| p.key.eq_ignore_ascii_case("measdgt"))
            .and_then(|p| match &p.value {
                fs_ir::Value::Num(v) => Some(fs_out::log::MeasDigits::from_option(*v)),
                _ => None,
            })
            .unwrap_or_default(),
        raw_stream: None,
    }
}

/// Counts for the final status line.
pub struct Summary {
    pub steps: usize,
    pub meas: usize,
    pub failed: usize,
    /// Points of a `.hb` sweep without a solution (NaN rows): the run is not a success.
    pub unsolved: usize,
    pub log: PathBuf,
    /// Threads the points ran on (1: the serial loop).
    pub threads: usize,
    /// Wall seconds since the run's start: deck loaded, points done, outputs written.
    pub t_load: f64,
    pub t_points: f64,
    pub t_end: f64,
    /// The point workers' report when the points ran on worker processes (`--jobs-report`).
    pub step_workers: Option<crate::steppool::PoolReport>,
}

/// Windows refuses to replace a file another program holds open without write sharing
/// (ERROR_SHARING_VIOLATION 32, ERROR_LOCK_VIOLATION 33), typically the `.raw` plotted in
/// LTspice; say so instead of only "the process cannot access the file".
fn locked_hint(e: &std::io::Error) -> &'static str {
    if cfg!(windows) && matches!(e.raw_os_error(), Some(32 | 33)) {
        " (the file is open in another program, e.g. LTspice's waveform viewer: close it and rerun)"
    } else {
        ""
    }
}

/// The stderr note of a transient whose rows spilled past the memory bound (or whose spill
/// failed, so the rows stayed in memory).
/// `tap_keep`: the store's rows are only kept for the end-of-run readers of a streamed run
/// ([`TAP_KEEP_MEM`]): spilling them is routine, so only a failed spill is reported.
fn spill_notice(w: &RowStore, o: &Opts, tap_keep: bool) -> Option<String> {
    let mib = rows_bound(o.rows_mem, tap_keep).unwrap_or(0) >> 20;
    if let Some(e) = w.spill_error() {
        return Some(format!(
            "rows past the {mib} MiB memory bound could not spill to disk ({e}); they stayed in \
             memory"
        ));
    }
    (!tap_keep && w.spilled_blocks() > 0).then(|| match &o.spill_dir {
        Some(d) if *d == temp_folder() => format!(
            "{} rows: those past the {mib} MiB memory bound were kept in a temporary file in {}",
            w.len(),
            d.display()
        ),
        _ => format!(
            "{} rows: those past the {mib} MiB memory bound (--rows-mem) were kept in a \
             temporary file next to the deck",
            w.len()
        ),
    })
}

/// Where the rows of a library call spill (its deck's folder may be read-only): the system's
/// temporary folder, on Linux without `TMPDIR` `/var/tmp`, as `/tmp` is often memory there.
fn temp_folder() -> PathBuf {
    let disk = Path::new("/var/tmp");
    if cfg!(target_os = "linux") && std::env::var_os("TMPDIR").is_none() && disk.is_dir() {
        return disk.into();
    }
    std::env::temp_dir()
}

/// The bound of a transient's stored rows in memory when `--rows-mem` is not given
/// rows past it spill to a temporary file next to the deck and are read back
/// for the outputs (same output bytes). Before, a run of tens of millions of rows held them
/// all (~185 bytes per row on a ~40-column deck: 2.3 GB at 12.6M rows) and grew until a
/// memory limit or the OS killed it without a reason.
pub const DEFAULT_ROWS_MEM: u64 = 1024 << 20;

/// The memory bound of the rows a streamed run keeps only for its end-of-run readers (`.meas`,
/// `.four`, `.fra`), when it is below `--rows-mem`: past it they spill to the
/// same temporary file as above and are read back once (same output bytes). 512 MiB, not the
/// first 32 MiB (measured on M4): spilling the ~300 MB kept by a Tier-L deck
/// (an external deck; it crosses 256 MiB, not 384 MiB) cost it 2.4 % M4 wall; at 512 MiB no
/// Tier-L deck spills, and runs keeping more still save up to half of `DEFAULT_ROWS_MEM`.
pub const TAP_KEEP_MEM: u64 = 512 << 20;

/// The in-memory bound of a store's rows: `--rows-mem` (no bound: none), at most
/// [`TAP_KEEP_MEM`] for a streamed store that keeps its rows only for the end-of-run readers.
fn rows_bound(rows_mem: Option<u64>, tap_keep: bool) -> Option<u64> {
    rows_mem.map(|m| if tap_keep { m.min(TAP_KEEP_MEM) } else { m })
}

/// `o` with `--rows-mem`'s spill directory: next to the deck (where its outputs go), and
/// [`DEFAULT_ROWS_MEM`] when no bound was given.
pub(crate) fn with_spill_dir(deck: &Path, o: &Opts) -> Opts {
    let mut o = o.clone();
    o.rows_mem.get_or_insert(DEFAULT_ROWS_MEM);
    // `--rows-mem`: rows spill next to the deck (where its outputs go; a `--hosts` worker run:
    // its output directory)
    if o.rows_mem.is_some() && o.spill_dir.is_none() {
        let dir = match &o.remote {
            Some(r) => r.out_dir.clone(),
            None => deck
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or(Path::new("."))
                .to_path_buf(),
        };
        o.spill_dir = Some(dir);
    }
    o
}

/// `fastspice -b deck.net` (serial, messages on stderr).
pub fn run_batch(deck: &Path, o: &Opts) -> Result<Summary, JobError> {
    let budget = MemBudget::new(DEFAULT_JOBS_MEM);
    let jobs = StepJobs {
        threads: 1,
        budget: &budget,
        deck_lease: false,
        admit: None,
        procs: None,
        replay: false,
    };
    run_batch_with(deck, o, &jobs, &mut std::io::stderr())
}

/// Default `--jobs-mem`: the working-memory budget of the jobs in
/// flight, 8 GiB.
pub const DEFAULT_JOBS_MEM: u64 = 8 << 30;

/// How [`run_batch_with`] runs the `.step` points of a deck (`--jobs`).
#[derive(Debug)]
pub struct StepJobs<'a> {
    /// Threads for the points (1: the serial loop, the default).
    pub threads: usize,
    /// Working-memory budget of the points (or decks) in flight.
    pub budget: &'a MemBudget,
    /// The deck is one of a batch running in parallel: its points run serially and it holds
    /// one point's estimate of `budget` while it simulates.
    pub deck_lease: bool,
    /// Called with the bytes of the deck's lease before each acquire (a worker process of a
    /// batch asks its parent for admission here, `pool`); `None` everywhere else.
    pub admit: Option<fn(u64)>,
    /// Run parallel points on worker processes of this transport (`steppool`) instead of
    /// threads; `None`: threads.
    pub procs: Option<&'a dyn crate::steppool::Transport>,
    /// `--step-merge` (`steppool::step_only_main`): the points are not simulated but read from
    /// their `--step-only` result files, in step order; the outputs are the serial run's.
    pub replay: bool,
}

/// [`run_outputs`], then the Touchstone files of `--snp` (made from the finished `.raw`).
pub fn run_batch_with(
    deck: &Path,
    o: &Opts,
    jobs: &StepJobs<'_>,
    err: &mut dyn Write,
) -> Result<Summary, JobError> {
    // a multi-machine worker returns the `.raw`; the coordinator makes the files
    let Some(format) = o.snp.filter(|_| o.remote.is_none()) else {
        return run_outputs(deck, o, jobs, err);
    };
    check_outputs(deck, o)?;
    let own = [deck.to_path_buf()];
    check_inputs(&[deck], o, &crate::snp::targets(&own))?;
    crate::snp::clear(deck)?;
    let s = run_outputs(deck, o, jobs, err)?;
    crate::snp::export(deck, o, format, err)?;
    Ok(s)
}

/// [`run_batch`] with `.step` points on `jobs.threads` threads; stderr messages go to `err`
/// in the serial order. Outputs are those of the serial run for every thread count: the points
/// are taken in step order (`par::ordered`), the first failing point in step order ends the run
/// as in the serial loop.
fn run_outputs(
    deck: &Path,
    o: &Opts,
    jobs: &StepJobs<'_>,
    err: &mut dyn Write,
) -> Result<Summary, JobError> {
    // No output may be the deck; checked before anything is opened or removed
    check_outputs(deck, o)?;
    // `--raw-stream`: the target opens before the deck loads,
    // so every failure from here on ends the stream with `ERRO`. The default `.raw` is written
    // the same way during the run: created now, removed when the
    // run fails. A multi-machine worker's deck process keeps the file writer.
    // An earlier run's outputs go first: a failed run leaves none of them. With
    // `--raw-stream` after the target opened, so a failure here ends the stream with `ERRO`.
    let hub = match &o.raw_stream {
        Some(target) => open_stream(target)?,
        None if o.write_raw && o.remote.is_none() => {
            check_deck(deck)?;
            clear_outputs(deck, o)?;
            let p = out_path(deck, o, "raw");
            fs_out::fsrs::Hub::raw_file(&p).map_err(|e| {
                JobError::Io(format!(
                    "writing outputs next to {}: {}: {e}{}",
                    deck.display(),
                    p.display(),
                    locked_hint(&e)
                ))
            })?
        }
        None => {
            if o.remote.is_none() {
                check_deck(deck)?;
            }
            clear_outputs(deck, o)?;
            return run_batch_impl(deck, o, jobs, err, None);
        }
    };
    let cleared = match o.raw_stream {
        Some(_) if o.remote.is_none() => check_deck(deck).and_then(|()| clear_outputs(deck, o)),
        Some(_) => clear_outputs(deck, o),
        None => Ok(()),
    };
    let r = cleared.and_then(|()| run_batch_impl(deck, o, jobs, err, Some(&hub)));
    let r = r.and_then(|s| {
        hub.end().map_err(JobError::Io)?;
        Ok(s)
    });
    r.map_err(|e| {
        // a failed stream is the run's error (a stop it caused reads "cancelled")
        let e = match hub.error() {
            Some(m) => JobError::Io(m),
            None => e,
        };
        hub.fail(e.exit_code(), &e.message());
        e
    })
}

/// The raw stream's target: `-` = stdout, else the path opened for writing (a FIFO too; never
/// sought), and its hub (the preamble is written at once).
pub(crate) fn open_stream(target: &Path) -> Result<std::sync::Arc<fs_out::fsrs::Hub>, JobError> {
    let io = |e: std::io::Error| JobError::Io(format!("--raw-stream {}: {e}", target.display()));
    if target.as_os_str() == "-" {
        fs_out::fsrs::Hub::new(std::io::stdout()).map_err(io)
    } else {
        let f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(target)
            .map_err(io)?;
        fs_out::fsrs::Hub::new(f).map_err(io)
    }
}

/// [`run_batch_run`], and the short `.log` of a declined deck or one that did not parse
fn run_batch_impl(
    deck: &Path,
    o: &Opts,
    jobs: &StepJobs<'_>,
    err: &mut dyn Write,
    stream: Option<&std::sync::Arc<fs_out::fsrs::Hub>>,
) -> Result<Summary, JobError> {
    let date = ctime_utc(std::time::SystemTime::now());
    let r = run_batch_run(deck, o, jobs, err, stream);
    // on a `--hosts` worker too: the coordinator installs the shipped `.log` as a local run's
    if let Err(JobError::Declined(f)) = &r {
        if let Err(w) = write_declined_log(deck, o, &date, f) {
            let _ = writeln!(
                err,
                "fastspice: {}: {w}",
                out_path(deck, o, "log").display()
            );
        }
    }
    r
}

fn run_batch_run(
    deck: &Path,
    o: &Opts,
    jobs: &StepJobs<'_>,
    err: &mut dyn Write,
    stream: Option<&std::sync::Arc<fs_out::fsrs::Hub>>,
) -> Result<Summary, JobError> {
    let t0 = Instant::now();
    let with_dir = with_spill_dir(deck, o);
    let o = &with_dir;
    // result-changing diagnostic variables: refused when bad, loud when set
    let env_warnings = engine::diag_env().map_err(JobError::Usage)?;
    for w in &env_warnings {
        let _ = writeln!(err, "fastspice: {w}");
    }
    // without a cache its worker processes have no other way to the models fitted here
    if jobs.threads > 1 && jobs.procs.is_some() {
        fs_sparam::stored::hand_over();
    }
    // point workers start while the deck loads when the deck has a `.step` card (they load it
    // themselves); a run that turns out serial kills them
    let pre = jobs
        .procs
        .filter(|_| jobs.threads > 1 && !jobs.deck_lease && crate::steppool::deck_has_step(deck));
    // every point is elaborated once before the first one runs, so an error in any of them ends
    // the run here; worker processes elaborate the points they get themselves
    let on_workers = pre.is_some() && o.raw_stream.is_none();
    let keep = if on_workers { 0 } else { points::KEEP };
    let load = || {
        let threads = if jobs.deck_lease { 1 } else { jobs.threads };
        Points::load(deck, o, threads, keep, Control::default())
    };
    let (d, pre) = match pre {
        Some(t) => std::thread::scope(|s| {
            let h = s.spawn(|| crate::steppool::Pool::prestart(t, jobs.threads));
            let d = load();
            (d, h.join().ok())
        }),
        None => (load(), None),
    };
    let mut pts = d?;
    pts.settle(Control::default())?;
    let d = &pts.deck;
    let mut without = Vec::new();
    if o.remote.is_none() {
        check_fra_targets(deck, &out_path(deck, o, "log"), &d.circuits[0])?;
        without = crate::outfiles::check(deck, &d.circuits[0])?;
    }
    engine::phase("load", t0);
    let t_load = t0.elapsed().as_secs_f64();
    let fast_note = run_notes(&d.circuits[0]);
    for w in &fast_note {
        let _ = writeln!(err, "fastspice: {w}");
    }
    let fe_warnings = findings(d, Severity::Warning);
    if !fe_warnings.is_empty() {
        let _ = writeln!(
            err,
            "fastspice: warnings:\n{}",
            render_findings(&fe_warnings)
        );
    }
    // The front end's warnings also go into the `.log` (and `--stats`), not only stderr
    let fe_lines = warning_lines(&fe_warnings);
    // Its Notes go into the `.log`, its Notices also to stderr
    let mut fe_notes = note_lines(d);
    for (_, line) in &without {
        fe_notes.notices.push(line.clone());
        fe_notes.log.push(line.clone());
    }
    for w in &fe_notes.notices {
        crate::notices::emit(err, "", w);
    }
    let c0 = &d.circuits[0];
    let n = pts.len();
    // the points of a `.dc temp` sweep run in order, each from the previous one's solution
    // ([`dc_temp_sweep`]); those of a stepped `.hb` run in groups, each on one
    // thread
    let chain = Chain::of(c0, n);
    let dct = chain.and_then(Chain::joined);
    let unit = Chain::unit(chain);
    // a deck of a parallel batch runs its points serially: it holds a lease already, a point
    // acquiring another could wait for itself (no hold-and-wait)
    let parallel = jobs.threads > 1 && n > 1 && !jobs.deck_lease && dct.is_none() && !jobs.replay;
    if jobs.replay && (n < 2 || crate::stepsplit::splits(c0, n) != n) {
        return Err(JobError::Usage(
            "--step-merge: the deck has no .step points to merge (unstepped, a .dc temp sweep or .hb)"
                .into(),
        ));
    }
    // one set of code caches for the run's `.step` points
    let caches = engine::Caches::default();
    let _jitstats = engine::JitStatsOnDrop(&caches);
    // one point's working memory (S1 plan of the first point), only when it is needed; a point
    // whose LU program grew (a reorder) raises it for the points admitted after it
    let est = if parallel || jobs.deck_lease {
        engine::work_bytes(c0, o.spec, &caches)
    } else {
        engine::WorkEst::default()
    };
    let each = est.bytes();
    let cur = std::sync::atomic::AtomicU64::new(each);
    let mut lease = jobs.deck_lease.then(|| {
        if let Some(admit) = jobs.admit {
            admit(each);
        }
        jobs.budget.acquire(each)
    });
    let threads = if parallel { jobs.threads } else { 1 };
    let fit = jobs.budget.fits(each);
    if parallel && fit < threads.min(n) {
        let _ = writeln!(
            err,
            "fastspice: --jobs {threads}: at most {fit} step(s) at a time (~{} MiB per step, \
             --jobs-mem {} MiB)",
            each.div_ceil(1 << 20),
            jobs.budget.limit() >> 20
        );
    }
    let mut steps = Vec::with_capacity(n);
    let mut counters = Vec::with_capacity(n);
    let mut device = Vec::with_capacity(n);
    let mut net_warnings = Vec::new();
    let mut step_warnings = StepWarnings::default();
    let mut failure: Option<JobError> = None;
    let mut fail_at = 0;
    let plan = OutputPlan::new(c0, o);
    // the raw stream: its header comes from the job spec made now (the log's date is then the
    // stream's); rows stream live where they are final when stored, i.e. unless the output
    // stage smooths them in a batch pass
    let job0 = stream.map(|_| std::sync::Arc::new(job_spec(c0, o)));
    // the live `.raw` file keeps a step pool's worker processes (they cannot reach the hub):
    // their points' rows come back whole and go to the file in the output phase, as before
    let file_pool = stream.is_some_and(|h| h.is_file()) && parallel && jobs.procs.is_some();
    let first_kind = check_analyses(c0).ok().map(|a| analysis_kind(a).0);
    // a `.dc temp` sweep's rows reach the raw after its points are joined ([`join_dc_temp`]);
    // replayed points (`--step-merge`) come whole and go out in the output phase
    // a group of `.hb` points can run a second time ([`HB_CHAIN`]): its rows are not final before
    let again = chain == Some(Chain::Hb) && n > HB_CHAIN;
    let live = !file_pool && dct.is_none() && !again && !jobs.replay && rows_live(c0, &plan);
    let hb_wave = c0.analyses.iter().any(|a| a.hb_wave().is_some());
    let feed = stream.zip(job0.as_ref()).map(|(hub, job)| {
        // a `.dc temp` sweep is one point per outer point ([`join_dc_temp`]: without the
        // temperature, the innermost value)
        let g = dct.unwrap_or(1);
        let labels = if n / g > 1 {
            (0..n)
                .step_by(g)
                .map(|i| {
                    let v = &pts.step(i).values;
                    match (dct, v.last()) {
                        (Some(_), Some((t, _))) if t == "temp" => step_label(&v[..v.len() - 1]),
                        _ => step_label(v),
                    }
                })
                .collect()
        } else {
            Vec::new()
        };
        hub.set_points(labels);
        StreamFeed {
            hub: std::sync::Arc::clone(hub),
            job: std::sync::Arc::clone(job),
            stepped: n > 1,
            // the consumers reading the rows after the run: `.meas`, `.four`, `.fra`, and the
            // `.log` operating point table of an `.op` (`.tf`: one row, kept alike)
            // `.loopgain`: the log line reads its columns; `.print hb`, `.hb ... wave` too
            keep: !(c0.meas.is_empty()
                && c0.fours.is_empty()
                && c0.fras.is_empty()
                && c0.loopgains.is_empty()
                && c0.hb_tables.is_empty()
                && c0.parts.is_empty()
                && !hb_wave)
                || matches!(first_kind, Some(AnalysisKind::Op | AnalysisKind::Tf)),
        }
    });
    let feed = feed.filter(|_| live);
    // rows that went out live, or no `.raw` at all: nothing but `.fra` may read them
    // (the waveforms of a `.hb ... wave` go to their own file at the end)
    let rows_read = o.write_raw && (feed.is_none() || hb_wave);
    let plan = plan
        .fra(c0, rows_read)
        .only(c0, (!rows_read).then_some(&[]));
    // each point measured as it ends, its rows freed
    let last = || pts.base(n - 1).env;
    // a step pool with a `.raw` file: each point's rows go there when those before it are in
    let early = file_pool && dct.is_none() && !again && !jobs.replay && !hb_wave;
    let kept = rows_read && !early;
    let mut post = point_plan(c0, n, last, o, kept, feed.as_ref().map(|f| &f.hub));
    if let Some(p) = &mut post {
        p.keep_rows = early;
    }
    let early = (stream.zip(job0.as_ref())).filter(|_| early && post.is_some());
    let mut writing = early;
    // live feeds run the points in this process (a step pool's worker cannot reach the hub)
    // (nor can one give its solution to the next point of a group)
    // (nor does it have the state that the points of `then=` start from)
    let alone = feed.is_none() && unit == 1 && !pts.settled();
    let pre = pre.filter(|_| alone);
    let procs = jobs.procs.filter(|_| alone);
    let pool = match (pre, procs) {
        (Some(p), _) if parallel => {
            p.set_points(n);
            Some(p)
        }
        (_, Some(t)) if parallel => Some(crate::steppool::Pool::new(t, n)),
        _ => None,
    };
    // hybrid scheduling: points started while fewer are left than threads get MT-1 threads
    // (performance only; `FASTSPICE_STEP_HYBRID=0` turns it off for A/B timing)
    if let Some(p) = &pool
        && std::env::var("FASTSPICE_STEP_HYBRID").as_deref() != Ok("0")
    {
        p.set_hybrid(threads);
    }
    let spill = o
        .rows_mem
        .map(|m| usize::try_from(m).unwrap_or(usize::MAX))
        .zip(o.spill_dir.as_deref())
        .map(|(m, d)| (d, m));
    // the previous `.dc temp` point's solution (serial: `parallel` is off for such decks)
    let warm = std::sync::Mutex::new(None::<engine::Warm>);
    let noise = if jobs.replay {
        None
    } else {
        crate::noisecols::of_steps(c0, n, |i| pts.circuit(i), o)
    };
    let simulate =
        |i: usize, cancel: Option<&std::sync::atomic::AtomicBool>, start: Option<engine::Warm>| {
            let ctl = Control {
                deadline: None,
                cancel,
                limit: None,
                noise: noise.as_deref(),
            };
            let replayed = jobs
                .replay
                .then(|| crate::stepsplit::replay_point(deck, i, pts.base(i), spill));
            let pooled = || {
                let p = pool.as_ref()?;
                p.run(i, &pts.step(i).values, || pts.base(i), cancel, spill)
            };
            let mut r = match replayed.or_else(pooled) {
                Some(r) => r,
                None => pts.circuit(i).and_then(|c| {
                    let feed = feed.as_ref().map(|f| (f, i));
                    simulate_point_warm(&c, o, ctl, plan, &caches, feed, start)
                }),
            };
            let end = r.as_mut().ok().and_then(|p| p.end.take());
            // a pool worker measured its point already
            r = r.and_then(|p| measure_point(post.as_ref(), i, p));
            if let Ok(p) = &r {
                cur.fetch_max(est.grown(p.lu_peak), std::sync::atomic::Ordering::SeqCst);
            }
            (r, end)
        };
    let mut unsolved = 0;
    let mut take = |i: usize, r: Result<Point, JobError>| match r {
        Ok(mut p) => {
            if let Some((hub, job)) = writing
                && !fs_out::post::raw_point(job, hub, i, &mut p.out)
            {
                writing = None;
            }
            unsolved += usize::from(p.unsolved);
            // a deck of a parallel batch holds one point's estimate: raised (released
            // first, no hold-and-wait) when this point's program grew
            let want = cur.load(std::sync::atomic::Ordering::SeqCst);
            if lease.as_ref().is_some_and(|l| l.bytes() < want) {
                drop(lease.take());
                if let Some(admit) = jobs.admit {
                    admit(want);
                }
                lease = Some(jobs.budget.acquire(want));
            }
            // the first point's; what only a later one has comes after the points
            step_warnings.add(&p.warnings, &p.out.values);
            if steps.is_empty() {
                for w in crate::notices::model_warnings(&p.warnings) {
                    crate::notices::emit(err, "", w);
                }
            }
            for w in &p.notes {
                crate::notices::emit(err, "", w);
            }
            if o.stats {
                let _ = writeln!(err, "fastspice: step {}: {}", pts.step(i).index, p.summary);
            }
            if steps.is_empty() {
                net_warnings = p.warnings;
            }
            steps.push(p.out);
            if o.stats {
                counters.push(p.counters);
            }
            device.push(p.device);
            ControlFlow::Continue(())
        }
        Err(e) => {
            // a failed run still writes `<deck>.stats.json` with `--stats`: the finished
            // steps, the failing step's counters up to the failure, and a `failed` object
            let mut e = e;
            // warn-only notices raised before the failure (G16), before the failure line
            if let JobError::Failed(f) = &e {
                for w in &f.partial.notes {
                    crate::notices::emit(err, "", w);
                }
            }
            if let (true, JobError::Failed(f)) = (o.stats, &e) {
                // The failing step's counters on stderr too (its guard counters
                // are what triage of a failure needs)
                let _ = writeln!(
                    err,
                    "fastspice: step {}: {}",
                    pts.step(i).index,
                    failed_summary(&f.partial)
                );
                counters.push(f.partial.counters.clone());
                let p = out_path(deck, o, "stats.json");
                let fail = FailedStep { step: i, f };
                let wall = t0.elapsed().as_secs_f64();
                let w = Walls::new(wall, t_load, wall, 0.0);
                if let Err(w) =
                    std::fs::write(&p, stats_json(o, &counters, &w, Some(&fail), &fe_lines))
                {
                    e = JobError::Io(format!("{}: {w}", p.display()));
                }
            }
            failure = Some(e);
            fail_at = i;
            ControlFlow::Break(())
        }
    };
    let ids = |u: usize| u * unit..n.min((u + 1) * unit);
    let mut joints = Joints::default();
    par::ordered(
        n.div_ceil(unit),
        threads,
        jobs.budget,
        &cur,
        |u, cancel| {
            let start = warm.lock().ok().and_then(|mut w| w.take());
            let mut g = run_group(chain, ids(u), start, None, &|i, s| simulate(i, cancel, s));
            if dct.is_some()
                && let Ok(mut w) = warm.lock()
            {
                *w = g.last.take();
            }
            g
        },
        |g| g.points.iter().any(Result::is_err),
        |u, mut g| {
            if again {
                // (no worker waits for this thread while it holds memory of the budget)
                let lease = || parallel.then(|| jobs.budget.acquire_current(&cur));
                g = joints.join(ids(u), g, &|i, s| simulate(i, None, s), lease);
            }
            for (i, r) in ids(u).zip(g.points) {
                if take(i, r).is_break() {
                    return ControlFlow::Break(());
                }
            }
            ControlFlow::Continue(())
        },
    );
    // the workers end while the outputs are written
    let step_workers = pool.map(|p| p.report());
    let t_points = t0.elapsed().as_secs_f64();
    let later = step_warnings.lines();
    // (the notices among them stay in the log)
    for w in crate::notices::model_warnings(&later) {
        crate::notices::emit(err, "", w);
    }
    if let Some(w) = crate::notices::one_beyond(steps.iter_mut().map(|s| &mut s.messages)) {
        crate::notices::emit(err, "", &w);
    }
    if let Some(e) = failure {
        // A run that failed after it started writes its `.log` (the lines so far and
        // the failure line); the exit code stays the failure's
        if let JobError::Failed(f) = &e {
            let mut job = job_spec(c0, o);
            job.option_lines.extend(fe_lines);
            job.option_lines.extend(fe_notes.log);
            job.option_lines.extend(env_warnings);
            job.option_lines.extend(fast_note);
            let p = out_path(deck, o, "log");
            let failing = (n > 1).then(|| pts.step(fail_at).values.as_slice());
            if let Err(w) = write_failed_log(&p, deck, &job, &steps, failing, f) {
                let _ = writeln!(err, "fastspice: {}: {w}", p.display());
            }
        }
        return Err(e);
    }
    drop(lease);
    let mut job = job_spec(c0, o);
    if let (Some(hub), Some(j0)) = (stream, &job0) {
        job.date = j0.date.clone();
        job.raw_stream = Some(fs_out::post::RawStream {
            hub: std::sync::Arc::clone(hub),
            live: live || early.is_some(),
        });
    }
    job.option_lines.extend(fe_lines.iter().cloned());
    job.option_lines.extend(fe_notes.log);
    job.option_lines.extend(env_warnings);
    job.option_lines.extend(fast_note);
    job.option_lines.extend(net_warnings);
    job.option_lines.extend(later);
    place_device_lines(&mut job, &mut steps, &device);
    if let Some(g) = dct {
        steps = join_dc_temp(steps, g)?;
    }
    let raw = o
        .raw_stream
        .clone()
        .unwrap_or_else(|| out_path(deck, o, "raw"));
    let log = out_path(deck, o, "log");
    // the job so far; fs-out adds its output stage up to the .log write
    let elapsed = t0.elapsed().as_secs_f64();
    let nsteps = steps.len();
    let files: Vec<_> = (steps.iter_mut())
        .flat_map(|s| std::mem::take(&mut s.files))
        .collect();
    // the points' threads write the stepped .raw in parallel (the same bytes)
    let res = fs_out::post::finish_job_owned_par(
        &job,
        steps,
        o.write_raw.then_some(raw.as_path()),
        Some(&log),
        elapsed,
        threads,
    )
    .map_err(|e| {
        JobError::Io(format!(
            "writing outputs next to {}: {e}{}",
            deck.display(),
            locked_hint(&e)
        ))
    })?;
    crate::outfiles::write(deck, &files, &without)?;
    for g in &res.diags {
        let _ = writeln!(err, "fastspice: {}: {} ({})", g.key, g.message, g.card);
    }
    // G6 Def Con notice and the switch-spike notice: never silent, also in
    // the .log
    let once = crate::notices::OncePerCard::new(&res.notices);
    for (k, ws) in res.notices.iter().enumerate() {
        for w in ws {
            if nsteps > 1 {
                let Some(w) = once.line(k, w) else {
                    continue;
                };
                crate::notices::emit(err, &format!("step {}: ", k + 1), &w);
            } else {
                crate::notices::emit(err, "", w);
            }
        }
    }
    if o.stats {
        let p = out_path(deck, o, "stats.json");
        std::fs::write(
            &p,
            stats_json(
                o,
                &counters,
                &Walls::new(t0.elapsed().as_secs_f64(), t_load, t_points, res.meas_s),
                None,
                &fe_lines,
            ),
        )
        .map_err(|e| JobError::Io(format!("{}: {e}", p.display())))?;
    }
    let failed = res
        .results
        .iter()
        .flatten()
        .filter(|r| matches!(r.value, Err(Stop::Fail(_)) | Err(Stop::Error(_))))
        .count();
    Ok(Summary {
        steps: nsteps,
        meas: res.specs.len(),
        failed,
        unsolved,
        log: match &o.remote {
            Some(r) => r.log_shown.clone(),
            None => log,
        },
        threads,
        t_load,
        t_points,
        t_end: t0.elapsed().as_secs_f64(),
        step_workers,
    })
}

/// Which vectors [`run_job`] returns.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum VectorSel {
    #[default]
    None,
    /// Every column of the first analysis, in `.raw` order.
    All,
    /// These names (case-insensitive, as `time`, `V(out)`, `I(R1)`); unknown names are
    /// reported as missing.
    Names(Vec<String>),
}

/// What [`run_job`] returns besides the `.meas` results.
#[derive(Clone, Debug, Default)]
pub struct JobRequest {
    pub vectors: VectorSel,
    /// Also produce the `.log` text (written to a temporary file by fs-out and read back, so it
    /// is exactly the CLI's).
    pub log: bool,
    /// Also write the `.raw` to this path (the FRA raws `<stem>.fra_<dev>.raw` next to
    /// it), as `fastspice -b` writes it except for the `Date:` line. An earlier run's `.raw` and
    /// FRA raws there go first, so a failed run leaves none. None: no file.
    pub raw: Option<PathBuf>,
    /// The FRA raw names a batch found next to its `.raw` targets at its start
    /// ([`Opts::fra_old`]); `None`: this job lists the folder.
    pub fra_old: Option<std::sync::Arc<FraListing>>,
    /// The times of a run from a saved state (`Circuit::tran_start`) count from the state.
    pub from_state: bool,
    /// For the Rust API ([`crate::api`]): the axis comes with the vectors that were asked for, and
    /// the counters that only statistics need are not computed.
    pub api: bool,
}

/// A vector as the `.raw` stores it: the axis (column 0) and every column of a double raw as
/// f64, the other columns of a default raw as f32.
#[derive(Clone, Debug, PartialEq)]
pub enum VecData {
    F64(Vec<f64>),
    F32(Vec<f32>),
    /// (re, im) pairs (AC; not produced before M2).
    Complex(Vec<(f64, f64)>),
}

/// One `.step` point of a [`run_job`] result.
#[derive(Clone, Debug, Default)]
pub struct StepResult {
    /// Swept names and values (empty when not stepped).
    pub values: Vec<(String, f64)>,
    pub counters: Counters,
    pub summary: String,
    /// One result per `.meas` card, in card order (FAILed and erroneous ones included).
    pub meas: Vec<MeasResult>,
    /// Requested vectors: the name as requested (or as in the `.raw` for [`VectorSel::All`]).
    pub vectors: Vec<(String, VecData)>,
    /// Which of the vectors is the axis; `None`: an operating point, or the axis is not among them.
    pub axis: Option<usize>,
    /// Requested names that are not columns of the run.
    pub missing: Vec<String>,
    /// Run messages of the point (OP status, Def Con lines), as in the `.log`.
    pub messages: Vec<String>,
    /// The `.fra` result of every `@` device, in card order (empty without `.fra`).
    pub fra: Vec<FraResult>,
    /// Of a `.tran ... steady` that did not stop by itself, per signal: how far it will still
    /// move, about, as a share of its largest value. Library callers only.
    pub ahead: Vec<(String, fs_spec::steady::Ahead)>,
    /// The state a `.tran` kept (`Circuit::tran_save`), and the period of a settled run.
    /// Library callers only.
    pub state: Option<std::sync::Arc<TranState>>,
    pub period: Option<f64>,
}

/// One `@` device's `.fra` result in one [`StepResult`].
#[derive(Clone, Debug, PartialEq)]
pub struct FraResult {
    /// Device name without the `@`.
    pub name: String,
    /// Impedance mode (`zm`); else the loop gain.
    pub zm: bool,
    /// The internal reference node, if any.
    pub intnode: Option<String>,
    pub out: fs_out::fra::FraOut,
}

/// In-memory result of [`run_job`].
#[derive(Clone, Debug)]
pub struct JobOutput {
    pub steps: Vec<StepResult>,
    /// True when the deck has `.step` (the `.log`/`.raw` are stepped).
    pub stepped: bool,
    /// Front-end warnings (severity Warning and below are not errors).
    pub warnings: Vec<Finding>,
    /// `.meas` cards that could not be parsed (also in the `.log`).
    pub meas_diags: Vec<MeasDiag>,
    /// The `.raw` would be double (`numdgt >= 7` or `raw_double`).
    pub raw_double: bool,
    pub meas_precision: MeasPrecision,
    /// `.tran` tstart (the `.raw` stores `time - tstart`; vectors hold absolute time). Of a run
    /// that goes on from a saved state: the time of the state.
    pub tstart: f64,
    pub log: Option<String>,
    /// The runtime notices and warnings (guards, OP fallbacks, device notes) of the run, as
    /// structured entries: those of `messages` per step, and the deck-wide lines.
    pub notices: Vec<Notice>,
    /// `P(name)` of a `.hb` deck by the element's name (first point), if vectors were requested.
    pub powers: Vec<(String, fs_out::meas::eval::PowerTerms)>,
    /// Wall time of the whole job (load, simulation, outputs).
    pub wall_s: f64,
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// The `.log` of a finished job as text (fs-out writes it; read back and removed). The log
/// lives in a fresh private temp dir that is removed with everything in it: fs-out writes
/// sidecars next to the log when there is no `.raw` (the `.fra_<n>.raw` files), and
/// none of them may be left behind.
fn log_through_file(write: impl FnOnce(&Path) -> Result<(), JobError>) -> Result<String, JobError> {
    let dir = std::env::temp_dir().join(format!(
        "fastspice-{}-{}",
        std::process::id(),
        TMP_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    // create_dir (not create_dir_all): a dir that already exists is not ours to remove
    std::fs::create_dir(&dir).map_err(|e| JobError::Io(format!("{}: {e}", dir.display())))?;
    let p = dir.join("job.log");
    let r = write(&p).and_then(|()| {
        std::fs::read(&p).map_err(|e| JobError::Io(format!("{}: {e}", p.display())))
    });
    let _ = std::fs::remove_dir_all(&dir);
    Ok(fs_out::log::decode_log(&r?))
}

/// The deck-wide lines of a job's notices: the run-level notes, the plan's netlist
/// warnings (the first point's and [`later_warnings`], as in the log) and what a point only tells stderr (its rows
/// spill). The device lines of a stepped run follow ([`place_device_lines`]).
fn deck_lines(env_warnings: &[String], fast_note: &[String], points: &[Point]) -> Vec<String> {
    let mut v = [env_warnings, fast_note].concat();
    if let Some(p) = points.first() {
        v.extend_from_slice(&p.warnings);
    }
    v.extend(later_warnings(points));
    for p in points {
        v.extend(
            p.notes
                .iter()
                .filter(|n| !p.out.messages.contains(n))
                .cloned(),
        );
    }
    v
}

/// The model warnings that only a later point has ([`StepWarnings`]).
fn later_warnings(points: &[Point]) -> Vec<String> {
    let mut s = StepWarnings::default();
    points
        .iter()
        .for_each(|p| s.add(&p.warnings, &p.out.values));
    s.lines()
}

/// The `.meas` diagnostics that are notices about how a card was measured, as
/// notice lines: the output stage tells them as diagnostics, not as run messages. The others
/// name a card that was not measured and stay in `JobOutput::meas_diags` only.
fn meas_notices(diags: &[fs_out::post::MeasDiag]) -> Vec<String> {
    let line = |g: &fs_out::post::MeasDiag| match g.key {
        // the `.log`'s own line (the text starts with `MEAS-DEG: `)
        "meas:degrees" => Some(format!("NOTICE: {}", g.message)),
        "meas:tstart-axis" => Some(format!("NOTICE: {}: {} ({})", g.key, g.message, g.card)),
        _ => None,
    };
    diags.iter().filter_map(line).collect()
}

/// The notices of a run that failed after `points`: theirs and the failing point's (`partial`)
/// up to the failure. `dct`: the points per sweep of a `.dc temp` deck ([`join_dc_temp`]).
fn failed_notices(
    mut deck: Vec<String>,
    points: &[Point],
    partial: &Partial,
    dct: Option<usize>,
) -> Vec<Notice> {
    let device: Vec<Vec<DeviceGroup>> = points.iter().map(|p| p.device.clone()).collect();
    deck.extend(device_lines(&device, points.len()));
    let last = [&partial.log.lines[..], &partial.notes[..]].concat();
    let g = dct.unwrap_or(1).max(1);
    let lines: Vec<&[String]> = points
        .iter()
        .map(|p| &p.out.messages[..])
        .chain([&last[..]])
        .collect();
    let steps: Vec<Vec<String>> = lines.chunks(g).map(|c| c.concat()).collect();
    crate::notices::collect(&deck, steps.iter().enumerate().map(|(k, m)| (k, &m[..])))
}

/// The requested vectors of a step, the requested names it does not have, and which vector is the
/// axis.
type StepVectors = (Vec<(String, VecData)>, Vec<String>, Option<usize>);

/// The requested vectors of step `s`, the values its `.raw` has.
fn step_vectors(
    s: &StepOutput,
    req: &JobRequest,
    method: Option<fs_ir::Method>,
    raw_double: bool,
    from_zero: bool,
) -> Result<StepVectors, String> {
    let want = &req.vectors;
    let (false, Some(a)) = (*want == VectorSel::None, s.data.first()) else {
        return Ok(StepVectors::default());
    };
    let rows = plot_rows(a, method)?;
    let first = plot_axis(a);
    let names: Vec<&String> = (first.iter().map(|f| &f.0)).chain(rows.columns()).collect();
    let (mut picks, mut missing) = (Vec::new(), Vec::new());
    let mut axis = first.as_ref().map(|_| 0);
    match want {
        VectorSel::Names(want) => {
            axis = axis.filter(|_| req.api);
            picks.extend(axis.map(|i| (names[i].clone(), i)));
            for want in want {
                let at = |w: &String| names.iter().position(|n| n.eq_ignore_ascii_case(w));
                match spellings(want).iter().find_map(at) {
                    i if i.is_some() && i == axis => {}
                    Some(i) => picks.push((want.clone(), i)),
                    None => missing.push(want.clone()),
                }
            }
        }
        _ => picks.extend((names.iter().enumerate()).map(|(i, n)| ((*n).clone(), i))),
    }
    // the first column is the axis or an operating point's one, in double; the `.raw` stores
    // `time - tstart`: vectors keep the core's absolute time, but those of a run from a saved
    // state count from it (`from_zero`)
    let lead = usize::from(first.is_some());
    let cols: Vec<usize> = (picks.iter().filter(|p| p.1 > 0))
        .map(|p| p.1 - lead)
        .collect();
    let mut data = if rows.is_complex() {
        let v = rows.complex_columns(&cols)?.into_iter();
        v.map(|v| VecData::Complex(v.into_iter().map(|z| (z.re, z.im)).collect()))
            .collect()
    } else if raw_double {
        let v = rows.columns_mapped(&cols, |x| x)?.into_iter();
        v.map(VecData::F64).collect::<Vec<_>>()
    } else {
        let v = rows.columns_mapped(&cols, |x| x as f32)?.into_iter();
        v.map(VecData::F32).collect()
    }
    .into_iter();
    let head = || match &first {
        Some((_, off)) if *off != 0.0 && from_zero => {
            rows.scale().iter().map(|t| t - off).collect()
        }
        Some(_) => rows.scale().to_vec(),
        None => rows.column(0),
    };
    let vectors = (picks.into_iter())
        .map(|(n, i)| match i {
            0 => (n, VecData::F64(head())),
            _ => (n, data.next().expect("one per pick")),
        })
        .collect();
    Ok((vectors, missing, axis))
}

/// [`run_batch`] in memory for library callers: same load, simulation, smoothing and `.meas`;
/// no files (except the temporary `.log` with `req.log`), no printing, cancellable by `ctl`.
pub fn run_job(
    deck: &Path,
    o: &Opts,
    req: &JobRequest,
    ctl: Control<'_>,
) -> Result<JobOutput, JobError> {
    run_job_sized(deck, o, req, ctl, None)
}

/// [`run_job`]; `size` is told the estimate of its working memory, bytes, before it simulates.
pub fn run_job_sized(
    deck: &Path,
    o: &Opts,
    req: &JobRequest,
    ctl: Control<'_>,
    size: Option<&dyn Fn(u64)>,
) -> Result<JobOutput, JobError> {
    let t0 = Instant::now();
    ctl.check()?;
    let mut o = o.clone();
    // the bound of the command line
    if o.rows_mem.is_none() && !cfg!(target_family = "wasm") {
        o.rows_mem = Some(DEFAULT_ROWS_MEM);
    }
    o.spill_dir.get_or_insert_with(temp_folder);
    let o = &o;
    let env_warnings = engine::diag_env().map_err(JobError::Usage)?;
    for w in &env_warnings {
        crate::notices::eprint(w);
    }
    if let Some(p) = &req.raw {
        let old = req.fra_old.as_deref();
        let mut outs = vec![("raw".to_string(), p.clone())];
        outs.extend((fra_names(p, old).into_iter()).map(|(_, f)| ("FRA raw".into(), f)));
        check_inputs(&[deck], o, &outs)?;
        clear_raw(deck, p, old)?;
    }
    // the circuits of a `.step` deck are kept up to a size, the others made again
    let mut d = Points::load(deck, o, 1, points::KEEP, ctl)?;
    d.settle(ctl)?;
    if let Some(p) = &req.raw {
        check_fra_targets(deck, p, d.first())?;
    }
    let caches = engine::Caches::default();
    let _jitstats = engine::JitStatsOnDrop(&caches);
    if let Some(size) = size {
        size(engine::work_bytes(&d.circuit(0)?, o.spec, &caches).bytes());
    }
    run_deck(deck, &d, o, req, ctl, &caches, env_warnings, false, t0)
}

/// [`run_job`] on a loaded deck. `quiet`: nothing on stderr (the notices are in the result).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_deck(
    deck: &Path,
    pts: &Points,
    o: &Opts,
    req: &JobRequest,
    ctl: Control<'_>,
    caches: &engine::Caches,
    env_warnings: Vec<String>,
    quiet: bool,
    t0: Instant,
) -> Result<JobOutput, JobError> {
    let say = |w: &str| {
        if !quiet {
            crate::notices::eprint(w);
        }
    };
    let (d, c0, n) = (&pts.deck, pts.first(), pts.len());
    let fast_note = run_notes(c0);
    fast_note.iter().for_each(|w| say(w));
    let warnings = findings(d, Severity::Warning);
    let fe_notes = note_lines(d);
    fe_notes.notices.iter().for_each(|w| say(w));
    // the deck-wide lines before the points' own (`Result.notices`)
    let head = [&fast_note[..], &fe_notes.notices[..]].concat();
    let mut points = Vec::with_capacity(n);
    let names = match &req.vectors {
        VectorSel::None => Some(&[][..]),
        VectorSel::Names(n) => Some(&n[..]),
        VectorSel::All => None,
    };
    let plan = OutputPlan::new(c0, o)
        .fra(c0, req.raw.is_some() || req.vectors != VectorSel::None)
        .only(c0, names.filter(|_| req.raw.is_none()));
    // points that start from the solution of the one before
    let chain = Chain::of(c0, n);
    let dct = chain.and_then(Chain::joined);
    let unit = Chain::unit(chain);
    let mut warm: Option<engine::Warm> = None;
    // A job's counters are those of `<deck>.stats.json`, so the stats-only counters
    // (`valt_*`, `blend_alt_*`; off without `--stats`) are computed here as
    // `--stats` computes them. Result-neutral: no step, guard or output decision reads them.
    let counted = Opts {
        stats: !req.api,
        ..o.clone()
    };
    // each point measured as it ends and its rows freed, once the requested vectors are taken
    // from them
    let last = || pts.base(n - 1).env;
    let post = point_plan(c0, n, last, o, req.raw.is_some(), None);
    let (raw_double, _) = precisions(c0, o);
    let io = |e: String| JobError::Io(format!("outputs of {}: {e}", deck.display()));
    let vectors = |s: &StepOutput| {
        guarded("the output stage (fs-out)", || {
            let from_zero = req.from_state && c0.tran_start.is_some();
            step_vectors(s, req, c0.options.method, raw_double, from_zero)
        })?
        .map_err(io)
    };
    // (once the run is to stop no point is planned, and the first one below ends it)
    let planned = |i| ctl.check().and_then(|()| pts.circuit(i));
    let noise = crate::noisecols::of_steps(c0, n, planned, o);
    let ctl = Control {
        noise: noise.as_deref(),
        ..ctl
    };
    let mut taken: Vec<StepVectors> = Vec::new();
    let mut powers = Vec::new();
    let mut hb_lines: Vec<Vec<String>> = Vec::new();
    let simulate = |i: usize, start: Option<engine::Warm>| {
        let mut r = (ctl.check()).and_then(|()| {
            simulate_point_warm(&pts.circuit(i)?, &counted, ctl, plan, caches, None, start)
        });
        let end = r.as_mut().ok().and_then(|p| p.end.take());
        (r, end)
    };
    let mut joints = Joints::default();
    for u in 0..n.div_ceil(unit) {
        let ids = u * unit..n.min((u + 1) * unit);
        let mut g = run_group(chain, ids.clone(), warm.take(), None, &simulate);
        if chain == Some(Chain::Hb) && n > HB_CHAIN {
            g = joints.join(ids.clone(), g, &simulate, || ());
        }
        warm = g.last.take();
        for (i, r) in ids.zip(g.points) {
            let mut p = r.map_err(|e| match e {
                JobError::Failed(mut f) => {
                    crate::notices::model_warnings(&later_warnings(&points)).for_each(|w| say(w));
                    let lines = deck_lines(&env_warnings, &head, &points);
                    f.notices = failed_notices(lines, &points, &f.partial, dct);
                    JobError::Failed(f)
                }
                e => e,
            })?;
            if points.is_empty() {
                crate::notices::model_warnings(&p.warnings).for_each(|w| say(w));
            }
            p.notes.iter().for_each(|w| say(w));
            // here: `.meas` drops the names it no longer needs
            if points.is_empty()
                && req.vectors != VectorSel::None
                && matches!(c0.analyses[..], [Analysis::Hb { .. }, ..])
            {
                powers.clone_from(&p.out.env.powers);
            }
            hb_lines.push(crate::notices::hb_lines(&p.warnings));
            if post.is_some() {
                taken.push(vectors(&p.out)?);
                p = measure_point(post.as_ref(), i, p)?;
            }
            points.push(p);
        }
    }
    let beyond = points.iter_mut().map(|p| &mut p.out.messages);
    if let Some(w) = crate::notices::one_beyond(beyond) {
        say(&w);
    }
    let later = later_warnings(&points);
    // (the notices among them stay in the log)
    crate::notices::model_warnings(&later).for_each(|w| say(w));
    let mut deck_notices = deck_lines(&env_warnings, &head, &points);
    let mut job = job_spec(c0, o);
    // front-end warnings in the `.log` too (they are also in `JobOutput::warnings`)
    job.option_lines.extend(warning_lines(&warnings));
    job.option_lines.extend(fe_notes.log);
    job.option_lines.extend(env_warnings);
    job.option_lines.extend(fast_note);
    if let Some(p) = points.first_mut() {
        job.option_lines.append(&mut p.warnings);
    }
    job.option_lines.extend(later);
    let mut steps: Vec<StepOutput> = points
        .iter_mut()
        .map(|p| std::mem::take(&mut p.out))
        .collect();
    let device: Vec<Vec<DeviceGroup>> = points
        .iter_mut()
        .map(|p| std::mem::take(&mut p.device))
        .collect();
    let placed = job.option_lines.len();
    place_device_lines(&mut job, &mut steps, &device);
    if steps.iter().any(|s| !s.files.is_empty()) {
        let w = "NOTICE: .savebias and .wave write their files in runs of the command line only";
        say(w);
        job.option_lines.push(w.into());
    }
    deck_notices.extend_from_slice(&job.option_lines[placed..]);
    // (empty for operating points, so a `.dc temp` that joins them changes nothing)
    let ahead: Vec<_> = (points.iter_mut())
        .map(|p| (std::mem::take(&mut p.ahead), p.state.take(), p.period))
        .collect();
    let mut runs: Vec<(Counters, String)> = points
        .into_iter()
        .map(|p| (p.counters, p.summary))
        .collect();
    if let Some(g) = dct {
        steps = join_dc_temp(steps, g)?;
        runs = join_dc_temp_counters(runs, g);
    }
    let tstart = steps
        .first()
        .and_then(|s| s.data.first())
        .filter(|a| a.kind == AnalysisKind::Tran)
        .map_or(0.0, |a| a.tstart);
    // vectors first; `finish_job_owned` then consumes the rows
    if post.is_none() {
        for s in &steps {
            taken.push(vectors(s)?);
        }
    }
    let mut out = Vec::with_capacity(steps.len());
    let mut ahead = ahead.into_iter();
    for ((s, (counters, summary)), (vectors, missing, axis)) in steps.iter().zip(runs).zip(taken) {
        let (ahead, state, period) = ahead.next().unwrap_or_default();
        out.push(StepResult {
            values: s.values.clone(),
            counters,
            summary,
            messages: s.messages.clone(),
            vectors,
            axis,
            missing,
            ahead,
            state,
            period,
            ..StepResult::default()
        });
    }
    let (raw_double, meas_precision) = (job.raw_double, job.meas_precision);
    let fra_devs: Vec<Vec<fs_ir::FraDev>> = steps.iter().map(|s| s.fras.clone()).collect();
    let elapsed = t0.elapsed().as_secs_f64();
    let finish = |log: Option<&Path>| {
        guarded("the output stage (fs-out)", || {
            finish_job_owned(&job, steps, req.raw.as_deref(), log, elapsed)
        })?
        .map_err(|e| io(e.to_string()))
    };
    let (res, log) = if req.log {
        let mut res = None;
        let text = log_through_file(|p| {
            res = Some(finish(Some(p))?);
            Ok(())
        })?;
        (res, Some(text))
    } else {
        (Some(finish(None)?), None)
    };
    let Some(res) = res else {
        return Err(JobError::Internal("fs-out returned no result".into()));
    };
    for (s, (devs, r)) in out.iter_mut().zip(fra_devs.iter().zip(res.fra)) {
        s.fra = (devs.iter().zip(r.outs))
            .map(|(d, out)| FraResult {
                name: d.name.clone(),
                zm: d.zm,
                intnode: d.intnode.clone(),
                out,
            })
            .collect();
    }
    for ((s, r), w) in out.iter_mut().zip(res.results).zip(res.notices) {
        s.meas = r;
        s.messages.extend(w);
    }
    deck_notices.extend(meas_notices(&res.diags));
    let notices = crate::notices::collect(
        &deck_notices,
        out.iter().enumerate().map(|(k, s)| (k, &s.messages[..])),
    );
    // what harmonic balance says about each solution stands with its point (the notices above
    // have these lines from the deck's warnings)
    if hb_lines.len() == out.len() {
        for (s, l) in out.iter_mut().zip(hb_lines) {
            s.messages.extend(l);
        }
    }
    Ok(JobOutput {
        notices,
        powers,
        stepped: out.len() > 1,
        steps: out,
        warnings,
        meas_diags: res.diags,
        raw_double,
        meas_precision,
        tstart,
        log,
        wall_s: t0.elapsed().as_secs_f64(),
    })
}

/// What [`plan_deck`] found for one `.step` point.
#[derive(Clone, Debug)]
pub struct PlanPoint {
    pub values: Vec<(String, f64)>,
    /// fs-ir `hash_structure` / `hash_values`.
    pub structure_hash: u64,
    pub values_hash: u64,
    /// The job layer's or the planner's decline of this point (`None`: it would run).
    pub decline: Option<Finding>,
}

/// Result of [`plan_deck`].
#[derive(Clone, Debug)]
pub struct PlanReport {
    /// Front-end errors and declines (severity >= Unsupported); when present the deck has no
    /// points (the CLI stops there, exit 3).
    pub declines: Vec<Finding>,
    pub warnings: Vec<Finding>,
    pub points: Vec<PlanPoint>,
}

/// Load and plan a deck without simulating: front-end declines, then per `.step` point the
/// job layer's analysis check and fs-core's `plan` (S1). The CLI reports the front-end findings,
/// or the first point's decline it reaches (it simulates point k before planning point k+1).
pub fn plan_deck(deck: &Path, o: &Opts) -> Result<PlanReport, JobError> {
    plan_deck_under(deck, o, Control::default())
}

/// [`plan_deck`] that ends with `ctl` (between points and in long fits).
pub fn plan_deck_under(deck: &Path, o: &Opts, ctl: Control<'_>) -> Result<PlanReport, JobError> {
    let d = match load_run(deck, o) {
        Ok(d) => d,
        Err(JobError::Declined(f)) => {
            return Ok(PlanReport {
                declines: f,
                warnings: vec![],
                points: vec![],
            });
        }
        Err(e) => return Err(e),
    };
    let mut points = Vec::with_capacity(d.circuits.len());
    for c in &d.circuits {
        ctl.check()?;
        let checked = check_analyses(c).map(|_| ()).and_then(|()| {
            let plan = || engine::check_plan(c, o.spec);
            guarded("the planner (fs-core)", || stoppable(c, ctl, plan))?.map_err(core_err)
        });
        let decline = match checked {
            Ok(()) => None,
            Err(JobError::Declined(mut f)) if !f.is_empty() => Some(f.swap_remove(0)),
            Err(e) => return Err(e),
        };
        points.push(PlanPoint {
            values: c.step.values.clone(),
            structure_hash: fs_ir::hash::hash_structure(c),
            values_hash: fs_ir::hash::hash_values(c),
            decline,
        });
    }
    Ok(PlanReport {
        declines: vec![],
        warnings: findings(&d, Severity::Warning),
        points,
    })
}

/// `fastspice ir deck.net`: canonical IR JSON (an array when the deck is stepped).
pub fn dump_ir(
    deck: &Path,
    lib_dirs: &[PathBuf],
    dialect: Option<fs_front::library::Dialect>,
) -> Result<String, JobError> {
    let d = load(deck, lib_dirs, dialect)?;
    Ok(if d.circuits.len() == 1 {
        d.circuits[0].to_json()
    } else {
        let parts: Vec<String> = d.circuits.iter().map(|c| c.to_json()).collect();
        format!("[\n{}\n]", parts.join(",\n"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use fs_ir::{Param, Value};

    /// The failed-step stderr line leaves out the T2-attach-timing counters.
    #[test]
    fn failed_summary_omits_timing_counters() {
        let mut counters: Counters = vec![("points", 7), ("lu_iterations", 9)];
        counters.extend(engine::TIMING_COUNTERS.iter().map(|&k| (k, 5)));
        let p = engine::Partial {
            counters,
            time: 1e-3,
            notes: vec![],
            log: Box::new(engine::PartialLog {
                lines: vec![],
                fatal: String::new(),
            }),
        };
        assert_eq!(
            failed_summary(&p),
            "failed at time 0.001 points 7 lu_iterations 9"
        );
    }

    fn opts() -> Opts {
        Opts {
            mode: Mode::Run,
            spec: SpecVersion::LATEST,
            raw_double: false,
            write_raw: true,
            raw_stream: None,
            lib_dirs: vec![],
            library: None,
            dialect: None,
            stats: true,
            meas_precision: None,
            options: vec![],
            rows_mem: None,
            spill_dir: None,
            remote: None,
            swaps: Default::default(),
            smooth_all: false,
            unsmoothed: false,
            fra_old: None,
            snp: None,
        }
    }

    /// Rows are bounded in memory by default (spill next to the deck); an explicit
    /// `--rows-mem` and spill directory win.
    #[test]
    fn rows_memory_is_bounded_by_default() {
        let o = with_spill_dir(Path::new("d/x.net"), &opts());
        assert_eq!(o.rows_mem, Some(DEFAULT_ROWS_MEM));
        assert_eq!(o.spill_dir.as_deref(), Some(Path::new("d")));
        let mut e = opts();
        e.rows_mem = Some(64 << 20);
        e.spill_dir = Some(PathBuf::from("s"));
        let o = with_spill_dir(Path::new("d/x.net"), &e);
        assert_eq!(o.rows_mem, Some(64 << 20));
        assert_eq!(o.spill_dir.as_deref(), Some(Path::new("s")));
    }

    /// Rows a streamed run keeps only for `.meas`/`.four`/`.fra` spill past
    /// `TAP_KEEP_MEM`; other stores keep `--rows-mem`; a smaller `--rows-mem` still wins.
    #[test]
    fn tap_kept_rows_spill_early() {
        assert_eq!(rows_bound(Some(DEFAULT_ROWS_MEM), true), Some(TAP_KEEP_MEM));
        assert_eq!(
            rows_bound(Some(DEFAULT_ROWS_MEM), false),
            Some(DEFAULT_ROWS_MEM)
        );
        assert_eq!(rows_bound(Some(1 << 20), true), Some(1 << 20));
        assert_eq!(rows_bound(None, true), None);
        const { assert!(TAP_KEEP_MEM < DEFAULT_ROWS_MEM) };
        // routine tap spills stay silent; nothing spilled: no notice either way
        let w = RowStore::default();
        assert_eq!(spill_notice(&w, &opts(), true), None);
        assert_eq!(spill_notice(&w, &opts(), false), None);
    }

    #[test]
    fn device_lines_group_sum_and_skip_zero() {
        use fs_dev::api::Diagnostic;
        let d = |inst, key, count| Diagnostic {
            inst,
            key,
            count,
            message: "msg",
        };
        let c = Circuit::default();
        let mut v = vec![
            d(3, "lt:adev:chatter", 2),
            d(5, "lt:adev:hold", 0),
            d(4, "lt:adev:chatter", 5),
        ];
        v.extend((10..20).map(|i| d(i, "tline:fast-lte-floor", 1)));
        let one = device_groups(&c, &v);
        let l = device_lines(std::slice::from_ref(&one), 1);
        assert_eq!(
            l,
            [
                "device lt:adev:chatter: 7 (msg) on #3, #4",
                "device tline:fast-lte-floor: 10 (msg) on #10, #11, #12, #13, #14, #15, #16, \
                 #17, and 2 more",
            ]
        );
        assert!(device_groups(&c, &[d(1, "k", 0)]).is_empty());
        assert!(device_lines(&[vec![], vec![]], 2).is_empty());
        // a stepped run: one line per key for the whole run, counts summed over the points,
        // names merged (first-seen order), the number of points that reported the key
        let other = device_groups(&c, &[d(9, "lt:adev:hold", 1), d(4, "lt:adev:chatter", 1)]);
        let l = device_lines(&[one.clone(), vec![], other, one], 4);
        assert_eq!(
            l,
            [
                "device lt:adev:chatter: 15 (msg) on #3, #4; 3 of 4 step points",
                "device tline:fast-lte-floor: 20 (msg) on #10, #11, #12, #13, #14, #15, #16, \
                 #17, and 2 more; 2 of 4 step points",
                "device lt:adev:hold: 1 (msg) on #9; 1 of 4 step points",
            ]
        );
    }

    /// A device warning (message `WARNING: ...`) leads its line.
    #[test]
    fn device_warning_lines_lead_with_warning() {
        let g = DeviceGroup {
            key: "lt:adev:chatter-drive",
            message: "WARNING: drives a switch",
            count: 40,
            names: vec!["a9".into()],
        };
        assert_eq!(
            device_lines(&[vec![g]], 1),
            ["WARNING: device lt:adev:chatter-drive: 40 (drives a switch) on a9"]
        );
    }

    #[test]
    fn device_lines_once_per_run() {
        let g = |count| DeviceGroup {
            key: "warn:pd",
            message: "m",
            count,
            names: vec!["m1".into()],
        };
        // unstepped: after the point's run messages, as before aggregation
        let mut job = job_spec(&Circuit::default(), &opts());
        let n0 = job.option_lines.len();
        let mut steps = vec![StepOutput::default()];
        steps[0].messages.push("op".into());
        place_device_lines(&mut job, &mut steps, &[vec![g(2)]]);
        assert_eq!(steps[0].messages, ["op", "device warn:pd: 2 (m) on m1"]);
        assert_eq!(job.option_lines.len(), n0);
        // stepped: once, with the deck-level lines; no point carries it
        let mut steps = vec![StepOutput::default(), StepOutput::default()];
        place_device_lines(&mut job, &mut steps, &[vec![g(2)], vec![g(3)]]);
        assert!(steps.iter().all(|s| s.messages.is_empty()));
        assert_eq!(
            job.option_lines[n0..],
            ["device warn:pd: 5 (m) on m1; 2 of 2 step points"]
        );
    }

    #[test]
    fn precision_follows_numdgt() {
        let mut o = opts();
        let mut c = Circuit::default();
        assert_eq!(precisions(&c, &o), (false, MeasPrecision::Float32));
        c.options.other.push(Param {
            key: "numdgt".into(),
            value: Value::Num(6.0),
        });
        assert_eq!(precisions(&c, &o), (false, MeasPrecision::Float32));
        c.options.other.push(Param {
            key: "numdgt".into(),
            value: Value::Num(15.0),
        });
        assert_eq!(precisions(&c, &o), (true, MeasPrecision::Double));
        o.meas_precision = Some(MeasPrecision::Float32);
        assert_eq!(precisions(&c, &o), (true, MeasPrecision::Float32));
        o.meas_precision = Some(MeasPrecision::Double);
        c.options.other.clear();
        o.raw_double = true;
        assert_eq!(precisions(&c, &o), (true, MeasPrecision::Double));
    }

    #[test]
    fn sum_counters_merges_maxima_by_max() {
        let t = sum_counters(&[
            vec![("unchecked_points", 2), ("unchecked_step_ps_max", 50)],
            vec![("unchecked_points", 3), ("unchecked_step_ps_max", 20)],
        ]);
        assert_eq!(
            t,
            vec![("unchecked_points", 5), ("unchecked_step_ps_max", 50)]
        );
    }

    #[test]
    fn stats_json_sums_steps() {
        let s = stats_json(
            &opts(),
            &[
                vec![("points", 3), ("iterations", 7)],
                vec![("points", 4), ("iterations", 1)],
            ],
            &Walls::new(0.5, 0.1, 0.3, 0.05),
            None,
            &[],
        );
        assert!(
            s.contains("\"nsteps\": 2, \"points\": 7, \"iterations\": 8,"),
            "{s}"
        );
        assert!(
            s.contains("\"steps\": [{\"points\": 3, \"iterations\": 7}, {"),
            "{s}"
        );
        assert!(s.contains("\"mode\": \"run\""), "{s}");
        assert!(!s.contains("failed"), "{s}");
        // The walls split the job (load, points, measurements, outputs)
        assert!(
            s.contains(
                "\"wall_s\": 0.500000, \"load_wall_s\": 0.100000, \"sim_wall_s\": 0.200000, \
                 \"meas_wall_s\": 0.050000, \"output_wall_s\": 0.150000, \"nsteps\": 2"
            ),
            "{s}"
        );
        assert!(!s.contains("warnings"), "{s}");
        // front-end warnings are listed (as the log's lines)
        let w = stats_json(
            &opts(),
            &[vec![("points", 3)]],
            &Walls::new(0.5, 0.1, 0.3, 0.05),
            None,
            &["WARNING: k at d.net:4: x \"y\"".into()],
        );
        assert!(
            w.ends_with("}], \"warnings\": [\"WARNING: k at d.net:4: x \\\"y\\\"\"]}\n"),
            "{w}"
        );
    }

    #[test]
    fn warning_lines_name_the_file_without_its_directory() {
        let f = |loc: Option<&str>| Finding {
            key: "lt:elem:X:unknown-param".into(),
            severity: Severity::Warning,
            loc: loc.map(str::to_string),
            message: "x1: s has no parameter zz".into(),
            text: String::new(),
        };
        assert_eq!(
            warning_lines(&[f(Some("/a/b/p7.net:4")), f(None)]),
            [
                "WARNING: lt:elem:X:unknown-param at p7.net:4: x1: s has no parameter zz",
                "WARNING: lt:elem:X:unknown-param: x1: s has no parameter zz"
            ]
        );
    }

    #[test]
    fn stats_json_of_a_failed_job() {
        let f = Failure {
            label: "timestep too small",
            message: "Timestep too small at t=1e-6 (h=1e-19) \"x\"".into(),
            partial: Box::new(Partial {
                counters: vec![("points", 5), ("g6_entries", 1)],
                time: 1e-6,
                notes: Vec::new(),
                ..Partial::default()
            }),
            notices: Vec::new(),
        };
        let fail = FailedStep { step: 1, f: &f };
        let s = stats_json(
            &opts(),
            &[vec![("points", 3)], f.partial.counters.clone()],
            &Walls::new(0.5, 0.1, 0.5, 0.0),
            Some(&fail),
            &[],
        );
        assert!(
            s.contains("\"nsteps\": 2, \"points\": 8, \"g6_entries\": 1,"),
            "{s}"
        );
        assert!(
            s.contains(
                "\"failed\": {\"step\": 1, \"label\": \"timestep too small\", \"message\": \
                 \"Timestep too small at t=1e-6 (h=1e-19) \\\"x\\\"\", \"t\": 1e-6}}"
            ),
            "{s}"
        );
        // no counters at all (failed before the run): still valid JSON
        let empty = stats_json(&opts(), &[vec![]], &Walls::default(), Some(&fail), &[]);
        assert!(
            empty.contains("\"nsteps\": 1, \"steps\": [{}], \"failed\""),
            "{empty}"
        );
    }

    #[test]
    fn decline_text_is_the_cli_line() {
        let JobError::Declined(f) = decline("core:analysis:ac".into(), "x".into()) else {
            panic!()
        };
        assert_eq!(render_findings(&f), "  core:analysis:ac: x");
        assert_eq!(f[0].severity, Severity::Unsupported);
    }

    #[test]
    fn control_stops() {
        let c = AtomicBool::new(false);
        let ctl = Control {
            deadline: None,
            cancel: Some(&c),
            limit: None,
            noise: None,
        };
        assert!(ctl.check().is_ok());
        c.store(true, Ordering::Relaxed);
        assert!(matches!(ctl.check(), Err(JobError::Cancelled)));
        let past = Control {
            deadline: Some(Instant::now()),
            cancel: None,
            limit: None,
            noise: None,
        };
        assert!(matches!(past.check(), Err(JobError::Timeout(_))));
        // a stop unwinding out of `guarded` is an error, not a panic
        let r: Result<(), JobError> = guarded("x", || resume_unwind(Box::new(Stopped::Timeout)));
        assert!(matches!(r, Err(JobError::Timeout(_))));
        let r: Result<(), JobError> = guarded("x", || panic!("boom"));
        assert!(matches!(r, Err(JobError::Internal(m)) if m.contains("boom")));
    }

    /// `run_job` with `log` on an FRA deck (no `.raw`) leaves no `.fra_<n>.raw` of its
    /// temporary `.log` in the temp dir, and the log text still has the FRA lines.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn job_log_leaves_no_fra_raws() {
        let deck = fs_spec::manifest_dir!().join("../../tests/decks/fra/fra_p1.net");
        let tmp_prefix = format!("fastspice-{}-", std::process::id());
        let stray = || -> Vec<String> {
            std::fs::read_dir(std::env::temp_dir())
                .unwrap()
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .filter(|n| n.starts_with(&tmp_prefix) && n.contains(".fra_"))
                .collect()
        };
        let lib = Opts {
            write_raw: false,
            ..opts()
        };
        let req = JobRequest {
            log: true,
            ..JobRequest::default()
        };
        let r = run_job(&deck, &lib, &req, Control::default()).unwrap();
        assert!(r.log.unwrap().lines().any(|l| l.starts_with("FRA @")));
        assert_eq!(stray(), Vec::<String>::new());
    }

    /// A run that stores only the vectors it is asked for gives those of the run that
    /// stores all, with the same counters.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn named_vectors_are_those_of_all() {
        let dir = std::env::temp_dir().join(format!("fs-cli-named-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("v.net");
        let names = ["V(b)", "nosuch", "v(XU1.m)", "time", "i(r1)", "V(b)"];
        let body = "* v\nV1 a 0 PULSE(0 1 10u 1u 1u 20u 50u) AC 1\nR1 a b 1k\nD1 b 0 dm\n.model dm D\n\
                    C1 b 0 10n\nXU1 b s\n.subckt s p\nR1 p m 1k\nR2 m 0 1k\n.ends\n";
        for cards in [
            ".tran 200u",
            ".tran 0 200u 50u\n.meas tran x MAX V(a)",
            ".options method=gear\n.tran 200u",
            ".options numdgt=7\n.step param q 1 3 1\n.param q=1\n.tran 200u",
            ".four 20k V(b)\n.tran 200u",
            ".ac dec 5 1 1k",
            ".op",
        ] {
            std::fs::write(&deck, format!("{body}{cards}\n.end\n")).unwrap();
            let run = |vectors| {
                let req = JobRequest {
                    vectors,
                    ..JobRequest::default()
                };
                run_job(&deck, &opts(), &req, Control::default()).unwrap()
            };
            let all = run(VectorSel::All);
            let some = run(VectorSel::Names(names.map(String::from).to_vec()));
            assert_eq!(all.steps.len(), some.steps.len());
            for (a, s) in all.steps.iter().zip(&some.steps) {
                assert_eq!(a.counters, s.counters, "{cards}");
                assert_eq!(format!("{:?}", a.meas), format!("{:?}", s.meas), "{cards}");
                let find = |n: &str| a.vectors.iter().find(|v| v.0.eq_ignore_ascii_case(n));
                let bits = |v: &VecData| format!("{v:?}");
                let (mut got, mut missing) = (s.vectors.iter(), vec![]);
                for n in names {
                    match find(n).or_else(|| find(&spellings(n)[1])) {
                        Some((_, v)) => {
                            let g = got.next().unwrap();
                            assert_eq!((g.0.as_str(), bits(&g.1)), (n, bits(v)), "{cards}");
                        }
                        None => missing.push(n),
                    }
                }
                assert!(got.next().is_none());
                assert_eq!(s.missing, missing, "{cards}");
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// `.meas` on the columns its cards name gives what it gives on all of them.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn meas_on_the_stored_columns_is_that_on_all() {
        let dir = std::env::temp_dir().join(format!("fs-cli-measonly-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("m.net");
        for extra in [
            "",
            ".step param r 1k 2k 1k\n",
            ".step param r 1k 2k 1k\n.param w={r/1k}\n.meas tran s MAX V(n{w})\n",
            ".options numdgt=7 fs_meassmooth=0\n",
            ".options method=gear\n",
            ".meas tran no MAX V(nosuch)\n",
            ".func f(x) {x*V(n2)}\n.meas tran g AVG f(3)\n",
        ] {
            let text = format!(
                "* m\n.param r=1k\nV1 n1 0 PULSE(0 1 10u 1u 1u 20u 50u)\nR1 n1 n2 {{r}}\n\
                 C1 n2 0 10n\nR2 n2 n3 1k\nC2 n3 0 1n\n.tran 0 200u 20u\n{extra}\
                 .meas tran a MAX V(n3)\n.meas tran b TRIG V(n1,n2)=0.2 RISE=1 TARG V(n3)=0.5 \
                 RISE=1\n.meas tran c RMS I(R1) FROM 30u TO 150u\n.meas tran d PARAM a*2\n.end\n"
            );
            std::fs::write(&deck, text).unwrap();
            let run = |vectors| {
                let req = JobRequest {
                    vectors,
                    ..JobRequest::default()
                };
                let r = run_job(&deck, &opts(), &req, Control::default()).unwrap();
                let steps = r.steps.iter();
                let steps = steps.map(|s| format!("{:?}{:?}{:?}", s.meas, s.messages, s.counters));
                (
                    steps.collect::<Vec<_>>(),
                    format!("{:?}{:?}", r.notices, r.meas_diags),
                )
            };
            assert_eq!(run(VectorSel::None), run(VectorSel::All), "{extra}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The rows of a library call past the bound go to the temporary folder, which is said,
    /// with the same results; no file is left, nor by a run that fails or is stopped.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn rows_of_a_job_past_the_bound_spill_to_the_temporary_folder() {
        let dir = std::env::temp_dir().join(format!("fs-cli-jobspill-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("s.net");
        let left = |d: &Path| {
            let own = format!(".fsrows-{}", std::process::id());
            let names = std::fs::read_dir(d).unwrap();
            let names = names.filter_map(|e| e.ok()?.file_name().into_string().ok());
            names.filter(|n| n.starts_with(&own)).count()
        };
        // a row has 8 columns: 2 blocks of 1 MiB each are 32,768 rows
        let text = "* s\nV1 a 0 SIN(0 1 1k)\nR1 a b 1k\nC1 b 0 1n\nR2 b c 1k\nC2 c 0 1n\n";
        let req = JobRequest {
            vectors: VectorSel::All,
            ..JobRequest::default()
        };
        let bound = |mib: Option<u64>| Opts {
            rows_mem: mib.map(|m| m << 20),
            ..opts()
        };
        let long = format!("{text}.tran 0 120m 0 1u\n.meas tran m MAX V(c)\n.end\n");
        std::fs::write(&deck, &long).unwrap();
        let run = |o: &Opts| run_job(&deck, o, &req, Control::default()).unwrap();
        let (all, some) = (run(&bound(None)), run(&bound(Some(1))));
        assert_eq!(all.steps[0].vectors, some.steps[0].vectors);
        assert_eq!(all.steps[0].meas, some.steps[0].meas);
        let said = |r: &JobOutput| {
            let place = temp_folder().display().to_string();
            let of =
                |n: &&Notice| n.message.contains("temporary file") && n.message.contains(&place);
            r.notices.iter().filter(of).count()
        };
        assert_eq!((said(&all), said(&some)), (0, 1), "{:?}", some.notices);
        // stopped after most of its steps, and a failure of its own
        let limit = StepLimit::new(200_000);
        let ctl = Control {
            limit: Some(&limit),
            ..Control::default()
        };
        assert!(run_job(&deck, &bound(Some(1)), &req, ctl).is_err());
        assert!(limit.exceeded());
        assert_eq!((left(&temp_folder()), left(&dir)), (0, 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A job whose circuits are made when their turn comes gives what it gives with all of
    /// them there: values, waves, notices, `.log`.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn a_job_with_points_on_demand_is_the_same() {
        let dir = std::env::temp_dir().join(format!("fs-cli-jobdemand-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("rc.net");
        std::fs::write(
            &deck,
            "* rc\n.param g={2*r}\nV1 a 0 PULSE(0 1 10u 1u 1u 20u 50u)\nR1 a b {mc(r,0.1)}\n\
             C1 b 0 10n\n.step param r list 1k 2k 5k\n.step temp list 27 50\n.tran 0 200u\n\
             .meas tran vm MAX V(b)\n.meas tran p PARAM {g+temp}\n.end\n",
        )
        .unwrap();
        let o = Opts {
            write_raw: false,
            ..opts()
        };
        let req = JobRequest {
            log: true,
            vectors: VectorSel::Names(vec!["time".into(), "V(b)".into()]),
            ..JobRequest::default()
        };
        let run = |pts: &Points| {
            let (ctl, caches) = (Control::default(), engine::Caches::default());
            let r = run_deck(
                &deck,
                pts,
                &o,
                &req,
                ctl,
                &caches,
                vec![],
                true,
                Instant::now(),
            );
            let r = r.unwrap();
            assert_eq!(r.steps.len(), 6);
            let steps: Vec<String> = (r.steps.iter())
                .map(|s| format!("{:?}{:?}{:?}{:?}", s.values, s.vectors, s.meas, s.messages))
                .collect();
            let log = r.log.unwrap();
            let log = log.lines().filter(|l| !l.contains("ime:"));
            (
                steps,
                format!("{:?}", r.notices),
                log.collect::<Vec<_>>().join("\n"),
            )
        };
        let want = run(&Points::whole(load_run(&deck, &o).unwrap(), &o));
        assert_eq!(
            run(&Points::load(&deck, &o, 1, 0, Control::default()).unwrap()),
            want
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A raw without its `Date:` line (UTF-16LE), the run's start time.
    #[cfg(feature = "fs-core-api")]
    fn undated(b: &[u8]) -> Vec<u8> {
        let enc = |t: &str| -> Vec<u8> { t.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let (key, nl) = (enc("Date:"), enc("\n"));
        let at = b.windows(key.len()).position(|w| w == key).unwrap();
        let end = at + b[at..].windows(2).position(|w| w == nl).unwrap();
        [&b[..at], &b[end..]].concat()
    }

    /// A job of the library (Python, a study) has the columns of all steps too.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn job_noise_has_the_columns_of_all_steps() {
        let dir = std::env::temp_dir().join(format!("fs-cli-jobnoise-{}", std::process::id()));
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let deck = dir.join("n.net");
        std::fs::write(
            &deck,
            "* n\nV1 in 0 1 AC 1\nL1 in a 1u Rser={r}\nR1 a 0 1k\n.step param r list 0 1 2\n\
             .noise V(a) V1 list 1k 1meg\n.end\n",
        )
        .unwrap();
        let cli = Opts {
            stats: false,
            ..opts()
        };
        run_batch(&deck, &cli).unwrap();
        let want = std::fs::read(dir.join("n.raw")).unwrap();
        let lib = Opts {
            write_raw: false,
            ..cli
        };
        let raw = out.join("n.raw");
        let req = JobRequest {
            raw: Some(raw.clone()),
            ..JobRequest::default()
        };
        let r = run_job(&deck, &lib, &req, Control::default()).unwrap();
        assert_eq!(r.steps.len(), 3);
        assert_eq!(undated(&std::fs::read(&raw).unwrap()), undated(&want));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// [`JobRequest::raw`] writes the `.raw` `run_batch` writes (stepped, same bytes
    /// except the `Date:` line), and a failed run removes an earlier one.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn job_raw_equals_the_cli_raw() {
        let dir = std::env::temp_dir().join(format!("fs-cli-jobraw-{}", std::process::id()));
        let out = dir.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let deck = dir.join("rc.net");
        std::fs::write(
            &deck,
            "* rc\nV1 a 0 PULSE(0 1 10u 1u 1u 20u 50u)\nR1 a b {r}\nC1 b 0 10n\n\
             .step param r list 1k 2k\n.tran 0 200u\n.meas tran vm MAX V(b)\n.end\n",
        )
        .unwrap();
        let cli = Opts {
            stats: false,
            ..opts()
        };
        run_batch(&deck, &cli).unwrap();
        let want = std::fs::read(dir.join("rc.raw")).unwrap();
        let raw = out.join("rc.raw");
        std::fs::write(&raw, b"stale").unwrap();
        let lib = Opts {
            write_raw: false,
            ..cli.clone()
        };
        let req = JobRequest {
            raw: Some(raw.clone()),
            ..JobRequest::default()
        };
        let r = run_job(&deck, &lib, &req, Control::default()).unwrap();
        assert_eq!(r.steps.len(), 2);
        let got = std::fs::read(&raw).unwrap();
        assert_eq!(undated(&got), undated(&want));
        // a failed run leaves no `.raw` (the earlier one goes first)
        let bad = dir.join("bad.net");
        std::fs::write(&bad, "* opfail\nB1 a 0 V=V(a)+1\n.op\n.end\n").unwrap();
        let braw = out.join("bad.raw");
        std::fs::write(&braw, b"stale").unwrap();
        let req = JobRequest {
            raw: Some(braw.clone()),
            ..JobRequest::default()
        };
        assert!(matches!(
            run_job(&bad, &lib, &req, Control::default()),
            Err(JobError::Failed(_))
        ));
        assert!(!braw.exists());
        // the deck itself is never a raw target
        let req = JobRequest {
            raw: Some(deck.clone()),
            ..JobRequest::default()
        };
        assert!(matches!(
            run_job(&deck, &lib, &req, Control::default()),
            Err(JobError::Usage(_))
        ));
        assert!(deck.exists());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The engine's Newton-iteration hook stops a transient before `tstart` (no rows yet, so
    /// only the core hook can see the deadline), and an armed hook that never fires changes
    /// no result bit.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn control_stops_inside_the_engine() {
        let dir = std::env::temp_dir().join(format!("fs-cli-ctl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let long = dir.join("pre_tstart.net");
        std::fs::write(
            &long,
            "* rows only in the last ns\nV1 a 0 SIN(0 1 1meg)\nR1 a b 1k\nC1 b 0 1n\n\
             .tran 0 50m 49.999999m\n.end\n",
        )
        .unwrap();
        let o = opts();
        let t0 = Instant::now();
        let ctl = Control {
            deadline: Some(Instant::now() + std::time::Duration::from_millis(30)),
            cancel: None,
            limit: None,
            noise: None,
        };
        let r = run_job(&long, &o, &JobRequest::default(), ctl);
        assert!(matches!(r, Err(JobError::Timeout(_))), "{:?}", r.err());
        assert!(t0.elapsed().as_secs_f64() < 5.0, "{:?}", t0.elapsed());
        let flag = AtomicBool::new(true);
        let r = run_job(
            &long,
            &o,
            &JobRequest::default(),
            Control {
                deadline: None,
                cancel: Some(&flag),
                limit: None,
                noise: None,
            },
        );
        assert!(matches!(r, Err(JobError::Cancelled)));
        // armed, never firing: the same vectors, `.meas` and counters
        let short = dir.join("rc.net");
        std::fs::write(
            &short,
            "* rc\nV1 a 0 PULSE(0 1 10u 1u 1u 20u 50u)\nR1 a b 1k\nC1 b 0 10n\n\
             .tran 0 200u 30u\n.meas tran vm MAX V(b)\n.end\n",
        )
        .unwrap();
        let req = JobRequest {
            vectors: VectorSel::All,
            ..JobRequest::default()
        };
        let plain = run_job(&short, &o, &req, Control::default()).unwrap();
        let never = AtomicBool::new(false);
        let armed = Control {
            deadline: Some(Instant::now() + std::time::Duration::from_secs(3600)),
            cancel: Some(&never),
            limit: None,
            noise: None,
        };
        let hooked = run_job(&short, &o, &req, armed).unwrap();
        assert_eq!(plain.steps[0].vectors, hooked.steps[0].vectors);
        assert_eq!(plain.steps[0].meas, hooked.steps[0].meas);
        // (without the four counters that depend on when the background T2 compile finishes)
        let det = |c: &Counters| -> Counters {
            c.iter()
                .filter(|(k, _)| !engine::TIMING_COUNTERS.contains(k))
                .copied()
                .collect()
        };
        assert_eq!(
            det(&plain.steps[0].counters),
            det(&hooked.steps[0].counters)
        );
        assert!(!plain.steps[0].vectors.is_empty());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A sweep counts its Newton iterations and, where it has none, its frequencies, so a
    /// limit on steps ends it at the same place on every machine.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn sweeps_count_their_steps() {
        let d = fs_spec::tempdir::TempDir::new("fs_cli_steps");
        let run = |card: &str, max: u64| {
            let deck = d.path().join("a.net");
            let t =
                format!("* t\nV1 a 0 1 AC 1\nR1 a b 1k\nD1 b 0 DX\n.model DX D\n{card}\n.end\n");
            std::fs::write(&deck, t).unwrap();
            let limit = StepLimit::new(max);
            let ctl = Control {
                limit: Some(&limit),
                ..Control::default()
            };
            let r = run_job(&deck, &opts(), &JobRequest::default(), ctl);
            (r.map(|_| ()), limit.used())
        };
        let steps = |card: &str| {
            let (r, n) = run(card, u64::MAX);
            assert!(r.is_ok() && n > 1, "{card}: {r:?}, {n} steps");
            assert!(run(card, n).0.is_ok(), "{card}");
            let (r, past) = run(card, n - 1);
            assert!(matches!(r, Err(JobError::Cancelled)), "{card}: {r:?}");
            assert_eq!(past, n, "{card}");
            n
        };
        let op = steps(".op");
        assert_eq!(steps(".tf V(b) V1"), op);
        for n in [3, 50] {
            assert_eq!(steps(&format!(".ac lin {n} 1 1g")), op + n);
            assert_eq!(steps(&format!(".noise V(b) V1 lin {n} 1 1g")), op + n);
        }
        assert!(steps(".dc V1 0 1 0.01") > 100);
        assert!(steps(".hb 1meg") > op);
    }

    /// A deadline ends the fit of a lossy line's model, which runs in the planner, before the
    /// engine has its hook. Eight conductors: tens of seconds of work.
    #[cfg(feature = "fs-core-api")]
    #[test]
    fn control_stops_a_long_fit() {
        let dir = std::env::temp_dir().join(format!("fs-cli-fit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let deck = dir.join("bus.net");
        let n = 8;
        let lower = |f: &dyn Fn(usize, usize) -> f64| -> String {
            let v = (0..n).flat_map(|i| (0..=i).map(move |j| (i, j)));
            v.map(|(i, j)| format!(" {:e}", f(i, i - j))).collect()
        };
        let nodes = |c: char| (0..n).map(|i| format!("{c}{i} ")).collect::<String>();
        let loads: String = (0..n)
            .map(|i| format!("Ra{i} a{i} 0 50\nRb{i} b{i} 0 50\n"))
            .collect();
        let falls = |a: f64, b: f64, d: usize| a * (1..d).map(|_| b).product::<f64>();
        let text = format!(
            "* bus\nV1 s 0 PULSE(0 1 0.1n 100p 100p 3n)\nRs s a0 50\n{loads}\
             W1 {}0 {}0 N={n} L=0.2 RLGCMODEL=m\n.model m W MODELTYPE=RLGC N={n} Lo={} Co={} Ro={}\n\
             .tran 0 5n\n.end\n",
            nodes('a'),
            nodes('b'),
            lower(&|i, d| if d == 0 {
                3.5e-7 * (1.0 + 0.01 * i as f64)
            } else {
                falls(7e-8, 0.35, d)
            }),
            lower(&|_, d| if d == 0 {
                1.25e-10
            } else {
                -falls(1e-11, 0.1, d)
            }),
            lower(&|_, d| if d == 0 { 5.5 } else { 0.5 }),
        );
        std::fs::write(&deck, text).unwrap();
        let t0 = Instant::now();
        let ctl = Control {
            deadline: Some(t0 + std::time::Duration::from_millis(500)),
            ..Control::default()
        };
        let r = run_job(&deck, &opts(), &JobRequest::default(), ctl);
        assert!(matches!(r, Err(JobError::Timeout(_))), "{:?}", r.err());
        assert!(t0.elapsed().as_secs_f64() < 5.0, "{:?}", t0.elapsed());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// The time limit holds while expressions are expanded. Every level uses the one below it
    /// for two other values, so 40 levels are 2^40 different expressions.
    #[test]
    fn a_deadline_ends_the_expansion_of_functions() {
        let levels: String = (1..=40)
            .map(|k| format!(".func h{k}(x) {{h{0}(sin(x))+h{0}(cos(x))}}\n", k - 1))
            .collect();
        let text = format!(
            "* wide\n.func h0(x) {{x}}\n{levels}V1 a 0 1\nB1 b 0 V=h40(V(a))\nR1 b 0 1\n.op\n.end\n"
        );
        let mut o = opts();
        o.swaps.text = Some(text.into_bytes().into());
        let mut src = open_source(Path::new("wide.net"), &o).unwrap();
        let t0 = Instant::now();
        let end = t0 + std::time::Duration::from_millis(200);
        let r = fs_spec::stack::until(Some(end), || {
            source_run(&mut src, &Default::default(), None, &o)
        });
        let Err(JobError::Timeout(m)) = r else {
            panic!("no time limit")
        };
        assert!(
            m.contains("expressions of the circuit were expanded"),
            "{m}"
        );
        assert!(t0.elapsed().as_secs_f64() < 5.0, "{:?}", t0.elapsed());
    }
}
