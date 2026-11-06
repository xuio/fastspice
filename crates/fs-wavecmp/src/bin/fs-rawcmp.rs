//! `fs-rawcmp BASE CAND [--deck NAME]`: streaming base-vs-candidate compare of two raws
//! (files, FIFOs or `/dev/fd/N` pipes; `-` = stdin for one side), each an FSRS-1 stream or a
//! `.raw` file, read concurrently while their producers run; one JSON object on stdout
//! ([`fs_wavecmp::rawcmp`]). Exit 0: SAME or DIFF (complete runs compared);
//! 3: a loud verdict (TRUNCATED_BASE/TRUNCATED_CAND, ERROR_BASE/ERROR_CAND, RUNS_DIFFER,
//! BAD_*, UNSUPPORTED); 2: usage or an input that cannot be opened.

use std::io::Read;

fn open(p: &str) -> Box<dyn Read + Send> {
    if p == "-" {
        return Box::new(std::io::stdin());
    }
    match std::fs::File::open(p) {
        Ok(f) => Box::new(f),
        Err(e) => {
            eprintln!("fs-rawcmp: {p}: {e}");
            std::process::exit(2);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut files = Vec::new();
    let mut deck = String::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--deck" => deck = it.next().cloned().unwrap_or_default(),
            "-h" | "--help" => usage(),
            _ => files.push(a.clone()),
        }
    }
    if files.len() != 2 || (files[0] == "-" && files[1] == "-") {
        usage();
    }
    // open both at once: opening a FIFO blocks until its writer opens it, in any order
    let (pb, pc) = (files[0].clone(), files[1].clone());
    let ob = std::thread::spawn(move || open(&pb));
    let oc = std::thread::spawn(move || open(&pc));
    let (Ok(b), Ok(c)) = (ob.join(), oc.join()) else {
        eprintln!("fs-rawcmp: opening an input failed");
        std::process::exit(2);
    };
    let r = fs_wavecmp::rawcmp::compare(b, c);
    println!("{}", fs_wavecmp::rawcmp::to_json(&deck, &r));
    std::process::exit(if r.verdict.compared() { 0 } else { 3 });
}

fn usage() -> ! {
    eprintln!(
        "usage: fs-rawcmp BASE CAND [--deck NAME]   (FSRS-1 streams or .raw files; - = stdin)"
    );
    std::process::exit(2);
}
