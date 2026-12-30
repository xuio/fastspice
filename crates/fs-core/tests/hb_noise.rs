//! `.noise ... hb`: noise while a large signal is on, against closed forms, `.noise`
//! without a large tone, `.ac ... hb` source by source, the covariance equation and `.tran` with
//! random sources.

use std::fmt::Write;

use fs_core::{ExecTier, PlanOptions, RunStats, Sim, SimError, plan};
use fs_ir::Analysis;
use fs_ir::output::Waveforms;

const PI: f64 = std::f64::consts::PI;
const Q: f64 = 1.602176462e-19;
const KT: f64 = 1.3806503e-23 * 300.15;
const VT: f64 = KT / Q;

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
    let f = tmp.join(format!("fs_hbn_{id}_{n}.net"));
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

/// T0 and T1 in lockstep.
fn run(text: &str) -> (Waveforms, RunStats) {
    try_text(text, ExecTier::Check).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

fn run_err(text: &str) -> String {
    match try_text(text, ExecTier::T1) {
        Ok(_) => panic!("no error\n{text}"),
        Err(e) => e,
    }
}

fn said<'a>(s: &'a RunStats, what: &str) -> Vec<&'a String> {
    s.notes.iter().filter(|n| n.contains(what)).collect()
}

/// No word about the noise or the large signal beside those that are always there.
fn quiet(s: &RunStats) {
    for what in ["WARNING", "too few", "could not", "NaN"] {
        assert!(said(s, what).is_empty(), "{:?}", s.notes);
    }
}

fn col<'a>(w: &'a Waveforms, name: &str) -> &'a [f64] {
    let k = (w.columns.iter())
        .position(|c| c.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| panic!("{name} in {:?}", w.columns));
    &w.data[k]
}

/// The power density of a column, by row.
fn power(w: &Waveforms, name: &str) -> Vec<f64> {
    col(w, name).iter().map(|v| v * v).collect()
}

#[track_caller]
fn close(got: f64, want: f64, tol: f64, what: &str) {
    let d = (got / want - 1.0).abs();
    assert!(d <= tol, "{what}: {got:e} against {want:e}: {d:.1e}");
}

/// Modified Bessel function by its series.
fn bessel_i(n: i32, x: f64) -> f64 {
    let n = n.unsigned_abs();
    let mut t = (1..=n).fold(1.0, |t, k| t * x / 2.0 / f64::from(k));
    let mut s = 0.0;
    for k in 1..200u32 {
        s += t;
        t *= x * x / 4.0 / (f64::from(k) * f64::from(k + n));
    }
    s
}

/// Integral of a density over a logarithmic sweep: a power law between two points.
fn integral(f: &[f64], s: &[f64]) -> f64 {
    let mut sum = s[0] * f[0];
    for i in 1..f.len() {
        let l = fs_libm::log(f[i] / f[i - 1]);
        let e = fs_libm::log(s[i] / s[i - 1]) / l + 1.0;
        let x = e * l;
        // (exp(x) - 1) / x
        let g = if x.abs() < 1e-6 {
            1.0 + x / 2.0
        } else {
            fs_libm::expm1(x) / x
        };
        sum += s[i - 1] * f[i - 1] * l * g;
    }
    sum
}

/// Every kind of device with noise: without a tone the columns of `.noise`.
#[test]
fn no_tone_is_noise() {
    let parts = "* t\nVT t 0 SINE(0 0 10Meg)\nRT t a 1k\n\
VCC vcc 0 5\nVS s 0 0.6 AC 1 Rser=50\nRS s a 50\nL1 a b 100n Rser=0.1 Rpar=20k\nC1 b 0 10p\n\
C2 a h 1n Rser=3 m=2\nT1 b 0 c 0 Z0=60 Td=2n\nRC c 0 70\n\
XS c d SNP2\n.snp SNP2 DIR/cf_snp_on.s2p\nRD d 0 50\nD1 b e DX\nRE e 0 200\n\
RB vcc h 100k\nCB b h 1n\nQ1 q h 0 QX\nRQ vcc q 1k\n\
M1 md mg ms 0 MX W=20u L=1u\nRM vcc md 500\nRG vcc mg 100k\nRG2 mg 0 100k\nCG b mg 20p\nRSS ms 0 100\n\
M2 vcc mg pd pd PX\nRP pd 0 300\nJ1 jd b js JX\nRJ vcc jd 1k\nRJS js 0 300\nCJ jd q 5p\nCM md q 5p\nCP pd q 5p\n\
.model DX D(IS=1e-12 N=1.05 CJO=4p TT=1n RS=2 KF=1e-14 AF=1.2)\n\
.model QX NPN(IS=1e-15 BF=100 RB=20 RC=2 RE=0.5 CJE=1p CJC=0.7p TF=30p VAF=60 KF=1e-13 AF=1)\n\
.model MX NMOS(VTO=1 KP=100u LAMBDA=0.02 CGSO=1n CGDO=1n TOX=20n KF=1e-25 RD=5 RS=5)\n\
.model PX VDMOS(VTO=1.5 KP=0.1 RD=0.1 RS=0.05 RG=3 CGDMAX=50p CGDMIN=10p CGS=30p KF=1e-26)\n\
.model JX NJF(VTO=-2 BETA=1m CGS=2p CGD=1p KF=1e-15 RD=15 RS=10)\n\
.options reltol=1e-9 vntol=1e-13 abstol=1e-16 gmin=1e-18\n";
    let (one, _) = run(&format!("{parts}.noise V(q) VS dec 3 10k 300Meg\n.end\n"));
    let (two, st) = run(&format!(
        "{parts}.hb 10Meg order=5\n.noise V(q) VS dec 3 10k 300Meg hb\n.end\n"
    ));
    quiet(&st);
    assert_eq!(two.columns[..one.columns.len()], one.columns);
    for d in [
        "d1.sid", "d1.fid", "m1.sid", "m1.fid", "m2.sid", "j1.sid", "c2", "l1",
    ] {
        let n = one.columns.iter().filter(|c| c.to_lowercase().contains(d));
        assert!(n.count() > 0, "{d} in {:?}", one.columns);
    }
    let mut worst = (0.0, String::new());
    for (k, n) in one.columns.iter().enumerate() {
        for (r, f) in one.scale.iter().enumerate() {
            let (a, b) = (two.data[k][r], one.data[k][r]);
            let d = if b == 0.0 {
                a.abs()
            } else {
                (a / b - 1.0).abs()
            };
            if d.is_nan() || d > worst.0 {
                worst = (d, format!("{n} at {f}: {a:e} {b:e}"));
            }
        }
    }
    // `.hb` ends 1e-3 of reltol from its solution: close enough here
    assert!(worst.0 < 5e-12, "{worst:?}");
    for n in ["V(gain@1)", "V(gain@-1)"] {
        assert!(col(&two, n).iter().all(|v| *v < 1e-14), "{n}");
    }
}

/// Switch, ideal diode and the parts `.hb` makes of `ddt` and `delay`.
#[test]
fn no_tone_is_noise_with_ideal_parts() {
    let parts = "* t\nVT t 0 SINE(0 0 10Meg)\nRT t a 1k\nVS q 0 1.3 AC 1 Rser=50\n\
VSW sw 0 0.9\nSW1 q sx sw 0 SX\nRSX sx 0 5k\nDI q di DZ\nRDI di 0 7k\n\
B3 0 dd I=1u*V(sx)+1p*ddt(V(di))+1u*delay(V(q),3n)\nRDD dd 0 1k\nCDD dd q 1p\n\
.model SX SW(RON=100 ROFF=1Meg VT=0.5 VH=-0.3)\n.model DZ D(RON=5k ROFF=1G VFWD=0.1)\n\
.options reltol=1e-9 vntol=1e-13 abstol=1e-16\n";
    let (one, _) = run(&format!("{parts}.noise V(dd) VS dec 3 10k 300Meg\n.end\n"));
    let (two, st) = run(&format!(
        "{parts}.hb 10Meg order=5\n.noise V(dd) VS dec 3 10k 300Meg hb\n.end\n"
    ));
    quiet(&st);
    for n in [
        "gain",
        "V(sw1)",
        "V(di)",
        "V(rdi)",
        "V(rdd)",
        "V(vs)",
        "V(onoise)",
    ] {
        for (a, b) in col(&two, n).iter().zip(col(&one, n)) {
            assert!(*a > 0.0, "{n}");
            close(*a, *b, 1e-12, n);
        }
    }
}

/// A voltage times a clock: the noise that goes through is `sum |c_k|^2 S(f + k f0)`.
#[test]
fn noise_through_a_switch() {
    // clock with the levels 0.5 +- 0.5 (duty 1/2) or +-1, smooth or hard
    let deck = |b: &str, order: u32, side: u32| {
        format!(
            "* t\nV1 a 0 0 AC 1\nR1 a n 1k\nR2 n 0 1k\nVC c 0 SINE(0 1 10Meg)\n\
             B1 o 0 V=V(n)*{b}\nR3 o p 1n\nR4 p 0 1Meg\n\
             .hb 10Meg order={order}\n.noise V(o) V1 list 1k 3.3Meg 77Meg hb {side}\n.end\n"
        )
    };
    let s = 4.0 * KT * 500.0;
    let (w, st) = run(&deck("(0.5+0.5*V(c))", 3, 0));
    quiet(&st);
    for p in power(&w, "V(onoise)") {
        close(p, 0.375 * s, 1e-9, "raised cosine");
    }
    // 1/4 + 2 sum over the odd k up to the order of 1/(pi k)^2, the rest up to 1/2 is left out
    let tail = |order: i32, share: f64, level: f64| {
        let sum = |n: i32| {
            (1..=n)
                .step_by(2)
                .map(|k| 1.0 / fs_libm::powi(PI * f64::from(k), 2))
        };
        share + 2.0 * level * sum(order).sum::<f64>()
    };
    for (b, half, all) in [
        ("if(V(c)>1e-6,1,0)", tail(63, 0.25, 1.0), 0.5),
        ("if(V(c)>1e-6,1,-1)", tail(63, 0.0, 4.0), 1.0),
    ] {
        let (w, st) = run(&deck(b, 63, 1));
        assert!(said(&st, "too few").is_empty(), "{:?}", st.notes);
        for p in power(&w, "V(onoise)") {
            // an edge falls between two of 256 samples
            close(p, half * s, 5e-3, b);
            close(p, all * s, 1e-2, b);
        }
    }
    // with few harmonics the missing part is said, with the order to use
    // (the lines 5 and 7 have 1.3 %; samples for the edges: 32 of them are refused)
    let few = deck("if(V(c)>1e-6,1,0)", 3, 0).replace("order=3", "order=3 oversample=32");
    let (_, st) = run(&few);
    let n = said(
        &st,
        "NOTICE: .noise hb: too few harmonics for the noise (order=3)",
    );
    assert!(n.len() == 1 && n[0].contains("order=7"), "{:?}", st.notes);
}

/// A switch without a capacitor beside it: the density at every frequency is the mean over the time of
/// `4 k T R(t)`, and of the switch's own part of it.
#[test]
fn noise_of_a_switch_that_switches() {
    let deck = |part: &str, order: u32| {
        format!(
            "* t\nV1 a 0 0 AC 1\nVG g 0 SINE(0 1 10Meg)\nR1 a o 1k\n{part}\n\
             .hb 10Meg order={order}\n.noise V(o) V1 list 1k 3.3Meg 77Meg hb\n.end\n"
        )
    };
    let duty = 0.5 - fs_libm::asin(0.3) / PI;
    let both = |r: f64| 1e3 * r / (1e3 + r);
    let mean = |on: f64, off: f64| 4.0 * KT * (duty * on + (1.0 - duty) * off);
    let all = mean(both(300.0), both(30e3));
    let own = mean(
        fs_libm::powi(both(300.0), 2) / 300.0,
        fs_libm::powi(both(30e3), 2) / 30e3,
    );
    for (part, name) in [
        (
            "S1 o 0 g 0 SX\n.model SX SW(Ron=300 Roff=30k Vt=0.3 Vh=0)",
            "V(s1)",
        ),
        (
            "RW g c 1k\nVC c 0 0\nW1 o 0 VC WX\n.model WX CSW(Ron=300 Roff=30k It=0.3m Ih=0)",
            "V(w1)",
        ),
    ] {
        // (an edge falls between two samples: 1024 of them)
        let (w, st) = run(&deck(part, 255));
        assert!(said(&st, "too few").is_empty(), "{:?}", st.notes);
        for (p, q) in power(&w, "V(onoise)").iter().zip(power(&w, name)) {
            close(*p, all, 2e-3, part);
            close(q, own, 5e-3, name);
        }
        // the total and the gains are good to 1 %, the switch's own part not (8 %): that is said
        let wide = (part.replace("Ron=300", "Ron=10")).replace("Roff=30k", "Roff=3Meg");
        let (_, st) = run(&deck(&wide, 63));
        let n = said(&st, "NOTICE: .noise hb: too few harmonics for the noise");
        assert!(n.len() == 1 && n[0].contains(name), "{:?}", st.notes);
    }
}

/// Of several columns that are off the notice names the one that is most.
#[test]
fn the_column_that_changes_most_is_named() {
    let deck = "* t\nVC c 0 SINE(0 1 1Meg)\nV1 a 0 0 AC 1 Rser=50\nS1 a o c 0 SX\n\
                .model SX SW(Ron=10 Roff=1G Vt=0 Vh=0)\nRL o 0 100k noiseless\n\
                .hb 1Meg order=63\n.noise V(o) V1 list 10k hb 1\n.end\n";
    let (_, st) = run(deck);
    let n = said(&st, "NOTICE: .noise hb: too few harmonics for the noise");
    assert!(
        n.len() == 1 && n[0].contains("V(s1) would"),
        "{:?}",
        st.notes
    );
}

/// Noise folded from a line above the order of the check too.
#[test]
fn noise_from_above_both_sets() {
    let t9 = "(256*V(c)**9-576*V(c)**7+432*V(c)**5-120*V(c)**3+9*V(c))";
    let deck = |part: &str, order: u32| {
        format!(
            "* t\nV1 a 0 0 AC 1\nVC c 0 SINE(0 1 10Meg)\nR1 a n 1k\n{part}\n\
             .hb 10Meg order={order}\n.noise V(o) V1 list 1k 1Meg hb\n.end\n"
        )
    };
    for (part, enough, power_gain) in [
        // from the 9th line
        (format!("B1 o 0 V=V(n)*(0.1+{t9})"), 9, 0.01 + 0.5),
        // up and down again behind voltage sources: 0.3 + 1/2 - cos(18 wt) / 2
        (
            format!("B1 m 0 V=V(n)*{t9}\nB2 o 0 V=V(m)*{t9}+0.3*V(n)"),
            18,
            0.64 + 0.125,
        ),
    ] {
        let (_, st) = run(&deck(&part, 3));
        let n = said(
            &st,
            "NOTICE: .noise hb: too few harmonics for the noise (order=3)",
        );
        assert!(
            n.len() == 1 && n[0].contains("order=14"),
            "{part}: {:?}",
            st.notes
        );
        let (w, st) = run(&deck(&part, enough));
        assert!(said(&st, "too few").is_empty(), "{part}: {:?}", st.notes);
        for p in power(&w, "V(onoise)") {
            close(p, 4.0 * KT * 1e3 * power_gain, 1e-9, &part);
        }
    }
}

/// Low-pass noise behind a multiplier: folded from every line of the clock.
#[test]
fn low_pass_noise_is_folded() {
    let (r, c, f0) = (1e3, 20e-12, 10e6);
    let (w, st) = run(&format!(
        "* t\nV1 a 0 0 AC 1\nR1 a n {r}\nC1 n 0 {c}\nVC c 0 SINE(0.3 1 10Meg)\n\
         B1 o 0 V=V(n)*V(c)**2\nR3 o p 1n\nR4 p 0 1Meg\n\
         .hb 10Meg order=5\n.noise V(o) V1 list 1k 3.3Meg 10Meg 77Meg hb 1\n.end\n"
    ));
    quiet(&st);
    // (0.3 + sin)^2 = 0.59 + 0.6 sin - 0.5 cos(2x)
    let line = [0.59f64, 0.3, 0.25];
    let pole = |f: f64| 1.0 + fs_libm::powi(2.0 * PI * f * r * c, 2);
    for (i, &f) in w.scale.iter().enumerate() {
        let want: f64 = (-2i32..=2)
            .map(|k| {
                fs_libm::powi(line[k.unsigned_abs() as usize], 2) / pole(f + f64::from(k) * f0)
            })
            .sum();
        close(
            power(&w, "V(onoise)")[i],
            4.0 * KT * r * want,
            1e-9,
            "folded",
        );
        // the input at f + f0
        close(power(&w, "gain")[i], 0.09 / pole(f + f0), 1e-9, "gain");
        close(
            power(&w, "V(gain@-1)")[i],
            0.09 / pole(f - f0),
            1e-9,
            "V(gain@-1)",
        );
        close(
            power(&w, "V(gain@0)")[i],
            0.59 * 0.59 / pole(f),
            1e-9,
            "V(gain@0)",
        );
        let n = 4.0 * KT * r * want / (0.09 / pole(f + f0));
        close(power(&w, "V(inoise)")[i], n, 1e-9, "V(inoise)");
    }
}

/// Shot and flicker noise of a diode under a stiff tone.
#[test]
fn diode_under_a_stiff_tone() {
    let (is, kf, f0) = (1e-12, 1e-14, 1e6);
    let (w, st) = run(
        "* t\nV1 a 0 SINE(0.3 0.2 1Meg) AC 1\nD1 a 0 DX\nH1 o 0 V1 1\nR1 o 0 1\n\
         .model DX D(IS=1e-12 KF=1e-14 AF=2)\n.options gmin=1e-24 reltol=1e-9 abstol=1e-18\n\
         .hb 1Meg order=60\n.noise V(o) V1 list 1 30k 0.7Meg 2.2Meg hb\n.end\n",
    );
    quiet(&st);
    let (z, up) = (0.2 / VT, fs_libm::exp(0.3 / VT));
    let mean = is * up * bessel_i(0, z);
    for (i, &f) in w.scale.iter().enumerate() {
        // the floor of the junction's shot noise: |I + 2 Is|
        let shot = 2.0 * Q * (mean + is);
        close(power(&w, "V(d1.sid)")[i], shot, 1e-9, "shot");
        // AF = 2: the amplitude is the current itself, its lines are those of the diode
        let want: f64 = (-60i32..=60)
            .map(|k| {
                let line = is * up * bessel_i(k, z) + if k == 0 { is } else { 0.0 };
                kf * line * line / (f + f64::from(k) * f0).abs()
            })
            .sum();
        close(power(&w, "V(d1.fid)")[i], want, 1e-8, "flicker");
    }
}

/// A MOSFET as a resistor without a mean current: `gm = beta |vds|` with the sign of the current
/// is a pure sine, so its flicker noise stands around the tone and not at low frequencies.
#[test]
fn flicker_noise_follows_the_sign() {
    let (kf, a, f0) = (1e-24, 0.1, 1e6);
    let (w, st) = run(
        "* t\nV1 d 0 SINE(0 0.1 1Meg) AC 1\nVG g 0 3\nM1 d g 0 0 MX W=10u L=1u\nH1 o 0 V1 1\nR1 o 0 1\n\
         .model MX NMOS(VTO=1 KP=100u TOX=10n KF=1e-24 IS=1e-30)\n.options gmin=1e-24\n\
         .hb 1Meg order=8\n.noise V(o) V1 list 10 1k 0.99Meg 1.03Meg 5.3Meg hb\n.end\n",
    );
    // (the bulk current, 1e-10 A of an expression with a kink at Vds = 0, falls slowly: 0.24 % of its
    // largest line at order 8, as a run with order 128 confirms; no noise comes from it)
    let words = said(&st, "WARNING");
    assert!(words.iter().all(|n| n.contains("Ib(M1)")), "{words:?}");
    // W L Cox
    let cwl = 1e-11 * 3.9 * 8.854214871e-12 / 1e-8;
    for (i, &f) in w.scale.iter().enumerate() {
        let gm = 1e-3 * a;
        let want = kf * gm * gm / cwl / 4.0 * (1.0 / (f - f0).abs() + 1.0 / (f + f0));
        close(power(&w, "V(m1.fid)")[i], want, 2e-3, &format!("{f}"));
    }
    let v = said(&st, "in the linear region");
    assert!(v.len() == 1 && v[0].contains("m1 in"), "{:?}", st.notes);
}

/// What the NOTICE says about the formula of `.noise` does not depend on where the period starts:
/// here a transistor leaves the linear region between the first two samples, or half a period later.
#[test]
fn share_of_the_linear_region_at_any_phase() {
    let share = |gate: &str| -> f64 {
        let (_, st) = run(&format!(
            "* t\nVG g 0 {gate}\nVS s 0 0.1 AC 1\nM1 o g s 0 MX W=10u L=1u\nR1 o 0 10k\n\
             .model MX NMOS(VTO=1 KP=100u IS=1e-30)\n.hb 1Meg order=60\n\
             .noise V(o) VS list 10k 0.2Meg hb\n.end\n"
        ));
        let v = said(&st, "in the linear region");
        assert_eq!(v.len(), 1, "{:?}", st.notes);
        let t = v[0].split("would differ by ").nth(1).unwrap();
        t.split(' ').next().unwrap().parse().unwrap()
    };
    // on at t = 0 only, then off for half a period; the same from T/2 on
    let (a, b) = (
        share("PULSE(4 0 0 1n 1n 0.498u 1u)"),
        share("PULSE(4 0 0.5u 1n 1n 0.498u 1u)"),
    );
    assert!(a.abs() > 1.0 && (a - b).abs() < 0.02, "{a} {b}");
}

/// A repeating PWL is one period, as for `.hb`.
#[test]
fn repeating_pwl() {
    let deck = |v: &str| {
        run(&format!(
            "* t\nV1 g 0 {v}\nVS s g 0 AC 1\nR1 s a 50\nD1 a d DX\nC1 d 0 300p\nR2 d 0 1k\n\
             .model DX D(IS=1e-12 CJO=10p TT=2n RS=2)\n.hb 1Meg order=60\n\
             .noise V(d) VS list 0.3Meg hb\n.end\n"
        ))
        .0
    };
    let a = deck("PWL REPEAT FOREVER (0 -1 0.1u 1 0.5u 1 0.6u -1 1u -1) ENDREPEAT");
    let b = deck("PULSE(-1 1 0 0.1u 0.1u 0.4u 1u)");
    for c in ["V(onoise)", "gain"] {
        close(col(&a, c)[0], col(&b, c)[0], 1e-9, c);
    }
}

/// `kT/C` whatever the resistance does: a JFET and a MOSFET at `Vds = 0`.
#[test]
fn capacitor_keeps_kt_over_c() {
    let deck = |r: &str| {
        // a line has resonances, a sampled voltage the nulls of its steps: a finer sweep
        // a hard edge has many lines
        let order = if r.starts_with('S') { 80 } else { 40 };
        let n = if r.starts_with('S') || r.contains("Td=") || r.contains("RLGC") {
            400
        } else {
            60
        };
        format!(
            "* t\nVC g 0 SINE(1.5 1.5 10Meg)\n{r}C1 o 0 10p\nV1 a 0 0 AC 1\n\
             .model MX NMOS(VTO=1 KP=1m IS=1e-30)\n.model JX NJF(VTO=-2 BETA=1m IS=1e-30)\n.model SX SW(RON=300 ROFF=30k VT=1.5 VH=-1)\n\
             .options gmin=1e-18\n.hb 10Meg order={order}\n.noise V(o) V1 dec {n} 100k 1e12 hb\n.end\n"
        )
    };
    for r in [
        "R1 a o 2k\n",
        "VJ j g -3\nJ1 a j o JX\nR1 a o 30k\n",
        "M1 a g o 0 MX W=1u L=1u\nR1 a o 30k\n",
        "M1 o g a 0 MX W=1u L=1u\nR1 a o 30k\n",
        "S1 a o g 0 SX\n",
        // parts that are frequency dependent, with noise of their own
        "M1 a g o 0 MX W=1u L=1u\nR1 a o 30k\nC2 o 0 5p Rser=500\n",
        "M1 a g o 0 MX W=1u L=1u\nR1 a o 30k\nW1 o 0 z 0 RLGCMODEL=LX N=1 L=0.3\nR9 z 0 100\n\
         .model LX W MODELTYPE=RLGC N=1 LO=250n CO=100p RO=50\n",
        "M1 a g o 0 MX W=1u L=1u\nR1 a o 30k\nT1 o 0 z 0 Z0=60 Td=2n\nR9 z 0 60\nL1 z y 1u Rser=20 Rpar=5k\nR10 y 0 100\n",
    ] {
        let (w, st) = run(&deck(r));
        quiet(&st);
        let all = integral(&w.scale, &power(&w, "V(onoise)"));
        close(all, KT / 10e-12, 1e-3, r);
    }
}

/// The channel noise from `Vds = 0` into saturation, either way round.
#[test]
fn channel_of_a_mosfet() {
    // simple square law: beta = 1 mS/V, Vdsat = 1 V
    let own = |vds: f64, hb: bool| {
        let card = if hb {
            ".hb 1Meg order=3\n.noise V(o) VT list 1Meg hb"
        } else {
            ".noise V(o) VT list 1Meg"
        };
        let (w, _) = run(&format!(
            "* t\nVT t 0 SINE(0 0 1Meg) AC 1\nRT t 0 1\nVG g 0 2\nVD d 0 {vds}\nM1 d g 0 0 MX W=10u L=1u\n\
             J1 jd 0 0 JX\nVJ jd 0 {vds}\nM2 vd g 0 0 VX\nVV vd 0 {vds}\n\
             H1 o1 0 VD 1\nH2 o2 o1 VJ 1\nH3 o o2 VV 1\nR1 o 0 1\n\
             .model MX NMOS(VTO=1 KP=100u LAMBDA=0.03 IS=1e-30)\n.model JX NJF(VTO=-1 BETA=0.5m LAMBDA=0.03 IS=1e-30)\n\
             .model VX VDMOS(VTO=1 KP=1m LAMBDA=0.03 MTRIODE=1 IS=1e-30)\n\
             .options gmin=1e-20 reltol=1e-9 abstol=1e-16\n{card}\n.end\n"
        ));
        ["V(m1.sid)", "V(j1.sid)", "V(m2.sid)"].map(|n| power(&w, n)[0])
    };
    for (x, what) in own(0.0, true).into_iter().zip(["MOS1", "JFET", "VDMOS"]) {
        close(x, 4.0 * KT * 1e-3, 1e-6, what);
    }
    // `.noise` has nothing there
    assert!(own(0.0, false)[0] == 0.0);
    // over the border of saturation: the same as `.noise` from there on, no step
    let (a, b, c) = (
        own(1.0 - 1e-7, true),
        own(1.0 + 1e-7, true),
        own(1.0 + 1e-7, false),
    );
    for i in 0..3 {
        close(a[i], b[i], 1e-6, "border");
        close(b[i], c[i], 1e-12, "saturation");
    }
    let (half, full) = (own(0.5, true), own(0.5, false));
    // a = 1/2: 2/3 (1 + 1/2 + 1/4) / (3/2) = 7/9 of 4kT beta, with half of lambda on it
    for (i, x) in half.into_iter().enumerate() {
        close(x, 4.0 * KT * 1e-3 * 7.0 / 9.0 * 1.015, 2e-3, "half way");
        assert!(full[i] < 0.6 * x);
    }
}

/// Source and drain change places when the current does.
#[test]
fn channel_is_symmetric() {
    let of = |m: &str| {
        let (w, _) = run(&format!(
            "* t\nV1 a 0 SINE(0 1.5 10Meg) AC 1\nR1 a d 1k\nVG g 0 3\n{m}\nR2 o 0 500\nC1 o 0 5p\nVB b 0 -1\n\
             .model MX NMOS(VTO=1 KP=200u GAMMA=0.4 PHI=0.7 LAMBDA=0.02 CGSO=1n CGDO=1n TOX=10n KF=1e-24)\n\
             .hb 10Meg order=20\n.noise V(o) V1 list 10k 9.7Meg 33Meg hb\n.end\n"
        ));
        w
    };
    let (x, y) = (of("M1 d g o b MX W=5u L=1u"), of("M1 o g d b MX W=5u L=1u"));
    for n in ["V(m1.sid)", "V(m1.fid)", "V(onoise)"] {
        for (a, b) in col(&x, n).iter().zip(col(&y, n)) {
            assert!(*a > 0.0);
            close(*a, *b, 1e-9, n);
        }
    }
}

/// A mixer with a diode, a transistor and a MOSFET that move, reactive, for the other tests.
const MIXER: &str = "V1 l 0 SINE(0.2 0.7 10Meg)\nR1 l a 50\nVS s 0 0 AC 1 Rser=75\nCS s a 1n\nD1 a b DX\n\
R3 b 0 200\nC3 b 0 50p\nVCC vcc 0 5\nR4 vcc h 20k\nR5 h 0 5k\nC5 b h 1n\nQ1 q h e QX\nR6 e 0 300\nR7 vcc q 1k\n\
C6 q out 2n\nR8 out 0 2k\nT1 out 0 z 0 Z0=60 Td=3n\nR9 z 0 100\n\
.model DX D(IS=1e-12 N=1.05 CJO=10p TT=0.5n RS=5 KF=1e-13)\n\
.model QX NPN(IS=1e-15 BF=100 RB=50 RC=2 CJE=2p CJC=1p TF=0.1n KF=1e-13)\n";

/// Each instance's own column, and the total of all.
#[test]
fn contributions_make_the_total() {
    let (w, st) = run(&format!(
        "* t\n{MIXER}.hb 10Meg order=25\n.noise V(out) VS dec 5 1.1k 99Meg hb -1\n.end\n"
    ));
    quiet(&st);
    let total = power(&w, "V(onoise)");
    let mut sum = vec![0.0; total.len()];
    let cols = ["onoise", "inoise", "nfssb", "nfdsb"];
    for n in &w.columns {
        let inner = n.trim_start_matches("V(").trim_end_matches(')');
        if n.starts_with("V(") && !inner.contains(['.', '@']) && !cols.contains(&inner) {
            sum.iter_mut().zip(power(&w, n)).for_each(|(s, v)| *s += v);
        }
    }
    for (a, b) in sum.iter().zip(&total) {
        close(*a, *b, 1e-12, "sum");
    }
    // every gain is one of `.ac ... hb`: the input at f - f0, the answer at its sideband +1
    let list: Vec<f64> = vec![3e6, 14e6, 47e6];
    let f: Vec<String> = list.iter().map(|f| f.to_string()).collect();
    let (w, _) = run(&format!(
        "* t\n{MIXER}.hb 10Meg order=25\n.noise V(out) VS list {} hb -1\n.end\n",
        f.join(" ")
    ));
    for (i, f) in list.iter().enumerate() {
        for (k, name) in [(-1, "gain"), (1, "V(gain@1)"), (0, "V(gain@0)")] {
            let fin = f + f64::from(k) * 10e6;
            // a negative input frequency is the conjugate: the other sideband
            let side = if fin > 0.0 { -k } else { k };
            let (a, _) = run(&format!(
                "* t\n{MIXER}.hb 10Meg order=25\n.ac list {} hb\n.end\n",
                fin.abs()
            ));
            let n = if side == 0 {
                "V(out)".into()
            } else {
                format!("V(out@{side})")
            };
            let z = col(&a, &n);
            close(col(&w, name)[i], fs_libm::hypot(z[0], z[1]), 1e-6, name);
        }
    }
}

/// Second way for one source at a time: its noise current as a source of `.ac ... hb` in place,
/// at every sideband that reaches the output frequency.
#[test]
fn steady_source_with_ac_hb() {
    let (f0, f, top) = (10e6, 3.7e6, 24i32);
    let (w, _) = run(&format!(
        "* t\n{MIXER}.hb 10Meg order=48\n.noise V(out) VS list {f} hb\n.end\n"
    ));
    let mut sum = 0.0;
    for l in -top..=top {
        let fin = f + f64::from(l) * f0;
        let side = if fin > 0.0 { -l } else { l };
        let (a, _) = run(&format!(
            "* t\n{}IN 0 b AC 1\n.options fs_hbside=48\n.hb 10Meg order=48\n.ac list {} hb\n.end\n",
            MIXER.replace("AC 1 Rser", "Rser"),
            fin.abs()
        ));
        let n = if side == 0 {
            "V(out)".into()
        } else {
            format!("V(out@{side})")
        };
        let z = col(&a, &n);
        sum += z[0] * z[0] + z[1] * z[1];
    }
    close(4.0 * KT / 200.0 * sum, power(&w, "V(r3)")[0], 1e-5, "R3");
}

/// Source by source for a source that moves: the diode without its series resistance, its noise
/// current written out as a B source; flicker noise with the density at the entry frequency.
#[test]
fn moving_source_with_ac_hb() {
    let (f0, f, top) = (10e6, 3.7e6, 24i32);
    let parts = "V1 l 0 SINE(0.2 0.7 10Meg)\nR1 l a 50\nD1 a b DX\nR3 b 0 200\nC3 b 0 50p\n\
                 L3 b o 0.3u\nR4 o 0 100\n.model DX D(IS=1e-12 N=1.05 CJO=10p TT=0.5n KF=1e-13 AF=1.5)\n\
                 .options gmin=1e-20 reltol=1e-6 fs_hbside=48\n.hb 10Meg order=48\n";
    let (w, st) = run(&format!(
        "* t\n{parts}VX x 0 0 AC 1\nRX x 0 1\n.noise V(o) VX list {f} hb\n.end\n"
    ));
    quiet(&st);
    let i = format!("(1e-12*(exp(V(a,b)/{})+1))", 1.05 * VT);
    let (mut shot, mut flicker) = (0.0, 0.0);
    for (which, m) in [
        format!("sqrt({}*{i})", 2.0 * Q),
        format!("sqrt(1e-13*{i}**1.5)"),
    ]
    .iter()
    .enumerate()
    {
        for l in -top..=top {
            let fin = f + f64::from(l) * f0;
            let side = if fin > 0.0 { -l } else { l };
            let (a, _) = run(&format!(
                "* t\n{parts}VN n 0 0 AC 1\nBN a b I=V(n)*{m}\n.ac list {} hb\n.end\n",
                fin.abs()
            ));
            let n = if side == 0 {
                "V(o)".into()
            } else {
                format!("V(o@{side})")
            };
            let z = col(&a, &n);
            let p = z[0] * z[0] + z[1] * z[1];
            if which == 0 {
                shot += p;
            } else {
                flicker += p / fin.abs();
            }
        }
    }
    close(shot, power(&w, "V(d1.sid)")[0], 1e-5, "shot");
    close(flicker, power(&w, "V(d1.fid)")[0], 1e-5, "flicker");
}

/// Second way for white sources: the variance of the capacitor's voltage follows from its own
/// differential equation along the large signal; its mean is the integral of the density.
#[test]
fn covariance_equation() {
    let (r, c, is, f0) = (200.0, 100e-12, 1e-12, 10e6);
    let (w, st) = run(&format!(
        "* t\nV1 l 0 SINE(0.3 0.5 10Meg) AC 1\nR1 l a {r}\nD1 a 0 DX\nC1 a 0 {c}\n.model DX D(IS={is})\n\
         .options gmin=1e-20 reltol=1e-7\n.hb 10Meg order=30\n.noise V(a) V1 dec 60 100 1e12 hb\n.end\n"
    ));
    quiet(&st);
    let got = integral(&w.scale, &power(&w, "V(onoise)"));
    // v' = ((Vs - v)/R - I(v))/C, k' = -2 (1/R + g)/C k + (4kT/R + 2q (I + 2 Is)) / (2 C^2)
    let slope = |t: f64, y: [f64; 2]| {
        let e = is * fs_libm::exp(y[0] / VT);
        let vs = 0.3 + 0.5 * fs_libm::sin(2.0 * PI * f0 * t);
        let s = 4.0 * KT / r + 2.0 * Q * (e + is);
        [
            ((vs - y[0]) / r - (e - is)) / c,
            -2.0 * (1.0 / r + e / VT) / c * y[1] + s / (2.0 * c * c),
        ]
    };
    let n = 20000;
    let h = 1.0 / f0 / f64::from(n);
    let (mut y, mut mean) = ([0.0, 0.0], 0.0);
    for i in 0..12 * n {
        let t = f64::from(i) * h;
        let go = |y: [f64; 2], k: [f64; 2], h: f64| [y[0] + h * k[0], y[1] + h * k[1]];
        let a = slope(t, y);
        let b = slope(t + h / 2.0, go(y, a, h / 2.0));
        let c = slope(t + h / 2.0, go(y, b, h / 2.0));
        let d = slope(t + h, go(y, c, h));
        for j in 0..2 {
            y[j] += h / 6.0 * (a[j] + 2.0 * b[j] + 2.0 * c[j] + d[j]);
        }
        if i >= 11 * n {
            mean += y[1] / f64::from(n);
        }
    }
    close(got, mean, 2e-3, "variance");
}

/// Third way: `.tran` with a random source of the diode's shot noise (enlarged, still a small
/// signal), and the average spectrum of the output.
#[test]
fn transient_with_random_sources() {
    let (steps, per, segments) = (32usize, 16usize, 250usize);
    let dt = 1.0 / 10e6 / steps as f64;
    let big = 100.0;
    let i = format!("(1e-12*(exp(V(a,b)/{VT})+1))");
    let parts = "V1 l 0 SINE(0.3 0.5 10Meg)\nR1 l a 50\nD1 a b DX\nR3 b 0 200\nC3 b 0 100p\n\
                 .model DX D(IS=1e-12 CJO=10p)\n.options gmin=1e-20 reltol=1e-5\n";
    // white up to 1/(2 dt): variance 1/(2 dt) for the density 1
    let mut state = 0x9E37_79B9_7F4A_7C15u64;
    let mut uniform = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 11) as f64 / (1u64 << 53) as f64
    };
    let start = 4 * steps;
    let total = start + segments * per * steps;
    let mut pwl = String::new();
    for j in 0..total + 2 {
        let r = (-2.0 * fs_libm::log(1.0 - uniform())).sqrt();
        let x = r * fs_libm::cos(2.0 * PI * uniform()) * (1.0 / (2.0 * dt)).sqrt();
        write!(
            pwl,
            "{}{:e} {x:e}",
            if j % 8 == 0 { "\n+ " } else { " " },
            j as f64 * dt
        )
        .unwrap();
    }
    let (w, _) = try_text(
        &format!(
            "* t\n{parts}VN n 0 PWL({pwl})\nBN a b I=V(n)*{big}*sqrt({}*{i})\n.save V(b)\n\
             .tran 0 {:e} 0 {:e}\n.end\n",
            2.0 * Q,
            total as f64 * dt,
            dt / 2.0
        ),
        ExecTier::T1,
    )
    .unwrap();
    // equidistant samples, one segment = `per` periods: the large signal falls on bins of its own
    let (t, v) = (&w.scale, col(&w, "V(b)"));
    let mut at = 0;
    let y: Vec<f64> = (start..total)
        .map(|j| {
            let x = j as f64 * dt;
            while t[at + 1] < x {
                at += 1;
            }
            v[at] + (v[at + 1] - v[at]) * (x - t[at]) / (t[at + 1] - t[at])
        })
        .collect();
    let n = per * steps;
    let bins: Vec<usize> = (1..=12).collect();
    let mut got = 0.0;
    for s in y.chunks_exact(n) {
        for &b in &bins {
            let (mut re, mut im) = (0.0, 0.0);
            for (j, y) in s.iter().enumerate() {
                let p = 2.0 * PI * (b * j % n) as f64 / n as f64;
                re += y * fs_libm::cos(p);
                im += y * fs_libm::sin(p);
            }
            got += (re * re + im * im) * 2.0 * dt / n as f64 / (big * big);
        }
    }
    got /= (segments * bins.len()) as f64;
    let list: Vec<String> = (bins.iter())
        .map(|b| format!("{:e}", *b as f64 / (n as f64 * dt)))
        .collect();
    let (w, _) = run(&format!(
        "* t\n{parts}VX x 0 0 AC 1\nRX x 0 1\n.hb 10Meg order=40\n.noise V(b) VX list {} hb\n.end\n",
        list.join(" ")
    ));
    let p = power(&w, "V(d1.sid)");
    let want = p.iter().sum::<f64>() / p.len() as f64;
    // 3000 values: 1.8 % standard deviation
    close(got, want, 0.06, "spectrum");
}

/// Two tones with a common divisor: the same circuit written with one tone.
#[test]
fn coinciding_products_count_once() {
    let deck = |hb: &str| {
        run(&format!(
            "* t\nV1 l 0 SINE(0.4 0.1 10Meg)\nV2 k l SINE(0 0.05 20Meg)\nR1 k a 50\nVS s 0 0 AC 1\nR2 s a 100\n\
             D1 a b DX\nR3 b 0 200\nC3 b 0 50p\n.model DX D(IS=1e-12 CJO=10p TT=0.5n KF=1e-13)\n\
             .hb {hb}\n.noise V(b) VS list 1k 3.3Meg 47Meg hb\n.end\n"
        ))
    };
    let (one, a) = deck("10Meg order=40");
    let (two, b) = deck("10Meg 20Meg order=20,20 maxorder=20");
    quiet(&a);
    quiet(&b);
    for n in [
        "gain",
        "V(d1.sid)",
        "V(d1.fid)",
        "V(r1)",
        "V(r3)",
        "V(onoise)",
    ] {
        for (x, y) in col(&two, n).iter().zip(col(&one, n)) {
            close(*x, *y, 1e-4, n);
        }
    }
}

/// Sidebands of two tones, the noise figure, what is said about the wrong sideband.
#[test]
fn input_sideband_and_noise_figure() {
    // a multiplier with an ideal output: noise of the source only
    let deck = |clock: &str, hb: &str, card: &str| {
        let other = if hb.contains("3Meg") {
            "SINE(0 1 3Meg)"
        } else {
            "0"
        };
        format!(
            "* t\nV1 a 0 0 AC 1 Rser=50\nR2 a 0 1T\nVC c 0 SINE(0 1 10Meg)\nVD d 0 {other}\n\
             B1 o 0 V=V(a)*{clock}\nR3 o 0 1k\n.hb {hb}\n.noise V(o) V1 list 100k 1.7Meg {card}\n.end\n"
        )
    };
    let (w, st) = run(&deck("V(c)", "10Meg order=3", "hb 1"));
    quiet(&st);
    for i in 0..2 {
        close(col(&w, "gain")[i], 0.5, 1e-9, "gain");
        close(col(&w, "V(gain@-1)")[i], 0.5, 1e-9, "image");
        // signal: one of the two sidebands, or both
        close(
            col(&w, "V(nfssb)")[i],
            10.0 * fs_libm::log10(2.0),
            1e-6,
            "nfssb",
        );
        assert!(col(&w, "V(nfdsb)")[i].abs() < 1e-6);
    }
    let (w, st) = run(&deck("V(c)", "10Meg order=3", "hb"));
    let n = said(
        &st,
        "NOTICE: .noise hb: the input counts at sideband 0, but sideband",
    );
    assert!(n.len() == 1, "{:?}", st.notes);
    assert!(col(&w, "gain").iter().all(|g| *g < 1e-9));
    let (w, st) = run(&deck("V(c)*V(d)", "10Meg 3Meg order=2,2", "hb 1:-1"));
    quiet(&st);
    close(col(&w, "gain")[0], 0.25, 1e-9, "two tones");
    close(
        col(&w, "V(nfssb)")[0],
        10.0 * fs_libm::log10(4.0),
        1e-6,
        "nfssb",
    );
    close(
        col(&w, "V(nfdsb)")[0],
        10.0 * fs_libm::log10(2.0),
        1e-6,
        "nfdsb",
    );
    // a resistor behind the source with the same value: 3 dB
    let (w, _) = run(
        "* t\nV1 a 0 0 AC 1 Rser=50\nR2 a 0 50 temp=16.85\nVC c 0 SINE(0 1 10Meg)\nR4 c 0 1\n\
         .hb 10Meg order=3\n.noise V(a) V1 list 1Meg hb\n.end\n",
    );
    close(
        col(&w, "V(nfssb)")[0],
        10.0 * fs_libm::log10(2.0),
        1e-6,
        "matched",
    );
    assert!(!w.columns.iter().any(|c| c == "V(nfdsb)"));
}

#[test]
fn cards_and_refusals() {
    let deck = |cards: &str| {
        format!(
            "* t\nV1 a 0 SINE(0 1 10Meg) AC 1\nR1 a b 50\nD1 b 0 DX\n.model DX D(KF=1e-15)\n{cards}\n.end\n"
        )
    };
    let hb = ".hb 10Meg order=9\n";
    for (card, what) in [
        (".noise V(b) V1 dec 3 1k 1Meg hb 10", "fs:hb:noise"),
        (".noise V(b) V1 dec 3 1k 1Meg hb 1:1", "1 tone(s)"),
        (".noise V(b) V1 dec 3 1k 1Meg hb x", "fs:hb:noise"),
        (".noise V(b) V1 dec 3 1k 1Meg hb 1 2", "fs:hb:noise"),
    ] {
        let e = run_err(&deck(&format!("{hb}{card}")));
        assert!(e.contains(what), "{card}: {e}");
    }
    let e = run_err(&deck(".noise V(b) V1 dec 3 1k 1Meg hb"));
    assert!(e.contains(".hb"), "{e}");
    // the order of the cards has no weight
    let (a, _) = run(&deck(&format!("{hb}.noise V(b) V1 dec 3 1k 1Meg hb")));
    let (b, _) = run(&deck(
        ".noise V(b) V1 dec 3 1k 1Meg HB 0\n.hb 10Meg order=9",
    ));
    assert_eq!(a.data, b.data);
    // flicker noise at a multiple of the tone
    let (w, st) = run(&deck(&format!(
        "{hb}.noise V(b) V1 list 1Meg 20Meg 21Meg hb"
    )));
    assert!(col(&w, "V(onoise)")[1].is_nan() && col(&w, "V(d1.fid)")[1].is_nan());
    assert!(col(&w, "V(r1)")[1] > 0.0 && col(&w, "V(onoise)")[2] > 0.0);
    assert_eq!(
        said(&st, "a sideband stands at 0 Hz").len(),
        1,
        "{:?}",
        st.notes
    );
    // devices without a noise model
    let e = run_err(&deck(&format!(
        "M1 b b 0 0 M3\n.model M3 NMOS(LEVEL=8 TOX=10n)\n{hb}.noise V(b) V1 list 1Meg hb"
    )));
    assert!(e.contains("noise"), "{e}");
}

#[test]
fn example_deck() {
    let p = fs_spec::manifest_dir!().join("../../tests/decks/hb/nz_mixer.net");
    let (w, st) = run(&std::fs::read_to_string(p).unwrap());
    quiet(&st);
    assert!(col(&w, "V(nfssb)").iter().all(|v| *v > 3.0 && *v < 60.0));
}

/// `.options fs_noiselin=1`: `.noise` has the channel noise of the linear region too. At
/// `Vds = 0` a transistor is as noisy as the resistor it is; at half `Vdsat` it has 7/3 of the
/// density of `8/3 kT gm`; from `Vdsat` on, and without the option, nothing changes.
#[test]
fn noise_of_a_switch_that_is_on() {
    let deck = |part: &str, opt: &str| {
        format!(
            "* t\nV1 a 0 0 AC 1\nR1 a d 1k\nVG g 0 3\nVJ j 0 0\n{part}\n\
             .model MX NMOS(VTO=1 KP=1m IS=1e-30)\n.model JX NJF(VTO=-2 BETA=1m IS=1e-30)\n\
             .model VX VDMOS(VTO=1 KP=1m IS=1e-30)\n.options gmin=1e-24{opt}\n\
             .noise V(d) V1 list 1 1k\n.end\n"
        )
    };
    let total = |part: &str, opt: &str| {
        let (w, st) = run(&deck(part, opt));
        (power(&w, "V(onoise)")[0], st)
    };
    for (part, ohm) in [
        ("M1 d g 0 0 MX W=1u L=1u", 500.0),
        ("J1 d j 0 JX", 250.0),
        ("M1 d g 0 VX", 500.0),
    ] {
        let (want, _) = total(&format!("R2 d 0 {ohm}"), "");
        let (got, st) = total(part, " fs_noiselin=1");
        close(got, want, 1e-6, part);
        let v = said(&st, "in the linear region: channel");
        assert!(
            v.len() == 1 && v[0].contains("formula of LTspice"),
            "{:?}",
            st.notes
        );
        // LTspice's formula: only R1 is left
        let (off, st) = total(part, "");
        close(off, want * ohm / (1000.0 + ohm), 1e-6, part);
        assert!(said(&st, "linear region").is_empty(), "{:?}", st.notes);
        assert_eq!(off.to_bits(), total(part, " fs_noiselin=0").0.to_bits());
    }
    // vgs - vto = 2 V: half way, and in saturation
    let at = |vds: f64, opt: &str| {
        let (w, _) = run(&format!(
            "* t\nV1 d 0 {vds} AC 1\nVG g 0 3\nM1 d g 0 0 MX W=1u L=1u\nH1 o 0 V1 1\nR1 o 0 1\n\
             .model MX NMOS(VTO=1 KP=1m IS=1e-30)\n.options gmin=1e-24{opt}\n\
             .noise V(o) V1 list 1k\n.end\n"
        ));
        power(&w, "V(m1)")[0]
    };
    close(
        at(1.0, " fs_noiselin=1") / at(1.0, ""),
        7.0 / 3.0,
        1e-9,
        "half way",
    );
    assert_eq!(at(3.0, " fs_noiselin=1").to_bits(), at(3.0, "").to_bits());
    let e = run_err(&deck("R2 d 0 1", " fs_noiselin=2"));
    assert!(e.contains("lt:option:fs_noiselin:invalid"), "{e}");
}
