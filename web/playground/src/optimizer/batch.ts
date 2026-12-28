import type { Fastspice } from "fastspice";
import { evaluate, netlist, sizes, type Design, type Spec } from "./studies.ts";

// Each submitted deck covers part of one row. Keep worker memory and the
// longest delay between progress reports independent of the total grid size.
export function stepGroups(s: Spec, items: Design[]) {
  if (s.slug !== "rc-timing") throw Error("Only the RC grid supports stepped batches");
  const width = sizes.get(s.size)![0];
  const groups: Design[][] = [];
  for (let row = 0; row < items.length; row += width)
    for (let i = 0; i < width; i += 80) groups.push(items.slice(row + i, row + Math.min(width, i + 80)));
  return groups;
}
export async function stepRow(engine: Pick<Fastspice, "run">, s: Spec, row: Design[], signal: AbortSignal) {
  const capacity = row[0].y;
  if (row.some((d) => d.y !== capacity)) throw Error("Mixed capacitance values in a sweep row");
  const deck = s.template
    .replace("{{x}}", "{rgrid}")
    .replace("{{y}}", String(capacity))
    .replace(".tran ", ".step param rgrid list " + row.map((d) => d.x).join(" ") + "\n.tran ");
  const r = await engine.run(deck, { args: ["--no-raw"], signal, threads: 1 });
  if (r.exitCode !== 0) throw Error(r.stderr.slice(-280) || "RC sweep failed");
  const values = r.measAll.vout;
  if (values?.length !== row.length) throw Error("Incomplete RC sweep row");
  return row.map((d, i) => evaluate(s, d, { vout: values[i] ?? NaN }));
}

export async function measure(engine: Pick<Fastspice, "run">, s: Spec, d: Design, signal: AbortSignal) {
  const r = await engine.run(netlist(s, d), { args: ["--no-raw"], signal, threads: 1 });
  if (r.exitCode !== 0) throw Error(r.stderr.slice(-280) || "Measurement failed");
  return evaluate(s, d, r.meas);
}
export function sameResult(a: ReturnType<typeof evaluate>, b: ReturnType<typeof evaluate>) {
  return a.pass === b.pass && Math.abs(a.value - b.value) <= 1e-10 * Math.max(1, Math.abs(a.value));
}
