"""Regenerate the checked-in graph previews from the same decks the playground opens."""

import json
import sys
from pathlib import Path

import fastspice
import numpy as np
from matplotlib.figure import Figure
from matplotlib.ticker import EngFormatter

here = Path(__file__).resolve().parent
# Focus the preview on a few periods where showing every cycle would fill the plot.
windows = {
    "distortion": (0, 0.015),
    "buck": (0, 0.00055),
    "rlc": (0, 0.0007),
    "adapter": (0.001, 0.00105),
    "snubber": (0.001, 0.00103),
    "ring": (0, 0.00000008),
    "lc": (0, 0.00032),
    "colpitts": (39e-6, 40e-6),
    "vdp": (0.003, 0.005),
    "mc": (500, 2000),
    "ledboost": (0.001205, 0.00160),
    "pll": (0.01995, 0.020),
    "classab": (0.9, 0.95),
    "thd": (0.010, 0.014),
    "hbclip": (0.4e6, 3.6e6),
    "hbip3": (94e6, 107e6),
    "hbrf": (0, 1.7e9),
}
palette = ["#54efcc", "#ffba62", "#c5a1ff", "#6dbfff", "#ff839e", "#c6ed75"]
grid = "#22354d"


def preview(circuit, index):
    key, kind = circuit["id"], circuit["kind"]
    xy = kind == "XY"
    lines = kind == "Harmonic balance"
    frequency = kind in ("AC sweep", "Noise") or lines
    traces = circuit["traces"]
    axis = {"bandgap": "vdd", "curves": "vce"}.get(
        key, "frequency" if frequency else "time"
    )
    if xy:
        axis, traces = traces[0], traces[1:]
    result = fastspice.run(
        here.parents[2] / circuit["source"],
        vectors=[axis, *traces, *(["time"] if xy else [])],
    )
    if result.missing_vectors:
        raise ValueError(f"{key}: {result.missing_vectors}")

    figure = Figure(figsize=(12, 5.2), dpi=100, facecolor="#0b182b")
    axes = figure.add_axes((0, 0, 1, 1), facecolor="#0b182b")
    axes.set_axis_off()
    for pos in np.linspace(0, 1, 21):
        axes.plot([pos, pos], [0, 1], transform=axes.transAxes, color=grid, lw=0.8)
    for pos in np.linspace(0, 1, 10):
        axes.plot([0, 1], [pos, pos], transform=axes.transAxes, color=grid, lw=0.8)
    axes.margins(x=0.17 if xy else 0.025, y=0.14)
    if frequency and not lines:
        axes.set_xscale("log")
    result.raise_for_error()
    steps = result.steps
    count = len(traces) * len(steps)
    xunit = {"time": "s", "frequency": "Hz"}.get(axis, "V")
    yunit = "A" if traces[0].startswith("I") else "V"
    if kind == "AC sweep" or lines:
        yunit = "dB"
    if kind == "Noise":
        yunit = "V/√Hz"
    stems = []
    for j, step in enumerate(steps):
        x = step.vectors[axis].real
        sweep = step.vectors["time"] if xy else x
        window = windows.get(key, (sweep.min(), sweep.max()))
        mask = (sweep >= window[0]) & (sweep <= window[1])
        for k, trace in enumerate(traces):
            y = step.vectors[trace][mask]
            if kind == "AC sweep":
                y = 20 * np.log10(np.maximum(np.abs(y), 1e-30))
            if lines:
                # stems, as the playground draws them; far smaller lines are numerical noise
                mag = np.abs(y)
                keep = mag > 1e-7 * mag.max()
                level = 20 * np.log10(mag[keep])
                color = palette[(index + 2 * k + j) % len(palette)]
                stems.append((x[mask][keep], level, color))
                continue
            y = y.real
            if len(y) < 2 or not np.isfinite(y).all():
                raise ValueError(f"{key}: empty or invalid trace")
            color = palette[(index + 2 * k + j) % len(palette)]
            line = 2.8 if count <= 4 else 1.65
            if xy or len(y) > 40000:
                line = 1.7
            if count <= 4:
                axes.plot(x[mask], y, lw=line * 3, color=color, alpha=0.08)
            axes.plot(x[mask], y, lw=line, color=color, alpha=0.65 if count > 20 else 1)
    if lines:
        floor = min(level.min() for _, level, _ in stems) - 6
        for x, level, color in reversed(stems):
            axes.vlines(x, floor, level, color=color, lw=2.8)
            axes.plot(x, level, "o", color=color, ms=8)
    target = here / "plots" / f"{key}.png"
    figure.savefig(target, pil_kwargs={"optimize": True})
    xmin, ymin, dx, dy = axes.dataLim.bounds

    if key == "motor":  # V(rpm) represents revolutions per minute.
        yunit = "rpm"
    if key == "hh":  # The model scales 1 mV of membrane potential to 1 V.
        ymin, dy = ymin / 1000, dy / 1000

    def span(low, delta, unit):
        fmt = EngFormatter(unit=unit, places=None)
        precision = 5 if abs(delta) < abs(low) * 0.01 else 3

        def value(x):
            if unit == "rpm":
                return f"{x:,.0f} rpm"
            if unit == "dB":
                return f"{x:.3g} dB"
            return fmt(float(f"{x:.{precision}g}"))

        return f"{value(low)} to {value(low + delta)}"

    return {
        "horizontal": axis,
        "domain": span(xmin, dx, xunit),
        "range": span(ymin, dy, yunit),
        "runs": len(steps),
    }


if __name__ == "__main__":
    (here / "plots").mkdir(exist_ok=True)
    wanted = sys.argv[1:]  # ids of new circuits; without any, all of them
    stats = json.loads((here / "plots.json").read_text()) if wanted else {}
    for i, example in enumerate(json.loads((here / "circuits.json").read_text())):
        if wanted and example["id"] not in wanted:
            continue
        print(example["id"], flush=True)
        stats[example["id"]] = preview(example, i)
    (here / "plots.json").write_text(
        json.dumps(stats, indent=2, ensure_ascii=False) + "\n"
    )
