//! The rules of the format, odd and broken files.

use super::*;
use crate::convert::{s_to_h, s_to_y, s_to_z};
use crate::dense::{self, NAN, ONE, ZERO, identity, scale};
use crate::tests::{c, close, near, re};
use crate::{C64, Mode, NPort, NoisePoint};

fn text(p: &NPort, o: &WriteOptions) -> String {
    String::from_utf8(write(p, o).unwrap().bytes).unwrap()
}
#[track_caller]
fn fails(t: &str, line: usize, part: &str) {
    let e = read(t.as_bytes()).expect_err("must be refused");
    assert!(e.line == line && e.msg.contains(part), "{e}");
}
fn ok(t: &str) -> Touchstone {
    read(t.as_bytes()).unwrap_or_else(|e| panic!("{e}"))
}

#[test]
fn written_text() {
    let s = vec![
        c(0.1, -0.0),
        c(1e-7, 0.25),
        c(-3.0, 1e20),
        c(1.0 / 3.0, 0.0),
    ];
    let p = NPort::new(vec![1e9], vec![50.0; 2], s.clone()).unwrap();
    let p = p
        .with_names(vec!["in".into(), "o\u{fc}t\nx".into()])
        .unwrap();
    let o = WriteOptions {
        comments: vec!["fastspice".into()],
        ..Default::default()
    };
    assert_eq!(
        text(&p, &o),
        "! fastspice\n! port 1: in\n! port 2: o\\u{fc}t x\n# HZ S RI R 50\n\
         1000000000 0.1 -0 -3 1e20 1e-7 0.25 0.3333333333333333 0\n"
    );
    // different resistances: version 2
    let p = NPort::new(vec![1e9], vec![50.0, 75.0], s).unwrap();
    assert_eq!(
        text(&p, &WriteOptions::default()),
        "[Version] 2.0\n# HZ S RI R 50\n[Number of Ports] 2\n[Two-Port Data Order] 21_12\n\
         [Number of Frequencies] 1\n[Reference] 50 75\n[Network Data]\n\
         1000000000 0.1 -0 -3 1e20 1e-7 0.25 0.3333333333333333 0\n[End]\n"
    );
    let v1 = WriteOptions {
        version: Some(Version::V1),
        ..Default::default()
    };
    assert!(write(&p, &v1).is_err());
    // five ports: rows of 4 + 1 pairs
    let p = NPort::new(vec![1.0], vec![50.0; 5], vec![ONE; 25]).unwrap();
    let t = text(&p, &v1);
    let lens: Vec<usize> = t.lines().skip(1).map(|l| l.split(' ').count()).collect();
    assert_eq!(lens, [9, 3, 9, 3, 9, 3, 9, 3, 9, 3]);
    assert_eq!(ok(&t).net, p);
}

#[test]
fn magnitude_formats() {
    let s = vec![ZERO, c(0.0, 0.5), c(-0.5, 0.0), c(0.3, -0.4)];
    let p = NPort::new(vec![1.0], vec![50.0; 2], s.clone()).unwrap();
    for format in [Format::Ma, Format::Db] {
        let o = WriteOptions {
            format,
            ..Default::default()
        };
        let t = ok(&text(&p, &o));
        assert_eq!(t.format, format);
        near(t.net.s(), &s, 1e-15);
        // zero and right angles are exact
        assert_eq!(t.net.s()[0], ZERO);
        assert_eq!((t.net.s()[1].re, t.net.s()[2].im), (0.0, 0.0));
    }
}

#[test]
fn noise_block() {
    let q = NoisePoint {
        f: 1e8,
        nfmin_db: 0.7,
        gopt: c(0.0, 0.64),
        rn: 19.0,
    };
    let p = NPort::new(vec![1e8, 2e8], vec![50.0, 50.0], vec![ZERO; 8]).unwrap();
    let p = p.with_noise(vec![q]).unwrap();
    let t = text(&p, &WriteOptions::default());
    assert!(t.ends_with("\n100000000 0.7 0.64 90 0.38\n"), "{t}");
    let r = ok(&t).net.noise()[0];
    assert_eq!((r.f, r.nfmin_db, r.gopt), (q.f, q.nfmin_db, q.gopt));
    close(r.rn, 19.0, 1e-15);
    // version 2: ohm; the reflection belongs to the option line, not to [Reference]
    let v2 = "[Version] 2.1\n#\n[Number of Ports] 2\n[Two-Port Data Order] 21_12\n\
              [Number of Frequencies] 1\n[Number of Noise Frequencies] 1\n[Reference] 25 25\n\
              [Network Data]\n2 0.95 -26 3.57 157 0.04 76 0.66 -14\n[Noise Data]\n4 0.7 0 0 19\n\
              [End]\n";
    let r = ok(v2).net;
    assert_eq!((r.noise()[0].f, r.noise()[0].rn), (4e9, 19.0));
    near(&[r.noise()[0].gopt], &[c(1.0 / 3.0, 0.0)], 1e-15); // 50 ohm in 25 ohm
    // noise above the network data forces version 2
    let hi = NoisePoint { f: 9e9, ..q };
    let w = write(&p.with_noise(vec![hi]).unwrap(), &WriteOptions::default()).unwrap();
    assert_eq!(w.version, Version::V2);
    assert_eq!(read(&w.bytes).unwrap().net.noise()[0].f, 9e9);
}

#[test]
fn version_1_forms() {
    // spec rules: two-port order 11 21 12 22, GHz and MA as defaults, tabs, CR LF, comments
    let t = ok("! \u{e9}\r\n#\r\n!x\r\n1\t0.5 0  0.1 90 0.2 180 0.3 -90 ! end\r\n\r\n");
    assert_eq!((t.net.n(), t.net.f()), (2, &[1e9][..]));
    assert_eq!(
        t.net.s(),
        [c(0.5, 0.0), c(-0.2, 0.0), c(0.0, 0.1), c(0.0, -0.3)]
    );
    assert!(t.notices.is_empty());
    let o = ReadOptions {
        order: Some(TwoPortOrder::O12_21),
        ..Default::default()
    };
    let t = read_with(b"# RI\n1 1 0 2 0 3 0 4 0", &o).unwrap();
    assert_eq!(t.net.s(), re(&[1.0, 2.0, 3.0, 4.0]));
    // non-UTF-8 comment, byte order mark, old Mac line ends, DOS end mark, any order, any case
    let t = read(b"\xef\xbb\xbf!\xff\xfe\r# ri r 75 s khz\r1 1 0\r2 0.5 0\r\x1a").unwrap();
    assert_eq!((t.net.f(), t.net.z0()), (&[1e3, 2e3][..], &[75.0][..]));
    // three ports, all on one line or split anywhere, with and without a known port count
    let one =
        "# HZ RI\n1 1 0 2 0 3 0 4 0 5 0 6 0 7 0 8 0 9 0\n2 1 0 2 0 3 0 4 0 5 0 6 0 7 0 8 0 9 0\n";
    let split = "# HZ RI\n1 1 0 2 0\n3 0 4 0 5 0\n6 0 7 0 8 0 9 0\n2 1 0\n2 0 3 0 4 0 5 0 6 0 7 0\n8 0 9 0\n";
    let odd = split.replace("3 0 4 0 5 0\n", "3 0 4 0 5\n0 ");
    assert_eq!(ok(one).net, ok(split).net);
    let three = ReadOptions {
        ports: Some(3),
        ..Default::default()
    };
    assert_eq!(read_with(odd.as_bytes(), &three).unwrap().net, ok(one).net);
    assert_eq!(&ok(one).net.at(0)[3..5], &re(&[4.0, 5.0])[..]);
    // no option line: the defaults, with a notice; a later, different option line: ignored
    let t = ok("1 0.5 0\n2 0.5 0\n");
    assert_eq!(
        (t.net.f()[0], t.net.z0()[0], t.notices.len()),
        (1e9, 50.0, 1)
    );
    let t = ok("# MHZ\n# GHZ\n1 0.5 0\n");
    assert_eq!((t.net.f()[0], t.notices[0].line), (1e6, 2));
    // units: correctly rounded, not multiplied
    assert_eq!(ok("# GHZ\n5.1 0 0\n8.2e0 0 0\n").net.f(), [5.1e9, 8.2e9]);
    // a header with * for !, before and after the option line: comments, with one notice
    let t = ok("*----\n* R 75\n# HZ RI\n* f S11\n1 0.5 0\n");
    assert_eq!((t.net.f()[0], t.net.z0()[0]), (1.0, 50.0));
    assert_eq!((t.notices.len(), t.notices[0].line), (1, 1));
    fails("# HZ RI\n1 0.5 0\n* 2 0.5 0\n", 3, "\"*\" is not");
    // comment lines that a spreadsheet put in quotation marks; not any other quoted line
    let t = ok("\"! a, b\"\t\t\n# HZ RI\n\"! c, d\"\n1 0.5 0\n\"!\"\n2 0.5 0\n");
    assert_eq!((t.net.f().len(), t.notices.len()), (2, 1));
    fails("# HZ RI\n\"1 0.5 0\"\n", 2, "not a frequency");
    // typographic minus signs, as sign of a number only
    for m in [
        &b"\xe2\x88\x92"[..],
        b"\xef\xbc\x8d",
        b"\xe2\x80\x93",
        b"\x81|",
        b"\x96",
    ] {
        let file = [b"# HZ RI\n1 ", m, b"0.5 ", m, b".5e", m, b"1\n"].concat();
        let t = read(&file).unwrap();
        assert_eq!((t.net.s(), t.notices.len()), (&[c(-0.5, -0.05)][..], 1));
        for x in [&[b"1", m, b"2 0"][..], &[m, b" 0"], &[m, m, b"1 0"]] {
            let file = [&b"# HZ RI\n1 "[..], &x.concat()].concat();
            assert!(read(&file).is_err(), "{file:?}");
        }
    }
    // version 1.1: one resistance per port
    assert_eq!(ok("# RI R 1 75\n1 1 0 2 0 3 0 4 0").net.z0(), [1.0, 75.0]);
    // -inf dB is zero
    assert_eq!(ok("# DB\n1 -inf 0").net.s(), [ZERO]);
}

#[test]
fn other_parameters() {
    let r = [75.0, 75.0];
    let s = vec![c(0.1, 0.2), c(0.3, -0.1), c(0.6, 0.4), c(-0.2, 0.3)];
    let (z, y, h) = (s_to_z(&s, &r), s_to_y(&s, &r), s_to_h(&s, &r).to_vec());
    let g = dense::solve_left(2, &h, &identity(2)).unwrap();
    // version 1 is normalized to R, version 2 is not
    let norm = |m: &[C64], a: f64, b: f64, d: f64| {
        [
            scale(m[0], a),
            scale(m[1], b),
            scale(m[2], b),
            scale(m[3], d),
        ]
    };
    let q = 1.0 / 75.0;
    for (name, kind, m, v1) in [
        ("Z", Kind::Z, &z, norm(&z, q, q, q)),
        ("Y", Kind::Y, &y, norm(&y, 75.0, 75.0, 75.0)),
        ("H", Kind::H, &h, norm(&h, q, 1.0, 75.0)),
        ("G", Kind::G, &g, norm(&g, 75.0, 1.0, q)),
    ] {
        let nums = |m: &[C64]| {
            [m[0], m[2], m[1], m[3]]
                .map(|x| format!("{:?} {:?}", x.re, x.im))
                .join(" ")
        };
        let t = ok(&format!("# HZ {name} RI R 75\n1 {}\n", nums(&v1)));
        assert_eq!(t.kind, kind);
        near(t.net.s(), &s, 1e-13);
        let t = ok(&format!(
            "[Version] 2.0\n# HZ {name} RI R 75\n[Number of Ports] 2\n[Two-Port Data Order] \
             21_12\n[Number of Frequencies] 1\n[Network Data]\n1 {}\n[End]",
            nums(m)
        ));
        near(t.net.s(), &s, 1e-13);
    }
    fails("# Z RI R 50 75\n1 1 0 2 0 3 0 4 0", 2, "not defined");
    fails("# H RI\n1 1 0", 2, "two single-ended");
    fails("# Z RI\n1 -1 0", 2, "no S matrix");
}

#[test]
fn version_2_forms() {
    let head = "[Version] 2.0\n# HZ RI R 50\n[Number of Ports] 3\n[Number of Frequencies] 1\n";
    let sym = re(&[1.0, 2.0, 4.0, 2.0, 3.0, 5.0, 4.0, 5.0, 6.0]);
    let low = ok(&format!(
        "{head}[Matrix Format] Lower\n[Network Data]\n1 1 0\n2 0 3 0\n4 0 5 0 6 0\n[End]"
    ));
    let up = ok(&format!(
        "{head}[Matrix Format] UPPER\n[Network Data]\n1 1 0 2 0 4 0 3 0 5 0 6 0\n[End]"
    ));
    assert_eq!((low.net.s(), up.net.s()), (&sym[..], &sym[..]));
    // references on several lines, free information text, no [End]
    let t = ok(&format!(
        "{head}[Reference] 1\n2 3\n[Begin Information]\n[junk\n# 5\n[End Information]\n\
         [Network Data]\n1 1 0 2 0 4 0\n2 0 3 0 5 0\n4 0 5 0 6 0"
    ));
    assert_eq!((t.net.z0(), t.notices.len()), (&[1.0, 2.0, 3.0][..], 1));
    // mixed mode: the reference values are those of the lines
    let t = ok(&format!(
        "{head}[Mixed-Mode Order]\nD3,1 s2\nC3,1\n[Reference] 40 60 40\n[Network Data]\n\
         1 1 0 2 0 4 0\n2 0 3 0 5 0\n4 0 5 0 6 0\n[End]"
    ));
    assert_eq!(t.net.z0(), [80.0, 60.0, 20.0]);
    assert_eq!(
        t.net.modes(),
        [Mode::Diff(2, 0), Mode::Single(1), Mode::Common(2, 0)]
    );
    let again = write(&t.net, &WriteOptions::default()).unwrap();
    assert_eq!(read(&again.bytes).unwrap().net, t.net);
    // both two-port orders
    let two = |k: &str| {
        format!(
            "[Version] 2.0\n# HZ RI\n[Number of Ports] 2\n[Number of Frequencies] 1\n{k}\
             [Network Data]\n1 1 0 2 0 3 0 4 0\n[End]"
        )
    };
    let a = ok(&two("[Two-Port Data Order] 12_21\n"));
    let b = ok(&two("[Two-Port Data Order] 21_12\n"));
    assert_eq!((a.net.s()[1].re, b.net.s()[1].re), (2.0, 3.0));
    fails(&two(""), 5, "[Two-Port Data Order] is missing");
}

#[test]
fn broken_files() {
    let v2 = |k: &str| format!("[Version] 2.0\n#\n[Number of Ports] 1\n{k}");
    let long = "x".repeat(500);
    for (t, line, part) in [
        ("", 0, "no network data"),
        ("! only a comment\n", 1, "no network data"),
        ("# GHZ\n", 1, "no network data"),
        ("# GHZ FOO\n1 0 0", 1, "\"FOO\" is not an option"),
        ("# GHZ MHZ\n1 0 0", 1, "two entries"),
        ("# R\n1 0 0", 1, "needs a real number"),
        ("# R -50\n1 0 0", 1, "must be > 0"),
        ("# R (50,1)\n1 0 0", 1, "needs a real number"),
        (
            "# R 50 60 70\n1 0 0",
            2,
            "3 reference resistances for 1 ports",
        ),
        ("1 0 0\n# GHZ\n", 2, "before the data"),
        ("#\n1 0 x", 2, "\"x\" is not a finite"),
        ("#\n1 0 nan", 2, "not a finite"),
        ("#\n1 1e999 0", 2, "not a finite"),
        ("#\n1 -inf 0", 2, "not a finite"),
        ("#\n1,5 0 0", 2, "not a frequency"),
        ("#\n-1 0 0", 2, "not a frequency"),
        ("#\n1e305 0 0", 2, "not a frequency"),
        ("#\n1 0 0\n1 0 0", 3, "must rise"),
        ("#\n1 0 0\n2 0", 3, "has 5 numbers"),
        ("#\n1 0 0 0 0", 2, "fits no number of ports"),
        (
            "#\n1 0 0 0 0 0 0 0 0\n0.5 1 0.5 0 1\n0.5 1 0.5 0 1",
            4,
            "must rise",
        ),
        (
            "#\n1 0 0 0 0 0 0 0 0\n0.5 1 0.5 0 1\n0.6 1 0.5",
            4,
            "5 numbers",
        ),
        ("[Number of Ports] 1\n", 1, "does not start with [Version]"),
        ("#\n[Version] 2.0\n", 2, "first line"),
        ("[Version] 3.0\n", 1, "not supported"),
        ("[Version", 1, "closing bracket"),
        ("[Version] 2.0\n# R 50 60\n", 2, "[Reference]"),
        (
            "[Version] 2.0\n#\n[Network Data]\n",
            3,
            "[Number of Ports] is missing",
        ),
        (
            "[Version] 2.0\n#\n[Number of Ports] 10001\n",
            3,
            "limit is 100",
        ),
        ("[Version] 2.0\n#\n[Number of Ports] 0\n", 3, "whole number"),
        (
            &v2("[Network Data]\n"),
            4,
            "[Number of Frequencies] is missing",
        ),
        (
            &v2("[Number of Frequencies] 99999999999\n"),
            4,
            "no network data",
        ),
        (&v2("[Number of Ports] 1\n"), 4, "twice"),
        (&v2("[Colour] red\n"), 4, "unknown keyword"),
        (&v2("1 2 3\n"), 4, "not expected before"),
        (
            &v2("[Reference] 50 50\n[Number of Frequencies] 1\n[Network Data]\n"),
            4,
            "2 values",
        ),
        (
            &v2("[Number of Frequencies] 2\n[Network Data]\n1 0 0\n[End]"),
            7,
            "says 2",
        ),
        (
            &v2("[Number of Frequencies] 1\n[Network Data]\n1 0 0\n2 0 0"),
            7,
            "more data",
        ),
        (
            &v2("[Number of Frequencies] 1\n[Network Data]\n1 0\n[End]"),
            7,
            "has 2 numbers",
        ),
        (
            &v2("[Number of Frequencies] 1\n[Network Data]\n1 0 0\n[End]\n5"),
            8,
            "after [End]",
        ),
        (
            &v2("[Number of Frequencies] 1\n[Network Data]\n1 0 0\n[Noise Data]"),
            7,
            "two single",
        ),
        (
            &v2("[Mixed-Mode Order] D1,2\n[Number of Frequencies] 1\n[Network Data]"),
            4,
            "out of",
        ),
        (&v2("[Mixed-Mode Order] D1\n"), 4, "not a mode"),
        (
            &v2("[Begin Information]\nabc\n"),
            5,
            "[End Information] is missing",
        ),
        (&format!("#\n1 0 {long}"), 2, "xxx..."),
    ] {
        fails(t, line, part);
    }
    assert!(read(b"\xff\xfe#\0").unwrap_err().msg.contains("UTF-16"));
    // a wrong port count from the file name
    for (ports, t) in [
        (1, "#\n1 0 0 0 0 0 0 0 0\n2 0 0 0 0 0 0 0 0\n"),
        (
            3,
            "#\n1 0 0 0 0 0 0 0 0\n2 0 0 0 0 0 0 0 0\n3 0 0 0 0 0 0 0 0\n",
        ),
        (
            2,
            &format!(
                "#\n{}",
                "0.5 1 0 0 0 0 0 0 0\n1 0 0 0 0 0 0 0\n1 0 0 0 0 0 0 0\n"
            ),
        ),
        (2, &v2("")),
    ] {
        let o = ReadOptions {
            ports: Some(ports),
            ..Default::default()
        };
        assert!(read_with(t.as_bytes(), &o).is_err(), "{ports} {t}");
    }
    // limits
    let o = ReadOptions {
        limits: ReadLimits {
            bytes: 20,
            ports: 1,
            points: 2,
        },
        ..Default::default()
    };
    let e = |t: &str| read_with(t.as_bytes(), &o).unwrap_err().msg;
    assert!(e("#\n1 0 0\n2 0 0\n3 0 0").contains("more than 2 frequencies"));
    assert!(e("#\n1 0 0 0 0 0 0 0 0").contains("limit of 1"));
    assert!(e("#\n1 0 0\n2 0 0\n3 0 0\n4 0 0").contains("limit is 20"));
}

#[test]
fn port_count_from_the_file_name() {
    assert_eq!(ports_from_name("a.b.s12P"), Some(12));
    for n in [
        "a.sp",
        "a.s0p",
        "a.ts",
        "s2p",
        "a.s2",
        "a.s-1p",
        "a.s99999999999999999999999p",
    ] {
        assert_eq!(ports_from_name(n), None, "{n}");
    }
}

#[test]
fn hundred_ports() {
    let n = 100;
    let s: Vec<C64> = (0..n * n).map(|k| c(k as f64 / 7.0, -0.1)).collect();
    let p = NPort::new(vec![1.0], vec![50.0; n], s).unwrap();
    assert_eq!(ok(&text(&p, &WriteOptions::default())).net, p);
}

#[test]
fn data_that_cannot_be_written() {
    let o = WriteOptions::default();
    let p = NPort::new(vec![1.0], vec![50.0], vec![NAN]).unwrap();
    assert!(
        write(&p, &o)
            .unwrap_err()
            .msg
            .contains("not a finite number")
    );
    let p = NPort::new(vec![], vec![50.0], vec![]).unwrap();
    assert!(write(&p, &o).unwrap_err().msg.contains("no frequencies"));
    // a mixed-mode reference that is not 2 R and R/2
    let p = NPort::new(vec![1.0], vec![100.0, 50.0], vec![ZERO; 4]).unwrap();
    let p = p
        .with_modes(vec![Mode::Diff(0, 1), Mode::Common(0, 1)])
        .unwrap();
    assert!(write(&p, &o).unwrap_err().msg.contains("2 R and R/2"));
    // finite parts, infinite magnitude
    let p = NPort::new(vec![1.0], vec![50.0], vec![c(1.7e308, 1.7e308)]).unwrap();
    assert!(write(&p, &o).is_ok());
    let ma = WriteOptions {
        format: Format::Ma,
        ..Default::default()
    };
    assert!(write(&p, &ma).unwrap_err().msg.contains("too large"));
}

/// The fuzz cases that also run in the normal tests. The digest is the same on every platform and
/// in debug and release builds.
#[test]
fn fuzz_and_golden_digest() {
    let (mut digest, mut accepted) = (0xcbf2_9ce4_8422_2325u64, 0);
    for seed in 0..500 {
        let o = crate::fuzz::case(seed);
        digest = (digest ^ o.digest).wrapping_mul(0x100_0000_01b3);
        accepted += o.accepted;
    }
    assert!(
        accepted > 100,
        "the broken files must not all be refused early: {accepted}"
    );
    assert_eq!(format!("{digest:016x}"), "24616482a51cc20f");
}

/// The heading of the columns names another frequency unit than the option line: a warning,
/// and the option line counts.
#[test]
fn unit_of_the_column_heading() {
    let warnings = |t: &Touchstone| -> Vec<(usize, String)> {
        let own = t.notices.iter().filter(|n| n.warning);
        own.map(|n| (n.line, n.msg.clone())).collect()
    };
    let data = "100 0.5 0\n2000 0.5 0\n";
    let t = ok(&format!("! x\n# HZ S MA R 50\n!MHZ\tS11(MAG/ANG)\n{data}"));
    assert_eq!(t.net.f(), [100.0, 2000.0]);
    let text = "the option line says Hz, the column heading says MHz: read as Hz (100 Hz to 2 kHz); if \
                that is wrong, correct the option line";
    assert_eq!(warnings(&t), [(3, text.into())]);
    // no unit in the option line, no option line
    let t = ok(&format!(
        "! Freq[MHz] S11Ma S11arg_deg\n# S MA R 50\n{data}"
    ));
    let text = "the option line names no frequency unit, which means GHz, the column heading says MHz: \
                read as GHz (100 GHz to 2000 GHz); if that is wrong, add the unit to the option line";
    assert_eq!(warnings(&t), [(1, text.into())]);
    let t = ok(&format!("! kHz S11\n{data}"));
    // the other one is about the defaults
    assert_eq!((warnings(&t).len(), t.notices.len()), (2, 2));
    assert!(
        warnings(&t)[1]
            .1
            .contains("no option line, which means GHz, the column heading says kHz")
    );
    // every form that real files have, before or after the option line, as any kind of comment
    for h in [
        "! FREQ.MHZ  S11RE  S11IM  S21RE  S21IM",
        "!Freq.(MHz) S11(Real) S11(Imag)",
        "!Freq_MHz S11Ma S11arg_deg S21Ma S21arg_deg",
        "! freq[MHz]  S11[mag dB]  S11[ang]",
        "! freq[MHz]  re:S11  im:S11  re:S10,1",
        "! Frequency (MHz)  dbS11 angS11  Real(Z21) Im(Z21)",
        "! f/MHz |S(1,1)| arg(S(1,1)) dB(Y(2,1))",
        "! FreqMHz SDD11 SCD21",
        "* MHz S11 S21",
        "\"! MHz, S11, S21\"",
    ] {
        for t in [
            format!("{h}\n# HZ S MA R 50\n{data}"),
            format!("# HZ S MA R 50\n{h}\n{data}"),
        ] {
            assert_eq!(warnings(&ok(&t)).len(), 1, "{t}");
        }
        // the same unit
        let t = ok(&format!("# MHZ S MA R 50\n{h}\n{data}"));
        assert!(warnings(&t).is_empty(), "{h}");
        // one of two headings agrees
        let t = ok(&format!("# HZ S MA R 50\n{h}\n! Hz S11\n{data}"));
        assert!(warnings(&t).is_empty(), "{h}");
        // after the first number a comment is no heading (and * no comment)
        if h.starts_with('*') {
            continue;
        }
        let t = ok(&format!("# HZ S MA R 50\n100 0.5 0\n{h}\n2000 0.5 0\n"));
        assert!(warnings(&t).is_empty(), "{h}");
    }
    // other text about frequencies
    for h in [
        "! converted from GHz",
        "! measured 1-10 GHz",
        "! MHz",
        "! GHz range, S11 below -10 dB",
        "! Frequency Range : 100MHz - 8GHz [ 201 Steps ]",
        "! Frequency: DC=Yes Start=0.1MHz Stop=6000MHz 801points Log-sweep",
        "! freq = 100 MHz, S11 = 0.5",
        "! REF.FREQ: 10 MHz",
        "! S11 at 10 MHz",
        "! FREQ S11M S11A",
        "! MHz S-parameters of port 1",
        "!# MHZ S MA R 50",
        "! MHz \u{3bb} S11",
        "10 0.5 0 ! MHz S11",
    ] {
        let t = ok(&format!("# HZ S MA R 50\n{h}\n{data}"));
        assert!(warnings(&t).is_empty(), "{h}");
    }
    // version 2, right above the data
    let v2 = "[Version] 2.0\n# HZ S MA R 50\n[Number of Ports] 1\n[Number of Frequencies] 2\n\
              [Begin Information]\n! kHz S11\n[End Information]\n[Network Data]\n! MHz S11\n";
    let t = ok(&format!("{v2}{data}[End]\n"));
    assert_eq!((t.notices.len(), warnings(&t)[0].0), (1, 9));
    assert!(t.notices[0].msg.contains("heading says MHz"));
}

/// A file without an option line whose comments hold it: one complete text is used, with a
/// warning; otherwise the defaults are, with a warning.
#[test]
fn option_line_in_a_comment() {
    let data = "100 0.3 0.4\n2000 0.3 0.4\n";
    let head = |h: &str| {
        let t = ok(&format!("{h}\n{data}"));
        (t.net.f()[0], t.format, t.net.z0()[0], t.notices)
    };
    let used = "there is no option line; the text \"# Hz S RI R 75\" in this comment is used as one; if \
                that is wrong, add the option line";
    for (h, line) in [
        ("!# Hz S RI R 75", 1),
        ("!# Hz S RI R 75\t\t\t", 1),
        (
            "! x\n! Frequency Range : 100Hz  -  1GHz   [ 401 Steps ]# Hz S RI R 75",
            2,
        ),
        ("\"! a, b # Hz S RI R 75\"", 1),
        ("* # Hz S RI R 75", 1),
        // the same twice
        ("! # Hz S RI R 75\n! #  HZ  S  RI  R 75.0", 1),
    ] {
        let (f, format, z0, notes) = head(h);
        assert_eq!((f, format, z0), (100.0, Format::Ri, 75.0), "{h}");
        let own: Vec<_> = notes.iter().filter(|n| n.warning).collect();
        assert_eq!(
            (own.len(), own[0].line, own[0].msg.as_str()),
            (1, line, used),
            "{h}"
        );
    }
    // R may be missing
    assert_eq!(head("! # kHz S DB").0, 1e5);
    // none, two different ones, not complete, other text with #
    for (h, words) in [
        ("! x", "there is no option line (#); the defaults"),
        (
            "!# Hz S RI R 50\n!# MHz S RI R 50",
            "(#), and comments hold different ones; the defaults",
        ),
        ("!# Hz S R 50", "(#); the defaults"),
        ("!# S RI R 50", "(#); the defaults"),
        ("!# Hz S RI R 50 or MA", "(#); the defaults"),
        ("! part #3, Hz S RI", "(#); the defaults"),
        ("! sample # 7", "(#); the defaults"),
    ] {
        let (f, format, z0, notes) = head(h);
        assert_eq!((f, format, z0), (1e11, Format::Ma, 50.0), "{h}");
        assert!(notes.len() == 1 && notes[0].warning, "{h}");
        assert!(notes[0].msg.contains(words), "{h}: {}", notes[0].msg);
    }
    // a real option line, before or after the comment, is the only one that counts
    for h in [
        "!# Hz S RI R 75\n# MHZ S MA R 50",
        "# MHZ S MA R 50\n!# Hz S RI R 75",
    ] {
        let (f, format, z0, notes) = head(h);
        assert_eq!(
            (f, format, z0, notes.len()),
            (1e8, Format::Ma, 50.0, 0),
            "{h}"
        );
    }
    // it must still come before the data
    fails(
        &format!("!# Hz S RI R 75\n{data}# HZ S RI R 50\n"),
        4,
        "before the data",
    );
    // with a heading that names another unit: both are said
    let (f, _, _, notes) = head("!# Hz S RI R 75\n! MHz S11");
    assert_eq!((f, notes.len()), (100.0, 2));
    assert!(
        notes[1]
            .msg
            .starts_with("the option text in the comment says Hz, the column heading says MHz")
    );
}
