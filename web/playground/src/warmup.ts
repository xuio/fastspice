// Engine warm-up at page open: one tiny transient run in a background
// worker right after the module has compiled. The first run of a page pays the first worker
// start (worker script load and parse, ~0.3 s measured) and runs the engine's hot code
// before the browser has optimized it (V8 compiles wasm lazily and tiers hot functions up
// to TurboFan in the background, ~+0.1-0.3 s on the first run); this run pays both while the
// user is still reading or editing. Its result is discarded; a failure only means no warm-up.

import type { Fastspice } from "fastspice";

/** Switching converter in miniature: MOSFET, diode, inductor, PULSE (the common hot paths). */
export const WARMUP_DECK = `* fastspice warm-up (discarded)
V1 g0 0 PULSE(0 5 0 10n 10n 0.4u 1u)
R1 g0 g 10
M1 d g 0 0 NM
.model NM NMOS(Vto=2 Kp=20m)
L1 vin d 10u
V2 vin 0 12
D1 d o DX
.model DX D(Is=1e-14 Rs=0.05)
C1 o 0 10u
R2 o 0 50
.tran 0 20u 0 20n
.end
`;

/**
 * Starts the warm-up run; resolves when it ended (never rejects). `signal` cancels it (the
 * worker is terminated at once).
 */
export async function warmUp(engine: Fastspice, signal?: AbortSignal): Promise<void> {
  try {
    await engine.run(WARMUP_DECK, { deckName: "warmup.net", args: ["--no-raw"], signal });
  } catch {
    // cancelled or failed: the next real run simply starts cold
  }
}
