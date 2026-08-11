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
taken alone — that PR sits on a chain of unmerged branches and carries several
other changes. `syntax_test_perl.pl` goes from an infinite hang to 16,537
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

Worth reporting upstream; it is not in their tracker.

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

## Upstream's tracker: what to review and confirm

Read on the day of writing; every one of these was **open**. The point of the
list is that the fork's two corrections came out of it and there is more in
there — this is a place to look before writing anything new, not a backlog.

Nothing below is a change we have made. Each says what to confirm.

### Confirm on the next upgrade — ours comes out when theirs lands

- **#692 — the Perl hang.** Change 3 above *is* this PR, taken alone. When it
  merges, delete `zero_width_escape_fires`, `ZERO_WIDTH_ESCAPE_FIRE_LIMIT` and
  the block that reads them, and check `TEXTEDITOR_CORPUS=Perl make conformance`
  still parses and still passes 16,537 assertions.
- **#650** is the issue behind it, and worth reading first: it is the clearest
  account anywhere of how `embed` escapes and branch rewinds interact.

### Probably ours to fix — a hang we can reach, and did not use to be able to

- **#656 / #691 — the non-consuming multi-context push guard.** This was
  checked against the *old* fork and correctly dismissed: with only `pop: true`
  the guard's `self.stack.len() + 1` is right, because it should arm on the pop
  that returns to the pre-push depth, not on the first of K.
  **Master changed that and nobody re-checked.** It has `MatchOperation::Pop(usize)`,
  and:
  - the guard still stores `self.stack.len() + 1` and arms only at exactly that
    depth, so a `pop: 3` from `D+3` lands at `D` and is never armed;
  - the action is gated on `matches!(op, MatchOperation::Pop(1))`, so a
    `Pop(3)` at the armed depth is not flagged either.

  `parse_line_inner_from` has no outer iteration cap, so that is an unbounded
  loop — the same class of bug as #650, which an editor cannot survive.
  **Latent, not live:** 220 files of upstream's corpus parse without hanging,
  so nothing Sublime ships reaches it today. But 22 of their definitions use
  `pop: 2`/`3`/`4` — CSS, JavaScript, Markdown, Bash, C++, Java, Python among
  them — and a definition of the *user's* is not bounded by what upstream
  ships. Confirm with a definition built for it before deciding.

### Worth reading against our own regressions

The upgrade left Bash at 24,284 failing assertions where it had 12,440, and put
HTML, Clojure, Ruby and ASP on the worst-offenders list. Nobody has looked into
why. These are open PRs on exactly the machinery that changed, and any of them
could be the answer — confirm against `TEXTEDITOR_CORPUS=<language>` before
believing it:

- **#675** — the search cache on *truncated* searches at an embed/escape
  boundary. Truncated searches are new with native `embed`, they interact with
  our prefilter, and Bash and HTML are embed-heavy. Read this one first.
- **#652** — a nested embed leaking scope on the outer escape's pop.
- **#649**, **#672** — `pop` + `embed`, and `embed_scope` on fragment embeds.
- **#676** — a non-topmost `set` target's `clear_scopes` at the trigger
  position; the old fork measured this shape at ~600 assertions.
- **#664** — what should happen when a branch point's alternatives run out.
  Our `a_branch_whose_readings_run_out_still_finishes_the_line` deliberately
  asserts only what holds under any of the three readings on offer, because
  this is unsettled upstream.
- **#673** — which parent wins a clash in a multi-`extends` merge. This is live
  for us now: `extends` is the linker's since `desugar.rs` was deleted.
- **#653**, **#648** — `apply_prototype` ordering, and `captures: N` inside a
  lookaround.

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
3. Re-apply the four changes **by hand**, reading them out of this file. By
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
