import { basename } from "node:path";
import { repo, site } from "../site-meta.ts";
import circuits from "../gallery/circuits.json" with { type: "json" };
import plots from "../gallery/plots.json" with { type: "json" };
import { studies } from "../src/optimizer/studies.ts";
import { experiments } from "../src/labs/catalog.ts";
import { guides } from "./site.ts";

export function referenceFiles() {
  const decks = circuits.map((c) => {
    const url = site + "gallery/" + c.slug + "/";
    return {
      id: c.id,
      name: c.name,
      category: c.group,
      analysis: c.kind,
      description: c.body,
      url,
      playground: site + "?example=" + c.id,
      netlist: url + basename(c.source),
      source: repo + "/blob/main/" + c.source,
      traces: c.traces,
      experiment: c.experiment,
      preview: { image: site + "gallery/plots/" + c.id + ".png", ...plots[c.id as keyof typeof plots] },
    };
  });
  const tools = [
    ...studies.map((s) => ({ name: s.title, description: s.description, url: site + "optimize/" + s.slug + "/" })),
    ...experiments.map((e) => ({ name: e.title, description: e.summary, url: site + e.path + "/" })),
  ];
  const catalog =
    JSON.stringify({ schemaVersion: 1, site, repository: repo, tools, circuits: decks }, null, 2) + "\n";
  const index = `# FastSpice

> Open-source SPICE simulator for LTspice netlists. Simulate locally in a browser, with the CLI or through Python.

## Start here

- [Online simulator](${site})
- [Technical reference and reproducible batch](${site}reference.md)
- [Machine-readable circuit catalog](${site}circuits.json) — ${decks.length} examples with original decks, trace names and plots
- [Circuit gallery](${site}gallery/)
- [Installation](${repo}/blob/main/docs/INSTALL.md)
- [Compatibility and validation](${repo}/blob/main/docs/VALIDATION.md)
- [Agent instructions](${repo}/blob/main/skills/fastspice/SKILL.md)

## Worked examples

${guides.map((g) => `- [${g.title}](${site}guides/${g.slug}/) — ${g.description}`).join("\n")}

## Simulation tools

${tools.map((t) => `- [${t.name}](${t.url}) — ${t.description}`).join("\n")}
`;
  const reference = `# FastSpice technical reference

[FastSpice](${site}) simulates SPICE netlists in a browser with WebAssembly or locally with the CLI and Python.
FastSpice 1.2.0 and later read LTspice .asc schematics, .net and .cir files. Include custom .asy symbols and model dependencies.
Run \`fastspice -b step.asc\` on [the RC schematic](${site}guides/step.asc) to measure approximately 0.6321 V at 101 µs.
The schematic editor in the buck optimizer has a fixed layout.

## Reproduce a two-design batch

Install the [CLI or Python package](${repo}/blob/main/docs/INSTALL.md). These are separate installations.
Download [nominal.net](${site}guides/nominal.net) and [slow.net](${site}guides/slow.net) into a fresh directory.
Read the input decks before running them. Both apply a 1 V step at 1 µs to a 100 nF capacitor through a resistor.
The measurement vout samples V(out) at 101 µs.

\`\`\`sh
fastspice batch nominal.net slow.net --jobs 2 --jobs-report jobs.jsonl --notices summary
\`\`\`

Read the job status and each .log measurement. Check for failed or missing measurements even when a run succeeds.

\`\`\`python
from pathlib import Path
import fastspice

decks = [Path("nominal.net"), Path("slow.net")]
results = fastspice.run_many(decks, jobs=2, timeout=60)
for deck, result in zip(decks, results):
    result.raise_for_error()
    print(deck.name, round(result.meas["vout"], 6))
\`\`\`

Expected vout in volts with FastSpice 1.3.0

| Deck | R1 | V(out) |
| --- | --- | --- |
| nominal.net | 1 kΩ | 0.632108 |
| slow.net | 2 kΩ | 0.393463 |

## Limits and interpretation

- CLI exit code 3 indicates unsupported features. Keep the diagnostic. Do not remove components to force a result.
- The [RC timing study](${site}optimize/rc-timing/) supports up to 100,000 designs. Large sweeps need desktop-class memory. Other studies have their own limits.
- [Buck optimizer](${site}optimize/buck-converter/) efficiency includes resistive losses only. Part prices are editable examples for L1 and C1.
- The [Monte Carlo study](${site}optimize/monte-carlo/) uses independent uniform draws. Simulated yield is conditional on the supplied distributions.

## Catalog format

[Read circuits.json](${site}circuits.json). Schema version 1 includes tools and circuits.
Each circuit has a stable id, a canonical url, a playground link, a netlist download, a source link, trace names and a suggested experiment.
The preview object describes the saved illustration. Its ranges are display strings, not raw waveform arrays.
For numerical work, run the source deck. Only use measurement names actually declared in the deck.

## References

- [User guide](${repo}/blob/main/docs/USER-GUIDE.md)
- [Model support and known limitations](${repo}/blob/main/docs/VALIDATION.md)
- [Python API](${repo}/tree/main/crates/fs-py)
- [Examples and automation](${repo}/tree/main/examples)
- [Source and license](${repo})
`;
  return new Map([
    ["llms.txt", index],
    ["reference.md", reference],
    ["circuits.json", catalog],
  ]);
}
