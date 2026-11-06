//! The LTspice install's library folders are searched after `--lib` (D18).
use std::path::PathBuf;

use fs_front::{FrontOptions, load};

fn tmp(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("fs-front-libinst-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    // the loader reports canonical paths (macOS: /var -> /private/var)
    d.canonicalize().unwrap()
}

#[test]
fn install_lib_dirs_resolve_includes_after_lib() {
    let root = tmp("a");
    let deck_dir = root.join("deck");
    let inst = root.join("inst");
    let user = root.join("user");
    for d in [&deck_dir, &inst.join("sub"), &user] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(inst.join("sub/only.lib"), "Rlib a 0 7k\n").unwrap();
    let deck = deck_dir.join("d.net");
    std::fs::write(&deck, "* t\n.include only.lib\nV1 a 0 1\n.op\n.end\n").unwrap();

    // without the install folders the include is missing
    let none = load(&deck, &FrontOptions::default()).unwrap();
    assert!(
        none.diagnostics
            .iter()
            .any(|d| d.key == "lt:include:missing")
    );

    // a candidate that does not exist is skipped; an existing one is searched (with sub/)
    let o = FrontOptions::default().with_lib_candidates([root.join("absent"), inst.clone()]);
    assert_eq!(o.lib_dirs, vec![inst.clone()]);
    let found = load(&deck, &o).unwrap();
    assert!(!found.has_errors(), "{}", found.render_diagnostics());
    assert!(
        found.files.iter().any(|p| p.starts_with(&inst)),
        "{:?}",
        found.files
    );

    // --lib wins: a user folder with the same file is searched first, and listing the
    // install folder again does not duplicate it
    std::fs::write(user.join("only.lib"), "Rlib a 0 3k\n").unwrap();
    let o = FrontOptions {
        lib_dirs: vec![user.clone(), inst.clone()],
        ..Default::default()
    }
    .with_lib_candidates([inst.clone()]);
    assert_eq!(o.lib_dirs, vec![user.clone(), inst.clone()]);
    let first = load(&deck, &o).unwrap();
    let f = &first.files;
    assert!(f.iter().any(|p| p.starts_with(&user)), "{f:?}");
    assert!(!f.iter().any(|p| p.starts_with(&inst)), "{f:?}");
    let _ = std::fs::remove_dir_all(&root);
}
