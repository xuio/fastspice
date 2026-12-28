//! Front-end fixes of 1.0.5: `.loadbias`, impossible K sets, Notes in the `.log`, element `IC=`
//! in ngspice decks, bare numbers on D, Q, J, M cards. Decks
//! `tests/decks/front/fe2/{loadbias,kset,notes,ngic,iclist}`; the expected values are LTspice
//! 17.2.4's and ngspice-46's, except where a test says otherwise.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::Path;
use std::process::Command;

struct Run {
    code: i32,
    stderr: String,
    log: String,
    dir_files: Vec<String>,
}

impl Run {
    /// The value of a `.meas` result line `<name>: ...=<value>`.
    fn meas(&self, name: &str) -> f64 {
        let head = format!("{name}: ");
        let line = self.log.lines().find(|l| l.starts_with(&head));
        let line = line.unwrap_or_else(|| panic!("no {name}:\n{}\n{}", self.log, self.stderr));
        let v = line.split_once('=').expect("a value").1;
        v.split_whitespace().next().unwrap().parse().unwrap()
    }
    fn near(&self, name: &str, want: f64) {
        let v = self.meas(name);
        assert!((v - want).abs() <= 1e-3 * want.abs(), "{name} {v} {want}");
    }
    fn declines(&self, key: &str) {
        assert_eq!(self.code, 3, "{}", self.stderr);
        assert!(self.stderr.contains(key), "{}", self.stderr);
    }
}

/// Copies the deck's directory (its bias files) and runs the deck there.
fn run(rel: &str, args: &[&str]) -> Run {
    let src = common::root().join("tests/decks/front/fe2").join(rel);
    let name = src.file_stem().unwrap().to_string_lossy().into_owned();
    let dir = std::env::temp_dir().join(format!("fs-e2e-frontcards-{name}-{}", common::tmp_tag()));
    copy_dir(src.parent().unwrap(), &dir);
    let deck = dir.join(src.file_name().unwrap());
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .args(args)
        .arg(&deck)
        .output_timeout()
        .expect("spawn fastspice");
    let log = std::fs::read(deck.with_extension("log")).unwrap_or_default();
    let dir_files = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    std::fs::remove_dir_all(&dir).ok();
    Run {
        code: out.status.code().unwrap_or(-1),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        log: fs_out::log::decode_log(&log),
        dir_files,
    }
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let dest = to.join(e.file_name());
        if e.path().is_dir() {
            copy_dir(&e.path(), &dest);
        } else {
            std::fs::copy(e.path(), dest).unwrap();
        }
    }
}

/// The pair settles at 5 V / 0.123821 V; without a bias it stays on its balance point, 1.8 V.
#[test]
fn loadbias_acts_as_include() {
    let lb = |n: &str| {
        let r = run(&format!("loadbias/{n}.net"), &[]);
        assert_eq!(r.code, 0, "{n}: {}", r.stderr);
        r
    };
    lb("lb_none").near("vx", 1.8);
    for n in ["lb_nodeset", "lb_before", "lb_rel", "lb_ic", "lb_elem"] {
        let r = lb(n);
        r.near("vx", 5.0);
        r.near("vy", 0.123821);
    }
    for n in ["lb_after", "lb_icwins"] {
        let r = lb(n);
        r.near("vx", 0.123821);
        r.near("vy", 5.0);
    }
    lb("lb_nodeset").near("vn", 2.5);
    lb("lb_ic").near("vn", 1.0);
    lb("lb_uic").near("vn", 1.0);
    lb("lb_elem").near("vn", 0.416667);
    let r = lb("lb_gone");
    r.near("vx", 5.0);
    let line = "WARNING: lt:nodeset:unknown-node at gone.nds:1: unknown node gone";
    assert!(r.log.contains(line), "{}", r.log);
    let r = lb("lb_insub");
    r.near("vx", 5.0);
    r.near("vp", 5.0);
}

#[test]
fn loadbias_without_its_file_declines() {
    run("loadbias/lb_missing.net", &[]).declines("lt:include:missing");
    run("loadbias/lb_extra.net", &[]).declines("lt:include:open");
}

#[test]
fn savebias_says_that_no_file_is_written() {
    let r = run("loadbias/lb_save.net", &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    r.near("vx", 5.0);
    assert!(!r.dir_files.iter().any(|f| f == "out.nds"));
    let line = "NOTICE: lt:dot:savebias at lb_save.net:";
    assert!(r.stderr.contains(line), "{}", r.stderr);
    assert!(r.log.contains(line), "{}", r.log);
}

#[test]
fn a_pair_coupled_twice_declines() {
    let r = run("kset/k_twice.net", &[]);
    r.declines("lt:elem:K:multiply-defined at ");
    assert!(r.stderr.contains("already given by"), "{}", r.stderr);
    run("kset/k_list.net", &[]).declines("lt:elem:K:multiply-defined");
    run("kset/k_self.net", &[]).declines("lt:elem:K:duplicate-inductor");
}

/// LTspice runs these to 1e308 with exit code 0; the decline is on purpose.
#[test]
fn impossible_coupling_declines() {
    for n in ["k_indef", "k_sign", "k_neglist", "k_step"] {
        run(&format!("kset/{n}.net"), &[]).declines("lt:elem:K:not-positive");
    }
}

/// Singular sets are ideal transformers and run without a word; LTspice's values.
#[test]
fn ideal_coupling_runs() {
    for (n, ma, mb) in [
        ("k_ideal", 0.471672, 0.471672),
        ("k_ideal3", 0.471672, 0.471672),
        ("k_edge", 0.492295, 0.441313),
        ("k_rounded", 0.51562, 0.361107),
    ] {
        let r = run(&format!("kset/{n}.net"), &[]);
        assert_eq!(r.code, 0, "{n}: {}", r.stderr);
        r.near("ma", ma);
        r.near("mb", mb);
        let warned = r.log.contains("WARNING: lt:elem:K:rounded-indefinite");
        assert_eq!(warned, n == "k_rounded", "{n}: {}", r.log);
    }
}

#[test]
fn notes_are_in_the_log_and_changed_values_on_stderr() {
    let r = run("notes/nt_dots.net", &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    r.near("vb", 1.0 / (1.0 + 1.5 * (1.0 / 1.5 + 1.0 / 2.2)));
    let key = "NOTICE: lt:value:trailing-dot at nt_dots.net:3: value 1.5.3k read as 1.5";
    // stderr: one line for the three values; the log: one line per different text
    let on_err: Vec<&str> = r.stderr.lines().filter(|l| l.contains("NOTICE")).collect();
    assert_eq!(on_err.len(), 1, "{}", r.stderr);
    assert!(on_err[0].contains(key), "{}", r.stderr);
    assert!(on_err[0].ends_with("(3 times; see the .log)"));
    let in_log: Vec<&str> = r.log.lines().filter(|l| l.contains("NOTICE")).collect();
    assert_eq!(in_log.len(), 2, "{}", r.log);
    assert!(in_log[0].contains(key) && in_log[0].ends_with("(2 times)"));
    assert!(in_log[1].contains("value 2.2.2k read as 2.2"));
    // a plain note is in the log only
    let note = "NOTE: lt:dot:backanno at nt_dots.net:6: ";
    assert_eq!(r.log.matches(note).count(), 1, "{}", r.log);
    assert!(!r.stderr.contains("backanno"), "{}", r.stderr);
    // counted, not printed, with `--notices summary`
    let r = run("notes/nt_dots.net", &["--notices", "summary"]);
    assert!(!r.stderr.contains(key), "{}", r.stderr);
    assert!(
        r.stderr.contains("NOTICE summary: lt:value:trailing-dot:"),
        "{}",
        r.stderr
    );
}

#[test]
fn ngspice_decks_use_element_ic_only_with_uic() {
    let line = "NOTICE: ng:elem:ic-without-uic: IC= of ";
    let ng = |n: &str| {
        let r = run(&format!("ngic/{n}.cir"), &["--dialect", "ngspice"]);
        assert_eq!(r.code, 0, "{n}: {}", r.stderr);
        let uic = n.ends_with("_uic");
        assert_eq!(r.stderr.matches(line).count(), usize::from(!uic), "{n}");
        r
    };
    let r = ng("ng_c");
    r.near("m0", 3.280324);
    r.near("m1", 3.280324);
    let r = ng("ng_c_op");
    let v = r.log.lines().find(|l| l.starts_with("V(vis)"));
    assert!(v.is_some_and(|l| l.contains(" 3.28032 ")), "{}", r.log);
    ng("ng_c_uic").near("m0", 1.000917);
    // C with parasitics: one branch (`rser=`), a chain (`lser=`), and all chains (fs_crser=0)
    for n in ["ng_c_rser", "ng_c_rser_chain"] {
        let r = ng(n);
        r.near("ma", 3.280324);
        r.near("mb", 3.280324);
        // rpar = 1k in parallel to the load
        r.near("mc", 3.272193);
    }
    ng("ng_c_rser_uic").near("ma", 2.82644);
    let r = ng("ng_k");
    r.near("m0", 0.1);
    r.near("m1", 0.1);
    ng("ng_k_uic").near("m0", 0.0500073);
    // Q, M, J with uic: ngspice starts at V(b) = 0.2, LTspice at 0 like us
    run("ngic/ng_q_uic.cir", &["--dialect", "ngspice"]).declines("ng:elem:ic-uic");
    let r = run("ngic/ng_q_uic.cir", &["--dialect", "ltspice"]);
    // LTspice 0.0967186, the default steps of the two differ by 0.1 %; from 0.2 V it is 0.29 V
    assert!((r.meas("m0") - 0.0967186).abs() < 5e-4, "{}", r.log);
    // the LTspice dialect holds IC= in the operating point
    let r = run("ngic/ng_c.cir", &["--dialect", "ltspice"]);
    r.near("m0", 1.0);
    assert!(!r.stderr.contains("ic-without-uic"), "{}", r.stderr);
}

/// LTspice 17.2.4 values (one deck per device there).
#[test]
fn a_number_after_ic_is_not_the_area() {
    let (q, j, m, d) = (-1.18716e-5, -0.00225, -0.0002, -0.000118716);
    let r = run("iclist/il_list.net", &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    assert!(!r.stderr.contains("extra-value"), "{}", r.stderr);
    for (name, want) in [
        ("iq1", q),
        ("iq2", q),
        ("iq3", q),
        ("iq4", 3.0 * q),
        ("iq5", 2.0 * q),
        ("iq6", q),
        ("iq7", q),
        ("ij8", j),
        ("ij9", j),
        ("ij10", 3.0 * j),
        ("ij11", 2.0 * j),
        ("im12", m),
        ("im13", m),
        ("im14", 2.0 * m),
        ("iq15", 3.0 * q),
    ] {
        r.near(name, want);
    }
    let r = run("iclist/il_extra.net", &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    for (name, want) in [
        ("iq1", q),
        ("iq2", q),
        ("iq3", 3.0 * q),
        ("iq4", q),
        ("iq5", q),
        ("iq6", q),
        ("ij7", j),
        ("ij8", j),
        ("im9", m),
        ("id10", d),
    ] {
        r.near(name, want);
    }
    for (key, n) in [("Q", 6), ("J", 2), ("M", 1), ("D", 1)] {
        // equal notices are one line with a count on stderr
        let line = format!("NOTICE: lt:elem:{key}:extra-value at il_extra.net:");
        assert_eq!(r.stderr.matches(&line).count(), 1, "{key}: {}", r.stderr);
        assert_eq!(r.log.matches(&line).count(), n, "{key}: {}", r.log);
    }
}

/// LTspice 17.2.4 values (one deck per card there): it stops reading
/// the card at a bare number it has no use for, and ignores the number after a MOSFET's model
/// name, and the `IC=` of a D and of a VDMOS without `uic`. With `uic` LTspice starts a VDMOS at its
/// `IC=`: declined.
#[test]
fn a_stray_number_ends_the_card() {
    let (q, j, m, d, v) = (-1.18716e-5, -0.00225, -0.0002, -0.000118716, -0.02);
    let r = run("iclist/il_drop.net", &[]);
    assert_eq!(r.code, 0, "{}", r.stderr);
    for (name, want) in [
        ("id1", 3.0 * d),
        ("id2", d),
        ("id3", 3.0 * d),
        ("iq4", 3.0 * q),
        ("iq5", q),
        ("iq6", q),
        ("ij7", 3.0 * j),
        ("ij8", j),
        ("im9", 2.0 * m),
        ("im10", m),
        ("im11", 5.0 * m),
        ("im12", 5.0 * m),
        ("im13", m),
        ("iv14", v),
        ("iv15", 2.0 * v),
        ("iv16", v),
        ("iv17", 2.0 * v),
        ("iv18", v),
    ] {
        r.near(name, want);
    }
    // every card says what was dropped (M10 and M16: the 3 and the rest; the log lists 10 of a kind)
    assert!(r.log.contains("lt:elem:M:extra-value: 1 more not listed"));
    for (key, n) in [("D", 3), ("Q", 3), ("J", 2), ("M", 10)] {
        let line = format!("NOTICE: lt:elem:{key}:extra-value at il_drop.net:");
        assert_eq!(r.log.matches(&line).count(), n, "{key}: {}", r.log);
    }
    for (key, who) in [("D", "d2"), ("M", "m17 (+1 more)")] {
        let line = format!("lt:elem:{key}:ic-unused: IC= of {who} ignored");
        assert_eq!(r.log.matches(&line).count(), 1, "{key}: {}", r.log);
    }
    assert!(r.stderr.contains("5 m=2 ignored"), "{}", r.stderr);
    run("iclist/il_uic.net", &[]).declines("lt:elem:M:ic-unused");
}
