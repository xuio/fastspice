#!/usr/bin/env python3
"""adevprobe: synthetic LTspice probe decks (no vendor content) for the undocumented A-device types.

  python3 gen_probes.py <outdir> [<LTspice lib/sub dir>]

e2_*: the masked type name (six 0xFD bytes, as in ADI's plain model copies) used directly;
e3_*: EXTOSC / TIMER in library context; e4_par_*: which parameter names public A-device types
accept. With the lib/sub dir also the decks that load a vendor LTspice model first
(e2_fd_afterenc, e3_tim_afterenc) and the one whose library file sits in lib/sub
(e3_tim_libdir; copy e3_tim.lib there as adevprobe_probe_tim.lib before running, remove after)."""
import sys
from pathlib import Path
out = Path(sys.argv[1]); out.mkdir(parents=True, exist_ok=True)
LIBSUB = sys.argv[2] if len(sys.argv) > 2 else None
FD = b"\xfd" * 6
CRLF = b"\r\n"

def w(name, lines, enc="latin1", eol=CRLF):
    body = eol.join(l if isinstance(l, bytes) else l.encode("latin-1") for l in lines) + eol
    if enc == "utf8":
        body = body.decode("latin-1").encode("utf-8")
    elif enc == "utf16":
        body = b"\xff\xfe" + body.decode("latin-1").encode("utf-16-le")
    (out / name).write_bytes(body)

TB = ["V1 in 0 PULSE(0 1 1u 10n 10n 2u 5u)", "RL1 q 0 100k", "RL2 qb 0 100k",
      ".tran 0 20u", ".options plotwinsize=0", ".save V(in) V(q) V(qb)", ".end"]
FDLINE = b"A1 in 0 0 0 0 qb q 0 " + FD + b" vt=.5 tripdt=5n minon=100n"
EXT = "A1 ct 0 0 0 0 qb q 0 EXTOSC Icharge=5u duty=.9 Vtcap=.5 Vhcap=.5"
TIM = "A1 in 0 0 0 0 0 q 0 TIMER maxon=1u minoff=100n vtgo=.5"

# exp 2: masked type bytes, as found in the plain copies (ANSI), and other encodings
w("e2_fd_top.net", [b"* adevprobe e2: masked FD*6 type, top level, ANSI (\xb5 marker)", FDLINE] + TB)
w("e2_fd_sub.net", ["* adevprobe e2: masked type inside .subckt in the deck", "X1 in qb q P",
                    ".subckt P a qb q", FDLINE.replace(b" in ", b" a "), ".ends P"] + TB)
w("e2_fd.sub", [b"* adevprobe e2 lib file (ANSI, CRLF, \xb5)", b".subckt PFD a qb q", FDLINE.replace(b" in ", b" a "), b".ends PFD"])
w("e2_fd_lib.net", ["* adevprobe e2: masked type inside an included .sub (.lib)", "X1 in qb q PFD", ".lib e2_fd.sub"] + TB)
w("e2_fd_inc.net", ["* adevprobe e2: masked type inside an included .sub (.include)", "X1 in qb q PFD", ".include e2_fd.sub"] + TB)
w("e2_fd_utf8.net", [b"* adevprobe e2: U+00FD*6 type, UTF-8 file", FDLINE] + TB, enc="utf8")
w("e2_fd_utf16.net", [b"* adevprobe e2: U+00FD*6 type, UTF-16LE file", FDLINE] + TB, enc="utf16")

# exp 3: EXTOSC / TIMER in library context
OSC_TB = ["Ct ct 0 100p", "RL1 q 0 100k", "RL2 qb 0 100k", ".tran 0 10u", ".options plotwinsize=0", ".save V(ct) V(q) V(qb)", ".end"]
w("e3_ext.lib", [b"* adevprobe e3 lib (ANSI, CRLF, \xb5)", b".subckt POSC ct qb q", EXT.encode(), b".ends POSC"])
w("e3_ext_lib.net", ["* adevprobe e3: EXTOSC in .subckt of an included .lib", "X1 ct qb q POSC", ".lib e3_ext.lib"] + OSC_TB)
w("e3_ext_inc.net", ["* adevprobe e3: EXTOSC in .subckt of an .include file", "X1 ct qb q POSC", ".include e3_ext.lib"] + OSC_TB)
w("e3_ext_lower.lib", [".subckt POSCL ct qb q", EXT.replace("EXTOSC", "extosc"), ".ends POSCL"], eol=b"\n")
w("e3_ext_lower.net", ["* adevprobe e3: lowercase extosc in an included ASCII LF lib", "X1 ct qb q POSCL", ".lib e3_ext_lower.lib"] + OSC_TB)
w("e3_tim.lib", [b"* adevprobe e3 lib (ANSI, CRLF, \xb5)", b".subckt PTIM in q", TIM.encode(), b".ends PTIM"])
w("e3_tim_lib.net", ["* adevprobe e3: TIMER in .subckt of an included .lib", "X1 in q PTIM", ".lib e3_tim.lib"] + TB)
# vendor-like file and subckt name (synthetic content), in a subdirectory named like LTspice's lib/sub
(out / "sub").mkdir(exist_ok=True)
(out / "sub" / "LT1026.sub").write_bytes(CRLF.join([b"* adevprobe e3 vendor-named file (synthetic content)", b".subckt LT1026 in q", TIM.encode(), b".ends LT1026"]) + CRLF)
w("e3_tim_vname.net", ["* adevprobe e3: TIMER in a file and subckt named like the vendor model", "X1 in q LT1026", ".lib sub/LT1026.sub"] + TB)
if LIBSUB:
  # probe file placed next to the vendor libs (LTspice's lib/sub; the runner copies and removes it)
  w("e3_tim_libdir.net", ["* adevprobe e3: TIMER in a file in LTspice's lib/sub dir", "X1 in q PTIM",
                          f'.lib "{LIBSUB}/adevprobe_probe_tim.lib"'] + TB)
  # an encrypted vendor model loaded in the same deck, then our own TIMER / FD subckt
  w("e3_tim_afterenc.net", ["* adevprobe e3: encrypted LT1026.sub loaded first (unused), then TIMER in our lib",
                            f'.lib "{LIBSUB}/LT1026.sub"', "X1 in q PTIM", ".lib e3_tim.lib"] + TB)
  w("e2_fd_afterenc.net", ["* adevprobe e2: encrypted LT1026.sub loaded first (unused), then masked type in our lib",
                           f'.lib "{LIBSUB}/LT1026.sub"', "X1 in qb q PFD", ".lib e2_fd.sub"] + TB)
# parameter oracle: do public types accept the masked device's parameter names?
for ty in ("BUF", "SCHMITT", "DFLOP", "SRFLOP", "AND"):
    for prm in ("minon=100n", "minoff=100n", "cycles=10", "ref=.5", "verr=1", "slope=1", "Rout=1k"):
        k = prm.split("=")[0].lower()
        w(f"e4_par_{ty.lower()}_{k}.net", [f"* adevprobe e4: does {ty} accept {k}", f"A1 in 0 0 0 0 qb q 0 {ty} vt=.5 {prm}"] + TB)
for prm in ("zzfoo=1", "eaclk=1", "duty=.5", "vtgo=.5", "maxon=1u", "icharge=1u"):
    k = prm.split("=")[0].lower()
    w(f"e4_par_buf_{k}.net", [f"* adevprobe e4: does BUF accept {k}", f"A1 in 0 0 0 0 qb q 0 BUF vt=.5 {prm}"] + TB)
