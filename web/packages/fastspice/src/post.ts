// Result post-processing that runs where the engine ran (the worker, or the caller's thread for
// `runInThread`): rebuild a streamed run's .raw and parse it, so the page receives finished
// typed arrays (transferred, no copy) instead of parsing on its main thread.

import type { CoreOutput } from "./core.js";
import type { FsrsReader } from "./fsrs.js";
import { parseRaw, RawParseError, type RawPlot } from "./raw.js";

export function stem(name: string): string {
  const base = name.replace(/\\/g, "/");
  const dot = base.lastIndexOf(".");
  return dot > base.lastIndexOf("/") ? base.slice(0, dot) : base;
}

/** The parsed .raw of a run: its plots, or why it could not be read. */
export interface ParsedRaw {
  plots: RawPlot[];
  /** Set when the run's .raw could not be read (RawParseError message). */
  rawError?: string;
}

/**
 * A streamed run writes no .raw: rebuild it from a complete stream (byte-identical to a run
 * without streaming) into `out.files`. A failed or truncated stream gives no .raw, as a failed
 * run without streaming.
 */
export function rebuildRaw(deckName: string, out: CoreOutput, stream: FsrsReader | undefined): void {
  const name = `${stem(deckName)}.raw`;
  if (stream && out.files[name] === undefined && stream.ended) {
    const raw = stream.rawBytes();
    if (raw) out.files[name] = raw;
  }
}

/**
 * Parses the run's .raw. A successful run's file must be complete; a failed run's (exit code
 * != 0) may end early: its complete points are kept and the plot is marked `truncated`.
 * Malformed data never throws here: it comes back as `rawError`.
 */
export function parseOutput(deckName: string, out: CoreOutput): ParsedRaw {
  const raw = out.files[`${stem(deckName)}.raw`];
  if (!raw || raw.length === 0) return { plots: [] };
  try {
    return { plots: parseRaw(raw, { partial: out.exitCode !== 0 }).plots };
  } catch (e) {
    if (e instanceof RawParseError) return { plots: [], rawError: e.message };
    throw e;
  }
}

/** The buffers of every file and plot array, each once: the worker transfers them. */
export function transferables(out: CoreOutput, parsed: ParsedRaw): ArrayBuffer[] {
  const s = new Set<ArrayBuffer>();
  for (const b of Object.values(out.files)) s.add(b.buffer as ArrayBuffer);
  for (const p of parsed.plots) {
    s.add(p.x.buffer as ArrayBuffer);
    for (const c of p.columns) s.add(c.buffer as ArrayBuffer);
    for (const c of p.imag ?? []) s.add(c.buffer as ArrayBuffer);
  }
  return [...s];
}
