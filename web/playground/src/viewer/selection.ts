// trace selection without DOM or chart imports (unit-tested in selection.test.ts).
//
// - TraceColors: a trace keeps its colour while other traces come and go. The colour belongs
//   to the trace identity (signal name + .step run), not to its position in the series list;
//   new identities take palette slots round-robin in the order they first appear. One map per
//   document (the Scope resets it when the variable list changes), shared by every view and
//   pane, so V(out) #3 has the same colour on the main chart, in Bode and in a pane.
// - planSeries: the in-place edit that turns a chart's series list into another one (uPlot
//   delSeries / addSeries), so a selection change never destroys and re-creates the chart.

/** Identity of a trace: signal (raw name or expression) + 0-based run (null = unstepped). */
export const traceKey = (name: string, run: number | null): string => `${name}\u0001${run ?? -1}`;

export class TraceColors {
  private slots = new Map<string, number>();
  private next = 0;

  /** Palette slot of a trace identity: fixed once assigned (until reset). */
  slot(name: string, run: number | null): number {
    const k = traceKey(name, run);
    let s = this.slots.get(k);
    if (s === undefined) {
      s = this.next++;
      this.slots.set(k, s);
    }
    return s;
  }

  /** Colour of a trace identity from `palette` (the theme's colours, read per draw). */
  color(palette: readonly string[], name: string, run: number | null): string {
    return palette[this.slot(name, run) % palette.length];
  }

  /** A new document: every identity gets a fresh slot again. */
  reset(): void {
    this.slots.clear();
    this.next = 0;
  }

  get size(): number {
    return this.slots.size;
  }
}

/** In-place edit from one series key list to another (keys = traceKey or labels, unique). */
export interface SeriesPlan {
  /** Indices into the OLD list to delete, highest first (so earlier indices stay valid). */
  del: number[];
  /** Indices into the NEW list to insert, lowest first (each after the deletions). */
  add: number[];
}

/**
 * The deletions and insertions that turn `from` into `to`, or null when that is not possible
 * in place (a duplicate key, or kept series in another order: the caller rebuilds). Kept
 * series keep their uPlot objects, so their show state, width and legend row survive.
 */
export function planSeries(from: readonly string[], to: readonly string[]): SeriesPlan | null {
  if (new Set(from).size !== from.length || new Set(to).size !== to.length) return null;
  const want = new Set(to);
  const have = new Set(from);
  const del: number[] = [];
  for (let i = from.length - 1; i >= 0; i--) if (!want.has(from[i])) del.push(i);
  const kept = from.filter((k) => want.has(k));
  const keptNew = to.filter((k) => have.has(k));
  if (kept.some((k, i) => k !== keptNew[i])) return null;
  const add: number[] = [];
  to.forEach((k, i) => {
    if (!have.has(k)) add.push(i);
  });
  return { del, add };
}

/** Apply a plan to a plain list (the reference semantics of the chart edit; used by tests). */
export function applyPlan<T>(from: readonly T[], to: readonly T[], plan: SeriesPlan): T[] {
  const out = [...from];
  for (const i of plan.del) out.splice(i, 1);
  for (const i of plan.add) out.splice(i, 0, to[i]);
  return out;
}

/**
 * Coalesces calls to one run per animation frame (rapid toggles: one redraw). `flush` runs a
 * pending call at once (e.g. before something reads the chart).
 */
export function frameCoalescer(run: () => void, raf: (cb: () => void) => number = (cb) => requestAnimationFrame(cb), caf: (id: number) => void = (id) => cancelAnimationFrame(id)) {
  let id: number | null = null;
  const fire = () => {
    id = null;
    run();
  };
  return {
    schedule(): void {
      if (id === null) id = raf(fire);
    },
    flush(): void {
      if (id === null) return;
      caf(id);
      fire();
    },
    get pending(): boolean {
      return id !== null;
    },
    cancel(): void {
      if (id !== null) caf(id);
      id = null;
    },
  };
}
