// The fixed deck set of the browser speed benchmark: public decks of this repository, with the
// run length changed so that each takes about 0.5 to 1.5 s in the native build.
// `edit`: [from, to] text replacements; each must match, so a changed deck is noticed.
const ex = (n) => `web/playground/examples/${n}.net`;
export const DECKS = [
  { name: "flyback", src: ex("flyback_snubber"), what: "flyback converter, diodes + VDMOS, .step of 3" },
  { name: "class_d", src: ex("class_d"), edit: [[".tran 0 3m 0 20n", ".tran 0 30m 0 20n"]], what: "class-D stage, 2 switches, LC filter: 11 unknowns, 1.6 M points" },
  { name: "cmos_ring", src: ex("cmos_ring"), edit: [[".tran 0 1u 0 10p", ".tran 0 0.5u 0 10p"]], what: "CMOS ring oscillator + dividers, MOS level 1" },
  { name: "bjt_amp", src: ex("tl_classab_bjt"), edit: [[".tran 0 1 0", ".tran 0 0.1 0"]], what: "class-AB amplifier, Gummel-Poon BJTs" },
  { name: "bjt_pll", src: ex("tl_pll_bjt"), edit: [[".tran 0 20m 0", ".tran 0 5m 0"]], what: "transistor-level PLL, BJTs" },
  { name: "bsim3_filt", src: ex("tl_filtbank_b3"), edit: [[".tran 0 200m 0", ".tran 0 20m 0"]], what: "op-amp filter bank, BSIM3 MOSFETs" },
  { name: "expr_hh", src: ex("hodgkin_huxley"), edit: [[".tran 0 100m 0 20u", ".tran 0 4 0 20u"], ["10u 10u 1 2)", "10u 10u 10 20)"]], what: "neuron model, all behavioural expressions (exp, **, if)" },
  { name: "logic_sd", src: ex("sigma_delta"), edit: [[".tran 0 5m 0 50n", ".tran 0 20m 0 50n"]], what: "sigma-delta modulator, 5 D flip-flops" },
  { name: "mixed_1k", src: "tests/decks/core/prof/mixed.net", what: "120 cells of diode, tanh() source, switch: ~1000 unknowns" },
  { name: "net_1600", src: "tests/decks/bench/bench_e1600_900003.net", what: "random mixed network, 1600 elements" },
  { name: "ac_step", src: ex("mc_sallen_key"), edit: [[".ac dec 40 10 100k", ".ac dec 8000 10 100k\n.save V(out)"]], what: ".ac of a filter, .step of 100 Monte Carlo runs" },
  { name: "snp_tran", src: "tests/decks/snp/filt_tran.net", files: ["tests/decks/snp/filt.s2p"], edit: [[".tran 20n", ".tran 80u"]], what: "S-parameter block (Touchstone) in .tran" },
  { name: "lossy_line", src: "web/scripts/bench/decks/lossy_line.net", what: "coupled lossy lines (RLGC) in .tran" },
  { name: "tiny", src: ex("lissajous"), what: "a tiny deck: start-up dominates", tiny: true },
];

export function deckInput(root, d, readFile) {
  let text = readFile(`${root}/${d.src}`, "utf8");
  for (const [a, b] of d.edit ?? []) {
    if (!text.includes(a)) throw new Error(`${d.src}: '${a}' not found: the deck changed, fix decks.mjs`);
    text = text.replace(a, b);
  }
  const files = { [`${d.name}.net`]: Buffer.from(text) };
  for (const f of d.files ?? []) files[f.split("/").pop()] = readFile(`${root}/${f}`);
  return files;
}
