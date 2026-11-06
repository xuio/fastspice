//! Guard: every integration test that spawns `fastspice` has a hard timeout (once, a
//! debug run spinning on a generated deck hung CI for 12+ min silently). In a test source that names
//! the fastspice binary through `bin_exe!`, `.output()` / `.status()` are not allowed (use
//! `fs_spec::OutputTimeout::output_timeout`), and `.spawn()` needs its own `try_wait` deadline loop.

use std::path::Path;

fn scan(dir: &Path, bad: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            scan(&p, bad);
        } else if p.extension().is_some_and(|x| x == "rs") {
            let s = std::fs::read_to_string(&p).unwrap_or_default();
            if !s.contains(concat!("bin_exe!(", "\"fastspice\")")) {
                continue;
            }
            for (i, line) in s.lines().enumerate() {
                let code = line.split("//").next().unwrap_or("");
                if code.contains(".output()") || code.contains(".status()") {
                    bad.push(format!("{}:{}: {}", p.display(), i + 1, line.trim()));
                }
            }
            if s.contains(".spawn()") && !s.contains("try_wait") {
                bad.push(format!(
                    "{}: .spawn() without a try_wait deadline",
                    p.display()
                ));
            }
        }
    }
}

#[test]
fn every_fastspice_spawn_in_tests_has_a_timeout() {
    let crates = fs_spec::manifest_dir!().join("..");
    let mut bad = Vec::new();
    let mut n = 0;
    for e in std::fs::read_dir(&crates).expect("crates dir").flatten() {
        let t = e.path().join("tests");
        if t.is_dir() {
            n += 1;
            scan(&t, &mut bad);
        }
    }
    assert!(n > 0, "no crates/*/tests found under {}", crates.display());
    assert!(
        bad.is_empty(),
        "fastspice spawned without a hard timeout (use `.output_timeout()` from fs_spec::OutputTimeout):\n{}",
        bad.join("\n")
    );
}
