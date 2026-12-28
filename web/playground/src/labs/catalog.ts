// Public routes are relative to the project root (including GitHub Pages).
export const experiments = [
  {
    path: "eye-diagram",
    title: "Eye diagram simulator",
    name: "Signal integrity",
    summary: "Send a 127-bit pattern through a lossy PCB trace. Measure eye opening and jitter at the receiver.",
    note: "This example IBIS model drives one of two coupled traces. The receiver has on-die termination. Compare its typical and weak corners against the same example mask. Use this mask for exploration only.",
    tip: "Switch to the weak corner and watch the mask. A series resistor can reduce jitter while shrinking the eye. The optional continuous-time equalizer uses poles at 2 and 8 GHz.",
    fields: [
      ["rate", "Data rate (Gbit/s)", 1.6, 0.5, 4, 0.1],
      ["length", "Trace length (cm)", 12, 3, 30, 1],
      ["series", "Source series R (Ω)", 0, 0, 100, 1],
      ["term", "Extra load to 0.6 V", 0, ["None", "100 Ω", "50 Ω"]],
      ["drive", "Drive corner", 0, ["Typical", "Weak", "Strong"]],
      ["eq", "Equalizer peaking (dB)", 0, 0, 9, 1],
    ],
  },
  {
    path: "s-parameters",
    title: "RF impedance matching",
    name: "S-parameters",
    summary:
      "Tune a matching network between two 50 Ω ports. Follow S11 on the Smith chart and compare reflected and transmitted power.",
    note: "The example puts a series inductor and shunt capacitor ahead of 25 Ω in series with the output port. A local Touchstone two-port replaces the 25 Ω resistor. The export includes the matching network.",
    tip: "Move the frequency marker or select a point on the Smith chart. The center represents a 50 Ω match. A smaller |S11| means less power is reflected. Keep the sweep inside the measured band of imported data.",
    fields: [
      ["inductor", "Series L (nH)", 56, 0.01, 10000, 0.01],
      ["capacitor", "Shunt C (pF)", 15, 0.01, 10000, 0.01],
      ["start", "Start (MHz)", 10, 0.001, 100000, 0.001],
      ["end", "Stop (MHz)", 1000, 0.001, 100000, 0.001],
    ],
  },
  {
    path: "loop-stability",
    title: "Loop stability analyzer",
    name: "Feedback",
    summary:
      "Adjust an amplifier’s compensation and capacitive load. Measure loop gain and phase margin without breaking the feedback path.",
    note: "The .loopgain probe measures the small-signal return ratio in a closed feedback loop. This model has a dominant pole and a load pole. A missing phase crossing means the sweep cannot report a finite gain margin.",
    tip: "Increase the load capacitance to bring the second pole closer to crossover. Then increase the compensation capacitance and compare the phase margin and bandwidth.",
    fields: [
      ["comp", "Compensation (pF)", 159, 1, 10000, 1],
      ["load", "Load (nF)", 10, 0.01, 1000, 0.01],
      ["feedback", "Feedback R (kΩ)", 10, 0.1, 1000, 0.1],
      ["minimum", "Min. phase margin (°)", 45, 0, 90, 1],
    ],
  },
] as const;
export type Experiment = (typeof experiments)[number];
export const labPaths = ["labs", ...experiments.map((e) => e.path)];
