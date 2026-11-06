//! A scratch directory for tests that is removed when dropped, also when the test panics
//! (an identity run on Windows left 86 `fs-*` directories in the temp dir).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// `<temp>/<prefix>-<pid>-<seq>`, fresh and empty; removed (with its contents) on drop.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    /// A new directory, unique per call within this process.
    pub fn new(prefix: &str) -> TempDir {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("{prefix}-{}-{seq}", proc_tag()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        TempDir(p)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

/// The process id; wasm32 (WASI) has none (`std::process::id()` panics there), so the start
/// time in nanoseconds stands in, taken once per instance.
fn proc_tag() -> String {
    #[cfg(not(target_family = "wasm"))]
    {
        std::process::id().to_string()
    }
    #[cfg(target_family = "wasm")]
    {
        static TAG: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        TAG.get_or_init(|| {
            let ns = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos());
            format!("w{ns:x}")
        })
        .clone()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn removed_on_drop_and_on_panic() {
        let d = super::TempDir::new("fs-spec-tempdir");
        let p = d.path().to_path_buf();
        std::fs::write(p.join("x"), b"x").unwrap();
        assert!(p.is_dir());
        drop(d);
        assert!(!p.exists());
        let p2 = std::panic::catch_unwind(|| {
            let d = super::TempDir::new("fs-spec-tempdir");
            std::fs::write(d.path().join("y"), b"y").unwrap();
            let p = d.path().to_path_buf();
            std::panic::panic_any(p)
        })
        .unwrap_err();
        let p2 = p2.downcast::<std::path::PathBuf>().unwrap();
        assert!(!p2.exists());
    }
}
