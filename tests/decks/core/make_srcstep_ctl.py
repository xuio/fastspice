#!/usr/bin/env python3
"""probe deck srcstep_ctl.net: what LTspice 17.2.4 scales in OP source stepping.

Each block is a bistable node x_i (B source Bnl, roots x = 1 and x = 5) with an independent
current sink 3m and a B injector 3m*w^-m, w its input relative to the full-scale value. The
branch x ends on tells the sign of the KCL residual at small srcfact s.
LTspice model fitted by these blocks (probes p4, p5):
independent VOLTAGE sources and every controlled-source output (B, E, F, G, H, E/G VALUE)
scale with s; independent CURRENT sources do not scale. Then s*f(x) = s*3m*w^-m - 3m:
- b blocks (w = V(c)/3 = s): x = 5 iff m > 1      -> m 0.5 0.75 1.25 1.5 2.5: 1 1 5 5 5
- kind blocks (w = |V(y)|/3 = s^2, y a scaled linear/behavioral output of V(c) or I(Vc)):
  x = 5 iff m > 0.5                               -> m 0.3 0.4 0.6 0.8 1.2: 1 1 5 5 5
"""
import sys

BNL = "Bnl{i} x{i} 0 I=1m*((V(x{i})-3)-2*tanh(5*(V(x{i})-3)))"


def block(i, w, m):
    return [BNL.format(i=i), f"Rg{i} x{i} 0 1G", f"I{i} x{i} 0 3m",
            f"Bt{i} 0 x{i} I=3m*pow(3/max({w},1m),{m})"]


def main():
    out = sys.argv[1] if len(sys.argv) > 1 else "srcstep_ctl.net"
    lines = ["* probe: controlled-source outputs scale with srcfact in OP source stepping (LT 17.2.4: x0..x4 = 1 1 5 5 5, then each group of 5 = 1 1 5 5 5)",
             "Vc c 0 3", "Rc c 0 1k",
             "Ey ye 0 c 0 1",
             "Gy 0 yg c 0 1m", "Ryg yg 0 1k",
             "Hy yh 0 Vc -1k",
             "Fy 0 yf Vc -1", "Ryf yf 0 1k",
             "Eyv yev 0 VALUE={V(c)}",
             "Gyv 0 ygv VALUE={1m*V(c)}", "Rygv ygv 0 1k",
             "Byv ybv 0 V=V(c)",
             "Byi 0 ybi I=1m*V(c)", "Rybi ybi 0 1k"]
    i = 0
    for m in ["0.5", "0.75", "1.25", "1.5", "2.5"]:
        lines += block(i, "V(c)", m)
        i += 1
    for y in ["ye", "yg", "yh", "yf", "yev", "ygv", "ybv", "ybi"]:
        for m in ["0.3", "0.4", "0.6", "0.8", "1.2"]:
            lines += block(i, f"abs(V({y}))", m)
            i += 1
    lines += [".options noopiter gminsteps=0", ".op", ".end", ""]
    open(out, "w").write("\n".join(lines))


if __name__ == "__main__":
    main()
