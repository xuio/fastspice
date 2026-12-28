//! Fuzzing of the IBIS reader, the extraction and the checks (`fs_ibis::fuzz`): files of random
//! circuits must be read and replayed, broken ones must give a report or an error, never a panic.
//! The digest covers all results and must be the same on every platform.
//!
//!   cargo run --release -p fs-ibis --example ibis_fuzz [cases] [first_seed]

fn main() {
    let arg = |k: usize, default: u64| {
        std::env::args()
            .nth(k)
            .and_then(|s| s.parse().ok())
            .unwrap_or(default)
    };
    let (cases, first) = (arg(1, 2_000), arg(2, 0));
    let t = std::time::Instant::now();
    let mut digest = 0xcbf2_9ce4_8422_2325u64;
    let (mut accepted, mut refused, mut parts) = (0, 0, 0);
    for seed in first..first + cases {
        let o = fs_ibis::fuzz::case(seed);
        digest = (digest ^ o.digest).wrapping_mul(0x100_0000_01b3);
        accepted += o.accepted;
        refused += o.refused;
        parts += o.parts;
    }
    println!(
        "ibis_fuzz: {cases} circuits (seeds {first}..{}) replayed, {accepted} broken files read \
         ({parts} with a usable model), {refused} refused, 0 panics, {:.1} s\ndigest {digest:016x}",
        first + cases,
        t.elapsed().as_secs_f64()
    );
}
