// Incremental reader of FSRS-1, the frame stream that `fastspice --raw-stream` writes while it
// simulates (docs/USER-GUIDE.md 5.3). Feed it chunks in
// write order with `push`; it decodes complete frames, keeps every row as columns (the values a
// parser of the final `.raw` returns) and rebuilds the `.raw` file bytes at `END`.

import { parseRaw, RawParseError, type RawPlot, type RawStep, type RawVariable } from "./raw.js";

const MAGIC = [0x46, 0x53, 0x52, 0x53, 0x54, 0x52, 0x4d, 0x00]; // "FSRSTRM\0"
const PREAMBLE = 16;
const FRAME_HEADER = 16;
const MAX_PAYLOAD = 256 * 1024 * 1024;
const FLAG_OPTIONAL = 1;
const STREAM_POINTS = "No. Points: stream\n";

/** One decoded frame, in stream order. */
export type StreamEvent =
  | { type: "head"; variables: RawVariable[]; plotname: string; complex: boolean; recordBytes: number }
  | { type: "step"; index: number; firstRow: number; label: string }
  | { type: "rows"; first: number; count: number }
  | { type: "end"; rows: number; points: number }
  | { type: "error"; exitCode: number; rows: number; message: string };

/** A malformed or truncated stream (the reader never turns one into a result). */
export class StreamFormatError extends Error {
  constructor(message: string) {
    super(`FSRS-1: ${message}`);
    this.name = "StreamFormatError";
  }
}

/** A labelled `.step` point: rows `start..end` of the stream. */
export interface StreamStep extends RawStep {
  label: string;
}

class Growable {
  a = new Float64Array(1024);
  n = 0;
  reserve(extra: number): void {
    if (this.n + extra <= this.a.length) return;
    let cap = this.a.length;
    while (cap < this.n + extra) cap *= 2;
    const b = new Float64Array(cap);
    b.set(this.a.subarray(0, this.n));
    this.a = b;
  }
}

export class FsrsReader {
  /** Every frame decoded so far. Callers may drain it (`events.length = 0`). */
  readonly events: StreamEvent[] = [];
  /** `true` after `END`; `error` is set after `ERRO`. */
  ended = false;
  error: { exitCode: number; rows: number; message: string } | null = null;
  private readonly columns: boolean;

  /**
   * `columns: false` keeps only what `rawBytes()` needs (no column decode; `plot()` is null):
   * the package's worker rebuilds the `.raw` this way while the page decodes the live rows.
   */
  constructor(opts: { columns?: boolean } = {}) {
    this.columns = opts.columns !== false;
  }

  private buf = new Uint8Array(0);
  private len = 0;
  private pos = 0;
  private preamble = false;
  private frames = 0;
  private headerText: string | null = null;
  /** The header's `Offset:` (`.tran ... tstart`), added to the time axis as `parseRaw` does. */
  private tOffset = 0;
  private template: RawPlot | null = null;
  private form = 0;
  private recordBytes = 0;
  private cols: Growable[] = [];
  private imag: Growable[] | null = null;
  private records: Uint8Array[] = [];
  private nrows = 0;
  private labels: StreamStep[] = [];

  /** Rows received so far. */
  get rows(): number {
    return this.nrows;
  }

  /** `.step` points seen so far (empty for an unstepped run). */
  get steps(): readonly StreamStep[] {
    return this.labels;
  }

  /** Appends bytes and decodes every complete frame; returns the new events. */
  push(chunk: Uint8Array): StreamEvent[] {
    if (this.ended || this.error) {
      if (chunk.length > 0) throw new StreamFormatError("bytes after the terminal frame");
      return [];
    }
    this.append(chunk);
    const before = this.events.length;
    if (!this.preamble) {
      if (this.len - this.pos < PREAMBLE) return [];
      const b = this.buf.subarray(this.pos, this.pos + PREAMBLE);
      if (MAGIC.some((m, i) => b[i] !== m)) throw new StreamFormatError("not an FSRS stream");
      const major = b[8] | (b[9] << 8);
      if (major !== 1) throw new StreamFormatError(`major version ${major} (this reader reads 1)`);
      this.pos += PREAMBLE;
      this.preamble = true;
    }
    while (!this.ended && !this.error && this.len - this.pos >= FRAME_HEADER) {
      const dv = new DataView(this.buf.buffer, this.buf.byteOffset + this.pos, FRAME_HEADER);
      const n = Number(dv.getBigUint64(8, true));
      if (n > MAX_PAYLOAD) throw new StreamFormatError(`frame payload of ${n} bytes`);
      if (this.len - this.pos < FRAME_HEADER + n) break;
      const tag = String.fromCharCode(...this.buf.subarray(this.pos, this.pos + 4)).replace(/\0+$/, "");
      const flags = dv.getUint32(4, true);
      const p = this.buf.subarray(this.pos + FRAME_HEADER, this.pos + FRAME_HEADER + n);
      this.pos += FRAME_HEADER + n;
      this.frame(tag, flags, p);
    }
    if ((this.ended || this.error) && this.pos !== this.len) throw new StreamFormatError("bytes after the terminal frame");
    this.compact();
    return this.events.slice(before);
  }

  /** Throws unless the stream ended with `END` (a truncated or failed stream is no result). */
  finish(): void {
    if (this.error) throw new StreamFormatError(`run failed (exit ${this.error.exitCode}): ${this.error.message}`);
    if (!this.ended) throw new StreamFormatError("TRUNCATED: no END/ERRO frame");
  }

  /**
   * The rows so far as a plot (same fields as `parseRaw` gives for the final `.raw`). The
   * columns are views of the reader's buffers: valid until the next `push`.
   */
  plot(): RawPlot | null {
    const t = this.template;
    if (!t || !this.columns) return null;
    const n = this.nrows;
    const columns = this.cols.map((c) => c.a.subarray(0, n));
    const imag = this.imag ? this.imag.map((c) => c.a.subarray(0, n)) : null;
    const steps: RawStep[] =
      this.labels.length > 0
        ? this.labels.map((s, i) => ({ start: s.start, end: i + 1 < this.labels.length ? this.labels[i + 1].start : n }))
        : [{ start: 0, end: n }];
    return { ...t, points: n, x: columns[0], columns, imag, steps };
  }

  /** The `.raw` file bytes of a complete stream (what `-b` writes without `--raw-stream`). */
  rawBytes(): Uint8Array | null {
    this.finish();
    if (this.headerText === null) return null; // no point began: no .raw
    const text = this.headerText.replace(STREAM_POINTS, `No. Points: ${String(this.nrows).padStart(12)}\n`);
    const head = utf16le(text);
    let size = head.length;
    for (const r of this.records) size += r.length;
    const out = new Uint8Array(size);
    out.set(head, 0);
    let o = head.length;
    for (const r of this.records) {
      out.set(r, o);
      o += r.length;
    }
    return out;
  }

  private append(chunk: Uint8Array): void {
    if (chunk.length === 0) return;
    if (this.len + chunk.length > this.buf.length) {
      const b = new Uint8Array(Math.max(this.len + chunk.length, this.buf.length * 2, 65536));
      b.set(this.buf.subarray(0, this.len));
      this.buf = b;
    }
    this.buf.set(chunk, this.len);
    this.len += chunk.length;
  }

  private compact(): void {
    if (this.pos === 0) return;
    this.buf.copyWithin(0, this.pos, this.len);
    this.len -= this.pos;
    this.pos = 0;
  }

  private frame(tag: string, flags: number, p: Uint8Array): void {
    const dv = new DataView(p.buffer, p.byteOffset, p.byteLength);
    const need = (k: number) => {
      if (p.length < k) throw new StreamFormatError(`${tag}: payload too short`);
    };
    const u64 = (o: number) => Number(dv.getBigUint64(o, true));
    if (tag === "HEAD") {
      if (this.frames !== 0) throw new StreamFormatError("HEAD is not the first frame");
      need(16);
      const nv = dv.getUint32(0, true);
      const rec = dv.getUint32(4, true);
      const form = p[8];
      const hl = dv.getUint32(12, true);
      need(16 + hl);
      const text = new TextDecoder("utf-16le").decode(p.subarray(16, 16 + hl));
      if (!text.includes(STREAM_POINTS)) throw new StreamFormatError("HEAD: no 'No. Points: stream' field");
      if (!text.includes(`No. Variables: ${nv}\n`)) throw new StreamFormatError("HEAD: variable count");
      if (form > 2) throw new StreamFormatError(`HEAD: value form ${form}`);
      const want = form === 2 ? nv * 16 : 8 + (nv - 1) * (form === 1 ? 8 : 4);
      if (rec !== want) throw new StreamFormatError(`HEAD: record length ${rec}, expected ${want}`);
      // The header text with zero points parses like a .raw: variables, flags, title.
      let t: RawPlot;
      try {
        t = parseRaw(utf16le(text.replace(STREAM_POINTS, "No. Points: 0\n"))).plots[0];
      } catch (e) {
        throw new StreamFormatError(`HEAD: ${e instanceof RawParseError ? e.message : String(e)}`);
      }
      if (!t || t.variables.length !== nv) throw new StreamFormatError("HEAD: variable list");
      this.headerText = text;
      this.template = t;
      const off = Number(t.header["Offset"] ?? "0");
      this.tOffset = Number.isFinite(off) ? off : 0;
      this.form = form;
      this.recordBytes = rec;
      this.cols = Array.from({ length: nv }, () => new Growable());
      this.imag = form === 2 ? Array.from({ length: nv }, () => new Growable()) : null;
      this.events.push({ type: "head", variables: t.variables, plotname: t.plotname, complex: form === 2, recordBytes: rec });
    } else if (tag === "STEP" && this.template) {
      need(20);
      const index = u64(0);
      const first = u64(8);
      if (index !== this.labels.length || first !== this.nrows) throw new StreamFormatError("STEP out of order");
      const ln = dv.getUint32(16, true);
      need(20 + ln);
      const label = new TextDecoder().decode(p.subarray(20, 20 + ln));
      this.labels.push({ start: first, end: first, label });
      this.events.push({ type: "step", index, firstRow: first, label });
    } else if (tag === "ROWS" && this.template) {
      need(16);
      const first = u64(0);
      const n = dv.getUint32(8, true);
      if (first !== this.nrows || n === 0 || p.length - 16 !== this.recordBytes * n) {
        throw new StreamFormatError("ROWS out of order or of the wrong size");
      }
      const recs = p.slice(16);
      this.records.push(recs);
      this.decode(recs, n);
      this.events.push({ type: "rows", first, count: n });
    } else if (tag === "END" && this.template) {
      need(32);
      const want = [this.nrows, this.labels.length, this.nrows * this.recordBytes, this.frames];
      for (let i = 0; i < 4; i++) {
        if (u64(8 * i) !== want[i]) throw new StreamFormatError("END counts differ");
      }
      this.ended = true;
      for (let i = 0; i < this.labels.length; i++) {
        this.labels[i].end = i + 1 < this.labels.length ? this.labels[i + 1].start : this.nrows;
      }
      this.events.push({ type: "end", rows: this.nrows, points: this.labels.length });
    } else if (tag === "ERRO") {
      need(20);
      const exitCode = dv.getInt32(0, true);
      const rows = u64(8);
      const ml = dv.getUint32(16, true);
      need(20 + ml);
      const message = new TextDecoder().decode(p.subarray(20, 20 + ml));
      this.error = { exitCode, rows, message };
      this.events.push({ type: "error", exitCode, rows, message });
    } else if ((flags & FLAG_OPTIONAL) === 0) {
      throw new StreamFormatError(`unexpected frame ${JSON.stringify(tag)}`);
    }
    this.frames++;
  }

  /** Records -> columns, exactly as `parseRaw` reads the `.raw` (time axis as |t| + Offset). */
  private decode(recs: Uint8Array, n: number): void {
    if (!this.columns) {
      this.nrows += n; // rawBytes only: the records are kept, no columns decoded
      return;
    }
    const dv = new DataView(recs.buffer, recs.byteOffset, recs.byteLength);
    const nv = this.cols.length;
    for (const c of this.cols) c.reserve(n);
    if (this.imag) for (const c of this.imag) c.reserve(n);
    const base = this.nrows;
    const time = (this.template!.variables[0]?.type ?? "") === "time";
    let off = 0;
    for (let r = 0; r < n; r++) {
      const at = base + r;
      if (this.form === 2) {
        for (let v = 0; v < nv; v++, off += 16) {
          this.cols[v].a[at] = dv.getFloat64(off, true);
          this.imag![v].a[at] = dv.getFloat64(off + 8, true);
        }
        continue;
      }
      const x = dv.getFloat64(off, true);
      this.cols[0].a[at] = time ? Math.abs(x) + this.tOffset : x;
      off += 8;
      for (let v = 1; v < nv; v++) {
        if (this.form === 1) {
          this.cols[v].a[at] = dv.getFloat64(off, true);
          off += 8;
        } else {
          this.cols[v].a[at] = dv.getFloat32(off, true);
          off += 4;
        }
      }
    }
    for (const c of this.cols) c.n = base + n;
    if (this.imag) for (const c of this.imag) c.n = base + n;
    this.nrows = base + n;
  }
}

function utf16le(s: string): Uint8Array {
  const b = new Uint8Array(s.length * 2);
  for (let i = 0; i < s.length; i++) {
    const c = s.charCodeAt(i);
    b[2 * i] = c & 0xff;
    b[2 * i + 1] = c >> 8;
  }
  return b;
}
