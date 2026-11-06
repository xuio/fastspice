// .step run selection state, without DOM or chart imports (unit-tested in runstate.test.ts).

export interface StepState {
  /** 0-based runs the user hid. */
  hidden: Set<number>;
  /** 0-based run drawn bold (others dimmed), or null. */
  highlight: number | null;
  /** Which simulation the state belongs to (the deck text); a different one resets it. */
  key?: string | null;
  /** Runs of this simulation seen so far (runs arrive one by one while a run streams). */
  seen?: number;
  /** Runs that appear later start hidden (after "Only #N", a run list or None). */
  newHidden?: boolean;
}

/**
 * Bring the run state to a (new) plot of simulation `key` with `count` runs. The
 * state belongs to the simulation, not to one RawPlot object: a live run makes a new plot
 * every redraw, the final .raw another one, a re-run of the same deck a third; all keep the
 * user's selection. Runs never seen before follow `newHidden`. Another deck (key) resets it.
 * Returns true when the state was reset.
 */
export function updateRuns(st: StepState, key: string | null, count: number): boolean {
  let reset = false;
  if (st.key !== key) {
    st.key = key;
    st.hidden.clear();
    st.highlight = null;
    st.seen = 0;
    st.newHidden = false;
    reset = true;
  }
  const seen = st.seen ?? 0;
  for (let i = seen; i < count; i++) {
    if (st.newHidden) st.hidden.add(i);
    else st.hidden.delete(i);
  }
  st.seen = Math.max(seen, count);
  if (st.highlight != null && st.highlight >= count) st.highlight = null;
  return reset;
}

/** Runs of 0..n-1 that are shown. */
export function shownRuns(st: StepState, n: number): number[] {
  const out: number[] = [];
  for (let i = 0; i < n; i++) if (!st.hidden.has(i)) out.push(i);
  return out;
}

/**
 * Columns (0-based runs) of a per-run table such as the .meas results: the shown runs, or all
 * of them when the picker hides every run (an empty table helps nobody).
 */
export function measColumns(runs: number, hidden: ReadonlySet<number>): number[] {
  const all = Array.from({ length: runs }, (_, i) => i);
  if (runs < 2) return all;
  const shown = all.filter((i) => !hidden.has(i));
  return shown.length > 0 ? shown : all;
}

/**
 * Legend row of series i (>= 1). uPlot leaves out the x row when the legend is not live or the
 * chart is in mode 2 (XY, Nyquist, the FFT receiver chart): the rows then start at series 1.
 */
export function legendRow(seriesCount: number, rowCount: number, i: number): number {
  return i - (seriesCount - rowCount);
}


/** Spectrogram bands per run at most: more shown runs get a notice. */
export const RUN_BAND_CAP = 4;

/**
 * The runs a per-run view (spectrogram, spectrum at cursor) draws, one band each, never mixed:
 * the only run of a plain plot, else every run the run picker shows that one of `names` belongs
 * to (`inRun(name, run)`: at.ts runShown, a `name@N` trace only to run N), the first `cap` of
 * them; `more` = shown runs left out.
 */
export function bandRuns(nRuns: number, hidden: ReadonlySet<number>, names: readonly string[], inRun: (t: string, si: number) => boolean, cap = RUN_BAND_CAP): { runs: number[]; more: number } {
  if (nRuns <= 1) return { runs: nRuns === 1 ? [0] : [], more: 0 };
  const all: number[] = [];
  for (let si = 0; si < nRuns; si++) if (!hidden.has(si) && names.some((t) => inRun(t, si))) all.push(si);
  const n = Math.max(1, Math.floor(cap));
  return { runs: all.slice(0, n), more: Math.max(0, all.length - n) };
}

// .step runs as tabs ("All" + one tab per run). The run picker's hidden set
// stays the one source of truth; a tab is a view of it, never separate state.

/** A run tab: "all" (every run, or the custom selection of the All menu) or a 0-based run. */
export type RunTab = "all" | number;

/** The tab a selection shows as active: the run when exactly one of several is shown, else All. */
export function activeRunTab(hidden: ReadonlySet<number>, n: number): RunTab {
  if (n < 2) return "all";
  let one = -1;
  for (let i = 0; i < n; i++) {
    if (hidden.has(i)) continue;
    if (one >= 0) return "all";
    one = i;
  }
  return one >= 0 ? one : "all";
}

/** What the All tab returns to: the multi-run selection that was on before a run tab was picked. */
export interface RunTabMemo {
  multi?: number[] | null;
}

/**
 * Pick a tab. A run tab shows only that run (runs arriving later stay hidden, as "Only #N" does)
 * and remembers the selection it replaced; All brings that selection back, or every run when
 * there is none (or All is already active: a second click shows everything).
 */
export function selectRunTab(st: StepState, n: number, tab: RunTab, memo: RunTabMemo): void {
  const cur = activeRunTab(st.hidden, n);
  if (tab === "all") {
    const back = cur !== "all" ? memo.multi : null;
    st.hidden.clear();
    if (back && back.length > 0 && back.length < n) for (const i of back) if (i >= 0 && i < n) st.hidden.add(i);
    st.newHidden = st.hidden.size > 0;
    memo.multi = null;
    return;
  }
  if (!Number.isInteger(tab) || tab < 0 || tab >= n) return;
  if (cur === "all") memo.multi = [...st.hidden].sort((a, b) => a - b);
  for (let i = 0; i < n; i++) if (i === tab) st.hidden.delete(i);
  else st.hidden.add(i);
  st.newHidden = true;
}

/**
 * Keyboard move in a tab list of `count` tabs (All first): ArrowLeft/Right wrap, Home/End jump.
 * Returns the new tab position, or null for other keys.
 */
export function tabKeyMove(key: string, cur: number, count: number): number | null {
  if (count < 1) return null;
  if (key === "ArrowRight" || key === "ArrowDown") return (cur + 1) % count;
  if (key === "ArrowLeft" || key === "ArrowUp") return (cur - 1 + count) % count;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  return null;
}

/** Tab position (0 = All) of a tab, and back. */
export const tabPos = (t: RunTab): number => (t === "all" ? 0 : t + 1);
export const tabAt = (pos: number): RunTab => (pos <= 0 ? "all" : pos - 1);

/** Runs above this many get one run dropdown instead of a tab each (the strip stays one line). */
export const RUN_TABS_MAX = 12;

/** A short stable hash of a simulation key (the deck text), to remember its run tab across reloads. */
export function runKeyHash(key: string | null | undefined): string {
  let h = 0x811c9dc5;
  const s = key ?? "";
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return `${s.length.toString(36)}-${h.toString(36)}`;
}
