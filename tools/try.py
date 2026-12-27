"""Temporary: what the runner allows, and what is behind a failed check."""
import sys

import checks as c
from checks import *


def fresh():
    c.stop()
    for folder in (PROJECT, DROP):
        shutil.rmtree(folder, ignore_errors=True)
    (PROJECT / "inside").mkdir(parents=True)
    DROP.mkdir()
    for file in ROWS[2:]:
        write(PROJECT / file, "")
    start()


def composed():
    before = hand("layout")
    print("press and hold:", subprocess.run(["defaults", "read", "-g", "ApplePressAndHoldEnabled"], capture_output=True, text=True))
    korean, japanese = ["d", "k", "s", "s", "u", "d"], ["n", "i", "h", "o", "n", "g", "o"]
    slow = lambda keys, ms: [word for key in keys for word in (key, f"wait:{ms}")]
    for name, method, keys in (
        ("fast", "com.apple.inputmethod.Korean.2SetKorean", [*korean, "space"]),
        ("fast, twice", "com.apple.inputmethod.Korean.2SetKorean", [*korean, "space", *korean, "space"]),
        ("slow, twice", "com.apple.inputmethod.Korean.2SetKorean", [*slow(korean, 300), "space", *slow(korean, 300), "space"]),
        ("after a while", "com.apple.inputmethod.Korean.2SetKorean", ["wait:5000", *korean, "space"]),
        ("japanese", "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese", [*slow(japanese, 200), "wait:500", "space", "wait:800", "enter"]),
        ("japanese, twice", "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese", [*slow(japanese, 200), "enter", *slow(japanese, 200), "wait:500", "space", "wait:800", "enter"]),
    ):
        fresh()
        click(text())
        hand("layout", method)
        script('tell application "Finder" to activate')
        time.sleep(1)
        to_front()
        time.sleep(1)
        press(*keys)
        time.sleep(0.5)
        hand("layout", before)
        press("cmd+s")
        time.sleep(1.5)
        print(name, repr((PROJECT / "two.txt").read_text(encoding="utf8")), flush=True)


Path("target/desktop-mac").mkdir(parents=True, exist_ok=True)
for one in (composed,):
    print("==", one.__name__, flush=True)
    try:
        one()
    except Exception as why:
        print("failed:", type(why).__name__, why, flush=True)
c.stop()
