// Example decks, bundled at build time: small public test decks of the repository (Basics) and
// the self-contained decks in web/playground/examples/ (headers describe each circuit).
import acMeas from "../examples/ac_rlc.net?raw";
import acStep from "../../../tests/decks/ac/ac_step.net?raw";
import buck from "../../../tests/decks/analytic/buck_sync.net?raw";
import rcStep from "../../../tests/decks/analytic/rc_step.net?raw";
import lcOsc from "../../../tests/decks/guards/lc_osc.net?raw";
import rlcStep from "../../../tests/decks/analytic/rlc_step.net?raw";
import rectDiode from "../../../tests/decks/analytic/rect_diode.net?raw";
import bandgapTemp from "../examples/bandgap_temp.net?raw";
import bjtCurves from "../examples/bjt_curves.net?raw";
import bjtOpampNoise from "../examples/bjt_opamp_noise.net?raw";
import ceAmpThd from "../examples/ce_amp_thd.net?raw";
import cmosRing from "../examples/cmos_ring.net?raw";
import colpitts from "../examples/colpitts.net?raw";
import flyback from "../examples/flyback_cl.net?raw";
import inverter3ph from "../examples/inverter_3ph.net?raw";
import mcSallenKey from "../examples/mc_sallen_key.net?raw";
import nestedStep from "../examples/nested_step_rlc.net?raw";
import sigmaDelta from "../examples/sigma_delta.net?raw";
import tlClassab from "../examples/tl_classab_bjt.net?raw";
import tlFiltbank from "../examples/tl_filtbank_b3.net?raw";
import tlPll from "../examples/tl_pll_bjt.net?raw";
import amRadio from "../examples/am_radio.net?raw";
import chua from "../examples/chua.net?raw";
import classD from "../examples/class_d.net?raw";
import hodgkinHuxley from "../examples/hodgkin_huxley.net?raw";
import lissajous from "../examples/lissajous.net?raw";
import lorenz from "../examples/lorenz.net?raw";
import teslaCoil from "../examples/tesla_coil.net?raw";
import vanDerPol from "../examples/van_der_pol.net?raw";
import wienBridge from "../examples/wien_bridge.net?raw";
import mainsLinear from "../examples/mains_linear.net?raw";
import motorHbridge from "../examples/motor_hbridge.net?raw";
import qiWireless from "../examples/qi_wireless.net?raw";
import flybackOffline from "../examples/flyback_offline.net?raw";
import flybackSnubber from "../examples/flyback_snubber.net?raw";
import ledBoost from "../examples/led_boost.net?raw";
import distortionPedal from "../examples/distortion_pedal.net?raw";
import crystalPierce from "../examples/crystal_pierce.net?raw";
import timer555 from "../examples/timer555_blinker.net?raw";
import ecgAmp from "../examples/ecg_amp.net?raw";
import hbClipper from "../examples/hb_clipper.net?raw";
import hbAmpIp3 from "../examples/hb_amp_ip3.net?raw";
import hbImmunity from "../examples/hb_immunity.net?raw";
import { LONG_GROUP } from "./autorun";
import type { ViewHint } from "./viewer/xy";

export interface Example {
  id: string;
  /** Dropdown group (optgroup label). */
  group: string;
  label: string;
  file: string;
  text: string;
  /** Traces shown first (names as in the .raw, case-insensitive). */
  show?: string[];
  /** View opened when the example loads (e.g. the XY view with these traces). */
  view?: ViewHint;
  /** Takes a few seconds: not run at page open (autorun.ts; the Long group never is). */
  slow?: boolean;
}

const BASICS = "Basics";
const POWER = "Converters and power";
const ANALOG = "Analog";
const MIXED = "Mixed-signal";
const RF = "RF and EMC: harmonic balance";
const SWEEPS = "Sweeps and Monte Carlo";
const LONG = LONG_GROUP;

/** Practical, widely used circuits, first in the dropdown; the first one is the default example. */
const SHOWCASE = "Showcase";
/** Eye-catching but less everyday decks (chaos, neurons, oscillators), right after Showcase. */
const SCIFUN = "Science and fun";

/** Durations in labels only where a run takes longer than a few seconds; ranges from browser runs on
 *  an M-series laptop (2026-10-30: pll 13 s, classab 43 s, filtbank 18-32 s; the rest < 5 s). */
export const EXAMPLES: Example[] = [
  { id: "crystal", group: SHOWCASE, label: "Crystal oscillator start-up (CMOS Pierce)", file: "crystal_pierce.net", text: crystalPierce, show: ["V(xout)", "I(Lm)"] },
  { id: "adapter", group: SHOWCASE, label: "USB charger EMC test: offline flyback with a 650 V MOSFET model on a CISPR 16 LISN, EMI filter built up in 3 steps, CISPR 32 Class B", file: "flyback_offline.net", text: flybackOffline, show: ["V(lisn_l)", "V(lisn_n)"], view: { mode: "fft", unit: "dBuV", limits: "cispr32b", receiver: true, x: [0.5e-3, 1.5e-3], lisn: ["V(lisn_l)", "V(lisn_n)"] } },
  { id: "snubber", group: SHOWCASE, label: "USB charger EMC tuning: flyback drain snubber (sized from the ring frequency) and gate resistor in 3 steps, EMI vs. losses, CISPR 32 Class B", file: "flyback_snubber.net", text: flybackSnubber, show: ["V(lisn_l)", "V(lisn_n)"], view: { mode: "fft", unit: "dBuV", limits: "cispr32b", receiver: true, x: [0.5e-3, 1.5e-3], lisn: ["V(lisn_l)", "V(lisn_n)"] } },
  { id: "qi", group: SHOWCASE, label: "Wireless phone charger (Qi-style), coil distance stepped", file: "qi_wireless.net", text: qiWireless, show: ["V(out)"] },
  { id: "motor", group: SHOWCASE, label: "H-bridge DC motor drive: PWM, braking, reversal", file: "motor_hbridge.net", text: motorHbridge, show: ["V(rpm)", "I(Lm)"] },
  { id: "ledboost", group: SHOWCASE, label: "LED boost driver, current regulation, PWM dimming", file: "led_boost.net", text: ledBoost, show: ["I(D1)", "V(out)"] },
  { id: "mains", group: SHOWCASE, label: "Mains adapter: transformer, bridge, 5 V regulator", file: "mains_linear.net", text: mainsLinear, show: ["V(raw)", "V(out)", "I(Ls)"] },
  { id: "classd", group: SHOWCASE, label: "Class-D audio amplifier, PWM and LC filter", file: "class_d.net", text: classD, show: ["V(in)", "V(out)"] },
  { id: "am", group: SHOWCASE, label: "AM radio, envelope detector", file: "am_radio.net", text: amRadio, show: ["V(ant)", "V(det)", "V(audio)"] },
  { id: "distortion", group: SHOWCASE, label: "Guitar distortion pedal, diode clipping", file: "distortion_pedal.net", text: distortionPedal, show: ["V(in)", "V(out)"] },
  { id: "timer555", group: SHOWCASE, label: "555 timer LED blinker, R2 stepped", file: "timer555_blinker.net", text: timer555, show: ["V(cap)", "V(out)", "I(D1)"] },
  { id: "ecg", group: SHOWCASE, label: "ECG amplifier, 50 Hz hum rejection", file: "ecg_amp.net", text: ecgAmp, show: ["V(ep)", "V(out)"] },
  { id: "lorenz", group: SCIFUN, label: "Lorenz attractor on an analog computer", file: "lorenz.net", text: lorenz, show: ["V(x)", "V(z)"], view: { mode: "xy", x: "V(x)", y: ["V(z)"] } },
  { id: "chua", group: SCIFUN, label: "Chua's circuit, double-scroll chaos", file: "chua.net", text: chua, show: ["V(c1)", "V(c2)"], view: { mode: "xy", x: "V(c1)", y: ["V(c2)"] } },
  { id: "hh", group: SCIFUN, label: "Hodgkin-Huxley neuron, spike train", file: "hodgkin_huxley.net", text: hodgkinHuxley, show: ["V(vm)"] },
  { id: "vdp", group: SCIFUN, label: "Van der Pol oscillator, limit cycle", file: "van_der_pol.net", text: vanDerPol, show: ["V(v)", "I(L1)"], view: { mode: "xy", x: "V(v)", y: ["I(L1)"] } },
  { id: "tesla", group: SCIFUN, label: "Tesla coil, 1 kV to 30 kV", file: "tesla_coil.net", text: teslaCoil, show: ["V(top)", "I(L1)"] },
  { id: "wien", group: SCIFUN, label: "Wien-bridge oscillator start-up", file: "wien_bridge.net", text: wienBridge, show: ["V(out)"] },
  { id: "lissajous", group: SCIFUN, label: "Lissajous figures, 3:2, phase stepped", file: "lissajous.net", text: lissajous, show: ["V(x)", "V(y)"], view: { mode: "xy", x: "V(x)", y: ["V(y)"] } },
  { id: "rc", group: BASICS, label: "RC low-pass, step response", file: "rc_step.net", text: rcStep, show: ["V(in)", "V(out)"] },
  { id: "rlc", group: BASICS, label: "Series RLC, damped ringing", file: "rlc_step.net", text: rlcStep, show: ["V(in)", "V(b)"] },
  { id: "lc", group: BASICS, label: "LC tank oscillator, 100 cycles", file: "lc_osc.net", text: lcOsc, show: ["V(a)"] },
  { id: "rect", group: BASICS, label: "Diode rectifier", file: "rect_diode.net", text: rectDiode },
  { id: "ac", group: BASICS, label: "AC sweep, RLC low-pass", file: "ac_rlc.net", text: acMeas, show: ["V(out)"] },
  { id: "buck", group: POWER, label: "Synchronous buck converter", file: "buck_sync.net", text: buck, show: ["V(out)", "I(L1)"] },
  { id: "flyback", group: POWER, label: "Flyback 12 V to 5 V, closed loop, load step", file: "flyback_cl.net", text: flyback, show: ["V(out)", "V(comp)"] },
  { id: "inv3", group: POWER, label: "Three-phase PWM inverter, RL motor load", file: "inverter_3ph.net", text: inverter3ph, show: ["I(La)", "I(Lb)", "I(Lc)"] },
  { id: "opnoise", group: ANALOG, label: "Discrete BJT op-amp, noise analysis", file: "bjt_opamp_noise.net", text: bjtOpampNoise, show: ["V(onoise)", "V(inoise)"] },
  { id: "thd", group: ANALOG, label: "Common-emitter amplifier, THD with .four", file: "ce_amp_thd.net", text: ceAmpThd, show: ["V(in)", "V(out)"] },
  { id: "colpitts", group: ANALOG, label: "Colpitts oscillator start-up, 10 MHz", file: "colpitts.net", text: colpitts, show: ["V(out)"] },
  { id: "hbclip", group: RF, label: "Diode clipper with two tones: lines and mixing products", file: "hb_clipper.net", text: hbClipper, show: ["V(out)"] },
  { id: "hbip3", group: RF, label: "RF amplifier: gain and third-order intercept (IP3)", file: "hb_amp_ip3.net", text: hbAmpIp3, show: ["V(out)"] },
  { id: "hbrf", group: RF, label: "RF immunity of a clamped sensor input, 80 MHz, level stepped", file: "hb_immunity.net", text: hbImmunity, show: ["V(pin)"] },
  { id: "ring", group: MIXED, label: "CMOS ring oscillator and 6-bit counter (a few seconds)", file: "cmos_ring.net", text: cmosRing, slow: true, show: ["V(n1)", "V(div4)", "V(div64)"] },
  { id: "sd", group: MIXED, label: "Sigma-delta modulator and ripple counter", file: "sigma_delta.net", text: sigmaDelta, show: ["V(vin)", "V(rec)", "V(integ)"] },
  { id: "acstep", group: SWEEPS, label: "AC sweep with .step", file: "ac_step.net", text: acStep, show: ["V(out)"] },
  { id: "mc", group: SWEEPS, label: "Monte Carlo, Sallen-Key low-pass, 100 runs", file: "mc_sallen_key.net", text: mcSallenKey, show: ["V(out)"] },
  { id: "nested", group: SWEEPS, label: "Nested .step, RLC low-pass, 5 x 3 runs", file: "nested_step_rlc.net", text: nestedStep, show: ["V(out)"] },
  { id: "bandgap", group: SWEEPS, label: "Temperature sweep, bandgap reference", file: "bandgap_temp.net", text: bandgapTemp, show: ["V(ref)"] },
  { id: "curves", group: SWEEPS, label: "Curve tracer, NPN output characteristics", file: "bjt_curves.net", text: bjtCurves, show: ["Ic(Q1)"] },
  { id: "pll", group: LONG, label: "Bipolar PLL lock transient (10-15 s)", file: "tl_pll_bjt.net", text: tlPll, show: ["V(vout)"] },
  { id: "classab", group: LONG, label: "Class-AB amplifier, 6 channels (30-45 s)", file: "tl_classab_bjt.net", text: tlClassab, show: ["V(out1)", "V(vp)"] },
  { id: "filtbank", group: LONG, label: "CMOS filter bank, 384 MOSFETs (20-35 s)", file: "tl_filtbank_b3.net", text: tlFiltbank, show: ["V(envl2)", "V(bpl5)"] },
];
