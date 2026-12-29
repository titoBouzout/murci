#!/bin/sh
# What only a Mac's desktop can show: `make desktop-mac`.
#
#   run.sh /where/murci/is /where/Murci.app/is [part of a check's name]
#
# It takes the mouse, the keyboard, the clipboard and the settings of the
# system, so it is for GitHub's machines alone.
if [ -z "$GITHUB_ACTIONS" ]; then
	echo "Only for a runner: it takes the screen, the mouse and the keyboard. Nothing was run." >&2
	exit 2
fi
here=$(cd "$(dirname "$0")" && pwd)
built=$(mktemp -d)
swiftc -suppress-warnings -o "$built/hand" "$here/hand.swift" || exit 1
clang -w -fobjc-arc -undefined dynamic_lookup -framework Cocoa -o "$built/screen" "$here/screen.m" || exit 1
exec python3 "$here/checks.py" "$built/hand" "$@"
