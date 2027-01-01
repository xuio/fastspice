//! A schematic (`.asc`) where a deck is expected (docs/USER-GUIDE.md 2): every
//! command gives the results of the netlist that `fastspice netlist` writes for it, bit for bit,
//! and says what it cannot read. The sheet and its one symbol are drawn for this test; the other
//! parts use the built-in pins.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

/// V1 - R1 - out, C1 and the chip (a divider of its own folder) at out.
const SHEET: &str = "Version 4\nSHEET 1 880 680\n\
WIRE 96 96 0 96\nWIRE 256 96 176 96\nWIRE 352 96 256 96\n\
FLAG 0 176 0\nFLAG 256 160 0\nFLAG 352 176 0\nFLAG 256 96 out\n\
SYMBOL voltage 0 80 R0\nSYMATTR InstName V1\nSYMATTR Value PULSE(0 1 0 1u 1u 1m 2m)\n\
SYMATTR Value2 AC 1\n\
SYMBOL res 192 80 R90\nSYMATTR InstName R1\nSYMATTR Value {Rx}\n\
SYMBOL cap 240 96 R0\nSYMATTR InstName C1\nSYMATTR Value 100n\n\
SYMBOL load 352 96 R0\nSYMATTR InstName U1\n\
TEXT 0 300 Left 2 !.param Rx=1k\\n.tran 4m\n\
TEXT 0 340 Left 2 !.meas tran top MAX V(out)\nTEXT 0 380 Left 2 ;a note\n";
const LOAD: &str = "Version 4\nSymbolType BLOCK\nSYMATTR Prefix X\nSYMATTR Value load\n\
SYMATTR ModelFile load.lib\nPIN 0 0 NONE 0\nPINATTR PinName a\nPINATTR SpiceOrder 1\n\
PIN 0 80 NONE 0\nPINATTR PinName b\nPINATTR SpiceOrder 2\n";
const LIB: &str = ".subckt load a b\nR1 a b 10k\nD1 b a DL\n.model DL D(IS=1n)\n.ends\n";

fn folder(tag: &str, sheet: &str) -> TempDir {
    let d = TempDir::new(&format!("fs-e2e-asc-{tag}"));
    for (n, t) in [("a.asc", sheet), ("load.asy", LOAD), ("load.lib", LIB)] {
        std::fs::write(d.path().join(n), t).unwrap();
    }
    d
}

/// Exit code and output (stdout, then stderr) of `fastspice ARGS` in the folder.
fn fastspice(d: &TempDir, args: &str) -> (i32, String) {
    let o = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .env("FASTSPICE_MODEL_CACHE", "off")
        .args(args.split_whitespace())
        .output_timeout()
        .expect("spawn fastspice");
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    (
        o.status.code().unwrap_or(-1),
        text(&o.stdout) + &text(&o.stderr),
    )
}

fn ok(d: &TempDir, args: &str) -> String {
    let (code, out) = fastspice(d, args);
    assert_eq!(code, 0, "{args}: {out}");
    out
}

/// The numbers of a `.raw`.
fn data(d: &TempDir, name: &str) -> Vec<u8> {
    let b = std::fs::read(d.path().join(name)).unwrap();
    let mark: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = b.windows(mark.len()).position(|w| w == mark).unwrap();
    b[at..].to_vec()
}

/// `.scale` as a text on the sheet, with the name of the netlist: the bits of that netlist and of a
/// model with the value typed in.
#[test]
fn a_scale_card_on_the_sheet() {
    let d = folder(
        "scale",
        &format!("{SHEET}TEXT 0 420 Left 2 !.scale XU1 R=2\n"),
    );
    ok(&d, "netlist a.asc --no-ltspice-lib -o b.cir");
    let out = ok(&d, "-b a.asc b.cir --no-ltspice-lib");
    assert!(out.contains("XU1.D1: diodes"), "{out}");
    let scaled = data(&d, "a.raw");
    assert!(scaled == data(&d, "b.raw"));
    let short = format!("{SHEET}TEXT 0 420 Left 2 !.scale U1 R=2\n");
    std::fs::write(d.path().join("a.asc"), short).unwrap();
    let (code, out) = fastspice(&d, "-b a.asc --no-ltspice-lib");
    assert!(code == 3 && out.contains("on a sheet is XU1"), "{out}");
    std::fs::write(d.path().join("load.lib"), LIB.replace("10k", "20k")).unwrap();
    std::fs::write(d.path().join("a.asc"), SHEET).unwrap();
    ok(&d, "-b a.asc --no-ltspice-lib");
    assert!(scaled == data(&d, "a.raw"));
}

#[test]
fn a_schematic_runs_like_its_netlist() {
    let d = folder("run", SHEET);
    let out = ok(&d, "netlist a.asc --no-ltspice-lib -o b.cir");
    assert!(
        out.contains("a.asc:10: note: symbol voltage.asy not found (part V1)"),
        "{out}"
    );
    let net = std::fs::read_to_string(d.path().join("b.cir")).unwrap();
    let want = "* a.asc\nV1 N001 0 PULSE(0 1 0 1u 1u 1m 2m) AC 1\nR1 out N001 {Rx}\n\
                C1 out 0 100n\nXU1 out 0 load\n.param Rx=1k\n.tran 4m\n\
                .meas tran top MAX V(out)\n* a note\n.lib load.lib\n.backanno\n.end\n";
    assert_eq!(net, want);
    assert_eq!(
        std::fs::read_to_string(d.path().join("a.asc")).unwrap(),
        SHEET
    );

    for more in ["", "--raw-double", "--spec fsspec-2"] {
        ok(&d, &format!("-b --no-ltspice-lib {more} a.asc b.cir"));
        assert_eq!(data(&d, "a.raw"), data(&d, "b.raw"), "{more}");
        assert!(data(&d, "a.raw").len() > 1000);
    }
    // on other machines the symbol and the library go with the sheet
    ok(&d, "-b --no-ltspice-lib a.asc");
    let here = data(&d, "a.raw");
    std::fs::remove_file(d.path().join("a.raw")).unwrap();
    ok(&d, "-b --no-ltspice-lib --hosts local a.asc b.cir");
    assert_eq!(data(&d, "a.raw"), here);
}

#[test]
fn a_step_and_the_commands_take_a_schematic() {
    let step = SHEET.replace("Rx=1k\\n", "Rx=1k\\n.step param Rx list 1k 2k 3k\\n");
    let d = folder("step", &step);
    ok(&d, "netlist a.asc --no-ltspice-lib -o b.cir");
    for j in ["1", "3"] {
        ok(&d, &format!("-b --no-ltspice-lib --jobs {j} a.asc"));
        ok(&d, "-b --no-ltspice-lib b.cir");
        assert_eq!(data(&d, "a.raw"), data(&d, "b.raw"), "{j} jobs");
    }

    let d = folder("commands", SHEET);
    ok(&d, "netlist a.asc --no-ltspice-lib -o b.cir");
    let put = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
    for (n, deck) in [("a", "a.asc"), ("b", "b.cir")] {
        put(
            &format!("{n}t.toml"),
            &format!(
                "deck = \"{deck}\"\nruns = 20\n[tolerance]\n\"R*\" = \"5%\"\n\"C1\" = \"10%\"\n\
                 [goal]\ntop = {{ min = 0.1, max = 0.99 }}\n"
            ),
        );
        put(
            &format!("{n}o.toml"),
            &format!(
                "deck = \"{deck}\"\nruns = 12\n[param]\nRx = {{ min = \"100\", max = \"10k\" }}\n\
                 [goal]\ntop = {{ min = 0.85, max = 0.87 }}\n"
            ),
        );
    }
    // the same reports but for the names of the files
    let report = |args: &str| {
        let (code, out) = fastspice(&d, args);
        assert!(code == 0 || code == 7, "{args}: {code} {out}");
        assert!(out.lines().count() > 3, "{args}: {out}");
        ["t.", "o.", "e."]
            .iter()
            .fold(out, |t, k| t.replace(&format!("b{k}"), &format!("a{k}")))
    };
    let engine = "--no-ltspice-lib";
    assert_eq!(
        report(&format!("tol at.toml {engine}")),
        report(&format!("tol bt.toml {engine}"))
    );
    assert_eq!(
        report(&format!("opt ao.toml {engine}")),
        report(&format!("opt bo.toml {engine}"))
    );
    // a run of the study as a deck of its own is a netlist
    ok(&d, &format!("tol at.toml {engine} --deck 3"));
    let typed = std::fs::read_to_string(d.path().join("at.run3.cir")).unwrap();
    assert!(typed.contains("\nXU1 out 0 load"), "{typed}");
    for (n, deck) in [("a", "a.asc"), ("b", "b.cir")] {
        let plan = "settle = \"100u\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"out\"]\n\
                    outside = [\"V1\", \"R1\"]\n[pass.top]\nsignal = \"V(out)\"\nmax = 2\n\
                    [test.b]\ntype = \"burst\"\nports = [\"p\"]\nlevels = [\"500\"]\n";
        put(&format!("{n}e.toml"), &format!("deck = \"{deck}\"\n{plan}"));
    }
    assert_eq!(
        report(&format!("emc ae.toml {engine}")),
        report(&format!("emc be.toml {engine}"))
    );
    let level = |f| {
        let how = "--param Rx --levels 1k:10k:1k --meas top --below 0.7 --json";
        let out = ok(&d, &format!("level {f} {how} {engine}"));
        out.replace("a.asc", "b.cir")
    };
    assert_eq!(level("a.asc"), level("b.cir"));
}

/// No line of the netlist is given as one of the sheet.
#[test]
fn an_emc_error_names_the_part_of_a_sheet() {
    let d = folder(
        "line",
        &(SHEET.to_string() + "TEXT 0 420 Left 2 !D9 out 0 NOPE\n"),
    );
    let plan = "deck = \"a.asc\"\nsettle = \"100u\"\n[board]\nplane = \"direct\"\n[port.p]\n\
                wires = [\"out\"]\noutside = [\"V1\", \"R1\"]\n[pass.top]\nsignal = \"V(out)\"\nmax = 2\n\
                [test.b]\ntype = \"burst\"\nports = [\"p\"]\nlevels = [\"500\"]\n";
    std::fs::write(d.path().join("a.toml"), plan).unwrap();
    let (code, out) = fastspice(&d, "emc a.toml --no-ltspice-lib");
    let want = " of the deck made from it): d9: model NOPE";
    assert!(
        code == 3 && out.contains(want) && !out.contains("a.asc:"),
        "{out}"
    );
}

/// Blocks with a sheet of their own, one used twice with its own values, one inside another:
/// against a flat netlist written by hand.
#[test]
fn blocks_run_like_a_flat_netlist() {
    let d = TempDir::new("fs-e2e-asc-block");
    let put = |n: &str, t: &str| std::fs::write(d.path().join(n), t).unwrap();
    let pins = "Version 4\nSymbolType BLOCK\nPIN 0 0 NONE 0\nPINATTR PinName in\n\
                PINATTR SpiceOrder 1\nPIN 160 0 NONE 0\nPINATTR PinName out\nPINATTR SpiceOrder 2\n";
    put("rc.asy", pins);
    put("two.asy", pins);
    // in - R - out - C - ground, R = {r}; the .tran is dropped, the .param is a default
    put(
        "rc.asc",
        "Version 4\nSHEET 1 1 1\nFLAG 16 16 in\nWIRE 16 160 16 96\nFLAG 16 160 out\n\
         FLAG 16 224 0\nSYMBOL res 0 0 R0\nSYMATTR InstName R1\nSYMATTR Value {r}\n\
         SYMBOL cap 0 160 R0\nSYMATTR InstName C1\nSYMATTR Value 100n\n\
         TEXT 0 0 Left 2 !.param r=1k\nTEXT 0 0 Left 2 !.tran 9m\n",
    );
    put(
        "two.asc",
        "Version 4\nSHEET 1 1 1\nFLAG 0 0 in\nFLAG 320 0 out\nWIRE 200 0 160 0\n\
         SYMBOL rc 0 0 R0\nSYMATTR InstName A\nWIRE 200 0 200 0\n\
         SYMBOL rc 160 0 R0\nSYMATTR InstName B\nSYMATTR SpiceLine r=3k\n",
    );
    put(
        "a.asc",
        "Version 4\nSHEET 1 1 1\nWIRE 0 0 -96 0\nFLAG -96 80 0\nFLAG 0 0 s\nFLAG 160 0 m\n\
         FLAG 320 0 o\nSYMBOL voltage -96 -16 R0\nSYMATTR InstName V1\n\
         SYMATTR Value PULSE(0 1 0 1u 1u 1m 2m)\nSYMBOL two 0 0 R0\nSYMATTR InstName U1\n\
         SYMBOL rc 160 0 R0\nSYMATTR InstName U2\nSYMATTR Value r=2k\n\
         TEXT 0 0 Left 2 !.tran 0 4m 0 2u\\n.inc meas.txt\n",
    );
    put(
        "meas.txt",
        ".meas tran m1 FIND V(m) AT 1.1m\n.meas tran o1 FIND V(o) AT 1.3m\n\
         .meas tran m2 FIND V(m) AT 2.3m\n.meas tran o2 FIND V(o) AT 2.5m\n",
    );
    put(
        "b.cir",
        "* flat\nV1 s 0 PULSE(0 1 0 1u 1u 1m 2m)\nR1 s x 1k\nC1 x 0 100n\nR2 x m 3k\nC2 m 0 100n\n\
         R3 m o 2k\nC3 o 0 100n\n.tran 0 4m 0 2u\n.inc meas.txt\n.end\n",
    );
    ok(&d, "-b --no-ltspice-lib a.asc b.cir");
    let values = |f: &str| {
        let log = fs_out::log::decode_log(&std::fs::read(d.path().join(f)).unwrap());
        common::meas_lines(log.lines())
    };
    let (a, b) = (values("a.log"), values("b.log"));
    assert_eq!((a.len(), b.len()), (4, 4), "{a:?}");
    for (x, y) in a.iter().zip(&b) {
        assert!(x.0 == y.0 && (x.1 - y.1).abs() < 1e-5, "{a:?} {b:?}");
        assert!(y.1.abs() > 0.05, "{b:?}");
    }
}

#[test]
fn what_cannot_be_read_is_said_once_with_the_line() {
    let sheet = SHEET.replace("SYMBOL load 352", "SYMBOL lod 352");
    let d = folder("missing", &sheet);
    // the notes about three built-in parts and the error; `declined:` and the error
    for (cmd, lines) in [
        ("netlist --no-ltspice-lib a.asc", 4),
        ("-b --no-ltspice-lib a.asc", 2),
    ] {
        let (code, out) = fastspice(&d, cmd);
        assert_eq!(code, 3, "{out}");
        assert!(
            out.contains("a.asc:20: ") && out.contains("symbol lod.asy not found (part U1)"),
            "{out}"
        );
        let n = out.lines().filter(|l| !l.is_empty()).count();
        assert_eq!(n, lines, "nothing misleading follows: {out}");
        assert!(!d.path().join("a.raw").exists());
    }
    // a card the engine refuses is named by its line on the sheet
    let d = folder(
        "card",
        &SHEET.replace(".meas tran top", ".nonsense tran top"),
    );
    let (_, out) = fastspice(&d, "-b --no-ltspice-lib a.asc");
    assert!(out.contains("a.asc:23:"), "{out}");

    let d = folder("usage", SHEET);
    std::fs::write(d.path().join("n.cir"), "* t\n.end\n").unwrap();
    for (args, code, word) in [
        ("netlist", 2, "which schematic?"),
        ("netlist n.cir", 2, "is not an LTspice schematic"),
        ("netlist none.asc", 4, "none.asc"),
        ("netlist a.asc -o a.asc", 2, "would overwrite"),
        ("netlist a.asc --wrong", 2, "--wrong"),
    ] {
        let (c, out) = fastspice(&d, args);
        assert!(c == code && out.contains(word), "{args}: {c} {out}");
    }
    std::fs::write(d.path().join("i.cir"), "* t\n.inc a.asc\n.op\n.end\n").unwrap();
    let (code, out) = fastspice(&d, "-b i.cir");
    assert!(
        code == 3 && out.contains("schematic, which cannot be included"),
        "{out}"
    );
}
