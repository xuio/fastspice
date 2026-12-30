//! The EMC test plan `fastspice emc` end to end (fs-cli `emc`): three boards with one
//! planted fault each, that the plan has to find and a variant has to cure; the journal is the
//! same for every number of jobs and restart; a run is a deck with the test network in it.

use std::path::{Path, PathBuf};
use std::process::Command;

use fs_spec::OutputTimeout as _;
use serde_json::Value as Json;

struct Dir(PathBuf);

impl Dir {
    fn new(name: &str, deck: &str, plan: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("fs-emc-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&d).ok();
        std::fs::create_dir_all(&d).unwrap();
        let d = Dir(d);
        d.put("b.cir", deck);
        d.put("a.toml", plan);
        d
    }
    /// The deck of an example is `b.cir` here.
    fn put(&self, name: &str, text: &str) {
        let text = ["sensor.cir", "usb_device.cir", "converter.cir"]
            .iter()
            .fold(text.to_string(), |t, n| t.replace(n, "b.cir"));
        std::fs::write(self.0.join(name), text).unwrap();
    }
    fn get(&self, name: &str) -> String {
        std::fs::read_to_string(self.0.join(name)).unwrap()
    }
    /// `fastspice emc a.toml ARGS`: exit code, stdout, stderr.
    fn emc(&self, args: &str) -> (i32, String, String) {
        self.run(&[&["emc", "a.toml", "--no-ltspice-lib"][..], &words(args)].concat())
    }
    fn run(&self, args: &[&str]) -> (i32, String, String) {
        let o = Command::new(fs_spec::bin_exe!("fastspice"))
            .args(args)
            .current_dir(&self.0)
            .output_timeout()
            .unwrap();
        let s = |b: Vec<u8>| String::from_utf8(b).unwrap();
        (o.status.code().unwrap_or(-1), s(o.stdout), s(o.stderr))
    }
    fn json(&self, args: &str) -> (i32, Json) {
        let (code, out, err) = self.emc(&format!("--json {args}"));
        let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
        (code, j)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn words(s: &str) -> Vec<&str> {
    s.split_whitespace().collect()
}

/// The report of `test` at `port` with `variant`.
fn test<'a>(j: &'a Json, name: &str, variant: Option<&str>) -> &'a Json {
    let l = j["tests"].as_array().unwrap();
    (l.iter()
        .find(|t| t["test"] == name && t["variant"].as_str() == variant))
    .unwrap_or_else(|| panic!("{name} {variant:?}: {j}"))
}

fn row<'a>(t: &'a Json, criterion: &str) -> &'a Json {
    let l = t["rows"].as_array().unwrap();
    (l.iter().find(|r| r["criterion"] == criterion)).unwrap_or_else(|| panic!("{criterion}: {t}"))
}

/// A sensor (2.5 V behind 1 kohm) on a cable. Fault: the filter capacitor at the converter input
/// is 1 pF in place of 100 nF, so a current of I into the cable moves the input by I * 1 kohm.
const SENSOR: &str = include_str!("../../../docs/examples/emc/sensor.cir");
const SENSOR_PLAN: &str = include_str!("../../../docs/examples/emc/sensor.toml");

#[test]
fn a_sensor_without_its_filter() {
    let d = Dir::new("sensor", SENSOR, SENSOR_PLAN);
    let (code, j) = d.json("");
    assert_eq!((code, j["word"].as_str()), (7, Some("FAIL")), "{j}");
    let t = test(&j, "current", None);
    let r = row(t, "reading");
    // 0.5 V / 1 kohm, found within 5 %
    let (good, bad) = (
        r["passes_to"].as_f64().unwrap(),
        r["fails_from"].as_f64().unwrap(),
    );
    assert!(good <= 0.5e-3 && bad > 0.5e-3 && bad <= 1.05 * good, "{r}");
    let margin = r["margin_db"].as_f64().unwrap();
    assert!(
        (margin - 20.0 * fs_libm::log10(bad / 1e-3)).abs() < 1e-9,
        "{r}"
    );
    assert_eq!(r["margin_side"], "=");
    assert_eq!(r["monotonic"], true);
    // R1 is the part of the board at the port
    assert_eq!(t["stress"][0]["part"], "r1");
    let t = test(&j, "current", Some("filter"));
    assert_eq!(t["word"], "PASS", "{t}");
    // variants do not count
    assert_eq!(j["counts"]["fail"], 1);
    assert_eq!(j["counts"]["pass"], 0);
}

/// A USB device: a test pulse between the cable shield and the ground plane. Fault: the reset
/// line (100 kohm, 1 pF to the plane) has no capacitor.
const USB: &str = include_str!("../../../docs/examples/emc/usb_device.cir");
const USB_PLAN: &str = include_str!("../../../docs/examples/emc/usb_device.toml");

#[test]
fn a_usb_device_that_resets() {
    let mut plan = format!("{USB_PLAN}\n[test.car]\ntype = \"vehicle-pulses\"\nlevels = [1]\n");
    if cfg!(debug_assertions) {
        // all eight phases of its clock take a debug build longer than a test may
        let tail = "tail = \"5u\"\n";
        assert_eq!(plan.matches(tail).count(), 2);
        plan = plan.replace(tail, &format!("{tail}phases = [0]\n"));
    }
    let d = Dir::new("usb", USB, &plan);
    let (code, j) = d.json("--html r.html");
    assert_eq!(code, 7, "{j}");
    let t = test(&j, "shield", None);
    let r = row(t, "reset");
    assert_eq!(
        (r["word"].as_str(), r["what"].as_str()),
        (Some("FAIL"), Some("outside for"))
    );
    // no search: the true value is anywhere below the level that fails
    assert_eq!(r["margin_side"], "<=", "{r}");
    assert_eq!(row(t, "supply")["word"], "PASS", "{t}");
    assert_eq!(test(&j, "shield", Some("rc"))["word"], "PASS", "{j}");
    // a kind that is not there yet: said, not passed
    let b = test(&j, "car", None);
    assert_eq!(b["word"], "NOT RUN");
    assert!(b["reason"].as_str().unwrap().contains("not available yet"));
    // the burst through the clamp resets it too
    assert_eq!(row(test(&j, "fast", None), "reset")["word"], "FAIL", "{j}");
    assert_eq!(test(&j, "fast", Some("rc"))["word"], "PASS", "{j}");
    // the page needs nothing else and shows the reset line
    let page = d.get("r.html");
    assert!(page.contains("<svg") && page.contains("reset (V(nrst))"));
    assert!(!page.contains("http") && !page.contains("<script"));
    let (_, text, _) = d.emc("");
    assert!(
        text.starts_with("a.toml: 2 of 3 tests FAILED, 1 NOT RUN\n"),
        "{text}"
    );
    assert!(text.contains("no damage model"), "{text}");
}

/// 24 V input with a step-down converter. Fault: nothing at the enable input (divider 100 kohm /
/// 10 kohm, 2 pF to the plane): a burst turns the converter off.
const BUCK: &str = include_str!("../../../docs/examples/emc/converter.cir");
const BUCK_PLAN: &str = include_str!("../../../docs/examples/emc/converter.toml");

#[test]
fn a_converter_that_a_burst_turns_off() {
    let d = Dir::new("buck", BUCK, BUCK_PLAN);
    let (code, j) = d.json("");
    assert_eq!(code, 7, "{j}");
    let t = test(&j, "burst", None);
    assert_eq!(row(t, "enable")["word"], "FAIL", "{t}");
    assert_eq!(row(t, "output")["word"], "PASS", "{t}");
    assert_eq!(t["standard"], "IEC 61000-4-4:2012");
    assert!(t["notes"].to_string().contains("only 2 of the 75 pulses"));
    assert_eq!(test(&j, "burst", Some("cap"))["word"], "PASS", "{j}");
}

/// The data of a `.raw` behind its header.
fn data(p: &Path) -> Vec<u8> {
    let b = std::fs::read(p).unwrap();
    let key: Vec<u8> = "Binary:\n"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect();
    let at = (b.windows(key.len()).position(|w| w == key)).expect("Binary:");
    b[at + key.len()..].to_vec()
}

#[test]
fn journal_restart_and_single_runs() {
    let d = Dir::new("journal", SENSOR, SENSOR_PLAN);
    let (_, one, _) = d.emc("-j 1");
    let all = d.get("a.runs.jsonl");
    let (code, again, _) = d.emc("-j 3");
    let n = all.lines().count() - 1;
    assert_eq!(code, 7);
    assert!(
        again.contains(&format!("{n} runs, {n} of them from the journal")),
        "{again}"
    );
    d.emc("-j 3 --restart");
    assert_eq!(d.get("a.runs.jsonl"), all);
    // cut off in the grid, in the search, and in the middle of a line
    for keep in [3, n - 2] {
        let mut half: Vec<&str> = all.lines().take(keep + 1).collect();
        half.push("{\"run\":");
        d.put("a.runs.jsonl", &half.join("\n"));
        let (_, text, err) = d.emc("-j 2");
        assert_eq!(d.get("a.runs.jsonl"), all, "{err}");
        let same = |s: &str| s.split("\n\n").take(2).collect::<String>();
        assert_eq!(same(&text), same(&one));
    }

    // the last run of the search (repeated bit for bit), and as a deck
    let k = n - 1;
    let (code, out, err) = d.emc(&format!("--run {k}"));
    assert_eq!(code, 0, "{out}{err}");
    let (code, out, err) = d.emc(&format!("--deck {k}"));
    assert_eq!(code, 0, "{out}{err}");
    let deck = format!("a.run{k}.cir");
    let text = d.get(&deck);
    assert!(
        text.contains("Rs s sig 1k") && !text.contains("\n.meas tran"),
        "{text}"
    );
    let double = ["-b", "--no-ltspice-lib", "--raw-double", &deck];
    let (code, out, err) = d.run(&double);
    assert_eq!(code, 0, "{out}{err}");
    let raw = |n: String| data(&d.0.join(n));
    let (typed, own) = (raw(format!("a.run{k}.raw")), {
        d.emc(&format!("--run {k}"));
        raw(format!("a.run{k}.raw"))
    });
    assert!(typed == own, "{} {}", typed.len(), own.len());

    // another plan does not go on with this journal
    d.put("a.toml", &SENSOR_PLAN.replace("max = 3.0", "max = 3.1"));
    let (code, _, err) = d.emc("");
    assert!(code != 0 && err.contains("--restart"), "{code} {err}");
}

/// Six circuits (three tests, with and without a variant), each with a search.
fn six(levels: &str) -> String {
    let at = SENSOR_PLAN.find("[test.current]").unwrap();
    let (head, rest) = SENSOR_PLAN.split_at(at);
    let (test, variant) = rest.split_at(rest.find("[variant.filter]").unwrap());
    let test = test.replace("\"0.1m\", \"1m\", \"10m\"", levels);
    let mut o = head.to_string();
    for (i, k) in ["1", "0.8", "0.7"].iter().enumerate() {
        o += &(test.replace("test.current", &format!("test.t{i}")))
            .replace("{emc_level*", &format!("{{{k}*emc_level*"));
    }
    o + &variant.replace("100n", "2p")
}

#[test]
fn circuits_go_side_by_side() {
    let d = Dir::new("side", SENSOR, &six("\"0.1m\", \"2m\""));
    let (code, one, err) = d.emc("-j 1 --html one.html");
    assert_eq!(code, 7, "{one}{err}");
    let all = d.get("a.runs.jsonl");
    for jobs in ["2", "5", "16"] {
        let (_, out, _) = d.emc(&format!("-j {jobs} --restart --html more.html"));
        assert_eq!(out, one, "{jobs}");
        assert_eq!(d.get("a.runs.jsonl"), all, "{jobs}");
        assert_eq!(d.get("more.html"), d.get("one.html"), "{jobs}");
    }
    // cut off in the searches: the same rounds again
    let n = all.lines().count();
    let half: Vec<&str> = all.lines().take(n - 8).collect();
    d.put("a.runs.jsonl", &(half.join("\n") + "\n"));
    d.emc("-j 4");
    assert_eq!(d.get("a.runs.jsonl"), all);
    // a memory limit below one run: they go one after the other
    let (_, out, err) = d.emc("-j 4 --restart --jobs-mem 1");
    assert_eq!((out, d.get("a.runs.jsonl")), (one, all), "{err}");
}

/// The level 0.3 mA gives no result; the board fails above 0.5 mA.
#[test]
fn a_level_without_a_result_is_not_a_good_one() {
    let deck = SENSOR.replace("C1 adc", "V9 q 0 {if(abs(emc_level-0.3m)<1u,0,1)}\nC1 adc");
    let plan = SENSOR_PLAN
        .replace("\"V(adc)\"", "\"V(adc)*V(q)/V(q)\"")
        .replace("\"0.1m\", \"1m\", \"10m\"", "\"0.3m\", \"1m\"");
    let row = |d: &Dir| {
        let (code, j) = d.json("");
        assert_eq!(code, 7, "{j}");
        row(test(&j, "current", None), "reading").clone()
    };
    // the search looks below that level too: 0.25 mA runs, and the row ends at the real edge
    let d = Dir::new("unknown", &deck, &plan);
    let r = row(&d);
    let (good, bad) = (r["passes_to"].as_f64(), r["fails_from"].as_f64());
    let (good, bad) = (good.unwrap(), bad.unwrap());
    assert!(good > 0.47e-3 && bad < 0.53e-3 && bad <= 1.05 * good, "{r}");
    assert!(d.get("a.runs.jsonl").contains("[\"emc_level\",0.00025]"));
    // without one the row says it
    let r = row(&Dir::new("said", &deck, &plan.replace("find = ", "# ")));
    assert!(r["passes_to"].is_null(), "{r}");
    let why = r["reason"].as_str().unwrap();
    assert!(
        why.contains("(level 0.0003) gives no result") && why.ends_with("may be lower"),
        "{why}"
    );
}

/// The analysis of the user's deck goes, and what a test does not take over is said.
#[test]
fn the_users_analysis_is_not_in_the_test() {
    let steady = SENSOR.replace(".tran 0 20u", ".tran 0 20u steady nodiscard");
    let d = Dir::new("steady", &steady, SENSOR_PLAN);
    let (code, out, _) = d.emc("--list");
    assert!(
        code == 0 && out.contains("NOTICE: the .tran of the deck has steady"),
        "{out}"
    );
    let (_, j) = d.json("");
    assert!(j["notices"].to_string().contains("has steady"), "{j}");
    // a card of another analysis has no place in the deck of a test
    let ac = SENSOR
        .replace("Vs s 0 2.5", "Vs s 0 2.5 AC 1")
        .replace(".tran 0 20u", ".ac dec 5 1 1k\n.loopgain Vs");
    let plan = SENSOR_PLAN.replace("deck = ", "settle = \"20u\"\ndeck = ");
    let d = Dir::new("loopgain", &ac, &plan);
    let (code, out, err) = d.emc("--deck 1");
    assert_eq!(code, 0, "{out}{err}");
    let text = d.get("a.run1.cir");
    assert!(
        text.contains("* emc: without .loopgain") && !text.contains("\n.loopgain"),
        "{text}"
    );
}

/// The plan of the converter with a preset in place of its own test, without the variant.
fn preset_plan() -> String {
    let at = BUCK_PLAN.find("[test.burst]").unwrap();
    format!("preset = \"61000-6-1\"\n{}", &BUCK_PLAN[..at])
}

/// The tests of a product standard: what a level alone says runs, the rest is named, and a plan
/// with something left out does not pass.
#[test]
fn a_preset() {
    let bare = preset_plan();
    let d = Dir::new("preset", BUCK, &bare);
    let (code, j) = d.json("--only burst");
    let t = test(&j, "61000-6-1 burst-dc", None);
    assert_eq!(t["needed"], 500.0, "{t}");
    assert!(
        t["notes"]
            .to_string()
            .contains("asks for 0.5 kV for lines that can be longer than 3 m, criterion B"),
        "{t}"
    );
    assert!(!j["notices"].to_string().contains("UNCONFIRMED"), "{j}");
    // --only is the user's choice: what is left out does not count
    let left = j["left_out"].as_array().unwrap();
    assert!(left.len() > 5 && left.iter().all(|l| l["counts"] == false));
    assert!(code == 0 || code == 7, "{code} {j}");

    // the whole plan is not done: no pass
    let (code, out, err) = d.emc("--restart");
    assert!(code == 8 || code == 7, "{code} {out}{err}");
    assert!(
        out.lines()
            .next()
            .unwrap()
            .contains("of the preset LEFT OUT"),
        "{out}"
    );
    assert!(
        out.contains("61000-6-1, enclosure: esd 4 kV contact, 8 kV air, criterion B: no port"),
        "{out}"
    );
}

/// A level that is not built in is no number and no pass: the plan has to name it, and
/// then nobody says that it is covered.
#[test]
fn a_preset_without_a_number() {
    let plan = preset_plan().replace("61000-6-1", "61000-6-2");
    let own = format!("{plan}[test.burst]\nlevels = [2000]\n");
    for (plan, counts, why) in [
        (plan, true, "write it as [test.NAME]"),
        (own, false, "whether it covers this is not compared"),
    ] {
        let (_, out, err) = Dir::new("nonumber", BUCK, &plan).emc("");
        let line = "DC supply: burst level not built in: see the standard";
        let l = out.lines().find(|l| l.contains(line));
        let l = l.unwrap_or_else(|| panic!("{counts}: {out}{err}"));
        assert!(l.contains(why), "{l}");
        assert!(!out.contains("61000-6-2 burst-dc"), "{out}");
    }
}

/// A reset input that may be low for 1 ms in all: a burst of 100 kHz is over after 0.75 ms, one of 5 kHz lasts 15 ms
/// and pulls it down again with every pulse. CISPR 35 asks for 5 kHz, and the preset ran 100 kHz.
#[test]
fn a_preset_has_the_burst_of_its_standard() {
    let deck = "* reset\nVd d 0 24\nRd d 0 100\nR1 d r 100k\nR2 r 0 20k\nC1 r 0 3n\nR3 r k 47\nD1 k d DX\n.model DX D(IS=1e-9 N=1.5 RS=1 CJO=10p)\n.tran 0 1u\n.end\n";
    let plan = "deck = \"b.cir\"\npreset = \"cispr35\"\nleave_out = [\"conducted-rf\"]\nsettle = \"300u\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"d\"]\noutside = [\"Vd\"]\n[pass.reset]\nsignal = \"V(r)\"\nmin = 2.5\noutside_for = \"1m\"\n";
    let (code, j) = Dir::new("rate", deck, plan).json("");
    let t = test(&j, "cispr35 burst-dc", None);
    assert_eq!((code, t["word"].as_str()), (7, Some("FAIL")), "{t}");
    assert!(
        t["notes"].to_string().contains("asks for 0.5 kV, 5 kHz"),
        "{t}"
    );
}

/// A test of the plan stands for the row of the preset when it looks at all of it.
#[test]
fn a_burst_narrower_than_the_preset() {
    let deck = "* t\nVd d 0 24\nRd d 0 100\n.tran 0 1u\n.end\n";
    for (more, code, word) in [("", 0, "PASS"), ("pulses = 5\n", 8, "INCOMPLETE")] {
        let plan = format!(
            "deck = \"b.cir\"\npreset = \"cispr35\"\nleave_out = [\"conducted-rf\", \"esd\", \"radiated-rf\", \"magnetic-field\", \"surge\"]\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"d\"]\noutside = [\"Vd\"]\n[pass.v]\nsignal = \"V(d)\"\npeak = 5000\n[test.burst]\nlevels = [500]\nrate = \"5k\"\n{more}"
        );
        let (got, j) = Dir::new("fewer", deck, &plan).json("");
        assert_eq!((got, j["word"].as_str()), (code, Some(word)), "{j}");
    }
}

#[test]
fn a_preset_without_a_plane() {
    let bare = preset_plan();
    // the tests of the preset are NOT RUN with the reason, the plan is right
    let plane = bare.lines().find(|l| l.starts_with("plane")).unwrap();
    let d = Dir::new("noplane", BUCK, &bare.replace(plane, ""));
    let (code, out, err) = d.emc("");
    assert_eq!(code, 8, "{out}{err}");
    assert!(
        out.contains("NOT RUN") && out.contains("[board] plane is missing"),
        "{out}"
    );
    let (code, out, _) = d.emc("--tests");
    assert!(code == 0 && out.contains("61000-6-2"), "{out}");
}

#[test]
fn the_list_is_the_plan() {
    let d = Dir::new("list", BUCK, BUCK_PLAN);
    let (code, out, _) = d.emc("--list");
    assert_eq!(code, 0);
    // deck and variant: 1 without disturbance, 2 levels, 2 polarities, 8 phases of the clock
    assert!(out.ends_with("66 runs\n"), "{out}");
    assert!(
        out.contains("run 0: burst at dcin: without disturbance"),
        "{out}"
    );
    assert!(out.contains("polarity -"), "{out}");
    assert!(!d.0.join("a.runs.jsonl").exists());
    // a deck before anything ran: the supply behind the network, the board as it was
    let (code, _, err) = d.emc("--deck 65");
    assert_eq!(code, 0, "{err}");
    let deck = d.get("a.run65.cir");
    for has in [
        "Vin vin_emc emc_ret 24",
        "Cin vin 0 10u Rser=20m",
        // 0 V sources between the network and the board: what arrives there is measured
        "Vemc_in0 emc_in0 vin 0\n",
        "Vemc_in1 emc_in1 0 0\n",
        "Xemc_cdn emc_in0 emc_in1 vin_emc emc_ret emc_ref emc_hot emc_burst_cdn_2",
        "Cemc_plane 0 emc_ref 1e-10",
        ".param emc_level=2e3",
        ".param emc_sign=-1",
        "Cen en 0 1e-8",
    ] {
        assert!(deck.contains(has), "{has}\n{deck}");
    }
}

#[test]
fn a_board_that_fails_by_itself() {
    let d = Dir::new(
        "quiet",
        &SENSOR.replace("Vs s 0 2.5", "Vs s 0 1.5"),
        SENSOR_PLAN,
    );
    let (code, out, _) = d.emc("");
    assert_eq!(code, 1, "{out}");
    assert!(
        out.contains("fails without a disturbance") && out.contains("[pass.reading]"),
        "{out}"
    );
    // one run per circuit, nothing else
    assert!(out.contains("\n2 runs"), "{out}");
}

#[test]
fn a_run_without_a_result_is_no_pass() {
    // the source of the disturbance is a short circuit across an ideal source above 1 mA
    let plan = SENSOR_PLAN
        .replace("levels = [", "pass = [\"other\"]\nlevels = [")
        .replace(
            "[test.current]",
            "[pass.other]\nsignal = \"V(adc)*V(adc)/(V(adc)-V(adc))\"\nmax = 9\n[test.current]",
        );
    let d = Dir::new("open", SENSOR, &plan);
    let (code, out, _) = d.emc("");
    // not a FAIL: nobody knows
    assert_eq!(code, 8, "{out}");
    assert!(
        out.starts_with("a.toml: INCOMPLETE, ") && out.contains("not finite"),
        "{out}"
    );
    // a signal that is 1 while V(adc) is above 2.4 V and 0/0 below: only the runs with a
    // negative disturbance have no result
    let d = "abs(V(adc)-2.4)+(V(adc)-2.4)";
    let plan = SENSOR_PLAN
        .replace("signal = \"V(adc)\"", &format!("signal = \"({d})/({d})\""))
        .replace("min = 2.0", "min = 0.5");
    let d = Dir::new("part", SENSOR, &plan);
    let (code, out, _) = d.emc("");
    assert_eq!(code, 8, "{out}");
    assert!(
        out.starts_with("a.toml: no test of 1 has a verdict, 1 INCOMPLETE"),
        "{out}"
    );
    assert!(out.contains("gives no result"), "{out}");
    // a run that is cut off
    let plan = SENSOR_PLAN.replace("deck = ", "max_steps = 60\ndeck = ");
    let d = Dir::new("steps", SENSOR, &plan);
    let (code, out, _) = d.emc("");
    assert_eq!(code, 8, "{out}");
    assert!(out.contains("stopped after 60 steps (max_steps)"), "{out}");
}

#[test]
fn one_test_without_a_plan() {
    let d = Dir::new("single", BUCK, "");
    let base = [
        "emc",
        "b.cir",
        "--test",
        "burst",
        "--port",
        "vin,0",
        "--outside",
        "Vin",
        "--plane",
        "100p",
        "--no-ltspice-lib",
        "--pass",
        "V(vin) > 1",
        "--level",
        "500",
    ];
    let (code, out, err) = d.run(&[&base[..], &["--list"]].concat());
    assert_eq!(code, 0, "{out}{err}");
    // 1 without disturbance, 2 polarities at 8 phases of the clock
    assert!(out.ends_with("17 runs\n"), "{out}");
    let (code, _, err) = d.run(&base[..11]);
    assert_eq!(code, 2);
    assert!(err.contains("what must not happen"), "{err}");
}

#[test]
fn problems_are_named() {
    let d = Dir::new("bad", BUCK, "");
    for (from, to, want) in [
        ("wires = [\"vin\"]", "wires = [\"vni\"]", "no node vni"),
        ("outside = [\"Vin\"]", "outside = [\"Vx\"]", "no part Vx"),
        ("outside = [\"Vin\"]", "", "outside is missing"),
        (
            "outside = [\"Vin\"]",
            "outside = [\"C1\"]",
            "c1 is outside, but its node out also belongs to l1",
        ),
        (
            "outside = [\"Vin\"]",
            "outside = [\"Vin\", \"Cin\", \"R3\", \"S1\"]",
            "nothing of the board",
        ),
        ("plane = { C = \"100p\" }", "", "[board] plane is missing"),
        ("en = \"2p\"", "enn = \"2p\"", "no node enn"),
        ("Cen = \"10n\"", "Cxx = \"10n\"", "Cxx"),
        (
            "levels = [500, 2000]",
            "level = 9",
            "level 9: there are 1, 2, 3, 4",
        ),
        (
            "levels = [500, 2000]",
            "",
            "levels = [...] or level = N is missing",
        ),
        ("pulses = 2", "pulses = 99", "from 1 to 75"),
        (
            "signal = \"V(en)\"",
            "signal = \"V(nn)\"",
            "v(nn) is not in the results",
        ),
    ] {
        assert!(BUCK_PLAN.contains(from), "{from}");
        d.put("a.toml", &BUCK_PLAN.replacen(from, to, 1));
        let (code, out, err) = d.emc("");
        let all = format!("{out}{err}");
        assert_eq!(code, 2, "{to}: {all}");
        assert!(all.contains(want), "{to}: {all}");
    }
    let step = BUCK.replace(".tran", ".step param x 1 2 1\n.tran");
    d.put("b.cir", &step);
    d.put("a.toml", BUCK_PLAN);
    let (code, _, err) = d.emc("");
    assert!(code == 2 && err.contains("[condition]"), "{err}");
    d.put("b.cir", &BUCK.replace("Cen en", "Cemc_x en"));
    let (code, _, err) = d.emc("");
    assert!(code == 2 && err.contains("cemc_x"), "{err}");
}

/// A card that is wrong is named with its line in the file of the user, not in the deck of the test.
#[test]
fn an_error_has_the_line_of_the_file() {
    let deck = BUCK.replacen('\n', "\n* one\n* two\n", 1);
    let deck = deck.replace(".end\n", "Dbad en 0\n+ NOPE\n.end\n");
    let d = Dir::new("line", &deck, BUCK_PLAN);
    let n = 1 + deck.lines().position(|l| l.starts_with("Dbad")).unwrap();
    let (code, out, err) = d.emc("");
    assert_eq!(code, 3, "{out}{err}");
    assert!(err.contains(&format!("b.cir:{n}: ")), "line {n}: {err}");
}
