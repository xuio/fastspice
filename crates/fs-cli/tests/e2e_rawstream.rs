//! `--raw-stream`: the stream, turned back into a `.raw` by the
//! writer's strict oracle ([`fs_out::fsrs::to_file_bytes`]), is the default run's `.raw` byte for
//! byte (the `Date:` line aside), and the run's other outputs are unchanged: a plain transient,
//! a stepped deck (`--jobs 1` and 3), a deck with `.meas`, `.ac`, `--raw-double`, stdout as the
//! target. A failing run ends the stream with `ERRO`; a reader that goes away stops the run
//! with an error. Decks are written here (self-contained).

mod common;
use fs_spec::OutputTimeout as _;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn work(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-e2e-rawstream-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// A raw's bytes with its `Date:` line blanked (UTF-16 header).
fn undate(b: &[u8]) -> Vec<u8> {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let cut = text.find("Binary:\n").map_or(0, |i| i + 8);
    let head: String = text[..cut]
        .split_inclusive('\n')
        .map(|l| if l.starts_with("Date:") { "Date:\n" } else { l })
        .collect();
    let mut out: Vec<u8> = head.encode_utf16().flat_map(u16::to_le_bytes).collect();
    out.extend_from_slice(&b[(2 * text[..cut].encode_utf16().count()).min(b.len())..]);
    out
}

fn deck(dir: &Path, text: &str) -> PathBuf {
    let p = dir.join("d.net");
    std::fs::write(&p, text).unwrap();
    p
}

/// The `.log` without its time lines.
fn norm_log(b: &[u8]) -> String {
    fs_out::log::decode_log(b)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

struct Run {
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: String,
    raw: Option<Vec<u8>>,
    log: String,
}

fn run(dir: &Path, args: &[&str]) -> Run {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(dir.join("d.net"))
        .args(args)
        .output_timeout()
        .expect("run fastspice");
    let raw = std::fs::read(dir.join("d.raw")).ok();
    let log = std::fs::read(dir.join("d.log")).map_or(String::new(), |b| norm_log(&b));
    let _ = std::fs::remove_file(dir.join("d.raw"));
    let _ = std::fs::remove_file(dir.join("d.log"));
    Run {
        code: o.status.code(),
        stdout: o.stdout,
        stderr: common::norm_dir(&String::from_utf8_lossy(&o.stderr), dir),
        raw,
        log,
    }
}

/// Default run vs `--raw-stream` to a file and to stdout: same raw bytes, log, stderr, code.
fn stream_equals_file(tag: &str, text: &str, args: &[&str]) {
    let dir = work(tag);
    deck(&dir, text);
    let file = run(&dir, args);
    assert_eq!(file.code, Some(0), "{tag}: default run\n{}", file.stderr);
    let want = undate(file.raw.as_ref().expect("default .raw"));
    let target = dir.join("s.fsrs");
    let t = target.to_str().unwrap();
    let mut sa: Vec<&str> = args.to_vec();
    sa.extend(["--raw-stream", t]);
    let s = run(&dir, &sa);
    assert_eq!(s.code, Some(0), "{tag}: stream run\n{}", s.stderr);
    assert!(s.raw.is_none(), "{tag}: the stream replaces the .raw file");
    let got = fs_out::fsrs::to_file_bytes(&std::fs::read(&target).unwrap()).expect(tag);
    assert!(undate(&got) == want, "{tag}: stream != file raw");
    assert_eq!(s.log, file.log, "{tag}: .log");
    assert_eq!(s.stderr, file.stderr, "{tag}: stderr");
    // stdout: the stream alone (the oracle rejects any other byte)
    let mut pa: Vec<&str> = args.to_vec();
    pa.extend(["--raw-stream", "-"]);
    let p = run(&dir, &pa);
    assert_eq!(p.code, Some(0), "{tag}: stdout run\n{}", p.stderr);
    let got = fs_out::fsrs::to_file_bytes(&p.stdout).expect(tag);
    assert!(undate(&got) == want, "{tag}: stdout stream != file raw");
    std::fs::remove_dir_all(&dir).ok();
}

const RC: &str = "* rc pulse\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 50u\n\
.end\n";

const RC_MEAS: &str = "* rc pulse with .meas\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 50u\n\
.meas tran vmax MAX V(out)\n\
.meas tran t50 WHEN V(out)=0.5 RISE=1\n\
.end\n";

const RC_STEP: &str = "* stepped rc with .meas\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out {r}\n\
C1 out 0 1n\n\
.step param r 100 2000 100\n\
.tran 20u\n\
.meas tran vmax MAX V(out)\n\
.end\n";

const RC_STEP_PLAIN: &str = "* stepped rc\n\
V1 in 0 PULSE(0 1 0 1n 1n 5u 10u)\n\
R1 in out {r}\n\
C1 out 0 1n\n\
.step param r 100 2000 300\n\
.tran 20u\n\
.end\n";

const DIODE: &str = "* diode rectifier\n\
V1 in 0 SIN(0 5 1k)\n\
D1 in out DX\n\
R1 out 0 1k\n\
C1 out 0 1u\n\
.model DX D(Is=1e-14 N=1.05)\n\
.tran 5m\n\
.end\n";

const AC: &str = "* rc lowpass ac\n\
V1 in 0 AC 1\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.ac dec 20 1k 100meg\n\
.end\n";

const OP_STEP: &str = "* stepped op\n\
V1 a 0 1\n\
R1 a b {r}\n\
R2 b 0 1k\n\
.step param r 1k 5k 1k\n\
.op\n\
.end\n";

#[test]
fn plain_transient() {
    stream_equals_file("rc", RC, &[]);
    stream_equals_file("diode", DIODE, &[]);
}

#[test]
fn raw_double() {
    stream_equals_file("rc-double", RC, &["--raw-double"]);
    stream_equals_file("step-double", RC_STEP_PLAIN, &["--raw-double"]);
}

#[test]
fn deck_with_meas() {
    stream_equals_file("meas", RC_MEAS, &[]);
}

#[test]
fn stepped_decks() {
    stream_equals_file("step", RC_STEP, &[]);
    stream_equals_file("step-plain", RC_STEP_PLAIN, &[]);
    stream_equals_file("step-jobs3", RC_STEP, &["--jobs", "3"]);
    stream_equals_file("step-plain-jobs3", RC_STEP_PLAIN, &["--jobs", "3"]);
    stream_equals_file("op-step", OP_STEP, &["--jobs", "2"]);
}

#[test]
fn ac_sweep() {
    stream_equals_file("ac", AC, &[]);
}

/// A failing run: the default run's exit code and stderr, and the stream ends with `ERRO`.
#[test]
fn a_failing_run_ends_with_erro() {
    let text = "* fails in the op\n\
V1 a 0 1\n\
R1 a b 1k\n\
B1 b 0 I=V(b)*0.1m*(1/({k}-2))\n\
.step param k 0 4 1\n\
.tran 1u 10u\n\
.end\n";
    let dir = work("fail");
    deck(&dir, text);
    let file = run(&dir, &[]);
    assert_ne!(file.code, Some(0), "the deck must fail");
    let p = run(&dir, &["--raw-stream", "-"]);
    assert_eq!(p.code, file.code, "exit code\n{}", p.stderr);
    let e = fs_out::fsrs::to_file_bytes(&p.stdout).expect_err("ERRO");
    let code = file.code.unwrap();
    assert!(e.starts_with(&format!("ERRO {code}: ")), "{e}");
    std::fs::remove_dir_all(&dir).ok();
}

/// The reader closes the pipe after the preamble: the run stops with an error, it does not
/// run to its end.
#[test]
fn a_closed_reader_stops_the_run() {
    let text = "* long transient\n\
V1 in 0 SIN(0 1 1meg)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 0 1 0 1n\n\
.end\n";
    let dir = work("pipe");
    let d = deck(&dir, text);
    let t0 = Instant::now();
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&d)
        .args(["--raw-stream", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn");
    let mut out = c.stdout.take().unwrap();
    let mut pre = [0u8; 16];
    out.read_exact(&mut pre).expect("preamble");
    assert_eq!(&pre[..8], b"FSRSTRM\0");
    drop(out);
    let status = loop {
        if let Some(s) = c.try_wait().unwrap() {
            break s;
        }
        if t0.elapsed() > Duration::from_secs(120) {
            let _ = c.kill();
            panic!("the run did not stop after its reader went away");
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    let mut err = String::new();
    c.stderr.take().unwrap().read_to_string(&mut err).unwrap();
    assert!(!status.success(), "a closed reader must fail the run");
    assert!(err.contains("raw stream: write failed"), "{err}");
    assert!(!dir.join("d.raw").exists(), "no raw file");
    std::fs::remove_dir_all(&dir).ok();
}

const OP: &str = "* divider op\n\
V1 a 0 1\n\
R1 a b 3k\n\
R2 b 0 1k\n\
.op\n\
.end\n";

/// The `.log` (operating point table of an `.op` included) is the one of the run without any
/// raw output (`--no-raw`: rows kept, no hub) for the default live file and the stream alike.
#[test]
fn the_log_is_unchanged_by_the_live_raw() {
    for (tag, text) in [("op", OP), ("op-rc", RC), ("op-meas", RC_MEAS)] {
        let dir = work(tag);
        deck(&dir, text);
        let plain = run(&dir, &["--no-raw"]);
        assert_eq!(plain.code, Some(0), "{tag}: --no-raw\n{}", plain.stderr);
        let file = run(&dir, &[]);
        assert_eq!(file.code, Some(0), "{tag}: default\n{}", file.stderr);
        let s = run(&dir, &["--raw-stream", "-"]);
        assert_eq!(s.code, Some(0), "{tag}: stream\n{}", s.stderr);
        assert_eq!(file.log, plain.log, "{tag}: default .log");
        assert_eq!(s.log, plain.log, "{tag}: stream .log");
        if text == OP {
            // V(b) = 0.25 V in the operating point table
            let row = plain.log.lines().find(|l| l.starts_with("V(b) "));
            assert!(row.is_some_and(|l| l.contains(" 0.25 ")), "{}", plain.log);
        }
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// A failing run leaves no `.raw`: an old one of an earlier run is removed (not left looking
/// current), serial and with parallel points.
#[test]
fn a_failing_run_leaves_no_raw() {
    let text = "* fails in the op of step 3\n\
V1 a 0 1\n\
R1 a b 1k\n\
B1 b 0 I=V(b)*0.1m*(1/({k}-2))\n\
.step param k 0 4 1\n\
.tran 1u 10u\n\
.end\n";
    for (tag, args) in [
        ("fail-raw", &[][..]),
        ("fail-raw-jobs3", &["--jobs", "3"][..]),
    ] {
        let dir = work(tag);
        deck(&dir, text);
        std::fs::write(dir.join("d.raw"), b"an old raw").unwrap();
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(dir.join("d.net"))
            .args(args)
            .output_timeout()
            .expect("run fastspice");
        assert!(!o.status.success(), "{tag}: the deck must fail");
        assert!(
            !dir.join("d.raw").exists(),
            "{tag}: no raw after a failed run"
        );
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "{tag}: temp files left: {left:?}");
        std::fs::remove_dir_all(&dir).ok();
    }
}

/// A killed run leaves a `.raw` whose `No. Points:` reads `incomplete` (never a count).
#[test]
fn a_killed_run_leaves_a_raw_marked_incomplete() {
    let text = "* long transient\n\
V1 in 0 SIN(0 1 1meg)\n\
R1 in out 1k\n\
C1 out 0 1n\n\
.tran 0 1 0 1n\n\
.end\n";
    let dir = work("kill");
    let d = deck(&dir, text);
    let raw = dir.join("d.raw");
    let t0 = Instant::now();
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&d)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn");
    // rows are in the file while the run goes on
    while std::fs::metadata(&raw).map_or(0, |m| m.len()) < 4 << 20 {
        assert!(c.try_wait().unwrap().is_none(), "the run ended early");
        if t0.elapsed() > Duration::from_secs(120) {
            let _ = c.kill();
            panic!("no rows in the .raw during the run");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    c.kill().unwrap();
    c.wait().unwrap();
    let b = std::fs::read(&raw).expect("the killed run's raw");
    let u: Vec<u16> = b
        .chunks_exact(2)
        .take(4096)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    assert!(text.contains("\nNo. Points:   incomplete\n"), "{text}");
    std::fs::remove_dir_all(&dir).ok();
}
