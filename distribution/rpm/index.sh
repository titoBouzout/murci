#!/usr/bin/env bash
# Make the repository's index of the signed packages in a folder:
#   distribution/rpm/index.sh FOLDER URL OUT
# The packages stay where URL says, and OUT holds only what names them.
set -euo pipefail

mkdir -p "$3"
createrepo_c --quiet --baseurl "$2" --outputdir "$3" "$1"
