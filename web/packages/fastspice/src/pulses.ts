// The standard immunity test-pulse library of the engine (`fastspice pulses`, IEC 61000-4-2 ESD,
// 61000-4-4 EFT/burst, 61000-4-5 surge) through the same wasm module that simulates: the
// catalogue as JSON and the `.lib` text of one pulse level, byte for byte what the native CLI
// writes. A page passes the text as a `files` entry of a run (`.lib esd_contact_l2.lib`).

import { type CoreInput, type CoreOutput, runCore } from "./core.js";
import { memoryLimits } from "./threads.js";

export interface PulseLevel {
  level: number;
  /** The set voltage in kV. */
  kv: number;
  /** The subcircuit name, also the file stem (`esd_contact_l2` -> `esd_contact_l2.lib`). */
  subckt: string;
}

export interface PulseEntry {
  name: string;
  standard: string;
  summary: string;
  /** The calibration load the standard specifies the waveform on. */
  load: string;
  /** True when the standard defines no waveform for this case (ESD air discharge). */
  approximation: boolean;
  pins: ["p", "n"];
  levels: PulseLevel[];
}

export interface PulseCatalog {
  format: "fastspice-pulses-1";
  pulses: PulseEntry[];
  not_implemented: string[];
}

/** Unknown pulse or level (`exitCode` 2, as `fastspice pulses`). */
export class PulseError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "PulseError";
  }
}

/** Command-line arguments: the catalogue (`level` absent) or one `.lib` text on stdout. */
export function pulsesArgs(name?: string, level?: number): string[] {
  if (name == null) return ["pulses", "list", "--json"];
  return ["pulses", "write", name, "--level", String(level ?? 1), "-o", "-"];
}

/** The engine input of a `fastspice pulses` call (shared by the in-thread and worker paths). */
export function pulsesInput(module: WebAssembly.Module, argv: string[]): CoreInput {
  const input: CoreInput = { deckName: "pulses.net", netlist: "", argv };
  const memory = memoryLimits(module);
  if (memory) {
    input.memory = memory;
    input.threads = 1;
  }
  return input;
}

/** stdout of a finished `fastspice pulses` call, or its error. */
export function pulsesOutput(out: CoreOutput): string {
  if (out.trap) throw new PulseError(`fastspice pulses trapped: ${out.trap}`, out.exitCode);
  if (out.exitCode !== 0) throw new PulseError(out.stderr.trim() || `fastspice pulses exited ${out.exitCode}`, out.exitCode);
  return out.stdout;
}

/** The catalogue, in the current thread (a page uses `Fastspice.pulses`). */
export async function pulseCatalogInThread(module: WebAssembly.Module): Promise<PulseCatalog> {
  return JSON.parse(pulsesOutput(await runCore(module, pulsesInput(module, pulsesArgs())))) as PulseCatalog;
}

/** The `.lib` text of pulse `name` at `level`, in the current thread (a page uses `Fastspice.pulseLib`). */
export async function pulseLibInThread(module: WebAssembly.Module, name: string, level: number): Promise<string> {
  return pulsesOutput(await runCore(module, pulsesInput(module, pulsesArgs(name, level))));
}
