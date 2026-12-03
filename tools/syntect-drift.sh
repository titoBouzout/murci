#!/usr/bin/env bash
# Diffs vendor/syntect/src against the upstream clone's src, byte for byte.
# Usage: syntect-drift.sh <clone> [<ref>]: the working tree, or that commit.
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)/vendor/syntect/src"
clone="${1:?usage: $0 <upstream clone> [<ref>]}"
ref="${2:-}"
[ -d "$clone/.git" ] || { echo "not a git clone: $clone" >&2; exit 2; }

theirs="$clone/src"
if [ -n "$ref" ]; then
  scratch="$(mktemp -d)"
  trap 'rm -rf "$scratch"' EXIT
  git -C "$clone" archive "$ref" src | tar -x -C "$scratch"
  theirs="$scratch/src"
fi

if diff -ru "$here" "$theirs"; then
  echo "no drift: vendor/syntect/src is ${ref:-the working tree of the clone}"
fi
