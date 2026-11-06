//! The engine's source identity (`fastspice --version`: `source <hash>`):
//! FNV-1a 128 over every workspace crate's `Cargo.toml`, `build.rs` and `src/` tree plus the
//! workspace `Cargo.toml` and `Cargo.lock`, in sorted path order (`/` separators, so the same
//! checkout gives the same hash on every platform). It covers more than the binary links
//! (tests excluded, other crates included): a change anywhere in it is taken as a possible
//! result change. `xtask fsref` keys its reference store on it, so a reference is never served
//! to a different engine. `unknown` when the workspace sources are not readable.
//!
//! Also the git commit (`fastspice --version`: `commit <id>`; sources and priority in
//! `src/gitcommit.rs`), as `FASTSPICE_GIT_COMMIT`. Informational only: no simulation output
//! depends on it.

#[path = "src/gitcommit.rs"]
mod gitcommit;

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("cargo"));
    let crates = manifest.join("..");
    let root = crates.join("..");
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut ok = true;
    for f in ["Cargo.toml", "Cargo.lock"] {
        let p = root.join(f);
        println!("cargo:rerun-if-changed={}", p.display());
        files.push((f.to_string(), p));
    }
    match std::fs::read_dir(&crates) {
        Ok(rd) => {
            for e in rd.flatten() {
                let dir = e.path();
                let name = e.file_name().to_string_lossy().into_owned();
                if !dir.join("Cargo.toml").is_file() {
                    continue;
                }
                for f in ["Cargo.toml", "build.rs"] {
                    let p = dir.join(f);
                    if p.is_file() {
                        println!("cargo:rerun-if-changed={}", p.display());
                        files.push((format!("crates/{name}/{f}"), p));
                    }
                }
                let src = dir.join("src");
                if src.is_dir() {
                    println!("cargo:rerun-if-changed={}", src.display());
                    ok &= walk(&src, &format!("crates/{name}/src"), &mut files);
                }
            }
        }
        Err(_) => ok = false,
    }
    files.sort();
    let mut h: u128 = 0x6c62272e07bb014262b821756295c58d;
    let mut feed = |b: &[u8]| {
        for &x in b {
            h ^= u128::from(x);
            h = h.wrapping_mul(0x0000000001000000000000000000013b);
        }
    };
    for (rel, p) in &files {
        match std::fs::read(p) {
            Ok(b) => {
                feed(rel.as_bytes());
                feed(&[0]);
                feed(&(b.len() as u64).to_le_bytes());
                feed(&b);
            }
            Err(_) => ok = false,
        }
    }
    let id = if ok && files.len() > 2 {
        format!("{h:032x}")
    } else {
        "unknown".to_string()
    };
    println!("cargo:rustc-env=FASTSPICE_SRC_HASH={id}");
    println!("cargo:rustc-env=FASTSPICE_GIT_COMMIT={}", git_commit(&root));
}

/// The `commit` line's value (see `src/gitcommit.rs`). Emits the rerun triggers of the source it
/// used: `FS_COMMIT` always; the checkout's HEAD and branch ref files, only those that exist (a
/// missing rerun-if-changed path makes cargo rerun the script on every build); the stamp file.
/// Source-scope edits (the dirty flag) already rerun the script through the triggers above.
fn git_commit(root: &Path) -> String {
    println!("cargo:rerun-if-env-changed=FS_COMMIT");
    let env = std::env::var("FS_COMMIT").ok();
    if let Some(c) = env.as_deref().and_then(gitcommit::parse_commit) {
        return c;
    }
    let (head, dirty) = git_checkout(root).unwrap_or((None, false));
    let stamp_path = root.join(".fs-commit");
    let stamp = if head.is_none() && stamp_path.is_file() {
        println!("cargo:rerun-if-changed={}", stamp_path.display());
        std::fs::read_to_string(&stamp_path).ok()
    } else {
        None
    };
    gitcommit::commit_id(None, head.as_deref(), dirty, stamp.as_deref())
}

/// `git <args>` in `root`: trimmed stdout on success, else None (no git, not a checkout).
fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// (HEAD, dirty) of the git checkout whose top level is `root`; None when `root` is not the top
/// level of a checkout (a synced job dir inside some other repository must not take its HEAD).
fn git_checkout(root: &Path) -> Option<(Option<String>, bool)> {
    let top = git(root, &["rev-parse", "--show-toplevel"])?;
    let same = match (std::fs::canonicalize(&top), std::fs::canonicalize(root)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    if !same {
        return None;
    }
    let mut watch = vec!["HEAD".to_string(), "packed-refs".to_string()];
    if let Some(r) = git(root, &["symbolic-ref", "-q", "HEAD"]) {
        watch.push(r);
    }
    for w in &watch {
        if let Some(p) = git(
            root,
            &["rev-parse", "--path-format=absolute", "--git-path", w],
        ) {
            let p = PathBuf::from(p);
            if p.exists() {
                println!("cargo:rerun-if-changed={}", p.display());
            } else if let Some(d) = p.parent().filter(|d| d.is_dir()) {
                // a packed-only branch ref: its loose file appears at the next commit
                println!("cargo:rerun-if-changed={}", d.display());
            }
        }
    }
    let head = git(root, &["rev-parse", "HEAD"]);
    let status = git(
        root,
        &[
            "status",
            "--porcelain",
            "--untracked-files=all",
            "--",
            "Cargo.toml",
            "Cargo.lock",
            ":(glob)crates/*/Cargo.toml",
            ":(glob)crates/*/build.rs",
            ":(glob)crates/*/src/**",
        ],
    );
    // a failed status counts as dirty: the bare commit would claim more than is known
    let dirty = status.is_none_or(|s| !s.is_empty());
    Some((head, dirty))
}

/// Every file below `dir` as (`rel/...`, path); false when a directory cannot be read.
fn walk(dir: &Path, rel: &str, out: &mut Vec<(String, PathBuf)>) -> bool {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return false;
    };
    let mut ok = true;
    for e in rd.flatten() {
        let p = e.path();
        let r = format!("{rel}/{}", e.file_name().to_string_lossy());
        if p.is_dir() {
            ok &= walk(&p, &r, out);
        } else {
            out.push((r, p));
        }
    }
    ok
}
