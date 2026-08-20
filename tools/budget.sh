#!/bin/sh
# Run a command under a time budget, and say which happened.
#
#   tools/budget.sh <seconds> <label> <command...>
#
# Every long target in the Makefile goes through this, so that nothing this
# repository can be asked to run is unbounded. A command that hangs — a parser
# pathology, a build waiting on a lock, a test waiting on something that will
# never arrive — stops at the budget with a message naming the variable that
# sets it, instead of holding a terminal (or an agent's shell) open forever.
#
# `timeout` answers 124 when *it* stopped the command. Anything else is the
# command's own exit status and is passed through untouched: a budget that
# reported every failure as "too slow" would be worse than no budget at all.
budget=$1 label=$2
shift 2
timeout "$budget" "$@"
status=$?
if [ "$status" -eq 124 ]; then
	echo "*** $label exceeded ${budget}s and was stopped." >&2
	echo "*** That is a hang until proven otherwise: find out what is wrong" >&2
	echo "*** before raising the budget. See CLAUDE.md, 'the corpus has a budget'." >&2
fi
exit $status
