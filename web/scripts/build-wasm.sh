#!/usr/bin/env bash
# Builds the fastspice CLI for wasm32-wasip1 and copies it into the npm package
# (web/packages/fastspice/wasm/fastspice.wasm), plus a relaxed-SIMD build
# (fastspice-relaxed.wasm): its fma is f64x2.relaxed_madd (same bits as the software fma where the
# host fuses it; the engine checks that at its start and ends with exit code 7 elsewhere).
# The package loads it where the same check holds, the plain one elsewhere.
# FS_WASM_RELAXED=0 skips the relaxed build.
# Third, the threads build (fastspice-threads.wasm): wasm32-wasip1-threads with relaxed
# SIMD, so the engine's own MT-1 threads (FASTSPICE_MT_THREADS) run as Workers on a shared
# memory (4 GiB maximum, as the other builds); the package loads it only where the page is
# cross-origin isolated and threads + relaxed SIMD validate. FS_WASM_THREADS=0 skips it
# (also skipped with FS_WASM_RELAXED=0). Needs rustup target add wasm32-wasip1-threads.
# All modules then go through binaryen's `wasm-opt -O3` (~22 % smaller, output
# bit-identical, speed same or slightly better); FS_WASM_OPT=0 skips it.
#
# Needs: binaryen's wasm-opt (unless FS_WASM_OPT=0; WASM_OPT names another binary), rustup target add wasm32-wasip1 (stock toolchain; no C compiler: the TLS of the batch
# transport, whose `ring` needed a WebAssembly clang, is not in the wasm build).
# CARGO (default: cargo) may wrap the build, e.g. CARGO="nice cargo".
set -euo pipefail
WEB="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ROOT="$(cd "$WEB/.." && pwd)"
# No debug info in the shipped module (it is ~4x larger with it); same code otherwise.
export CARGO_PROFILE_RELEASE_DEBUG="${CARGO_PROFILE_RELEASE_DEBUG:-0}"
export CARGO_PROFILE_RELEASE_STRIP="${CARGO_PROFILE_RELEASE_STRIP:-debuginfo}"
# Smaller and not slower (V8 on M4, relaxed build, all outputs identical): fat LTO
# in one codegen unit, and the crates that run once per deck (front end, command line, ...) compiled
# for size: 10.5 -> 8.9 MB, brotli 2.76 -> 2.44 MB, time 0.983, first run 72 -> 65 ms.
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-fat}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-1}"
FOR_SIZE=()
for c in fs-front fs-cli fs-va fs-ir fs-analysis fs-spec; do
  FOR_SIZE+=(--config "profile.release.package.$c.opt-level=\"s\"")
done
# Keep local build paths out of the module (panic locations), as release.sh does for the CLI
# archives. Later prefixes win, so the specific ones come after $HOME.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/home --remap-path-prefix=${RUSTUP_HOME:-$HOME/.rustup}=/rustup --remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=/cargo --remap-path-prefix=$ROOT=/fastspice"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
WASM_OPT="${WASM_OPT:-wasm-opt}"
if [[ "${FS_WASM_OPT:-1}" != 0 ]] && ! command -v "$WASM_OPT" > /dev/null; then
  echo "build-wasm.sh: $WASM_OPT (binaryen) not found: install binaryen or set FS_WASM_OPT=0" >&2
  exit 2
fi
# wasm-opt -O3 in place; the features (e.g. relaxed SIMD) come from the module's
# target_features section
optimize() {
  [[ "${FS_WASM_OPT:-1}" != 0 ]] || return 0
  "$WASM_OPT" -O3 "$1" -o "$1.opt"
  mv "$1.opt" "$1"
}
# The engine's function table, for the kernels it generates at run time (crates/fs-jit/src/wasm.rs);
# not in the plain build, which has no fused multiply-add to generate.
TABLE="-C link-arg=--export-table -C link-arg=--growable-table"
${CARGO:-cargo} build --release "${FOR_SIZE[@]}" -p fs-cli --target wasm32-wasip1 --manifest-path "$ROOT/Cargo.toml"
OUT="$WEB/packages/fastspice/wasm"
mkdir -p "$OUT"
cp "$TARGET_DIR/wasm32-wasip1/release/fastspice.wasm" "$OUT/fastspice.wasm"
optimize "$OUT/fastspice.wasm"
ls -l "$OUT/fastspice.wasm"
if [[ "${FS_WASM_RELAXED:-1}" != 0 ]]; then
  # own target dir: other RUSTFLAGS would rebuild the plain one's every time
  RUSTFLAGS="-C target-feature=+simd128,+relaxed-simd $TABLE $RUSTFLAGS" CARGO_TARGET_DIR="$TARGET_DIR/wasm-relaxed" \
    ${CARGO:-cargo} build --release "${FOR_SIZE[@]}" -p fs-cli --target wasm32-wasip1 --manifest-path "$ROOT/Cargo.toml"
  cp "$TARGET_DIR/wasm-relaxed/wasm32-wasip1/release/fastspice.wasm" "$OUT/fastspice-relaxed.wasm"
  optimize "$OUT/fastspice-relaxed.wasm"
  ls -l "$OUT/fastspice-relaxed.wasm"
else
  rm -f "${OUT:?}/fastspice-relaxed.wasm"
fi
if [[ "${FS_WASM_RELAXED:-1}" != 0 && "${FS_WASM_THREADS:-1}" != 0 ]]; then
  # own target dir (other target and RUSTFLAGS); the target's default maximum memory is 1 GiB
  RUSTFLAGS="-C target-feature=+simd128,+relaxed-simd $TABLE -C link-arg=--max-memory=4294967296 $RUSTFLAGS" \
    CARGO_TARGET_DIR="$TARGET_DIR/wasm-threads" \
    ${CARGO:-cargo} build --release "${FOR_SIZE[@]}" -p fs-cli --target wasm32-wasip1-threads --manifest-path "$ROOT/Cargo.toml"
  cp "$TARGET_DIR/wasm-threads/wasm32-wasip1-threads/release/fastspice.wasm" "$OUT/fastspice-threads.wasm"
  optimize "$OUT/fastspice-threads.wasm"
  ls -l "$OUT/fastspice-threads.wasm"
else
  rm -f "${OUT:?}/fastspice-threads.wasm"
fi
