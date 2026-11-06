//! b4check.c: `BSIM4checkModel`, the parameter sanity checks (fatal errors and warnings) run
//! by `BSIM4temp` when paramChk = 1.
//!
//! Derived from the UC Berkeley BSIM4.6.1 model code (BSIM461.zip: b4set.c, b4temp.c, b4ld.c,
//! b4check.c, b4geo.c, b4cvtest.c, bsim4def.h; authors W. Liu, X. Xi, M. Dunga, W. Yang,
//! A. Niknejad, C. Hu; Project Director Prof. Chenming Hu), transcribed to Rust.
//! Developed by the UC Berkeley BSIM Research Group. The BSIM4 code carries this notice:
//!
//!   Copyright 2006 Regents of the University of California. All rights reserved.
//!   The terms under which the software is provided are as the following. Software is
//!   distributed as is, completely without warranty or service support. The University of
//!   California and its employees are not liable for the condition or performance of the
//!   software. The University owns the copyright but shall not be liable for any infringement
//!   of copyright or other proprietary rights brought by third parties against the users of
//!   the software. The University of California hereby disclaims all implied warranties. The
//!   University of California grants the users the right to modify, copy, and redistribute the
//!   software and documentation, both within the user's organization and externally, subject
//!   to the following restrictions: 1. The users agree not to charge for the University of
//!   California code itself but may charge for additions, extensions, or support. 2. In any
//!   product based on the software, the users agree to acknowledge the UC Berkeley BSIM
//!   Research Group that developed the software. This acknowledgment shall appear in the
//!   product documentation. 3. The users agree to obey all U.S. Government restrictions
//!   governing redistribution or export of the software. 4. The users agree to reproduce any
//!   copyright notice which appears on the software on any copy or modification of such made
//!   available to others. (B4TERMS_OF_USE, Chenming Hu and Jane Xuemei Xi, April 2003)
#![allow(unused_parens)]

use super::defs::{Inst, Model, Size};
use super::math::{fabs, fmt_g};
use super::setup::Msg;

/// `BSIM4checkModel` for one instance and its size-dependent record: returns true when a fatal
/// error was found (the C's `Fatal_Flag`). Messages are the C `printf` texts, in C order; like
/// the C it clamps some parameters of `m`, `h` and `pp` (hence `&mut`).
///
/// Not ported, by design: the `bsim4.out` log file (all `fprintf(fplog, ...)` lines; LTspice
/// does not write it) and therefore the "Can't open log file" branch (the checks always run);
/// the `strcmp(version, "4.6.1")` warning (VERSION is a string the records do not keep;
/// LTspice prints its own version warning instead, fixture `bsim4_ver.json`, and no
/// "This model is BSIM4.6.1" line in any fixture).
pub fn check_model(
    m: &mut Model,
    h: &mut Inst,
    pp: &mut Size,
    ckt_temp: f64,
    msgs: &mut Vec<Msg>,
) -> bool {
    let mut Fatal_Flag: f64 = 0.0;
    if (h.rgatemod == 2.0) || (h.rgatemod == 3.0) {
        if (h.trnqsmod == 1.0) || (h.acnqsmod == 1.0) {
            msgs.push(Msg {
                fatal: false,
                text: "Warning: You've selected both Rg and charge deficit NQS; select one only."
                    .into(),
            });
        }
    }
    if m.toxe <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Toxe = {} is not positive.", fmt_g(m.toxe)),
        });
        Fatal_Flag = 1.0;
    }
    if m.toxp <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Toxp = {} is not positive.", fmt_g(m.toxp)),
        });
        Fatal_Flag = 1.0;
    }
    if m.eot <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: EOT = {} is not positive.", fmt_g(m.eot)),
        });
        Fatal_Flag = 1.0;
    }
    if m.epsrgate < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Epsrgate = {} is not positive.", fmt_g(m.epsrgate)),
        });
        Fatal_Flag = 1.0;
    }
    if m.epsrsub < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Epsrsub = {} is not positive.", fmt_g(m.epsrsub)),
        });
        Fatal_Flag = 1.0;
    }
    if m.easub < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Easub = {} is not positive.", fmt_g(m.easub)),
        });
        Fatal_Flag = 1.0;
    }
    if m.ni0sub <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Easub = {} is not positive.", fmt_g(m.ni0sub)),
        });
        Fatal_Flag = 1.0;
    }
    if m.toxm <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Toxm = {} is not positive.", fmt_g(m.toxm)),
        });
        Fatal_Flag = 1.0;
    }
    if m.toxref <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Toxref = {} is not positive.", fmt_g(m.toxref)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.lpe0 < -pp.leff {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Lpe0 = {} is less than -Leff.", fmt_g(pp.lpe0)),
        });
        Fatal_Flag = 1.0;
    }
    if m.lintnoi > pp.leff / 2.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!(
                "Fatal: Lintnoi = {} is too large - Leff for noise is negative.",
                fmt_g(m.lintnoi)
            ),
        });
        Fatal_Flag = 1.0;
    }
    if pp.lpeb < -pp.leff {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Lpeb = {} is less than -Leff.", fmt_g(pp.lpeb)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.ndep <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Ndep = {} is not positive.", fmt_g(pp.ndep)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.phi <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!(
                "Fatal: Phi = {} is not positive. Please check Phin and Ndep",
                fmt_g(pp.phi)
            ),
        });
        msgs.push(Msg {
            fatal: false,
            text: format!("	   Phin = {}  Ndep = {} ", fmt_g(pp.phin), fmt_g(pp.ndep)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.nsub <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Nsub = {} is not positive.", fmt_g(pp.nsub)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.ngate < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Ngate = {} Ngate is not positive.", fmt_g(pp.ngate)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.ngate > 1.0e25 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Ngate = {} Ngate is too high", fmt_g(pp.ngate)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.xj <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Xj = {} is not positive.", fmt_g(pp.xj)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.dvt1 < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Dvt1 = {} is negative.", fmt_g(pp.dvt1)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.dvt1w < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Dvt1w = {} is negative.", fmt_g(pp.dvt1w)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.w0 == -pp.weff {
        msgs.push(Msg {
            fatal: true,
            text: "Fatal: (W0 + Weff) = 0 causing divided-by-zero.".into(),
        });
        Fatal_Flag = 1.0;
    }
    if pp.dsub < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Dsub = {} is negative.", fmt_g(pp.dsub)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.b1 == -pp.weff {
        msgs.push(Msg {
            fatal: true,
            text: "Fatal: (B1 + Weff) = 0 causing divided-by-zero.".into(),
        });
        Fatal_Flag = 1.0;
    }
    if h.u0temp <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!(
                "Fatal: u0 at current temperature = {} is not positive.",
                fmt_g(h.u0temp)
            ),
        });
        Fatal_Flag = 1.0;
    }
    if pp.delta < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Delta = {} is less than zero.", fmt_g(pp.delta)),
        });
        Fatal_Flag = 1.0;
    }
    if h.vsattemp <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!(
                "Fatal: Vsat at current temperature = {} is not positive.",
                fmt_g(h.vsattemp)
            ),
        });
        Fatal_Flag = 1.0;
    }
    if pp.pclm <= 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Pclm = {} is not positive.", fmt_g(pp.pclm)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.drout < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Drout = {} is negative.", fmt_g(pp.drout)),
        });
        Fatal_Flag = 1.0;
    }
    if h.nf < 1.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!(
                "Fatal: Number of finger = {} is smaller than one.",
                fmt_g(h.nf)
            ),
        });
        Fatal_Flag = 1.0;
    }
    if (h.sa > 0.0) && (h.sb > 0.0) && ((h.nf == 1.0) || ((h.nf > 1.0) && (h.sd > 0.0))) {
        if m.saref <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: SAref = {} is not positive.", fmt_g(m.saref)),
            });
            Fatal_Flag = 1.0;
        }
        if m.sbref <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: SBref = {} is not positive.", fmt_g(m.sbref)),
            });
            Fatal_Flag = 1.0;
        }
    }
    if (h.l + m.xl) <= m.xgl {
        msgs.push(Msg {
            fatal: true,
            text: "Fatal: The parameter xgl must be smaller than Ldrawn+XL.".into(),
        });
        Fatal_Flag = 1.0;
    }
    if h.ngcon < 1.0 {
        msgs.push(Msg {
            fatal: true,
            text: "Fatal: The parameter ngcon cannot be smaller than one.".into(),
        });
        Fatal_Flag = 1.0;
    }
    if (h.ngcon != 1.0) && (h.ngcon != 2.0) {
        h.ngcon = 1.0;
        msgs.push(Msg {
            fatal: false,
            text: "Warning: Ngcon must be equal to one or two; reset to 1.0.".into(),
        });
    }
    if m.gbmin < 1.0e-20 {
        msgs.push(Msg {
            fatal: false,
            text: format!("Warning: Gbmin = {} is too small.", fmt_g(m.gbmin)),
        });
    }
    if pp.fprout < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: fprout = {} is negative.", fmt_g(pp.fprout)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.pdits < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: pdits = {} is negative.", fmt_g(pp.pdits)),
        });
        Fatal_Flag = 1.0;
    }
    if m.pditsl < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: pditsl = {} is negative.", fmt_g(m.pditsl)),
        });
        Fatal_Flag = 1.0;
    }
    if (m.igbmod != 0.0) {
        if pp.nigbinv <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: nigbinv = {} is non-positive.", fmt_g(pp.nigbinv)),
            });
            Fatal_Flag = 1.0;
        }
        if pp.nigbacc <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: nigbacc = {} is non-positive.", fmt_g(pp.nigbacc)),
            });
            Fatal_Flag = 1.0;
        }
    }
    if (m.igcmod != 0.0) {
        if pp.nigc <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: nigc = {} is non-positive.", fmt_g(pp.nigc)),
            });
            Fatal_Flag = 1.0;
        }
        if pp.poxedge <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: poxedge = {} is non-positive.", fmt_g(pp.poxedge)),
            });
            Fatal_Flag = 1.0;
        }
        if pp.pigcd <= 0.0 {
            msgs.push(Msg {
                fatal: true,
                text: format!("Fatal: pigcd = {} is non-positive.", fmt_g(pp.pigcd)),
            });
            Fatal_Flag = 1.0;
        }
    }
    if pp.clc < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Clc = {} is negative.", fmt_g(pp.clc)),
        });
        Fatal_Flag = 1.0;
    }
    if pp.ckappas < 0.02 {
        msgs.push(Msg {
            fatal: false,
            text: format!("Warning: ckappas = {} is too small.", fmt_g(pp.ckappas)),
        });
        pp.ckappas = 0.02;
    }
    if pp.ckappad < 0.02 {
        msgs.push(Msg {
            fatal: false,
            text: format!("Warning: ckappad = {} is too small.", fmt_g(pp.ckappad)),
        });
        pp.ckappad = 0.02;
    }
    if m.vtss < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtss = {} is negative.", fmt_g(m.vtss)),
        });
        Fatal_Flag = 1.0;
    }
    if m.vtsd < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtsd = {} is negative.", fmt_g(m.vtsd)),
        });
        Fatal_Flag = 1.0;
    }
    if m.vtssws < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtssws = {} is negative.", fmt_g(m.vtssws)),
        });
        Fatal_Flag = 1.0;
    }
    if m.vtsswd < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtsswd = {} is negative.", fmt_g(m.vtsswd)),
        });
        Fatal_Flag = 1.0;
    }
    if m.vtsswgs < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtsswgs = {} is negative.", fmt_g(m.vtsswgs)),
        });
        Fatal_Flag = 1.0;
    }
    if m.vtsswgd < 0.0 {
        msgs.push(Msg {
            fatal: true,
            text: format!("Fatal: Vtsswgd = {} is negative.", fmt_g(m.vtsswgd)),
        });
        Fatal_Flag = 1.0;
    }
    if m.paramchk == 1.0 {
        if pp.leff <= 1.0e-9 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Leff = {} <= 1.0e-9. Recommended Leff >= 1e-8 ",
                    fmt_g(pp.leff)
                ),
            });
        }
        if pp.leffcv <= 1.0e-9 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Leff for CV = {} <= 1.0e-9. Recommended LeffCV >=1e-8 ",
                    fmt_g(pp.leffcv)
                ),
            });
        }
        if pp.weff <= 1.0e-9 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Weff = {} <= 1.0e-9. Recommended Weff >=1e-7 ",
                    fmt_g(pp.weff)
                ),
            });
        }
        if pp.weffcv <= 1.0e-9 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Weff for CV = {} <= 1.0e-9. Recommended WeffCV >= 1e-7 ",
                    fmt_g(pp.weffcv)
                ),
            });
        }
        if m.toxe < 1.0e-10 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Toxe = {} is less than 1A. Recommended Toxe >= 5A",
                    fmt_g(m.toxe)
                ),
            });
        }
        if m.toxp < 1.0e-10 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Toxp = {} is less than 1A. Recommended Toxp >= 5A",
                    fmt_g(m.toxp)
                ),
            });
        }
        if m.toxm < 1.0e-10 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Toxm = {} is less than 1A. Recommended Toxm >= 5A",
                    fmt_g(m.toxm)
                ),
            });
        }
        if pp.ndep <= 1.0e12 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Ndep = {} may be too small.", fmt_g(pp.ndep)),
            });
        } else if pp.ndep >= 1.0e21 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Ndep = {} may be too large.", fmt_g(pp.ndep)),
            });
        }
        if pp.nsub <= 1.0e14 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Nsub = {} may be too small.", fmt_g(pp.nsub)),
            });
        } else if pp.nsub >= 1.0e21 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Nsub = {} may be too large.", fmt_g(pp.nsub)),
            });
        }
        if (pp.ngate > 0.0) && (pp.ngate <= 1.0e18) {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Ngate = {} is less than 1.E18cm^-3.",
                    fmt_g(pp.ngate)
                ),
            });
        }
        if pp.dvt0 < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Dvt0 = {} is negative.", fmt_g(pp.dvt0)),
            });
        }
        if fabs(1.0e-8 / (pp.w0 + pp.weff)) > 10.0 {
            msgs.push(Msg {
                fatal: false,
                text: "Warning: (W0 + Weff) may be too small.".into(),
            });
        }
        if pp.nfactor < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Nfactor = {} is negative.", fmt_g(pp.nfactor)),
            });
        }
        if pp.cdsc < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Cdsc = {} is negative.", fmt_g(pp.cdsc)),
            });
        }
        if pp.cdscd < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Cdscd = {} is negative.", fmt_g(pp.cdscd)),
            });
        }
        if h.eta0 < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Eta0 = {} is negative.", fmt_g(h.eta0)),
            });
        }
        if fabs(1.0e-8 / (pp.b1 + pp.weff)) > 10.0 {
            msgs.push(Msg {
                fatal: false,
                text: "Warning: (B1 + Weff) may be too small.".into(),
            });
        }
        if pp.a2 < 0.01 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: A2 = {} is too small. Set to 0.01.", fmt_g(pp.a2)),
            });
            pp.a2 = 0.01;
        } else if pp.a2 > 1.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: A2 = {} is larger than 1. A2 is set to 1 and A1 is set to 0.",
                    fmt_g(pp.a2)
                ),
            });
            pp.a2 = 1.0;
            pp.a1 = 0.0;
        }
        if pp.prwg < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Prwg = {} is negative. Set to zero.",
                    fmt_g(pp.prwg)
                ),
            });
            pp.prwg = 0.0;
        }
        if pp.rdsw < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Rdsw = {} is negative. Set to zero.",
                    fmt_g(pp.rdsw)
                ),
            });
            pp.rdsw = 0.0;
            pp.rds0 = 0.0;
        }
        if pp.rds0 < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Rds at current temperature = {} is negative. Set to zero.",
                    fmt_g(pp.rds0)
                ),
            });
            pp.rds0 = 0.0;
        }
        if pp.rdswmin < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Rdswmin at current temperature = {} is negative. Set to zero.",
                    fmt_g(pp.rdswmin)
                ),
            });
            pp.rdswmin = 0.0;
        }
        if pp.pscbe2 <= 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Pscbe2 = {} is not positive.", fmt_g(pp.pscbe2)),
            });
        }
        if pp.vsattemp < 1.0e3 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Vsat at current temperature = {} may be too small.",
                    fmt_g(pp.vsattemp)
                ),
            });
        }
        if (m.lambda_given) && (pp.lambda > 0.0) {
            if pp.lambda > 1.0e-9 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: Lambda = {} may be too large.", fmt_g(pp.lambda)),
                });
            }
        }
        if (m.vtl_given) && (pp.vtl > 0.0) {
            if pp.vtl < 6.0e4 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: Thermal velocity vtl = {} may be too small.",
                        fmt_g(pp.vtl)
                    ),
                });
            }
            if pp.xn < 3.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: back scattering coeff xn = {} is too small. Reset to 3.0 ",
                        fmt_g(pp.xn)
                    ),
                });
                pp.xn = 3.0;
            }
            if m.lc < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: back scattering coeff lc = {} is too small. Reset to 0.0",
                        fmt_g(m.lc)
                    ),
                });
                pp.lc = 0.0;
            }
        }
        if pp.pdibl1 < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Pdibl1 = {} is negative.", fmt_g(pp.pdibl1)),
            });
        }
        if pp.pdibl2 < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Pdibl2 = {} is negative.", fmt_g(pp.pdibl2)),
            });
        }
        if (h.sa > 0.0) && (h.sb > 0.0) && ((h.nf == 1.0) || ((h.nf > 1.0) && (h.sd > 0.0))) {
            if m.lodk2 <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: LODK2 = {} is not positive.", fmt_g(m.lodk2)),
                });
            }
            if m.lodeta0 <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: LODETA0 = {} is not positive.", fmt_g(m.lodeta0)),
                });
            }
        }
        if h.rgatemod == 1.0 {
            if m.rshg <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: rshg should be positive for rgateMod = 1.".into(),
                });
            }
        } else if h.rgatemod == 2.0 {
            if m.rshg <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: rshg <= 0.0 for rgateMod = 2.".into(),
                });
            } else if pp.xrcrg1 <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: xrcrg1 <= 0.0 for rgateMod = 2.".into(),
                });
            }
        }
        if h.rgatemod == 3.0 {
            if m.rshg <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: rshg should be positive for rgateMod = 3.".into(),
                });
            } else if pp.xrcrg1 <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: "Warning: xrcrg1 should be positive for rgateMod = 3.".into(),
                });
            }
        }
        if pp.moin < 5.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Moin = {} is too small.", fmt_g(pp.moin)),
            });
        }
        if pp.moin > 25.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Moin = {} is too large.", fmt_g(pp.moin)),
            });
        }
        if m.capmod == 2.0 {
            if pp.acde < 0.1 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: Acde = {} is too small.", fmt_g(pp.acde)),
                });
            }
            if pp.acde > 1.6 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: Acde = {} is too large.", fmt_g(pp.acde)),
                });
            }
        }
        if m.cgdo < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: cgdo = {} is negative. Set to zero.",
                    fmt_g(m.cgdo)
                ),
            });
            m.cgdo = 0.0;
        }
        if m.cgso < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: cgso = {} is negative. Set to zero.",
                    fmt_g(m.cgso)
                ),
            });
            m.cgso = 0.0;
        }
        if m.cgbo < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: cgbo = {} is negative. Set to zero.",
                    fmt_g(m.cgbo)
                ),
            });
            m.cgbo = 0.0;
        }
        if m.tnoimod == 1.0 {
            if m.tnoia < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: tnoia = {} is negative. Set to zero.",
                        fmt_g(m.tnoia)
                    ),
                });
                m.tnoia = 0.0;
            }
            if m.tnoib < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: tnoib = {} is negative. Set to zero.",
                        fmt_g(m.tnoib)
                    ),
                });
                m.tnoib = 0.0;
            }
            if m.rnoia < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: rnoia = {} is negative. Set to zero.",
                        fmt_g(m.rnoia)
                    ),
                });
                m.rnoia = 0.0;
            }
            if m.rnoib < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: rnoib = {} is negative. Set to zero.",
                        fmt_g(m.rnoib)
                    ),
                });
                m.rnoib = 0.0;
            }
        }
        if m.sjctemissioncoeff < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Njs = {} is negative.", fmt_g(m.sjctemissioncoeff)),
            });
        }
        if m.djctemissioncoeff < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!("Warning: Njd = {} is negative.", fmt_g(m.djctemissioncoeff)),
            });
        }
        if m.njtsstemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njts = {} is negative at temperature = {}.",
                    fmt_g(m.njtsstemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.njtsswstemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njtssw = {} is negative at temperature = {}.",
                    fmt_g(m.njtsswstemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.njtsswgstemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njtsswg = {} is negative at temperature = {}.",
                    fmt_g(m.njtsswgstemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.njtsd_given && m.njtsdtemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njtsd = {} is negative at temperature = {}.",
                    fmt_g(m.njtsdtemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.njtsswd_given && m.njtsswdtemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njtsswd = {} is negative at temperature = {}.",
                    fmt_g(m.njtsswdtemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.njtsswgd_given && m.njtsswgdtemp < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: Njtsswgd = {} is negative at temperature = {}.",
                    fmt_g(m.njtsswgdtemp),
                    fmt_g(ckt_temp)
                ),
            });
        }
        if m.ntnoi < 0.0 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: ntnoi = {} is negative. Set to zero.",
                    fmt_g(m.ntnoi)
                ),
            });
            m.ntnoi = 0.0;
        }
        if m.sbulkjctbotgradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJS = {} is too big. Set to 0.99.",
                    fmt_g(m.sbulkjctbotgradingcoeff)
                ),
            });
            m.sbulkjctbotgradingcoeff = 0.99;
        }
        if m.sbulkjctsidegradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJSWS = {} is too big. Set to 0.99.",
                    fmt_g(m.sbulkjctsidegradingcoeff)
                ),
            });
            m.sbulkjctsidegradingcoeff = 0.99;
        }
        if m.sbulkjctgatesidegradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJSWGS = {} is too big. Set to 0.99.",
                    fmt_g(m.sbulkjctgatesidegradingcoeff)
                ),
            });
            m.sbulkjctgatesidegradingcoeff = 0.99;
        }
        if m.dbulkjctbotgradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJD = {} is too big. Set to 0.99.",
                    fmt_g(m.dbulkjctbotgradingcoeff)
                ),
            });
            m.dbulkjctbotgradingcoeff = 0.99;
        }
        if m.dbulkjctsidegradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJSWD = {} is too big. Set to 0.99.",
                    fmt_g(m.dbulkjctsidegradingcoeff)
                ),
            });
            m.dbulkjctsidegradingcoeff = 0.99;
        }
        if m.dbulkjctgatesidegradingcoeff >= 0.99 {
            msgs.push(Msg {
                fatal: false,
                text: format!(
                    "Warning: MJSWGD = {} is too big. Set to 0.99.",
                    fmt_g(m.dbulkjctgatesidegradingcoeff)
                ),
            });
            m.dbulkjctgatesidegradingcoeff = 0.99;
        }
        if m.wpemod == 1.0 {
            if m.scref <= 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!(
                        "Warning: SCREF = {} is not positive. Set to 1e-6.",
                        fmt_g(m.scref)
                    ),
                });
                m.scref = 1.0e-6;
            }
            if h.sca < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: SCA = {} is negative. Set to 0.0.", fmt_g(h.sca)),
                });
                h.sca = 0.0;
            }
            if h.scb < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: SCB = {} is negative. Set to 0.0.", fmt_g(h.scb)),
                });
                h.scb = 0.0;
            }
            if h.scc < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: SCC = {} is negative. Set to 0.0.", fmt_g(h.scc)),
                });
                h.scc = 0.0;
            }
            if h.sc < 0.0 {
                msgs.push(Msg {
                    fatal: false,
                    text: format!("Warning: SC = {} is negative. Set to 0.0.", fmt_g(h.sc)),
                });
                h.sc = 0.0;
            }
        }
    }
    Fatal_Flag != 0.0
}
