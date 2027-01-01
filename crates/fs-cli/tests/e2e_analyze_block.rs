//! `fastspice analyze sparam LIB --part`: a block of a library as an S-parameter file.

use fs_sparam::touchstone::{ReadOptions, read_with};
use fs_sparam::{C64, NPort};
use fs_spec::OutputTimeout as _;
use std::path::PathBuf;
use std::process::Command;

const LIB: &str = "* own blocks
.subckt PAD in out gnd R=30
.param Rs=100
R1 in m {R}
R2 m out {R}
R3 m gnd {Rs}
.ends
.subckt COIL in out a b vcc gnd
L1 in m 10u Rser=20m
Lw a b 2.5u Rser=50m
K1 L1 Lw 0.95
C1 m gnd 1u Rser=5m
L2 m out 1u Rser=5m
C2 out gnd 100n Rser=5m
C3 a gnd 10p
C4 b gnd 12p
D1 out vcc DC
.model DC D(Is=1e-12 Cjo=50p Rs=0.5)
.ends
";

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}
impl Dir {
    fn new(name: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-e2e-block-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("own.lib"), LIB).unwrap();
        Dir(d)
    }
    /// `analyze sparam ARGS`: exit code, stdout, stderr.
    fn run(&self, args: &str) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(["analyze", "sparam"])
            .args(args.split_whitespace())
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let t = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
        (o.status.code().unwrap_or(-1), t(&o.stdout), t(&o.stderr))
    }
    fn net(&self, name: &str) -> NPort {
        let b = std::fs::read(self.0.join(name)).unwrap();
        read_with(&b, &ReadOptions::default()).unwrap().net
    }
}

const COIL: &str = "own.lib --part coil --port in --port out --port a,b --pin gnd=0 --pin vcc=5";

/// The command gives the numbers of the same deck written by hand, bit for bit, the row at 0 Hz too, and
/// the file has the names of the ports and the deck, but no folder.
#[test]
fn the_block_is_the_deck_by_hand() {
    let d = Dir::new("hand");
    let (code, out, err) = d.run(&format!(
        "{COIL} --points 20 --from 10k --to 100meg --export c.s3p"
    ));
    assert_eq!(code, 0, "{err}");
    assert!(out.contains("points: 81 from 1e4"), "{out}");
    assert!(
        err.contains("nonlinear parts") && err.contains("vcc = 5 V"),
        "{err}"
    );
    let hand = "* by hand\n.lib own.lib\nX1 i o a b v 0 COIL\nV1 i 0 AC 1 Rser=50\nV2 o 0 Rser=50\n\
                V3 a b Rser=50\nVb v 0 5\n.net V1 V2 V3\n.ac dec 20 10k 100meg\n.end\n";
    std::fs::write(d.0.join("h.net"), hand).unwrap();
    let (code, _, err) = d.run("h.net --export h.s3p");
    assert_eq!(code, 0, "{err}");
    let (c, h) = (d.net("c.s3p"), d.net("h.s3p"));
    assert_eq!((c.f(), c.f()[0], c.f().len()), (h.f(), 0.0, 82));
    let bits = |n: &NPort| -> Vec<(u64, u64)> {
        let all = (0..n.f().len()).flat_map(|k| n.at(k).to_vec());
        all.map(|z: C64| (z.re.to_bits(), z.im.to_bits())).collect()
    };
    assert_eq!(bits(&c), bits(&h));

    let text = std::fs::read_to_string(d.0.join("c.s3p")).unwrap();
    let head: Vec<&str> = text.lines().filter(|l| l.starts_with('!')).collect();
    let head = head.join("\n");
    for words in [".lib \"own.lib\"", "coil", "in", "a_b", ".ac dec 20"] {
        assert!(head.to_lowercase().contains(words), "{words}\n{head}");
    }
    assert!(
        !text.contains(d.0.to_str().unwrap()) && !head.contains("fs-block"),
        "{head}"
    );
    let (code, out, _) = d.run("c.s3p --names");
    assert!(
        code == 0 && ["in", "out", "a_b"].iter().all(|n| out.contains(n)),
        "{out}"
    );
}

/// A resistive block by its closed form; `--param` reaches the value on the `.subckt` line and the one of a `.param`.
#[test]
fn parameters_and_z0() {
    let d = Dir::new("param");
    let base = "own.lib --part PAD --port in --port out --pin gnd=0 --from 1k --to 1meg --points 1 --export p.s2p";
    for (more, r, rs, z) in [
        ("", 30.0, 100.0, 50.0),
        ("--param R=10", 10.0, 100.0, 50.0),
        ("--param rs=1k --z0 75", 30.0, 1000.0, 75.0),
    ] {
        let (code, _, err) = d.run(&format!("{base} {more}"));
        assert_eq!(code, 0, "{err}");
        assert!(!err.contains("NOTICE") && !err.contains("WARNING"), "{err}");
        let n = d.net("p.s2p");
        // T of two series resistors with one across
        let zin = r + 1.0 / (1.0 / rs + 1.0 / (r + z));
        let s11 = (zin - z) / (zin + z);
        let s21 = (1.0 + s11) * (zin - r) / zin * z / (r + z);
        assert_eq!((n.z0(), n.f()[0], n.f().len()), (&[z, z][..], 0.0, 5));
        for k in 0..n.f().len() {
            let s = n.at(k);
            let got = [s[0].re, s[1].re, s[2].re, s[3].re];
            for (g, w) in got.iter().zip([s11, s21, s21, s11]) {
                assert!((g - w).abs() < 1e-9, "{more}: {got:?} {s11} {s21}");
            }
        }
    }
}

/// What does not fit is an error with the names of the block; what the numbers depend on is said.
#[test]
fn messages() {
    let d = Dir::new("msg");
    std::fs::write(d.0.join("x.s2p"), "# HZ S RI R 50\n1 0 0 1 0 1 0 0 0\n").unwrap();
    let pins = "pad has the pins in, out, gnd";
    for (args, says) in [
        ("own.lib --part NO", "has the blocks pad, coil"),
        ("own.lib --port in", "blocks pad, coil"),
        ("own.lib --part PAD --port in --port x", pins),
        ("own.lib --part PAD --port in --port in", pins),
        ("own.lib --part PAD --port in,out --pin in=0", "named twice"),
        ("own.lib --part PAD --port in --pin gnd=0", "at pin out:"),
        ("own.lib --part PAD --pin rest=open", "at least one --port"),
        (
            "own.lib --part PAD --port in --pin rest=open --param q=1",
            "[r, rs]",
        ),
        ("own.lib --part PAD --port in --pin rest=open", "--from"),
        (
            "own.lib --part PAD --port in --pin rest=open --from 1 --to 2 --points 0",
            "--points",
        ),
        (
            "own.lib --part PAD --port in --pin rest=open --z0 50,75",
            "one --z0",
        ),
        ("own.lib --part PAD --pin gnd", "NAME=VALUE"),
        ("x.s2p --part PAD", "not a result"),
        // two words that are nearly the same: each by itself, never both
        (
            "own.lib --part PAD --parts",
            "--part does not go with --parts",
        ),
        (
            "own.lib --parts --port in",
            "--port does not go with --parts",
        ),
    ] {
        let (code, _, err) = d.run(args);
        assert!(code == 2 && err.contains(says), "{args}: {code} {err}");
    }
    let (code, out, _) = d.run("own.lib --part pad");
    assert!(
        code == 0 && out.contains("pins: in, out, gnd") && out.contains("r, rs"),
        "{out}"
    );
    assert!(
        out.contains("--port in --port out --port gnd --from"),
        "{out}"
    );

    let (code, _, err) =
        d.run("own.lib --part PAD --port in --port gnd --pin rest=open --from 1k --to 1meg");
    assert!(
        code == 0 && err.contains("measured against ground"),
        "{err}"
    );
}

/// A library in a folder with a space, the block in a file that the library includes: the same file as
/// from the library itself.
#[test]
fn a_space_in_the_path_and_an_included_block() {
    let d = Dir::new("space");
    let sub = d.0.join("my parts");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("inner one.lib"), LIB).unwrap();
    std::fs::write(
        sub.join("all of it.lib"),
        "* all\n.include \"inner one.lib\"\n",
    )
    .unwrap();
    let pins =
        "--part PAD --port in --port out --pin gnd=0 --from 1k --to 1meg --points 1 --param Rs=70";
    let (code, _, err) = d.run(&format!("own.lib {pins} --export a.s2p"));
    assert_eq!(code, 0, "{err}");
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["analyze", "sparam", "my parts/all of it.lib"])
        .args(pins.split_whitespace())
        .args(["--export", "my parts/b.s2p"])
        .current_dir(&d.0)
        .output_timeout()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let (a, b) = (d.net("a.s2p"), d.net("my parts/b.s2p"));
    assert_eq!((a.f(), a.f().len()), (b.f(), 5));
    assert!((0..5).all(|k| a.at(k) == b.at(k)));
}

/// The points in between are computed and compared: a series resonance at 5 MHz, seen by 50 ohm, at three
/// places relative to the points.
#[test]
fn resonances_between_the_points() {
    let d = Dir::new("between");
    let hiq = |l: &str, c: f64, points: i32| {
        let lib = format!("* own\n.subckt HIQ in gnd\nL1 in m {l} Rser=1m\nC1 m gnd {c}p\n.ends\n");
        std::fs::write(d.0.join("hiq.lib"), lib).unwrap();
        let (code, out, err) = d.run(&format!(
            "hiq.lib --part HIQ --port in --pin gnd=0 --from 1k --to 100meg --points {points}"
        ));
        let count = format!("points: {} ", 5 * points + 1);
        assert!(code == 0 && out.contains(&count), "{err}{out}");
        err
    };
    for (l, c, points, warns) in [
        // quality 63: exact from 100 per decade on
        ("100u", 1.0, 10, true),
        ("100u", 1.0, 20, true),
        ("100u", 1.0, 50, true),
        ("100u", 1.0, 100, false),
        // 630 and 63000: also where no point of the file is near
        ("1m", 0.1, 100, true),
        ("1m", 0.1, 200, true),
        ("100m", 0.001, 100, true),
        // 6
        ("10u", 10.0, 10, false),
        ("10u", 10.0, 100, false),
    ] {
        for place in [10.0, 9.77, 9.55] {
            let err = hiq(l, c * place, points);
            let said = "from port in to port in, read between them, is wrong by";
            let more = format!("try --points {} (now {points} per decade)", 2 * points);
            assert_eq!(
                err.contains(said) && err.contains(&more),
                warns,
                "{l} {c} {points}: {err}"
            );
            assert_eq!(err.matches("WARNING").count(), usize::from(warns), "{err}");
        }
    }
    // wrong in a tenth of one step only
    let err = hiq("100u", 9.898, 100);
    assert!(err.contains("too far apart near 5.0"), "{err}");
    // several ports: which entry; and one point alone
    let (code, _, err) = d.run(&format!("{COIL} --from 10k --to 1g --points 10"));
    assert!(
        code == 0
            && err.contains("too far apart near")
            && err.contains("from port out to port out"),
        "{err}"
    );
    let (code, _, err) = d.run(&format!("{COIL} --from 10k --to 1g"));
    assert!(code == 0 && !err.contains("WARNING"), "{err}");
    let (code, _, err) = d.run(&format!("{COIL} --from 10k --to 10k"));
    assert!(code == 0 && !err.contains("WARNING"), "{err}");
    // the points in between do not say the messages of the block again
    let lib = "* own\n.subckt DOT a k\nR1 a k 1.2.3\n.ends\n";
    std::fs::write(d.0.join("hiq.lib"), lib).unwrap();
    let (code, _, err) = d.run("hiq.lib --part DOT --port a --pin k=0 --from 1k --to 1meg");
    assert!(
        code == 0 && err.matches("1.2.3 read as").count() == 1 && !err.contains("WARNING"),
        "{err}"
    );
}

/// Windings of their own, with ports between their two pins: the deck gets one tie to ground for each part
/// that hangs on nothing, and S is that of the coupled coils.
#[test]
fn isolated_windings() {
    let d = Dir::new("isolated");
    const COILS: &str = "L1 p1 n1 10u Rser=0.2 Rpar=0\nL2 p2 n2 10u Rser=0.2 Rpar=0\n";
    let c = |re, im| C64 { re, im };
    let mul = |a: C64, b: C64| c(a.re * b.re - a.im * b.im, a.re * b.im + a.im * b.re);
    let div = |a: C64, b: C64| {
        let d = b.re * b.re + b.im * b.im;
        c(
            (a.re * b.re + a.im * b.im) / d,
            (a.im * b.re - a.re * b.im) / d,
        )
    };
    // both ends are the same: S11 +- S21 is the reflection of 0.2 + jw L (1 +- k) with C beside it
    let coils = |f: f64, k: f64, cap: f64| {
        let w = std::f64::consts::TAU * f;
        let r = |l: f64| {
            let (z, y) = (c(0.2, w * l), c(0.0, w * cap));
            let zy = mul(z, y);
            let (a, b) = (c(1.0 + zy.re, zy.im), c(z.re / 50.0, z.im / 50.0));
            div(c(b.re - a.re, b.im - a.im), c(b.re + a.re, b.im + a.im))
        };
        let (p, m) = (r(1e-5 * (1.0 + k)), r(1e-5 * (1.0 - k)));
        let s = [
            c((p.re + m.re) / 2.0, (p.im + m.im) / 2.0),
            c((p.re - m.re) / 2.0, (p.im - m.im) / 2.0),
        ];
        [s[0], s[1], s[1], s[0]]
    };
    let make = |pins: &str, parts: &str, args: &str| {
        let lib = format!("* own\n.subckt T {pins}\n{parts}.ends\n");
        std::fs::write(d.0.join("t.lib"), lib).unwrap();
        let (code, _, err) = d.run(&format!(
            "t.lib --part T {args} --from 100k --to 10meg --points 10 --export t.s2p"
        ));
        assert!(code == 0 && !err.contains("WARNING"), "{parts}{err}");
        let text = std::fs::read_to_string(d.0.join("t.s2p")).unwrap();
        let ties: Vec<_> = text.lines().filter(|l| l.contains(" Vt")).collect();
        (d.net("t.s2p"), ties.join("\n"))
    };
    let near = |a: &[C64], b: &[C64], what: &str| {
        for (a, b) in a.iter().zip(b) {
            let e = (a.re - b.re).abs() + (a.im - b.im).abs();
            assert!(e < 1e-12, "{what}: {a:?} {b:?}");
        }
    };
    let ports = "--port p1,n1 --port p2,n2";
    let caps = "Cp1 p1 n1 5p\nCp2 p2 n2 5p\n";
    let third = "L3 p3 n3 40u Rser=1 Rpar=0\nK2 L1 L3 0.9\nK3 L2 L3 0.9\n";
    for (pins, parts, args, k, cap) in [
        ("p1 n1 p2 n2", "K1 L1 L2 0.99\n".to_string(), "", 0.99, 0.0),
        (
            "p1 n1 p2 n2",
            format!("K1 L1 L2 0.99\n{caps}"),
            "",
            0.99,
            5e-12,
        ),
        ("p1 n1 p2 n2", caps.into(), "", 0.0, 5e-12),
        (
            "p1 n1 p2 n2 p3 n3",
            format!("K1 L1 L2 0.99\n{third}"),
            " --pin rest=open",
            0.99,
            0.0,
        ),
    ] {
        let (net, ties) = make(pins, &format!("{COILS}{parts}"), &format!("{ports}{args}"));
        assert_eq!(net.f()[0], 0.0, "{parts}");
        for (i, f) in net.f().iter().enumerate() {
            near(net.at(i), &coils(*f, k, cap), &format!("{parts}{f}"));
        }
        assert_eq!(ties.lines().count(), 2 + args.len().min(1), "{parts}{ties}");
        assert!(ties.contains("Vt1 pin1 0 0") && ties.contains("Vt3 pin3 0 0"));
    }
    // one capacitor from winding to winding: no current can flow in it
    let one = format!("{COILS}K1 L1 L2 0.99\nCx p1 p2 100p\n");
    let (net, ties) = make("p1 n1 p2 n2", &one, ports);
    near(net.at(1), &coils(1e5, 0.99, 0.0), "one");
    assert_eq!(ties.lines().count(), 1, "{ties}");
    // two: the matrix by hand from the four nodes
    let (net, ties) = make("p1 n1 p2 n2", &format!("{one}Cy n1 n2 47p\n"), ports);
    assert_eq!(ties.lines().count(), 1, "{ties}");
    let hand = [
        (
            1,
            c(-0.9338488279114996, 0.2348372441318687),
            c(0.05817988400215222, 0.23234401769110885),
        ),
        (
            21,
            c(0.018734119441903063, 0.16568787168857887),
            c(0.9780600663720007, -0.08583922241100592),
        ),
    ];
    for (i, r, t) in hand {
        near(net.at(i), &[r, t, t, r], "two");
    }
    // tied by its ports: no other tie
    let choke = format!("{COILS}K1 L1 L2 0.99\n");
    let (_, ties) = make(
        "p1 n1 p2 n2",
        &choke,
        "--port p1 --port p2 --pin n1=0 --pin n2=0",
    );
    assert_eq!(ties, "");
    // the voltage of a winding to ground is read: no value for S, so no tie
    let lib = format!("* own\n.subckt T p1 n1 out g\n{COILS}E1 out g p1 g 1\n.ends\n");
    std::fs::write(d.0.join("t.lib"), lib.replace("p2 n2", "out g")).unwrap();
    let (code, _, err) =
        d.run("t.lib --part T --port p1,n1 --port out --pin g=0 --from 1k --to 1meg");
    assert!(
        code != 0 && err.contains("singular") && err.contains("--pin NAME=0"),
        "{err}"
    );
}
