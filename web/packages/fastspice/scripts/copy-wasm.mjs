// Copies the engine (wasm/fastspice.wasm, from web/scripts/build-wasm.sh) into dist/.
import { copyFileSync, existsSync, mkdirSync, rmSync, statSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const pkg = join(dirname(fileURLToPath(import.meta.url)), "..");
const src = join(pkg, "wasm", "fastspice.wasm");
if (!existsSync(src)) {
  console.error(`missing ${src}: run web/scripts/build-wasm.sh first`);
  process.exit(1);
}
mkdirSync(join(pkg, "dist"), { recursive: true });
copyFileSync(src, join(pkg, "dist", "fastspice.wasm"));
console.log(`dist/fastspice.wasm: ${(statSync(src).size / 1048576).toFixed(1)} MiB`);
// optional: the relaxed-SIMD and threads builds (build-wasm.sh); the package falls back to
// the next build (threads -> relaxed -> plain). A stale copy of a build not built is removed.
for (const name of ["fastspice-relaxed.wasm", "fastspice-threads.wasm"]) {
  const f = join(pkg, "wasm", name);
  const to = join(pkg, "dist", name);
  if (existsSync(f)) {
    copyFileSync(f, to);
    console.log(`dist/${name}: ${(statSync(f).size / 1048576).toFixed(1)} MiB`);
  } else rmSync(to, { force: true });
}
