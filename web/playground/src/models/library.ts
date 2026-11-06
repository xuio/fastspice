// Model library: generic device models written for fastspice's own public decks (MIT-0, like the
// rest of the repository). No vendor or third-party models: the cards are read at build time from
// the decks named here, so the library never drifts from the decks that exercise them.
import acDiode from "../../../../tests/decks/ac/ac_diode.net?raw";
import acIdeal from "../../../../tests/decks/ac/ac_ideal.net?raw";
import acJfet from "../../../../tests/decks/ac/ac_jfet.net?raw";
import buckSync from "../../../../tests/decks/analytic/buck_sync.net?raw";
import rectDiode from "../../../../tests/decks/analytic/rect_diode.net?raw";
import opampNoise from "../../examples/bjt_opamp_noise.net?raw";
import ceAmp from "../../examples/ce_amp_thd.net?raw";
import cmosRing from "../../examples/cmos_ring.net?raw";
import flyback from "../../examples/flyback_cl.net?raw";
import inverter from "../../examples/inverter_3ph.net?raw";
import { extractModel, modelType } from "./extract";

export interface LibraryModel {
  name: string;
  type: string;
  description: string;
  /** Repository path of the deck the card comes from. */
  source: string;
  card: string;
}

const T = "tests/decks/";
const E = "web/playground/examples/";
const ENTRIES: [deck: string, path: string, name: string, description: string][] = [
  [rectDiode, `${T}analytic/rect_diode.net`, "DX", "Diode, plain junction (Is, N only)"],
  [acDiode, `${T}ac/ac_diode.net`, "DX", "Small-signal diode with junction capacitance and transit time"],
  [acDiode, `${T}ac/ac_diode.net`, "DY", "Diode with series resistance and 10 V reverse breakdown (zener-like)"],
  [acIdeal, `${T}ac/ac_ideal.net`, "DI", "LTspice ideal diode (Ron, Roff, Vfwd)"],
  [flyback, `${E}flyback_cl.net`, "DSW", "Power rectifier diode (10 nA Is, 20 mΩ Rs, 100 pF)"],
  [inverter, `${E}inverter_3ph.net`, "DF", "Freewheeling diode (5 mΩ Rs, 200 pF)"],
  [ceAmp, `${E}ce_amp_thd.net`, "QN", "Small-signal NPN with capacitances (Bf 180)"],
  [opampNoise, `${E}bjt_opamp_noise.net`, "QN", "Small-signal NPN with flicker noise (Kf, Af)"],
  [opampNoise, `${E}bjt_opamp_noise.net`, "QP", "Small-signal PNP with flicker noise (Kf, Af)"],
  [acJfet, `${T}ac/ac_jfet.net`, "JN", "N-channel JFET with capacitances"],
  [acJfet, `${T}ac/ac_jfet.net`, "JP", "P-channel JFET with capacitances"],
  [cmosRing, `${E}cmos_ring.net`, "NM", "NMOS level 1, 10 nm oxide, with overlap and junction capacitances"],
  [cmosRing, `${E}cmos_ring.net`, "PM", "PMOS level 1, companion of NM"],
  [buckSync, `${T}analytic/buck_sync.net`, "SWH", "Voltage-controlled switch, on above 2.5 V (10 mΩ / 100 MΩ)"],
  [flyback, `${E}flyback_cl.net`, "SWM", "Voltage-controlled switch, on above 0 V (50 mΩ / 1 MΩ)"],
];

/** The library; entries whose card is missing in their deck are left out (and logged). */
export const MODELS: LibraryModel[] = ENTRIES.flatMap(([deck, source, name, description]) => {
  const card = extractModel(deck, name);
  if (!card) {
    console.warn(`model library: .model ${name} not found in ${source}`);
    return [];
  }
  return [{ name, type: modelType(card), description, source, card }];
});
