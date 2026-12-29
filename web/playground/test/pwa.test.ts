import assert from "node:assert/strict";
import { test } from "node:test";
import { defaultThreads, moduleCandidates } from "fastspice";
import { RELAXED_PROBE, THREADS_PROBE } from "fastspice/probes";
import { engineKind, precacheList, serviceWorkerSource } from "../src/pwa/sw-source.ts";

test("precache list: shell first, sorted, no sw.js or maps", () => {
  assert.deepEqual(precacheList(["guides/foo/index.html", "circuits.json", "llms.txt", "reference.md", "gallery/index.html", "gallery/plots/a.png", "sitemap.xml", "index.html", "assets/b.js", "sw.js", "assets/b.js.map", "assets/a.wasm"]), [
    "./", "./assets/a.wasm", "./assets/b.js", "./index.html",
  ]);
});

test("service worker source is valid JavaScript with the version and list", () => {
  const src = serviceWorkerSource("abc123", ["./", "./index.html"]);
  assert.doesNotThrow(() => new Function("self", "caches", src));
  assert.match(src, /"fastspice-abc123"/);
  assert.match(src, /\["\.\/","\.\/index\.html"\]/);
});

test("service worker: precache on install, cached shell for page loads, network for the rest; COOP/COEP on what it serves", async () => {
  const handlers: Record<string, (e: unknown) => void> = {};
  const store = new Map<string, Map<string, string>>();
  const caches = {
    open: async (n: string) => {
      if (!store.has(n)) store.set(n, new Map());
      const m = store.get(n)!;
      return {
        addAll: async (urls: (string | Request)[]) => urls.forEach((req) => {
          const u = typeof req === "string" ? req : req.url;
          m.set(u, `body of ${u}`);
        }),
        match: async (u: string) => (m.has(u) ? new Response(m.get(u), { headers: { "Content-Type": "text/plain" } }) : undefined),
      };
    },
    keys: async () => [...store.keys()],
    delete: async (n: string) => store.delete(n),
  };
  store.set("fastspice-old", new Map());
  const self = {
    registration: { scope: "https://x.io/app/" },
    addEventListener: (t: string, h: (e: unknown) => void) => (handlers[t] = h),
    clients: { claim: async () => {} },
    skipWaiting: () => {},
  };
  // network: a 304 for b.js (no body: passed through as it is), else a 200
  const network = async (req: { url: string }) => (req.url.endsWith("/b.js") ? new Response(null, { status: 304 }) : new Response("network"));
  new Function("self", "caches", "fetch", serviceWorkerSource("v1", ["./", "./index.html", "./optimizer.html", "./labs/index.html", "./eye-diagram/index.html", "./optimize/rc-timing/index.html", "./assets/a.js", "./assets/b.js", "./assets/c.js"]))(self, caches, network);
  let wait: Promise<unknown> = Promise.resolve();
  handlers.install({ waitUntil: (p: Promise<unknown>) => (wait = p) });
  await wait;
  handlers.activate({ waitUntil: (p: Promise<unknown>) => (wait = p) });
  await wait;
  assert.deepEqual([...store.keys()], ["fastspice-v1"]);
  // cache misses of precached files go to the network
  store.get("fastspice-v1")!.delete("https://x.io/app/assets/b.js");
  store.get("fastspice-v1")!.delete("https://x.io/app/assets/c.js");
  const get = async (url: string, mode = "no-cors") => {
    let res: unknown = "not handled";
    handlers.fetch({ request: { method: "GET", url, mode }, respondWith: (p: Promise<unknown>) => (res = p) });
    const r = await res;
    if (!(r instanceof Response)) return r;
    const coi = `${r.headers.get("Cross-Origin-Opener-Policy")} ${r.headers.get("Cross-Origin-Embedder-Policy")}`;
    return `${r.status} ${await r.text()} | ${r.headers.get("Content-Type") ?? "-"} | ${coi}`;
  };
  const COI = "same-origin require-corp";
  for(const route of ["labs", "eye-diagram"]) assert.equal(await get(`https://x.io/app/${route}/`,"navigate"), `200 body of https://x.io/app/${route}/index.html | text/plain | ${COI}`);
  assert.equal(await get("https://x.io/app/optimizer.html","navigate"), `200 body of https://x.io/app/optimizer.html | text/plain | ${COI}`);
  assert.equal(await get("https://x.io/app/optimize/rc-timing/?a=1","navigate"), `200 body of https://x.io/app/optimize/rc-timing/index.html | text/plain | ${COI}`);
  for (const path of ["new-lab/", "new-lab/assets/editor.js", "labs", "optimize/unknown/", "gallery", "gallery/?q=RC", "gallery/555-timer/", "gallery/555-timer/example.net", "sitemap.xml", "google123abc.html"]) {
    assert.equal(await get("https://x.io/app/" + path, "navigate"), "not handled");
  }
  assert.equal(await get("https://x.io/app/?example=rc", "navigate"), `200 body of https://x.io/app/ | text/plain | ${COI}`);
  assert.equal(await get("https://x.io/app/?embed#s=1", "navigate"), `200 body of https://x.io/app/ | text/plain | ${COI}`);
  assert.equal(await get("https://x.io/app/assets/a.js"), `200 body of https://x.io/app/assets/a.js | text/plain | ${COI}`);
  assert.equal(await get("https://x.io/app/assets/c.js"), `200 network | text/plain;charset=UTF-8 | ${COI}`);
  assert.equal(await get("https://x.io/app/assets/b.js"), "304  | - | null null");
  assert.equal(await get("https://x.io/app/other.json"), "not handled");
  assert.equal(await get("https://api.github.com/gists/1"), "not handled");
});

test("engineKind: the three engine builds by emitted name", () => {
  assert.equal(engineKind("assets/fastspice-W7haaP5m.wasm"), "plain");
  assert.equal(engineKind("assets/fastspice-relaxed-DTexFlQH.wasm"), "relaxed");
  assert.equal(engineKind("assets/fastspice-threads-De_-itXm.wasm"), "threads");
  assert.equal(engineKind("fastspice.wasm"), "plain");
  assert.equal(engineKind("assets/other-1.wasm"), null);
  assert.equal(engineKind("assets/fastspice-a.js"), null);
});

// A service worker over a fake cache and network; `probes` decides which probe validates.
async function engineWorker(probes: { threads: boolean; relaxed: boolean }, cores: number) {
  const handlers: Record<string, (e: unknown) => void> = {};
  const m = new Map<string, string>();
  const fetched: string[] = [];
  const cache = {
    addAll: async (urls: (string | Request)[]) => urls.forEach((req) => {
          const u = typeof req === "string" ? req : req.url;
          m.set(u, `body of ${u}`);
        }),
    match: async (u: string) => (m.has(u) ? new Response(m.get(u)) : undefined),
    put: async (u: string, r: Response) => void m.set(u, `cached ${await r.text()}`),
  };
  const caches = { open: async () => cache, keys: async () => [], delete: async () => true };
  const self = {
    registration: { scope: "https://x.io/app/" },
    navigator: { hardwareConcurrency: cores },
    addEventListener: (t: string, h: (e: unknown) => void) => (handlers[t] = h),
    clients: { claim: async () => {} },
    skipWaiting: () => {},
  };
  const network = async (req: { url: string }) => {
    fetched.push(req.url);
    return Object.defineProperty(new Response(`network ${req.url}`), "type", { value: "basic" });
  };
  const same = (a: Uint8Array, b: Uint8Array) => a.length === b.length && a.every((x, i) => x === b[i]);
  const wasm = { validate: (b: Uint8Array) => (same(b, THREADS_PROBE) ? probes.threads : same(b, RELAXED_PROBE) ? probes.relaxed : false) };
  const assets = ["./", "./index.html", "./assets/fastspice-P1.wasm", "./assets/fastspice-relaxed-R1.wasm", "./assets/fastspice-threads-T1.wasm"];
  new Function("self", "caches", "fetch", "WebAssembly", serviceWorkerSource("v1", assets))(self, caches, network, wasm);
  let wait: Promise<unknown> = Promise.resolve();
  handlers.install({ waitUntil: (p: Promise<unknown>) => (wait = p) });
  await wait;
  const get = async (url: string) => {
    let res: unknown;
    handlers.fetch({ request: { method: "GET", url, mode: "cors" }, respondWith: (p: Promise<unknown>) => (res = p) });
    return (await (res as Promise<Response>)).text();
  };
  const engines = [...m.keys()].filter((u) => u.endsWith(".wasm")).map((u) => u.replace(/.*\/assets\//, ""));
  return { engines, fetched, get };
}

test("service worker: precaches only the engine build the package picks (moduleCandidates order)", async () => {
  const file = { threads: "fastspice-threads-T1.wasm", relaxed: "fastspice-relaxed-R1.wasm", plain: "fastspice-P1.wasm" };
  for (const threads of [false, true]) {
    for (const relaxed of [false, true]) {
      for (const cores of [1, 2, 3, 16]) {
        const want = moduleCandidates({ threads, relaxed, engineThreads: defaultThreads(cores) })[0];
        const { engines } = await engineWorker({ threads, relaxed }, cores);
        assert.deepEqual(engines, [file[want]], `threads ${threads} relaxed ${relaxed} cores ${cores}`);
      }
    }
  }
});

test("service worker: another engine build is cached on demand, then served from the cache", async () => {
  const w = await engineWorker({ threads: true, relaxed: true }, 8);
  assert.deepEqual(w.engines, ["fastspice-threads-T1.wasm"]);
  const relaxed = "https://x.io/app/assets/fastspice-relaxed-R1.wasm";
  assert.equal(await w.get(relaxed), `network ${relaxed}`);
  assert.equal(await w.get(relaxed), `cached network ${relaxed}`);
  const threads = "https://x.io/app/assets/fastspice-threads-T1.wasm";
  assert.equal(await w.get(threads), `body of ${threads}`);
  assert.deepEqual(w.fetched, [relaxed]);
});

test("service worker: two files of one engine build fail the build", () => {
  assert.throws(() => serviceWorkerSource("v", ["./assets/fastspice-A.wasm", "./assets/fastspice-B.wasm"]), /two plain/);
});

test("only pre-labs upgrades auto-activate and repair broken lab routes without reloading open editors", async () => {
  const scope = "https://x.io/app/";
  const pages = ["", "labs/?demo=1#test", "eye-diagram/", "labs/index.html", "optimize/rc-timing/", "gallery/"];
  for (const legacy of [true, false]) {
    const handlers = {};
    let skipped = false;
    const navigations: string[] = [];
    const clients = {
      claim: async () => {},
      matchAll: async () => pages.map(path => ({
        url: scope + path,
        navigate: async (url: string) => { navigations.push(url); },
      })),
    };
    const self = {
      registration: { scope, active: {} }, clients,
      addEventListener: (key, fn) => { handlers[key] = fn; },
      skipWaiting: async () => { skipped = true; },
    };
    const caches = {
      keys: async () => ["fastspice-old", "fastspice-new"],
      delete: async () => true,
      open: async () => ({
        match: async (url: string) => url === scope || (!legacy && url === scope + "labs/index.html"),
        addAll: async (requests: Request[]) => {
          assert.ok(!skipped);
          assert.deepEqual(requests.map(r => [r.url, r.cache]), [
            [scope, "reload"], [scope + "labs/index.html", "reload"],
          ]);
        },
      }),
    };
    new Function("self", "caches", serviceWorkerSource("new", ["./", "./labs/index.html"]))(self, caches);
    for (const phase of ["install", "activate"]) {
      let wait;
      handlers[phase]({ waitUntil: p => { wait = p; } });
      await wait;
    }
    assert.equal(skipped, legacy);
    assert.deepEqual(navigations, legacy ? [scope + pages[1], scope + pages[2]] : []);
  }
});
