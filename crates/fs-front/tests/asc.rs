//! LTspice schematics (fs-front `asc`): the netlist of small sheets drawn for these tests. The
//! expected lines follow the rules found by comparing 7597 public sheets with the netlists
//! LTspice wrote for them.

use fs_front::asc::{Netlist, Page, Shelf, is_sheet, netlist};
use fs_front::{FrontOptions, Severity};
use std::path::PathBuf;

/// Symbols and sheets by name.
struct Files(Vec<(&'static str, String)>);

impl Files {
    fn get(&self, name: &str) -> Option<Page> {
        let (n, text) = self.0.iter().find(|(n, _)| n.eq_ignore_ascii_case(name))?;
        Some(Page {
            path: n.to_string(),
            text: text.clone(),
        })
    }
}

impl Shelf for Files {
    fn symbol(&mut self, name: &str, _: &str) -> Option<Page> {
        self.get(&format!("{name}.asy"))
    }
    fn sheet(&mut self, name: &str, _: &str, _: &str) -> Option<Page> {
        self.get(&format!("{name}.asc"))
    }
    fn searched(&self) -> String {
        "nowhere".into()
    }
}

/// A symbol with pins (x, y, order).
fn asy(attrs: &str, pins: &[(i32, i32, u32)]) -> String {
    let mut s = String::from("Version 4\nSymbolType CELL\n");
    for a in attrs.split(';').filter(|a| !a.is_empty()) {
        s += &format!("SYMATTR {a}\n");
    }
    for (x, y, n) in pins {
        s += &format!("PIN {x} {y} NONE 0\nPINATTR PinName p{n}\nPINATTR SpiceOrder {n}\n");
    }
    s
}

fn sheet_with(body: &str, files: Vec<(&'static str, String)>) -> Netlist {
    let page = Page {
        path: "top.asc".into(),
        text: format!("Version 4\nSHEET 1 880 680\n{body}"),
    };
    assert!(is_sheet(&page.text));
    netlist(&page, "* top", &mut Files(files))
}

fn lines(n: &Netlist) -> Vec<&str> {
    for m in &n.messages {
        assert!(m.severity < Severity::Warning, "{}: {}", m.line, m.text);
    }
    assert_eq!(n.text.lines().count(), n.lines.len());
    let l: Vec<&str> = n.text.lines().collect();
    assert_eq!(l[0], "* top");
    assert_eq!(l[l.len() - 2..], [".backanno", ".end"]);
    l[1..l.len() - 2].to_vec()
}

/// A resistor (built-in pins (16,16) and (16,96)) named `name` with its first pin at (x, y).
fn r(name: &str, x: i32, y: i32) -> String {
    part("res", name, x - 16, y - 16, "R0", "1k")
}

fn part(sym: &str, name: &str, x: i32, y: i32, turn: &str, value: &str) -> String {
    format!("SYMBOL {sym} {x} {y} {turn}\nSYMATTR InstName {name}\nSYMATTR Value {value}\n")
}

/// Errors and refusals.
fn refusals(n: &Netlist) -> Vec<(&str, u32)> {
    (n.messages.iter())
        .filter(|m| m.severity >= Severity::Unsupported)
        .map(|m| (m.key, m.line))
        .collect()
}

#[test]
fn nets_are_numbered_by_the_place_of_their_wires() {
    // the wires stand in the file against their order on the sheet
    let body =
        "WIRE 200 300 100 300\nWIRE 200 100 100 100\nWIRE 200 200 100 200\nFLAG 200 200 mid\n"
            .to_string()
            + &r("R1", 100, 100)
            + &r("R2", 100, 200)
            + &r("R3", 100, 300)
            + "FLAG 100 180 0\nFLAG 100 280 0\nFLAG 100 380 0\n";
    assert_eq!(
        lines(&sheet_with(&body, vec![])),
        ["R1 N001 0 1k", "R2 mid 0 1k", "R3 N002 0 1k"]
    );
}

#[test]
fn every_turn_puts_the_pins_where_ltspice_puts_them() {
    // pins of `t` at (10,20) and (30,70): a marker resistor stands on each turned pin
    for (turn, a, b) in [
        ("R0", (10, 20), (30, 70)),
        ("R90", (-20, 10), (-70, 30)),
        ("R180", (-10, -20), (-30, -70)),
        ("R270", (20, -10), (70, -30)),
        ("M0", (-10, 20), (-30, 70)),
        ("M90", (20, 10), (70, 30)),
        ("M180", (10, -20), (30, -70)),
        ("M270", (-20, -10), (-70, -30)),
    ] {
        let t = asy("Prefix R", &[(10, 20, 1), (30, 70, 2)]);
        let body = part("t", "R1", 1000, 1000, turn, "5")
            + &format!("FLAG {} {} one\n", 1000 + a.0, 1000 + a.1)
            + &format!("FLAG {} {} two\n", 1000 + b.0, 1000 + b.1);
        let n = sheet_with(&body, vec![("t.asy", t)]);
        assert_eq!(lines(&n), ["R1 one two 5"], "{turn}");
    }
}

#[test]
fn wires_join_at_ends_and_pins_but_not_where_they_cross() {
    let body = "WIRE 400 0 0 0\nWIRE 200 100 200 -100\nFLAG 0 0 h\nFLAG 200 -100 v\n".to_string()
        + &r("R1", 100, 0) // in the middle of the first wire
        + &r("R2", 200, 100)
        + "FLAG 100 80 0\nFLAG 200 180 0\n";
    assert_eq!(
        lines(&sheet_with(&body, vec![])),
        ["R1 h 0 1k", "R2 v 0 1k"]
    );
}

#[test]
fn the_lowest_label_names_the_net_and_zero_wins() {
    let body = "WIRE 0 100 0 0\nFLAG 0 0 in\nFLAG 0 100 out\nWIRE 200 100 200 0\nFLAG 200 0 0\n\
                FLAG 200 100 gnd\n"
        .to_string()
        + &r("R1", 0, 100)
        + "FLAG 0 180 GND\n" // the same label elsewhere, in other letters
        + &r("R2", 400, 0)
        + "FLAG 400 0 IN\nFLAG 400 80 0\n";
    assert_eq!(
        lines(&sheet_with(&body, vec![])),
        ["R1 out 0 1k", "R2 out 0 1k"]
    );
}

#[test]
fn pins_without_wires_get_names_of_their_own() {
    let x = asy(
        "Prefix X;Value chip;SpiceModel chip.lib;Value2 chip a=1",
        &[(0, 0, 1), (100, 0, 3), (200, 0, 4)],
    );
    let body = part("x", "U1", 0, 0, "R0", "chip") + &r("R1", 100, 0) + "FLAG 100 80 0\n";
    let n = sheet_with(&body, vec![("x.asy", x)]);
    assert_eq!(
        lines(&n),
        [
            "XU1 NC_01 MP_02 P001 NC_03 chip a=1",
            "R1 P001 0 1k",
            ".lib chip.lib"
        ]
    );
    // a chip with open pins is ordinary, a resistor is not
    let n = sheet_with(&r("R1", 0, 0), vec![]);
    let m: Vec<_> = n
        .messages
        .iter()
        .map(|m| (m.severity, m.key, m.line))
        .collect();
    assert!(m.contains(&(Severity::Warning, "asc:pin:open", 3)), "{m:?}");
}

#[test]
fn jumpers_and_zero_ohm_resistors_join_their_nets() {
    let zero = |n: &str, x: i32| part("res", n, x - 16, -16, "R0", "0");
    let mut body = String::new();
    // R1 .. R3 hang on pin 2 of a zero ohm resistor: a label wins over a number, else pin 2 does
    for (i, x) in [0, 200, 400].into_iter().enumerate() {
        body += &format!("WIRE {} 0 {x} 0\nWIRE {x} 160 {x} 80\n", x + 48);
        body += &zero(&format!("RZ{i}"), x);
        body += &r(&format!("RA{i}"), x + 48, 0);
        body += &r(&format!("RB{i}"), x, 160);
        body += &format!("FLAG {} 80 0\nFLAG {x} 240 0\n", x + 48);
    }
    body += "FLAG 200 0 a\nFLAG 400 0 b\nFLAG 400 80 c\n";
    assert_eq!(
        lines(&sheet_with(&body, vec![])),
        [
            "RA0 N002 0 1k",
            "RB0 N002 0 1k",
            "RA1 a 0 1k",
            "RB1 a 0 1k",
            "RA2 c 0 1k",
            "RB2 c 0 1k"
        ]
    );
}

#[test]
fn cards_are_written_as_ltspice_does() {
    let q = asy("Prefix QN;Value NPN", &[(0, 0, 1), (0, 10, 2), (0, 20, 3)]);
    let m = asy("Prefix MN;Value NMOS", &[(0, 0, 1), (0, 10, 2), (0, 20, 3)]);
    let a = asy(
        "Prefix A;SpiceModel BUF",
        &[(0, 0, 1), (0, 10, 7), (0, 20, 8)],
    );
    let y = |n: i32| format!("FLAG {n} 0 a{n}\nFLAG {n} 10 b{n}\nFLAG {n} 20 c{n}\n");
    let body = (1..=3).map(|i| y(100 * i)).collect::<String>()
        + "SYMBOL q 100 0 R0\nSYMATTR InstName T1\nSYMATTR Prefix \"\"\n"
        + "SYMBOL m 200 0 R0\nSYMATTR InstName M1\n"
        + "SYMBOL a 300 0 R0\nSYMATTR InstName A1\nSYMATTR Value2 td=1n\n"
        + "SYMBOL res 984 -16 R0\nSYMATTR InstName C1[2:3]\nSYMATTR Prefix C\n\
           SYMATTR Value 10u\nSYMATTR SpiceLine Rser=1m\nSYMATTR SpiceLine2 \"\"\n"
        + "FLAG 1000 0 x\nFLAG 1000 80 0\n"
        + "TEXT 0 0 Left 2 !.param a=1\\n.wave \"c:\\\\new\" 8 1k V(x)\n\
           TEXT 0 0 Left 2 ;one\\ntwo\n";
    let n = sheet_with(&body, vec![("q.asy", q), ("m.asy", m), ("a.asy", a)]);
    assert_eq!(
        lines(&n),
        [
            "Q\u{a7}T1 a100 b100 c100 0 NPN",
            "M1 a200 b200 c200 c200 NMOS",
            "A1 a300 0 0 0 0 0 b300 c300 BUF td=1n",
            "C1[2] x 0 10\u{b5} Rser=1m",
            "C1[3] x 0 10\u{b5} Rser=1m",
            ".model NPN NPN",
            ".model PNP PNP",
            ".lib standard.bjt",
            ".model NMOS NMOS",
            ".model PMOS PMOS",
            ".lib standard.mos",
            ".param a=1",
            ".wave \"c:\\new\" 8 1k V(x)",
            "* one\\ntwo",
        ]
    );
}

#[test]
fn libraries_are_named_once_and_in_the_order_of_their_numbers() {
    let x = |lib: &str| asy(&format!("Prefix X;Value v;ModelFile {lib}"), &[(0, 0, 1)]);
    let body: String = (0..4)
        .map(|i| {
            format!(
                "SYMBOL x{i} {} 0 R0\nSYMATTR InstName U{i}\nFLAG {} 0 n\n",
                50 * i,
                50 * i
            )
        })
        .collect();
    let files = vec![
        ("x0.asy", x("part10.lib")),
        ("x1.asy", x("part9.lib")),
        ("x2.asy", x("PART9.lib")),
        ("x3.asy", x("a b.sub")),
    ];
    assert_eq!(
        lines(&sheet_with(&body, files))[4..],
        [".lib \"a b.sub\"", ".lib part9.lib", ".lib part10.lib"]
    );
}

#[test]
fn what_is_not_understood_is_refused_with_its_line() {
    for (body, key) in [
        (
            "SYMBOL nosuch 0 0 R0\nSYMATTR InstName U1\n",
            "asc:symbol:missing",
        ),
        ("WIBBLE 1 2\n", "asc:keyword"),
        ("WIRE 0 0 16\n", "asc:syntax"),
        ("SYMBOL res 0 0 R45\n", "asc:syntax"),
        ("TEXT 0 0 Left\n", "asc:syntax"),
    ] {
        assert_eq!(refusals(&sheet_with(body, vec![])), [(key, 3)], "{body}");
    }
    // a label that would join the node of a pin the symbol does not have
    let body = "FLAG 0 0 a\nFLAG 0 80 mp_01\nSYMBOL gap 0 0 R0\nSYMATTR InstName U1\n";
    let gap = asy("Prefix X", &[(0, 0, 1), (0, 80, 3)]);
    let n = sheet_with(body, vec![("gap.asy", gap)]);
    assert_eq!(refusals(&n), [("asc:label", 4)], "{}", n.text);
    let odd = "SYMBOL res 0 0 R0\nSYMATTR InstName R1\nSYMATTR Value 1\nSYMATTR Colour red\n";
    let n = sheet_with(odd, vec![]);
    assert!(
        n.messages
            .iter()
            .any(|m| m.key == "asc:attribute" && m.line == 6)
    );
}

/// Sheets drawn for this and the netlists LTspice XVII (17.0.36, Windows, `-netlist`) wrote for them,
/// without their first line and the folder of `standard.*`; LTspice 26.1.1 agrees but for the
/// way it writes `XX1`. The folder lt26 has ten more, written by LTspice 26.2.1. Blocks, buses, labels like `N002`, jumpers, joints, texts.
#[test]
fn ltspice_writes_the_same_netlists() {
    let dir = fs_spec::manifest_dir!().join("../../tests/fixtures/ltspice/asc");
    if !fs_spec::test_input(&dir.join("h01_block.asc")) {
        return;
    }
    let o = FrontOptions {
        lib_dirs: vec![dir.join("lib")],
        ..Default::default()
    };
    // LTspice stops too (h11, n04, t8), its netlist cannot run (h06) or is not there (x02)
    let refused = [
        (
            "t8",
            "asc:block:pin",
            "pin G is joined to ground; not supported beside other grounds",
        ),
        (
            "h06_order",
            "asc:symbol",
            "SpiceOrder numbers of symbol blk6 have a gap",
        ),
        (
            "h11_nolabel",
            "asc:block:pin",
            "no label EXTRA for the pin EXTRA",
        ),
        ("n04_samename", "asc:name", "two parts R1"),
        (
            "x02_libs",
            "asc:symbol",
            "SpiceOrder numbers of symbol odd have a gap",
        ),
    ];
    let mut same = 0;
    // the sheets of blocks are named blk1 and m1
    let mut names: Vec<PathBuf> = [dir.clone(), dir.join("lt26")]
        .iter()
        .flat_map(|d| std::fs::read_dir(d).unwrap().map(|f| f.unwrap().path()))
        .filter(|p| p.extension().is_some_and(|e| e == "asc"))
        .filter(|p| {
            !p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(['m', 'b'])
                || p.with_extension("net").exists()
        })
        .collect();
    names.sort();
    for p in &names {
        let stem = p.file_stem().unwrap().to_str().unwrap();
        let s = fs_front::schematic(p, &o).unwrap().unwrap();
        if let Some((_, key, text)) = refused.iter().find(|r| r.0 == stem) {
            let bad: Vec<_> = (s.messages.iter())
                .filter(|m| m.severity >= Severity::Unsupported)
                .collect();
            assert!(s.netlist.is_none() && !bad.is_empty(), "{stem}: {bad:?}");
            assert!(
                bad[0].key == *key && bad[0].message.contains(text),
                "{bad:?}"
            );
            continue;
        }
        let ours = s
            .netlist
            .unwrap_or_else(|| panic!("{stem}: {:?}", s.messages));
        let lt = std::fs::read_to_string(p.with_extension("net")).unwrap();
        let ours: Vec<&str> = ours.lines().skip(1).map(str::trim_end).collect();
        let lt: Vec<&str> = lt.lines().map(str::trim_end).collect();
        assert_eq!(ours, lt, "{stem}");
        same += 1;
    }
    assert_eq!((same, names.len()), (31, 36));

    // a value for a block that its sheet uses without a `.param` of its own is no slip
    let deck = fs_front::load(&dir.join("h02_param.asc"), &o).unwrap();
    let m = deck.render_diagnostics();
    assert!(!deck.has_errors() && !m.contains("has no parameter"), "{m}");
}

#[test]
fn what_the_results_do_not_show_of_blocks_and_buses_is_refused() {
    let inner = |more: &str| {
        format!("Version 4\nSHEET 1 1 1\nFLAG 0 0 p1\nWIRE 0 80 0 0\n{more}") + &r("R1", 0, 80)
    };
    let top = "FLAG 0 0 a\nSYMBOL blk 0 0 R0\nSYMATTR InstName 1\n";
    let with = |body: &str, sym: &str, more: &str| {
        let blk = asy(sym, &[(0, 0, 1)]);
        sheet_with(body, vec![("blk.asy", blk), ("blk.asc", inner(more))])
    };
    let gnd = "FLAG 0 160 0\n";
    assert_eq!(
        lines(&with(top, "", gnd)),
        [
            "X1 a blk",
            "",
            "* block symbol definitions",
            ".subckt blk p1",
            "R1 p1 0 1k",
            ".ends blk",
            ""
        ]
    );
    let label = |l: &str| {
        sheet_with(
            &(r("R1", 0, 0) + &format!("FLAG 0 0 {l}\nFLAG 0 80 0\n")),
            vec![],
        )
    };
    for (n, key) in [
        (with(top, "SpiceModel m", gnd), "asc:block"),
        (
            with(top, "", &format!("{gnd}TEXT 0 0 Left 2 !.probe\n")),
            "asc:block",
        ),
        (
            with(top, "", &format!("{gnd}FLAG 16 0 0\nWIRE 16 0 0 0\n")),
            "asc:block:pin",
        ),
        (
            with(top, "", "SYMBOL blk 9 9 R0\nSYMATTR InstName 2\n"),
            "asc:block:recursive",
        ),
        (
            sheet_with(top, vec![("blk.asy", asy("", &[(0, 0, 1)]))]),
            "asc:block:missing",
        ),
        (label("a[0:1],b"), "asc:bus"),
        (label("nc_01"), "asc:label"),
        (label("NC_a"), "asc:label"),
        (label("NC_01\nFLAG 0 0 b"), "asc:label"),
    ] {
        let m = refusals(&n);
        assert!(
            !m.is_empty() && m.iter().all(|m| m.0 == key),
            "{key}: {m:?}"
        );
    }
    // what LTspice leaves out or open is said
    let said = |n: &Netlist, text: &str| {
        let m = n.messages.iter().find(|m| m.text.contains(text));
        assert!(n.messages.iter().all(|m| m.severity <= Severity::Warning));
        assert!(
            m.is_some_and(|m| m.severity == Severity::Warning),
            "{text}: {:?}",
            n.text
        );
    };
    let more = format!("{gnd}TEXT 0 0 Left 2 !.options reltol=1u\\n+ abstol=1p\\n.param a=1\n");
    let n = with(&(top.to_string() + "SYMATTR SpiceModel m\n"), "", &more);
    assert!(
        n.text.contains("R1 p1 0 1k\n.param a=1\n.ends blk"),
        "{}",
        n.text
    );
    said(&n, ".options on the sheet of a block has no effect");
    said(&n, "SpiceModel has no effect on a block");
    said(&label("a[0:1]"), "1 of 2 wires of a bus are used");
    said(&label("NC_05"), "every pin on it stays open");
    let three = r("R[0:2]", 0, 0) + "FLAG 0 0 a,b\nFLAG 0 80 0\n";
    said(&sheet_with(&three, vec![]), "3 parts on a bus of 2 wires");
    said(
        &sheet_with("WIRE 116 0 100 0\nBUSTAP 100 0 84 0\n", vec![]),
        "not joined to the bus",
    );
}

/// A basic part whose value is missing on the sheet does not run with some value.
#[test]
fn a_built_in_part_without_a_value_is_an_error() {
    let basics = [
        "res",
        "cap",
        "ind",
        "voltage",
        "misc/signal",
        "current",
        "bv",
        "bi",
        "tline",
    ];
    for b in basics {
        let body = format!("SYMBOL {b} 0 0 R0\nSYMATTR InstName U1\nTEXT 0 0 Left 2 !.op\n");
        let d = Dir::new(
            "value",
            &[(
                "a.asc",
                format!("Version 4\nSHEET 1 1 1\n{body}").as_bytes(),
            )],
        );
        let deck = fs_front::load(&d.0.join("a.asc"), &FrontOptions::default()).unwrap();
        let m = deck.render_diagnostics();
        assert!(
            deck.has_errors() && m.contains("U1 has no value"),
            "{b}: {m}"
        );
    }
}

/// The substrate node, which LTspice writes in brackets, is an ordinary node (LTspice 17.2.4 on
/// `Q1 c b 0 [s] NX`: the same currents as with `s`, and no node `[s]`).
#[test]
fn a_transistor_with_a_substrate_pin() {
    let body = "SYMBOL npn4 0 0 R0\nSYMATTR InstName Q1\nFLAG 64 0 c\nFLAG 0 48 b\nFLAG 64 96 0\n\
        FLAG 64 48 s\nTEXT 0 0 Left 2 !V1 c 0 5\\nV2 b 0 0.7\\nV3 s 0 -3\\n.op\n";
    let ours = sheet_with(body, vec![])
        .text
        .replace(".lib standard.bjt\n", "");
    assert!(ours.contains("\nQ1 c b 0 [s] NPN\n"), "{ours}");
    let d = Dir::new(
        "substrate",
        &[
            ("a.net", ours.as_bytes()),
            ("b.net", ours.replace("[s]", "s").as_bytes()),
        ],
    );
    let circuit = |f: &str| {
        let deck = fs_front::load(&d.0.join(f), &FrontOptions::default()).unwrap();
        assert!(!deck.has_errors(), "{}", deck.render_diagnostics());
        format!(
            "{:?} {:?}",
            deck.circuits[0].unknowns, deck.circuits[0].instances
        )
    };
    assert_eq!(circuit("a.net"), circuit("b.net"));
}

/// LTspice 26 writes `X§U1` for a block and appends its pin names as a comment.
#[test]
fn a_block_line_of_ltspice_26_is_read() {
    let net = |more: &str| {
        format!(
            "* t\nV1 a 0 1\nX§X1 a b blk{more}\nX§U2 b 0 blk params: r=2k q=1{more}\n\n\
             .subckt blk IN OUT\nR1 IN OUT {{r}}\n.param r=1k\n.ends blk\n.op\n.end\n"
        )
    };
    let latin = |t: String| t.chars().map(|c| c as u8).collect::<Vec<u8>>();
    let wide = |t: String| (t.encode_utf16().flat_map(u16::to_le_bytes)).collect::<Vec<u8>>();
    let note = " ;§pnba IN)OUT";
    let files = [
        latin(net("")),
        latin(net(note)),
        net(note).into_bytes(),
        wide(net(note)),
    ];
    let circuit = |b: &Vec<u8>| {
        let d = Dir::new("lt26", &[("a.net", b)]);
        let deck = fs_front::load(&d.0.join("a.net"), &FrontOptions::default()).unwrap();
        assert!(!deck.has_errors(), "{}", deck.render_diagnostics());
        assert_eq!(deck.circuits[0].instances.len(), 3);
        format!(
            "{:?} {:?}",
            deck.circuits[0].unknowns, deck.circuits[0].instances
        )
    };
    for f in &files[1..] {
        assert_eq!(circuit(f), circuit(&files[0]));
    }
}

/// The name of a block's file may have a space; the netlist has one word for it.
#[test]
fn a_block_whose_file_name_is_not_one_word() {
    let blk = asy("", &[(0, 0, 1), (0, 80, 2)]);
    let inner = String::from("Version 4\nSHEET 1 1 1\nFLAG 0 0 p1\nFLAG 0 80 p2\n");
    let mut bad = Vec::new();
    for name in [
        "my divider",
        "div (2)",
        "div(2)",
        "a,b",
        "a-b+c",
        "a=b",
        "a'b",
        "a;b",
    ] {
        // beside it a block that has the name with `_`
        let sheet = format!(
            "Version 4\nSHEET 1 1 1\nFLAG 0 0 a\nFLAG 0 80 0\nSYMBOL {name} 0 0 R0\n\
             SYMATTR InstName U1\nSYMBOL my_divider 0 0 R0\nSYMATTR InstName U2\n\
             TEXT 0 0 Left 2 !V1 a 0 1\\n.op\n"
        );
        let d = Dir::new(
            "words",
            &[
                ("a.asc", sheet.as_bytes()),
                (&format!("{name}.asy"), blk.as_bytes()),
                (
                    &format!("{name}.asc"),
                    (inner.clone() + &r("R1", 0, 0)).as_bytes(),
                ),
                ("my_divider.asy", blk.as_bytes()),
                (
                    "my_divider.asc",
                    (inner.clone() + &r("R2", 0, 0)).as_bytes(),
                ),
            ],
        );
        let deck = fs_front::load(&d.0.join("a.asc"), &FrontOptions::default()).unwrap();
        let mut parts: Vec<_> = (deck.circuits.iter().flat_map(|c| &c.instances))
            .map(|i| i.name.to_lowercase())
            .collect();
        parts.sort();
        if deck.has_errors() || parts != ["v1", "xu1.r1", "xu2.r2"] {
            bad.push(format!("{name}: {parts:?} {}", deck.render_diagnostics()));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Ground stays ground along a chain of labels, also where LTspice 26 loses it.
#[test]
fn labels_joined_in_a_chain_are_one_net() {
    let pair =
        |x: i32, a: &str, b: &str| format!("WIRE {x} 0 {x} 80\nFLAG {x} 0 {a}\nFLAG {x} 80 {b}\n");
    let load = r("R1", 500, 0) + "FLAG 500 0 AREF\nFLAG 500 80 x\n";
    for (one, two, warns) in [
        (("AGND", "0"), ("AGND", "AREF"), true),
        (("0", "AGND"), ("AREF", "AGND"), true),
        // LTspice joins these too
        (("AREF", "AGND"), ("0", "AGND"), false),
        (("AREF", "AGND"), ("AGND", "0"), false),
    ] {
        let n = sheet_with(
            &(pair(0, one.0, one.1) + &pair(100, two.0, two.1) + &load),
            vec![],
        );
        assert!(
            n.text.contains("\nR1 0 x 1k\n"),
            "{one:?} {two:?}: {}",
            n.text
        );
        let said = n
            .messages
            .iter()
            .any(|m| m.text.contains("keeps them apart"));
        assert_eq!(said, warns, "{one:?} {two:?}: {}", n.text);
    }
}

/// Pins of one name, one of them open: only that one is at ground.
#[test]
fn pins_of_one_name_are_told_apart() {
    let gate = asy(
        "Prefix A;Value AND",
        &[(0, 0, 1), (0, 16, 2), (0, 32, 3), (64, 0, 7)],
    );
    let gate = gate
        .replace("PinName p2", "PinName p1")
        .replace("PinName p3", "PinName p1");
    let body = "FLAG 0 0 a\nFLAG 0 16 b\nFLAG 64 0 y\nSYMBOL gate 0 0 R0\nSYMATTR InstName A1\n";
    let n = sheet_with(body, vec![("gate.asy", gate)]);
    assert!(n.text.contains("\nA1 a b 0 0 0 0 y 0 AND\n"), "{}", n.text);
}

/// 0 ohm between the pin of a block and a label inside: the net has the pin's name.
#[test]
fn a_zero_ohm_resistor_at_the_pin_of_a_block() {
    for (one, two) in [("p1", "mid"), ("mid", "p1")] {
        let inner = format!(
            "Version 4\nSHEET 1 1 1\nFLAG 0 0 {one}\nFLAG 0 80 {two}\nFLAG 200 0 mid\nFLAG 200 80 0\n"
        ) + &r("R1", 200, 0)
            + &part("res", "R0", -16, -16, "R0", "0");
        let top = "FLAG 0 0 a\nSYMBOL blk 0 0 R0\nSYMATTR InstName 1\n";
        let n = sheet_with(
            top,
            vec![("blk.asy", asy("", &[(0, 0, 1)])), ("blk.asc", inner)],
        );
        assert!(
            n.text.contains(".subckt blk p1\nR1 p1 0 1k\n.ends blk"),
            "{}",
            n.text
        );
    }
}

/// Without LTspice's library a sheet with its own models runs; a missing one is an error.
#[test]
fn the_standard_library_is_needed_only_for_its_models() {
    let sheet = |model: &str| {
        format!(
            "Version 4\nSHEET 1 1 1\nFLAG 16 0 a\nFLAG 16 64 0\nSYMBOL diode 0 0 R0\n\
             SYMATTR InstName D1\nSYMATTR Value MYD\nTEXT 0 0 Left 2 !V1 a 0 1\\n.op\n{model}"
        )
    };
    let own = sheet("TEXT 0 0 Left 2 !.model MYD D(Is=1e-14)\n");
    let d = Dir::new(
        "standard",
        &[
            ("own.asc", own.as_bytes()),
            ("none.asc", sheet("").as_bytes()),
        ],
    );
    let load = |f: &str| fs_front::load(&d.0.join(f), &FrontOptions::default()).unwrap();
    let (own, none) = (load("own.asc"), load("none.asc"));
    let m = own.render_diagnostics();
    assert!(!own.has_errors() && m.contains("standard.dio"), "{m}");
    let m = none.render_diagnostics();
    assert!(
        none.has_errors() && m.contains("model MYD not found"),
        "{m}"
    );
}

/// `[sub]` is the substrate node, also when another transistor model has that name.
#[test]
fn a_bracketed_substrate_is_never_the_model() {
    let net = "* t\nV1 c 0 3\nV2 b 0 .65\nV3 sub 0 0\nQ1 c b 0 [sub] QA\nQ2 c b 0 sub\n\
        .model QA npn(Is=1e-14 Cjs=50p)\n.model sub npn(Is=1e-16)\n.op\n.end\n";
    let d = Dir::new(
        "bracket",
        &[
            ("a.net", net.as_bytes()),
            (
                "b.net",
                net.replace("[sub]", "sub")
                    .replace("0 sub QA", "0 s2 QA")
                    .replace("V3 sub", "V3 s2")
                    .as_bytes(),
            ),
        ],
    );
    let q1 = |f: &str| {
        let deck = fs_front::load(&d.0.join(f), &FrontOptions::default()).unwrap();
        assert!(!deck.has_errors(), "{}", deck.render_diagnostics());
        let c = &deck.circuits[0];
        let q = c
            .instances
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case("q1"));
        format!("{q:?}")
    };
    assert_eq!(q1("a.net"), q1("b.net"));
}

/// The notice about a value nothing uses; an element's name or node is no use of it.
#[test]
fn a_value_for_a_subcircuit_that_nothing_uses_is_said() {
    let says = |inner: &str| {
        let net = format!(
            "* t\nV1 a 0 1\nX1 a 0 s Rout=1k\n.subckt s a b\n{inner}\n.ends\n\
             .subckt t a b\nR1 a b {{q}}\n.ends\n.op\n.end\n"
        );
        let d = Dir::new("unused", &[("a.net", net.as_bytes())]);
        let deck = fs_front::load(&d.0.join("a.net"), &FrontOptions::default()).unwrap();
        let m = deck.render_diagnostics();
        assert!(!deck.has_errors(), "{inner}: {m}");
        m.contains("has no parameter Rout")
    };
    for quiet in [
        "R1 a b {rout}",
        "R1 a b {2*Rout + 1}",
        "B1 a b I=V(a)/rout",
        "E1 c 0 a b {rout}\nR1 c 0 1",
        "X1 a b t q={rout}",
    ] {
        assert!(!says(quiet), "{quiet}");
    }
    for loud in [
        "Rout a b 100",
        "R1 a rout 1\nR2 rout b 1",
        "XRout a b t q=5",
    ] {
        assert!(says(loud), "{loud}");
    }
}

/// `--lib` with the symbol folder itself, or with the folder above it.
#[test]
fn a_symbol_is_found_by_its_name_below_the_symbol_folder() {
    let myr = asy("Prefix R", &[(0, 0, 1), (0, 80, 2)]);
    let sheet = SHEET.replace("Parts\\\\MyR", "MyR");
    assert!(sheet.contains("SYMBOL MyR "));
    let d = Dir::new(
        "symdir",
        &[
            ("a.asc", sheet.as_bytes()),
            ("lib/sym/misc/deep/MyR.asy", myr.as_bytes()),
        ],
    );
    for lib in ["lib", "lib/sym"] {
        let o = FrontOptions {
            lib_dirs: vec![d.0.join(lib)],
            ..Default::default()
        };
        let s = fs_front::schematic(&d.0.join("a.asc"), &o)
            .unwrap()
            .unwrap();
        assert!(s.netlist.is_some(), "{lib}: {:?}", s.messages);
    }
}

/// A folder of files that goes away.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, files: &[(&str, &[u8])]) -> Dir {
        // WebAssembly (WASI) has neither a folder for temporary files nor a process number
        let (tmp, id) = match cfg!(target_family = "wasm") {
            true => (env!("CARGO_TARGET_TMPDIR").into(), 0),
            false => (std::env::temp_dir(), std::process::id()),
        };
        let d = tmp.join(format!("fs-asc-{id}-{name}"));
        for (n, b) in files {
            let p = d.join(n);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, b).unwrap();
        }
        Dir(d)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

const SHEET: &str = "Version 4\nSHEET 1 1 1\nWIRE 100 0 0 0\nFLAG 0 80 0\nFLAG 100 80 0\n\
    SYMBOL voltage 0 -16 R0\nSYMATTR InstName V1\nSYMATTR Value 1\n\
    SYMBOL Parts\\\\MyR 100 0 R0\nSYMATTR InstName R1\nSYMATTR Value 1k\n\
    TEXT 0 0 Left 2 !.op\nTEXT 0 0 Left 2 !.nonsense\n";

#[test]
fn a_sheet_loads_like_its_netlist_in_every_encoding() {
    let myr = asy("Prefix R", &[(0, 0, 1), (0, 80, 2)]);
    let sheet = SHEET.replace("1k", "1\u{b5}");
    let latin: Vec<u8> = sheet.chars().map(|c| c as u8).collect();
    let wide: Vec<u8> = sheet.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let bom = [&[0xff, 0xfe][..], &wide].concat();
    let d = Dir::new(
        "load",
        &[
            ("utf8.asc", sheet.as_bytes()),
            ("latin.asc", &latin),
            ("wide.asc", &wide),
            ("bom.asc", &bom),
            // found in the library's symbol folder, whatever the case of the names
            ("lib/sym/parts/myr.ASY", myr.as_bytes()),
        ],
    );
    let o = FrontOptions {
        lib_dirs: vec![d.0.join("lib")],
        ..Default::default()
    };
    for f in ["utf8.asc", "latin.asc", "wide.asc", "bom.asc"] {
        let p = d.0.join(f);
        let deck = fs_front::load(&p, &o).unwrap();
        let c = &deck.circuits[0];
        let r = c
            .instances
            .iter()
            .find(|i| i.name.eq_ignore_ascii_case("r1"));
        assert!(r.is_some(), "{f}: {}", deck.render_diagnostics());
        // the message about a card names the line of the sheet
        let bad = (deck.diagnostics.iter()).find(|m| m.message.contains("nonsense"));
        assert_eq!(bad.unwrap().loc.unwrap().line, 13, "{f}");
        // the files read are known: a run never writes over them, a batch sends them
        let read = fs_front::files_read(&p, &o).unwrap();
        let has = |n: &str| read.iter().any(|(_, real)| real.ends_with(n));
        assert!(has("myr.ASY") && has(f), "{read:?}");
        // the exported netlist gives the same circuit
        let text = fs_front::schematic(&p, &o)
            .unwrap()
            .unwrap()
            .netlist
            .unwrap();
        let net = d.0.join("export.net");
        std::fs::write(&net, &text).unwrap();
        let other = fs_front::load(&net, &o).unwrap();
        assert_eq!(
            format!("{:?}", c.instances),
            format!("{:?}", other.circuits[0].instances)
        );
    }
    let none = fs_front::load(&d.0.join("utf8.asc"), &FrontOptions::default()).unwrap();
    let m = none.render_diagnostics();
    assert!(
        none.has_errors() && m.contains("utf8.asc:9:") && m.contains("Parts/MyR.asy"),
        "{m}"
    );
}
