//! Hard timeout for integration tests that spawn a workspace binary (`fastspice`).
//!
//! Background: a debug `fastspice` spun on one core on a generated deck and the CI job
//! hung silently for 12+ minutes inside one e2e test. `cmd.output_timeout()` is the drop-in for
//! `cmd.output()`: same result, but a child still running after the limit is killed and the test
//! panics with the command line (deck name) and the elapsed time, so a hang fails within minutes.
//! Limit: `$FS_E2E_TIMEOUT_S` seconds if set (> 0), else [`DEFAULT_TIMEOUT_S`]. A test whose deck
//! is known to run longer in the debug profile raises its own floor with
//! `output_timeout_at_least(SLOW_TIMEOUT_S)`, so a suite needs no env override.

use std::io::{self, Read};
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

/// Default per-process limit (seconds): far above any e2e run today (none reaches 60 s in the
/// debug profile), short enough that a hang surfaces in minutes.
pub const DEFAULT_TIMEOUT_S: f64 = 300.0;

/// Per-test floor for the few e2e decks that legitimately run for minutes in the debug profile
/// (under suite load: defcon_gmin_dev 619 s, gen_62 493 s, gen_98 260 s):
/// still a hard bound, so a hang on them fails within half an hour instead of never.
pub const SLOW_TIMEOUT_S: f64 = 1800.0;

/// The per-process limit: `$FS_E2E_TIMEOUT_S` (seconds, > 0) or [`DEFAULT_TIMEOUT_S`].
pub fn timeout_limit() -> Duration {
    let s = std::env::var("FS_E2E_TIMEOUT_S")
        .ok()
        .and_then(|v| v.trim().parse::<f64>().ok())
        .filter(|v| v.is_finite() && *v > 0.0)
        .unwrap_or(DEFAULT_TIMEOUT_S);
    Duration::from_secs_f64(s)
}

/// The per-process limit of a known-slow test: [`timeout_limit`], raised to at least `min_s`.
pub fn timeout_limit_at_least(min_s: f64) -> Duration {
    timeout_limit().max(Duration::from_secs_f64(min_s))
}

/// `Command::output` with a hard timeout (see the module docs).
pub trait OutputTimeout {
    /// Like [`Command::output`]; panics (after killing the child) when it runs past the limit.
    fn output_timeout(&mut self) -> io::Result<Output>;
    /// Like [`OutputTimeout::output_timeout`] with the limit raised to at least `min_s` seconds
    /// (known-slow decks, [`SLOW_TIMEOUT_S`]).
    fn output_timeout_at_least(&mut self, min_s: f64) -> io::Result<Output>;
}

impl OutputTimeout for Command {
    fn output_timeout(&mut self) -> io::Result<Output> {
        output_within(self, timeout_limit())
    }
    fn output_timeout_at_least(&mut self, min_s: f64) -> io::Result<Output> {
        output_within(self, timeout_limit_at_least(min_s))
    }
}

/// Read a pipe to its end on a thread; the receiver gets the bytes (a grandchild still holding the
/// pipe after a kill must not block the timeout report, hence a channel with `recv_timeout`).
fn reader<R: Read + Send + 'static>(r: Option<R>) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = r {
            let _ = r.read_to_end(&mut buf);
        }
        let _ = tx.send(buf);
    });
    rx
}

/// Describe the command for the failure message: program and arguments (the deck path is one).
pub fn describe(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().into_owned();
    for a in cmd.get_args() {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

/// Run `cmd` (stdin closed, stdout/stderr captured) for at most `limit`.
pub fn output_within(cmd: &mut Command, limit: Duration) -> io::Result<Output> {
    let t0 = Instant::now();
    let mut child: Child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = reader(child.stdout.take());
    let err = reader(child.stderr.take());
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break st;
        }
        if t0.elapsed() >= limit {
            // elapsed at the kill: the stderr wait below (a grandchild may hold the pipe) is not counted
            let elapsed = t0.elapsed().as_secs_f64();
            let _ = child.kill();
            let _ = child.wait();
            let stderr = err.recv_timeout(Duration::from_secs(2)).unwrap_or_default();
            let tail = String::from_utf8_lossy(&stderr);
            let tail: String = tail
                .chars()
                .rev()
                .take(600)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            panic!(
                "e2e timeout: `{}` still running after {:.1} s (limit {:.0} s, FS_E2E_TIMEOUT_S); killed. \
                 stderr tail:\n{}",
                describe(cmd),
                elapsed,
                limit.as_secs_f64(),
                tail
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    Ok(Output {
        status,
        stdout: out.recv().unwrap_or_default(),
        stderr: err.recv().unwrap_or_default(),
    })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn passes_output_through() {
        let o = Command::new("sh")
            .args(["-c", "echo out; echo err >&2; exit 3"])
            .output_timeout()
            .unwrap();
        assert_eq!(o.status.code(), Some(3));
        assert_eq!(o.stdout, b"out\n");
        assert_eq!(o.stderr, b"err\n");
    }

    #[test]
    fn hang_fails_fast_with_command_and_elapsed() {
        let t0 = Instant::now();
        let r = std::panic::catch_unwind(|| {
            output_within(
                Command::new("sh").args(["-c", "sleep 30", "deck.cir"]),
                Duration::from_millis(300),
            )
        });
        let msg = *r.unwrap_err().downcast::<String>().unwrap();
        assert!(msg.contains("e2e timeout"), "{msg}");
        assert!(msg.contains("deck.cir"), "{msg}");
        assert!(msg.contains("still running after 0."), "{msg}");
        assert!(t0.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn slow_floor_raises_but_never_lowers_the_limit() {
        // the floor only raises: a larger env/default limit stays, a smaller one is lifted
        assert_eq!(timeout_limit_at_least(0.5), timeout_limit());
        assert!(timeout_limit_at_least(1e6) >= Duration::from_secs(1_000_000));
        assert!(
            Duration::from_secs_f64(SLOW_TIMEOUT_S) > Duration::from_secs_f64(DEFAULT_TIMEOUT_S)
        );
    }
}
