//! rssexec: exit code and signal pass-through, signal forwarding, the result file, and
//! the point of it all: a small command spawned by a big process reports its own small peak.
#![cfg(unix)]
#![allow(unsafe_code)]

use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus};
use std::time::{Duration, Instant};

fn rssexec_bin() -> PathBuf {
    fs_spec::bin_exe!("rssexec")
}

fn out_path(tag: &str) -> PathBuf {
    std::env::temp_dir().join(format!("rssexec-test-{}-{tag}.txt", std::process::id()))
}

/// The KiB of a result file, which must hold exactly one `maxrss_kib <n>` line.
fn read_kib(p: &PathBuf) -> u64 {
    let t = std::fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
    let _ = std::fs::remove_file(p);
    assert_eq!(t.lines().count(), 1, "{t:?}");
    t.trim()
        .strip_prefix("maxrss_kib ")
        .and_then(|n| n.parse().ok())
        .unwrap_or_else(|| panic!("bad result line {t:?}"))
}

fn rssexec(out: &PathBuf, cmd: &[&str]) -> Command {
    use std::os::unix::process::CommandExt;
    let mut c = Command::new(rssexec_bin());
    c.arg("--out").arg(out).arg("--").args(cmd);
    // a test runner started in the background of a non-interactive shell has SIGINT ignored,
    // which rssexec (by design) and the child would inherit: start them with the defaults
    // SAFETY: only async-signal-safe signal(2) calls between fork and exec
    unsafe {
        c.pre_exec(|| {
            for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
                libc::signal(s, libc::SIG_DFL);
            }
            Ok(())
        });
    }
    c
}

fn sh(out: &PathBuf, script: &str) -> ExitStatus {
    rssexec(out, &["sh", "-c", script]).status().unwrap()
}

/// `mib` MiB of this process, every page touched (resident until dropped).
fn ballast(mib: usize) -> Vec<u8> {
    let mut v = vec![0u8; mib << 20];
    for i in (0..v.len()).step_by(4096) {
        v[i] = 1;
    }
    std::hint::black_box(&mut v);
    v
}

/// ru_maxrss of a plain `Command` child via wait4, in KiB (the method rssexec replaces).
#[allow(clippy::zombie_processes)] // reaped by the wait4 below, which std cannot see
fn direct_wait4_kib(cmd: &mut Command) -> u64 {
    let child = cmd.spawn().unwrap();
    let mut status = 0;
    // SAFETY: all-zero is a valid rusage; the out-pointers are valid for the call; the pid is
    // our own unreaped child.
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::wait4(child.id() as libc::pid_t, &mut status, 0, &mut ru) };
    assert_eq!(r, child.id() as libc::pid_t);
    let v = ru.ru_maxrss as u64;
    if cfg!(target_os = "macos") {
        v / 1024
    } else {
        v
    }
}

#[test]
fn exit_codes_pass_through_and_the_peak_is_written() {
    let out = out_path("exit");
    assert_eq!(sh(&out, "exit 0").code(), Some(0));
    let kib = read_kib(&out);
    assert!(kib > 0 && kib < 50 * 1024, "sh: {kib} KiB");
    assert_eq!(sh(&out, "exit 3").code(), Some(3));
    read_kib(&out);
    assert_eq!(sh(&out, "exit 255").code(), Some(255));
    read_kib(&out);
    // the command cannot be run: 127, and the file is still written
    let s = rssexec(&out, &["/nonexistent/rssexec-no-such-cmd"])
        .status()
        .unwrap();
    assert_eq!(s.code(), Some(127));
    read_kib(&out);
    // usage errors: 125, no file
    let s = Command::new(rssexec_bin())
        .args(["--out", "x"])
        .status()
        .unwrap();
    assert_eq!(s.code(), Some(125));
}

#[test]
fn a_child_killed_by_a_signal_kills_rssexec_with_the_same_signal() {
    let out = out_path("sig");
    for (sig, name) in [
        (libc::SIGTERM, "TERM"),
        (libc::SIGKILL, "KILL"),
        (libc::SIGINT, "INT"),
    ] {
        let s = sh(&out, &format!("kill -{name} $$"));
        assert_eq!(s.signal(), Some(sig), "{name}: {s:?}");
        assert!(read_kib(&out) > 0, "{name}");
    }
}

#[test]
fn sigterm_sigint_sighup_are_forwarded_to_the_child() {
    for (sig, tag) in [
        (libc::SIGTERM, "fterm"),
        (libc::SIGINT, "fint"),
        (libc::SIGHUP, "fhup"),
    ] {
        let out = out_path(tag);
        // the child marks that it runs: rssexec has its handlers by then (before that, a
        // signal would hit rssexec's default action, as for any process that is still starting).
        // `: >` and not `touch`: sh drops a SIGINT that comes while it waits for a command
        let ready = out_path(&format!("{tag}-ready"));
        let script = format!(": > '{}'; exec sleep 30", ready.display());
        let mut child = rssexec(&out, &["sh", "-c", &script]).spawn().unwrap();
        let t0 = Instant::now();
        while !ready.exists() {
            assert!(
                t0.elapsed() < Duration::from_secs(20),
                "{tag}: child not started"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&ready);
        let t0 = Instant::now();
        // SAFETY: plain kill(2) of our own unreaped child
        assert_eq!(unsafe { libc::kill(child.id() as libc::pid_t, sig) }, 0);
        let s = child.wait().unwrap();
        assert!(t0.elapsed() < Duration::from_secs(10), "{tag}: forwarded");
        assert_eq!(s.signal(), Some(sig), "{tag}: {s:?}");
        assert!(read_kib(&out) > 0, "{tag}");
    }
}

/// On Linux a child's ru_maxrss includes its spawner's pre-exec high-water mark, so a
/// small command spawned by a process that touched 400 MB reads > 400 MB through a direct wait4.
/// Under rssexec it reads its own few MB. (macOS: printed for the record.)
#[test]
fn a_small_command_spawned_by_a_big_process_reports_a_small_peak() {
    let big = ballast(400);
    let direct = direct_wait4_kib(Command::new("sh").args(["-c", ":"]));
    let out = out_path("big");
    assert_eq!(sh(&out, ":").code(), Some(0));
    let via = read_kib(&out);
    eprintln!(
        "spawner 400 MiB touched: direct wait4 {:.1} MiB, rssexec {:.1} MiB ({})",
        direct as f64 / 1024.0,
        via as f64 / 1024.0,
        std::env::consts::OS
    );
    assert!(via < 50 * 1024, "rssexec: {via} KiB");
    drop(big);
}
