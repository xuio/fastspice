//! Library side of the `fastspice` CLI: the batch job ([`job`]) and the fs-core
//! adapter ([`engine`]), shared by the binary (`main.rs`) and the Python binding (`fs-py`), so
//! both run decks through the same code. The binary's behaviour and outputs are defined by
//! `main.rs`; library callers use [`job::run_job`] (in memory, cancellable) and
//! [`job::plan_deck`].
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

pub mod analyze;
pub mod analyze_power;
pub mod analyze_stability;
pub mod analyze_stats;
pub mod bundle;
pub mod cli;
pub mod cpu;
pub mod dist;
#[cfg(all(test, feature = "fs-core-api"))]
mod e2e;
pub mod emc;
pub mod emcnet;
pub mod emi;
pub mod engine;
pub mod fft;
pub mod fralist;
pub mod gitcommit;
mod halving;
pub mod ibis;
#[cfg(not(target_family = "wasm"))]
pub mod interrupt;
pub mod job;
pub mod level;
pub mod lines;
pub mod netlist;
pub use fs_out::meas::sort as meas_sort;
pub mod model_cache;
mod noisecols;
pub mod notices;
#[cfg(not(target_family = "wasm"))]
pub mod opt;
mod outfiles;
pub mod par;
mod points;
pub mod pool;
pub mod pulses;
pub mod pyres;
pub mod qos;
pub mod rawsel;
pub mod remote;
mod runtimes;
mod share;
pub mod snp;
pub mod snp_model;
pub mod steppool;
pub mod stepsplit;
pub mod study;
pub mod study_file;
pub mod study_journal;
mod study_warnings;
pub mod tcp;
#[cfg(not(target_family = "wasm"))]
pub mod tls;
#[cfg(target_family = "wasm")]
#[path = "tls_wasm.rs"]
pub mod tls;
pub mod tol;
pub mod transport;
pub mod tune;
pub mod variants;
pub mod wire;

use std::cell::RefCell;

/// The engine's source identity (`build.rs`: a hash of the workspace sources; `unknown` when
/// they were not readable at build time). Printed by `fastspice --version` as `source <hash>`;
/// `xtask fsref` keys its reference store on it.
pub const SOURCE_HASH: &str = env!("FASTSPICE_SRC_HASH");

/// The git commit the binary was built from ([`gitcommit`]: 12 hex digits, `+dirty` when the
/// sources differed from it, else `unknown`). Printed by `fastspice --version` as
/// `commit <id>`; informational only, [`SOURCE_HASH`] stays the engine identity.
pub const GIT_COMMIT: &str = env!("FASTSPICE_GIT_COMMIT");

thread_local! {
    static PANIC_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// Record where a panic happened (call from a panic hook; per thread).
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
pub fn panic_location() -> String {
    PANIC_AT
        .try_with(|p| p.try_borrow().ok().and_then(|g| g.clone()))
        .ok()
        .flatten()
        .map_or(String::new(), |l| format!(" at {l}"))
}
