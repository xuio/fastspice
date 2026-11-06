// .meas results from an LTspice-style .log (as fastspice and LTspice write it).
//
// Plain runs print one line per measurement:
//   name: v(out)=0.632 at 0.00101          FIND ... AT  -> the value
//   name: v(out)=0.5 AT 0.000693            WHEN         -> the time/frequency after AT
//   name: AVG(v(out))=0.5 FROM 1e-05 TO 3e-03
//   name=0.0021972 FROM 0.000115 TO 0.002312   TRIG/TARG
//   name: v(out)=(-2.58dB,-35.1°) at 1234   complex (AC): magnitude in dB and phase in degrees
// .step runs print a table per measurement ("Measurement: name", a header, one row per step);
// the first value column is the result.

export interface MeasValue {
  /** The result; for complex results the magnitude in dB. null = failed or not a number (see `status`). */
  value: number | null;
  /**
   * "ok" = a number (infinities included); "nan" = the engine printed nan (no result: value is
   * null, show it as NaN); "failed" = FAIL'ed or unreadable text.
   */
  status: "ok" | "nan" | "failed";
  /** Phase in degrees, for complex results only. */
  phaseDeg?: number;
  /** The result text as printed. */
  text: string;
}

/** name (lower-case) -> one entry per run (one for a plain run, one per .step run). */
export type MeasResult = Record<string, (number | null)[]>;

const DETAILS = new WeakMap<object, Record<string, MeasValue[]>>();

/** Details (text, phase) of a parsed result. */
export function measDetails(r: MeasResult): Record<string, MeasValue[]> {
  return DETAILS.get(r) ?? {};
}

function num(s: string): number | null {
  const t = s.trim().toLowerCase();
  if (t === "inf" || t === "+inf") return Infinity;
  if (t === "-inf") return -Infinity;
  if (t === "" || !/^[-+]?(\d|\.\d|inf|nan)/.test(t)) return null;
  const v = Number(t);
  return Number.isNaN(v) ? null : v;
}

function status(v: number | null, text: string): MeasValue["status"] {
  return v !== null ? "ok" : /^[-+]?nan$/.test(text.trim().toLowerCase()) ? "nan" : "failed";
}

function value(text: string): MeasValue {
  const c = /^\(\s*([^,]*?)dB\s*,\s*([^)]*?)°?\s*\)$/.exec(text.trim());
  if (c) {
    const m = num(c[1]);
    const v: MeasValue = { value: m, status: status(m, c[1]), text };
    const ph = num(c[2]);
    if (ph !== null) v.phaseDeg = ph;
    return v;
  }
  const v = num(text);
  return { value: v, status: status(v, text), text };
}

const PLAIN = /^([A-Za-z_][\w.$]*):\s+(.*)=(\([^()]*\)|\S+)(?:\s+(AT|at)\s+(\S+))?(?:\s+FROM\s+\S+\s+TO\s+\S+)?\s*$/;
const TRIG = /^([A-Za-z_][\w.$]*)=(\S+)\s+FROM\s+\S+\s+TO\s+\S+\s*$/;
const NOT_MEAS = new Set(["circuit", "start time", "date"]);

/** Parses every .meas result in a .log text. Names are lower-case (LTspice prints them so). */
export function parseMeas(log: string): MeasResult {
  const out: Record<string, (number | null)[]> = {};
  const details: Record<string, MeasValue[]> = {};
  const add = (name: string, v: MeasValue) => {
    const k = name.toLowerCase();
    (out[k] ??= []).push(v.value);
    (details[k] ??= []).push(v);
  };
  const lines = log.replace(/\r/g, "").split("\n");
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i];
    const tbl = /^Measurement:\s+(\S+)\s*$/.exec(line);
    if (tbl) {
      // Header row ("  step\t..."), then "  <n>\t<value>\t..." rows until a blank line.
      let j = i + 1;
      if (j < lines.length && /^\s*step\b/.test(lines[j])) j++;
      for (; j < lines.length; j++) {
        const cells = lines[j].trim().split("\t");
        if (cells.length < 2 || !/^\d+$/.test(cells[0].trim())) break;
        add(tbl[1], value(cells[1]));
      }
      i = j - 1;
      continue;
    }
    const m = PLAIN.exec(line);
    if (m && !NOT_MEAS.has(m[1].toLowerCase())) {
      // WHEN prints "expr=val AT x": the result is x. FIND ... AT prints a lower-case "at".
      add(m[1], m[4] === "AT" && m[5] !== undefined ? value(m[5]) : value(m[3]));
      continue;
    }
    const t = TRIG.exec(line);
    if (t) {
      add(t[1], value(t[2]));
      continue;
    }
    const f = /^Measurement\s+"?([^"\s]+)"?\s+FAIL'ed/i.exec(line) ?? /^([A-Za-z_][\w.$]*):\s+FAIL'ed/i.exec(line);
    if (f) add(f[1], { value: null, status: "failed", text: line.trim() });
  }
  const r: MeasResult = out;
  DETAILS.set(r, details);
  return r;
}
