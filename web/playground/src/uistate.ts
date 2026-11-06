// persisted chrome layout (editor column / bottom panel collapsed).
// Pure: parse + serialise only; main.ts owns the DOM and localStorage.

export const UI_STATE_KEY = "fastspice-playground-ui";

export interface UiState {
  editorCollapsed: boolean;
  bottomCollapsed: boolean;
}

export const UI_STATE_DEFAULT: Readonly<UiState> = { editorCollapsed: false, bottomCollapsed: false };

/** Sanitises a stored value: anything that is not a JSON object with boolean fields falls back
 *  to the default per field (unknown fields are dropped). Never throws. */
export function parseUiState(raw: string | null | undefined): UiState {
  const out: UiState = { ...UI_STATE_DEFAULT };
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 1000) return out;
  let v: unknown;
  try {
    v = JSON.parse(raw);
  } catch {
    return out;
  }
  if (typeof v !== "object" || v === null || Array.isArray(v)) return out;
  const o = v as Record<string, unknown>;
  if (typeof o.editorCollapsed === "boolean") out.editorCollapsed = o.editorCollapsed;
  if (typeof o.bottomCollapsed === "boolean") out.bottomCollapsed = o.bottomCollapsed;
  return out;
}

export function serializeUiState(s: UiState): string {
  return JSON.stringify({ editorCollapsed: !!s.editorCollapsed, bottomCollapsed: !!s.bottomCollapsed });
}
