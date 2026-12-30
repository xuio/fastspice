# FastSpice for the browser

Run LTspice-compatible netlists locally in Web Workers. The package includes TypeScript
declarations and three WebAssembly builds. The engine selects a compatible build at startup.

[Playground](https://xuio.github.io/fastspice/) · [Source and CLI](https://github.com/xuio/fastspice)

```sh
npm install https://github.com/xuio/fastspice/releases/download/v1.2.0/fastspice-1.2.0.tgz
```

```js
import { createFastspice } from "fastspice";

const engine = await createFastspice();
try {
  const result = await engine.run(`* RC step
V1 in 0 PULSE(0 1 1u 1n 1n 1m 2m)
R1 in out 1k
C1 out 0 100n
.tran 0 300u 0 1u
.meas TRAN vout FIND V(out) AT 101u
.end
`);
  if (result.exitCode) throw new Error(result.stderr);
  console.log(result.meas.vout); // approximately 0.6321 V
} finally {
  engine.dispose();
}
```

Reuse the engine across a batch. Read `result.measAll` for stepped measurements,
`result.waveform` for samples and `result.raw` for LTspice raw bytes.

For Vite, set `optimizeDeps: { exclude: ["fastspice"] }` and `worker: { format: "es" }`
so worker and WebAssembly URLs resolve relative to the module. Serve the built assets
over HTTP or HTTPS. Multithreading requires cross-origin isolation; decks with many transistors
then run on up to four threads, all others on the single-thread build, which starts faster.

The engine of the package also has coils on a magnetic core with hysteresis (`Hc=`, `Bs=`,
`Br=`, ...), the memory interface test (`ddr`) and the eye of a data link (`link`); the package has
no functions of its own for the last two. An engine built from source with
`build-wasm.sh` refuses them by name.

To build and install a local tarball, follow the
[packaging guide](https://github.com/xuio/fastspice/tree/main/.github/packaging).
