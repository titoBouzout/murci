#!/usr/bin/env bash
# Sign files with the key in $PACMAN_KEY, as pacman asks for it:
#   PACMAN_KEY="$(cat secret.asc)" distribution/pacman/sign.sh FILE…
# Each gets a FILE.sig, checked against the key users are given.
set -euo pipefail

public=$(dirname "$(realpath "$0")")/murci.asc
if [ -z "${PACMAN_KEY:-}" ]; then
  echo "PACMAN_KEY is empty: distribution/README.md says how it is set" >&2
  exit 1
fi

own=$(mktemp -d) theirs=$(mktemp -d)
trap 'gpgconf --homedir "$own" --kill all; rm -rf "$own" "$theirs"' EXIT
gpg --homedir "$own" --batch --quiet --import <<< "$PACMAN_KEY"
gpg --homedir "$theirs" --batch --quiet --import "$public"
for file in "$@"; do
  gpg --homedir "$own" --batch --yes --detach-sign --output "$file.sig" "$file"
  gpg --homedir "$theirs" --batch --quiet --trust-model always --verify "$file.sig" "$file"
done
