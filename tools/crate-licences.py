#!/usr/bin/env python3
"""Gather the licence texts of every crate of Cargo.lock into one file, each
text once with the crates it came with: `make licences`."""

import json
import pathlib
import re
import subprocess
import sys

NAMES = re.compile(r"(un)?licen[sc]e|copying|copyright|notice|ofl|ufl", re.I)
# Where a crate keeps the terms of what it carries, beside its own.
WITHIN = ["", "fonts", "LICENSES"]
# Texts that are in a crate's repository and not in the crate, by its name there.
UPSTREAM = pathlib.Path(__file__).parent.parent / "assets/licences/upstream"


def upstream_of(crate):
    name = (crate["repository"] or "").rstrip("/").split("/")[-1]
    path = UPSTREAM / f"{name}.txt"
    return [path.read_text().strip()] if name and path.is_file() else []


def texts_of(folder):
    for within in WITHIN:
        for path in sorted((folder / within).glob("*")):
            is_text = path.is_file() and path.suffix.lower() in ("", ".txt", ".md") or path.is_file() and "-" in path.suffix
            if is_text and (NAMES.match(path.name) or within == "fonts"):
                yield path.read_text(errors="replace").replace("\r\n", "\n").strip()


def main(out):
    metadata = json.loads(subprocess.check_output(["cargo", "metadata", "--format-version", "1", "--all-features", "--locked"]))
    ours = set(metadata["workspace_members"])
    crates = sorted((c for c in metadata["packages"] if c["id"] not in ours), key=lambda c: (c["name"], c["version"]))
    groups, without = {}, []
    for crate in crates:
        name = f"{crate['name']} {crate['version']}"
        found = False
        for text in list(texts_of(pathlib.Path(crate["manifest_path"]).parent)) or upstream_of(crate):
            found = True
            group = groups.setdefault(" ".join(text.split()), (text, []))[1]
            if name not in group:
                group.append(name)
        if not found:
            without.append((name, crate))
    # A text that names nobody is the same for whoever declares it.
    apache = max((g for g in groups.values() if g[0].startswith("Apache License") and "APPENDIX" in g[0]), key=lambda g: len(g[1]))
    for name, crate in without:
        declared = crate["license"] or sys.exit(f"{name} says nothing of its licence")
        if "Apache-2.0" in declared:
            apache[1].append(name)
        else:
            said = f"Declared {declared} by {', '.join(crate['authors'])}, with no text here or in {crate['repository']}"
            print(f"{name}: {said}")
            groups[said] = (said, [name])
    parts = [f"### {', '.join(sorted(names))}\n\n```text\n{text}\n```\n" for text, names in sorted(groups.values(), key=lambda g: sorted(g[1]))]
    pathlib.Path(out).write_text("\n".join(parts))
    print(f"{len(crates)} crates, {len(parts)} texts, {len(without)} by what they declare")


main(sys.argv[1])
