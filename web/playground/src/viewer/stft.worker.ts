// The spectrogram's frames off the page's thread (one trace per
// job): fft.ts stftAnalyze (frames, local floor, emphasis, numerical floor, validity, markers).
import { stftAnalyze, type StftAnalyzeOpts, type StftPlan } from "./fft";

export interface StftJob {
  id: number;
  x: Float64Array;
  y: Float64Array;
  plan: StftPlan;
  opts: StftAnalyzeOpts;
}

const scope = self as unknown as { onmessage: ((e: MessageEvent<StftJob>) => void) | null; postMessage(m: unknown, transfer: Transferable[]): void };

scope.onmessage = (e) => {
  const { id, x, y, plan, opts } = e.data;
  try {
    const r = stftAnalyze(x, y, plan, opts);
    const t: Transferable[] = [r.mag.buffer, r.floor.buffer, r.fres.buffer, r.centres.buffer, r.anchors.buffer, r.marks.frame.buffer, r.marks.bin.buffer, r.marks.level.buffer, r.marks.above.buffer, r.marks.width.buffer];
    if (r.disp) t.push(r.disp.buffer);
    if (r.nf) t.push(r.nf.buffer);
    scope.postMessage({ id, r }, t);
  } catch (err) {
    scope.postMessage({ id, error: err instanceof Error ? err.message : String(err) }, []);
  }
};
