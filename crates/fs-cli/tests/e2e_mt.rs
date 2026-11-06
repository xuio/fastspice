//! MT-1 (single-deck multi-threading): the raw output is bit-identical for every thread count
//! and chunk size (crate fs-core `mt`). A CMOS ring with diode loads (two runtime kinds, many
//! groups after chunking) runs serially and in several MT configurations with the gate off;
//! the raw files must match byte for byte (header Date aside).

use std::process::Command;

mod common;
use common::tmp_tag;
use fs_spec::OutputTimeout as _;

fn deck() -> String {
    let n = 41;
    let mut s = String::from(
        "* mt identity: CMOS ring with diode loads\n\
         .model nm nmos level=1 vto=0.7 kp=100u lambda=0.02\n\
         .model pm pmos level=1 vto=-0.7 kp=50u lambda=0.02\n\
         .model dl d is=1e-14 cjo=2f\n\
         vdd vdd 0 3.3\n",
    );
    for k in 0..n {
        let (a, b) = (k, (k + 1) % n);
        s += &format!("mp{k} n{b} n{a} vdd vdd pm w=2u l=1u\n");
        s += &format!("mn{k} n{b} n{a} 0 0 nm w=1u l=1u\n");
        s += &format!("c{k} n{b} 0 {}f\n", 20 + k % 5);
        s += &format!("d{k} 0 n{b} dl\n");
    }
    s += ".ic v(n0)=0\n.tran 0 30n 0 20p\n.end\n";
    s
}

fn run(env: &[(&str, &str)]) -> (Vec<u8>, String) {
    let (raw, err, _) = run_text("ring.net", &deck(), &[], env);
    (raw, err)
}

/// Runs `text` as `name` with `args` and `env` (MT variables cleared first): the raw without
/// its header Date line, stderr and the decoded log.
fn run_text(
    name: &str,
    text: &str,
    args: &[&str],
    env: &[(&str, &str)],
) -> (Vec<u8>, String, String) {
    let dir = std::env::temp_dir().join(format!("fs-e2e-mt-{}", tmp_tag()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    let mut c = Command::new(fs_spec::bin_exe!("fastspice"));
    c.arg("-b").arg(&p).args(args);
    for v in [
        "FASTSPICE_MT_THREADS",
        "FASTSPICE_MT_CHUNK",
        "FASTSPICE_MT_MIN_WORK",
    ] {
        c.env_remove(v);
    }
    for (k, v) in env {
        c.env(k, v);
    }
    c.env("FASTSPICE_MT_VERBOSE", "1");
    let out = c.output_timeout().expect("spawn fastspice");
    assert!(
        out.status.success(),
        "{env:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let raw = std::fs::read(p.with_extension("raw")).expect("raw written");
    let log = std::fs::read(p.with_extension("log"))
        .map(|b| fs_out::log::decode_log(&b))
        .unwrap_or_default();
    if let Some(k) = std::env::var_os("FS_MT_KEEP") {
        let tag: String = env
            .iter()
            .map(|(a, b)| format!("{}{b}", &a[13..]))
            .collect();
        let k = k.to_string_lossy();
        std::fs::copy(p.with_extension("raw"), format!("{k}/r{tag}.raw")).ok();
        std::fs::copy(p.with_extension("log"), format!("{k}/r{tag}.log")).ok();
    }
    std::fs::remove_dir_all(&dir).ok();
    // drop the header Date line (wall clock); the header is UTF-16LE up to "Binary:\n"
    let u16s = |t: &str| -> Vec<u8> { t.encode_utf16().flat_map(|c| c.to_le_bytes()).collect() };
    let (bin, date, nl) = (u16s("Binary:\n"), u16s("Date:"), u16s("\n"));
    let h = raw
        .windows(bin.len())
        .position(|w| w == &bin[..])
        .expect("binary raw");
    let mut o = Vec::with_capacity(raw.len());
    let mut k = 0;
    while k < h {
        let e = (k..h)
            .step_by(2)
            .find(|&q| raw[q..].starts_with(&nl))
            .map_or(h, |q| q + 2);
        if !raw[k..e].starts_with(&date) {
            o.extend_from_slice(&raw[k..e]);
        }
        k = e;
    }
    o.extend_from_slice(&raw[h..]);
    (o, String::from_utf8_lossy(&out.stderr).into_owned(), log)
}

#[test]
fn mt_raw_is_identical_for_every_thread_count_and_chunk() {
    let (base, _) = run(&[]);
    assert!(base.len() > 10_000, "ring produced a short raw");
    for env in [
        &[("FASTSPICE_MT_CHUNK", "1")][..],
        &[
            ("FASTSPICE_MT_THREADS", "4"),
            ("FASTSPICE_MT_MIN_WORK", "0"),
        ][..],
        &[
            ("FASTSPICE_MT_THREADS", "3"),
            ("FASTSPICE_MT_CHUNK", "3"),
            ("FASTSPICE_MT_MIN_WORK", "0"),
        ][..],
        &[
            ("FASTSPICE_MT_THREADS", "8"),
            ("FASTSPICE_MT_CHUNK", "1"),
            ("FASTSPICE_MT_MIN_WORK", "0"),
        ][..],
    ] {
        let (raw, err) = run(env);
        assert!(raw == base, "raw differs from serial with {env:?}");
        // the parallel configurations must really have run on a team
        if env.iter().any(|(k, _)| *k == "FASTSPICE_MT_THREADS") {
            let t = env
                .iter()
                .find(|(k, _)| *k == "FASTSPICE_MT_THREADS")
                .unwrap()
                .1;
            assert!(
                err.contains(&format!("-> {t} threads")),
                "{env:?}: no team of {t}: {err}"
            );
        }
    }
}

/// The `fs:latent:BSIM3` and `fs:bypass:BSIM3` lines of a log.
fn group_lines(log: &str) -> Vec<String> {
    log.lines()
        .filter(|l| l.contains("fs:latent:BSIM3:") || l.contains("fs:bypass:BSIM3:"))
        .map(str::to_owned)
        .collect()
}

/// The LAT-1 masked guard and the BSIM3 bypass/latent counts are group-scoped, so they
/// must not depend on how MT-1 chunks a group. The slow-ramp probe with a wake factor far too
/// loose (k = 1000, the positive control of e2e_latent) trips the guard; the raw and the
/// group diagnostics must be the same unsplit, for every chunk size and with a team.
#[test]
fn mt_latent_guard_is_chunk_invariant() {
    let src = common::root().join("tests/decks/devprobe/lat_rcramp.net");
    let Ok(text) = std::fs::read_to_string(&src) else {
        eprintln!("skip: deck not present");
        return;
    };
    let args = ["--option", "fs_latent=1000"];
    let (base, _, blog) = run_text("lat_rcramp.net", &text, &args, &[]);
    let bl = group_lines(&blog);
    assert!(
        bl.iter().any(|l| l.contains("fs:latent:BSIM3:tripped: 1")),
        "the guard must trip unsplit: {bl:#?}"
    );
    for env in [
        &[("FASTSPICE_MT_CHUNK", "1")][..],
        &[("FASTSPICE_MT_CHUNK", "2")][..],
        &[("FASTSPICE_MT_CHUNK", "4")][..],
        &[
            ("FASTSPICE_MT_THREADS", "3"),
            ("FASTSPICE_MT_CHUNK", "3"),
            ("FASTSPICE_MT_MIN_WORK", "0"),
        ][..],
    ] {
        let (raw, _, log) = run_text("lat_rcramp.net", &text, &args, env);
        let l = group_lines(&log);
        assert!(
            raw == base && l == bl,
            "{env:?}: raw equal {}, group diagnostics equal {}: {l:#?} vs {bl:#?}",
            raw == base,
            l == bl
        );
    }
}
