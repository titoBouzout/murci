#!/usr/bin/env bash
# Make a repository of the packages in a folder, for `sign.sh` to sign its
# `Release`:
#   distribution/apt/index.sh FOLDER OUT
set -euo pipefail

mkdir -p "$2/pool" "$2/dists/stable/main/binary-amd64"
cp "$1"/*.deb "$2/pool/"
cd "$2"
index=dists/stable/main/binary-amd64/Packages
apt-ftparchive packages pool > "$index"
gzip -9nk "$index"
release=$(apt-ftparchive -o APT::FTPArchive::Release::Origin=Murci -o APT::FTPArchive::Release::Label=Murci \
  -o APT::FTPArchive::Release::Suite=stable -o APT::FTPArchive::Release::Codename=stable \
  -o APT::FTPArchive::Release::Architectures=amd64 -o APT::FTPArchive::Release::Components=main release dists/stable)
echo "$release" > dists/stable/Release
