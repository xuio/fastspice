//! `.heat`: the junction temperature of a part from its own loss. The numbers beside the
//! runs are closed forms or LTspice 26 with the temperature given to it, never our own results.

#![allow(clippy::disallowed_methods)] // closed forms in std f64 (test only)

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

/// Runs a deck: exit code, stderr, log.
fn run(name: &str, deck: &str) -> (i32, String, String) {
    after(name, None, deck)
}

/// The same after another one, `a.net`, in the same folder.
fn after(name: &str, first: Option<&str>, deck: &str) -> (i32, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-heat-{name}-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let go = |file: &std::path::Path, deck: &str| {
        std::fs::write(file, format!("* t\n{deck}\n.end\n")).unwrap();
        (Command::new(fs_spec::bin_exe!("fastspice")).arg("-b"))
            .arg(file)
            .output_timeout()
            .expect("spawn fastspice")
    };
    if let Some(first) = first {
        go(&dir.join("a.net"), first);
    }
    let file = dir.join("t.net");
    let out = go(&file, deck);
    let log = std::fs::read(file.with_extension("log")).unwrap_or_default();
    std::fs::remove_dir_all(&dir).ok();
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stderr).into_owned(),
        fs_out::log::decode_log(&log),
    )
}

fn ok(name: &str, deck: &str) -> String {
    let (code, err, log) = run(name, deck);
    assert_eq!(code, 0, "{err}\n{log}");
    log
}

/// The number behind `key` in the log line of `part`.
fn num(log: &str, part: &str, key: &str) -> f64 {
    let head = format!(".heat {part}: Tj");
    let l = log.lines().find(|l| l.starts_with(&head)).expect(log);
    let at = l.find(key).unwrap_or_else(|| panic!("{key}: {l}")) + key.len();
    let rest = l[at..].trim_start();
    let end = rest.find([' ', ',']).unwrap_or(rest.len());
    rest[..end].parse().unwrap_or_else(|_| panic!("{key}: {l}"))
}

fn meas(log: &str, name: &str) -> f64 {
    let l = (log.lines().find(|l| l.starts_with(&format!("{name}:")))).expect(log);
    let v = l[l.find('=').expect(l) + 1..].trim_start();
    let end = v.find(' ').unwrap_or(v.len());
    v[..end].parse().unwrap()
}

#[track_caller]
fn near(a: f64, b: f64, tol: f64) {
    assert!((a - b).abs() <= tol, "{a} instead of {b}");
}

/// R = 1 ohm (1 + 4m (T - 27)): at 10 V the loss falls with T, at 10 A it rises, and with 2.6 K/W
/// there is no balance: T = 40 + Rth P(T).
#[test]
fn a_resistor_finds_its_temperature_or_runs_away() {
    let log = ok(
        "rv",
        "V1 a 0 10\nR1 a 0 1 tc=4m\n.heat R1 rth=0.4 sink=0.6 amb=40\n.op",
    );
    near(num(&log, "R1", "Tj"), 114.15, 0.01);
    near(num(&log, "R1", "loss"), 74.1508, 1e-3);
    near(num(&log, "R1", "case"), 40.0 + 0.6 * 74.1508, 0.01);
    near(num(&log, "R1", "gain"), -0.220, 1e-3);
    assert!(!log.contains("WARNING"), "{log}");
    let hot = "I1 0 a 10\nR1 a 0 1 tc=4m\n.heat R1 rth=0.4 amb=40 sink=";
    let log = ok("ri", &format!("{hot}0.6\n.op"));
    near(num(&log, "R1", "Tj"), 215.33, 0.01);
    near(num(&log, "R1", "gain"), 0.4, 1e-3);
    assert!(
        log.contains("WARNING: .heat R1: Tj is above tjmax=175 C: up to 215.3 C"),
        "{log}"
    );
    let (code, err, _) = run("ra", &format!("{hot}2.2\n.op"));
    assert!(
        code == 1 && err.contains("thermal runaway, if the circuit"),
        "{code} {err}"
    );
    // x = T - 27 = 113 + 2.1m x^2 has two balances, 184.4 and 291.8: no part stays in the upper one
    let two = "I1 0 a 10\nR1 a 0 1 tc=0,21u\n.heat R1 rth=0.01 case=hs tjmax=300\n\
               Rs hs x 0.99\nVx x 0 40\n.op\n";
    near(num(&ok("r2", two), "R1", "Tj"), 211.4, 0.1);
    let (code, err, _) = run("r2u", &format!("{two}.nodeset V(hs)=316"));
    assert!(
        code == 1 && err.contains("thermal runaway: at the balance of 318.8 C"),
        "{code} {err}"
    );
    let (code, err, _) = run("rh", &format!("{hot}1.1\n.op"));
    assert!(
        code == 1 && err.contains("more than 100 K above tjmax=175"),
        "{code} {err}"
    );
}

/// 100 W into the three stages of a table: T = 40 + 100 sum R (1 - exp(-t/tau)); `m=2` halves the
/// network of the part and not the sink; `.tran` with `uic` starts cold and stops 100 K above the
/// limit.
#[test]
fn a_transient_follows_the_table_of_the_data_sheet() {
    let t = [(0.3, 5e-5), (0.3, 5e-4), (0.45, 5e-3)];
    let deck = |m: &str, end: &str, stop: &str| {
        format!(
            "V1 a 0 PWL(0 0 1n 10)\nR1 a 0 1 tc=0 {m}\n.heat R1 foster=0.3,50u,0.3,500u,0.45,5m \
             amb=40 {end}\n.tran 0 {stop} 0 20u\n.meas a find V(r1:tj) at 1m\n.meas b find V(r1:tj) at {stop}"
        )
    };
    let z = |t0: f64| -> f64 { t.iter().map(|(r, u)| r * -(-t0 / u).exp_m1()).sum() };
    let log = ok("tab", &deck("", "", "20m"));
    near(meas(&log, "a"), 40.0 + 100.0 * z(1e-3), 0.05);
    near(meas(&log, "b"), 40.0 + 100.0 * z(2e-2), 0.01);
    near(num(&log, "R1", "mean loss"), 100.0, 0.01);
    assert!(
        log.contains("100us 0.3") && log.contains("settled 1.0500"),
        "{log}"
    );
    // 200 W, half the network, and 200 W through the sink, settled
    let log = ok("tabm", &deck("m=2", "sink=0.1", "100m"));
    near(meas(&log, "b"), 40.0 + 105.0 + 20.0, 0.01);
    let (code, err, log) = run("stop", &deck("", "tjmax=20 amb=10", "20m"));
    assert_eq!(code, 0, "{err}");
    assert!(
        log.contains("WARNING: .heat R1: Tj is above tjmax=20 C from "),
        "{log}"
    );
    let (code, err, _) = run("stop2", &deck("m=1.5", "tjmax=-20 amb=-60 sink=1.5", "0.1"));
    assert!(
        // 10 V at 1 ohm / 1.5, whatever the capacities take of it
        code == 1
            && err.contains(" with a loss of 1.500e2 W, more than")
            && err.contains("the run stops here"),
        "{err}"
    );
}

/// Two parts on one sink: 10 A through both, R1 = 1 ohm (1 + 4m (T - 27)), R2 = 0.5 ohm constant,
/// 0.5 K/W each, 0.4 K/W for both. T1 = 40 + 0.4 (P1 + 50) + 0.5 P1. The temperatures are nodes
/// for every expression.
#[test]
fn two_parts_share_a_sink() {
    let log = ok(
        "sink",
        "I1 0 a 10\nR1 a b 1 tc=4m\nR2 b 0 0.5 tc=0\n.heat R1 rth=0.5 case=hs tjmax=250\n\
         .heat R2 rth=0.5 case=hs\nRs hs x 0.4\nVx x 0 40\nB1 d 0 V=V(r1:tj)-V(r2:tj)\n.op\n\
         .meas op d param V(d)\n.meas op hs param V(hs)",
    );
    near(num(&log, "R1", "Tj"), 219.19, 0.01);
    near(num(&log, "R2", "Tj"), 155.75, 0.01);
    near(num(&log, "R2", "case"), 130.75, 0.01);
}

/// 10 V at 10 ohm = 10 W from the first moment on, from 32 C: `uic` starts every node of the network
/// there, in the first point too. With `startup` the voltage takes 20 us, the ambient temperature none.
/// Tj after 1 ms at 10 W: 32 + 10 (2 (1 - exp(-0.1)) + 4 (1 - exp(-1/80))) = 34.4 C.
#[test]
fn a_cold_start_begins_at_ambient() {
    let deck = |net: &str, how: &str| {
        format!(
            "V1 a 0 10\nR1 a 0 10 tc=0\n.heat R1 {net} amb=32\n.tran 0 .201 0 10u {how}\n\
             .meas t0 find V(r1:tj) at 0\n.meas low min V(r1:tj)\n.meas t1 find V(r1:tj) at 1m\n\
             .meas c0 find V(r1:tc) at 0"
        )
    };
    for (k, (net, how)) in [
        ("foster=2,10m,4,80m", "uic"),
        ("cauer=2,.005,4,.02", "uic"),
        ("foster=2,10m,4,80m sink=1", "uic"),
        ("foster=2,10m,4,80m", "startup"),
    ]
    .into_iter()
    .enumerate()
    {
        let log = ok(&format!("cold{k}"), &deck(net, how));
        near(num(&log, "R1", "mean loss"), 10.0, 1e-3);
        for at0 in ["t0", "low", "c0"] {
            near(meas(&log, at0), 32.0, 1e-3);
        }
        if k == 0 {
            let z = |r: f64, tau: f64| -r * (-1e-3 / tau).exp_m1();
            near(
                meas(&log, "t1"),
                32.0 + 10.0 * (z(2.0, 0.01) + z(4.0, 0.08)),
                0.01,
            );
        }
    }
}

/// A sink of ordinary parts: with `uic` it starts where its capacitor says. `V(part:tc)` is there for every
/// part, for `.meas` and for expressions.
#[test]
fn a_case_node_that_starts_at_another_temperature_is_named() {
    let deck = |ic: &str, amb: &str| {
        format!(
            "V1 a 0 10\nR1 a 0 10 tc=0\nB1 d 0 V=V(r1:tc)\n.heat R1 cauer=2,.005,4,.02 case=hs {amb}\n\
             Rsink hs air 1.5\nCsink hs 0 5 {ic}\nVair air 0 40\n.tran 0 .2 0 10u uic\n\
             .meas c find V(r1:tc) at .2\n.meas d find V(d) at .2\n.meas hs find V(hs) at .2\n\
             .meas t find V(r1:tj) at 1u"
        )
    };
    let log = ok("case0", &deck("", ""));
    assert!(
        log.contains("WARNING: .heat R1: with uic its case V(hs) starts at 0.0 C, the part itself at amb=27 C"),
        "{log}"
    );
    let log = ok("case40", &deck("IC=40", "amb=40"));
    assert!(!log.contains("WARNING"), "{log}");
    near(meas(&log, "t"), 40.0, 0.01);
    for name in ["c", "d"] {
        near(meas(&log, name), meas(&log, "hs"), 1e-3);
    }
}

/// What cannot be is refused by name.
#[test]
fn refusals() {
    let r = "V1 a 0 AC 1\nR1 a 0 1\nL1 a z 1\nRz z 0 1\nX1 a 0 s\n.subckt s 1 2\nR9 1 2 1\n.ends\n";
    for (card, text) in [
        (
            ".heat R1 rth=1\n.ac lin 1 1 1",
            ".heat: not possible with .ac",
        ),
        (
            ".heat R1 rth=1\n.noise V(a) V1 lin 1 1 1",
            ".heat: not possible with .noise",
        ),
        (".heat R1 rth=1\n.hb 1k", ".heat: not possible with .hb"),
        (
            ".heat R1 foster=1,1\n@1 a z fstart=1k fend=2k oct=1 pp0=1m\n.fra",
            ".heat: not possible with .fra",
        ),
        (".heat R1 rth=1\n.tran 1", ".tran needs foster= or cauer="),
        (
            ".heat R1 rth=1\n.heat R1 rth=1\n.op",
            "has a .heat card already",
        ),
        (".heat L1 rth=1\n.op", "only R, D, Q, J, M, Z and X parts"),
        (".heat R7 rth=1\n.op", "there is no part R7"),
        (".heat R1 sink=1\n.op", "needs foster=, cauer= or rth="),
        (".heat R1 rth=1 foster=1,1\n.op", "only one of them"),
        (".heat R1 foster=1,1,2\n.op", "pairs R1,tau1,R2,tau2"),
        (".heat R1 foster=1,0\n.op", "every value must be above 0"),
        (".heat R1 rth=1 case=b\n.op", "there is no such node"),
        (
            ".heat R1 rth=1 case=a sink=1\n.op",
            "takes the place of sink=",
        ),
        (".heat R1 rth=1 csink=1\n.op", "csink= needs sink="),
        (".heat R1 rth=1 amb=200\n.op", "is not below tjmax=175"),
        (".heat R1 rth=1 bad=2\n.op", "unknown word bad=2"),
    ] {
        let (code, err, log) = run("no", &format!("{r}{card}"));
        assert!(
            code != 0 && format!("{err}{log}").contains(text),
            "{card}: {code} {err}"
        );
    }
    let (code, err, _) = run("temp", "V1 a 0 1\nR1 a 0 1 temp=50\n.heat R1 rth=1\n.op");
    assert!(code != 0 && err.contains("has temp= on its line"), "{err}");
}

/// `steady`: 50 Hz into 100 ohm, 50 W. Mean 25 + 2.5 K/W * 50 W = 150 C though the sink has 30 s; the
/// ripple of 100 Hz is 50 W |Z| with Z = 1 / (jw 10m + 1 / (1 + 1 / (1/1.5 + jw 20))) = 7.859 K.
/// With `rth=` the mean is the same.
#[test]
fn steady_finds_the_settled_temperature_and_the_ripple() {
    let deck = |net: &str| {
        format!(
            "V1 a 0 SIN(0 100 50)\nR1 a 0 100 tc=0\n.heat R1 {net} sink=1.5 csink=20 amb=25\n\
             .tran 0 4 0 50u steady"
        )
    };
    let log = ok("ripple", &deck("foster=1,10m"));
    near(num(&log, "R1", "Tj mean"), 150.0, 0.1);
    near(num(&log, "R1", "peak"), 157.859, 0.12);
    near(num(&log, "R1", "mean loss"), 50.0, 0.02);
    assert!(log.contains(".heat: settled temperatures, in "), "{log}");
    let x = "X1 a 0 s\n.subckt s p n\nR1 p n 100 tc=0\n.ends";
    let x = (deck("foster=1,10m").replace("R1 a 0 100 tc=0", x)).replace(".heat R1", ".heat X1");
    let log = ok("ripplex", &x);
    near(num(&log, "X1", "Tj mean"), 150.0, 0.1);
    near(num(&log, "X1", "peak"), 157.859, 0.12);
    let log = ok("ripple0", &deck("rth=1"));
    near(num(&log, "R1", "Tj mean"), 150.0, 0.1);
    assert!(log.contains("the peak is not known"), "{log}");
}

/// The resistor of the first test with 10 A rms: the same balance, gain 0.4, and no balance with
/// 2.6 K/W; too short a time says so.
#[test]
fn steady_reacts_on_the_loss_and_sees_a_runaway() {
    let deck = |sink: &str, end: &str| {
        format!(
            "I1 0 a SIN(0 {} 1k)\nR1 a 0 1 tc=4m\n.heat R1 foster=0.4,1 csink=50 amb=40 sink={sink}\n\
             .tran 0 {end} 0 5u steady",
            200f64.sqrt()
        )
    };
    let log = ok("gain", &deck("0.6", "1"));
    near(num(&log, "R1", "Tj mean"), 215.33, 0.2);
    near(num(&log, "R1", "gain"), 0.4, 2e-3);
    let (code, err, _) = run("gain2", &deck("2.2", "1"));
    assert!(
        code == 1 && err.contains(".heat R1: thermal runaway"),
        "{err}"
    );
    let log = ok("short", &deck("0.6", "20m"));
    assert!(
        log.contains("WARNING: .heat: the temperatures are not settled"),
        "{log}"
    );
}

/// From a settled state, of the same run (`then=`) or of a file: a second resistor takes half the
/// voltage, the loss falls from 50 to 12.5 W. The 1 K/W with 10 ms start at 48.765 K (their ripple
/// at the zero of the mains) and go to 12.5 K, the case falls from 100 C by 1.88 K/s: over 100 ms
/// the mean is 99.906 + 12.5 + 3.657 C. A new `steady` run from the file has nothing left to do.
#[test]
fn a_load_step_starts_hot() {
    let deck = |rl: &str, end: &str| {
        format!(
            "V1 a 0 SIN(0 100 50)\nR1 a b 100 tc=0\nR2 b 0 {{rl}}\n.param rl={rl}\n\
             .heat R1 foster=1,10m sink=1.5 csink=20 amb=25\n.tran 0 {end}"
        )
    };
    let settle = deck("1u", "4 0 50u steady");
    let log = ok(
        "then",
        &format!("{settle} then=100m\n.step param rl list 100"),
    );
    near(num(&log, "R1", "Tj mean"), 116.063, 0.1);
    let first = (log.lines()).find(|l| l.contains("fs:tran:then: .heat R1: Tj mean 1"));
    assert!(first.is_some_and(|l| l.contains("mean loss 50.0")), "{log}");
    let settle = Some(format!("{settle} save"));
    let (code, err, log) = after(
        "file",
        settle.as_deref(),
        &deck("100", "100m 0 50u start=a.fst"),
    );
    assert_eq!(code, 0, "{err}");
    near(num(&log, "R1", "Tj mean"), 116.063, 0.1);
    let again = deck("1u", "4 0 50u steady start=a.fst");
    let (code, err, log) = after("again", settle.as_deref(), &again);
    assert_eq!(code, 0, "{err}");
    near(num(&log, "R1", "Tj mean"), 150.0, 0.1);
    // (its first look is there already)
    assert!(log.contains(" W at 150.0 C)"), "{log}");
}

/// A subcircuit has one temperature: `temp` in its expressions is the junction, and its loss is what
/// comes in over the pins. The first is the resistor of the first test as an expression. The second is a
/// module: with LTspice 26 alone, by `.temp`, 30 + 3 P(T) = T at 125.123 C and 31.7076 W.
#[test]
fn a_subcircuit_is_one_part() {
    let log = ok(
        "x1",
        "V1 a 0 10\nX1 a 0 hr\n.heat X1 rth=0.4 sink=0.6 amb=40\n.op\n\
         .subckt hr p n\nB1 p n I=V(p,n)/rt(1)\n.func rt(r) {r*(1+4m*(temp-27))}\n.ends",
    );
    near(num(&log, "X1", "Tj"), 114.15, 0.01);
    near(num(&log, "X1", "loss"), 74.1508, 1e-3);
    near(num(&log, "X1", "gain"), -0.220, 1e-3);
    let log = ok(
        "x3",
        "V1 a 0 20\nRl a d 1\nVg g 0 10\nX1 d g 0 mod\n.heat X1 rth=3 amb=30\n.op\n\
         .subckt mod d g s\nM1 di g si MX\nR1 d di 20m tc=4m\nR2 si s 5m tc=4m\n\
         B1 di si I=1u*exp((temp-27)/12)*V(di,si)\nR3 di 0 1k tc=1m\n.ends\n\
         .model MX VDMOS(Rg=3 Rd=20m Rs=10m Vto=3.5 Kp=20 Cgdmax=1n Cgdmin=50p Cgs=1n Cjo=300p \
         Is=1e-12 Rb=10m trd1=6m trs1=6m)",
    );
    near(num(&log, "X1", "Tj"), 125.123, 0.01);
    near(num(&log, "X1", "loss"), 31.7076, 2e-3);
    let x = |body: &str, ports: &str| {
        run(
            "x2",
            &format!("V1 a 0 10\nX1 a 0 s\n.heat X1 rth=1\n.op\n.subckt s {ports}\n{body}\n.ends"),
        )
    };
    // (T - 27) (1 + T) = 100
    let (_, err, log) = x("R1 p n {1+temp}", "p n");
    assert!(log.contains("X1: Tj 30.20 C"), "{err}{log}");
    for (body, ports, text) in [
        (
            "R1 p n {r}\n.param r={1+temp}",
            "p n",
            "is computed from temp before the run",
        ),
        (
            "R1 p n 1",
            "p n",
            "nothing inside it depends on the temperature",
        ),
        (
            "R1 p tj 1 tc=1m",
            "p tj",
            "it has a pin tj and heats itself",
        ),
        (
            "D1 p n dx temp=50\n.model dx D",
            "p n",
            "has temp= of its own",
        ),
    ] {
        let (code, err, _) = x(body, ports);
        assert!(code != 0 && err.contains(text), "{body}: {code} {err}");
    }
}

/// A model with a diode almost without a drop (N = 0.01) heats as its resistor does:
/// T = 40 + 10 V I(T), 10 V = I 1 ohm (1 + 4m (T - 27)) + N vt ln(I/IS(T) + 1). A model that has no
/// values on the way (here IKF below IS(T)) is not called a thermal runaway.
#[test]
fn a_diode_without_a_drop_inside_a_heated_part() {
    let x = |d: &str, amb: u32| {
        format!(
            "V1 a 0 10\nX1 a 0 s\n.heat X1 rth=1 amb={amb}\n.op\n.subckt s p n\nR1 p m 1 tc=4m\n\
             D1 m n DI\n.model DI D({d})\n.ends"
        )
    };
    let log = ok("dn", &x("Is=1e-15 N=0.01", 40));
    near(num(&log, "X1", "Tj"), 114.0978, 0.01);
    near(num(&log, "X1", "loss"), 74.0978, 1e-3);
    let line = "emission coefficient N=0.01 is below 0.1;";
    assert_eq!(log.matches(line).count(), 1, "{log}");
    assert!(log.contains("IS changes with the temperature as with N=1."));
    let (code, err, _) = run("dk", &x("Is=1e-15 N=0.3 Ikf=1", 125));
    assert!(
        code == 1 && err.contains("a model has no values") && !err.contains("runaway"),
        "{code} {err}"
    );
}

/// The card changes no pin current: with a cooling that holds the part at ambient temperature
/// the currents are those of the resistors, 2 mA and 0.5 mA, and the source gives their sum.
#[test]
fn pin_currents_of_a_heated_subcircuit() {
    let two = ".subckt two a b c\nR1 a c 1k tc=1m\nR2 b c 2k tc=1m\n.ends\n";
    let see = |name: &str, deck: &str, want: &[(&str, f64)]| {
        let ms: String = (want.iter().enumerate())
            .map(|(k, (i, _))| format!(".print op {i}\n.meas op i{k} param {i}\n"))
            .collect();
        let log = ok(name, &format!("V1 1 0 2\nV2 2 0 1\n{deck}\n{two}.op\n{ms}"));
        for (k, (i, v)) in want.iter().enumerate() {
            let got = meas(&log, &format!("i{k}"));
            assert!((got - v).abs() < 1e-8, "{name} {i}: {got} {v}");
        }
    };
    let heat = "rth=1e-6 amb=27";
    let own = [("Ix(1:a)", 2e-3), ("Ix(1:b)", 0.5e-3), ("Ix(1:c)", -2.5e-3)];
    see("p1", &format!("X1 1 2 0 two\n.heat X1 {heat}"), &own);
    // a block in it, and the part in a block that has other elements at the same pins
    let top = ".subckt top p q r\nX1 p q r two\nR1 p r 1k\nR2 q r 1k\n.ends";
    for (name, part) in [("p2", "X0"), ("p3", "X0.X1")] {
        see(
            name,
            &format!("X0 1 2 0 top\n.heat {part} {heat}\n{top}"),
            &[
                ("Ix(0:p)", 4e-3),
                ("Ix(0:q)", 1.5e-3),
                ("Ix(0:r)", -5.5e-3),
                ("Ix(0:1:a)", 2e-3),
                ("Ix(0:1:b)", 0.5e-3),
                ("Ix(0:1:c)", -2.5e-3),
            ],
        );
    }
    // two pins of the block on one net: each has its own current
    see(
        "p4",
        &format!("X0 1 1 0 top\n.heat X0.X1 {heat}\n{top}"),
        &[
            ("Ix(0:p)", 4e-3),
            ("Ix(0:q)", 3e-3),
            ("Ix(0:1:a)", 2e-3),
            ("Ix(0:1:b)", 1e-3),
        ],
    );
}

/// What comes in over the pins is the loss in the log: 10 V at 10 Ohm (1 + 4m (T - 27)), 3 K/W.
#[test]
fn pin_power_is_the_loss_of_a_hot_subcircuit() {
    let log = ok(
        "p5",
        "V1 a 0 10\nX1 a 0 s\n.heat X1 rth=3 amb=27\n.op\n.meas op p param V(a)*Ix(1:p)\n\
         .subckt s p n\nR1 p n 10 tc=4m\n.ends",
    );
    // dT (1 + 4m dT) = 30
    let rise = ((1.0f64 + 4.0 * 4e-3 * 30.0).sqrt() - 1.0) / 8e-3;
    near(num(&log, "X1", "Tj"), 27.0 + rise, 0.01);
    near(num(&log, "X1", "loss"), rise / 3.0, 1e-3);
    near(meas(&log, "p"), rise / 3.0, 1e-3);
}

/// The balance is checked with the matrix of the operating point: with S-parameter files (rows
/// per frequency) and with nodes that only capacitors and blocking ideal diodes lead to. The file is 50 Ohm in series.
#[test]
fn the_balance_is_checked_with_files_and_ideal_diodes() {
    let r50 = std::env::temp_dir().join(format!("fs-e2e-heat-{}.s2p", common::tmp_tag()));
    let row = "0.3333333333333333 0 0.6666666666666667 0";
    let rows: String = (["0", "1e3", "1e5", "1e7", "1e8", "1e9"].iter())
        .map(|f| format!("{f} {row} 0.6666666666666667 0 0.3333333333333333 0\n"))
        .collect();
    std::fs::write(&r50, format!("# Hz S RI R 50\n{rows}")).unwrap();
    let file = format!("\"{}\"", r50.display());
    // beside the heated part: 10 V, 50 Ohm, then 50 Ohm (1 + 4m (T - 27))
    let beside = |x: &str| format!("V1 a 0 10\n{x}\nR1 b 0 50 tc=4m\n.heat R1 rth=100 amb=27\n.op");
    let with = ok("f1", &beside(&format!("X5 a b {file}")));
    let plain = ok("f2", &beside("R5 a b 50"));
    for key in ["Tj", "loss", "gain"] {
        near(num(&with, "R1", key), num(&plain, "R1", key), 1e-3);
    }
    // inside it: 5 V over 50 Ohm and 100 Ohm || 2 kOhm, and the pin currents with and without the card
    let inside = |heat: &str| {
        let log = ok(
            "f3",
            &format!(
                "V1 1 0 5\nX1 1 2 0 s\nR9 2 0 100\n{heat}\n.op\n.meas op a param Ix(1:a)\n\
                 .meas op b param Ix(1:b)\n.meas op c param Ix(1:c)\n\
                 .subckt s a b c\nX5 a b {file}\nR2 b c 2k tc=1m\n.ends"
            ),
        );
        ["a", "b", "c"].map(|m| meas(&log, m))
    };
    let v2 = 5.0 * (2000.0 / 21.0) / (50.0 + 2000.0 / 21.0);
    let want = [(5.0 - v2) / 50.0, -v2 / 100.0, -v2 / 2000.0];
    for got in [inside(""), inside(".heat X1 rth=1e-6 amb=27")] {
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-7, "{got:?} {want:?}");
        }
    }
    // a true runaway is found with the file in the circuit (the upper one of the two balances above)
    let (code, err, _) = run(
        "f4",
        &format!(
            "I1 0 a 10\nR1 a 0 1 tc=0,21u\n.heat R1 rth=0.01 case=hs tjmax=300\nRs hs x 0.99\n\
             Vx x 0 40\nV5 c 0 1\nX5 c d {file}\nR5 d 0 50\n.op\n.nodeset V(hs)=316"
        ),
    );
    assert!(
        code == 1 && err.contains("thermal runaway: at the balance of 318.8 C"),
        "{code} {err}"
    );
    std::fs::remove_file(&r50).ok();
    // only a capacitor and a blocking ideal diode lead to the node n
    let log = ok(
        "f5",
        "V1 a 0 20\nL1 a d 1u\nRl d 0 1k\nVg g 0 pulse(0 10 1u 10n 10n 2u 5u)\nX1 d g 0 k m\nCk k 0 1n\n\
         .heat X1 foster=1e-6,1u amb=27\n.tran 10u\n.subckt m d g s k\nM1 d g s s MX\n\
         D1 s d DI\nD2 k n DI\nC2 n d 1n\n.ends\n.model DI D(Is=1e-15 N=0.001)\n\
         .model MX VDMOS(Rg=3 Rd=20m Rs=10m Vto=3.5 Kp=20 Cgdmax=1n Cgdmin=50p Cgs=1n Cjo=300p)",
    );
    assert!(!log.contains("not checked"), "{log}");
}

/// N = 0.11 takes IS to 5e12 A at 81 C; the junction current is rounding noise there, and
/// the balance at 80.8 C was none (114.15 C by the formula). Every analysis says so and stops, the
/// next N that has sense when hot goes on (N = 0.3: 114.030 C).
#[test]
fn a_diode_whose_is_has_no_sense_when_hot_stops_the_run() {
    let x = |n: f64, heat: &str, run: &str| {
        format!(
            "V1 a 0 10\nX1 a 0 s\n.heat X1 {heat} amb=40\n{run}\n.subckt s p n\nR1 p m 1 tc=4m\n\
             D1 m n DI\n.model DI D(Is=1e-15 N={n})\n.ends"
        )
    };
    let stops = |name: &str, deck: &str| {
        let (code, err, log) = run(name, deck);
        let all = format!("{err}{log}");
        assert!(
            code != 0
                && all.contains("diode model ")
                && all.contains("such a junction blocks nothing"),
            "{name}: {code} {all}"
        );
        assert!(!all.contains("runaway"), "{name}: {all}");
    };
    stops("fo", &x(0.11, "rth=1", ".op"));
    stops("ft", &x(0.11, "foster=1,1m", ".tran 0 1m 0 1u uic"));
    stops("fu", &x(0.11, "foster=1,1m", ".tran 0 1m 0 1u"));
    for (k, a) in [
        ".temp 85\n.op",
        ".temp 85\n.tran 1u",
        ".temp 85\n.ac list 1k",
        ".temp 85\n.dc V1 0 1 0.5",
        ".temp 27 85\n.op",
        ".dc temp 27 127 50",
    ]
    .iter()
    .enumerate()
    {
        let deck =
            format!("V1 a 0 1 AC 1\nR1 a b 1k\nD1 b 0 DI\n.model DI D(Is=1e-15 N=0.11)\n{a}");
        stops(&format!("f{k}"), &deck);
    }
    for (name, heat) in [("gn", "rth=1"), ("gm", "rth=1 tjmax=900")] {
        near(
            num(&ok(name, &x(0.3, heat, ".op")), "X1", "Tj"),
            114.030,
            0.01,
        );
    }
}

/// A diode that is switched hard: the slopes over the temperature came from the first iteration of
/// a step, far from the voltage of the junction, and stayed in its current. A bootstrap supply, 5 V on a
/// switching node of 10 V: without an error or with one (the minimum 67 mV too low at N = 1). The part
/// stays within 4 K of 27 C, so the voltages are those without the card but for what two junctions
/// change in 4 K, 4 * 2 (1.1 V - 0.6 V) / 300 K = 13 mV at N = 1 and in proportion to N, and RELTOL.
#[test]
fn a_hard_switched_diode_keeps_its_voltages() {
    let mut bad = Vec::new();
    for n in [0.001, 0.01, 0.1, 0.3, 1.0] {
        let go = |heat: &str| {
            run(
                "boot",
                &format!(
                    "V1 in 0 pulse(0 3 1u 20n 20n 2u 5u)\nX1 in out ic\nR9 out 0 2k\n.tran 0 100u 0 10n\n{heat}\n\
                     .meas avg avg V(out)\n.meas max max V(out)\n.meas min min V(out)\n.subckt ic in out\n\
                     V1 vcc 0 5\nD1 vcc bst DI\nC1 bst sw 10n\nB1 sx 0 V=10*(V(in)>1)\nR1 sx sw 1\n\
                     R2 bst sw 10k tc=1m\nD2 sw cl DI\nV2 cl 0 9\nR3 bst out 1k\n.ends\n\
                     .model DI D(Is=1e-15 N={n})"
                ),
            )
        };
        let volts = |log: &str| ["avg", "max", "min"].map(|m| meas(log, m));
        let (_, _, plain) = go("");
        let (code, err, hot) =
            go(".heat X1 foster=100,1u amb=27\n.meas hi max V(x1:tj)\n.meas lo min V(x1:tj)");
        if code != 0 || hot.contains("implausible") || hot.contains("unguarded") {
            bad.push(format!("N={n}: {err}"));
            continue;
        }
        let (p, h) = (volts(&plain), volts(&hot));
        let tj = ["hi", "lo"].map(|m| meas(&hot, m));
        let tol = 1e-3 * p[0] + 13e-3 * n;
        if p.iter().zip(&h).any(|(p, h)| (p - h).abs() > tol)
            || tj.iter().any(|t| (t - 27.0).abs() > 4.0)
        {
            bad.push(format!("N={n}: {p:?} {h:?}, Tj {tj:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// An oscillator has no operating point: the error of a transient names `uic`, and with it the
/// capacitor swings between the thresholds, 5/3 V and 10/3 V.
#[test]
fn an_oscillator_inside_a_heated_part_needs_uic() {
    let deck = |end: &str| {
        format!(
            "X1 c osc\nR9 c 0 1e9\n.heat X1 foster=10,1m amb=40\n.meas hi max V(c) from 50u\n\
             .meas lo min V(c) from 50u\n.subckt osc c\nB1 q0 0 V=if(V(c)>V(r),0,5)\n\
             R7 q0 q 100\nR5 q c 10k tc=0\nC5 c 0 1n\nR6 q r 10k\nR8 r 0 10k\nR4 v r 10k\nV4 v 0 5\n\
             C8 r 0 1p\n.ends\n{end}"
        )
    };
    let (code, err, _) = run("osc", &deck(".tran 100u"));
    assert!(
        code == 1 && err.contains("needs uic on its .tran line") && !err.contains("runaway"),
        "{code} {err}"
    );
    let log = ok("oscu", &deck(".tran 0 100u 0 20n uic"));
    near(meas(&log, "hi"), 10.0 / 3.0, 0.1);
    near(meas(&log, "lo"), 5.0 / 3.0, 0.1);
}
