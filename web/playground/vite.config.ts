import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import { labPages } from "./lab-pages.ts";
import { workspacePages } from "./optimization-pages.ts";
import { circuitGallery } from "./gallery/site.ts";
import { pwaServiceWorker } from "./src/pwa/vite-plugin.ts"; // PWA

const repo = fileURLToPath(new URL("../..", import.meta.url));

/** Writes the licence texts of the bundled dependencies to dist/THIRD_PARTY_LICENSES.txt. */
function thirdPartyLicences(): Plugin {
  const deps: [string, string[]][] = [
    ["uplot", ["LICENSE"]],
    ["@bjorn3/browser_wasi_shim", ["LICENSE-MIT", "LICENSE-APACHE"]],
    // Netlist editor (CodeMirror 6 and its dependencies)
    ...[
      "@codemirror/state", "@codemirror/view", "@codemirror/language", "@codemirror/autocomplete",
      "@codemirror/commands", "@codemirror/lint", "@codemirror/streamparser", "@lezer/common",
      "@lezer/highlight", "@lezer/lr", "@marijn/find-cluster-break", "crelt", "style-mod", "w3c-keyname",
    ].map((n): [string, string[]] => [n, ["LICENSE"]]),
  ];
  return {
    name: "third-party-licences",
    apply: "build",
    generateBundle() {
      const parts = [
        "Third-party code in this build (fastspice itself: MIT-0, see LICENSE in the repository).\n",
      ];
      for (const [name, files] of deps) {
        const dir = fileURLToPath(new URL(`../node_modules/${name}/`, import.meta.url)); // workspace-hoisted
        const version = JSON.parse(readFileSync(join(dir, "package.json"), "utf8")).version;
        for (const f of files) {
          parts.push(`==== ${name} ${version}: ${f} ====\n\n${readFileSync(join(dir, f), "utf8")}`);
        }
      }
      this.emitFile({ type: "asset", fileName: "THIRD_PARTY_LICENSES.txt", source: parts.join("\n") });
    },
  };
}

export default defineConfig({
  // Relative asset URLs: dist/ works from any path (and from a plain static file server).
  base: "./",
  // The package's worker and .wasm are found through `new URL(..., import.meta.url)`;
  // pre-bundling would break those URLs.
  optimizeDeps: { exclude: ["fastspice"] },
  worker: { format: "es" },
  // Example decks are read from tests/decks of the repository.
  server: { fs: { allow: [repo] } },
  build: { rolldownOptions: { input: { labs: join(repo,"web/playground/labs/index.html"), playground: join(repo, "web/playground/index.html"), optimizer: join(repo, "web/playground/optimizer.html") } }, target: "es2022", chunkSizeWarningLimit: 1024 },
  plugins: [workspacePages(), labPages(), circuitGallery(), thirdPartyLicences(), pwaServiceWorker(["manifest.webmanifest", "icon.svg"])], // PWA
});
