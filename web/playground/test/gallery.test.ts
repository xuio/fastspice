import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { basename } from "node:path";
import circuits from "../gallery/circuits.json" with { type: "json" };
import plots from "../gallery/plots.json" with { type: "json" };
import { labPaths } from "../src/labs/catalog.ts";
import { studies } from "../src/optimizer/studies.ts";
import { galleryFiles } from "../gallery/site.ts";
import { guides } from "../guides/site.ts";
import { navigation } from "../workspace.ts";

const files = galleryFiles();
const root = "https://xuio.github.io/fastspice/";
const index = files.get("gallery/index.html").toString();

test("Optimize leads to the buck study and the RC speed test keeps its own permalink", () => {
  const demo = root + "optimize/rc-timing/";
  const home = navigation("Simulate", "./");
  assert.match(home, /href="\.\/optimize\/rc-timing\/">Try 1,000 RC simulations/);
  assert.match(index, /class="explore-lab" href="\.\.\/optimize\/rc-timing\/"/);
  assert.match(index, /Run 1,000 RC simulations/);
  const pages = new Map(files);
  pages.set("index.html", home);
  pages.set("optimize/custom/index.html", navigation("Optimize", "../../"));
  for (const [path, content] of pages) {
    if (!path.endsWith("index.html")) continue;
    const html = content.toString();
    assert.doesNotMatch(html, /href="[^"]*optimizer\.html/, path);
    const links = Array.from(html.matchAll(/href="([^"]*optimize\/rc-timing\/)"/g));
    const optimize = html.match(/class="mode" href="([^"]*optimize\/buck-converter\/)"/);
    assert.ok(optimize, path);
    assert.equal(new URL(optimize[1], root + path).href, root + "optimize/buck-converter/", path);
    if (!path.startsWith("optimize/")) assert.ok(links.length, path);
    for (const [, href] of links) assert.equal(new URL(href, root + path).href, demo, path);
  }
});

test("each bundled example has one gallery page, the original deck and its simulation", () => {
  const examples = readFileSync(new URL("../src/examples.ts", import.meta.url), "utf8");
  const sources = new Map(Array.from(examples.matchAll(/import (\w+) from "(.+?)\?raw"/g),
    ([, key, path]) => [key, new URL("../src/" + path, import.meta.url).href]));
  const bundled = new Map(Array.from(examples.matchAll(/id: "(\w+)".*?text: (\w+)/g),
    ([, id, key]) => [id, sources.get(key)]));
  assert.ok(bundled.size > 0);
  assert.equal(circuits.length, bundled.size);
  assert.equal(new Set(circuits.map(c => c.id)).size, bundled.size);
  for (const c of circuits) {
    const source = new URL("../../../" + c.source, import.meta.url);
    assert.equal(bundled.get(c.id), source.href);
    const dir = "gallery/" + c.slug + "/";
    const html = files.get(dir + "index.html").toString();
    assert.ok(index.includes('href="./' + c.slug + '/"'));
    assert.ok(html.includes('href="../../?example=' + c.id + '"'));
    assert.ok(html.includes('href="./' + basename(c.source) + '" download'));
    assert.deepEqual(files.get(dir + basename(c.source)), readFileSync(source));
    const image = files.get("gallery/plots/" + c.id + ".png");
    assert.equal(image.readUInt32BE(16), 1200);
    assert.equal(image.readUInt32BE(20), 520);
    assert.ok(plots[c.id].runs >= 1);
    assert.ok(html.includes(c.experiment.slice(0, 10)));
  }
});

test("sitemap lists one canonical URL per page, with unique titles and descriptions", () => {
  const sitemap = files.get("sitemap.xml").toString();
  const urls = Array.from(sitemap.matchAll(/<loc>(.*?)<\/loc>/g), m => m[1]);
  assert.equal(urls.length, circuits.length + 3 + guides.length + studies.length + labPaths.length);
  for(const s of studies) assert.ok(urls.includes(root + "optimize/" + s.slug + "/"));
  for(const path of labPaths) assert.equal(urls.filter(u=>u===root+path+"/").length,1);
  assert.ok(urls.includes(root));
  const titles = new Set(), descriptions = new Set();
  for (const [path, content] of files) {
    if (!path.endsWith("index.html")) continue;
    const url = root + path.slice(0, -"index.html".length);
    assert.ok(urls.includes(url));
    assert.ok(content.includes('<link rel="canonical" href="' + url + '">'));
    titles.add(content.match(/<title>(.+?)<\/title>/)[1]);
    descriptions.add(content.match(/<meta name="description" content="(.+?)">/)[1]);
  }
  assert.equal(titles.size, circuits.length + 2 + guides.length);
  assert.equal(descriptions.size, titles.size);
});

test("the public catalog points to original netlists and matching previews", () => {
  const catalog = JSON.parse(files.get("circuits.json").toString());
  const directory = files.get("llms.txt").toString();
  assert.equal(catalog.circuits.length, circuits.length);
  for (const [i, c] of circuits.entries()) {
    const deck = catalog.circuits[i];
    assert.equal(deck.id, c.id);
    assert.equal(deck.netlist, root + "gallery/" + c.slug + "/" + basename(c.source));
    assert.deepEqual(files.get(deck.netlist.slice(root.length)), readFileSync(new URL("../../../" + c.source, import.meta.url)));
    assert.deepEqual(deck.traces, c.traces);
    assert.equal(deck.preview.runs, plots[c.id].runs);
    assert.ok(files.has(deck.preview.image.slice(root.length)));
  }
  for (const tool of catalog.tools) {
    assert.ok(directory.includes(tool.url));
    assert.ok(files.get("sitemap.xml").includes("<loc>" + tool.url + "</loc>"));
  }
  for (const guide of guides) assert.ok(directory.includes(root + "guides/" + guide.slug + "/"));
});

test("structured data identifies each canonical guide and circuit", () => {
  for (const [path, content] of files) {
    if (!path.endsWith("index.html")) continue;
    const script = content.toString().match(/<script type="application\/ld\+json">([^<]+)<\/script>/);
    assert.ok(script, path);
    assert.equal(JSON.parse(script[1]).url, root + path.slice(0, -"index.html".length));
  }
});

test("the simulator links to the tools and scopes the sweep limit to RC", () => {
  const html = readFileSync(new URL("../index.html", import.meta.url), "utf8");
  assert.match(html, /name="description" content="[^"]*100,000 RC designs/);
  for (const path of ["guides", "optimize/buck-converter", "optimize/monte-carlo", "eye-diagram", "s-parameters", "loop-stability"]) {
    assert.ok(html.includes('href="./' + path + '/"'), path);
  }
});
