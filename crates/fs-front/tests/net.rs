//! Network-parameter input (`elab/net.rs`): every syntax ends in the same `NetSpec`.
//! LTspice's rules: probes of 17.2.4 (forms, defaults, fatal messages); port elements: Xyce
//! Reference Guide 7.9, 2.1.17 and 2.3.11; RF ports: ngspice manual 47, 4.1.11 and 11.3.8.

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};

use fs_front::{Deck, FrontOptions, Severity, load};
use fs_ir::{Analysis, NetPortKind, NetSpec};

const DUT: &str = "R1 a m 30\nR2 m b 70\nC3 m 0 1n\n";
const AC: &str = ".ac dec 2 1meg 10meg\n";

/// The deck `* t`, `body` from line 2 on, `.end`.
fn deck(body: &str) -> Deck {
    static N: AtomicU32 = AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("fs-front-net-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("d{}.net", N.fetch_add(1, Ordering::Relaxed)));
    std::fs::write(&p, format!("* t\n{body}.end\n")).unwrap();
    let d = load(Path::new(&p), &FrontOptions::default()).unwrap();
    let _ = std::fs::remove_file(&p);
    d
}

/// Key and line of every message that stops the run.
fn stops(d: &Deck) -> Vec<(String, u32)> {
    d.diagnostics
        .iter()
        .filter(|x| x.severity >= Severity::Unsupported)
        .map(|x| (x.key.clone(), x.loc.map_or(0, |l| l.line)))
        .collect()
}

fn notices(d: &Deck, key: &str) -> usize {
    let hit = |x: &&fs_front::Diagnostic| x.severity == Severity::Notice && x.key == key;
    d.diagnostics.iter().filter(hit).count()
}

/// The specs of a deck that has no complaint.
fn specs(body: &str) -> Vec<NetSpec> {
    let d = deck(body);
    assert!(stops(&d).is_empty(), "{body}\n{}", d.render_diagnostics());
    d.circuits[0].nets.clone()
}

fn z0(s: &NetSpec) -> Vec<f64> {
    s.ports.iter().map(|p| p.z0).collect()
}

/// `(plus, minus)` node names of every port.
fn nodes(d: &Deck) -> Vec<(String, String)> {
    let c = &d.circuits[0];
    let name = |u: u32| c.unknowns[u as usize].name.to_string();
    (c.nets.iter().flat_map(|n| &n.ports))
        .map(|p| (name(p.plus), name(p.minus)))
        .collect()
}

#[test]
fn ltspice_forms() {
    let k = |src: &str, card: &str| {
        let s = specs(&format!("{src}\n{DUT}Rl b 0 60\n{card}\n{AC}"));
        assert_eq!(s.len(), 1, "{card}");
        let kinds: Vec<NetPortKind> = s[0].ports.iter().map(|p| p.kind).collect();
        (s[0].source.clone(), z0(&s[0]), kinds)
    };
    use NetPortKind::*;
    let v = "V1 a 0 AC 1 Rser=50";
    let i = "I1 0 a AC 1";
    let one = |n: &str, z: &[f64], kd: &[NetPortKind]| (n.to_string(), z.to_vec(), kd.to_vec());
    assert_eq!(
        k(v, ".net I(Rl) V1"),
        one("v1", &[50.0, 60.0], &[Vsource, Resistor])
    );
    assert_eq!(
        k(v, ".net V(b) V1 Rout=75"),
        one("v1", &[50.0, 75.0], &[Vsource, Nodes])
    );
    assert_eq!(
        k(v, ".net v(b,m) v1 rin=5 rout=7"),
        one("v1", &[5.0, 7.0], &[Vsource, Nodes])
    );
    assert_eq!(
        k(v, ".net I(Rl) V1 Rin = 75 Rout = {2*15}"),
        one("v1", &[75.0, 30.0], &[Vsource, Resistor])
    );
    assert_eq!(
        k(i, ".net V(b) I1 Rin=75 Rout=30"),
        one("i1", &[75.0, 30.0], &[Isource, Nodes])
    );
    assert_eq!(
        k("V1 a 0", ".net V(b) V1"),
        one("v1", &[1.0, 1.0], &[Vsource, Nodes])
    );
    assert_eq!(k(v, ".net V1"), one("v1", &[50.0], &[Vsource]));
    assert_eq!(k(v, ".net V1 Rin=75"), one("v1", &[75.0], &[Vsource]));
}

#[test]
fn port_nodes_and_notices() {
    // the source's own nodes, not the internal node of Rser; a current source feeds its 2nd node
    let d = deck(&format!(
        "V1 a c AC 1 Rser=50\nRc c 0 1\n{DUT}Rl b c 60\n.net I(Rl) V1\n{AC}"
    ));
    let p = |a: &str, b: &str| (a.to_string(), b.to_string());
    assert_eq!(nodes(&d), [p("a", "c"), p("b", "c")]);
    assert_eq!(notices(&d, "lt:net:1ohm"), 0);
    let d = deck(&format!("I1 0 a AC 1\n{DUT}.net V(b) I1\n{AC}"));
    assert_eq!(nodes(&d), [p("a", "0"), p("b", "0")]);
    assert_eq!(notices(&d, "lt:net:1ohm"), 2, "{}", d.render_diagnostics());
    // LTspice ends the port in the effective resistance, and ignores Rout= without an output
    let d = deck(&format!(
        "V1 a 0 Rser=50\n{DUT}Rl 0 b 60 m=2\n.net I(Rl) V1\n{AC}"
    ));
    assert_eq!(z0(&d.circuits[0].nets[0]), [50.0, 30.0]);
    assert_eq!(nodes(&d), [p("a", "0"), p("0", "b")]);
    let d = deck(&format!("V1 a 0 Rser=50\n{DUT}.net V1 Rout=75\n{AC}"));
    assert_eq!(z0(&d.circuits[0].nets[0]), [50.0]);
    assert_eq!(notices(&d, "lt:net:rout-unused"), 1);
    // no .ac: the run goes on without the vectors
    let d = deck(&format!("V1 a 0 1 Rser=50\n{DUT}.net V1\n.op\n"));
    assert!(d.circuits[0].nets.is_empty() && !d.has_errors());
    assert_eq!(notices(&d, "net:no-ac"), 1);
}

#[test]
fn port_list() {
    let v = "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\nV3 m 0 Rser={r}\n.param r=60\n";
    let s = specs(&format!("{v}{DUT}.net V1 V2 V3\n{AC}"));
    assert_eq!(z0(&s[0]), [50.0, 75.0, 60.0]);
    assert!(s[0].ports.iter().all(|p| p.rser.is_some()));
    let s = specs(&format!("{v}{DUT}.net V3 V1 noise=1 stab=1 z0=10\n{AC}"));
    assert_eq!((s[0].source.as_str(), z0(&s[0])), ("v3", vec![10.0, 10.0]));
    assert!(s[0].noise && s[0].stab);
    // several networks, told apart by their first source; one result per step
    let two = format!("{v}{DUT}.net V1 V2\n.net V2 V1\n.step param r list 10 20\n{AC}");
    let d = deck(&two);
    assert!(stops(&d).is_empty(), "{}", d.render_diagnostics());
    assert_eq!(d.circuits.len(), 2);
    assert!(d.circuits.iter().all(|c| c.nets.len() == 2));
}

/// The same 2-port network, written in every form, gives the same matrix: same instances and
/// unknowns up to the element names, same ports.
#[test]
fn forms_agree() {
    let forms = [
        format!("V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n{DUT}.net V1 V2\n{AC}"),
        format!("P1 a 0 port=1 AC 1\nP2 b 0 port = 2 z0 = 75\n{DUT}.lin\n{AC}"),
        format!("V1 a 0 AC 1 portnum 1\nV2 b 0 portnum 2 z0 75\n{DUT}.sp dec 2 1meg 10meg\n"),
    ];
    let shape = |t: &String| {
        let d = deck(t);
        assert!(stops(&d).is_empty(), "{t}\n{}", d.render_diagnostics());
        let c = &d.circuits[0];
        let insts: Vec<_> = (c.instances.iter())
            .map(|i| {
                (
                    i.kind,
                    i.terminals.clone(),
                    i.branch,
                    i.source.clone(),
                    i.params.clone(),
                )
            })
            .collect();
        let ports: Vec<_> = (c.nets[0].ports.iter())
            .map(|p| (p.kind, p.plus, p.minus, p.elem, p.rser, p.z0.to_bits()))
            .collect();
        (insts, ports, c.analyses.clone())
    };
    let first = shape(&forms[0]);
    for f in &forms[1..] {
        assert_eq!(shape(f), first, "{f}");
    }
}

#[test]
fn port_elements() {
    // order of the numbers, not of the lines; bias and transient specification stay
    let s = "P7 b 0 port=2 SIN 0 1 1e5\nP8 a 0 DC 3 port=1 z0={2*20}\n";
    let d = deck(&format!("{s}{DUT}.lin sparcalc=1\n{AC}"));
    let c = &d.circuits[0];
    assert!(stops(&d).is_empty(), "{}", d.render_diagnostics());
    assert_eq!(
        (c.nets[0].source.as_str(), z0(&c.nets[0])),
        ("p8", vec![40.0, 50.0])
    );
    let src = |n: &str| {
        c.instances
            .iter()
            .find(|i| i.name == n)
            .unwrap()
            .source
            .clone()
            .unwrap()
    };
    assert!(src("p7").wave.is_some());
    assert_eq!(src("p8").dc, Some(3.0));
    // a source with z0 in every other analysis: nothing to compute, nothing to decline
    for card in [
        ".op\n",
        ".tran 1u\n",
        ".lin sparcalc=0\n.ac dec 2 1 10\n",
        ".ac dec 2 1 10\n",
    ] {
        assert!(specs(&format!("{s}{DUT}{card}")).is_empty(), "{card}");
    }
    // file options are named, never followed
    let d = deck(&format!(
        "{s}{DUT}.lin FORMAT=touchstone DATAFORMAT=MA FILE=foo\n{AC}"
    ));
    assert!(stops(&d).is_empty());
    assert_eq!(notices(&d, "net:lin:file"), 1);
    // a P line without port= is not ours
    let d = deck(&format!("P1 a b 0 c d 0 LINE\n{DUT}{AC}"));
    assert_eq!(stops(&d), [("lt:elem:P".to_string(), 2)]);
}

#[test]
fn rf_ports() {
    let v = "V1 a 0 dc 0 ac 1 portnum 1 z0 100\nV2 b 0 pwl(0 0 1 1) portnum 2\n";
    let s = specs(&format!("{v}{DUT}.sp lin 10 1k 2k 1\n"));
    assert_eq!((z0(&s[0]), s[0].noise), (vec![100.0, 50.0], true));
    let d = deck(&format!("{v}{DUT}.sp oct 3 1 8 0\n"));
    assert!(matches!(
        d.circuits[0].analyses[..],
        [Analysis::Ac { points: 3.0, .. }]
    ));
    assert!(!d.circuits[0].nets[0].noise);
    assert!(specs(&format!("{v}{DUT}.op\n")).is_empty());
}

/// Every refused deck: key and line (line 1 is the title).
#[test]
fn errors_name_the_line() {
    let v = "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=50\n";
    let net = |card: &str| format!("{v}{DUT}{card}\n{AC}");
    let p = |a: &str, b: &str, card: &str| format!("{a}\n{b}\n{DUT}{card}\n{AC}");
    let (p1, p2) = ("P1 a 0 port=1", "P2 b 0 port=2");
    let (n1, n2) = ("V1 a 0 portnum 1", "V2 b 0 portnum 2");
    let rows: Vec<(String, &str, u32)> = vec![
        (net(".net"), "syntax:net", 7),
        (net(".net I(R1)"), "syntax:net", 7),
        (net(".net V(b) V1 V2"), "syntax:net", 7),
        (net(".net V(b) V1 foo=1"), "syntax:net", 7),
        (net(".net V(b) V1 z0=50"), "syntax:net", 7),
        (net(".net V1 V2 Rin=50"), "syntax:net", 7),
        (net(".net P(b) V1"), "syntax:net", 7),
        (net(".net V1 V1"), "net:source:twice", 7),
        (net(".net V1 V9"), "net:source:unknown", 7),
        (net(".net V(b) R1"), "net:source:unknown", 7),
        (net(".net V(b) x1:V1"), "net:source", 7),
        (net(".net V(nope) V1"), "net:node", 7),
        (net(".net V(b,b) V1"), "net:node", 7),
        (net(".net I(C3) V1"), "lt:net:output", 7),
        (net(".net I(V2) V1"), "lt:net:output", 7),
        (net(".net V1 V2 z0=0"), "net:z0", 7),
        (net(".net V1 V2 z0=-50"), "net:z0", 7),
        (net(".net V1 V2 z0=50,10"), "net:z0:complex", 7),
        (net(".net V1 noise=1"), "net:two-port", 7),
        (net(".net V1 V2 noise=2"), "net:flag", 7),
        (net(".net V1\n.net V1 V2"), "lt:net:duplicate", 8),
        (net("V3 m 0\n.net V1 V3"), "net:z0:missing", 8),
        (net("I3 0 m\n.net V1 I3 z0=50"), "net:source:current", 8),
        (
            net("Rx b 0 50 tc=0.01\n.net I(Rx) V1"),
            "net:z0:resistor",
            8,
        ),
        (p(p1, "P2 b 0 port=1", ".lin"), "net:port:number", 3),
        (p(p1, "P2 b 0 port=3", ".lin"), "net:port:number", 3),
        (p(p1, "P2 b 0 port=1.5", ".lin"), "net:port:number", 3),
        (p(p1, "P2 b 0 port=2 z0=0", ".lin"), "net:z0", 3),
        (p(p1, "P2 b 0 port=2 rdc=1", ".lin"), "syntax:elem:P", 3),
        (p(p1, "P2 b 0 port=2 port=2", ".lin"), "syntax:elem:P", 3),
        (p(p1, p2, ".lin LINTYPE=H"), "syntax:lin", 7),
        (p(p1, p2, ".lin other=1"), "net:lin:other", 7),
        (p("", "", ".lin"), "net:ports", 7),
        (p(p1, p2, ".net P1 P2"), "net:mixed", 2),
        (p(p1, n2, ".lin"), "net:mixed", 3),
        (p(n1, "V2 b 0 portnum 2 Rser=50", ""), "syntax:elem:V", 3),
        (p(n1, "V2 b 0 portnum", ""), "syntax:elem:V", 3),
        (format!("{n1}\n{DUT}.sp dec 2 1 10 1\n"), "net:two-port", 6),
        (format!("{n1}\n{n2}\n{DUT}.sp dec 2 1\n"), "syntax:sp", 7),
        (
            format!(".subckt s x\nP1 x 0 port=1\n.ends\nX1 a s\n{DUT}.lin\n{AC}"),
            "net:port:subckt",
            3,
        ),
    ];
    for (body, key, line) in &rows {
        let got = stops(&deck(body));
        let want = (key.to_string(), *line);
        assert!(got.contains(&want), "{body}\nwant {want:?}, got {got:?}");
    }
}

#[test]
fn port_count_limit() {
    let net = |n: usize| {
        let (mut b, mut card) = (String::new(), ".net".to_string());
        for i in 1..=n {
            b += &format!("V{i} n{i} 0 Rser=50\nR{i} n{i} 0 1\n");
            card += &format!(" V{i}");
        }
        deck(&format!("{b}{card}\n{AC}"))
    };
    // Only the names of the currents set a limit
    let d = net(101);
    assert!(stops(&d).is_empty());
    assert_eq!(d.circuits[0].nets[0].ports.len(), 101);
    let most = fs_ir::MOST_CURRENTS;
    let line = 2 * (most + 1) as u32 + 2;
    assert_eq!(stops(&net(most + 1)), [("net:ports".to_string(), line)]);
}

/// Damaged port decks never panic, and never lose the request: a deck with a network-parameter
/// card ends in a spec, a message that stops the run, or the "no .ac" notice.
#[test]
fn damaged_decks() {
    let seeds = [
        "V1 a 0 AC 1 Rser=50\nI2 b 0\nRl b 0 60\n.net I(Rl) V1 Rin=75 Rout={2*r}\n.param r=5\n",
        "V1 a 0 AC 1 Rser=50\nV2 b 0 Rser=75\n.net V1 V2 z0=50 noise=1 stab=0\n",
        "P1 a 0 DC 1 port=1 AC 1 0\nP2 b 0 port = 2 z0=75 SIN(0 1 1k)\n.lin FORMAT=TOUCHSTONE\n",
        "V1 a 0 dc 0 ac 1 portnum 1 z0 50\nV2 b 0 portnum 2\n.sp dec 2 1meg 10meg 1\n",
    ];
    let words = [
        "",
        "=",
        "(",
        ")",
        "{",
        "}",
        "'",
        ",",
        "0",
        "-1",
        "1e999",
        "nan",
        "port=",
        "port=1",
        "portnum",
        "z0",
        "z0=",
        "z0=50,1",
        "V1",
        "I(V1)",
        "V(,)",
        "V()",
        ".net",
        ".lin",
        ".sp",
        "rser=0",
        "\u{e9}",
        "99999999999",
    ];
    let mut x = 1u64;
    let mut rnd = |n: usize| {
        x = x
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (x >> 33) as usize % n
    };
    for round in 0..1500 {
        let seed = seeds[round % seeds.len()];
        let ac = if seed.contains(".sp") { "" } else { AC };
        let mut lines: Vec<Vec<&str>> = seed.lines().map(|l| l.split(' ').collect()).collect();
        for _ in 0..1 + rnd(3) {
            let l = rnd(lines.len());
            let k = rnd(lines[l].len());
            match rnd(3) {
                0 => lines[l][k] = words[rnd(words.len())],
                1 => lines[l].insert(k, words[rnd(words.len())]),
                _ => {
                    let m = rnd(lines.len());
                    let w = lines[m][rnd(lines[m].len())];
                    lines[l][k] = w;
                }
            }
        }
        let text: Vec<String> = lines.iter().map(|l| l.join(" ")).collect();
        let body = format!("{}\n{DUT}{ac}", text.join("\n"));
        let d = deck(&body);
        let asked = text.iter().any(|l| {
            let w = l.split_whitespace().next().unwrap_or("");
            [".net", ".sp"].contains(&w)
        });
        let answered = d.has_errors()
            || d.circuits.iter().any(|c| !c.nets.is_empty())
            || notices(&d, "net:no-ac") > 0;
        assert!(!asked || answered, "{body}\n{}", d.render_diagnostics());
    }
}
