"""What only a Linux desktop can show: `make desktop-linux`.

    checks.py MURCI [part of a check's name]

On a screen of its own that nobody sees, KWin's `--virtual`, with settings and a
session of its own. Keys and clicks go to that compositor by its own socket and
to nothing else, and no picture is taken: what is looked at is where the windows
are, what is in the files, and what Murci and the compositor say to each other.
`checks.py` starts the screen and runs itself inside.
"""

import ctypes as c
import json
import os
import pathlib
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

CHECKS = []
WIDE, HIGH, ZOOM = 1920, 1080, 1.8


def check(name):
    return lambda run: CHECKS.append((name, run)) or run


def until(ask, what, seconds=12):
    end = time.monotonic() + seconds
    while not (found := ask()):
        if time.monotonic() > end:
            raise AssertionError(f"there is no {what() if callable(what) else what}")
        time.sleep(0.05)
    return found


def same(now, meant, what):
    assert now == meant, f"{what} is {now!r} and not {meant!r}"


def place(x, y, w, h):
    return {"x": x, "y": y, "w": w, "h": h, "maximized": False}


# ---- Murci


class Murci:
    """One with a folder of its own: its settings, its session and what it says."""

    def __init__(self, display, *places, tabs=1, env=None, editor=None, **settings):
        self.own = env or {}
        self.home = pathlib.Path(tempfile.mkdtemp(prefix="murci-", dir=os.environ["ROOM"]))
        self.files = [self.home / name for name in ("a.txt", "b.txt")]
        for file in self.files:
            file.write_text("")
        self.write("settings/settings.json", {"zoom": ZOOM, "display_server": display, **settings})
        self.write("settings/editor.json", editor or {})
        self.write("theme/theme.json", {"tab_min_width": 120, "tab_max_width": 120})
        shells = []
        for file, at in zip(self.files, places):
            held = [file, *(file.with_stem(f"{file.stem}{n}") for n in range(1, tabs))]
            for one in held:
                one.write_text("")
            shells.append({"active": 0, "tabs": [{"path": str(one)} for one in held], "geometry": at})
        if shells:
            self.write("session/session.json", {**shells[0], "windows": shells[1:]})
        self.start()

    def write(self, name, what):
        path = self.home / "user" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(what))

    def env(self, **more):
        return {**os.environ, "MURCI_USER_DIR": str(self.home / "user"), "MURCI_IPC_DIR": str(self.home / "ipc"), "WAYLAND_DEBUG": "1", **self.own, **more}

    def start(self):
        self.said = self.home / "said"
        self.child = subprocess.Popen([MURCI], env=self.env(), cwd=self.home, stdout=subprocess.DEVNULL, stderr=open(self.said, "w"))

    def launch(self, *args, **env):
        return subprocess.Popen([MURCI, *map(str, args)], env=self.env(**env), cwd=self.home, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def told(self, pattern, since=0):
        """What was said on the wire, from a length of it on."""
        return re.findall(pattern, self.said.read_text(errors="replace")[since:])

    def so_far(self):
        return len(self.said.read_text(errors="replace"))

    def drawn(self, since):
        return self.told(r"wl_surface[@#]\d+\.commit\(\)", since)

    def hand(self):
        """One to type here with, once it has the keyboard and what is in the file."""
        until(lambda: set(x_windows()) & {"a.txt", "b.txt"} or self.told(r"wl_keyboard[@#]\d+\.enter") and self.told(r'set_title\("[ab]\.txt'), "window with the keyboard")
        time.sleep(1)
        return Hand()

    def shown(self):
        """What each window of the system says it shows last."""
        last = {window: title.removesuffix(" — Murci") for window, title in self.told(r'xdg_toplevel[@#](\d+)\.set_title\("([^"]*)"\)')}
        gone = self.told(r"xdg_toplevel[@#](\d+)\.destroy\(\)")
        return sorted(title for window, title in last.items() if window not in gone)

    def corners(self, hand):
        """Where its windows are. Wayland tells no program: found by where the pointer enters each."""
        found = {}
        for y in range(60, HIGH, 200):
            for x in range(60, 2 * WIDE, 300):
                since = self.so_far()
                hand.point(x, y)
                time.sleep(0.07)
                for surface, left, top in self.told(r"wl_pointer[@#]\d+\.enter\(\d+, wl_surface[@#](\d+), ([-\d.]+), ([-\d.]+)\)", since):
                    found.setdefault(surface, []).append((x - float(left), y - float(top)))
        # What was heard late is of the place before: the corner that most agree on.
        return sorted(max(set(corners), key=corners.count) for corners in found.values())

    def saved(self, hand, meant):
        hand.press("ctrl+s")
        until(lambda: self.files[0].read_text() == meant, lambda: f"{meant!r}, and there is {self.files[0].read_text()!r}", 5)

    def stop(self):
        self.child.kill()
        self.child.wait()


# ---- the hand


KEYS = {key: code for code, key in enumerate("1234567890-=", 2)} | {key: code for code, key in enumerate("qwertyuiop[]", 16)}
KEYS |= {key: code for code, key in enumerate("asdfghjkl;'`", 30)} | {key: code for code, key in enumerate("zxcvbnm,./", 44)}
KEYS |= {"escape": 1, "back": 14, "enter": 28, "ctrl": 29, "shift": 42, "alt": 56, "space": 57, "caps": 58, "numlock": 69, "kp4": 75, "altgr": 100, "home": 102, "delete": 111, "compose": 127}


class Hand:
    """A mouse and a keyboard of the hidden compositor's, which it lets nobody else have."""

    def __init__(self):
        self.wire = socket.socket(socket.AF_UNIX)
        self.wire.connect(f"{os.environ['XDG_RUNTIME_DIR']}/{os.environ['WAYLAND_DISPLAY']}")
        self.wire.settimeout(5)
        self.send(1, 1, struct.pack("I", 2))
        self.send(1, 0, struct.pack("I", 3))
        heard, name = b"", None
        while name is None:
            heard += self.wire.recv(65536)
            while len(heard) >= 8:
                who, what = struct.unpack_from("II", heard)
                body, heard = heard[8 : what >> 16], heard[what >> 16 :]
                if who == 2 and what & 0xFFFF == 0 and b"org_kde_kwin_fake_input\0" in body:
                    name = struct.unpack_from("I", body)[0]
                assert who != 3 or name is not None, "the compositor has no made-up input"
        self.send(2, 0, struct.pack("I", name) + self.text("org_kde_kwin_fake_input") + struct.pack("II", 4, 4))
        self.send(4, 0, self.text("murci") + self.text("checks"))

    @staticmethod
    def text(said):
        raw = said.encode() + b"\0"
        return struct.pack("I", len(raw)) + raw + bytes(-len(raw) % 4)

    def send(self, who, what, body=b""):
        self.wire.sendall(struct.pack("II", who, (len(body) + 8) << 16 | what) + body)

    def key(self, name, down):
        self.send(4, 10, struct.pack("II", KEYS[name], down))
        time.sleep(0.02)

    def press(self, *chords):
        for chord in chords:
            keys = chord.split("+")
            for key in keys:
                self.key(key, True)
            for key in reversed(keys):
                self.key(key, False)

    def point(self, x, y):
        self.send(4, 9, struct.pack("ii", int(x * 256), int(y * 256)))
        time.sleep(0.02)

    def button(self, down):
        self.send(4, 2, struct.pack("II", 0x110, down))
        time.sleep(0.06)

    def wheel(self, by):
        self.send(4, 3, struct.pack("Ii", 0, int(by * 256)))

    def click(self, x, y):
        self.point(x, y)
        self.button(True)
        self.button(False)

    def drag(self, start, *through):
        self.point(*start)
        self.button(True)
        at = start
        for to in through:
            for step in range(1, 16):
                self.point(*(a + (b - a) * step / 15 for a, b in zip(at, to)))
            at = to
            time.sleep(0.4)
        self.button(False)


class Method:
    """An input method of our own: KWin starts it, and it writes what it is asked to by a file."""

    @staticmethod
    def ask(*what):
        with open(f"{os.environ['ROOM']}/asked", "a") as file:
            file.write(json.dumps(what) + "\n")
        time.sleep(0.3)

    @staticmethod
    def serve(room):
        wire = socket.socket(fileno=int(os.environ["WAYLAND_SOCKET"]))
        wire.settimeout(0.05)

        def send(who, what, body=b""):
            wire.sendall(struct.pack("II", who, (len(body) + 8) << 16 | what) + body)

        send(1, 1, struct.pack("I", 2))
        heard, context, serial, done = b"", None, 0, 0
        with open(f"{room}/method", "w", buffering=1) as log:
            while True:
                try:
                    more = wire.recv(65536)
                    if not more:
                        return
                    heard += more
                except TimeoutError:
                    pass
                while len(heard) >= 8 and len(heard) >= struct.unpack_from("II", heard)[1] >> 16:
                    who, what = struct.unpack_from("II", heard)
                    body, heard, what = heard[8 : what >> 16], heard[what >> 16 :], what & 0xFFFF
                    if who == 2 and b"zwp_input_method_v1\0" in body:
                        send(2, 0, body[:4] + Hand.text("zwp_input_method_v1") + struct.pack("II", 1, 3))
                    elif who == 3:
                        context = struct.unpack_from("I", body)[0] if what == 0 else None
                    elif who == context and what == 4:
                        serial = struct.unpack_from("I", body)[0]
                    if who != 2:
                        print(who, what, body[:80], file=log)
                asked = pathlib.Path(room, "asked")
                for line in asked.read_text().splitlines()[done:] if context and asked.exists() else []:
                    done += 1
                    kind, value = json.loads(line)
                    print("asked", kind, value, file=log)
                    if kind == "commit":
                        # What it was composing ends first, or KWin writes it as well.
                        send(context, 2, struct.pack("I", serial) + Hand.text("") * 2)
                        send(context, 1, struct.pack("I", serial) + Hand.text(value))
                    elif kind == "preedit":
                        send(context, 4, struct.pack("i", len(value.encode())))
                        send(context, 2, struct.pack("I", serial) + Hand.text(value) + Hand.text(value))
                    else:
                        for down in (1, 0):
                            send(context, 8, struct.pack("IIIII", serial, 0, value, down, 0))


# ---- the windows of X


def x_windows(close=False, hide=None, look=None, everywhere=False):
    """Where Murci's windows are, by their titles; asked to close, as by their corner. One
    can be sent to the taskbar, or a property of each read instead of its place."""
    x, W, P = c.CDLL("libX11.so.6"), c.c_ulong, c.c_void_p
    x.XOpenDisplay.restype, x.XDefaultRootWindow.restype, x.XInternAtom.restype = P, W, W
    x.XDefaultRootWindow.argtypes = x.XFlush.argtypes = x.XFree.argtypes = x.XCloseDisplay.argtypes = [P]
    x.XInternAtom.argtypes = [P, c.c_char_p, c.c_int]
    x.XQueryTree.argtypes = [P, W] + [P] * 4
    x.XGetGeometry.argtypes = [P, W] + [P] * 7
    x.XTranslateCoordinates.argtypes = [P, W, W, c.c_int, c.c_int] + [P] * 3
    x.XIconifyWindow.argtypes = [P, W, c.c_int]
    x.XSendEvent.argtypes = [P, W, c.c_int, c.c_long, P]
    x.XGetWindowProperty.argtypes = [P, W, W, c.c_long, c.c_long, c.c_int, W] + [P] * 5
    ignore = c.CFUNCTYPE(c.c_int, P, P)(lambda *_: 0)  # a window that went meanwhile
    x.XSetErrorHandler(ignore)

    class Message(c.Structure):
        _fields_ = [("type", c.c_int), ("serial", W), ("sent", c.c_int), ("display", P), ("window", W), ("kind", W), ("format", c.c_int), ("data", c.c_long * 5), ("pad", c.c_long * 24)]

    display = x.XOpenDisplay(None)
    root = x.XDefaultRootWindow(display)
    atom = lambda name: x.XInternAtom(display, name, 0)

    def said(window, name):
        kind, form, count, after, found = W(), c.c_int(), W(), W(), c.POINTER(c.c_ubyte)()
        x.XGetWindowProperty(display, window, atom(name), 0, 64, 0, 0, *map(c.byref, (kind, form, count, after, found)))
        text = c.string_at(found, count.value) if found and form.value == 8 else bytes(count.value)
        if found:
            x.XFree(found)
        return text

    def under(window):
        if b"murci" in said(window, b"WM_CLASS") and said(window, b"WM_PROTOCOLS"):
            yield window
        above, parent, children, count = W(), W(), c.POINTER(W)(), c.c_uint()
        x.XQueryTree(display, window, *map(c.byref, (above, parent, children, count)))
        for each in children[: count.value]:
            yield from under(each)

    found = {}
    for window in list(under(root)):
        at, size, rest = (c.c_int(), c.c_int()), (c.c_uint(), c.c_uint()), (W(), c.c_uint(), c.c_uint(), W())
        x.XGetGeometry(display, window, *map(c.byref, (rest[0], *at, *size, *rest[1:3])))
        x.XTranslateCoordinates(display, window, root, 0, 0, *map(c.byref, (*at, rest[3])))
        found[said(window, b"_NET_WM_NAME").decode().split(" ")[0]] = place(*(n.value for n in (*at, *size)))
        assert said(window, b"_NET_WM_ICON"), "a window has no icon"
        if look:
            found[next(reversed(found))] = said(window, look).decode()
        if hide and next(reversed(found)) == hide:
            x.XIconifyWindow(display, window, 0)
            x.XFlush(display)
        if everywhere:
            told = Message(33, 0, 1, display, window, atom(b"_NET_WM_DESKTOP"), 32, (c.c_long * 5)(0xFFFFFFFF, 2))
            x.XSendEvent(display, root, 0, 0x180000, c.byref(told))
            x.XFlush(display)
        if close:
            told = Message(33, 0, 1, display, window, atom(b"WM_PROTOCOLS"), 32, (c.c_long * 5)(atom(b"WM_DELETE_WINDOW"), 0))
            x.XSendEvent(display, window, 0, 0, c.byref(told))
            x.XFlush(display)
    x.XCloseDisplay(display)
    return found


def settled(meant):
    until(lambda: x_windows() == meant, lambda: f"{meant}, and there is {x_windows()}")


def screens(*settings):
    subprocess.run(["kscreen-doctor", *settings], check=True, timeout=10, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)


# ---- the checks


@check("zoomed windows come back where they were, start after start")
def zoomed():
    first, second = place(100, 80, 1300, 780), place(300, 200, 1270, 760)
    murci = Murci("x11", first, second)
    settled({"a.txt": first, "b.txt": second})
    # Asked together, they close one by one: the last is the one that is kept.
    for _ in range(2):
        time.sleep(1)
        x_windows(close=True)
        murci.child.wait(12)
        kept = json.loads((murci.home / "user/session/session.json").read_text())["geometry"]
        meant = {key: kept[key] if key == "maximized" else round(kept[key], 2) for key in first}
        assert meant in (first, second), f"what is kept is {kept}"
        murci.start()
        # Not by its title, which says no file until one is read.
        until(lambda: list(x_windows().values()) == [meant], lambda: f"window at {meant}, and there is {x_windows()}")
        until(lambda: "Murci" not in x_windows(), "file in it")
    murci.stop()


@check("a window left off every screen comes into sight")
def off_screen():
    murci = Murci("x11", place(9000, 7000, 1300, 780))

    def in_sight():
        return any(0 <= at["x"] < 2 * WIDE - 100 and 0 <= at["y"] < HIGH - 100 for at in x_windows().values())

    until(in_sight, lambda: f"window in sight, and there is {x_windows()}")
    murci.stop()


@check("every window says it is Murci's, and is as big as it was")
def grouped():
    murci = Murci("wayland", place(0, 0, 1300, 780), place(0, 0, 1270, 760))
    until(lambda: len(murci.told(r'set_app_id\("murci"\)')) == 2, "name in each window")
    until(lambda: set(murci.told(r"set_destination\((\d+, \d+)\)")) >= {"1300, 780", "1270, 760"}, lambda: f"right size, and there is {murci.told(r'set_destination.*')}")
    murci.stop()


@check("a file from a terminal brings the window forward")
def forward():
    murci = Murci("wayland", place(0, 0, 1300, 780), place(0, 0, 1270, 760))
    until(lambda: len(murci.told(r'set_app_id')) == 2 and murci.told(r"wl_keyboard[@#]\d+\.enter"), "window with the keyboard")
    time.sleep(1)
    # Each has a window of its own, and only one is not in front already.
    for file in murci.files:
        same(murci.launch(file, XDG_ACTIVATION_TOKEN="of-a-terminal").wait(12), 0, "what the second launch ended with")
        time.sleep(0.5)
    until(lambda: murci.told(r'\.activate\("of-a-terminal"'), "word to the compositor")
    murci.stop()


@check("the others go on while a window is hidden")
def one_hidden():
    first, second = place(100, 80, 1300, 780), place(300, 200, 1270, 760)
    for hidden in ("a.txt", "b.txt"):
        murci = Murci("x11", first, second)
        settled({"a.txt": first, "b.txt": second})
        x_windows(hide=hidden)
        time.sleep(1)
        # A new file each time: it goes to the window that is seen, and is drawn there.
        for n in range(3):
            file = murci.home / f"{n}.txt"
            file.write_text("text\n")
            begun = time.monotonic()
            same(murci.launch(file).wait(12), 0, "what the launch ended with")
            until(lambda: f"{n}.txt" in x_windows(), lambda: f"{n}.txt in a title, and there is {x_windows()}", 4)
            assert time.monotonic() - begun < 4, "it is slow with a window hidden"
        same(murci.child.poll(), None, "what Murci ended with")
        murci.stop()


@check("the title bar of the desktop is dark or light as Murci is")
def title_bar():
    for look in ("dark", "light"):
        murci = Murci("x11", place(100, 80, 1300, 780), window_decorations=True, appearance=look)
        until(lambda: set(x_windows(look=b"_GTK_THEME_VARIANT").values()) == {look}, lambda: f"{look} bar, and it is {x_windows(look=b'_GTK_THEME_VARIANT')}")
        murci.stop()


@check("a launch that waits starts an editor apart, and ends with it")
def waits():
    murci = Murci("wayland")
    murci.stop()
    waiting = murci.launch("--wait", murci.files[0])
    until(lambda: list((murci.home / "ipc").glob("w-*.sock")), "editor")
    also = murci.launch("-w", murci.files[1])
    time.sleep(2)
    same((waiting.poll(), also.poll()), (None, None), "what they ended with")
    [editor] = [int(socket.stem[2:]) for socket in (murci.home / "ipc").glob("w-*.sock")]
    assert editor not in (waiting.pid, also.pid), "the editor is the one that waits"
    os.kill(editor, 15)
    same((waiting.wait(12), also.wait(12)), (0, 0), "what they ended with")


@check("a screen changes its scale, goes away and comes back")
def screen_goes():
    murci = Murci("wayland", place(0, 0, 1300, 780))
    until(lambda: murci.told(r"set_destination\(1300, 780\)"), "window")
    entered = until(lambda: murci.told(r"wl_surface[@#]\d+\.enter\(wl_output[@#](\d+)\)"), "screen it is on")[-1]
    # KWin puts it on either, so what is done is done to both, in turn.
    since = murci.so_far()
    screens("output.1.scale.1.5", "output.2.scale.1.5")
    until(lambda: "180" in murci.told(r"preferred_scale\((\d+)\)", since), "scale of 1.5")
    until(lambda: murci.drawn(since), "frame at that scale")
    went = 0
    for screen in ("1", "2"):
        since = murci.so_far()
        screens(f"output.{screen}.disable")
        time.sleep(1.5)
        same(murci.child.poll(), None, "what Murci ended with")
        went += bool(murci.told(r"\.leave\(wl_output", since))
        screens(f"output.{screen}.enable", f"output.{screen}.scale.1")
        time.sleep(1)
    assert went, f"the screen it was on ({entered}) never went"
    same(murci.child.poll(), None, "what Murci ended with")
    since = murci.so_far()
    same(murci.launch(murci.files[1]).wait(12), 0, "what the second launch ended with")
    until(lambda: murci.told(r'set_title\("b.txt', since), "answer once the screens are back")
    until(lambda: murci.drawn(since), "frame once the screens are back")
    murci.stop()


@check("each layout writes its own, with dead keys and Compose")
def layouts():
    for display in ("wayland", "x11"):
        murci = Murci(display, place(0, 0, 900, 600))
        hand = murci.hand()
        # Us, then Spanish, Russian and us again. Menu is the Compose key, and opens no menu.
        hand.press("a", "caps", "a", "'", "e", ";", "altgr+2", "caps", "a", "caps", "a", "compose", "'", "e")
        murci.saved(hand, "aaéñ@фaé\n")
        murci.stop()


@check("Num Lock and Shift move and select nothing")
def num_lock():
    for display in ("wayland", "x11"):
        murci = Murci(display, place(0, 0, 900, 600))
        hand = murci.hand()
        hand.press("numlock", "a", "b", "kp4", "shift+kp4", "x", "numlock", "kp4", "kp4", "y")
        murci.saved(hand, "aybx4\n")
        murci.stop()


@check("what an input method or a keyboard on the screen writes")
def method():
    murci = Murci("wayland", place(0, 0, 900, 600))
    hand = murci.hand()
    hand.press("a")
    Method.ask("preedit", "ni")
    Method.ask("preedit", "nihon")
    Method.ask("commit", "日本")
    Method.ask("commit", "🙂")
    Method.ask("keysym", 0xFF08)
    Method.ask("commit", "語")
    murci.saved(hand, "a日本語\n")
    murci.stop()


@check("a tab goes to another window, and out to one of its own")
def tabs_move():
    murci = Murci("wayland", place(0, 0, 700, 500), place(0, 0, 700, 500), tabs=2, zoom=1)
    hand = murci.hand()

    def show(*meant):
        until(lambda: any(murci.shown() == sorted(one) for one in meant), lambda: f"windows of any of {meant}, and they show {murci.shown()}")

    show(["a.txt", "b.txt"])
    first, second = murci.corners(hand)
    # The first tab of one over the bar of the other, which then shows it; what was behind it is left.
    hand.drag((first[0] + 60, first[1] + 15), (first[0] + 300, first[1] + 200), (second[0] + 400, second[1] + 15), (second[0] + 380, second[1] + 15))
    show(["a1.txt", "a.txt"], ["b1.txt", "b.txt"])
    hand.drag((second[0] + 60, second[1] + 15), (second[0] + 300, second[1] + 250), (second[0] + 320, HIGH - 60))
    until(lambda: len(murci.shown()) == 3, lambda: f"a third window, and they show {murci.shown()}")
    # The one left alone in its window takes the window along.
    hand.drag((first[0] + 60, first[1] + 15), (first[0] + 300, first[1] + 200), (second[0] + 400, second[1] + 15), (second[0] + 380, second[1] + 15))
    until(lambda: len(murci.shown()) == 2, lambda: f"two windows, and they show {murci.shown()}")
    murci.stop()


# A window that is text to be dragged, and says where the pointer enters it.
TEXT_TO_DRAG = '''
import gi
gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gtk
window = Gtk.Window(title="text to drag")
box = Gtk.EventBox()
window.add(box)
box.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, [], Gdk.DragAction.COPY)
box.drag_source_add_text_targets()
box.connect("drag-data-get", lambda box, context, data, info, time: data.set_text("dragged ü", -1))
box.add_events(Gdk.EventMask.POINTER_MOTION_MASK)
box.connect("motion-notify-event", lambda box, event: print(int(event.x), int(event.y), flush=True))
window.set_default_size(400, 300)
window.show_all()
Gtk.main()
'''


@check("text dragged from another program is taken, when it is asked for")
def text_dropped():
    for display in ("wayland", "x11"):
        for wanted in (True, False):
            murci = Murci(display, place(0, 0, 700, 500), zoom=1, editor={"drag_text": wanted})
            hand = murci.hand()
            said = murci.home / "entered"
            other = subprocess.Popen([sys.executable, "-c", TEXT_TO_DRAG], env={**os.environ, "GDK_BACKEND": display}, stdout=open(said, "w"), stderr=subprocess.DEVNULL)
            try:
                time.sleep(2)
                if display == "x11":
                    x, y = (x_windows()["a.txt"][key] for key in "xy")
                else:
                    x, y = murci.corners(hand)[0]

                def source():
                    for down in range(80, HIGH, 100):
                        for along in range(60, 2 * WIDE, 150):
                            before = said.stat().st_size
                            hand.point(along, down)
                            time.sleep(0.03)
                            if said.stat().st_size > before:
                                return along + 40, down + 40
                hand.drag(until(source, "window to drag from"), (x + 300, y + 200), (x + 320, y + 210))
                time.sleep(1)
                hand.click(x + 320, y + 210)
                murci.saved(hand, "dragged ü\n" if wanted else "")
            finally:
                other.kill()
                other.wait()
            murci.stop()


@check("one minimized, the other types and draws on")
def minimized():
    murci = Murci("wayland", place(0, 0, 700, 500), place(0, 0, 700, 500), zoom=1)
    hand = murci.hand()
    until(lambda: murci.shown() == ["a.txt", "b.txt"], "both windows")
    first, second = murci.corners(hand)
    hand.click(first[0] + 700 - 67, first[1] + 17)
    until(lambda: murci.told(r"xdg_toplevel[@#]\d+\.set_minimized\(\)"), "minimized window")
    time.sleep(0.5)
    hand.click(second[0] + 200, second[1] + 300)
    since, begun = murci.so_far(), time.monotonic()
    for _ in range(20):
        hand.press("a")
    until(lambda: len(murci.drawn(since)) >= 10, "drawing of what is typed", 3)
    hand.press("ctrl+s")
    until(lambda: "a" * 20 + "\n" in [file.read_text() for file in murci.files], "text in the file", 3)
    assert time.monotonic() - begun < 4, "it is slow with a window minimized"
    murci.stop()


@check("a faster screen gets more frames")
def frames():
    screens("output.1.addCustomMode.1920.1080.144000.full", "output.2.addCustomMode.1920.1080.144000.full")
    screens("output.1.mode.1920x1080@144", "output.2.mode.1920x1080@144")
    murci = Murci("wayland", place(0, 0, 900, 600), smooth_scrolling=True, zoom=1)
    hand = murci.hand()
    murci.files[0].write_text("line\n" * 5000)
    [corner] = murci.corners(hand)
    time.sleep(1)
    hand.point(corner[0] + 200, corner[1] + 300)
    since, begun = murci.so_far(), time.monotonic()
    while time.monotonic() - begun < 2:
        hand.wheel(15)
        time.sleep(0.05)
    rate = len(murci.drawn(since)) / 2
    assert rate > 90, f"{rate:.0f} frames a second on a screen of 144"
    murci.stop()


@check("tabs change places in a window that is on every desktop")
def everywhere():
    murci = Murci("x11", place(100, 80, 900, 600), tabs=3, zoom=1)
    hand = murci.hand()
    x_windows(everywhere=True)
    time.sleep(1)
    hand.drag((160, 95), (260, 97), (300, 97))
    time.sleep(1)
    same(len(x_windows()), 1, "the number of windows")
    x_windows(close=True)
    murci.child.wait(12)
    kept = json.loads((murci.home / "user/session/session.json").read_text())
    same([pathlib.Path(tab["path"]).name for tab in kept["tabs"]], ["a1.txt", "a.txt", "a2.txt"], "the order of the tabs")


@check("IBus composes through X, and what it writes is not lost")
def xim():
    if not all(map(os.path.exists, ("/usr/bin/ibus-daemon", "/usr/share/ibus-table/tables/cangjie5.db"))):
        print("     (IBus and its table of Cangjie are not here: not tried)")
        return
    # The only kind of engine that starts with no settings service; and Wayland is not to be found.
    said = {key: value for key, value in os.environ.items() if key != "WAYLAND_DISPLAY"}
    ibus = subprocess.Popen(["ibus-daemon", "--xim", "--panel=disable", "--config=disable", "--emoji-extension=disable"], env=said, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, start_new_session=True)

    def takes(engine):
        return lambda: subprocess.run(["ibus", "engine", engine], env=said, capture_output=True, timeout=10).returncode == 0

    try:
        until(takes("xkb:us::eng"), "IBus", 15)
        # A program started as it says it is there waits in Xlib for an answer that does not come.
        time.sleep(3)
        murci = Murci("x11", place(100, 80, 900, 600), env={"XMODIFIERS": "@im=ibus"})
        hand = murci.hand()
        until(takes("table:cangjie5"), "table of Cangjie")
        # Told so before the window's own is another.
        time.sleep(2)
        hand.press("a", "space", "a", "b", "space", "l", "space")
        time.sleep(0.5)
        until(takes("xkb:us::eng"), "Latin letters")
        hand.press("o", "k")
        murci.saved(hand, "日明中ok\n")
        murci.stop()
    finally:
        os.killpg(ibus.pid, 9)
        ibus.wait()


@check("a window on a slow screen holds back none on a fast one")
def two_speeds():
    screens("output.1.addCustomMode.1920.1080.144000.full")
    screens("output.1.mode.1920x1080@144")
    murci = Murci("wayland", place(0, 0, 700, 500), place(0, 0, 700, 500), smooth_scrolling=True, zoom=1)
    for file in murci.files:
        file.write_text("line\n" * 5000)
    hand = murci.hand()
    until(lambda: murci.shown() == ["a.txt", "b.txt"], "both windows")
    corners = murci.corners(hand)
    # One to each screen, by its bar.
    for (x, y), left in zip(corners, (300, WIDE + 300)):
        hand.drag((x + 330, y + 15), (left + 330, 315))
        time.sleep(0.5)
    sides = [x > WIDE for x, _ in murci.corners(hand)]
    same(sides, [False, True], "whether each is on the second screen")
    rates = []
    for left in (300, WIDE + 300):
        hand.point(left + 200, 600)
        time.sleep(0.5)
        since, begun = murci.so_far(), time.monotonic()
        while time.monotonic() - begun < 2:
            hand.wheel(15)
            time.sleep(0.05)
        drawn = murci.told(r"(wl_surface[@#]\d+)\.commit\(\)", since)
        rates.append(max(drawn.count(one) for one in set(drawn)) / 2)
    assert min(rates) > 45 and max(rates) > 90, f"{rates} frames a second, on screens of 60 and of 144"
    murci.stop()


# ---- the screen


def inside(only):
    failed = ran = 0
    for name, run in CHECKS:
        if only in name:
            ran += 1
            begun = time.monotonic()
            try:
                run()
                print(f"ok   {name} ({time.monotonic() - begun:.0f} s)", flush=True)
            except Exception as why:  # noqa: BLE001 every check is told of
                failed += 1
                print(f"FAILED {name}: {why}", flush=True)
            subprocess.run(["pkill", "-KILL", "-f", MURCI], check=False)
    print(f"{ran - failed} of {ran} right." if ran else f"No check is called {only!r}.", flush=True)
    pathlib.Path(os.environ["ROOM"], "failed").write_text(str(failed if ran else 1))


def outside(murci, only):
    for needed in ("kwin_wayland", "Xwayland", "kscreen-doctor"):
        if not shutil.which(needed):
            raise SystemExit(f"desktop-linux: there is no {needed} here")
    room = tempfile.mkdtemp(prefix="murci-desktop-")
    me = pathlib.Path(__file__).resolve()
    try:
        # Where every Murci is run from, which is how they are found to be ended.
        shutil.copy2(murci, f"{room}/murci")
        for name in ("run", "home"):
            os.mkdir(f"{room}/{name}", 0o700)
        env = {
            "PATH": "/usr/bin:/bin", "HOME": f"{room}/home", "XDG_RUNTIME_DIR": f"{room}/run", "LANG": "C.UTF-8", "ROOM": room, "ONLY": only,
            # A bus of its own is a program SELinux keeps from starting here.
            "DBUS_SESSION_BUS_ADDRESS": "disabled:", "KWIN_WAYLAND_NO_PERMISSION_CHECKS": "1", "KSCREEN_BACKEND": "KSC_KWayland", "KSCREEN_BACKEND_INPROCESS": "1",
        }
        os.mkdir(f"{room}/home/.config")
        pathlib.Path(f"{room}/home/.config/kxkbrc").write_text("[Layout]\nUse=true\nLayoutList=us,es,ru\nResetOldOptions=true\nOptions=grp:caps_toggle,compose:menu\n")
        pathlib.Path(f"{room}/home/.config/kwinrc").write_text(f"[Windows]\nPlacement=Smart\n[Wayland]\nInputMethod={room}/method.desktop\nVirtualKeyboardEnabled=true\n")
        pathlib.Path(f"{room}/method.desktop").write_text(f"[Desktop Entry]\nType=Application\nName=Checks\nExec={sys.executable} {me} --method {room}\nX-KDE-Wayland-VirtualKeyboard=true\n")
        with open(f"{room}/kwin", "w") as log:
            subprocess.run(
                ["kwin_wayland", "--virtual", "--width", str(WIDE), "--height", str(HIGH), "--output-count", "2", "--xwayland", "--no-lockscreen", "--no-global-shortcuts", "--socket", "murci-0",
                 "--exit-with-session", f"{sys.executable} {me} --inside"],
                env=env, stderr=log, check=False)
        told = pathlib.Path(room, "failed")
        if not told.exists():
            raise SystemExit("desktop-linux: the hidden screen did not start:\n" + pathlib.Path(room, "kwin").read_text()[-2000:])
        if os.environ.get("KEEP"):
            shutil.copytree(room, os.environ["KEEP"], dirs_exist_ok=True, ignore=shutil.ignore_patterns("murci", "run", "ipc"))
        return told.read_text() != "0"
    finally:
        shutil.rmtree(room, ignore_errors=True)


if __name__ == "__main__":
    if sys.argv[1] == "--inside":
        MURCI = os.environ["ROOM"] + "/murci"
        inside(os.environ["ONLY"])
    elif sys.argv[1] == "--method":
        Method.serve(sys.argv[2])
    else:
        sys.exit(outside(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else ""))
