// LTspice .raw reader: binary and ASCII, real and complex, UTF-16LE or 8-bit header,
// float32/float64 values, several plots per file, .step runs split into steps.

/** One variable of a plot, as listed under `Variables:`. */
export interface RawVariable {
  name: string;
  /** For example `time`, `frequency`, `voltage`, `device_current`. */
  type: string;
}

/** Index range [start, end) of one .step run inside a stepped plot. */
export interface RawStep {
  start: number;
  end: number;
}

/** One plot (one analysis) of a .raw file. */
export interface RawPlot {
  title: string;
  date: string;
  plotname: string;
  /** Lower-case words of the `Flags:` line, e.g. `["real", "forward", "stepped"]`. */
  flags: string[];
  /** Every header line as `key -> value` (keys as written, without the colon). */
  header: Record<string, string>;
  variables: RawVariable[];
  /** Number of points stored (all steps together). */
  points: number;
  complex: boolean;
  /**
   * The sweep axis (variable 0): time, frequency or the swept source value.
   * Transient times are absolute: |t| (LTspice marks some points by negating time) plus the
   * header's `Offset:` (`.tran ... tstart`: the file stores `time - tstart`).
   * For complex plots this is the real part of the axis.
   */
  x: Float64Array;
  /** Real values per variable, `columns[0]` is the axis (same values as `x`). */
  columns: Float64Array[];
  /** Imaginary parts per variable (complex plots only), else `null`. */
  imag: Float64Array[] | null;
  /** The .step runs (one entry covering all points when the plot is not stepped). */
  steps: RawStep[];
  /**
   * Set only by `parseRaw(bytes, { partial: true })` on a plot whose data ends before its
   * declared `No. Points:` (a failed run's file): `points` = the complete points present.
   */
  truncated?: { declared: number; present: number };
}

export interface RawFile {
  plots: RawPlot[];
}

export interface ParseRawOptions {
  /**
   * Accept a plot whose data ends before its declared `No. Points:` (a failed or aborted
   * run's file): keep the complete points, mark the plot `truncated` and stop there.
   * Default false: a truncated file is a RawParseError.
   */
  partial?: boolean;
}

export class RawParseError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "RawParseError";
  }
}

const latin1 = new TextDecoder("latin1");
const utf16 = new TextDecoder("utf-16le");

function isUtf16(bytes: Uint8Array, at: number): boolean {
  // An ASCII header in UTF-16LE has a zero high byte after the first character ('T').
  return bytes.length > at + 1 && bytes[at] !== 0 && bytes[at + 1] === 0;
}

const MARKERS = ["Binary:\n", "Values:\n"] as const; // of the same length

/**
 * The first of the two markers in `bytes` from `from`, encoded as UTF-16LE or 8-bit: its place
 * and which one (-1: none). One pass that ends at the marker: the data behind it is not searched.
 */
function findMarker(bytes: Uint8Array, from: number, wide: boolean): { at: number; binary: boolean } {
  const step = wide ? 2 : 1;
  const len = MARKERS[0].length;
  const last = bytes.length - len * step;
  for (let i = from; i <= last; i += step) {
    const c = bytes[i];
    if (c !== 0x42 && c !== 0x56) continue; // 'B', 'V'
    const marker = MARKERS[c === 0x42 ? 0 : 1];
    let k = 0;
    while (k < len && bytes[i + k * step] === marker.charCodeAt(k) && (!wide || bytes[i + k * step + 1] === 0)) k++;
    if (k === len) return { at: i, binary: c === 0x42 };
  }
  return { at: -1, binary: false };
}

interface Header {
  fields: Record<string, string>;
  variables: RawVariable[];
  binary: boolean;
  dataStart: number;
}

function readHeader(bytes: Uint8Array, start: number): Header {
  const wide = isUtf16(bytes, start);
  const step = wide ? 2 : 1;
  const { at: end, binary } = findMarker(bytes, start, wide);
  if (end < 0) throw new RawParseError("no 'Binary:' or 'Values:' line after the header");
  const text = (wide ? utf16 : latin1).decode(bytes.subarray(start, end)).replace(/\r/g, "");
  const fields: Record<string, string> = {};
  const variables: RawVariable[] = [];
  let inVars = false;
  for (const line of text.split("\n")) {
    if (line === "") continue;
    if (inVars && /^\s/.test(line)) {
      const parts = line.trim().split(/\s+/);
      if (parts.length >= 3) variables.push({ name: parts[1], type: parts[2] });
      continue;
    }
    inVars = false;
    const colon = line.indexOf(":");
    if (colon < 0) continue;
    const key = line.slice(0, colon).trim();
    const value = line.slice(colon + 1).trim();
    if (key === "Variables") {
      inVars = true;
      continue;
    }
    fields[key] = value;
  }
  return { fields, variables, binary, dataStart: end + MARKERS[0].length * step };
}

function splitSteps(x: Float64Array, stepped: boolean): RawStep[] {
  const n = x.length;
  if (!stepped || n === 0) return [{ start: 0, end: n }];
  // A new run starts where the axis returns to its first value.
  const steps: RawStep[] = [];
  let start = 0;
  for (let i = 1; i < n; i++) {
    if (x[i] === x[0]) {
      steps.push({ start, end: i });
      start = i;
    }
  }
  steps.push({ start, end: n });
  return steps;
}

/**
 * Transient axis in place: |t| (LTspice marks some points by negating time), plus the header's
 * `Offset:` (with `.tran ... tstart`, LTspice and fastspice store `time - tstart` and write
 * `Offset: tstart`), so `x` holds the absolute time as LTspice's viewer shows it.
 */
function absoluteTime(h: Header, t: Float64Array): void {
  if ((h.variables[0]?.type ?? "") !== "time") return;
  const off = Number(h.fields["Offset"] ?? "0");
  const add = Number.isFinite(off) ? off : 0;
  for (let i = 0; i < t.length; i++) t[i] = Math.abs(t[i]) + add;
}

function makePlot(h: Header, x: Float64Array, columns: Float64Array[], imag: Float64Array[] | null, points: number): RawPlot {
  const flags = (h.fields["Flags"] ?? "").toLowerCase().split(/\s+/).filter((f) => f !== "");
  return {
    title: h.fields["Title"] ?? "",
    date: h.fields["Date"] ?? "",
    plotname: h.fields["Plotname"] ?? "",
    flags,
    header: h.fields,
    variables: h.variables,
    points,
    complex: imag !== null,
    x,
    columns,
    imag,
    steps: splitSteps(x, flags.includes("stepped")),
  };
}

function declaredPoints(h: Header): number | null {
  const v = h.fields["No. Points"];
  if (v === undefined) return null;
  const n = Number.parseInt(v, 10);
  return Number.isFinite(n) && n >= 0 ? n : null; // `incomplete` -> derive from the data
}

/** Points read per column before the next column: their records stay in the processor's cache. */
const READ_POINTS = 512;

/**
 * Column by column out of records: `n` values every `stride` bytes from `off` of `dv` to `to`,
 * from index `at` on. One loop per value size, so each stays simple for the JavaScript compiler.
 */
export function readColumn(dv: DataView, off: number, stride: number, size: 4 | 8, to: Float64Array, at: number, n: number): void {
  const end = at + n;
  if (size === 8) for (let p = at; p < end; p++, off += stride) to[p] = dv.getFloat64(off, true);
  else for (let p = at; p < end; p++, off += stride) to[p] = dv.getFloat32(off, true);
}

function readBinary(bytes: Uint8Array, h: Header, partial: boolean): { plot: RawPlot; next: number } {
  const nv = h.variables.length;
  if (nv === 0) throw new RawParseError("plot without variables");
  const flags = (h.fields["Flags"] ?? "").toLowerCase();
  const complex = /\bcomplex\b/.test(flags);
  const double = /\bdouble\b/.test(flags);
  const fast = /\bfastaccess\b/.test(flags);
  // Per point: complex = nv x (f64, f64); real = axis f64, others f32 (f64 with `double`).
  const valSize = complex ? 16 : double ? 8 : 4;
  const pointSize = complex ? nv * 16 : 8 + (nv - 1) * valSize;
  const avail = Math.max(0, Math.floor((bytes.length - h.dataStart) / pointSize));
  const declared = declaredPoints(h);
  const n = declared === null ? avail : Math.min(declared, avail);
  if (declared !== null && n < declared && !partial) {
    throw new RawParseError(`truncated .raw: plot "${h.fields["Plotname"] ?? ""}" declares ${declared} points, the file holds ${n}`);
  }
  const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const re: Float64Array[] = [];
  const im: Float64Array[] | null = complex ? [] : null;
  for (let v = 0; v < nv; v++) {
    re.push(new Float64Array(n));
    if (im) im.push(new Float64Array(n));
  }
  const base = h.dataStart;
  if (fast) {
    // Column-major: the axis column (real: f64), then every other column.
    let off = base;
    for (let v = 0; v < nv; v++) {
      const size = v === 0 && !complex ? 8 : valSize;
      readColumn(dv, off, size, size === 4 ? 4 : 8, re[v], 0, n);
      if (im) readColumn(dv, off + 8, size, 8, im[v], 0, n);
      off += n * size;
    }
  } else {
    for (let at = 0; at < n; at += READ_POINTS) {
      const k = Math.min(READ_POINTS, n - at);
      const from = base + at * pointSize;
      for (let v = 0; v < nv; v++) {
        const off = from + (v === 0 ? 0 : complex ? v * 16 : 8 + (v - 1) * valSize);
        readColumn(dv, off, pointSize, v > 0 && valSize === 4 ? 4 : 8, re[v], at, k);
        if (im) readColumn(dv, off + 8, pointSize, 8, im[v], at, k);
      }
    }
  }
  if (!complex) absoluteTime(h, re[0]);
  const plot = makePlot(h, re[0], re, im, n);
  if (declared !== null && n < declared) plot.truncated = { declared, present: n };
  return { plot, next: base + n * pointSize };
}

/** One ASCII value: a decimal number, or inf/infinity/nan (any case, optional sign). */
function asciiValue(s: string, point: number): number {
  const v = Number(s);
  if (!Number.isNaN(v) && s.trim() !== "") return v;
  const t = s.toLowerCase();
  if (/^[-+]?nan$/.test(t)) return Number.NaN;
  if (/^[+]?inf(inity)?$/.test(t)) return Number.POSITIVE_INFINITY;
  if (/^-inf(inity)?$/.test(t)) return Number.NEGATIVE_INFINITY;
  throw new RawParseError(`bad value ${JSON.stringify(s)} at point ${point} of the ASCII .raw data`);
}

function readAscii(bytes: Uint8Array, h: Header, partial: boolean): { plot: RawPlot; next: number } {
  const nv = h.variables.length;
  if (nv === 0) throw new RawParseError("plot without variables");
  const wide = isUtf16(bytes, h.dataStart);
  const text = (wide ? utf16 : latin1).decode(bytes.subarray(h.dataStart));
  const flags = (h.fields["Flags"] ?? "").toLowerCase();
  const complex = /\bcomplex\b/.test(flags);
  const declared = declaredPoints(h);
  const re: number[][] = Array.from({ length: nv }, () => []);
  const im: number[][] | null = complex ? Array.from({ length: nv }, () => []) : null;
  // Tokens: per point an index, then nv values ("re,im" when complex).
  const tok = /[^\s]+/g;
  let consumed = 0;
  let p = 0;
  for (;;) {
    if (declared !== null && p >= declared) break;
    const save = tok.lastIndex;
    const idx = tok.exec(text);
    if (!idx || !/^\d+$/.test(idx[0])) {
      tok.lastIndex = save;
      break;
    }
    const vals: string[] = [];
    for (let v = 0; v < nv; v++) {
      const m = tok.exec(text);
      if (!m) break;
      vals.push(m[0]);
    }
    if (vals.length < nv) break;
    for (let v = 0; v < nv; v++) {
      if (complex) {
        const [a, b] = vals[v].split(",");
        re[v].push(asciiValue(a, p));
        im![v].push(b === undefined ? 0 : asciiValue(b, p));
      } else {
        re[v].push(asciiValue(vals[v], p));
      }
    }
    p++;
    consumed = tok.lastIndex;
  }
  if (declared !== null && p < declared && !partial) {
    throw new RawParseError(`truncated .raw: plot "${h.fields["Plotname"] ?? ""}" declares ${declared} points, the file holds ${p}`);
  }
  // Skip the line end after the last value so a following plot starts at `Title:`.
  const rest = text.slice(consumed);
  const lead = rest.length - rest.trimStart().length;
  const usedChars = consumed + lead;
  const usedBytes = wide ? usedChars * 2 : usedChars; // latin1: one byte per character
  const cols = re.map((c) => Float64Array.from(c));
  const icols = im ? im.map((c) => Float64Array.from(c)) : null;
  if (!complex) absoluteTime(h, cols[0]);
  const plot = makePlot(h, cols[0], cols, icols, p);
  if (declared !== null && p < declared) plot.truncated = { declared, present: p };
  return { plot, next: h.dataStart + usedBytes };
}

/**
 * Parses an LTspice-format .raw file (as written by fastspice or LTspice). Throws
 * RawParseError on a malformed file, including one whose data ends before a plot's declared
 * `No. Points:` (see `ParseRawOptions.partial`).
 */
export function parseRaw(bytes: Uint8Array | ArrayBuffer, opts: ParseRawOptions = {}): RawFile {
  const b = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
  const partial = opts.partial === true;
  const plots: RawPlot[] = [];
  let pos = 0;
  while (pos < b.length) {
    // Skip padding/line ends between plots.
    while (pos < b.length && (b[pos] === 0x0a || b[pos] === 0x0d || b[pos] === 0)) pos++;
    if (pos >= b.length) break;
    const h = readHeader(b, pos);
    const r = h.binary ? readBinary(b, h, partial) : readAscii(b, h, partial);
    plots.push(r.plot);
    if (r.plot.truncated) break; // the data ran out: nothing follows
    if (r.next <= pos) break;
    pos = r.next;
  }
  if (plots.length === 0) throw new RawParseError("empty .raw file");
  return { plots };
}
