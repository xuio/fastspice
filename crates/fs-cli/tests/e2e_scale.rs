//! `.scale`: factors on the C, R and L inside a subcircuit part. The numbers beside the
//! runs are the same model with the values typed in by hand, or closed forms.

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use common::{Run, complex, real, try_run_text};
use fs_out::plot::Column;
use fs_spec::OutputTimeout as _;

fn run(name: &str, body: &str) -> Run {
    try_run_text(name, &format!("* t\n{body}\n.end\n"), &["--raw-double"])
        .unwrap_or_else(|e| panic!("{e}"))
}

fn refused(name: &str, body: &str) -> String {
    match try_run_text(name, &format!("* t\n{body}\n.end\n"), &[]) {
        Ok(r) => panic!("{name} ran: {}", r.log),
        Err(e) => e,
    }
}

/// Every column of plot `k` of `a` has the bits of plot `l` of `b`.
fn same(a: &Run, k: usize, b: &Run, l: usize) {
    let (a, b) = (&a.plots[k], &b.plots[l]);
    assert_eq!(a.names, b.names);
    let bits = |c: &Column| -> Vec<u64> {
        match c {
            Column::Real(v) => v.iter().map(|x| x.to_bits()).collect(),
            Column::Complex(v) => (v.iter())
                .flat_map(|z| [z.re.to_bits(), z.im.to_bits()])
                .collect(),
        }
    };
    for ((x, y), n) in a.cols.iter().zip(&b.cols).zip(&a.names) {
        assert!(bits(x) == bits(y), "{n} differs");
    }
}

/// A part with every kind of value: `[C, R, L]` are what the model computes or has typed in.
fn part(v: [&str; 13]) -> String {
    let [c1, rs, ls, rp, c2, r1, rb, l1, rl, q, flux, cp, b1] = v;
    format!(
        ".subckt PART a b CN=1u\n\
         C1 a x {c1} Rser={rs} Lser={ls} Rpar={rp} Cpar={cp}\n\
         X1 x b INNER\n.ends\n\
         .subckt INNER a b\nC2 a m {c2}\nR1 a m {r1}\nR2 m b R={rb}\nB1 m b R={b1}\n\
         L1 m n {l1} Rser={rl}\nL2 n b Flux={flux}\nC3 m b Q={q}\n\
         L3 b k 1u Rser=1\nL4 k b 1u Rser=1\nK1 L3 L4 0.5\n.ends\n"
    )
}

const MODEL: [&str; 13] = [
    "{CN*0.9}",
    "3m",
    "1n",
    "1Meg",
    "100n",
    "{2*50}",
    "{50+V(m,b)}",
    "2u",
    "20m",
    "{1n*x+0.1n*x*x}",
    "{1u*tanh(x)}",
    "10p",
    "70+V(m,b)",
];

/// C x 0.62, R x 1.1, L x 1.3, worked out by hand.
const BY_HAND: [&str; 13] = [
    "0.558u",
    "3.3m",
    "1.3n",
    "1.1Meg",
    "62n",
    "110",
    "{(50+V(m,b))*1.1}",
    "2.6u",
    "22m",
    "{(1n*x+0.1n*x*x)*0.62}",
    "{(1u*tanh(x))*1.3}",
    "6.2p",
    "(70+V(m,b))*1.1",
];

const DRIVE: &str = "V1 in 0 PULSE(0 1 1u 1u 1u 20u 50u) AC 1\nRs in p 10\nX_C7 p 0 PART\n";

#[test]
fn a_scaled_model_is_the_model_with_the_values_typed_in() {
    let hand = part(BY_HAND).replace("1u Rser=1\n", "1.3u Rser=1.1\n");
    for (i, card) in [".op", ".ac dec 5 100 10Meg", ".tran 0 100u 0 0.2u"]
        .iter()
        .enumerate()
    {
        let deck = |m: &str, scale: &str| run("byhand", &format!("{DRIVE}{m}{scale}{card}"));
        let plain = deck(&part(MODEL), "");
        let scaled = deck(&part(MODEL), ".scale X_C7 C=0.62 R=1.1 L=1.3\n");
        same(&scaled, 0, &deck(&hand, ""), 0);
        same(
            &deck(&part(MODEL), ".scale X_C7 C=1 R=1 L=1\n"),
            0,
            &plain,
            0,
        );
        // the factors do something
        if i == 1 {
            assert_ne!(
                complex(&plain.plots[0], "v(p)"),
                complex(&scaled.plots[0], "v(p)")
            );
        }
        let l = "X_C7: C x 0.62 (4 values), R x 1.1 (8 values), L x 1.3 (5 values)";
        assert!(scaled.log.contains(l), "{}", scaled.log);
        assert!(scaled.log.contains("X_C7.X1.C3"), "{}", scaled.log);
        assert!(
            scaled.log.contains("the factor comes on top"),
            "{}",
            scaled.log
        );
    }
}

/// Three capacitors behind 1, 100 and 1000 ohm: at 1 kHz the part is mostly a resistor and what it
/// shows there is not half, but each value is halved once, as the closed form of the ladder says.
#[test]
fn a_ladder_is_scaled_value_by_value() {
    let steps: [(f64, f64); 3] = [(1e3, 1e-6), (100.0, 100e-9), (1.0, 0.0)];
    let f: [f64; 2] = [1e-3, 1e3];
    let r = run(
        "ladder",
        "V1 a 0 AC 1\nX1 a 0 P\n.subckt P 1 2\nR1 1 3 1\nC1 3 2 100n\nR2 3 4 100\nC2 4 2 1u\n\
         R3 4 5 1k\nC3 5 2 50u\n.ends\n.scale X1 C=0.5\n.ac list 1m 1k",
    );
    for (got, f) in complex(&r.plots[0], "i(v1)").iter().zip(f) {
        let w = 2.0 * std::f64::consts::PI * f * 0.5;
        // from the far end: the admittance behind each resistor
        let (mut g, mut b): (f64, f64) = (0.0, w * 50e-6);
        for (r, c) in steps {
            let d = (1.0 + r * g).powi(2) + (r * b).powi(2);
            (g, b) = ((g + r * (g * g + b * b)) / d, b / d + w * c);
        }
        let size = g.hypot(b);
        assert!(
            (got.0 + g).abs() < 1e-8 * size && (got.1 + b).abs() < 1e-8 * size,
            "{f}"
        );
    }
}

/// The capacitance that `.ac` shows, in F: the source of 1 V sees the part alone.
fn farad(r: &Run, name: &str) -> f64 {
    let i = complex(&r.plots[0], name)[0].1;
    i.abs() / (2.0 * std::f64::consts::PI * 1e3)
}

#[test]
fn patterns_and_exact_names() {
    let r = run(
        "pattern",
        "V1 a 0 AC 1\nV2 b 0 AC 1\nV3 c 0 AC 1\nV4 d 0 AC 1\n\
         X_C1 a 0 P\nX_C2 b 0 P\nX_D3 c 0 P\nX4 d 0 BOX\n\
         .subckt P 1 2\nC1 1 2 1u\n.ends\n.subckt BOX 1 2\nXC1 1 2 P\n.ends\n\
         .param k=0.5\n.scale X_C* C={k}\n.scale x_c2 X4.XC1 C=0.25\n.ac list 1k",
    );
    for (n, want) in [
        ("i(v1)", 0.5e-6),
        ("i(v2)", 0.25e-6),
        ("i(v3)", 1e-6),
        ("i(v4)", 0.25e-6),
    ] {
        let c = farad(&r, n);
        assert!((c / want - 1.0).abs() < 1e-9, "{n}: {c}");
    }
}

#[test]
fn a_stepped_factor_has_the_bits_of_single_runs() {
    let deck = |k: &str| {
        let m = part(MODEL);
        run(
            "step",
            &format!("{DRIVE}{m}.scale X_C7 C={{k}} R={{2-k}}\n{k}\n.tran 0 60u 0 0.5u"),
        )
    };
    let all = deck(".step param k list 0.5 0.8 1");
    assert_eq!(all.plots.len(), 3);
    for (i, k) in ["0.5", "0.8", "1"].iter().enumerate() {
        same(&all, i, &deck(&format!(".param k={k}")), 0);
    }
    assert_eq!(all.log.matches("C x ").count(), 1, "{}", all.log);
}

/// 10 % on an element inside the part and the factor of the part multiply: 5 V over 10 kOhm and
/// 10 kOhm x 2 x (1 +- 0.1).
#[test]
fn a_tolerance_inside_the_part_multiplies() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-scale-tol-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = "* t\nV1 in 0 5\nR1 in out 10k\nX1 out 0 P\n.subckt P a b\nR1 a b 10k\n.ends\n\
                .scale X1 R=2\n.tran 1u\n.meas tran vout find V(out) at 0.5u\n.end\n";
    std::fs::write(dir.join("a.cir"), deck).unwrap();
    let plan = "deck = \"a.cir\"\nruns = 20\n[tolerance]\n\"x1.R1\" = { tol = \"10%\", dist = \
                \"corner\" }\n[goal]\nvout = { min = 1, max = 4 }\n";
    std::fs::write(dir.join("a.toml"), plan).unwrap();
    let o = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
        .args(["tol", "a.toml", "--no-ltspice-lib", "--json", "--restart"])
        .current_dir(&dir)
        .output_timeout()
        .unwrap();
    std::fs::remove_dir_all(&dir).ok();
    let out = String::from_utf8_lossy(&o.stdout);
    let j: serde_json::Value = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}"));
    let mut seen: Vec<f64> = (j["goals"][0]["worst"].as_array().expect("worst").iter())
        .map(|w| w["value"].as_f64().unwrap())
        .collect();
    seen.sort_by(f64::total_cmp);
    let want = [5.0 * 18.0 / 28.0, 5.0 * 22.0 / 32.0];
    assert_eq!(seen.len(), 2, "{out}");
    for (s, w) in seen.iter().zip(want) {
        assert!((s - w).abs() < 1e-6, "{seen:?} {want:?}");
    }
}

#[test]
fn what_is_not_scaled_is_named() {
    let r = run(
        "named",
        "V1 a 0 1 AC 1\nX1 a 0 P\nX2 a 0 Q\n\
         .subckt P 1 2\nC1 1 2 1u\nG1 1 2 VALUE={1u*V(1,2)}\nD1 1 2 DM\nT1 1 2 3 2 Z0=50 TD=1n\n\
         R1 3 2 50\n.model DM D(CJO=1n)\n.ends\n.subckt Q 1 2\nC1 1 2 1u\n.ends\n\
         .scale X* C=0.5 R=2\n.ac list 1k",
    );
    for want in [
        "X1.G1: controlled sources are not scaled",
        "X1.D1: diodes, transistors and switches are not scaled",
        "X1.T1: not scaled",
        "no R to scale in X2",
    ] {
        assert!(r.log.contains(want), "{want}: {}", r.log);
    }
    // R= alone does not reach the channel of a transistor or the contact of a switch
    let r = run(
        "channel",
        "V1 a 0 1\nX1 a 0 P\n.subckt P 1 2\nR1 1 3 1m\nM1 3 1 2 2 NM\nS1 1 2 1 2 SM\n\
         .model NM NMOS(KP=1m VTO=0.5)\n.model SM SW(Ron=1 Roff=1Meg Vt=0.5)\n.ends\n\
         .scale X1 R=1.2\n.op",
    );
    let want = "X1.M1, X1.S1: diodes, transistors and switches are not scaled";
    assert!(r.log.contains(want), "{}", r.log);
}

#[test]
fn refusals() {
    let deck = |card: &str| {
        format!(
            "V1 a 0 1\nC7 a 0 1u\nX1 a 0 P\nX2 a 0 BOX\n.subckt P 1 2\nC1 1 2 1u\n.ends\n\
             .subckt BOX 1 2\nXC1 1 2 P\n.ends\n{card}\n.op"
        )
    };
    for (card, want) in [
        (".scale X9 C=0.5", "there is no subcircuit part X9"),
        (".scale C7 C=0.5", "C7 is not a subcircuit"),
        (".scale X1 C=0.5 R=1", "R= reaches no R"),
        (".scale X1 C=0", "above 0"),
        (".scale X1 C=-1", "above 0"),
        (".scale X1", "parts and factors"),
        (".scale C=1", "parts and factors"),
        (".scale X1 C=1 C=2", "given twice"),
        (".scale X1 K=1", "unknown word K=1"),
        (".scale X1 C=0.5\n.scale X1 C=0.6", "two cards name X1"),
        (".scale X2 X2.XC1 C=0.5", "lies inside X2"),
        (
            ".subckt Z 1 2\n.scale X1 C=1\nR1 1 2 1\n.ends",
            "belongs into the deck",
        ),
    ] {
        let e = refused("refused", &deck(card));
        assert!(e.contains(want), "{card}: {e}");
    }
}

/// An S-parameter file is refused by name, also when it lies inside a scaled part it is named.
#[test]
fn an_s_parameter_file_is_no_part() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-scale-snp-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("s.s2p");
    // a series resistor of 100 ohm between the ports
    let rows: String = (0..5)
        .map(|k| format!("{}e6 0.5 0 0.5 0 0.5 0 0.5 0\n", k * 100))
        .collect();
    std::fs::write(&file, format!("# Hz S RI R 50\n{rows}")).unwrap();
    let snp = format!(".snp S \"{}\"\n", file.display());
    let body = format!(
        "V1 a 0 1 AC 1\nX1 a b S\nR1 b 0 50\nX2 a 0 P\n{snp}.subckt P 1 2\nC1 1 2 1u\nR1 3 2 50\n\
         X3 1 3 S\n.ends\n.ac list 1Meg\n"
    );
    // by its card, and with the file on the X line itself
    let direct = format!(
        "V1 a 0 1 AC 1\nX1 a b \"{}\"\nR1 b 0 50\n.ac list 1Meg\n",
        file.display()
    );
    for body in [&body, &direct] {
        let e = refused("snp", &format!("{body}.scale X1 C=0.5"));
        assert!(e.contains("X1 is an S-parameter file"), "{e}");
    }
    let r = run("snp", &format!("{body}.scale X* C=0.5"));
    assert!(r.log.contains("X1 is an S-parameter file"), "{}", r.log);
    assert!(r.log.contains("X2.X3: not scaled"), "{}", r.log);
    std::fs::remove_dir_all(&dir).ok();
}

/// The card in an included file is refused by name.
#[test]
fn a_library_has_no_scale_card() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-scale-lib-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let lib = dir.join("m.lib");
    std::fs::write(&lib, ".subckt P 1 2\nC1 1 2 1u\n.ends\n.scale X1 C=0.5\n").unwrap();
    for word in ["include", "lib"] {
        let e = refused(
            "lib",
            &format!("V1 a 0 1\nX1 a 0 P\n.{word} \"{}\"\n.op", lib.display()),
        );
        assert!(e.contains(".scale belongs into the deck itself"), "{e}");
    }
    std::fs::remove_dir_all(&dir).ok();
}

/// Rser= on a V source and Rpar=, Cpar= on a B source inside the part follow their letter.
#[test]
fn the_values_on_sources_follow() {
    let r = run(
        "onsource",
        "X1 a 0 P\nR1 a 0 10\n.subckt P 1 2\nV1 1 2 3 Rser=10\n.ends\n.scale X1 R=2\n.op",
    );
    let v = real(&r.plots[0], "v(a)")[0];
    assert!((v - 1.0).abs() < 1e-9, "{v}");
    // 10 ohm x 2 beside 1 uF x 0.5
    let r = run(
        "onb",
        "V1 a 0 AC 1\nX1 a 0 P\n.subckt P 1 2\nB1 1 2 I=0 Rpar=10 Cpar=1u\n.ends\n\
         .scale X1 R=2 C=0.5\n.ac list 1k",
    );
    let (re, im) = complex(&r.plots[0], "i(v1)")[0];
    let y = 2.0 * std::f64::consts::PI * 1e3 * 0.5e-6;
    assert!(
        (re + 0.05).abs() < 1e-9 && (im + y).abs() < 1e-9,
        "{re} {im}"
    );
}
