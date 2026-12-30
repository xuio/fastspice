//! The process exit codes of the `fastspice` binary, end to end (the code `main` hands
//! to the OS, not `real_main`'s return value): usage, I/O, declined, simulation failure and
//! success, in-process and through the batch's worker processes (`-j 2`) and a stepped deck's
//! point workers. Pinned at v1.0.2 (`std::process::exit`) and kept when `main`
//! returns `ExitCode`.

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

const OK: &str = "* op\nV1 a 0 1\nR1 a b 1k\nR2 b 0 2k\n.op\n.end\n";
const STEPPED: &str = "* stepped\nV1 a 0 {v}\nR1 a 0 1k\n.step param v 1 4 1\n.op\n.end\n";
const DECLINED: &str = "* declined\nV1 a 0 1\nR1 a 0 1k\n.wat_is_this\n.op\n.end\n";
const SYNTAX: &str = "* syntax error\nV1 a 0 1\nR1 a\n.op\n.end\n";

fn code(tag: &str, decks: &[(&str, &str)], args: &[&str]) -> Option<i32> {
    let d = std::env::temp_dir().join(format!("fs-e2e-exit-{tag}-{}", common::tmp_tag()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let mut cmd = Command::new(fs_spec::bin_exe!("fastspice"));
    cmd.current_dir(&d).args(args);
    for (n, t) in decks {
        std::fs::write(d.join(format!("{n}.net")), t).unwrap();
        cmd.arg(format!("{n}.net"));
    }
    let o = cmd.output_timeout().expect("fastspice runs");
    let _ = std::fs::remove_dir_all(&d);
    o.status.code()
}

/// `fastspice args`: exit code, stdout, stderr.
fn streams(args: &[&str]) -> (Option<i32>, Vec<u8>, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .current_dir(std::env::temp_dir())
        .output_timeout()
        .expect("fastspice runs");
    let err = String::from_utf8_lossy(&o.stderr).into_owned();
    (o.status.code(), o.stdout, err)
}

/// Without arguments the program prints what `--help` prints, on stdout, and exits 0
/// (Microsoft's WinGet check starts it that way). An incomplete or unknown command stays a usage
/// error: exit 2, the message on stderr, nothing on stdout. `snp`, `ibis`, `pulses` and
/// `networks` alone print their help.
#[test]
fn no_arguments_is_help() {
    let help = streams(&["--help"]);
    assert_eq!((help.0, help.2.as_str()), (Some(0), ""));
    assert!(String::from_utf8_lossy(&help.1).contains("Usage:"));
    assert_eq!(streams(&[]), help);
    for cmd in ["snp", "ibis", "pulses", "networks"] {
        let help = streams(&[cmd, "--help"]);
        assert_eq!((help.0, help.2.as_str()), (Some(0), ""), "{cmd}");
        assert_eq!(streams(&[cmd]), help, "{cmd}");
    }
    for args in [
        &["-b"][..],
        &["run"],
        &["--no-such-flag"],
        &["help", "nosuch"],
        &["completions"],
        &["emi"],
        &["analyze"],
        &["tol"],
        &["emc"],
        &["level"],
        &["opt"],
        &["fft"],
    ] {
        let (code, out, err) = streams(args);
        assert_eq!(code, Some(2), "{args:?}: {err}");
        assert!(
            out.is_empty(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out)
        );
        assert!(!err.is_empty(), "{args:?}: no message");
    }
}

/// (tag, decks (name, text), arguments, exit code)
type Case = (
    &'static str,
    &'static [(&'static str, &'static str)],
    &'static [&'static str],
    i32,
);

#[test]
fn exit_codes_of_the_binary() {
    let cases: [Case; 10] = [
        ("version", &[], &["--version"], 0),
        ("usage", &[], &["-b"], 2),
        ("badflag", &[("ok", OK)], &["-b", "--no-such-flag"], 2),
        ("missing", &[], &["-b", "no-such-deck.net"], 4),
        ("ok", &[("ok", OK)], &["-b"], 0),
        ("stepped", &[("st", STEPPED)], &["-b", "-j", "2"], 0),
        ("declined", &[("bad", DECLINED)], &["-b"], 3),
        ("syntax", &[("syn", SYNTAX)], &["-b"], 3),
        // the batch's worker processes: the first failing deck's code
        (
            "pool",
            &[("ok", OK), ("bad", DECLINED)],
            &["-b", "-j", "2"],
            3,
        ),
        (
            "pool_ok",
            &[("ok", OK), ("st", STEPPED)],
            &["-b", "-j", "2"],
            0,
        ),
    ];
    let mut bad = Vec::new();
    for (tag, decks, args, want) in cases {
        let got = code(tag, decks, args);
        if got != Some(want) {
            bad.push(format!("{tag}: exit {got:?}, want {want}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
