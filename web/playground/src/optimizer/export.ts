import { studyDeck, studyFiles } from "./native.ts";
import { netlist, type Spec, type Design, type Point } from "./studies.ts";

export function csv(points: Point[]) {
  const keys = Object.keys(points[0].measures);
  return (
    [
      [
        "index",
        "x",
        "y",
        "objective",
        "score",
        "passed",
        ...keys,
        ...(points[0].parts ? ["L1", "C1", "cost_USD"] : []),
      ].join(","),
      ...points.map((p) =>
        [
          p.index,
          p.x,
          p.y,
          p.value,
          p.score,
          p.pass,
          ...keys.map((k) => p.measures[k]),
          ...(p.parts ? [p.parts.l.mpn, p.parts.c.mpn, (p.parts.cents / 100).toFixed(2)] : []),
        ].join(","),
      ),
    ].join("\n") + "\n"
  );
}
export function agentTask(s: Spec) {
  return `# Reproduce the FastSpice ${s.name} study

Use the companion ${s.slug}.py export in a new directory. Inspect the circuit
and script before execution, especially any user-provided model directives.
Run with Python and fastspice==1.1.0. Record the platform and software version.

- Run all ${s.size} designs. X is ${s.x.join(" ")}. ${s.parts ? "Y is inductance in µH. Each row uses a different L1 and C1 pair from spec.parts." : "Y is " + s.y.join(" ") + "."}
- Objective: ${s.goal} ${s.metric}${s.goal === "target" ? " at " + s.target + " ± " + s.tolerance : ""} ${s.unit}.
- Additional constraints: ${JSON.stringify(s.limits)}. ${s.slug === "monte-carlo" ? "Report sampled yield for seed " + s.seed + "." : ""}
- Read summary.json and results.jsonl. Report failed measurements separately.
- If no design passed, report that. Otherwise run best.net independently,
  compare the measured values with the selected design and explain the tradeoffs.
${s.slug === "custom" || s.parts ? "" : "- Optional native follow-up: download the .toml and .cir companions, run " + studyFiles(s).command + " and summarize the native report. " + studyFiles(s).note + "\n"}- Keep the inputs and raw measurements. Never substitute an estimate for a failed run.
`;
}

// Pass circuit text as JSON data, never as executable Python. Include the exact
// decimal substitutions, so another random number generator is not required.
export function python(s: Spec, inputs: Design[], workers: number) {
  const spec = {
    ...s,
    workers,
    decks: s.parts ? Object.fromEntries(inputs.map((d) => [d.index, netlist(s, d)])) : undefined,
    study: s.slug === "custom" || s.parts ? null : studyDeck(s),
    inputs: inputs.map((d) => [d.index, String(d.x), String(d.y)]),
  };
  return `"""Reproduce this FastSpice sweep. Install fastspice==1.1.0. Review the deck before running."""
import json
import math
from pathlib import Path
from tempfile import TemporaryDirectory
import fastspice

spec = json.loads(${JSON.stringify(JSON.stringify(spec))})
out = Path(spec["slug"] + "-results")
out.mkdir(exist_ok=False)


def deck(i, x, y):
    if "decks" in spec:
        return spec["decks"][str(i)]
    return spec["template"].replace("{{x}}", x).replace("{{y}}", y)


def evaluate(x, result):
    if not result.ok:
        raise ValueError(getattr(result,"reason",None) or getattr(result,"message",None) or "Simulation failed")
    values = result.values if spec["study"] else result.meas
    m = {k.lower(): abs(v) if isinstance(v, complex) else v for k, v in values.items()}
    kind = spec["slug"]
    if kind == "buck-converter":
        if not 0 < m["pout"] <= m["pin"]:
            raise ValueError("Invalid power balance")
        m["efficiency"] = 100 * m["pout"] / m["pin"]
    elif kind == "amplifier":
        m["gain"] = 2000 * m["fundamental"] / float(x)
        m["h3"] = abs(100 * m["third"] / m["fundamental"])
    elif kind == "led-driver":
        m["error"] = max(abs(1000 * m[k] - 10) for k in ("low", "high"))
    elif kind == "audio-crossover":
        m["error"] = max(abs(m[k] - math.sqrt(.5)) for k in ("bass", "treble"))
    elif kind == "custom":
        for k, v in result.meas.items():
            if isinstance(v, complex):
                m[k.lower()] = 20 * math.log10(abs(v))
    if not all(math.isfinite(v) for v in m.values()):
        raise ValueError("Nonfinite measurement")
    value = m[spec["metric"]]
    goal = spec["goal"]
    score = abs(value - spec["target"]) if goal == "target" else (-value if goal == "max" else value)
    passed = goal != "target" or score <= spec["tolerance"]
    for k, op, n in spec["limits"]:
        passed = passed and (m[k] >= n if op == "min" else m[k] <= n)
    return dict(measures=m, value=value, score=score, passed=passed)


best = None
passed = errors = 0
with (out / "results.jsonl").open("w") as log, TemporaryDirectory() as work:
    study = None
    if spec["study"]:
        source = Path(work) / "study.cir"
        source.write_text(spec["study"], encoding="utf-8")
        study = fastspice.Study(source, jobs=spec["workers"])
    # Bound temporary files for custom decks and memory for parameter batches.
    for start in range(0, spec["size"], 64):
        batch = spec["inputs"][start:start + 64]
        if study is not None:
            results = study.run_batch([{"fsx":float(x), "fsy":float(y)} for i,x,y in batch])
        else:
            paths = []
            for i, x, y in batch:
                path = Path(work) / f"case-{i}.net"
                path.write_text(deck(i, x, y), encoding="utf-8")
                paths.append(path)
            results = fastspice.run_many(paths, jobs=spec["workers"], timeout=30, notices="summary")
        if len(results) != len(batch):
            raise RuntimeError("Incomplete simulation batch")
        for (i, x, y), result in zip(batch, results):
            row = dict(index=i, x=x, y=y)
            if spec.get("parts"):
                pair = spec["parts"][i // (spec["size"] // len(spec["parts"]))]
                row.update(L1=pair["l"]["mpn"], C1=pair["c"]["mpn"], cost_USD=pair["cents"]/100)
            try:
                row.update(evaluate(x, result))
                if row["passed"]:
                    passed += 1
                    if best is None or (row["score"], i) < (best["score"], best["index"]):
                        best = row
            except (KeyError, ArithmeticError, ValueError, TypeError) as error:
                errors += 1
                row["error"] = str(error)
            print(json.dumps(row, allow_nan=False), file=log)
        for path in Path(work).glob("case-*"):
            path.unlink()
if best:
    (out / "best.net").write_text(deck(best["index"], best["x"], best["y"]), encoding="utf-8")
summary = dict(fastspice=fastspice.__version__, total=spec["size"], passed=passed, errors=errors, best=best)
(out / "summary.json").write_text(json.dumps(summary, indent=2))
print(json.dumps(summary, indent=2))
raise SystemExit(1 if errors else 0 if best else 2)
`;
}
