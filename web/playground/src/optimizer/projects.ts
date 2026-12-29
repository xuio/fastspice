import { el } from "./plots.ts";
import type { Trace } from "./plots.ts";
import type { Point, Spec } from "./studies.ts";
import type { captureSetup } from "./settings";

export interface Selection {
  point: Point;
  trace: Trace;
  name?: string;
}
export interface Snapshot {
  setup: ReturnType<typeof captureSetup>;
  spec: Spec;
  results: Map<number, Point>;
  selected?: Selection;
  pinned?: Selection;
  bestTrace?: Trace;
  axes: string;
}
interface Project extends Snapshot {
  name: string;
  saved: number;
}
interface Entry {
  name: string;
  saved: number;
  selected?: number;
  unit: string;
  size: number;
  slug: string;
}
const store = "runs";
function connect() {
  return new Promise<IDBDatabase>((resolve, reject) => {
    const req = indexedDB.open("fastspice-optimizer-v1", 1);
    req.onupgradeneeded = () => {
      req.result.createObjectStore(store);
      req.result.createObjectStore("index", { autoIncrement: true }).createIndex("study", "slug");
    };
    req.onerror = () => reject(req.error);
    req.onblocked = () => reject(Error("Local storage is blocked."));
    req.onsuccess = () => resolve(req.result);
  });
}

// Store a small index separately so browsing saved 100k-point sweeps does
// not read every waveform and measurement into memory. Commit both together.
async function transaction<T>(write: boolean, run: (tx: IDBTransaction) => IDBRequest<T>): Promise<T> {
  const db = await connect();
  try {
    return await new Promise<T>((resolve, reject) => {
      const tx = db.transaction([store, "index"], write ? "readwrite" : "readonly");
      tx.onabort = () => reject(tx.error || Error("Could not save this project."));
      const request = run(tx);
      tx.oncomplete = () => resolve(request.result);
    });
  } finally {
    db.close();
  }
}

export function projectDialog(
  slug: string,
  snapshot: () => Snapshot,
  open: (p: Snapshot) => void,
  compare: (p: Project) => void,
) {
  const dialog = el("library") as HTMLDialogElement;
  const name = el("project-name") as HTMLInputElement;
  const list = el("saved-list");
  const save = el("save-project") as HTMLButtonElement;
  async function action(run: () => Promise<void>) {
    if (list.inert) return;
    el("project-error").textContent = "";
    list.inert = save.disabled = true;
    try {
      await run();
    } catch (e) {
      el("project-error").textContent = e instanceof Error ? e.message : "Browser storage is unavailable.";
    } finally {
      list.inert = save.disabled = false;
    }
  }
  function button(label: string, run: () => Promise<void>) {
    const b = document.createElement("button");
    b.type = "button";
    b.textContent = label;
    b.onclick = () => void action(run);
    return b;
  }
  async function refresh() {
    const rows: { id: IDBValidKey; data: Entry }[] = [];
    await transaction(false, (tx) => {
      const req = tx.objectStore("index").index("study").openCursor(slug, "prev");
      req.onsuccess = () => {
        const cursor = req.result;
        if (!cursor) return;
        rows.push({ id: cursor.primaryKey, data: cursor.value });
        cursor.continue();
      };
      return req;
    });
    list.replaceChildren();
    if (!rows.length) list.textContent = "No saved projects for this study yet.";
    for (const { id, data } of rows) {
      const row = document.createElement("div");
      const title = document.createElement("strong");
      title.textContent = data.name;
      const note = document.createElement("small");
      note.textContent =
        new Date(data.saved).toLocaleString() +
        " · " +
        (data.size ? data.size.toLocaleString() + " designs" : "Setup only") +
        (data.selected === undefined ? "" : " · " + Number(data.selected.toPrecision(6)) + " " + data.unit);
      const get = () => transaction<Project>(false, (tx) => tx.objectStore(store).get(id));
      row.append(
        title,
        note,
        button("Open", async () => {
          open(await get());
          dialog.close();
        }),
      );
      if (data.selected !== undefined)
        row.append(
          button("Pin trace", async () => {
            compare(await get());
            dialog.close();
          }),
        );
      row.append(
        button("Delete", async () => {
          if (!confirm("Delete “" + data.name + "” from this browser?")) return;
          await transaction(true, (tx) => {
            tx.objectStore(store).delete(id);
            return tx.objectStore("index").delete(id);
          });
          await refresh();
        }),
      );
      list.append(row);
    }
  }
  el("projects").onclick = () => {
    dialog.showModal();
    name.focus();
    void action(refresh);
  };
  el("close-projects").onclick = () => dialog.close();
  el("project-form").onsubmit = (e) => {
    e.preventDefault();
    void action(async () => {
      if (!name.value.trim()) throw Error("Enter a project name.");
      const p: Project = { ...snapshot(), name: name.value.trim(), saved: Date.now() };
      const entry: Entry = {
        slug,
        name: p.name,
        saved: p.saved,
        selected: p.selected?.point.value,
        unit: p.spec.unit,
        size: p.results.size,
      };
      await transaction(true, (tx) => {
        const put = tx.objectStore("index").add(entry);
        put.onsuccess = () => {
          try {
            tx.objectStore(store).add(p, put.result);
          } catch {
            tx.abort();
          }
        };
        return put;
      });
      name.value = "";
      await refresh();
    });
  };
}
