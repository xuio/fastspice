//! SIMPLIS primitives in the ordinary engine. Every
//! number is a closed form of the maker's reference, not a stored result.

#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

/// Runs a deck in the SIMPLIS dialect: the values of its `.meas` lines and what it said, or the
/// refusal.
fn run(deck: &str) -> Result<(impl Fn(&str) -> f64 + use<>, String), String> {
    run_with(deck, &[])
}

fn run_with(
    deck: &str,
    env: &[(&str, &str)],
) -> Result<(impl Fn(&str) -> f64 + use<>, String), String> {
    let text = format!("*?@ Start SIMPLIS\n{deck}\n.options measdgt=12 numdgt=12");
    run_file(&text, env)
}

fn run_file(
    text: &str,
    env: &[(&str, &str)],
) -> Result<(impl Fn(&str) -> f64 + use<>, String), String> {
    let d = TempDir::new("simplis");
    let text = format!("* t\n{text}\n.end\n");
    std::fs::write(d.path().join("t.net"), text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args(["-b", "t.net"])
        .envs(env.iter().copied())
        .output_timeout()
        .expect("run fastspice");
    let said = String::from_utf8_lossy(&out.stderr).into_owned();
    if !out.status.success() {
        return Err(said);
    }
    let log = fs_out::log::decode_log(&std::fs::read(d.path().join("t.log")).unwrap());
    let get = move |name: &str| {
        log.lines()
            .find_map(|l| {
                let l = l.strip_prefix(name)?;
                if l.starts_with('=') {
                    Some(l)
                } else {
                    l.strip_prefix(": ")
                }
            })
            .and_then(|l| l.split_once('='))
            .and_then(|(_, v)| {
                // the real part of a complex value
                let v = v.split_whitespace().next()?.trim_start_matches('(');
                v.split(',').next()?.parse().ok()
            })
            .unwrap_or_else(|| panic!("no {name} in {log}"))
    };
    Ok((get, said))
}

/// Runs `deck` for 10 us and compares `(what, time in us, value)`.
fn check(deck: &str, want: &[(&str, f64, f64)], tol: f64) {
    let mut text = format!("{deck}\n.tran 0 10u 0 5n");
    for (i, (what, t, _)) in want.iter().enumerate() {
        text += &format!("\n.meas tran m{i} FIND {what} AT {t}u");
    }
    let (get, _) = run(&text).unwrap_or_else(|e| panic!("{deck}\n{e}"));
    for (i, (what, t, v)) in want.iter().enumerate() {
        let x = get(&format!("m{i}"));
        assert!((x - v).abs() <= tol, "{what} at {t}u: {x}, not {v}\n{deck}");
    }
}

fn refused(deck: &str, key: &str) {
    let e = run(&format!("{deck}\n.tran 0 1u")).err();
    let e = e.unwrap_or_else(|| panic!("not refused: {deck}"));
    assert!(e.contains(key), "{key} not in: {e}");
}

/// The waveforms by the formulas of the reference, with a delay before and after the start.
#[test]
fn sources_follow_the_formulas_of_the_reference() {
    let ts = [0.03, 0.6, 1.8, 2.6, 4.1, 6.2, 8.6]; // no edge at a multiple of 0.1
    let t0 = 5.0; // period in us
    type Shape = fn(f64) -> f64;
    let shapes: [(&str, Shape); 4] = [
        ("SAW", |x| x),
        (
            "TRI",
            |x| if x < 0.35 { x / 0.35 } else { (1.0 - x) / 0.65 },
        ),
        ("PUL", |x| if x < 0.35 { 1.0 } else { 0.0 }),
        ("SQU", |x| if x < 0.5 { 1.0 } else { 0.0 }),
    ];
    for (kind, shape) in shapes {
        let ratio = if matches!(kind, "TRI" | "PUL") {
            "DRATIO=0.35"
        } else {
            ""
        };
        for delay in [1.0, 0.0, 12.0, -1.0, -7.5] {
            for off in [true, false] {
                let word = if off { "YES" } else { "NO" };
                let deck = format!(
                    "V1 1 0 {kind} V1=-1 V2=3 FREQ=200k {ratio} DELAY={delay}u OFF_UNTIL_DELAY={word}\n\
                     R1 1 0 1k\nI2 0 2 {kind} V1=-1 V2=3 FREQ=200k {ratio} DELAY={delay}u \
                     OFF_UNTIL_DELAY={word} IDLE_IN_POP=YES\nR2 2 0 1"
                );
                let value = |t: f64| {
                    let x = ((t - delay) / t0).rem_euclid(1.0);
                    if off && t < delay {
                        -1.0
                    } else {
                        -1.0 + 4.0 * shape(x)
                    }
                };
                let mut want = Vec::new();
                for t in ts {
                    want.extend([("V(1)", t, value(t)), ("V(2)", t, value(t))]);
                }
                check(&deck, &want, 1e-5);
            }
        }
    }
    let tau = std::f64::consts::TAU;
    for (kind, delay, off) in [
        ("SIN", 1.0, true),
        ("SIN", 1.0, false),
        ("SIN", -2.0, true),
        ("COS", 1.3, false),
        ("COS", 0.0, true),
    ] {
        let word = if off { "YES" } else { "NO" };
        // the delay as a time and as degrees of the period
        for d in [
            format!("TDELAY={delay}u"),
            format!("PDELAY={}", delay * 72.0),
        ] {
            let deck = format!(
                "V1 1 0 {kind} VOFFSET=0.7 APEAK=2.5 FREQ=200k {d} OFF_UNTIL_DELAY={word} \
                 DAMP_COEF=130k\nR1 1 0 1k"
            );
            let value = |t: f64| {
                if off && t < delay {
                    return 0.7;
                }
                let a = tau * 0.2 * (t - delay);
                let s = if kind == "SIN" { a.sin() } else { a.cos() };
                0.7 + 2.5 * (-0.13 * (t - delay)).exp() * s
            };
            check(&deck, &ts.map(|t| ("V(1)", t, value(t))), 1e-3);
        }
    }
    // EXP falls from the value reached at DELAY_F, not from V2
    for (tr, tf) in [(1.0, 2.0), (3.0, 0.5), (0.0, 1.0), (2.0, 0.0)] {
        let deck = format!(
            "V1 1 0 EXP V1=-1 V2=4 DELAY_R=1u DELAY_F=5u TAU_R={tr}u TAU_F={tf}u\nR1 1 0 1k\n\
             I2 0 2 EXP V1=-1 V2=4 DELAY_R=1u DELAY_F=5u TAU_R={tr}u TAU_F={tf}u\nR2 2 0 1"
        );
        let decay = |t: f64, tau: f64| if tau > 0.0 { (-t / tau).exp() } else { 0.0 };
        let rise = |t: f64| 4.0 - 5.0 * decay(t - 1.0, tr);
        let value = |t: f64| match t {
            t if t < 1.0 => -1.0,
            t if t < 5.0 => rise(t),
            t => -1.0 + (rise(5.0) + 1.0) * decay(t - 5.0, tf),
        };
        let mut want = Vec::new();
        for t in ts {
            want.extend([("V(1)", t, value(t)), ("V(2)", t, value(t))]);
        }
        check(&deck, &want, 1e-3);
    }
    // PWL with a jump
    check(
        "V1 1 0 PWL NSEG=4 X0=1u Y0=2 X1=3u Y1=4 X2=3u Y2=-1 X3=5u Y3=0 X4=6u Y4=7\nR1 1 0 1k",
        &[
            ("V(1)", 0.5, 2.0),
            ("V(1)", 2.0, 3.0),
            ("V(1)", 4.0, -0.5),
            ("V(1)", 5.5, 3.5),
            ("V(1)", 9.0, 7.0),
        ],
        1e-6,
    );
}

/// `PUL` with edges: `T_RISE`, then `PWIDTH` at V2, then `T_FALL`, at every place of the period.
#[test]
fn a_pulse_with_edges() {
    let ts = [0.03, 0.6, 1.8, 2.6, 4.1, 6.2, 8.6];
    // rise, width, fall of a period of 5 us
    for (r, w, f) in [
        (0.0, 1.5, 0.0),
        (1.0, 1.5, 0.5),
        (0.5, 2.5, 2.0),
        (0.0, 1.0, 1.0),
    ] {
        for delay in [0.0, 1.0, 1.85, 2.25, 4.45, 12.0, -0.35] {
            for off in [true, false] {
                let word = if off { "YES" } else { "NO" };
                let deck = format!(
                    "V1 1 0 PUL V1=-1 V2=3 FREQ=200k T_RISE={r}u T_FALL={f}u PWIDTH={w}u \
                     DELAY={delay}u OFF_UNTIL_DELAY={word}\nR1 1 0 1k"
                );
                let value = |t: f64| {
                    let x = (t - delay).rem_euclid(5.0);
                    let up = match x {
                        _ if off && t < delay => 0.0,
                        x if x < r => x / r,
                        x if x < r + w => 1.0,
                        x if x < r + w + f => (r + w + f - x) / f,
                        _ => 0.0,
                    };
                    -1.0 + 4.0 * up
                };
                check(&deck, &ts.map(|t| ("V(1)", t, value(t))), 1e-5);
            }
        }
    }
    refused(
        "V1 1 0 PUL V1=0 V2=1 FREQ=1MEG T_RISE=0.5u T_FALL=0.1u PWIDTH=0.5u DELAY=0 \
         OFF_UNTIL_DELAY=NO\nR1 1 0 1k",
        "have to fit into the period",
    );
}

/// F and H by the current of a resistor, of a switch and of a resistor of straight lines, with
/// and without `!`; the model as `MODEL=`.
#[test]
fn the_current_of_any_element_controls() {
    // 2 V: R1 1 mA; R2 of 0.5 mS up to 1 V and 2 mS above: 2.5 mA; S1 closed, 10 + 990 Ohm: 2 mA
    let deck = "V1 1 0 DC 2\nR1 1 0 2k\n\
                !R2 1 0 MODEL=lines IC=1\n\
                .model lines VPWLR NSEG=2 X0=0 Y0=0 X1=1 Y1=0.5m X2=2 Y2=2.5m\n\
                S1 1 2 1 0 IC=CLOSE MODEL=sw\nR3 2 0 990\n\
                .model sw VCSW RON=10 ROFF=1G TH=1 HYSTWD=0.1 LOGIC=POS\n\
                F1 0 3 R1 2\nR4 3 0 1k\nH1 4 0 !R2 {2*500}\nR5 4 0 1k\n\
                F2 0 5 !S1 1\nR6 5 0 1k\n\
                Q1 1 8 1 0 IC=CLOSE MODEL=q\nR8 8 0 990\nF3 0 9 Q1 1\nR9 9 0 1k\n\
                .model q VCQPOS VSAT=0.5 RSAT=10 ROFF=1G GAIN=1 TH=1 HYSTWD=0.1 LOGIC=POS LEVEL=1\n\
                S2 1 10 S1 IC=OPEN MODEL=by\nR10 10 0 1k\n\
                .model by ICSW RON=1k ROFF=1G TH=1m HYSTWD=0.1m LOGIC=POS\n\
                H2 6 0 V1 1k\nR7 6 0 1k";
    let want = [
        ("V(3)", 5.0, 2.0),
        ("V(4)", 5.0, 2.5),
        ("V(5)", 5.0, 2.0),
        ("V(9)", 5.0, 1.5),  // Q1: (2 V - 0.5 V) / 1 kOhm
        ("V(10)", 5.0, 1.0), // S2 by the 2 mA of S1
        ("V(6)", 5.0, -8.0), // all together
    ];
    check(deck, &want, 1e-6);
    // inside a body: the element of the same instance
    check(
        "V1 1 0 DC 3\nX1 1 7 s\nX2 1 8 s\nR8 7 0 1k\nR9 8 0 2k\n\
         .subckt s a b\n!R1 a 0 MODEL=lines\nF1 0 b !R1 1\n\
         .model lines VPWLR NSEG=2 X0=0 Y0=0 X1=1 Y1=1m X2=2 Y2=2m\n.ends",
        &[("V(7)", 5.0, 3.0), ("V(8)", 5.0, 6.0)],
        1e-6,
    );
}

/// The spelling of finished netlists: `SUBCKT=` on an X line, the control of a switch with its
/// kind and number before the nodes, the words of a delay.
#[test]
fn the_spelling_of_netlists() {
    let deck = |more: &str, gate: &str, control: &str| {
        format!(
            "V1 1 0 DC 6\nV2 2 0 PWL NSEG=1 X0=0 Y0=0 X1=10u Y1=10\nX$U1 1 2 3 4 SUBCKT=part\n\
             .subckt part a c out g\n\
             S1 cntl_var_type={control} num_cntl_items=2 a out c 0 MODEL=SW IC=OPEN\nR1 out 0 100\n\
             .model SW VCSW RON=20 ROFF=1G TH=4 HYSTWD=1 LOGIC=POS {more}\n\
             !D1 g 0 c c MODEL=AG IC=0\nR2 g 0 1Meg\n\
             .model AG AND2 {PINS} TH=6 LOGIC=POS {gate}\n.ends"
        )
    };
    let none = "DELAY=0.0 DELAY_TYPE=TRANSPORT ALWAYS_DELAY=YES";
    let late = "DELAY=1.5u DELAY_TYPE=TRANSPORT ALWAYS_DELAY=YES";
    // closed from 4.5 V on; the gate from 6.5 V on, 1.5 us later
    let want = [
        ("V(3)", 4.45, 0.0),
        ("V(3)", 4.55, 5.0),
        ("V(4)", 7.95, 0.0),
        ("V(4)", 8.05, HIGH),
    ];
    check(&deck(none, late, "N"), &want, 1e-4);
    check(&deck("DELAY=0 DELAY_TYPE=INERTIAL", late, "n"), &want, 1e-4);
    refused(&deck(late, none, "N"), "sx:prim:vcsw:delay");
    refused(&deck(none, none, "V"), "sx:prim:vcsw:cntl_var_type");
    let other = late.replace("TRANSPORT", "INERTIAL");
    refused(&deck(none, &other, "N"), "sx:prim:and2:delay_type");
}

/// A `.model` in a branch of `.IF` belongs to the instances that take the branch; the other branch
/// may define the same name, and a part looks further out when its branch defines none.
#[test]
fn a_model_in_a_branch_belongs_to_the_instance() {
    let sw = "VCSW ROFF=1G TH=4 HYSTWD=1 LOGIC=POS";
    let deck = |body: &str| {
        format!(
            "V1 1 0 DC 12\nX1 1 2 P vars: k=1\nX2 1 3 P vars: k=2\nX3 1 4 P vars: k=3\n\
             .model SW {sw} RON=500\n.subckt P a b vars: k=0\n{body}\n\
             S1 a b a 0 SW IC=CLOSE\nR1 b 0 100\n.ends"
        )
    };
    let models = format!(
        ".var r={{k*50}}\n.if {{k<3}}\n.if {{k==1}}\n.model SW {sw} RON={{r}}\n.else\n\
         .model SW {sw} RON={{r+200}}\n.endif\n.endif"
    );
    let want = [("V(2)", 5.0, 8.0), ("V(3)", 5.0, 3.0), ("V(4)", 5.0, 2.0)];
    check(&deck(&models), &want, 1e-5);
    let one = format!(".if {{k}}\n.model SW {sw} RON={{r}}\n.endif");
    // a variable that is set again after the card, in a block or not; the same value again is fine
    let beside = format!(".model SW {sw} RON={{r}}");
    for body in [
        format!(".var r=1\n{one}\n.var r=2"),
        format!(".var r=1\n{beside}\n.var r={{r+1}}"),
        format!("{beside}\n.var r=2"),
        format!(".var r=1\n{beside}\n.if {{k==2}}\n.var r=2\n.endif"),
    ] {
        refused(&deck(&body), "sx:pp:model-late");
    }
    let body = format!(".var r=9\n.var r=k*50\n{beside}\n.var r={{k*50}}\n.var q={{r+1}}");
    let want = [("V(2)", 5.0, 8.0), ("V(3)", 5.0, 6.0), ("V(4)", 5.0, 4.8)];
    check(&deck(&body), &want, 1e-5);
    for body in [
        format!(".var r=1\n{one}\n{one}"),
        format!(".var r=1\n.model SW {sw} RON=1\n{one}"),
        format!(".var r=0\n.while {{r<2}}\n.model SW {sw} RON=1\n.var r={{r+1}}\n.endwhile"),
    ] {
        refused(&deck(&body), "sx:pp:model-in-block");
    }
    refused(&deck(".if {k}\n.ic V(b)=1\n.endif"), "sx:pp:def-in-block");
}

/// `list[n]` counts from 0, numbers and text; a `.param` in a branch of `.if` belongs to the
/// instances that take the branch, and other parameters read it. 1 V over R || 2 R.
#[test]
fn a_list_with_an_index_and_a_parameter_in_a_branch() {
    let deck = |last: &str| {
        format!(
            "V1 1 0 1\nV2 2 0 1\nX1 1 P vars: ic=1\nX2 2 P vars: ic=0\n.subckt P a vars: ic=0\n\
             .var m={{(['OPEN','CLOSE'])[ic]}}\n.var rs=[1, 2, 5]\n.var rr={{rs[ic+1]}}\n.if {{m=='CLOSE'}}\n\
             .param r1={{rr*k}} k={{1k*one}}\n.else\n.param r1={{rs[0]*100}}\n.endif\n\
             .param one=1 r2={{2*r1}}\nR1 a 0 {{r1}}\nR2 a 0 {{r2}}\n{last}\n.ends"
        )
    };
    let want = [("I(V1)", 5.0, -0.3e-3), ("I(V2)", 5.0, -15e-3)];
    check(&deck(""), &want, 1e-9);
    refused(&deck(".var q={rs[3]}"), "a list has no element [3]");
    refused(&deck(".var q={rs[0.5]}"), "a list has no element");
    refused(&deck(".if {ic}\n.param r2=1\n.endif"), "sx:pp:param-twice");
    refused(&deck(".var rr={rr+1}"), "sx:pp:param-late");
}

/// Braces of an element card that read a parameter as well are evaluated after the preprocessor,
/// with the last value of every variable: one that is set again to another value is refused.
#[test]
fn a_variable_beside_a_parameter_is_not_set_again() {
    let deck = |last: &str| {
        format!(
            "V1 1 0 1\nX1 1 P\n.subckt P a\n.param k=1k\n.var n=2\n.var m=1\nR1 a 0 {{n*k}}\n\
             R2 a 0 {{n*1000}}\n{last}\n.ends"
        )
    };
    for fine in [".var n={1+1}", ".var m=5"] {
        check(&deck(fine), &[("I(V1)", 5.0, -1e-3)], 1e-9);
    }
    refused(&deck(".var n=6"), "sx:pp:elem-late");
}

/// `BRANCH={IF(ANALYSIS=2,1,0)}`: a `.tran` starts from `IC=`, a `.dc` leaves the capacitor open.
/// 10 V over 1k and 1k: 5 V, 0.5 us.
#[test]
fn a_capacitor_that_starts_a_tran_only() {
    let deck = |branch: &str| {
        format!("V1 1 0 10\nR1 1 2 1k\nR2 2 0 1k\nC1 2 0 1n IC=1 BRANCH={{{branch}}}")
    };
    let v = |t: f64| 5.0 - 4.0 * (-t / 0.5).exp();
    let now = "IF(ANALYSIS=2,1,0)";
    check(
        &deck(now),
        &[
            ("V(2)", 0.0, 1.0),
            ("V(2)", 0.5, v(0.5)),
            ("V(2)", 5.0, v(5.0)),
        ],
        1e-4,
    );
    let dc = format!("{}\n.dc V1 9 10 1\n.meas dc x FIND V(2) AT 10", deck(now));
    let (get, _) = run(&dc).unwrap();
    assert!((get("x") - 5.0).abs() < 1e-6);
    for branch in ["1", "0", "IF(ANALYSIS=1,1,0)"] {
        refused(&deck(branch), "sx:elem:C:branch");
    }
    refused(&deck(now).replace("IC=1", ""), "sx:elem:C:branch");
}

/// `.LICENSE_FEATURE` has no effect and gives one notice for the whole deck; a card that nobody
/// knows is refused as before, and so is this one in a deck that is not of this kind.
#[test]
fn the_licence_card_is_not_used() {
    let deck = "V1 1 0 1\nX1 1 P\nX2 1 Q\n.subckt P a\n.LICENSE_FEATURE part=2030.01\nR1 a 0 1k\n\
                .ends\n.subckt Q a\n.LICENSE_FEATURE part=2030.02\nR1 a 0 1k\n.ends\n.tran 0 10u\n\
                .meas tran i FIND I(V1) AT 5u";
    let (get, said) = run(deck).unwrap();
    assert!((get("i") + 2e-3).abs() < 1e-9);
    assert_eq!(said.matches("LICENSE_FEATURE").count(), 1, "{said}");
    assert!(!said.contains("2 times"), "{said}");
    refused(
        &deck.replace("LICENSE_FEATURE", "LICENSE_FEATURES"),
        "license_features",
    );
    let e = run_file(deck, &[]).err().unwrap();
    assert!(e.contains("sx:dialect"), "{e}");
}

/// `PSP_NPT` only says how many points are printed; the other options are refused as before.
#[test]
fn the_number_of_printed_points() {
    let deck = "V1 1 0 1\nR1 1 0 1\n.options";
    let (_, said) = run(&format!("{deck} PSP_NPT=1001\n.tran 0 1u")).unwrap();
    assert!(said.contains(".OPTIONS PSP_NPT not used"), "{said}");
    refused(&format!("{deck} PSP_NONE=1"), "lt:option:psp_none");
}

/// L and C with their start values and without LTspice's hidden series resistance; `.INIT`
/// before `IC=`, the outer circuit before the inner one.
#[test]
fn start_values_and_ideal_inductors() {
    // 1 V on 1 uH from 2 A on: a series resistance of 1 mOhm would take 27 mA away
    check(
        "V1 1 0 DC 1\nL1 1 2 1u IC=2\nR1 2 0 1n",
        &[("I(L1)", 5.0, 7.0), ("I(L1)", 9.0, 11.0)],
        1e-5,
    );
    let e = |a: f64, t: f64| a * (-t).exp();
    check(
        "X1 1 0 S\nR1 1 0 1k\nX2 2 0 S\nR2 2 0 1k\nX3 3 0 T\nR3 3 0 1k\nC4 4 0 1n IC=9\n\
         R4 4 0 1k\n.INIT V(X1.C1)=3 V(!C4)= -2m\n.subckt S 1 2\nC1 1 2 1n IC=1\n.ends\n\
         .subckt T 1 2 vars: v0=4\nC1 1 2 1n IC=1\n.if {v0>3}\n.INIT V(C1)={v0+1}\n.endif\n.ends",
        &[
            ("V(1)", 1.0, e(3.0, 1.0)),
            ("V(2)", 1.0, e(1.0, 1.0)),
            ("V(3)", 2.0, e(5.0, 2.0)),
            ("V(4)", 1.0, e(-2e-3, 1.0)),
        ],
        2e-3,
    );
    let (_, said) = run("R1 1 0 1\nV1 1 0 1\n.INIT V(C7)=1\n.tran 0 1u").unwrap();
    assert!(said.contains("no part c7"), "{said}");
}

/// Coils without resistance: across a source or beside each other they have no operating point,
/// and the message says why; one of 0 H is a short.
#[test]
fn loops_of_ideal_inductors_and_zero_henry() {
    for deck in [
        "V1 1 0 1\nL1 1 0 1u\n.op",
        "V1 1 0 1\nR1 1 2 1\nL1 2 0 1u\nL2 2 0 3u\n.op",
    ] {
        let e = run(deck).err().expect(deck);
        assert!(e.contains("nothing limits the direct current of l"), "{e}");
    }
    check(
        "V1 1 0 DC 1\nL1 1 2 0\nR1 2 0 4",
        &[("I(L1)", 5.0, 0.25), ("V(2)", 5.0, 1.0)],
        1e-9,
    );
}

/// Closed at TH + HYSTWD/2 = 3, open at TH - HYSTWD/2 = 2. A slow triangle 0 to 5 V passes 3 V
/// at 3 us and 2 V again at 8 us (falling from 5 us on).
#[test]
fn switches_by_voltage_and_by_current() {
    let drive = "V1 1 0 PWL NSEG=2 X0=0 Y0=0 X1=5u Y1=5 X2=10u Y2=0\nV2 5 0 DC 10\nR1 5 3 1k\n";
    let (on, off) = (10.0 / 1001.0, 10.0 * 1e5 / 1.01e5);
    let at = |a: f64, b: f64| {
        [
            ("V(3)", 2.9, a),
            ("V(3)", 3.1, b),
            ("V(3)", 7.9, b),
            ("V(3)", 8.1, a),
        ]
    };
    let sw = "RON=1 ROFF=100k TH=2.5 HYSTWD=1";
    check(
        &format!("{drive}S1 3 0 1 0 M IC=OPEN\n.model M VCSW {sw} LOGIC=POS"),
        &at(off, on),
        1e-6,
    );
    check(
        &format!("{drive}S1 3 0 1 0 M IC=CLOSE\n.model M VCSW {sw} LOGIC=NEG"),
        &at(on, off),
        1e-6,
    );
    // the current of a resistor: 1 mA per volt
    let i = "R9 1 0 1k\nS1 3 0 R9 M IC=OPEN\n.model M ICSW RON=1 ROFF=100k TH=2.5m HYSTWD=1m";
    check(&format!("{drive}{i} LOGIC=POS"), &at(off, on), 1e-6);
    check(&format!("{drive}{i} LOGIC=NEG"), &at(on, off), 1e-6);
    // transistor switch: closed VSAT + RSAT i, open ROFF alone (V(3) without VSAT in it)
    let q = "VSAT=0.7 RSAT=10 ROFF=100k GAIN=1 TH=2.5 HYSTWD=1 LOGIC=POS LEVEL=1";
    let sat = 0.7 + 10.0 * 9.3 / 1010.0;
    check(
        &format!("{drive}Q1 3 0 1 0 M IC=OPEN\n.model M VCQPOS {q}"),
        &at(off, sat),
        1e-6,
    );
    // pnp side: the same with negative voltages
    let neg = drive.replace("DC 10", "DC -10");
    check(
        &format!(
            "{neg}Q1 3 0 1 0 M IC=OPEN\n.model M VCQNEG {}",
            q.replace("0.7", "-0.7")
        ),
        &at(-off, -sat),
        1e-6,
    );
    let ic = "R9 1 0 1k\nQ1 3 0 R9 M IC=OPEN\n.model M ICQPOS VSAT=0.7 RSAT=10 ROFF=100k GAIN=1 \
              TH=2.5m HYSTWD=1m LOGIC=POS LEVEL=1";
    check(&format!("{drive}{ic}"), &at(off, sat), 1e-6);
}

/// `IC=` and `.INIT` decide where the control stands inside the hysteresis; elsewhere the
/// circuit does.
#[test]
fn the_start_state_of_a_switch_is_a_suggestion() {
    let sw = ".model M VCSW RON=1 ROFF=100k TH=2.5 HYSTWD=1 LOGIC=POS";
    let (on, off) = (10.0 / 1001.0, 10.0 * 1e5 / 1.01e5);
    for (ctl, ic, want) in [
        (2.5, "IC=CLOSE", on),
        (2.5, "IC=OPEN", off),
        (2.5, "IC=OPEN\n.INIT S1=CLOSE", on),
        (2.5, "IC=CLOSE\n.INIT S1=OPEN", off),
        (1.0, "IC=CLOSE", off),
        (4.0, "IC=OPEN", on),
    ] {
        let deck = format!("V1 1 0 DC {ctl}\nV2 5 0 DC 10\nR1 5 3 1k\nS1 3 0 1 0 M {ic}\n{sw}");
        check(&deck, &[("V(3)", 0.0, want), ("V(3)", 5.0, want)], 1e-6);
    }
}

/// `.TRAN tstop tsave`: the end first, then the time from which the result is kept; the smaller
/// time first is step and end.
#[test]
fn tran_with_the_end_first() {
    let rc =
        "V1 1 0 DC 1\nR1 1 2 1k\nC1 2 0 1n IC=0\n.meas tran lo MIN V(2)\n.meas tran hi MAX V(2)";
    for (card, from) in [
        ("5u 3u", 3.0f64),
        ("5u 0", 0.0),
        ("5u", 0.0),
        ("10n 5u", 0.0),
    ] {
        let (get, _) = run(&format!("{rc}\n.TRAN {card}")).unwrap();
        for (what, t) in [("lo", from), ("hi", 5.0)] {
            let (x, v) = (get(what), 1.0 - (-t).exp());
            assert!((x - v).abs() < 2e-3, "{card}: {what} {x}, not {v}");
        }
    }
}

/// RC charged through a switch by an 80 kHz square wave: the closed form in pieces.
#[test]
fn a_switched_rc_circuit() {
    let (g_on, g_off) = (1.0 / 1502.0, 1.0 / (2e8 + 1.5e3));
    let step = |v: f64, t: f64, g: f64| {
        let all = g + 1.0 / 12e3;
        let end = 24.0 * g / all;
        end + (v - end) * (-t * all / 8e-9).exp()
    };
    let mut v = step(0.0, 3e-6, g_off);
    let mut want = Vec::new();
    for n in 0..4 {
        let t = 3e-6 + 12.5e-6 * f64::from(n);
        want.push((t + 5e-6, step(v, 5e-6, g_on)));
        v = step(v, 6.25e-6, g_on);
        want.push((t + 11.25e-6, step(v, 5e-6, g_off)));
        v = step(v, 6.25e-6, g_off);
    }
    let mut deck = "V1 1 0 DC 24\nV2 4 0 SQU V1=-1 V2=4 FREQ=80k DELAY=3u OFF_UNTIL_DELAY=YES\n\
                    S1 1 2 4 0 M IC=OPEN\nR1 2 3 1.5k\nR2 3 0 12k\nC1 3 0 8n IC=0\n\
                    .model M VCSW RON=2 ROFF=200Meg TH=1.5 HYSTWD=0.5 LOGIC=POS\n.tran 0 60u 0 10n"
        .to_string();
    for (i, (t, _)) in want.iter().enumerate() {
        deck += &format!("\n.meas tran m{i} FIND V(3) AT {t:e}");
    }
    let (get, _) = run(&deck).unwrap();
    for (i, (t, v)) in want.iter().enumerate() {
        let x = get(&format!("m{i}"));
        assert!((x - v).abs() < 2e-5 * v, "at {t}: {x}, not {v}");
    }
}

#[test]
fn what_is_not_known_is_refused_by_name() {
    let c = "R1 1 0 1\nV9 1 0 1\n";
    let sw = |more: &str| format!("{c}S1 1 0 1 0 M IC=OPEN\n.model M VCSW {more}");
    refused(&sw("RON=1 ROFF=1k TH=1 LOGIC=POS"), "HYSTWD= is missing");
    refused(&sw("RON=1 ROFF=1k TH=1 HYSTWD=1"), "LOGIC= is missing");
    refused(
        &sw("RON=1 ROFF=1k TH=1 HYSTWD=1 LOGIC=POS TDEL=1"),
        "TDEL= is not supported",
    );
    refused(
        &sw("RON=1 ROFF=1k TH=1 HYSTWD=1 LOGIC=UP"),
        "neither POS nor NEG",
    );
    let q = "Q1 1 0 1 0 M IC=OPEN\n.model M VCQPOS VSAT=1 RSAT=1 ROFF=1k GAIN=1 TH=1 HYSTWD=1 \
             LOGIC=POS LEVEL=3";
    refused(&format!("{c}{q}"), "LEVEL=3 is not supported");
    let src = |s: &str| format!("{c}V1 2 0 {s}\nR2 2 0 1");
    refused(
        &src("SAW V1=0 V2=1 FREQ=1k DELAY=0"),
        "OFF_UNTIL_DELAY= is missing",
    );
    refused(
        &src("SQU V1=0 V2=1 FREQ=1k DELAY=0 OFF_UNTIL_DELAY=NO JITTER=1"),
        "JITTER= is not supported",
    );
    refused(
        &src("COS VOFFSET=0 APEAK=1 FREQ=1k TDELAY=1u OFF_UNTIL_DELAY=YES DAMP_COEF=0"),
        "OFF_UNTIL_DELAY=YES with a delay is not supported",
    );
    refused(
        &format!("{c}!T1 N_WIND=2 1 0 N1=1 3 0 N2=2"),
        "ideal transformer",
    );
    refused(
        &format!("{c}L1 1 0 1u IC=0\nL2 1 0 1u IC=0\nM-L1-L2 1u"),
        "mutual",
    );
}

/// A: high from 0.8 to 2.47, 4.13 to 5.8, 7.47 to 9.13 us; B: from 1.2 to 4.53 and from 7.87 us on.
const A_B: &str = "VX 1 0 SQU V1=0 V2=5 FREQ=300k DELAY=0.8u OFF_UNTIL_DELAY=YES\n\
                   VY 2 0 SQU V1=0 V2=5 FREQ=150k DELAY=1.2u OFF_UNTIL_DELAY=YES\nVH 5 0 DC 5\n";
const PINS: &str = "HYSTWD=1 VOL=0 VOH=5 RIN=10MEG ROUT=50";
/// 5 V behind ROUT into 1 MOhm.
const HIGH: f64 = 5e6 / 1_000_050.0;

/// The levels of node 3 at these times as a pattern of ones and zeros.
fn pattern(deck: &str, node: &str, bits: &str) {
    let ts = [0.3, 1.0, 1.9, 3.1, 4.3, 5.2, 6.6, 7.7, 8.4];
    let node = format!("V({node})");
    let level = |c: char| if c == '1' { HIGH } else { 0.0 };
    let want: Vec<_> = (ts.iter().zip(bits.chars()))
        .map(|(&t, c)| (node.as_str(), t, level(c)))
        .collect();
    check(deck, &want, 1e-5);
}

#[test]
fn logic_parts_follow_their_truth_tables() {
    let logic = "TH=2.5 LOGIC=POS";
    for (pins, ty, more, bits) in [
        ("3 0 1", "INV", "TH=2.5", "100100100"),
        ("3 0 2 1", "COMP", "", "000110000"),
        ("3 0 1 2", "XOR", logic, "010101010"),
        ("3 0 1 2", "AND2", logic, "001010001"),
        ("3 0 1 2", "NAND2", logic, "110101110"),
        ("3 0 1 2", "OR2", logic, "011111011"),
        ("3 0 1 2 0", "NOR3", logic, "100000100"),
        ("3 0 1 2 5 5 5 5 5 5 5", "AND9", logic, "001010001"),
        ("3 0 1 2", "AND2", "TH=2.5 LOGIC=NEG", "011111011"),
        ("3 0 1 2", "NOR2", "TH=2.5 LOGIC=NEG", "110101110"),
        // S = A, R = B: both 1 keeps
        ("3 4 0 1 2", "SRFF", logic, "011001111"),
        (
            "3 4 0 2 0 1",
            "CLK_SRFF",
            "TH=2.5 LOGIC=POS TRIG_COND=0_TO_1",
            "000011111",
        ),
        (
            "3 4 0 2 1",
            "CLK_DFF",
            "TH=2.5 LOGIC=POS TRIG_COND=0_TO_1",
            "000011100",
        ),
        (
            "3 4 0 2 1",
            "CLK_DFF",
            "TH=2.5 LOGIC=POS TRIG_COND=1_TO_0",
            "000111000",
        ),
        (
            "3 4 0 5 1",
            "CLK_TFF",
            "TH=2.5 LOGIC=POS TRIG_COND=0_TO_1",
            "011100011",
        ),
        (
            "3 4 0 5 5 1",
            "CLK_JKFF",
            "TH=2.5 LOGIC=POS TRIG_COND=0_TO_1",
            "011100011",
        ),
        // J falls together with the clock: its new value counts
        (
            "3 4 0 1 2 1",
            "CLK_JKFF",
            "TH=2.5 LOGIC=POS TRIG_COND=1_TO_0",
            "000000000",
        ),
        (
            "3 0 1 2",
            "LATCH",
            "TH=2.5 LOGIC=POS ENABLE_LEVEL=1",
            "001011111",
        ),
        (
            "3 0 1 2",
            "LATCH",
            "TH=2.5 LOGIC=POS ENABLE_LEVEL=0",
            "011111011",
        ),
    ] {
        let model = format!(".model M {ty} {PINS} {more}");
        let deck = format!("{A_B}!D1 {pins} M IC= 0\nRL 3 0 1Meg\nRM 4 0 1Meg\n{model}");
        pattern(&deck, "3", bits);
        if pins.starts_with("3 4") {
            let other = |c| if c == '1' { '0' } else { '1' };
            pattern(&deck, "4", &bits.chars().map(other).collect::<String>());
        }
    }
}

/// D flip-flops in a row on one clock shift by one place per edge, also when the second one gets
/// the clock through two inverters; a chain of 40 inverters without delay settles in one instant.
#[test]
fn chains_of_logic_parts() {
    let ff = format!(
        ".model F CLK_DFF {PINS} TH=2.5 LOGIC=POS TRIG_COND=0_TO_1\n\
                      .model N INV {PINS} TH=2.5"
    );
    for clock in ["1", "9"] {
        let deck = format!(
            "{A_B}!D1 3 4 0 2 1 F IC=0\n!D2 6 7 0 3 {clock} F IC=0\n!D3 8 0 1 N IC=0\n\
             !D4 9 0 8 N IC=0\nRL 6 0 1Meg\nRM 7 0 1Meg\n{ff}"
        );
        pattern(&deck, "6", "000000011");
    }
    let mut deck = format!("{A_B}RL n40 0 1Meg\nV0 n0 1 DC 0\n{ff}");
    for k in 1..=40 {
        deck += &format!("\n!DN{k} n{k} 0 n{} N IC={}", k - 1, k % 2);
    }
    pattern(&deck, "n40", "011011011");
}

/// Data that a source changes in the instant of the clock counts as new, data of another flip-flop
/// as old, also when both come through diodes that take many iterations, at any step size, and
/// when the data passes its threshold later within the edge than the clock.
#[test]
fn data_through_a_stiff_circuit() {
    let net = |a: &str, d: &str| {
        format!(
            "R{d} {a} {d}1 1\nD{d}1 {d}1 {d}2 DS\nD{d}2 {d}2 {d} DS\nD{d}3 {d} c DS\nRL{d} {d} 0 1k\n"
        )
    };
    let deck = format!(
        "VC 1 0 SQU V1=0 V2=5 FREQ=260k DELAY=0.9u OFF_UNTIL_DELAY=YES\n\
         VD 2 0 SQU V1=0 V2=5 FREQ=130k DELAY=0.9u OFF_UNTIL_DELAY=YES\nVK c 0 3\n\
         .model DS D IS=1e-15 RS=0.01\n{}{}\
         !D1 q1 n1 0 a 1 F IC=0\n!D2 q2 n2 0 b 1 F IC=0\n\
         .model F CLK_DFF HYSTWD=1 VOL=0 VOH=5 RIN=1e9 ROUT=1 LOGIC=POS TRIG_COND=0_TO_1",
        net("2", "a"),
        net("q1", "b")
    );
    let split = [("FASTSPICE_MT_CHUNK", "1")];
    let mut runs = vec![("50n", &split[..], 2.5)];
    for step in ["2n", "50n", "1u"] {
        runs.extend([2.5, 1.5].map(|th| (step, &[][..], th)));
    }
    for (step, env, th) in runs {
        let mut text = format!("{deck} TH={th}\n.tran 0 10u 0 {step}");
        for (i, t) in [2.0, 4.0, 6.0, 8.0, 9.5].iter().enumerate() {
            text += &format!(
                "\n.meas tran a{i} FIND V(q1) AT {t}u\n.meas tran b{i} FIND V(q2) AT {t}u"
            );
        }
        let (get, _) = run_with(&text, env).unwrap_or_else(|e| panic!("{e}"));
        let bits = |c: char| -> String {
            let bit = |i| {
                if get(&format!("{c}{i}")) > 2.5 {
                    '1'
                } else {
                    '0'
                }
            };
            (0..5).map(bit).collect()
        };
        assert_eq!(
            (&*bits('a'), &*bits('b')),
            ("11001", "00110"),
            "step {step}, TH={th}"
        );
    }
}

/// `.INIT` starts the transient, also with `ICMODE=0` on the part.
#[test]
fn init_wins_over_icmode() {
    for more in ["", " IC=1", " IC=1 ICMODE=0", " ICMODE=0"] {
        let deck =
            format!("C1 1 0 1n{more}\nR1 1 0 1k\nL1 2 0 1u{more}\nR2 2 0 1\n.INIT V(C1)=4 I(L1)=2");
        let e = (-2.0f64).exp();
        let want = [
            ("V(1)", 0.0, 4.0),
            ("V(1)", 2.0, 4.0 * e),
            ("V(2)", 0.0, -2.0),
            ("V(2)", 2.0, -2.0 * e),
        ];
        check(&deck, &want, 1e-3);
    }
}

/// `DELAY=`: every pulse comes out later and as long as it was, also one shorter than the delay.
#[test]
fn a_gate_delay_moves_every_pulse() {
    let deck = format!(
        "V1 1 0 PWL NSEG=8 X0=0 Y0=0 X1=1u Y1=0 X2=1u Y2=5 X3=1.2u Y3=5 X4=1.2u Y4=0 X5=2u Y5=0 \
         X6=2u Y6=5 X7=5u Y7=5 X8=5u Y8=0\n!D1 3 0 1 5 M IC=0\nVH 5 0 5\nRL 3 0 1Meg\n\
         .model M AND2 {PINS} TH=2.5 LOGIC=POS DELAY=0.7u"
    );
    let at = [
        (1.1, 0.0),
        (1.69, 0.0),
        (1.71, HIGH),
        (1.89, HIGH),
        (1.91, 0.0),
        (2.69, 0.0),
        (2.71, HIGH),
        (5.69, HIGH),
        (5.71, 0.0),
    ];
    check(&deck, &at.map(|(t, v)| ("V(3)", t, v)), 1e-5);
}

/// An inverter whose output is its input: a square wave of twice the delay, from the start value on
/// (no operating point), with and without UIC. Without a delay there is no stable state: an error.
#[test]
fn a_ring_of_one_inverter() {
    let deck = |delay: &str, ic: i32, uic: &str| {
        format!(
            "!D1 1 0 1 M IC={ic}\n\
             .model M INV {PINS} TH=2.5 LOGIC=POS {delay}\n.tran 0 200n 0 1n {uic}\n\
             .meas tran a FIND V(1) AT 3n\n.meas tran b FIND V(1) AT 7n\n\
             .meas tran t TRIG V(1) VAL=2.5 RISE=3 TARG V(1) VAL=2.5 RISE=13"
        )
    };
    for ic in [0, 1] {
        for uic in ["", "uic"] {
            let deck = deck("DELAY=5n", ic, uic);
            let (get, _) = run(&deck).unwrap_or_else(|e| panic!("{deck}\n{e}"));
            let high = 5.0 * 10e6 / (10e6 + 50.0);
            let (a, b) = if ic == 0 { (0.0, high) } else { (high, 0.0) };
            assert!((get("a") - a).abs() < 1e-5, "{} {deck}", get("a"));
            assert!((get("b") - b).abs() < 1e-5, "{} {deck}", get("b"));
            assert!((get("t") - 100e-9).abs() < 5e-11, "{} {deck}", get("t"));
        }
    }
    assert!(run(&deck("", 0, "")).is_err());
}

/// A start value that does not fit the input is corrected at once or after the delay, also when
/// no step is longer than an edge.
#[test]
fn a_start_value_that_does_not_fit() {
    for (delay, want) in [("", 1e-12), ("DELAY=20p", 21e-12)] {
        let deck = format!(
            "!D1 1 0 2 M IC=0\nV2 2 0 0\nR1 1 0 1MEG\n\
             .model M INV {PINS} TH=2.5 LOGIC=POS {delay}\n.tran 0 100p 0 0.5p uic\n\
             .meas tran t FIND time WHEN V(1)=2.5\n.meas tran b FIND V(1) AT 90p"
        );
        let (get, _) = run(&deck).unwrap_or_else(|e| panic!("{deck}\n{e}"));
        assert!((get("b") - HIGH).abs() < 1e-5, "{} {deck}", get("b"));
        assert!((get("t") - want).abs() < 1.1e-12, "{} {deck}", get("t"));
    }
}

/// The instant of a threshold: a comparator on a ramp, and an inverter that charges and
/// discharges its own input between its thresholds 2 V and 3 V (half a period R C ln 1.5).
#[test]
fn thresholds_are_met_in_time() {
    let ramp = format!(
        "V1 1 0 PWL NSEG=1 X0=0 Y0=0 X1=10u Y1=5\nV2 2 0 DC 2.5\n!D1 3 0 1 2 M IC=0\nRL 3 0 1Meg\n\
         .model M COMP {PINS}\n.tran 0 10u\n.meas tran a AVG V(3)"
    );
    let (get, _) = run(&ramp).unwrap();
    // 1 from 3 V = 6 us on
    assert!((get("a") - 0.4 * HIGH).abs() < 1e-3 * HIGH, "{}", get("a"));
    let osc = "!D1 3 0 1 M IC=1\nR1 3 1 999\nC1 1 0 1n IC=2\n\
               .model M INV TH=2.5 HYSTWD=1 VOL=0 VOH=5 RIN=1e12 ROUT=1\n.tran 0 10u\n\
               .meas tran t TRIG V(3) VAL=2.5 RISE=1 TARG V(3) VAL=2.5 RISE=11";
    let (get, _) = run(osc).unwrap();
    let want = 20.0 * 1e-6 * 1.5f64.ln();
    assert!(
        (get("t") / want - 1.0).abs() < 2e-3,
        "{} s, not {want}",
        get("t")
    );
}

/// Two NOR gates that feed each other: set, hold, reset, hold; from any pair of start values.
#[test]
fn a_latch_of_two_gates() {
    for (q, p) in [(0, 0), (0, 1), (1, 0), (1, 1)] {
        let deck = format!(
            "V1 s 0 PWL NSEG=4 X0=0 Y0=0 X1=1u Y1=0 X2=1u Y2=5 X3=2u Y3=5 X4=2u Y4=0\n\
             V2 r 0 PWL NSEG=4 X0=0 Y0=0 X1=5u Y1=0 X2=5u Y2=5 X3=6u Y3=5 X4=6u Y4=0\n\
             !D1 q 0 r p M IC={q}\n!D2 p 0 s q M IC={p}\nRL q 0 1Meg\nRM p 0 1Meg\n\
             .model M NOR2 HYSTWD=1 VOL=0 VOH=5 RIN=1e12 ROUT=50 TH=2.5 LOGIC=POS"
        );
        let at = [(1.5, 1), (4.0, 1), (5.5, 0), (9.0, 0)];
        let want = at.map(|(t, q)| ("V(q)", t, f64::from(q) * HIGH));
        check(&deck, &want, 1e-5);
        check(
            &deck,
            &at.map(|(t, q)| ("V(p)", t, f64::from(1 - q) * HIGH)),
            1e-5,
        );
    }
}

#[test]
fn start_states_and_refusals_of_logic_parts() {
    let ff = format!("RL 3 0 1Meg\nRM 4 0 1Meg\n.model M SRFF {PINS} TH=2.5 LOGIC=POS");
    for (ic, v) in [("IC=0", 0.0), ("IC=1", HIGH), ("IC=0\n.INIT !D1=1", HIGH)] {
        let deck = format!("{A_B}!D1 3 4 0 0 0 M {ic}\n{ff}");
        check(&deck, &[("V(3)", 0.0, v), ("V(3)", 9.0, v)], 1e-5);
    }
    // an input inside its hysteresis at the start: IC decides; elsewhere the circuit does
    for (v1, ic, v) in [(2.6, 0, 0.0), (2.6, 1, HIGH), (4.0, 0, HIGH), (1.0, 1, 0.0)] {
        let deck = format!(
            "V1 1 0 {v1}\nVH 5 0 5\n!D1 3 0 5 1 M IC={ic}\nRL 3 0 1Meg\n\
             .model M AND2 {PINS} TH=2.5 LOGIC=POS"
        );
        check(&deck, &[("V(3)", 0.0, v), ("V(3)", 9.0, v)], 1e-5);
    }
    let part =
        |pins: &str, model: &str| format!("{A_B}!D1 {pins} M IC=0\nRL 3 0 1Meg\n.model M {model}");
    let and = format!("AND2 {PINS} TH=2.5");
    refused(&part("3 0 1 2", &and), "LOGIC= is missing");
    refused(
        &part("3 0 1", &format!("{and} LOGIC=POS")),
        "2 inputs are needed",
    );
    refused(
        &part("3 0 1 2", &format!("{and} LOGIC=POS TDEL=1")),
        "TDEL= is not supported",
    );
    refused(
        &part("3 0 1", &format!("INV {PINS} TH=1 LOGIC=NEG")),
        "LOGIC=NEG is not supported",
    );
    let ff = format!("CLK_DFF {PINS} TH=2.5 LOGIC=POS");
    refused(&part("3 4 0 2 1", &ff), "TRIG_COND= is missing");
    refused(
        &part("3 4 0 2 1", &format!("{ff} TRIG_COND=UP")),
        "neither 0_TO_1 nor 1_TO_0",
    );
}

/// Points of a piecewise-linear model in its own words.
fn points(p: &[(f64, f64)]) -> String {
    let xy = |(i, q): (usize, &(f64, f64))| format!(" X{i}={:e} Y{i}={:e}", q.0, q.1);
    let all: String = p.iter().enumerate().map(xy).collect();
    format!("NSEG={}{all}", p.len() - 1)
}

/// Straight lines through the points, the outer ones without end; one segment may fall.
#[test]
fn resistors_of_straight_lines() {
    // of the voltage: a ramp from -3 V to 7 V
    let ramp = "V1 1 0 PWL NSEG=1 X0=0 Y0=-3 X1=10u Y1=7\n!R1 1 0 M IC=2\n.model M VPWLR ";
    let p = points(&[(-1.0, -2e-3), (0.0, 0.0), (2.0, 1e-3), (3.0, 4e-3)]);
    let want = [
        (0.0, 6.0),
        (2.0, 2.0),
        (4.0, -0.5),
        (5.5, -2.5),
        (9.0, -13.0),
    ];
    check(
        &format!("{ramp}{p}"),
        &want.map(|(t, i)| ("I(V1)", t, 1e-3 * i)),
        1e-7,
    );
    let p = points(&[(0.0, 0.0), (1.0, 2e-3), (2.0, 1e-3), (3.0, 3e-3)]);
    let want = [
        (1.0, 4.0),
        (3.5, -1.0),
        (4.5, -1.5),
        (5.5, -2.0),
        (7.0, -5.0),
    ];
    check(
        &format!("{ramp}{p}"),
        &want.map(|(t, i)| ("I(V1)", t, 1e-3 * i)),
        1e-7,
    );
    // of the current: a ramp from -3 mA to 7 mA
    let p = points(&[(-2.0, -1e-3), (0.0, 0.0), (-1.0, 2e-3), (3.0, 4e-3)]);
    let deck =
        format!("I1 0 1 PWL NSEG=1 X0=0 Y0=-3m X1=10u Y1=7m\n!R1 1 0 M IC=1\n.model M IPWLR {p}");
    let want = [(1.0, -4.0), (4.0, -0.5), (6.0, 1.0), (9.0, 7.0)];
    check(&deck, &want.map(|(t, v)| ("V(1)", t, v)), 1e-6);
    // 1 nF over 2 mS (v - 1.5 V) down to 2 V, then over 0.5 mS
    let p = points(&[(0.0, 0.0), (2.0, 1e-3), (4.0, 5e-3)]);
    let deck = format!("C1 1 0 1n IC=4\n!R1 1 0 M IC=2\n.model M VPWLR {p}");
    let t1 = 0.5 * 5.0f64.ln();
    let v = |t: f64| {
        if t < t1 {
            1.5 + 2.5 * (-t / 0.5).exp()
        } else {
            2.0 * (-(t - t1) / 2.0).exp()
        }
    };
    let at = [0.0, 0.4, 0.8, 1.5, 3.0, 8.0];
    check(&deck, &at.map(|t| ("V(1)", t, v(t))), 1e-3);
}

/// A constant current into a PWL capacitor and a constant voltage at a PWL inductor, from the
/// start value of the part or of `.INIT`.
#[test]
fn capacitors_and_inductors_of_straight_lines() {
    let p = [(0.0, 0.0), (1.0, 1e-9), (2.0, 3e-9), (3.0, 3.5e-9)];
    let from = [(0.0, 0.0), (1.0, 0.5), (4.0, 1.5), (6.5, 2.5), (9.0, 5.0)];
    for (start, ahead) in [("IC=0", 0.0), ("IC=1", 2.0), ("IC=9\n.INIT V(C1)=1", 2.0)] {
        let deck = format!(
            "I1 0 1 0.5m\n!C1 1 0 M {start}\n.model M PWLC {}",
            points(&p)
        );
        let want: Vec<_> = from
            .iter()
            .filter(|q| q.0 >= ahead)
            .map(|&(t, v)| ("V(1)", t - ahead, v))
            .collect();
        check(&deck, &want, 1e-3);
        let start = start.replace("V(C1)", "I(L1)");
        let deck = format!(
            "V1 1 0 PWL NSEG=2 X0=0 Y0=0 X1=1p Y1=0.5 X2=1 Y2=0.5\n!L1 1 0 M {start}\n\
             .model M PWLL {}",
            points(&p.map(|q| (q.0, 1e3 * q.1)))
        );
        let want: Vec<_> = want.iter().map(|q| ("I(V1)", q.1, -q.2)).collect();
        check(&deck, &want, 1e-3);
    }
}

/// `.scale` on the same two parts inside a subcircuit: half the charge or flux is there in half
/// the time.
#[test]
fn scaled_capacitors_and_inductors_of_straight_lines() {
    let p = [(0.0, 0.0), (1.0, 1e-9), (2.0, 3e-9), (3.0, 3.5e-9)];
    let from = [(0.0, 0.0), (1.0, 0.5), (4.0, 1.5), (6.5, 2.5), (9.0, 5.0)];
    for (start, ahead) in [("IC=0", 0.0), ("IC=1", 2.0)] {
        let want: Vec<_> = (from.iter().filter(|q| q.0 >= ahead))
            .map(|&(t, v)| ("V(1)", 0.5 * (t - ahead), v))
            .collect();
        let part = |drive: &str, l: &str, ty: &str, p: &str| {
            format!(
                "{drive}\nX1 1 0 P\n.subckt P a b\n!{l}1 a b M {start}\n.model M {ty} {p}\n\
                 .ends\n.scale X1 {l}=0.5"
            )
        };
        check(&part("I1 0 1 0.5m", "C", "PWLC", &points(&p)), &want, 1e-3);
        let drive = "V1 1 0 PWL NSEG=2 X0=0 Y0=0 X1=1p Y1=0.5 X2=1 Y2=0.5";
        let want: Vec<_> = want.iter().map(|q| ("I(V1)", q.1, -q.2)).collect();
        let p = points(&p.map(|q| (q.0, 1e3 * q.1)));
        check(&part(drive, "L", "PWLL", &p), &want, 1e-3);
    }
}

/// LEVEL=2: leakage backwards, saturation, then GAIN (control - opening threshold) beside ROFF.
#[test]
fn a_transistor_switch_with_gain() {
    let i = |v: f64, drive: f64| v / 1e6 + ((v - 0.5) / 100.0 - v / 1e6).min(1e-3 * drive).max(0.0);
    // (type, sign of the switch, logic, control, state at the start, drive in V)
    for (ty, s, logic, cs, ic, drive) in [
        ("VCQPOS", 1.0, "POS", 3.5, "OPEN", 1.5),
        ("VCQNEG", -1.0, "POS", 3.5, "OPEN", 1.5),
        ("VCQPOS", 1.0, "NEG", 1.0, "OPEN", 2.0),
        ("VCQPOS", 1.0, "POS", 2.4, "CLOSE", 0.4),
        ("VCQPOS", 1.0, "POS", 2.4, "OPEN", 0.0),
        ("VCQPOS", 1.0, "POS", 1.9, "CLOSE", 0.0),
        ("ICQPOS", 1.0, "POS", 3.5, "OPEN", 1.5),
    ] {
        for flow in ["", " IFLOW=UNIDIR"] {
            let pins = if ty.starts_with('I') { "VS" } else { "2 0" };
            let deck = format!(
                "V1 1 0 PWL NSEG=1 X0=0 Y0={} X1=10u Y1={}\nV2 2 0 {cs}\nVS 2 3 0\nR3 3 0 1\n\
                 Q1 1 0 {pins} M IC={ic}\n.model M {ty} VSAT={} RSAT=100 ROFF=1MEG GAIN=1m \
                 TH=2.5 HYSTWD=1 LOGIC={logic} LEVEL=2{flow}",
                -2.0 * s,
                8.0 * s,
                0.5 * s
            );
            let at = [0.5, 2.2, 2.56, 2.9, 5.0, 9.0];
            check(
                &deck,
                &at.map(|t| ("I(V1)", t, -s * i(t - 2.0, drive))),
                2e-7,
            );
        }
    }
    let q = |more: &str| {
        format!(
            "V1 1 0 -1\nV2 2 0 5\nQ1 1 0 2 0 M\n.model M VCQPOS RSAT=100 ROFF=1MEG GAIN=1 TH=2.5 \
             HYSTWD=1 LOGIC=POS {more}"
        )
    };
    check(
        &q("VSAT=0 LEVEL=1 IFLOW=BIDIR"),
        &[("I(V1)", 5.0, 0.01)],
        1e-6,
    );
    for more in [
        "VSAT=0.7 LEVEL=1 IFLOW=BIDIR",
        "VSAT=0 LEVEL=1 IFLOW=UNIDIR",
        "VSAT=0 LEVEL=2 IFLOW=BIDIR",
    ] {
        refused(
            &q(more),
            "IFLOW= with this LEVEL= and VSAT= is not supported",
        );
    }
    refused(&q("VSAT=0 LEVEL=3"), "LEVEL=3 is not supported");
}

/// Product and quotient, the limits, roots of negative inputs, ROUT, and the low-pass.
#[test]
fn multipliers_and_dividers() {
    let part = |inputs: [f64; 4], hlim: f64, pins: &str, ty: &str, more: &str| {
        let v: String = (0..4)
            .map(|k| format!("V{k} n{k} r DC {}\n", inputs[k]))
            .collect();
        // the reference lies at 1 V
        format!(
            "VR r 0 1\n{v}VH h r {hlim}\nB1 {pins} h r out M IC=0\nRL out r 50\n\
             .model M {ty} GAIN=2 VOL=0.1 VOH=8 RIN=10G ROUT=50 LOWPASS_FREQ=1MEG {more}"
        )
    };
    let two = "N1_EXP=0.5 D1_EXP=2";
    for (inputs, hlim, pins, ty, more, y) in [
        ([1.5, 2.0, 0.0, 0.0], 20.0, "n0 n1", "MULTIPLIER", "", 6.0),
        ([3.0, 2.0, 0.0, 0.0], 20.0, "n0 n1", "MULTIPLIER", "", 8.0),
        ([3.0, 2.0, 0.0, 0.0], 5.0, "n0 n1", "MULTIPLIER", "", 5.0),
        ([3.0, -2.0, 0.0, 0.0], 20.0, "n0 n1", "MULTIPLIER", "", 0.1),
        ([-3.0, -1.0, 0.0, 0.0], 20.0, "n0 n1", "MULTIPLIER", "", 6.0),
        ([9.0, 2.0, 0.0, 0.0], 20.0, "n0 n1", "MULT1_DIV1", two, 1.5),
        ([-9.0, 2.0, 0.0, 0.0], 20.0, "n0 n1", "MULT1_DIV1", two, 0.1),
        ([9.0, 0.0, 0.0, 0.0], 20.0, "n0 n1", "MULT1_DIV1", two, 8.0),
        (
            [4.0, 3.0, 2.0, 1.5],
            20.0,
            "n0 n1 n2 n3",
            "MULT2_DIV2",
            "N1_EXP=1.5 N2_EXP=1 D1_EXP=3 D2_EXP=1",
            4.0,
        ),
        (
            [4.0, 3.0, 2.0, 0.0],
            20.0,
            "n0 n1 n2",
            "MULT_THEN_DIV_BY_SQUARE",
            "",
            4.5,
        ),
    ] {
        let deck = part(inputs, hlim, pins, ty, more);
        let rise = |t: f64| 1.0 + 0.5 * y * (1.0 - (-std::f64::consts::TAU * t).exp());
        let at = [0.0, 0.1, 0.3, 8.0];
        check(&deck, &at.map(|t| ("V(out)", t, rise(t))), 1e-3);
    }
    // `.INIT V(B1:IC)=` goes before `IC=`: from 2 V to the product, 6 V
    let deck = part(
        [1.5, 2.0, 0.0, 0.0],
        20.0,
        "n0 n1",
        "MULTIPLIER",
        "\n.INIT V(B1:IC)=2",
    );
    let fall = |t: f64| 4.0 - 2.0 * (-std::f64::consts::TAU * t).exp();
    check(
        &deck,
        &[0.0, 0.1, 8.0].map(|t| ("V(out)", t, fall(t))),
        1e-3,
    );
    refused(&format!("{deck} V(L1:IC)=2"), "sx:dot:init");
    let bad = |pins, ty, more| part([1.0; 4], 9.0, pins, ty, more);
    refused(&bad("n0", "MULTIPLIER", ""), "2 inputs, HLIM, REF and OUT");
    refused(
        &bad("n0 n1", "MULT1_DIV1", "N1_EXP=1"),
        "D1_EXP= is missing",
    );
    refused(
        &bad("n0 n1", "MULT1_DIV1", "N1_EXP=1 D1_EXP=4"),
        "an exponent has to be",
    );
}

/// A low-pass of 1 ms behind a square wave of 100 kHz, 0 to 1 V, high for 4 us, and a part that
/// follows the wave in a subcircuit.
fn slow_filter(gate: &str) -> String {
    format!(
        "V1 1 0 PUL V1=0 V2=1 FREQ=100k DELAY=0 OFF_UNTIL_DELAY=NO DRATIO=0.4\nR1 1 2 1k\n\
         C1 2 0 1u\nX1 1 G\nVR r 0 3\n.subckt G a\nVT t 0 0.5\n{gate}\nRL g 0 1k\n.ends\n\
         .model MC COMP RIN=10MEG ROUT=1 HYSTWD=0.2 VOL=-1 VOH=5\n\
         .model MN AND2 RIN=10MEG ROUT=1 TH=0.5 HYSTWD=0.2 VOL=0 VOH=5 LOGIC=NEG"
    )
}

/// `.POP`: from the edge of the part named on, the filter is settled, by the closed form.
#[test]
fn a_logic_part_is_the_trigger_of_the_settled_state() {
    let (on, per, tau) = (4.0, 10.0, 1000.0);
    let e = |t: f64| (-t / tau).exp();
    let low = (e(per - on) - e(per)) / (1.0 - e(per));
    let high = 1.0 - (1.0 - low) * e(on);
    let comp = "!D1 g 0 a t MC IC=0";
    // logic 1 is the low voltage: the output goes from 0 to 1 when the wave falls
    let neg = "!D1 g 0 a a MN IC=0";
    for (gate, edge, start) in [
        (comp, "0_TO_1", low),
        (comp, "1_TO_0", high),
        (neg, "0_TO_1", high),
        (neg, "1_TO_0", low),
    ] {
        let pop = format!(
            ".OPTIONS PSP_NPT=101 POP_OUTPUT_CYCLES=2 POP_ITRMAX=30 SNAPSHOT_INTVL=0 POP_SHOWDATA\n\
             .POP TRIG_GATE=X1.!D1 TRIG_COND={edge} MAX_PERIOD=30u CONVERGENCE=1p\n\
             + CYCLES_BEFORE_LAUNCH=5 TD_RUN_AFTER_POP_FAILS=-1 ANALYSIS_ID=NO_ANALYSIS_ID\n\
             + PPT_AUTO_MAX_PERIOD=NO PPT_EARLY_STOP_GATE=NONE PPT_STOP_TIME=0.0"
        );
        let meas = ".meas tran s FIND V(2) AT 0\n.meas tran p FIND V(2) AT 10u\n\
                    .meas tran t MAX time";
        let f = slow_filter(gate);
        // the cards themselves say what kind of file it is
        let (get, said) =
            run_file(&format!("{f}\n{pop}\n{meas}\n.options measdgt=12"), &[]).unwrap();
        let near = |x: f64, y: f64| assert!((x - y).abs() < 2e-7, "{gate} {edge}: {x}, not {y}");
        near(get("s"), start);
        near(get("p"), start);
        near(get("t") * 1e5, 2.0);
        for w in [
            "PSP_NPT, SNAPSHOT_INTVL, POP_SHOWDATA not used",
            "CYCLES_BEFORE_LAUNCH",
        ] {
            assert!(said.contains(w), "{w}: {said}");
        }
    }
    // a .TRAN after it starts settled: `tstop tsave`
    let pop = ".POP TRIG_GATE=X1.!D1 TRIG_COND=0_TO_1 MAX_PERIOD=30u\n.TRAN 34u 0 \
               ANALYSIS_ID=NO_ANALYSIS_ID EARLY_STOP_ANALYSIS_GATE=NONE";
    let (get, _) = run(&format!(
        "{}\n{pop}\n.meas tran s FIND V(2) AT 0\n.meas tran p FIND V(2) AT 34u",
        slow_filter(comp)
    ))
    .unwrap();
    assert!((get("s") - low).abs() < 2e-7 && (get("p") - high).abs() < 2e-7);
}

/// What a card asks for and is not there is refused by name.
#[test]
fn analysis_cards_that_cannot_be_done() {
    let f = slow_filter("!D1 g 0 a t MC IC=0\n!D2 g2 r a t MC IC=0");
    let pop = "TRIG_COND=0_TO_1 MAX_PERIOD=30u";
    for (card, key) in [
        (
            format!(".POP TRIG_GATE=!D1 {pop}"),
            "no logic part !D of this name",
        ),
        (
            format!(".POP TRIG_GATE=X1.!D2 {pop}"),
            "its reference is not ground",
        ),
        (
            format!(".POP TRIG_GATE=X1.!D1 {pop} ANALYSIS_ID=5"),
            "sx:prim:pop:analysis_id",
        ),
        (
            ".POP TRIG_GATE=X1.!D1 MAX_PERIOD=30u".into(),
            "TRIG_COND= is missing",
        ),
        (
            format!(".POP TRIG_GATE=X1.!D1 {pop}\n.OPTIONS FREQ_DOMAIN=Z"),
            "sx:option:freq_domain",
        ),
        (
            format!(".POP TRIG_GATE=X1.!D1 {pop}\n.OPTIONS POP_OUTPUT_CYCLES=0"),
            "a count is needed",
        ),
        (
            ".TRAN 9u 0 EARLY_STOP_ANALYSIS_GATE=X1.!D1".into(),
            "early_stop_analysis_gate",
        ),
    ] {
        let e = run(&format!("{f}\n{card}")).err();
        let e = e.unwrap_or_else(|| panic!("not refused: {card}"));
        assert!(e.contains(key), "{card}: {e}");
    }
}

/// `.AC` after `.POP`: the answer of the settled switching circuit. A comparator against a sawtooth
/// of 1 V makes pulses of 5 V whose edge follows the control at its own time, so at the frequency of
/// the tone it is a gain of 5; a second source sends a current into the filter behind it.
/// The trigger needs the start value of C2, which a comparator then holds.
#[test]
fn the_answer_of_a_modulator_to_small_tones() {
    let deck = "VR r 0 SAW V1=0 V2=1 FREQ=100k DELAY=0 OFF_UNTIL_DELAY=NO\nVD x 0 0.4\nVC c x AC 1 30\n\
                IT 0 o AC 2m 90\nVK k 0 5.7\n!DM q 0 c r MC IC=0\n!DK t 0 u k MC IC=0\nRT t 0 1k\n\
                R1 q o 1k\nC1 o 0 10n\n\
                 C2 e 0 1n IC=5\nR2 e h 1k\nVH l 0 2.5\n!DH h 0 e l MC IC=0\nE1 u r e 0 1\n\
                .model MC COMP RIN=10MEG ROUT=1m HYSTWD=1u VOL=0 VOH=5 DELAY=0\n\
                .POP TRIG_GATE=!DK TRIG_COND=0_TO_1 MAX_PERIOD=15u\n.AC DEC 5 1k 100k\n";
    let list = [1e3, 1e4, 1e5];
    let meas: String = (list.iter().enumerate())
        .flat_map(|(k, f)| ["re", "im"].map(|p| format!(".meas ac {p}{k} FIND {p}(V(o)) AT {f}\n")))
        .collect();
    let opt = ".options meascplxfmt=cartesian";
    let (get, said) = run(&format!("{deck}{meas}{opt}")).unwrap();
    assert!(!said.contains("WARNING"), "{said}");
    for (k, f) in list.iter().enumerate() {
        // (5 e^(j 30 deg) + 2 mA * 1k e^(j 90 deg)) / (1 + j w RC)
        let (re, im) = (5.0 * 0.75f64.sqrt(), 5.0 * 0.5 + 2.0);
        let a = 2.0 * std::f64::consts::PI * f * 1e-5;
        let d = 1.0 + a * a;
        let want = ((re + im * a) / d, (im - re * a) / d);
        let got = (get(&format!("re{k}")), get(&format!("im{k}")));
        let off = (got.0 - want.0).hypot(got.1 - want.1) / want.0.hypot(want.1);
        assert!(off < 1e-3, "{f} Hz: {got:?}, not {want:?}");
    }
    for (from, to, key) in [
        ("DELAY=NO\nVD", "DELAY=NO AC 1\nVD", "AC"),
        (".AC DEC", ".TRAN 1m\n.AC DEC", "fs:pop:analysis"),
        ("AC 1 30", "0", "lt:pop:ac"),
    ] {
        let deck = deck.replace(from, to).replace(
            "AC 2m 90",
            if key == "lt:pop:ac" { "0" } else { "AC 2m 90" },
        );
        let e = run(&deck)
            .err()
            .unwrap_or_else(|| panic!("not refused: {deck}"));
        assert!(e.contains(key), "{key}: {e}");
    }
}

/// The coil current of the next test at `f` Hz when the switch opens `late` after the comparator
/// changed, and closes as late: the clock is where it closes.
fn by_its_peak(f: f64, late: f64) -> (f64, f64) {
    let (w, t) = (2.0 * std::f64::consts::PI * f, 10e-6);
    let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
    let turn = |t: f64| ((w * t).cos(), (w * t).sin());
    let (g, z) = (1.0 / 0.7, turn(t));
    // the integral of the two parts: (1 - e + z (e - 1/z)) / (j w T), e = exp(-j w ton)
    let e = mul((z.0 - 1.0, z.1), turn(-6e-6));
    let top = mul((g * e.1 / (w * t), -g * e.0 / (w * t)), turn(6e-6 - late));
    let low = (z.0 - 1.0 + g, z.1);
    let n = low.0 * low.0 + low.1 * low.1;
    mul(top, (low.0 / n, -low.1 / n))
}

/// `.AC` of a coil current that ends its pulse at a control voltage less a ramp, with a latch that
/// drives the switch: 0.4 A/us up, 0.6 A/us down, a ramp of 0.3 A/us. The pulse ends
/// `g = (0.4 + 0.6) / (0.4 + 0.3)` times the distance to the control later in current, so the current
/// at the clock follows `X (z - 1 + g) = g exp(j w ton)`, `z = exp(j w T)`: it is `X` until the pulse
/// ends and `z X` from there on. The switch opens where the comparator changes, not where a line
/// through the step of the output of the latch meets its threshold. The same with a gate that is a
/// capacitor at the latch: its delay of `ROUT C ln 2` lets the current go on, the slopes stay.
#[test]
fn the_answer_of_a_current_controlled_by_its_peak() {
    for cap in ["", "CG q 0 10p\n"] {
        let deck = format!(
            "VI i 0 10\nVC c 0 PUL V1=0 V2=5 FREQ=100k DRATIO=0.02 DELAY=0.1u OFF_UNTIL_DELAY=YES\n\
             VR p 0 SAW V1=0 V2=3 FREQ=100k DELAY=0.1u OFF_UNTIL_DELAY=YES\nVK k 0 5 AC 1\n\
             S1 i a q 0 MS IC=OPEN\n!RD 0 a MD IC=1\nL1 a b 10u IC=1.5\nVO b 0 6\nH1 r p VO 1\n\
             !DC x 0 r k MC IC=0\n!DL q n 0 c x ML IC=0\nRQ q 0 1MEG\nRN n 0 1MEG\n{cap}\
             .model MS VCSW RON=1u ROFF=1G TH=2.5 HYSTWD=0 LOGIC=POS\n\
             .model MD VPWLR NSEG=2 X0=-1 Y0=-1n X1=0 Y1=0 X2=1 Y2=1MEG\n\
             .model MC COMP RIN=1G ROUT=50 VOL=0 VOH=5 HYSTWD=1u DELAY=0\n\
             .model ML SRFF TH=2.5 HYSTWD=1 VOL=0 VOH=5 RIN=10MEG ROUT=50 LOGIC=POS\n\
             .POP TRIG_GATE=!DL TRIG_COND=0_TO_1 MAX_PERIOD=15u\n.AC DEC 2 2k 70k\n\
             .options meascplxfmt=cartesian\n"
        );
        let list = [0, 1, 2, 3].map(|k| 2e3 * 10f64.powf(0.5 * f64::from(k)));
        let meas: String = (list.iter().enumerate())
            .flat_map(|(k, f)| {
                ["re", "im"].map(|p| format!(".meas ac {p}{k} FIND {p}(I(L1)) AT {f:.12e}\n"))
            })
            .collect();
        let (get, said) = run(&format!("{deck}{meas}")).unwrap();
        assert!(!said.contains("I(L1) is not settled"), "{said}");
        for (k, f) in list.iter().enumerate() {
            let want = by_its_peak(*f, 0.0);
            let got = (get(&format!("re{k}")), get(&format!("im{k}")));
            let off = (got.0 - want.0).hypot(got.1 - want.1) / want.0.hypot(want.1);
            assert!(
                off < 2e-3,
                "{cap:?} {f} Hz: {got:?}, not {want:?} ({off:.1e})"
            );
        }
    }
}

/// The circuit of the last test with digital parts: comparator, latch, a driver with two outputs, an RC of
/// 1 ns, the gate driver `gate`. The driver also switches the capacitor of the ramp and, 5 ps later, a
/// load; the trigger is a logic part at the gate.
fn driven_by_digital_parts(gate: &str) -> String {
    let pins = "RIN=10MEG ROUT=10 VOL=0 VOH=5 HYSTWD=1 TH=2.5";
    let part = format!("D_BUFFER {pins} STORED_DELAY=0 OUT_DELAY");
    format!(
        "VI i 0 10\nVC c 0 PUL V1=0 V2=5 FREQ=100k DRATIO=0.02 DELAY=0.1u OFF_UNTIL_DELAY=YES\n\
         IR 0 p 3u\nCR p 0 10p IC=0\nSR p 0 dn 0 MH IC=CLOSE\nVK r x 5 AC 1\n\
         S1 i a g 0 MS IC=OPEN\n!RD 0 a MD IC=1\nL1 a b 10u IC=1.5\nVO b 0 6\nH1 r p VO 1\n\
         AS GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 s c MODEL=MB\n\
         AC GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 w x MODEL=MC\n\
         AL GND_REF=1 N_INPUT=2 N_OUTPUT=2 0 q n s w MODEL=ML\n\
         AO GND_REF=1 N_INPUT=1 N_OUTPUT=2 0 d dn q MODEL=MB\nRF d f 1k\nCF f 0 1p IC=0\n\
         A3 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 h d MODEL=M3\nVY y 0 5\nRY y u 1k\nSY u 0 h 0 MH IC=OPEN\n\
         {gate}\n!DB m 0 g g MA IC=0\nRM m 0 1MEG\n\
         .model MS VCSW RON=1u ROFF=1G TH=2.5 HYSTWD=0.1 LOGIC=POS\n\
         .model MH VCSW RON=1 ROFF=100G TH=2.5 HYSTWD=0.1 LOGIC=POS\n\
         .model MD VPWLR NSEG=2 X0=-1 Y0=-1n X1=0 Y1=0 X2=1 Y2=1MEG\n\
         .model MA AND2 TH=2.5 HYSTWD=1 VOL=0 VOH=5 RIN=10MEG ROUT=50 LOGIC=POS\n\
         .MODEL MB {part}=100p\n.MODEL M3 {part}=5p\n\
         .MODEL MC D_BUFFER RIN=1000G ROUT=10 VOL=0 VOH=5 TH=0 HYSTWD=1u OUT_DELAY=100p STORED_DELAY=0\n\
         .MODEL ML D_SRLATCH {pins} OUT_DELAY=100p SET_RESET_LEVEL=1 DOM=R\n"
    )
}

/// `(card of the gate driver, its delay)`: the output at the gate, with a capacitor of 100 pF behind its
/// 10 ohm, and behind a resistor or a source.
const GATES: [(&str, f64); 4] = [
    ("A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 g f MODEL=MB", 0.0),
    (
        "A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 g f MODEL=MB\nCG g 0 100p",
        1e-9 * std::f64::consts::LN_2,
    ),
    (
        "A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 g1 f MODEL=MB\nRG g1 g 10\nRL g 0 100k",
        0.0,
    ),
    (
        "A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 g1 f MODEL=MB\nRG g1 0 1k\nE1 g 0 g1 0 1",
        0.0,
    ),
];

/// What a digital output drives jumps: a switch, a logic input and a digital input behind it change with
/// it. The `.ac` follows the closed form, the switch as late as the delays and the RC (5 V to 2 V and
/// 0 to 3 V) make it, and two sizes of the tone agree at every node.
#[test]
fn the_answer_of_a_circuit_that_digital_parts_drive() {
    for (gate, more) in GATES {
        let deck = driven_by_digital_parts(gate);
        let list = [0, 1, 2, 3].map(|k| 2e3 * 10f64.powf(0.5 * f64::from(k)));
        let meas: String = (list.iter().enumerate())
            .flat_map(|(k, f)| {
                ["re", "im"].map(|p| format!(".meas ac {p}{k} FIND {p}(I(L1)) AT {f:.12e}\n"))
            })
            .collect();
        let (get, said) = run(&format!(
            "{deck}.POP TRIG_GATE=!DB TRIG_COND=0_TO_1 MAX_PERIOD=15u\n.AC DEC 2 2k 70k\n\
             .options meascplxfmt=cartesian\n{meas}"
        ))
        .unwrap();
        assert!(!said.contains("WARNING"), "{gate}: {said}");
        let late = 400e-12 + 1.01e-9 * 2.5f64.ln() + more;
        for (k, f) in list.iter().enumerate() {
            let want = by_its_peak(*f, late);
            let got = (get(&format!("re{k}")), get(&format!("im{k}")));
            let off = (got.0 - want.0).hypot(got.1 - want.1) / want.0.hypot(want.1);
            assert!(
                off < 1e-4,
                "{gate} {f} Hz: {got:?}, not {want:?} ({off:.1e})"
            );
        }
    }
}

/// The largest distance (A) of the coil currents after each of 20 periods, the same start with 500 and
/// with 550, 600, 645 steps a period.
fn apart(deck: &str) -> f64 {
    let currents = |n: u32| {
        let meas: String = (1..=20)
            .map(|k| format!(".meas tran i{k} FIND I(L1) AT {k}0u\n"))
            .collect();
        let (get, _) = run(&format!(
            "{deck}.tran 0 200u 0 {}\n{meas}",
            10e-6 / f64::from(n)
        ))
        .unwrap();
        (1..=20)
            .map(|k| get(&format!("i{k}")))
            .collect::<Vec<f64>>()
    };
    let first = currents(500);
    let others = [550, 600, 645].map(currents);
    (others.iter().flatten().zip(first.iter().cycle()))
        .fold(0.0, |most, (a, b)| f64::max(most, (a - b).abs()))
}

/// No edge depends on where the time steps lie: 1 ps of the switch is 1 uA here. (A gate with a
/// capacitor crosses its threshold on a curve, on which the steps show a little.)
#[test]
fn edges_behind_digital_outputs_do_not_move_with_the_steps() {
    for (gate, _) in GATES {
        let most = apart(&driven_by_digital_parts(gate));
        assert!(most < 0.2e-6, "{gate}: {most:.2e} A apart");
    }
}

/// The same with a logic comparator and latch in front of the driver. The place of the crossing of the
/// comparator follows the steps by some ps here, but the driver changes with the latch, not 0.1 ns later.
#[test]
fn a_digital_input_changes_with_the_logic_part_before_it() {
    let deck = "VI i 0 10\nVC c 0 PUL V1=0 V2=5 FREQ=100k DRATIO=0.02 DELAY=0.1u OFF_UNTIL_DELAY=YES\n\
        VR p 0 SAW V1=0 V2=3 FREQ=100k DELAY=0.1u OFF_UNTIL_DELAY=YES\nVK k 0 5\n\
        S1 i a g 0 MS IC=OPEN\n!RD 0 a MD IC=1\nL1 a b 10u IC=1.5\nVO b 0 6\nH1 r p VO 1\n\
        !DC x 0 r k MC IC=0\n!DL q n 0 c x ML IC=0\nRQ q 0 1MEG\nRN n 0 1MEG\n\
        A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 g q MODEL=MB\n!DB m 0 g g MA IC=0\nRM m 0 1MEG\n\
        .model MS VCSW RON=1u ROFF=1G TH=2.5 HYSTWD=0 LOGIC=POS\n\
        .model MD VPWLR NSEG=2 X0=-1 Y0=-1n X1=0 Y1=0 X2=1 Y2=1MEG\n\
        .model MC COMP RIN=1G ROUT=50 VOL=0 VOH=5 HYSTWD=1u DELAY=0\n\
        .model MA AND2 TH=2.5 HYSTWD=1 VOL=0 VOH=5 RIN=10MEG ROUT=50 LOGIC=POS\n\
        .model ML SRFF TH=2.5 HYSTWD=1 VOL=0 VOH=5 RIN=10MEG ROUT=50 LOGIC=POS\n\
        .MODEL MB D_BUFFER RIN=10MEG TH=2.5 HYSTWD=1 ROUT=10 VOL=0 VOH=5 OUT_DELAY=20n STORED_DELAY=0\n";
    let most = apart(deck);
    assert!(most < 10e-6, "{most:.2e} A apart");
}

/// A loop with a DELAY of 1.7 periods. Pulses start with the ramp (`m` = 0.1 V/us) and end where the
/// control less `V(x)` meets it, at half the period; delayed they charge C1 with `a` = 0.03 V/us, and
/// 0.015 V/us go off all the time. When a period of `.POP` starts, three edges are on their way. A
/// load that comes later (I2) is held, for the answer too.
///
/// An edge `d` later moves `x` by `a d` after the delay, and `d (m - 0.015)` is the control less `x`
/// at the edge. With `z = exp(j w T)` and `g = a / (m - 0.015)` that is
/// `x = g (z - 1) / (z - 1 + g / z) exp(-j w Td) / (j w T)`.
#[test]
fn a_loop_with_a_delay_over_the_period() {
    let deck = "VR r 0 SAW V1=0 V2=1 FREQ=100k DELAY=0 OFF_UNTIL_DELAY=NO\nVC c 0 1 AC 1\n\
                VT t 0 0.25\n!DT k 0 r t MC IC=0\nRK k 0 1k\nE1 s r x 0 1\n!DM q 0 c s MD IC=0\n\
                RQ q 0 1k\nG1 0 x q 0 6u\nI1 x 0 15u\nC1 x 0 1n IC=0.45\n\
                I2 x 0 SQU V1=1m V2=0 FREQ=1.3k DELAY=0 OFF_UNTIL_DELAY=YES IDLE_IN_POP=YES\n\
                .model MC COMP RIN=1e12 ROUT=1m HYSTWD=1u VOL=0 VOH=5 DELAY=0\n\
                .model MD COMP RIN=1e12 ROUT=1m HYSTWD=1u VOL=0 VOH=5 DELAY=17u\n\
                .POP TRIG_GATE=!DT TRIG_COND=0_TO_1 MAX_PERIOD=15u\n";
    // from the trigger at a quarter of the period on: the edge, the two edges of the delayed pulse
    let at = [(2.5, 0.5), (4.5, 0.47), (9.5, 0.545)];
    let meas = |k: usize| format!(".meas tran x{k} FIND V(x) AT {}u\n", at[k].0);
    let (get, _) = run(&format!("{deck}{}{}{}", meas(0), meas(1), meas(2))).unwrap();
    for (k, (t, want)) in at.iter().enumerate() {
        let x = get(&format!("x{k}"));
        assert!((x - want).abs() < 1e-5, "{t} us: {x}, not {want}");
    }
    let list = [0, 1, 2, 3].map(|k| 2e3 * 10f64.powf(0.5 * f64::from(k)));
    let meas: String = (list.iter().enumerate())
        .flat_map(|(k, f)| {
            ["re", "im"].map(|p| format!(".meas ac {p}{k} FIND {p}(V(x)) AT {f:.12e}\n"))
        })
        .collect();
    let ac = ".AC DEC 2 2k 70k\n.options meascplxfmt=cartesian\n";
    let (get, said) = run(&format!("{deck}{ac}{meas}")).unwrap();
    assert!(!said.contains("V(x) is not settled"), "{said}");
    for (k, f) in list.iter().enumerate() {
        let (w, t) = (2.0 * std::f64::consts::PI * f, 10e-6);
        let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
        let turn = |t: f64| ((w * t).cos(), (w * t).sin());
        let (g, z, back) = (0.03 / 0.085, turn(t), turn(-t));
        let low = (z.0 - 1.0 + g * back.0, z.1 + g * back.1);
        let n = low.0 * low.0 + low.1 * low.1;
        let part = mul((z.0 - 1.0, z.1), (low.0 / n, -low.1 / n));
        let (re, im) = mul(part, turn(-17e-6));
        // over j w T
        let want = (g * im / (w * t), -g * re / (w * t));
        let got = (get(&format!("re{k}")), get(&format!("im{k}")));
        let off = (got.0 - want.0).hypot(got.1 - want.1) / want.0.hypot(want.1);
        assert!(off < 2e-3, "{f} Hz: {got:?}, not {want:?} ({off:.1e})");
    }
}
