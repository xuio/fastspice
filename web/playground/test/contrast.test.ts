// WCAG contrast of the theme variables in src/style.css, light and dark.
// Text colours need 4.5:1 against their background, lines/marks 3:1.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

const css = readFileSync(new URL("../src/style.css", import.meta.url), "utf8");

function block(selector: string): Record<string, string> {
  const at = css.indexOf(selector + " {");
  assert.ok(at >= 0, selector);
  const body = css.slice(at, css.indexOf("\n}", at));
  const vars: Record<string, string> = {};
  for (const m of body.matchAll(/(--[\w-]+):\s*([^;]+);/g)) vars[m[1]] = m[2].trim();
  return vars;
}
const light = block(":root");
const dark = { ...light, ...block(':root[data-theme="dark"]') };

function rgb(c: string): [number, number, number] {
  const h = /^#([0-9a-f]{6})$/i.exec(c);
  assert.ok(h, `not a #rrggbb colour: ${c}`);
  const n = parseInt(h[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}
function lum(c: string): number {
  const [r, g, b] = rgb(c).map((v) => {
    const s = v / 255;
    return s <= 0.03928 ? s / 12.92 : ((s + 0.055) / 1.055) ** 2.4;
  });
  return 0.2126 * r + 0.7152 * g + 0.0722 * b;
}
function contrast(a: string, b: string): number {
  const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}

/** Text: 4.5:1 on --bg and --bg2. */
const TEXT = [
  "--fg", "--muted", "--err", "--ok", "--warn", "--accent",
  "--cm-comment", "--cm-directive", "--cm-keyword", "--cm-cont", "--cm-el-passive", "--cm-el-source",
  "--cm-el-semi", "--cm-el-behav", "--cm-el-sub", "--cm-element", "--cm-model", "--cm-node",
  "--cm-number", "--cm-unit", "--cm-param", "--cm-string", "--cm-param-name", "--cm-attr",
];

for (const [name, vars] of [["light", light], ["dark", dark]] as const) {
  test(`${name}: text colours >= 4.5:1 on --bg and --bg2`, () => {
    const bad: string[] = [];
    for (const v of TEXT) {
      for (const bg of ["--bg", "--bg2"]) {
        const r = contrast(vars[v], vars[bg]);
        if (r < 4.5) bad.push(`${v} ${vars[v]} on ${bg}: ${r.toFixed(2)}`);
      }
    }
    assert.deepEqual(bad, []);
  });

  test(`${name}: plot lines >= 3:1 and cursor labels >= 4.5:1 on --bg`, () => {
    const bad: string[] = [];
    const lines = ["--select-line", "--crosshair", ...Array.from({ length: 10 }, (_, i) => `--trace${i}`)];
    for (const v of lines) {
      const r = contrast(vars[v], vars["--bg"]);
      if (r < 3) bad.push(`${v} ${vars[v]}: ${r.toFixed(2)}`);
    }
    // cursor 1 and 2 label their lines and the readout box titles (on --bg and the active --bg2)
    for (const v of ["--cursor", "--cursor2"]) {
      for (const bg of ["--bg", "--bg2"]) {
        const c = contrast(vars[v], vars[bg]);
        if (c < 4.5) bad.push(`${v} ${vars[v]} on ${bg}: ${c.toFixed(2)}`);
      }
    }
    // the two cursors stay apart from each other (distinct hues; the dash patterns differ too)
    assert.notEqual(vars["--cursor"], vars["--cursor2"]);
    assert.deepEqual(bad, []);
  });

  test(`${name}: editor caret >= 4.5:1 on --bg`, () => {
    assert.ok(contrast(vars["--cm-caret"], vars["--bg"]) >= 4.5);
  });
}
