// npm pack must include every engine exported by package.json and the binary notices.
import { readFileSync } from "node:fs";

for (const name of ["fastspice", "fastspice-relaxed", "fastspice-threads"]) {
  const bytes = readFileSync(`dist/${name}.wasm`);
  if (!WebAssembly.validate(bytes)) throw new Error(`Invalid module: ${name}.wasm`);
}
if (!readFileSync("dist/THIRD_PARTY_LICENSES.txt", "utf8").includes("BSIM4")) {
  throw new Error("Generate third-party notices before packing");
}
