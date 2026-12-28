// S-parameters of a run (`.net`, `.lin`, `.sp`) as Touchstone files: the text of the CLI's
// `--snp` (crates/fs-cli/src/snp.rs, crates/fs-sparam/src/touchstone/write.rs), made from the
// .raw and the `.net` lines of the .log, which hold the ports and their reference impedances.
import { atan2, hypot } from "./polar.js";
import type { RawPlot } from "./raw.js";

export interface TouchstoneFile {
  /** `<stem>.s2p`; several networks `<stem>.<source>.s2p`; .step run k `<stem>.step<k>.s2p`. */
  name: string;
  /** The text; made on call (a large sweep is some MB). */
  text: () => string;
}

interface Ports {
  source: string;
  names: string[];
  z0: number[];
}

/** `.net v1: 2 ports: 1 v1 50, 2 rl 75 ohm` */
function portLine(line: string): Ports | null {
  const m = /^\.net (.+?): (\d+) ports?: (.+) ohm$/.exec(line);
  if (!m) return null;
  const names: string[] = [];
  const z0: number[] = [];
  for (const [i, p] of m[3].split(", ").entries()) {
    const q = /^(\d+) (.+) (\S+)$/.exec(p);
    if (!q || Number(q[1]) !== i + 1 || !(Number(q[3]) > 0)) return null;
    names.push(q[2]);
    z0.push(Number(q[3]));
  }
  return names.length === Number(m[2]) ? { source: m[1], names, z0 } : null;
}

/** The shortest text that reads back to the same double, as the CLI writes it. */
function num(x: number): string {
  const a = Math.abs(x);
  if (x === 0) return Object.is(x, -0) ? "-0" : "0";
  return a >= 1e-4 && a < 1e16 ? String(x) : x.toExponential().replace("e+", "e");
}

function comment(text: string): string {
  const c = (ch: string) => (ch >= " " && ch <= "~" ? ch : `\\u{${ch.codePointAt(0)!.toString(16)}}`);
  return `! ${[...text].map(c).join("")}\n`;
}

/**
 * The Touchstone files (real and imaginary part, Hz) of a finished run: `plot` its AC plot,
 * `log` its .log text, `stem` the file name without extension. Empty when the run computed no
 * network parameters or its .raw does not hold all of S (a `.save` card).
 */
export function touchstoneFiles(plot: RawPlot | null, log: string, stem: string): TouchstoneFile[] {
  if (!plot?.complex || !plot.imag || plot.truncated) return [];
  const lines = log.split(/\r?\n/);
  const nets = lines.map(portLine).filter((p) => p !== null);
  const labels = lines.filter((l) => l.startsWith(".step ")).map((l) => l.slice(6));
  const column = new Map(plot.variables.map((v, i) => [v.name.toLowerCase(), i]));
  const several = nets.some((n) => n.source !== nets[0].source);
  const seen = new Map<string, number>();
  const out: TouchstoneFile[] = [];
  for (const net of nets) {
    const step = seen.get(net.source) ?? 0;
    seen.set(net.source, step + 1);
    const range = plot.steps[step];
    const n = net.names.length;
    const sep = n < 10 ? "" : "_";
    // S row by row: s[i * n + j] = S(i+1)(j+1)
    const s: number[] = [];
    for (let i = 1; i <= n; i++) {
      for (let j = 1; j <= n; j++) s.push(column.get(`s${i}${sep}${j}(${net.source})`.toLowerCase()) ?? -1);
    }
    if (!range || s.includes(-1)) continue;
    const parts = [stem];
    if (several) parts.push(net.source);
    if (plot.steps.length > 1) parts.push(`step${step + 1}`);
    const label = plot.steps.length > 1 ? labels[step] : undefined;
    // the noise block needs all three columns (`noise=1` of a two-port)
    const q = ["nfmin", "rn", "gopt"].map((x) => column.get(`${x}(${net.source})`) ?? -1);
    const noise = n === 2 && !q.includes(-1) ? q : null;
    out.push({ name: `${parts.join(".")}.s${n}p`, text: () => write(plot, range, s, net, noise, label) });
  }
  return out;
}

function write(plot: RawPlot, range: { start: number; end: number }, s: number[], net: Ports, noise: number[] | null, label?: string): string {
  const n = net.names.length;
  // version 1 has one reference impedance
  const v2 = net.z0.some((z) => z !== net.z0[0]);
  const imag = plot.imag!;
  // frequency, NFmin (dB), |Gopt|, its angle (degrees), Rn (over R in version 1); not where the
  // noise parameters do not exist
  const rows: number[][] = [];
  for (let k = range.start; noise && k < range.end; k++) {
    const [nf, rn, re, im] = [plot.columns[noise[0]][k], plot.columns[noise[1]][k], plot.columns[noise[2]][k], imag[noise[2]][k]];
    if (![nf, rn, re, im].every(Number.isFinite)) continue;
    rows.push([plot.x[k], nf, hypot(re, im), atan2(im, re) * (180 / Math.PI), v2 ? rn : rn / net.z0[0]]);
  }
  const o: string[] = [comment("fastspice")];
  if (label !== undefined) o.push(comment(`step: ${label}`));
  net.names.forEach((p, i) => o.push(comment(`port ${i + 1}: ${p}`)));
  if (v2) o.push("[Version] 2.0\n");
  o.push(`# HZ S RI R ${num(net.z0[0])}\n`);
  if (v2) {
    o.push(`[Number of Ports] ${n}\n`);
    if (n === 2) o.push("[Two-Port Data Order] 21_12\n");
    o.push(`[Number of Frequencies] ${range.end - range.start}\n`);
    if (rows.length > 0) o.push(`[Number of Noise Frequencies] ${rows.length}\n`);
    o.push(`[Reference] ${net.z0.map(num).join(" ")}\n[Network Data]\n`);
  }
  // a two-port is one line, S11 S21 S12 S22; else one matrix row per line, at most four values
  const order = n === 2 ? [[s[0], s[2], s[1], s[3]]] : [];
  if (n !== 2) {
    for (let i = 0; i < n; i++) {
      for (let j = 0; j < n; j += 4) order.push(s.slice(i * n + j, i * n + Math.min(j + 4, n)));
    }
  }
  for (let k = range.start; k < range.end; k++) {
    o.push(num(plot.x[k]));
    for (const line of order) {
      for (const c of line) o.push(` ${num(plot.columns[c][k])} ${num(imag[c][k])}`);
      o.push("\n");
    }
  }
  if (v2 && rows.length > 0) o.push("[Noise Data]\n");
  for (const r of rows) o.push(`${r.map(num).join(" ")}\n`);
  if (v2) o.push("[End]\n");
  return o.join("");
}
