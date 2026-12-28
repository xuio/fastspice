//! No output of a run may be its input deck. Every output target (`.log`, `.raw`,
//! `.stats.json`, `--raw-stream`, an FRA raw name, `--jobs-report`) is checked against the
//! input decks before any file is removed, opened or truncated: the same name, a relative
//! path through `..`, a symlink, a hard link and another letter case on a case-insensitive
//! file system. A collision is a usage error (exit 2) naming both paths and the deck's bytes
//! are unchanged. The same holds for every other file a deck reads.
//! `--raw-stream -` and a FIFO target still work. Decks are written here.
mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

const DECK: &str = "* outclash\nV1 a 0 PULSE(0 1 0 1u 1u 5u 10u)\nR1 a b 1k\nC1 b 0 1n\n\
.tran 20u\n.meas tran vmax MAX V(b)\n.end\n";

fn run(dir: &Path, args: &[&str]) -> (Option<i32>, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .arg("-b")
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    (
        o.status.code(),
        String::from_utf8_lossy(&o.stderr).into_owned(),
    )
}

/// `args` run in `dir` is refused with exit 2 naming the deck, and `deck` keeps its bytes.
fn refused(dir: &Path, deck: &str, args: &[&str]) {
    let before = std::fs::read(dir.join(deck)).unwrap();
    let (c, err) = run(dir, args);
    assert_eq!(c, Some(2), "{args:?}: {err}");
    assert!(err.contains("is the input deck"), "{args:?}: {err}");
    assert_eq!(
        std::fs::read(dir.join(deck)).unwrap(),
        before,
        "{args:?}: the deck changed; {err}"
    );
}

#[test]
fn deck_named_like_its_raw_or_log() {
    let t = TempDir::new("fs-e2e-outclash-name");
    let dir = t.path();
    std::fs::write(dir.join("d.raw"), DECK).unwrap();
    std::fs::write(dir.join("e.log"), DECK).unwrap();
    refused(dir, "d.raw", &["d.raw"]);
    refused(dir, "e.log", &["e.log"]);
    // the stale outputs are not removed either
    assert!(!dir.join("d.log").exists());
    // without the colliding output the deck runs and stays as it was
    let (c, err) = run(dir, &["d.raw", "--no-raw"]);
    assert_eq!(c, Some(0), "{err}");
    assert_eq!(std::fs::read_to_string(dir.join("d.raw")).unwrap(), DECK);
    assert!(dir.join("d.log").exists());
}

#[test]
fn raw_stream_target_is_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-stream");
    let dir = t.path();
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::write(dir.join("clash.net"), DECK).unwrap();
    refused(
        dir,
        "clash.net",
        &["clash.net", "--raw-stream", "clash.net"],
    );
    refused(
        dir,
        "clash.net",
        &["clash.net", "--raw-stream", "sub/../clash.net"],
    );
    let abs = dir.join("clash.net").display().to_string();
    refused(dir, "clash.net", &["clash.net", "--raw-stream", &abs]);
}

#[test]
fn jobs_report_is_a_deck() {
    let t = TempDir::new("fs-e2e-outclash-report");
    let dir = t.path();
    std::fs::write(dir.join("a.net"), DECK).unwrap();
    std::fs::write(dir.join("b.net"), DECK).unwrap();
    refused(dir, "b.net", &["a.net", "b.net", "--jobs-report", "b.net"]);
    refused(dir, "a.net", &["a.net", "--jobs-report", "./a.net"]);
}

/// `--bin` of `analyze stft` (a deck is simulated first) and `fft` is not the file they read.
#[test]
fn bin_output_is_the_input() {
    let t = TempDir::new("fs-e2e-outclash-bin");
    let dir = t.path();
    std::fs::write(dir.join("a.net"), DECK).unwrap();
    let (c, err) = run(dir, &["a.net"]);
    assert_eq!(c, Some(0), "{err}");
    let keep = |f: &str| std::fs::read(dir.join(f)).unwrap();
    let (deck, raw) = (keep("a.net"), keep("a.raw"));
    for (cmd, input) in [
        (vec!["analyze", "stft", "a.net", "V(b)"], "a.net"),
        (vec!["analyze", "stft", "a.raw", "V(b)"], "a.raw"),
        (vec!["fft", "a.raw", "V(b)"], "a.raw"),
    ] {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .current_dir(dir)
            .args(&cmd)
            .args(["--bin", &format!("./{input}")])
            .output_timeout()
            .expect("run fastspice");
        let err = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{cmd:?}: {err}");
        assert!(err.contains("is the input"), "{cmd:?}: {err}");
        assert!(keep("a.net") == deck, "{cmd:?}: the deck changed");
        assert!(keep("a.raw") == raw, "{cmd:?}: the raw changed");
    }
}

#[test]
fn hard_link_to_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-hard");
    let dir = t.path();
    std::fs::write(dir.join("h.net"), DECK).unwrap();
    std::fs::hard_link(dir.join("h.net"), dir.join("h.raw")).unwrap();
    refused(dir, "h.net", &["h.net"]);
    // another deck's output that is a hard link to a deck of the same batch
    std::fs::write(dir.join("g.net"), DECK).unwrap();
    std::fs::remove_file(dir.join("h.raw")).unwrap();
    std::fs::hard_link(dir.join("g.net"), dir.join("h.log")).unwrap();
    refused(dir, "g.net", &["g.net", "h.net"]);
}

#[cfg(unix)]
#[test]
fn symlinks_to_the_deck() {
    let t = TempDir::new("fs-e2e-outclash-sym");
    let dir = t.path();
    std::fs::write(dir.join("s.net"), DECK).unwrap();
    std::os::unix::fs::symlink("s.net", dir.join("s.stats.json")).unwrap();
    refused(dir, "s.net", &["s.net", "--stats"]);
    std::fs::remove_file(dir.join("s.stats.json")).unwrap();
    // an FRA raw name (the deck is not loaded yet: any file of that name)
    std::os::unix::fs::symlink("s.net", dir.join("s.fra_x1.raw")).unwrap();
    refused(dir, "s.net", &["s.net"]);
    std::fs::remove_file(dir.join("s.fra_x1.raw")).unwrap();
    // the deck given through a symlink, its output the real file
    std::fs::write(dir.join("real.raw"), DECK).unwrap();
    std::os::unix::fs::symlink("real.raw", dir.join("link.net")).unwrap();
    std::os::unix::fs::symlink("real.raw", dir.join("link.raw")).unwrap();
    refused(dir, "real.raw", &["link.net"]);
}

/// An output path that is a file the deck reads (an include, one of an include, a file of
/// another deck of the batch) is refused before anything is touched; an earlier output at the
/// path is not an input and is replaced as ever.
#[test]
fn output_is_a_file_the_deck_reads() {
    let t = TempDir::new("fs-e2e-outclash-inc");
    let dir = t.path();
    std::fs::create_dir(dir.join("lib")).unwrap();
    let main = "* inc\nV1 a 0 1\n.include lib/top.inc\n.tran 1u\n.end\n";
    std::fs::write(dir.join("m.net"), main).unwrap();
    std::fs::write(dir.join("lib/top.inc"), "R1 a b 1k\n.include m.log\n").unwrap();
    std::fs::write(dir.join("lib/m.log"), "R2 b 0 1k\n").unwrap();
    std::fs::write(dir.join("m.raw"), "old\n").unwrap();
    std::fs::write(dir.join("o.net"), DECK).unwrap();
    let keep = ["m.net", "lib/top.inc", "lib/m.log", "m.raw"];
    let bytes = || keep.map(|f| std::fs::read(dir.join(f)).unwrap());
    let before = bytes();
    for args in [
        &["m.net", "--raw-stream", "lib/top.inc"][..],
        &["m.net", "--raw-stream", "lib/../lib/m.log"],
        &["o.net", "m.net", "--jobs-report", "lib/top.inc"],
    ] {
        let (c, err) = run(dir, args);
        assert_eq!(c, Some(2), "{args:?}: {err}");
        assert!(err.contains("is a file the deck"), "{args:?}: {err}");
        assert!(bytes() == before, "{args:?}: a file changed; {err}");
        assert!(!dir.join("o.log").exists(), "{args:?}: a deck ran");
    }
    // the deck's own default output is one of its includes
    std::fs::write(
        dir.join("top.net"),
        "* t\nV1 a 0 1\n.include top.log\n.tran 1u\n.end\n",
    )
    .unwrap();
    std::fs::write(dir.join("top.log"), "R1 a 0 1k\n").unwrap();
    let (c, err) = run(dir, &["top.net"]);
    assert_eq!(c, Some(2), "{err}");
    assert_eq!(std::fs::read(dir.join("top.log")).unwrap(), b"R1 a 0 1k\n");
    // any other existing file, then the outputs of that run
    for _ in 0..2 {
        let (c, err) = run(dir, &["m.net", "--raw-stream", "m.raw", "--stats"]);
        assert_eq!(c, Some(0), "{err}");
        let (c, err) = run(dir, &["m.net"]);
        assert_eq!(c, Some(0), "{err}");
    }
}

/// Every file in `dir` with its bytes.
fn files(dir: &Path) -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
    let all = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path());
    all.map(|p| (p.clone(), std::fs::read(&p).unwrap()))
        .collect()
}

/// `fastspice args` in `dir` is refused with exit 2 before any file there changes or appears.
fn untouched(dir: &Path, args: &[&str]) {
    let before = files(dir);
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.status.code(), Some(2), "{args:?}: {err}");
    assert!(err.contains("is a file the deck"), "{args:?}: {err}");
    assert!(files(dir) == before, "{args:?}: a file changed; {err}");
}

/// A two-port deck around the S-parameter file `file`, with `ports` ports of its own.
fn snp_deck(file: &str, ports: usize) -> String {
    let net = [".net V1", ".net I(RL) V1"][ports - 1];
    format!(
        "* t\nV1 a 0 AC 1 Rser=50\n.snp blk {file}\nX1 a b blk\nRL b 0 50\n\
         .ac lin 3 1meg 3meg\n{net}\n.end\n"
    )
}

/// 6 dB, 1 to 5 MHz.
const S2P: &str = "! measured\n# MHZ S RI R 50\n1 0 0 0.5 0 0.5 0 0 0\n\
                   2 0 0 0.5 0 0.5 0 0 0\n3 0 0 0.5 0 0.5 0 0 0\n4 0 0 0.5 0 0.5 0 0 0\n\
                   5 0 0 0.5 0 0.5 0 0 0\n";

/// `--snp` neither removes nor replaces an S-parameter file that a deck of the run reads.
#[test]
fn snp_file_the_deck_reads() {
    let t = TempDir::new("fs-e2e-outclash-snp");
    let dir = t.path();
    let put = |f: &str, s: &str| std::fs::write(dir.join(f), s).unwrap();
    put("net.cir", &snp_deck("net.s2p", 2));
    put("net.s2p", S2P);
    put("o.net", DECK);
    untouched(dir, &["-b", "net.cir", "--snp"]);
    untouched(dir, &["-b", "o.net", "net.cir", "--snp", "--jobs", "2"]);
    // a file of an earlier `--snp`, which the next one would remove first; also read by another
    // deck of the batch only
    put("net.s2p", &format!("! fastspice --snp (1)\n{S2P}"));
    untouched(dir, &["-b", "net.cir", "--snp"]);
    put("net.cir", &snp_deck("other.s2p", 2));
    put("other.s2p", S2P);
    put("user.net", &snp_deck("net.s2p", 2));
    untouched(dir, &["-b", "net.cir", "user.net", "--snp"]);
    // no clash: without --snp, another file name, and a run that writes `one.s1p`
    put("one.net", &snp_deck("one.s2p", 1));
    put("one.s2p", S2P);
    for args in [
        &["user.net"][..],
        &["net.cir", "--snp"],
        &["one.net", "--snp"],
    ] {
        let (c, err) = run(dir, args);
        assert_eq!(c, Some(0), "{args:?}: {err}");
    }
    assert!(dir.join("one.s1p").exists());
    assert_eq!(std::fs::read_to_string(dir.join("one.s2p")).unwrap(), S2P);
}

/// The other data files of a deck (line tables, Verilog-A sources and their includes),
/// and the outputs of the commands that simulate a deck.
#[test]
fn data_files_and_analysis_outputs() {
    let t = TempDir::new("fs-e2e-outclash-data");
    let dir = t.path();
    let put = |f: &str, s: &str| std::fs::write(dir.join(f), s).unwrap();
    put(
        "w.net",
        "* t\nV1 a 0 1\nW1 a 0 b 0 N=1 L=1 FILE=\"w.rlgc\"\nR1 b 0 50\n.tran 1u\n.end\n",
    );
    put("w.rlgc", "a table\n");
    untouched(dir, &["-b", "w.net", "--raw-stream", "w.rlgc"]);
    put(
        "v.net",
        "* t\n.hdl \"v.va\"\n.model m res\nV1 a 0 1\nN1 a 0 m\n.tran 1u\n.end\n",
    );
    put(
        "v.va",
        "`include \"disciplines.vams\"\n`include \"v.inc\"\nmodule res(p, n);\n  inout p, n; \
         electrical p, n;\n  analog I(p,n) <+ V(p,n) / `RVAL;\nendmodule\n",
    );
    put("v.inc", "`define RVAL 1k\n");
    untouched(dir, &["-b", "v.net", "--raw-stream", "v.va"]);
    untouched(dir, &["-b", "v.net", "--raw-stream", "v.inc"]);
    untouched(
        dir,
        &["analyze", "stft", "v.net", "V(a)", "--bin", "./v.inc"],
    );
    untouched(dir, &["analyze", "eye", "v.net", "V(a)", "--bin", "v.va"]);
    put("net.cir", &snp_deck("in.s2p", 2));
    put("in.s2p", S2P);
    untouched(dir, &["analyze", "sparam", "net.cir", "--export", "in.s2p"]);
    put(
        "i.net",
        "* t\n.ibis chip file=\"i.ibs\"\nV1 a 0 1\nR1 a 0 50\n.tran 1u\n.end\n",
    );
    put("i.ibs", "[IBIS Ver] 5.0\n");
    untouched(dir, &["-b", "i.net", "--raw-stream", "i.ibs"]);
    untouched(dir, &["analyze", "eye", "i.net", "V(a)", "--bin", "i.ibs"]);
}

/// On a case-insensitive file system `k.raw` is the deck `k.RAW`: refused; on a case-sensitive
/// one it is another file: the run writes it and the deck stays.
#[test]
fn letter_case() {
    let t = TempDir::new("fs-e2e-outclash-case");
    let dir = t.path();
    std::fs::write(dir.join("k.RAW"), DECK).unwrap();
    if dir.join("k.raw").exists() {
        refused(dir, "k.RAW", &["k.RAW"]);
    } else {
        let (c, err) = run(dir, &["k.RAW"]);
        assert_eq!(c, Some(0), "{err}");
        assert_eq!(std::fs::read_to_string(dir.join("k.RAW")).unwrap(), DECK);
        assert!(dir.join("k.raw").exists());
    }
}

/// `--raw-stream` to a FIFO still works (the check never opens the target).
#[cfg(unix)]
#[test]
fn raw_stream_to_a_fifo() {
    let t = TempDir::new("fs-e2e-outclash-fifo");
    let dir = t.path();
    std::fs::write(dir.join("f.net"), DECK).unwrap();
    let fifo = dir.join("f.fifo");
    let ok = Command::new("mkfifo").arg(&fifo).output_timeout().unwrap();
    assert!(ok.status.success());
    let reader = {
        let fifo = fifo.clone();
        std::thread::spawn(move || std::fs::read(fifo).unwrap())
    };
    let (c, err) = run(dir, &["f.net", "--raw-stream", "f.fifo"]);
    assert_eq!(c, Some(0), "{err}");
    let bytes = reader.join().unwrap();
    assert!(
        bytes.starts_with(b"FSRS"),
        "{:?}",
        &bytes[..bytes.len().min(16)]
    );
}
