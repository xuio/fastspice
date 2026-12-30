//! IGBT decks (`Z`, `.model NIGBT` / `PIGBT`) end to end. The numbers are those of the
//! independent script `scripts/featval/igbtmodel.py`, which solves the published equations by
//! nested bisection.

mod common;
use common::{complex, meas_lines, real, rel, try_run_text};

fn run(name: &str, body: &str) -> common::Run {
    try_run_text(
        name,
        &format!("* {name}\n.options reltol=1e-6 numdgt=15\n{body}\n.end\n"),
        &[],
    )
    .unwrap_or_else(|e| panic!("{name}: {e}"))
}

fn refused(name: &str, body: &str, key: &str) {
    match try_run_text(name, &format!("* {name}\n{body}\n.end\n"), &[]) {
        Ok(_) => panic!("{name} ran"),
        Err(e) => assert!(e.contains(key), "{name}: {e}"),
    }
}

/// Bias points: the default card, saturation and knee, area on the element, m, temperature,
/// another card, and the same cards as a PIGBT with every sign turned.
#[test]
fn operating_points_are_those_of_the_script() {
    let other = "vt=5.5 kf=2 theta=.05 tau=1u";
    for (k, (card, inst, cards, vc, vg, want)) in [
        ("", "", "", 5.0, 10.0, 10.6720701),
        ("", "", "", 1.5, 15.0, 5.43212212),
        ("", "", "", 20.0, 6.0, 1.38236496),
        ("", "2e-5", "", 5.0, 10.0, 12.339435),
        ("", "m=3", "", 5.0, 10.0, 32.0162102),
        ("", "", ".temp 125", 5.0, 10.0, 8.83246395),
        ("", "temp=125", "", 5.0, 10.0, 8.83246395),
        (other, "", "", 5.0, 10.0, 5.81933204),
        // hot: the diffusion voltage at the charge Q0 is above 0.6 V (once refused)
        ("", "", ".temp 150", 5.0, 10.0, 8.52748113),
        ("", "", ".temp 175", 5.0, 10.0, 8.26304011),
        ("tau=100n", "", ".temp 150", 5.0, 10.0, 3.05720901),
        ("tau=100n", "", ".temp 150", 0.6, 5.5, 0.00618441923),
    ]
    .into_iter()
    .enumerate()
    {
        let n = run(
            &format!("igbt_op{k}"),
            &format!(
                "VC c 0 {vc}\nVG g 0 {vg}\nZ1 c g 0 ig {inst}\n.model ig NIGBT({card})\n{cards}\n.op"
            ),
        );
        let p = &n.plots[0];
        let i = real(p, "ic(z1)")[0];
        assert!(rel(i, want, 0.0) < 1e-6, "point {k}: {i} script {want}");
        assert_eq!(real(p, "ie(z1)")[0] + i + real(p, "ig(z1)")[0], 0.0);
        let mirrored = if !card.contains("vt=") {
            format!("vt=-4.7 {card}")
        } else {
            card.replace("vt=", "vt=-")
        };
        let q = run(
            &format!("igbt_oq{k}"),
            &format!(
                "VC c 0 -{vc}\nVG g 0 -{vg}\nZ1 c g 0 ig {inst}\n.model ig PIGBT({mirrored})\n{cards}\n.op"
            ),
        );
        let j = real(&q.plots[0], "ic(z1)")[0];
        assert!(rel(j, -want, 0.0) < 1e-6, "PIGBT point {k}: {j}");
    }
}

/// Blocking and conducting devices behind a load start without Gmin stepping, in `.op` and before
/// a `.tran` (the start-up rules were once left out there).
#[test]
fn starts_directly() {
    for vg in [0, 7, 15] {
        for an in [".op", ".tran 1u"] {
            let r = run(
                &format!("igbt_start{vg}{}", &an[1..3]),
                &format!(
                    "V1 c 0 300\nR1 c d 30\nVG g 0 {vg}\nZ1 d g 0 ig\n.model ig NIGBT(tau=1u)\n{an}"
                ),
            );
            assert!(r.log.contains("Direct Newton"), "{vg} V {an}: {}", r.log);
        }
    }
}

/// Without a collector voltage there is no current, also where a sweep comes back to 0 V with the
/// gate on (the start-up rule for the base charge once fired on round-off there).
#[test]
fn no_current_without_voltage() {
    let r = run(
        "igbt_zero",
        "VC c 0 0\nVG g 0 0\nZ1 c g 0 ig\n.model ig NIGBT(area=1.43642e-05 agd=9.93043e-06 \
         bvf=1.26374 bvn=3.88819 cgs=3.87608e-09 coxd=1.7088e-08 jsne=2.09734e-13 kf=1.68712 \
         kp=0.28402 mun=1008.9 mup=363.423 nb=204719000000000.0 tau=1.74308e-07 theta=0.0406914 \
         vt=5.40961 vtd=4.18199 wb=0.00012604 subthres=0)\n.dc VC 0 10 0.25 VG list 4.40961 \
         5.90961 8.4 15\n.options abstol=1e-12 vntol=1e-9",
    );
    let mut at0 = Vec::new();
    for p in &r.plots {
        let (v, i) = (real(p, "v(c)"), real(p, "ic(z1)"));
        at0.extend(v.iter().zip(i).filter(|x| *x.0 == 0.0).map(|x| *x.1));
    }
    assert_eq!(at0.len(), 4);
    assert!(at0.iter().all(|i| i.abs() < 1e-12), "{at0:?}");
}

/// The currents under the names of LTspice 26 (`Ic Ig Ie`) and of LTspice 17 (`Id Is`), in an
/// expression, a measurement and `.save`; words of the card the model does not have, and the
/// threshold of a PIGBT that is never off, are named.
#[test]
fn current_names_and_notes() {
    let deck = "VC c 0 5\nVG g 0 9\nZ1 c g 0 ig\nZ2 0 g c pg\nB1 b 0 V=Ic(Z1)+Id(Z1)+Ie(Z1)+Is(Z1)\n\
                .model ig NIGBT(rg=5 foo=3)\n.model pg PIGBT()\n.dc VC 1 5 1\n\
                .meas dc a MAX Ic(Z1)\n.meas dc b MAX Id(Z1)\n.meas dc c MIN Ie(Z1)\n.meas dc d MIN Is(Z1)";
    let r = run("igbt_names", deck);
    let text = &r.log;
    assert!(
        text.contains(
            "IGBT model ig: not a parameter of this model, ignored (as LTspice): rg, foo"
        ),
        "{text}"
    );
    assert!(
        text.contains("a PIGBT with VT=4.7 conducts at Vge = 0"),
        "{text}"
    );
    let m = meas_lines(r.log.lines().filter(|l| l.contains("(z1))")));
    assert_eq!(m.len(), 4, "{text}");
    assert!(
        m[0].1 > 1.0 && m[0].1 == m[1].1 && m[2].1 == m[3].1,
        "{m:?}"
    );
    assert!(real(&r.plots[0], "v(b)").iter().all(|v| v.abs() < 1e-9));

    let s = run(
        "igbt_save",
        "VC c 0 5\nVG g 0 9\nZ1 c g 0 ig\n.model ig NIGBT()\n.save Id(Z1) V(*)\n.dc VC 1 5 1",
    );
    let names: Vec<&str> = s.plots[0].names.iter().map(String::as_str).collect();
    assert_eq!(names, ["vc", "V(c)", "V(g)", "Ic(Z1)"]);
}

/// Admittance at the terminals, blocking and conducting; noise: LTspice's two sources, shot
/// noise 2 q Ic and KFN Ic^AFN / f from collector to emitter.
#[test]
fn small_signal_and_noise() {
    // (gate volt, collector volt, Ycc, Ycg, Ygc, Ygg) at 100 kHz
    type Y = (f64, f64);
    let points: [(f64, f64, [Y; 4]); 2] = [
        (
            0.0,
            25.0,
            [
                (5.82631294e-5, 7.21298041e-5),
                (-3.10575555e-5, -3.84513593e-5),
                (-7.63035934e-7, -2.51263462e-5),
                (4.0679228e-7, 4.16528053e-4),
            ],
        ),
        (
            10.0,
            5.0,
            [
                (7.69761885e-1, -0.07610606),
                (2.28045191, -0.32966454),
                (-8.94890362e-7, -0.00109588),
                (-2.20257986e-6, 0.00151981),
            ],
        ),
    ];
    for (k, (vg, vc, want)) in points.into_iter().enumerate() {
        for (drive, a, b) in [("c", want[0], want[2]), ("g", want[1], want[3])] {
            let ac = |n: &str| if n == drive { "AC 1" } else { "" };
            let r = run(
                &format!("igbt_ac{k}{drive}"),
                &format!(
                    "VC c 0 {vc} {}\nVG g 0 {vg} {}\nZ1 c g 0 ig\n.model ig NIGBT()\n.ac list 1e5",
                    ac("c"),
                    ac("g")
                ),
            );
            for (col, w) in [("ic(z1)", a), ("ig(z1)", b)] {
                let y = complex(&r.plots[0], col)[0];
                let e = fs_libm::hypot(y.0 - w.0, y.1 - w.1) / fs_libm::hypot(w.0, w.1);
                assert!(e < 2e-4, "Vge {vg} drive {drive} {col}: {y:?} script {w:?}");
            }
        }
    }
    let r = run(
        "igbt_noise",
        "VC c a 20\nRL a 0 1\nVG g 0 8 AC 1\nZ1 c g 0 ig\n.model ig NIGBT(kfn=1e-18 afn=1.5)\n\
         .noise V(a) VG dec 1 10 1e3\n.temp 90",
    );
    let p = &r.plots[0];
    // the load resistor is no source here: the current noise flows through RL alone, less what
    // the output conductance of the IGBT takes
    let op = run(
        "igbt_noiseop",
        "VC c a 20\nRL a 0 1\nVG g 0 8\nZ1 c g 0 ig\n.model ig NIGBT()\n.op\n.temp 90",
    );
    let i = real(&op.plots[0], "ic(z1)")[0];
    let (sid, fid) = (real(p, "v(z1.sid)"), real(p, "v(z1.fid)"));
    let q = 1.602176462e-19;
    let ratio = fs_libm::powi(fid[0] / sid[0], 2);
    let want = 1e-18 * fs_libm::pow(i, 1.5) / 10.0 / (2.0 * q * i);
    assert!(rel(ratio, want, 0.0) < 1e-6, "{ratio} {want}");
    let through = sid[0] / (2.0 * q * i).sqrt();
    assert!(through > 0.95 && through < 1.0, "{through}");
}

/// Two terminals on one node, node 0 or another: each current in `.ac` is that of its terminal,
/// the same as with a source of 0 V in between.
#[test]
fn terminals_on_one_node_stay_apart() {
    let r = run(
        "igbt_tied",
        "V1 c 0 10 AC 1\nZ1 c 0 0 ig\nVG g2 0 0\nVE e2 0 0\nZ2 c g2 e2 ig\nVT t 0 0\nZ3 c t t ig\n\
         .model ig NIGBT()\n.ac list 1e5",
    );
    let p = &r.plots[0];
    for i in ["ic", "ig", "ie"] {
        let w = complex(p, &format!("{i}(z2)"))[0];
        for z in ["z1", "z3"] {
            let y = complex(p, &format!("{i}({z})"))[0];
            let e = fs_libm::hypot(y.0 - w.0, y.1 - w.1) / fs_libm::hypot(w.0, w.1);
            assert!(e < 1e-9, "{i}({z}): {y:?}, apart {w:?}");
        }
    }
}

const DIODE: &str = ".model dd D(Ron=20m Vfwd=1)";

/// An inductive half bridge with ideal diodes and no capacitors: at every commutation a diode
/// pulls the collector of the blocking IGBT below its emitter.
#[test]
fn half_bridge_runs() {
    let r = run(
        "igbt_bridge",
        &format!(
            "VB p 0 400\nZ1 p g1 o ig\nD1 o p dd\nZ2 o g2 0 ig\nD2 0 o dd\nLL o x 200u\nRL x m 5\n\
             C1 p m 100u\nC2 m 0 100u\nVG1 g1 o PULSE(0 15 1u 50n 50n 23u 50u)\n\
             VG2 g2 0 PULSE(0 15 26u 50n 50n 23u 50u)\n.model ig NIGBT(tau=1u)\n{DIODE}\n.tran 500u\n\
             .meas tran i RMS I(LL) FROM 300u TO 500u\n.meas tran lo MIN V(o)\n.meas tran hi MAX V(o)"
        ),
    );
    let m = meas_lines(r.log.lines());
    // 200 V over 200 uH for 25 us: a triangle of 25 A peak to peak, less by 5 ohm (time constant
    // 40 us) and the forward voltages
    assert!(m[0].1 > 5.0 && m[0].1 < 7.5, "{m:?}");
    assert!(m[1].1 > -2.0 && m[1].1 < -0.9, "{m:?}");
    assert!(m[2].1 < 402.0 && m[2].1 > 400.9, "{m:?}");
}

/// A run that goes on from a saved state inside the current tail has the bits of the first run.
#[test]
fn saved_state_in_the_tail() {
    let dir = fs_spec::tempdir::TempDir::new("fs-e2e-igbt");
    let deck = |tran: &str| {
        format!(
            "* tail\n.options numdgt=15\nVD d 0 300\nRL d c 30\nVG gg 0 PULSE(0 15 1u 100n 100n 6.9u 40u)\n\
             RG gg g 25\nZ1 c g 0 ig\n.model ig NIGBT()\n{tran}\n.end\n"
        )
    };
    let one = |name: &str, tran: &str| {
        use fs_spec::OutputTimeout as _;
        let f = dir.path().join(name).with_extension("net");
        std::fs::write(&f, deck(tran)).unwrap();
        let o = std::process::Command::new(fs_spec::bin_exe!("fastspice"))
            .arg("-b")
            .arg(&f)
            .output_timeout()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        fs_out::raw::read_raw(&std::fs::read(f.with_extension("raw")).unwrap())
            .unwrap()
            .plots
            .remove(0)
    };
    let a = one("a", ".tran 0 20u 0 100n save at=9u");
    let b = one("b", ".tran 0 11u 0 100n start=a.fst");
    let n = b.x().len();
    assert!(n > 50, "{n}");
    let ic = real(&b, "ic(z1)");
    assert!(ic[0] > 0.5 && ic[n - 1] < 0.6 * ic[0], "no tail: {ic:?}");
    for col in ["v(c)", "v(g)", "ic(z1)", "ig(z1)"] {
        let (x, y) = (real(&a, col), real(&b, col));
        for (x, y) in x[x.len() - n..].iter().zip(y) {
            assert_eq!(x.to_bits(), y.to_bits(), "{col}");
        }
    }
}

/// `.hb` and what builds on it refuse an IGBT: they read `C(q) dv/dt` of its base charge as
/// `d(C(q) v)/dt` (16 % off at 400 V and 1 MHz). `emc` takes `.tran ... steady` instead.
#[test]
fn harmonic_balance_refuses_it() {
    let net =
        "VD d 0 400\nRL d c 10\nVG g 0 SINE(7 1 300k) AC 1\nZ1 c g 0 ig\n.model ig NIGBT(tau=1u)";
    for (k, an) in [
        ".hb 300k",
        ".hb 300k\n.ac list 1k hb",
        ".hb 300k\n.noise V(c) VG list 1k hb",
    ]
    .into_iter()
    .enumerate()
    {
        for words in ["the charge in an IGBT's base", "use .tran ... steady"] {
            refused(&format!("igbt_hb{k}"), &format!("{net}\n{an}"), words);
        }
    }
}

#[test]
fn what_does_not_fit_is_named() {
    let bias = "VC c 0 5\nVG g 0 9";
    refused(
        "igbt_nmf",
        &format!("{bias}\nZ1 c g 0 mf\n.model mf NMF(vto=-1)\n.op"),
        "MESFETs",
    );
    refused(
        "igbt_agd",
        &format!("{bias}\nZ1 c g 0 ig\n.model ig NIGBT(agd=2e-5)\n.op"),
        "agd must not be larger than area",
    );
    refused(
        "igbt_i",
        &format!("{bias}\nZ1 c g 0 ig\nB1 b 0 V=I(Z1)\n.model ig NIGBT()\n.op"),
        "multi-terminal",
    );
}
