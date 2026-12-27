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


KOREAN, JAPANESE = "com.apple.inputmethod.Korean.2SetKorean", "com.apple.inputmethod.Kotoeri.RomajiTyping.Japanese"
slow = lambda keys, ms: [word for key in keys for word in (key, f"wait:{ms}")]
WORDS = (
    ("korean", KOREAN, ["d", "k", "s", "s", "u", "d", "space", "d", "k", "s", "s", "u", "d", "space"]),
    ("japanese", JAPANESE, [*slow("nihongo", 200), "wait:500", "space", "wait:800", "enter"]),
)


def in_textedit():
    before = hand("layout")
    for name, method, keys in WORDS:
        subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)
        time.sleep(1)
        script('tell application "TextEdit"', "activate", "make new document", "end tell")
        time.sleep(2)
        hand("layout", method)
        script('tell application "Finder" to activate')
        time.sleep(1)
        script('tell application "TextEdit" to activate')
        time.sleep(1)
        press(*keys)
        time.sleep(0.5)
        print("TextEdit", name, repr(script('tell application "TextEdit" to get text of front document')), flush=True)
        hand("layout", before)
    subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)


def in_murci():
    before = hand("layout")
    for is_switched in (True, False):
        for name, method, keys in WORDS:
            fresh()
            click(text())
            hand("layout", method)
            if is_switched:
                script('tell application "Finder" to activate')
                time.sleep(1)
                to_front()
            time.sleep(1)
            print("--", name, is_switched, flush=True)
            press(*keys)
            time.sleep(0.5)
            hand("layout", before)
            press("cmd+s")
            time.sleep(1.5)
            print("murci", name, is_switched, repr((PROJECT / "two.txt").read_text(encoding="utf8")), flush=True)


Path("target/desktop-mac").mkdir(parents=True, exist_ok=True)
for one in (in_textedit, in_murci):
    print("==", one.__name__, flush=True)
    try:
        one()
    except Exception as why:
        print("failed:", type(why).__name__, why, flush=True)
c.stop()
