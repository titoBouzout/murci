# vendor/syntect — our fork

A copy of upstream `syntect` at **master, `4aa7803`** — *not* a release; the
last one is 5.3.0 and everything below is the reason that matters — with
**four changes**, all in `src/parsing/` and one of them a five-line addition to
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
each change by name in the file it lives in, and counts the markers. Three of
the four are invisible when they are lost — the build succeeds, the set loads,
and files simply come out coloured worse or a line costs twice what it should.
The fourth is not invisible at all: without it the editor hangs on a Perl file.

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

What that cost and bought, measured: `make conformance` went from **71.9% to
77.8%** of upstream's own assertions, and from 73 files failing something to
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

## Moving it to a new version

1. Clone upstream, copy `src/`, `assets/`, `Cargo.toml`, `Readme.md`,
   `CHANGELOG.md`, `DESIGN.md` and `LICENSE.txt` over `vendor/syntect`, and
   drop the `[dev-dependencies]` and `[[bench]]` sections from its
   `Cargo.toml`. Keep `assets/`: `default-syntaxes` includes it.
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
