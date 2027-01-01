//! Model cards as vendors write them. Every number is checked against a formula or an
//! equivalent circuit, not against a stored result.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

/// Runs a deck: the values of its `.meas` lines by name and everything it said, or the refusal.
fn run(what: &str, deck: &str) -> Result<(impl Fn(&str) -> f64 + use<>, String), String> {
    let d = TempDir::new("vendor_cards");
    std::fs::write(d.path().join("t.net"), format!("* {what}\n{deck}\n.end\n")).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args(["-b", "t.net"])
        .output_timeout()
        .expect("run fastspice");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        return Err(said);
    }
    let log = fs_out::log::decode_log(&std::fs::read(d.path().join("t.log")).unwrap());
    let what = what.to_string();
    let get = move |name: &str| {
        log.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}: "))?.split_once('='))
            // a complex one prints as (re,im)
            .and_then(|(_, v)| {
                v.trim_start_matches('(')
                    .split([' ', ','])
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or_else(|| panic!("{what}: no {name} in {log}"))
    };
    Ok((get, said))
}

fn ok(what: &str, deck: &str) -> (impl Fn(&str) -> f64 + use<>, String) {
    run(what, deck).unwrap_or_else(|e| panic!("{what}: {e}"))
}

fn near(what: &str, a: f64, b: f64, rel: f64) {
    assert!((a - b).abs() <= rel * b.abs(), "{what}: {a} and {b}");
}

const VT: f64 = 1.3806503e-23 * 300.15 / 1.602176462e-19;
const OPT: &str = ".options measdgt=12 reltol=1e-7 numdgt=12";

/// IS = 0 is a bulk junction without current: 0.8 V forward gives gmin only, and the channel is
/// the one of the default IS.
#[test]
fn a_mosfet_junction_without_saturation_current() {
    for level in [1, 3] {
        let deck = |is: &str| {
            format!(
                "Vb b 0 0.8\nM1 0 0 0 b MM L=2u W=100u\nVg g 0 3\nVd d 0 1\nM2 d g 0 0 MM L=2u \
                 W=100u\n.model MM NMOS(LEVEL={level} VTO=1 KP=2e-5{is})\n.dc Vd 1 2 1\n\
                 .meas dc ib FIND I(Vb) AT 1\n.meas dc id FIND I(Vd) AT 1\n{OPT}"
            )
        };
        let (zero, _) = ok("IS=0", &deck(" IS=0"));
        let (full, _) = ok("default IS", &deck(""));
        near("gmin alone", -zero("ib"), 2.0 * 0.8e-12, 1e-3);
        assert!(-full("ib") > 0.1, "the default junction conducts");
        near("channel", zero("id"), full("id"), 1e-9);
    }
}

/// Level 3 N, RDS, RG and RB.
#[test]
fn level_3_junction_slope_shunt_and_series_resistances() {
    // two junctions in parallel, N = 2
    let bulk = |par: &str, vb: &str| {
        format!(
            "Vb b0 0 0.7\n{vb}\nM1 0 0 0 b MM L=2u W=100u\n.model MM NMOS(LEVEL=3 VTO=1 KP=2e-5 \
             IS=1e-14{par})\n.dc Vb 0.7 0.8 0.1\n.meas dc ib FIND I(Vb) AT 0.7\n{OPT}"
        )
    };
    let wire = "Vw b0 b 0";
    let (n2, _) = ok("N=2", &bulk(" N=2", wire));
    let want = 2.0 * (1e-14 * (fs_libm::exp(0.7 / (2.0 * VT)) - 1.0) + 0.7e-12);
    near("N", -n2("ib"), want, 1e-6);
    let (rb, _) = ok("RB", &bulk(" RB=50", wire));
    let (r, _) = ok("resistor at the bulk", &bulk("", "Rw b0 b 50"));
    near("RB", rb("ib"), r("ib"), 1e-6);

    // off: the shunt and gmin alone; M = 2 doubles both
    let (rds, _) = ok(
        "RDS",
        &format!(
            "Vd d 0 5\nM1 d 0 0 0 MM L=2u W=100u M=2\n.model MM NMOS(LEVEL=3 VTO=1 KP=2e-5 IS=0 \
             RDS=1e6)\n.dc Vd 5 6 1\n.meas dc id FIND I(Vd) AT 5\n.meas dc im FIND Id(M1) AT 5\n\
             {OPT}"
        ),
    );
    near("RDS", -rds("id"), 10.0 * (1e-6 + 2e-12), 1e-6);
    near("Id with RDS", rds("im"), -rds("id"), 1e-6);

    // the gate resistance slows the gate; RG/M
    let gate = |par: &str, r: &str| {
        format!(
            "Vg g0 0 PULSE(0 5 0 1n 1n 1 2)\n{r}\nVd d 0 5\nM1 d g 0 0 MM L=2u W=1000u M=2\n\
             .model MM NMOS(LEVEL=3 VTO=1 KP=2e-5 CGSO=1u CGDO=1u{par})\n.tran 0 200n 0 0.1n\n\
             .meas tran a FIND I(Vg) AT 30n\n.meas tran b FIND I(Vd) AT 30n\n{OPT}"
        )
    };
    let (rg, _) = ok("RG", &gate(" RG=20", "Vw g0 g 0"));
    let (r, _) = ok("resistor at the gate", &gate("", "Rw g0 g 10"));
    let (none, _) = ok("no RG", &gate("", "Vw g0 g 0"));
    near("RG, gate", rg("a"), r("a"), 1e-3);
    near("RG, drain", rg("b"), r("b"), 1e-3);
    assert!(
        (none("b") / rg("b") - 1.0).abs() > 0.01,
        "RG does something"
    );
    let e = run("RG<0", &gate(" RG=-1", "Vw g0 g 0")).err().unwrap();
    assert!(e.contains("lt:model:MOS3:value:rg"), "{e}");
}

/// CAPOP is named, and the current is the one without it.
#[test]
fn level_3_capop_is_named() {
    let deck = |par: &str| {
        format!(
            "Vd d 0 5\nM1 d d 0 0 MM L=2u W=100u\n.model MM NMOS(LEVEL=3 VTO=1 KP=2e-5{par})\n\
             .dc Vd 5 6 1\n.meas dc id FIND I(Vd) AT 5\n{OPT}"
        )
    };
    let (with, said) = ok("CAPOP", &deck(" CAPOP=12"));
    let (without, quiet) = ok("no CAPOP", &deck(""));
    assert!(said.contains("CAPOP of model mm is ignored"), "{said}");
    assert!(!quiet.contains("CAPOP"), "{quiet}");
    assert_eq!(with("id"), without("id"));
}

/// T_MEASURED is the TNOM of its own card, on every kind of model.
#[test]
fn t_measured_is_the_reference_temperature_of_the_card() {
    let deck = |par: &str| {
        format!(
            ".temp 77\nV1 a 0 1\nR1 a 0 RM 1k\nV2 b 0 0.6\nD1 b 0 DM\nV3 c 0 5\nJ1 c 0 0 JM\n\
             V4 e 0 2\nQ1 e b 0 QM\nV5 f 0 5\nVg g 0 3\nM1 f g 0 0 MM\n\
             .model RM RES(TC1=0.01{par})\n.model DM D(IS=1e-14 RS=1{par})\n\
             .model JM NJF(BETA=1m VTO=-2 VTOTC=-2.5m BETATCE=-0.5{par})\n\
             .model QM NPN(IS=1e-15 BF=100{par})\n.model MM NMOS(LEVEL=3 VTO=1 KP=2e-5{par})\n\
             .dc V1 1 2 1\n.meas dc r FIND I(V1) AT 1\n.meas dc d FIND I(V2) AT 1\n\
             .meas dc j FIND I(V3) AT 1\n.meas dc q FIND I(V4) AT 1\n.meas dc m FIND I(V5) AT 1\n\
             {OPT}"
        )
    };
    let (t, _) = ok("T_MEASURED", &deck(" T_MEASURED=50"));
    let (n, _) = ok("TNOM", &deck(" TNOM=50"));
    let (none, _) = ok("neither", &deck(""));
    near("R", -t("r"), 1.0 / 1270.0, 1e-9);
    for k in ["r", "d", "j", "q", "m"] {
        assert_eq!(t(k), n(k), "{k}");
        assert!((t(k) / none(k) - 1.0).abs() > 1e-3, "{k} depends on it");
    }
    // both on one card: which one holds is not known
    assert!(run("both", &deck(" T_MEASURED=50 TNOM=27")).is_err());
}

/// A transistor whose model is missing: the message names the model, not the area after it.
#[test]
fn a_missing_model_is_named_not_the_area() {
    let e = run("no model", "V1 1 0 1\nQ1 1 1 0 QX/ABC 1.000\n.op")
        .err()
        .unwrap();
    assert!(e.contains("model QX/ABC not found"), "{e}");
}

/// Three plain numbers on an R: value, TC1, TC2. Two: the last one, as before.
#[test]
fn a_resistor_with_three_numbers() {
    let deck = |r: &str| {
        format!(".temp 77\nV1 a 0 1\n{r}\n.dc V1 1 2 1\n.meas dc i FIND I(V1) AT 1\n{OPT}")
    };
    let (r, said) = ok("three", &deck("R1 a 0 100 -2e-3 1e-5"));
    near(
        "R(77 C)",
        -r("i"),
        1.0 / (100.0 * (1.0 - 0.1 + 0.025)),
        1e-9,
    );
    assert!(said.contains("value 100, TC1 -2e-3, TC2 1e-5"), "{said}");
    let (r, _) = ok("three and M", &deck("R1 a 0 100 -2e-3 1e-5 M=2"));
    near("M=2", -r("i"), 2.0 / 92.5, 1e-9);
    let (r, said) = ok("two", &deck("R1 a 0 100 50"));
    near("two numbers", -r("i"), 1.0 / 50.0, 1e-9);
    assert!(!said.contains("TC1"), "{said}");
}

/// Of two numbers the second one is TC1 when it is at most 0.1 in size and smaller than the
/// first; every other pair keeps the last one as the value.
#[test]
fn a_resistor_with_two_numbers() {
    for (two, ohm, tc1) in [
        (
            "1.183e+03 3.569e-03",
            1183.0 * (1.0 + 50.0 * 3.569e-3),
            true,
        ),
        (
            "1.183e+03 3.569e-03 M=2",
            1183.0 / 2.0 * (1.0 + 50.0 * 3.569e-3),
            true,
        ),
        ("100 -2m", 90.0, true),
        ("100 0.1", 600.0, true),
        ("1e-3 0", 1e-3, true),
        ("100 0.11", 0.11, false),
        ("0.05 0.07", 0.07, false),
        ("0.05 0.05", 0.05, false),
        ("1k 2k", 2000.0, false),
    ] {
        let (r, said) = ok(
            two,
            &format!(
                ".temp 77\nI1 0 a 1\nR1 a 0 {two}\n.dc I1 1 2 1\n.meas dc v FIND V(a) AT 1\n{OPT}"
            ),
        );
        near(two, r("v"), ohm, 1e-9);
        assert_eq!(said.contains("lt:elem:R:value-tc1-tc2"), tc1, "{said}");
        assert_eq!(said.contains("lt:elem:R:value-replaced"), !tc1, "{said}");
    }
}

/// TREF on a diode card is its TNOM.
#[test]
fn tref_of_a_diode_is_its_reference_temperature() {
    let deck = |par: &str| {
        format!(
            ".temp 77\nV1 a 0 0.6\nD1 a 0 DM\n.model DM D(IS=1e-14 RS=1{par})\n.dc V1 0.6 0.7 0.1\n\
             .meas dc d FIND I(V1) AT 0.6\n{OPT}"
        )
    };
    let (t, _) = ok("TREF", &deck(" TREF=50"));
    let (n, _) = ok("TNOM", &deck(" TNOM=50"));
    let (none, _) = ok("neither", &deck(""));
    assert_eq!(t("d"), n("d"));
    assert!((t("d") / none("d") - 1.0).abs() > 0.1);
    assert!(run("both", &deck(" TREF=50 TNOM=27")).is_err());
}

/// ICMODE=0: IC= holds with uic only. Any other value is refused, also for one analysis alone.
#[test]
fn icmode_0_is_an_initial_condition_with_uic_only() {
    let deck = |used: &str, uic: &str| {
        format!(
            ".param USED={used} USED_OP=1\nV1 a 0 1\nR1 a b 1k\n\
             C1 b 0 1u IC=0.25 ICMODE={{IF(USED&&(USED_OP&&ANALYSIS=1||ANALYSIS>5),1,0)}}\n\
             L1 c 0 1m IC=2m ICMODE=0\nR2 a c 1k\n.tran 0 1m 0 1u{uic}\n\
             .meas tran v FIND V(b) AT 1u\n.meas tran i FIND I(L1) AT 1n\n{OPT}"
        )
    };
    let (op, _) = ok("operating point", &deck("0", ""));
    near("V(b)", op("v"), 1.0, 1e-6);
    near("I(L1)", op("i"), 1e-3, 1e-5);
    let (uic, _) = ok("uic", &deck("0", " uic"));
    near(
        "V(b), uic",
        uic("v"),
        1.0 - 0.75 * fs_libm::exp(-1e-3),
        1e-4,
    );
    near("I(L1), uic", uic("i"), 2e-3, 1e-3);
    let e = run("used", &deck("1", "")).err().unwrap();
    assert!(e.contains("lt:elem:C:icmode"), "{e}");
    // `&&` binds tighter than `||`: used in .tran only, so ICMODE is 1 there and refused
    let tran =
        "IF(U&&(O&&ANALYSIS=1||T&&ANALYSIS=2||N&&(ANALYSIS=3||ANALYSIS>5)||D&&ANALYSIS=5),1,0)";
    let coil = |u: u8| {
        format!(
            "V1 a 0 1\n.param U={u} O=0 T=1 N=0 D=0\nR1 a b 1k\nL1 b 0 1m IC=2m ICMODE={{{tran}}}\n\
             .tran 0 1u 0 1n\n.meas tran i FIND I(L1) AT 1n\n{OPT}"
        )
    };
    let e = run("used in .tran", &coil(1)).err().unwrap();
    assert!(e.contains("lt:elem:L:icmode"), "{e}");
    let (m, _) = ok("not used", &coil(0));
    near("I(L1), not used", m("i"), 1e-3, 1e-5);
    // a parameter has one value for all analyses: it cannot ask which one runs
    let e = run(
        "in a parameter",
        "V1 a 0 1\n.param M={IF(ANALYSIS=2,1,0)}\nC1 a 0 1u IC=0 ICMODE={M}\n.op",
    );
    assert!(e.err().unwrap().contains("analysis"));
}

/// A charge source against a capacitor (current, phase and sign), and a nonlinear charge
/// against the integral of its current.
#[test]
fn a_charge_between_two_nodes() {
    let forms = [
        "C1 a b 2n",
        "G1 a b Q={2n*V(a,b)}",
        "B1 a b Q=2n*V(a,b)",
        "G1 a b chg='2n*V(a,b)'",
    ];
    let mut tran = Vec::new();
    let mut ac = Vec::new();
    for c in forms {
        let (t, _) = ok(
            c,
            &format!(
                "V1 s 0 SIN(1 1 100k)\nR1 s a 1k\n{c}\nR2 b 0 500\n.tran 0 20u 0 5n\n\
                 .meas tran i0 FIND I(V1) AT 0\n.meas tran i1 FIND I(V1) AT 3u\n\
                 .meas tran v1 FIND V(b) AT 7u\n{OPT}"
            ),
        );
        assert!(t("i0").abs() < 1e-8, "{c}: current at the operating point");
        tran.push((t("i1"), t("v1")));
        let (f, _) = ok(
            c,
            &format!(
                "V1 s 0 AC 1\nR1 s a 1k\n{c}\nR2 b 0 500\n.ac lin 1 100k 100k\n\
                 .options meascplxfmt=cartesian\n.meas ac re FIND Re(V(b)) AT 100k\n\
                 .meas ac im FIND Im(V(b)) AT 100k\n{OPT}"
            ),
        );
        ac.push((f("re"), f("im")));
    }
    // V(b) = 500 / (1500 + 1/(jwC))
    let x = 1.0 / (2.0 * std::f64::consts::PI * 1e5 * 2e-9);
    let d = 1500.0 * 1500.0 + x * x;
    for (i, c) in forms.iter().enumerate() {
        near(c, tran[i].0, tran[0].0, 1e-4);
        near(c, tran[i].1, tran[0].1, 1e-4);
        near(c, ac[i].0, 500.0 * 1500.0 / d, 1e-6);
        near(c, ac[i].1, 500.0 * x / d, 1e-6);
    }
    // Q = 1n*(V + V^2/2 + V(c)): from 0 to 3 V, with another node's voltage in it
    let (q, _) = ok(
        "nonlinear",
        &format!(
            "V1 a 0 PWL(0 0 10u 3)\nV2 c 0 PWL(0 0 10u 2)\n\
             G1 a 0 Q={{1n*(V(a)+V(a)*V(a)/2+V(c))}}\n.tran 0 10u 0 5n\n\
             .meas tran q INTEG I(V1)\n{OPT}"
        ),
    );
    near("charge", -q("q"), 1e-9 * (3.0 + 4.5 + 2.0), 1e-3);
    // what follows the expression is not dropped
    assert!(run("option", "V1 a 0 1\nG1 a 0 Q={1n*V(a)} foo=2\n.op").is_err());
}

/// `cur=`, `vol=` and functions defined with `.param`.
#[test]
fn sources_and_functions_in_the_other_way_of_writing() {
    let (v, said) = ok(
        "cur= vol=",
        &format!(
            "V1 a 0 1\nX1 a o p SUB\n.subckt SUB a o p\n.param gain=3 cx=1n\n\
             .param f(x,y)='x*gain+y'\nG1 0 o cur='1m*pwr(v(a)-3,3)'\nR1 o 0 1k\n\
             E1 p 0 vol='f(v(a),0.5)'\nR2 p 0 1k\nC1 o 0 cx\n.ends\n.dc V1 1 2 1\n\
             .meas dc o FIND V(o) AT 1\n.meas dc p FIND V(p) AT 1\n{OPT}"
        ),
    );
    near("(-2)^3 with its sign", v("o"), -8.0, 1e-6);
    near("f(1, 0.5)", v("p"), 3.5, 1e-9);
    assert!(
        said.contains("value cx is read as the parameter cx"),
        "{said}"
    );
    // LTspice's own form keeps LTspice's pwr = |x|^y
    let (v, _) = ok(
        "value=",
        &format!(
            "V1 a 0 1\nG1 0 o value={{1m*pwr(v(a)-3,3)}}\nR1 o 0 1k\n.dc V1 1 2 1\n\
             .meas dc o FIND V(o) AT 1\n{OPT}"
        ),
    );
    near("|-2|^3", v("o"), 8.0, 1e-6);
    // a node may have such a name
    let _ = ok("node cur", "V1 cur 0 1\nG1 o 0 cur 0 1m\nR1 o 0 1k\n.op");
    let e = run("no such source", "V1 a 0 1\n.param cx=1n\nC1 a 0 cx\n.op");
    assert!(e.err().unwrap().contains("lt:elem:C:bare-name"));
}

/// `.SIMULATOR DEFAULT` says nothing; a block for another program stays refused. Lines that are
/// no elements are named as what they are.
#[test]
fn lines_of_files_for_other_programs() {
    let r = "V1 a 0 1\nR1 a 0 1k\n";
    let _ = ok("default", &format!(".SIMULATOR DEFAULT\n{r}.op"));
    let e = run(
        "other",
        &format!(".SIMULATOR SIMPLIS\n{r}.SIMULATOR DEFAULT\n.op"),
    );
    assert!(e.err().unwrap().contains("sx:dialect"));
    let e = run("no dot", &format!("{r}SUBCKT AB 1 2\n.op"));
    assert!(e.err().unwrap().contains("has to begin with .SUBCKT"));
    let e = run("lone word", &format!("{r}D25\n.op"));
    assert!(e.err().unwrap().contains("d25: no element line"));
}

/// `.end` in an included file closes the `.subckt` that is open there, and reading goes on
/// (as LTspice 26); two open ones need two.
#[test]
fn a_subcircuit_of_an_included_file_closed_by_end() {
    let d = TempDir::new("vendor_cards");
    let lib = d.path().join("m.lib");
    let deck = |text: &str| {
        std::fs::write(&lib, format!("* parts\n{text}\n")).unwrap();
        let inc = format!(".include \"{}\"", lib.display());
        format!("V1 a 0 1\nX1 a 0 PART\n{inc}\n.dc V1 1 2 1\n.meas dc i FIND I(V1) AT 1")
    };
    let part = ".subckt PART a b\nR1 a b 1k\nX2 a b P2\n.end\n.subckt P2 a b\nR1 a b 1k";
    for end in [".end", ".ends", ".END\n.end\nR9 a 0 1"] {
        let (m, said) = ok("m.lib", &deck(&format!("{part}\n{end}")));
        near(end, -m("i"), 2e-3, 1e-9);
        assert!(said.contains("syntax:subckt-closed-by-end"), "{said}");
    }
    for text in [part, ".subckt PART a b\n.subckt IN a b\nR1 a b 1k\n.end"] {
        let e = run("open", &deck(text)).err().expect(text);
        assert!(e.contains("without .ends"), "{e}");
    }
}

/// `FREQ` tables. An RC low pass written in every form gives the circuit's response at the rows;
/// between them the size in dB is linear in log f and the phase linear in f, outside the end row
/// holds (LTspice 26.2.1 gives the same numbers).
#[test]
fn a_table_of_the_frequency() {
    let hz = [1e3, 1e4, 1e5, 1e6];
    let low = |f: f64| {
        let x = f / 1e4; // H = 1/(1+jx)
        (1.0 / (1.0 + x * x), -x / (1.0 + x * x))
    };
    let rows = |put: &dyn Fn(f64, f64) -> (f64, f64)| -> String {
        let row = |&f: &f64| {
            let (re, im) = low(f);
            let (a, b) = put(re, im);
            format!(" ({f:e},{a:.17e},{b:.17e})")
        };
        hz.iter().map(row).collect()
    };
    let db = |re: f64, im: f64| 20.0 * fs_libm::log10(fs_libm::hypot(re, im));
    let turn = |re: f64, im: f64| fs_libm::atan2(im, re);
    let forms = [
        rows(&|a, b| (db(a, b), turn(a, b).to_degrees())),
        "DB DEG".to_string() + &rows(&|a, b| (db(a, b), turn(a, b).to_degrees())),
        "MAG".to_string() + &rows(&|a, b| (fs_libm::hypot(a, b), turn(a, b).to_degrees())),
        "MAG RAD".to_string() + &rows(&|a, b| (fs_libm::hypot(a, b), turn(a, b))),
        "R_I".to_string() + &rows(&|a, b| (a, b)),
        rows(&|a, b| (db(a, b), turn(a, b).to_degrees())).replace(['(', ',', ')'], " "),
    ];
    let ac = |source: &str, f: f64| {
        let (m, said) = ok(
            source,
            &format!(
                "V1 a 0 AC 1\n{source}\nR1 b 0 1\n.ac list {f:e}\n.options meascplxfmt=cartesian\n\
                 .meas ac re FIND Re(V(b)) AT {f:e}\n.meas ac im FIND Im(V(b)) AT {f:e}\n{OPT}"
            ),
        );
        (m("re"), m("im"), said)
    };
    for t in &forms {
        for f in hz {
            let (re, im, said) = ac(&format!("E1 b 0 FREQ {{V(a)}} = {t}"), f);
            near(t, re, low(f).0, 1e-10);
            near(t, im, low(f).1, 1e-10);
            assert!(!said.contains("FREQ"), "{said}");
        }
    }
    let t = &forms[0];
    let (re, im, _) = ac(&format!("G1 0 b FREQ {{V(a)}} = {t}"), 1e4);
    near("G", re, 0.5, 1e-10);
    near("G", im, -0.5, 1e-10);
    // between two rows, before the first and after the last one: size, phase in degrees
    let two = "E1 b 0 FREQ {V(a)} = (10k,0,0) (1Meg,-40,-90)";
    for (f, m, a) in [
        (1e5, 0.1, -900.0 / 110.0),
        (1e3, 1.0, 0.0),
        (1e7, 0.01, -90.0),
    ] {
        let (re, im, said) = ac(two, f);
        near(two, fs_libm::hypot(re, im), m, 1e-10);
        assert!((turn(re, im).to_degrees() - a).abs() < 1e-9, "{f}: {a}");
        assert_eq!(said.contains("lt:abm:freq:range"), f != 1e5, "{said}");
    }
    // phases folded into +-180 degrees: 170 to -170 is 20 degrees, not -340
    let (re, im, _) = ac("E1 b 0 FREQ {V(a)} = (1k,0,170) (3k,0,-170)", 2e3);
    assert!(re < -0.999_999 && im.abs() < 1e-9, "{re} {im}");
    // a step of exactly 180 degrees is no jump: +90 in the middle, up or down (as LTspice 26)
    for rows in ["(1k,0,0) (10k,0,180)", "(1k,0,180) (10k,0,0)"] {
        let (re, im, _) = ac(&format!("E1 b 0 FREQ {{V(a)}} = {rows}"), 5.5e3);
        assert!(
            re.abs() < 1e-9 && (im - 1.0).abs() < 1e-9,
            "{rows}: {re} {im}"
        );
    }
    // nor is one written 3.1416 rad (180.0004 degrees); half a degree more is one
    for (rows, side) in [
        ("RAD (1k,0,0) (10k,0,3.1416)", 1.0),
        ("RAD (1k,0,3.1416) (10k,0,0)", 1.0),
        ("(1k,0,-0.5) (10k,0,180)", -1.0),
    ] {
        let (re, im, _) = ac(&format!("E1 b 0 FREQ {{V(a)}} = {rows}"), 5.5e3);
        assert!(
            re.abs() < 0.01 && (im - side).abs() < 1e-4,
            "{rows}: {re} {im}"
        );
    }
}

/// At 0 Hz a `FREQ` table is the size of its first row, with the sign of the phase nearer to 0 or
/// 180 degrees; what cannot be used is refused by name.
#[test]
fn a_table_of_the_frequency_at_0_hz_and_refused() {
    let op = |rows: &str| {
        let (m, said) = ok(
            rows,
            &format!(
                "V1 a 0 2\nE1 b 0 FREQ {{V(a)}} = {rows}\nR1 b 0 1\n.dc V1 2 3 1\n\
                 .meas dc b FIND V(b) AT 3\n{OPT}"
            ),
        );
        (m("b"), said.contains("lt:abm:freq:range"))
    };
    for (rows, gain, warned) in [
        ("(0,20,0) (1k,0,0)", 10.0, false),
        ("(1,20,80) (1k,0,0)", 10.0, true),
        ("(1,20,100) (1k,0,0)", -10.0, true),
        ("(1,20,-181) (1k,0,0)", -10.0, true),
        ("(1,20,300) (1k,0,0)", 10.0, true),
        ("R_I (1,-0.5,0) (1k,0,0)", -0.5, true),
    ] {
        let (b, w) = op(rows);
        near(rows, b, 3.0 * gain, 1e-9);
        assert_eq!(w, warned, "{rows}");
    }
    for (rows, card, key) in [
        ("(1,0,0) (1k,0,0)", ".tran 1m", "lt:abm:freq:tran"),
        ("(1,0,0) (1k,0,0) DELAY=1n", ".op", "lt:abm:freq:delay"),
        ("(1,0,0) (1k,0)", ".op", "syntax:abm:freq"),
        ("(1k,0,0) (1,0,0)", ".op", "syntax:abm:freq"),
        ("MAG (1,-1,0) (1k,0,0)", ".op", "syntax:abm:freq"),
        ("", ".op", "syntax:abm:freq"),
    ] {
        let deck = format!("V1 a 0 1\nE1 b 0 FREQ {{V(a)}} = {rows}\nR1 b 0 1\n{card}");
        let e = run(rows, &deck).err().expect(rows);
        assert!(e.contains(key), "{rows}: {e}");
    }
}

/// Between two blocking diodes a node hangs on leakage alone, and beside RS = 3 mOhm rounding
/// decides its voltage. The operating points are found, the current is exact, and a warning names
/// the node; with RS = 0.3 Ohm nothing is said.
#[test]
fn a_node_between_blocking_diodes() {
    for (rs, warned) in [("3m", true), ("0.3", false)] {
        let (m, said) = ok(
            rs,
            &format!(
                "V1 a 0 0\nX1 a b CL\nR1 b 0 1u\n.subckt CL 1 2\nD1 1 3 DZ\nD2 4 3 DZ\n\
                 D3 4 5 DZ\nD4 2 5 DZ\nR1 1 2 8k\n.ends\n\
                 .model DZ D(IS=1e-5 RS={rs} N=1.5 BV=10 IBV=10m CJO=4n)\n.dc V1 0 12 0.1\n\
                 .meas dc i FIND I(V1) AT 8\n.options measdgt=12"
            ),
        );
        near(rs, -m("i"), 8.0 / 8e3 + 1e-5, 1e-6);
        let w = said.contains("core:op:uncertain-node") && said.contains("V(x1.4)");
        assert_eq!(w, warned, "{rs}: {said}");
    }
    // Also at points that ordinary iterations accept. V(4) is V1/2 by symmetry, and the
    // printed uncertainty covers the true error
    for is in ["1e-4", "1e-9"] {
        let (m, said) = ok(
            is,
            &format!(
                "V1 a 0 0\nD1 a 3 DZ\nD2 4 3 DZ\nD3 4 5 DZ\nD4 b 5 DZ\nR8 a b 8k\nR1 b 0 1u\n\
                 .model DZ D(IS={is} RS=1m N=1.5 BV=10 IBV=10m CJO=4n)\n.dc V1 0 12 0.1\n\
                 .meas dc e MAX abs(V(4)-V(a)/2)\n.options measdgt=12"
            ),
        );
        let said = said.split("known only to +-").nth(1).expect("no warning");
        let bound: f64 = said.split(' ').next().unwrap().parse().unwrap();
        assert!(m("e") > 0.05 && m("e") < bound, "{is}: {} {bound}", m("e"));
    }
}

/// `N` at level 1: both bulk junctions are `IS*(exp(v/(N*Vt)) - 1)` (as LTspice 26).
#[test]
fn level_1_junction_slope() {
    let deck = |par: &str| {
        format!(
            "Vb b 0 0.7\nM1 0 0 0 b MM L=2u W=100u\n.model MM NMOS(LEVEL=1 VTO=1 KP=2e-5 IS=1e-14 \
             {par})\n.dc Vb 0.7 0.8 0.1\n.meas dc ib FIND I(Vb) AT 0.7\n{OPT}"
        )
    };
    for n in [1.0, 2.0, 10.0] {
        let (m, _) = ok("N", &deck(&format!("N={n}")));
        let want = 2.0 * (1e-14 * (fs_libm::exp(0.7 / (n * VT)) - 1.0) + 0.7e-12);
        near("N", -m("ib"), want, 1e-6);
    }
    let e = run("N=0", &deck("N=0")).err().unwrap();
    assert!(e.contains("lt:model:MOS1:value:n"), "{e}");
}

/// `.options Thev_Induc=1`: an inductor without Rser has none (as LTspice 26), else 1 mOhm.
#[test]
fn an_inductor_without_default_resistance() {
    for (opt, r) in [("", 1e-3), ("Thev_Induc=0", 1e-3), ("Thev_Induc=1", 0.0)] {
        let (m, _) = ok(
            opt,
            &format!(
                "I1 0 a 1\nL1 a b 1u\nR1 b 0 1\n.dc I1 1 2 1\n.meas dc v FIND V(a,b) AT 1\n\
                 .options {opt}\n{OPT}"
            ),
        );
        assert!((m("v") - r).abs() < 1e-12, "{opt}: {}", m("v"));
    }
}

/// Model parameters that LTspice 26 ignores change nothing here either, and are named.
#[test]
fn ignored_model_parameters() {
    let mos = |par: &str| {
        format!(
            "Vd d 0 1\nM1 d d 0 0 MM L=2u W=100u\n.model MM NMOS(VTO=0.5 KP=2e-5 TOX=50n {par})\n\
             .dc Vd 1 3 1\n.meas dc i FIND I(Vd) AT 3\n{OPT}"
        )
    };
    let d = |par: &str| {
        format!(
            "Vd d 0 0\nD1 0 d DD\n.model DD D(BV=5 {par})\n.dc Vd 5 6 1\n.meas dc i FIND I(Vd) AT 6\n{OPT}"
        )
    };
    for (plain, with, named) in [
        (mos("LEVEL=3"), mos("LEVEL=3 XQC=1"), ""),
        (mos("LEVEL=3"), mos("LEVEL=3 XQC=0.4"), "XQC ignored"),
        (
            mos("LEVEL=3"),
            mos("LEVEL=3 DIOMOD=1 LETA=0 WETA=0 TEMP=0 VDD=0 XPART=0"),
            "DIOMOD LETA WETA TEMP VDD XPART ignored",
        ),
        (mos(""), mos("DIOMOD=1"), "DIOMOD ignored"),
        (d(""), d("TCV=1m TLEV=1 TLEVC=1"), "TCV TLEV TLEVC ignored"),
    ] {
        let ((a, _), (b, said)) = (ok("plain", &plain), ok(named, &with));
        assert_eq!(a("i"), b("i"), "{with}");
        assert_eq!(said.contains("lt:model:param-ignored"), !named.is_empty());
        assert!(said.contains(named), "{said}");
    }
    let e = run("LETA at level 1", &mos("LETA=0")).err().unwrap();
    assert!(e.contains("leta"), "{e}");
}

/// `Rpar=0` and `Rser=0` on a capacitor are as if not there (LTspice 26).
#[test]
fn a_capacitor_with_rpar_0() {
    let deck = |par: &str| {
        format!(
            "V1 a 0 1\nR1 a b 1k\nR2 b 0 1k\nC1 b 0 1u {par}\n.dc V1 1 2 1\n.meas dc v FIND V(b) AT 1"
        )
    };
    let (a, _) = ok("plain", &deck(""));
    let (b, _) = ok("zeros", &deck("Rser=0 Lser=0 Rpar=0 Cpar=0"));
    assert_eq!(a("v"), b("v"));
}

/// An inductor of 0 H is its series resistance (LTspice 26 in `.ac`), and its current can be read.
#[test]
fn an_inductor_of_0_henry() {
    for (par, r) in [("", 1e-3), ("Rser=2", 2.0)] {
        for card in [".dc V1 1 2 1", ".tran 0 1m 0 10u"] {
            let (kind, at) = if card.starts_with(".dc") {
                ("dc", "1")
            } else {
                ("tran", "0.5m")
            };
            let (m, said) = ok(
                card,
                &format!(
                    "V1 a 0 1\nL1 a b 0 {par}\nR1 b 0 1\nC1 b 0 1n\n{card}\n\
                     .meas {kind} i FIND I(L1) AT {at}\n{OPT}"
                ),
            );
            near(par, m("i"), 1.0 / (1.0 + r), 1e-6);
            assert!(said.contains("lt:elem:L:zero"), "{said}");
        }
    }
}

/// `VSWITCH` with `VT` and `VH` is the `SW` switch with these values.
#[test]
fn a_vswitch_with_hysteresis() {
    let deck = |model: &str| {
        format!(
            "V1 c 0 PWL(0 0 1 6 2 0)\nV2 a 0 1\nR1 a b 1\nS1 b 0 c 0 SS\n.model SS {model}\n\
             .tran 0 2 0 1m\n.meas tran up FIND V(c) WHEN V(b)=0.7 FALL=1\n.meas tran dn FIND V(c) WHEN V(b)=0.7 RISE=1\n{OPT}"
        )
    };
    let (v, said) = ok("vswitch", &deck("VSWITCH(RON=1 ROFF=1e6 VT=3 VH=1)"));
    assert!(said.contains("lt:model:VSWITCH:hysteresis"), "{said}");
    let (s, _) = ok("sw", &deck("SW(RON=1 ROFF=1e6 VT=3 VH=1)"));
    assert_eq!((v("up"), v("dn")), (s("up"), s("dn")));
    near("on above VT+VH", v("up"), 4.0, 0.01);
    near("off below VT-VH", v("dn"), 2.0, 0.01);
    for m in [
        "RON=1 ROFF=1e6 VT=3",
        "RON=1 ROFF=1e6 VT=3 VH=-1",
        "RON=1 ROFF=1e6 VT=3 VH=1 VON=2",
    ] {
        let e = run(m, &deck(&format!("VSWITCH({m})"))).err().expect(m);
        assert!(e.contains("lt:model:VSWITCH:v"), "{e}");
    }
}

/// Switch cards of a PSpice file: `VT`/`VH` and `IT`/`IH` with values left out, `TD=0`. The control is a
/// ramp of 6 V (6 A) up and down in 1 s each, so the crossing times are thresholds.
#[test]
fn pspice_switches_with_hysteresis() {
    let deck = |line: &str, model: &str| {
        format!(
            "V1 c 0 PWL(0 -3 1 3 2 -3)\nB1 0 x I=V(c)\nVX x 0 0\nV2 a 0 1\nR1 a b 1k\n{line}\n.model SS {model}\n\
             .tran 0 2 0 1m\n.meas tran up FIND V(c) WHEN V(b)=0.7 FALL=1\n\
             .meas tran dn FIND V(c) WHEN V(b)=0.7 RISE=1\n.meas tran on FIND V(b) AT 1\n\
             .meas tran off FIND V(b) AT 0\n{OPT}"
        )
    };
    const S: &str = "S1 b 0 c 0 SS";
    const W: &str = "W1 b 0 VX SS";
    // (line, model, on above, off below, RON, ROFF)
    for (line, m, up, dn, ron, roff) in [
        (
            S,
            "VSWITCH(RON=10 ROFF=1k VT=1 VH=0.5 TD=0)",
            1.5,
            0.5,
            10.0,
            1e3,
        ),
        (S, "VSWITCH(VT=1 VH=0.5)", 1.5, 0.5, 1.0, 1e12),
        (S, "VSWITCH(RON=10 VT=1)", 1.0, 1.0, 10.0, 1e12),
        (
            W,
            "ISWITCH(RON=10 ROFF=1k IT=1 IH=0.5 TD=0)",
            1.5,
            0.5,
            10.0,
            1e3,
        ),
        (W, "ISWITCH(IT=1)", 1.0, 1.0, 1.0, 1e12),
    ] {
        let (g, said) = ok(&format!("PSpice {m}"), &deck(line, m));
        assert!(said.contains("SWITCH:hysteresis"), "{said}");
        near(m, g("on"), ron / (1e3 + ron), 1e-6);
        near(m, g("off"), roff / (1e3 + roff), 1e-11);
        if roff > 1e6 {
            assert!((g("up") - up).abs() < 0.01, "{m}: {} {up}", g("up"));
            assert!((g("dn") - dn).abs() < 0.01, "{m}: {} {dn}", g("dn"));
        }
    }
    for m in ["VSWITCH(RON=1 VT=3 TD=1u)", "VSWITCH(RON=1 VT=3 VON=2)"] {
        let e = run(&format!("PSpice {m}"), &deck(S, m)).err().expect(m);
        assert!(e.contains(":model:VSWITCH:"), "{e}");
    }
    // without VT the other kind, which no VH and no TD=0 changes; a negative VH means it too
    let kind = |m: &str| {
        let (g, said) = ok("PSpice", &deck(S, m));
        assert!(!said.contains(":hysteresis"), "{said}");
        (["up", "dn", "on", "off"].map(g), said)
    };
    let (full, _) = kind("VSWITCH(RON=1 ROFF=1e6 VON=1 VOFF=0)");
    let (v, _) = kind("VSWITCH(TD=0)");
    assert_eq!(v, full);
    let (v, said) = kind("VSWITCH(VH=1 TD=1u)");
    assert_eq!(v, full);
    assert!(said.contains("VH TD without VT ignored"), "{said}");
    let (full, _) = kind("VSWITCH(RON=10 ROFF=1e5 VON=1.5 VOFF=0.5)");
    let (v, _) = kind("VSWITCH(RON=10 ROFF=1e5 VT=1 VH=-0.5)");
    assert_eq!(v, full);
}

/// Nothing but ROFF lies across an open switch of a PSpice file (P6); LTspice has gmin.
#[test]
fn an_open_switch_of_a_pspice_file_has_no_gmin() {
    for (m, line) in [
        ("VSWITCH(ROFF=1e12 VT=1)", "S1 a b 0 0 SS"),
        ("VSWITCH(ROFF=1e12 VON=2 VOFF=1)", "S1 a b 0 0 SS"),
        ("ISWITCH(ROFF=1e12 IT=1)", "W1 a b VX SS"),
    ] {
        let deck = format!(
            "V1 a 0 1\nVX x 0 0\nRX x 0 1\nR1 b 0 1e12\n{line}\n.model SS {m}\n.dc V1 1 2 1\n\
             .meas dc v FIND V(b) AT 1\n{OPT}"
        );
        near(m, ok(&format!("PSpice {m}"), &deck).0("v"), 0.5, 1e-9);
    }
}

/// `^`, `STP(0)`, `TABLE()` and a coil in a PSpice deck; the same text for
/// LTspice.
#[test]
fn expressions_and_coils_of_a_pspice_deck() {
    let deck = "V1 a 0 2\nVB b 0 3\nVN n 0 0\n.param X={1+(2^3)}\nVP p 0 {X}\nI1 0 m 1\nS1 m 0 a 0 SS\n\
                .model SS VSWITCH(RON={1+(2^3)} ROFF=1e6 VON=1 VOFF=0)\n\
                E1 t 0 TABLE {V(a)^V(b)} = (0,0) (10,10)\nE2 v 0 VALUE={V(a)^V(b)}\n\
                E3 s 0 VALUE={STP(V(n))}\nE4 u 0 VALUE={TABLE(V(a), 4,40, 0,0, 3,3)}\n\
                IL 0 l 1\nL1 l 0 1m\n.dc V1 2 3 1\n.meas dc par FIND V(p) AT 2\n\
                .meas dc model FIND V(m) AT 2\n.meas dc table FIND V(t) AT 2\n\
                .meas dc value FIND V(v) AT 2\n.meas dc stp FIND V(s) AT 2\n\
                .meas dc points FIND V(u) AT 2\n.meas dc coil FIND V(l) AT 2\n.options measdgt=12";
    let (ps, _) = ok("PSpice", deck);
    let (lt, _) = ok("a deck", deck);
    for (n, p, l) in [
        ("par", 9.0, 1.0),
        ("model", 9.0, 1.0),
        ("table", 8.0, 0.0),
        ("value", 8.0, 8.0),
        ("stp", 1.0, 0.0),
        ("points", 2.0, 40.0),
        ("coil", 0.0, 1e-3),
    ] {
        assert!((ps(n) - p).abs() < 2e-5, "PSpice {n}: {} {p}", ps(n));
        assert!((lt(n) - l).abs() < 2e-5, "LTspice {n}: {} {l}", lt(n));
    }
}

/// A part with two leads from a library written for PSpice, in an ordinary deck: only its channel of 4 mOhm
/// is there, and a notice says so. The same library without the word: LTspice's 1 mOhm for each lead.
#[test]
fn coils_of_a_pspice_library_in_an_ordinary_deck() {
    let part = |head: &str| {
        let d = TempDir::new("vendor_leads");
        let lib = format!("* {head}\n.subckt part d s\nLD d a 1n\nR1 a b 4m\nLS b s 0.5n\n.ends\n");
        std::fs::write(d.path().join("part.lib"), lib).unwrap();
        let deck = "* a deck\n.include part.lib\nI1 0 d 1\nX1 d 0 part\n.op\n.end\n";
        std::fs::write(d.path().join("t.net"), deck).unwrap();
        let out = Command::new(fs_spec::bin_exe!("fastspice"))
            .current_dir(d.path())
            .args(["-b", "t.net"])
            .output_timeout()
            .expect("run fastspice");
        assert!(out.status.success());
        let log = fs_out::log::decode_log(&std::fs::read(d.path().join("t.log")).unwrap());
        let v = log.lines().find_map(|l| l.strip_prefix("V(d)")).unwrap();
        let v: f64 = v.split_whitespace().next().unwrap().parse().unwrap();
        let said = String::from_utf8_lossy(&out.stderr).into_owned() + &log;
        (
            v,
            said.contains("2 coil(s) of PSpice library files have no Rser="),
        )
    };
    let (v, said) = part("PSpice Model");
    assert!((v - 4e-3).abs() < 1e-8 && said, "{v} {said}");
    let (v, said) = part("Model");
    assert!((v - 6e-3).abs() < 1e-8 && !said, "{v} {said}");
}

/// Powers of a PSpice deck go from left to right and have the size of the base, in `.PARAM`
/// and at run time; `^` between two conditions is the exclusive or.
#[test]
fn powers_of_a_pspice_deck() {
    let cases = [
        ("-V(b)^2", "-(2)^2", 4.0),
        ("-V(b)**2", "-(2)**2", 4.0),
        ("V(b)^V(c)^2", "2^3^2", 64.0),
        ("V(b)**V(c)**2", "2**3**2", 64.0),
        ("2*V(c)^2", "2*3^2", 18.0),
        ("V(n)**3", "(-2)**3", 8.0),
        ("V(n)^V(c)", "(-2)^3", 8.0),
        ("V(z)**V(z)", "0**0", 0.0),
        ("V(z)^0", "0^0", 0.0),
        ("V(b)^V(z)", "2^0", 1.0),
        ("PWR(V(z),V(z))", "PWR(0,0)", 0.0),
        ("PWRS(V(z),V(z))", "PWRS(0,0)", 0.0),
        ("PWR(V(n),V(c))", "PWR(-2,3)", 8.0),
        ("PWRS(V(n),V(c))", "PWRS(-2,3)", -8.0),
        ("if((V(b)>1)^(V(c)>1),1,0)", "if((2>1)^(3>1),1,0)", 0.0),
        ("if((V(b)>1)^(V(c)>5),1,0)", "if((2>1)^(3>5),1,0)", 1.0),
    ];
    let mut deck = String::from("VB b 0 2\nVC c 0 3\nVN n 0 -2\nVZ z 0 0\n");
    for (k, (run, par, _)) in cases.iter().enumerate() {
        deck += &format!(
            "E{k} e{k} 0 VALUE={{{run}}}\n.param P{k}={{{par}}}\n\
             VP{k} g{k} 0 {{P{k}}}\n.meas dc r{k} FIND V(e{k}) AT 2\n.meas dc p{k} FIND V(g{k}) AT 2\n"
        );
    }
    let (m, _) = ok("PSpice", &format!("{deck}.dc VB 2 3 1"));
    for (k, (run, par, want)) in cases.iter().enumerate() {
        near(run, m(&format!("r{k}")), *want, 1e-9);
        near(par, m(&format!("p{k}")), *want, 1e-9);
    }
}

/// The coil's `IC=` is its current in the operating point, with nothing beside it: 1 V - 1 kOhm x
/// 0.2 mA = 0.8 V, then 1 mA - 0.8 mA exp(-t/1 ms). Without a current, 1 MOhm behind the coil stays at 0.
#[test]
fn a_coil_with_ic_in_a_pspice_deck() {
    let deck = "V1 a 0 1\nR1 a d 1k\nL1 d 0 1 IC=0.2m\nL2 a o 1u IC=0\nR2 o 0 1Meg\n.tran 0 2m 0 2u\n\
                .meas tran v FIND V(d) AT 0\n.meas tran o FIND V(o) AT 0\n\
                .meas tran i FIND I(L1) AT 1m\n.options measdgt=12";
    let (m, _) = ok("PSpice", deck);
    near("V(d)", m("v"), 0.8, 1e-7);
    assert!(m("o").abs() < 1e-5, "{}", m("o"));
    near("I(L1)", m("i"), 7.056_964e-4, 1e-5);
}

/// An ideal coil across a voltage source has no operating point: a warning names it, and the current
/// rises from 0 with V/L. Alone, `.op` is refused.
#[test]
fn a_coil_across_a_source_in_a_pspice_deck() {
    let deck = "V1 a 0 1\nL1 a 0 1u\n";
    let tran = format!("{deck}.tran 0 100n\n.meas tran i FIND I(L1) AT 50n\n.options measdgt=9");
    let (m, said) = ok("PSpice", &tran);
    assert!(
        said.contains("core:op:skipped") && said.contains("i(l1)"),
        "{said}"
    );
    near("the ramp", m("i"), 0.05, 1e-6);
    let e = run("PSpice", &format!("{deck}.op")).err().expect(".op");
    assert!(e.contains("i(l1)"), "{e}");
}

/// `OFF` on a diode is a hint for the start: accepted, no other result.
#[test]
fn a_diode_with_off() {
    let deck = |off: &str| {
        format!(
            "V1 a 0 1\nR1 a b 1k\nD1 b 0 DD {off}\n.model DD D(IS=1e-12)\n.dc V1 1 2 1\n\
             .meas dc v FIND V(b) AT 1"
        )
    };
    let ((a, _), (b, _), (c, _)) = (
        ok("", &deck("")),
        ok("off", &deck("OFF")),
        ok("", &deck("2 OFF")),
    );
    assert_eq!(a("v"), b("v"));
    assert!(c("v") < b("v"), "the area stays");
}

/// `dtemp=0` on a BSIM3 line changes nothing; another value is refused.
#[test]
fn bsim3_dtemp_of_0() {
    let deck = |par: &str| {
        format!(
            "Vd d 0 1\nM1 d d 0 0 MM L=1u W=10u {par}\n.model MM NMOS(LEVEL=8 VTH0=0.5)\n.dc Vd 1 2 1\n\
             .meas dc i FIND I(Vd) AT 1"
        )
    };
    let ((a, _), (b, _)) = (ok("", &deck("")), ok("0", &deck("dtemp=0.0")));
    assert_eq!(a("i"), b("i"));
    let e = run("5", &deck("dtemp=5")).err().unwrap();
    assert!(e.contains("lt:inst:BSIM3:temp"), "{e}");
}

/// Brackets around the first parameters of a model only: read as blanks.
#[test]
fn a_model_with_brackets_around_a_part() {
    let deck = |model: &str| {
        format!(
            "Vd d 0 1\nM1 d d 0 0 MM L=2u W=10u\n.model MM NMOS {model}\n.dc Vd 1 2 1\n\
             .meas dc i FIND I(Vd) AT 1\n{OPT}"
        )
    };
    let (a, _) = ok("plain", &deck("LEVEL=3 VTO=0.5 KP=3e-5 THETA=0.1"));
    let (b, _) = ok("part", &deck("(LEVEL=3 VTO=0.5)\n+ KP=3e-5\n+ THETA=0.1"));
    assert_eq!(a("i"), b("i"));
}

/// `RG` and `RB` at level 1: a resistor `R/M` at the gate and at the bulk pin (as LTspice 26).
#[test]
fn level_1_gate_and_bulk_resistances() {
    let deck = |par: &str, gate: &str, bulk: &str| {
        format!(
            "Vd d 0 5\nVg g0 0 3 AC 1\nVb b0 0 -0.7 AC 1\n{gate}\n{bulk}\nM1 d g 0 b MM L=2u W=1000u M=2\n\
             .model MM PMOS(LEVEL=1 VTO=-1 KP=2e-5 CGSO=1u CGDO=1u CJ=1m IS=1e-14{par})\n\
             .options meascplxfmt=cartesian\n.ac list 10Meg\n.meas ac g FIND Re(I(Vg)) AT 10Meg\n\
             .meas ac b FIND Re(I(Vb)) AT 10Meg\n{OPT}"
        )
    };
    let (wg, wb) = ("Vw g0 g 0", "Vx b0 b 0");
    let (m, _) = ok("RG RB", &deck(" RG=20 RB=50", wg, wb));
    let (r, _) = ok("resistors", &deck("", "Rw g0 g 10", "Rx b0 b 25"));
    let (none, _) = ok("none", &deck("", wg, wb));
    for key in ["g", "b"] {
        near(key, m(key), r(key), 1e-6);
        assert!(
            (none(key) / m(key) - 1.0).abs() > 0.01,
            "{key} does something"
        );
    }
    let e = run("RG<0", &deck(" RG=-1", wg, wb)).err().unwrap();
    assert!(e.contains("lt:model:MOS1:value:rg"), "{e}");
}

/// `params:` with pairs of name and value without `=`; a name without a value stays an error.
#[test]
fn subcircuit_parameters_without_equal_signs() {
    let deck = |par: &str, x: &str| {
        format!(
            "V1 a 0 1\nX1 a 0 S {x}\n.subckt S a b params:{par}\nR1 a b {{N*Ue+k}}\n.ends\n\
             .dc V1 1 2 1\n.meas dc i FIND I(V1) AT 1\n{OPT}"
        )
    };
    let all = "\n+ N 10\n+ Ue 2e-1\n+ k {2*2} q=3";
    for (x, r) in [("", 6.0), ("N=20", 8.0)] {
        let (m, said) = ok("pairs", &deck(all, x));
        near(x, -m("i"), 1.0 / r, 1e-9);
        assert!(said.contains("sx:subckt:param-without-equal"), "{said}");
    }
    for bad in [" N 10 Ue k=4", " N 10 20 Ue=1 k=4", " N Ue k"] {
        let e = run(bad, &deck(bad, "")).err().expect(bad);
        assert!(e.contains("syntax:subckt-param"), "{e}");
    }
}

/// `table[pairs](x)` is `table(x, pairs)`, also over several lines and beside other factors.
#[test]
fn a_table_with_square_brackets() {
    let deck = |b: &str| {
        format!(
            "V1 a 0 1\nB1 b 0 V={b}\n.dc V1 -2 3 0.5\n.meas dc s INTEG V(b)\n.meas dc v FIND V(b) AT 1.5\n{OPT}"
        )
    };
    let (a, _) = ok("round", &deck("table(V(a)*2, -1,-3, 1,2, 4,2.6)*3"));
    let (b, _) = ok(
        "square",
        &deck("\n+ Table[\n+ -1, -3,\n+ 1, 2, 4, 2.6]\n+ (V(a)*2) * 3"),
    );
    assert_eq!((a("s"), a("v")), (b("s"), b("v")));
    near("inside", b("v"), 7.2, 1e-9);
    for bad in [
        "table[1,2,3,4]",
        "table[1,2(V(a))",
        "V[a]",
        "2]",
        "table[](V(a))",
    ] {
        let e = run(bad, &deck(bad)).err().expect(bad);
        assert!(e.contains("syntax:expr"), "{bad}: {e}");
    }
}

/// The steps after a pseudo transient that gave up solve the DC circuit, not the one of the
/// transient at 0 s, where a swept source has its card's value and a pulse source its pulse. Two
/// equal diodes in series beside 7 kOhm: `V = 2*(N*Vt*ln(I/IS + 1) + I*RS)`.
#[test]
fn the_last_steps_solve_the_dc_circuit() {
    let deck = |v1: &str, card: &str| {
        format!(
            "V1 a 0 {v1}\nR2 b 0 1u\nD1 a m DZ\nD2 m b DZ\nR1 a b 7k\n\
             .model DZ D(IS=1e-5 RS=6.7m N=1.5 BV=10.44 IBV=10m CJO=4n)\n{card}\n\
             .options measdgt=12 numdgt=12 reltol=1e-6"
        )
    };
    let (m, said) = ok(
        "sweep",
        &deck(
            "0",
            ".dc V1 -12.4 1 0.4\n.meas dc v FIND V(a) AT 0.8\n.meas dc i FIND I(V1) AT 0.8\n\
             .meas dc w FIND V(a) AT -1.6",
        ),
    );
    near("V(a)", m("v"), 0.8, 1e-9);
    near("V(a) below 0", m("w"), -1.6, 1e-9);
    let i = -m("i") - 0.8 / 7e3;
    let v = 2.0 * (1.5 * VT * fs_libm::log(i / 1e-5 + 1.0) + i * 6.7e-3);
    near("the two diodes", v, 0.8, 1e-5);
    assert!(said.contains("core:op:uncertain-node"), "{said}");

    let (m, _) = ok(
        "pulse",
        &deck(
            "-1.6 PULSE(5 6 1 1u 1u 1 2)",
            ".op\n.meas op v max V(a)\n.meas op i max I(V1)",
        ),
    );
    near(".op", m("v"), -1.6, 1e-9);
    near(".op, IS + V/7k", m("i"), 1.6 / 7e3 + 1e-5, 1e-6);
}

/// `PBSW` of a level 3 MOSFET: the sidewall capacitance `CJSW*PD*(1 + V/PBSW)^-MJSW` in a PSpice file,
/// with PB in any other. The drain rises with 4 V/us.
#[test]
fn level_3_sidewall_potential_in_a_pspice_file() {
    let deck = |par: &str| {
        format!(
            "VD d 0 PULSE(0 4 0 1u 1u 1 2)\nM1 d 0 0 0 MN L=10u W=10u PD=1m AD=1n\n\
             .model MN NMOS(LEVEL=3 VTO=5 CJSW=1n MJSW=0.33 CJ=1m MJ=0.4 PB=0.8{par})\n\
             .tran 0 1u 0 1n\n.meas tran a FIND I(VD) AT 0.25u\n.meas tran b FIND I(VD) AT 0.75u\n{OPT}"
        )
    };
    let c = |v: f64, sw: f64| {
        1e-12 * (fs_libm::pow(1.0 + v / sw, -0.33) + fs_libm::pow(1.0 + v / 0.8, -0.4))
    };
    for (title, par, sw) in [
        ("PSpice", " PBSW=0.5", 0.5),
        ("PSpice", " PBSW=1.2", 1.2),
        ("PSpice", "", 0.8),
        ("other", " PBSW=0.5", 0.8),
    ] {
        let (m, _) = ok(title, &deck(par));
        near(par, -m("a"), 4e6 * c(1.0, sw), 1e-4);
        near(par, -m("b"), 4e6 * c(3.0, sw), 1e-4);
    }
    // forward: the power law up to FC*PBSW = 0.4 V, then its tangent (level 3, IS = 1e-20 A)
    let deck = "VD d 0 PULSE(0 -0.6 0 0.6u 1u 1 2)\nM1 d 0 0 0 MN L=1u W=1u PD=1m\n\
                .model MN NMOS(LEVEL=3 VTO=5 CJSW=1n MJSW=0.33 PB=0.5 PBSW=0.8 FC=0.5 IS=1e-20)\n\
                .tran 0 0.6u 0 0.5n\n.meas tran a FIND I(VD) AT 0.3u\n.meas tran b FIND I(VD) AT 0.5u\n\
                .options measdgt=12 reltol=1e-7 numdgt=12 gmin=1e-18";
    let (m, _) = ok("PSpice", deck);
    let a = 1e-12 * fs_libm::pow(1.0 - 0.3 / 0.8, -0.33);
    let knee = 1e-12 * fs_libm::pow(0.5, -0.33);
    let b = knee * (1.0 + 0.33 / (0.8 * 0.5) * (0.5 - 0.4));
    near("below the knee", m("a"), 1e6 * a, 1e-3);
    near("above it", m("b"), 1e6 * b, 1e-3);
}

const L17: &str = "KP=12 LAMBDA=0.01 RS=0.02 RD=0.05 TC1RD=0.008 TC2RD=2e-5 CGSO=600p CBD=300p \
     CGDMAX=1.5n CGDMIN=40p XG1CGD=0.1 XG2CGD=0.45 VTCGD=1.2 RG=3 \
     LIMIT(VDS)=(*, 55))";

/// Level 17, a gate driven by 5 mA with 8 Ohm at 24 V in the drain: V(g) and V(d) at five times and
/// two crossings against LTspice 26.2.1 on a level 1 MOSFET with a resistor in the drain (RD at the
/// temperature) and `C Q=` with the integrated formula between gate and inner drain.
/// The difference is that of the time steps: 1e-4 here, 1e-3 with 2 ns.
#[test]
fn level_17_gate_charge() {
    let want_n27 = [
        3.67188648924,
        13.8830220085,
        3.93003056823,
        2.5514572199,
        6.65403665849,
        0.281574772929,
        11.5941846251,
        0.237845726522,
        16.386808412,
        0.227027059699,
        8.5639173379e-07,
        1.60297256897e-06,
    ];
    let want_n100 = [
        3.67374813331,
        13.937343983,
        3.9706013902,
        2.71269199631,
        6.67104116027,
        0.407964409397,
        11.6011486484,
        0.349894321424,
        16.3910205804,
        0.335257363987,
        8.59492643648e-07,
        1.63593748805e-06,
    ];
    let want_p100 = [
        -3.65581195467,
        -13.831618561,
        -3.95037309677,
        -2.67790457948,
        -6.67076943591,
        -0.407364313799,
        -11.6012162607,
        -0.34979295047,
        -16.3911277551,
        -0.335216249738,
        8.56335382922e-07,
        1.62922462814e-06,
    ];
    // an old card says LEVEL=7
    for (ty, s, level, temp, want) in [
        ("NMOS", "", 17, 27, want_n27),
        ("NMOS", "", 7, 100, want_n100),
        ("PMOS", "-", 17, 100, want_p100),
    ] {
        let mut deck = format!(
            "VD dd 0 {s}24\nRL dd d 8\nIG 0 g PULSE(0 {s}5m 100n 1n 1n 8u 20u)\nRP g 0 1e5\n\
             M1 d g 0 0 MX\n.model MX {ty}(LEVEL={level} VTO={s}3.2 {L17}\n.temp {temp}\n\
             .tran 0 8u 0 0.2n\n.options reltol=1e-6 abstol=1e-13 chgtol=1e-17 measdgt=12 numdgt=12\n\
             .meas tran t1 FIND time WHEN V(d)={s}12\n.meas tran t2 FIND time WHEN V(d)={s}2\n"
        );
        for (k, t) in ["0.8u", "1.5u", "3u", "5u", "7u"].iter().enumerate() {
            deck +=
                &format!(".meas tran g{k} FIND V(g) AT {t}\n.meas tran d{k} FIND V(d) AT {t}\n");
        }
        let (get, said) = ok("level 17", &deck);
        assert!(said.contains("LIMIT(VDS)=(*, 55) is not checked"), "{said}");
        let names = [
            "g0", "d0", "g1", "d1", "g2", "d2", "g3", "d3", "g4", "d4", "t1", "t2",
        ];
        for (n, w) in names.iter().zip(want) {
            eprintln!("{ty} {temp} {n}: {} {w}", get(n));
            near(&format!("{ty} {temp} {n}"), get(n), w, 2e-4);
        }
    }
}

/// Level 17 in `.ac`: the capacitance between drain and gate against the published formula (values
/// from Python).
#[test]
fn level_17_capacitance() {
    let want = [
        (0, 5.351118972032632e-10),
        (3, 2.5742392866606425e-10),
        (10, 1.2424041731117408e-10),
        (25, 7.575833922631268e-11),
        (60, 5.5267293884876436e-11),
    ];
    let mut deck = String::new();
    for (v, _) in want {
        deck += &format!(
            "VD{v} d{v} 0 {v} AC 1\nVG{v} g{v} 0 0\nM{v} d{v} g{v} 0 0 MX\n\
             .meas ac c{v} FIND Im(I(VG{v}))/(2*pi*1000) AT 1000\n"
        );
    }
    let (get, _) = ok(
        "level 17 .ac",
        &format!(
            "{deck}.model MX NMOS(LEVEL=17 VTO=3.2 {L17}\n.ac list 1000\n{OPT} meascplxfmt=cartesian"
        ),
    );
    for (v, c) in want {
        eprintln!("Cgd at Vds = {v}: {} {c}", get(&format!("c{v}")));
        near(
            &format!("Cgd at Vds = {v}"),
            get(&format!("c{v}")).abs(),
            c,
            1e-4,
        );
    }
}
