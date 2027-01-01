"""What Murci and a Mac's desktop do together. Run on that desktop, by `run.sh`.

Each check starts with a Murci and a project of its own, and is told by what is
in the folders, on the clipboard and in the windows; never by a picture.
"""
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import time
import traceback
import unicodedata
from pathlib import Path

HAND, MURCI, APP = sys.argv[1:4]
ONLY = sys.argv[4] if len(sys.argv) > 4 else ""
# Short, for the socket Murcis meet through; and by the name the disk has for it.
PLACE = Path("/private/tmp/murci-desktop")
PROJECT, DROP, USER, RUN = PLACE / "project", PLACE / "drop", PLACE / "user", PLACE / "run"
ODD = "a, b ünï中.txt"
# The folder of a project and what is in it, folders first, as the sidebar lists them.
ROWS = ["project", "inside", ODD, "three.txt", "two.txt"]
WIDTH, HEIGHT, LEFT, TOP = 700, 560, 0, 60
# Longer than the session keeps, so that quitting has to ask.
TOO_LONG = 5 * 1024 * 1024

CHECKS = {}
# The name of the one that runs.
checking = ""


def check(name):
    def named(run):
        CHECKS[name] = run
        return run

    return named


# ---- telling


def until(ask, what, seconds=12):
    end = time.monotonic() + seconds
    while True:
        answer = ask()
        if answer:
            return answer
        if time.monotonic() > end:
            # As it is now: the check puts things away on its way out.
            picture()
            raise AssertionError(f"waited {seconds} s for {what() if callable(what) else what}")
        time.sleep(0.15)


def same(now, meant, what):
    assert now == meant, f"{what}: {now!r}, and not {meant!r}"


def hand(*steps):
    done = subprocess.run([HAND, *map(str, steps)], capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, f"hand {steps}: {done.stderr.strip()}"
    return json.loads(done.stdout) if done.stdout.strip() else None


def script(*lines, args=(), seconds=30):
    words = [word for line in lines for word in ("-e", line)]
    done = subprocess.run(["osascript", *words, *map(str, args)], capture_output=True, text=True, timeout=seconds)
    assert done.returncode == 0, f"osascript {lines}: {done.stderr.strip()}"
    return done.stdout.rstrip("\n")


def clipboard():
    return subprocess.run(["pbpaste"], capture_output=True, text=True, env={**os.environ, "LC_CTYPE": "UTF-8"}).stdout


def clear_clipboard(text="before"):
    subprocess.run(["pbcopy"], input=text, text=True, check=True, env={**os.environ, "LC_CTYPE": "UTF-8"})


def holds(folder, names):
    meant = sorted(names)
    until(lambda: sorted(os.listdir(folder)) == meant, lambda: f"{meant} in {folder}, which has {sorted(os.listdir(folder))}")


# ---- Murci


class Murci:
    """One that is running: the program itself, or the application by its pid."""

    def __init__(self, pid, child=None):
        self.pid, self.child = pid, child

    def is_running(self):
        if self.child:
            return self.child.poll() is None
        return subprocess.run(["kill", "-0", str(self.pid)], capture_output=True).returncode == 0

    def windows(self):
        """Those a person would call one, the frontmost first."""
        return [one for one in hand("windows") if one["pid"] == self.pid and one["layer"] == 0 and one["name"]]

    def window(self, title=""):
        return next((one for one in self.windows() if one["name"].startswith(title)), None)

    def titled(self, title, seconds=12):
        return until(lambda: self.window(title + " "), lambda: f"a window of '{title}', and there is {[one['name'] for one in self.windows()]}", seconds)

    def named(self):
        return hand("named", self.pid)

    def says(self, start):
        return any(said.startswith(start) for one in self.named() for said in one["says"])

    def said(self, start, seconds=12):
        until(lambda: self.says(start), lambda: f"'{start}' on the window, which says {self.words()}", seconds)

    def words(self):
        return [said[:200] for one in self.named() for said in one["says"]]


murci = None


def start(root=PROJECT, tabs=("two.txt", "three.txt"), settings=None, editor=None, lsp=None, geometry=None, app=False, env=None, session=None, files=()):
    stop()
    shutil.rmtree(USER, ignore_errors=True)
    for folder in ("session", "theme", "shortcuts", "settings"):
        (USER / folder).mkdir(parents=True)
    # Tall rows and even tabs, for where they are to follow from these alone.
    write(USER / "theme/theme.json", {"row_height": 30, "tab_min_width": 120, "tab_max_width": 120})
    write(USER / "shortcuts/keymap-tree.json", [
        {"keys": "f6", "command": "os_open"},
        {"keys": "f7", "command": "git_status"},
        {"keys": "f8", "command": "reveal"},
        {"keys": "f9", "command": "run_tool", "args": {"name": "Mark"}},
        {"keys": "f10", "command": "compare_with"},
        {"keys": "f4", "command": "git_move"},
    ])
    write(USER / "settings/settings.json", settings or {})
    write(USER / "settings/editor.json", editor or {})
    write(USER / "settings/lsp.json", lsp or {})
    if session is None:
        session = {
            "tree_roots": [str(root)],
            "open": [[str(root), str(root)]],
            "active": 0,
            "tabs": [{"path": str(Path(root) / tab)} for tab in tabs],
            "geometry": geometry or {"x": LEFT, "y": TOP, "w": WIDTH, "h": HEIGHT, "maximized": False},
        }
    write(USER / "session/session.json", session)
    launch(tabs[0], app, env, files)


def write(path, what):
    path.write_text(what if isinstance(what, str) else json.dumps(what, ensure_ascii=False), encoding="utf8")


def ours(more=None):
    return {"MURCI_USER_DIR": str(USER), "MURCI_IPC_DIR": str(RUN), **(more or {})}


def launch(title, app=False, env=None, files=()):
    global murci
    if app:
        open_app(files, env, new=True)
        murci = Murci(until(lambda: apps(), "the application to run", 40)[0])
    else:
        child = subprocess.Popen([MURCI, *map(str, files)], cwd=PLACE, env={**os.environ, **ours(env)}, stdin=subprocess.DEVNULL)
        murci = Murci(child.pid, child)
    window = murci.titled(title, 60) if title else until(murci.window, "a window", 60)
    to_front()
    return window


def open_app(files=(), env=None, new=False):
    said = [word for name, value in ours(env).items() for word in ("--env", f"{name}={value}")]
    done = subprocess.run(["open", *(["-n"] if new else []), "-a", APP, *said, *map(str, files)], capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, f"open: {done.stderr.strip()}"


def apps():
    found = subprocess.run(["pgrep", "-f", f"^{re.escape(APP)}/Contents/MacOS/murci"], capture_output=True, text=True).stdout
    return [int(pid) for pid in found.split()]


def hdiutil(*args):
    """A disk made or put in. The system looks into a new one by itself, and says nowhere when it is done."""
    def done():
        said = subprocess.run(["hdiutil", *args], capture_output=True, text=True, timeout=120)
        assert said.returncode == 0 or "Resource busy" in said.stderr, f"hdiutil {args}: {said.stderr.strip()}"
        return said.returncode == 0

    until(done, f"the system to let go of a disk, for hdiutil {args[0]}", 60)


def in_front():
    return script('tell application "System Events" to get unix id of first process whose frontmost is true')


def who_is_in_front():
    """For a check that failed: its name too, for a number says nothing once the machine is gone."""
    pid = in_front()
    return f"{pid} ({subprocess.run(['ps', '-o', 'comm=', '-p', pid], capture_output=True, text=True).stdout.strip()})"


def in_order():
    """Whose windows are on the screen, the frontmost first."""
    return [f"{one['owner']}: {one['name']}" for one in hand("windows") if one["layer"] == 0 and one["shown"]]


def in_turn():
    """The programs as the system goes back to them: the one in front, and who is next when it ends."""
    said = subprocess.run(["lsappinfo", "visibleProcessList"], capture_output=True, text=True).stdout
    return re.findall(r'"([^"]*)"', said)


def to_front():
    process = f"(first process whose unix id is {murci.pid})"

    def stays():
        script(f'tell application "System Events" to set frontmost of {process} to true')
        # Its window has the keyboard a moment after, and a click before that only brings it
        # forward. And Finder may come before it on its own, with a disk that is new to it.
        time.sleep(1.2)
        return in_front() == str(murci.pid)

    until(stays, "Murci to be in front, and stay there", 20)


def stop():
    global murci
    pids = apps() + ([murci.pid] if murci and murci.is_running() else [])
    for pid in pids:
        subprocess.run(["kill", "-9", str(pid)], capture_output=True)
    if murci and murci.child:
        murci.child.wait()
    until(lambda: not apps(), "the application to end")
    murci = None


def still():
    """Where the window is, once the system has done moving it: it says so to nobody."""
    seen = []

    def stands():
        seen.append((murci.windows()[0]["box"], system_buttons()))
        return len(seen) > 6 and all(one == seen[-1] for one in seen[-6:])

    until(stands, lambda: f"the window to stand still, last at {seen[-3:]}", 20)
    return seen[-1][0]


def ended(seconds=12):
    until(lambda: not murci.is_running(), lambda: f"Murci to end, which says {murci.words()}", seconds)


# Where things are in the window, in the theme's points, from its corner.
def spot(x, y):
    left, top, *_ = murci.windows()[0]["box"]
    return f"to:{left + x},{top + y}"


def text():
    return spot(200, 400)


def row(name, rows=None):
    return spot(murci.windows()[0]["box"][2] - 160, 49 + 33 * (rows or ROWS).index(name))


# What the window's own buttons take of the bar.
BUTTONS = 78
# Where the bar has nothing on it.
BLANK = 330 + BUTTONS


def tab(n):
    return spot(BUTTONS + 60 + 120 * n, 15)


def bar():
    return spot(BLANK, 15)


def middle(box):
    return f"to:{box[0] + box[2] / 2},{box[1] + box[3] / 2}"


def click(where):
    hand("mouse", where, "click")
    time.sleep(0.2)


def pick(name, rows=None):
    click(row(name, rows))


def press(*steps):
    hand("keys", *steps)
    time.sleep(0.2)


def button(caption):
    """A button of ours by what is on it: egui tells whoever reads the screen."""
    def there():
        found = [one for one in murci.named() if caption in one["says"] and one["box"][2] > 0]
        # A dialog may be titled as one of its buttons is.
        return max(found, key=lambda one: one["role"] == "AXButton", default=None)

    return until(there, lambda: f"a button that says '{caption}', where there is {murci.words()}")


def answer(caption):
    box = button(caption)["box"]
    time.sleep(0.3)
    click(middle(button(caption)["box"] or box))


def saved(meant, name="two.txt"):
    file = PROJECT / name
    press("cmd+s")
    until(lambda: file.read_text(encoding="utf8") == meant, lambda: f"{meant!r} in {name}, which has {file.read_text(encoding='utf8')[:300]!r}")


def struck(mark, where=None):
    """The line of two.txt a click at one place lands on, by what is typed there."""
    file = PROJECT / "two.txt"
    click(where or text())
    press("home", f"text:{mark}", "cmd+s")
    until(lambda: mark in file.read_text(encoding="utf8"), f"{mark} to be saved")
    return next(n for n, line in enumerate(file.read_text(encoding="utf8").splitlines()) if mark in line)


# ---- Finder


def finder(folder):
    """Finder on a folder of ours, beside Murci."""
    script(
        "on run argv",
        'tell application "Finder"',
        "activate",
        "close every window",
        "open (POSIX file (item 1 of argv) as alias)",
        "delay 1",
        "set current view of front window to icon view",
        "set toolbar visible of front window to false",
        f"set bounds of front window to {{{WIDTH + 20}, {TOP}, 1015, 560}}",
        "end tell",
        "end run",
        args=[folder],
    )
    time.sleep(0.5)


def finder_pick(path):
    script("on run argv", 'tell application "Finder"', "activate", "select (POSIX file (item 1 of argv) as alias)", "end tell", "end run", args=[path])
    time.sleep(0.5)


def finder_picked():
    lines = ['set said to ""', 'tell application "Finder"', "repeat with one in (get selection)", "set said to said & POSIX path of (one as alias) & linefeed", "end repeat", "end tell", "said"]
    return sorted(script(*lines).splitlines())


def finder_item(name):
    """Where Finder draws one."""
    pid = int(subprocess.run(["pgrep", "-x", "Finder"], capture_output=True, text=True).stdout.split()[0])

    def there():
        found = [one["box"] for one in hand("named", pid) if name in one["says"] and one["role"] in ("AXImage", "AXTextField", "AXStaticText", "AXIcon")]
        return next((box for box in found if box[0] >= WIDTH and box[2] > 0), None)

    return until(there, f"{name} in Finder's window")


# ---- the checks


# A language server that does nothing but write down what it is asked.
SERVER = """
import json, sys
while line := sys.stdin.buffer.readline():
    if not line.lower().startswith(b"content-length:"):
        continue
    long = int(line.split(b":")[1])
    while sys.stdin.buffer.readline().strip():
        pass
    asked = json.loads(sys.stdin.buffer.read(long))
    if "method" in asked:
        only = asked.get("params", {}).get("context", {}).get("only", []) if isinstance(asked.get("params"), dict) else []
        with open(sys.argv[1], "a") as heard:
            print(asked["method"], *only, file=heard)
        if "id" in asked:
            can = {"capabilities": {"textDocumentSync": 1, "completionProvider": {}, "codeActionProvider": {"codeActionKinds": ["source.organizeImports"]}}}
            said = json.dumps({"jsonrpc": "2.0", "id": asked["id"], "result": can if asked["method"] == "initialize" else None}).encode()
            sys.stdout.buffer.write(b"Content-Length: %d\\r\\n\\r\\n" % len(said) + said)
            sys.stdout.buffer.flush()
"""


# Before any check that takes another layout: the system has several from then on,
# and Ctrl+Space goes from one to the next.
@check("the chords that ask a language server do")
def chords_of_servers():
    server, heard = PLACE / "server.py", PLACE / "heard.txt"
    write(server, SERVER)
    write(heard, "")
    write(PROJECT / "one.py", "import os\n")
    start(tabs=("one.py",), lsp={"use": {"python": ["heard"]}, "servers": {"heard": {"command": sys.executable, "args": [str(server), str(heard)]}}})

    def is_asked(what):
        until(lambda: what in heard.read_text().splitlines(), lambda: f"the server to be asked {what}, which heard {heard.read_text().splitlines()}", 30)

    is_asked("textDocument/didOpen")
    click(text())
    for chord, what in [("ctrl+space", "textDocument/completion"), ("ctrl+alt+o", "textDocument/codeAction source.organizeImports")]:
        same(what in heard.read_text().splitlines(), False, f"whether {what} was asked before {chord}")
        press(chord)
        is_asked(what)


@check("text is typed and saved, and a key held down repeats")
def typed():
    # As on a new Mac, where holding a key offers accents unless a program says no.
    subprocess.run(["defaults", "delete", "-g", "ApplePressAndHoldEnabled"], capture_output=True)
    start()
    click(text())
    press("text:héllo", "keep:e*8", "wait:300")
    press("cmd+s")
    # The system drops repeats a program is not in time for.
    until(lambda: re.fullmatch("hélloe{3,8}\n", (PROJECT / "two.txt").read_text(encoding="utf8")), lambda: f"the text, and there is {(PROJECT / 'two.txt').read_text(encoding='utf8')!r}")
    written = (PROJECT / "two.txt").read_text(encoding="utf8").strip()
    press("cmd+z", "cmd+shift+z", "cmd+a", "cmd+c")
    until(lambda: clipboard().rstrip("\n") == written, lambda: f"the text on the clipboard, which has {clipboard()!r}")
    clear_clipboard("of another")
    press("cmd+a", "cmd+v")
    saved("of another\n")


CLOSED = {"[": "]", "{": "}"}


@check("Option writes what each layout has there")
def layouts():
    before = hand("layout")
    file = PROJECT / "two.txt"
    click(text())
    left = right = ""

    def after(*keys):
        """What is in the file once that was pressed, which changes it."""
        was = file.read_text(encoding="utf8")
        press(*keys, "cmd+s")
        until(lambda: file.read_text(encoding="utf8") != was, f"{keys} to change {was!r}")
        return file.read_text(encoding="utf8")

    def accent(key):
        """A key that waits for a letter, and the accent of it on the window."""
        was = set(murci.words())
        press(key)
        until(lambda: any(len(word) <= 2 for word in set(murci.words()) - was), f"the accent of {key}")

    try:
        # The first key of each writes something else in the layout before it.
        for layout, first, mark, keys, says in [
            ("Spanish-ISO", "alt+2", "@", ["alt+3"], "#"),
            ("US", "alt+2", "™", [("alt+e", "e"), ("alt+n", "n")], "éñ"),
            ("German", "alt+l", "@", ["alt+5", "alt+8"], "[{"),
            ("French", "q", "a", [("[", "e"), "alt+5"], "ê{"),
        ]:
            hand("layout", f"com.apple.keylayout.{layout}")
            # The system has it at once, and Murci when it is told.
            for _ in range(20):
                if after(first) == f"{left}{mark}{right}\n":
                    break
                after("backspace")
                time.sleep(0.3)
            else:
                raise AssertionError(f"Murci never wrote with {layout}")
            for key in keys:
                if isinstance(key, tuple):
                    accent(key[0])
                press(key[-1] if isinstance(key, tuple) else key)
            left += mark + says
            # A bracket is closed as it is typed.
            right = "".join(CLOSED.get(one, "") for one in reversed(says)) + right
            saved(f"{left}{right}\n")
    finally:
        hand("layout", before)


@check("Korean and Japanese are composed, and none of it is lost on the way")
def composed():
    before = hand("layout")
    korean, japanese = "com.apple.inputmethod.Korean.2SetKorean", "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"
    word = ["d", "k", "s", "s", "u", "d"]
    typed = [part for key in "nihongo" for part in (key, "wait:150")]
    layout = ["layout"]

    def composing(what):
        """What would overtake the keys waits until they have been answered."""
        return lambda: murci.said(what)

    try:
        for what, method, steps, says in [
            ("from the first letter on", korean, [*word, "space", *word, "space", "cmd+s"], "안녕 안녕\n"),
            ("saved in the middle", korean, [*word, "cmd+s"], "안녕\n"),
            ("another layout in the middle", korean, [*word, composing("녕"), layout, "x", "cmd+s"], "안녕x\n"),
            ("a click in the middle", korean, ["d", "k", "s", composing("안"), "click", "d", "k", "s", "cmd+s"], "안안\n"),
            ("another program in the middle", korean, [*word, composing("녕"), "away", "cmd+s"], "안녕\n"),
            # As the last letter lands: Space would take the next one, which it learns.
            ("converted", japanese, [*typed, composing("日本語"), "enter", "cmd+s"], "日本語\n"),
            ("covered in the middle", japanese, [*typed[:6], composing("にh"), "cover", *typed[6:], composing("日本語"), "enter", "cmd+s"], "日本語\n"),
            ("another layout, converting", japanese, [*typed, composing("日本語"), layout, "x", "cmd+s"], "日本語x\n"),
        ]:
            write(PROJECT / "two.txt", "")
            start()
            click(text())
            hand("layout", method)
            # A method takes hold of a program as that one comes to the front.
            script('tell application "Finder" to activate')
            time.sleep(1)
            to_front()
            time.sleep(1)
            for step in steps:
                if callable(step):
                    step()
                elif step is layout:
                    hand("layout", before)
                    time.sleep(0.5)
                elif step == "click":
                    click(text())
                elif step == "cover":
                    # Nothing of the window shows, and no ui runs, though it has the keyboard.
                    hand("cover", *murci.windows()[0]["box"], 1500)
                elif step == "away":
                    script('tell application "Finder" to activate')
                    time.sleep(1)
                    to_front()
                else:
                    hand("keys", step)
            until(lambda: (PROJECT / "two.txt").read_text(encoding="utf8") == says, lambda: f"{what}: {says!r}, and there is {(PROJECT / 'two.txt').read_text(encoding='utf8')!r}")
            hand("layout", before)
    finally:
        hand("layout", before)


def with_method(name):
    """The input method, once it has taken hold of Murci: as that one comes to the front."""
    hand("layout", name)
    script('tell application "Finder" to activate')
    time.sleep(1)
    to_front()
    time.sleep(1)


@check("Japanese is found, and Chinese is picked from its list with Tab")
def methods():
    before = hand("layout")
    file = PROJECT / "two.txt"
    try:
        write(file, "a 日本語 b 日本語 c\n")
        start()
        click(text())
        press("cmd+f")
        with_method("com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese")
        press(*[part for key in "nihongo" for part in (key, "wait:150")], "wait:1500", "enter", "wait:300")
        hand("layout", before)
        time.sleep(0.5)
        press("enter", "wait:300", "escape", "wait:300", "x", "cmd+s")
        until(lambda: file.read_text(encoding="utf8").count("日本語") == 1 and "x" in file.read_text(encoding="utf8"), lambda: f"what was found to be typed over, and there is {file.read_text(encoding='utf8')!r}")
        write(file, "")
        start()
        click(text())
        with_method("com.apple.inputmethod.SCIM.ITABC")
        # Tab goes over its list, the first Space takes a letter and the next one the rest.
        press(*[part for key in "nihao" for part in (key, "wait:150")], "wait:1000", "tab", "wait:500", "space", "wait:500", "space", "wait:500")
        hand("layout", before)
        time.sleep(0.5)
        press("cmd+s")
        until(lambda: re.fullmatch("[\u4e00-\u9fff]+\n", file.read_text(encoding="utf8")), lambda: f"Chinese and no tab, and there is {file.read_text(encoding='utf8')!r}")
    finally:
        hand("layout", before)


@check("a terminal that waits for a file gets the keyboard back")
def waited():
    global murci
    stop()
    shutil.rmtree(USER / "session")
    over, ready, go = PLACE / "over.txt", PLACE / "ready.txt", PLACE / "go.command"
    for old in (over, ready):
        old.unlink(missing_ok=True)
    said = " ".join(f"{name}={shlex.quote(value)}" for name, value in ours().items())
    write(go, f"#!/bin/sh\nuntil [ -e {ready} ]; do sleep 0.1; done\n{said} {shlex.quote(MURCI)} --wait {shlex.quote(str(PROJECT / 'two.txt'))}\necho over > {over}\nread rest\n")
    go.chmod(0o755)

    def shell():
        return subprocess.run(["pgrep", "-x", "Terminal"], capture_output=True, text=True).stdout.split()

    try:
        subprocess.run(["open", "-a", "Terminal", str(go)], check=True, timeout=60)
        # Whoever types that has it in front, and the system goes back to who was: another
        # may still be on its way there, and the terminal stays once none is.
        seen = []

        def stays():
            seen.append(in_front() in shell())
            return len(seen) > 8 and all(seen[-8:])

        until(stays, lambda: f"the terminal, {shell()}, to stay in front, where {who_is_in_front()} is", 40)
        ready.touch()
        one = until(lambda: next((one for one in hand("windows") if one["name"].startswith("two.txt ") and one["owner"] != "Terminal"), None), "a window of the file", 60)
        murci = Murci(one["pid"])
        until(lambda: in_front() == str(murci.pid), lambda: f"Murci, {murci.pid}, to be in front, where {who_is_in_front()} is")
        time.sleep(1)
        same(over.exists(), False, "whether the wait is over")
        behind, turn = in_order(), in_turn()
        press("cmd+w")
        until(over.exists, "the wait to be over")
        until(lambda: in_front() in shell(), lambda: f"the terminal, {shell()}, to be in front, where {who_is_in_front()} is; the windows were {behind} and are {in_order()}, and the programs {turn} and {in_turn()}")
    finally:
        subprocess.run(["killall", "-9", "Terminal"], capture_output=True)


@check("Ctrl+click opens the menu, on a row and in the text")
def right_click():
    clear_clipboard()
    hand("mouse", row("three.txt"), "hold:ctrl", "click", "free:ctrl")
    answer("Copy Name")
    until(lambda: clipboard() == "three.txt", lambda: f"the name on the clipboard, which has {clipboard()!r}")
    # What was held is not left so: this one is an ordinary click again.
    click(tab(1))
    murci.titled("three.txt")
    hand("mouse", text(), "hold:ctrl", "click", "free:ctrl")
    button("Paste")
    press("escape")
    hand("mouse", row("two.txt"), "right")
    button("Copy Name")


@check("Cmd+click takes one more row, and Reveal shows them all in Finder")
def reveal():
    pick(ODD)
    hand("mouse", row("three.txt"), "hold:cmd", "click", "free:cmd")
    press("f8")
    meant = sorted(str(PROJECT / name) for name in (ODD, "three.txt"))
    until(lambda: finder_picked() == meant, lambda: f"{meant} selected in Finder, which has {finder_picked()}", 20)


@check("a file is opened with its application, and one that has none says so")
def opened():
    strange = "z.murci-no-such-kind"
    (PROJECT / strange).write_bytes(b"\x00\x9f\x92\x96")
    rows = [*ROWS, strange]
    # A row says nothing to whoever reads the screen: it is there from the start.
    start()
    before = {one["id"] for one in hand("windows")}
    pick(ODD)
    press("f6")

    def there():
        return next((one for one in hand("windows") if one["id"] not in before and one["pid"] != murci.pid and one["layer"] == 0 and one["name"].startswith("a, b")), None)

    other = until(there, "another program's window of the file", 40)
    subprocess.run(["kill", "-9", str(other["pid"])])
    to_front()
    pick(strange, rows)
    press("f6")
    murci.said("error: open: ", 20)
    (PROJECT / strange).unlink()


@check("a terminal is opened on a folder, and one that is not there says so")
def terminal():
    pick("inside")
    press("f6")

    def shells():
        said = subprocess.run(["lsof", "-a", "-u", str(os.getuid()), "-d", "cwd", "-Fpcn"], capture_output=True, text=True).stdout
        return re.findall(r"^p\d+\nc(.*)\n(?:f.*\n)?n" + re.escape(str(PROJECT / "inside")) + "$", said, re.M)

    try:
        until(shells, "a shell in the folder", 40)
    finally:
        subprocess.run(["killall", "-9", "Terminal"], capture_output=True)
    start(env={"TERMINAL": "No Such Terminal"})
    pick("inside")
    press("f6")
    murci.said("error: open terminal: ", 20)


@check("what is copied in Finder is pasted here, and the other way")
def files():
    write(DROP / "new.txt", "there")
    finder(DROP)
    finder_pick(DROP / "new.txt")
    press("cmd+c")
    until(lambda: "new.txt" in clipboard(), "the file on the clipboard")
    to_front()
    pick("inside")
    press("cmd+v")
    answer("Copy")
    holds(PROJECT / "inside", ["new.txt"])
    start()
    pick(ODD)
    press("cmd+c")
    until(lambda: ODD in clipboard(), lambda: f"the row on the clipboard, which has {clipboard()!r}")
    finder(DROP)
    press("cmd+v")
    holds(DROP, ["new.txt", ODD])


@check("a file dropped from Finder is opened")
def dropped():
    write(DROP / "new.txt", "there")
    finder(DROP)
    hand("mouse", middle(finder_item("new.txt")), "down", "wait:300", text(), "wait:300", text(), "wait:300", "up")
    murci.titled("new.txt")
    holds(DROP, ["new.txt"])


def fresh_dock():
    """One that shows only what runs, and remembers nothing of who ran before."""
    subprocess.run(["defaults", "write", "com.apple.dock", "show-recents", "-bool", "false"], check=True)
    was = subprocess.run(["pgrep", "-x", "Dock"], capture_output=True, text=True).stdout
    subprocess.run(["killall", "Dock"], check=True)
    until(lambda: subprocess.run(["pgrep", "-x", "Dock"], capture_output=True, text=True).stdout.strip() not in ("", was.strip()), "another Dock", 30)


def dock_icon():
    """The middle of Murci's."""
    return script(
        'tell application "System Events" to tell process "Dock"',
        'set one to first UI element of list 1 whose name is "Murci"',
        "set {x, y} to position of one",
        "set {wide, high} to size of one",
        "end tell",
        '(x + wide / 2 as text) & "," & (y + high / 2 as text)',
    )


@check("a file dropped on the icon in the Dock is opened")
def dropped_on_the_dock():
    write(DROP / "new.txt", "there")
    stop()
    fresh_dock()
    start(app=True)
    finder(DROP)
    # Held there for long, the Dock shows the program's windows instead.
    seen = []

    def stands():
        seen.append(dock_icon())
        return len(seen) > 3 and len(set(seen[-4:])) == 1

    until(stands, lambda: f"the icon to stand still, last at {seen[-3:]}", 20)
    icon = seen[-1]
    hand("mouse", middle(finder_item("new.txt")), "down", "wait:300", f"to:{icon}", "wait:100", "up")
    until(lambda: murci.window("new.txt "), lambda: f"a window of 'new.txt', and there is {[one['name'] for one in murci.windows()]}; the icon was at {icon} and is at {dock_icon()}, of {apps()}")
    holds(DROP, ["new.txt"])


@check("a tab or a row taken out with Option is a file for Finder, and stays")
def handed_over():
    let_go = PLACE / "let-go"
    # From one Murci: the system numbers the drags of each program from the first, and
    # Finder takes two of one number for the same.
    start(tabs=["three.txt"])
    for name, where in [("three.txt", lambda: tab(0)), (ODD, lambda: row(ODD))]:
        # Of its own: an icon where the other is let go of would be asked to take it.
        drop = DROP / Path(name).stem
        drop.mkdir()
        let_go.unlink(missing_ok=True)
        write(PROJECT / name, name)
        finder(drop)
        to_front()
        # A press on a window that has no keyboard yet would only give it that.
        click(text())
        dragged = hand("dragged")["count"]

        def is_carried():
            now = hand("dragged")
            return now["count"] != dragged and "public.file-url" in now["types"]

        over = f"to:{WIDTH + 160},{TOP + 350}"
        moving = subprocess.Popen([HAND, "mouse", where(), "drag", "hold:alt", f"to:{WIDTH - 40},{TOP + 300}", f"to:{WIDTH + 60},{TOP + 330}", f"until:{let_go}", over, "wait:1500", "up", "wait:300", "free:alt"])
        try:
            until(is_carried, lambda: f"{name} to be carried by the system, and the windows are {[one['box'] for one in murci.windows()]}")
        finally:
            let_go.touch()
            moving.wait(40)
        same(moving.returncode, 0, "what the hand ended with")
        there = drop / name
        until(lambda: there.exists() and there.read_text(encoding="utf8") == name, lambda: f"{name} in {drop}, which has {os.listdir(drop)}")
        holds(PROJECT, ROWS[1:])
        same(len(murci.windows()), 1, "how many windows there are")


@check("text dragged from another program lands where it is let go of")
def text_dropped():
    write(DROP / "words.txt", "taken from there")
    start(editor={"drag_text": True})
    click(text())
    press("text:here ")
    try:
        subprocess.run(["open", "-a", "TextEdit", str(DROP / "words.txt")], check=True, timeout=60)
        other = until(lambda: next((one for one in hand("windows") if one["owner"] == "TextEdit" and one["name"].startswith("words")), None), "TextEdit's window", 40)
        # Asked of the program itself, the system would ask somebody whether that is allowed.
        script(
            'tell application "System Events" to tell process "TextEdit"',
            "set frontmost to true",
            f"set position of window 1 to {{{WIDTH + 20}, {TOP}}}",
            "set size of window 1 to {295, 340}",
            "end tell",
        )
        time.sleep(1.2)
        area = until(lambda: next((one["box"] for one in hand("named", other["pid"]) if one["role"] == "AXTextArea" and one["box"][0] >= WIDTH), None), "its text")
        press("cmd+a")
        # A press on what is selected drags it once it has been held for a while.
        hand("mouse", f"to:{area[0] + 30},{area[1] + 8}", "down", "wait:700", text(), "wait:300", text(), "wait:300", "up")
        time.sleep(0.5)
        to_front()
        press("cmd+s")
        until(lambda: (PROJECT / "two.txt").read_text() == "here taken from there\n", lambda: f"the words, and there is {(PROJECT / 'two.txt').read_text()!r}")
    finally:
        subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)


@check("the first click on a window behind only brings it forward")
def first_click():
    other = tab(1)
    finder(DROP)
    hand("mouse", other, "click")
    until(lambda: script(f'tell application "System Events" to get frontmost of (first process whose unix id is {murci.pid})') == "true", "Murci to be in front")
    time.sleep(1)
    same(murci.windows()[0]["name"].split(" ")[0], "two.txt", "the file shown")
    click(other)
    murci.titled("three.txt")


@check("a tab dragged out is a window of its own, and closing it leaves the first")
def torn():
    hand("mouse", tab(1), "drag", spot(760, 300), "wait:200", spot(780, 380), "wait:200", "up")
    until(lambda: len(murci.windows()) == 2, "a second window")
    until(lambda: {one["name"].split(" ")[0] for one in murci.windows()} == {"two.txt", "three.txt"}, "a file in each")
    until(lambda: murci.windows()[0]["name"].startswith("three.txt"), "the new one in front")
    time.sleep(1)
    front = murci.windows()[0]["name"].split(" ")[0]
    # Cmd+` is the system's own, and goes round the windows of a program.
    press("cmd+`")
    until(lambda: murci.windows()[0]["name"].split(" ")[0] != front, "the other window in front")
    press("cmd+alt+w")
    until(lambda: len(murci.windows()) == 1, "one window")
    same(murci.windows()[0]["name"].split(" ")[0], front, "the window left")
    click(text())
    press("text:x")
    saved("x\n", front)


@check("the keys of a text field work in the dialog of the system")
def dialog():
    clear_clipboard()
    click(text())
    # The dialog is another program: a letter is there before what a menu of ours sends it.
    press("text:typed", "cmd+shift+alt+s", "wait:2500", "cmd+a", "wait:200", "text:panel name.txt", "cmd+a", "wait:200", "cmd+c")
    until(lambda: clipboard() == "panel name.txt", lambda: f"the name on the clipboard, which has {clipboard()!r}")
    press("cmd+x", "wait:200", "cmd+v", "wait:200", "enter")
    until((PROJECT / "panel name.txt").exists, lambda: f"the file, and there is {os.listdir(PROJECT)}")
    same((PROJECT / "panel name.txt").read_text(), "typed\n", "what was saved")
    # Its menu went with it: the editor has these keys again.
    murci.titled("panel")
    menus = script(f'tell application "System Events" to get name of menu items of menu 1 of menu bar item "Edit" of menu bar 1 of (first process whose unix id is {murci.pid})')
    assert "Emoji" in menus and "Copy" not in menus, f"the Edit menu has {menus}"
    press("cmd+a", "cmd+c")
    until(lambda: clipboard().rstrip("\n") == "typed", lambda: f"the text on the clipboard, which has {clipboard()!r}")


@check("what is typed right before Cmd+Q is there the next time")
def quit_at_once():
    click(text())
    lines = [f"line {n}" for n in range(8)]
    # Faster than it can draw, as on a slow machine.
    press("pace:1", *[step for line in lines for step in (f"text:{line}", "enter")], "text:last", "cmd+q")
    ended()
    launch("two.txt")
    saved("\n".join([*lines, "last"]) + "\n")


@check("the application is quit by its menu in the Dock, and asks when text would be lost")
def dock():
    start(app=True)
    click(text())
    press("text:kept")
    murci.said("4 B")
    dock_quit()
    ended()
    assert "kept" in (USER / "session/session.json").read_text(), f"the session has {(USER / 'session/session.json').read_text()}"
    same((PROJECT / "two.txt").read_text(), "", "the file, which was not saved")
    launch("two.txt", app=True)
    saved("kept\n")
    write(PROJECT / "two.txt", "y" * TOO_LONG + "\n")
    start(app=True)
    click(text())
    press("text:mine")
    dock_quit()
    button("Quit")
    press("escape")
    time.sleep(1)
    same(murci.is_running(), True, "whether it goes on after Escape")
    press("cmd+q")
    answer("Quit")
    ended()


def dock_quit():
    script(
        'tell application "System Events" to tell process "Dock"',
        'set one to first UI element of list 1 whose name is "Murci"',
        'perform action "AXShowMenu" of one',
        "delay 1",
        'click menu item "Quit" of menu 1 of one',
        "end tell",
    )


@check("the end of the session is not held up by a question")
def session_ends():
    write(PROJECT / "two.txt", "y" * TOO_LONG + "\n")
    start()
    click(text())
    press("text:mine")
    hand("quit", murci.pid, "logo")
    ended()
    same("two.txt" in (USER / "session/session.json").read_text(), True, "whether the session was written")
    # Nobody was asked, so what was typed is kept however much there is of it.
    same("mine" in (PROJECT / "two.txt").read_text(), False, "whether the file was saved")
    launch("two.txt")
    press("cmd+s")
    until(lambda: "mine" in (PROJECT / "two.txt").read_text(), lambda: f"the text there was, and Murci says {murci.words()}", 30)


@check("a window left off every screen comes into sight")
def off_screen():
    start(geometry={"x": 9000, "y": 7000, "w": WIDTH, "h": HEIGHT, "maximized": False})
    _, _, wide, high = hand("screen")[0]

    def in_sight():
        left, top, w, h = murci.windows()[0]["box"]
        return 0 <= left < wide - 100 and 0 <= top < high - 100

    until(in_sight, lambda: f"it to be on the screen of {wide}x{high}, and it is at {murci.windows()[0]['box']}")


@check("a setting that needs another start keeps what was typed")
def restarted():
    click(text())
    press("text:typed")
    pid, was = murci.pid, murci.windows()[0]["id"]
    write(USER / "settings/settings.json", {"window_decorations": True})
    # By its new window: the moment there is none may pass between two looks.
    until(lambda: any(one["id"] != was for one in murci.windows()), "it to start again", 60)
    murci.titled("two.txt", 30)
    same(murci.pid, pid, "the process")
    same(len(murci.windows()), 1, "the number of windows")
    to_front()
    # The tabs are under a title bar, and have nothing of the system's before them.
    shows((128, 32 + 15), "three.txt")
    shows((8, 32 + 15), "two.txt")
    click(spot(200, 430))
    press("cmd+down", "text: more")
    saved("typed more\n")


@check("what goes wrong with nobody reading is in murci.log")
def logged():
    start(app=True, session="{ this is no session", tabs=("",), files=[PROJECT / "two.txt"])
    log = USER / "murci.log"
    until(lambda: log.exists() and "session: " in log.read_text(), lambda: f"the session's error in murci.log, which {'has ' + repr(log.read_text()) if log.exists() else 'is not there'}")


@check("Finder gives files to the application, closed and running")
def application():
    start(app=True, session={}, tabs=(ODD,), files=[PROJECT / ODD])
    open_app([PROJECT / "three.txt"])
    murci.titled("three.txt")
    same(len(apps()), 1, "the number of Murcis")
    # A launch from a terminal goes to the same one.
    again("two.txt")
    # And a folder, which is one more to work in.
    open_app([DROP])
    time.sleep(2)
    to_front()
    press("cmd+q")
    ended()
    same(str(DROP) in (USER / "session/session.json").read_text(), True, "whether the folder was taken")


def again(name):
    """Another launch, which hands its file over and ends."""
    done = subprocess.run([MURCI, str(PROJECT / name)], env={**os.environ, **ours()}, timeout=20)
    same(done.returncode, 0, "what the second launch ended with")
    murci.titled(name)


def tools(shell_path):
    """What a user's shell adds to PATH, and a tool of theirs that is there."""
    bin, home = PLACE / "bin", PLACE / "home"
    for folder in (bin, home):
        folder.mkdir(exist_ok=True)
    write(bin / "murci-mark", '#!/bin/sh\nlocale charmap > "$1.marked"\n')
    (bin / "murci-mark").chmod(0o755)
    write(home / ".zprofile", f"export PATH={shell_path.format(bin=bin)}\n")
    return {"SHELL": "/bin/zsh", "ZDOTDIR": str(home)}


@check("started from Finder it has the PATH of the login shell")
def login():
    env = tools("{bin}:$PATH")
    start(app=True, env=env, settings={"tools": [{"name": "Mark", "argv": ["murci-mark", "{path}"]}]})
    pick("three.txt")
    press("f9")
    marked = PROJECT / "three.txt.marked"
    until(lambda: marked.exists() and marked.read_text(), lambda: f"what the tool makes, and Murci says {murci.words()}")
    same(marked.read_text(), "UTF-8\n", "what a tool takes text for")
    marked.unlink()


@check("the window is resized by its edges, moved by its bar, and fills the screen and back")
def shapes():
    def box():
        return murci.windows()[0]["box"]

    def is_near(now, meant):
        return all(abs(one - other) <= 16 for one, other in zip(now, meant))

    def beside():
        return [(one["owner"], one["layer"], one["box"]) for one in hand("windows") if one["pid"] != murci.pid and one["shown"]]

    # The system holds a window back at the screen's edge, as at that of one beside it.
    start(geometry={"x": LEFT + 40, "y": TOP, "w": WIDTH, "h": HEIGHT, "maximized": False})
    script('tell application "Finder" to close every window')
    left, top, wide, high = box()
    hand("mouse", f"to:{left + wide - 2},{top + 300}", "down", f"to:{left + wide + 98},{top + 300}", "wait:200", "up")
    until(lambda: is_near(box(), [left, top, wide + 100, high]), lambda: f"it to be 100 wider than {[left, top, wide, high]}, and it is {box()}")
    # Past where a drag begins, and on once the window follows, which is not at once.
    hand("mouse", bar(), "down")
    gone = 0

    def follows():
        nonlocal gone
        gone += 6
        hand("mouse", "held", f"to:{left + BLANK + gone},{top + 15 + gone / 2}")
        return box()[0] > left

    until(follows, lambda: f"it to follow the hand, which went {gone}, beside {beside()}")
    x, y, *_ = box()
    assert x - left <= gone, f"it went {x - left}, and the hand {gone}"
    hand("mouse", "held", f"to:{left + BLANK + gone + 80},{top + 15 + gone / 2 + 40}", "wait:200", "up")
    until(lambda: is_near(box(), [x + 80, y + 40, wide + 100, high]), lambda: f"it to be moved, and it is {box()}, beside {beside()}")
    was = box()
    press("ctrl+cmd+f")
    screen = hand("screen")[0]
    until(lambda: box()[2] == screen[2] and box()[3] >= screen[3] - 40, lambda: f"it to fill {screen}, and it is {box()}")
    still()
    press("text:full")
    press("ctrl+cmd+f")
    until(lambda: is_near(box(), was), lambda: f"it to be back at {was}, and it is {box()}")
    still()
    saved("full\n")


def system_buttons():
    """Those the system draws, from the left: closing, minimizing and full screen."""
    kinds = ("AXCloseButton", "AXMinimizeButton", "AXFullScreenButton")
    found = {one["kind"]: one["box"] for one in murci.named() if one["kind"] in kinds and one["box"][2] > 0}
    return [found[kind] for kind in kinds if kind in found]


def shows(where, name):
    """Click on the bar, this far from the window's corner, and see which file that is."""
    click(spot(*where))
    try:
        murci.titled(name, 6)
    except AssertionError as why:
        raise AssertionError(f"a click at {where}: {why}") from why


def buttons_in_place(zoom=1.0, tabs=BUTTONS):
    """The system's three are in the bar, and the tabs begin this far along it."""
    three = until(lambda: len(system_buttons()) == 3 and system_buttons(), lambda: f"three buttons, and there are {system_buttons()}")
    left, top, *_ = murci.windows()[0]["box"]
    print("     ", zoom, "buttons", three, "window", [left, top])
    for x, y, wide, high in three:
        assert top <= y and y + high <= top + 32 * zoom + 1, f"at {zoom} the button at {[x, y, wide, high]} is out of the bar, which begins at {top}"
        assert left <= x and x + wide <= left + BUTTONS, f"at {zoom} the button at {[x, y, wide, high]} is over a tab"
    # Each tab from its first points on: they begin right after what is before them.
    shows((tabs + 120 * zoom + 8, 15 * zoom), "three.txt")
    shows((tabs + 8, 15 * zoom), "two.txt")


@check("the system's buttons are in the bar and clear of the tabs, at every zoom")
def buttons():
    for zoom in (1.0, 1.5, 0.8):
        start(settings={"zoom": zoom})
        buttons_in_place(zoom)
    start()
    press("ctrl+cmd+f")
    screen = hand("screen")[0]
    until(lambda: murci.windows()[0]["box"][2] == screen[2], "it to fill the screen")
    still()
    # There is nothing there now to leave room for.
    shows((128, 15), "three.txt")
    shows((8, 15), "two.txt")
    press("ctrl+cmd+f")
    until(lambda: murci.windows()[0]["box"][2] == WIDTH, "it to be back")
    still()
    same(len(system_buttons()), 3, "how many buttons there are")
    shows((BUTTONS + 128, 15), "three.txt")
    shows((BUTTONS + 8, 15), "two.txt")
    # A tab goes where it is dragged, and the window stays.
    was = murci.windows()[0]["box"]
    hand("mouse", tab(0), "drag", tab(1), "wait:500", spot(BUTTONS + 200, 15), "wait:500", "up")
    time.sleep(0.5)
    same(murci.windows()[0]["box"], was, "where the window is")
    shows((BUTTONS + 8, 15), "three.txt")
    # The settings are a window too, and its button closes that one alone.
    press("cmd+,")
    x, y, wide, high = until(lambda: murci.window("Settings"), "the settings")["box"]
    time.sleep(1)
    closes = [one["box"] for one in murci.named() if one["kind"] == "AXCloseButton" and x <= one["box"][0] <= x + 40 and y <= one["box"][1] <= y + 40]
    same(len(closes), 1, "how many buttons close the settings")
    click(middle(closes[0]))
    until(lambda: len(murci.windows()) == 1, "one window")
    to_front()
    click(middle(system_buttons()[1]))
    until(lambda: not murci.windows()[0]["shown"], "it to be minimized")
    script(f'tell application "System Events" to tell (first process whose unix id is {murci.pid}) to set value of attribute "AXMinimized" of window 1 to false')
    until(lambda: murci.windows()[0]["shown"], "it to be back")
    still()
    click(middle(system_buttons()[0]))
    ended()


@check("the system's buttons are over the sidebar when it is on the left, and clear of its rows")
def buttons_on_the_left():
    wide = 260
    for zoom in (1.0, 0.8):
        start(settings={"zoom": zoom, "sidebar_side": "left"})
        buttons_in_place(zoom, wide * zoom)
        # The rows begin under the bar, as they do on the other side.
        for name in ("three.txt", "two.txt"):
            click(spot(160 * zoom, (49 + 33 * ROWS.index(name)) * zoom))
            press("enter")
            murci.titled(name)


@check("Cmd with the wheel scrolls and does not zoom, and a pinch zooms")
def wheel():
    write(PROJECT / "two.txt", "\n".join(f"line {n:03}" for n in range(300)) + "\n")
    start()
    first = struck("A")
    # The second tab, for as long as the zoom is what it was.
    second = (BUTTONS + 128, 15)
    hand("mouse", text(), "wheel:-10")
    plain = struck("B")
    assert plain > first, f"the wheel took line {first} to {plain}"
    hand("mouse", text(), "hold:cmd", "wheel:-10", "free:cmd")
    held = struck("C")
    assert held > plain, f"the wheel with Cmd took line {plain} to {held}"
    shows(second, "three.txt")
    shows((BUTTONS + 8, 15), "two.txt")
    hand("mouse", text(), "pinch:0.6")
    time.sleep(0.5)
    click(spot(*second))
    time.sleep(1)
    same(murci.windows()[0]["name"].split(" ")[0], "two.txt", "the tab there after a pinch, which makes the first one wider")


@check("what the system's settings replace is replaced as it is typed")
def replaced():
    name = "NSUserDictionaryReplacementItems"
    try:
        subprocess.run(["defaults", "write", "-g", name, "-array", '{on=1;replace=omw;with="On my way!";}', '{on=0;replace=brb;with="Be right back";}'], check=True)
        start()
        time.sleep(1)
        click(text())
        press("text:omw brb womw ")
        saved("On my way! brb womw\n")
        # An undo step of its own gives the word back.
        press("cmd+a", "backspace", "text:omw ", "cmd+z")
        saved("omw\n")
    finally:
        subprocess.run(["defaults", "delete", "-g", name], capture_output=True)


@check("the list of emoji opens, and what is picked in it is typed")
def emoji():
    click(text())
    press("text:a")
    before = {one["id"] for one in hand("windows") if one["shown"]}
    press("ctrl+cmd+space")

    def there():
        return [(one["owner"], one["name"], one["box"]) for one in hand("windows") if one["shown"] and one["id"] not in before and one["box"][2] > 100]

    print("     ", until(there, "a window of it", 20))
    press("wait:1500", "text:grinning", "wait:2000", "down", "wait:300", "enter", "wait:1000", "escape")
    to_front()
    press("cmd+s")
    until(lambda: re.fullmatch("a[\U0001f300-\U0001faff].*\n", (PROJECT / "two.txt").read_text(encoding="utf8")), lambda: f"an emoji after the a, and there is {(PROJECT / 'two.txt').read_text(encoding='utf8')!r}")


T = "one two\nthree four\n"
# Longer than what going back takes for one place.
LONG = "one\n" + "\n" * 40 + "two\n"
# From the start of a text, what is pressed, and the text once a | is typed.
CHORDS = [
    (T, ["cmd+right"], "one two|\nthree four\n"),
    (T, ["cmd+right", "cmd+left"], "|one two\nthree four\n"),
    (T, ["cmd+down"], "one two\nthree four\n|\n"),
    (T, ["cmd+shift+right"], "|\nthree four\n"),
    (T, ["cmd+right", "cmd+shift+left"], "|\nthree four\n"),
    (T, ["cmd+shift+down"], "|\n"),
    (T, ["cmd+down", "cmd+shift+up"], "|\n"),
    (T, ["alt+right"], "one |two\nthree four\n"),
    (T, ["cmd+right", "alt+left"], "one |two\nthree four\n"),
    (T, ["alt+shift+right"], "|two\nthree four\n"),
    (T, ["cmd+right", "alt+shift+left"], "one |\nthree four\n"),
    (T, ["cmd+right", "cmd+backspace"], "|\nthree four\n"),
    (T, ["cmd+delete"], "|\nthree four\n"),
    (T, ["cmd+right", "alt+backspace"], "one |\nthree four\n"),
    (T, ["alt+delete"], "| two\nthree four\n"),
    ("oneTwo\n", ["cmd+right", "alt+shift+backspace"], "one|\n"),
    ("oneTwo\n", ["alt+shift+delete"], "|Two\n"),
    (T, ["ctrl+e"], "one two|\nthree four\n"),
    (T, ["ctrl+e", "ctrl+a"], "|one two\nthree four\n"),
    (T, ["ctrl+f"], "o|ne two\nthree four\n"),
    (T, ["ctrl+e", "ctrl+b"], "one tw|o\nthree four\n"),
    (T, ["ctrl+n"], "one two\n|three four\n"),
    (T, ["ctrl+n", "ctrl+p"], "|one two\nthree four\n"),
    (T, ["ctrl+f", "ctrl+h"], "|ne two\nthree four\n"),
    (T, ["ctrl+d"], "|ne two\nthree four\n"),
    (T, ["ctrl+k"], "|\nthree four\n"),
    (T, ["ctrl+f", "ctrl+t"], "no|e two\nthree four\n"),
    (T, ["ctrl+cmd+down"], "three four\n|one two\n"),
    (T, ["ctrl+n", "ctrl+cmd+up"], "|three four\none two\n"),
    (T, ["ctrl+shift+down"], "|one two\n|three four\n"),
    (T, ["ctrl+n", "ctrl+shift+up"], "|one two\n|three four\n"),
    (T, ["ctrl+shift+cmd+right"], "| two\nthree four\n"),
    (T, ["ctrl+shift+cmd+right", "ctrl+shift+cmd+right", "ctrl+shift+cmd+left"], "| two\nthree four\n"),
    (T, ["alt+right", "ctrl+shift+t"], "two one|\nthree four\n"),
    ("a b\na c\n", ["ctrl+cmd+g"], "| b\n| c\n"),
    ("a\nb\n", ["ctrl+shift+down", "ctrl+alt+n"], "1|a\n2|b\n"),
    ("one\n", ["ctrl+shift+w", "cmd+down"], "<p>one</p>\n|\n"),
    ("<p>one\n", ["cmd+right", "cmd+alt+."], "<p>one</p>|\n"),
    (LONG, ["cmd+down", "ctrl+-"], f"|{LONG}"),
    (LONG, ["cmd+down", "ctrl+-", "ctrl+shift+-"], f"{LONG}|\n"),
    (T, ["cmd+f", "ctrl+alt+r", "text:t.o", "enter", "escape"], "one |\nthree four\n"),
    # None of these is a chord: they are how the letters are written.
    ("\n", ["alt+o", "alt+shift+o", "alt+d", "alt+.", "alt+t", "alt+shift+t", "alt+shift+w", "alt+c", "alt+l", "alt+r", "alt+shift+c", "alt+b", "alt+w"], "øØ∂≥†ˇ„ç¬®Ç∫∑|\n"),
]


@check("each chord a Mac has of its own does what it is there for")
def chords():
    file = PROJECT / "two.txt"
    click(text())
    wrong = []

    def reads(meant):
        try:
            until(lambda: file.read_text(encoding="utf8") == meant, "it", 4)
        except AssertionError:
            return False
        return True

    for given, steps, meant in CHORDS:
        clear_clipboard(given)
        press("cmd+a", "cmd+v", "cmd+up", *[part for step in steps for part in (step, "wait:60")], "text:|", "cmd+s")
        if not reads(meant):
            wrong.append(f"{' '.join(steps)}: {file.read_text(encoding='utf8')!r}, and not {meant!r}")
            # What was opened over the text is not to spoil the next one.
            press("escape", "escape")
            to_front()
            click(text())
    assert not wrong, f"{len(wrong)} of {len(CHORDS)}: " + "; ".join(wrong)


@check("the chords that go from one file to another do")
def chords_of_files():
    write(PROJECT / "one.c", "")
    write(PROJECT / "one.h", "")
    write(PROJECT / "two.txt", "three.txt\n")
    start(tabs=("two.txt", "three.txt", "one.c"))
    click(text())
    for chord, shown in [
        ("cmd+alt+right", "three.txt"), ("cmd+alt+right", "one.c"), ("cmd+alt+up", "one.h"), ("cmd+alt+up", "one.c"),
        ("cmd+alt+left", "three.txt"), ("cmd+alt+left", "two.txt"), ("cmd+up", "two.txt"), ("ctrl+alt+d", "three.txt"),
        ("ctrl+alt+-", "two.txt"), ("ctrl+alt+shift+-", "three.txt"),
    ]:
        press(chord)
        try:
            murci.titled(shown, 6)
        except AssertionError as why:
            raise AssertionError(f"after {chord}, {why}") from why


@check("the chords of the find row do what they are there for")
def chords_of_find():
    file = PROJECT / "two.txt"
    # The count is of the whole query alone: a part of it has more.
    for given, steps, more, meant in [
        ("o on one two\n", ["cmd+f", "text:one"], ["enter", "cmd+alt+e", "escape"], "o on  two\n"),
        ("ONe one ONE one\n", ["cmd+f", "ctrl+alt+c", "text:ONE"], ["enter", "escape", "text:|"], "ONe one | one\n"),
        ("a two\nb t tw two\n", ["cmd+up", "down", "cmd+shift+right", "cmd+f", "ctrl+alt+l", "cmd+a", "text:two"], ["enter", "escape", "text:|"], "a two\nb t tw |\n"),
    ]:
        write(file, given)
        start()
        click(text())
        press(*steps)
        murci.said("1 of 1")
        press(*more)
        saved(meant)


@check("the chord for what is around each match shows it and hides it")
def chord_of_context():
    write(PROJECT / "three.txt", "above\nneedle\nbelow\n")
    start()

    def found():
        clear_clipboard()
        click(text())
        press("cmd+a", "cmd+c")
        return clipboard()

    press("cmd+shift+f", "text:needle", "enter")
    until(lambda: "needle" in found(), "what was found")
    shown = "above" in found()
    for now in (not shown, shown):
        press("ctrl+alt+shift+c")
        until(lambda: "needle" in (text := found()) and ("above" in text) == now, f"what is around it to be {'shown' if now else 'hidden'}")


@check("the chords for the view and the sidebar do what they are there for")
def chords_of_view():
    write(PROJECT / "two.txt", "word " * 200 + "\n" + "".join(f"line {n:02}\n" for n in range(80)))
    start()
    first = struck("A")
    press(*["ctrl+alt+down"] * 3)
    same(struck("B"), first + 3, "the line under the hand, three down")
    press(*["ctrl+alt+up"] * 3)
    same(struck("C"), first, "the line under the hand, back up")
    press("ctrl+alt+w")
    wrapped = struck("D")
    assert wrapped < first, f"with the first line wrapped, line {wrapped} is where line {first} was"
    press("ctrl+alt+w")
    same(struck("E"), first, "the line under the hand, not wrapped")

    def on_the_map(mark):
        """Whether a click there leaves the caret where it was, on the first line."""
        press("cmd+up")
        return struck(mark, spot(410, 300)) == 0

    same(on_the_map("F"), True, "whether the minimap is there")
    press("ctrl+cmd+m")
    same(on_the_map("G"), False, "whether it is there once it is hidden")
    press("ctrl+cmd+m")
    same(on_the_map("H"), True, "whether it is there once it is shown again")
    # With the text's keyboard this would be typed.
    press("ctrl+alt+b", "text:three", "enter")
    murci.titled("three.txt")


@check("the pointer is the one of text over the text, and does not flicker")
def pointer():
    start(geometry={"x": LEFT + 100, "y": TOP, "w": WIDTH, "h": HEIGHT, "maximized": False})
    left, top, *_ = murci.windows()[0]["box"]
    hand("mouse", f"to:{left - 60},{top + 400}")
    # Slowly over the edge, where the pointer is that of the edge.
    came = hand("stroll", left + 140, top + 400, 50)
    same(set(came[-15:]), {"text"}, f"the pointer in the text, which was {came} on the way")
    same(set(hand("stroll", left + 300, top + 300, 40)), {"text"}, "the pointer in the text")
    press("text:typed")
    same(set(hand("stroll", left + 200, top + 400, 30)[5:]), {"text"}, "the pointer after typing")


@check("on a second screen of another scale it is as it was, and comes back when that is gone")
def second_screen():
    lines = [f"line {n:02}" for n in range(40)]
    write(PROJECT / "two.txt", "\n".join(lines) + "\n")
    start()

    def move(x, y):
        script(f'tell application "System Events" to tell (first process whose unix id is {murci.pid}) to set position of window 1 to {{{int(x)}, {int(y)}}}')

    first = struck("A")
    wide, high = murci.windows()[0]["box"][2:]
    for dense in (2, 1):
        with subprocess.Popen([str(Path(HAND).with_name("screen")), "1280", "800", str(dense)], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as screen:
            made = json.loads(screen.stdout.readline() or "null")
            print("     ", made)
            assert made, "no second screen was made"
            same(made["dense"], dense, "how many pixels a point has")
            x, y, *_ = made["box"]
            move(x + 60, y + 60)
            until(lambda: murci.windows()[0]["box"] == [x + 60, y + 60, wide, high], lambda: f"it on {made}, and it is {murci.windows()[0]['box']}")
            time.sleep(0.5)
            same(struck(f"B{dense}"), first, "the line under the hand on the second screen")
            buttons_in_place()
            screen.stdin.close()
            screen.wait(10)
        until(lambda: murci.windows()[0]["box"][0] < hand("screen")[0][2], lambda: f"it to come back, and it is {murci.windows()[0]['box']}")
        move(LEFT, TOP)
        until(lambda: murci.windows()[0]["box"] == [LEFT, TOP, wide, high], lambda: f"it to be as it was, and it is {murci.windows()[0]['box']}")
        time.sleep(0.5)
        same(struck(f"C{dense}"), first, "the line under the hand, back on the first")


@check("minimized and hidden, it comes back")
def away():
    def is_shown():
        return bool(murci.windows()) and murci.windows()[0]["shown"]

    press("cmd+m")
    until(lambda: not is_shown(), "it to be minimized")
    again("three.txt")
    until(is_shown, "it to come back for a file")
    to_front()
    # Away from where one that was lost is put.
    script(f'tell application "System Events" to tell (first process whose unix id is {murci.pid}) to set position of (first window whose name starts with "three.txt") to {{90, 120}}')
    until(lambda: murci.windows()[0]["box"][:2] == [90, 120], lambda: f"it to be moved, and it is {murci.windows()[0]['box']}")
    was = still()
    press("cmd+h")
    until(lambda: not is_shown(), "it to be hidden")
    again("two.txt")
    until(is_shown, "it to come back for a file")
    same(still(), was, "where it is")


@check("with one window minimized the other goes on, and the first comes back where it was")
def one_away():
    hand("mouse", tab(1), "drag", spot(760, 300), "wait:200", spot(780, 380), "wait:200", "up")
    until(lambda: len(murci.windows()) == 2, "a second window")

    def first():
        return murci.window("two.txt")

    was = first()["box"]
    script(f'tell application "System Events" to tell (first process whose unix id is {murci.pid}) to set value of attribute "AXMinimized" of (first window whose name starts with "two.txt") to true')
    until(lambda: not first()["shown"], "the first to be minimized")
    to_front()
    until(lambda: murci.windows()[0]["name"].startswith("three.txt"), "the second in front")
    click(text())
    press("text:x")
    saved("x\n", "three.txt")
    script(f'tell application "System Events" to tell (first process whose unix id is {murci.pid}) to set value of attribute "AXMinimized" of (first window whose name starts with "two.txt") to false')
    until(lambda: first()["shown"], "the first to be back")
    still()
    same(first()["box"], was, "where it is")


@check("it wears the light or the dark look, as the system does")
def looks():
    def dark(is_dark=None):
        said = "get dark mode" if is_dark is None else f"set dark mode to {str(is_dark).lower()}"
        return script(f'tell application "System Events" to tell appearance preferences to {said}') == "true"

    def light():
        """How light the page is, of 255."""
        left, top, *_ = murci.windows()[0]["box"]
        shot = PLACE / "page.bmp"
        subprocess.run(["screencapture", "-x", "-t", "bmp", f"-R{left + 200},{top + 400},8,8", str(shot)], check=True)
        pixels = shot.read_bytes()[-128:]
        return sum(pixels) / len(pixels)

    before = dark()
    start(settings={"appearance": "system"})
    try:
        for is_dark in (True, False, True):
            dark(is_dark)
            until(lambda: (light() < 128) == is_dark, lambda: f"the {'dark' if is_dark else 'light'} look, and the page is {light()}")
    finally:
        dark(before)


@check("on a disk that is only read it keeps its files in the home folder")
def read_only():
    image, at = PLACE / "murci.dmg", PLACE / "image"
    hdiutil("create", "-ov", "-format", "UDRO", "-srcfolder", APP, "-volname", "Murci", str(image))
    stop()
    hdiutil("attach", "-readonly", "-nobrowse", "-mountpoint", str(at), str(image))
    try:
        inside = at / "Murci.app/Contents/MacOS/murci"
        keeps_at_home(inside if inside.exists() else at / "Contents/MacOS/murci")
    finally:
        stop()
        subprocess.run(["hdiutil", "detach", "-quiet", "-force", str(at)], check=True, timeout=60)


def keeps_at_home(program):
    """Started from there, with nobody saying where its files go."""
    global murci
    home = PLACE / "home"
    shutil.rmtree(home, ignore_errors=True)
    home.mkdir()
    env = {name: value for name, value in os.environ.items() if not name.startswith(("MURCI_", "XDG_"))}
    child = subprocess.Popen([str(program), str(PROJECT / "two.txt")], cwd=program.parent, env={**env, "HOME": str(home)}, stdin=subprocess.DEVNULL)
    murci = Murci(child.pid, child)
    murci.titled("two.txt", 60)
    to_front()
    press("cmd+q")
    ended()
    until((home / ".config/murci/session/session.json").exists, lambda: f"the session, and there is {[str(one) for one in home.rglob('*')][:20]}")


@check("where Homebrew put it, it keeps nothing that the next version would take away")
def managed():
    stop()
    at = PLACE / "Caskroom/murci/1.0.0"
    shutil.rmtree(PLACE / "Caskroom", ignore_errors=True)
    at.mkdir(parents=True)
    subprocess.run(["cp", "-R", APP, str(at)], check=True)
    keeps_at_home(at / "Murci.app/Contents/MacOS/murci")
    same(os.listdir(at), ["Murci.app"], "what is beside it")


@check("a file is compared with another and renamed by git, each asked for by the system")
def asked_for():
    (PROJECT / "two.txt").write_text("another\n")
    subprocess.run(["git", "init", "-q", str(PROJECT)], check=True)
    try:
        subprocess.run(["git", "-C", str(PROJECT), "add", "."], check=True)
        rows = ["project", ".git", *ROWS[1:]]
        start()
        pick("two.txt", rows)
        press("f10")
        murci.said("Compare two.txt with")
        press("wait:1500", "cmd+shift+g", "wait:1000", f"text:{PROJECT / 'three.txt'}", "wait:1000", "enter", "wait:1500", "enter")
        until(lambda: murci.window("Compare"), lambda: f"a tab that compares, and there is {[one['name'] for one in murci.windows()]}, which says {murci.words()}")
        pick("three.txt", rows)
        press("f4", "wait:2500", "cmd+a", "wait:200", "text:mov\u00e9.txt", "wait:300", "enter")
        # What git did is shown when it has done it, and the tab goes along.
        until(lambda: not (PROJECT / "three.txt").exists(), lambda: f"it to be renamed, and there is {os.listdir(PROJECT)}")
        kept = subprocess.run(["git", "-C", str(PROJECT), "ls-files", "-z"], capture_output=True, text=True).stdout
        assert "mov\u00e9.txt\0" in kept and "three.txt" not in kept, f"git has {kept!r}"
        # The comparison opened beside the first.
        click(tab(2))
        until(lambda: any(unicodedata.normalize("NFC", one["name"]).startswith("mov\u00e9.txt ") for one in murci.windows()), lambda: f"its tab, and there is {[one['name'] for one in murci.windows()]}")
    finally:
        shutil.rmtree(PROJECT / ".git", ignore_errors=True)


@check("what is typed right before the window goes is written down")
def journaled():
    click(text())
    press("text:only here", "cmd+m")
    until(lambda: not murci.windows()[0]["shown"], "it to be minimized")
    session = USER / "session/session.json"
    until(lambda: "only here" in session.read_text(), "the text in the session", 25)


@check("minimized, it is quit and asks what it has to")
def quit_away():
    write(PROJECT / "two.txt", "y" * TOO_LONG + "\n")
    start(app=True)
    click(text())
    press("text:mine", "cmd+m")
    until(lambda: not murci.windows()[0]["shown"], "it to be minimized")
    dock_quit()
    until(lambda: murci.windows()[0]["shown"], "it to come back and ask")
    answer("Quit")
    ended()


@check("two copies with folders of their own have one file open, and see what the other saves")
def copies():
    global murci
    first = second = murci
    other = {"MURCI_USER_DIR": str(PLACE / "user-2"), "MURCI_IPC_DIR": str(PLACE / "run-2")}
    shutil.rmtree(PLACE / "user-2", ignore_errors=True)
    shutil.copytree(USER, PLACE / "user-2", ignore=shutil.ignore_patterns("murci.log"))
    try:
        launch("two.txt", env=other)
        second = murci
        click(text())
        press("text:second")
        saved("second\n")
        murci = first
        to_front()
        murci.said("reloaded ")
        click(text())
        press("cmd+down", "text:first ")
        saved("second\nfirst\n")
        # What neither has saved is lost by neither.
        press("cmd+down", "text:mine")
        murci = second
        to_front()
        murci.said("reloaded ")
        press("cmd+down", "text:theirs")
        saved("second\nfirst\ntheirs\n")
        murci = first
        to_front()
        button("Keep Mine")
        same((PROJECT / "two.txt").read_text(), "second\nfirst\ntheirs\n", "the file, before it is answered")
    finally:
        murci = first
        for one in {first, second}:
            one.child.kill()
            one.child.wait()


@check("a row deleted is in the Trash")
def trashed():
    name = f"murci {os.getpid()}.txt"
    write(PROJECT / name, "text")
    start()
    pick(name, ["project", "inside", ODD, name, "three.txt", "two.txt"])
    press("cmd+backspace")
    answer("Move to Trash")
    holds(PROJECT, ROWS[1:])
    kept = Path.home() / ".Trash" / name
    until(kept.exists, "the file in the Trash")
    kept.unlink()


def as_root(*command, given=None):
    done = subprocess.run(["sudo", "-n", *command], input=given, capture_output=True, text=True, timeout=60)
    assert done.returncode == 0, f"sudo {command}: {done.stderr.strip()}"
    return done.stdout


def asked():
    return any("SecurityAgent" in one["owner"] and one["shown"] for one in hand("windows"))


@check("what only an administrator may write is written by one, or it is said")
def administrator():
    right = "system.privilege.admin"
    before = as_root("security", "authorizationdb", "read", right)
    file = PROJECT / "two.txt"
    try:
        as_root("chown", "root", str(file))
        as_root("chmod", "644", str(file))
        click(text())
        press("text:x", "cmd+s")
        answer("Cancel")
        same(file.read_text(), "", "the file")
        # The system's own question, and somebody who does not know the answer.
        press("cmd+s")
        answer("Save as Administrator")
        until(asked, "the system to ask for a password", 30)
        time.sleep(1)
        press("escape")
        until(lambda: not asked(), "its question to go")
        murci.said("error: ", 30)
        same(file.read_text(), "", "the file")
        # And one who does: there is no password to type on a runner.
        as_root("security", "authorizationdb", "write", right, "allow")
        press("cmd+s")
        answer("Save as Administrator")
        until(lambda: file.read_text() == "x\n", lambda: f"the text, and Murci says {murci.words()}", 30)
        same((file.stat().st_uid, file.stat().st_mode & 0o777), (0, 0o644), "whose it is")
    finally:
        as_root("security", "authorizationdb", "write", right, given=before)
        as_root("chown", str(os.getuid()), str(file))


@check("a folder of another machine is followed, saved in and has no Trash")
def share():
    # This one, over the network it has with itself; and not under /Volumes.
    shared, at = Path("/private/tmp/murci-shared"), PLACE / "nas"
    exports = Path("/etc/exports")
    before = exports.read_text() if exports.exists() else None
    shutil.rmtree(shared, ignore_errors=True)
    shutil.copytree(PROJECT, shared / "project")
    at.mkdir(exist_ok=True)
    try:
        as_root("tee", str(exports), given=f"{shared} -mapall={os.getuid()}:{os.getgid()} 127.0.0.1\n")
        as_root("nfsd", "start")
        until(lambda: str(shared) in subprocess.run(["showmount", "-e", "127.0.0.1"], capture_output=True, text=True).stdout, "the folder to be shared", 20)
        as_root("mount", "-t", "nfs", "-o", "resvport,nolocks", f"127.0.0.1:{shared}", str(at))
        there = shared / "project"
        start(root=at / "project")
        click(text())
        press("text:x", "cmd+s")
        until(lambda: (there / "two.txt").read_text() == "x\n", lambda: f"the text, and Murci says {murci.words()}", 30)
        # By the other machine, which this one is told nothing of.
        write(there / "two.txt", "of the other\n")
        (there / "three.txt").unlink()
        # It has to look by itself, and may remember a file for a minute.
        murci.said("reloaded ", 90)
        until(lambda: copied() == "of the other", "the text of the other machine", 90)
        pick(ODD)
        press("cmd+backspace")
        answer("Move to Trash")
        answer("Delete Permanently")
        until(lambda: sorted(os.listdir(there)) == ["inside", "two.txt"], lambda: f"it to be gone, and there is {os.listdir(there)}, and Murci says {murci.words()}")
    finally:
        stop()
        subprocess.run(["sudo", "-n", "umount", "-f", str(at)], capture_output=True)
        subprocess.run(["sudo", "-n", "nfsd", "stop"], capture_output=True)
        as_root("tee", str(exports), given=before) if before is not None else as_root("rm", "-f", str(exports))


def copied():
    clear_clipboard()
    click(text())
    press("cmd+a", "cmd+c")
    time.sleep(0.5)
    return clipboard().rstrip("\n")


@check("a disk is let go of while its files are open, and one torn out loses nothing")
def disk_out():
    image, at = PLACE / "stick.dmg", Path("/Volumes/murci-stick")
    image.unlink(missing_ok=True)
    hdiutil("create", "-size", "20m", "-fs", "HFS+", "-volname", at.name, str(image))

    def attach():
        hdiutil("attach", str(image))

    def detach(*how):
        return subprocess.run(["hdiutil", "detach", str(at), *how], capture_output=True, text=True, timeout=120)

    try:
        attach()
        write(at / "two.txt", "there\n")
        start(root=at, tabs=("two.txt",))
        click(text())
        press("cmd+up", "text:x")
        saved_there = at / "two.txt"
        press("cmd+s")
        until(lambda: saved_there.read_text() == "xthere\n", "it to be saved")
        press("text:y")
        time.sleep(1)
        # As Finder does when asked to eject it: refused if we hold anything open.
        done = detach()
        same(done.returncode, 0, f"whether it was let go of: {done.stderr.strip()}")
        time.sleep(3)
        same(murci.is_running(), True, "whether Murci runs")
        attach()
        time.sleep(3)
        to_front()
        press("cmd+s")
        until(lambda: saved_there.read_text() == "xythere\n", lambda: f"what was typed, and there is {saved_there.read_text()!r}, and Murci says {murci.words()}, with {who_is_in_front()} in front of {murci.pid}", 20)
        press("text:z")
        # The system may be busy with it, and may have taken its folder all the same.
        until(lambda: detach("-force").returncode == 0 or not at.exists(), "it to be torn out", 30)
        time.sleep(3)
        press("text:w")
        same(murci.is_running(), True, "whether Murci runs")
        until(lambda: copied() == "xyzwthere", "the text that is only here now")
    finally:
        stop()
        detach("-force")


# Last: what it takes away, other checks may need.
@check("without Apple's tools nothing offers to install them")
def no_tools():
    def offers():
        return subprocess.run(["pgrep", "-f", "Install Command Line Developer Tools"], capture_output=True).returncode == 0

    subprocess.run(["git", "init", "-q", str(PROJECT)], check=True)
    subprocess.run(["git", "-C", str(PROJECT), "add", "."], check=True)
    env = tools("/usr/bin:/bin")
    # One that began with the tools there may still use them.
    stop()
    held = [Path(at) for at in ("/var/db/xcode_select_link", "/Library/Developer/CommandLineTools", *Path("/Applications").glob("Xcode*.app")) if os.path.lexists(at)]
    try:
        for at in held:
            as_root("mv", str(at), f"{at}.away")
        left = subprocess.run(["xcode-select", "-p"], capture_output=True, text=True)
        assert left.returncode, f"the tools are not gone: {left.stdout}"
        start(app=True, env=env)
        click(text())
        press("text:x")
        saved("x\n")
        pick("three.txt", ["project", ".git", *ROWS[1:]])
        press("f7")
        # A menu asks git how the files stand as soon as it has rows for it.
        hand("mouse", row("three.txt", ["project", ".git", *ROWS[1:]]), "right")
        answer("Git")
        button("Status")
        time.sleep(3)
        press("escape", "escape")
        same(offers(), False, "whether it was offered")
        same(murci.is_running(), True, "whether Murci runs")
        # That it would have been noticed: git itself does offer them.
        subprocess.run(["/usr/bin/git", "--version"], capture_output=True, timeout=30)
        until(offers, "what git itself offers", 20)
        # Ended before it has read what it was asked, it would be started again.
        until(lambda: any(one["owner"].startswith("Install Command") and one["shown"] for one in hand("windows")), "its window", 20)
    finally:
        for at in held:
            as_root("mv", f"{at}.away", str(at))
        shutil.rmtree(PROJECT / ".git", ignore_errors=True)
        # With its window open it does not end when it is only asked to.
        subprocess.run(["pkill", "-9", "-f", "Install Command Line Developer Tools"], capture_output=True)
        until(lambda: not offers(), "the offer to go")


def main():
    run = failed = 0
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(1))
    global checking
    for name, does in CHECKS.items():
        # One may fail for what the one before it left: `ONLY='this|that'` runs both.
        if not any(part in name.lower() for part in ONLY.lower().split("|")):
            continue
        run += 1
        begun = time.monotonic()
        checking = name
        try:
            for folder in (PROJECT, DROP):
                shutil.rmtree(folder, ignore_errors=True)
            (PROJECT / "inside").mkdir(parents=True)
            DROP.mkdir()
            for file in ROWS[2:]:
                write(PROJECT / file, "")
            start()
            does()
            print(f"ok     {name} ({time.monotonic() - begun:.0f} s)", flush=True)
        except Exception as why:
            failed += 1
            line = next((at.lineno for at in reversed(traceback.extract_tb(why.__traceback__)) if at.name == does.__name__), 0)
            print(f"FAILED {name}: {type(why).__name__}: {why} (line {line})", flush=True)
            picture()
    stop()
    subprocess.run(["killall", "Finder"], capture_output=True)
    print(f"{run - failed} of {run} right." if run else f"No check is called '{ONLY}'.")
    return 0 if run and not failed else 1


def picture():
    """For whoever reads why it failed; `check.yml` keeps them. The first of a check is the one."""
    folder = Path("target/desktop-mac")
    folder.mkdir(parents=True, exist_ok=True)
    name = re.sub(r"\W+", "-", checking)
    if (folder / f"{name}.png").exists():
        return
    subprocess.run(["screencapture", "-x", str(folder / f"{name}.png")], capture_output=True)
    # And what it was busy with, should it have stopped answering.
    if murci and murci.is_running():
        try:
            subprocess.run(["sample", str(murci.pid), "1", "-file", str(folder / f"{name}.txt")], capture_output=True, timeout=60)
        except subprocess.TimeoutExpired as why:
            print(f"      {why}", flush=True)


if __name__ == "__main__":
    sys.exit(main())
