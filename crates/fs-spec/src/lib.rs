//! Spec version, constants and shared spec functions.
//!
//! Modules: `defaults` and `guards` (changes to them are spec changes), `limit`, `wave` and
//! `breakpoints`.
// `!(a >= b)` forms are deliberate: the spec text fixes NaN behaviour.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod breakpoints;
pub mod defaults;
pub mod exprop;
pub mod fra;
pub mod fs2;
pub mod guards;
pub mod limit;
pub mod op;
pub mod random;
pub mod sha256;
pub mod stack;
pub mod steady;
pub mod sweep;
pub mod tempdir;
#[cfg(not(target_arch = "wasm32"))]
pub mod testproc;
pub mod wave;

use serde::{Deserialize, Serialize};

/// Numerical spec version. Every run records it; T0 implements every supported version.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum SpecVersion {
    /// FSSPEC-1. Retired: not supported; still
    /// selectable with `--spec FSSPEC-1` as a diagnostic switch (Newton v1) until the
    /// pre-release cleanup removes it. Its rules stay normative as the base of FSSPEC-2.
    Fs1,
    /// FSSPEC-2: FSSPEC-1 plus S1 iteration-1 acceptance with COOL, S2 linear
    /// predictor, S3 early LTE abort, S4 bounded L phase of the matrix ordering.
    /// The default and the only supported version since 2026-10-09.
    Fs2,
}

impl SpecVersion {
    /// The default spec version of a run (FSSPEC-2 since 2026-10-09).
    pub const LATEST: SpecVersion = SpecVersion::Fs2;
    /// Every supported version (T0 implements all of them).
    pub const ALL: [SpecVersion; 2] = [SpecVersion::Fs1, SpecVersion::Fs2];
    pub fn name(self) -> &'static str {
        match self {
            SpecVersion::Fs1 => "FSSPEC-1",
            SpecVersion::Fs2 => "FSSPEC-2",
        }
    }
    /// By name (`FSSPEC-1`, `FSSPEC-2`; case-insensitive).
    pub fn parse(s: &str) -> Option<SpecVersion> {
        Self::ALL
            .into_iter()
            .find(|v| v.name().eq_ignore_ascii_case(s))
    }
}

/// `max(a,b)` as the spec writes it: `a > b ? a : b` (NaN and -0 behaviour follow from this text).
#[inline(always)]
pub fn fmax(a: f64, b: f64) -> f64 {
    if a > b { a } else { b }
}

/// `min(a,b)` as the spec writes it: `a < b ? a : b`.
#[inline(always)]
pub fn fmin(a: f64, b: f64) -> f64 {
    if a < b { a } else { b }
}

/// The fixed NaN bit pattern the engine generates.
pub const NAN: f64 = f64::from_bits(0x7ff8_0000_0000_0000);

/// `AlmostEqualUlps(a, b, n)`: true if a and b are within n ulps (same sign).
pub fn almost_equal_ulps(a: f64, b: f64, max_ulps: u64) -> bool {
    if a == b {
        return true;
    }
    if a.is_nan() || b.is_nan() || (a < 0.0) != (b < 0.0) {
        return false;
    }
    let (ia, ib) = (a.to_bits() as i64, b.to_bits() as i64);
    ia.abs_diff(ib) <= max_ulps
}

/// The calling crate's manifest directory, for tests that read committed files (decks,
/// fixtures, reference data). Cross-built test binaries run away from the build tree
/// (D33; `xtask identity`): if `FS_REPO_ROOT` is set at run time the directory is
/// `$FS_REPO_ROOT/crates/<package name>`, otherwise the compile-time `CARGO_MANIFEST_DIR`.
/// `env!` expands in the caller, so it names the caller's package.
#[macro_export]
macro_rules! manifest_dir {
    () => {
        match ::std::env::var_os("FS_REPO_ROOT") {
            Some(r) => ::std::path::PathBuf::from(r)
                .join("crates")
                .join(env!("CARGO_PKG_NAME")),
            None => ::std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")),
        }
    };
}

/// Whether the committed test input `p` (a deck, fixture or reference file) is there, for tests
/// that skip when the workspace is packaged without its `tests/` tree (nix build). A test
/// whose input is missing must not pass vacuously, so this panics when `p` is absent while the
/// `tests` directory it lives under (its nearest ancestor named `tests`) exists; it returns
/// `false` only when that directory is absent too.
pub fn test_input(p: &std::path::Path) -> bool {
    if p.exists() {
        return true;
    }
    let tests = p
        .ancestors()
        .find(|a| a.file_name().is_some_and(|n| n == "tests"));
    match tests {
        Some(t) if !t.is_dir() => false,
        _ => panic!(
            "committed test input {} is missing (its tests/ tree is present, so the test would \
             pass without checking anything)",
            p.display()
        ),
    }
}

/// [`test_input`] and read `p` as text: `None` only when the workspace has no `tests/` tree.
pub fn read_test_input(p: impl AsRef<std::path::Path>) -> Option<String> {
    let p = p.as_ref();
    test_input(p)
        .then(|| std::fs::read_to_string(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())))
}

/// [`read_test_input`] for binary files.
pub fn read_test_bytes(p: impl AsRef<std::path::Path>) -> Option<Vec<u8>> {
    let p = p.as_ref();
    test_input(p).then(|| std::fs::read(p).unwrap_or_else(|e| panic!("read {}: {e}", p.display())))
}

/// [`read_test_input`] and `parse` the text. A committed fixture that does not parse (bad
/// json, a missing or mistyped field) fails the test instead of turning into a silent skip, so
/// this panics when `parse` returns `None`; `None` only when the workspace has no `tests/` tree.
pub fn parse_test_input<T>(
    p: impl AsRef<std::path::Path>,
    parse: impl FnOnce(&str) -> Option<T>,
) -> Option<T> {
    let p = p.as_ref();
    let s = read_test_input(p)?;
    Some(parse(&s).unwrap_or_else(|| {
        panic!(
            "committed test input {} is malformed (the test would skip without checking \
             anything)",
            p.display()
        )
    }))
}

#[cfg(not(target_arch = "wasm32"))]
pub use testproc::OutputTimeout;

/// wasm32 stand-in for [`testproc::OutputTimeout`] (2026-10-12): WASI has no threads
/// or process kill, so `output_timeout()` is a plain [`std::process::Command::output`] without a
/// limit. It exists so the fs-cli test sources compile unchanged for `wasm32-wasip1` (the WASM
/// identity build); the hang guard itself is native-only.
#[cfg(target_arch = "wasm32")]
pub trait OutputTimeout {
    /// Same as [`std::process::Command::output`] (no timeout on wasm32).
    fn output_timeout(&mut self) -> std::io::Result<std::process::Output>;
    /// Same as [`std::process::Command::output`] (no timeout on wasm32).
    fn output_timeout_at_least(&mut self, min_s: f64) -> std::io::Result<std::process::Output>;
}

#[cfg(target_arch = "wasm32")]
impl OutputTimeout for std::process::Command {
    fn output_timeout(&mut self) -> std::io::Result<std::process::Output> {
        self.output()
    }
    fn output_timeout_at_least(&mut self, _min_s: f64) -> std::io::Result<std::process::Output> {
        self.output()
    }
}

/// wasm32 stand-in for the `testproc` module: its limits (same values as `testproc.rs`) and the
/// [`OutputTimeout`] stand-in, so the fs-cli test sources build for `wasm32-wasip1`.
#[cfg(target_arch = "wasm32")]
pub mod testproc {
    pub use super::OutputTimeout;
    /// Same as the native `testproc::DEFAULT_TIMEOUT_S` (not enforced on wasm32).
    pub const DEFAULT_TIMEOUT_S: f64 = 300.0;
    /// Same as the native `testproc::SLOW_TIMEOUT_S` (not enforced on wasm32).
    pub const SLOW_TIMEOUT_S: f64 = 1800.0;
}

/// Path of a workspace binary for integration tests: `$FS_BIN_EXE_<name>` at run time if set
/// (cross-built test binaries, [`manifest_dir!`]), else cargo's `CARGO_BIN_EXE_<name>`.
#[macro_export]
macro_rules! bin_exe {
    ($name:literal) => {
        match ::std::env::var_os(concat!("FS_BIN_EXE_", $name)) {
            Some(p) => ::std::path::PathBuf::from(p),
            None => ::std::path::PathBuf::from(env!(concat!("CARGO_BIN_EXE_", $name))),
        }
    };
}

#[cfg(test)]
mod test_input_tests {
    use super::{parse_test_input, read_test_input, test_input};

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("fs-spec-f949-{tag}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn present_input_is_read() {
        let d = scratch("present");
        std::fs::create_dir_all(d.join("tests/decks")).unwrap();
        std::fs::write(d.join("tests/decks/a.net"), "x").unwrap();
        assert!(test_input(&d.join("tests/decks/a.net")));
        assert_eq!(
            read_test_input(d.join("tests/decks/a.net")).as_deref(),
            Some("x")
        );
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn packaged_without_tests_tree_skips() {
        let d = scratch("packaged");
        assert!(!test_input(&d.join("tests/decks/a.net")));
        assert_eq!(read_test_input(d.join("tests/decks/a.net")), None);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A missing deck under a present tests/ tree fails instead of skipping.
    #[test]
    #[should_panic(expected = "committed test input")]
    fn missing_input_in_a_present_tests_tree_fails() {
        let d = scratch("missing");
        std::fs::create_dir_all(d.join("tests/decks")).unwrap();
        test_input(&d.join("tests/decks/gone.net"));
    }

    /// A well-formed fixture parses; without a tests/ tree the parse is skipped.
    #[test]
    fn parsed_input_is_returned() {
        let d = scratch("parsed");
        std::fs::create_dir_all(d.join("tests/fixtures")).unwrap();
        std::fs::write(d.join("tests/fixtures/a.json"), "42").unwrap();
        let n = parse_test_input(d.join("tests/fixtures/a.json"), |s| s.parse::<u32>().ok());
        assert_eq!(n, Some(42));
        let none = parse_test_input(d.join("x/tests/fixtures/a.json"), |s| Some(s.len()));
        assert_eq!(none, None);
        std::fs::remove_dir_all(&d).ok();
    }

    /// A malformed committed fixture fails instead of skipping.
    #[test]
    #[should_panic(expected = "is malformed")]
    fn malformed_input_in_a_present_tests_tree_fails() {
        let d = scratch("malformed");
        std::fs::create_dir_all(d.join("tests/fixtures")).unwrap();
        std::fs::write(d.join("tests/fixtures/a.json"), "{not json").unwrap();
        parse_test_input(d.join("tests/fixtures/a.json"), |s| s.parse::<u32>().ok());
    }
}
