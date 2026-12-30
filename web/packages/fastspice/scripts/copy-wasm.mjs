// Copies the engine (wasm/, from web/scripts/build-wasm.sh or release-engine.sh) into dist/.
import { copyFileSync, existsSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const pkg = join(dirname(fileURLToPath(import.meta.url)), "..");
const src = join(pkg, "wasm", "fastspice.wasm");
if (!existsSync(src)) {
  console.error(`missing ${src}: run web/scripts/build-wasm.sh or release-engine.sh first`);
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
    if (name === "fastspice-threads.wasm") writeFileSync(to, await withLimits(readFileSync(f)));
    else copyFileSync(f, to);
    console.log(`dist/${name}: ${(statSync(f).size / 1048576).toFixed(1)} MiB`);
  } else rmSync(to, { force: true });
}

/**
 * The threads build with its shared memory limits in a custom section at the end (threads.ts
 * limitsSection): the page then needs no copy of the bytes next to the streaming compilation.
 * The module of a release has it already and stays as it is.
 */
async function withLimits(bytes) {
  const { LIMITS_SECTION, sharedMemoryImport } = await import("../dist/threads.js");
  const lim = sharedMemoryImport(bytes);
  if (!lim) throw new Error("fastspice-threads.wasm imports no shared memory");
  const name = Buffer.from(LIMITS_SECTION);
  const body = Buffer.alloc(1 + name.length + 8);
  body[0] = name.length;
  name.copy(body, 1);
  body.writeUInt32LE(lim.initial, 1 + name.length);
  body.writeUInt32LE(lim.maximum, 5 + name.length);
  if (body.length > 127) throw new Error("section too long for a one-byte length");
  const section = Buffer.concat([Buffer.from([0, body.length]), body]);
  return bytes.subarray(-section.length).equals(section) ? bytes : Buffer.concat([bytes, section]);
}
