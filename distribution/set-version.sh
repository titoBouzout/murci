#!/usr/bin/env bash
# Write a release's number where cargo reads it: distribution/set-version.sh VERSION
set -euo pipefail

cd "$(dirname "$0")/.."
sed -i "0,/^version = .*/s//version = \"$1\"/" Cargo.toml
sed -i "/^name = \"murci\"$/{n;s/.*/version = \"$1\"/}" Cargo.lock
