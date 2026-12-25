#!/bin/sh
# What the nightly's page says, for the commit it was built from.
#
#   GH_REPO=owner/name tools/nightly-notes.sh <sha>
#
# Its files keep their names from one build to the next, so the links hold.
set -eu
sha=$1
short=$(printf %.7s "$sha")
site=https://github.com/$GH_REPO
file=$site/releases/download/nightly
built=$(date -u '+%-d %B %Y, %H:%M UTC')
# Alone, so that a list that could not be had stops the page being written.
changes=$(gh api "repos/$GH_REPO/commits?sha=$sha&per_page=20" --jq \
  '.[] | "- \(.commit.message | split("\n")[0] | gsub("(?<c>[*_<`])"; "\\\(.c)")) ([`\(.sha[0:7])`](\(.html_url)))"')

cat <<END
**Murci is a native code editor for Linux, macOS and Windows.** This is its newest build, made from the latest code whenever the tests pass on Linux and Windows. **Mac builds are paused**: the files for it are from an older build.

## Download

| System | File |
|---|---|
| **Linux**, x86-64 | [murci-linux-x86_64.tar.gz]($file/murci-linux-x86_64.tar.gz) |
| **Windows**, x86-64 | [murci-windows-x86_64.zip]($file/murci-windows-x86_64.zip) |
| **Mac**, Apple chip, older build | [murci-macos-aarch64.tar.gz]($file/murci-macos-aarch64.tar.gz) |
| **Mac**, Intel, older build | [murci-macos-x86_64.tar.gz]($file/murci-macos-x86_64.tar.gz) |

Unpack it in a folder you can write to and start \`murci\` in it. There is no installer. **To update**, unpack the new one over the old: your settings are kept.

## The first time you start it

- **Windows** warns that it does not know who made it, since the builds are not signed: choose *More info*, then *Run anyway*.
- **macOS** does too. In the folder you unpacked it in, run \`xattr -dr com.apple.quarantine murci\`.
- **Linux** needs a system about as new as Ubuntu 22.04, and OpenGL.

## How tested it is

Murci is used on Linux every day. On Windows the automatic tests pass, and on macOS they are not being run for now; hardly anybody has used it on either yet. Nobody has tried this particular build by hand, so if something is wrong, please [say so]($site/issues).

## Latest changes

$changes

[All changes]($site/commits/$sha) · [What Murci does]($site#readme)

<sub>Built $built from [\`$short\`]($site/commit/$sha). To check a download: \`sha256sum -c --ignore-missing SHA256SUMS\`, which leaves out the Mac files.</sub>
END
