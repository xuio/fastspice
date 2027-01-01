#!/usr/bin/env bash
# Puts the compiled engine of the release (the WebAssembly modules of the npm package) where the
# build of the package and of the playground expects it, instead of build-wasm.sh. The published
# playground is built this way, so it runs the same bytes as the npm package.
#
#   release-engine.sh             downloads the package of the GitHub release
#   release-engine.sh FILE.tgz    takes a copy that is there already
#
# A file that is missing or has another digest stops the build: there is no other source.
set -euo pipefail
version=1.3.0
digest=f98a6bb66b127be5dd216c6b58bb9b91562caaf1047281e25700bff4a5189f35
web="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
tgz="${1:-$tmp/fastspice.tgz}"
[ $# -gt 0 ] || curl -fsSL --retry 3 -o "$tgz" \
  "https://github.com/xuio/fastspice/releases/download/v$version/fastspice-$version.tgz"
have="$( (sha256sum "$tgz" 2>/dev/null || shasum -a 256 "$tgz") | cut -d' ' -f1)"
[ "$have" = "$digest" ] || { echo "release-engine.sh: $tgz has the digest $have, not $digest" >&2; exit 1; }
modules=(fastspice.wasm fastspice-relaxed.wasm fastspice-threads.wasm)
tar -xzf "$tgz" -C "$tmp" "${modules[@]/#/package/dist/}"
mkdir -p "$web/packages/fastspice/wasm"
for m in "${modules[@]}"; do mv "$tmp/package/dist/$m" "$web/packages/fastspice/wasm/$m"; done
echo "engine of fastspice $version: ${modules[*]}"
