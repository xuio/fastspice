//! A user `.func` named like a PSpice AC probe word (`VR`, `VDB`, ...) is a call, not a
//! probe (vendor MLCC DC-bias models define `.func VR(...)`); only `V(...)`/`I(...)` stay probes.

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// The value of `name` in the log's operating point section (`V(b)   7   voltage`).
fn op_value(log: &str, name: &str) -> f64 {
    log.lines()
        .find_map(|l| {
            let mut t = l.split_whitespace();
            (t.next()? == name).then(|| t.next()?.parse().ok())?
        })
        .unwrap_or_else(|| panic!("{name} not in log:\n{log}"))
}

#[test]
fn user_func_named_like_a_probe_word_is_a_call() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-funcprobe-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("fp.net");
    std::fs::write(
        &deck,
        "* probe names\n.func VR(x) {2*x}\n.func Vdb(x,y) {x+y}\n.func ib(x) {10*x}\n\
         V1 a 0 1\nB1 b 0 V=VR(V(a)) + VDB(min(1,2), 3) + Ib(0.1)\nR1 b 0 1k\n.op\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-raw")
        .output_timeout()
        .expect("spawn fastspice");
    // the log is UTF-16LE (ASCII here): drop the zero high bytes
    let log: String = std::fs::read(deck.with_extension("log"))
        .unwrap_or_default()
        .iter()
        .filter(|&&b| b != 0)
        .map(|&b| b as char)
        .collect();
    std::fs::remove_dir_all(&dir).ok();
    assert!(
        out.status.success(),
        "{}\n{log}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 2*1 + (1+3) + 10*0.1
    assert_eq!(op_value(&log, "V(b)"), 7.0, "{log}");
}
