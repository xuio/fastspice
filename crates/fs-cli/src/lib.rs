//! FastSPICE, a circuit simulator, as a library.
//!
//! ```
//! # extern crate fs_cli as fastspice; // (its name in this repository)
//! use fastspice::{Circuit, Run};
//!
//! let divider = Circuit::from_text("* divider\nV1 in 0 10\nR1 in out 1k\nR2 out 0 1k\n.op\n.end")?;
//! let out = divider.run(&Run::new())?;
//! assert_eq!(out.step().value("V(out)"), Some(5.0));
//!
//! let out = divider.run(&Run::new().set("R2", 4e3))?;
//! assert_eq!(out.step().value("V(out)"), Some(8.0));
//! # Ok::<(), fastspice::Error>(())
//! ```
//!
//! **Experimental:** what is listed here may change in a minor version, never in a patch version.
//! Everything that is hidden from this documentation belongs to the `fastspice` program and
//! carries no promise.
//!
//! On x86-64 a project that uses this crate needs a file `.cargo/config.toml` with
//!
//! ```toml
//! [target.'cfg(target_arch = "x86_64")']
//! rustflags = ["-C", "target-cpu=x86-64-v3"]
//! ```
//!
//! For those who work on this crate: [`job`] is the batch job and [`engine`] the fs-core adapter,
//! shared by the program (`main.rs`), the Python binding (`fs-py`) and the API above ([`api`]).
//!
//! Panic locations: a panic hook calls [`record_panic`] (the CLI installs one that only
//! records; fs-py chains it in front of the previous hook); [`panic_location`] reads the
//! location of the last panic on the current thread for the internal-error message.

// The `.raw` header / `.log` program line print `fs_out::PRODUCT_VERSION`; keep it equal to
// this crate's version (checked at compile time below).
const _: () = assert!(
    fs_out::same_str(fs_out::PRODUCT_VERSION, env!("CARGO_PKG_VERSION")),
    "fs_out::PRODUCT_VERSION must equal this crate's version (bump crates/fs-ir/src/lib.rs)"
);

#[doc(hidden)]
pub mod analyze;
#[doc(hidden)]
pub mod analyze_power;
#[doc(hidden)]
pub mod analyze_stability;
#[doc(hidden)]
pub mod analyze_stats;
mod api;
#[doc(hidden)]
pub mod bundle;
#[doc(hidden)]
pub mod cli;
#[doc(hidden)]
pub mod cpu;
#[doc(hidden)]
pub mod dist;
#[cfg(all(test, feature = "fs-core-api"))]
mod e2e;
#[doc(hidden)]
pub mod emc;
#[doc(hidden)]
pub mod emcnet;
#[doc(hidden)]
pub mod emi;
#[doc(hidden)]
pub mod engine;
#[doc(hidden)]
pub mod fft;
#[doc(hidden)]
pub mod fralist;
#[doc(hidden)]
pub mod gitcommit;
mod halving;
#[doc(hidden)]
pub mod ibis;
#[cfg(not(target_family = "wasm"))]
#[doc(hidden)]
pub mod interrupt;
#[doc(hidden)]
pub mod job;
#[doc(hidden)]
pub mod level;
#[doc(hidden)]
pub mod lines;
#[doc(hidden)]
pub mod netlist;
#[doc(hidden)]
pub use fs_out::meas::sort as meas_sort;
#[doc(hidden)]
pub mod model_cache;
mod noisecols;
#[doc(hidden)]
pub mod notices;
#[cfg(not(target_family = "wasm"))]
#[doc(hidden)]
pub mod opt;
mod outfiles;
#[doc(hidden)]
pub mod par;
mod points;
#[doc(hidden)]
pub mod pool;
#[doc(hidden)]
pub mod pulses;
#[doc(hidden)]
pub mod pyres;
#[doc(hidden)]
pub mod qos;
#[doc(hidden)]
pub mod rawsel;
#[doc(hidden)]
pub mod remote;
mod runtimes;
mod share;
#[doc(hidden)]
pub mod snp;
#[doc(hidden)]
pub mod snp_model;
#[doc(hidden)]
pub mod steppool;
#[doc(hidden)]
pub mod stepsplit;
#[doc(hidden)]
pub mod study;
#[doc(hidden)]
pub mod study_file;
#[doc(hidden)]
pub mod study_journal;
mod study_warnings;
#[doc(hidden)]
pub mod tcp;
#[cfg(not(target_family = "wasm"))]
#[doc(hidden)]
pub mod tls;
#[cfg(target_family = "wasm")]
#[path = "tls_wasm.rs"]
#[doc(hidden)]
pub mod tls;
#[doc(hidden)]
pub mod tol;
#[doc(hidden)]
pub mod transport;
#[doc(hidden)]
pub mod tune;
#[doc(hidden)]
pub mod variants;
#[doc(hidden)]
pub mod wire;

pub use api::{
    Cancel, Circuit, CircuitOptions, Complex, Dialect, Error, ErrorKind, Finding, Library,
    Measured, Output, Run, State, Step, Vector, cpu_supported, set_threads,
};

use std::cell::RefCell;

/// The engine's source identity (`build.rs`: a hash of the workspace sources; `unknown` when
/// they were not readable at build time). Printed by `fastspice --version` as `source <hash>`;
/// `xtask fsref` keys its reference store on it.
#[doc(hidden)]
pub const SOURCE_HASH: &str = env!("FASTSPICE_SRC_HASH");

/// The git commit the binary was built from ([`gitcommit`]: 12 hex digits, `+dirty` when the
/// sources differed from it, else `unknown`). Printed by `fastspice --version` as
/// `commit <id>`; informational only, [`SOURCE_HASH`] stays the engine identity.
#[doc(hidden)]
pub const GIT_COMMIT: &str = env!("FASTSPICE_GIT_COMMIT");

thread_local! {
    static PANIC_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Record where a panic happened (call from a panic hook; per thread).
#[doc(hidden)]
pub fn record_panic(info: &std::panic::PanicHookInfo<'_>) {
    let at = info
        .location()
        .map(|l| format!("{}:{}", l.file(), l.line()));
    // `try_with`: a panic during thread teardown must not panic again in the hook
    let _ = PANIC_AT.try_with(|p| {
        if let Ok(mut p) = p.try_borrow_mut() {
            *p = at;
        }
    });
}

/// Where the last panic on this thread happened (`" at file:line"`, or empty).
#[doc(hidden)]
pub fn panic_location() -> String {
    PANIC_AT
        .try_with(|p| p.try_borrow().ok().and_then(|g| g.clone()))
        .ok()
        .flatten()
        .map_or(String::new(), |l| format!(" at {l}"))
}
