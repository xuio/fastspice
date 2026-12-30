//! `fastspice emc --tune`: the numbers are those of the whole test, a PASS needs every case, and it
//! ends at the first FAIL of one list, the same one for every number of jobs.

use serde_json::Value as Json;

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;
use emc_dir::Dir;

const BUCK: &str = include_str!("../../../docs/examples/emc/converter.cir");
const PLAN: &str = include_str!("../../../docs/examples/emc/converter.toml");

/// The converter of the user guide with another capacitor at its enable input.
fn board(name: &str, cen: &str) -> Dir {
    let d = Dir::new(name, "", &PLAN.replace("converter.cir", "b.cir"));
    change(&d, cen);
    d
}

fn change(d: &Dir, cen: &str) {
    let deck = BUCK.replace("Cen en 0 5p", &format!("Cen en 0 {cen}"));
    std::fs::write(d.0.join("b.cir"), deck).unwrap();
}

fn json(d: &Dir, args: &str) -> (i32, Json) {
    let (code, out, err) = d.emc(&format!("--json {args}"));
    let j = serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"));
    (code, j)
}

/// The tests of the board as it is. The runs after the `plan` ones have other numbers when the variants have
/// some too: here all of them have the number `plan`.
fn own(j: &Json, plan: usize) -> Vec<Json> {
    fn later(j: &mut Json, plan: usize) {
        match j {
            Json::Array(l) => l.iter_mut().for_each(|x| later(x, plan)),
            Json::Object(m) => m.iter_mut().for_each(|(k, x)| match (&**k, &mut *x) {
                ("run", Json::Number(n)) if n.as_u64() > Some(plan as u64) => *x = plan.into(),
                ("runs", Json::Array(l)) => {
                    let after = |x: &&mut Json| x.as_u64() > Some(plan as u64);
                    l.iter_mut().filter(after).for_each(|x| *x = plan.into());
                }
                _ => later(x, plan),
            }),
            _ => {}
        }
    }
    let l = j["tests"].as_array().unwrap().iter();
    let mut l: Vec<Json> = l.filter(|t| t["variant"].is_null()).cloned().collect();
    l.iter_mut().for_each(|t| later(t, plan));
    l
}

/// A PASS has the numbers of the whole test, bit for bit, and all cases are done for it. The normal test
/// neither sees nor uses a step of tuning: its journal has the bytes it has without one.
#[test]
fn a_pass_is_that_of_the_whole_test() {
    let (d, other) = (board("pass", "10n"), board("plain", "10n"));
    let files = |d: &Dir| {
        let l = std::fs::read_dir(&d.0).unwrap();
        let mut l: Vec<_> = l.map(|f| f.unwrap().file_name()).collect();
        l.sort();
        l
    };
    let before = files(&d);
    let (code, plan_order) = json(&d, "--tune");
    assert_eq!(code, 0, "{plan_order}");
    assert_eq!(plan_order["tune"]["sorted"], false);
    assert_eq!(files(&d), before, "--tune writes nothing");

    let (code, whole) = json(&d, "");
    assert_eq!(code, 0, "{whole}");
    assert!(whole.get("tune").is_none(), "{whole}");
    assert_eq!(json(&other, "").0, 0);
    let bytes = |d: &Dir| std::fs::read(d.0.join("a.runs.jsonl")).unwrap();
    assert!(bytes(&d) == bytes(&other), "the journal");

    let (code, sorted) = json(&d, "--tune");
    assert_eq!(code, 0, "{sorted}");
    assert!(bytes(&d) == bytes(&other), "the journal after --tune");
    let t = &sorted["tune"];
    assert!(t["sorted"] == true && t["fail"].is_null(), "{t}");
    // the runs of the plan on the board as it is; the journal has later ones too
    let list = d.emc("--list").1;
    let runs: Vec<&str> = list.lines().filter(|l| l.starts_with("run ")).collect();
    let decide = runs.iter().filter(|l| !l.contains(" + cap ")).count();
    assert!(decide < runs.len(), "{list}");
    assert_eq!((&t["done"], &t["of"]), (&decide.into(), &decide.into()));
    for j in [&plan_order, &sorted] {
        assert_eq!(own(j, runs.len()), own(&whole, runs.len()));
        assert_eq!(j["tests"].as_array().unwrap().len(), 1, "no variant");
    }
    let (_, out, _) = d.emc("--tune");
    for s in ["runs that decide are done", "[variant.cap]"] {
        assert!(out.contains(s), "{s}: {out}");
    }
}

/// The list ends at its first FAIL, the case that was the worst one in the last test, whatever ran beside it;
/// what is not finished says so.
#[test]
fn it_ends_at_the_first_fail() {
    let d = board("fail", "5p");
    let (code, whole) = json(&d, "");
    assert_eq!(code, 7, "{whole}");
    let (code, one, _) = d.emc("--tune --jobs 1");
    assert_eq!(code, 7, "{one}");
    for jobs in ["2", "4"] {
        assert_eq!(d.emc(&format!("--tune --jobs {jobs}")).1, one, "{jobs}");
    }
    let (_, j) = json(&d, "--tune");
    let t = &j["tune"];
    let fail = t["fail"].as_u64().unwrap();
    let (done, of) = (t["done"].as_u64().unwrap(), t["of"].as_u64().unwrap());
    assert!(done * 4 < of, "{t}");
    let first = one.lines().find(|l| l.contains("first FAIL")).unwrap();
    let said = format!("ended at the first FAIL, run {fail}, after {done} of {of} runs");
    assert!(first.contains(&said), "{first}");
    // the whole test has a FAIL of the same criterion
    let (rows, all) = (&j["tests"][0]["rows"], &whole["tests"][0]["rows"]);
    let row = &rows[0];
    assert!(row["word"] == "FAIL" && row["run"] == fail, "{row}");
    let find = |r: &&Json| r["criterion"] == row["criterion"];
    let same = all.as_array().unwrap().iter().find(find).unwrap();
    assert_eq!(same["word"], "FAIL");
    assert!(rows.as_array().unwrap().iter().all(|r| r["word"] == "FAIL"));
    // and can be looked at
    let (code, out, err) = d.emc(&format!("--tune --run {fail}"));
    assert_eq!(code, 0, "{out}{err}");
    assert!(d.0.join(format!("a.run{fail}.raw")).exists());
}

/// A change that moves the FAIL to cases that were harmless before: every case is in the list, so it is seen.
#[test]
fn a_fail_in_a_harmless_case_is_seen() {
    let d = board("moved", "5p");
    json(&d, "");
    let bytes = std::fs::read(d.0.join("a.runs.jsonl")).unwrap();
    change(&d, "2.5n");
    let (code, j) = json(&d, "--tune");
    assert_eq!(code, 7, "{j}");
    let t = &j["tune"];
    assert!(t["sorted"] == true, "{t}");
    // the journal of the board before is as it was, and the normal test does not take it
    assert!(std::fs::read(d.0.join("a.runs.jsonl")).unwrap() == bytes);
    let (code, whole) = json(&d, "--restart");
    assert_eq!(code, 7, "{whole}");
    let run = t["fail"].as_u64().unwrap();
    let (code, _, err) = d.emc(&format!("--run {run}"));
    assert_eq!(code, 0, "{err}");
}

/// The first calculation of these tones leaves the numbers in doubt: the one that breaks the limit is repeated at
/// once, not after all the others.
#[test]
fn a_tone_in_doubt_ends_it_too() {
    let deck = include_str!("../../../docs/examples/emc/rf_sensor.cir");
    let plan = include_str!("../../../docs/examples/emc/rf_sensor.toml");
    let d = Dir::new("tone", deck, &plan.replace("rf_sensor.cir", "b.cir"));
    let (code, j) = json(&d, "--tune --jobs 1");
    assert_eq!(code, 7, "{j}");
    let t = &j["tune"];
    let count = |k: &str| t[k].as_u64().unwrap();
    assert!(count("done") * 4 < count("of"), "{t}");
    assert_eq!(json(&d, "--tune --jobs 4"), (code, j));
}

#[test]
fn what_does_not_go_together_is_refused() {
    let d = board("args", "5p");
    for more in ["--list", "--restart", "--check-parts", "--explain burst"] {
        let (code, _, err) = d.emc(&format!("--tune {more}"));
        assert_eq!(code, 2, "{more}: {err}");
        assert!(err.contains("--tune does not go with"), "{more}: {err}");
    }
}
