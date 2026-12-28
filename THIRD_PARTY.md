# Third-party code

Code under other licenses inside this repository, with its notices. MIT-0 covers only our own code.

| path | origin | license | notes |
|---|---|---|---|
| `crates/fs-spec/src/limit.rs` (`fetlim`, `limvds`) | Berkeley SPICE3f5 `devsup.c` (DEVfetlim, DEVlimvds) | modified BSD (UC Berkeley, notice in the file) | |
| `crates/fs-dev/src/mos1/mod.rs`, `crates/fs-dev/src/mos1/kernel.rs` | Berkeley SPICE3 / ngspice `mos1load.c`, `mos1temp.c`, `mos1set.c`, `mos1conv.c` (T. L. Quarles 1985, ngspice team) | modified BSD (UC Berkeley, notice in the file) | changed where LTspice behaves differently |
| `crates/fs-dev/src/vdmos/mod.rs` | ngspice VDMOS (src/spicelib/devices/vdmos: channel equations incl. mtriode/ksubthres softplus, Cgd(vgd) capacitance function) | ngspice Modified BSD | notice in the file header; changed where LTspice behaves differently |
| `crates/fs-dev/src/bjt/mod.rs` | Berkeley SPICE3 / ngspice `bjtload.c`, `bjttemp.c`, `bjtsetup.c`, `bjtconv.c` (T. L. Quarles 1985, ngspice team) | modified BSD (UC Berkeley, notice in the file) | changed where LTspice behaves differently |
| `crates/fs-dev/src/jfet/mod.rs` | Berkeley SPICE3 / ngspice `jfetload.c`, `jfettemp.c`, `jfetset.c` (T. L. Quarles 1985, Sydney University modification, ngspice team) | modified BSD (UC Berkeley, notice in the file) | changed where LTspice behaves differently |
| `crates/fs-dev/src/mos23/mod.rs` | Berkeley SPICE3 / ngspice `mos2load.c`, `mos2temp.c`, `mos2set.c`, `mos3load.c`, `mos3temp.c`, `mos3set.c` (T. L. Quarles 1985, ngspice team) | modified BSD (UC Berkeley, notice in the file) | changed where LTspice behaves differently |
| `crates/fs-dev/src/bsim3/` (`core.rs`, `params.rs`, `mod.rs`) | UC Berkeley BSIM3v3.2.4 model code (`b3ld.c`, `b3temp.c`, `b3set.c`, `b3check.c`; J. H. Huang, M.-C. Jeng, M. Chan, W. Liu, X. Xi) and the capMod-3 `VgDP` term of BSIM3v3.3.0, as distributed with ngspice | BSIM3 terms of use (UC Berkeley; notice reproduced in `bsim3/mod.rs`): free redistribution, no charge for the UC code itself, acknowledgment of the UC Berkeley BSIM Research Group in the product documentation, US export rules, copyright notices kept | changed where LTspice behaves differently |
| `crates/fs-dev/src/bsim4/` (all files, terms in `bsim4/NOTICE.txt`) | UC Berkeley BSIM4.6.1 model code (BSIM461.zip: `b4set.c`, `b4temp.c`, `b4ld.c`, `b4acld.c`, `b4check.c`, `b4geo.c`, `b4cvtest.c`, `b4.c`/`b4mpar.c`/`b4par.c` parameter tables, `bsim4def.h`; W. Liu, X. Xi, M. Dunga, W. Yang, A. Niknejad, C. Hu) | BSIM4 terms of use (`B4TERMS_OF_USE`, UC Berkeley, notice reproduced in every file): free redistribution, no charge for the UC code itself, acknowledgment of the UC Berkeley BSIM Research Group in the product documentation, US export rules, copyright notices kept | changed where LTspice behaves differently |

Device equations transcribed from ngspice/SPICE3 sources keep the ngspice modified-BSD notice in the file header and are listed here.

**Acknowledgment (BSIM3 terms of use, item 2):** the BSIM3 MOSFET model in fastspice is based on BSIM3 developed by the UC Berkeley BSIM Research Group.

**Acknowledgment (BSIM4 terms of use, item 2):** the BSIM4 MOSFET model in fastspice is based on BSIM4 developed by the UC Berkeley BSIM Research Group.

## Linked dependencies (crates.io, not vendored)

Libraries our crates link, by license (fs-jit is linked into the `fastspice` binary through fs-core).
Pinned in `Cargo.lock`; the build fetches them by checksum. None of their code is copied into
this repository.

| crates | used by | license |
|---|---|---|
| cranelift-codegen, -codegen-meta, -codegen-shared, -frontend, -jit, -module, -native, -entity, -bforest, -bitset, -control, -isle, -srcgen, -assembler-x64, -assembler-x64-meta (0.132); regalloc2; target-lexicon; wasmtime-internal-core, wasmtime-internal-jit-icache-coherence | fs-jit (T2 code generator) | Apache-2.0 WITH LLVM-exception |
| allocator-api2, anyhow, arbitrary, bitflags, bumpalo, cfg-if, equivalent, fnv, gimli, hashbrown, heck, indexmap, libc, log, memmap2, rustc-hash, smallvec, stable_deref_trait, windows-* (Windows only) | fs-jit (Cranelift dependencies) | MIT OR Apache-2.0 |
| mach2 | fs-jit (Cranelift, macOS) | BSD-2-Clause OR MIT OR Apache-2.0 |
| libm, region | fs-jit (Cranelift dependencies) | MIT |
| foldhash | fs-jit (Cranelift dependency) | Zlib |
| serde, serde_core, serde_json, itoa | fs-ir (JSON), also reached by fs-jit through fs-ir; fs-cli (run journal of a study) | MIT OR Apache-2.0 |
| memchr | fs-ir (serde_json dependency) | Unlicense OR MIT |
| zmij | fs-ir (serde_json dependency) | MIT |
| rustls 0.23.43 | fs-cli (TLS of `worker --listen` and `tcp://` hosts) | Apache-2.0 OR ISC OR MIT |
| ring 0.17.14 | fs-cli (rustls crypto provider) | Apache-2.0 AND ISC |
| rustls-webpki 0.103.15 | fs-cli (rustls certificate checks) | ISC |
| untrusted 0.9.0 | fs-cli (ring, rustls-webpki dependency) | ISC |
| subtle 2.6.1 | fs-cli (rustls dependency) | BSD-3-Clause |
| wasi 0.11.1+wasi-snapshot-preview1 | fs-cli (getrandom dependency, WASI targets only) | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT |
| pem 3.0.6 | fs-cli (rcgen dependency) | MIT |
| rustls-pki-types 1.15.1, rcgen 0.13.2, yasna 0.5.2, base64 0.22.1, time 0.3.55, time-core 0.1.9, deranged 0.5.8, num-conv 0.2.2, powerfmt 0.2.0, zeroize 1.9.0, getrandom 0.2.17 | fs-cli (TLS types; rcgen makes the self-signed identity behind `fastspice id`) | MIT OR Apache-2.0 |
| toml 1.2.3, toml_parser 1.1.7, toml_datetime 1.1.3, serde_spanned 1.1.3 | fs-cli (reads the study file `NAME.toml`; not in the wasm build) | MIT OR Apache-2.0 |
| winnow 1.0.5 | fs-cli (toml dependency) | MIT |
| cc 1.4.4, shlex 2.0.1, find-msvc-tools 0.1.11 | fs-cli (ring build script; run at build time, not linked) | MIT OR Apache-2.0 |
| pyo3, pyo3-ffi, pyo3-macros, pyo3-macros-backend (0.29.3) | fs-py (Python binding; in the Python wheels only) | MIT OR Apache-2.0 |
| once_cell 1.21.4 | fs-cli and fs-py (rustls and pyo3 dependency) | MIT OR Apache-2.0 |
| portable-atomic 1.15.0 | fs-py (pyo3 dependency) | Apache-2.0 OR MIT |
| pyo3-build-config 0.29.3 | fs-py (build script; run at build time, not linked) | MIT OR Apache-2.0 |
| serde_derive, proc-macro2, quote, syn, unicode-ident (unicode-ident: (MIT OR Apache-2.0) AND Unicode-3.0) | fs-ir (serde derive; proc macros, run at build time, not linked) | MIT OR Apache-2.0 |

Apache-2.0 requires that redistributions of binaries carry the license text and NOTICE files of
these crates (the LLVM exception waives this for object code produced by the compiler, i.e. the
code Cranelift generates at run time, not for Cranelift itself). Binary distributions must ship
the license texts; the list above is the inventory for that.

## Web (playground and npm package)

npm packages of `web/` (versions locked in `web/package-lock.json`; not vendored, not committed).

| package | used by | licence |
|---|---|---|
| @bjorn3/browser_wasi_shim 0.4.2 | npm package `fastspice` (WASI for the engine in the Web Worker; shipped in bundles) | MIT OR Apache-2.0 |
| uplot 1.6.32 | playground (waveform plot; shipped in the playground bundle) | MIT |
| @codemirror/state 6.7.6, @codemirror/view 6.43.15, @codemirror/language 6.13.1, @codemirror/autocomplete 6.20.4, @codemirror/commands 6.11.1, @codemirror/lint 6.9.7, @codemirror/streamparser 6.0.0, @lezer/common 1.5.4, @lezer/highlight 1.2.5, @lezer/lr 1.4.11, @marijn/find-cluster-break 1.0.4, crelt 1.0.7, style-mod 4.1.4, w3c-keyname 2.2.8 | playground (netlist editor, CodeMirror 6; shipped in the playground bundle) | MIT |
| typescript 7.0.2 (+ its per-platform binary packages) | build only (type check, declarations) | Apache-2.0 |
| vite 8.3.5, rolldown 1.2.15 (+ per-platform bindings), @rolldown/pluginutils 1.0.1, @oxc-project/types 0.155.0, postcss 8.5.31, nanoid 3.3.20, fdir 6.5.0, picomatch 4.0.7, tinyglobby 0.2.17, fsevents 2.3.3 | build only (playground bundler) | MIT |
| picocolors 1.1.1 | build only (vite) | ISC |
| source-map-js 1.2.2 | build only (vite) | BSD-3-Clause |
| detect-libc 2.1.2 | build only (vite) | Apache-2.0 |
| lightningcss 1.33.0 (+ per-platform binaries) | build only (vite's CSS tool; not in any output) | MPL-2.0 |

The playground's model library (`web/playground/src/models/library.ts`) holds no third-party
models: its `.model` cards are read from fastspice's own decks (`tests/decks/`,
`web/playground/examples/`, MIT-0), not from vendor or LTspice libraries.

Only browser_wasi_shim, uPlot and the CodeMirror packages end up in shipped JavaScript; their licence texts must travel
with the bundles (the playground build writes them to `dist/THIRD_PARTY_LICENSES.txt`).
