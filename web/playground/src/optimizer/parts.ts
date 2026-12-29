// Nominal µH or µF, maximum DCR or listed ESR in mΩ, and example
// single-unit prices in US cents. Source links are displayed beside each part.
export interface Part {
  mpn: string;
  value: number;
  resistance: number;
  cents: number;
  source: string;
}
function part(mpn: string, value: number, resistance: number, cents: number, id: number): Part {
  const vendor = mpn.startsWith("SRR") ? "bourns-inc" : "panasonic-industry";
  return {
    mpn,
    value,
    resistance,
    cents,
    source: `https://www.digikey.com/en/products/detail/${vendor}/${mpn}/${id}`,
  };
}
export const inductors = [
  part("SRR1260-330M", 33, 60, 105, 1969960),
  part("SRR1260-470M", 47, 86, 105, 2127419),
  part("SRR1260-680M", 68, 110, 105, 1969964),
];
export const capacitors = [
  part("16SVP22M", 22, 90, 141, 4204794),
  part("16SVPF180M", 180, 22, 155, 4204274),
  part("16SVPF270M", 270, 22, 177, 4204275),
];
export interface Pair {
  l: Part;
  c: Part;
  cents: number;
}
export const dollars = (cents: number) => "$" + (cents / 100).toFixed(2);
export function combinations(l: string, c: string, prices: Record<string, number> = {}): Pair[] {
  const select = (list: Part[], key: string) => list.filter((p) => key === "all" || p.mpn === key);
  const price = (p: Part) => prices[p.mpn] ?? p.cents;
  return select(inductors, l).flatMap((a) =>
    select(capacitors, c).map((b) => ({ l: a, c: b, cents: price(a) + price(b) })),
  );
}

export interface BuckSettings {
  load: number;
  switchResistance: number;
  capacitance: number;
  esr: number;
  fixed: boolean;
  parts?: Pair[];
}
export const standardBuck = { load: 5, switchResistance: 80, capacitance: 22, esr: 20, fixed: false };
export function buckModel(cfg: BuckSettings) {
  const { load, switchResistance, capacitance, esr, parts, fixed } = cfg;
  if (parts && !parts.length) throw Error("Select an inductor and capacitor.");
  // Give larger output capacitors extra settling time before measuring the last 40 cycles.
  const end = parts || capacitance > 22 ? 8 : 3;

  const interval = `FROM ${end - 0.2}m TO ${end}m`;
  const template = `* Synchronous buck switch node
V1 sw 0 PULSE(0 12 0 2n 2n {{x}}n 5u)
Rswitch sw a ${switchResistance}m
L1 a out {{y}}u Rser=${parts ? "{{dcr}}" : fixed ? "40" : "{{y}}"}m
C1 out 0 ${parts ? "{{cap}}" : capacitance}u Rser=${parts ? "{{esr}}" : esr}m
Rload out 0 ${load}
.tran 0 ${end}.01m 0 50n
.meas TRAN vavg AVG V(out) ${interval}
.meas TRAN ripple PP V(out) ${interval}
.meas TRAN pin AVG (-V(sw)*I(V1)) ${interval}
.meas TRAN pout AVG (V(out)*V(out)/${load}) ${interval}
.options measdgt=12
.end
`;
  return { template, endMs: end, ...(parts && { parts, size: parts.length * pulseCount }) };
}
export const pulseCount = 10;
