# vendor/syntect — our fork

A copy of upstream `syntect` at **master, `4aa7803`** — *not* a release; the
last one is 5.3.0 and everything below is the reason that matters — with
**five changes**, all in `src/parsing/` and one of them a five-line addition to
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

- **#664 — fall through to the parent on branch_point exhaustion.** Ready, not
  draft. Upstream measures **Java 9,774 → 1,987 assertions failing (−80%)**,
  JSP 39 → 0, Zsh 604 → 410. Java is this fork's worst offender at 22,035, and
  this is by a wide margin the largest single mover in the stack. It also
  *settles the question* `a_branch_whose_readings_run_out_still_finishes_the_line`
  deliberately hedges: the answer upstream has arrived at is rewind to the
  branch point's position and skip the same-name pattern on retry. **Start
  here.** Confirm with `make corpus LANG=Java`.
- **#675 — bypass the search cache on truncated searches at an embed/escape
  boundary.** Draft, and the one that most likely explains our Bash regression:
  its worked example *is* a Bash syntest failure, where a `done(?!cmd_char)`
  lookahead searched at the outer level with full-line text failed, was cached,
  and the cached `None` then short-circuited the clipped search inside the
  backtick embed. Truncated searches arrived with native `embed`, which is
  exactly when Bash went 12,440 → 24,284 here. **And it is the one PR in the
  stack that is about our machinery too:** change 1 puts a prefilter in front
  of both engines on the same searches this caches. Read it against
  `make corpus LANG=Bash`.
- **#648 — `captures: N` inside a lookaround, clipped to the match bounds.**
  Ready. Names **ASP 53 → 0**, C# Generics 3 → 0, Rails ERB 23 → 0. ASP joined
  our worst-offenders list in the upgrade; this is a named fix for it.
- **#673 — own beats inherited in a multi-`extends` parent merge.** Draft.
  **Markdown 31 → 1**, via `Zsh (for Markdown)` — the same definition change 5
  is about, and Markdown is our second-worst offender at 18,985. Live for us
  since `desugar.rs` was deleted and `extends` became the linker's. Distinct
  from change 5, which is about *which parent a path lookup finds*; this is
  about which of two found parents wins a clash. Neither supersedes the other.
- **#652 — a nested embed leaking scope on the outer escape's pop.** Ready.
  LaTeX 76 → 0. Embed-shaped, so worth reading with #675 and #649.
- **#653 — `apply_prototype` puts the external prototype before the target's
  main.** Ready, and a small, self-contained ordering fix with a clear
  argument: `find_best_match`'s strict `<` tie-break made the prototype lose
  every tie. HAML 65 → 0.
- **#672 — no `embed_scope_replaces` for fragment embeds.** Draft. Python
  32 → 0, and the reasoning is plain: the dedup is only correct when the embed
  enters through `main`.
- **#649, #676, #646, #665, #671, #683** — the `pop: N` + `set:`/`embed:`
  clear-scopes and meta-scope order cluster. #649 (ready, JSP 44 → 39) and
  #646 (ready, Batch File) are self-contained; the rest are draft refinements
  of the same few lines. Small numbers each. Take them as a group or not at
  all.
- **#655, #657 – #663, #666, #667, #681 – #690** — the cross-line replay and
  branch-point arbitration cluster, the deep end of the stack. Read #664, and
  then stop unless a real file needs it: #690 forces a specific Java
  `class-members` alternative on a composite discriminator that names the
  context by string, which is the shape of a fix that is still looking for its
  root cause. Nothing here is worth carrying as a patch.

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
3. Re-apply the five changes **by hand**, reading them out of this file. By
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
