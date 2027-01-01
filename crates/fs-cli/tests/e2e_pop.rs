//! (`.pop`): the settled state of a switching circuit, against closed forms.
#![allow(clippy::disallowed_methods)] // closed forms from std, not from the code under test

use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::path::Path;
use std::process::Command;

/// The log of a run in check mode (both tiers step by step), or its messages when it fails.
fn run(dir: &Path, name: &str, deck: &str) -> Result<String, String> {
    let f = format!("{name}.net");
    let deck = format!("* pop\n{deck}\n.options plotwinsize=0 numdgt=15 measdgt=14\n.end\n");
    std::fs::write(dir.join(&f), deck).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(dir)
        .args(["-b", &f, "--mode", "check"])
        .output_timeout()
        .expect("run fastspice");
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let log = std::fs::read(dir.join(format!("{name}.log"))).unwrap();
    Ok(fs_out::log::decode_log(&log))
}

/// The value of the `.meas ... FIND` line `name`.
fn meas(log: &str, name: &str) -> f64 {
    let line = log.lines().find(|l| l.starts_with(&format!("{name}: ")));
    let line = line.unwrap_or_else(|| panic!("no {name}:\n{log}"));
    let v = line.split_once('=').expect("a value").1;
    // (of an `.ac`: `(value,0)`)
    let v = v.trim_start_matches('(').split([' ', '\t', ',']);
    let v = v.into_iter().find(|v| !v.is_empty());
    v.unwrap().parse().unwrap()
}

/// The number before `word` in the line of `.pop`.
fn count(log: &str, word: &str) -> u32 {
    let line = log.lines().find(|l| l.contains("settled state found"));
    let line = line.unwrap_or_else(|| panic!("no line of .pop:\n{log}"));
    let before = line.split(word).next().unwrap().trim_end();
    let digits = before.rsplit([' ', '(']).next().unwrap();
    digits.parse().unwrap_or_else(|_| panic!("{word}: {line}"))
}

/// The voltage of an RC low-pass when its input goes from 0 to 1, settled: `on` of each `t` at 1.
fn rc(on: f64, t: f64, tau: f64) -> f64 {
    ((-(t - on) / tau).exp() - (-t / tau).exp()) / (1.0 - (-t / tau).exp())
}

/// A filter that needs thousands of periods to settle, whatever part keeps its state; the state is
/// that of the closed form, and stays there for the periods written.
#[test]
fn a_slow_filter_is_settled_at_once() {
    let d = TempDir::new("pop_rc");
    let r = "R1 in out 1k\n";
    for (name, parts, y, tau) in [
        ("c", format!("{r}C1 out 0 10u Rser=0"), "V(out)", 10e-3),
        // (the capacitor's own voltage)
        (
            "rser",
            format!("{r}C1 out 0 10u Rser=1k"),
            "2*V(out)-V(in)",
            20e-3,
        ),
        ("q", format!("{r}C1 out 0 Q=10u*x"), "V(out)", 10e-3),
        (
            "flux",
            "L1 in out Flux=10*x\nR1 out 0 1k".into(),
            "V(out)",
            10e-3,
        ),
        (
            "ota",
            "A1 0 in 0 0 0 0 out 0 OTA G=1m Rout=1k Cout=10u Vhigh=10 Vlow=-10 linear".into(),
            "V(out)",
            10e-3,
        ),
        (
            "laplace",
            "E1 out 0 in 0 LAPLACE=1/(1+s*10m)\nR1 out 0 1k".into(),
            "V(out)",
            10e-3,
        ),
        // (no C and no L: 1000 and 100000 periods slow)
        (
            "idt",
            "B1 out 0 V=idt((V(in)-V(out))/10m)\nR1 out 0 1k".into(),
            "V(out)",
            10e-3,
        ),
        (
            "slow",
            "B1 out 0 V=idt((V(in)-V(out))/1, 0.299)\nR1 out 0 1k".into(),
            "V(out)",
            1.0,
        ),
    ] {
        let deck = format!(
            "V1 in 0 PULSE(0 1 1u 10n 10n 2.99u 10u)\n{parts}\n.pop V(in)=0.5 rise maxperiod=15u\n\
             .meas tran a FIND {y} AT 0\n.meas tran b FIND {y} AT 40u"
        );
        let log = run(d.path(), name, &deck).unwrap();
        let want = rc(3e-6, 10e-6, tau);
        // (the integration of the two edges is right to 30 ps)
        let (a, b) = (meas(&log, "a"), meas(&log, "b"));
        assert!((a / want - 1.0).abs() < 2e-5, "{name}: {a}, not {want}");
        assert!((b / a - 1.0).abs() < 1e-6, "{name}: {a} {b}");
        assert!(count(&log, " periods run") < 30, "{name}: {log}");
        // (a change keeps 0.999 or more of itself per period: slow, not unstable)
        assert!(!log.contains("unstable"), "{name}: {log}");
    }
}

/// The first pulses may be longer than `maxperiod`: a clock of 5 us switches 0.5 V to a coil, which
/// ends the pulse at 1 A, and that takes 18 us from zero; -0.25 V bring it down.
#[test]
fn the_first_pulse_may_be_long() {
    let d = TempDir::new("pop_long");
    let deck = "VC c 0 PULSE(0 1 0.1u 10n 10n 40n 5u)\nBR r 0 V=I(L1)-0.5\n\
                A1 c r 0 0 0 0 q 0 SRFLOP\nB1 a 0 V=if(V(q)>0.5, 0.5, -0.25)\n\
                L1 a 0 9u Rser=0 IC=0\n.pop V(q)=0.5 rise maxperiod=7.5u uic\n\
                .meas tran i FIND I(L1) AT 0";
    let log = run(d.path(), "long", deck).unwrap();
    let (i, want) = (meas(&log, "i"), 1.0 - 0.5 / 9e-6 * 5e-6 / 3.0);
    assert!((i - want).abs() < 1e-5, "{i}, not {want}");
}

/// A coil switched off at 3 A less a ramp of `mc`, 0.4 A/us up and 0.6 A/us down: a change of its
/// current comes back after a period with the other sign and `(m2 - mc) / (m1 + mc)` as large. Above
/// 1 the circuit does not stay in the state found, and the log says so with the number.
#[test]
fn an_unstable_period_is_found_and_named() {
    let d = TempDir::new("pop_unstable");
    for mc in [0.0, 0.05, 0.3] {
        // (a filter 1000 periods slow beside it)
        let deck = format!(
            "VC c 0 PULSE(0 1 0.1u 10n 10n 40n 10u)\n\
             VR rmp 0 PULSE(0 {} 0.1u 9.98u 10n 1n 10u)\n\
             BR r 0 V=I(L1)+V(rmp)-2.5\nA1 c r 0 0 0 0 q 0 SRFLOP\n\
             B1 a 0 V=if(V(q)>0.5, 4, -6)\nL1 a 0 10u Rser=0 IC=1.5\n\
             E1 z 0 q 0 1\nR9 z y 1k\nC9 y 0 10u Rser=0\n\
             .pop V(c)=0.5 rise maxperiod=15u uic\n.meas tran i FIND I(L1) AT 0",
            9.98 * mc
        );
        let log = run(d.path(), "cm", &deck).unwrap();
        // up for 6 us from a start that is the end again (the ramp begins 5 ns before)
        let (i, want) = (meas(&log, "i"), 3.0 - 0.4 * 6.0 - mc * 6.005);
        assert!((i - want).abs() < 1e-5, "{mc}: {i}, not {want}");
        let line = log.lines().find(|l| l.contains("is unstable"));
        let factor = (0.6 - mc) / (0.4 + mc);
        if factor < 1.0 {
            assert_eq!(line, None);
            continue;
        }
        let line = line.unwrap_or_else(|| panic!("{mc}: {log}"));
        assert!(line.starts_with("WARNING"), "{line}");
        let x = line.split(" times as large").next().unwrap();
        let x: f64 = x.rsplit(' ').next().unwrap().parse().unwrap();
        assert!((x / factor - 1.0).abs() < 1e-3, "{x}, not {factor}");
    }
}

/// The WARNING of a `.step` point that is not the first one is in the log, with its point.
#[test]
fn a_later_step_tells_its_warning() {
    let d = TempDir::new("pop_step");
    let deck = "VC c 0 PULSE(0 1 0.1u 10n 10n 40n 10u)\nVK k 0 2.5 AC 1\n\
                VR rmp 0 PULSE(0 {9.98*(0.3-x)} 0.1u 9.98u 10n 1n 10u)\n\
                BR r 0 V=I(L1)+V(rmp)-V(k)\nA1 c r 0 0 0 0 q 0 SRFLOP\n\
                B1 a 0 V=if(V(q)>0.5, 4, -6)\nL1 a 0 10u Rser=0 IC=1.5\n\
                .step param x list 0 0.3\n.pop V(c)=0.5 rise maxperiod=15u uic\n";
    for card in ["", ".ac list 2k"] {
        let log = run(d.path(), "s", &format!("{deck}{card}")).unwrap();
        let line = log.lines().find(|l| l.contains("is unstable"));
        let line = line.unwrap_or_else(|| panic!("{card}: {log}"));
        assert!(line.contains("(.step x=0.3; 1 of 2 points)"), "{line}");
    }
}

/// Logic and digital parts of SIMPLIS files beside `.pop`: a filter of 1000 periods behind them,
/// and a flip-flop that halves the clock, which repeats after two periods only.
#[test]
fn logic_parts_repeat_or_do_not() {
    let d = TempDir::new("pop_logic");
    let pins = "HYSTWD=1 VOL=0 VOH=5 RIN=10MEG TH=2.5 ROUT=10";
    let clocked = "MIN_CLK=1p TRIG_COND=0_TO_1 CLK_TO_OUT_DELAY=0.1u SETUP_TIME=1p HOLD_TIME=1p \
                   SET_RESET_TYPE=ASYNC SET_RESET_LEVEL=1 SET_RESET_DELAY=0.3u";
    let part = |parts: &str, idle: &str, pop: &str| {
        let deck = format!(
            "*?@ Start SIMPLIS\nV1 1 0 PULSE(0 5 1u 10n 10n 2.99u 10u)\nV5 5 0 5\nV6 6 0 0\n{parts}\n\
             R1 y o 990\nC1 o 0 10u\n{idle}\n.pop {pop}\n.meas tran v FIND V(o) AT 0"
        );
        run(d.path(), "sx", &deck)
    };
    let not = format!("!D1 y 0 1 M\n.MODEL M INV {pins}");
    let buffer = format!(
        "A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 y 1 MODEL=M\n\
         .MODEL M D_BUFFER {pins} RISE_DELAY=1u FALL_DELAY=1u STORED_DELAY=0"
    );
    // (the data goes away with the enable: the 1 stays until the next enable)
    let latch = format!(
        "V7 7 0 PULSE(0 5 1u 10n 10n 0.99u 10u)\nV8 8 0 PULSE(0 5 5u 10n 10n 0.99u 10u)\n\
         B7 7a 0 V=V(7)+V(8)\nA1 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 y yn 1 7a 6 6 MODEL=M\nR2 yn 0 1MEG\n\
         .MODEL M D_DLATCH {pins} OUT_DELAY=1u SET_RESET_LEVEL=1 SET_RESET_DELAY=1u"
    );
    let clock = "V(1)=2.5 rise maxperiod=15u";
    // the filter's voltage at the clock edge: high for 7 us that end there, or 1 us to 4 us later
    let u = |on: f64, off: f64| {
        let e = |t: f64| (-t / 10e-3f64).exp();
        5.0 * (e(10e-6 - off) - e(10e-6 - on)) / (1.0 - e(10e-6))
    };
    for (parts, want) in [
        (&not, u(3e-6, 10e-6)),
        (&buffer, u(1e-6, 4e-6)),
        (&latch, u(1e-6, 5e-6)),
    ] {
        // (a load that comes and goes: held until the state is found)
        let idle = "I2 o 0 SQU V1=1m V2=0 FREQ=1.3k DELAY=0 OFF_UNTIL_DELAY=YES IDLE_IN_POP=YES";
        let v = meas(&part(parts, idle, clock).unwrap(), "v");
        assert!((v / want - 1.0).abs() < 2e-4, "{v}, not {want}\n{parts}");
    }
    let toggle = format!("!D1 y yn 0 5 1 M\n.MODEL M CLK_TFF {pins} LOGIC=POS TRIG_COND=0_TO_1");
    let digital = format!(
        "A1 GND_REF=1 N_INPUT=4 N_OUTPUT=1 0 y 5 1 6 6 MODEL=M\n.MODEL M D_TFF {pins} {clocked}"
    );
    let jk = format!(
        "A1 GND_REF=1 N_INPUT=5 N_OUTPUT=2 0 y yn 5 5 1 6 6 MODEL=M\nR2 yn 0 1MEG\n\
         .MODEL M D_JKFF {pins} {clocked}"
    );
    let plain = "A1 5 1 null null y null M\n.MODEL M d_tff family=\"F\"\n\
         .MODEL F_adc adc_bridge in_low=2.4 in_high=2.6 out_family=\"F\"\n\
         .MODEL F_dac dac_bridge out_high=5 g_pullup=0.1 g_pulldown=0.1 knee_low=4.5 knee_high=0.5 \
         t_rise=2n t_fall=2n input_load=0 in_family=\"F\"";
    let block = plain
        .replace("A1 5 1 null null y null M", "A1 [1] [y] M")
        .replace("d_tff", "d_logic_block file=T")
        + "\n.file T\nEDGE (CLOCK=in[0], WIDTH=1, HOLD=0.5n) q;\nq = !q; out[0] = q;\n.endf";
    for parts in [toggle, digital, jk, plain.into(), block] {
        let e = part(&parts, "", clock).unwrap_err();
        assert!(e.contains("is not the same after it"), "{e}");
        let v = part(&parts, "", "V(y)=2.5 rise maxperiod=30u").unwrap();
        assert_eq!(count(&v, " taken back"), 0);
    }
    // (an edge is on its way at the clock edge: the output is high until 1 us after it)
    let v = meas(&part(&format!("{not} DELAY=1u"), "", clock).unwrap(), "v");
    let want = u(4e-6, 10e-6) + u(0.0, 1e-6);
    assert!((v / want - 1.0).abs() < 5e-6, "{v}, not {want}");
    let e = run(
        d.path(),
        "heat",
        "V1 a 0 PULSE(0 1 0 1u 1u 4u 10u)\nR1 a 0 1\n.heat R1 foster=10,1m\n.pop V(a)=0.5 maxperiod=15u",
    );
    assert!(e.unwrap_err().contains(".pop does not go with .heat"));
}

/// The period is the circuit's own: an RC oscillator with a SCHMITT between 0.3 V and 0.6 V, whose
/// output goes through a filter 1000 times as slow.
#[test]
fn an_oscillator_finds_its_period() {
    let d = TempDir::new("pop_osc");
    let deck = "A1 r 0 0 0 0 q 0 0 SCHMITT Vt=0.45 Vh=0.15 Vhigh=1 Vlow=0 Rout=1m\n\
                R1 q r 10k\nC1 r 0 1n Rser=0 IC=0.4\nR2 q out 1k\nC2 out 0 14u Rser=0 IC=0\n\
                .pop V(q)=0.5 rise maxperiod=50u uic\n\
                .meas tran v FIND V(out) AT 0";
    let log = run(d.path(), "osc", deck).unwrap();
    let (on, off) = (1e-5 * (0.7f64 / 0.4).ln(), 1e-5 * 2f64.ln());
    let want = rc(on, on + off, 14e-3);
    let v = meas(&log, "v");
    assert!((v / want - 1.0).abs() < 2e-5, "{v}, not {want}");
    let line = log
        .lines()
        .find(|l| l.contains("settled state found"))
        .unwrap();
    let t = line
        .split("period ")
        .nth(1)
        .unwrap()
        .split(' ')
        .next()
        .unwrap();
    let t: f64 = t.parse().unwrap();
    assert!((t / (on + off) - 1.0).abs() < 1e-5, "{line}");
}

/// With a `.tran` the run starts settled; what happens once is held until then and begins with it:
/// a load step after 25 us, whose effect is the closed form of the new divider.
#[test]
fn a_load_step_starts_with_the_run() {
    let d = TempDir::new("pop_step");
    let deck = "V1 in 0 PULSE(0 1 1u 10n 10n 2.99u 10u)\nR1 in out 1k\nC1 out 0 10u Rser=0\n\
                I1 out 0 PWL(0 0 25u 0 25.001u 1m)\n\
                .pop V(in)=0.5 rise maxperiod=15u\n.tran 0 100u\n\
                .meas tran a FIND V(out) AT 20u\n.meas tran b FIND V(out) AT 90u";
    let log = run(d.path(), "step", deck).unwrap();
    let want = rc(3e-6, 10e-6, 10e-3);
    let a = meas(&log, "a");
    assert!((a / want - 1.0).abs() < 2e-5, "{a}, not {want}");
    // 1 mA of 1 kohm for 65 us, half the ramp included
    let fall = 1.0 - (-(65e-6 - 0.5e-9) / 10e-3f64).exp();
    let b = meas(&log, "b");
    assert!((a - b - fall).abs() < 1e-6, "{a} - {b}, not {fall}");
}

/// What has no settled state, or none that `.pop` can look for, says so.
#[test]
fn no_settled_state_is_an_error() {
    let d = TempDir::new("pop_no");
    let v = "V1 in 0 PULSE(0 1 1u 10n 10n 2.99u 10u)\nR1 in 0 1k\n";
    // a flip-flop that halves the clock repeats after two periods only
    let half =
        format!("{v}A1 nq 0 in 0 0 nq q 0 DFLOP Ref=0.5\nR2 q out 1k\nC1 out 0 100n Rser=0\n");
    let pop = ".pop V(in)=0.5 rise maxperiod=15u";
    let e = run(d.path(), "half", &format!("{half}{pop}")).unwrap_err();
    assert!(
        e.contains("no settled state found") && e.contains("(c1)"),
        "{e}"
    );
    let log = run(d.path(), "on", &format!("{half}{pop} onfail=50u")).unwrap();
    assert!(
        log.contains("WARNING: .pop: no settled state found"),
        "{log}"
    );
    // no numbers of an `.ac` without the state they belong to, whatever `onfail` says
    for (name, onfail) in [("ac0", ""), ("ac1", " onfail=50u"), ("ac2", " onfail=-1")] {
        let ac = half.replace("2.99u 10u)", "2.99u 10u)\nV2 b in 0 AC 1\nR3 b 0 1k");
        let e = run(
            d.path(),
            name,
            &format!("{ac}{pop}{onfail}\n.ac list 1k 10k"),
        );
        assert!(e.unwrap_err().contains("no settled state found"), "{name}");
        assert!(!d.path().join(format!("{name}.raw")).exists(), "{name}");
    }
    let two = format!("{half}.pop V(q)=0.5 rise maxperiod=30u");
    assert_eq!(count(&run(d.path(), "q", &two).unwrap(), " taken back"), 0);
    let e = run(
        d.path(),
        "two",
        &format!("{v}V2 b 0 SIN(0 1 130k)\nR2 b 0 1k\n{pop}"),
    );
    assert!(e.unwrap_err().contains("do not go together"));
    let e = run(d.path(), "lvl", &format!("{v}.pop V(in)=2 maxperiod=15u"));
    assert!(e.unwrap_err().contains("did not pass"));
    // a line without loss never settles, and nothing here corrects its waves
    let line = "T1 in 0 y 0 Z0=1k Td=3.1u\nR2 y 0 1Meg";
    let e = run(d.path(), "line", &format!("{v}{line}\n{pop}")).unwrap_err();
    assert!(e.contains("no settled state found"), "{e}");
    let e = run(
        d.path(),
        "time",
        &format!("{v}B1 b 0 V=time\nR2 b 0 1k\n{pop}"),
    );
    assert!(e.unwrap_err().contains("contains time"));
}

/// A state of 1e7 periods whose current goes with the square of its voltage: over a period nothing seems
/// to change wherever it stands, and a correction ends on the tangent, not at the root of the mean of
/// the drive, 0.3 V^2. So the corrections go on for as long as each leaves less than half of the one
/// before. The same with a current that never is 0 has no settled state, and says so.
#[test]
fn a_state_of_many_periods_takes_more_corrections() {
    let d = TempDir::new("pop_slow_state");
    let deck = |name: &str, i: &str, ic: f64| {
        let v = "V1 in 0 PULSE(0 1 1u 10n 10n 2.99u 10u)\nR1 in 0 1k\n";
        let x = format!("B1 0 x I=1e-8*({i})\nC1 x 0 1u IC={ic} Rser=0\n");
        let end = ".pop V(in)=0.5 rise maxperiod=15u\n.meas tran a AVG V(x)";
        run(d.path(), name, &format!("{v}{x}{end}"))
    };
    for (name, ic) in [("above", 1.0), ("below", 0.1)] {
        let a = meas(&deck(name, "V(in)-V(x)**2", ic).unwrap(), "a");
        // (what may be left of a settled state is 1e-4)
        assert!((a / 0.3f64.sqrt() - 1.0).abs() < 1e-4, "{name}: {a}");
    }
    let e = deck("never", "V(in)+0.1+V(x)**2", 1.0).unwrap_err();
    assert!(e.contains("no settled state found"), "{e}");
}

/// The value of the `.meas ac ... FIND` line `name`, written as `(re,im)`.
fn complex(log: &str, name: &str) -> (f64, f64) {
    let line = log.lines().find(|l| l.starts_with(&format!("{name}:")));
    let line = line.unwrap_or_else(|| panic!("no {name}: {log}"));
    let v = line.split_once('(').and_then(|v| v.1.split_once("=("));
    let v = v.unwrap_or_else(|| panic!("{line}")).1;
    let (re, im) = v.split(')').next().unwrap().split_once(',').unwrap();
    (re.trim().parse().unwrap(), im.trim().parse().unwrap())
}

/// `.ac` around the settled state of a modulator: a control voltage against a ramp of 1 V in
/// 9.98 us (back in 10 ns), 5 V pulses, an RC filter. Each edge moves by the control at its own
/// time, so the pulses follow it with 5 * (9.98 + 0.01) / 10 at every frequency, those above half
/// the clock included.
#[test]
fn ac_of_a_modulator() {
    let d = TempDir::new("pop_ac");
    let list = [1e3, 1e4, 4.5e4, 1.3e5];
    let meas: String = (list.iter().enumerate())
        .map(|(k, f)| format!(".meas ac m{k} FIND V(o) AT {f}\n"))
        .collect();
    // a comparator, or switches on the two voltages themselves; a filter without a capacitor; a
    // period that begins at the edge that the control moves
    let gate = "A1 c r 0 0 0 0 q 0 SCHMITT Vt=0 Vh=0 Vhigh=5 Vlow=0 Rout=1m";
    let switch = "V5 p 0 5\nS1 p q c r SW\nS2 q 0 r c SW\n.model SW SW(Ron=1m Roff=1G Vt=0 Vh=0)";
    // the comparator before a logic block that hands its level on at once
    let block = "*?@ Start SIMPLIS\n.SUBCKT B a y\nA1 [a] [y] M\n.ENDS\n.file T\nout[0] = in[0];\n.endf\n\
         .MODEL M d_logic_block file=T out_delay=1p input_load=0\n\
         .MODEL univ_adc adc_bridge in_low=2.4 in_high=2.6 rise_delay=1p fall_delay=1p time_tol=1p\n\
         .MODEL univ_dac dac_bridge g_pullup=100 g_pulldown=100 t_rise=1p t_fall=1p input_load=0\n";
    std::fs::write(d.path().join("b.lib"), block).unwrap();
    let block = gate.replace(" q 0 ", " g 0 ") + "\nX1 g q B\n.include b.lib";
    let (rc, clock) = ("R1 q o 1k\nC1 o 0 10n Rser=0", "V(r)=0.7 rise");
    for (name, parts, filter, trigger) in [
        ("gate", gate, rc, clock),
        ("block", &block, rc, clock),
        ("switch", switch, rc, clock),
        ("idt", gate, "B1 o 0 V=idt((V(q)-V(o))/10u)", clock),
        ("edge", gate, rc, "V(q)=2.5 fall"),
    ] {
        let deck = format!(
            "Vr r 0 PULSE(0 1 0 9.98u 10n 10n 10u)\nVc c 0 0.4 AC 1\n{parts}\n{filter}\n\
             .pop {trigger} maxperiod=15u\n\
             .ac list 1k 10k 45k 130k\n.options meascplxfmt=cartesian\n{meas}"
        );
        let log = run(d.path(), name, &deck).unwrap();
        assert!(!log.contains("WARNING"), "{log}");
        let probe = "V9 o z 0\nR9 z 0 1k\n.loopgain V9";
        let e = run(d.path(), "lg", &format!("{deck}{probe}"));
        assert!(e.unwrap_err().contains("do not go with .pop"));
        for (k, f) in list.iter().enumerate() {
            let (re, im) = complex(&log, &format!("m{k}"));
            // 1 / (1 + j w RC)
            let a = 2.0 * std::f64::consts::PI * f * 1e-5;
            let g = 5.0 * 9.99 / 10.0 / (1.0 + a * a);
            let off = (re - g).hypot(im + g * a) / g.hypot(g * a);
            assert!(off < 1e-3, "{name}, {f} Hz: {re} {im}, not {g} {}", -g * a);
        }
    }
}

/// `.ac` of a coil current that ends its pulse at a control voltage, without a ramp (unstable) and
/// with one. The pulse ends `g = (m1 + m2) / (m1 + mc)` times the distance to the control later in
/// current, so the current at the clock follows `X (z - 1 + g) = g exp(j w ton)`, `z = exp(j w T)`:
/// it is `X` until the pulse ends and `z X` from there on.
#[test]
fn ac_of_a_coil_current_controlled_by_its_peak() {
    let d = TempDir::new("pop_ac_cm");
    let list = [2e3, 2e4, 4.7e4, 7e4];
    let meas: String = (list.iter().enumerate())
        .map(|(k, f)| format!(".meas ac m{k} FIND I(L1) AT {f}\n"))
        .collect();
    let (t, ton) = (10e-6, 6e-6);
    for mc in [0.0, 0.3] {
        let deck = format!(
            "VC c 0 PULSE(0 1 0.1u 10n 10n 40n 10u)\nVK k 0 2.5 AC 1\n\
             VR rmp 0 PULSE(0 {} 0.1u 9.98u 10n 1n 10u)\n\
             BR r 0 V=I(L1)+V(rmp)-V(k)\nA1 c r 0 0 0 0 q 0 SRFLOP\n\
             B1 a 0 V=if(V(q)>0.5, 4, -6)\nL1 a 0 10u Rser=0 IC=1.5\n\
             .pop V(c)=0.5 rise maxperiod=15u uic\n.ac list 2k 20k 47k 70k\n\
             .options meascplxfmt=cartesian\n{meas}",
            9.98 * mc
        );
        let log = run(d.path(), "cm", &deck).unwrap();
        assert_eq!(log.contains("is unstable"), mc == 0.0, "{log}");
        assert!(!log.contains("is not settled"), "{log}");
        for (k, f) in list.iter().enumerate() {
            let w = 2.0 * std::f64::consts::PI * f;
            let mul = |a: (f64, f64), b: (f64, f64)| (a.0 * b.0 - a.1 * b.1, a.0 * b.1 + a.1 * b.0);
            let turn = |t: f64| ((w * t).cos(), (w * t).sin());
            let g = 1.0 / (0.4 + mc);
            let (z, e) = (turn(t), turn(-ton));
            // the integral of the two parts: (1 - e + z (e - 1/z)) / (j w T)
            let ze = mul(z, e);
            let sum = (ze.0 - e.0, ze.1 - e.1);
            let top = mul((g * sum.1 / (w * t), -g * sum.0 / (w * t)), turn(ton));
            let low = (z.0 - 1.0 + g, z.1);
            let n = low.0 * low.0 + low.1 * low.1;
            let want = mul(top, (low.0 / n, -low.1 / n));
            let (re, im) = complex(&log, &format!("m{k}"));
            let off = (re - want.0).hypot(im - want.1) / want.0.hypot(want.1);
            assert!(off < 1e-3, "{mc}, {f} Hz: {re} {im}, not {want:?}");
        }
    }
}

/// An `.ac` starts the search as the periods of `.pop` alone do, from the start values of coils too: 5 V for
/// 4 of 10 us through 10 uH into 100 uF beside 1 ohm, 2 V and 2 A. Every form of the start current needs the
/// same periods. Without `.pop` an operating point still refuses the current.
#[test]
fn an_ac_starts_the_search_from_the_same_values() {
    let d = TempDir::new("pop_ac_ic");
    let deck = |ic: &str, card: &str, pop: &str, more: &str| {
        format!(
            "V1 a 0 PULSE(0 5 0 1n 1n 3.999u 10u)\nV2 b a 0 AC 1\nL1 b o 10u Rser=0 {ic}\n\
             C1 o 0 100u Rser=0\nR1 o 0 1\n{card}\n{pop}\n{more}"
        )
    };
    let line = |name: &str, deck: &str| {
        let log = run(d.path(), name, deck).unwrap();
        let l = log.lines().find(|l| l.contains("settled state found"));
        l.unwrap_or_else(|| panic!("{log}")).to_string()
    };
    let ac = ".ac list 1k 10k";
    for uic in ["", " uic"] {
        let pop = format!(".pop V(a)=2.5 rise maxperiod=12u{uic}");
        let mut lines = Vec::new();
        for (ic, card) in [("", ".ic V(o)=1.9 I(L1)=1.5"), ("IC=1.5", ".ic V(o)=1.9")] {
            for (name, more) in [("alone", ""), ("ac", ac)] {
                lines.push(line(name, &deck(ic, card, &pop, more)));
            }
        }
        assert!(lines.iter().all(|l| *l == lines[0]), "{lines:#?}");
        let other = line("other", &deck("", ".ic V(o)=1.9 I(L1)=-3", &pop, ac));
        assert_ne!(other, lines[0]);
    }
    let e = run(d.path(), "none", &deck("", ".ic I(L1)=1.5", "", ac));
    assert!(
        e.unwrap_err()
            .contains("only node voltages can be held in the OP")
    );
}

/// A square wave of 0.1 s beside a clock of 10 us: a constant in the search, 3 V until its first
/// edge at 50 ms. It is the gain of a filter: `V(o) = 3 rc(...)`, and to a tone on the input
/// `3 / (1 + j w RC)`.
#[test]
fn a_source_that_does_not_move_in_the_search_is_held() {
    let d = TempDir::new("pop_slow");
    let part = |slow: &str, cards: &str| {
        let deck = format!(
            "V1 in 0 PULSE(0 1 1u 10n 10n 2.99u 10u)\nVA x in 0 AC 1\nVS s 0 {slow}\n\
             B1 y 0 V=V(s)*V(x)\nR1 y o 1k\nC1 o 0 10u Rser=0\n\
             .pop V(in)=0.5 rise maxperiod=15u\n{cards}"
        );
        run(d.path(), "slow", &deck)
    };
    let low = "PULSE(3 7 50m 1u 1u 50m 0.1)";
    // (its ramp takes the rest of the period)
    let ramp = "PULSE(3 7 50m 90m 1u 1u 0.1)";
    let at = ".meas tran v FIND V(o) AT 0";
    let ac = ".ac list 10 100\n.options meascplxfmt=cartesian\n.meas ac re FIND re(V(o)) AT 100\n\
              .meas ac im FIND im(V(o)) AT 100";
    for slow in [low, ramp] {
        let log = part(slow, at).unwrap();
        let (v, want) = (meas(&log, "v"), 3.0 * rc(3e-6, 10e-6, 10e-3));
        assert!((v / want - 1.0).abs() < 2e-5, "{v}, not {want}");
        let log = part(slow, ac).unwrap();
        let a = 2.0 * std::f64::consts::PI * 100.0 * 10e-3;
        let want = (3.0 / (1.0 + a * a), -3.0 * a / (1.0 + a * a));
        let got = (meas(&log, "re"), meas(&log, "im"));
        let off = (got.0 - want.0).hypot(got.1 - want.1) / want.0.hypot(want.1);
        assert!(off < 1e-4, "{got:?}, not {want:?}");
        let said: Vec<&str> = log.lines().filter(|l| l.contains("are held")).collect();
        assert_eq!(said.len(), 1, "{log}");
        assert!(
            said[0].starts_with("NOTICE") && said[0].ends_with(" vs (period 0.1 s) at 3 V"),
            "{}",
            said[0]
        );
    }
    // an edge in the search, a ramp from the start on, a slow sine
    for moves in [
        "PULSE(3 7 25u 1u 1u 50m 0.1)",
        "PULSE(3 7 0 90m 1u 1u 0.1)",
        "SINE(3 1 10)",
    ] {
        let e = part(moves, at).unwrap_err();
        assert!(e.contains("lt:pop:source"), "{moves}: {e}");
    }
}
