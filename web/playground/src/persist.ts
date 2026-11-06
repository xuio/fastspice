// Keeps the user's deck together with its added files (Add files: .include/.lib targets)
// across reloads. The netlist and deck name also live in localStorage
// (synchronous, read at start-up); the files are binary and can be large, so they go to
// IndexedDB, in ONE record with a copy of the netlist (used when the localStorage write
// failed, e.g. over its quota). Files over the size cap stay in the session only and are
// marked in the file list; every failure leaves the playground working without persistence.

export interface ProjectFile {
  name: string;
  bytes: Uint8Array;
}

export interface SavedProject {
  v: 1;
  /** The deck text as last saved (null: an unedited example is shown, nothing to restore). */
  netlist: string | null;
  deckName: string;
  files: ProjectFile[];
}

/** Total size of the files kept across reloads (IndexedDB; the browser's quota is larger). */
export const FILES_CAP = 32 * 1024 * 1024;

/**
 * The files that fit under `cap` bytes in total, in insertion order (a file that does not
 * fit is skipped, a later smaller one may still fit), and the names left out.
 */
export function capFiles(files: Iterable<readonly [string, Uint8Array]>, cap = FILES_CAP): { kept: ProjectFile[]; dropped: string[] } {
  const kept: ProjectFile[] = [];
  const dropped: string[] = [];
  let total = 0;
  for (const [name, bytes] of files) {
    if (total + bytes.length <= cap) {
      kept.push({ name, bytes });
      total += bytes.length;
    } else dropped.push(name);
  }
  return { kept, dropped };
}

/** A stored record if it has the expected shape, else null (old format, corrupted, foreign). */
export function validProject(x: unknown): SavedProject | null {
  if (!x || typeof x !== "object") return null;
  const p = x as Partial<SavedProject>;
  if (p.v !== 1 || typeof p.deckName !== "string" || !Array.isArray(p.files)) return null;
  if (p.netlist !== null && typeof p.netlist !== "string") return null;
  const files = p.files.filter((f): f is ProjectFile => !!f && typeof f.name === "string" && f.name !== "" && f.bytes instanceof Uint8Array);
  return { v: 1, netlist: p.netlist ?? null, deckName: p.deckName, files };
}

/** Storage backend of the project record (IndexedDB in the browser, a fake in tests). */
export interface ProjectBackend {
  get(): Promise<unknown>;
  put(p: SavedProject): Promise<void>;
}

const DB = "fastspice-playground";
const OS = "project";
const KEY = "current";

/** The IndexedDB backend, or null when IndexedDB is unavailable (blocked, old browser). */
export function idbBackend(): ProjectBackend | null {
  let idb: IDBFactory | undefined;
  try {
    idb = globalThis.indexedDB;
  } catch {
    return null;
  }
  if (!idb) return null;
  let dbp: Promise<IDBDatabase> | null = null;
  const db = (): Promise<IDBDatabase> =>
    (dbp ??= new Promise<IDBDatabase>((resolve, reject) => {
      const rq = idb.open(DB, 1);
      rq.onupgradeneeded = () => rq.result.createObjectStore(OS);
      rq.onsuccess = () => resolve(rq.result);
      rq.onerror = () => reject(rq.error);
      rq.onblocked = () => reject(new Error("IndexedDB blocked"));
    }));
  const tx = <T>(mode: IDBTransactionMode, f: (s: IDBObjectStore) => IDBRequest<T>): Promise<T> =>
    db().then(
      (d) =>
        new Promise<T>((resolve, reject) => {
          const t = d.transaction(OS, mode);
          const rq = f(t.objectStore(OS));
          t.oncomplete = () => resolve(rq.result);
          t.onerror = () => reject(t.error);
          t.onabort = () => reject(t.error ?? new Error("IndexedDB transaction aborted"));
        }),
    );
  return {
    get: () => tx("readonly", (s) => s.get(KEY)),
    put: (p) => tx("readwrite", (s) => s.put(p, KEY)).then(() => undefined),
  };
}

export interface ProjectSnapshot {
  netlist: string | null;
  deckName: string;
  files: Iterable<readonly [string, Uint8Array]>;
}

/**
 * Debounced saver of the project record. `snapshot` is read when the save runs (the latest
 * state wins); `onSaved` gets the names left out by the cap (or null when saving failed).
 */
export class ProjectStore {
  private timer: ReturnType<typeof setTimeout> | null = null;
  private chain: Promise<void> = Promise.resolve();

  private readonly backend: ProjectBackend | null;
  private readonly snapshot: () => ProjectSnapshot;
  private readonly onSaved: (dropped: string[] | null) => void;
  private readonly delayMs: number;

  constructor(backend: ProjectBackend | null, snapshot: () => ProjectSnapshot, onSaved: (dropped: string[] | null) => void = () => {}, delayMs = 400) {
    this.backend = backend;
    this.snapshot = snapshot;
    this.onSaved = onSaved;
    this.delayMs = delayMs;
  }

  get available(): boolean {
    return this.backend !== null;
  }

  /**
   * Reads the stored project and hands it to `apply` (null: none, unavailable, invalid).
   * Saves requested meanwhile run after `apply`, so they cannot overwrite the stored files
   * with the not yet restored (empty) set. Never rejects.
   */
  restore(apply: (p: SavedProject | null) => void): Promise<void> {
    const backend = this.backend;
    this.chain = this.chain.then(async () => {
      let p: SavedProject | null = null;
      try {
        p = backend ? validProject(await backend.get()) : null;
      } catch {
        p = null;
      }
      try {
        apply(p);
      } catch {
        /* a failing apply must not block later saves */
      }
    });
    return this.chain;
  }

  /** Saves soon (coalesces bursts such as typing). */
  schedule(): void {
    if (!this.backend) return;
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = setTimeout(() => {
      this.timer = null;
      void this.saveNow();
    }, this.delayMs);
  }

  /** Saves now; saves run one after the other, so the last call's state is the stored one. */
  saveNow(): Promise<void> {
    const backend = this.backend;
    if (!backend) return Promise.resolve();
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
    this.chain = this.chain.then(async () => {
      const s = this.snapshot();
      const { kept, dropped } = capFiles(s.files);
      try {
        await backend.put({ v: 1, netlist: s.netlist, deckName: s.deckName, files: kept });
        this.onSaved(dropped);
      } catch {
        this.onSaved(null);
      }
    });
    return this.chain;
  }
}
