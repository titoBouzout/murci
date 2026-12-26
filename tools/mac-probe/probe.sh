#!/bin/sh
# What a Mac nobody sits at allows: whether Murci's window opens there, and
# whether a script may press keys, click, and find a button by its name.
#
#   tools/mac-probe/probe.sh /where/murci/is
#
# It opens a window and types into it, so it is for GitHub's machines alone.
# Everything is printed, and nothing here fails: the answers are the point.
[ -n "$GITHUB_ACTIONS" ] || { echo "only for a runner: it takes the screen, the mouse and the keyboard" >&2; exit 2; }
murci=$1
hand=$PWD/target/probe/hand
out=$PWD/target/probe
mkdir -p "$out"
swiftc -o "$hand" "$(dirname "$0")/hand.swift" || exit 1

ask() { echo; echo "--- $*"; "$@" 2>&1; echo "=> $?"; }

ask sw_vers
ask uname -m
ask sh -c 'ulimit -n; ulimit -Hn'
ask launchctl limit maxfiles
ask sh -c 'command -v timeout; command -v gtimeout'
ask sh -c 'diskutil info / | grep -iE "personality|file system"'
ask sh -c 'cd "$(mktemp -d)" && touch a && ls A'
ask system_profiler SPDisplaysDataType
ask sh -c 'printf "%s\n" "$PATH" "$SHELL" "$TMPDIR"'
ask "$hand" allowed

work=$(cd "$(mktemp -d)" && pwd -P)
mkdir -p "$work/project" "$work/user"
echo "one" > "$work/project/a.txt"
echo "two" > "$work/project/b.txt"
MURCI_USER_DIR=$work/user MURCI_IPC_DIR=$work/run "$murci" "$work/project" "$work/project/a.txt" > "$out/murci.log" 2>&1 &
pid=$!
sleep 15
echo; echo "=== a second launch hands its file over and ends"
ask env MURCI_USER_DIR="$work/user" MURCI_IPC_DIR="$work/run" "$murci" "$work/project/b.txt"
sleep 2
ask ps -o pid,stat,rss,%cpu,command -p "$pid"
ask cat "$out/murci.log"
ask "$hand" windows "$pid"
ask screencapture -x "$out/started.png"
ask osascript -e 'tell application "System Events" to get {name, position, size} of every window of (first process whose unix id is '"$pid"')'
ask osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is '"$pid"') to true'
sleep 1
ask "$hand" names "$pid"

echo; echo "=== typed by System Events, saved with its Cmd+S"
osascript -e 'tell application "System Events" to keystroke "sys "' -e 'delay 1' -e 'tell application "System Events" to keystroke "s" using command down'
sleep 2
ask cat "$work/project/a.txt"
echo; echo "=== typed and clicked by posted events"
ask "$hand" click "$pid"
ask "$hand" type "cg "
sleep 1
ask "$hand" save
sleep 2
ask cat "$work/project/a.txt"
ask screencapture -x "$out/typed.png"

ask osascript -e 'tell application "Finder" to get name of home'
ask osascript -e 'tell application "System Events" to keystroke "q" using command down'
sleep 3
ask ps -o pid,stat,command -p "$pid"
kill "$pid" 2>/dev/null
ask find "$work/user" -type f

echo; echo "=== too much unsaved text to keep: Cmd+Q has to ask, and Escape stays"
head -c 40000000 /dev/zero | tr '\0' 'x' | fold -w 100 > "$work/project/big.txt"
mkdir -p "$work/user2"
hdiutil create -quiet -size 20m -fs HFS+ -volname from "$work/from.dmg"
mkdir "$work/from" && hdiutil attach -quiet -nobrowse -mountpoint "$work/from" "$work/from.dmg"
cd "$work/from"
MURCI_USER_DIR=$work/user2 MURCI_IPC_DIR=$work/run "$murci" "$work/project/big.txt" > "$out/second.log" 2>&1 &
pid=$!
cd "$work"
sleep 12
echo; echo "=== the disk it was started from can be ejected"
ask hdiutil detach "$work/from"
osascript -e 'tell application "System Events" to set frontmost of (first process whose unix id is '"$pid"') to true' -e 'delay 1' -e 'tell application "System Events" to keystroke "mine"' -e 'delay 1' -e 'tell application "System Events" to keystroke "q" using command down'
sleep 4
ask ps -o pid,stat,command -p "$pid"
ask screencapture -x "$out/asked.png"
osascript -e 'tell application "System Events" to key code 53'
sleep 1
ask ps -o pid,stat,command -p "$pid"
kill "$pid" 2>/dev/null
exit 0
