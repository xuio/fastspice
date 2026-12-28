//! Port elements (`P ... port=`) and RF ports (`V ... portnum`) in the ordinary analyses:
//! a voltage source with z0 in series, so every value has the bits of the deck with `Rser=`.

mod common;

use fs_out::plot::Column;

const FORMS: [&str; 3] = [
    "V1 a 0 DC 2 AC 1 30 Rser=50\nV2 b 0 SIN(0 1 1meg) Rser=75\n",
    "P1 a 0 DC 2 AC 1 30 port=1\nP2 b 0 port=2 z0=75 SIN(0 1 1meg)\n",
    "V1 a 0 DC 2 AC 1 30 portnum 1\nV2 b 0 SIN(0 1 1meg) portnum 2 z0 75\n",
];

/// Every value of every plot as bits, in column order.
fn bits(run: &common::Run) -> Vec<u64> {
    let mut v = Vec::new();
    for c in run.plots.iter().flat_map(|p| &p.cols) {
        match c {
            Column::Real(x) => v.extend(x.iter().map(|x| x.to_bits())),
            Column::Complex(z) => {
                v.extend(z.iter().flat_map(|z| [z.re.to_bits(), z.im.to_bits()]));
            }
        }
    }
    v
}

fn run(form: &str, card: &str, mode: &str) -> Result<common::Run, String> {
    let text = format!("* ports\n{form}R1 a m 30\nR2 m b 70\nC3 m 0 1n\n{card}\n.end\n");
    common::try_run_text("ports", &text, &["--mode", mode])
}

#[test]
fn ports_are_sources_with_z0() {
    for card in [".op", ".tran 2u", ".ac dec 5 1k 100meg"] {
        for mode in ["run", "check"] {
            let want = run(FORMS[0], card, mode).unwrap();
            assert!(!bits(&want).is_empty());
            for form in &FORMS[1..] {
                let got = run(form, card, mode).unwrap();
                assert_eq!(bits(&got), bits(&want), "{card} {mode}\n{form}");
            }
        }
    }
    // 2 V behind 50 + 30 + 70 + 75 ohm: the source voltage is the open-circuit one
    let p = run(FORMS[1], ".op", "run").unwrap();
    let va = common::real(&p.plots[0], "v(a)")[0];
    assert!((va - 2.0 * 175.0 / 225.0).abs() < 1e-6, "{va}");
}

#[test]
fn port_currents_have_a_column() {
    let p = run(FORMS[1], ".ac dec 5 1k 100meg", "run").unwrap();
    for c in ["i(p1)", "i(p2)"] {
        assert!(
            p.plots[0].column(c).is_some(),
            "{c}: {:?}",
            p.plots[0].names
        );
    }
}
