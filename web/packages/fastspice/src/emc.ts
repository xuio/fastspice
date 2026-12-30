// An EMC test plan of the engine (`fastspice emc`) in the wasm module: which tests a board passes
// and by how much. The plan is plain data with the names of a plan file (user guide 5.12); the
// engine reads it as JSON. A web worker or Node calls `emcInThread`, a page `Fastspice.emc`.

import { type CoreInput, type CoreOutput, runCore, WORKDIR } from "./core.js";
import { memoryLimits } from "./threads.js";

/** A number, or one with a unit prefix as in a deck (`"10u"`). */
export type EmcNumber = number | string;

export interface EmcPort {
  /** Nodes of the deck. */
  wires: string[];
  /** Default `"0"`. */
  return?: string;
  /** The parts at the port that are not on the board; `[]` when there are none. */
  outside?: string[];
  /** Default `"supply"`. */
  kind?: "supply" | "signal" | "telecom";
  /** Mains frequency of an AC supply port, Hz. */
  mains?: EmcNumber;
  cable?: Record<string, unknown>;
}

/** What must hold: at least one limit. */
export interface EmcPass {
  /** `"V(out)"`, `"I(R1)"`, or an expression of them. */
  signal: string;
  min?: EmcNumber;
  max?: EmcNumber;
  outside_for?: EmcNumber;
  after?: EmcNumber;
  shift?: EmcNumber;
  peak?: EmcNumber;
  energy?: EmcNumber;
}

export interface EmcTest {
  /** Default: the name of the test. */
  type?: string;
  /** Names of ports, or `"*"` (default). */
  ports?: string | string[];
  levels?: EmcNumber[];
  /** The numbered level of the standard, instead of `levels`. */
  level?: number;
  needed?: EmcNumber;
  /** `"lowest"`: also search the lowest failing level. */
  find?: "lowest";
  polarity?: "+" | "-" | "both";
  phases?: EmcNumber[];
  pass?: string[];
  tail?: EmcNumber;
  /** The keys of its kind. */
  [key: string]: unknown;
}

export interface EmcPlan {
  /** The deck, one of `files`. */
  deck: string;
  /** Product standards whose tests are added for the ports, e.g. `"61000-6-1"`. */
  preset?: string | string[];
  /** Kinds of tests of a preset that are not wanted. */
  leave_out?: string[];
  settle?: EmcNumber;
  max_step?: EmcNumber;
  max_steps?: number;
  board?: { plane?: "direct" | { C: EmcNumber }; strays?: Record<string, EmcNumber> };
  port: Record<string, EmcPort>;
  pass?: Record<string, EmcPass>;
  test?: Record<string, EmcTest>;
  /** `add`, `remove`, or a part with its new value or model. */
  variant?: Record<string, Record<string, unknown>>;
  condition?: Record<string, EmcNumber[]>;
}

export type EmcWord = "PASS" | "FAIL" | "ESTIMATE" | "INCOMPLETE" | "NOT RUN";

/** A criterion of an immunity test, or a reading of an emission test or estimate. */
export interface EmcRow {
  criterion: string;
  word: EmcWord;
  reason: string;
  passes_to: number | null;
  fails_from: number | null;
  /** False: a good level lies above a failing one. */
  monotonic: boolean;
  what: string;
  reading: number | null;
  limit: number | null;
  unit: string;
  margin_db: number | null;
  margin_side: "=" | ">=" | "<=";
  /** The case that decides: [what, value]. */
  at: [string, string][];
  run: number | null;
}

export interface EmcTestReport {
  test: string;
  type: string;
  port: string;
  variant: string | null;
  group: "emission" | "immunity" | null;
  verdict: "circuit" | "coupling" | "estimate" | null;
  standard: string;
  word: EmcWord;
  reason: string;
  unit: string;
  needed: number | null;
  rows: EmcRow[];
  /** The row that decides. */
  worst: number | null;
  /** Peak current (A) and energy (J) of the parts of the board at the port. */
  stress: { part: string; peak: number; energy: number | null; run: number }[];
  notes: string[];
  runs: number[];
}

export interface EmcReport {
  format: "fastspice-emc-1";
  version: string;
  plan: string;
  deck: string;
  /** Of the board as it is, without the variants; `"NONE"`: no test has a verdict. */
  word: "PASS" | "FAIL" | "INCOMPLETE" | "NONE";
  /** The board fails, or gives no result, without a disturbance: nothing else ran. */
  broken: string | null;
  counts: { pass: number; fail: number; estimate: number; incomplete: number; not_run: number };
  tests: EmcTestReport[];
  /** What a preset asks for and the plan does not do; with one that `counts` it cannot pass. */
  left_out: {
    preset: string;
    /** Empty: every test at this place. */
    type: string;
    place: string;
    what: string;
    criterion: "A" | "B" | "C" | null;
    when: string;
    reason: string;
    counts: boolean;
  }[];
  not_covered: string[];
  notices: string[];
}

export interface EmcOptions {
  /** The deck and what it includes, by path. */
  files: Record<string, string | Uint8Array>;
  /** Only these tests, by name or type. */
  only?: string[];
  /** Only the tests at this port. */
  port?: string;
  /** Also give the report as a page of its own, with the curves of the worst cases. */
  html?: boolean;
}

export interface EmcResult {
  report: EmcReport;
  /** The page, with `html`. */
  html?: string;
  /** The journal: one JSON object per line, the header first. `emcDeck` needs it. */
  journal: string;
}

/** A plan that is wrong, a deck that cannot be used; `exitCode` as `fastspice emc`. */
export class EmcError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "EmcError";
  }
}

const PLAN = "emc_plan.json";
const JOURNAL = "emc_plan.runs.jsonl";
const PAGE = "emc_plan.html";

function input(module: WebAssembly.Module, plan: EmcPlan, o: EmcOptions, args: string[], journal?: string): CoreInput {
  const files: Record<string, string | Uint8Array> = { ...o.files, [PLAN]: JSON.stringify(plan) };
  if (journal !== undefined) files[JOURNAL] = journal;
  const argv = ["emc", `${WORKDIR}/${PLAN}`, "--no-ltspice-lib"];
  if (o.only?.length) argv.push("--only", o.only.join(","));
  if (o.port !== undefined) argv.push("--port", o.port);
  const i: CoreInput = { deckName: "emc.net", netlist: "", files, argv: [...argv, ...args] };
  const memory = memoryLimits(module);
  if (memory) {
    i.memory = memory;
    i.threads = 1;
  }
  return i;
}

/** The engine input of a plan (shared by `emcInThread` and `Fastspice.emc`). */
export function emcInput(module: WebAssembly.Module, plan: EmcPlan, o: EmcOptions): CoreInput {
  return input(module, plan, o, o.html ? ["--json", "--html", `${WORKDIR}/${PAGE}`] : ["--json"]);
}

function check(out: CoreOutput, good: number[]): void {
  if (out.trap) throw new EmcError(`fastspice emc trapped: ${out.trap}`, out.exitCode);
  if (!good.includes(out.exitCode)) {
    throw new EmcError(out.stderr.trim() || `fastspice emc exited ${out.exitCode}`, out.exitCode);
  }
}

const text = (b: Uint8Array | undefined): string | undefined => b && new TextDecoder().decode(b);

/** The result of a finished plan, or its error. A board that fails is a result. */
export function emcResult(out: CoreOutput): EmcResult {
  // passed, fails without a disturbance, a test failed, something is incomplete
  check(out, [0, 1, 7, 8]);
  const r: EmcResult = { report: JSON.parse(out.stdout) as EmcReport, journal: text(out.files[JOURNAL]) ?? "" };
  const page = text(out.files[PAGE]);
  if (page !== undefined) r.html = page;
  return r;
}

/** The engine input for run `run` of a plan as a deck. */
export function emcDeckInput(module: WebAssembly.Module, plan: EmcPlan, run: number, o: EmcOptions, journal: string): CoreInput {
  return input(module, plan, o, ["--deck", String(run)], journal);
}

/** The deck of `emcDeckInput`. */
export function emcDeckText(out: CoreOutput): string {
  check(out, [0]);
  const made = Object.keys(out.files).find((f) => /(^|\/)emc_plan\.run\d+\.cir$/.test(f));
  if (made === undefined) throw new EmcError("fastspice emc wrote no deck", 70);
  return text(out.files[made]) as string;
}

/**
 * Does the runs of `plan` in the current thread, one after the other. Blocks it while they run
 * (call it inside a worker in a browser; a page uses `Fastspice.emc`).
 */
export async function emcInThread(module: WebAssembly.Module, plan: EmcPlan, opts: EmcOptions): Promise<EmcResult> {
  return emcResult(await runCore(module, emcInput(module, plan, opts)));
}

/**
 * Run number `run` of `plan` as a deck with the test network in it, to run it alone and look at
 * its waveforms (`Fastspice.run` with the same `files`). `opts` and `journal`: those of the result.
 */
export async function emcDeckInThread(
  module: WebAssembly.Module,
  plan: EmcPlan,
  run: number,
  opts: EmcOptions,
  journal: string,
): Promise<string> {
  return emcDeckText(await runCore(module, emcDeckInput(module, plan, run, opts, journal)));
}
