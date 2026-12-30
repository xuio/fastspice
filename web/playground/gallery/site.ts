// Static HTML for GitHub Pages. All circuit links and text work without JavaScript.
import { navigation, rcDemoPath } from "../workspace.ts";
import { labPaths } from "../src/labs/catalog.ts";
import { studies } from "../src/optimizer/studies.ts";
import { readFileSync } from "node:fs";
import { basename, extname } from "node:path";
import type { Plugin } from "vite";
import circuits from "./circuits.json" with { type: "json" };
import plots from "./plots.json" with { type: "json" };

import { site,repo,structured } from "../site-meta.ts";
import { guideFiles } from "../guides/site.ts";
import { referenceFiles } from "../guides/reference.ts";
const gallery = site + "gallery/";
const asset = (path: string) => readFileSync(new URL(path, import.meta.url));
const escape = (text: string) => text.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
type Circuit = typeof circuits[number];
const paths = {
  arrow: "M5 12h14m-6-6 6 6-6 6",
  open: "M6 18 18 6M6 6h12v12",
  run: "m7 4 12 8-12 8Z",
  search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0Zm-2 5 6 6",
  download: "M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4",
  back: "M19 12H5m6-6-6 6 6 6",
  copy: "M9 9h12v12H9zM5 15H3V3h12v2",
  grid: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 14h7v7h-7z",
};
function icon(key: keyof typeof paths): string {
  return `<svg width="18" height="18" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${paths[key]}"/></svg>`;
}

function page(title: string, description: string, content: string, circuit?: Circuit): string {
  const relative = circuit ? "../" : "./";
  const url = circuit ? gallery + circuit.slug + "/" : gallery;
  const image = gallery + "plots/" + (circuit?.id ?? "lorenz") + ".png";
  return `<!doctype html>
<html lang="en"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(title)}</title>
<meta name="description" content="${escape(description)}">
<link rel="canonical" href="${url}">
<meta property="og:type" content="website">
<meta property="og:site_name" content="FastSpice">
<meta property="og:title" content="${escape(title)}">
<meta property="og:description" content="${escape(description)}">
<meta property="og:image" content="${image}">
<meta property="og:image:alt" content="Simulated ${escape(circuit?.name ?? "Lorenz attractor")} waveform">
<meta property="og:url" content="${url}">
<meta name="twitter:card" content="summary_large_image">
<link rel="icon" href="${relative}../icon.svg">
<link rel="stylesheet" href="${relative}gallery.css">
<link rel="alternate" type="application/json" title="FastSpice circuit catalog" href="${relative}../circuits.json">
${circuit ? structured("SoftwareSourceCode",url,circuit.name,circuit.body,{
  programmingLanguage:"SPICE", codeRepository:repo,
  encoding:{"@type":"MediaObject",contentUrl:url+basename(circuit.source),encodingFormat:"text/plain"},
  image,
}) : structured("CollectionPage",url,title,description,{mainEntity:{"@type":"ItemList",numberOfItems:circuits.length,
  itemListElement:circuits.map((c,i)=>({"@type":"ListItem",position:i+1,name:c.name,url:gallery+c.slug+"/"}))}})}
<script defer src="${relative}gallery.js"></script>
</head>
<body>
${navigation("Explore",relative+"../")}
<main class="wrap">${content}</main>
<footer><div class="wrap"><a class="brand" href="${repo}"><img width="24" height="24" src="${relative}../icon.svg" alt="">FastSpice</a>
<a href="${relative}../guides/">Circuit guides</a><a href="${relative}../${rcDemoPath}">RC optimizer</a><a href="${repo}#install">Install CLI</a><a href="${repo}/tree/main/crates/fs-py">Python API</a><a href="${repo}">GitHub ${icon("open")}</a></div></footer>
</body></html>\n`;
}

function card(c: Circuit, relative: string, lazy: boolean): string {
  return `<a class="card" href="${relative}${c.slug}/" data-group="${c.group}" data-search="${escape([c.slug, c.kind, c.traces.join(" "), basename(c.source)].join(" "))}">
  <img src="${relative}plots/${c.id}.png" width="1200" height="520" ${lazy ? 'loading="lazy"' : ""} alt="">
  <div class="summary">
    <span class="tag">${c.group} <span>·</span> ${c.kind}</span>
    <h2>${escape(c.name)} ${icon("arrow")}</h2>
    <p>${escape(c.body)}</p>
  </div>
</a>`;
}

function index(): string {
  const groups = ["All", "Basics", "Power", "Analog", "Audio", "Filters", "Oscillators", "Digital", "RF and EMC"];
  return page("Circuit simulation examples • FastSpice gallery",
    "Explore LTspice-compatible netlists with simulated waveforms. Run filters, power converters, oscillators and amplifiers in your browser or download the circuits.",
    `<div class="intro">
      <div><h1>Circuit gallery</h1>
      <p>Explore ${circuits.length} working SPICE circuits. Open any example to edit and simulate it locally.</p></div>
      <label class="search" hidden>${icon("search")}<input type="search" id="search" placeholder="Search circuits" aria-label="Search circuits" autocomplete="off"><kbd>/</kbd></label>
    </div>
    <a class="explore-lab" href="../${rcDemoPath}">
      <svg class="rc-plot" viewBox="0 0 124 64" aria-hidden="true" fill="none" stroke-width="2">
        <path stroke="#344e70" stroke-width="1" d="M2 5h120M2 32h120M2 59h120M2 5v54M42 5v54M82 5v54M122 5v54"/>
        <path stroke="#658cda" d="M2 59Q14 5 62 5H122M2 59Q48 29 122 22"/>
        <path stroke="#41e5cf" d="M2 59C26 22 58 11 122 8"/>
        <circle cx="42" cy="21" r="4" fill="#ffda80"/>
      </svg>
      <span><strong>Run 1,000 RC simulations</strong>
        Find the resistor and capacitor pair closest to your target voltage.</span>
      <span class="lab-action">Open optimizer ${icon("arrow")}</span>
    </a>
    <div class="tools" hidden><div class="filters" role="group" aria-label="Circuit category">
      ${groups.map(g => `<button aria-pressed="${g === "All"}">${g}</button>`).join("")}
    </div><span role="status" id="count"></span></div>
    <div class="grid">${circuits.map((c,i) => card(c, "./", i >= 6)).join("\n")}</div>
    <div id="empty" hidden><h2>No matching circuits</h2><p>Try a component name or a different category.</p><button id="reset">Clear filters</button></div>`);
}

function detail(c: Circuit, text: string): string {
  const stats = plots[c.id as keyof typeof plots];
  const filename = basename(c.source);
  const related = circuits.filter(other => other !== c && other.group === c.group).slice(0, 3);
  const signal = escape(c.traces.join(", "));
  const traces = c.kind === "XY" ? escape(c.traces[1]) : signal;
  const axis = ({ time: "Time", frequency: "Frequency (log)" } as Record<string, string>)[stats.horizontal] ?? stats.horizontal;
  return page(`${c.name} simulation • FastSpice`, c.body + " Open the interactive simulation or download the SPICE netlist.",
    `<a class="back" href="../">${icon("back")} All circuits</a>
    <div class="feature">
      <div class="description">
        <span class="tag">${c.group} <span>·</span> ${c.kind}</span>
        <h1>${escape(c.name)}</h1>
        <p>${escape(c.body)}</p>
        <div class="actions">
          <a class="button" href="../../?example=${c.id}">${icon("run")} Open in playground</a>
          <a class="download" href="./${filename}" download>${icon("download")} Netlist</a>
        </div>
        <small>${c.kind === "Benchmark" || c.id === "ring" ? "Longer simulation. Press Run when ready." : "Runs on your device. No installation needed."}</small>
      </div>
      <figure><img src="../plots/${c.id}.png" width="1200" height="520" alt="Simulated ${traces} against ${escape(axis)}">
      <figcaption><span>${traces} <b>${escape(stats.range)}</b></span><span>${escape(axis)} <b>${escape(stats.domain)}</b></span></figcaption></figure>
    </div>
    <div class="notes">
      <section><h2>Try a change</h2><p>${escape(c.experiment)}</p></section>
      <section><h2>Run locally</h2><p>Download <a download href="./${filename}">${filename}</a> and <a href="${repo}#install">install FastSpice</a>.</p>
      <div class="command"><code>fastspice -b ${filename}</code><button hidden aria-label="Copy command" title="Copy command">${icon("copy")}</button></div></section>
    </div>
    ${c.id === "timer555" ? "<p class='note'>The simulator reports voltage jumps at the internal latch node X1.m. The preview shows the timing capacitor. Inspect the log before interpreting internal switching spikes.</p>" : ""}
    <details><summary>View netlist <span>${stats.runs} ${stats.runs === 1 ? "run" : "runs"}</span></summary>
      <pre><code>${escape(text)}</code></pre></details>
    <div class="source"><a href="${repo}/blob/main/${c.source}">Source on GitHub ${icon("open")}</a><a href="${repo}/tree/main/skills/fastspice">Agent skill ${icon("open")}</a></div>
    <h2 class="related">More in ${c.group}</h2>
    <div class="grid">${related.map(item => card(item, "../", true)).join("")}</div>`, c);
}

export function galleryFiles() {
  const files = new Map<string, string | Buffer>();
  const urls = [site, gallery, ...labPaths.map(path=>site+path+"/"), ...studies.map(s=>site+"optimize/"+s.slug+"/")];
  for(const [name,data] of guideFiles()){
    files.set(name,data);
    if(name.endsWith("/index.html")) urls.push(site+name.slice(0,-"index.html".length));
  }
  for(const [name,data] of referenceFiles()) files.set(name,data);
  files.set("gallery/index.html", index());
  for (const name of ["gallery.css", "gallery.js"]) files.set("gallery/" + name, asset(name));
  files.set("gallery/gallery.css", asset("gallery.css").toString()+"\n"+asset("../src/workspace.css"));
  for (const c of circuits) {
    const source = asset("../../../" + c.source);
    const dir = "gallery/" + c.slug + "/";
    if (files.has(dir + "index.html")) throw new Error("Duplicate gallery slug " + c.slug);
    files.set(dir + "index.html", detail(c, source.toString("utf8")));
    files.set(dir + basename(c.source), source);
    files.set("gallery/plots/" + c.id + ".png", asset("plots/" + c.id + ".png"));
    urls.push(site + dir);
  }
  files.set("sitemap.xml", `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${urls.map(url => "  <url><loc>" + url + "</loc></url>").join("\n")}
</urlset>\n`);
  return files;
}

export function circuitGallery(): Plugin {
  return {
    name: "fastspice-gallery",
    generateBundle() {
      for (const [fileName, source] of galleryFiles()) this.emitFile({ type: "asset", fileName, source });
    },
    configureServer(server) {
      const types: Record<string, string> = { ".html": "text/html", ".css": "text/css", ".js": "text/javascript", ".png": "image/png", ".xml": "application/xml", ".md": "text/markdown", ".txt": "text/plain", ".json": "application/json", ".net":"text/plain" };
      const files = galleryFiles();
      server.middlewares.use((req, res, next) => {
        let path = (req.url ?? "").split("?")[0].slice(1);
        if (files.has(path + "/index.html")) {
          res.writeHead(308, { Location: "/" + path + "/" });
          res.end();
          return;
        }
        if (path.endsWith("/")) path += "index.html";
        const data = files.get(path);
        if (!data) return next();
        res.setHeader("Content-Type", types[extname(path)] ?? "text/plain");
        res.end(data);
      });
    },
  };
}
