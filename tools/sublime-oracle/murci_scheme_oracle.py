"""Ask Sublime Text what a colour scheme resolves to.

The color scheme documentation leaves the arithmetic open: what a `blend()`
percentage weighs, how a translucent foreground is drawn, how rules that match
one stack combine. Each `MurciScheme*.sublime-color-scheme` beside this is
applied to an unlisted panel and read back through `View.style()` and
`View.style_for_scope()`; the answers land in `/tmp/murci-oracle/schemes.json`
and are committed as `probes/scheme-answers.json` for `src/user/color_scheme.rs`.
"""

import json
import os

import sublime
import sublime_plugin

OUT = "/tmp/murci-oracle"
HERE = os.path.dirname(os.path.abspath(__file__))
PACKAGE = os.path.basename(HERE)


def schemes():
    return sorted(f for f in os.listdir(HERE) if f.startswith("MurciScheme") and f.endswith(".sublime-color-scheme"))


def scopes_of(path):
    """Every stack the scheme's `//probe:` lines ask about."""
    out = []
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if line.startswith("//probe:"):
                out.append(line[len("//probe:"):].strip())
    return out


def run():
    window = sublime.active_window()
    if window is None:
        sublime.set_timeout(run, 500)
        return
    pending = schemes()
    answers = {}

    def next_scheme():
        if not pending:
            os.makedirs(OUT, exist_ok=True)
            with open(os.path.join(OUT, "schemes.json"), "w", encoding="utf-8") as f:
                json.dump(answers, f, indent=1, sort_keys=True)
            window.destroy_output_panel("murci-scheme")
            return
        name = pending.pop(0)
        panel = window.create_output_panel("murci-scheme", unlisted=True)
        panel.settings().set("color_scheme", "Packages/{}/{}".format(PACKAGE, name))

        def read():
            stacks = scopes_of(os.path.join(HERE, name))
            answers[name] = {
                "globals": panel.style(),
                "scopes": {s: panel.style_for_scope(s) for s in stacks},
            }
            next_scheme()

        sublime.set_timeout(read, 1500)

    next_scheme()


class MurciSchemeOracleCommand(sublime_plugin.WindowCommand):
    def run(self):
        sublime.set_timeout(run, 0)


def plugin_loaded():
    sublime.set_timeout(run, 800)
