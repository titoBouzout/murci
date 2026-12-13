#!/bin/sh
# Builds Murci from source and installs it with `make install`: needs git, make, cargo and mold.
#   curl -fsSL https://raw.githubusercontent.com/titoBouzout/murci/master/install.sh | sh
# Arguments go to make, e.g. `| sh -s -- INSTALL_DIR=/somewhere/murci`.
set -eu
src=$(mktemp -d)
trap 'rm -rf "$src"' EXIT
git clone --depth 1 https://github.com/titoBouzout/murci.git "$src"
MURCI_SYNTAXES_OFFLINE=1 make -C "$src" install "$@"
