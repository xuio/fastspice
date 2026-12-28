import type { EyeOptions } from "fastspice";

export type Controls = Record<string, number>;

// The same coupled line and IBIS corners as docs/examples/flows/link.cir.
// Scale the entire pattern, including its edges, with the unit interval.
export function eyeDeck({ rate, drive, series, term, length }: Controls, pattern: string) {
  const scale = 1.6 / rate;
  const bits = pattern
    .slice(pattern.indexOf("Vbit"))
    .trim()
    .replace(/(\d+(?:\.\d+)?)n\b/g, (_, t) => Number((+t * scale).toFixed(9)) + "n");
  return `* FastSpice PRBS7 link at ${rate} Gbit/s
.ibis chip file="link.ibs"
${bits}
.param k=${drive} Rser=${series || "1m"}
Von on 0 1
Voff off 0 0
X1 a bit on NC NC NC chip pin=1 supply=file corner={k}
Rs a a1 {Rser}
W1 a1 a2 0 b1 b2 0 N=2 L=${length / 100} RLGCMODEL=pair fmax=20g
.model pair W MODELTYPE=RLGC N=2
+ Lo=350n 70n 350n  Co=120p -9p 120p
+ Ro=5 0.5 5  Rs=6e-4 6e-5 6e-4  Gd=1.5e-11 -1e-12 1.5e-11
R1 a2 0 50
R2 b2 0 50
X2 b1 off off rx NC NC chip pin=1 supply=file corner={k}
${term ? "Vmid mid 0 0.6\nRt b1 mid " + (term === 1 ? 100 : 50) + "\n" : ""}.tran 0 ${79 * scale}n
.save V(x2.die)
.end
`;
}
export function eyeOptions({ rate, eq }: Controls, mask: string): EyeOptions {
  return {
    signals: ["V(x2.die)"],
    freq: rate * 1e9,
    from: (5e-9 * 1.6) / rate,
    bins: [500, 220],
    mask,
    ctle: eq ? { poles: [2e9, 8e9], peaking: eq } : undefined,
  };
}
export function matchingDeck({ inductor, capacitor, start, end }: Controls, imported = false) {
  if (!(end > start)) throw Error("Set the stop frequency above the start frequency.");
  return `* FastSpice matching network with 50 ohm reference ports
V1 in 0 AC 1 Rser=50
V2 out 0 0 Rser=50
L1 in m ${inductor}n Rser=0
C1 m 0 ${capacitor}p
${imported ? '.snp DUT "network.s2p" dc=thru\nX1 m out DUT' : "R1 m out 25"}
.net V1 V2
.ac dec 100 ${start}meg ${end}meg
.end
`;
}
export function loopDeck({ comp, load, feedback }: Controls) {
  return `* FastSpice loaded amplifier with series loop probe
Ga p 0 fb 0 1m
Rp p 0 100meg
Cp p 0 ${comp}p
E1 x 0 p 0 1
Ro x y 100
Vp y yb 0
CL yb 0 ${load}n
RL yb 0 1k
R2 yb fb ${feedback}k
R1 fb 0 1k
Ri fb 0 100k
.ac dec 100 1 1g
.loopgain Vp
.end
`;
}
