// Safe localStorage access. Every access can throw: storage disabled or
// blocked (cookies off, some private modes: even reading `window.localStorage` throws a
// SecurityError), or a write over the quota (big decks). The playground must start and run
// without storage, so every call here catches and reports failure by its return value.

function store(): Storage | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null; // the property getter itself throws when storage is blocked
  }
}

/** The stored string, or null when absent or storage is unavailable. */
export function storeGet(key: string): string | null {
  try {
    return store()?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

/** Stores `value`; false when storage is unavailable or full (the value is then not kept). */
export function storeSet(key: string, value: string): boolean {
  try {
    const s = store();
    if (!s) return false;
    s.setItem(key, value);
    return true;
  } catch {
    return false;
  }
}

/** Removes `key`; never throws. */
export function storeRemove(key: string): void {
  try {
    store()?.removeItem(key);
  } catch {
    /* blocked: nothing stored either */
  }
}
