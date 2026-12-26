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
if command -v timeout >/dev/null; then
	timeout "$budget" "$@"
else
	# A Mac comes with perl and no `timeout`. As there, the whole group is stopped.
	perl -e '
		my $budget = shift;
		defined(my $child = fork) or die "fork: $!\n";
		if (!$child) { setpgrp; exec { $ARGV[0] } @ARGV or do { warn "$ARGV[0]: $!\n"; exit 127 } }
		my $stop = sub { kill TERM => -$child; exit shift };
		$SIG{ALRM} = sub { $stop->(124) };
		$SIG{INT} = sub { $stop->(130) };
		$SIG{TERM} = sub { $stop->(143) };
		alarm $budget;
		waitpid $child, 0;
		exit($? & 127 ? 128 + ($? & 127) : $? >> 8);
	' "$budget" "$@"
fi
status=$?
if [ "$status" -eq 124 ]; then
	echo "*** $label exceeded ${budget}s and was stopped." >&2
	echo "*** That is a hang until proven otherwise: find out what is wrong" >&2
	echo "*** before raising the budget. See AGENTS.md, 'the corpus has a budget'." >&2
fi
exit $status
