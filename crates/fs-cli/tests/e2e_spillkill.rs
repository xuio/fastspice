//! An engine killed (SIGKILL / TerminateProcess, as a timeout kill) while a rows spill
//! file is open leaves no scratch file behind (bf fuzz runs killed at their timeout once left
//! 50 GB of `.fsrows-*.tmp`). The engine is held at a known point by the test-only hook
//! `FASTSPICE_TEST_SCRATCH_MARK` (fs-out `tmpfile::mark_created`: touched when a scratch file
//! is created).

mod common;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// A public RC deck with ~10M accepted rows: far more than a 1 MiB `--rows-mem` bound, and far
/// longer than the test waits (it is killed once it spills). The `.meas` keeps the rows in the
/// store (without one they only stream to the raw and never spill).
const DECK: &str = "* spill kill\n\
V1 in 0 SIN(0 1 1k)\n\
R1 in a 1k\n\
C1 a 0 1u\n\
R2 a b 1k\n\
C2 b 0 1u\n\
.tran 0 10 0 1u\n\
.meas tran vmax MAX V(b)\n\
.end\n";

/// Scratch names (`.fsrows-<pid>-*`, `.fshold-<pid>-*`) of process `pid` in `dir`.
fn scratch(dir: &Path, pid: u32) -> Vec<String> {
    let pre = [format!(".fsrows-{pid}-"), format!(".fshold-{pid}-")];
    std::fs::read_dir(dir)
        .map(|d| {
            d.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| pre.iter().any(|p| n.starts_with(p.as_str())))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn killed_engine_leaves_no_spill_file() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-spillkill-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("rc.net");
    std::fs::write(&deck, DECK).unwrap();
    let mark = dir.join("mark");
    let mut child = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .args(["--rows-mem", "1"])
        .env("FASTSPICE_TEST_SCRATCH_MARK", &mark)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fastspice");
    let pid = child.id();
    let t0 = Instant::now();
    while !mark.exists() {
        if let Some(st) = child.try_wait().expect("try_wait") {
            panic!("fastspice ended ({st}) before it spilled");
        }
        if t0.elapsed() > Duration::from_secs(120) {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no spill file within 120 s");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    // the spill file exists (and is being written): kill as a timeout does
    child.kill().expect("kill");
    let st = child.wait().expect("wait");
    assert!(!st.success(), "killed run reported success");
    let left = scratch(&dir, pid);
    let left_tmp = scratch(&std::env::temp_dir(), pid);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(
        left.is_empty() && left_tmp.is_empty(),
        "scratch files left after kill: {left:?} {left_tmp:?}"
    );
}
