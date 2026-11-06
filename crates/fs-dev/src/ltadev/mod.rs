//! LTspice A-devices.
//!
//! - [`logic`]: pure logic and the inertial output machine (shared by every tier);
//! - [`config`]: parameter resolution, pin roles, refusals with `lt:adev:*` keys;
//! - [`group`]: the [`crate::api::Group`]: output stages as stamps, implicit evaluation in
//!   Newton, commit at S5, breakpoints at `t_e`, guards.
//!
//! The scalar code is the spec for T0 and T1 alike (declared shared): the kernel is a
//! few loads, a mask compare and a select per instance, already in SoA form.

pub mod config;
pub mod group;
pub mod logic;

use fs_ir::{Circuit, InstId, InstKind};

use crate::api::{Decline, DeviceKind, Group, PlanCx};
pub use config::{OPTIONS, Switches};
pub use group::ADevGroup;
use logic::Placement;

/// The `LtADevice` kind.
pub struct LtADevice;

impl DeviceKind for LtADevice {
    fn key(&self) -> &'static str {
        "lt:adev"
    }

    fn handles(&self, ir: &Circuit, inst: InstId) -> bool {
        ir.instances[inst as usize].kind == InstKind::LtADevice
    }

    fn plan(
        &self,
        insts: &[InstId],
        cx: &mut dyn PlanCx,
    ) -> Result<Option<Box<dyn Group>>, Decline> {
        let sw = Switches::from_options(&cx.circuit().options);
        let mut cfgs = Vec::with_capacity(insts.len());
        for &i in insts {
            let ir = cx.circuit();
            cfgs.push(config::resolve(
                i,
                &ir.instances[i as usize],
                sw,
                &ir.exprs,
            )?);
        }
        // one group holds every A-device (default group key), so the scan sees every clock source
        config::eaclk_sources(&cfgs, &cx.circuit().instances)?;
        config::clock_set_breaks(&mut cfgs)?;
        let placement = if sw.lt_events {
            Placement::LtEvents
        } else {
            Placement::Exact
        };
        Ok(Some(Box::new(ADevGroup::plan(
            cfgs, placement, sw.chainbr, cx,
        ))))
    }
}
