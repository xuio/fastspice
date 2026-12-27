export type Design = { index: number; ohms: number; nf: number };
export type Point = Design & { volts: number; error: number; pass: boolean };
export const columns = 40;
export const rows = 25;

// Alternate rows so an early stop samples both small and large capacitors.
export function grid(): Design[] {
  return Array.from({ length: columns * rows }, (_, i) => {
    const x = i % columns;
    const y = Math.floor(i / columns) * 13 % rows;
    return { index: y * columns + x, ohms: 200 + 50 * x, nf: 20 + 10 * y };
  });
}

export function deck(d: Design): string {
  return `* FastSpice | RC timing network
V1 in 0 PULSE(0 1 1u 1n 1n 1m 2m)
R1 in out ${d.ohms}
C1 out 0 ${d.nf}n
.tran 0 301u 0 1u
.meas TRAN vout FIND V(out) AT 101u
.end
`;
}

export function score(d: Design, volts: number, target: number, tolerance: number): Point {
  if (!Number.isFinite(volts)) throw new Error("Missing voltage measurement");
  const error = Math.abs(volts - target);
  return { ...d, volts, error, pass: error <= tolerance };
}

export function better(a: Point, b?: Point): boolean {
  return !b || a.error < b.error || (a.error === b.error && a.index < b.index);
}

export async function sweep<T>(items: T[], workers: number, signal: AbortSignal,
  run: (item: T) => Promise<void>): Promise<void> {
  let next = 0;
  async function lane() {
    while (!signal.aborted && next < items.length) await run(items[next++]);
  }
  await Promise.all(Array.from({ length: workers }, lane));
}
