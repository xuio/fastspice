// The eye of a data link (`fastspice link`) and the test of a memory interface (`fastspice ddr`) in
// the wasm module. A plan is plain data with the names of a plan file (user guide 5.14 and 5.13); the
// engine reads it as JSON. A web worker or Node calls `linkInThread`, a page `Fastspice.link`.

import { type CoreInput, type CoreOutput, runCore, WORKDIR } from "./core.js";
import { memoryLimits } from "./threads.js";

/** A number, or one with a unit prefix as in a deck (`"12p"`). */
export type PlanNumber = number | string;
/** A number, or `"trained"`: the engine finds it. */
export type Trained = PlanNumber;
export type EyeWord = "PASS" | "FAIL" | "INCOMPLETE";

export interface LinkPlan {
  /** The link with its terminations, one of `files`. */
  deck?: string;
  /** An S-parameter file of `files` in place of `deck` and `line`; `through`: `"1,3 > 2,4"`, from ports to ports. */
  channel?: { file: string; through: string[]; z?: PlanNumber };
  /** Bits per second and line. */
  rate: PlanNumber;
  /** The lines that are judged. */
  line?: Record<string, { source: string; inverse?: string; at: string }>;
  /** Lines that only disturb. */
  neighbour?: Record<string, { source: string; inverse?: string }>;
  /** V; `edge` in s, `jitter` in s rms. */
  transmitter: { high: PlanNumber; low?: PlanNumber; edge?: PlanNumber; taps?: PlanNumber[]; jitter?: PlanNumber };
  /** `sample` in UI, `level` and `dfe` in V, `noise` in V rms, `jitter` in s rms. */
  receiver: {
    sample: Trained;
    level: Trained;
    noise?: PlanNumber;
    jitter?: PlanNumber;
    ctle?: { zero: PlanNumber; poles: [PlanNumber, PlanNumber]; gain?: PlanNumber };
    dfe?: PlanNumber[];
  };
  /** At least one: yours. `height` in V, `width` in s. */
  limit: { errors?: PlanNumber; height?: PlanNumber; width?: PlanNumber };
  /** Everything at each of the values. */
  condition?: Record<string, PlanNumber[]>;
}

/** One line at one condition. Without a result it has only the first four. */
export interface LinkEye {
  line: string;
  condition: string;
  result: EyeWord;
  why: string[];
  height?: number;
  height_error?: number;
  width?: number;
  width_error?: number;
  /** From, to. */
  error_ratio?: [number, number] | null;
  /** How far the level may move down and up. */
  level_room?: [number, number] | null;
  sample_ui?: number;
  level?: number;
  middle?: number;
  bit_itself?: number;
  own_other_bits?: number;
  neighbours?: Record<string, number>;
  rest_rms?: number;
  rest_most?: number;
  not_linear?: number;
  time_step?: number;
  bits?: number;
}

export interface LinkReport {
  format: "fastspice-link-1";
  deck: string;
  result: EyeWord;
  headline: string;
  notices: string[];
  bit_rate: number;
  ui: number;
  eyes: LinkEye[];
  warnings: string[];
  what_this_means: string[];
}

export interface DdrWay {
  source: string;
  at: string;
}
export interface DdrStrobe extends DdrWay {
  inverse?: string;
}
export interface DdrDirection {
  /** Parameters of the deck that set the direction. */
  values?: Record<string, PlanNumber>;
  /** The strobe leaves so many UI after the data. */
  launch?: PlanNumber;
  /** UI after the strobe. */
  sample: Trained;
  /** V. */
  level: Trained;
  estimate?: { at: string; delay_per_volt: PlanNumber };
}

export interface DdrPlan {
  /** The interface with its supply network, one of `files`. */
  deck: string;
  /** Bits per second and line. */
  rate: PlanNumber;
  /** Time before the first bit, s. */
  settle: PlanNumber;
  /** Judged bits per pattern. */
  bits?: number;
  /** Of the sources: edge time in UI, voltage of a 1. */
  edge?: number;
  high?: PlanNumber;
  max_step?: PlanNumber;
  max_steps?: number;
  /** The supply nodes at the chips. `voltage`: a number or an expression of the deck, `"{vddq}"`. */
  supply: Record<string, { voltage: PlanNumber; power: string[]; ground?: string[]; max_noise?: PlanNumber }>;
  strobe: Record<string, { write?: DdrStrobe; read?: DdrStrobe }>;
  line: Record<string, { strobe?: string; write?: DdrWay; read?: DdrWay }>;
  test: { write?: DdrDirection; read?: DdrDirection };
  /** At least one: yours. `mask` in UI and V, `setup`, `hold` and `width` in s, `height` and `valid` in V. */
  limit: {
    mask?: { width: PlanNumber; height: PlanNumber };
    setup?: PlanNumber;
    hold?: PlanNumber;
    height?: PlanNumber;
    width?: PlanNumber;
    valid?: PlanNumber;
  };
  pattern?: {
    use?: ("prbs" | "together" | "single" | "bursts" | "blocks")[];
    bursts?: PlanNumber[] | { from: number; to: number };
  };
  /** Also estimate how often a bit is wrong. `noise` in V rms, `jitter` in s rms. */
  errors?: { ratio: PlanNumber; noise: PlanNumber; jitter: PlanNumber; bits?: number };
  /** Everything at each of the values. */
  condition?: Record<string, PlanNumber[]>;
}

/** A quantity of a line in its worst case, with the supply of the deck and with an ideal one. */
export interface DdrWorst {
  name: string;
  unit: string;
  limit: number | null;
  real: number;
  error: number;
  ideal: number | null;
  supply_costs: number | null;
  run: number;
  case: string;
}

export interface DdrLine {
  test: "write" | "read";
  line: string;
  result: EyeWord;
  why: string[];
  worst: DdrWorst[];
  /** Reference level (V) and sampling time (UI): lowest and highest over the conditions. */
  level: [number, number] | null;
  sample_ui: [number, number] | null;
}

export interface DdrSupply {
  test: "write" | "read";
  supply: string;
  at: string;
  result: EyeWord | "no limit";
  why: string[];
  limit: number | null;
  noise: number | null;
  lowest: number | null;
  highest: number | null;
  mean: number | null;
  mean_ideal: number | null;
  run: number | null;
}

type BurstWorst = { line: string; real: number; ideal: number | null; supply_costs: number | null; run: number } | null;
export interface DdrBurst {
  test: "write" | "read";
  pattern: string;
  bits_on: number;
  frequency: number;
  noise: number | null;
  at?: string;
  run?: number;
  height: BurstWorst;
  setup: BurstWorst;
  hold: BurstWorst;
}

/** With `errors` in the plan: one line at one condition. */
export interface DdrErrors {
  test: "write" | "read";
  line: string;
  condition: string;
  result: EyeWord;
  why: string[];
  bits: number;
  wrong: number;
  /** How far level (V) and sampling time (s) may move. */
  room: { level_up: number; level_down: number; earlier: number; later: number } | null;
  /** The estimate as base-10 logarithms, by the names of the Python package; null: there is none. */
  [estimate: `log10_${string}`]: number | null;
}

export interface DdrReport {
  format: "fastspice-ddr-1";
  deck: string;
  result: EyeWord;
  headline: string;
  bit_rate: number;
  ui: number;
  bits: number;
  patterns: number;
  conditions: number;
  lines: DdrLine[];
  supplies: DdrSupply[];
  bursts: DdrBurst[];
  estimates: { test: string; at: string; delay_per_volt: number; noise: number; edges_move: number }[];
  warnings: string[];
  notes: string[];
  limits_of_the_result: string[];
  /** With `tune`: the run that fails, and how many of the runs were done. */
  tune?: { fail: number | null; done: number; of: number; left_out: string; sorted: boolean };
  errors?: { ratio: number; noise: number; jitter: number; lines: DdrErrors[] };
}

export interface LinkOptions {
  /** The deck and what it includes, or the S-parameter file, by path. */
  files: Record<string, string | Uint8Array>;
  /** Also give the report as a page of its own, with the eyes. */
  html?: boolean;
}

export interface DdrOptions extends LinkOptions {
  only?: "write" | "read";
  /**
   * For a step of tuning: only what decides, ending at the first FAIL. The outcome of the last whole
   * test puts the runs in the order of its margins.
   */
  tune?: boolean | DdrOutcome;
}

interface Outcome {
  /** Every limit is kept; false: one is not; null: a result is incomplete. */
  ok: boolean | null;
  word: EyeWord;
  /** The page, with `html`. */
  html?: string;
}

export interface LinkOutcome extends Outcome {
  eyes: LinkEye[];
  /** The eyes that failed. */
  failed: LinkEye[];
  /** To be read with the result. */
  notices: string[];
  warnings: string[];
  report: LinkReport;
}

export interface DdrOutcome extends Outcome {
  lines: DdrLine[];
  /** The lines that failed. */
  failed: DdrLine[];
  supplies: DdrSupply[];
  bursts: DdrBurst[];
  /** With `errors` in the plan. */
  errors: DdrErrors[];
  /** What the chips and the deck leave out, and its effect. */
  notes: string[];
  /** Every run; empty with `tune`. */
  runs: { run: number; kind: string; status: string; [key: string]: unknown }[];
  report: DdrReport;
  /** One JSON object per run, a header first. `ddrDeck` and `tune` take it. */
  journal: string;
}

/** A plan that is wrong, a deck that cannot be used; `exitCode` as `fastspice link` and `fastspice ddr`. */
export class StudyError extends Error {
  constructor(
    message: string,
    readonly exitCode: number,
  ) {
    super(message);
    this.name = "StudyError";
  }
}

type Command = "link" | "ddr";
const page = (c: Command) => `${c}_plan.html`;
const JOURNAL = "ddr_plan.runs.jsonl";

function input(module: WebAssembly.Module, c: Command, plan: LinkPlan | DdrPlan, o: DdrOptions, more: string[], journal?: string): CoreInput {
  const files: Record<string, string | Uint8Array> = { ...o.files, [`${c}_plan.json`]: JSON.stringify(plan) };
  if (journal) files[JOURNAL] = journal;
  const argv = [c, `${WORKDIR}/${c}_plan.json`, "--no-ltspice-lib", ...more];
  if (o.only !== undefined) argv.push("--only", o.only);
  const i: CoreInput = { deckName: `${c}_plan.net`, netlist: "", files, argv };
  const memory = memoryLimits(module);
  if (memory) {
    i.memory = memory;
    i.threads = 1;
  }
  return i;
}

const reported = (c: Command, o: LinkOptions) => (o.html ? ["--json", "--html", `${WORKDIR}/${page(c)}`] : ["--json"]);
const earlier = (o: DdrOptions) => (typeof o.tune === "object" ? o.tune.journal : undefined);

/** The engine inputs (shared by the calls `...InThread` and those of `Fastspice`). */
export const linkInput = (module: WebAssembly.Module, plan: LinkPlan, o: LinkOptions): CoreInput =>
  input(module, "link", plan, o, reported("link", o));
export const linkDeckInput = (module: WebAssembly.Module, plan: LinkPlan, run: number, o: LinkOptions): CoreInput =>
  input(module, "link", plan, o, ["--deck", String(run)]);
export const linkRunsInput = (module: WebAssembly.Module, plan: LinkPlan, o: LinkOptions): CoreInput =>
  input(module, "link", plan, o, ["--list"]);
export const ddrInput = (module: WebAssembly.Module, plan: DdrPlan, o: DdrOptions): CoreInput =>
  input(module, "ddr", plan, o, [...reported("ddr", o), ...(o.tune ? ["--tune"] : [])], earlier(o));
export const ddrDeckInput = (module: WebAssembly.Module, plan: DdrPlan, run: number, o: DdrOptions, journal?: string): CoreInput =>
  input(module, "ddr", plan, o, ["--deck", String(run)], journal);

function check(c: Command, out: CoreOutput, good: number[]): void {
  if (out.trap) throw new StudyError(`fastspice ${c} trapped: ${out.trap}`, out.exitCode);
  if (!good.includes(out.exitCode)) throw new StudyError(out.stderr.trim() || `fastspice ${c} exited ${out.exitCode}`, out.exitCode);
}

const text = (b: Uint8Array | undefined): string | undefined => b && new TextDecoder().decode(b);

/** What both results have. An eye that fails is a result (exit code 7), one that is incomplete too (8). */
function outcome<R extends { result: EyeWord }>(c: Command, out: CoreOutput): Outcome & { report: R } {
  check(c, out, [0, 7, 8]);
  const report = JSON.parse(out.stdout) as R;
  const word = report.result;
  const r: Outcome & { report: R } = { ok: word === "INCOMPLETE" ? null : word === "PASS", word, report };
  const html = text(out.files[page(c)]);
  if (html !== undefined) r.html = html;
  return r;
}

export function linkOutcome(out: CoreOutput): LinkOutcome {
  const r = outcome<LinkReport>("link", out);
  const { eyes, notices, warnings } = r.report;
  return { ...r, eyes, failed: eyes.filter((e) => e.result === "FAIL"), notices, warnings };
}

export function ddrOutcome(out: CoreOutput, o: DdrOptions): DdrOutcome {
  const r = outcome<DdrReport>("ddr", out);
  const { lines, supplies, bursts, notes, errors } = r.report;
  // a step of tuning writes no journal: the one of the last whole test stays the order of the next step
  const journal = (o.tune ? earlier(o) : text(out.files[JOURNAL])) ?? "";
  const runs = o.tune ? [] : journal.split("\n").slice(1).filter(Boolean).map((l) => JSON.parse(l) as DdrOutcome["runs"][number]);
  return { ...r, lines, failed: lines.filter((l) => l.result === "FAIL"), supplies, bursts, errors: errors?.lines ?? [], notes, runs, journal };
}

/** The deck that `--deck` wrote. */
export function eyeDeckText(c: Command, out: CoreOutput): string {
  check(c, out, [0]);
  const made = Object.keys(out.files).find((f) => /(^|\/)(link|ddr)_plan\.run\d+\.cir$/.test(f));
  if (made === undefined) throw new StudyError(`fastspice ${c} wrote no deck`, 70);
  return text(out.files[made]) as string;
}

/** The runs of `--list` in words, by their number. */
export function linkRunsText(out: CoreOutput): string[] {
  check("link", out, [0]);
  return [...out.stdout.matchAll(/^run \d+: (.*)$/gm)].map((m) => m[1]);
}

/**
 * How open the eye of a data link is in the worst case, and how often a bit is decided wrong. Like all
 * calls `...InThread` it blocks the current thread until it is done (a page uses `Fastspice.link`).
 */
export async function linkInThread(module: WebAssembly.Module, plan: LinkPlan, opts: LinkOptions): Promise<LinkOutcome> {
  return linkOutcome(await runCore(module, linkInput(module, plan, opts)));
}

/** The runs of a link plan in words; nothing is simulated. */
export async function linkRunsInThread(module: WebAssembly.Module, plan: LinkPlan, opts: LinkOptions): Promise<string[]> {
  return linkRunsText(await runCore(module, linkRunsInput(module, plan, opts)));
}

/** Run number `run` of a link plan as a deck, to run it alone with the same `files`. */
export async function linkDeckInThread(module: WebAssembly.Module, plan: LinkPlan, run: number, opts: LinkOptions): Promise<string> {
  return eyeDeckText("link", await runCore(module, linkDeckInput(module, plan, run, opts)));
}

/** The eye of every data line of a memory interface, and what its supply network takes from it. */
export async function ddrInThread(module: WebAssembly.Module, plan: DdrPlan, opts: DdrOptions): Promise<DdrOutcome> {
  return ddrOutcome(await runCore(module, ddrInput(module, plan, opts)), opts);
}

/**
 * Run number `run` of a memory plan as a deck with its pattern in it. `journal`: that of the result;
 * without it the runs that this one is trained on are simulated again.
 */
export async function ddrDeckInThread(module: WebAssembly.Module, plan: DdrPlan, run: number, opts: DdrOptions, journal?: string): Promise<string> {
  return eyeDeckText("ddr", await runCore(module, ddrDeckInput(module, plan, run, opts, journal)));
}
