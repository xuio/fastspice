//! What the EMC plan says beyond PASS and FAIL: the level at which every criterion is
//! reached, and what a variant changes in the emission.

#[allow(dead_code)] // the numbers of emission tests
mod emc_dir;

use emc_dir::Dir;
use serde_json::Value as Json;

fn json(d: &Dir) -> Json {
    let (_, out, err) = d.emc("--json --restart");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{e}: {out}{err}"))
}

/// A line with 150 ohm to the ground plane: a tone of 1 V gives a peak of 0.707 V.
const LINE: &str = "* line\nRz a g 1\nRg g 0 150\nR1 a b 1k\nR2 b 0 1k\n.tran 0 1u\n.end\n";

#[test]
fn the_level_of_every_criterion() {
    let plan = |find: &str| {
        format!(
            "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.p]\nwires = [\"a\"]\nreturn = \"g\"\n\
             outside = []\n[pass.first]\nsignal = \"V(g)\"\npeak = 1.5\n[pass.second]\nsignal = \
             \"V(g)\"\npeak = 6\n[pass.never]\nsignal = \"V(g)\"\npeak = 60\n[test.t]\ntype = \
             \"conducted-rf\"\nlevels = [1, 20]\nfreq = [\"1meg\"]\nmodulation = \"none\"\n\
             find = \"{find}\"\n"
        )
    };
    let read = |j: &Json, i: usize| {
        let r = &j["tests"][0]["rows"][i];
        (r["passes_to"].as_f64(), r["fails_from"].as_f64())
    };
    let one = json(&Dir::new("lowest", LINE, &plan("lowest")));
    let each = Dir::new("each", LINE, &plan("each"));
    let all = json(&each);
    // the reading is proportional to the level
    let top = all["tests"][0]["rows"][2].clone();
    let gain = top["reading"].as_f64().unwrap() / 20.0;
    assert_eq!(read(&all, 2), (Some(20.0), None), "{all}");
    for (i, limit) in [(0, 1.5), (1, 6.0)] {
        let (Some(lo), Some(hi)) = read(&all, i) else {
            panic!("{all}");
        };
        assert!(lo * gain <= limit && limit < hi * gain, "{lo} {hi} {gain}");
        assert!(hi <= 1.05 * lo, "{lo} {hi}");
    }
    assert_eq!(read(&one, 0), read(&all, 0));
    let (lo, hi) = read(&one, 1);
    assert!(hi.unwrap() > 1.05 * lo.unwrap(), "{one}");
    // no run twice
    let file = std::fs::read_to_string(each.0.join("a.runs.jsonl")).unwrap();
    let runs = file.lines().count() - 1;
    assert!(runs < 18, "{runs}");
}

/// A supply input, and a pulse voltage behind a resistance far above that of the port.
const NOISE: &str = "* noise\nV1 vin 0 12\nC1 vin 0 10n Rser=50m\nR1 vin 0 1k\n\
    Vp p 0 PULSE(0 10 0 50n 50n 1u 2u)\nRp p vin 100k\n.tran 0 20u\n.end\n";

#[test]
fn a_variant_against_the_base_in_db() {
    let plan = "deck = \"b.cir\"\n[board]\nplane = \"direct\"\n[port.dcin]\nwires = [\"vin\"]\noutside = [\"V1\"]\n\
                [pass.vin]\nsignal = \"V(vin)\"\nmin = 1\n[test.conducted-emission]\nlimits = \
                \"cispr32b\"\nperiod = \"2u\"\nlength = \"800u\"\n[variant.twice]\nRp = \"50k\"\n";
    let d = Dir::new("db", NOISE, plan);
    let j = json(&d);
    let of = |v: Option<&str>| {
        (j["tests"].as_array().unwrap().iter())
            .find(|t| t["variant"].as_str() == v)
            .unwrap_or_else(|| panic!("{j}"))
    };
    let (base, twice) = (of(None), of(Some("twice")));
    assert!(base["changes"].as_array().unwrap().is_empty(), "{base}");
    let c = twice["changes"].as_array().unwrap();
    // 150k 200k 500k 1M 2M 5M 10M 20M 30M, two detectors
    assert_eq!(c.len(), 16, "{twice}");
    let n = |c: &Json, k: &str| c[k].as_f64().unwrap_or_else(|| panic!("{k}: {c}"));
    let mut near = 0;
    for c in c {
        assert!(
            n(c, "from") <= n(c, "base_at") && n(c, "base_at") <= n(c, "to"),
            "{c}"
        );
        assert!(
            (n(c, "variant") - n(c, "base") - n(c, "change_db")).abs() < 1e-9,
            "{c}"
        );
        // twice the current is 6.02 dB; far below the limits is what the integration leaves
        if n(c, "margin_db") < 20.0 {
            near += 1;
            assert!((n(c, "change_db") - 6.02).abs() < 0.05, "{c}");
            assert!(n(c, "within_db") >= 0.0 && n(c, "within_db") < 3.0, "{c}");
        }
    }
    assert!(near >= 4, "{twice}");
    // the row with the smallest margin is the highest reading of its range
    let r = &base["rows"][0];
    let hit = c
        .iter()
        .any(|c| (n(c, "base") - r["reading"].as_f64().unwrap()).abs() < 0.3);
    assert!(hit, "{r} {twice}");
    let (_, out, err) = d.emc("--html r.html");
    assert!(
        out.contains("Variant minus base") && out.contains("+6.0 dB"),
        "{out}{err}"
    );
    let page = std::fs::read_to_string(d.0.join("r.html")).unwrap();
    assert!(page.contains("<h2>Variant minus base</h2>") && page.contains("+6.0 dB"));
}
