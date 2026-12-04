// Auto-run at page open: the playground plots the shown example without a click on Run.
// DOM-free (node:test imports it). Rule: once the engine is ready (and a share link applied), the
// page runs the deck once through the normal Run path when the editor holds an UNMODIFIED
// example (the default one or one chosen by a link) that is quick: not in the "Long simulations"
// group and not flagged `slow` (labels carry a duration when a run takes more than a few
// seconds). A restored or edited deck, a shared deck that is not an example, an opened file, an
// embed (it has its own autorun) and `?nowarm` (browser checks run no simulation) never
// auto-run. When the page auto-runs it skips the warm-up run (warmup.ts): the real run warms up
// the engine the same way.

/** Group of the examples that run for many seconds (never auto-run). */
export const LONG_GROUP = "Long simulations";

/** The example fields the decision reads. */
export interface AutoRunCandidate {
  id: string;
  group: string;
  text: string;
  /** Takes a few seconds: shown, but not run at page open. */
  slow?: boolean;
}

/** A quick example: may run at page open. */
export function quickExample(ex: AutoRunCandidate): boolean {
  return ex.group !== LONG_GROUP && !ex.slow;
}

export interface PageState {
  /** Value of the example dropdown ("custom" for the user's own deck). */
  selected: string;
  /** Editor text. */
  netlist: string;
  /** Embedded view (?embed): its own autorun runs the deck. */
  embed: boolean;
  /** `?nowarm`: no simulation at page open at all. */
  nowarm: boolean;
  /** A run was already started (a Run click while the engine loaded). */
  ran: boolean;
}

/** What the page does once the engine is ready: run the deck, start the warm-up, or nothing. */
export function startupAction(examples: readonly AutoRunCandidate[], s: PageState): "run" | "warmup" | "none" {
  if (s.nowarm || s.ran) return "none"; // a started run warms up the engine itself
  if (s.embed) return "warmup"; // as before: the embed autorun runs the deck
  const ex = examples.find((e) => e.id === s.selected);
  return ex && ex.text === s.netlist && quickExample(ex) ? "run" : "warmup";
}
