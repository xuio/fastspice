//! A stand-in for `ssh` in the multi-machine batch tests (tests/e2e_hosts.rs; not installed, not
//! for users): `fs-test-ssh [-o OPT|-p PORT|-i FILE]... -- TARGET 'COMMAND LINE'` runs the
//! POSIX-quoted command line on this machine, without a shell (so the tests run on Windows too).
//! Targets: one containing `dead` fails like an unreachable host (exit 255), one containing `hang` only after 120 s (a dropped SYN); `dropN@...` forwards
//! the protocol and cuts the first connection after the N-th frame with work (`RUN`, or `TALK` and
//! `LINE` of a study: a lost host); `goneN@...` is dead from then on. One containing `mute` no longer answers
//! from the goodbye on, for 120 s. `backN@...` is as `goneN@...`, but only for the next two
//! connections, `stuckN@...` then no longer answers for 120 s; one containing `slow` takes 0.06 s for every frame with work. One containing `old` is a worker of another version.

use std::io::{Read, Write};
use std::process::{Command, Stdio};

/// Split a POSIX-quoted line (single quotes, `'\''`, plain words).
fn split(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut word = false;
    let mut quoted = false;
    let mut chars = line.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                quoted = !quoted;
                word = true;
            }
            '\\' if !quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
                word = true;
            }
            c if c.is_whitespace() && !quoted => {
                if word {
                    out.push(std::mem::take(&mut cur));
                    word = false;
                }
            }
            c => {
                cur.push(c);
                word = true;
            }
        }
    }
    if word {
        out.push(cur);
    }
    out
}

/// Forward `r` to `w` until the end of `r`, flushing after every chunk: a ssh stand-in must not
/// hold bytes back. `std::io::copy` into the line-buffered `Stdout` kept a frame's tail after its
/// last `\n` byte in the buffer until more output came, so the coordinator waited forever for
/// the rest of a reply (`unreachable_and_lost_hosts` hung on macOS and Windows; Linux
/// passed only because `io::copy` splices pipe to pipe there, bypassing the buffer).
fn pump(r: &mut impl Read, w: &mut impl Write) {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        match r.read(&mut buf) {
            Ok(0) => return,
            Ok(n) => {
                if w.write_all(&buf[..n]).and_then(|()| w.flush()).is_err() {
                    return;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => return,
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() && args[i] != "--" {
        i += if matches!(args[i].as_str(), "-o" | "-p" | "-i") {
            2
        } else {
            1
        };
    }
    let (Some(target), Some(cmd)) = (args.get(i + 1), args.get(i + 2)) else {
        eprintln!("fs-test-ssh: usage: [opts] -- TARGET COMMAND");
        std::process::exit(255);
    };
    if target.contains("dead") {
        eprintln!("fs-test-ssh: connect to host {target}: Connection refused");
        std::process::exit(255);
    }
    if target.contains("hang") {
        // a host whose connect hangs (SYN dropped): silent until long after the batch
        std::thread::sleep(std::time::Duration::from_secs(120));
        eprintln!("fs-test-ssh: connect to host {target}: Operation timed out");
        std::process::exit(255);
    }
    if target.contains("old") {
        let mut e = fs_cli::wire::Enc::default();
        for v in [fs_cli::wire::PROTO, "0.9.0", "FSSPEC-0", "abc", "test"] {
            e.str(v);
        }
        e.u32(2);
        let mut out = std::io::stdout();
        let _ = fs_cli::wire::write_frame(&mut out, fs_cli::wire::R_HELLO, &e.0);
        let _ = out.flush();
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        return;
    }
    let argv = split(cmd);
    // `dropN@...`: cut after the N-th frame with work on the first connection only (a marker next to the
    // worker's --cache records it), so a reconnect then serves the batch
    let mut drop_after: Option<u32> = target
        .strip_prefix("drop")
        .or(target.strip_prefix("gone"))
        .or(target.strip_prefix("back"))
        .or(target.strip_prefix("stuck"))
        .and_then(|r| r.split('@').next())
        .and_then(|n| n.parse().ok());
    if drop_after.is_some() {
        let cache = argv.iter().skip_while(|a| *a != "--cache").nth(1);
        let marker = format!("{}.dropped", cache.map_or("fs-test-ssh", |c| c.as_str()));
        if std::path::Path::new(&marker).exists() {
            // (the marker holds a byte per connection refused since)
            let refused = std::fs::read(&marker).map_or(0, |b| b.len());
            if target.starts_with("gone") || refused < 2 && !target.starts_with("drop") {
                let _ = std::fs::write(&marker, vec![b'x'; refused + 1]);
                std::process::exit(255);
            }
            if target.starts_with("stuck") {
                std::thread::sleep(std::time::Duration::from_secs(120));
                std::process::exit(255);
            }
            drop_after = None;
        } else {
            let _ = std::fs::write(&marker, b"");
        }
    }
    let mute = target.contains("mute");
    let slow = target.contains("slow");
    let mut c = Command::new(&argv[0]);
    c.args(&argv[1..]);
    let Some(n) = drop_after.or((mute || slow).then_some(u32::MAX)) else {
        let st = c.status().unwrap_or_else(|e| {
            eprintln!("fs-test-ssh: {}: {e}", argv[0]);
            std::process::exit(127)
        });
        std::process::exit(st.code().unwrap_or(255));
    };
    let mut child = c
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn");
    let mut cin = child.stdin.take().expect("stdin");
    let mut cout = child.stdout.take().expect("stdout");
    std::thread::spawn(move || pump(&mut cout, &mut std::io::stdout().lock()));
    // forward frames (kind u8, u64 LE length, payload), counting those with work
    let mut stdin = std::io::stdin().lock();
    let mut runs = 0;
    loop {
        let mut h = [0u8; 9];
        if stdin.read_exact(&mut h).is_err() {
            break;
        }
        let mut l = [0u8; 8];
        l.copy_from_slice(&h[1..]);
        let len = u64::from_le_bytes(l);
        if matches!(
            h[0],
            fs_cli::wire::RUN | fs_cli::wire::TALK | fs_cli::wire::LINE
        ) {
            runs += 1;
            if slow {
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
            if runs >= n {
                let _ = child.kill();
                let _ = child.wait();
                std::process::exit(255);
            }
        }
        if mute && h[0] == fs_cli::wire::BYE {
            let _ = child.kill();
            std::thread::sleep(std::time::Duration::from_secs(120));
        }
        if cin.write_all(&h).is_err() {
            break;
        }
        if std::io::copy(&mut (&mut stdin).take(len), &mut cin).is_err() {
            break;
        }
        let _ = cin.flush();
    }
    #[cfg_attr(target_family = "wasm", allow(clippy::drop_non_drop))] // no Drop there
    drop(cin);
    let st = child.wait().expect("wait");
    std::process::exit(st.code().unwrap_or(255));
}

#[cfg(test)]
mod tests {
    #[test]
    fn splits() {
        assert_eq!(
            super::split("'/a b/x'\\''y' 'worker' --cache '/c'"),
            vec!["/a b/x'y", "worker", "--cache", "/c"]
        );
    }

    #[test]
    fn pump_does_not_hold_bytes_back() {
        // a line-buffered writer (as `Stdout`) keeps bytes after the last newline until flushed
        let mut w = std::io::LineWriter::new(Vec::new());
        super::pump(&mut &b"frame\x00\nand its tail"[..], &mut w);
        assert_eq!(w.get_ref().as_slice(), b"frame\x00\nand its tail");
    }
}
