"""What only a Linux desktop can show: `make desktop-linux`.

    checks.py MURCI [part of a check's name]

On a screen of its own that nobody sees, KWin's `--virtual`, with settings and a
session of its own. No key or click is sent, and no picture is taken: what is
looked at is where the windows are and what Murci and the compositor say to each
other. `checks.py` starts the screen and runs itself inside.
"""

import ctypes as c
import json
import os
import pathlib
import re
import shutil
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

    def __init__(self, display, *places, **settings):
        self.home = pathlib.Path(tempfile.mkdtemp(prefix="murci-", dir=os.environ["ROOM"]))
        self.files = [self.home / name for name in ("a.txt", "b.txt")]
        for file in self.files:
            file.write_text("text\n")
        self.write("settings/settings.json", {"zoom": ZOOM, "display_server": display, **settings})
        shells = [{"active": 0, "tabs": [{"path": str(file)}], "geometry": at} for file, at in zip(self.files, places)]
        if shells:
            self.write("session/session.json", {**shells[0], "windows": shells[1:]})
        self.start()

    def write(self, name, what):
        path = self.home / "user" / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(what))

    def env(self, **more):
        return {**os.environ, "MURCI_USER_DIR": str(self.home / "user"), "MURCI_IPC_DIR": str(self.home / "ipc"), "WAYLAND_DEBUG": "1", **more}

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

    def stop(self):
        self.child.kill()
        self.child.wait()


# ---- the windows of X


def x_windows(close=False, hide=None, look=None):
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
        meant = {key: kept[key] for key in first}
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
            subprocess.run(["pkill", "-KILL", "-f", os.environ["ROOM"]], check=False)
    print(f"{ran - failed} of {ran} right." if ran else f"No check is called {only!r}.", flush=True)
    pathlib.Path(os.environ["ROOM"], "failed").write_text(str(failed if ran else 1))


def outside(murci, only):
    for needed in ("kwin_wayland", "Xwayland", "kscreen-doctor"):
        if not shutil.which(needed):
            raise SystemExit(f"desktop-linux: there is no {needed} here")
    room = tempfile.mkdtemp(prefix="murci-desktop-")
    try:
        # Where every Murci is run from, which is how they are found to be ended.
        shutil.copy2(murci, f"{room}/murci")
        for name in ("run", "home"):
            os.mkdir(f"{room}/{name}", 0o700)
        env = {
            "PATH": "/usr/bin:/bin", "HOME": f"{room}/home", "XDG_RUNTIME_DIR": f"{room}/run", "LANG": "C.UTF-8", "ROOM": room,
            # A bus of its own is a program SELinux keeps from starting here.
            "DBUS_SESSION_BUS_ADDRESS": "disabled:", "KSCREEN_BACKEND": "KSC_KWayland", "KSCREEN_BACKEND_INPROCESS": "1",
        }
        me = pathlib.Path(__file__).resolve()
        with open(f"{room}/kwin", "w") as log:
            subprocess.run(
                ["kwin_wayland", "--virtual", "--width", str(WIDE), "--height", str(HIGH), "--output-count", "2", "--xwayland", "--no-lockscreen", "--no-global-shortcuts", "--socket", "murci-0",
                 "--exit-with-session", f"{sys.executable} {me} --inside '{only}'"],
                env=env, stderr=log, check=False)
        told = pathlib.Path(room, "failed")
        if not told.exists():
            raise SystemExit("desktop-linux: the hidden screen did not start:\n" + pathlib.Path(room, "kwin").read_text()[-2000:])
        return told.read_text() != "0"
    finally:
        shutil.rmtree(room, ignore_errors=True)


if __name__ == "__main__":
    if sys.argv[1] == "--inside":
        MURCI = os.environ["ROOM"] + "/murci"
        inside(sys.argv[2])
    else:
        sys.exit(outside(sys.argv[1], sys.argv[2] if len(sys.argv) > 2 else ""))
