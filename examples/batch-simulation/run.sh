#!/usr/bin/env bash
# Keep the input tree clean, including when a run fails.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$(dirname "$0")"/*.net "$work/"
cd "$work"
fastspice batch nominal.net slow.net --jobs 2 --jobs-report jobs.jsonl --notices summary
if test -f jobs.jsonl; then cat jobs.jsonl; fi
# A successful run can still contain a failed measurement.
for deck in nominal slow; do
  iconv -f UTF-16LE -t UTF-8 "$deck.log" | grep '^vout: .*=[0-9]'
done
