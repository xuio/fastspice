import { site, structured, toolMeta } from "./site-meta.ts";
import type { Plugin } from "vite";
import { navigation, optimizePath, rcDemoPath } from "./workspace.ts";
import { experiments, type Experiment } from "./src/labs/catalog.ts";


const cards = [
  [
    "Circuit optimization",
    "Buck converter",
    "Find the most efficient 12 V to 5 V design that meets your ripple budget.",
    optimizePath,
  ],
  [
    experiments[0].name,
    "Eye diagrams",
    "Send data down a circuit board trace and check the receiver mask.",
    "eye-diagram/",
  ],
  [
    "Tolerance analysis",
    "Manufacturing yield",
    "Compare ±1% and ±5% parts, find the worst corner and rank sensitivities.",
    "optimize/monte-carlo/",
  ],
  [
    experiments[1].name,
    "RF matching",
    "Match an RF network on a Smith chart. Bring your own Touchstone file.",
    "s-parameters/",
  ],
  [
    experiments[2].name,
    "Loop stability",
    "Choose compensation for a loaded amplifier and measure phase margin.",
    "loop-stability/",
  ],
  [
    "Circuit gallery",
    "43 working examples",
    "Explore oscillators, converters, filters and more in the netlist editor.",
    "gallery/",
  ],
];

// Decorative previews. Live measurements are generated only on the experiment pages.
function illustration(i: number) {
  const traces = (n: number, draw: (k: number) => string) => Array.from({ length: n }, (_, k) => draw(k)).join("");
  const art = [
    () =>
      traces(
        10,
        (k) => `<path opacity="${0.32 + 0.068 * k}" d="M8 100 Q${20 + 9 * k} ${12 + 4 * k} 212 ${10 + 3 * k}"/>`,
      ),
    () =>
      traces(
        9,
        (k) =>
          `<path opacity=".5" d="M-5 60 C${34 + k * 4} ${-6 + k * 4} ${178 - k * 4} ${-6 + k * 4} 225 60 M-5 60 C${34 + k * 4} ${126 - k * 4} ${178 - k * 4} ${126 - k * 4} 225 60"/>`,
      ),
    () =>
      traces(25, (k) => {
        const h = 82 * Math.exp(-((k - 12) ** 2) / 42);
        return `<rect x="${11 + k * 8}" y="${100 - h}" width="5" height="${h}" fill="${k > 6 && k < 18 ? "#49e3c9" : "#9188ef"}" stroke="none"/>`;
      }),
    () =>
      '<circle cx="110" cy="60" r="52"/><path opacity=".6" d="M58 60h104M110 8q0 52 52 52-52 0-52 52"/><circle cx="136" cy="60" r="26" opacity=".6"/><path stroke="#ffda80" d="M64 72Q76 101 106 88T127 49T106 59"/>',
    () =>
      '<path d="M10 15H54Q66 15 73 22L144 68 208 106"/><path stroke="#988aea" d="M10 28C70 28 66 64 110 64S156 94 208 94"/><path stroke-dasharray="4 5" opacity=".7" d="M10 60H210M130 10V110"/>',
    () =>
      traces(
        3,
        (k) =>
          `<path stroke="${["#68aae9", "#a29aea", "#49e3c9"][k]}" d="${traces(100, (j) => (j ? "L" : "M") + j * 2.25 + " " + (60 + Math.sin(j * 0.14 + k) * 40))}"/>`,
      ),
  ][i]();
  return `<svg viewBox="0 0 220 120" aria-hidden="true" fill="none" stroke="#49e3c9" stroke-width="2">${art}</svg>`;
}

function hub() {
  return `<div class="lab-grid">${cards
    .map(
      ([tag, title, summary, path], i) => `<a href="../${path}">
    <div class="lab-art">${illustration(i)}</div>
    <div class="lab-copy"><small>${tag}</small><h2>${title}<span aria-hidden="true">→</span></h2><p>${summary}</p></div>
    </a>`,
    )
    .join("")}</div><p class="speed-link"><a href="../${rcDemoPath}">Run 1,000 RC simulations →</a> Compare sequential, parallel and batched sweeps on this device.</p>`;
}
function experiment(s: Experiment) {
  const controls = s.fields
    .map(([id, label, value, min, max, step]) => {
      const field =
        typeof min === "number"
          ? `<input type="number" name="${id}" value="${value}" min="${min}" max="${max}" step="${step}" required>`
          : `<select name="${id}">${min.map((name, i) => `<option value="${i}">${name}</option>`).join("")}</select>`;
      return `<label>${label}${field}</label>`;
    })
    .join("");
  return `<noscript>Enable JavaScript to run this experiment locally.</noscript>
  <div class="bench">
  <form id="controls"><fieldset disabled>
  <div class="row"><h2>Experiment</h2><button id="reset" type="reset">Reset</button></div>
  ${controls}
  ${s.path === "s-parameters" ? '<label>Optional two-port file<input id="network" type="file" accept=".s2p"><small>Touchstone · up to 2 MB · stays on device</small></label>' : ""}
  </fieldset><button type="submit" id="run" disabled>Run simulation</button><p id="message" role="alert"></p></form>
  <div class="results">
  <section class="console">
    <div class="row top"><span id="status" role="status">Preparing simulation…</span><span>Local WebAssembly</span></div>
    <div id="metrics" class="stats"></div><div id="visual"></div>
  </section>
  <section class="inspection">
  <div class="actions" id="downloads"></div>
  <details id="source" hidden><summary>Simulation netlist and CLI replay</summary><pre></pre>
  <p>Save the circuit and its companion files in one directory and run these commands with FastSpice 1.1 or later.</p><pre id="replay"></pre></details>
  <details id="sim-log" hidden><summary>Simulator log</summary><pre></pre></details>
  </section></div></div>
  <section class="notes"><div><h2>Try a change</h2><p>${s.tip}</p></div>
  <div><h2>About the model</h2><p>${s.note}</p></div></section>`;
}
function render(html: string, s?: Experiment) {
  const id = s?.path ?? "labs",
    title = s?.title ?? "Interactive circuit labs";
  const description =
    s?.summary ??
    "Run SPICE experiments in your browser. Change component values and inspect the results without installing software.";
  const url = site + id + "/";
  const meta = s ? toolMeta(url, title, description) : structured("CollectionPage", url, title, description);
  return html
    .replace("</head>", meta + "</head>")
    .replaceAll("LAB_URL", url)
    .replaceAll("LAB_DESCRIPTION", description)
    .replaceAll("LAB_TITLE", title)
    .replace("LAB_ID", id)
    .replace("LAB_NAV", navigation("Labs", "../"))
    .replace(
      "LAB_CONTENT",
      `${s ? '<a href="../labs/" class="back">← All labs</a>' : ""}<header><div><h1>${title}</h1><p>${description}</p></div></header>${s ? experiment(s) : hub()}`,
    );
}

export function labPages(): Plugin {
  let shell = "";
  const study = (url?: string) => experiments.find((s) => url?.split("?")[0] === "/" + s.path + "/");
  return {
    name: "fastspice-labs",
    transformIndexHtml: {
      order: "post",
      handler(html, ctx) {
        if (!html.includes("LAB_CONTENT")) return;
        shell = html;
        return render(html, study(ctx.originalUrl));
      },
    },
    generateBundle: {
      order: "post",
      handler() {
        if (!shell) throw Error("Missing labs shell");
        for (const s of experiments)
          this.emitFile({ type: "asset", fileName: s.path + "/index.html", source: render(shell, s) });
      },
    },
    configureServer(server) {
      server.middlewares.use((req, _res, next) => {
        if (study(req.url)) req.url = "/labs/index.html";
        next();
      });
    },
  };
}
