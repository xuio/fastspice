// Vite plugin: emits sw.js with the precache list of the build, versioned by a hash over the
// content of the app files (and the names of the extra public files), so every change to
// the app, the worker or the wasm yields a new service worker and an update prompt.
import type { Plugin } from "vite";
import { appAsset, precacheList, serviceWorkerSource } from "./sw-source.ts";

export function pwaServiceWorker(publicFiles: string[]): Plugin {
  return {
    name: "fastspice-pwa-sw",
    apply: "build",
    enforce: "post",
    generateBundle: {
      order: "post",
      async handler(_opts, bundle) {
        const names = Object.keys(bundle).filter(appAsset).sort();
        const enc = new TextEncoder();
        const parts: Uint8Array[] = [];
        for (const n of names) {
          const f = bundle[n];
          parts.push(enc.encode(`\0${n}\0`));
          if (f.type === "chunk") parts.push(enc.encode(f.code));
          else parts.push(typeof f.source === "string" ? enc.encode(f.source) : f.source);
        }
        parts.push(enc.encode(publicFiles.join("\0")));
        const all = new Uint8Array(parts.reduce((s, p) => s + p.length, 0));
        let off = 0;
        for (const p of parts) {
          all.set(p, off);
          off += p.length;
        }
        const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", all));
        const version = [...digest.slice(0, 6)].map((b) => b.toString(16).padStart(2, "0")).join("");
        this.emitFile({
          type: "asset",
          fileName: "sw.js",
          source: serviceWorkerSource(version, precacheList([...names, ...publicFiles])),
        });
      },
    },
  };
}
