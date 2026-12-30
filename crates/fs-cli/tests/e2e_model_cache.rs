//! End to end: fitted models kept between runs (fs-cli `model_cache`). Every test has its own folder;
//! all others run with the cache off (`.cargo/config.toml`).

mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use common::tmp_tag;
use fs_spec::OutputTimeout;

const CACHED: &str = "taken from the model cache";

struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-modelcache-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn models(&self) -> PathBuf {
        self.0.join("cache").join("models")
    }
    fn entries(&self) -> Vec<PathBuf> {
        let all = std::fs::read_dir(self.models());
        (all.into_iter().flatten().flatten().map(|e| e.path())).collect()
    }
    fn deck(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(format!("{name}.net")), text).unwrap();
    }
    fn start(&self, folder: &Path, args: &[&str]) -> Output {
        Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", "--raw-double"])
            .args(args)
            .env("FASTSPICE_MODEL_CACHE", folder)
            .current_dir(&self.0)
            .output_timeout()
            .expect("spawn fastspice")
    }
    /// Runs decks with the cache in `folder`.
    fn run(&self, folder: &Path, args: &[&str]) -> Output {
        let o = self.start(folder, args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        o
    }
    /// The messages of a run that fails.
    fn refused(&self, folder: &Path, deck: &str) -> String {
        let o = self.start(folder, &[deck]);
        assert!(!o.status.success(), "{deck}");
        String::from_utf8_lossy(&o.stderr).into_owned()
    }
    /// `fastspice snp`: exit code and what it prints.
    fn snp(&self, folder: &Path, args: &[&str]) -> (i32, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("snp")
            .args(args)
            .env("FASTSPICE_MODEL_CACHE", folder)
            .current_dir(&self.0)
            .output_timeout()
            .expect("spawn fastspice");
        let text = [o.stdout, o.stderr].concat();
        (
            o.status.code().unwrap(),
            String::from_utf8_lossy(&text).into_owned(),
        )
    }
    fn log(&self, name: &str) -> String {
        let b = std::fs::read(self.0.join(format!("{name}.log"))).unwrap();
        let u: Vec<u16> = b
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&u)
    }
    /// The `.raw` without its date.
    fn raw(&self, name: &str) -> Vec<u8> {
        let b = std::fs::read(self.0.join(format!("{name}.raw"))).unwrap();
        let wide = |t: &str| -> Vec<u8> { t.encode_utf16().flat_map(u16::to_le_bytes).collect() };
        let find = |b: &[u8], t: &[u8]| b.windows(t.len()).position(|w| w == t).unwrap();
        let a = find(&b, &wide("Date:"));
        let e = a + find(&b[a..], &wide("\n"));
        [&b[..a], &b[e..]].concat()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// One line and one file, whose fits take longer than what is not worth an entry.
const LINE: &str = "* line
V1 s 0 PULSE(0 1 0.1n 50p 50p 1n)
R1 s a 50
W1 a 0 b 0 N=1 L=0.1 RLGCMODEL=m
.model m W MODELTYPE=RLGC N=1 Lo=0.35u Co=130p Ro=6 Go=0 Rs=1.1m Gd=9p
R2 b 0 50
.tran 3n
.end
";
const FILTER: &str = "L1 a m 8n Rser=0.4
C1 m 0 3p Rser=0.2
R1 m 0 700
L2 m b 5n Rser=0.3
C2 b 0 2p Rser=0.5
";

fn with_file(d: &Dir) -> &'static str {
    let make = format!(
        "* make\nV1 a 0 AC 1\n{FILTER}R9 b 0 50\n.net I(R9) V1\n.ac lin 6000 1meg 6g\n.end\n"
    );
    d.deck("part", &make);
    d.run(Path::new("off"), &["part.net", "--snp"]);
    assert!(d.0.join("part.s2p").exists());
    "* file
V1 s 0 PULSE(0 1 0.1n 100p 100p 1n)
R1 s a 50
.snp F \"part.s2p\"
X1 a b F
R2 b 0 50
.tran 3n
.end
"
}

/// The log but for the line about the cache and the times.
fn keep(t: &str) -> Vec<String> {
    let changes = |l: &&str| !l.contains(CACHED) && !l.contains("elapsed");
    let lines = t.lines().filter(changes);
    lines
        .filter(|l| !l.starts_with("Start Time"))
        .map(str::to_string)
        .collect()
}

/// A low pass whose answer comes a little before its cause from 3 GHz on: no model meets it within
/// 0.01.
fn early_answer(d: &Dir, name: &str) {
    let mut text = String::from("# MHZ S RI R 50\n");
    for k in 0..=2000 {
        let f = 0.003 * f64::from(k);
        let q = 0.7 / (1.0 + f * f / 25.0);
        let a = if f > 3.0 { 0.01 * (f - 3.0) } else { 0.0 };
        let (re, im) = (
            q + a * fs_libm::cos(20.0 * f),
            -q * f / 5.0 + a * fs_libm::sin(20.0 * f),
        );
        text += &format!("{} 0.1 0 {re} {im} {re} {im} 0.1 0\n", 3 * k);
    }
    std::fs::write(d.0.join(name), text).unwrap();
}

/// What the reader warns about is in the log, on the terminal once per deck, and in the output of
/// `fastspice snp` and `analyze sparam`, with and without a stored model.
#[test]
fn warnings_of_the_reader() {
    let d = Dir::new();
    let rows = "100 0.1 0 0.5 0 0.5 0 0.1 0\n500 0.1 0 0.5 0 0.5 0 0.1 0\n1000 0.1 0 0.5 0 0.5 0 0.1 0\n2000 0.1 0 0.5 0 0.5 0 0.1 0\n";
    let heading = "!MHZ\tS11(MAG/ANG)\tS21(MAG/ANG)\tS12(MAG/ANG)\tS22(MAG/ANG)";
    for (name, head, text) in [
        (
            "unit",
            format!("# HZ S MA R 50\n{heading}"),
            "line 2: the option line says Hz, the column heading says MHz: read as Hz (100 Hz to 2 kHz)",
        ),
        (
            "text",
            "! x\n!# Hz S RI R 50".to_string(),
            "line 2: there is no option line; the text \"# Hz S RI R 50\" in this comment is used",
        ),
    ] {
        let file = format!("{name}.s2p");
        std::fs::write(d.0.join(&file), format!("{head}\n{rows}")).unwrap();
        let full = format!("WARNING: S-parameter file {file}: {text}");
        for what in [
            ".ac lin 3 100 2k",
            ".tran 1m",
            ".tran 1m\n.step param r list 40 50 60",
        ] {
            let deck = format!(
                "* x\n.param r=50\nV1 s 0 AC 1 SIN(0 1 1k)\nR1 s a {{r}}\n.snp F \"{file}\"\nX1 a b F\nR2 b 0 50\n{what}\n.end\n"
            );
            d.deck("deck", &deck);
            let o = d.run(&d.models(), &["deck.net"]);
            let err = String::from_utf8_lossy(&o.stderr);
            assert_eq!(err.matches(&full).count(), 1, "{what}: {err}");
            let log = d.log("deck");
            assert!(log.contains(&full), "{what}: {log}");
        }
        for _ in 0..2 {
            let (code, out) = d.snp(&d.models(), &[&file, "-o", "x.lib"]);
            assert!(code == 0 && out.contains(text), "{out}");
        }
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "sparam", &file])
            .current_dir(&d.0)
            .output_timeout()
            .unwrap();
        let err = String::from_utf8_lossy(&o.stderr);
        let line = format!("fastspice analyze: WARNING: {file}: {text}");
        assert!(o.status.success() && err.contains(&line), "{err}");
    }
}

/// The file of [`early_answer`]. The warning is there again with the stored model, and a card with another limit, whose verdict
/// is another one, does not get that model.
#[test]
fn warnings_and_limits_of_a_stored_model() {
    let d = Dir::new();
    early_answer(&d, "near.s2p");
    let deck = |name: &str, key: &str| {
        let card = format!(".snp F \"near.s2p\" {key}\nX1 a b F");
        let text = "* near\nV1 s 0 PULSE(0 1 0.1n 0.5n 0.5n 1n)\nR1 s a 50\nR2 b 0 300\n";
        d.deck(name, &format!("{text}{card}\n.tran 3n\n.end\n"));
        format!("{name}.net")
    };
    let near = deck("near", "");
    d.run(Path::new("off"), &[&near]);
    let (raw, log) = (d.raw("near"), d.log("near"));
    assert!(
        log.contains("WARNING") && log.contains("the model misses the data"),
        "{log}"
    );
    for again in [false, true] {
        d.run(&d.models(), &[&near]);
        assert_eq!(d.log("near").contains(CACHED), again, "{}", d.log("near"));
        assert_eq!(keep(&d.log("near")), keep(&log));
        assert!(d.raw("near") == raw);
    }
    for (k, (name, key)) in [("narrow", "maxerr=0.01"), ("gain", "active=1 maxerr=0.01")]
        .into_iter()
        .enumerate()
    {
        let file = deck(name, key);
        let e = d.refused(Path::new("off"), &file);
        assert!(e.contains("no model for .tran: fit error"), "{key}\n{e}");
        for _ in 0..2 {
            assert_eq!(d.refused(&d.models(), &file), e, "{key}");
            assert_eq!(d.entries().len(), k + 2, "{key}");
        }
    }
    // the first card still has its own
    d.run(&d.models(), &[&near]);
    assert!(d.log("near").contains(CACHED) && d.raw("near") == raw);

    // the warnings of the log are on stderr too, once however many points there are, and the
    // same with a stored model; the notices of the file are not
    let of_file = |t: &str, level: &str| -> Vec<String> {
        let head = format!("{level}: S-parameter file ");
        let own = |l: &str| Some(l.strip_prefix("fastspice: ").unwrap_or(l).to_string());
        (t.lines().filter_map(own))
            .filter(|l| l.starts_with(&head))
            .collect()
    };
    let steps = std::fs::read_to_string(d.0.join(&near)).unwrap();
    let steps = steps
        .replace("R2 b 0 300", "R2 b 0 {r}")
        .replace(".tran", ".step param r list 200 300 400\n.tran");
    d.deck("steps", &steps);
    let want = of_file(&log, "WARNING");
    assert!(want.iter().any(|l| l.contains("the model misses the data")));
    let off = PathBuf::from("off");
    for (folder, args) in [
        (&off, &["near.net"][..]),
        (&d.models(), &["near.net"]),
        (&d.models(), &["near.net", "--notices", "summary"]),
        (&off, &["steps.net"]),
        (&d.models(), &["steps.net", "-j", "3"]),
    ] {
        let o = d.run(folder, args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(of_file(&err, "WARNING"), want, "{args:?}\n{err}");
        assert!(of_file(&err, "NOTICE").is_empty(), "{args:?}\n{err}");
    }
    // several decks: each says it, whatever the number of processes
    let all = |jobs: &str| {
        d.run(&d.models(), &["near.net", "steps.net", "-j", jobs])
            .stderr
    };
    let one = all("1");
    assert_eq!(
        of_file(&String::from_utf8_lossy(&one), "WARNING"),
        [&want[..], &want[..]].concat()
    );
    assert_eq!(
        of_file(&String::from_utf8_lossy(&all("2")), "WARNING"),
        [&want[..], &want[..]].concat()
    );
}

/// A warning about a model that only a later `.step` point has is in the log and on stderr,
/// once, with that point; the others are as before. Each point also runs alone: what it says there
/// is what is expected here.
#[test]
fn warnings_of_later_step_points() {
    let d = Dir::new();
    early_answer(&d, "near.s2p");
    // singular value 1.02 at the low end: a wrong passive part, a right active one
    let mut over = String::from("# GHZ S RI R 50\n");
    for k in 0..=300 {
        let f = 0.02 * f64::from(k);
        let (re, im) = (0.9 / (1.0 + f * f / 4.0), -0.45 * f / (1.0 + f * f / 4.0));
        over += &format!("{f} 0.12 0 {re} {im} {re} {im} 0.12 0\n");
    }
    std::fs::write(d.0.join("over.s2p"), over).unwrap();
    let line = "* line\n.param p=@ q=1\nR9 b 0 {q*1meg}\nV1 s 0 PULSE(0 1 0.1n 100p 100p 1n)\nR1 s a 50\n\
                W1 a 0 b 0 N=1 L={p} fmax={1g/p} RLGCMODEL=m\n\
                .model m W MODELTYPE=RLGC N=1 Lo=0.35u Co=130p Ro=6 Rs=1.1m\n\
                R2 b 0 50\n.tran 3n\n.end\n";
    let file = "* near\n.param p=@ q=1\nR9 b 0 {q*1meg}\nV1 s 0 PULSE(0 1 0.1n 0.5n 0.5n 1n)\nR1 s a 50\n\
                .snp F \"FILE.s2p\" active={1-p} maxerr=0.05\nX1 a b F\nR2 b 0 300\n.tran 3n\n.end\n";
    let of_model = |t: &str| -> Vec<String> {
        let own = t
            .lines()
            .map(|l| l.strip_prefix("fastspice: ").unwrap_or(l));
        own.filter(|l| {
            l.starts_with("WARNING: lossy line ") || l.starts_with("WARNING: S-parameter file ")
        })
        .map(str::to_string)
        .collect()
    };
    let models = d.models();
    let (over, near) = (file.replace("FILE", "over"), file.replace("FILE", "near"));
    for (name, text, points) in [
        ("len", line, &["0.1", "0.3", "0.4"][..]),
        ("active", &over, &["0", "1"]),
        ("all", &near, &["0"]),
    ] {
        let mut want: Vec<String> = Vec::new();
        let mut later: Vec<(String, &str)> = Vec::new();
        for (k, p) in points.iter().enumerate() {
            d.deck("one", &text.replace('@', p));
            d.run(&models, &["one.net"]);
            for w in of_model(&d.log("one")) {
                if k == 0 {
                    want.push(w);
                } else if !want.contains(&w) {
                    later.push((w, p));
                }
            }
        }
        assert_eq!(later.is_empty(), name == "all", "{name}: {later:?}");
        // every value of p with two of q, which no model depends on
        let n = 2 * points.len();
        want.extend((later.iter()).map(|(w, p)| format!("{w} (.step p={p} q=1; 2 of {n} points)")));
        let mut list = ".step param q list 1 2\n.tran".to_string();
        if points.len() > 1 {
            list = format!(".step param p list {}\n{list}", points.join(" "));
        }
        d.deck(name, &text.replace('@', points[0]).replace(".tran", &list));
        let net = format!("{name}.net");
        let mut before: Option<(Vec<String>, Vec<u8>)> = None;
        for jobs in ["1", "4"] {
            let o = d.run(&models, &[&net, "-j", jobs]);
            let log = d.log(name);
            assert_eq!(of_model(&log), want, "{name} -j {jobs}\n{log}");
            let err = String::from_utf8_lossy(&o.stderr).into_owned();
            assert_eq!(of_model(&err), want, "{name} -j {jobs}\n{err}");
            let got = (keep(&log), d.raw(name));
            if let Some(b) = &before {
                assert!(got == *b, "{name}: -j 4 differs");
            }
            before = Some(got);
        }
    }
}

#[test]
fn second_run_takes_the_model_with_the_same_bits() {
    let d = Dir::new();
    for (k, (name, text)) in [("line", LINE), ("file", with_file(&d))]
        .into_iter()
        .enumerate()
    {
        d.deck(name, text);
        d.run(Path::new("off"), &[&format!("{name}.net")]);
        let (raw, log) = (d.raw(name), d.log(name));
        assert!(!log.contains(CACHED) && d.entries().len() == k, "{name}");
        d.run(&d.models(), &[&format!("{name}.net")]);
        assert!(
            d.raw(name) == raw && !d.log(name).contains(CACHED),
            "{name}"
        );
        assert_eq!(d.entries().len(), k + 1, "{name}: {:?}", d.entries());
        d.run(&d.models(), &[&format!("{name}.net")]);
        assert!(d.raw(name) == raw, "{name}");
        let again = d.log(name);
        assert!(again.contains(CACHED), "{name}:\n{again}");
        assert_eq!(keep(&again), keep(&log), "{name}");
    }
    // nothing in an entry names the file it came from
    for e in d.entries() {
        let b = std::fs::read(&e).unwrap();
        assert!(!b.windows(4).any(|w| w == b"part"), "{}", e.display());
    }
}

/// An entry of the cache for a file is a model file.
#[test]
fn model_file_instead_of_the_data() {
    let d = Dir::new();
    let text = with_file(&d);
    d.deck("deck", text);
    d.run(&d.models(), &["deck.net"]);
    let raw = d.raw("deck");
    // the file of the command is the entry of the run, wherever its model comes from; only the file knows
    // whether the data had noise parameters: after the head (8 + 4 + 4 bytes and the length) both have the
    // same model, then the entry ends with "not known", the file with "known: none", then the check sums
    let entry = std::fs::read(&d.entries()[0]).unwrap();
    let ends = |b: &[u8], tail: &[u64]| {
        let tail: Vec<u8> = tail.iter().flat_map(|v| v.to_le_bytes()).collect();
        let model = b[..b.len() - 32].strip_suffix(&tail[..]);
        (
            b[..16].to_vec(),
            model.expect("the noise at the end")[24..].to_vec(),
        )
    };
    for folder in [Path::new("off"), &d.models()] {
        let (code, text) = d.snp(folder, &["part.s2p", "-o", "part.fsmodel"]);
        assert!(code == 0 && !text.contains(CACHED), "{text}");
        let made = std::fs::read(d.0.join("part.fsmodel")).unwrap();
        assert!(
            ends(&made, &[1, 0]) == ends(&entry, &[0]),
            "{}",
            folder.display()
        );
    }
    // the same parts from the file and from its model, and no foreign file is replaced
    let parts = |from: &str| {
        let (code, text) = d.snp(Path::new("off"), &[from, "-o", "part.lib"]);
        assert_eq!(code, 0, "{text}");
        let t = std::fs::read_to_string(d.0.join("part.lib")).unwrap();
        let lines = t.lines().filter(|l| !l.starts_with('*'));
        lines.map(str::to_string).collect::<Vec<_>>()
    };
    assert_eq!(parts("part.s2p"), parts("part.fsmodel"));
    std::fs::write(d.0.join("mine.fsmodel"), "mine").unwrap();
    assert_eq!(
        d.snp(Path::new("off"), &["part.s2p", "-o", "mine.fsmodel"])
            .0,
        4
    );
    let off = Path::new("off");
    let text = text.replace("part.s2p", "part.fsmodel");
    d.deck("deck", &text);
    d.run(off, &["deck.net"]);
    assert!(d.raw("deck") == raw, "the same .tran bits");
    let log = d.log("deck");
    assert!(log.contains("part.fsmodel: a fitted model, order"), "{log}");
    assert!(!log.contains(CACHED), "{log}");
    // other analyses run, the keys of the fit do not go with it
    for a in [".op", ".ac dec 10 1meg 10g", ".noise V(b) V1 dec 5 1meg 5g"] {
        d.deck(
            "other",
            &text.replace(".tran 3n", a).replace("V1 s 0", "V1 s 0 AC 1"),
        );
        d.run(off, &["other.net"]);
    }
    for key in ["dc=open", "maxerr=0.05", "active=0", "active=1"] {
        d.deck(
            "bad",
            &text.replace("fsmodel\"", &format!("fsmodel\" {key}")),
        );
        let err = d.refused(off, "bad.net");
        let name = key.split_once('=').unwrap().0;
        assert!(
            err.contains(&format!("snp:{name}"))
                && err.contains(&format!("{name}= does not go with a model file")),
            "{err}"
        );
    }
}

#[test]
fn model_file_of_an_amplifier() {
    let d = Dir::new();
    // -3 with one pole at 1 GHz
    let mut data = String::from("# GHZ S RI R 50\n");
    for k in 0..=100 {
        let f = f64::from(k) * 0.05;
        let g = -3.0 / (1.0 + f * f);
        data += &format!("{f} 0.1 0 {g} {} 0.01 0 0.2 0\n", -g * f);
    }
    std::fs::write(d.0.join("amp.s2p"), data).unwrap();
    let off = Path::new("off");
    let (code, text) = d.snp(off, &["amp.s2p", "-o", "amp.fsmodel"]);
    assert_eq!(code, 0, "{text}");
    for file in ["amp.s2p", "amp.fsmodel"] {
        d.deck(
            "amp",
            &format!(
                "* amp\nV1 s 0 AC 1\nR1 s a 50\nR2 b 0 50\n.snp F \"{file}\"\nX1 a b F\n.ac dec 5 1meg 4g\n"
            ),
        );
        d.run(off, &["amp.net"]);
        let log = d.log("amp");
        assert!(!log.contains("measurement error"), "{log}");
        assert!(
            log.contains("active=1: gain") == (file == "amp.fsmodel"),
            "{log}"
        );
    }
}

#[test]
fn damaged_entries_and_useless_folders_change_nothing() {
    let d = Dir::new();
    d.deck("line", LINE);
    d.run(&d.models(), &["line.net"]);
    let raw = d.raw("line");
    let all = d.entries();
    assert_eq!(all.len(), 1);
    let good = std::fs::read(&all[0]).unwrap();
    let mut bad = good.clone();
    bad[good.len() / 2] ^= 1;
    std::fs::write(&all[0], &bad).unwrap();
    d.run(&d.models(), &["line.net"]);
    assert!(d.raw("line") == raw && !d.log("line").contains(CACHED));
    assert_eq!(std::fs::read(&all[0]).unwrap(), good);
    // a file where the folder should be
    d.run(&all[0], &["line.net"]);
    assert!(d.raw("line") == raw);
    // the option wins over the variable
    d.run(&d.models(), &["line.net", "--model-cache", "off"]);
    assert!(d.raw("line") == raw && !d.log("line").contains(CACHED));
}

#[test]
fn workers_fit_a_model_once() {
    let d = Dir::new();
    let names = ["w1", "w2", "w3"];
    names.iter().for_each(|n| d.deck(n, LINE));
    d.run(&d.models(), &["w1.net", "w2.net", "w3.net", "--jobs", "3"]);
    let fitted = names.iter().filter(|n| !d.log(n).contains(CACHED)).count();
    assert_eq!((fitted, d.entries().len()), (1, 1), "{:?}", d.entries());
    assert!(d.raw("w1") == d.raw("w2") && d.raw("w1") == d.raw("w3"));
}

/// The points of a `.step` run share the fits of the file and of the line, with worker processes too and
/// without a cache: only the first process fits.
#[test]
fn step_workers_fit_nothing_again() {
    let d = Dir::new();
    let step = ".step param r list 40 50 60\n.tran";
    let file = with_file(&d);
    for (name, text) in [("line", LINE), ("file", file)] {
        let text = text.replace("R2 b 0 50", "R2 b 0 {r}");
        d.deck(name, &text.replace(".tran", step));
        let deck = format!("{name}.net");
        d.run(Path::new("off"), &[&deck, "--jobs", "1"]);
        let (raw, log) = (d.raw(name), keep(&d.log(name)));
        for folder in [PathBuf::from("off"), d.models()] {
            let o = Command::new(fs_spec::bin_exe!("fastspice"))
                .args(["-b", "--raw-double", &deck, "--jobs", "3"])
                .env("FASTSPICE_MODEL_CACHE", &folder)
                .env("FASTSPICE_PHASES", "1")
                .current_dir(&d.0)
                .output_timeout()
                .expect("spawn fastspice");
            let e = String::from_utf8_lossy(&o.stderr);
            let points: Vec<&str> = e.lines().filter(|l| l.contains("phases worker")).collect();
            assert_eq!(points.len(), 3, "{e}");
            assert!(points.iter().all(|l| l.ends_with(" fits 0")), "{e}");
            assert!(d.raw(name) == raw, "{name}");
            assert_eq!(keep(&d.log(name)), log);
        }
    }
}
