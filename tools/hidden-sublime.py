#!/usr/bin/env python3
"""Ask a hidden Sublime Text what definitions produce, the refused ones too.

    hidden-sublime.py CASES.json ANSWERS.json [SECONDS]

A definition Sublime refuses puts up a dialog. This runs a copy of Sublime on a
virtual KWin screen in a sandbox, with a home, settings and processes of its
own, no bus and no network, so the dialog is on no screen anybody sees and the Sublime
somebody has open is never asked. It runs under that person's own license, which
it needs; the copy is a temporary folder, deleted after.
There is no answer after SECONDS: a definition can make Sublime loop for ever.

CASES is `{id: {"files": {"X.sublime-syntax": text}, "syntax": "X.sublime-syntax",
"text": "...", "names": ["a.ext"]}}`. `{DIR}` in a file is the package path the case
is in. With `points`, only the characters at those offsets are answered for. `scores`
is `[[scopes, selector]]`, and takes no files. An answer is `{"loaded": bool, "columns": [scope at each character],
"names": {"a.ext": the syntax a file so called gets}, "scores": [number]}`.
"""

import json
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import time

INSTALLED = pathlib.Path(os.environ.get("SUBLIME", "/opt/sublime_text"))
# A dev build runs for its licensee only, and opens no window for anybody else.
LICENSE = pathlib.Path.home() / ".config/sublime-text/Local/License.sublime_license"

PLUGIN = '''
import json, os, shutil, sublime, sublime_plugin
HERE = os.path.dirname(os.path.abspath(__file__))
CASES = json.load(open(os.path.join(HERE, "cases.json")))
class ProbeFillCommand(sublime_plugin.TextCommand):
    def run(self, edit, text): self.view.insert(edit, 0, text)
def resource(key, name): return "Packages/%s/%s" % (key, name)
def start():
    # Invalid, not None, until Sublime has opened its first one.
    if not sublime.active_window().is_valid(): return sublime.set_timeout(start, 200)
    # Only now: a refused definition there at the start has its dialog up
    # before the first window, and the window waits for it.
    staged = "/mnt/probe/staged"
    for key in os.listdir(staged):
        shutil.move(os.path.join(staged, key), os.path.join(sublime.packages_path(), key))
    sublime.set_timeout(ask, WAIT)
def ask():
    window = sublime.active_window()
    views = {}
    for key, case in CASES.items():
        if "text" not in case: continue
        view = window.create_output_panel("probe_" + key, unlisted=True)
        view.assign_syntax(resource(key, case["syntax"]))
        view.run_command("probe_fill", {"text": case["text"]})
        views[key] = view
    sublime.set_timeout(lambda: answer(views), WAIT)
def answer(views):
    out = {}
    for key, case in CASES.items():
        one = out[key] = {}
        if key in views:
            view = views[key]
            one["loaded"] = all(sublime.syntax_from_path(resource(key, name)) is not None for name in case.get("files", {}) if name.endswith(".sublime-syntax"))
            one["read"] = view.size() == len(case["text"])
            one["columns"] = [view.scope_name(i).strip() for i in case.get("points", range(view.size()))]
        if "scores" in case: one["scores"] = [sublime.score_selector(scopes + " ", selector) for scopes, selector in case["scores"]]
        one["names"] = {n: (lambda s: s and s.name)(sublime.find_syntax_for_file(n, "")) for n in case.get("names", [])}
    part = os.path.join(HERE, "answers.part")
    json.dump({"version": sublime.version(), "answers": out}, open(part, "w"))
    os.rename(part, os.path.join(HERE, "answers.json"))
def plugin_loaded(): sublime.set_timeout(start, 200)
'''


# Closes each dialog there is, as its corner would: Sublime waits for that one
# before it goes on. Sent to the windows of the hidden screen and no other.
CLOSER = """
import ctypes as c, time
x = c.CDLL("libX11.so.6")
window, pointer = c.c_ulong, c.c_void_p
x.XOpenDisplay.restype = pointer
x.XDefaultRootWindow.restype = x.XInternAtom.restype = window
x.XInternAtom.argtypes = [pointer, c.c_char_p, c.c_int]
x.XQueryTree.argtypes = [pointer, window] + [pointer] * 4
x.XGetWindowProperty.argtypes = [pointer, window, window, c.c_long, c.c_long, c.c_int, window] + [pointer] * 5
x.XSendEvent.argtypes = [pointer, window, c.c_int, c.c_long, pointer]
x.XDefaultRootWindow.argtypes = x.XFlush.argtypes = x.XFree.argtypes = [pointer]
class Message(c.Structure):
    _fields_ = [("type", c.c_int), ("serial", c.c_ulong), ("sent", c.c_int), ("display", pointer),
                ("window", window), ("kind", window), ("format", c.c_int), ("data", c.c_long * 5), ("pad", c.c_long * 24)]
HANDLER = c.CFUNCTYPE(c.c_int, pointer, pointer)
ignore = HANDLER(lambda *_: 0)  # a window that went meanwhile
x.XSetErrorHandler(ignore)
display = None
while not display:
    display = x.XOpenDisplay(None)
    time.sleep(0.1)
protocols, delete, kind, dialog = (x.XInternAtom(display, name, 0) for name in (
    b"WM_PROTOCOLS", b"WM_DELETE_WINDOW", b"_NET_WM_WINDOW_TYPE", b"_NET_WM_WINDOW_TYPE_DIALOG"))
def is_dialog(each):
    form, bits, items, after, found = window(), c.c_int(), window(), window(), c.POINTER(window)()
    x.XGetWindowProperty(display, each, kind, 0, 1, 0, 0, c.byref(form), c.byref(bits), c.byref(items), c.byref(after), c.byref(found))
    is_one = bool(found) and items.value == 1 and found[0] == dialog
    if found: x.XFree(found)
    return is_one
while True:
    root, parent, children, count = window(), window(), c.POINTER(window)(), c.c_uint()
    x.XQueryTree(display, x.XDefaultRootWindow(display), c.byref(root), c.byref(parent), c.byref(children), c.byref(count))
    for each in children[:count.value]:
        if is_dialog(each):
            told = Message(33, 0, 1, display, each, protocols, 32, (c.c_long * 5)(delete, 0))
            x.XSendEvent(display, each, 0, 0, c.byref(told))
    if children: x.XFree(children)
    x.XFlush(display)
    time.sleep(0.02)
"""


def ask(cases, limit=60):
    root = pathlib.Path(tempfile.mkdtemp(prefix="hidden-sublime-"))
    session = None
    try:
        app = root / "app"
        shutil.copytree(INSTALLED, app)
        ours = app / "Data" / "Packages" / "zz-probe"
        for key, case in cases.items():
            for name, text in case.get("files", {}).items():
                path = root / "staged" / key / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text.replace("{DIR}", f"Packages/{key}"))
        ours.mkdir(parents=True)
        (root / "staged").mkdir(exist_ok=True)
        (ours / "cases.json").write_text(json.dumps(cases))
        wait = 2500 + 8 * len(cases)
        (ours / "probe.py").write_text(PLUGIN.replace("WAIT", str(wait)))
        if LICENSE.exists():
            (app / "Data" / "Local").mkdir()
            shutil.copy(LICENSE, app / "Data" / "Local")
        for name in ("home", "run", "tmp"):
            (root / name).mkdir(mode=0o700)
        # Sublime goes to the background, and the screen lasts as long as this.
        (root / "closer.py").write_text(CLOSER)
        child = "python3 /mnt/probe/closer.py & /mnt/probe/app/sublime_text /mnt/probe/tmp/empty.txt; exec sleep infinity"
        (root / "child.sh").write_text(child)
        # Everything but its own folder is read-only, and `/tmp`, the runtime
        # folder, the network and the processes are its own: an X server that
        # shared `/tmp` took the socket of the screen somebody was sitting at.
        # With its parent goes all of it.
        command = ["bwrap", "--die-with-parent", "--unshare-pid", "--unshare-net", "--unshare-ipc"]
        command += ["--ro-bind", "/", "/", "--dev-bind", "/dev", "/dev", "--proc", "/proc"]
        command += ["--tmpfs", "/tmp", "--perms", "1777", "--dir", "/tmp/.X11-unix", "--tmpfs", "/run/user"]
        command += ["--tmpfs", "/mnt", "--bind", str(root), "/mnt/probe"]
        command += ["--clearenv"]
        for name, value in {
            "PATH": "/usr/bin:/bin",
            "HOME": "/mnt/probe/home",
            "XDG_RUNTIME_DIR": "/mnt/probe/run",
            "LANG": "C.UTF-8",
            "GTK_USE_PORTAL": "0",
            "GDK_BACKEND": "x11",
            # A bus of its own is a program SELinux keeps from starting here, with an alert each time.
            "DBUS_SESSION_BUS_ADDRESS": "disabled:",
            "NO_AT_BRIDGE": "1",
        }.items():
            command += ["--setenv", name, value]
        command += ["kwin_wayland", "--virtual", "--xwayland"]
        command += ["--no-lockscreen", "--no-global-shortcuts"]
        command += ["--exit-with-session", "sh /mnt/probe/child.sh"]
        log = open(root / "log", "w")
        session = subprocess.Popen(command, stdout=log, stderr=log)
        answers = ours / "answers.json"
        end = time.monotonic() + limit
        while not answers.exists():
            if session.poll() is not None or time.monotonic() > end:
                raise SystemExit("no answer from Sublime:\n" + (root / "log").read_text()[-2000:])
            time.sleep(0.2)
        told = json.loads(answers.read_text())
        unread = [key for key, one in told["answers"].items() if one.get("read") is False]
        if unread:
            raise SystemExit(f"{len(unread)} texts never reached Sublime, {unread[0]} first")
        return told
    finally:
        if session is not None:
            session.kill()
            session.wait()
        shutil.rmtree(root, ignore_errors=True)


if __name__ == "__main__":
    asked = json.loads(pathlib.Path(sys.argv[1]).read_text())
    told = ask(asked, *map(float, sys.argv[3:4]))
    pathlib.Path(sys.argv[2]).write_text(json.dumps(told, indent=1))
    loaded = sum(1 for a in told["answers"].values() if a.get("loaded"))
    print(f"Sublime Text {told['version']}: {len(asked)} cases, {loaded} loaded")
