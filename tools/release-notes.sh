#!/bin/sh
# What a release's page says. In a clone with its tags:
#
#   GH_REPO=owner/name tools/release-notes.sh v1.0.1
set -eu
tag=$1
site=https://github.com/$GH_REPO
file=$site/releases/download/$tag
before=$(git tag --list 'v*' --sort=version:refname | awk -v tag="$tag" '$0 == tag { print last } { last = $0 }')
if [ -n "$before" ]; then
  # The tag's own commit only says the version.
  changes=$(git log --no-merges --format="%s%x09([\`%h\`]($site/commit/%H))" "$before..$tag^" |
    awk -F'\t' '{ gsub(/[*_<`]/, "\\\\&", $1); print $1 " " $2 }')
  all="[All changes since $before]($site/compare/$before...$tag)"
else
  changes='The first release.'
  all="[All changes]($site/commits/$tag)"
fi

cat <<END
**Murci is a native code editor for Linux, macOS and Windows.**

## Install

| System | How |
|---|---|
| **Arch Linux** | [\`pacman\`]($site#arch-linux) |
| **Fedora, Red Hat 10** | [\`dnf\`]($site#fedora-and-red-hat) |
| **Ubuntu 22.04, Debian 12 and later** | [\`apt\`]($site#ubuntu-and-debian) |
| **Linux**, any other, x86-64 | [murci-linux-x86_64.tar.gz]($file/murci-linux-x86_64.tar.gz) |
| **Windows**, x86-64 | [murci-windows-x86_64.zip]($file/murci-windows-x86_64.zip) |
| **Mac** | [Homebrew]($site#homebrew), or [from source]($site#install-from-source) |

A download has no installer: unpack it in a folder you can write to and start \`murci\` in it. **To update**, unpack the new one over the old: your settings are kept.

- **Windows** warns that it does not know who made it, since the builds are not signed: choose *More info*, then *Run anyway*.
- **Linux** needs a system about as new as Ubuntu 22.04, and OpenGL.

## Changes

$(printf '%s\n' "$changes" | sed 's/^/- /')

$all · [What Murci does]($site#readme) · [Say what is wrong]($site/issues)

<sub>To check a download: \`sha256sum -c --ignore-missing SHA256SUMS\`, or \`gh attestation verify FILE --repo $GH_REPO\`.</sub>
END
