"""The reference audit's files to install: all of them with `--all`, otherwise
all but the definitions every case using them records ST as refusing — not
listing it at all (`loaded: false`) or listing it and colouring nothing
(`coloured: false`), which is the one that comes with a dialog."""

import json
import os
import sys


def main(args):
    everything = "--all" in args
    folder = [a for a in args if a != "--all"][0]
    with open(os.path.join(folder, "answers.json")) as f:
        answers = json.load(f)
    with open(os.path.join(folder, "cases.json")) as f:
        cases = json.load(f)
    if isinstance(answers, dict) and "result" in answers:
        answers = answers["result"]
    refused_by = {}
    for case in cases if isinstance(cases, list) else cases.get("cases", []):
        answer = answers.get(case["key"], {})
        refused = answer.get("loaded") is False or answer.get("coloured") is False
        for name in case.get("files", []):
            refused_by[name] = refused_by.get(name, True) and refused
    for entry in sorted(os.listdir(folder)):
        stem = entry.rsplit(".", 1)[0]
        if everything or not (entry.endswith(".sublime-syntax") and refused_by.get(stem)):
            print(os.path.join(folder, entry))


main(sys.argv[1:])
