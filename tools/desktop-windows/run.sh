#!/usr/bin/env bash
# What only a Windows desktop can show, on another machine: `make desktop-windows`.
#
#   MURCI_WINDOWS_SSH='arguments of ssh' run.sh [part of a check's name]
#
# The machine is one kept for this: an administrator is logged into its desktop
# and into SSH, and it has Rust. Its mouse, keyboard and clipboard are taken.
if [ -z "$MURCI_WINDOWS_SSH" ]; then
	echo "MURCI_WINDOWS_SSH says how ssh reaches the Windows machine; the README has it. Nothing was run." >&2
	exit 2
fi
cd "$(dirname "$0")/../.." || exit 1

# Encoded, so that whichever shell is there has nothing of it to interpret.
# shellcheck disable=SC2086 # they are several arguments
there() {
	script=$(printf '$ProgressPreference = "SilentlyContinue"; %s' "$1" | iconv -t UTF-16LE | base64 -w0)
	ssh $MURCI_WINDOWS_SSH powershell -NoProfile -ExecutionPolicy Bypass -EncodedCommand "$script"
}

there 'Remove-Item -Recurse -Force C:\murci-sent -EA 0; New-Item -ItemType Directory C:\murci-sent | Out-Null' </dev/null || exit 1
git ls-files -z --cached --others --exclude-standard |
	while IFS= read -r -d '' file; do [ -e "$file" ] && printf '%s\0' "$file"; done |
	tar -c --null -T - | ssh $MURCI_WINDOWS_SSH tar -xf - -C C:/murci-sent || exit 1
there "& C:\\murci-sent\\tools\\desktop-windows\\there.ps1 -Only '$(printf %s "$1" | tr -cd '[:alnum:] -')'; exit \$LASTEXITCODE" </dev/null
