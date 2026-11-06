//! G0: `fastspice batch DECKS --hosts local,...` writes the outputs,
//! deck stderr and exit code of the plain serial `fastspice -b DECKS` run; the raws' data bytes
//! are byte-identical (only the header `Date:` line and the log's times differ).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::{Path, PathBuf};
use std::process::Command;

const OP: &str = "* op\nV1 a 0 1\nR1 a b 1k\nR2 b 0 2k\n.op\n.end\n";
const RC: &str = "* rc step with .meas\n\
V1 in 0 PULSE(0 1 0 1u 1u 1m 2m)\nR1 in out 1k\nC1 out 0 1u\n\
.step param r 1 3 1\n.tran 3m\n.meas tran vmax MAX V(out)\n.end\n";
const FAILS: &str = "* declined\nV1 a 0 1\nR1 a 0 1k\n.wat_is_this\n.op\n.end\n";
const DECKS: [(&str, &str); 3] = [("op", OP), ("rc", RC), ("bad", FAILS)];

fn run(tag: &str, args: &[&str]) -> (Option<i32>, PathBuf, String) {
    let d = std::env::temp_dir().join(format!("fs-e2e-batchcmd-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.current_dir(&d).args(args);
    for (n, t) in DECKS {
        std::fs::write(d.join(format!("{n}.net")), t).unwrap();
        cmd.arg(format!("{n}.net"));
    }
    if tag == "hosts" {
        // a private worker cache (shared by both workers): never the user's
        let c = d.join("wcache").display().to_string();
        cmd.args([
            "--hosts",
            &format!("local?jobs=2&cache={c},local?cache={c}"),
        ]);
    }
    let o = cmd.output_timeout().expect("fastspice runs");
    // deck lines only (host notices start with `fastspice: --hosts`)
    let err: Vec<String> = String::from_utf8_lossy(&o.stderr)
        .lines()
        .filter(|l| !l.starts_with("fastspice: --hosts"))
        .map(|l| common::norm_dir(l, &d))
        .collect();
    (o.status.code(), d, err.join("\n"))
}

/// The text header without `Date:`, then the data bytes exactly.
fn raw_parts(b: &[u8]) -> (String, Vec<u8>) {
    let u: Vec<u16> = b
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let text = String::from_utf16_lossy(&u);
    let cut = text.find("Binary:\n").map_or(text.len(), |i| i + 8);
    let head: Vec<&str> = text[..cut]
        .lines()
        .filter(|l| !l.starts_with("Date:"))
        .collect();
    let at = (2 * text[..cut].encode_utf16().count()).min(b.len());
    (head.join("\n"), b[at..].to_vec())
}

fn log_text(p: &Path, d: &Path) -> String {
    common::norm_dir(&fs_out::log::decode_log(&std::fs::read(p).unwrap()), d)
        .lines()
        .filter(|l| !l.contains("elapsed time") && !l.starts_with("Start Time"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn batch_on_local_hosts_is_the_plain_batch() {
    let (ca, a, ea) = run("plain", &["-b"]);
    let (cb, b, eb) = run("hosts", &["batch"]);
    assert_eq!(ca, Some(3), "the declined deck sets the batch's exit code");
    assert_eq!(ca, cb, "exit code");
    assert_eq!(ea, eb, "deck stderr");
    for (n, _) in DECKS {
        let (la, lb) = (a.join(format!("{n}.log")), b.join(format!("{n}.log")));
        assert_eq!(log_text(&la, &a), log_text(&lb, &b), "{n}.log");
        let (ra, rb) = (a.join(format!("{n}.raw")), b.join(format!("{n}.raw")));
        assert_eq!(ra.is_file(), rb.is_file(), "{n}.raw presence");
        if ra.is_file() {
            let (ha, da) = raw_parts(&std::fs::read(&ra).unwrap());
            let (hb, db) = raw_parts(&std::fs::read(&rb).unwrap());
            assert_eq!(ha, hb, "{n}.raw header");
            assert!(da == db, "{n}.raw data bytes differ");
        }
    }
    assert!(a.join("rc.raw").is_file() && a.join("bad.log").is_file());
    std::fs::remove_dir_all(&a).unwrap();
    std::fs::remove_dir_all(&b).unwrap();
}
