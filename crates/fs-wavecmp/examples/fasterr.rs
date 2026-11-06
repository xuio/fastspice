//! Waveform error of transient runs against a converged reference; the
//! measures are `fs_wavecmp::referr` (also used by the reference gate `xtask fsref`).
//!
//! ```text
//! cargo run --release -p fs-wavecmp --example fasterr -- REF.raw LABEL=RUN.raw ...
//! ```
//!
//! Every signal of the reference's first transient plot that the run also has, sampled by linear
//! interpolation at `N` uniform instants over the common time span. Per signal, with
//! `scale = max(span_ref, 1e-3 * max|ref|, floor)` (floor 1 mV for `v(...)`, 1 uA otherwise):
//! `rms` = RMS error / scale, `max` = max error / scale, `mean` = error of the mean over the
//! second half / scale, `pp` = error of the peak-to-peak over the second half / scale (the last
//! two are stable measures for switching/chaotic signals). Prints one JSON line per run: points,
//! covered fraction of the reference span, and p50 / p90 / max over signals of each metric (the
//! signal of the max as an index, never a name).

#![allow(clippy::disallowed_methods)]

use fs_wavecmp::referr::{load_tran, ref_error};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    assert!(args.len() >= 2, "usage: fasterr REF.raw LABEL=RUN.raw ...");
    let rb = std::fs::read(&args[0]).unwrap_or_else(|e| panic!("{}: {e}", args[0]));
    let r = load_tran(&rb).unwrap_or_else(|e| panic!("{}: {e}", args[0]));
    for a in &args[1..] {
        let (label, path) = a.split_once('=').expect("LABEL=RUN.raw");
        let res = std::fs::read(path)
            .map_err(|e| e.to_string())
            .and_then(|b| load_tran(&b))
            .and_then(|w| ref_error(&r, &w));
        match res {
            Ok(e) => println!("{{\"label\":\"{label}\",{}}}", e.to_json_fields()),
            Err(e) => println!("{{\"label\":\"{label}\",\"error\":{e:?}}}"),
        }
    }
}
