import { site, toolMeta } from "./site-meta.ts";
import { buckPanel } from "./buck-panel.ts";
import type { Plugin } from "vite";
import { navigation, featuredStudy } from "./workspace.ts";
import { readFileSync } from "node:fs";
import { runInThread } from "fastspice";
import { better, designs, evaluate, netlist, studies, type Point, type Study } from "./src/optimizer/studies.ts";
import { extract, type Trace } from "./src/optimizer/plots.ts";

const ordered = studies.slice().sort((a, b) => Number(b.slug === featuredStudy) - Number(a.slug === featuredStudy));

// Generate a real example with the bundled solver. This runs at build time
// only, so opening the page never starts an unrequested sweep.
async function buckPreview(study: Study) {
  const spec = { ...study, size: study.size!, seed: 42 };
  const module = await WebAssembly.compile(
    readFileSync(new URL("../packages/fastspice/dist/fastspice.wasm", import.meta.url)),
  );
  const points: Point[] = [];
  let best: Point | undefined, trace: Trace | undefined;
  for (const d of designs(spec)) {
    const r = await runInThread(module, netlist(spec, d));
    if (r.exitCode || !r.waveform) throw Error("Buck preview failed: " + r.stderr);
    const p = evaluate(spec, d, r.meas);
    points.push(p);
    if (better(p, best)) {
      best = p;
      trace = extract(spec, r.waveform);
    }
  }
  if (!best?.pass) throw Error("No passing design in the default buck sweep");
  const data = JSON.stringify({ points, index: best.index, trace }).replaceAll("<", "\\u003c");
  return `<script type="application/json" id="buck-preview">${data}</script>`;
}



// Compact circuit diagrams. The full component models are in the downloadable decks.
function diagram(study: Study) {
  const filter = study.slug === "low-pass-filter";
  if (study.slug === "buck-converter") return buckPanel();
  const coil = "c0-15 12-15 12 0s12 15 12 0c0-15 12-15 12 0s12 15 12 0";
  const zig = "l4-7 8 14 8-14 8 14 8-14 8 14 4-7";
  const ground = "m-10 0h20m-16 4h12m-9 4h6";
  const label = (x: number, y: number, t: string) => `<text x="${x}" y="${y}">${t}</text>`;
  let path =
    "M18 45h28" + zig + "h20" + (filter ? coil : "h48") + "H260M190 45v22m-12 0h24m-24 6h24m-12 0v21" + ground;
  let text =
    label(70, 23, "R") +
    label(213, 74, "C") +
    label(246, 30, "OUT") +
    label(22, 30, "IN");
  if (filter) {
    path += "M233 45v6l-6 4 12 6-12 6 12 6-12 6 6 4v11" + ground;
    text += label(138, 19, "22 mH") + label(255, 73, "RL");
  }
  if (study.slug === "amplifier") {
    path = "M25 56h78M103 18v76l78-38zM181 56h74";
    text = label(37, 44, "VIN") + label(132, 60, "G") + label(238, 44, "VOUT");
  } else if (study.slug === "audio-crossover") {
    path = "M20 55H67V26h33" + coil + "H249M67 55v30h52m0-12v24m7-24v24m0-12h123";
    text =
      label(33, 43, "IN") +
      label(124, 52, "L") +
      label(144, 74, "C") +
      label(215, 17, "Woofer") +
      label(214, 75, "Tweeter");
  } else if (study.slug === "led-driver") {
    path =
      "M45 16H178V24m-8 0h16l-8 12zM170 36h16m-8 0v8l-14 8m0-8v22m0-8 14 8v7l-6 3 12 6-12 6 6 3v7" +
      ground +
      "M72 16v5l-6 3 12 6-12 6 6 3v16h92M111 55v6l13 7m0-6v22m0-6-13 9v11" +
      ground +
      "M124 72h54";
    text =
      label(42, 10, "VIN") +
      label(205, 32, "LED") +
      label(47, 37, "Rb") +
      label(205, 89, "Rs") +
      label(194, 59, "Q1") +
      label(88, 80, "Q2");
  }
  if (study.slug === "custom") return "";
  return `<svg class="schematic" viewBox="0 0 280 112" role="img" aria-label="${study.name} circuit diagram"><path d="${path}" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/><g text-anchor="middle" fill="currentColor" font-family="monospace" font-size="12">${text}</g></svg>`;
}

function render(source: string, s: Study, nested: boolean) {
  const root = nested ? "../../" : "./";
  const url = site + "optimize/" + s.slug + "/";
  return source
    .replace("GUIDE_ROOT", root)
    .replaceAll("./assets/", root + "assets/")
    .replaceAll("./icon.svg", root + "icon.svg")
    .replaceAll("STUDY_TITLE", s.title)
    .replaceAll("STUDY_SUMMARY", s.description)
    .replaceAll("STUDY_URL", url)
    .replace("</head>", toolMeta(url, s.title, s.description) + "</head>")
    .replace("STUDY_NOTE", s.note)
    .replace("STUDY_TIMING", s.slug === "rc-timing" ? "All modes save only measurements. Optimized sweeps group resistance values with .step. The best waveform is simulated after timing. Comparisons repeat the grid and check every result." : "Each design runs separately. The comparison repeats the same inputs with one worker.")
    .replace("STUDY_SLUG", s.slug)
    .replace("STUDY_DIAGRAM", diagram(s))
    .replace("WORKSPACE_NAV", navigation("Optimize", root))
    .replace(
      "STUDY_LINKS",
      ordered
        .map((t) => `<a href="${root}optimize/${t.slug}/" ${t === s ? 'aria-current="page"' : ""}>${t.slug === "rc-timing" ? "RC · 1,000 runs" : t.name}</a>`)
        .join(""),
    );
}

export function workspacePages(): Plugin {
  let shell = "";
  return {
    name: "fastspice-workspace",
    transformIndexHtml: {
      order: "post",
      handler(html, ctx) {
        if (!html.includes("STUDY_SLUG")) {
          if (!html.includes("WORKSPACE_NAV")) return html;
          const description = html.match(/<meta name="description" content="([^"]+)"/)![1];
          return html.replace("WORKSPACE_NAV", navigation("Simulate", "./"))
            .replace("</head>", toolMeta(site, "FastSpice online SPICE simulator", description) + "</head>");
        }
        shell = html;
        const match = studies.find((s) => ctx.originalUrl?.split("?")[0].includes("/optimize/" + s.slug + "/"));
        return render(html, match ?? studies[0], !!match);
      },
    },
    generateBundle: {
      order: "post",
      async handler() {
        if (!shell) throw Error("Missing optimizer page");
        for (const s of studies)
          this.emitFile({
            type: "asset",
            fileName: "optimize/" + s.slug + "/index.html",
            source: s.slug === "buck-converter"
              ? render(shell, s, true).replace("</body>", (await buckPreview(s)) + "</body>")
              : render(shell, s, true),
          });
      },
    },
    configureServer(server) {
      server.middlewares.use((req, _res, next) => {
        if (studies.some((s) => req.url?.split("?")[0] === "/optimize/" + s.slug + "/"))
          req.url = "/optimizer.html";
        next();
      });
    },
  };
}
