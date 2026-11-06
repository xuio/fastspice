// the edge ringing analysis of one run off the page's thread (edge.ts analyseRun).
import { analyseRun, type EdgeOpts } from "./edge";

export interface EdgeJob {
  id: number;
  x: Float64Array;
  trig: Float64Array;
  ys: Float64Array[];
  opts: EdgeOpts;
}

const scope = self as unknown as { onmessage: ((e: MessageEvent<EdgeJob>) => void) | null; postMessage(m: unknown): void };

scope.onmessage = (e) => {
  const { id, x, trig, ys, opts } = e.data;
  try {
    scope.postMessage({ id, res: analyseRun(x, trig, ys, opts) });
  } catch (err) {
    scope.postMessage({ id, error: err instanceof Error ? err.message : String(err) });
  }
};
