"""Temporary: where the first keys of a word in Japanese go."""
import sys

import checks as c
from checks import *

JAPANESE = "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"
FIRST = int(sys.argv[5])


def told(what):
    print(f"    [{time.time() * 1000 % 1_000_000 / 1000:7.3f}] try: {what}", flush=True)


def methods():
    said = subprocess.run(["ps", "-axo", "pid,etime,command"], capture_output=True, text=True).stdout
    return [" ".join(line.split())[:110] for line in said.splitlines() if "Input Methods/" in line or "TextInput" in line or "imklaunch" in line]


def fresh():
    c.stop()
    for folder in (PROJECT, DROP):
        shutil.rmtree(folder, ignore_errors=True)
    (PROJECT / "inside").mkdir(parents=True)
    DROP.mkdir()
    for file in ROWS[2:]:
        write(PROJECT / file, "")


STALLED = False


def word():
    for key in "nihongo":
        told(f"strikes {key}")
        hand("keys", key)
        hand("keys", "wait:150")
        # As a machine that is late to draw, at any place of a frame.
        for _ in range(3 if STALLED else 0):
            subprocess.run(["kill", "-STOP", str(c.murci.pid)])
            time.sleep(0.35)
            subprocess.run(["kill", "-CONT", str(c.murci.pid)])
            time.sleep(0.03)
    hand("keys", "wait:1000")
    told(f"methods {methods()}")
    hand("keys", "enter")


def take_hold(front):
    hand("layout", JAPANESE)
    told(f"methods {methods()}")
    script('tell application "Finder" to activate')
    time.sleep(1)
    front()
    time.sleep(1)


def in_murci():
    fresh()
    start()
    click(text())
    take_hold(to_front)
    word()
    hand("keys", "cmd+s")
    time.sleep(1)
    return (PROJECT / "two.txt").read_text(encoding="utf8").strip()


def in_textedit():
    c.stop()
    subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)
    file = DROP / f"{time.time_ns()}.txt"
    DROP.mkdir(parents=True, exist_ok=True)
    file.write_text("")
    subprocess.run(["open", "-a", "TextEdit", str(file)], check=True)
    time.sleep(4)
    pid = int(subprocess.run(["pgrep", "-x", "TextEdit"], capture_output=True, text=True).stdout.split()[0])
    take_hold(lambda: subprocess.run(["open", "-a", "TextEdit"], check=True))
    word()
    time.sleep(1)
    said = [word for one in hand("named", pid) if one["role"] == "AXTextArea" for word in one["says"]]
    subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)
    return said[0] if said else "nothing"


def whole():
    fresh()
    start()
    c.CHECKS["Korean and Japanese are composed, and none of it is lost on the way"]()
    return "\u65e5\u672c\u8a9e"


before = hand("layout")
told(f"methods {methods()}")
NEW, OLD = c.MURCI, str(Path("target/old/release/murci").resolve())
ways = [
    ("new, stalled", in_murci, 0, NEW, True), ("old, stalled", in_murci, 0, OLD, True),
    ("new, whole, load 20", whole, 20, NEW, False), ("new, whole", whole, 0, NEW, False),
    ("old, load 20", in_murci, 20, OLD, False), ("textedit, load 20", in_textedit, 20, NEW, False),
]
first = [("first, textedit", in_textedit, 20, NEW, False), ("first, new", in_murci, 20, NEW, False), ("first, textedit", in_textedit, 20, NEW, False)][FIRST]
tally = {}
end = time.monotonic() + 22 * 60
n = 0
while time.monotonic() < end:
    name, way, load, c.MURCI, STALLED = first if n == 0 else ways[(FIRST * 2 + n) % len(ways)]
    n += 1
    print(f"== {n} {name}", flush=True)
    try:
        hand("layout", before)
        busy = [subprocess.Popen(["yes"], stdout=subprocess.DEVNULL) for _ in range(load)]
        try:
            said = way()
        finally:
            for one in busy:
                one.kill()
                one.wait()
    except Exception as why:
        said = f"{type(why).__name__}: {why}"
    print(f"RESULT {n} {name}: {said!r} {'ok' if said == '日本語' else 'WRONG'}", flush=True)
    tally.setdefault(name, []).append(said)
hand("layout", before)
for name, said in tally.items():
    print("TALLY", name, {one: said.count(one) for one in said})
