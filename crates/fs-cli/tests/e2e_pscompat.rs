//! R/C/L model names after the value, and `T_ABS` of D, Q, M and R models, end to end.
//! LTspice-dialect decks against LTspice 17.2.4 (`tests/decks/front/pscompat/`, fixtures
//! `tests/fixtures/ltspice/front/pscompat/`): same values, and a warning wherever LTspice's log
//! says it ignored something. PSpice-dialect decks: both R orders are the same circuit.

mod common;
use common::{Run, real, try_run_text};
use fs_out::plot::{Column, Plot};

/// Decks LTspice runs (dropping the word) that we decline, with the key.
const DECLINED: &[(&str, &str)] = &[
    ("rc_r_unknown", "lt:elem:R:nosuch"),
    ("rc_r_diode", "lt:elem:R:dx"),
];

/// Every value of every column as bits.
fn bits(plots: &[Plot]) -> Vec<(String, Vec<u64>)> {
    let col = |c: &Column| match c {
        Column::Real(v) => v.iter().map(|x| x.to_bits()).collect(),
        Column::Complex(v) => v
            .iter()
            .flat_map(|z| [z.re.to_bits(), z.im.to_bits()])
            .collect(),
    };
    plots
        .iter()
        .flat_map(|p| p.names.iter().cloned().zip(p.cols.iter().map(col)))
        .collect()
}

fn run(name: &str, body: &str, args: &[&str]) -> Result<Run, String> {
    let args = [&["--raw-double"], args].concat();
    try_run_text(name, &format!("* synthetic\n{body}\n.end\n"), &args)
}

#[test]
fn decks_match_ltspice() {
    let root = common::root();
    let decks = root.join("tests/decks/front/pscompat");
    if !fs_spec::test_input(&decks.join("rc_r_vm.net")) {
        return;
    }
    let mut names: Vec<String> = std::fs::read_dir(&decks)
        .unwrap()
        .flatten()
        .filter_map(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_suffix(".net").map(str::to_string)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 28, "{names:?}");
    let mut bad = Vec::new();
    for name in &names {
        let fx = |ext: &str| {
            let p = format!("tests/fixtures/ltspice/front/pscompat/{name}.{ext}");
            fs_spec::read_test_bytes(root.join(&p)).unwrap_or_else(|| panic!("{p}"))
        };
        let text = fs_spec::read_test_input(decks.join(format!("{name}.net"))).expect("deck");
        let r = try_run_text(name, &text, &["--raw-double"]);
        if let Some((_, key)) = DECLINED.iter().find(|(n, _)| n == name) {
            match r {
                Err(e) if e.contains(key) => {}
                Err(e) => bad.push(format!("{name}: expected {key}: {e}")),
                Ok(_) => bad.push(format!("{name}: expected {key}, it runs")),
            }
            continue;
        }
        let r = match r {
            Ok(r) => r,
            Err(e) => {
                bad.push(format!("{name}: {e}"));
                continue;
            }
        };
        // the front-end warning appears exactly where LTspice reports the ignored word
        let lt_log = fs_out::log::decode_log(&fx("log"));
        let lt_ignored =
            lt_log.contains("Unknown parameter") || lt_log.contains("Unrecognized parameter");
        let ours = r.stderr.contains(":model-ignored") || r.stderr.contains(":t_abs-ignored");
        if lt_ignored != ours {
            bad.push(format!(
                "{name}: LTspice ignored: {lt_ignored}, our warning: {ours}: {}",
                r.stderr
            ));
        }
        let lt = fs_out::raw::read_raw(&fx("raw"))
            .expect("LTspice raw")
            .plots;
        let col = match name.split('_').nth(1).unwrap() {
            "r" | "tabs" => "i(r1)",
            "c" => "i(c1)",
            "l" => "i(l1)",
            "d" => "i(d1)",
            "q" => "ic(q1)",
            _ => "id(m1)",
        };
        let values = |plots: &[Plot]| -> Vec<(f64, f64)> {
            plots.iter().flat_map(|p| common::complex(p, col)).collect()
        };
        let (o, l) = (values(&r.plots), values(&lt));
        let abs = |re: f64, im: f64| (re * re + im * im).sqrt();
        let worst = o
            .iter()
            .zip(&l)
            .map(|(o, l)| abs(o.0 - l.0, o.1 - l.1) / abs(l.0, l.1))
            .fold(0.0, fs_spec::fmax);
        if l.is_empty() || o.len() != l.len() || worst.is_nan() || worst > 1e-5 {
            bad.push(format!("{name} {col}: ours {o:?} LTspice {l:?}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `T_ABS=85` in the model is `temp=85` on the instance, bit for bit, whatever `.temp` says.
#[test]
fn t_abs_is_the_instance_temperature() {
    let drive = "V1 in 0 SIN(0 5 100k)\nR1 in a 1k\n";
    for (k, (line, model)) in [
        ("D1 a 0 MX", "D(IS=1f CJO=10p TT=10n TNOM=25"),
        ("Q1 c a 0 MX\nV2 v 0 5\nR2 v c 1k", "NPN(BF=50 CJE=5p TF=1n"),
        (
            "M1 c a 0 0 MX L=1u W=10u\nV2 v 0 5\nR2 v c 1k",
            "NMOS(LEVEL=1 VTO=1 KP=100u CGSO=1n",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (dev, rest) = line.split_once('\n').unwrap_or((line, ""));
        for dl in ["ltspice", "pspice"] {
            let sim = |tag: &str, inst: &str, extra: &str| {
                let body = format!(
                    "{drive}{dev}{inst}\n{rest}\n.model MX {model}{extra})\n.temp 40\n.tran 0 20u 0 50n"
                );
                let r = run(&format!("ta{k}{dl}{tag}"), &body, &["--dialect", dl]);
                bits(&r.unwrap_or_else(|e| panic!("{e}")).plots)
            };
            let t_abs = sim("m", "", " T_ABS=85");
            assert!(t_abs[0].1.len() > 100, "{dev}: {} points", t_abs[0].1.len());
            assert!(t_abs == sim("i", " temp=85", ""), "{dev} {dl}");
            assert!(t_abs != sim("n", "", ""), "{dev} {dl}: T_ABS has no effect");
        }
    }
}

/// PSpice and ngspice decks: `R a b value model` is `R a b model value`. An LTspice deck gives
/// the bare value and says so.
#[test]
fn resistor_model_orders() {
    let sim = |dl: &str, line: &str| {
        let body = format!(
            "V1 in 0 1\nR1 in a {line}\nR2 a 0 50\n.model RMOD RES(TC1=1m TC2=2u)\n.temp 85\n.op"
        );
        run("ro", &body, &["--dialect", dl]).unwrap_or_else(|e| panic!("{e}"))
    };
    for dl in ["pspice", "ngspice"] {
        let (a, b) = (sim(dl, "100 RMOD"), sim(dl, "RMOD 100"));
        assert!(bits(&a.plots) == bits(&b.plots), "{dl}");
        assert!(!a.stderr.contains("model-ignored"), "{}", a.stderr);
    }
    let (a, b) = (sim("ltspice", "100 RMOD"), sim("ltspice", "100"));
    assert!(bits(&a.plots) == bits(&b.plots));
    assert!(a.stderr.contains("lt:elem:R:model-ignored"), "{}", a.stderr);
    let v = real(&sim("ltspice", "RMOD 100").plots[0], "v(a)")[0];
    assert!(v < real(&a.plots[0], "v(a)")[0], "{v}");
}

/// A word after the value that names no model of the family declines in every dialect.
#[test]
fn unknown_word_after_the_value_declines() {
    for dl in ["ltspice", "pspice", "ngspice"] {
        for (word, model) in [("nosuch", ""), ("dx", ".model DX D(IS=1f)")] {
            let body = format!("V1 a 0 1\nR1 a 0 100 {word}\n{model}\n.op");
            let e = run("uw", &body, &["--dialect", dl])
                .err()
                .expect("a decline");
            assert!(e.contains(&format!("lt:elem:R:{word}")), "{dl}: {e}");
        }
    }
}

/// The settings of a PSpice deck change no bit, and SKIPBP starts from the IC= values:
/// v(b) = 1 - 0.75 exp(-t/RC), i(L) = 1 mA (1 - 0.8 exp(-t R/L)).
#[test]
fn settings_of_a_pspice_deck_change_nothing() {
    let ckt = "V1 a 0 1\nR1 a b 1k\nC1 b 0 1u IC=0.25\nR2 a c 1k\nL1 c 0 1 IC=0.2m Rser=0\n";
    let set = ".lib \"nom.lib\"\n.OPTIONS ADVCONV STEPGMIN PREORDER THREADS=8\n\
               .OPTIONS EXPAND LIBRARY LIST NODE OPTS NOMOD NOPAGE\n\
               .AUTOCONVERGE ITL1=1000 ITL2=1000 ITL4=1000 RELTOL=0.05 ABSTOL=1.0E-6 VNTOL=.001 \
               PIVTOL=1.0E-10\n";
    let ps = &["--dialect", "pspice"];
    let plain = run("ps_plain", &format!("{ckt}.tran 0 5m 0 5u uic"), ps).unwrap();
    let with = run("ps_set", &format!("{ckt}{set}.TRAN 0 5m 0 5u SKIPBP"), ps).unwrap();
    assert_eq!(bits(&plain.plots), bits(&with.plots));
    assert!(
        with.stderr.contains("not used: ADVCONV, "),
        "{}",
        with.stderr
    );
    let p = &with.plots[0];
    let (t, v, i) = (real(p, "time"), real(p, "v(b)"), real(p, "i(l1)"));
    assert!(t.len() > 900 && t.last().is_some_and(|t| (t - 5e-3).abs() < 1e-9));
    // before its first point a `uic` run writes LTspice's unsolved vector (0 at t = 0) and a row
    // interpolated from it
    let rows = t.iter().zip(v).zip(i).filter(|r| *r.0.0 > 0.9e-10);
    for ((t, v), i) in rows {
        let e = fs_libm::exp(-t / 1e-3);
        assert!((v - (1.0 - 0.75 * e)).abs() < 1e-5, "t={t} v={v}");
        assert!((i - 1e-3 * (1.0 - 0.8 * e)).abs() < 1e-8, "t={t} i={i}");
    }
    // with the operating point the bias comes from the circuit, .ac and .dc run too
    for card in [".op", ".dc V1 0 1 0.5", ".ac dec 5 10 10k"] {
        let a = run("ps_a", &format!("{ckt}{card}"), ps).unwrap();
        let b = run("ps_b", &format!("{ckt}{set}{card}"), ps).unwrap();
        assert_eq!(bits(&a.plots), bits(&b.plots), "{card}");
    }
    let e = run("ps_c", &format!("{ckt}.options icres=1\n.op"), ps)
        .err()
        .unwrap();
    assert!(e.contains("lt:option:icres"), "{e}");
}
