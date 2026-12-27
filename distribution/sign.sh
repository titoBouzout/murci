#!/usr/bin/env bash
# Sign files with the key in $PACKAGES_KEY, each as what reads it asks:
#   PACKAGES_KEY="$(cat secret.asc)" distribution/sign.sh FILE…
# An .rpm holds its own signature, an .xml gets an .asc beside it, apt's `Release`
# an `InRelease` and a `Release.gpg`, and anything else a .sig. Each is checked against the key users are given.
set -euo pipefail

public=$(dirname "$(realpath "$0")")/murci.asc
if [ -z "${PACKAGES_KEY:-}" ]; then
  echo "PACKAGES_KEY is empty: distribution/README.md says how it is set" >&2
  exit 1
fi

own=$(mktemp -d) theirs=$(mktemp -d)
trap 'gpgconf --homedir "$own" --kill all; rm -rf "$own" "$theirs"' EXIT
gpg --homedir "$own" --batch --quiet --import <<< "$PACKAGES_KEY"
gpg --homedir "$theirs" --batch --quiet --import "$public"
name=$(gpg --homedir "$own" --batch --with-colons --list-secret-keys | awk -F: '/^fpr/ { print $10; exit }')

beside() {
  gpg --homedir "$own" --batch --yes "${@:3}" --detach-sign --output "$2" "$1"
  gpg --homedir "$theirs" --batch --quiet --trust-model always --verify "$2" "$1"
}
for file in "$@"; do
  case "$file" in
    *.rpm)
      # Where Ubuntu's rpm looks for gpg by itself, there is none.
      rpmsign --define "__gpg $(command -v gpg)" --define "_gpg_path $own" --define "_gpg_name $name" --addsign "$file"
      rpmkeys --dbpath "$theirs/rpm" --import "$public"
      # What is not signed passes too: it says `digests OK` and no more.
      rpmkeys --dbpath "$theirs/rpm" --checksig "$file" | tee /dev/stderr | grep -q 'digests signatures OK$'
      ;;
    *.xml) beside "$file" "$file.asc" --armor ;;
    */Release)
      beside "$file" "$file.gpg" --armor
      gpg --homedir "$own" --batch --yes --clear-sign --output "$(dirname "$file")/InRelease" "$file"
      ;;
    *) beside "$file" "$file.sig" ;;
  esac
done
