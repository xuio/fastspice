import { designs, sweep, type Design, type Point, type Spec } from "./studies.ts";

export function interval(passed: number, n: number) {
  // Two-sided 95% Wilson score interval for independent Bernoulli trials.
  const p = passed / n,
    z = 1.959963984540054,
    a = (z * z) / n;
  const center = (p + a / 2) / (1 + a),
    delta = Math.sqrt(a * (p * (1 - p) + a / 4)) / (1 + a);
  return [Math.max(0, center - delta), Math.min(1, center + delta)];
}
export function centers(s: Spec) {
  return [(s.x[2] + s.x[3]) / 2, (s.y[2] + s.y[3]) / 2];
}
export function toleranceSpec(s: Spec, fraction: number) {
  const next = structuredClone(s);
  const [x, y] = centers(s);
  for (const [key, mid] of [
    ["x", x],
    ["y", y],
  ] as const) {
    next[key][2] = mid * (1 - fraction);
    next[key][3] = mid * (1 + fraction);
  }
  return next;
}
export function bins(points: Point[], count = 28) {
  const vs = points.map((p) => p.value);
  const lo = Math.min(...vs),
    hi = Math.max(...vs);
  const hist = Array.from({ length: count }, () => ({ good: 0, bad: 0 }));
  for (const p of points) {
    const i = Math.min(count - 1, Math.floor((count * (p.value - lo)) / (hi - lo || 1)));
    hist[i][p.pass ? "good" : "bad"]++;
  }
  return { lo, hi, hist };
}
const percent = (f: number) => (100 * f).toFixed(2) + "%";
const mv = (v: number) => (v * 1000).toFixed(2) + " mV";
function summary(pass: number, n: number) {
  return percent(pass / n) + " yield · 95% Wilson interval " + interval(pass, n).map(percent).join(" to ");
}
export async function toleranceReport(
  s: Spec,
  points: Point[],
  compare: boolean,
  workers: number,
  signal: AbortSignal,
  run: (s: Spec, d: Design) => Promise<Point>,
  status: (m: string) => void,
) {
  const [xc, yc] = centers(s);
  const probe = [
    [s.x[2], yc],
    [s.x[3], yc],
    [xc, s.y[2]],
    [xc, s.y[3]],
    [s.x[2], s.y[2]],
    [s.x[2], s.y[3]],
    [s.x[3], s.y[2]],
    [s.x[3], s.y[3]],
  ];
  const vals: Point[] = [];
  await sweep(
    probe.map(([x, y], index) => ({ index, x, y })),
    workers,
    signal,
    async (d) => {
      vals[d.index] = await run(s, d);
    },
  );
  signal.throwIfAborted();
  const spans = ["Resistance", "Capacitance"]
    .map((name, i) => ({ name, span: Math.abs(vals[i * 2].value - vals[i * 2 + 1].value) }))
    .sort((a, b) => b.span - a.span);
  const worst = vals.slice(4).sort((a, b) => b.score - a.score)[0];
  const { lo, hi, hist } = bins(points);
  const max = Math.max(...hist.map((b) => b.good + b.bad));
  const box = document.getElementById("yield-report")!;
  const rows = hist
    .map(
      ({ good, bad }, i) =>
        `<span title="${mv(lo + ((hi - lo) * i) / hist.length)} · ${good} passed, ${bad} outside"><i style="height:${(bad * 100) / max}%"></i><b style="height:${(good * 100) / max}%"></b></span>`,
    )
    .join("");
  box.innerHTML = `<h2>Voltage distribution at 100 µs</h2>
  <p>${summary(points.filter((p) => p.pass).length, points.length)}</p>
  <div class="histogram" role="img" aria-label="Histogram of measured voltages from ${mv(lo)} to ${mv(hi)}">${rows}</div>
  <div class="row"><small>${mv(lo)}</small><small>Teal inside limits · Violet outside</small><small>${mv(hi)}</small></div>
  <p><strong>Sensitivity</strong> · Output swing with the other part at its midpoint, largest first<br>${spans.map((v) => v.name + " " + mv(v.span)).join(" · ")}</p>
  <p><strong>Worst of four corners</strong> · ${worst.x.toPrecision(5)} Ω, ${worst.y.toPrecision(5)} nF → ${mv(worst.value)} (error ${mv(worst.score)})</p>
  <p>Eight extra checks and optional comparisons are outside the timed sweep.</p>`;
  box.hidden = false;
  if (!compare) return;
  for (const pct of [1, 5]) {
    const target = toleranceSpec(s, pct / 100);
    let pass = 0,
      total = 0;
    status("Comparing ±" + pct + "% parts…");
    await sweep(designs(target), workers, signal, async (d) => {
      const p = await run(target, d);
      if (p.pass) pass++;
      if (++total % 100 === 0) status("±" + pct + "% parts · " + total + " / " + s.size);
    });
    signal.throwIfAborted();
    const line = document.createElement("p");
    line.textContent = "Both parts ±" + pct + "% · " + summary(pass, total) + " · same seed";
    box.append(line);
  }
}
