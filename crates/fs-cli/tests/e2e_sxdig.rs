//! Digital parts of SIMetrix files. Every expected value is
//! a truth table or a time worked out by hand.

mod common;
use fs_spec::OutputTimeout as _;
use fs_spec::tempdir::TempDir;
use std::process::Command;

const PIN: &str = "RIN=10MEG TH=2.5 HYSTWD=1 ROUT=10 VOL=0 VOH=5";
const CLOCK: &str = "MIN_CLK=1p TRIG_COND=0_TO_1 CLK_TO_OUT_DELAY=0.1u SETUP_TIME=1p HOLD_TIME=1p";
const LEVEL: &str = "SET_RESET_TYPE=ASYNC SET_RESET_LEVEL=1 SET_RESET_DELAY=0.3u";

/// Runs a deck: the values of its `.meas` lines (of a WHEN the time), or the refusal.
fn run(deck: &str, env: &[(&str, &str)]) -> Result<impl Fn(&str) -> f64 + use<>, String> {
    let d = TempDir::new("sxdig");
    let text = format!("* t\n*?@ Start SIMPLIS\n{deck}\n.options measdgt=12 numdgt=12\n.end\n");
    std::fs::write(d.path().join("t.net"), text).unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .current_dir(d.path())
        .args(["-b", "t.net"])
        .envs(env.iter().copied())
        .output_timeout()
        .expect("run fastspice");
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).into_owned());
    }
    let log = fs_out::log::decode_log(&std::fs::read(d.path().join("t.log")).unwrap());
    Ok(move |name: &str| {
        log.lines()
            .find_map(|l| l.strip_prefix(&format!("{name}: "))?.split_once('='))
            .and_then(|(_, v)| {
                // (`v AT t` of a WHEN; a FIND says `at`)
                let v = v.split_once(" AT ").map_or(v, |(_, t)| t);
                // (of a small signal: `(-6.02dB,0°)`)
                let v = v.trim_start_matches('(');
                v.split(|c: char| c.is_whitespace() || c == 'd')
                    .next()?
                    .parse()
                    .ok()
            })
            .unwrap_or_else(|| panic!("no {name} in {log}"))
    })
}

/// Runs `deck` for `end` us and compares `(node, time in us, value)`.
fn check(deck: &str, end: u32, want: &[(&str, f64, f64)]) {
    check_within(1e-3, deck, end, want);
}

fn check_within(tol: f64, deck: &str, end: u32, want: &[(&str, f64, f64)]) {
    let mut text = format!("{deck}\n.tran 0 {end}u");
    for (i, (node, t, _)) in want.iter().enumerate() {
        text += &format!("\n.meas tran m{i} FIND V({node}) AT {t}u");
    }
    let get = run(&text, &[]).unwrap_or_else(|e| panic!("{deck}\n{e}"));
    for (i, (node, t, v)) in want.iter().enumerate() {
        let x = get(&format!("m{i}"));
        assert!(
            (x - v).abs() <= tol,
            "V({node}) at {t}u: {x}, not {v}\n{deck}"
        );
    }
}

/// The instants (us) at which `V(node)` passes `level`, in order: a jump is drawn over the first step
/// after it.
fn check_times(deck: &str, end: u32, node: &str, level: f64, want: &[f64]) {
    let mut text = format!("{deck}\n.tran 0 {end}u");
    for i in 0..want.len() {
        text += &format!("\n.meas tran m{i} WHEN V({node})={level} CROSS={}", i + 1);
    }
    let get = run(&text, &[]).unwrap_or_else(|e| panic!("{deck}\n{e}"));
    for (i, t) in want.iter().enumerate() {
        let x = get(&format!("m{i}")) * 1e6;
        assert!(
            (-1e-6..3e-3).contains(&(x - t)),
            "crossing {i} of V({node}): {x}, not {t}\n{deck}"
        );
    }
}

/// A source of 0 V or 5 V that changes at the times `at` (us), each edge 1 ns long.
fn levels(node: u32, first: f64, at: &[f64]) -> String {
    let (mut v, mut t) = (first, format!("V{node} {node} 0 PWL(0 {first}"));
    for a in at {
        t += &format!(" {a}u {v}");
        v = 5.0 - v;
        t += &format!(" {}u {v}", a + 1e-3);
    }
    t + ")"
}

#[test]
fn gates_follow_their_truth_tables() {
    // a, b = 00 10 11 01 from 0, 1, 2, 3 us on
    let input = [levels(1, 0.0, &[1.0, 3.0]), levels(2, 0.0, &[2.0])].join("\n");
    for (ty, inverted, y) in [
        ("D_AND", 0, "0010"),
        ("D_OR", 0, "0111"),
        ("D_XOR", 0, "0101"),
        ("D_AND", 1, "0100"),
        ("D_OR", 1, "1110"),
        ("D_XOR", 1, "1010"),
        ("D_AND", 2, "1000"),
    ] {
        let deck = format!(
            "{input}\nA1 GND_REF=1 N_INPUT=2 N_OUTPUT=2 0 y yn 1 2 MODEL=M\n\
             .MODEL M {ty} {PIN} NUM_INVERTED_INPUTS={inverted} OUT_DELAY=0.1u\nR1 y 0 1MEG\n\
             R2 yn 0 1MEG"
        );
        let mut want = Vec::new();
        for (k, c) in y.chars().enumerate() {
            let v = if c == '1' { 5.0 } else { 0.0 };
            // 10 ohm against 1 Mohm: 50 uV
            want.push(("y", k as f64 + 0.5, v));
            want.push(("yn", k as f64 + 0.5, 5.0 - v));
        }
        check(&deck, 4, &want);
    }
}

#[test]
fn an_input_has_hysteresis_and_a_resistor_and_an_output_a_resistor() {
    // 0 to 5 V in 5 us and back: 3 V at 3 us, 2 V at 8 us
    let deck = format!(
        "V1 1 0 PWL(0 0 5u 5 10u 0)\nA1 GND_REF=1 N_INPUT=1 N_OUTPUT=2 0 y yn 1 MODEL=M\n\
         .MODEL M D_BUFFER {PIN} RISE_DELAY=0.5u FALL_DELAY=1u STORED_DELAY=0\nR1 y 0 10\n\
         R2 yn 0 30\nV2 2 0 4\nR3 2 3 10MEG\nA2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 z 3 MODEL=M\n\
         R4 z 0 1MEG\nV5 5 0 2.5\nA3 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 w 5 MODEL=M\n\
         .INIT A3:IC=1\nR5 w 0 1MEG"
    );
    check(
        &deck,
        10,
        &[
            ("y", 3.4, 0.0),
            ("y", 3.6, 2.5),
            ("yn", 3.4, 3.75),
            ("3", 1.0, 2.0),
            ("w", 9.0, 0.0), // between the levels from the start on
        ],
    );
    check_times(&deck, 10, "y", 1.0, &[3.5, 9.0]);
}

#[test]
fn a_pulse_shorter_than_the_delay_does_not_come_through() {
    let deck = format!(
        "{}\nA1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 y 1 MODEL=M\n\
         .MODEL M D_BUFFER {PIN} RISE_DELAY=1u FALL_DELAY=0.5u STORED_DELAY=0\nR1 y 0 1MEG",
        // high for 0.9, then 1.2; low for 0.4, then 0.6
        levels(1, 0.0, &[1.0, 1.9, 4.0, 5.2, 5.6, 7.0, 7.6, 9.0])
    );
    // the levels lie at 60 % of a rising edge and 60 % of a falling one: 0.6 ns after its start
    let e = 0.6e-3;
    check_times(&deck, 10, "y", 2.5, &[5.0 + e, 7.5 + e, 8.6 + e, 9.5 + e]);
}

#[test]
fn flip_flops_on_one_clock_shift_by_one_place() {
    let clock = levels(1, 0.0, &[1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5]);
    let deck = format!(
        "{clock}\n{}\n{}\nX1 1 2 3 q0 q1 REG\nR1 q0 0 1MEG\nR2 q1 0 1MEG\n\
         .save V(q0) V(q1) V(x1.net)\n.SUBCKT REG c d r q0 q1\n\
         A1 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 11 n1 12 13 0 14 MODEL=M\n\
         A2 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 21 n2 22 23 0 24 MODEL=M\n\
         R#PIN_1 d 12 0.0\nR#PIN_2 13 c 0\nR#PIN_3 23 c 0\nR#PIN_4 14 r 0\nR#PIN_5 24 r 0\n\
         R#PIN_6 net 11 0\nR#PIN_7 net 22 0\nA3 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 q0 net MODEL=B\n\
         R#PIN_8 21 q1 0\n.INIT A1:IC=0 A2:IC=1\n.MODEL M D_DFF {PIN} {CLOCK} {LEVEL}\n\
         .MODEL B D_BUFFER {PIN} RISE_DELAY=1n FALL_DELAY=1n STORED_DELAY=0\n.ENDS",
        levels(2, 5.0, &[1.7]),
        levels(3, 0.0, &[3.2]),
    );
    check(
        &deck,
        5,
        &[
            // q0 q1: 0 1, at 1 us 1 0, at 2 us 0 1, at 3 us 0 0, reset holds from 3.2 us on
            ("q0", 0.5, 0.0),
            ("q1", 0.5, 5.0),
            ("q0", 1.05, 0.0),
            ("q0", 1.15, 5.0),
            ("q1", 1.15, 0.0),
            // a net between digital pins shows its state
            ("x1.net", 1.5, 1.0),
            ("q0", 2.5, 0.0),
            ("q1", 2.5, 5.0),
            ("q1", 3.15, 0.0),
            ("q1", 4.5, 0.0),
        ],
    );
}

#[test]
fn an_edge_counts_only_when_data_enable_and_clock_stand_long_enough() {
    let clock = levels(1, 0.0, &[1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.05, 5.0, 5.5]);
    let deck = format!(
        "{clock}\n{}\nA1 GND_REF=1 N_INPUT=4 N_OUTPUT=1 0 q 2 1 s r MODEL=M\nR1 q 0 1MEG\n\
         .MODEL M D_DFF {PIN} MIN_CLK=0.1u TRIG_COND=0_TO_1 CLK_TO_OUT_DELAY=0.2u \
         SETUP_TIME=0.05u HOLD_TIME=0.05u {LEVEL}",
        levels(2, 0.0, &[0.98, 2.5, 3.02, 3.5]),
    );
    check(
        &deck,
        6,
        &[
            ("q", 1.5, 0.0), // 1 only 20 ns before the edge
            ("q", 2.15, 0.0),
            ("q", 2.25, 5.0),
            ("q", 3.5, 5.0), // 0 only until 20 ns after the edge
            ("q", 4.5, 5.0), // the clock is 1 for 50 ns
            ("q", 5.15, 5.0),
            ("q", 5.25, 0.0),
            ("s", 3.0, 0.5), // open: unknown, so set and reset are off
        ],
    );
    // enable: on 0.2 us before the first edge, off 0.1 us before the third, on 0.4 us before the fourth
    let clock = levels(1, 0.0, &[1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5]);
    let deck = format!(
        "{clock}\n{}\nA1 GND_REF=1 N_INPUT=3 N_OUTPUT=2 0 a b 1 2 0 MODEL=M\nR1 a 0 1MEG\n\
         R2 b 0 1MEG\n.MODEL M D_UP_COUNTER {PIN} {CLOCK} ENABLE_DELAY=0.3u RESET_TYPE=ASYNC \
         RESET_LEVEL=1 RESET_DELAY=0.3u",
        levels(2, 0.0, &[0.8, 2.9, 3.6]),
    );
    let want = [
        ("a", 1.5, 0.0),
        ("a", 2.5, 5.0),
        ("a", 3.8, 5.0),
        ("a", 4.5, 0.0),
    ];
    check(&deck, 5, &want);
    check(&deck, 5, &[("b", 3.8, 0.0), ("b", 4.5, 5.0)]);
}

#[test]
fn set_and_reset_act_without_the_clock_and_together_keep() {
    let deck = format!(
        "V9 9 0 5\n{}\n{}\n{}\nA1 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 q qn 9 1 2 3 MODEL=M\n\
         R1 q 0 1MEG\nR2 qn 0 1MEG\n.MODEL M D_TFF {PIN} {} {LEVEL}",
        levels(1, 0.0, &[1.0, 2.0, 5.0, 6.0, 8.5, 9.0]),
        levels(2, 0.0, &[3.0, 4.0, 7.0, 8.0]),
        levels(3, 0.0, &[4.2, 4.6, 7.5, 8.2]),
        CLOCK.replace("0_TO_1", "1_TO_0"),
    );
    check(
        &deck,
        10,
        &[
            ("q", 1.5, 0.0), // the falling edge counts
            ("q", 2.05, 0.0),
            ("q", 2.15, 5.0),
            ("q", 3.8, 5.0), // set: is 1 already
            ("q", 4.45, 5.0),
            ("q", 4.55, 0.0), // reset at 4.2 us
            ("qn", 4.55, 5.0),
            ("q", 6.2, 5.0),
            ("q", 7.9, 5.0), // both from 7.5 to 8 us
            ("q", 8.25, 5.0),
            ("q", 8.35, 0.0), // reset alone from 8 us on
            ("q", 9.2, 5.0),
        ],
    );
}

#[test]
fn latch_with_the_dominant_input_of_its_model() {
    for (dom, both) in [("S", 5.0), ("R", 0.0), ("NONE", 5.0)] {
        let deck = format!(
            "{}\n{}\nA1 GND_REF=1 N_INPUT=2 N_OUTPUT=2 0 q qn 1 2 MODEL=M\nR1 q 0 1MEG\n\
             R2 qn 0 1MEG\n.MODEL M D_SRLATCH {PIN} OUT_DELAY=0.1u SET_RESET_LEVEL=1 DOM={dom}",
            levels(1, 0.0, &[1.0, 4.0]),
            levels(2, 0.0, &[2.0, 5.0]),
        );
        let want = [
            ("q", 0.5, 0.0),
            ("q", 1.5, 5.0),
            ("q", 3.0, both),
            ("q", 4.5, 0.0),
        ];
        check(&deck, 6, &want);
        check(&deck, 6, &[("q", 5.5, 0.0), ("qn", 5.5, 5.0)]);
    }
}

#[test]
fn flip_flops_with_two_data_inputs() {
    let edges: Vec<f64> = (2..18).map(|k| f64::from(k) / 2.0).collect();
    // at the edges 1 to 7 us: 10, 00, 11, 11, 01, 00, 11; set from 7.6 us on, reset from 8.2 us on
    for (ty, after) in [("D_JKFF", "1101001"), ("D_SRFF", "1111000")] {
        // rising edge and active 1, or falling edge and active 0
        for (v, trig) in [(0.0, "0_TO_1"), (5.0, "1_TO_0")] {
            let deck = format!(
                "{}\n{}\n{}\n{}\n{}\nA1 GND_REF=1 N_INPUT=5 N_OUTPUT=2 0 q qn 1 2 3 4 5 MODEL=M\n\
                 R1 q 0 1MEG\nR2 qn 0 1MEG\n.MODEL M {ty} {PIN} {} {}",
                levels(1, 0.0, &[0.5, 1.5, 2.5, 4.5, 6.5]),
                levels(2, 0.0, &[2.5, 5.5, 6.5]),
                levels(3, v, &edges[..14]),
                levels(4, v, &[7.6, 8.0]),
                levels(5, v, &[8.2]),
                CLOCK.replace("0_TO_1", trig),
                LEVEL.replace("LEVEL=1", &format!("LEVEL={}", u8::from(v == 0.0))),
            );
            let mut want = vec![("q", 0.7, 0.0), ("q", 7.95, 5.0), ("q", 8.45, 5.0)];
            want.push(("q", 8.55, 0.0));
            for (k, c) in after.chars().enumerate() {
                let q = if c == '1' { 5.0 } else { 0.0 };
                want.push(("q", k as f64 + 1.15, q));
                want.push(("qn", k as f64 + 1.15, 5.0 - q));
            }
            check(&deck, 9, &want);
        }
    }
}

#[test]
fn an_open_input_is_unknown() {
    let deck = format!(
        "A1 GND_REF=0 N_INPUT=0 N_OUTPUT=1 one MODEL=K\nA2 GND_REF=0 N_INPUT=0 N_OUTPUT=1 c MODEL=P\n\
         A3 GND_REF=0 N_INPUT=4 N_OUTPUT=2 q qn one c s r MODEL=M\n.MODEL K D_CONSTANT VALUE=1\n\
         A4 GND_REF=0 N_INPUT=2 N_OUTPUT=1 o1 one s MODEL=G\nA5 GND_REF=0 N_INPUT=2 N_OUTPUT=1 x qn s \
         MODEL=G\nA6 GND_REF=1 N_INPUT=2 N_OUTPUT=1 0 y qn s MODEL=G\nR1 y 0 90\n\
         .MODEL G D_OR {PIN} NUM_INVERTED_INPUTS=0 OUT_DELAY=1n\n\
         .MODEL P D_PULSE ROUT=10 VOL=0 VOH=5 PERIOD=1u WIDTH=0.5u DELAY=1u\n\
         .MODEL M D_TFF {PIN} {CLOCK} {LEVEL}"
    );
    let want = [
        ("q", 0.5, 0.0),
        ("q", 1.5, 1.0),
        ("qn", 1.5, 0.0),
        ("q", 2.5, 0.0),
        ("s", 2.5, 0.5),
        ("o1", 1.5, 1.0),
        ("x", 1.5, 0.5),
        ("x", 2.5, 1.0),
        // at an analog node: half way between the levels, 10 ohm against 90
        ("y", 1.5, 2.25),
        ("y", 2.5, 4.5),
    ];
    check(&deck, 3, &want);
}

#[test]
fn latches_with_an_enable() {
    let deck = format!(
        "{}\n{}\n{}\nA1 GND_REF=1 N_INPUT=3 N_OUTPUT=2 0 q qn 1 2 3 MODEL=M\nR1 q 0 1MEG\n\
         R2 qn 0 1MEG\n.MODEL M D_SRLATCH_EN {PIN} OUT_DELAY=0.1u SET_RESET_LEVEL=1 DOM=R",
        levels(1, 0.0, &[1.0, 4.0]),
        levels(2, 0.0, &[2.0, 3.0, 4.0, 5.0]),
        levels(3, 0.0, &[1.5, 3.5, 4.8]),
    );
    let want = [
        ("q", 1.4, 0.0),
        ("q", 1.55, 0.0),
        ("q", 1.65, 5.0),
        ("q", 2.5, 0.0), // both: R wins
        ("q", 3.3, 5.0),
        ("q", 4.7, 5.0), // R while the enable is off
        ("q", 4.95, 0.0),
        ("qn", 4.95, 5.0),
    ];
    check(&deck, 6, &want);
    let deck = format!(
        "{}\n{}\n{}\n{}\nA1 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 q qn 1 2 3 4 MODEL=M\nR1 q 0 1MEG\n\
         R2 qn 0 1MEG\n.MODEL M D_DLATCH {PIN} OUT_DELAY=0.1u SET_RESET_LEVEL=0 \
         SET_RESET_DELAY=0.3u",
        levels(1, 0.0, &[1.0, 3.0, 4.0, 5.0, 7.8]),
        levels(2, 0.0, &[2.0, 3.5, 8.0]),
        levels(3, 5.0, &[6.0, 6.5]),
        levels(4, 5.0, &[7.0, 7.5, 8.5, 9.0]),
    );
    let want = [
        ("q", 1.5, 0.0),
        ("q", 2.05, 0.0),
        ("q", 2.15, 5.0),
        ("q", 3.15, 0.0),
        ("q", 4.5, 0.0), // the enable is off
        ("q", 6.25, 0.0),
        ("q", 6.35, 5.0), // set, and it stays
        ("q", 6.9, 5.0),
        ("q", 7.35, 0.0),
        ("q", 8.15, 5.0),
        ("q", 8.85, 0.0), // reset wins over the enable
        ("qn", 8.85, 5.0),
        ("q", 9.15, 5.0),
    ];
    check(&deck, 10, &want);
}

#[test]
fn counters_count_wrap_and_stand_still() {
    let edges: Vec<f64> = (2..24).map(|k| f64::from(k) / 2.0).collect(); // rises at 1, 2, .. us
    let clock = levels(1, 0.0, &edges);
    let show = "RA a 0 1MEG\nRB b 0 1MEG";
    let bits = |t: f64, n: u32| {
        let v = |b: u32| f64::from(n >> b & 1) * 5.0;
        [("a", t, v(0)), ("b", t, v(1))]
    };
    // enable off from 5.5 to 7.5 us, reset from 9.3 to 9.7 us
    let up = format!(
        "{clock}\n{}\n{}\n{show}\nA1 GND_REF=1 N_INPUT=3 N_OUTPUT=2 0 a b 1 2 3 MODEL=M\n\
         .INIT A1:IC=2\n.MODEL M D_UP_COUNTER {PIN} {CLOCK} ENABLE_DELAY=1p RESET_TYPE=ASYNC \
         RESET_LEVEL=0 RESET_DELAY=0.3u",
        levels(2, 5.0, &[5.5, 7.5]),
        levels(3, 5.0, &[9.3, 9.7]),
    );
    let mut want = Vec::new();
    for (t, n) in [
        (0.5, 2),
        (1.5, 3),
        (2.5, 0),
        (3.5, 1),
        (5.4, 3),
        (7.4, 3),
        (8.5, 0),
        (9.2, 1),
        (9.65, 0),
        (10.5, 1),
    ] {
        want.extend(bits(t, n));
    }
    check(&up, 11, &want);
    // down from 3.5 us on; set from 6.3 to 6.7 us, reset from 8.3 to 8.7 us
    let both = format!(
        "{clock}\nV2 2 0 5\n{}\n{}\n{}\n{show}\n\
         A1 GND_REF=1 N_INPUT=5 N_OUTPUT=2 0 a b 1 2 3 4 5 MODEL=M\n.MODEL M D_UPDOWN_COUNTER {PIN} \
         {CLOCK} ENABLE_DELAY=1p {LEVEL} SET_TO=2 RESET_TO=1",
        levels(3, 0.0, &[6.3, 6.7]),
        levels(4, 0.0, &[8.3, 8.7]),
        levels(5, 5.0, &[3.5]),
    );
    let mut want = Vec::new();
    for (t, n) in [
        (0.5, 0),
        (3.4, 3),
        (4.5, 2),
        (5.5, 1),
        (6.2, 0),
        (6.65, 2),
        (7.5, 1),
        (8.2, 0),
        (8.65, 1),
        (9.5, 0),
        (10.5, 3),
    ] {
        want.extend(bits(t, n));
    }
    check(&both, 11, &want);
}

/// An inverter on itself swings with twice its delay; the numbers of a constant are its bits.
#[test]
fn a_loop_starts_and_a_constant_gives_its_bits() {
    let deck = format!(
        "A1 GND_REF=1 N_INPUT=2 N_OUTPUT=2 0 osc x en osc MODEL=M\n\
         .MODEL M D_AND {PIN} NUM_INVERTED_INPUTS=1 OUT_DELAY=1u\n\
         A2 GND_REF=0 N_INPUT=0 N_OUTPUT=3 en k1 k2 MODEL=K\n.MODEL K D_CONSTANT VALUE=5\n\
         A3 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 b1 k1 MODEL=B\n\
         A4 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 b2 k2 MODEL=B\nR3 b1 0 1MEG\nR4 b2 0 1MEG\n\
         .MODEL B D_BUFFER {PIN} RISE_DELAY=1n FALL_DELAY=1n STORED_DELAY=0\n\
         A5 GND_REF=1 N_INPUT=2 N_OUTPUT=2 0 ring y en ring MODEL=M\nR5 ring 0 1MEG"
    );
    let mut want = vec![("en", 1.0, 1.0), ("b1", 5.0, 0.0), ("b2", 5.0, 5.0)];
    // from its start value 0 on: 1 after 1 us
    want.extend((0..9).map(|k| ("osc", f64::from(k) + 0.5, f64::from(k % 2))));
    want.extend((1..9).map(|k| ("x", f64::from(k) + 0.5, f64::from(1 - k % 2))));
    check(&deck, 10, &want);
    // the same loop over a voltage has no operating point: it starts all the same
    let text = "\n.tran 0 10u\n.meas tran a WHEN V(ring)=2.5 CROSS=2\n\
                .meas tran b WHEN V(ring)=2.5 CROSS=8";
    let get = run(&format!("{deck}{text}"), &[]).unwrap();
    assert!((get("b") - get("a") - 6e-6).abs() < 1e-9);
}

/// Without an operating point every node starts at 0 V: the parts start at rest with the first
/// points all the same, also `z` behind another part and an inverter, and only a later edge waits
/// for the delay.
#[test]
fn a_run_without_an_operating_point_starts_at_rest() {
    let deck = format!(
        "{}\nA1 GND_REF=1 N_INPUT=1 N_OUTPUT=2 0 y yn 1 MODEL=M\n\
         .MODEL M D_BUFFER {PIN} RISE_DELAY=6u FALL_DELAY=1u STORED_DELAY=0\nR1 y 0 1MEG\n\
         R2 yn 0 1MEG\n!D1 k 0 yn N IC=0\n.MODEL N INV {PIN} DELAY=0\nR3 k 0 1MEG\n\
         A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 z k MODEL=M\nR4 z 0 1MEG\n\
         .meas tran e FIND V(z) AT 0.1u\n.tran 0 12u uic\n.meas tran a FIND V(y) AT 0.1u\n\
         .meas tran b FIND V(yn) AT 0.1u\n.meas tran c WHEN V(y)=2.5 FALL=1\n\
         .meas tran d WHEN V(y)=2.5 RISE=LAST",
        levels(1, 5.0, &[2.0, 4.0])
    );
    let get = run(&deck, &[]).unwrap();
    let level = 5.0 * 1e6 / (1e6 + 10.0);
    assert!((get("a") - level).abs() < 1e-3 && get("b").abs() < 1e-3);
    assert!((get("e") - level).abs() < 1e-3, "{}", get("e"));
    // (each edge passes its level, 2 V or 3 V, 0.6 ns after its start)
    for (name, t) in [("c", 3.0006e-6), ("d", 10.0006e-6)] {
        assert!((-1e-12..3e-9).contains(&(get(name) - t)), "{}", get(name));
    }
}

#[test]
fn a_down_counter_wraps_and_is_set() {
    let clock = levels(1, 0.0, &[1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 5.5]);
    let deck = format!(
        "{clock}\nV2 2 0 5\n{}\nRA a 0 1MEG\nRB b 0 1MEG\n.INIT A1:IC=1\n\
         A1 GND_REF=1 N_INPUT=3 N_OUTPUT=2 0 a b 1 2 3 MODEL=M\n.MODEL M D_DOWN_COUNTER {PIN} {CLOCK} \
         ENABLE_DELAY=1p SET_TYPE=ASYNC SET_LEVEL=1 SET_DELAY=0.3u",
        levels(3, 0.0, &[3.6, 3.95]),
    );
    let mut want = Vec::new();
    // set from 3.6 to 3.95 us gives the largest number
    for (t, n) in [
        (0.5, 1),
        (1.5, 0),
        (2.5, 3),
        (3.5, 2),
        (3.92, 3),
        (4.5, 2),
        (5.5, 1),
    ] {
        want.push(("a", t, f64::from(n & 1) * 5.0));
        want.push(("b", t, f64::from(n >> 1) * 5.0));
    }
    check(&deck, 6, &want);
}

#[test]
fn pulses_come_at_their_times() {
    let deck = |period: &str, delay: &str| {
        format!(
            "A1 GND_REF=1 N_INPUT=0 N_OUTPUT=2 0 y yn MODEL=M\nR1 y 0 1MEG\nR2 yn 0 1MEG\n\
             .MODEL M D_PULSE ROUT=10 VOL=0 VOH=5 PERIOD={period} WIDTH=0.3u DELAY={delay}"
        )
    };
    check_times(
        &deck("1u", "0.5u"),
        4,
        "y",
        2.5,
        &[0.5, 0.8, 1.5, 1.8, 2.5, 2.8],
    );
    check_times(
        &deck("1u", "0.5u"),
        4,
        "yn",
        2.5,
        &[0.5, 0.8, 1.5, 1.8, 2.5, 2.8],
    );
    // one pulse; without a delay it starts up
    check(
        &deck("0", "0.5u"),
        4,
        &[("y", 0.6, 5.0), ("y", 1.6, 0.0), ("yn", 3.0, 5.0)],
    );
    check(
        &deck("1u", "0"),
        4,
        &[("y", 0.1, 5.0), ("y", 0.5, 0.0), ("y", 2.1, 5.0)],
    );
}

/// A counter goes through all pairs of numbers.
#[test]
fn a_comparator_orders_two_numbers() {
    let deck = format!(
        "A1 GND_REF=0 N_INPUT=0 N_OUTPUT=1 clk MODEL=P\n\
         .MODEL P D_PULSE ROUT=10 VOL=0 VOH=5 PERIOD=1u WIDTH=0.5u DELAY=1u\n\
         A2 GND_REF=0 N_INPUT=0 N_OUTPUT=1 one MODEL=K\n.MODEL K D_CONSTANT VALUE=1\n\
         A3 GND_REF=1 N_INPUT=3 N_OUTPUT=4 0 d0 d1 d2 d3 clk one 0 MODEL=C\n\
         .MODEL C D_UP_COUNTER {PIN} {CLOCK} ENABLE_DELAY=1p RESET_TYPE=ASYNC RESET_LEVEL=1 \
         RESET_DELAY=0.3u\n\
         A4 GND_REF=1 N_INPUT=4 N_OUTPUT=5 0 lt le eq ge gt d0 d1 d2 d3 MODEL=M\n\
         A5 GND_REF=1 N_INPUT=4 N_OUTPUT=5 0 lt3 le3 eq3 ge3 gt3 d0 d1 d2 d3 MODEL=M3\n\
         .MODEL M D_D_COMPARATOR {PIN} OUT_DELAY=0.1u CODE=UNSIGNED NUMBITS_A=2 NUMBITS_B=2\n\
         .MODEL M3 D_D_COMPARATOR {PIN} OUT_DELAY=0.1u CODE=UNSIGNED NUMBITS_A=3 NUMBITS_B=1"
    );
    let nodes = [
        "lt", "le", "eq", "ge", "gt", "lt3", "le3", "eq3", "ge3", "gt3",
    ];
    let load: String = nodes.iter().map(|n| format!("\nR{n} {n} 0 1MEG")).collect();
    let mut want = Vec::new();
    for n in 0..16 {
        for (first, a, b) in [(0, n & 3, n >> 2), (5, n & 7, n >> 3)] {
            let right = [a < b, a <= b, a == b, a >= b, a > b];
            for (node, y) in nodes[first..].iter().zip(right) {
                want.push((*node, f64::from(n) + 0.5, f64::from(u8::from(y)) * 5.0));
            }
        }
    }
    check(&(deck + &load), 16, &want);
}

/// Nodes in lists and `DIGITAL1` in front of the type say the same as the numbered pins.
#[test]
fn a_card_with_lists_of_nodes() {
    let input = [levels(1, 0.0, &[1.0, 3.0]), levels(2, 0.0, &[2.0])].join("\n");
    let clock = levels(3, 0.0, &[1.5, 1.8, 2.5, 2.8]);
    let deck = format!(
        "{input}\n{clock}\nX1 1 2 y yn G vars: IC=0\n.SUBCKT G a b y yn vars: IC=1 D=0.1u\n\
         A_G %%gnd_ref 0 [ y yn ] [ a b ] MODEL=MG IC={{IC}}\n\
         .MODEL MG DIGITAL1 D_AND {PIN} NUM_INVERTED_INPUTS=1 OUT_DELAY={{D}}\n.ENDS\n\
         A2 [ k0 k1 ] [] MODEL=K\n.MODEL K DIGITAL1 D_CONSTANT VALUE=2\n\
         A3 %gnd_ref 0 [ z ] [ k1 ] MODEL=B\n.MODEL B DIGITAL1 D_BUFFER {PIN} OUT_DELAY=0.1u\n\
         A4 %gnd_ref 0 [ q ] [ 1 3 0 0 ] MODEL=F IC=1\n.MODEL F DIGITAL1 D_DFF {PIN} {CLOCK} {LEVEL}\n\
         R1 y 0 1MEG\nR2 yn 0 1MEG\nR3 z 0 1MEG\nR4 q 0 1MEG"
    );
    // a b = 00 10 11 01 from 0, 1, 2, 3 us on: y = a and not b
    let mut want = vec![("z", 1.0, 5.0), ("q", 1.0, 5.0), ("q", 2.0, 5.0)];
    for (k, y) in [0.0, 5.0, 0.0, 0.0].into_iter().enumerate() {
        want.extend([("y", k as f64 + 0.5, y), ("yn", k as f64 + 0.5, 5.0 - y)]);
    }
    check(&deck, 4, &want);
    let e = run(
        "A1 [ y ] [ 1 ] MODEL=M\n.MODEL M DIGITAL1 D_AND\nV1 1 0 5\n.tran 1u",
        &[],
    )
    .err();
    assert!(e.as_ref().unwrap().contains("ROUT= is missing"), "{e:?}");
}

/// Many threads split the parts of a circuit; these stay together.
#[test]
fn threads_change_nothing() {
    let mut deck = format!(
        "V1 1 0 PULSE(0 5 0 10n 10n 0.49u 1u)\n.MODEL M D_TFF {PIN} {CLOCK} {LEVEL}\n\
         .MODEL K D_CONSTANT VALUE=1\nA0 GND_REF=0 N_INPUT=0 N_OUTPUT=1 one MODEL=K\n\
         A1 GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 q1 n1 one 1 0 0 MODEL=M"
    );
    for k in 2..9 {
        deck += &format!(
            "\nA{k} GND_REF=1 N_INPUT=4 N_OUTPUT=2 0 q{k} n{k} one n{} 0 0 MODEL=M",
            k - 1
        );
    }
    deck += "\nR1 q8 0 1k\nC1 q8 0 1n\n.tran 0 300u\n.meas tran a AVG V(q8)";
    let one = run(&deck, &[]).unwrap()("a");
    let split = run(&deck, &[("FASTSPICE_MT_CHUNK", "2")]).unwrap()("a");
    assert_eq!(one.to_bits(), split.to_bits());
    // 1 from edge 128 to edge 256, of 300 periods
    assert!((one - 5.0 * 128.0 / 300.0).abs() < 0.03, "{one}");
}

#[test]
fn what_is_missing_is_refused_by_name() {
    let buffer = |s: &str| {
        format!(
            ".MODEL M D_BUFFER {PIN} RISE_DELAY=1n FALL_DELAY=1n {s}\nV1 1 0 5\nR1 y 0 1k\n\
             R2 1 0 1k\n"
        )
    };
    let ok = buffer("STORED_DELAY=0");
    for (deck, key) in [
        (
            format!("{ok}A1 GND_REF=0 N_INPUT=1 N_OUTPUT=1 z 1 MODEL=M"),
            "no reference pin for the analog node 1",
        ),
        (
            format!("{ok}A1 GND_REF=0 N_INPUT=1 N_OUTPUT=1 y 1 MODEL=M"),
            "no reference pin for the analog node y",
        ),
        (
            format!(
                "{ok}A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 z 1 MODEL=M\n\
                 A2 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 z 1 MODEL=M"
            ),
            "a second digital output on the net z",
        ),
        (
            format!("{ok}A1 GND_REF=1 N_INPUT=2 N_OUTPUT=1 0 y 1 1 MODEL=M"),
            "N_INPUT",
        ),
        (
            format!(
                "{}A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 y 1 MODEL=M",
                buffer("STORED_DELAY=1n")
            ),
            "stored_delay",
        ),
        (
            format!(
                "{}A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 y 1 MODEL=M",
                buffer("").replace("FALL_DELAY=1n", "")
            ),
            "FALL_DELAY= is missing",
        ),
        (
            format!("{ok}A1 GND_REF=1 N_INPUT=1 N_OUTPUT=1 0 y 1 MODEL=P\n.MODEL P D_MUX ROUT=1"),
            "digital part d_mux is not supported",
        ),
        (
            format!(
                "{ok}A1 GND_REF=1 N_INPUT=0 N_OUTPUT=1 0 y MODEL=P\n\
                 .MODEL P D_PULSE ROUT=1 VOL=0 VOH=5 PERIOD=1u WIDTH=1u DELAY=0"
            ),
            "longer than WIDTH",
        ),
        (
            format!(
                "{ok}A1 GND_REF=1 N_INPUT=2 N_OUTPUT=1 0 y 1 1 MODEL=P\n.MODEL P D_D_COMPARATOR \
                 {PIN} OUT_DELAY=1n CODE=TWOS_COMPLEMENT NUMBITS_A=1 NUMBITS_B=1"
            ),
            "CODE= other than UNSIGNED",
        ),
    ] {
        let e = run(&format!("{deck}\n.tran 1u"), &[]).err();
        let e = e.unwrap_or_else(|| panic!("not refused: {deck}"));
        assert!(e.contains(key), "{key} not in: {e}");
    }
}

const STAGES: &str = "g_pullup=0.01 g_pulldown=0.02";

/// Bridges of a logic family F with a delay of 1 ps.
fn family(adc: &str, dac: &str) -> String {
    format!(
        "\n.MODEL F_adc {adc} rise_delay=1p fall_delay=1p out_family=\"F\" clamp_bias=0.5 \
         clamp_res=10\n.MODEL F_dac dac_bridge out_high=5 input_load=0 {dac} \
         in_family=\"F\"\n"
    )
}

/// Sharp thresholds; stages that are resistors all over.
fn sharp() -> String {
    let dac = format!("{STAGES} t_rise=2n t_fall=2n knee_low=4.5 knee_high=0.5");
    family("adc_bridge in_low=2.4 in_high=2.6", &dac)
}

#[test]
fn plain_gates_follow_their_truth_tables() {
    let input = [levels(1, 0.0, &[1.0, 3.0]), levels(2, 0.0, &[2.0])].join("\n");
    for (ty, y) in [
        ("d_and [1 2]", "0010"),
        ("d_nand [1 2]", "1101"),
        ("d_or [1 2]", "0111"),
        ("d_nor [1 2]", "1000"),
        ("d_xor [ 1 2 ]", "0101"),
        ("d_xnor [1 2]", "1010"),
        ("d_and [1 2 0]", "0000"),
        ("d_buffer 1", "0110"),
        ("d_inverter 1", "1001"),
    ] {
        let (ty, pins) = ty.split_once(' ').unwrap();
        let deck = format!(
            "{input}\nA1 {pins} y M\n.MODEL M {ty} rise_delay=0.1u fall_delay=0.1u family=\"F\"\n\
             R1 y 0 1MEG{}",
            sharp()
        );
        let mut want = Vec::new();
        for (k, c) in y.chars().enumerate() {
            want.push((
                "y",
                k as f64 + 0.5,
                f64::from(c.to_digit(10).unwrap()) * 5.0,
            ));
        }
        check(&deck, 4, &want);
    }
}

#[test]
fn the_load_of_a_net_adds_to_the_delay() {
    let deck = format!(
        "{}\nA1 1 d I\nA2 d y B\nR1 y 0 1MEG\nA3 d b B\nA4 d null B\nA5 d P\n\
         .MODEL I d_inverter rise_delay=10n fall_delay=20n out_res=1k out_res_neg=2k family=\"F\"\n\
         .MODEL B d_buffer rise_delay=1n fall_delay=1n input_load=10p family=\"F\"\n\
         .MODEL P d_pullup load=5p{}",
        levels(1, 0.0, &[1.0, 2.0]),
        sharp().replace("=2n", "=1p")
    );
    // 2.6 V and 2.4 V after 0.52 of the 1 ns edges; 35 pF at 2 kohm and at 1 kohm; 1 ns more
    let want = [
        1.00052 + 0.020 + 0.070 + 0.001,
        2.00052 + 0.010 + 0.035 + 0.001,
    ];
    check_times(&deck, 3, "y", 2.5, &want);
}

#[test]
fn a_bridge_gives_the_current_of_its_output_stage() {
    let dac = format!("{STAGES} t_rise=2n t_fall=2n knee_low=2 knee_high=3 v_smooth=0.5");
    let mut deck = format!(
        "* \n.MODEL U d_pullup strong=TRUE out_family=\"F\"\n.MODEL D d_pulldown strong=TRUE \
         out_family=\"F\"\n.MODEL WU d_pullup out_family=\"F\"\n.MODEL WD d_pulldown \
         out_family=\"F\"\n.MODEL B d_buffer family=\"F\"\nVM m 0 2.5{}",
        family("adc_bridge in_low=2.4 in_high=2.6", &dac)
    );
    // model, voltage of the node, current into the bridge
    let want = [
        ("D", 1.0, 0.02),
        ("D", -1.0, -0.02),
        ("D", 1.75, 0.02 * (1.75 - 0.25 * 0.25 / 2.0)),
        ("D", 4.0, 0.04),
        ("U", 4.5, -0.005),
        ("U", 3.0, -0.01 * (2.0 - 0.5 * 0.5 / 2.0)),
        ("U", 1.0, -0.02),
        ("WU", 2.0, -0.003),
        ("WD", 2.0, 0.002),
        // between the thresholds: half of both stages
        ("m B", 4.0, 0.5 * (0.04 - 0.01)),
    ];
    for (k, (model, v, _)) in want.iter().enumerate() {
        let (input, model) = model.split_once(' ').unwrap_or(("", model));
        deck += &format!("V{k} n{k} 0 {v}\nA{k} {input} n{k} {model}\n");
        deck += &format!(".meas tran m{k} FIND I(V{k}) AT 1u\n");
    }
    let get = run(&(deck + ".tran 0 2u"), &[]).unwrap();
    for (k, (model, v, i)) in want.iter().enumerate() {
        let x = -get(&format!("m{k}"));
        assert!((x - i).abs() < 1e-8, "{model} at {v} V: {x}, not {i}");
    }
}

#[test]
fn an_input_loads_its_analog_node() {
    let deck = format!(
        "V1 1 0 6\nR1 1 hi 100\nA1 hi null B\nV2 2 0 -1\nR2 2 lo 100\nA2 lo null B\n\
         V3 3 0 3\nR3 3 st 1k\nA3 st null S\nV4 4 0 PWL(0 0 1u 0 1.001u 5)\nR4 4 c 1k\n\
         A4 c null C\nA5 c null C\n.MODEL B d_buffer input_load=0 family=\"F\"\n\
         .MODEL S d_buffer input_load=0 sink_current=-1m source_current=2m family=\"F\"\n\
         .MODEL C d_buffer input_load=0.5n family=\"F\"{}",
        sharp()
    );
    // clamps: (6 - v) / 100 = 25.865 mV / 10 + (v - 5.5) / 10; -1 mA + 0.6 mS * v from 3 V over 1k;
    // 1 kohm and 1 nF one time constant after the step
    let clamp = 60.741_35 / 11.0;
    check(
        &deck,
        3,
        &[
            ("hi", 0.5, clamp),
            ("lo", 0.5, 5.0 - clamp),
            ("st", 0.5, 2.5),
            ("c", 2.0005, 5.0 * (1.0 - fs_libm::exp(-1.0))),
        ],
    );
}

#[test]
fn an_input_between_its_thresholds_is_unknown_or_keeps_its_state() {
    let deck = |adc: &str, dac: &str| {
        format!(
            "V1 1 0 PWL(0 0 5u 5 10u 0)\nA1 1 y B\nR1 y 0 1MEG\n.MODEL B d_buffer \
             rise_delay=0.1u fall_delay=0.2u input_load=0 family=\"F\"{}",
            family(adc, &format!("{STAGES} knee_low=4.5 knee_high=0.5 {dac}"))
        )
    };
    // half way both stages act by half: 0.01 v = 0.005 (5 - v)
    let half = 5.0 / 3.0;
    let want = [
        ("y", 2.05, 0.0),
        ("y", 2.6, half),
        ("y", 3.05, half),
        ("y", 3.2, 5.0),
        ("y", 7.05, 5.0),
        ("y", 7.15, half),
        ("y", 8.15, half),
        ("y", 8.3, 0.0),
    ];
    let edges = "t_rise=2n t_fall=2n";
    check(&deck("adc_bridge in_low=2 in_high=3", edges), 10, &want);
    // the edges: 0.015 v = 0.0025 (5 - v) after a quarter of the way
    let want = [
        ("y", 3.05, 0.0),
        ("y", 3.2, 5.0 / 7.0),
        ("y", 3.3, half),
        ("y", 3.55, 5.0),
        ("y", 8.15, 5.0),
        ("y", 8.6, half),
        ("y", 9.05, 0.0),
    ];
    check_within(
        3e-3,
        &deck("adc_schmitt in_low=2 in_high=3", "t_rise=0.4u t_fall=0.8u"),
        10,
        &want,
    );
}

#[test]
fn a_bridge_that_reads_the_voltage_between_two_nodes() {
    let deck = format!(
        "V1 b 0 100\nV2 a b PWL(0 0 5u 5 10u 0)\nA1 %gd a b y S\nA2 %%gd b a z S\nR1 y 0 1MEG\n\
         R2 z 0 1MEG\nV3 3 0 110\nR3 3 hi 100\nR4 lo b 100\nA3 %gd hi lo w S\nR5 w 0 1MEG\n\
         .MODEL S adc_schmitt in_low=2 in_high=3 rise_delay=0.1u fall_delay=0.2u clamp_bias=0.5 \
         clamp_res=10 out_family=\"F\"{}",
        sharp()
    );
    // the clamp: (10 - v) / 200 = 25.865 mV / 10 + (v - 5.5) / 10, 21.551 74 mA
    check(
        &deck,
        10,
        &[
            ("y", 3.05, 0.0),
            ("y", 3.15, 5.0),
            ("y", 8.15, 5.0),
            ("y", 8.25, 0.0),
            ("z", 5.0, 0.0),
            ("hi", 1.0, 107.844_826),
            ("lo", 1.0, 102.155_174),
            ("w", 1.0, 5.0),
        ],
    );
}

#[test]
fn plain_flip_flops() {
    let clock = levels(
        3,
        0.0,
        &[1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 4.5, 5.0, 5.25, 6.0],
    );
    let delays = "clk_delay=0.1u reset_delay=0.2u set_delay=0.3u rise_delay=0.05u fall_delay=0.02u";
    let deck = format!(
        "{clock}\n{}\n{}\nA0 one O\n.MODEL O d_pullup strong=TRUE\n\
         A1 one 3 #NULL 4 q qn T\n.MODEL T d_tff {delays} family=\"F\"\n\
         A2 null 3 5 null p pn D\n.MODEL D d_dff {delays} family=\"F\" ic=1\n\
         VM m 0 2.5\nA3 m 3 null null x null D\nR1 q 0 1MEG\nR2 qn 0 1MEG\nR3 p 0 1MEG\n\
         R4 pn 0 1MEG\nR5 x 0 1MEG{}",
        levels(4, 0.0, &[5.3, 5.4]),
        levels(5, 0.0, &[1.6, 1.7]),
        sharp()
    );
    check(
        &deck,
        7,
        &[
            ("q", 0.5, 0.0),
            ("q", 1.14, 0.0),
            ("q", 1.16, 5.0),
            ("qn", 1.11, 5.0),
            ("qn", 1.13, 0.0),
            ("q", 2.11, 5.0),
            ("q", 2.13, 0.0),
            ("q", 3.5, 5.0),
            ("q", 4.5, 0.0),
            // reset at 5.3 us: 0.22 us for q, 0.25 us for qn
            ("q", 5.51, 5.0),
            ("q", 5.53, 0.0),
            ("qn", 5.54, 0.0),
            ("qn", 5.56, 5.0),
            ("q", 6.16, 5.0),
            // starts at 1, takes 0 from the first edge, set at 1.6 us
            ("p", 0.5, 5.0),
            ("pn", 0.5, 0.0),
            ("p", 1.13, 0.0),
            ("p", 1.94, 0.0),
            ("p", 1.96, 5.0),
            ("p", 2.13, 0.0),
            // an unknown input
            ("x", 0.5, 5.0),
            ("x", 1.16, 5.0 / 3.0),
        ],
    );
}

#[test]
fn a_relaxation_oscillator_of_an_inverter() {
    let dac = "g_pullup=1 g_pulldown=1 t_rise=1p t_fall=1p knee_low=4.5 knee_high=0.5";
    let deck = format!(
        "A1 c y I\nR1 y c 1k\nC1 c 0 1n\n.IC V(c)=0\n.MODEL I d_inverter rise_delay=1n \
         fall_delay=1n input_load=0 family=\"F\"{}\n.tran 0 10u\n\
         .meas tran a WHEN V(c)=2.5 RISE=2\n.meas tran b WHEN V(c)=2.5 RISE=10",
        family("adc_schmitt in_low=2 in_high=3", dac)
    );
    let get = run(&deck, &[]).unwrap_or_else(|e| panic!("{e}"));
    // 3 V to 2 V and back over 1001 ohm; a delay of 1 ns costs 1 + 2/3 ns at each turn
    let period = 2.0 * 1.001e-6 * fs_libm::log(1.5) + 2.0 * 5.0 / 3.0 * 1e-9;
    let x = (get("b") - get("a")) / 8.0;
    assert!((x / period - 1.0).abs() < 1e-3, "{x}, not {period}");
}

#[test]
fn a_bridge_is_its_resistance_in_ac() {
    let deck = format!(
        "V1 1 0 5 AC 1\nR1 1 y 100\nA1 y U\n.MODEL U d_pullup strong=TRUE out_family=\"F\"\n\
         .ac lin 1 1k 1k\n.meas ac a FIND mag(V(y)) AT 1k{}",
        sharp()
    );
    let x = run(&deck, &[]).unwrap_or_else(|e| panic!("{e}"))("a");
    assert!((x - 20.0 * fs_libm::log10(0.5)).abs() < 1e-6, "{x}");
}

#[test]
fn what_a_plain_card_cannot_have_is_refused_by_name() {
    let model = |s: &str| {
        format!(
            "V1 1 0 5\nR1 1 0 1k\nR2 y 0 1k\n.MODEL M d_buffer {s}{}",
            sharp()
        )
    };
    let ok = model("family=\"F\"");
    for (deck, key) in [
        (
            model("open_c=TRUE family=\"F\"") + "A1 1 y M",
            "open at one level",
        ),
        (
            model("stored_delay=1n family=\"F\"") + "A1 1 y M",
            "a STORED_DELAY",
        ),
        (model("family=\"HC\"") + "A1 1 y M", "no model hc_adc"),
        (model("family=\"F\" speed=1") + "A1 1 y M", "SPEED"),
        (
            format!("{ok}A1 1 d M\nA2 1 d M\nA3 d null M"),
            "a second digital output",
        ),
        (format!("{ok}A1 d null M"), "no output drives"),
        (format!("{ok}A1 %gd 1 0 y M"), "%gd is not for a d_buffer"),
        (format!("{ok}A1 1 y NAND2"), "no model NAND2"),
        (format!("{ok}A1 1 y y M"), "nodes do not fit a d_buffer"),
        (
            format!("{ok}A1 1 y M\nA2 1 z N\nR3 z 0 1k\n.MODEL N d_buffer family=\"G\""),
            "two logic families",
        ),
        (
            format!("{ok}A1 1 d M\nA2 d null N\n.MODEL N d_buffer sink_current=-2m"),
            "more current than MIN_SINK",
        ),
        (
            format!("{ok}A1 1 1 y N\n.MODEL N d_tristate"),
            "d_tristate is not supported",
        ),
    ] {
        let e = run(&(deck.clone() + "\n.tran 1u"), &[]).err();
        let e = e.unwrap_or_else(|| panic!("{deck}\nran"));
        assert!(e.contains(key), "{key}: {e}\n{deck}");
    }
}

/// A logic block with the text `body`: its card's lists of nodes, its model's parameters.
fn block(n: u32, ins: &str, outs: &str, model: &str, body: &str) -> String {
    format!(
        "\nA{n} [{ins}] [{outs}] B{n}\n.MODEL B{n} d_logic_block file=\"T{n}\" family=\"F\" {model}\n\
         .file T{n}\n{body}\n.endf"
    )
}

/// The voltages of nodes `<name>0` .. that show a word at time `t` (us).
fn word(name: &str, bits: u32, t: f64, value: u32) -> Vec<(String, f64, f64)> {
    (0..bits)
        .map(|k| (format!("{name}{k}"), t, 5.0 * f64::from(value >> k & 1)))
        .collect()
}

/// Each node that is asked for has a resistor, so that a bridge of [`sharp`] drives it: 2 ns from 0 V to 5 V.
fn check_words(deck: &str, end: u32, want: &[Vec<(String, f64, f64)>]) {
    let want: Vec<(&str, f64, f64)> = (want.iter().flatten())
        .map(|(n, t, v)| (n.as_str(), *t, *v))
        .collect();
    let mut deck = deck.to_string();
    let nodes: std::collections::BTreeSet<&str> = want.iter().map(|w| w.0).collect();
    for n in nodes {
        deck += &format!("\nRL{n} {n} 0 1MEG");
    }
    check(&deck, end, &want);
}

#[test]
fn a_logic_block_goes_down_by_three() {
    // the preset is 5; 60 more than 2 are 30 in five bits
    let body = "PORT preset in[1:3]; PORT take in[4];\nPORT (DELAY=6n) shown out[1:5];\n\
                EDGE (CLOCK=in[0], WIDTH=5, ASYNCDELAY=4n, DELAY=9n) left = 17; // of 31\n\
                * the last assignment is the one that waits for the clock\n\
                left := take ? preset;\nout[0] = left == 2;\nshown = left;\n\
                left = left < 3 ? left + preset * 12 : left - 3;";
    let deck = format!(
        "V5 5 0 5\nVC c 0 PULSE(0 5 1u 2n 2n 0.5u 1u)\n{}{}{}",
        levels(1, 0.0, &[3.6, 3.8]),
        block(1, "c 5 0 5 1", "low0 n0 n1 n2 n3 n4", "", body),
        sharp()
    );
    let n = |t: f64, v: u32| word("n", 5, t, v);
    check_words(
        &deck,
        7,
        &[
            // half way up the clock at 1.001 us, 9 ns to the register and 6 ns to the pins
            n(0.5, 17),
            n(1.015, 17),
            n(1.019, 14),
            n(2.5, 11),
            n(3.5, 8),
            // taken at 3.6 us without the clock: 4 ns and 6 ns
            n(3.609, 8),
            n(3.613, 5),
            n(4.5, 2),
            n(5.5, 30),
            n(6.5, 27),
            word("low", 1, 3.9, 0),
            word("low", 1, 4.5, 1),
            word("low", 1, 5.5, 0),
        ],
    );
}

#[test]
fn a_logic_block_reads_a_gray_code_from_a_table() {
    // position 6, from 1 us on 4; the exclusive or of all shifts gives the position back
    let body = "PORT pos in[0:2];\nPORT (DELAY=USER[2]) code out[0:2];\n\
                READONLY (WIDTH=3) gray[8] = 0, 1, 3 2,\n0x6 7, 0X5, 4;\n\
                g = gray[pos];\ncode = g;\nout[3:5] = g ^ g >> 1 ^ g >> 2;";
    let deck = format!(
        "V5 5 0 5\n{}{}{}",
        levels(1, 5.0, &[1.0]),
        block(
            1,
            "0 1 5",
            "g0 g1 g2 p0 p1 p2",
            "user=[7, 40, 90] user_scale=1n",
            body
        ),
        sharp()
    );
    check_words(
        &deck,
        2,
        &[
            word("g", 3, 0.5, 5),
            word("p", 3, 0.5, 6),
            word("g", 3, 1.089, 5),
            word("g", 3, 1.094, 6),
            word("p", 3, 1.01, 4),
        ],
    );
}

#[test]
fn a_shift_stage_in_a_logic_block_has_its_times() {
    // ns: clock to stage 50, the feed stands 12 after the edge, the clock is high for 25, a mark of 30
    // after each edge; pins 1 ns later
    let body = "EDGE (CLOCK=in[1], WIDTH=2, HOLD=USER[1], MINCLOCK=USER[2], DELAY=USER[0]) stage = 3;\n\
                COMB (WIDTH=1, DELAY=USER[3]) before;\nPORT feed in[0]; PORT both out[0:1];\n\
                before = in[1]; out[2] = in[1] & !before;\n\
                stage = (stage & 1) * 2 ^ feed;\nstage := in[2] ? 0;\nboth = stage;";
    let clock = [1.0, 1.3, 2.0, 2.3, 3.0, 3.3, 4.0, 4.02, 5.0, 5.3];
    let deck = format!(
        "{}\n{}\n{}{}{}",
        levels(1, 0.0, &[1.5, 2.005, 2.5, 3.02]),
        levels(2, 0.0, &clock),
        levels(3, 0.0, &[6.0, 6.2]),
        block(
            1,
            "1 2 3",
            "s0 s1 m0",
            "user_scale=1n user [50 12 25 30]",
            body
        ),
        sharp()
    );
    let (s, m) = (
        |t: f64, v: u32| word("s", 2, t, v),
        |t: f64, v: u32| word("m", 1, t, v),
    );
    check_words(
        &deck,
        7,
        &[
            s(1.051, 3),
            s(1.055, 2),
            m(1.02, 1),
            m(1.04, 0),
            // the feed goes 5 ns after the edge: its place keeps 0, the other one takes the 0 (with `+`
            // it would not: the feed is unknown on its way, and so is then the whole sum)
            s(2.5, 0),
            // 20 ns after the edge: the 1 counts
            s(3.5, 1),
            // a clock of 20 ns: marked, but nothing moves
            m(4.015, 1),
            m(4.03, 0),
            s(4.5, 1),
            s(5.5, 2),
            s(6.05, 2),
            s(6.055, 0),
        ],
    );
}

#[test]
fn a_level_register_of_a_logic_block_follows_while_it_is_enabled() {
    let body = "LEVEL (CLOCK=in[1], DELAY=0.1u, WIDTH=1, SETUP=0.08u) kept = 1;\n\
                EDGE (CLOCK=in[1], DELAY=0.1u, WIDTH=4) mix = 1;\n\
                kept = in[0]; mix = mix ^ (in[0] ? 3 : 9);\nout[0] = kept; out[1:4] = mix;";
    let deck = format!(
        "{}\n{}{}{}",
        // the last change comes 50 ns before the enable ends
        levels(1, 0.0, &[1.2, 1.4, 1.6, 2.15, 2.3, 3.5, 4.45]),
        levels(2, 0.0, &[1.0, 1.5, 2.0, 2.5, 4.0, 4.5]),
        block(1, "1 2", "l s0 s1 s2 s3", "out_delay=1p", body),
        sharp()
    );
    let mut want = Vec::new();
    for (t, v) in [
        (0.9, 1.0),
        (1.09, 1.0),
        (1.11, 0.0),
        (1.29, 0.0),
        (1.31, 1.0),
        (1.51, 0.0),
        (1.9, 0.0), // not enabled
        (2.09, 0.0),
        (2.11, 1.0),
        (2.26, 0.0),
        (2.41, 1.0),
        (3.9, 1.0),
        (4.11, 0.0),
        (4.9, 0.0),
    ] {
        want.push(vec![("l".to_string(), t, 5.0 * v)]);
    }
    want.push(word("s", 4, 0.9, 1));
    want.push(word("s", 4, 1.2, 8));
    want.push(word("s", 4, 2.2, 11));
    want.push(word("s", 4, 4.2, 2));
    check_words(&deck, 5, &want);
}

#[test]
fn expressions_of_a_logic_block() {
    // in[0] = 1, in[1] = 0, in[2] between the thresholds: unknown; a digital net shows 0, 1 or 0.5
    let x = 99;
    let mut deck = format!("V5 5 0 5\nVM m 0 2.5{}", sharp());
    let mut want = Vec::new();
    for (k, (text, value)) in [
        ("2+3*4", 14),
        ("(2+3)*4", 20),
        ("20-3-4", 13),
        ("1<<4|3^1&1", 18),
        ("-1>>28", 15),
        ("0x1F%7/2", 1),
        ("1<<32", 0),
        ("0xFFFFFFFF+3", 2),
        ("7/0", x),
        ("7%0", x),
        ("~0&9", 9),
        ("!3+!0", 1),
        ("3<5&&5<>5", 0),
        ("3>=3||0", 1),
        ("(4>5)+(4<=5)*2+(4!=5)*4+(4==4)*8", 14),
        ("in[1]?3:in[0]?5:7", 5),
        ("+in[0:1]", 1),
        ("in[2]&0|4", 4),
        ("in[2]?6:6", 6),
        ("in[2]&&0||1", 1),
        ("in[2]+1", x),
        ("1-in[2]", x),
        ("in[2]*2", x),
        ("in[2]<3?31:0", x),
        ("(4|in[2])>>1", 2),
        ("(in[2]<<1|1)&29", 1),
        ("~in[2]&2|(5^in[2])&4", 6),
        ("0x10000*0x10000+0xFFFFFFFF*2>>28", 15),
        ("0-1==0xFFFFFFFF", 1),
        ("in[2]==1?31:0", x),
    ]
    .into_iter()
    .enumerate()
    {
        let k = k as u32;
        let outs = (0..5).map(|n| format!("e{k}x{n}"));
        let outs: Vec<String> = outs.collect();
        let body = format!("v = {text}; v = v; out[0:4] = v;");
        deck += &block(k, "5 0 m", &outs.join(" "), "", &body);
        want.extend(outs.into_iter().enumerate().map(|(n, o)| {
            let v = if value == x {
                0.5
            } else {
                f64::from(value >> n & 1)
            };
            (o, 0.5, v)
        }));
    }
    let want: Vec<_> = want
        .iter()
        .map(|(n, t, v): &(String, _, _)| (n.as_str(), *t, *v))
        .collect();
    check(&deck, 1, &want);
}

#[test]
fn a_logic_block_that_never_rests_or_is_not_supported_is_refused() {
    let one = |model: &str, body: &str| {
        format!(
            "V5 5 0 5{}{}",
            block(1, "5 0", "y0 y1", model, body),
            sharp()
        )
    };
    let comb = "COMB (DELAY=1n, WIDTH=4) a; COMB (DELAY=0, WIDTH=4) b;";
    let two = one("", "out[0]=1;").replace(".endf", ".endf\n.file t1\nout[0]=0;\n.endf");
    for (deck, key) in [
        (
            one("", &format!("{comb} a = !b; b = a;")),
            "never come to rest",
        ),
        (
            one("", &format!("{comb} a := !a ? 1; a = 0;")),
            "never come to rest",
        ),
        (one("", "PORT y out[0]; y.en = 0;"), ".EN"),
        (one("", "out[0] = DEVICE[0];"), "DEVICE"),
        (one("", "COMB (BITWISE=0) a; a = 1;"), "BITWISE"),
        (
            one("", "EDGE (CLOCK=in[0]) m[4]; m[1] = 1;"),
            "a table that can be written",
        ),
        (one("def=\"out[0]=1;\"", "out[0]=1;"), "DEF="),
        (one("trace_file=\"t\"", "out[0]=1;"), "TRACE_FILE="),
        (one("", "").replace(".file T1", ".file T2"), "no .file T1"),
        (two, "two different texts"),
        (one("", "out[0]=1;").replace(".endf", ""), "without .endf"),
        (one("", "out[0] = USER[1];"), "USER= has no value 1"),
        (one("", "out[2] = 1;"), "from 0 to 1"),
        (one("", "out[0] = b; b = 1;"), "b has no value here"),
        (one("", "EDGE (WIDTH=33, CLOCK=in[0]) a;"), "width=33"),
        (one("", "EDGE (WIDTH=3) a;"), "CLOCK= is missing"),
        (one("", "out[0] = (1;"), ") expected, not ;"),
        (one("", "PORT a in[0]; a = 1;"), "a cannot be assigned"),
    ] {
        let e = run(&(deck.clone() + "\n.tran 20u"), &[]).err();
        let e = e.unwrap_or_else(|| panic!("{deck}\nran"));
        assert!(
            e.contains(key) && (e.to_uppercase().contains("A1") || key.contains(".endf")),
            "{key}: {e}\n{deck}"
        );
    }
}
