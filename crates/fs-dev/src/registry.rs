//! All device kinds. Order matters only for `handles` overlaps (first match wins).

use fs_ir::InstKind;

use crate::api::DeviceKind;
use crate::behavioral::Behavioral;
use crate::linear::{Capacitor, Controlled, Inductor, Mutual};
use crate::source::Source;

static KINDS: &[&dyn DeviceKind] = &[
    &crate::hot::Hot,
    &crate::resistor::Resistor,
    &Capacitor,
    &Inductor,
    &Mutual,
    &Source(InstKind::Vsource),
    &Source(InstKind::Isource),
    &Controlled(InstKind::Vcvs),
    &Controlled(InstKind::Vccs),
    &Controlled(InstKind::Cccs),
    &Controlled(InstKind::Ccvs),
    &Behavioral(InstKind::BehavioralV),
    &Behavioral(InstKind::BehavioralI),
    &Behavioral(InstKind::BehavioralR),
    &crate::diode::Diode,
    &crate::switch::LtSwitch,
    &crate::mos1::Mos1,
    &crate::vdmos::Vdmos,
    &crate::ota::LtOta,
    &crate::ltasf::Varistor,
    &crate::ltasf::SampleHold,
    &crate::ltasf::Modulator,
    &crate::ltasf::Dac5,
    &crate::ltadev::LtADevice,
    &crate::chargecap::ChargeCap,
    &crate::fluxind::FluxInductor,
    &crate::crser::CapRser,
    &crate::idealdiode::IdealDiode,
    &crate::ctlswitch::PSwitch,
    &crate::ctlswitch::PCSwitch,
    &crate::ctlswitch::LtCSwitch,
    &crate::laplace::Laplace,
    &crate::tline::TLine,
    &crate::rlgc::LossyLine,
    &crate::snp::SnpElement,
    &crate::ibis::IbisKind,
    &crate::ltmachine::LtMachine,
    &crate::sxdig::SxDigital,
    &crate::bjt::BjtKind,
    &crate::jfet::JfetKind,
    &crate::igbt::IgbtKind,
    &crate::mos23::MOS2,
    &crate::mos23::MOS3,
    &crate::bsim3::Bsim3,
    &crate::bsim4::Bsim4,
    &crate::va::VaKind,
    &crate::sxlogic::SxLogic,
];

pub fn registry() -> &'static [&'static dyn DeviceKind] {
    KINDS
}
