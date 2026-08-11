# vendor/syntect — our fork

A copy of the `syntect` crate, version **5.3.0**, with **seven changes**, all
in `src/parsing/` and one of them a four-line addition to `src/dumps.rs`.
Everything else is upstream byte for byte, minus `examples/`, `tests/`,
`benches/` and their `Cargo.toml` sections, which reference test data the
published crate does not ship.

Upstream is MIT, © Tristan Hume and contributors —
<https://github.com/trishume/syntect>. `LICENSE.txt` is the one it was
published with.

Every change site is marked `TEXT-EDITOR FORK`, so what differs from upstream
is one `grep` away and does not depend on this file staying honest:

```sh
grep -rn "TEXT-EDITOR FORK" vendor/syntect/src/
```

`the_vendored_parser_is_still_patched` (in `src/syntax/sublime.rs`) looks for
each change by name in the file it lives in, and counts the markers. Every one
of them is invisible when it is lost — the build succeeds, the set loads, files
simply come out coloured worse — which is exactly why the test is there.

## 1. `branch` / `fail` — `parser.rs`, `syntax_definition.rs`, `yaml_load.rs`, `syntax_set.rs`

Sublime lets a definition try one reading of what follows and take another when
it does not work out: `branch_point` names the place, `branch` lists the
readings, and a `fail` anywhere inside the one being tried rewinds and starts
the next. Twenty of upstream's definitions use it, and they are the ones that
matter — CSS, JavaScript, TypeScript, Python, Markdown, Go, Java, C#, Bash.

Upstream `syntect` does not read any of it. The keys are unknown, so the rule
matches, does nothing, and the parser carries on in a context it should have
left. `color: red` came out `invalid.illegal.unexpected-token`, and
`(a: number) => a` was a parenthesised group.

What was added:

- `MatchOperation::Branch { point, contexts }` and `MatchOperation::Fail(name)`,
  **appended after the existing variants**. `bincode` writes an enum as its
  variant index and `two-face` ships a dump built by an unmodified `syntect`,
  so adding at the end leaves every index that dump uses meaning what it meant.
  Adding a *field* to a serialized struct does not have that property — see the
  note at the end.
- `ParseState::branches`, the branch points open on the line being parsed, and
  `ParseState::rewind`, which restores the stack, the prototype marks, the ops
  emitted so far and the position in the line, and clears the search cache —
  which holds "this pattern matches nowhere from here on", worked out from
  further along the line than the one being resumed from.
- `ParseState::open_branch`, which turns a branch into the `push` it currently
  means, so every other function sees an operation it already understood.

**The one difference from Sublime:** Sublime will rewind as far as 128 lines.
A parser handed one line at a time cannot un-emit the scopes of a line it has
already given back, so `branches` is cleared at the top of every `parse_line`
and a `fail` whose branch point was opened on an earlier line has no effect —
which is what Sublime does for a branch point no longer on the stack.

## 2. The literal prefilter — `regex.rs`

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
Measured over the patterns in Rust, TypeScript, HTML, Python and C++: 137 of
the 301 patterns that open with a lookahead get a prefilter this way, and
coverage goes from 56% to 67%. It is only ever a *necessary* condition, and
only ever the leading group — a `(?!…)` says what is not there and rules
nothing in.

**And only when the lookahead governs the whole pattern.** `(?=X)|Y` matches
through `Y`, which has never heard of `X`'s literals. That shipped broken for
one commit and broke Ruby, OCaml and Groovy, all of which write
`(?=…)|$`: every blank line stopped ending the context it should have ended.
A `|` left at depth zero after the group now means no prefilter.

`Regex::has_prefilter` is here for one reason and nothing in the parser calls
it: this is the change that is invisible when it breaks. If `extract` began
answering `None` for everything, every test would still pass, every file would
still be coloured correctly, and a line would quietly cost what it cost before
the fork. `a_pattern_that_can_be_prefiltered_is`, in
`src/syntax/sublime.rs`, is what would notice.

## 3. The region cloned once per token, not once per pattern — `parser.rs`

`ParseState::search` returned a cloned `Region` — a `Vec` allocation — and it
is called once per pattern per token. On a context of a hundred patterns that
is a hundred allocations for the one match that wins.

It now returns the span alone, and `find_best_match` fetches the winner's
region once, out of the cache the search already put it in. `BestMatch` is the
small struct that carries the candidate until then. A backreference pattern is
never cached — the pattern itself is different at every token — so its region
has nowhere to be looked up from later and is carried in `BestMatch::uncached`.

## 4. `SyntaxSetBuilder::append_linked` — `syntax_set.rs`

The editor compiles *one* set: Sublime's definitions, read from YAML, and the
third-party ones `two-face` carries for the hundred-odd languages Sublime ships
none for. `two-face` publishes a dump and not the YAML, so its definitions
arrive already linked — every context reference in them is a pair of indices
into the set they were built in — and appending them to a different set without
moving those indices points every one of them at the wrong context.

`append_linked` moves them, and drops the definitions the set already has by
name or by scope, keeping any that something else still refers to. It does not
carry `path_syntaxes`: those resolve an `include: Packages/…`, the last path
that matches wins, and every reference in these definitions is already direct —
carrying them would send a path in a Sublime definition to `two-face`'s older
copy of the same file.

`visit_context_ids` beside it is the walk of everything in a definition that
holds a `ContextId`; nothing else has ever needed to renumber a linked one.

## 5. `dump_uncompressed_to_writer` — `dumps.rs`

Four lines. `dump_to_uncompressed_file` writes a `SyntaxSet` to a path; the
editor caches its merged set in one file with a fingerprint in front of the
dump, so that the two cannot be found disagreeing, and that needs somewhere to
write a dump that is not the start of a file.

## 6. The version each definition declares — `syntax_definition.rs`, `yaml_load.rs`, `syntax_set.rs`

`version: 2` in a `.sublime-syntax` says which reading of six documented
behaviours the definition was written against. Upstream never reads the key.

`SyntaxDefinition::version` is read from the YAML and carried across `build`
and `into_builder` onto `SyntaxReference::version`, so the parser can ask which
reading the syntax a *context* belongs to was written for.

`SyntaxReference::version` is **`#[serde(skip)]`, and must stay that way.** A
dump is `bincode`: fields are written back to back with nothing naming them, so
a field added to a serialized struct cannot be read out of a dump written
before it — and `two-face`'s dump, which this fork reads at build time, is such
a dump. The version travels *beside* a dump instead: `SyntaxSet::versions`
hands the table out, `SyntaxSet::set_versions` puts it back, `build.rs` writes
it into `boundary.rs` next to `SUBLIME_FROM`, and the editor's merged-folder
cache keeps it in its own header. `set_versions` exists so that this costs one
byte written per syntax rather than `into_builder` + `build`, which unlinks and
relinks every context in the set — four hundred milliseconds to change 387
bytes.

Three of Sublime's six version 2 corrections are acted on, and they are the
three this parser had:

- **`set` with a target that has `clear_scopes`** — the clear happens before
  the matched text is scoped, as it does for a `push`, rather than after it.
- **`set` and `meta_content_scope`** — the matched text no longer gets the
  content scope of the context being left, which is what a `pop` has always
  done. `meta_scope` still applies, as it does for a `pop`.
- **`embed_scope`** — an embed with one enters the other syntax at `__main`
  rather than `main`, so that syntax's own `scope:` no longer stacks under the
  `embed_scope`. `desugar.rs` does the same for a pop+embed, which never
  reaches the `embed` handling here.

The other three, syntect never got wrong: the `clear_scopes` of several pushed
contexts are applied in order rather than summed, a capture group is scoped
wherever in the match it landed, and an embed's `escape` already gets the meta
scopes of the context around it. Nothing is gated on the version for those —
writing a bug into the parser so that version 1 definitions can have it back is
not worth anybody's time — and each is pinned by a test that runs Sublime's own
example both ways.

## 7. `{{variables}}` in `first_line_match` — `yaml_load.rs`

One line, and it is upstream's: master expands a definition's variables in
`first_line_match` the way Sublime does, and 5.3.0 leaves them literal
(6852c0a). Python's is `^ \#! .* {{shebang_language}}`, so left literal it is a
pattern that matches no shebang at all and a Python script with no extension
came out as plain text. Carried here ahead of the upgrade because it was the
only thing answering that question once the third-party set stopped being a
prebuilt dump — see `build.rs`.

## A change is marked but no longer used: `append_linked`

Change 4 above is dead code as of the commit that stopped reading `two-face`'s
dump: nothing appends an already-linked set any more, because every definition
now arrives as YAML. It is left in place until the upgrade, which is where it
goes.

## The next move is an upgrade, not another change here

**Everything this fork adds, upstream has since implemented — better — on
master.** That was found by running upstream's own test corpus (`make
conformance`) and then reading the issue tracker for the failures it turned up.
None of it is released: crates.io is still 5.3.0, and this work is on `master`.

| What | Upstream | Against this fork |
|---|---|---|
| `branch` / `fail` | **#614 merged**, with cross-line backtracking (#639, #645) | Ours is line-local by design and cannot rewind past the current line |
| `embed` / `escape` | **#615 merged**: native `MatchOperation::Embed`, escape found first and every other pattern's search *clipped* to it | Ours rewrites to push + `with_prototype`, so an embedded rule that starts earlier wins and the embed is never left |
| `extends`, `meta_prepend`, `meta_append` | **#638 merged**; #673 open on which parent wins a clash | Ours is a build-time YAML rewrite in `desugar.rs` — a whole module |
| `set` and `clear_scopes` | **#676 open**: apply a non-topmost target's clear at the trigger position | Ours is change 6 below, and the corpus says it is worth ~600 assertions |

Issue **#222** is the one to read first: it records `embed`/`escape` failing in
**Java and Markdown** by name, which is two of the six files that account for
most of what `make conformance` reports.

**The catch, and it is the whole decision.** `two-face` ships a *dump*, and
#638 changed `Context::meta_include_prototype` from `bool` to `Option<bool>` —
a serialized field. A newer parser cannot read that dump, so upgrading means
losing the 132 languages Sublime ships nothing for, or building a shim that
reads the old dump with an old `syntect` at build time and converts. That is
goal 4 ("remove two-face") arriving by another road, and it is the user's call,
not a refactor to slip into a patch.

Until then, what is here stays. `an_embedded_rule_that_starts_earlier_beats_the_escape_and_should_not`
in `src/syntax/sublime.rs` pins the embed bug so that the day it starts passing
for the right reason, somebody is told.

## Moving it to a new version

1. Fetch the new `syntect` and copy it over `vendor/syntect`, then delete
   `examples/`, `tests/`, `benches/`, `Cargo.lock`, `Cargo.toml.orig`,
   `.cargo_vcs_info.json`, `.cargo-ok` and the dotfiles, and strip the
   `[[example]]`, `[[test]]`, `[[bench]]` and `[dev-dependencies]` sections
   from its `Cargo.toml`. Keep `assets/`: `default-syntaxes` includes it.
2. Add back to its `Cargo.toml`: `memchr` and `aho-corasick` as optional
   dependencies, both in the `parsing` feature.
3. Re-apply the six changes **by hand**, reading them out of this file. By
   hand on purpose: a stored patch that applies cleanly to a function upstream
   has rewritten is worse than a quarter of an hour of reading it.
4. The version must be the one `two-face` resolves (`cargo tree -i syntect`),
   or cargo builds both and the patch does nothing.
5. `cargo test`, which runs `the_vendored_parser_is_still_patched`, the
   branch/fail tests in `src/workers/highlight.rs` and — because a debug build
   has the assertion in it — the prefilter against the engine, on every line
   every test parses.
6. `make bench`, and say in the commit what a line costs before and after.
   `make conformance` as well: it parses upstream's whole test corpus with the
   prefilter's `debug_assert` live, which is the only check wide enough to
   catch a pattern this one crate reads differently from Oniguruma.
7. Say in the commit which version it moved from and to.

## What is still not implemented

**Nothing of `version: 2` is outstanding.** All six of the differences
Sublime documents are accounted for — three implemented in change 6 above,
three that were never wrong here and are pinned by tests. The list said five
for a while; the documentation lists six, the sixth being capture group order.

**Done — change 6 above.** The note below is kept because the reason it was
wrong is worth keeping.

**An earlier note here said this was blocked. It was wrong, and the reason it
was wrong is worth keeping.** The claim was that the parser would have to know
each syntax's version and there was nowhere to put it, because adding a field
to `SyntaxReference` breaks `two-face`'s prebuilt dump — which is true, and
spectacularly so: the deserializer reads a length out of the wrong bytes and
tries to allocate five exabytes. But `two-face`'s dump is now read *once, by
`build.rs`*, and never at runtime; and `SyntaxSet` already carries
`#[serde(skip)]` fields, so a version can travel beside the dump without being
in it. There is no blocker.

What is left is the work itself, and it is not small: each of the five is
surgery in `push_meta_ops`, which is the most delicate function in the parser
and the one every scope on screen comes out of. There is no oracle here to
check the result against — the thing that defines the behaviour is Sublime —
so each needs a hand-built pair of definitions and a test that pins the
difference. That is a piece of work in its own right, and stacking it on top of
`branch`/`fail` in one go is how a subtle regression gets buried.

The way it was done: `SyntaxReference::version`, then one behaviour at a time,
each with a hand-built pair of definitions — one version 1, one version 2,
otherwise identical — and a test asserting the whole scope stack the line comes
out with. The examples came from Sublime's own documentation, which gives the
right answer for each; that is the oracle this work was said to be missing, and
it is at <https://www.sublimetext.com/docs/syntax.html> under Compatibility.
