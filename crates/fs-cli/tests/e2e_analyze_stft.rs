//! `fastspice analyze stft` end to end: a behavioural source switches from a 1 kHz / 1 V sine to
//! a 5 kHz / 0.5 V sine at 10 ms (stepped amplitude scale A = 1 / 2). Frames wholly before the
//! step peak at 1 kHz, wholly after at 5 kHz (within one bin), 6 dB lower; `--bin` holds the
//! same grid as the JSON (f32); the size guard refuses (exit 2) or decimates (notice); a frame
//! longer than the run is a loud null (exit 9 with `--fail`).

mod common;
use fs_spec::OutputTimeout as _;
use std::process::Command;

const DECK: &str = "* analyze stft e2e: tone step at 10 ms\n.param A=1\n\
B1 out 0 V={A}*if(time<10m, sin(2*pi*1k*time), 0.5*sin(2*pi*5k*time))\nR1 out 0 1k\n\
.step param A list 1 2\n.tran 0 20m 0 2u\n.end\n";

fn fastspice(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .args(args)
        .output_timeout()
        .expect("spawn fastspice");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn stft_of_a_tone_step() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-stft-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let deck = dir.join("tone_step.net");
    std::fs::write(&deck, DECK).unwrap();
    let (c, _, e) = fastspice(&["-b", deck.to_str().unwrap(), "--no-ltspice-lib"]);
    assert_eq!(c, 0, "{e}");
    let raw = deck.with_extension("raw");
    let r = raw.to_str().unwrap();
    let bin = dir.join("grid.bin");
    let b = bin.to_str().unwrap();

    let (c, out, e) = fastspice(&[
        "analyze",
        "stft",
        r,
        "V(out)",
        "--frame",
        "4m",
        "--overlap",
        "0.5",
        "--fmax",
        "20k",
        "--json",
    ]);
    assert_eq!(c, 0, "{e}");
    let j: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(j["kind"], "stft");
    let df = j["options"]["df"].as_f64().unwrap();
    let bins = j["options"]["bins"].as_u64().unwrap() as usize;
    assert_eq!(j["runs"].as_array().unwrap().len(), 2);
    for (ri, run) in j["runs"].as_array().unwrap().iter().enumerate() {
        let amp = [1.0, 2.0][ri];
        let t: Vec<f64> = run["t"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(t.len(), 9, "frames of 4 ms every 2 ms over 20 ms");
        let s = &run["signals"][0];
        assert_eq!(s["db"].as_array().unwrap().len(), 9);
        assert_eq!(s["db"][0].as_array().unwrap().len(), bins);
        for (k, &tc) in t.iter().enumerate() {
            let pf = s["peak_f"][k].as_f64().unwrap();
            let pd = s["peak_db"][k].as_f64().unwrap();
            if tc + 2e-3 < 10e-3 {
                assert!((pf - 1e3).abs() <= df, "run {ri} frame {k}: {pf}");
                // Hann scalloping <= 1.43 dB below 20 log10(amp)
                let want = 20.0 * fs_libm::log10(amp);
                assert!(pd <= want + 0.05 && pd >= want - 1.5, "{pd} vs {want}");
            } else if tc - 2e-3 > 10e-3 {
                assert!((pf - 5e3).abs() <= df, "run {ri} frame {k}: {pf}");
                let want = 20.0 * fs_libm::log10(0.5 * amp);
                assert!(pd <= want + 0.05 && pd >= want - 1.5, "{pd} vs {want}");
            }
        }
    }

    // --bin: the same values as f32, offsets in values
    let (c, out, e) = fastspice(&[
        "analyze", "stft", r, "V(out)", "--frame", "4m", "--fmax", "20k", "--json", "--bin", b,
    ]);
    assert_eq!(c, 0, "{e}");
    let jb: serde_json::Value = serde_json::from_str(&out).unwrap();
    let bytes = std::fs::read(&bin).unwrap();
    assert_eq!(bytes.len(), 2 * 9 * bins * 4);
    let off = jb["runs"][1]["signals"][0]["offset"].as_u64().unwrap() as usize;
    assert_eq!(off, 9 * bins);
    let i = 4 * (off + 3 * bins + 7);
    let v = f32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let inline = j["runs"][1]["signals"][0]["db"][3][7].as_f64().unwrap();
    assert_eq!(v, inline as f32);

    // text output
    let (c, out, _) = fastspice(&["analyze", "stft", r, "V(out)", "--frame", "4m"]);
    assert_eq!(c, 0);
    assert!(out.contains(".step a=1") || out.contains(".step "), "{out}");
    assert!(out.contains("stft(V(out)): 9 frames x "), "{out}");

    // size guard: refused, or decimated loudly
    let (c, _, e) = fastspice(&[
        "analyze",
        "stft",
        r,
        "V(out)",
        "--frame",
        "4m",
        "--hop",
        "10u",
        "--max-cells",
        "5000",
    ]);
    assert_eq!(c, 2, "{e}");
    assert!(e.contains("--max-cells 5000"), "{e}");
    let (c, out, e) = fastspice(&[
        "analyze",
        "stft",
        r,
        "V(out)",
        "--frame",
        "4m",
        "--hop",
        "10u",
        "--max-cells",
        "5000",
        "--decimate",
        "--json",
    ]);
    assert_eq!(c, 0, "{e}");
    assert!(e.contains("DECIMATED"), "{e}");
    let jd: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(jd["options"]["cells"].as_u64().unwrap() <= 5000);
    assert!(jd["options"]["decimation"].as_u64().unwrap() > 1);

    // a frame longer than the run: null + notice; --fail exits 9
    let (c, out, e) = fastspice(&[
        "analyze", "stft", r, "V(out)", "--frame", "30m", "--json", "--fail",
    ]);
    assert_eq!(c, 9, "{e}");
    assert!(e.contains("longer than the window"), "{e}");
    let jf: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert!(jf["runs"][0]["frames"].is_null());
    assert_eq!(jf["runs"][0]["status"], "failed");
    std::fs::remove_dir_all(&dir).ok();
}
