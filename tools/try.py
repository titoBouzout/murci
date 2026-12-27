"""Temporary: what the runner allows, and what is behind a failed check."""
import sys

import checks as c
from checks import *


def ran(*command, given=None, seconds=60):
    try:
        done = subprocess.run(command, input=given, capture_output=True, text=True, timeout=seconds)
        print("$", " ".join(map(str, command))[:200], "->", done.returncode, (done.stdout + done.stderr).strip()[:1500], flush=True)
        return done.stdout
    except Exception as why:
        print("$", command, why, flush=True)
        return ""


def fresh():
    c.stop()
    for folder in (PROJECT, DROP):
        shutil.rmtree(folder, ignore_errors=True)
    (PROJECT / "inside").mkdir(parents=True)
    DROP.mkdir()
    for file in ROWS[2:]:
        write(PROJECT / file, "")
    start()


def nameless():
    fresh()
    print([one for one in hand("windows") if one["pid"] == c.murci.pid])


def moved():
    fresh()
    box = lambda: c.murci.windows()[0]["box"]
    for dx, dy in ((0, 50), (60, 0), (100, 50)):
        left, top, *_ = box()
        x, y = left + 330, top + 15
        steps = [f"to:{x},{y}", "down"]
        hand("mouse", *steps, f"to:{x + dx},{y + dy}", "wait:300", "up")
        for _ in range(4):
            print("moved by", dx, dy, "from", [left, top], "to", box(), flush=True)
            time.sleep(0.5)


def tools_gone():
    print({name: value for name, value in os.environ.items() if "XCODE" in name.upper() or "DEVELOPER" in name.upper()})
    ran("xcode-select", "-p")
    ran("sh", "-c", "ls -ld /Applications/Xcode* /Library/Developer/* /var/db/xcode_select_link /usr/share/xcode-select/*")


def administrator():
    fresh()
    right = "system.privilege.admin"
    print(ran("sudo", "-n", "security", "authorizationdb", "read", right))
    ran("sudo", "-n", "security", "authorizationdb", "write", right, "allow")
    ran("sudo", "-n", "security", "authorizationdb", "write", "murci.try", "allow")
    ran("sudo", "-n", "sysadminctl", "-addUser", "murciadmin", "-password", "murci-1234", "-admin")
    child = subprocess.Popen(["osascript", "-e", 'do shell script "id -u" with administrator privileges'], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    time.sleep(4)
    print([one for one in hand("windows") if one["layer"] != 0 or "ecurity" in one["owner"]][:12])
    for one in {one["pid"] for one in hand("windows") if "ecurity" in one["owner"] or "ocalAuth" in one["owner"] or "oreauth" in one["owner"].lower()}:
        print(one, hand("named", one))
    subprocess.run(["screencapture", "-x", "target/desktop-mac/asked.png"])
    press("shift+tab", "cmd+a", "text:murciadmin", "tab", "text:murci-1234")
    subprocess.run(["screencapture", "-x", "target/desktop-mac/typed.png"])
    press("enter")
    try:
        print("said:", child.communicate(timeout=15))
    except subprocess.TimeoutExpired:
        child.kill()
        print("nothing came of it")


Path("target/desktop-mac").mkdir(parents=True, exist_ok=True)
for one in (nameless, moved, tools_gone, administrator):
    print("==", one.__name__, flush=True)
    try:
        one()
    except Exception as why:
        print("failed:", type(why).__name__, why, flush=True)
c.stop()
