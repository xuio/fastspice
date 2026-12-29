import { el, fmt } from "./plots.ts";
import { better, buckMargins, evaluate, type Point, type Study } from "./studies.ts";

// Reuse the measured powers and voltages. Only the acceptance limits changed.
export function rankBuck(s: Study, results: Map<number, Point>) {
  let best: Point | undefined;
  let passed = 0;
  for (const p of results.values()) {
    const point = evaluate(s, p, p.measures);
    results.set(p.index, point);
    if (point.pass) passed++;
    if (better(point, best)) best = point;
  }
  return { best, passed };
}

export function showBuck(s: Study, p: Point, pinned?: Point) {
  const { vavg, ripple, pin, pout } = p.measures;
  const m = buckMargins(s, p);
  const margin = (id: string, value: number, limit: string) => {
    const node = el(id);
    node.classList.toggle("miss", value < 0);
    const direction = value < 0 === (limit === "min") ? "below" : "above";
    const mv = Number((Math.abs(value) * 1000).toPrecision(3));
    node.textContent = value === 0 ? "At " + limit : mv + " mV " + direction + " " + limit;
  };
  el("eta").textContent = p.value.toFixed(3) + "%";
  el("avg").textContent = vavg.toFixed(4) + " V";
  el("pp").textContent = (1000 * ripple).toFixed(2) + " mV";
  el("loss").textContent = fmt(1000 * (pin - pout)) + " mW";
  el("power").textContent = fmt(pin) + " W in · " + fmt(pout) + " W out";
  margin("avg-margin", m.voltage, m.side);
  margin("pp-margin", m.ripple, "limit");
  el("readout").hidden = false;
  if (pinned) {
    const delta = (n: number) => (n > 0 ? "+" : "") + Number(n.toPrecision(3));
    el("reference").textContent +=
      " · Δ efficiency " +
      delta(p.value - pinned.value) +
      " pp · Δ ripple " +
      delta(1000 * (ripple - pinned.measures.ripple)) +
      " mV";
  }
  el("detail").textContent = p.pass
    ? pinned
      ? "The dashed trace is the pinned design. Change the ripple limit or select a cell to compare."
      : "Pin this trace, then change the ripple limit to compare the two designs."
    : [
        m.voltage < 0 ? "Average voltage " + (m.side === "min" ? "too low" : "too high") : "",
        m.ripple < 0 ? "Ripple exceeds the limit" : "",
      ]
        .filter(Boolean)
        .join(" · ");
}
