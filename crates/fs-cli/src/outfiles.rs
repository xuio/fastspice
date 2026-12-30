//! The files that cards name themselves: `.savebias` and `.wave`. A point makes their bytes, the run
//! writes them when it has succeeded.

use std::path::{Path, PathBuf};

use fs_ir::files::{Bias, SaveBias, WaveOut};
use fs_ir::pcm::PcmWriter;
use fs_ir::{Analysis, Circuit, UnknownKind};
use fs_out::fmt::c_g;

use crate::job::{JobError, is_deck};

/// How LTspice begins the file.
const BIAS_HEAD: &str = "* .SAVEBIAS from circuit:";
/// Names on one line of the file.
const PER_LINE: usize = 5;

/// A finished file: the name on the card and its bytes.
pub type OutFile = (String, Vec<u8>);

/// Where the file `name` of a card lies: relative names start at the deck's folder.
fn target(deck: &Path, name: &str) -> PathBuf {
    let name = fs_front::library::separators(name);
    deck.parent().unwrap_or(Path::new("")).join(name)
}

/// Before the run: no file of a card is another file of the user. A name whose folder does not
/// exist (a deck of another computer) gets no file: the names and a line for each.
pub(crate) fn check(deck: &Path, c: &Circuit) -> Result<Vec<(String, String)>, JobError> {
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut without = Vec::new();
    let bias = c.savebias.iter().map(|s| (".savebias", &s.file, None));
    let waves = c.waves.iter().map(|w| (".wave", &w.file, Some(w)));
    for (card, name, wave) in bias.chain(waves) {
        let p = target(deck, name);
        let bad = |why: &str| {
            Err(JobError::Usage(format!(
                "{card} {name}: {} {why}",
                p.display()
            )))
        };
        if seen.iter().any(|q| is_deck(q, &p) || *q == p) {
            return bad("is written by two cards");
        }
        let own = if wave.is_some() { is_wave } else { is_bias };
        if p.exists() && (is_deck(&p, deck) || !own(&head(&p))) {
            return bad(&format!(
                "exists and is no {card} file: it would be overwritten"
            ));
        }
        if let (Some(w), Some(Analysis::Tran { tstop, tstart, .. })) = (wave, c.analyses.first()) {
            let align = w.cols.len() as f64 * f64::from(w.bits.div_ceil(8));
            if (tstop - tstart) * f64::from(w.rate) * align > 4e9 {
                return bad("would have more than 4 GB, the most that the format can hold");
            }
        }
        let dir = p.parent().filter(|d| !d.as_os_str().is_empty());
        if !dir.unwrap_or(Path::new(".")).is_dir() {
            let line =
                format!("WARNING: {card} {name}: no file is written: its folder does not exist");
            without.push((name.clone(), line));
        }
        seen.push(p);
    }
    Ok(without)
}

/// The first bytes of a file; of one that cannot be read a text that is no head.
fn head(p: &Path) -> Vec<u8> {
    use std::io::Read;
    let mut head = Vec::new();
    match std::fs::File::open(p).and_then(|f| f.take(64).read_to_end(&mut head)) {
        Ok(_) => head,
        Err(_) => b"?".to_vec(),
    }
}

/// An empty file, or one that begins as [`text`] does, in one of the two encodings.
fn is_bias(head: &[u8]) -> bool {
    let h: Vec<u8> = head.iter().copied().filter(|&b| b != 0).collect();
    h.is_empty() || h.starts_with(BIAS_HEAD.as_bytes())
}

fn is_wave(head: &[u8]) -> bool {
    head.is_empty() || (head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WAVE"))
}

/// Writes the files of a finished run, without those that [`check`] named.
pub(crate) fn write(
    deck: &Path,
    files: &[OutFile],
    without: &[(String, String)],
) -> Result<(), JobError> {
    let named = |f: &&OutFile| without.iter().any(|w| w.0 == f.0);
    for (name, bytes) in files.iter().filter(|f| !named(f)) {
        let p = target(deck, name);
        std::fs::write(&p, bytes).map_err(|e| JobError::Io(format!("{}: {e}", p.display())))?;
    }
    Ok(())
}

/// The files of the `.savebias` cards that a point has, and a line for each one it should have.
pub(crate) fn bias(c: &Circuit, kept: &[Bias]) -> (Vec<OutFile>, Vec<String>) {
    let (mut files, mut lines) = (Vec::new(), Vec::new());
    for (k, s) in c.savebias.iter().enumerate().filter(|(_, s)| s.now) {
        match kept.iter().find(|b| b.card == k) {
            Some(b) => files.push((s.file.clone(), encode(&text(c, s, b)))),
            None => lines.push(format!(
                "NOTICE: .savebias {}: no file is written: {}",
                s.file,
                match (s.time, s.dc[0]) {
                    (Some(t), _) if t > 0.0 => "the run has no time point from time= on",
                    (_, Some(_)) => "the sweep has no point near DC1=",
                    _ => "the run has no operating point",
                }
            )),
        }
    }
    (files, lines)
}

/// A `.wave` card during a run. Sample `k` lies at the start of the written rows + k / rate, on
/// the straight line between two time points (LTspice 17.2.4, which takes no time point for it).
pub(crate) struct WaveTap {
    card: usize,
    rate: f64,
    names: Vec<String>,
    cols: Vec<usize>,
    out: PcmWriter,
    start: f64,
    /// Samples so far.
    n: u64,
    /// The last row.
    t: f64,
    v: Vec<f64>,
}

/// The `.wave` cards whose files this point writes.
pub(crate) fn taps(c: &Circuit) -> Vec<WaveTap> {
    (c.waves.iter().enumerate())
        .filter(|(_, w)| w.now)
        .map(|(card, w)| WaveTap {
            card,
            rate: f64::from(w.rate),
            names: w.cols.clone(),
            cols: vec![],
            out: writer(w),
            start: 0.0,
            n: 0,
            t: 0.0,
            v: vec![],
        })
        .collect()
}

fn writer(w: &WaveOut) -> PcmWriter {
    PcmWriter::new(w.cols.len() as u16, w.rate, w.bits)
}

impl WaveTap {
    /// The rows start (again).
    pub fn begin(&mut self, columns: &[String]) {
        // (every name is a column: fs-core has checked them)
        let at = |n: &String| columns.iter().position(|c| c.to_lowercase() == *n);
        self.cols = self.names.iter().filter_map(at).collect();
        self.out.clear();
        self.n = 0;
        self.v.clear();
    }

    /// A row of the run; `from`: where the written rows start.
    pub fn row(&mut self, from: f64, t: f64, values: &[f64]) {
        if self.v.is_empty() {
            self.start = if from.is_finite() { from } else { t };
        }
        loop {
            let at = self.start + self.n as f64 / self.rate;
            if at > t {
                break;
            }
            for (i, &c) in self.cols.iter().enumerate() {
                let v = values[c];
                self.out.push(match self.v.get(i) {
                    Some(v0) if at < t => v0 + (at - self.t) * ((v - v0) / (t - self.t)),
                    _ => v,
                });
            }
            self.n += 1;
        }
        self.t = t;
        self.v.clear();
        self.v.extend(self.cols.iter().map(|&c| values[c]));
    }
}

/// The files of the `.wave` cards of a point, and a line for each one that is missing or was cut
/// at full scale.
pub(crate) fn waves(c: &Circuit, taps: Vec<WaveTap>) -> (Vec<OutFile>, Vec<String>) {
    let (mut files, mut lines) = (Vec::new(), Vec::new());
    if taps.is_empty() {
        for w in c.waves.iter().filter(|w| w.now) {
            lines.push(format!(
                "NOTICE: .wave {}: no file is written: only a .tran has one",
                w.file
            ));
        }
    }
    for mut tap in taps {
        // the end of the run is a sample, also when its time was rounded up
        let at = tap.start + tap.n as f64 / tap.rate;
        if at - tap.t < 1e-6 / tap.rate {
            tap.v.iter().for_each(|&v| tap.out.push(v));
        }
        let w = &c.waves[tap.card];
        if tap.out.clipped > 0 {
            lines.push(format!(
                "WARNING: .wave {}: {} samples lie beyond +-1 V or +-1 A and are cut there (the \
                 largest is {}): scale the trace with a B source",
                w.file,
                tap.out.clipped,
                c_g(tap.out.peak, 4)
            ));
        }
        files.push((w.file.clone(), tap.out.finish()));
    }
    (files, lines)
}

/// The text as LTspice 17.2.4 writes it: the nodes of the netlist with 10 digits.
fn text(c: &Circuit, s: &SaveBias, b: &Bias) -> String {
    let mut t = format!("{BIAS_HEAD} {}\n", c.title);
    if let Some(v) = s.temp {
        t.push_str(&format!("* temp={}\n", c_g(v + 273.15, 6)));
    }
    if let Some(n) = s.step {
        t.push_str(&format!("* step={n}\n"));
    }
    t.push('\n');
    if let Some(v) = b.time {
        t.push_str(&format!("* time={}\n", c_g(v, 6)));
    }
    let names = fs_core::node_names(c);
    let nodes = (c.unknowns.iter().zip(&b.x).zip(names))
        .filter(|((u, x), n)| {
            u.kind == UnknownKind::Node && x.is_finite() && !n.contains([' ', '(', ')', '=', ','])
        })
        .map(|((_, x), n)| format!(" V({n})={}", c_g(*x, 10)));
    for (i, v) in nodes.enumerate() {
        t.push_str(match i {
            0 => ".nodeset",
            i if i % PER_LINE == 0 => "\n+",
            _ => "",
        });
        t.push_str(&v);
    }
    t.push('\n');
    t
}

/// Plain ASCII, which every program reads; other names need LTspice's own UTF-16.
fn encode(t: &str) -> Vec<u8> {
    if t.is_ascii() {
        t.as_bytes().to_vec()
    } else {
        t.encode_utf16().flat_map(u16::to_le_bytes).collect()
    }
}
