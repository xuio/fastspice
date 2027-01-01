//! End to end: an S-parameter file as a circuit element (`.snp` card). The reference is
//! always the network itself: its file is written by our own `--snp`, then the network in a test
//! bench is replaced by the file. Every deck with an element also runs in check mode (T0 = T1).

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;

use common::{Run, complex, drop_zero_hz, real, tmp_tag, try_run_text};
use fs_spec::OutputTimeout;

/// 4 k (the simulator's constant).
const K4: f64 = 4.0 * 1.3806503e-23;

/// A directory of its own, removed at the end.
struct Dir(PathBuf);
impl Dir {
    fn new() -> Dir {
        let d = std::env::temp_dir().join(format!("fs-snpel-{}", tmp_tag()));
        std::fs::create_dir_all(&d).unwrap();
        Dir(d)
    }
    fn write(&self, name: &str, text: &str) -> String {
        let p = self.0.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    }
}
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// Runs in check mode, then plainly with doubles in the raw file.
fn run(text: &str) -> Run {
    try_run(text).unwrap_or_else(|e| panic!("{e}\n{text}"))
}
fn try_run(text: &str) -> Result<Run, String> {
    try_run_text("snpel", text, &["--mode", "check"])?;
    try_run_text("snpel", text, &["--raw-double"])
}
fn fails(text: &str) -> String {
    match try_run_text("snpel", text, &[]) {
        Err(e) => e,
        Ok(_) => panic!("must not run:\n{text}"),
    }
}

/// The Touchstone file our own `--snp` writes for `deck`; its path.
fn file_of(dir: &Dir, name: &str, deck: &str) -> String {
    let d = dir.write(&format!("{name}.net"), deck);
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["-b", &d, "--snp"])
        .output_timeout()
        .expect("spawn fastspice");
    assert!(
        o.status.success(),
        "{}\n{deck}",
        String::from_utf8_lossy(&o.stderr)
    );
    let made: Vec<PathBuf> = std::fs::read_dir(&dir.0)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.file_stem().is_some_and(|s| s == name) && is_snp(p))
        .collect();
    assert_eq!(made.len(), 1, "{made:?}");
    drop_zero_hz(&made[0]);
    made[0].display().to_string()
}
fn is_snp(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.starts_with('s') && e.ends_with('p'))
}

/// The largest difference of a complex column, relative to its largest value.
fn differ(a: &Run, ca: &str, b: &Run, cb: &str) -> f64 {
    let (x, y) = (
        complex(&a.plots[0], &ca.to_lowercase()),
        complex(&b.plots[0], &cb.to_lowercase()),
    );
    assert_eq!(x.len(), y.len());
    let (mut d, mut m) = (0.0, 0.0);
    for (x, y) in x.iter().zip(&y) {
        d = fs_spec::fmax(d, fs_libm::hypot(x.0 - y.0, x.1 - y.1));
        m = fs_spec::fmax(m, fs_libm::hypot(y.0, y.1));
    }
    assert!(m > 0.0, "{cb} is 0");
    d / m
}

/// A lossy two-port filter with a DC path to ground, not symmetric.
const FILTER: &str = "\
.subckt filt a b
L1 a m 8n Rser=0.4
C1 m 0 3p Rser=0.2
R1 m 0 700
L2 m b 5n Rser=0.3
C2 b 0 2p Rser=0.1
.ends
";
const SWEEP: &str = ".ac lin 200 20meg 4g";

/// The file of [`FILTER`] for 50 and 75 ohm.
fn filter_file(dir: &Dir) -> String {
    file_of(
        dir,
        "filt",
        &format!(
            "* file\nV1 a 0 AC 1 Rser=50\nXD a b filt\nV2 b 0 0 Rser=75\n{FILTER}.net V1 V2\n{SWEEP}\n.end\n"
        ),
    )
}

/// A test bench with other impedances than those of the file.
fn bench(dut: &str, analysis: &str) -> String {
    format!(
        "* bench\nV1 s 0 DC 1 AC 1\nRs s in 10\nCs in 0 1p\n{dut}\nRl out 0 1k\nLl out 0 100n Rser=30\n\
         {analysis}\n.end\n"
    )
}

#[test]
fn a_file_is_the_network() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let own = format!("X1 in out filt\n{FILTER}");
    let el = format!(".snp F1 \"{file}\"\nX1 in out F1");
    let (a, b) = (run(&bench(&el, SWEEP)), run(&bench(&own, SWEEP)));
    for (x, y) in [
        ("V(in)", "V(in)"),
        ("V(out)", "V(out)"),
        ("I1(X1)", "Ix(1:A)"),
        ("I2(X1)", "Ix(1:B)"),
    ] {
        let d = differ(&a, x, &b, y);
        assert!(d < 1e-11, "{x}: {d:e}");
    }
    // the file has no row at 0 Hz: the value used is named
    assert!(
        a.log.contains("no value at 0 Hz") && a.log.contains("cannot be seen in this file"),
        "{}",
        a.log
    );
    // between the points, up to the last one
    let fine = ".ac lin 731 25meg 4g";
    let (a, b) = (run(&bench(&el, fine)), run(&bench(&own, fine)));
    for v in ["V(in)", "V(out)"] {
        let d = differ(&a, v, &b, v);
        assert!(d < 2e-4, "{v}: {d:e}");
    }
    assert!(!a.log.contains("the analysis"), "{}", a.log);

    // passive: thermal noise at the temperature of the deck, whatever the temperature of the file
    for t in ["", ".temp 85\n"] {
        let noise = format!("{t}.noise V(out) V1 lin 200 20meg 4g");
        let (a, b) = (run(&bench(&el, &noise)), run(&bench(&own, &noise)));
        let (x, y) = (
            real(&a.plots[0], "v(onoise)").to_vec(),
            real(&b.plots[0], "v(onoise)").to_vec(),
        );
        for (x, y) in x.iter().zip(&y) {
            assert!((x / y - 1.0).abs() < 1e-9, "{x:e} {y:e}");
        }
    }
}

/// A file on the `X` line is the same circuit as with a `.snp` card, bit for bit: by position, by port name, in a
/// subcircuit and in `.tran`. A subcircuit with the name of the file goes first.
#[test]
fn a_file_on_the_line() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let same = |card: &str, line: &str, analysis: &str| {
        let (a, b) = (run(&bench(card, analysis)), run(&bench(line, analysis)));
        for v in ["v(in)", "v(out)"] {
            match analysis.starts_with(".ac") {
                true => assert_eq!(complex(&a.plots[0], v), complex(&b.plots[0], v), "{line}"),
                false => assert_eq!(real(&a.plots[0], v), real(&b.plots[0], v), "{line}"),
            }
        }
        b
    };
    let card = |args: &str, x: &str| format!(".snp F \"{file}\" {args}\n{x}");
    let two = card("dc=thru", "X1 in out F M={2*1}\nX2 in out F");
    let line = format!("X1 in out \"{file}\" M={{2*1}} dc=thru\nX2 in out {file} dc=thru");
    let r = same(&two, &line, SWEEP);
    // one card for both parts
    assert_eq!(r.log.matches("dc= is").count(), 1, "{}", r.log);
    same(&two, &line, ".op");
    same(&two, &line, ".tran 2n");
    same(
        &card("", "X1 F 1=in 2=out"),
        &format!("X1 \"{file}\" 1=in 2=out"),
        SWEEP,
    );
    let sub = |x: &str| format!("Xs in out part d=1\n.subckt part a b d=0\n{x}\n.ends");
    let dc = "dc=({1-d} {d} {d} {1-d})";
    same(
        &sub(&card(dc, "X1 a b F")),
        &sub(&format!("X1 a b \"{file}\" {dc}")),
        ".op",
    );
    let own = |name: &str| format!("X1 in out {name}\n.subckt {name} a b\nR1 a b 7\n.ends");
    same(&own("seven"), &own("seven.s2p"), ".op");
    // the same name in the folder of an included file is another file
    let r1 = |ohm: f64| {
        let r = (ohm - 50.0) / (ohm + 50.0);
        format!("# MHZ S RI R 50\n0 {r} 0\n10 {r} 0\n20 {r} 0\n30 {r} 0\n40 {r} 0\n")
    };
    std::fs::create_dir(dir.0.join("sub")).unwrap();
    dir.write("r.s1p", &r1(100.0));
    dir.write("sub/r.s1p", &r1(25.0));
    let inc = dir.write("sub/part.inc", "X2 b r.s1p\n");
    let r = run(&format!(
        "* two\nI1 0 a 1\nI2 0 b 1\nX1 a \"{}/r.s1p\"\n.include \"{inc}\"\n.op\n.end\n",
        dir.0.display()
    ));
    let main = dir.write("main.inc", "X1 a r.s1p\n.include sub/part.inc\n");
    let q = run(&format!(
        "* two\nI1 0 a 1\nI2 0 b 1\n.include \"{main}\"\n.op\n.end\n"
    ));
    for r in [r, q] {
        let v = |n: &str| real(&r.plots[0], n)[0];
        assert!((v("v(a)") - 100.0).abs() < 1e-6 && (v("v(b)") - 25.0).abs() < 1e-6);
    }
    let bad = |x: &str| fails(&bench(x, ".op"));
    let e = bad("X1 in out \"none.s2p\"");
    assert!(e.contains("none.s2p: file not found"), "{e}");
    let e = bad(&format!("X1 in out \"{file}\" gain=2"));
    assert!(e.contains("`gain=2`"), "{e}");
}

/// The file of an element is the file again, also for other reference impedances on the way.
#[test]
fn there_and_back() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let again = |name: &str, from: &str, r1: f64, r2: f64| {
        file_of(
            &dir,
            name,
            &format!(
                "* again\nV1 a 0 AC 1 Rser={r1}\n.snp F \"{from}\"\nX1 a b F\nV2 b 0 0 Rser={r2}\n\
                 .net V1 V2\n{SWEEP}\n.end\n"
            ),
        )
    };
    let other = again("other", &file, 5.0, 600.0);
    let back = again("back", &other, 50.0, 75.0);
    let net = |p: &str| {
        let t = fs_sparam::touchstone::read(&std::fs::read(p).unwrap()).unwrap();
        t.net
    };
    let (a, b, o) = (net(&file), net(&back), net(&other));
    assert_eq!(o.z0(), [5.0, 600.0]);
    assert_eq!((a.f(), a.z0()), (b.f(), b.z0()));
    for (x, y) in a.s().iter().zip(b.s()) {
        let d = fs_libm::hypot(x.re - y.re, x.im - y.im);
        assert!(d < 1e-12, "{x:?} {y:?}");
    }
}

/// One port, and four ports in all three forms of the nodes.
#[test]
fn ports_and_node_forms() {
    let dir = Dir::new();
    // one port: a lossy resonator
    let one = "R1 a m 5\nL1 m 0 10n Rser=0.5\nC1 m 0 1p Rser=0.1\n";
    let f1 = file_of(
        &dir,
        "one",
        &format!("* 1\nV1 a 0 AC 1 Rser=50\n{one}.net V1\n{SWEEP}\n.end\n"),
    );
    let head = "* t\nV1 s 0 AC 1\nR0 s a 200\n";
    let a = run(&format!("{head}.snp z {f1}\nX1 a Z\n{SWEEP}\n.end\n"));
    let b = run(&format!("{head}.snp z {f1}\nX1 a 0 Z\n{SWEEP}\n.end\n"));
    let c = run(&format!("{head}{one}{SWEEP}\n.end\n"));
    assert!(differ(&a, "V(a)", &c, "V(a)") < 1e-11);
    assert_eq!(differ(&a, "V(a)", &b, "V(a)"), 0.0);

    // four ports: two coupled, terminated lines of lumped parts
    let four = "\
.subckt four a b c d g
L1 a m 4n Rser=0.2
L2 m c 4n Rser=0.2
L3 b n 4n Rser=0.2
L4 n d 4n Rser=0.2
C1 m g 1p Rser=0.5
C2 n g 1p Rser=0.5
C3 m n 0.4p Rser=0.5
R1 m g 2k
R2 n g 3k
.ends
";
    let f4 = file_of(
        &dir,
        "four",
        &format!(
            "* 4\nV1 a 0 AC 1 Rser=50\nV2 b 0 0 Rser=40\nV3 c 0 0 Rser=75\nV4 d 0 0 Rser=60\n\
             XD a b c d 0 four\n{four}.net V1 V2 V3 V4\n{SWEEP}\n.end\n"
        ),
    );
    let bench = |dut: &str, g: &str| {
        format!(
            "* t\nV1 s 0 AC 1\nR1 s a 30\nR2 b 0 90\nR3 c 0 20\nR4 d {g} 500\nRg g 0 7\nCg g 0 1p\n\
             {dut}\n{SWEEP}\n.end\n"
        )
    };
    let card = format!(".snp F {f4}\n");
    let all = ["V(a)", "V(b)", "V(c)", "V(d)"];
    // reference = ground
    let (x, y) = (
        run(&bench(&format!("{card}X1 a b c d F"), "0")),
        run(&bench(&format!("X1 a b c d 0 four\n{four}"), "0")),
    );
    for v in all {
        assert!(differ(&x, v, &y, v) < 1e-11, "{v}");
    }
    // common reference on a node that moves, inside a subcircuit: every current of the reference
    // node leaves through its port
    let sub = ".subckt w a b c d g\nX1 a b c d g F\n.ends\n";
    let own = format!("XW a b c d g four\n{four}");
    let x = run(&bench(&format!("{card}{sub}XW a b c d g w"), "g"));
    let y = run(&bench(&own, "g"));
    for v in all.iter().chain(&["V(g)", "Ix(W:A)", "Ix(W:G)"]) {
        let d = differ(&x, v, &y, v);
        assert!(d < 1e-10, "{v}: {d:e}");
    }
    // a pair per port, all `-` nodes tied together, and Xyce's form of the same
    let p = run(&bench(&format!("{card}X1 a g b g c g d g F"), "g"));
    let q = run(&bench(
        &format!("YLIN X1 a g b g c g d g M\n.model M LIN TSTONEFILE={f4}"),
        "g",
    ));
    for v in all.iter().chain(&["V(g)"]) {
        let d = differ(&p, v, &y, v);
        assert!(d < 1e-10, "{v}: {d:e}");
        assert_eq!(differ(&p, v, &q, v), 0.0);
    }
    assert_eq!(differ(&p, "I3(X1)", &q, "I3(X1)"), 0.0);
}

/// Ports by name: the bits of the same wiring by position, for a file and for the same board
/// with its ports in another order; every form of a port, open ports, a second file, `.step`, `.tran`.
#[test]
fn ports_by_name() {
    let dir = Dir::new();
    let board = "\
.subckt board a b c d
L1 a m 4n Rser=0.2
L2 m c 6n Rser=0.3
L3 b n 5n Rser=0.2
L4 n d 3n Rser=0.4
C1 m 0 1p Rser=0.5
C2 n 0 2p Rser=0.5
C3 m n 0.4p Rser=0.5
R1 m 0 2k
R2 n 0 3k
.ends
";
    // the board with its ports in this order, and their names in the comments
    let file = |name: &str, order: [&str; 4]| {
        let src: String = (order.iter().enumerate())
            .map(|(k, p)| {
                format!(
                    "V{} {p} 0 {} Rser=50\n",
                    k + 1,
                    if k == 0 { "AC 1" } else { "0" }
                )
            })
            .collect();
        let f = file_of(
            &dir,
            name,
            &format!("* f\n{src}XD a b c d board\n{board}.net V1 V2 V3 V4\n{SWEEP}\n.end\n"),
        );
        let long = |p: &&str| match *p {
            "a" => "VIN",
            "b" => "U1 VDD",
            "c" => "Vout",
            _ => "d+",
        };
        let names: String = (order.iter().map(long).enumerate())
            .map(|(k, p)| format!("! Port[{}] = {p}\n", k + 1))
            .collect();
        // (`--snp` names the sources there)
        let text = std::fs::read_to_string(&f).unwrap();
        let own = |l: &&str| !l.starts_with("! port ");
        let text: Vec<&str> = text.lines().filter(own).collect();
        std::fs::write(&f, names + &text.join("\n") + "\n").unwrap();
        f
    };
    let f = file("abcd", ["a", "b", "c", "d"]);
    let g = file("cadb", ["c", "a", "d", "b"]);
    let deck = |file: &str, dut: &str, more: &str| {
        format!(
            "* t\nV1 s 0 AC 1 PULSE(0 1 0 0.1n 0.1n 2n)\nR1 s a 30\nR2 b 0 90\nR3 c 0 20\nR4 d 0 500\n\
             Rg g 0 7\n.snp BOARD \"{file}\"{dut}\n{more}\n.end\n"
        )
    };
    let all = ["V(a)", "V(b)", "V(c)", "V(d)"];
    let equal = |x: &Run, y: &Run, what: &str| {
        for v in all {
            assert_eq!(differ(x, v, y, v), 0.0, "{what}: {v}");
        }
    };
    let ac = |file: &str, dut: &str| run(&deck(file, dut, SWEEP));
    let named = "\nX1 BOARD vout=c \"u1 vdd\"=b\n+ VIN = a 'd+'=(d,0)";
    let (x, y) = (ac(&f, named), ac(&g, named));
    equal(&x, &ac(&f, "\nX1 a b c d BOARD"), "first order");
    equal(&y, &ac(&g, "\nX1 c a d b BOARD"), "other order");
    for v in all {
        assert!(differ(&x, v, &y, v) < 1e-9, "{v}");
    }
    // by position on the other file is a wrong board
    let wrong = ac(&g, "\nX1 a b c d BOARD");
    assert!(differ(&x, "V(c)", &wrong, "V(c)") > 0.1);

    // numbers, pairs, a reference node, parts in parallel, inside a subcircuit
    let pairs = ac(&g, "\nX1 c g a g d 0 b g BOARD M=2");
    for dut in [
        "\nX1 BOARD 1=c 2=a 3=(d,0) 4=b ref=g M=2",
        "\nX1 BOARD vin=(a,g) 1=(c g) \"d+\"=(d, 0) \"U1 VDD\"=(b,g) M={1+1}",
        "\nXW a b c d g w\n.subckt w i j k l r\nX1 BOARD VIN=i \"U1 VDD\"=j Vout=k \"d+\"=(l,0) \
         ref=r M=2\n.ends",
    ] {
        equal(&ac(&g, dut), &pairs, dut);
    }
    let more = ".param m=1\n.step param m list 1 2\n.tran 0 3n 0 0.05n";
    let (x, y) = (
        run(&deck(
            &g,
            "\nX1 BOARD Vout=c VIN=a \"d+\"=d \"U1 VDD\"=b M={m}",
            more,
        )),
        run(&deck(&g, "\nX1 c a d b BOARD M={m}", more)),
    );
    assert_eq!(x.plots.len(), 2);
    let wiring = x.log.lines().filter(|l| l.contains("snp:ports"));
    let wiring: Vec<&str> = wiring.collect();
    assert!(
        wiring.len() == 1 && wiring[0].ends_with("4 U1 VDD = b"),
        "{wiring:?}"
    );
    for (p, q) in x.plots.iter().zip(&y.plots) {
        assert_eq!(real(p, "v(c)"), real(q, "v(c)"));
    }

    // open ports are named in the log, once
    let x = ac(&g, "\nX1 BOARD vin=a vout=c rest=open");
    let y = ac(&g, "\nX1 c a n3 n4 BOARD");
    assert!(differ(&x, "V(c)", &y, "V(c)") < 1e-12);
    let line = "cadb.s4p): 1 Vout = c, 2 VIN = a; open: 3 (d+), 4 (U1 VDD)\n";
    assert_eq!(x.log.matches(line).count(), 1, "{}", x.log);
    assert!(!x.stderr.contains("Vout"), "{}", x.stderr);
    // the wiring by position too: here somebody sees the swapped ports
    let line = "abcd.s4p): 1 VIN = c, 2 U1 VDD = a, 3 Vout = (d, g), 4 d+ = b\n";
    let x = ac(&f, "\nX1 c 0 a 0 d g b 0 BOARD");
    assert_eq!(x.log.matches(line).count(), 1, "{}", x.log);
    let x = ac(
        &f,
        &(1..=5)
            .map(|k| format!("\nX{k} a b c d BOARD"))
            .collect::<String>(),
    );
    assert_eq!(x.log.matches("1 VIN = a, ").count(), 3, "{}", x.log);
    assert!(x.log.contains("abcd.s4p: and 2 more part(s)"), "{}", x.log);
    assert!(!x.stderr.contains("VIN"), "{}", x.stderr);

    // names from a second file: for a file without names, and against the names of the file
    let bare = std::fs::read_to_string(&f).unwrap().replace("! Port", "! ");
    let bare = dir.write("bare.s4p", &bare);
    let l = dir.write("l.txt", "* names\n1 = vin\n2,U1 VDD\n3 Vout\n4 = D+\n");
    let x = ac(&bare, &format!(" ports=\"{l}\"{named}"));
    equal(&x, &ac(&f, "\nX1 a b c d BOARD"), "second file");
    // a file without names: no line, but for ports that are left open
    assert!(!ac(&bare, "\nX1 a b c d BOARD").log.contains("snp:ports"));
    let x1 = ac(&bare, "\nX1 BOARD 1=a 2=b 3=c rest=open");
    assert!(
        x1.log.contains("1 = a, 2 = b, 3 = c; open: 4\n"),
        "{}",
        x1.log
    );
    // the port maps of ADS beside a file without names; the ending does not matter
    let cti = "CITIFILE A.01.01\nNAME DATA\n#eesof Port[1] VIN\n#eesof Port[2] U1 VDD\n\
               #eesof Port[3] Vout\n#eesof Port[4] d+\nVAR freq MAG 1\n";
    let tag =
        |(k, n): (usize, &str)| format!("<PortList><Port Name=\"{n}\" Number=\"{k}\"/></PortList>");
    let tags: String = [(4, "d+"), (1, "VIN"), (2, "U1 VDD"), (3, "Vout")]
        .map(tag)
        .concat();
    let xml = format!("<!DOCTYPE A>\n<A><ActivePorts>{tags}</ActivePorts></A>\n");
    for text in [cti, &xml] {
        let l = dir.write("map.txt", text);
        equal(&ac(&bare, &format!(" ports=\"{l}\"{named}")), &x, text);
    }
    let e = |file: &str, dut: &str| fails(&deck(file, dut, SWEEP));
    let part = "\nX1 BOARD VIN=a rest=open";
    for (file, dut, words) in [
        (
            &g,
            format!(" ports=\"{l}\"{part}"),
            "port 1 is vin there, but Vout in the",
        ),
        (
            &g,
            format!(" ports=\"{l}\"\nX1 c a d b BOARD"),
            "port 1 is vin there",
        ),
        (
            &g,
            format!(" ports=no.txt{part}"),
            "ports=no.txt: file not found",
        ),
        (
            &bare,
            part.to_string(),
            "its comments give no port names. Use port numbers",
        ),
        (
            &g,
            "\nX1 BOARD VIN=a 3=b".into(),
            "2 of 4 port(s) without a node: 1 (Vout), 4 (U1 VDD)",
        ),
        (
            &g,
            "\nX1 BOARD vinn=a rest=open".into(),
            "no port vinn, did you mean VIN?",
        ),
        (
            &g,
            "\nX1 BOARD vin=a 2=b rest=open".into(),
            "port 2 (VIN) is wired twice",
        ),
        (&g, "\nX1 BOARD 5=a rest=open".into(), "no port 5"),
        (
            &g,
            "\nX1 BOARD vin=a rest=open M=0".into(),
            "need a number > 0",
        ),
    ] {
        let got = e(file, &dut);
        assert!(got.contains(words), "{dut}\nwant: {words}\ngot: {got}");
    }
    let twins = std::fs::read_to_string(&f)
        .unwrap()
        .replace("= Vout", "= VIN");
    let twins = dir.write("twins.s4p", &twins);
    assert!(e(&twins, part).contains("ports 1 and 3 are both called VIN"));
}

/// S(0): the row at 0 Hz, the low end of the data, `dc=`; used by `.op`, `.dc`, `.step`.
#[test]
fn value_at_dc() {
    let dir = Dir::new();
    // 30 ohm in series between 50 ohm ports: S11 = 3/13, S21 = 10/13
    let pad = |first: &str| {
        let mut t = String::from("# MHZ S RI R 50\n");
        for f in first.split(' ') {
            let (a, b) = (3.0 / 13.0, 10.0 / 13.0);
            t += &format!("{f} {a} 0 {b} 0 {b} 0 {a} 0\n");
        }
        t
    };
    let row = dir.write("row.s2p", &pad("0 10 20 30 40"));
    let flat = dir.write("flat.s2p", &pad("10 20 30 40"));
    let high = dir.write("high.s2p", &pad("1000 1010 1020 1030"));
    let op = |card: &str, more: &str| {
        run(&format!(
            "* op\nV1 a 0 5\n.snp F {card}\nX1 a b F\nR1 b 0 70\nR2 b 0 1g\n{more}\n.end\n"
        ))
    };
    let v = |r: &Run| real(&r.plots[0], "v(b)")[0];
    // 30 ohm + 70 ohm
    for (card, want, log) in [
        (row.clone(), 3.5, None),
        (flat.clone(), 3.5, Some("port 1 to 2: 30")),
        (format!("{high} dc=thru"), 5.0, Some("dc= is")),
        (format!("{high} dc=(3/13, 10/13, 10/13, 3/13)"), 3.5, None),
        (format!("{row} dc=open"), 0.0, Some("dc= is")),
    ] {
        let r = op(&card, ".op");
        assert!((v(&r) - want).abs() < 1e-6, "{card}: {}", v(&r));
        match log {
            Some(l) => assert!(r.log.contains(l), "{card}: {}", r.log),
            None if card == row => assert!(!r.log.contains("S-parameter file"), "{}", r.log),
            None => {}
        }
    }
    // every port shorted: 5 V behind 100 ohm
    let r = run(&format!(
        "* short\nV1 s 0 5\nRs s a 100\n.snp F {row} dc=short\nX1 a b F\nR1 b 0 70\n.op\n.end\n"
    ));
    assert!((real(&r.plots[0], "i1(x1)")[0] - 0.05).abs() < 1e-8);
    let r = op(&row, ".op");
    let i = real(&r.plots[0], "i1(x1)")[0];
    assert!((i - 0.05).abs() < 1e-8, "{i}");
    let r = op(&row, ".dc V1 0 10 5");
    assert!((real(&r.plots[0], "v(b)")[2] - 7.0).abs() < 1e-6);
    // a parameter in dc=, stepped: a series resistor {x}
    let r = op(
        &format!("{row} dc=({{x/(x+100)}} {{100/(x+100)}} {{100/(x+100)}} {{x/(x+100)}})"),
        ".step param x list 30 70\n.op",
    );
    let both: Vec<f64> = (r.plots.iter())
        .flat_map(|p| real(p, "v(b)").to_vec())
        .collect();
    assert!(
        both.len() == 2 && (both[0] - 3.5).abs() < 1e-6 && (both[1] - 2.5).abs() < 1e-6,
        "{both:?}"
    );

    let e = |card: &str| {
        fails(&format!(
            "* e\nV1 a 0 5\n.snp F {card}\nX1 a b F\nR1 b 0 70\n.op\n.end\n"
        ))
    };
    // too narrow a band to continue: the resistance of the part, and the log says how sure that is
    let r = op(&high, ".op");
    assert!((v(&r) - 3.5).abs() < 1e-6 && r.log.contains("taken as most likely: port 1 to 2: 30"));
    assert!(e(&format!("{row} dc=(1, 0, 0)")).contains("4 S value(s)"));
    assert!(e(&format!("{row} dc=(2, 0, 0, 0)")).contains("gain"));
    // a series capacitor is an open circuit, also without dc=
    let c = file_of(
        &dir,
        "cap",
        &format!(
            "* c\nV1 a 0 AC 1 Rser=50\nC1 a b 20p\nV2 b 0 0 Rser=50\n.net V1 V2\n{SWEEP}\n.end\n"
        ),
    );
    for card in [c.clone(), format!("{c} dc=open")] {
        let r = op(&card, ".op");
        assert!(real(&r.plots[0], "v(b)")[0].abs() < 1e-6);
        let seen = r.log.contains("continued from the low end");
        assert_eq!(seen, card == c, "{}", r.log);
    }
}

/// Three capacitor files have their own lines in the log and on the terminal, four have one warning together;
/// that `dc=open` differs from the first point is then not said of a capacitor in series.
#[test]
fn many_files_are_one_line() {
    let dir = Dir::new();
    let logs = |n: usize| {
        let mut deck = String::from("* caps\nV1 a 0 ac 1\n.ac dec 5 1e7 1e9\n");
        for k in 1..=n {
            let mut t = String::from("# MHZ S RI R 50\n");
            for f in 10..=40 {
                // S21 = 1 / (1 + z), z = 1 / (j w C 100)
                let x = 1.0 / (std::f64::consts::TAU * f64::from(f) * 1e6 * 1e-9 * 100.0);
                let d = 1.0 + x * x;
                let (b, bi, r) = (1.0 / d, x / d, x * x / d);
                t += &format!(
                    "{} {r} {} {b} {bi} {b} {bi} {r} {}\n",
                    f * k as i32,
                    -bi,
                    -bi
                );
            }
            dir.write(&format!("c{k}.s2p"), &t);
            deck += &format!(".snp F{k} c{k}.s2p dc=open\nX{k} a b{k} F{k}\nR{k} b{k} 0 50\n");
        }
        let deck = dir.write(&format!("d{n}.cir"), &(deck + ".end\n"));
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["-b", &deck])
            .output_timeout()
            .expect("spawn fastspice");
        assert!(o.status.success());
        let log = std::fs::read(Path::new(&deck).with_extension("log")).unwrap();
        let both = [log, o.stderr].map(|t| String::from_utf8_lossy(&t).replace('\0', ""));
        both.map(|t| {
            let of = |l: &&str| l.contains("S-parameter file");
            t.lines().filter(of).map(String::from).collect::<Vec<_>>()
        })
    };
    let [log, err] = logs(3);
    let have = |v: &[String], t: &str| v.iter().filter(|l| l.contains(t)).count();
    assert_eq!(
        (have(&log, "ends at"), have(&err, "ends at")),
        (3, 3),
        "{log:?}"
    );
    assert_eq!((have(&log, "dc= is"), have(&log, "files")), (3, 0));
    let [log, err] = logs(4);
    let one = "WARNING: S-parameter files c1.s2p, c2.s2p, c3.s2p and 1 more: ends at 40 MHz (c1.s2p) .. \
               160 MHz (c4.s2p), the analysis goes to 1 GHz";
    assert_eq!(
        (have(&log, one), have(&err, one)),
        (1, 1),
        "{log:?} {err:?}"
    );
    assert_eq!((have(&log, "ends at"), have(&log, "dc= is")), (1, 0));
}

/// Outside the band of the file: the rule, and that the log says it.
#[test]
fn outside_the_band() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let el = format!(".snp F1 {file}\nX1 in out F1");
    let r = run(&bench(&el, ".ac list 1meg 4g 8g"));
    assert!(
        r.log.contains("starts at 20 MHz, the analysis at 1 MHz")
            && r.log.contains("ends at 4 GHz, the analysis goes to 8 GHz"),
        "{}",
        r.log
    );
    let own = run(&bench(
        &format!("X1 in out filt\n{FILTER}"),
        ".ac list 1meg 4g 8g",
    ));
    let (a, b) = (
        complex(&r.plots[0], "v(out)"),
        complex(&own.plots[0], "v(out)"),
    );
    // the curve to the value at 0 Hz is close to the network
    let d = fs_libm::hypot(a[0].0 - b[0].0, a[0].1 - b[0].1);
    assert!(d < 1e-3, "{d:e}");
}

/// Noise parameters of the file, against their definition for two sources.
#[test]
fn noise_block_of_an_amplifier() {
    let dir = Dir::new();
    let (nfmin, gopt, rn) = (1.2, (0.3, 0.25), 11.0);
    let mut t = String::from("# GHZ S RI R 50\n");
    for f in ["1", "2", "3", "4", "5"] {
        t += &format!("{f} 0.2 -0.1 -3 1 0.05 0.01 0.1 0.3\n");
    }
    let quiet = dir.write("noblock.s2p", &t);
    let (mag, ang) = (
        fs_libm::hypot(gopt.0, gopt.1),
        fs_libm::atan2(gopt.1, gopt.0).to_degrees(),
    );
    for f in ["1", "5"] {
        t += &format!("{f} {nfmin} {mag} {ang} {}\n", rn / 50.0);
    }
    let file = dir.write("amp.s2p", &t);
    let deck = |file: &str, rs: f64, keys: &str, sweep: &str| {
        format!(
            "* amp\nV1 s 0 AC 1\nRs s a {rs}\n.snp A {file} dc=short {keys}\nX1 a b A\nRl b 0 80\n\
             .noise V(b) V1 {sweep}\n.end\n"
        )
    };
    for rs in [50.0, 20.0] {
        let r = run(&deck(&file, rs, "active=1", "lin 9 1g 5g"));
        let p = &r.plots[0];
        let (on, gain, vs, vl) = (
            real(p, "v(onoise)"),
            real(p, "gain"),
            real(p, "v(rs)"),
            real(p, "v(rl)"),
        );
        let gs = (rs - 50.0) / (rs + 50.0);
        let fmin = fs_libm::pow(10.0, nfmin / 10.0);
        let sq = |x: f64, y: f64| x * x + y * y;
        let want = fmin
            + 4.0 * rn / 50.0 * sq(gs - gopt.0, gopt.1)
                / ((1.0 - gs * gs) * sq(1.0 + gopt.0, gopt.1));
        for k in 0..on.len() {
            let own = on[k] * on[k] - vs[k] * vs[k] - vl[k] * vl[k];
            let f = 1.0 + own / (K4 * 290.0 * rs * gain[k] * gain[k]);
            assert!((f / want - 1.0).abs() < 1e-6, "Rs {rs}: F {f}, want {want}");
        }
        assert!(r.log.contains("active=1: gain"), "{}", r.log);
    }
    // outside the noise block
    let r = run(&deck(&file, 50.0, "active=1", "lin 3 0.5g 5g"));
    assert!(
        r.log.contains("its noise data covers 1 GHz to 5 GHz"),
        "{}",
        r.log
    );
    // without active=1 the gain is recognised: the same result, and a warning
    let auto = run(&deck(&file, 50.0, "", "lin 3 1g 5g"));
    let told = run(&deck(&file, 50.0, "active=1", "lin 3 1g 5g"));
    assert_eq!(differ(&auto, "V(onoise)", &told, "V(onoise)"), 0.0);
    let line = ".ac uses the data as they are";
    assert!(auto.log.contains(line) && auto.log.contains("an active part"));
    assert!(!told.log.contains(line), "{}", told.log);
    // gain without noise data: noise of the rest of the circuit only, a lower bound
    let bound = |r: &Run| {
        assert!(r.log.contains("lower bounds"), "{}", r.log);
        let p = &r.plots[0];
        let (on, vs, vl) = (real(p, "v(onoise)"), real(p, "v(rs)"), real(p, "v(rl)"));
        for k in 0..on.len() {
            let rest = vs[k] * vs[k] + vl[k] * vl[k];
            assert!((on[k] * on[k] / rest - 1.0).abs() < 1e-9);
        }
        assert!(on[0] < real(&told.plots[0], "v(onoise)")[0]);
    };
    bound(&run(&deck(&quiet, 50.0, "active=1", "lin 3 1g 5g")));
    bound(&run(&deck(&quiet, 50.0, "", "lin 3 1g 5g")));
    // parameters no two-port can have: left out, with both lines
    let bad = dir.write(
        "bad.s2p",
        &t.replace(&format!("{}\n", rn / 50.0), "0.001\n"),
    );
    let r = run(&deck(&bad, 50.0, "active=1", "lin 3 1g 5g"));
    assert!(r.log.contains("no real two-port"), "{}", r.log);
    bound(&r);
    // .ac needs no noise data
    let r = run(&bench(
        &format!(".snp A {bad} active=1 dc=short\nX1 in out A"),
        ".ac lin 3 1g 5g",
    ));
    assert!(
        r.log.contains("no real two-port") && r.log.contains("not used"),
        "{}",
        r.log
    );
}

/// A passive part whose data shows gain by measurement error is no amplifier: `.ac` takes the data as
/// they are, the noise is thermal, and the log says so once.
#[test]
fn gain_of_a_passive_part_is_an_error() {
    let dir = Dir::new();
    // a through with 2 %, or at single points 40 %, too much; the same with one direction only
    let thru = |name: &str, over: f64, back: f64, points: std::ops::Range<usize>| {
        let mut t = String::from("# MHZ S RI R 50\n0 0 0 1 0 1 0 0 0\n");
        for k in 1..=20 {
            let g = if points.contains(&k) { over } else { 0.98 };
            t += &format!("{} 0 0 {g} 0 {} 0 0 0\n", 10 * k, g * back);
        }
        dir.write(name, &t)
    };
    let deck = |file: &str, keys: &str| {
        format!(
            "* g\nV1 s 0 AC 1\nRs s a 50\n.snp A {file} {keys}\nX1 a b A\nRl b 0 50\n\
             .noise V(b) V1 lin 3 10meg 200meg\n.end\n"
        )
    };
    let count = |r: &Run| r.log.matches(".ac uses the data as they are").count();
    for (file, words) in [
        (
            thru("two.s2p", 1.02, 1.0, 1..21),
            "alike in both directions",
        ),
        (thru("few.s2p", 1.4, 1.0, 9..12), "alike in both directions"),
        (
            thru("slight.s2p", 1.025, 0.2, 1..21),
            "too little for an active part",
        ),
    ] {
        let r = run(&deck(&file, ""));
        assert_eq!(count(&r), 1, "{}", r.log);
        assert!(
            r.log.contains(words) && r.log.contains("active=1"),
            "{}",
            r.log
        );
        assert!(!r.log.contains("lower bounds"), "{}", r.log);
        // active=1 still means what it says
        let r = run(&deck(&file, "active=1"));
        assert!(
            r.log.contains("active=1: gain") && count(&r) == 0,
            "{}",
            r.log
        );
    }
    for (file, words) in [
        (thru("amp.s2p", 1.4, 0.1, 1..21), "in the two directions"),
        (thru("all.s2p", 1.4, 1.0, 1..21), "most of the band"),
    ] {
        let r = run(&deck(&file, ""));
        assert!(
            r.log.contains(words) && r.log.contains("active=0"),
            "{}",
            r.log
        );
        assert!(r.log.contains("lower bounds"), "{}", r.log);
        let r = run(&deck(&file, "active=0"));
        assert!(!r.log.contains("lower bounds"), "{}", r.log);
    }
}

/// Files without a 0 Hz row whose low end does not show the value: they run with the most likely one.
#[test]
fn a_value_at_dc_is_always_found() {
    let dir = Dir::new();
    // series Z or shunt Z between 50 ohm ports, three digits: too coarse for the exact rule
    let part = |name: &str, series: bool, z: &dyn Fn(f64) -> (f64, f64)| {
        let mut t = String::from("# MHZ S RI R 50\n");
        for k in 0..40 {
            let f = fs_libm::pow(10.0, f64::from(k) * 0.05);
            let z = z(f * 1e6);
            // S11 = z/(z + 100), S21 = 100/(z + 100); to ground -25/(z + 25), z/(z + 25)
            let div = |a: (f64, f64), b: (f64, f64)| {
                let d = b.0 * b.0 + b.1 * b.1;
                ((a.0 * b.0 + a.1 * b.1) / d, (a.1 * b.0 - a.0 * b.1) / d)
            };
            let (r, t2) = if series {
                let d = (z.0 + 100.0, z.1);
                (div(z, d), div((100.0, 0.0), d))
            } else {
                let d = (z.0 + 25.0, z.1);
                (div((-25.0, 0.0), d), div(z, d))
            };
            t += &format!(
                "{f} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3}\n",
                r.0, r.1, t2.0, t2.1, t2.0, t2.1, r.0, r.1
            );
        }
        dir.write(name, &t)
    };
    let w = std::f64::consts::TAU;
    let cap = |f: f64| (0.01, -1.0 / (w * f * 1e-6));
    let small = |f: f64| (0.01, w * f * 1e-6);
    let v = |file: &str, keys: &str| {
        let r = run(&format!(
            "* dc\nV1 a 0 5\n.snp F {file} {keys}\nX1 a b F\nR1 b 0 1k\n.op\n.end\n"
        ));
        (real(&r.plots[0], "v(b)")[0], r.log)
    };
    let said = |log: &str| {
        log.contains("no value at 0 Hz") && log.contains("most likely") && log.contains("dc= sets")
    };
    let ser = part("ser.s2p", true, &cap);
    let (b, log) = v(&ser, "");
    assert!(
        b.abs() < 1e-3 && said(&log) && log.contains("open"),
        "{b} {log}"
    );
    assert!(log.contains("acts as a capacitor"), "{log}");
    let (b, log) = v(&part("shu.s2p", false, &cap), "");
    assert!((b - 5.0).abs() < 1e-3 && said(&log), "{b} {log}");
    let (b, log) = v(&part("ind.s2p", true, &small), "");
    assert!(
        (b - 5.0).abs() < 0.02 && log.contains("no value at 0 Hz"),
        "{b} {log}"
    );
    // the user knows better
    let (b, log) = v(&ser, "dc=thru");
    assert!((b - 5.0).abs() < 1e-3 && !said(&log), "{b} {log}");
}

#[test]
fn a_coarse_file_is_named() {
    let dir = Dir::new();
    // a matched line of 1 ns, points every 0.4 GHz
    let f = file_of(
        &dir,
        "line",
        "* l\nV1 a 0 AC 1 Rser=50\nT1 a 0 b 0 Td=1n Z0=50\nV2 b 0 0 Rser=50\n.net V1 V2\n\
         .ac lin 20 0.4g 8g\n.end\n",
    );
    let r = run(&bench(
        &format!(".snp L {f} dc=thru\nX1 in out L"),
        ".ac lin 5 0.4g 8g",
    ));
    assert!(r.log.contains("the points are too far apart"), "{}", r.log);
}

#[test]
fn refusals() {
    let dir = Dir::new();
    let file = filter_file(&dir);
    let e = |dut: &str| fails(&bench(dut, SWEEP));
    let card = format!(".snp F {file}");
    for (dut, words) in [
        (
            ".snp F nofile.s2p\nX1 in out F".to_string(),
            "file not found",
        ),
        (format!("{card}\nX1 in F"), "2 (reference = ground), 3"),
        (format!("{card}\nX1 in out F n=2"), "after the block name"),
        (format!("{card}\nX1 in out F m=0"), "need a number > 0"),
        (
            format!("{card} gain=1\nX1 in out F"),
            "gain= is not supported",
        ),
        (format!("{card} active=2\nX1 in out F"), "0 or 1"),
        (
            format!("{card} open\nX1 in out F"),
            "`open` is not key=value",
        ),
        (
            ".snp F\nX1 in out F".to_string(),
            ".snp needs a name and a file",
        ),
        (
            format!("{card}\n{card}\nX1 in out F"),
            "two S-parameter blocks",
        ),
        (
            format!("{card}\nX1 in out F\n.subckt F a b\nR1 a b 1\n.ends"),
            "of a subcircuit",
        ),
        (
            format!("YLIN X1 in out M\n.model M LIN TSTONEFILE={file}"),
            "4 (a pair per port)",
        ),
        (
            format!("YLIN X1 in 0 out 0 M\n.model M LIN TSTONEFILE={file} ISC_FD=true"),
            "isc_fd= is not supported",
        ),
        (
            "YLIN X1 in 0 out 0 M\n.model M LIN INTERPOLATION=1".to_string(),
            "needs TSTONEFILE=",
        ),
    ] {
        let got = e(&dut);
        assert!(got.contains(words), "{dut}\nwant: {words}\ngot: {got}");
    }
    let broken = dir.write("broken.s2p", "# MHZ S RI R 50\n1 0 0 1 0 1 0\n");
    assert!(e(&format!(".snp F {broken}\nX1 in out F")).contains("broken.s2p"));
    let short = dir.write("short.s1p", "# MHZ S RI R 50\n1 0 0\n2 0 0\n");
    assert!(e(&format!(".snp F {short}\nX1 in F\nR9 in out 1")).contains("2 points"));
}

/// The noise parameters of the file come back from `.net noise=1`, at its rows and for other
/// impedances on the way; a passive file has those of its network.
#[test]
fn noise_parameters_there_and_back() {
    let dir = Dir::new();
    let decks = common::root().join("tests/decks/snp");
    let amp = decks.join("amp.s2p").display().to_string();
    let data = fs_sparam::touchstone::read(&std::fs::read(&amp).unwrap()).unwrap();
    let rows = data.net.noise();
    assert_eq!(rows.len(), 3);
    let deck = |dut: &str, sweep: &str| {
        format!(
            "* np\nV1 a 0 AC 1 Rser=50\n{dut}\nV2 b 0 0 Rser=20\n.net V1 V2 noise=1\n{sweep}\n.end\n"
        )
    };
    let r = run(&deck(
        &format!(".snp A {amp} active=1 dc=short\nX1 a b A"),
        ".ac list 1g 3g 5g",
    ));
    let p = &r.plots[0];
    let near = |a: f64, b: f64, what: &str| {
        assert!(
            (a - b).abs() < 1e-9 * fs_spec::fmax(b.abs(), 1.0),
            "{what}: {a}, want {b}"
        );
    };
    for (k, w) in rows.iter().enumerate() {
        near(complex(p, "nfmin(v1)")[k].0, w.nfmin_db, "NFmin");
        near(complex(p, "rn(v1)")[k].0, w.rn, "Rn");
        let g = complex(p, "gopt(v1)")[k];
        near(g.0, w.gopt.re, "Gopt");
        near(g.1, w.gopt.im, "Gopt");
    }

    let file = filter_file(&dir);
    let el = run(&deck(&format!(".snp F {file}\nX1 a b F"), SWEEP));
    let own = run(&deck(&format!("X1 a b filt\n{FILTER}"), SWEEP));
    for v in ["NF(v1)", "NFmin(v1)", "Rn(v1)", "Gopt(v1)"] {
        let d = differ(&el, v, &own, v);
        assert!(d < 1e-7, "{v}: {d:e}");
    }
}

/// Between 0 Hz and the first point of the file: a capacitor stays a capacitor in `.ac`, `.net` and
/// `.noise`, with and without a row at 0 Hz, and `.tran` of the same file agrees.
#[test]
fn a_capacitor_below_the_first_point() {
    let dir = Dir::new();
    let c = 100e-9;
    let tau = std::f64::consts::TAU;
    // `esr` in series with the capacitor
    let text = |row: bool, ground: bool, c: f64, esr: f64| {
        let mut t = String::from("# HZ S RI R 50\n");
        if row {
            t += if ground {
                "0 0 0 1 0 1 0 0 0\n"
            } else {
                "0 1 0 0 0 0 0 1 0\n"
            };
        }
        for k in 1..=60 {
            let f = 1e6 * f64::from(k);
            // between the ports S21 = 100 / (100 + Z), S11 = 1 - S21; to ground S21 = Z / (Z + 25), S11 = S21 - 1
            let x = -1.0 / (tau * f * c);
            let (r, own, sign) = if ground {
                (25.0, (esr, x), -1.0)
            } else {
                (100.0, (100.0, 0.0), 1.0)
            };
            let d = (esr + r) * (esr + r) + x * x;
            let (p, q) = (
                (own.0 * (esr + r) + own.1 * x) / d,
                (own.1 * (esr + r) - own.0 * x) / d,
            );
            let (a, b) = (sign * (1.0 - p), -sign * q);
            t += &format!("{f} {a:e} {b:e} {p:e} {q:e} {p:e} {q:e} {a:e} {b:e}\n");
        }
        t
    };
    let sweep = "list 1k 10k 100k 500k 999k 1meg 1.5meg 10meg";
    for (row, ground) in [(true, false), (true, true), (false, false), (false, true)] {
        let file = dir.write(&format!("c{row}{ground}.s2p"), &text(row, ground, c, 0.0));
        let el = format!(".snp F {file}\nX1 a {} F", if ground { "b" } else { "0" });
        let own = "C1 a 0 100n";
        let deck = |part: &str, what: &str| {
            format!(
                "* c\nV1 in 0 AC 1 PWL(0 0 1u 1)\nR1 in a 1k\nRb b 0 1g\n{part}\n{what}\n.end\n"
            )
        };
        let ac = format!(".ac {sweep}");
        let (r, w) = (run(&deck(&el, &ac)), run(&deck(own, &ac)));
        for (k, (a, b)) in (complex(&r.plots[0], "v(a)").iter())
            .zip(complex(&w.plots[0], "v(a)"))
            .enumerate()
        {
            let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / fs_libm::hypot(b.0, b.1);
            assert!(d < 1e-6, "{row} {ground} point {k}: {d:e}");
        }
        assert!(!r.log.contains("uncertain by about"), "{}", r.log);
        assert_eq!(r.log.contains("starts at 1 MHz"), !row, "{}", r.log);
        // a part without losses has no noise: that of R1 alone
        let n = format!(".noise V(a) V1 {sweep}");
        let (r, w) = (run(&deck(&el, &n)), run(&deck(own, &n)));
        for (a, b) in (real(&r.plots[0], "v(onoise)").iter()).zip(real(&w.plots[0], "v(onoise)")) {
            assert!(
                (a / b - 1.0).abs() < 1e-5,
                "{row} {ground}: {a:e}, want {b:e}"
            );
        }
        // the same in .ac and .tran: 1 nF with 1 ohm, charged to 2/3 at the end
        let file = dir.write(
            &format!("r{row}{ground}.s2p"),
            &text(row, ground, 1e-9, 1.0),
        );
        let el = format!(".snp F {file}\nX1 a {} F", if ground { "b" } else { "0" });
        let own = "C1 a 0 1n Rser=1";
        let (r, w) = (run(&deck(&el, &ac)), run(&deck(own, &ac)));
        for (a, b) in (complex(&r.plots[0], "v(a)").iter()).zip(complex(&w.plots[0], "v(a)")) {
            let d = fs_libm::hypot(a.0 - b.0, a.1 - b.1) / fs_libm::hypot(b.0, b.1);
            assert!(d < 1e-6, "{row} {ground} with losses: {d:e}");
        }
        let t = ".tran 2u";
        let (r, w) = (run(&deck(&el, t)), run(&deck(own, t)));
        let end = |r: &Run| *real(&r.plots[0], "v(a)").last().unwrap();
        assert!((end(&r) - end(&w)).abs() < 2e-3, "{} {}", end(&r), end(&w));
    }
    // .net, the S-parameters of the file itself
    let file = dir.write("n.s2p", &text(true, false, c, 0.0));
    let net = |part: &str| {
        run(&format!(
            "* n\nV1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\n{part}\n.net V1 V2\n.ac {sweep}\n.end\n"
        ))
    };
    let (r, w) = (net(&format!(".snp F {file}\nX1 a b F")), net("C1 a b 100n"));
    for v in ["s11(v1)", "s21(v1)"] {
        for (a, b) in complex(&r.plots[0], v).iter().zip(complex(&w.plots[0], v)) {
            assert!(
                fs_libm::hypot(a.0 - b.0, a.1 - b.1) < 1e-6,
                "{v}: {a:?} {b:?}"
            );
        }
    }
}

/// Where the low end does not fix S below it, the log says so, but only if the analysis goes there.
#[test]
fn doubt_below_the_first_point() {
    let dir = Dir::new();
    let mut t = String::from("# HZ S RI R 50\n0 1 0 0 0 0 0 1 0\n");
    for k in 1..=60 {
        let f = 1e6 * f64::from(k);
        // 10 uF in series with a scatter of 1e-3
        let u = -1.0 / (std::f64::consts::TAU * f * 1e-3);
        let e = 1e-3 * (f64::from(k * k * 7 % 13) / 6.0 - 1.0);
        t += &format!(
            "{f} {:e} {u:e} {:e} {:e} {:e} {:e} {:e} {u:e}\n",
            e.abs(),
            1.0 - e.abs(),
            e - u,
            1.0 - e.abs(),
            e - u,
            e.abs()
        );
    }
    let file = dir.write("d.s2p", &t);
    let r = |f: &str| {
        run(&format!(
            "* d\nV1 a 0 AC 1\n.snp F {file}\nX1 a b F\nR1 b 0 50\n.ac list {f}\n.end\n"
        ))
    };
    let low = r("100 1k 10meg");
    assert!(
        low.log.contains("no points between 0 Hz and 1 MHz")
            && low.log.contains("uncertain by about"),
        "{}",
        low.log
    );
    assert!(!r("1meg 10meg").log.contains("uncertain by about"));
}

/// 16 frequencies are solved at a time, also with parts whose cells change with the
/// frequency; what is worked out from such cells after the solve (the current into a subcircuit)
/// takes those of its own frequency. 37 points: two full blocks and a rest. Closed form
/// `1e6/s + 1m + s 1p`.
#[test]
fn currents_of_frequency_dependent_parts() {
    let r = run(
        "* t\nV1 a 0 AC 1\nX1 a s\n.subckt s p\nG1 p 0 p 0 Laplace=1e6/s\n\
         B1 p 0 I=1m*V(p)+1p*ddt(V(p))\n.ends\n.ac dec 12 1meg 1g\n.end\n",
    );
    let (f, i) = (
        complex(&r.plots[0], "frequency"),
        complex(&r.plots[0], "ix(1:p)"),
    );
    assert_eq!((f.len(), i.len()), (37, 37));
    for ((f, _), i) in f.iter().zip(&i) {
        let w = 2.0 * std::f64::consts::PI * f;
        let e = fs_libm::hypot(i.0 - 1e-3, i.1 - (w * 1e-12 - 1e6 / w));
        assert!(e < 1e-9 * fs_libm::hypot(i.0, i.1), "{f} Hz: {i:?}");
    }
}

/// A matrix that is singular at one frequency inside a block of 16 (a one-port with S = 1 as the
/// only way to ground): the message names that frequency.
#[test]
fn singular_at_one_frequency_is_named() {
    let dir = Dir::new();
    let mut s = String::from("# MHZ S RI R 50\n");
    for k in 1..=37 {
        s += &match k {
            22 => "21.9 1 0\n22 1 0\n22.1 1 0\n".to_string(),
            _ => format!("{k} 0.5 -0.2\n"),
        };
    }
    let p = dir.write("one.s1p", &s);
    for (card, end) in [(".ac", ""), (".noise V(a) I1", " (.noise)")] {
        let e = fails(&format!(
            "* t\n.snp O \"{p}\"\nI1 0 a AC 1\nX1 a O\n{card} lin 37 1meg 37meg\n.end\n"
        ));
        let want = format!("singular AC matrix at 2.2e7 Hz{end}");
        assert!(e.contains(&want), "{e}");
    }
}

/// `Ix` of a pin at ground: a part from a file took the port terminals of the element before it,
/// and its way back to ground counted as the pin's. The reference is the current of a 0 V source
/// between the pin and ground; other elements with a way to ground stand in the table too.
#[test]
fn pin_current_at_ground_beside_a_part() {
    let dir = Dir::new();
    let row = "0.3333333333333333 0 0.6666666666666667 0";
    let rows: String = (["0", "1e3", "1e5", "1e7", "1e8", "1e9"].iter())
        .map(|f| format!("{f} {row} 0.6666666666666667 0 0.3333333333333333 0\n"))
        .collect();
    let file = dir.write("r50.s2p", &format!("# Hz S RI R 50\n{rows}"));
    let parts = [
        "X5 a b PART".to_string(),
        "X5 a b 0 PART".into(),
        "X5 a b c PART".into(),
        "X5 a c b 0 PART".into(),
        format!("X5 a b \"{file}\""),
        format!("X5 a b 0 \"{file}\""),
        "X7 a b c sub\n.subckt sub p q r\nX5 p q PART\nR2 q r 3k\n.ends".into(),
        "X7 a b sub\n.subckt sub p q\nR1 p 0 1k\nR2 p q 1k\n.ends".into(),
        "R1 a 0 1k".into(),
        "E1 x c a 0 2\nR1 x 0 1k".into(),
        "G1 a 0 b 0 1m".into(),
        "B1 a 0 I=V(b)*1m Rpar=1k".into(),
        "V1 a x 0\nR1 x 0 1k\nF1 b 0 V1 2".into(),
        "T1 a 0 x 0 Td=1n Z0=50\nR1 x 0 1k".into(),
        "R1 a x 1k\nL1 x 0 1m Rser=1\nL2 y 0 1m Rser=1\nK1 L1 L2 1\nR3 y c 1k".into(),
        "A1 a 0 0 0 0 0 x 0 BUF Vhigh=5\nR1 x c 1k".into(),
        "Q1 a x c 0 QN\nR1 a x 100k".into(),
    ];
    for part in &parts {
        for inner in [format!("R2 b c 2k\n{part}"), format!("{part}\nR2 b c 2k")] {
            let bench = |x: &str| {
                run(&format!(
                    "* t\nV1 1 0 5\nR8 1 9 10\nR9 2 1 100\n{x}\n.op\n.snp PART \"{file}\"\n\
                     .model QN NPN(Bf=100 Is=1e-15)\n.subckt s a b c\n{inner}\n.ends\n.end\n"
                ))
            };
            let (r, by) = (bench("X1 9 2 0 s"), bench("X1 9 2 3 s\nVc 3 0 0"));
            for (pin, other, sign) in [
                ("ix(1:c)", "i(vc)", -1.0),
                ("ix(1:a)", "ix(1:a)", 1.0),
                ("ix(1:b)", "ix(1:b)", 1.0),
            ] {
                let (i, want) = (
                    real(&r.plots[0], pin)[0],
                    sign * real(&by.plots[0], other)[0],
                );
                assert!((i - want).abs() < 1e-9, "{pin} {i} {want}\n{inner}");
            }
        }
    }
}
