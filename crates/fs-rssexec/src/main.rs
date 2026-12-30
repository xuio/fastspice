//! `rssexec --out <file> -- <cmd> [args...]`: runs `<cmd>` as its child and writes the
//! child's peak resident set size as ONE line `maxrss_kib <n>` to `<file>` (KiB on every
//! platform: Linux reports KiB, macOS bytes, converted here).
//!
//! Why a separate process: on Linux, `ru_maxrss` of a waited-for child includes the high-water
//! mark of the address space it had before `exec`, i.e. a copy of its spawner's (fork and
//! vfork/posix_spawn alike). A tiny deck spawned by an xtask that touched 400 MB reads ~414 MB.
//! This binary is exec'd fresh (a small address space of its own) and forks the real command from
//! there, so the number is the command's own peak plus at most this binary's few MB.
//!
//! Exit semantics: the exit code of the child; a child killed by signal N makes rssexec raise N
//! on itself (default action), so the caller sees the same wait status. SIGTERM, SIGINT and SIGHUP
//! are forwarded to the child (unless rssexec started with them ignored: then they stay ignored,
//! for both). No new session or process group: a `killpg` by the caller reaches both processes.
//! stdin/stdout/stderr are inherited unchanged. Own failures (usage, fork, wait): exit 125;
//! the command cannot be run: 127 (not found) or 126, after writing the file as usual.
#![cfg_attr(unix, allow(unsafe_code))]

use std::ffi::OsString;

const USAGE: &str = "usage: rssexec --out <file> -- <cmd> [args...]";

fn main() {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let ok = args.len() >= 4 && args[0] == "--out" && args[2] == "--";
    if !ok {
        eprintln!("rssexec: {USAGE}");
        std::process::exit(125);
    }
    imp::run(&args[1], &args[3..])
}

#[cfg(unix)]
mod imp {
    use std::ffi::{CString, OsStr, OsString};
    use std::os::unix::ffi::OsStrExt;
    use std::sync::atomic::{AtomicI32, Ordering};

    /// The child's pid once forked (the forwarding handler's target).
    static CHILD: AtomicI32 = AtomicI32::new(0);
    const FORWARD: [libc::c_int; 3] = [libc::SIGTERM, libc::SIGINT, libc::SIGHUP];

    extern "C" fn forward(sig: libc::c_int) {
        let pid = CHILD.load(Ordering::SeqCst);
        if pid > 0 {
            // SAFETY: kill(2) is async-signal-safe; `pid` is our unreaped child (CHILD is reset
            // to 0 before anything else happens after its wait4 returns).
            unsafe {
                libc::kill(pid, sig);
            }
        }
    }

    fn fail(msg: &str) -> ! {
        eprintln!("rssexec: {msg}");
        std::process::exit(125)
    }

    /// `ru_maxrss` in KiB.
    fn maxrss_kib(ru_maxrss: i64) -> i64 {
        if cfg!(any(target_os = "macos", target_os = "ios")) {
            ru_maxrss / 1024
        } else {
            ru_maxrss
        }
    }

    pub fn run(out: &OsStr, argv: &[OsString]) -> ! {
        // everything the child needs before exec is built here, before fork
        let cargs: Vec<CString> = argv
            .iter()
            .map(|a| CString::new(a.as_bytes()))
            .collect::<Result<_, _>>()
            .unwrap_or_else(|_| fail("argument contains a NUL byte"));
        let mut ptrs: Vec<*const libc::c_char> = cargs.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        // SAFETY: plain libc signal/process calls on valid, exclusively owned out-pointers;
        // sigset_t/sigaction/rusage are plain C structs for which all-zero is a valid value.
        unsafe {
            // the forwarded signals stay blocked from before fork until CHILD is set (parent) or
            // the original dispositions are back (child), so no signal is lost or misdirected
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            for s in FORWARD {
                libc::sigaddset(&mut set, s);
            }
            let mut old_mask: libc::sigset_t = std::mem::zeroed();
            libc::sigprocmask(libc::SIG_BLOCK, &set, &mut old_mask);
            let mut orig: [libc::sigaction; 3] = std::mem::zeroed();
            for (i, s) in FORWARD.into_iter().enumerate() {
                libc::sigaction(s, std::ptr::null(), &mut orig[i]);
                if orig[i].sa_sigaction != libc::SIG_IGN {
                    let mut sa: libc::sigaction = std::mem::zeroed();
                    sa.sa_sigaction = forward as extern "C" fn(libc::c_int) as libc::sighandler_t;
                    libc::sigemptyset(&mut sa.sa_mask);
                    libc::sigaction(s, &sa, std::ptr::null_mut());
                }
            }
            let pid = libc::fork();
            if pid < 0 {
                fail(&format!("fork: {}", std::io::Error::last_os_error()));
            }
            if pid == 0 {
                for (i, s) in FORWARD.into_iter().enumerate() {
                    libc::sigaction(s, &orig[i], std::ptr::null_mut());
                }
                libc::sigprocmask(libc::SIG_SETMASK, &old_mask, std::ptr::null_mut());
                libc::execvp(ptrs[0], ptrs.as_ptr());
                let e = std::io::Error::last_os_error();
                // rssexec is single-threaded, so formatting after fork is safe
                eprintln!("rssexec: cannot run {}: {e}", argv[0].to_string_lossy());
                libc::_exit(if e.raw_os_error() == Some(libc::ENOENT) {
                    127
                } else {
                    126
                });
            }
            CHILD.store(pid, Ordering::SeqCst);
            libc::sigprocmask(libc::SIG_SETMASK, &old_mask, std::ptr::null_mut());
            let mut status: libc::c_int = 0;
            let mut ru: libc::rusage = std::mem::zeroed();
            loop {
                if libc::wait4(pid, &mut status, 0, &mut ru) == pid {
                    break;
                }
                let e = std::io::Error::last_os_error();
                if e.kind() != std::io::ErrorKind::Interrupted {
                    fail(&format!("wait4: {e}"));
                }
            }
            CHILD.store(0, Ordering::SeqCst);
            // c_long: 64 bits here, 32 bits on other targets
            #[allow(clippy::unnecessary_cast)]
            let kib = maxrss_kib(ru.ru_maxrss as i64);
            if let Err(e) = std::fs::write(out, format!("maxrss_kib {kib}\n")) {
                eprintln!("rssexec: write {}: {e}", out.to_string_lossy());
            }
            if libc::WIFEXITED(status) {
                std::process::exit(libc::WEXITSTATUS(status));
            }
            if libc::WIFSIGNALED(status) {
                let sig = libc::WTERMSIG(status);
                // the child dumped its own core (if enabled): none of ours on top
                let zero = libc::rlimit {
                    rlim_cur: 0,
                    rlim_max: 0,
                };
                libc::setrlimit(libc::RLIMIT_CORE, &zero);
                libc::signal(sig, libc::SIG_DFL);
                let mut one: libc::sigset_t = std::mem::zeroed();
                libc::sigemptyset(&mut one);
                libc::sigaddset(&mut one, sig);
                libc::sigprocmask(libc::SIG_UNBLOCK, &one, std::ptr::null_mut());
                libc::raise(sig);
                // a signal whose default action does not terminate: the shell convention
                std::process::exit(128 + sig);
            }
            fail(&format!("child wait status {status:#x}"))
        }
    }
}

#[cfg(not(unix))]
mod imp {
    use std::ffi::{OsStr, OsString};

    /// No `ru_maxrss` here: runs the command with the same exit code and writes no file (the
    /// caller records "not measured").
    pub fn run(_out: &OsStr, argv: &[OsString]) -> ! {
        match std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .status()
        {
            Ok(s) => std::process::exit(s.code().unwrap_or(1)),
            Err(e) => {
                eprintln!("rssexec: cannot run {}: {e}", argv[0].to_string_lossy());
                std::process::exit(127)
            }
        }
    }
}
