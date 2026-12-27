#!/bin/sh
# Builds Murci from this copy of its source and installs it with `make install`,
# once what that needs is there. Arguments go to make: `./install.sh INSTALL_DIR=/somewhere`.
set -eu
cd "$(dirname "$0")"

missing=
# A Mac without Apple's tools has programs of these names, which only offer them.
if [ "$(uname -s)" = Darwin ] && ! xcode-select -p >/dev/null 2>&1; then
    missing=" make cc"
fi
for tool in make cargo cc; do
    command -v "$tool" >/dev/null || missing="$missing $tool"
done
# The linker `.cargo/config.toml` names for this one platform.
case "$(uname -sm)" in
    "Linux x86_64") command -v mold >/dev/null || missing="$missing mold" ;;
esac
if [ -n "$missing" ]; then
    echo "Not found:$missing. README.md says how to get them, under \"What it needs\"." >&2
    exit 1
fi

exec make install "$@"
