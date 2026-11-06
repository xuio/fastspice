//! `va-census <dir> [<out.tsv>]`: run the fs-va front end over every `*.va` file below
//! `<dir>` and print how many files pass each stage plus the top decline keys. Per-file
//! results (path, stage reached, key, location, message, wall ms, FNV-64 of the lowered IR
//! for lower_ok) go to `<out.tsv>` when given.

use std::collections::BTreeMap;

/// FNV-1a 64 of the lowered module's `Debug` text: a cheap identity check of the lowering
/// output across compiler changes (column 7 of the per-file tsv).
fn fnv64(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
        (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}
use std::path::{Path, PathBuf};

fn walk(d: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(d) else {
        return;
    };
    let mut es: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    es.sort();
    for p in es {
        if p.is_dir() {
            walk(&p, out);
        } else if p
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("va") || e.eq_ignore_ascii_case("vams"))
        {
            out.push(p);
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("usage: va-census <dir> [<out.tsv>]");
        std::process::exit(2);
    }
    let mut files = Vec::new();
    walk(Path::new(&args[1]), &mut files);
    let mut rows = Vec::new();
    let mut keys: BTreeMap<String, usize> = BTreeMap::new();
    let mut stages: BTreeMap<&'static str, usize> = BTreeMap::new();
    for f in &files {
        let path = f.to_string_lossy().to_string();
        let t0 = std::time::Instant::now();
        let mut sm = fs_va::SourceMap::default();
        let mut rd = fs_va::fs_reader(&path, &[]);
        // Include fragments (no `module` keyword outside // comments) are not
        // compilation units: preprocessing them alone reports macros that the
        // including file defines.
        let raw = std::fs::read_to_string(f).unwrap_or_default();
        let has_module = raw.lines().any(|l| {
            let code = l.split("//").next().unwrap_or("");
            code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '`'))
                .any(|w| w == "module" || w == "macromodule")
        });
        let parsed = if has_module {
            Some(fs_va::parse_file(&path, &mut rd, &mut sm))
        } else {
            None
        };
        let none = || (String::new(), String::new(), String::new());
        let mut ir_hash = String::new();
        let (stage, (key, loc, msg)) = match parsed {
            None => ("fragment", none()),
            Some(r) => match r {
                Ok(sf) if sf.modules.is_empty() => ("no_module", none()),
                Ok(sf) => match fs_va::lower::lower(&sf, None) {
                    Ok(ir) => {
                        ir_hash = format!("{:016x}", fnv64(format!("{ir:?}").as_bytes()));
                        ("lower_ok", none())
                    }
                    Err(d) => ("lower_declined", (d.key.clone(), sm.show(d.loc), d.msg)),
                },
                Err(d) => ("declined", (d.key.clone(), sm.show(d.loc), d.msg)),
            },
        };
        *stages.entry(stage).or_default() += 1;
        if !key.is_empty() {
            *keys.entry(key.clone()).or_default() += 1;
        }
        let ms = t0.elapsed().as_secs_f64() * 1e3;
        rows.push(format!(
            "{path}\t{stage}\t{key}\t{loc}\t{msg}\t{ms:.1}\t{ir_hash}"
        ));
    }
    println!("files\t{}", files.len());
    for (s, n) in &stages {
        println!("stage\t{s}\t{n}");
    }
    let mut kv: Vec<(&String, &usize)> = keys.iter().collect();
    kv.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    for (k, n) in kv.iter().take(30) {
        println!("key\t{k}\t{n}");
    }
    if let Some(o) = args.get(2) {
        let _ = std::fs::write(o, rows.join("\n") + "\n");
    }
}
