"""Ask Sublime Text what a syntax definition is *supposed* to produce.

Sublime Text is the only oracle for that. Its documentation describes each
feature of the syntax format on its own and never the cross-product, so the
questions this project keeps running into — when a `pop: 2 + set:` fires into a
target carrying both `clear_scopes` and a `meta_scope`, in what order do the
popped frames' meta scopes, the clear, and the trigger token's own scope
apply — cannot be answered from the documentation, from `vendor/syntect`, or by
reasoning. They can only be answered by asking the application. Upstream
syntect's own pull requests do exactly this: #649, #654, #678 and #684 each
record probing ST for ground truth.

This is that probe. It lives in the repository at `tools/sublime-oracle/` and is
copied into `Packages/murci-oracle/` by `make oracle`, so the source is
versioned and reviewable and the deployed copy is disposable.

### What it is for, first

`sublime_api.run_syntax_test` runs the same assertion format
`src/syntax/conformance.rs` reads, over the *same test files* — ST ships them
inside its `.sublime-package` archives and they are byte-identical to the corpus
under `.syntaxes/Tests/`, which is checked here rather than assumed. So it
answers the one question our own harness cannot: whether our reading of the
format is right. Upstream found three bugs in theirs (#654, #674, #678) and ours
is a separate implementation with no reason to be right where theirs was wrong.

### How it reports

Never to the screen. It writes JSON to `/tmp/murci-oracle/`, one file per
probe, because the point is a number this project can read — and because the
screen is the user's (the ninth rule). Nothing here opens a tab, focuses a
window or shows a panel: the views it needs are
`create_output_panel(..., unlisted=True)`, which exist without being displayed.

**And it must not freeze the editor.** `run_syntax_test` is synchronous on the
main thread, so a sweep of two hundred files would hang ST for as long as it
takes. Everything runs in small chunks with `set_timeout` between them, which
hands the frame back; somebody typing in ST while this runs should not be able to
tell.

### Three things that cost a run each, so they are written down

**A plugin is only imported from a package's top level.** A `.py` inside a
subfolder of `Packages/User/` is never loaded, and nothing says so — the report
simply never appears. Hence a package folder of this project's own.

**`install` replacing the file does not make ST reload it; `touch` does.** So
`make oracle` touches it afterwards, and landing the file *is* the run.

**`run_syntax_test` takes a package resource path, not a filesystem path.**
`Packages/Clojure/tests/syntax_test_shebang.clj`, not
`/opt/sublime_text/...`. An absolute path comes back as
`(1, ['…: unable to read file'])`, which reads like a permissions problem and is
not one.
"""

import json
import os
import sys
import traceback

import sublime
import sublime_plugin

OUT = "/tmp/murci-oracle"

HERE = os.path.dirname(os.path.abspath(__file__))


def corpus():
    """Where this checkout's copy of upstream's test corpus is.

    The deployed copy of this probe lives under ST's `Packages/`, nowhere near
    the checkout it reports on, and a plugin loaded by an already-running ST
    inherits nothing from the shell that ran `make oracle`. So the path cannot
    be derived here and cannot come from the environment: `make oracle` writes
    it into `corpus.txt` beside this file, and this reads it back.

    Missing or unreadable means the probe was copied in by hand. Say so with
    `None` — `same_as_corpus` then reports "no corpus", which is a finding, and
    never a comparison against a path that happens to exist on this machine.
    """
    try:
        with open(os.path.join(HERE, "corpus.txt")) as f:
            path = f.read().strip()
    except OSError:
        return None
    return path or None

# How many test files to run before handing the frame back to ST.
CHUNK = 3


def write(name, data):
    os.makedirs(OUT, exist_ok=True)
    path = os.path.join(OUT, name + ".json")
    with open(path, "w") as f:
        json.dump(data, f, indent=2, sort_keys=True)
    print("murci oracle: wrote " + path)


def guarded(name, fn):
    """Runs one probe, and writes what happened either way.

    A probe that raises writes its traceback into its own report rather than
    vanishing into ST's console, which nothing outside ST can read.
    """
    try:
        write(name, {"ok": True, "result": fn()})
    except Exception:
        write(name, {"ok": False, "traceback": traceback.format_exc()})


def environment():
    import sublime_api

    return {
        "version": sublime.version(),
        "platform": sublime.platform(),
        "python": sys.version.split()[0],
        "syntax_test_api": sorted(
            n for n in dir(sublime_api) if "syntax_test" in n.lower()
        ),
        "syntax_test_resources": len(sublime.find_resources("syntax_test*")),
        "syntax_test_sample": sorted(sublime.find_resources("syntax_test*"))[:12],
        "clojure_resources": sorted(
            r for r in sublime.find_resources("*") if "Clojure" in r
        )[:12],
        "installed_here": HERE,
    }


def same_as_corpus(resource):
    """Whether ST's copy of a test file is the one our corpus measures.

    Ours comes from a pinned sublimehq commit and ST ships its own; a comparison
    of counts between the two harnesses means nothing unless the bytes agree, and
    where they do not that is the finding rather than the failure.
    """
    # Packages/Clojure/tests/syntax_test_shebang.clj -> Clojure/tests/...
    tail = resource.split("/", 1)[1] if "/" in resource else resource
    root = corpus()
    if root is None:
        return {"corpus": None, "identical": None}
    mine = os.path.join(root, tail)
    if not os.path.exists(mine):
        return {"corpus": None, "identical": None}
    with open(mine, "rb") as f:
        ours = f.read()
    theirs = sublime.load_resource(resource).encode("utf-8")
    return {
        "corpus": mine,
        "identical": ours.decode("utf-8") == theirs.decode("utf-8"),
    }


def run_tests(name, resources, done=None):
    """`run_syntax_test` over each resource, a few per frame.

    Returns nothing: the report is written when the last chunk finishes, because
    the whole point of chunking is that this call has to end before ST draws
    again.
    """
    import sublime_api

    results = {}
    todo = list(resources)

    def step():
        try:
            for _ in range(CHUNK):
                if not todo:
                    write(
                        name,
                        {
                            "ok": True,
                            "result": {
                                "files": len(results),
                                "total_assertions": sum(
                                    r["assertions"] for r in results.values()
                                ),
                                "total_failures": sum(
                                    r["failures"] for r in results.values()
                                ),
                                "per_file": results,
                            },
                        },
                    )
                    if done:
                        done(results)
                    return
                resource = todo.pop(0)
                # `run_syntax_test` is synchronous on the main thread and the
                # report is only written when the last chunk finishes, so a file
                # that never returns takes every answer before it with it. This
                # marker is the one thing that survives a hang: whatever it names
                # when ST stops responding is the file that did it. One small
                # write per test file, against a run that is minutes long.
                write(name + "-current", {"resource": resource,
                                          "done_so_far": len(results)})
                first, messages = sublime_api.run_syntax_test(resource)
                results[resource] = {
                    # The tuple's first element is the number of assertions the
                    # file *ran*, not the number that failed — a file ST passes
                    # completely still returns a large one, with no messages.
                    # Getting that backwards reads as ST failing seventy thousand
                    # of its own assertions, so both are recorded under names
                    # that cannot be confused.
                    "assertions": first,
                    "failures": len(messages),
                    # Truncated for the report only. `failures` is counted before
                    # this, because truncating the list and then counting it is
                    # how the previous run lost the number it was for. Twelve
                    # rather than three because a probe file's messages *are* the
                    # result — each one is a forced failure whose "actual:" block
                    # is the readout — and a probe with seven questions lost four
                    # of its answers to a cap meant for the corpus.
                    "messages": messages[:12],
                    "bytes": same_as_corpus(resource),
                }
            sublime.set_timeout(step, 10)
        except Exception:
            write(name, {"ok": False, "traceback": traceback.format_exc(),
                         "done_so_far": results})

    sublime.set_timeout(step, 10)


def scoped(name, jobs):
    """Every column of one row of each job, as ST scopes it.

    Three stages, because two of them are not optional: a syntax assigned in one
    tick has not coloured the buffer by the end of it, and reading `scope_name`
    too early answers `text.plain` for every column — which looks exactly like a
    syntax that failed to load. The syntax is resolved to a real `Syntax` object
    first so that a path which matches nothing is an error here rather than a
    view that quietly stayed plain text.
    """
    window = sublime.active_window()
    panels = {}
    try:
        by_path = {s.path: s for s in sublime.list_syntaxes()}
        for key, job in jobs.items():
            want = job["syntax"]
            if want not in by_path:
                raise KeyError("no syntax at %r" % want)
            panel = window.create_output_panel("teo_" + key, unlisted=True)
            panel.run_command("append", {"characters": job["text"], "force": True})
            panel.assign_syntax(by_path[want])
            panels[key] = panel

        def read():
            out = {}
            try:
                for key, panel in panels.items():
                    row = jobs[key].get("row", 0)
                    line = panel.line(panel.text_point(row, 0))
                    out[key] = {
                        "syntax": panel.syntax().path if panel.syntax() else None,
                        "line": panel.substr(line),
                        "columns": [
                            panel.scope_name(panel.text_point(row, column)).strip()
                            for column in range(line.size() + 1)
                        ],
                    }
                write(name, {"ok": True, "result": out})
            except Exception:
                write(name, {"ok": False, "traceback": traceback.format_exc()})
            finally:
                for key in panels:
                    window.destroy_output_panel("teo_" + key)

        sublime.set_timeout(read, 1500)
    except Exception:
        write(name, {"ok": False, "traceback": traceback.format_exc()})


def clojure_shebang():
    """The disagreement worth settling first — **and this installation cannot.**

    Clojure is in the user's `ignored_packages`, so ST will not load its syntax
    and `run_syntax_test` cannot reach the file. Kept because the reasoning is
    the pattern every later probe follows, and because one line of the user's
    settings would make it answerable.


    `make conformance` fails exactly one of the 57 assertions in
    `Clojure/tests/syntax_test_shebang.clj`, and upstream's #678 says the reason
    is a harness bug rather than a colouring one: a syntax-test header's tail is
    the *closing* testtoken even when it is alphabetic (`clojure`, `dmd`,
    `dotnet run`), and ST clips each assertion line's selector at its first
    occurrence. Ours treats an alphabetic tail as a shebang instruction to
    ignore, so the selector keeps a `clojure` that ST would have cut.

    Ours reports, on line 3 asserting column 2 of line 1:

        wanted "comment.line.shebang.clojure constant.language.shebang.clojure"
        got    "source.clojure comment.line.shebang.clojure"

    Two things can be wrong and they have opposite fixes, which is why both are
    asked. `run_syntax_test` says whether ST passes the file at all — if it does,
    the difference is in reading the assertion and #678 is ours to apply. The
    scopes say what ST actually colours that column, which is what settles it if
    the parser is the one that is wrong.
    """
    text = sublime.load_resource("Packages/Clojure/tests/syntax_test_shebang.clj")
    scoped(
        "clojure-shebang-scopes",
        {
            # Row 0 is the header, which is what the `<-` assertions on rows 1
            # and 2 are about: `<-` tests the column the comment token starts at.
            "header": {
                "syntax": "Packages/Clojure/Clojure.sublime-syntax",
                "text": text,
                "row": 0,
            }
        },
    )
    return {"text": text}


def probes():
    r"""The assertion format itself, asked of ST with files built for it.

    Upstream's #678 says a syntax-test header's *tail* is the closing testtoken
    even when it is alphabetic, and that ST "clips each assertion line's selector
    at the first substring match". Those two halves disagree on the file this
    started from: Clojure's header tail is `clojure`, and the first substring
    match of `clojure` in
    `comment.line.shebang.clojure punctuation.definition.comment.clojure` is
    inside the *first scope name*, which would leave `comment.line.shebang.` and
    mangle a selector ST evidently accepts. Guessing which half is loose is how a
    harness acquires a bug that looks like a colouring failure, so it is asked.

    `probes/` carries a definition with two unmistakable scopes and one file per
    question, each built so that **pass and fail mean different readings** rather
    than "something is wrong":

    - `tail_trailing` — the tail at the end of the selector. Passes if stripped.
    - `tail_embedded` — the tail only *inside* the first scope name, with the
      rest of the selector unmatchable. Passes only if ST clipped at the first
      occurrence; fails if it strips a trailing token only.
    - `tail_multiword` — `dotnet run`, which #678 says behaves the same.
    - `past_eol` — columns beyond the end of the line under test, asserted
      against a scope nothing can have, so that ST's own error message prints the
      scopes it compared and #654's claim is read rather than predicted.
    - `prefixed_assertion` — two assertion lines with something other than
      whitespace before the testtoken, the second asserting what is true of the
      *source* line above them both and false of the assertion line between. Three
      readings, three signatures: 5 assertions and 0 failures means a prefixed
      line is an assertion and is skipped when the next one looks for the line it
      is about; 5 and 1 means it is an assertion but counts as source; 0 and 0
      means a testtoken with anything before it is not an assertion at all. ST
      answers 0 and 0.
    - `extends_variable_precedence` — a grandchild with two parents, the first
      declaring a variable and the second only inheriting the base's. Which one
      it ends up with decides whether a shebang inside an indented Markdown code
      fence is a shebang: `Zsh (for Markdown)` extends
      `Bash (for Markdown)` — which sets `no_indent: ^\s*` for exactly that —
      and then `Zsh`, which inherits `^` from `Bash` without ever mentioning it.
      `extends_variable_control` is the same assertion against the first parent
      alone, so a probe that fails everywhere is told apart from an answer.
    - `prototype_in_pushed` / `prototype_in_embedded` — which contexts the
      prototype is kept *out* of. A context the prototype can reach cannot have
      the prototype injected into it, and the question is what counts as
      reaching. Four files, because two rules explain the same result: pushed
      says a `push:` from within the prototype's reach does exclude the target
      (ST agrees with syntect, and the control shows the prototype is otherwise
      applied), embedded says an `embed:` after that push does *not*, and
      `…_plain` drops the `meta_include_prototype: false` in between to show it
      is not what makes the difference. Haskell is the file: five hops from its
      prototype to the branch every function declaration is read by.
    - `at_marker_*` / `gt_marker_*` — what `@` and `>` mean in the assertion
      format, which our harness had guessed at ("a label, and a reference back
      to one") and had wrong both times. `at_marker_kind` is `@@@@ definition`
      over a line with no symbol: ST runs one assertion and fails it with
      "symbol `aaaa` (global-definition) does not exist here", so `@` asks
      about the **symbol index**. `at_marker_right_scope` puts a scope selector
      that would match there and ST rejects the file — "unknown symbol
      specifier ... expected one of `none`, `local-definition`,
      `global-definition`, `definition` or `reference`" — so it is not a scope
      question under any reading. `at_marker_source` shows its line is not
      source: two assertions, and the `^^^^` beneath matched the line above the
      `@`. `at_marker_none` is the passing case.
      `gt_marker_right_scope` is a `>>>>` line with a scope that would match
      and ST runs **zero** assertions, `gt_marker_source` shows the `^^^^`
      below it measured against the `>>>>` line itself, and
      `gt_marker_after_at` puts one directly after an `@` line — where a label
      reference would finally have had something to refer to — and it behaves
      the same. So `>` is nothing, and its line is source. Upstream's #647.
    - `dup_scope` — whether a rule's own `scope:` collapses against an atom it
      is *unwinding*, which is upstream's #684's premise and had never been
      asked. Four shapes: a `pop: 2 + set:` whose scope restates both popped
      frames into a target with no `meta_scope`, the same into a target that has
      one (so the copies are not adjacent), one restating only the innermost
      popped frame, and — the control #684 says must not collapse — genuine
      nesting through a plain `push:`. **ST keeps the repeat in all four**, so
      there is nothing to collapse under any reading of it, and this parser
      already answers the same. `DupScope.sublime-syntax` is the definition;
      `a_rule_scope_that_restates_an_unwound_atom_is_not_collapsed` reads the
      same file.
    """
    return {r: sublime.load_resource(r) for r in
            sorted(sublime.find_resources("*.probe"))}


def pep723():
    """What ST puts on the stack inside PEP 723's TOML-in-comments block.

    Python embeds TOML into a `# /// script` comment block with
    `embed_scope: comment.line.number-sign.python source.toml.embedded.python`,
    and TOML's `table-key-accessor` has `clear_scopes: 1`. Which atom that
    clears is the question: ours takes `source.toml.embedded.python` off, so a
    key inside the block loses the scope the assertion is about, while a
    `[section]` two lines later keeps it. The columns of the key line, as ST
    scopes them, say what should have been cleared instead.
    """
    text = (
        "# /// script\n"
        '# requires-python = ">=3.8"\n'
        "# dependencies = [\n"
        '#     "requests",\n'
        "# ]\n"
        "#\n"
        "# [tools.black]\n"
        "#\n"
        "# ///\n"
    )
    scoped(
        "pep723",
        {
            "key": {
                "syntax": "Packages/Python/Python.sublime-syntax",
                "text": text,
                "row": 1,
            },
            "section": {
                "syntax": "Packages/Python/Python.sublime-syntax",
                "text": text,
                "row": 6,
            },
        },
    )
    return {"text": text}


def shellscript():
    """The two ShellScript clusters the corpus still fails, column by column.

    **Zsh's glob range.** `<5-21>` after a space goes down `redirection-input`,
    whose branch alternative fires `(\\d*)(<)` with a `set:` of five contexts —
    the second of which, `zsh-redirection-glob-range-end`, carries
    `clear_scopes: 1  # clear string.unquoted`. Ours emits that Clear one column
    late, so the `<` keeps `string.unquoted.shell` where the corpus asserts
    `- string`. The same construct one word earlier (`foo<5-21>`) takes the
    *string* branch, whose `clear_scopes` sits on the single context the branch
    pushes, and comes out right — so the question is what a multi-context `set:`
    does with a `clear_scopes` that is neither on the first context nor on the
    last, and ST's columns are the only thing that says.

    **Bash's backtick `for`.** Inside `` `…` `` a `for … done` is not read as a
    loop at all: `done` comes out `variable.function.shell` where
    `keyword.control.loop.end.shell` is wanted. The whole line's columns say
    where the reading first diverges, which is not necessarily at `done`.
    """
    zsh = ": foo<5-21> <5-21>bar\n"
    bash = "`for i in $(seq 100); do echo $i; done`\n"
    # `cmd_break` is `(?!cmd_char)` and a backtick is not one of Bash's
    # metacharacters, so `done` immediately before the closing backtick should
    # not match `done{{cmd_break}}` at all — and ST scopes it
    # `keyword.control.loop.end.shell` anyway. These three say whether the
    # embed's `escape` is what ends the word: the same line with a space before
    # the backtick (where `cmd_break` plainly holds), the same line inside
    # `$( )` (where `)` *is* a metacharacter), and a bare `done` against a
    # backtick with no loop around it at all.
    bash_spaced = "`for i in $(seq 100); do echo $i; done `\n"
    bash_parens = "$(for i in $(seq 100); do echo $i; done)\n"
    bash_bare = "`done`\n"
    scoped(
        "shellscript",
        {
            "zsh_glob": {
                "syntax": "Packages/ShellScript/Zsh.sublime-syntax",
                "text": zsh,
                "row": 0,
            },
            "bash_backtick_for": {
                "syntax": "Packages/ShellScript/Bash.sublime-syntax",
                "text": bash,
                "row": 0,
            },
            "bash_spaced": {
                "syntax": "Packages/ShellScript/Bash.sublime-syntax",
                "text": bash_spaced,
                "row": 0,
            },
            "bash_parens": {
                "syntax": "Packages/ShellScript/Bash.sublime-syntax",
                "text": bash_parens,
                "row": 0,
            },
            "bash_bare": {
                "syntax": "Packages/ShellScript/Bash.sublime-syntax",
                "text": bash_bare,
                "row": 0,
            },
        },
    )
    return {"zsh": zsh, "bash": bash, "bash_spaced": bash_spaced,
            "bash_parens": bash_parens, "bash_bare": bash_bare}


def regexp_modes():
    """Where `source.regexp` goes when a regex group switches x-mode.

    `RegExp (Basic)` opens a group with `push: [group-body,
    maybe-unexpected-quantifiers, group-start]` and then, on `(?x:` or `(?-i:`,
    fires `pop: 3` + `set: [group-body*, maybe-unexpected-quantifiers]` into a
    target carrying `clear_scopes: 1`. Two things go wrong on that and only the
    second costs an assertion:

    - `syntax_test_regexp.re:397` (`(?x:[ ] )`) produces ops the scope stack
      cannot apply — `pop of 4 with 3 on the stack` — while passing every one of
      its assertions, so nothing in the harness has ever reported it;
    - `syntax_test_python_strings.py:1633`, the same construct embedded in a
      Python raw string, loses `source.regexp` by the time the outer group
      closes, which is the one assertion Python fails.

    What the clear is *for* is the question: which atom ST takes off when
    `group-body` is entered, and whether it is the same one on a `pop: 3 + set:`
    as on the first `push:`. The columns say it; the definition does not.
    """
    regexp = "(?x:[ ] )\n"
    nested = "(?ix:some text(?-i:hello))(?iLmsux)(?a)foo\n"
    python = "match = re.search(r\'\'\'(?ix:some text(?-i:hello))(?iLmsux)(?a)foo\'\'\', line)\n"
    scoped(
        "regexp_modes",
        {
            "xmode": {
                "syntax": "Packages/Regular Expressions/RegExp.sublime-syntax",
                "text": regexp,
                "row": 0,
            },
            "nested": {
                "syntax": "Packages/Regular Expressions/RegExp.sublime-syntax",
                "text": nested,
                "row": 0,
            },
            "in_python": {
                "syntax": "Packages/Python/Python.sublime-syntax",
                "text": python,
                "row": 0,
            },
        },
    )
    return {"regexp": regexp, "nested": nested, "python": python}



def isolated_flag():
    """Whether an isolated `(?i)` reaches past the `|` after it.

    One row per question, and `IsolatedFlag.sublime-syntax` says why each one is
    there. A row that comes back scoped `hit.*` matched; Oniguruma's reading of
    the flag leaves `def`, `z` and `ghi` unmatched.
    """
    text = "def\nz\nghi\nabC\n"
    syntax = "Packages/murci-oracle/IsolatedFlag.sublime-syntax"
    scoped(
        "isolated_flag",
        {
            "alternation": {"syntax": syntax, "text": text, "row": 0},
            "group": {"syntax": syntax, "text": text, "row": 1},
            "backreference": {"syntax": syntax, "text": text, "row": 2},
            "flagged": {"syntax": syntax, "text": text, "row": 3},
        },
    )
    return {"text": text}


def markdown_link_def():
    """What a blank line after an unterminated link title belongs to.

    `[//]: # (testing` opens a link reference definition whose title is never
    closed. `link-title-common` ends the line with `- match: $\\n?` — the
    newline goes with it — and branches; the continuation fails on the blank
    line, so the title terminates there. What is then in force *on the blank
    line* is the question: `link-def-attr` is below the title and branches on
    `$` of its own, and where that branch point sits decides whether the blank
    line is still inside `meta.link.reference.def.markdown`.

    `syntax_test_markdown.md:3294` says it is, and it is the only assertion
    that file fails. The rows here are the four lines of it, so ST answers for
    each one rather than for the one we think is interesting.
    """
    text = "[//]: # (testing\nblah\n\ntext\n"
    jobs = {}
    for row in range(4):
        jobs["row%d" % row] = {
            "syntax": "Packages/Markdown/Markdown.sublime-syntax",
            "text": text,
            "row": row,
        }
    scoped("markdown_link_def", jobs)
    return {"text": text}


def csharp_tuple_type():
    """Whether a tuple type declared across lines is a tuple or a cast.

    `syntax_test_scope_C#7.cs:620` onwards is one construct spread over four
    lines — a tuple *type* in a declaration:

        (
            string Alpha,
            MyString Beta
        ) namedLetters = ("a", "b");

    `parens` is a six-alternative branch point with `fail: parens` cascading
    through it, and `paren-tuple-type` is not the first of them. We come out
    `meta.cast.cs meta.group.cs` where the corpus wants
    `meta.sequence.tuple.cs`, which is the whole of C#'s remaining seven
    failures. The rows are each line of the construct, plus the single-line
    form that already parses correctly, so the answer says where the two
    diverge rather than only that they do.
    """
    text = (
        "class K\n"
        "{\n"
        "    void M()\n"
        "    {\n"
        "        (\n"
        "            string Alpha,\n"
        "            MyString Beta\n"
        "        ) namedLetters = (\"a\", \"b\");\n"
        "        (int foo, string bar) inline = (1, \"x\");\n"
        "    }\n"
        "}\n"
    )
    jobs = {}
    for row in range(4, 9):
        jobs["row%d" % row] = {
            "syntax": "Packages/C#/C#.sublime-syntax",
            "text": text,
            "row": row,
        }
    scoped("csharp_tuple_type", jobs)
    return {"text": text}


def push_pop_loop():
    """Does ST hang on the definition our loop guard fires on? (#691)

    `PushPopLoop.sublime-syntax` is four lines: a non-consuming `push:` of three
    contexts and a non-consuming `pop: 3` back to where it started. Upstream
    syntect parses that forever — no iteration cap above it, and the two-character
    line below ran the test binary for the 25 seconds it was given before it was
    killed. The fork arms its guard over the whole range a push reached and gives
    the byte up instead (change 19).

    **The PR needs ST's answer and only ST has it.** If ST hangs, the definition
    is invalid and a guard that fires on it is wrong to. If ST returns, the guard
    is right and these columns say what ST did instead — which is the same
    question as "what does a parser do when it notices", asked of the only
    implementation that is allowed to define the answer.

    **This is the one probe that can freeze the editor**, so it is armed rather
    than merely run: `push-pop-loop-armed.json` is written immediately before the
    view is asked to colour anything and names the definition and the text. If ST
    stops responding, that file is the report — it says the hang was here, and
    nothing after it in `run()` will have written anything.
    """
    text = "qy\n"
    write("push-pop-loop-armed", {
        "syntax": "Packages/murci-oracle/PushPopLoop.sublime-syntax",
        "text": text,
        "note": "if this file is the last one written, ST hung on it",
    })
    scoped(
        "push_pop_loop",
        {
            "loop": {
                "syntax": "Packages/murci-oracle/PushPopLoop.sublime-syntax",
                "text": text,
                "row": 0,
            },
        },
    )
    return {"text": text}


def version_gates():
    """The six behaviours the `version:` key gates, asked at both versions.

    The documentation's Compatibility section is the only part of the reference
    that states a *wrong* answer as well as a right one: for each of the six it
    gives the version 1 result and the version 2 result. That makes it the one
    section that can be audited without ST — and the one place where an
    unimplemented gate is invisible, because a version 1 file simply gets the
    better answer and nothing says so.

    Three of the six were ungated here: the embed escape's meta scopes, two
    `clear_scopes` on one push, and capture group order. A version 1 definition
    was getting version 2's behaviour for all three, and half the set is version
    1 (26 of Sublime's own definitions and 138 of the third-party ones). This
    asks ST what those three actually do, because writing a documented bug back
    into the parser on the strength of a paragraph is exactly the move this
    project has been wrong about before.

    `VerSetMetaV1` is the control: a gate that *is* implemented, whose version 1
    answer we already produce. If ST does not give the documented version 1
    answer there, the reading of the whole section is wrong rather than the
    three gates.

    The capture-order rows carry a question the doc does not answer. `yx` is its
    own example; `cab` is three groups out of order, where "drop a group below
    the highest index seen so far" and "drop a group below the previous one"
    disagree about `b` alone.
    """
    jobs = {}
    for key, name, text, row in [
        ("escape_v1", "VerEscapeV1", "'abc'\n", 0),
        ("escape_v2", "VerEscapeV2", "'abc'\n", 0),
        ("multiclear_v1", "VerMultiClearV1", "abc 1\n", 0),
        ("multiclear_v2", "VerMultiClearV2", "abc 1\n", 0),
        ("captures_v1", "VerCaptureOrderV1", "yx\ncab\n", 0),
        ("captures3_v1", "VerCaptureOrderV1", "yx\ncab\n", 1),
        ("captures_v2", "VerCaptureOrderV2", "yx\ncab\n", 0),
        ("captures3_v2", "VerCaptureOrderV2", "yx\ncab\n", 1),
        ("setmeta_v1", "VerSetMetaV1", "abc()\n", 0),
        ("nest_v1", "VerCaptureNestV1", "ab\ncd\n", 0),
        ("nest_siblings_v1", "VerCaptureNestV1", "ab\ncd\n", 1),
        ("nest_v2", "VerCaptureNestV2", "ab\ncd\n", 0),
        ("late_meta", "VerLateMeta", "xa\n", 0),
        ("nest_siblings_v2", "VerCaptureNestV2", "ab\ncd\n", 1),
    ]:
        jobs[key] = {
            "syntax": "Packages/murci-oracle/%s.sublime-syntax" % name,
            "text": text,
            "row": row,
        }
    scoped("version_gates", jobs)
    return jobs


def selectors():
    """What a scope *selector* means, asked with `sublime.score_selector`.

    The one question the probe rig could not ask until now, and the one that
    turned out to matter: `syntect`'s `ScopeSelectors::from_str` splits on `,`
    and `|` and stops. There is no `&`, no grouping and no error, so
    `(source.c | source.c++) & comment.block` parses into separate selectors of
    which one is a bare `source.c++` — and matches a file that is not in a
    comment. C++'s `Indentation Rules - Comments` is exactly that selector.

    `score_selector` takes a **scope string** and a selector and answers with an
    integer: 0 for no match, higher for a better one. So it answers both halves
    at once — whether a selector matches a stack at all, and which of two
    selectors matches it better, which is what `MatchPower` is for.

    No view, no syntax, no file: this is the cheapest job here and the only one
    that asks about the selector grammar rather than about a parse.

    The cases are the operators and their combinations — union by comma and by
    pipe, conjunction, exclusion, grouping, the child operator `>`, and the
    precedence between them — plus the real selector this started from, and
    what Sublime Text makes of text that is not a selector.
    """
    cases = [
        # (scope string, selector)
        # The bug, in one line: the conjunct is not satisfied.
        ("source.c++", "(source.c | source.c++) & comment.block"),
        ("source.c++ comment.block", "(source.c | source.c++) & comment.block"),
        ("source.c++ comment.line", "(source.c | source.c++) & comment.block"),
        # Conjunction without grouping, both orders.
        ("source.c++", "source.c++ & comment.block"),
        ("source.c++ comment.block", "source.c++ & comment.block"),
        ("source.c++ comment.block", "comment.block & source.c++"),
        # Union, both spellings, and a union that matches nothing.
        ("source.c++", "source.c | source.c++"),
        ("source.c++", "source.c, source.c++"),
        ("source.c++", "source.d | source.e"),
        # Exclusion, and exclusion of something not there.
        ("source.c++ comment.block", "source.c++ - comment.block"),
        ("source.c++ string.quoted", "source.c++ - comment.block"),
        # A descendant path is not a conjunction: order matters for one and
        # not for the other.
        ("source.c++ comment.block", "source.c++ comment.block"),
        ("source.c++ comment.block", "comment.block source.c++"),
        # Precedence: is `a & b - c` (a AND b) MINUS c, or a AND (b MINUS c)?
        # They differ on the second line, where `c` is present.
        ("source.c++ comment.block", "source.c++ & comment.block - string.quoted"),
        ("source.c++ comment.block string.quoted",
         "source.c++ & comment.block - string.quoted"),
        # Precedence: is `a | b & c` a OR (b AND c), or (a OR b) AND c?
        # `a` alone answers it.
        ("source.c", "source.c | source.c++ & comment.block"),
        ("source.c++ comment.block", "source.c | source.c++ & comment.block"),
        # Grouping changes the answer, which is the other half of "there is a
        # grammar here at all".
        ("source.c", "(source.c | source.c++) & comment.block"),
        # Three conjuncts, and a group on the right.
        ("source.c++ meta.class meta.block entity.name",
         "(source.c++ | source.objc++) & (meta.class | meta.struct) & meta.block entity.name"),
        ("source.c++ meta.enum meta.block entity.name",
         "(source.c++ | source.objc++) & (meta.class | meta.struct) & meta.block entity.name"),
        # Which of two matching selectors scores higher — `MatchPower`'s
        # question, asked where a conjunction is involved.
        ("source.c++ comment.block", "source.c++"),
        ("source.c++ comment.block", "comment.block"),
        # The empty selector, and a selector that is only an exclusion.
        ("source.c++", ""),
        ("source.c++", "- comment.block"),
    ]
    # The rest of matching, which a colour scheme leans on: what an atom
    # matches, how a path is read, and which of several matching selectors
    # wins. Copied into syntect's `SUBLIME_SCORES` and compared there by
    # `selectors_match_and_rank_as_sublime_text_does`: whether each matches, and
    # in what order they rank.
    cases += [
        # An atom matches whole atoms from the start, never part of one.
        ("source.c++", "source.c"),
        ("source.c.embedded", "source.c"),
        ("comment.line", "comm"),
        ("comment.line.double-slash", "comment.line"),
        ("comment.line.double-slash", "comment.line.double-slash.c"),
        # A path matches with gaps, in order, and its last atom need not be
        # the innermost scope.
        ("source.js meta.function string.quoted", "source string"),
        ("source.js meta.function string.quoted", "source.js string.quoted"),
        ("source.js meta.function string.quoted", "string source"),
        ("source.js meta.function string.quoted", "meta.function"),
        ("source.js meta.function string.quoted", "source.js meta.function"),
        # Exclusion of what is outer, inner, a path, and of nothing present.
        ("source.js string.quoted", "string - source"),
        ("source.js string.quoted comment.line", "string - string comment"),
        ("source.js string.quoted", "string - string comment"),
        ("source.js comment.line string.quoted", "string - comment"),
        ("source.js string.quoted", "string - comment - source.ts"),
        # Ranking: the same innermost scope, matched by more or fewer atoms.
        ("source.js string.quoted.double", "string"),
        ("source.js string.quoted.double", "string.quoted"),
        ("source.js string.quoted.double", "string.quoted.double"),
        ("source.js string.quoted.double", "source string"),
        ("source.js string.quoted.double", "source.js string"),
        ("source.js string.quoted.double", "source"),
        ("source.js string.quoted.double", "source.js"),
        # Ranking: a deeper scope against more atoms at a shallower one.
        ("source.js meta.function.js entity.name.function.js", "entity"),
        ("source.js meta.function.js entity.name.function.js", "meta.function.js"),
        ("source.js meta.function.js entity.name.function.js", "meta entity"),
        ("source.js meta.function.js entity.name.function.js", "source.js meta.function.js"),
        ("source.js meta.function.js entity.name.function.js",
         "meta.function.js entity.name"),
        # Ranking under a union and an exclusion: the best alternative counts.
        ("source.js meta.function.js entity.name.function.js", "entity, meta.function.js"),
        ("source.js meta.function.js entity.name.function.js", "entity - comment"),
        ("source.js meta.function.js entity.name.function.js", "comment, entity.name"),
        # Whitespace is not an atom.
        ("source.js string.quoted", "  string  "),
        ("source.js string.quoted", "source.js   string"),
    ]
    # The child operator, `>`, from build 4201: the documentation's own three
    # rows, then what it does not say — how it scores, which alignment counts
    # when the first one found fails, a `>` with nothing on one side, `> >`
    # spans, spacing, and how it sits with the other operators. syntect has no
    # `>` yet (#647); these are what it will be written against.
    php = "source.php meta.block.php keyword.control.php"
    cases += [
        (php, "source > keyword"),
        (php, "meta.block > keyword"),
        (php, "source.php > > keyword.control"),
        (php, "meta.block keyword"),
        (php, "source.php > meta.block > keyword"),
        (php, "source.php > > > keyword"),
        (php, "source.php > keyword.control"),
        ("source.x meta.block.x string.x meta.block.x keyword.x", "meta.block > keyword"),
        ("source.x meta.block.x string.x keyword.x", "meta.block > keyword"),
        ("source.x meta.block.x string.x keyword.x", "meta.block > > keyword"),
        ("source.x meta.block.x string.x keyword.x", "meta.block > > > keyword"),
        (php, "> source"),
        (php, "> meta.block"),
        (php, "> > meta.block"),
        (php, "keyword >"),
        (php, "meta.block >"),
        (php, ">"),
        (php, "meta.block>keyword"),
        (php, "meta.block >keyword"),
        (php, "meta.block>> keyword"),
        (php, "source > keyword, meta.block > keyword"),
        (php, "meta.block > keyword - source"),
        (php, "keyword - meta.block > keyword"),
        (php, "keyword - source > keyword"),
        (php, "source & meta.block > keyword"),
        (php, "(meta.block > keyword) & source"),
        (php, "(source.php > meta.block) keyword"),
        # A `>` at either end, or alone: exactly that many scopes past the
        # element, or at least that many?
        ("a.x b.x c.x d.x", "b >"),
        ("a.x b.x c.x d.x", "b > >"),
        ("a.x b.x c.x d.x", "b > > >"),
        ("a.x b.x c.x d.x", "c > >"),
        ("a.x b.x c.x d.x", "> > c"),
        ("a.x b.x c.x d.x", "> b > c"),
        ("a.x b.x c.x d.x", "> c"),
        ("a.x", ">"),
        ("a.x", "> >"),
        ("a.x b.x", "> >"),
        ("a.x b.x c.x d.x", "> >"),
        ("a.x b.x c.x d.x", ">"),
        ("a.x b.x c.x d.x", "> > > > >"),
        # Which alignment scores, where more than one is valid.
        ("a.x b.x a.x b.x", "a > b"),
        ("a.x b.x a.x b.x", "a b"),
        ("a.x b.x c.x a.x b.x c.x", "a > b c"),
    ]
    # A group beside a path, which syntect reads as one unparseable path:
    # `(source.php > meta.block) keyword` scored as the group alone. Is the
    # path after a group dropped, read as a descendant, or a conjunction?
    abc = "a.x b.x c.x"
    cases += [
        (abc, "(a) c"),
        (abc, "(a) b"),
        (abc, "(a) z"),
        (abc, "(z) c"),
        (abc, "(a b) c"),
        (abc, "(b) a"),
        (abc, "a (c)"),
        (abc, "a (z)"),
        (abc, "z (c)"),
        (abc, "(a | z) c"),
        (abc, "(a) (c)"),
        (abc, "(a) c - b"),
        (abc, "(a) - b"),
        (abc, "(a)c"),
        (abc, "(a) > b"),
        (abc, "a"),
        (abc, "c"),
        (abc, "a c"),
        # Whether reading starts again at an operator after what it stopped on.
        (abc, "(a) z, c"),
        (abc, "(a) z | c"),
        (abc, "(a) z & c"),
        (abc, "a (z), c"),
        (abc, "c, (a) z"),
        (abc, "(z) a, c"),
        (abc, "((a) z) | c"),
        (abc, "c & ((a) z)"),
        (abc, "(a) c)"),
        (abc, "(a"),
        (abc, "a)"),
    ]
    return {
        "scores": [
            {"scope": scope, "selector": selector,
             "score": sublime.score_selector(scope, selector)}
            for scope, selector in cases
        ]
    }


def residue_files():
    """The four files where upstream's own harness disagrees with everything else.

    Porting this fork onto upstream's tree left 141 failing assertions in their
    `syntest` run — against `testdata/Packages` pinned at v4050, four years
    older than the corpus this fork measures on. The question was which of them
    were parser differences.

    Five of the nine files were stale test data, and ST says so louder than we
    do: it fails 543 assertions of that Bash file and 381 of that Zsh one
    against its own current definitions, where this parser fails 62 and 15. They
    are not kept here; the numbers are in `FORK.md`, and re-asking them needs
    the old `Packages`, which lives in the clone.

    ASP's and Go's v4050 files were here for a day and are not: they were what
    caught the first attempt at the past-EOL rule breaking seven files it was not
    aimed at (ST passes both of them whole, 993 and 4,383 assertions). That job
    is done, the rule is pinned by `past_eol_next_row.probe` and its two
    siblings, and the branch's own `known_syntest_failures.txt` is where a
    regression would show next time. 357 KB of somebody else's stale corpus is
    not.

    These four are the ones that mean something. Their bytes are **identical**
    to the current corpus, their definitions are identical too, ST passes every
    assertion in them, and this parser passes every assertion in them through
    its own harness — 3,775 in `git_config`, 7,762 in `clojure.clj`, 57 and 60
    in the two shebang files. Only upstream's `syntest` fails them, 20
    assertions across the four, and that is what they are here to keep saying:

    - `git_config` and `clojure.clj` — assertions at a column *past* the end of
      the line under test. ST resolves such a column into the next row
      (`text_point` overflows), which is upstream's #654 and what
      `probes/past_eol.probe` recorded; their harness measures it against the
      wrong text.
    - the two shebang files — an assertion line indented before its testtoken.
      ST reads it as an assertion at the token's own column; their harness does
      not agree about which column that is.
    """
    return [
        r for r in sorted(sublime.find_resources("syntax_test_*")) if "/residue/" in r
    ]


def reference_cases():
    """Every case of the reference audit, asked of ST rather than of the docs.

    `probes/reference/cases.json` is the manifest and
    `probes/reference/*.sublime-syntax` are the definitions; the Rust test
    `the_reference_cases_answer_as_sublime_text_does` reads the *same* files, so
    the two sides cannot drift apart into a comparison of two different things.

    The reason this exists rather than a reading of the documentation: the
    documentation is wrong at least once — its capture-order example names the
    group that keeps its scope as the one that loses it — and unspecific in
    several places. A case whose answer is "what the paragraph says" is a case
    that cannot catch the paragraph being wrong.

    What comes back is written to `reference_cases.json` and lands in the
    repository as `probes/reference/answers.json`, so the parser is pinned to
    ST's columns by a test that does not need ST installed to run.

    A case whose syntax ST refuses to load reports `"missing"` rather than
    failing the run — that is an answer too, and the version-mismatch case is
    there to produce it. `make oracle` leaves the definitions already on record
    as refused out of the package, since ST puts up a dialog for each; retake
    `answers.json` with `ORACLE_REFUSED=1`, or those come back as missing.
    """
    with open(os.path.join(HERE, "reference", "cases.json")) as f:
        cases = json.load(f)
    by_path = {s.path: s for s in sublime.list_syntaxes()}
    window = sublime.active_window()
    out = {}
    todo = list(cases)

    def step():
        try:
            for _ in range(CHUNK):
                if not todo:
                    write("reference_cases", {"ok": True, "result": out})
                    return
                case = todo.pop(0)
                key = case["key"]
                path = "Packages/murci-oracle/reference/%s.sublime-syntax" % case["syntax"]
                if path not in by_path:
                    out[key] = {"missing": True}
                    continue
                panel = window.create_output_panel("teo_ref_" + key, unlisted=True)
                try:
                    panel.run_command("append", {"characters": case["text"], "force": True})
                    panel.assign_syntax(by_path[path])
                    # A syntax assigned in this tick has not coloured the buffer
                    # yet; `scope_name` before it has answers `text.plain` for
                    # every column, which reads exactly like a syntax that
                    # failed to load. One forced parse of the whole buffer is
                    # what `extract_scope` waits for.
                    panel.extract_scope(0)
                    row = case.get("row", 0)
                    line = panel.line(panel.text_point(row, 0))
                    out[key] = {
                        "line": panel.substr(line),
                        "columns": [
                            panel.scope_name(panel.text_point(row, column)).strip()
                            for column in range(line.size() + 1)
                        ],
                    }
                finally:
                    window.destroy_output_panel("teo_ref_" + key)
            sublime.set_timeout(step, 10)
        except Exception:
            write("reference_cases", {"ok": False, "traceback": traceback.format_exc(),
                                      "done_so_far": out})

    sublime.set_timeout(step, 200)
    return {"cases": len(cases)}


def indentation():
    """What the *indentation* metadata does, which no other probe here asks.

    Four keys of Sublime's are involved and only one of them is a pattern:
    `indentParens` and `indentSquareBrackets` are flags about an unclosed
    bracket at the end of a line, and `preserveIndent` and `indentOnPaste` are
    about text arriving in a block rather than being typed. The documentation
    gives each a sentence and never says what the default is, which is the whole
    question: five files set `indentParens` and nine set `indentSquareBrackets`,
    always to turn something *off*, so what a language that mentions neither
    does is the answer that decides what our own default has to be.

    Asked of a real edit rather than of the metadata: an unlisted output panel,
    the syntax assigned, and the `insert` command with a newline — which is the
    command a keystroke runs, so the indentation engine answers exactly as it
    would for somebody typing. `reindent` is the other half, and is what
    `paste_and_indent` runs over what it pasted; it is asked here directly
    because the clipboard is the user's and a probe has no business taking it.

    Every panel is destroyed when the report is written, and none is ever shown.
    """
    window = sublime.active_window()
    by_path = {s.path: s for s in sublime.list_syntaxes()}
    by_name = {}
    for s in sublime.list_syntaxes():
        by_name.setdefault(s.name, s)

    def find(want):
        if want in by_path:
            return by_path[want]
        for path, syntax in by_path.items():
            if path.endswith("/" + want + ".sublime-syntax"):
                return syntax
        if want in by_name:
            return by_name[want]
        raise KeyError("no syntax for %r" % want)

    # A language per answer we need: Go and Perl turn both flags off, JSON and
    # C turn square brackets on, Java, Rust and Python mention neither, and
    # plain text has no metadata at all — which is the floor.
    #
    # By the shipped definition's full path: a package can ship another
    # definition of the same name — LSP-pyright ships a `Python` — and which of
    # the two a name finds changed from one run to the next.
    langs = {
        "plain": "Packages/Text/Plain text.tmLanguage",
        "go": "Packages/Go/Go.sublime-syntax",
        "json": "Packages/JSON/JSON.sublime-syntax",
        "c": "Packages/C++/C.sublime-syntax",
        "java": "Packages/Java/Java.sublime-syntax",
        "rust": "Packages/Rust/Rust.sublime-syntax",
        "python": "Packages/Python/Python.sublime-syntax",
        "perl": "Packages/Perl/Perl.sublime-syntax",
        "javascript": "Packages/JavaScript/JavaScript.sublime-syntax",
        "css": "Packages/CSS/CSS.sublime-syntax",
        # Two that ship `.tmPreferences` with comment markers and no
        # indentation rules at all, against plain text, which ships none: what
        # the flags default to has to be told apart from whether the engine
        # runs for this language in the first place.
        "clojure": "Packages/Clojure/Clojure.sublime-syntax",
        "toml": "Packages/TOML/TOML.sublime-syntax",
    }
    # The line the caret is at the end of when Return is pressed.
    lines = {
        "paren": "foo(",
        "paren_args": "foo(a,",
        "paren_closed": "foo(a);",
        "square": "foo[",
        "square_args": "x = [1,",
        "square_closed": "x = [1];",
        "brace": "if (x) {",
        "nested_paren": "f(g(a),",
        "paren_trailing_comment": "foo( // why",
        "plain_word": "hello",
    }
    # A flat block, for `reindent`: with the indentation preserved it stays
    # flat, and without it every line is computed from the patterns. The
    # difference is the whole meaning of `preserveIndent`.
    blocks = {
        "go": "func f() {\nx := 1\nif x > 0 {\ny()\n}\n}\n",
        "java": "class K {\nvoid f() {\nint x = 1;\n}\n}\n",
        "rust": "fn f() {\nlet x = 1;\nif x > 0 {\ng();\n}\n}\n",
        "python": "def f():\nx = 1\nif x:\ng()\n",
        "c": "void f() {\nint x = 1;\nif (x) {\ng();\n}\n}\n",
        "plain": "one\ntwo\nthree\n",
    }
    # An already-indented block pasted where it does not belong: what a
    # `paste_and_indent` of somebody else's code looks like.
    shifted = {
        "go": "\t\t\tfunc f() {\n\t\t\t\tx := 1\n\t\t\t}\n",
        "rust": "\t\t\tfn f() {\n\t\t\t\tlet x = 1;\n\t\t\t}\n",
    }
    # Lines the patterns say nothing about, one of them indented by hand:
    # nothing opens a block and nothing closes one, so `preserveIndent` is the
    # only thing left that can decide whether a reindent leaves it where it is.
    handmade = {
        "go": "a := 1\n      b := 2\nc := 3\n",
        "rust": "let a = 1;\n      let b = 2;\nlet c = 3;\n",
        "java": "int a = 1;\n      int b = 2;\nint c = 3;\n",
        "python": "a = 1\n      b = 2\nc = 3\n",
        "css": "a { color: red; }\n      b { color: blue; }\nc { color: green; }\n",
    }

    panels = {}
    made = []

    def panel_for(key, syntax, text):
        panel = window.create_output_panel("teo_ind_" + key, unlisted=True)
        made.append("teo_ind_" + key)
        settings = panel.settings()
        # Stated rather than inherited: this asks what the *metadata* says, and
        # a user preference that turns auto indent off or aligns to the bracket
        # would answer a different question. Spaces and a tab of four so the
        # answer is a number of columns rather than a mix.
        settings.set("auto_indent", True)
        settings.set("smart_indent", True)
        settings.set("indent_to_bracket", False)
        settings.set("translate_tabs_to_spaces", True)
        settings.set("tab_size", 4)
        settings.set("use_tab_stops", True)
        panel.set_read_only(False)
        panel.run_command("append", {"characters": text, "force": True})
        panel.assign_syntax(syntax)
        panels[key] = panel
        return panel

    try:
        for lang, want in langs.items():
            syntax = find(want)
            for case, line in lines.items():
                panel_for("nl_%s_%s" % (lang, case), syntax, line)
            if lang in blocks:
                panel_for("ri_%s" % lang, syntax, blocks[lang])
            if lang in shifted:
                panel_for("sh_%s" % lang, syntax, shifted[lang])
            if lang in handmade:
                panel_for("hm_%s" % lang, syntax, handmade[lang])
            if lang in handmade:
                panel_for("hm_%s" % lang, syntax, handmade[lang])
    except Exception:
        for name in made:
            window.destroy_output_panel(name)
        raise

    def act():
        # The syntax is assigned in one tick and has not coloured the buffer by
        # the end of it — `scoped` learned this the hard way, and the
        # indentation engine reads the same scopes.
        for key, panel in panels.items():
            panel.sel().clear()
            if key.startswith("nl_"):
                panel.sel().add(sublime.Region(panel.size()))
                panel.run_command("insert", {"characters": "\n"})
            else:
                panel.sel().add(sublime.Region(0, panel.size()))
                panel.run_command("reindent")

    def read():
        out = {}
        try:
            for key, panel in panels.items():
                text = panel.substr(sublime.Region(0, panel.size()))
                entry = {
                    "syntax": panel.syntax().path if panel.syntax() else None,
                    "text": text,
                }
                if key.startswith("nl_"):
                    last = text.split("\n")[-1]
                    entry["indent"] = len(last) - len(last.lstrip())
                else:
                    entry["indents"] = [
                        len(line) - len(line.lstrip())
                        for line in text.split("\n")
                        if line.strip()
                    ]
                out[key] = entry
            write("indentation", {"ok": True, "result": out})
        except Exception:
            write("indentation", {"ok": False, "traceback": traceback.format_exc()})
        finally:
            for name in made:
                window.destroy_output_panel(name)

    sublime.set_timeout(act, 1500)
    sublime.set_timeout(read, 2500)
    return {"panels": sorted(panels)}


def run():
    """Environment, then every syntax test this installation can actually run.

    **`ignored_packages` decides what that is, and it is the user's setting.**
    This installation ignores a couple of dozen language packages — Clojure,
    Java, ASP, C#, C++, Haskell and more — and an ignored package's resources are
    not loaded at all, so ST cannot test them and `find_resources` does not list
    them. That is 155 test files available out of the corpus's 241, and the
    missing ones include most of the languages this project fails on. Nothing
    here edits that setting: it is theirs, they chose it, and a probe that
    quietly reconfigures somebody's editor to make its own measurement possible
    is not a probe worth having. `unavailable` in the report says which corpus
    folders are out of reach so the gap is visible rather than inferred.
    """
    guarded("environment", environment)
    guarded("pep723-input", pep723)
    guarded("shellscript-input", shellscript)
    guarded("regexp-modes-input", regexp_modes)
    guarded("markdown-link-def-input", markdown_link_def)
    guarded("isolated-flag-input", isolated_flag)
    guarded("csharp-tuple-type-input", csharp_tuple_type)
    guarded("probe-inputs", probes)
    guarded("version-gates-input", version_gates)
    guarded("selectors", selectors)
    guarded("indentation-input", indentation)

    guarded("reference-cases-input", reference_cases)
    # Last of the ones that answer in a tick, and before the sweeps: it is the
    # only probe here that can take the editor with it, and everything ahead of
    # it has written its report by the time it runs. See `push_pop_loop`.
    guarded("push-pop-loop-input", push_pop_loop)
    run_tests("probes", sorted(sublime.find_resources("*.probe")))
    run_tests("residue", residue_files())
    run_tests("sweep", sorted(sublime.find_resources("syntax_test*")), done=leave)


def leave(_results):
    """Takes the package out of ST once the sweep, the last and longest job, is done.

    Some of the reference audit's definitions are ones ST refuses, by design,
    and ST says so in a dialog every time it loads them — at every start, for
    as long as the package is installed. The reports are what a run is for, and
    they are written by now; a few seconds' grace lets the jobs that answer on
    a timer finish first.
    """
    def remove():
        import shutil
        write("finished", {"removed": HERE})
        shutil.rmtree(HERE, ignore_errors=True)

    sublime.set_timeout(remove, 5000)


class MurciOracleCommand(sublime_plugin.WindowCommand):
    """`sublime.active_window().run_command("murci_oracle")` from the console."""

    def run(self):
        run()


class MurciOracleSweepCommand(sublime_plugin.WindowCommand):
    """Every syntax test ST ships, chunked. Minutes, and ST stays responsive.

    Not run on load: it is the Phase 4 sweep and it is asked for, not assumed.
    """

    def run(self):
        run_tests("sweep", sorted(sublime.find_resources("syntax_test*")))


def plugin_loaded():
    # Off the plugin-host's load path: views may only be touched once ST is
    # ready, and `set_timeout` is what puts this on the main thread.
    sublime.set_timeout(run, 500)
