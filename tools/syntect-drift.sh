#!/usr/bin/env bash
# Compares vendor/syntect/src with the upstream clone's src, comments-blind, and
# prints the code that differs. Usage: syntect-drift.sh <clone> [<ref>]
# Without a ref the clone's working tree is read; with one, that commit.
set -euo pipefail

here="$(cd "$(dirname "$0")/.." && pwd)/vendor/syntect/src"
clone="${1:?usage: $0 <upstream clone> [<ref>]}"
ref="${2:-}"
[ -d "$clone/.git" ] || { echo "not a git clone: $clone" >&2; exit 2; }

code() { grep -vE '^[[:space:]]*(//|///|//!)' || true; }

theirs_list() {
  if [ -n "$ref" ]; then
    git -C "$clone" ls-tree -r --name-only "$ref" -- src | sed -n 's|^src/\(.*\.rs\)$|\1|p'
  else
    (cd "$clone/src" && find . -name '*.rs' | sed 's|^\./||')
  fi
}

theirs() {
  if [ -n "$ref" ]; then git -C "$clone" show "$ref:src/$1"; else cat "$clone/src/$1"; fi
}

ours_list() { (cd "$here" && find . -name '*.rs' | sed 's|^\./||'); }

drift=0
while IFS= read -r f; do
  in_ours=0; in_theirs=0
  [ -f "$here/$f" ] && in_ours=1
  theirs_list | grep -qxF -- "$f" && in_theirs=1
  if [ "$in_ours" = 0 ] || [ "$in_theirs" = 0 ]; then
    echo "ONE SIDE ONLY: $f"; drift=1; continue
  fi
  if ! out="$(diff <(code < "$here/$f") <(theirs "$f" | code))"; then
    echo "DIFFERS: $f  (< vendor/syntect, > ${ref:-clone working tree})"
    printf '%s\n' "$out" | sed 's/^/    /'
    drift=1
  fi
done < <({ ours_list; theirs_list; } | sort -u)

[ "$drift" = 0 ] && echo "no drift: the same code on both sides"
exit 0
