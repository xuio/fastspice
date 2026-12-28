//! `FIT_CODE`: a hash of the source of everything a fit is computed with. It is part of the key of
//! stored fits ([`stored`](src/stored.rs)), so a store never answers with the model of another
//! version of the fit, without a version number that somebody has to remember.
//!
//! In an install from crates.io the other crates do not lie beside this one: there the versions in the
//! key stand for them ([`stored`](src/stored.rs), `versions`).

use std::path::{Path, PathBuf};

fn sources(p: &Path, out: &mut Vec<PathBuf>) {
    if p.is_dir() {
        for e in std::fs::read_dir(p).into_iter().flatten().flatten() {
            sources(&e.path(), out);
        }
    } else if p.extension().is_some_and(|e| e == "rs") {
        out.push(p.to_path_buf());
    }
}

fn main() {
    let root = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("set by cargo"));
    // FNV-1a, 64 bits
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut eat = |b: u8| h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    for dir in [
        "src",
        "../fs-libm/src",
        "../fs-lu/src",
        "../fs-dev/src/rlgc",
        "../fs-dev/src/snptran.rs",
    ] {
        let dir = root.join(dir);
        // to watch a path that does not exist would run this script in every build
        if !dir.exists() {
            continue;
        }
        println!("cargo::rerun-if-changed={}", dir.display());
        let mut files = Vec::new();
        sources(&dir, &mut files);
        // the same order and the same line ends everywhere
        files.sort();
        for f in files {
            let text = std::fs::read(&f).unwrap_or_default();
            text.into_iter().filter(|b| *b != b'\r').for_each(&mut eat);
        }
    }
    println!("cargo::rustc-env=FIT_CODE={h:016x}");
}
