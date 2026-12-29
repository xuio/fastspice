import { buckModel, standardBuck, pulseCount, type Pair } from "./parts.ts";
// All dimensions refer to the displayed units. Each point is one SPICE simulation.
export type Axis = [name: string, unit: string, min: number, max: number];
export type Goal = "target" | "min" | "max";
export interface Study {
  slug: string;
  name: string;
  title: string;
  description: string;
  note: string;
  x: Axis;
  y: Axis;
  trace: string;
  template: string;
  metric: string;
  unit: string;
  goal: Goal;
  target: number;
  tolerance: number;
  limits: [string, "min" | "max", number][];
  size?: number;
  parts?: Pair[];
  endMs?: number;
}
const rc = `* RC timing network
V1 in 0 PULSE(0 1 1u 1n 1n 1m 2m)
R1 in out {{x}}
C1 out 0 {{y}}n
.tran 0 301u 0 1u
.meas TRAN vout FIND V(out) AT 101u
.options measdgt=12
.end
`;
const timing = {
  x: ["Resistance", "Ω", 200, 2150],
  y: ["Capacitance", "nF", 20, 260],
  trace: "V(out)",
  metric: "vout",
  unit: "V",
  goal: "target",
  target: 0.632,
  tolerance: 0.01,
  limits: [],
  template: rc,
} satisfies Partial<Study>;
export const studies: Study[] = [
  {
    ...timing,
    slug: "rc-timing",
    name: "RC timing",
    title: "RC timing optimizer",
    description: "Find a resistor and capacitor that reach your target voltage 100 µs after a 1 V step.",
    note: "The step begins at 1 µs. A 1 kΩ resistor and 100 nF capacitor give a time constant of 100 µs. Different pairs can give the same response.",
  },
  {
    slug: "low-pass-filter",
    name: "RLC low-pass",
    title: "Low-pass filter optimizer",
    description: "Suppress a 10 kHz interferer while preserving 1 kHz gain and limiting resonance.",
    note: "Sweep series resistance and shunt capacitance with a 22 mH inductor and 10 kΩ load. Gains are linear voltage ratios. The peak is sampled from 100 Hz to 100 kHz.",
    x: ["Resistance", "Ω", 100, 490],
    y: ["Capacitance", "nF", 160, 880],
    trace: "V(out)",
    metric: "stopband",
    unit: "V/V",
    goal: "min",
    target: 0,
    tolerance: 0.08,
    limits: [
      ["passband", "min", 0.9],
      ["peak", "max", 1.05],
      ["stopband", "max", 0.08],
    ],
    template: `* Loaded LC low pass
V1 in 0 AC 1
R1 in a {{x}}
L1 a out 22m Rser=0
C1 out 0 {{y}}n
Rload out 0 10k
.ac dec 40 100 100k
.meas AC passband FIND mag(V(out)) AT 1k
.meas AC stopband FIND mag(V(out)) AT 10k
.meas AC peak MAX mag(V(out))
.options measdgt=12
.end
`,
  },
  {
    slug: "buck-converter",
    name: "Buck converter",
    title: "Buck converter optimizer",
    description:
      "Find the most efficient 12 V to 5 V design. Sweep pulse width and inductance, then tighten the ripple limit.",
    note: "A 200 kHz pulse drives the output filter and load. The range model uses an illustrative winding resistance or a fixed 40 mΩ. Catalog mode uses nominal L and C, maximum winding resistance and listed capacitor ESR. Efficiency covers resistive losses only. Check saturation, startup, ripple ratings and thermal limits separately.",
    x: ["Pulse width", "ns", 2100, 2180],
    y: ["Inductance", "µH", 22, 90],
    trace: "V(out)",
    metric: "efficiency",
    unit: "%",
    goal: "max",
    target: 0,
    tolerance: 0,
    size: 100,
    limits: [
      ["vavg", "min", 4.95],
      ["vavg", "max", 5.05],
      ["ripple", "max", 0.012],
    ],
    ...buckModel(standardBuck),
  },
  {
    ...timing,
    slug: "monte-carlo",
    name: "Monte Carlo",
    title: "Monte Carlo tolerance analysis",
    description:
      "Simulate up to 10,000 RC circuits. See how component tolerances affect yield before building one.",
    note: "Sample resistance and capacitance independently from uniform distributions over the ranges below. The seed reproduces the draws. Each cell represents a trial in sequence. Yield is the fraction of valid measurements inside the voltage limits.",
    x: ["Resistance", "Ω", 990, 1010],
    y: ["Capacitance", "nF", 90, 110],
  },
  {
    slug: "amplifier",
    name: "Amplifier",
    title: "Amplifier gain and distortion",
    description: "Maximize fundamental gain while limiting third-harmonic distortion in a soft-clipping amplifier.",
    note: "Sweep drive amplitude and small-signal gain of a behavioral tanh stage with a 3 V limit. Fourier projections over two 1 kHz periods measure the fundamental and third harmonic. H3 is not total harmonic distortion.",
    x: ["Input peak", "mV", 20, 200],
    y: ["Gain", "V/V", 4, 40],
    trace: "V(out)",
    metric: "gain",
    unit: "V/V",
    goal: "max",
    target: 0,
    tolerance: 0,
    limits: [["h3", "max", 1]],
    template: `* Soft clipping stage
V1 in 0 SINE(0 {{x}}m 1k)
B1 out 0 V=3*tanh(V(in)*{{y}}/3)
Vref ref 0 SINE(0 1 1k)
Vh3 h3 0 SINE(0 1 3k)
Rload out 0 10k
.tran 0 2m 0 2u
.meas TRAN fundamental AVG (V(out)*V(ref)) FROM 0 TO 2m
.meas TRAN third AVG (V(out)*V(h3)) FROM 0 TO 2m
.options measdgt=12
.end
`,
  },
  {
    slug: "led-driver",
    name: "LED driver",
    title: "LED current optimizer",
    description:
      "Keep LED current near 10 mA across a 4.5–5.5 V supply sweep with a two-transistor current limiter.",
    note: "The feedback transistor senses the emitter resistor voltage and diverts base current. The objective is the worst absolute current error at either extreme of the measured current range. Check component ratings and temperature separately.",
    x: ["Base resistor", "kΩ", 1, 20],
    y: ["Sense resistor", "Ω", 45, 85],
    trace: "I(Vsense)",
    metric: "error",
    unit: "mA",
    goal: "min",
    target: 0,
    tolerance: 0,
    limits: [["error", "max", 0.5]],
    template: `* LED current limiter
V1 vin 0 5
Vsense vin led 0
D1 led c RED
R1 vin b {{x}}k
Q1 c b s N
Q2 b s 0 N
Rs s 0 {{y}}
.model N NPN(Is=1e-14 Bf=150)
.model RED D(Is=1e-18 N=2 Rs=5)
.dc V1 4.5 5.5 0.05
.meas DC low MIN I(Vsense)
.meas DC high MAX I(Vsense)
.options measdgt=12
.end
`,
  },
  {
    slug: "audio-crossover",
    name: "Audio crossover",
    title: "Audio crossover optimizer",
    description: "Balance the woofer and tweeter outputs of a first-order passive crossover at 2 kHz.",
    note: "The woofer and tweeter are modeled as 8 Ω resistors. Minimize the larger deviation from the −3 dB amplitude at 2 kHz. The preview shows the woofer. Open the deck to inspect both branches.",
    x: ["Inductance", "µH", 300, 1100],
    y: ["Capacitance", "µF", 5, 15],
    trace: "V(woofer)",
    metric: "error",
    unit: "V/V",
    goal: "min",
    target: 0,
    tolerance: 0,
    limits: [["error", "max", 0.03]],
    template: `* First-order two-way crossover
V1 in 0 AC 1
L1 in woofer {{x}}u Rser=0
Rw woofer 0 8
C1 in tweeter {{y}}u
Rt tweeter 0 8
.ac dec 40 20 20k
.meas AC bass FIND mag(V(woofer)) AT 2k
.meas AC treble FIND mag(V(tweeter)) AT 2k
.options measdgt=12
.end
`,
  },
  {
    ...timing,
    slug: "custom",
    name: "Custom netlist",
    title: "Custom SPICE parameter sweep",
    description: "Sweep two values in your own netlist and rank candidates using a scalar .meas result.",
    note: "Paste a standalone netlist with one analysis and one result per measurement. Replace two numeric values with {{x}} and {{y}}, keeping unit suffixes in the deck. Select a voltage or current trace. External files and nested .step sweeps are excluded.",
    x: ["X", "", 200, 2150],
    y: ["Y", "", 20, 260],
    size: 100,
  },
];
export const sizes = new Map([
  [100, [10, 10]],
  [1000, [40, 25]],
  [10000, [125, 80]],
  [100000, [400, 250]],
]);
export type Spec = Study & { size: number; seed: number };
export type Design = { index: number; x: number; y: number; parts?: Pair };
export type Point = Design & { value: number; score: number; pass: boolean; measures: Record<string, number> };
export function designs(s: Spec) {
  const [cols, rows] = s.parts ? [pulseCount, s.parts.length] : sizes.get(s.size)!;
  let seed = s.seed >>> 0;
  function random() {
    seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
    return seed / 4294967296;
  }
  const mc = s.slug === "monte-carlo";
  const sample = (a: Axis, t: number) => Number((a[2] + (a[3] - a[2]) * t).toPrecision(12));
  return Array.from({ length: s.size }, (_, i) => {
    // Interleave rows so the search covers distant regions early.
    const index = mc || s.parts ? i : ((Math.floor(i / cols) * 13) % rows) * cols + (i % cols);
    const parts = s.parts?.[Math.floor(index / cols)];
    return {
      index,
      ...(parts && { parts }),
      x: sample(s.x, mc ? random() : (index % cols) / (cols - 1)),
      y: parts?.l.value ?? sample(s.y, mc ? random() : Math.floor(index / cols) / (rows - 1)),
    };
  });
}
export function netlist(s: Study, d: Design) {
  const deck = s.template.replaceAll("{{x}}", String(d.x)).replaceAll("{{y}}", String(d.y));
  if (!d.parts) return deck;
  const { l, c } = d.parts;
  return (
    `* L1 ${l.mpn} / C1 ${c.mpn}\n` +
    deck
      .replace("{{dcr}}", String(l.resistance))
      .replace("{{cap}}", String(c.value))
      .replace("{{esr}}", String(c.resistance))
  );
}
export function evaluate(s: Study, d: Design, meas: Record<string, number>): Point {
  const m: Record<string, number> = Object.create(null);
  for (const [k, v] of Object.entries(meas)) m[k.toLowerCase()] = v;
  // The browser log reports AC magnitudes in dB. Use linear gain for the two AC studies.
  if (s.slug === "low-pass-filter" || s.slug === "audio-crossover") for (const k in m) m[k] = 10 ** (m[k] / 20);
  switch (s.slug) {
    case "buck-converter":
      if (!(m.pout > 0 && m.pin >= m.pout)) throw Error("Invalid power balance");
      m.efficiency = (100 * m.pout) / m.pin;
      break;
    case "amplifier":
      m.gain = (2000 * m.fundamental) / d.x;
      m.h3 = Math.abs((100 * m.third) / m.fundamental);
      break;
    case "led-driver":
      m.error = Math.max(Math.abs(1000 * m.low - 10), Math.abs(1000 * m.high - 10));
      break;
    case "audio-crossover":
      m.error = Math.max(Math.abs(m.bass - Math.SQRT1_2), Math.abs(m.treble - Math.SQRT1_2));
      break;
  }
  const value = m[s.metric];
  for (const key of [s.metric, ...s.limits.map((l) => l[0])])
    if (!Number.isFinite(m[key])) throw Error("Missing or invalid .meas result: " + key);
  const score = s.goal === "target" ? Math.abs(value - s.target) : s.goal === "min" ? value : -value;
  const pass =
    (s.goal !== "target" || score <= s.tolerance) &&
    s.limits.every(([k, op, n]) => (op === "min" ? m[k] >= n : m[k] <= n));
  return { ...d, value, score, pass, measures: m };
}
export function better(a: Point, b?: Point) {
  return !b || (a.pass !== b.pass ? a.pass : a.score < b.score || (a.score === b.score && a.index < b.index));
}
export async function sweep<T>(
  items: T[],
  workers: number,
  signal: AbortSignal,
  run: (item: T, lane: number) => Promise<void>,
) {
  let next = 0;
  async function lane(i: number) {
    while (!signal.aborted && next < items.length) await run(items[next++], i);
  }
  await Promise.all(Array.from({ length: workers }, (_, i) => lane(i)));
}

// A design can miss both limits. Give voltage precedence on the map and
// report both signed margins in the inspector.
export function buckMargins(s: Study, p: Point) {
  const [[, , low], [, , high], [, , ripple]] = s.limits;
  const { vavg } = p.measures;
  const lower = vavg - low,
    upper = high - vavg;
  return {
    voltage: Math.min(lower, upper),
    side: lower < upper ? "min" : "max",
    ripple: ripple - p.measures.ripple,
  };
}
