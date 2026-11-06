// Run requests before the engine is ready (DOM-free, node:test imports it). Root cause of the
// "first Run click ignored" bug: the Run button was `disabled` until the worker/wasm loaded, so a
// click in that window was swallowed by the browser, and Ctrl+Enter hit `if (!engine) return`.
// Now a request before ready is QUEUED (the button says "Loading engine…") and starts the moment
// the engine is ready; repeated requests while queued keep one queued run; Esc cancels it; if
// the engine fails to load the queued run is dropped with the error shown (never silently).

export type GateState = "loading" | "queued" | "ready" | "failed";

export class RunGate {
  private st: GateState = "loading";
  private readonly start: () => void;
  private readonly changed: (s: GateState) => void;

  /** `start` runs the deck (engine ready); `changed` updates the button/status. */
  constructor(start: () => void, changed: (s: GateState) => void = () => {}) {
    this.start = start;
    this.changed = changed;
  }

  get state(): GateState {
    return this.st;
  }

  private set(s: GateState): void {
    if (this.st === s) return;
    this.st = s;
    this.changed(s);
  }

  /** A Run click / Ctrl+Enter. Returns what happened (never nothing). */
  request(): "started" | "queued" | "failed" {
    if (this.st === "ready") {
      this.start();
      return "started";
    }
    if (this.st === "failed") return "failed";
    this.set("queued");
    return "queued";
  }

  /** Esc while queued: drops the queued run. True if there was one. */
  cancel(): boolean {
    if (this.st !== "queued") return false;
    this.set("loading");
    return true;
  }

  /** The engine is ready: a queued run starts now. */
  ready(): void {
    const queued = this.st === "queued";
    this.set("ready");
    if (queued) this.start();
  }

  /** The engine failed to load: a queued run cannot start (the caller shows the error). */
  failed(): void {
    this.set("failed");
  }
}
