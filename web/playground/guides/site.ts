import { readFileSync } from "node:fs";
import { navigation, rcDemoPath } from "../workspace.ts";
import { repo, site, structured } from "../site-meta.ts";

const asset = (file: string) => readFileSync(new URL(file, import.meta.url), "utf8");
const guideCSS = asset("../src/workspace.css") + "\n" + asset("guides.css");
const indexTitle = "SPICE circuit simulation guides";
const indexSummary =
  "Start with a working netlist, size a buck converter, test tolerance yield or automate a batch of LTspice simulations.";
const compare = `<a href="../../optimize/buck-converter/?catalog=1">Compare catalog parts →</a>`;

export const guides = [
  {
    slug: "online-spice-simulator",
    topic: "First simulation",
    title: "Online SPICE simulator",
    description:
      "Run an RC step response in your browser. Check the waveform against a measured crossing time, then edit the circuit and simulate it again.",
    action: "Run the RC example",
    target: "?example=rc",
    media: `<figure><img src="../../gallery/plots/rc.png" width="1200" height="520" alt="Simulated capacitor voltage rising toward 1 V"><figcaption>V(out) · 1 kΩ and 1 µF · 5 ms transient</figcaption></figure>`,
    sections: [
      [
        "Read the step response",
        `The input rises from 0 to 1 V at 10 µs. Open the example and select <strong>V(out)</strong> to see the capacitor charge. Press <strong>Run</strong> if the plot is empty. The simulation runs locally in WebAssembly.`,
      ],
      [
        "Check one measurement",
        `The <strong>Measurements</strong> tab reports <code>t50</code> near 703 µs. This is the time from the start of the simulation. Subtract the 10 µs input delay to get about 693 µs from the rising edge to 0.5 V. At one time constant, <code>v1tau</code> is about 0.632 V.`,
      ],
      [
        "Change the time constant",
        `Change <code>R1 in out 1k</code> to <code>R1 in out 2k</code> and run again. The charging time doubles. Expect a crossing near 1.396 ms including the input delay. The deck still samples <code>v1tau</code> at the original time, so that sample now reads about 0.393 V.`,
      ],
    ],
    links: [
      ["gallery/rc-step-response/", "Download the RC netlist"],
      ["gallery/555-timer/", "Try a 555 timer"],
      ["gallery/class-d-amplifier/", "Inspect a class-D amplifier"],
    ],
  },
  {
    slug: "buck-converter-calculator",
    topic: "Power electronics",
    title: "Buck converter calculator",
    description:
      "Estimate duty cycle and inductor ripple for an ideal step-down converter. Then simulate a 12 V to 5 V design with winding resistance and capacitor ESR.",
    action: "Open the 12 V optimizer",
    target: "optimize/buck-converter/",
    media: `<form id="buck-calc">
      <div class="calc-top">Ideal buck · continuous conduction<button type="reset">Reset</button></div>
      <div class="inputs">${[
        ["Input (V)", 12],
        ["Output (V)", 5],
        ["Frequency (kHz)", 200],
        ["Inductance (µH)", 47],
      ]
        .map(
          ([label, v]) =>
            `<label>${label}<input type="number" step="any" min="0.001" max="1000000" required value="${v}"></label>`,
        )
        .join("")}</div>
      <output aria-live="polite"><span>Duty cycle<b>41.67%</b></span><span>On-time<b>2.083 µs</b></span><span>Ripple p-p<b>310.3 mA</b></span></output>
      <noscript>These results use the default inputs. Enable JavaScript to recalculate.</noscript>
    </form><script defer src="../calculator.js"></script>`,
    sections: [
      [
        "Estimate the switching waveform",
        `For an ideal buck in steady state, duty cycle <code>D = Vout / Vin</code> and on-time <code>tₒₙ = D / f</code>. Inductor current rises by <code>ΔI = (Vin − Vout) × tₒₙ / L</code> during each pulse. This peak-to-peak current estimate assumes continuous conduction. At the default settings the average load current needs to exceed about 155 mA to keep the valley above zero.`,
      ],
      [
        "Check the 5 V rail in SPICE",
        `The optimizer opens a separate 12 V, 200 kHz example with a 5 Ω load. Run 100 designs. Pin the best trace, then tighten the output ripple limit from 12 to 6 mV. Inspect the efficiency cost of filtering and the margin to the 4.95–5.05 V limits. Voltage ripple and inductor current ripple are different quantities.`,
      ],
      [
        "Choose actual L1 and C1 parts",
        `${compare} Try three inductors and three capacitors across ten pulse widths. Select a Pareto point to see its waveform. Prices cover one L1 and one C1. The model includes resistive losses only. Verify saturation, switching losses and temperature separately.`,
      ],
    ],
    links: [
      ["gallery/synchronous-buck-converter/", "Examine startup in a 12 V to 6 V buck"],
      ["gallery/flyback-rc-snubber/", "Check a flyback snubber"],
      ["loop-stability/", "Measure loop stability"],
    ],
  },
  {
    slug: "ltspice-alternative",
    topic: "Netlist compatibility",
    title: "An LTspice alternative for batch simulation",
    description:
      "Run LTspice .asc schematics and SPICE netlists directly in your browser. Compare measurements and automate a batch with FastSpice.",
    action: "Open the simulator",
    target: "",
    media: `<div class="terminal"><small>FastSpice CLI · two RC decks</small><pre><code>fastspice batch nominal.net slow.net --jobs 2</code></pre>
      <div>nominal.net <strong>0.632108 V</strong></div><div>slow.net <strong>0.393463 V</strong></div><small>V(out) at 101 µs · 100 nF</small></div>`,
    sections: [
      [
        "Run an LTspice schematic directly",
        `Download <a download href="../step.asc">step.asc</a>, choose <strong>Open</strong> in the simulator and press <strong>Run</strong>. Look for <code>vout</code> near 0.6321 V at 101 µs. FastSpice knows the pins of these basic parts. For your own design, use <strong>Add files</strong> for custom <code>.asy</code> symbols and models. You can also open a <code>.net</code> or <code>.cir</code> file.`,
      ],
      [
        "Compare the same signal",
        `In a fresh folder, download <a download href="../nominal.net">nominal.net</a> and <a download href="../slow.net">slow.net</a>. Run the command above with the <a href="${repo}#install">FastSpice CLI</a>. The two resistors are 1 kΩ and 2 kΩ. Check <code>vout</code> in both logs. For your own design, compare the same measurement window, model parameters and solver tolerances with your reference simulation.`,
      ],
      [
        "Handle unsupported models",
        `Run the <a href="${repo}/tree/main/examples/compatibility">compatibility checker</a> before scaling up. A CLI exit code of 3 indicates an unsupported feature. Review the diagnostic and keep the original circuit intact. If a required model is unsupported, use the original simulator for that deck. FastSpice is independent of Analog Devices.`,
      ],
    ],
    links: [
      ["reference.md", "Python batch example"],
      ["optimize/custom/", "Sweep a custom netlist"],
      ["gallery/bjt-characteristic-curves/", "Explore BJT curves"],
    ],
  },
  {
    slug: "monte-carlo-circuit-simulation",
    topic: "Tolerance analysis",
    title: "Monte Carlo circuit simulation",
    description:
      "Estimate circuit yield with a reproducible tolerance study. Compare resistor and capacitor spreads, inspect corner cases and export the measurements.",
    action: "Run the tolerance study",
    target: "optimize/monte-carlo/",
    media: `<figure><img src="../../gallery/plots/mc.png" width="1200" height="520" alt="Overlaid AC responses from the Sallen-Key filter tolerance example"><figcaption>Second example · Sallen-Key filter · 100 AC sweeps</figcaption></figure>`,
    sections: [
      [
        "Define a pass before sampling",
        `Start with a 1 kΩ resistor and a 100 nF capacitor. The default study samples resistance uniformly from 990 to 1,010 Ω and capacitance independently from 90 to 110 nF. A circuit passes when V(out) is between 0.622 and 0.642 V at 100 µs after the input step.`,
      ],
      [
        "Reproduce the sample",
        `Choose 100 simulations and keep seed 42. The reference run passes 24 of 100 trials. Inspect a rejected cell, then try 1,000 trials. Read the 95% interval with the yield estimate. It describes sampling uncertainty under these assumptions. Actual production yield depends on the real component distributions and correlations.`,
      ],
      [
        "Decide which tolerance matters",
        `Enable the ±1% and ±5% comparison. The simulator reuses the same random draws. Compare the sensitivity readings with the four corner checks. For a frequency-domain example, open the active filter and change <code>tolC</code> from 0.05 to 0.01. Look at the spread near 1 kHz.`,
      ],
    ],
    links: [
      ["gallery/sallen-key-monte-carlo/", "Simulate a Sallen-Key filter"],
      ["optimize/low-pass-filter/", "Optimize a low-pass filter"],
      ["gallery/rc-step-response/", "Check the RC step response"],
    ],
  },
];

const tools = [
  ["eye-diagram/", "Eye diagram simulator"],
  ["s-parameters/", "RF impedance matching"],
  ["loop-stability/", "Loop gain and phase margin"],
  ["optimize/buck-converter/", "Buck converter optimizer"],
  ["optimize/monte-carlo/", "Monte Carlo analysis"],
  ["gallery/", "43 circuit examples"],
];
function page(g?: (typeof guides)[number]) {
  const root = g ? "../../" : "../";
  const title = g?.title ?? indexTitle,
    description = g?.description ?? indexSummary;
  const url = site + "guides/" + (g ? g.slug + "/" : "");
  const content = g
    ? `<a class="back" href="../">← All guides</a><div class="hero"><div>
  <span class="topic">${g.topic}</span><h1>${title}</h1><p>${description}</p>
  <a class="go" href="${root + g.target}">${g.action} →</a></div>${g.media}</div>
  <div class="reading"><article>${g.sections.map(([head, body], i) => `<section><span>0${i + 1}</span><div><h2>${head}</h2><p>${body}</p></div></section>`).join("")}</article>
  <aside><h2>Explore next</h2>${g.links.map(([path, label]) => `<a href="${root + path}">${label} ↗</a>`).join("")}</aside></div>`
    : `<div class="intro"><span class="topic">FastSpice / Learn</span><h1>${title}</h1><p>${description}</p></div>
  <div class="tiles">${guides.map((item) => `<a href="./${item.slug}/"><span class="topic">${item.topic} ↗</span><h2>${item.title}</h2><p>${item.description}</p></a>`).join("")}</div>
  <h2>Interactive tools</h2><div class="links">${tools.map(([path, label]) => `<a href="../${path}">${label} →</a>`).join("")}</div>`;
  return `<!doctype html>
<html lang="en"><head>
<meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>${title} · FastSpice</title><meta name="description" content="${description}">
<link rel="canonical" href="${url}"><link rel="icon" href="${root}icon.svg">
<meta property="og:url" content="${url}"><meta property="og:title" content="${title} · FastSpice">
<meta property="og:description" content="${description}"><meta property="og:type" content="${g ? "article" : "website"}">
${structured(g ? "TechArticle" : "CollectionPage", url, title, description, g ? { about: { "@type": "SoftwareApplication", name: "FastSpice", url: site } } : { hasPart: guides.map((item) => ({ "@type": "TechArticle", url: site + "guides/" + item.slug + "/", name: item.title })) })}
<style>${guideCSS}</style></head>
<body>${navigation("Guides", root)}<main>${content}</main>
<footer><a href="${root}guides/">All guides</a><a href="${root + rcDemoPath}">1,000 RC simulations</a>
<a href="${root}reference.md">Technical reference</a><a href="${root}circuits.json">Circuit catalog · JSON</a><a href="${root}llms.txt">llms.txt</a></footer></body></html>`;
}

export function guideFiles() {
  const files = new Map<string, string>();
  files.set("guides/index.html", page());
  for (const g of guides) files.set("guides/" + g.slug + "/index.html", page(g));
  files.set("guides/step.asc", asset("../../../examples/compatibility/step.asc"));
  files.set("guides/calculator.js", asset("calculator.js"));
  for (const name of ["nominal.net", "slow.net"])
    files.set("guides/" + name, asset("../../../examples/batch-simulation/" + name));
  return files;
}
