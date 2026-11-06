//! FSSPEC-2 constants: COOL (S1/S3 calm test) and early-LTE (S3).

/// COOL window (accepted points after a Newton failure without iteration-1 acceptance).
pub const COOL_POINTS: u64 = 16;
/// ELTE threshold: abort at iteration 2 when the estimate at x1 is below this fraction of h.
/// ITER-RESEARCH used 0.5 (the accept ratio); the estimate at x1 is biased low (the converged
/// estimate is larger in 25-100 % of the would-be aborts on some generated circuits, 2-4 % on
/// two large benchmark decks), so FSSPEC-2 aborts only clear rejections.
pub const ELTE_RATIO: f64 = 0.25;
/// ELTE self-check: an abort is false when the retry's converged estimate exceeds this many
/// times the aborting estimate; S3 is then off for `COOL_POINTS` accepted points.
pub const ELTE_FALSE_FACTOR: f64 = 2.0;
