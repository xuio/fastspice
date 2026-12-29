// Service worker source, generated at build time (pure; used by the Vite plugin and the tests).
//
// Strategy: on install, precache the files of the build (app shell, worker, licences, manifest,
// icon) and ONE engine build, the one the package will load in this browser (the same probes and
// order as its moduleCandidates: threads -> relaxed -> plain; all three were
// ~+12 MB on the first visit), in a cache named after the build hash. The other engine builds
// are cached on demand, the first time the page fetches one (e.g. the threads build cannot
// reserve its shared memory and the package falls back to relaxed). Serve those from the
// cache, everything else from the network. A new build installs next to the old one and waits; the page shows an
// update prompt and sends "skip-waiting" when the user accepts. Old caches are deleted on activate.
//
// Cross-origin isolation: every response the worker serves carries
// Cross-Origin-Opener-Policy: same-origin and Cross-Origin-Embedder-Policy: require-corp, so
// once the worker controls the page (from the second load on; no forced reload) the page is
// crossOriginIsolated and the package may load its threads build (SharedArrayBuffer). GitHub
// Pages cannot send these headers itself; our own worker owns the scope, so no
// coi-serviceworker. The only cross-origin fetch (the gist API) is CORS, which require-corp
// allows. Without the worker (first load, private mode, no SW support) the page is not
// isolated and the package falls back to the relaxed or plain build.

import { labPaths } from "../labs/catalog.ts";
import { DEFAULT_MAX_THREADS, type ModuleKind, RELAXED_PROBE, THREADS_PROBE } from "fastspice/probes";

/** Engine build of an emitted file name (Vite: `fastspice-relaxed-<hash>.wasm`), or null. */
export function engineKind(file: string): ModuleKind | null {
  const m = /(?:^|\/)fastspice(?:-(relaxed|threads))?(?:-[\w-]+)?\.wasm$/.exec(file);
  if (!m) return null;
  return (m[1] as ModuleKind | undefined) ?? "plain";
}

export function serviceWorkerSource(version: string, assets: string[]): string {
  const engine: Partial<Record<ModuleKind, string>> = {};
  const shell: string[] = [];
  for (const a of assets) {
    const k = engineKind(a);
    if (!k) shell.push(a);
    else if (engine[k]) throw new Error(`service worker: two ${k} engine builds (${engine[k]}, ${a})`);
    else engine[k] = a;
  }
  return `// fastspice playground service worker (generated; build ${version})
const CACHE = ${JSON.stringify(`fastspice-${version}`)};
const SHELL = ${JSON.stringify(shell)};
const ENGINE = ${JSON.stringify(engine)};
const THREADS_PROBE = ${JSON.stringify([...THREADS_PROBE])};
const RELAXED_PROBE = ${JSON.stringify([...RELAXED_PROBE])};
const DEFAULT_MAX_THREADS = ${DEFAULT_MAX_THREADS};
const scope = new URL(self.registration.scope);
const urlOf = (a) => new URL(a, scope).href;
const PRECACHED = new Set(SHELL.map(urlOf));
const ENGINE_URLS = new Set(Object.values(ENGINE).map(urlOf));
const LAB_ROUTES = new Set(${JSON.stringify(labPaths)}.map(path => urlOf(path + "/")));

function validates(bytes) {
  try {
    return WebAssembly.validate(new Uint8Array(bytes));
  } catch {
    return false;
  }
}

// The engine build the package loads here: its moduleCandidates order with its probes and
// defaultThreads. A page this worker controls is cross-origin isolated (the headers below), so
// isolation is not probed (the worker itself is not isolated).
function engineChoice() {
  const hc0 = self.navigator && self.navigator.hardwareConcurrency;
  const hc = Number.isFinite(hc0) && hc0 > 0 ? Math.floor(hc0) : 1;
  const engineThreads = Math.max(1, Math.min(hc - 1, DEFAULT_MAX_THREADS));
  const relaxed = validates(RELAXED_PROBE);
  const order = [];
  if (relaxed && engineThreads > 1 && validates(THREADS_PROBE)) order.push("threads");
  if (relaxed) order.push("relaxed");
  order.push("plain");
  return order.find((k) => ENGINE[k]);
}

// Before the labs existed, unknown routes returned the root HTML. On a
// nested URL its scripts 404, so the usual update prompt cannot run.
async function legacyShell(keys) {
  for (const key of keys) {
    if (key === CACHE || !key.startsWith("fastspice-")) continue;
    const cache = await caches.open(key);
    if (await cache.match(scope.href) && !(await cache.match(urlOf("labs/index.html")))) return true;
  }
  return false;
}

self.addEventListener("install", (e) => {
  const k = engineChoice();
  const files = k ? [...SHELL, ENGINE[k]] : SHELL;
  e.waitUntil((async () => {
    const cache = await caches.open(CACHE);
    // Do not install an HTTP-cached HTML file pointing at last build's chunks.
    await cache.addAll(files.map(path => path === "./" || path.endsWith(".html")
      ? new Request(urlOf(path), { cache: "reload" }) : urlOf(path)));
    if (self.registration.active && await legacyShell(await caches.keys())) await self.skipWaiting();
  })());
});

self.addEventListener("activate", (e) => {
  e.waitUntil((async () => {
    const keys = await caches.keys();
    const repair = await legacyShell(keys);
    await Promise.all(keys.filter(k => k.startsWith("fastspice-") && k !== CACHE).map(k => caches.delete(k)));
    await self.clients.claim();
    if (!repair) return;
    for (const client of await self.clients.matchAll({ type: "window" })) {
      const url = new URL(client.url);
      url.search = url.hash = "";
      // Leave open editors, simulations and other tabs untouched. A navigation
      // waits for activation to finish, so never await it inside activate.
      if (LAB_ROUTES.has(url.href)) client.navigate(client.url).catch(() => {});
    }
  })());
});

self.addEventListener("message", (e) => {
  if (e.data === "skip-waiting") self.skipWaiting();
});

// The response with the isolation headers (same body and status); opaque responses and
// statuses without a body are passed through as they are.
const NO_BODY = new Set([101, 204, 205, 304]);
function isolated(res) {
  if (!res || res.type === "opaque" || res.type === "opaqueredirect" || res.status === 0 || NO_BODY.has(res.status)) return res;
  const headers = new Headers(res.headers);
  headers.set("Cross-Origin-Opener-Policy", "same-origin");
  headers.set("Cross-Origin-Embedder-Policy", "require-corp");
  return new Response(res.body, { status: res.status, statusText: res.statusText, headers });
}

self.addEventListener("fetch", (e) => {
  const req = e.request;
  if (req.method !== "GET") return;
  const url = new URL(req.url);
  if (url.origin !== scope.origin) return;
  url.hash = "";
  url.search = "";
  // Serve only exact build entries. Unknown routes, gallery pages, redirects
  // and files added by a newer release must reach the static host.
  if (url.href !== scope.href && url.pathname.endsWith("/")) url.pathname += "index.html";
  if (ENGINE_URLS.has(url.href)) {
    // an engine build: from the cache, else from the network into the cache (on demand)
    e.respondWith(
      caches.open(CACHE).then(async (c) => {
        const hit = await c.match(url.href);
        if (hit) return hit;
        const res = await fetch(req);
        if (res.ok && res.type === "basic") await c.put(url.href, res.clone());
        return res;
      }).then(isolated),
    );
    return;
  }
  if (!PRECACHED.has(url.href)) return;
  e.respondWith(caches.open(CACHE).then((c) => c.match(url.href)).then((hit) => hit || fetch(req)).then(isolated));
});
`;
}

export function appAsset(path: string): boolean {
  return !path.startsWith("gallery/") && !path.startsWith("guides/") && !["sitemap.xml", "reference.md", "llms.txt", "circuits.json"].includes(path) && path !== "sw.js" && !path.endsWith(".map");
}

/** Asset list for the service worker: "./" plus the app assets, without the static site, worker or source maps. */
export function precacheList(files: string[]): string[] {
  const out = new Set<string>(["./"]);
  for (const f of [...files].sort()) {
    if (!appAsset(f)) continue;
    out.add(`./${f}`);
  }
  return [...out];
}
