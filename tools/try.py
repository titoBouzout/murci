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


def word():
    for key in "nihongo":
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
    time.sleep(1)
    script('tell application "TextEdit"', "activate", "make new document", "end tell")
    time.sleep(1.5)
    take_hold(lambda: script('tell application "TextEdit" to activate'))
    word()
    time.sleep(1)
    said = script('tell application "TextEdit" to get text of front document')
    subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)
    return said


def cold():
    subprocess.run(["pkill", "-9", "-f", "Input Methods/JapaneseIM"], capture_output=True)


before = hand("layout")
told(f"methods {methods()}")
ways = [("murci", in_murci, False), ("murci cold", in_murci, True), ("textedit cold", in_textedit, True)]
tally = {}
end = time.monotonic() + 15 * 60
n = FIRST
while time.monotonic() < end:
    name, way, is_cold = ways[n % 3]
    n += 1
    print(f"== {n} {name}", flush=True)
    try:
        hand("layout", before)
        if is_cold:
            cold()
        said = way()
    except Exception as why:
        said = f"{type(why).__name__}: {why}"
    print(f"RESULT {n} {name}: {said!r} {'ok' if said == '日本語' else 'WRONG'}", flush=True)
    tally.setdefault(name, []).append(said)
hand("layout", before)
for name, said in tally.items():
    print("TALLY", name, {one: said.count(one) for one in said})
