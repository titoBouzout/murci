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
    ("korean, left in the middle", KOREAN, ["d", "k", "s", "space", "d", "k", "s"]),
    ("japanese", JAPANESE, [*slow("nihongo", 200), "wait:1000", "space", "wait:2000", "enter", "wait:1000"]),
    ("japanese, left in the middle", JAPANESE, [*slow("nihongo", 200), "wait:1000"]),
)


def in_textedit():
    before = hand("layout")
    subprocess.run(["defaults", "write", "com.apple.TextEdit", "RichText", "-int", "0"])
    for name, method, keys in WORDS:
        subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)
        time.sleep(1)
        file = PLACE / "edit.txt"
        file.write_text("")
        subprocess.run(["open", "-a", "TextEdit", str(file)], check=True, timeout=30)
        time.sleep(4)
        pid = subprocess.run(["pgrep", "-x", "TextEdit"], capture_output=True, text=True).stdout.split()[0]
        front = lambda: script(f'tell application "System Events" to set frontmost of (first process whose unix id is {pid}) to true')
        front()
        time.sleep(1)
        hand("layout", method)
        script('tell application "Finder" to activate')
        time.sleep(1)
        front()
        time.sleep(1)
        press(*keys)
        time.sleep(0.5)
        hand("layout", before)
        time.sleep(0.5)
        press("cmd+s")
        time.sleep(2)
        print("TextEdit", name, repr(file.read_text(encoding="utf8")), flush=True)
    subprocess.run(["killall", "-9", "TextEdit"], capture_output=True)


def in_murci():
    before = hand("layout")
    for how in ("", "zero", "warm"):
        for name, method, keys in WORDS:
            fresh()
            start(env={"MURCI_TRY": how})
            click(text())
            hand("layout", method)
            script('tell application "Finder" to activate')
            time.sleep(1)
            to_front()
            time.sleep(1)
            print("--", name, how, flush=True)
            press(*keys)
            time.sleep(0.5)
            print("   layout", flush=True)
            hand("layout", before)
            time.sleep(0.5)
            press("cmd+s")
            time.sleep(1.5)
            print("murci", how, name, repr((PROJECT / "two.txt").read_text(encoding="utf8")), flush=True)


Path("target/desktop-mac").mkdir(parents=True, exist_ok=True)
for one in (in_textedit, in_murci):
    print("==", one.__name__, flush=True)
    try:
        one()
    except Exception as why:
        print("failed:", type(why).__name__, why, flush=True)
c.stop()
