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
    for at, key in enumerate("nihongo"):
        if at == 3 and STALLED:
            told("covered")
            hand("cover", *c.murci.windows()[0]["box"], 1500)
            told("uncovered")
        told(f"strikes {key}")
        hand("keys", key)
        hand("keys", "wait:150")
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
def placed(left):
    fresh()
    start(geometry={"x": left, "y": TOP, "w": 800, "h": HEIGHT, "maximized": False})
    return c.murci.windows()[0]["box"]


def quick(left):
    x, y, *_ = placed(left)
    hand("mouse", f"to:{x + 330},{y + 15}", "down", f"to:{x + 342},{y + 21}", "wait:500", f"to:{x + 430},{y + 65}", "wait:200", "up")
    time.sleep(1)
    now = c.murci.windows()[0]["box"]
    return f"moved {now[0] - x},{now[1] - y}"


def by_steps(left):
    """How far the window has gone for how far the hand has."""
    x, y, *_ = placed(left)
    hand("mouse", f"to:{x + 330},{y + 15}", "down", f"to:{x + 342},{y + 21}")
    time.sleep(0.5)
    said = []
    for n in range(1, 11):
        hand("mouse", "held", f"to:{x + 342 + 9 * n},{y + 21 + 4 * n}")
        now = c.murci.windows()[0]["box"]
        said.append(f"{12 + 9 * n},{6 + 4 * n}: {now[0] - x:.0f},{now[1] - y:.0f}")
    hand("mouse", "held", "up")
    return " | ".join(said)


def everything():
    c.main()
    return "\u65e5\u672c\u8a9e"


ways = {
    0: [("new, covered", in_murci, 0, NEW, True), ("old, covered", in_murci, 0, OLD, True), ("new, whole", whole, 0, NEW, False)],
    1: [(f"{way.__name__} from {left}, load {load}", lambda way=way, left=left: way(left), load, NEW, False) for load in (0, 20) for way in (quick, by_steps) for left in (0, 60)],
    2: [("everything, load 4", everything, 4, NEW, False)],
}[FIRST]
tally = {}
end = time.monotonic() + 14 * 60
n = 0
while time.monotonic() < end:
    name, way, load, c.MURCI, STALLED = ways[n % len(ways)]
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
