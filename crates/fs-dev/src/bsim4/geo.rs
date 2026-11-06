//! b4geo.c: geometry-dependent S/D diffusion areas, perimeters and resistances (multi-finger,
//! GEOMOD/RGEOMOD).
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

use super::math::max_;
use super::setup::Msg;

/// C `(int)x` for the int arguments the C passes (truncation toward zero).
#[inline(always)]
fn ci(x: f64) -> i64 {
    x as i64
}

fn warn(msgs: &mut Vec<Msg>, text: String) {
    msgs.push(Msg { fatal: false, text });
}

/// `BSIM4NumFingerDiff`.
pub fn num_finger_diff(
    nf: f64,
    minSD: f64,
    nuIntD: &mut f64,
    nuEndD: &mut f64,
    nuIntS: &mut f64,
    nuEndS: &mut f64,
) -> i32 {
    let NF: i64 = ci(nf);
    if (NF % 2) != 0 {
        *nuEndS = 1.0;
        *nuEndD = *nuEndS;
        *nuIntS = 2.0 * max_((nf - 1.0) / 2.0, 0.0);
        *nuIntD = *nuIntS;
    } else {
        if ci(minSD) == 1 {
            /* minimize # of source */
            *nuEndD = 2.0;
            *nuIntD = 2.0 * max_(nf / 2.0 - 1.0, 0.0);
            *nuEndS = 0.0;
            *nuIntS = nf;
        } else {
            *nuEndD = 0.0;
            *nuIntD = nf;
            *nuEndS = 2.0;
            *nuIntS = 2.0 * max_(nf / 2.0 - 1.0, 0.0);
        }
    }
    0
}

/// `BSIM4PAeffGeo`. On an unknown GEO the C prints a warning and leaves the outputs unchanged.
pub fn pa_eff_geo(
    nf: f64,
    geo: f64,
    minSD: f64,
    Weffcj: f64,
    DMCG: f64,
    DMCI: f64,
    DMDG: f64,
    Ps: &mut f64,
    Pd: &mut f64,
    As: &mut f64,
    Ad: &mut f64,
    msgs: &mut Vec<Msg>,
) -> i32 {
    let (T0, T1, T2): (f64, f64, f64);
    let (ADiso, ADsha, ADmer, ASiso, ASsha, ASmer): (f64, f64, f64, f64, f64, f64);
    let (PDiso, PDsha, PDmer, PSiso, PSsha, PSmer): (f64, f64, f64, f64, f64, f64);
    let (mut nuIntD, mut nuEndD, mut nuIntS, mut nuEndS) = (0.0, 0.0, 0.0, 0.0);
    let geo = ci(geo);

    if geo < 9 {
        /* For geo = 9 and 10, the numbers of S/D diffusions already known */
        num_finger_diff(
            nf,
            minSD,
            &mut nuIntD,
            &mut nuEndD,
            &mut nuIntS,
            &mut nuEndS,
        );
    }

    T0 = DMCG + DMCI;
    T1 = DMCG + DMCG;
    T2 = DMDG + DMDG;

    PDiso = T0 + T0 + Weffcj;
    PSiso = PDiso;
    PDsha = T1;
    PSsha = PDsha;
    PDmer = T2;
    PSmer = PDmer;

    ADiso = T0 * Weffcj;
    ASiso = ADiso;
    ADsha = DMCG * Weffcj;
    ASsha = ADsha;
    ADmer = DMDG * Weffcj;
    ASmer = ADmer;

    match geo {
        0 => {
            *Ps = nuEndS * PSiso + nuIntS * PSsha;
            *Pd = nuEndD * PDiso + nuIntD * PDsha;
            *As = nuEndS * ASiso + nuIntS * ASsha;
            *Ad = nuEndD * ADiso + nuIntD * ADsha;
        }
        1 => {
            *Ps = nuEndS * PSiso + nuIntS * PSsha;
            *Pd = (nuEndD + nuIntD) * PDsha;
            *As = nuEndS * ASiso + nuIntS * ASsha;
            *Ad = (nuEndD + nuIntD) * ADsha;
        }
        2 => {
            *Ps = (nuEndS + nuIntS) * PSsha;
            *Pd = nuEndD * PDiso + nuIntD * PDsha;
            *As = (nuEndS + nuIntS) * ASsha;
            *Ad = nuEndD * ADiso + nuIntD * ADsha;
        }
        3 => {
            *Ps = (nuEndS + nuIntS) * PSsha;
            *Pd = (nuEndD + nuIntD) * PDsha;
            *As = (nuEndS + nuIntS) * ASsha;
            *Ad = (nuEndD + nuIntD) * ADsha;
        }
        4 => {
            *Ps = nuEndS * PSiso + nuIntS * PSsha;
            *Pd = nuEndD * PDmer + nuIntD * PDsha;
            *As = nuEndS * ASiso + nuIntS * ASsha;
            *Ad = nuEndD * ADmer + nuIntD * ADsha;
        }
        5 => {
            *Ps = (nuEndS + nuIntS) * PSsha;
            *Pd = nuEndD * PDmer + nuIntD * PDsha;
            *As = (nuEndS + nuIntS) * ASsha;
            *Ad = nuEndD * ADmer + nuIntD * ADsha;
        }
        6 => {
            *Ps = nuEndS * PSmer + nuIntS * PSsha;
            *Pd = nuEndD * PDiso + nuIntD * PDsha;
            *As = nuEndS * ASmer + nuIntS * ASsha;
            *Ad = nuEndD * ADiso + nuIntD * ADsha;
        }
        7 => {
            *Ps = nuEndS * PSmer + nuIntS * PSsha;
            *Pd = (nuEndD + nuIntD) * PDsha;
            *As = nuEndS * ASmer + nuIntS * ASsha;
            *Ad = (nuEndD + nuIntD) * ADsha;
        }
        8 => {
            *Ps = nuEndS * PSmer + nuIntS * PSsha;
            *Pd = nuEndD * PDmer + nuIntD * PDsha;
            *As = nuEndS * ASmer + nuIntS * ASsha;
            *Ad = nuEndD * ADmer + nuIntD * ADsha;
        }
        9 => {
            /* geo = 9 and 10 happen only when nf = even */
            *Ps = PSiso + (nf - 1.0) * PSsha;
            *Pd = nf * PDsha;
            *As = ASiso + (nf - 1.0) * ASsha;
            *Ad = nf * ADsha;
        }
        10 => {
            *Ps = nf * PSsha;
            *Pd = PDiso + (nf - 1.0) * PDsha;
            *As = nf * ASsha;
            *Ad = ADiso + (nf - 1.0) * ADsha;
        }
        _ => warn(msgs, format!("Warning: Specified GEO = {geo} not matched")),
    }
    0
}

/// `BSIM4RdseffGeo`. `Type` 1 = source, 0 = drain.
///
/// C deviation (flagged, not silent): for an unknown GEO the C reads `Rint` uninitialized
/// (undefined behaviour); here `Rint` starts at 0.0 and the GEO warning is pushed, so the
/// result is `Rend` (0.0) plus the zero-resistance warning.
pub fn rds_eff_geo(
    nf: f64,
    geo: f64,
    rgeo: f64,
    minSD: f64,
    Weffcj: f64,
    Rsh: f64,
    DMCG: f64,
    DMCI: f64,
    DMDG: f64,
    Type: f64,
    Rtot: &mut f64,
    msgs: &mut Vec<Msg>,
) -> i32 {
    let mut Rint: f64 = 0.0;
    let mut Rend: f64 = 0.0;
    let (mut nuIntD, mut nuEndD, mut nuIntS, mut nuEndS) = (0.0, 0.0, 0.0, 0.0);
    let geo = ci(geo);
    let Type = ci(Type);

    if geo < 9 {
        /* since geo = 9 and 10 only happen when nf = even */
        num_finger_diff(
            nf,
            minSD,
            &mut nuIntD,
            &mut nuEndD,
            &mut nuIntS,
            &mut nuEndS,
        );

        /* Internal S/D resistance -- assume shared S or D and all wide contacts */
        if Type == 1 {
            if nuIntS == 0.0 {
                Rint = 0.0;
            } else {
                Rint = Rsh * DMCG / (Weffcj * nuIntS);
            }
        } else {
            if nuIntD == 0.0 {
                Rint = 0.0;
            } else {
                Rint = Rsh * DMCG / (Weffcj * nuIntD);
            }
        }
    }

    /* End S/D resistance  -- geo dependent */
    match geo {
        0 => {
            if Type == 1 {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        1 => {
            if Type == 1 {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        2 => {
            if Type == 1 {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        3 => {
            if Type == 1 {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        4 => {
            if Type == 1 {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                Rend = Rsh * DMDG / Weffcj;
            }
        }
        5 => {
            if Type == 1 {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndS, rgeo, 1.0, &mut Rend, msgs,
                );
            } else {
                Rend = Rsh * DMDG / (Weffcj * nuEndD);
            }
        }
        6 => {
            if Type == 1 {
                Rend = Rsh * DMDG / Weffcj;
            } else {
                rds_end_iso(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        7 => {
            if Type == 1 {
                Rend = Rsh * DMDG / (Weffcj * nuEndS);
            } else {
                rds_end_sha(
                    Weffcj, Rsh, DMCG, DMCI, DMDG, nuEndD, rgeo, 0.0, &mut Rend, msgs,
                );
            }
        }
        8 => {
            Rend = Rsh * DMDG / Weffcj;
        }
        9 => {
            /* all wide contacts assumed for geo = 9 and 10 */
            if Type == 1 {
                Rend = 0.5 * Rsh * DMCG / Weffcj;
                if nf == 2.0 {
                    Rint = 0.0;
                } else {
                    Rint = Rsh * DMCG / (Weffcj * (nf - 2.0));
                }
            } else {
                Rend = 0.0;
                Rint = Rsh * DMCG / (Weffcj * nf);
            }
        }
        10 => {
            if Type == 1 {
                Rend = 0.0;
                Rint = Rsh * DMCG / (Weffcj * nf);
            } else {
                Rend = 0.5 * Rsh * DMCG / Weffcj;
                if nf == 2.0 {
                    Rint = 0.0;
                } else {
                    Rint = Rsh * DMCG / (Weffcj * (nf - 2.0));
                }
            }
        }
        _ => warn(msgs, format!("Warning: Specified GEO = {geo} not matched")),
    }

    if Rint <= 0.0 {
        *Rtot = Rend;
    } else if Rend <= 0.0 {
        *Rtot = Rint;
    } else {
        *Rtot = Rint * Rend / (Rint + Rend);
    }
    if *Rtot == 0.0 {
        warn(
            msgs,
            "Warning: Zero resistance returned from RdseffGeo".into(),
        );
    }
    0
}

/// `BSIM4RdsEndIso`.
pub fn rds_end_iso(
    Weffcj: f64,
    Rsh: f64,
    DMCG: f64,
    DMCI: f64,
    DMDG: f64,
    nuEnd: f64,
    rgeo: f64,
    Type: f64,
    Rend: &mut f64,
    msgs: &mut Vec<Msg>,
) -> i32 {
    let rgeo = ci(rgeo);
    if ci(Type) == 1 {
        match rgeo {
            1 | 2 | 5 => {
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * DMCG / (Weffcj * nuEnd);
                }
            }
            3 | 4 | 6 => {
                if (DMCG + DMCI) == 0.0 {
                    warn(msgs, "(DMCG + DMCI) can not be equal to zero".into());
                }
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * Weffcj / (3.0 * nuEnd * (DMCG + DMCI));
                }
            }
            _ => warn(
                msgs,
                format!("Warning: Specified RGEO = {rgeo} not matched"),
            ),
        }
    } else {
        match rgeo {
            1 | 3 | 7 => {
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * DMCG / (Weffcj * nuEnd);
                }
            }
            2 | 4 | 8 => {
                if (DMCG + DMCI) == 0.0 {
                    warn(msgs, "(DMCG + DMCI) can not be equal to zero".into());
                }
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * Weffcj / (3.0 * nuEnd * (DMCG + DMCI));
                }
            }
            _ => warn(
                msgs,
                format!("Warning: Specified RGEO = {rgeo} not matched"),
            ),
        }
    }
    0
}

/// `BSIM4RdsEndSha`.
pub fn rds_end_sha(
    Weffcj: f64,
    Rsh: f64,
    DMCG: f64,
    DMCI: f64,
    DMDG: f64,
    nuEnd: f64,
    rgeo: f64,
    Type: f64,
    Rend: &mut f64,
    msgs: &mut Vec<Msg>,
) -> i32 {
    let rgeo = ci(rgeo);
    if ci(Type) == 1 {
        match rgeo {
            1 | 2 | 5 => {
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * DMCG / (Weffcj * nuEnd);
                }
            }
            3 | 4 | 6 => {
                if DMCG == 0.0 {
                    warn(msgs, "DMCG can not be equal to zero".into());
                }
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * Weffcj / (6.0 * nuEnd * DMCG);
                }
            }
            _ => warn(
                msgs,
                format!("Warning: Specified RGEO = {rgeo} not matched"),
            ),
        }
    } else {
        match rgeo {
            1 | 3 | 7 => {
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * DMCG / (Weffcj * nuEnd);
                }
            }
            2 | 4 | 8 => {
                if DMCG == 0.0 {
                    warn(msgs, "DMCG can not be equal to zero".into());
                }
                if nuEnd == 0.0 {
                    *Rend = 0.0;
                } else {
                    *Rend = Rsh * Weffcj / (6.0 * nuEnd * DMCG);
                }
            }
            _ => warn(
                msgs,
                format!("Warning: Specified RGEO = {rgeo} not matched"),
            ),
        }
    }
    0
}
