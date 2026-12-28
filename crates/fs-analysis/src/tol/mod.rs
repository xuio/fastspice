//! The arithmetic of a tolerance study, without files, threads or simulations: which
//! values a board has ([`dist`]), what a run tells about each part ([`budget`]), how sure a yield
//! is ([`interval`]) and where to look for the worst case ([`worst`]).
//!
//! Everything works on independent [`dist::Quantity`]s: a part with its own tolerance is one, a
//! matched group is one shared quantity plus one per part. Error budget and worst case therefore
//! respect the matching without a rule of their own.
//!
//! Nothing here fits a model to random runs or takes corners from them: the budget is a fixed
//! formula from three runs per quantity, the search starts at corners of its own.

pub mod budget;
pub mod dist;
pub mod interval;
pub mod worst;

#[cfg(test)]
mod tests;
