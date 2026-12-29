import { projectDialog, type Selection } from "./projects";
import { wireCircuit, circuitGrid } from "./circuit";
import { dollars } from "./parts";
import { tradeoffs } from "./pareto";
import { createFastspice, type Fastspice } from "fastspice";
import { encodeState, MAX_URL_LENGTH } from "../share/codec";
import { registerServiceWorker } from "../pwa/register";
import { installTheme } from "../theme";
import { designs, netlist, evaluate, better, sweep, type Design, type Spec, type Point } from "./studies";
import {
  form,
  gridShape,
  fields,
  base,
  custom,
  root,
  input,
  count,
  defaults,
  restore,
  size,
  update,
  specification,
  setupURL,
  captureSetup,
  applySetup,
} from "./settings";
import { el, fmt, extract, heatmap, plot, type Trace } from "./plots";
import { studyFiles } from "./native";
import { agentTask, csv, python } from "./export";
import { measure, sameResult, stepGroups, stepRow } from "./batch";
import { rankBuck, showBuck } from "./buck";
import { toleranceReport } from "./yield";

const buck = base.slug === "buck-converter";
const output = document.querySelector<HTMLElement>(".results")!;
const canvas = el("grid") as HTMLCanvasElement;
const progress = el("progress") as HTMLProgressElement;
const message = (e: unknown) => (el("message").textContent = e instanceof Error ? e.message : String(e));
const text = (id: string, v: string) => (el(id).textContent = v);
const results = new Map<number, Point>();
const workerCount = () => Number(input("workers").value);
let engine: Promise<Fastspice> | undefined;
// A non-shared engine can reuse workers across decks. Offline, the service
// worker may only have cached the threads build. Still run one thread per lane.
async function loadSweepEngine() {
  if (!navigator.onLine) return createFastspice();
  try {
    return await createFastspice({ threads: 1 });
  } catch (error) {
    if (!crossOriginIsolated) throw error;
    return createFastspice();
  }
}
function load() {
  return (engine ??= loadSweepEngine().catch((e) => {
    engine = undefined;
    throw e;
  }));
}
let spec: Spec,
  items: Design[] = [],
  best: Point | undefined,
  selected: Point | undefined;
let bestTrace: Trace | undefined, current: Trace | undefined, pinned: Selection | undefined;
let controller: AbortController | undefined,
  inspection: AbortController | undefined,
  cursor = 0;
let cols = 40,
  rows = 25;
const pair = (p: Design) =>
  p.parts
    ? fmt(p.x) + " ns · " + p.y + " µH · " + p.parts.c.value + " µF"
    : fmt(p.x) + " " + spec.x[1] + " · " + fmt(p.y) + " " + spec.y[1];
const heading = (p: Point) => "#" + count(p.index + 1) + " · " + pair(p);
function map() {
  heatmap(spec, results, cols, rows, best, selected);
}
function show(p: Point, trace: Trace) {
  current = trace;
  plot(spec, trace, pinned?.trace);
  text(
    "trace-label",
    spec.trace + " · " + trace.unit + " vs " + (buck && pinned ? "µs · aligned cycles" : trace.axis),
  );
  text("pair", pair(p) + " · " + (p.pass ? "Within limits" : "Outside limits"));
  text("volts", buck ? "Pulse width " + fmt(p.x) + " ns" : spec.metric + " " + fmt(p.value) + " " + spec.unit);
  text("error", buck ? "200 kHz" : spec.goal === "target" ? "Δ " + fmt(p.score) + " " + spec.unit : "");
  if (["rc-timing", "monte-carlo"].includes(spec.slug)) {
    const marker = el("sample");
    marker.setAttribute("visibility", "visible");
    marker.setAttribute("cx", String(47 + 340 / 3));
    marker.setAttribute("cy", String(211 - 194 * p.value));
  }
  text("reference", pinned ? "Pinned · " + (pinned.name ? pinned.name + " · " : "") + heading(pinned.point) : "");
  text("selection", heading(p) + (best === p ? (p.pass ? " · Best" : " · Rejected") : ""));
  if (buck) {
    text("symbol-l", Number(p.y.toPrecision(4)) + " µH");
    text("symbol-pwm", Math.round(p.x) + " ns");
    if (p.parts) text("symbol-c", p.parts.c.value + " µF");
    el("bom").hidden = !p.parts;
    if (p.parts) text("bom", `L1 ${p.parts.l.mpn} · C1 ${p.parts.c.mpn} · ${dollars(p.parts.cents)} per pair`);
    showBuck(spec, p, pinned?.point);
    return;
  }
  text(
    "detail",
    Object.entries(p.measures)
      .map(([k, v]) => k + " " + fmt(v))
      .join("   ·   "),
  );
}
function buttons() {
  input("projects").disabled = !!controller || !!inspection;
  const available = !!selected && !controller && !inspection;
  for (const id of ["open", "save", "pin"]) input(id).disabled = !available;
  input("best").disabled = !!controller || !best;
  input("csv").disabled = !!controller || !results.size;
  input("study").hidden = custom || !!spec.parts;
  input("study").disabled = !!controller || !items.length;
  el("study-hint").hidden = true;
  input("python").disabled = input("agent").disabled = !!controller || !items.length;
}
function lanes(done: number[], busy: boolean[]) {
  const box = el("lanes");
  if (box.childElementCount !== done.length) box.replaceChildren(...done.map(() => document.createElement("span")));
  done.forEach((v, i) => {
    const lane = box.children[i];
    lane.textContent = "W" + (i + 1) + " · " + count(v);
    lane.className = busy[i] ? "busy" : "";
    lane.setAttribute("aria-label", `Worker ${i + 1}, ${v} completed, ${busy[i] ? "active" : "idle"}`);
  });
}

function clear() {
  inspection?.abort();
  inspection = undefined;
  selected = best = current = bestTrace = pinned = undefined;
  items = [];
  results.clear();
  el("trade").hidden = el("bom").hidden = true;
  el("status").closest(".console")!.classList.remove("preview");
  text("source", "Local WebAssembly");
  output.inert = false;
  el("readout").hidden = true;
  if (buck) highlightBudget();
  cursor = 0;
  update();
  [cols, rows] = gridShape();
  spec = { ...base, size: size(), seed: 42 };
  progress.max = size();
  progress.value = 0;
  text("message", "");
  text("status", "Ready · " + count(size()) + " designs");
  text("selection", "Inspect a design");
  text("detail", "After the run, select any cell to compare its waveform with the best design.");
  text("pin", "Pin trace");
  text("reference", "");
  text("rejected", "");
  el("comparison").hidden = true;
  el("yield-report").hidden = true;
  text("count", "0");
  for (const name of ["speed", "time", "pass", "yield"]) text(name, "—");
  lanes(Array(input("mode").value === "serial" ? 1 : workerCount()).fill(0), []);
  buttons();
  paintEmpty();
}
function paintEmpty() {
  const mc = base.slug === "monte-carlo";
  text("rate-label", mc ? "Yield" : "Pass rate");
  text("map-title", mc ? "Trial map" : "Design space");
  text("map-label", cols + " × " + rows);
  text("trace-title", buck ? "Switching ripple" : "Response");
  text("trace-label", custom ? input("trace").value : spec.trace);
  text("axis-xmin", mc ? "1" : input("xmin").value);
  text("axis-xmax", mc ? count(size()) : input("xmax").value);
  text("xname", mc ? "Trial order →" : spec.x[0] + " " + spec.x[1] + " →");
  text(
    "hover",
    mc
      ? "Independent samples · seed " + input("seed").value
      : spec.y[0] + " " + input("ymin").value + "–" + input("ymax").value + " " + spec.y[1] + " ↑",
  );
  if (buck && circuitGrid())
    text("hover", rows + " part " + (rows === 1 ? "pair" : "pairs") + " ↑ · " + cols + " pulse widths");
  text("pair", buck ? "Four cycles at 200 kHz · 5 Ω load" : "The leading response will appear here.");
  text("volts", "");
  text("error", "");
  const target = (custom ? input("goal").value : base.goal) === "target";
  text("legend-a", buck ? "Voltage miss" : target ? "Below" : "Low");
  text("legend-b", buck ? "Ripple miss" : target ? "Above" : "High");
  plot(spec);
  map();
  // Give the initial RC study an explicitly labelled analytical reference.
  // Never count these estimates as simulations or make them exportable.
  if (base.slug !== "rc-timing" || size() > 10000 || fields.querySelector(":invalid")) return;
  try {
    spec = specification();
  } catch {
    return;
  }
  const preview = new Map<number, Point>();
  for (const d of designs(spec))
    preview.set(d.index, evaluate(spec, d, { vout: -Math.expm1(-100000 / (d.x * d.y)) }));
  heatmap(spec, preview, cols, rows);
  const mid = preview.get(Math.floor(rows / 2) * cols + Math.floor(cols / 2))!;
  const samples: [number, number][] = Array.from({ length: 301 }, (_, i) => [
    i,
    -Math.expm1((-i * 1000) / (mid.x * mid.y)),
  ]);
  plot(spec, { samples, axis: "µs", unit: "V", log: false });
  text("status", "Analytical preview · ready to simulate");
  text("trace-label", "V(out) · V vs µs");
  text("pair", pair(mid) + " · ideal RC");
  text("volts", "Target " + spec.target + " V at 100 µs");
}

// Keep the example isolated from the local run, inspection and export state.
function previewBuck() {
  const data = document.getElementById("buck-preview")?.textContent;
  if (!data) return;
  const { points, index, trace }: { points: Point[]; index: number; trace: Trace } = JSON.parse(data);
  const preview = new Map(points.map((p) => [p.index, p]));
  const winner = preview.get(index)!;
  el("status").closest(".console")!.classList.add("preview");
  text("status", "Example sweep · " + points.filter((p) => p.pass).length + " of " + points.length + " passed");
  text("source", "Precomputed SPICE preview");
  text("trace-title", "Example response");
  text("trace-label", "V(out) · V vs " + trace.axis);
  text("pair", pair(winner) + " · Within limits");
  text("selection", "Compare two ripple limits");
  heatmap(spec, preview, cols, rows, winner);
  plot(spec, trace);
  showBuck(spec, winner);
  text("detail", "Run the grid at 12 mV, pin the best trace, then select 6 mV to see the efficiency cost.");
}

async function simulate(s: Spec, d: Design, signal: AbortSignal) {
  const e = await load();
  const r = await e.run(netlist(s, d), { signal, threads: 1 });
  if (r.exitCode || !r.waveform)
    throw Error(r.stderr.slice(-280) || "No waveform. Check the analysis and saved signals.");
  if (s.slug === "custom" && !r.waveform.variables.some((v) => v.name.toLowerCase() === s.trace.toLowerCase())) {
    throw Error(
      "Trace not found. Try " +
        r.waveform.variables
          .slice(1, 5)
          .map((v) => v.name)
          .join(", ") +
        ".",
    );
  }
  return { point: evaluate(s, d, r.meas), wave: r.waveform };
}
function elapsed(seconds: number) {
  return seconds < 60
    ? seconds.toFixed(2) + " s"
    : Math.floor(seconds / 60) + "m " + Math.floor(seconds % 60) + "s";
}
type Mode = "step" | "parallel" | "serial";
const modeName = { step: "Optimized sweep", parallel: "Parallel decks", serial: "Sequential" };
async function batch(ac: AbortController, mode: Mode, baseline: boolean) {
  const n = mode === "serial" ? 1 : workerCount();
  const engine = await load();
  const counts = Array(n).fill(0),
    busy = Array(n).fill(false);
  let passed = 0,
    total = 0;
  const start = performance.now();
  function refresh() {
    const dt = (performance.now() - start) / 1000;
    progress.value = total;
    text("count", count(total));
    text("speed", dt ? count(Math.round(total / dt)) : "—");
    text("time", elapsed(dt));
    text("pass", count(passed));
    text("yield", total ? ((100 * passed) / total).toFixed(1) + "%" : "—");
    text("rejected", count(total - passed) + " rejected");
    lanes(counts, busy);
    if (!baseline && total !== lastDraw) {
      map();
      lastDraw = total;
    }
  }
  let lastDraw = 0;
  const clock = setInterval(refresh, spec.size > 10000 ? 500 : 100);
  try {
    const groups = mode === "step" ? stepGroups(spec, items) : items.map((d) => [d]);
    await sweep(groups, n, ac.signal, async (ds, lane) => {
      busy[lane] = true;
      const single =
        spec.slug === "rc-timing" || spec.slug === "monte-carlo" ? null : await simulate(spec, ds[0], ac.signal);
      const points = single
        ? [single.point]
        : mode === "step"
          ? await stepRow(engine, spec, ds, ac.signal)
          : [await measure(engine, spec, ds[0], ac.signal)];
      ac.signal.throwIfAborted();
      busy[lane] = false;
      counts[lane] += points.length;
      for (const p of points) {
        total++;
        if (p.pass) passed++;
        if (baseline) {
          if (!sameResult(p, results.get(p.index)!))
            throw Error("The modes disagreed on a result. No speed ratio reported.");
        } else {
          results.set(p.index, p);
          if (better(p, best)) {
            best = p;
            if (single) {
              bestTrace = extract(spec, single.wave);
              text("trace-title", p.pass ? "Best response" : "Leading response");
              show(p, bestTrace);
            } else {
              text("pair", pair(p) + " · waveform after sweep");
              text("volts", p.value.toPrecision(6) + " V");
            }
          }
        }
      }
    });
    return (performance.now() - start) / 1000;
  } finally {
    clearInterval(clock);
    refresh();
  }
}
form.onsubmit = async (event) => {
  event.preventDefault();
  if (controller) {
    controller.abort();
    return;
  }
  clear();
  try {
    spec = specification();
    items = designs(spec);
  } catch (e) {
    message(e);
    return;
  }
  const n = workerCount();
  if (matchMedia("(max-width:925px)").matches) el("run").scrollIntoView({ block: "start" });
  const ac = (controller = new AbortController());
  fields.disabled = true;
  input("share").disabled = input("projects").disabled = true;
  el("run").classList.add("running");
  text("run", "■  Stop");
  text("status", "Compiling simulation engine…");
  map();
  plot(spec);
  text("pair", "Waiting for first simulation…");
  text("volts", "");
  let baseline = false;
  const mode = input("mode").value as Mode;
  try {
    await load();
    ac.signal.throwIfAborted();
    text("status", modeName[mode] + " · running");
    const duration = await batch(ac, mode, false);
    ac.signal.throwIfAborted();
    if (!bestTrace && best) {
      const checked = await simulate(spec, best, ac.signal);
      if (!sameResult(checked.point, best)) throw Error("Winner failed independent verification");
      bestTrace = extract(spec, checked.wave);
      show(best, bestTrace);
    }
    if (spec.slug === "monte-carlo") {
      text("status", "Checking tolerance limits…");
      await toleranceReport(
        spec,
        [...results.values()],
        input("pairs").checked,
        n,
        ac.signal,
        async (s, d) => measure(await load(), s, d, ac.signal),
        (message) => text("status", message),
      );
    }
    if (input("compare").checked) {
      baseline = true;
      const times = new Map<Mode, number>([[mode, duration]]);
      const modes: Mode[] = spec.slug === "rc-timing" ? ["serial", "parallel", "step"] : ["serial", "parallel"];
      const stats = ["count", "speed", "time", "pass", "yield", "rejected", "lanes"].map((k) =>
        el(k).cloneNode(true),
      );
      try {
        for (const m of modes) {
          if (m === mode) continue;
          text("status", "Comparing · " + modeName[m]);
          times.set(m, await batch(ac, m, true));
          ac.signal.throwIfAborted();
        }
      } finally {
        for (const node of stats) el((node as HTMLElement).id).replaceWith(node);
        progress.value = results.size;
      }
      const box = el("comparison");
      const heading = document.createElement("h2");
      heading.textContent = count(results.size) + " matching results · elapsed time";
      box.replaceChildren(heading);
      const slowest = Math.max(...times.values());
      for (const m of modes) {
        const dt = times.get(m)!,
          row = document.createElement("div");
        row.className = "timing";
        const label = document.createElement("span"),
          track = document.createElement("div"),
          bar = document.createElement("i"),
          time = document.createElement("span"),
          ratio = document.createElement("strong");
        const workers = m === "serial" ? 1 : n;
        label.textContent = modeName[m] + " · " + workers + (workers === 1 ? " worker" : " workers");
        bar.style.width = (100 * dt) / slowest + "%";
        track.append(bar);
        time.textContent = elapsed(dt);
        ratio.textContent = m === "serial" ? "Reference" : (times.get("serial")! / dt).toFixed(2) + "×";
        row.append(label, track, time, ratio);
        box.append(row);
      }
      const note = document.createElement("p");
      note.textContent =
        "Speed relative to sequential runs on this device. The selected mode ran first. Later runs may reuse workers.";
      box.append(note);
      box.hidden = false;
    }
    text(
      "status",
      count(results.size) + " simulations in " + elapsed(duration) + (best?.pass ? "" : " · No passing design"),
    );
  } catch (e) {
    const stopped = ac.signal.aborted;
    ac.abort();
    text(
      "status",
      baseline
        ? "Comparison incomplete · primary results retained"
        : stopped
          ? "Stopped · partial results"
          : "Incomplete · " + count(results.size) + " designs",
    );
    if (!stopped) message(e);
  } finally {
    controller = undefined;
    for (const lane of el("lanes").children) lane.className = "";
    fields.disabled = false;
    input("share").disabled = false;
    el("run").classList.remove("running");
    update();
    if (best && bestTrace) {
      select(best, bestTrace);
    }
    buttons();
  }
};
function renderTrade() {
  if (buck && !controller && results.size === spec.size) tradeoffs([...results.values()], selected, inspect);
}
el("axes-mode").onchange = renderTrade;

function select(p: Point, t: Trace) {
  selected = p;
  if (best === p) bestTrace = t;
  cursor = p.index;
  text("trace-title", p === best && p.pass ? "Best response" : "Selected response");
  show(p, t);
  renderTrade();
  map();
  buttons();
}
async function inspect(p?: Point) {
  if (!p || controller) return;
  inspection?.abort();
  inspection = undefined;
  if (p === best && bestTrace) {
    select(p, bestTrace);
    return;
  }
  const ac = (inspection = new AbortController());
  buttons();
  text("message", "");
  try {
    const { wave, point } = await simulate(spec, p, ac.signal);
    if (!sameResult(point, p)) throw Error("The new measurement differs from this cell.");
    if (!ac.signal.aborted) select(p, extract(spec, wave));
  } catch (e) {
    if (!ac.signal.aborted) message(e);
  } finally {
    if (inspection === ac) {
      inspection = undefined;
      buttons();
    }
  }
}
function index(e: MouseEvent) {
  const rect = canvas.getBoundingClientRect();
  const x = Math.floor((cols * (e.clientX - rect.left)) / rect.width),
    y = rows - 1 - Math.floor((rows * (e.clientY - rect.top)) / rect.height);
  return x + cols * y;
}
function hover(idx: number) {
  const p = results.get(idx);
  if (p) text("hover", heading(p) + " · " + fmt(p.value) + " " + spec.unit);
}
canvas.onpointermove = (e) => hover(index(e));
canvas.onclick = (e) => void inspect(results.get(index(e)));
canvas.onkeydown = (e) => {
  const delta: Record<string, number> = { ArrowDown: -cols, ArrowUp: cols, ArrowLeft: -1, ArrowRight: 1 };
  if (!results.size) return;
  if (e.key === "Enter") void inspect(results.get(cursor));
  else if (Object.hasOwn(delta, e.key)) {
    e.preventDefault();
    cursor = Math.min(size() - 1, Math.max(0, cursor + delta[e.key]));
    hover(cursor);
    heatmap(spec, results, cols, rows, best, results.get(cursor));
  }
};
el("best").onclick = () => void inspect(best);
el("pin").onclick = () => {
  if (!selected || !current) return;
  pinned = pinned ? undefined : { point: selected, trace: current };
  text("pin", pinned ? "Unpin trace" : "Pin trace");
  show(selected, current);
};
function download(name: string, content: string) {
  const a = document.createElement("a");
  a.download = name;
  a.href = URL.createObjectURL(new Blob([content], { type: "text/plain;charset=utf-8" }));
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 5000);
}
el("csv").onclick = () =>
  download(spec.slug + ".csv", csv([...results.values()].sort((a, b) => a.index - b.index)));
el("save").onclick = () => {
  if (selected) download(spec.slug + "-" + (selected.index + 1) + ".net", netlist(spec, selected));
};
el("study").onclick = () => {
  const files = studyFiles(spec);
  const hint = el("study-hint");
  hint.hidden = false;
  hint.textContent = "Save the baseline circuit and study together. Run " + files.command + ". " + files.note + " ";
  for (const [name, body] of Object.entries(files.contents)) {
    const b = document.createElement("button");
    b.textContent = name + " ↓";
    b.onclick = () => download(name, body);
    hint.append(b);
  }
};
el("python").onclick = () => download(spec.slug + ".py", python(spec, items, workerCount()));
el("agent").onclick = () => download(spec.slug + "-task.md", agentTask(spec));
el("open").onclick = async () => {
  if (!selected) return;
  try {
    const url = new URL(root);
    url.search = "?candidate=1";
    url.hash =
      "s=" +
      (await encodeState({ netlist: netlist(spec, selected), traces: [spec.trace], deck: spec.slug + ".net" }));
    if (url.href.length > MAX_URL_LENGTH) throw Error("Deck too large for a link. Download the netlist instead.");
    window.open(url, "_blank", "noopener");
  } catch (e) {
    message(e);
  }
};
el("share").onclick = async () => {
  try {
    if (!form.reportValidity()) return;
    specification();
    if (custom && !confirm("The link includes the entire netlist. Only share circuits you intend others to read."))
      return;
    const url = await setupURL();
    try {
      await navigator.clipboard.writeText(url);
      text("share", "Link copied");
      setTimeout(() => text("share", "Share setup"), 1800);
    } catch {
      prompt("Copy this setup link", url);
    }
  } catch (e) {
    message(e);
  }
};
const budgets = el("budgets").querySelectorAll<HTMLButtonElement>("button");
function highlightBudget() {
  for (const b of budgets)
    b.setAttribute("aria-pressed", String(input("limit2").valueAsNumber === Number(b.dataset.mv)));
}
for (const b of budgets)
  b.onclick = () => {
    input("limit2").value = b.dataset.mv!;
    input("limit2").dispatchEvent(new Event("input", { bubbles: true }));
  };

// Only acceptance thresholds changed. Reuse measured data and reproduce
// the newly selected waveform on demand, outside the timed sweep.
function regrade(priceOnly: boolean) {
  highlightBudget();
  inspection?.abort();
  inspection = undefined;
  try {
    if (fields.querySelector(":invalid")) throw Error("Check the limits and prices to update the results.");
    spec = specification();
  } catch (e) {
    output.inert = true;
    message(e);
    return;
  }
  output.inert = false;
  if (spec.parts) {
    items = designs(spec);
    for (const d of items) results.get(d.index)!.parts = d.parts;
    if (priceOnly && selected && current) {
      text("message", "");
      select(selected, current);
      return;
    }
  }
  const previous = best;
  const { best: winner, passed } = rankBuck(spec, results);
  best = winner;
  text("pass", count(passed));
  text("yield", ((100 * passed) / results.size).toFixed(1) + "%");
  text("rejected", count(results.size - passed) + " rejected");
  text(
    "status",
    count(results.size) + " designs rechecked" + (passed ? " · original sweep time" : " · No passing design"),
  );
  text("message", "");
  if (el("source").textContent === "Local project")
    text("status", "Saved designs rechecked" + (passed ? "" : " · No passing design"));
  if (best?.index !== previous?.index) bestTrace = undefined;
  selected = current = undefined;
  el("readout").hidden = el("trade").hidden = el("bom").hidden = true;
  text("selection", "Updating selection…");
  text("detail", "");
  text("hover", "Select a cell to inspect its limits.");
  text("error", "");
  text("pair", "Loading response…");
  text("volts", "");
  plot(spec);
  map();
  void inspect(best);
}
form.oninput = (e) => {
  if (controller) return;
  const price = buck && el("prices").contains(e.target as Node);
  if (buck && results.size === spec.size && (el("limits").contains(e.target as Node) || price))
    regrade(price && !output.inert);
  else clear();
};
el("reset").onclick = () => {
  defaults();
  history.replaceState(null, "", location.pathname);
  clear();
  if (buck) previewBuck();
};
form.addEventListener(
  "invalid",
  (e) => {
    const details = (e.target as HTMLElement).closest("details");
    if (details) details.open = true;
  },
  true,
);
projectDialog(
  base.slug,
  () => {
    if (controller || inspection || fields.querySelector(":invalid") || output.inert)
      throw Error("Finish the run and check the settings before saving.");
    if (results.size && results.size !== spec.size) throw Error("Complete the sweep before saving results.");
    const setup = captureSetup();
    return {
      setup,
      spec: specification(),
      results,
      bestTrace,
      selected: selected && current ? { point: selected, trace: current } : undefined,
      pinned,
      axes: input("axes-mode").value,
    };
  },
  (saved) => {
    if (controller || inspection) throw Error("Wait for the simulation to finish.");
    const prior = captureSetup();
    try {
      defaults();
      applySetup(saved.setup);
      if (JSON.stringify(specification()) !== JSON.stringify(saved.spec))
        throw Error("This project uses a different model version.");
    } catch (e) {
      defaults();
      applySetup(prior);
      throw e;
    }
    history.replaceState(null, "", location.pathname);
    clear();
    spec = saved.spec;
    input("axes-mode").value = saved.axes;
    if (!saved.results.size) return;
    items = designs(spec);
    let passed = 0;
    for (const [index, p] of saved.results) {
      results.set(index, p);
      if (p.pass) passed++;
      if (better(p, best)) best = p;
    }
    bestTrace = saved.bestTrace;
    pinned = saved.pinned;
    text("pin", pinned ? "Unpin trace" : "Pin trace");
    text("status", "Saved results · " + count(results.size) + " designs");
    text("source", "Local project");
    text("count", count(results.size));
    text("pass", count(passed));
    text("yield", ((100 * passed) / results.size).toFixed(1) + "%");
    text("rejected", count(results.size - passed) + " rejected");
    el("lanes").replaceChildren();
    progress.value = results.size;
    if (saved.selected) select(results.get(saved.selected.point.index)!, saved.selected.trace);
    else {
      map();
      buttons();
      renderTrade();
    }
  },
  (saved) => {
    if (!selected || !current || !saved.selected || output.inert) throw Error("Open or run a design first.");
    const other = saved.selected.trace;
    if (
      other.log !== current.log ||
      other.unit !== current.unit ||
      spec.trace !== saved.spec.trace ||
      (!buck && current.axis !== other.axis) ||
      spec.metric !== saved.spec.metric ||
      (custom && spec.template !== saved.spec.template)
    )
      throw Error("Choose a project with matching axes, measurements and trace.");
    pinned = { ...saved.selected, name: saved.name };
    text("pin", "Unpin trace");
    show(selected, current);
  },
);
async function init() {
  defaults();
  if (buck) wireCircuit();
  installTheme(el("theme") as HTMLSelectElement, () => {});
  let error: unknown;
  fields.disabled = false;
  try {
    await restore();
  } catch (e) {
    defaults();
    error = e;
  }
  input("run").disabled = false;
  clear();
  if (error) message(error);
  else if (buck && !location.hash && !circuitGrid()) previewBuck();
  input("share").disabled = false;
  const nav = document.querySelector<HTMLElement>(".studies [aria-current]")!;
  nav.parentElement!.scrollLeft = nav.offsetLeft - nav.parentElement!.offsetLeft - 10;
}
registerServiceWorker({ root: root.href });
void init();
