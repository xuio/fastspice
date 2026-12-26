#!/usr/bin/env bash
set -euo pipefail

[[ "$FS_JOBS" =~ ^(max|auto|[1-9][0-9]*)$ ]] || { echo "Invalid jobs" >&2; exit 2; }
bin=$(mktemp -d "$RUNNER_TEMP/fastspice.XXXXXXXX")
FASTSPICE_BIN_DIR="$bin" sh "$GITHUB_ACTION_PATH/.github/packaging/install.sh"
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
