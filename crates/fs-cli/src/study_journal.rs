//! The run journal of a study, `NAME.runs.jsonl`: one JSON object per line, a header first, then
//! every run in the order of the study's plan. It is the result file and the restart point:
//! - the bytes depend on the study only, not on `--jobs`, the machine or the time;
//! - the same command again takes the finished runs from it ([`Journal::next_recorded`]) and adds
//!   the rest. A line that was cut off when the program was killed is removed first;
//! - it is written only next to the same inputs: another deck, study file, option or program
//!   version is an error that names what changed. A file that is no journal is never touched.
//!
//! Numbers are written as the shortest decimal that reads back as the same double, so a journal
//! loses no bit; `inf` and `nan` are texts.

use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use fs_analysis::json;
use fs_out::meas::eval::Num;
use fs_out::plot::C64;
use serde_json::Value as Json;

use crate::job::Opts;
use crate::study_file::exit;
use crate::wire;

/// First field of every journal.
const FORMAT: &str = "fastspice-runs-1";

/// What a journal belongs to. Everything here must be the same for a restart.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    /// `tol` or `opt`.
    pub study: String,
    /// The program: version and source identity.
    pub engine: String,
    /// The inputs (study file, deck, includes): name as written, SHA-256 of the bytes in hex.
    pub files: Vec<(String, String)>,
    /// What else decides the runs (seed, number of boards, `max_steps`, ...), as text.
    pub options: Vec<(String, String)>,
    /// Not every input could be listed: the journal can be written, but not gone on with.
    pub partial: bool,
}

impl Header {
    pub fn new(study: &str) -> Header {
        Header {
            study: study.into(),
            engine: format!("{} {}", fs_out::PRODUCT_VERSION, crate::SOURCE_HASH),
            files: Vec::new(),
            options: Vec::new(),
            partial: false,
        }
    }

    pub fn file(&mut self, name: &str, bytes: &[u8]) {
        // the same name on every platform
        let name = name.replace('\\', "/");
        self.files.push((name, wire::hex(&wire::sha256(bytes))));
    }

    pub fn option(&mut self, name: &str, value: impl std::fmt::Display) {
        self.options.push((name.into(), value.to_string()));
    }

    /// The deck and everything it includes. Names are as seen from `dir`; a file elsewhere (a
    /// library folder) is named without its path, which differs between machines. The names do not
    /// depend on the folder the program was started from: the journal goes on from any other.
    pub fn deck_inputs(&mut self, dir: &Path, deck: &Path, o: &Opts) -> Result<(), String> {
        let list = |e: std::io::Error| format!("{}: {e}", deck.display());
        let fo = fs_front::FrontOptions {
            lib_dirs: o.lib_dirs.clone(),
            dialect: o.dialect,
            swaps: o.swaps.clone(),
            ..Default::default()
        };
        let files = match fs_front::input_files(deck, &fo) {
            Ok(i) => i.opened,
            // a Verilog-A deck: its sources are not listed, so a change of them would go unseen
            Err(e) if e.kind() == ErrorKind::Unsupported => {
                self.partial = true;
                vec![(deck.to_path_buf(), deck.to_path_buf())]
            }
            Err(e) => return Err(list(e)),
        };
        let here = Some(dir).filter(|d| !d.as_os_str().is_empty());
        let full = std::path::absolute(here.unwrap_or(Path::new("."))).ok();
        let mut seen = std::collections::HashSet::new();
        for (path, canonical) in files {
            if !seen.insert(canonical) {
                continue;
            }
            let bytes = match &o.swaps.text {
                Some(t) if path == deck => t.to_vec(),
                _ => std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?,
            };
            let below = |d: Option<&Path>| d.and_then(|d| path.strip_prefix(d).ok());
            let inside = below(here).or_else(|| below(full.as_deref()));
            let name = match inside {
                Some(p) => p.to_string_lossy().into_owned(),
                None if path.is_relative() => path.to_string_lossy().into_owned(),
                None => path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned(),
            };
            // two libraries of one name in different folders
            let used = |n: &str| self.files.iter().any(|f| f.0 == n);
            let mut unique = name.clone();
            let mut k = 2;
            while used(&unique) {
                unique = format!("{name}#{k}");
                k += 1;
            }
            self.file(&unique, &bytes);
        }
        Ok(())
    }

    /// The options of the engine that change results.
    pub fn engine_options(&mut self, o: &Opts) {
        self.option("spec", o.spec.name());
        if let Some(d) = o.dialect {
            self.option("dialect", format!("{d:?}"));
        }
        for (k, v) in &o.options {
            self.option(&format!("option {k}"), v);
        }
    }

    fn line(&self) -> String {
        let pairs = |l: &[(String, String)]| {
            (l.iter())
                .fold(json::Obj::new(), |o, (k, v)| o.str(k, v))
                .finish()
        };
        json::Obj::new()
            .str("format", FORMAT)
            .str("study", &self.study)
            .str("engine", &self.engine)
            .raw("files", pairs(&self.files))
            .raw("options", pairs(&self.options))
            .finish()
    }

    /// What differs from the header line `old`, in words.
    fn changes(&self, old: &Json) -> Vec<String> {
        let text = |v: &Json, k: &str| v[k].as_str().unwrap_or("").to_string();
        let mut out = Vec::new();
        if text(old, "study") != self.study {
            out.push(format!("it belongs to a study `{}`", text(old, "study")));
        }
        if text(old, "engine") != self.engine {
            out.push(format!(
                "it was made by another version ({}, this is {})",
                text(old, "engine"),
                self.engine
            ));
        }
        for (key, new, what) in [
            ("files", &self.files, "file"),
            ("options", &self.options, "option"),
        ] {
            let none = serde_json::Map::new();
            let old = old[key].as_object().unwrap_or(&none);
            for (k, v) in new {
                match old.get(k).and_then(Json::as_str) {
                    Some(o) if o == v => {}
                    Some(_) if what == "file" => out.push(format!("{k} has changed")),
                    Some(o) => out.push(format!("{k} was {o} and is {v} now")),
                    None => out.push(format!("the {what} {k} is new")),
                }
            }
            for k in old.keys().filter(|k| !new.iter().any(|(n, _)| n == *k)) {
                out.push(format!("the {what} {k} is no longer used"));
            }
        }
        out
    }
}

/// The value of a `.meas` in a run, or why there is none.
pub type Value = Result<Num, String>;

/// The `.meas` values of one `.step` point of the deck.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Point {
    /// Swept names and values; empty without `.step`.
    pub step: Vec<(String, f64)>,
    pub values: Vec<(String, Value)>,
}

/// One run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    /// Its number, from 0 without gaps.
    pub run: u64,
    /// The part of the study it was made for (`nominal`, `mc`, `budget`, `search`, ...).
    pub kind: String,
    /// The board or design it belongs to, where one takes several runs.
    pub board: Option<u64>,
    /// The operating condition, counted from 0.
    pub condition: Option<u64>,
    /// The parts exchanged in it (`D1=BAT54`); `None`: those of the deck.
    pub alternative: Option<String>,
    /// The changed values as typed into the deck (15 digits).
    pub set: Vec<(String, f64)>,
    /// `ok`, `limit`, `missing`, `failed`, `stopped`.
    pub status: String,
    /// Why it is not `ok`.
    pub reason: String,
    pub points: Vec<Point>,
    /// Notices and warnings of the run.
    pub notices: Vec<String>,
}

fn num(v: f64) -> String {
    if v.is_finite() {
        json::num(v)
    } else if v.is_nan() {
        json::str("nan")
    } else {
        json::str(if v > 0.0 { "inf" } else { "-inf" })
    }
}

fn read_num(v: &Json) -> Option<f64> {
    match v.as_str() {
        Some("nan") => Some(f64::NAN),
        Some("inf") => Some(f64::INFINITY),
        Some("-inf") => Some(f64::NEG_INFINITY),
        Some(_) => None,
        None => v.as_f64(),
    }
}

impl Entry {
    /// The line of the journal, without its end.
    pub fn to_line(&self) -> String {
        let nums = |l: &[(String, f64)]| {
            // a list of pairs: the order counts, and a name may come twice
            json::arr(
                l.iter()
                    .map(|(k, v)| format!("[{},{}]", json::str(k), num(*v))),
            )
        };
        let value = |v: &Value| match v {
            Ok(Num::R(x)) => num(*x),
            Ok(Num::C(z)) => format!("[{},{}]", num(z.re), num(z.im)),
            Err(m) => json::Obj::new().str("missing", m).finish(),
        };
        let mut o = json::Obj::new()
            .raw("run", self.run.to_string())
            .str("kind", &self.kind);
        if let Some(b) = self.board {
            o = o.raw("board", b.to_string());
        }
        if let Some(c) = self.condition {
            o = o.raw("condition", c.to_string());
        }
        if let Some(a) = &self.alternative {
            o = o.str("alternative", a);
        }
        o = o.raw("set", nums(&self.set)).str("status", &self.status);
        if !self.reason.is_empty() {
            o = o.str("reason", &self.reason);
        }
        o = o.raw(
            "points",
            json::arr(self.points.iter().map(|p| {
                let mut o = json::Obj::new();
                if !p.step.is_empty() {
                    o = o.raw("step", nums(&p.step));
                }
                let v = p.values.iter();
                o.raw(
                    "values",
                    json::arr(v.map(|(k, v)| format!("[{},{}]", json::str(k), value(v)))),
                )
                .finish()
            })),
        );
        if !self.notices.is_empty() {
            o = o.raw(
                "notices",
                json::arr(self.notices.iter().map(|n| json::str(n))),
            );
        }
        o.finish()
    }

    pub fn from_line(line: &str) -> Option<Entry> {
        fn text(v: &Json) -> Option<String> {
            v.as_str().map(str::to_string)
        }
        /// `[[name, value], ...]`; a missing list is empty.
        fn pairs<T>(v: &Json, f: impl Fn(&Json) -> Option<T>) -> Option<Vec<(String, T)>> {
            let Some(l) = v.as_array() else {
                return v.is_null().then(Vec::new);
            };
            l.iter()
                .map(|p| match p.as_array()?.as_slice() {
                    [k, v] => Some((text(k)?, f(v)?)),
                    _ => None,
                })
                .collect()
        }
        fn value(v: &Json) -> Option<Value> {
            Some(match v {
                Json::Object(o) => Err(text(o.get("missing")?)?),
                Json::Array(z) => match z.as_slice() {
                    [re, im] => Ok(Num::C(C64 {
                        re: read_num(re)?,
                        im: read_num(im)?,
                    })),
                    _ => return None,
                },
                v => Ok(Num::R(read_num(v)?)),
            })
        }
        let v: Json = serde_json::from_str(line).ok()?;
        let optional = |k: &str| match &v[k] {
            Json::Null => Some(None),
            n => n.as_u64().map(Some),
        };
        Some(Entry {
            run: v["run"].as_u64()?,
            kind: text(&v["kind"])?,
            board: optional("board")?,
            condition: optional("condition")?,
            alternative: v["alternative"].as_str().map(str::to_string),
            set: pairs(&v["set"], read_num)?,
            status: text(&v["status"])?,
            reason: v["reason"].as_str().unwrap_or("").to_string(),
            points: (v["points"].as_array()?.iter())
                .map(|p| {
                    Some(Point {
                        step: pairs(&p["step"], read_num)?,
                        values: pairs(&p["values"], value)?,
                    })
                })
                .collect::<Option<_>>()?,
            notices: (v["notices"].as_array().into_iter().flatten())
                .map(text)
                .collect::<Option<_>>()?,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JournalError {
    /// The file is there and is not the journal of this study.
    Other(String),
    Io(String),
}

impl JournalError {
    pub fn exit_code(&self) -> i32 {
        match self {
            JournalError::Other(_) => exit::USAGE,
            JournalError::Io(_) => exit::IO,
        }
    }
}

impl std::fmt::Display for JournalError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JournalError::Other(m) | JournalError::Io(m) => f.write_str(m),
        }
    }
}

/// `dir/filter.toml` -> `dir/filter.runs.jsonl`.
pub fn path_for(study_file: &Path) -> PathBuf {
    study_file.with_extension("runs.jsonl")
}

/// Whether the journal at `path` can be gone on with for the study `head`; `None`: there is no
/// file. A file that is no journal, or that of another kind of study, is an error.
pub fn belongs(path: &Path, head: &Header) -> Result<Option<bool>, JournalError> {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(path, e)),
    };
    // killed while the header was written
    if head.line().as_bytes().starts_with(&bytes) {
        return Ok(Some(true));
    }
    let old: Option<Json> = (bytes.split(|b| *b == b'\n').next())
        .and_then(|l| serde_json::from_slice(l).ok())
        .filter(|h: &Json| h["format"].as_str() == Some(FORMAT));
    match old {
        Some(h) if h["study"].as_str() == Some(&head.study) => {
            Ok(Some(!head.partial && head.changes(&h).is_empty()))
        }
        _ => Err(JournalError::Other(format!(
            "{} is there and belongs to something else; it is left as it is. Move it away or \
             rename the study file",
            path.display()
        ))),
    }
}

/// Whether the journal at `path` was made with this option of the engine.
pub fn has_option(path: &Path, key: &str, value: &str) -> bool {
    let line = std::fs::File::open(path).and_then(|f| {
        let mut l = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(f), &mut l).map(|_| l)
    });
    let head = (line.ok()).and_then(|l| serde_json::from_str::<Json>(&l).ok());
    head.is_some_and(|h| h["options"][format!("option {key}")].as_str() == Some(value))
}

/// The inputs and all runs of a journal, for reading only (`--run`, `--print`).
pub fn read(path: &Path) -> Result<Vec<Entry>, JournalError> {
    let text = std::fs::read(path).map_err(|e| io_error(path, e))?;
    let (_, runs, _) = split(path, &text)?;
    Ok(runs)
}

/// [`read`], if the journal was made from the same inputs by the same program. Its options may
/// differ.
pub fn read_for(path: &Path, head: &Header) -> Result<Vec<Entry>, JournalError> {
    let text = std::fs::read(path).map_err(|e| io_error(path, e))?;
    let (mut old, runs, _) = split(path, &text)?;
    let same = Header {
        options: Vec::new(),
        ..head.clone()
    };
    old["options"] = Json::Null;
    let changes = same.changes(&old);
    if changes.is_empty() {
        return Ok(runs);
    }
    Err(JournalError::Other(format!(
        "{} belongs to other inputs: {}",
        path.display(),
        changes.join("; ")
    )))
}

/// The runs of a journal of `study`, whatever they were made from: they may give an order, never a result.
pub fn read_any(path: &Path, study: &str) -> Vec<Entry> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let mut lines = text.lines();
    let head: Option<Json> = lines.next().and_then(|l| serde_json::from_str(l).ok());
    match head.is_some_and(|h| h["format"] == FORMAT && h["study"] == study) {
        true => lines.filter_map(Entry::from_line).collect(),
        false => Vec::new(),
    }
}

fn io_error(path: &Path, e: std::io::Error) -> JournalError {
    JournalError::Io(format!("{}: {e}", path.display()))
}

/// Header, runs and the length of the complete lines.
fn split(path: &Path, bytes: &[u8]) -> Result<(Json, Vec<Entry>, usize), JournalError> {
    let foreign = || {
        JournalError::Other(format!(
            "{} is there and is no run journal; it is left as it is. Move it away or rename the \
             study file",
            path.display()
        ))
    };
    let good = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    let text = std::str::from_utf8(&bytes[..good]).map_err(|_| foreign())?;
    let mut lines = text.lines();
    let head: Json = (lines.next())
        .and_then(|l| serde_json::from_str(l).ok())
        .filter(|h: &Json| h["format"].as_str() == Some(FORMAT))
        .ok_or_else(foreign)?;
    let mut runs = Vec::new();
    for (i, l) in lines.enumerate() {
        match Entry::from_line(l).filter(|e| e.run == i as u64) {
            Some(e) => runs.push(e),
            None => {
                return Err(JournalError::Other(format!(
                    "{}:{}: this line is damaged; --restart starts the study over",
                    path.display(),
                    i + 2
                )));
            }
        }
    }
    Ok((head, runs, good))
}

/// The journal of a running study.
pub struct Journal {
    path: PathBuf,
    file: File,
    recorded: VecDeque<Entry>,
    /// Number of the next run.
    next: u64,
}

/// Unlocks: the lock belongs to the open file, and a process this one is just starting holds a
/// copy of it until its `exec`; closing our copy alone would leave the journal locked that long.
impl Drop for Journal {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

impl Journal {
    /// Opens the journal at `path` for the study `head`, or starts it. `restart`: an existing
    /// journal is started over whatever it holds (but only a journal).
    pub fn open(path: &Path, head: &Header, restart: bool) -> Result<Journal, JournalError> {
        let err = |e| io_error(path, e);
        let mut file = (OpenOptions::new().read(true).write(true).create(true))
            .truncate(false)
            .open(path)
            .map_err(err)?;
        // two studies at once would mix their lines; some file systems have no locks
        if let Err(std::fs::TryLockError::WouldBlock) = file.try_lock() {
            return Err(JournalError::Other(format!(
                "{} is in use: the same study is running",
                path.display()
            )));
        }
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).map_err(err)?;
        let line = head.line();
        let mut j = Journal {
            path: path.to_path_buf(),
            file,
            recorded: VecDeque::new(),
            next: 0,
        };
        // killed while the header was written: a start of our own line, nothing else
        if (line.as_bytes()).starts_with(&bytes) {
            bytes.clear();
        }
        let mut keep = 0;
        if !bytes.is_empty() {
            match split(path, &bytes) {
                Ok((old, runs, good)) => {
                    let mut changes = head.changes(&old);
                    if head.partial {
                        changes.push("the .hdl sources of the deck are not watched".into());
                    }
                    if changes.is_empty() && !restart {
                        j.recorded = runs.into();
                        keep = good;
                    } else if !restart {
                        return Err(JournalError::Other(format!(
                            "{} holds the runs of another study: {}. --restart starts over",
                            path.display(),
                            changes.join("; ")
                        )));
                    }
                }
                // damaged, but ours
                Err(_) if restart && is_journal(&bytes) => {}
                Err(e) => return Err(e),
            }
        }
        j.file.set_len(keep as u64).map_err(err)?;
        j.file.seek(SeekFrom::End(0)).map_err(err)?;
        if keep == 0 {
            j.write(line)?;
        }
        Ok(j)
    }

    /// Runs that are recorded and not yet taken.
    pub fn recorded(&self) -> usize {
        self.recorded.len()
    }

    /// The next finished run of an earlier start. The caller compares it with its plan by
    /// [`Journal::same`].
    pub fn next_recorded(&mut self) -> Option<Entry> {
        let e = self.recorded.pop_front()?;
        self.next = e.run + 1;
        Some(e)
    }

    /// `Err` if the recorded run is not the one the plan has at this place.
    pub fn same(&self, e: &Entry, kind: &str, board: Option<u64>) -> Result<(), JournalError> {
        if e.kind == kind && e.board == board {
            return Ok(());
        }
        Err(JournalError::Other(format!(
            "{}: run {} is not the one this study has at this place; --restart starts over",
            self.path.display(),
            e.run
        )))
    }

    /// Adds a run; its number must be the next one. The line is with the system when this
    /// returns, so a crash of the program does not lose it.
    pub fn append(&mut self, e: &Entry) -> Result<(), JournalError> {
        if e.run != self.next || !self.recorded.is_empty() {
            return Err(JournalError::Other(format!(
                "internal: run {} was given to the journal in place of run {}",
                e.run, self.next
            )));
        }
        self.write(e.to_line())?;
        self.next += 1;
        Ok(())
    }

    fn write(&mut self, mut line: String) -> Result<(), JournalError> {
        line.push('\n');
        let r = self.file.write_all(line.as_bytes());
        r.map_err(|e| match e.kind() {
            ErrorKind::StorageFull => JournalError::Io(format!(
                "{}: the disk is full. The same command goes on from here once there is room",
                self.path.display()
            )),
            _ => io_error(&self.path, e),
        })
    }
}

/// The first line says so, whatever follows.
fn is_journal(bytes: &[u8]) -> bool {
    bytes.starts_with(format!("{{\"format\":\"{FORMAT}\"").as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Dir(PathBuf);
    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("fs-journal-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn head() -> Header {
        let mut h = Header::new("tol");
        h.file("sub\\a.cir", b"* deck");
        h.option("seed", 1);
        h
    }

    fn entry(run: u64) -> Entry {
        Entry {
            run,
            kind: "mc".into(),
            board: Some(run / 2),
            condition: Some(run % 2),
            alternative: (run % 2 == 1).then(|| "D1=\"x\"".into()),
            set: vec![
                ("r1".into(), 1012.3 + run as f64),
                ("x1.c2".into(), 1e-9 / 3.0),
            ],
            status: "limit".into(),
            reason: "gain = 1 \"dB\"\tat\n\\".into(),
            points: vec![
                Point {
                    step: vec![("temp".into(), -40.0)],
                    values: vec![
                        ("a".into(), Ok(Num::R(0.1 + 0.2))),
                        ("b".into(), Err("the condition is never met".into())),
                        (
                            "c".into(),
                            Ok(Num::C(C64 {
                                re: -0.0,
                                im: f64::NEG_INFINITY,
                            })),
                        ),
                        ("d".into(), Ok(Num::R(5e-324))),
                    ],
                },
                Point::default(),
            ],
            notices: vec!["µ".into()],
        }
    }

    #[test]
    fn a_line_loses_nothing() {
        let e = entry(3);
        let l = e.to_line();
        assert!(!l.contains('\n'));
        let back = Entry::from_line(&l).unwrap();
        assert_eq!(back, e);
        // also the sign of zero, which == does not see
        assert_eq!(back.to_line(), l);
        let plain = Entry {
            kind: "nominal".into(),
            status: "ok".into(),
            ..Entry::default()
        };
        assert_eq!(
            plain.to_line(),
            r#"{"run":0,"kind":"nominal","set":[],"status":"ok","points":[]}"#
        );
        assert_eq!(Entry::from_line(&plain.to_line()).unwrap(), plain);
    }

    #[test]
    fn restart_goes_on_after_the_last_complete_line() {
        let d = Dir::new("restart");
        let p = d.0.join("a.runs.jsonl");
        let mut j = Journal::open(&p, &head(), false).unwrap();
        for i in 0..4 {
            j.append(&entry(i)).unwrap();
        }
        assert!(j.append(&entry(9)).is_err());
        // the same study twice at a time
        let e = Journal::open(&p, &head(), false).err().unwrap();
        assert!(e.to_string().contains("is in use"), "{e}");
        drop(j);
        let whole = std::fs::read(&p).unwrap();
        let ends: Vec<usize> = (whole.iter().enumerate())
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i + 1)
            .collect();
        // killed at any byte: the finished lines stay, and the file ends as before
        for cut in [
            0,
            5,
            ends[0] - 1,
            ends[0],
            ends[1] + 7,
            ends[2] - 1,
            ends[4],
        ] {
            std::fs::write(&p, &whole[..cut]).unwrap();
            let mut j = Journal::open(&p, &head(), false).unwrap();
            let want = ends.iter().filter(|e| **e <= cut).count().saturating_sub(1);
            assert_eq!(j.recorded(), want, "cut {cut}");
            let mut n = 0;
            while let Some(e) = j.next_recorded() {
                assert_eq!(e, entry(n));
                j.same(&e, "mc", Some(n / 2)).unwrap();
                assert!(j.same(&e, "budget", Some(n / 2)).is_err());
                n += 1;
            }
            for i in n..4 {
                j.append(&entry(i)).unwrap();
            }
            drop(j);
            assert_eq!(std::fs::read(&p).unwrap(), whole, "cut {cut}");
        }
        assert_eq!(read(&p).unwrap().len(), 4);
    }

    /// A copy of the open file, as a process being started holds it, does not keep the lock.
    #[test]
    fn a_closed_journal_is_free_at_once() {
        let d = Dir::new("lock");
        let p = d.0.join("a.runs.jsonl");
        let j = Journal::open(&p, &head(), false).unwrap();
        let copy = j.file.try_clone().unwrap();
        drop(j);
        Journal::open(&p, &head(), false).unwrap();
        drop(copy);
    }

    #[test]
    fn only_the_same_study_and_only_a_journal() {
        let d = Dir::new("other");
        let p = d.0.join("a.runs.jsonl");
        let mut j = Journal::open(&p, &head(), false).unwrap();
        j.append(&entry(0)).unwrap();
        drop(j);
        let mut h = Header::new("tol");
        h.file("sub/a.cir", b"* other deck");
        h.file("b.lib", b"");
        h.option("seed", 2);
        let e = Journal::open(&p, &h, false).err().unwrap();
        assert_eq!(e.exit_code(), 2);
        let e = e.to_string();
        for want in [
            "sub/a.cir has changed",
            "the file b.lib is new",
            "seed was 1 and is 2 now",
        ] {
            assert!(e.contains(want), "{e}");
        }
        // refused: nothing was changed
        assert_eq!(Journal::open(&p, &head(), false).unwrap().recorded(), 1);
        assert_eq!(Journal::open(&p, &h, true).unwrap().recorded(), 0);
        assert_eq!(read(&p).unwrap().len(), 0);
        // a damaged line in the middle
        let mut t = std::fs::read_to_string(&p).unwrap();
        t.push_str("{}\n");
        std::fs::write(&p, &t).unwrap();
        let e = Journal::open(&p, &h, false).err().unwrap().to_string();
        assert!(e.contains(":2: this line is damaged"), "{e}");
        assert_eq!(Journal::open(&p, &h, true).unwrap().recorded(), 0);
        // somebody else's file, also with --restart
        for text in ["my notes\n", "no line end", "{\"format\":\"x\"}\n", "\n"] {
            std::fs::write(&p, text).unwrap();
            for restart in [false, true] {
                let e = Journal::open(&p, &head(), restart).err().unwrap();
                assert!(e.to_string().contains("is no run journal"), "{e}");
                assert_eq!(std::fs::read_to_string(&p).unwrap(), text);
            }
        }
    }
}
