// XY view of transient results: one trace against another (phase portraits, Lissajous figures,
// B-H loops), no time axis. Box zoom, undo and reset as in the other viewer charts; an equal
// aspect toggle; .step runs are drawn per run. While a run streams the view re-renders on every
// update, so the curve grows live (a user zoom is kept by areazoom.ts).
import type { RawPlot } from "fastspice";
import type uPlot from "uplot";
import type { SeriesInfo } from "./adapter";
import { stepRanges, ticks, traceColor, waveOf } from "./chart";
import type { ViewerCtx } from "./index";
import { isViewZoomed } from "./areazoom";
import { chartBox, type MountedChart, mountChart, noData, polyline, type View, viewTraces, withUpdate } from "./views";
import { equalAspect, paddedExtent, pickXy } from "./xy";

type XyPick = NonNullable<ReturnType<typeof pickXy>>;

function field(label: string, el: HTMLElement): HTMLLabelElement {
  const l = document.createElement("label");
  l.className = "field";
  l.append(`${label} `, el);
  return l;
}

export const XY_VIEW: View = {
  id: "xy",
  label: "XY",
  available: (p: RawPlot) => p.variables[0]?.type === "time" && !p.complex,
  render(host, p, ctx) {
    const scope = ctx.h.scope;
    const set = ctx.settings;
    // choices: the raw variables plus the selected traces that are expressions
    const raw = p.variables.slice(1).map((v) => v.name);
    const choices = () => {
      const traces = viewTraces(ctx);
      const names = [...raw, ...traces.filter((t) => !raw.some((r) => r.toLowerCase() === t.toLowerCase()))];
      return { names, pick: pickXy(names, [...traces], set.xy) };
    };
    let { names, pick } = choices();
    if (!pick) return noData(host, "The XY view needs at least two traces.");
    const runs = stepRanges(p);
    const equal = set.xy?.equal ?? true;
    const head = document.createElement("div");
    head.className = "fsv-view-head";
    host.append(head);
    let c: MountedChart | null = null;
    let ex: [number, number] = [0, 1];
    let ey: [number, number] = [0, 1];
    /** Series and data of an X / Y pick (one polyline per Y trace and run). */
    const build = (pk: XyPick) => {
      const wx = waveOf(scope, pk.x);
      if (!wx) return null;
      const data: unknown[] = [null];
      const series: uPlot.Series[] = [{}];
      const info: (SeriesInfo | null)[] = [null];
      const xsAll: Float64Array[] = [];
      const ysAll: Float64Array[] = [];
      for (const name of pk.y) {
        const w = waveOf(scope, name);
        if (!w) continue;
        runs.forEach((r, si) => {
          const step = runs.length > 1 ? si : null;
          const xs = wx.re.subarray(r.start, r.end);
          const ys = w.re.subarray(r.start, r.end);
          xsAll.push(xs);
          ysAll.push(ys);
          data.push([xs, ys]);
          series.push({ label: step != null ? `${name} #${si + 1}` : name, stroke: traceColor(scope, name, step), width: 1.25, paths: polyline, points: { show: false } });
          info.push({ name, step, unit: "" });
        });
      }
      if (data.length === 1) return null;
      const bx: [number, number] = paddedExtent(xsAll) ?? [0, 1];
      const by: [number, number] = paddedExtent(ysAll) ?? [0, 1];
      return { data: data as unknown as uPlot.AlignedData, series, info, ex: bx, ey: by };
    };
    /**
     * A new pick in place: Y traces added or removed edit the chart's series;
     * another X trace or aspect setting renders the view again. False = render again.
     */
    const refresh = (): boolean => {
      const ch = choices();
      if (!ch.pick || !c || ch.pick.x !== c.u.axes[0]?.label || (set.xy?.equal ?? true) !== equal) return false;
      const b = build(ch.pick);
      if (!b) return false;
      const old = [ex, ey];
      ex = b.ex;
      ey = b.ey;
      c.u.axes[1].label = ch.pick.y.join(", ");
      if (!c.update(b.series, b.data, b.info)) {
        [ex, ey] = old;
        return false;
      }
      names = ch.names;
      pick = ch.pick;
      fillHead();
      return true;
    };
    const save = (x: string, y: string[], eq: boolean) => {
      set.xy = { x, y, equal: eq };
      ctx.save();
      if (!refresh()) ctx.rerender();
    };
    function fillHead(): void {
      const pk = pick!;
      const xSel = document.createElement("select");
      for (const n of names) xSel.add(new Option(n, n));
      xSel.value = pk.x;
      xSel.addEventListener("change", () => save(xSel.value, pk.y.filter((y) => y !== xSel.value), equal));
      const chips = document.createElement("span");
      chips.className = "fsv-xy-chips";
      for (const y of pk.y) {
        const b = document.createElement("button");
        b.type = "button";
        b.className = "fsv-chip";
        b.textContent = `${y} ×`;
        b.title = `Remove ${y} from Y`;
        b.disabled = pk.y.length === 1;
        b.addEventListener("click", () => save(pk.x, pk.y.filter((n) => n !== y), equal));
        chips.append(b);
      }
      const add = document.createElement("select");
      add.add(new Option("add…", ""));
      for (const n of names) if (n !== pk.x && !pk.y.includes(n)) add.add(new Option(n, n));
      add.addEventListener("change", () => add.value && save(pk.x, [...pk.y, add.value], equal));
      const eqBox = document.createElement("input");
      eqBox.type = "checkbox";
      eqBox.checked = equal;
      eqBox.addEventListener("change", () => save(pk.x, pk.y, eqBox.checked));
      const eqLabel = document.createElement("label");
      eqLabel.className = "field";
      eqLabel.title = "Same scale on both axes (circles stay round)";
      eqLabel.append(eqBox, " Equal aspect");
      head.replaceChildren(field("X", xSel), field("Y", chips), add, eqLabel);
    }
    fillHead();

    if (!waveOf(scope, pick.x)) return noData(host, `${pick.x} cannot be evaluated.`);
    const b = build(pick);
    if (!b) return noData(host, "No Y trace can be evaluated.");
    ex = b.ex;
    ey = b.ey;
    const body = chartBox(host);
    // auto range (first view, reset): the data extent, widened to equal aspect when on
    const fit = (u: uPlot) => {
      const w = u.bbox.width || u.width, h = u.bbox.height || u.height;
      return equal ? equalAspect(ex, ey, w, h) : { x: ex, y: ey };
    };
    const chart = mountChart(body, ctx, {
      mode: 2,
      series: b.series,
      scales: { x: { time: false, auto: true, range: (u) => fit(u).x }, y: { auto: true, range: (u) => fit(u).y } },
      axes: [{ label: pick.x, values: ticks() }, { label: pick.y.join(", "), values: ticks(), size: 70 }],
      legend: { live: false },
      // the chart mounts at a provisional size and is fitted to its host afterwards: refit the
      // auto range to the final plot area (equal aspect depends on it) unless the user zoomed
      hooks: { setSize: [(u: uPlot) => { if (!isViewZoomed(ctx.settings.view)) u.setData(u.data, true); }] },
    }, b.data, b.info);
    c = chart;
    return withUpdate(() => chart.destroy(), refresh);
  },
};
