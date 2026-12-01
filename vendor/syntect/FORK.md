# vendor/syntect — our fork

A copy of upstream `syntect` at **master, `4efbec1`** — *not* a release; the
last one is 5.3.0 — with **forty-three changes** — all in `src/parsing/` bar two: a
five-line addition to `src/dumps.rs`, and the selector grammar in
`src/highlighting/selector.rs`. Everything else is upstream byte for
byte, minus `examples/`, `tests/`, `benches/`, `testdata/` and their
`Cargo.toml` sections, which reference test data this copy does not carry.

Upstream is MIT, © Tristan Hume and contributors —
<https://github.com/trishume/syntect>. `LICENSE.txt` is theirs.

Every change site is marked `MURCI FORK`, so what differs from upstream
is one `grep` away and does not depend on this file staying honest:

```sh
grep -rn "MURCI FORK" vendor/syntect/src/
```

`the_vendored_parser_is_still_patched` (in `src/syntax/sublime.rs`) looks for
each change by name in the file it lives in, and counts the markers. Most of
them are invisible when they are lost — the build succeeds, the set loads, and
files simply come out coloured worse or a line costs twice what it should.

**What the fork is, in one sentence, because the copy of this list in
`CLAUDE.md` went stale and will again:** upstream's **master**, not a release,
with the changes below — forty-three of them at the last count, of which three
are the difference between an editor and an editor that hangs or falls over, one
is what a line of colouring costs, and the rest are what a definition is supposed
to produce.
Every change site is marked `MURCI FORK`; grep is the diff, and the count
here is the only place worth keeping one.

**This file is the fork's definition and its open work, not its history.** What
each change is and why is below, because a re-vendor re-applies them by reading
it (workflow rule 5). What was investigated and settled on the way is in the
commits; it has been cut from here as it landed, and should keep being cut.

**Where the number stands:** the corpus runs **whole**, in 37 seconds, and
**every assertion in it passes** — 586,958 of 586,958, every folder, all 208
files, with **nothing diverging from the parser's scope stack**. The last
divergence was `Regular Expressions`' `syntax_test_regexp.re` — 18 ops at
`dea6ab9`, 3 after change 21, 4 after change 22, 0 after change 23, which is the
bug all of them were circling: a `pop: N + set:` unwinding the frames under the
one it replaces in a single `Pop` that cannot express a `clear_scopes` in the
middle of them.

**Nothing is left.** Java's 2,977 went to 0 with changes 26, 27 and 28, and
Markdown's last one with change 29 — which is upstream's #677, found by looking
for it in their tracker rather than by building the thing the note here said it
would take. Their diagnosis is this file's, sentence for sentence, and their fix
is two guards rather than a new contract for the replay.

**A number this clean is a reason to be more careful, not less.** It says the
corpus has no headroom left to find bugs in, which is what "Audit against what
Sublime documents" below is for: the specification is now the only source that
can find one, and it is the only method that finds a bug no test file exercises.

Java's last nine were nearly written off as a typo in upstream's file:
`syntax_test_java.java:10197` asks for `meta.annotation..identifier.java`, with
two dots, the only selector in the corpus with an empty component. **It is not a
typo, ST passes it, and the bug was ours** — see change 28, and see "How a parser
change gets justified here", which this is the newest example of. Reasoning about
the scope grammar said unsatisfiable; four probes and a negative control said the
opposite in a minute.

`EXPECTED` in `src/syntax/sublime.rs` asserts every folder's count exactly, in
both directions, which is what says what a change did.

Python's last failing assertion went with change 23 and the whole of Python is at
zero; C#'s cluster of 7 went with change 24. It was 99.23% before changes 6–9 and
1,003 failing before changes 10–14, both measured without Java, which had no
number at all until then.

## How a parser change gets justified here

Sublime Text is the only oracle for what a definition is *supposed* to produce.
Its documentation covers each feature of the syntax format and never the
cross-product, so every question about *interaction order* — when a `pop: 2 +
set:` fires into a target carrying both `clear_scopes` and a `meta_scope`, in
what order do the popped frames' meta scopes, the clear, and the trigger token's
own scope apply — can only be answered by asking the application.

**There is a Sublime Text 4206 on this machine**, and `make oracle` puts a probe
in it. `tools/sublime-oracle/` is the source; the reports are JSON under
`/tmp/murci-oracle/`, and nothing appears on screen (the views it needs are
unlisted output panels). So the standard for a change here is: a probe that
answers the question, the per-language corpus number it moved, and `make bench`.
Changes 6 through 9 were all made that way, and one of them (9) is in the fork
with **no** unit test, because three attempts at one passed with the fix removed —
which is recorded at the change rather than glossed.

Four things about the probe rig cost a run each and are written at the top of
`murci_oracle.py`:

- a plugin is imported from a package's **top level** only, so a `.py` under a
  subfolder of `Packages/User/` is silently never loaded;
- `install` replacing the file is not a change ST notices; `touch` is, which is
  why `make oracle` touches it and landing the file *is* the run;
- `run_syntax_test` takes a package **resource** path, not a filesystem path — an
  absolute one comes back as `(1, ['…: unable to read file'])`;
- its tuple's first element is the number of assertions the file **ran**, not the
  number that failed. Getting that backwards reads as ST failing 71,346 of its
  own assertions.

**And two things about this installation**, for whoever asks it next:

- **`ignored_packages` decides what ST can be asked at all**, and it is the
  user's setting. It ignored 31 packages, 28 of them languages; with those
  ignored the sweep saw 155 test files rather than 259, and Clojure, Java, C#,
  Haskell and ASP were simply absent. The user re-enabled the 28; `DocBlockr`,
  `T800` and `Vintage` stay ignored, Vintage especially, since loading it would
  change their keys. **The original list is worth restoring when this is done.**
- **A package override silently replaces a shipped syntax.** A
  `Packages/CSS/CSS.sublime-syntax` of the user's was why ST failed its own CSS
  tests, and a `JS Custom` package was why it failed the JavaScript template
  ones. With both gone, **ST fails 3 assertions in its entire 134,226-assertion
  corpus** — two in Markdown, one in PackageDev, which is not a package we build.
  It was 486 when first asked.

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

**And it has a second half, which was missing here for months: a stray `fail`
that matches *empty* hung the parser.** A rule let through to `perform_op` that
changes nothing must not match empty, or the cursor never moves and the same
rule is chosen forever. `search_with_end`'s `does_something` says exactly that
one line above, for `MatchOperation::None`; an unresolvable `fail` is in the
same position and now says it too.
`a_stray_fail_at_a_zero_width_match_does_not_hang` is the test, and
`- match: '(?=;)' fail: nonexistent` is the whole definition — two lines in a
user's own `syntaxes/` folder, and the editor hangs on the first line of the
first file that uses it.

**It was upstream's own test that found it** — `branch_fail_nonexistent_name`,
whose definition is exactly that — when this change was ported onto an upstream
checkout to be sent. Their suite does not run here ("What this fork cannot check
about itself"), so nothing in this repository could have. That is the strongest
argument yet for sending these rather than carrying them: the port is what
tests the fork.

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

It is worth **1,408 failing assertions** across the corpus, which is more than
any other change here: PHP 415 → 1, Batch File 161 → 0, Haskell 269 → 43,
JavaScript 422 → 230, Python 179 → 46, C# 393 → 263, Scala and SQL to zero.
Nothing regressed and `make bench` did not move.

Batch File's 161 and Haskell's 230 had each been traced, separately, to a `fail`
resolving across a line boundary, and the conclusion both traces were heading
towards — that what remained was upstream's replay cluster rather than ours — was
wrong in the most useful way. Master computes the corrections; it could not say
which line they belonged to, and we were not asking.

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

## 10. An exhausted `branch_point` hands the position back to its context — `parser.rs`

When every reading of a same-line `branch_point` has failed, upstream advances
the cursor one character past the lookahead the branch matched on, so that the
same `(?=…)` cannot fire again. The character it steps over is a character the
enclosing context never gets offered — and the cursor lands *inside* the token
that context was about to match, where the rules that then fire are the ones
that should never have seen it. Java is the file: `declarations` opens on
`(?=[\p{L}_$@<])`, every reading fails on `$package`, and the cursor is left on
the `p`, where the `package` keyword rule matches the middle of an identifier.
`class` inside `Foo.class;` is the same shape.

**What found it was the per-language numbers, not the total.** Before this,
`syntax_test_markdown.md` — 9,939 lines — was 28 seconds of a 35-second run on
its own, which a single corpus figure says nothing about. That is why the
harness prints per-file and per-folder counts as well as a total, and why
`MURCI_CORPUS` exists.

What Sublime does is fall through. `tools/sublime-oracle/probes/` asks it with a
definition that is Java's shape and nothing else — a branch point on
`(?=[\w$])`, two readings that both `fail`, and a `\$\w+` rule below the
branch — and ST gives `$name` `variable.other.fallthrough` from **column 0**:
the rule below the branch, at the position the branch took.

So the cursor is rewound to where the branch matched and the branch point's name
is recorded in `ParseState::skipped_branches`; `find_best_match` skips a `Branch`
of that name at that byte and searches everything else in the context as usual.
Entries are byte offsets into one line, dropped as the cursor passes them and
cleared per `parse_line_inner_from` — a replay parses a different string, so an
entry carried into one would suppress a branch at an unrelated byte. If nothing
matches at the rewound position either, `parse_next_token` drops the entry and
advances one character: upstream's behaviour, kept as the last resort rather
than the first answer.

Upstream's **#664**, taken alone off the chain it is stacked on. Two things had
to be worked out here, both caught by the corpus and neither in their diff:
the entries belong to one `parse_line_inner_from` call and are put aside for a
replay's, and a branch point whose `match_start` is past the end of the line
being replayed — which happens because a replay does not move `line_number`, so
a genuinely cross-line branch point reads as same-line — has nothing on this
line to rewind to and ends it. Without either, Markdown panics with
`start byte index 2 is out of bounds for string of length 1`.

**ShellScript 185 → 19 failing assertions**, and **Markdown finishes at all**:
32 seconds and 726 of 26,108, where before it was past the 300 s budget with no
number. Nothing else moved — C# 263, JavaScript 230, Rails 88, LaTeX 76, ASP 71,
Python 46, Haskell 43 are all unchanged, and CSS, HTML, Ruby, Rust and
TypeScript stay at zero. `make bench` 50.5 / 46.3 / 31.0 µs per line against
50.9 / 45.5 / 30.8 before, which is noise.

**Java is still past the budget** and still has no number, so upstream's
9,774 → 1,987 cannot be confirmed here; what unblocked Markdown did not unblock
it. Markdown's one divergence — `pop of 3 with 2 on the stack` at line 1932 —
is *not* this change: the pre-fix parser gives the identical 110 failures and
the identical 2 diverging ops on the first 2,100 lines of that file, which is
how it was attributed.

`a_branch_that_runs_out_hands_the_position_back_to_the_context` is the
regression test, and it fails with the fix removed (the token comes out with no
scope at all). It is also what
`a_branch_whose_readings_run_out_still_finishes_the_line` deliberately would not
say, that one asserting only what holds whichever way the cursor moves.

## 11. A frame remembers how much of its `meta_content_scope` was never pushed — `parser.rs`

Version 2 says a host's `embed_scope` **replaces** the embedded syntax's own
scope rather than sitting on top of it, so the guest's scope is not pushed on
the way in — and must not be popped on the way out. Which frame that applies to
cannot be worked out later: "the frame below me is an `embed_scope` wrapper" is
only the same question at the moment of the push, because a context that arrives
on top of a wrapper *later* — pushed by a rule of the guest's, not by the
embed — did push its own scope, and the stack cannot tell the two apart.
Guessing it cost Python 46 → 98 failing assertions. So `StateLevel` carries it,
and every pop path reads it from the frame.

**And it is a count, not a flag, because what is replaced is one atom.** The
guest's scope is on the stack because `add_initial_contexts` inserts it at the
front of `main`'s `meta_content_scope`; `embed_scope` replaces *that*, and
nothing else the context it enters happens to carry. An embed that names a
context of the guest instead of its `main` (`embed: scope:source.toml…#toml`)
replaces nothing at all.

**Python's PEP 723 block is the file for the second half.** A `# /// script`
comment embeds `scope:source.toml.embedded.python#toml` with
`embed_scope: comment.line.number-sign.python source.toml.embedded.python`.
Skipping the whole `meta_content_scope` lost TOML's `meta.mapping.toml` — the
`toml` context's own — and then `table-key-accessor`'s `clear_scopes: 1` took
`source.toml.embedded.python` off in its place, which is the one atom every
assertion in the block is about. **Python 33 → 1**, and the stacks now match
what ST reports column by column: the `pep723` probe reads
`scope_name` for every column of the key line and the section line, and ours
agree atom for atom.

Markdown embedding Bash is the file for the first half: the first `set:` inside
a ```` ```bash ```` fence took `source.shell.bash` off, and from there every
frame was one out — the fence's escape then popped `text.html.markdown`, the
document's own root scope, and a second fence over-popped an empty stack
(`probes/mdfence.probe`).

`an_embed_scope_replaces_the_guests_scope_and_not_its_context` pins both halves:
into a named context of the guest's, its scope survives; into the guest's
`main`, the file scope goes and `main`'s own `meta_content_scope` stays.

## 12. A replay says which line it is replaying — `parser.rs`

A cross-line `fail` re-reads the buffered lines under the next reading, and
that re-reading opens branch points of its own. `line_number` does not move for
a replay — it counts `parse_line` calls — so those branch points were stamped
with the line the parser had *reached*, several lines on. The next `fail` for
one of them compared the two, found them equal, and took the **same-line**
path: it rewound the cursor into the current line, to a position belonging to
an earlier one, and looked for the next reading there instead of re-reading the
line the branch is actually on.

Two more things were relative to the wrong line with it, and each was worth its
own failure once the first was fixed:

- **where in the buffer the replay starts.** A branch point records
  `pending_lines.len()`, which at the top level means "the lines after this
  one" because the current line is not buffered yet. Inside a replay the line
  *is* buffered, so that recorded "nothing to replay", and the next `fail`
  restored the stack into the middle of a line it never re-read.
- **what the line had already been given.** A branch point's `prefix_ops` is
  the ops emitted before it; inside a replay that vector starts empty at the
  resume position, so the correction described only the tail. Corrections are
  keyed by line and a later one replaces an earlier one, so an *empty*
  correction wiped the line it was for — and the next line's ops popped a stack
  nothing had pushed.

So `ParseState::replay_line` carries all three — the line's own number, its
index in `pending_lines`, and the prefix composed for it — and is saved and
restored around each replayed line, because replays nest.

**CommonMark's example 91 is the file**: `` `Foo `` then `----`, an
unterminated code span before a setext underline. The setext branch's replay
opens the code-span branch, whose `fail` then arrives on the next line. The
underline came out with no scopes at all and `markup.heading.2.markdown` was
left on the stack for the rest of the document — which is why Markdown's
failures were mostly one leak counted thousands of times.

**Markdown 988 → 48. C# 263 → 7. JavaScript 230 → 0. LaTeX 76 → 0.** Nothing
regressed: Python 33, ShellScript 19, Rails 88, ASP 71, Haskell 43, PHP 1, and
CSS, HTML, Ruby, Rust, TypeScript, Perl, SQL, XML, Clojure, Lua at zero. No
file diverges. `make bench` 51.0–51.7 / 45.5–45.6 / 31.1–31.4 µs per line
against 50.7 / 45.1 / 31.1.

This is what C#'s 263 needed all along — they are the `parens` cascade, six
alternatives deep, and every one of those branch points is opened by another
one's replay. #664 (change 10) moved their shape and not their count for the
same reason.

`a_branch_opened_by_a_replay_belongs_to_the_line_being_replayed` is the
regression test, and without the fix it reports the inner branch's *first*
reading where the second belongs.

## 13. An applied prototype is read before the context it is applied to — `syntax_definition.rs`

`- include: scope:… / apply_prototype: true` pulls in another syntax's contexts
*and* that syntax's `prototype`. `MatchIter` did include it — and then walked it
**last**. `ctx_stack` is a stack and `next` reads its final entry, so pushing the
prototype before the included context put every one of the context's patterns,
and everything the context includes, ahead of it. A prototype that only wins
where nothing else matches is not a prototype; `find_best_match` chains
`cur_prototype` ahead of `cur_context` for the same reason, and at an equal start
position the pattern reached first takes the match.

Upstream's comment says "Push prototype first (it will be iterated first)", which
is the intent — the two pushes are simply the wrong way round.

**Rails' HAML is the file.** An attribute hash continues onto the next line when
the line ends in `|`, and the rule saying so is in the `prototype` of
`Ruby (for HAML)`, which HAML's `ruby-code` pulls in with `apply_prototype: true`.
Ruby's own bitwise-or rule matches that same `|` at that same column, so it took
it: the `|` came out `keyword.operator.bitwise.ruby`, the brace context closed at
the end of the line, and the continuation line was bare `text.haml`.

**Rails 88 → 23**, all 65 of `syntax_test_rails.haml`'s. Nothing else in the
corpus moved — the whole sweep, folder by folder, is unchanged elsewhere and no
file diverges. `make bench` 51.4 / 48.7 / 32.1 and 50.9 / 45.1 / 31.1 µs per line
against a 51.0 / 45.6 / 31.4 baseline: noise, as expected for a change that only
reorders one iterator.

`an_applied_prototype_is_read_before_the_context_it_is_applied_to` is the
regression test — a guest syntax whose prototype and whose `main` both match the
same `|`, read directly and through a host's `apply_prototype` include — and
without the fix the host's reading gives the context's rule.

## 14. A `captures:` mapping survives a variable that belongs to the parent — `yaml_load.rs`, `syntax_set.rs`

A scope on a capture group inside a lookaround is never applied, so `parse_captures`
narrowed each mapping to the groups that *consume* — using the regex, there and
then, while reading the YAML. That is too early for anything that `extends`.
A child is read before `resolve_extends` has merged the parent's variables in,
and `resolve_variables` gives an unknown variable the **empty string**: a rule
whose whole regex is `{{something_the_parent_defines}}` was measured against
`""`, found to have no capture groups at all, and had every one of its captures
thrown away. `re_resolve_all_regexes` then rebuilt the *regex* from the merged
variables and could not put the captures back, because the mapping they were
narrowed from no longer existed.

So the narrowing moves to the one moment it can be right about:
`filter_captures_to_consuming_groups`, run over every syntax in
`SyntaxSetBuilder::build` after `resolve_extends`, when the regexes are final.
It covers both places a mapping lives — a `captures:` on a match, and an
`embed`'s `escape_captures:`. It costs one parse of each regex that has
captures, at build time, which is where it was already being paid.

**Rails' HTML and ASP are the files.** Both extend Sublime's HTML for
`{{script_content_begin}}` and `{{script_content_end}}` — the patterns that let
a `<script>` body be wrapped in `<!-- -->` for historical reasons — and both
lost every scope those rules hand out: the comment punctuation around the
script, and the whitespace capture that keeps the embedded source's own scope
across the boundary.

**Rails 23 → 0, ASP 71 → 18.** The corpus is 169 of 535,011 with it, and the
folder-by-folder sweep moved nothing else. `make bench` 49.6 / 45.0 / 31.3 µs
per line against 51.0 / 45.6 / 31.4 — the change is at build time and costs a
line nothing.

`a_capture_survives_a_variable_that_belongs_to_the_parent` is the regression
test: a parent that defines the variable, a child whose match and whose embed
escape are nothing but that variable's name, and both mappings gone without the
fix.

## 15. A parent that declares it beats a parent that only inherited it — `syntax_set.rs`

`extends` takes a *list*, and `resolve_extends` merged it left to right with
"later parent wins". That is right only among declarations the same distance
away. A parent that writes a variable or a context down beats a parent that
merely carries the base's copy of it — whichever order the two are listed in, so
"later wins" decides a tie and nothing else.

Asked of Sublime Text rather than argued:
`tools/sublime-oracle/probes/extends_variable_precedence.probe` and
`extends_context_precedence.probe`, each with a `_reversed` twin and a control,
are a grandchild of two parents — one declaring the thing, one only inheriting
the base's — in both orders. ST takes the declared one every time.

So each syntax now carries, while this function runs, how many `extends` hops
away each of its variables and contexts was written (`variable_depth`,
`context_depth`, side tables rather than fields: they are true only during
resolution). The nearest declaration wins, and the last of the equally near.

**`Zsh (for Markdown)` is the real file, and it is both halves.** It extends
`Bash (for Markdown)` — which sets `no_indent: ^\s*` so that a shebang inside an
*indented* Markdown code fence is still a shebang, and declares a `main` that
recognises a `$ ` interactive prompt — and then `Zsh`, which extends `Bash` and
declares neither. Flat "later wins" handed both of `Bash`'s back:
`#!/usr/bin/env zsh` in a fence came out `comment.line.number-sign`, and `$ ls`
came out as a command called `$`.

**Markdown 31 → 1**, and nothing else in the corpus moved. The one left is a
link reference definition that should survive a blank line. `make bench` 52.5 /
46.0 / 31.2 µs per line against 49.6 / 45.0 / 31.3 — noise, and the work is at
build time anyway.

`a_parent_that_declares_it_beats_a_parent_that_inherited_it` is the regression
test, both halves and both orders, and without the rule the first of them takes
the inherited variable.

## 16. The walk that keeps the prototype out stops at an `embed:` — `syntax_set.rs`

A context the prototype can reach does not itself get the prototype injected —
otherwise the injection would be circular — and `recursively_mark_no_prototype`
follows every kind of reference to work out which contexts those are. One kind
too many. An `embed:` is entering another grammar with a way out; it is not a
context of this syntax that the prototype is a part of.

**Four probes, because two rules explain the same file.**
`prototype_in_pushed` says a context *pushed* from within the prototype's reach
is prototype-free — ST agrees with upstream there, and `…_control` shows the
prototype is otherwise applied. `prototype_in_embedded` puts an embed after that
push and says the target keeps its prototype. `…_plain` drops the
`meta_include_prototype: false` in between, to show that is not what makes the
difference.

**Haskell is the file, five hops away.** Its prototype includes
`preprocessor-pragmas`, which pushes `preprocessor-pragma-body`, which *embeds*
`preprocessor-pragma-signature-value`, which includes `functions` — whose
`branch_point` is how every function declaration in the language is read. So
following the embed marked all of it, and `--` was not a comment inside a
declaration. `(<:>)` on one line and `:: a -> Bool` on the next are one
construct, held together across the lines by a branch; a comment between them
popped the branch's alternative instead of being a comment, which in a *syntax
test file* is every single time.

**Haskell 43 → 1**, and the folder-by-folder sweep moved nothing else. `make
bench` 50.7–52.1 / 45.7–46.0 / 30.9–31.6 µs per line over three runs, against
the same band before: more contexts carry the prototype now, and it does not
show.

`the_prototype_is_kept_out_of_what_it_pushes_and_not_of_what_it_embeds` is the
regression test, and it pins both halves — including the one that is upstream's
and stays.

## 17. A `set:`'s `clear_scopes` is emitted before the trigger whenever it can be — `parser.rs`

Change 9 narrowed *when* a `set:` emits its target's `clear_scopes` in the
initial phase — before the trigger token, so that token sees the cleared
stack — and left every **multi-context** `set:` deferring it to the non-initial
phase, after the token. That was a blanket rule standing in for a condition, and
Zsh is where it shows.

`redirection-input` fires `(\d*)(<)` with
`set: [string-path-pattern-body, zsh-redirection-glob-range-end, …]` — five
targets, the second of which carries `clear_scopes: 1  # clear string.unquoted`,
and what it is there to eat is the atom the *first* target's `meta_scope` pushed
a moment earlier in the same phase. Deferred, the `<` kept
`string.unquoted.shell` and the clear landed one column on. ST scopes that
column

```
source.shell.zsh meta.function-call.arguments.shell meta.string.glob.shell meta.range.shell.zsh punctuation.definition.range.begin.shell.zsh
```

— no `string` — asked directly (`tools/sublime-oracle`, the `shellscript`
probe). The same construct one word earlier, `foo<5-21>`, takes the *string*
branch, whose `clear_scopes` is on the single context the branch pushes, and
was already right; that is what made this look like a branch rewinding to the
wrong position rather than a Clear in the wrong phase. It was not: the trace
shows no `fail` on that line at all.

**`early_set_clear` is the condition.** A `set:` pushes its targets'
`meta_scope`s in the initial phase and their `meta_content_scope`s only in the
non-initial one, so a target's Clear is emittable early exactly when everything
it can eat is on the stack by then: nothing of the context being *left* sitting
on top, and no earlier target in the list contributing a `meta_content_scope`.
A single-context `set:` is the case where the answer is `Some(0)`, so change 9's
rule is subsumed rather than kept beside this one.

**Makefile is why it is a condition.** `set: [value-to-be-defined,
eat-whitespace-then-pop]` puts the `clear_scopes: 1` on the *last* target, and
what it eats is the first target's `meta_content_scope`, which does not exist
yet in the initial phase. That one still belongs after the token.

**And the clear stack has to balance.** When the early Clear sits past the first
target it has eaten `meta_scope` atoms that the non-initial phase's `Pop` counts,
so a Pop of the full count would take that many *live* atoms from frames below.
The non-initial phase emits a `Restore` first and lets the re-push emit the
Clear again in its place: one Clear is live either way. `Some(0)` needs none of
that, because a Clear before any of the set's own pushes ate nothing that count
is about.

**Zsh 10 → 0 and PHP 1 → 0**; nothing else in the corpus moved, and the whole of
it is 25 → 14 failing assertions with the Bash four (change 18) still to go.
`a_multi_context_set_clears_before_the_trigger_when_it_can` and
`a_set_whose_clear_is_for_a_meta_content_scope_still_waits` are the two halves,
and they run on every `cargo test`.

## 18. An `escape` ends the text the embedded syntax reads — `parser.rs`

An `embed:` with an `escape:` already bounds where the embedded syntax may
match: `find_best_match` searches for the escape first and, when it matches later
on the line, passes its position as `search_end`. But Oniguruma's `range` limits
where a match may *start and end* — a lookahead still reads past it. So the
embedded syntax was matching against text it should not have been able to see.

**Bash is the file.** Inside `` ` … ` `` the whole shell is embedded with
`escape: '{{no_escape_behind}}\`'`, and `done` is `done{{cmd_break}}` where
`cmd_break` is `(?!{{cmd_char}})`. A backtick is not one of Bash's
metacharacters, so with the backtick visible that lookahead fails and
`` `for i in $(seq 100); do echo $i; done` `` read `done` as a command name —
`variable.function.shell` where `keyword.control.loop.end.shell` is wanted.

**ST reads it as the keyword, and does so for `` `done` `` with nothing around
it**, which is what says it is the cut and not the loop
(`tools/sublime-oracle`, the `shellscript` probe: `bash_backtick_for`,
`bash_spaced`, `bash_parens`, `bash_bare`). So the search is over the line cut
at the escape, not over the whole line with the range narrowed. Only the tail is
cut, so lookbehind and `^` are untouched; `$` now holds at the escape, which is
where the embedded syntax's line ends as far as it is concerned.

**And the search cache had to learn about it**, which is the half that is
invisible when it is missing. The cache is keyed by pattern and is about *this*
line; a `None` in it means "this pattern does not match from here", which is
exactly what a pattern whose lookahead trips over the escape says. Reusing that
under the cut left `done` a command name with the fix in place and nothing to
show for it. The cache is neither read nor written while the line is cut.

**ShellScript 4 → 0, which finishes the folder**, and nothing else in the corpus
moved — including the languages that embed most: Markdown, HTML, PHP, Rails,
ASP, Ruby and SQL are all at zero either way. `make bench` 51.0–53.4 /
45.9–46.4 / 31.0–31.7 µs per line over three runs, the same band as change 16's.

`an_escape_ends_the_line_the_embedded_syntax_reads` is the regression test, on
four lines of YAML that reproduce `done{{cmd_break}}` against a backtick.

## 19. The loop guard is armed over the range a push reached — `parser.rs`

A non-consuming push followed by a non-consuming pop back to where it started
would offer the same rule the same byte forever, so the parser advances a
character instead, which is what ST does. Upstream arms that guard at one
depth — it records `stack.len() + 1`, the depth a push of *one* context
reaches — so a `push:` of K contexts armed a depth the stack never sat at, and
a `pop: K` from the top unwound `pre+K → pre` without ever visiting `pre+1`.
Nothing flagged it, the position never moved, and the same rule fired again.

**This is a hang, not a slow parse.** There is no outer iteration cap, and four
lines of YAML reach it:

```yaml
main:
  - match: (?=x)
    push: [outer, middle, inner]
inner:
  - match: (?=x)
    pop: 3
```

Measured: the two-character line `xy` ran the test binary for 25 seconds before
it was killed, and returns in under a millisecond with the change. Nothing
bounds a `.sublime-syntax` a user drops into `<install>/user/syntaxes/`, which
is what makes this the one item on the list where an editor is at stake rather
than a number.

**`armed_pre` records the whole range**: the pre-push depth and the depth the
push reaches, and the guard is live while the stack is anywhere inside
`(pre, post]`. What it flags is the pop whose *landing* depth is `pre` exactly.
A pop that lands below `pre` is not a loop — the context that owned the trigger
has gone with the frames — which is what upstream's `Pop(1)`-only test was
standing in for (Haskell's `immediately-pop2`, the fallback alternative for
`declaration-type-end`), and this says directly instead of by proxy.

**Widening it is the whole change, and narrowing it anywhere is a hang.** Two
were written on the way here and both were caught by
`every_definition_in_the_set_can_parse` rather than by the corpus, which passes
either way:

- computing the reach from `pop: M + push: K` can put it at or below `pre` and
  leave the range empty, where upstream would still have armed `pre + 1`. The
  stack can come back up through that depth under later pushes at the same
  byte, and a `Pop(1)` there lands on `pre`. `JavaScript (for PHP
  double-quoted)` hung. The reach is `max(reach, pre + 1)`.
- recording the arming for operations that are *not* a push at all overwrites
  the one a push had set, which is upstream's "otherwise leave the state, e.g.
  non-consuming `set` could also result in a loop" — a non-consuming `set:`
  between the push and the pop hid the push the guard was armed on. `CFML
  Script (Tags)` hung as well as the PHP one.

Which is the argument for that test: 335 definitions against four lines of
punctuation is the only thing here that exercises the parser's *termination*
rather than its output, and both of these were invisible to 534,801 assertions.

Upstream's **#691**, whose own fix is the same shape — widen to `(pre, post]`
and flag any non-consuming `Pop(N)` landing back at `pre_push_depth`.
`a_multi_context_push_that_pops_all_the_way_back_does_not_hang` is the repro and
`a_pop_past_where_the_push_started_is_not_a_loop` is the half that must keep
working. `make bench` 50.8–51.9 / 45.6–46.8 / 31.2–31.4 µs per line over three
runs, the same band as change 16's.

**And it has now been put to ST, which is the other half of the case for the
PR.** The definition is
`tools/sublime-oracle/probes/PushPopLoop.sublime-syntax` and the answer came
back in the same tick: **ST does not hang, and every column of `qy` is**

```
source.pushpoploop meta.outer.ppl meta.middle.ppl meta.inner.ppl
```

— the push happens, the `pop: 3` that would land back where the push started
never fires, and the byte is given up instead. So the definition is not invalid
and a guard that refused to parse it would be wrong; ours does not refuse, it
suppresses the same pop ST suppresses, and the repro now asserts those three
columns against the same file ST was given (`include_str!`, not a copy). The
`.probe` beside it puts the line through `run_syntax_test` as well, so the
answer is in `probes.json` on every run.

Two things that made asking it safe are worth keeping: `push-pop-loop-armed.json`
is written immediately before the risky call, and `run_tests` now writes
`<name>-current.json` naming each file before it runs it — whichever of those is
the last file written is the one that hung, which is the only thing that survives
a synchronous freeze.

## 20. One liveness predicate for a branch point — `parser.rs`

Whether a branch point's alternative is still on the stack was asked in **six
places, four of them wrong**, and each wrong one is a `fail:` that quietly stops
meaning anything.

`stack_depth` is snapshotted *before* a `pop: N + branch:` does its pop, so the
alternative's own frame sits at `stack_depth - pop_count + 1` and is present
exactly while `stack_len > stack_depth - pop_count`. `handle_fail`'s `rposition`
and `can_rewind_to` asked it that way. The other four asked
`stack_depth <= stack_len`, which ignores `pop_count` entirely:

- `exec_escape`'s prune, which is upstream's **#692** second half;
- `handle_fail`'s own validity check, ten lines after the `rposition` that had
  just got it right;
- the `pop: N + push:` arm of `exec_pattern` — and since change 7 makes
  `pop: N + branch:` a synthetic `Push`, **that is a branch point pruned by its
  own creation**;
- the `set:` arm.

The embed arm pruned against the pre-push length where `push` and `set` use the
post-push one; it uses the post-push length now, since the contexts about to go
on are frames a branch point may legitimately sit under.

`branch_point_is_live` is the one place it is asked, and all six call it. The
repro — `an_escape_that_pops_nothing_keeps_the_branch_point_under_it` — has a
`pop: 3 + branch:` land its alternative exactly on the depth an embed started
at, so the escape pops nothing at all; before this, the `fail:` after it did
nothing and the line stayed on the first alternative.

**Same failure as change 4 and the same predicate class as upstream's #660.**
That makes six ways of asking one question, which is the argument for there
being one.

**Nothing in the corpus moved** — 10 of 534,801 either way, 41 of 45 folders
perfect — which is what "latent" meant. `make bench` 51.1–51.5 / 45.6–46.3 /
31.0 µs per line over three runs, the same band as change 16's.

## 21. A `pop: N` restores what it cleared before it unwinds — `parser.rs`

The atoms a `clear_scopes` took are the ones the frames *below* it pushed, so
while the clear is in force they sit in the clear stack and not on the live one.
Upstream unwinds the deeper frames first and emits the Restore after them, which
Pops that many live atoms from under those frames and then puts the cleared ones
back on top of the damage.

**Haskell's string continuation is the file.**
`literal-string-continuation` carries `clear_scopes: 2` over
`literal-string-body`'s two-atom `meta_scope`
(`meta.string.haskell string.quoted.double.haskell`), and the `"` that gives up
on an unterminated continuation fires `pop: 2`. That emitted

```
Pop(1)          # the continuation's own meta_scope
Pop(2)          # the body's — which are in the clear stack, not on the stack
Restore
```

against a live stack with one atom to give: `pop of 2 with 1 on the stack`, **the
last scope-stack divergence in the corpus**. The rest of the line then stayed
inside `meta.string.haskell` where Sublime has it outside the string altogether.

This is change 6's ordering — `clear_scopes` "is applied before `meta_scope` and
`meta_content_scope`", so it is undone after them — for a plain `pop: N`, where
change 6 did it for `pop: N + set:`. `pop: 1` is unaffected either way: the
unwinding loop is empty, so the two positions coincide, which is what keeps the
blast radius to the case that was wrong.

**Haskell 1 → 0 and the divergence with it.** The corpus is 9 of 534,801, 42 of
45 folders perfect. `make bench` 50.4–51.0 / 45.3–45.9 / 30.6–31.4 µs per line
over three runs, the same band as change 16's.
`a_pop_of_two_restores_what_it_cleared_before_it_unwinds` is the regression test.

The `pop:` arm's branch-point prune was the seventh copy of the liveness
predicate and asks `branch_point_is_live` now, like the other six (change 20).

## 22. An `extends` pushes the child's file scope, not the parent's as well — `syntax_set.rs`

A child that does not declare `main` inherits the parent's, and the parent's
`main` already carries the parent's file scope at position 0 — its own
`add_initial_contexts` put it there when the parent was loaded. `resolve_extends`
then regenerates `__start`/`__main` for the child's scope, and the insert is
idempotent only against the *child's* own scope, so it went in *front* of the
parent's rather than in place of it. Both were pushed:

- `Regular Expressions` extends `RegExp (Basic)` → `source.regexp
  source.regexp.basic`, where ST has `source.regexp` alone;
- `Zsh` extends `Bash` → `source.shell.zsh source.shell.bash`, where ST has
  `source.shell.zsh` alone.

**Asked, not argued** — `tools/sublime-oracle/probes/regexp_modes.probe` and
`shellscript.probe`. The fix is four lines: before regenerating, drop a leading
scope on the inherited `main` that belongs to one of the parents being merged.
The parents' scopes are read before the `&mut` borrow, which is the only reason
this is not two lines.

`an_extends_pushes_the_childs_scope_and_not_the_parents` is the regression test,
and it fails with the four lines removed — a child declaring only `other`,
asserting the parent's scope is nowhere in the stack.

**What it did and did not fix.** Every folder is unchanged, `Regular
Expressions` still 2,722 of 2,722 and Python still 1 of 8,885. The prediction in
this file — that the duplicate was the divergence and Python's single, and both
would go with it — was **wrong**: the extra atom was *absorbing* an over-pop, not
causing it, so the divergence went 3 ops to 4 and Python's assertion is the same
one, `source.regexp` missing at the close of `(?ix: … )`. That over-pop is the
next thing, and it is in the definition's mode-group `set:`s, not in the extends
merge. `make bench` 49.9 / 45.4 / 30.7 µs per line, the same band as change 21's.

**And the trap this cost a run to relearn:** `build.rs` only re-runs for itself
and `.syntaxes/stamp`, so a change to how the *set is built* does not reach the
compiled dump. `touch build.rs` first.

## 23. A `pop: N + set:` unwinds one frame at a time — `parser.rs`

Change 21's ordering, for the `set:` path. The atoms a `clear_scopes` took are
the ones the frames *below* it pushed, so while the clear is in force they sit
in the clear stack and not on the live one. This path added every unwound
frame's `meta_scope` and `meta_content_scope` into one `num_to_pop` and emitted
a single `Pop` — which cannot express a Restore in the middle of them, so the
Pop took that many *live* atoms and ate the ones underneath.

**`RegExp (Basic)` is the file, and `(?ix:` is the construct.** `groups-extended`
opens a group with `push: [group-body-extended, maybe-unexpected-quantifiers,
group-start]`, and `group-start` fires

```yaml
- match: '{{activate_x_mode}}:'
  scope: storage.modifier.mode.regexp
  pop: 3
  set: [group-body-extended, maybe-unexpected-quantifiers]
```

into a target whose `clear_scopes: 1` had already taken the group body's
`meta.mode.extended.regexp` — so a `Pop(4)` of the full count took the live
`meta.group.regexp` *and* the atom below it, which in a Python raw string is
`source.regexp.python`, the embedded syntax's own scope.

Now the frames under the replaced one are unwound one at a time — mcs, then
`meta_scope`, then a Restore for that frame's own `clear_scopes` — exactly as
the plain `pop: N` arm has done since change 21. And `early_set_clear`'s
`Some(0)` is undone first when `set_pop_count > 1`: the atom that Clear ate then
belongs to a frame being unwound, so it has to be back on the stack to be
popped, and the re-push emits the Clear again in its place.

**Asked, not argued**: `tools/sublime-oracle/probes/regexp_modes.probe` has
ST's column-by-column answer for `(?x:[ ] )`, for
`(?ix:some text(?-i:hello))(?iLmsux)(?a)foo`, and for that string inside
`re.search(r''' … ''')`. Every column of the Python line now matches ST exactly
except the trigger tokens `?ix:` and `?-i:` themselves, where we carry an extra
`meta.group.regexp` — the target's `meta_scope` is pushed over the leaving
frame's for the width of the trigger. It costs no assertion and no op; it is
change 17's shape one level in, and is the next thing here to ask ST about.

**It costs a little.** `make bench` 52.0–53.3 / 46.3–47.8 / 31.2–32.5 µs per
line over three runs (Rust / TypeScript / HTML), against 49.9–51.0 / 45.3–45.9 /
30.6–31.4 before it — about 2–4%, and the bands do not overlap on Rust. A
`pop: N + set:` now walks its frames instead of summing them, which is a handful
of branches per firing rather than one `Pop`; neither of those two languages
leans on the construct, so the cost is the walk itself and not the ops.

**Python 1 → 0, and the corpus' last scope-stack divergence 4 ops → 0.** The
corpus is 8 of 534,801, 43 of 45 folders perfect; C# 7 and Markdown 1 are what
is left. Every other folder was swept and is unchanged.
`a_pop_n_set_unwinds_a_cleared_frame_without_eating_the_one_below` is the
regression test — a guest scope, a frame whose `meta_scope` the target's
`clear_scopes` takes, and a `pop: 3 + set:` back into that target — and it fails
with the change removed.

## 24. A `fail` inside a replay hands back rather than replaying — `parser.rs`

A cross-line `fail` re-reads the buffered lines under the alternative it has
just chosen, and it used to do that wherever it fired — including in the middle
of another replay. Two loops then walked the same lines: the inner one finished,
the outer one carried on from where it had got to and re-emitted *its* reading
over the lines the inner had just corrected. Corrections are keyed by line and
the last one wins (change 8), so the alternative the parser had **abandoned**
won.

**`syntax_test_scope_C#7.cs:620` is the file**, a tuple type declared across
four lines:

```csharp
(
    string Alpha,
    MyString Beta
) namedLetters = ("a", "b");
```

`parens` is a six-alternative branch point. Traced with the replays printed, the
cascade is:

```
ALT replay name=parens alt=1 cur_line=627 nested=false range=0..9
ALT replay name=parens alt=2 cur_line=627 nested=false range=0..9
ALT replay name=parens alt=3 cur_line=620 nested=true  range=0..9
ALT replay name=parens alt=4 cur_line=620 nested=true  range=0..9
```

Alternative 4 is `paren-tuple-type` and it never fails — the right reading, and
the cascade does reach it. It was alternative 2's outer loop, still iterating,
that wrote `meta.cast.cs meta.group.cs` back over it.

**Now there is one driver.** `run_replays` runs rounds until nothing asks for
another; `run_replay` is one round and stops the moment a line it re-read leaves
a `replay_pending`. A `fail` that fires inside a replay does the state work it
always did — restore the snapshot, advance the branch point, push the
alternative — and then leaves the request and ends its line instead of looping.
The rounds are appended in order, so the reading chosen *last* is the one that
survives, which is the whole of the fix.

**It terminates, and that is the part the previous attempt got wrong.** Every
round is a branch point advancing to its next alternative or being removed, and
neither goes backwards, so the rounds are bounded by the alternatives that
exist. Marking the outer loops superseded and breaking out of them — keeping the
recursion — was tried first: it put alternative 4's corrections last and took
C#'s folder from seconds to past the corpus budget, and was reverted under the
rule in `CLAUDE.md`. An interrupted round keeps what it produced, because the
lines before the new round's `from` were read under a branch point that did not
exist when they were parsed; the ones from there on are re-done.

The two arms also stopped being two copies of the same loop. They differ only in
how the first buffered line's prefix and resume position are worked out — one
character past the branch match for an exhausted point, the trigger's own scopes
and the alternative's meta scopes for a next alternative — and `ReplayRequest`
is exactly that difference.

**C# 7 → 0, and 103 of Java's with them.** The corpus is **2,978 of 584,426**,
43 of 45 folders perfect, swept whole in 37 seconds. `syntax_test_java.java` is
3,080 failures with the hand-back disabled and 2,977 with it — like for like,
the same file, the same run. Markdown's one is a different question (a `fail`
whose alternative assigns no scopes leaving the text it rewinds over as it was —
see the plan), and Java's remaining 2,977 have never been looked at, because
until this corpus ran whole they could not be — see the plan below.

**Asked, not argued**: `csharp_tuple_type` in `tools/sublime-oracle/` has ST's
columns for all four lines, and every one of them is
`meta.sequence.tuple.cs`. `a_fail_inside_a_replay_does_not_lose_the_reading_that_answered`
is the regression test — it reads the *corrected* ops, as
`src/workers/highlight.rs` does, since reading `ops` alone would assert the
reading the parser had already abandoned — and with the hand-back removed it
fails on `meta.cast.cs` exactly.

**It costs nothing.** `make bench` over three runs is 51.4–52.5 / 46.3–47.2 /
30.9–31.6 µs per line (Rust / TypeScript / HTML), against 52.0–53.3 /
46.3–47.8 / 31.2–32.5 before it. The work per replay
is the same; there is simply less of it, because the lines are no longer read
twice.

## 25. A `pop: N + set:` whose target clears unwinds before its trigger — `parser.rs`

Change 23 left one column wrong and said so: on `(?ix:` the trigger token itself
carried one `meta.group.regexp` too many. This is that column, and it is change
17's shape one level in — a `set:`'s `clear_scopes` goes before the trigger
whenever it can, and so, it turns out, do the frames that clear is counted
against.

**The frames a `pop: N + set:` unwinds do reach its trigger.** ST answers
`source meta.outer meta.mid meta.tail keyword.trigger` for three frames and a
`pop: 2 + set:` (`tools/sublime-oracle/probes/PopPush.sublime-syntax`), which is
why they are unwound *after* the token and not before it, and why upstream's
#683 is still wrong. **But when the target carries a `clear_scopes` that is
emitted early, the clear and those frames are the same stack, and ST has unwound
them first.** `RegExp (Basic)`'s `group-start` fires `pop: 3, set:
[group-body-extended, maybe-unexpected-quantifiers]` into a target whose
`clear_scopes: 1` is exactly that, and ST scopes the trigger

```
source.regexp meta.group.regexp meta.mode.extended.regexp storage.modifier.mode.regexp
```

— one `meta.group.regexp`, the target's. Ours had two: the target's `meta_scope`
pushed over what was left of the leaving `group-body`'s, because our early Clear
ate that frame's second atom (`meta.mode.basic.regexp`) instead of the atom ST's
clear is over, which is the one underneath it — `group-body`'s own clear had
been put back by then.

So the initial phase now does the unwinding when `early_set_clear` says the
target's Clear goes before the trigger and the set reaches past its own frame:
the leaving context's `clear_scopes` is restored, the frames under it are
unwound a frame at a time, and only then does the Clear land and the targets'
`meta_scope`s go on. The non-initial phase does exactly what it did before minus
that unwinding, and the `Restore` that undid the early Clear is no longer needed
for `Some(0)` — the atom that Clear ate now belongs to a frame that was unwound
*before* it, not to one still waiting to be popped.

**One order, one copy.** The frame-at-a-time unwinding had been written out
twice — change 21's in the `pop: N` arm, change 23's in the `set:` arm — and is
now `unwind_frames_below_top`, called by both and by this. `early_set_clear` is
also asked only where a Clear can actually be emitted early: version 1 never
emits one before the trigger, and asking there produced a `Restore` with nothing
to restore.

**Asked, not argued**: `tools/sublime-oracle/probes/regexp_modes.probe`, the
same probe change 23 was measured against. Every column of its Python line now
matches ST, the trigger tokens included.

**It costs no assertion, and it costs nothing.** The corpus is unchanged at
**2,978 of 584,426** — Java 2,977 and Markdown 1, 43 of 45 folders perfect, no
scope-stack divergence — because the column was never asserted; that is why it
stood after change 23 rather than blocking it. `make bench` over three runs is
51.4–51.7 / 45.9–46.8 / 31.1–31.9 µs per line (Rust / TypeScript / HTML) against
51.4–52.5 / 46.3–47.2 / 30.9–31.6 before it: the same walk, moved from one phase
to the other.
`a_pop_n_set_trigger_sees_the_frames_its_target_clears_already_unwound` is the
regression test — change 23's definition, asked at the trigger rather than at
the body — and it fails with the change removed.

## 26. A `pop: N + branch:` unwinds on the retry as well as the first firing — `parser.rs`

Change 7 made `pop: N + branch:` a synthetic `Push` carrying the count, which is
what a lookahead is: the trigger does not receive the `meta_scope` of the frames
being popped, and `push_meta_ops` emits their `Restore`s and one `Pop` in the
initial phase, before the token takes its own scope. That was right and it was
half the path.

**The other half is the rewind.** A same-line `fail` truncates `ops` back to
*before* the trigger — `ops_snapshot_len` is taken when the branch point is
created, which is before `push_meta_ops` runs — and then re-emits the trigger by
hand: the alternative's `clear_scopes`, its `meta_scope`, the trigger's own
`pat.scope`, its captures. The unwinding was not in that list. `handle_fail`
re-pops the same `pop_count` off the restored stack, so the *parser* had unwound
and the ops it had handed out had not, and the two disagreed by exactly those
frames' meta scopes — from there to the end of the file.

Java's `annotation-qualified-identifier-name` is the rule:

```yaml
  annotation-qualified-identifier-name:
    - match: '{{identifier}}'
      scope: meta.annotation.identifier.java meta.path.java variable.annotation.java
      pop: 2
      branch_point: annotation-qualified-parameters
      branch: [annotation-qualified-parameters, immediately-pop]
```

reached only on the retry, because `annotation-qualified-identifier-path` is
tried first and fails at whatever follows the last segment. `class ExtendsTest
extends @NonNull /**/ a … @a /**/ . b /**/ Foo /**/ {}` is line 1,069 of
`syntax_test_java.java`, and after it `meta.class.extends.java meta.path.java`
never came off: **2,875 of Java's 2,977 failing assertions were downstream of
that one line**, every one of them reading `source.java meta.class.extends.java
meta.path.java …` where the file has long since left both.

The unwinding is now `lookahead_unwind_ops`, called from `push_meta_ops` when
the branch first fires and from `handle_fail` when an alternative is swapped in
— counted there before the re-pop, because that is the last moment the frames it
is about are on the stack. Both of `handle_fail`'s arms take it: the same-line
one prepends it to `ops`, the cross-line one to the replay's prefix.

**Java 2,977 → 102, nothing else moved.**
`a_pop_n_branch_unwinds_what_it_names_on_the_retry_as_well` is the regression
test — Java's shape in twenty lines of YAML, asked three ways: the retry, the
first-reading path that was never broken, and the trigger itself, which must not
see the frames it is unwinding.

## 27. A branch that runs out on an earlier line hands the position back too — `parser.rs`

Change 19 is the fall-through: when a `branch_point`'s readings all run out,
the cursor goes back to where the branch matched and that branch alone is
suppressed there, so the parent context's *next* rule is offered the position.
Upstream advances one character past the lookahead instead, which lands inside
the token the parent was about to match. That was done for the same-line arm and
not for the cross-line one, which still stepped over the character — inside a
replay, where nobody was looking.

`package apple dot` is line 621 of `syntax_test_java.java`. `dot` opens a
declaration whose branch point runs out two lines later; the replay resumed at
`ot`, which nothing matches, and the whole word came back with **no scope at
all** where ST gives it `variable.other.java`. The same shape accounted for
`var`, a bare `variable` after an unterminated `import`, `synchronized ( ) ;`,
`some.other.path.` and the rest of what was left.

`ReplayRequest` now carries a `skip` — the branch that ran out, and the byte it
ran out at — and `parse_line_inner_from` seeds `skipped_branches` with it for
that one line, after the `mem::take` that keeps one line's offsets out of
another's. `resume_at` is the branch match's own position again, not one past
it. Everything else is change 19's machinery unchanged, including the last
resort: if nothing at all matches at the rewound position, the entry is dropped
and the cursor advances one character, which is what upstream does
unconditionally.

**Java 102 → 9, nothing else moved.** The nine left are one line and are
upstream's typo, not ours — see "Where the number stands".
`a_branch_that_runs_out_on_a_later_line_hands_the_position_back_too` is the
regression test, and it is the cross-line half of change 19's
`a_branch_that_runs_out_hands_the_position_back_to_the_context`.

## 28. An empty component of a scope name is not an atom — `scope.rs`

`ScopeRepository::build` splits on `.` and interns every piece. Upstream drops
the *trailing* empties (`trim_end_matches('.')`) and keeps the rest, so
`meta.annotation..identifier.java` is three atoms with one named `""` in the
middle and cannot match `meta.annotation.identifier.java`. A leading dot is the
same.

**This was written off as a typo in upstream's corpus, on the strength of
reasoning about the scope grammar, and the reasoning was wrong.** ST ignores
empty components wherever they are. Asked with one token scoped
`keyword.foo.bar` and one assertion per shape
(`tools/sublime-oracle/probes/double_dot_*.probe`, run through
`sublime_api.run_syntax_test`): `keyword..foo.bar`, `.keyword.foo.bar` and
`keyword.foo.bar..` all pass, and the negative control `keyword..zzz.bar` fails
with "scope does not match" — which is what says the selector was evaluated
rather than waved through, and is the check that makes the other three mean
anything.

So `build` filters the empty pieces out, which subsumes the `trim_end_matches`
it replaces. **Java 9 → 0, and the corpus to 1 of 584,426.** It is not only
about a test file: every `.tmTheme` selector goes through the same function, so
a colour scheme with a doubled dot in a selector matches nothing today and says
nothing about it.

`an_empty_component_of_a_scope_name_is_not_an_atom` is the regression test,
including the negative control — without it the test passes for a `build` that
returns the same scope for everything.

## 29. A blank line that ends a construct is still inside it — `parser.rs`

Upstream's **#677**, applied. The last failing assertion in the corpus, and the
one this file had written off as needing a different contract for the replay.

`syntax_test_markdown.md:3294` is the blank line after an unterminated link
reference definition title. Two branch points chained: `link-title-continuation`
runs out on the blank line and pops out of the title, which puts `link-def-attr`
on top, whose own `- match: $` then runs out on the same blank line and pops the
definition. Both unwindings landed *before* the blank line's only character, so
it came out at the root where ST keeps `meta.link.reference.def.markdown` and
ends it at the paragraph below.

**Two guards, both small:**

- `parse_next_token` does not create a branch point for a non-consuming `Branch`
  whose match lands at or past the end of a line being *replayed*. The one it
  would create is chained — opened inside an earlier branch's exhaustion replay
  — and the outer parse exhausts it on the next line, so its pop ops attach to
  the replayed line, which is the next line's baseline. Skipping it loses
  nothing: the parent rule fires again at the start of the outer line and the
  branch point is anchored there.
- `handle_fail`'s same-line retry rewinds to the end of the line rather than to
  column 0 when the line is empty. The alternative being swapped in is typically
  a `- match: '' pop: N`, and at column 0 its Pops land on the newline itself;
  past the end they land on the next line's baseline.

**That third place is what the note here had missed.** It had the mechanism
right — the pop is a boundary early — and then reasoned that no *position* could
fix it, because both "before the blank line" and "at column 0 of it" read the
same. A position past the end of the line is neither, and `ScopeRegionIterator`
wraps it onto the line after. The conclusion drawn from that gap — that ST must
be leaving already-coloured text alone, a different replay contract — was built
on it and was wrong.

**Corpus 1 → 0, and every folder is at zero.** `make bench` unchanged.
`a_blank_line_that_ends_a_construct_is_still_inside_it` is the regression test —
Markdown's shape in fifty lines of YAML — and it fails with either guard removed,
which was checked by removing them.

**The lesson is cheaper than the fix was.** #677 was found by searching
upstream's tracker for the file name. Four of the changes in this fork came out
of their open PRs, and this one had been sitting there under a title that names
the construct: *Defer LRD blank-line pop to next-line baseline*. Search first.

**Changes 26, 27, 28 and 29 cost nothing.** `make bench` over three runs is 51.0–52.5 /
45.6–46.4 / 30.7–31.8 µs per line (Rust / TypeScript / HTML), against
51.4–51.7 / 45.9–46.8 / 31.1–31.9 before them. The corpus still runs whole in
37 seconds, plus 86 for the debug prefilter half.

## 30. A version 1 capture that goes backwards gets no scope — `parser.rs`

Sublime's Compatibility section, "Regex Capture Group Order": in a version 1
syntax a capture group that begins *before* the last one that applied is
dropped. `build_capture_ops` applied every one of them whatever the file
declared, so all 164 version 1 definitions in the set were getting version 2's
behaviour.

**The documentation states the result the wrong way round, and the probe is the
only reason this went in the right way.** Its example is `(?:(x)|(y))+` over
`yx` — group 2 matches the `y` at column 0, group 1 the `x` at column 1 — and
the text says *`x` will not get scoped `identifier.x`*. ST 4206 answers the
opposite: `y` is bare and `x` keeps its scope
(`tools/sublime-oracle/probes/VerCaptureOrderV1.sublime-syntax`, the
`captures_v1` job). So the rule is not about the group's number at all. The
groups are read in capture-index order and one that starts behind the cursor is
skipped; on `yx` group 1 applies first and group 2 is behind it.

**Which cursor took a second probe**, because two readings survive that example
and they disagree about the commonest case in the format. Against the last
applied group's *end*, `((a)b)` loses its inner group — group 1 is `[0,2)` and
group 2 begins at 1 — and every nested capture in every version 1 definition
would quietly stop being coloured. Against its *start*, nesting is untouched.
ST keeps the inner group (`VerCaptureNestV1`, the `nest_v1` and
`nest_siblings_v1` jobs), so it is the start. `cab` under
`(?:(a)|(b)|(c))+` is the third: the cursor is carried from group to group, so
`c` at column 0 is dropped after groups 1 and 2 have applied — that one is
asked as well, since a rule that only compared with the group before it would
keep the `b`.

The mapping is in the order the YAML hash was read, so the version 1 walk sorts
by capture index rather than trusting it.
`a_version_1_capture_that_goes_backwards_gets_no_scope` is the test.

## 31. A version 1 `push:` of several contexts clears their sum — `parser.rs`

"Multiple Target Push Actions with `clear_scopes`". A `push: [context2,
context3]` where both carry `clear_scopes: 1` takes *two* atoms off in a
version 1 syntax, before either `meta_scope` goes on; version 2 interleaves
them — clear, push, clear, push. So the documentation's example scopes `abc`
`meta.ctx2 meta.ctx3 identifier`, with the file's own `source.lang` cleared
away, where version 2 leaves `source.lang meta.ctx3 identifier`. This emitted
version 2's interleaving at both versions.

**The two phases answer differently, and ST says so.** The trigger token sees
the sum; the column *after* it sees version 2's interleaving —
`source.lang meta.ctx3`, not `meta.ctx2 meta.ctx3`
(`probes/VerMultiClearV1.sublime-syntax`, the `multiclear_v1` job, whose last
three columns are the half a reading of the paragraph alone would have got
wrong). So the initial phase clears the sum and pushes the meta scopes over it,
and the non-initial phase puts that back with a `Restore` and applies them one
context at a time. Getting only the first half right would leave every line
after the push inside a scope the file had cleared.

`summed_push_clear` is the amount — `All` swallows the rest, being already
everything there is — and
`a_version_1_push_clears_the_sum_for_its_trigger_alone` is the test.

## 32. A version 1 `embed:`'s escape is outside the context that holds it — `parser.rs`

"Embed Escape Match and Meta Scopes". The text an `escape:` matches gets neither
the `meta_scope` nor the `meta_content_scope` of the context the `embed:` fired
from, in a version 1 syntax; `exec_escape` popped back to that context and left
it on the stack for the escape's own captures, which is version 2.

The documentation's example is a `'`-delimited embed inside a context carrying
`meta.group` and `meta.content`: the closing quote comes out `punctuation.end`
alone at version 1 and `meta.group meta.content punctuation.end` at version 2.
ST agrees at both (`probes/VerEscapeV1.sublime-syntax`, `escape_v1` and
`escape_v2`) and adds the part the sentence does not say: it is *only* the
token. The column after the escape is back inside both scopes. So they come off
before the escape's captures and go back on after it — the shape a `set:`'s meta
scopes already have around their trigger — and `mcs_skipped` (change 11) is what
says how much of the `meta_content_scope` was ever pushed, since a version 2
host embedding through an `embed_scope` never pushed all of it.

`a_version_1_embed_escape_is_outside_the_context_that_holds_it` is the test.

## 33. A refused `extends` leaves a syntax that can still be parsed — `syntax_set.rs`

`resolve_extends` refuses inheritance in three cases: a parent that cannot be
found or is circular, a parent of a different `version`, and multiple parents
that do not share a base. The first path marks the child `hidden` and gives it
an empty `main`, with the comment "so that `ParseState::new` won't panic if this
syntax is still accessed". The other two warn, take the child out of
`unresolved`, and carry on — so a definition that is *nothing but* an `extends`
reached the set with no contexts at all, no `main` and no `__start`.
`ParseState::new` indexes `context_ids()["__start"]`, so the first line of the
first file that resolved to it took the process down.

**It is a file the user writes.** `<install>/user/syntaxes/MyJava.sublime-syntax`
holding one `extends: Packages/Java/Java.sublime-syntax` and no `version:` key
is the whole reproduction: Java is one of the 172 definitions that declare
version 2, the child is version 1 by omission, and the reference says the
versions must match — it does not say the editor may fall over when they do not.
`a_user_definition_whose_parent_is_another_version_still_opens` is the
regression test and goes through `Syntaxes::load_from` with a real folder,
because that is the path that reaches it.

The fix is the one already written for the missing parent, applied to all three:
the two refusals record the child in `broken`, and the pass at the end runs over
`broken ∪ unresolved`. The child is hidden, gets an empty `main`, colours
nothing, and the editor lives. The "parent was not found" warning stays with the
syntaxes that is actually about.

Found by the audit against the reference — the version rule under "Limitations",
which is a sentence about what an author may write and turned out to be a
sentence about what this crate does when they do not.

## 34. A `pop: N + embed:`'s escape still wears the context it left — `parser.rs`

The reference's own example under "Using pop with another action" is a
`paragraph` context with a `meta_scope`, whose ```` ```py ```` fence fires
`pop: 1` and embeds Python. ST scopes the closing fence with that
`meta_scope`; this had it bare.

**Nothing in the reference says so either way** — it is the cross-product of
two entries, which is the shape of every question this fork has had to ask ST
rather than read. `probes/reference/action_pop_embed.sublime-syntax` is the
case and the columns either side of the escape are what make it a
*retarget* rather than a deferral:

| column | ST | why |
|---|---|---|
| the `push` trigger | `m.para` | a `meta_scope` covers the pattern that pushes it |
| the `<` firing `pop: 1 + embed:` | no `m.para` | the pop is a lookahead — the reference does say this one |
| the embedded text | `m.embedded`, no `m.para` | so the pop really did happen, at the trigger |
| **the escape** | **`m.para`** | on for that one token |
| the character after | none | and gone again |

So the frame is off the stack for everything except its own escape, and by the
time the escape fires nothing on the stack can say what it was. `EscapeEntry`
carries a `holder` — the frame the `pop:` unwound, remembered at the pop —
and the escape pushes its meta scopes before its captures and pops them after.

Version 1 wants none of it: there the escape is outside the context that holds
it altogether, which is change 32, and the holder is off the stack already.

Found by the reference audit's ST pass — the one divergence in 62 comparable
cases, and one the documentation could not have produced.

**Changes 30 to 34 cost nothing, and the corpus does not move.** 584,426
assertions, 0 failures, every folder still at zero — which is the finding as
much as the fix: no file in upstream's corpus exercises any of them, so nothing
but the specification and ST could have found them. `make bench` over four runs
is 51.1–52.5 / 46.1–46.9 / 30.9–31.7 µs per line (Rust / TypeScript / HTML)
against 51.0–52.5 / 45.6–46.7 / 30.7–31.8 before them; the set loads in
9.1–9.5 ms. The corpus runs whole in 37 s, plus 86–89 for the debug prefilter
half.

## 35. `unIndentedLinePattern` is spelled with a capital I — `metadata.rs`

`MetadataItems` is `#[serde(rename_all = "camelCase")]` over
`unindented_line_pattern`, which comes to `unindentedLinePattern`; every
`.tmPreferences` file spells the key `unIndentedLinePattern`, and Sublime spells
this one that way and no other. So the value was dropped on load — silently,
because `KEYS_WE_USE` has the spelling right and every other item in the file is
read. 0 of the 145 scopes in the dump carried one, against 59 carrying an
increase pattern.

One `#[serde(rename)]`. It was left out of this fork for months on the argument
that a patch here has to be worth carrying and the cost of this one is
`#define FOO {` opening a block — an argument that stopped applying the moment
the fix was written for the upstream branch, since the alternative was the two
trees disagreeing about a file.

**It is a feature here, not just a patch.** `SyntaxRules::unindented_line` is
the pattern, `is_unindented` the question, and it is asked in three places,
because "excluded from indentation engine" — C++'s own comment on its
pattern — has to mean all three or it means nothing: `opens_block` and
`closes_block` answer `false` for such a line, and `indent_after` puts the
question to the line *above* instead, so `void f() {` followed by a `#define`
still indents the body and a `#define` after a statement leaves the next line
where that statement was. One line of history is all `Indenting` carries, so a
run of directives answers from the last of them.

**And it found a selector bug the moment it could read anything** — change 36.

## 36. A scope selector is a grammar, not a `split` — `selector.rs`

`ScopeSelectors::from_str` splits on `,` and `|` and stops there. There is no
`&`, no grouping and no error: `(source.c | source.c++ | source.objc |
source.objc++) & comment.block` parses into four selectors, one of which is a
bare ` source.c++ `, so `does_match` answers `Some(MatchPower(2.0))` for the
stack `[source.c++]` — a file that is not in a comment at all.

C++'s `Indentation Rules - Comments` is that selector, and the only thing it
carries is `unIndentedLinePattern: .` — every line unindented, *inside a block
comment*. Taken at face value it says every line of every C++ file is outside
the indentation, which is exactly what change 35 produced on its first run:
`void f() {` stopped opening a block.

Nothing here noticed before because that key was the one thing the spelling bug
hid, and it is the only field those comment files carry.

**So the grammar is implemented.** `,` and `|` are union and the loosest, `&`
is conjunction and binds tighter, ` -` is exclusion and tighter still — written
with a space in front, because a scope name may contain a dash
(`entity.name.function.post-blit`) and always could — and `( … )` groups. A
parsed expression is flattened to a union of simple selectors, which is what
`ScopeSelector` can hold and what `does_match` is written against; distributing
is also what makes `a - (b & c)` expressible, since it is `(a - b) | (a - c)`.

**The precedence and the scoring are ST's, asked and not assumed.**
`sublime.score_selector` takes a scope string and a selector and answers with a
number, which settles both halves at once — the `selectors` job in
`tools/sublime-oracle/` is the twenty-four cases and
`conjunction_and_grouping_answer_as_sublime_text_does` is the test that pins
them:

- `(source.c | source.c++) & comment.block` scores **0** on `source.c++` and 32
  with the comment on the stack. A conjunction is not a descendant path.
- `source.c | source.c++ & comment.block` scores 4 on a bare `source.c`, so `|`
  binds *looser* than `&` — the reading that would have been guessed the other
  way round.
- On `source.c++ comment.block`: `source.c++` scores 4, `comment.block` 32, the
  path `source.c++ comment.block` 36 — the two added — and the conjunction 32,
  the larger of the two, in either order. So a conjunction scores as the
  strongest of its operands, and `MatchPower` follows that rather than summing.

`ScopeSelector` gains one field, `conjuncts`, which is what a `&` puts there.
That is a change to a serialised type: `assets/default.themedump` is a
serialised dump and had to be regenerated (`make themes` on the branch), and until it was,
`ThemeSet::load_defaults` aborted the process on a nonsense allocation — the
same landmine the packdumps had, found the same way.

`Syntaxes::rules_for` needs no `&` guard any more, and the comment saying why it
briefly had one is at the site.

## 37. Four indentation keys are dropped before anything can read them — `metadata.rs`

`KEYS_WE_USE` is the filter every `.tmPreferences` setting passes through, and
three of the indentation keys Sublime writes were not in it:
`indentSquareBrackets` (9 files), `preserveIndent` (12) and `indentOnPaste` (1).
A key not in that list is dropped while the entry is being merged, so no field
could have read them and adding one to `MetadataItems` would have changed
nothing. `indentParens` (5 files) was the odd one out: in the list, on the
struct, and simply never asked for by anything.

They are the half of the indentation rules that is not a pattern. A pattern
cannot count brackets, so "an unclosed `(` at the end of a line indents the next
one" has to be a flag, and `preserveIndent` is the same shape for text arriving
in a block: whether a reindent may touch the indentation it came with.

Three lines in `KEYS_WE_USE`, three `Option` fields, and four accessors on
`ScopedMetadata` beside the ones that were already there. No parser code is
touched, and the bench is unchanged by construction — this is load-time
metadata, read once per document.

**What the keys mean was measured, not read.** The reference gives each of them
a sentence and never says what a language that does not mention one gets, which
is the only question that matters when most of the files carrying them are
turning something *off* — all five `indentParens`, six of the nine
`indentSquareBrackets`, nine of the twelve `preserveIndent`. `tools/sublime-oracle/`'s `indentation` probe presses Return in
ST at the end of `foo(a,` and `x = [1,` in nine languages and reindents a flat
block in five, and the answer turned out to be a file: ST's **`Default` package
ships a `.tmPreferences` scoped to bare `source`** carrying
`indentParens: true`, a brace `increaseIndentPattern`, and — in
`Indentation Rules - Comments`, scoped to `comment` — `preserveIndent: true`.
That package is closed. It is not in `sublimehq/Packages`, so it is not in
`.syntaxes/` and no fetch will ever bring it, which is why the editor supplies
the flag half of it in `Syntaxes::rules_for` with the measurement written at the
site. So: parens on for `source.*`, square brackets off, preserve off outside a
comment, and plain text — which has no metadata at all — gets none of it.

Two things the probe settled that are deliberately *not* implemented here. The
fallback's brace pattern would hand an `increaseIndentPattern` to every
`source.*` language that ships none — Clojure, TOML, Lisp, R — which is a change
to three hundred languages rather than to the keys this is about. And
`preserveIndent`'s real home is a *scope* (a heredoc, a block comment), which
`rules_for` cannot reach: it answers for the file's own scope, deliberately, so
that a keystroke gets an exact answer now rather than the right one a frame
late.

**Upstream, not a fork.** The three names in a list is the whole patch, and the
cost of not having it was never worse than a `#define FOO {` opening a block.
*Ported* to the branch, with `the_indentation_flags_are_read` over
`testdata/`'s own Go, JSON and Rust files as the repro — Go turns all three off,
JSON turns one on, and Rust mentions none, so "not said" cannot pass as `false`.
`assets/default_metadata.packdump` is regenerated with it: the dump is a
`Metadata`, three new fields change its shape, and until `make packs` had run
every `load_defaults` with the metadata feature on came back
`InvalidTagEncoding(6)` — the same landmine the themedump had. The guard here is
`the_vendored_parser_is_still_patched`, which now greps for
`"indentSquareBrackets"` as well.

## 38. A definition can be given back — `syntax_set.rs`

Not a correction: an API upstream has no equivalent of, and the only change
here that is about memory rather than about what a line comes out as.

A `SyntaxReference` carries its contexts twice. `serialized_lazy_contexts` is
the bytes they were dumped as, always; `lazy_contexts` is the `OnceLock` the
first parse fills with the linked `Context`s, the `CaptureMapping`s and the
`Regex`es — and once Oniguruma has compiled the patterns in one of them, a
language of any size is a megabyte or two, most of it on the C heap where
nothing in Rust can see it. There was no way to ask which syntaxes were
carrying that, and no way to stop.

For a highlighter run over a corpus that does not matter, because the process
ends. For an editor it is a cache with no end to it: measured over the worker,
forty languages opened one after another took it from 15 MB to 63 MB and left
it there, whether or not a single one of those files was still open.

`is_materialized(index)` answers whether a syntax is carrying the second copy,
and `forget_contexts(index)` takes it back — `OnceLock::take`, so the next
parse unpacks the bytes again exactly as the first one did. `&mut self` is the
whole safety argument, since a materialized context is handed out as
`&Context`. A `ContextId` is a pair of indices into a deterministic dump, so it
still means what it meant across a forget: nothing that holds one — a
`ParseState` in a checkpoint, most of all — has to be told.

The editor's side is in `src/workers/highlight.rs`: each `DocCache` records the
definitions its passes had to unpack, which is how a language *embedded* in a
document is kept (nothing about the name `index.html` says the set will need
JavaScript), and a document closing hands back everything no remaining one is
filed against. The same forty languages then plateau at 22 MB. A wrong guess
costs one unpack and cannot repeat, because the pass that needs it files it
under itself.

## 39. Non-consuming actions end the line at Sublime's limit, and `main` by name is not the file — `parser.rs`, `yaml_load.rs`, `syntax_set.rs`

Upstream's #706 stops a `set` loop by remembering each state and stepping one
character on. ST does neither. It counts zero-width `push`, `set`, `branch` and
`embed` actions at one position, and a `fail` retry with them; pops are free. It
takes `NON_CONSUMING_ACTION_LIMIT` of them, then leaves the rest of the line
unread and starts the next line from the context it reached. The `set_loop_*`
reference cases are ST's columns for it.

Those cases also showed two things about `main`. A rule naming `main` enters it
without the file's scope, which only a `scope:` reference brings, so it links to
`__named_main`. And the file level holds `main`'s `meta_content_scope`: it
outlives the first `main` being set over or popped, and only that rule's trigger
does not see it (`file_level_meta_content`, the `self_main_*` cases).

## 40. The search cache survives a rewind — `parser.rs`

Each entry now says where its search began: no match lies between there and the
one it holds, so it answers any later search from that point on. Upstream keeps
no such position and so clears every entry on every `fail`, and each pattern
that matches nowhere further on scans to the end of the line again. A minified
line opens a branch at nearly every `(`, so that was the square of its length:
the first window of a 1.5 MB minified bundle went from 19 s to 2.4 s with this
and change 41, its last window from 88 s to 7 s.

A rewind re-searches the one pattern from the rewind point. Searching only the
starts between there and the entry's own was tried and is wrong: Oniguruma's
range bounds where a match may *end* as well as start (the same fact change 18
rests on), and C# and SQL lost assertions.

Whether a match *does* anything — a push under the depth limit, a `fail` with
somewhere to go — is asked of every answer, cached or not, because it depends on
the state, which moves under the cache. And the match is lent rather than
copied: most lookups are hits, and only the best candidate's region is kept.

## 41. A branch point's prefix is copied when its line is done — `parser.rs`

`prefix_ops` was a copy of every op emitted so far on the line, made as each
branch point was created — the length of the line so far, at nearly every `(` of
a minified one. Only a branch still open when its line ends ever reads it, for a
cross-line `fail`. So a branch point records `Prefix::Pending` with how many ops
precede it, and the copy is taken when the call that made it returns, or before
a `fail` cuts `ops` below that length. `call_depth` names the call, because a
replay is a call inside another with ops of its own.

## 42. A context's patterns are walked once — `syntax_definition.rs`

`MatchIter` re-walked a context's `include`s for every token, allocating two
`Vec`s each time, for an order that cannot change once the set is linked — a
fifth of the parse. `pattern_runs` walks it once and keeps it on the `Context`
as runs of consecutive patterns. The cache is derived from the patterns, so it
has no say in equality; `context_iter` is unchanged.

## 43. A line can be parsed a slice at a time — `parser.rs`

`parse_line_pausable` stops between two tokens when asked and answers `None`,
and handed the same line again goes on from that token with everything it had
(`LineWalk`: position, ops, the search cache, the loop guards). The editor's
colourer serves every open document from one thread, and a minified line is
seconds of work; without this a small file opened beside a large one waited for
the line in progress. It pauses only the line itself, never a replay inside it.

`the_parser_agrees_with_itself_paused_mid_line` parses all of upstream's corpus
both ways, pausing at every chance, and asserts the ops and corrections are
identical; `make conformance` runs it. What still cannot be cut is a single
regex search: JavaScript's object-key lookahead holds `\[ .* \]`, which reads
to the end of the line from every `[`, and on that bundle one search is 1.2 s.

## 44. An `include` cycle is walked once — `syntax_definition.rs`

Two contexts that include each other sent `MatchIter` round the cycle for ever,
growing its stack until the process was killed: upstream's #709, which skips
the same way. An `include` of a context the walk is already inside is passed
over (`MatchIter::enter`), since its patterns are ones the walk yields anyway.
`contexts_that_include_each_other_still_parse` is the repro.

## 45. A regex that reaches the set has compiled — `yaml_load.rs`, `syntax_set.rs`

`Regex::regex` compiles with `expect`, on the promise that every pattern was
tried at load. Two kinds were not, and both are a file in the user's
`syntaxes/` folder away from a panic (upstream's #564, from the other end):

- **`first_line_match`** was never tried. It is now, and a definition whose one
  cannot compile is refused at load like any other bad regex.
- **An `extends` child** loads its regexes unvalidated, waiting for the
  parent's variables. When that `extends` was refused (change 33), or the
  merged regexes still did not compile, the child stayed in the set with them.
  It is refused now, and a refused child whose regexes do not compile on their
  own keeps no contexts.

`a_first_line_match_that_cannot_compile_is_refused_at_load` and
`an_extends_child_whose_regexes_cannot_compile_parses_without_them`.

## 46. The set loads its contexts as bytes, and the search cache hashes a pointer once — `dumps.rs`, `syntax_set.rs`, `parser.rs`

Upstream's #719 and the hash from #720, taken as their PRs have them so they
come out when those merge. `serialized_lazy_contexts` was decoded one `u8` at a
time through serde's sequence visitor; it is a byte buffer now, read from the
slice in one copy, and the dump writes both the same way, so no dump changes.
`SearchCache` is keyed by a pointer and hashed it with FNV's eight dependent
rounds, about forty times a token; one multiply does. `fnv` is gone with it.
`make bench`: the set loads in 5.8–6.9 ms from 9.6–9.9, and a Rust line costs
38.2–39.8 µs from 40.6–43.5; TypeScript and HTML move within noise.

## 47. Dumps go through `serde-wincode`, and `plist` is at least 1.10 — `dumps.rs`, `Cargo.toml`

Upstream's #694 and #703, taken as their PRs have them. `bincode` is
unmaintained (RUSTSEC-2025-0141) and `serde-wincode` writes the same format:
upstream's own tests load the dumps `bincode` wrote, and a theme or metadata
dump rewritten by it decompresses to identical bytes (only the zlib streams
inside a packdump differ). It has no `std::io` writer without its own `std`
feature, so a dump is serialised into memory and written in one go, which is a
build's and a cache save's cost, never a load's. `plist` below 1.10 pulls a
`quick-xml` with RUSTSEC-2026-0194 and -0195; the lock already had 1.10, and
the manifest now cannot resolve lower. `make bench`: the set loads in 6.3–6.9
ms, lines within noise.

## The plan of work

Only what is outstanding. Items are cut as they land — six were cut in the pass
that wrote this, and their reasoning is in the commits.

**The spine, on the user's instruction: we fix these ourselves and submit a patch
upstream.** Drift is expected. What is not acceptable is drifting *without the
evidence*, so every change carries its probe, its per-language number and its
bench figure — see "How a parser change gets justified here".

### Where the numbers stand

Moved here from `md/syntax.md`, which held them while there was still something
about *this project* outstanding. There is not: what is left is the fork's, so
the numbers live beside it.

| | |
|---|---|
| the corpus | **0 of 617,991** assertions fail, in one whole run. Every folder, all 212 files |
| what is not asked | **5,076** symbol assertions (`@`), which need a symbol index this editor does not have. Printed by the run, never counted as passing |
| `make conformance`, whole | **37 s**, plus 86 s for the debug prefilter half. Nothing is left out |
| `make bench` | **38.2–39.8 / 37.4–42.0 / 26.9–27.7** µs per line over four runs (Rust / TypeScript / HTML); the set loads in 5.8–6.9 ms |
| the build | 202 of Sublime's definitions, 0 skipped, 137 third-party, 1 unresolved context reference — which the build names every time |

`make corpus LANG=Java` is one folder and every failure it has, in under a
second — which is what it always claimed to be and was not: `MURCI_CORPUS`
reached only the per-folder assertion, so the target ran the whole corpus and
printed sixty examples. `conformance::run` reads it now, matching the folder of
the name *relative to the corpus root*, so `Java` is `Java/` and not
`JavaScript/` as well.

`EXPECTED` in `src/syntax/sublime.rs` asserts every folder's count exactly, in
both directions — a folder that got worse and a folder that got better both
fail. It is the thing that will tell you what a change did.

### The two hangs — both settled, and both are in the changes above

Nothing outstanding: #691 is change 19 — including ST's own answer to the
definition it fires on, which was the last thing open on it — and #692's second
half is change 20. Change 39 replaces upstream's #706 guard for the third shape,
contexts that `set` each other without consuming anything.

### What is ours to send upstream

#631 asks for one cluster per PR with a minimal synthetic repro. All of these
have one, and none is in their tracker.

**All of it is ported and committed**, on `syntect-parser-fixes` in the
upstream clone at `$UPSTREAM`, and published as upstream's PR #705, whose
branch is merged with the master this fork is vendored from.

**Two copies, one code, and neither waits for the other.** This copy is what
the editor builds, so a fix lands here first and ships without waiting for
upstream; the clone is what upstream reads, so the same fix goes there too, in
the same sitting. `src/` is the same code in both — **the same code, not the
same bytes**: the branch has the `MURCI FORK:` markers and the paths into
`tools/sublime-oracle/` stripped out of its comments, because upstream has no
use for either. A test upstream's suite carries goes in both, though only the
clone can run it.

**The one difference on purpose is change 38** (`is_materialized`,
`forget_contexts` in `syntax_set.rs`): an API for the editor's memory, not a
correction, and so not part of that PR. Anything else the check below prints is
drift, and is fixed before either side is committed.

`$UPSTREAM` is wherever that clone is on this machine — it is not in this
repository, and nothing here knows where you keep it. The check is
comments-blind, and also names a file that exists on one side only:

```sh
UPSTREAM=../vendor/syntect   # wherever the upstream clone is
for f in $( { (cd vendor/syntect/src && find . -name '*.rs'); \
               (cd "$UPSTREAM/src" && find . -name '*.rs'); } | sort -u); do
  [ -f "vendor/syntect/src/$f" ] && [ -f "$UPSTREAM/src/$f" ] \
    || { echo "ONE SIDE ONLY: $f"; continue; }
  diff <(grep -vE '^[[:space:]]*(//|///|//!)' "vendor/syntect/src/$f") \
       <(grep -vE '^[[:space:]]*(//|///|//!)' "$UPSTREAM/src/$f") >/dev/null \
    || echo "DIFFERS: $f"
done
```

It should print `DIFFERS: ./parsing/syntax_set.rs` and nothing else — change
38. Every file it does not print is the same code.

**Before touching the clone, bring it up to date.** Commits reach the PR from
more than one place, so fetch the branch and fast-forward first; a clone left
behind is a push that is refused, or a fix written against code the PR no
longer has.

**Before pushing, run what upstream's CI runs — `.github/workflows/CI.yml`
there is the list, and none of it runs here.** `make check` passes whatever
these say, which is how a build broken for months reached the PR:

- **Every feature set, not only the one the editor builds.** This editor turns
  `yaml-load` on, so code that calls into `yaml_load` from outside it builds
  here and fails without the feature. CI runs `cargo hack --feature-powerset`;
  `cargo check --no-default-features --features regex-fancy,default-syntaxes`
  is the case that caught it.
- **`cargo fmt --check`**, which fails the job on layout alone. Run `cargo fmt`
  in the clone and carry any code line it moves back into this copy, or the
  drift check, which is not whitespace-blind, reports it.
- **`cargo test`**, including the `public_api` snapshot: a change to anything
  `pub` updates `tests/snapshots/public-api.txt` in the same commit
  (`UPDATE_SNAPSHOTS=yes cargo test --test public_api`). It installs a nightly
  through `rustup`, so where there is no `rustup` it cannot run, and the
  report says it was not run.
- **`RUSTDOCFLAGS='--deny warnings' cargo doc`**: a broken intra-doc link is a
  failed job.

The first ten commits are the changes that stand on their own, ported by hand
into upstream's shape — their tests, their `testdata/Packages` (v4050, not the
corpus here), their `known_syntest_failures*.txt` regenerated where a change
moves them. The eleventh brings the remaining twenty-four over wholesale, and
says what each file gains. `cargo test` passes whole there, and `make syntest`
/ `make syntest-fancy` agree with the recorded tables.

**Upstream's own corpus goes 34,874 failing assertions to 141, with no panics
left**, which is the first end-to-end number this fork has ever had against a
tree that is not ours: ASP, Batch File, JSP, LaTeX, PHP, Python, Rails, Java,
TypeScript and Markdown all reach zero, Haskell 50 → 6, Bash 285 → 62, Zsh
604 → 15.

**The 141 that remain have been read, and none of them is a parser
difference.** Two causes, and ST settled both:

- **Five files are stale test data** — v4050's assertions against v4050's
  definitions, four years behind the corpus this fork measures on. Asked of ST
  with its own current definitions (the `residue` job, the files copied byte for
  byte), it fails *more* of them than we do: Bash 543 against our 62, Zsh 381
  against our 15, C#11 64 against our 35, Haskell 14 against our 6. C# Generics
  is 3 either way, its test file no longer exists upstream at all, and its
  definition has moved 4,549 lines.
- **Four files are upstream's own harness**, and that is the part worth sending:
  `git_config` (17), `syntax_test_clojure.clj` (1) and the two shebang files
  (1 each). Their bytes are *identical* to the current corpus, their definitions
  are identical too, **ST passes all 2,025 assertions in them**, and this parser
  passes all 11,654 of them through `conformance.rs` — 3,775 in `git_config`,
  7,762 in `clojure.clj`, 57 and 60 in the shebang files, zero failures. Only
  `examples/syntest.rs` fails them.

  Both causes are ones this fork's own harness fixed years ago: an assertion at
  a column *past* the end of the line under test, which ST resolves into the
  next row because `text_point` overflows — upstream's #654, and
  `probes/past_eol.probe` is the record — and an assertion line indented before
  its testtoken, where their harness and ST disagree about which column `<-`
  names.

**Their harness is fixed on the branch, and the table is 141 → 85.** Both rules
were probed before they were written, because the first attempt at one of them
was wrong in a way only the corpus caught:

- **The closing testtoken is everything after the quoted path.** Their header
  regex kept only punctuation, so the `clojure` in `#! SYNTAX TEST "…" clojure`
  was not treated as one and every assertion in the two shebang files compared a
  selector ST would have clipped. Upstream's #678, and this fork's own
  `probes/tail_*.probe` are the record.
- **A column past the end of the line is the corresponding column of the next
  row.** `probes/past_eol_next_row.probe`, `…_first_column.probe` and
  `…_empty_line.probe` are the three that pin it: the first passes for
  `comment.line` — the assertion line below — the second fails for
  `punctuation.definition.comment`, which is only that line's first column, and
  the third shows an empty target line has all of its columns compared rather
  than none. Upstream's #654.

  The first attempt at this fixed the four files and broke seven others (ASP 13,
  HTML 13, Rails 13, Java 11, Go 2 …), all in the replay path, where the
  corrected line's own runs were being handed in as "the line after". Their
  harness now builds the runs of every buffered line in a first pass. **The
  corpus is what said so** — the four files it was aimed at were green either
  way.

  `Bash 62 → 26` was not aimed at at all: a third of that file's failures were
  past-EOL assertions being measured against the wrong text.

What is left there is 85, and all of it is stale test data against v4050.

Three things had to be fixed on their side for that to run at all, and each is
a finding: `assets/*.packdump` cannot be read once `MatchOperation::Push` gains
its `pop_count` (their `cargo test` aborts on a 7-exabyte allocation until
`make packs` is re-run); their `examples/syntest.rs` has to re-walk the file
from the top after folding in corrections, because a `Restore` in a corrected
line can be paired with a `Clear` on a line that was not corrected — Java panics
with `NoClearedScopesToRestore` otherwise; and two of their own tests assert
pre-fork behaviour (`can_parse_backrefs`, and the v1 half of
`v2_push_multiple_clear_scopes_each_applies`).

Those three, and the upstream test modules generally, are the reason the fork's
own copies of them are now the corrected ones: the fixes were synced back, so
the trees stay identical.

Two things came out of the port that nothing here could have found:

- **The stray zero-width `fail` hang** — change 4's other half, now fixed in
  both trees. Their `branch_fail_nonexistent_name` is the definition; see
  change 4.
- **Four of the six panics in upstream's own syntax-test harness are change
  8**, in `ScopeRegionIterator::new(replayed_ops, &record.line_text)` — ops
  from one line walked over another's text. Java, TypeScript, Python, Bash and
  Zsh stop crashing it, and their `1`s in the known-failures table turn into
  the numbers those files have always failed (33,243 / 230 / 66 / 285 / 604).
  The table was recording the crash. The sixth was inside the parser and is
  #657's — **and it is gone too, with the rest of the fork**: Markdown passes
  that corpus whole, and a full run has no panic left in it at all.

- [x] **Change 8 — a correction that names its line.** *Ported.* The strongest of the four:
      upstream's positional contract and its "in case multiple cross-line fails
      fire on the same parse_line call" append sit ten lines apart in one function,
      and pairing the i-th entry with the i-th buffered line is worth 1,800 failing
      assertions. A better shape than #655's fix, which keeps the contract and
      dedups the appends.
- [x] **Change 4** *(ported)* — a `fail` naming a branch point nobody opened is a rule, not a
      full stop. `a_fail_for_a_branch_point_nobody_opened_has_no_effect` is the
      repro; CSS's `- match: ';' fail: property-or-selector` is the real file. Note
      the relation to #660 and to #692's second change: three predicates, one class
      of bug — a `fail` that quietly stops meaning anything.
- [x] **Change 5** *(ported)* — `find_parent_index` takes the first matching path where
      `find_id` and the `name_to_index` fallback both take the last.
      `a_real_update_lands_a_set_that_links` is the repro. Distinct from #673,
      which is in the same function's neighbourhood.
- [x] **Change 36 — a scope selector is a grammar.** Written, in both trees:
      `&`, `( … )` and the precedence between them, with ST's own scores behind
      every rule. One field on `ScopeSelector`, which means
      `assets/default.themedump` is regenerated.
- [x] **Change 24 — a replay that does not nest.** *Ported* with the wholesale commit rather than on its own — it replaces their recursive replay with `replay_pending` / `run_replays`, which is a rewrite of `handle_fail` and not a hunk. Splitting it out for a PR of its own is work that is still to do. The one with the clearest
      repro of all of them: two loops over the same buffered lines, and the
      alternative the parser abandoned wins because it happens to finish last.
      It is the tail of their own replay-arbitration cluster (#655 – #663, #666,
      #681 – #690) and settles it from a different direction — one driver, no
      recursion, bounded by the alternatives that exist.
- [x] **Change 26 — a `pop: N + branch:` that unwinds only when it first fires.** *Ported* with the wholesale commit, which brings change 7 with it. As a PR of its own against master it is still *not portable*: it sits on change 7, which is their own #667 + #687 and is not merged, so there is no `Push { pop_count }` to hang it on. It goes as a follow-up when those land.
      Worth 2,875 assertions on its own and the easiest of these to argue: the
      rewind re-emits the trigger by hand and the list of what it re-emits was
      simply missing an entry, which `lookahead_unwind_ops` makes one function
      both callers use. `a_pop_n_branch_unwinds_what_it_names_on_the_retry_as_well`
      is the repro. It sits on top of change 7, so it goes with it or after it.
- [x] **Change 27 — the cross-line half of #664.** *Ported* with the wholesale commit. As a PR it is a follow-up to #664 by construction, and #664 is not merged. Their own PR does the
      fall-through for a branch that runs out on the line it started on; the
      replay path still steps one character past the match, which is the same
      bug they are fixing, one arm over.
      `a_branch_that_runs_out_on_a_later_line_hands_the_position_back_too` is the
      repro, and Java's `package apple dot` is the real file. Send it as a
      follow-up to #664 rather than on its own.
Change 29 is *not* in this list: it is upstream's #677, applied here. Nothing to
send; what it wants is a comment on their PR saying it fixes the same file for a
second implementation.

- [x] **Change 28 — an empty component of a scope name is not an atom.** *Ported* (Haskell 50 → 49 in their table, both engines). Two
      lines, ST's answer on record, and it is not only about a test file: a
      `.tmTheme` selector with a doubled dot in it silently matches nothing
      today. `an_empty_component_of_a_scope_name_is_not_an_atom` is the repro.
- [x] **The `unIndentedLinePattern` spelling.** One line. *Ported*, and now
      carried here as well — change 35.
- [x] **Change 34 — a `pop: N + embed:`'s escape.** *Ported* (the test asserts every column but the trigger, which needs #687). Two fields and a push/pop
      pair, with ST's columns for the reference's own example as the argument.
      It is the kind upstream takes: a documented example that comes out
      differently, and a repro built from the documentation rather than from a
      language.
- [x] **Change 33 — a refused `extends` leaves an unparseable syntax.** *Ported.* The
      smallest of all of these and the only one that is a crash: two lines in
      `resolve_extends` and a pass that already exists for the missing-parent
      case. Upstream wrote that guard and its comment says exactly why; the two
      other refusals were simply not routed through it.
- [x] **Changes 30, 31 and 32 — the three ungated version 1 behaviours.** *Ported*, one commit each; 31 changes the v1 half of their `v2_push_multiple_clear_scopes_each_applies`, which asserts the opposite of what the reference says, and the commit says so. One
      PR, or three; they are independent and each is a documented sentence with
      ST's answer beside it. Upstream gates the other three of Compatibility's
      six, so this is finishing a table it already has rather than proposing
      anything. Send the probes' definitions as the repros — they are the
      reference's own examples — and say in the capture-order one that the
      documented *result* is reversed, since a reviewer reading the docs will
      otherwise think the patch has the rule backwards.

### The colouring that is still wrong, by language

- [x] **C# and JavaScript are attributable after all — the definition drift is
      not the cause.** Our parser was run against **ST 4206's own copies** of both
      definitions: C# came out 265 against 263 with ours, JavaScript 236 against
      230. Unchanged, slightly worse. So all 493 are real parser differences and
      the caveat that stood on them is lifted.

      Two traps in doing that, both worth knowing: `build.rs` only re-runs when
      `build.rs` or `.syntaxes/stamp` changes, so swapping a definition into
      `.syntaxes/Packages/` does nothing until the stamp is touched — with
      `MURCI_SYNTAXES_OFFLINE=1`, or the fetch overwrites the swap. And
      `target/release/build/` holds *many* `murci-*` directories; the first
      one a glob returns is not the live one. Both produced a confident wrong
      measurement before being caught. `ls -dt … | head -1`.
- [x] **What C#'s 263 are.** All of them are in **one file**,
      `syntax_test_scope_C#7.cs`, across 27 lines, and all one construct: C# 7
      tuple types in signatures — `delegate (int foo, string bar) TypeName(…)`,
      `Example((int foo, float bar) val, …)`, `var abc = (any<T>(), fn())`. We stay
      in `meta.class.body.cs meta.block.cs` where `meta.delegate.cs`,
      `meta.sequence.tuple.cs` and `meta.method.parameters.cs` are wanted.

      **And the construct parses correctly in isolation** — three lines of
      `class K { delegate (int foo, string bar) TypeName(…); }` comes out exactly
      as the corpus asserts. So this is state from earlier in the file, as Batch
      File and Haskell were, and the first failure is at line 381 on
      `var abc = (any<T>(), fn())`.

      **The mechanism is `parens`, a six-alternative branch point** — `paren-lambda`,
      `paren-tuple-deconstruction`, `paren-cast`, `paren-group`, `paren-tuple-type`,
      `tuple-literal` — with `fail: parens` cascading through them. A tuple literal
      is the *last* alternative, so it takes five fails to reach.
- [x] **#664 landed** — change 10 above, with the two adaptations it needed and
      the numbers it moved (ShellScript 185 → 19; Markdown finishes). It was
      named rather than guessed:
      "when a same-line `branch_point` exhausts at a zero-width lookahead, rewind
      the cursor to the branch_point's original position and skip the same-name
      pattern on retry — letting the parent context's next rule fire". It is
      **ready for review, not draft**, it is the largest single mover in upstream's
      chain (their Java 9,774 → 1,987), and it is about exactly the machinery C#'s
      263 need. It also settles what
      `a_branch_whose_readings_run_out_still_finishes_the_line` deliberately hedges
      on, since that test asserts only what holds under any of the three readings
      upstream was choosing between.
- [x] **C#'s 263 came down to 7 with change 12**, not with #664. They were the
      `parens` cascade all along, and every branch point in it is opened by
      another one's replay — which is what change 12 is about. #664 moved their
      *shape* and not their count for the same reason.
- [x] **Rails 88 → 23**, and the 65 that went were HAML's, all one construct:
      change 13, an applied prototype read before the context it is applied to.
- [x] **Rails is at zero.** The 23 left in `syntax_test_rails.html.erb` were
      change 14, and they took 53 of ASP's with them: both syntaxes extend
      Sublime's HTML, and both were losing the captures of a rule made entirely
      of a variable the parent defines.
- [x] **Zsh's 10 were change 17**, not a branch rewinding to the wrong
      position. The trace has no `fail` on that line: the churn at the column
      after the assertion is a multi-context `set:` re-pushing what the initial
      phase had already pushed, with the Clear in it that time. ST's columns
      settled it, and PHP's last one went with it.
- [x] **Bash's 4 were change 18**, and ShellScript is at zero. `done` before a
      closing backtick cannot match `done{{cmd_break}}` with the backtick
      visible; ST reads it as the keyword because an `escape` ends the text the
      embedded syntax sees, which `` `done` `` on its own settles.
- [x] **C#'s 7 were change 24.** A `fail` that fired while a replay was running
      ran a replay of its own, and the outer loop then wrote its abandoned
      reading back over the inner one's. The cascade did reach
      `paren-tuple-type`; nothing was wrong with the branch machinery except
      that two loops were walking the same buffered lines. See change 24 above
      for the trace, and `csharp_tuple_type` in `tools/sublime-oracle/` for the
      columns it was measured against.

- [x] **Java's 2,977 went in one pass, and were two bugs.** Changes 26 and 27:
      a `pop: N + branch:` that unwound its frames when it first fired and not
      when a `fail` swapped the alternative in (2,977 → 102, and 2,875 of them
      were downstream of a single line), and a branch that ran out on an earlier
      line resuming one character past its own match inside the replay
      (102 → 9). Both were change-19 and change-7 shaped: machinery that was
      already right on one path and had never been carried to the other.

      **The last nine were change 28**, and they were nearly written off as a
      typo in upstream's file: `meta.annotation..identifier.java`, with two
      dots. ST passes it. An empty component of a scope name is not an atom,
      and we were interning one.

      Three things worth keeping from the way it went. **The thing that looked
      like somebody else's typo was ours**, and the only reason that is known is
      that it was asked of ST instead of reasoned about — four probes and a
      negative control, a minute of work against a confident wrong paragraph. The failures were grouped
      by their `got` before anything was read: nearly every one began
      `source.java meta.class.extends.java meta.path.java …`, which named the
      stuck frame, and the first line where that prefix appears named the line.
      And the minimal repro was built by copying the *shape* of the four
      contexts out of the definition into twenty lines of YAML — the fork test
      is that file, so what it pins is the parser and not Java.

- [x] **Markdown's 1 was upstream's #677**, and the answer here was to search
      their tracker before building anything. The note that stood here said it
      would take a different contract for the replay — a `fail` whose
      alternative assigns no scopes leaving the text it rewinds over coloured as
      it was — and that ST should be asked before anybody tried. That was wrong,
      and it was wrong in the direction that costs the most: it made a two-guard
      fix look like a rewrite, and it sat there for months.

      **#677's diagnosis is the one that was already written here**, sentence for
      sentence: the chained `link-title-continuation` + `link-def-attr-continuation`
      exhaustion emits the definition's pop on the previous line's `\n`, which is
      the blank line's baseline, and ST emits it one boundary later. What was
      missed is that a pop can be emitted *past* the end of a line and land on
      the next line's baseline, which is a third place for it to go — neither
      "before the blank line" nor "at column 0 of it". See change 29.

      `markdown_link_def` is still the probe and its columns are still the
      record; they now match ours in every one.

### The upgrade, when upstream's chain lands

#654 – #667 is one chain, seventeen PRs, and its lower half fixes panics (#655 a
byte-77 panic in Java, #657 an out-of-bounds panic in Java and Markdown). Its
running Java baseline is 18,953 → 245. It is worth an upgrade, not a port.

**And upstream is now rewriting the machinery all of that sits on.** #696 – #701
are a stacked draft series for syntect **6.0**: a differential scopedump harness
(#696), a mechanical split of `parser.rs` into a directory module (#697), the
interpreter state extracted into a `Core` (#698), a **trail-based branch
re-execution engine** behind a feature flag (#699), that engine made the default
with a new parse-output contract (#700), and the legacy op-correction engine
deleted (#701). The op-correction speculation machinery is exactly where about
twenty of our twenty-nine changes live — `handle_fail`'s truncation and
re-emission, the corrected-op arbitration, `replayed`, `replay_pending`,
`skipped_branches`. If that series lands, "re-apply by hand" stops being the
shape of the upgrade for those changes: each is a *question* to re-ask of a
different engine (does a branch that ran out hand the position back; does a
replay nest; does a `pop: N + branch:` unwind on the retry) with the fork test
that pins it as the way to ask. The eight we owe upstream are worth sending
**before** #701, since after it they no longer apply to any file that exists.
Nothing in the series had left draft when this was read.

- [ ] **Read #696 – #701 before any re-vendor**, and decide per change: carried,
      obsolete, or re-derived. The fork tests survive the rewrite; the diffs do
      not.

- [ ] **Watch for it merging** and re-vendor then, following "Moving it to a new
      version" below. Expect the chain, not one PR.
- [ ] **On that upgrade, drop what upstream has taken over.** Change 3 if #692
      merged with it (delete `zero_width_escape_fires`,
      `ZERO_WIDTH_ESCAPE_FIRE_LIMIT` and the block that reads them, then check
      `MURCI_CORPUS=Perl make conformance` still passes 16,537 assertions);
      changes 6, 7 and 9 if #646, #667/#687 and #669 land; change 8 if they take a
      line-tagged correction.
- [ ] **Re-check change 1 against the new `search` paths.** #675 and #687 both move
      what a search is bounded by, and a prefilter is a *necessary condition* that
      must stay one on both engines and on truncated searches.
- [ ] **Re-check change 5 against #673** if it lands: both are in `resolve_extends`,
      and ours may need restating rather than reapplying.
- [ ] **`make bench` and the corpus on that upgrade**, with before and after in the
      commit (workflow rule 5). HTML at 30.8 µs a line is the number to watch: it
      is where native `embed` is paid for.

### Harness parity, which is cheap and moves the number

Upstream found three bugs in their own syntax-test harness; ours is a separate
implementation of the same format and had two of them (#654 and #678, both fixed).
What is left:

- [x] **#674 — assertions live on comment-only lines.** Asked of ST rather than
      argued: `probes/prefixed_assertion.probe` is two assertion lines behind a
      `b `, and `run_syntax_test` runs **zero** assertions on it — not one that
      fails, none at all. So a testtoken with anything but whitespace in front
      of it is a coincidence, and reading it as an assertion did both of the
      things #674 says it does. **Markdown 48 → 31, ShellScript 19 → 14, ASP 18
      → 0**, and 210 assertions the corpus was counting are not asked any more.
      Markdown is where it showed: its assertions sit inside a blockquote, so
      every one of them has a `>` in front of the `|`, and the ones after the
      first were being measured against the assertion above them.
- [x] **#647 — the 4201+ test features.** Both were guesses, and both were wrong;
      `run_syntax_test` settled them (`probes/at_marker_*.probe`,
      `probes/gt_marker_*.probe`).
      **`@` is a symbol assertion**, not a label: what follows it is one of
      `none`, `local-definition`, `global-definition`, `definition` or
      `reference`, and a scope selector there is rejected as an "unknown symbol
      specifier". ST counts one as an assertion and its line is not source.
      There is no symbol index in syntect or in this editor, so ours counts them
      and reports them — **5,076 of the corpus's assertions are not asked**, and
      that number is now printed by `make conformance` instead of being nothing.
      **`>` is not an assertion at all**: on its own ST runs zero, and the line
      it is on *is* what the next assertion is measured against — including
      directly after an `@` line, which was the last way it could have been a
      reference to a label. We read it as an assertion line, which measured the
      next assertion against the wrong line. Fixed; the corpus does not move
      (584,426 assertions, 2,978 failures before and after), because no file in
      it puts a `>` after the comment token.

### Audit against what Sublime documents

The reference is a specification, and a documented rule can be checked one at a
time. It has already produced changes 4, 6, 7, 30, 31 and 32. At 99.80% the corpus has little
headroom left to find bugs in, which makes the specification the next best source
— and it is the only method that finds a bug **no test file exercises**. At zero
it is the only source left at all.

- [x] **Version 2 was a checklist of six specified behaviours, and three of them
      were ungated** — changes 30, 31 and 32. Not one, as the note here said:
      `build_capture_ops` sorting unconditionally was the one that could be seen
      by reading, and the escape's meta scopes and the summed `clear_scopes` of a
      multi-context push were only visible by *running* the documentation's own
      examples at both versions. So the method is the finding: each of the six is
      a definition and a text with a stated result for each version, and it takes
      an hour to run all six and see which pairs come out identical. Half the set
      is version 1 — 26 of Sublime's own definitions and 138 of the third-party
      ones — so an ungated behaviour is not academic.

      **And the reference is wrong about one of them**, which is the reason to
      probe rather than implement from the paragraph: its capture-order example
      names the group that keeps its scope as the one that loses it. Reading it
      would have put the rule in backwards, in a way no test in this repository
      and nothing in the corpus would have caught. See change 30, and the
      `Ver*.sublime-syntax` probes it left behind.

      **The corpus does not move**: 584,426 assertions, 0 failures, before and
      after. No file in it exercises any of the three, which is what an audit
      against the specification is for — it finds what no test file does.
- [x] **The rest of the reference, a section at a time.** Done, and it is five
      tests in `src/syntax/sublime.rs` — `the_reference_on_finding_a_match`,
      `…_on_meta_scopes_and_clear_scopes`, `…_on_the_actions`,
      `…_on_prototypes_and_variables`, `…_on_inheritance` — plus
      `the_rewind_bound_is_the_documented_128_lines`. Around forty cases, each
      quoting the sentence it is about and asserting the columns that sentence
      decides: which pattern of a context answers and where an `include` puts
      one; what `meta_scope`, `meta_content_scope` and `clear_scopes` do; every
      action and what `pop:` does to each; the prototype, `with_prototype`,
      `apply_prototype` and variables; and what an `extends` carries down.
      `agrees` reports *all* the disagreements rather than the first, which is
      what makes a run of it worth doing after a parser change.

      **The parser answers as the reference says in every one of them.** Two
      things came out of it anyway:

      - **A crash, from a file the user writes** — change 33. The version rule
        under "Limitations" reads as a sentence about what an author may write,
        and turned out to be a sentence about what this crate does when they do
        not: a refused `extends` left a syntax with no `main`, and
        `ParseState::new` panicked on it.
      - **Two silent holes in the harness**, both of which made a passing case
        meaningless until they were fixed. `rows_at` read `ops` without the
        `replayed` corrections, so a `fail` four lines down looked like it did
        nothing — the editor's own bug of a year ago, rebuilt by accident in a
        test helper. And two branch cases popped the context holding the `fail`
        before the `fail` could fire, so they were passing on a rule that was
        never reached. A case that passes for the wrong reason is worse than no
        case, and the way both were caught was breaking a case on purpose to see
        the harness report it.

- [x] **And every case of it asked of ST**, which is what the item above could
      not do on its own. `tools/sublime-oracle/probes/reference/` is 69 cases —
      one `.sublime-syntax` per documented rule plus the variations the rules
      do not cover — `cases.json` says what to open and where to read,
      `reference_cases()` runs them through ST, and `answers.json` is what ST
      4206 said. `the_reference_cases_answer_as_sublime_text_does` asserts the
      parser against that record and needs no ST to run. **Both sides read the
      same files**, so the comparison cannot decay into two different
      definitions.

      **62 cases had an answer to compare and 61 matched.** The one that did
      not is change 34: a `pop: N + embed:`'s escape still wears the meta scope
      of the context the pop took off. The reference does not say either way —
      it is a cross-product of two entries — so no reading of it would have
      found this, and the documentation-only pass above did not.

      **Seven cases have no ST answer, and that is a finding each.** ST will
      not load a definition with a `scope:` beside a `fail:` — six of the
      refusals are that, including two of the cases as first written, which is
      how it was noticed. It loads a `branch:` with a single alternative and
      then colours the whole file plain, so "two or more contexts" is enforced
      at parse time and not at load. And it refuses a child whose parent is
      another version outright, which is change 33's other half: ST does not
      offer the syntax at all, where this hides it and colours nothing with it.
      This parser accepts all three, which is not a colouring difference — but
      a case written that way has no ST answer to be measured against, so the
      cases are written the way ST accepts.

      What is left is the *unwritten* half of the reference: it is silent on
      interaction order, which is where every one of changes 6, 7, 17, 21, 23,
      25 and 34 lived, and no reading of it will produce those. `make oracle`
      is the only way to ask, and it is now a corpus rather than a probe at a
      time.
- [x] **A misplaced meta pattern is a meta pattern all the same.** "Meta
      patterns must be listed first in the context, before any match or include
      patterns" is a *must* with no stated consequence, so ST was asked:
      `probes/VerLateMeta.sublime-syntax` puts a `meta_scope` after a match
      pattern, and ST applies it — on the trigger and on the content. So does
      this. The case is in `the_reference_on_meta_scopes_and_clear_scopes`, with
      ST's answer named in it, since nothing in the reference says so.
- [x] **#684's premise is false, and the probe took a minute.** Whether ST
      collapses a rule `scope:` that re-states an atom it is unwinding: it does
      not. `probes/DupScope.sublime-syntax` is four shapes on four lines — a
      `pop: 2 + set:` whose scope restates both popped frames into a target with
      no `meta_scope`, the same into a target that has one (so the copies are
      not adjacent), one restating only the innermost popped frame, and the
      plain-`push:` nesting #684 itself says must not collapse — and ST 4206
      keeps the repeat in **all four**, atom for atom as this parser already
      emits them. So there is no reading of #684 left: not adjacency, since the
      second shape separates the copies with the target's `meta_scope` and ST
      still keeps both, and not the atoms alone. Taking it would make four
      correct answers wrong; it is now under "Not ours, confirmed".
      `a_rule_scope_that_restates_an_unwound_atom_is_not_collapsed` reads the
      same file ST was given and holds the columns.

### Two facts from the reference and the dev channel, still unspent

- **The 128-line rewind bound is documented**, not an implementation detail: "the
  highlighting engine will not rewind more than 128 lines when a fail occurs".
  Syntect applies it to branch-point expiry and **not** to `pending_lines`.
  It was the candidate fix for the Java and Markdown budget overruns; neither
  overruns any more, so it is now a bound on how much a replay can buffer rather
  than a fix for anything, and nothing needs it.
- **Build 4173 "improved accuracy of scope selectors".** Partly spent: change 36
  is one difference of exactly that kind — `&` and grouping, which
  `ScopeSelectors` did not implement at all — found because it made a
  comment-scoped `.tmPreferences` answer for a whole language. What is left
  unasked is the rest of the matching: `score_selector` is the way to ask, and
  the `selectors` job in `tools/sublime-oracle/` is where more cases go.

### The editor has the same gap the harness had

- [x] **`src/workers/highlight.rs` takes `replayed` now.** It used to drop it,
      with a comment saying so, and a branch that resolved across a line
      boundary left the lines above it coloured under the reading the parser
      had abandoned — and the lines *below* it coloured from a stack built out
      of that reading, which was the half the comment did not mention.

      Judged against a number, as this asked: lines revised by a cross-line
      `fail` over upstream's corpus are **Markdown 427, JavaScript 288, C# 96,
      Python 49, ShellScript 41, HTML 17, Ruby 13, SQL 8, LaTeX 8, PHP 6,
      Rust 0**.

      `Buffered` keeps each line — its text, its ops and the stack it started
      under — for exactly as long as `ParseState::is_speculative` says it can
      still be revised, which is nearly never; `correct` rebuilds the spans,
      the prose runs, the colour runs, the stack and the checkpoints from the
      earliest revised line forward.
      `a_branch_that_resolves_on_a_later_line_recolours_the_ones_above` is the
      regression test and fails with the call removed. `make bench` 50.7 / 45.0
      / 30.4 µs per line, unchanged.

- [x] **An `extends` pushed its parent's scope as well as its own — change 22**,
      settled by the oracle (the `regexp_modes` and `shellscript` probes, which
      `murci_oracle.py` builds rather than reading from `probes/`) and
      fixed in `resolve_extends`. It did **not** take the divergence or Python's
      single with it, which the note here predicted it would: see change 22 for
      what the duplicate was actually doing.

- [x] **The over-pop at the close of a mode group was change 23** — a
      `pop: N + set:` unwinding the frames under the one it replaces in a
      single `Pop`. Python is at zero and the corpus has no scope-stack
      divergence left.

- [x] **The trigger token of a mode switch was change 25.** What change 23 did
      not take: on `?ix:` we carried `meta.group.regexp` twice where ST has it
      once. The question it was waiting on — which frames' `meta_scope` a
      `pop: N + set:` trigger carries — was already answered by two probes read
      together: `PopPush` says all of them, `regexp_modes` says not the ones the
      target's early `clear_scopes` is counted against, because ST unwinds those
      first. Every column of the `regexp_modes` probe's Python line now matches ST.

### What is silent when broken

Each of these fails quietly — the build succeeds, the set loads, and files come
out coloured wrong. None has a test that names it, and each has been wrong at
least once.

| Invariant | Where it lives | What breaks it |
|---|---|---|
| The prefilter is a necessary condition only | `regex.rs` | Making it decide a match rather than veto a search, or removing the `debug_assert` that checks it against the engine it skipped. It has fired exactly once, over the corpus, and that was a real bug in a shipped commit |
| A correction carries the line it is for | `ParseLineOutput::replayed` | Going back to a positional `Vec<Vec<_>>`. Pairing the i-th entry with the i-th buffered line put one line's ops on another's text, worth 1,800 failing assertions — change 8 |
| A line's ops are provisional while a branch above it is open | `replayed`, and `Buffered`/`correct` in `src/workers/highlight.rs` | Applying `ops` without the corrections. It is not what the line comes out as, and a scope stack built from it can be unbalanced. That was wrong in the prefilter test for as long as the test existed, and sat unseen because `Java/` sorts before `JavaScript/` and the run never reached the file that showed it |
| An empty component of a scope name is not an atom | `ScopeRepository::build` | Interning it. `meta.annotation..identifier.java` becomes three atoms with one named `""` in the middle and matches nothing — in a syntax test, and in any `.tmTheme` selector, where nothing reports it at all. It looked exactly like somebody else's typo until ST was asked — change 28 |
| A pop can land past the end of a line, and that is a place | `handle_fail`'s same-line retry | Clamping the rewind to a column that exists. Past the end is the *next line's baseline*, which is neither "before this line" nor "at column 0 of it" — and not knowing that is what made change 29 look like it needed a new replay contract for four months | 
| A rewind re-emits everything the trigger emitted | `handle_fail`, `lookahead_unwind_ops` | Adding an op to the trigger's initial phase in `push_meta_ops` and not to the two places `handle_fail` re-emits it by hand. `ops_snapshot_len` is taken *before* that phase runs, so anything it emits is truncated away and has to be put back; the `pop: N` unwinding was missing from both lists and the parser's own stack and its ops disagreed for the rest of the file — change 26 |
| A rule that changes nothing does not match empty | `search_with_end`'s `does_something` | Adding an operation to the list that reaches `perform_op` without moving the cursor and not listing it here. `MatchOperation::None` was listed; the unresolvable `fail` change 4 lets through was not, and `- match: '(?=;)' fail: nobody` hung the parser on the first line it met. Upstream's `branch_fail_nonexistent_name` is that definition, and their suite does not run here |
| A branch that ran out gives the position back, on any line | `skipped_branches`, `ReplayRequest::skip` | Advancing one character past the lookahead. It is upstream's step and it lands inside the token the parent context was about to match; change 19 stopped doing it on the line the branch started on and change 27 stopped doing it inside the replay. Two arms, one rule |
| A replay does not nest | `replay_pending`, `run_replays` | Letting a `fail` inside a replay start a replay of its own. Two loops over the same buffered lines, last-write-wins, and the abandoned alternative is the one that survives — change 24 |
| The parser answers as ST does on the reference's own rules | `tools/sublime-oracle/probes/reference/`, `answers.json` | Editing `answers.json` to make a case pass, which is the corpus rule (`EXPECTED`) applied to the only other record of what ST does. Retake it with `make oracle` and say in the commit what moved |
| A syntax that reached the set can be parsed at all | the refusal paths in `resolve_extends` | Leaving a child whose `extends` was refused without a `main`. Nothing in the shipped set can reach it and no test that loads the set would have noticed; the user's own `syntaxes/` folder reaches it with one file and two lines, and `ParseState::new` panics — change 33 |
| A version 1 file gets version 1's answers | the `version` reads in `parser.rs`, `build_capture_ops`, `summed_push_clear`, `exec_escape` | Dropping a gate on a re-vendor. It fails in the direction nobody looks: the file gets version 2's *better* behaviour, no assertion anywhere fails, and the definition — written against ST, which does the older thing — is coloured to a contract its author never had. Three of the six were like that until the documentation's examples were run at both versions — changes 30, 31, 32 |
| A branch point's liveness is asked one way | `branch_point_is_live` | Asking it inline again. It was asked in six places, four of them wrong, and a `fail:` after certain pops silently did nothing — change 20 |

### Not ours, confirmed

Recorded so they are not re-investigated.

- **Read again by running each report's own reproducer**
  (`upstreams_reported_hangs_and_panics_stay_fixed`,
  `non_consuming_cycles_upstream_hangs_on_end_here`): #721's three
  out-of-range panics, #637's Perl text, #707's TypeScript ternary, #460's
  JavaScript, #712's growing `set`, #656's skipped guard depth and #709's
  zero-width `set` all parse here, every op inside its line. #709's include
  cycle and #564's unvalidated regexes did not, and are changes 44 and 45.
- **Closed issues and unmerged PRs were read too.** Everything merged is
  already here (upstream master is merged into the PR branch). #632 – #634 and
  #624 became #636, which is in. #547, #178, #104, #201, #529, #261 and #133
  were each run here and behave: a lone `\` regex is refused at load, both
  `with_prototype`s apply, an included context pops on a backreference, 100,000
  `[` colour in 70 ms, a BOM does not hide the first line, and a scheme's rules
  merge per attribute in score order. #508 is `fancy-regex`'s. #430's
  `from_utf8` unwraps cannot fire: the rewriters only split the input at ASCII
  bytes.
- **#720** is change 42, the lent region of `search_with_end`, and change 46's
  hash. **#719** is change 46. **#714** is `fancy-regex`, which this build does
  not use.
  **#613, #561, #604, #611, #627, #576, #540, #480, #185** are API for other
  callers, and **#722, #558** README lines.
- **#704 — CVE-2019-16163.** Affects `onig ^5.0` as resolved by syntect 3.x and
  4.x. We resolve onig 6.5.3 / onig_sys 69.9.3. Not affected.
- **#574 — merging two syntax sets panics.** The report adds syntaxes from
  *another* set's builder. Our user-folder merge is `into_builder()` on our own set
  plus `add_from_folder`, the supported path. Re-check if that ever changes.
- **#297 — `ParseState` is not `Send`/`Sync` with onig.** Checkpoints are created
  and read on the highlight worker and never cross a thread.
- **#623, #606 — `bincode` is unmaintained.** Change 47.
- **#684 — collapsing a rule `scope:` against an atom it unwinds** — is
  contradicted by the application in all four shapes it could mean: ST keeps the
  repeat, and so does this. Probed rather than reasoned about, `probes/DupScope`
  and `a_rule_scope_that_restates_an_unwound_atom_is_not_collapsed`. Java, the
  file it was measured on, is at zero here through changes 26 and 27 — machinery
  carried from one path to the other, not a rule about scope names.
- **#683** is contradicted by the application: it takes the deeper frames'
  `meta_scope` off a `pop: N + set:` trigger, and ST keeps them — probed, see
  change 7.
- **The replay arbitration cluster** (#655 – #663, #666, #681 – #690) is not ours
  to carry, and that is now *measured* rather than assumed. Every one of them
  exists to reduce upstream's remaining failures in files this fork is already at
  **zero** on — including on their own `testdata` at v4050, where the port leaves
  Java, TypeScript, Python, Markdown, Rails and the rest at zero. #690 says it
  best: it takes their Java from 75 columns to 0 with a discriminator that fires
  on a branch point *named* `class-members` with an alt index below 5. Ours is at
  0 without it, because changes 26, 27 and 28 fixed what that cluster works
  around.

  The exceptions were found by reading them for the file they name, which is
  still the rule: #677 turned out to be the whole answer to Markdown's last
  failure (change 29), and #664 and #681 are the two arms of what changes 10 and
  27 do. **Change 24 is ours and was made on our own evidence** — a trace of the
  replays on one file and ST's columns for it — rather than by picking up their
  chain.
- **#702 — `as_latex_escaped` emits `(r, b, g)` and re-escapes its own
  backslashes.** A real bug, in our copy too, in a function nothing here calls:
  the editor has no LaTeX export and never will. It is already an open PR of
  theirs, so carrying it early buys nobody anything. Left alone deliberately, not
  missed.
- **#693** is a README line, and **#696 – #701** are the 6.0
  rewrite. None is a colouring difference, and the rewrite is a refactor this
  fork does not take.
- **#679, #680** are upstream's own test data. #680 pins Packages at `v4202`,
  deliberately before the C# v2 migration and the regex embed grammar, which is the
  version every number in that stack is measured against.

### The per-context multi-pattern automaton — decided against

Sixty-five Oniguruma searches per line remain and are most of the time spent
colouring one. Plausibly 3–5×, and the highest-risk item anywhere in this work:
it needs a literal extractor that understands **Oniguruma** syntax rather than
borrowing `regex-syntax`'s, which is exactly why change 1's prefilter cannot
cover the other half of the patterns — they use lookaround, possessive
quantifiers and `\h`.

**Three reasons to be sceptical, all measured since it was proposed:**

- Raising prefilter coverage from 56% to 67% bought **no measurable time**. The
  engine calls being skipped are not the expensive ones, and an automaton that
  skips more of the same kind may buy nothing either.
- Sublime does not use Oniguruma at all (build 4181, above), so its speed is not
  a target this can be tuned towards and no per-line comparison means anything.
- **The one pathology anybody could name turned out not to exist.** Java and
  Markdown exceeding the corpus budget was the standing evidence that something
  was badly wrong here; Markdown was change 10, and Java, when finally timed, had
  already stopped being slow. There is no measured pathology left to point at,
  only a per-line cost.

**The user has decided against it**, and the reasoning above is kept for the
next person who proposes it rather than as an open item: a plausible 3–5× with
no measured pathology behind it is not a reason to write an Oniguruma literal
extractor, the riskiest code anywhere in this work.
Reopening it would need a profiler (`perf` is absent here) answering one
question first — what share of the per-line cost is Oniguruma backtracking
against `find_best_match` overhead — because that answer could make the whole
step unnecessary.

### Closed: not features

Recorded so they are not proposed again. None is a bug or a cost; each is
something this fork could gain rather than something it gets wrong.

- **#418 — read `.tmLanguage` natively.** `bat` curates several languages that
  only exist as plists; `add_from_folder` reads `.sublime-syntax` and nothing
  else, so we skip them — as `bat` does. A language nobody has a
  `.sublime-syntax` for is a file the user drops in, which already works.
- **The automaton above**, with its own measurements.

Speed is a goal as much as correctness, so these stay open: **#541** (delaying
`parse_regex`'s transformations, which is a user `syntaxes/` folder's build)
and **#481** (comments in regexes making the set bigger, so slower to load).
Each is measured with `make bench` before it is taken.

### What this fork cannot check about itself

**Upstream's own test suite does not run here.** `cargo test -p syntect` does not
compile, because `testdata/` and the dev-dependencies were dropped when
vendoring. A change to something as central as `MatchOperation` is covered by
`make conformance`, the fork tests, and nothing else — which is why every change
above carries a corpus number and a probe rather than a passing suite. The
suite does run in the upstream clone, and so does everything upstream's CI
checks; "What is ours to send upstream" says what to run there before a push.

## Moving it to a new version

1. Clone upstream, copy `src/`, `assets/`, `Cargo.toml`, `Readme.md`,
   `CHANGELOG.md`, `DESIGN.md` and `LICENSE.txt` over `vendor/syntect`, and
   drop the `[dev-dependencies]` and `[[bench]]` sections from its
   `Cargo.toml`. `assets/` is kept because upstream's own tests read it —
   this editor does not: `default-syntaxes` is **off** here, since the only
   thing it offers is `SyntaxSet::load_defaults_*`, and those dumps are
   upstream's own and no longer match `MatchOperation::Push`. Calling one would
   abort the process on a nonsense allocation, which is what upstream's
   `cargo test` did until `make packs` was re-run on the branch.
   **Name what changed rather than adding the folder wholesale.**
   `vendor/syntect/target/` is a cargo build directory; `.gitignore` covers it
   as `vendor/*/target` now, which it did not when a `git add -A
   vendor/syntect` swept several hundred fingerprint files into a commit.
2. Add back to its `Cargo.toml`: `memchr` and `aho-corasick` as optional
   dependencies, both in the `parsing` feature.
3. Re-apply the changes **by hand**, reading them out of this file. By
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
