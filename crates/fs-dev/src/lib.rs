//! Device kinds. The core implements [`api::PlanCx`] and drives [`api::Group`]s.
//!
//! [`api`] is the v0 core/device contract. Changes to existing items are interface changes;
//! additions are free.
// `!(a >= b)` forms are deliberate: the spec text fixes NaN behaviour.
#![allow(clippy::neg_cmp_op_on_partial_ord)]

pub mod api;
pub mod behavioral;
pub mod bjt;
pub mod bsim3;
pub mod bsim4;
mod bsmall;
mod bstate;
pub mod chargecap;
pub mod crser;
pub mod ctlswitch;
pub mod devlanes; // Lane trait + group driver for BJT/JFET/MOS2/3
pub mod diode;
pub mod fluxind;
pub mod hot;
pub mod ibis;
pub mod idealdiode;
pub mod igbt;
pub mod jfet;
pub mod lanes;
pub mod laplace;
pub mod linear;
pub mod ltadev;
pub mod ltasf;
pub mod ltmachine;
pub mod memory;
pub mod modelwarn;
pub mod mos1;
pub mod mos23;
pub mod mosprobe;
pub mod nport;
pub mod ota;
pub mod params;
pub mod poles;
pub mod range;
pub mod registry;
pub mod resistor;
pub mod rlgc;
pub mod smodel;
pub mod snp;
pub mod snptran;
pub mod source;
pub mod switch;
pub mod sxdig;
pub mod sxlogic;
pub mod testkit;
mod timetable;
pub mod tline;
pub mod va; // Verilog-A modules (fs-va)
pub mod vdmos;

pub use api::{DeviceKind, Group};
pub use registry::registry;

#[cfg(test)]
mod devtest;
#[cfg(test)]
mod tests;
