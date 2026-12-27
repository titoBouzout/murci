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


def resized_then_moved():
    box = lambda: c.murci.windows()[0]["box"]
    for name, edge, by in (("resized", True, (100, 50)), ("resized, down only", True, (0, 50)), ("wide from the start", False, (100, 50))):
        fresh() if edge else start(geometry={"x": 0, "y": 60, "w": 800, "h": 560, "maximized": False})
        left, top, wide, _ = box()
        if edge:
            hand("mouse", f"to:{left + wide - 2},{top + 300}", "down", f"to:{left + wide + 98},{top + 300}", "wait:200", "up")
            print(name, "is", box(), flush=True)
        x, y = left + 330, top + 15
        child = subprocess.Popen([HAND, "mouse", f"to:{x},{y}", "down", *(word for n in range(1, 11) for word in (f"to:{x + by[0] * n / 10},{y + by[1] * n / 10}", "wait:150")), "up"])
        while child.poll() is None:
            print(name, box(), flush=True)
            time.sleep(0.2)
        time.sleep(1)
        print(name, "at last", box(), flush=True)


def dialog_of_the_system():
    child = subprocess.Popen(["osascript", "-e", 'do shell script "id -u" with administrator privileges'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    time.sleep(4)
    print([one for one in hand("windows") if one["shown"] and one["layer"] != 25])
    press("escape")
    try:
        print("said:", child.communicate(timeout=10))
    except subprocess.TimeoutExpired:
        child.kill()
        print("nothing came of it")


Path("target/desktop-mac").mkdir(parents=True, exist_ok=True)
for one in (resized_then_moved, dialog_of_the_system):
    print("==", one.__name__, flush=True)
    try:
        one()
    except Exception as why:
        print("failed:", type(why).__name__, why, flush=True)
c.stop()
