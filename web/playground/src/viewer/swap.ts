// no blank plot panel while a run streams. A view re-render during a run (new rows,
// the next .step run starting) may have nothing to show yet (e.g. the FFT range not reached);
// the previous render then stays up, marked "updating", until a render with a chart replaces it.

export interface SwapInput {
  /** A simulation is streaming rows (scope.live). */
  live: boolean;
  /** The re-render came from new data (not from a user action such as a view or setting change). */
  dataUpdate: boolean;
  /** The previous render of the same view shows a chart. */
  oldHasChart: boolean;
  /** The new render shows a chart. */
  newHasChart: boolean;
}

/** True: discard the new render and keep the previous one. */
export function keepPrevious(s: SwapInput): boolean {
  return s.live && s.dataUpdate && s.oldHasChart && !s.newHasChart;
}

/**
 * The EMC table update after an accepted render, from the calls the old view's cleanup and the
 * new render made. The cleanup logically comes first (renderView runs it after the new render,
 * so its null must not win): the last value, except that while a run streams "no table" (null)
 * never clears the previous table. undefined: leave the tab as it is.
 */
export function emcUpdate<T>(cleanupCalls: readonly (T | null)[], renderCalls: readonly (T | null)[], live: boolean): T | null | undefined {
  const calls = [...cleanupCalls, ...renderCalls];
  if (calls.length === 0) return undefined;
  const last = calls[calls.length - 1];
  return live && last === null ? undefined : last;
}

/** The panel shows an older result than the running simulation's ("updating" badge, dimmed). */
export function isStale(running: boolean, viewShown: boolean, viewFresh: boolean, plotLive: boolean): boolean {
  return running && (viewShown ? !viewFresh : !plotLive);
}
