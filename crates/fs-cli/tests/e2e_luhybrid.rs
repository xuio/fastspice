//! Hybrid S1 ordering option: `.options fs_luhybrid=<k>` and the
//! environment switch `FASTSPICE_LU_HYBRID=<k>` (which acts as if the deck ended with the
//! option) give the same output bytes; check mode (T0 = T1 = T2) passes with the option; an
//! invalid value declines; on a power-grid-like mesh with 0 V shorts the program is not larger.
//! Deck generated here (synthetic RC mesh, no LTspice fixture).

mod common;
use fs_spec::OutputTimeout as _;
use std::path::Path;
use std::process::{Command, Output};

/// `w` x `w` RC mesh; every 3rd horizontal link is a 0 V source (short), two supply pads, a
/// pulsed current load.
fn mesh(w: usize, extra: &str) -> String {
    let mut s = String::from("* luhybrid mesh\n");
    let n = |x: usize, y: usize| format!("n{x}_{y}");
    let mut k = 0;
    for y in 0..w {
        for x in 0..w {
            if x + 1 < w {
                if (x + y) % 3 == 0 {
                    s += &format!("Vs{k} {} {} 0\n", n(x, y), n(x + 1, y));
                } else {
                    s += &format!("Rh{k} {} {} 0.1\n", n(x, y), n(x + 1, y));
                }
            }
            if y + 1 < w {
                s += &format!("Rv{k} {} {} 0.1\n", n(x, y), n(x, y + 1));
            }
            s += &format!("C{k} {} 0 1p\n", n(x, y));
            k += 1;
        }
    }
    s += &format!("Vdd1 {} 0 1\nRp1 {} 0 1k\n", n(0, 0), n(0, 0));
    s += &format!("Vdd2 {} 0 1\n", n(w - 1, w - 1));
    s += &format!(
        "Iload {} 0 PULSE(0 10m 0.1n 0.1n 0.1n 1n 3n)\n",
        n(w / 2, w / 3)
    );
    s += extra;
    s += ".tran 0.05n 6n\n.end\n";
    s
}

fn run(dir: &Path, name: &str, text: &str, mode: &str, env: Option<&str>) -> (Output, Vec<u8>) {
    let deck = dir.join(format!("{name}.net"));
    std::fs::write(&deck, text).unwrap();
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
    c.arg("-b").arg(&deck).args(["--mode", mode, "--stats"]);
    c.env_remove("FASTSPICE_LU_HYBRID");
    if let Some(v) = env {
        c.env("FASTSPICE_LU_HYBRID", v);
    }
    let out = c.output_timeout().expect("spawn fastspice");
    let raw = std::fs::read(dir.join(format!("{name}.raw"))).unwrap_or_default();
    (out, without_date(raw))
}

/// The raw bytes without the header's wall-clock `Date:` line (UTF-16LE), so runs that cross
/// a second boundary still compare equal.
fn without_date(mut raw: Vec<u8>) -> Vec<u8> {
    let utf16 = |s: &str| s.bytes().flat_map(|b| [b, 0]).collect::<Vec<u8>>();
    let (key, nl) = (utf16("\nDate:"), utf16("\n"));
    if let Some(i) = raw.windows(key.len()).position(|w| w == key.as_slice()) {
        let start = i + nl.len();
        if let Some(j) = raw[start..]
            .windows(nl.len())
            .position(|w| w == nl.as_slice())
        {
            raw.drain(start..start + j + nl.len());
        }
    }
    raw
}

fn stat(dir: &Path, name: &str, key: &str) -> u64 {
    let s = std::fs::read_to_string(dir.join(format!("{name}.stats.json"))).unwrap();
    let i = s.find(&format!("\"{key}\"")).expect(key) + key.len() + 2;
    let t = s[i..].trim_start_matches([':', ' ']);
    t[..t.find(|c: char| !c.is_ascii_digit()).unwrap()]
        .parse()
        .unwrap()
}

#[test]
fn luhybrid_option_env_check_and_decline() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-luhybrid-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let base = mesh(14, "");
    let opt = mesh(14, ".options fs_luhybrid=4\n");
    let (o0, r0) = run(&dir, "base", &base, "run", None);
    assert!(
        o0.status.success(),
        "{}",
        String::from_utf8_lossy(&o0.stderr)
    );
    let (o1, r1) = run(&dir, "opt", &opt, "run", None);
    assert!(
        o1.status.success(),
        "{}",
        String::from_utf8_lossy(&o1.stderr)
    );
    let (o2, r2) = run(&dir, "env", &base, "run", Some("4"));
    assert!(
        o2.status.success(),
        "{}",
        String::from_utf8_lossy(&o2.stderr)
    );
    assert!(!r1.is_empty());
    // the raw file names the deck only in its title line, which is the same
    assert_eq!(r1, r2, "option and environment switch differ");
    let (p0, p1) = (
        stat(&dir, "base", "lu_pairs"),
        stat(&dir, "opt", "lu_pairs"),
    );
    assert!(p0 > 0 && p1 > 0 && p1 <= p0, "pairs base {p0} hybrid {p1}");
    let _ = r0;
    // check mode: T0 = T1 = T2 under the option
    let (oc, _) = run(&dir, "optc", &opt, "check", None);
    assert!(
        oc.status.success(),
        "{}",
        String::from_utf8_lossy(&oc.stderr)
    );
    // 0 = default: byte-identical to no option
    let (oz, rz) = run(
        &dir,
        "base",
        &mesh(14, ".options fs_luhybrid=0\n"),
        "run",
        None,
    );
    assert!(oz.status.success());
    assert_eq!(rz, r0, "fs_luhybrid=0 differs from the default");
    // invalid values decline
    for bad in ["17", "1.5", "-1"] {
        let (ob, _) = run(
            &dir,
            "bad",
            &mesh(4, &format!(".options fs_luhybrid={bad}\n")),
            "run",
            None,
        );
        let e = String::from_utf8_lossy(&ob.stderr);
        assert_eq!(ob.status.code(), Some(3), "{bad}: {e}");
        assert!(e.contains("fs_luhybrid"), "{bad}: {e}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// `FASTSPICE_LU_HYBRID` gets the loud handling of the diagnostic variables (as
/// for `FASTSPICE_FASTMODE_DIAG`): a bad value is refused before the run (exit 2, no outputs,
/// stderr names the variable); a set value warns on stderr and in the `.log`; empty and `0` are
/// the default, quiet and byte-identical to unset.
#[test]
fn luhybrid_env_warns_and_refuses() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-luhybrid-env-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = mesh(4, "");
    let log = |name: &str| {
        std::fs::read(dir.join(format!("{name}.log")))
            .ok()
            .map(|b| fs_out::log::decode_log(&b))
    };
    for bad in ["abc", "1.5", "-1", "17", "4 4"] {
        let _ = std::fs::remove_file(dir.join("bad.log"));
        let (o, _) = run(&dir, "bad", &deck, "run", Some(bad));
        let e = String::from_utf8_lossy(&o.stderr);
        assert_eq!(o.status.code(), Some(2), "{bad}: {e}");
        assert!(e.contains("FASTSPICE_LU_HYBRID"), "{bad}: {e}");
        assert!(log("bad").is_none(), "{bad}: no run");
    }
    let w = "WARNING: FASTSPICE_LU_HYBRID=4 is set";
    let (o, r4) = run(&dir, "set", &deck, "run", Some(" 4 "));
    let e = String::from_utf8_lossy(&o.stderr);
    assert!(o.status.success(), "{e}");
    assert!(e.contains(w), "{e}");
    assert!(log("set").unwrap().contains(w));
    let (o, r_opt) = run(
        &dir,
        "set",
        &mesh(4, ".options fs_luhybrid=4\n"),
        "run",
        None,
    );
    assert!(o.status.success());
    assert_eq!(r4, r_opt, "environment switch and option differ");
    let (_, r_unset) = run(&dir, "quiet", &deck, "run", None);
    for v in ["", "0"] {
        let (o, r) = run(&dir, "quiet", &deck, "run", Some(v));
        let e = String::from_utf8_lossy(&o.stderr);
        assert!(o.status.success(), "{v:?}: {e}");
        assert!(!e.contains("FASTSPICE_LU_HYBRID"), "{v:?}: {e}");
        assert!(!log("quiet").unwrap().contains("FASTSPICE_"), "{v:?}");
        assert_eq!(r, r_unset, "{v:?} differs from unset");
    }
    std::fs::remove_dir_all(&dir).ok();
}
