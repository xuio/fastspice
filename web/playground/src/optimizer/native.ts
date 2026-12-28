import type { Spec } from "./studies";

// Use the units shown on the axes in TOML and Study.run_batch. Only bundled
// templates have known semantics for SPICE parameter substitution.
export function studyDeck(s: Spec) {
  if (s.slug === "custom") throw Error("Use Python to replay literal substitutions in a custom deck.");
  const x = (s.x[2] + s.x[3]) / 2,
    y = (s.y[2] + s.y[3]) / 2;
  return s.template
    .replace("\n", "\n.param fsx=" + x + " fsy=" + y + "\n")
    .replace(/\{\{([xy])\}\}([numk]?)/g, (_, key, unit) => "{fs" + key + (unit ? "*1" + unit : "") + "}");
}
export function studyFiles(s: Spec) {
  let deck = studyDeck(s);
  const filename = s.slug + ".cir";
  const config = s.slug + ".toml";
  const tol = s.slug === "monte-carlo";
  const toml = [`deck = "${filename}"`, "seed = " + s.seed];
  const target = "vout = { min = " + (s.target - s.tolerance) + ", max = " + (s.target + s.tolerance) + " }";
  if (tol) {
    const range = (a: Spec["x"]) => (100 * (a[3] - a[2])) / (a[3] + a[2]);
    toml.push(
      "runs = " + s.size,
      "",
      "[tolerance]",
      'fsx = "' + range(s.x) + '%"',
      'fsy = "' + range(s.y) + '%"',
      "",
      "[goal]",
      target,
    );
  } else {
    toml.push("", "[optimize]", "max_designs = " + s.size, "", "[param]");
    for (const key of ["x", "y"] as const) {
      const [name, unit, min, max] = s[key];
      toml.push(`fs${key} = { min = ${min}, max = ${max} } # ${name} (${unit})`);
    }
    const add = (line: string) => {
      deck = deck.replace(".options", line + "\n.options");
    };
    toml.push("", "[goal]");
    switch (s.slug) {
      case "rc-timing":
        add(".meas tran deviation param abs(vout-" + s.target + ")");
        toml.push(target, 'deviation = "minimize"');
        break;
      case "low-pass-filter":
        add(".meas ac rejection param mag(stopband)");
        toml.push('rejection = "minimize"');
        break;
      case "buck-converter":
        add(".meas tran efficiency param 100*pout/pin");
        toml.push('efficiency = "maximize"');
        break;
      case "amplifier":
        add(".meas tran gain param 2000*fundamental/{fsx}\n.meas tran h3 param abs(100*third/fundamental)");
        toml.push('gain = "maximize"');
        break;
      case "audio-crossover":
        add(".meas ac error param max(abs(mag(bass)-sqrt(0.5)),abs(mag(treble)-sqrt(0.5)))");
        add(".meas ac deviation param mag(error)");
        toml.push('deviation = "minimize"');
        break;
      case "led-driver":
        add(".meas dc error param max(abs(1000*low-10),abs(1000*high-10))");
        add(".meas dc deviation param error");
        toml.push('deviation = "minimize"');
        break;
      default:
        throw Error("Unsupported native study");
    }
    for (const key of new Set(s.limits.map((l) => l[0]))) {
      const bounds = s.limits.filter((l) => l[0] === key).map(([, op, v]) => op + " = " + v);
      if (s.template.includes(".ac ")) bounds.push('part = "mag"');
      toml.push(key + " = { " + bounds.join(", ") + " }");
    }
  }
  return {
    contents: { [filename]: deck, [config]: toml.join("\n") + "\n" },
    command: "fastspice " + (tol ? "tol " : "opt ") + config,
    note:
      (tol
        ? "Native sampling uses its own random sequence. Exit code 7 means a limit was missed, including during worst-case checks."
        : "The native optimizer searches continuously.") + " Use Python for the exact browser inputs.",
  };
}
