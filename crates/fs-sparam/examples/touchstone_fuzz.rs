//! Fuzzing of the Touchstone reader and writer (`fs_sparam::fuzz`): random networks must read back
//! bit for bit, broken files must give a valid network or an error, never a panic. The digest
//! covers all results and must be the same on every platform.
//!
//!   cargo run --release -p fs-sparam --example touchstone_fuzz [cases] [first_seed]

fn main() {
    let arg = |k: usize, default: u64| {
        std::env::args()
            .nth(k)
            .and_then(|s| s.parse().ok())
            .unwrap_or(default)
    };
    let (cases, first) = (arg(1, 20_000), arg(2, 0));
    let t = std::time::Instant::now();
    let (mut digest, mut accepted, mut refused) = (0xcbf2_9ce4_8422_2325u64, 0, 0);
    for seed in first..first + cases {
        let o = fs_sparam::fuzz::case(seed);
        digest = (digest ^ o.digest).wrapping_mul(0x100_0000_01b3);
        accepted += o.accepted;
        refused += o.refused;
    }
    println!(
        "touchstone_fuzz: {cases} networks (seeds {first}..{}) read back, {accepted} broken files \
         accepted, {refused} refused, 0 panics, {:.1} s\ndigest {digest:016x}",
        first + cases,
        t.elapsed().as_secs_f64()
    );
}
