//! Scheduling classes.
//!
//! - Writer thread: on macOS the `.raw` / stream writer runs at QoS UTILITY so that its
//!   large `write()` copies go to an efficiency core instead of sharing a performance core's
//!   cache with the solver thread. Elsewhere nothing changes.
//! - Host class (f, `--hosts ...?qos=`, `fastspice worker --qos`): a worker host's deck
//!   processes run at a lower priority so that the host stays usable for its other work.
//!   `utility`: nice 10 (macOS also QoS UTILITY; Windows BELOW_NORMAL); `background`: nice 19
//!   (macOS QoS BACKGROUND: efficiency cores, throttled I/O; Windows IDLE). The worker applies
//!   it to itself and hands it to its deck processes as `FASTSPICE_QOS` (macOS QoS is per
//!   thread and not inherited across `exec`). Results never depend on it.
#![allow(unsafe_code)] // calls into libc / libSystem / kernel32 below

use std::sync::atomic::{AtomicU8, Ordering};

/// The environment variable a deck process reads its class from ([`install`]).
pub const ENV: &str = "FASTSPICE_QOS";

/// A process's scheduling class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    Default,
    Utility,
    Background,
}

impl Class {
    pub fn parse(s: &str) -> Option<Class> {
        match s.to_ascii_lowercase().as_str() {
            "default" => Some(Class::Default),
            "utility" => Some(Class::Utility),
            "background" => Some(Class::Background),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Class::Default => "default",
            Class::Utility => "utility",
            Class::Background => "background",
        }
    }
}

/// The class [`apply`] set (0 default, 1 utility, 2 background).
static CLASS: AtomicU8 = AtomicU8::new(0);

/// Install the writer-thread hook and the class of `FASTSPICE_QOS` (call once, early in `main`,
/// before other threads start: they inherit the class). An unknown value is ignored.
pub fn install() {
    if let Some(c) = std::env::var(ENV).ok().as_deref().and_then(Class::parse) {
        apply(c);
    }
    #[cfg(target_os = "macos")]
    fs_out::fsrs::set_writer_init(writer_utility);
}

/// Run this process (the calling thread and the threads and child processes it starts later)
/// at class `c`. Best effort: a class the OS refuses (e.g. a lower nice value than the current
/// one without privileges) leaves the priority as it is.
pub fn apply(c: Class) {
    CLASS.store(c as u8, Ordering::Relaxed);
    let nice = match c {
        Class::Default => return,
        Class::Utility => 10,
        Class::Background => 19,
    };
    #[cfg(unix)]
    {
        // PRIO_PROCESS is 0 on Linux and macOS; who 0 = this process (on Linux: this thread,
        // inherited by the threads it creates)
        // SAFETY: setpriority takes three integers and returns an error code (ignored).
        let _ = unsafe { setpriority(0, 0, nice) };
    }
    #[cfg(target_os = "macos")]
    {
        let qos = if c == Class::Background {
            QOS_CLASS_BACKGROUND
        } else {
            QOS_CLASS_UTILITY
        };
        // SAFETY: only changes the calling thread's QoS class (threads it creates inherit it).
        let _ = unsafe { pthread_set_qos_class_self_np(qos, 0) };
    }
    #[cfg(not(unix))]
    let _ = nice;
    #[cfg(windows)]
    {
        let class = if c == Class::Background {
            IDLE_PRIORITY_CLASS
        } else {
            BELOW_NORMAL_PRIORITY_CLASS
        };
        // SAFETY: GetCurrentProcess returns a pseudo handle that needs no closing;
        // SetPriorityClass changes this process's priority class and returns a BOOL (ignored).
        let _ = unsafe { SetPriorityClass(GetCurrentProcess(), class) };
    }
}

/// The class this process runs at.
pub fn current() -> Class {
    match CLASS.load(Ordering::Relaxed) {
        1 => Class::Utility,
        2 => Class::Background,
        _ => Class::Default,
    }
}

#[cfg(target_os = "macos")]
const QOS_CLASS_UTILITY: u32 = 0x11;
#[cfg(target_os = "macos")]
const QOS_CLASS_BACKGROUND: u32 = 0x09;

#[cfg(target_os = "macos")]
fn writer_utility() {
    // a background process keeps its writer at background (UTILITY would raise it)
    if current() == Class::Background {
        return;
    }
    // SAFETY: pthread_set_qos_class_self_np only changes the calling thread's QoS class; it takes
    // two integers and returns an error code (ignored: the writer works at any class).
    let _ = unsafe { pthread_set_qos_class_self_np(QOS_CLASS_UTILITY, 0) };
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
}

#[cfg(unix)]
unsafe extern "C" {
    fn setpriority(which: i32, who: u32, prio: i32) -> i32;
}

#[cfg(windows)]
const IDLE_PRIORITY_CLASS: u32 = 0x40;
#[cfg(windows)]
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x4000;

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentProcess() -> *mut core::ffi::c_void;
    fn SetPriorityClass(process: *mut core::ffi::c_void, class: u32) -> i32;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn class_names() {
        for c in [Class::Default, Class::Utility, Class::Background] {
            assert_eq!(Class::parse(c.name()), Some(c));
        }
        assert_eq!(Class::parse("Background"), Some(Class::Background));
        assert_eq!(Class::parse("low"), None);
    }
}
