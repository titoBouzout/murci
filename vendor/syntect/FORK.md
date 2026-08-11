# vendor/syntect — our fork

A copy of upstream `syntect` at **master, `4aa7803`** — *not* a release; the
last one is 5.3.0 and everything below is the reason that matters — with
**nine changes**, all in `src/parsing/` and one of them a five-line addition to
`src/dumps.rs`. Everything else is upstream byte for byte, minus `examples/`,
`tests/`, `benches/`, `testdata/` and their `Cargo.toml` sections, which
reference test data this copy does not carry.

Upstream is MIT, © Tristan Hume and contributors —
<https://github.com/trishume/syntect>. `LICENSE.txt` is theirs.

Every change site is marked `TEXT-EDITOR FORK`, so what differs from upstream
is one `grep` away and does not depend on this file staying honest:

```sh
grep -rn "TEXT-EDITOR FORK" vendor/syntect/src/
```

`the_vendored_parser_is_still_patched` (in `src/syntax/sublime.rs`) looks for
each change by name in the file it lives in, and counts the markers. Four of
the five are invisible when they are lost — the build succeeds, the set loads,
and files simply come out coloured worse or a line costs twice what it should.
The other is not invisible at all: without it the editor hangs on a Perl file.

## What the upgrade to master took away

This fork used to carry **seven** changes. Upstream now has, natively and
better, everything that was worth carrying:

| What we had | What upstream has |
|---|---|
| `branch` / `fail`, line-local by design | #614, with cross-line backtracking (#639, #645) and `ParseLineOutput::replayed` |
| `embed`/`escape` rewritten to push + `with_prototype` | #615: native `MatchOperation::Embed`, escape found first and every other pattern's search *clipped* to it |
| `version: 2`, three behaviours, in a side table beside the dump | `SyntaxDefinition::version` read from the YAML and serialized like any other field |
| `SyntaxSetBuilder::append_linked` | nothing — and nothing needs it: every definition now arrives as YAML, so there is no already-linked set to append |
| `{{variables}}` in `first_line_match` | 6852c0a, the same one line |
| `extends` / `meta_prepend` / `meta_append`, as a build-time YAML rewrite in `desugar.rs` | #638, in the linker |

What that cost and bought, measured at the commit that did it — before
`desugar.rs` was deleted, which moved the build to 198 definitions with none
skipped: `make conformance` went from **71.9% to 77.8%** of upstream's own assertions, and from 73 files failing something to
45. Java's failures went 34,106 → 22,035, Markdown's 20,303 → 18,985, and
MySQL, TypeScript, JavaScript, Go and C++ left the worst-offenders list
outright. `make bench` went the other way: **46.1 / 44.4 / 21.6 → 51.4 / 46.4 /
37.5 µs per line** (Rust / TypeScript / HTML). HTML is where the native embed
machinery is paid for, and it is the one number here worth coming back to.

One regression inside the win, and it is written down rather than buried:
**Bash went from 12,440 failing assertions to 24,284**, and HTML, Clojure, Ruby
and ASP joined the list. Nobody has looked into why yet.

## 1. The literal prefilter — `regex.rs`

Colouring a line costs one regex search per pattern in the context stack, and a
context has tens of them. Nearly all of those searches fail, and a backtracking
engine is an expensive way to establish that a line does not contain `struct`.

`Regex` gained a `Prefilter`: the literals every match of the pattern must
begin with, taken off the pattern string by `regex-syntax` — which was already
a dependency — and searched for with `memchr` or Aho-Corasick. A pattern whose
literal is absent from the rest of the line is not searched.

It is a *necessary* condition only, so nothing it says can add a match. And it
is checked rather than argued: on a debug build, every rejection is put to the
engine it skipped, and a disagreement between `regex-syntax` and Oniguruma
about what a pattern means fails there. Around half of Sublime's patterns get
no prefilter at all — Oniguruma has lookaround, possessive quantifiers and
`\h`, and `regex-syntax` parses none of them — and that is fine: no prefilter
means the search happens, exactly as before.

A pattern `regex-syntax` cannot read at all may still *start* with one it can:
`(?=X)…` requires `X` to match at the same position, so whatever every match of
`X` begins with, every match of the whole pattern begins with. `lookahead_head`
takes that leading group out as text and the literals come off it instead.

**And only when the lookahead governs the whole pattern.** `(?=X)|Y` matches
through `Y`, which has never heard of `X`'s literals. That shipped broken for
one commit and broke Ruby, OCaml and Groovy, all of which write `(?=…)|$`:
every blank line stopped ending the context it should have ended. A `|` left at
depth zero after the group now means no prefilter.

The prefilter sits in front of *both* engines master now has — `search` gained
an `allow_empty` flag, and the not-empty variant is this pattern with
zero-width matches ruled out, so a necessary condition on one is a necessary
condition on the other.

`Regex::has_prefilter` is here for one reason and nothing in the parser calls
it: this is the change that is invisible when it breaks. If `extract` began
answering `None` for everything, every test would still pass, every file would
still be coloured correctly, and a line would quietly cost what it cost before
the fork. `a_pattern_that_can_be_prefiltered_is`, in `src/syntax/sublime.rs`,
is what would notice.

`Regex::new_unfiltered`, and its one caller in `syntax_definition.rs`, is the
other half: a backreference pattern is rebuilt at every token it is tried at,
so working out a prefilter for one costs a `regex-syntax` parse per token to
save at most a single search.

## 2. `dump_uncompressed_to_writer` — `dumps.rs`

Five lines. `dump_to_uncompressed_file` writes a `SyntaxSet` to a path; the
editor caches its merged set in one file with a fingerprint in front of the
dump, so that the two cannot be found disagreeing, and that needs somewhere to
write a dump that is not the start of a file.

## 3. The bound on a zero-width escape that will not stop firing — `parser.rs`

**Upstream master hangs the parser, forever, on a real Perl file.** Perl's POD
declares six embedded language sections gated by `escape: (?=^{{pod}})`, a
zero-width lookahead anchored to the start of a line. Against the embedded
languages' own branch points that is an unbounded cycle: an alternative fails,
the rewind restores the embed's escape, the alternative runs again, the same
zero-width escape fires at the same byte, the escape pops back without
advancing, and round again. It is upstream's issue **#650**, and their own test
harness works around it *by skipping the file*.

An editor cannot skip a file. The highlight worker would spin on a core forever
and the buffer would never colour, so this is the one change here that is not
about how well something is coloured.

`ParseState::zero_width_escape_fires` counts fires per byte of the line being
parsed; past `ZERO_WIDTH_ESCAPE_FIRE_LIMIT` (100) the escape is suppressed and
the cursor advances one character, which is exactly what the `would_loop` guard
does for the push/pop version of the same shape. Cleared per
`parse_line_inner_from`, so a cross-line replay re-entering the same offset
starts fresh, and deliberately *not* snapshotted into a `BranchPoint`: the
cycle to detect is the one a fail restores, so the count has to survive the
fail to converge.

This is upstream's diagnosis and upstream's fix, from the open PR **#692**,
taken alone — that PR sits on a chain of unmerged branches and carries one
other change, which we did not take and which is written down under “The half
of #692 we did not take” below. `syntax_test_perl.pl` goes from an infinite hang to 16,537
assertions and none failing. **It comes back out when upstream merges #692.**

## 4. A `fail` with nowhere to rewind to is a rule, not a full stop — `parser.rs`

Sublime is exact: "If a `fail` action specifies a `branch_point` that was never
pushed on the stack, or has already been popped off of it, it will have no
effect." It is the *action* that has no effect. The rule is a rule like any
other: its text is consumed, its `scope` applies, and the line carries on.

Upstream's `handle_fail` answers an unresolvable name with `Ok(false)` — which
is not "no effect", because `Ok(false)` is what `parse_next_token` returns to
say *stop parsing this line*. So a stray `fail` threw away the colouring of
everything after it on that line. CSS has one: `- match: ';'
fail: property-or-selector`, reachable outside any branch.

`ParseState::can_rewind_to` is the same test `handle_fail` makes, asked before
the rule is routed there at all — in `parse_next_token` and again in
`exec_pattern`, which is where the scopes get applied. An unresolvable `fail`
now falls through to the ordinary path, where `MatchOperation::Fail` is already
a no-op. `a_fail_for_a_branch_point_nobody_opened_has_no_effect` is the test.

Worth reporting upstream; it is not in their tracker — still not, as of the
reading below, where the place to send it is named.

## 5. `extends` resolves to the last matching path, not the first — `syntax_set.rs`

`find_parent_index` walks `path_syntaxes` looking for a path that ends with
what the child's `extends:` names, and takes the **first** it finds. Everything
else in `syntect` takes the **last**: `find_id` does, and the `name_to_index`
fallback in the same function does, because it is built by inserting every name
in order so a later definition overwrites an earlier one. Only this loop
disagreed, with itself as much as with anything else.

It costs nothing until one builder holds two copies of a package, and the
editor does exactly that: `Syntaxes::load_from` layers the user's `Packages`
folder — what *Update Sublime Syntaxes…* downloads — on top of the compiled
set. `TSX` at `<user>/Packages/JavaScript/TSX.sublime-syntax` extends several
parents; first-match found the *compiled* `JSX` for one and the user's for
another, upstream's own consistency check saw parents deriving from different
base syntaxes, and it dropped the inheritance entirely:

```
syntax 'TSX' extends parents that derive from different base syntaxes;
extends will not be applied
```

— which left every `jsx-*` context TSX inherits unresolved, and `Zsh (for
Markdown)` the same. A context the parser cannot enter is a language that
quietly stops being coloured properly, and it only happens to a user who
updated their definitions, which is the worst possible audience for a silent
failure.

`.iter().rev()`, and the child's own copy wins. Guarded by
`a_real_update_lands_a_set_that_links`, which downloads the real archive,
layers it the way the editor does and asserts on *which* references are
unresolved rather than how many.

**This one is worth sending upstream.** It is a one-line inconsistency, the
warning that fires is theirs, and nothing about it is specific to this editor.
Still absent from their tracker as of the reading below; upstream's #673 is in
this function's neighbourhood and is a different question.

## 6. `clear_scopes` comes before the meta scopes, so a `pop: N + set:` restores before it pops — `parser.rs`

Sublime documents the order, in one sentence in Meta Patterns: `clear_scopes`
"is applied before `meta_scope` and `meta_content_scope`". The parser did it the
other way round for a `set:` that unwinds more than one frame.

`push_meta_ops`'s non-initial `Set` branch counts each unwound frame's **full**
`meta_scope` + `meta_content_scope` — what those frames pushed on the way in —
and emits one compound `Pop` of the total. When the context being left has a
`clear_scopes:`, part of that total is no longer on the live stack; it is in
`clear_stack`, waiting for a `Restore` that used to be emitted *after* the Pop.
So the Pop removed that many *live* atoms and took the difference from frames
**below** the ones being unwound.

Batch File is where it shows. `cmd-set-quoted-value-inner-end` carries
`clear_scopes: 1` and fires `pop: 2, set: ignored-tail-outer`, and every
`set "var"=...` line lost `meta.command.set.dosbatch` across its trailing
content: **231 failing assertions in one file, and the whole of that language's
failures.** Fixing the order took it to 161, with no other language moving.

The `Restore` moves ahead of the `Pop` only when `set_pop_count > 1`. A plain
`set:` keeps Pop-then-Restore: there is nothing below its single frame for an
over-pop to reach, and the order is load-bearing the other way round there —
the restored atoms are meant to land *below* the target's upcoming `meta_scope`
push, which
`v2_set_to_target_with_clear_scopes_clears_parent_meta_content_scope` (the Lisp
`defun` shape) pins.

`a_pop_n_set_restores_cleared_scopes_before_it_pops` is the guard: three frames,
the innermost clearing a scope, a rule that pops two and sets a third. Without
the fix the tail comes out carrying `meta.mid` — the *popped* frame's scope —
where `meta.command`, belonging to the frame that was never popped, should be.

This is upstream's **#646**, taken alone, and it **comes back out when that
merges.**

## 7. `pop: N + push:` is a lookahead, and it was being dropped — `parser.rs`, `yaml_load.rs`, `syntax_definition.rs`

Two bugs at one rule shape, and **Sublime Text answered both of them directly**.

The loader matched `set:`, `branch:` and `embed:` after a `pop:` key and never
`push:`, so `pop: N + push: X` fell through to a bare `Pop(N)` and **the push was
silently dropped** — the parser stayed on the outer context instead of entering
the one the rule names. Four rules in the definitions we ship do it: Java's
`pop: 2 + push: annotation-parameters-body` and `pop: 1 + push:
case-label-expression`, and Python's two `pop: 2 + push:` parameter lists. That
is upstream's #667.

And the scopes differ from a `set`'s. The reference says so — "for `push`, `embed`
and `branch` actions, the pop treats the match as if it were a lookahead, which
means the match will not receive the `meta_scope` of the contexts that are
popped" — but the sentence after it, about a match receiving the `meta_scope` "of
the context being popped *and* the context being pushed", does not say which case
it belongs to. So both were **asked of ST**, with
`tools/sublime-oracle/probes/PopPush.sublime-syntax`: three frames, a `pop: 2` on
the innermost, every frame's `meta_scope` distinct so the trigger's stack names
which ones reached it.

| shape | ST says the trigger token is |
|---|---|
| `pop: 2 + push:` | `source meta.tail keyword.trigger` |
| `pop: 2 + set:` | `source meta.outer meta.mid meta.tail keyword.trigger` |

So a `push` gets the *target's* `meta_scope` and not one atom of what it unwinds;
a `set` gets every frame it unwinds plus the target. Two things follow:

- **The `set` half is what this parser already did**, which makes it evidence
  *against* upstream's **#683** — that PR takes the deeper frames off a
  `pop: N + set:` trigger, and the application keeps them.
- **The `push` half this parser had exactly inverted**: the popped frames' scopes
  on the trigger, the target's missing, and the target never entered at all.

`MatchOperation::Push` is now `Push { ctx_refs, pop_count }` — a separate variant
from `Set`, because the stack effect of the two is identical and only the trigger
token's scopes tell them apart. The unwinding for the lookahead form is emitted
in the **initial** phase, before the matched text takes its scope, where a `set`
leaves the same work until after; and the `Restore` for a cleared frame goes
ahead of the count, for the reason change 6 is about. Upstream's **#687** and
**#667** together, and both come out when they merge.

**Python 967 → 179 failing assertions.** No other language moved, and Batch File
did not: it has no `push`/`branch`/`embed` combination anywhere.

**`embed:` and `branch:` are the same rule, and are now the same code.** The
reference names all three together, and ST agrees to the atom — `efZVVV` and
`bgWQQQ` in the same probe come out `source meta.tail.embed
keyword.trigger.embed` and `source meta.tail.branch keyword.trigger.branch`.
Three sites built a synthetic **`Set`** when `pop_count > 0` (branch at exec
time, and embed and branch in `push_meta_ops`), which gave those triggers every
frame they were unwinding; all three now build a `Push` carrying the count.

**And that moved nothing at all: 2,995 failures before and after.** No definition
in the corpus exercises `pop: N + embed:` or `pop: N + branch:` in a way any
assertion notices. The change is right by the reference and by the application
and worth having in the patch, and its justification is the probe rather than a
number — which is the honest way round to say it.

`a_pop_n_push_is_a_lookahead_and_a_pop_n_set_is_not` pins all four shapes, and
it `include_str!`s **the probe file ST is given** rather than a copy of it. A
copy went stale the first time the probe grew the embed and branch shapes, and a
stale copy is the worst kind of failure here: the test asserts what ST said about
a definition it is no longer testing.

**A gap this change ran into.** Upstream's own test suite cannot run in this
copy — `testdata/` and the dev-dependencies were dropped when vendoring, so
`cargo test -p syntect` does not compile. For a change to a core variant like
`MatchOperation`, that leaves the corpus's 508,903 assertions and the fork tests
as the whole of the local coverage. It is a reason to keep the per-language
numbers in every commit, and a thing the eventual upstream patch will be tested
against properly for the first time.

## 8. A cross-line correction says which line it is for — `parser.rs`

`ParseLineOutput::replayed` carries the ops of lines the parser has already
handed back and has since decided differently about: a `fail` two lines later
rewinds to a branch point above and re-parses what was buffered. Upstream hands
those out **positionally** — the i-th entry for the i-th buffered line — and, in
the same function, *appends* a second run when a second cross-line `fail` fires
on the same `parse_line`, with the comment "in case multiple cross-line fails
fire on the same parse_line call". Both cannot be right, and #655 is the bug
report: one line's ops land on another line's text.

It is not academic. Consuming `replayed` positionally took **ShellScript from 893
failing assertions to 2,691**, off 41 corrections — each mis-placed correction
derails the stack for everything after it. Tagging each correction with the
parser's own 1-based line number takes the same corpus to **769**, and appending
becomes harmless: a later correction for a line simply replaces an earlier one,
and no consumer has to reconstruct which lines were buffered.

`flushed_ops` and `replayed` are `Vec<(usize, Vec<(usize, ScopeStackOp)>)>`, and
the line is computed where the replay happens — the current line, less the
buffered lines before it, plus the offset into that buffer.
`a_cross_line_fail_names_the_lines_it_corrects` pins it on three lines: `d` opens
a branch, `q` is buffered, `z` fails it, and the corrections must be for lines 1
and 2 and say so.

**This one is worth sending upstream on its own.** It is a better shape than
#655's fix — that one keeps the positional contract and dedups the appends, this
one removes the ambiguity — and the report writes itself, since the positional
contract and the appending comment are ten lines apart in the same file.

### And the harness now applies them

`src/syntax/conformance.rs` read `.ops` and dropped `replayed`, so every
correction was invisible and the *provisional* reading — the one the parser had
already abandoned — was what got scored. Applying them needed two passes, because
an assertion about a line cannot be evaluated while a branch opened before it is
still open, and nothing outside the parser knows when that is: the file is parsed
to the end first, then the assertions run against the ops as they finally stand.

The effect, swept a folder at a time:

| | before | after |
|---|---|---|
| the corpus | 2,995 failed, 99.41% | **1,587 failed, 99.69%** |
| PHP | 415 | **1** |
| Batch File | 161 | **0** |
| Haskell | 269 | 43 |
| JavaScript | 422 | 230 |
| Python | 179 | 46 |
| C# | 393 | 263 |
| ShellScript | 893 | 769 |
| Scala, SQL | 24, 4 | **0, 0** |

Nothing regressed, and 35 of 44 folders now pass every assertion. `make bench`
is 51.5–51.9 / 45.8–47.1 / 30.8–31.0 µs per line, unchanged.

**Batch File's 161 and Haskell's 230 were both traced, separately and before
this, to a `fail` resolving across a line boundary** — and both are now zero and
43. The conclusion those traces were heading towards ("the remaining failures are
upstream's replay cluster") was wrong in the most useful way: master computes the
corrections correctly enough, and the two things wrong were that it could not say
which line they were for and that we were not asking.

## 9. A single-context `set:` defers its Clear past the leaving meta scopes — `parser.rs`

A `set:` into a target with `clear_scopes` emits that Clear *before* the matched
text, so the trigger token sees the cleared stack. That is right when what sits on
top of the visible stack is the parent atom the Clear is meant to strip — and wrong
when the context being **left** has a `meta_scope` or `meta_content_scope` of its
own, because then those are on top and the Clear hides them instead. The
non-initial `Pop` counts from the atoms underneath, and the trailing `Restore` puts
cur's own scope back exactly where the parent's should have been.

Bash `: ~/` is the case, and ST is the oracle
(`tools/sublime-oracle/probes/bash_tilde.probe`): the `/` comes out

```
source.shell.bash meta.function-call.arguments.shell meta.string.glob.shell string.unquoted.shell
```

where this parser gave `meta.interpolation.tilde.shell` — the tilde
interpolation's own scope, left behind by the swap. The predicate is shared by
both phases, so narrowing it in the initial phase moves the Clear to the
non-initial one and nothing else has to change. Upstream's **#669**.

**ShellScript 769 → 185 failing assertions.** Nothing else moved, and Lisp's
`defun` and Makefile's `set: [value-to-be-defined, eat-whitespace-then-pop]` —
the two shapes the comments at that site warn about — stay at zero.

**Its guard is the corpus, not a unit test, and that is worth knowing.** Three
attempts at a minimal reproduction all passed *with the fix removed*: a synthetic
three-context version of the shape, `: ~/` against the real Bash definition, and
one of the corpus's own failing lines. So the bug needs more of Bash's tilde
machinery than #669's description suggests, and a test that cannot fail is worse
than none — it was deleted rather than kept. What guards this change is the named
marker in `the_vendored_parser_is_still_patched` and ShellScript's number.

## Upstream's tracker: issue #631 and the stack under it

Everything open upstream that matters to this fork is one issue and one
person's stack of pull requests under it: **#631, "Track Remaining Syntest
Failures After #630"**, opened April 2026, milestone syntect 6.0.0. #630 is
"Modern syntax definition support" — the commit that made this fork's upgrade
to master worth doing — and #631 is the list of the failure clusters #630 left
out of scope, one PR per cluster, 52 of them.

Read the issue before any of the PRs. It is the map, and it is kept current.

**Its shape is what to understand first, because it decides what taking one
costs.** The PRs are a *stack*, ordered bottom-up, each based on the one below
it, and they are cross-fork — so a PR's own diff on GitHub contains every
ancestor's commits too. #692 is +6,647/-1,016 across 15 files as GitHub shows
it, and a couple of hundred lines as a change. **Every body carries an
"isolated diff" compare link**, and that link is the change; the PR diff is the
stack. That is how change 3 above was taken alone, and it is how any of these
is read or taken.

Where the stack stands, as read on the day of writing:

- **Merged, and in this copy.** #630, then #636, #635, #638, #639, #640, #641,
  #642, #643, #644, #651, #645. `4aa7803` is the merge of #645 and was master's
  tip; nothing has merged since, so this copy is not behind.
- **Open and out of draft — #646 through #667.** Seventeen PRs, review-ready,
  the author's own numbers in each body.
- **Open and draft — #668 through #692.** Twenty-four, and the further up the
  further speculative.

### Ours comes out when theirs lands

- **#692 — the Perl hang.** Change 3 above *is* this PR's first change, taken
  alone. When it merges, delete `zero_width_escape_fires`,
  `ZERO_WIDTH_ESCAPE_FIRE_LIMIT` and the block that reads them, and check
  `TEXTEDITOR_CORPUS=Perl make conformance` still parses and still passes
  16,537 assertions. It is the top of the stack and draft, so this is not soon.
- **#650** is the issue behind it, and worth reading first: it is the clearest
  account anywhere of how `embed` escapes and branch rewinds interact.

### What is worth working on, for us

Ranked by what it is worth to this editor, not by where it sits in the stack.

**First, the correction that a full reading forced.** An earlier pass through
this list picked #664 as the place to start and read the rest as independent
reports. Both were wrong. #654 – #667 is **one chain**, and its lower half
fixes *panics* — #655 a byte-77 panic in Java, #657 an out-of-bounds panic in
Java and Markdown — while #660 notes that master (this copy) masks its own bug
behind a "Scope stack error on line 624" early bailout. Taking #664 off the top
of that would give none of its numbers, because its parents are what make the
file parse at all.

Read the chain by its running Java baseline, which is the clearest signal in
the whole issue:

| PR | Java syntest baseline | ready? |
|---|---|---|
| master (this copy) | ~18,953, behind an early bailout | — |
| #655, #657, #658, #659 | panics and Markdown LRD leaks cleared | ready |
| #660 | **18,953 → 9,956** | ready |
| #662 | 9,956 → 9,935 | ready |
| #663 | 9,935 → 9,774 | ready |
| #664 | **9,774 → 1,987** | ready |
| #665 | **1,987 → 949** | ready |
| #666, #667 | 641 → 245 | ready |
| #681 – #690 | 245 → 0, by increasingly narrow discriminators | draft |

So the ready-for-review block is Java 18,953 → 245 — and it is a chain, not a
menu. That is the single most useful fact in #631.

- **#660 — subtract `bp.pop_count` in the branch_point retain predicate.** The
  largest single mover in the stack (Java −9,000), and the mechanism is one we
  already know: a `pop: N + branch_point` snapshots `stack_depth` *pre-pop*, the
  retain predicate compares it post-pop, the fresh branch point is dropped at
  creation, and the alternative's `fail:` becomes a **no-op**. That is change 4's
  failure mode for the third time in this file, and it is the same predicate
  #692's second change fixes in `exec_escape`.
- **#664 — fall through to the parent on branch_point exhaustion.** Java
  9,774 → 1,987. It also *settles the question*
  `a_branch_whose_readings_run_out_still_finishes_the_line` deliberately hedges:
  rewind to the branch point's position and skip the same-name pattern on retry,
  so the parent context's next rule fires.
- **#665, #667** — Java −1,038 and −396. #667 is the cheapest real bug in the
  stack: the YAML loader matched `set:`, `branch:` and `embed:` after `pop:` but
  **never `push:`**, so every `pop: N + push: X` rule silently lost its push and
  left the parser on the outer context. Four rules in Java and Python. It is a
  loader fix, in `yaml_load.rs`, independent of the replay machinery above it.
- **#658, #659 — Markdown link-reference-definition leaks.** #659's symptom is
  `meta.link.reference.def.markdown` leaking past back-to-back link definitions
  and polluting **every following paragraph, code block, blockquote and
  autolink for the rest of the file**. Still the best guess at Markdown — but
  Markdown has no measured number here at all, because it cannot finish inside
  the budget, so this stays a guess until it can.
- **#655 — dedup `flushed_ops` across multi-fail `parse_line` calls.** Two
  cross-line branches failing on one line grew `flushed_ops` *by append*, so
  `ParseLineOutput::replayed` doubled. Growth by append in the replay buffer is
  worth reading against our Markdown budget overrun, which `md/syntax.md` pins
  on 60 `embed:` rules interacting with `pending_lines` and `handle_fail`
  cloning its tail on every fire. Not the same bug, adjacent machinery.
- **#675 — bypass the search cache on truncated searches at an embed/escape
  boundary.** Draft, and **no longer the thing to read first — measured, the
  reason for putting it there does not exist.** It was picked because Bash was
  the worst regression on the list and #675's worked example is a Bash failure;
  Bash is at 98.7% and most of what it fails is downstream of one bad `pop`. Its
  mechanism is still worth knowing — a full-line `None` cached at the outer
  level short-circuiting the clipped search inside a backtick embed — and it is
  still **the one PR in the stack about our machinery too:** change 1 puts a
  prefilter in front of the same searches this caches. Read it for that, not for
  Bash.
- **#648 — `captures: N` inside a lookaround, clipped to the match bounds.**
  Ready. ASP 53 → 0, C# Generics 3 → 0, Rails ERB 23 → 0. Ours are ASP 71 of
  5,606, C# 393, Rails 88 — so this is real but small, and ASP being on our
  "worst offenders" list only ever meant that most files are perfect.
- **#672 — no `embed_scope_replaces` for fragment embeds.** Draft. Python
  32 → 0, and the argument is plain: the dedup is only correct when the embed
  enters through `main`.
- **#673 — own beats inherited in a multi-`extends` parent merge.** Draft.
  Markdown 31 → 1 on *their* baseline, via `Zsh (for Markdown)` — the same
  definition change 5 is about. Live for us since `desugar.rs` was deleted and
  `extends` became the linker's. Distinct from change 5, which is about which
  parent a path lookup *finds*; this is which of two found parents wins a clash.
- **#652 — a nested embed leaking scope on the outer escape's pop.** Ready,
  LaTeX 76 → 0. **#653 — `apply_prototype` before the target's main.** Ready,
  HAML 65 → 0, and a small self-contained ordering fix: `find_best_match`'s
  strict `<` tie-break made the prototype lose every tie. **#649 — drop cur
  `meta_scope` on `pop` + `embed` match text.** Ready, JSP 44 → 39.
- **#646, #669, #670, #671, #676, #683, #684** — the `pop: N` +
  `set:`/`embed:` clear-scopes and meta-scope-order cluster: small numbers each,
  the same few lines of `push_meta_ops`, and #687 later reworks the IR under
  them. A group or nothing.
- **#655 – #663, #666, #681 – #690 — the cross-line replay arbitration
  cluster.** The deep end. #687 splits `MatchOperation::Push` into a struct
  variant and deletes #684's scope-dedup hack as no longer load-bearing, which
  says the cluster is still moving under itself; #690 forces a specific Java
  `class-members` alternative on a discriminator that matches the context **by
  name as a string**. Read #664 and #660, then stop. Nothing above #667 is
  worth carrying as a patch.

### Ours to fix, and upstream has now confirmed the diagnosis

- **#656 / #691 — the non-consuming multi-context push guard.** The reading in
  the note above is upstream's too, and **#691's body confirms both halves**:
  the guard stored `pre_push_depth + 1` for a `push:` of K contexts, and a
  multi-level pop chain can unwind `D+3 → D+2 → D` without ever visiting
  `D+1`, so it never arms and `parse_line_inner_from` — which has no outer
  iteration cap — re-enters the empty push forever. #644 (merged, in this copy)
  narrowed the *action* to `Pop(1)`, which is right for K=1 and is the second
  half of why a `Pop(3)` is not flagged. #691 widens the armed range to
  `(pre, post]` and flags any non-consuming `Pop(N)` landing back at
  `pre_push_depth`, subsuming #644.
  **Latent, and upstream says why:** every multi-push Sublime ships ends with
  `pop: 1` in the topmost context, which lands at `D+1` and trips the existing
  guard. So nothing in the corpus reaches it — but a definition in
  `<install>/user/syntaxes/` is not bounded by what Sublime ships, and this is
  an unbounded loop on the highlight worker, the one class of bug an editor
  cannot survive. It is draft and sits on top of #686 – #690, so **taking the
  isolated diff is the whole point**: it is a widening of one tuple and one
  comparison.

### The half of #692 we did not take

Change 3 is #692 "taken alone", and #692 carries **two** changes. The one we
have is the zero-width escape fire counter. The one we do not is in the same
PR: `exec_escape`'s branch-point prune retains on `bp.stack_depth <=
stack.len()`, which **falsely prunes a still-valid `pop: N + branch_point`
(N ≥ 2)** after an embed escape pops back to the alternative's frame depth, and
a later `fail` then silently does nothing. Upstream guards it with
`escape_prune_keeps_pop_n_branch_point_so_fail_still_rewinds`.

That is the same failure mode as change 4 — a `fail` that quietly stops meaning
anything — and upstream calls it latent on the current corpus. Worth taking
next to change 4 if either is ever revisited; not carried today, and this
paragraph is the record that it was a choice.

### Still not in their tracker: our two corrections

Both were searched for again, by mechanism and by function name:

- **Change 4**, a `fail` naming a branch point nobody opened being a rule
  rather than a full stop, is nowhere in the tracker. Upstream's #643 (merged)
  is the neighbouring problem — a *stale same-name* branch point in the
  fail-retry lookup — and not this one.
- **Change 5**, `find_parent_index` taking the first matching path where
  everything else in `syntect` takes the last, is nowhere either. #673 is in
  the same function's neighbourhood and is a different question, as above.

Both remain worth sending upstream, and #631 is the place to send them: the
issue asks for one cluster per PR with a minimal synthetic repro, which is what
`a_fail_for_a_branch_point_nobody_opened_has_no_effect` already is.

### Our conformance number has error bars, in both directions

Three of the stack's PRs fix upstream's *own* syntax-test harness, not the
parser, and our conformance harness is a separate implementation of the same
format that may share the bugs:

- **#654** (ready) — ST's `text_point` overflows a past-EOL column onto the
  next row, so a past-EOL assertion is about the *next line's* column. Their
  harness was testing it against the consumed `\n`. It closed 17 git-config
  and one Clojure assertion — and **Clojure is on our regression list**.
- **#674** (draft) — ST only allows assertions on comment-only lines; a
  testtoken appearing mid-code is coincidental, and treating it as an assertion
  both invents failures and pins the next real assertion to the wrong line.
- **#678** (draft) — a shebang header's tail as `testtoken_end`.

Together with **#647**, already noted below, that means some of the 22.2% we
count as failing was never asked, and some of what we count as passing was
never checked. Before chasing a language's number, check the harness agrees
about what the file is asserting.

**Ours had two failure modes of its own that were worse than any of those**,
because they were silent: a parse error discarded the whole file into `skipped`,
and a divergent scope stack failed every remaining assertion in the file. Both
are fixed (Phase 0), and the answer was that **the numbers this file quoted were
stale, not merely uncertain**: 99.23% rather than 77.8%, with Bash at 98.7%
rather than doubled, and Ruby and HTML failing nothing. The two of upstream's
harness bugs that touch us are now the *entirety* of Clojure's failures — 2
assertions, both #654 and #678 — which is as neat a confirmation of this section
as it could have got.

- **#679, #680** — dropping a Haskell file from their baseline, and pinning
  `testdata/Packages` to the `v4202` tag. Theirs, not ours: our corpus comes
  from `make syntaxes`, keyed by its own commit. But #680 says which Packages
  version every number in this stack is measured against, and it is chosen to
  sit before the C# v2 migration and the regex embed grammar — so a definition
  set newer than that is not what these PRs were tested on.

### Not ours, confirmed

- **#704 — CVE-2019-16163.** Affects `onig ^5.0` as resolved by syntect 3.x and
  4.x. We resolve onig 6.5.3 / onig_sys 69.9.3. Not affected.
- **#574 — merging two syntax sets panics.** The report adds syntaxes from
  *another* set's builder. The user-folder merge is `into_builder()` on our own
  set plus `add_from_folder`, which is the supported path. Worth re-checking if
  that merge ever starts taking definitions from a second set.
- **#297 — `ParseState` is not `Send`/`Sync` with onig.** Checkpoints are
  created and read on the highlight worker and never cross a thread. If one
  ever needs to, this is why it will not compile.
- **#623, #606 — `bincode` is unmaintained.** Every dump we read is one we
  wrote: the compiled set is rebuilt by `build.rs`, and the user's merged-folder
  cache is fingerprinted and rebuilt when it does not match. A format change
  costs a rebuild, not a compatibility problem.
- **#651** (merged, in this copy) — closing the fancy-regex / Oniguruma
  baseline gap. We build with onig, so this is upstream making the other
  backend agree with ours.

### Worth having, not urgent

- **#647 — the syntax test features of Sublime 4201+.** Our conformance harness
  recognises `@` labels and `>` references and does not check them, so a few
  thousand assertions are counted as passing that were never asked.
- **#418 — read `.tmLanguage` natively.** `bat` curates several languages that
  only exist as plists; `add_from_folder` reads `.sublime-syntax` and nothing
  else, so we skip them, as `bat` does.
- **#541, #481** — delaying `parse_regex`'s transformations, and comments in
  regexes bloating the set. Both are size and load-time, which is 8.3 ms today.

## The plan of work

Ordered, and the order is the argument. Checkboxes so the state of it is on the
file rather than in somebody's memory.

**The spine has changed, on the user's instruction: we fix these ourselves and
submit a patch upstream.** This file used to argue the opposite — that seventeen
ready PRs plus twenty-four drafts is a second fork, and that carrying a patch is
only for an editor that would otherwise hang. What changed it is that there is a
**Sublime Text on this machine**, so we are no longer guessing at what upstream
guessed at: a shape goes into `tools/sublime-oracle/probes/`, ST answers, and the
answer is ground truth for both the fix and the report. That has already
contradicted one open PR (#683) and confirmed another (#687) in a single probe.

So drift is expected and fine. What is not fine is drifting *without the
evidence*: every change from here carries the probe that produced it, the
per-language number it moved, and the `make bench` figure, so the eventual patch
is a set of claims somebody else can check.

### Phase 0 — find out what we are actually measuring

Nothing below this line should be attributed to any PR until this is done. Our
own harness has two silent failure modes and the corpus does not finish, so
three of the four numbers this fork quotes may not mean what they say.

- [x] **Stop the harness swallowing a parse error.** Was
      `state.parse_line(line, set).ok()?` — an `Err` mid-file returned `None`,
      the file landed in `report.skipped` indistinguishably from a file with no
      test header, and **every assertion it had already passed was discarded**.
      Now `Report::stopped`, with the file, the line and the error. *Nothing in
      the corpus trips it*: syntect degrades an unresolved reference to a no-op
      rather than erroring, so this closed a class of silent loss rather than a
      live one.
- [x] **Stop the harness swallowing a scope-stack error.** And writing it turned
      up that the case worth catching **is not an `Err` at all**.
      `ScopeStack::apply` reports only `NoClearedScopesToRestore`; a `Pop(n)`
      deeper than the stack is `Vec::pop` on an empty `Vec`, and a `Clear` of
      more than is there is clamped upstream on purpose. So the divergence that
      matters is *silent*, and `faithful` looks for it by comparing the count
      against the depth before applying. **Seven files diverge**, all
      `pop of N with M on the stack`.
- [x] **Then re-read the four numbers.** Swept folder by folder:
      **508,903 assertions, 3,895 failed — 99.23%**, 27 of 44 folders perfect.
      *(#654, #678 and changes 6 and 7 have since taken it to 2,995 and 99.41%, 32 of 44.)*
      Against a recorded 77.8% of 584,636. Every regression this file listed was
      an artefact of a stale measurement: **Bash and Zsh 893 of 69,270
      (98.7%)**, not 24,284 — and 599 + 294 of that 893 is downstream of three
      divergences, so 23% of every failure in the sweep is not colouring at all.
      **Ruby and HTML fail nothing. Clojure fails 2 of 8,568**, and both are
      upstream's own harness bugs (#654 and #678, one in the shebang file #678
      names). **ASP 71 of 5,606.** What actually fails: Python 967, JavaScript
      422, PHP 415, C# 393, Haskell 269, Batch File 231.
- [ ] **Decide what to do about Markdown not finishing — and Java, which is the
      same problem and was not known to be.** `syntax_test_java.java`, 11,553
      lines, is **past 280 s on its own**, so Java has no current number either;
      the other three files in its folder finish in seconds and
      `syntax_test_jsp.jsp` comes out at 44, which is upstream's figure for that
      file exactly. `md/syntax.md` §2 is the write-up and the decision is still
      the user's: fix the `embed`/`pending_lines` pathology, or bring back the
      narrow `desugar.rs` for `embed` alone.
- [x] **Only then update `md/syntax.md` §1 and §2.** Done, including the §6
      caveat that predicted all of this — "it is an expectation, not a
      measurement, and it is the first thing to settle."
- [ ] **Re-set `FLOOR`, which is now 71.0 against a real 99.41%** — a change
      could halve the colouring and pass. It needs a whole-corpus run (blocked
      on the item above), and it is asserted on narrowed runs too, where one
      folder at 96.5% is not a regression. Both halves want fixing together.
- [x] **Find out what the 33 skipped files are.** Every one carries a header
      modifier — `reindent`, `reindent-unchanged` or `partial-symbols` — so they
      are indentation and symbol tests and skipping them is correct. ST runs
      them, which is why it reports 259 files to our 199 and 20 ShellScript files
      to our 5. **ST running more files is not us measuring less**, and that
      looked like a 26-file gap until the headers were read.

### Phase 1 — the two hangs, which are the only things worth patching for

- [ ] **#691 — the non-consuming multi-push guard.** Unbounded loop, no outer
      iteration cap, reachable by a definition in `<install>/user/syntaxes/`
      which nothing bounds. Upstream confirms the diagnosis and confirms it is
      latent on the shipped corpus. Take the **isolated diff**: it widens
      `non_consuming_push_at` from `(pos, depth)` to
      `(pos, pre_push_depth, post_push_depth)` and flags any non-consuming
      `Pop(N)` landing back at `pre_push_depth`. It subsumes #644, which is in
      this copy. Mark it `TEXT-EDITOR FORK`, add it to
      `the_vendored_parser_is_still_patched`, and write the reason at the site.
- [ ] **The other half of #692.** `exec_escape`'s branch-point prune retains on
      `bp.stack_depth <= stack.len()`, falsely pruning a still-valid
      `pop: N + branch_point` (N ≥ 2), so a later `fail` silently does nothing.
      Same predicate bug as #660, same failure mode as change 4. Latent
      upstream; take it beside change 3, which came from the same PR.
- [ ] **Build a definition that reaches #691's loop** before or with it, as a
      test of ours. "Latent" is upstream's reading of *their* corpus, and the
      thing this guards is a user's own file.

### Phase 2 — what is ours to send upstream

#631 asks for one cluster per PR, with a minimal synthetic repro. Both of ours
already have one, and neither is in their tracker.

- [ ] **Send change 4** — a `fail` naming a branch point nobody opened is a
      rule, not a full stop. `a_fail_for_a_branch_point_nobody_opened_has_no_effect`
      is the repro; CSS's `- match: ';' fail: property-or-selector` is the real
      file. Note the relationship to #660 and to #692's second change: three
      predicates, one class of bug — a `fail` that quietly stops meaning
      anything.
- [ ] **Send change 5** — `find_parent_index` takes the first matching path
      where `find_id` and the `name_to_index` fallback both take the last.
      `a_real_update_lands_a_set_that_links` is the repro. Say that it is
      distinct from #673, in the same function's neighbourhood.
- [ ] **Send the `unIndentedLinePattern` spelling.** One line, found while
      compiling the `.tmPreferences` in. `MetadataItems` is
      `#[serde(rename_all = "camelCase")]` over a field spelled
      `unindented_line_pattern`, which comes to `unindentedLinePattern`; the key
      in every one of these files is `unIndentedLinePattern`, capital I.
      `KEYS_WE_USE` has it right, so the file loads and that one key is dropped
      in silence — **0 of the 145 scopes in our dump carry it**, against 59 that
      carry an increase pattern, and `ScopedMetadata::unindented_line` can never
      answer `true`. The repro is any C `Indentation Rules.tmPreferences`. Not
      patched here: the cost of not having it is that `#define FOO {` opens a
      block, which is not an editor that hangs.
- [ ] **Report the #675 / prefilter interaction** if Phase 0 confirms Bash. Our
      prefilter sits in front of the searches #675's cache is caching, and we
      have a debug assertion that puts every rejection to the engine — which is
      the machinery to *check* a cache-versus-bound bug with. That is worth
      saying on the PR whether or not we carry anything.

### Phase 3 — the upgrade, when the chain lands

Not now. #654 – #667 is where our Java and Markdown numbers are, and it is
seventeen PRs of one author's stack: it is worth an upgrade, not a port.

- [ ] **Watch for #654 – #667 merging** and re-vendor then, following "Moving
      it to a new version" below. Expect the chain, not one PR.
- [ ] **On that upgrade, drop change 3** (`zero_width_escape_fires`,
      `ZERO_WIDTH_ESCAPE_FIRE_LIMIT`) if #692 went in with it, and drop the
      #691 and #692-second-half patches from Phase 1 the same way. Check
      `TEXTEDITOR_CORPUS=Perl make conformance` still parses and still passes
      16,537 assertions.
- [ ] **Re-check change 1 against the new `search` paths.** #675 and #687 both
      move what a search is bounded by; a prefilter is a *necessary condition*
      and must stay one on both engines and on truncated searches.
- [ ] **Re-check change 5 against #673** if it lands: both are in
      `resolve_extends`, and ours may need restating rather than reapplying.
- [ ] **`make bench` and `make conformance` on that upgrade**, with before and
      after in the commit (workflow rule 5). HTML at 30.7 µs a line is the
      number to watch: it is where native `embed` is paid for.

### Phase 4 — harness parity, which is cheap and changes the number

Upstream found three bugs in their *own* syntax-test harness. Ours is a
separate implementation of the same format and has no reason to be right where
theirs was wrong.

Phase 0 turned this from a worry into a finding: **both of Clojure's two failures
are these bugs** — #654 and #678, one of them in the very shebang file #678
names — so the effect is real and measured. And it is now *settleable* rather
than argued, because there is a Sublime Text on this machine to compare against;
see the last item of Phase 5, which should come before the four below.

**Confirmed against ST, and now the cheapest real work in this file.** The sweep
puts `Clojure/tests/syntax_test_shebang.clj` at **0 failures in ST** on
byte-identical bytes, where we fail 1 — and the whole of Clojure is 2. `D` is the
same story: ST passes `syntax_test_shebang.d`, we fail 1, and #678 names D
outright. So these are not "ours might share their bug": ours *does*, twice, and
the oracle says so.

- [x] **#654 — past-EOL assertions wrap to the next line.** Done. ST was asked:
      a `^^^^` run reaching past a two-character line came back scoped as the
      comment on the line *below*, at `column - last_end`, with `last_end`
      counting the target's newline. Ours reused the target's last column, which
      is the consumed `\n`. Fixing it needed the loop to **parse before it
      asserts**, so the next line's columns exist, and to remember only the
      *first* line after a target however many assertions follow.
      **Git Formats 17 → 0 — upstream's own figure for this fix, exactly — plus
      C++ 11 → 0, Objective-C 11 → 0 and one of Clojure's two.**
- [ ] **#674 — assertions live on comment-only lines.** A testtoken appearing
      mid-code is coincidental; treating it as an assertion invents failures
      *and* pins the next real assertion to the wrong line.
- [x] **#678 — a shebang header's tail is the closing testtoken.** Done, and
      both halves of it were probed rather than believed, because they appeared to
      contradict each other: the tail `clojure` occurs *inside* the first scope
      name of the very selector it is supposed to clip. ST's answers, from four
      probe files built so that pass and fail mean different readings:
      an alphabetic tail is stripped as `-->` is; a multi-word tail (`dotnet run`)
      is **one** token, not its first word; and the clip is at the **first**
      occurrence, mangling `keyword.foo.bar` into `keyword.` — which still
      matches, and is why ST passes a file we failed. **Clojure's other failure
      and D's one.** `only` had to stop being decided by comparing the leftover
      to the token, or a clip inside a scope name turns a pure assertion line
      into "source" and every assertion after it measures the wrong line.
- [ ] **#647 — the 4201+ test features.** We recognise `@` labels and `>`
      references and do not check them, so some assertions are counted as
      passing that were never asked. Lower bound on our own honesty.

### Phase 5 — audit against what Sublime documents

Sublime documents the syntax format, and a documented rule is a thing that can
be checked one at a time without an oracle, a corpus or a copy of the app. Worth
doing, and **worth more now than it looked before Phase 0**: at 99.23% the
corpus has little headroom left to find bugs in, so the specification becomes the
next best source of them. It is also the only method that can find a bug **no
test file exercises** — which is exactly what change 4 is, found by reading the
sentence "if a `fail` action specifies a `branch_point` that was never pushed on
the stack, or has already been popped off of it, it will have no effect" and
noticing that `handle_fail` answered it with "stop parsing this line".

#### What the reference already settles, read on the day

<https://www.sublimetext.com/docs/syntax.html>, and it is worth more than the
audit-in-the-abstract this phase was written as. Four things came straight out
of it, and the first one answers the largest open question in this file.

**1. The `pop` combination rule is documented, and it is the cause of Batch
File's 81.** Verbatim, from Match Patterns:

> The `pop` key can be combined with `push`, `set`, `embed` and `branch`. When
> combined, the specified number of contexts will be popped off of the stack
> before the other action is performed. For `push`, `embed` and `branch`
> actions, the pop treats the match as if it were a lookahead, which means the
> match will not receive the `meta_scope` of the contexts that are popped. Any
> match will receive the `meta_scope` of the context being popped *and* the
> context being pushed.

So `pop: N + push:`, `+ embed:` and `+ branch:` are **lookaheads** — the matched
text does not get the popped contexts' `meta_scope` — and only `pop: N + set:`
stacks. Syntect represents all four as `Set { pop_count }`, which is precisely
#687's premise, and it means **#684's scope-dedup is a symptom fix and #687 is
the cause**. That was worked out from a symptom (a doubled
`meta.command.set.dosbatch`) and from the shape of two competing PRs; the
documentation says it outright.

The last sentence needs reading *in situ* before it is relied on — it sits next
to a build-4075 note and the summary that fetched it may have detached it from
its subsection. It reads as the `set` case, which is the coherent one.

**2. `clear_scopes` has a documented order.** From Meta Patterns: "It is applied
before `meta_scope` and `meta_content_scope`." That single sentence is the rule
the whole #646 / #665 / #671 / #683 cluster is about — every one of them is a
`Restore`, `Pop` and `Clear` emitted in the wrong order — and it is a fixed point
to check each against rather than following upstream's reasoning case by case.

**3. Version 2 is a checklist of six specified behaviours**, in Compatibility,
not the "three behaviours" this fork's history recorded: `embed_scope` stacking
with the embedded syntax's scope; `set` with `meta_content_scope`; `set` into a
target with `clear_scopes`; an embed escape match and meta scopes; multiple
target push actions with `clear_scopes`; and **capture group order** — version 1
fails to scope a lower-numbered group occurring after a higher-numbered one.
Five are behind `version >= 2` gates in `parser.rs`. The sixth is not gated at
all: `build_capture_ops` sorts by position unconditionally, so a *version 1*
definition gets version 2's behaviour here.
- [ ] **Decide whether the ungated capture order is deliberate.** The twelfth
      rule says there is one version of *ours*, but `version:` is a property of
      somebody else's file, and a v1 definition written around the documented v1
      order would be coloured differently here than in ST. One gate, or one
      comment saying why not.

**4. The 128-line rewind bound is documented**, not just an implementation
detail: "because highlighting with branches requires reprocessing an entire
branch upon each change to the document, the highlighting engine will not rewind
more than 128 lines when a fail occurs." Syntect has it, as branch-point expiry
(`parser.rs`, "Prune branch points older than 128 lines"). What it does *not*
bound is `pending_lines`, which is `md/syntax.md` §2's candidate fix for the
Markdown and Java budget overruns — and that idea now has the documentation
behind it rather than being an analogy.

#### And from the dev channel

<https://www.sublimetext.com/dev>. Three entries change what a number here means.

- **Build 4087: "Renamed TypeScript to TSX, and added a new vanilla TypeScript
  syntax."** That is the one definition of the 49 checked that is *not*
  byte-identical to ST 4206's, and therefore part of why JavaScript's 422 is not
  yet attributable. It is a rename upstream, not drift in our fetch.
- **Build 4181: "Improved performance of custom regex engine used for syntax
  highlighting."** ST does not use Oniguruma. So ST's speed is not a target
  Oniguruma can be tuned towards, and no per-line comparison against it means
  anything — worth knowing before anyone reads §13 of `md/syntax.md` as a gap to
  close.
- **Build 4173: "Improved accuracy of scope selectors."** Our selector matching
  is syntect's `ScopeSelectors`, and a difference there looks exactly like a
  colouring failure while being neither the parser nor the definition. It is the
  one part of the comparison the probes have not controlled for.
- Builds **4130** ("Added syntax-based code folding") and **4087** ("Added symbol
  indexing tests") are why the corpus carries `Fold.tmPreferences` and
  `partial-symbols` test files. Neither is ours, and it confirms the 33 files
  skipped above are skipped for the right reason.

- [ ] **Take the syntax reference a section at a time** — `match`, `push`, `pop`,
      `set`, `embed`/`escape`, `branch`/`fail`, `with_prototype`,
      `meta_scope`/`meta_content_scope`, `clear_scopes`, `captures`,
      `variables`, `contexts` inheritance — and for each statement that reads as
      a *rule*, find the code that implements it and the test that pins it. Where
      there is no test, write one from the documented sentence.
- [ ] **Quote the sentence in the test name or comment.** That is what makes it
      an audit rather than an opinion, and it is how change 4's write-up reads.
- [ ] **Send what it finds upstream**, per Phase 2. A documented rule the parser
      breaks is upstream's bug by definition, not a preference of ours.

**What it will not do is explain the 3,895 failures that are left**, and it is
worth knowing that before starting. Those are questions about *interaction
order* — when a `pop: 2 + set:` fires into a target with `clear_scopes` and a
`meta_scope`, in what order do the popped frames' meta scopes, the clear, and
the trigger token's own scope apply — and Sublime documents each feature on its
own, not the cross-product. The evidence is upstream's own PRs: #649 "ST ground
truth was probed via a minimal sublime-syntax probe", #684 "confirmed via
sublime-mcp against `syntax_test_java.java:10108`", #678 "verified empirically
against `sublime_api.run_syntax_test`", #654 "ST behaviour was confirmed via
`view.scope_name(view.text_point(row, col))`". Four separate clusters where the
documentation did not answer and the application had to be asked.

**And we can ask it: there is a Sublime Text installation on this machine**, and
plugins and `.sublime-syntax` definitions may be written for it. That removes the
argument this section used to end on — that upstream, who can probe, was the only
oracle there is — and it changes what is answerable here:

- [x] **Settle the harness against ST rather than inferring it.** Done, and it
      came out in our favour — with two caveats about this installation that are
      part of the result. `make oracle`; the numbers are below.
- [ ] **Answer the interaction-order questions with a probe.** A minimal
      definition plus `view.scope_name(view.text_point(row, col))` is how
      upstream established ground truth in #649, #654, #678 and #684. It is what
      turns "the docs are silent" from a dead end into a measurement — and it is
      the only way the failures that are *ours* rather than upstream's get
      diagnosed at all.
- [ ] **Check a suspected parser bug against ST before reporting it.** #691's
      loop is the immediate case: if ST hangs on the same definition then the
      definition is invalid, and if it does not then the guard is genuinely
      wrong. Either answer is worth having on the PR.

The ninth hard rule still holds for *our* window — nothing here drives the
user's desktop or takes a screenshot of it. Asking them to run a probe in ST is
the user doing the looking, which is what that rule reserves to them.

### What asking ST settled

`make oracle` runs `sublime_api.run_syntax_test` over every syntax test ST can
reach. **The controls come first, because without them a comparison of two
harnesses' numbers means nothing:**

- **The test files are the same bytes.** ST ships them inside its
  `.sublime-package` archives and the probe compares each against
  `.syntaxes/Tests/`; every file it could pair was identical.
- **The definitions are the same bytes.** 48 of the 49 `.sublime-syntax` files
  across the languages checked are byte-identical to ST 4206's shipped copies.
  The one that differs is `JavaScript/TypeScript.sublime-syntax`.
- **The oracle is now clean, and it took two deletions of the user's.** With the
  `Packages/CSS/CSS.sublime-syntax` override gone and the `JS Custom` package
  removed, **ST fails 3 assertions in its entire 134,226-assertion corpus** — two
  in Markdown and one in PackageDev, which is not a package we build. It was 486
  when first asked. So every failure of ours is now measured against a file the
  oracle passes.
- **Two definitions still differ from ST 4206's, and they are precisely our two
  biggest unattributed blocks.** Of 95 `.sublime-syntax` files compared, 93 are
  byte-identical; the two that are not are `JavaScript/TypeScript.sublime-syntax`
  (one line: ST `pop: 1`, ours `set: expression-begin`) and
  `C#/C#.sublime-syntax` (three: `generic_declaration`'s regex, and
  `start_char`/`other_char` written `[_[:alpha:]]` where ST has
  `[_[[:alpha:]]]`). **It is version drift, not our doing** — checked against the
  *staged* copies under `target/*/build/*/out/packages/`, which is what `syntect`
  is actually given, and they match the raw fetch exactly. Sublime 4206's
  changelog says "newly rewritten C# syntax highlighting", and our fetch is
  sublimehq master, which has moved on again since.
- [ ] **Settle C# and JavaScript by giving ST *our* definition.** The test files
      are byte-identical and the definitions are not, so neither number is
      attributable as it stands — and the probe rig already knows how to do this:
      stage the definition under `Packages/text-editor-oracle/` and point a test
      file's header at it, which is how `PopPush.sublime-syntax` is run. Same
      definition, same test file, both engines. **493 of the remaining 1,003 are
      those two languages**, so this is the largest single thing left.
- **And the CSS override is gone.** The user deleted it, which took ST's
  failures on its own corpus from **486 to 103** — confirming that 383 of them
  were that one file. What is left is 74 in the JavaScript template test, 26 in
  HTML's conflict test, 2 in Markdown and 1 in PackageDev. **ST now passes Batch
  File, Python, ShellScript, PHP, C#, Haskell, Perl, CSS and SQL completely**,
  which is every block we fail on.
- **The units are not the same, and that matters twice over.** ST counts an
  assertion *region* — a `^^^^^` run is one — where this harness counts a
  *column*, five. Our 508,903 to ST's 134,226 is that ratio, 3.79×. Upstream's
  syntest counts columns as we do ("Java syntest baseline drops 75 → 0 cols"),
  so **our numbers are comparable to theirs and neither is comparable to ST's**
  without dividing.

Then the answer, and it is not the one Phase 4 was braced for:

- **Our harness is right to skip what it skips.** The comparison first looked
  like a large gap — ST runs 20 ShellScript files where we run 5, and 26 files
  overall that we skip. Every one of them turned out to carry a header modifier:
  `reindent`, `reindent-unchanged`, `partial-symbols`. They are indentation and
  symbol tests, not scope tests, and skipping them is correct. **ST running more
  files is not us measuring less.**
- **ST fails 486 of its own 134,226 assertions**, across 16 files, and almost
  all of it is one cause: 184 + 82 in CSS, and then everything that embeds
  CSS — HTML 56 + 1, the JavaScript and TypeScript template tests 89 + 36, Go's
  template tests 7 + 6, and even Perl's 12, which are `meta.block.conflict`
  assertions inside embedded CSS in a heredoc. **This installation has a user
  override at `Packages/CSS/CSS.sublime-syntax`**, which shadows the shipped one
  the tests were written against. So CSS and anything embedding it are *not*
  authoritative here; the rest is.
- **What is left of ST's failures is single figures per file** — Haskell 1,
  JSP 1, Rails 1 and 1, Markdown 4, PHP 4 — where ours are 269, 44, 88, unknown
  and 415. Even after dividing by 3.79 those are an order of magnitude apart.

**So the 3,895 failures are ours.** Not corpus drift, not a definition we build
differently, not a harness misreading the format: ST passes, on the same bytes,
what we fail. That is the thing this phase existed to establish, and it means
every number in Phase 0 is work rather than noise.

- [x] **Batch File, diagnosed.** ST passes `syntax_test_batch_file.bat`
      completely, the definition and the test file are byte-identical to ours,
      and we fail **231** across **83 source lines** — so all of it is ours.
      Grouped by what we wrongly emit:

      | count | we emit | family |
      |---|---|---|
      | 81 | `meta.command.set.dosbatch` **twice** | #683 / #684 / #687 |
      | 55 | `string.unquoted` + `comment.line.ignored` past the value | #646 |
      | 15 | the set scope plus `keyword.operator.logical` | same as the 81 |
      | 10 | `string.unquoted` + `meta.redirection` | #646 |

      **The dominant symptom is a duplicated `meta_scope`, not #646.** A rule
      that unwinds a frame and re-states that frame's `meta_scope` in its own
      `scope:` gets both copies on the matched text. That is #684's subject, and
      #687 then *deletes* #684's dedup as no longer load-bearing by fixing the
      cause instead: Sublime documents that "for `push`, `embed` and `branch`
      actions, the pop happens first and the matched text is treated as if it
      were a lookahead", and only `pop: N + set:` is stacking. Syntect conflates
      all four as `Set { pop_count }`. **So the largest single block of failures
      in the language we understand best is a documented rule the parser does
      not follow** — which is Phase 5's method arriving at the same place from
      the other end.
- [x] **231 → 161, by the documented `clear_scopes` order.** Change 6 above.
      **And a correction: the lookahead rule is not what Batch File needed.**
      Reading the definition rather than the theory, Batch File uses `pop: 2`
      with `set:` in five rules and **no** `push`/`branch`/`embed` combination
      anywhere — so `pop: N + push:` being a lookahead cannot be its bug. It is
      the `set` ordering, which the reference settles just as plainly with
      "`clear_scopes` is applied before `meta_scope` and `meta_content_scope`".
      The lesson is the one this file keeps relearning: read the definition at
      the failing line before believing a family.
#### **`replayed` is thrown away, and it is probably most of what is left**

`ParseLineOutput` has three fields and the harness reads one:

```rust
pub struct ParseLineOutput {
    pub ops: Vec<(usize, ScopeStackOp)>,
    /// Ops for previously buffered lines that have now been corrected, in order.
    /// Non-empty only when a cross-line `fail` just resolved.
    pub replayed: Vec<Vec<(usize, ScopeStackOp)>>,
    pub warnings: Vec<String>,
}
```

`src/syntax/conformance.rs` takes `.ops` and drops `replayed` on the floor. **So
every correction a cross-line `fail` makes to a line already handed back is
invisible to the measurement**, and the harness scores the *uncorrected* reading
as a failure. `src/workers/highlight.rs` has the same gap and at least says so —
"nothing reads it yet — taking it would mean rewriting the spans of lines above
this one in the map being built, which is its own change".

**ST proves this is what is happening**, on a two-line reproduction:

| input | ST says `func` is |
|---|---|
| `data Type a = Type1 :$ Type2` + `func` | `meta.declaration.data.haskell variable.other.haskell` |
| the same, plus a following `     :: Type` | `meta.function.identifier.haskell entity.name.function.haskell` |

So ST **retroactively rewrites** the earlier line once the `::` arrives: the
`fail: declaration-type-end` in `declaration-type-variable-after` rewinds to the
branch point on the *previous* line and takes `immediately-pop2`. And our parser
agrees with ST on the first case exactly — which means the two-line behaviour is
right and only the correction is missing.

**That reframes the remaining count.** Haskell's 230 data-declaration failures
and Batch File's 161 are both this, and both were traced to a `fail` that resolves
across a line boundary. It is not upstream's replay cluster that is wrong for us
— master computes the corrections and hands them over. **We do not apply them.**

- [x] **Consume `replayed` in the conformance harness.** Done, and it needed a
      parser change to be *possible* — see change 8. **2,995 → 1,587 failures,
      99.41% → 99.69%.**
- [x] **ShellScript, and the divergence with it.** Applying the corrections made
      `syntax_test_scope.bash:4911`'s over-pop go away on its own — it was an
      artefact of the uncorrected reading, which is why the ordering fix tried
      against it never worked. Then change 9 took the rest: **893 → 769 → 185**,
      and **no file in the corpus diverges any more.**
- [ ] **What is left is 1,003**, and the shape of it has changed: no artefacts, no
      divergences, and ST passing everything it is asked. C# 263 and JavaScript
      230 are the two whose definitions differ from ST's and are not attributable
      until that is settled (above). The rest is **ShellScript 185, Rails 88,
      LaTeX 76, ASP 71, Python 46, Haskell 43**, and none of those has been looked
      at since the corrections landed.
- [ ] ~~Consume `replayed` in the conformance harness, and measure again before
      anything else.~~ This is Phase 0's lesson for the third time: the number is
      not what it looks like. The work is real — assertions about a line cannot be
      evaluated until the parser has stopped buffering it, so the harness has to
      hold pending lines and re-derive their columns when a correction arrives,
      which is what upstream's own syntest does (#659 is about exactly those
      buffered snapshots). Expect the remaining 2,995 to fall a long way.
- [ ] **Then decide about the editor**, which has the same gap by choice. A branch
      that resolves across a line boundary colours as it did before the upgrade;
      applying `replayed` means rewriting spans of lines already in the map. That
      is a real editor bug with a real cost, and it should be judged against a
      number rather than left as a note in a comment.

#### Batch File's remaining 161, traced to the construct

Not #684. `meta.command.set.dosbatch` comes from **one** `meta_scope:` in the
whole definition, and no rule's `scope:` re-states it — so a rule duplicating an
atom it unwinds, which is #684's premise, cannot be what doubles it here.

Traced by parsing the corpus file line by line and asking when the atom is first
on the stack twice: **line 4214**, at the `set` keyword — meaning it was *already*
there from an earlier line. The earliest line that keeps it without a
continuation is **4204**, and the construct is a line continuation:

```
   set "foo=b"ar^
   b)az & echo !foo"
```

The `^` continues the command; on the next line the `&` at column 8 must end it,
and everything after is a new command (`meta.command.echo`). We keep
`meta.command.set` to the end of the line and into the next. The line above it in
the corpus is the same shape with one more quote — `b)a"z` — where the `&` *is*
inside a string and correctly does not end the command, so the two differ only by
quote parity.

**That machinery is `cmd-set-quoted-value-inner`, and it drives the distinction
with a `fail:`** — a branch point, across lines. So Batch File's remainder is in
the cross-line branch replay cluster (#655 – #663, #681 – #690), which this file
already records as the deep end and as still moving under itself. It is not a
good place to invent a fix, ST or no ST: the state that has to be right is a
replay of a buffered line.

- [ ] **Leave Batch File's 161 until the replay cluster settles**, and read #657
      and #659 first if it is picked up — both are about a branch created during a
      replay of a *past* line, which is exactly the shape here.

#### ShellScript's 893, and a refuted fix

23% of the corpus's remaining failures are in two files, and both are
`Report::diverged` — the harness's own scope stack stops agreeing with the parser,
after which every assertion in the file is measured against the wrong scopes.
Localised exactly. `Bash/tests/syntax_test_scope.bash:4911`, a brace expansion
split over two lines:

```
: {foo\
bar,baz}
```

The first line emits a `Clear(TopN(1))`. At the end of the second, from a stack
three deep, the ops come out

```
@8 Pop(2)   Restore   Pop(2)   Pop(1)   <- one pop too many
```

**The obvious fix is not the fix.** By change 6's rule — `clear_scopes` is applied
before the meta scopes — the deeper-frame `Restore` in the `MatchOperation::Pop`
arm looks misplaced: it is emitted *after* that frame's `Pop`s, which count what
the frame pushed before anything was cleared. Moving it ahead of them **took
ShellScript 893 → 897 and left the divergence exactly where it was**, so it was
reverted. The argument is sound and this is not where it applies; the `Clear` on
line 4910 belongs to a frame that a *different* rule pops (the `Pop(3)` at byte 3
of 4911), so its `Restore` never pairs with the unwinding that over-pops.

- [ ] **Find which rule owns that `Clear`.** The op dump above is the whole of
      what is known; the next step is which context each of those four pops
      belongs to, which means printing the stack's context names beside the ops
      rather than just the counts.
- [ ] **And fix the divergence before trusting the 893.** 599 of Zsh's and 294 of
      Bash's failures are downstream of three ops. The real colouring error in
      those two files is unknown and probably small.

- [ ] **The remaining 161 are a different family.** 101 of them want
      `- meta.command` and get it anyway, **81 of those with the atom pushed
      twice** — so `meta.command.set.dosbatch` is both surviving a pop it should
      not and being re-stated. That is #683 (pop the deeper frames' meta_scope
      before the trigger token sees its scope) and #684 (collapse a rule `scope:`
      that re-states a meta_scope it is unwinding), with #687 deleting #684 in
      favour of the lookahead rule. **Here the lookahead rule does matter** — for
      the *other* languages in that cluster, and possibly for what re-pushes the
      atom here.
- [x] **The lookahead rule itself.** Change 7 above. **Python 967 → 179.** Java
      is the other language with these rules and still has no number until the
      budget question is settled.
- [x] **`embed:` and `branch:` too.** Probed first, then changed; both match ST.
      **No corpus movement** — nothing shipped exercises them — so this one is in
      the patch on the strength of the probe alone.
- [x] **Probe the one thing the sentence leaves open.** Answered: it is the
      `set` case, and it means every frame the set unwinds plus the target. See
      change 7 — and it is what contradicts #683.
- [ ] **Probe whether ST collapses a rule `scope:` that re-states an atom it is
      unwinding**, which is #684's premise and the remaining half of Batch File's
      161. The shape is the one above plus a `scope:` on the trigger that leads
      with the popped frame's `meta_scope`: what "the `meta_scope` of
      the context being popped *and* the context being pushed" means for `set`,
      where both are on the trigger token. `pop: 2 + push:` against
      `pop: 2 + set:`, each re-stating the popped frame's `meta_scope`, and
      `view.scope_name` on the trigger token. That separates #683 from #687,
      which the documentation does not.
- [ ] **Then Python's 967**, the largest block, which appears nowhere in #631's
      stack — upstream's Python work is #672, claiming 32 → 0. Ours to diagnose,
      and now diagnosable.

### Two things about this installation, for whoever asks it next

- **`ignored_packages` decides what ST can be asked**, and it is the user's
  setting. This one ignored 31 packages; 28 were languages, including most of
  the ones we fail on, and with them ignored the sweep saw 155 test files rather
  than 259 — Clojure, Java, C#, Haskell and ASP simply absent. The user
  re-enabled the 28 languages; `DocBlockr`, `T800` and `Vintage` stay ignored,
  Vintage especially, since loading it would change their keys. The original
  list is worth restoring when this is done.
- **A package override silently replaces a shipped syntax.** `Packages/CSS/`
  holds one file, `CSS.sublime-syntax`, and it is why ST fails its own CSS
  tests here. Any answer about CSS, or about a language that embeds CSS, has to
  account for it — moving it aside is the user's call, not the probe's.

### Phase 6 — deliberately not doing

- [ ] Nothing to do; here so it is not rediscovered. **The replay arbitration
      cluster** (#655 – #663, #666, #681 – #690) is not ours to carry: #687
      deletes #684's hack as no longer load-bearing and #690 discriminates on a
      context's name as a string, so it is still moving. **#679 and #680** are
      upstream's own test data — but #680 pins Packages at `v4202`, deliberately
      before the C# v2 migration and the regex embed grammar, which is the
      version every number in this stack is measured against and not
      necessarily what `make syntaxes` fetches. **#704, #574, #297, #623,
      #606** stay as recorded above. **#418, #541, #481** stay wanted and not
      urgent.

## Moving it to a new version

1. Clone upstream, copy `src/`, `assets/`, `Cargo.toml`, `Readme.md`,
   `CHANGELOG.md`, `DESIGN.md` and `LICENSE.txt` over `vendor/syntect`, and
   drop the `[dev-dependencies]` and `[[bench]]` sections from its
   `Cargo.toml`. Keep `assets/`: `default-syntaxes` includes it.
   **Do not `git add` the folder wholesale.** `vendor/syntect/target/` is a
   cargo build directory that the root `.gitignore` does not cover, and a
   `git add -A vendor/syntect` sweeps several hundred fingerprint files into
   the commit. Name what changed.
2. Add back to its `Cargo.toml`: `memchr` and `aho-corasick` as optional
   dependencies, both in the `parsing` feature.
3. Re-apply the nine changes **by hand**, reading them out of this file. By
   hand on purpose: a stored patch that applies cleanly to a function upstream
   has rewritten is worse than a quarter of an hour of reading it.
4. `cargo test`, which runs `the_vendored_parser_is_still_patched` and — because
   a debug build has the assertion in it — the prefilter against the engine, on
   every line every test parses.
5. `make bench`, and say in the commit what a line costs before and after.
   `make conformance` as well, and **run it before you trust the build**: it is
   what found the Perl hang, and a parser that hangs looks exactly like a
   parser that is slow until you time it.
6. `make clipboard` afterwards, and say in the commit which commit it moved
   from and to.
