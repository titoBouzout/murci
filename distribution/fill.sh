#!/usr/bin/env bash
# Copy recipes, with what they say between @ filled in for one version:
#   distribution/fill.sh VERSION BUILDS OUT RECIPE…
# BUILDS is the folder with the release's downloads, for their sums.
set -euo pipefail

version=$1 builds=$2 out=$3
shift 3
mkdir -p "$out"
sum() { sha256sum "$builds/$1" 2> /dev/null | cut -d' ' -f1; }
linux=$(sum murci-linux-x86_64.tar.gz || true)
windows=$(sum murci-windows-x86_64.zip || true)
for recipe in "$@"; do
  to=$out/$(basename "$recipe")
  sed -e "s/@VERSION@/$version/g" -e "s/@LINUX_SHA256@/${linux:-@&}/g" -e "s/@WINDOWS_SHA256@/${windows:-@&}/g" \
    -e "s/@COMMIT@/${GITHUB_SHA:-@&}/g" "$recipe" > "$to"
  if grep -n '@[A-Z0-9_]*@' "$to"; then
    echo "$recipe: nothing to fill that in with" >&2
    exit 1
  fi
done
