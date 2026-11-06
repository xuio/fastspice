//! The git commit a binary was built from: `fastspice --version` prints `commit <id>`.
//! Shared by `build.rs` (`#[path]` module) and the crate; std only, no I/O here (build.rs reads
//! the sources and passes their values in).
//!
//! Sources, first valid one wins:
//! 1. `$FS_COMMIT` at build time (release.sh exports it; any build may set it);
//! 2. `git rev-parse HEAD` when the workspace root is itself the top level of a git checkout
//!    (a parent repository never counts), `+dirty` when a file of the source-hash scope
//!    (`Cargo.toml`, `Cargo.lock`, `crates/*/{Cargo.toml,build.rs,src/**}`) differs from HEAD
//!    or is untracked;
//! 3. the stamp file `<workspace>/.fs-commit` that a job-queue sync writes into synced work trees (synced
//!    trees carry no `.git`);
//! 4. `unknown`.
//!
//! The value is informational only: it never reaches a simulation output (`source <hash>`
//! stays the engine identity).

/// Hex digits of the commit hash that are printed.
pub const COMMIT_LEN: usize = 12;

/// Suffix of a commit whose source-hash scope differed from the commit at build time.
pub const DIRTY: &str = "+dirty";

/// `<12..40 hex digits>[+dirty]` (surrounding whitespace ignored) -> the printed form: the hash
/// lowercased and cut to [`COMMIT_LEN`], the suffix kept; None for anything else (shorter ids
/// are refused, so every printed id has the same, unambiguous length).
pub fn parse_commit(s: &str) -> Option<String> {
    let t = s.trim();
    let (hex, dirty) = match t.strip_suffix(DIRTY) {
        Some(h) => (h, true),
        None => (t, false),
    };
    let ok = (COMMIT_LEN..=40).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
    if !ok {
        return None;
    }
    let short = hex[..hex.len().min(COMMIT_LEN)].to_ascii_lowercase();
    Some(if dirty { short + DIRTY } else { short })
}

/// The printed commit id from the sources in priority order (see the module comment):
/// `env` = `$FS_COMMIT`, `head` = `git rev-parse HEAD` of the workspace checkout, `dirty` = its
/// source scope differs from HEAD, `stamp` = content of `.fs-commit`. An invalid value of a
/// source is skipped, not printed.
pub fn commit_id(
    env: Option<&str>,
    head: Option<&str>,
    dirty: bool,
    stamp: Option<&str>,
) -> String {
    if let Some(c) = env.and_then(parse_commit) {
        return c;
    }
    if let Some(c) = head.and_then(|h| parse_commit(h).filter(|c| !c.ends_with(DIRTY))) {
        return if dirty { c + DIRTY } else { c };
    }
    stamp
        .and_then(parse_commit)
        .unwrap_or_else(|| "unknown".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: &str = "039e88e7ABCDEF0123456789abcdef0123456789";

    #[test]
    fn parse_accepts_hex_with_optional_dirty() {
        assert_eq!(parse_commit(H).as_deref(), Some("039e88e7abcd"));
        assert_eq!(
            parse_commit(" 039E88E7abcd\n").as_deref(),
            Some("039e88e7abcd")
        );
        assert_eq!(
            parse_commit("039e88e7abcdef+dirty").as_deref(),
            Some("039e88e7abcd+dirty")
        );
        for bad in [
            "",
            "unknown",
            "039e88e7abc",
            "039e88e+dirty",
            "xyz123456789",
            "039e88e7+dirt",
            &format!("{H}0"),
        ] {
            assert_eq!(parse_commit(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn sources_in_priority_order() {
        let g = "1111111111111111111111111111111111111111";
        let s = "2222222222222222222222222222222222222222+dirty";
        assert_eq!(commit_id(Some(H), Some(g), true, Some(s)), "039e88e7abcd");
        // an invalid env value is ignored, not printed
        assert_eq!(
            commit_id(Some("v1.0"), Some(g), false, None),
            "111111111111"
        );
        assert_eq!(
            commit_id(None, Some(g), true, Some(s)),
            "111111111111+dirty"
        );
        assert_eq!(commit_id(None, None, true, Some(s)), "222222222222+dirty");
        assert_eq!(
            commit_id(Some(""), Some("fatal: not a git"), false, Some("")),
            "unknown"
        );
        assert_eq!(commit_id(None, None, false, None), "unknown");
    }
}
