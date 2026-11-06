//! Binned MOSFET model sets (`.model nb.1 nmos(lmin=.. lmax=.. wmin=.. wmax=..)`):
//! the member is chosen per instance by its drawn L and total W, both range ends
//! inclusive, the last defined fitting candidate wins, a plain `.model nb` always fits.
//! LTspice 17.2.4 evidence: tests/decks/devprobe/bsim4_bb_* (fixtures in
//! tests/fixtures/ltspice/devprobe/); the end-to-end comparison is in fs-cli e2e_bsim4.

use fs_front::{Deck, FrontOptions, load};

fn load_text(name: &str, text: &str) -> Deck {
    let dir = std::env::temp_dir().join(format!("fs-model-bin-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(format!("{name}.net"));
    std::fs::write(&p, text).unwrap();
    let d = load(&p, &FrontOptions::default()).expect("load");
    std::fs::remove_dir_all(&dir).ok();
    d
}

/// The model name of each instance named `m*`, in order.
fn models(d: &Deck) -> Vec<String> {
    let c = &d.circuits[0];
    c.instances
        .iter()
        .filter(|i| i.name.starts_with('m'))
        .map(|i| c.models[i.model.unwrap() as usize].name.clone())
        .collect()
}

fn has_key(d: &Deck, key: &str) -> bool {
    d.diagnostics.iter().any(|g| g.key == key)
}

const SET: &str = ".model nb.1 nmos level=54 lmin=40n lmax=100n wmin=0.1u wmax=100u\n\
                   .model nb.2 nmos level=54 lmin=100n lmax=1u wmin=0.1u wmax=100u\n\
                   .model nb.3 nmos level=54 lmin=1u lmax=20u wmin=0.1u wmax=100u\n";

#[test]
fn ranges_inclusive_last_definition_wins() {
    let d = load_text(
        "ranges",
        &format!(
            "* bins\nV1 d 0 1\n\
             M1 d d 0 0 nb W=1u L=40n\n\
             M2 d d 0 0 nb W=1u L=100n\n\
             M3 d d 0 0 nb W=1u L=1u\n\
             M4 d d 0 0 nb W=1u L=20u\n\
             M5 d d 0 0 nb W=100u L=0.5u\n\
             M6 d d 0 0 nb W=2u L=0.5u NF=4\n\
             M7 d d 0 0 nb.3 W=1u L=50n\n\
             {SET}.op\n.end\n"
        ),
    );
    assert!(!d.has_errors(), "{:?}", d.diagnostics);
    assert_eq!(
        models(&d),
        ["nb.1", "nb.2", "nb.3", "nb.3", "nb.2", "nb.2", "nb.3"]
    );
}

#[test]
fn plain_model_is_a_candidate_in_definition_order() {
    let first = load_text(
        "plainfirst",
        &format!(
            "* p\nV1 d 0 1\nM1 d d 0 0 nb W=1u L=0.5u\n.model nb nmos level=54\n{SET}.op\n.end\n"
        ),
    );
    assert_eq!(models(&first), ["nb.2"]);
    let last = load_text(
        "plainlast",
        &format!(
            "* p\nV1 d 0 1\nM1 d d 0 0 nb W=1u L=0.5u\n{SET}.model nb nmos level=54\n.op\n.end\n"
        ),
    );
    assert_eq!(models(&last), ["nb"]);
    // outside every bin, the plain model still fits
    let miss = load_text(
        "plainmiss",
        &format!(
            "* p\nV1 d 0 1\nM1 d d 0 0 nb W=1u L=30u\n.model nb nmos level=54\n{SET}.op\n.end\n"
        ),
    );
    assert_eq!(models(&miss), ["nb"]);
}

#[test]
fn unresolved_and_declines() {
    let out = load_text(
        "out",
        &format!("* o\nV1 d 0 1\nM1 d d 0 0 nb W=1u L=30u\n{SET}.op\n.end\n"),
    );
    assert!(
        has_key(&out, "lt:model:unresolved:M"),
        "{:?}",
        out.diagnostics
    );
    let nol = load_text(
        "nol",
        &format!("* o\nV1 d 0 1\nM1 d d 0 0 nb W=1u\n{SET}.op\n.end\n"),
    );
    assert!(
        has_key(&nol, "lt:model:bin:default-lw"),
        "{:?}",
        nol.diagnostics
    );
    let lvl1 = load_text(
        "lvl1",
        "* o\nV1 d 0 1\nM1 d d 0 0 n1 W=1u L=1u\n\
         .model n1.1 nmos level=1 lmin=0.1u lmax=10u\n.op\n.end\n",
    );
    assert!(
        has_key(&lvl1, "lt:model:bin:level"),
        "{:?}",
        lvl1.diagnostics
    );
}

#[test]
fn bulk_node_named_like_a_set() {
    // token 4 is the bulk node `nb` (a set's name), token 5 the plain model: no binning
    let d = load_text(
        "bulk",
        &format!(
            "* b\nV1 d 0 1\nM1 d d 0 nb pm W=1u L=0.5u\n.model pm nmos level=54\n{SET}.op\n.end\n"
        ),
    );
    assert!(!d.has_errors(), "{:?}", d.diagnostics);
    assert_eq!(models(&d), ["pm"]);
}
