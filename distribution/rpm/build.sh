#!/usr/bin/env bash
# Make the package out of a release's Linux build, for `sign.sh` to sign:
#   distribution/rpm/build.sh VERSION murci-linux-x86_64.tar.gz OUT
set -euo pipefail

build=$(realpath "$2")
here=$(dirname "$(realpath "$0")")
mkdir -p "$3"
out=$(realpath "$3")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
rpmbuild -bb --quiet --target x86_64 \
  --define "version $1" --define "_topdir $work" --define "_sourcedir $(dirname "$build")" \
  --define "_rpmdir $out" --define '_build_name_fmt %%{NAME}-%%{VERSION}-%%{RELEASE}.%%{ARCH}.rpm' \
  --define '_buildhost murci' "$here/murci.spec"
