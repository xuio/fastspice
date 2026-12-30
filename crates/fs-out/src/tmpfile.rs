//! Engine scratch files that leave nothing behind, even when the process is killed.
//!
//! Unix: the path is unlinked right after `create_new`; the open handle keeps the data until
//! the last handle closes (the kernel frees it on any exit, SIGKILL included). Windows: the
//! file is opened with `FILE_FLAG_DELETE_ON_CLOSE`, so the OS removes it when the last handle
//! closes (also on process termination). Elsewhere, or if the unlink fails, the path is removed
//! when the [`ScratchFile`] drops (the old behaviour).

use std::fs::File;
use std::io;
use std::path::PathBuf;

/// An open scratch file. `path` is for messages only: on Unix and Windows no name refers to
/// the data any more (Windows: until the last handle closes).
#[derive(Debug)]
pub(crate) struct ScratchFile {
    pub(crate) path: PathBuf,
    pub(crate) file: File,
    /// The path still names the file and is removed on drop (unlink failed / other platform).
    remove_on_drop: bool,
}

/// The per-process part of scratch file names: the process id where the platform has one.
/// wasm32 (WASI) has no process id (`std::process::id()` panics there), so the tag is
/// the start time in nanoseconds, taken once per instance; `create_new` still refuses an
/// existing name, so a collision becomes a reported spill error, never shared data.
pub(crate) fn proc_tag() -> String {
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

impl Drop for ScratchFile {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

impl ScratchFile {
    /// Creates `path` (it must not exist) for reading and writing. `append`: every write goes
    /// to the end of the file whatever the handle's position (positional reads through a
    /// shared handle then never move the writer).
    pub(crate) fn create(path: PathBuf, append: bool) -> io::Result<ScratchFile> {
        let mut o = std::fs::OpenOptions::new();
        o.read(true).create_new(true);
        if append {
            o.append(true);
        } else {
            o.write(true);
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
            const DELETE: u32 = 0x0001_0000;
            const GENERIC_READ: u32 = 0x8000_0000;
            const GENERIC_WRITE: u32 = 0x4000_0000;
            const FILE_APPEND_DATA: u32 = 0x0004;
            const SYNCHRONIZE: u32 = 0x0010_0000;
            let write = if append {
                FILE_APPEND_DATA | SYNCHRONIZE
            } else {
                GENERIC_WRITE
            };
            o.access_mode(GENERIC_READ | write | DELETE)
                .custom_flags(FILE_FLAG_DELETE_ON_CLOSE);
        }
        let file = o.open(&path)?;
        let remove_on_drop = if cfg!(unix) {
            std::fs::remove_file(&path).is_err()
        } else {
            !cfg!(windows)
        };
        // after the unlink: a kill at the mark must find no path
        mark_created();
        Ok(ScratchFile {
            path,
            file,
            remove_on_drop,
        })
    }
}

impl ScratchFile {
    /// A second handle on the file for the writer. WASI preview 1 has no `fd_dup`
    /// (`File::try_clone` is unsupported there), but there the path still names the file
    /// (removed on drop), so it is opened again for appending.
    pub(crate) fn writer(&self) -> io::Result<File> {
        #[cfg(not(target_family = "wasm"))]
        {
            self.file.try_clone()
        }
        #[cfg(target_family = "wasm")]
        {
            std::fs::OpenOptions::new().append(true).open(&self.path)
        }
    }
}

/// Test hook (e2e): with `FASTSPICE_TEST_SCRATCH_MARK=<path>` set, every scratch file
/// creation also creates `<path>`, so a test can kill the process while one is open. One
/// environment read per scratch file (never per row).
fn mark_created() {
    if let Some(p) = std::env::var_os("FASTSPICE_TEST_SCRATCH_MARK") {
        let _ = std::fs::write(p, b"");
    }
}

/// Reads `file` sequentially from offset 0 by positional reads (`pread` / `seek_read`), so
/// several readers and an appending writer can share one handle.
pub(crate) struct PosReader<'a> {
    file: &'a File,
    off: u64,
}

impl<'a> PosReader<'a> {
    pub(crate) fn new(file: &'a File) -> Self {
        PosReader { file, off: 0 }
    }
}

impl io::Read for PosReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(unix)]
        let n = std::os::unix::fs::FileExt::read_at(self.file, buf, self.off)?;
        #[cfg(windows)]
        let n = std::os::windows::fs::FileExt::seek_read(self.file, buf, self.off)?;
        #[cfg(not(any(unix, windows)))]
        let n = {
            use std::io::Seek;
            let mut f = self.file;
            f.seek(io::SeekFrom::Start(self.off))?;
            io::Read::read(&mut f, buf)?
        };
        self.off += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    /// The name tag never calls a process-id API that panics on wasm32; it is stable
    /// within the process, and natively it is still the process id (old scratch names).
    #[test]
    fn proc_tag_stable() {
        let t = super::proc_tag();
        assert!(!t.is_empty());
        assert_eq!(t, super::proc_tag());
        #[cfg(not(target_family = "wasm"))]
        assert_eq!(t, std::process::id().to_string());
    }
}
