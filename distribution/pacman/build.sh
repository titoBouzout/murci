#!/usr/bin/env bash
# Make the package and the repository's index out of a release's Linux build:
#   distribution/pacman/build.sh VERSION murci-linux-x86_64.tar.gz OUT
# Runs on Arch Linux, as root in a container or as anybody. Signs nothing.
set -euo pipefail

version=$1 build=$(realpath "$2")
here=$(dirname "$(realpath "$0")")
mkdir -p "$3"
out=$(realpath "$3")

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp "$build" "$work/murci-$version.tar.gz"
sum=$(sha256sum "$build" | cut -d' ' -f1)
sed -e "s/@VERSION@/$version/" -e "s/@SHA256@/$sum/" "$here/PKGBUILD" > "$work/PKGBUILD"

# makepkg refuses to run as root. What it needs is not installed to make this,
# which only copies files.
as=()
if [ "$(id -u)" = 0 ]; then
  chown -R nobody "$work"
  as=(runuser -u nobody --)
fi
(cd "$work" && "${as[@]}" env HOME="$work" PACKAGER='titoBouzout <titoBouzout@users.noreply.github.com>' PKGDEST="$work" PKGEXT=.pkg.tar.zst makepkg --nodeps)

cp "$work"/*.pkg.tar.zst "$work/PKGBUILD" "$out/"
cd "$out"
repo-add --quiet murci.db.tar.gz murci-"$version"-*.pkg.tar.zst
# Links, which a release cannot hold.
for index in murci.db murci.files; do
  rm "$index"
  mv "$index.tar.gz" "$index"
done
