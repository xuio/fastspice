// view an existing .raw (fastspice, LTspice, ngspice in LTspice format) without
// simulating. The parsed file becomes a run result without log or .meas, so the plot, viewer
// views, cursors and exports work on it unchanged.
import { parseRaw, type RunResult } from "fastspice";

/** Larger files are refused: parsing keeps every column in memory (plus the file bytes). */
export const RAW_OPEN_LIMIT = 512 * 1024 * 1024;

export function isRawName(name: string): boolean {
  return /\.raw$/i.test(name);
}

/** The run result that shows `bytes` (a .raw file named `name`); throws on a malformed file. */
export function rawResult(name: string, bytes: Uint8Array): RunResult {
  if (bytes.length > RAW_OPEN_LIMIT) throw new Error(`${name} is ${(bytes.length / 1048576).toFixed(0)} MiB; the limit for viewing is ${RAW_OPEN_LIMIT / 1048576} MiB`);
  const { plots } = parseRaw(bytes);
  return {
    exitCode: 0,
    log: "",
    stdout: `opened ${name}: ${plots.map((p) => `${p.plotname || "plot"} (${p.points} points, ${p.variables.length} variables)`).join("; ")}`,
    stderr: "",
    meas: {},
    measAll: {},
    raw: bytes,
    waveform: plots[0] ?? null,
    plots,
    files: { [name]: bytes },
    elapsedMs: 0,
  };
}
