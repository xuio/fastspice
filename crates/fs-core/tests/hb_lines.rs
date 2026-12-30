//! `.ac ... hb`, `.loopgain` and `.noise ... hb` where several mixing products meet: tones that are
//! multiples of each other, products that only a larger set has, frequencies near 0 Hz. Every value
//! has a closed form.

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::Analysis;
use fs_ir::output::Waveforms;

/// 4 k T at 27 C.
const KT4: f64 = 4.0 * 1.3806503e-23 * 300.15;

fn try_text(text: &str, tier: ExecTier) -> Result<(Waveforms, RunStats), String> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = fs_spec::manifest_dir!().join("../../tests/decks/hb");
    // (wasm has neither a temporary folder nor process ids)
    let (tmp, id) = if cfg!(target_family = "wasm") {
        ("/tmp".into(), 0)
    } else {
        (std::env::temp_dir(), std::process::id())
    };
    let f = tmp.join(format!("fs_hbl_{id}_{n}.net"));
    let text = text.replace("DIR/", &format!("{}/", dir.display()));
    std::fs::write(&f, text).unwrap();
    let d = fs_front::load(&f, &fs_front::FrontOptions::default()).expect("deck loads");
    std::fs::remove_file(&f).unwrap();
    if d.has_errors() {
        return Err(d.render_diagnostics());
    }
    let c = (d.circuits.into_iter().next()).map(std::sync::Arc::unwrap_or_clone);
    let c = c.unwrap();
    let p = plan(&c, &PlanOptions::default()).map_err(|d| format!("{d:?}"))?;
    let mut w = Waveforms::default();
    let mut s = Sim::new(&p).unwrap();
    let r = match c.analyses[0] {
        Analysis::Ac { .. } => s.run_ac(tier, &mut w),
        Analysis::Noise { .. } => s.run_noise(tier, &mut w),
        Analysis::Hb { .. } => s.run_hb(tier, &mut w),
        _ => s.run_tran(tier, &mut w),
    };
    match r {
        Ok(st) => Ok((w, st)),
        Err(SimError::OpFailed { reason }) => Err(reason),
        Err(SimError::RunDeclined { key, reason }) => Err(format!("{key}: {reason}")),
        Err(e) => Err(e.to_string()),
    }
}

fn run(text: &str) -> (Waveforms, RunStats) {
    try_text(&format!("* t\n{text}.end\n"), ExecTier::Check)
        .unwrap_or_else(|e| panic!("{e}\n{text}"))
}

/// The size of a column at the first frequency; real columns (`.noise`) as they are.
fn first(w: &Waveforms, name: &str) -> f64 {
    let k = (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns));
    let v = &w.data[k];
    if v.len() == w.scale.len() {
        return v[0];
    }
    fs_libm::hypot(v[0], v[1])
}

fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!((a - b).abs() <= tol, "{what}: {a:e}, not {b:e}");
}

fn few(s: &RunStats) -> Vec<&String> {
    (s.notes.iter())
        .filter(|n| n.contains("too few harmonics") || n.starts_with("WARNING"))
        .collect()
}

/// Two mixers with `cos 2wt` one after the other give 1/2 at the input's frequency through
/// `+-2 w`, which order=1 does not have: the output is exactly 0 there, and that is said.
#[test]
fn a_node_that_is_still_for_want_of_harmonics() {
    let ac = |order: u32| {
        run(&format!(
            "VP p 0 SINE(0 1 1Meg)\nV1 a 0 0 AC 1\nB1 m 0 V=V(a)*(1-2*V(p)*V(p))\n\
             B2 o 0 V=V(m)*(1-2*V(p)*V(p))\n.hb 1Meg order={order}\n.ac list 100k hb\n"
        ))
    };
    let (_, s) = ac(1);
    assert_eq!(few(&s).len(), 1, "{:?}", s.notes);
    assert!(few(&s)[0].contains("V(o) would change"), "{:?}", s.notes);
    let (w, s) = ac(5);
    near(first(&w, "V(o)"), 0.5, 1e-9, "V(o)");
    assert!(few(&s).is_empty(), "{:?}", s.notes);

    let noise = |order: u32| {
        run(&format!(
            "VP p 0 SINE(0 1 1Meg)\nV1 a 0 0 AC 1 Rser=50\nB1 m 0 V=V(a)*(1-2*V(p)*V(p))\n\
             B2 o 0 V=V(m)*(1-2*V(p)*V(p))\n.hb 1Meg order={order}\n.noise V(o) V1 list 100k hb\n"
        ))
    };
    let (_, s) = noise(1);
    assert_eq!(few(&s).len(), 1, "{:?}", s.notes);
    assert!(few(&s)[0].contains("V(onoise) would be"), "{:?}", s.notes);
    let (w, s) = noise(5);
    near(first(&w, "gain"), 0.5, 1e-9, "gain");
    // 1/2 and twice 1/4
    let want = (KT4 * 50.0 * (0.25 + 2.0 / 16.0)).sqrt();
    near(first(&w, "V(onoise)"), want, 1e-6 * want, "V(onoise)");
    assert!(few(&s).is_empty(), "{:?}", s.notes);
}

/// 1 MHz twice and 2 MHz once lead to the same line, 1/2 each; order=1 has both.
#[test]
fn two_ways_to_one_line() {
    let (w, s) = run(
        "VP p 0 SINE(0 1 1Meg)\nVQ q 0 SINE(0 1 2Meg 0 0 90)\nV1 a 0 0 AC 1\n\
         B1 o 0 V=V(a)*(1-2*V(p)*V(p)+V(q))\n.hb 1Meg 2Meg order=1\n.ac list 100k hb\n",
    );
    near(first(&w, "V(o@0:1)"), 1.0, 1e-9, "V(o@0:1)");
    assert!(few(&s).is_empty(), "{:?}", s.notes);
}

/// Products of the tones at 0 Hz belong to the loop gain.
#[test]
fn loop_gain_with_products_at_0_hz() {
    // q = 1 - 2 p^2 at every instant: no feedback
    let (w, _) = run(
        "VP p 0 SINE(0 1 1Meg)\nVQ q 0 SINE(0 1 2Meg 0 0 90)\nR1 a 0 1\nVT a b 0\n\
         B1 a 0 I=0.4*(V(q)-1+2*V(p)*V(p))*V(b)\n.hb 1Meg 2Meg order=7\n.ac list 100k hb\n\
         .loopgain VT\n",
    );
    near(first(&w, "loopgain(vt)"), 0.0, 1e-9, "no feedback");
    let (w, _) = run(
        "V1 a 0 SINE(0 1 1k)\nV2 b 0 SINE(0 1 2k 0 0 90)\nR1 p 0 1\nVP p q 0\n\
         B1 p 0 I=V(q)*(1/(1-0.4*(1-2*V(a)*V(a))*V(b))-1)\n.hb 1k 2k order=3\n\
         .ac list 100 hb\n.loopgain VP\n",
    );
    near(first(&w, "loopgain(vp)"), 0.25, 1e-6, "with feedback");
}

/// The loop gain itself is solved with more harmonics, without any AC source.
#[test]
fn loop_gain_with_too_few_harmonics() {
    let one = |order: u32| {
        run(&format!(
            "VP p 0 SINE(0 1 1Meg)\nR1 a 0 1\nVT a b 0\nB1 a 0 I=(2.6-3.2*V(p)*V(p))*V(b)\n\
             .hb 1Meg order={order}\n.ac list 100k hb\n.loopgain VT\n"
        ))
    };
    let (w, s) = one(40);
    near(first(&w, "loopgain(vt)"), 0.2, 1e-9, "enough");
    assert!(few(&s).is_empty(), "{:?}", s.notes);
    let (_, s) = one(1);
    assert_eq!(few(&s).len(), 1, "{:?}", s.notes);
    assert!(
        few(&s)[0].contains("loopgain(vt) at 1.0000e5 Hz would be"),
        "{:?}",
        s.notes
    );

    // a pumped amplifier: right at both ends of the sweep, wrong where the gain is 1
    let two = |order: u32| {
        run(&format!(
            "VK p 0 SINE(0 1.5 1Meg)\nB1 out 0 I=5m*V(y)*exp(2*V(p))\nR1 out 0 1k\nC1 out 0 100p\n\
             VP out y 0\n.hb 1Meg order={order} oversample=16\n.ac dec 20 10k 10Meg hb\n.loopgain VP\n"
        ))
        .1
    };
    let s = two(1);
    assert_eq!(few(&s).len(), 1, "{:?}", s.notes);
    assert!(few(&s)[0].contains("loopgain(vp) at"), "{:?}", s.notes);
    let s = two(20);
    assert!(few(&s).is_empty(), "{:?}", s.notes);
}

/// A sideband of several tones at the input's own frequency has no image: one band, once.
#[test]
fn no_image_of_the_input_itself() {
    for tones in ["1k 2k", "1Meg 2Meg"] {
        let (w, _) = run(&format!(
            "V1 o 0 0 AC 1 Rser=50\n.hb {tones} order=3\n.noise V(o) V1 list 100 hb 2:-1\n"
        ));
        near(first(&w, "V(nfssb)"), 0.0, 1e-9, "one band");
        near(first(&w, "V(nfdsb)"), 0.0, 1e-9, "one band");
    }
}

/// The multiplier `1 + 3 cos 2wt` in two parts, one through 1 MHz squared and one through
/// 2 MHz: 3/2 to each side, under either name of the line.
#[test]
fn noise_through_two_ways_to_one_line() {
    for k in ["2:0", "0:1", "4:-1"] {
        let (w, _) = run(&format!(
            "V1 a 0 0 AC 1 Rser=50\nVP p 0 SINE(0 1 1Meg)\nVQ q 0 SINE(0 1 2Meg 0 0 90)\n\
             B1 o 0 V=V(a)*(3-4*V(p)*V(p)+V(q))\n.hb 1Meg 2Meg order=4 maxorder=1\n\
             .noise V(o) V1 list 100k hb {k}\n"
        ));
        near(first(&w, "gain"), 1.5, 1e-9, k);
        let want = (KT4 * 50.0 * 5.5).sqrt();
        near(first(&w, "V(onoise)"), want, 1e-6 * want, k);
        let db = |r: f64| 10.0 * fs_libm::log10(r);
        // the source at 290 K here and there
        near(first(&w, "V(nfssb)"), db(5.5 / 2.25), 1e-6, k);
        near(first(&w, "V(nfdsb)"), db(5.5 / 4.5), 1e-6, k);
    }
    // the channel of a switch whose conductance is b (1 + 0.8 cos 2wt)^2; the 2 MHz tone is not
    // connected
    for hb in ["1Meg 2Meg order=4 maxorder=1", "1Meg order=8"] {
        let (w, _) = run(&format!(
            "VP p 0 SINE(0 1 1Meg)\nVQ q 0 SINE(0 1 2Meg)\nBG g 0 V=1+(1.8-1.6*V(p)*V(p))**2\n\
             VD d 0 0 AC 1\nM1 d g 0 0 MX W=10u L=1u\n.model MX NMOS(VTO=1 KP=100u IS=1e-30)\n\
             H1 o 0 VD 1\n.hb {hb}\n.noise V(o) VD list 100k hb\n"
        ));
        let want = (KT4 * 1e-3 * 1.32).sqrt();
        near(first(&w, "V(onoise)"), want, 1e-5 * want, hb);
    }
}

/// 0.25 Hz beside a tone of 1 GHz is not 0 Hz: a line's loss is that of 0.25 Hz, and
/// flicker noise is finite.
#[test]
fn slow_noise_beside_a_fast_tone() {
    let line = "VP p 0 SINE(0 1 1G)\nV1 a 0 0 AC 1\nW1 a 0 o 0 RLGCMODEL=LX N=1 L=1\n\
                .model LX W MODELTYPE=RLGC N=1 LO=250n CO=100p RS=1m\nR1 o 0 50 noiseless\n";
    let (w, _) = run(&format!(
        "{line}.hb 1G order=1\n.noise V(o) V1 list 0.25 hb\n"
    ));
    let want = (KT4 * 1e-3 * 0.5).sqrt();
    near(first(&w, "V(w1)"), want, 1e-4 * want, "V(w1)");
    let diode = "VP p 0 SINE(0 1 1G)\nV1 d 0 0.3 AC 1\nD1 d 0 DX\nH1 o 0 V1 1\n\
                 .model DX D(IS=1p KF=1e-14 AF=2)\n";
    let (a, _) = run(&format!(
        "{diode}.hb 1G order=1\n.noise V(o) V1 list 0.25 hb\n"
    ));
    let (b, _) = run(&format!("{diode}.noise V(o) V1 list 0.25\n"));
    let want = first(&b, "V(onoise)");
    near(first(&a, "V(onoise)"), want, 1e-9 * want, "V(onoise)");
}

/// At 1.5 times the tone the sidebands -1 and -2 are at + and - half of it; nothing meets
/// k = 0 in this set.
#[test]
fn two_sidebands_on_one_line_are_said() {
    let (_, s) = run("VP p 0 SINE(0 1 1Meg 0 0 90)\nV1 a 0 0 AC 1\n\
         B1 o 0 V=V(a)*(V(p)+1-2*V(p)*V(p))\n.hb 1Meg order=2\n.options fs_hbside=2\n\
         .ac list 1.5Meg hb\n");
    let said = |n: &&String| n.contains("the sidebands @-1 and @-2 fall on the same line");
    assert_eq!(s.notes.iter().filter(said).count(), 1, "{:?}", s.notes);
}

/// An index far outside the set is no line of it, whatever it is modulo 2^32.
#[test]
fn an_index_too_large_is_refused() {
    let e = try_text(
        "* t\nVp p 0 SINE(0 1 1Meg)\nRp p 0 1k\nVs a 0 0 AC 1 Rser=50\nR1 a 0 50\n\
         .hb 1Meg 4Meg order=1,1 maxorder=1\n.noise V(a) Vs list 1k hb 0:1073741824\n.end\n",
        ExecTier::T1,
    )
    .unwrap_err();
    assert!(e.contains("not in the frequency set"), "{e}");
}

/// A name of the unshifted answer itself is not one of the sidebands left out.
#[test]
fn a_name_of_the_answer_itself() {
    let (w, s) = run(
        "Vp p 0 SINE(0 1 1Meg)\nRp p 0 1k\nVs a 0 0 AC 1\nR1 a 0 50\n\
         .hb 1Meg 2Meg order=1,1 maxorder=1\n.ac list 1k hb\n\
         .meas ac alias0 FIND mag(V(a@2:-1)) AT=1k\n",
    );
    near(first(&w, "V(a@2:-1)"), 1.0, 1e-12, "V(a)");
    let left = |n: &&String| n.contains(" 0 more left out");
    assert_eq!(s.notes.iter().filter(left).count(), 1, "{:?}", s.notes);
}

/// Names and order of the columns do not depend on the tones: `sin` times `cos` has +-j/4 at
/// the difference, and the same column has it on both sides of the crossing and for multiples.
#[test]
fn columns_do_not_depend_on_the_tones() {
    let ac = |fb: &str| {
        run(&format!(
            "Va a 0 SINE(0 1 1Meg 0 0 90)\nVb b 0 SINE(0 1 {fb})\nVs s 0 0 AC 1\n\
             B1 o 0 V=V(s)*V(a)*V(b)\nRo o 0 1k\n.options fs_hbside=2\n\
             .hb 1Meg {fb} order=1,1 maxorder=2\n.ac list 1k hb\n"
        ))
        .0
    };
    let a = ac("800k");
    for fb in ["1200k", "500k", "1Meg", "2Meg"] {
        assert_eq!(ac(fb).columns, a.columns, "{fb}");
    }
    let k = (a.columns.iter()).position(|c| c == "V(o@1:-1)").unwrap();
    for fb in ["800k", "1200k"] {
        near(ac(fb).data[k][1], 0.25, 1e-12, fb);
    }
    let noise = |fb: &str| {
        run(&format!(
            "Va a 0 SINE(0 1 1Meg)\nRa a 0 1k\nVb b 0 SINE(0 1 {fb})\nVs s 0 0 AC 1 Rser=50\n\
             .hb 1Meg {fb} order=2,2 maxorder=3\n.noise V(s) Vs list 1k hb 2:-1\n"
        ))
        .0
        .columns
    };
    assert_eq!(noise("800k"), noise("2Meg"));
}

/// A node held by an ideal source does not move with more harmonics, the current of the
/// source does. A conductance of 1 S for a third of the period: the gain is -1/3.
#[test]
fn current_of_an_ideal_source_is_checked() {
    let text = |order: u32, b: &str, save: &str| {
        format!(
            "V1 a 0 DC 1 AC 1\nVc g 0 SINE(0 1 1Meg 0 0 30)\n{b}{save}.hb 1Meg order={order}\n\
             .ac list 1k hb\n"
        )
    };
    let deck = |order: u32, b: &str, save: &str| run(&text(order, b, save));
    let said = |s: &RunStats| -> Vec<String> {
        (s.notes.iter())
            .filter(|n| n.contains("too few harmonics"))
            .cloned()
            .collect()
    };
    let b = "B1 a 0 I=if(V(g)>0.5,V(a),0)\n";
    // (its duty is 1/3 at any order: the instants are found between the samples)
    for order in [3, 7, 15] {
        let (w, s) = deck(order, b, "");
        let g = first(&w, "I(V1)");
        assert!((g - 1.0 / 3.0).abs() < 1e-9, "order {order}: {g}");
        // (its sidebands are those of the samples)
        let own = |n: &String| n.contains("@1)");
        assert!(said(&s).iter().all(own), "order {order}: {:?}", s.notes);
    }
    // two such parts that together are 1 S all the time: only their own currents move
    let two = format!("{b}B2 a 0 I=if(V(g)>0.5,0,V(a))\n");
    let (_, s) = deck(3, &two, "");
    assert!(said(&s).iter().any(|n| n.contains("I(B")), "{:?}", s.notes);
    let (w, s) = deck(3, &two, ".save I(V1)\n");
    assert!((first(&w, "I(V1)") - 1.0).abs() < 1e-9);
    assert!(said(&s).is_empty(), "{:?}", s.notes);
    // what cancels in the source is rounding, not a sideband that moves
    let (_, s) = deck(
        3,
        "B1 a 0 I=V(a)*V(g)\nB2 a 0 I=-V(a)*V(g)\n",
        ".save I(V1)\n",
    );
    assert!(said(&s).is_empty(), "{:?}", s.notes);
}

/// A small current or voltage is judged by what rounding does to it, not by the largest one
/// of the circuit.
#[test]
fn small_values_beside_large_ones_are_checked() {
    let said = |body: &str| -> Vec<String> {
        let (_, s) = run(&format!(
            "Vg g 0 SINE(0 1 1Meg)\nVa a 0 0 AC 1\n{body}.ac list 100k hb\n"
        ));
        (s.notes.iter())
            .filter(|n| n.contains("for the small signal"))
            .cloned()
            .collect()
    };
    let b = "B1 a 0 I=if(V(g)>0.42,100p*V(a),0)\n";
    // 34 pA beside an unrelated ampere, and beside one at the same source
    for big in ["Vx x 0 0 AC 1\nRx x 0 1\n", "Rx a 0 1\n"] {
        let n = said(&format!("{b}{big}.save I(B1) I(Rx)\n.hb 1Meg order=3\n"));
        assert!(n.len() == 1 && n[0].contains("I(B1"), "{big}: {n:?}");
    }
    // a node with 0.3 nV beside an unrelated one with 1 kV
    let n = said(
        "B1 0 b I=if(V(g)>0.42,1n*V(a),0)\nRb b 0 1\nVx x 0 0 AC 1k\nRx x 0 1\n\
         .hb 1Meg order=3\n",
    );
    assert!(n.len() == 1 && n[0].contains("V(b"), "{n:?}");
    // 1 mF at 1 mHz: a current of 2 uA there has nothing to do with 3 GHz times the capacitance
    let b = "C1 a 0 1e-3\nVs s 0 SINE(0 1 1G 0 0 1)\nB1 a 0 I=V(a)*1e-4/(1+(20*V(s))**2)\n";
    let (_, s) = run(&format!(
        "Va a 0 0 AC 1\n{b}.save I(Va)\n.hb 1G order=3\n.ac list 1e-3 hb\n"
    ));
    let few = |n: &&String| n.contains("too few harmonics") && n.contains("I(Va");
    assert!(s.notes.iter().any(|n| few(&n)), "{:?}", s.notes);
    // two currents of 1.3 A cancel behind the source's series resistance: rounding
    let (_, s) = run(
        "V1 0 a 0 Rser=1m\nVc c 0 0 AC 1\nG1 a 0 c 0 -1.3\nVs s 0 SINE(0 1 1Meg 0 0 17)\n\
         B1 a 0 I=V(c)*(1.3+1e-15*V(s))\n.save I(V1)\n.hb 1Meg order=3\n.ac list 1k hb\n",
    );
    assert!(
        !s.notes.iter().any(|n| n.contains("for the small signal")),
        "{:?}",
        s.notes
    );
    // a mixer whose two inputs are equal carries nothing, and the mean of its derivatives is 0: it
    // hides no 5 uV that come over sidebands the set does not have
    for (null, order, few) in [
        ("+1e4*(V(a)-V(b))*V(g)", 1, true),
        ("+1e7*(V(a)-V(b))*V(g)", 1, true),
        ("", 1, true),
        ("+1e4*(V(a)-V(b))*V(g)", 2, false),
        ("+1e7*(V(a)-V(b))*V(g)", 2, false),
    ] {
        let n = said(&format!(
            "Vb b 0 0 AC 1\nB1 x 0 V=V(a)*(1-2*V(g)*V(g))\n\
             B2 out 0 V=1e-5*V(x)*(1-2*V(g)*V(g)){null}\nR1 out 0 1k\n.save V(out)\n\
             .hb 1Meg order={order}\n"
        ));
        let found = n.iter().any(|n| n.contains("V(out"));
        assert_eq!(found, few, "{null} order={order}: {n:?}");
    }
    // a switch of 1 mOhm at 500 kOhm has no voltage while it conducts: 0.07 V instead of 0.64 V is no
    // rounding
    let n = said(
        "Rs a out 500k\nS1 out 0 g 0 sw\n.model sw SW(Ron=1m Roff=1G Vt=0.5 Vh=-0.2)\n\
         .save V(out)\n.hb 1Meg order=3\n",
    );
    assert!(n.len() == 1 && n[0].contains("V(out"), "{n:?}");
    // 0.5 nV that need more sidebands beside currents that cancel: neither sure to be rounding nor sure
    // to be more, so both values are said
    for (order, open) in [(1, true), (2, false)] {
        let (_, s) = run(&format!(
            "Vg g 0 SINE(0 1 1Meg)\nVa a 0 0 AC 1\nVb b 0 0 AC 1\nB1 x 0 V=V(a)*(1-2*V(g)*V(g))\n\
             B2 out 0 V=1e-9*V(x)*(1-2*V(g)*V(g))+(V(a)-V(b))*(1+V(g))\nR1 out 0 1k\n\
             .save V(out)\n.hb 1Meg order={order}\n.ac list 100k hb\n"
        ));
        let n = s.notes.iter().find(|n| n.contains("not clear whether"));
        assert_eq!(n.is_some(), open, "order={order}: {:?}", s.notes);
        assert!(n.is_none_or(|n| n.contains("V(out) would be 5.0000e-10 instead of")));
    }
    // a balanced bridge: what its middle carries is rounding on every set
    let n = said(
        "R1 a p 1.1k\nB1 p 0 I=V(p)*(1+0.3*V(g))/3.3k\nR2 a m 2.2k\nB2 m 0 I=V(m)*(1+0.3*V(g))/6.6k\n\
         R3 p m 1k\n.save I(R3)\n.hb 1Meg order=15\n",
    );
    assert!(n.is_empty(), "{n:?}");
}
