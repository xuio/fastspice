//! Ctrl-C for commands that finish what they hold in hand (studies: the journal stays valid and
//! the best result so far is printed). The first Ctrl-C sets a flag, the second one ends the
//! program at once. Without [`install`] nothing changes for a command.
#![allow(unsafe_code)] // one call into libc / kernel32 below

use std::sync::atomic::{AtomicBool, Ordering};

static PRESSED: AtomicBool = AtomicBool::new(false);

/// From now on Ctrl-C sets the returned flag.
pub fn install() -> &'static AtomicBool {
    imp::install();
    &PRESSED
}

#[cfg(unix)]
mod imp {
    use super::{Ordering, PRESSED};

    const SIGINT: i32 = 2;
    const SIG_DFL: usize = 0;

    unsafe extern "C" {
        fn signal(signum: i32, handler: usize) -> usize;
    }

    extern "C" fn on_signal(_: i32) {
        // both calls are async-signal-safe
        PRESSED.store(true, Ordering::Relaxed);
        // SAFETY: `signal` with SIG_DFL restores the default action; no memory is involved
        unsafe { signal(SIGINT, SIG_DFL) };
    }

    pub fn install() {
        let f: extern "C" fn(i32) = on_signal;
        // SAFETY: the handler is a function with the C signature `void (*)(int)` that lives as
        // long as the program and only stores into an atomic and calls `signal`
        unsafe { signal(SIGINT, f as usize) };
    }
}

#[cfg(windows)]
mod imp {
    use super::{Ordering, PRESSED};

    const CTRL_C_EVENT: u32 = 0;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }

    unsafe extern "system" fn on_event(event: u32) -> i32 {
        // handled (1) the first time; the second one goes on to the default handler (0)
        i32::from(event == CTRL_C_EVENT && !PRESSED.swap(true, Ordering::Relaxed))
    }

    pub fn install() {
        // SAFETY: the handler has the documented signature, lives as long as the program and
        // only touches an atomic
        unsafe { SetConsoleCtrlHandler(Some(on_event), 1) };
    }
}

#[cfg(not(any(unix, windows)))]
mod imp {
    pub fn install() {}
}
