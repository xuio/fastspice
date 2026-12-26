#!/usr/bin/env bash
set -euo pipefail

case "$RUNNER_OS/$RUNNER_ARCH" in
  Linux/X64)
    target=x86_64-unknown-linux-musl
    digest=99d91fc557a64f645fe0c5997377a242c8c5b6d2943eac95a863f4175565066b ;;
  Linux/ARM64)
    target=aarch64-unknown-linux-musl
    digest=9d5cf08ee1c3938956ff323d2b402518da544addf4ae16f698623041fdaf4225 ;;
  macOS/ARM64)
    target=aarch64-apple-darwin
    digest=f3f720749f0bcc8ddac1e33e0ec00d8eceecdc05595bb4875aa77136b2859606 ;;
  *) echo "Expected Linux x64, Linux arm64 or macOS arm64" >&2; exit 2 ;;
esac
[[ "$FS_JOBS" =~ ^(max|auto|[1-9][0-9]*)$ ]] || { echo "Invalid jobs" >&2; exit 2; }
bin=$(mktemp -d "$RUNNER_TEMP/fastspice.XXXXXXXX")
cd "$bin"
archive="fastspice-1.0.4-$target.tar.gz"
curl --fail --silent --show-error --location --retry 3 -o "$archive" \
  "https://github.com/xuio/fastspice/releases/download/v1.0.4/$archive"
echo "$digest  $archive" | shasum -a 256 -c -
tar -xzf "$archive" --strip-components=1
./fastspice --version
echo "$bin" >> "$GITHUB_PATH"
cd "$GITHUB_WORKSPACE"
if [[ -n "$FS_INPUT" ]]; then
  path="$FS_INPUT"
  [[ "$path" == /* ]] || path="./$path"
  if [[ -d "$path" ]]; then
    shopt -s nullglob nocaseglob
    decks=("$path"/*.net "$path"/*.cir)
    (( ${#decks[@]} )) || { echo "No netlists in $path" >&2; exit 2; }
  elif [[ -f "$path" && "$path" =~ \.(net|cir|NET|CIR)$ ]]; then
    decks=("$path")
  else
    echo "Expected a netlist or directory: $path" >&2
    exit 2
  fi
  "$bin/fastspice" batch "${decks[@]}" --jobs "$FS_JOBS" --notices summary
fi
