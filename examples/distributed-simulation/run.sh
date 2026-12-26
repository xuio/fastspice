#!/usr/bin/env bash
# Exercise the distributed coordinator on this machine unless given a worker list.
set -eu
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$(dirname "$0")"/../batch-simulation/*.net "$work/"
cd "$work"
fastspice batch nominal.net slow.net --hosts "${1:-local?jobs=2}" --jobs-report jobs.jsonl
cat jobs.jsonl
test -s nominal.raw && test -s slow.raw
