//! `fastspice fft` end to end: simulate a stepped 1 MHz sine (0.1 mV and
//! 1 mV peak) into 50 ohm with `fastspice -b`, then take the spectra: the peak bin sits at
//! 1 MHz with the sine's amplitude per run; JSON, CSV, `--bin` (the same values as the JSON),
//! `--db`, CM / DM, usage and I/O exit codes, and `--jobs` changes nothing.

mod common;
use fs_spec::OutputTimeout as _;
use std::path::Path;
use std::process::Command;

fn fft(args: &[&str]) -> (i32, String, String) {
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("fft")
        .args(args)
        .output_timeout()
        .expect("spawn fastspice fft");
    (
        out.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn sim(dir: &Path) -> String {
    let deck = dir.join("fft.net");
    std::fs::write(
        &deck,
        "* fft e2e: 1 MHz sine into 50 ohm\n.param A=1m\nV1 a 0 SIN(0 {A} 1Meg)\nR1 a 0 50\n\
         E1 b 0 a 0 -0.5\nR2 b 0 1k\n.step param A list 1m 0.1m\n.tran 0 1m 0 10n\n.end\n",
    )
    .unwrap();
    let out = Command::new(fs_spec::bin_exe!("fastspice"))
        .arg("-b")
        .arg(&deck)
        .arg("--no-ltspice-lib")
        .output_timeout()
        .expect("spawn fastspice");
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    deck.with_extension("raw").to_str().unwrap().to_string()
}

#[test]
fn fft_spectra_of_a_stepped_raw() {
    let dir = std::env::temp_dir().join(format!("fs-e2e-fft-{}", common::tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let raw = sim(&dir);
    let r = raw.as_str();

    let (code, out, err) = fft(&[r, "V(a)", "--json"]);
    assert_eq!(code, 0, "{err}");
    let j: serde_json::Value = serde_json::from_str(&out).expect("valid JSON");
    assert_eq!(j["format"], "fastspice-fft-1");
    assert_eq!(j["window"], "hann");
    let n = j["n"].as_u64().unwrap() as usize;
    assert!(
        n.is_power_of_two() && (1024..=1 << 18).contains(&n),
        "n {n}"
    );
    let df = j["df"].as_f64().unwrap();
    let series = j["series"].as_array().unwrap();
    assert_eq!(series.len(), 2, "one series per run");
    for (s, amp) in series.iter().zip([1e-4, 1e-3]) {
        assert_eq!(s["unit"], "V");
        let mag: Vec<f64> = s["mag"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_f64().unwrap())
            .collect();
        assert_eq!(mag.len(), n / 2 + 1);
        let (k, a) = mag
            .iter()
            .enumerate()
            .fold((0, 0.0), |b, (k, &a)| if a > b.1 { (k, a) } else { b });
        assert!(
            (k as f64 * df - 1e6).abs() <= df,
            "peak at {}",
            k as f64 * df
        );
        assert!((a - amp).abs() < 0.02 * amp, "amplitude {a} vs {amp}");
    }
    assert_eq!(series[0]["label"], "a=0.0001"); // .step list runs in ascending order

    // --bin: the same values as the JSON, series after series
    let bin = dir.join("s.bin");
    let (code, out2, err) = fft(&[r, "V(a)", "--json", "--bin", bin.to_str().unwrap()]);
    assert_eq!(code, 0, "{err}");
    let j2: serde_json::Value = serde_json::from_str(&out2).unwrap();
    let b = std::fs::read(&bin).unwrap();
    assert_eq!(b.len(), 2 * (n / 2 + 1) * 8);
    for (si, s) in j2["series"].as_array().unwrap().iter().enumerate() {
        let off = s["offset"].as_u64().unwrap() as usize;
        assert_eq!(off, si * (n / 2 + 1));
        assert!(s.get("mag").is_none());
        for (k, v) in series[si]["mag"].as_array().unwrap().iter().enumerate() {
            let at = (off + k) * 8;
            let x = f64::from_le_bytes(b[at..at + 8].try_into().unwrap());
            assert_eq!(
                x.to_bits(),
                v.as_f64().unwrap().to_bits(),
                "series {si} bin {k}"
            );
        }
    }

    // CSV with --db, one run, CM / DM of a and b = -a / 2: CM = a / 4, DM = 3 a / 4
    let (code, out, err) = fft(&[
        r,
        "V(a)",
        "--steps",
        "2",
        "--lisn",
        "V(a),V(b)",
        "--db",
        "--points",
        "65536",
    ]);
    assert_eq!(code, 0, "{err}");
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some("f_hz,V(a) #2,V(b) #2,CM #2,DM #2"));
    let rows: Vec<Vec<f64>> = lines
        .map(|l| l.split(',').map(|v| v.parse().unwrap()).collect())
        .collect();
    assert_eq!(rows.len(), 65536 / 2 + 1);
    let top = rows
        .iter()
        .max_by(|x, y| x[1].partial_cmp(&y[1]).unwrap())
        .unwrap();
    for (c, want) in [(1, 1e-3), (2, 0.5e-3), (3, 0.25e-3), (4, 0.75e-3)] {
        let got = fs_libm::pow(10.0, top[c] / 20.0);
        assert!(
            (got - want).abs() < 0.02 * want,
            "column {c}: {got} vs {want}"
        );
    }

    // --jobs: identical output
    let one = fft(&[r, "V(a)", "V(b)", "--json", "--jobs", "1"]);
    for j in ["2", "4", "auto"] {
        assert_eq!(
            fft(&[r, "V(a)", "V(b)", "--json", "-j", j]),
            one,
            "--jobs {j}"
        );
    }

    // usage and I/O errors
    assert_eq!(fft(&[r, "V(nope)"]).0, 2);
    assert_eq!(fft(&[r, "V(a)", "--points", "1000"]).0, 2);
    assert_eq!(fft(&[r, "V(a)", "--bogus"]).0, 2);
    assert_eq!(
        fft(&[dir.join("missing.raw").to_str().unwrap(), "V(a)"]).0,
        4
    );
    let (code, out, _) = fft(&["--help"]);
    assert_eq!(code, 0);
    assert!(out.contains("--window"));
    std::fs::remove_dir_all(&dir).ok();
}
