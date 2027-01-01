//! The self-contained job unit of a multi-machine batch.
//!
//! The coordinator loads the deck's include structure once with the front end's own loader and
//! records every answer it got from the file system ([`fs_front::input_files`]): each path as
//! opened with its canonical path and content hash, and each include resolution. The
//! [`Bundle`] carries that table plus the deck argument, the deck process's options and the
//! coordinator's log path; the files travel separately as content-addressed blobs (sha256).
//! A worker host replays the table ([`fs_front::vfs`], [`RunSpec`]): the deck process reads
//! the blobs from its cache and computes, prints and hashes only the coordinator's path
//! strings, so its stderr and outputs are the bytes of a local run on any pair of operating
//! systems (Windows drive letters, backslashes and case-insensitive names included; no links,
//! no mirror directory, no path rewriting). The outputs come back under fixed names
//! ([`OUTPUT_EXTS`]) and the coordinator writes them next to the deck.
//!
//! A bundle is bytes ([`Bundle::encode`]), blobs are bytes, the results are bytes: the same
//! unit travels over ssh (fs-cli `remote`, `dist`) or any other transport (a queue on object
//! storage).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::job::RemoteIo;
use crate::wire::{Dec, Enc};

/// The fixed outputs a deck process writes (`deck.<ext>` in its output directory, `<deck>.<ext>`
/// on the coordinator: [`Path::with_extension`] of the deck as given). Audit (2026-10-12,
/// redone 2026-10-22 after FRA): a run writes only these, the FRA raws
/// `<deck>.fra_<dev>.raw` (one per `.fra` device: their names depend on the deck, so they are
/// an output kind of [`is_output_ext`], found by [`outputs_in`]) and the `--rows-mem` spill
/// file, a temporary in the output directory removed when the run ends. Every output path
/// comes from `job::out_path` (which asserts [`is_output_ext`]) or, for the FRA raws, from the
/// stem of the `.raw`/`.log` path (the same place); fs-out writes only the paths it is given.
/// LTspice's other outputs (`.op.raw`, `.fft`) are not written. The files that `.savebias` and
/// `.wave` name stay on the coordinator ([`Bundle::writes`]).
pub const OUTPUT_EXTS: [&str; 6] = [
    "log",
    "raw",
    "stats.json",
    fs_out::hb::WAVE_EXT,
    fs_out::hb::SAVE_EXT,
    fs_ir::transtate::EXT,
];

/// The output of a Python API job's deck process (`crate::pyres`): the encoded job result. Never
/// written by a CLI run.
pub const PY_RESULT_EXT: &str = "fspy";

/// The FRA device of an FRA raw's output extension (`fra_<dev>.raw`, [`fs_out::fra::raw_ext`]);
/// `None` for any other extension. A name with a path separator, `:` or NUL is no output name
/// (it would leave the output directory; no SPICE device has such a name).
pub fn fra_dev(ext: &str) -> Option<&str> {
    let n = ext
        .strip_prefix(fs_out::fra::RAW_EXT_PREFIX)?
        .strip_suffix(fs_out::fra::RAW_EXT_SUFFIX)?;
    (!n.is_empty() && !n.contains(['/', '\\', ':', '\0'])).then_some(n)
}

/// Whether `<deck>.<ext>` is a run output: one of [`OUTPUT_EXTS`] or an FRA raw. The
/// coordinator installs only these names, the worker returns every one it finds
/// ([`outputs_in`]) and `job::out_path` asserts it.
pub fn is_output_ext(ext: &str) -> bool {
    OUTPUT_EXTS.contains(&ext) || ext == PY_RESULT_EXT || fra_dev(ext).is_some()
}

/// The fixed extension whose comparison rule ([`masked`]) an output follows: an FRA raw and a
/// `.hb` waveform file are a `raw`.
pub fn ext_kind(ext: &str) -> &str {
    if fra_dev(ext).is_some() || ext == fs_out::hb::WAVE_EXT {
        "raw"
    } else {
        ext
    }
}

/// The outputs `<stem>.<ext>` present in `dir`: [`OUTPUT_EXTS`] in their order, then the FRA
/// raws by name. A worker sends exactly these back.
pub fn outputs_in(dir: &Path, stem: &str) -> Vec<(String, PathBuf)> {
    let mut out: Vec<(String, PathBuf)> = OUTPUT_EXTS
        .iter()
        .map(|x| (x.to_string(), dir.join(format!("{stem}.{x}"))))
        .filter(|(_, p)| p.is_file())
        .collect();
    let py = dir.join(format!("{stem}.{PY_RESULT_EXT}"));
    if py.is_file() {
        out.push((PY_RESULT_EXT.to_string(), py));
    }
    out.extend(fra_outputs_in(dir, stem));
    out
}

/// The FRA raws `<stem>.fra_<dev>.raw` present in `dir`, sorted by name.
pub fn fra_outputs_in(dir: &Path, stem: &str) -> Vec<(String, PathBuf)> {
    let mut fra: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let ext = name.strip_prefix(stem)?.strip_prefix('.')?;
            fra_dev(ext)?;
            let p = e.path();
            p.is_file().then(|| (ext.to_string(), p))
        })
        .collect();
    fra.sort();
    fra
}

/// One opened path: as the loader opened it, canonical, content hash and size.
#[derive(Debug, Clone, PartialEq)]
pub struct VFile {
    pub opened: String,
    pub canonical: String,
    pub sha: [u8; 32],
    pub size: u64,
}

/// What `--remote-raw` asks for the waveform (`.raw`) outputs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RawMode {
    /// Return them (the default).
    Fetch,
    /// Leave them on the worker host (`<cache>/kept/`).
    Keep,
    /// Discard them.
    Drop,
}

impl RawMode {
    pub fn parse(s: &str) -> Option<RawMode> {
        match s {
            "fetch" => Some(RawMode::Fetch),
            "keep" => Some(RawMode::Keep),
            "drop" => Some(RawMode::Drop),
            _ => None,
        }
    }
    fn code(self) -> u8 {
        match self {
            RawMode::Fetch => 0,
            RawMode::Keep => 1,
            RawMode::Drop => 2,
        }
    }
    fn from_code(c: u8) -> io::Result<RawMode> {
        match c {
            0 => Ok(RawMode::Fetch),
            1 => Ok(RawMode::Keep),
            2 => Ok(RawMode::Drop),
            _ => Err(bad("raw mode")),
        }
    }
}

fn bad(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// A deck's job unit (the payload of a `RUN` frame after the unit id).
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    /// The deck argument as given on the coordinator.
    pub deck: String,
    /// The deck process's options (the batch's, as given).
    pub args: Vec<String>,
    /// Every path the loader opened (one row per distinct spelling).
    pub files: Vec<VFile>,
    /// (include target, canonical including file, result as opened).
    pub resolved: Vec<(String, String, Option<String>)>,
    /// The coordinator's `<deck>.log` (named in the done line).
    pub log_shown: String,
    pub raw: RawMode,
    /// The deck writes a file of a name of its own (`.savebias`, `.wave`): a batch runs it on the
    /// coordinator, a worker never names a path here. Not sent.
    pub writes: bool,
    /// The deck's text when it is in no file. Not sent as such, it goes as the deck's file.
    pub text: Option<std::sync::Arc<[u8]>>,
}

/// Where the contents of a file come from that a worker asks for.
pub enum Source {
    File(PathBuf),
    Text(std::sync::Arc<[u8]>),
}

fn utf8(p: &Path) -> io::Result<String> {
    p.to_str().map(str::to_string).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{}: not a UTF-8 path", p.display()),
        )
    })
}

/// The bundle of `deck` (coordinator side): its include structure recorded, every input
/// hashed. `args` are the deck process's options; `lib_dirs` the `--lib` directories and
/// `dialect` the `--dialect` among them (the include structure depends on both: the worker's
/// loader must find every file the coordinator's loader opened). An error (missing deck, unreadable include, non-UTF-8 path) means the deck runs
/// locally, where it reports the error as in any run.
pub fn plan(
    deck: &Path,
    args: &[String],
    lib_dirs: &[PathBuf],
    dialect: Option<fs_front::library::Dialect>,
    raw: RawMode,
) -> io::Result<Bundle> {
    let fo = fs_front::FrontOptions {
        lib_dirs: lib_dirs.to_vec(),
        dialect,
        ..fs_front::FrontOptions::default()
    };
    plan_with(deck, args, &fo, raw)
}

/// [`plan`] with all options of the loader.
pub fn plan_with(
    deck: &Path,
    args: &[String],
    fo: &fs_front::FrontOptions,
    raw: RawMode,
) -> io::Result<Bundle> {
    let inputs = fs_front::input_files(deck, fo)?;
    let mut hashed: BTreeMap<PathBuf, ([u8; 32], u64)> = BTreeMap::new();
    let mut files: Vec<VFile> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for (opened, canon) in &inputs.opened {
        if !seen.insert(opened.clone()) {
            continue;
        }
        let (sha, size) = match hashed.get(canon) {
            Some(h) => *h,
            // the deck's text that is in no file ([`fs_front::Swaps::text`])
            None if opened == deck && fo.swaps.text.is_some() => {
                let t = fo.swaps.text.as_deref().unwrap_or_default();
                let sha = crate::wire::copy_hashed(&mut &t[..], &mut io::sink(), t.len() as u64)?;
                (sha, t.len() as u64)
            }
            None => {
                let mut f = std::fs::File::open(opened)?;
                let size = f.metadata()?.len();
                let sha = crate::wire::copy_hashed(&mut f, &mut io::sink(), size)?;
                hashed.insert(canon.clone(), (sha, size));
                (sha, size)
            }
        };
        files.push(VFile {
            opened: utf8(opened)?,
            canonical: utf8(canon)?,
            sha,
            size,
        });
    }
    let mut resolved = Vec::with_capacity(inputs.resolved.len());
    for (t, from, to) in &inputs.resolved {
        let to = match to {
            Some(p) => Some(utf8(p)?),
            None => None,
        };
        resolved.push((t.clone(), utf8(from)?, to));
    }
    Ok(Bundle {
        deck: utf8(deck)?,
        args: args.to_vec(),
        files,
        resolved,
        log_shown: utf8(&deck.with_extension("log"))?,
        raw,
        writes: inputs.writes,
        text: fo.swaps.text.clone(),
    })
}

/// The content hash of a deck's inputs (e, fs-py `plan()`): sha256 over each distinct
/// input file's (by canonical path) sha256 and size (u64 LE), in load order (first opening).
/// Equal for two decks whose deck and include files have the same bytes in the same load
/// order; paths, options and the spec are not part of it.
pub fn content_hash(b: &Bundle) -> [u8; 32] {
    let mut h = crate::wire::Sha256::default();
    let mut seen = std::collections::HashSet::new();
    for f in &b.files {
        if seen.insert(f.canonical.as_str()) {
            h.update(&f.sha);
            h.update(&f.size.to_le_bytes());
        }
    }
    h.finish()
}

fn enc_resolved(e: &mut Enc, r: &[(String, String, Option<String>)]) {
    e.u32(r.len() as u32);
    for (t, f, to) in r {
        e.str(t).str(f);
        match to {
            Some(p) => e.u8(1).str(p),
            None => e.u8(0),
        };
    }
}

fn dec_resolved(d: &mut Dec<'_>) -> io::Result<Vec<(String, String, Option<String>)>> {
    let n = d.u32()? as usize;
    let mut v = Vec::with_capacity(n.min(d.rest() / 9));
    for _ in 0..n {
        let (t, f) = (d.str()?, d.str()?);
        let to = match d.u8()? {
            0 => None,
            1 => Some(d.str()?),
            _ => return Err(bad("resolution flag")),
        };
        v.push((t, f, to));
    }
    Ok(v)
}

impl Bundle {
    pub fn encode(&self, e: &mut Enc) {
        e.str(&self.deck).strs(&self.args);
        e.u32(self.files.len() as u32);
        for f in &self.files {
            e.str(&f.opened).str(&f.canonical).sha(&f.sha).u64(f.size);
        }
        enc_resolved(e, &self.resolved);
        e.str(&self.log_shown).u8(self.raw.code());
    }

    pub fn decode(d: &mut Dec<'_>) -> io::Result<Bundle> {
        let (deck, args) = (d.str()?, d.strs()?);
        let n = d.u32()? as usize;
        let mut files = Vec::with_capacity(n.min(d.rest() / 48));
        for _ in 0..n {
            files.push(VFile {
                opened: d.str()?,
                canonical: d.str()?,
                sha: d.sha()?,
                size: d.u64()?,
            });
        }
        let resolved = dec_resolved(d)?;
        let (log_shown, raw) = (d.str()?, RawMode::from_code(d.u8()?)?);
        Ok(Bundle {
            deck,
            args,
            files,
            resolved,
            log_shown,
            raw,
            writes: false,
            text: None,
        })
    }

    /// The contents of `f`, a file of this bundle.
    pub fn source(&self, f: &VFile) -> Source {
        match &self.text {
            Some(t) if f.opened == self.deck => Source::Text(t.clone()),
            _ => Source::File(PathBuf::from(&f.opened)),
        }
    }

    /// The distinct blobs (hash, size) of the bundle.
    pub fn blobs(&self) -> Vec<([u8; 32], u64)> {
        let mut m = BTreeMap::new();
        for f in &self.files {
            m.insert(f.sha, f.size);
        }
        m.into_iter().collect()
    }

    /// The deck process's replay description on a worker host: blobs at `blob(sha)`, outputs
    /// into `out_dir`.
    pub fn run_spec(&self, out_dir: &Path, blob: impl Fn(&[u8; 32]) -> PathBuf) -> RunSpec {
        RunSpec {
            files: self
                .files
                .iter()
                .map(|f| {
                    (
                        f.opened.clone(),
                        f.canonical.clone(),
                        blob(&f.sha).to_string_lossy().into_owned(),
                    )
                })
                .collect(),
            resolved: self.resolved.clone(),
            out_dir: out_dir.to_string_lossy().into_owned(),
            log_shown: self.log_shown.clone(),
        }
    }
}

/// The hidden option that makes a deck process replay a [`RunSpec`] file (a worker host's
/// deck processes only).
pub const RUN_FLAG: &str = "--remote-run";

/// The exit code of a deck process whose failure is the worker host's (an I/O error, a replay
/// miss): the coordinator runs the deck elsewhere instead of reporting it.
pub const HOST_FAIL: i32 = 75;

/// A worker host's description for one deck process ([`RUN_FLAG`] file): the replay table
/// with local blob paths, the output directory, the coordinator's log path.
#[derive(Debug, Clone, PartialEq)]
pub struct RunSpec {
    /// (path as opened, canonical, local content file).
    pub files: Vec<(String, String, String)>,
    pub resolved: Vec<(String, String, Option<String>)>,
    pub out_dir: String,
    pub log_shown: String,
}

impl RunSpec {
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut e = Enc::default();
        e.u32(self.files.len() as u32);
        for (a, b, c) in &self.files {
            e.str(a).str(b).str(c);
        }
        enc_resolved(&mut e, &self.resolved);
        e.str(&self.out_dir).str(&self.log_shown);
        e.0
    }

    pub fn from_bytes(b: &[u8]) -> io::Result<RunSpec> {
        let mut d = Dec(b);
        let n = d.u32()? as usize;
        let mut files = Vec::with_capacity(n.min(d.rest() / 12));
        for _ in 0..n {
            files.push((d.str()?, d.str()?, d.str()?));
        }
        let resolved = dec_resolved(&mut d)?;
        let (out_dir, log_shown) = (d.str()?, d.str()?);
        Ok(RunSpec {
            files,
            resolved,
            out_dir,
            log_shown,
        })
    }

    /// The deck process's [`RemoteIo`].
    pub fn remote_io(&self) -> RemoteIo {
        let mut v = fs_front::vfs::Vfs::default();
        for (a, b, c) in &self.files {
            v.add_file(a.clone(), b.clone(), PathBuf::from(c));
        }
        for (t, f, to) in &self.resolved {
            v.add_resolution(t.clone(), f.clone(), to.clone());
        }
        RemoteIo {
            vfs: Arc::new(v),
            out_dir: PathBuf::from(&self.out_dir),
            log_shown: PathBuf::from(&self.log_shown),
        }
    }
}

/// `b` (an output `deck.<ext>`) with the parts that differ between two runs of the same deck
/// blanked, for comparing two hosts' results: the raw's `Date:` line, the log's `Start Time`
/// and `elapsed time` lines (both UTF-16LE text, the raw's binary part kept byte-exact), the
/// OS word of the log's program line ([`os_free_line`]), and in stats.json the walls
/// (`wall_s`, `*_wall_s`) and the T2-attach timing counters ([`STATS_MASKED`]).
/// Everything else is compared as bytes.
pub fn masked(ext: &str, b: &[u8]) -> Vec<u8> {
    let ext = ext_kind(ext);
    match ext {
        "raw" | "log" => mask_u16_lines(b, ext),
        "stats.json" => {
            let mut s = b.to_vec();
            for k in STATS_MASKED {
                s = blank_values(&s, format!("\"{k}\": ").as_bytes());
            }
            s
        }
        _ => b.to_vec(),
    }
}

/// The stats.json keys whose values [`masked`] blanks: `wall_s` and the other walls, the counters that
/// depend on when LU=auto's background T2 compile attaches ([`crate::engine::TIMING_COUNTERS`])
/// and `lu_jit_errors` (a compile only fails if it is started, which
/// is timing-dependent the same way; fs-py's `NONDETERMINISTIC_STATS`). Two hosts'
/// identical runs differ there.
const STATS_MASKED: [&str; 10] = [
    "wall_s",
    "load_wall_s",
    "sim_wall_s",
    "meas_wall_s",
    "output_wall_s",
    crate::engine::TIMING_COUNTERS[0],
    crate::engine::TIMING_COUNTERS[1],
    crate::engine::TIMING_COUNTERS[2],
    crate::engine::TIMING_COUNTERS[3],
    "lu_jit_errors",
];

/// `s` with the value after every occurrence of `key` (`"name": `, up to the next `,`, `}` or
/// newline) removed; the key itself stays.
fn blank_values(s: &[u8], key: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.windows(key.len()).position(|w| w == key) {
        out.extend_from_slice(&rest[..i + key.len()]);
        rest = &rest[i + key.len()..];
        let end = rest
            .iter()
            .position(|c| matches!(c, b',' | b'}' | b'\n'))
            .unwrap_or(rest.len());
        rest = &rest[end..];
    }
    out.extend_from_slice(rest);
    out
}

/// Whether [`masked`] removes this line (its text without the newline) of a `raw` header or a
/// `log`.
pub fn masked_line(ext: &str, l: &str) -> bool {
    match ext_kind(ext) {
        "raw" => l.starts_with("Date:"),
        // (whether a model was fitted or found depends on the runs before, like the times)
        "log" => {
            l.starts_with("Start Time")
                || l.contains("elapsed time")
                || l.contains(fs_sparam::stored::CACHED)
                // said before a long fit
                || l.contains("the fit") && l.contains(". Shorter: ")
        }
        _ => false,
    }
}

/// Every OS word [`fs_out::log::OS_NAME`] can be.
const OS_NAMES: [&str; 5] = ["MacOS", "Windows", "Linux", "WebAssembly", "unknown OS"];

/// The code-unit range of the OS word in a `log`'s program line (`fastspice 1.0.2
/// (FSSPEC-2) for MacOS`; LTspice's `LTspice 17.2.4 for MacOS`), the only OS-dependent text in
/// the outputs: two hosts on different OSes write the same results with different program
/// lines. Only the OS word (` for <OS>`) is masked, the version stays compared.
fn program_os_span(units: &[u16]) -> Option<(usize, usize)> {
    let t = String::from_utf16(units).ok()?;
    let body = t.trim_end_matches('\r');
    if !body.is_ascii() || !(body.starts_with("fastspice ") || body.starts_with("LTspice ")) {
        return None;
    }
    OS_NAMES.iter().find_map(|os| {
        let k = body.strip_suffix(os)?.strip_suffix(" for ")?.len();
        Some((k, body.len()))
    })
}

/// One UTF-16LE line `b` (with or without its newline) of an output `ext` as two hosts' results
/// are compared: a `log`'s program line without its OS word ([`program_os_span`]), any other
/// line as it is.
pub fn os_free_line<'a>(ext: &str, b: &'a [u8]) -> std::borrow::Cow<'a, [u8]> {
    if ext_kind(ext) != "log" {
        return b.into();
    }
    let units: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != u16::from(b'\n'))
        .collect();
    match program_os_span(&units) {
        Some((i, j)) => [&b[..2 * i], &b[2 * j..]].concat().into(),
        None => b.into(),
    }
}

/// The text of one UTF-16LE line (`b` without or with its newline; a lone odd byte ignored).
pub fn u16_text(b: &[u8]) -> String {
    let units: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .take_while(|&u| u != u16::from(b'\n'))
        .collect();
    String::from_utf16_lossy(&units)
}

/// UTF-16LE lines of `b` (code units kept exactly) with the lines [`masked_line`] matches
/// removed and the program line without its OS word ([`os_free_line`]); for a `raw`, only up
/// to a `Binary:` or `Values:` line, the rest kept as bytes.
fn mask_u16_lines(b: &[u8], ext: &str) -> Vec<u8> {
    let header = ext == "raw";
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i + 1 < b.len() {
        let mut j = i;
        while j + 1 < b.len() && !(b[j] == b'\n' && b[j + 1] == 0) {
            j += 2;
        }
        let end = (j + 2).min(b.len());
        let units: Vec<u16> = b[i..j.min(b.len())]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let line = String::from_utf16_lossy(&units);
        if !masked_line(ext, &line) {
            out.extend_from_slice(&os_free_line(ext, &b[i..end]));
        }
        i = end;
        if header && (line.starts_with("Binary:") || line.starts_with("Values:")) {
            break;
        }
    }
    out.extend_from_slice(&b[i.min(b.len())..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::job::{self, Opts, StepJobs};
    use crate::par::MemBudget;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("fs-bundle-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        fs_front::library::canonical(&d)
    }

    fn opts() -> Opts {
        Opts {
            mode: crate::engine::Mode::Run,
            spec: fs_spec::SpecVersion::LATEST,
            raw_double: false,
            write_raw: true,
            raw_stream: None,
            snp: None,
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
        }
    }

    fn run(deck: &Path, o: &Opts) -> (Vec<u8>, String) {
        let budget = MemBudget::new(job::DEFAULT_JOBS_MEM);
        let sj = StepJobs {
            threads: 1,
            budget: &budget,
            deck_lease: false,
            admit: None,
            procs: None,
            replay: false,
        };
        let mut err = Vec::new();
        let s = job::run_batch_with(deck, o, &sj, &mut err).expect("run");
        (err, s.log.display().to_string())
    }

    /// A deck whose text is in no file, only its path is given. Its folder is that of the
    /// path; table, hashes and circuit are those of the same text in a file.
    #[test]
    fn a_deck_from_memory() {
        let dir = tmp("memory");
        std::fs::write(dir.join("d.lib"), ".model DX D(Is=1e-12)\n").unwrap();
        let text = "* t\n.lib d.lib\nV1 a 0 1\nR1 a b 1k\nD1 b 0 DX\n.op\n.end\n";
        let (file, none) = (dir.join("a.net"), dir.join("b.net"));
        std::fs::write(&file, text).unwrap();
        let mut o = opts();
        o.swaps.text = Some(text.as_bytes().into());
        let fo = fs_front::FrontOptions {
            swaps: o.swaps.clone(),
            ..Default::default()
        };
        let a = plan_with(
            &file,
            &[],
            &fs_front::FrontOptions::default(),
            RawMode::Drop,
        )
        .unwrap();
        let b = plan_with(&none, &[], &fo, RawMode::Drop).unwrap();
        let sums = |b: &Bundle| b.files.iter().map(|f| (f.sha, f.size)).collect::<Vec<_>>();
        assert_eq!((sums(&a).len(), sums(&a)), (2, sums(&b)));
        let c = |p: &Path, o: &Opts| job::load_run(p, o).map(|d| format!("{:?}", d.circuits));
        let (a, b) = (c(&file, &opts()), c(&none, &o));
        assert_eq!(a.unwrap(), b.unwrap().replace("b.net", "a.net"));
        assert!(matches!(c(&none, &opts()), Err(job::JobError::Io(_))) && !none.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn masks() {
        let u = |s: &str| -> Vec<u8> { s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() };
        let mut a = u("Title: x\nDate: Mon 1\nBinary:\n");
        a.extend_from_slice(&[1, 0, 10, 0, 7]);
        let mut b = u("Title: x\nDate: Tue 2\nBinary:\n");
        b.extend_from_slice(&[1, 0, 10, 0, 7]);
        assert_eq!(masked("raw", &a), masked("raw", &b));
        let mut c = b.clone();
        *c.last_mut().unwrap() = 8;
        assert_ne!(masked("raw", &a), masked("raw", &c));
        assert_eq!(
            masked(
                "log",
                &u("x\nStart Time: 1\nTotal elapsed time: 0.1 seconds.\n")
            ),
            u("x\n")
        );
        assert_eq!(
            masked("stats.json", b"{\"a\": 1, \"wall_s\": 0.25, \"b\": 2}"),
            b"{\"a\": 1, \"wall_s\": , \"b\": 2}".to_vec()
        );
        // The LU=auto T2-attach counters (wall-clock dependent) are blanked wherever
        // they occur (total and per step); every other counter stays compared
        let st = |c: u64, r: u64, e: u64, it: u64| {
            format!(
                "{{\"wall_s\": 0.{c}, \"lu_iterations\": {it}, \"lu_t2_iterations\": {c}, \
                 \"lu_jit_compiles\": {c}, \"lu_jit_errors\": {e}, \"lu_step_reused\": {r}, \
                 \"lu_step_cache_hits\": {r}, \"steps\": [{{\"lu_jit_compiles\": {c}, \
                 \"lu_iterations\": {it}}}]}}\n"
            )
            .into_bytes()
        };
        assert_eq!(
            masked("stats.json", &st(0, 3, 0, 9)),
            masked("stats.json", &st(2, 1, 1, 9))
        );
        assert_ne!(
            masked("stats.json", &st(0, 3, 0, 9)),
            masked("stats.json", &st(0, 3, 0, 8))
        );
        assert_eq!(RawMode::parse("keep"), Some(RawMode::Keep));
        assert_eq!(RawMode::parse("zstd"), None);
    }

    /// A deck with a relative include, a backslash/case-mismatched include, an absolute
    /// include and a missing one, planned on the coordinator, sent through the wire encoding and
    /// replayed from a content-addressed cache in another directory: stderr (warnings with
    /// file:line paths), the done line's log path and every output are those of the local run.
    #[test]
    fn replay_is_the_local_run() {
        let mut kinds = replay(".hb 1Meg order=3 wave save", &[]);
        kinds.extend(replay(".tran 0 5u save", &[]));
        // the two decks write every kind
        assert!(OUTPUT_EXTS.iter().all(|x| kinds.contains(x)), "{kinds:?}");
    }

    /// The files that cards name go to the worker with the deck.
    #[test]
    fn data_files_travel_with_the_deck() {
        let step = ("models/v.txt", &b"1k\n2k ; two\n"[..]);
        replay(
            ".step param q file=Models/V.txt\n.param q=1\nR7 b 0 {q}\n.op",
            &[step],
        );
        // a sound file is no text: its bytes travel as they are
        let mut wav = b"RIFF\x28\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        wav.extend([0xe8, 3, 0, 0, 0xd0, 7, 0, 0, 2, 0, 16, 0]);
        wav.extend(b"data\x04\0\0\0\0\0\xff\x7f");
        replay(
            "V7 c 0 wavefile=x.wav\nR7 c 0 1k\n.meas m MAX V(c)\n.tran 2m",
            &[("x.wav", &wav)],
        );
    }

    /// A deck that writes files of its own names runs here, not on another machine.
    #[test]
    fn decks_that_write_files_stay() {
        let t = tmp("writes");
        let deck = t.join("top.net");
        for (card, want) in [
            ("", false),
            (".savebias b.nds", true),
            (".wave o.wav 16 8k V(a)", true),
        ] {
            let text = format!("* t\nV1 a 0 1\nR1 a 0 1k\n.tran 1m\n{card}\n.end\n");
            std::fs::write(&deck, text).unwrap();
            let b = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
            assert_eq!(b.writes, want, "{card}");
        }
    }

    /// The outputs that a run with `card` writes; `files`: what the card names.
    fn replay(card: &str, files: &[(&str, &[u8])]) -> Vec<&'static str> {
        let t = tmp(&format!("replay{}", files.len()));
        let d = t.join("d");
        std::fs::create_dir_all(d.join("models")).unwrap();
        std::fs::write(d.join("models/Opamp.LIB"), "R2 a b 1k\n+\n").unwrap();
        std::fs::write(d.join("r.inc"), "R9 b 0 1k\n").unwrap();
        std::fs::write(t.join("abs.inc"), "R8 a 0 2k\n").unwrap();
        for (name, bytes) in files {
            std::fs::write(d.join(name), bytes).unwrap();
        }
        let deck = d.join("top.net");
        std::fs::write(
            &deck,
            format!(
                "* top\n+ orphan\n.include r.inc\n.lib MODELS\\opamp.lib\n.include {}\n.include nothere.inc\nV1 a 0 SINE(0 1 1Meg)\n{card}\n.end\n",
                t.join("abs.inc").display()
            ),
        )
        .unwrap();
        // the missing include declines the deck locally: drop it for the run comparison but keep
        // its resolution in a second plan to check misses are recorded as `None`
        let b0 = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
        assert!(
            b0.resolved
                .iter()
                .any(|(t, _, r)| t == "nothere.inc" && r.is_none())
        );
        let text = std::fs::read_to_string(&deck)
            .unwrap()
            .replace(".include nothere.inc\n", "");
        std::fs::write(&deck, text).unwrap();
        let b = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
        assert_eq!(b.blobs().len(), 4 + files.len());
        let mut e = Enc::default();
        b.encode(&mut e);
        let b2 = Bundle::decode(&mut Dec(&e.0)).unwrap();
        assert_eq!(b, b2);

        let (err_local, log_local) = run(&deck, &opts());
        let outs_local: Vec<(&str, Vec<u8>)> = OUTPUT_EXTS
            .iter()
            .filter_map(|x| Some((*x, std::fs::read(deck.with_extension(x)).ok()?)))
            .collect();
        for (x, _) in &outs_local {
            std::fs::remove_file(deck.with_extension(x)).unwrap();
        }

        // the worker host: blobs by hash, outputs in their own directory
        let cache = t.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        for f in &b2.files {
            std::fs::copy(&f.opened, cache.join(crate::wire::hex(&f.sha))).unwrap();
        }
        let out = t.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let spec = b2.run_spec(&out, |s| cache.join(crate::wire::hex(s)));
        let spec = RunSpec::from_bytes(&spec.to_bytes()).unwrap();
        // the coordinator's files are gone: only the replay table can answer
        std::fs::rename(&d, t.join("moved")).unwrap();
        let o = Opts {
            remote: Some(Arc::new(spec.remote_io())),
            ..opts()
        };
        let (err_remote, log_remote) = run(Path::new(&b2.deck), &o);
        assert!(!o.remote.as_ref().unwrap().vfs.missed());
        assert_eq!(
            String::from_utf8_lossy(&err_remote),
            String::from_utf8_lossy(&err_local)
        );
        assert!(String::from_utf8_lossy(&err_local).contains("top.net"));
        assert_eq!(log_remote, log_local);
        for (x, l) in &outs_local {
            let r = std::fs::read(out.join(format!("deck.{x}"))).unwrap();
            assert_eq!(masked(x, &r), masked(x, l), "{x}");
        }
        std::fs::remove_dir_all(&t).ok();
        outs_local.iter().map(|o| o.0).collect()
    }

    /// A worker returns every output of an FRA deck (`.fra` with three devices, one
    /// disabled): the files the worker sends ([`outputs_in`] of its output directory) are the
    /// local run's outputs, the FRA raws included, byte-equal up to [`masked`]; and a new run
    /// first removes stale FRA raws but not a non-FRA file of the same name form.
    #[test]
    fn worker_returns_the_fra_raws() {
        let t = tmp("fra");
        let d = t.join("d");
        std::fs::create_dir_all(&d).unwrap();
        let deck = d.join("two.net");
        let src = fs_spec::manifest_dir!().join("../../tests/decks/fra/fra_c_two.net");
        std::fs::copy(&src, &deck).unwrap();
        let b = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
        run(&deck, &opts());
        let local = outputs_in(&d, "two");
        let exts: Vec<&str> = local.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(
            exts,
            [
                "log",
                "raw",
                "stats.json",
                "fra_1.raw",
                "fra_2.raw",
                "fra_3.raw"
            ]
        );
        for (x, _) in &local {
            assert!(is_output_ext(x), "{x}");
        }
        let bytes: Vec<Vec<u8>> = local.iter().map(|x| std::fs::read(&x.1).unwrap()).collect();

        // clear_outputs: the FRA raws go (also one of a device the deck no longer has), a file
        // of the FRA name form that is no FRA raw stays
        std::fs::copy(d.join("two.fra_1.raw"), d.join("two.fra_old.raw")).unwrap();
        std::fs::write(
            d.join("two.fra_x.raw"),
            "Title: x\nPlotname: Transient Analysis\n",
        )
        .unwrap();
        job::clear_outputs(&deck, &opts()).unwrap();
        let left: Vec<String> = outputs_in(&d, "two").into_iter().map(|x| x.0).collect();
        assert_eq!(left, ["fra_x.raw"]);

        // the worker host
        let cache = t.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        for f in &b.files {
            std::fs::copy(&f.opened, cache.join(crate::wire::hex(&f.sha))).unwrap();
        }
        let out = t.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let spec = b.run_spec(&out, |s| cache.join(crate::wire::hex(s)));
        let o = Opts {
            remote: Some(Arc::new(spec.remote_io())),
            ..opts()
        };
        run(Path::new(&b.deck), &o);
        let remote = outputs_in(&out, "deck");
        let rexts: Vec<&str> = remote.iter().map(|x| x.0.as_str()).collect();
        assert_eq!(rexts, exts);
        for ((x, p), l) in remote.iter().zip(&bytes) {
            let r = std::fs::read(p).unwrap();
            assert_eq!(masked(x, &r), masked(x, l), "{x}");
        }
        std::fs::remove_dir_all(&t).ok();
    }

    /// `--dialect` changes the include structure (an ngspice `.control` block is the control
    /// language, an LTspice deck reads its `.include`): the coordinator plans with the run's
    /// dialect, so the worker's loader finds every file it opens in the bundle.
    #[test]
    fn plan_follows_the_dialect() {
        use fs_front::library::Dialect;
        let t = tmp("dialect");
        std::fs::write(t.join("ctl.inc"), "R9 a 0 1k\n").unwrap();
        let deck = t.join("top.net");
        std::fs::write(
            &deck,
            "* top\n.control\n.include ctl.inc\n.endc\nV1 a 0 1\nR1 a 0 1k\n.op\n.end\n",
        )
        .unwrap();
        let has_inc = |b: &Bundle| b.files.iter().any(|f| f.opened.ends_with("ctl.inc"));
        let auto = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
        let lt = plan(&deck, &[], &[], Some(Dialect::LtSpice), RawMode::Fetch).unwrap();
        assert!(
            !has_inc(&auto),
            "auto-detected ngspice: .control is not read"
        );
        assert!(has_inc(&lt), "--dialect ltspice: the .include is read");
        for (b, d) in [(&auto, None), (&lt, Some(Dialect::LtSpice))] {
            let cache = t.join("cache");
            std::fs::create_dir_all(&cache).unwrap();
            for f in &b.files {
                std::fs::copy(&f.opened, cache.join(crate::wire::hex(&f.sha))).unwrap();
            }
            let out = t.join("out");
            std::fs::create_dir_all(&out).unwrap();
            let spec = b.run_spec(&out, |s| cache.join(crate::wire::hex(s)));
            let io = spec.remote_io();
            let _ = job::load_with(Path::new(&b.deck), &[], d, Some(io.vfs.clone()));
            assert!(!io.vfs.missed(), "dialect {d:?}: worker missed a file");
        }
        std::fs::remove_dir_all(&t).ok();
    }

    /// A Verilog-A deck (`.hdl`): fs-va reads the source outside the replay table, so the
    /// coordinator keeps the deck (plan refuses), and a worker given such a deck anyway reports a
    /// host failure (vfs miss) instead of reading its own file system.
    #[test]
    fn hdl_decks_stay_on_the_coordinator() {
        let t = tmp("hdl");
        std::fs::write(
            t.join("rva.va"),
            "`include \"disciplines.vams\"\nmodule rva(a, b);\n  inout a, b;\n  \
             electrical a, b;\n  parameter real r = 1k;\n  analog I(a, b) <+ V(a, b) / r;\n\
             endmodule\n",
        )
        .unwrap();
        let deck = t.join("top.net");
        std::fs::write(
            &deck,
            "va\n.hdl \"rva.va\"\n.model r2k rva r=2k\nV1 1 0 1\nN1 1 0 r2k\n.op\n.end\n",
        )
        .unwrap();
        let e = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap_err();
        assert!(e.to_string().contains(".hdl"), "{e}");
        // the same deck without the .hdl card plans; replayed with the card put back, it misses
        std::fs::write(&deck, "va\nV1 1 0 1\nR1 1 0 1k\n.op\n.end\n").unwrap();
        let b = plan(&deck, &[], &[], None, RawMode::Fetch).unwrap();
        let cache = t.join("cache");
        std::fs::create_dir_all(&cache).unwrap();
        for f in &b.files {
            std::fs::copy(&f.opened, cache.join(crate::wire::hex(&f.sha))).unwrap();
        }
        let hdl_deck = "va\n.hdl \"rva.va\"\nV1 1 0 1\nR1 1 0 1k\n.op\n.end\n";
        let sha = cache.join(crate::wire::hex(&b.files[0].sha));
        std::fs::write(&sha, hdl_deck).unwrap();
        let out = t.join("out");
        std::fs::create_dir_all(&out).unwrap();
        let io = b
            .run_spec(&out, |s| cache.join(crate::wire::hex(s)))
            .remote_io();
        let r = job::load_with(Path::new(&b.deck), &[], None, Some(io.vfs.clone()));
        assert!(r.is_err());
        assert!(io.vfs.missed());
        std::fs::remove_dir_all(&t).ok();
    }
}
