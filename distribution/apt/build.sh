#!/usr/bin/env bash
# Make the package out of a release's Linux build:
#   distribution/apt/build.sh VERSION murci-linux-x86_64.tar.gz OUT
set -euo pipefail

here=$(dirname "$(realpath "$0")")
mkdir -p "$3"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
tar -xzf "$2" -C "$work"
from=$work/murci to=$work/package
install -Dm755 "$from/murci" "$to/usr/bin/murci"
install -Dm644 "$from/murci.desktop" "$to/usr/share/applications/murci.desktop"
install -Dm644 "$from/murci.svg" "$to/usr/share/icons/hicolor/scalable/apps/murci.svg"
install -Dm644 -t "$to/usr/share/doc/murci" "$from/README.md" "$from/COPYING" "$from/LICENSE.md" "$from/THIRD-PARTY.md"
install -Dm644 "$from/LICENSE.md" "$to/usr/share/doc/murci/copyright"
"$here/../fill.sh" "$1" "$(dirname "$2")" "$to/DEBIAN" "$here/control"
echo "Installed-Size: $(du -sk --exclude=DEBIAN "$to" | cut -f1)" >> "$to/DEBIAN/control"
chmod 755 "$to" "$to/DEBIAN"
# In what every Debian that is new enough can read.
dpkg-deb --root-owner-group -Zxz --build "$to" "$3/murci_$1_amd64.deb"
