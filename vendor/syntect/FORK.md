# vendor/syntect — upstream's master, plus the open PRs worth having

A copy of **`next`**, which carries a third regex engine, Ferroni, that this
editor builds with (see "Oniguruma, fancy-regex or Ferroni"); the `ferroni`
branch it was written on is merged into it. `next` is pushed to the fork:
upstream's master (`8e5b9a7`, *not* a release) with open PRs merged into it as
merge commits, so each keeps its author — the ones under "What `next` carries
beyond master" — and commits of ours on top. Byte for byte, minus `examples/`,
`tests/`, `benches/`, `testdata/` and their `Cargo.toml` sections, which
reference test data this copy does not carry. `make syntect-drift REF=next`
prints no drift.

Upstream is MIT, © Tristan Hume and contributors —
<https://github.com/trishume/syntect>. `LICENSE.txt` is theirs.

**Every millisecond counts, and so does every byte.** The parser is the frame
loop's supplier and the set lives in memory for the whole session, so any
measured improvement to time per line, load time or memory is welcome, however
small — `make bench` before and after says it, and a few percent is a reason,
not a rounding error.

**Upstream first, then ours on top.** When a PR upstream — or a fix posted on an
issue — goes the way we want, or close enough to be the lead, it is merged into
`next` as it stands, keeping its author, and whatever our goal still needs is a
commit of ours after it — up to rewriting all of it, if that is what it takes. Never a rewrite of our own beside theirs: what is
theirs stays recognisable, so it drops out of `next` cleanly when upstream
merges it, and what is ours is the diff on top.

**A change of ours is a commit on `next`**, not a PR of its own: they are sent
upstream together, when the user decides, and come here from `next` in the
meantime. All of syntect's source work happens there, because the point is to
give back: anything that benefits syntect's other users — a fix, a speedup, a
test, a tool — is written for upstream, not for this editor, and goes to them. Someone else's PR worth having is merged into `next`; each that merges
upstream is one thing fewer that `next` carries.

The parser this editor relied on was a fork for most of its life, forty-seven
changes long. All of them went upstream as #705 (merged as `debf887`), and the
write-up of each — what it changed, the probe that settled it, the number it
moved — is in the last copy of this file that carried them, under headings
`## 1.` to `## 47.`: `git show 20f5186^:vendor/syntect/FORK.md`. The comments
and code, and this file, still say "change 23" in places; that is where to
look.
`SyntaxSet::forget_contexts` (#732) and `ParseState::is_equivalent_to` (#731),
which the editor's colourer calls, are upstream too.
So is caching each `escape`'s search for the line (#735): `next` had its own
cache for it, measured the same speed as #735's on the same tree, and dropped
it for theirs; its test, `a_new_escape_in_an_old_place_is_searched_again`, stays.

## What `next` carries beyond master

- **#724** (SebTardif): an empty `push: [[]]` and a variable that expands to
  itself are load errors, not a panic and a stack overflow. A syntax dropped in
  the user's folder reaches that code.
- **#728** (SebTardif): context bytes that do not deserialize are a parse
  error, not a panic.
- **Ours on top:** #728 adds a field to `ParseState` that `is_equivalent_to`
  has to compare, and the public API snapshot #724 and #728 did not update.
  Since each context unpacks when a parse first reaches it, bytes damaged
  past the header fail mid-parse, so the walk of a context's patterns and a
  push's meta scopes return that error too instead of unwrapping it;
  `MatchIter` yields a `Result` for it.
- **#609** (1456055067): yaml-rust2, criterion and pretty_assertions to newer
  majors. Its fancy-regex and onig bumps were older than `next`'s, which stay.
- **#540** (CosmicHorrorDev): a syntax's `variables` are packed with its
  contexts rather than loaded with the set (#482). Since #541 the patterns
  are remade from them on unpack, so they now travel together. This editor's
  dump went 2,958,011 → 2,404,193 bytes, the set loads in 2.8–3.0 ms instead
  of 4.3–4.8, and `make bench` peaks 1.8 MB lower; a line costs the same.
- **Ours on top of #540:** `SyntaxReference::variables()`, the accessor its
  TODO asked for, in place of the public field it removed.
- **#613** (dhardy): `Highlighter::theme`, the theme a highlighter was made
  with. **#561** (h7kanna): `ThemeSet` is `Clone`. Ours on top: the public
  API snapshot for #613.
- **Ours, for #564:** a pattern the engine cannot compile, reached by a
  search, is `ParsingError::RegexCompile` from `parse_line` rather than a
  panic — a dump built with one engine and read with the other, or a
  definition made in code. #564 is merged for its authorship with `next`'s
  tree: its `ParseState::new` flag and fallible `Regex::search` are left out,
  and `ParseState::ignore_bad_patterns` is its option (below).
- **Ours, for #562:** a merge into a built set (`into_builder`,
  `add_from_folder`, `build`) unpacks only the syntaxes it changes or reads,
  links those again, and leaves every other one packed as it was. Each syntax
  records what its references to other syntaxes resolved against, outside its
  packed contexts, and those references as written, inside them. So a
  reference already in the set finds a syntax added later — an `embed` that
  fell back to Plain Text, a scope a newer definition now answers to — and a
  syntax added can extend one in the set. This editor's merge of the user's
  `syntaxes/` folder went from about 1.07 s to about 25 ms; the record costs
  its dump 2.9% and its start 0.1–0.2 ms and about 0.4 MB.
- **Ours on top of #609:** every dependency to its latest — yaml-rust2 0.13,
  fancy-regex 0.21, public-api 0.53 asked to keep parameter names so the
  snapshot does not change. fancy-regex 0.21 parses 27–34% faster on upstream's
  parsing bench; yaml-rust2 0.10 to 0.13 load `testdata/Packages` in the same
  time. wincode 0.6.3 and 0.6.1 load a dump the same, inside the noise of two
  interleaved runs of upstream's loading bench — what was once 15% went with
  the packing that unpacks a context only when a parse reaches it.
- **Ours:**
  - The search cache's map and the regions in it are kept on the `ParseState`
    from one line to the next instead of being allocated and freed on every
    line. About 5% off a line, measured on upstream's own test files.
  - The prefilter and `embed:`'s escape are boxed, taking a pattern from 1024
    bytes to 272: every default syntax unpacked goes from 184 MB to 121 MB.
  - Each distinct pattern string is compiled once, shared through a table
    of weak references by every regex deserialized with it, and a clone
    shares it too: a set holds about four patterns per distinct string.
    `make engines` peaks at 130 MB instead of 219; HTML's line is a third
    cheaper here, since an embed's escape was recompiled on every push.
  - An isolated inline flag stops at the alternation, as Sublime Text reads
    it: `ab(?i)c|def` becomes `ab(?i:c)|(?i:def)`, which Oniguruma would
    otherwise read as `ab(?i:c|def)`. Not where a backreference is, since
    Sublime hands those to Oniguruma and reads them its way. Probed,
    `probes/IsolatedFlag.sublime-syntax`; seven patterns in `bat`'s Fortran
    (Modern) and Vue Component, and the engines now agree on every file.
  - A `\xHH` above `\x7f` is the code point, as Sublime Text reads it:
    `[\xFF]` matches `ÿ` and `\xC3\xA9` matches `Ã©`. Oniguruma reads a
    byte, which alone never matches UTF-8 text — Batch File's `\xFF`
    delimiter never did — and its master refuses it. Probed.
  - Free-spacing patterns lose their comments and indentation at load
    (#481): each run becomes one space, a pass of the same reader that
    scopes isolated flags. 12.6% of all pattern text; the dump here 2%
    smaller compressed, and synops' output unchanged.
  - A pattern is compiled once to validate it, not once per place it
    appears: remembered for one definition's load and one build's
    re-resolution after `extends`. Building Sublime's Packages and `bat`'s
    definitions from YAML 21% faster; this editor pays that in `build.rs`
    and when merging the user's `syntaxes/` folder. Compression is then about
    two fifths of a build, and was left at the best level: levels 8, 7 and 6
    take 10%, 19% and 21% off the build and make this editor's dump 0.5%,
    1.4% and 2.5% bigger, and the dump ships while the build is paid once.
  - A matched rule runs its own operation: `exec_pattern` cloned it on every
    token, push and set lists included, for the branch case alone. 3–5% off
    a line on every language the bench has.
  - More patterns are prefiltered: on the part in front of a first
    lookaround, on what every match ends with when nothing fixed starts it,
    and on a widened reading of a pattern `regex-syntax` cannot parse —
    lookarounds dropped, possessive and atomic forms made plain, `\h` spelled
    out. Several literals are searched with SIMD (Teddy) where the CPU has
    it, which also takes back the memory the new prefilters cost. Every file
    of `make engines` parses to the same ops; upstream's parsing bench 8–30%
    faster a line, jquery the most. The lookahead scan also reads nested
    classes now: Julia's underflowed its depth, a panic in a debug build.
  - `ParseState::is_inert`: no further line can change this state, as in Plain
    Text, so the editor's colourer goes straight to the window instead of
    walking a long log to reach its end.
  - A pushed scope's style reads only the theme selectors filed under its
    first atom: highlighting alone half the cost per line.
  - Unpacked syntaxes are smaller: `with_prototype` boxed, `ContextId` two
    `u32`s, a pattern as written kept on the build-time `Regex` rather than
    on every rule, and the variables and context names let go once
    unpacked (`variables()` reads them from the packed bytes, and returns
    them owned). Unpacking resolves each repeated pattern and each variable
    once, and builds a scope without a `Vec`. Every default syntax unpacked
    holds 24.5 MB instead of 37.2, and unpacking all of them takes about a
    fifth less. A definition without `__start` is a parse error, not a
    panic. A dump written before this does not load.
  - A prefiltered search starts at the first of its literals, not where it
    was asked: Oniguruma scans from every position when what comes before
    the literal is unbounded — `(//+)?\n` cost 7× `(x)?\n`. Java's test file
    25% faster a line, TypeScript's 20%. Free-spacing classes are read the
    way Oniguruma reads them before a prefilter is extracted: `regex-syntax`
    skipped whitespace and `#` inside them.
  - A syntax unpacks each context when a parse first reaches it, and lets go
    of its packed bytes once the last is, or when `materialize` asks: first
    colours 6–64% sooner (TypeScript and jquery the most), opening every
    default syntax 84 → 17 ms; the dump 8.5% bigger, for each context's
    length. This editor's highlight worker calls `materialize` once a pass's
    colours are sent. A dump written before this does not load.
  - A set read from a dump in static memory borrows its packed contexts
    (`SyntaxSet::from_uncompressed_static`) rather than copying them onto
    the heap: this editor's set loads in 1.3 ms instead of 3.2, holding
    2.4 MB less. Opening a syntax inflates into a buffer of the length the
    dump records and cuts it there rather than copying the contexts out, and
    dumps are inflated with `zlib-rs` instead of `miniz_oxide`: opening one
    takes about a third less, the dumps are 2% smaller. A dump written before
    this does not load.
  - A pattern with an empty alternative is prefiltered on its other literals
    for the searches that rule an empty match out — Rust's `\b(?x: |Box|…)\b`
    went to the engine on every line. A prefilter of more than 64 literals is
    cut shorter rather than dropped (case folding makes CSS's and HTML's
    families that big), looking up a context builds its error only when it is
    missing, and a line's ops start at the last line's length. `make bench`
    27.1 / 18.0 / 10.0 → 21.5 / 16.3 / 8.5 µs per line, Rust / TypeScript /
    HTML. And the prefilter reads `\<` and `\>` as Oniguruma does: literal
    brackets, not word boundaries.
  - A prefilter's readings are each parsed and read for literals once, not
    again for the not-empty pass: a language's first colours sooner, HTML's
    first line 6.6 -> 5.8 ms and C++'s 5.3 -> 4.4 on Oniguruma.
  - A pattern that ignores case is read for its literals with case kept,
    and only the literals that survive are spelled out in every case: a
    keyword list in `(?i)` was every spelling of every word, cut to 64 at
    the end. HTML's first line 5.8 -> 3.5 ms on Oniguruma, as on master.
  - The prefilter agrees with Oniguruma ignoring case: `(?i)ss` matches `ß`
    there, and `ff`, `fi`, `fl` and `st` their ligatures, while
    `regex-syntax` folds one character to one, so a line holding only the
    ligature was turned away. Where the engine folds that way and a pattern
    turns `i` on, each literal is cut short of every pair and every
    non-ASCII letter but `ſ` and the Kelvin sign (`unfolded`); fancy-regex
    folds as `regex-syntax` does and keeps them. `make bench` the same.
  - A pattern whose every match holds a literal after characters that
    cannot include it — `(?=\w+\s*=\s*function)`, `(?=(?:\w+\s*)?\`)` —
    is tried only in the run of those characters before each place the
    literal is, with the engine's match at one position (fancy-regex has
    none, and searches once from the first run). Four of JavaScript's
    lookaheads were most of a minified line's time. `make bench` Rust 21.2 ->
    16.9 µs a line, TypeScript 14.3 -> 12.6, jsdoc 24.6 -> 21.7; peak memory
    0.1 MB up. Upstream's corpus the same, cold or warm, once a run's bytes
    past ASCII are set once rather than once per range of a class.
  - A line paused part-way says how far it is settled
    (`ParseState::paused_line`), and the pause is handed that position: a
    caller colours a long line as far as it shows, and goes on from there.
  - A pause packs the ops a line has so far (`ParseState::parse_line_packed`,
    `LineOps`), about three bytes each where the list takes thirty-two. A
    2.3 MB line with lines under it peaked at 205 MB in this editor and
    peaks at 47, one that is all inside `(function(){` at 310 and 47.
    `make bench` within its noise, `make conformance` the same.
  - What characters a line holds is gathered once (`ByteSet`), and a pattern
    that needs one it lacks (`Needs`) is passed over without being read; the
    empty pattern and a lookahead for one character are answered without the
    engine (`Plain`). `make bench` Rust 17.9 -> 14.8 µs a line, TypeScript
    13.8 -> 10.4, jsdoc 24.1 -> 21.6, HTML 7.7 -> 6.8.
  - A prefilter turned away lines the engine matches for `[+--]`,
    `[[:space:]]` past ASCII, `.` under `(?m:)`, and an optional start before
    a lookaround. Every pattern of Packages and `bat`, searched with and
    without its prefilter on made-up text, now answers the same.
  - `Regex::is_match` is of the text's start on every engine.
  - A `fail` rewinds 4096 lines (`ParseState::rewind_lines`), where Sublime
    Text's documentation says 128 and Sublime Text goes back a hundred
    thousand. This editor's colourer asks for 128: see `embed::parser`.
  - A file name's syntax is by its longest dotted end, in its own case first
    (`find_syntax_by_file_name`), and a version 1 guest's `set` out of its
    `main` pops no scope an `embed_scope` stood in for. Both probed.
  - What `extends` merges, references by path, `pop: N` at the bottom, `main`
    named inside a guest, an embed that pops before its escape: Sublime Text's
    answers in both versions are `testdata/sublime_probes/answers.json` in the
    clone, asked with this editor's `tools/hidden-sublime.py`. A definition it
    refuses keeps its other rules here, and says so in `warnings()`.
    Left different, a character or so each: the scopes of the host on the
    `escape` of an `embed` that has a `pop: N`, of which Sublime Text takes
    off one context too many; `main`'s own `meta_content_scope` when pushed from another
    syntax, the `embed_scope` once the embedded syntax has popped, and the
    prototype in a `main` the prototype itself pushes, all of which Sublime
    Text drops; and version 1's clears of several targets.
  - A clone of a `ParseState` goes on numbering its lines' searches where
    the original was: a line paused there and finished in the clone was
    filed under a number the clone would hand out again, and read back on a
    later line as that line's answer.
  - A syntax a merge cannot unpack to link again is a warning instead of
    silence.
  - A `push`, `set` or `embed` of a syntax the set lacks is Plain Text, and
    an `include` of one is skipped, as Sublime Text does (#248, #449); a
    built set always has a Plain Text syntax to fall back to. A context the
    syntax lacks stays unresolved: ST refuses that definition. Probed. A
    dump written before this does not load.
  - A `captures:` group is coloured where it overlaps the match, a
    lookaround's included, rather than dropped at load (#648). Probed:
    `(foo)(?=(barrr)baz)(bar)` gives `bar` both groups' scopes.
  - A version 2 target with `clear_scopes` and a `meta_scope` clears its
    trigger once for itself and once for each context after it, up to the
    next that clears, when the firing context has nothing of its own on top
    and there is no pop count (#670). 31 of 35 probe variants match ST, 16
    did; the rest put two clearing targets in one list.
  - `ParseState` is `Send` and `Sync` on every engine (#297): the search
    cache is keyed by the pattern's address, and Oniguruma's region is
    wrapped in a type that says so.
  - A version 2 `push` or `set` works out its trigger in one place
    (`enter_targets`): each target's `clear_scopes` and `meta_scope` in
    turn over the stack under the firing context, pop counts included, and a
    lookahead `push` keeps the popped frames' `meta_content_scope`. 75 of 77
    probe variants match ST; the two left are `clear_scopes: 0`, which ST
    refuses.
  - A line several cross-line fails read again comes back in `replayed`
    once, with its last reading (#655).
  - #322's `SyntaxSetBuilder::remove`, merged, and on top: it reaches the
    syntaxes of a set taken back by `into_builder`, relinking all of them,
    and keeps `path_syntaxes` right (#321).
  - A `clear_scopes` is `true` or a count, a fraction cut to its whole part
    as ST does (`2.7` clears 2); one of 0 or below, `false` or a string is a
    load error, as ST refuses it. `-1` was cast to a count that cleared the
    whole stack.
    The 79 probe variants behind the trigger rule are cases in the
    reference audit, with ST's columns.
  - A theme reads every global setting ST documents (#515): 22 more, with
    `CornerStyle`; `make themes` packs only the default theme folders.
  - A `.tmTheme` keeps what ST draws: `stippled_underline`,
    `squiggly_underline` and `glow`, colours written as CSS
    (`csscolorparser`), and a rule's `selectionForeground`; what it still
    cannot read is in `Theme::warnings`. The editor reads a user's `.tmTheme`
    through it.
  - `SelectorIndex` is the highlighter's filing by first atom, public, with
    `matching` for a caller resolving styles of its own. Of equal scores the
    later rule wins in the highlighter too, as ST answers
    (`MurciSchemeTies` in the oracle's probes).
  - Comment markers are read as ST's `Default/comment.py` reads them, and
    `ScopedMetadata::line_comment_disables_indent` gives the flag beside the
    line comment.
  - Lines are parsed with their `\n` only (#394): `load_defaults_nonewlines`
    and its dump, the rewriting of patterns for lines without one,
    `parse_html_for_line` and the `lines_include_newline` argument are gone,
    and `parse_line` says a line keeps its newline. No line type: a file's
    last line has none, so the type could not require one. `SCOPE_REPO` is private,
    with `with_scope_repo` in its place (#575, #626); `MIGRATION.md` is the
    6.0 guide (#622).
  - `ParseState::ignore_bad_patterns` skips a pattern the engine cannot
    compile, as a warning, instead of failing the line: #564's option. #564
    (Canop) is merged for its authorship with `next`'s tree, since its
    constructor flag and fallible `Regex::search` are already covered.
  - Every public function returning a `Result` says when it fails, denied in
    CI (#440); the child operator `>` is pinned to ST's answers (#647);
    `ASSETS.md` says where the bundled syntaxes and themes come from and
    under what (#301); the dead codecov badge is gone (#496).
  - The parser names the engines when none is enabled (#291, #710), and the
    dependency floors are ones it builds with, checked in CI at direct
    minimal versions (#446).
  - Measured and not taken: the synthetic pattern built on a `branch` match,
    never compiled, so removing it was flat; packed contexts as varints (dumps 11% smaller,
    unpacking 11% slower); `^`-anchored searches started at the next line
    start; an embed's escape as a shared regex; a contiguous Aho-Corasick NFA
    (half the prefilter memory, 3% slower than Teddy).
  - Measured and not taken: trimming `pending_lines` to the oldest live
    branch point. It holds every line of a stretch where some branch is
    open, and such stretches can outlast the 128-line expiry, but over
    `make engines`' whole corpus the longest is 366 lines and 19 KB — not
    worth moving the indices the branch points and replays keep into it.
  - Measured and not taken, each too small for what it changes: copying the
    best match's region only for the winner (118,016 copies over 21,821 lines
    of `bat`'s samples, under 0.5% of the parse even if all but one per token
    went, and Oniguruma's region has no copy into an existing one); and freeing
    a syntax's packed contexts once unpacked (5–28 KB a language — TypeScript
    the most — against re-packing them for every clone and dump).
  - Patterns are packed as written and expanded when their syntax is
    unpacked (#541), wherever expanding them gives back exactly the pattern —
    checked one by one as they are packed. The pipeline that makes a pattern
    moved out of `yaml-load` into `parsing::rewrite` for it, and `{{name}}` is
    found by a scan. This editor's dump 3,184,258 → 2,948,154 bytes, the
    bundled ones 10% smaller, definitions load faster; a language's first
    colours about 0.2 ms more. A dump written before it does not load.
  - `HighlightLines` and `ClassedHTMLGenerator` apply the corrections a
    cross-line `fail` sends back, from the line the branch opened on; they
    dropped them, and drew every line after a revised one from the reading
    the parser had given up. `HighlightLines::highlight_line_final` hands a
    line back only once nothing can change it (#617).
  - Scope selectors read `>`, the child operator of build 4201 (#647), held
    in the path as a scope named `>` so a theme dump loads as it did; a path
    scores where it matches deepest; and a selector is read from the left,
    stopping where Sublime Text stops on text that is not a selector. All of
    it from the oracle's `selectors` job, whose answers are `SUBLIME_SCORES`.
  - A pattern spelling surrogate code points loads with fancy-regex, and a
    hidden syntax waits for the syntaxes extending it before its patterns are
    compiled: KDL2 colours on both engines, with no warning (#607).
  - `css_for_theme_with_class_style` returns a `String` (#468).
  - Tried and not taken, each measured flat on `make bench` (and the second
    on `make engines` too): the search cache filed by context with a vector
    per pattern; filed by compiled regex, so a rule shared by two contexts is
    searched once; the match's start kept in the entry, so a staleness check
    does not read the region's arrays.
  - A child's `first_line_match` reads the variables it inherits: it was
    expanded before `extends` merged them, and TypeScript's
    `^\#! .* {{shebang_language}}` became `^\#! .*`, every shebang. Found when
    `testdata/Packages` moved to upstream's latest, which `next` now pins.
  - `make syntaxes-check` and `make syntaxes-update`: every definition test on
    both engines, and the same after moving the definitions to their
    upstreams' latest.
  - `make grammars` (the `synregex` example): every regex of Shiki's 260
    TextMate grammars — 34,686, what VS Code-compatible highlighters such as
    giallo read — compiled with each engine and searched over its language's
    sample, the two diffed against `testdata/known_grammar_differences.txt`.
    Both engines compile all of them and find the same in all 32,564 searched;
    CI runs it. Not vendored here.
  - `make engines` (the `synops` example): Packages' syntax tests and `bat`'s
    curated definitions and sample files, parsed by each regex engine and
    diffed against `testdata/known_engine_differences.txt`, with load time,
    parse time, peak memory and the slowest files on stderr. Not vendored
    here, like the rest of `examples/` and `testdata/`.
  - Nested branches cost a few readings and not twice as many a level: an
    alternative that failed at a place is not read again there when what
    holds the branch is the same. Arrow functions in the defaults of one
    another went from seconds to milliseconds.
  - A branch's later alternative is entered by the code that enters the first,
    so a `\1` in it finds what the branch matched and the match keeps the same
    scopes. It used to be written out by hand, with no captures.
  - `captures` over the same text nest by number, and a version 1 `pop: N` with
    an `embed` or several targets keeps the scope it fires from on its match,
    as version 2 did.
  - `- (b | c)` in a selector excludes both and not either, and an empty member
    of a list selects nothing.
  - `ScopedMetadata::comments`: every comment declared for a scope, merged
    variable by variable. A definition with a `#` in its file name is found.
  - Seen in Sublime Text and not taken, being its mistakes: a trigger's
    `clear_scopes` counted twice or taking the match's own scope off when
    contexts are popped too, the scopes of a context shown twice when every
    alternative failed, the `embed_scope` of whichever embed of a syntax came
    first in the text, the `meta_content_scope` of a pushed syntax's `main`
    lost, and a trailing comma in a selector matching everything.
  - A branch with no alternative left keeps its `pop: N`: the contexts stayed
    open. As many contexts are entered as in Sublime Text, and a rule past
    that keeps its scopes; it stopped matching at a hundred frames.
  - `pop: N` in what is embedded stops at the `embed`. Sublime Text takes it
    out of the host, whose rules are not read until the `escape` and which is a
    context short after it.
  - The scope of an embedded syntax goes before the `meta_scope` of its `main`,
    as in a file of its own, and stays on a match that pops or sets that
    `main`; `FileScope` in `parser.rs` says where a frame holds it.
  - Entering the file's `main` is no part of a loop that reads nothing.
  - A backreference to no group, in a rule that is not a `pop` or an `escape`,
    is found on loading and costs that rule. It failed every line that reached
    it. Where Sublime Text is not followed on purpose is held to by
    `testdata/sublime_probes/differences.json` in the clone.
  - A line given up on for a loop still ends an `embed` at its `escape`.
  - `SyntaxSet::warm` and `Regex::compile_for`: a syntax unpacked whole and
    every match pattern compiled ahead of use, with the escapes of its embeds,
    from another thread. Compiling
    is most of what a language's first lines cost — a cold JavaScript window
    9 ms, warm 1.5, of which unpacking alone (`materialize`) saved 1 — and this
    editor warms the syntaxes `warm_syntaxes` names while its colourer is idle.

## Oniguruma, fancy-regex or Ferroni

**This editor builds with Ferroni** (`regex-ferroni`), Oniguruma ported to
Rust, so no C library is in the regex path. `next` carries it beside
Oniguruma and fancy-regex. It is given
Oniguruma's own syntax, which is what `onig::Syntax::default()` resolves to,
and it reads the same scope operations as Oniguruma on every file of the
corpus. Switched over here: `make conformance` unchanged, every folder's count
included, and its scopes half in 1.9 s; `make bench` 18.4–19.9 / 13.1–14.0 /
7.1–7.5 µs per line (Rust / TypeScript / HTML) against Oniguruma's 21.6–23.8 /
16.3–17.1 / 8.2–9.3 the same day, at the same peak memory.


Oniguruma, measured by `make engines` and by this editor's own bench switched
over, with regex compilation kept out of the timing. fancy-regex is slower per
line on every language the bench has — TypeScript by about 40%, Rust and HTML
by under 10% — takes four times as long to load `make engines`' set, peaks at
about 1.7× the memory in the bench and 7× in `make engines`. Oniguruma's one bad file was Markdown's
table detector, which backtracked exponentially until sublimehq/Packages#4652
flattened it upstream. Re-measure before reopening it: the gap is the engine's,
not ours.

What is left of fancy-regex's gap is the engine's own: profiled over the
corpus, a parse spends its time in fancy-regex's VM, in `captures_from_pos`
building captures — it has no way to fill an existing set, and syntect always
asks for one — and in compiling the regex crate's automata on first use.
Nothing in syntect's wrapper is worth taking out.

The engines agree on every file of `make engines`, and
`known_engine_differences.txt` holds only Rust's catastrophic-backtracking test
line, which both engines colour alike: Oniguruma's output names the pattern it
gave up on, and fancy-regex answers it. Oniguruma's `\o` is rewritten to what
fancy-regex reads, and fancy-regex's size limit is raised so `bat`'s `hosts`
compiles (about 25 MB for that one pattern, where it is searched).

## Sending a change upstream, and bringing it back

The clone is `$UPSTREAM`, wherever it is on this machine — named as
`SYNTECT_UPSTREAM` in the untracked `local.mk`.

1. **Bring the clone up to date first.** Commits reach the fork from more than
   one machine, so fetch, and merge upstream's master into `next`.
2. **Make the change on `next`**, with its test, its probe and its corpus number
   (see "How a parser change gets justified here"), and run what upstream's CI
   runs — below. It is not sent upstream on its own: that is the user's call,
   for the changes together.
3. **Someone else's PR worth having** is merged into `next` as a merge commit,
   so it keeps its author. Run upstream's CI checks on the merge: PRs that pass
   alone can break together, and what we would do better goes on top as a
   commit of ours. Push `next` to the fork.
4. **Copy `next` here** (see "Moving to a new upstream"), and `make
   syntect-drift REF=next` prints no drift. Then `make check`, `make bench` and
   `make conformance` here, with before and after in the commit.

**Before pushing, run what upstream's CI runs — `.github/workflows/CI.yml`
there is the list, and none of it runs here.** `make check` passes whatever
these say, which is how a build broken for months reached #705:

- **Every feature set, not only the one the editor builds.** This editor turns
  `yaml-load` on, so code that calls into `yaml_load` from outside it builds
  here and fails without the feature. CI runs `cargo hack --feature-powerset`;
  `cargo check --no-default-features --features regex-fancy,default-syntaxes`
  is the case that caught it.
- **`cargo fmt --check`**, which fails the job on layout alone. Run `cargo fmt`
  in the clone before the commit is copied here, so the two stay the same bytes.
- **`cargo test`**, including the `public_api` snapshot: a change to anything
  `pub` updates `tests/snapshots/public-api.txt` in the same commit
  (`UPDATE_SNAPSHOTS=yes cargo test --test public_api`). It installs a nightly
  through `rustup`, so where there is no `rustup` it cannot run, and the
  report says it was not run.
- **`RUSTDOCFLAGS='--deny warnings' cargo doc`**: a broken intra-doc link is a
  failed job.

## Moving to a new upstream

1. Merge upstream's master into `next`, and run upstream's CI checks there.
   Then `git archive next src assets Cargo.toml Readme.md CHANGELOG.md
   DESIGN.md LICENSE.txt` from the clone, over `vendor/syntect`, through
   `tar -xm`: the archive's times are the commit's, older than what cargo last
   built, and `build.rs` then keeps a stale syntect that writes a dump the
   editor cannot read.
2. Drop the `[dev-dependencies]`, `[[example]]` and `[[bench]]` sections from
   its `Cargo.toml`: they name files this copy does not carry. `assets/` is kept because upstream's own tests read it; this
   editor does not, and `default-syntaxes` is **off** here: the only thing it
   offers is `SyntaxSet::load_defaults_*`, which nothing calls.
3. `make syntect-drift REF=next` prints no drift.
4. `make check`, then `make bench` and `make conformance`, before and after,
   and say in the commit which commit it moved from and to.
   **Run the corpus before you trust the build**: it is what found the Perl
   hang, and a parser that hangs looks exactly like a parser that is slow until
   you time it.
5. Delete from this file what upstream has taken.

## Where the numbers stand

| | |
|---|---|
| the corpus | **0 of 619,809** assertions fail, in one whole run. Every folder, all 212 files |
| what is not asked | **5,097** symbol assertions (`@`), which need a symbol index this editor does not have. Printed by the run, never counted as passing |
| `make conformance`, whole | **1.8 s**, plus 20 s for the debug prefilter half, which builds Ferroni and syntect unoptimised (2.1 s in release), on a balanced power profile. Nothing is left out |
| `make bench` | **16.6–17.5 / 13.4–14.2 / 7.0–8.1** µs per line (Rust / TypeScript / HTML), regex compilation excluded; the set loads in 1.3–1.5 ms. The peak it prints is RSS, which counts the binary's own pages: byte-identical builds have peaked 6 MB apart, so a memory change is judged by a counting allocator, not by that figure |
| the build | 212 of Sublime's definitions, 0 skipped, 137 third-party, 1 unresolved context reference — which the build names every time |

`make corpus LANG=Java` is one folder and every failure it has, in under a
second — which is what it always claimed to be and was not: `MURCI_CORPUS`
reached only the per-folder assertion, so the target ran the whole corpus and
printed sixty examples. `conformance::run` reads it now, matching the folder of
the name *relative to the corpus root*, so `Java` is `Java/` and not
`JavaScript/` as well.

`EXPECTED` in `src/syntax/sublime.rs` asserts every folder's count exactly, in
both directions — a folder that got worse and a folder that got better both
fail. It is the thing that will tell you what a change did.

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
Most of what is now upstream's parser was made that way.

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
  ones. With both gone, **ST fails 3 assertions in its entire corpus** — 137,707 of them in 267 files,
  at ST 4206 with its packages as of 2026-12-04: two in Markdown, one in PackageDev, which is not a package we build.
  It was 486 when first asked.

## Open work

### Two facts from the reference and the dev channel, still unspent

- **The 128-line rewind bound is documented and not what happens**: Sublime
  Text goes back every distance it was asked, up to a hundred thousand lines.
  See `ParseState::rewind_lines`.
- **Build 4173 "improved accuracy of scope selectors".** Spent: change 36 was
  `&` and grouping, and the `selectors` job in `tools/sublime-oracle/` then
  asked 56 cases of the rest — atoms, paths with gaps, exclusions, unions,
  whitespace and ranking. One differed, a selector that is only an exclusion,
  and is fixed on `next`; the answers are a test there,
  `selectors_match_and_rank_as_sublime_text_does`.

### Where a line's time goes now

`make profile`: Oniguruma itself is about half of it, and the parser's own
share is mostly waiting on memory — the pattern, then its cache entry, once
per pattern per token. The largest single piece of Oniguruma's is not
matching: `match_at` starts every search on an `alloca` stack and, on the way
out, `STACK_SAVE` mallocs a buffer and copies the whole stack into it
(`regexec.c`), which the search then frees — around a tenth of a line's time,
for a copy nothing reads when the search ends there. Fixing it is a change to
Oniguruma's C, and the user has decided against patching Oniguruma: it is a
cost of the engine, recorded so nobody measures it again.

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
| A rewind re-emits everything the trigger emitted | `handle_fail`, `lookahead_unwind_ops` | Adding an op to the trigger's initial phase in `push_meta_ops` and not to where a rewind emits it again, now `trigger_again` alone. `ops_snapshot_len` is taken *before* that phase runs, so anything it emits is truncated away and has to be put back; the `pop: N` unwinding was missing from both lists and the parser's own stack and its ops disagreed for the rest of the file — change 26 |
| A rule that changes nothing does not match empty | `search_with_end`'s `does_something` | Adding an operation to the list that reaches `perform_op` without moving the cursor and not listing it here. `MatchOperation::None` was listed; the unresolvable `fail` change 4 lets through was not, and `- match: '(?=;)' fail: nobody` hung the parser on the first line it met. Upstream's `branch_fail_nonexistent_name` is that definition, and their suite does not run here |
| A branch that ran out gives the position back, on any line | `skipped_branches`, `ReplayRequest::skip` | Advancing one character past the lookahead. It is upstream's step and it lands inside the token the parent context was about to match; change 19 stopped doing it on the line the branch started on and change 27 stopped doing it inside the replay. Two arms, one rule |
| A replay does not nest | `replay_pending`, `run_replays` | Letting a `fail` inside a replay start a replay of its own. Two loops over the same buffered lines, last-write-wins, and the abandoned alternative is the one that survives — change 24 |
| The parser answers as ST does on the reference's own rules | `tools/sublime-oracle/probes/reference/`, `answers.json` | Editing `answers.json` to make a case pass, which is the corpus rule (`EXPECTED`) applied to the only other record of what ST does. Retake it with `make oracle ORACLE_REFUSED=1` — the definitions ST refuses are left out otherwise — and say in the commit what moved |
| A syntax that reached the set can be parsed at all | the refusal paths in `resolve_extends` | Leaving a child whose `extends` was refused without a `main`. Nothing in the shipped set can reach it and no test that loads the set would have noticed; the user's own `syntaxes/` folder reaches it with one file and two lines, and `ParseState::new` panics — change 33 |
| A version 1 file gets version 1's answers | the `version` reads in `parser.rs`, `build_capture_ops`, `summed_push_clear`, `exec_escape` | Dropping a gate on a re-vendor. It fails in the direction nobody looks: the file gets version 2's *better* behaviour, no assertion anywhere fails, and the definition — written against ST, which does the older thing — is coloured to a contract its author never had. Three of the six were like that until the documentation's examples were run at both versions — changes 30, 31, 32 |
| A correction starts at the line the branch opened on | `Held` and `take_corrections` in `parser.rs`; `Buffered` in `src/workers/highlight.rs` | Deciding whether to keep a line, and the state it was drawn from, *before* parsing it. The line a branch opens on is not speculative until it is parsed, and it is the first line `replayed` names: kept with the state after it, it is redrawn on top of itself. Every multi-line TypeScript arrow function put `source.ts` on the stack twice for the rest of the file, and nothing failed — `a_branch_that_resolves_on_a_later_line_recolours_the_ones_above` now counts the roots |
| A selector path counts where it matches deepest | `ScopeStack::does_match` | Matching from the first scope down. The match is found either way, so nothing that asks *whether* a selector matches can tell; only the ranking moves, and a scheme rule for `source string` loses to the wrong rule inside an embedded language. `selectors_match_and_rank_as_sublime_text_does` has Sublime Text's scores for it |
| A branch point's liveness is asked one way | `branch_point_is_live` | Asking it inline again. It was asked in six places, four of them wrong, and a `fail:` after certain pops silently did nothing — change 20 |

### Not ours, confirmed

Recorded so they are not re-investigated.

- **A CDATA section in a plist read as empty.** It was `plist` skipping CDATA
  events (ebarnard/rust-plist#225, fixed by #226), so syntect asks for the
  version that reads them, and the default metadata is built with it.
- **Read again by running each report's own reproducer**
  (`upstreams_reported_hangs_and_panics_stay_fixed`,
  `non_consuming_cycles_upstream_hangs_on_end_here`): #721's three
  out-of-range panics, #637's Perl text, #707's TypeScript ternary, #460's
  JavaScript, #712's growing `set`, #656's skipped guard depth and #709's
  zero-width `set` all parse here, every op inside its line. #709's include
  cycle and #564's unvalidated regexes did not, and are changes 44 and 45.
- **Closed issues and unmerged PRs were read too.** Everything merged is
  already here (upstream master is merged into `next`). #632 – #634 and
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
  **#722** is a README line; the open PRs are under "What `next` carries".
- **#704 — CVE-2019-16163.** Affects `onig ^5.0` as resolved by syntect 3.x and
  4.x. `next` asks for onig 6, and this editor builds Ferroni and resolves no
  `onig` at all. Not affected.
- **#574 — merging two syntax sets panics.** The report adds syntaxes from
  *another* set's builder. Our user-folder merge is `into_builder()` on our own set
  plus `add_from_folder`, the supported path. Re-check if that ever changes.
- **#297 — `ParseState` is not `Send`/`Sync` with onig.** Answered on `next`,
  above: it is both on every engine.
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
- **The rest of the #631 stack** (#646, #648, #649, #652, #653, #665, #667 –
  #676, #678, #691, #692) was read for the files it names, and every one is
  already right here. Their per-folder baselines — Batch File, ASP, C#, Rails,
  JSP, LaTeX, HAML, Java, Markdown, Python, Bash, Zsh, D, Clojure — are all at
  zero in `EXPECTED`. #674 and #678 fix upstream's `examples/syntest.rs`, which
  `make conformance` does not run. #691's loop is
  `can_parse_non_consuming_pop_with_multi_push_that_does_not_loop`, and #692's
  Perl POD hang is the class #637's reproducer already covers; the Perl folder
  runs whole inside the corpus budget.
- **Open PRs read again, not taken:** #611 (line highlighting in
  `ClassedHTMLGenerator`), whose author doubts it belongs in syntect and
  whose alternative, #627, upstream closed; #604, a feature that adds a
  dependency on a crate which itself depends on syntect and is used by no
  code here; #576, whose `once_cell` is already gone; #480, a proof of
  concept by its own account; #185, a 2018 rework of `syntest` that
  `make syntest` has outgrown; #558, a README line.
- **#702 — `as_latex_escaped` emits `(r, b, g)` and re-escapes its own
  backslashes.** A real bug, in our copy too, in a function nothing here calls:
  the editor has no LaTeX export and never will. It is already an open PR of
  theirs, so carrying it early buys nobody anything. Left alone deliberately, not
  missed.
- **#693** is a README line. **#696 – #701**, the stacked 6.0 rewrite of
  the branch and replay machinery, were closed unmerged on 2026-12-04; none was
  a colouring difference. If something like it comes back, the tests #705
  brought are the questions to re-ask of the new engine.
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
- Sublime does not use Oniguruma at all (build 4181), so its speed is not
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
Reopening it would need a profile (`make profile`) answering one
question first — what share of the per-line cost is Oniguruma backtracking
against `find_best_match` overhead — because that answer could make the whole
step unnecessary.

### Upstream's open issues `next` or master answers

Checked against `next`, for when it is sent upstream — each can be closed
with the commit that answers it:

- **#36**, `&` and grouping in selectors: #705.
- **#718**, parser bookkeeping a fifth of a line: each context's patterns
  are walked once (change 42), the search cache hashes with one multiply
  (#720), and a match's region is lent rather than copied.
- **#562**, adding to a built set: a merge unpacks only what it changes.
- **#481** and **#541**: on `next`, under "What `next` carries".
- **#588**, `dep:` for optional dependencies: every one in `Cargo.toml`.
- **#607**, KDL2 panicking a host at load: it loads and colours on both
  engines, with no warning. Its hidden base names variables only its child
  defines, and a hidden syntax now waits for its children before its
  patterns are compiled; one pattern spells surrogate code points, which
  fancy-regex now reads.
- **#570**, TypeScript in Markdown: ```` ```ts ````, ```` ```typescript ````
  and ```` ```tsx ```` embed it, in the bundled set and in `testdata`.
- **#617**, a branch-aware easy API: `HighlightLines::highlight_line_final`,
  and `HighlightLines` and `ClassedHTMLGenerator` no longer drop the
  corrections a cross-line `fail` sends back.
- **#287**, fancy-regex refusing PHP's `(?# … )`, AsciiDoc's `{,3}` and an
  ARM syntax's `\g<id>`: all three load and match on both engines.
- **#460** and **#637**, a JavaScript hang and Perl's wrong output: their
  reproducers are `upstreams_reported_hangs_and_panics_stay_fixed` in
  Murci's tree.
- **#575**, the public `once_cell`: gone, with #576.
- **#468**, `css_for_theme_with_class_style` fallible with nothing to fail:
  it returns a `String`.
- **#509** is the definition's: Sublime's C reads `% + 10p` as a printf
  placeholder — flags ` +`, width `10`, conversion `p`.

- **#647**, the `>` child operator of build 4201: on `next`, written from
  the oracle's `selectors` job — scoring, which alignment counts, a `>` at
  either end or alone, spacing, the other operators — and those answers are
  `SUBLIME_SCORES`. They also showed a path counts where it matches deepest,
  which syntect had not done for any selector.
  The same job asked what Sublime Text does with text that is not a
  selector — `(source.php > meta.block) keyword` is the group alone — and
  syntect reads it that way now: reading stops at the first thing that is
  not an operator, and a group cut short matches nothing.

### Closed: not features

Recorded so they are not proposed again. None is a bug or a cost; each is
something this fork could gain rather than something it gets wrong.

- **#418 — read `.tmLanguage` natively.** `bat` curates several languages that
  only exist as plists; `add_from_folder` reads `.sublime-syntax` and nothing
  else, so we skip them — as `bat` does. A language nobody has a
  `.sublime-syntax` for is a file the user drops in, which already works.
- **The automaton above**, with its own measurements.

**#481** and **#541** are on `next`, above.

### What this copy cannot check about itself

**Upstream's own test suite does not run here.** `testdata/` and the
dev-dependencies are not vendored, so `cargo test -p syntect` does not compile.
It runs in the clone, with everything upstream's CI checks, which is why a
change goes there first.
