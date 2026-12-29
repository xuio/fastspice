import { capacitors, inductors, type Part } from "./src/optimizer/parts.ts";

function options(parts: Part[], unit: string) {
  return [
    '<option value="all">All three parts</option>',
    ...parts.map((p) => `<option value="${p.mpn}">${p.mpn} · ${p.value} ${unit}</option>`),
  ].join("");
}
function priceRow(p: Part, unit: string) {
  return `<label class="price-row"><span><a target="_blank" rel="noopener noreferrer" href="${p.source}">${p.mpn} ↗</a><br>${p.value} ${unit} · ${p.resistance} mΩ</span>
  <input aria-label="${p.mpn} price in USD" id="price-${p.mpn}" type="number" step=".01" min="0" max="9999" value="${(p.cents / 100).toFixed(2)}" required></label>`;
}
const symbol = (key: string, label: string, field: string) =>
  `<button type="button" class="part part-${key}" data-focus="${field}" aria-label="Edit ${label}"></button>`;

// Native buttons provide keyboard navigation and a touch target for the entire symbol.
export function buckPanel() {
  return `<div id="circuit">
<div class="circuit-mode"><label>Design space<select id="catalog"><option value="range">Continuous sweep</option><option value="parts">Compare catalog parts</option></select></label></div>
<div class="diagram" role="group" aria-label="Buck converter. Select a symbol to edit its settings.">
<svg class="wires" viewBox="0 0 320 178" aria-hidden="true">
<g fill="none" stroke="currentColor" stroke-width="2" stroke-linejoin="round" stroke-linecap="round">
<path d="M10 40h8v-10h14v20h14V30h11v10H80l4-8 9 16 9-16 9 16 9-16 4 8H154c0-17 14-17 14 0s14 17 14 0c0-17 14-17 14 0s14 17 14 0H304"/>
<path d="M236 40V98m-13 0h26m-26 7h26m-13 0v43h54v-23l-7-5 14-8-14-8 14-8-14-8 7-5V40M263 148v9m-12 0h24m-20 6h16m-12 6h8"/>
</g>
<g fill="currentColor"><circle cx="236" cy="40" r="3.5"/><circle cx="290" cy="40" r="3.5"/>
<text x="34" y="18">PWM</text><text x="102" y="18">Rsw</text><text x="182" y="18">L1</text>
<text x="278" y="20">OUT ↗</text><text x="182" y="99">C1</text><text x="261" y="92">RL</text></g>
<g fill="var(--fg)" font-weight="500">
<text x="34" y="70" id="symbol-pwm"/><text x="102" y="70" id="symbol-sw"/><text x="182" y="70" id="symbol-l"/>
<text x="182" y="119" id="symbol-c"/><text x="261" y="112" id="symbol-rl"/></g>
<g fill="var(--muted)" text-anchor="start" font-weight="500"><text x="15" y="117">Select a symbol</text><text x="15" y="137">to edit</text></g>
</svg>
${symbol("pwm", "PWM", "xmin")}${symbol("sw", "Rsw", "switch-r")}${symbol("l", "L1", "inductor")}
<button class="part part-out" type="button" data-focus="plot" aria-label="Inspect output waveform"></button>
${symbol("c", "C1", "capacitor")}${symbol("rl", "RL", "load-r")}
</div>
<details id="electrical"><summary>Switch, load &amp; capacitor</summary>
<div class="fields">
<label>Rsw (mΩ)<input id="switch-r" type="number" value="80" min="0" max="1000" required step="any"></label>
<label>Load (Ω)<input id="load-r" type="number" value="5" min="0.5" max="100" required step="any"></label>
<label>Capacitance (µF)<input id="cap-u" type="number" value="22" min="1" max="330" required step="any"></label>
<label>ESR (mΩ)<input id="cap-esr" type="number" value="20" min="0" max="1000" required step="any"></label>
</div></details>
<div id="catalog-parts" hidden>
<label>L1 · Bourns<select id="inductor">${options(inductors, "µH")}</select></label>
<label>C1 · Panasonic<select id="capacitor">${options(capacitors, "µF")}</select></label>
<details id="prices"><summary>Part data &amp; prices · USD</summary>
<p>Example DigiKey single-unit prices for L1 and C1 only. Edit to match your quote. Listed DCR and ESR in mΩ.</p>
${inductors.map((p) => priceRow(p, "µH")).join("")}
${capacitors.map((p) => priceRow(p, "µF")).join("")}
</details></div></div>`;
}
